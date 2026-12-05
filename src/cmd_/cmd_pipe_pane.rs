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
//! pipe-pane, converted to run in a [`CmdCtx`]. The pipe itself is
//! `src/pane_pipe.rs`.

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult, FormatEntities, PipeStart};
use crate::{CmdExec, args_parse, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag};

pub static CMD_PIPE_PANE_ENTRY: cmd_entry = cmd_entry {
    name: "pipe-pane",
    alias: Some("pipep"),

    args: args_parse::new("IOot:", 0, 1, None),
    usage: "[-IOo] [-t target-pane] [shell-command]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),
    source: cmd_entry_flag::zeroed(),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: CmdExec::Ctx(cmd_pipe_pane_exec),
};

/// What pipe-pane refuses, with C's message. The pipe's own failures
/// (socketpair, fork) come from the effect.
#[derive(Debug, thiserror::Error)]
pub enum PipePaneError {
    #[error("target pane has exited")]
    Exited,
}

/// pipe-pane: closes the target pane's pipe and starts a new one with
/// the shell command, unless there is none or it is empty, or -o is
/// given and the pane had a pipe (so -o toggles). -I sends the
/// command's output to the pane, -O the pane's output to the command,
/// neither is -O.
///
/// The command is expanded for the target with strftime conversions.
/// C expands it after it made the socket pair, so a socket pair that
/// fails here has run the expansion (and any #() in it) where C did
/// not.
fn cmd_pipe_pane_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    // A pane target without CANFAIL: the queue found one.
    let Some(pane) = ctx.target_pane() else {
        debug_assert!(false, "pipe-pane without a target pane");
        return Ok(CmdFlow::Done);
    };
    if pane.exited {
        return Err(PipePaneError::Exited.into());
    }

    let command = args.string(0).filter(|c| !c.is_empty());
    let start = match command {
        Some(_) if args.has('o') && pane.piped => None,
        None => None,
        Some(template) => {
            let entities = FormatEntities {
                client: ctx.target_client().map(|c| c.id),
                session: ctx.target_session().map(|s| s.id),
                winlink: ctx.target_winlink(),
                pane: Some(pane.id),
            };
            let command = ctx.host().expand_with_time(&entities, false, template);
            let input = args.has('I');
            Some(PipeStart {
                command,
                input,
                output: !input || args.has('O'),
            })
        }
    };
    ctx.pipe_pane(pane.id, start);
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PaneId;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd_::context::{CmdCtxParts, CmdEffect, PaneInfo};

    fn target(exited: bool, piped: bool) -> CmdCtxParts {
        let mut p = parts();
        p.target_pane = Some(PaneInfo {
            id: PaneId(3),
            exited,
            input_off: false,
            bracket_paste: false,
            mode: None,
            piped,
        });
        p
    }

    /// Runs pipe-pane and returns what it starts, or its error.
    fn run(
        flags: &[(char, Option<&str>)],
        values: &[&str],
        p: CmdCtxParts,
    ) -> Result<Option<(String, bool, bool)>, String> {
        let a = args(flags, values);
        let mut c = ctx_with(&a, p, TestHost {
            plain: true,
            ..TestHost::default()
        });
        if let Err(e) = cmd_pipe_pane_exec(&mut c) {
            return Err(e.to_string());
        }
        match c.take_effects().as_slice() {
            [CmdEffect::PipePane { pane: PaneId(3), start }] => Ok(start
                .as_ref()
                .map(|s| (String::from_utf8_lossy(&s.command).into_owned(), s.input, s.output))),
            _ => panic!("not one PipePane effect"),
        }
    }

    #[test]
    fn directions() {
        assert_eq!(run(&[], &["cat"], target(false, false)), Ok(Some(("cat".into(), false, true))));
        assert_eq!(run(&[('O', None)], &["cat"], target(false, false)), Ok(Some(("cat".into(), false, true))));
        assert_eq!(run(&[('I', None)], &["cat"], target(false, false)), Ok(Some(("cat".into(), true, false))));
        assert_eq!(
            run(&[('I', None), ('O', None)], &["cat"], target(false, false)),
            Ok(Some(("cat".into(), true, true)))
        );
    }

    #[test]
    fn closing_and_toggling() {
        assert_eq!(run(&[], &[], target(false, true)), Ok(None));
        assert_eq!(run(&[], &[""], target(false, true)), Ok(None));
        assert_eq!(run(&[('o', None)], &["cat"], target(false, true)), Ok(None));
        assert_eq!(run(&[('o', None)], &["cat"], target(false, false)), Ok(Some(("cat".into(), false, true))));
    }

    #[test]
    fn an_exited_pane_is_refused() {
        assert_eq!(run(&[], &["cat"], target(true, false)), Err("target pane has exited".into()));
    }
}
