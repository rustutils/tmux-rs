// Copyright (c) 2009 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use crate::window_::{window_pane_next_in_list, window_pane_prev_in_list};
use crate::*;
use crate::options_::*;

pub static CMD_SELECT_PANE_ENTRY: cmd_entry = cmd_entry {
    name: "select-pane",
    alias: Some("selectp"),

    args: args_parse::new("DdegLlMmP:RT:t:UZ", 0, 0, None), // -P and -g deprecated
    usage: "[-DdeLlMmRUZ] [-T title] [-t target-pane]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),

    flags: cmd_flag::empty(),
    exec: CmdExec::Old(cmd_select_pane_exec),
    source: cmd_entry_flag::zeroed(),
};

pub static CMD_LAST_PANE_ENTRY: cmd_entry = cmd_entry {
    name: "last-pane",
    alias: Some("lastp"),

    args: args_parse::new("det:Z", 0, 0, None),
    usage: "[-deZ] [-t target-window]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_WINDOW,
        cmd_find_flags::empty(),
    ),

    flags: cmd_flag::empty(),
    exec: CmdExec::Old(cmd_select_pane_exec),
    source: cmd_entry_flag::zeroed(),
};

pub unsafe fn cmd_select_pane_redraw(w: *mut window) {
    unsafe {
        // Redraw entire window if it is bigger than the client (the
        // offset may change), otherwise just draw borders.

        for c in clients_iter() {
            if client_get_session(c).is_null() || ((*c).flags.intersects(client_flag::CONTROL)) {
                continue;
            }
            if winlink_window((*client_get_session(c)).curw_id()) == w && tty_window_bigger(&raw mut (*c).tty) {
                server_redraw_client(c);
            } else {
                if winlink_window((*client_get_session(c)).curw_id()) == w {
                    (*c).flags |= client_flag::REDRAWBORDERS;
                }
                if session_has(client_get_session(c), &*w) {
                    (*c).flags |= client_flag::REDRAWSTATUS;
                }
            }
        }
    }
}

pub unsafe fn cmd_select_pane_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    unsafe {
        let args = cmd_get_args(self_);
        let entry = cmd_get_entry(self_);
        let current = cmdq_get_current(item);
        let target = cmdq_get_target(item);
        let wl = (*target).wl;
        let w = winlink_window(wl);
        let s = (*target).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let mut wp = (*target).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        let oo = (*wp).options;

        let mut lastwp: *mut window_pane;
        let markedwp;

        if std::ptr::eq(entry, &CMD_LAST_PANE_ENTRY) || args_has(args, 'l') {
            // Check for no last pane found in case the other pane was
            // spawned without being visited (for example split-window -d).
            lastwp = (*w).last_panes.first().copied().unwrap_or(null_mut());
            if lastwp.is_null() && window_count_panes(&*w) == 2 {
                lastwp = window_pane_prev_in_list(window_active_pane(w));
                if lastwp.is_null() {
                    lastwp = window_pane_next_in_list(window_active_pane(w));
                }
            }
            if lastwp.is_null() {
                cmdq_error!(item, "no last pane");
                return cmd_retval::CMD_RETURN_ERROR;
            }
            if args_has(args, 'e') {
                (*lastwp).flags &= !window_pane_flags::PANE_INPUTOFF;
                server_redraw_window_borders(window_pane_window(lastwp));
                server_status_window(window_pane_window(lastwp));
            } else if args_has(args, 'd') {
                (*lastwp).flags |= window_pane_flags::PANE_INPUTOFF;
                server_redraw_window_borders(window_pane_window(lastwp));
                server_status_window(window_pane_window(lastwp));
            } else {
                if window_push_zoom(w, false, args_has(args, 'Z')) {
                    server_redraw_window(w);
                }
                window_redraw_active_switch(w, lastwp);
                if window_set_active_pane(w, lastwp, 1) != 0 {
                    cmd_find_from_winlink(current, wl, cmd_find_flags::empty());
                    cmd_select_pane_redraw(w);
                }
                if window_pop_zoom(w) {
                    server_redraw_window(w);
                }
            }
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        if args_has(args, 'm') || args_has(args, 'M') {
            if args_has(args, 'm') && !window_pane_visible(wp) {
                return cmd_retval::CMD_RETURN_NORMAL;
            }
            if server_check_marked() {
                lastwp = MARKED_PANE.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
            } else {
                lastwp = null_mut();
            }

            if args_has(args, 'M') || server_is_marked(s, wl, wp) {
                server_clear_marked();
            } else {
                server_set_marked(s, wl, wp);
            }
            markedwp = MARKED_PANE.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

            // The event is about the marked pane, or else the pane that
            // lost the mark, or else the target.
            let subject = if !markedwp.is_null() {
                markedwp
            } else if !lastwp.is_null() {
                lastwp
            } else {
                wp
            };
            let mut payload = crate::events::payload_for_pane(subject);
            if !markedwp.is_null() {
                payload.set("new_pane", crate::events::payload_pane(markedwp));
            }
            if !lastwp.is_null() {
                payload.set("old_pane", crate::events::payload_pane(lastwp));
            }
            payload.set_int("marked", (!markedwp.is_null()) as i32);
            crate::events::events_fire("marked-pane-changed", payload, null_mut());

            if !lastwp.is_null() {
                (*lastwp).flags |=
                    window_pane_flags::PANE_REDRAW
                    | window_pane_flags::PANE_STYLECHANGED
                    | window_pane_flags::PANE_THEMECHANGED;
                server_redraw_window_borders(window_pane_window(lastwp));
                server_status_window(window_pane_window(lastwp));
            }
            if !markedwp.is_null() {
                (*markedwp).flags |=
                    window_pane_flags::PANE_REDRAW
                    | window_pane_flags::PANE_STYLECHANGED
                    | window_pane_flags::PANE_THEMECHANGED;
                server_redraw_window_borders(window_pane_window(markedwp));
                server_status_window(window_pane_window(markedwp));
            }
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        let style = args_get(args, b'P');
        if !style.is_null() {
            let o = options_set_string!(oo, "window-style", false, "{}", _s(style));
            if o.is_null() {
                cmdq_error!(item, "bad style: {}", _s(style));
                return cmd_retval::CMD_RETURN_ERROR;
            }
            options_set_string!(oo, "window-active-style", false, "{}", _s(style),);
            (*wp).flags |= window_pane_flags::PANE_REDRAW
                    | window_pane_flags::PANE_STYLECHANGED
                    | window_pane_flags::PANE_THEMECHANGED;
        }
        if args_has(args, 'g') {
            cmdq_print!(item, "{}", _s(options_get_string_(oo, "window-style")),);
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        if args_has(args, 'L') {
            window_push_zoom(w, false, true);
            wp = window_pane_find_left(wp);
            window_pop_zoom(w);
        } else if args_has(args, 'R') {
            window_push_zoom(w, false, true);
            wp = window_pane_find_right(wp);
            window_pop_zoom(w);
        } else if args_has(args, 'U') {
            window_push_zoom(w, false, true);
            wp = window_pane_find_up(wp);
            window_pop_zoom(w);
        } else if args_has(args, 'D') {
            window_push_zoom(w, false, true);
            wp = window_pane_find_down(wp);
            window_pop_zoom(w);
        }
        if wp.is_null() {
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        if args_has(args, 'e') {
            (*wp).flags &= !window_pane_flags::PANE_INPUTOFF;
            server_redraw_window_borders(window_pane_window(wp));
            server_status_window(window_pane_window(wp));
            return cmd_retval::CMD_RETURN_NORMAL;
        }
        if args_has(args, 'd') {
            (*wp).flags |= window_pane_flags::PANE_INPUTOFF;
            server_redraw_window_borders(window_pane_window(wp));
            server_status_window(window_pane_window(wp));
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        if args_has(args, 'T') {
            let title = format_single_from_target(item, args_get_(args, 'T'));
            if screen_set_title(&raw mut (*wp).term.base, title) != 0 {
                input_fire_pane_title_changed(wp, &cstr_to_string_lossy(title));
                server_redraw_window_borders(window_pane_window(wp));
                server_status_window(window_pane_window(wp));
            }
            free_(title);
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        if wp == window_active_pane(w) {
            return cmd_retval::CMD_RETURN_NORMAL;
        }
        if window_push_zoom(w, false, args_has(args, 'Z')) {
            server_redraw_window(w);
        }
        window_redraw_active_switch(w, wp);
        if window_set_active_pane(w, wp, 1) != 0 {
            cmd_find_from_winlink_pane(current, wl, wp, cmd_find_flags::empty());
        }
        cmdq_insert_hook!(s, item, current, "after-select-pane");
        cmd_select_pane_redraw(w);
        if window_pop_zoom(w) {
            server_redraw_window(w);
        }

        cmd_retval::CMD_RETURN_NORMAL
    }
}
