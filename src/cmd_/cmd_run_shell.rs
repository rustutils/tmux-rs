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
//! run-shell: runs a shell command and shows its output, or with -C
//! runs tmux commands, after an optional delay (-d). Converted to run in
//! a [`CmdCtx`].
//!
//! The command is expanded as a format for the target, with the
//! arguments after it as `#{1}`, `#{2}` and so on. It always starts from
//! a timer (with no delay, on the next turn of the loop, as C). Without
//! -b the item waits for it, its output is printed for the item (or
//! shown in view mode in the -t pane) and its exit status becomes the
//! client's when the client is not attached. With -b run-shell is
//! finished at once and the output goes to view mode.

#![forbid(unsafe_code)]

use std::time::Duration;

use crate::cmd_::context::{CmdArgs, CmdCtx, CmdFlow, CmdResult, FormatScope, FormatValue};
use crate::cmd_::wait::{JobDone, JobSpec, PreparedCommands, WaitOn};
use crate::{
    CmdExec, PaneId, args_parse, args_parse_type, cmd_entry, cmd_entry_flag, cmd_find_flags,
    cmd_find_type, cmd_flag,
};

pub static CMD_RUN_SHELL_ENTRY: cmd_entry = cmd_entry {
    name: "run-shell",
    alias: Some("run"),

    args: args_parse::new("bd:Ct:Ec:", 0, -1, Some(cmd_run_shell_args_parse)),
    usage: "[-bCE] [-c start-directory] [-d delay] [-t target-pane] [shell-command [argument ...]]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_PANE,
        cmd_find_flags::CMD_FIND_CANFAIL,
    ),

    flags: cmd_flag::empty(),
    exec: CmdExec::Ctx(cmd_run_shell_exec),
    source: cmd_entry_flag::zeroed(),
};

/// With -C the command may be a command block, otherwise it is a string.
fn cmd_run_shell_args_parse(args: CmdArgs<'_>, _idx: u32) -> args_parse_type {
    if args.has('C') {
        args_parse_type::ARGS_PARSE_COMMANDS_OR_STRING
    } else {
        args_parse_type::ARGS_PARSE_STRING
    }
}

/// run-shell's errors.
#[derive(Debug, thiserror::Error)]
pub enum RunShellError {
    /// -d is not a number.
    #[error("invalid delay time: {0}")]
    InvalidDelay(String),
    /// The -C commands did not parse.
    #[error("{0}")]
    Parse(String),
}

/// Reads -d as C's strtod does, wanting all of it to be the number:
/// leading white space, a sign, decimal or hexadecimal digits with a
/// fraction and an exponent, "inf" or "nan". An empty string is 0.
fn parse_delay(text: &[u8]) -> Option<f64> {
    if text.is_empty() {
        return Some(0.0);
    }
    let text = std::str::from_utf8(text).ok()?;
    let trimmed = text.trim_start_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
    let (negative, unsigned) = match trimmed.as_bytes().first() {
        Some(b'-') => (true, &trimmed[1..]),
        Some(b'+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    let value = if let Some(hex) = unsigned.strip_prefix("0x").or_else(|| unsigned.strip_prefix("0X")) {
        parse_hex(hex)?
    } else if unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.' || c.is_ascii_alphabetic()) {
        unsigned.parse::<f64>().ok()?
    } else {
        return None;
    };
    Some(if negative { -value } else { value })
}

/// A hexadecimal number as strtod reads it after "0x": digits, a
/// fraction and a binary exponent (p).
fn parse_hex(text: &str) -> Option<f64> {
    let (mantissa, exponent) = match text.find(['p', 'P']) {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let mut value = 0.0;
    for c in whole.chars() {
        value = value * 16.0 + f64::from(c.to_digit(16)?);
    }
    let mut scale = 1.0 / 16.0;
    for c in fraction.chars() {
        value += f64::from(c.to_digit(16)?) * scale;
        scale /= 16.0;
    }
    if let Some(exponent) = exponent {
        value *= 2f64.powi(exponent.parse().ok()?);
    }
    Some(value)
}

/// The delay as a duration, as C makes a timeval of it: the whole
/// seconds and the microseconds of the rest. A negative or NaN delay is
/// none.
fn delay(seconds: f64) -> Duration {
    let secs = seconds as u64;
    let usecs = ((seconds - secs as f64) * 1_000_000.0) as u64;
    Duration::from_secs(secs) + Duration::from_micros(usecs)
}

/// The lines of a job's output as C reads them: up to each newline (not
/// kept), then what is left. A line ends at a NUL, as C prints it.
fn output_lines(output: &[u8]) -> Vec<Vec<u8>> {
    let mut lines: Vec<&[u8]> = output.split(|&b| b == b'\n').collect();
    if lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines
        .into_iter()
        .map(|line| line.split(|&b| b == 0).next().unwrap_or_default().to_vec())
        .collect()
}

/// How a job ended, as run-shell reports it: the line to show (none for
/// a zero exit) and the exit status for the client.
fn job_outcome(command: &[u8], done: &JobDone) -> (Option<Vec<u8>>, i32) {
    let quoted = |rest: String| [b"'", command, b"' ", rest.as_bytes()].concat();
    if let Some(code) = done.exit_code() {
        let message = (code != 0).then(|| quoted(format!("returned {code}")));
        (message, code)
    } else if let Some(signal) = done.signal() {
        (Some(quoted(format!("terminated by signal {signal}"))), signal + 128)
    } else {
        (None, 0)
    }
}

/// Parses the -C commands and queues them.
fn queue(ctx: &mut CmdCtx<'_>, commands: &PreparedCommands) -> CmdResult {
    let parsed = commands.make(&[]).map_err(RunShellError::Parse)?;
    ctx.queue(parsed);
    Ok(CmdFlow::Done)
}

/// What runs after the delay.
enum After {
    Nothing,
    Job { job: JobSpec, pane: Option<PaneId> },
    Commands(PreparedCommands),
}

fn cmd_run_shell_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let seconds = match args.get('d') {
        Some(d) => parse_delay(d).ok_or_else(|| RunShellError::InvalidDelay(String::from_utf8_lossy(d).into_owned()))?,
        None if args.count() == 0 => return Ok(CmdFlow::Done),
        None => 0.0,
    };
    let background = args.has('b');
    let pane = if args.has('t') { ctx.target_pane().map(|p| p.id) } else { None };

    let after = if args.has('C') {
        if args.count() == 0 {
            // A delay and no command: wait and run nothing, where 3.8
            // stops the server.
            After::Nothing
        } else {
            After::Commands(ctx.host().prepare_commands(0, None, !background, true))
        }
    } else if let Some(command) = args.string(0) {
        let names: Vec<String> = (1..args.count()).map(|i| i.to_string()).collect();
        let values: Vec<(&str, FormatValue)> = names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let value = args.string(i + 1).unwrap_or_default().to_vec();
                (name.as_str(), FormatValue::Bytes(value))
            })
            .collect();
        let command = ctx
            .host()
            .expand(&FormatScope::Target, &values, None, command)
            .unwrap_or_default();
        let session = ctx.target_session().map(|s| s.id);
        let cwd = match args.get('c') {
            Some(dir) => ctx.expand_target(dir),
            None => {
                let client = ctx.client().map(|c| c.id);
                ctx.host().cwd(client, session)
            }
        };
        After::Job {
            job: JobSpec {
                command,
                cwd,
                session,
                show_stderr: args.has('E'),
                no_wait: background,
            },
            pane,
        }
    } else {
        After::Nothing
    };

    let then = Box::new(move |ctx: &mut CmdCtx<'_>| -> CmdResult {
        match after {
            After::Nothing => Ok(CmdFlow::Done),
            // Parsed now that the delay is over, as C does.
            After::Commands(commands) => queue(ctx, &commands),
            After::Job { job, pane } => {
                let command = job.command.clone();
                Ok(CmdFlow::Wait {
                    on: WaitOn::Job {
                        job,
                        then: Box::new(move |ctx, done| {
                            for line in output_lines(&done.output) {
                                ctx.show_in_pane(pane, line);
                            }
                            let (message, retval) = job_outcome(&command, &done);
                            if let Some(message) = message {
                                ctx.show_in_pane(pane, message);
                            }
                            ctx.set_client_retval(retval);
                            Ok(CmdFlow::Done)
                        }),
                    },
                    background: false,
                })
            }
        }
    });
    Ok(CmdFlow::Wait {
        on: WaitOn::Delay {
            delay: delay(seconds),
            then,
        },
        background,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts, printed, queued};
    use crate::cmd_::context::{CmdEffect, PaneInfo};

    #[test]
    fn a_command_block_only_with_c() {
        let t = args(&[('C', None)], &[]);
        assert!(matches!(
            cmd_run_shell_args_parse(CmdArgs::new(&t), 0),
            args_parse_type::ARGS_PARSE_COMMANDS_OR_STRING
        ));
        let t = args(&[('b', None)], &[]);
        assert!(matches!(
            cmd_run_shell_args_parse(CmdArgs::new(&t), 0),
            args_parse_type::ARGS_PARSE_STRING
        ));
    }

    #[test]
    fn delays_as_strtod_reads_them() {
        assert_eq!(parse_delay(b"1.5"), Some(1.5));
        assert_eq!(parse_delay(b"  2"), Some(2.0));
        assert_eq!(parse_delay(b"-1"), Some(-1.0));
        assert_eq!(parse_delay(b".5"), Some(0.5));
        assert_eq!(parse_delay(b"1e1"), Some(10.0));
        assert_eq!(parse_delay(b"0x10"), Some(16.0));
        assert_eq!(parse_delay(b"0x1.8p1"), Some(3.0));
        assert_eq!(parse_delay(b""), Some(0.0));
        assert!(parse_delay(b"inf").is_some_and(f64::is_infinite));
        for bad in [&b"bad"[..], b"1x", b" ", b"1 ", b"0x", b"\xff"] {
            assert_eq!(parse_delay(bad), None, "{bad:?}");
        }
        assert_eq!(delay(1.25), Duration::from_millis(1250));
        assert_eq!(delay(-1.0), Duration::ZERO);
        assert_eq!(delay(f64::NAN), Duration::ZERO);
    }

    #[test]
    fn output_is_read_in_lines() {
        assert_eq!(output_lines(b"a\nb\n"), [b"a".to_vec(), b"b".to_vec()]);
        assert_eq!(output_lines(b"a\n\nb"), [b"a".to_vec(), b"".to_vec(), b"b".to_vec()]);
        assert_eq!(output_lines(b"a\0b\n"), [b"a".to_vec()]);
        assert!(output_lines(b"").is_empty());
    }

    #[test]
    fn exit_statuses() {
        let done = |status| JobDone {
            status,
            output: Vec::new(),
        };
        assert_eq!(job_outcome(b"x", &done(0)), (None, 0));
        assert_eq!(job_outcome(b"x", &done(3 << 8)), (Some(b"'x' returned 3".to_vec()), 3));
        assert_eq!(
            job_outcome(b"x", &done(9)),
            (Some(b"'x' terminated by signal 9".to_vec()), 137)
        );
    }

    fn host() -> TestHost {
        TestHost {
            plain: true,
            cwd: b"/start".to_vec(),
            commands: vec![b"set @c 1".to_vec()],
            ..TestHost::default()
        }
    }

    /// Runs run-shell, then the delay's continuation, and returns the
    /// delay, whether it runs in the background and what comes after.
    fn start(flags: &[(char, Option<&str>)], values: &[&str]) -> (Duration, bool, CmdResult, Vec<CmdEffect>) {
        let a = args(flags, values);
        let mut p = parts();
        p.target_pane = Some(PaneInfo {
            id: PaneId(4),
            exited: false,
            input_off: false,
            bracket_paste: false,
            mode: None,
            piped: false,
        });
        let mut ctx = ctx_with(&a, p, host());
        let CmdFlow::Wait {
            on: WaitOn::Delay { delay, then },
            background,
        } = cmd_run_shell_exec(&mut ctx).unwrap()
        else {
            panic!("no delay");
        };
        let mut later = ctx_with(&a, parts(), host());
        let after = then(&mut later);
        (delay, background, after, later.take_effects())
    }

    #[test]
    fn a_command_runs_after_the_delay() {
        let (d, background, after, _) = start(&[('d', Some("0.5")), ('E', None)], &["echo #{1}", "x"]);
        assert_eq!(d, Duration::from_millis(500));
        assert!(!background);
        let Ok(CmdFlow::Wait {
            on: WaitOn::Job { job, then },
            background: false,
        }) = after
        else {
            panic!("no job");
        };
        // The test host does not expand, the argument is in the values.
        assert_eq!(job.command, b"echo #{1}");
        assert_eq!(job.cwd, b"/start");
        assert!(job.show_stderr && !job.no_wait);
        let a = args(&[], &[]);
        let mut ctx = ctx_with(&a, parts(), host());
        let done = JobDone {
            status: 2 << 8,
            output: b"one\ntwo".to_vec(),
        };
        assert!(matches!(then(&mut ctx, done), Ok(CmdFlow::Done)));
        let effects = ctx.take_effects();
        let shown: Vec<_> = effects
            .iter()
            .filter_map(|e| match e {
                CmdEffect::ShowInPane { pane: None, text } => Some(String::from_utf8_lossy(text).into_owned()),
                _ => None,
            })
            .collect();
        assert_eq!(shown, ["one", "two", "'echo #{1}' returned 2"]);
        assert!(matches!(effects.last(), Some(CmdEffect::ClientRetval(2))));
        assert!(printed(&effects).is_empty());
    }

    #[test]
    fn target_pane_and_background() {
        let (_, background, after, _) = start(&[('b', None), ('t', Some("%4"))], &["true"]);
        assert!(background);
        let Ok(CmdFlow::Wait {
            on: WaitOn::Job { job, then },
            ..
        }) = after
        else {
            panic!("no job");
        };
        assert!(job.no_wait);
        let a = args(&[], &[]);
        let mut ctx = ctx_with(&a, parts(), host());
        let done = JobDone {
            status: 0,
            output: b"x\n".to_vec(),
        };
        then(&mut ctx, done).unwrap();
        assert!(matches!(
            &ctx.take_effects()[..],
            [CmdEffect::ShowInPane { pane: Some(PaneId(4)), .. }, CmdEffect::ClientRetval(0)]
        ));
    }

    #[test]
    fn commands_and_no_command() {
        let (d, _, after, effects) = start(&[('C', None)], &["set @c 1"]);
        assert_eq!(d, Duration::ZERO);
        assert!(matches!(after, Ok(CmdFlow::Done)));
        assert_eq!(queued(&effects), ["set @c 1"]);
        let (_, _, after, effects) = start(&[('C', None), ('d', Some("1"))], &[]);
        assert!(matches!(after, Ok(CmdFlow::Done)));
        assert!(effects.is_empty());
        let (_, _, after, _) = start(&[('d', Some("1"))], &[]);
        assert!(matches!(after, Ok(CmdFlow::Done)));
    }

    #[test]
    fn errors_and_nothing_to_do() {
        let a = args(&[('d', Some("1x"))], &["true"]);
        let mut ctx = ctx_with(&a, parts(), host());
        let error = cmd_run_shell_exec(&mut ctx).err().unwrap();
        assert_eq!(error.to_string(), "invalid delay time: 1x");
        let a = args(&[], &[]);
        let mut ctx = ctx_with(&a, parts(), host());
        assert!(matches!(cmd_run_shell_exec(&mut ctx), Ok(CmdFlow::Done)));
    }
}
