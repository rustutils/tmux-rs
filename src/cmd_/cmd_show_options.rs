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
//! show-options, show-window-options and show-hooks, converted to run in
//! a [`CmdCtx`]. They read option trees through
//! [`ctx.options()`](super::options_access) and print each option
//! through a template.

#![forbid(unsafe_code)]

use crate::ByteText;
use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult, FormatScope, FormatValue};
use crate::cmd_::options_access::{OptionTree, OptionView, scope_from_flags, scope_from_name};
use crate::options_::store::{ArrayKey, MatchError};
use crate::options_::options_match;
use crate::options_table::OPTIONS_TABLE;
use crate::{args_parse, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag};

pub static CMD_SHOW_OPTIONS_ENTRY: cmd_entry = cmd_entry {
    name: "show-options",
    alias: Some("show"),

    args: args_parse::new("AgF:Hpqst:vw", 0, 1, None),
    usage: "[-AgHpqsvw] [-F format] [-t target-pane] [option]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_PANE,
        cmd_find_flags::CMD_FIND_CANFAIL,
    ),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: cmd_show_options_exec,
    source: cmd_entry_flag::zeroed(),
};

pub static CMD_SHOW_WINDOW_OPTIONS_ENTRY: cmd_entry = cmd_entry {
    name: "show-window-options",
    alias: Some("showw"),

    args: args_parse::new("F:gvt:", 0, 1, None),
    usage: "[-gv] [-F format] [-t target-window] [option]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_WINDOW,
        cmd_find_flags::CMD_FIND_CANFAIL,
    ),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: cmd_show_window_options_exec,

    source: cmd_entry_flag::zeroed(),
};

pub static CMD_SHOW_HOOKS_ENTRY: cmd_entry = cmd_entry {
    name: "show-hooks",
    alias: None,

    args: args_parse::new("BF:gpt:w", 0, 1, None),
    usage: "[-Bgpw] [-F format] [-t target-pane] [hook]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_PANE,
        cmd_find_flags::CMD_FIND_CANFAIL,
    ),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: cmd_show_hooks_exec,

    source: cmd_entry_flag::zeroed(),
};

/// How show-options prints an option without -F: the value only with
/// -v, otherwise the name, `[key]`, `*` if inherited and the value,
/// quoted for strings.
/// How show-hooks -B prints a monitor, as set-hook -B takes it.
const SHOW_HOOKS_MONITOR_TEMPLATE: &[u8] =
    b"#{option_name}:#{hook_monitor_target}:#{hook_monitor_format}";

const SHOW_OPTIONS_TEMPLATE: &[u8] = b"#{?option_value_only,#{option_value},#{option_name}#{?option_has_array_key,[#{option_array_key}],}#{?option_is_parent,*,}#{?option_has_value, #{?option_is_string,#{q/a:option_value},#{option_value}},}}";

/// Errors of the show commands, with C's messages.
#[derive(Debug, thiserror::Error)]
pub enum ShowOptionsError {
    /// No tree for the flags and target, or an unknown option.
    #[error("{0}")]
    Scope(String),
    #[error("ambiguous option: {0}")]
    Ambiguous(ByteText),
    #[error("invalid option: {0}")]
    Invalid(ByteText),
}

/// Which of the three commands runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Show {
    Options,
    WindowOptions,
    Hooks,
}

fn cmd_show_options_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    show(ctx, Show::Options)
}

fn cmd_show_window_options_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    show(ctx, Show::WindowOptions)
}

fn cmd_show_hooks_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    show(ctx, Show::Hooks)
}

/// Shows one option (an argument) or every option of a tree. With -q a
/// failure prints nothing and the command succeeds, as C.
fn show(ctx: &mut CmdCtx<'_>, which: Show) -> CmdResult {
    let args = ctx.args();
    let window = which == Show::WindowOptions;
    let monitors = which == Show::Hooks && args.has('B');
    let fail = |error: ShowOptionsError| -> CmdResult {
        if args.has('q') {
            Ok(CmdFlow::Done)
        } else {
            Err(error.into())
        }
    };

    let Some(argument) = args.string(0) else {
        let (scope, tree) = match scope_from_flags(ctx, window) {
            Ok(found) => found,
            Err(cause) => return fail(ShowOptionsError::Scope(cause)),
        };
        if monitors {
            for view in ctx.options().entries(tree) {
                print_monitor(ctx, &view);
            }
            return Ok(CmdFlow::Done);
        }
        show_all(ctx, which, scope, tree);
        return Ok(CmdFlow::Done);
    };
    // Looked up as text; an error shows the bytes as given.
    let raw = ctx.expand_target(argument);
    let argument = String::from_utf8_lossy(&raw).into_owned();

    let (name, key) = match options_match(&argument) {
        Ok(found) => found,
        Err(MatchError::Ambiguous) => return fail(ShowOptionsError::Ambiguous(raw.into())),
        Err(MatchError::Invalid) => return fail(ShowOptionsError::Invalid(raw.into())),
    };
    let tree = match scope_from_name(ctx, window, &name) {
        Ok((_, tree)) => tree,
        Err(cause) => return fail(ShowOptionsError::Scope(cause)),
    };
    let mut parent = false;
    let mut view = ctx.options().get_only(tree, &name);
    if args.has('A') && view.is_none() {
        view = ctx.options().get(tree, &name);
        parent = true;
    }
    match view {
        Some(view) if monitors => print_monitor(ctx, &view),
        Some(view) => {
            // An empty array has nothing inherited to show.
            if key.is_none() && view.array && view.items.is_empty() {
                parent = false;
            }
            print(ctx, which, &view, key.as_ref(), parent);
        }
        None if name.starts_with('@') => return fail(ShowOptionsError::Invalid(raw.into())),
        None => {}
    }
    Ok(CmdFlow::Done)
}

/// Prints one option, or each item of an array, with -F or the default
/// template. `parent` marks an inherited option.
fn print(ctx: &mut CmdCtx<'_>, which: Show, view: &OptionView, key: Option<&ArrayKey>, parent: bool) {
    let args = ctx.args();
    let template = args.get('F');
    let mut has_value = true;

    let value = match key {
        Some(key) => view.value_for(Some(key)),
        None if view.array => {
            if !view.items.is_empty() {
                for (key, _) in &view.items {
                    print(ctx, which, view, Some(key), parent);
                }
                return;
            }
            if template.is_none() && args.has('v') {
                return;
            }
            has_value = false;
            Vec::new()
        }
        None => view.value_for(None),
    };
    let flag = |b: bool| FormatValue::number(b as i32);
    let mut values = vec![
        ("option_name", FormatValue::Bytes(view.name.clone().into_bytes())),
        ("option_value", FormatValue::Bytes(value)),
        ("option_value_only", flag(args.has('v'))),
        ("option_is_parent", flag(parent)),
        ("option_is_array", flag(view.array)),
        ("option_is_string", flag(view.string)),
        ("option_is_hook", flag(view.hook)),
        ("option_is_user", flag(view.user)),
        ("option_has_value", flag(has_value)),
    ];
    if which == Show::Hooks {
        values.push(("hook_fire_count", FormatValue::number(view.fire_count)));
        if view.fire_time != 0 {
            values.push(("hook_fire_time", FormatValue::Time(view.fire_time)));
        }
    }
    match key {
        Some(key) => {
            values.push(("option_array_key", FormatValue::Bytes(key.to_string().into_bytes())));
            values.push(("option_has_array_key", flag(true)));
        }
        None => {
            values.push(("option_array_key", FormatValue::Bytes(Vec::new())));
            values.push(("option_has_array_key", flag(false)));
        }
    }
    let template = template.unwrap_or(SHOW_OPTIONS_TEMPLATE);
    if let Some(line) = ctx.host().expand(&FormatScope::Target, &values, None, template) {
        ctx.print(line);
    }
}

/// Prints the monitor of a hook option (show-hooks -B), with -F or the
/// monitor template. Nothing for an option without a monitor.
fn print_monitor(ctx: &mut CmdCtx<'_>, view: &OptionView) {
    let Some(monitor) = &view.monitor else {
        return;
    };
    let bytes = |s: &str| FormatValue::Bytes(s.as_bytes().to_vec());
    let mut values = vec![
        ("option_name", bytes(&view.name)),
        ("option_value", bytes(&monitor.text)),
        ("option_value_only", bytes("0")),
        ("option_is_parent", bytes("0")),
        ("option_is_array", bytes("0")),
        ("option_is_string", bytes("1")),
        ("option_is_hook", bytes("1")),
        ("option_is_user", bytes("1")),
        ("option_has_value", bytes("1")),
        ("option_array_key", bytes("")),
        ("option_has_array_key", bytes("0")),
        ("hook_monitor_target", bytes(&monitor.target)),
        ("hook_monitor_format", bytes(&monitor.format)),
        ("hook_fire_count", FormatValue::number(monitor.fire_count)),
    ];
    if monitor.fire_time != 0 {
        values.push(("hook_fire_time", FormatValue::Time(monitor.fire_time)));
    }
    let template = ctx.args().get('F').unwrap_or(SHOW_HOOKS_MONITOR_TEMPLATE);
    if let Some(line) = ctx.host().expand(&FormatScope::Target, &values, None, template) {
        ctx.print(line);
    }
}

/// Prints every option of a tree: user options first, then the table
/// options of the scope. Hooks only for show-hooks or with -H.
fn show_all(ctx: &mut CmdCtx<'_>, which: Show, scope: i32, tree: OptionTree) {
    let args = ctx.args();
    let hooks = which == Show::Hooks;

    // User options. Those set with set-hook are hooks: show-hooks lists
    // them and show-options only with -H.
    for view in ctx.options().entries(tree) {
        if !view.user {
            continue;
        }
        let shown = if hooks { view.user_hook() } else { !view.user_hook() || args.has('H') };
        if shown {
            print(ctx, which, &view, None, false);
        }
    }

    for oe in &OPTIONS_TABLE {
        if !oe.scope & scope != 0 {
            continue;
        }
        if (!hooks && !args.has('H') && oe.is_hook()) || (hooks && !oe.is_hook()) {
            continue;
        }
        let mut parent = false;
        let mut view = ctx.options().get_only(tree, oe.name);
        if view.is_none() {
            if !args.has('A') {
                continue;
            }
            view = ctx.options().get(tree, oe.name);
            parent = true;
        }
        if let Some(view) = view {
            print(ctx, which, &view, None, parent);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts, printed};
    use crate::cmd_::context::{CmdResult, SessionInfo};
    use crate::cmd_::options_access::{MonitorView, TestOptions};
    use crate::SessionId;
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

    /// Runs `exec` on a host that describes what it expands and returns
    /// the result and the printed lines.
    fn run(
        exec: fn(&mut CmdCtx<'_>) -> CmdResult,
        flags: &[(char, Option<&str>)],
        values: &[&str],
        options: TestOptions,
    ) -> (Result<(), String>, Vec<String>) {
        let a = args(flags, values);
        let mut p = parts();
        p.target_session = Some(SessionInfo {
            id: SessionId(1),
            environ: Rc::default(),
        });
        let host = TestHost {
            plain_entities: true,
            options,
            ..TestHost::default()
        };
        let mut c = ctx_with(&a, p, host);
        let result = exec(&mut c).map(drop).map_err(|e| e.to_string());
        (result, printed(&c.take_effects()))
    }

    /// Only the values the test host added after the template.
    fn values(line: &str) -> &str {
        line.split_once(" target ").map_or(line, |(_, v)| v)
    }

    #[test]
    fn one_option() {
        let options = || TestOptions::default().with(S, view("@u", "x"));
        let (r, out) = run(cmd_show_options_exec, &[], &["@u"], options());
        assert_eq!(r, Ok(()));
        assert_eq!(out.len(), 1);
        let v = values(&out[0]);
        assert!(v.contains("option_name=@u") && v.contains("option_value=x"), "{v}");
        assert!(v.contains("option_is_user=1") && v.contains("option_is_parent=0"), "{v}");
        assert!(out[0].starts_with("#{?option_value_only"));
        // -F replaces the template.
        let (_, out) = run(cmd_show_options_exec, &[('F', Some("#{option_value}"))], &["@u"], options());
        assert!(out[0].starts_with("#{option_value} target"));
        // A user option that is not set is an error, unless -q.
        let (r, out) = run(cmd_show_options_exec, &[], &["@none"], options());
        assert_eq!(r.unwrap_err(), "invalid option: @none");
        assert!(out.is_empty());
        let (r, _) = run(cmd_show_options_exec, &[('q', None)], &["@none"], options());
        assert_eq!(r, Ok(()));
        // A table option that is not set prints nothing.
        let (r, out) = run(cmd_show_options_exec, &[], &["status-left"], options());
        assert_eq!(r, Ok(()));
        assert!(out.is_empty());
    }

    #[test]
    fn inherited_with_capital_a() {
        let options = TestOptions::default().with(G, view("status-left", "g"));
        let (_, out) = run(cmd_show_options_exec, &[('A', None)], &["status-left"], options);
        let v = values(&out[0]);
        assert!(v.contains("option_value=g") && v.contains("option_is_parent=1"), "{v}");
    }

    #[test]
    fn arrays_print_each_item() {
        let options = TestOptions::default().with(
            G,
            OptionView {
                name: "update-environment".into(),
                array: true,
                items: vec![(ArrayKey::Number(0), b"A".to_vec()), (ArrayKey::Number(4), b"B".to_vec())],
                ..OptionView::default()
            },
        );
        let (_, out) = run(cmd_show_options_exec, &[('g', None)], &["update-environment"], options);
        assert_eq!(out.len(), 2);
        assert!(values(&out[1]).contains("option_array_key=4"), "{}", out[1]);
        assert!(values(&out[1]).contains("option_value=B"), "{}", out[1]);
    }

    #[test]
    fn errors() {
        let a = args(&[('t', Some("nope"))], &[]);
        let host = TestHost {
            plain: true,
            ..TestHost::default()
        };
        let mut c = ctx_with(&a, parts(), host);
        let error = cmd_show_options_exec(&mut c).err().unwrap().to_string();
        assert_eq!(error, "no such session: nope");
        let (r, _) = run(cmd_show_options_exec, &[], &["status-"], TestOptions::default());
        assert!(r.unwrap_err().starts_with("ambiguous option: status-"));
    }

    #[test]
    fn hooks_and_monitors() {
        let mut hook = view("@h", "display x");
        hook.event = true;
        hook.fire_count = 3;
        hook.fire_time = 99;
        let mut monitored = view("@m", "display m");
        monitored.monitor = Some(MonitorView {
            text: "@m::#{session_name}".into(),
            format: "#{session_name}".into(),
            ..MonitorView::default()
        });
        let options = || {
            TestOptions::default()
                .with(G, hook.clone())
                .with(G, monitored.clone())
                .with(G, view("@plain", "p"))
        };
        // show-options lists user hooks only with -H.
        let (_, out) = run(cmd_show_options_exec, &[('g', None)], &[], options());
        let names: Vec<_> = out.iter().filter(|l| l.contains("option_name=@")).collect();
        assert_eq!(names.len(), 1, "{out:?}");
        let (_, out) = run(cmd_show_options_exec, &[('g', None), ('H', None)], &[], options());
        assert_eq!(out.iter().filter(|l| l.contains("option_name=@")).count(), 3);
        // show-hooks lists them, with the fire count and time.
        let (_, out) = run(cmd_show_hooks_exec, &[('g', None)], &["@h"], options());
        let v = values(&out[0]);
        assert!(v.contains("hook_fire_count=3") && v.contains("hook_fire_time=@99"), "{v}");
        // -B prints monitors only.
        let (_, out) = run(cmd_show_hooks_exec, &[('g', None), ('B', None)], &[], options());
        assert_eq!(out.len(), 1);
        assert!(values(&out[0]).contains("option_value=@m::#{session_name}"), "{}", out[0]);
    }
}
