// Copyright (c) 2026 tmux-rs contributors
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
//! How a command reaches the option trees.
//!
//! The trees are still C-shaped (a store with a parent pointer, held by
//! the server, a session, a window or a pane), so a command names one by
//! an [`OptionTree`] and goes through an [`OptionAccess`], which the
//! dispatcher implements (run.rs) and the tests implement over a map
//! ([`TestOptions`]). Reads return [`OptionView`] snapshots. A change is
//! made at once and returns the store's error, so a command checks and
//! changes in C's order. What a change sets off (pushing it to sessions,
//! windows and panes, hooks, redraws) is an effect the command records.
//!
//! This is the one place where the context changes something while the
//! command runs (agreed before run 40): it changes option trees and
//! nothing else.

#![forbid(unsafe_code)]

use super::context::CmdCtx;
use crate::options::store::{
    ArrayKey, OPTIONS_TABLE_PANE, OPTIONS_TABLE_SERVER, OPTIONS_TABLE_SESSION, OPTIONS_TABLE_WINDOW,
};
use crate::options::table::OPTIONS_TABLE;
use crate::session::SessionId;
use crate::window::{PaneId, WindowId};

/// An option tree, by the ID of what holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OptionTree {
    /// The server options.
    Server,
    /// The global session options, parent of every session's.
    GlobalSession,
    /// The global window options, parent of every window's.
    GlobalWindow,
    Session(SessionId),
    Window(WindowId),
    /// A pane's options, whose parent is its window's.
    Pane(PaneId),
}

/// A hook monitor (set-hook -B) as show-hooks prints it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MonitorView {
    /// As set-hook -B takes it: `name:target:format`.
    pub text: String,
    /// The target part.
    pub target: String,
    /// The format it watches.
    pub format: String,
    pub fire_count: u32,
    /// When it last fired, 0 if never.
    pub fire_time: i64,
}

/// A snapshot of one option.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OptionView {
    pub name: String,
    /// A user option (`@name`), not in the table.
    pub user: bool,
    /// A hook in the table.
    pub hook: bool,
    /// A user option that the hooks sink is registered for (set with
    /// set-hook).
    pub event: bool,
    pub array: bool,
    pub string: bool,
    /// The value as text, for an option that is not an array.
    pub value: Vec<u8>,
    /// An array's items as text, by key.
    pub items: Vec<(ArrayKey, Vec<u8>)>,
    /// How often the hook has run, and when it last did (0 if never).
    pub fire_count: u32,
    pub fire_time: i64,
    pub monitor: Option<MonitorView>,
}

impl OptionView {
    /// The value as text for `key`, as `options_to_string`: an array
    /// without a key is its items joined with spaces, a missing item is
    /// empty, and a key on an option that is not an array is ignored.
    pub fn value_for(&self, key: Option<&ArrayKey>) -> Vec<u8> {
        if !self.array {
            return self.value.clone();
        }
        match key {
            Some(key) => self
                .items
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
                .unwrap_or_default(),
            None => self
                .items
                .iter()
                .map(|(_, v)| v.as_slice())
                .collect::<Vec<_>>()
                .join(&b' '),
        }
    }

    /// Whether the array has an item at `key`.
    pub fn has_item(&self, key: &ArrayKey) -> bool {
        self.items.iter().any(|(k, _)| k == key)
    }

    /// Whether this is a user option set with set-hook (an event or a
    /// monitor), which show-options lists only with -H.
    pub fn user_hook(&self) -> bool {
        self.user && (self.event || self.monitor.is_some())
    }
}

/// The option trees, as a command reaches them.
pub trait OptionAccess {
    /// The tree `tree` inherits from: the global session tree for a
    /// session, the global window tree for a window, the pane's window
    /// for a pane. None for the global trees, or a pane that has gone.
    fn parent(&self, tree: OptionTree) -> Option<OptionTree>;

    /// The option called `name` set in `tree` itself.
    fn get_only(&self, tree: OptionTree, name: &str) -> Option<OptionView>;

    /// The option called `name` in `tree` or the nearest parent that has
    /// it.
    fn get(&self, tree: OptionTree, name: &str) -> Option<OptionView>;

    /// Every option set in `tree`, in the tree's order (by name).
    fn entries(&self, tree: OptionTree) -> Vec<OptionView>;

    /// Sets a user option to `value`, or appends it with `append`.
    fn set_user(&mut self, tree: OptionTree, name: &str, value: &[u8], append: bool);

    /// Sets a table option that is not an array from text, with the
    /// table's checks (`options_from_string`).
    fn set_from_string(
        &mut self,
        tree: OptionTree,
        name: &str,
        value: Option<&[u8]>,
        append: bool,
    ) -> Result<(), String>;

    /// Unsets an option in `tree`, or an item of it, or for the global
    /// trees sets it back to its default (`options_remove_or_default`).
    /// Nothing happens if the option is not set in the tree.
    fn remove_or_default(&mut self, tree: OptionTree, name: &str, key: Option<&ArrayKey>) -> Result<(), String>;

    /// Assigns `value` to an array option, split as the table says,
    /// after its items, or in place of them with `clear`. Makes the
    /// option in `tree` if it is not set there.
    fn array_assign(&mut self, tree: OptionTree, name: &str, value: &[u8], clear: bool) -> Result<(), String>;

    /// Sets item `key` of an array option, or appends to it. Makes the
    /// option in `tree` if it is not set there.
    fn array_set(
        &mut self,
        tree: OptionTree,
        name: &str,
        key: &ArrayKey,
        value: &[u8],
        append: bool,
    ) -> Result<(), String>;
}

/// The target the command's -t named, for messages.
fn given(ctx: &CmdCtx<'_>) -> Option<String> {
    ctx.args().get('t').map(|t| String::from_utf8_lossy(t).into_owned())
}

/// The session tree: the global one with -g, else the target's.
fn session_scope(ctx: &CmdCtx<'_>) -> Result<(i32, OptionTree), String> {
    if ctx.args().has('g') {
        return Ok((OPTIONS_TABLE_SESSION, OptionTree::GlobalSession));
    }
    match (ctx.target_session(), given(ctx)) {
        (Some(s), _) => Ok((OPTIONS_TABLE_SESSION, OptionTree::Session(s.id))),
        (None, Some(t)) => Err(format!("no such session: {t}")),
        (None, None) => Err("no current session".into()),
    }
}

/// The window tree: the global one with -g, else the target's.
fn window_scope(ctx: &CmdCtx<'_>) -> Result<(i32, OptionTree), String> {
    if ctx.args().has('g') {
        return Ok((OPTIONS_TABLE_WINDOW, OptionTree::GlobalWindow));
    }
    match (ctx.target_window(), given(ctx)) {
        (Some(w), _) => Ok((OPTIONS_TABLE_WINDOW, OptionTree::Window(w))),
        (None, Some(t)) => Err(format!("no such window: {t}")),
        (None, None) => Err("no current window".into()),
    }
}

/// The target's pane tree.
fn pane_scope(ctx: &CmdCtx<'_>) -> Result<(i32, OptionTree), String> {
    match (ctx.target_pane(), given(ctx)) {
        (Some(p), _) => Ok((OPTIONS_TABLE_PANE, OptionTree::Pane(p.id))),
        (None, Some(t)) => Err(format!("no such pane: {t}")),
        (None, None) => Err("no current pane".into()),
    }
}

/// The tree and scope the command's flags (-s, -p, -w, -g) and target
/// select, for user options and commands without an option name
/// (`options_scope_from_flags`). `window` is set for the window
/// commands. The error is the command's message.
pub fn scope_from_flags(ctx: &CmdCtx<'_>, window: bool) -> Result<(i32, OptionTree), String> {
    let args = ctx.args();
    if args.has('s') {
        Ok((OPTIONS_TABLE_SERVER, OptionTree::Server))
    } else if args.has('p') {
        pane_scope(ctx)
    } else if window || args.has('w') {
        window_scope(ctx)
    } else {
        session_scope(ctx)
    }
}

/// The tree and scope an option called `name` is set in for the
/// command's flags and target (`options_scope_from_name`): the table
/// says the scope of a table option, the flags that of a user option.
pub fn scope_from_name(ctx: &CmdCtx<'_>, window: bool, name: &str) -> Result<(i32, OptionTree), String> {
    if name.starts_with('@') {
        return scope_from_flags(ctx, window);
    }
    let Some(oe) = OPTIONS_TABLE.iter().find(|oe| oe.name == name) else {
        return Err(format!("unknown option: {name}"));
    };
    const WINDOW_AND_PANE: i32 = OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE;
    match oe.scope {
        OPTIONS_TABLE_SERVER => Ok((OPTIONS_TABLE_SERVER, OptionTree::Server)),
        OPTIONS_TABLE_SESSION => session_scope(ctx),
        WINDOW_AND_PANE if ctx.args().has('p') => pane_scope(ctx),
        WINDOW_AND_PANE | OPTIONS_TABLE_WINDOW => window_scope(ctx),
        // Every option in the table has one of the scopes above.
        _ => Err(format!("unknown option: {name}")),
    }
}

/// An [`OptionAccess`] over maps, for unit tests. Trees hold views by
/// name. Sessions inherit from the global session tree, windows from
/// the global window tree, panes from the window `pane_windows` gives
/// (or the global window tree). A
/// change is logged in `changes` as text and made in the map, or fails
/// with `fail` when that is set.
#[cfg(test)]
#[derive(Default)]
pub struct TestOptions {
    pub trees: std::collections::HashMap<OptionTree, Vec<OptionView>>,
    pub pane_windows: Vec<(PaneId, WindowId)>,
    pub changes: Vec<String>,
    pub fail: Option<String>,
}

#[cfg(test)]
impl TestOptions {
    /// Adds a view to a tree.
    pub fn with(mut self, tree: OptionTree, view: OptionView) -> Self {
        let views = self.trees.entry(tree).or_default();
        views.retain(|v| v.name != view.name);
        views.push(view);
        views.sort_by(|a, b| a.name.cmp(&b.name));
        self
    }

    fn change(&mut self, tree: OptionTree, name: &str, text: String) -> Result<&mut OptionView, String> {
        if let Some(cause) = &self.fail {
            return Err(cause.clone());
        }
        self.changes.push(text);
        let views = self.trees.entry(tree).or_default();
        if !views.iter().any(|v| v.name == name) {
            views.push(OptionView {
                name: name.to_string(),
                user: name.starts_with('@'),
                string: true,
                ..OptionView::default()
            });
            views.sort_by(|a, b| a.name.cmp(&b.name));
        }
        Ok(views.iter_mut().find(|v| v.name == name).expect("added"))
    }
}

#[cfg(test)]
impl OptionAccess for TestOptions {
    fn parent(&self, tree: OptionTree) -> Option<OptionTree> {
        match tree {
            OptionTree::Server | OptionTree::GlobalSession | OptionTree::GlobalWindow => None,
            OptionTree::Session(_) => Some(OptionTree::GlobalSession),
            OptionTree::Window(_) => Some(OptionTree::GlobalWindow),
            OptionTree::Pane(p) => Some(
                self.pane_windows
                    .iter()
                    .find(|(pane, _)| *pane == p)
                    .map_or(OptionTree::GlobalWindow, |(_, w)| OptionTree::Window(*w)),
            ),
        }
    }

    fn get_only(&self, tree: OptionTree, name: &str) -> Option<OptionView> {
        self.trees.get(&tree)?.iter().find(|v| v.name == name).cloned()
    }

    fn get(&self, tree: OptionTree, name: &str) -> Option<OptionView> {
        self.get_only(tree, name)
            .or_else(|| self.get(self.parent(tree)?, name))
    }

    fn entries(&self, tree: OptionTree) -> Vec<OptionView> {
        self.trees.get(&tree).cloned().unwrap_or_default()
    }

    fn set_user(&mut self, tree: OptionTree, name: &str, value: &[u8], append: bool) {
        let text = format!("{tree:?} {name} = {}{}", String::from_utf8_lossy(value), if append { " (append)" } else { "" });
        let fail = self.fail.take();
        let view = self.change(tree, name, text).expect("no failure set");
        if append {
            view.value.extend_from_slice(value);
        } else {
            view.value = value.to_vec();
        }
        self.fail = fail;
    }

    fn set_from_string(
        &mut self,
        tree: OptionTree,
        name: &str,
        value: Option<&[u8]>,
        append: bool,
    ) -> Result<(), String> {
        let value = value.unwrap_or_default();
        let text = format!("{tree:?} {name} = {}{}", String::from_utf8_lossy(value), if append { " (append)" } else { "" });
        let view = self.change(tree, name, text)?;
        view.user = false;
        if append {
            view.value.extend_from_slice(value);
        } else {
            view.value = value.to_vec();
        }
        Ok(())
    }

    fn remove_or_default(&mut self, tree: OptionTree, name: &str, key: Option<&ArrayKey>) -> Result<(), String> {
        if let Some(cause) = &self.fail {
            return Err(cause.clone());
        }
        let key_text = key.map(|k| format!("[{k}]")).unwrap_or_default();
        self.changes.push(format!("{tree:?} {name}{key_text} unset"));
        if let Some(views) = self.trees.get_mut(&tree) {
            match key {
                Some(key) => {
                    for v in views.iter_mut().filter(|v| v.name == name) {
                        v.items.retain(|(k, _)| k != key);
                    }
                }
                None => views.retain(|v| v.name != name),
            }
        }
        Ok(())
    }

    fn array_assign(&mut self, tree: OptionTree, name: &str, value: &[u8], clear: bool) -> Result<(), String> {
        let text = format!("{tree:?} {name} assign {}{}", String::from_utf8_lossy(value), if clear { " (clear)" } else { "" });
        let view = self.change(tree, name, text)?;
        view.user = false;
        view.array = true;
        if clear {
            view.items.clear();
        }
        let next = view
            .items
            .iter()
            .filter_map(|(k, _)| match k {
                ArrayKey::Number(n) => Some(n + 1),
                ArrayKey::Name(_) => None,
            })
            .max()
            .unwrap_or(0);
        view.items.push((ArrayKey::Number(next), value.to_vec()));
        Ok(())
    }

    fn array_set(
        &mut self,
        tree: OptionTree,
        name: &str,
        key: &ArrayKey,
        value: &[u8],
        append: bool,
    ) -> Result<(), String> {
        let text = format!("{tree:?} {name}[{key}] = {}{}", String::from_utf8_lossy(value), if append { " (append)" } else { "" });
        let view = self.change(tree, name, text)?;
        view.user = false;
        view.array = true;
        match view.items.iter_mut().find(|(k, _)| k == key) {
            Some((_, v)) if append => v.extend_from_slice(value),
            Some((_, v)) => *v = value.to_vec(),
            None => view.items.push((key.clone(), value.to_vec())),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_for_keys_as_options_to_string() {
        let array = OptionView {
            array: true,
            items: vec![
                (ArrayKey::Number(0), b"a".to_vec()),
                (ArrayKey::Number(3), b"b c".to_vec()),
            ],
            ..OptionView::default()
        };
        assert_eq!(array.value_for(None), b"a b c");
        assert_eq!(array.value_for(Some(&ArrayKey::Number(3))), b"b c");
        assert_eq!(array.value_for(Some(&ArrayKey::Number(1))), b"");
        let one = OptionView {
            value: b"x".to_vec(),
            ..OptionView::default()
        };
        assert_eq!(one.value_for(Some(&ArrayKey::Number(1))), b"x");
    }

    #[test]
    fn test_options_inherit() {
        let o = TestOptions::default().with(
            OptionTree::GlobalWindow,
            OptionView {
                name: "mode-keys".into(),
                value: b"vi".to_vec(),
                ..OptionView::default()
            },
        );
        let pane = OptionTree::Pane(PaneId(1));
        assert!(o.get_only(pane, "mode-keys").is_none());
        assert_eq!(o.get(pane, "mode-keys").unwrap().value, b"vi");
    }
}
