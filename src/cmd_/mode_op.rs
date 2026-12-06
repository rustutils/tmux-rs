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
//! What the mode commands change, as values (run 50, F8 part 8). A
//! command decides and records a [`ModeOp`] with `CmdCtx::mode_op`.
//! `src/mode_ops.rs` carries it out once the command returns, in the
//! order C does the steps. A mode reads its own arguments (-F, -f, -O
//! and so on) from the command when it starts, as in C.

#![forbid(unsafe_code)]

use crate::{ClientId, PaneId};

/// The modes the commands start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// clock-mode.
    Clock,
    /// choose-tree.
    Tree,
    /// choose-client. It starts only while a client is attached.
    Client,
    /// choose-buffer.
    Buffer,
    /// customize-mode.
    Customize,
}

/// copy-mode, in C's order: the mode starts in `pane` showing
/// `source`'s screen (or is already on), a drag starts when it was
/// just started for a mouse event, then -u pages up and -d down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyMode {
    pub pane: PaneId,
    /// -s, or the pane itself.
    pub source: PaneId,
    /// -M: the client whose mouse event starts a drag.
    pub drag: Option<ClientId>,
    /// -u.
    pub page_up: bool,
    /// -d.
    pub page_down: bool,
    /// -e: leave the mode when a page down reaches the bottom.
    pub exit_at_bottom: bool,
}

/// A change to a pane's modes or history that a command makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModeOp {
    /// Leave every mode of the pane (copy-mode -q).
    ResetAll(PaneId),
    /// Start `mode` in the pane with the command's arguments, or
    /// nothing when it is on already.
    Enter { pane: PaneId, mode: Mode },
    /// copy-mode.
    Copy(CopyMode),
    /// Clear the pane's history, after leaving its modes, and with
    /// -H its hyperlinks, and redraw the window (clear-history).
    ClearHistory { pane: PaneId, hyperlinks: bool },
    /// find-window: the tree mode with `filter` and, when `zoom`, -Z,
    /// in place of the command's arguments.
    FindWindow { pane: PaneId, zoom: bool, filter: Vec<u8> },
}

/// Helpers for the commands' unit tests.
#[cfg(test)]
pub mod testing {
    use super::ModeOp;
    use crate::cmd_::context::{CmdCtx, CmdEffect};

    /// The mode changes `ctx` recorded. Panics on any other effect.
    pub fn mode_ops(ctx: &mut CmdCtx<'_>) -> Vec<ModeOp> {
        ctx.take_effects()
            .into_iter()
            .map(|e| match e {
                CmdEffect::Mode(op) => op,
                _ => panic!("a mode command recorded another effect"),
            })
            .collect()
    }
}
