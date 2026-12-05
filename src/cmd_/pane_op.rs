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
//! What the pane commands change, as values (run 47, F8 part 5). A
//! command decides and records a [`PaneOp`] with `CmdCtx::pane_op`.
//! `src/pane_ops.rs` carries it out once the command returns, in the
//! order C does the steps, and returns C's error when a step fails
//! after others were done.

#![forbid(unsafe_code)]

use crate::cmd_::context::CmdArgs;
use crate::{PaneId, SessionId, WindowId, WinlinkId};

/// What a pane command starts in a pane: the command (none for the
/// default command), the -e variables and the -c directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpawnRequest {
    pub argv: Vec<Vec<u8>>,
    pub environ: Vec<Vec<u8>>,
    pub cwd: Option<Vec<u8>>,
}

impl SpawnRequest {
    /// The request of a command's arguments: the arguments after the
    /// flags, every -e and the last -c.
    pub fn from_args(args: CmdArgs<'_>) -> Self {
        Self {
            argv: args.vector(),
            environ: args.values('e').map(<[u8]>::to_vec).collect(),
            cwd: args.get('c').map(<[u8]>::to_vec),
        }
    }
}

/// Which pane swap-pane swaps the target with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapWith {
    /// The source pane (-s).
    Source,
    /// The pane after the target, or the first (-D).
    Next,
    /// The pane before the target, or the last (-U).
    Previous,
}

/// A change to panes that a pane command makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaneOp {
    /// Kill a pane (kill-pane), and its window when it was the last.
    Kill(PaneId),
    /// Kill every pane of `window` but `keep` (kill-pane -a): the window
    /// is unzoomed first and redrawn after.
    KillOthers { window: WindowId, keep: PaneId },
    /// Move every pane of the winlink's window to the place of the next
    /// (rotate-window), or of the one before with `down`, and make the
    /// pane after the active one active. With `zoom` a zoomed window is
    /// zoomed again after.
    Rotate { winlink: WinlinkId, down: bool, zoom: bool },
    /// Swap two panes (swap-pane): the source pane, or the target's
    /// neighbour as `with` says, takes the target's place and the target
    /// the source's. Without `detached` the panes stay active where they
    /// go. With `zoom` zoomed windows are zoomed again after.
    Swap {
        source: WinlinkId,
        source_pane: PaneId,
        target: WinlinkId,
        target_pane: PaneId,
        with: SwapWith,
        detached: bool,
        zoom: bool,
    },
    /// Start `spawn` in a pane again (respawn-pane), killing what runs
    /// there first with `kill`, otherwise failing when something does.
    /// The session and winlink are the target's, as `spawn_pane` wants.
    Respawn {
        session: Option<SessionId>,
        winlink: Option<WinlinkId>,
        pane: PaneId,
        spawn: SpawnRequest,
        kill: bool,
    },
}
