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
use crate::libc::sscanf;
use crate::*;
use crate::options_::*;

pub unsafe fn resize_window(w: *mut window, mut sx: u32, mut sy: u32, xpixel: i32, ypixel: i32) {
    unsafe {
        let (old_sx, old_sy) = ((*w).state.sx, (*w).state.sy);

        // Check size limits.
        sx = sx.clamp(WINDOW_MINIMUM, WINDOW_MAXIMUM);
        sy = sy.clamp(WINDOW_MINIMUM, WINDOW_MAXIMUM);

        // If the window is zoomed, unzoom.
        let zoomed = (*w).state.zoomed;
        if zoomed {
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
        if zoomed {
            window_zoom(window_active_pane(w));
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

pub unsafe fn ignore_client_size(c: *mut client) -> i32 {
    unsafe {
        if client_get_session(c).is_null() {
            return 1;
        }
        if (*c).flags.intersects(CLIENT_NOSIZEFLAGS) {
            return 1;
        }
        if (*c).flags.intersects(client_flag::IGNORESIZE) {
            // Ignore flagged clients if there are any attached clients
            // that aren't flagged.
            for loop_ in clients_iter() {
                if client_get_session(loop_).is_null() {
                    continue;
                }
                if (*loop_).flags.intersects(CLIENT_NOSIZEFLAGS) {
                    continue;
                }
                if !(*loop_).flags.intersects(client_flag::IGNORESIZE) {
                    return 1;
                }
            }
        }
        if (*c).flags.intersects(client_flag::CONTROL)
            && !(*c).flags.intersects(client_flag::SIZECHANGED)
            && !(*c).flags.intersects(client_flag::WINDOWSIZECHANGED)
        {
            return 1;
        }
        0
    }
}

pub unsafe fn clients_with_window(w: &window) -> u32 {
    let mut n = 0u32;
    unsafe {
        for loop_ in clients_iter() {
            if ignore_client_size(loop_) != 0 || !session_has(client_get_session(loop_), w) {
                continue;
            }
            n += 1;
            if n > 1 {
                break;
            }
        }
    }
    n
}

pub unsafe fn clients_calculate_size(
    type_: window_size_option,
    current: bool,
    c: *mut client,
    s: *mut session,
    w: *mut window,
    skip_client: unsafe fn(
        *mut client,
        window_size_option,
        bool,
        *mut session,
        *mut window,
    ) -> bool,
    sx: *mut u32,
    sy: *mut u32,
    xpixel: *mut u32,
    ypixel: *mut u32,
) -> bool {
    let mut cx;
    let mut cy;
    let mut cw;
    let mut n = 0;
    let __func__ = "clients_calculate_size";

    unsafe {
        'skip: {
            // Start comparing with 0 for largest and UINT_MAX for smallest or
            // latest.
            if type_ == window_size_option::WINDOW_SIZE_LARGEST {
                *sx = 0;
                *sy = 0;
            } else if !w.is_null() && type_ == window_size_option::WINDOW_SIZE_MANUAL {
                *sx = (*w).state.manual_sx;
                *sy = (*w).state.manual_sy;
                log_debug!("{}: manual size {}x{}", __func__, *sx, *sy);
            } else {
                *sx = u32::MAX;
                *sy = u32::MAX;
            }
            *xpixel = 0;
            *ypixel = 0;

            // For latest, count the number of clients with this window. We only
            // care if there is more than one.
            if type_ == window_size_option::WINDOW_SIZE_LATEST && !w.is_null() {
                n = clients_with_window(&*w);
            }

            // Skip setting the size if manual
            if type_ == window_size_option::WINDOW_SIZE_MANUAL {
                break 'skip;
            }

            // loop_ over the clients and work out the size.
            for loop_ in clients_iter() {
                if loop_ != c && ignore_client_size(loop_) != 0 {
                    log_debug!("{}: ignoring {} (1)", __func__, (*loop_).name);
                    continue;
                }
                if loop_ != c && skip_client(loop_, type_, current, s, w) {
                    log_debug!("{}: skipping {} (1)", __func__, (*loop_).name);
                    continue;
                }

                // If there are multiple clients attached, only accept the
                // latest client; otherwise let the only client be chosen as
                // for smallest.
                if type_ == window_size_option::WINDOW_SIZE_LATEST
                    && n > 1
                    && Some((*loop_).id) != (*w).latest
                {
                    log_debug!("{}: {} is not latest", __func__, (*loop_).name);
                    continue;
                }

                // If the client has a per-window size, use this instead if it is
                // smaller.
                if !w.is_null() {
                    cw = server_client_get_client_window(loop_, (*w).id);
                } else {
                    cw = null_mut();
                }

                // Work out this client's size.
                if !cw.is_null() && (*cw).sx != 0 && (*cw).sy != 0 {
                    cx = (*cw).sx;
                    cy = (*cw).sy;
                } else {
                    cx = (*loop_).tty.state.sx;
                    cy = (*loop_).tty.state.sy - status_line_size(loop_);
                }

                // If it is larger or smaller than the best so far, update the
                // new size.
                if type_ == window_size_option::WINDOW_SIZE_LARGEST {
                    if cx > *sx {
                        *sx = cx;
                    }
                    if cy > *sy {
                        *sy = cy;
                    }
                } else {
                    if cx < *sx {
                        *sx = cx;
                    }
                    if cy < *sy {
                        *sy = cy;
                    }
                }
                if (*loop_).tty.xpixel > *xpixel && (*loop_).tty.ypixel > *ypixel {
                    *xpixel = (*loop_).tty.xpixel;
                    *ypixel = (*loop_).tty.ypixel;
                }
                log_debug!(
                    "{}: after {} ({}x{}), size is {}x{}",
                    __func__,
                    (*loop_).name,
                    cx,
                    cy,
                    *sx,
                    *sy,
                );
            }
            if *sx != u32::MAX && *sy != u32::MAX {
                log_debug!("{}: calculated size {}x{}", __func__, *sx, *sy);
            } else {
                log_debug!("{}: no calculated size", __func__);
            }
        }
        // skip:
        // Do not allow any size to be larger than the per-client window size
        // if one exists.
        if !w.is_null() {
            for loop_ in clients_iter() {
                if loop_ != c && ignore_client_size(loop_) != 0 {
                    continue;
                }
                if loop_ != c && skip_client(loop_, type_, current, s, w) {
                    continue;
                }

                // Look up per-window size if any.
                if !(*loop_).flags.intersects(client_flag::WINDOWSIZECHANGED) {
                    continue;
                }
                cw = server_client_get_client_window(loop_, (*w).id);
                if cw.is_null() {
                    continue;
                }

                // Clamp the size.
                log_debug!(
                    "{}: {} size for @{} is {}x{}",
                    __func__,
                    (*loop_).name,
                    (*w).id,
                    (*cw).sx,
                    (*cw).sy,
                );
                if (*cw).sx != 0 && *sx > (*cw).sx {
                    *sx = (*cw).sx;
                }
                if (*cw).sy != 0 && *sy > (*cw).sy {
                    *sy = (*cw).sy;
                }
            }
        }
        if *sx != u32::MAX && *sy != u32::MAX {
            log_debug!("{}: calculated size {}x{}", __func__, *sx, *sy);
        } else {
            log_debug!("{}: no calculated size", __func__);
        }

        // Return whether a suitable size was found.
        if type_ == window_size_option::WINDOW_SIZE_MANUAL {
            log_debug!("{}: type_ is manual", __func__);
            // Without a window (a new one) there is no manual size, so the
            // caller falls back to default-size.
            return !w.is_null();
        }
        if type_ == window_size_option::WINDOW_SIZE_LARGEST {
            log_debug!("{}: type_ is largest", __func__);
            return *sx != 0 && *sy != 0;
        }
        if type_ == window_size_option::WINDOW_SIZE_LATEST {
            log_debug!("{}: type_ is latest", __func__);
        } else {
            log_debug!("{}: type_ is smallest", __func__);
        }
        *sx != u32::MAX && *sy != u32::MAX
    }
}

/// Whether `loop_` does not count for a new window's size: only clients
/// whose session has the window, or that are in the given session when
/// there is no window yet, count. For window-size latest too (3.8), so
/// a client attached elsewhere does not size a new session.
pub unsafe fn default_window_size_skip_client(
    loop_: *mut client,
    _type: window_size_option,
    _current: bool,
    s: *mut session,
    w: *mut window,
) -> bool {
    unsafe {
        if !w.is_null() && !session_has(client_get_session(loop_), &*w) {
            return true;
        }
        if w.is_null() && client_get_session(loop_) != s {
            return true;
        }
    }
    false
}

#[expect(clippy::too_many_arguments)]
pub unsafe fn default_window_size(
    mut c: *mut client,
    s: *mut session,
    w: *mut window,
    sx: *mut u32,
    sy: *mut u32,
    xpixel: *mut u32,
    ypixel: *mut u32,
    type_: Option<window_size_option>,
) {
    let __func__ = "default_window_size";
    unsafe {
        'done: {
            // const char *value;

            // Get type_ if not provided.
            let type_ = type_.unwrap_or_else(|| {
                window_size_option::try_from(
                    options_get_number_(GLOBAL_W_OPTIONS, "window-size") as i32
                )
                .unwrap()
            });

            // Latest clients can use the given client if suitable. If there is no
            // client and no window, use the default size as for manual type_.
            if type_ == window_size_option::WINDOW_SIZE_LATEST
                && !c.is_null()
                && ignore_client_size(c) == 0
            {
                *sx = (*c).tty.state.sx;
                *sy = (*c).tty.state.sy - status_line_size(c);
                *xpixel = (*c).tty.xpixel;
                *ypixel = (*c).tty.ypixel;
                log_debug!("{}: using {}x{} from {}", __func__, *sx, *sy, (*c).name);
                break 'done;
            }

            // Ignore the given client if it is a control client - the creating
            // client should only affect the size if it is not a control client.
            if !c.is_null() && ((*c).flags.intersects(client_flag::CONTROL)) {
                c = null_mut();
            }

            // Look for a client to base the size on. If none exists (or the type_
            // is manual), use the default-size option.
            if !clients_calculate_size(
                type_,
                false,
                c,
                s,
                w,
                default_window_size_skip_client,
                sx,
                sy,
                xpixel,
                ypixel,
            ) {
                let value = options_get_string_((*s).options, "default-size");
                if sscanf(value.cast(), c"%ux%u".as_ptr(), sx, sy) != 2 {
                    *sx = 80;
                    *sy = 24;
                }
                log_debug!("{}: using {}x{} from default-size", __func__, *sx, *sy);
            }
        }
        // done:
        // Make sure the limits are enforced.
        *sx = (*sx).clamp(WINDOW_MINIMUM, WINDOW_MAXIMUM);
        *sy = (*sy).clamp(WINDOW_MINIMUM, WINDOW_MAXIMUM);
        log_debug!("{}: resulting size is {}x{}", __func__, *sx, *sy);
    }
}

pub unsafe fn recalculate_size_skip_client(
    loop_: *mut client,
    _type_: window_size_option,
    current: bool,
    _s: *mut session,
    w: *mut window,
) -> bool {
    unsafe {
        // If the current flag is set, then skip any client where this window
        // is not the current window - this is used for aggressive-resize.
        // Otherwise skip any session that doesn't contain the window.
        if (*client_get_session(loop_)).curw().is_none() {
            return true;
        }
        if current {
            return winlink_window((*client_get_session(loop_)).curw_id()) != w;
        }

        !session_has(client_get_session(loop_), &*w)
    }
}

pub unsafe fn recalculate_size(w: *mut window, now: i32) {
    let __func__ = "recalculate_size";

    unsafe {
        let mut sx = 0;
        let mut sy = 0;
        let mut xpixel = 0;
        let mut ypixel = 0;
        // u_int sx, sy, xpixel = 0, ypixel = 0;
        // int type, current, changed;

        // Do not attempt to resize windows which have no pane, they must be on
        // the way to destruction.
        if (*w).state.active.is_none() {
            return;
        }
        log_debug!("{}: @{} is {}x{}", __func__, (*w).id, (*w).state.sx, (*w).state.sy);

        // type_ is manual, smallest, largest, latest. Current is the
        // aggressive-resize option (do not resize based on clients where the
        // window is not the current window).
        let type_ =
            window_size_option::try_from(options_get_number_((*w).options, "window-size") as i32)
                .unwrap();
        let current = options_get_number_((*w).options, "aggressive-resize") != 0;

        // Look for a suitable client and get the new size.
        let mut changed = clients_calculate_size(
            type_,
            current,
            null_mut(),
            null_mut(),
            w,
            recalculate_size_skip_client,
            &raw mut sx,
            &raw mut sy,
            &raw mut xpixel,
            &raw mut ypixel,
        );

        // Make sure the size has actually changed. If the window has already
        // got a resize scheduled, then use the new size; otherwise the old.
        if (*w).state.resize_pending {
            if now == 0 && changed && (*w).state.new_sx == sx && (*w).state.new_sy == sy {
                changed = false;
            }
        } else if now == 0 && changed && (*w).state.sx == sx && (*w).state.sy == sy {
            changed = false;
        }

        // If the size hasn't changed, update the window offset but not the
        // size.
        if !changed {
            log_debug!("{}: @{} no size change", __func__, (*w).id);
            tty_update_window_offset(w);
            return;
        }

        // If the now flag is set or if the window is sized manually, change
        // the size immediately. Otherwise set the flag and it will be done
        // later.
        log_debug!("{}: @{} new size {}x{}", __func__, (*w).id, sx, sy);
        if now != 0 || type_ == window_size_option::WINDOW_SIZE_MANUAL {
            resize_window(w, sx, sy, xpixel as i32, ypixel as i32);
        } else {
            (*w).state.new_sx = sx;
            (*w).state.new_sy = sy;
            (*w).state.new_xpixel = xpixel;
            (*w).state.new_ypixel = ypixel;

            (*w).state.resize_pending = true;
            tty_update_window_offset(w);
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
            if ignore_client_size(c) != 0 {
                continue;
            }
            if (*c).tty.state.sy <= (*s).statuslines || ((*c).flags.intersects(client_flag::CONTROL)) {
                (*c).flags |= client_flag::STATUSOFF;
            } else {
                (*c).flags &= !client_flag::STATUSOFF;
            }
        }

        // Walk each window and adjust the size.
        for w in windows_iter() {
            recalculate_size(w, now);
        }
    }
}
