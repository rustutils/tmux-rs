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
//! confirm-before: asks for a key in the status line, then runs a command
//! if it was the confirm key. Converted to run in a [`CmdCtx`].
//!
//! The command is parsed when confirm-before runs, so a parse error is
//! its error. Without -b the command's item waits for the answer and the
//! command runs after it, with its state. With -b confirm-before is
//! finished at once and the command goes on the queue of the client that
//! answered.

#![forbid(unsafe_code)]

use crate::arguments::{ArgsParse, ArgsParseType};
use crate::cmd::context::{CmdArgs, CmdCtx, CmdFlow, CmdResult};
use crate::cmd::wait::{ParsedCommands, PromptAnswer, PromptReply, PromptSpec, WaitOn};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};
use crate::prompt::PromptFlags;
use crate::prompt::history::PromptType;

pub static CMD_CONFIRM_BEFORE_ENTRY: CmdEntry = CmdEntry {
    name: "confirm-before",
    alias: Some("confirm"),

    args: ArgsParse::new("bc:p:t:y", 1, 1, Some(cmd_confirm_before_args_parse)),
    usage: "[-by] [-c confirm-key] [-p prompt] [-t target-client] command",

    flags: CmdFlag::CMD_CLIENT_TFLAG,
    exec: cmd_confirm_before_exec,
    source: CmdEntryFlag::NONE,
    target: CmdEntryFlag::NONE,
};

/// The command may be a command block.
fn cmd_confirm_before_args_parse(_: CmdArgs<'_>, _: u32) -> ArgsParseType {
    ArgsParseType::CommandsOrString
}

/// confirm-before's errors.
#[derive(Debug, thiserror::Error)]
pub enum ConfirmBeforeError {
    /// The command did not parse.
    #[error("{0}")]
    Parse(String),
    /// -c is not a single printable ASCII character.
    #[error("invalid confirm key")]
    InvalidKey,
}

/// The confirm key given with -c: one printable ASCII character.
fn confirm_key(arg: Option<&[u8]>) -> Result<u8, ConfirmBeforeError> {
    match arg {
        None => Ok(b'y'),
        Some(&[key]) if (32..127).contains(&key) => Ok(key),
        Some(_) => Err(ConfirmBeforeError::InvalidKey),
    }
}

/// The prompt: -p with a space, or a question naming the command.
fn confirm_prompt(prompt: Option<&[u8]>, commands: &ParsedCommands, key: u8) -> Vec<u8> {
    match prompt {
        Some(prompt) => [prompt, b" "].concat(),
        None => format!(
            "Confirm '{}'? ({}/n) ",
            commands.first_name().unwrap_or_default(),
            key as char,
        )
        .into_bytes(),
    }
}

/// Whether `answer` confirms: the key, or Enter with -y. A cancelled
/// prompt or a client that has gone does not.
fn confirmed(answer: &PromptAnswer, key: u8, default_yes: bool) -> bool {
    if answer.client_dead {
        return false;
    }
    // An empty answer is a NUL in C, which is neither.
    answer
        .text
        .as_deref()
        .and_then(<[u8]>::first)
        .is_some_and(|&first| first == key || (first == b'\r' && default_yes))
}

fn cmd_confirm_before_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let prepared = ctx.host().prepare_commands(0, None, false, true);
    let commands = ctx
        .host()
        .make_commands(&prepared, &[])
        .map_err(ConfirmBeforeError::Parse)?;
    let key = confirm_key(args.get('c'))?;
    let default_yes = args.has('y');
    let Some(tc) = ctx.target_client() else {
        return Ok(CmdFlow::Done);
    };
    let prompt = PromptSpec {
        client: tc.id,
        pane: None,
        message: confirm_prompt(args.get('p'), &commands, key),
        input: Vec::new(),
        flags: PromptFlags::PROMPT_SINGLE,
        ty: PromptType::Command,
    };
    let then = Box::new(move |ctx: &mut CmdCtx<'_>, answer: PromptAnswer| {
        let yes = confirmed(&answer, key, default_yes);
        if yes {
            ctx.queue(commands.clone());
        }
        ctx.set_client_retval(i32::from(!yes));
        PromptReply::Close
    });
    Ok(CmdFlow::Wait {
        on: WaitOn::Prompt { prompt, then },
        background: args.has('b'),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::context::CmdCtxParts;
    use crate::server::client::ClientId;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts, queued};
    use crate::cmd::context::{ClientInfo, CmdEffect};
    use crate::prompt::KeyResult;

    fn host(command: &str) -> TestHost {
        TestHost {
            plain: true,
            commands: vec![command.as_bytes().to_vec()],
            ..TestHost::default()
        }
    }

    fn with_client() -> CmdCtxParts {
        let mut p = parts();
        p.target_client = Some(ClientInfo {
            id: ClientId(7),
            attached: true,
            control: false,
            read_only: false,
        });
        p
    }

    fn answer(text: Option<&[u8]>) -> PromptAnswer {
        PromptAnswer {
            text: text.map(<[u8]>::to_vec),
            kind: KeyResult::Close,
            client: Some(ClientId(7)),
            client_dead: false,
        }
    }

    /// Runs confirm-before with `flags`, then answers `text` and returns
    /// the prompt, the reply, what was queued and the exit status set.
    fn run(flags: &[(char, Option<&str>)], text: Option<&[u8]>) -> (Vec<u8>, bool, Vec<String>, Vec<i32>) {
        let a = args(flags, &["set @x 1"]);
        let mut ctx = ctx_with(&a, with_client(), host("set @x 1"));
        let flow = cmd_confirm_before_exec(&mut ctx).unwrap();
        let CmdFlow::Wait {
            on: WaitOn::Prompt { prompt, mut then },
            background,
        } = flow
        else {
            panic!("no prompt");
        };
        assert_eq!(prompt.client, ClientId(7));
        assert!(prompt.flags == PromptFlags::PROMPT_SINGLE);
        let mut later = ctx_with(&a, with_client(), host(""));
        assert_eq!(then(&mut later, answer(text)), PromptReply::Close);
        let effects = later.take_effects();
        let retvals = effects
            .iter()
            .filter_map(|e| match e {
                CmdEffect::ClientRetval(r) => Some(*r),
                _ => None,
            })
            .collect();
        (prompt.message, background, queued(&effects), retvals)
    }

    #[test]
    fn the_confirm_key_runs_the_command() {
        let (message, background, queued, retvals) = run(&[], Some(b"y"));
        assert_eq!(message, b"Confirm 'set'? (y/n) ");
        assert!(!background);
        assert_eq!(queued, ["set @x 1"]);
        assert_eq!(retvals, [0]);
    }

    #[test]
    fn another_key_or_cancel_does_not() {
        for text in [Some(&b"n"[..]), Some(b"\r"), Some(b""), None] {
            let (_, _, queued, retvals) = run(&[], text);
            assert!(queued.is_empty(), "{text:?}");
            assert_eq!(retvals, [1]);
        }
    }

    #[test]
    fn enter_confirms_with_y() {
        let (_, _, queued, _) = run(&[('y', None)], Some(b"\r"));
        assert_eq!(queued, ["set @x 1"]);
    }

    #[test]
    fn own_key_prompt_and_background() {
        let (message, background, queued, _) =
            run(&[('c', Some("x")), ('p', Some("sure?")), ('b', None)], Some(b"x"));
        assert_eq!(message, b"sure? ");
        assert!(background);
        assert_eq!(queued, ["set @x 1"]);
    }

    #[test]
    fn a_dead_client_does_not_confirm() {
        let mut a = answer(Some(b"y"));
        a.client_dead = true;
        assert!(!confirmed(&a, b'y', false));
    }

    #[test]
    fn errors() {
        assert!(matches!(confirm_key(Some(b"xy")), Err(ConfirmBeforeError::InvalidKey)));
        assert!(matches!(confirm_key(Some(b"\x01")), Err(ConfirmBeforeError::InvalidKey)));
        assert!(matches!(confirm_key(Some(b"")), Err(ConfirmBeforeError::InvalidKey)));
        assert_eq!(confirm_key(Some(b"~")).unwrap(), b'~');
        let a = args(&[], &["bad"]);
        let mut ctx = ctx_with(&a, with_client(), host("bad"));
        let error = cmd_confirm_before_exec(&mut ctx).err().unwrap();
        assert_eq!(error.to_string(), "unknown command: bad");
    }
}
