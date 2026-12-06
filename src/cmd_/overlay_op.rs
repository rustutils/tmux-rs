// Copyright (c) 2026 tmux-rs contributors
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
//! What display-menu and display-popup change (run 51, F8 part 9), as
//! values. `src/overlay_ops.rs` carries them out once the command has
//! returned.

#![forbid(unsafe_code)]

use crate::menu_::{Menu, menu_flags};
use crate::popup::popup_flag;
use crate::{ClientId, SessionId, box_lines};

/// A menu to open in the target's window, for `client`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuOpen {
    pub client: ClientId,
    /// The menu, its items expanded.
    pub menu: Menu,
    pub flags: menu_flags,
    /// The item chosen at first, -1 for none (-C -).
    pub starting_choice: i32,
    /// Where it goes in the window.
    pub at: (u32, u32),
    pub lines: box_lines,
    /// -s, -H and -S, styles parsed when the menu is drawn.
    pub style: Option<Vec<u8>>,
    pub selected_style: Option<Vec<u8>>,
    pub border_style: Option<Vec<u8>>,
}

/// A change to a client's overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverlayOp {
    /// Open a menu (display-menu).
    Menu(MenuOpen),
    /// Close the client's overlay, whatever it is (display-popup -C).
    Clear(ClientId),
    /// Change the client's open popup (display-popup on a popup, 3.8).
    ModifyPopup(PopupModify),
}

/// What a client shows over its panes, as a command sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayState {
    None,
    Popup,
    /// Something else: display-panes.
    Other,
}

/// The change display-popup makes to an open popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopupModify {
    pub client: ClientId,
    /// The new title, empty to clear it.
    pub title: Vec<u8>,
    pub style: Option<Vec<u8>>,
    pub border_style: Option<Vec<u8>>,
    pub lines: box_lines,
    /// The new flags, None to keep the popup's.
    pub flags: Option<popup_flag>,
}

/// What a popup runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PopupProgram {
    /// No command was given: the session's default-command, or its
    /// default-shell when that is empty.
    Default,
    /// One argument: a shell command, or the default shell when it is
    /// empty.
    Shell(Vec<u8>),
    /// Several arguments: run as they are.
    Argv(Vec<Vec<u8>>),
}

/// A popup to open (display-popup). The command waits until it closes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopupSpec {
    pub client: ClientId,
    /// The target's session, whose options and environment the program
    /// gets.
    pub session: Option<SessionId>,
    pub flags: popup_flag,
    pub lines: box_lines,
    /// Where on the terminal and how big.
    pub at: (u32, u32),
    pub size: (u32, u32),
    /// -e, None when not given.
    pub environment: Option<Vec<Vec<u8>>>,
    pub program: PopupProgram,
    /// -d expanded, None for the client's working directory.
    pub cwd: Option<Vec<u8>>,
    pub title: Vec<u8>,
    pub style: Option<Vec<u8>>,
    pub border_style: Option<Vec<u8>>,
}

#[cfg(test)]
pub(crate) mod testing {
    use super::OverlayOp;
    use crate::cmd_::context::{CmdCtx, CmdEffect};

    /// The overlay changes `ctx` recorded.
    pub(crate) fn overlay_ops(ctx: &mut CmdCtx<'_>) -> Vec<OverlayOp> {
        ctx.take_effects()
            .into_iter()
            .filter_map(|e| match e {
                CmdEffect::Overlay(op) => Some(op),
                _ => None,
            })
            .collect()
    }
}
