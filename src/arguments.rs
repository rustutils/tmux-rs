// Copyright (c) 2010 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! Command argument parsing and management.
//!
//! Implements getopt-style flag parsing for tmux commands. Each command defines
//! an [`ArgsParse`] template (e.g. `"bt:T:"`) specifying which flags it accepts
//! and whether they take arguments (`:` suffix, `::` for optional).
//!
//! An [`Args`] set contains:
//! - **Flags**: stored in a `BTreeMap<u8, Box<ArgsEntry>>`, keyed by flag character.
//!   The map is ordered by flag byte like the C tree, so flags print in the
//!   same order as C tmux (`args_print`).
//!   Each entry tracks a count (for repeated flags like `-vvv`) and optional values.
//! - **Positional arguments**: a count and a pointer to an array of [`ArgsValue`].
//!
//! Values can be strings (`ARGS_STRING`), command blocks (`ARGS_COMMANDS`), or
//! none (`ARGS_NONE`). The `args_escape` function handles shell quoting for
//! display and serialization.

use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::ptr::{NonNull, null_mut};
use std::sync::atomic;

use tmux_log::fatalx;

use crate::cmd::context::CmdArgs;
use crate::cmd::find::cmd_find_copy_state;
use crate::cmd::parse::{CmdParseInput, CmdParseResult, cmd_parse_from_string};
use crate::cmd::queue::{CmdqItem, cmdq_get_target, cmdq_get_target_client};
use crate::cmd::{
    Cmd, cmd_get_args, cmd_get_source, cmd_list_copy, cmd_list_print, cmd_log_argv,
    template_replace, template_replace_cstring,
};
use crate::compat::VisFlags;
use crate::ffi::function_name;
use crate::format::format_single_from_target;
use crate::options::CmdList;
use crate::server::client::client_to_id;
use crate::utf8::utf8_stravis;

/// Argument value (tagged union as Rust enum).
///
/// Replaces the C-style `args_type` and `args_value_union` pair. The string variant
/// owns its allocation via `CString`. The commands variant carries a refcounted
/// shared [`CmdList`](crate::cmd::CmdList) and a lazily-populated cached printable form.
#[derive(Clone)]
pub enum ArgsValue {
    #[cfg_attr(not(any(test, fuzzing)), expect(dead_code, reason = "only the tests construct it"))]
    None,
    String {
        string: CString,
    },
    Commands {
        cmdlist: CmdList,
        cached: std::cell::OnceCell<CString>,
    },
}

impl ArgsValue {
    /// Create a `String` variant holding `string`.
    pub fn new_string(string: CString) -> Self {
        ArgsValue::String { string }
    }

    /// Create a `Commands` variant holding `cmdlist`.
    pub fn new_commands(cmdlist: CmdList) -> Self {
        ArgsValue::Commands {
            cmdlist,
            cached: std::cell::OnceCell::new(),
        }
    }
}

/// Arguments parsing type.

#[derive(Eq, PartialEq)]
pub enum ArgsParseType {
    Invalid,
    String,
    CommandsOrString,
    #[cfg_attr(not(fuzzing), expect(dead_code))]
    Commands,
}

/// A command's argument parse callback: given the arguments parsed so far
/// (the flags and the values before this one) and the index of the value,
/// says what kind of value it may be.
pub type ArgsParseCb = Option<fn(CmdArgs<'_>, u32) -> ArgsParseType>;

pub struct ArgsParse {
    pub template: &'static str,
    pub lower: i32,
    pub upper: i32,
    pub cb: ArgsParseCb,
}

impl ArgsParse {
    pub const fn new(template: &'static str, lower: i32, upper: i32, cb: ArgsParseCb) -> Self {
        Self {
            template,
            lower,
            upper,
            cb,
        }
    }
}

const ARGS_ENTRY_OPTIONAL_VALUE: i32 = 1;
pub struct ArgsEntry {
    pub flag: u8,
    pub values: Vec<ArgsValue>,
    pub count: u32,

    pub flags: i32,
}

/// A command's parsed arguments: its flags by letter and its other
/// values in order.
#[derive(Default)]
pub struct Args {
    pub tree: BTreeMap<u8, ArgsEntry>,
    pub values: Vec<ArgsValue>,
}

pub struct ArgsCommandState<'a> {
    pub cmdlist: Option<CmdList>,
    /// The command as a string, when it is not a command block.
    pub cmd: Vec<u8>,
    pub pi: CmdParseInput<'a>,
    /// Whether the commands are parsed for the item that runs on when
    /// they are made (the waiting command's), as C keeps `pi.item`.
    pub wait: bool,
}

pub fn args_find_ref(args: &Args, flag: u8) -> Option<&ArgsEntry> {
    args.tree.get(&flag)
}

pub fn args_type_to_string(value: &ArgsValue) -> &'static str {
    match value {
        ArgsValue::None => "NONE",
        ArgsValue::String { .. } => "STRING",
        ArgsValue::Commands { .. } => "COMMANDS",
    }
}

/// Return a value as a C string. For Commands variants the printable
/// form is computed lazily (on first access) and cached.
pub fn args_value_as_string(value: &ArgsValue) -> &CStr {
    match value {
        ArgsValue::None => c"",
        ArgsValue::String { string } => string,
        ArgsValue::Commands { cmdlist, cached } => {
            cached.get_or_init(|| CString::new(cmd_list_print(cmdlist, 0)).unwrap_or_default())
        }
    }
}

impl Args {
    /// An empty argument set.
    pub fn new() -> Self {
        Self::default()
    }
}

/// Sets the argument of `flag`: `rest`, the part of its word after the
/// flag, or else the next value, which `i` then moves past. An optional
/// argument is left out when there is none or the next value is a flag.
fn args_parse_flag_argument(
    values: &[ArgsValue],
    args: &mut Args,
    i: &mut usize,
    rest: &[u8],
    flag: u8,
    optional_argument: bool,
) -> Result<(), String> {
    let value = if rest.is_empty() {
        let argument = if *i >= values.len() {
            None
        } else {
            let arg = &values[*i];
            if !matches!(arg, ArgsValue::String { .. }) {
                return Err(format!("-{} argument must be a string", flag as char));
            }
            Some(arg)
        };

        let Some(argument) = argument else {
            if optional_argument {
                log_debug!("{}: -{} (optional)", "args_parse_flag_argument", flag);
                args_set(args, flag, None, ARGS_ENTRY_OPTIONAL_VALUE);
                return Ok(());
            }
            return Err(format!("-{} expects an argument", flag as char));
        };

        // An optional value is not taken from an argument that is a
        // flag or "--" (3.8), so "-U -L 4" and "-R -- -1" parse.
        if optional_argument
            && let ArgsValue::String { string } = argument
            && let [b'-', next, ..] = string.to_bytes()
            && (*next == b'-' || next.is_ascii_alphabetic())
        {
            log_debug!("{}: -{} (optional)", "args_parse_flag_argument", flag);
            args_set(args, flag, None, ARGS_ENTRY_OPTIONAL_VALUE);
            return Ok(());
        }

        *i += 1;
        argument.clone()
    } else {
        // The rest of a C string's bytes, so it has no NUL.
        ArgsValue::new_string(CString::new(rest).expect("no NUL in an argument"))
    };

    let s = args_value_as_string(&value);
    log_debug!("{}: -{} = {}", "args_parse_flag_argument", flag, s.to_string_lossy());
    args_set(args, flag, Some(value), 0);
    Ok(())
}

/// Parses the flags in value `i`: 1 when it is not a word of flags (or
/// is `--`), 0 when it was one, with `i` moved past it and any argument
/// it took.
fn args_parse_flags(
    parse: &ArgsParse,
    values: &[ArgsValue],
    args: &mut Args,
    i: &mut usize,
) -> Result<i32, Option<String>> {
    let ArgsValue::String { string } = &values[*i] else {
        return Ok(1);
    };
    let word = string.to_bytes();
    log_debug!("{}: next {}", function_name!(), String::from_utf8_lossy(word));
    let Some(flags) = word.strip_prefix(b"-") else {
        return Ok(1);
    };
    if flags.is_empty() {
        return Ok(1);
    }
    *i += 1;
    if flags == b"-" {
        return Ok(1);
    }

    let template = parse.template.as_bytes();
    for (n, &flag) in flags.iter().enumerate() {
        if flag == b'?' {
            return Err(None);
        }
        if !flag.is_ascii_alphanumeric() {
            return Err(Some(format!("invalid flag -{}", flag as char)));
        }

        let Some(found) = template.iter().position(|&ch| ch == flag) else {
            return Err(Some(format!("unknown flag -{}", flag as char)));
        };
        if template.get(found + 1) != Some(&b':') {
            log_debug!("{}: -{}", function_name!(), flag as char);
            args_set(args, flag, None, 0);
            continue;
        }
        let optional_argument = template.get(found + 2) == Some(&b':');
        return args_parse_flag_argument(values, args, i, &flags[n + 1..], flag, optional_argument)
            .map(|()| 0)
            .map_err(Some);
    }
    Ok(0)
}

/// Parse arguments into a new argument set.
pub unsafe fn args_parse(
    parse: *const ArgsParse,
    values: &[ArgsValue],
) -> Result<Args, Option<String>> {
    unsafe {
        let mut type_: ArgsParseType;

        let mut args = Args::new();
        if values.is_empty() {
            return Ok(args);
        }

        let mut i: usize = 1;
        while i < values.len() {
            match args_parse_flags(&*parse, values, &mut args, &mut i) {
                Ok(1) => break,
                Ok(_) => {}
                Err(e) => {
                    return Err(e);
                }
            }
        }
        log_debug!("{}: flags end at {} of {}", function_name!(), i, values.len());
        if i != values.len() {
            while i < values.len() {
                let value = &values[i];

                let s = args_value_as_string(value);
                log_debug!(
                    "{}: {} = {} (type {})",
                    function_name!(),
                    i,
                    s.to_string_lossy(),
                    args_type_to_string(value),
                );

                if let Some(cb) = (*parse).cb {
                    type_ = cb(CmdArgs::new(&args), args.values.len() as u32);
                    if type_ == ArgsParseType::Invalid {
                        return Err(None);
                    }
                } else {
                    type_ = ArgsParseType::String;
                }

                match type_ {
                    ArgsParseType::Invalid => fatalx("unexpected argument type"),
                    ArgsParseType::String => {
                        if !matches!(value, ArgsValue::String { .. }) {
                            let msg = format!(
                                "argument {} must be \"string\"",
                                args.values.len() + 1
                            );
                            return Err(Some(msg));
                        }
                        args.values.push(value.clone());
                    }
                    ArgsParseType::CommandsOrString => {
                        args.values.push(value.clone());
                    }
                    ArgsParseType::Commands => {
                        if !matches!(value, ArgsValue::Commands { .. }) {
                            let msg = format!(
                                "argument {} must be {{ commands }}",
                                args.values.len() + 1
                            );
                            return Err(Some(msg));
                        }
                        args.values.push(value.clone());
                    }
                }
                i += 1;
            }
        }

        if (*parse).lower != -1 && (args.values.len() as i32) < (*parse).lower {
            let msg = format!("too few arguments (need at least {})", (*parse).lower);
            return Err(Some(msg));
        }
        if (*parse).upper != -1 && (args.values.len() as i32) > (*parse).upper {
            let msg = format!("too many arguments (need at most {})", (*parse).upper);
            return Err(Some(msg));
        }
        Ok(args)
    }
}

/// Copy an `args_value` while expanding `%N` template references.
fn args_copy_value_expanded(from: &ArgsValue, argv: &[CString]) -> ArgsValue {
    {
        match from {
            ArgsValue::None => ArgsValue::None,
            ArgsValue::String { string } => {
                let mut expanded = string.clone();
                for (i, arg) in (1..).zip(argv) {
                    // The argument's bytes, as 3.8 puts them in.
                    expanded = template_replace_cstring(expanded.as_bytes(), arg.to_bytes(), i);
                }
                ArgsValue::new_string(expanded)
            }
            ArgsValue::Commands { cmdlist, .. } => {
                ArgsValue::new_commands(cmd_list_copy(cmdlist, argv))
            }
        }
    }
}

/// Copy an arguments set.
pub fn args_copy(args: &Args, argv: &[CString]) -> Args {
    {
        cmd_log_argv!(argv, "{}", function_name!());

        let mut new_args = Args::new();
        for entry in args.tree.values() {
            if entry.values.is_empty() {
                for _ in 0..entry.count {
                    args_set(&mut new_args, entry.flag, None, 0);
                }
                continue;
            }
            for value in &entry.values {
                let new_value = args_copy_value_expanded(value, argv);
                args_set(&mut new_args, entry.flag, Some(new_value), 0);
            }
        }
        for value in &args.values {
            new_args
                .values
                .push(args_copy_value_expanded(value, argv));
        }

        new_args
    }
}

pub fn args_from_vector(argv: &[CString]) -> Vec<ArgsValue> {
    argv.iter().cloned().map(ArgsValue::new_string).collect()
}

/// Appends a value to a printed argument list, with a space before it
/// unless the list is empty.
fn args_print_add_value(buf: &mut String, value: &ArgsValue) {
    if !buf.is_empty() {
        buf.push(' ');
    }
    match value {
        ArgsValue::None => (),
        ArgsValue::Commands { cmdlist, .. } => {
            let printed = cmd_list_print(cmdlist, 0);
            buf.push_str("{ ");
            buf.push_str(&printed);
            buf.push_str(" }");
        }
        ArgsValue::String { string } => buf.push_str(&args_escape(string.as_bytes())),
    }
}

/// Prints the flags and arguments of `args` as a command line would have
/// them: flags without values first, then flags with values, then the
/// arguments.
pub fn args_print(args: &Args) -> String {
    {
        let mut last: Option<&ArgsEntry> = None;
        let mut buf = String::new();

        // Process the flags first.
        for entry in args.tree.values() {
            if entry.flags & ARGS_ENTRY_OPTIONAL_VALUE != 0 {
                continue;
            }
            if !entry.values.is_empty() {
                continue;
            }

            if buf.is_empty() {
                buf.push('-');
            }
            for _ in 0..entry.count {
                buf.push(entry.flag as char);
            }
        }

        // Then the flags with arguments.
        for entry in args.tree.values() {
            if entry.flags & ARGS_ENTRY_OPTIONAL_VALUE != 0 {
                if !buf.is_empty() {
                    buf.push(' ');
                }
                buf.push('-');
                buf.push(entry.flag as char);
                last = Some(entry);
                continue;
            }
            if entry.values.is_empty() {
                continue;
            }
            for value in &entry.values {
                if !buf.is_empty() {
                    buf.push(' ');
                }
                buf.push('-');
                buf.push(entry.flag as char);
                args_print_add_value(&mut buf, value);
            }
            last = Some(entry);
        }
        if last.is_some_and(|last| last.flags & ARGS_ENTRY_OPTIONAL_VALUE != 0) {
            buf.push_str(" --");
        }

        // And finally the argument vector.
        for value in &args.values {
            args_print_add_value(&mut buf, value);
        }

        buf
    }
}

/// Escapes an argument so that parsing it gives it back: quoted when it
/// has characters the parser treats specially, and with characters that
/// are not printable made visible.
pub fn args_escape(s: &[u8]) -> String {
    const DQUOTED: &[u8] = b" #';${}%";
    const SQUOTED: &[u8] = b" \"";

    if s.is_empty() {
        return "''".to_string();
    }
    let quotes = if s.iter().any(|b| DQUOTED.contains(b)) {
        Some('"')
    } else if s.iter().any(|b| SQUOTED.contains(b)) {
        Some('\'')
    } else {
        None
    };

    if s.len() == 1 && s[0] != b' ' && (quotes.is_some() || s[0] == b'~') {
        return format!("\\{}", s[0] as char);
    }

    let mut flags =
        VisFlags::VIS_OCTAL | VisFlags::VIS_CSTYLE | VisFlags::VIS_TAB | VisFlags::VIS_NL;
    if quotes == Some('"') {
        flags |= VisFlags::VIS_DQ;
    }
    let escaped = String::from_utf8_lossy(&utf8_stravis(s, flags)).into_owned();
    let tilde = escaped.starts_with('~');

    match quotes {
        Some('\'') => format!("'{escaped}'"),
        Some(_) if tilde => format!("\"\\{escaped}\""),
        Some(_) => format!("\"{escaped}\""),
        None if tilde => format!("\\{escaped}"),
        None => escaped,
    }
}

// a better name for this might be args_count, but that name already exists
// so it would be confusing to use
pub fn args_has(args: &Args, flag: char) -> bool {
    debug_assert!(flag.is_ascii());
    args_find_ref(args, flag as u8).is_some_and(|entry| entry.count != 0)
}

pub fn args_set(args: &mut Args, flag: u8, value: Option<ArgsValue>, flags: i32) {
    let entry = args.tree.entry(flag).or_insert_with(|| ArgsEntry {
        flag,
        values: Vec::new(),
        count: 0,
        flags,
    });
    entry.count += 1;
    if let Some(value) = value
        && !matches!(value, ArgsValue::None)
    {
        entry.values.push(value);
    }
}

/// The last value of flag `flag`, if it is a string.
pub fn args_get(args: &Args, flag: u8) -> Option<&CStr> {
    match args_find_ref(args, flag)?.values.last() {
        Some(ArgsValue::String { string }) => Some(string),
        _ => None,
    }
}

/// The entries, by flag.
pub fn args_entry_list(args: &Args) -> Vec<&ArgsEntry> {
    args.tree.values().collect()
}

/// Get argument count.
pub fn args_count(args: &Args) -> u32 {
    args.values.len() as u32
}

/// Get argument values as a slice.
pub fn args_values(args: &Args) -> &[ArgsValue] {
    &args.values
}

/// Get a single argument value by index, or `None` if out of range.
/// Get a single argument value by index, or `None` if out of range.
pub fn args_value(args: &Args, idx: u32) -> Option<&ArgsValue> {
    args.values.get(idx as usize)
}

/// Return argument as string, or `None` if `idx` is out of range.
pub fn args_string(args: &Args, idx: u32) -> Option<&CStr> {
    args.values.get(idx as usize).map(args_value_as_string)
}

/// Save bits to make a command later.
pub unsafe fn args_make_commands_prepare<'a>(
    self_: *const Cmd,
    item: *mut CmdqItem,
    idx: u32,
    default_command: Option<&[u8]>,
    wait: bool,
    expand: bool,
) -> *mut ArgsCommandState<'a> {
    unsafe {
        let args = cmd_get_args(self_);
        let target = cmdq_get_target(item);
        let tc = cmdq_get_target_client(item);

        let state = Box::into_raw(Box::new(ArgsCommandState {
            cmdlist: None,
            cmd: Vec::new(),
            pi: CmdParseInput::default(),
            wait: false,
        }));

        let cmd = if (idx as usize) < args.values.len() {
            let value = &args.values[idx as usize];
            match value {
                ArgsValue::Commands { cmdlist, .. } => {
                    (*state).cmdlist = Some(cmdlist.clone());
                    return state;
                }
                ArgsValue::String { string } => string.to_bytes(),
                ArgsValue::None => default_command.unwrap_or_else(|| fatalx("argument out of range")),
            }
        } else {
            default_command.unwrap_or_else(|| fatalx("argument out of range"))
        };

        if expand {
            let expanded = format_single_from_target(item, cmd);
            (*state).cmd = expanded.to_bytes().to_vec();
        } else {
            (*state).cmd = cmd.to_vec();
        }
        log_debug!("{}: {}", function_name!(), String::from_utf8_lossy(&(*state).cmd));

        (*state).wait = wait;
        let (file, line) = cmd_get_source(self_);
        (*state).pi.line.store(line, atomic::Ordering::SeqCst);
        // Leaked here and taken back by args_make_commands_free: the
        // parse input borrows it for as long as the state lives.
        (*state).pi.file = file.map(|f| &*Box::leak(Box::<str>::from(f)));
        (*state).pi.c = client_to_id(tc);
        cmd_find_copy_state(&mut (*state).pi.fs, &*target);

        state
    }
}

/// Return argument as command.
pub unsafe fn args_make_commands(
    state: *mut ArgsCommandState,
    item: *mut CmdqItem,
    argv: &[CString],
) -> CmdParseResult {
    unsafe {
        // The caller always gets its own reference to the list.
        if let Some(cmdlist) = &(*state).cmdlist {
            if argv.is_empty() {
                return Ok(cmdlist.clone());
            }
            return Ok(cmd_list_copy(cmdlist, argv));
        }

        let mut cmd = (*state).cmd.clone();
        log_debug!("{}: {}", function_name!(), String::from_utf8_lossy(&cmd));
        cmd_log_argv!(argv, "args_make_commands");
        for (i, arg) in (1..).zip(argv) {
            let arg = arg.to_bytes();
            cmd = template_replace(&cmd, arg, i);
            log_debug!(
                "{}: %%{} {}: {}",
                function_name!(),
                i,
                String::from_utf8_lossy(arg),
                String::from_utf8_lossy(&cmd)
            );
        }
        log_debug!("{}: {}", function_name!(), String::from_utf8_lossy(&cmd));

        // The item is lent to the parser for this call only.
        if (*state).wait {
            (*state).pi.item = item;
        }
        let pr = cmd_parse_from_string(&cmd, Some(&(*state).pi));
        (*state).pi.item = null_mut();
        pr
    }
}

/// Free commands state.
pub unsafe fn args_make_commands_free(state: *mut ArgsCommandState) {
    unsafe {
        if let Some(file) = (*state).pi.file.take() {
            drop(Box::from_raw(std::ptr::from_ref(file).cast_mut()));
        }
        drop(Box::from_raw(state));
    }
}

/// Get prepared command.
pub unsafe fn args_make_commands_get_command(state: *mut ArgsCommandState) -> Vec<u8> {
    unsafe {
        if let Some(cmdlist) = &(*state).cmdlist {
            return cmdlist.first_name().unwrap_or_default().as_bytes().to_vec();
        }
        // Up to the first space or comma.
        let cmd = &(*state).cmd;
        let n = cmd.iter().position(|b| b" ,".contains(b)).unwrap_or(cmd.len());
        cmd[..n].to_vec()
    }
}

/// Get the values for a flag as a slice.
pub fn args_flag_values(args: &Args, flag: u8) -> &[ArgsValue] {
    args_find_ref(args, flag).map_or(&[], |entry| &entry.values)
}

/// Convert a string to a number which may be a percentage. A
/// percentage may go up to 1000 (3.8) and is of `curval`. The error is
/// strtonum's ("invalid", "too small", "too large") or "empty".
pub fn string_percentage(value: &[u8], minval: i64, maxval: i64, curval: i64) -> Result<i64, String> {
    let number = |text: &[u8], min, max| {
        let text = std::str::from_utf8(text).unwrap_or("\u{fffd}");
        tmux_compat::strtonum_(text, min, max).map_err(|e| e.to_string_lossy().into_owned())
    };
    match value {
        [] => Err("empty".into()),
        [number_part @ .., b'%'] => {
            let pct = number(number_part, 0, 1000)?;
            let ll = (curval * pct) / 100;
            if ll < minval {
                return Err("too small".into());
            }
            if ll > maxval {
                return Err("too large".into());
            }
            Ok(ll)
        }
        _ => number(value, minval, maxval),
    }
}

/// A command argument kept to be parsed later (`args_make_commands_prepare`),
/// owned: dropping it frees the state. Commands that wait hold one in
/// their continuation and parse it when they go on.
pub struct CommandsState(NonNull<ArgsCommandState<'static>>);

impl CommandsState {
    /// Takes over `state`.
    ///
    /// # Safety
    /// `state` must come from `args_make_commands_prepare` and not be
    /// freed by anything else.
    pub unsafe fn from_raw(state: *mut ArgsCommandState<'static>) -> Self {
        Self(NonNull::new(state).expect("args_make_commands_prepare returned null"))
    }

    /// Parses the command with `%1`, `%2` and so on replaced by `argv`
    /// (a command block is copied with them instead), for no item.
    /// Returns a new reference to the list, or the parse error.
    pub fn make(&self, argv: &[Vec<u8>]) -> Result<CmdList, String> {
        // SAFETY: a null item is always valid.
        unsafe { self.make_for(null_mut(), argv) }
    }

    /// As [`CommandsState::make`], for `item` when the state was
    /// prepared to wait (its formats in %if, source-file -v's prints).
    ///
    /// # Safety
    /// `item` must be null or a valid queue item.
    pub unsafe fn make_for(&self, item: *mut CmdqItem, argv: &[Vec<u8>]) -> Result<CmdList, String> {
        // SAFETY: the state is owned and valid until drop, the caller
        // passes a valid item or null.
        unsafe {
            let strings: Vec<CString> = argv
                .iter()
                .map(|a| CString::new(a.as_slice()).unwrap_or_default())
                .collect();
            match args_make_commands(self.0.as_ptr(), item, &strings) {
                Ok(list) => Ok(list),
                Err(error) => Err(String::from_utf8_lossy(error.as_bytes()).into_owned()),
            }
        }
    }

    /// The name of the first command, for a prompt (`args_make_commands_get_command`).
    pub fn command_name(&self) -> Vec<u8> {
        // SAFETY: the state is owned and valid.
        unsafe { args_make_commands_get_command(self.0.as_ptr()) }
    }
}

impl Drop for CommandsState {
    fn drop(&mut self) {
        // SAFETY: the state is owned, nothing else frees it.
        unsafe { args_make_commands_free(self.0.as_ptr()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_to_string() {
        assert_eq!(args_type_to_string(&ArgsValue::None), "NONE");
        let s = ArgsValue::new_string(c"x".to_owned());
        assert_eq!(args_type_to_string(&s), "STRING");
    }

    #[test]
    fn create_is_empty() {
        let args = Args::new();
        assert_eq!(args_count(&args), 0);
        assert!(!args_has(&args, 'v'));
    }

    /// A value copied with arguments gets each argument's bytes in place
    /// of its %N, also when they are not UTF-8.
    #[test]
    fn copy_expanded_puts_in_the_argument_bytes() {
        let from = ArgsValue::new_string(c"echo %1 %2".to_owned());
        let argv = [c"one".to_owned(), c"\xfftwo".to_owned()];
        let copy = args_copy_value_expanded(&from, &argv);
        let ArgsValue::String { string } = &copy else { panic!("not a string") };
        assert_eq!(string.as_bytes(), b"echo one \xfftwo");
    }

    /// Flags print in byte order, single flags first, as C tmux does,
    /// whatever order they were set in.
    #[test]
    fn print_orders_flags_like_c() {
        let mut args = Args::new();
        args_set(&mut args, b'p', Some(ArgsValue::new_string(c"x".to_owned())), 0);
        args_set(&mut args, b'P', None, 0);
        args_set(&mut args, b'I', Some(ArgsValue::new_string(c"1".to_owned())), 0);
        args_set(&mut args, b'N', None, 0);
        assert_eq!(args_print(&args), "-NP -I 1 -p x");
    }

    #[test]
    fn set_and_has_flag() {
        let mut args = Args::new();
        args_set(&mut args, b'v', None, 0);
        assert!(args_has(&args, 'v'));
        assert!(!args_has(&args, 'x'));
    }

    #[test]
    fn set_flag_increments_count() {
        let mut args = Args::new();
        args_set(&mut args, b'v', None, 0);
        args_set(&mut args, b'v', None, 0);
        args_set(&mut args, b'v', None, 0);
        assert_eq!(CmdArgs::new(&args).times('v'), 3);
    }

    #[test]
    fn set_and_get_flag_value() {
        let mut args = Args::new();
        let value = ArgsValue::new_string(c"hello".to_owned());
        args_set(&mut args, b't', Some(value), 0);

        assert_eq!(args_get(&args, b't'), Some(c"hello"));
    }

    #[test]
    fn get_missing_flag_returns_null() {
        let args = Args::new();
        assert!(args_get(&args, b'z').is_none());
    }

    #[test]
    fn positional_args() {
        let mut args = Args::new();
        args.values.push(ArgsValue::new_string(c"target".to_owned()));

        assert_eq!(args_count(&args), 1);
        assert!(args_value(&args, 0).is_some());
        assert_eq!(args_string(&args, 0), Some(c"target"));
        assert!(args_value(&args, 1).is_none());
        assert!(args_string(&args, 1).is_none());
    }

    #[test]
    fn entry_list_sorted() {
        let mut args = Args::new();
        args_set(&mut args, b'z', None, 0);
        args_set(&mut args, b'a', None, 0);
        args_set(&mut args, b'm', None, 0);

        let entries = args_entry_list(&args);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].flag, b'a');
        assert_eq!(entries[1].flag, b'm');
        assert_eq!(entries[2].flag, b'z');
    }

    #[test]
    fn percentage_plain_number() {
        let result = string_percentage(b"42", 0, 100, 200);
        assert_eq!(result, Ok(42));
    }

    #[test]
    fn percentage_with_percent() {
        let result = string_percentage(b"50%", 0, 200, 200);
        assert_eq!(result, Ok(100));
    }

    #[test]
    fn percentage_too_small() {
        let result = string_percentage(b"5", 10, 100, 200);
        assert!(result.is_err());
    }

    #[test]
    fn percentage_too_large() {
        let result = string_percentage(b"200", 0, 100, 200);
        assert!(result.is_err());
    }

    #[test]
    fn percentage_empty_string() {
        let result = string_percentage(b"", 0, 100, 200);
        assert!(result.is_err());
    }

    #[test]
    fn escape_empty_string() {
        let escaped = args_escape(b"");
        assert_eq!(escaped, "''");
    }

    #[test]
    fn escape_simple_word() {
        let escaped = args_escape(b"hello");
        assert_eq!(escaped, "hello");
    }

    #[test]
    fn escape_word_with_space() {
        let escaped = args_escape(b"hello world");
        assert!(escaped.starts_with('\'') || escaped.starts_with('"'), "expected quoted: {escaped}");
    }

    #[test]
    fn escape_single_special_char() {
        let escaped = args_escape(b"#");
        assert_eq!(escaped, "\\#");
    }

    #[test]
    fn escape_tilde() {
        let escaped = args_escape(b"~");
        assert_eq!(escaped, "\\~");
    }

    /// Helper to create an `args_value` Vec from `&CStr` slices.
    unsafe fn make_values(strs: &[&CStr]) -> Vec<ArgsValue> {
        strs.iter()
            .map(|s| ArgsValue::new_string((*s).to_owned()))
            .collect()
    }

    #[test]
    fn parse_no_flags() {
        unsafe {
            let parse = ArgsParse::new("", 0, 1, None);
            let values = make_values(&[c"cmd", c"arg1"]);

            let args = args_parse(&raw const parse, &values).unwrap();
            assert_eq!(args_count(&args), 1);
            assert_eq!(args_string(&args, 0), Some(c"arg1"));
        }
    }

    /// An optional value (`D::`) is left out when the next argument is
    /// a flag or `--`, as in 3.8 (upstream dd2fef66), so `-U -L 4` and
    /// `-R -- -1` work. A negative number is a value.
    #[test]
    fn parse_optional_values() {
        unsafe {
            let parse = ArgsParse::new("D::L::R::U::", 0, 1, None);
            let get = |args: &Args, flag| args_get(args, flag).map(|v| v.to_str().unwrap().to_string());

            let values = make_values(&[c"cmd", c"-U", c"-L", c"4"]);
            let args = args_parse(&raw const parse, &values).unwrap();
            assert!(args_has(&args, 'U') && args_has(&args, 'L'));
            assert_eq!(get(&args, b'U'), None);
            assert_eq!(get(&args, b'L').as_deref(), Some("4"));
            assert_eq!(args_count(&args), 0);

            let values = make_values(&[c"cmd", c"-R", c"--", c"-1"]);
            let args = args_parse(&raw const parse, &values).unwrap();
            assert_eq!(get(&args, b'R'), None);
            assert_eq!(args_count(&args), 1);
            assert_eq!(args_string(&args, 0), Some(c"-1"));

            let values = make_values(&[c"cmd", c"-D", c"-3"]);
            let args = args_parse(&raw const parse, &values).unwrap();
            assert_eq!(get(&args, b'D').as_deref(), Some("-3"));

            let values = make_values(&[c"cmd", c"-D"]);
            let args = args_parse(&raw const parse, &values).unwrap();
            assert!(args_has(&args, 'D'));
            assert_eq!(get(&args, b'D'), None);
        }
    }

    #[test]
    fn parse_simple_flags() {
        unsafe {
            let parse = ArgsParse::new("ab", 0, 0, None);
            let values = make_values(&[c"cmd", c"-ab"]);

            let args = args_parse(&raw const parse, &values).unwrap();
            assert!(args_has(&args, 'a'));
            assert!(args_has(&args, 'b'));
            assert!(!args_has(&args, 'c'));
        }
    }

    #[test]
    fn parse_flag_with_argument() {
        unsafe {
            let parse = ArgsParse::new("t:", 0, 0, None);
            let values = make_values(&[c"cmd", c"-t", c"mysession"]);

            let args = args_parse(&raw const parse, &values).unwrap();
            assert!(args_has(&args, 't'));
            assert_eq!(args_get(&args, b't'), Some(c"mysession"));

            // The rest of the word after a flag that takes one is its
            // argument, after flags that do not.
            let parse = ArgsParse::new("dt:", 0, 1, None);
            let values = make_values(&[c"cmd", c"-dt5", c"x"]);
            let args = args_parse(&raw const parse, &values).unwrap();
            assert!(args_has(&args, 'd'));
            assert_eq!(args_get(&args, b't'), Some(c"5"));
            assert_eq!(args_string(&args, 0), Some(c"x"));

            // A lone "-" is a value, "-?" and "-%" are errors.
            let values = make_values(&[c"cmd", c"-"]);
            let args = args_parse(&raw const parse, &values).unwrap();
            assert_eq!(args_string(&args, 0), Some(c"-"));
            let values = make_values(&[c"cmd", c"-d?"]);
            assert_eq!(args_parse(&raw const parse, &values).err(), Some(None));
            let values = make_values(&[c"cmd", c"-%"]);
            assert_eq!(
                args_parse(&raw const parse, &values).err(),
                Some(Some("invalid flag -%".to_string()))
            );
        }
    }

    #[test]
    fn parse_unknown_flag_is_error() {
        unsafe {
            let parse = ArgsParse::new("ab", 0, 0, None);
            let values = make_values(&[c"cmd", c"-z"]);

            let result = args_parse(&raw const parse, &values);
            assert!(matches!(result, Err(Some(_))));
        }
    }

    #[test]
    fn parse_too_few_args() {
        unsafe {
            let parse = ArgsParse::new("", 2, 3, None);
            let values = make_values(&[c"cmd", c"one"]);

            let result = args_parse(&raw const parse, &values);
            assert!(matches!(result, Err(Some(_))));
        }
    }

    #[test]
    fn parse_double_dash_stops_flags() {
        unsafe {
            let parse = ArgsParse::new("v", 0, 1, None);
            let values = make_values(&[c"cmd", c"--", c"-v"]);

            let args = args_parse(&raw const parse, &values).unwrap();
            assert!(!args_has(&args, 'v'));
            assert_eq!(args_count(&args), 1);
        }
    }

    #[test]
    fn parse_empty_returns_empty() {
        unsafe {
            let parse = ArgsParse::new("v", -1, -1, None);

            let args = args_parse(&raw const parse, &[]).unwrap();
            assert_eq!(args_count(&args), 0);
            assert!(!args_has(&args, 'v'));
        }
    }
}

