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
use crate::{ClientId, box_lines};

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
