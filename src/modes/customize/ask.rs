//! What customize mode's keys that change a line do before an answer:
//! s, S, w and W on an option, a key binding's lines and a variable, a
//! on an array item, and s or Enter on a category's line. A flag, a
//! choice or a key's repeat is changed at once, everything else opens a
//! prompt, which [`super::answer`] answers.

#![forbid(unsafe_code)]

use super::answer::{self, CustomizeHost};
use super::state::{Item, Listed, Scope, Target, set_scope};
use crate::cmd::options_access::OptionTree;
use crate::keys::codes::KEYC_NONE;
use crate::keys::string::key_string_lookup_key;
use crate::options::options_search;
use crate::options::store::{OPTIONS_TABLE_IS_ARRAY, OPTIONS_TABLE_PANE, OptionType};

/// How a prompt answers for its line: one of the functions in
/// [`answer`], which says whether the answer changed something.
pub type Answer = fn(&mut dyn CustomizeHost, &Item, Option<&[u8]>) -> bool;

/// A prompt to open: its text, the input it starts with, and the answer
/// for the item.
pub struct Ask {
    pub prompt: String,
    pub input: Vec<u8>,
    pub answer: Answer,
    pub item: Item,
}

/// What a key did.
pub enum Asked {
    /// Nothing, the line's option, binding or variable is gone.
    Nothing,
    /// Changed at once: the tree is built again.
    Changed,
    /// A prompt to open.
    Prompt(Ask),
}

/// ", for " before a scope's text, ", global" for a global scope that is
/// not the server's (or `global_scope`), nothing otherwise.
fn scope_space(text: &str, global: bool) -> &'static str {
    if !text.is_empty() {
        ", for "
    } else if global {
        ", global"
    } else {
        ""
    }
}

/// s, S, w or W on an option's line: the option is set in the tree
/// `global` and `pane` pick (`set_scope`), an array in its own tree. A
/// flag is toggled, a choice moves to the next, anything else asks for
/// the value (`window_customize_set_option`).
pub fn set_option(host: &mut dyn CustomizeHost, target: Target, item: &Item, global: bool, pane: bool) -> Asked {
    let Some(tree) = item.tree.filter(|_| host.item_live(item)) else {
        return Asked::Nothing;
    };
    let name = item.name.as_str();
    let Some(view) = host.options().get(tree, name) else {
        return Asked::Nothing;
    };
    let oe = options_search(name);
    let array = oe.is_some_and(|oe| oe.flags & OPTIONS_TABLE_IS_ARRAY != 0);
    let pane = pane && oe.is_none_or(|oe| oe.scope & OPTIONS_TABLE_PANE != 0);
    let (scope, tree) = if array {
        (item.scope, item.tree)
    } else {
        let scope = set_scope(item.scope, global, pane);
        let tree = if scope == item.scope { item.tree } else { target.tree(scope) };
        (scope, tree)
    };
    let Some(tree) = tree else {
        return Asked::Nothing;
    };

    match oe.map(|oe| (oe.type_, oe.choices)) {
        Some((OptionType::Flag, _)) => {
            let on = host.options().get(tree, name).is_some_and(|v| v.value != b"off");
            let value: &[u8] = if on { b"off" } else { b"on" };
            _ = host.options().set_from_string(tree, name, Some(value), false);
            Asked::Changed
        }
        Some((OptionType::Choice, choices)) => {
            let now = host.options().get(tree, name).map(|v| v.value).unwrap_or_default();
            let i = choices.iter().position(|c| c.as_bytes() == now).unwrap_or(0);
            let next = if i + 1 >= choices.len() { 0 } else { i + 1 };
            _ = host.options().set_from_string(tree, name, Some(choices[next].as_bytes()), false);
            Asked::Changed
        }
        _ => {
            let text = host.scope_text(scope);
            let space = scope_space(&text, scope != Scope::Server);
            let key = item.array_key.clone();
            let prompt = match (&key, array) {
                (None, true) => format!("({name}[+]{space}{text}) "),
                (Some(key), true) => format!("({name}[{key}]{space}{text}) "),
                _ => format!("({name}{space}{text}) "),
            };
            Asked::Prompt(Ask {
                prompt,
                input: view.value_for(key.as_ref()),
                answer: answer::set_option,
                item: Item::option(scope, item.option_type, Some(tree), name, key),
            })
        }
    }
}

/// s on a key binding's Command, Note or Repeat line (`line`): Repeat is
/// toggled, Command and Note ask for the new one
/// (`window_customize_set_key`).
pub fn set_key(host: &mut dyn CustomizeHost, item: &Item, line: &str) -> Asked {
    let Some(binding) = host.binding(&item.table, item.key) else {
        return Asked::Nothing;
    };
    let name = key_string_lookup_key(item.key, 0);
    let prompt = format!("({name}) ");
    let new_item = Item::key(&item.table, item.key, name);
    match line {
        "Repeat" => {
            host.set_key_repeat(&item.table, item.key, !binding.repeat);
            Asked::Changed
        }
        "Command" => Asked::Prompt(Ask {
            prompt,
            input: binding.command,
            answer: answer::set_command,
            item: new_item,
        }),
        "Note" => Asked::Prompt(Ask {
            prompt,
            input: binding.note.unwrap_or_default(),
            answer: answer::set_note,
            item: new_item,
        }),
        _ => Asked::Nothing,
    }
}

/// s on a variable sets it where it is, S and W in the global
/// environment (`window_customize_set_environment`).
pub fn set_environment(host: &dyn CustomizeHost, item: &Item, global: bool) -> Asked {
    if !host.item_live(item) {
        return Asked::Nothing;
    }
    let Some((value, hidden)) = host.environ_entry(item) else {
        return Asked::Nothing;
    };
    let (scope, session) = if global {
        (Scope::GlobalEnvironment, None)
    } else {
        (item.scope, item.environ_session)
    };
    let text = host.scope_text(scope);
    let space = scope_space(&text, scope == Scope::GlobalEnvironment);
    Asked::Prompt(Ask {
        prompt: format!("({}{space}{text}) ", item.name),
        input: value.unwrap_or_default(),
        answer: answer::set_environment,
        item: Item::environment(scope, session, &item.environ_name, hidden),
    })
}

/// a on an array item asks for its new key
/// (`window_customize_set_array_key`).
pub fn set_array_key(host: &dyn CustomizeHost, item: &Item) -> Asked {
    let Some(key) = &item.array_key else {
        return Asked::Nothing;
    };
    if !host.item_live(item) {
        return Asked::Nothing;
    }
    let key_text = key.to_string();
    Asked::Prompt(Ask {
        prompt: format!("({}[{key_text}]) ", item.name),
        input: key_text.into_bytes(),
        answer: answer::set_array_key,
        item: Item::option(item.scope, item.option_type, item.tree, &item.name, Some(key.clone())),
    })
}

/// s or Enter on a category's line asks for something new in it: a user
/// option or hook, a variable, or a key binding
/// (`window_customize_add_current`). None for a line that is not a
/// category.
pub fn add_current(target: Target, name: &str) -> Option<Ask> {
    let option = |scope, tree, listed| {
        let what = if listed == Listed::Hooks { "hook" } else { "option" };
        Ask {
            prompt: format!("New user {what}: "),
            input: b"@".to_vec(),
            answer: answer::add_option,
            item: Item::option(scope, listed, tree, "", None),
        }
    };
    let environment = |scope, session| Ask {
        prompt: "New environment: ".into(),
        input: Vec::new(),
        answer: answer::add_environment,
        item: Item::environment(scope, session, b"", false),
    };
    let session = target.session.map(OptionTree::Session);
    let pane = target.pane.map(OptionTree::Pane);
    Some(match name {
        "Server Options" => option(Scope::Server, Some(OptionTree::Server), Listed::Options),
        "Session Options" => option(Scope::Session, session, Listed::Options),
        "Window & Pane Options" => option(Scope::Pane, pane, Listed::Options),
        "Session Hooks" => option(Scope::Session, session, Listed::Hooks),
        "Window & Pane Hooks" => option(Scope::Pane, pane, Listed::Hooks),
        "Global Environment" => environment(Scope::GlobalEnvironment, None),
        "Session Environment" => environment(Scope::SessionEnvironment, target.session),
        _ => {
            let table = name.strip_prefix("Key Table - ")?;
            Ask {
                prompt: format!("New key in {table}: "),
                input: Vec::new(),
                answer: answer::add_key,
                item: Item::key(table.as_bytes(), KEYC_NONE, key_string_lookup_key(KEYC_NONE, 0)),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::options_access::TestOptions;
    use crate::environ::EnvironFlags;
    use crate::links::WinlinkId;
    use crate::options::store::ArrayKey;
    use crate::modes::customize::answer::tests::{Host, array, option, plain};
    use crate::window::{PaneId, WindowId};
    use crate::session::SessionId;
    use crate::keys::codes::KeyCode;

    const TARGET: Target = Target {
        session: Some(SessionId(1)),
        winlink: Some(WinlinkId(1)),
        window: Some(WindowId(1)),
        pane: Some(PaneId(1)),
    };

    fn prompt(asked: Asked) -> Ask {
        match asked {
            Asked::Prompt(ask) => ask,
            _ => panic!("no prompt"),
        }
    }

    #[test]
    fn a_global_string_is_asked_for_in_the_session() {
        let mut h = Host {
            options: TestOptions::default().with(OptionTree::GlobalSession, plain("status-left", "[x]")),
            ..Host::default()
        };
        let item = Item::option(Scope::GlobalSession, Listed::Options, Some(OptionTree::GlobalSession), "status-left", None);
        let ask = prompt(set_option(&mut h, TARGET, &item, false, false));
        assert_eq!(ask.prompt, "(status-left, for session s) ");
        assert_eq!(ask.input, b"[x]");
        assert_eq!((ask.item.scope, ask.item.tree), (Scope::Session, Some(OptionTree::Session(SessionId(1)))));
        // S keeps it global.
        let ask = prompt(set_option(&mut h, TARGET, &item, true, false));
        assert_eq!(ask.prompt, "(status-left, global) ");
        assert_eq!(ask.item.tree, Some(OptionTree::GlobalSession));
    }

    #[test]
    fn an_array_is_asked_for_in_its_own_tree() {
        let mut h = Host {
            options: TestOptions::default().with(OptionTree::Server, array("command-alias", &[(0, "a"), (1, "b")])),
            ..Host::default()
        };
        let ask = prompt(set_option(&mut h, TARGET, &option("command-alias", None), false, false));
        assert_eq!(ask.prompt, "(command-alias[+]) ");
        assert_eq!(ask.input, b"a b");
        let ask = prompt(set_option(&mut h, TARGET, &option("command-alias", Some(1)), true, true));
        assert_eq!(ask.prompt, "(command-alias[1]) ");
        assert_eq!(ask.input, b"b");
        assert_eq!(ask.item.array_key, Some(ArrayKey::Number(1)));
    }

    #[test]
    fn flags_toggle_and_choices_move_on_at_once() {
        let mut h = Host {
            options: TestOptions::default()
                .with(OptionTree::GlobalWindow, plain("mode-keys", "vi"))
                .with(OptionTree::GlobalSession, plain("status-position", "bottom"))
                .with(OptionTree::GlobalSession, plain("mouse", "off")),
            ..Host::default()
        };
        h.options.pane_windows.push((PaneId(1), WindowId(1)));
        let global = |scope, tree, name| Item::option(scope, Listed::Options, Some(tree), name, None);
        let window = global(Scope::GlobalWindow, OptionTree::GlobalWindow, "mode-keys");
        assert!(matches!(set_option(&mut h, TARGET, &window, false, false), Asked::Changed));
        let session = global(Scope::GlobalSession, OptionTree::GlobalSession, "status-position");
        assert!(matches!(set_option(&mut h, TARGET, &session, true, false), Asked::Changed));
        let mouse = global(Scope::GlobalSession, OptionTree::GlobalSession, "mouse");
        assert!(matches!(set_option(&mut h, TARGET, &mouse, true, false), Asked::Changed));
        assert_eq!(
            h.options.changes,
            ["Window(WindowId(1)) mode-keys = emacs", "GlobalSession status-position = top", "GlobalSession mouse = on"]
        );
    }

    #[test]
    fn a_gone_option_or_target_asks_nothing() {
        let mut h = Host::default();
        assert!(matches!(set_option(&mut h, TARGET, &option("escape-time", None), false, false), Asked::Nothing));
        h.options = TestOptions::default().with(OptionTree::Server, plain("escape-time", "10"));
        h.gone = true;
        assert!(matches!(set_option(&mut h, TARGET, &option("escape-time", None), false, false), Asked::Nothing));
        assert!(matches!(set_array_key(&h, &option("command-alias", Some(0))), Asked::Nothing));
    }

    #[test]
    fn a_key_s_lines() {
        let a = KeyCode::from(b'a');
        let mut h = Host {
            keys: vec![(b"t".to_vec(), a, b"display a".to_vec(), b"a note".to_vec())],
            ..Host::default()
        };
        let item = Item::key(b"t", a, "a".into());
        let ask = prompt(set_key(&mut h, &item, "Command"));
        assert_eq!((ask.prompt.as_str(), ask.input.as_slice()), ("(a) ", &b"display a"[..]));
        let ask = prompt(set_key(&mut h, &item, "Note"));
        assert_eq!(ask.input, b"a note");
        assert!(matches!(set_key(&mut h, &item, "Repeat"), Asked::Changed));
        assert_eq!(h.repeating, [a]);
        let unbound = Item::key(b"t", KeyCode::from(b'b'), "b".into());
        assert!(matches!(set_key(&mut h, &unbound, "Command"), Asked::Nothing));
    }

    #[test]
    fn a_variable_is_asked_for_where_it_is_or_globally() {
        let mut h = Host::default();
        h.environ.set(b"A", b"1".to_vec(), EnvironFlags::HIDDEN);
        let item = Item::environment(Scope::SessionEnvironment, Some(SessionId(1)), b"A", false);
        let ask = prompt(set_environment(&h, &item, false));
        assert_eq!(ask.prompt, "(A, for session s) ");
        assert_eq!(ask.input, b"1");
        assert!(ask.item.environ_hidden);
        let ask = prompt(set_environment(&h, &item, true));
        assert_eq!(ask.prompt, "(A, global) ");
        assert_eq!((ask.item.scope, ask.item.environ_session), (Scope::GlobalEnvironment, None));
        let gone = Item::environment(Scope::GlobalEnvironment, None, b"B", false);
        assert!(matches!(set_environment(&h, &gone, false), Asked::Nothing));
    }

    #[test]
    fn categories_ask_for_something_new() {
        let ask = add_current(TARGET, "Window & Pane Hooks").unwrap();
        assert_eq!((ask.prompt.as_str(), ask.input.as_slice()), ("New user hook: ", &b"@"[..]));
        assert_eq!(ask.item.tree, Some(OptionTree::Pane(PaneId(1))));
        let ask = add_current(TARGET, "Session Environment").unwrap();
        assert_eq!(ask.item.environ_session, Some(SessionId(1)));
        let ask = add_current(TARGET, "Key Table - root").unwrap();
        assert_eq!((ask.prompt.as_str(), ask.item.table.as_slice()), ("New key in root: ", &b"root"[..]));
        assert!(add_current(TARGET, "status").is_none());
    }
}
