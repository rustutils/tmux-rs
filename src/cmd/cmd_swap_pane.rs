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
//! swap-pane, converted to run in a [`CmdCtx`]. The panes are swapped
//! by `src/pane_ops.rs`.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::pane_op::{PaneOp, SwapWith};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};

pub static CMD_SWAP_PANE_ENTRY: CmdEntry = CmdEntry {
    name: "swap-pane",
    alias: Some("swapp"),

    args: ArgsParse::new("dDs:t:UZ", 0, 0, None),
    usage: "[-dDUZ] [-s src-pane] [-t dst-pane]",

    source: CmdEntryFlag::new(
        b's',
        CmdFindType::Pane,
        CmdFindFlags::CMD_FIND_DEFAULT_MARKED,
    ),
    target: CmdEntryFlag::new(b't', CmdFindType::Pane, CmdFindFlags::empty()),

    flags: CmdFlag::empty(),
    exec: cmd_swap_pane_exec,
};

/// swap-pane: swaps the source pane (-s, by default the marked pane,
/// or the target's neighbour with -D or -U) and the target pane, also
/// across windows. -d leaves the active panes as they are, -Z keeps
/// zoomed windows zoomed. 3.8's checks for floating and modal panes
/// are not here yet (ENG-152).
fn cmd_swap_pane_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // Pane targets without CANFAIL: the queue found both.
    let (Some(source), Some(source_pane), Some(target), Some(target_pane)) = (
        ctx.source_winlink(),
        ctx.source_pane(),
        ctx.target_winlink(),
        ctx.target_pane(),
    ) else {
        debug_assert!(false, "swap-pane without its panes");
        return Ok(CmdFlow::Done);
    };
    let args = ctx.args();
    let with = if args.has('D') {
        SwapWith::Next
    } else if args.has('U') {
        SwapWith::Previous
    } else {
        SwapWith::Source
    };
    ctx.pane_op(PaneOp::Swap {
        source,
        source_pane: source_pane.id,
        target,
        target_pane: target_pane.id,
        with,
        detached: args.has('d'),
        zoom: args.has('Z'),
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

    fn pane(id: u32) -> PaneInfo {
        PaneInfo {
            id: PaneId(id),
            exited: false,
            input_off: false,
            bracket_paste: false,
            mode: None,
            piped: false,
        }
    }

    /// Runs swap-pane from %1 in winlink 3 to %2 in winlink 4.
    fn run(flags: &[(char, Option<&str>)]) -> PaneOp {
        let a = args(flags, &[]);
        let mut p = parts();
        p.source_winlink = Some(WinlinkId(3));
        p.source_pane = Some(pane(1));
        p.target_winlink = Some(WinlinkId(4));
        p.target_pane = Some(pane(2));
        let mut c = ctx_with(&a, p, TestHost::default());
        cmd_swap_pane_exec(&mut c).unwrap();
        match c.take_effects().as_slice() {
            [CmdEffect::Pane(op)] => op.clone(),
            _ => panic!("not one pane change"),
        }
    }

    #[test]
    fn which_pane_and_flags() {
        let swap = |with, detached, zoom| PaneOp::Swap {
            source: WinlinkId(3),
            source_pane: PaneId(1),
            target: WinlinkId(4),
            target_pane: PaneId(2),
            with,
            detached,
            zoom,
        };
        assert_eq!(run(&[]), swap(SwapWith::Source, false, false));
        assert_eq!(run(&[('D', None), ('d', None)]), swap(SwapWith::Next, true, false));
        assert_eq!(run(&[('U', None), ('Z', None)]), swap(SwapWith::Previous, false, true));
        // -D wins over -U, as C checks it first.
        assert_eq!(run(&[('U', None), ('D', None)]), swap(SwapWith::Next, false, false));
    }
}
