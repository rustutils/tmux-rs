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
//! respawn-pane, converted to run in a [`CmdCtx`]. The spawn is done by
//! `src/pane_ops.rs`.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::pane_op::{PaneOp, SpawnRequest};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};

pub static CMD_RESPAWN_PANE_ENTRY: CmdEntry = CmdEntry {
    name: "respawn-pane",
    alias: Some("respawnp"),

    args: ArgsParse::new("c:e:Ekt:", 0, -1, None),
    usage: "[-Ek] [-c start-directory] [-e environment] [-t target-pane] [shell-command [argument ...]]",

    target: CmdEntryFlag::new(b't', CmdFindType::Pane, CmdFindFlags::empty()),

    flags: CmdFlag::empty(),
    exec: cmd_respawn_pane_exec,
    source: CmdEntryFlag::NONE,
};

/// respawn-pane: starts the command (or the pane's own command) in the
/// target pane again, in the -c directory with the -e variables. A pane
/// whose program still runs is refused unless -k kills it. With -E the
/// pane is left empty, no program is started.
fn cmd_respawn_pane_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // A pane target without CANFAIL: the queue found one.
    let Some(pane) = ctx.target_pane() else {
        debug_assert!(false, "respawn-pane without a target pane");
        return Ok(CmdFlow::Done);
    };
    let args = ctx.args();
    ctx.pane_op(PaneOp::Respawn {
        session: ctx.target_session().map(|s| s.id),
        winlink: ctx.target_winlink(),
        pane: pane.id,
        spawn: SpawnRequest::from_args(args),
        kill: args.has('k'),
        empty: args.has('E'),
    });
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::PaneId;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd::context::{CmdEffect, PaneInfo};
    use crate::links::WinlinkId;

    fn run(flags: &[(char, Option<&str>)], values: &[&str]) -> PaneOp {
        let a = args(flags, values);
        let mut p = parts();
        p.target_pane = Some(PaneInfo {
            id: PaneId(4),
            exited: false,
            input_off: false,
            bracket_paste: false,
            mode: None,
            piped: false,
        });
        p.target_winlink = Some(WinlinkId(7));
        let mut c = ctx_with(&a, p, TestHost::default());
        cmd_respawn_pane_exec(&mut c).unwrap();
        match c.take_effects().as_mut_slice() {
            [CmdEffect::Pane(op)] => op.clone(),
            _ => panic!("not one pane change"),
        }
    }

    #[test]
    fn passes_the_command_environment_and_directory() {
        let op = run(
            &[('k', None), ('c', Some("/tmp")), ('e', Some("A=1")), ('e', Some("B=2"))],
            &["sleep", "9"],
        );
        assert_eq!(op, PaneOp::Respawn {
            session: None,
            winlink: Some(WinlinkId(7)),
            pane: PaneId(4),
            spawn: SpawnRequest {
                argv: vec![b"sleep".to_vec(), b"9".to_vec()],
                environ: vec![b"A=1".to_vec(), b"B=2".to_vec()],
                cwd: Some(b"/tmp".to_vec()),
            },
            kill: true,
            empty: false,
        });
    }

    #[test]
    fn without_arguments_the_pane_keeps_its_command() {
        let PaneOp::Respawn { spawn, kill, empty, .. } = run(&[], &[]) else {
            panic!("not a respawn");
        };
        assert_eq!(spawn, SpawnRequest::default());
        assert!(!kill && !empty);
    }

    #[test]
    fn e_leaves_the_pane_empty() {
        let PaneOp::Respawn { empty, .. } = run(&[('E', None)], &[]) else {
            panic!("not a respawn");
        };
        assert!(empty);
    }
}
