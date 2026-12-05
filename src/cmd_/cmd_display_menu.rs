// Copyright (c) 2019 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use crate::cmd_::context::CmdArgs;
use crate::libc::strtol;
use crate::options_::{options_find_choice, options_get, options_get_number___, options_get_string_, options_table_entry};
use crate::*;

pub static CMD_DISPLAY_MENU_ENTRY: cmd_entry = cmd_entry {
    name: "display-menu",
    alias: Some("menu"),

    args: args_parse::new(
        "b:c:C:H:s:S:MOt:T:x:y:",
        1,
        -1,
        Some(cmd_display_menu_args_parse),
    ),
    usage: "[-MO] [-b border-lines] [-c target-client] [-C starting-choice] [-H selected-style] [-s style] [-S border-style] [-t target-pane] [-T title] [-x position] [-y position] name [key] [command] ...",
    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),

    flags: cmd_flag::CMD_AFTERHOOK.union(cmd_flag::CMD_CLIENT_CFLAG),
    exec: CmdExec::Old(cmd_display_menu_exec),
    source: cmd_entry_flag::zeroed(),
};

pub static CMD_DISPLAY_POPUP_ENTRY: cmd_entry = cmd_entry {
    name: "display-popup",
    alias: Some("popup"),

    args: args_parse::new("Bb:Cc:d:e:Eh:kNs:S:t:T:w:x:y:", 0, -1, None),
    usage: "[-BCEkN] [-b border-lines] [-c target-client] [-d start-directory] [-e environment] [-h height] [-s style] [-S border-style] [-t target-pane] [-T title] [-w width] [-x position] [-y position] [shell-command [argument ...]]",
    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),

    flags: cmd_flag::CMD_AFTERHOOK.union(cmd_flag::CMD_CLIENT_CFLAG),
    exec: CmdExec::Old(cmd_display_popup_exec),
    source: cmd_entry_flag::zeroed(),
};

/// The arguments are items of three: a name, a key and a command, which
/// may be a command block. An empty name is a separator, which has no key
/// or command.
fn cmd_display_menu_args_parse(args: CmdArgs<'_>, idx: u32) -> args_parse_type {
    let mut i: u32 = 0;

    let mut type_;
    loop {
        type_ = args_parse_type::ARGS_PARSE_STRING;
        if i == idx {
            break;
        }

        // Names are strings (their type is checked), never command blocks.
        if args.string(i as usize).is_some_and(<[u8]>::is_empty) {
            i += 1;
            continue;
        }
        i += 1;

        type_ = args_parse_type::ARGS_PARSE_STRING;
        if i == idx {
            break;
        }
        i += 1;

        type_ = args_parse_type::ARGS_PARSE_COMMANDS_OR_STRING;
        if i == idx {
            break;
        }
        i += 1;
    }
    type_
}

unsafe fn cmd_display_menu_get_position(
    tc: *mut client,
    item: *mut cmdq_item,
    args: *mut args,
    px: *mut u32,
    py: *mut u32,
    w: u32,
    h: u32,
) -> i32 {
    unsafe {
        let tty = &raw mut (*tc).tty;
        let target = cmdq_get_target(item);
        let event = cmdq_get_event(item);
        let s = client_get_session(tc);
        let wl = (*target).wl;
        let wp = (*target).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        let mut ox: u32 = 0;
        let mut oy: u32 = 0;
        let mut sx: u32 = 0;
        let mut sy: u32 = 0;

        // Work out the position from the -x and -y arguments. This is the
        // bottom-left position.

        // If the popup is too big, stop now.
        if w > (*tty).state.sx || h > (*tty).state.sy {
            return 0;
        }

        // Create format with mouse position if any.
        let ft = format_create_from_target(item);
        if (*event).m.valid {
            format_add!(ft, "popup_mouse_x", "{}", (*event).m.report.x);
            format_add!(ft, "popup_mouse_y", "{}", (*event).m.report.y);
        }

        // If there are any status lines, add this window position and the
        // status line position.
        let mut top = status_at_line(tc);
        if top != -1 {
            let lines = status_line_size(tc);
            if top == 0 {
                top = lines as i32;
            } else {
                top = 0;
            }
            let position = options_get_number___::<i64>(&*(*s).options, "status-position");

            // The line and column of this window's range on the status
            // lines, if it has one.
            let idx = winlink_of(wl).idx as u32;
            let found = (0..lines).find_map(|line| {
                (*tc).status.entries()[line as usize]
                    .ranges()
                    .iter()
                    .find(|sr| sr.kind == RangeType::Window && sr.argument == idx)
                    .map(|sr| (line, sr.start))
            });

            if let Some((line, start)) = found {
                format_add!(ft, "popup_window_status_line_x", "{}", start);
                if position == 0 {
                    format_add!(ft, "popup_window_status_line_y", "{}", line + 1 + h,);
                } else {
                    format_add!(
                        ft,
                        "popup_window_status_line_y",
                        "{}",
                        (*tty).state.sy - lines + line,
                    );
                }
            }

            if position == 0 {
                format_add!(ft, "popup_status_line_y", "{}", lines + h,);
            } else {
                format_add!(ft, "popup_status_line_y", "{}", (*tty).state.sy - lines,);
            }
        } else {
            top = 0;
        }

        // Popup width and height.
        format_add!(ft, "popup_width", "{w}");
        format_add!(ft, "popup_height", "{h}");

        // Position so popup is in the centre.
        let mut n: c_long = ((*tty).state.sx - 1) as c_long / 2 - w as c_long / 2;
        if n < 0 {
            format_add!(ft, "popup_centre_x", "0");
        } else {
            format_add!(ft, "popup_centre_x", "{n}");
        }
        n = (((*tty).state.sy - 1) / 2 + h / 2) as i64;
        if n >= (*tty).state.sy as i64 {
            format_add!(ft, "popup_centre_y", "{}", (*tty).state.sy - h,);
        } else {
            format_add!(ft, "popup_centre_y", "{n}");
        }

        // Position of popup relative to mouse.
        if (*event).m.valid {
            n = (*event).m.report.x as c_long - w as c_long / 2;
            if n < 0 {
                format_add!(ft, "popup_mouse_centre_x", "0");
            } else {
                format_add!(ft, "popup_mouse_centre_x", "{n}");
            }
            // C subtracts in unsigned arithmetic, which wraps when the
            // mouse is nearer the top than half the menu, and the result
            // then counts as past the bottom.
            n = i64::from((*event).m.report.y.wrapping_sub(h / 2));
            if n + h as c_long >= (*tty).state.sy as i64 {
                format_add!(ft, "popup_mouse_centre_y", "{}", (*tty).state.sy - h,);
            } else {
                format_add!(ft, "popup_mouse_centre_y", "{n}");
            }
            n = (*event).m.report.y as c_long + h as c_long;
            if n >= (*tty).state.sy as c_long {
                format_add!(ft, "popup_mouse_top", "{}", (*tty).state.sy - 1,);
            } else {
                format_add!(ft, "popup_mouse_top", "{n}");
            }
            // As above: wraps in C, and is printed as it is.
            n = c_long::from((*event).m.report.y.wrapping_sub(h));
            if n < 0 {
                format_add!(ft, "popup_mouse_bottom", "0");
            } else {
                format_add!(ft, "popup_mouse_bottom", "{n}");
            }
        }

        // Position in pane.
        tty_window_offset(
            &raw mut (*tc).tty,
            &raw mut ox,
            &raw mut oy,
            &raw mut sx,
            &raw mut sy,
        );
        n = top as i64 + (*wp).yoff as i64 - oy as i64 + h as i64;
        if n >= (*tty).state.sy as i64 {
            format_add!(ft, "popup_pane_top", "{}", (*tty).state.sy - h,);
        } else {
            format_add!(ft, "popup_pane_top", "{n}");
        }
        format_add!(
            ft,
            "popup_pane_bottom",
            "{}",
            top + (*wp).yoff as i32 + (*wp).sy as i32 - oy as i32,
        );
        format_add!(ft, "popup_pane_left", "{}", (*wp).xoff.wrapping_sub(ox));
        n = (*wp).xoff as c_long + (*wp).sx as i64 - ox as i64 - w as i64;
        if n < 0 {
            format_add!(ft, "popup_pane_right", "0");
        } else {
            format_add!(ft, "popup_pane_right", "{n}");
        }

        // Expand horizontal position.
        let mut xp = args_get_(args, 'x');
        if xp.is_null() || streq_(xp, "C") {
            xp = c!("#{popup_centre_x}");
        } else if streq_(xp, "R") {
            xp = c!("#{popup_pane_right}");
        } else if streq_(xp, "P") {
            xp = c!("#{popup_pane_left}");
        } else if streq_(xp, "M") {
            xp = c!("#{popup_mouse_centre_x}");
        } else if streq_(xp, "W") {
            xp = c!("#{popup_window_status_line_x}");
        }
        let p = format_expand(ft, xp);
        n = strtol(p, null_mut(), 10);
        if n + w as i64 >= (*tty).state.sx as i64 {
            n = (*tty).state.sx as i64 - w as i64;
        } else if n < 0 {
            n = 0;
        }
        *px = n as u32;
        log_debug!(
            "{}: -x: {} = {} = {} (-w {})",
            "cmd_display_menu_get_position",
            _s(xp),
            _s(p),
            *px,
            w,
        );
        free_(p);

        // Expand vertical position
        let mut yp = args_get_(args, 'y');
        if yp.is_null() || streq_(yp, "C") {
            yp = c!("#{popup_centre_y}");
        } else if streq_(yp, "P") {
            yp = c!("#{popup_pane_bottom}");
        } else if streq_(yp, "M") {
            yp = c!("#{popup_mouse_top}");
        } else if streq_(yp, "S") {
            yp = c!("#{popup_status_line_y}");
        } else if streq_(yp, "W") {
            yp = c!("#{popup_window_status_line_y}");
        }
        let p = format_expand(ft, yp);
        n = strtol(p, null_mut(), 10);
        if n < h as i64 {
            n = 0;
        } else {
            n -= h as i64;
        }
        if n + h as i64 >= (*tty).state.sy as i64 {
            n = (*tty).state.sy as i64 - h as i64;
        } else if n < 0 {
            n = 0;
        }
        *py = n as u32;
        log_debug!(
            "{}: -y: {} = {} = {} (-h {})",
            "cmd_display_menu_get_position",
            _s(yp),
            _s(p),
            *py,
            h,
        );
        free_(p);

        format_free(ft);
        1
    }
}

/// Where a menu of `w` by `h` cells goes in the target's window, from
/// -x and -y (`cmd_display_menu_get_menu_pos`). The positions are
/// formats with popup_* values in window coordinates (the mouse and the
/// status line through the client's view of the window). -y gives the
/// bottom of the menu. The menu is kept in the window.
///
/// # Safety
/// `tc` must be a valid client with a session, `item` a valid queue item
/// with a target pane and `args` its arguments.
unsafe fn cmd_display_menu_get_menu_pos(
    tc: *mut client,
    item: *mut cmdq_item,
    args: *mut args,
    w: u32,
    h: u32,
) -> (u32, u32) {
    unsafe {
        let target = cmdq_get_target(item);
        let event = cmdq_get_event(item);
        let s = client_get_session(tc);
        let wl = (*target).wl;
        let window = (*target).w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
        let wp = (*target).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        let (wsx, wsy) = (i64::from((*window).sx), i64::from((*window).sy));
        let (w, h) = (i64::from(w), i64::from(h));

        let max_x = (wsx - w).max(0);
        let max_y = (wsy - h).max(0);

        let (mut ox, mut oy, mut sx, mut sy) = (0, 0, 0, 0);
        tty_window_offset(&raw mut (*tc).tty, &mut ox, &mut oy, &mut sx, &mut sy);
        let (ox, oy, sy) = (i64::from(ox), i64::from(oy), i64::from(sy));

        let ft = format_create_from_target(item);
        let m = &(*event).m;
        let (mut mouse_x, mut mouse_y) = (0i64, 0i64);
        if m.valid {
            mouse_x = i64::from(m.report.x) + ox;
            mouse_y = if m.statusat == 0 {
                if m.report.y >= m.statuslines {
                    i64::from(m.report.y - m.statuslines) + oy
                } else {
                    oy
                }
            } else if m.statusat > 0 && m.report.y >= m.statusat as u32 {
                oy + sy - 1
            } else {
                i64::from(m.report.y) + oy
            };
            format_add!(ft, "popup_mouse_x", "{mouse_x}");
            format_add!(ft, "popup_mouse_y", "{mouse_y}");
        }

        format_add!(ft, "popup_last_x", "{}", (*window).menu_last_px);
        format_add!(ft, "popup_last_y", "{}", i64::from((*window).menu_last_py) + h);

        let lines = status_line_size(tc);
        let position = options_get_number___::<i64>(&*(*s).options, "status-position");
        if status_at_line(tc) != -1 && lines != 0 {
            let idx = wl.map(|wl| winlink_of(Some(wl)).idx as u32);
            let start = (0..lines as usize).find_map(|line| {
                (*tc).status.entries()[line]
                    .ranges()
                    .iter()
                    .find(|sr| sr.kind == RangeType::Window && Some(sr.argument) == idx)
                    .map(|sr| sr.start)
            });
            if let Some(start) = start {
                format_add!(ft, "popup_window_status_line_x", "{}", i64::from(start) + ox);
                if position == 0 {
                    format_add!(ft, "popup_window_status_line_y", "{h}");
                } else {
                    format_add!(ft, "popup_window_status_line_y", "{wsy}");
                }
            }
            if position == 0 {
                format_add!(ft, "popup_status_line_y", "{h}");
            } else {
                format_add!(ft, "popup_status_line_y", "{wsy}");
            }
        }

        format_add!(ft, "popup_width", "{w}");
        format_add!(ft, "popup_height", "{h}");

        let n = (wsx - 1) / 2 - w / 2;
        format_add!(ft, "popup_centre_x", "{}", n.max(0));
        let n = (wsy - 1) / 2 + h / 2;
        format_add!(ft, "popup_centre_y", "{}", if n >= wsy { max_y } else { n });

        if m.valid {
            let n = mouse_x - w / 2;
            format_add!(ft, "popup_mouse_centre_x", "{}", n.max(0));
            let n = mouse_y - h / 2;
            format_add!(ft, "popup_mouse_centre_y", "{}", if n + h >= wsy { max_y } else { n });
            let n = mouse_y + h;
            format_add!(ft, "popup_mouse_top", "{}", if n >= wsy { wsy - 1 } else { n });
            let n = mouse_y - h;
            format_add!(ft, "popup_mouse_bottom", "{}", n.max(0));
        }

        let (xoff, yoff) = (i64::from((*wp).xoff), i64::from((*wp).yoff));
        let n = yoff + h;
        format_add!(ft, "popup_pane_top", "{}", if n >= wsy { max_y } else { n });
        format_add!(ft, "popup_pane_bottom", "{}", yoff + i64::from((*wp).sy));
        format_add!(ft, "popup_pane_left", "{xoff}");
        format_add!(ft, "popup_pane_right", "{}", (xoff + i64::from((*wp).sx) - w).max(0));

        let xp = match args_get_(args, 'x') {
            xp if xp.is_null() || streq_(xp, "C") => c!("#{popup_centre_x}"),
            xp if streq_(xp, "R") => c!("#{popup_pane_right}"),
            xp if streq_(xp, "P") => c!("#{popup_pane_left}"),
            xp if streq_(xp, "M") => c!("#{popup_mouse_centre_x}"),
            xp if streq_(xp, "L") => c!("#{popup_last_x}"),
            xp if streq_(xp, "W") => c!("#{popup_window_status_line_x}"),
            xp => xp,
        };
        let p = format_expand(ft, xp);
        let px = strtol(p, null_mut(), 10).max(0).min(max_x);
        log_debug!("cmd_display_menu_get_menu_pos: -x: {} = {} = {} (-w {})", _s(xp), _s(p), px, w);
        free_(p);

        let yp = match args_get_(args, 'y') {
            yp if yp.is_null() || streq_(yp, "C") => c!("#{popup_centre_y}"),
            yp if streq_(yp, "P") => c!("#{popup_pane_bottom}"),
            yp if streq_(yp, "M") => c!("#{popup_mouse_top}"),
            yp if streq_(yp, "L") => c!("#{popup_last_y}"),
            yp if streq_(yp, "S") => c!("#{popup_status_line_y}"),
            yp if streq_(yp, "W") => c!("#{popup_window_status_line_y}"),
            yp => yp,
        };
        let p = format_expand(ft, yp);
        let n = strtol(p, null_mut(), 10);
        let py = if n < h { 0 } else { n - h }.min(max_y);
        log_debug!("cmd_display_menu_get_menu_pos: -y: {} = {} = {} (-h {})", _s(yp), _s(p), py, h);
        free_(p);

        format_free(ft);
        (px as u32, py as u32)
    }
}

unsafe fn cmd_display_menu_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    unsafe {
        let args = cmd_get_args(self_);
        let target = cmdq_get_target(item);
        let event = cmdq_get_event(item);
        let tc = cmdq_get_target_client(item);

        let style = args_get_(args, 's');
        let border_style = args_get_(args, 'S');
        let selected_style = args_get_(args, 'H');
        let mut lines = box_lines::BOX_LINES_DEFAULT;

        let mut flags = menu_flags::empty();
        let mut starting_choice: i32 = 0;
        let count = args_count(args);
        let o = (*winlink_window(session_curw_id((*target).s))).options;

        if args_has(args, 'C') {
            if streq_(args_get(args, b'C'), "-") {
                starting_choice = -1;
            } else {
                starting_choice = match args_strtonum(args, b'C', 0, u32::MAX as i64) {
                    Ok(v) => v as i32,
                    Err(cause) => {
                        cmdq_error!(item, "starting choice {}", cause);
                        return cmd_retval::CMD_RETURN_ERROR;
                    }
                };
            }
        }

        let title = if args_has(args, 'T') {
            format_single_from_target(item, args_get(args, b'T'))
        } else {
            xstrdup__("")
        };
        let mut menu = menu_create(cstr_to_str(title));
        free_(title);

        let mut i: u32 = 0;
        while i != count {
            let name = args_string(args, i);
            i += 1;
            if *name == b'\0' {
                menu_add_item(&mut menu, None, item, tc, target);
                continue;
            }

            if count - i < 2 {
                cmdq_error!(item, "not enough arguments");
                    return cmd_retval::CMD_RETURN_ERROR;
            }
            let key = args_string(args, i);
            i += 1;

            let menu_item: menu_item = menu_item {
                name: Cow::Borrowed(cstr_to_str::<'static>(name)),
                key: key_string_lookup_string(key),
                command: SyncCharPtr::from_ptr(args_string(args, i)),
            };
            i += 1;

            menu_add_item(&mut menu, Some(&menu_item), item, tc, target);
        }
        if menu.items.is_empty() {
            return cmd_retval::CMD_RETURN_NORMAL;
        }
        let (px, py) = cmd_display_menu_get_menu_pos(tc, item, args, menu.width + 4, menu.items.len() as u32 + 2);

        let value = args_get_(args, 'b');
        if !value.is_null() {
            let oe = options_get(&mut *o, "menu-border-lines");
            // Use the parsed value as the menu border lines, as C tmux does.
            match options_find_choice(options_table_entry(oe), value) {
                Ok(v) => lines = box_lines::try_from(v).unwrap_or(box_lines::BOX_LINES_DEFAULT),
                Err(cause) => {
                    cmdq_error!(item, "menu-border-lines {}", cause.to_str().unwrap());
                    // Free the menu on an invalid value (upstream 8c7278b5).
                            return cmd_retval::CMD_RETURN_ERROR;
                }
            }
        }

        if args_has(args, 'O') {
            flags |= menu_flags::MENU_STAYOPEN;
        }
        if !(*event).m.valid && !args_has(args, 'M') {
            flags |= menu_flags::MENU_NOMOUSE;
        }
        // The menu belongs to the window and runs its command itself, so
        // nothing waits for it. A menu that does not open is not an
        // error (3.8), it has no data to free.
        let _opened = menu_display(
            menu,
            flags,
            starting_choice,
            item,
            px,
            py,
            tc,
            lines,
            style,
            selected_style,
            border_style,
            target,
            None,
            null_mut(),
        );
        cmd_retval::CMD_RETURN_NORMAL
    }
}

/// display-popup: opens a popup with a program on the target client, or
/// changes the popup open there (3.8).
unsafe fn cmd_display_popup_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    unsafe {
        let args = cmd_get_args(self_);
        let target = cmdq_get_target(item);
        let s = (*target).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let tc = cmdq_get_target_client(item);
        let tty = &raw mut (*tc).tty;
        let style = args_get(args, b's');
        let border_style = args_get(args, b'S');
        let modify = popup_present(tc);
        let mut argc = 0;
        let mut argv = null_mut();
        let mut lines = box_lines::BOX_LINES_DEFAULT as i32;
        let (mut px, mut py, mut w, mut h) = (0, 0, 0, 0);
        let count = args_count(args);
        let mut env: Option<Environ> = None;
        let mut cwd = null_mut();
        let mut shellcmd = null();
        let o = (*winlink_window((*s).curw_id())).options;

        if args_has(args, 'C') {
            server_client_clear_overlay(tc);
            return cmd_retval::CMD_RETURN_NORMAL;
        }
        if (*tc).flags.intersects(client_flag::CONTROL) {
            return cmd_retval::CMD_RETURN_NORMAL;
        }
        if !modify && (*tc).overlay.is_some() {
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        if !modify {
            h = (*tty).state.sy / 2;
            if args_has(args, 'h') {
                h = match args_percentage(args, b'h', 1, (*tty).state.sy as i64, (*tty).state.sy as i64) {
                    Ok(v) => v as u32,
                    Err(cause) => {
                        cmdq_error!(item, "height {}", cause);
                        return cmd_retval::CMD_RETURN_ERROR;
                    }
                };
            }

            w = (*tty).state.sx / 2;
            if args_has(args, 'w') {
                w = match args_percentage(args, b'w', 1, (*tty).state.sx as i64, (*tty).state.sx as i64) {
                    Ok(v) => v as u32,
                    Err(cause) => {
                        cmdq_error!(item, "width {}", cause);
                        return cmd_retval::CMD_RETURN_ERROR;
                    }
                };
            }

            w = w.min((*tty).state.sx);
            h = h.min((*tty).state.sy);
            if cmd_display_menu_get_position(tc, item, args, &raw mut px, &raw mut py, w, h) == 0 {
                return cmd_retval::CMD_RETURN_NORMAL;
            }

            let value = args_get(args, b'd');
            cwd = if !value.is_null() {
                format_single_from_target(item, value)
            } else {
                let p = server_client_get_cwd(tc, s);
                let pc = std::ffi::CString::new(p.to_string_lossy().as_bytes()).unwrap_or_default();
                xstrdup(pc.as_ptr().cast()).as_ptr()
            };
            if count == 0 {
                shellcmd = options_get_string_((*s).options, "default-command");
            } else if count == 1 {
                shellcmd = args_string(args, 0);
            }
            if count <= 1 && (shellcmd.is_null() || *shellcmd == b'\0') {
                shellcmd = null_mut();
                let mut shell = options_get_string_((*s).options, "default-shell");
                if !checkshell_(shell) {
                    shell = _PATH_BSHELL;
                }
                cmd_append_argv(&raw mut argc, &raw mut argv, shell);
            } else {
                args_to_vector(args, &raw mut argc, &raw mut argv);
            }

            if args_has(args, 'e') {
                let mut e = Environ::new();
                for av in args_flag_values(args, b'e') {
                    if let args_value::String { string } = av {
                        e.put(string.as_bytes(), EnvironFlags::empty());
                    }
                }
                env = Some(e);
            }
        }

        let free_all = |argc, argv, cwd, title| {
            cmd_free_argv(argc, argv);
            free_(cwd);
            free_(title);
        };

        let value = args_get(args, b'b');
        if args_has(args, 'B') {
            lines = box_lines::BOX_LINES_NONE as i32;
        } else if !value.is_null() {
            let oe = options_get(&mut *o, "popup-border-lines");
            lines = match options_find_choice(options_table_entry(oe), value) {
                Ok(ok) => ok,
                Err(cause) => {
                    cmdq_error!(item, "popup-border-lines {}", cause.to_str().unwrap());
                    free_all(argc, argv, cwd, null_mut::<u8>());
                    return cmd_retval::CMD_RETURN_ERROR;
                }
            };
        }
        let lines = box_lines::try_from(lines).unwrap();

        // Without -T an open popup's title is cleared, as in 3.8.
        let title = if args_has(args, 'T') {
            format_single_from_target(item, args_get(args, b'T'))
        } else {
            xstrdup_(c"").as_ptr()
        };

        // A new popup starts with no flags, an open one keeps its own
        // unless -N or a flag is given.
        let mut flags = (args_has(args, 'N') || !modify).then(popup_flag::empty);
        if args_has_count(args, b'E') > 1 {
            flags = Some(flags.unwrap_or_default() | popup_flag::POPUP_CLOSEEXITZERO);
        } else if args_has(args, 'E') {
            flags = Some(flags.unwrap_or_default() | popup_flag::POPUP_CLOSEEXIT);
        }
        if args_has(args, 'k') {
            flags = Some(flags.unwrap_or_default() | popup_flag::POPUP_CLOSEANYKEY);
        }

        if modify {
            popup_modify(tc, title, style, border_style, lines, flags);
            free_all(argc, argv, cwd, title);
            return cmd_retval::CMD_RETURN_NORMAL;
        }
        let failed = popup_display(
            flags.unwrap_or_default(),
            lines,
            item,
            px,
            py,
            w,
            h,
            env.as_ref(),
            shellcmd,
            argc,
            argv,
            cwd,
            title,
            tc,
            s,
            style,
            border_style,
            None,
            null_mut(),
        ) != 0;
        free_all(argc, argv, cwd, title);
        if failed {
            return cmd_retval::CMD_RETURN_NORMAL;
        }
        cmd_retval::CMD_RETURN_WAIT
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_::context::testing::args;

    fn kinds(values: &[&str]) -> Vec<bool> {
        let t = args(&[], values);
        (0..=values.len() as u32)
            .map(|i| {
                matches!(
                    cmd_display_menu_args_parse(CmdArgs::new(&t), i),
                    args_parse_type::ARGS_PARSE_COMMANDS_OR_STRING
                )
            })
            .collect()
    }

    #[test]
    fn every_third_argument_is_a_command() {
        // Name, key, command, then the next name.
        assert_eq!(kinds(&["a", "x", "cmd"]), [false, false, true, false]);
        // An empty name is a separator without key or command.
        assert_eq!(kinds(&["", "a", "x"]), [false, false, false, true]);
    }
}
