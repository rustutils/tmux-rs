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
//! respawn-window, converted to run in a [`CmdCtx`]. The window is
//! respawned by `src/window_ops.rs`.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::pane_op::SpawnRequest;
use crate::cmd::window_op::WindowOp;
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};

pub static CMD_RESPAWN_WINDOW_ENTRY: CmdEntry = CmdEntry {
    name: "respawn-window",
    alias: Some("respawnw"),

    args: ArgsParse::new("c:e:Ekt:", 0, -1, None),
    usage: "[-Ek] [-c start-directory] [-e environment] [-t target-window] [shell-command [argument ...]]",

    target: CmdEntryFlag::new(b't', CmdFindType::Window, CmdFindFlags::empty()),
    source: CmdEntryFlag::NONE,

    flags: CmdFlag::empty(),
    exec: cmd_respawn_window_exec,
};

/// respawn-window: starts the command (or the default command) in the
/// target window again, with -k even when something still runs there.
/// With -E its pane is left empty, no program is started.
fn cmd_respawn_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // A window target without CANFAIL: the queue found one.
    let Some(winlink) = ctx.target_winlink() else {
        debug_assert!(false, "respawn-window without a target window");
        return Ok(CmdFlow::Done);
    };
    let args = ctx.args();
    ctx.window_op(WindowOp::Respawn {
        session: ctx.target_session().map(|s| s.id),
        winlink,
        client: ctx.target_client().map(|c| c.id),
        spawn: SpawnRequest::from_args(args),
        kill: args.has('k'),
        empty: args.has('E'),
    });
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd::window_op::testing::window_ops;
    use crate::links::WinlinkId;
    #[test]
    fn respawns_the_target_window() {
        let a = args(
            &[('k', None), ('E', None), ('c', Some("/tmp")), ('e', Some("A=1")), ('e', Some("B=2"))],
            &["sleep", "1"],
        );
        let mut p = parts();
        p.target_winlink = Some(WinlinkId(5));
        let mut c = ctx_with(&a, p, TestHost::default());
        cmd_respawn_window_exec(&mut c).unwrap();
        assert_eq!(
            window_ops(&mut c),
            [WindowOp::Respawn {
                session: None,
                winlink: WinlinkId(5),
                client: None,
                spawn: SpawnRequest {
                    argv: vec![b"sleep".to_vec(), b"1".to_vec()],
                    environ: vec![b"A=1".to_vec(), b"B=2".to_vec()],
                    cwd: Some(b"/tmp".to_vec()),
                },
                kill: true,
                empty: true,
            }]
        );
    }
}
