//! e in customize mode: the value of the current line goes to an editor
//! in a modal pane, and what is left in the file when it is done is the
//! new value (3.8's `window_customize_start_edit` and
//! `window_customize_edit_close_cb`).
//!
//! An option that is not a flag or a choice, a key binding's command or
//! note, and a variable that is set can be edited. As in 3.8, an edit
//! that fails changes nothing and says nothing.

#![forbid(unsafe_code)]

use crate::options::options_search;
use crate::options::store::OptionType;

use super::answer::{self, CustomizeHost};
use super::state::Item;

/// What an edit sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    Option,
    KeyCommand,
    KeyNote,
    Environment,
}

/// An edit that waits for its editor: what it sets and the line's item
/// as it was when it started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub kind: EditKind,
    pub item: Item,
}

/// Whether the option of `item` can be edited
/// (`window_customize_option_editable`): it is there for the mode's
/// target, and it is not a flag or a choice.
fn option_editable(host: &mut dyn CustomizeHost, item: &Item) -> bool {
    let Some(tree) = item.tree.filter(|_| item.is_option() && host.item_live(item)) else {
        return false;
    };
    host.options().get(tree, &item.name).is_some()
        && options_search(&item.name).is_none_or(|oe| !matches!(oe.type_, OptionType::Flag | OptionType::Choice))
}

/// e on the line called `line` with `item`: the edit and the text the
/// editor starts with, a lone newline for an empty value. None when the
/// line cannot be edited.
pub fn start(host: &mut dyn CustomizeHost, item: &Item, line: &str) -> Option<(Edit, Vec<u8>)> {
    let (kind, value) = if item.is_option() {
        if !option_editable(host, item) {
            return None;
        }
        let view = host.options().get(item.tree?, &item.name)?;
        (EditKind::Option, view.value_for(item.array_key.as_ref()))
    } else if item.is_key() {
        let binding = host.binding(&item.table, item.key)?;
        match line {
            "Command" => (EditKind::KeyCommand, binding.command),
            "Note" => (EditKind::KeyNote, binding.note.unwrap_or_default()),
            _ => return None,
        }
    } else {
        if !host.item_live(item) {
            return None;
        }
        // A removed variable has no value to edit.
        let (value, _) = host.environ_entry(item)?;
        (EditKind::Environment, value?)
    };
    let value = if value.is_empty() { b"\n".to_vec() } else { value };
    let edit = Edit {
        kind,
        item: item.clone(),
    };
    Some((edit, value))
}

/// The editor of `edit` left `text`: sets it, without its last newline.
/// Returns whether the mode should build its tree again.
pub fn finish(host: &mut dyn CustomizeHost, edit: &Edit, text: &[u8]) -> bool {
    let value = text.strip_suffix(b"\n").unwrap_or(text);
    let item = &edit.item;
    match edit.kind {
        // An option that can no longer be edited is left alone, but the
        // tree is still built again (3.8).
        EditKind::Option => !option_editable(host, item) || answer::option_value(host, item, value) == Ok(true),
        EditKind::KeyCommand => answer::command_value(host, item, value) == Ok(true),
        EditKind::KeyNote => {
            if host.binding(&item.table, item.key).is_none() {
                return false;
            }
            let note = (!value.is_empty()).then_some(value);
            host.set_key_note(&item.table, item.key, note);
            true
        }
        EditKind::Environment => answer::set_environment(host, item, Some(value)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::options_access::{OptionTree, TestOptions};
    use crate::environ::{EnvironEntry, EnvironFlags};
    use crate::keys::codes::KeyCode;
    use crate::modes::customize::answer::tests::{Host, array, option, plain};
    use crate::modes::customize::state::Scope;

    fn host() -> Host {
        Host {
            options: TestOptions::default()
                .with(OptionTree::Server, plain("escape-time", "10"))
                .with(OptionTree::Server, plain("@empty", ""))
                .with(OptionTree::Server, array("command-alias", &[(0, "a"), (2, "c")])),
            ..Host::default()
        }
    }

    #[test]
    fn an_option_starts_with_its_value_and_takes_the_new_one() {
        let mut h = host();
        let item = option("escape-time", None);
        let (edit, text) = start(&mut h, &item, "escape-time").expect("editable");
        assert_eq!((edit.kind, text.as_slice()), (EditKind::Option, &b"10"[..]));
        assert!(finish(&mut h, &edit, b"20\n"));
        assert_eq!(h.options.changes, ["Server escape-time = 20"]);
        assert_eq!(h.pushed, ["escape-time"]);
    }

    #[test]
    fn an_empty_value_is_a_lone_newline_and_comes_back_empty() {
        let mut h = host();
        let (edit, text) = start(&mut h, &option("@empty", None), "@empty").expect("editable");
        assert_eq!(text, b"\n");
        assert!(finish(&mut h, &edit, b"\n"));
        assert_eq!(h.options.changes, ["Server @empty = "]);
    }

    #[test]
    fn an_array_item_is_its_own_value_and_the_array_appends() {
        let mut h = host();
        let (edit, text) = start(&mut h, &option("command-alias", Some(2)), "2").expect("editable");
        assert_eq!(text, b"c");
        assert!(finish(&mut h, &edit, b"C"));
        let (edit, text) = start(&mut h, &option("command-alias", None), "command-alias").expect("editable");
        assert_eq!(text, b"a C");
        assert!(finish(&mut h, &edit, b"b"));
        assert_eq!(h.options.changes, ["Server command-alias[2] = C", "Server command-alias[1] = b"]);
    }

    #[test]
    fn flags_choices_and_gone_options_are_not_edited() {
        let mut h = Host {
            options: TestOptions::default()
                .with(OptionTree::Server, plain("exit-empty", "on"))
                .with(OptionTree::Server, plain("set-clipboard", "external")),
            ..Host::default()
        };
        assert!(start(&mut h, &option("exit-empty", None), "exit-empty").is_none());
        assert!(start(&mut h, &option("set-clipboard", None), "set-clipboard").is_none());
        assert!(start(&mut h, &option("escape-time", None), "escape-time").is_none());
        let mut h = host();
        h.gone = true;
        assert!(start(&mut h, &option("escape-time", None), "escape-time").is_none());
    }

    #[test]
    fn a_failed_edit_says_nothing_and_builds_nothing() {
        let mut h = host();
        let (edit, _) = start(&mut h, &option("escape-time", None), "escape-time").expect("editable");
        h.options.fail = Some("value is invalid: x".into());
        assert!(!finish(&mut h, &edit, b"x"));
        assert!(h.errors.is_empty() && h.pushed.is_empty());
    }

    #[test]
    fn a_key_s_command_and_note_lines_are_edited() {
        let mut h = Host::default();
        h.keys.push((b"root".to_vec(), KeyCode::from(b'a'), b"old".to_vec(), Vec::new()));
        let item = Item::key(b"root", KeyCode::from(b'a'), "a".into());
        assert!(start(&mut h, &item, "a").is_none());
        assert!(start(&mut h, &item, "Repeat").is_none());

        let (edit, text) = start(&mut h, &item, "Command").expect("editable");
        assert_eq!((edit.kind, text.as_slice()), (EditKind::KeyCommand, &b"old"[..]));
        assert!(finish(&mut h, &edit, b"new\n"));
        assert!(!finish(&mut h, &edit, b"bad"));
        assert_eq!(h.keys[0].2, b"new");

        let (edit, text) = start(&mut h, &item, "Note").expect("editable");
        assert_eq!((edit.kind, text.as_slice()), (EditKind::KeyNote, &b"\n"[..]));
        assert!(finish(&mut h, &edit, b"a note\n"));
        assert_eq!(h.keys[0].3, b"a note");
        assert!(finish(&mut h, &edit, b"\n"));
        assert_eq!(h.keys[0].3, b"");
        assert!(h.errors.is_empty());

        h.keys.clear();
        assert!(!finish(&mut h, &edit, b"gone"));
    }

    #[test]
    fn a_set_variable_is_edited_and_keeps_its_flags() {
        let mut h = Host::default();
        h.environ.set(b"SECRET", b"x".to_vec(), EnvironFlags::HIDDEN);
        h.environ.clear(b"REMOVED");
        let removed = Item::environment(Scope::GlobalEnvironment, None, b"REMOVED", false);
        assert!(start(&mut h, &removed, "REMOVED").is_none());

        let item = Item::environment(Scope::GlobalEnvironment, None, b"SECRET", false);
        let (edit, text) = start(&mut h, &item, "SECRET").expect("editable");
        assert_eq!((edit.kind, text.as_slice()), (EditKind::Environment, &b"x"[..]));
        assert!(finish(&mut h, &edit, b"y\n"));
        assert_eq!(h.environ.value(b"SECRET"), Some(&b"y"[..]));
        assert!(h.environ.find(b"SECRET").is_some_and(EnvironEntry::is_hidden));
    }
}
