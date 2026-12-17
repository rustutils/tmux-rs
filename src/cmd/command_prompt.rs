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
//! command-prompt: opens a prompt in the status line (or in a pane with
//! -P) and runs a command with what was typed. Converted to run in a
//! [`CmdCtx`].
//!
//! The template is parsed for each answer, with the answers so far as
//! `%1`, `%2` and so on. With several prompts (-p a,b) each answer opens
//! the next prompt, and the command runs after the last. An incremental
//! prompt (-i) runs the command on every change and stays open. Without
//! -b (and -i) the command's item waits for the prompt to close and the
//! commands run after it, with its state. Otherwise they go on the queue
//! of the client that answered. A template that does not parse queues an
//! error for that client.

#![forbid(unsafe_code)]

use crate::arguments::{ArgsParse, ArgsParseType};
use crate::cmd::context::{CmdArgs, CmdCtx, CmdFlow, CmdResult};
use crate::cmd::wait::{PreparedCommands, PromptAnswer, PromptReply, PromptSpec, WaitOn};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};
use crate::prompt::history::PromptType;
use crate::prompt::{KeyResult, PromptFlags};
use crate::text_bytes::ByteText;

pub static CMD_COMMAND_PROMPT_ENTRY: CmdEntry = CmdEntry {
    name: "command-prompt",
    alias: None,

    args: ArgsParse::new("1CbeFiklI:NPp:t:T:", 0, 1, Some(cmd_command_prompt_args_parse)),
    usage: "[-1CbeFiklNP] [-I inputs] [-p prompts] [-t target-client] [-T prompt-type] [template]",

    flags: CmdFlag::CMD_CLIENT_TFLAG,
    exec: cmd_command_prompt_exec,
    source: CmdEntryFlag::NONE,
    target: CmdEntryFlag::NONE,
};

/// The template may be a command block.
fn cmd_command_prompt_args_parse(_: CmdArgs<'_>, _: u32) -> ArgsParseType {
    ArgsParseType::CommandsOrString
}

/// command-prompt's errors.
#[derive(Debug, thiserror::Error)]
pub enum CommandPromptError {
    /// -T is not a prompt type.
    #[error("unknown type: {0}")]
    UnknownType(ByteText),
}

/// One prompt and the input it starts with.
#[derive(Clone, Debug, PartialEq, Eq)]
struct OnePrompt {
    message: Vec<u8>,
    input: Vec<u8>,
}

/// The prompts: -p split at commas, each with a space after it, and the
/// inputs of -I in the same way (missing ones empty). With -l the whole
/// of -p is one prompt with no space added. Without -p the prompt is the
/// template's first command in brackets, or ":" with no template.
fn prompts(p: Option<&[u8]>, inputs: Option<&[u8]>, one: bool, command: Option<Vec<u8>>) -> Vec<OnePrompt> {
    let (text, space) = match (p, command) {
        (Some(p), _) => (p.to_vec(), true),
        (None, Some(command)) => ([&b"("[..], &command, b")"].concat(), true),
        (None, None) => (b":".to_vec(), false),
    };
    if one {
        return vec![OnePrompt {
            message: text,
            input: inputs.unwrap_or_default().to_vec(),
        }];
    }
    let mut inputs = inputs.map(|i| i.split(|&b| b == b','));
    text.split(|&b| b == b',')
        .map(|prompt| {
            let mut message = prompt.to_vec();
            if space {
                message.push(b' ');
            }
            let input = inputs.as_mut().and_then(Iterator::next).unwrap_or_default().to_vec();
            OnePrompt { message, input }
        })
        .collect()
}

/// The prompt's flags from -1, -N, -i, -k and -e (the first given wins,
/// in that order), -C and -P.
fn flags(has: impl Fn(char) -> bool) -> PromptFlags {
    let mut flags = if has('1') {
        PromptFlags::PROMPT_SINGLE
    } else if has('N') {
        PromptFlags::PROMPT_NUMERIC
    } else if has('i') {
        PromptFlags::PROMPT_INCREMENTAL
    } else if has('k') {
        PromptFlags::PROMPT_KEY
    } else if has('e') {
        PromptFlags::PROMPT_BSPACE_EXIT
    } else {
        PromptFlags::empty()
    };
    if has('C') {
        flags |= PromptFlags::PROMPT_NOFREEZE;
    }
    if has('P') {
        flags |= PromptFlags::PROMPT_ISPANE;
    }
    flags
}

/// What answering the prompts has collected.
struct Answers {
    template: PreparedCommands,
    prompts: Vec<OnePrompt>,
    /// The answers to the prompts before the current one.
    argv: Vec<Vec<u8>>,
    incremental: bool,
}

impl Answers {
    /// Takes an answer: opens the next prompt, or runs the command.
    fn answer(&mut self, ctx: &mut CmdCtx<'_>, answer: PromptAnswer) -> PromptReply {
        let done = answer.kind == KeyResult::Close;
        // A cursor key left an incremental prompt (3.8).
        let Some(text) = answer.text.filter(|_| answer.kind != KeyResult::Move) else {
            return PromptReply::Close;
        };
        let argv = if done {
            if self.incremental {
                return PromptReply::Close;
            }
            self.argv.push(text);
            if let Some(next) = self.prompts.get(self.argv.len()) {
                return PromptReply::Next {
                    message: next.message.clone(),
                    input: next.input.clone(),
                };
            }
            self.argv.clone()
        } else {
            let mut argv = self.argv.clone();
            argv.push(text);
            argv
        };
        match ctx.host().make_commands(&self.template, &argv) {
            Ok(commands) => ctx.queue(commands),
            Err(error) => ctx.queue_error(answer.client, error.into_bytes()),
        }
        // An incremental prompt runs its command on every change and
        // stays open, only closing it ends it.
        if self.incremental {
            PromptReply::Stay
        } else {
            PromptReply::Close
        }
    }
}

fn cmd_command_prompt_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let Some(tc) = ctx.target_client() else {
        return Ok(CmdFlow::Done);
    };
    let pane = if args.has('P') {
        match ctx.target_pane() {
            Some(pane) => Some(pane.id),
            None => return Ok(CmdFlow::Done),
        }
    } else {
        None
    };
    if ctx.host().has_prompt(tc.id, pane) {
        return Ok(CmdFlow::Done);
    }
    let background = args.has('b') || args.has('i');
    let template = ctx.host().prepare_commands(0, Some(b"%1"), !background, args.has('F'));
    let command = (args.count() != 0).then(|| template.command_name());
    let prompts = prompts(args.get('p'), args.get('I'), args.has('l'), command);
    let ty = match args.get('T') {
        Some(name) => PromptType::from_name(name)
            .ok_or_else(|| CommandPromptError::UnknownType(ByteText::from(name)))?,
        None => PromptType::Command,
    };
    let first = prompts[0].clone();
    let mut answers = Answers {
        template,
        prompts,
        argv: Vec::new(),
        incremental: args.has('i'),
    };
    let prompt = PromptSpec {
        client: tc.id,
        pane,
        message: first.message,
        input: first.input,
        flags: flags(|f| args.has(f)),
        ty,
    };
    Ok(CmdFlow::Wait {
        on: WaitOn::Prompt {
            prompt,
            then: Box::new(move |ctx, answer| answers.answer(ctx, answer)),
        },
        background,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::client::ClientId;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts, queued};
    use crate::cmd::context::{ClientInfo, CmdCtxParts, CmdEffect};

    fn one(message: &str, input: &str) -> OnePrompt {
        OnePrompt {
            message: message.as_bytes().to_vec(),
            input: input.as_bytes().to_vec(),
        }
    }

    #[test]
    fn prompt_texts() {
        assert_eq!(prompts(None, None, false, None), [one(":", "")]);
        assert_eq!(prompts(None, Some(b"x"), false, Some(b"set".to_vec())), [one("(set) ", "x")]);
        assert_eq!(
            prompts(Some(b"a,,b"), Some(b"1,2"), false, None),
            [one("a ", "1"), one(" ", "2"), one("b ", "")]
        );
        assert_eq!(prompts(Some(b"a,b"), Some(b"1,2"), true, None), [one("a,b", "1,2")]);
        assert_eq!(prompts(Some(b""), None, false, None), [one(" ", "")]);
    }

    #[test]
    fn prompt_flags_take_the_first() {
        let f = |given: &str| flags(|c| given.contains(c));
        assert!(f("1Nik") == PromptFlags::PROMPT_SINGLE);
        assert!(f("ik") == PromptFlags::PROMPT_INCREMENTAL);
        assert!(f("eCP") == PromptFlags::PROMPT_BSPACE_EXIT | PromptFlags::PROMPT_NOFREEZE | PromptFlags::PROMPT_ISPANE);
    }

    fn with_client() -> CmdCtxParts {
        let mut p = parts();
        p.target_client = Some(ClientInfo {
            id: ClientId(3),
            attached: true,
            control: false,
            read_only: false,
        });
        p
    }

    fn host(template: &str) -> TestHost {
        TestHost {
            plain: true,
            commands: vec![template.as_bytes().to_vec()],
            ..TestHost::default()
        }
    }

    fn answer(text: &str, kind: KeyResult) -> PromptAnswer {
        PromptAnswer {
            text: Some(text.as_bytes().to_vec()),
            kind,
            client: Some(ClientId(3)),
            client_dead: false,
        }
    }

    /// Starts command-prompt and feeds it `answers`, returning each reply
    /// and the effects of the last.
    fn run(flags: &[(char, Option<&str>)], template: &str, answers: &[PromptAnswer]) -> (PromptSpec, bool, Vec<PromptReply>, Vec<CmdEffect>) {
        let a = args(flags, &[template]);
        let mut ctx = ctx_with(&a, with_client(), host(template));
        let CmdFlow::Wait {
            on: WaitOn::Prompt { prompt, mut then },
            background,
        } = cmd_command_prompt_exec(&mut ctx).unwrap()
        else {
            panic!("no prompt");
        };
        let mut replies = Vec::new();
        let mut effects = Vec::new();
        for answer in answers {
            let mut later = ctx_with(&a, with_client(), host(""));
            replies.push(then(&mut later, answer.clone()));
            effects = later.take_effects();
        }
        (prompt, background, replies, effects)
    }

    #[test]
    fn one_answer_runs_the_template() {
        let (prompt, background, replies, effects) = run(&[], "set @x '%1'", &[answer("abc", KeyResult::Close)]);
        assert_eq!(prompt.message, b"(set) ");
        assert!(!background);
        assert_eq!(replies, [PromptReply::Close]);
        assert_eq!(queued(&effects), ["set @x 'abc'"]);
    }

    #[test]
    fn several_prompts_ask_in_turn() {
        let (prompt, _, replies, effects) = run(
            &[('p', Some("one,two")), ('I', Some("x"))],
            "set @x '%1-%2'",
            &[answer("a", KeyResult::Close), answer("b", KeyResult::Close)],
        );
        assert_eq!(prompt.message, b"one ");
        assert_eq!(prompt.input, b"x");
        assert_eq!(
            replies,
            [
                PromptReply::Next {
                    message: b"two ".to_vec(),
                    input: Vec::new()
                },
                PromptReply::Close
            ]
        );
        assert_eq!(queued(&effects), ["set @x 'a-b'"]);
    }

    #[test]
    fn incremental_runs_on_every_change() {
        let (_, background, replies, effects) = run(
            &[('i', None)],
            "set @x '%1'",
            &[answer("a", KeyResult::Handled), answer("ab", KeyResult::Handled)],
        );
        assert!(background);
        assert_eq!(replies, [PromptReply::Stay, PromptReply::Stay]);
        assert_eq!(queued(&effects), ["set @x 'ab'"]);
        let (_, _, replies, effects) = run(&[('i', None)], "x", &[answer("a", KeyResult::Close)]);
        assert_eq!(replies, [PromptReply::Close]);
        assert!(effects.is_empty());
    }

    #[test]
    fn cancel_and_move_close() {
        let mut cancel = answer("", KeyResult::Close);
        cancel.text = None;
        let (_, _, replies, effects) = run(&[], "x", &[cancel, answer("a", KeyResult::Move)]);
        assert_eq!(replies, [PromptReply::Close, PromptReply::Close]);
        assert!(effects.is_empty());
    }

    #[test]
    fn a_bad_template_queues_an_error() {
        let (_, _, _, effects) = run(&[], "bad %1", &[answer("x", KeyResult::Close)]);
        assert!(matches!(
            &effects[..],
            [CmdEffect::QueueError { client: Some(ClientId(3)), text }] if text == b"unknown command: bad %1"
        ));
    }

    #[test]
    fn errors_and_open_prompts() {
        let a = args(&[('T', Some("bogus"))], &[]);
        let mut ctx = ctx_with(&a, with_client(), host(""));
        let error = cmd_command_prompt_exec(&mut ctx).err().unwrap();
        assert_eq!(error.to_string(), "unknown type: bogus");
        let mut open = host("");
        open.prompt_open = true;
        let mut ctx = ctx_with(&a, with_client(), open);
        assert!(matches!(cmd_command_prompt_exec(&mut ctx), Ok(CmdFlow::Done)));
    }
}
