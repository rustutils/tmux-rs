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

//! swap-window, converted to run in a [`CmdCtx`]. The windows are
//! swapped by `src/window_ops.rs`.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::window_op::WindowOp;
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};

pub static CMD_SWAP_WINDOW_ENTRY: CmdEntry = CmdEntry {
    name: "swap-window",
    alias: Some("swapw"),

    args: ArgsParse::new("ds:t:", 0, 0, None),
    usage: "[-d] [-s src-window] [-t dst-window]",

    source: CmdEntryFlag::new(b's', CmdFindType::Window, CmdFindFlags::CMD_FIND_DEFAULT_MARKED),
    target: CmdEntryFlag::new(b't', CmdFindType::Window, CmdFindFlags::empty()),

    flags: CmdFlag::CMD_AFTERHOOK,
    exec: cmd_swap_window_exec,
};

/// swap-window: the source and target winlinks swap their windows. With
/// -d the sessions keep their current indexes.
fn cmd_swap_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // Window source and target without CANFAIL: the queue found both.
    let (Some(source_session), Some(source), Some(target_session), Some(target)) = (
        ctx.source_session(),
        ctx.source_winlink(),
        ctx.target_session().map(|s| s.id),
        ctx.target_winlink(),
    ) else {
        debug_assert!(false, "swap-window without a source or target window");
        return Ok(CmdFlow::Done);
    };
    let detached = ctx.args().has('d');
    ctx.window_op(WindowOp::Swap {
        source_session,
        source,
        target_session,
        target,
        detached,
    });
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionId;
    use crate::cmd::context::SessionInfo;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd::window_op::testing::window_ops;
    use crate::environ::Environ;
    use crate::links::WinlinkId;
    #[test]
    fn swaps_source_and_target() {
        for (flags, detached) in [(vec![], false), (vec![('d', None)], true)] {
            let a = args(&flags, &[]);
            let mut p = parts();
            p.source_session = Some(SessionId(1));
            p.source_winlink = Some(WinlinkId(3));
            p.target_session = Some(SessionInfo {
                id: SessionId(2),
                environ: std::rc::Rc::new(Environ::new()),
            });
            p.target_winlink = Some(WinlinkId(4));
            let mut c = ctx_with(&a, p, TestHost::default());
            cmd_swap_window_exec(&mut c).unwrap();
            assert_eq!(
                window_ops(&mut c),
                [WindowOp::Swap {
                    source_session: SessionId(1),
                    source: WinlinkId(3),
                    target_session: SessionId(2),
                    target: WinlinkId(4),
                    detached,
                }]
            );
        }
    }
}
