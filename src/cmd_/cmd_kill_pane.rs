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
//! kill-pane, converted to run in a [`CmdCtx`]. The panes are killed by
//! `src/pane_ops.rs`.

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd_::pane_op::PaneOp;
use crate::{CmdExec, args_parse, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag};

pub static CMD_KILL_PANE_ENTRY: cmd_entry = cmd_entry {
    name: "kill-pane",
    alias: Some("killp"),

    args: args_parse::new("at:", 0, 0, None),
    usage: "[-a] [-t target-client]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: CmdExec::Ctx(cmd_kill_pane_exec),
    source: cmd_entry_flag::zeroed(),
};

/// kill-pane: kills the target pane (and its window when it was the
/// last), or with -a every other pane of the target's window. 3.8's -f
/// (a filter for -a) is not here yet (ENG-170).
fn cmd_kill_pane_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // A pane target without CANFAIL: the queue found one, in a window.
    let (Some(pane), Some(window)) = (ctx.target_pane(), ctx.target_window()) else {
        debug_assert!(false, "kill-pane without a target pane");
        return Ok(CmdFlow::Done);
    };
    if ctx.args().has('a') {
        ctx.pane_op(PaneOp::KillOthers { window, keep: pane.id });
    } else {
        ctx.pane_op(PaneOp::Kill(pane.id));
    }
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd_::context::{CmdEffect, PaneInfo};
    use crate::{PaneId, WindowId};

    /// Runs kill-pane on pane %4 of window @2 and returns its pane
    /// changes (it records nothing else).
    fn run(flags: &[(char, Option<&str>)]) -> Vec<PaneOp> {
        let a = args(flags, &[]);
        let mut p = parts();
        p.target_pane = Some(PaneInfo {
            id: PaneId(4),
            exited: false,
            input_off: false,
            bracket_paste: false,
            mode: None,
            piped: false,
        });
        p.target_window = Some(WindowId(2));
        let mut c = ctx_with(&a, p, TestHost::default());
        cmd_kill_pane_exec(&mut c).unwrap();
        c.take_effects()
            .into_iter()
            .map(|e| match e {
                CmdEffect::Pane(op) => op,
                _ => panic!("kill-pane recorded another effect"),
            })
            .collect()
    }

    #[test]
    fn kills_the_target_or_the_others() {
        assert_eq!(run(&[]), [PaneOp::Kill(PaneId(4))]);
        assert_eq!(
            run(&[('a', None)]),
            [PaneOp::KillOthers {
                window: WindowId(2),
                keep: PaneId(4)
            }]
        );
    }
}
