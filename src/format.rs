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
use std::ffi::CStr;
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};

use crate::global::with_links;
use crate::format_env::{format_bytes, format_engine_expand, format_to_c};

use crate::compat::HOST_NAME_MAX;
use crate::libc::{getpwuid, getuid};
use crate::*;
use crate::options_::*;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone)]
    pub struct format_flags: i32 {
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

pub type format_cb = unsafe fn(_: &format_tree) -> format_table_type;

/// The value of a variable, by its old name.
pub use crate::format_vars::VarValue as format_table_type;

#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
pub enum format_type {
    FORMAT_TYPE_UNKNOWN,
    FORMAT_TYPE_SESSION,
    FORMAT_TYPE_WINDOW,
    FORMAT_TYPE_PANE,
}

/// An entry that `format_add`, `format_add_time` or `format_add_cb` put in a
/// format tree.
pub enum format_entry {
    /// A value, as bytes.
    Value(Vec<u8>),
    /// A time in seconds (`format_add_time`).
    Time(time_t),
    /// A callback, run the first time the entry is looked up and kept.
    Callback(format_cb, std::cell::OnceCell<Vec<u8>>),
}

pub struct format_tree {
    pub type_: format_type,

    /// The client `format_defaults` was given, by ID: read it with
    /// [`format_tree::c_ptr`].
    pub c: Option<ClientId>,
    pub s: Option<SessionId>,
    pub wl: Option<Winlink>,
    pub w: Option<WindowId>,
    pub wp: Option<PaneId>,
    /// The paste buffer the buffer_* formats describe, a copy taken when
    /// the tree was set up.
    pub pb: Option<PasteBuffer>,

    pub item: *mut cmdq_item,
    /// The client the tree was created for, by ID: read it with
    /// [`format_tree::client_ptr`]. It owns the #() jobs the tree starts.
    pub client: Option<ClientId>,
    pub flags: format_flags,
    pub tag: u32,

    pub m: mouse_event,

    /// The `format_add` entries by name, in name order as C's tree.
    pub tree: BTreeMap<Vec<u8>, format_entry>,
}

impl format_tree {
    /// The client `format_defaults` was given, or null when there was none
    /// or it is gone.
    ///
    /// # Safety
    /// The pointer is valid until the client is freed: do not keep it
    /// across a turn of the event loop.
    pub unsafe fn c_ptr(&self) -> *mut client {
        unsafe { self.c.and_then(|id| client_from_id(id)).unwrap_or(null_mut()) }
    }

    /// The client the tree was created for, or null when there was none
    /// or it is gone.
    ///
    /// # Safety
    /// As [`format_tree::c_ptr`].
    pub unsafe fn client_ptr(&self) -> *mut client {
        unsafe { self.client.and_then(|id| client_from_id(id)).unwrap_or(null_mut()) }
    }
}

/// Is logging enabled?
pub fn format_logging(ft: &format_tree) -> bool {
    log_get_level() != 0 || ft.flags.intersects(format_flags::FORMAT_VERBOSE)
}

/// A client's name as bytes.
///
/// # Safety
/// `c` must be a valid client.
unsafe fn client_name_bytes<'a>(c: *const client) -> &'a [u8] {
    unsafe {
        (*c).name.as_bytes()
    }
}

pub unsafe fn format_cb_client_cell_height(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() && (*ft.c_ptr()).tty.flags.intersects(tty_flags::TTY_STARTED) {
            return format!("{}", (*ft.c_ptr()).tty.ypixel).into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_cell_width(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() && (*ft.c_ptr()).tty.flags.intersects(tty_flags::TTY_STARTED) {
            return format!("{}", (*ft.c_ptr()).tty.xpixel).into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_control_mode(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            if (*ft.c_ptr()).flags.intersects(client_flag::CONTROL) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_discarded(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            return format!("{}", (*ft.c_ptr()).tty.discarded_total).into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_flags(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            return server_client_get_flags((*ft.c_ptr()).flags, (*ft.c_ptr()).pause_age).into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_height(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() && (*ft.c_ptr()).tty.flags.intersects(tty_flags::TTY_STARTED) {
            return format!("{}", (*ft.c_ptr()).tty.state.sy).into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_key_table(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            return (*ft.c_ptr()).keys.table.name.clone().into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_last_session(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            let ls = client_get_last_session(ft.c_ptr());
            if !ls.is_null() && session_alive(ls) {
                return format!("{}", (*ls).name).into();
            }
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_name(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            return client_name_bytes(ft.c_ptr()).to_vec().into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_pid(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            return format!("{}", (*ft.c_ptr()).pid as c_long).into();
        }
        format_table_type::None
    }
}

/// Callback for `client_prefix`.
pub unsafe fn format_cb_client_prefix(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            if server_client_is_default_key_table(ft.c_ptr(), &(*ft.c_ptr()).keys.table) {
                return "0".into();
            }
            return "1".into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_readonly(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            if (*ft.c_ptr()).flags.intersects(client_flag::READONLY) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_session(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            let s = client_get_session(ft.c_ptr());
            if !s.is_null() {
                return format!("{}", (*s).name).into();
            }
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_termfeatures(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            return (*ft.c_ptr()).term_features.names().into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_termname(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            return (*ft.c_ptr()).term_name.clone().unwrap_or_default().into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_termtype(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            return (*ft.c_ptr()).term_type.clone().unwrap_or_default().into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_tty(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            return (*ft.c_ptr()).ttyname.clone().unwrap_or_default().into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_uid(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            let uid = proc_get_peer_uid((*ft.c_ptr()).peer);
            if uid != -1_i32 as uid_t {
                return format!("{}", uid as c_long).into();
            }
        }
        format_table_type::None
    }
}

/// Callback for `client_user`. The name is looked up once and kept in the
/// client, because getpwuid can be slow (3.8).
pub unsafe fn format_cb_client_user(ft: &format_tree) -> format_table_type {
    unsafe {
        let c = ft.c_ptr();
        if !c.is_null() {
            if let Some(user) = &(*c).user {
                return user.clone().into();
            }
            let uid = proc_get_peer_uid((*c).peer);
            if uid != -1_i32 as uid_t
                && let Some(pw) = NonNull::new(libc::getpwuid(uid))
            {
                let user = CStr::from_ptr((*pw.as_ptr()).pw_name.cast()).to_bytes().to_vec();
                (*c).user = Some(user.clone());
                return user.into();
            }
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_utf8(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            if (*ft.c_ptr()).flags.intersects(client_flag::UTF8) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_width(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            return format!("{}", (*ft.c_ptr()).tty.state.sx).into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_client_written(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            return format!("{}", (*ft.c_ptr()).tty.written).into();
        }
        format_table_type::None
    }
}

/// Callback for `client_activity`.
pub unsafe fn format_cb_client_activity(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            return format_table_type::Time((*ft.c_ptr()).activity_time);
        }
        format_table_type::None
    }
}

/// Callback for `client_created`.
pub unsafe fn format_cb_client_created(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            return format_table_type::Time((*ft.c_ptr()).creation_time);
        }
        format_table_type::None
    }
}

/// Callback for `client_colours`: how many colours the client's terminal
/// has, 16777216 for RGB, 256, or 16, 8 or 2 from its colors capability.
pub unsafe fn format_cb_client_colours(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.c_ptr().is_null() || !(*ft.c_ptr()).tty.flags.intersects(tty_flags::TTY_STARTED) {
            return format_table_type::None;
        }
        let term = (*ft.c_ptr()).tty.term();
        let colours = if term.flags.intersects(term_flags::TERM_RGBCOLOURS) {
            16777216
        } else if term.flags.intersects(term_flags::TERM_256COLOURS) {
            256
        } else {
            match tty_term_number(term, tty_code_code::TTYC_COLORS) {
                ..8 => 2,
                8..16 => 8,
                _ => 16,
            }
        };
        format!("{colours}").into()
    }
}



pub unsafe fn format_merge(ft: *mut format_tree, from: *mut format_tree) {
    unsafe {
        for (key, fe) in &(*from).tree {
            if let format_entry::Value(v) = fe {
                (*ft).tree.insert(key.clone(), format_entry::Value(v.clone()));
            }
        }
    }
}

pub unsafe fn format_get_pane(ft: &format_tree) -> *mut window_pane {
    unsafe { ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut()) }
}

/// Adds what queue item `item` brings to a format tree: its formats and
/// mouse event. A read-only client's formats run no #() jobs (upstream
/// 610bf013, after 3.8).
pub unsafe fn format_create_add_item(ft: *mut format_tree, item: *mut cmdq_item) {
    unsafe {
        let event = cmdq_get_event(item);
        let m = &(*event).m;
        let c = cmdq_get_client(item);

        if !c.is_null() && (*c).flags.intersects(client_flag::READONLY) {
            (*ft).flags |= format_flags::FORMAT_NOJOBS;
        }
        cmdq_merge_formats(item, ft);
        memcpy__(&raw mut (*ft).m, m);
    }
}

pub unsafe fn format_create(
    c: *mut client,
    item: *mut cmdq_item,
    tag: i32,
    flags: format_flags,
) -> *mut format_tree {
    unsafe {
        let ft = xcalloc1::<format_tree>() as *mut format_tree;
        // xcalloc returns zeroed memory. HashMap is not valid when zeroed,
        // so we must use ptr::write to avoid dropping the invalid value.
        std::ptr::write(&raw mut (*ft).tree, BTreeMap::new());
        std::ptr::write(&raw mut (*ft).pb, None);

        if !c.is_null() {
            (*ft).client = Some((*c).id);
        }
        (*ft).item = item;
        (*ft).tag = tag as u32;
        (*ft).flags = flags;

        if !item.is_null() {
            format_create_add_item(ft, item);
        }

        ft
    }
}

pub unsafe fn format_free(ft: *mut format_tree) {
    unsafe {
        // Drop the HashMap and the buffer before freeing the raw allocation.
        std::ptr::drop_in_place(&raw mut (*ft).tree);
        std::ptr::drop_in_place(&raw mut (*ft).pb);

        free(ft as *mut c_void);
    }
}

/// Logs every variable of a format tree. Does nothing when logging is
/// off, because walking the tree runs every format callback.
pub unsafe fn format_log_debug(ft: *mut format_tree, prefix: *const u8) {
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

/// Calls `cb` with the name and value of every variable the tree has:
/// the callbacks of the table that give a value, then the `format_add`
/// entries. Values are bytes, as the callbacks return them.
/// The value of a variable of the table for a tree. A converted
/// variable gets the tree's entities as references for this call.
///
/// # Safety
/// The registries must hold valid entities, and nothing may change
/// them while the variable runs.
pub unsafe fn format_table_value(ft: &format_tree, var: &format_vars::Var) -> format_table_type {
    match var.get {
        format_vars::Get::Tree(cb) => unsafe { cb(ft) },
        format_vars::Get::Vars(get) => {
            // SAFETY: the entities live in their registries for this
            // call, and no variable changes them.
            let vars = unsafe {
                format_vars::Vars {
                    kind: ft.type_,
                    session: ft.s.and_then(|id| session_from_id(id)).map(|s| &*s),
                    winlink: ft.wl,
                    window: ft.w.and_then(|id| window_from_id(id)).map(|w| &*w),
                    pane: ft.wp.and_then(|id| pane_from_id(id)).map(|wp| &*wp),
                    client: ft.c.and_then(|id| client_from_id(id)).map(|c| &*c),
                    buffer: ft.pb.as_ref(),
                    mouse: &ft.m,
                    host: &ServerVars,
                }
            };
            get(&vars)
        }
    }
}

/// The cells window-active-style and window-style make for pane `wp`
/// over its palette's colours, in that order, worked out now.
///
/// # Safety
/// `wp` must be a valid pane of a valid window. Nothing in it is
/// changed.
pub unsafe fn format_pane_styles(wp: *mut window_pane) -> (GridCell, GridCell) {
    unsafe {
        let oo = (*wp).options;
        let ft = format_create(
            null_mut(),
            null_mut(),
            (FORMAT_PANE | (*wp).id) as i32,
            format_flags::FORMAT_NOJOBS,
        );
        format_defaults(ft, null_mut(), None, None, NonNull::new(wp));
        let mut active = GRID_DEFAULT_CELL;
        crate::tty_::tty_window_default_style(&raw mut active, wp);
        style_add(&mut active, oo, "window-active-style", ft);
        let mut normal = GRID_DEFAULT_CELL;
        crate::tty_::tty_window_default_style(&raw mut normal, wp);
        style_add(&mut normal, oo, "window-style", ft);
        format_free(ft);
        (active, normal)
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
        // SAFETY: the registry holds valid windows.
        unsafe { window_from_id(w).is_some_and(|w| (*w).state.zoomed) }
    }

    fn window_option(&self, w: &window, name: &str) -> i64 {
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
                    name: client_name_bytes(c).to_vec(),
                    session: (*c).session.filter(|&id| session_from_id(id).is_some()),
                })
                .collect()
        }
    }

    fn client_session(&self, c: &client) -> Option<SessionId> {
        // SAFETY: looking a session up by ID has no preconditions
        // beyond a valid registry.
        c.session.filter(|&id| unsafe { session_from_id(id) }.is_some())
    }

    fn pane_window(&self, wp: &window_pane) -> Option<&window> {
        // SAFETY: the registry holds valid windows, and nothing changes
        // them while a variable runs.
        unsafe { wp.window.and_then(|id| window_from_id(id)).map(|w| &*w) }
    }

    fn pane_screen<'a>(&self, wp: &'a window_pane) -> Option<&'a screen> {
        // SAFETY: a pane's screen pointer is its own screen or its
        // mode's, both valid while the pane lives.
        unsafe { wp.screen.as_ref() }
    }

    fn pane_mode(&self, wp: &window_pane) -> Option<&'static window_mode> {
        // SAFETY: a pane's mode entries are valid while it is in the
        // modes, and their modes are statics.
        wp.modes.first().map(|&wme| unsafe { &*(*wme).mode })
    }

    fn pane_option(&self, wp: &window_pane, name: &str) -> i64 {
        // SAFETY: a pane's options live as long as the pane.
        unsafe { options_get_number___(&*wp.options, name) }
    }

    fn pane_styles(&self, wp: &window_pane) -> (GridCell, GridCell) {
        thread_local! {
            /// Set while the styles are worked out, so a style that
            /// names pane_fg or pane_bg reads the cache and does not
            /// recurse.
            static WORKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        if !wp.flags.intersects(window_pane_flags::PANE_STYLECHANGED) || WORKING.get() {
            return (wp.cached_active_gc, wp.cached_gc);
        }
        WORKING.set(true);
        // SAFETY: the pane is live, and working the styles out changes
        // nothing in it.
        let styles = unsafe { format_pane_styles((&raw const *wp).cast_mut()) };
        WORKING.set(false);
        styles
    }

    fn pane_start_command(&self, wp: &window_pane) -> String {
        // SAFETY: a pane's arguments are valid C strings while it lives.
        unsafe { cmd_stringify_argv(wp.argc, wp.argv) }
    }

    fn pane_argv(&self, wp: &window_pane) -> Vec<Vec<u8>> {
        let argc = usize::try_from(wp.argc).unwrap_or(0);
        // SAFETY: a pane's arguments are argc valid C strings while it
        // lives.
        (0..argc).map(|i| unsafe { CStr::from_ptr((*wp.argv.add(i)).cast()).to_bytes().to_vec() }).collect()
    }

    fn pane_current_command(&self, wp: &window_pane) -> Option<Vec<u8>> {
        let shell = wp.shell.as_deref()?;
        // SAFETY: the pane's terminal name and arguments are valid C
        // strings, and every string made here is freed here.
        unsafe {
            let mut cmd = osdep_get_name(wp.fd, wp.tty.as_ptr());
            if cmd.is_null() || *cmd == b'\0' {
                free_(cmd);
                cmd = CString::new(cmd_stringify_argv(wp.argc, wp.argv)).unwrap().into_raw().cast();
                if *cmd == b'\0' {
                    drop(CString::from_raw(cmd.cast()));
                    let shell = CString::new(shell.as_os_str().as_bytes()).unwrap();
                    cmd = xstrdup(shell.as_ptr().cast()).as_ptr().cast();
                }
            }
            let value = parse_window_name(cmd);
            free_(cmd);
            Some(value.into_bytes())
        }
    }

    fn pane_current_path(&self, wp: &window_pane) -> Option<Vec<u8>> {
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

    fn mouse_pane(&self, m: &mouse_event) -> Option<&window_pane> {
        // SAFETY: the pane is in its registry for the lookup this host
        // answers, and nothing changes it meanwhile.
        unsafe { cmd_mouse_pane(m, null_mut(), null_mut()).map(|wp| &*wp.as_ptr()) }
    }

    fn mode_word(&self, wp: &window_pane, x: u32, y: u32) -> Option<String> {
        let wp = (&raw const *wp).cast_mut();
        // SAFETY: the pane is live, and reading its mode changes nothing.
        unsafe {
            if window_pane_mode(wp) == WINDOW_PANE_NO_MODE {
                return None;
            }
            Some(window_copy_get_word(wp, x, y))
        }
    }

    fn mode_line(&self, wp: &window_pane, y: u32) -> Option<String> {
        let wp = (&raw const *wp).cast_mut();
        // SAFETY: the pane is live, and reading its mode changes nothing.
        unsafe {
            if window_pane_mode(wp) == WINDOW_PANE_NO_MODE {
                return None;
            }
            Some(window_copy_get_line(wp, y))
        }
    }

    fn word_separators(&self) -> CString {
        // SAFETY: the global options exist while formats are expanded.
        unsafe { format_word_separators().to_owned() }
    }

    fn hyperlink(&self, wp: &window_pane, link: u32) -> Option<String> {
        // SAFETY: a pane's screen pointer is valid while the pane lives.
        let s = unsafe { wp.screen.as_ref()? };
        let links = s.hyperlinks_ptr()?;
        let mut uri: *const u8 = null();
        // SAFETY: the screen's hyperlinks are valid, and the URI is
        // copied before anything can change them.
        unsafe {
            if !hyperlinks_get(links, link, &mut uri, null_mut(), null_mut()) {
                return None;
            }
            Some(cstr_to_str(uri).to_string())
        }
    }

    fn status_range(&self, c: &client, x: u32, y: u32) -> Option<StyleRange> {
        // SAFETY: the client is live, and looking a range up reads only.
        unsafe { status_get_range((&raw const *c).cast_mut(), x, y) }
    }
}

pub unsafe fn format_each(ft: *mut format_tree, mut cb: impl FnMut(&[u8], &[u8])) {
    unsafe {
        for var in format_vars::TABLE {
            let value = format_table_value(&*ft, var);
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
                format_entry::Time(t) => cb(key, t.to_string().as_bytes()),
                format_entry::Value(v) => cb(key, v),
                format_entry::Callback(fe_cb, cached) => {
                    let v = cached.get_or_init(|| fe_cb(&*ft).into_bytes());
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
pub unsafe fn format_add_(ft: *mut format_tree, key: &str, args: std::fmt::Arguments) {
    unsafe {
        (*ft).tree.insert(key.as_bytes().to_vec(), format_entry::Value(args.to_string().into_bytes()));
    }
}

/// `format_add` with a name and value that are bytes, which need not be
/// UTF-8 (an option value, a pane title, a key table name).
///
/// # Safety
/// `ft` must be a valid tree.
pub unsafe fn format_add_bytes(ft: *mut format_tree, key: &[u8], value: &[u8]) {
    unsafe {
        (*ft).tree.insert(key.to_vec(), format_entry::Value(value.to_vec()));
    }
}

/// Adds `key` as a time of `secs` seconds since the epoch (C's
/// `format_add_tv`, which keeps only the seconds of its timeval).
///
/// # Safety
/// `ft` must be a valid format tree.
pub unsafe fn format_add_time(ft: *mut format_tree, key: &[u8], secs: i64) {
    unsafe {
        (*ft).tree.insert(key.to_vec(), format_entry::Time(secs));
    }
}

/// Add a key and function.
pub unsafe fn format_add_cb(ft: *mut format_tree, key: *const u8, cb: format_cb) {
    unsafe {
        let key = CStr::from_ptr(key.cast()).to_bytes().to_vec();
        (*ft).tree.insert(key, format_entry::Callback(cb, std::cell::OnceCell::new()));
    }
}



/// Is this true?
pub unsafe fn format_true(s: *const u8) -> bool {
    unsafe { !s.is_null() && *s != b'\0' && (*s != b'0' || *s.add(1) != b'\0') }
}

/// Expand keys in a template, passing through strftime first.
pub unsafe fn format_expand_time(ft: *mut format_tree, fmt: *const u8) -> *mut u8 {
    unsafe { format_to_c(&format_engine_expand(ft, format_bytes(fmt), true)) }
}

/// Expand keys in a template.
pub unsafe fn format_expand(ft: *mut format_tree, fmt: *const u8) -> *mut u8 {
    unsafe { format_to_c(&format_engine_expand(ft, format_bytes(fmt), false)) }
}

/// Expand a single string.
pub unsafe fn format_single(
    item: *mut cmdq_item,
    fmt: &str,
    c: *mut client,
    s: *mut session,
    wl: Option<WinlinkId>,
    wp: *mut window_pane,
) -> *mut u8 {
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
    item: *mut cmdq_item,
    fmt: *const u8,
    c: *mut client,
    s: *mut session,
    wl: Option<WinlinkId>,
    wp: *mut window_pane,
) -> *mut u8 {
    unsafe {
        let ft = format_create_defaults(item, c, s, wl, wp);
        let expanded: *mut u8 = format_expand(ft, fmt);
        format_free(ft);
        expanded
    }
}

/// Expand a single string using state.
///
/// The format is bytes, which need not be UTF-8. A NUL ends it.
pub unsafe fn format_single_from_state(
    item: *mut cmdq_item,
    fmt: &[u8],
    c: *mut client,
    fs: *mut cmd_find_state,
) -> *mut u8 {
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
pub unsafe fn format_single_from_target(item: *mut cmdq_item, fmt: *const u8) -> *mut u8 {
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
    item: *mut cmdq_item,
    c: *mut client,
    s: *mut session,
    wl: Option<WinlinkId>,
    wp: *mut window_pane,
) -> *mut format_tree {
    unsafe {
        let ft = if !item.is_null() {
            format_create(
                cmdq_get_client(item),
                item,
                FORMAT_NONE,
                format_flags::empty(),
            )
        } else {
            format_create(null_mut(), item, FORMAT_NONE, format_flags::empty())
        };
        format_defaults(ft, c, NonNull::new(s), wl, NonNull::new(wp));
        ft
    }
}

/// Create and add defaults using state.
pub unsafe fn format_create_from_state(
    item: *mut cmdq_item,
    c: *mut client,
    fs: *mut cmd_find_state,
) -> *mut format_tree {
    unsafe { format_create_defaults(item, c, (*fs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()), (*fs).wl, (*fs).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())) }
}

/// Create and add defaults using target.
pub unsafe fn format_create_from_target(item: *mut cmdq_item) -> *mut format_tree {
    unsafe {
        let tc = cmdq_get_target_client(item);

        format_create_from_state(item, tc, cmdq_get_target(item))
    }
}

/// Set defaults for any of arguments that are not NULL.
pub unsafe fn format_defaults(
    ft: *mut format_tree,
    c: *mut client,
    s: Option<NonNull<session>>,
    wl: Option<WinlinkId>,
    wp: Option<NonNull<window_pane>>,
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
            format_type::FORMAT_TYPE_PANE
        } else if wl.is_some() {
            format_type::FORMAT_TYPE_WINDOW
        } else if !s.is_null() {
            format_type::FORMAT_TYPE_SESSION
        } else {
            format_type::FORMAT_TYPE_UNKNOWN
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
pub unsafe fn format_defaults_session(ft: *mut format_tree, s: *mut session) {
    unsafe {
        (*ft).s = if s.is_null() { None } else { Some(SessionId((*s).id)) };
    }
}

/// Set default format keys for a client.
pub unsafe fn format_defaults_client(ft: *mut format_tree, c: *mut client) {
    unsafe {
        if (*ft).s.is_none() {
            let s = client_get_session(c);
            (*ft).s = if s.is_null() { None } else { Some(SessionId((*s).id)) };
        }
        (*ft).c = client_to_id(c);
    }
}

/// Set default format keys for a window.
pub unsafe fn format_defaults_window(ft: *mut format_tree, w: *mut window) {
    unsafe {
        (*ft).w = if w.is_null() { None } else { Some(WindowId((*w).id)) };
    }
}

/// Set default format keys for a winlink.
pub unsafe fn format_defaults_winlink(ft: *mut format_tree, wl: Winlink) {
    unsafe {
        if (*ft).w.is_none() {
            let w_def = winlink_window(wl);
            format_defaults_window(ft, w_def);
        }
        (*ft).wl = Some(wl);
    }
}

/// Set default format keys for a window pane.
pub unsafe fn format_defaults_pane(ft: *mut format_tree, wp: *mut window_pane) {
    unsafe {
        if (*ft).w.is_none() {
            format_defaults_window(ft, window_pane_window(wp));
        }
        (*ft).wp = if wp.is_null() { None } else { Some(PaneId((*wp).id)) };

        if !(*ft).flags.intersects(format_flags::FORMAT_NOMODE)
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
pub unsafe fn format_defaults_paste_buffer(ft: *mut format_tree, pb: PasteBuffer) {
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

/// Return hyperlink at given coordinates. Caller frees.
pub unsafe fn format_grid_hyperlink(
    gd: *mut Grid,
    x: u32,
    y: u32,
    s: *mut screen,
) -> Option<String> {
    unsafe {
        let mut uri: *const u8 = null();

        let gc = (*gd).get_cell(x, y);
        if gc.flags.intersects(GridFlag::PADDING) {
            return None;
        }
        if (*s).hyperlinks.is_none() || gc.link == 0 {
            return None;
        }
        if !hyperlinks_get(
            (*s).hyperlinks_ptr().unwrap_or(null_mut()),
            gc.link,
            &mut uri,
            null_mut(),
            null_mut(),
        ) {
            return None;
        }
        Some(cstr_to_str(uri).to_string())
    }
}

/// Fuzz-friendly wrapper: expands a format string with FORMAT_NOJOBS and null
/// context (no client, session, window, or pane). Cannot execute shell commands.
/// Initializes global options once.
#[cfg(fuzzing)]
pub fn fuzz_format_expand(input: &[u8]) {
    use std::sync::Once;
    static INIT: Once = Once::new();
    INIT.call_once(|| unsafe {
        use crate::options_::*;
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
            format_flags::FORMAT_NOJOBS,
        );
        format_defaults(ft, null_mut(), None, None, None);
        let result = format_expand(ft, cstr.as_ptr());
        free_(result);
        format_free(ft);
    }
}

