// Copyright (c) 2015 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use std::ffi::CString;
use std::ptr::{null, null_mut};

use tmux_log::fatalx;

use crate::cmd::queue::{CmdqItem, cmdq_error, cmdq_get_client, cmdq_get_current, cmdq_get_event};
use crate::cmd::{cmd_mouse_pane, cmd_mouse_window};
use crate::compat::{strlcat, strtonum_};
use crate::ffi::{_s, c, function_name};
use crate::keys::mouse::MouseEvent;
use crate::libc;
use crate::libc::strlen;
use crate::links::WinlinkId;
use crate::server::client::{Client, client_get_session, server_client_get_pane};
use crate::server::{MARKED_PANE, clients_iter, server_check_marked};
use crate::session::{
    Session, SessionId, session_alive, session_curw_id, session_find, session_find_by_id_str,
    session_from_id, session_has, session_lastw, session_windows, sessions_iter,
};
use crate::text_bytes::ByteText;
use crate::window::state::Direction;
use crate::window::{
    ALL_WINDOW_PANES, PaneId, Window, WindowId, WindowPane, WinlinkRef, pane_from_id,
    pane_id_from_ptr, pane_ptr_from_id, window_active_pane, window_find_by_id_str,
    window_find_string, window_from_id, window_has_pane, window_pane_at_index, window_pane_find,
    window_pane_find_by_id_str, window_pane_next_by_number, window_pane_previous_by_number,
    window_pane_window, winlink_find_by_index, winlink_get, winlink_next_by_number, winlink_of,
    winlink_previous_by_number, winlink_window,
};

/// Command find structures.

#[derive(Copy, Clone, Default)]
pub enum CmdFindType {
    #[default]
    Pane,
    Window,
    Session,
}

#[derive(Copy, Clone, Default)]
pub struct CmdFindState {
    pub flags: CmdFindFlags,

    pub s: Option<SessionId>,
    pub wl: Option<WinlinkId>,
    pub w: Option<WindowId>,
    pub wp: Option<PaneId>,
    pub idx: i32,
}

impl CmdFindState {
    /// A state with nothing found, as [`Default`] makes but usable in
    /// a constant.
    pub const EMPTY: Self = Self {
        flags: CmdFindFlags::empty(),
        s: None,
        wl: None,
        w: None,
        wp: None,
        idx: 0,
    };
}

bitflags::bitflags! {
    // Command find flags.
    #[repr(transparent)]
    #[derive(Copy, Clone, Default, Eq, PartialEq)]
    pub struct CmdFindFlags: i32 {
        const CMD_FIND_PREFER_UNATTACHED = 0x1;
        const CMD_FIND_QUIET = 0x2;
        const CMD_FIND_WINDOW_INDEX = 0x4;
        const CMD_FIND_DEFAULT_MARKED = 0x8;
        const CMD_FIND_EXACT_SESSION = 0x10;
        const CMD_FIND_EXACT_WINDOW = 0x20;
        const CMD_FIND_CANFAIL = 0x40;
    }
}

static CMD_FIND_SESSION_TABLE: [[&str; 2]; 0] = [];

static CMD_FIND_WINDOW_TABLE: [[&str; 2]; 5] = [
    ["{start}", "^"],
    ["{last}", "!"],
    ["{end}", "$"],
    ["{next}", "+"],
    ["{previous}", "-"],
];

static CMD_FIND_PANE_TABLE: [[&str; 2]; 15] = [
    ["{last}", "!"],
    ["{next}", "+"],
    ["{previous}", "-"],
    ["{top}", "top"],
    ["{bottom}", "bottom"],
    ["{left}", "left"],
    ["{right}", "right"],
    ["{top-left}", "top-left"],
    ["{top-right}", "top-right"],
    ["{bottom-left}", "bottom-left"],
    ["{bottom-right}", "bottom-right"],
    ["{up-of}", "{up-of}"],
    ["{down-of}", "{down-of}"],
    ["{left-of}", "{left-of}"],
    ["{right-of}", "{right-of}"],
];

pub unsafe fn cmd_find_inside_pane(c: *mut Client) -> *mut WindowPane {
    unsafe {
        if c.is_null() {
            return null_mut();
        }

        // The pane whose terminal is the client's, or none: C's loop
        // ends with NULL when nothing matched.
        let mut wp: *mut WindowPane = (*(&raw mut ALL_WINDOW_PANES))
            .values()
            .copied()
            .find(|&wp| {
                (*wp).fd != -1
                    && (*c).ttyname.as_deref().is_some_and(|tn| {
                        std::ffi::CStr::from_ptr((*wp).tty.as_ptr().cast()).to_bytes() == tn.as_bytes()
                    })
            })
            .unwrap_or(null_mut());

        if wp.is_null()
            && let Some(value) = (*c).environ.value(b"TMUX_PANE")
        {
            wp = window_pane_find_by_id_str(std::str::from_utf8(value).unwrap_or(""));
        }
        if !wp.is_null() {
            log_debug!(
                "{}: got pane %{} ({})",
                function_name!(),
                (*wp).id,
                _s((*wp).tty.as_ptr())
            );
        }
        wp
    }
}

/// Whether client `c` was active after `than`, or `than` is null.
///
/// # Safety
/// `c` must be a valid client, `than` null or valid.
pub unsafe fn cmd_find_client_better(c: *const Client, than: *const Client) -> bool {
    // SAFETY: the caller passes valid clients.
    than.is_null() || unsafe { (*c).activity_time > (*than).activity_time }
}

pub unsafe fn cmd_find_best_client(mut s: *const Session) -> *mut Client {
    unsafe {
        if (*s).attached == 0 {
            s = null();
        }

        let mut c = null_mut();
        for c_loop in clients_iter() {
            if client_get_session(c_loop).is_null() {
                continue;
            }
            if !s.is_null() && !std::ptr::eq(client_get_session(c_loop), s) {
                continue;
            }
            if cmd_find_client_better(c_loop, c) {
                c = c_loop;
            }
        }

        c
    }
}

pub unsafe fn cmd_find_session_better(
    s: *const Session,
    than: *const Session,
    flags: CmdFindFlags,
) -> i32 {
    if than.is_null() {
        return 1;
    }

    unsafe {
        if flags.intersects(CmdFindFlags::CMD_FIND_PREFER_UNATTACHED) {
            let attached = (*than).attached != 0;
            if attached && (*s).attached == 0 {
                return 1;
            } else if !attached && (*s).attached != 0 {
                return 0;
            }
        }
        ((*s).activity_time > (*than).activity_time)
            as i32
    }
}

pub unsafe fn cmd_find_best_session(
    slist: *const *mut Session,
    ssize: u32,
    flags: CmdFindFlags,
) -> *mut Session {
    unsafe {
        log_debug!("{}: {} sessions to try", "cmd_find_best_session", ssize);

        let mut s = null_mut();
        if !slist.is_null() {
            for i in 0..ssize {
                if cmd_find_session_better(*slist.add(i as usize), s, flags) != 0 {
                    s = *slist.add(i as usize);
                }
            }
        } else {
            for s_loop in sessions_iter() {
                if cmd_find_session_better(s_loop, s, flags) != 0 {
                    s = s_loop;
                }
            }
        }

        s
    }
}

pub unsafe fn cmd_find_best_session_with_window(fs: &mut CmdFindState) -> i32 {
    unsafe {
        let fs_w = fs.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
        log_debug!("{}: window is @{}", function_name!(), (*fs_w).id);

        let slist: Vec<*mut Session> = sessions_iter().filter(|&s| session_has(s, &*fs_w)).collect();
        if slist.is_empty() {
            return -1;
        }
        let best = cmd_find_best_session(slist.as_ptr(), slist.len() as u32, fs.flags);
        if best.is_null() {
            fs.s = None;
            return -1;
        }
        fs.s = Some(SessionId((*best).id));
        cmd_find_best_winlink_with_window(fs)
    }
}

pub unsafe fn cmd_find_best_winlink_with_window(fs: &mut CmdFindState) -> i32 {
    unsafe {
        let fs_w = fs.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
        log_debug!("{}: window is @{}", function_name!(), (*fs_w).id);

        let target_w = fs.w;
        let curw = session_curw_id(fs.s).and_then(winlink_get);
        let wl = match curw {
            Some(cur) if Some(cur.window) == target_w => Some(cur),
            _ => session_windows(fs.s)
                .into_iter()
                .find(|wl| Some(wl.window) == target_w),
        };
        let Some(wl) = wl else {
            return -1;
        };
        fs.wl = Some(wl.id);
        fs.idx = winlink_of(fs.wl).idx;
    }
    0
}

/// The bytes of `piece`, a part of `lossy` (`raw` made text with
/// U+FFFD for what is not UTF-8) or a name from a table, for an error:
/// the part of `raw` it came from, or the table's name.
fn raw_piece(raw: &[u8], lossy: &str, piece: &str) -> ByteText {
    let whole = lossy.as_bytes().as_ptr_range();
    let at = piece.as_bytes().as_ptr();
    if !whole.contains(&at) && at != whole.end {
        return ByteText::from(piece);
    }
    let start = at as usize - whole.start as usize;
    let end = start + piece.len();
    // Walk the chunks of `raw`: a valid part is the same in both, each
    // run of bad bytes is one U+FFFD (three bytes) in `lossy`.
    let mut raw_at = 0;
    let mut lossy_at = 0;
    let (mut raw_start, mut raw_end) = (None, None);
    let mut map = |lossy_off: usize, raw_off: usize| {
        if lossy_off == start && raw_start.is_none() {
            raw_start = Some(raw_off);
        }
        if lossy_off == end && raw_end.is_none() {
            raw_end = Some(raw_off);
        }
    };
    for chunk in raw.utf8_chunks() {
        for i in 0..=chunk.valid().len() {
            map(lossy_at + i, raw_at + i);
        }
        raw_at += chunk.valid().len();
        lossy_at += chunk.valid().len();
        if !chunk.invalid().is_empty() {
            raw_at += chunk.invalid().len();
            lossy_at += '\u{fffd}'.len_utf8();
            map(lossy_at, raw_at);
        }
    }
    map(lossy_at, raw_at);
    match (raw_start, raw_end) {
        (Some(s), Some(e)) if s <= e => ByteText::from(&raw[s..e]),
        _ => ByteText::from(piece),
    }
}

pub fn cmd_find_map_table<'a>(table: &[[&'static str; 2]], s: &'a str) -> &'a str {
    for entry in table {
        if s == entry[0] {
            return entry[1];
        }
    }
    s
}

pub unsafe fn cmd_find_get_session(fs: &mut CmdFindState, session: &str) -> i32 {
    unsafe {
        log_debug!("{}: {}", function_name!(), session);

        if session.starts_with('$') {
            fs.s = { let __p = session_find_by_id_str(session); if __p.is_null() { None } else { Some(SessionId((*__p).id)) } };
            if fs.s.is_none() {
                return -1;
            }
            return 0;
        }

        fs.s = { let __p = session_find(session); if __p.is_null() { None } else { Some(SessionId((*__p).id)) } }; // TODO this is invalid casting away const
        if fs.s.is_some() {
            return 0;
        }

        let c = cmd_find_client(null_mut(), Some(session.as_bytes()), 1);
        if !c.is_null() && !client_get_session(c).is_null() {
            fs.s = { let __p = client_get_session(c); if __p.is_null() { None } else { Some(SessionId((*__p).id)) } };
            return 0;
        }

        if fs
            .flags
            .intersects(CmdFindFlags::CMD_FIND_EXACT_SESSION)
        {
            return -1;
        }

        let session_c = CString::new(session).unwrap();

        let mut s: *mut Session = null_mut();
        for s_loop in sessions_iter() {
            if libc::strncmp(
                session_c.as_ptr().cast(),
                CString::new((*s_loop).name.to_string())
                    .unwrap()
                    .as_ptr()
                    .cast(),
                session.len(),
            ) == 0
            {
                if !s.is_null() {
                    return -1;
                }
                s = s_loop;
            }
        }
        if !s.is_null() {
            fs.s = { let __p = s; if __p.is_null() { None } else { Some(SessionId((*__p).id)) } };
            return 0;
        }

        s = null_mut();
        for s_loop in sessions_iter() {
            if libc::fnmatch(
                session_c.as_ptr().cast(),
                CString::new((*s_loop).name.to_string())
                    .unwrap()
                    .as_ptr()
                    .cast(),
                0,
            ) == 0
            {
                if !s.is_null() {
                    return -1;
                }
                s = s_loop;
            }
        }
        if !s.is_null() {
            fs.s = { let __p = s; if __p.is_null() { None } else { Some(SessionId((*__p).id)) } };
            return 0;
        }
    }
    -1
}

pub unsafe fn cmd_find_get_window(
    fs: &mut CmdFindState,
    current: &CmdFindState,
    window: &str,
    only: bool,
) -> i32 {
    unsafe {
        log_debug!("{}: {}", function_name!(), window);

        if window.starts_with('@') {
            let __p = window_find_by_id_str(window);
            fs.w = if __p.is_null() { None } else { Some(WindowId((*__p).id)) };
            if fs.w.is_none() {
                return -1;
            }
            return cmd_find_best_session_with_window(fs);
        }

        fs.s = current.s;

        if cmd_find_get_window_with_session(fs, window) == 0 {
            return 0;
        }

        if !only && cmd_find_get_session(fs, window) == 0 {
            fs.wl = session_curw_id(fs.s);
            fs.w = Some(winlink_of(fs.wl).window);
            if !fs
                .flags
                .intersects(CmdFindFlags::CMD_FIND_WINDOW_INDEX)
            {
                fs.idx = winlink_of(fs.wl).idx;
            }
            return 0;
        }
    }
    -1
}

#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
pub unsafe fn cmd_find_get_window_with_session(fs: &mut CmdFindState, window: &str) -> i32 {
    unsafe {
        log_debug!("{}: {}", function_name!(), window);

        let exact = fs
            .flags
            .intersects(CmdFindFlags::CMD_FIND_EXACT_WINDOW);

        fs.wl = session_curw_id(fs.s);
        fs.w = Some(winlink_of(fs.wl).window);

        if window.starts_with('@') {
            let __p = window_find_by_id_str(window);
            fs.w = if __p.is_null() { None } else { Some(WindowId((*__p).id)) };
            let fs_w = fs.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
            if fs_w.is_null() || !session_has(fs.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()), &*fs_w) {
                return -1;
            }
            return cmd_find_best_winlink_with_window(fs);
        }

        if !exact && (window.starts_with('+') || window.starts_with('-')) {
            let n = if window.len() > 1 {
                strtonum_(&window[1..], 1, i32::MAX).unwrap_or_default()
            } else {
                1
            };
            let s = fs.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
            if fs
                .flags
                .intersects(CmdFindFlags::CMD_FIND_WINDOW_INDEX)
            {
                if window.starts_with('+') {
                    if i32::MAX - (*s).curw().unwrap().idx < n {
                        return -1;
                    }
                    fs.idx = (*s).curw().unwrap().idx + n;
                } else {
                    if n > (*s).curw().unwrap().idx {
                        return -1;
                    }
                    fs.idx = (*s).curw().unwrap().idx - n;
                }
                return 0;
            }
            if window.starts_with('+') {
                fs.wl = winlink_next_by_number((*s).curw_id().unwrap(), n).map(|wl| wl.id);
            } else {
                fs.wl = winlink_previous_by_number((*s).curw_id().unwrap(), n).map(|wl| wl.id);
            }
            if fs.wl.is_some() {
                fs.idx = winlink_of(fs.wl).idx;
                fs.w = Some(winlink_of(fs.wl).window);
                return 0;
            }
        }

        if !exact {
            match window {
                "!" => {
                    fs.wl = session_lastw(fs.s).first().map(|wl| wl.id);
                    if fs.wl.is_none() {
                        return -1;
                    }
                    fs.idx = winlink_of(fs.wl).idx;
                    fs.w = Some(winlink_of(fs.wl).window);
                    return 0;
                }
                "^" => {
                    fs.wl = session_windows(fs.s).first().map(|wl| wl.id);
                    if fs.wl.is_none() {
                        return -1;
                    }
                    fs.idx = winlink_of(fs.wl).idx;
                    fs.w = Some(winlink_of(fs.wl).window);
                    return 0;
                }
                "$" => {
                    fs.wl = session_windows(fs.s).last().map(|wl| wl.id);
                    if fs.wl.is_none() {
                        return -1;
                    }
                    fs.idx = winlink_of(fs.wl).idx;
                    fs.w = Some(winlink_of(fs.wl).window);
                    return 0;
                }
                _ => (),
            }
        }

        #[expect(clippy::allow_attributes)]
        #[allow(
            clippy::collapsible_if,
            reason = "collapsing doesn't work with if let; false positive"
        )]
        if !window.starts_with('+') && !window.starts_with('-') {
            if let Ok(idx) = strtonum_(window, 0, i32::MAX) {
                fs.wl = winlink_find_by_index(fs.s.unwrap(), idx).map(|wl| wl.id);
                if fs.wl.is_some() {
                    fs.idx = winlink_of(fs.wl).idx;
                    fs.w = Some(winlink_of(fs.wl).window);
                    return 0;
                }
                if fs
                    .flags
                    .intersects(CmdFindFlags::CMD_FIND_WINDOW_INDEX)
                {
                    fs.idx = idx;
                    return 0;
                }
            }
        }

        fs.wl = None;
        for wl in session_windows(fs.s) {
            let w_iter = winlink_window(wl);
            if !w_iter.is_null() && (*w_iter).name.as_deref() == Some(window) {
                if fs.wl.is_some() {
                    return -1;
                }
                fs.wl = Some(wl.id);
            }
        }

        if fs.wl.is_some() {
            fs.idx = winlink_of(fs.wl).idx;
            fs.w = Some(winlink_of(fs.wl).window);
            return 0;
        }

        if exact {
            return -1;
        }
        let window_c = CString::new(window).unwrap();

        fs.wl = None;
        for wl in session_windows(fs.s) {
            let w_iter = winlink_window(wl);
            if !w_iter.is_null() && (*w_iter).name.as_deref().is_some_and(|n| n.starts_with(window)) {
                if fs.wl.is_some() {
                    return -1;
                }
                fs.wl = Some(wl.id);
            }
        }

        if fs.wl.is_some() {
            fs.idx = winlink_of(fs.wl).idx;
            fs.w = Some(winlink_of(fs.wl).window);
            return 0;
        }

        fs.wl = None;
        for wl in session_windows(fs.s) {
            let w_iter = winlink_window(wl);
            let n_c = (*w_iter).name.as_deref().and_then(|n| CString::new(n).ok());
            if !w_iter.is_null() && n_c.as_ref().is_some_and(|c| libc::fnmatch(window_c.as_ptr().cast(), c.as_ptr().cast(), 0) == 0) {
                if fs.wl.is_some() {
                    return -1;
                }
                fs.wl = Some(wl.id);
            }
        }

        if fs.wl.is_some() {
            fs.idx = winlink_of(fs.wl).idx;
            fs.w = Some(winlink_of(fs.wl).window);
            return 0;
        }
    }
    -1
}

pub unsafe fn cmd_find_get_pane(
    fs: &mut CmdFindState,
    current: &CmdFindState,
    pane: &str,
    only: bool,
) -> i32 {
    unsafe {
        log_debug!("{}: {}", function_name!(), pane);

        if pane.starts_with('%') {
            { let __p = window_pane_find_by_id_str(pane); fs.wp = if __p.is_null() { None } else { Some(PaneId((*__p).id)) }; }
            if fs.wp.is_none() {
                return -1;
            }
            fs.w = (*fs.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).window;
            return cmd_find_best_session_with_window(fs);
        }

        fs.s = current.s;
        fs.wl = current.wl;
        fs.idx = current.idx;
        fs.w = current.w;

        if cmd_find_get_pane_with_window(fs, pane) == 0 {
            return 0;
        }

        if !only && cmd_find_get_window(fs, current, pane, false) == 0 {
            let fs_w = fs.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
            { let __p = window_active_pane(fs_w); fs.wp = if __p.is_null() { None } else { Some(PaneId((*__p).id)) }; }
            return 0;
        }
    }
    -1
}

pub unsafe fn cmd_find_get_pane_with_session(fs: &mut CmdFindState, pane: &str) -> i32 {
    unsafe {
        log_debug!("{}: {}", function_name!(), pane);

        if pane.starts_with('%') {
            { let __p = window_pane_find_by_id_str(pane); fs.wp = if __p.is_null() { None } else { Some(PaneId((*__p).id)) }; }
            if fs.wp.is_none() {
                return -1;
            }
            fs.w = (*fs.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).window;
            return cmd_find_best_winlink_with_window(fs);
        }

        fs.wl = session_curw_id(fs.s);
        fs.idx = winlink_of(fs.wl).idx;
        fs.w = Some(winlink_of(fs.wl).window);

        cmd_find_get_pane_with_window(fs, pane)
    }
}

pub unsafe fn cmd_find_get_pane_with_window(fs: &mut CmdFindState, pane: &str) -> i32 {
    unsafe {
        log_debug!("{}: {}", function_name!(), pane);
        let fs_w = fs.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());

        if pane.starts_with('%') {
            { let __p = window_pane_find_by_id_str(pane); fs.wp = if __p.is_null() { None } else { Some(PaneId((*__p).id)) }; }
            if fs.wp.is_none() {
                return -1;
            }
            let wp_w_opt = (*fs.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).window;
            if wp_w_opt != fs.w {
                return -1;
            }
            return 0;
        }

        match pane {
            "!" => {
                fs.wp = (*fs_w).state.panes.last_active();
                if fs.wp.is_none() {
                    return -1;
                }
                return 0;
            }
            "{up-of}" => {
                fs.wp = window_pane_find(window_active_pane(fs_w), Direction::Up);
                if fs.wp.is_none() {
                    return -1;
                }
                return 0;
            }
            "{down-of}" => {
                fs.wp = window_pane_find(window_active_pane(fs_w), Direction::Down);
                if fs.wp.is_none() {
                    return -1;
                }
                return 0;
            }
            "{left-of}" => {
                fs.wp = window_pane_find(window_active_pane(fs_w), Direction::Left);
                if fs.wp.is_none() {
                    return -1;
                }
                return 0;
            }
            "{right-of}" => {
                fs.wp = window_pane_find(window_active_pane(fs_w), Direction::Right);
                if fs.wp.is_none() {
                    return -1;
                }
                return 0;
            }
            _ => (),
        }

        if pane.starts_with('+') || pane.starts_with('-') {
            let n = if pane.len() > 1 {
                strtonum_(&pane[1..], 1, i32::MAX).unwrap_or_default() as u32
            } else {
                1
            };
            let wp = window_active_pane(fs_w);
            if pane.starts_with('+') {
                { let __p = window_pane_next_by_number(fs_w, wp, n); fs.wp = if __p.is_null() { None } else { Some(PaneId((*__p).id)) }; }
            } else {
                { let __p = window_pane_previous_by_number(fs_w, wp, n); fs.wp = if __p.is_null() { None } else { Some(PaneId((*__p).id)) }; }
            }
            if fs.wp.is_some() {
                return 0;
            }
        }

        if let Ok(idx) = strtonum_(pane, 0, i32::MAX) {
            { let __p = window_pane_at_index(&*fs_w, idx as u32); fs.wp = if __p.is_null() { None } else { Some(PaneId((*__p).id)) }; }
            if fs.wp.is_some() {
                return 0;
            }
        }

        { let __p = window_find_string(&*fs_w, pane); fs.wp = if __p.is_null() { None } else { Some(PaneId((*__p).id)) }; }
        if fs.wp.is_some() {
            return 0;
        }
    }
    -1
}

/// The active pane of window `w`, if it has one that is still there.
///
/// # Safety
/// `w` must be none or a window of the registry.
unsafe fn active_pane_of(w: Option<WindowId>) -> Option<PaneId> {
    unsafe { pane_id_from_ptr(window_active_pane(w.and_then(|id| window_from_id(id)).unwrap_or(null_mut()))) }
}

/// The id of session `s`, or none if it is null.
///
/// # Safety
/// `s` must be null or valid.
unsafe fn session_id_of(s: *const Session) -> Option<SessionId> {
    unsafe { if s.is_null() { None } else { Some(SessionId((*s).id)) } }
}

impl CmdFindState {
    /// A state with nothing found and `flags`, as C's `cmd_find_clear_state`
    /// left it: unlike [`CmdFindState::EMPTY`], the index is -1.
    pub const fn cleared(flags: CmdFindFlags) -> Self {
        Self { flags, idx: -1, ..Self::EMPTY }
    }

    /// The current window of session `s` and its active pane.
    ///
    /// # Safety
    /// `s` must be a valid session with a current window.
    pub unsafe fn from_session(s: *mut Session, flags: CmdFindFlags) -> Self {
        unsafe {
            let mut fs = Self::cleared(flags);

            fs.s = session_id_of(s);
            fs.wl = session_curw_id(fs.s);
            fs.w = Some(winlink_of(fs.wl).window);
            fs.wp = active_pane_of(fs.w);

            cmd_find_log_state("cmd_find_from_session", &fs);
            fs
        }
    }

    /// Winlink `wl` and its window's active pane.
    ///
    /// # Safety
    /// The winlink's window must be valid.
    pub unsafe fn from_winlink(wl: impl WinlinkRef, flags: CmdFindFlags) -> Self {
        unsafe {
            let wl = wl.winlink();
            let mut fs = Self::cleared(flags);

            fs.s = Some(wl.session);
            fs.wl = Some(wl.id);
            fs.w = Some(wl.window);
            fs.wp = active_pane_of(fs.w);

            cmd_find_log_state("cmd_find_from_winlink", &fs);
            fs
        }
    }

    /// Window `w` in session `s`, or none if the session does not have
    /// it.
    ///
    /// # Safety
    /// `s` and `w` must be null or valid.
    pub unsafe fn from_session_window(s: *mut Session, w: *mut Window, flags: CmdFindFlags) -> Option<Self> {
        unsafe {
            let mut fs = Self::cleared(flags);

            fs.s = session_id_of(s);
            fs.w = if w.is_null() { None } else { Some(WindowId((*w).id)) };
            if cmd_find_best_winlink_with_window(&mut fs) != 0 {
                return None;
            }
            fs.wp = active_pane_of(fs.w);

            cmd_find_log_state("cmd_find_from_session_window", &fs);
            Some(fs)
        }
    }

    /// Window `w` in the best session that has it, or none if no
    /// session has it.
    ///
    /// # Safety
    /// `w` must be a valid window.
    pub unsafe fn from_window(w: *mut Window, flags: CmdFindFlags) -> Option<Self> {
        unsafe {
            let mut fs = Self::cleared(flags);

            fs.w = if w.is_null() { None } else { Some(WindowId((*w).id)) };
            if cmd_find_best_session_with_window(&mut fs) != 0 {
                return None;
            }
            if cmd_find_best_winlink_with_window(&mut fs) != 0 {
                return None;
            }
            fs.wp = active_pane_of(fs.w);

            cmd_find_log_state("cmd_find_from_window", &fs);
            Some(fs)
        }
    }

    /// Winlink `wl` and pane `wp`.
    ///
    /// # Safety
    /// `wp` must be null or valid.
    pub unsafe fn from_winlink_pane(wl: impl WinlinkRef, wp: *mut WindowPane, flags: CmdFindFlags) -> Self {
        unsafe {
            let wl = wl.winlink();
            let mut fs = Self::cleared(flags);

            fs.s = Some(wl.session);
            fs.wl = Some(wl.id);
            fs.idx = wl.idx;
            fs.w = Some(wl.window);
            fs.wp = pane_id_from_ptr(wp);

            cmd_find_log_state("cmd_find_from_winlink_pane", &fs);
            fs
        }
    }

    /// Pane `wp` in the best session that has its window, or none if no
    /// session has it.
    ///
    /// # Safety
    /// `wp` must be a valid pane.
    pub unsafe fn from_pane(wp: *mut WindowPane, flags: CmdFindFlags) -> Option<Self> {
        unsafe {
            let mut fs = Self::from_window(window_pane_window(wp), flags)?;
            fs.wp = pane_id_from_ptr(wp);

            cmd_find_log_state("cmd_find_from_pane", &fs);
            Some(fs)
        }
    }

    /// The best session, its current window and active pane, or none
    /// if there is no session.
    pub fn from_nothing(flags: CmdFindFlags) -> Option<Self> {
        // SAFETY: the best session is null or a session of the registry,
        // and its windows and panes are in the registry too.
        unsafe {
            let mut fs = Self::cleared(flags);

            let s = cmd_find_best_session(null_mut(), 0, flags);
            if s.is_null() {
                return None;
            }
            fs.s = Some(SessionId((*s).id));
            // A session is without a current window only while a winlink is
            // replaced: move-window -k over the current window fires
            // window-closed then. 3.8 takes the removed winlink, which is
            // about to be freed. Take the session's first window instead, so
            // that window hooks are still found.
            fs.wl = session_curw_id(fs.s);
            if fs.wl.is_none() {
                fs.wl = Some((*s).windows().first()?.id);
            }
            fs.idx = winlink_of(fs.wl).idx;
            fs.w = Some(winlink_of(fs.wl).window);
            fs.wp = active_pane_of(fs.w);

            cmd_find_log_state("cmd_find_from_nothing", &fs);
            Some(fs)
        }
    }

    /// The pane mouse event `m` is over, or none if it is not valid or
    /// over no pane.
    pub fn from_mouse(m: Option<&MouseEvent>, flags: CmdFindFlags) -> Option<Self> {
        // SAFETY: cmd_mouse_pane gives a pane and session of the registry.
        unsafe {
            let mut fs = Self::cleared(flags);

            let m = m.filter(|m| m.valid)?;

            let mp = cmd_mouse_pane(m)?;
            fs.wl = Some(mp.wl.id);
            fs.wp = Some(PaneId((*mp.wp.as_ptr()).id));
            fs.s = Some((*mp.s.as_ptr()).sid());
            fs.w = Some(winlink_of(fs.wl).window);

            cmd_find_log_state("cmd_find_from_mouse", &fs);
            Some(fs)
        }
    }

    /// Where client `c` is: its session's current window and the pane
    /// it uses, or the pane it runs in, or else as
    /// [`CmdFindState::from_nothing`].
    ///
    /// # Safety
    /// `c` must be null or a valid client.
    pub unsafe fn from_client(c: *mut Client, flags: CmdFindFlags) -> Option<Self> {
        unsafe {
            if c.is_null() {
                return Self::from_nothing(flags);
            }

            let s = client_get_session(c);
            if !s.is_null() {
                let wp = server_client_get_pane(c);
                if wp.is_null() {
                    return Some(Self::from_session(s, flags));
                }
                let mut fs = Self::cleared(flags);
                fs.wp = Some(PaneId((*wp).id));
                fs.s = Some(SessionId((*s).id));
                fs.wl = session_curw_id(fs.s);
                fs.w = Some(winlink_of(fs.wl).window);

                cmd_find_log_state("cmd_find_from_client", &fs);
                return Some(fs);
            }

            let wp = cmd_find_inside_pane(c);
            if !wp.is_null() {
                let mut fs = Self::cleared(flags);
                fs.w = (*wp).window;
                if cmd_find_best_session_with_window(&mut fs) == 0 {
                    fs.wl = session_curw_id(fs.s);
                    fs.w = Some(winlink_of(fs.wl).window);
                    fs.wp = active_pane_of(fs.w);

                    cmd_find_log_state("cmd_find_from_client", &fs);
                    return Some(fs);
                }
            }

            // unknown_pane
            Self::from_nothing(flags)
        }
    }
}

pub fn cmd_find_empty_state(fs: &CmdFindState) -> bool {
    fs.s.is_none() && fs.wl.is_none() && fs.w.is_none() && fs.wp.is_none()
}

pub unsafe fn cmd_find_valid_state(fs: &CmdFindState) -> bool {
    unsafe {
        if fs.s.is_none() || fs.wl.is_none() || fs.w.is_none() || fs.wp.is_none() {
            return false;
        }

        if !session_alive(fs.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut())) {
            return false;
        }

        let target_w = fs.w;
        let fs_w = target_w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
        if !session_windows(fs.s)
            .iter()
            .any(|wl| Some(wl.window) == target_w && Some(wl.id) == fs.wl)
        {
            return false;
        }

        if target_w != Some(winlink_of(fs.wl).window) {
            return false;
        }

        window_has_pane(&*fs_w, fs.wp)
    }
}

/// Copies what `src` found into `dst`, keeping the flags of `dst`.
pub fn cmd_find_copy_state(dst: &mut CmdFindState, src: &CmdFindState) {
    dst.s = src.s;
    dst.wl = src.wl;
    dst.idx = src.idx;
    dst.w = src.w;
    dst.wp = src.wp;
}

pub unsafe fn cmd_find_log_state(prefix: &str, fs: &CmdFindState) {
    unsafe {
        if fs.s.is_some() {
            let s = fs.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
            log_debug!("{}: s=${} {}", prefix, (*s).id, (*s).name);
        } else {
            log_debug!("{}: s=none", prefix);
        }
        if let Some(wl) = fs.wl.and_then(winlink_get) {
            log_debug!("{}: wl={}", prefix, wl.idx);
        } else if let Some(wl) = fs.wl {
            log_debug!("{}: wl={} (gone)", prefix, wl.0);
        } else {
            log_debug!("{}: wl=none", prefix);
        }
        if fs.wp.is_some() {
            log_debug!("{}: wp=%%{}", prefix, (*pane_ptr_from_id(fs.wp)).id);
        } else {
            log_debug!("{}: wp=none", prefix);
        }
        if fs.idx != -1 {
            log_debug!("{}: idx={}", prefix, fs.idx);
        } else {
            log_debug!("{}: idx=none", prefix);
        }
    }
}

/// Looks up `target` for `item` as a target of `type_`: the state
/// found, or none on error. With `CMD_FIND_CANFAIL` an error gives what
/// was found so far instead.
#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
pub unsafe fn cmd_find_target(
    item: *mut CmdqItem,
    target: Option<&[u8]>,
    type_: CmdFindType,
    mut flags: CmdFindFlags,
) -> Option<CmdFindState> {
    macro_rules! found {
        ($fs:ident) => {
            cmd_find_log_state("cmd_find_target", &$fs);
            return Some($fs);
        };
    }

    macro_rules! return_error {
        ($fs:ident, $flags:expr) => {
            log_debug!("cmd_find_target: error");

            if $flags.intersects(CmdFindFlags::CMD_FIND_CANFAIL) {
                return Some($fs);
            } else {
                return None;
            }
        };
    }

    macro_rules! no_pane {
        ($item:expr, $pane:expr, $fs:ident, $flags:expr) => {
            if !$flags.intersects(CmdFindFlags::CMD_FIND_QUIET) {
                cmdq_error!($item, "can't find pane: {}", $pane);
            }
            return_error!($fs, $flags);
        };
    }

    macro_rules! no_session {
        ($item:expr, $session:expr, $fs:ident, $flags:expr) => {
            if !$flags.intersects(CmdFindFlags::CMD_FIND_QUIET) {
                cmdq_error!($item, "can't find session: {}", $session);
            }
            return_error!($fs, $flags);
        };
    }

    macro_rules! no_window {
        ($item:expr, $window:expr, $fs:ident, $flags:expr) => {
            if !$flags.intersects(CmdFindFlags::CMD_FIND_QUIET) {
                cmdq_error!($item, "can't find window: {}", $window);
            }
            return_error!($fs, $flags);
        };
    }

    macro_rules! current {
        ($fs:ident, $current:expr, $flags:expr) => {
            cmd_find_copy_state(&mut $fs, &$current);
            if $flags.intersects(CmdFindFlags::CMD_FIND_WINDOW_INDEX) {
                $fs.idx = -1;
            }
            found!($fs)
        };
    }

    unsafe {
        let sizeof_tmp = 256;
        let mut tmp: [u8; 256] = [0; 256];

        let mut window_only = false;
        let mut pane_only = false;

        if flags.intersects(CmdFindFlags::CMD_FIND_CANFAIL) {
            flags |= CmdFindFlags::CMD_FIND_QUIET;
        }

        let s = match type_ {
            CmdFindType::Pane => "pane",
            CmdFindType::Window => "window",
            CmdFindType::Session => "session",
        };

        tmp[0] = b'\0';
        if flags.intersects(CmdFindFlags::CMD_FIND_PREFER_UNATTACHED) {
            strlcat(tmp.as_mut_ptr(), c!("PREFER_UNATTACHED,"), sizeof_tmp);
        }
        if flags.intersects(CmdFindFlags::CMD_FIND_QUIET) {
            strlcat(tmp.as_mut_ptr(), c!("QUIET,"), sizeof_tmp);
        }
        if flags.intersects(CmdFindFlags::CMD_FIND_WINDOW_INDEX) {
            strlcat(tmp.as_mut_ptr(), c!("WINDOW_INDEX,"), sizeof_tmp);
        }
        if flags.intersects(CmdFindFlags::CMD_FIND_DEFAULT_MARKED) {
            strlcat(tmp.as_mut_ptr(), c!("DEFAULT_MARKED,"), sizeof_tmp);
        }
        if flags.intersects(CmdFindFlags::CMD_FIND_EXACT_SESSION) {
            strlcat(tmp.as_mut_ptr(), c!("EXACT_SESSION,"), sizeof_tmp);
        }
        if flags.intersects(CmdFindFlags::CMD_FIND_EXACT_WINDOW) {
            strlcat(tmp.as_mut_ptr(), c!("EXACT_WINDOW,"), sizeof_tmp);
        }
        if flags.intersects(CmdFindFlags::CMD_FIND_CANFAIL) {
            strlcat(tmp.as_mut_ptr(), c!("CANFAIL,"), sizeof_tmp);
        }
        if tmp[0] != b'\0' {
            tmp[strlen(tmp.as_mut_ptr()) - 1] = b'\0';
        } else {
            strlcat(tmp.as_mut_ptr(), c!("NONE"), sizeof_tmp);
        }
        log_debug!(
            "{}: target {}, type {}, item {:p}, flags {}",
            function_name!(),
            target.map_or(std::borrow::Cow::Borrowed("none"), String::from_utf8_lossy),
            s,
            item,
            _s(tmp.as_ptr()),
        );

        let mut fs = CmdFindState::cleared(flags);

        // The state a target is relative to: a copy, as nothing changes
        // it while the target is looked up.
        let current: CmdFindState;
        if server_check_marked() && flags.intersects(CmdFindFlags::CMD_FIND_DEFAULT_MARKED) {
            current = *(&raw const MARKED_PANE);
            log_debug!("{}: current is marked pane", function_name!());
        } else if cmd_find_valid_state(&*cmdq_get_current(item)) {
            current = *cmdq_get_current(item);
            log_debug!("{}: current is from queue", function_name!());
        } else if let Some(from_client) = CmdFindState::from_client(cmdq_get_client(item), flags) {
            current = from_client;
            log_debug!("{}: current is from client", function_name!());
        } else {
            if !flags.intersects(CmdFindFlags::CMD_FIND_QUIET) {
                cmdq_error!(item, "no current target");
            }
            return_error!(fs, flags);
        }
        if !cmd_find_valid_state(&current) {
            fatalx("invalid current find state");
        }

        // An empty or NULL target is the current. The target is looked
        // up as text; an error shows the bytes it was given.
        let Some(raw_target) = target else {
            current!(fs, current, flags);
        };
        let lossy = String::from_utf8_lossy(raw_target);
        let target: &str = &lossy;
        if target.is_empty() {
            current!(fs, current, flags);
        }

        // The client's current window and its active pane (3.8): a plain
        // @, {active} or {current}. 3.8 leaves the session unset, and a
        // command that uses it then crashes the server (select-window
        // -t@ from a binding). tmux-rs sets the client's session.
        if matches!(target.as_bytes(), b"@" | b"{active}" | b"{current}") {
            let c = cmdq_get_client(item);
            let s = if c.is_null() { None } else { (*c).session.and_then(|id| session_from_id(id)) };
            let Some(s) = s else {
                cmdq_error!(item, "no current client");
                return_error!(fs, flags);
            };
            fs.s = Some(SessionId((*s).id));
            fs.wl = (*s).curw_id();
            fs.w = Some(winlink_of(fs.wl).window);
            let w = winlink_window(fs.wl);
            fs.wp = (*w).state.active;
            found!(fs);
        }

        // Mouse target is a plain = or {mouse}.
        if target == "=" || target == "{mouse}" {
            let event = cmdq_get_event(item);
            let m = &event.m;
            match type_ {
                CmdFindType::Pane => {
                    if let Some(mp) = cmd_mouse_pane(m) {
                        fs.s = Some((*mp.s.as_ptr()).sid());
                        fs.wl = Some(mp.wl.id);
                        fs.wp = Some(PaneId((*mp.wp.as_ptr()).id));
                        fs.w = Some(winlink_of(fs.wl).window);
                    } else {
                        // FALLTHROUGH; copied from below
                        fs.wp = None;
                        let found = cmd_mouse_window(m);
                        if let Some((s, _)) = found {
                            fs.s = Some((*s.as_ptr()).sid());
                        }
                        fs.wl = found.and_then(|(_, wl)| wl).map(|wl| wl.id);
                        if fs.wl.is_none() && fs.s.is_some() {
                            fs.wl = session_curw_id(fs.s);
                        }
                        if fs.wl.is_some() {
                            fs.w = Some(winlink_of(fs.wl).window);
                            let fs_w = fs.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
                            { let __p = window_active_pane(fs_w); fs.wp = if __p.is_null() { None } else { Some(PaneId((*__p).id)) }; }
                        }
                    }
                }
                CmdFindType::Window | CmdFindType::Session => {
                    let found = cmd_mouse_window(m);
                    if let Some((s, _)) = found {
                        fs.s = Some((*s.as_ptr()).sid());
                    }
                    fs.wl = found.and_then(|(_, wl)| wl).map(|wl| wl.id);
                    if fs.wl.is_none() && fs.s.is_some() {
                        fs.wl = session_curw_id(fs.s);
                    }
                    if fs.wl.is_some() {
                        fs.w = Some(winlink_of(fs.wl).window);
                        let fs_w = fs.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
                        { let __p = window_active_pane(fs_w); fs.wp = if __p.is_null() { None } else { Some(PaneId((*__p).id)) }; }
                    }
                }
            }
            if fs.wp.is_none() {
                if !flags.intersects(CmdFindFlags::CMD_FIND_QUIET) {
                    cmdq_error!(item, "no mouse target");
                }
                return_error!(fs, flags);
            }
            found!(fs);
        }

        if target == "~" || target == "{marked}" {
            if !server_check_marked() {
                if !flags.intersects(CmdFindFlags::CMD_FIND_QUIET) {
                    cmdq_error!(item, "no marked target");
                }
                return_error!(fs, flags);
            }
            cmd_find_copy_state(&mut fs, &*(&raw const MARKED_PANE));
            found!(fs);
        }

        let copy = target; // No need to make copy due to rust slice
        let colon = copy.find(':');
        let period = if let Some(colon) = colon {
            copy[colon + 1..].find('.').map(|i| colon + 1 + i)
        } else {
            copy.find('.')
        };

        let mut session: Option<&str> = None;
        let mut window: Option<&str> = None;
        let mut pane: Option<&str> = None;
        match (colon, period) {
            (Some(colon), Some(period)) => {
                session = Some(&copy[..colon]);
                window = Some(&copy[colon + 1..period]);
                window_only = true;
                pane = Some(&copy[period + 1..]);
                pane_only = true;
            }
            (Some(colon), None) => {
                session = Some(&copy[..colon]);
                window = Some(&copy[colon + 1..]);
                window_only = true;
            }
            (None, Some(period)) => {
                window = Some(&copy[..period]);
                pane = Some(&copy[period + 1..]);
                pane_only = true;
            }
            (None, None) => match copy.chars().next() {
                Some('$') => session = Some(copy),
                Some('@') => window = Some(copy),
                Some('%') => pane = Some(copy),
                _ => match type_ {
                    CmdFindType::Session => session = Some(copy),
                    CmdFindType::Window => window = Some(copy),
                    CmdFindType::Pane => pane = Some(copy),
                },
            },
        }

        if session.is_some_and(|s| s.starts_with('=')) {
            session = session.map(|s| &s[1..]);
            fs.flags |= CmdFindFlags::CMD_FIND_EXACT_SESSION;
        }
        if window.is_some_and(|w| w.starts_with('=')) {
            window = window.map(|w| &w[1..]);
            fs.flags |= CmdFindFlags::CMD_FIND_EXACT_WINDOW;
        }

        if session.is_some_and(str::is_empty) {
            session = None;
        }
        if window.is_some_and(str::is_empty) {
            window = None;
        }
        if pane.is_some_and(str::is_empty) {
            pane = None;
        }

        if session.is_some() {
            session = Some(cmd_find_map_table(
                &CMD_FIND_SESSION_TABLE,
                session.unwrap(),
            ));
        }
        if window.is_some() {
            window = Some(cmd_find_map_table(&CMD_FIND_WINDOW_TABLE, window.unwrap()));
        }
        if pane.is_some() {
            pane = Some(cmd_find_map_table(&CMD_FIND_PANE_TABLE, pane.unwrap()));
        }

        if session.is_some() || window.is_some() || pane.is_some() {
            log_debug!(
                "{}: target {} is {}{}{}{}{}{}",
                function_name!(),
                target,
                if session.is_none() { "" } else { "session " },
                session.unwrap_or_default(),
                if window.is_none() { "" } else { "window " },
                window.unwrap_or_default(),
                if pane.is_none() { "" } else { "pane " },
                pane.unwrap_or_default(),
            );
        }

        if pane.is_some() && flags.intersects(CmdFindFlags::CMD_FIND_WINDOW_INDEX) {
            if !flags.intersects(CmdFindFlags::CMD_FIND_QUIET) {
                cmdq_error!(item, "can't specify pane here");
            }
            return_error!(fs, flags);
        }

        if let Some(session) = session {
            if cmd_find_get_session(&mut fs, session) != 0 {
                no_session!(item, raw_piece(raw_target, target, session), fs, flags);
            }

            match (window, pane) {
                (None, None) => {
                    fs.wl = session_curw_id(fs.s);
                    fs.idx = -1;
                    fs.w = Some(winlink_of(fs.wl).window);
                    let fs_w = fs.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
                    { let __p = window_active_pane(fs_w); fs.wp = if __p.is_null() { None } else { Some(PaneId((*__p).id)) }; }
                    found!(fs);
                }
                (Some(window), None) => {
                    if cmd_find_get_window_with_session(&mut fs, window) != 0 {
                        no_window!(item, raw_piece(raw_target, target, window), fs, flags);
                    }
                    if fs.wl.is_some() {
                        let w_pane = Some(winlink_of(fs.wl).window).and_then(|id| window_from_id(id)).unwrap_or(null_mut());
                        if !w_pane.is_null() { let __p = window_active_pane(w_pane); fs.wp = if __p.is_null() { None } else { Some(PaneId((*__p).id)) }; }
                    }
                    found!(fs);
                }
                (None, Some(pane)) => {
                    if cmd_find_get_pane_with_session(&mut fs, pane) != 0 {
                        no_pane!(item, raw_piece(raw_target, target, pane), fs, flags);
                    }
                    found!(fs);
                }
                (Some(window), Some(pane)) => {
                    if cmd_find_get_window_with_session(&mut fs, window) != 0 {
                        no_window!(item, raw_piece(raw_target, target, window), fs, flags);
                    }
                    if cmd_find_get_pane_with_window(&mut fs, pane) != 0 {
                        no_pane!(item, raw_piece(raw_target, target, pane), fs, flags);
                    }
                    found!(fs);
                }
            }
        }

        match (window, pane) {
            (Some(window), Some(pane)) => {
                if cmd_find_get_window(&mut fs, &current, window, window_only) != 0 {
                    no_window!(item, raw_piece(raw_target, target, window), fs, flags);
                }
                if cmd_find_get_pane_with_window(&mut fs, pane) != 0 {
                    no_pane!(item, raw_piece(raw_target, target, pane), fs, flags);
                }
                found!(fs);
            }
            (Some(window), None) => {
                if cmd_find_get_window(&mut fs, &current, window, window_only) != 0 {
                    no_window!(item, raw_piece(raw_target, target, window), fs, flags);
                }
                if fs.wl.is_some() {
                    let w_p = winlink_window(winlink_of(fs.wl));
                    if !w_p.is_null() { let __p = window_active_pane(w_p); fs.wp = if __p.is_null() { None } else { Some(PaneId((*__p).id)) }; }
                }
                found!(fs);
            }
            (None, Some(pane)) => {
                if cmd_find_get_pane(&mut fs, &current, pane, pane_only) != 0 {
                    no_pane!(item, raw_piece(raw_target, target, pane), fs, flags);
                }
                found!(fs);
            }
            (None, None) => {
                current!(fs, current, flags);
            }
        }
    }
}

pub unsafe fn cmd_find_current_client(item: *mut CmdqItem, quiet: i32) -> *mut Client {
    unsafe {
        let mut c: *mut Client = null_mut();
        let wp;

        if !item.is_null() {
            c = cmdq_get_client(item);
        }
        if !c.is_null() && !client_get_session(c).is_null() {
            return c;
        }

        let mut found: *mut Client = null_mut();
        if !c.is_null()
            && ({
                wp = cmd_find_inside_pane(c);
                !wp.is_null()
            })
        {
            let mut fs = CmdFindState::cleared(CmdFindFlags::CMD_FIND_QUIET);
            fs.w = (*wp).window;
            if cmd_find_best_session_with_window(&mut fs) == 0 {
                found = cmd_find_best_client(fs.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()));
            }
        } else {
            let s = cmd_find_best_session(null_mut(), 0, CmdFindFlags::CMD_FIND_QUIET);
            if !s.is_null() {
                found = cmd_find_best_client(s);
            }
        }
        if found.is_null() && !item.is_null() && quiet == 0 {
            cmdq_error!(item, "no current client");
        }
        log_debug!("{}: no target, return {:p}", function_name!(), found);
        found
    }
}

pub unsafe fn cmd_find_client(
    item: *mut CmdqItem,
    target: Option<&[u8]>,
    quiet: i32,
) -> *mut Client {
    unsafe {
        // struct client *c;
        // char *copy;
        // size_t size;

        // A NULL argument means the current client.
        let Some(target) = target else {
            return cmd_find_current_client(item, quiet);
        };

        // Trim a single trailing colon if any.
        let copy = target.strip_suffix(b":").unwrap_or(target);

        // Check name and path of each client. Use Iterator::find so the
        // result is None when no client matches. A Rust for-loop would
        // leave the iteration variable pointing at the last visited client
        // (TAILQ_FOREACH leaves NULL at the end but a for loop does not).
        let c = clients_iter()
            .find(|&c| {
                if client_get_session(c).is_null() {
                    return false;
                }
                if (*c).name.as_bytes() == copy {
                    return true;
                }
                let Some(tn) = (*c).ttyname.as_deref() else {
                    return false;
                };
                if tn.is_empty() {
                    return false;
                }
                if tn.as_bytes() == copy {
                    return true;
                }
                // Try matching against the tty path with the leading
                // "/dev/" stripped.
                if let Some(stripped) = tn.strip_prefix("/dev/")
                    && stripped.as_bytes() == copy
                {
                    return true;
                }
                false
            })
            .unwrap_or(null_mut());

        if c.is_null() && quiet == 0 {
            cmdq_error!(item, "can't find client: {}", ByteText::from(copy));
        }

        log_debug!(
            "{}: target {}, return {:p}",
            function_name!(),
            String::from_utf8_lossy(target),
            c
        );
        c
    }
}
