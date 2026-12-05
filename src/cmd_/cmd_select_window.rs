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

//! select-window, next-window, previous-window and last-window,
//! converted to run in a [`CmdCtx`]. The session moves in
//! `src/window_ops.rs`.

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd_::window_op::{Step, WindowOp};
use crate::{CmdExec, args_parse, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag};

pub static CMD_SELECT_WINDOW_ENTRY: cmd_entry = cmd_entry {
    name: "select-window",
    alias: Some("selectw"),

    args: args_parse::new("lnpTt:", 0, 0, None),
    usage: "[-lnpT] [-t target-window]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_WINDOW, cmd_find_flags::empty()),

    flags: cmd_flag::empty(),
    exec: CmdExec::Ctx(cmd_select_window_exec),
    source: cmd_entry_flag::zeroed(),
};

pub static CMD_NEXT_WINDOW_ENTRY: cmd_entry = cmd_entry {
    name: "next-window",
    alias: Some("next"),

    args: args_parse::new("at:", 0, 0, None),
    usage: "[-a] [-t target-session]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_SESSION, cmd_find_flags::empty()),

    flags: cmd_flag::empty(),
    exec: CmdExec::Ctx(cmd_next_window_exec),
    source: cmd_entry_flag::zeroed(),
};

pub static CMD_PREVIOUS_WINDOW_ENTRY: cmd_entry = cmd_entry {
    name: "previous-window",
    alias: Some("prev"),

    args: args_parse::new("at:", 0, 0, None),
    usage: "[-a] [-t target-session]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_SESSION, cmd_find_flags::empty()),

    flags: cmd_flag::empty(),
    exec: CmdExec::Ctx(cmd_previous_window_exec),
    source: cmd_entry_flag::zeroed(),
};

pub static CMD_LAST_WINDOW_ENTRY: cmd_entry = cmd_entry {
    name: "last-window",
    alias: Some("last"),

    args: args_parse::new("t:", 0, 0, None),
    usage: "[-t target-session]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_SESSION, cmd_find_flags::empty()),

    flags: cmd_flag::empty(),
    exec: CmdExec::Ctx(cmd_last_window_exec),
    source: cmd_entry_flag::zeroed(),
};

/// Records the move: `step` if one is given, otherwise select-window's
/// own (the target winlink, -T).
fn select(ctx: &mut CmdCtx<'_>, step: Option<Step>) -> CmdResult {
    // Window and session targets without CANFAIL: the queue found one.
    let Some(session) = ctx.target_session().map(|s| s.id) else {
        debug_assert!(false, "a window selection without a target session");
        return Ok(CmdFlow::Done);
    };
    let alert = ctx.args().has('a');
    let step = step.map(|step| match step {
        Step::Next { .. } => Step::Next { alert },
        Step::Previous { .. } => Step::Previous { alert },
        Step::Last => Step::Last,
    });
    if let Some(step) = step {
        ctx.window_op(WindowOp::Step { session, step });
    } else {
        let Some(winlink) = ctx.target_winlink() else {
            debug_assert!(false, "select-window without a target window");
            return Ok(CmdFlow::Done);
        };
        let toggle = ctx.args().has('T');
        ctx.window_op(WindowOp::Select {
            session,
            winlink,
            toggle,
        });
    }
    Ok(CmdFlow::Done)
}

/// select-window: makes the target window current, or with -n, -p or
/// -l moves as next-window, previous-window or last-window do (in that
/// order of preference). With -T on the current window it goes to the
/// last window.
fn cmd_select_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let step = if args.has('n') {
        Some(Step::Next { alert: false })
    } else if args.has('p') {
        Some(Step::Previous { alert: false })
    } else if args.has('l') {
        Some(Step::Last)
    } else {
        None
    };
    select(ctx, step)
}

/// next-window: moves the target session to its next window, with -a
/// the next one with an alert.
fn cmd_next_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    select(ctx, Some(Step::Next { alert: false }))
}

/// previous-window: moves the target session to its previous window,
/// with -a the previous one with an alert.
fn cmd_previous_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    select(ctx, Some(Step::Previous { alert: false }))
}

/// last-window: moves the target session to the window current before.
fn cmd_last_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    select(ctx, Some(Step::Last))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_::context::SessionInfo;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd_::window_op::testing::window_ops;
    use crate::{Environ, SessionId, WinlinkId};

    /// Runs `exec` with `flags` on winlink 4 of session $1.
    fn run(exec: fn(&mut CmdCtx<'_>) -> CmdResult, flags: &[(char, Option<&str>)]) -> Vec<WindowOp> {
        let a = args(flags, &[]);
        let mut p = parts();
        p.target_session = Some(SessionInfo {
            id: SessionId(1),
            environ: std::rc::Rc::new(Environ::new()),
        });
        p.target_winlink = Some(WinlinkId(4));
        let mut c = ctx_with(&a, p, TestHost::default());
        exec(&mut c).unwrap();
        window_ops(&mut c)
    }

    fn step(step: Step) -> Vec<WindowOp> {
        vec![WindowOp::Step {
            session: SessionId(1),
            step,
        }]
    }

    #[test]
    fn select_window_selects_or_steps() {
        let select = |toggle| {
            vec![WindowOp::Select {
                session: SessionId(1),
                winlink: WinlinkId(4),
                toggle,
            }]
        };
        assert_eq!(run(cmd_select_window_exec, &[]), select(false));
        assert_eq!(run(cmd_select_window_exec, &[('T', None)]), select(true));
        assert_eq!(
            run(cmd_select_window_exec, &[('n', None), ('l', None)]),
            step(Step::Next { alert: false })
        );
        assert_eq!(
            run(cmd_select_window_exec, &[('p', None), ('l', None)]),
            step(Step::Previous { alert: false })
        );
        assert_eq!(run(cmd_select_window_exec, &[('l', None)]), step(Step::Last));
    }

    #[test]
    fn next_previous_and_last_step() {
        assert_eq!(run(cmd_next_window_exec, &[]), step(Step::Next { alert: false }));
        assert_eq!(run(cmd_next_window_exec, &[('a', None)]), step(Step::Next { alert: true }));
        assert_eq!(
            run(cmd_previous_window_exec, &[('a', None)]),
            step(Step::Previous { alert: true })
        );
        assert_eq!(run(cmd_last_window_exec, &[]), step(Step::Last));
    }
}
