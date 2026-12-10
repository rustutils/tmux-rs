//! What customize mode does with the answer to one of its prompts: set an
//! option, a variable or a key binding's command or note, add a user
//! option, hook, variable or binding, or move an array item.
//!
//! Each answer works on the line's [`Item`] through a [`CustomizeHost`],
//! which reaches the option trees, environments and key bindings, and
//! returns whether it changed something. The adapter then builds the
//! tree again and redraws. A prompt that answers after the mode has gone
//! never gets here.

#![forbid(unsafe_code)]

use crate::cmd_::options_access::OptionAccess;
use crate::customize_input::{self, EnvironInput};
use crate::environ::{Environ, EnvironEntry, EnvironFlags};
use crate::key_code;
use crate::options_::options_match;
use crate::options_::store::ArrayKey;

use super::state::{Item, Listed};

/// What the answers ask of the server.
pub trait CustomizeHost {
    /// The option trees.
    fn options(&mut self) -> &mut dyn OptionAccess;

    /// Whether `item` is still about the mode's target.
    fn item_live(&self, item: &Item) -> bool;

    /// Whether key `key` is bound in table `table`.
    fn key_bound(&self, table: &[u8], key: key_code) -> bool;

    /// The key a name stands for, None for no key or an unknown one.
    fn lookup_key(&self, name: &[u8]) -> Option<key_code>;

    /// Binds `key` in `table` to the commands parsed from `command`,
    /// keeping its note and repeat flag (`key_bindings_set_commands`).
    /// The error is the parser's.
    fn set_key_commands(&mut self, table: &[u8], key: key_code, command: &[u8]) -> Result<(), String>;

    /// Sets the note of `key` in `table`.
    fn set_key_note(&mut self, table: &[u8], key: key_code, note: &[u8]);

    /// Binds `key` in `table` to the commands parsed from `command`, as
    /// a new binding without a note. The error is the parser's.
    fn add_key(&mut self, table: &[u8], key: key_code, command: &[u8]) -> Result<(), String>;

    /// Changes the environment an environment item is in. Nothing
    /// happens for a session that has gone.
    fn change_environ(&mut self, item: &Item, f: &mut dyn FnMut(&mut Environ));

    /// Shows an error to the client that answered.
    fn error(&mut self, message: &str);

    /// Tells the server that option `name` changed
    /// (`options_push_changes`).
    fn push_changes(&mut self, name: &str);

    /// Registers the hooks sink for the user hook `name`.
    fn add_hook_event(&mut self, name: &str);
}

/// The answer as text, None when it is empty.
fn given(text: Option<&[u8]>) -> Option<&[u8]> {
    text.filter(|t| !t.is_empty())
}

/// Shows `message` with its first letter upper case, as 3.8 shows a
/// prompt's errors, and returns false.
fn fail(host: &mut dyn CustomizeHost, message: &str) -> bool {
    let mut chars = message.chars();
    let message: String = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    };
    host.error(&message);
    false
}

/// Sets the option of `item` to the answer, or for an array its item,
/// or a new item at the first free number for an array's own line.
pub fn set_option(host: &mut dyn CustomizeHost, item: &Item, text: Option<&[u8]>) -> bool {
    let Some(s) = given(text) else {
        return false;
    };
    let Some(tree) = item.tree.filter(|_| host.item_live(item)) else {
        return false;
    };
    let name = item.name.as_str();
    // 3.8 looks the option up in the item's tree and its parents.
    let Some(view) = host.options().get(tree, name) else {
        return false;
    };
    let result = if view.array {
        let key = item.array_key.clone().unwrap_or_else(|| {
            let free = (0..u32::MAX).find(|&i| !view.items.iter().any(|(k, _)| *k == ArrayKey::Number(i)));
            ArrayKey::Number(free.unwrap_or(u32::MAX))
        });
        host.options().array_set(tree, name, &key, s, false)
    } else {
        host.options().set_from_string(tree, name, Some(s), false)
    };
    if let Err(err) = result {
        return fail(host, &err);
    }
    if item.option_type == Listed::Hooks && name.starts_with('@') {
        host.add_hook_event(name);
    }
    host.push_changes(name);
    true
}

/// Binds the key of `item` to the commands in the answer.
pub fn set_command(host: &mut dyn CustomizeHost, item: &Item, text: Option<&[u8]>) -> bool {
    let Some(s) = given(text) else {
        return false;
    };
    if !host.key_bound(&item.table, item.key) {
        return false;
    }
    match host.set_key_commands(&item.table, item.key, s) {
        Ok(()) => true,
        Err(err) => fail(host, &err),
    }
}

/// Sets the note of the key of `item` to the answer.
pub fn set_note(host: &mut dyn CustomizeHost, item: &Item, text: Option<&[u8]>) -> bool {
    let Some(s) = given(text) else {
        return false;
    };
    if !host.key_bound(&item.table, item.key) {
        return false;
    }
    host.set_key_note(&item.table, item.key, s);
    true
}

/// Sets the variable of `item` to the answer, keeping the flags it has
/// now, or those it had when the prompt opened if it has gone. An empty
/// answer sets an empty value (3.8).
pub fn set_environment(host: &mut dyn CustomizeHost, item: &Item, text: Option<&[u8]>) -> bool {
    let Some(s) = text else {
        return false;
    };
    if !host.item_live(item) {
        return false;
    }
    host.change_environ(item, &mut |env| {
        let hidden = env.find(&item.environ_name).map_or(item.environ_hidden, EnvironEntry::is_hidden);
        let flags = if hidden { EnvironFlags::HIDDEN } else { EnvironFlags::empty() };
        env.set(&item.environ_name, s.to_vec(), flags);
    });
    true
}

/// Sets a new user option or hook from "@name value" in the tree of
/// `item`.
pub fn add_option(host: &mut dyn CustomizeHost, item: &Item, text: Option<&[u8]>) -> bool {
    let Some(s) = given(text) else {
        return false;
    };
    if !host.item_live(item) {
        return false;
    }
    let hooks = item.option_type == Listed::Hooks;
    let Some((name, value)) = customize_input::first_word_and_rest(s) else {
        return fail(host, "User option must be @name value");
    };
    let name = match std::str::from_utf8(name).ok().map(options_match) {
        Some(Ok((name, None))) if name.starts_with('@') => name,
        _ => {
            let what = if hooks { "hook" } else { "option" };
            return fail(host, &format!("User {what} name must start with @"));
        }
    };
    let Some(tree) = item.tree else {
        return false;
    };
    // User options, user hooks and monitors are all strings.
    host.options().set_user(tree, &name, value, false);
    if hooks {
        host.add_hook_event(&name);
    }
    host.push_changes(&name);
    true
}

/// Sets a variable from "NAME=value" or clears one from "-NAME" in the
/// environment of `item`.
pub fn add_environment(host: &mut dyn CustomizeHost, item: &Item, text: Option<&[u8]>) -> bool {
    let Some(s) = given(text) else {
        return false;
    };
    if !host.item_live(item) {
        return false;
    }
    match customize_input::parse_environ(s) {
        Err(err) => fail(host, &err.to_string()),
        Ok(EnvironInput::Clear(name)) => {
            host.change_environ(item, &mut |env| env.clear(name));
            true
        }
        Ok(EnvironInput::Set { name, value }) => {
            host.change_environ(item, &mut |env| env.set(name, value.to_vec(), EnvironFlags::empty()));
            true
        }
    }
}

/// Binds a key from "key command" in the table of `item`.
pub fn add_key(host: &mut dyn CustomizeHost, item: &Item, text: Option<&[u8]>) -> bool {
    let Some(s) = given(text) else {
        return false;
    };
    let Some((name, command)) = customize_input::first_word_and_rest(s) else {
        return fail(host, "Key binding must be key command");
    };
    let Some(key) = host.lookup_key(name) else {
        return fail(host, &format!("Unknown key: {}", String::from_utf8_lossy(name)));
    };
    match host.add_key(&item.table, key, command) {
        Ok(()) => true,
        Err(err) => fail(host, &err),
    }
}

/// Moves the array item of `item` to the key in the answer, unless an
/// item is there already.
pub fn set_array_key(host: &mut dyn CustomizeHost, item: &Item, text: Option<&[u8]>) -> bool {
    let Some(s) = given(text) else {
        return false;
    };
    let Some(key) = &item.array_key else {
        return false;
    };
    let Some(tree) = item.tree.filter(|_| host.item_live(item)) else {
        return false;
    };
    let name = item.name.as_str();
    let Some(view) = host.options().get(tree, name) else {
        return false;
    };
    let new_key = match ArrayKey::parse(&String::from_utf8_lossy(s)) {
        Ok(new_key) => new_key,
        Err(err) => return fail(host, &err.to_string()),
    };
    if view.items.iter().any(|(k, _)| *k == new_key) {
        return false;
    }
    let value = view.value_for(Some(key));
    if let Err(err) = host.options().array_set(tree, name, &new_key, &value, false) {
        return fail(host, &err);
    }
    _ = host.options().remove_or_default(tree, name, Some(key));
    host.push_changes(name);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_::options_access::{OptionTree, OptionView, TestOptions};
    use crate::window_customize::state::Scope;

    /// A binding: table, key, command and note.
    type Binding = (Vec<u8>, key_code, Vec<u8>, Vec<u8>);

    /// A host over maps: options in `TestOptions`, bindings as (table,
    /// key, command, note), one environment, and logs of what was asked.
    #[derive(Default)]
    struct Host {
        options: TestOptions,
        gone: bool,
        keys: Vec<Binding>,
        environ: Environ,
        errors: Vec<String>,
        pushed: Vec<String>,
        hooks: Vec<String>,
    }

    impl CustomizeHost for Host {
        fn options(&mut self) -> &mut dyn OptionAccess {
            &mut self.options
        }
        fn item_live(&self, _item: &Item) -> bool {
            !self.gone
        }
        fn key_bound(&self, table: &[u8], key: key_code) -> bool {
            self.keys.iter().any(|k| k.0 == table && k.1 == key)
        }
        fn lookup_key(&self, name: &[u8]) -> Option<key_code> {
            (name.len() == 1).then(|| key_code::from(name[0]))
        }
        fn set_key_commands(&mut self, table: &[u8], key: key_code, command: &[u8]) -> Result<(), String> {
            if command.starts_with(b"bad") {
                return Err("unknown command: bad".into());
            }
            let k = self.keys.iter_mut().find(|k| k.0 == table && k.1 == key).expect("bound");
            k.2 = command.to_vec();
            Ok(())
        }
        fn set_key_note(&mut self, table: &[u8], key: key_code, note: &[u8]) {
            let k = self.keys.iter_mut().find(|k| k.0 == table && k.1 == key).expect("bound");
            k.3 = note.to_vec();
        }
        fn add_key(&mut self, table: &[u8], key: key_code, command: &[u8]) -> Result<(), String> {
            self.keys.push((table.to_vec(), key, command.to_vec(), Vec::new()));
            Ok(())
        }
        fn change_environ(&mut self, _item: &Item, f: &mut dyn FnMut(&mut Environ)) {
            f(&mut self.environ);
        }
        fn error(&mut self, message: &str) {
            self.errors.push(message.to_string());
        }
        fn push_changes(&mut self, name: &str) {
            self.pushed.push(name.to_string());
        }
        fn add_hook_event(&mut self, name: &str) {
            self.hooks.push(name.to_string());
        }
    }

    fn array(name: &str, items: &[(u32, &str)]) -> OptionView {
        OptionView {
            name: name.to_string(),
            array: true,
            items: items.iter().map(|(k, v)| (ArrayKey::Number(*k), v.as_bytes().to_vec())).collect(),
            ..OptionView::default()
        }
    }

    fn plain(name: &str, value: &str) -> OptionView {
        OptionView {
            name: name.to_string(),
            value: value.as_bytes().to_vec(),
            ..OptionView::default()
        }
    }

    fn option(name: &str, key: Option<u32>) -> Item {
        Item::option(Scope::Server, Listed::Options, Some(OptionTree::Server), name, key.map(ArrayKey::Number))
    }

    #[test]
    fn an_option_is_set_from_the_answer() {
        let mut h = Host {
            options: TestOptions::default().with(OptionTree::Server, plain("escape-time", "10")),
            ..Host::default()
        };
        assert!(set_option(&mut h, &option("escape-time", None), Some(b"20")));
        assert_eq!(h.options.changes, ["Server escape-time = 20"]);
        assert_eq!(h.pushed, ["escape-time"]);
    }

    #[test]
    fn an_empty_answer_or_a_gone_target_changes_nothing() {
        let mut h = Host {
            options: TestOptions::default().with(OptionTree::Server, plain("escape-time", "10")),
            ..Host::default()
        };
        assert!(!set_option(&mut h, &option("escape-time", None), Some(b"")));
        assert!(!set_option(&mut h, &option("escape-time", None), None));
        h.gone = true;
        assert!(!set_option(&mut h, &option("escape-time", None), Some(b"1")));
        assert!(h.options.changes.is_empty() && h.pushed.is_empty());
    }

    #[test]
    fn a_new_array_item_goes_at_the_first_free_number() {
        let mut h = Host {
            options: TestOptions::default().with(OptionTree::Server, array("command-alias", &[(0, "a"), (2, "c")])),
            ..Host::default()
        };
        assert!(set_option(&mut h, &option("command-alias", None), Some(b"b")));
        assert!(set_option(&mut h, &option("command-alias", Some(2)), Some(b"C")));
        assert_eq!(h.options.changes, ["Server command-alias[1] = b", "Server command-alias[2] = C"]);
    }

    #[test]
    fn an_error_starts_with_an_upper_case_letter() {
        let mut h = Host {
            options: TestOptions::default().with(OptionTree::Server, plain("escape-time", "10")),
            ..Host::default()
        };
        h.options.fail = Some("value is invalid: x".into());
        assert!(!set_option(&mut h, &option("escape-time", None), Some(b"x")));
        assert_eq!(h.errors, ["Value is invalid: x"]);
        assert!(h.pushed.is_empty());
    }

    #[test]
    fn a_user_hook_registers_its_event() {
        let mut h = Host::default();
        let hook = |name| Item::option(Scope::Server, Listed::Hooks, Some(OptionTree::Server), name, None);
        assert!(add_option(&mut h, &hook(""), Some(b"@my-hook display hi")));
        assert_eq!(h.options.changes, ["Server @my-hook = display hi"]);
        assert_eq!(h.hooks, ["@my-hook"]);
        h.options = h.options.with(OptionTree::Server, plain("@my-hook", ""));
        assert!(set_option(&mut h, &hook("@my-hook"), Some(b"x")));
        assert_eq!(h.hooks, ["@my-hook", "@my-hook"]);
    }

    #[test]
    fn a_new_user_option_needs_an_at_and_a_value() {
        let mut h = Host::default();
        let item = option("", None);
        assert!(!add_option(&mut h, &item, Some(b"@lonely")));
        assert!(!add_option(&mut h, &item, Some(b"status on")));
        let hook = Item::option(Scope::Server, Listed::Hooks, Some(OptionTree::Server), "", None);
        assert!(!add_option(&mut h, &hook, Some(b"x y")));
        assert_eq!(
            h.errors,
            ["User option must be @name value", "User option name must start with @", "User hook name must start with @"]
        );
    }

    #[test]
    fn an_array_item_moves_unless_the_key_is_taken() {
        let mut h = Host {
            options: TestOptions::default().with(OptionTree::Server, array("command-alias", &[(0, "a"), (1, "b")])),
            ..Host::default()
        };
        assert!(!set_array_key(&mut h, &option("command-alias", Some(0)), Some(b"1")));
        assert!(set_array_key(&mut h, &option("command-alias", Some(0)), Some(b"5")));
        assert_eq!(h.options.changes, ["Server command-alias[5] = a", "Server command-alias[0] unset"]);
        assert!(!set_array_key(&mut h, &option("command-alias", Some(1)), Some(b"99999999999")));
        assert_eq!(h.errors.len(), 1);
    }

    #[test]
    fn a_key_s_command_and_note_are_set() {
        let mut h = Host::default();
        h.keys.push((b"root".to_vec(), key_code::from(b'a'), b"old".to_vec(), Vec::new()));
        let item = Item::key(b"root", key_code::from(b'a'), "a".into());
        assert!(set_command(&mut h, &item, Some(b"new")));
        assert!(set_note(&mut h, &item, Some(b"a note")));
        assert!(!set_command(&mut h, &item, Some(b"bad")));
        assert_eq!(h.keys[0].2, b"new");
        assert_eq!(h.keys[0].3, b"a note");
        assert_eq!(h.errors, ["Unknown command: bad"]);
        let unbound = Item::key(b"root", key_code::from(b'b'), "b".into());
        assert!(!set_command(&mut h, &unbound, Some(b"new")));
    }

    #[test]
    fn a_key_is_added_from_key_and_command() {
        let mut h = Host::default();
        let item = Item::key(b"root", 0, String::new());
        assert!(add_key(&mut h, &item, Some(b"x new-window")));
        assert!(!add_key(&mut h, &item, Some(b"x")));
        assert!(!add_key(&mut h, &item, Some(b"long-name new-window")));
        assert_eq!(h.keys, [(b"root".to_vec(), key_code::from(b'x'), b"new-window".to_vec(), Vec::new())]);
        assert_eq!(h.errors, ["Key binding must be key command", "Unknown key: long-name"]);
    }

    #[test]
    fn a_variable_keeps_its_flags_and_may_be_empty() {
        let mut h = Host::default();
        h.environ.set(b"SECRET", b"x".to_vec(), EnvironFlags::HIDDEN);
        let item = Item::environment(Scope::GlobalEnvironment, None, b"SECRET", false);
        assert!(set_environment(&mut h, &item, Some(b"")));
        assert_eq!(h.environ.value(b"SECRET"), Some(&b""[..]));
        assert!(h.environ.find(b"SECRET").is_some_and(EnvironEntry::is_hidden));
        // Gone since the prompt opened: the flags it had then.
        let item = Item::environment(Scope::GlobalEnvironment, None, b"GONE", true);
        assert!(set_environment(&mut h, &item, Some(b"y")));
        assert!(h.environ.find(b"GONE").is_some_and(EnvironEntry::is_hidden));
    }

    #[test]
    fn variables_are_added_and_cleared() {
        let mut h = Host::default();
        let item = Item::environment(Scope::GlobalEnvironment, None, b"", false);
        assert!(add_environment(&mut h, &item, Some(b"A=1")));
        assert_eq!(h.environ.value(b"A"), Some(&b"1"[..]));
        assert!(add_environment(&mut h, &item, Some(b"-A")));
        assert_eq!(h.environ.value(b"A"), None);
        assert!(h.environ.find(b"A").is_some());
        assert!(!add_environment(&mut h, &item, Some(b"")));
    }
}
