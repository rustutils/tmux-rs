// Copyright (c) 2011 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::ptr::{NonNull, null_mut};
use std::sync::atomic;

use tmux_grid::{GRID_DEFAULT_CELL, GridCell};
use tmux_log::log_get_level;
use tmux_style::StyleRange;

use crate::cfg::CFG_FILES;
use crate::cmd::cmd_queue::{
    CmdqItem, ItemId, cmdq_get_client, cmdq_get_event, cmdq_get_target, cmdq_get_target_client,
    cmdq_merge_formats, item_from_id,
};
use crate::cmd::{cmd_mouse_pane, cmd_stringify_argv};
use crate::compat::HOST_NAME_MAX;
use crate::format_env::{format_bytes, format_engine_expand, format_to_cstring};
use crate::global::with_links;
use crate::libc::{getpwuid, getuid, memcpy__, time_t, uid_t};
use crate::links::{Winlink, WinlinkId};
use crate::names::parse_window_name;
use crate::options::{options_get_number___, options_get_string_};
use crate::osdep::{osdep_get_cwd, osdep_get_name};
use crate::paste::{PasteBuffer, paste_get_top};
use crate::proc::proc_get_peer_uid;
use crate::server::{MARKED_PANE, clients_iter, server_check_marked};
use crate::server_client::{
    client_from_id, client_get_last_session, client_get_session, client_to_id,
    server_client_is_default_key_table,
};
use crate::session::{NEXT_SESSION_ID, SESSIONS, session_alive, session_from_id};
use crate::status::status_get_range;
use crate::style::style_add;
use crate::timestamp::Timestamp;
use crate::tmux::{GLOBAL_S_OPTIONS, START_TIME, getversion, socket_path};
use crate::window::{
    pane_from_id, window_active_pane, window_from_id, window_linked_anywhere,
    window_linked_sessions, window_pane_window, winlink_get, winlink_window,
};
use crate::{
    _s, Client, ClientFlag, ClientId, CmdFindState, MouseEvent, PaneId, Screen, Session, SessionId,
    Window, WindowId, WindowMode, WindowPane, WindowPaneFlags, format_vars, function_name, libc,
    transmute_ptr, window_copy,
};

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone)]
    pub struct FormatFlags: i32 {
        const FORMAT_STATUS  = 1;
        const FORMAT_FORCE   = 2;
        const FORMAT_NOJOBS  = 4;
        const FORMAT_VERBOSE = 8;
        /// The pane's mode adds no formats: the tree is for the mode
        /// itself (copy mode's position line and styles), which gives
        /// its own values. Not in C.
        const FORMAT_NOMODE = 0x100;
    }
}

pub const FORMAT_NONE: i32 = 0;
pub const FORMAT_PANE: u32 = 0x80000000u32;
pub const FORMAT_WINDOW: u32 = 0x40000000u32;

/// A variable a mode adds to a tree with [`format_add_cb`].
pub type FormatCb = format_vars::VarFn;

/// The value of a variable, by its old name.
pub use crate::format_vars::VarValue as format_table_type;

#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
pub enum FormatType {
    Unknown,
    Session,
    Window,
    Pane,
}

/// An entry that `format_add`, `format_add_time` or `format_add_cb` put in a
/// format tree.
pub enum FormatEntry {
    /// A value, as bytes.
    Value(Vec<u8>),
    /// A time in seconds (`format_add_time`).
    Time(time_t),
    /// A callback, run the first time the entry is looked up and kept.
    Callback(FormatCb, std::cell::OnceCell<Vec<u8>>),
}

pub struct FormatTree {
    pub type_: FormatType,

    /// The client `format_defaults` was given, by ID.
    pub c: Option<ClientId>,
    pub s: Option<SessionId>,
    pub wl: Option<Winlink>,
    pub w: Option<WindowId>,
    pub wp: Option<PaneId>,
    /// The paste buffer the buffer_* formats describe, a copy taken when
    /// the tree was set up.
    pub pb: Option<PasteBuffer>,

    /// The queue item the tree was created for, by ID: the loops give
    /// their trees the same item, and -v of display-message prints
    /// through it.
    pub item: Option<ItemId>,
    /// The client the tree was created for, by ID. It owns the #() jobs
    /// the tree starts.
    pub client: Option<ClientId>,
    pub flags: FormatFlags,
    pub tag: u32,

    pub m: MouseEvent,

    /// The `format_add` entries by name, in name order as C's tree.
    pub tree: BTreeMap<Vec<u8>, FormatEntry>,
}

/// Is logging enabled?
pub fn format_logging(ft: &FormatTree) -> bool {
    log_get_level() != 0 || ft.flags.intersects(FormatFlags::FORMAT_VERBOSE)
}

pub unsafe fn format_merge(ft: *mut FormatTree, from: *mut FormatTree) {
    unsafe {
        for (key, fe) in &(*from).tree {
            if let FormatEntry::Value(v) = fe {
                (*ft).tree.insert(key.clone(), FormatEntry::Value(v.clone()));
            }
        }
    }
}

/// Adds what queue item `item` brings to a format tree: its formats and
/// mouse event. A read-only client's formats run no #() jobs (upstream
/// 610bf013, after 3.8).
pub unsafe fn format_create_add_item(ft: *mut FormatTree, item: *mut CmdqItem) {
    unsafe {
        let event = cmdq_get_event(item);
        let m = &(*event).m;
        let c = cmdq_get_client(item);

        if !c.is_null() && (*c).flags.intersects(ClientFlag::READONLY) {
            (*ft).flags |= FormatFlags::FORMAT_NOJOBS;
        }
        cmdq_merge_formats(item, ft);
        memcpy__(&raw mut (*ft).m, m);
    }
}

/// A new format tree for client `c` and queue item `item`, either may
/// be null. Free it with [`format_free`].
///
/// # Safety
/// `c` and `item` must be null or valid.
pub unsafe fn format_create(
    c: *mut Client,
    item: *mut CmdqItem,
    tag: i32,
    flags: FormatFlags,
) -> *mut FormatTree {
    // SAFETY: the caller passes a valid client or null.
    let client = unsafe { c.as_ref() }.map(|c| c.id);
    // SAFETY: the caller passes a valid item or null.
    let item_id = unsafe { item.as_ref() }.map(|item| item.id);
    debug_assert!(item_id.is_none_or(|id| item_from_id(id).is_some()), "a format tree's item is registered");
    let ft = Box::into_raw(Box::new(FormatTree {
        type_: FormatType::Unknown,
        c: None,
        s: None,
        wl: None,
        w: None,
        wp: None,
        pb: None,
        item: item_id,
        client,
        flags,
        tag: tag as u32,
        m: MouseEvent::default(),
        tree: BTreeMap::new(),
    }));
    if !item.is_null() {
        // SAFETY: the tree was just made, and the item is valid.
        unsafe { format_create_add_item(ft, item) };
    }
    ft
}

/// Frees a tree from [`format_create`].
///
/// # Safety
/// `ft` must come from [`format_create`] and not be used after.
pub unsafe fn format_free(ft: *mut FormatTree) {
    // SAFETY: the tree was made by Box::into_raw.
    drop(unsafe { Box::from_raw(ft) });
}

/// Logs every variable of a format tree. Does nothing when logging is
/// off, because walking the tree runs every format callback.
pub unsafe fn format_log_debug(ft: *mut FormatTree, prefix: *const u8) {
    if log_get_level() == 0 {
        return;
    }
    unsafe {
        let prefix = _s(prefix);
        format_each(ft, |key, value| {
            log_debug!(
                "{}: {}={}",
                prefix,
                String::from_utf8_lossy(key),
                String::from_utf8_lossy(value)
            );
        });
    }
}

/// The value of variable function `get` for a tree. The tree's
/// entities become references for this call only.
///
/// # Safety
/// The registries must hold valid entities, and nothing may change
/// them while the variable runs.
pub unsafe fn format_var_value(ft: &FormatTree, get: format_vars::VarFn) -> format_table_type {
    // SAFETY: the entities live in their registries for this call, and
    // no variable changes them.
    let vars = unsafe {
        format_vars::Vars {
            kind: ft.type_,
            session: ft.s.and_then(|id| session_from_id(id)).map(|s| &*s),
            winlink: ft.wl,
            window: ft.w.and_then(|id| window_from_id(id)).map(|w| &*w),
            pane: ft.wp.and_then(|id| pane_from_id(id)).map(|wp| &*wp),
            client: ft.c.and_then(|id| client_from_id(id)).map(|c| &*c),
            creator: ft.client.and_then(|id| client_from_id(id)).map(|c| &*c),
            buffer: ft.pb.as_ref(),
            mouse: &ft.m,
            host: &ServerVars,
        }
    };
    get(&vars)
}

/// The cells window-active-style and window-style make for pane `wp`
/// over its palette's colours, in that order, worked out now, each with
/// its style's `dim=`.
///
/// # Safety
/// `wp` must be a valid pane of a valid window. Nothing in it is
/// changed.
pub unsafe fn format_pane_styles(wp: *mut WindowPane) -> ((GridCell, u32), (GridCell, u32)) {
    unsafe {
        let oo = (*wp).options;
        let ft = format_create(
            null_mut(),
            null_mut(),
            (FORMAT_PANE | (*wp).id) as i32,
            FormatFlags::FORMAT_NOJOBS,
        );
        format_defaults(ft, null_mut(), None, None, NonNull::new(wp));
        let mut active = GRID_DEFAULT_CELL;
        crate::tty::tty_window_default_style(&raw mut active, wp);
        let active_dim = style_add(&mut active, oo, "window-active-style", ft).dim;
        let mut normal = GRID_DEFAULT_CELL;
        crate::tty::tty_window_default_style(&raw mut normal, wp);
        let dim = style_add(&mut normal, oo, "window-style", ft).dim;
        format_free(ft);
        ((active, active_dim.unsigned_abs()), (normal, dim.unsigned_abs()))
    }
}

/// The server's answers to the questions of the format variables.
struct ServerVars;

impl format_vars::VarsHost for ServerVars {
    fn host_name(&self) -> Option<Vec<u8>> {
        let mut host = [0u8; HOST_NAME_MAX + 1];
        // SAFETY: the buffer is as long as the length passed.
        if unsafe { libc::gethostname(host.as_mut_ptr().cast(), host.len()) } != 0 {
            return None;
        }
        let len = host.iter().position(|&b| b == 0).unwrap_or(host.len());
        Some(host[..len].to_vec())
    }

    fn pid(&self) -> u32 {
        std::process::id()
    }

    fn uid(&self) -> u32 {
        // SAFETY: getuid has no preconditions.
        unsafe { getuid() }
    }

    fn user(&self) -> Option<Vec<u8>> {
        // The user is looked up once, because getpwuid can be slow
        // (3.8). A failed lookup is tried again next time.
        static USER: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        if let Some(user) = USER.get() {
            return Some(user.clone());
        }
        // SAFETY: getpwuid returns null or an entry whose name stays
        // valid until the next getpwuid call, and the name is copied at
        // once.
        let user = unsafe {
            let pw = NonNull::new(getpwuid(getuid()))?;
            CStr::from_ptr((*pw.as_ptr()).pw_name.cast()).to_bytes().to_vec()
        };
        Some(USER.get_or_init(|| user).clone())
    }

    fn socket_path(&self) -> Vec<u8> {
        socket_path().to_bytes().to_vec()
    }

    fn version(&self) -> &'static str {
        getversion()
    }

    fn start_time(&self) -> Timestamp {
        START_TIME.get().copied().unwrap_or_default()
    }

    fn config_files(&self) -> Vec<Vec<u8>> {
        let files = CFG_FILES.lock().unwrap();
        files.iter().map(|file| file.to_bytes().to_vec()).collect()
    }

    fn next_session_id(&self) -> u32 {
        NEXT_SESSION_ID.load(atomic::Ordering::Relaxed)
    }

    fn session_count(&self) -> usize {
        // SAFETY: the session list is only changed between turns.
        unsafe { (*(&raw const SESSIONS)).len() }
    }

    fn session_windows(&self, s: SessionId) -> Vec<Winlink> {
        with_links(|l| l.windows(s))
    }

    fn session_current(&self, s: SessionId) -> Option<Winlink> {
        with_links(|l| l.current(s))
    }

    fn session_last_windows(&self, s: SessionId) -> Vec<Winlink> {
        with_links(|l| l.last_stack(s))
    }

    fn session_group(&self, s: SessionId) -> Option<format_vars::SessionGroup> {
        let (name, ids) = with_links(|l| {
            let name = l.group_of(s)?.to_string();
            let ids = l.group_sessions(&name);
            Some((name, ids))
        })?;
        let size = ids.len();
        let sessions = ids
            .into_iter()
            // SAFETY: the registry holds valid sessions.
            .filter_map(|id| unsafe { session_from_id(id) }.map(|s| unsafe { &*s }))
            .map(|s| format_vars::GroupMember {
                id: s.sid(),
                name: s.name.to_string(),
                attached: s.attached,
            })
            .collect();
        Some(format_vars::SessionGroup {
            name,
            size,
            sessions,
        })
    }

    fn session_name(&self, s: SessionId) -> Option<String> {
        // SAFETY: the registry holds valid sessions.
        unsafe { session_from_id(s).map(|s| (*s).name.to_string()) }
    }

    fn marked_winlink(&self) -> Option<WinlinkId> {
        // SAFETY: the marked pane is a static only the main thread
        // changes, and checking it follows IDs only.
        unsafe {
            if !server_check_marked() {
                return None;
            }
            MARKED_PANE.wl
        }
    }

    fn window_winlinks(&self, w: WindowId) -> Vec<Winlink> {
        with_links(|l| l.window_links(w))
    }

    fn window_linked_anywhere(&self, w: WindowId) -> bool {
        window_linked_anywhere(w)
    }

    fn window_linked_sessions(&self, w: WindowId) -> u32 {
        window_linked_sessions(w)
    }

    fn window_zoomed(&self, w: WindowId) -> bool {
        window_state_has(w, |state| state.zoomed)
    }

    fn window_modal(&self, w: WindowId) -> bool {
        window_state_has(w, |state| state.modal.is_some())
    }

    fn window_option(&self, w: &Window, name: &str) -> i64 {
        // SAFETY: a window's options live as long as the window.
        unsafe { options_get_number___(&*w.options, name) }
    }

    fn marked_session(&self) -> Option<SessionId> {
        // SAFETY: the marked pane is a static only the main thread
        // changes, and checking it follows IDs only.
        unsafe {
            if !server_check_marked() {
                return None;
            }
            MARKED_PANE.s.filter(|&id| session_from_id(id).is_some())
        }
    }

    fn clients(&self) -> Vec<format_vars::ClientSummary> {
        // SAFETY: the registry holds valid clients.
        unsafe {
            clients_iter()
                .map(|c| format_vars::ClientSummary {
                    name: (*c).name.as_bytes().to_vec(),
                    session: (*c).session.filter(|&id| session_from_id(id).is_some()),
                })
                .collect()
        }
    }

    fn client_session(&self, c: &Client) -> Option<SessionId> {
        // SAFETY: looking a session up by ID has no preconditions
        // beyond a valid registry.
        c.session.filter(|&id| unsafe { session_from_id(id) }.is_some())
    }

    fn pane_window(&self, wp: &WindowPane) -> Option<&Window> {
        // SAFETY: the registry holds valid windows, and nothing changes
        // them while a variable runs.
        unsafe { wp.window.and_then(|id| window_from_id(id)).map(|w| &*w) }
    }

    fn pane_screen<'a>(&self, wp: &'a WindowPane) -> Option<&'a Screen> {
        // SAFETY: a pane's screen pointer is its own screen or its
        // mode's, both valid while the pane lives.
        unsafe { wp.screen.as_ref() }
    }

    fn pane_mode(&self, wp: &WindowPane) -> Option<&'static WindowMode> {
        // SAFETY: a pane's mode entries are valid while it is in the
        // modes, and their modes are statics.
        wp.modes.first().map(|&wme| unsafe { &*(*wme).mode })
    }

    fn pane_option(&self, wp: &WindowPane, name: &str) -> i64 {
        // SAFETY: a pane's options live as long as the pane.
        unsafe { options_get_number___(&*wp.options, name) }
    }

    fn pane_styles(&self, wp: &WindowPane) -> (GridCell, GridCell) {
        thread_local! {
            /// Set while the styles are worked out, so a style that
            /// names pane_fg or pane_bg reads the cache and does not
            /// recurse.
            static WORKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        if !wp.flags.intersects(WindowPaneFlags::PANE_STYLECHANGED) || WORKING.get() {
            return (wp.cached_active_gc, wp.cached_gc);
        }
        WORKING.set(true);
        // SAFETY: the pane is live, and working the styles out changes
        // nothing in it.
        let ((active, _), (normal, _)) = unsafe { format_pane_styles((&raw const *wp).cast_mut()) };
        WORKING.set(false);
        (active, normal)
    }

    fn pane_start_command(&self, wp: &WindowPane) -> String {
        cmd_stringify_argv(&wp.argv)
    }

    fn pane_argv(&self, wp: &WindowPane) -> Vec<Vec<u8>> {
        wp.argv.iter().map(|arg| arg.to_bytes().to_vec()).collect()
    }

    fn pane_current_command(&self, wp: &WindowPane) -> Option<Vec<u8>> {
        let shell = wp.shell.as_deref()?;
        // SAFETY: the pane's terminal name is a valid C string.
        unsafe {
            let mut cmd = osdep_get_name(wp.fd, wp.tty.as_ptr()).unwrap_or_default();
            if cmd.is_empty() {
                cmd = cmd_stringify_argv(&wp.argv).into();
            }
            if cmd.is_empty() {
                cmd = shell.as_os_str().as_bytes().to_vec();
            }
            Some(parse_window_name(&cmd).into_bytes())
        }
    }

    fn pane_current_path(&self, wp: &WindowPane) -> Option<Vec<u8>> {
        osdep_get_cwd(wp.fd).map(|cwd| cwd.into_os_string().into_vec())
    }

    fn marked_pane(&self) -> Option<PaneId> {
        // SAFETY: the marked pane is a static only the main thread
        // changes, and checking it follows IDs only.
        unsafe {
            if !server_check_marked() {
                return None;
            }
            MARKED_PANE.wp
        }
    }

    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    fn mouse_pane(&self, m: &MouseEvent) -> Option<&WindowPane> {
        // SAFETY: the pane is in its registry for the lookup this host
        // answers, and nothing changes it meanwhile.
        unsafe { cmd_mouse_pane(m, null_mut(), null_mut()).map(|wp| &*wp.as_ptr()) }
    }

    fn copy_mode<'a>(&self, wp: &'a WindowPane) -> Option<&'a window_copy::CopyMode> {
        // SAFETY: a pane's mode entries and their data are valid while it
        // is in the modes, and nothing changes them while a variable runs.
        unsafe { window_copy::window_copy_mode_of(wp) }
    }

    fn word_separators(&self) -> CString {
        // SAFETY: the global options exist while formats are expanded.
        unsafe { format_word_separators().to_owned() }
    }

    fn hyperlink(&self, s: &Screen, link: u32) -> Option<String> {
        let link = s.hyperlinks()?.get(link)?;
        Some(String::from_utf8_lossy(&link.uri).into_owned())
    }

    fn status_range(&self, c: &Client, x: u32, y: u32) -> Option<StyleRange> {
        // SAFETY: the client is live, and looking a range up reads only.
        unsafe { status_get_range((&raw const *c).cast_mut(), x, y) }
    }

    fn client_in_default_table(&self, c: &Client) -> bool {
        // SAFETY: the client is live, and reading its session's options
        // changes nothing.
        unsafe { server_client_is_default_key_table((&raw const *c).cast_mut(), &c.keys.table) }
    }

    fn client_last_session(&self, c: &Client) -> Option<String> {
        // SAFETY: the registry holds valid sessions, and session_alive
        // only compares pointers.
        unsafe {
            let ls = client_get_last_session(c);
            (!ls.is_null() && session_alive(ls)).then(|| (*ls).name.to_string())
        }
    }

    fn client_uid(&self, c: &Client) -> Option<u32> {
        let uid = proc_get_peer_uid(c.peer);
        (uid != -1_i32 as uid_t).then_some(uid)
    }

    fn client_user(&self, c: &Client) -> Option<Vec<u8>> {
        if let Some(user) = c.user.get() {
            return Some(user.clone());
        }
        let uid = self.client_uid(c)?;
        // SAFETY: getpwuid returns null or an entry whose name stays
        // valid until the next getpwuid call, and the name is copied at
        // once.
        let user = unsafe {
            let pw = NonNull::new(getpwuid(uid))?;
            CStr::from_ptr((*pw.as_ptr()).pw_name.cast()).to_bytes().to_vec()
        };
        Some(c.user.get_or_init(|| user).clone())
    }
}

/// Calls `cb` with the name and value of every variable the tree has:
/// the variables of the table that give a value, then the `format_add`
/// entries. Values are bytes.
pub unsafe fn format_each(ft: *mut FormatTree, mut cb: impl FnMut(&[u8], &[u8])) {
    unsafe {
        for var in format_vars::TABLE {
            let value = format_var_value(&*ft, var.get);
            match value {
                format_table_type::None => continue,
                format_table_type::Time(tv) => {
                    let s = format!("{}", tv.sec);
                    cb(var.name.as_bytes(), s.as_bytes());
                }
                format_table_type::Bytes(bytes) => {
                    cb(var.name.as_bytes(), &bytes);
                }
            }
        }

        for (key, fe) in &(*ft).tree {
            match fe {
                FormatEntry::Time(t) => cb(key, t.to_string().as_bytes()),
                FormatEntry::Value(v) => cb(key, v),
                FormatEntry::Callback(fe_cb, cached) => {
                    let v = cached.get_or_init(|| format_var_value(&*ft, *fe_cb).into_bytes());
                    cb(key, v);
                }
            }
        }
    }
}

macro_rules! format_add {
   ($state:expr, $key:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::format::format_add_($state, $key, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use format_add;

/// Add a key-value pair.
pub unsafe fn format_add_(ft: *mut FormatTree, key: &str, args: std::fmt::Arguments) {
    unsafe {
        (*ft).tree.insert(key.as_bytes().to_vec(), FormatEntry::Value(args.to_string().into_bytes()));
    }
}

/// `format_add` with a name and value that are bytes, which need not be
/// UTF-8 (an option value, a pane title, a key table name).
///
/// # Safety
/// `ft` must be a valid tree.
pub unsafe fn format_add_bytes(ft: *mut FormatTree, key: &[u8], value: &[u8]) {
    unsafe {
        (*ft).tree.insert(key.to_vec(), FormatEntry::Value(value.to_vec()));
    }
}

/// Adds `key` as a time of `secs` seconds since the epoch (C's
/// `format_add_tv`, which keeps only the seconds of its timeval).
///
/// # Safety
/// `ft` must be a valid format tree.
pub unsafe fn format_add_time(ft: *mut FormatTree, key: &[u8], secs: i64) {
    unsafe {
        (*ft).tree.insert(key.to_vec(), FormatEntry::Time(secs));
    }
}

/// Add a key and function.
///
/// # Safety
/// `ft` must be a valid tree.
pub unsafe fn format_add_cb(ft: *mut FormatTree, key: &[u8], cb: FormatCb) {
    unsafe {
        (*ft).tree.insert(key.to_vec(), FormatEntry::Callback(cb, std::cell::OnceCell::new()));
    }
}



/// Is this true?
pub unsafe fn format_true(s: *const u8) -> bool {
    unsafe { !s.is_null() && *s != b'\0' && (*s != b'0' || *s.add(1) != b'\0') }
}

/// Expand keys in a template, passing through strftime first.
pub unsafe fn format_expand_time(ft: *mut FormatTree, fmt: *const u8) -> CString {
    unsafe { format_to_cstring(format_engine_expand(ft, format_bytes(fmt), true)) }
}

/// Expand keys in a template.
pub unsafe fn format_expand(ft: *mut FormatTree, fmt: *const u8) -> CString {
    unsafe { format_to_cstring(format_engine_expand(ft, format_bytes(fmt), false)) }
}

/// Expand a single string.
pub unsafe fn format_single(
    item: *mut CmdqItem,
    fmt: &str,
    c: *mut Client,
    s: *mut Session,
    wl: Option<WinlinkId>,
    wp: *mut WindowPane,
) -> CString {
    unsafe {
        let fmt = CString::new(fmt).unwrap(); // TODO shim to not have to rewrite
                                                       // format_expand now, remove later
        format_single_bytes(item, fmt.as_ptr().cast(), c, s, wl, wp)
    }
}

/// Expand a single string given as a C string, which may hold bytes that
/// are not UTF-8 (names from clients). They are expanded as they are.
///
/// # Safety
/// `fmt` must be a valid C string, the others null or valid.
pub unsafe fn format_single_bytes(
    item: *mut CmdqItem,
    fmt: *const u8,
    c: *mut Client,
    s: *mut Session,
    wl: Option<WinlinkId>,
    wp: *mut WindowPane,
) -> CString {
    unsafe {
        let ft = format_create_defaults(item, c, s, wl, wp);
        let expanded = format_expand(ft, fmt);
        format_free(ft);
        expanded
    }
}

/// Expand a single string using state.
///
/// The format is bytes, which need not be UTF-8. A NUL ends it.
pub unsafe fn format_single_from_state(
    item: *mut CmdqItem,
    fmt: &[u8],
    c: *mut Client,
    fs: *mut CmdFindState,
) -> CString {
    let end = fmt.iter().position(|&b| b == 0).unwrap_or(fmt.len());
    // No NUL inside after the cut.
    let fmt = CString::new(&fmt[..end]).unwrap_or_default();
    unsafe {
        format_single_bytes(
            item,
            fmt.as_ptr().cast(),
            c,
            (*fs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()),
            (*fs).wl,
            (*fs).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut()),
        )
    }
}

/// Expand a single string using target.
pub unsafe fn format_single_from_target(item: *mut CmdqItem, fmt: *const u8) -> CString {
    unsafe {
        let tc = cmdq_get_target_client(item);
        let fs = cmdq_get_target(item);
        format_single_bytes(
            item,
            fmt,
            tc,
            (*fs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()),
            (*fs).wl,
            (*fs).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut()),
        )
    }
}

/// Create and add defaults.
pub unsafe fn format_create_defaults(
    item: *mut CmdqItem,
    c: *mut Client,
    s: *mut Session,
    wl: Option<WinlinkId>,
    wp: *mut WindowPane,
) -> *mut FormatTree {
    unsafe {
        let ft = if !item.is_null() {
            format_create(
                cmdq_get_client(item),
                item,
                FORMAT_NONE,
                FormatFlags::empty(),
            )
        } else {
            format_create(null_mut(), item, FORMAT_NONE, FormatFlags::empty())
        };
        format_defaults(ft, c, NonNull::new(s), wl, NonNull::new(wp));
        ft
    }
}

/// Create and add defaults using state.
pub unsafe fn format_create_from_state(
    item: *mut CmdqItem,
    c: *mut Client,
    fs: *mut CmdFindState,
) -> *mut FormatTree {
    unsafe { format_create_defaults(item, c, (*fs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()), (*fs).wl, (*fs).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())) }
}

/// Create and add defaults using target.
pub unsafe fn format_create_from_target(item: *mut CmdqItem) -> *mut FormatTree {
    unsafe {
        let tc = cmdq_get_target_client(item);

        format_create_from_state(item, tc, cmdq_get_target(item))
    }
}

/// Set defaults for any of arguments that are not NULL.
pub unsafe fn format_defaults(
    ft: *mut FormatTree,
    c: *mut Client,
    s: Option<NonNull<Session>>,
    wl: Option<WinlinkId>,
    wp: Option<NonNull<WindowPane>>,
) {
    unsafe {
        let mut s = transmute_ptr(s);
        let mut wl = wl.and_then(winlink_get);
        let mut wp = transmute_ptr(wp);

        if let Some(c) = c.as_ref()
            && !c.name.is_empty()
        {
            log_debug!("{}: c={}", function_name!(), c.name);
        } else {
            log_debug!("{}: c=none", function_name!());
        }
        if !s.is_null() {
            log_debug!("{}: s=${}", function_name!(), (*s).id);
        } else {
            log_debug!("{}: s=none", function_name!());
        }
        if let Some(wl) = wl {
            log_debug!("{}: wl={}", function_name!(), wl.idx);
        } else {
            log_debug!("{}: wl=none", function_name!());
        }
        if !wp.is_null() {
            log_debug!("{}: wp=%%{}", function_name!(), (*wp).id);
        } else {
            log_debug!("{}: wp=none", function_name!());
        }

        if !c.is_null() && !s.is_null() && client_get_session(c) != s {
            log_debug!("{}: session does not match", function_name!());
        }

        (*ft).type_ = if !wp.is_null() {
            FormatType::Pane
        } else if wl.is_some() {
            FormatType::Window
        } else if !s.is_null() {
            FormatType::Session
        } else {
            FormatType::Unknown
        };

        if s.is_null() && !c.is_null() {
            s = client_get_session(c);
        }
        if wl.is_none() && !s.is_null() {
            wl = (*s).curw();
        }
        if wp.is_null()
            && let Some(wl) = wl
        {
            let w_a = winlink_window(wl);
            if !w_a.is_null() { wp = window_active_pane(w_a); }
        }

        if !c.is_null() {
            format_defaults_client(ft, c);
        }
        if !s.is_null() {
            format_defaults_session(ft, s);
        }
        if let Some(wl) = wl {
            format_defaults_winlink(ft, wl);
        }
        if !wp.is_null() {
            format_defaults_pane(ft, wp);
        }

        if let Some(pb) = paste_get_top() {
            format_defaults_paste_buffer(ft, pb);
        }
    }
}

/// Set default format keys for a session.
pub unsafe fn format_defaults_session(ft: *mut FormatTree, s: *mut Session) {
    unsafe {
        (*ft).s = if s.is_null() { None } else { Some(SessionId((*s).id)) };
    }
}

/// Set default format keys for a client.
pub unsafe fn format_defaults_client(ft: *mut FormatTree, c: *mut Client) {
    unsafe {
        if (*ft).s.is_none() {
            let s = client_get_session(c);
            (*ft).s = if s.is_null() { None } else { Some(SessionId((*s).id)) };
        }
        (*ft).c = client_to_id(c);
    }
}

/// Set default format keys for a window.
pub unsafe fn format_defaults_window(ft: *mut FormatTree, w: *mut Window) {
    unsafe {
        (*ft).w = if w.is_null() { None } else { Some(WindowId((*w).id)) };
    }
}

/// Set default format keys for a winlink.
pub unsafe fn format_defaults_winlink(ft: *mut FormatTree, wl: Winlink) {
    unsafe {
        if (*ft).w.is_none() {
            let w_def = winlink_window(wl);
            format_defaults_window(ft, w_def);
        }
        (*ft).wl = Some(wl);
    }
}

/// Set default format keys for a window pane.
pub unsafe fn format_defaults_pane(ft: *mut FormatTree, wp: *mut WindowPane) {
    unsafe {
        if (*ft).w.is_none() {
            format_defaults_window(ft, window_pane_window(wp));
        }
        (*ft).wp = if wp.is_null() { None } else { Some(PaneId((*wp).id)) };

        if !(*ft).flags.intersects(FormatFlags::FORMAT_NOMODE)
            && let Some(wme) = (*wp).modes.first().copied().and_then(NonNull::new)
            && let Some(formats) = (*(*wme.as_ptr()).mode).formats
        {
            formats(wme.as_ptr(), ft);
        }
    }
}

/// Set default format keys for paste buffer.
///
/// # Safety
/// `ft` must be a valid format tree from [`format_create`].
pub unsafe fn format_defaults_paste_buffer(ft: *mut FormatTree, pb: PasteBuffer) {
    unsafe {
        (*ft).pb = Some(pb);
    }
}

/// Whether a cell ends a word: a character of `ws` (word-separators),
/// a tab or a space (`format_is_word_separator`).
/// The global `word-separators`, which `mouse_word` and
/// `copy_cursor_word` split words with.
///
/// # Safety
/// The global options must exist.
pub unsafe fn format_word_separators() -> &'static std::ffi::CStr {
    unsafe { std::ffi::CStr::from_ptr(options_get_string_(GLOBAL_S_OPTIONS, "word-separators").cast()) }
}

/// Fuzz-friendly wrapper: expands a format string with FORMAT_NOJOBS and null
/// context (no client, session, window, or pane). Cannot execute shell commands.
/// Initializes global options once.
#[cfg(fuzzing)]
pub fn fuzz_format_expand(input: &[u8]) {
    use std::sync::Once;
    static INIT: Once = Once::new();
    INIT.call_once(|| unsafe {
        use crate::options::store::{
            OPTIONS_TABLE_SERVER, OPTIONS_TABLE_SESSION, OPTIONS_TABLE_WINDOW,
        };
        use crate::options::{options_create, options_default};
        use crate::options_table::OPTIONS_TABLE;
        use crate::tmux::{GLOBAL_OPTIONS, GLOBAL_S_OPTIONS, GLOBAL_W_OPTIONS};
        GLOBAL_OPTIONS = options_create(null_mut());
        GLOBAL_S_OPTIONS = options_create(null_mut());
        GLOBAL_W_OPTIONS = options_create(null_mut());
        for oe in &OPTIONS_TABLE {
            if oe.scope & OPTIONS_TABLE_SERVER != 0 {
                options_default(GLOBAL_OPTIONS, oe);
            }
            if oe.scope & OPTIONS_TABLE_SESSION != 0 {
                options_default(GLOBAL_S_OPTIONS, oe);
            }
            if oe.scope & OPTIONS_TABLE_WINDOW != 0 {
                options_default(GLOBAL_W_OPTIONS, oe);
            }
        }
    });

    // Must be NUL-terminated for C interop.
    if input.contains(&0) {
        return;
    }
    let mut cstr = Vec::with_capacity(input.len() + 1);
    cstr.extend_from_slice(input);
    cstr.push(0);

    unsafe {
        let ft = format_create(
            null_mut(),
            null_mut(),
            FORMAT_NONE,
            FormatFlags::FORMAT_NOJOBS,
        );
        format_defaults(ft, null_mut(), None, None, None);
        drop(format_expand(ft, cstr.as_ptr()));
        format_free(ft);
    }
}

/// Whether window `w` is there and its state has `what`.
fn window_state_has(w: WindowId, what: impl FnOnce(&crate::window_state::WindowState) -> bool) -> bool {
    // SAFETY: the registry holds valid windows.
    unsafe { window_from_id(w).is_some_and(|w| what(&(*w).state)) }
}
