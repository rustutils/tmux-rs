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
use crate::placement::{self, MousePlace, PlaceView, Placed, StatusPlace};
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

/// What placing a menu or popup for client `tc` reads, from the item's
/// target and event.
///
/// # Safety
/// `tc` must be a valid client with a session, `item` a valid queue item
/// with a target pane.
unsafe fn cmd_display_menu_place_view(tc: *mut client, item: *mut cmdq_item) -> PlaceView {
    unsafe {
        let target = cmdq_get_target(item);
        let event = cmdq_get_event(item);
        let s = client_get_session(tc);
        let window = (*target).w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
        let wp = (*target).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

        let at_line = status_at_line(tc);
        let status = (at_line != -1).then(|| {
            let lines = status_line_size(tc);
            let idx = (*target).wl.map(|wl| winlink_of(Some(wl)).idx as u32);
            let window_range = (0..lines).find_map(|line| {
                (*tc).status.entries()[line as usize]
                    .ranges()
                    .iter()
                    .find(|sr| sr.kind == RangeType::Window && Some(sr.argument) == idx)
                    .map(|sr| (line, sr.start))
            });
            StatusPlace {
                at_line,
                lines,
                top: options_get_number___::<i64>(&*(*s).options, "status-position") == 0,
                window_range,
            }
        });

        let (mut ox, mut oy, mut sx, mut sy) = (0, 0, 0, 0);
        tty_window_offset(&raw mut (*tc).tty, &mut ox, &mut oy, &mut sx, &mut sy);
        let m = &(*event).m;
        PlaceView {
            term: ((*tc).tty.state.sx, (*tc).tty.state.sy),
            status,
            view: (ox, oy, sx, sy),
            window: ((*window).sx, (*window).sy),
            pane: ((*wp).xoff, (*wp).yoff, (*wp).sx, (*wp).sy),
            mouse: m.valid.then_some(MousePlace {
                x: m.report.x,
                y: m.report.y,
                statusat: m.statusat,
                statuslines: m.statuslines,
            }),
            last_menu: ((*window).menu_last_px, (*window).menu_last_py),
        }
    }
}

/// `template` expanded for the item's target with the popup_* `values`
/// added.
///
/// # Safety
/// `item` must be a valid queue item.
unsafe fn cmd_display_menu_expand(item: *mut cmdq_item, values: &[placement::Value], template: &[u8]) -> Vec<u8> {
    unsafe {
        let ft = format_create_from_target(item);
        for (name, value) in values {
            format_add!(ft, name, "{value}");
        }
        let template = CString::new(template).unwrap_or_default();
        let p = format_expand(ft, template.as_ptr().cast());
        let out = CStr::from_ptr(p.cast()).to_bytes().to_vec();
        free_(p);
        format_free(ft);
        out
    }
}

/// Where a popup of `w` by `h` goes on client `tc`'s terminal, from -x
/// and -y (`cmd_display_menu_get_position`), or None when it does not
/// fit.
///
/// # Safety
/// As [`cmd_display_menu_place_view`], and `args` the item's arguments.
unsafe fn cmd_display_menu_get_position(
    tc: *mut client,
    item: *mut cmdq_item,
    args: *mut args,
    w: u32,
    h: u32,
) -> Option<(u32, u32)> {
    unsafe {
        let view = cmd_display_menu_place_view(tc, item);
        let values = placement::popup_values(&view, w, h)?;
        let arg = |flag| {
            let p = args_get_(args, flag);
            (!p.is_null()).then(|| CStr::from_ptr(p.cast()).to_bytes())
        };
        let x = cmd_display_menu_expand(item, &values, &placement::template(Placed::Popup, true, arg('x')));
        let y = cmd_display_menu_expand(item, &values, &placement::template(Placed::Popup, false, arg('y')));
        Some(placement::popup_place(view.term, w, h, &x, &y))
    }
}

/// Where a menu of `w` by `h` cells goes in the target's window, from
/// -x and -y (`cmd_display_menu_get_menu_pos`).
///
/// # Safety
/// As [`cmd_display_menu_place_view`], and `args` the item's arguments.
unsafe fn cmd_display_menu_get_menu_pos(
    tc: *mut client,
    item: *mut cmdq_item,
    args: *mut args,
    w: u32,
    h: u32,
) -> (u32, u32) {
    unsafe {
        let view = cmd_display_menu_place_view(tc, item);
        let values = placement::menu_values(&view, w, h);
        let arg = |flag| {
            let p = args_get_(args, flag);
            (!p.is_null()).then(|| CStr::from_ptr(p.cast()).to_bytes())
        };
        let x = cmd_display_menu_expand(item, &values, &placement::template(Placed::Menu, true, arg('x')));
        let y = cmd_display_menu_expand(item, &values, &placement::template(Placed::Menu, false, arg('y')));
        placement::menu_place(view.window, w, h, &x, &y)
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
            let Some(place) = cmd_display_menu_get_position(tc, item, args, w, h) else {
                return cmd_retval::CMD_RETURN_NORMAL;
            };
            (px, py) = place;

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
