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
//! list-keys and list-commands: key bindings as bind-key commands or
//! with their notes, and the commands with their usage.

#![forbid(unsafe_code)]

use crate::cmd_::context::{
    CmdCtx, CmdFlow, CmdResult, FormatEntities, FormatScope, FormatValue, ListedBinding,
};
use crate::cmd_::{CMD_TABLE, cmd_find};
use crate::key_string::{key_string_lookup_key, key_string_lookup_name};
use crate::utf8::utf8_cstrwidth_;
use crate::{
    CmdExec, KEYC_MASK_KEY, KEYC_MASK_MODIFIERS, KEYC_NONE, KEYC_UNKNOWN, args_parse, cmd_entry,
    cmd_entry_flag, cmd_flag,
};

/// The default list-keys format: a bind-key command per binding, or with
/// -N the key and its note.
const LIST_KEYS_TEMPLATE: &[u8] = concat!(
    "#{?notes_only,",
    "#{key_prefix} ",
    "#{p|#{key_string_width}:key_string} ",
    "#{?key_note,#{key_note},#{key_command}}",
    ",",
    "bind-key #{?key_has_repeat,#{?key_repeat,-r,  },} ",
    "-T #{p|#{key_table_width}:key_table} ",
    "#{p|#{key_string_width}:#{q|a:key_string}} ",
    "#{key_command}}"
)
.as_bytes();

/// The default list-commands format.
const LIST_COMMANDS_TEMPLATE: &[u8] =
    b"#{command_list_name}#{?command_list_alias, (#{command_list_alias}),} #{command_list_usage}";

pub static CMD_LIST_KEYS_ENTRY: cmd_entry = cmd_entry {
    name: "list-keys",
    alias: Some("lsk"),

    args: args_parse::new("1aF:NO:P:rT:", 0, 1, None),
    usage: "[-1aNr] [-F format] [-O order] [-P prefix-string][-T key-table] [key]",

    flags: cmd_flag::CMD_STARTSERVER.union(cmd_flag::CMD_AFTERHOOK),
    exec: CmdExec::Ctx(cmd_list_keys_exec),
    source: cmd_entry_flag::zeroed(),
    target: cmd_entry_flag::zeroed(),
};

pub static CMD_LIST_COMMANDS_ENTRY: cmd_entry = cmd_entry {
    name: "list-commands",
    alias: Some("lscm"),

    args: args_parse::new("F:", 0, 1, None),
    usage: "[-F format] [command]",

    flags: cmd_flag::CMD_STARTSERVER.union(cmd_flag::CMD_AFTERHOOK),
    exec: CmdExec::Ctx(cmd_list_commands_exec),
    source: cmd_entry_flag::zeroed(),
    target: cmd_entry_flag::zeroed(),
};

/// What list-keys reports, with C's messages. Names that are not UTF-8
/// are shown with U+FFFD.
#[derive(Debug, thiserror::Error)]
enum ListKeysError {
    #[error("invalid key: {0}")]
    InvalidKey(String),
    #[error("unknown key: {0}")]
    UnknownKey(String),
    #[error("table {0} doesn't exist")]
    NoTable(String),
}

/// A command list-commands cannot find, with `cmd_find`'s message.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct UnknownCommand(String);

/// The prefix shown with -N: the -P argument as given (bytes, it need
/// not be UTF-8), or the name of the prefix key.
fn cmd_list_keys_get_prefix(ctx: &mut CmdCtx<'_>) -> Vec<u8> {
    if let Some(prefix) = ctx.args().get('P') {
        return prefix.to_vec();
    }
    let prefix = ctx.host().prefix_key();
    if prefix == KEYC_NONE {
        Vec::new()
    } else {
        key_string_lookup_key(prefix, 0).into_bytes()
    }
}

/// The values of one binding for the format.
fn cmd_list_keys_binding_values(bd: &ListedBinding, prefix: &[u8]) -> [(&'static str, FormatValue); 6] {
    let note = String::from_utf8_lossy(bd.note.as_deref().unwrap_or_default());
    [
        ("key_repeat", FormatValue::number(i32::from(bd.repeat))),
        ("key_note", FormatValue::Bytes(note.into_owned().into_bytes())),
        ("key_prefix", FormatValue::Bytes(prefix.to_vec())),
        ("key_table", FormatValue::Bytes(bd.table.clone())),
        ("key_string", FormatValue::Bytes(key_string_lookup_key(bd.key, 0).into_bytes())),
        ("key_command", FormatValue::Bytes(bd.command.clone())),
    ]
}

/// Lists key bindings: of the -T table, of the prefix and root tables
/// with -N, or of every table. A key argument keeps only its bindings,
/// -N only those with a note (all with -a), -1 only the first, which
/// goes to the target client's status line unless that is a control
/// client.
fn cmd_list_keys_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let keystr = args.string(0);
    let mut only = KEYC_UNKNOWN;
    if let Some(keystr) = keystr {
        only = key_string_lookup_name(keystr);
        if only == KEYC_UNKNOWN {
            return Err(ListKeysError::InvalidKey(String::from_utf8_lossy(keystr).into_owned()).into());
        }
        only &= KEYC_MASK_KEY | KEYC_MASK_MODIFIERS;
    }

    let criteria = args.sort_criteria()?;

    let table = args.get('T');
    if let Some(name) = table
        && !ctx.has_key_table(name)
    {
        return Err(ListKeysError::NoTable(String::from_utf8_lossy(name).into_owned()).into());
    }

    let prefix = cmd_list_keys_get_prefix(ctx);
    let single = args.has('1');
    let notes_only = args.has('N');
    let template = args.get('F').unwrap_or(LIST_KEYS_TEMPLATE);

    let mut l = if let Some(table) = table {
        ctx.host().key_bindings(Some(table), &criteria)
    } else if notes_only {
        let mut l = ctx.host().key_bindings(Some(b"prefix"), &criteria);
        l.extend(ctx.host().key_bindings(Some(b"root"), &criteria));
        l
    } else {
        ctx.host().key_bindings(None, &criteria)
    };

    let filter_notes = notes_only && !args.has('a');
    let filter_key = only != KEYC_UNKNOWN;
    l.retain(|bd| {
        let key = bd.key & (KEYC_MASK_KEY | KEYC_MASK_MODIFIERS);
        !(filter_key && key != only) && !(filter_notes && bd.note.is_none())
    });
    if let Some(keystr) = keystr
        && filter_key
        && l.is_empty()
    {
        return Err(ListKeysError::UnknownKey(String::from_utf8_lossy(keystr).into_owned()).into());
    }
    if single {
        l.truncate(1);
    }

    let has_repeat = l.iter().any(|bd| bd.repeat);
    let key_width = l
        .iter()
        .map(|bd| utf8_cstrwidth_(key_string_lookup_key(bd.key, 0).as_bytes()))
        .max()
        .unwrap_or(0);
    let table_width = l.iter().map(|bd| utf8_cstrwidth_(&bd.table)).max().unwrap_or(0);

    let tc = ctx.target_client();
    let scope = FormatScope::Entities(FormatEntities {
        client: tc.map(|c| c.id),
        ..FormatEntities::default()
    });
    for bd in &l {
        let mut values = vec![
            ("notes_only", FormatValue::number(i32::from(notes_only))),
            ("key_has_repeat", FormatValue::number(i32::from(has_repeat))),
            ("key_string_width", FormatValue::number(key_width)),
            ("key_table_width", FormatValue::number(table_width)),
        ];
        values.extend(cmd_list_keys_binding_values(bd, &prefix));
        let line = ctx.host().expand(&scope, &values, None, template).unwrap_or_default();
        match tc {
            Some(tc) if single && !tc.control => ctx.status_message(tc.id, line),
            _ if !line.is_empty() => ctx.print(line),
            _ => {}
        }
    }
    Ok(CmdFlow::Done)
}

/// Lists every command, or the one the argument names (found as the
/// parser finds commands: an alias, a full name or a unique prefix), with
/// its alias and usage.
fn cmd_list_commands_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let template = args.get('F').unwrap_or(LIST_COMMANDS_TEMPLATE);
    let entries: Vec<&cmd_entry> = match args.string(0) {
        None => CMD_TABLE.to_vec(),
        Some(name) => vec![cmd_find(&String::from_utf8_lossy(name)).map_err(UnknownCommand)?],
    };

    let scope = FormatScope::Entities(FormatEntities::default());
    for entry in entries {
        let values = [
            ("command_list_name", FormatValue::Bytes(entry.name.as_bytes().to_vec())),
            (
                "command_list_alias",
                FormatValue::Bytes(entry.alias.unwrap_or_default().as_bytes().to_vec()),
            ),
            ("command_list_usage", FormatValue::Bytes(entry.usage.as_bytes().to_vec())),
        ];
        let line = ctx.host().expand(&scope, &values, None, template).unwrap_or_default();
        if !line.is_empty() {
            ctx.print(line);
        }
    }
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClientId;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts, printed};
    use crate::cmd_::context::{ClientInfo, CmdEffect};
    use crate::key_string::key_string_lookup_bytes;
    use crate::global::with_key_tables;

    fn binding(table: &str, key: &str, note: Option<&str>, repeat: bool) -> ListedBinding {
        ListedBinding {
            table: table.as_bytes().to_vec(),
            key: key_string_lookup_bytes(key.as_bytes()).unwrap(),
            note: note.map(|n| n.as_bytes().to_vec()),
            repeat,
            command: format!("cmd-{key}").into_bytes(),
        }
    }

    fn host() -> TestHost {
        TestHost {
            bindings: vec![
                binding("prefix", "a", Some("note a"), false),
                binding("prefix", "M-b", None, true),
                binding("root", "F1", Some("note f1"), false),
                binding("other", "a", None, false),
            ],
            prefix: key_string_lookup_bytes(b"C-b").unwrap(),
            ..TestHost::default()
        }
    }

    fn list(flags: &[(char, Option<&str>)], values: &[&str]) -> Result<Vec<String>, String> {
        let a = args(flags, values);
        let mut c = ctx_with(&a, parts(), host());
        cmd_list_keys_exec(&mut c).map_err(|e| e.to_string())?;
        Ok(printed(&c.take_effects()))
    }

    const F: &str = "#{key_table}";

    #[test]
    fn every_binding_with_its_values() {
        let lines = list(&[('F', Some(F))], &[]).unwrap();
        assert_eq!(lines.len(), 4);
        assert!(
            lines[1].ends_with(
                " notes_only=0 key_has_repeat=1 key_string_width=3 key_table_width=6 \
                 key_repeat=1 key_note= key_prefix=C-b key_table=prefix key_string=M-b \
                 key_command=cmd-M-b"
            ),
            "{lines:?}"
        );
    }

    #[test]
    fn notes_of_prefix_and_root() {
        let lines = list(&[('F', Some(F)), ('N', None), ('P', Some("> "))], &[]).unwrap();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].contains("key_prefix=>  key_table=prefix key_string=a"), "{lines:?}");
        assert!(lines[1].contains("key_table=root key_string=F1"), "{lines:?}");
        assert_eq!(list(&[('F', Some(F)), ('N', None), ('a', None)], &[]).unwrap().len(), 3);
    }

    #[test]
    fn one_key() {
        let lines = list(&[('F', Some(F))], &["a"]).unwrap();
        assert_eq!(lines.len(), 2, "both tables with a");
        assert_eq!(list(&[], &["z"]), Err("unknown key: z".into()));
        assert_eq!(list(&[], &["Bogus-Key"]), Err("invalid key: Bogus-Key".into()));
        assert_eq!(list(&[], &["None"]), Err("unknown key: None".into()));
    }

    #[test]
    fn a_table_that_does_not_exist() {
        assert_eq!(list(&[('T', Some("nosuch"))], &[]), Err("table nosuch doesn't exist".into()));
    }

    #[test]
    fn a_table() {
        with_key_tables(|t| t.get_or_create(b"other"));
        let lines = list(&[('F', Some(F)), ('T', Some("other"))], &[]).unwrap();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("key_table=other"), "{lines:?}");
    }

    #[test]
    fn single_goes_to_the_status_line_of_a_client() {
        let mut p = parts();
        p.target_client = Some(ClientInfo {
            id: ClientId(3),
            attached: true,
            control: false,
        });
        let a = args(&[('1', None), ('F', Some(F))], &[]);
        let mut c = ctx_with(&a, p, host());
        cmd_list_keys_exec(&mut c).unwrap();
        let effects = c.take_effects();
        assert_eq!(effects.len(), 1);
        assert!(
            matches!(&effects[0], CmdEffect::StatusMessage { client: ClientId(3), text }
                if text.starts_with(b"#{key_table} c3")),
        );

        let mut p = parts();
        p.target_client = Some(ClientInfo {
            id: ClientId(3),
            attached: true,
            control: true,
        });
        let mut c = ctx_with(&a, p, host());
        cmd_list_keys_exec(&mut c).unwrap();
        assert_eq!(printed(&c.take_effects()).len(), 1, "a control client gets output");
    }

    #[test]
    fn an_empty_line_is_not_printed() {
        assert_eq!(list(&[('F', Some(""))], &[]).unwrap().len(), 4, "the test host adds text");
    }

    #[test]
    fn commands() {
        let a = args(&[('F', Some("x"))], &["lsk"]);
        let mut c = ctx_with(&a, parts(), host());
        cmd_list_commands_exec(&mut c).unwrap();
        let lines = printed(&c.take_effects());
        assert_eq!(
            lines,
            ["x c- s- w- p- command_list_name=list-keys command_list_alias=lsk \
              command_list_usage=[-1aNr] [-F format] [-O order] [-P prefix-string][-T key-table] [key]"]
        );

        let a = args(&[], &["list"]);
        let result = cmd_list_commands_exec(&mut ctx_with(&a, parts(), host()));
        assert!(
            result.err().is_some_and(|e| e.to_string().starts_with("ambiguous command: list, could be: ")),
        );

        let a = args(&[], &[]);
        let mut c = ctx_with(&a, parts(), host());
        cmd_list_commands_exec(&mut c).unwrap();
        assert_eq!(printed(&c.take_effects()).len(), CMD_TABLE.len());
    }
}
