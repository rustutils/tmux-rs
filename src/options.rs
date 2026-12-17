// Copyright (c) 2008 Nicholas Marriott <nicholas.marriott@gmail.com>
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

//! Options for the rest of tmux.
//!
//! [`store`] holds an option tree and its rules in safe Rust. This file
//! is the adapter: [`options`] is a tree plus the pointer to its parent,
//! held by the server (the three global trees) and by each session,
//! window and pane. The functions here keep options.c's names and
//! follow the parent pointers, so unconverted code keeps calling them.
//! [`COptions`] gives the store what is not converted yet: command lists,
//! keys, colours and styles.
//!
//! Entries ([`OptionsEntry`]) are borrowed from the tree they are in,
//! and must be looked up again after anything that may change it.
//! What has to happen after an option changes is in [`changes`].

pub mod access;
pub mod changes;
pub mod store;
pub mod table;

pub use self::changes::options_push_changes;
pub use self::store::{
    ArrayKey, MatchError, OptionEntry, OptionId, OptionKey, OptionStore, OptionTable,
    OptionTableEntry, OptionsError, OptionsExt, Value,
};
use crate::cmd::cmd_list_print;
use crate::cmd::parse::cmd_parse_from_string;
use crate::format::{FormatTree, format_expand};
use crate::hooks::monitor::HookMonitor;
use crate::keys::string::{key_string_lookup_key, key_string_lookup_string};
use crate::options::table::OPTIONS_TABLE;
use crate::style::{style_parse, style_parse_colour};
use crate::tmux::{GLOBAL_OPTIONS, GLOBAL_S_OPTIONS, GLOBAL_W_OPTIONS, checkshell};

// Option table entries, defined in options/store.rs.
pub type OptionsTableEntry = OptionTableEntry;

/// The option table with its map from names to IDs, shared by every tree.
pub static OPTION_TABLE: std::sync::LazyLock<OptionTable> =
    std::sync::LazyLock::new(|| OptionTable::new(&OPTIONS_TABLE));

/// The ID of a table option, found the first time this line runs.
/// Code that reads an option for every key or every redraw reads it by
/// ID ([`options_get_number_id`]), which compares no names.
macro_rules! option_id {
    ($name:literal) => {{
        static ID: std::sync::LazyLock<$crate::options::OptionId> =
            std::sync::LazyLock::new(|| {
                $crate::options::OPTION_TABLE
                    .id($name)
                    .expect(concat!("no option ", $name))
            });
        *ID
    }};
}
use std::ffi::{CStr, CString};
use std::ptr::null_mut;

pub(crate) use option_id;
use tmux_grid::GRID_DEFAULT_CELL;
use tmux_style::Style;
use tmux_types::Colour;

pub use crate::cmd::CmdList;
use crate::keys::codes::KEYC_UNKNOWN;
use crate::libc::fnmatch;

/// The parts of options that are still C-shaped code.
pub struct COptions;

impl OptionsExt for COptions {
    type Command = CmdList;
    type Style = Style;
    type Owner = *mut Options;
    type Monitor = HookMonitor;

    fn parse_command(s: &str) -> Result<CmdList, String> {
        // SAFETY: parsing a string does not touch option trees.
        match unsafe { cmd_parse_from_string(s, None) } {
            Ok(cmdlist) => Ok(cmdlist),
            Err(error) => Err(error.to_string_lossy().into_owned()),
        }
    }

    fn print_command(cmd: &CmdList) -> String {
        cmd_list_print(cmd, 0)
    }

    fn parse_key(s: &str) -> Option<i64> {
        let s = CString::new(s).ok()?;
        // SAFETY: s is a valid C string for the call.
        let key = unsafe { key_string_lookup_string(s.as_ptr().cast()) };
        (key != KEYC_UNKNOWN).then_some(key as i64)
    }

    fn print_key(key: i64) -> String {
        key_string_lookup_key(key as u64, 0)
    }

    fn parse_colour(s: &str) -> Option<i64> {
        Colour::parse(s).map(|c| i64::from(c.raw()))
    }

    fn print_colour(colour: i64) -> String {
        Colour::from_raw(colour as i32).to_string()
    }

    fn is_suitable_shell(value: &CStr) -> bool {
        checkshell(Some(value))
    }

    fn matches_pattern(pattern: &str, value: &CStr) -> bool {
        let Ok(pattern) = CString::new(pattern) else {
            return false;
        };
        // SAFETY: both are valid C strings for the call.
        unsafe { fnmatch(pattern.as_ptr().cast(), value.as_ptr().cast(), 0) == 0 }
    }

    fn is_valid_style(value: &CStr) -> bool {
        let mut sy = Style::DEFAULT;
        style_parse(&mut sy, &GRID_DEFAULT_CELL, value.to_bytes()).is_ok()
    }
}

/// An entry in an option tree.
pub type OptionsEntry = OptionEntry<COptions>;

/// An option tree and its parent, as C's struct Options.
pub struct Options {
    store: OptionStore<COptions>,
    parent: *mut Options,
}

/// The tree and the trees it inherits from, nearest first.
///
/// # Safety
/// `oo` and its parents must be valid, and nothing may change them while
/// the references are used.
unsafe fn options_chain<'a>(mut oo: *const Options) -> Vec<&'a OptionStore<COptions>> {
    unsafe {
        let mut chain = Vec::new();
        while !oo.is_null() {
            chain.push(&(*oo).store);
            oo = (*oo).parent;
        }
        chain
    }
}

/// A new empty tree with a parent, or null for a global tree.
pub unsafe fn options_create(parent: *mut Options) -> *mut Options {
    let oo = Box::into_raw(Box::new(Options {
        store: OptionStore::new(&OPTION_TABLE, null_mut()),
        parent,
    }));
    // SAFETY: oo was just allocated.
    unsafe { (*oo).store.set_owner(oo) };
    oo
}

/// Frees a tree and its entries.
pub unsafe fn options_free(oo: *mut Options) {
    unsafe { drop(Box::from_raw(oo)) }
}

pub unsafe fn options_get_parent(oo: *mut Options) -> *mut Options {
    unsafe { (*oo).parent }
}

pub fn options_set_parent(oo: &mut Options, parent: *mut Options) {
    oo.parent = parent;
}

impl Options {
    /// The entry in this tree, not looking at the parents.
    pub fn get_only(&self, name: &str) -> Option<&OptionsEntry> {
        self.store.get_only(name)
    }

    /// The entry in this tree, not looking at the parents, to change it.
    pub fn get_only_mut(&mut self, name: &str) -> Option<&mut OptionsEntry> {
        self.store.get_only_mut(name)
    }

    /// Every entry of the tree, in name order.
    pub fn entries(&self) -> impl Iterator<Item = &OptionsEntry> {
        self.store.entries()
    }

    /// Adds a table option with no value, replacing one with the same
    /// name.
    pub fn add_empty(&mut self, oe: &'static OptionTableEntry) -> &mut OptionsEntry {
        self.store.add_empty(oe)
    }

    /// Adds a table option with its default value, replacing one with the
    /// same name.
    pub fn set_default(&mut self, oe: &'static OptionTableEntry) -> &mut OptionsEntry {
        self.store.set_default(oe)
    }

    /// Sets a string option in this tree. With `append`, the value is
    /// added to the end of the value in this tree after the option's
    /// separator. Panics if the option is not a string.
    pub fn set_string(&mut self, name: &str, value: &[u8], append: bool) -> &mut OptionsEntry {
        self.store.set_string(name, value, append)
    }

    /// Sets a number option in this tree. Panics for a user option or an
    /// option that is not a number.
    pub fn set_number(&mut self, name: &str, value: i64) -> &mut OptionsEntry {
        self.store.set_number(name, value)
    }
}

/// The entry in this tree or the nearest parent.
///
/// # Safety
/// The parents of `oo` must be valid, and must not change while the
/// entry is used.
pub unsafe fn options_get<'a>(oo: &'a Options, name: &str) -> Option<&'a OptionsEntry> {
    unsafe { options_get_key(oo, OPTION_TABLE.key(name)) }
}

/// The entry in this tree or the nearest parent, to change it.
///
/// # Safety
/// The parents of `oo` must be valid, and nothing else may use them
/// while the entry is used.
pub unsafe fn options_get_mut<'a>(oo: &'a mut Options, name: &str) -> Option<&'a mut OptionsEntry> {
    let key = OPTION_TABLE.key(name);
    let mut tree: *mut Options = oo;
    unsafe {
        while !tree.is_null() {
            if let Some(o) = (*tree).store.get_mut(key) {
                return Some(o);
            }
            tree = (*tree).parent;
        }
        None
    }
}

/// The entry kept under `key` in the tree or the nearest parent.
///
/// # Safety
/// `oo` and its parents must be valid, and the entry must not be used
/// after its tree changes.
unsafe fn options_get_key<'a>(mut oo: *const Options, key: OptionKey<'_>) -> Option<&'a OptionsEntry> {
    unsafe {
        while !oo.is_null() {
            if let Some(o) = (*oo).store.get(key) {
                return Some(o);
            }
            oo = (*oo).parent;
        }
        None
    }
}

/// The default of a table option as text.
pub fn options_default_to_string(oe: &OptionTableEntry) -> String {
    oe.default_to_string::<COptions>()
}

/// Splits `name[key]` into the name and key.
pub fn options_parse(name: &str) -> Option<(String, Option<ArrayKey>)> {
    store::parse_option_name(name)
}

/// Finds an option by `name[key]` in a tree, or in it and its parents
/// without `only`, with the array key.
///
/// # Safety
/// As [`options_get`].
pub unsafe fn options_parse_get<'a>(
    oo: &'a Options,
    s: &str,
    only: bool,
) -> Option<(&'a OptionsEntry, Option<ArrayKey>)> {
    let (name, key) = options_parse(s)?;
    let o = if only { oo.get_only(&name) } else { unsafe { options_get(oo, &name) } };
    o.map(|o| (o, key))
}

/// The table entry with exactly this name.
pub fn options_search(name: &str) -> Option<&'static OptionTableEntry> {
    OPTION_TABLE.search(name).filter(|oe| oe.name == name)
}

/// The full name and array key an option name refers to, allowing
/// unique prefixes and old names.
pub fn options_match(s: &str) -> Result<(String, Option<ArrayKey>), MatchError> {
    store::match_option_name(&OPTIONS_TABLE, s)
}

/// A string option, from the tree or the nearest parent. Its value may
/// hold any bytes but NUL, as the store keeps it. Fatal if the option is
/// missing or not a string.
///
/// # Safety
/// `oo` must be a valid options tree, and the string must not be used
/// after the option changes.
pub unsafe fn options_get_string<'a>(oo: *const Options, name: &str) -> &'a CStr {
    unsafe {
        let Some(o) = options_get_key(oo, OPTION_TABLE.key(name)) else {
            fatalx_!("missing option {name}");
        };
        if !o.is_string() {
            fatalx_!("option {name} is not a string");
        }
        o.string().unwrap_or_default()
    }
}

/// Runs `f` on the server's global options. None before they exist (a
/// client, or a unit test without them).
fn with_global_options<R>(f: impl FnOnce(&Options) -> R) -> Option<R> {
    // SAFETY: GLOBAL_OPTIONS is null until the options are created at
    // startup and valid from then on, and only one thread uses it. `f`
    // only reads them, and nothing changes them while it runs.
    unsafe { GLOBAL_OPTIONS.as_ref() }.map(f)
}

/// A number option of the server's global options, for safe code that
/// has no option tree at hand. 0 before the global options exist (a
/// client, or a unit test without them). Panics if it is missing or not
/// a number, as `options_get_number`.
pub fn global_option_number(name: &str) -> i64 {
    with_global_options(|oo| {
        let Some(o) = oo.store.get(OPTION_TABLE.key(name)) else {
            fatalx_!("missing option {name}");
        };
        match o.number() {
            Some(n) if o.is_number() => n,
            _ => fatalx_!("option {name} is not a number"),
        }
    })
    .unwrap_or(0)
}

/// Copies of the items of a string array option of the server's global
/// options, in key order. Empty before the global options exist or
/// when there is no such option.
pub fn global_option_array_strings(name: &str) -> Vec<(ArrayKey, CString)> {
    with_global_options(|oo| {
        oo.store.get(OPTION_TABLE.key(name)).map(|o| {
            o.array_items()
                .filter_map(|(k, v)| Some((k.clone(), v.as_string()?.to_owned())))
                .collect()
        })
    })
    .flatten()
    .unwrap_or_default()
}

/// A number option by ID, from the tree or the nearest parent. Panics
/// if it is missing or not a number, as `options_get_number`.
///
/// # Safety
/// `oo` and its parents must be valid.
pub unsafe fn options_get_number_id(oo: *const Options, id: OptionId) -> i64 {
    unsafe {
        let o = options_get_key(oo, OptionKey::Table(id));
        match o.and_then(|o| o.number().filter(|_| o.is_number())) {
            Some(n) => n,
            None => fatalx_!("option {} is missing or not a number", OPTION_TABLE.entry(id).name),
        }
    }
}

/// A string option by ID, from the tree or the nearest parent, as
/// bytes without the NUL. Panics if it is missing or not a string, as
/// `options_get_string`.
///
/// # Safety
/// `oo` and its parents must be valid, and the bytes must not be used
/// after the option changes.
pub unsafe fn options_get_string_id<'a>(oo: *const Options, id: OptionId) -> &'a [u8] {
    unsafe {
        let o = options_get_key(oo, OptionKey::Table(id));
        match o.filter(|o| o.is_string()) {
            Some(o) => o.string().map_or(&b""[..], |s| s.to_bytes()),
            None => fatalx_!("option {} is missing or not a string", OPTION_TABLE.entry(id).name),
        }
    }
}

/// A number option. Fatal if the option is missing or not a number.
///
/// # Safety
/// `oo` must be a valid options tree.
pub unsafe fn options_get_number(oo: *const Options, name: &str) -> i64 {
    unsafe {
        let Some(o) = options_get_key(oo, OPTION_TABLE.key(name)) else {
            fatalx_!("missing option {name}");
        };
        match o.number() {
            Some(n) if o.is_number() => n,
            _ => fatalx_!("option {name} is not a number"),
        }
    }
}

/// A command option's list, as a new reference. Panics if the option is
/// missing or not a command, as C's `options_get_command` asserts.
///
/// # Safety
/// `oo` must be a valid options tree.
pub unsafe fn options_get_command(oo: *const Options, name: &str) -> CmdList {
    unsafe {
        let Some(o) = options_get_key(oo, OPTION_TABLE.key(name)) else {
            fatalx_!("missing option {name}");
        };
        match o.value().and_then(|v| v.as_command()) {
            Some(cmds) if o.is_command() => cmds.clone(),
            _ => fatalx_!("option {name} is not a command"),
        }
    }
}

/// A number option converted to `T`. Fatal if missing or not a number,
/// and panics if out of range for `T`.
///
/// # Safety
/// `oo` must be a valid options tree.
#[track_caller]
pub unsafe fn options_get_number_as<T: TryFrom<i64>>(oo: *const Options, name: &str) -> T {
    match T::try_from(unsafe { options_get_number(oo, name) }) {
        Ok(value) => value,
        Err(_) => panic!("option {name} out of range"),
    }
}

/// Sets a string option in a tree from format arguments, as
/// [`Options::set_string`].
macro_rules! options_set_string {
   ($oo:expr, $name:expr, $append:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::options::Options::set_string(
            &mut *$oo,
            $name,
            format!($fmt $(, $args)*).as_bytes(),
            $append,
        )
    };
}
pub(crate) use options_set_string;

/// The style in a string option, parsed and cached on the entry. A style
/// with formats is expanded with `ft` (if given) and parsed each time.
/// None if the option is missing, not a string or does not parse.
///
/// # Safety
///
/// `oo` must be a valid option tree.
pub unsafe fn options_string_to_style(oo: *mut Options, name: &str, ft: Option<&FormatTree>) -> Option<Style> {
    unsafe {
        let o = options_get_mut(&mut *oo, name).filter(|o| o.is_string())?;
        if let Some(sy) = o.cached_style() {
            return Some(*sy);
        }
        let s: CString = o.string().map(CStr::to_owned).unwrap_or_default();
        // A colour option is one colour, taken as the foreground.
        let parse = if o.table().is_some_and(OptionTableEntry::is_colour) {
            style_parse_colour
        } else {
            style_parse
        };
        log_debug!("options_string_to_style: {} is '{}'", name, s.to_string_lossy());

        let mut sy = Style::new(&GRID_DEFAULT_CELL);
        // A style without formats can be cached, one with formats must be
        // expanded again each time. As C, the cache is kept even when the
        // style does not parse.
        let cache = !s.to_bytes().windows(2).any(|w| w == b"#{");

        let parsed = if let Some(ft) = ft
            && !cache
        {
            let expanded = format_expand(ft, s.to_bytes());
            parse(&mut sy, &GRID_DEFAULT_CELL, expanded.to_bytes())
        } else {
            parse(&mut sy, &GRID_DEFAULT_CELL, s.to_bytes())
        };
        // Expanding formats ran other code, look the option up again.
        if let Some(o) = options_get_mut(&mut *oo, name) {
            o.store_style(sy, cache);
        }
        parsed.ok().map(|()| sy)
    }
}

/// Sets an option that is not an array from a string, checking the value
/// for the option's type. `oe` is null for a user option.
pub unsafe fn options_from_string(
    oo: *mut Options,
    oe: *const OptionsTableEntry,
    name: &str,
    value: Option<&[u8]>,
    append: bool,
) -> Result<(), OptionsError> {
    unsafe {
        let parents = options_chain((*oo).parent);
        (*oo).store.set_from_string(&parents, oe.as_ref(), name, value, append)
    }
}

/// Unsets option `name` in `oo`: a table option in a global tree goes
/// back to its default, others are removed. With a key, only that array
/// item is removed.
pub unsafe fn options_remove_or_default(
    oo: &mut Options,
    name: &str,
    key: Option<&ArrayKey>,
) -> Result<(), OptionsError> {
    unsafe {
        let global = std::ptr::eq(oo, GLOBAL_OPTIONS)
            || std::ptr::eq(oo, GLOBAL_S_OPTIONS)
            || std::ptr::eq(oo, GLOBAL_W_OPTIONS);
        oo.store.remove_or_default(name, key, global)
    }
}
