// Copyright (c) 2009 Tiago Cunha <me@tiagocunha.org>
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
//! if-shell: runs a shell command, or with -F looks at a format, and
//! runs the first command if it succeeded (or the format is true), the
//! second otherwise. Converted to run in a [`CmdCtx`].
//!
//! The chosen command is parsed when it is known and queued after the
//! item, with its state. With -b if-shell is finished at once and the
//! command goes on the target client's queue, a parse error is shown as
//! a status message there.

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdArgs, CmdCtx, CmdFlow, CmdResult};
use crate::cmd_::wait::{JobDone, JobSpec, PreparedCommands, WaitOn};
use crate::{
    CmdExec, args_parse, args_parse_type, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type,
    cmd_flag,
};

pub static CMD_IF_SHELL_ENTRY: cmd_entry = cmd_entry {
    name: "if-shell",
    alias: Some("if"),

    args: args_parse::new("bFt:", 2, 3, Some(cmd_if_shell_args_parse)),
    usage: "[-bF] [-t target-pane] shell-command command [command]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_PANE,
        cmd_find_flags::CMD_FIND_CANFAIL,
    ),

    flags: cmd_flag::empty(),
    exec: CmdExec::Ctx(cmd_if_shell_exec),
    source: cmd_entry_flag::zeroed(),
};

/// The two commands may be command blocks.
fn cmd_if_shell_args_parse(_: CmdArgs<'_>, idx: u32) -> args_parse_type {
    if idx == 1 || idx == 2 {
        args_parse_type::ARGS_PARSE_COMMANDS_OR_STRING
    } else {
        args_parse_type::ARGS_PARSE_STRING
    }
}

/// if-shell's errors.
#[derive(Debug, thiserror::Error)]
pub enum IfShellError {
    /// The chosen command did not parse.
    #[error("{0}")]
    Parse(String),
}

/// Whether -F's expanded format is true: not empty and not starting with
/// "0" (C looks at the first character only).
fn format_true(expanded: &[u8]) -> bool {
    !matches!(expanded.first(), None | Some(b'0'))
}

/// Parses `commands` and queues them.
fn queue(ctx: &mut CmdCtx<'_>, commands: &PreparedCommands) -> CmdResult {
    let parsed = commands.make(&[]).map_err(IfShellError::Parse)?;
    ctx.queue(parsed);
    Ok(CmdFlow::Done)
}

fn cmd_if_shell_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let shell = ctx.expand_target(args.string(0).unwrap_or_default());
    let has_else = args.count() == 3;

    if args.has('F') {
        let idx = if format_true(&shell) {
            1
        } else if has_else {
            2
        } else {
            return Ok(CmdFlow::Done);
        };
        let commands = ctx.host().prepare_commands(idx, None, false, false);
        return queue(ctx, &commands);
    }

    let background = args.has('b');
    let then_commands = ctx.host().prepare_commands(1, None, !background, false);
    let else_commands = has_else.then(|| ctx.host().prepare_commands(2, None, !background, false));
    let session = ctx.target_session().map(|s| s.id);
    let client = ctx.client().map(|c| c.id);
    let job = JobSpec {
        command: shell,
        cwd: ctx.host().cwd(client, session),
        session,
        show_stderr: false,
        no_wait: false,
    };
    let then = Box::new(move |ctx: &mut CmdCtx<'_>, done: JobDone| {
        let chosen = if done.exit_code() == Some(0) {
            Some(&then_commands)
        } else {
            else_commands.as_ref()
        };
        match chosen {
            Some(commands) => queue(ctx, commands),
            None => Ok(CmdFlow::Done),
        }
    });
    Ok(CmdFlow::Wait {
        on: WaitOn::Job { job, then },
        background,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts, queued};

    fn host(commands: &[&str]) -> TestHost {
        TestHost {
            plain: true,
            commands: commands.iter().map(|c| c.as_bytes().to_vec()).collect(),
            cwd: b"/start".to_vec(),
            ..TestHost::default()
        }
    }

    #[test]
    fn format_truth() {
        assert!(format_true(b"1"));
        assert!(format_true(b"a"));
        assert!(!format_true(b""));
        assert!(!format_true(b"0"));
        assert!(!format_true(b"0abc"));
    }

    #[test]
    fn format_picks_a_command_now() {
        let values = ["shell", "set @a", "set @b"];
        for (shell, want) in [("1", vec!["set @a"]), ("0", vec!["set @b"])] {
            let a = args(&[('F', None)], &[shell, "set @a", "set @b"]);
            let mut ctx = ctx_with(&a, parts(), host(&values));
            assert!(matches!(cmd_if_shell_exec(&mut ctx), Ok(CmdFlow::Done)));
            assert_eq!(queued(&ctx.take_effects()), want);
        }
        let a = args(&[('F', None)], &["0", "set @a"]);
        let mut ctx = ctx_with(&a, parts(), host(&values));
        assert!(matches!(cmd_if_shell_exec(&mut ctx), Ok(CmdFlow::Done)));
        assert!(ctx.take_effects().is_empty());
        let a = args(&[('F', None)], &["1", "bad"]);
        let mut ctx = ctx_with(&a, parts(), host(&["", "bad"]));
        let error = cmd_if_shell_exec(&mut ctx).err().unwrap();
        assert_eq!(error.to_string(), "unknown command: bad");
    }

    /// Runs if-shell on a shell command, finishes the job with `status`
    /// and returns what was queued.
    fn after_job(values: &[&str], status: i32) -> (JobSpec, bool, Vec<String>) {
        let a = args(&[], values);
        let mut ctx = ctx_with(&a, parts(), host(values));
        let CmdFlow::Wait {
            on: WaitOn::Job { job, then },
            background,
        } = cmd_if_shell_exec(&mut ctx).unwrap()
        else {
            panic!("no job");
        };
        let mut later = ctx_with(&a, parts(), host(&[]));
        let done = JobDone {
            status,
            output: Vec::new(),
        };
        assert!(matches!(then(&mut later, done), Ok(CmdFlow::Done)));
        (job, background, queued(&later.take_effects()))
    }

    #[test]
    fn the_job_picks_a_command() {
        let (job, background, queued) = after_job(&["true", "set @a", "set @b"], 0);
        assert_eq!(job.command, b"true");
        assert_eq!(job.cwd, b"/start");
        assert!(!background);
        assert_eq!(queued, ["set @a"]);
        assert_eq!(after_job(&["false", "set @a", "set @b"], 1 << 8).2, ["set @b"]);
        // A signal is a failure too.
        assert_eq!(after_job(&["x", "set @a", "set @b"], 9).2, ["set @b"]);
        assert!(after_job(&["false", "set @a"], 1 << 8).2.is_empty());
    }
}
