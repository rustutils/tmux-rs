// Copyright (c) 2011 George Nachman <tmux@georgester.com>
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
//! join-pane and move-pane, converted to run in a [`CmdCtx`]. The pane
//! is moved by `src/pane_ops.rs`.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::pane_op::{Direction, FloatingMove, JoinPane, MoveFloating, PaneOp, TiledSize};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};

pub static CMD_JOIN_PANE_ENTRY: CmdEntry = CmdEntry {
    name: "join-pane",
    alias: Some("joinp"),

    args: ArgsParse::new("bdfhvp:l:s:t:", 0, 0, None),
    usage: "[-bdfhv] [-l size] [-s src-pane] [-t dst-pane]",

    source: CmdEntryFlag::new(
        b's',
        CmdFindType::Pane,
        CmdFindFlags::CMD_FIND_DEFAULT_MARKED,
    ),
    target: CmdEntryFlag::new(b't', CmdFindType::Pane, CmdFindFlags::empty()),

    flags: CmdFlag::empty(),
    exec: cmd_join_pane_exec,
};

pub static CMD_MOVE_PANE_ENTRY: CmdEntry = CmdEntry {
    name: "move-pane",
    alias: Some("movep"),

    args: ArgsParse::new("bdD::fhMvl:L::P:R::s:t:U::X:Y:z:", 0, 0, None),
    usage: "[-bdfhMv] [-D lines] [-l size] [-L columns] [-P position] [-R columns] [-s src-pane] [-t dst-pane] \
            [-U lines] [-X x-position] [-Y y-position] [-z z-index]",

    source: CmdEntryFlag::new(
        b's',
        CmdFindType::Pane,
        CmdFindFlags::CMD_FIND_DEFAULT_MARKED,
    ),
    target: CmdEntryFlag::new(b't', CmdFindType::Pane, CmdFindFlags::empty()),

    flags: CmdFlag::empty(),
    exec: cmd_move_pane_exec,
};

/// Moves the source pane (-s, by default the marked pane) into a split
/// of the target pane: below it, beside it with -h, before it with -b,
/// across the window with -f, -l or -p big. -d leaves the active pane
/// and window as they are.
fn join(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // Pane targets without CANFAIL: the queue found both.
    let (Some(source), Some(source_pane), Some(target), Some(target_pane)) = (
        ctx.source_winlink(),
        ctx.source_pane(),
        ctx.target_winlink(),
        ctx.target_pane(),
    ) else {
        debug_assert!(false, "join-pane without its panes");
        return Ok(CmdFlow::Done);
    };
    let args = ctx.args();
    ctx.pane_op(PaneOp::Join(JoinPane {
        source,
        source_pane: source_pane.id,
        session: ctx.target_session().map(|s| s.id),
        target,
        target_pane: target_pane.id,
        horizontal: args.has('h'),
        before: args.has('b'),
        full: args.has('f'),
        size: TiledSize::from_args(args),
        detached: args.has('d'),
    }));
    Ok(CmdFlow::Done)
}

/// join-pane: see [`join`].
fn cmd_join_pane_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    join(ctx)
}

/// move-pane: as join-pane, or with -P, -z, -X, -Y, -U, -D, -L or -R
/// moves the target pane, which must float: see [`FloatingMove`]. With
/// -M a floating pane under the mouse follows it.
fn cmd_move_pane_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    if args.has('M') {
        ctx.pane_op(PaneOp::MoveByMouse);
        return Ok(CmdFlow::Done);
    }
    if !['P', 'z', 'X', 'Y', 'U', 'D', 'L', 'R'].iter().any(|&f| args.has(f)) {
        return join(ctx);
    }
    // A pane target without CANFAIL: the queue found one.
    let (Some(winlink), Some(pane)) = (ctx.target_winlink(), ctx.target_pane()) else {
        debug_assert!(false, "move-pane without a target pane");
        return Ok(CmdFlow::Done);
    };
    let get = |f| args.get(f).map(<[u8]>::to_vec);
    let how = if let Some(place) = get('P') {
        FloatingMove::Place(place)
    } else if let Some(z) = get('z') {
        FloatingMove::ZIndex(z)
    } else {
        let edges = [('U', Direction::Up), ('D', Direction::Down), ('L', Direction::Left), ('R', Direction::Right)]
            .into_iter()
            .filter(|&(f, _)| args.has(f))
            .map(|(f, d)| (d, get(f)))
            .collect();
        FloatingMove::Move { x: get('X'), y: get('Y'), edges }
    };
    ctx.pane_op(PaneOp::MoveFloating(MoveFloating { winlink, pane: pane.id, how }));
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

    /// Runs `exec` from %1 in winlink 3 to %2 in winlink 4.
    fn run(exec: fn(&mut CmdCtx<'_>) -> CmdResult, flags: &[(char, Option<&str>)]) -> PaneOp {
        let a = args(flags, &[]);
        let mut p = parts();
        p.source_winlink = Some(WinlinkId(3));
        p.source_pane = Some(pane(1));
        p.target_winlink = Some(WinlinkId(4));
        p.target_pane = Some(pane(2));
        let mut c = ctx_with(&a, p, TestHost::default());
        exec(&mut c).unwrap();
        match c.take_effects().as_slice() {
            [CmdEffect::Pane(op)] => op.clone(),
            _ => panic!("not one pane change"),
        }
    }

    fn join(f: impl FnOnce(&mut JoinPane)) -> PaneOp {
        let mut join = JoinPane {
            source: WinlinkId(3),
            source_pane: PaneId(1),
            session: None,
            target: WinlinkId(4),
            target_pane: PaneId(2),
            horizontal: false,
            before: false,
            full: false,
            size: None,
            detached: false,
        };
        f(&mut join);
        PaneOp::Join(join)
    }

    #[test]
    fn flags_and_sizes() {
        assert_eq!(run(cmd_join_pane_exec, &[]), join(|_| {}));
        assert_eq!(run(cmd_move_pane_exec, &[]), join(|_| {}));
        assert_eq!(run(cmd_move_pane_exec, &[('M', None), ('X', Some("3"))]), PaneOp::MoveByMouse);
        assert_eq!(
            run(cmd_join_pane_exec, &[('h', None), ('b', None), ('f', None), ('d', None)]),
            join(|j| {
                j.horizontal = true;
                j.before = true;
                j.full = true;
                j.detached = true;
            })
        );
        // -l wins over -p.
        assert_eq!(
            run(cmd_join_pane_exec, &[('p', Some("30")), ('l', Some("5"))]),
            join(|j| j.size = Some(TiledSize::Size(b"5".to_vec())))
        );
        assert_eq!(
            run(cmd_move_pane_exec, &[('p', Some("30"))]),
            join(|j| j.size = Some(TiledSize::Percentage(b"30".to_vec())))
        );
    }
}
