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
//! set-option, set-window-option and set-hook, converted to run in a
//! [`CmdCtx`]. They change option trees through
//! [`ctx.options()`](super::options_access), at once and in C's order of
//! checks, and leave what a change sets off (pushing it, hooks, events,
//! monitors) as effects.

#![forbid(unsafe_code)]

use crate::ByteText;
use crate::cmd_::context::{CmdArgs, CmdCtx, CmdEffect, CmdFlow, CmdResult};
use crate::cmd_::options_access::{OptionTree, scope_from_name};
use crate::monitor::{MonitorFlags, monitor_parse};
use crate::options_::options_match;
use crate::options_::store::{MatchError, OPTIONS_TABLE_WINDOW};
use crate::{
    args_parse, args_parse_type, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type,
    cmd_flag,
};

pub static CMD_SET_OPTION_ENTRY: cmd_entry = cmd_entry {
    name: "set-option",
    alias: Some("set"),

    args: args_parse::new("aFgopqst:uUw", 1, 2, Some(cmd_set_option_args_parse)),
    usage: "[-aFgopqsuUw] [-t target-pane] option [value]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_PANE,
        cmd_find_flags::CMD_FIND_CANFAIL,
    ),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: cmd_set_option_exec,
    source: cmd_entry_flag::zeroed(),
};

pub static CMD_SET_WINDOW_OPTION_ENTRY: cmd_entry = cmd_entry {
    name: "set-window-option",
    alias: Some("setw"),

    args: args_parse::new("aFgoqt:u", 1, 2, Some(cmd_set_option_args_parse)),
    usage: "[-aFgoqu] [-t target-window] option [value]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_WINDOW,
        cmd_find_flags::CMD_FIND_CANFAIL,
    ),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: cmd_set_window_option_exec,
    source: cmd_entry_flag::zeroed(),
};

pub static CMD_SET_HOOK_ENTRY: cmd_entry = cmd_entry {
    name: "set-hook",
    alias: None,

    args: args_parse::new("agpERTt:uB:w", 0, 2, Some(cmd_set_option_args_parse)),
    usage: "[-agpERTuw] [-B name:what:format] [-t target-pane] [hook] [command]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_PANE,
        cmd_find_flags::CMD_FIND_CANFAIL,
    ),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: cmd_set_hook_exec,
    source: cmd_entry_flag::zeroed(),
};

/// The value of set-option and the command of set-hook may be a command
/// block. With set-hook -B the only argument is the command.
fn cmd_set_option_args_parse(args: CmdArgs<'_>, idx: u32) -> args_parse_type {
    if args.has('B') {
        return args_parse_type::ARGS_PARSE_COMMANDS_OR_STRING;
    }
    match idx {
        1 => args_parse_type::ARGS_PARSE_COMMANDS_OR_STRING,
        _ => args_parse_type::ARGS_PARSE_STRING,
    }
}

/// Errors of the set commands, with C's messages.
#[derive(Debug, thiserror::Error)]
pub enum SetOptionError {
    #[error("missing argument")]
    MissingArgument,
    #[error("too many arguments")]
    TooManyArguments,
    #[error("invalid subscription: {0}")]
    InvalidSubscription(String),
    #[error("monitor hook name must start with @")]
    MonitorName,
    #[error("event name must start with @")]
    EventName,
    #[error("ambiguous option: {0}")]
    Ambiguous(ByteText),
    #[error("invalid option: {0}")]
    Invalid(ByteText),
    #[error("not an array: {0}")]
    NotAnArray(String),
    #[error("already set: {0}")]
    AlreadySet(String),
    #[error("empty value")]
    EmptyValue,
    /// No tree for the flags and target, an unknown option, or a value
    /// the store refused, with its message.
    #[error("{0}")]
    Other(String),
}

/// Which of the three commands runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Set {
    Option,
    WindowOption,
    Hook,
}

fn cmd_set_option_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    set(ctx, Set::Option)
}

fn cmd_set_window_option_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    set(ctx, Set::WindowOption)
}

fn cmd_set_hook_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    if args.has('E') {
        return fire_event(ctx);
    }
    if args.has('B') {
        return set_monitor(ctx);
    }
    set(ctx, Set::Hook)
}

/// set-hook -E: fires a user event, whose name starts with `@`, with the
/// command's target as payload.
fn fire_event(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let Some(argument) = args.string(0) else {
        return Err(SetOptionError::MissingArgument.into());
    };
    if args.count() != 1 {
        return Err(SetOptionError::TooManyArguments.into());
    }
    let name = String::from_utf8_lossy(&ctx.expand_target(argument)).into_owned();
    if !name.starts_with('@') {
        return Err(SetOptionError::EventName.into());
    }
    ctx.fire_event(&name);
    Ok(CmdFlow::Done)
}

/// set-hook -B: adds a monitor to hook `@name`, or removes it with -u.
/// An argument sets the hook's command, as set-option would.
fn set_monitor(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    if args.count() > 1 {
        return Err(SetOptionError::TooManyArguments.into());
    }
    let value = String::from_utf8_lossy(args.get('B').unwrap_or_default()).into_owned();
    let parsed = monitor_parse(&value);
    let name = match (&parsed, args.has('u')) {
        (Some((name, _, _)), _) => name.clone(),
        // With -u a value that does not parse is a name.
        (None, true) => value.clone(),
        (None, false) => return Err(SetOptionError::InvalidSubscription(value).into()),
    };
    if !name.starts_with('@') {
        return Err(SetOptionError::MonitorName.into());
    }
    let tree = scope_from_name(ctx, false, &name).map_err(SetOptionError::Other)?.1;

    if args.has('u') {
        ctx.change_hook_monitor(CmdEffect::RemoveHookMonitor { tree, name });
        return Ok(CmdFlow::Done);
    }
    let Some((_, target, format)) = parsed else {
        unreachable!("checked above");
    };

    if let Some(value) = args.string(0) {
        let value = if args.has('F') { ctx.expand_target(value) } else { value.to_vec() };
        let set = ctx.options().get_only(tree, &name).is_some();
        if !args.has('o') || !set {
            ctx.options().set_user(tree, &name, &value, args.has('a') && set);
            ctx.push_option_changes(&name);
        }
    }

    let session = match tree {
        OptionTree::Server | OptionTree::GlobalSession | OptionTree::GlobalWindow => None,
        _ => ctx.target_session().map(|s| s.id),
    };
    ctx.change_hook_monitor(CmdEffect::AddHookMonitor {
        tree,
        name,
        target,
        format,
        flags: MonitorFlags {
            initial: false,
            only_true: args.has('T'),
        },
        session,
    });
    Ok(CmdFlow::Done)
}

/// set-option, set-window-option and set-hook without -E and -B: sets,
/// appends to or unsets an option, or with set-hook -R runs a hook now.
fn set(ctx: &mut CmdCtx<'_>, which: Set) -> CmdResult {
    let args = ctx.args();
    let Some(argument) = args.string(0) else {
        return Err(SetOptionError::MissingArgument.into());
    };
    // Looked up as text; an error shows the bytes as given.
    let raw = ctx.expand_target(argument);
    let argument = String::from_utf8_lossy(&raw).into_owned();

    // If set-hook -R, fire the hook straight away.
    if which == Set::Hook && args.has('R') {
        ctx.run_hook(&argument);
        return Ok(CmdFlow::Done);
    }

    match change(ctx, which, &argument, &raw) {
        Ok(()) | Err(None) => Ok(CmdFlow::Done),
        Err(Some(error)) => Err(error.into()),
    }
}

/// The value argument, expanded with -F.
fn value(ctx: &mut CmdCtx<'_>, args: CmdArgs<'_>) -> Option<Vec<u8>> {
    let value = args.string(1)?;
    Some(if args.has('F') { ctx.expand_target(value) } else { value.to_vec() })
}

/// Changes option `argument` (`name` or `name[key]`). The error is None
/// to stop quietly (-q, or -u on an option that is not set). Options are
/// pushed only after a change.
fn change(ctx: &mut CmdCtx<'_>, which: Set, argument: &str, raw: &[u8]) -> Result<(), Option<SetOptionError>> {
    let args = ctx.args();
    let append = args.has('a');
    let quietly = |error: SetOptionError| if args.has('q') { None } else { Some(error) };

    // Parse option name and array key.
    let (name, key) = options_match(argument).map_err(|e| {
        quietly(match e {
            MatchError::Ambiguous => SetOptionError::Ambiguous(raw.into()),
            MatchError::Invalid => SetOptionError::Invalid(raw.into()),
        })
    })?;
    let value = value(ctx, args);

    // Get the scope and table for the option.
    let (scope, tree) = scope_from_name(ctx, which == Set::WindowOption, &name)
        .map_err(|cause| quietly(SetOptionError::Other(cause)))?;
    let o = ctx.options().get_only(tree, &name);
    let parent = ctx.options().get(tree, &name);
    let parent_array = parent.as_ref().is_some_and(|p| p.array);

    // Check that array options and keys match up.
    if key.is_some() && (name.starts_with('@') || !parent_array) {
        return Err(Some(SetOptionError::NotAnArray(argument.to_string())));
    }

    // With -o, check this option is not already set.
    if !args.has('u') && args.has('o') {
        let already = match (&o, &key) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(o), Some(key)) => o.has_item(key),
        };
        if already {
            return Err(quietly(SetOptionError::AlreadySet(argument.to_string())));
        }
    }

    let failed = |cause: String| Some(SetOptionError::Other(cause));
    // Change the option.
    if args.has('U') && scope == OPTIONS_TABLE_WINDOW {
        let panes = ctx.target_window().map(|w| ctx.window_panes(w)).unwrap_or_default();
        for pane in panes {
            let tree = OptionTree::Pane(pane);
            if ctx.options().get_only(tree, &name).is_some() {
                ctx.options().remove_or_default(tree, &name, key.as_ref()).map_err(failed)?;
            }
        }
    }
    if args.has('u') || args.has('U') {
        if o.is_none() {
            return Err(None);
        }
        ctx.options().remove_or_default(tree, &name, key.as_ref()).map_err(failed)?;
    } else if name.starts_with('@') {
        let Some(value) = value else {
            return Err(Some(SetOptionError::EmptyValue));
        };
        ctx.options().set_user(tree, &name, &value, append);
        if which == Set::Hook {
            ctx.add_hook_event(&name);
        }
    } else if key.is_none() && !parent_array {
        ctx.options()
            .set_from_string(tree, &name, value.as_deref(), append)
            .map_err(failed)?;
    } else {
        let Some(value) = value else {
            return Err(Some(SetOptionError::EmptyValue));
        };
        match &key {
            None => ctx.options().array_assign(tree, &name, &value, !append).map_err(failed)?,
            Some(key) => ctx.options().array_set(tree, &name, key, &value, append).map_err(failed)?,
        }
    }

    ctx.push_option_changes(&name);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd_::options_access::{OptionView, TestOptions};
    use crate::cmd_::context::SessionInfo;
    use crate::options_::store::ArrayKey;
    use crate::{PaneId, SessionId, WindowId};
    use std::rc::Rc;

    const S: OptionTree = OptionTree::Session(SessionId(1));
    const G: OptionTree = OptionTree::GlobalSession;

    fn view(name: &str, value: &str) -> OptionView {
        OptionView {
            name: name.into(),
            user: name.starts_with('@'),
            string: true,
            value: value.as_bytes().to_vec(),
            ..OptionView::default()
        }
    }

    fn array(name: &str, items: &[(u32, &str)]) -> OptionView {
        OptionView {
            name: name.into(),
            array: true,
            items: items
                .iter()
                .map(|(k, v)| (ArrayKey::Number(*k), v.as_bytes().to_vec()))
                .collect(),
            ..OptionView::default()
        }
    }

    /// Runs `exec` with a target session and window, and hands the
    /// result, the trees and the effects to `check`.
    fn run(
        exec: fn(&mut CmdCtx<'_>) -> CmdResult,
        flags: &[(char, Option<&str>)],
        values: &[&str],
        options: TestOptions,
        check: impl FnOnce(Result<(), String>, &mut CmdCtx<'_>, Vec<CmdEffect>),
    ) {
        let a = args(flags, values);
        let mut p = parts();
        p.target_session = Some(SessionInfo {
            id: SessionId(1),
            environ: Rc::default(),
        });
        p.target_window = Some(WindowId(2));
        let host = TestHost {
            plain: true,
            options,
            ..TestHost::default()
        };
        let mut c = ctx_with(&a, p, host);
        let result = exec(&mut c).map(drop).map_err(|e| e.to_string());
        let effects = c.take_effects();
        check(result, &mut c, effects);
    }

    fn pushed(effects: &[CmdEffect]) -> Vec<&str> {
        effects
            .iter()
            .filter_map(|e| match e {
                CmdEffect::PushOptionChanges(name) => Some(name.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn sets_user_options_in_the_tree_of_the_flags() {
        run(cmd_set_option_exec, &[], &["@u", "v"], TestOptions::default(), |r, c, e| {
            assert_eq!(r, Ok(()));
            assert_eq!(c.options().get_only(S, "@u").unwrap().value, b"v");
            assert_eq!(pushed(&e), ["@u"]);
        });
        let options = TestOptions::default().with(G, view("@u", "a"));
        run(cmd_set_option_exec, &[('g', None), ('a', None)], &["@u", "b"], options, |r, c, _| {
            assert_eq!(r, Ok(()));
            assert_eq!(c.options().get_only(G, "@u").unwrap().value, b"ab");
        });
        run(cmd_set_option_exec, &[('g', None)], &["@u"], TestOptions::default(), |r, _, e| {
            assert_eq!(r.unwrap_err(), "empty value");
            assert!(pushed(&e).is_empty());
        });
    }

    #[test]
    fn checks_before_it_changes() {
        let options = || TestOptions::default().with(G, view("@u", "a"));
        run(cmd_set_option_exec, &[('g', None), ('o', None)], &["@u", "b"], options(), |r, c, e| {
            assert_eq!(r.unwrap_err(), "already set: @u");
            assert_eq!(c.options().get_only(G, "@u").unwrap().value, b"a");
            assert!(e.is_empty());
        });
        // -q stops quietly and the command succeeds.
        let flags = [('g', None), ('o', None), ('q', None)];
        run(cmd_set_option_exec, &flags, &["@u", "b"], options(), |r, _, e| {
            assert_eq!(r, Ok(()));
            assert!(e.is_empty());
        });
        run(cmd_set_option_exec, &[], &["@u[1]", "b"], options(), |r, _, _| {
            assert_eq!(r.unwrap_err(), "not an array: @u[1]");
        });
        run(cmd_set_option_exec, &[('g', None)], &["status-left[1]", "x"], options(), |r, _, _| {
            assert_eq!(r.unwrap_err(), "not an array: status-left[1]");
        });
        run(cmd_set_option_exec, &[], &["no-such-option", "x"], options(), |r, _, _| {
            assert_eq!(r.unwrap_err(), "invalid option: no-such-option");
        });
        // Unsetting what is not set does nothing, quietly.
        run(cmd_set_option_exec, &[('u', None)], &["@none"], options(), |r, _, e| {
            assert_eq!(r, Ok(()));
            assert!(e.is_empty());
        });
    }

    #[test]
    fn scopes_need_a_target() {
        let a = args(&[('t', Some("nope"))], &["status-left", "x"]);
        let mut c = ctx_with(&a, parts(), TestHost { plain: true, ..TestHost::default() });
        let error = cmd_set_option_exec(&mut c).err().unwrap().to_string();
        assert_eq!(error, "no such session: nope");
        let a = args(&[], &["mode-keys", "vi"]);
        let mut c = ctx_with(&a, parts(), TestHost { plain: true, ..TestHost::default() });
        let error = cmd_set_window_option_exec(&mut c).err().unwrap().to_string();
        assert_eq!(error, "no current window");
    }

    #[test]
    fn table_and_array_options() {
        run(cmd_set_option_exec, &[], &["status-left", "x"], TestOptions::default(), |r, c, e| {
            assert_eq!(r, Ok(()));
            assert_eq!(c.options().get_only(S, "status-left").unwrap().value, b"x");
            assert_eq!(pushed(&e), ["status-left"]);
        });
        let options = || TestOptions::default().with(G, array("update-environment", &[(0, "A"), (1, "B")]));
        run(cmd_set_option_exec, &[('g', None)], &["update-environment", "C"], options(), |r, c, _| {
            assert_eq!(r, Ok(()));
            assert_eq!(c.options().get_only(G, "update-environment").unwrap().value_for(None), b"C");
        });
        let flags = [('g', None), ('a', None)];
        run(cmd_set_option_exec, &flags, &["update-environment", "C"], options(), |r, c, _| {
            assert_eq!(r, Ok(()));
            assert_eq!(c.options().get_only(G, "update-environment").unwrap().value_for(None), b"A B C");
        });
        run(cmd_set_option_exec, &[('g', None)], &["update-environment[1]", "X"], options(), |r, c, _| {
            assert_eq!(r, Ok(()));
            assert_eq!(c.options().get_only(G, "update-environment").unwrap().value_for(None), b"A X");
        });
        // The store's error comes back as it is.
        let failing = TestOptions {
            fail: Some("bad value".into()),
            ..TestOptions::default()
        };
        run(cmd_set_window_option_exec, &[('g', None)], &["mode-keys", "x"], failing, |r, _, e| {
            assert_eq!(r.unwrap_err(), "bad value");
            assert!(e.is_empty());
        });
    }

    #[test]
    fn unset_in_panes_with_capital_u() {
        let p1 = OptionTree::Pane(PaneId(1));
        let mut options = TestOptions::default()
            .with(p1, view("window-style", "bg=red"))
            .with(OptionTree::Window(WindowId(2)), view("window-style", "bg=blue"));
        options.pane_windows = vec![(PaneId(1), WindowId(2)), (PaneId(3), WindowId(2))];
        run(cmd_set_option_exec, &[('U', None), ('w', None)], &["window-style"], options, |r, c, e| {
            assert_eq!(r, Ok(()));
            assert!(c.options().get_only(p1, "window-style").is_none());
            assert!(c.options().get_only(OptionTree::Window(WindowId(2)), "window-style").is_none());
            assert_eq!(pushed(&e), ["window-style"]);
        });
    }

    #[test]
    fn hooks() {
        run(cmd_set_hook_exec, &[('g', None)], &["@h", "display x"], TestOptions::default(), |r, _, e| {
            assert_eq!(r, Ok(()));
            assert!(matches!(&e[0], CmdEffect::AddHookEvent(name) if name == "@h"));
            assert_eq!(pushed(&e), ["@h"]);
        });
        run(cmd_set_hook_exec, &[('R', None)], &["@h"], TestOptions::default(), |r, _, e| {
            assert_eq!(r, Ok(()));
            assert!(matches!(&e[..], [CmdEffect::RunHook(name)] if name == "@h"));
        });
        run(cmd_set_hook_exec, &[('E', None)], &["@ev"], TestOptions::default(), |r, _, e| {
            assert_eq!(r, Ok(()));
            assert!(matches!(&e[..], [CmdEffect::FireEvent(name)] if name == "@ev"));
        });
        run(cmd_set_hook_exec, &[('E', None)], &["ev"], TestOptions::default(), |r, _, _| {
            assert_eq!(r.unwrap_err(), "event name must start with @");
        });
        run(cmd_set_hook_exec, &[('E', None)], &[], TestOptions::default(), |r, _, _| {
            assert_eq!(r.unwrap_err(), "missing argument");
        });
    }

    #[test]
    fn hook_monitors() {
        let flags = [('g', None), ('B', Some("@m::#{session_name}"))];
        run(cmd_set_hook_exec, &flags, &["display m"], TestOptions::default(), |r, c, e| {
            assert_eq!(r, Ok(()));
            assert_eq!(c.options().get_only(G, "@m").unwrap().value, b"display m");
            assert!(matches!(&e[0], CmdEffect::PushOptionChanges(name) if name == "@m"));
            assert!(matches!(
                &e[1],
                CmdEffect::AddHookMonitor { tree: G, name, format, session: None, .. }
                    if name == "@m" && format == "#{session_name}"
            ));
        });
        run(cmd_set_hook_exec, &[('B', Some("@m::x"))], &[], TestOptions::default(), |r, _, e| {
            assert_eq!(r, Ok(()));
            assert!(matches!(
                &e[..],
                [CmdEffect::AddHookMonitor { tree: S, session: Some(SessionId(1)), .. }]
            ));
        });
        let flags = [('g', None), ('u', None), ('B', Some("@m"))];
        run(cmd_set_hook_exec, &flags, &[], TestOptions::default(), |r, _, e| {
            assert_eq!(r, Ok(()));
            assert!(matches!(&e[..], [CmdEffect::RemoveHookMonitor { tree: G, .. }]));
        });
        run(cmd_set_hook_exec, &[('B', Some("bad"))], &[], TestOptions::default(), |r, _, _| {
            assert_eq!(r.unwrap_err(), "invalid subscription: bad");
        });
        run(cmd_set_hook_exec, &[('B', Some("m::x"))], &[], TestOptions::default(), |r, _, _| {
            assert_eq!(r.unwrap_err(), "monitor hook name must start with @");
        });
        run(cmd_set_hook_exec, &[('B', Some("@m::x"))], &["a", "b"], TestOptions::default(), |r, _, _| {
            assert_eq!(r.unwrap_err(), "too many arguments");
        });
    }
}
