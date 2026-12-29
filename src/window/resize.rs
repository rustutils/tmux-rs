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
//! clients for `src/window/size.rs`, which decides the sizes.

use std::ptr::null_mut;

use crate::events::events_fire_window;
use crate::ffi::function_name;
use crate::layout::layout_resize;
use crate::options::{options_get_number, options_get_string};
use crate::server::client::{CLIENT_UNATTACHEDFLAGS, Client, ClientFlag, ClientId, client_session};
use crate::server::state::{live_client_ids, live_session_ids, with_client, with_client_mut, with_session, with_session_mut};
use crate::server::fns::server_redraw_window;
use crate::session::{Session, session_curw_id, session_has, session_options, session_ptr_id};
use crate::status::{status_line_size, status_update_cache};
use crate::tmux::{GLOBAL_S_OPTIONS, GLOBAL_W_OPTIONS};
use crate::tty::tty_update_window_offset;
use crate::window::size::{
    Size, SizeClient, WindowSizeOption, calculate_size, default_size, ignores_size,
};
use crate::window::state::SizeChange;
use crate::window::{
    WINDOW_MAXIMUM, WINDOW_MINIMUM, Window, window_pane_ptr, window_resize, window_unzoom,
    window_zoom, windows_iter, winlink_window,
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
        sx = sx.max(lsx);
        sy = sy.max(lsy);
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
    given: Option<ClientId>,
    w: *mut Window,
    skip: impl Fn(&Client) -> bool,
) -> Vec<SizeClient> {
    live_client_ids()
        .into_iter()
        .filter_map(|id| {
            // SAFETY: the caller passes null or a valid window, and a
            // client's session is valid.
            with_client(id, |c| unsafe {
                let s = client_session(c);
                let cw = if w.is_null() { None } else { c.windows.get(&(*w).id) };
                SizeClient {
                    attached: s.is_some(),
                    flags: c.flags,
                    given: Some(id) == given,
                    skipped: s.is_some() && skip(c),
                    has_window: s.is_some() && !w.is_null() && session_has(s, &*w),
                    latest: !w.is_null() && Some(id) == (*w).latest,
                    // C's unsigned sum: a terminal no taller than its
                    // status lines wraps, and such a client is never
                    // the smallest.
                    size: (c.tty_size().sx, c.tty_size().sy.wrapping_sub(status_line_size(c))),
                    window_size: cw.map(|cw| (cw.sx, cw.sy)),
                    pixels: (c.tty_size().xpixel, c.tty_size().ypixel),
                }
            })
        })
        .collect()
}

/// Whether client `c` does not count for sizes (`window_size::ignores_size`).
pub unsafe fn ignore_client_size(c: ClientId) -> bool {
    unsafe {
        let all = size_clients(None, null_mut(), |_| false);
        let me = live_client_ids().into_iter().position(|id| id == c);
        me.is_some_and(|i| ignores_size(&all[i], &all))
    }
}

/// The size for a new window in session `s`, or for window `w` (resize-window
/// -A and -a), from client `c` and the others (`window_size::default_size`).
/// `type_` is window-size when not given.
pub unsafe fn default_window_size(
    c: Option<&Client>,
    s: *mut Session,
    w: *mut Window,
    type_: Option<WindowSizeOption>,
) -> Size {
    unsafe {
        let type_ = type_.unwrap_or_else(|| {
            WindowSizeOption::try_from(options_get_number(GLOBAL_W_OPTIONS, "window-size") as i32)
                .unwrap()
        });
        // Only clients whose session has the window count, or that are
        // in the session when there is no window yet. For window-size
        // latest too (3.8), so a client attached elsewhere does not size
        // a new session.
        let clients = size_clients(c.map(|c| c.id), w, |loop_| {
            if w.is_null() {
                client_session(loop_) != session_ptr_id(s)
            } else {
                !session_has(client_session(loop_), &*w)
            }
        });
        let manual = (!w.is_null()).then(|| ((*w).state.manual_sx, (*w).state.manual_sy));
        let default = options_get_string(session_options(session_ptr_id(s)).unwrap_or(GLOBAL_S_OPTIONS), "default-size").to_bytes();
        let size = default_size(type_, manual, &clients, default);
        log_debug!("{}: resulting size is {}x{}", "default_window_size", size.sx, size.sy);
        size
    }
}

/// Whether `loop_` does not count for window `w`: its session has no
/// current window, or, with aggressive-resize (`current`), `w` is not
/// its current window, or else its session does not have `w`.
unsafe fn recalculate_size_skip_client(loop_: &Client, current: bool, w: *mut Window) -> bool {
    unsafe {
        let s = client_session(loop_);
        if session_curw_id(s).is_none() {
            return true;
        }
        if current {
            return winlink_window(session_curw_id(s)) != w;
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
            WindowSizeOption::try_from(options_get_number((*w).options, "window-size") as i32)
                .unwrap();
        let current = options_get_number((*w).options, "aggressive-resize") != 0;

        let clients = size_clients(None, w, |c| recalculate_size_skip_client(c, current, w));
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
        // Clear attached count and update saved status line information for
        // each session.
        for s in live_session_ids() {
            with_session_mut(s, |s| s.attached = 0);
            status_update_cache(s);
        }

        // Increment attached count and check the status line size for each
        // client.
        for id in live_client_ids() {
            with_client(id, |c| {
                if let Some(s) = client_session(c)
                    && !c.flags.intersects(CLIENT_UNATTACHEDFLAGS)
                {
                    with_session_mut(s, |s| s.attached += 1);
                }
            });
            // Whether a client's size counts looks at the other clients.
            if ignore_client_size(id) {
                continue;
            }
            with_client_mut(id, |c| {
                let statuslines = client_session(c).and_then(|s| with_session(s, |s| s.statuslines)).unwrap_or(0);
                if c.tty_size().sy <= statuslines || c.flags.intersects(ClientFlag::CONTROL) {
                    c.flags |= ClientFlag::STATUSOFF;
                } else {
                    c.flags &= !ClientFlag::STATUSOFF;
                }
            });
        }

        // Walk each window and adjust the size.
        for w in windows_iter() {
            recalculate_size(w, now);
        }
    }
}
