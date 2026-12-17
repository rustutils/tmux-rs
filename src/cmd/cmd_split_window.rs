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
//! split-window and new-pane, converted to run in a [`CmdCtx`]. The
//! pane is made by `src/pane_ops.rs`.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::pane_op::{
    FloatingArgs, ModalPane, PaneOp, SpawnRequest, SplitKind, SplitWindow, TiledSize,
};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};

pub static CMD_SPLIT_WINDOW_ENTRY: CmdEntry = CmdEntry {
    name: "split-window",
    alias: Some("splitw"),

    args: ArgsParse::new("bB:c:de:EfF:hIkl:m:p:PR:s:S:t:T:vWZ", 0, -1, None),
    usage: "[-bdefhIklPvWZ] [-B border-lines] [-c start-directory] [-e environment] [-F format] [-l size] [-m message] \
            [-p percentage] [-s style] [-S active-border-style] [-R inactive-border-style] [-T title] [-t target-pane] \
            [shell-command [argument ...]]",

    target: CmdEntryFlag::new(b't', CmdFindType::Pane, CmdFindFlags::empty()),

    flags: CmdFlag::empty(),
    exec: cmd_split_window_exec,
    source: CmdEntryFlag::NONE,
};

pub static CMD_NEW_PANE_ENTRY: CmdEntry = CmdEntry {
    name: "new-pane",
    alias: Some("newp"),

    args: ArgsParse::new("AbB:Cc:Dde:EfF:hIkl:KLMm:Op:PR:s:S:t:T:vWx:X:y:Y:Z", 0, -1, None),
    usage: "[-AbCDefhIkKLMOPvWZ] [-B border-lines] [-c start-directory] [-e environment] [-F format] [-l size] [-m message] [-p percentage] \
            [-s style] [-S active-border-style] [-R inactive-border-style] [-T title] [-x width] [-y height] [-X x-position] [-Y y-position] [-t target-pane] [shell-command [argument ...]]",

    target: CmdEntryFlag::new(b't', CmdFindType::Pane, CmdFindFlags::empty()),

    flags: CmdFlag::empty(),
    exec: cmd_new_pane_exec,
    source: CmdEntryFlag::NONE,
};

/// new-pane: as split-window, but the new pane floats above the tiled
/// ones, -x wide and -y high at -X, -Y (or half the window wide and a
/// quarter high, each new one further down and right), unless -L asks
/// for a tiled pane. With -A a floating pane floats over a zoomed
/// window and keeps it zoomed. With -M, run by a mouse drag, the
/// floating pane spans from where the drag started to the mouse and
/// follows it. -B gives the new pane its own pane-border-lines (none
/// for no border), -k keeps it after its command exits until a key is
/// pressed, -m too and with -m's message. With -O the pane is the window's modal pane: it
/// floats over a zoom and keeps the focus until it goes, and a click
/// outside (-C) or Escape or C-c (-D) closes it, and it may get every
/// key (-K). -s, -S, -R, -T and -W are as for split-window.
fn cmd_new_pane_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let kind = SplitKind::NewPane {
        tiled: args.has('L'),
        over_zoom: args.has('A'),
        mouse: args.has('M'),
        modal: args.has('O').then(|| ModalPane {
            close_on_click: args.has('C'),
            close_on_cancel: args.has('D'),
            capture_keys: args.has('K'),
        }),
        geometry: FloatingArgs::from_args(args),
    };
    split(ctx, kind)
}

/// split-window: splits the target pane, below it or beside it with -h,
/// before it with -b, across the window with -f, -l or -p big, and
/// starts the command (or the default command) in the new pane, in the
/// -c directory with the -e variables. With -I and no command the pane
/// is empty and gets the client's input (a command other than an
/// empty one is an error then), an empty command or -E leaves it empty. -d leaves the active pane as it is, -Z keeps a zoomed window
/// zoomed, -P prints the new pane with -F's format. A floating target
/// gets a floating pane next to it. -k keeps the new pane after its
/// command exits until a key is pressed, -m too and shows -m's message
/// there. -s gives the new pane its own style, -S and -R its active and
/// inactive border styles, -T its title (a format), and -W makes the
/// command wait until the pane's command exits.
fn cmd_split_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    split(ctx, SplitKind::SplitWindow)
}

/// What split-window and new-pane share.
fn split(ctx: &mut CmdCtx<'_>, kind: SplitKind) -> CmdResult {
    // A pane target without CANFAIL: the queue found one.
    let (Some(winlink), Some(pane)) = (ctx.target_winlink(), ctx.target_pane()) else {
        debug_assert!(false, "split-window without a target pane");
        return Ok(CmdFlow::Done);
    };
    let args = ctx.args();
    // 3.8: -I always reads the client's input, also with an empty
    // command, and any other command with it (or with -E) is an error.
    let input = args.has('I');
    let blank = args.count() == 1 && args.string(0) == Some(b"");
    let empty = input || blank || args.has('E');
    ctx.pane_op(PaneOp::Split(Box::new(SplitWindow {
        kind,
        session: ctx.target_session().map(|s| s.id),
        winlink,
        pane: pane.id,
        client: ctx.target_client().map(|c| c.id),
        horizontal: args.has('h'),
        before: args.has('b'),
        full: args.has('f'),
        zoom: args.has('Z'),
        size: TiledSize::from_args(args),
        spawn: SpawnRequest::from_args(args),
        empty,
        input,
        command_with_empty: empty && args.count() != 0 && !blank,
        detached: args.has('d'),
        print: args.has('P').then(|| args.get('F').map(<[u8]>::to_vec)),
        border_lines: args.get('B').map(<[u8]>::to_vec),
        keep: (args.has('k') || args.has('m')).then(|| args.get('m').map(<[u8]>::to_vec)),
        style: args.get('s').map(<[u8]>::to_vec),
        active_border_style: args.get('S').map(<[u8]>::to_vec),
        inactive_border_style: args.get('R').map(<[u8]>::to_vec),
        title: args.get('T').map(<[u8]>::to_vec),
        wait: args.has('W'),
    })));
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::PaneId;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd::context::{CmdEffect, PaneInfo};
    use crate::links::WinlinkId;

    /// Runs split-window on pane %4 of winlink 7.
    fn run(flags: &[(char, Option<&str>)], values: &[&str]) -> SplitWindow {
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
        cmd_split_window_exec(&mut c).unwrap();
        match c.take_effects().as_slice() {
            [CmdEffect::Pane(PaneOp::Split(split))] => (**split).clone(),
            _ => panic!("not one split"),
        }
    }

    #[test]
    fn layout_flags_and_size() {
        let plain = run(&[], &[]);
        assert_eq!((plain.winlink, plain.pane), (WinlinkId(7), PaneId(4)));
        assert!(!plain.horizontal && !plain.before && !plain.full && !plain.zoom && !plain.detached);
        assert_eq!(plain.size, None);
        assert_eq!(plain.print, None);

        let all = run(
            &[
                ('h', None),
                ('b', None),
                ('f', None),
                ('Z', None),
                ('d', None),
                ('l', Some("30%")),
                ('P', None),
            ],
            &[],
        );
        assert!(all.horizontal && all.before && all.full && all.zoom && all.detached);
        assert_eq!(all.size, Some(TiledSize::Size(b"30%".to_vec())));
        assert_eq!(all.print, Some(None));
    }

    #[test]
    fn command_input_and_empty_panes() {
        let cmd = run(&[('e', Some("A=1")), ('c', Some("/tmp"))], &["sleep", "9"]);
        assert!(!cmd.input && !cmd.empty && !cmd.command_with_empty);
        assert_eq!(cmd.spawn.argv, [b"sleep".to_vec(), b"9".to_vec()]);
        assert_eq!(cmd.spawn.environ, [b"A=1".to_vec()]);
        assert_eq!(cmd.spawn.cwd.as_deref(), Some(&b"/tmp"[..]));

        let input = run(&[('I', None)], &[]);
        assert!(input.input && input.empty);

        let empty = run(&[], &[""]);
        assert!(!empty.input && empty.empty);

        // -I with an empty command still reads the input, with another
        // command it is an error (when the op runs, after the unzoom).
        let blank = run(&[('I', None)], &[""]);
        assert!(blank.input && blank.empty && !blank.command_with_empty);
        let bad = run(&[('I', None)], &["sleep", "9"]);
        assert!(bad.command_with_empty);

        // -E leaves the pane empty without reading the input.
        let e = run(&[('E', None)], &[]);
        assert!(!e.input && e.empty && !e.command_with_empty);
        assert!(run(&[('E', None)], &["sleep", "9"]).command_with_empty);
    }

    #[test]
    fn styles_title_and_wait() {
        let none = run(&[], &[]);
        assert_eq!((none.style, none.title, none.wait), (None, None, false));
        let all = run(
            &[
                ('s', Some("bg=red")),
                ('S', Some("fg=blue")),
                ('R', Some("fg=green")),
                ('T', Some("#{pane_id}")),
                ('W', None),
            ],
            &[],
        );
        assert_eq!(all.style.as_deref(), Some(&b"bg=red"[..]));
        assert_eq!(all.active_border_style.as_deref(), Some(&b"fg=blue"[..]));
        assert_eq!(all.inactive_border_style.as_deref(), Some(&b"fg=green"[..]));
        assert_eq!(all.title.as_deref(), Some(&b"#{pane_id}"[..]));
        assert!(all.wait);
    }
}
