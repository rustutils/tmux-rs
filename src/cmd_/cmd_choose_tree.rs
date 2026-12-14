// Copyright (c) 2012 Thomas Adam <thomas@xteddy.org>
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
//! choose-tree, choose-client, choose-buffer and customize-mode,
//! converted to run in a [`CmdCtx`]. The modes are started by
//! `src/mode_ops.rs` and read the command's arguments.

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdArgs, CmdCtx, CmdFlow, CmdResult};
use crate::cmd_::mode_op::{Mode, ModeOp};
use crate::sort::{SortError, SortOrder};
use crate::{
    args_parse, args_parse_type, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag,
};

pub static CMD_CHOOSE_TREE_ENTRY: cmd_entry = cmd_entry {
    name: "choose-tree",
    alias: None,

    args: args_parse::new("F:f:GhK:kNO:rst:wyZ", 0, 1, Some(cmd_choose_tree_args_parse)),
    usage: "[-GhkNrswZ] [-F format] [-f filter] [-K key-format] [-O sort-order] [-t target-pane] [template]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),
    source: cmd_entry_flag::zeroed(),

    flags: cmd_flag::empty(),
    exec: cmd_choose_tree_exec,
};

pub static CMD_CHOOSE_CLIENT_ENTRY: cmd_entry = cmd_entry {
    name: "choose-client",
    alias: None,

    args: args_parse::new("F:f:hiK:kNO:rt:yZ", 0, 1, Some(cmd_choose_tree_args_parse)),
    usage: "[-hikNrZ] [-F format] [-f filter] [-K key-format] [-O sort-order] [-t target-pane] [template]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),
    source: cmd_entry_flag::zeroed(),

    flags: cmd_flag::empty(),
    exec: cmd_choose_client_exec,
};

pub static CMD_CHOOSE_BUFFER_ENTRY: cmd_entry = cmd_entry {
    name: "choose-buffer",
    alias: None,

    args: args_parse::new("F:f:K:kNO:rt:yZ", 0, 1, Some(cmd_choose_tree_args_parse)),
    usage: "[-kNrZ] [-F format] [-f filter] [-K key-format] [-O sort-order] [-t target-pane] [template]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),
    source: cmd_entry_flag::zeroed(),

    flags: cmd_flag::empty(),
    exec: cmd_choose_buffer_exec,
};

pub static CMD_CUSTOMIZE_MODE_ENTRY: cmd_entry = cmd_entry {
    name: "customize-mode",
    alias: None,

    args: args_parse::new("F:f:kNt:yZ", 0, 0, None),
    usage: "[-kNZ] [-F format] [-f filter] [-t target-pane]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),
    source: cmd_entry_flag::zeroed(),

    flags: cmd_flag::empty(),
    exec: cmd_customize_mode_exec,
};

pub static CMD_SWITCH_MODE_ENTRY: cmd_entry = cmd_entry {
    name: "switch-mode",
    alias: None,

    args: args_parse::new("F:kst:wZ", 0, 1, Some(cmd_choose_tree_args_parse)),
    usage: "[-kswZ] [-F format] [-t target-pane] [command]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),
    source: cmd_entry_flag::zeroed(),

    flags: cmd_flag::empty(),
    exec: cmd_switch_mode_exec,
};

/// The template is a command to run on the chosen item.
fn cmd_choose_tree_args_parse(_args: CmdArgs<'_>, _idx: u32) -> args_parse_type {
    args_parse_type::ARGS_PARSE_COMMANDS_OR_STRING
}

/// Checks -O (3.8 does before anything else) and starts `mode` in the
/// target pane. The mode reads -F, -f, -K, -O, -r, -N, -Z and the
/// template itself.
fn choose(ctx: &mut CmdCtx<'_>, mode: Mode) -> CmdResult {
    if let Some(order) = ctx.args().get('O') {
        let known = std::str::from_utf8(order).ok().and_then(SortOrder::from_name);
        if known.is_none() {
            return Err(SortError::InvalidOrder.into());
        }
    }
    // A pane target without CANFAIL: the queue found one.
    let Some(pane) = ctx.target_pane().map(|p| p.id) else {
        debug_assert!(false, "a choose command without a target pane");
        return Ok(CmdFlow::Done);
    };
    if mode == Mode::Buffer && ctx.paste().is_empty() {
        return Ok(CmdFlow::Done);
    }
    ctx.mode_op(ModeOp::Enter { pane, mode });
    Ok(CmdFlow::Done)
}

/// choose-tree: the sessions, windows and panes as a tree.
fn cmd_choose_tree_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    choose(ctx, Mode::Tree)
}

/// choose-client: the attached clients, when there are any.
fn cmd_choose_client_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    choose(ctx, Mode::Client)
}

/// choose-buffer: the paste buffers, when there are any.
fn cmd_choose_buffer_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    choose(ctx, Mode::Buffer)
}

/// customize-mode: the options and key bindings.
fn cmd_customize_mode_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    choose(ctx, Mode::Customize)
}

/// switch-mode: the sessions, or the windows with -w, to search.
fn cmd_switch_mode_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    choose(ctx, Mode::Switch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PaneId;
    use crate::cmd_::context::PaneInfo;
    use crate::cmd_::context::testing::{args, ctx, parts};
    use crate::cmd_::mode_op::testing::mode_ops;
    use std::rc::Rc;

    /// Runs `exec` with `flags` on target pane %1, with a buffer when
    /// `buffer`.
    fn run(
        exec: fn(&mut CmdCtx<'_>) -> CmdResult,
        flags: &[(char, Option<&str>)],
        buffer: bool,
    ) -> Result<Vec<ModeOp>, String> {
        let a = args(flags, &[]);
        let mut p = parts();
        p.target_pane = Some(PaneInfo {
            id: PaneId(1),
            exited: false,
            input_off: false,
            bracket_paste: false,
            mode: None,
            piped: false,
        });
        let mut c = ctx(&a, p);
        if buffer {
            c.paste().set(Some(b"named"), Rc::from(&b"text"[..])).unwrap();
            c.take_effects();
        }
        exec(&mut c).map_err(|e| e.to_string())?;
        Ok(mode_ops(&mut c))
    }

    fn enter(mode: Mode) -> Vec<ModeOp> {
        vec![ModeOp::Enter { pane: PaneId(1), mode }]
    }

    #[test]
    fn each_command_starts_its_mode() {
        assert_eq!(run(cmd_choose_tree_exec, &[], false), Ok(enter(Mode::Tree)));
        assert_eq!(run(cmd_choose_client_exec, &[], false), Ok(enter(Mode::Client)));
        assert_eq!(run(cmd_choose_buffer_exec, &[], true), Ok(enter(Mode::Buffer)));
        assert_eq!(run(cmd_choose_buffer_exec, &[('O', Some("name"))], true), Ok(enter(Mode::Buffer)));
        assert_eq!(run(cmd_customize_mode_exec, &[], false), Ok(enter(Mode::Customize)));
        assert_eq!(run(cmd_switch_mode_exec, &[], false), Ok(enter(Mode::Switch)));
    }

    #[test]
    fn choose_buffer_without_buffers_does_nothing() {
        assert_eq!(run(cmd_choose_buffer_exec, &[], false), Ok(vec![]));
    }

    #[test]
    fn a_bad_sort_order_fails_first() {
        let bad = [('O', Some("bogus"))];
        assert_eq!(run(cmd_choose_tree_exec, &bad, false), Err("invalid sort order".to_string()));
        assert_eq!(run(cmd_choose_buffer_exec, &bad, false), Err("invalid sort order".to_string()));
        assert_eq!(run(cmd_choose_tree_exec, &[('O', Some("Name"))], false), Ok(enter(Mode::Tree)));
    }
}
