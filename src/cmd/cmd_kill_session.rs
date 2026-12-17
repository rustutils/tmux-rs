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
//! kill-session, converted to run in a [`CmdCtx`]. Sessions are killed
//! by `src/session_ops.rs`.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::session_op::SessionOp;
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};

pub static CMD_KILL_SESSION_ENTRY: CmdEntry = CmdEntry {
    name: "kill-session",
    alias: None,

    args: ArgsParse::new("aCgf:t:", 0, 0, None),
    usage: "[-aCg] [-f filter] [-t target-session]",

    target: CmdEntryFlag::new(b't', CmdFindType::Session, CmdFindFlags::empty()),
    source: CmdEntryFlag::NONE,

    flags: CmdFlag::empty(),
    exec: cmd_kill_session_exec,
};

/// kill-session's errors, with C's messages.
#[derive(Debug, thiserror::Error)]
enum KillSessionError {
    #[error("-f only valid with -a")]
    FilterWithoutAll,
}

/// kill-session: with -C clears the alerts of the target session's
/// windows, with -a kills every other session (only those the -f filter
/// is true for, 3.8), with -g every session of
/// the target's group (3.8), otherwise or without a group the target
/// session.
fn cmd_kill_session_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // A session target without CANFAIL: the queue found one.
    let Some(session) = ctx.target_session().map(|s| s.id) else {
        debug_assert!(false, "kill-session without a target session");
        return Ok(CmdFlow::Done);
    };
    let args = ctx.args();
    let filter = args.get('f').map(<[u8]>::to_vec);
    if filter.is_some() && (!args.has('a') || args.has('C')) {
        return Err(KillSessionError::FilterWithoutAll.into());
    }
    let op = if args.has('C') {
        SessionOp::ClearAlerts(session)
    } else if args.has('a') {
        SessionOp::KillOthers { keep: session, filter }
    } else if args.has('g') {
        SessionOp::KillGroup(session)
    } else {
        SessionOp::Kill(session)
    };
    ctx.session_op(op);
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::session::SessionId;
    use crate::cmd::context::SessionInfo;
    use crate::cmd::context::testing::{args, ctx, parts};
    use crate::cmd::session_op::testing::session_ops;

    /// Runs kill-session with `flags` on session $3 and returns its
    /// session changes.
    fn run(flags: &[(char, Option<&str>)]) -> Vec<SessionOp> {
        try_run(flags).expect("kill-session failed")
    }

    /// As `run`, with the error.
    fn try_run(flags: &[(char, Option<&str>)]) -> Result<Vec<SessionOp>, String> {
        let a = args(flags, &[]);
        let mut p = parts();
        p.target_session = Some(SessionInfo {
            id: SessionId(3),
            environ: Rc::default(),
        });
        let mut c = ctx(&a, p);
        cmd_kill_session_exec(&mut c).map_err(|e| e.to_string())?;
        Ok(session_ops(&mut c))
    }

    #[test]
    fn kills_the_target() {
        assert_eq!(run(&[]), vec![SessionOp::Kill(SessionId(3))]);
    }

    #[test]
    fn kills_the_others_with_a() {
        assert_eq!(
            run(&[('a', None)]),
            vec![SessionOp::KillOthers {
                keep: SessionId(3),
                filter: None
            }]
        );
    }

    #[test]
    fn filters_with_a_only() {
        assert_eq!(
            run(&[('a', None), ('f', Some("#{x}"))]),
            vec![SessionOp::KillOthers {
                keep: SessionId(3),
                filter: Some(b"#{x}".to_vec())
            }]
        );
        let error = Err("-f only valid with -a".to_string());
        assert_eq!(try_run(&[('f', Some("1"))]), error);
        assert_eq!(try_run(&[('a', None), ('C', None), ('f', Some("1"))]), error);
        assert_eq!(try_run(&[('g', None), ('f', Some("1"))]), error);
    }

    #[test]
    fn kills_the_group_with_g_after_a() {
        assert_eq!(run(&[('g', None)]), vec![SessionOp::KillGroup(SessionId(3))]);
        assert_eq!(
            run(&[('g', None), ('a', None)]),
            vec![SessionOp::KillOthers {
                keep: SessionId(3),
                filter: None
            }]
        );
    }

    #[test]
    fn clears_alerts_with_c_before_a() {
        assert_eq!(run(&[('a', None), ('C', None)]), vec![SessionOp::ClearAlerts(SessionId(3))]);
    }
}
