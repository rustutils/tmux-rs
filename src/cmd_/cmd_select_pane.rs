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
//! select-pane and last-pane, converted to run in a [`CmdCtx`]. The
//! panes are changed by `src/pane_ops.rs`.

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdArgs, CmdCtx, CmdFlow, CmdResult};
use crate::cmd_::pane_op::{Direction, PaneOp, SelectPane};
use crate::{CmdExec, args_parse, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag};

pub static CMD_SELECT_PANE_ENTRY: cmd_entry = cmd_entry {
    name: "select-pane",
    alias: Some("selectp"),

    args: args_parse::new("DdegLlMmP:RT:t:UZ", 0, 0, None), // -P and -g deprecated
    usage: "[-DdeLlMmRUZ] [-T title] [-t target-pane]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),

    flags: cmd_flag::empty(),
    exec: CmdExec::Ctx(cmd_select_pane_exec),
    source: cmd_entry_flag::zeroed(),
};

pub static CMD_LAST_PANE_ENTRY: cmd_entry = cmd_entry {
    name: "last-pane",
    alias: Some("lastp"),

    args: args_parse::new("det:Z", 0, 0, None),
    usage: "[-deZ] [-t target-window]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_WINDOW,
        cmd_find_flags::empty(),
    ),

    flags: cmd_flag::empty(),
    exec: CmdExec::Ctx(cmd_last_pane_exec),
    source: cmd_entry_flag::zeroed(),
};

/// -e (input on) or -d (input off), -e first as C checks it.
fn input(args: CmdArgs<'_>) -> Option<bool> {
    if args.has('e') {
        Some(true)
    } else if args.has('d') {
        Some(false)
    } else {
        None
    }
}

/// last-pane: makes the target window's last pane active, or with -e
/// or -d turns its input on or off. -Z keeps a zoomed window zoomed.
fn cmd_last_pane_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // A window target without CANFAIL: the queue found one.
    let Some(winlink) = ctx.target_winlink() else {
        debug_assert!(false, "last-pane without a target winlink");
        return Ok(CmdFlow::Done);
    };
    let args = ctx.args();
    ctx.pane_op(PaneOp::LastPane {
        winlink,
        input: input(args),
        zoom: args.has('Z'),
    });
    Ok(CmdFlow::Done)
}

/// select-pane: makes the target pane, or its neighbour in a direction
/// (-L, -R, -U, -D), active, or turns its input on or off (-e, -d),
/// sets its title (-T), marks it (-m, -M clears the mark) or acts as
/// last-pane (-l). The deprecated -P sets its style and -g prints it.
fn cmd_select_pane_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    if args.has('l') {
        return cmd_last_pane_exec(ctx);
    }
    // A pane target without CANFAIL: the queue found one.
    let (Some(winlink), Some(pane)) = (ctx.target_winlink(), ctx.target_pane()) else {
        debug_assert!(false, "select-pane without a target pane");
        return Ok(CmdFlow::Done);
    };
    let session = ctx.target_session().map(|s| s.id);
    if args.has('m') || args.has('M') {
        ctx.pane_op(PaneOp::Mark {
            session,
            winlink,
            pane: pane.id,
            clear: args.has('M'),
            only_visible: args.has('m'),
        });
        return Ok(CmdFlow::Done);
    }
    let direction = [
        ('L', Direction::Left),
        ('R', Direction::Right),
        ('U', Direction::Up),
        ('D', Direction::Down),
    ]
    .into_iter()
    .find_map(|(flag, direction)| args.has(flag).then_some(direction));
    ctx.pane_op(PaneOp::Select(SelectPane {
        session,
        winlink,
        pane: pane.id,
        style: args.get('P').map(<[u8]>::to_vec),
        print_style: args.has('g'),
        direction,
        input: input(args),
        title: args.get('T').map(<[u8]>::to_vec),
        zoom: args.has('Z'),
    }));
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd_::context::{CmdEffect, PaneInfo};
    use crate::{PaneId, WinlinkId};

    /// Runs `exec` on pane %4 of winlink 7 and returns its one change.
    fn run(exec: fn(&mut CmdCtx<'_>) -> CmdResult, flags: &[(char, Option<&str>)]) -> PaneOp {
        let a = args(flags, &[]);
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
        exec(&mut c).unwrap();
        match c.take_effects().as_slice() {
            [CmdEffect::Pane(op)] => op.clone(),
            _ => panic!("not one pane change"),
        }
    }

    fn select(f: impl FnOnce(&mut SelectPane)) -> PaneOp {
        let mut select = SelectPane {
            session: None,
            winlink: WinlinkId(7),
            pane: PaneId(4),
            style: None,
            print_style: false,
            direction: None,
            input: None,
            title: None,
            zoom: false,
        };
        f(&mut select);
        PaneOp::Select(select)
    }

    #[test]
    fn last_pane_and_l() {
        let last = |input, zoom| PaneOp::LastPane {
            winlink: WinlinkId(7),
            input,
            zoom,
        };
        assert_eq!(run(cmd_last_pane_exec, &[]), last(None, false));
        assert_eq!(run(cmd_last_pane_exec, &[('e', None), ('d', None)]), last(Some(true), false));
        assert_eq!(run(cmd_last_pane_exec, &[('d', None), ('Z', None)]), last(Some(false), true));
        // -l wins over everything else.
        assert_eq!(run(cmd_select_pane_exec, &[('l', None), ('m', None)]), last(None, false));
    }

    #[test]
    fn marks() {
        let mark = |clear, only_visible| PaneOp::Mark {
            session: None,
            winlink: WinlinkId(7),
            pane: PaneId(4),
            clear,
            only_visible,
        };
        assert_eq!(run(cmd_select_pane_exec, &[('m', None)]), mark(false, true));
        assert_eq!(run(cmd_select_pane_exec, &[('M', None), ('T', Some("x"))]), mark(true, false));
    }

    #[test]
    fn selects() {
        assert_eq!(run(cmd_select_pane_exec, &[]), select(|_| {}));
        assert_eq!(
            run(cmd_select_pane_exec, &[('R', None), ('U', None), ('d', None), ('Z', None)]),
            select(|s| {
                s.direction = Some(Direction::Right);
                s.input = Some(false);
                s.zoom = true;
            })
        );
        assert_eq!(
            run(cmd_select_pane_exec, &[('P', Some("bg=red")), ('g', None), ('T', Some("#{pane_id}"))]),
            select(|s| {
                s.style = Some(b"bg=red".to_vec());
                s.print_style = true;
                s.title = Some(b"#{pane_id}".to_vec());
            })
        );
    }
}
