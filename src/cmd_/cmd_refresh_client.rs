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
use crate::libc::{sscanf, strchr};
use crate::*;

pub static CMD_REFRESH_CLIENT_ENTRY: cmd_entry = cmd_entry {
    name: "refresh-client",
    alias: Some("refresh"),

    args: args_parse::new("A:B:cC:Df:r:F:lLRSt:U", 0, 1, None),
    usage: "[-cDlLRSU] [-A pane:state] [-B name:what:format] [-C XxY] [-f flags] [-r pane:report] [-t target-client] [adjustment]",

    flags: cmd_flag::CMD_AFTERHOOK.union(cmd_flag::CMD_CLIENT_TFLAG),
    exec: CmdExec::Old(cmd_refresh_client_exec),
    source: cmd_entry_flag::zeroed(),
    target: cmd_entry_flag::zeroed(),
};

/// refresh-client -B: adds `name:what:format`, or removes `name`.
///
/// # Safety
/// `tc` must be a valid client.
pub unsafe fn cmd_refresh_client_update_subscription(tc: *mut client, value: &str) {
    unsafe {
        match crate::monitor::monitor_parse(value) {
            Some((name, target, format)) => control_add_sub(tc, &name, target, &format),
            // A plain name removes that subscription. So does anything
            // else that does not parse, as in tmux 3.8: the whole value
            // is taken as the name, so `foo:bogus:x` removes nothing and
            // leaves `foo` alone. Copied on purpose, see "3.8 oddities
            // copied on purpose" in the project notes.
            None => control_remove_sub(tc, value),
        }
    }
}

pub unsafe fn cmd_refresh_client_control_client_size(
    self_: *mut cmd,
    item: *mut cmdq_item,
) -> cmd_retval {
    let __func__ = "cmd_refresh_client_control_client_size";
    unsafe {
        let args = cmd_get_args(self_);
        let tc = cmdq_get_target_client(item);
        let size = args_get(args, b'C');
        let mut w: u32 = 0;
        let mut x: u32 = 0;
        let mut y: u32 = 0;
        // u_int w, x, y;
        // struct client_window *cw;

        if sscanf(
            size.cast(),
            c"@%u:%ux%u".as_ptr(),
            &raw mut w,
            &raw mut x,
            &raw mut y,
        ) == 3
        {
            if !(WINDOW_MINIMUM..=WINDOW_MAXIMUM).contains(&x)
                || !(WINDOW_MINIMUM..=WINDOW_MAXIMUM).contains(&y)
            {
                cmdq_error!(item, "size too small or too big");
                return cmd_retval::CMD_RETURN_ERROR;
            }
            log_debug!(
                "{}: client {} window @{}: size {}x{}",
                __func__,
                (*tc).name,
                w,
                x,
                y
            );
            let cw = server_client_add_client_window(tc, w).as_ptr();
            (*cw).sx = x;
            (*cw).sy = y;
            (*tc).flags |= client_flag::WINDOWSIZECHANGED;
            recalculate_sizes_now(1);
            return cmd_retval::CMD_RETURN_NORMAL;
        }
        if sscanf(size.cast(), c"@%u:".as_ptr(), &w) == 1 {
            let cw = server_client_get_client_window(tc, w);
            if !cw.is_null() {
                log_debug!(
                    "{}: client {} window @{}: no size",
                    __func__,
                    (*tc).name,
                    w
                );
                (*cw).sx = 0;
                (*cw).sy = 0;
                recalculate_sizes_now(1);
            }
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        if sscanf(size.cast(), c"%u,%u".as_ptr(), &x, &y) != 2
            && sscanf(size.cast(), c"%ux%u".as_ptr(), &x, &y) != 2
        {
            cmdq_error!(item, "bad size argument");
            return cmd_retval::CMD_RETURN_ERROR;
        }
        if !(WINDOW_MINIMUM..=WINDOW_MAXIMUM).contains(&x)
            || !(WINDOW_MINIMUM..=WINDOW_MAXIMUM).contains(&y)
        {
            cmdq_error!(item, "size too small or too big");
            return cmd_retval::CMD_RETURN_ERROR;
        }
        tty_set_size(&raw mut (*tc).tty, x, y, 0, 0);
        (*tc).flags |= client_flag::SIZECHANGED;
        recalculate_sizes_now(1);
    }
    cmd_retval::CMD_RETURN_NORMAL
}

pub unsafe fn cmd_refresh_client_update_offset(tc: *mut client, value: *const u8) {
    unsafe {
        let mut pane: u32 = 0;

        if *value != b'%' {
            return;
        }
        let copy = xstrdup(value).as_ptr();
        'out: {
            let mut split = strchr(copy, ':' as i32);
            if split.is_null() {
                break 'out;
            }
            *split = b'\0';
            split = split.add(1);

            if sscanf(copy.cast(), c"%%%u".as_ptr(), &raw mut pane) != 1 {
                break 'out;
            }
            let wp = window_pane_find_by_id(pane);
            if wp.is_null() {
                break 'out;
            }

            if streq_(split, "on") {
                control_set_pane_on(tc, wp);
            } else if streq_(split, "off") {
                control_set_pane_off(tc, wp);
            } else if streq_(split, "continue") {
                control_continue_pane(tc, wp);
            } else if streq_(split, "pause") {
                control_pause_pane(tc, wp);
            }
        }

        // out:
        free_(copy);
    }
}

/// refresh-client -l: ask the terminal for its clipboard and store the
/// reply in a new paste buffer. tmux 3.8 removed the optional target pane
/// to forward the reply to (replaced by the get-clipboard option).
pub unsafe fn cmd_refresh_client_clipboard(_self: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    unsafe {
        let tc = cmdq_get_target_client(item);
        tty_clipboard_query(&raw mut (*tc).tty);
    }
    cmd_retval::CMD_RETURN_NORMAL
}

/// refresh-client -r: a control client passes on a colour answer of
/// its terminal for one pane (`%pane:answer`).
pub unsafe fn cmd_refresh_report(value: *const u8) {
    unsafe {
        let pane: u32 = 0;
        if *value != b'%' {
            return;
        }
        let copy = xstrdup(value).as_ptr();
        'out: {
            let mut split = strchr(copy, ':' as i32);
            if split.is_null() {
                break 'out;
            }
            *split = b'\0' as _;
            split = split.add(1);

            if sscanf(copy.cast(), c"%%%u".as_ptr(), &pane) != 1 {
                break 'out;
            }
            let wp = window_pane_find_by_id(pane);
            if wp.is_null() {
                break 'out;
            }

            let answer = std::slice::from_raw_parts(split, strlen(split));
            match tty_keys_colours(answer) {
                Some((true, fg)) => (*wp).control_fg = fg,
                Some((false, bg)) => {
                    // A new background may be a new theme for the pane.
                    if bg != (*wp).control_bg {
                        (*wp).flags |= window_pane_flags::PANE_THEMECHANGED;
                    }
                    (*wp).control_bg = bg;
                }
                None => (),
            }
        }
        // out:
        free_(copy);
    }
}

pub unsafe fn cmd_refresh_client_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    unsafe {
        let args = cmd_get_args(self_);
        let tc = cmdq_get_target_client(item);
        let tty = &raw mut (*tc).tty;

        'not_control_client: {
            if args_has(args, 'c')
                || args_has(args, 'L')
                || args_has(args, 'R')
                || args_has(args, 'U')
                || args_has(args, 'D')
            {
                let adjust = if args_count(args) == 0 {
                    1
                } else {
                    match strtonum(args_string(args, 0), 1, i32::MAX) {
                        Ok(n) => n as u32,
                        Err(errstr) => {
                            cmdq_error!(item, "adjustment {}", _s(errstr.as_ptr()));
                            return cmd_retval::CMD_RETURN_ERROR;
                        }
                    }
                };

                if args_has(args, 'c') {
                    (*tc).pan_window = None;
                } else {
                    let w = winlink_window((*client_get_session(tc)).curw_id());
                    if (*tc).pan_window != Some(WindowId((*w).id)) {
                        (*tc).pan_window = Some(WindowId((*w).id));
                        (*tc).pan_ox = (*tty).oox;
                        (*tc).pan_oy = (*tty).ooy;
                    }
                    if args_has(args, 'L') {
                        if (*tc).pan_ox > adjust {
                            (*tc).pan_ox -= adjust;
                        } else {
                            (*tc).pan_ox = 0;
                        }
                    } else if args_has(args, 'R') {
                        (*tc).pan_ox = (*tc).pan_ox.wrapping_add(adjust);
                        // C's unsigned sum wraps when the window is
                        // narrower than the terminal, so there is no
                        // limit then. Keep that, a debug build panicked.
                        let most = (*w).sx.wrapping_sub((*tty).osx);
                        if (*tc).pan_ox > most {
                            (*tc).pan_ox = most;
                        }
                    } else if args_has(args, 'U') {
                        if (*tc).pan_oy > adjust {
                            (*tc).pan_oy -= adjust;
                        } else {
                            (*tc).pan_oy = 0;
                        }
                    } else if args_has(args, 'D') {
                        (*tc).pan_oy = (*tc).pan_oy.wrapping_add(adjust);
                        // As above, for a window lower than the terminal.
                        let most = (*w).sy.wrapping_sub((*tty).osy);
                        if (*tc).pan_oy > most {
                            (*tc).pan_oy = most;
                        }
                    }
                }
                tty_update_client_offset(tc);
                server_redraw_client(tc);
                return cmd_retval::CMD_RETURN_NORMAL;
            }

            if args_has(args, 'l') {
                return cmd_refresh_client_clipboard(self_, item);
            }

            if args_has(args, 'F') {
                server_client_set_flags(tc, args_get(args, b'F'));
            } /* -F is an alias for -f */
            if args_has(args, 'f') {
                server_client_set_flags(tc, args_get(args, b'f'));
            }
            if args_has(args, 'r') {
                cmd_refresh_report(args_get(args, b'r'));
            }

            if args_has(args, 'A') {
                if !(*tc).flags.intersects(client_flag::CONTROL) {
                    break 'not_control_client;
                }
                for av in args_flag_values(args, b'A') {
                    if let args_value::String { string } = av {
                        cmd_refresh_client_update_offset(tc, string.as_ptr().cast());
                    }
                }
                return cmd_retval::CMD_RETURN_NORMAL;
            }
            if args_has(args, 'B') {
                if !(*tc).flags.intersects(client_flag::CONTROL) {
                    break 'not_control_client;
                }
                for av in args_flag_values(args, b'B') {
                    if let args_value::String { string } = av {
                        cmd_refresh_client_update_subscription(tc, &string.to_string_lossy());
                    }
                }
                return cmd_retval::CMD_RETURN_NORMAL;
            }
            if args_has(args, 'C') {
                if !(*tc).flags.intersects(client_flag::CONTROL) {
                    break 'not_control_client;
                }
                return cmd_refresh_client_control_client_size(self_, item);
            }

            if args_has(args, 'S') {
                (*tc).flags |= client_flag::STATUSFORCE;
                server_status_client(tc);
            } else {
                (*tc).flags |= client_flag::STATUSFORCE;
                server_redraw_client(tc);
            }
            return cmd_retval::CMD_RETURN_NORMAL;
        }
        // not_control_client:
        cmdq_error!(item, "not a control client");
        cmd_retval::CMD_RETURN_ERROR
    }
}
