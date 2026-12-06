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

use crate::cmd_::pane_op::SpawnRequest;
use crate::sort::{SortCriteria, SortError};
use crate::{ClientId, PaneId, SessionId, WinlinkId};

/// Which session switch-client moves its client to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchTo {
    /// The target, and its window and pane when it names them.
    Target,
    /// The session after or before the client's in the sort order.
    Next,
    Previous,
    /// The session the client was attached to before.
    Last,
}

/// new-session without a session to attach to, in C's order: the
/// group, whether the client attaches (not with -d, never without a
/// client), the directory, the client's terminal (nesting, its
/// settings, opening it), the size, the session, its first window, the
/// group joined, session-created, the client attached, -P printed and
/// after-new-session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewSession {
    pub client: Option<ClientId>,
    /// -t as given: the group of the target session, or of that name.
    pub group: Option<Vec<u8>>,
    /// The session -t found, if any.
    pub group_with: Option<SessionId>,
    /// -s and -n, expanded, checked and cleaned.
    pub session_name: Option<String>,
    pub window_name: Option<String>,
    pub detached: bool,
    /// -x and -y as given: a number, or "-" for the client's size.
    pub width: Option<Vec<u8>>,
    pub height: Option<Vec<u8>>,
    /// Without -E.
    pub update_environ: bool,
    /// -f.
    pub flags: Option<Vec<u8>>,
    /// -P with the -F format if given.
    pub print: Option<Option<Vec<u8>>>,
    /// The command, -e and -c. -e goes into the session's environment.
    pub spawn: SpawnRequest,
}

/// What attaching does to the other clients of the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Others {
    /// They stay.
    Stay,
    /// -d: they are detached.
    Detach,
    /// -x: they are detached and send SIGHUP to their parent.
    Kill,
}

/// attach-session and new-session -A, in C's order: a read-only client
/// may name only the current window and its active pane, the target
/// window and pane become current, -c sets the session's directory
/// (expanded for the target), -f the client's flags, -r makes it
/// read-only, the others are detached, the session's environment is
/// updated unless -E, and the client is attached: moved there when it
/// has a session, its terminal opened and the client told it is ready
/// when not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attach {
    pub client: ClientId,
    /// Whether the client is read-only.
    pub read_only: bool,
    /// The target that -t found.
    pub session: SessionId,
    pub winlink: Option<WinlinkId>,
    pub pane: Option<PaneId>,
    pub cwd: Option<Vec<u8>>,
    pub flags: Option<Vec<u8>>,
    /// -r: the client becomes read-only, if a read-only client asks it
    /// runs as the server's user.
    pub make_read_only: bool,
    pub detach: Others,
    pub update_environ: bool,
}

/// switch-client, in C's order: a read-only client may name only the
/// current window and its active pane, -r turns read-only on or off,
/// -T sets the key table and stops there, then the client moves as `to`
/// says, the session's environment is updated from the client unless
/// -E, and the key table is reset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchClient {
    /// The client that moves (-c, or the command's client).
    pub client: ClientId,
    /// The client that sent the command, if any.
    pub from: Option<ClientId>,
    /// Whether the client that sent the command is read-only.
    pub read_only: bool,
    /// The target that -t found.
    pub session: SessionId,
    pub winlink: Option<WinlinkId>,
    pub pane: Option<PaneId>,
    /// -r: a read-only client becomes writable, a writable one
    /// read-only.
    pub toggle_read_only: bool,
    /// -T: the key table to use, which must exist.
    pub table: Option<Vec<u8>>,
    /// -O and -r for -n and -p. A bad -O fails only once the steps
    /// before it are done, as in C.
    pub order: Result<SortCriteria, SortError>,
    pub to: SwitchTo,
    /// -Z: keep the window zoomed when the active pane changes.
    pub zoom: bool,
    /// Without -E.
    pub update_environ: bool,
}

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
    /// Kill every session but `keep` (kill-session -a), in name order,
    /// that `filter` is true for (-f, expanded for each session after the
    /// kills before it).
    KillOthers { keep: SessionId, filter: Option<Vec<u8>> },
    /// Kill every session of the session's group in the group's order,
    /// or the session alone when it has none (kill-session -g).
    KillGroup(SessionId),
    /// Clear the alerts of the session's windows and winlinks
    /// (kill-session -C).
    ClearAlerts(SessionId),
    /// switch-client.
    Switch(SwitchClient),
    /// attach-session and new-session -A.
    Attach(Attach),
    /// new-session.
    New(NewSession),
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
