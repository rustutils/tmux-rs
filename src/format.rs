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

/// The items joined with commas, or no value if there are none (C's
/// callbacks return NULL for an empty buffer).
fn format_list(items: impl Iterator<Item = Vec<u8>>) -> format_table_type {
    let items: Vec<Vec<u8>> = items.collect();
    if items.is_empty() {
        return format_table_type::None;
    }
    items.join(&b',').into()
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

/// Callback for `window_stack_index`.
pub unsafe fn format_cb_window_stack_index(ft: &format_tree) -> format_table_type {
    unsafe {
        let Some(wl) = ft.wl else {
            return format_table_type::None;
        };
        let s = session_from_id(wl.session).unwrap_or(null_mut());
        if s.is_null() { return "0".into(); }

        // Its place on the stack counting from 1, 0 if it is not on it.
        let id = wl.id;
        match (*s).lastw().iter().position(|wl| wl.id == id) {
            Some(i) => format!("{}", i + 1).into(),
            None => "0".into(),
        }
    }
}

/// Callback for `window_linked_sessions_list`.
pub unsafe fn format_cb_window_linked_sessions_list(ft: &format_tree) -> format_table_type {
    unsafe {
        let Some(wl) = ft.wl else {
            return format_table_type::None;
        };
        let w = winlink_window(wl);

        format_list((*w).winlinks().iter().map(|wl| {
            session_from_id(wl.session).map_or_else(Vec::new, |s| (*s).name.as_bytes().to_vec())
        }))
    }
}

/// Callback for `window_active_sessions`.
pub unsafe fn format_cb_window_active_sessions(ft: &format_tree) -> format_table_type {
    unsafe {
        let Some(wl) = ft.wl else {
            return format_table_type::None;
        };
        let w = winlink_window(wl);

        let n = (*w).winlinks().iter()
            .filter(|wl| {
                let s = session_from_id(wl.session).unwrap_or(null_mut());
                !s.is_null() && (*s).curw_id() == Some(wl.id)
            })
            .count() as u32;

        format!("{n}").into()
    }
}

/// Callback for `window_active_sessions_list`.
pub unsafe fn format_cb_window_active_sessions_list(ft: &format_tree) -> format_table_type {
    unsafe {
        let Some(wl) = ft.wl else {
            return format_table_type::None;
        };
        let w = winlink_window(wl);

        format_list((*w).winlinks().iter().filter_map(|wl| {
            let s = session_from_id(wl.session)?;
            ((*s).curw_id() == Some(wl.id)).then(|| (*s).name.as_bytes().to_vec())
        }))
    }
}

/// Callback for `window_active_clients`.
pub unsafe fn format_cb_window_active_clients(ft: &format_tree) -> format_table_type {
    unsafe {
        let Some(wl) = ft.wl else {
            return format_table_type::None;
        };
        let w = winlink_window(wl);

        let mut n = 0u32;
        for loop_ in clients_iter() {
            let client_session = client_get_session(loop_);
            if client_session.is_null() {
                continue;
            }

            let curw_w = winlink_window((*client_session).curw_id());
            if w == curw_w {
                n += 1;
            }
        }

        format!("{n}").into()
    }
}

/// Callback for `window_active_clients_list`.
pub unsafe fn format_cb_window_active_clients_list(ft: &format_tree) -> format_table_type {
    unsafe {
        let Some(wl) = ft.wl else {
            return format_table_type::None;
        };
        let w = winlink_window(wl);

        format_list(clients_iter().filter_map(|loop_| {
            let client_session = client_get_session(loop_);
            if client_session.is_null() || winlink_window((*client_session).curw_id()) != w {
                return None;
            }
            Some(client_name_bytes(loop_).to_vec())
        }))
    }
}

/// Callback for `window_layout`.
pub unsafe fn format_cb_window_layout(ft: &format_tree) -> format_table_type {
    unsafe {
        let w = ft.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());

        if w.is_null() {
            return format_table_type::None;
        }

        let root = (*w).state.layout.saved_root().or((*w).state.layout.root());
        layout_dump(&*w, root).map(Into::into).unwrap_or_default()
    }
}

/// Callback for `window_visible_layout`.
pub unsafe fn format_cb_window_visible_layout(ft: &format_tree) -> format_table_type {
    unsafe {
        let w = ft.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());

        if w.is_null() {
            return format_table_type::None;
        }

        layout_dump(&*w, (*w).state.layout.root()).map(Into::into).unwrap_or_default()
    }
}

/// Callback for `pane_start_command`.
pub unsafe fn format_cb_start_command(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

        if wp.is_null() {
            return format_table_type::None;
        }

        cmd_stringify_argv((*wp).argc, (*wp).argv).into()
    }
}

/// Callback for `pane_start_path`.
pub unsafe fn format_cb_start_path(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

        if wp.is_null() {
            return format_table_type::None;
        }

        // The directory may have bytes that are not UTF-8.
        match (*wp).cwd.as_deref() {
            None => "".into(),
            Some(p) => p.as_os_str().as_bytes().to_vec().into(),
        }
    }
}

/// Callback for `pane_current_command`.
pub unsafe fn format_cb_current_command(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

        if wp.is_null() || (*wp).shell.is_none() {
            return format_table_type::None;
        }

        let mut cmd = osdep_get_name((*wp).fd, (*wp).tty.as_ptr());
        if cmd.is_null() || *cmd == b'\0' {
            free_(cmd);
            cmd = CString::new(cmd_stringify_argv((*wp).argc, (*wp).argv))
                .unwrap()
                .into_raw()
                .cast();
            if cmd.is_null() || *cmd == b'\0' {
                free_(cmd);
                let shell_c = std::ffi::CString::new(
                    (*wp).shell.as_deref().unwrap().as_os_str().as_bytes(),
                )
                .unwrap();
                cmd = xstrdup(shell_c.as_ptr().cast()).as_ptr().cast();
            }
        }
        let value = parse_window_name(cmd);
        free_(cmd);
        value.into()
    }
}

/// Callback for `pane_current_path`.
pub unsafe fn format_cb_current_path(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

        if wp.is_null() {
            return format_table_type::None;
        }

        osdep_get_cwd((*wp).fd).map_or(format_table_type::None, |cwd| cwd.into_os_string().into_vec().into())
    }
}

/// Size of C's packed `struct grid_cell_entry`. `history_bytes` reports C's
/// sizes on LP64 so it prints what 3.8 prints, not this port's layout.
const C_GRID_CELL_ENTRY_SIZE: usize = 5;
/// Size of C's packed `struct grid_extd_entry`.
const C_GRID_EXTD_ENTRY_SIZE: usize = 23;
/// Size of C's `struct grid_line` on LP64.
const C_GRID_LINE_SIZE: usize = 40;

/// Callback for `history_bytes`, the memory C would use for the grid.
pub unsafe fn format_cb_history_bytes(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

        if wp.is_null() {
            return format_table_type::None;
        }

        let gd: *mut Grid = &raw mut *(*wp).term.base.grid;
        let mut size: usize = 0;

        for i in 0..((*gd).hsize + (*gd).sy) {
            let gl = (*gd).get_line(i);
            size += gl.celldata.len() * C_GRID_CELL_ENTRY_SIZE;
            size += gl.extddata.len() * C_GRID_EXTD_ENTRY_SIZE;
        }
        size += ((*gd).hsize + (*gd).sy) as usize * C_GRID_LINE_SIZE;

        format!("{size}").into()
    }
}

/// Callback for `history_all_bytes`.
pub unsafe fn format_cb_history_all_bytes(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

        if wp.is_null() {
            return format_table_type::None;
        }

        let gd: *mut Grid = &raw mut *(*wp).term.base.grid;
        let lines = (*gd).hsize + (*gd).sy;
        let mut cells = 0;
        let mut extended_cells = 0;

        for i in 0..lines {
            let gl: *mut GridLine = (*gd).get_line(i);
            cells += (*gl).celldata.len() as u32;
            extended_cells += (*gl).extddata.len() as u32;
        }

        format!(
            "{},{},{},{},{},{}",
            lines,
            lines as usize * C_GRID_LINE_SIZE,
            cells,
            cells as usize * C_GRID_CELL_ENTRY_SIZE,
            extended_cells,
            extended_cells as usize * C_GRID_EXTD_ENTRY_SIZE,
        )
        .into()
    }
}

/// Callback for `pane_tabs`.
pub unsafe fn format_cb_pane_tabs(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

        if wp.is_null() {
            return format_table_type::None;
        }

        let buffer = evbuffer_new();
        if buffer.is_null() {
            fatalx("out of memory");
        }

        let mut first = true;
        for i in 0..(*wp).term.base.grid.sx {
            if !(*wp).term.base.tabs.as_ref().unwrap().borrow().bit_test(i) {
                continue;
            }

            if !first {
                evbuffer_add(buffer, c!(",").cast(), 1);
            }
            evbuffer_add_printf!(buffer, "{i}");
            first = false;
        }

        let size = EVBUFFER_LENGTH(buffer);
        let result = if size != 0 {
            String::from_utf8_lossy(std::slice::from_raw_parts(EVBUFFER_DATA(buffer), size)).into_owned().into()
        } else {
            format_table_type::None
        };
        evbuffer_free(buffer);
        result
    }
}

/// Callback for `pane_fg`.
pub unsafe fn format_cb_pane_fg(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        let mut gc = MaybeUninit::<GridCell>::uninit();

        if wp.is_null() {
            return format_table_type::None;
        }

        tty_default_colours(gc.as_mut_ptr(), wp);

        colour_tostring((*gc.as_ptr()).fg).into_owned().into()
    }
}

/// Callback for `pane_bg`.
pub unsafe fn format_cb_pane_bg(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        let mut gc = MaybeUninit::<GridCell>::uninit();

        if wp.is_null() {
            return format_table_type::None;
        }

        tty_default_colours(gc.as_mut_ptr(), wp);

        colour_tostring((*gc.as_ptr()).bg).into_owned().into()
    }
}

/// Callback for `pane_in_mode`.
pub unsafe fn format_cb_pane_in_mode(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        if wp.is_null() {
            return format_table_type::None;
        }

        let n = (*wp).modes.len() as u32;

        format!("{n}").into()
    }
}

/// Callback for `pane_at_top`.
pub unsafe fn format_cb_pane_at_top(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        if wp.is_null() {
            return format_table_type::None;
        }

        let flag = if window_pane_get_pane_status(wp) == pane_status::PANE_STATUS_TOP {
            (*wp).yoff == 1
        } else {
            (*wp).yoff == 0
        };

        if flag { "1" } else { "0" }.into()
    }
}

/// Callback for `pane_at_bottom`.
pub unsafe fn format_cb_pane_at_bottom(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        if wp.is_null() {
            return format_table_type::None;
        }

        let w = window_pane_window(wp);
        let flag = if window_pane_get_pane_status(wp) == pane_status::PANE_STATUS_BOTTOM {
            (*wp).yoff + (*wp).sy == (*w).state.sy - 1
        } else {
            (*wp).yoff + (*wp).sy == (*w).state.sy
        };

        if flag { "1" } else { "0" }.into()
    }
}

/// Callback for `cursor_character`.
pub unsafe fn format_cb_cursor_character(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        if wp.is_null() {
            return format_table_type::None;
        }
        let gc = (*wp).term.base.grid.view_get_cell((*wp).term.base.cx, (*wp).term.base.cy);
        if !gc.flags.intersects(GridFlag::PADDING) {
            format!(
                "{1:0$}",
                gc.data.size as usize,
                _s((&raw const gc.data.data).cast::<u8>())
            )
            .into()
        } else {
            format_table_type::None
        }
    }
}

pub unsafe fn format_cb_alternate_on(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.saved_grid.is_some() {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_alternate_saved_x(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            return format!("{}", (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.saved_cx).into();
        }
        format_table_type::None
    }
}

pub unsafe fn format_cb_alternate_saved_y(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            return format!("{}", (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.saved_cy).into();
        }
        format_table_type::None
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

/// Callback for `cursor_flag`.
pub unsafe fn format_cb_cursor_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.mode.intersects(mode_flag::MODE_CURSOR) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `cursor_x`.
pub unsafe fn format_cb_cursor_x(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            return format!("{}", (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.cx).into();
        }
        format_table_type::None
    }
}

/// Callback for `cursor_y`.
pub unsafe fn format_cb_cursor_y(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            return format!("{}", (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.cy).into();
        }
        format_table_type::None
    }
}

/// Callback for `history_limit`.
pub unsafe fn format_cb_history_limit(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            return format!("{}", (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.grid.hlimit).into();
        }
        format_table_type::None
    }
}

/// Callback for `history_size`.
pub unsafe fn format_cb_history_size(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            return format!("{}", (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.grid.hsize).into();
        }
        format_table_type::None
    }
}

/// Callback for `insert_flag`.
pub unsafe fn format_cb_insert_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.mode.intersects(mode_flag::MODE_INSERT) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `keypad_cursor_flag`.
pub unsafe fn format_cb_keypad_cursor_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.mode.intersects(mode_flag::MODE_KCURSOR) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `keypad_flag`.
pub unsafe fn format_cb_keypad_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.mode.intersects(mode_flag::MODE_KKEYPAD) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `mouse_all_flag`.
pub unsafe fn format_cb_mouse_all_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.mode.intersects(mode_flag::MODE_MOUSE_ALL) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `mouse_any_flag`.
pub unsafe fn format_cb_mouse_any_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.mode.intersects(ALL_MOUSE_MODES) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `mouse_button_flag`.
pub unsafe fn format_cb_mouse_button_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut()))
                .term.base
                .mode
                .intersects(mode_flag::MODE_MOUSE_BUTTON)
            {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `mouse_sgr_flag`.
pub unsafe fn format_cb_mouse_sgr_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.mode.intersects(mode_flag::MODE_MOUSE_SGR) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `mouse_standard_flag`.
pub unsafe fn format_cb_mouse_standard_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut()))
                .term.base
                .mode
                .intersects(mode_flag::MODE_MOUSE_STANDARD)
            {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `mouse_utf8_flag`.
pub unsafe fn format_cb_mouse_utf8_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.mode.intersects(mode_flag::MODE_MOUSE_UTF8) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `origin_flag`.
pub unsafe fn format_cb_origin_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.mode.intersects(mode_flag::MODE_ORIGIN) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_active`.
pub unsafe fn format_cb_pane_active(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        if !wp.is_null() {
            if wp == window_active_pane(window_pane_window(wp)) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_at_left`.
pub unsafe fn format_cb_pane_at_left(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).xoff == 0 {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_at_right`.
pub unsafe fn format_cb_pane_at_right(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        if !wp.is_null() {
            if (*wp).xoff + (*wp).sx == (*window_pane_window(wp)).state.sx {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_bottom`.
pub unsafe fn format_cb_pane_bottom(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            return format!("{}", (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).yoff + (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).sy - 1).into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_dead`.
///
/// A pane is dead once its program is gone and its exit status is in
/// (3.8). A pane made with split-window -I has no program and is not.
pub unsafe fn format_cb_pane_dead(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        if !wp.is_null() {
            if (*wp).fd == -1 && (*wp).flags.intersects(window_pane_flags::PANE_STATUSREADY) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_dead_signal`.
pub unsafe fn format_cb_pane_dead_signal(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        if !wp.is_null() {
            if (*wp).flags.intersects(window_pane_flags::PANE_STATUSREADY)
                && WIFSIGNALED((*wp).status)
            {
                return format!("{}", WTERMSIG((*wp).status)).into();
            }
            return format_table_type::None;
        }
        format_table_type::None
    }
}

/// Callback for `pane_dead_status`.
pub unsafe fn format_cb_pane_dead_status(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        if !wp.is_null() {
            if (*wp).flags.intersects(window_pane_flags::PANE_STATUSREADY)
                && WIFEXITED((*wp).status)
            {
                return format!("{}", WEXITSTATUS((*wp).status)).into();
            }
            return format_table_type::None;
        }
        format_table_type::None
    }
}

/// Callback for `pane_dead_time`.
pub unsafe fn format_cb_pane_dead_time(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        if !wp.is_null() && (*wp).flags.intersects(window_pane_flags::PANE_STATUSDRAWN) {
            return format_table_type::Time((*wp).dead_time);
        }
        format_table_type::None
    }
}

/// Callback for `pane_format`.
pub unsafe fn format_cb_pane_format(ft: &format_tree) -> format_table_type {
    if ft.type_ == format_type::FORMAT_TYPE_PANE {
        return "1".into();
    }
    "0".into()
}

/// Callback for `pane_height`.
pub unsafe fn format_cb_pane_height(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            return format!("{}", (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).sy).into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_id`.
pub unsafe fn format_cb_pane_id(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            return format!("%{}", (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).id).into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_index`.
pub unsafe fn format_cb_pane_index(ft: &format_tree) -> format_table_type {
    unsafe {
        let mut idx: u32 = 0;
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        if !wp.is_null() && window_pane_index(wp, &mut idx) == 0 {
            return format!("{idx}").into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_input_off`.
pub unsafe fn format_cb_pane_input_off(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut()))
                .flags
                .intersects(window_pane_flags::PANE_INPUTOFF)
            {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_unseen_changes`.
pub unsafe fn format_cb_pane_unseen_changes(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut()))
                .flags
                .intersects(window_pane_flags::PANE_UNSEENCHANGES)
            {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_key_mode`.
pub unsafe fn format_cb_pane_key_mode(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() && !(*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).screen.is_null() {
            match (*(*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).screen).mode & EXTENDED_KEY_MODES {
                mode_flag::MODE_KEYS_EXTENDED => return "Ext 1".into(),
                mode_flag::MODE_KEYS_EXTENDED_2 => {
                    return "Ext 2".into();
                }
                _ => return "VT10x".into(),
            }
        }
        format_table_type::None
    }
}

/// Callback for `pane_last`.
pub unsafe fn format_cb_pane_last(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        if !wp.is_null() {
            if wp == window_pane_ptr((*window_pane_window(wp)).state.panes.last_active()) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_left`.
pub unsafe fn format_cb_pane_left(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            return format!("{}", (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).xoff).into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_marked`.
pub unsafe fn format_cb_pane_marked(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if server_check_marked() && (*(&raw const MARKED_PANE)).wp == ft.wp && ft.wp.is_some() {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_marked_set`.
pub unsafe fn format_cb_pane_marked_set(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if server_check_marked() {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_mode`.
pub unsafe fn format_cb_pane_mode(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            let wme = (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).modes.first().copied().unwrap_or(null_mut());
            if !wme.is_null() {
                return (*(*wme).mode).name.into();
            }
            return format_table_type::None;
        }
        format_table_type::None
    }
}

/// Callback for `pane_path`.
pub unsafe fn format_cb_pane_path(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
            return match (*wp).term.base.path.as_ref() {
                Some(p) => p.to_bytes().to_vec().into(),
                None => "".into(),
            };
        }
        format_table_type::None
    }
}

/// Callback for `pane_pb_progress`: the progress a program reported
/// with OSC 9;4, in percent.
pub unsafe fn format_cb_pane_pb_progress(ft: &format_tree) -> format_table_type {
    unsafe {
        match ft.wp.and_then(|id| pane_from_id(id)) {
            Some(wp) => (*wp).term.base.progress_bar.progress.to_string().into(),
            None => format_table_type::None,
        }
    }
}

/// Callback for `pane_pb_state`: the state of the progress bar a program
/// set with OSC 9;4.
pub unsafe fn format_cb_pane_pb_state(ft: &format_tree) -> format_table_type {
    unsafe {
        let Some(wp) = ft.wp.and_then(|id| pane_from_id(id)) else {
            return format_table_type::None;
        };
        match (*wp).term.base.progress_bar.state {
            progress_bar_state::Hidden => "hidden",
            progress_bar_state::Normal => "normal",
            progress_bar_state::Error => "error",
            progress_bar_state::Indeterminate => "indeterminate",
            progress_bar_state::Paused => "paused",
        }
        .into()
    }
}

/// Callback for `pane_pid`: the pane's process while its terminal is
/// open, nothing once it has exited (3.8).
pub unsafe fn format_cb_pane_pid(ft: &format_tree) -> format_table_type {
    unsafe {
        match format_pane(ft) {
            Some(wp) if wp.fd != -1 => format!("{}", wp.pid as i64).into(),
            _ => format_table_type::None,
        }
    }
}

/// Callback for `pane_pipe`.
pub unsafe fn format_cb_pane_pipe(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).pipe_fd != -1 {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_right`.
pub unsafe fn format_cb_pane_right(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            return format!("{}", (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).xoff + (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).sx - 1).into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_search_string`.
pub unsafe fn format_cb_pane_search_string(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
            return (*wp).searchstr.clone().unwrap_or_default().into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_synchronized`.
pub unsafe fn format_cb_pane_synchronized(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if options_get_number___::<i64>(&*(*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).options, "synchronize-panes") != 0 {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_title`.
pub unsafe fn format_cb_pane_title(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
            return (*wp).term.base.title.to_bytes().to_vec().into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_top`.
pub unsafe fn format_cb_pane_top(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            return format!("{}", (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).yoff).into();
        }
        format_table_type::None
    }
}

/// Callback for `pane_tty`.
pub unsafe fn format_cb_pane_tty(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            let wp = ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
            let tty = &(*wp).tty;
            let end = tty.iter().position(|&b| b == 0).unwrap_or(tty.len());
            return tty[..end].to_vec().into();
        }
        format_table_type::None
    }
}

/// The layout cell of pane `wp` before a zoom, the saved one when the
/// window is zoomed, and whether it was the saved one.
unsafe fn pane_unzoomed_cell(wp: *mut window_pane) -> Option<(LayoutCellId, bool)> {
    unsafe {
        if let Some(saved) = pane_saved_layout_cell(wp) {
            return Some((saved, true));
        }
        pane_layout_cell(wp).map(|lc| (lc, false))
    }
}

/// Callback for `pane_unzoomed_height`: the pane's height as it is
/// without a zoom, less the line of a pane status line on its edge (the
/// window's for a saved cell, the pane's own otherwise).
/// Floating panes are not ported.
pub unsafe fn format_cb_pane_unzoomed_height(ft: &format_tree) -> format_table_type {
    unsafe {
        let Some(wp) = ft.wp.and_then(|id| pane_from_id(id)) else {
            return format_table_type::None;
        };
        let Some((lc, saved)) = pane_unzoomed_cell(wp) else {
            return format_table_type::None;
        };
        let w = window_pane_window(wp);
        let layout = &(*w).state.layout;
        let mut sy = layout.cell(lc).expect("a pane's cell").sy;
        let root = layout.saved_root().or(layout.root());
        let status = if saved {
            window_get_pane_status(&*w)
        } else {
            window_pane_get_pane_status(wp)
        };
        if root.is_some_and(|root| layout.add_horizontal_border(root, lc, status)) && sy > 1 {
            sy -= 1;
        }
        format!("{sy}").into()
    }
}

/// Callback for `pane_unzoomed_width`: the pane's width as it is
/// without a zoom. Scrollbars are not ported.
pub unsafe fn format_cb_pane_unzoomed_width(ft: &format_tree) -> format_table_type {
    unsafe {
        let Some(wp) = ft.wp.and_then(|id| pane_from_id(id)) else {
            return format_table_type::None;
        };
        match pane_unzoomed_cell(wp) {
            Some((lc, _)) => {
                let w = window_pane_window(wp);
                format!("{}", (*w).state.layout.cell(lc).expect("a pane's cell").sx).into()
            }
            None => format_table_type::None,
        }
    }
}

/// Callback for `pane_width`.
pub unsafe fn format_cb_pane_width(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            return format!("{}", (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).sx).into();
        }
        format_table_type::None
    }
}

/// Callback for `scroll_region_lower`.
pub unsafe fn format_cb_scroll_region_lower(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            return format!("{}", (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.rlower).into();
        }
        format_table_type::None
    }
}

/// Callback for `scroll_region_upper`.
pub unsafe fn format_cb_scroll_region_upper(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            return format!("{}", (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.rupper).into();
        }
        format_table_type::None
    }
}

/// Callback for `window_active`.
pub unsafe fn format_cb_window_active(ft: &format_tree) -> format_table_type {
    unsafe {
        if let Some(wl) = ft.wl {
            let s = session_from_id(wl.session).unwrap_or(null_mut());
            if !s.is_null() && ft.wl.map(|wl| wl.id) == (*s).curw_id() {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `window_activity_flag`.
pub fn format_cb_window_activity_flag(ft: &format_tree) -> format_table_type {
    if let Some(wl) = ft.wl {
        if wl
            .flags
            .intersects(winlink_flags::WINLINK_ACTIVITY)
        {
            return "1".into();
        }
        return "0".into();
    }
    format_table_type::None
}

/// Callback for `window_bell_flag`.
pub fn format_cb_window_bell_flag(ft: &format_tree) -> format_table_type {
    if let Some(wl) = ft.wl {
        if wl.flags.intersects(winlink_flags::WINLINK_BELL) {
            return "1".into();
        }
        return "0".into();
    }
    format_table_type::None
}

/// Callback for `window_bigger`.
pub unsafe fn format_cb_window_bigger(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            let mut ox: u32 = 0;
            let mut oy: u32 = 0;
            let mut sx: u32 = 0;
            let mut sy: u32 = 0;
            if tty_window_offset(&raw mut (*ft.c_ptr()).tty, &mut ox, &mut oy, &mut sx, &mut sy) != 0 {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `window_cell_height`.
pub unsafe fn format_cb_window_cell_height(ft: &format_tree) -> format_table_type {
    unsafe {
        let w = ft.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
        if !w.is_null() {
            return format!("{}", (*w).state.ypixel).into();
        }
        format_table_type::None
    }
}

/// Callback for `window_cell_width`.
pub unsafe fn format_cb_window_cell_width(ft: &format_tree) -> format_table_type {
    unsafe {
        let w = ft.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
        if !w.is_null() {
            return format!("{}", (*w).state.xpixel).into();
        }
        format_table_type::None
    }
}

/// Callback for `window_end_flag`.
pub unsafe fn format_cb_window_end_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        if let Some(wl) = ft.wl {
            let s = session_from_id(wl.session).unwrap_or(null_mut());
            if !s.is_null() && ft.wl.map(|wl| wl.id) == (*s).windows().last().map(|wl| wl.id) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `window_flags`.
pub unsafe fn format_cb_window_flags(ft: &format_tree) -> format_table_type {
    unsafe {
        if let Some(wl) = ft.wl {
            return window_printable_flags(wl, 1).into();
        }
        format_table_type::None
    }
}

/// Callback for `window_format`.
pub unsafe fn format_cb_window_format(ft: &format_tree) -> format_table_type {
    if ft.type_ == format_type::FORMAT_TYPE_WINDOW {
        return "1".into();
    }
    "0".into()
}

/// Callback for `window_height`.
pub unsafe fn format_cb_window_height(ft: &format_tree) -> format_table_type {
    unsafe {
        let w = ft.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
        if !w.is_null() {
            return format!("{}", (*w).state.sy).into();
        }
        format_table_type::None
    }
}

/// Callback for `window_id`.
pub unsafe fn format_cb_window_id(ft: &format_tree) -> format_table_type {
    unsafe {
        let w = ft.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
        if !w.is_null() {
            return format!("@{}", (*w).id).into();
        }
        format_table_type::None
    }
}

/// Callback for `window_index`.
pub fn format_cb_window_index(ft: &format_tree) -> format_table_type {
    if let Some(wl) = ft.wl {
        return format!("{}", wl.idx).into();
    }
    format_table_type::None
}

/// Callback for `window_last_flag`.
pub unsafe fn format_cb_window_last_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        if let Some(wl) = ft.wl {
            let s = session_from_id(wl.session).unwrap_or(null_mut());
            if !s.is_null() && ft.wl.map(|wl| wl.id) == (*s).lastw().first().map(|wl| wl.id) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `window_linked`.
pub fn format_cb_window_linked(ft: &format_tree) -> format_table_type {
    if let Some(wl) = ft.wl {
        // Linked into more than one place, groups included (3.8 no
        // longer uses the reference count here).
        let wid = wl.window;
        if window_linked_anywhere(wid) {
            return "1".into();
        }
        return "0".into();
    }
    format_table_type::None
}

/// Callback for `window_linked_sessions`.
pub fn format_cb_window_linked_sessions(ft: &format_tree) -> format_table_type {
    if let Some(wl) = ft.wl {
        let wid = wl.window;
        return format!("{}", window_linked_sessions(wid)).into();
    }
    format_table_type::None
}

/// Callback for `window_marked_flag`.
pub unsafe fn format_cb_window_marked_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        if let Some(wl) = ft.wl {
            if server_check_marked() && MARKED_PANE.wl == Some(wl.id) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `window_name`.
pub unsafe fn format_cb_window_name(ft: &format_tree) -> format_table_type {
    unsafe {
        let w = ft.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
        if !w.is_null() {
            return (*w).name.clone().unwrap_or_default().into();
        }
        format_table_type::None
    }
}

/// Callback for `window_offset_x`.
pub unsafe fn format_cb_window_offset_x(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            let mut ox: u32 = 0;
            let mut oy: u32 = 0;
            let mut sx: u32 = 0;
            let mut sy: u32 = 0;
            if tty_window_offset(&raw mut (*ft.c_ptr()).tty, &mut ox, &mut oy, &mut sx, &mut sy) != 0 {
                return format!("{ox}").into();
            }
        }
        format_table_type::None
    }
}

/// Callback for `window_offset_y`.
pub unsafe fn format_cb_window_offset_y(ft: &format_tree) -> format_table_type {
    unsafe {
        if !ft.c_ptr().is_null() {
            let mut ox: u32 = 0;
            let mut oy: u32 = 0;
            let mut sx: u32 = 0;
            let mut sy: u32 = 0;
            if tty_window_offset(&raw mut (*ft.c_ptr()).tty, &mut ox, &mut oy, &mut sx, &mut sy) != 0 {
                return format!("{oy}").into();
            }
        }
        format_table_type::None
    }
}

/// Callback for `window_panes`.
pub unsafe fn format_cb_window_panes(ft: &format_tree) -> format_table_type {
    unsafe {
        let w = ft.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
        if !w.is_null() {
            return format!("{}", window_count_panes(&*w)).into();
        }
        format_table_type::None
    }
}

/// Callback for `window_raw_flags`.
pub unsafe fn format_cb_window_raw_flags(ft: &format_tree) -> format_table_type {
    unsafe {
        if let Some(wl) = ft.wl {
            return window_printable_flags(wl, 0).into();
        }
        format_table_type::None
    }
}

/// Callback for `window_silence_flag`.
pub fn format_cb_window_silence_flag(ft: &format_tree) -> format_table_type {
    if let Some(wl) = ft.wl {
        if wl.flags.intersects(winlink_flags::WINLINK_SILENCE) {
            return "1".into();
        }
        return "0".into();
    }
    format_table_type::None
}

/// Callback for `window_start_flag`.
pub unsafe fn format_cb_window_start_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        if let Some(wl) = ft.wl {
            let s = session_from_id(wl.session).unwrap_or(null_mut());
            if !s.is_null() && ft.wl.map(|wl| wl.id) == (*s).windows().first().map(|wl| wl.id) {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `window_width`.
pub unsafe fn format_cb_window_width(ft: &format_tree) -> format_table_type {
    unsafe {
        let w = ft.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
        if !w.is_null() {
            return format!("{}", (*w).state.sx).into();
        }
        format_table_type::None
    }
}

/// Callback for `window_zoomed_flag`.
pub unsafe fn format_cb_window_zoomed_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        let w = ft.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
        if !w.is_null() {
            if (*w).state.zoomed {
                return "1".into();
            }
            return "0".into();
        }
        format_table_type::None
    }
}

/// Callback for `wrap_flag`.
pub unsafe fn format_cb_wrap_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        if ft.wp.is_some() {
            if (*ft.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).term.base.mode.intersects(mode_flag::MODE_WRAP) {
                return "1".into();
            }
            return "0".into();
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

/// Callback for `window_activity`.
pub unsafe fn format_cb_window_activity(ft: &format_tree) -> format_table_type {
    unsafe {
        let w = ft.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
        if !w.is_null() {
            return format_table_type::Time((*w).activity_time);
        }
        format_table_type::None
    }
}

/// The pane of a tree, if it has one that still exists.
///
/// # Safety
/// The pane registry must hold valid panes.
unsafe fn format_pane<'a>(ft: &format_tree) -> Option<&'a window_pane> {
    unsafe { ft.wp.and_then(|id| pane_from_id(id)).map(|wp| &*wp) }
}

/// The screen a pane shows now (a mode's screen while one is active), as
/// C's `wp->screen`, which the cursor and mode variables read.
///
/// # Safety
/// The pane registry must hold valid panes.
unsafe fn format_pane_screen<'a>(ft: &format_tree) -> Option<&'a screen> {
    unsafe { format_pane(ft).and_then(|wp| wp.screen.as_ref()) }
}

/// "1" or "0" for a mode of the screen a pane shows.
///
/// # Safety
/// The pane registry must hold valid panes.
unsafe fn format_screen_mode(ft: &format_tree, mode: mode_flag) -> format_table_type {
    unsafe {
        match format_pane_screen(ft) {
            Some(s) => if s.mode.intersects(mode) { "1" } else { "0" }.into(),
            None => format_table_type::None,
        }
    }
}

/// Callback for `bracket_paste_flag`.
pub unsafe fn format_cb_bracket_paste_flag(ft: &format_tree) -> format_table_type {
    unsafe { format_screen_mode(ft, mode_flag::MODE_BRACKETPASTE) }
}

/// Callback for `synchronized_output_flag`: whether the pane's program
/// has synchronized output on (DECSET 2026).
pub unsafe fn format_cb_synchronized_output_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        format_pane(ft).map_or(format_table_type::None, |wp| {
            if wp.term.base.mode.intersects(mode_flag::MODE_SYNC) {
                "1".into()
            } else {
                "0".into()
            }
        })
    }
}

/// Callback for `cursor_blinking`.
pub unsafe fn format_cb_cursor_blinking(ft: &format_tree) -> format_table_type {
    unsafe { format_screen_mode(ft, mode_flag::MODE_CURSOR_BLINKING) }
}

/// Callback for `cursor_very_visible`.
pub unsafe fn format_cb_cursor_very_visible(ft: &format_tree) -> format_table_type {
    unsafe { format_screen_mode(ft, mode_flag::MODE_CURSOR_VERY_VISIBLE) }
}

/// Callback for `cursor_colour`: the colour the application set, or the
/// default from the cursor-colour option.
pub unsafe fn format_cb_cursor_colour(ft: &format_tree) -> format_table_type {
    unsafe {
        let Some(s) = format_pane_screen(ft) else {
            return format_table_type::None;
        };
        let colour = if s.ccolour != -1 { s.ccolour } else { s.default_ccolour };
        colour_tostring(colour).into_owned().into()
    }
}

/// Callback for `cursor_shape`.
pub unsafe fn format_cb_cursor_shape(ft: &format_tree) -> format_table_type {
    unsafe {
        let Some(s) = format_pane_screen(ft) else {
            return format_table_type::None;
        };
        match s.cstyle {
            screen_cursor_style::SCREEN_CURSOR_BLOCK => "block",
            screen_cursor_style::SCREEN_CURSOR_UNDERLINE => "underline",
            screen_cursor_style::SCREEN_CURSOR_BAR => "bar",
            screen_cursor_style::SCREEN_CURSOR_DEFAULT => "default",
        }
        .into()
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

/// Callback for `history_added`: lines moved into the history.
pub unsafe fn format_cb_history_added(ft: &format_tree) -> format_table_type {
    unsafe {
        format_pane(ft).map_or(format_table_type::None, |wp| {
            wp.term.base.grid.scroll_added.to_string().into()
        })
    }
}

/// Callback for `history_collected`: lines dropped from the history at
/// its limit.
pub unsafe fn format_cb_history_collected(ft: &format_tree) -> format_table_type {
    unsafe {
        format_pane(ft).map_or(format_table_type::None, |wp| {
            wp.term.base.grid.scroll_collected.to_string().into()
        })
    }
}

/// Callback for `history_generation`: changes when the history is
/// cleared or reflowed.
pub unsafe fn format_cb_history_generation(ft: &format_tree) -> format_table_type {
    unsafe {
        format_pane(ft).map_or(format_table_type::None, |wp| {
            wp.term.base.grid.scroll_generation.to_string().into()
        })
    }
}

/// Callback for `pane_output_generation`: changes when the pane's
/// program writes.
pub unsafe fn format_cb_pane_output_generation(ft: &format_tree) -> format_table_type {
    unsafe {
        format_pane(ft).map_or(format_table_type::None, |wp| {
            wp.output_generation.to_string().into()
        })
    }
}

/// A time of a pane as a format value, nothing when it is 0 (not set).
fn format_pane_time(t: time_t) -> format_table_type {
    if t == 0 {
        return format_table_type::None;
    }
    format_table_type::Time(Timestamp { sec: t, usec: 0 })
}

/// Callback for `pane_last_prompt_time`: when the pane's shell last
/// showed a prompt (OSC 133 A).
pub unsafe fn format_cb_pane_last_prompt_time(ft: &format_tree) -> format_table_type {
    unsafe {
        match format_pane(ft) {
            Some(wp) => format_pane_time(wp.last_prompt_time),
            None => format_table_type::None,
        }
    }
}

/// Callback for `pane_command_start_time`: when the last command of the
/// pane's shell started (OSC 133 C).
pub unsafe fn format_cb_pane_command_start_time(ft: &format_tree) -> format_table_type {
    unsafe {
        match format_pane(ft) {
            Some(wp) => format_pane_time(wp.cmd_start_time),
            None => format_table_type::None,
        }
    }
}

/// Callback for `pane_command_end_time`: when the last command of the
/// pane's shell ended (OSC 133 D).
pub unsafe fn format_cb_pane_command_end_time(ft: &format_tree) -> format_table_type {
    unsafe {
        match format_pane(ft) {
            Some(wp) => format_pane_time(wp.cmd_end_time),
            None => format_table_type::None,
        }
    }
}

/// Callback for `pane_command_running`: 1 while a command of the pane's
/// shell runs (between OSC 133 C and D).
pub unsafe fn format_cb_pane_command_running(ft: &format_tree) -> format_table_type {
    unsafe {
        match format_pane(ft) {
            Some(wp) => {
                if wp.flags.intersects(window_pane_flags::PANE_CMDRUNNING) {
                    "1".into()
                } else {
                    "0".into()
                }
            }
            None => format_table_type::None,
        }
    }
}

/// Callback for `pane_command_duration`: the seconds the last command of
/// the pane's shell took, or has taken so far.
pub unsafe fn format_cb_pane_command_duration(ft: &format_tree) -> format_table_type {
    unsafe {
        let Some(wp) = format_pane(ft).filter(|wp| wp.cmd_start_time != 0) else {
            return format_table_type::None;
        };
        let end = if wp.flags.intersects(window_pane_flags::PANE_CMDRUNNING) {
            libc::time(null_mut())
        } else {
            wp.cmd_end_time
        };
        (end.max(wp.cmd_start_time) - wp.cmd_start_time)
            .to_string()
            .into()
    }
}

/// Callback for `pane_command_status`: the exit status of the last
/// command of the pane's shell (OSC 133 D).
pub unsafe fn format_cb_pane_command_status(ft: &format_tree) -> format_table_type {
    unsafe {
        match format_pane(ft) {
            Some(wp) if wp.cmd_status != -1 => wp.cmd_status.to_string().into(),
            _ => format_table_type::None,
        }
    }
}

/// Callback for `pane_last_output_time`: when the pane's program last
/// wrote, not set before it has.
pub unsafe fn format_cb_pane_last_output_time(ft: &format_tree) -> format_table_type {
    unsafe {
        match format_pane(ft) {
            Some(wp) if wp.last_output_time != 0 => format_table_type::Time(Timestamp {
                sec: wp.last_output_time,
                usec: 0,
            }),
            _ => format_table_type::None,
        }
    }
}

/// Callback for `pane_flags`: `*` for the active pane, `-` for the last
/// one, `Z` when zoomed, as `window_pane_printable_flags`. 3.8's F, A and O
/// are for floating and modal panes, which tmux-rs does not have yet.
pub unsafe fn format_cb_pane_flags(ft: &format_tree) -> format_table_type {
    unsafe {
        let Some(wp) = ft.wp.and_then(|id| pane_from_id(id)) else {
            return format_table_type::None;
        };
        let w = window_pane_window(wp);
        let mut flags = String::new();
        if wp == window_active_pane(w) {
            flags.push('*');
        }
        if wp == window_pane_ptr((*w).state.panes.last_active()) {
            flags.push('-');
        }
        if (*wp).flags.intersects(window_pane_flags::PANE_ZOOMED) {
            flags.push('Z');
        }
        flags.into()
    }
}

/// Callback for `pane_pipe_pid`: the pipe-pane process, while there is one.
pub unsafe fn format_cb_pane_pipe_pid(ft: &format_tree) -> format_table_type {
    unsafe {
        match format_pane(ft) {
            Some(wp) if wp.pipe_fd != -1 => wp.pipe_pid.to_string().into(),
            _ => format_table_type::None,
        }
    }
}

/// The private modes `pane_private_modes` reports, with their DECSET
/// numbers. 3.8 also has 2031 (theme updates), a mode tmux-rs does not
/// have yet.
const FORMAT_PRIVATE_MODES: &[(mode_flag, u32)] = &[
    (mode_flag::MODE_KCURSOR, 1),
    (mode_flag::MODE_ORIGIN, 6),
    (mode_flag::MODE_WRAP, 7),
    (mode_flag::MODE_CURSOR_BLINKING, 12),
    (mode_flag::MODE_CURSOR, 25),
    (mode_flag::MODE_MOUSE_STANDARD, 1000),
    (mode_flag::MODE_MOUSE_BUTTON, 1002),
    (mode_flag::MODE_MOUSE_ALL, 1003),
    (mode_flag::MODE_FOCUSON, 1004),
    (mode_flag::MODE_MOUSE_UTF8, 1005),
    (mode_flag::MODE_MOUSE_SGR, 1006),
    (mode_flag::MODE_BRACKETPASTE, 2004),
    (mode_flag::MODE_SYNC, 2026),
    (mode_flag::MODE_THEME_UPDATES, 2031),
];

/// The DECSET numbers of the private modes set in `mode`, joined with
/// commas. Cursor blinking counts only when the application set it, not
/// when it comes from the cursor-style option.
fn format_private_modes(mode: mode_flag) -> String {
    FORMAT_PRIVATE_MODES
        .iter()
        .filter(|(flag, _)| mode.contains(*flag))
        .filter(|(flag, _)| {
            *flag != mode_flag::MODE_CURSOR_BLINKING || mode.contains(mode_flag::MODE_CURSOR_BLINKING_SET)
        })
        .map(|(_, n)| n.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// Callback for `pane_private_modes`: the private modes of the pane's own
/// screen.
pub unsafe fn format_cb_pane_private_modes(ft: &format_tree) -> format_table_type {
    unsafe { format_pane(ft).map_or(format_table_type::None, |wp| format_private_modes(wp.term.base.mode).into()) }
}

/// Quotes `s` for the shell in single quotes, a single quote as `'\''`.
fn format_quote_shell_single(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() + 2);
    out.push(b'\'');
    for &b in s {
        if b == b'\'' {
            out.extend_from_slice(b"'\\''");
        } else {
            out.push(b);
        }
    }
    out.push(b'\'');
    out
}

/// Callback for `pane_start_command_list`: the pane's command, each
/// argument quoted for the shell.
pub unsafe fn format_cb_start_command_list(ft: &format_tree) -> format_table_type {
    unsafe {
        let Some(wp) = format_pane(ft) else {
            return format_table_type::None;
        };
        let argc = usize::try_from(wp.argc).unwrap_or(0);
        let args: Vec<Vec<u8>> = (0..argc)
            .map(|i| format_quote_shell_single(CStr::from_ptr((*wp.argv.add(i)).cast()).to_bytes()))
            .collect();
        args.join(&b' ').into()
    }
}

/// Callback for `pane_x`.
pub unsafe fn format_cb_pane_x(ft: &format_tree) -> format_table_type {
    unsafe { format_pane(ft).map_or(format_table_type::None, |wp| wp.xoff.to_string().into()) }
}

/// Callback for `pane_y`.
pub unsafe fn format_cb_pane_y(ft: &format_tree) -> format_table_type {
    unsafe { format_pane(ft).map_or(format_table_type::None, |wp| wp.yoff.to_string().into()) }
}

/// Callback for `pane_zoomed_flag`.
pub unsafe fn format_cb_pane_zoomed_flag(ft: &format_tree) -> format_table_type {
    unsafe {
        format_pane(ft).map_or(format_table_type::None, |wp| {
            if wp.flags.intersects(window_pane_flags::PANE_ZOOMED) { "1" } else { "0" }.into()
        })
    }
}

/// The manual size of a window from `size`, empty unless window-size is
/// manual.
///
/// # Safety
/// The window registry must hold valid windows.
unsafe fn format_window_manual(ft: &format_tree, size: impl FnOnce(&window) -> u32) -> format_table_type {
    unsafe {
        let Some(w) = ft.w.and_then(|id| window_from_id(id)) else {
            return format_table_type::None;
        };
        let manual: i64 = options_get_number___(&*(*w).options, "window-size");
        if manual != window_size_option::WINDOW_SIZE_MANUAL as i64 {
            return "".into();
        }
        size(&*w).to_string().into()
    }
}

/// Callback for `window_manual_width`.
pub unsafe fn format_cb_window_manual_width(ft: &format_tree) -> format_table_type {
    unsafe { format_window_manual(ft, |w| w.state.manual_sx) }
}

/// Callback for `window_manual_height`.
pub unsafe fn format_cb_window_manual_height(ft: &format_tree) -> format_table_type {
    unsafe { format_window_manual(ft, |w| w.state.manual_sy) }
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

