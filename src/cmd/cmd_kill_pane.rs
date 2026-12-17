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

use crate::arguments::ArgsParse;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::pane_op::PaneOp;
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};

pub static CMD_KILL_PANE_ENTRY: CmdEntry = CmdEntry {
    name: "kill-pane",
    alias: Some("killp"),

    args: ArgsParse::new("af:t:", 0, 0, None),
    usage: "[-a] [-f filter] [-t target-pane]",

    target: CmdEntryFlag::new(b't', CmdFindType::Pane, CmdFindFlags::empty()),

    flags: CmdFlag::CMD_AFTERHOOK,
    exec: cmd_kill_pane_exec,
    source: CmdEntryFlag::NONE,
};

/// kill-pane's errors, with C's messages.
#[derive(Debug, thiserror::Error)]
enum KillPaneError {
    #[error("-f only valid with -a")]
    FilterWithoutAll,
}

/// kill-pane: kills the target pane (and its window when it was the
/// last), or with -a every other pane of the target's window, with -f
/// only those the filter is true for.
fn cmd_kill_pane_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let filter = args.get('f');
    if filter.is_some() && !args.has('a') {
        return Err(KillPaneError::FilterWithoutAll.into());
    }
    // A pane target without CANFAIL: the queue found one, in a window.
    let (Some(pane), Some(winlink)) = (ctx.target_pane(), ctx.target_winlink()) else {
        debug_assert!(false, "kill-pane without a target pane");
        return Ok(CmdFlow::Done);
    };
    if args.has('a') {
        ctx.pane_op(PaneOp::KillOthers {
            session: ctx.target_session().map(|s| s.id),
            winlink,
            keep: pane.id,
            filter: filter.map(<[u8]>::to_vec),
        });
    } else {
        ctx.pane_op(PaneOp::Kill(pane.id));
    }
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::PaneId;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd::context::{CmdEffect, PaneInfo};
    use crate::links::WinlinkId;

    /// Runs kill-pane on pane %4 of winlink 2 and returns its result and
    /// pane changes (it records nothing else).
    fn run(flags: &[(char, Option<&str>)]) -> Result<Vec<PaneOp>, String> {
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
        p.target_winlink = Some(WinlinkId(2));
        let mut c = ctx_with(&a, p, TestHost::default());
        cmd_kill_pane_exec(&mut c).map_err(|e| e.to_string())?;
        Ok(c.take_effects()
            .into_iter()
            .map(|e| match e {
                CmdEffect::Pane(op) => op,
                _ => panic!("kill-pane recorded another effect"),
            })
            .collect())
    }

    #[test]
    fn kills_the_target_or_the_others() {
        assert_eq!(run(&[]), Ok(vec![PaneOp::Kill(PaneId(4))]));
        assert_eq!(
            run(&[('a', None), ('f', Some("#{pane_active}"))]),
            Ok(vec![PaneOp::KillOthers {
                session: None,
                winlink: WinlinkId(2),
                keep: PaneId(4),
                filter: Some(b"#{pane_active}".to_vec()),
            }])
        );
    }

    #[test]
    fn a_filter_needs_a() {
        assert_eq!(run(&[('f', Some("1"))]), Err("-f only valid with -a".to_string()));
    }
}
