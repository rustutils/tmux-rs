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
//! The server's option trees as an [`OptionAccess`]: what a command
//! reaches through its context and a mode through its host. Trees are
//! named by [`OptionTree`], reads are [`OptionView`] snapshots, and a
//! change is made at once with the store's error.

use std::ptr::null;

use crate::OptionsTableEntry;
use crate::cmd::options_access::{MonitorView, OptionAccess, OptionTree, OptionView};
use crate::hook_monitor::{
    hooks_monitor_fired, hooks_monitor_get, hooks_monitor_to_string, monitor_target_string,
    option_tree_ptr,
};
use crate::hooks::hooks_is_event;
use crate::options::store::{ArrayKey, OPTIONS_TABLE_IS_HOOK};
use crate::options::{
    Options, OptionsEntry, options_array_assign, options_array_clear, options_array_keys,
    options_array_set, options_empty, options_entries, options_from_string, options_get,
    options_get_only, options_is_array, options_is_string, options_name, options_remove_or_default,
    options_search, options_set_string_bytes, options_table_entry, options_to_string,
};
use crate::window::pane_from_id;

/// The option trees of the server, reached through their holders'
/// registries.
#[derive(Clone, Copy, Debug, Default)]
pub struct ServerOptions;

/// A snapshot of an option entry.
///
/// # Safety
/// `o` must be a valid option entry.
unsafe fn option_view(o: *mut OptionsEntry) -> OptionView {
    unsafe {
        let name = options_name(o).to_string();
        let oe = options_table_entry(o);
        let array = options_is_array(o);
        let monitor = hooks_monitor_to_string(o).and_then(|text| {
            let (target, format) = hooks_monitor_get(o)?;
            let (fire_count, fire_time) = hooks_monitor_fired(o);
            Some(MonitorView {
                text,
                target: monitor_target_string(target),
                format,
                fire_count,
                fire_time,
            })
        });
        OptionView {
            event: oe.is_null() && hooks_is_event(&name),
            user: oe.is_null(),
            hook: !oe.is_null() && (*oe).flags & OPTIONS_TABLE_IS_HOOK != 0,
            array,
            string: options_is_string(o),
            value: if array { Vec::new() } else { options_to_string(o, None, false) },
            items: if array {
                options_array_keys(o)
                    .into_iter()
                    .map(|key| {
                        let value = options_to_string(o, Some(&key), false);
                        (key, value)
                    })
                    .collect()
            } else {
                Vec::new()
            },
            fire_count: (*o).fire_count(),
            fire_time: (*o).fire_time(),
            monitor,
            name,
        }
    }
}

/// The tree's pointer, or an error if its entity has gone (it cannot
/// while a command runs, the target holds it).
///
/// # Safety
/// The registries must hold valid entities.
unsafe fn option_tree(tree: OptionTree) -> Result<*mut Options, String> {
    // SAFETY: the caller's promise.
    let oo = unsafe { option_tree_ptr(tree) };
    debug_assert!(!oo.is_null(), "option tree {tree:?} has gone");
    if oo.is_null() { Err(format!("no such tree: {tree:?}")) } else { Ok(oo) }
}

/// The option called `name` in `oo`, made empty from the table if it is
/// not set there.
///
/// # Safety
/// `oo` must be a valid tree.
unsafe fn option_or_empty(oo: *mut Options, name: &str) -> Result<*mut OptionsEntry, String> {
    unsafe {
        let o = options_get_only(oo, name);
        if !o.is_null() {
            return Ok(o);
        }
        let parent = options_get(&mut *oo, name);
        let oe = if parent.is_null() { null() } else { options_table_entry(parent) };
        if oe.is_null() {
            return Err(format!("not an array: {name}"));
        }
        Ok(options_empty(oo, oe))
    }
}

// SAFETY (for every method): the server's thread is the only one that
// reaches option trees, the registries hold valid entities, and no tree
// is borrowed while a method runs.
impl OptionAccess for ServerOptions {
    fn parent(&self, tree: OptionTree) -> Option<OptionTree> {
        match tree {
            OptionTree::Server | OptionTree::GlobalSession | OptionTree::GlobalWindow => None,
            OptionTree::Session(_) => Some(OptionTree::GlobalSession),
            OptionTree::Window(_) => Some(OptionTree::GlobalWindow),
            // SAFETY: see above.
            OptionTree::Pane(id) => unsafe { pane_from_id(id).and_then(|wp| (*wp).window).map(OptionTree::Window) },
        }
    }

    fn get_only(&self, tree: OptionTree, name: &str) -> Option<OptionView> {
        // SAFETY: see above.
        unsafe {
            let oo = option_tree(tree).ok()?;
            let o = options_get_only(oo, name);
            (!o.is_null()).then(|| option_view(o))
        }
    }

    fn get(&self, tree: OptionTree, name: &str) -> Option<OptionView> {
        // SAFETY: see above.
        unsafe {
            let oo = option_tree(tree).ok()?;
            let o = options_get(&mut *oo, name);
            (!o.is_null()).then(|| option_view(o))
        }
    }

    fn entries(&self, tree: OptionTree) -> Vec<OptionView> {
        // SAFETY: see above.
        unsafe {
            let Ok(oo) = option_tree(tree) else {
                return Vec::new();
            };
            options_entries(oo).into_iter().map(|o| option_view(o)).collect()
        }
    }

    fn set_user(&mut self, tree: OptionTree, name: &str, value: &[u8], append: bool) {
        // SAFETY: see above.
        unsafe {
            if let Ok(oo) = option_tree(tree) {
                options_set_string_bytes(oo, name, value, append);
            }
        }
    }

    fn set_from_string(
        &mut self,
        tree: OptionTree,
        name: &str,
        value: Option<&[u8]>,
        append: bool,
    ) -> Result<(), String> {
        // SAFETY: see above.
        unsafe {
            let oo = option_tree(tree)?;
            let oe = options_search(name).map_or(null(), |oe| oe as *const OptionsTableEntry);
            options_from_string(oo, oe, name, value, append).map_err(|e| e.to_string())
        }
    }

    fn remove_or_default(&mut self, tree: OptionTree, name: &str, key: Option<&ArrayKey>) -> Result<(), String> {
        // SAFETY: see above.
        unsafe {
            let oo = option_tree(tree)?;
            let o = options_get_only(oo, name);
            if o.is_null() {
                return Ok(());
            }
            options_remove_or_default(o, key).map_err(|e| e.to_string())
        }
    }

    fn array_assign(&mut self, tree: OptionTree, name: &str, value: &[u8], clear: bool) -> Result<(), String> {
        // SAFETY: see above.
        unsafe {
            let o = option_or_empty(option_tree(tree)?, name)?;
            if clear {
                options_array_clear(o);
            }
            options_array_assign(o, value).map_err(|e| e.to_string())
        }
    }

    fn array_set(
        &mut self,
        tree: OptionTree,
        name: &str,
        key: &ArrayKey,
        value: &[u8],
        append: bool,
    ) -> Result<(), String> {
        // SAFETY: see above.
        unsafe {
            let o = option_or_empty(option_tree(tree)?, name)?;
            options_array_set(o, key, Some(value), append).map_err(|e| e.to_string())
        }
    }
}
