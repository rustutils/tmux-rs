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
use std::mem::{MaybeUninit, size_of};
use std::ptr::null_mut;

use tmux_grid::{GRID_DEFAULT_CELL, GridCell};
use tmux_protocol::MsgType;

use crate::compat::imsg::{IMSG_HEADER_SIZE, MAX_IMSGSIZE};
use crate::events::events_fire_winlink;
use crate::format::format_single_bytes;
use crate::format_draw::format_draw;
use crate::libc::{WEXITSTATUS, WIFEXITED, WIFSIGNALED, WTERMSIG, close, memcpy_, strlen};
use crate::links::{Winlink, WinlinkId};
use crate::options::{options_get_number_, options_get_string_};
use crate::proc::proc_send;
use crate::resize::recalculate_sizes;
use crate::screen_write::{
    screen_write_cursormove, screen_write_linefeed, screen_write_scrollregion,
    screen_write_start_pane, screen_write_stop,
};
use crate::server::clients_iter;
use crate::server_client::{client_get_session, clients_moved, server_client_set_session};
use crate::session::{
    session_attach, session_destroy, session_detach, session_group_contains, session_group_count,
    session_group_sessions, session_has, session_next_session, session_previous_session,
    session_renumber_windows, session_select, sessions_iter,
};
use crate::sort::{SortCriteria, SortOrder};
use crate::timestamp::Timestamp;
use crate::tty::{tty_raw, tty_stop_tty};
use crate::tty_term::tty_term_string;
use crate::window::{
    window_add_ref, window_count_panes, window_pane_window, window_pop_zoom, window_push_zoom,
    window_remove_pane, window_remove_ref, window_unzoom, winlink_find_by_index,
    winlink_find_by_window, winlink_of, winlink_remove, winlink_remove_flags, winlink_window,
};
use crate::{
    CLIENT_ALLREDRAWFLAGS, Client, ClientFlag, ModeFlag, ScreenWriteCtx, Session, TtyCodeCode,
    WINLINK_ALERTFLAGS, Window, WindowId, WindowPane, WindowPaneFlags, c, screen_size_x,
    screen_size_y,
};

pub unsafe fn server_redraw_client(c: *mut Client) {
    unsafe {
        (*c).flags |= CLIENT_ALLREDRAWFLAGS;
    }
}

pub unsafe fn server_status_client(c: *mut Client) {
    unsafe {
        (*c).flags |= ClientFlag::REDRAWSTATUS;
    }
}

pub unsafe fn server_redraw_session(s: *mut Session) {
    unsafe {
        for c in clients_iter() {
            if client_get_session(c) == s {
                server_redraw_client(c);
            }
        }
    }
}

pub unsafe fn server_redraw_session_group(s: *mut Session) {
    unsafe {
        match session_group_contains(s) {
            None => server_redraw_session(s),
            Some(name) => {
                for s in session_group_sessions(&name) {
                    server_redraw_session(s);
                }
            }
        }
    }
}

pub unsafe fn server_status_session(s: *mut Session) {
    unsafe {
        for c in clients_iter() {
            if client_get_session(c) == s {
                server_status_client(c);
            }
        }
    }
}

pub unsafe fn server_status_session_group(s: *mut Session) {
    unsafe {
        match session_group_contains(s) {
            None => server_status_session(s),
            Some(name) => {
                for s in session_group_sessions(&name) {
                    server_status_session(s);
                }
            }
        }
    }
}

/// Asks every client that shows window `w` to draw its menu again
/// (`server_redraw_window_menu`).
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn server_redraw_window_menu(w: *mut Window) {
    unsafe {
        for c in clients_iter() {
            let s = client_get_session(c);
            if !s.is_null()
                && let Some(curw) = (*s).curw()
                && winlink_window(curw) == w
            {
                (*c).flags |= ClientFlag::REDRAWMENU;
            }
        }
    }
}

pub unsafe fn server_redraw_window(w: *mut Window) {
    unsafe {
        for c in clients_iter() {
            // A session can be without a current window (upstream 77ce0a83).
            let s = client_get_session(c);
            if !s.is_null()
                && let Some(curw) = (*s).curw()
                && winlink_window(curw) == w
            {
                server_redraw_client(c);
            }
        }
    }
}

pub unsafe fn server_redraw_window_borders(w: *mut Window) {
    unsafe {
        for c in clients_iter() {
            // A session can be without a current window (upstream 77ce0a83).
            let s = client_get_session(c);
            if !s.is_null()
                && let Some(curw) = (*s).curw()
                && winlink_window(curw) == w
            {
                (*c).flags |= ClientFlag::REDRAWBORDERS;
            }
        }
    }
}

pub unsafe fn server_status_window(w: *mut Window) {
    unsafe {
        // This is slightly different. We want to redraw the status line of any
        // clients containing this window rather than anywhere it is the
        // current window.

        for s in sessions_iter() {
            if session_has(s, &*w) {
                server_status_session(s);
            }
        }
    }
}

pub unsafe fn server_lock() {
    unsafe {
        for c in clients_iter() {
            if !client_get_session(c).is_null() {
                server_lock_client(c);
            }
        }
    }
}

pub unsafe fn server_lock_session(s: *mut Session) {
    unsafe {
        for c in clients_iter() {
            if client_get_session(c) == s {
                server_lock_client(c);
            }
        }
    }
}

pub unsafe fn server_lock_client(c: *mut Client) {
    unsafe {
        if (*c).flags.intersects(ClientFlag::CONTROL) {
            return;
        }

        if (*c).flags.intersects(ClientFlag::SUSPENDED) {
            return;
        }

        let cmd = options_get_string_((*client_get_session(c)).options, "lock-command");
        if *cmd == b'\0' || strlen(cmd) + 1 > MAX_IMSGSIZE - IMSG_HEADER_SIZE {
            return;
        }

        (*c).with_tty(|tty| {
            tty_stop_tty(tty);
            for code in [TtyCodeCode::Smcup, TtyCodeCode::Clear, TtyCodeCode::E3] {
                tty_raw(tty, tty_term_string(tty.term(), code));
            }
        });

        (*c).flags |= ClientFlag::SUSPENDED;
        proc_send(
            (*c).peer,
            MsgType::Lock,
            -1,
            cmd.cast(),
            strlen(cmd) + 1,
        );
    }
}

pub unsafe fn server_kill_pane(wp: *mut WindowPane) {
    unsafe {
        let w = window_pane_window(wp);

        if window_count_panes(&*w) == 1 {
            server_kill_window(w, 1);
            recalculate_sizes();
        } else {
            // A pane floating over the zoom goes and leaves it zoomed.
            let over = (*wp).flags.intersects(WindowPaneFlags::PANE_FLOATOVERZOOM);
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
pub unsafe fn server_kill_window(w: *mut Window, renumber: i32) {
    unsafe {
        window_add_ref(w, c!("server_kill_window"));
        let sessions: Vec<*mut Session> =
            sessions_iter().collect();
        for s in sessions {
            if !session_has(s, &*w) {
                continue;
            }

            server_unzoom_window(w);
            while let Some(wl) = winlink_find_by_window((*s).sid(), WindowId((*w).id)) {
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
        window_remove_ref(w, c!("server_kill_window"));
    }
}

pub unsafe fn server_renumber_session(s: *mut Session) {
    unsafe {
        if options_get_number_((*s).options, "renumber-windows") != 0 {
            match session_group_contains(s) {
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
        for s in sessions_iter() {
            server_renumber_session(s);
        }
    }
}

pub unsafe fn server_link_window(
    src: *mut Session,
    srcwl: Winlink,
    dst: *mut Session,
    mut dstidx: i32,
    killflag: bool,
    mut selectflag: bool,
) -> Result<(), String> {
    unsafe {
        let srcsg = session_group_contains(src);
        let dstsg = session_group_contains(dst);
        if src != dst && srcsg.is_some() && srcsg == dstsg {
            return Err("sessions are grouped".to_string());
        }

        let mut dstwl = None;
        if dstidx != -1 {
            dstwl = winlink_find_by_index((*dst).sid(), dstidx);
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
                if Some(dstwl.id) == (*dst).curw_id() {
                    selectflag = true;
                }
                // This also takes it off the stack and leaves the session
                // without a current window if it was that one.
                winlink_remove(dstwl.id);
            }
        }

        if dstidx == -1 {
            dstidx = -1 - options_get_number_((*dst).options, "base-index") as i32;
        }
        let dstwl = session_attach(dst, winlink_window(srcwl), dstidx)?;

        if selectflag {
            session_select(dst, winlink_of(Some(dstwl)).idx);
        }
        server_redraw_session_group(dst);

        Ok(())
    }
}

pub unsafe fn server_unlink_window(s: *mut Session, wl: WinlinkId) {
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
unsafe fn server_fire_pane_exit(name: &str, wp: *mut WindowPane) {
    unsafe {
        let status = (*wp).status;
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

pub unsafe fn server_destroy_pane(wp: *mut WindowPane, notify: i32) {
    unsafe {
        let w = window_pane_window(wp);
        let mut write_ctx = ScreenWriteCtx::new();
        let ctx = &raw mut write_ctx;

        let mut gc: MaybeUninit<GridCell> = MaybeUninit::<GridCell>::uninit();
        let gc = gc.as_mut_ptr();

        let sx = screen_size_x(&raw mut (*wp).term.base);
        let sy = screen_size_y(&raw mut (*wp).term.base);

        if (*wp).fd != -1 {
            #[cfg(feature = "utempter")]
            {
                utempter_remove_record((*wp).fd);
            }
            (*wp).event_read = None;
            (*wp).event_write = None;
            close((*wp).fd);
            (*wp).fd = -1;
        }

        let remain_on_exit = options_get_number_((*wp).options, "remain-on-exit");
        if remain_on_exit != 0 && !(*wp).flags.intersects(WindowPaneFlags::PANE_STATUSREADY) {
            return;
        }
        'out: {
            match remain_on_exit {
                0 => (),
                // on and key always stay, failed and failed-key after a
                // failure. key and failed-key close at a key
                // (server_client_handle_dead_key).
                1..=4 => {
                    if (remain_on_exit == 2 || remain_on_exit == 4)
                        && WIFEXITED((*wp).status)
                        && WEXITSTATUS((*wp).status) == 0
                    {
                        break 'out;
                    }
                    if (*wp).flags.intersects(WindowPaneFlags::PANE_STATUSDRAWN) {
                        return;
                    }
                    (*wp).flags |= WindowPaneFlags::PANE_STATUSDRAWN;

                    (*wp).dead_time = Timestamp::now();
                    if notify != 0 {
                        server_fire_pane_exit("pane-died", wp);
                    }

                    let s = options_get_string_((*wp).options, "remain-on-exit-format");
                    if *s != b'\0' {
                        screen_write_start_pane(ctx, wp, &raw mut (*wp).term.base);
                        screen_write_scrollregion(ctx, 0, sy - 1);
                        screen_write_cursormove(ctx, 0, sy as i32 - 1, 0);
                        screen_write_linefeed(ctx, true, 8);
                        memcpy_(gc, &raw const GRID_DEFAULT_CELL, size_of::<GridCell>());

                        // The option may hold bytes that are not UTF-8, which
                        // are expanded and drawn as they are.
                        let expanded = format_single_bytes(null_mut(), s, null_mut(), null_mut(), None, wp);
                        format_draw(ctx, gc, sx, expanded.to_bytes(), null_mut(), 0);

                        screen_write_stop(ctx);
                    }
                    (*wp).term.base.mode &= !ModeFlag::MODE_CURSOR;

                    (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
                    return;
                }
                _ => (),
            }
        }

        if notify != 0 {
            server_fire_pane_exit("pane-exited", wp);
        }

        let over = (*wp).flags.intersects(WindowPaneFlags::PANE_FLOATOVERZOOM);
        window_push_zoom(w, false, over);
        window_remove_pane(w, wp);

        if (*w).state.panes.is_empty() {
            server_kill_window(w, 1);
        } else {
            window_pop_zoom(w);
            server_redraw_window(w);
        }
    }
}

pub unsafe fn server_destroy_session_group(sess: *mut Session) {
    unsafe {
        match session_group_contains(sess) {
            None => {
                server_destroy_session(sess);
                session_destroy(sess, 1, c!("server_destroy_session_group"));
            }
            // Collect first: session_destroy removes the session from the
            // group, and frees the group with its last session.
            Some(name) => for s in session_group_sessions(&name) {
                server_destroy_session(s);
                session_destroy(s, 1, c!("server_destroy_session_group"));
            }
        }
    }
}

pub unsafe fn server_find_session(
    s: *mut Session,
    f: unsafe fn(*mut Session, *mut Session) -> i32,
) -> *mut Session {
    unsafe {
        let mut s_out: *mut Session = null_mut();
        for s_loop in sessions_iter() {
            if s_loop != s && f(s_loop, s_out) != 0 {
                s_out = s_loop;
            }
        }
        s_out
    }
}

/// Whether `s_loop` is a better choice than `s_out`, the best so far or
/// null: any session beats none, otherwise the most recently active wins.
pub unsafe fn server_newer_session(s_loop: *mut Session, s_out: *mut Session) -> i32 {
    unsafe {
        if s_out.is_null() {
            return 1;
        }
        ((*s_loop).activity_time
            > (*s_out).activity_time) as i32
    }
}

pub unsafe fn server_newer_detached_session(s_loop: *mut Session, s_out: *mut Session) -> i32 {
    unsafe {
        if (*s_loop).attached != 0 {
            return 0;
        }
        server_newer_session(s_loop, s_out)
    }
}

pub unsafe fn server_destroy_session(s: *mut Session) {
    unsafe {
        let detach_on_destroy = options_get_number_((*s).options, "detach-on-destroy");
        let by_name = SortCriteria::new(Some(SortOrder::Name), false);

        let mut s_new: *mut Session = if detach_on_destroy == 0 {
            server_find_session(s, server_newer_session)
        } else if detach_on_destroy == 2 {
            server_find_session(s, server_newer_detached_session)
        } else if detach_on_destroy == 3 {
            session_previous_session(s, &by_name)
        } else if detach_on_destroy == 4 {
            session_next_session(s, &by_name)
        } else {
            null_mut()
        };

        if s_new == s {
            s_new = null_mut();
        }
        for c in clients_iter() {
            if client_get_session(c) != s {
                continue;
            }
            (*c).session = None;
            clients_moved();
            (*c).last_session = None;
            server_client_set_session(c, s_new);
            if s_new.is_null() {
                (*c).flags |= ClientFlag::EXIT;
            }
        }
        recalculate_sizes();
    }
}

pub unsafe fn server_check_unattached() {
    unsafe {
        let sessions: Vec<*mut Session> =
            sessions_iter().collect();
        for s in sessions {
            if (*s).attached != 0 {
                continue;
            }
            match options_get_number_((*s).options, "destroy-unattached") {
                0 => continue, // off
                1 => (),       // on
                2 => {
                    // keep-last
                    let sg = session_group_contains(s);
                    if sg.is_none_or(|name| session_group_count(&name) <= 1) {
                        continue;
                    }
                }
                3 => {
                    // keep-group
                    let sg = session_group_contains(s);
                    if sg.is_some_and(|name| session_group_count(&name) == 1) {
                        continue;
                    }
                }
                _ => (),
            }
            session_destroy(s, 1, c!("server_check_unattached"));
        }
    }
}

pub unsafe fn server_unzoom_window(w: *mut Window) {
    unsafe {
        if window_unzoom(w, 1) == 0 {
            server_redraw_window(w);
        }
    }
}
