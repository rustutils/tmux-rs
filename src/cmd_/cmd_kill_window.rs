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

//! kill-window and unlink-window, converted to run in a [`CmdCtx`]. The
//! windows are killed or unlinked by `src/window_ops.rs`.

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd_::window_op::WindowOp;
use crate::{CmdExec, args_parse, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag};

pub static CMD_KILL_WINDOW_ENTRY: cmd_entry = cmd_entry {
    name: "kill-window",
    alias: Some("killw"),

    args: args_parse::new("at:", 0, 0, None),
    usage: "[-a] [-t target-window]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_WINDOW, cmd_find_flags::empty()),

    flags: cmd_flag::empty(),
    exec: CmdExec::Ctx(cmd_kill_window_exec),
    source: cmd_entry_flag::zeroed(),
};

pub static CMD_UNLINK_WINDOW_ENTRY: cmd_entry = cmd_entry {
    name: "unlink-window",
    alias: Some("unlinkw"),

    args: args_parse::new("kt:", 0, 0, None),
    usage: "[-k] [-t target-window]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_WINDOW, cmd_find_flags::empty()),

    flags: cmd_flag::empty(),
    exec: CmdExec::Ctx(cmd_unlink_window_exec),
    source: cmd_entry_flag::zeroed(),
};

/// kill-window: kills the target window in every session it is in, or
/// with -a every other window of the target session. 3.8's -f (a filter
/// for -a) is not here yet (ENG-170).
fn cmd_kill_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // A window target without CANFAIL: the queue found one.
    let (Some(session), Some(window)) = (ctx.target_session().map(|s| s.id), ctx.target_window()) else {
        debug_assert!(false, "kill-window without a target window");
        return Ok(CmdFlow::Done);
    };
    if ctx.args().has('a') {
        ctx.window_op(WindowOp::KillOthers { session, keep: window });
    } else {
        ctx.window_op(WindowOp::Kill(window));
    }
    Ok(CmdFlow::Done)
}

/// unlink-window: takes the target winlink out of its session. Without
/// -k the window must be in another session too.
fn cmd_unlink_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // A window target without CANFAIL: the queue found one.
    let (Some(session), Some(winlink)) = (ctx.target_session().map(|s| s.id), ctx.target_winlink()) else {
        debug_assert!(false, "unlink-window without a target window");
        return Ok(CmdFlow::Done);
    };
    let force = ctx.args().has('k');
    ctx.window_op(WindowOp::Unlink {
        session,
        winlink,
        force,
    });
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_::context::SessionInfo;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd_::window_op::testing::window_ops;
    use crate::{Environ, SessionId, WindowId, WinlinkId};

    /// Runs `exec` with `flags` on winlink 4 (window @2) of session $1.
    fn run(exec: fn(&mut CmdCtx<'_>) -> CmdResult, flags: &[(char, Option<&str>)]) -> Vec<WindowOp> {
        let a = args(flags, &[]);
        let mut p = parts();
        p.target_session = Some(SessionInfo {
            id: SessionId(1),
            environ: std::rc::Rc::new(Environ::new()),
        });
        p.target_winlink = Some(WinlinkId(4));
        p.target_window = Some(WindowId(2));
        let mut c = ctx_with(&a, p, TestHost::default());
        exec(&mut c).unwrap();
        window_ops(&mut c)
    }

    #[test]
    fn kills_the_target_or_the_others() {
        assert_eq!(run(cmd_kill_window_exec, &[]), [WindowOp::Kill(WindowId(2))]);
        assert_eq!(
            run(cmd_kill_window_exec, &[('a', None)]),
            [WindowOp::KillOthers {
                session: SessionId(1),
                keep: WindowId(2)
            }]
        );
    }

    #[test]
    fn unlinks_the_target() {
        for (flags, force) in [(vec![], false), (vec![('k', None)], true)] {
            assert_eq!(
                run(cmd_unlink_window_exec, &flags),
                [WindowOp::Unlink {
                    session: SessionId(1),
                    winlink: WinlinkId(4),
                    force,
                }]
            );
        }
    }
}
