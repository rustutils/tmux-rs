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
//! What a client remembers between keys, and the decision what a key
//! does in the key tables (the middle of 3.8's
//! `server_client_key_callback`).
//!
//! The path of a key: `src/tty/keys.rs` reads it from the terminal and
//! `server_client_handle_key` gives it to an overlay, a menu or a
//! prompt, or queues it as an item with its event and bytes
//! (`src/keys/bytes.rs`). When the item runs, `server_client_key_callback`
//! works out mouse keys, pastes and focus events, then asks
//! [`ClientKeys::decide`] what the key
//! does: enter the prefix table, run a binding (and start the repeat
//! timer), go to the pane, or nothing. The adapter carries that out.
//!
//! The decision reads the key tables through [`KeyEnv`], which the
//! adapter implements over the bridge and the client, and the options
//! as a [`KeyOptions`] value read when the key runs. Nothing runs between
//! reading them and the decision, so a binding that changes an option
//! changes it for the next key, as in 3.8.
#![forbid(unsafe_code)]

use crate::keys::bindings::KeyTableRef;
use crate::keys::codes::{
    KEYC_MASK_KEY, KEYC_MASK_MODIFIERS, KEYC_MOUSEMOVE_BORDER, KEYC_MOUSEMOVE_PANE,
    KEYC_MOUSEMOVE_STATUS, KEYC_MOUSEMOVE_STATUS_DEFAULT, KEYC_MOUSEMOVE_STATUS_LEFT,
    KEYC_MOUSEMOVE_STATUS_RIGHT, KeyCode, Keyc,
};

/// What a client remembers between keys.
#[derive(Debug)]
pub struct ClientKeys {
    /// The table the client is in: its default table (root, or the
    /// key-table option), prefix, or one from switch-client -T.
    pub table: KeyTableRef,
    /// A repeating binding ran and its repeat time has not passed
    /// (3.8's `CLIENT_REPEAT`).
    pub repeating: bool,
    /// The key of the last repeating binding, to tell a press of another
    /// repeating key (initial-repeat-time) from the same key again.
    pub last_key: KeyCode,
}

/// The options the decision reads.
#[derive(Clone, Copy, Debug)]
pub struct KeyOptions {
    pub prefix: KeyCode,
    pub prefix2: KeyCode,
    /// prefix-timeout in milliseconds, 0 for none.
    pub prefix_timeout: u64,
    pub repeat_time: u32,
    pub initial_repeat_time: u32,
}

/// A binding as the decision sees it, and what the adapter runs.
pub struct Bound<B> {
    pub binding: B,
    pub repeat: bool,
    /// The key the binding is for (the repeat compares it).
    pub key: KeyCode,
}

/// What the decision asks about the key tables and the client.
pub trait KeyEnv {
    type Binding;
    /// The binding of `key` in `table`.
    fn binding(&mut self, table: &KeyTableRef, key: KeyCode) -> Option<Bound<Self::Binding>>;
    /// Enters the table called `name` now: creates it if needed and
    /// records when it was entered.
    fn enter(&mut self, name: &[u8]) -> KeyTableRef;
    /// Enters the client's default table now, as `enter`.
    fn enter_default(&mut self) -> KeyTableRef;
    /// Whether `table` is the client's default table.
    fn is_default(&self, table: &KeyTableRef) -> bool;
    /// Milliseconds from when `table` was entered to the client's
    /// activity time (this key).
    fn ms_in_table(&self, table: &KeyTableRef) -> u64;
}

/// What a key does.
#[derive(Debug, PartialEq, Eq)]
pub enum KeyAction<B> {
    /// Nothing more: the key entered the prefix table, or it was looked
    /// up in another table than the first and found nowhere.
    Done,
    /// Run a binding. With a repeat time, the repeat timer starts (or
    /// starts again) for so many milliseconds.
    Run { binding: B, repeat_ms: Option<u32> },
    /// The key goes to the pane.
    Forward,
}

/// The decision and whether the client's status line is to be redrawn
/// (the table or the repeat changed).
#[derive(Debug, PartialEq, Eq)]
pub struct KeyOutcome<B> {
    pub action: KeyAction<B>,
    pub status: bool,
}

/// The time a repeating binding waits for its next press: 0 for a
/// binding that does not repeat or with repeat-time 0, else
/// initial-repeat-time (when set) for the first press of a key, and
/// repeat-time after it.
pub fn repeat_time(
    bound_repeat: bool,
    key: KeyCode,
    repeat: u32,
    initial: u32,
    repeating: bool,
    last_key: KeyCode,
) -> u32 {
    if !bound_repeat || repeat == 0 {
        return 0;
    }
    if (!repeating || key != last_key) && initial != 0 {
        return initial;
    }
    repeat
}

/// Mouse movement keys are only reported when a program asks for them,
/// so binding them is useless and they do not leave a table.
fn is_mouse_move(key: KeyCode) -> bool {
    [
        KEYC_MOUSEMOVE_PANE,
        KEYC_MOUSEMOVE_STATUS,
        KEYC_MOUSEMOVE_STATUS_LEFT,
        KEYC_MOUSEMOVE_STATUS_RIGHT,
        KEYC_MOUSEMOVE_STATUS_DEFAULT,
        KEYC_MOUSEMOVE_BORDER,
    ]
    .contains(&key)
}

impl ClientKeys {
    /// A client in table `table`, not repeating.
    pub fn new(table: KeyTableRef) -> Self {
        Self {
            table,
            repeating: false,
            last_key: 0,
        }
    }

    /// Puts the client back in its default table.
    fn reset<E: KeyEnv>(&mut self, env: &mut E) {
        self.table = env.enter_default();
    }

    /// Decides what `key` does. `mode_table` is the key table of the
    /// mode of the pane the key is for, which replaces the client's
    /// table while the client is in its default table.
    pub fn decide<E: KeyEnv>(
        &mut self,
        env: &mut E,
        key: KeyCode,
        mode_table: Option<KeyTableRef>,
        options: KeyOptions,
    ) -> KeyOutcome<E::Binding> {
        let mask = KEYC_MASK_KEY | KEYC_MASK_MODIFIERS;
        let mut status = false;
        let mut table = match mode_table {
            Some(t) if env.is_default(&self.table) => t,
            _ => self.table.clone(),
        };
        let mut first = table.clone();

        'table_changed: loop {
            // The prefix always switches to the prefix table, unless the
            // client is there already.
            let mut key0 = key & mask;
            if (key0 == options.prefix & mask || key0 == options.prefix2 & mask)
                && !table.is(b"prefix")
            {
                self.table = env.enter(b"prefix");
                return KeyOutcome {
                    action: KeyAction::Done,
                    status: true,
                };
            }
            let was_repeating = self.repeating;

            loop {
                let bd = env.binding(&table, key0);

                // With prefix-timeout, a prefix that waited too long ends,
                // unless a repeating binding is repeating.
                if options.prefix_timeout > 0
                    && table.is(b"prefix")
                    && env.ms_in_table(&self.table) > options.prefix_timeout
                    && !(bd.as_ref().is_some_and(|bd| bd.repeat) && self.repeating)
                {
                    self.reset(env);
                    table = self.table.clone();
                    first = self.table.clone();
                    status = true;
                    continue 'table_changed;
                }

                if let Some(bd) = bd {
                    // A binding that does not repeat ends a repeat: look
                    // again in the root table.
                    if self.repeating && !bd.repeat {
                        self.reset(env);
                        table = self.table.clone();
                        first = self.table.clone();
                        self.repeating = false;
                        status = true;
                        continue 'table_changed;
                    }

                    let ms = repeat_time(
                        bd.repeat,
                        bd.key,
                        options.repeat_time,
                        options.initial_repeat_time,
                        self.repeating,
                        self.last_key,
                    );
                    let repeat_ms = if ms != 0 {
                        self.repeating = true;
                        self.last_key = bd.key;
                        Some(ms)
                    } else {
                        self.repeating = false;
                        self.reset(env);
                        None
                    };
                    return KeyOutcome {
                        action: KeyAction::Run {
                            binding: bd.binding,
                            repeat_ms,
                        },
                        status: true,
                    };
                }

                // No match: try the Any key.
                if key0 != Keyc::Any as KeyCode {
                    key0 = Keyc::Any as KeyCode;
                    continue;
                }

                if is_mouse_move(key) {
                    return KeyOutcome {
                        action: KeyAction::Forward,
                        status,
                    };
                }

                // Not in this table. If it is not the default table, or
                // a binding is repeating, try again in the default table.
                if !env.is_default(&table) || self.repeating {
                    self.reset(env);
                    table = self.table.clone();
                    if self.repeating {
                        first = table.clone();
                    }
                    self.repeating = false;
                    status = true;
                    continue 'table_changed;
                }

                // Not in the default table either. A key that was looked
                // up in another table first does not go to the pane.
                if first.id != table.id && !was_repeating {
                    self.reset(env);
                    return KeyOutcome {
                        action: KeyAction::Done,
                        status: true,
                    };
                }
                return KeyOutcome {
                    action: KeyAction::Forward,
                    status,
                };
            }
        }
    }

    /// The repeat time passed without another press: the client goes back
    /// to its default table. Returns whether the status line changed.
    pub fn repeat_expired<E: KeyEnv>(&mut self, env: &mut E) -> bool {
        if !self.repeating {
            return false;
        }
        self.reset(env);
        self.repeating = false;
        true
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use crate::keys::codes::KEYC_MOUSEMOVE_PANE;

    use super::*;
    use crate::keys::bindings::KeyTableId;

    /// Tables by name with bindings that are their own names, and a clock
    /// for the time in a table.
    #[derive(Default)]
    struct Env {
        ids: BTreeMap<Vec<u8>, KeyTableId>,
        /// (table, key) -> (name, repeat).
        bindings: BTreeMap<(Vec<u8>, KeyCode), (&'static str, bool)>,
        default: Vec<u8>,
        in_table_ms: u64,
        entered: Vec<Vec<u8>>,
    }

    impl Env {
        fn new() -> Self {
            Self {
                default: b"root".to_vec(),
                ..Self::default()
            }
        }

        fn table(&mut self, name: &[u8]) -> KeyTableRef {
            let next = KeyTableId(u32::try_from(self.ids.len()).unwrap() + 1);
            let id = *self.ids.entry(name.to_vec()).or_insert(next);
            KeyTableRef {
                id,
                name: name.to_vec(),
            }
        }

        fn bind(&mut self, table: &[u8], key: u8, name: &'static str, repeat: bool) {
            self.bindings
                .insert((table.to_vec(), KeyCode::from(key)), (name, repeat));
        }
    }

    impl KeyEnv for Env {
        type Binding = &'static str;

        fn binding(&mut self, table: &KeyTableRef, key: KeyCode) -> Option<Bound<&'static str>> {
            self.bindings
                .get(&(table.name.clone(), key))
                .map(|&(binding, repeat)| Bound { binding, repeat, key })
        }

        fn enter(&mut self, name: &[u8]) -> KeyTableRef {
            self.entered.push(name.to_vec());
            self.in_table_ms = 0;
            self.table(name)
        }

        fn enter_default(&mut self) -> KeyTableRef {
            let name = self.default.clone();
            self.enter(&name)
        }

        fn is_default(&self, table: &KeyTableRef) -> bool {
            table.name == self.default
        }

        fn ms_in_table(&self, _table: &KeyTableRef) -> u64 {
            self.in_table_ms
        }
    }

    const C_B: KeyCode = 0x02;
    const OPTIONS: KeyOptions = KeyOptions {
        prefix: C_B,
        prefix2: 0x1_0000_0000_0000,
        prefix_timeout: 0,
        repeat_time: 500,
        initial_repeat_time: 0,
    };

    fn setup() -> (Env, ClientKeys) {
        let mut env = Env::new();
        let root = env.table(b"root");
        (env, ClientKeys::new(root))
    }

    fn key(env: &mut Env, keys: &mut ClientKeys, k: KeyCode) -> KeyAction<&'static str> {
        keys.decide(env, k, None, OPTIONS).action
    }

    #[test]
    fn a_key_bound_nowhere_goes_to_the_pane() {
        let (mut env, mut keys) = setup();
        let out = keys.decide(&mut env, KeyCode::from(b'a'), None, OPTIONS);
        assert_eq!(out, KeyOutcome { action: KeyAction::Forward, status: false });
    }

    #[test]
    fn the_prefix_enters_the_prefix_table() {
        let (mut env, mut keys) = setup();
        env.bind(b"prefix", b'c', "new-window", false);
        let out = keys.decide(&mut env, C_B, None, OPTIONS);
        assert_eq!(out, KeyOutcome { action: KeyAction::Done, status: true });
        assert!(keys.table.is(b"prefix"));
        assert_eq!(key(&mut env, &mut keys, KeyCode::from(b'c')), KeyAction::Run { binding: "new-window", repeat_ms: None });
        assert!(keys.table.is(b"root"));
    }

    #[test]
    fn a_key_after_the_prefix_bound_nowhere_is_dropped() {
        let (mut env, mut keys) = setup();
        key(&mut env, &mut keys, C_B);
        assert_eq!(key(&mut env, &mut keys, KeyCode::from(b'z')), KeyAction::Done);
        assert!(keys.table.is(b"root"));
    }

    #[test]
    fn a_key_after_the_prefix_bound_in_root_runs_there() {
        let (mut env, mut keys) = setup();
        env.bind(b"root", b'y', "root-y", false);
        key(&mut env, &mut keys, C_B);
        assert_eq!(key(&mut env, &mut keys, KeyCode::from(b'y')), KeyAction::Run { binding: "root-y", repeat_ms: None });
    }

    #[test]
    fn a_repeating_binding_repeats_until_another_key() {
        let (mut env, mut keys) = setup();
        env.bind(b"prefix", b'x', "x", true);
        key(&mut env, &mut keys, C_B);
        assert_eq!(key(&mut env, &mut keys, KeyCode::from(b'x')), KeyAction::Run { binding: "x", repeat_ms: Some(500) });
        assert!(keys.repeating && keys.table.is(b"prefix"));
        assert_eq!(key(&mut env, &mut keys, KeyCode::from(b'x')), KeyAction::Run { binding: "x", repeat_ms: Some(500) });
        // A key not in the prefix table ends the repeat and goes on to
        // the pane through the root table.
        assert_eq!(key(&mut env, &mut keys, KeyCode::from(b'q')), KeyAction::Forward);
        assert!(!keys.repeating && keys.table.is(b"root"));
    }

    #[test]
    fn a_binding_that_does_not_repeat_ends_a_repeat() {
        let (mut env, mut keys) = setup();
        env.bind(b"prefix", b'x', "x", true);
        env.bind(b"prefix", b'y', "y", false);
        key(&mut env, &mut keys, C_B);
        key(&mut env, &mut keys, KeyCode::from(b'x'));
        // y is looked up again in the root table, where it is not bound.
        assert_eq!(key(&mut env, &mut keys, KeyCode::from(b'y')), KeyAction::Forward);
        assert!(!keys.repeating);
    }

    #[test]
    fn initial_repeat_time_for_the_first_press() {
        let (mut env, mut keys) = setup();
        env.bind(b"prefix", b'x', "x", true);
        let options = KeyOptions { initial_repeat_time: 900, ..OPTIONS };
        keys.decide(&mut env, C_B, None, options);
        let first = keys.decide(&mut env, KeyCode::from(b'x'), None, options).action;
        assert_eq!(first, KeyAction::Run { binding: "x", repeat_ms: Some(900) });
        let again = keys.decide(&mut env, KeyCode::from(b'x'), None, options).action;
        assert_eq!(again, KeyAction::Run { binding: "x", repeat_ms: Some(500) });
    }

    #[test]
    fn the_repeat_expires() {
        let (mut env, mut keys) = setup();
        env.bind(b"prefix", b'x', "x", true);
        key(&mut env, &mut keys, C_B);
        key(&mut env, &mut keys, KeyCode::from(b'x'));
        assert!(keys.repeat_expired(&mut env));
        assert!(keys.table.is(b"root") && !keys.repeating);
        assert!(!keys.repeat_expired(&mut env));
    }

    #[test]
    fn prefix_timeout_ends_the_prefix() {
        let (mut env, mut keys) = setup();
        env.bind(b"prefix", b'c', "c", false);
        let options = KeyOptions { prefix_timeout: 300, ..OPTIONS };
        keys.decide(&mut env, C_B, None, options);
        env.in_table_ms = 301;
        let out = keys.decide(&mut env, KeyCode::from(b'c'), None, options);
        assert_eq!(out, KeyOutcome { action: KeyAction::Forward, status: true });
        assert!(keys.table.is(b"root"));
    }

    #[test]
    fn a_switched_table_falls_through_to_root() {
        let (mut env, mut keys) = setup();
        env.bind(b"mine", b'x', "mine-x", false);
        env.bind(b"root", b'y', "root-y", false);
        keys.table = env.table(b"mine");
        assert_eq!(key(&mut env, &mut keys, KeyCode::from(b'y')), KeyAction::Run { binding: "root-y", repeat_ms: None });
        keys.table = env.table(b"mine");
        assert_eq!(key(&mut env, &mut keys, KeyCode::from(b'x')), KeyAction::Run { binding: "mine-x", repeat_ms: None });
        assert!(keys.table.is(b"root"));
    }

    #[test]
    fn a_mode_table_replaces_the_default_table() {
        let (mut env, mut keys) = setup();
        env.bind(b"copy-mode", b'q', "cancel", false);
        let mode = env.table(b"copy-mode");
        let out = keys.decide(&mut env, KeyCode::from(b'q'), Some(mode.clone()), OPTIONS);
        assert_eq!(out.action, KeyAction::Run { binding: "cancel", repeat_ms: None });
        // Not while the client is in another table.
        keys.table = env.table(b"prefix");
        let out = keys.decide(&mut env, KeyCode::from(b'q'), Some(mode), OPTIONS);
        assert_eq!(out.action, KeyAction::Done);
    }

    #[test]
    fn the_any_key_catches_what_is_not_bound() {
        let (mut env, mut keys) = setup();
        env.bindings.insert((b"root".to_vec(), Keyc::Any as KeyCode), ("any", false));
        assert_eq!(key(&mut env, &mut keys, KeyCode::from(b'a')), KeyAction::Run { binding: "any", repeat_ms: None });
    }

    #[test]
    fn mouse_moves_do_not_leave_a_table() {
        let (mut env, mut keys) = setup();
        key(&mut env, &mut keys, C_B);
        let mv = KEYC_MOUSEMOVE_PANE;
        assert_eq!(key(&mut env, &mut keys, mv), KeyAction::Forward);
        assert!(keys.table.is(b"prefix"));
    }

    const X: KeyCode = b'x' as KeyCode;
    const Y: KeyCode = b'y' as KeyCode;

    #[test]
    fn repeat_time_uses_the_initial_time_for_a_first_press() {
        // Not repeating yet: the initial time, or repeat-time without one.
        assert_eq!(repeat_time(true, X, 300, 1500, false, 0), 1500);
        assert_eq!(repeat_time(true, X, 300, 0, false, 0), 300);
        // Repeating with the same key: repeat-time.
        assert_eq!(repeat_time(true, X, 300, 1500, true, X), 300);
        // Repeating, but another key started it: the initial time again.
        assert_eq!(repeat_time(true, X, 300, 1500, true, Y), 1500);
    }

    #[test]
    fn repeat_time_is_zero_without_a_repeat() {
        assert_eq!(repeat_time(true, X, 0, 1500, false, 0), 0);
        assert_eq!(repeat_time(false, X, 300, 1500, false, 0), 0);
    }
}
