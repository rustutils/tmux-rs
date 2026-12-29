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
use std::ptr::null_mut;

use tmux_grid::GRID_DEFAULT_CELL;
use tmux_protocol::MsgType;

use crate::compat::imsg::{IMSG_HEADER_SIZE, MAX_IMSGSIZE};
use crate::events::events_fire_winlink;
use crate::format::draw::format_draw;
use crate::format::format_single;
use crate::libc::{WEXITSTATUS, WIFEXITED, WIFSIGNALED, WTERMSIG, close};
use crate::links::{WINLINK_ALERTFLAGS, Winlink, WinlinkId};
use crate::options::{options_get_number, options_get_string};
use crate::proc::proc_send;
use crate::screen::ModeFlag;
use crate::screen::write::ScreenPen;
use crate::server::client::{CLIENT_ALLREDRAWFLAGS, Client, ClientFlag, client_session, clients_moved, server_client_set_session};
use crate::server::state::{live_client_ids, live_session_ids, with_client_mut, with_pane, with_pane_mut, with_session};
use crate::session::{SessionId, session_attach, session_curw_id, session_destroy, session_detach, session_group_contains, session_group_count, session_group_sessions, session_has, session_next_session, session_options, session_previous_session, session_renumber_windows, session_select};
use crate::sort::{SortCriteria, SortOrder};
use crate::timestamp::Timestamp;
use crate::tty::term::{TtyCodeCode, tty_term_string};
use crate::tty::{tty_raw, tty_stop_tty};
use crate::window::resize::recalculate_sizes;
use crate::window::{PaneId, WindowId, WindowPaneFlags, pane_has_flags, pane_options, pane_screen, pane_set_flags, pane_window_id, window_add_ref, window_pane_ids, window_pop_zoom, window_push_zoom, window_remove_pane, window_remove_ref, window_unzoom, winlink_find_by_index, winlink_find_by_window, winlink_get, winlink_of, winlink_remove, winlink_remove_flags, winlink_window_id};
use crate::tmux::GLOBAL_S_OPTIONS;

pub fn server_redraw_client(c: &mut Client) {
    c.flags |= CLIENT_ALLREDRAWFLAGS;
}

pub fn server_status_client(c: &mut Client) {
    c.flags |= ClientFlag::REDRAWSTATUS;
}

/// Runs `f` on every client that is not lost and whose session is `s`.
/// No client may be borrowed by the caller.
fn clients_of_session(s: SessionId, mut f: impl FnMut(&mut Client)) {
    for id in live_client_ids() {
        with_client_mut(id, |c| {
            if c.session == Some(s) {
                f(c);
            }
        });
    }
}

/// Runs `f` on every client that is not lost and shows window `w` (it
/// is the current window of the client's session). The window is only
/// compared, so it need not be valid. No client may be borrowed by the
/// caller.
fn clients_showing(w: WindowId, mut f: impl FnMut(&mut Client)) {
    for id in live_client_ids() {
        with_client_mut(id, |c| {
            // A session can be without a current window (upstream 77ce0a83).
            if let Some(curw) = session_curw_id(client_session(c))
                && winlink_get(curw).is_some_and(|wl| wl.window == w)
            {
                f(c);
            }
        });
    }
}

/// Redraws every client whose session is `s`.
pub fn server_redraw_session(s: SessionId) {
    clients_of_session(s, server_redraw_client);
}

/// Redraws every client whose session is `s` or in its group.
pub fn server_redraw_session_group(s: SessionId) {
    match session_group_contains(Some(s)) {
        None => server_redraw_session(s),
        Some(name) => {
            for s in session_group_sessions(&name) {
                server_redraw_session(s);
            }
        }
    }
}

/// Redraws the status line of every client whose session is `s`.
pub fn server_status_session(s: SessionId) {
    clients_of_session(s, server_status_client);
}

/// Redraws the status line of every client whose session is `s` or in
/// its group.
pub fn server_status_session_group(s: SessionId) {
    match session_group_contains(Some(s)) {
        None => server_status_session(s),
        Some(name) => {
            for s in session_group_sessions(&name) {
                server_status_session(s);
            }
        }
    }
}

/// Asks every client that shows window `w` to draw its menu again
/// (`server_redraw_window_menu`).
pub fn server_redraw_window_menu(w: WindowId) {
    clients_showing(w, |c| c.flags |= ClientFlag::REDRAWMENU);
}

/// Redraws every client that shows window `w`.
pub fn server_redraw_window(w: WindowId) {
    clients_showing(w, server_redraw_client);
}

/// Redraws the pane borders of every client that shows window `w`.
pub fn server_redraw_window_borders(w: WindowId) {
    clients_showing(w, |c| c.flags |= ClientFlag::REDRAWBORDERS);
}

pub fn server_status_window(w: WindowId) {
    // This is slightly different. We want to redraw the status line of any
    // clients containing this window rather than anywhere it is the
    // current window.

    for s in live_session_ids() {
        if session_has(Some(s), w) {
            server_status_session(s);
        }
    }
}

pub unsafe fn server_lock() {
    for id in live_client_ids() {
        // SAFETY: a client's session is valid or unset.
        with_client_mut(id, |c| unsafe {
            if client_session(c).is_some() {
                server_lock_client(c);
            }
        });
    }
}

pub unsafe fn server_lock_session(s: SessionId) {
    // SAFETY: a client whose session is `s` has a session.
    clients_of_session(s, |c| unsafe { server_lock_client(c) });
}

pub unsafe fn server_lock_client(c: &mut Client) {
    unsafe {
        if c.flags.intersects(ClientFlag::CONTROL) {
            return;
        }

        if c.flags.intersects(ClientFlag::SUSPENDED) {
            return;
        }

        let cmd = options_get_string(session_options(client_session(c)).unwrap_or(GLOBAL_S_OPTIONS), "lock-command");
        let cmd = cmd.to_bytes_with_nul();
        if cmd.len() == 1 || cmd.len() > MAX_IMSGSIZE - IMSG_HEADER_SIZE {
            return;
        }

        c.with_tty(|tty| {
            tty_stop_tty(tty);
            for code in [TtyCodeCode::Smcup, TtyCodeCode::Clear, TtyCodeCode::E3] {
                tty_raw(tty, tty_term_string(tty.term(), code));
            }
        });

        c.flags |= ClientFlag::SUSPENDED;
        proc_send(
            c.peer,
            MsgType::Lock,
            -1,
            cmd.as_ptr().cast(),
            cmd.len(),
        );
    }
}

pub unsafe fn server_kill_pane(wp: PaneId) {
    unsafe {
        let w = pane_window_id(wp);

        if window_pane_ids(w).len() == 1 {
            server_kill_window(w, 1);
            recalculate_sizes();
        } else {
            // A pane floating over the zoom goes and leaves it zoomed.
            let over = pane_has_flags(wp, WindowPaneFlags::PANE_FLOATOVERZOOM);
            window_push_zoom(w, false, over);
            window_remove_pane(w, wp);
            window_pop_zoom(w);
            server_redraw_window(w);
        }
    }
}

/// Removes window `w` from every session that has it, destroying sessions
/// left without windows. Holds a reference to the window meanwhile, as 3.8
/// does, so detaching its last winlink does not free it while the loop
/// still looks for more.
pub unsafe fn server_kill_window(w: WindowId, renumber: i32) {
    unsafe {
        window_add_ref(w, "server_kill_window");
        for s in live_session_ids() {
            if !session_has(Some(s), w) {
                continue;
            }

            server_unzoom_window(w);
            while let Some(wl) = winlink_find_by_window(s, w) {
                if session_detach(s, wl.id) != 0 {
                    server_destroy_session_group(s);
                    break;
                }
                server_redraw_session_group(s);
            }

            if renumber != 0 {
                server_renumber_session(s);
            }
        }

        recalculate_sizes();
        window_remove_ref(w, "server_kill_window");
    }
}

pub unsafe fn server_renumber_session(s: SessionId) {
    unsafe {
        let Some(options) = with_session(s, |s| s.options) else { return };
        if options_get_number(options, "renumber-windows") != 0 {
            match session_group_contains(Some(s)) {
                Some(name) => {
                    for s in session_group_sessions(&name) {
                        session_renumber_windows(s);
                    }
                }
                None => session_renumber_windows(s),
            }
        }
    }
}

pub unsafe fn server_renumber_all() {
    unsafe {
        for s in live_session_ids() {
            server_renumber_session(s);
        }
    }
}

pub unsafe fn server_link_window(
    src: SessionId,
    srcwl: Winlink,
    dst: SessionId,
    mut dstidx: i32,
    killflag: bool,
    mut selectflag: bool,
) -> Result<(), String> {
    unsafe {
        let srcsg = session_group_contains(Some(src));
        let dstsg = session_group_contains(Some(dst));
        if src != dst && srcsg.is_some() && srcsg == dstsg {
            return Err("sessions are grouped".to_string());
        }

        let mut dstwl = None;
        if dstidx != -1 {
            dstwl = winlink_find_by_index(dst, dstidx);
        }
        if let Some(dstwl) = dstwl {
            if dstwl.window == srcwl.window {
                return Err(format!("same index: {dstidx}"));
            }
            if killflag {
                // Can't use session_detach as it will destroy session
                // if this makes it empty.
                events_fire_winlink("window-unlinked", dstwl);
                winlink_remove_flags(dstwl.id, WINLINK_ALERTFLAGS);

                // Force select/redraw if current.
                if Some(dstwl.id) == session_curw_id(Some(dst)) {
                    selectflag = true;
                }
                // This also takes it off the stack and leaves the session
                // without a current window if it was that one.
                winlink_remove(dstwl.id);
            }
        }

        if dstidx == -1 {
            let Some(options) = with_session(dst, |s| s.options) else {
                return Err("no such session".to_string());
            };
            dstidx = -1 - options_get_number(options, "base-index") as i32;
        }
        let dstwl = session_attach(dst, winlink_window_id(srcwl), dstidx)?;

        if selectflag {
            session_select(dst, winlink_of(Some(dstwl)).idx);
        }
        server_redraw_session_group(dst);

        Ok(())
    }
}

pub unsafe fn server_unlink_window(s: SessionId, wl: WinlinkId) {
    unsafe {
        if session_detach(s, wl) != 0 {
            server_destroy_session_group(s);
        } else {
            server_redraw_session_group(s);
        }
    }
}

/// Fires pane-died or pane-exited, with how the pane's process ended.
///
/// # Safety
/// `wp` must be a valid pane in a valid window.
unsafe fn server_fire_pane_exit(name: &str, wp: PaneId) {
    unsafe {
        let status = with_pane(wp, |wp| wp.status).unwrap_or(0);
        let mut payload = crate::events::payload_for_pane(wp);
        if WIFEXITED(status) {
            payload.set_int("exit_status", WEXITSTATUS(status));
        } else if WIFSIGNALED(status) {
            // C's sig2name gives the number where there is no
            // sys_signame, as with glibc. pane_dead_signal does the same.
            payload.set_string("exit_signal", WTERMSIG(status).to_string());
        }
        payload.set_int("exit_success", (status == 0) as i32);
        crate::events::events_fire(name, payload, null_mut());
    }
}

pub unsafe fn server_destroy_pane(wp: PaneId, notify: i32) {
    unsafe {
        let w = pane_window_id(wp);
        let Some(base) = pane_screen(wp) else { return };
        let (sx, sy) = (base.borrow().size_x(), base.borrow().size_y());

        let status = with_pane_mut(wp, |wp| {
            if wp.fd != -1 {
                #[cfg(feature = "utempter")]
                {
                    utempter_remove_record(wp.fd);
                }
                wp.event_read = None;
                wp.event_write = None;
                close(wp.fd);
                wp.fd = -1;
            }
            wp.status
        })
        .unwrap_or(0);

        let remain_on_exit = options_get_number(pane_options(wp), "remain-on-exit");
        if remain_on_exit != 0 && !pane_has_flags(wp, WindowPaneFlags::PANE_STATUSREADY) {
            return;
        }

        // on and key always stay, failed and failed-key after a failure.
        // key and failed-key close at a key (server_client_handle_dead_key).
        if (1..=4).contains(&remain_on_exit)
            && !((remain_on_exit == 2 || remain_on_exit == 4) && WIFEXITED(status) && WEXITSTATUS(status) == 0)
        {
            if pane_has_flags(wp, WindowPaneFlags::PANE_STATUSDRAWN) {
                return;
            }
            with_pane_mut(wp, |wp| {
                wp.flags |= WindowPaneFlags::PANE_STATUSDRAWN;
                wp.dead_time = Timestamp::now();
            });
            if notify != 0 {
                server_fire_pane_exit("pane-died", wp);
            }

            let s = options_get_string(pane_options(wp), "remain-on-exit-format");
            if !s.is_empty() {
                let mut pen = ScreenPen::pane(wp);
                {
                    let mut base = base.borrow_mut();
                    let mut w = pen.writer(&mut base);
                    w.scroll_region(0, sy.wrapping_sub(1));
                    w.cursor_move(Some(0), sy.checked_sub(1), false);
                    w.linefeed(true, 8);
                }

                // The option may hold bytes that are not UTF-8, which
                // are expanded and drawn as they are. The expansion
                // reads the pane, so no writer is held over it.
                let expanded = format_single(null_mut(), s.to_bytes(), None, None, None, Some(wp));
                let mut base = base.borrow_mut();
                let mut w = pen.writer(&mut base);
                format_draw(&mut w, &GRID_DEFAULT_CELL, sx, expanded.as_slice(), None, false);

                w.finish();
            }
            base.borrow_mut().mode &= !ModeFlag::MODE_CURSOR;

            pane_set_flags(wp, WindowPaneFlags::PANE_REDRAW);
            return;
        }

        if notify != 0 {
            server_fire_pane_exit("pane-exited", wp);
        }

        let over = pane_has_flags(wp, WindowPaneFlags::PANE_FLOATOVERZOOM);
        window_push_zoom(w, false, over);
        window_remove_pane(w, wp);

        if window_pane_ids(w).is_empty() {
            server_kill_window(w, 1);
        } else {
            window_pop_zoom(w);
            server_redraw_window(w);
        }
    }
}

pub unsafe fn server_destroy_session_group(sess: SessionId) {
    unsafe {
        match session_group_contains(Some(sess)) {
            None => {
                server_destroy_session(sess);
                session_destroy(sess, 1, "server_destroy_session_group");
            }
            // Collect first: session_destroy removes the session from the
            // group, and frees the group with its last session.
            Some(name) => for s in session_group_sessions(&name) {
                server_destroy_session(s);
                session_destroy(s, 1, "server_destroy_session_group");
            }
        }
    }
}

/// The most recently active session other than `s`, of the detached
/// ones only with `detached`, or none. A tie keeps the first found, as
/// 3.8's `server_find_session` does.
fn server_newest_session(s: SessionId, detached: bool) -> Option<SessionId> {
    let mut newest: Option<(SessionId, Timestamp)> = None;
    for other in live_session_ids() {
        if other == s {
            continue;
        }
        let Some((attached, activity)) = with_session(other, |s| (s.attached != 0, s.activity_time)) else {
            continue;
        };
        if detached && attached {
            continue;
        }
        if newest.is_none_or(|(_, latest)| activity > latest) {
            newest = Some((other, activity));
        }
    }
    newest.map(|(id, _)| id)
}

/// Moves the clients of session `s` to the session detach-on-destroy
/// picks, or makes them exit when there is none.
///
/// # Safety
/// The session's options and the windows of the sessions must be valid.
pub unsafe fn server_destroy_session(s: SessionId) {
    unsafe {
        let Some(options) = with_session(s, |s| s.options) else { return };
        let detach_on_destroy = options_get_number(options, "detach-on-destroy");
        let by_name = SortCriteria::new(Some(SortOrder::Name), false);

        let s_new = match detach_on_destroy {
            0 => server_newest_session(s, false),
            2 => server_newest_session(s, true),
            3 => session_previous_session(Some(s), &by_name),
            4 => session_next_session(Some(s), &by_name),
            _ => None,
        };
        let s_new = s_new.filter(|&new| new != s);

        // Setting the session reaches other clients, so each client is
        // borrowed only around it.
        for id in live_client_ids() {
            let moved = with_client_mut(id, |c| {
                if c.session != Some(s) {
                    return false;
                }
                c.session = None;
                c.last_session = None;
                true
            });
            if moved != Some(true) {
                continue;
            }
            clients_moved();
            server_client_set_session(id, s_new);
            if s_new.is_none() {
                with_client_mut(id, |c| c.flags |= ClientFlag::EXIT);
            }
        }
        recalculate_sizes();
    }
}

pub unsafe fn server_check_unattached() {
    unsafe {
        for s in live_session_ids() {
            let Some((attached, options)) = with_session(s, |s| (s.attached != 0, s.options)) else {
                continue;
            };
            if attached {
                continue;
            }
            match options_get_number(options, "destroy-unattached") {
                0 => continue, // off
                1 => (),       // on
                2 => {
                    // keep-last
                    let sg = session_group_contains(Some(s));
                    if sg.is_none_or(|name| session_group_count(&name) <= 1) {
                        continue;
                    }
                }
                3 => {
                    // keep-group
                    let sg = session_group_contains(Some(s));
                    if sg.is_some_and(|name| session_group_count(&name) == 1) {
                        continue;
                    }
                }
                _ => (),
            }
            session_destroy(s, 1, "server_check_unattached");
        }
    }
}

pub unsafe fn server_unzoom_window(w: WindowId) {
    unsafe {
        if window_unzoom(w, 1) == 0 {
            server_redraw_window(w);
        }
    }
}
