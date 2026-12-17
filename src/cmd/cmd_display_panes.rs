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
//! display-panes: starts panes-mode (`src/window_panes/mod.rs`) in the
//! target pane, as 3.8 does through choose-tree's exec. What 3.8's
//! mode init reads from the queue item is worked out here and recorded
//! as a `ModeOp::Panes`.

#![forbid(unsafe_code)]

use crate::arguments::{ArgsParse, ArgsParseType};
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdArgs, CmdCtx, CmdFlow, CmdResult};
use crate::cmd::mode_op::{ModeOp, PanesStart};
use crate::cmd::options_access::OptionTree;
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};
use crate::compat::strtonum_;

pub static CMD_DISPLAY_PANES_ENTRY: CmdEntry = CmdEntry {
    name: "display-panes",
    alias: Some("displayp"),

    args: ArgsParse::new("d:kNs:t:Z", 0, 1, Some(cmd_display_panes_args_parse)),
    usage: "[-kNZ] [-d duration] [-s source-window] [-t target-pane] [template]",

    source: CmdEntryFlag::new(b's', CmdFindType::Window, CmdFindFlags::empty()),
    target: CmdEntryFlag::new(b't', CmdFindType::Pane, CmdFindFlags::empty()),

    flags: CmdFlag::CMD_AFTERHOOK,
    exec: cmd_display_panes_exec,
};

fn cmd_display_panes_args_parse(_: CmdArgs<'_>, _: u32) -> ArgsParseType {
    ArgsParseType::CommandsOrString
}

/// The template run for the chosen pane without one.
const DEFAULT_TEMPLATE: &[u8] = b"select-pane -t \"%%%\"";

/// -d as milliseconds, or the error 3.8's init prints.
fn delay(text: &[u8]) -> Result<u32, String> {
    let number = std::str::from_utf8(text)
        .map_err(|_| "invalid")
        .and_then(|text| {
            strtonum_(text, 0, i64::from(u32::MAX)).map_err(|e| e.to_str().expect("strtonum's reasons are ASCII"))
        })
        .map_err(|reason| format!("delay {reason}"))?;
    Ok(u32::try_from(number).expect("in range"))
}

/// Starts panes-mode in the target pane. Nothing happens when it shows
/// panes-mode already (3.8's `window_pane_set_mode` stops before the
/// init). A bad -d is printed without failing the command, as 3.8's
/// init prints it and the exec goes on.
fn cmd_display_panes_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // A pane target without CANFAIL: the queue found one.
    let (Some(pane), Some(window)) = (ctx.target_pane(), ctx.target_window()) else {
        debug_assert!(false, "display-panes without a target pane");
        return Ok(CmdFlow::Done);
    };
    if pane.mode.is_some_and(|m| m.name == "panes-mode") {
        return Ok(CmdFlow::Done);
    }

    let args = ctx.args();
    let delay = match args.get('d') {
        Some(text) => match delay(text) {
            Ok(delay) => delay,
            Err(error) => {
                ctx.error(error);
                return Ok(CmdFlow::Done);
            }
        },
        None => ctx
            .options()
            .get(OptionTree::Window(window), "display-panes-time")
            .and_then(|o| std::str::from_utf8(&o.value).ok()?.parse().ok())
            .unwrap_or(0),
    };

    let template = ctx.host().prepare_commands(0, Some(DEFAULT_TEMPLATE), false, false);
    let (source_session, source_window) = if args.has('s') {
        (ctx.source_session(), ctx.source_window().unwrap_or(window))
    } else {
        (ctx.target_session().map(|s| s.id), window)
    };
    ctx.mode_op(ModeOp::Panes(PanesStart {
        pane: pane.id,
        session: ctx.target_session().map(|s| s.id),
        source_session,
        source_window,
        delay,
        ignore_keys: args.has('N'),
        zoom: !args.has('Z'),
        template,
    }));
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd::context::{CmdEffect, PaneInfo, PaneMode, SessionInfo};
    use crate::cmd::options_access::{OptionView, TestOptions};
    use crate::cmd::wait::PreparedCommands;
    use crate::environ::Environ;
    use crate::window::{PaneId, WindowId};
    use crate::session::SessionId;

    /// Runs display-panes with `flags` and `values` on target pane %1
    /// of window @4 in session $2 (source $3 and @5), whose window's
    /// display-panes-time is 700, with `mode` on in the pane.
    fn run(flags: &[(char, Option<&str>)], values: &[&str], mode: Option<&'static str>) -> Vec<CmdEffect> {
        let a = args(flags, values);
        let time = OptionView {
            name: "display-panes-time".into(),
            value: b"700".to_vec(),
            ..OptionView::default()
        };
        let host = TestHost {
            commands: values.iter().map(|v| v.as_bytes().to_vec()).collect(),
            options: TestOptions::default().with(OptionTree::Window(WindowId(4)), time),
            ..TestHost::default()
        };
        let mut p = parts();
        p.target_pane = Some(PaneInfo {
            id: PaneId(1),
            exited: false,
            input_off: false,
            bracket_paste: false,
            mode: mode.map(|name| PaneMode { name, has_command: false }),
            piped: false,
        });
        p.target_window = Some(WindowId(4));
        p.target_session = Some(SessionInfo {
            id: SessionId(2),
            environ: Rc::new(Environ::default()),
        });
        p.source_session = Some(SessionId(3));
        p.source_window = Some(WindowId(5));
        let mut ctx = ctx_with(&a, p, host);
        assert!(cmd_display_panes_exec(&mut ctx).is_ok());
        ctx.take_effects()
    }

    fn start() -> PanesStart {
        PanesStart {
            pane: PaneId(1),
            session: Some(SessionId(2)),
            source_session: Some(SessionId(2)),
            source_window: WindowId(4),
            delay: 700,
            ignore_keys: false,
            zoom: true,
            template: PreparedCommands::text(DEFAULT_TEMPLATE),
        }
    }

    fn started(effects: Vec<CmdEffect>) -> PanesStart {
        match <[CmdEffect; 1]>::try_from(effects) {
            Ok([CmdEffect::Mode(ModeOp::Panes(start))]) => start,
            _ => panic!("display-panes did not start the mode"),
        }
    }

    #[test]
    fn display_panes_starts_the_mode_in_the_target() {
        assert_eq!(started(run(&[], &[], None)), start());
        // Over another mode, which it stacks on.
        assert_eq!(started(run(&[], &[], Some("copy-mode"))), start());
    }

    #[test]
    fn display_panes_takes_its_flags_and_template() {
        let want = PanesStart {
            source_session: Some(SessionId(3)),
            source_window: WindowId(5),
            delay: 0,
            ignore_keys: true,
            zoom: false,
            template: PreparedCommands::text(b"kill-pane -t %%"),
            ..start()
        };
        let flags = [('d', Some("0")), ('N', None), ('Z', None), ('s', Some(":1"))];
        assert_eq!(started(run(&flags, &["kill-pane -t %%"], None)), want);
    }

    #[test]
    fn a_bad_delay_is_an_error_that_does_not_fail() {
        let effects = run(&[('d', Some("x"))], &[], None);
        assert!(matches!(&effects[..], [CmdEffect::Error(e)] if e == "delay invalid"));
        let effects = run(&[('d', Some("4294967296"))], &[], None);
        assert!(matches!(&effects[..], [CmdEffect::Error(e)] if e == "delay too large"));
    }

    #[test]
    fn nothing_happens_while_the_pane_shows_the_mode() {
        // Not even the error: 3.8's init never runs.
        assert!(run(&[('d', Some("x"))], &[], Some("panes-mode")).is_empty());
    }
}
