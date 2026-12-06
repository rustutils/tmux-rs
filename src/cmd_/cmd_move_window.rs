// Copyright (c) 2008 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! move-window and link-window, converted to run in a [`CmdCtx`]. The
//! window is linked and unlinked by `src/window_ops.rs`.

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult, QuietError};
use crate::cmd_::window_op::{LinkWindow, WindowOp};
use crate::{CmdExec, args_parse, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag};

pub static CMD_MOVE_WINDOW_ENTRY: cmd_entry = cmd_entry {
    name: "move-window",
    alias: Some("movew"),

    args: args_parse::new("abdkrs:t:", 0, 0, None),
    usage: "[-abdkr] [-s src-window] [-t dst-window]",

    source: cmd_entry_flag::new(b's', cmd_find_type::CMD_FIND_WINDOW, cmd_find_flags::empty()),

    flags: cmd_flag::empty(),
    exec: CmdExec::Ctx(cmd_move_window_exec),
    target: cmd_entry_flag::zeroed(),
};

pub static CMD_LINK_WINDOW_ENTRY: cmd_entry = cmd_entry {
    name: "link-window",
    alias: Some("linkw"),

    args: args_parse::new("abdks:t:", 0, 0, None),
    usage: "[-abdk] [-s src-window] [-t dst-window]",

    source: cmd_entry_flag::new(b's', cmd_find_type::CMD_FIND_WINDOW, cmd_find_flags::empty()),

    flags: cmd_flag::empty(),
    exec: CmdExec::Ctx(cmd_link_window_exec),
    target: cmd_entry_flag::zeroed(),
};

/// Finds -t (as a window index) and records the link, a move when
/// `unlink_source`.
fn link(ctx: &mut CmdCtx<'_>, unlink_source: bool) -> CmdResult {
    // A window source without CANFAIL: the queue found one.
    let (Some(source_session), Some(source)) = (ctx.source_session(), ctx.source_winlink()) else {
        debug_assert!(false, "a window link without a source window");
        return Ok(CmdFlow::Done);
    };
    let args = ctx.args();
    let found = ctx
        .host()
        .find_target(args.get('t'), cmd_find_type::CMD_FIND_WINDOW, cmd_find_flags::CMD_FIND_WINDOW_INDEX)
        .ok_or(QuietError)?;
    let Some(target_session) = found.session else {
        debug_assert!(false, "a window target without a session");
        return Err(QuietError.into());
    };
    ctx.window_op(WindowOp::Link(LinkWindow {
        source_session,
        source,
        target_session,
        target: found.winlink,
        index: found.index,
        after: args.has('a'),
        before: args.has('b'),
        kill: args.has('k'),
        detached: args.has('d'),
        unlink_source,
        renumber_source: !args.has('s'),
    }));
    Ok(CmdFlow::Done)
}

/// move-window: moves the source window to the -t index (or the next
/// free one), or with -r numbers the -t session's windows again.
fn cmd_move_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    if ctx.args().has('r') {
        let target = ctx.args().get('t');
        let found = ctx
            .host()
            .find_target(target, cmd_find_type::CMD_FIND_SESSION, cmd_find_flags::CMD_FIND_QUIET)
            .ok_or(QuietError)?;
        let Some(session) = found.session else {
            debug_assert!(false, "a session target without a session");
            return Err(QuietError.into());
        };
        ctx.window_op(WindowOp::Renumber(session));
        return Ok(CmdFlow::Done);
    }
    link(ctx, true)
}

/// link-window: links the source window at the -t index (or the next
/// free one) too.
fn cmd_link_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    link(ctx, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_::context::FoundTarget;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd_::window_op::testing::window_ops;
    use crate::{SessionId, WinlinkId};

    /// Runs `exec` with `flags` from winlink 3 of session $1, with -t
    /// finding index 7 of session $2 (`target` is the winlink there).
    fn run(
        exec: fn(&mut CmdCtx<'_>) -> CmdResult,
        flags: &[(char, Option<&str>)],
        target: Option<WinlinkId>,
    ) -> Result<Vec<WindowOp>, String> {
        let a = args(flags, &[]);
        let mut p = parts();
        p.source_session = Some(SessionId(1));
        p.source_winlink = Some(WinlinkId(3));
        let host = TestHost {
            found: Some(FoundTarget {
                session: Some(SessionId(2)),
                winlink: target,
                pane: None,
                index: 7,
            }),
            ..TestHost::default()
        };
        let mut c = ctx_with(&a, p, host);
        exec(&mut c).map_err(|e| e.to_string())?;
        Ok(window_ops(&mut c))
    }

    fn link(unlink_source: bool) -> LinkWindow {
        LinkWindow {
            source_session: SessionId(1),
            source: WinlinkId(3),
            target_session: SessionId(2),
            target: None,
            index: 7,
            after: false,
            before: false,
            kill: false,
            detached: false,
            unlink_source,
            renumber_source: true,
        }
    }

    #[test]
    fn moves_and_links() {
        assert_eq!(run(cmd_move_window_exec, &[], None), Ok(vec![WindowOp::Link(link(true))]));
        assert_eq!(run(cmd_link_window_exec, &[], None), Ok(vec![WindowOp::Link(link(false))]));
        let flags = [('a', None), ('b', None), ('k', None), ('d', None), ('s', Some("x"))];
        assert_eq!(
            run(cmd_link_window_exec, &flags, Some(WinlinkId(9))),
            Ok(vec![WindowOp::Link(LinkWindow {
                target: Some(WinlinkId(9)),
                after: true,
                before: true,
                kill: true,
                detached: true,
                renumber_source: false,
                ..link(false)
            })])
        );
    }

    #[test]
    fn renumbers_with_r() {
        assert_eq!(
            run(cmd_move_window_exec, &[('r', None)], None),
            Ok(vec![WindowOp::Renumber(SessionId(2))])
        );
    }

    #[test]
    fn fails_quietly_without_a_target() {
        let a = args(&[('r', None)], &[]);
        let mut c = ctx_with(&a, parts(), TestHost::default());
        let Err(err) = cmd_move_window_exec(&mut c) else {
            panic!("move-window -r found a target");
        };
        assert!(err.is::<QuietError>());
    }
}
