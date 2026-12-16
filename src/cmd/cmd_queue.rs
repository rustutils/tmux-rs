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
use std::collections::BTreeMap;
use std::ffi::{CStr, c_void};
use std::mem::zeroed;
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::atomic;

use tmux_event::{Evbuffer, evbuffer_add, evbuffer_add_vprintf, evbuffer_free, evbuffer_new};
use tmux_log::{fatalx, log_get_level};

use crate::arguments::{
    args_count, args_entry_list, args_flag_values, args_get, args_print, args_string,
};
use crate::cfg::{CFG_FINISHED, cfg_add_cause};
use crate::cmd::cmd_find::{
    cmd_find_clear_state, cmd_find_client, cmd_find_copy_state, cmd_find_from_client,
    cmd_find_target, cmd_find_valid_state,
};
use crate::cmd::{
    Cmd, cmd_get_args, cmd_get_entry, cmd_get_group, cmd_get_source, cmd_list_commands,
    cmd_list_free, cmd_print,
};
use crate::control::{control_write, control_write_guard};
use crate::file::file_error;
use crate::format::{
    FORMAT_NONE, FormatFlags, FormatTree, format_add, format_create, format_free, format_merge,
};
use crate::key_bytes::KeyBytes;
use crate::key_string::key_string_lookup_key;
use crate::libc::{time_t, uid_t};
use crate::message_log::server_add_message;
use crate::proc::proc_get_peer_uid;
use crate::server_client::{
    client_from_id, client_get_session, client_to_id, server_client_key_callback,
    server_client_print,
};
use crate::session::session_from_id;
use crate::status::status_message_set;
use crate::text_bytes::ByteText;
use crate::utf8::utf8_sanitize_;
use crate::{
    ArgsValue, Client, ClientFlag, ClientId, CmdEntryFlag, CmdFindFlags, CmdFindState, CmdFlag,
    CmdListInner, CmdRetval, CmdqCb, CmdqStateFlags, KEYC_NONE, KeyEvent, Session, args_get_, c,
    cstr_to_str, cstr_to_string_lossy, libc,
};

// #define cmdq_get_callback(cb, data) cmdq_get_callback1(#cb, cb, data)
macro_rules! cmdq_get_callback {
    ($cb:ident, $data:expr) => {
        $crate::cmd::cmd_queue::cmdq_get_callback1(stringify!($cb), Some($cb), $data)
    };
}
pub(crate) use cmdq_get_callback;

use crate::libc::{getpwuid, getuid};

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

    pub cmdlist: *mut CmdListInner,
    pub cmd: *mut Cmd,

    /// What a callback item runs, taken out when it fires.
    pub cb: ItemCallback,
}

/// What a callback item runs.
pub enum ItemCallback {
    /// Nothing: a command item, or a callback that has fired.
    None,
    /// A C-shaped callback with its data. Never None.
    Fn(CmdqCb, *mut c_void),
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

    pub formats: *mut FormatTree,

    pub event: KeyEvent,
    pub current: CmdFindState,
}

impl Drop for CmdqState {
    fn drop(&mut self) {
        if !self.formats.is_null() {
            // SAFETY: the formats were made by format_create for this
            // state alone and nothing else frees them.
            unsafe { format_free(self.formats) };
        }
    }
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
    /// cmdq_get_callback1), appended to a queue or inserted after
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
    ITEMS.with_borrow_mut(|items| items.get_mut(&id).map(|b| &mut **b as *mut CmdqItem))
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
        cmdlist: null_mut(),
        cmd: null_mut(),
        cb: ItemCallback::None,
    }
}

thread_local! {
    /// The global queue, for commands without a client (hooks, the
    /// configuration before a client attaches).
    static GLOBAL_QUEUE: RefCell<CmdqList> = RefCell::new(CmdqList::default());
}

/// Runs `f` on a queue. `f` only looks at the queue and calls nothing
/// that could reach a client or another queue.
///
/// # Safety
/// No reference to the client's queue may be alive. A client's queue
/// is there while its client is in the registry, and a client is freed
/// only when its queue is empty, so a queued item's client is there.
unsafe fn with_queue<R>(queue: QueueRef, f: impl FnOnce(&mut CmdqList) -> R) -> R {
    match queue {
        QueueRef::Global => GLOBAL_QUEUE.with_borrow_mut(f),
        QueueRef::Client(id) => {
            // SAFETY: a client in the registry is valid, and the caller
            // guarantees nothing else borrows its queue.
            let queue = unsafe { client_from_id(id).map(|c| &mut (*c).queue) };
            match queue {
                Some(q) => f(q),
                None => fatalx("queue of a freed client"),
            }
        }
    }
}

/// The queue of client `c`, or the global queue when null.
///
/// # Safety
/// `c` must be null or a client in the registry.
unsafe fn queue_ref(c: *mut Client) -> QueueRef {
    unsafe { client_to_id(c).map_or(QueueRef::Global, QueueRef::Client) }
}

/// Name of a command queue for logs: the client name in angle brackets,
/// or `<global>`.
pub fn cmdq_name(c: Option<&Client>) -> String {
    let Some(c) = c else {
        return "<global>".to_string();
    };
    if c.name.is_empty() {
        format!("<{:p}>", c as *const Client)
    } else {
        format!("<{}>", c.name)
    }
}


/// The item's name for the log, "[name/id]".
///
/// # Safety
/// `item` must be valid.
pub unsafe fn cmdq_get_name(item: *mut CmdqItem) -> String {
    unsafe { (*item).name() }
}

/// The client the item runs for: its queue's client, or the client a
/// global queue item took when it fired. Null when there is none.
pub unsafe fn cmdq_get_client(item: *mut CmdqItem) -> *mut Client {
    unsafe {
        (*item)
            .client
            .and_then(|id| client_from_id(id))
            .unwrap_or(null_mut())
    }
}

/// The client -t named (or the item's client), set when the item fires.
pub unsafe fn cmdq_get_target_client(item: *mut CmdqItem) -> *mut Client {
    unsafe {
        (*item)
            .target_client
            .and_then(|id| client_from_id(id))
            .unwrap_or(null_mut())
    }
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

/// The key event that queued the item. The pointer is into the shared
/// state and valid while the item is.
pub unsafe fn cmdq_get_event(item: *mut CmdqItem) -> *mut KeyEvent {
    unsafe { &raw mut (*(*item).state.as_ptr()).event }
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
/// `current` and `event` must be null or valid.
pub unsafe fn cmdq_new_state(
    current: *const CmdFindState,
    event: *const KeyEvent,
    flags: CmdqStateFlags,
) -> SharedCmdqState {
    unsafe {
        let mut state = CmdqState {
            flags,
            formats: null_mut(),
            event: event.as_ref().copied().unwrap_or(KeyEvent::new(KEYC_NONE)),
            current: CmdFindState::default(),
        };
        if !current.is_null() && cmd_find_valid_state(current) {
            cmd_find_copy_state(&raw mut state.current, current);
        } else {
            cmd_find_clear_state(&raw mut state.current, CmdFindFlags::empty());
        }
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
        if !current.is_null() {
            return cmdq_new_state(current, &raw mut (*p).event, (*p).flags);
        }
        cmdq_new_state(&raw mut (*p).current, &raw mut (*p).event, (*p).flags)
    }
}

macro_rules! cmdq_add_format {
   ($state:expr, $key:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::cmd::cmd_queue::cmdq_add_format_($state, $key, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use cmdq_add_format;

/// The state's own format tree, made when first asked for.
///
/// # Safety
/// The pointer is valid while the state is.
unsafe fn cmdq_state_formats(state: &SharedCmdqState) -> *mut FormatTree {
    unsafe {
        let p = state.as_ptr();
        if (*p).formats.is_null() {
            (*p).formats = format_create(null_mut(), null_mut(), FORMAT_NONE, FormatFlags::empty());
        }
        (*p).formats
    }
}

/// Adds a format to a state, for every item that shares it.
pub unsafe fn cmdq_add_format_(state: &SharedCmdqState, key: *const u8, args: std::fmt::Arguments) {
    unsafe {
        let value = args.to_string();
        format_add!(cmdq_state_formats(state), cstr_to_str(key), "{}", value);
    }
}

/// Merges a format tree into a state's formats.
pub unsafe fn cmdq_add_formats(state: &SharedCmdqState, ft: *mut FormatTree) {
    unsafe {
        format_merge(cmdq_state_formats(state), ft);
    }
}

/// Merges the item's command name and its state's formats into `ft`.
pub unsafe fn cmdq_merge_formats(item: *mut CmdqItem, ft: *mut FormatTree) {
    unsafe {
        if !(*item).cmd.is_null() {
            let entry = cmd_get_entry((*item).cmd);
            format_add!(ft, "command", "{}", entry.name);
        }

        let formats = (*item).state.borrow().formats;
        if !formats.is_null() {
            format_merge(ft, formats);
        }
    }
}

/// Appends new items to the queue of client `c` (the global queue when
/// null) and returns the last of them.
///
/// # Safety
/// `c` must be null or a client in the registry.
pub unsafe fn cmdq_append(c: *mut Client, items: NewItems) -> *mut CmdqItem {
    let __func__ = "cmdq_append";

    unsafe {
        let queue = queue_ref(c);

        let mut last = null_mut();
        for id in items.0 {
            let Some(item) = item_from_id(id) else {
                continue;
            };
            (*item).client = client_to_id(c);
            (*item).queue = Some(queue);
            with_queue(queue, |q| q.list.push_back(id));
            log_debug!("{} {}: {}", __func__, cmdq_name(c.as_ref()), (*item).name());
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
        let c = client_id.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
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
                cmdq_name(c.as_ref()),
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
        crate::cmd::cmd_queue::cmdq_insert_hook_($s, $item, $current, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use cmdq_insert_hook;

/// Fires the hook event named by `format_args` for the item's command,
/// with its arguments and flags in the payload, unless its state says
/// no hooks.
pub unsafe fn cmdq_insert_hook_(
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
            payload.set_string(&format!("argument_{i}"), cstr_to_string_lossy(args_string(args, i)));
        }
        for ae in args_entry_list(args) {
            let flag = (*ae).flag;
            let value = args_get(args, flag);
            let key = format!("flag_{}", flag as char);
            if value.is_null() {
                payload.set_string(&key, "1");
            } else {
                payload.set_string(&key, cstr_to_string_lossy(value));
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
        if !(*item).cmdlist.is_null() {
            cmd_list_free((*item).cmdlist);
        }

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
pub unsafe fn cmdq_empty_command(_item: *mut CmdqItem, _data: *mut c_void) -> CmdRetval {
    CmdRetval::Normal
}

/// Makes an item for every command of `cmdlist`, sharing `state` (a new
/// state when null).
///
/// # Safety
/// `cmdlist` must be a valid command list and `state` null or valid.
pub unsafe fn cmdq_get_command(cmdlist: *mut CmdListInner, state: Option<&SharedCmdqState>) -> NewItems {
    unsafe {
        let mut items = Vec::new();

        let cmds = cmd_list_commands(cmdlist);
        if cmds.is_empty() {
            return cmdq_get_callback!(cmdq_empty_command, null_mut());
        }

        let state = match state {
            Some(state) => state.clone(),
            None => cmdq_new_state(null_mut(), null_mut(), CmdqStateFlags::empty()),
        };

        for &cmd in cmds {
            let entry = cmd_get_entry(cmd);

            let mut item = item_new(entry.name, CmdqType::Command, state.clone());
            item.group = cmd_get_group(cmd);
            item.cmdlist = cmdlist;
            item.cmd = cmd;
            (*cmdlist).references += 1;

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
            cmd_find_from_client(fs, cmdq_get_target_client(item), CmdFindFlags::empty());
            return CmdRetval::Normal;
        }

        let value = args_get(cmd_get_args((*item).cmd), (*flag).flag);
        let value = (!value.is_null()).then(|| CStr::from_ptr(value.cast()).to_bytes());
        if cmd_find_target(fs, item, value, (*flag).type_, (*flag).flags) != 0 {
            cmd_find_clear_state(fs, CmdFindFlags::empty());
            return CmdRetval::Error;
        }

        CmdRetval::Normal
    }
}

/// Adds the command an item runs to the server message log.
pub unsafe fn cmdq_add_message(item: *mut CmdqItem) {
    unsafe {
        let c = cmdq_get_client(item);
        let state = (*item).state.clone();
        let user;

        let tmp = cmd_print((*item).cmd);
        if !c.is_null() {
            let uid = proc_get_peer_uid((*c).peer);
            if uid != -1i32 as uid_t && uid != getuid() {
                let pw = getpwuid(uid);
                if !pw.is_null() {
                    let name = CStr::from_ptr((*pw).pw_name.cast()).to_bytes();
                    user = ByteText([b"[", name, b"]"].concat());
                } else {
                    user = ByteText::from("[unknown]");
                }
            } else {
                user = ByteText::default();
            }
            if !client_get_session(c).is_null() && (*state.as_ptr()).event.key != KEYC_NONE {
                let key = key_string_lookup_key((*state.as_ptr()).event.key, 0);
                server_add_message!("{}{} key {}: {}", (*c).name, user, key, tmp);
            } else {
                server_add_message!("{}{} command: {}", (*c).name, user, tmp);
            }
        } else {
            server_add_message!("command: {}", tmp);
        }
    }
}

/// Runs a command item: resolves its targets, runs the exec, prints
/// the control mode guards and fires the after- hook.
pub unsafe fn cmdq_fire_command(item: *mut CmdqItem) -> CmdRetval {
    let __func__ = "cmdq_fire_command";

    unsafe {
        let name = cmdq_name(cmdq_get_client(item).as_ref());
        let state = (*item).state.clone();
        let cmd = (*item).cmd;
        let args = cmd_get_args(cmd);
        let entry = cmd_get_entry(cmd);
        let tc;
        let saved = (*item).client;
        let mut retval;
        let mut fs: CmdFindState = zeroed();
        let mut fsp: *mut CmdFindState;
        let mut quiet = 0;
        let flags;

        // Commands of a client that has gone away do not run.
        if let Some(c) = (*item).client.and_then(|id| client_from_id(id))
            && (*c).flags.intersects(ClientFlag::DEAD)
        {
            return CmdRetval::Error;
        }

        'out: {
            if CFG_FINISHED.load(atomic::Ordering::Acquire) {
                cmdq_add_message(item);
            }
            if log_get_level() > 1 {
                let tmp = cmd_print(cmd);
                log_debug!("{} {}: ({}) {}", __func__, name, (*item).group, tmp);
            }

            flags = state
                .borrow()
                .flags
                .intersects(CmdqStateFlags::CMDQ_STATE_CONTROL);
            cmdq_guard(item, c!("begin"), flags);

            // A read-only control client runs only commands marked
            // read-only (upstream 610bf013, after 3.8).
            if flags
                && let Some(c) = saved.and_then(|id| client_from_id(id))
                && (*c).flags.intersects(ClientFlag::READONLY)
                && !entry.flags.intersects(CmdFlag::CMD_READONLY)
            {
                cmdq_error!(item, "client is read-only");
                retval = CmdRetval::Error;
                break 'out;
            }

            if (*item).client.is_none() {
                (*item).client = client_to_id(cmd_find_client(item, None, 1));
            }

            if entry.flags.intersects(CmdFlag::CMD_CLIENT_CANFAIL) {
                quiet = 1;
            }
            if entry.flags.intersects(CmdFlag::CMD_CLIENT_CFLAG) {
                tc = {
                    let value = args_get_(args, 'c');
                    let value = (!value.is_null()).then(|| CStr::from_ptr(value.cast()).to_bytes());
                    cmd_find_client(item, value, quiet)
                };
                if tc.is_null() && quiet == 0 {
                    retval = CmdRetval::Error;
                    break 'out;
                }
            } else if entry.flags.intersects(CmdFlag::CMD_CLIENT_TFLAG) {
                tc = {
                    let value = args_get_(args, 't');
                    let value = (!value.is_null()).then(|| CStr::from_ptr(value.cast()).to_bytes());
                    cmd_find_client(item, value, quiet)
                };
                if tc.is_null() && quiet == 0 {
                    retval = CmdRetval::Error;
                    break 'out;
                }
            } else {
                tc = cmd_find_client(item, None, 1);
            }
            (*item).target_client = client_to_id(tc);

            retval = cmdq_find_flag(item, &raw mut (*item).source, &entry.source);
            if retval == CmdRetval::Error {
                break 'out;
            }
            retval = cmdq_find_flag(item, &raw mut (*item).target, &entry.target);
            if retval == CmdRetval::Error {
                break 'out;
            }

            // log_debug_!("entry_name: {}", PercentS((*entry).name));

            retval = crate::cmd::run::cmd_run(item, entry.exec);
            if retval == CmdRetval::Error {
                break 'out;
            }

            if entry.flags.intersects(CmdFlag::CMD_AFTERHOOK) {
                fsp = if cmd_find_valid_state(&raw mut (*item).target) {
                    &raw mut (*item).target
                } else if cmd_find_valid_state(&raw mut (*(*item).state.as_ptr()).current) {
                    &raw mut (*(*item).state.as_ptr()).current
                } else if cmd_find_from_client(
                    &raw mut fs,
                    cmdq_get_client(item),
                    CmdFindFlags::empty(),
                ) == 0
                {
                    &raw mut fs
                } else {
                    break 'out;
                };
                cmdq_insert_hook!((*fsp).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()), item, fsp, "after-{}", entry.name);
            }
        }

        (*item).client = saved;
        if retval == CmdRetval::Error {
            fsp = null_mut();
            if cmd_find_valid_state(&raw mut (*item).target) {
                fsp = &raw mut (*item).target;
            } else if cmd_find_valid_state(&raw mut (*(*item).state.as_ptr()).current) {
                fsp = &raw mut (*(*item).state.as_ptr()).current;
            } else if cmd_find_from_client(
                &raw mut fs,
                cmdq_get_client(item),
                CmdFindFlags::empty(),
            ) == 0
            {
                fsp = &raw mut fs;
            }
            cmdq_insert_hook!(
                if !fsp.is_null() { (*fsp).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()) } else { null_mut() },
                item,
                fsp,
                "command-error"
            );
            cmdq_guard(item, c!("error"), flags);
        } else {
            cmdq_guard(item, c!("end"), flags);
        }
        retval
    }
}

/// Makes an item that calls `cb` with `data` when it runs.
///
/// # Safety
/// `data` must be what `cb` expects when the item runs.
pub unsafe fn cmdq_get_callback1(name: &'static str, cb: CmdqCb, data: *mut u8) -> NewItems {
    unsafe {
        let state = cmdq_new_state(null_mut(), null_mut(), CmdqStateFlags::empty());
        let mut item = item_new(name, CmdqType::Callback, state);
        debug_assert!(cb.is_some(), "a callback item has a callback");
        item.cb = ItemCallback::Fn(cb, data.cast());
        NewItems(vec![item_register(item)])
    }
}

/// Makes an item that calls `f` when it runs. What `f` holds is dropped
/// when it has run, or with the item if it never runs.
pub fn cmdq_get_closure(name: &'static str, f: impl FnOnce(*mut CmdqItem) -> CmdRetval + 'static) -> NewItems {
    let state = Rc::new(RefCell::new(CmdqState {
        flags: CmdqStateFlags::empty(),
        formats: null_mut(),
        event: KeyEvent::new(KEYC_NONE),
        // A cleared target, as cmd_find_clear_state leaves it.
        current: CmdFindState {
            idx: -1,
            ..CmdFindState::default()
        },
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
        formats: null_mut(),
        event: KeyEvent::new(KEYC_NONE),
        // A cleared target, as cmd_find_clear_state leaves it.
        current: CmdFindState {
            idx: -1,
            ..CmdFindState::default()
        },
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
            ItemCallback::Fn(cb, data) => cb.expect("a callback item has a callback")(item, data),
            ItemCallback::Closure(f) => f(item),
            ItemCallback::Key(event, bytes) => server_client_key_callback(item, event, &bytes),
            ItemCallback::None => unreachable!("a callback item fires once"),
        }
    }
}

/// Runs the items of a client's queue (or the global queue when null)
/// until it is empty or an item waits. Returns how many ran.
pub unsafe fn cmdq_next(c: *mut Client) -> u32 {
    let __func__ = "cmdq_next";
    thread_local! {
        /// Number of the last command item run, for logs.
        static NUMBER: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }
    let mut items = 0;
    let mut retval: CmdRetval;

    unsafe {
        let queue = queue_ref(c);
        let name = cmdq_name(c.as_ref());
        let front = || with_queue(queue, |q| q.list.front().copied());

        'waiting: {
            let Some(first) = front() else {
                // log_debug!("{} {}: empty", __func__, name);
                return 0;
            };
            if item_from_id(first).is_some_and(|i| (*i).flags & CMDQ_WAITING != 0) {
                // Too noisy:
                // log_debug!("{} {}: waiting", __func__, name);
                return 0;
            }

            log_debug!("{} {}: enter", __func__, name);
            while let Some(first) = front() {
                with_queue(queue, |q| q.item = Some(first));
                let Some(item) = item_from_id(first) else {
                    // Not reached: an item leaves its queue before the
                    // registry.
                    with_queue(queue, |q| q.list.pop_front());
                    continue;
                };
                log_debug!(
                    "{} {}: {} ({}), flags {}",
                    __func__,
                    name,
                    (*item).name(),
                    (*item).type_ as i32,
                    (*item).flags
                );

                if (*item).flags & CMDQ_WAITING != 0 {
                    break 'waiting;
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
                        break 'waiting;
                    }
                    items += 1;
                }
                cmdq_remove(item);
            }
            with_queue(queue, |q| q.item = None);

            log_debug!("{} {}: exit (empty)", __func__, name);
            return items;
        } // 'waiting
        // waiting:
        log_debug!("{} {}: exit (wait)", __func__, name);
        items
    }
}

/// The item a queue is running now, or null when it runs nothing or the
/// item waits.
pub unsafe fn cmdq_running(c: *mut Client) -> *mut CmdqItem {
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
pub unsafe fn cmdq_guard(item: *mut CmdqItem, guard: *const u8, flags: bool) {
    unsafe {
        let c = cmdq_get_client(item);
        let t = (*item).time;
        let number = (*item).number;

        if !c.is_null() && (*c).flags.intersects(ClientFlag::CONTROL) {
            control_write_guard(c, cstr_to_str(guard), t, number, flags);
        }
    }
}

/// Show output from a command to the item's client. Since 3.8 the output
/// is shown as it is, without escaping.
pub unsafe fn cmdq_print_data(item: *mut CmdqItem, evb: *mut Evbuffer) {
    unsafe {
        server_client_print(cmdq_get_client(item), 1, evb);
    }
}

/// Shows `data` to the item's client as it is, bytes that are not UTF-8
/// included, as `cmdq_print` does in 3.8.
///
/// # Safety
/// `item` must be a valid queue item.
pub unsafe fn cmdq_print_bytes(item: *mut CmdqItem, data: &[u8]) {
    unsafe {
        let evb = evbuffer_new();
        if evb.is_null() {
            fatalx("out of memory");
        }
        evbuffer_add(evb, data.as_ptr().cast(), data.len());
        cmdq_print_data(item, evb);
        evbuffer_free(evb);
    }
}

macro_rules! cmdq_print {
   ($item:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::cmd::cmd_queue::cmdq_print_($item, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use cmdq_print;

/// Prints a line of command output to the item's client (or the
/// pane in view mode when it has a session).
pub unsafe fn cmdq_print_(item: *mut CmdqItem, args: std::fmt::Arguments) {
    unsafe {
        let evb = evbuffer_new();
        if evb.is_null() {
            fatalx("out of memory");
        }

        evbuffer_add_vprintf(evb, args);

        cmdq_print_data(item, evb);
        evbuffer_free(evb);
    }
}

macro_rules! cmdq_error {
   ($item:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::cmd::cmd_queue::cmdq_error_($item, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use cmdq_error;
/// Reports a command error where 3.8 does: a configuration cause while
/// it loads, the message log after, the client's output, or a status
/// message for an attached client.
pub unsafe fn cmdq_error_(item: *mut CmdqItem, args: std::fmt::Arguments) {
    unsafe {
        let c = cmdq_get_client(item);
        let cmd = (*item).cmd;

        // The bytes as 3.8 prints them: a name that is not UTF-8 stays
        // as it is.
        let mut msg = crate::text_bytes::text_bytes(args);
        let text = ByteText(msg.clone());

        log_debug!("cmdq_error: {}", text);

        if c.is_null() {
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
        } else if client_get_session(c).is_null() || (*c).flags.intersects(ClientFlag::CONTROL) {
            server_add_message!("{} message: {}", (*c).name, text);
            if !(*c).flags.intersects(ClientFlag::UTF8) {
                msg = utf8_sanitize_(&msg);
            }
            let msg = ByteText(msg);
            if (*c).flags.intersects(ClientFlag::CONTROL) {
                control_write!(c, "{}", msg);
            } else {
                file_error!(c, "{}\n", msg);
            }
            (*c).retval = 1;
        } else {
            if let Some(first) = msg.first_mut() {
                *first = first.to_ascii_uppercase();
            }
            status_message_set!(c, -1, 1, false, false, "{}", ByteText(msg));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_parse::cmd_parse_from_string;

    fn nothing(_item: *mut CmdqItem, _data: *mut c_void) -> CmdRetval {
        CmdRetval::Normal
    }

    /// A callback item that is in the registry but in no queue.
    fn new_item() -> ItemId {
        // SAFETY: the callback ignores its data.
        let items = unsafe { cmdq_get_callback1("nothing", Some(nothing), null_mut()) };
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
            crate::cmd_parse::tests::init_globals();
            let cmdlist = cmd_parse_from_string("list-keys; list-buffers", None).unwrap();
            let state = cmdq_new_state(null_mut(), null_mut(), CmdqStateFlags::CMDQ_STATE_NOHOOKS);
            let items = cmdq_get_command(cmdlist, Some(&state));
            cmd_list_free(cmdlist);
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
