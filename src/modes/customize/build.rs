//! What customize mode lists (3.8's `window_customize_build`): the
//! option and hook categories, the environments and the key tables, as
//! lines of a [`ModeTree`].
//!
//! The server is reached through a [`BuildHost`], which answers with
//! plain values (an option as an [`OptionLine`], a binding as a
//! [`BindingLine`]) and holds the format tree the lines are expanded in.
//! Variables are added to that tree as 3.8 adds them, so one left from
//! a line before stays for the next (a key without a note shows the note
//! of the key before it, an array keeps the value of the option before
//! it).

#![forbid(unsafe_code)]

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use super::state::{Customize, Item, Listed, Scope, Target};
use crate::cmd::options_access::OptionTree;
use crate::environ::Environ;
use crate::keys::codes::KeyCode;
use crate::modes::customize::preview::OptionKind;
use crate::modes::mode_tree::{ModeTree, TreeItemId};
use crate::options::store::{
    ArrayKey, OPTIONS_TABLE_SERVER, OPTIONS_TABLE_SESSION, OPTIONS_TABLE_WINDOW,
};

/// The mode's tree: a category's line has no item.
pub type Tree = ModeTree<Option<Item>>;

/// An option as the build sees it.
#[derive(Clone, Debug, Default)]
pub struct OptionLine {
    pub name: String,
    /// The option's place in the table, None for a user option.
    pub table_index: Option<usize>,
    /// Tells a user option apart from every other while the tree is
    /// built again (3.8 tags with the entry's address).
    pub address: u64,
    /// How far up from the tree asked the option was found: 0 in the
    /// tree itself, 1 in its parent and so on.
    pub depth: usize,
    pub kind: OptionKind,
    pub array: bool,
    pub unit: Option<&'static str>,
    /// The monitor as set-hook -B takes it, for an option with one.
    pub monitor: Option<String>,
    /// The value as text (`options_to_string` without a key).
    pub value: Vec<u8>,
    /// Whether it differs from the default.
    pub changed: bool,
    /// An array's items: key, value and whether it differs from the
    /// default.
    pub items: Vec<(ArrayKey, Vec<u8>, bool)>,
}

/// A key binding as the build sees it.
#[derive(Clone, Debug, Default)]
pub struct BindingLine {
    pub key: KeyCode,
    /// The key's name.
    pub name: String,
    pub note: Option<Vec<u8>>,
    pub repeat: bool,
    /// Kept by changes in place, new for a new binding (3.8 tags with
    /// the binding's address).
    pub serial: u64,
    /// The commands as list-keys prints them.
    pub command: String,
    /// Whether it differs from the table's default binding.
    pub changed: bool,
}

/// What the build asks of the server.
pub trait BuildHost {
    /// The names of the options set in `tree`, in the tree's order.
    fn names(&self, tree: OptionTree) -> Vec<String>;

    /// Option `name` in `tree` or the nearest parent that has it.
    fn lookup(&self, tree: OptionTree, name: &str) -> Option<OptionLine>;

    /// How a line of `scope` names the target ("session 0", "pane 1"),
    /// empty for a global scope.
    fn scope_text(&self, scope: Scope) -> String;

    /// The global environment, or with a session that session's.
    fn environ(&self, scope: Scope) -> Option<Environ>;

    /// The names of the key tables, in order.
    fn tables(&self) -> Vec<Vec<u8>>;

    /// The bindings of `table`, in order.
    fn bindings(&self, table: &[u8]) -> Vec<BindingLine>;

    /// Starts a new format tree for the target.
    fn start_formats(&mut self);

    /// Adds a variable to the format tree.
    fn add(&mut self, name: &str, value: &[u8]);

    /// Expands `template` in the format tree, up to the first NUL byte
    /// (3.8 has the result as a C string).
    fn expand(&mut self, template: &[u8]) -> Vec<u8>;
}

/// The tag of an option's line or of one of an array's items, the same
/// each time the tree is built. Numeric keys go in the low bits, named
/// keys are hashed.
fn option_tag(o: &OptionLine, key: Option<&ArrayKey>) -> u64 {
    let Some(offset) = o.table_index else {
        return o.address;
    };
    let offset = offset as u64;
    match key {
        None => (2u64 << 62) | (offset << 32) | 1,
        Some(ArrayKey::Number(n)) => (2u64 << 62) | (offset << 32) | ((u64::from(*n) + 1) << 1) | 1,
        Some(ArrayKey::Name(name)) => (3u64 << 62) | (offset << 32) | (hash(name) & 0xffff_ffff),
    }
}

/// The tag of a variable's line: its name hashed, with the scope. Bit 56
/// is never set in an option's tag.
fn environ_tag(global: bool, name: &[u8]) -> u64 {
    (2u64 << 62) | (1 << 56) | (u64::from(global) << 55) | (hash(name) & 0xffff_ffff)
}

fn hash(value: &(impl Hash + ?Sized)) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// 0 or 1 as a format value.
fn flag(b: bool) -> &'static [u8] {
    if b { b"1" } else { b"0" }
}

/// One build of the tree.
struct Build<'a> {
    tree: &'a mut Tree,
    state: &'a Customize,
    target: Target,
    filter: Option<&'a [u8]>,
    host: &'a mut dyn BuildHost,
}

/// A category of options: the scope and tree each level is found in,
/// from the global tree down.
struct Category<'a> {
    title: &'a str,
    tag: u64,
    levels: [(Scope, Option<OptionTree>); 3],
    listed: Listed,
}

impl Build<'_> {
    /// Whether the filter passes the variables added so far.
    fn passes(&mut self) -> bool {
        let Some(filter) = self.filter else {
            return true;
        };
        // As format_true: not empty and not "0".
        let expanded = self.host.expand(filter);
        !expanded.is_empty() && expanded != b"0"
    }

    fn template(&mut self) -> Vec<u8> {
        self.host.expand(&self.state.format)
    }

    /// The scope of an option found `depth` up from the most specific
    /// tree of a category (3.8 compares the entry's owner with each).
    fn scope_of(c: &Category<'_>, from: usize, depth: usize) -> Scope {
        match from.checked_sub(depth) {
            Some(level) if level > 0 && c.levels[level].1.is_some() => c.levels[level].0,
            _ => c.levels[0].0,
        }
    }

    fn options(&mut self, c: &Category<'_>) {
        let top = self.tree.add(None, None, c.tag, c.title, None, Some(false));
        self.tree.item_mut(top).no_tag = true;

        // The options come from the global tree, their values from the
        // most specific tree that has them. Any tree can have user
        // options, so those are listed from all of them.
        let trees: Vec<(usize, OptionTree)> =
            c.levels.iter().enumerate().filter_map(|(i, (_, t))| t.map(|t| (i, t))).collect();
        let mut user: Vec<String> = Vec::new();
        for (_, tree) in &trees {
            for name in self.host.names(*tree) {
                if name.starts_with('@') && !user.contains(&name) {
                    user.push(name);
                }
            }
        }
        let mut count = 0;
        // Each user option is looked up from the most specific tree
        // down, starting afresh for each name (3.8).
        for name in user {
            let found = trees
                .iter()
                .rev()
                .find_map(|(level, tree)| self.host.lookup(*tree, &name).map(|o| (*level, o)));
            if let Some((from, o)) = found {
                let scope = Self::scope_of(c, from, o.depth);
                count += self.option(top, scope, &o, c.listed);
            }
        }
        let (most, most_tree) = *trees.last().expect("a global tree");
        for name in self.host.names(trees[0].1) {
            if name.starts_with('@') {
                continue;
            }
            let Some(o) = self.host.lookup(most_tree, &name) else {
                continue;
            };
            let scope = Self::scope_of(c, most, o.depth);
            count += self.option(top, scope, &o, c.listed);
        }
        if self.state.hide_default && count == 0 {
            self.tree.remove(top);
        }
    }

    /// An option's line and its array's lines, returning how many it
    /// added.
    fn option(&mut self, top: TreeItemId, scope: Scope, o: &OptionLine, listed: Listed) -> u32 {
        if o.kind.is_hook() != (listed == Listed::Hooks) {
            return 0;
        }
        let global = matches!(scope, Scope::Server | Scope::GlobalSession | Scope::GlobalWindow);
        if self.state.hide_global && global {
            return 0;
        }
        if self.state.hide_default && !o.changed {
            return 0;
        }

        let h = &mut *self.host;
        h.add("option_name", o.name.as_bytes());
        h.add("option_is_global", flag(global));
        h.add("option_is_array", flag(o.array));
        h.add("option_is_hook", flag(o.kind == OptionKind::Hook));
        h.add("option_is_monitor", flag(o.kind == OptionKind::Monitor));
        let text = h.scope_text(scope);
        h.add("option_scope", text.as_bytes());
        h.add("option_unit", o.unit.unwrap_or_default().as_bytes());
        h.add("option_monitor", o.monitor.as_deref().unwrap_or_default().as_bytes());
        if !o.array {
            h.add("option_value", &o.value);
        }
        if !self.passes() {
            return 0;
        }

        // The tree the option was found in is the scope's.
        let tree = self.target.tree(scope);
        let item = Item::option(scope, listed, tree, &o.name, None);
        let text = (!o.array).then(|| self.template());
        let line = self.tree.add(Some(top), Some(item), option_tag(o, None), &o.name, text.as_deref(), Some(false));
        if !o.array {
            return 1;
        }

        let mut count = 1;
        for (key, value, changed) in &o.items {
            if self.state.hide_default && !changed {
                continue;
            }
            let name = format!("{}[{key}]", o.name);
            self.host.add("option_name", name.as_bytes());
            self.host.add("option_value", value);
            let item = Item::option(scope, listed, tree, &o.name, Some(key.clone()));
            let text = self.template();
            self.tree.add(Some(line), Some(item), option_tag(o, Some(key)), &name, Some(&text), None);
            count += 1;
        }
        count
    }

    fn environment(&mut self, title: &str, tag: u64, scope: Scope) {
        if self.state.hide_default {
            return;
        }
        let Some(env) = self.host.environ(scope) else {
            return;
        };
        let top = self.tree.add(None, None, tag, title, None, Some(false));
        self.tree.item_mut(top).no_tag = true;

        let global = scope == Scope::GlobalEnvironment;
        let h = &mut *self.host;
        h.add("is_option", b"0");
        h.add("is_key", b"0");
        h.add("is_environment", b"1");
        h.add("environment_is_global", flag(global));
        let text = h.scope_text(scope);
        h.add("environment_scope", text.as_bytes());

        for e in env.iter() {
            let h = &mut *self.host;
            h.add("environment_name", e.name());
            h.add("environment_hidden", flag(e.is_hidden()));
            h.add("environment_removed", flag(e.value().is_none()));
            h.add("environment_value", e.value().unwrap_or_default());
            if !self.passes() {
                continue;
            }
            let session = if global { None } else { self.target.session };
            let item = Item::environment(scope, session, e.name(), e.is_hidden());
            let name = item.name.clone();
            let (line, text) = match e.value() {
                None => (format!("-{name}"), None),
                Some(_) => (name, Some(self.template())),
            };
            self.tree.add(Some(top), Some(item), environ_tag(global, e.name()), &line, text.as_deref(), Some(false));
        }
    }

    /// A key table's category, the `number`th with bindings.
    fn keys(&mut self, table: &[u8], number: u64) {
        let tag = (1u64 << 62) | (number << 54) | 1;
        let title = format!("Key Table - {}", String::from_utf8_lossy(table));
        let top = self.tree.add(None, None, tag, &title, None, Some(false));
        self.tree.item_mut(top).no_tag = true;

        self.host.start_formats();
        self.host.add("is_option", b"0");
        self.host.add("is_key", b"1");
        self.host.add("is_environment", b"0");

        let mut count = 0;
        for bd in self.host.bindings(table) {
            if self.state.hide_default && !bd.changed {
                continue;
            }
            self.host.add("key", bd.name.as_bytes());
            if let Some(note) = &bd.note {
                self.host.add("key_note", note);
            }
            if !self.passes() {
                continue;
            }

            let item = Item::key(table, bd.key, bd.name.clone());
            // The format may expand to bytes that are not UTF-8.
            let name = String::from_utf8_lossy(&self.template()).into_owned();
            let child = self.tree.add(Some(top), Some(item.clone()), (1u64 << 63) | bd.serial, &name, None, Some(false));

            let note = bd.note.as_deref().map(String::from_utf8_lossy);
            let lines = [
                ("Command", 0, Some(bd.command.as_str().into())),
                ("Note", 1, note),
                ("Repeat", 2, Some((if bd.repeat { "on" } else { "off" }).into())),
            ];
            for (name, n, value) in lines {
                let text = match value {
                    Some(value) => format!("#[fg=themelightgrey]#[ignore]{value}"),
                    None => String::new(),
                };
                let tag = tag | (bd.key << 3) | (n << 1) | 1;
                let line = self.tree.add(Some(child), Some(item.clone()), tag, name, Some(text.as_bytes()), None);
                let line = self.tree.item_mut(line);
                line.draw_as_parent = true;
                line.no_tag = true;
            }
            count += 1;
        }
        if self.state.hide_default && count == 0 {
            self.tree.remove(top);
        }
    }
}

/// Builds the mode's lines into `tree` for the target `target`, with
/// the lines `filter` passes (3.8's `window_customize_build`).
pub fn build(
    tree: &mut Tree,
    state: &Customize,
    target: Target,
    filter: Option<&[u8]>,
    host: &mut dyn BuildHost,
) {
    use Listed::{Hooks, Options};
    host.start_formats();
    host.add("is_option", b"1");
    host.add("is_key", b"0");
    host.add("is_environment", b"0");

    let mut b = Build {
        tree,
        state,
        target,
        filter,
        host,
    };
    let none = (Scope::None, None);
    let session = (Scope::Session, target.tree(Scope::Session));
    let window = (Scope::Window, target.tree(Scope::Window));
    let pane = (Scope::Pane, target.tree(Scope::Pane));
    let server = (Scope::Server, Some(OptionTree::Server));
    let global_session = (Scope::GlobalSession, Some(OptionTree::GlobalSession));
    let global_window = (Scope::GlobalWindow, Some(OptionTree::GlobalWindow));
    let server_bits = (OPTIONS_TABLE_SERVER as u64) << 1;
    let session_bits = (OPTIONS_TABLE_SESSION as u64) << 1;
    let window_bits = (OPTIONS_TABLE_WINDOW as u64) << 1;
    let categories = [
        Category { title: "Server Options", tag: (3u64 << 62) | server_bits | 1, levels: [server, none, none], listed: Options },
        Category {
            title: "Session Options",
            tag: (3u64 << 62) | session_bits | 1,
            levels: [global_session, session, none],
            listed: Options,
        },
        Category {
            title: "Window & Pane Options",
            tag: (3u64 << 62) | window_bits | 1,
            levels: [global_window, window, pane],
            listed: Options,
        },
        Category {
            title: "Session Hooks",
            tag: (3u64 << 62) | (1 << 8) | session_bits | 1,
            levels: [global_session, session, none],
            listed: Hooks,
        },
        Category {
            title: "Window & Pane Hooks",
            tag: (3u64 << 62) | (1 << 8) | window_bits | 1,
            levels: [global_window, window, pane],
            listed: Hooks,
        },
    ];
    for c in &categories {
        b.options(c);
    }
    b.environment("Global Environment", (3u64 << 62) | (2 << 8) | 1, Scope::GlobalEnvironment);
    if target.session.is_some() {
        b.environment("Session Environment", (3u64 << 62) | (2 << 8) | 3, Scope::SessionEnvironment);
    }

    let mut number = 0;
    for table in b.host.tables() {
        if !b.host.bindings(&table).is_empty() {
            b.keys(&table, number);
            number += 1;
            if number == 256 {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::environ::EnvironFlags;
    use crate::links::WinlinkId;
    use crate::modes::mode_tree::Preview;
    use crate::sort::SortCriteria;
    use crate::window::{PaneId, WindowId};
    use crate::session::SessionId;

    /// A server of maps. A template or filter expands each `#{name}` to
    /// the variable, or to nothing without one.
    #[derive(Default)]
    struct Host {
        trees: HashMap<OptionTree, Vec<OptionLine>>,
        global: Environ,
        session: Environ,
        tables: Vec<(Vec<u8>, Vec<BindingLine>)>,
        vars: HashMap<String, Vec<u8>>,
    }

    impl Host {
        fn parent(tree: OptionTree) -> Option<OptionTree> {
            match tree {
                OptionTree::Pane(_) => Some(OptionTree::Window(WindowId(1))),
                OptionTree::Window(_) => Some(OptionTree::GlobalWindow),
                OptionTree::Session(_) => Some(OptionTree::GlobalSession),
                _ => None,
            }
        }

        fn with(mut self, tree: OptionTree, o: OptionLine) -> Self {
            self.trees.entry(tree).or_default().push(o);
            self
        }
    }

    impl BuildHost for Host {
        fn names(&self, tree: OptionTree) -> Vec<String> {
            self.trees.get(&tree).map(|v| v.iter().map(|o| o.name.clone()).collect()).unwrap_or_default()
        }
        fn lookup(&self, tree: OptionTree, name: &str) -> Option<OptionLine> {
            let mut t = Some(tree);
            let mut depth = 0;
            while let Some(tree) = t {
                if let Some(o) = self.trees.get(&tree).and_then(|v| v.iter().find(|o| o.name == name)) {
                    return Some(OptionLine { depth, ..o.clone() });
                }
                t = Self::parent(tree);
                depth += 1;
            }
            None
        }
        fn scope_text(&self, scope: Scope) -> String {
            match scope {
                Scope::Session | Scope::SessionEnvironment => "session s".into(),
                Scope::Window => "window 0".into(),
                Scope::Pane => "pane 0".into(),
                _ => String::new(),
            }
        }
        fn environ(&self, scope: Scope) -> Option<Environ> {
            match scope {
                Scope::GlobalEnvironment => Some(self.global.clone()),
                Scope::SessionEnvironment => Some(self.session.clone()),
                _ => None,
            }
        }
        fn tables(&self) -> Vec<Vec<u8>> {
            self.tables.iter().map(|t| t.0.clone()).collect()
        }
        fn bindings(&self, table: &[u8]) -> Vec<BindingLine> {
            self.tables.iter().find(|t| t.0 == table).map(|t| t.1.clone()).unwrap_or_default()
        }
        fn start_formats(&mut self) {
            self.vars.clear();
        }
        fn add(&mut self, name: &str, value: &[u8]) {
            self.vars.insert(name.to_string(), value.to_vec());
        }
        fn expand(&mut self, template: &[u8]) -> Vec<u8> {
            let mut out = Vec::new();
            let mut rest = template;
            while let Some(at) = rest.windows(2).position(|w| w == b"#{") {
                out.extend_from_slice(&rest[..at]);
                let end = rest[at..].iter().position(|&b| b == b'}').expect("closed") + at;
                let name = std::str::from_utf8(&rest[at + 2..end]).unwrap();
                out.extend_from_slice(self.vars.get(name).map_or(&[][..], Vec::as_slice));
                rest = &rest[end + 1..];
            }
            out.extend_from_slice(rest);
            out
        }
    }

    const TARGET: Target = Target {
        session: Some(SessionId(1)),
        winlink: Some(WinlinkId(1)),
        window: Some(WindowId(1)),
        pane: Some(PaneId(1)),
    };

    fn option(name: &str, value: &str) -> OptionLine {
        OptionLine {
            name: name.into(),
            table_index: (!name.starts_with('@')).then_some(name.len()),
            address: 7,
            value: value.into(),
            ..OptionLine::default()
        }
    }

    fn state(template: &str) -> Customize {
        Customize::new(Some(PaneId(1)), TARGET, template.into(), false)
    }

    /// Builds and gives every line as "name = text" with its depth,
    /// leaving out the categories that are empty.
    fn lines(host: &mut Host, state: &Customize, filter: Option<&str>) -> Vec<String> {
        let mut tree = Tree::new(Preview::Off, None, SortCriteria::default());
        tree.begin_build();
        build(&mut tree, state, TARGET, filter.map(str::as_bytes), host);
        tree.end_build();
        tree.walk()
            .into_iter()
            .map(|(depth, id)| {
                let item = tree.item(id);
                let text = item.text.as_deref().map(String::from_utf8_lossy).unwrap_or_default();
                format!("{}{} = {text}", "  ".repeat(depth as usize), item.name)
            })
            .collect()
    }

    fn item_of(host: &mut Host, state: &Customize, name: &str) -> Item {
        let mut tree = Tree::new(Preview::Off, None, SortCriteria::default());
        tree.begin_build();
        build(&mut tree, state, TARGET, None, host);
        tree.end_build();
        let id = tree.walk().into_iter().map(|(_, id)| id).find(|&id| tree.item(id).name == name).unwrap();
        tree.item(id).data.clone().unwrap()
    }

    #[test]
    fn an_option_shows_the_value_of_the_most_specific_tree() {
        let mut host = Host::default()
            .with(OptionTree::GlobalSession, option("status", "on"))
            .with(OptionTree::GlobalSession, option("base-index", "0"))
            .with(OptionTree::Session(SessionId(1)), option("base-index", "1"));
        let s = state("#{option_scope}:#{option_value}");
        assert_eq!(
            lines(&mut host, &s, None)[..4],
            ["Server Options = ", "Session Options = ", "  status = :on", "  base-index = session s:1"]
        );
        let item = item_of(&mut host, &s, "base-index");
        assert_eq!((item.scope, item.tree), (Scope::Session, Some(OptionTree::Session(SessionId(1)))));
        let item = item_of(&mut host, &s, "status");
        assert_eq!((item.scope, item.tree), (Scope::GlobalSession, Some(OptionTree::GlobalSession)));
    }

    #[test]
    fn user_options_come_from_every_tree_first() {
        let mut host = Host::default()
            .with(OptionTree::GlobalWindow, option("mode-keys", "emacs"))
            .with(OptionTree::Pane(PaneId(1)), option("@p", "pane"))
            .with(OptionTree::Window(WindowId(1)), option("@w", "window"))
            .with(OptionTree::GlobalWindow, option("@w", "global"));
        let s = state("#{option_scope}:#{option_value}");
        let all = lines(&mut host, &s, None);
        let at = all.iter().position(|l| l.starts_with("Window & Pane Options")).unwrap();
        assert_eq!(
            all[at + 1..at + 4],
            ["  @w = window 0:window", "  @p = pane 0:pane", "  mode-keys = :emacs"]
        );
    }

    #[test]
    fn hooks_and_options_go_to_their_own_categories() {
        let hook = OptionLine {
            kind: OptionKind::Hook,
            ..option("after-new-window", "")
        };
        let mut host = Host::default()
            .with(OptionTree::GlobalSession, hook)
            .with(OptionTree::GlobalSession, option("status", "on"));
        let all = lines(&mut host, &state("x"), None);
        let options = all.iter().position(|l| l.starts_with("Session Options")).unwrap();
        let hooks = all.iter().position(|l| l.starts_with("Session Hooks")).unwrap();
        assert_eq!(all[options + 1], "  status = x");
        assert_eq!(all[hooks + 1], "  after-new-window = x");
    }

    #[test]
    fn an_array_lists_its_items_and_keeps_the_value_before_it() {
        let array = OptionLine {
            array: true,
            items: vec![(ArrayKey::Number(0), b"a".to_vec(), false), (ArrayKey::Number(3), b"b".to_vec(), true)],
            changed: true,
            ..option("command-alias", "a b")
        };
        let mut host = Host::default()
            .with(OptionTree::Server, option("buffer-limit", "50"))
            .with(OptionTree::Server, array);
        let s = state("#{option_value}");
        assert_eq!(
            lines(&mut host, &s, Some("#{option_value}"))[..5],
            [
                "Server Options = ",
                "  buffer-limit = 50",
                "  command-alias = ",
                "    command-alias[0] = a",
                "    command-alias[3] = b",
            ]
        );
        let mut hidden = state("#{option_value}");
        hidden.hide_default = true;
        assert_eq!(lines(&mut host, &hidden, None)[..3], ["Server Options = ", "  command-alias = ", "    command-alias[3] = b"]);
    }

    #[test]
    fn hidden_globals_and_defaults_leave_categories_out() {
        let changed = OptionLine {
            changed: true,
            ..option("base-index", "1")
        };
        let mut host = Host::default()
            .with(OptionTree::Server, option("buffer-limit", "50"))
            .with(OptionTree::GlobalSession, option("status", "on"))
            .with(OptionTree::GlobalSession, option("base-index", "0"))
            .with(OptionTree::Session(SessionId(1)), changed);
        host.global.set(b"A", b"1".to_vec(), EnvironFlags::empty());
        let mut s = state("x");
        s.hide_default = true;
        assert_eq!(lines(&mut host, &s, None), ["Session Options = ", "  base-index = x"]);
        s.hide_default = false;
        s.hide_global = true;
        let all = lines(&mut host, &s, None);
        assert!(!all.iter().any(|l| l.contains("buffer-limit") || l.contains("status")), "{all:?}");
        assert!(all.contains(&"  A = x".to_string()), "{all:?}");
    }

    #[test]
    fn variables_are_listed_and_a_removed_one_has_a_dash() {
        let mut host = Host::default();
        host.global.set(b"A", b"1".to_vec(), EnvironFlags::empty());
        host.global.clear(b"B");
        host.session.set(b"C", b"3".to_vec(), EnvironFlags::HIDDEN);
        let all = lines(&mut host, &state("#{environment_scope}=#{environment_value}"), None);
        let at = all.iter().position(|l| l.starts_with("Global Environment")).unwrap();
        assert_eq!(
            all[at..],
            ["Global Environment = ", "  A = =1", "  -B = ", "Session Environment = ", "  C = session s=3"]
        );
        let item = item_of(&mut host, &state("x"), "C");
        assert_eq!((item.environ_session, item.environ_hidden), (Some(SessionId(1)), true));
    }

    #[test]
    fn a_key_without_a_note_shows_the_note_before_it() {
        let binding = |key: u8, note: Option<&str>| BindingLine {
            key: KeyCode::from(key),
            name: (key as char).to_string(),
            note: note.map(|n| n.as_bytes().to_vec()),
            command: format!("display {}", key as char),
            serial: u64::from(key),
            ..BindingLine::default()
        };
        let mut host = Host {
            tables: vec![
                (b"empty".to_vec(), Vec::new()),
                (b"t".to_vec(), vec![binding(b'a', None), binding(b'b', Some("noted")), binding(b'c', None)]),
            ],
            ..Host::default()
        };
        let all = lines(&mut host, &state("#{key_note}"), Some("#{key_note}"));
        let at = all.iter().position(|l| l.starts_with("Key Table - ")).unwrap();
        assert_eq!(
            all[at..at + 6],
            [
                "Key Table - t = ",
                "  noted = ",
                "    Command = #[fg=themelightgrey]#[ignore]display b",
                "    Note = #[fg=themelightgrey]#[ignore]noted",
                "    Repeat = #[fg=themelightgrey]#[ignore]off",
                "  noted = ",
            ]
        );
        assert_eq!(all.len(), at + 9, "the empty table is not listed: {all:?}");
    }
}
