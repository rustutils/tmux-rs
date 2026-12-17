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

use super::state::{Change, Item, Listed, Scope};
use crate::cmd::options_access::OptionAccess;
use crate::environ::{Environ, EnvironEntry, EnvironFlags};
use crate::keys::codes::KeyCode;
use crate::modes::customize::input;
use crate::modes::customize::input::EnvironInput;
use crate::options::options_match;
use crate::options::store::ArrayKey;

/// What the answers ask of the server.
pub trait CustomizeHost {
    /// The option trees.
    fn options(&mut self) -> &mut dyn OptionAccess;

    /// Whether `item` is still about the mode's target.
    fn item_live(&self, item: &Item) -> bool;

    /// The binding of `key` in `table`, None when it is not bound.
    fn binding(&self, table: &[u8], key: KeyCode) -> Option<BindingView>;

    /// Sets whether `key` in `table` repeats.
    fn set_key_repeat(&mut self, table: &[u8], key: KeyCode, repeat: bool);

    /// How a line of `scope` names the mode's target ("session 0",
    /// "pane 1"), empty for a global scope.
    fn scope_text(&self, scope: Scope) -> String;

    /// The key a name stands for, None for no key or an unknown one.
    fn lookup_key(&self, name: &[u8]) -> Option<KeyCode>;

    /// Binds `key` in `table` to the commands parsed from `command`,
    /// keeping its note and repeat flag (`key_bindings_set_commands`).
    /// The error is the parser's.
    fn set_key_commands(&mut self, table: &[u8], key: KeyCode, command: &[u8]) -> Result<(), String>;

    /// Sets the note of `key` in `table`; None removes it.
    fn set_key_note(&mut self, table: &[u8], key: KeyCode, note: Option<&[u8]>);

    /// Binds `key` in `table` to the commands parsed from `command`, as
    /// a new binding without a note. The error is the parser's.
    fn add_key(&mut self, table: &[u8], key: KeyCode, command: &[u8]) -> Result<(), String>;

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

    /// Removes the binding of `key` in `table`.
    fn unset_key(&mut self, table: &[u8], key: KeyCode);

    /// Whether `key` in `table` has a default binding, and if so whether
    /// the binding is that default itself (`Some(true)`).
    fn key_is_default(&self, table: &[u8], key: KeyCode) -> Option<bool>;

    /// Puts the default binding of `key` in `table` back, or removes the
    /// binding when there is no default.
    fn reset_key(&mut self, table: &[u8], key: KeyCode);

    /// The variable of `item` in its environment: its value (None when
    /// it is removed) and whether it is hidden. None when it is not
    /// there.
    fn environ_entry(&self, item: &Item) -> Option<(Option<Vec<u8>>, bool)>;
}

/// A key binding as the prompts start from it.
pub struct BindingView {
    /// The commands as list-keys prints them.
    pub command: Vec<u8>,
    pub note: Option<Vec<u8>>,
    pub repeat: bool,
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
    match option_value(host, item, s) {
        Ok(done) => done,
        Err(err) => fail(host, &err),
    }
}

/// Sets the option of `item` to `s` (`window_customize_set_option_value`):
/// false when the option or the target has gone, the error when the
/// value is not one.
pub(super) fn option_value(host: &mut dyn CustomizeHost, item: &Item, s: &[u8]) -> Result<bool, String> {
    let Some(tree) = item.tree.filter(|_| host.item_live(item)) else {
        return Ok(false);
    };
    let name = item.name.as_str();
    // 3.8 looks the option up in the item's tree and its parents.
    let Some(view) = host.options().get(tree, name) else {
        return Ok(false);
    };
    if view.array {
        let key = item.array_key.clone().unwrap_or_else(|| {
            let free = (0..u32::MAX).find(|&i| !view.items.iter().any(|(k, _)| *k == ArrayKey::Number(i)));
            ArrayKey::Number(free.unwrap_or(u32::MAX))
        });
        host.options().array_set(tree, name, &key, s, false)?;
    } else {
        host.options().set_from_string(tree, name, Some(s), false)?;
    }
    if item.option_type == Listed::Hooks && name.starts_with('@') {
        host.add_hook_event(name);
    }
    host.push_changes(name);
    Ok(true)
}

/// Binds the key of `item` to the commands in the answer.
pub fn set_command(host: &mut dyn CustomizeHost, item: &Item, text: Option<&[u8]>) -> bool {
    let Some(s) = given(text) else {
        return false;
    };
    match command_value(host, item, s) {
        Ok(done) => done,
        Err(err) => fail(host, &err),
    }
}

/// Binds the key of `item` to the commands in `s`
/// (`window_customize_set_command_value`): false when the binding has
/// gone, the parser's error when they do not parse.
pub(super) fn command_value(host: &mut dyn CustomizeHost, item: &Item, s: &[u8]) -> Result<bool, String> {
    if host.binding(&item.table, item.key).is_none() {
        return Ok(false);
    }
    host.set_key_commands(&item.table, item.key, s)?;
    Ok(true)
}

/// Sets the note of the key of `item` to the answer.
pub fn set_note(host: &mut dyn CustomizeHost, item: &Item, text: Option<&[u8]>) -> bool {
    let Some(s) = given(text) else {
        return false;
    };
    if !host.binding(&item.table, item.key).is_some() {
        return false;
    }
    host.set_key_note(&item.table, item.key, Some(s));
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
    let Some((name, value)) = input::first_word_and_rest(s) else {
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
    match input::parse_environ(s) {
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
    let Some((name, command)) = input::first_word_and_rest(s) else {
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

/// Unsets or resets `item` (u, d and their tagged forms), and returns
/// whether the cursor moves up first because the line goes away. `current`
/// says whether `item` is on the current line. An option's changes are
/// pushed after.
pub fn change(host: &mut dyn CustomizeHost, item: &Item, change: Change, current: bool) -> bool {
    let up = match change {
        Change::Unset if item.is_key() => unset_key(host, item, current),
        Change::Unset if item.is_environment() => unset_environment(host, item, current),
        Change::Unset => unset_option(host, item, current),
        Change::Reset if item.is_key() => reset_key(host, item, current),
        Change::Reset if item.is_environment() => false,
        Change::Reset => {
            reset_option(host, item);
            false
        }
    };
    if !item.is_key() && !item.is_environment() {
        host.push_changes(&item.name);
    }
    up
}

/// Unsets an option in its tree, or an array item. An array item's line
/// goes away.
fn unset_option(host: &mut dyn CustomizeHost, item: &Item, current: bool) -> bool {
    let Some(tree) = item.tree.filter(|_| host.item_live(item)) else {
        return false;
    };
    if host.options().get(tree, &item.name).is_none() {
        return false;
    }
    let key = item.array_key.as_ref();
    _ = host.options().remove_or_default(tree, &item.name, key);
    key.is_some() && current
}

/// Unsets an option in its tree and every tree above it, which puts the
/// global one back to its default. Not for an array item.
fn reset_option(host: &mut dyn CustomizeHost, item: &Item) {
    let Some(tree) = item.tree.filter(|_| host.item_live(item)) else {
        return;
    };
    if item.array_key.is_some() {
        return;
    }
    let mut t = Some(tree);
    while let Some(tree) = t {
        _ = host.options().remove_or_default(tree, &item.name, None);
        t = host.options().parent(tree);
    }
}

fn unset_key(host: &mut dyn CustomizeHost, item: &Item, current: bool) -> bool {
    if !host.binding(&item.table, item.key).is_some() {
        return false;
    }
    host.unset_key(&item.table, item.key);
    current
}

/// Puts a key's default binding back. A key without one goes away.
fn reset_key(host: &mut dyn CustomizeHost, item: &Item, current: bool) -> bool {
    if !host.binding(&item.table, item.key).is_some() {
        return false;
    }
    let default = host.key_is_default(&item.table, item.key);
    if default == Some(true) {
        return false;
    }
    host.reset_key(&item.table, item.key);
    default.is_none() && current
}

fn unset_environment(host: &mut dyn CustomizeHost, item: &Item, current: bool) -> bool {
    if !host.item_live(item) || host.environ_entry(item).is_none() {
        return false;
    }
    host.change_environ(item, &mut |env| env.unset(&item.environ_name));
    current
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::cmd::options_access::{OptionTree, OptionView, TestOptions};

    /// A binding: table, key, command and note.
    pub(in crate::modes::customize) type Binding = (Vec<u8>, KeyCode, Vec<u8>, Vec<u8>);

    /// A host over maps: options in `TestOptions`, bindings as (table,
    /// key, command, note), one environment, and logs of what was asked.
    #[derive(Default)]
    pub(in crate::modes::customize) struct Host {
        pub(in crate::modes::customize) options: TestOptions,
        pub(in crate::modes::customize) gone: bool,
        pub(in crate::modes::customize) keys: Vec<Binding>,
        pub(in crate::modes::customize) environ: Environ,
        pub(in crate::modes::customize) errors: Vec<String>,
        pub(in crate::modes::customize) pushed: Vec<String>,
        pub(in crate::modes::customize) hooks: Vec<String>,
        /// Default bindings: table, key and whether the binding is it.
        pub(in crate::modes::customize) defaults: Vec<(Vec<u8>, KeyCode, bool)>,
        pub(in crate::modes::customize) reset: Vec<KeyCode>,
        pub(in crate::modes::customize) repeating: Vec<KeyCode>,
    }

    impl CustomizeHost for Host {
        fn options(&mut self) -> &mut dyn OptionAccess {
            &mut self.options
        }
        fn item_live(&self, _item: &Item) -> bool {
            !self.gone
        }
        fn binding(&self, table: &[u8], key: KeyCode) -> Option<BindingView> {
            self.keys.iter().find(|k| k.0 == table && k.1 == key).map(|k| BindingView {
                command: k.2.clone(),
                note: (!k.3.is_empty()).then(|| k.3.clone()),
                repeat: self.repeating.contains(&key),
            })
        }
        fn set_key_repeat(&mut self, _table: &[u8], key: KeyCode, repeat: bool) {
            self.repeating.retain(|&k| k != key);
            if repeat {
                self.repeating.push(key);
            }
        }
        fn scope_text(&self, scope: Scope) -> String {
            match scope {
                Scope::Session | Scope::SessionEnvironment => "session s".into(),
                Scope::Window => "window 0".into(),
                Scope::Pane => "pane 0".into(),
                _ => String::new(),
            }
        }
        fn lookup_key(&self, name: &[u8]) -> Option<KeyCode> {
            (name.len() == 1).then(|| KeyCode::from(name[0]))
        }
        fn set_key_commands(&mut self, table: &[u8], key: KeyCode, command: &[u8]) -> Result<(), String> {
            if command.starts_with(b"bad") {
                return Err("unknown command: bad".into());
            }
            let k = self.keys.iter_mut().find(|k| k.0 == table && k.1 == key).expect("bound");
            k.2 = command.to_vec();
            Ok(())
        }
        fn set_key_note(&mut self, table: &[u8], key: KeyCode, note: Option<&[u8]>) {
            let k = self.keys.iter_mut().find(|k| k.0 == table && k.1 == key).expect("bound");
            k.3 = note.unwrap_or_default().to_vec();
        }
        fn add_key(&mut self, table: &[u8], key: KeyCode, command: &[u8]) -> Result<(), String> {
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
        fn unset_key(&mut self, table: &[u8], key: KeyCode) {
            self.keys.retain(|k| !(k.0 == table && k.1 == key));
        }
        fn key_is_default(&self, table: &[u8], key: KeyCode) -> Option<bool> {
            self.defaults.iter().find(|d| d.0 == table && d.1 == key).map(|d| d.2)
        }
        fn reset_key(&mut self, table: &[u8], key: KeyCode) {
            self.reset.push(key);
            if self.key_is_default(table, key).is_none() {
                self.unset_key(table, key);
            }
        }
        fn environ_entry(&self, item: &Item) -> Option<(Option<Vec<u8>>, bool)> {
            self.environ.find(&item.environ_name).map(|e| (e.value().map(<[u8]>::to_vec), e.is_hidden()))
        }
    }

    pub(in crate::modes::customize) fn array(name: &str, items: &[(u32, &str)]) -> OptionView {
        OptionView {
            name: name.to_string(),
            array: true,
            items: items.iter().map(|(k, v)| (ArrayKey::Number(*k), v.as_bytes().to_vec())).collect(),
            ..OptionView::default()
        }
    }

    pub(in crate::modes::customize) fn plain(name: &str, value: &str) -> OptionView {
        OptionView {
            name: name.to_string(),
            value: value.as_bytes().to_vec(),
            ..OptionView::default()
        }
    }

    pub(in crate::modes::customize) fn option(name: &str, key: Option<u32>) -> Item {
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
        h.keys.push((b"root".to_vec(), KeyCode::from(b'a'), b"old".to_vec(), Vec::new()));
        let item = Item::key(b"root", KeyCode::from(b'a'), "a".into());
        assert!(set_command(&mut h, &item, Some(b"new")));
        assert!(set_note(&mut h, &item, Some(b"a note")));
        assert!(!set_command(&mut h, &item, Some(b"bad")));
        assert_eq!(h.keys[0].2, b"new");
        assert_eq!(h.keys[0].3, b"a note");
        assert_eq!(h.errors, ["Unknown command: bad"]);
        let unbound = Item::key(b"root", KeyCode::from(b'b'), "b".into());
        assert!(!set_command(&mut h, &unbound, Some(b"new")));
    }

    #[test]
    fn a_key_is_added_from_key_and_command() {
        let mut h = Host::default();
        let item = Item::key(b"root", 0, String::new());
        assert!(add_key(&mut h, &item, Some(b"x new-window")));
        assert!(!add_key(&mut h, &item, Some(b"x")));
        assert!(!add_key(&mut h, &item, Some(b"long-name new-window")));
        assert_eq!(h.keys, [(b"root".to_vec(), KeyCode::from(b'x'), b"new-window".to_vec(), Vec::new())]);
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

    #[test]
    fn unsetting_an_array_item_moves_up_from_its_line() {
        let mut h = Host {
            options: TestOptions::default().with(OptionTree::Server, array("command-alias", &[(0, "a"), (1, "b")])),
            ..Host::default()
        };
        assert!(change(&mut h, &option("command-alias", Some(1)), Change::Unset, true));
        assert!(!change(&mut h, &option("command-alias", Some(0)), Change::Unset, false));
        assert!(!change(&mut h, &option("command-alias", None), Change::Unset, true));
        assert_eq!(
            h.options.changes,
            ["Server command-alias[1] unset", "Server command-alias[0] unset", "Server command-alias unset"]
        );
        assert_eq!(h.pushed, ["command-alias"; 3]);
    }

    #[test]
    fn resetting_an_option_unsets_it_in_every_tree_above() {
        let pane = OptionTree::Pane(crate::window::PaneId(1));
        let window = OptionTree::Window(crate::window::WindowId(1));
        let mut options = TestOptions::default()
            .with(pane, plain("remain-on-exit", "on"))
            .with(window, plain("remain-on-exit", "off"))
            .with(OptionTree::GlobalWindow, plain("remain-on-exit", "on"));
        options.pane_windows.push((crate::window::PaneId(1), crate::window::WindowId(1)));
        let mut h = Host { options, ..Host::default() };
        let item = Item::option(Scope::Pane, Listed::Options, Some(pane), "remain-on-exit", None);
        assert!(!change(&mut h, &item, Change::Reset, true));
        assert_eq!(
            h.options.changes,
            ["Pane(PaneId(1)) remain-on-exit unset", "Window(WindowId(1)) remain-on-exit unset", "GlobalWindow remain-on-exit unset"]
        );
        // Not for an array item, nor for a target that has gone.
        let mut h = Host::default();
        assert!(!change(&mut h, &option("command-alias", Some(0)), Change::Reset, true));
        h.gone = true;
        assert!(!change(&mut h, &option("escape-time", None), Change::Reset, true));
        assert!(h.options.changes.is_empty());
    }

    #[test]
    fn a_key_goes_unless_it_has_a_default() {
        let a = KeyCode::from(b'a');
        let b = KeyCode::from(b'b');
        let c = KeyCode::from(b'c');
        let mut h = Host {
            keys: vec![
                (b"t".to_vec(), a, Vec::new(), Vec::new()),
                (b"t".to_vec(), b, Vec::new(), Vec::new()),
                (b"t".to_vec(), c, Vec::new(), Vec::new()),
            ],
            defaults: vec![(b"t".to_vec(), a, true), (b"t".to_vec(), b, false)],
            ..Host::default()
        };
        let key = |k| Item::key(b"t", k, String::new());
        // The default itself: nothing to do.
        assert!(!change(&mut h, &key(a), Change::Reset, true));
        // Another binding with a default: put back, the line stays.
        assert!(!change(&mut h, &key(b), Change::Reset, true));
        // No default: the binding goes, and with it the line.
        assert!(change(&mut h, &key(c), Change::Reset, true));
        assert_eq!(h.reset, [b, c]);
        assert!(change(&mut h, &key(a), Change::Unset, true));
        assert!(!change(&mut h, &key(a), Change::Unset, true));
        assert_eq!(h.keys.len(), 1);
        assert!(h.pushed.is_empty());
    }

    #[test]
    fn a_variable_is_unset_and_never_reset() {
        let mut h = Host::default();
        h.environ.set(b"A", b"1".to_vec(), EnvironFlags::empty());
        let item = Item::environment(Scope::GlobalEnvironment, None, b"A", false);
        assert!(!change(&mut h, &item, Change::Reset, true));
        assert!(h.environ.find(b"A").is_some());
        assert!(change(&mut h, &item, Change::Unset, true));
        assert!(h.environ.find(b"A").is_none());
        assert!(!change(&mut h, &item, Change::Unset, true));
    }
}
