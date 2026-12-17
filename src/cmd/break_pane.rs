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
//! break-pane, converted to run in a [`CmdCtx`]. The pane is moved by
//! `src/pane/ops.rs`.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::find::{CmdFindFlags, CmdFindType};
use crate::cmd::pane_op::{BreakPane, FloatingArgs, PaneOp};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};

pub static CMD_BREAK_PANE_ENTRY: CmdEntry = CmdEntry {
    name: "break-pane",
    alias: Some("breakp"),

    args: ArgsParse::new("abdPF:n:s:t:Wx:X:y:Y:", 0, 0, None),
    usage: "[-abdPW] [-F format] [-n window-name] [-s src-pane] [-t dst-window] [-x width] [-y height] \
            [-X x-position] [-Y y-position]",

    source: CmdEntryFlag::new(b's', CmdFindType::Pane, CmdFindFlags::empty()),
    target: CmdEntryFlag::new(
        b't',
        CmdFindType::Window,
        CmdFindFlags::CMD_FIND_WINDOW_INDEX,
    ),

    flags: CmdFlag::empty(),
    exec: cmd_break_pane_exec,
};

/// break-pane: moves the source pane into a new window of the target
/// session, at the target index or (-a, -b) after or before the target
/// window. -n names the window, -d leaves the current window as it is,
/// -P prints the new pane with -F's format. With -W the pane floats in
/// the new window, -x wide and -y high at -X, -Y.
fn cmd_break_pane_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // A pane source without CANFAIL: the queue found one.
    let (Some(source), Some(source_pane)) = (ctx.source_winlink(), ctx.source_pane()) else {
        debug_assert!(false, "break-pane without a source pane");
        return Ok(CmdFlow::Done);
    };
    let args = ctx.args();
    ctx.pane_op(PaneOp::Break(BreakPane {
        source_session: ctx.source_session(),
        source,
        source_pane: source_pane.id,
        session: ctx.target_session().map(|s| s.id),
        target: ctx.target_winlink(),
        index: ctx.target_index(),
        client: ctx.target_client().map(|c| c.id),
        after: args.has('a'),
        before: args.has('b'),
        name: args.get('n').map(<[u8]>::to_vec),
        detached: args.has('d'),
        print: args.has('P').then(|| args.get('F').map(<[u8]>::to_vec)),
        float: args.has('W').then(|| FloatingArgs::from_args(args)),
    }));
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::PaneId;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd::context::{CmdEffect, PaneInfo};
    use crate::links::WinlinkId;

    /// Runs break-pane from %1 in winlink 3 to index 5.
    fn run(flags: &[(char, Option<&str>)]) -> BreakPane {
        let a = args(flags, &[]);
        let mut p = parts();
        p.source_winlink = Some(WinlinkId(3));
        p.source_pane = Some(PaneInfo {
            id: PaneId(1),
            exited: false,
            input_off: false,
            bracket_paste: false,
            mode: None,
            piped: false,
        });
        p.target_index = Some(5);
        let mut c = ctx_with(&a, p, TestHost::default());
        cmd_break_pane_exec(&mut c).unwrap();
        match c.take_effects().as_slice() {
            [CmdEffect::Pane(PaneOp::Break(op))] => op.clone(),
            _ => panic!("not one break"),
        }
    }

    #[test]
    fn flags() {
        let plain = run(&[]);
        assert_eq!(plain.source, WinlinkId(3));
        assert_eq!(plain.source_pane, PaneId(1));
        assert_eq!(plain.index, Some(5));
        assert_eq!(plain.target, None);
        assert!(!plain.after && !plain.before && !plain.detached);
        assert_eq!((plain.name, plain.print), (None, None));

        let all = run(&[
            ('a', None),
            ('b', None),
            ('d', None),
            ('n', Some("w")),
            ('P', None),
            ('F', Some("#{pane_id}")),
        ]);
        assert!(all.after && all.before && all.detached);
        assert_eq!(all.name.as_deref(), Some(&b"w"[..]));
        assert_eq!(all.print, Some(Some(b"#{pane_id}".to_vec())));
        // -F without -P prints nothing.
        assert_eq!(run(&[('F', Some("x"))]).print, None);
        assert_eq!(run(&[('P', None)]).print, Some(None));
    }
}
