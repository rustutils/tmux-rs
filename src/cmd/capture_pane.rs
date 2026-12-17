// Copyright (c) 2009 Jonathan Alvarado <radobobo@users.u8forge.net>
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
//! capture-pane and clear-history, converted to run in a [`CmdCtx`].
//! The host lends the pane's grid to `src/pane/capture.rs`. clear-history
//! is carried out by `src/modes/ops.rs`.

#![forbid(unsafe_code)]

use std::rc::Rc;

use tmux_compat::strtonum_;

use crate::arguments::ArgsParse;
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::find::{CmdFindFlags, CmdFindType};
use crate::cmd::mode_op::ModeOp;
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};
use crate::pane::capture::{Bound, CaptureRequest, CaptureScreen, escape_pending};

pub static CMD_CAPTURE_PANE_ENTRY: CmdEntry = CmdEntry {
    name: "capture-pane",
    alias: Some("capturep"),

    args: ArgsParse::new("ab:CeE:FHIJLMNpPqRS:Tt:", 0, 0, None),
    usage: "[-aCeFHIJLMNpPqRT] [-b buffer-name] [-E end-line] [-S start-line] [-t target-pane]",

    source: CmdEntryFlag::NONE,
    target: CmdEntryFlag::new(b't', CmdFindType::Pane, CmdFindFlags::empty()),

    flags: CmdFlag::CMD_AFTERHOOK,
    exec: cmd_capture_pane_exec,
};

pub static CMD_CLEAR_HISTORY_ENTRY: CmdEntry = CmdEntry {
    name: "clear-history",
    alias: Some("clearhist"),

    args: ArgsParse::new("Ht:", 0, 0, None),
    usage: "[-H] [-t target-pane]",

    source: CmdEntryFlag::NONE,
    target: CmdEntryFlag::new(b't', CmdFindType::Pane, CmdFindFlags::empty()),

    flags: CmdFlag::CMD_AFTERHOOK,
    exec: cmd_clear_history_exec,
};

/// capture-pane's errors, with C's messages.
#[derive(Debug, thiserror::Error)]
enum CaptureError {
    #[error("no alternate screen")]
    NoAlternate,
    #[error("can't write to client")]
    CantWrite,
}

/// The line -S or -E names: "-" is the edge, anything else is expanded
/// as a format and read as a number, and the default when it is not
/// one.
fn bound(ctx: &mut CmdCtx<'_>, flag: char) -> Bound {
    match ctx.args().get(flag) {
        None => Bound::Default,
        Some(b"-") => Bound::Edge,
        Some(value) => {
            let expanded = ctx.expand_target(value);
            std::str::from_utf8(&expanded)
                .ok()
                .and_then(|s| strtonum_(s, i64::from(i32::MIN), i64::from(i16::MAX)).ok())
                .map_or(Bound::Default, Bound::Line)
        }
    }
}

/// capture-pane: the lines between -S and -E of the target (with -a of
/// the screen the alternate screen saved, with -M of the screen its
/// copy mode shows, with -H their hyperlinks),
/// or with -P and without -H the input not parsed yet, or with -R every
/// line and cell of the pane's screen, with their flags and colours. -p writes them to the client, otherwise they go into a
/// new buffer (-b names it).
fn cmd_capture_pane_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // A pane target without CANFAIL: the queue found one.
    let Some(pane) = ctx.target_pane().map(|p| p.id) else {
        debug_assert!(false, "capture-pane without a target pane");
        return Ok(CmdFlow::Done);
    };
    let args = ctx.args();
    let mut data = if args.has('R') {
        ctx.host().dump_grid(pane)
    } else if args.has('P') && !args.has('H') {
        escape_pending(&ctx.host().pending_input(pane), args.has('C'))
    } else {
        let start = bound(ctx, 'S');
        let end = bound(ctx, 'E');
        let request = CaptureRequest {
            start,
            end,
            screen: if args.has('a') {
                CaptureScreen::Alternate
            } else if args.has('M') {
                CaptureScreen::Mode
            } else {
                CaptureScreen::Base
            },
            join: args.has('J'),
            sequences: args.has('e'),
            escape: args.has('C'),
            trailing_spaces: args.has('N'),
            used_only: args.has('T'),
            numbers: args.has('L'),
            times: args.has('I'),
            flags: args.has('F'),
            hyperlinks: args.has('H'),
        };
        match ctx.host().capture(pane, &request) {
            Some(data) => data,
            None if args.has('q') => Vec::new(),
            None => return Err(CaptureError::NoAlternate.into()),
        }
    };
    if args.has('p') {
        if data.last() == Some(&b'\n') {
            data.pop();
        }
        // C reads the client without a check, and a command without
        // one (from the configuration) would crash there.
        let Some(client) = ctx.client() else {
            return Err(CaptureError::CantWrite.into());
        };
        if !client.control && !ctx.host().can_print(client.id) {
            return Err(CaptureError::CantWrite.into());
        }
        ctx.client_output(client.id, data);
    } else {
        let name = args.get('b');
        ctx.paste().set(name, Rc::from(data))?;
    }
    Ok(CmdFlow::Done)
}

/// clear-history: leaves the target's modes and drops its history, with
/// -H also its hyperlinks.
fn cmd_clear_history_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let Some(pane) = ctx.target_pane().map(|p| p.id) else {
        debug_assert!(false, "clear-history without a target pane");
        return Ok(CmdFlow::Done);
    };
    let hyperlinks = ctx.args().has('H');
    ctx.mode_op(ModeOp::ClearHistory { pane, hyperlinks });
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts, paste_events};
    use crate::cmd::context::{ClientInfo, CmdEffect, PaneInfo};
    use crate::cmd::mode_op::testing::mode_ops;
    use crate::paste::PasteEvent;
    use crate::server::client::ClientId;
    use crate::window::PaneId;

    fn pane() -> PaneInfo {
        PaneInfo {
            id: PaneId(1),
            exited: false,
            input_off: false,
            bracket_paste: false,
            mode: None,
            piped: false,
        }
    }

    struct Run {
        result: Result<(), String>,
        effects: Vec<CmdEffect>,
        requests: Vec<(PaneId, CaptureRequest)>,
    }

    /// Runs capture-pane with `flags` on pane %1 for a client that is
    /// `control` (none when None), with `captured` as the pane's text.
    fn run(flags: &[(char, Option<&str>)], client: Option<bool>, captured: Option<&[u8]>) -> Run {
        let a = args(flags, &[]);
        let mut p = parts();
        p.target_pane = Some(pane());
        p.client = client.map(|control| ClientInfo {
            id: ClientId(4),
            attached: false,
            control,
            read_only: false,
        });
        let requests = Rc::default();
        let host = TestHost {
            plain: true,
            capture_requests: Rc::clone(&requests),
            captured: captured.map(<[u8]>::to_vec),
            pending: b"a\x1bb".to_vec(),
            can_print: true,
            ..TestHost::default()
        };
        let mut c = ctx_with(&a, p, host);
        let result = cmd_capture_pane_exec(&mut c).map(|_| ()).map_err(|e| e.to_string());
        let effects = c.take_effects();
        drop(c);
        let requests = Rc::try_unwrap(requests).expect("one owner").into_inner();
        Run { result, effects, requests }
    }

    #[test]
    fn prints_the_lines_without_the_last_newline() {
        let r = run(&[('p', None)], Some(false), Some(b"one\ntwo\n"));
        assert_eq!(r.result, Ok(()));
        assert!(matches!(&r.effects[..], [CmdEffect::ClientOutput { client: ClientId(4), data }] if data == b"one\ntwo"));
    }

    #[test]
    fn asks_for_the_lines_given() {
        let r = run(
            &[('p', None), ('S', Some("-")), ('E', Some("-3")), ('J', None), ('e', None), ('a', None)],
            Some(false),
            Some(b""),
        );
        let (pane, request) = r.requests[0];
        assert_eq!(pane, PaneId(1));
        assert_eq!(request.start, Bound::Edge);
        assert_eq!(request.end, Bound::Line(-3));
        assert!(request.join && request.sequences);
        assert_eq!(request.screen, CaptureScreen::Alternate);
        let r = run(&[('p', None), ('M', None)], Some(false), Some(b""));
        assert_eq!(r.requests[0].1.screen, CaptureScreen::Mode);
        let r = run(&[('p', None), ('M', None), ('a', None)], Some(false), Some(b""));
        assert_eq!(r.requests[0].1.screen, CaptureScreen::Alternate);
        assert!(!request.escape && !request.trailing_spaces && !request.used_only);
        assert!(!request.numbers && !request.times && !request.flags);
        let r = run(&[('p', None), ('L', None), ('I', None), ('F', None)], Some(false), Some(b""));
        assert!(r.requests[0].1.numbers && r.requests[0].1.times && r.requests[0].1.flags);
        let r = run(&[('p', None), ('S', Some("x")), ('E', Some("40000"))], Some(false), Some(b""));
        assert_eq!((r.requests[0].1.start, r.requests[0].1.end), (Bound::Default, Bound::Default));
    }

    #[test]
    fn without_an_alternate_screen() {
        let r = run(&[('p', None), ('a', None)], Some(false), None);
        assert_eq!(r.result, Err("no alternate screen".to_string()));
        let r = run(&[('p', None), ('a', None), ('q', None)], Some(false), None);
        assert!(matches!(&r.effects[..], [CmdEffect::ClientOutput { data, .. }] if data.is_empty()));
    }

    #[test]
    fn pending_input_escaped() {
        let r = run(&[('p', None), ('P', None), ('C', None)], Some(true), None);
        assert!(matches!(&r.effects[..], [CmdEffect::ClientOutput { data, .. }] if data == b"a\\033b"));
    }

    #[test]
    fn without_a_client_it_cannot_print() {
        let r = run(&[('p', None)], None, Some(b"x\n"));
        assert_eq!(r.result, Err("can't write to client".to_string()));
    }

    #[test]
    fn without_p_into_a_buffer() {
        let r = run(&[('b', Some("named"))], None, Some(b"x\n"));
        assert_eq!(r.result, Ok(()));
        let events = paste_events(&r.effects);
        assert!(matches!(&events[..], [PasteEvent::Changed(name)] if name == "named"), "{events:?}");
    }

    #[test]
    fn clear_history_leaves_the_modes() {
        let a = args(&[('H', None)], &[]);
        let mut p = parts();
        p.target_pane = Some(pane());
        let mut c = ctx_with(&a, p, TestHost::default());
        assert!(cmd_clear_history_exec(&mut c).is_ok());
        assert_eq!(mode_ops(&mut c), vec![ModeOp::ClearHistory { pane: PaneId(1), hyperlinks: true }]);
    }
}
