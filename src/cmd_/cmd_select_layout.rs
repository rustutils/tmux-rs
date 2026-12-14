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
//! select-layout, next-layout and previous-layout, converted to run in a
//! [`CmdCtx`]. The layout is set by `src/window_ops.rs`.

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd_::window_op::{LayoutChoice, WindowOp};
use crate::{args_parse, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag};

pub static CMD_SELECT_LAYOUT_ENTRY: cmd_entry = cmd_entry {
    name: "select-layout",
    alias: Some("selectl"),

    args: args_parse::new("Enopt:", 0, 1, None),
    usage: "[-Enop] [-t target-pane] [layout-name]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: cmd_select_layout_exec,
    source: cmd_entry_flag::zeroed(),
};

pub static CMD_NEXT_LAYOUT_ENTRY: cmd_entry = cmd_entry {
    name: "next-layout",
    alias: Some("nextl"),

    args: args_parse::new("t:", 0, 0, None),
    usage: "[-t target-window]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_WINDOW, cmd_find_flags::empty()),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: cmd_next_layout_exec,
    source: cmd_entry_flag::zeroed(),
};

pub static CMD_PREVIOUS_LAYOUT_ENTRY: cmd_entry = cmd_entry {
    name: "previous-layout",
    alias: Some("prevl"),

    args: args_parse::new("t:", 0, 0, None),
    usage: "[-t target-window]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_WINDOW, cmd_find_flags::empty()),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: cmd_previous_layout_exec,
    source: cmd_entry_flag::zeroed(),
};

/// Records the layout change for the target window.
fn layout(ctx: &mut CmdCtx<'_>, choice: LayoutChoice) -> CmdResult {
    // Pane and window targets without CANFAIL: the queue found one.
    let Some(window) = ctx.target_window() else {
        debug_assert!(false, "a layout command without a target window");
        return Ok(CmdFlow::Done);
    };
    let pane = ctx.target_pane().map(|p| p.id);
    let client = ctx.target_client().map(|c| c.id);
    ctx.window_op(WindowOp::Layout {
        window,
        pane,
        client,
        choice,
    });
    Ok(CmdFlow::Done)
}

/// select-layout: sets the target's window to the named preset or
/// layout string, the last preset without a name, the layout before the
/// last change with -o, the next or previous preset with -n or -p, or
/// spreads out the cells around the target pane with -E.
fn cmd_select_layout_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let choice = if args.has('n') {
        LayoutChoice::Next
    } else if args.has('p') {
        LayoutChoice::Previous
    } else if args.has('E') {
        LayoutChoice::Spread
    } else {
        LayoutChoice::Named {
            name: args.string(0).map(<[u8]>::to_vec),
            undo: args.has('o'),
        }
    };
    layout(ctx, choice)
}

/// next-layout: the target window's next preset layout.
fn cmd_next_layout_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    layout(ctx, LayoutChoice::Next)
}

/// previous-layout: the target window's previous preset layout.
fn cmd_previous_layout_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    layout(ctx, LayoutChoice::Previous)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd_::window_op::testing::window_ops;
    use crate::WindowId;

    /// Runs `exec` on window @2 and returns what it chose.
    fn run(
        exec: fn(&mut CmdCtx<'_>) -> CmdResult,
        flags: &[(char, Option<&str>)],
        values: &[&str],
    ) -> LayoutChoice {
        let a = args(flags, values);
        let mut p = parts();
        p.target_window = Some(WindowId(2));
        let mut c = ctx_with(&a, p, TestHost::default());
        exec(&mut c).unwrap();
        match window_ops(&mut c).as_slice() {
            [WindowOp::Layout { window, choice, .. }] if *window == WindowId(2) => choice.clone(),
            ops => panic!("unexpected {ops:?}"),
        }
    }

    #[test]
    fn chooses_in_c_order() {
        assert_eq!(run(cmd_next_layout_exec, &[], &[]), LayoutChoice::Next);
        assert_eq!(run(cmd_previous_layout_exec, &[], &[]), LayoutChoice::Previous);
        assert_eq!(
            run(cmd_select_layout_exec, &[('n', None), ('p', None), ('E', None)], &["tiled"]),
            LayoutChoice::Next
        );
        assert_eq!(
            run(cmd_select_layout_exec, &[('p', None), ('E', None)], &[]),
            LayoutChoice::Previous
        );
        assert_eq!(
            run(cmd_select_layout_exec, &[('E', None), ('o', None)], &[]),
            LayoutChoice::Spread
        );
        assert_eq!(
            run(cmd_select_layout_exec, &[('o', None)], &["tiled"]),
            LayoutChoice::Named {
                name: Some(b"tiled".to_vec()),
                undo: true
            }
        );
        assert_eq!(
            run(cmd_select_layout_exec, &[], &[]),
            LayoutChoice::Named { name: None, undo: false }
        );
    }
}
