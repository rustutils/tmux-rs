// Copyright (c) 2020 Nicholas Marriott <nicholas.marriott@gmail.com>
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

//! What customize mode's preview says about the current line, as 3.8's
//! `window_customize_draw_key`, `_draw_option` and `_draw_environment`
//! decide it: the paragraphs in order, from facts the adapter collected
//! about a key binding, an option or hook, or an environment variable.
//!
//! The adapter in `src/window_customize.rs` writes the paragraphs one after
//! the other and stops at the first that does not fit, as 3.8 returns at
//! the first `screen_write_text` that fails.
#![forbid(unsafe_code)]

use tmux_grid::GridCell;

/// One paragraph of the preview.
#[derive(Clone)]
pub enum Para {
    /// Text in the default cell.
    Text(String),
    /// A label in the default cell, then a value in theme light grey on
    /// the same line (`window_customize_write_value`).
    Value { label: String, value: String },
    /// A label, then the word EXAMPLE drawn in a cell (a colour or style
    /// option).
    Example { label: String, cell: GridCell },
    /// An empty line. The preview ends when the cursor then stands on its
    /// last row, or with `past_last` only when it is below it.
    Gap { past_last: bool },
}

/// A key binding (`window_customize_draw_key`).
#[derive(Debug, Clone, Default)]
pub struct KeyFacts {
    pub note: Option<String>,
    pub table: String,
    pub repeat: bool,
    pub command: String,
    /// The command of the default binding of the key, if it has one.
    pub default_command: Option<String>,
}

/// The paragraphs of a key binding's preview.
pub fn key_paras(key: &KeyFacts) -> Vec<Para> {
    let note = key.note.as_deref().unwrap_or("There is no note for this key.");
    let period = if !note.is_empty() && !note.ends_with('.') { "." } else { "" };
    let mut paras = vec![
        Para::Text(format!("{note}{period}")),
        Para::Gap { past_last: false },
        Para::Text(format!("This key is in the {} table.", key.table)),
        Para::Value {
            label: "Repeat: ".into(),
            value: if key.repeat { "on" } else { "off" }.to_string(),
        },
        Para::Gap { past_last: false },
        Para::Value {
            label: "Command: ".into(),
            value: key.command.clone(),
        },
    ];
    if let Some(default) = &key.default_command
        && *default != key.command
    {
        paras.push(Para::Value {
            label: "The default is: ".into(),
            value: default.clone(),
        });
    }
    paras
}

/// How an option is listed: an option, or one of the three kinds of hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OptionKind {
    #[default]
    Option,
    /// A hook of the table (`OPTIONS_TABLE_IS_HOOK`).
    Hook,
    /// An option with a monitor (set-hook -B).
    Monitor,
    /// A user option named after an event (`@name`).
    UserHook,
}

impl OptionKind {
    /// Whether the line belongs under the hook categories.
    pub fn is_hook(self) -> bool {
        self != OptionKind::Option
    }
}

/// An option or hook (`window_customize_draw_option`).
#[derive(Clone, Default)]
pub struct OptionFacts {
    pub kind: OptionKind,
    /// Whether the table has it (a user option does not).
    pub in_table: bool,
    /// The table's description.
    pub description: Option<&'static str>,
    /// Where the table puts it: "server", "session", "window", "window
    /// and pane", or "user" without a table entry.
    pub scope: &'static str,
    /// The monitor as set-hook -B takes it.
    pub monitor: Option<String>,
    pub is_array: bool,
    /// The array key of the line, None for the whole option.
    pub array_key: Option<String>,
    /// The value of the line (the item for an array key).
    pub value: String,
    pub unit: Option<&'static str>,
    /// The table's default, only for a whole option of the table.
    pub default_value: Option<String>,
    /// The value expanded as a format, for a string or user option.
    pub expanded: Option<String>,
    /// The choices of a choice option.
    pub choices: Option<&'static [&'static str]>,
    /// The cell of a colour option, of an option that is a colour as a
    /// string, and of a style option.
    pub colour: Option<GridCell>,
    pub colour_string: Option<GridCell>,
    pub style: Option<GridCell>,
    /// How often the hook fired and when last, already written as text.
    pub fire_count: u32,
    pub fire_time: Option<String>,
    /// The window's value of a pane option and the window's index.
    pub window_value: Option<(u32, String)>,
    /// The global value of a session, window or pane option.
    pub global_value: Option<String>,
}

/// The value with its unit, as 3.8 writes it ("%s%s%s").
fn with_unit(value: &str, unit: Option<&str>) -> String {
    match unit {
        Some(unit) => format!("{value} {unit}"),
        None => value.to_string(),
    }
}

/// The sentence about how often a hook fired
/// (`window_customize_write_hook_fire`).
fn fire_text(o: &OptionFacts) -> String {
    match &o.fire_time {
        Some(time) => format!("This hook has been fired {} times, last {time}.", o.fire_count),
        None => format!("This hook has been fired {} times.", o.fire_count),
    }
}

/// The paragraphs of an option's or hook's preview.
pub fn option_paras(o: &OptionFacts) -> Vec<Para> {
    let mut paras = Vec::new();
    let description = match o.description {
        Some(text) => text,
        None if o.kind == OptionKind::Monitor => "This hook runs when a monitor changes.",
        None if o.kind == OptionKind::UserHook => "This hook doesn't have a description.",
        None => "This option doesn't have a description.",
    };
    paras.push(Para::Text(description.to_string()));
    paras.push(Para::Gap { past_last: false });

    match o.kind {
        OptionKind::Monitor => paras.push(Para::Text("This is a monitor hook.".to_string())),
        OptionKind::UserHook => paras.push(Para::Text("This is a user hook.".to_string())),
        OptionKind::Hook => paras.push(Para::Text(format!("This is a {} hook.", o.scope))),
        OptionKind::Option => paras.push(Para::Text(format!("This is a {} option.", o.scope))),
    }
    if let Some(monitor) = &o.monitor {
        paras.push(Para::Value {
            label: "Monitor: ".into(),
            value: monitor.clone(),
        });
    }
    if o.in_table && o.is_array {
        match (&o.array_key, o.kind == OptionKind::Hook) {
            (None, true) => {
                paras.push(Para::Text("This is an array hook.".to_string()));
                paras.push(Para::Text(fire_text(o)));
                return paras;
            }
            (Some(_), true) => (),
            (Some(key), false) => paras.push(Para::Text(format!("This is an array option, key {key}."))),
            (None, false) => paras.push(Para::Text("This is an array option.".to_string())),
        }
        if o.array_key.is_none() {
            return paras;
        }
    }
    paras.push(Para::Gap { past_last: false });

    let value = with_unit(&o.value, o.unit);
    if o.kind.is_hook() {
        paras.push(Para::Value {
            label: "Hook command: ".into(),
            value,
        });
        paras.push(Para::Text(fire_text(o)));
    } else {
        paras.push(Para::Value {
            label: "Option value: ".into(),
            value,
        });
    }
    if let Some(expanded) = &o.expanded
        && *expanded != o.value
    {
        paras.push(Para::Value {
            label: "This expands to: ".into(),
            value: expanded.clone(),
        });
    }
    if let Some(choices) = o.choices {
        paras.push(Para::Value {
            label: "Available values are: ".into(),
            value: choices.join(", "),
        });
    }
    for cell in [o.colour, o.colour_string].into_iter().flatten() {
        paras.push(Para::Example {
            label: "This is a colour option: ".into(),
            cell,
        });
    }
    if let Some(cell) = o.style {
        paras.push(Para::Example {
            label: "This is a style option: ".into(),
            cell,
        });
    }
    if let Some(default) = &o.default_value
        && *default != o.value
    {
        paras.push(Para::Value {
            label: "The default is: ".into(),
            value: with_unit(default, o.unit),
        });
    }

    paras.push(Para::Gap { past_last: true });
    if let Some((idx, value)) = &o.window_value {
        paras.push(Para::Value {
            label: format!("Window value (from window {idx}): "),
            value: with_unit(value, o.unit),
        });
    }
    if let Some(value) = &o.global_value {
        paras.push(Para::Value {
            label: "Global value: ".into(),
            value: with_unit(value, o.unit),
        });
    }
    paras
}

/// An environment variable (`window_customize_draw_environment`).
#[derive(Debug, Clone, Default)]
pub struct EnvironFacts {
    /// In the global environment, otherwise the session's.
    pub global: bool,
    pub hidden: bool,
    /// None when the variable is removed.
    pub value: Option<String>,
    /// For a session variable: the global variable of the same name, if
    /// there is one (its value None when it is removed).
    pub global_entry: Option<Option<String>>,
}

/// The paragraphs of an environment variable's preview.
pub fn environ_paras(e: &EnvironFacts) -> Vec<Para> {
    let scope = if e.global { "global" } else { "session" };
    let mut paras = vec![Para::Text(format!("This is a {scope} environment variable."))];
    if e.hidden {
        paras.push(Para::Text("This variable is hidden.".to_string()));
    }
    paras.push(Para::Gap { past_last: false });
    match &e.value {
        None => paras.push(Para::Text("Variable is removed.".to_string())),
        Some(value) => paras.push(Para::Value {
            label: "Variable value: ".into(),
            value: value.clone(),
        }),
    }
    if e.global {
        return paras;
    }
    match &e.global_entry {
        None => (),
        Some(None) => paras.push(Para::Text("Global variable is removed.".to_string())),
        Some(Some(value)) => paras.push(Para::Value {
            label: "Global value: ".into(),
            value: value.clone(),
        }),
    }
    paras
}

#[cfg(test)]
mod tests {
    use tmux_grid::GRID_DEFAULT_CELL;

    use super::*;

    fn texts(paras: &[Para]) -> Vec<String> {
        paras
            .iter()
            .map(|p| match p {
                Para::Text(t) => t.clone(),
                Para::Value { label, value } => format!("{label}[{value}]"),
                Para::Example { label, .. } => format!("{label}EXAMPLE"),
                Para::Gap { past_last } => if *past_last { "--" } else { "-" }.to_string(),
            })
            .collect()
    }

    #[test]
    fn a_key_gets_a_period_and_its_default_when_it_differs() {
        let key = KeyFacts {
            note: Some("Split".into()),
            table: "prefix".into(),
            repeat: true,
            command: "split-window".into(),
            default_command: Some("split-window -h".into()),
        };
        assert_eq!(
            texts(&key_paras(&key)),
            [
                "Split.",
                "-",
                "This key is in the prefix table.",
                "Repeat: [on]",
                "-",
                "Command: [split-window]",
                "The default is: [split-window -h]"
            ]
        );
        let same = KeyFacts {
            note: None,
            default_command: Some("split-window".into()),
            ..key
        };
        let paras = texts(&key_paras(&same));
        assert_eq!(paras[0], "There is no note for this key.");
        assert_eq!(paras.last().unwrap(), "Command: [split-window]");
        let empty = KeyFacts {
            note: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(texts(&key_paras(&empty))[0], "");
    }

    #[test]
    fn an_option_with_its_default_global_value_and_unit() {
        let o = OptionFacts {
            in_table: true,
            description: Some("Maximum width."),
            scope: "session",
            value: "42".into(),
            unit: Some("cells"),
            default_value: Some("10".into()),
            global_value: Some("10".into()),
            ..Default::default()
        };
        assert_eq!(
            texts(&option_paras(&o)),
            [
                "Maximum width.",
                "-",
                "This is a session option.",
                "-",
                "Option value: [42 cells]",
                "The default is: [10 cells]",
                "--",
                "Global value: [10 cells]"
            ]
        );
        // Equal to the default: not repeated.
        let same = OptionFacts {
            default_value: Some("42".into()),
            global_value: None,
            ..o
        };
        assert!(!texts(&option_paras(&same)).iter().any(|t| t.starts_with("The default")));
    }

    #[test]
    fn an_array_option_stops_without_a_key() {
        let whole = OptionFacts {
            in_table: true,
            scope: "server",
            is_array: true,
            ..Default::default()
        };
        assert_eq!(
            texts(&option_paras(&whole)),
            [
                "This option doesn't have a description.",
                "-",
                "This is a server option.",
                "This is an array option."
            ]
        );
        let item = OptionFacts {
            array_key: Some("1".into()),
            value: "x".into(),
            ..whole
        };
        let paras = texts(&option_paras(&item));
        assert_eq!(paras[3], "This is an array option, key 1.");
        assert_eq!(paras[5], "Option value: [x]");
    }

    #[test]
    fn hooks_show_how_often_they_fired() {
        let hook = OptionFacts {
            kind: OptionKind::Hook,
            in_table: true,
            description: Some("Runs when a pane dies."),
            scope: "window and pane",
            is_array: true,
            fire_count: 2,
            fire_time: Some("12:00".into()),
            ..Default::default()
        };
        assert_eq!(
            texts(&option_paras(&hook)),
            [
                "Runs when a pane dies.",
                "-",
                "This is a window and pane hook.",
                "This is an array hook.",
                "This hook has been fired 2 times, last 12:00."
            ]
        );
        let item = OptionFacts {
            array_key: Some("0".into()),
            value: "display hi".into(),
            fire_time: None,
            ..hook
        };
        assert_eq!(
            texts(&option_paras(&item))[3..],
            [
                "-",
                "Hook command: [display hi]",
                "This hook has been fired 2 times.",
                "--"
            ]
        );
    }

    #[test]
    fn monitor_and_user_hooks_have_their_own_sentences() {
        let monitor = OptionFacts {
            kind: OptionKind::Monitor,
            scope: "user",
            monitor: Some("@m::#{pane_title}".into()),
            value: "display x".into(),
            ..Default::default()
        };
        assert_eq!(
            texts(&option_paras(&monitor))[..4],
            [
                "This hook runs when a monitor changes.",
                "-",
                "This is a monitor hook.",
                "Monitor: [@m::#{pane_title}]"
            ]
        );
        let user = OptionFacts {
            kind: OptionKind::UserHook,
            scope: "user",
            ..Default::default()
        };
        let paras = texts(&option_paras(&user));
        assert_eq!(paras[0], "This hook doesn't have a description.");
        assert_eq!(paras[2], "This is a user hook.");
    }

    #[test]
    fn choices_expansions_and_examples() {
        let o = OptionFacts {
            in_table: true,
            scope: "window",
            value: "#{pane_index}".into(),
            expanded: Some("0".into()),
            choices: Some(&["on", "off"]),
            style: Some(GRID_DEFAULT_CELL),
            window_value: Some((3, "x".into())),
            ..Default::default()
        };
        let paras = texts(&option_paras(&o));
        assert!(paras.contains(&"This expands to: [0]".to_string()));
        assert!(paras.contains(&"Available values are: [on, off]".to_string()));
        assert!(paras.contains(&"This is a style option: EXAMPLE".to_string()));
        assert!(paras.contains(&"Window value (from window 3): [x]".to_string()));
        // The same text is not shown expanded.
        let plain = OptionFacts {
            expanded: Some("#{pane_index}".into()),
            ..o
        };
        assert!(!texts(&option_paras(&plain)).iter().any(|t| t.starts_with("This expands")));
    }

    #[test]
    fn environment_variables() {
        let global = EnvironFacts {
            global: true,
            hidden: true,
            value: Some("1".into()),
            global_entry: Some(None),
        };
        assert_eq!(
            texts(&environ_paras(&global)),
            [
                "This is a global environment variable.",
                "This variable is hidden.",
                "-",
                "Variable value: [1]"
            ]
        );
        let session = EnvironFacts {
            global: false,
            hidden: false,
            value: None,
            global_entry: Some(Some("2".into())),
        };
        assert_eq!(
            texts(&environ_paras(&session)),
            [
                "This is a session environment variable.",
                "-",
                "Variable is removed.",
                "Global value: [2]"
            ]
        );
        let removed = EnvironFacts {
            global_entry: Some(None),
            ..session.clone()
        };
        assert_eq!(texts(&environ_paras(&removed)).last().unwrap(), "Global variable is removed.");
        let alone = EnvironFacts {
            global_entry: None,
            ..session
        };
        assert_eq!(texts(&environ_paras(&alone)).len(), 3);
    }
}
