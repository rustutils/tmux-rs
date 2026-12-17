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
//! copy-mode and clock-mode, converted to run in a [`CmdCtx`]. The
//! modes are started by `src/modes/ops.rs`.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::find::{CmdFindFlags, CmdFindType};
use crate::cmd::mode_op::{CopyMode, Mode, ModeOp};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};
use crate::keys::codes::KEYC_IS_MOUSE;

pub static CMD_COPY_MODE_ENTRY: CmdEntry = CmdEntry {
    name: "copy-mode",
    alias: None,

    args: ArgsParse::new("dekHMqs:t:u", 0, 0, None),
    usage: "[-dekHMqu] [-s src-pane] [-t target-pane]",

    source: CmdEntryFlag::new(b's', CmdFindType::Pane, CmdFindFlags::empty()),
    target: CmdEntryFlag::new(b't', CmdFindType::Pane, CmdFindFlags::empty()),

    flags: CmdFlag::CMD_AFTERHOOK.union(CmdFlag::CMD_READONLY),
    exec: cmd_copy_mode_exec,
};

pub static CMD_CLOCK_MODE_ENTRY: CmdEntry = CmdEntry {
    name: "clock-mode",
    alias: None,

    args: ArgsParse::new("t:", 0, 0, None),
    usage: "[-t target-pane]",

    target: CmdEntryFlag::new(b't', CmdFindType::Pane, CmdFindFlags::empty()),
    source: CmdEntryFlag::NONE,

    flags: CmdFlag::CMD_AFTERHOOK,
    exec: cmd_clock_mode_exec,
};

/// The pane the command works on: the target, or with -M the pane
/// under the mouse when it is in the session of the command's client.
/// None when -M finds no such pane, and the command does nothing.
fn mode_pane(ctx: &mut CmdCtx<'_>) -> Option<crate::window::PaneId> {
    // A pane target without CANFAIL: the queue found one.
    let target = ctx.target_pane().map(|p| p.id);
    debug_assert!(target.is_some(), "a mode command without a target pane");
    if !ctx.args().has('M') {
        return target;
    }
    let pane = ctx.host().mouse_pane()?;
    let session = ctx.host().mouse_session();
    let client = ctx.client()?;
    let attached_to = ctx
        .host()
        .all_clients()
        .into_iter()
        .find(|&(id, _)| id == client.id)
        .and_then(|(_, s)| s);
    (attached_to == session).then_some(pane)
}

/// clock-mode: starts the clock in the target pane.
fn cmd_clock_mode_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    if let Some(pane) = mode_pane(ctx) {
        ctx.mode_op(ModeOp::Enter { pane, mode: Mode::Clock });
    }
    Ok(CmdFlow::Done)
}

/// copy-mode: -q leaves every mode of the target. Otherwise copy mode
/// starts in the target (with -M the pane under the mouse, where a drag
/// starts) showing the -s pane, and -u and -d page up and down.
fn cmd_copy_mode_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    if args.has('q') {
        if let Some(pane) = ctx.target_pane().map(|p| p.id) {
            ctx.mode_op(ModeOp::ResetAll(pane));
        }
        return Ok(CmdFlow::Done);
    }
    let Some(pane) = mode_pane(ctx) else {
        return Ok(CmdFlow::Done);
    };
    let source = if args.has('s') { ctx.source_pane().map_or(pane, |p| p.id) } else { pane };
    let drag = if args.has('M') { ctx.client().map(|c| c.id) } else { None };
    ctx.mode_op(ModeOp::Copy(CopyMode {
        pane,
        source,
        drag,
        page_up: args.has('u'),
        page_down: args.has('d'),
        exit_at_bottom: args.has('e'),
        line_numbers: !KEYC_IS_MOUSE(ctx.event_key()),
    }));
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd::context::{ClientInfo, PaneInfo};
    use crate::cmd::mode_op::testing::mode_ops;
    use crate::server::client::ClientId;
    use crate::window::PaneId;
    use crate::session::SessionId;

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

    fn client() -> ClientInfo {
        ClientInfo { id: ClientId(7), attached: true, control: false, read_only: false }
    }

    /// Runs `exec` with `flags`, target pane %1, source pane %2 and the
    /// client attached to $0, with the mouse over `mouse` in `session`.
    fn run(
        exec: fn(&mut CmdCtx<'_>) -> CmdResult,
        flags: &[(char, Option<&str>)],
        mouse: Option<(u32, u32)>,
    ) -> Vec<ModeOp> {
        let a = args(flags, &[]);
        let host = TestHost {
            mouse_pane: mouse.map(|(p, _)| PaneId(p)),
            mouse_session: mouse.map(|(_, s)| SessionId(s)),
            clients: vec![(ClientId(7), Some(SessionId(0)))],
            ..TestHost::default()
        };
        let mut p = parts();
        p.target_pane = Some(pane(1));
        p.source_pane = Some(pane(2));
        p.client = Some(client());
        let mut ctx = ctx_with(&a, p, host);
        assert!(exec(&mut ctx).is_ok());
        mode_ops(&mut ctx)
    }

    fn copy(pane: u32) -> CopyMode {
        CopyMode {
            pane: PaneId(pane),
            source: PaneId(pane),
            drag: None,
            page_up: false,
            page_down: false,
            exit_at_bottom: false,
            line_numbers: true,
        }
    }

    #[test]
    fn copy_mode_starts_in_the_target() {
        assert_eq!(run(cmd_copy_mode_exec, &[], None), vec![ModeOp::Copy(copy(1))]);
        let mut want = copy(1);
        want.source = PaneId(2);
        want.page_up = true;
        want.page_down = true;
        want.exit_at_bottom = true;
        assert_eq!(
            run(cmd_copy_mode_exec, &[('s', Some("%2")), ('u', None), ('d', None), ('e', None)], None),
            vec![ModeOp::Copy(want)]
        );
    }

    #[test]
    fn copy_mode_q_leaves_every_mode() {
        assert_eq!(run(cmd_copy_mode_exec, &[('q', None), ('u', None)], None), vec![ModeOp::ResetAll(PaneId(1))]);
    }

    #[test]
    fn copy_mode_m_takes_the_mouse_pane_of_the_clients_session() {
        let mut want = copy(3);
        want.drag = Some(ClientId(7));
        assert_eq!(run(cmd_copy_mode_exec, &[('M', None)], Some((3, 0))), vec![ModeOp::Copy(want)]);
        assert_eq!(run(cmd_copy_mode_exec, &[('M', None)], Some((3, 1))), vec![]);
        assert_eq!(run(cmd_copy_mode_exec, &[('M', None)], None), vec![]);
    }

    #[test]
    fn clock_mode_starts_the_clock() {
        assert_eq!(
            run(cmd_clock_mode_exec, &[], None),
            vec![ModeOp::Enter { pane: PaneId(1), mode: Mode::Clock }]
        );
    }
}
