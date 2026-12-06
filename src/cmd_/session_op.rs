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
//! What the session commands change, as values (run 49, F8 part 7). A
//! command decides and records a [`SessionOp`] with
//! `CmdCtx::session_op`. `src/session_ops.rs` carries it out once the
//! command returns, in the order C does the steps, and returns C's
//! error when a step fails after others were done.

#![forbid(unsafe_code)]

use crate::SessionId;

/// A change to sessions, or to the clients attached to them, that a
/// session command makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionOp {
    /// Give a session a new name, checked and cleaned (rename-session).
    /// Nothing happens when it has the name already, and it fails when
    /// another session has it.
    Rename { session: SessionId, name: String },
    /// Kill a session (kill-session): detach its clients, destroy it.
    Kill(SessionId),
    /// Kill every session but `keep` (kill-session -a), in name order.
    KillOthers { keep: SessionId },
    /// Clear the alerts of the session's windows and winlinks
    /// (kill-session -C).
    ClearAlerts(SessionId),
}

/// Helpers for the commands' unit tests.
#[cfg(test)]
pub mod testing {
    use super::SessionOp;
    use crate::cmd_::context::{CmdCtx, CmdEffect};

    /// The session changes `ctx` recorded. Panics on any other effect.
    pub fn session_ops(ctx: &mut CmdCtx<'_>) -> Vec<SessionOp> {
        ctx.take_effects()
            .into_iter()
            .map(|e| match e {
                CmdEffect::Session(op) => op,
                _ => panic!("a session command recorded another effect"),
            })
            .collect()
    }
}
