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
//! rotate-window, converted to run in a [`CmdCtx`]. The panes are
//! moved by `src/pane_ops.rs`.

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd_::pane_op::PaneOp;
use crate::{CmdExec, args_parse, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag};

pub static CMD_ROTATE_WINDOW_ENTRY: cmd_entry = cmd_entry {
    name: "rotate-window",
    alias: Some("rotatew"),

    args: args_parse::new("Dt:UZ", 0, 0, None),
    usage: "[-DUZ] [-t target-window]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_WINDOW,
        cmd_find_flags::empty(),
    ),

    flags: cmd_flag::empty(),
    exec: CmdExec::Ctx(cmd_rotate_window_exec),
    source: cmd_entry_flag::zeroed(),
};

/// rotate-window: moves every pane of the target window one place up
/// (or down with -D), and the pane after (before) the active one
/// becomes active and the command's current pane. -Z keeps a zoomed
/// window zoomed.
fn cmd_rotate_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // A window target without CANFAIL: the queue found one.
    let Some(winlink) = ctx.target_winlink() else {
        debug_assert!(false, "rotate-window without a target winlink");
        return Ok(CmdFlow::Done);
    };
    let args = ctx.args();
    ctx.pane_op(PaneOp::Rotate {
        winlink,
        down: args.has('D'),
        zoom: args.has('Z'),
    });
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WinlinkId;
    use crate::cmd_::context::CmdEffect;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts};

    fn run(flags: &[(char, Option<&str>)]) -> PaneOp {
        let a = args(flags, &[]);
        let mut p = parts();
        p.target_winlink = Some(WinlinkId(7));
        let mut c = ctx_with(&a, p, TestHost::default());
        cmd_rotate_window_exec(&mut c).unwrap();
        match c.take_effects().as_slice() {
            [CmdEffect::Pane(op)] => op.clone(),
            _ => panic!("not one pane change"),
        }
    }

    #[test]
    fn up_down_and_zoom() {
        let rotate = |down, zoom| PaneOp::Rotate {
            winlink: WinlinkId(7),
            down,
            zoom,
        };
        assert_eq!(run(&[]), rotate(false, false));
        assert_eq!(run(&[('U', None)]), rotate(false, false));
        assert_eq!(run(&[('D', None), ('Z', None)]), rotate(true, true));
    }
}
