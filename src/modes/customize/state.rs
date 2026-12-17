//! Customize mode without the server: what a line of the mode is, the
//! mode's own flags and target, and what each key does
//! (window-customize.c's decisions).
//!
//! The adapter (`mod.rs`) builds the tree from the option trees, key
//! tables and environments, draws the preview, and carries out the
//! [`KeyAction`] that [`Customize::key`] returns for a key.

#![forbid(unsafe_code)]

use crate::cmd::options_access::OptionTree;
use crate::keys::codes::KeyCode;
use crate::links::WinlinkId;
use crate::options::store::ArrayKey;
use crate::prompt::PromptFlags;
use crate::session::SessionId;
use crate::window::{PaneId, WindowId};

/// Where a line's option, binding or variable is.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Scope {
    /// Nowhere: a line that is none of these.
    None,
    /// A key binding.
    Key,
    Server,
    GlobalSession,
    Session,
    GlobalWindow,
    Window,
    Pane,
    GlobalEnvironment,
    SessionEnvironment,
}

/// Whether an option line is listed under the options or the hooks
/// (3.8's `window_customize_option_type`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Listed {
    Options,
    Hooks,
}

/// What d, D, u and U do once confirmed.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Change {
    Unset,
    Reset,
}

/// A line of the customize mode: an option or hook (or one item of an
/// array) in a tree, a key binding (its key line and the lines under it
/// share the value), or an environment variable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub scope: Scope,
    /// Under the options or the hooks, for an option line.
    pub option_type: Listed,
    /// The session of a session environment variable, as it was when the
    /// tree was built.
    pub environ_session: Option<SessionId>,
    /// The name of an environment variable as bytes (`name` is it as
    /// text, for prompts).
    pub environ_name: Vec<u8>,
    /// Whether the variable was hidden when the tree was built (3.8's
    /// `environ_flags`), the flag a new value gets when the variable has
    /// gone in the meantime.
    pub environ_hidden: bool,

    /// The key table of a key binding.
    pub table: Vec<u8>,
    pub key: KeyCode,

    /// The tree of an option, by IDs, as it was when the tree was built.
    /// None for a key binding.
    pub tree: Option<OptionTree>,
    /// The option's name, or the key's.
    pub name: String,
    /// The array key of an array item, None for a whole option.
    pub array_key: Option<ArrayKey>,
}

impl Item {
    /// Whether the line is a key binding.
    pub fn is_key(&self) -> bool {
        self.scope == Scope::Key
    }

    /// Whether the line is an environment variable.
    pub fn is_environment(&self) -> bool {
        matches!(self.scope, Scope::GlobalEnvironment | Scope::SessionEnvironment)
    }

    /// Whether the line is an option, a hook or an array item.
    pub fn is_option(&self) -> bool {
        !self.is_key() && !self.is_environment()
    }

    /// A line of an option or hook in `tree`.
    pub fn option(
        scope: Scope,
        option_type: Listed,
        tree: Option<OptionTree>,
        name: &str,
        array_key: Option<ArrayKey>,
    ) -> Self {
        Item {
            scope,
            option_type,
            environ_session: None,
            environ_name: Vec::new(),
            environ_hidden: false,
            table: Vec::new(),
            key: 0,
            tree,
            name: name.to_string(),
            array_key,
        }
    }

    /// A line of key binding `key` in `table`, called `name`.
    pub fn key(table: &[u8], key: KeyCode, name: String) -> Self {
        Item {
            table: table.to_vec(),
            key,
            name,
            ..Self::option(Scope::Key, Listed::Options, None, "", None)
        }
    }

    /// A line of an environment variable: global, or of `session` for
    /// the session environment. `name` is empty for the item of a new
    /// variable's prompt.
    pub fn environment(scope: Scope, session: Option<SessionId>, name: &[u8], hidden: bool) -> Self {
        debug_assert!(matches!(scope, Scope::GlobalEnvironment | Scope::SessionEnvironment));
        Item {
            environ_session: session,
            environ_name: name.to_vec(),
            environ_hidden: hidden,
            ..Self::option(scope, Listed::Options, None, &String::from_utf8_lossy(name), None)
        }
    }
}

/// The session, window and pane the mode is about, by IDs (3.8's find
/// state).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub session: Option<SessionId>,
    pub winlink: Option<WinlinkId>,
    pub window: Option<WindowId>,
    pub pane: Option<PaneId>,
}

impl Target {
    /// The option tree of `scope` for this target, None for no scope, a
    /// key binding, an environment, or a target without that part
    /// (`window_customize_get_tree`).
    pub fn tree(&self, scope: Scope) -> Option<OptionTree> {
        match scope {
            Scope::None | Scope::Key | Scope::GlobalEnvironment | Scope::SessionEnvironment => None,
            Scope::Server => Some(OptionTree::Server),
            Scope::GlobalSession => Some(OptionTree::GlobalSession),
            Scope::Session => self.session.map(OptionTree::Session),
            Scope::GlobalWindow => Some(OptionTree::GlobalWindow),
            Scope::Window => self.window.map(OptionTree::Window),
            Scope::Pane => self.pane.map(OptionTree::Pane),
        }
    }

    /// Whether `item` is still about this target: its tree is the one
    /// its scope has here, or its session environment the target's
    /// session (`window_customize_check_item`).
    pub fn holds(&self, item: &Item) -> bool {
        match item.scope {
            Scope::GlobalEnvironment => true,
            Scope::SessionEnvironment => item.environ_session == self.session,
            scope => item.tree == self.tree(scope),
        }
    }
}

/// The scope s, S, w and W set an option of `scope` in: the global tree
/// above it with `global`, else the tree itself, a global one's own
/// below, and for window and pane options the pane with `pane` or the
/// window without (`window_customize_set_option`). `pane` is false for
/// an option that cannot be set on a pane.
pub fn set_scope(scope: Scope, global: bool, pane: bool) -> Scope {
    let window_or_pane = if pane { Scope::Pane } else { Scope::Window };
    match (scope, global) {
        (Scope::Session, true) => Scope::GlobalSession,
        (Scope::Window | Scope::Pane, true) => Scope::GlobalWindow,
        (Scope::Window | Scope::Pane | Scope::GlobalWindow, false) => window_or_pane,
        (Scope::GlobalSession, false) => Scope::Session,
        (scope, _) => scope,
    }
}

/// What a key asks the adapter to do, after the mode tree had it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyAction {
    /// Nothing more.
    None,
    /// Build the tree again (a flag of the mode changed).
    Rebuild,
    /// a: ask for a new key for this array item.
    SetArrayKey(Item),
    /// s or Enter on a category line: ask for something new in the
    /// category of this name, and build the tree again if it did.
    AddTo(String),
    /// s or Enter on a key binding's line, then build the tree again.
    SetKey(Item),
    /// s or Enter on a variable (set it where it is), or S and W (set it
    /// in the global environment), then build the tree again.
    SetEnvironment { item: Item, global: bool },
    /// s, Enter, w, S and W on an option: set it with these flags, then
    /// push the option's change and build the tree again.
    SetOption { item: Item, global: bool, pane: bool },
    /// e: edit the line in an editor.
    Edit(Item),
    /// d, D, u or U: ask before the mode's change is made to the current
    /// line, or to every tagged line with `tagged`.
    Confirm { prompt: String, tagged: bool },
}

/// Customize mode's own state: what it was started with and the flags
/// its keys change. The tree is the adapter's.
#[derive(Clone, Debug)]
pub struct Customize {
    /// The pane the mode is in.
    pub pane: Option<PaneId>,
    /// The template of each option's line (-F).
    pub format: Vec<u8>,
    /// H: options of the global trees are left out.
    pub hide_global: bool,
    /// C: options, array items and key bindings at their default are
    /// left out, and so are the environments (3.8).
    pub hide_default: bool,
    /// -y: the confirm prompts take y at once.
    pub accept: bool,
    /// The target the mode was started for. It is used while it is
    /// valid, else the mode's pane.
    pub target: Target,
    /// What the open confirm prompt does.
    pub change: Change,
    /// The editor e started, while it runs.
    pub editor: Option<crate::spawn::Editor>,
}

impl Customize {
    /// `PROMPT_ACCEPT` when the mode was started with -y.
    pub fn accept_flags(&self) -> PromptFlags {
        if self.accept {
            PromptFlags::PROMPT_ACCEPT
        } else {
            PromptFlags::empty()
        }
    }

    /// The state of a mode in `pane` for `target`.
    pub fn new(pane: Option<PaneId>, target: Target, format: Vec<u8>, accept: bool) -> Self {
        Customize {
            pane,
            format,
            hide_global: false,
            hide_default: false,
            accept,
            target,
            change: Change::Unset,
            editor: None,
        }
    }

    /// What `key` does on the current line (`window_customize_key`
    /// after `mode_tree_key`): `line` is the line's item (None on a
    /// category) and name, None when there is no line, and `tagged` how
    /// many lines are tagged. Keys with modifiers or outside a byte do
    /// nothing, as 3.8 compares the whole key code.
    pub fn key(&mut self, key: KeyCode, line: Option<(Option<&Item>, &str)>, tagged: u32) -> KeyAction {
        let item = line.and_then(|(item, _)| item);
        let option = item.filter(|item| item.is_option());
        let confirm = |this: &mut Self, prompt: String, change: Change, tagged: bool| {
            this.change = change;
            KeyAction::Confirm { prompt, tagged }
        };
        match u8::try_from(key).unwrap_or(0) {
            b'e' => match item {
                Some(item) => KeyAction::Edit(item.clone()),
                None => KeyAction::None,
            },
            b'a' => match option {
                Some(item) => KeyAction::SetArrayKey(item.clone()),
                None => KeyAction::None,
            },
            b'\r' | b's' => match (item, line) {
                (None, Some((_, name))) => KeyAction::AddTo(name.to_string()),
                (None, None) => KeyAction::None,
                (Some(item), _) if item.is_key() => KeyAction::SetKey(item.clone()),
                (Some(item), _) if item.is_environment() => KeyAction::SetEnvironment {
                    item: item.clone(),
                    global: false,
                },
                (Some(item), _) => KeyAction::SetOption {
                    item: item.clone(),
                    global: false,
                    pane: true,
                },
            },
            b'w' => match option {
                Some(item) => KeyAction::SetOption {
                    item: item.clone(),
                    global: false,
                    pane: false,
                },
                None => KeyAction::None,
            },
            b'S' | b'W' => match item.filter(|item| !item.is_key()) {
                Some(item) if item.is_environment() => KeyAction::SetEnvironment {
                    item: item.clone(),
                    global: true,
                },
                Some(item) => KeyAction::SetOption {
                    item: item.clone(),
                    global: true,
                    pane: false,
                },
                None => KeyAction::None,
            },
            // Not an array item, not a variable.
            b'd' => match item {
                Some(item) if !item.is_environment() && (item.is_key() || item.array_key.is_none()) => {
                    confirm(self, format!("Reset {} to default? ", item.name), Change::Reset, false)
                }
                _ => KeyAction::None,
            },
            b'D' if tagged != 0 => confirm(self, format!("Reset {tagged} tagged to default? "), Change::Reset, true),
            b'u' => match item {
                Some(item) => {
                    let prompt = match &item.array_key {
                        Some(key) => format!("Unset {}[{}]? ", item.name, key),
                        None => format!("Unset {}? ", item.name),
                    };
                    confirm(self, prompt, Change::Unset, false)
                }
                None => KeyAction::None,
            },
            b'U' if tagged != 0 => confirm(self, format!("Unset {tagged} tagged? "), Change::Unset, true),
            b'H' => {
                self.hide_global = !self.hide_global;
                KeyAction::Rebuild
            }
            b'C' => {
                self.hide_default = !self.hide_default;
                KeyAction::Rebuild
            }
            _ => KeyAction::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode() -> Customize {
        Customize::new(Some(PaneId(3)), Target::default(), b"#{option_value}".to_vec(), false)
    }

    fn option(name: &str) -> Item {
        Item::option(Scope::Session, Listed::Options, Some(OptionTree::Session(SessionId(1))), name, None)
    }

    fn key(c: u8) -> KeyCode {
        KeyCode::from(c)
    }

    #[test]
    fn e_edits_a_line_with_an_item() {
        let mut m = mode();
        let item = option("status");
        assert_eq!(m.key(key(b'e'), Some((Some(&item), "status")), 0), KeyAction::Edit(item));
        assert_eq!(m.key(key(b'e'), Some((None, "Options")), 0), KeyAction::None);
        assert_eq!(m.key(key(b'e'), None, 0), KeyAction::None);
    }

    #[test]
    fn s_and_enter_set_what_the_line_is() {
        let mut m = mode();
        let o = option("status");
        let k = Item::key(b"root", 0x100, "F1".into());
        let e = Item::environment(Scope::GlobalEnvironment, None, b"HOME", false);
        for c in *b"s\r" {
            assert_eq!(
                m.key(key(c), Some((Some(&o), "status")), 0),
                KeyAction::SetOption {
                    item: o.clone(),
                    global: false,
                    pane: true
                }
            );
            assert_eq!(m.key(key(c), Some((Some(&k), "F1")), 0), KeyAction::SetKey(k.clone()));
            assert_eq!(
                m.key(key(c), Some((Some(&e), "HOME")), 0),
                KeyAction::SetEnvironment {
                    item: e.clone(),
                    global: false
                }
            );
            assert_eq!(
                m.key(key(c), Some((None, "Server Options")), 0),
                KeyAction::AddTo("Server Options".into())
            );
            assert_eq!(m.key(key(c), None, 0), KeyAction::None);
        }
    }

    #[test]
    fn w_s_and_w_set_options_elsewhere() {
        let mut m = mode();
        let o = option("status");
        assert_eq!(
            m.key(key(b'w'), Some((Some(&o), "status")), 0),
            KeyAction::SetOption {
                item: o.clone(),
                global: false,
                pane: false
            }
        );
        for c in *b"SW" {
            assert_eq!(
                m.key(key(c), Some((Some(&o), "status")), 0),
                KeyAction::SetOption {
                    item: o.clone(),
                    global: true,
                    pane: false
                }
            );
        }
        // Not on a key binding, w not on a variable either.
        let k = Item::key(b"root", 0x100, "F1".into());
        let e = Item::environment(Scope::GlobalEnvironment, None, b"HOME", true);
        assert_eq!(m.key(key(b'S'), Some((Some(&k), "F1")), 0), KeyAction::None);
        assert_eq!(m.key(key(b'w'), Some((Some(&e), "HOME")), 0), KeyAction::None);
        assert_eq!(
            m.key(key(b'W'), Some((Some(&e), "HOME")), 0),
            KeyAction::SetEnvironment { item: e, global: true }
        );
    }

    #[test]
    fn d_and_u_ask_first_and_remember_the_change() {
        let mut m = mode();
        let o = option("status");
        assert_eq!(
            m.key(key(b'd'), Some((Some(&o), "status")), 0),
            KeyAction::Confirm {
                prompt: "Reset status to default? ".into(),
                tagged: false
            }
        );
        assert_eq!(m.change, Change::Reset);
        assert_eq!(
            m.key(key(b'u'), Some((Some(&o), "status")), 0),
            KeyAction::Confirm {
                prompt: "Unset status? ".into(),
                tagged: false
            }
        );
        assert_eq!(m.change, Change::Unset);
        // An array item and a variable cannot be reset, an item is
        // named with its key.
        let mut item = option("user-keys");
        item.array_key = Some(ArrayKey::Number(2));
        assert_eq!(m.key(key(b'd'), Some((Some(&item), "user-keys")), 0), KeyAction::None);
        assert_eq!(
            m.key(key(b'u'), Some((Some(&item), "user-keys")), 0),
            KeyAction::Confirm {
                prompt: "Unset user-keys[2]? ".into(),
                tagged: false
            }
        );
        let e = Item::environment(Scope::GlobalEnvironment, None, b"HOME", false);
        assert_eq!(m.key(key(b'd'), Some((Some(&e), "HOME")), 0), KeyAction::None);
        // Nothing on a category.
        assert_eq!(m.key(key(b'u'), Some((None, "Server Options")), 0), KeyAction::None);
    }

    #[test]
    fn tagged_forms_need_tagged_lines() {
        let mut m = mode();
        assert_eq!(m.key(key(b'D'), None, 0), KeyAction::None);
        assert_eq!(m.key(key(b'U'), None, 0), KeyAction::None);
        assert_eq!(
            m.key(key(b'D'), None, 2),
            KeyAction::Confirm {
                prompt: "Reset 2 tagged to default? ".into(),
                tagged: true
            }
        );
        assert_eq!(m.change, Change::Reset);
        assert_eq!(
            m.key(key(b'U'), None, 3),
            KeyAction::Confirm {
                prompt: "Unset 3 tagged? ".into(),
                tagged: true
            }
        );
        assert_eq!(m.change, Change::Unset);
    }

    #[test]
    fn h_and_c_toggle_what_is_hidden() {
        let mut m = mode();
        assert_eq!(m.key(key(b'H'), None, 0), KeyAction::Rebuild);
        assert!(m.hide_global);
        assert_eq!(m.key(key(b'C'), None, 0), KeyAction::Rebuild);
        assert!(m.hide_default);
        assert_eq!(m.key(key(b'H'), None, 0), KeyAction::Rebuild);
        assert!(!m.hide_global);
    }

    #[test]
    fn keys_with_modifiers_do_nothing() {
        let mut m = mode();
        let o = option("status");
        assert_eq!(m.key(key(b's') | 0x1_0000_0000_0000, Some((Some(&o), "status")), 0), KeyAction::None);
        assert_eq!(m.key(key(b'x'), Some((Some(&o), "status")), 0), KeyAction::None);
    }

    #[test]
    fn set_scope_moves_to_the_tree_asked_for() {
        use Scope::*;
        assert_eq!(set_scope(Session, true, false), GlobalSession);
        assert_eq!(set_scope(GlobalSession, false, false), Session);
        assert_eq!(set_scope(Server, true, false), Server);
        assert_eq!(set_scope(Window, true, true), GlobalWindow);
        assert_eq!(set_scope(Pane, true, false), GlobalWindow);
        assert_eq!(set_scope(GlobalWindow, false, true), Pane);
        assert_eq!(set_scope(GlobalWindow, false, false), Window);
        assert_eq!(set_scope(Pane, false, false), Window);
        assert_eq!(set_scope(Window, false, true), Pane);
        assert_eq!(set_scope(GlobalSession, true, true), GlobalSession);
    }

    #[test]
    fn a_target_holds_the_items_of_its_trees() {
        let t = Target {
            session: Some(SessionId(1)),
            winlink: Some(WinlinkId(2)),
            window: Some(WindowId(3)),
            pane: Some(PaneId(4)),
        };
        assert_eq!(t.tree(Scope::Pane), Some(OptionTree::Pane(PaneId(4))));
        assert_eq!(t.tree(Scope::Key), None);
        assert!(t.holds(&option("status")));
        let other = Item::option(Scope::Session, Listed::Options, Some(OptionTree::Session(SessionId(9))), "x", None);
        assert!(!t.holds(&other));
        assert!(t.holds(&Item::environment(Scope::GlobalEnvironment, None, b"A", false)));
        assert!(t.holds(&Item::environment(Scope::SessionEnvironment, Some(SessionId(1)), b"A", false)));
        assert!(!t.holds(&Item::environment(Scope::SessionEnvironment, Some(SessionId(2)), b"A", false)));
    }
}
