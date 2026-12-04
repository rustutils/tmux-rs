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

//! bind-key, converted to run in a [`CmdCtx`].

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdArgs, CmdCtx, CmdFlow, CmdResult};
use crate::key_string::key_string_lookup_bytes;
use crate::{CmdExec, args_parse, args_parse_type, cmd_entry, cmd_entry_flag, cmd_flag};

pub static CMD_BIND_KEY_ENTRY: cmd_entry = cmd_entry {
    name: "bind-key",
    alias: Some("bind"),

    args: args_parse::new("nrN:T:", 1, -1, Some(cmd_bind_key_args_parse)),
    usage: "[-nr] [-T key-table] [-N note] key [command [argument ...]]",

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: CmdExec::Ctx(cmd_bind_key_exec),
    source: cmd_entry_flag::zeroed(),
    target: cmd_entry_flag::zeroed(),
};

/// The command may be a command block.
fn cmd_bind_key_args_parse(_args: CmdArgs<'_>, _idx: u32) -> args_parse_type {
    args_parse_type::ARGS_PARSE_COMMANDS_OR_STRING
}

/// Errors of bind-key, with C's messages.
#[derive(Debug, thiserror::Error)]
pub enum BindKeyError {
    #[error("unknown key: {0}")]
    UnknownKey(String),
    /// The command did not parse.
    #[error("{0}")]
    Parse(String),
}

/// bind-key: binds a key in a table (-T, root with -n, prefix
/// otherwise) to a command block, a string parsed as commands or the
/// arguments after the key. Without a command the key is bound to
/// nothing, which keeps its note and repeat flag.
fn cmd_bind_key_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let keystr = args.string(0).unwrap_or_default();
    let Some(key) = key_string_lookup_bytes(keystr) else {
        return Err(BindKeyError::UnknownKey(String::from_utf8_lossy(keystr).into_owned()).into());
    };
    let table: &[u8] = match args.get('T') {
        Some(table) => table,
        None if args.has('n') => b"root",
        None => b"prefix",
    };
    let note = args.get('N');
    let repeat = args.has('r');

    if args.count() == 1 {
        ctx.bind_key(table, key, note, repeat, None);
        return Ok(CmdFlow::Done);
    }
    let commands = ctx.host().parse_arguments(1).map_err(BindKeyError::Parse)?;
    ctx.bind_key(table, key, note, repeat, Some(commands));
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_::context::CmdEffect;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts};

    /// The binding bind-key asks for, as text, or its error.
    fn run(flags: &[(char, Option<&str>)], values: &[&str]) -> Result<String, String> {
        let a = args(flags, values);
        let host = TestHost {
            plain: true,
            commands: values.iter().map(|v| v.as_bytes().to_vec()).collect(),
            ..TestHost::default()
        };
        let mut c = ctx_with(&a, parts(), host);
        cmd_bind_key_exec(&mut c).map_err(|e| e.to_string())?;
        let effects = c.take_effects();
        let [CmdEffect::BindKey { table, key, note, repeat, commands }] = &effects[..] else {
            panic!("one binding wanted");
        };
        Ok(format!(
            "{} {key:#x} {} {repeat} {}",
            String::from_utf8_lossy(table),
            note.as_deref().map_or("-".into(), String::from_utf8_lossy),
            commands
                .as_ref()
                .map_or("-".into(), |c| String::from_utf8_lossy(c.text()).into_owned()),
        ))
    }

    #[test]
    fn binds_in_the_table_of_the_flags() {
        assert_eq!(run(&[], &["x", "list-keys"]).unwrap(), "prefix 0x78 - false list-keys");
        assert_eq!(run(&[('n', None)], &["x"]).unwrap(), "root 0x78 - false -");
        let flags = [('T', Some("t1")), ('N', Some("a note")), ('r', None), ('n', None)];
        assert_eq!(
            run(&flags, &["x", "display", "hi"]).unwrap(),
            "t1 0x78 a note true display hi"
        );
    }

    #[test]
    fn errors() {
        assert_eq!(run(&[], &["Bogus", "x"]).unwrap_err(), "unknown key: Bogus");
        assert_eq!(run(&[], &["x", "bad-command"]).unwrap_err(), "unknown command: bad-command");
    }
}
