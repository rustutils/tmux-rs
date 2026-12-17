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
//! resize-pane, converted to run in a [`CmdCtx`]. The panes are
//! resized by `src/pane_ops.rs`.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::pane_op::{Direction, PaneOp, ResizePane};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};

pub static CMD_RESIZE_PANE_ENTRY: CmdEntry = CmdEntry {
    name: "resize-pane",
    alias: Some("resizep"),

    args: ArgsParse::new("D::L::MR::Tt:U::x:y:Z", 0, 1, None),
    usage: "[-MTZ] [-D lines] [-L columns] [-R columns] [-U lines] [-x width] [-y height] [-t target-pane]",

    target: CmdEntryFlag::new(b't', CmdFindType::Pane, CmdFindFlags::empty()),

    flags: CmdFlag::CMD_AFTERHOOK,
    exec: cmd_resize_pane_exec,
    source: CmdEntryFlag::NONE,
};

/// resize-pane: drops the history below the cursor (-T), resizes with
/// the mouse (-M), toggles zoom (-Z), or sets the target pane's width
/// and height (-x, -y) and moves its edges (-U, -D, -L, -R, each by its
/// own value, the argument, or 1). A floating pane grows or shrinks by
/// the value at that edge.
fn cmd_resize_pane_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // A pane target without CANFAIL: the queue found one.
    let (Some(winlink), Some(pane)) = (ctx.target_winlink(), ctx.target_pane()) else {
        debug_assert!(false, "resize-pane without a target pane");
        return Ok(CmdFlow::Done);
    };
    let args = ctx.args();
    let op = if args.has('T') {
        PaneOp::TrimHistory(pane.id)
    } else if args.has('M') {
        PaneOp::ResizeByMouse
    } else if args.has('Z') {
        PaneOp::ToggleZoom { winlink, pane: pane.id }
    } else {
        let edges = [
            ('U', Direction::Up),
            ('D', Direction::Down),
            ('L', Direction::Left),
            ('R', Direction::Right),
        ]
        .into_iter()
        .filter(|&(flag, _)| args.has(flag))
        .map(|(flag, direction)| {
            let value = match args.get(flag) {
                Some(value) => value,
                None if args.count() == 0 => b"1",
                None => args.string(0).unwrap_or(b""),
            };
            (direction, value.to_vec())
        })
        .collect();
        PaneOp::Resize(ResizePane {
            winlink,
            pane: pane.id,
            width: args.get('x').map(<[u8]>::to_vec),
            height: args.get('y').map(<[u8]>::to_vec),
            edges,
        })
    };
    ctx.pane_op(op);
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::PaneId;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd::context::{CmdEffect, PaneInfo};
    use crate::links::WinlinkId;

    /// Runs resize-pane on pane %4 of winlink 7 and returns its change.
    fn run(flags: &[(char, Option<&str>)], values: &[&str]) -> PaneOp {
        let a = args(flags, values);
        let mut p = parts();
        p.target_winlink = Some(WinlinkId(7));
        p.target_pane = Some(PaneInfo {
            id: PaneId(4),
            exited: false,
            input_off: false,
            bracket_paste: false,
            mode: None,
            piped: false,
        });
        let mut c = ctx_with(&a, p, TestHost::default());
        cmd_resize_pane_exec(&mut c).unwrap();
        match c.take_effects().as_slice() {
            [CmdEffect::Pane(op)] => op.clone(),
            _ => panic!("not one pane change"),
        }
    }

    fn resize(width: Option<&str>, height: Option<&str>, edges: &[(Direction, &str)]) -> PaneOp {
        PaneOp::Resize(ResizePane {
            winlink: WinlinkId(7),
            pane: PaneId(4),
            width: width.map(|w| w.as_bytes().to_vec()),
            height: height.map(|h| h.as_bytes().to_vec()),
            edges: edges.iter().map(|&(d, v)| (d, v.as_bytes().to_vec())).collect(),
        })
    }

    #[test]
    fn trim_mouse_and_zoom_come_first() {
        assert_eq!(run(&[('T', None), ('M', None), ('Z', None)], &[]), PaneOp::TrimHistory(PaneId(4)));
        assert_eq!(run(&[('M', None), ('Z', None)], &[]), PaneOp::ResizeByMouse);
        assert_eq!(
            run(&[('Z', None), ('x', Some("3"))], &[]),
            PaneOp::ToggleZoom {
                winlink: WinlinkId(7),
                pane: PaneId(4)
            }
        );
    }

    #[test]
    fn sizes_and_edges() {
        assert_eq!(run(&[], &[]), resize(None, None, &[]));
        assert_eq!(run(&[('x', Some("50%")), ('y', Some("4"))], &[]), resize(Some("50%"), Some("4"), &[]));
        // In C's order U, D, L, R, each with its value, else the
        // argument, else 1.
        assert_eq!(
            run(&[('R', Some("2")), ('L', None), ('U', None)], &[]),
            resize(None, None, &[(Direction::Up, "1"), (Direction::Left, "1"), (Direction::Right, "2")])
        );
        assert_eq!(
            run(&[('D', None), ('L', Some("-3"))], &["5"]),
            resize(None, None, &[(Direction::Down, "5"), (Direction::Left, "-3")])
        );
    }
}
