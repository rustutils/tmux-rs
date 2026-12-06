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
//! display-menu and display-popup, converted to run in a [`CmdCtx`]
//! (run 51). Both build what they open as values: the menu with its
//! items expanded, the popup's place, size and program. Placing reads a
//! [`PlaceView`](crate::placement::PlaceView) the host answers.
//! `src/overlay_ops.rs` opens them. display-popup waits until its popup
//! closes (`WaitOn::Popup`).

#![forbid(unsafe_code)]

use tmux_compat::strtonum_;

use crate::cmd_::context::{CmdArgs, CmdCtx, CmdFlow, CmdResult, FormatScope, FormatValue};
use crate::cmd_::overlay_op::{MenuOpen, OverlayOp, OverlayState, PopupModify, PopupProgram, PopupSpec};
use crate::cmd_::wait::WaitOn;
use crate::popup::popup_flag;
use crate::format_draw_::format_width;
use crate::key_string::key_string_lookup_name;
use crate::menu_::{Menu, menu_flags};
use crate::options_::{OPTION_TABLE, OptionId, option_id};
use crate::placement::{self, Placed};
use crate::{
    CmdExec, args_parse, args_parse_type, box_lines, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag,
};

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
    exec: CmdExec::Ctx(cmd_display_popup_exec),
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

/// display-popup's errors, with C's messages.
#[derive(Debug, thiserror::Error)]
enum PopupError {
    #[error("height {0}")]
    Height(String),
    #[error("width {0}")]
    Width(String),
    #[error("popup-border-lines {0}")]
    BorderLines(String),
}

/// display-popup: opens a popup with a program on the target client and
/// waits until it closes, then gives a client that is not attached the
/// program's status. On a client with a popup open it changes that
/// popup instead (3.8), with -C it closes the client's overlay. A
/// control client gets none, a client with display-panes open neither.
fn cmd_display_popup_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let Some(tc) = ctx.target_client() else {
        debug_assert!(false, "display-popup without a target client");
        return Ok(CmdFlow::Done);
    };
    if args.has('C') {
        ctx.overlay_op(OverlayOp::Clear(tc.id));
        return Ok(CmdFlow::Done);
    }
    if tc.control {
        return Ok(CmdFlow::Done);
    }
    let overlay = ctx.host().client_overlay(tc.id);
    let modify = overlay == OverlayState::Popup;
    if !modify && overlay != OverlayState::None {
        return Ok(CmdFlow::Done);
    }

    // What only a new popup needs: its place and size, its program.
    let mut new = None;
    if !modify {
        let Some(view) = ctx.host().place_view() else {
            return Ok(CmdFlow::Done);
        };
        let (sx, sy) = view.term;
        let h = match args.percentage('h', 1, sy.into(), sy.into()) {
            Some(h) => h.map_err(PopupError::Height)? as u32,
            None => sy / 2,
        };
        let w = match args.percentage('w', 1, sx.into(), sx.into()) {
            Some(w) => w.map_err(PopupError::Width)? as u32,
            None => sx / 2,
        };
        let (w, h) = (w.min(sx), h.min(sy));
        let Some(values) = placement::popup_values(&view, w, h) else {
            return Ok(CmdFlow::Done);
        };
        let x = expand_place(ctx, &values, &placement::template(Placed::Popup, true, args.get('x')));
        let y = expand_place(ctx, &values, &placement::template(Placed::Popup, false, args.get('y')));
        let at = placement::popup_place(view.term, w, h, &x, &y);

        let cwd = args.get('d').map(|d| ctx.expand_target(d));
        let program = match args.count() {
            0 => PopupProgram::Default,
            1 => PopupProgram::Shell(args.string(0).unwrap_or_default().to_vec()),
            _ => PopupProgram::Argv(args.vector()),
        };
        let environment = args.has('e').then(|| args.values('e').map(<[u8]>::to_vec).collect());
        new = Some((at, (w, h), cwd, program, environment));
    }

    let lines = if args.has('B') {
        box_lines::BOX_LINES_NONE
    } else if let Some(value) = args.get('b') {
        border_lines(option_id!("popup-border-lines"), value).map_err(PopupError::BorderLines)?
    } else {
        box_lines::BOX_LINES_DEFAULT
    };

    // Without -T an open popup's title is cleared, as in 3.8.
    let title = match args.get('T') {
        Some(title) => ctx.expand_target(title),
        None => Vec::new(),
    };

    // A new popup starts with no flags, an open one keeps its own unless
    // -N or a flag is given.
    let mut flags = (args.has('N') || !modify).then(popup_flag::empty);
    if args.times('E') > 1 {
        flags = Some(flags.unwrap_or_default() | popup_flag::POPUP_CLOSEEXITZERO);
    } else if args.has('E') {
        flags = Some(flags.unwrap_or_default() | popup_flag::POPUP_CLOSEEXIT);
    }
    if args.has('k') {
        flags = Some(flags.unwrap_or_default() | popup_flag::POPUP_CLOSEANYKEY);
    }

    let style = |flag| args.get(flag).map(<[u8]>::to_vec);
    let Some((at, size, cwd, program, environment)) = new else {
        ctx.overlay_op(OverlayOp::ModifyPopup(PopupModify {
            client: tc.id,
            title,
            style: style('s'),
            border_style: style('S'),
            lines,
            flags,
        }));
        return Ok(CmdFlow::Done);
    };
    let popup = PopupSpec {
        client: tc.id,
        session: ctx.target_session().map(|s| s.id),
        flags: flags.unwrap_or_default(),
        lines,
        at,
        size,
        environment,
        program,
        cwd,
        title,
        style: style('s'),
        border_style: style('S'),
    };
    Ok(CmdFlow::Wait {
        on: WaitOn::Popup {
            popup,
            then: Box::new(|ctx, status| {
                ctx.set_client_retval(status);
                Ok(CmdFlow::Done)
            }),
        },
        background: false,
    })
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

#[cfg(test)]
mod popup_tests {
    use std::rc::Rc;

    use super::*;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd_::context::{ClientInfo, CmdEffect, SessionInfo};
    use crate::placement::PlaceView;
    use crate::{ClientId, SessionId};

    fn view() -> PlaceView {
        PlaceView {
            term: (40, 12),
            view: (0, 0, 40, 12),
            window: (40, 12),
            pane: (0, 0, 40, 12),
            ..PlaceView::default()
        }
    }

    /// What display-popup did: its result, its effects, and the popup it
    /// waits for.
    struct Run {
        result: Result<(), String>,
        effects: Vec<CmdEffect>,
        popup: Option<PopupSpec>,
    }

    fn run(flags: &[(char, Option<&str>)], values: &[&str], overlay: OverlayState, control: bool) -> Run {
        let a = args(flags, values);
        let mut p = parts();
        p.target_client = Some(ClientInfo {
            id: ClientId(2),
            attached: true,
            control,
            read_only: false,
        });
        p.target_session = Some(SessionInfo {
            id: SessionId(5),
            environ: Rc::default(),
        });
        let host = TestHost {
            plain: true,
            place_view: Some(view()),
            overlay: Some(overlay),
            ..TestHost::default()
        };
        let mut c = ctx_with(&a, p, host);
        let flow = cmd_display_popup_exec(&mut c);
        let effects = c.take_effects();
        let (result, popup) = match flow {
            Ok(CmdFlow::Wait {
                on: WaitOn::Popup { popup, .. },
                background: false,
            }) => (Ok(()), Some(popup)),
            Ok(_) => (Ok(()), None),
            Err(e) => (Err(e.to_string()), None),
        };
        Run { result, effects, popup }
    }

    #[test]
    fn a_new_popup_is_waited_for() {
        let r = run(
            &[('w', Some("50%")), ('h', Some("6")), ('x', Some("1")), ('y', Some("9")), ('T', Some("t")), ('E', None)],
            &["printf x"],
            OverlayState::None,
            false,
        );
        let popup = r.popup.expect("waits for a popup");
        assert_eq!(popup.client, ClientId(2));
        assert_eq!(popup.session, Some(SessionId(5)));
        assert_eq!((popup.at, popup.size), ((1, 3), (20, 6)));
        assert_eq!(popup.program, PopupProgram::Shell(b"printf x".to_vec()));
        assert_eq!(popup.flags, popup_flag::POPUP_CLOSEEXIT);
        assert_eq!(popup.title, b"t");
        assert_eq!((popup.cwd, popup.environment), (None, None));
        assert!(r.effects.is_empty());
    }

    #[test]
    fn programs_directory_and_environment() {
        let r = run(&[('d', Some("/tmp")), ('e', Some("A=1"))], &[], OverlayState::None, false);
        let popup = r.popup.unwrap();
        assert_eq!(popup.program, PopupProgram::Default);
        assert_eq!(popup.cwd.as_deref(), Some(&b"/tmp"[..]));
        assert_eq!(popup.environment, Some(vec![b"A=1".to_vec()]));
        let r = run(&[], &["ls", "-l"], OverlayState::None, false);
        assert_eq!(r.popup.unwrap().program, PopupProgram::Argv(vec![b"ls".to_vec(), b"-l".to_vec()]));
    }

    #[test]
    fn an_open_popup_is_changed() {
        let r = run(&[('S', Some("fg=red")), ('k', None)], &["printf x"], OverlayState::Popup, false);
        assert!(r.popup.is_none());
        let [CmdEffect::Overlay(OverlayOp::ModifyPopup(modify))] = &r.effects[..] else { panic!() };
        assert_eq!(modify.flags, Some(popup_flag::POPUP_CLOSEANYKEY));
        assert_eq!(modify.border_style.as_deref(), Some(&b"fg=red"[..]));
        // Without a flag it keeps its own, -N sets them to none.
        let r = run(&[], &[], OverlayState::Popup, false);
        let [CmdEffect::Overlay(OverlayOp::ModifyPopup(modify))] = &r.effects[..] else { panic!() };
        assert_eq!(modify.flags, None);
        let r = run(&[('N', None)], &[], OverlayState::Popup, false);
        let [CmdEffect::Overlay(OverlayOp::ModifyPopup(modify))] = &r.effects[..] else { panic!() };
        assert_eq!(modify.flags, Some(popup_flag::empty()));
    }

    #[test]
    fn what_opens_nothing() {
        // -C closes whatever is open.
        let r = run(&[('C', None)], &[], OverlayState::Other, false);
        assert!(matches!(&r.effects[..], [CmdEffect::Overlay(OverlayOp::Clear(ClientId(2)))]));
        // A control client, display-panes open.
        for (overlay, control) in [(OverlayState::None, true), (OverlayState::Other, false)] {
            let r = run(&[], &["x"], overlay, control);
            assert_eq!((r.result, r.popup, r.effects.len()), (Ok(()), None, 0));
        }
    }

    #[test]
    fn errors_of_sizes_and_lines() {
        let r = run(&[('w', Some("0"))], &[], OverlayState::None, false);
        assert_eq!(r.result, Err("width too small".to_string()));
        let r = run(&[('h', Some("200%"))], &[], OverlayState::None, false);
        assert_eq!(r.result, Err("height too large".to_string()));
        let r = run(&[('b', Some("bogus"))], &[], OverlayState::None, false);
        assert_eq!(r.result, Err("popup-border-lines unknown value: bogus".to_string()));
        let r = run(&[('B', None), ('b', Some("bogus"))], &[], OverlayState::None, false);
        assert_eq!(r.popup.unwrap().lines, box_lines::BOX_LINES_NONE);
    }
}
