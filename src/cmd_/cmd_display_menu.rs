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
use tmux_compat::strtonum_;

use crate::cmd_::context::{CmdArgs, CmdCtx, CmdFlow, CmdResult, FormatScope, FormatValue};
use crate::cmd_::overlay_op::{MenuOpen, OverlayOp};
use crate::format_draw_::format_width;
use crate::key_string::key_string_lookup_name;
use crate::menu_::{Menu, menu_flags};
use crate::options_::{OPTION_TABLE, OptionId, option_id};
use crate::placement::{self, Placed};
use crate::options_::{options_find_choice, options_get, options_get_string_, options_table_entry};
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
    exec: CmdExec::Ctx(cmd_display_menu_exec),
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
/// As [`crate::overlay_ops::place_view`], and `args` the item's arguments.
unsafe fn cmd_display_menu_get_position(
    tc: *mut client,
    item: *mut cmdq_item,
    args: *mut args,
    w: u32,
    h: u32,
) -> Option<(u32, u32)> {
    unsafe {
        let view = crate::overlay_ops::place_view(tc, item);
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

/// display-menu's errors, with C's messages.
#[derive(Debug, thiserror::Error)]
enum MenuError {
    #[error("starting choice {0}")]
    StartingChoice(String),
    #[error("not enough arguments")]
    NotEnoughArguments,
    #[error("menu-border-lines {0}")]
    BorderLines(String),
}

/// `template` expanded for the target with the popup_* `values` added.
fn expand_place(ctx: &mut CmdCtx<'_>, values: &[placement::Value], template: &[u8]) -> Vec<u8> {
    let values: Vec<(&str, FormatValue)> = values
        .iter()
        .map(|(name, value)| (*name, FormatValue::Bytes(value.clone().into_bytes())))
        .collect();
    ctx.host()
        .expand(&FormatScope::Target, &values, None, template)
        .unwrap_or_default()
}

/// The box lines that `value` of -b names, as the choices of `option`.
fn border_lines(option: OptionId, value: &[u8]) -> Result<box_lines, String> {
    let entry = OPTION_TABLE.entry(option);
    let n = entry
        .find_choice(&String::from_utf8_lossy(value))
        .map_err(|e| e.to_string())?;
    Ok(box_lines::try_from(n as i32).unwrap_or(box_lines::BOX_LINES_DEFAULT))
}

/// display-menu: a menu of the items in the arguments (a name, a key and
/// a command each, an empty name for a separator) in the target's
/// window, for the target client. It belongs to the window and runs the
/// chosen command itself, so the command returns at once.
fn cmd_display_menu_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let Some(tc) = ctx.target_client() else {
        debug_assert!(false, "display-menu without a target client");
        return Ok(CmdFlow::Done);
    };

    let mut starting_choice = 0;
    if let Some(choice) = args.get('C') {
        if choice == b"-" {
            starting_choice = -1;
        } else {
            let text = std::str::from_utf8(choice).unwrap_or("");
            let n = strtonum_(text, 0, i64::from(u32::MAX))
                .map_err(|cause| MenuError::StartingChoice(cause.to_string_lossy().into_owned()))?;
            // C keeps the number in an int.
            starting_choice = n as u32 as i32;
        }
    }

    let title = match args.get('T') {
        Some(title) => ctx.expand_target(title),
        None => Vec::new(),
    };
    let title = String::from_utf8_lossy(&title).into_owned();
    let width = format_width(&title);
    let mut menu = Menu::new(title, width);

    let Some(view) = ctx.host().place_view() else {
        return Ok(CmdFlow::Done);
    };
    let count = args.count();
    let mut i = 0;
    while i != count {
        let name = args.string(i).unwrap_or_default();
        i += 1;
        if name.is_empty() {
            menu.add_line();
            continue;
        }
        if count - i < 2 {
            return Err(MenuError::NotEnoughArguments.into());
        }
        let key = key_string_lookup_name(args.string(i).unwrap_or_default());
        let command = args.string(i + 1).unwrap_or_default();
        i += 2;

        // The command is expanded only for a name that is not empty.
        let name = ctx.expand_target(name);
        if name.is_empty() {
            continue;
        }
        let command = ctx.expand_target(command);
        menu.add_expanded(&name, key, Some(&command), view.term.0);
    }
    if menu.items.is_empty() {
        return Ok(CmdFlow::Done);
    }

    let (w, h) = menu.size();
    let values = placement::menu_values(&view, w, h);
    let x = expand_place(ctx, &values, &placement::template(Placed::Menu, true, args.get('x')));
    let y = expand_place(ctx, &values, &placement::template(Placed::Menu, false, args.get('y')));
    let at = placement::menu_place(view.window, w, h, &x, &y);

    let lines = match args.get('b') {
        Some(value) => border_lines(option_id!("menu-border-lines"), value).map_err(MenuError::BorderLines)?,
        None => box_lines::BOX_LINES_DEFAULT,
    };

    let mut flags = menu_flags::empty();
    if args.has('O') {
        flags |= menu_flags::MENU_STAYOPEN;
    }
    if view.mouse.is_none() && !args.has('M') {
        flags |= menu_flags::MENU_NOMOUSE;
    }
    let style = |flag| args.get(flag).map(<[u8]>::to_vec);
    ctx.overlay_op(OverlayOp::Menu(MenuOpen {
        client: tc.id,
        menu,
        flags,
        starting_choice,
        at,
        lines,
        style: style('s'),
        selected_style: style('H'),
        border_style: style('S'),
    }));
    Ok(CmdFlow::Done)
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

#[cfg(test)]
mod menu_tests {
    use super::*;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd_::context::ClientInfo;
    use crate::cmd_::overlay_op::testing::overlay_ops;
    use crate::placement::{MousePlace, PlaceView};
    use crate::ClientId;

    fn view() -> PlaceView {
        PlaceView {
            term: (40, 12),
            view: (0, 0, 40, 12),
            window: (40, 12),
            pane: (0, 0, 40, 12),
            ..PlaceView::default()
        }
    }

    /// Runs display-menu with `flags` and `values` for client 2, with
    /// `view` as what placing reads.
    fn run(flags: &[(char, Option<&str>)], values: &[&str], view: Option<PlaceView>) -> (Result<(), String>, Vec<OverlayOp>) {
        let a = args(flags, values);
        let mut p = parts();
        p.target_client = Some(ClientInfo {
            id: ClientId(2),
            attached: true,
            control: false,
            read_only: false,
        });
        let host = TestHost {
            plain: true,
            place_view: view,
            ..TestHost::default()
        };
        let mut c = ctx_with(&a, p, host);
        let result = cmd_display_menu_exec(&mut c).map(|_| ()).map_err(|e| e.to_string());
        (result, overlay_ops(&mut c))
    }

    #[test]
    fn a_menu_of_items_and_a_separator() {
        let (result, ops) = run(
            &[('T', Some("title")), ('x', Some("3")), ('y', Some("9")), ('O', None)],
            &["one", "a", "run one", "", "two", "b", "run two"],
            Some(view()),
        );
        assert_eq!(result, Ok(()));
        let [OverlayOp::Menu(open)] = &ops[..] else { panic!("{ops:?}") };
        assert_eq!(open.client, ClientId(2));
        assert_eq!(open.menu.title, "title");
        let names: Vec<&str> = open.menu.items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["one#[default] #[align=right](a)", "", "two#[default] #[align=right](b)"]);
        assert_eq!(open.menu.items[2].command.as_deref(), Some("run two"));
        // A menu 11 wide and 5 high whose bottom is at line 9.
        assert_eq!(open.at, (3, 4));
        assert_eq!(open.flags, menu_flags::MENU_STAYOPEN | menu_flags::MENU_NOMOUSE);
        assert_eq!(open.starting_choice, 0);
        assert_eq!(open.lines, box_lines::BOX_LINES_DEFAULT);
    }

    #[test]
    fn with_a_mouse_event_the_menu_takes_the_mouse() {
        let view = PlaceView {
            mouse: Some(MousePlace::default()),
            ..view()
        };
        let (_, ops) = run(&[], &["one", "a", "x"], Some(view));
        let [OverlayOp::Menu(open)] = &ops[..] else { panic!("{ops:?}") };
        assert_eq!(open.flags, menu_flags::empty());
    }

    #[test]
    fn starting_choices() {
        let (_, ops) = run(&[('C', Some("-"))], &["one", "a", "x"], Some(view()));
        let [OverlayOp::Menu(open)] = &ops[..] else { panic!("{ops:?}") };
        assert_eq!(open.starting_choice, -1);
        let (result, ops) = run(&[('C', Some("x"))], &["one", "a", "x"], Some(view()));
        assert_eq!(result, Err("starting choice invalid".to_string()));
        assert!(ops.is_empty());
    }

    #[test]
    fn errors_and_menus_that_do_not_open() {
        let (result, _) = run(&[], &["one", "a"], Some(view()));
        assert_eq!(result, Err("not enough arguments".to_string()));
        let (result, ops) = run(&[('b', Some("bogus"))], &["one", "a", "x"], Some(view()));
        assert_eq!(result, Err("menu-border-lines unknown value: bogus".to_string()));
        assert!(ops.is_empty());
        // Only a separator: no menu and no error, -b is not looked at.
        let (result, ops) = run(&[('b', Some("bogus"))], &[""], Some(view()));
        assert_eq!((result, ops.len()), (Ok(()), 0));
        let (_, ops) = run(&[('b', Some("double"))], &["one", "a", "x"], Some(view()));
        let [OverlayOp::Menu(open)] = &ops[..] else { panic!("{ops:?}") };
        assert_eq!(open.lines, box_lines::BOX_LINES_DOUBLE);
    }
}
