// Copyright (c) 2026 tmux-rs contributors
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
//! What a command waits for, other than a client file.
//!
//! A command that waits returns [`CmdFlow::Wait`](super::context::CmdFlow)
//! with a [`WaitOn`]: a delay, a job, a prompt or a popup, each with a
//! continuation. Without `background` the command's queue item waits,
//! and the continuation runs with a new context for the item when the
//! wait is over (as for a client file). With `background` the command
//! finishes at once and the continuation runs in a detached context: no
//! item and no target, only a client (the target client for a delay or
//! a job, the client that answered for a prompt). A continuation may
//! return another flow, which waits in the same way.
//!
//! Commands that a waiting command runs afterwards are parsed from a
//! [`PreparedCommands`], made by the host while the command runs
//! (`CmdHost::prepare_commands`), and queued with `CmdCtx::queue`.

#![forbid(unsafe_code)]

use std::time::Duration;

use super::context::{CmdCtx, CmdResult};
use super::overlay_op::PopupSpec;
use crate::arguments::CommandsState;
use crate::cmd::CmdList;
use crate::prompt::history::PromptType;
use crate::prompt::{KeyResult, PromptFlags};
use crate::server::client::ClientId;
use crate::session::SessionId;
use crate::window::PaneId;

/// What runs when a delay is over.
pub type DelayThen = Box<dyn FnOnce(&mut CmdCtx<'_>) -> CmdResult>;

/// What runs when a job has finished, with how it ended.
pub type JobThen = Box<dyn FnOnce(&mut CmdCtx<'_>, JobDone) -> CmdResult>;

/// What runs for each answer to a prompt. It may run several times (an
/// incremental prompt, several prompts in a row) and says what the
/// prompt does next.
pub type PromptThen = Box<dyn FnMut(&mut CmdCtx<'_>, PromptAnswer) -> PromptReply>;

/// What runs when a popup has closed, with its program's status.
pub type PopupThen = Box<dyn FnOnce(&mut CmdCtx<'_>, i32) -> CmdResult>;

/// What a command waits for.
pub enum WaitOn {
    /// A timer (run-shell -d, and 0 without it, as C).
    Delay { delay: Duration, then: DelayThen },
    /// A shell command.
    Job { job: JobSpec, then: JobThen },
    /// An answer typed into a prompt.
    Prompt { prompt: PromptSpec, then: PromptThen },
    /// A popup to open and wait for (display-popup). A popup that does
    /// not open is not waited for, and `then` does not run.
    Popup { popup: PopupSpec, then: PopupThen },
}

/// A shell command to run.
#[derive(Clone, Debug)]
pub struct JobSpec {
    /// The command, given to the shell.
    pub command: Vec<u8>,
    /// Where it starts.
    pub cwd: Vec<u8>,
    /// The session whose environment it gets, if it still exists.
    pub session: Option<SessionId>,
    /// Whether its standard error is read as well (run-shell -E).
    pub show_stderr: bool,
    /// Whether the server does not wait for it when it exits (run-shell
    /// -b).
    pub no_wait: bool,
}

/// How a job ended.
#[derive(Clone, Debug)]
pub struct JobDone {
    /// The wait status, as waitpid gives it.
    pub status: i32,
    /// What it wrote.
    pub output: Vec<u8>,
}

impl JobDone {
    /// The exit code, if it exited.
    pub fn exit_code(&self) -> Option<i32> {
        // WIFEXITED and WEXITSTATUS.
        (self.status & 0x7f == 0).then_some((self.status >> 8) & 0xff)
    }

    /// The signal that ended it, if one did.
    pub fn signal(&self) -> Option<i32> {
        // WIFSIGNALED and WTERMSIG.
        let sig = self.status & 0x7f;
        (sig != 0 && sig != 0x7f).then_some(sig)
    }
}

/// A prompt to open.
#[derive(Clone)]
pub struct PromptSpec {
    /// The client whose status line shows it, or who types into the pane.
    pub client: ClientId,
    /// The pane that shows it (command-prompt -P), or the status line.
    pub pane: Option<PaneId>,
    /// The prompt.
    pub message: Vec<u8>,
    /// The input it starts with.
    pub input: Vec<u8>,
    pub flags: PromptFlags,
    pub ty: PromptType,
}

/// An answer to a prompt.
#[derive(Clone, Debug)]
pub struct PromptAnswer {
    /// What was typed, None when the prompt was cancelled.
    pub text: Option<Vec<u8>>,
    /// Why the callback runs: the input changed, Enter, or a move out of
    /// an incremental prompt.
    pub kind: KeyResult,
    /// The client that answered.
    pub client: Option<ClientId>,
    /// Whether the client that answered has gone (C's `CLIENT_DEAD`).
    pub client_dead: bool,
}

/// What a prompt does after an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptReply {
    /// Close it. A waiting item goes on.
    Close,
    /// Keep it open as it is.
    Stay,
    /// Keep it open with a new prompt and input.
    Next { message: Vec<u8>, input: Vec<u8> },
}

/// A command argument to parse later, with `%1` and so on replaced.
pub struct PreparedCommands(Prepared);

enum Prepared {
    State(CommandsState),
    /// A template the test host made, parsed into text.
    #[cfg(test)]
    Text(Vec<u8>),
}

/// Shows what the template is only for the test host's text.
impl std::fmt::Debug for PreparedCommands {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Prepared::State(_) => f.write_str("PreparedCommands"),
            #[cfg(test)]
            Prepared::Text(text) => write!(f, "PreparedCommands({:?})", String::from_utf8_lossy(text)),
        }
    }
}

/// Prepared arguments are equal when they are the same one, test
/// templates when their text is.
impl PartialEq for PreparedCommands {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Prepared::State(a), Prepared::State(b)) => std::ptr::eq(a, b),
            #[cfg(test)]
            (Prepared::Text(a), Prepared::Text(b)) => a == b,
            #[cfg(test)]
            _ => false,
        }
    }
}

impl Eq for PreparedCommands {}

impl PreparedCommands {
    /// Wraps a prepared argument.
    pub fn new(state: CommandsState) -> Self {
        Self(Prepared::State(state))
    }

    /// For the test host: a template whose parsed form is the template
    /// with the arguments replaced.
    #[cfg(test)]
    pub fn text(template: &[u8]) -> Self {
        Self(Prepared::Text(template.to_vec()))
    }

    /// Parses the command with `argv` as `%1`, `%2` and so on. Returns
    /// the parse error as C prints it.
    pub fn make(&self, argv: &[Vec<u8>]) -> Result<ParsedCommands, String> {
        match &self.0 {
            Prepared::State(state) => state.make(argv).map(|l| ParsedCommands(Parsed::List(l))),
            #[cfg(test)]
            Prepared::Text(template) => {
                if template.starts_with(b"bad") {
                    return Err(format!("unknown command: {}", String::from_utf8_lossy(template)));
                }
                let mut text = template.clone();
                for (i, arg) in argv.iter().enumerate() {
                    text = crate::cmd::template_replace(&text, arg, i as i32 + 1);
                }
                Ok(ParsedCommands(Parsed::Text(text)))
            }
        }
    }

    /// The prepared state, None for a test template.
    pub fn state(&self) -> Option<&CommandsState> {
        match &self.0 {
            Prepared::State(state) => Some(state),
            #[cfg(test)]
            Prepared::Text(_) => None,
        }
    }

    /// The name of the first command (for confirm-before's prompt).
    pub fn command_name(&self) -> Vec<u8> {
        match &self.0 {
            Prepared::State(state) => state.command_name(),
            #[cfg(test)]
            Prepared::Text(template) => template
                .split(|&b| b == b' ' || b == b',')
                .next()
                .unwrap_or_default()
                .to_vec(),
        }
    }
}

/// A parsed command list, ready to queue.
#[derive(Clone)]
pub struct ParsedCommands(Parsed);

#[derive(Clone)]
enum Parsed {
    List(CmdList),
    #[cfg(test)]
    Text(Vec<u8>),
}

impl ParsedCommands {
    /// Wraps a parsed list (a configuration file's commands).
    pub fn from_list(list: CmdList) -> Self {
        Self(Parsed::List(list))
    }

    /// The command list. None only for the test host's lists.
    pub fn list(&self) -> Option<&CmdList> {
        match &self.0 {
            Parsed::List(list) => Some(list),
            #[cfg(test)]
            Parsed::Text(_) => None,
        }
    }

    /// The name of the first command, None for an empty list.
    pub fn first_name(&self) -> Option<String> {
        match &self.0 {
            Parsed::List(list) => list.first_name().map(str::to_string),
            #[cfg(test)]
            Parsed::Text(text) => text
                .split(|&b| b == b' ')
                .next()
                .filter(|w| !w.is_empty())
                .map(|w| String::from_utf8_lossy(w).into_owned()),
        }
    }

    /// The test host's list as text.
    #[cfg(test)]
    pub fn text(&self) -> &[u8] {
        match &self.0 {
            Parsed::List(_) => b"",
            Parsed::Text(text) => text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_status() {
        let done = |status| JobDone {
            status,
            output: Vec::new(),
        };
        assert_eq!(done(0).exit_code(), Some(0));
        assert_eq!(done(3 << 8).exit_code(), Some(3));
        assert_eq!(done(3 << 8).signal(), None);
        assert_eq!(done(9).exit_code(), None);
        assert_eq!(done(9).signal(), Some(9));
        // Stopped, neither exited nor signalled.
        assert_eq!(done(0x137f).signal(), None);
        assert_eq!(done(0x137f).exit_code(), None);
    }

    #[test]
    fn test_templates_replace_arguments() {
        let p = PreparedCommands::text(b"set @x '%1'");
        let parsed = p.make(&[b"a'b".to_vec()]).unwrap();
        assert_eq!(parsed.text(), b"set @x 'a'b'");
        assert_eq!(p.command_name(), b"set");
        assert!(PreparedCommands::text(b"bad").make(&[]).is_err());
    }
}
