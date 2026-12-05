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
use crate::*;
use crate::options_::*;

pub static CMD_BREAK_PANE_ENTRY: cmd_entry = cmd_entry {
    name: "break-pane",
    alias: Some("breakp"),

    args: args_parse::new("abdPF:n:s:t:", 0, 0, None),
    usage: "[-abdP] [-F format] [-n window-name] [-s src-pane] [-t dst-window]",

    source: cmd_entry_flag::new(b's', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),
    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_WINDOW,
        cmd_find_flags::CMD_FIND_WINDOW_INDEX,
    ),

    flags: cmd_flag::empty(),
    exec: CmdExec::Old(cmd_break_pane_exec),
};

pub unsafe fn cmd_break_pane_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    unsafe {
        let args = cmd_get_args(self_);
        let current = cmdq_get_current(item);
        let target = cmdq_get_target(item);
        let source = cmdq_get_source(item);
        let tc = cmdq_get_target_client(item);
        let src_wl = winlink_of((*source).wl);
        let src_s = (*source).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let dst_s = (*target).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wp = (*source).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        let mut w = winlink_window(src_wl);
        let old_w = w;
        let old_idx = src_wl.idx;

        let name: *mut u8;
        let cp: *mut u8;
        let mut idx = (*target).idx;
        let mut template: *const u8;

        let before = args_has(args, 'b');
        if args_has(args, 'a') || before {
            idx = if (*target).wl.is_some() {
                winlink_shuffle_up(dst_s, (*target).wl, before)
            } else {
                winlink_shuffle_up(dst_s, (*dst_s).curw_id(), before)
            };
            if idx == -1 {
                return cmd_retval::CMD_RETURN_ERROR;
            }
        }
        server_unzoom_window(w);

        if window_count_panes(&*w) == 1 {
            if let Err(cause) = server_link_window(
                src_s,
                src_wl,
                dst_s,
                idx,
                false,
                !args_has(args, 'd'),
            ) {
                cmdq_error!(item, "{}", cause);
                return cmd_retval::CMD_RETURN_ERROR;
            }
            if args_has(args, 'n') {
                window_set_name(w, args_get(args, b'n'), false);
                options_set_number((*w).options, "automatic-rename", 0);
            }
            server_unlink_window(src_s, src_wl.id);
            let Some(new_wl) = winlink_find_by_window((*dst_s).sid(), WindowId((*w).id)) else {
                return cmd_retval::CMD_RETURN_ERROR;
            };
            window_fire_pane_moved(wp, old_w, old_idx, w, new_wl.idx);
            return cmd_retval::CMD_RETURN_NORMAL;
        }
        if idx != -1 && winlink_find_by_index((*dst_s).sid(), idx).is_some() {
            cmdq_error!(item, "index in use: {}", idx);
            return cmd_retval::CMD_RETURN_ERROR;
        }

        // 3.8 takes the pane out of the list first, and window_lost_pane
        // then finds its neighbours through the links the removed pane
        // keeps. Here it looks while the pane is still in the list,
        // which finds the same panes. Looking after crashed the server
        // when the pane was active and the window had no last pane.
        crate::server_client::server_client_remove_pane((*wp).id);
        window_lost_pane(w, wp);
        (*w).panes.remove(PaneId((*wp).id));
        layout_close_pane(wp);

        let new_w = window_create((*w).sx, (*w).sy, (*w).xpixel, (*w).ypixel);
        window_pane_set_window(wp, new_w);
        w = new_w;

        options_set_parent(&mut *(*wp).options, (*w).options);
        (*wp).flags |= window_pane_flags::PANE_STYLECHANGED | window_pane_flags::PANE_THEMECHANGED;
        (*w).panes.push_front(PaneId((*wp).id));
        window_set_active_pane_field(w, wp);
        (*w).latest = client_to_id(tc);

        if !args_has(args, 'n') {
            name = CString::new(default_window_name(w))
                .unwrap()
                .into_raw()
                .cast();
            window_set_name(w, name, false);
            free_(name);
        } else {
            window_set_name(w, args_get(args, b'n'), false);
            options_set_number((*w).options, "automatic-rename", 0);
        }
        window_set_fill_cells(w);

        layout_init(w, wp);
        (*wp).flags |= window_pane_flags::PANE_CHANGED;
        colour_palette_from_option(Some(&mut (*wp).term.palette), (*wp).options);

        if idx == -1 {
            idx = -1 - options_get_number___::<i32>(&*(*dst_s).options, "base-index");
        }
        let wl = match session_attach(dst_s, w, idx) {
            Ok(wl) => winlink_of(Some(wl)),
            Err(cause) => {
                cmdq_error!(item, "{}", cause);
                return cmd_retval::CMD_RETURN_ERROR;
            }
        };
        events_fire_window("window-created", w);
        window_fire_pane_moved(wp, old_w, old_idx, w, wl.idx);
        if !args_has(args, 'd') {
            session_select(dst_s, wl.idx);
            cmd_find_from_session(current, dst_s, cmd_find_flags::empty());
        }

        server_redraw_session(src_s);
        if src_s != dst_s {
            server_redraw_session(dst_s);
        }
        server_status_session_group(src_s);
        if src_s != dst_s {
            server_status_session_group(dst_s);
        }

        if args_has(args, 'P') {
            template = args_get(args, b'F');
            if template.is_null() {
                template = c!("#{session_name}:#{window_index}.#{pane_index}");
            }
            cp = format_single_bytes(item, template, tc, dst_s, Some(wl.id), wp);
            cmdq_print_bytes(item, CStr::from_ptr(cp.cast()).to_bytes());
            free_(cp);
        }

        cmd_retval::CMD_RETURN_NORMAL
    }
}
