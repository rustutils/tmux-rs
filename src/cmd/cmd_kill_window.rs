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

use crate::arguments::ArgsParse;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::window_op::WindowOp;
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};

pub static CMD_KILL_WINDOW_ENTRY: CmdEntry = CmdEntry {
    name: "kill-window",
    alias: Some("killw"),

    args: ArgsParse::new("af:t:", 0, 0, None),
    usage: "[-a] [-f filter] [-t target-window]",

    target: CmdEntryFlag::new(b't', CmdFindType::Window, CmdFindFlags::empty()),

    flags: CmdFlag::empty(),
    exec: cmd_kill_window_exec,
    source: CmdEntryFlag::NONE,
};

pub static CMD_UNLINK_WINDOW_ENTRY: CmdEntry = CmdEntry {
    name: "unlink-window",
    alias: Some("unlinkw"),

    args: ArgsParse::new("kt:", 0, 0, None),
    usage: "[-k] [-t target-window]",

    target: CmdEntryFlag::new(b't', CmdFindType::Window, CmdFindFlags::empty()),

    flags: CmdFlag::empty(),
    exec: cmd_unlink_window_exec,
    source: CmdEntryFlag::NONE,
};

/// kill-window's errors, with C's messages.
#[derive(Debug, thiserror::Error)]
enum KillWindowError {
    #[error("-f only valid with -a")]
    FilterWithoutAll,
}

/// kill-window: kills the target window in every session it is in, or
/// with -a every other window of the target session, with -f only those
/// the filter is true for.
fn cmd_kill_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let filter = args.get('f');
    if filter.is_some() && !args.has('a') {
        return Err(KillWindowError::FilterWithoutAll.into());
    }
    // A window target without CANFAIL: the queue found one.
    let (Some(session), Some(window)) = (ctx.target_session().map(|s| s.id), ctx.target_window()) else {
        debug_assert!(false, "kill-window without a target window");
        return Ok(CmdFlow::Done);
    };
    if args.has('a') {
        ctx.window_op(WindowOp::KillOthers {
            session,
            keep: window,
            filter: filter.map(<[u8]>::to_vec),
        });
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
    use crate::cmd::context::SessionInfo;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd::window_op::testing::window_ops;
    use crate::environ::Environ;
    use crate::links::WinlinkId;
    use crate::session::SessionId;
    use crate::window::WindowId;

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
            run(cmd_kill_window_exec, &[('a', None), ('f', Some("#{window_active}"))]),
            [WindowOp::KillOthers {
                session: SessionId(1),
                keep: WindowId(2),
                filter: Some(b"#{window_active}".to_vec()),
            }]
        );
    }

    #[test]
    fn a_filter_needs_a() {
        let a = args(&[('f', Some("1"))], &[]);
        let mut c = ctx_with(&a, parts(), TestHost::default());
        let Err(err) = cmd_kill_window_exec(&mut c) else {
            panic!("kill-window -f without -a worked");
        };
        assert_eq!(err.to_string(), "-f only valid with -a");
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
