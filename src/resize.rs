// Copyright (c) 2007 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! Window sizes: `resize_window`, and the adapter that describes the
//! clients for `src/window_size.rs`, which decides the sizes.

use std::ffi::CStr;
use std::ptr::null_mut;

use crate::function_name;
use crate::events::events_fire_window;
use crate::layout::layout_resize;
use crate::options::{options_get_number_, options_get_string_};
use crate::server::clients_iter;
use crate::server_client::{client_get_session, server_client_get_client_window};
use crate::server_fn::server_redraw_window;
use crate::session::{session_has, sessions_iter};
use crate::status::{status_line_size, status_update_cache};
use crate::tmux::GLOBAL_W_OPTIONS;
use crate::tty::tty_update_window_offset;
use crate::window::{
    window_pane_ptr, window_resize, window_unzoom, window_zoom, windows_iter, winlink_window,
};
use crate::window_size::{Size, SizeClient, calculate_size, default_size, ignores_size};
use crate::window_state::SizeChange;
use crate::{
    CLIENT_UNATTACHEDFLAGS, Client, ClientFlag, Session, WINDOW_MAXIMUM, WINDOW_MINIMUM, Window,
    WindowSizeOption,
};

pub unsafe fn resize_window(w: *mut Window, mut sx: u32, mut sy: u32, xpixel: i32, ypixel: i32) {
    unsafe {
        let (old_sx, old_sy) = ((*w).state.sx, (*w).state.sy);

        // Check size limits.
        sx = sx.clamp(WINDOW_MINIMUM, WINDOW_MAXIMUM);
        sy = sy.clamp(WINDOW_MINIMUM, WINDOW_MAXIMUM);

        // If the window is zoomed, unzoom. The zoomed pane, not a pane
        // floating over the zoom that is active, is zoomed again.
        let zoomed = (*w).state.zoomed_pane();
        if zoomed.is_some() {
            window_unzoom(w, 1);
        }

        // Resize the layout first.
        layout_resize(w, sx, sy);

        // Resize the window, it can be no smaller than the layout.
        let (lsx, lsy) = {
            let root = (*w).state.layout.root().and_then(|id| (*w).state.layout.cell(id)).expect("a layout with a root");
            (root.sx, root.sy)
        };
        if sx < lsx {
            sx = lsx;
        }
        if sy < lsy {
            sy = lsy;
        }
        window_resize(w, sx, sy, xpixel, ypixel);
        log_debug!(
            "{}: @{} resized to {}x{}; layout {}x{}",
            "resize_window",
            (*w).id,
            sx,
            sy,
            lsx,
            lsy,
        );

        // Restore the window zoom state.
        if let Some(zwp) = zoomed
            && (*w).state.panes.contains(zwp)
        {
            window_zoom(window_pane_ptr(Some(zwp)));
        }

        tty_update_window_offset(w);
        server_redraw_window(w);
        events_fire_window("window-layout-changed", w);
        let mut payload = crate::events::payload_for_window(w);
        payload.set_uint("width", (*w).state.sx);
        payload.set_uint("height", (*w).state.sy);
        payload.set_uint("old_width", old_sx);
        payload.set_uint("old_height", old_sy);
        crate::events::events_fire("window-resized", payload, null_mut());
        (*w).state.resize_pending = false;
    }
}

/// Describes every client for sizing window `w` (null for a window
/// that does not exist yet), in the order of the client list. `given`
/// is the client asked for, `skip` says which others do not count. It
/// is asked only for clients with a session, as C asks it only for
/// clients it does not ignore.
unsafe fn size_clients(
    given: *mut Client,
    w: *mut Window,
    skip: impl Fn(*mut Client) -> bool,
) -> Vec<SizeClient> {
    unsafe {
        clients_iter()
            .map(|c| {
                let s = client_get_session(c);
                let cw = if w.is_null() {
                    null_mut()
                } else {
                    server_client_get_client_window(c, (*w).id)
                };
                SizeClient {
                    attached: !s.is_null(),
                    flags: (*c).flags,
                    given: c == given,
                    skipped: !s.is_null() && skip(c),
                    has_window: !s.is_null() && !w.is_null() && session_has(s, &*w),
                    latest: !w.is_null() && Some((*c).id) == (*w).latest,
                    // C's unsigned sum: a terminal no taller than its
                    // status lines wraps, and such a client is never
                    // the smallest.
                    size: ((*c).tty_size().sx, (*c).tty_size().sy.wrapping_sub(status_line_size(c))),
                    window_size: (!cw.is_null()).then(|| ((*cw).sx, (*cw).sy)),
                    pixels: ((*c).tty_size().xpixel, (*c).tty_size().ypixel),
                }
            })
            .collect()
    }
}

/// Whether client `c` does not count for sizes (`window_size::ignores_size`).
pub unsafe fn ignore_client_size(c: *mut Client) -> bool {
    unsafe {
        let all = size_clients(null_mut(), null_mut(), |_| false);
        let me = clients_iter().position(|loop_| loop_ == c);
        me.is_some_and(|i| ignores_size(&all[i], &all))
    }
}

/// The size for a new window in session `s`, or for window `w` (resize-window
/// -A and -a), from client `c` and the others (`window_size::default_size`).
/// `type_` is window-size when not given.
pub unsafe fn default_window_size(
    c: *mut Client,
    s: *mut Session,
    w: *mut Window,
    type_: Option<WindowSizeOption>,
) -> Size {
    unsafe {
        let type_ = type_.unwrap_or_else(|| {
            WindowSizeOption::try_from(options_get_number_(GLOBAL_W_OPTIONS, "window-size") as i32)
                .unwrap()
        });
        // Only clients whose session has the window count, or that are
        // in the session when there is no window yet. For window-size
        // latest too (3.8), so a client attached elsewhere does not size
        // a new session.
        let clients = size_clients(c, w, |loop_| {
            if w.is_null() {
                client_get_session(loop_) != s
            } else {
                !session_has(client_get_session(loop_), &*w)
            }
        });
        let manual = (!w.is_null()).then(|| ((*w).state.manual_sx, (*w).state.manual_sy));
        let default = CStr::from_ptr(options_get_string_((*s).options, "default-size").cast()).to_bytes();
        let size = default_size(type_, manual, &clients, default);
        log_debug!("{}: resulting size is {}x{}", "default_window_size", size.sx, size.sy);
        size
    }
}

/// Whether `loop_` does not count for window `w`: its session has no
/// current window, or, with aggressive-resize (`current`), `w` is not
/// its current window, or else its session does not have `w`.
unsafe fn recalculate_size_skip_client(loop_: *mut Client, current: bool, w: *mut Window) -> bool {
    unsafe {
        let s = client_get_session(loop_);
        if (*s).curw().is_none() {
            return true;
        }
        if current {
            return winlink_window((*s).curw_id()) != w;
        }
        !session_has(s, &*w)
    }
}

/// Works out the size of `w` from its clients and resizes it now
/// (`now`, or window-size manual) or later (`WindowState::size_change`).
pub unsafe fn recalculate_size(w: *mut Window, now: i32) {
    unsafe {
        // Do not attempt to resize windows which have no pane, they must be on
        // the way to destruction.
        if (*w).state.active.is_none() {
            return;
        }
        log_debug!("{}: @{} is {}x{}", function_name!(), (*w).id, (*w).state.sx, (*w).state.sy);

        // Current is aggressive-resize: only clients whose current window
        // this is count.
        let type_ =
            WindowSizeOption::try_from(options_get_number_((*w).options, "window-size") as i32)
                .unwrap();
        let current = options_get_number_((*w).options, "aggressive-resize") != 0;

        let clients = size_clients(null_mut(), w, |c| recalculate_size_skip_client(c, current, w));
        let found = calculate_size(type_, Some(((*w).state.manual_sx, (*w).state.manual_sy)), &clients);
        let manual = type_ == WindowSizeOption::Manual;
        match (*w).state.size_change(found, now != 0, manual) {
            SizeChange::Same => {
                log_debug!("{}: @{} no size change", function_name!(), (*w).id);
                tty_update_window_offset(w);
            }
            SizeChange::Now(size) => {
                log_debug!("{}: @{} new size {}x{}", function_name!(), (*w).id, size.sx, size.sy);
                resize_window(w, size.sx, size.sy, size.xpixel as i32, size.ypixel as i32);
            }
            SizeChange::Later => {
                log_debug!("{}: @{} new size {}x{} later", function_name!(), (*w).id, (*w).state.new_sx, (*w).state.new_sy);
                tty_update_window_offset(w);
            }
        }
    }
}

pub unsafe fn recalculate_sizes() {
    unsafe {
        recalculate_sizes_now(0);
    }
}

pub unsafe fn recalculate_sizes_now(now: i32) {
    unsafe {
        // struct session *s;
        // struct client *c;
        // struct window *w;

        // Clear attached count and update saved status line information for
        // each session.
        for s in sessions_iter() {
            (*s).attached = 0;
            status_update_cache(s);
        }

        // Increment attached count and check the status line size for each
        // client.
        for c in clients_iter() {
            let s = client_get_session(c);
            if !s.is_null() && !((*c).flags.intersects(CLIENT_UNATTACHEDFLAGS)) {
                (*s).attached += 1;
            }
            if ignore_client_size(c) {
                continue;
            }
            if (*c).tty_size().sy <= (*s).statuslines || ((*c).flags.intersects(ClientFlag::CONTROL)) {
                (*c).flags |= ClientFlag::STATUSOFF;
            } else {
                (*c).flags &= !ClientFlag::STATUSOFF;
            }
        }

        // Walk each window and adjust the size.
        for w in windows_iter() {
            recalculate_size(w, now);
        }
    }
}
