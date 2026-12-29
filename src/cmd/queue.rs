// Copyright (c) 2013 Nicholas Marriott <nicholas.marriott@gmail.com>
//
// Permission to use, copy, modify, and distribute this software for any
// purpose with or without fee is hereby granted, provided that the above
// copyright notice and this permission notice appear in all copies.
//
// THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
// WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
// MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
// ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
// WHATSOEVER RESULTING FROM LOSS OF MIND, USE, DATA OR PROFITS, WHETHER
// IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING
// OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::ffi::CStr;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::atomic;

use tmux_event::Evbuffer;
use tmux_log::{fatalx, log_get_level};

use crate::arguments::{
    ArgsValue, args_count, args_entry_list, args_flag_values, args_get, args_print, args_string,
};
use crate::cfg::{CFG_FINISHED, cfg_add_cause};
use crate::cmd::find::{
    CmdFindFlags, CmdFindState, cmd_find_client, cmd_find_copy_state, cmd_find_target,
    cmd_find_valid_state,
};
use crate::cmd::run::cmd_run;
use crate::cmd::{
    Cmd, CmdEntryFlag, CmdFlag, CmdList, CmdRetval, cmd_get_args, cmd_get_entry, cmd_get_source,
    cmd_print,
};
use crate::control::{control_write, control_write_guard};
use crate::ffi::function_name;
use crate::file::file_error;
use crate::format::{
    FORMAT_NONE, FormatFlags, FormatTree, format_add, format_create, format_merge,
};
use crate::keys::bytes::KeyBytes;
use crate::keys::codes::{KEYC_NONE, KeyEvent};
use crate::keys::string::key_string_lookup_key;
use crate::libc;
use crate::libc::{getuid, time_t, uid_t};
use crate::message_log::server_add_message;
use crate::proc::proc_get_peer_uid;
use crate::server::client::{
    ClientFlag, ClientId, client_get_session, 
    server_client_key_callback, server_client_print,
};
use crate::server::state::{client_exists, client_log_name, with_client, with_client_mut, with_client_opt};
use crate::session::{Session, session_from_id};
use crate::status::status_message_set_for;
use crate::text_bytes::ByteText;
use crate::tmux::user_name;
use crate::utf8::utf8_sanitize;

bitflags::bitflags! {
    /// Command queue flags.
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    pub struct CmdqStateFlags: i32 {
        const CMDQ_STATE_REPEAT = 0x1;
        const CMDQ_STATE_CONTROL = 0x2;
        const CMDQ_STATE_NOHOOKS = 0x4;
    }
}

// Command queue flags.
pub const CMDQ_FIRED: i32 = 0x1;
pub const CMDQ_WAITING: i32 = 0x2;

// Command queue item type.
#[repr(i32)]
#[derive(Copy, Clone)]
pub enum CmdqType {
    Command,
    Callback,
}

/// A queue item's ID. Items live in the item registry (`ITEMS`) and
/// everything that keeps one in mind past a call holds its ID. IDs are
/// never reused, so a stale ID finds nothing. Never zero, so a zeroed
/// `Option<ItemId>` (in structs that are still allocated zeroed) is None.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ItemId(std::num::NonZeroU64);

impl ItemId {
    /// An ID for unit tests that need one without a queue.
    #[cfg(test)]
    pub fn for_test(n: u64) -> Self {
        Self(std::num::NonZeroU64::new(n).expect("an ID is never zero"))
    }
}

impl std::fmt::Display for ItemId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Which queue an item is in: the global one or a client's. This is not
/// always the queue of the item's client: an item of the global queue
/// takes the client it finds when it fires, and items inserted after it
/// take that client but stay in the global queue.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum QueueRef {
    Global,
    Client(ClientId),
}

pub struct CmdqItem {
    pub id: ItemId,
    /// The command or callback name, for the log (see `name`).
    pub kind: &'static str,
    /// The queue the item is in, None until it is appended or inserted.
    pub queue: Option<QueueRef>,

    pub client: Option<ClientId>,
    pub target_client: Option<ClientId>,

    pub type_: CmdqType,
    pub group: u32,

    pub number: u32,
    pub time: time_t,

    pub flags: i32,

    pub state: SharedCmdqState,
    pub source: CmdFindState,
    pub target: CmdFindState,

    /// The list a command item's command is in, which keeps it alive.
    pub cmdlist: Option<CmdList>,
    pub cmd: *const Cmd,

    /// What a callback item runs, taken out when it fires.
    pub cb: ItemCallback,
}

/// What a callback item runs.
pub enum ItemCallback {
    /// Nothing: a command item, or a callback that has fired.
    None,
    /// A closure, with what it holds. One that never runs is dropped
    /// with its item, and what it holds with it.
    Closure(Box<dyn FnOnce(*mut CmdqItem) -> CmdRetval>),
    /// A key from a client, for `server_client_key_callback`, with the
    /// bytes it was read from.
    Key(KeyEvent, KeyBytes),
}

/// What the items of one command list share: flags, the formats added
/// for them, the key event that queued them and the current target
/// (commands change it for the commands after them).
pub struct CmdqState {
    pub flags: CmdqStateFlags,

    pub formats: Option<FormatTree>,

    pub event: KeyEvent,
    pub current: CmdFindState,
}

/// A handle to a shared state. Whoever makes a state holds one and every
/// item of the list it is given to holds another, as C counted
/// references, and the last one to go frees it. Unconverted code reaches
/// the fields through pointers from `RefCell::as_ptr` (`cmdq_get_event`,
/// `cmdq_get_current`) and never keeps them past the item.
pub type SharedCmdqState = Rc<RefCell<CmdqState>>;

/// A queue of items: the global one, or a client's (held by the client
/// by value).
#[derive(Default)]
pub struct CmdqList {
    /// The item running now (or waiting), while `cmdq_next` works on the
    /// queue.
    pub item: Option<ItemId>,
    /// The items in the order they run. Items leave at the front, so
    /// this is a deque: with a Vec every finished item moved all the
    /// others, and a paste queues an item for every key.
    pub list: std::collections::VecDeque<ItemId>,
}

thread_local! {
    /// Every queue item, by ID. An item is made here (cmdq_get_command,
    /// cmdq_get_closure), appended to a queue or inserted after
    /// another item, runs, may wait (CMDQ_WAITING, continued with
    /// cmdq_continue), and leaves here in cmdq_remove when it is done or
    /// its group is dropped after an error. An item waiting in the queue
    /// of a client that was lost never runs again and stays, as does the
    /// client (as in 3.8). Boxed, so a pointer to an item stays valid
    /// while the map grows: code that runs an item takes such a pointer
    /// for the length of one call and never keeps it.
    static ITEMS: RefCell<BTreeMap<ItemId, Box<CmdqItem>>> = const { RefCell::new(BTreeMap::new()) };
    /// The next item ID.
    static NEXT_ITEM: Cell<u64> = const { Cell::new(1) };
}

/// Puts a new item in the registry and returns its ID.
fn item_register(item: CmdqItem) -> ItemId {
    let id = item.id;
    ITEMS.with_borrow_mut(|items| items.insert(id, Box::new(item)));
    id
}

/// The item with this ID, if it is still there. The pointer is valid
/// until the item is removed: use it within one call.
pub fn item_from_id(id: ItemId) -> Option<*mut CmdqItem> {
    ITEMS.with_borrow_mut(|items| items.get_mut(&id).map(|b| &raw mut **b))
}

/// Takes an item out of the registry.
fn item_unregister(id: ItemId) -> Option<Box<CmdqItem>> {
    ITEMS.with_borrow_mut(|items| items.remove(&id))
}

/// Items made for a command list or a callback that are not in a queue
/// yet, in the order they run. `cmdq_append` or `cmdq_insert_after` queue
/// them.
#[must_use = "new items must be queued"]
pub struct NewItems(Vec<ItemId>);

impl CmdqItem {
    /// The item's name for the log, "[name/id]", as C's has the
    /// address. Made only when asked: an item is made for every key.
    pub fn name(&self) -> String {
        format!("[{}/{}]", self.kind, self.id)
    }
}

/// A new item with the fields every item starts with and a new ID.
fn item_new(kind: &'static str, type_: CmdqType, state: SharedCmdqState) -> CmdqItem {
    let next = NEXT_ITEM.get();
    NEXT_ITEM.set(next + 1);
    let id = ItemId(std::num::NonZeroU64::new(next).expect("item IDs start at 1"));
    CmdqItem {
        id,
        kind,
        queue: None,
        client: None,
        target_client: None,
        type_,
        group: 0,
        number: 0,
        time: 0,
        flags: 0,
        state,
        source: CmdFindState::default(),
        target: CmdFindState::default(),
        cmdlist: None,
        cmd: null(),
        cb: ItemCallback::None,
    }
}

thread_local! {
    /// The global queue, for commands without a client (hooks, the
    /// configuration before a client attaches).
    static GLOBAL_QUEUE: RefCell<CmdqList> = RefCell::new(CmdqList::default());

    /// The queue of each client, by the client's id. They are kept here
    /// and not in the client, so queueing an item never borrows a
    /// client: code that holds one may append to its queue.
    static CLIENT_QUEUES: RefCell<HashMap<ClientId, CmdqList>> = RefCell::new(HashMap::new());
}

/// Makes the queue of a new client.
pub fn cmdq_client_new(id: ClientId) {
    CLIENT_QUEUES.with_borrow_mut(|queues| queues.insert(id, CmdqList::default()));
}

/// Drops the queue of a client that is freed.
pub fn cmdq_client_free(id: ClientId) {
    CLIENT_QUEUES.with_borrow_mut(|queues| queues.remove(&id));
}

/// Whether the queue of client `id` holds no item. A client without a
/// queue has none.
pub fn cmdq_client_is_empty(id: ClientId) -> bool {
    CLIENT_QUEUES.with_borrow(|queues| queues.get(&id).is_none_or(|q| q.list.is_empty()))
}

/// Runs `f` on a queue. `f` only looks at the queue and calls nothing
/// that could reach another queue.
///
/// A client's queue is there while its client is in the registry, and a
/// client is freed only when its queue is empty, so a queued item's
/// queue is there.
fn with_queue<R>(queue: QueueRef, f: impl FnOnce(&mut CmdqList) -> R) -> R {
    match queue {
        QueueRef::Global => GLOBAL_QUEUE.with_borrow_mut(f),
        QueueRef::Client(id) => CLIENT_QUEUES.with_borrow_mut(|queues| match queues.get_mut(&id) {
            Some(q) => f(q),
            None => fatalx("queue of a freed client"),
        }),
    }
}

/// The queue of client `c`, or the global queue without one.
fn queue_ref(c: Option<ClientId>) -> QueueRef {
    c.map_or(QueueRef::Global, QueueRef::Client)
}

/// Name of a command queue for logs: the client name in angle brackets,
/// or `<global>`. A client that is being changed is named by its id.
pub fn cmdq_name(c: Option<ClientId>) -> String {
    match c {
        None => "<global>".to_string(),
        Some(id) => format!("<{}>", client_log_name(id)),
    }
}

/// The item's name for the log, "[name/id]".
///
/// # Safety
/// `item` must be valid.
pub unsafe fn cmdq_get_name(item: *mut CmdqItem) -> String {
    unsafe { (*item).name() }
}

/// The ID of the client the item runs for: its queue's client, or the
/// client a global queue item took when it fired. None when it has none
/// or the client is gone.
///
/// # Safety
/// `item` must be valid.
pub unsafe fn cmdq_client_id(item: *mut CmdqItem) -> Option<ClientId> {
    unsafe { (*item).client.filter(|&id| client_exists(id)) }
}

/// The ID of the client -t named (or the item's client), set when the
/// item fires. None when there is none or the client is gone.
///
/// # Safety
/// `item` must be valid.
pub unsafe fn cmdq_target_client_id(item: *mut CmdqItem) -> Option<ClientId> {
    unsafe { (*item).target_client.filter(|&id| client_exists(id)) }
}

/// A handle to the state the item shares with its command list.
pub unsafe fn cmdq_get_state(item: *mut CmdqItem) -> SharedCmdqState {
    unsafe { (*item).state.clone() }
}

/// The target (-t) found when the item fired.
pub unsafe fn cmdq_get_target(item: *mut CmdqItem) -> *mut CmdFindState {
    unsafe { &raw mut (*item).target }
}

/// The source (-s) found when the item fired.
pub unsafe fn cmdq_get_source(item: *mut CmdqItem) -> *mut CmdFindState {
    unsafe { &raw mut (*item).source }
}

/// The key event that queued the item.
pub unsafe fn cmdq_get_event(item: *mut CmdqItem) -> KeyEvent {
    unsafe { (*item).state.borrow().event }
}

/// The current target of the item's command list. Commands change it
/// for the commands after them. Valid while the item is.
pub unsafe fn cmdq_get_current(item: *mut CmdqItem) -> *mut CmdFindState {
    unsafe { &raw mut (*(*item).state.as_ptr()).current }
}

/// The flags of the item's state (no hooks, control client).
pub unsafe fn cmdq_get_flags(item: *const CmdqItem) -> CmdqStateFlags {
    unsafe { (*item).state.borrow().flags }
}

/// A new state with a copy of `event` (or no key) and of `current` when
/// it is a valid target.
///
/// # Safety
/// `current` must be null or valid.
pub unsafe fn cmdq_new_state(
    current: *const CmdFindState,
    event: Option<&KeyEvent>,
    flags: CmdqStateFlags,
) -> SharedCmdqState {
    unsafe {
        let current = if !current.is_null() && cmd_find_valid_state(&*current) {
            let mut copy = CmdFindState::default();
            cmd_find_copy_state(&mut copy, &*current);
            copy
        } else {
            CmdFindState::cleared(CmdFindFlags::empty())
        };
        let state = CmdqState {
            flags,
            formats: None,
            event: event.copied().unwrap_or(KeyEvent::new(KEYC_NONE)),
            current,
        };
        Rc::new(RefCell::new(state))
    }
}

/// A new state with the event and flags of `state`, and `current` as its
/// target when not null (otherwise the target of `state`).
///
/// # Safety
/// `current` must be null or valid.
pub unsafe fn cmdq_copy_state(state: &SharedCmdqState, current: *mut CmdFindState) -> SharedCmdqState {
    unsafe {
        let p = state.as_ptr();
        let event = (*p).event;
        if !current.is_null() {
            return cmdq_new_state(current, Some(&event), (*p).flags);
        }
        cmdq_new_state(&raw mut (*p).current, Some(&event), (*p).flags)
    }
}

macro_rules! cmdq_add_format {
   ($state:expr, $key:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::cmd::queue::cmdq_add_format_fmt($state, $key, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use cmdq_add_format;

/// The state's own format tree, made when first asked for.
fn cmdq_state_formats(state: &mut CmdqState) -> &mut FormatTree {
    // SAFETY: a tree with no client and no item.
    state.formats.get_or_insert_with(|| unsafe {
        format_create(None, null_mut(), FORMAT_NONE, FormatFlags::empty())
    })
}

/// Adds a format to a state, for every item that shares it.
pub fn cmdq_add_format_fmt(state: &SharedCmdqState, key: &str, args: std::fmt::Arguments) {
    let value = args.to_string();
    format_add!(cmdq_state_formats(&mut state.borrow_mut()), key, "{}", value);
}

/// Merges a format tree into a state's formats.
pub fn cmdq_add_formats(state: &SharedCmdqState, ft: &FormatTree) {
    format_merge(cmdq_state_formats(&mut state.borrow_mut()), ft);
}

/// Merges the item's command name and its state's formats into `ft`.
pub unsafe fn cmdq_merge_formats(item: *mut CmdqItem, ft: &mut FormatTree) {
    unsafe {
        if !(*item).cmd.is_null() {
            let entry = cmd_get_entry((*item).cmd);
            format_add!(ft, "command", "{}", entry.name);
        }

        if let Some(formats) = &(*item).state.borrow().formats {
            format_merge(ft, formats);
        }
    }
}

/// Appends new items to the queue of client `c` (the global queue
/// without one) and returns the last of them. The client is not
/// borrowed.
///
/// # Safety
/// The items must be valid and the client not freed.
pub unsafe fn cmdq_append(c: Option<ClientId>, items: NewItems) -> *mut CmdqItem {
    unsafe {
        let queue = queue_ref(c);

        let mut last = null_mut();
        for id in items.0 {
            let Some(item) = item_from_id(id) else {
                continue;
            };
            (*item).client = c;
            (*item).queue = Some(queue);
            with_queue(queue, |q| q.list.push_back(id));
            log_debug!("{} {}: {}", function_name!(), cmdq_name(c), (*item).name());
            last = item;
        }
        debug_assert!(!last.is_null(), "no items appended");
        last
    }
}

/// Inserts new items after `after`, in its queue and with its client,
/// and returns the last of them.
///
/// # Safety
/// `after` must be an item in a queue.
pub unsafe fn cmdq_insert_after(mut after: *mut CmdqItem, items: NewItems) -> *mut CmdqItem {
    unsafe {
        let client_id = (*after).client;
        let Some(queue_ref) = (*after).queue else {
            fatalx("insert after an item that is not queued");
        };

        for id in items.0 {
            let Some(item) = item_from_id(id) else {
                continue;
            };
            (*item).client = client_id;
            (*item).queue = Some(queue_ref);
            let after_id = (*after).id;
            with_queue(queue_ref, |q| {
                let pos = q.list.iter().position(|&p| p == after_id).expect("after is in its queue");
                q.list.insert(pos + 1, id);
            });
            log_debug!(
                "{} {}: {} after {}",
                "cmdq_insert_after",
                cmdq_name(client_id),
                (*item).name(),
                (*after).name(),
            );

            after = item;
        }
        after
    }
}

macro_rules! cmdq_insert_hook {
   ($s:expr,$item:expr,$current:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::cmd::queue::cmdq_insert_hook_fmt($s, $item, $current, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use cmdq_insert_hook;

/// Fires the hook event named by `format_args` for the item's command,
/// with its arguments and flags in the payload, unless its state says
/// no hooks.
pub unsafe fn cmdq_insert_hook_fmt(
    _s: *mut Session,
    item: *mut CmdqItem,
    current: *mut CmdFindState,
    format_args: std::fmt::Arguments,
) {
    unsafe {
        if (*item)
            .state
            .borrow()
            .flags
            .intersects(CmdqStateFlags::CMDQ_STATE_NOHOOKS)
        {
            return;
        }
        let name: String = format_args.to_string();
        let args = cmd_get_args((*item).cmd);

        let mut payload = crate::events::Payload::new();
        if !current.is_null() {
            payload.set_target(crate::events::payload_target(current));
        }

        payload.set_string("arguments", args_print(args));

        for i in 0..args_count(args) {
            payload.set_string(&format!("argument_{i}"), args_string(args, i).unwrap_or_default().to_string_lossy());
        }
        for ae in args_entry_list(args) {
            let flag = ae.flag;
            let value = args_get(args, flag);
            let key = format!("flag_{}", flag as char);
            match value {
                None => payload.set_string(&key, "1"),
                Some(value) => payload.set_string(&key, value.to_string_lossy()),
            }
            for (i, av) in args_flag_values(args, flag).iter().enumerate() {
                if let ArgsValue::String { string } = av {
                    payload.set_string(
                        &format!("flag_{}_{i}", flag as char),
                        string.to_string_lossy(),
                    );
                }
            }
        }

        crate::events::events_fire(&name, payload, item);
    }
}

/// Lets a waiting item go on: the queue runs it next time round. A stale
/// ID does nothing.
pub fn cmdq_continue(id: ItemId) {
    let found = ITEMS.with_borrow_mut(|items| {
        items.get_mut(&id).map(|item| item.flags &= !CMDQ_WAITING).is_some()
    });
    if !found {
        log_debug!("cmdq_continue: item {} is gone", id);
    }
}

/// The item a waiter kept, or null when it kept none. A waiting item
/// stays in its queue until its waiter continues it, so an ID that finds
/// nothing is a fault: it is logged (and stops debug builds), and the
/// waiter goes on as if it had kept no item. Only `src/cmd/run.rs`
/// calls it: every waiting command goes on through its continuations.
pub fn waiter_item(id: Option<ItemId>) -> *mut CmdqItem {
    let Some(id) = id else {
        return null_mut();
    };
    let item = item_from_id(id);
    debug_assert!(item.is_some(), "waiting item {id} is gone");
    item.unwrap_or_else(|| {
        log_debug!("waiter_item: item {} is gone", id);
        null_mut()
    })
}

/// Takes an item out of its queue and the registry and frees it.
///
/// # Safety
/// `item` must be an item in a queue. It is freed: the pointer must not
/// be used after.
pub unsafe fn cmdq_remove(item: *mut CmdqItem) {
    unsafe {
        let id = (*item).id;
        if let Some(queue) = (*item).queue {
            // The item is nearly always the first one.
            with_queue(queue, |q| {
                if let Some(pos) = q.list.iter().position(|&p| p == id) {
                    q.list.remove(pos);
                }
            });
        }

        drop(item_unregister(id));
    }
}

/// Removes the items after `item` in its queue that belong to the same
/// group (the rest of a command list after an error).
///
/// # Safety
/// `item` must be an item in a queue.
pub unsafe fn cmdq_remove_group(item: *mut CmdqItem) {
    unsafe {
        if (*item).group == 0 {
            return;
        }
        let Some(queue) = (*item).queue else {
            return;
        };
        let id = (*item).id;
        let after: Vec<ItemId> = with_queue(queue, |q| {
            let pos = q.list.iter().position(|&p| p == id).unwrap_or(q.list.len());
            q.list.iter().skip(pos + 1).copied().collect()
        });
        let group = (*item).group;
        let to_remove: Vec<*mut CmdqItem> = after
            .into_iter()
            .filter_map(item_from_id)
            .filter(|&p| (*p).group == group)
            .collect();
        for this in to_remove {
            cmdq_remove(this);
        }
    }
}

/// The callback that stands for an empty command list.
pub fn cmdq_empty_command(_item: *mut CmdqItem) -> CmdRetval {
    CmdRetval::Normal
}

/// Makes an item for every command of `cmdlist`, sharing `state` (a new
/// state when null).
///
/// # Safety
/// `state` must be null or valid.
pub unsafe fn cmdq_get_command(cmdlist: &CmdList, state: Option<&SharedCmdqState>) -> NewItems {
    unsafe {
        let mut items = Vec::new();

        if cmdlist.commands().next().is_none() {
            return cmdq_get_closure("cmdq_empty_command", cmdq_empty_command);
        }

        let state = match state {
            Some(state) => state.clone(),
            None => cmdq_new_state(null_mut(), None, CmdqStateFlags::empty()),
        };

        for cmd in cmdlist.commands() {
            let mut item = item_new(cmd.entry.name, CmdqType::Command, state.clone());
            item.group = cmd.group;
            // The item holds the list, so the command stays put.
            item.cmdlist = Some(cmdlist.clone());
            item.cmd = cmd;

            items.push(item_register(item));
        }
        NewItems(items)
    }
}

/// Resolves a command's -t or -s into `fs`, as its entry asks.
pub unsafe fn cmdq_find_flag(
    item: *mut CmdqItem,
    fs: *mut CmdFindState,
    flag: *const CmdEntryFlag,
) -> CmdRetval {
    unsafe {
        if (*flag).flag == 0 {
            *fs = with_client_opt(cmdq_target_client_id(item), |c| CmdFindState::from_client(c, CmdFindFlags::empty()))
                .unwrap_or_else(|| CmdFindState::cleared(CmdFindFlags::empty()));
            return CmdRetval::Normal;
        }

        let value = args_get(cmd_get_args((*item).cmd), (*flag).flag).map(CStr::to_bytes);
        let Some(found) = cmd_find_target(item, value, (*flag).type_, (*flag).flags) else {
            *fs = CmdFindState::cleared(CmdFindFlags::empty());
            return CmdRetval::Error;
        };
        *fs = found;

        CmdRetval::Normal
    }
}

/// Adds the command an item runs to the server message log.
pub unsafe fn cmdq_add_message(item: *mut CmdqItem) {
    unsafe {
        let state = (*item).state.clone();

        let tmp = cmd_print(&*(*item).cmd);
        with_client_opt(cmdq_client_id(item), |c| {
            let Some(c) = c else {
                server_add_message!("command: {}", tmp);
                return;
            };
            let uid = proc_get_peer_uid(c.peer);
            let user = if uid != -1i32 as uid_t && uid != getuid() {
                match user_name(uid) {
                    Some(name) => ByteText([&b"["[..], &name, b"]"].concat()),
                    None => ByteText::from("[unknown]"),
                }
            } else {
                ByteText::default()
            };
            if !client_get_session(c).is_null() && (*state.as_ptr()).event.key != KEYC_NONE {
                let key = key_string_lookup_key((*state.as_ptr()).event.key, 0);
                server_add_message!("{}{} key {}: {}", c.name, user, key, tmp);
            } else {
                server_add_message!("{}{} command: {}", c.name, user, tmp);
            }
        });
    }
}

/// Runs a command item: resolves its targets, runs the exec, prints
/// the control mode guards and fires the after- hook.
#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
pub unsafe fn cmdq_fire_command(item: *mut CmdqItem) -> CmdRetval {

    unsafe {
        let name = cmdq_name((*item).client);
        let state = (*item).state.clone();
        let cmd = (*item).cmd;
        let saved = (*item).client;

        // Commands of a client that has gone away do not run.
        if (*item).client.and_then(|id| with_client(id, |c| c.flags.intersects(ClientFlag::DEAD))) == Some(true) {
            return CmdRetval::Error;
        }

        if CFG_FINISHED.load(atomic::Ordering::Acquire) {
            cmdq_add_message(item);
        }
        if log_get_level() > 1 {
            let tmp = cmd_print(&*cmd);
            log_debug!("{} {}: ({}) {}", function_name!(), name, (*item).group, tmp);
        }

        let flags = state
            .borrow()
            .flags
            .intersects(CmdqStateFlags::CMDQ_STATE_CONTROL);
        cmdq_guard(item, "begin", flags);

        // Run on every way out, with what the command returned.
        let finish = move |retval: CmdRetval| {
            let mut fs: CmdFindState;
            let mut fsp: *mut CmdFindState;

            (*item).client = saved;
            if retval == CmdRetval::Error {
                fsp = null_mut();
                if cmd_find_valid_state(&(*item).target) {
                    fsp = &raw mut (*item).target;
                } else if cmd_find_valid_state(&(*(*item).state.as_ptr()).current) {
                    fsp = &raw mut (*(*item).state.as_ptr()).current;
                } else if let Some(found) = with_client_opt(cmdq_client_id(item), |c| CmdFindState::from_client(c, CmdFindFlags::empty())) {
                    fs = found;
                    fsp = &raw mut fs;
                }
                cmdq_insert_hook!(
                    if !fsp.is_null() { (*fsp).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()) } else { null_mut() },
                    item,
                    fsp,
                    "command-error"
                );
                cmdq_guard(item, "error", flags);
            } else {
                cmdq_guard(item, "end", flags);
            }
            retval
        };

        let args = cmd_get_args(cmd);
        let entry = cmd_get_entry(cmd);
        let tc: Option<ClientId>;
        let mut fs: CmdFindState;
        let fsp: *mut CmdFindState;
        let mut quiet = 0;

        // A read-only control client runs only commands marked
        // read-only (upstream 610bf013, after 3.8).
        if flags
            && saved.and_then(|id| with_client(id, |c| c.flags.intersects(ClientFlag::READONLY))) == Some(true)
            && !entry.flags.intersects(CmdFlag::CMD_READONLY)
        {
            cmdq_error!(item, "client is read-only");
            return finish(CmdRetval::Error);
        }

        if (*item).client.is_none() {
            (*item).client = cmd_find_client(item, None, 1);
        }

        if entry.flags.intersects(CmdFlag::CMD_CLIENT_CANFAIL) {
            quiet = 1;
        }
        if entry.flags.intersects(CmdFlag::CMD_CLIENT_CFLAG) {
            tc = {
                let value = args_get(args, b'c').map(CStr::to_bytes);
                cmd_find_client(item, value, quiet)
            };
            if tc.is_none() && quiet == 0 {
                return finish(CmdRetval::Error);
            }
        } else if entry.flags.intersects(CmdFlag::CMD_CLIENT_TFLAG) {
            tc = {
                let value = args_get(args, b't').map(CStr::to_bytes);
                cmd_find_client(item, value, quiet)
            };
            if tc.is_none() && quiet == 0 {
                return finish(CmdRetval::Error);
            }
        } else {
            tc = cmd_find_client(item, None, 1);
        }
        (*item).target_client = tc;

        if cmdq_find_flag(item, &raw mut (*item).source, &entry.source) == CmdRetval::Error {
            return finish(CmdRetval::Error);
        }
        if cmdq_find_flag(item, &raw mut (*item).target, &entry.target) == CmdRetval::Error {
            return finish(CmdRetval::Error);
        }

        // log_debug_!("entry_name: {}", PercentS((*entry).name));

        let retval = cmd_run(item, entry.exec);
        if retval == CmdRetval::Error {
            return finish(retval);
        }

        if entry.flags.intersects(CmdFlag::CMD_AFTERHOOK) {
            fsp = if cmd_find_valid_state(&(*item).target) {
                &raw mut (*item).target
            } else if cmd_find_valid_state(&(*(*item).state.as_ptr()).current) {
                &raw mut (*(*item).state.as_ptr()).current
            } else if let Some(found) = with_client_opt(cmdq_client_id(item), |c| CmdFindState::from_client(c, CmdFindFlags::empty())) {
                fs = found;
                &raw mut fs
            } else {
                return finish(retval);
            };
            cmdq_insert_hook!((*fsp).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()), item, fsp, "after-{}", entry.name);
        }
        finish(retval)
    }
}

/// Makes an item that calls `f` when it runs. What `f` holds is dropped
/// when it has run, or with the item if it never runs.
pub fn cmdq_get_closure(name: &'static str, f: impl FnOnce(*mut CmdqItem) -> CmdRetval + 'static) -> NewItems {
    let state = Rc::new(RefCell::new(CmdqState {
        flags: CmdqStateFlags::empty(),
        formats: None,
        event: KeyEvent::new(KEYC_NONE),
        current: CmdFindState::cleared(CmdFindFlags::empty()),
    }));
    let mut item = item_new(name, CmdqType::Callback, state);
    item.cb = ItemCallback::Closure(Box::new(f));
    NewItems(vec![item_register(item)])
}

/// A callback item that reports `error` when it runs.
pub fn cmdq_get_error(error: &[u8]) -> NewItems {
    let error = ByteText::from(error);
    cmdq_get_closure("cmdq_error_callback", move |item| {
        // SAFETY: the queue passes the running item.
        unsafe { cmdq_error!(item, "{}", error) };
        CmdRetval::Normal
    })
}

/// Makes the item that handles a key read from a client (or sent with
/// send-keys -K) when it runs, after the commands queued before it.
pub fn cmdq_get_key(event: KeyEvent, bytes: KeyBytes) -> NewItems {
    let state = Rc::new(RefCell::new(CmdqState {
        flags: CmdqStateFlags::empty(),
        formats: None,
        event: KeyEvent::new(KEYC_NONE),
        current: CmdFindState::cleared(CmdFindFlags::empty()),
    }));
    let mut item = item_new("server_client_key_callback", CmdqType::Callback, state);
    item.cb = ItemCallback::Key(event, bytes);
    NewItems(vec![item_register(item)])
}

/// Runs a callback item. An item fires once, so its callback is taken
/// out of it.
pub unsafe fn cmdq_fire_callback(item: *mut CmdqItem) -> CmdRetval {
    unsafe {
        match std::mem::replace(&mut (*item).cb, ItemCallback::None) {
            ItemCallback::Closure(f) => f(item),
            ItemCallback::Key(event, bytes) => server_client_key_callback(item, event, &bytes),
            ItemCallback::None => unreachable!("a callback item fires once"),
        }
    }
}

/// Runs the items of a client's queue (or the global queue without one)
/// until it is empty or an item waits. Returns how many ran. The client
/// is not borrowed: the items borrow it as they need.
pub unsafe fn cmdq_next(c: Option<ClientId>) -> u32 {
    thread_local! {
        /// Number of the last command item run, for logs.
        static NUMBER: Cell<u32> = const { Cell::new(0) };
    }
    let mut items = 0;
    let mut retval: CmdRetval;

    unsafe {
        let queue = queue_ref(c);
        let name = cmdq_name(c);
        let front = || with_queue(queue, |q| q.list.front().copied());

        let Some(first) = front() else {
            // log_debug!("{} {}: empty", function_name!(), name);
            return 0;
        };
        if item_from_id(first).is_some_and(|i| (*i).flags & CMDQ_WAITING != 0) {
            // Too noisy:
            // log_debug!("{} {}: waiting", function_name!(), name);
            return 0;
        }

        log_debug!("{} {}: enter", function_name!(), name);
        let waiting = loop {
            let Some(first) = front() else {
                break false;
            };
            with_queue(queue, |q| q.item = Some(first));
            let Some(item) = item_from_id(first) else {
                // Not reached: an item leaves its queue before the
                // registry.
                with_queue(queue, |q| q.list.pop_front());
                continue;
            };
            log_debug!(
                "{} {}: {} ({}), flags {}",
                function_name!(),
                name,
                (*item).name(),
                (*item).type_ as i32,
                (*item).flags
            );

            if (*item).flags & CMDQ_WAITING != 0 {
                break true;
            }

            if !(*item).flags & CMDQ_FIRED != 0 {
                (*item).time = libc::time(null_mut());
                NUMBER.set(NUMBER.get() + 1);
                (*item).number = NUMBER.get();

                match (*item).type_ {
                    CmdqType::Command => {
                        retval = cmdq_fire_command(item);

                        if retval == CmdRetval::Error {
                            cmdq_remove_group(item);
                        }
                    }
                    CmdqType::Callback => retval = cmdq_fire_callback(item),
                }
                (*item).flags |= CMDQ_FIRED;

                if retval == CmdRetval::Wait {
                    (*item).flags |= CMDQ_WAITING;
                    break true;
                }
                items += 1;
            }
            cmdq_remove(item);
        };
        if waiting {
            log_debug!("{} {}: exit (wait)", function_name!(), name);
        } else {
            with_queue(queue, |q| q.item = None);

            log_debug!("{} {}: exit (empty)", function_name!(), name);
        }
        items
    }
}

/// The item a queue is running now, or null when it runs nothing or the
/// item waits.
pub unsafe fn cmdq_running(c: Option<ClientId>) -> *mut CmdqItem {
    unsafe {
        let Some(item) = with_queue(queue_ref(c), |q| q.item).and_then(item_from_id) else {
            return null_mut();
        };
        if (*item).flags & CMDQ_WAITING != 0 {
            return null_mut();
        }
        item
    }
}

/// Writes a %begin, %end or %error guard to a control client.
pub unsafe fn cmdq_guard(item: *mut CmdqItem, guard: &str, flags: bool) {
    unsafe {
        let t = (*item).time;
        let number = (*item).number;

        if let Some(c) = cmdq_client_id(item) {
            with_client_mut(c, |c| {
                if c.flags.intersects(ClientFlag::CONTROL) {
                    control_write_guard(c, guard, t, number, flags);
                }
            });
        }
    }
}

/// Show output from a command to the item's client. Since 3.8 the output
/// is shown as it is, without escaping.
pub unsafe fn cmdq_print_data(item: *mut CmdqItem, evb: &mut Evbuffer) {
    unsafe {
        server_client_print(cmdq_client_id(item), 1, evb);
    }
}

/// Shows `data` to the item's client as it is, bytes that are not UTF-8
/// included, as `cmdq_print` does in 3.8.
///
/// # Safety
/// `item` must be a valid queue item.
pub unsafe fn cmdq_print_bytes(item: *mut CmdqItem, data: &[u8]) {
    unsafe {
        let mut evb = Evbuffer::new();
        evb.add(data);
        cmdq_print_data(item, &mut evb);
    }
}

macro_rules! cmdq_print {
   ($item:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::cmd::queue::cmdq_print_fmt($item, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use cmdq_print;

/// Prints a line of command output to the item's client (or the
/// pane in view mode when it has a session).
pub unsafe fn cmdq_print_fmt(item: *mut CmdqItem, args: std::fmt::Arguments) {
    unsafe {
        let mut evb = Evbuffer::new();
        evb.add_printf(args);
        cmdq_print_data(item, &mut evb);
    }
}

macro_rules! cmdq_error {
   ($item:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::cmd::queue::cmdq_error_fmt($item, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use cmdq_error;
/// Reports a command error where 3.8 does: a configuration cause while
/// it loads, the message log after, the client's output, or a status
/// message for an attached client.
pub unsafe fn cmdq_error_fmt(item: *mut CmdqItem, args: std::fmt::Arguments) {
    unsafe {
        let c = cmdq_client_id(item);
        let cmd = (*item).cmd;

        // The bytes as 3.8 prints them: a name that is not UTF-8 stays
        // as it is.
        let mut msg = crate::text_bytes::text_bytes(args);
        let text = ByteText(msg.clone());

        log_debug!("cmdq_error: {}", text);

        let Some(c) = c else {
            // While the configuration loads the error is a cause, shown
            // when it is done. Later it goes to the message log. A
            // callback item has no command and so no source.
            let (file, line) = if cmd.is_null() { (None, 0) } else { cmd_get_source(cmd) };
            let finished = CFG_FINISHED.load(atomic::Ordering::Acquire);
            match (finished, file) {
                (false, Some(file)) => cfg_add_cause!("{}:{}: {}", file, line, text),
                (false, None) => cfg_add_cause!("{}", text),
                (true, Some(file)) => server_add_message!("message: {}:{}: {}", file, line, text),
                (true, None) => server_add_message!("message: {}", text),
            }
            return;
        };
        // The client is borrowed per step.
        let read = with_client(c, |c| {
            (client_get_session(c).is_null(), c.flags.intersects(ClientFlag::CONTROL), c.flags.intersects(ClientFlag::UTF8), c.name.clone())
        });
        let Some((detached, control, utf8, name)) = read else {
            return;
        };
        if detached || control {
            server_add_message!("{} message: {}", name, text);
            if !utf8 {
                msg = utf8_sanitize(&msg);
            }
            let msg = ByteText(msg);
            if control {
                with_client_mut(c, |c| control_write!(c, "{}", msg));
            } else {
                with_client(c, |c| file_error!(Some(c), "{}\n", msg));
            }
            with_client_mut(c, |c| c.retval = 1);
        } else {
            if let Some(first) = msg.first_mut() {
                *first = first.to_ascii_uppercase();
            }
            status_message_set_for!(Some(c), -1, 1, false, false, "{}", ByteText(msg));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::parse::tests::init_globals;
    use crate::cmd::parse::cmd_parse_from_string;

    /// A callback item that is in the registry but in no queue.
    fn new_item() -> ItemId {
        let items = cmdq_get_closure("nothing", |_item| CmdRetval::Normal);
        assert_eq!(items.0.len(), 1);
        items.0[0]
    }

    /// Removes an item made by `new_item`.
    fn remove(id: ItemId) {
        let item = item_from_id(id).expect("the item is there");
        // SAFETY: the item is in no queue and nothing else uses it.
        unsafe { cmdq_remove(item) };
    }

    fn flags(id: ItemId) -> i32 {
        ITEMS.with_borrow(|items| items[&id].flags)
    }

    #[test]
    fn ids_are_not_reused() {
        let a = new_item();
        let b = new_item();
        assert!(b > a);
        remove(a);
        remove(b);
        assert!(new_item() > b);
    }

    #[test]
    fn continue_lets_a_waiting_item_go_on() {
        let id = new_item();
        ITEMS.with_borrow_mut(|items| items.get_mut(&id).unwrap().flags |= CMDQ_WAITING | CMDQ_FIRED);
        cmdq_continue(id);
        assert_eq!(flags(id), CMDQ_FIRED);
        remove(id);
    }

    #[test]
    fn a_stale_id_finds_nothing() {
        let id = new_item();
        remove(id);
        assert!(item_from_id(id).is_none());
        cmdq_continue(id);
        assert!(waiter_item(None).is_null());
    }

    #[test]
    fn the_items_of_a_list_share_its_state() {
        // SAFETY: the parsed list and its items are dropped in this test,
        // and nothing queues them.
        unsafe {
            init_globals();
            let cmdlist = cmd_parse_from_string("list-keys; list-buffers", None).unwrap();
            let state = cmdq_new_state(null_mut(), None, CmdqStateFlags::CMDQ_STATE_NOHOOKS);
            let items = cmdq_get_command(&cmdlist, Some(&state));
            drop(cmdlist);
            assert_eq!(items.0.len(), 2);
            assert_eq!(Rc::strong_count(&state), 3);
            drop(state);
            let first = item_from_id(items.0[0]).unwrap();
            assert!(cmdq_get_flags(first).intersects(CmdqStateFlags::CMDQ_STATE_NOHOOKS));
            assert!(Rc::ptr_eq(&(*first).state, &cmdq_get_state(item_from_id(items.0[1]).unwrap())));
            for id in items.0 {
                cmdq_remove(item_from_id(id).unwrap());
            }
        }
    }

    #[test]
    #[should_panic(expected = "is gone")]
    #[cfg(debug_assertions)]
    fn a_waiter_with_a_stale_id_stops_debug_builds() {
        let id = new_item();
        remove(id);
        waiter_item(Some(id));
    }
}
