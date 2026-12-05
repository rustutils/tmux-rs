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
//! What the window commands change, as values (run 48, F8 part 6). A
//! command decides and records a [`WindowOp`] with `CmdCtx::window_op`.
//! `src/window_ops.rs` carries it out once the command returns, in the
//! order C does the steps, and returns C's error when a step fails
//! after others were done.

#![forbid(unsafe_code)]

use crate::cmd_::pane_op::SpawnRequest;
use crate::{ClientId, SessionId, WindowId, WinlinkId};

/// A change to windows that a window command makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowOp {
    /// Give a window a name and turn automatic-rename off for it
    /// (rename-window).
    Rename { window: WindowId, name: Vec<u8> },
    /// Swap the windows of two winlinks (swap-window). Fails when the
    /// sessions are different but in one group, does nothing when the
    /// winlinks show one window. With `detached` each session selects
    /// its winlink, so the windows change places but not the sessions'
    /// current indexes.
    Swap {
        source_session: SessionId,
        source: WinlinkId,
        target_session: SessionId,
        target: WinlinkId,
        detached: bool,
    },
    /// Start `spawn` in a window again (respawn-window): its other panes
    /// go, and with `kill` what runs in the first pane is killed first,
    /// otherwise it fails when something runs there. The session and
    /// client are the target's, as `spawn_window` wants.
    Respawn {
        session: Option<SessionId>,
        winlink: WinlinkId,
        client: Option<ClientId>,
        spawn: SpawnRequest,
        kill: bool,
    },
}

/// Helpers for the commands' unit tests.
#[cfg(test)]
pub mod testing {
    use super::WindowOp;
    use crate::cmd_::context::{CmdCtx, CmdEffect};

    /// The window changes `ctx` recorded. Panics on any other effect.
    pub fn window_ops(ctx: &mut CmdCtx<'_>) -> Vec<WindowOp> {
        ctx.take_effects()
            .into_iter()
            .map(|e| match e {
                CmdEffect::Window(op) => op,
                _ => panic!("a window command recorded another effect"),
            })
            .collect()
    }
}
