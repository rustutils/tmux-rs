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
//! Carries out what display-menu and display-popup decided (run 51, F8
//! part 9), and collects what placing a menu or popup reads
//! ([`place_view`]) for the command host.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::ptr::null_mut;

use tmux_style::RangeType;

use crate::cmd::overlay_op::{MenuOpen, OverlayOp, PopupModify, PopupProgram, PopupSpec};
use crate::cmd::queue::{CmdqItem, cmdq_get_event, cmdq_get_target};
use crate::environ::{Environ, EnvironFlags};
use crate::menu::menu_display;
use crate::options::{options_get_number_as, options_get_string};
use crate::overlay::ClientOverlay;
use crate::overlay::placement::{MousePlace, PlaceView, StatusPlace};
use crate::popup::{PopupDisplay, PopupDone, popup_display, popup_modify};
use crate::server::client::{Client, client_session, server_client_clear_overlay, server_client_get_cwd};
use crate::session::{session_options};
use crate::status::{status_at_line, status_line_size};
use crate::tmux::{GLOBAL_S_OPTIONS, shell_or_default};
use crate::tty::ClientView;
use crate::window::{pane_from_id, winlink_of};
use crate::server::state::{client_exists, session_exists, window_exists, with_client_mut, with_window_opt};

/// Carries out `op` for the command of `item`, whose target and event
/// a menu keeps.
///
/// # Safety
/// `item` must be a valid queue item.
pub unsafe fn overlay_op_apply(item: *mut CmdqItem, op: OverlayOp) {
    debug_assert!(!item.is_null(), "overlay commands do not run detached");
    unsafe {
        match op {
            OverlayOp::Menu(open) => menu_open(item, open),
            OverlayOp::Clear(client) => server_client_clear_overlay(client),
            OverlayOp::ModifyPopup(modify) => popup_change(modify),
        }
    }
}

/// Opens a menu for display-menu. A menu that does not open is not an
/// error (3.8): it belongs to the window, runs its command itself, and
/// nothing waits for it.
unsafe fn menu_open(item: *mut CmdqItem, open: MenuOpen) {
    unsafe {
        if !client_exists(open.client) {
            return;
        }
        let (style, selected, border) = (c_string(&open.style), c_string(&open.selected_style), c_string(&open.border_style));
        // A menu without an owner: if it does not open there is nothing
        // to give back.
        let _ = menu_display(
            open.menu,
            open.flags,
            open.starting_choice,
            item,
            open.at.0,
            open.at.1,
            Some(open.client),
            open.lines,
            style.as_deref(),
            selected.as_deref(),
            border.as_deref(),
            cmdq_get_target(item),
            None,
        );
    }
}

/// An optional byte string as a C string, kept alive by the caller.
fn c_string(text: &Option<Vec<u8>>) -> Option<CString> {
    text.as_ref().map(|t| CString::new(t.clone()).unwrap_or_default())
}

/// Changes the client's open popup (display-popup while one is open).
unsafe fn popup_change(modify: PopupModify) {
    unsafe {
        let title = CString::new(modify.title).unwrap_or_default();
        let (style, border) = (c_string(&modify.style), c_string(&modify.border_style));
        with_client_mut(modify.client, |tc| {
            if matches!(tc.overlay, Some(ClientOverlay::Popup(_))) {
                popup_modify(tc, Some(&title), style.as_deref(), border.as_deref(), modify.lines, modify.flags);
            }
        });
    }
}

/// Opens the popup display-popup asked for, with `done` to run when it
/// closes. Returns whether it opened: one that does not (too small, its
/// program does not start) is not waited for.
///
/// # Safety
/// Called from the command queue, with the registries valid.
pub unsafe fn popup_open(spec: PopupSpec, done: PopupDone) -> bool {
    unsafe {
        if !client_exists(spec.client) {
            return false;
        }
        let s = spec.session.filter(|&id| session_exists(id));
        if s.is_none() {
            return false;
        }
        let cwd = match spec.cwd {
            Some(cwd) => CString::new(cwd),
            None => CString::new(server_client_get_cwd(Some(spec.client), s).as_os_str().as_bytes()),
        }
        .unwrap_or_default();

        // C's choice: a command of its own, or the default command, or
        // when either is empty the default shell.
        let shell_command = match &spec.program {
            PopupProgram::Default => Some(options_get_string(session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "default-command").to_bytes().to_vec()),
            PopupProgram::Shell(command) => Some(command.clone()),
            PopupProgram::Argv(_) => None,
        };
        let (shellcmd, argv): (Option<CString>, Vec<CString>) = match (shell_command, spec.program) {
            (Some(command), _) if command.is_empty() => {
                let shell = shell_or_default(options_get_string(session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "default-shell"));
                (None, vec![shell.to_owned()])
            }
            (Some(command), PopupProgram::Default) => (Some(CString::new(command).unwrap_or_default()), Vec::new()),
            (Some(command), _) => {
                let command = CString::new(command).unwrap_or_default();
                (Some(command.clone()), vec![command])
            }
            (None, PopupProgram::Argv(argv)) => (None, argv.into_iter().map(|a| CString::new(a).unwrap_or_default()).collect()),
            (None, _) => (None, Vec::new()),
        };

        let env = spec.environment.map(|values| {
            let mut env = Environ::new();
            for value in values {
                env.put(&value, EnvironFlags::empty());
            }
            env
        });
        let title = CString::new(spec.title).unwrap_or_default();
        let (style, border) = (c_string(&spec.style), c_string(&spec.border_style));
        let popup = PopupDisplay {
            flags: spec.flags,
            lines: spec.lines,
            at: spec.at,
            size: spec.size,
            title: Some(&title),
            style: style.as_deref(),
            border_style: border.as_deref(),
            shellcmd: shellcmd.as_deref(),
            argv: &argv,
            env: env.as_ref(),
            cwd: Some(&cwd),
        };
        popup_display(spec.client, s, popup, Some(done)) == 0
    }
}

/// What placing a menu or popup for client `tc` reads, from the item's
/// target and event.
///
/// # Safety
/// `tc` must be a valid client with a session, `item` a valid queue item
/// with a target pane.
pub unsafe fn place_view(tc: &Client, item: *mut CmdqItem) -> PlaceView {
    unsafe {
        let target = cmdq_get_target(item);
        let event = cmdq_get_event(item);
        let s = client_session(tc);
        let window = (*target).w.filter(|&id| window_exists(id));
        let wp = (*target).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

        let at_line = status_at_line(tc);
        let status = (at_line != -1).then(|| {
            let lines = status_line_size(tc);
            let idx = (*target).wl.map(|wl| winlink_of(Some(wl)).idx as u32);
            let window_range = (0..lines).find_map(|line| {
                tc.status.entries()[line as usize]
                    .ranges()
                    .iter()
                    .find(|sr| sr.kind == RangeType::Window && Some(sr.argument) == idx)
                    .map(|sr| (line, sr.start))
            });
            StatusPlace {
                at_line,
                lines,
                top: options_get_number_as::<i64>(&*session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "status-position") == 0,
                window_range,
            }
        });

        let ClientView { ox, oy, sx, sy, .. } = tc.view;
        let m = &event.m;
        let (window_size, last_menu) = with_window_opt(window, |w| {
            w.map_or(((0, 0), (0, 0)), |w| ((w.state.sx, w.state.sy), (w.menu_last_px, w.menu_last_py)))
        });
        PlaceView {
            term: (tc.tty_size().sx, tc.tty_size().sy),
            status,
            view: (ox, oy, sx, sy),
            window: window_size,
            pane: ((*wp).xoff, (*wp).yoff, (*wp).sx, (*wp).sy),
            mouse: m.valid.then_some(MousePlace {
                x: m.report.x,
                y: m.report.y,
                statusat: m.statusat,
                statuslines: m.statuslines,
            }),
            last_menu,
        }
    }
}
