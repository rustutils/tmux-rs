// Copyright (c) 2008 Tiago Cunha <me@tiagocunha.org>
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
//! source-file: read files and run the commands in them. Converted to run
//! in a [`CmdCtx`].
//!
//! Each path is a glob pattern, relative to the client's working
//! directory (with -F a format first), or "-" for the client's standard
//! input. The files are read one after the other through the client.
//! Each file's commands are parsed with the command's target and queued
//! after those of the file before, so they run in order before anything
//! queued after source-file. Parse errors are collected as the
//! configuration's causes and printed by an item queued after the last
//! file's commands, which also lowers the nesting depth again. While the
//! configuration loads that item is not queued, so the depth stays raised
//! and the causes are printed with the configuration's (as 3.8).

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cfg::SOURCE_FILE_DEPTH_LIMIT;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult, FileDone, QuietError};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};
use crate::cmd_parse::CmdParseInputFlags;
use crate::server_client::ClientId;
use crate::text_bytes::ByteText;

pub static CMD_SOURCE_FILE_ENTRY: CmdEntry = CmdEntry {
    name: "source-file",
    alias: Some("source"),

    args: ArgsParse::new("t:Fnqv", 1, -1, None),
    usage: "[-Fnqv] [-t target-pane] path ...",

    target: CmdEntryFlag::new(
        b't',
        CmdFindType::Pane,
        CmdFindFlags::CMD_FIND_CANFAIL,
    ),

    flags: CmdFlag::empty(),
    exec: cmd_source_file_exec,
    source: CmdEntryFlag::NONE,
};

/// source-file's errors.
#[derive(Debug, thiserror::Error)]
pub enum SourceFileError {
    /// The client (or the commands without one) is already
    /// `SOURCE_FILE_DEPTH_LIMIT` files deep.
    #[error("too many nested files")]
    TooManyNested,
}

/// What a source-file command carries from one file to the next.
struct Sourcing {
    /// The client whose depth the command raised, None for the commands
    /// without one.
    client: Option<ClientId>,
    flags: CmdParseInputFlags,
    /// The files to read, in order.
    files: Vec<Vec<u8>>,
    /// The file being read.
    current: usize,
    /// Whether a pattern or a file failed.
    failed: bool,
}

/// Escapes what glob would take as special in a directory name: every
/// ASCII byte that is not a letter, a digit or '/'.
fn quote_for_glob(path: &[u8]) -> Vec<u8> {
    let mut quoted = Vec::with_capacity(2 * path.len());
    for &c in path {
        if c < 128 && !c.is_ascii_alphanumeric() && c != b'/' {
            quoted.push(b'\\');
        }
        quoted.push(c);
    }
    quoted
}

fn cmd_source_file_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let client = ctx.client();
    let client_id = client.map(|c| c.id);

    if ctx.host().source_depth(client_id) >= SOURCE_FILE_DEPTH_LIMIT {
        return Err(SourceFileError::TooManyNested.into());
    }
    ctx.enter_source(client_id);

    let mut flags = CmdParseInputFlags::empty();
    if args.has('q') {
        flags |= CmdParseInputFlags::CMD_PARSE_QUIET;
    }
    if args.has('n') {
        flags |= CmdParseInputFlags::CMD_PARSE_PARSEONLY;
    }
    // Verbose reaches the files a verbose file sources, but not for a
    // control client.
    if !client.is_some_and(|c| c.control)
        && (args.has('v') || ctx.parse_flags().intersects(CmdParseInputFlags::CMD_PARSE_VERBOSE))
    {
        flags |= CmdParseInputFlags::CMD_PARSE_VERBOSE;
    }

    let cwd = quote_for_glob(&ctx.host().cwd(client_id, None));
    let mut files = Vec::new();
    let mut failed = false;
    for i in 0..args.count() {
        let mut path = args.string(i).unwrap_or_default().to_vec();
        if args.has('F') {
            path = ctx.expand_target(&path);
        }
        if path == b"-" {
            files.push(path);
            continue;
        }

        let pattern = if path.starts_with(b"/") {
            path.clone()
        } else {
            [&cwd[..], b"/", &path[..]].concat()
        };
        match ctx.host().glob(&pattern) {
            Ok(paths) => files.extend(paths),
            Err(error) => {
                if !error.no_match || !flags.intersects(CmdParseInputFlags::CMD_PARSE_QUIET) {
                    ctx.error(ByteText::format(format_args!("{}: {}", error.message, ByteText(path.clone()))));
                    failed = true;
                }
            }
        }
    }

    let state = Sourcing {
        client: client_id,
        flags,
        files,
        current: 0,
        failed,
    };
    if state.files.is_empty() {
        complete(ctx, &state);
        if state.failed {
            return Err(QuietError.into());
        }
        return Ok(CmdFlow::Done);
    }
    Ok(read_current(state))
}

/// Reads the current file.
fn read_current(state: Sourcing) -> CmdFlow {
    CmdFlow::ReadFile {
        path: state.files[state.current].clone(),
        then: Box::new(move |ctx, done| file_done(ctx, state, done)),
    }
}

/// A file has been read: parses and queues its commands, then reads the
/// next file or ends the command.
fn file_done(ctx: &mut CmdCtx<'_>, mut state: Sourcing, done: FileDone) -> CmdResult {
    match done {
        // As 3.8, a file that cannot be read is an error message but does
        // not fail the command.
        Err(error) => ctx.error(ByteText::format(format_args!("{error}"))),
        Ok(data) if data.is_empty() => {}
        Ok(data) => {
            let path = String::from_utf8_lossy(&state.files[state.current]).into_owned();
            match ctx.host().parse_config(&data, &path, state.flags) {
                Err(error) => {
                    ctx.config_cause(error);
                    state.failed = true;
                }
                Ok(None) => {}
                Ok(Some(commands)) => ctx.queue_config(commands, path),
            }
        }
    }

    state.current += 1;
    if state.current < state.files.len() {
        return Ok(read_current(state));
    }
    complete(ctx, &state);
    Ok(CmdFlow::Done)
}

/// Ends the command once the configuration has loaded: a failure is the
/// exit status of a client without a session, and the item that prints
/// the causes and lowers the depth goes after the last file's commands.
fn complete(ctx: &mut CmdCtx<'_>, state: &Sourcing) {
    if !ctx.host().config_loaded() {
        return;
    }
    if state.failed {
        ctx.set_client_retval(1);
    }
    ctx.source_file_done(state.client);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd::context::{ClientInfo, CmdCtxParts, CmdEffect, FileError};

    fn host() -> TestHost {
        TestHost {
            plain: true,
            cwd: b"/home/a b".to_vec(),
            config_loaded: true,
            globs: vec![
                (b"/home/a\\ b/x.conf".to_vec(), vec![b"/home/a b/x.conf".to_vec()]),
                (b"/etc/*.conf".to_vec(), vec![b"/etc/1.conf".to_vec(), b"/etc/2.conf".to_vec()]),
            ],
            ..TestHost::default()
        }
    }

    fn with_client(control: bool) -> CmdCtxParts {
        let mut p = parts();
        p.client = Some(ClientInfo {
            id: ClientId(1),
            attached: false,
            control,
            read_only: false,
        });
        p
    }

    /// Describes effects as text, for comparing.
    fn describe(effects: &[CmdEffect]) -> Vec<String> {
        effects
            .iter()
            .map(|e| match e {
                CmdEffect::Error(text) => format!("error {text}"),
                CmdEffect::ConfigCause(text) => format!("cause {text}"),
                CmdEffect::QueueConfig { commands, path } => {
                    format!("queue {path}: {}", String::from_utf8_lossy(commands.text()))
                }
                CmdEffect::EnterSource(c) => format!("enter {c:?}"),
                CmdEffect::SourceFileDone(c) => format!("done {c:?}"),
                CmdEffect::ClientRetval(r) => format!("retval {r}"),
                _ => "other".to_string(),
            })
            .collect()
    }

    /// Runs source-file with `flags` and `paths`, then answers each file
    /// read from `reads` in turn. Returns the effects and the last result.
    fn run(
        flags: &[(char, Option<&str>)],
        paths: &[&str],
        parts: CmdCtxParts,
        host: TestHost,
        reads: Vec<FileDone>,
    ) -> (Vec<String>, Vec<Vec<u8>>, CmdResult) {
        let a = args(flags, paths);
        let mut ctx = ctx_with(&a, parts, host);
        let mut result = cmd_source_file_exec(&mut ctx);
        let mut read = Vec::new();
        let mut reads = reads.into_iter();
        while let Ok(CmdFlow::ReadFile { path, then }) = result {
            read.push(path);
            let done = reads.next().expect("an answer for each read");
            result = then(&mut ctx, done);
        }
        (describe(&ctx.take_effects()), read, result)
    }

    #[test]
    fn quotes_for_glob() {
        assert_eq!(quote_for_glob(b"/a b/c-d/\xc3\xa9"), b"/a\\ b/c\\-d/\xc3\xa9");
    }

    #[test]
    fn reads_files_in_order_and_queues_them() {
        let (effects, read, result) = run(
            &[],
            &["x.conf", "/etc/*.conf"],
            with_client(false),
            host(),
            vec![Ok(b"set @a 1".to_vec()), Ok(Vec::new()), Ok(b"set @b 2".to_vec())],
        );
        assert_eq!(read, [&b"/home/a b/x.conf"[..], b"/etc/1.conf", b"/etc/2.conf"]);
        assert_eq!(
            effects,
            [
                "enter Some(ClientId(1))",
                "queue /home/a b/x.conf: set @a 1",
                "queue /etc/2.conf: set @b 2",
                "done Some(ClientId(1))",
            ]
        );
        assert!(matches!(result, Ok(CmdFlow::Done)));
    }

    #[test]
    fn errors() {
        // A pattern that matches nothing, quiet or not.
        let (effects, read, result) = run(&[], &["none"], parts(), host(), Vec::new());
        assert!(read.is_empty());
        assert_eq!(
            effects,
            ["enter None", "error No such file or directory: none", "retval 1", "done None"]
        );
        assert!(result.err().unwrap().is::<QuietError>());
        let (effects, _, result) = run(&[('q', None)], &["none"], parts(), host(), Vec::new());
        assert_eq!(effects, ["enter None", "done None"]);
        assert!(matches!(result, Ok(CmdFlow::Done)));

        // A file that cannot be read, and one that does not parse.
        let (effects, _, result) = run(
            &[],
            &["/etc/*.conf"],
            parts(),
            host(),
            vec![
                Err(FileError {
                    message: "Is a directory".to_string(),
                    path: "/etc/1.conf".into(),
                }),
                Ok(b"bad".to_vec()),
            ],
        );
        assert_eq!(
            effects,
            [
                "enter None",
                "error Is a directory: /etc/1.conf",
                "cause /etc/2.conf:1: bad",
                "retval 1",
                "done None",
            ]
        );
        assert!(matches!(result, Ok(CmdFlow::Done)));

        let mut deep = host();
        deep.source_depth = SOURCE_FILE_DEPTH_LIMIT;
        let (effects, _, result) = run(&[], &["x.conf"], parts(), deep, Vec::new());
        assert!(effects.is_empty());
        assert_eq!(result.err().unwrap().to_string(), "too many nested files");
    }

    #[test]
    fn while_the_configuration_loads_the_end_is_not_queued() {
        let mut loading = host();
        loading.config_loaded = false;
        let (effects, _, _) = run(&[], &["x.conf"], parts(), loading, vec![Ok(b"bad".to_vec())]);
        assert_eq!(effects, ["enter None", "cause /home/a b/x.conf:1: bad"]);
    }

    #[test]
    fn stdin_and_parse_only() {
        let (effects, read, _) = run(&[('n', None)], &["-"], parts(), host(), vec![Ok(b"set @a 1".to_vec())]);
        assert_eq!(read, [b"-"]);
        assert_eq!(effects, ["enter None", "done None"]);
    }

    #[test]
    fn verbose_reaches_nested_files_but_not_control_clients() {
        let read = || vec![Ok(b"set @a 1".to_vec())];
        let (effects, _, _) = run(&[('v', None)], &["-"], parts(), host(), read());
        assert_eq!(effects[1], "queue -: verbose: set @a 1");
        let mut nested = parts();
        nested.parse_flags = CmdParseInputFlags::CMD_PARSE_VERBOSE;
        let (effects, _, _) = run(&[], &["-"], nested, host(), read());
        assert_eq!(effects[1], "queue -: verbose: set @a 1");
        let (effects, _, _) = run(&[('v', None)], &["-"], with_client(true), host(), read());
        assert_eq!(effects[1], "queue -: set @a 1");
    }
}
