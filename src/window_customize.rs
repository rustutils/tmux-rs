// Copyright (c) 2020 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use crate::cmd_::options_access::OptionTree;
use crate::hook_monitor::option_tree_ptr;
use crate::customize_input::{self, BindingLook, EnvironInput, binding_is_changed};
use crate::customize_preview::{self, EnvironFacts, KeyFacts, OptionFacts, OptionKind, Para};
use crate::environ::{Environ, EnvironEntry, EnvironFlags};
use crate::sort::SortCriteria;
use crate::*;
use crate::options_::*;

static WINDOW_CUSTOMIZE_DEFAULT_FORMAT: &str = concat!(
    "#{?is_option,",
    "#{?option_is_global,,#[reverse](#{option_scope})#[default] }",
    "#[fg=themelightgrey]#[ignore]#{option_value}",
    "#{?option_unit, #{option_unit},}",
    ",",
    "#{?is_environment,",
    "#[fg=themelightgrey]#[ignore]#{environment_value}",
    ",",
    "#{key}",
    "}",
    "}"
);

static WINDOW_CUSTOMIZE_MENU_ITEMS: [menu_item; 8] = [
    menu_item::new("Select", '\r' as key_code, null_mut()),
    menu_item::new("Expand", keyc::KEYC_RIGHT as key_code, null_mut()),
    menu_item::new("", KEYC_NONE, null_mut()),
    menu_item::new("Tag", 't' as key_code, null_mut()),
    menu_item::new("Tag All", '\x14' as key_code, null_mut()),
    menu_item::new("Tag None", 'T' as key_code, null_mut()),
    menu_item::new("", KEYC_NONE, null_mut()),
    menu_item::new("Cancel", 'q' as key_code, null_mut()),
];

pub static WINDOW_CUSTOMIZE_MODE: window_mode = window_mode {
    name: "options-mode",
    flags: window_mode_flags::empty(),
    default_format: Some(WINDOW_CUSTOMIZE_DEFAULT_FORMAT),

    init: window_customize_init,
    free: window_customize_free,
    resize: window_customize_resize,
    key: Some(window_customize_key),
    update: None,
    style_changed: None,
    key_table: None,
    command: None,
    formats: None,
};

#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
enum window_customize_scope {
    WINDOW_CUSTOMIZE_NONE,
    WINDOW_CUSTOMIZE_KEY,
    WINDOW_CUSTOMIZE_SERVER,
    WINDOW_CUSTOMIZE_GLOBAL_SESSION,
    WINDOW_CUSTOMIZE_SESSION,
    WINDOW_CUSTOMIZE_GLOBAL_WINDOW,
    WINDOW_CUSTOMIZE_WINDOW,
    WINDOW_CUSTOMIZE_PANE,
    WINDOW_CUSTOMIZE_GLOBAL_ENVIRONMENT,
    WINDOW_CUSTOMIZE_SESSION_ENVIRONMENT,
}

/// Whether an option line is listed under the options or the hooks
/// (`window_customize_option_type`).
#[derive(Copy, Clone, Eq, PartialEq)]
enum window_customize_option_type {
    WINDOW_CUSTOMIZE_OPTIONS,
    WINDOW_CUSTOMIZE_HOOKS,
}

#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
enum window_customize_change {
    WINDOW_CUSTOMIZE_UNSET,
    WINDOW_CUSTOMIZE_RESET,
}

/// A line of the customize mode: an option or hook (or one item of an
/// array) in a tree, a key binding (its key line and the lines under it
/// share the value), or an environment variable.
#[derive(Clone, PartialEq, Eq)]
pub struct window_customize_itemdata {
    scope: window_customize_scope,
    /// Under the options or the hooks, for an option line.
    option_type: window_customize_option_type,
    /// The session of a session environment variable, as it was when the
    /// tree was built.
    environ_session: Option<SessionId>,
    /// The name of an environment variable as bytes (`name` is it as
    /// text, for prompts).
    environ_name: Vec<u8>,
    /// Whether the variable was hidden when the tree was built (3.8's
    /// `environ_flags`), the flag a new value gets when the variable has
    /// gone in the meantime.
    environ_hidden: bool,

    /// The key table of a key binding.
    table: Vec<u8>,
    key: key_code,

    /// The tree of an option, by IDs, as it was when the tree was built.
    /// None for a key binding.
    tree: Option<OptionTree>,
    /// The option's name, or the key's.
    name: String,
    /// The array key of an array item, None for a whole option.
    array_key: Option<ArrayKey>,
}

/// What a prompt of the customize mode holds: the mode's data, on which
/// it holds a reference, and the line it changes.
pub struct window_customize_prompt {
    data: *mut window_customize_modedata,
    item: window_customize_itemdata,
}

/// The customize mode's tree. A category's line has no item.
type CustomizeTree = mode_tree_data<window_customize_modedata, Option<window_customize_itemdata>>;

pub struct window_customize_modedata {
    wp: Option<PaneId>,
    dead: i32,
    references: i32,

    data: *mut CustomizeTree,
    format: *mut u8,
    /// H: options of the global trees are left out.
    hide_global: bool,
    /// C: options, array items and key bindings at their default are
    /// left out, and so are the environments (3.8).
    hide_default: bool,
    /// `PROMPT_ACCEPT` with -y: the confirm prompts take y at once.
    prompt_flags: prompt_flags,

    fs: cmd_find_state,
    change: window_customize_change,
}

impl window_customize_itemdata {
    /// Whether the line is a key binding.
    fn is_key(&self) -> bool {
        self.scope == window_customize_scope::WINDOW_CUSTOMIZE_KEY
    }

    /// Whether the line is an environment variable.
    fn is_environment(&self) -> bool {
        matches!(
            self.scope,
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_ENVIRONMENT
                | window_customize_scope::WINDOW_CUSTOMIZE_SESSION_ENVIRONMENT
        )
    }

    /// A line of an option or hook in `tree`.
    fn option(
        scope: window_customize_scope,
        option_type: window_customize_option_type,
        tree: Option<OptionTree>,
        name: &str,
        array_key: Option<ArrayKey>,
    ) -> Self {
        window_customize_itemdata {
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

    /// A line of a key binding in `table`.
    fn key(table: &[u8], key: key_code) -> Self {
        window_customize_itemdata {
            table: table.to_vec(),
            key,
            name: key_string_lookup_key(key, 0),
            ..Self::option(
                window_customize_scope::WINDOW_CUSTOMIZE_KEY,
                window_customize_option_type::WINDOW_CUSTOMIZE_OPTIONS,
                None,
                "",
                None,
            )
        }
    }

    /// A line of an environment variable: global, or of `session` for
    /// the session environment. `name` is empty for the item of a new
    /// variable's prompt.
    fn environment(
        scope: window_customize_scope,
        session: Option<SessionId>,
        name: &[u8],
        hidden: bool,
    ) -> Self {
        debug_assert!(matches!(
            scope,
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_ENVIRONMENT
                | window_customize_scope::WINDOW_CUSTOMIZE_SESSION_ENVIRONMENT
        ));
        window_customize_itemdata {
            environ_session: session,
            environ_name: name.to_vec(),
            environ_hidden: hidden,
            ..Self::option(
                scope,
                window_customize_option_type::WINDOW_CUSTOMIZE_OPTIONS,
                None,
                &String::from_utf8_lossy(name),
                None,
            )
        }
    }
}

/// The array key of an item, None for a whole option.
fn window_customize_item_key(item: &window_customize_itemdata) -> Option<ArrayKey> {
    item.array_key.clone()
}

/// The options of an item's tree, null for a key binding or a tree whose
/// session, window or pane is gone.
///
/// # Safety
/// As `option_tree_ptr`.
unsafe fn window_customize_item_options(item: &window_customize_itemdata) -> *mut options {
    unsafe { item.tree.map_or(null_mut(), |tree| option_tree_ptr(tree)) }
}

/// A tag for an option or array item that stays the same when the tree
/// is built again. Numeric keys go in the low bits, named keys are
/// hashed (C uses the address of the array item, which moves here).
unsafe fn window_customize_get_tag(
    o: *mut options_entry,
    key: Option<&ArrayKey>,
    oe: *const options_table_entry,
) -> u64 {
    unsafe {
        let Some(oe) = NonNull::new(oe.cast_mut()) else {
            return o.addr() as u64;
        };
        let offset = oe.offset_from_unsigned(
            NonNull::new((&raw const OPTIONS_TABLE) as *mut options_table_entry).unwrap(),
        ) as u64;
        match key {
            None => (2u64 << 62) | (offset << 32) | 1,
            Some(ArrayKey::Number(n)) => (2u64 << 62) | (offset << 32) | ((u64::from(*n) + 1) << 1) | 1,
            Some(ArrayKey::Name(name)) => {
                use std::hash::{Hash, Hasher};
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                name.hash(&mut hasher);
                (3u64 << 62) | (offset << 32) | (hasher.finish() & 0xffff_ffff)
            }
        }
    }
}

/// The options tree of a scope for the target in `fs`, by IDs. None for
/// no scope, a key binding, or a target without that part.
///
/// # Safety
/// `fs` must be a valid find state.
unsafe fn window_customize_get_tree(scope: window_customize_scope, fs: *mut cmd_find_state) -> Option<OptionTree> {
    unsafe {
        match scope {
            window_customize_scope::WINDOW_CUSTOMIZE_NONE | window_customize_scope::WINDOW_CUSTOMIZE_KEY => None,
            window_customize_scope::WINDOW_CUSTOMIZE_SERVER => Some(OptionTree::Server),
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_SESSION => Some(OptionTree::GlobalSession),
            window_customize_scope::WINDOW_CUSTOMIZE_SESSION => (*fs).s.map(OptionTree::Session),
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_WINDOW => Some(OptionTree::GlobalWindow),
            window_customize_scope::WINDOW_CUSTOMIZE_WINDOW => (*fs).w.map(OptionTree::Window),
            window_customize_scope::WINDOW_CUSTOMIZE_PANE => (*fs).wp.map(OptionTree::Pane),
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_ENVIRONMENT
            | window_customize_scope::WINDOW_CUSTOMIZE_SESSION_ENVIRONMENT => None,
        }
    }
}

unsafe fn window_customize_check_item(
    data: *mut window_customize_modedata,
    item: &window_customize_itemdata,
    mut fsp: *mut cmd_find_state,
) -> bool {
    unsafe {
        let mut fs: cmd_find_state = zeroed();

        if fsp.is_null() {
            fsp = &raw mut fs;
        }

        if cmd_find_valid_state(&raw mut (*data).fs) {
            cmd_find_copy_state(fsp, &raw mut (*data).fs);
        } else {
            cmd_find_from_pane(fsp, pane_ptr_from_id((*data).wp), cmd_find_flags::empty());
        }

        match item.scope {
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_ENVIRONMENT => true,
            window_customize_scope::WINDOW_CUSTOMIZE_SESSION_ENVIRONMENT => item.environ_session == (*fsp).s,
            _ => item.tree == window_customize_get_tree(item.scope, fsp),
        }
    }
}

/// The table name and a copy of the binding a key item refers to, None
/// when the binding is gone.
fn window_customize_get_key(item: &window_customize_itemdata) -> Option<(Vec<u8>, KeyBinding)> {
    let bd = key_bindings_get_by_name(&item.table, item.key)?;
    Some((item.table.clone(), bd))
}

/// Whether `item` is the current line's item.
///
/// # Safety
/// `data` must be the mode's data.
unsafe fn window_customize_is_current(data: *mut window_customize_modedata, item: &window_customize_itemdata) -> bool {
    unsafe {
        mode_tree_current_line((*data).data).is_some_and(|(current, _)| current.as_ref() == Some(item))
    }
}

/// Shows an error from a prompt as 3.8 does: the message with its first
/// letter upper case.
///
/// # Safety
/// `c` must be null or a live client.
unsafe fn window_customize_error(c: *mut client, message: &str) {
    unsafe {
        let mut chars = message.chars();
        let message: String = match chars.next() {
            Some(first) => first.to_uppercase().chain(chars).collect(),
            None => String::new(),
        };
        status_message_set!(c, -1, 1, false, false, "{message}");
    }
}

/// Whether an option or one of its array items differs from its default
/// (3.8's `window_customize_option_is_changed`). User options and options
/// with a monitor always count as changed.
///
/// # Safety
/// `o` must be a valid entry.
unsafe fn window_customize_option_is_changed(o: *mut options_entry, key: Option<&ArrayKey>) -> bool {
    unsafe {
        let oe = options_table_entry(o);
        if oe.is_null() || (*o).monitor().is_some() {
            return true;
        }
        if (*oe).flags & OPTIONS_TABLE_IS_ARRAY == 0 {
            return options_to_string(o, None, false) != options_default_to_string(&*oe).as_bytes();
        }
        // An array is compared with the default entry of a tree of its own.
        let oo = options_create(null_mut());
        let defaults = options_default(oo, oe);
        let changed = match key {
            Some(key) if !options_array_has(o, key) || !options_array_has(defaults, key) => {
                options_array_has(o, key) != options_array_has(defaults, key)
            }
            _ => options_to_string(o, key, false) != options_to_string(defaults, key, false),
        };
        options_free(oo);
        changed
    }
}

/// Whether a key binding differs from the table's default binding for
/// its key (3.8's `window_customize_key_is_changed`).
fn window_customize_key_is_changed(table: &[u8], bd: &KeyBinding) -> bool {
    // SAFETY: a binding's list is live while the copy holds it, and
    // cmd_list_print returns a new string, freed here.
    let printed = |bd: &KeyBinding| unsafe {
        let s = cmd_list_print(&*bd.cmds.as_ptr(), 0);
        let bytes = CStr::from_ptr(s.cast()).to_bytes().to_vec();
        free_(s);
        bytes
    };
    let command = printed(bd);
    let look = BindingLook {
        repeat: bd.repeat,
        note: bd.note.as_deref(),
        command: &command,
    };
    let default = key_bindings_get_default(table, bd.key);
    let default_command = default.as_ref().map(printed);
    let default_look = default.as_ref().zip(default_command.as_ref()).map(|(dd, command)| BindingLook {
        repeat: dd.repeat,
        note: dd.note.as_deref(),
        command,
    });
    binding_is_changed(&look, default_look.as_ref())
}

/// A copy of the environment an environment item is in, None for
/// another item or a session that has gone.
///
/// # Safety
/// The item's session, if any, must be live or gone from the registry.
unsafe fn window_customize_item_environ(item: &window_customize_itemdata) -> Option<Environ> {
    unsafe {
        match item.scope {
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_ENVIRONMENT => {
                Some(crate::environ::global_environ_copy())
            }
            window_customize_scope::WINDOW_CUSTOMIZE_SESSION_ENVIRONMENT => item
                .environ_session
                .and_then(|id| session_from_id(id))
                .map(|s| (*(*s).environ).clone()),
            _ => None,
        }
    }
}

/// Changes the environment an environment item is in: the global one, or
/// its session's. Nothing happens for a session that has gone.
///
/// # Safety
/// As `window_customize_item_environ`.
unsafe fn window_customize_change_environ(item: &window_customize_itemdata, f: impl FnOnce(&mut Environ)) {
    unsafe {
        match item.scope {
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_ENVIRONMENT => crate::environ::global_environ_change(f),
            window_customize_scope::WINDOW_CUSTOMIZE_SESSION_ENVIRONMENT => {
                if let Some(s) = item.environ_session.and_then(|id| session_from_id(id)) {
                    f(std::rc::Rc::make_mut(&mut (*s).environ));
                }
            }
            _ => (),
        }
    }
}

unsafe fn window_customize_scope_text(
    scope: window_customize_scope,
    fs: *mut cmd_find_state,
) -> *mut u8 {
    unsafe {
        let mut idx: u32 = 0;

        match scope {
            window_customize_scope::WINDOW_CUSTOMIZE_PANE => {
                window_pane_index((*fs).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut()), &raw mut idx);
                format_nul!("pane {}", idx)
            }
            window_customize_scope::WINDOW_CUSTOMIZE_SESSION
            | window_customize_scope::WINDOW_CUSTOMIZE_SESSION_ENVIRONMENT => {
                format_nul!("session {}", (*(*fs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut())).name)
            }
            window_customize_scope::WINDOW_CUSTOMIZE_WINDOW => {
                format_nul!("window {}", winlink_of((*fs).wl).idx)
            }
            _ => xstrdup_(c"").as_ptr(),
        }
    }
}

/// How an option is listed: a hook of the table, an option with a
/// monitor, a user option named after an event, or an option.
///
/// # Safety
/// `o` must be a valid entry.
unsafe fn window_customize_option_kind(o: *mut options_entry) -> OptionKind {
    unsafe {
        let oe = options_table_entry(o);
        let name = options_name(o);
        if !oe.is_null() && (*oe).flags & OPTIONS_TABLE_IS_HOOK != 0 {
            OptionKind::Hook
        } else if (*o).monitor().is_some() {
            OptionKind::Monitor
        } else if name.starts_with('@') && crate::hooks::hooks_is_event(name) {
            OptionKind::UserHook
        } else {
            OptionKind::Option
        }
    }
}

unsafe fn window_customize_build_array(
    data: *mut window_customize_modedata,
    top: TreeItemId,
    scope: window_customize_scope,
    option_type: window_customize_option_type,
    tree: Option<OptionTree>,
    o: *mut options_entry,
    ft: *mut format_tree,
) -> u32 {
    unsafe {
        let oe = options_table_entry(o);
        let mut count = 0;

        for key in options_array_keys(o) {
            if (*data).hide_default && !window_customize_option_is_changed(o, Some(&key)) {
                continue;
            }
            let name: String = format!("{}[{}]", options_name(o), key);

            format_add!(ft, "option_name", "{}", name);
            let value = options_to_string(o, Some(&key), false);
            format_add_bytes(ft, b"option_value", &value);

            let item =
                window_customize_itemdata::option(scope, option_type, tree, options_name(o), Some(key.clone()));

            let text: *mut u8 = format_expand(ft, (*data).format);
            let tag = window_customize_get_tag(o, Some(&key), oe);
            mode_tree_add(
                (*data).data,
                Some(top),
                Some(item),
                tag,
                &name,
                text,
                None,
            );
            free_(text);
            count += 1;
        }
        count
    }
}

unsafe fn window_customize_build_option(
    data: *mut window_customize_modedata,
    top: TreeItemId,
    scope: window_customize_scope,
    o: *mut options_entry,
    ft: *mut format_tree,
    filter: *const u8,
    fs: *mut cmd_find_state,
    option_type: window_customize_option_type,
) -> u32 {
    unsafe {
        let oe = options_table_entry(o);
        let name: &str = options_name(o);

        let mut global: i32 = 0;
        let mut array: i32 = 0;

        let kind = window_customize_option_kind(o);
        let is_hook_type = option_type == window_customize_option_type::WINDOW_CUSTOMIZE_HOOKS;
        if kind.is_hook() != is_hook_type {
            return 0;
        }
        if !oe.is_null() && (*oe).flags & OPTIONS_TABLE_IS_ARRAY != 0 {
            array = 1;
        }

        if scope == window_customize_scope::WINDOW_CUSTOMIZE_SERVER
            || scope == window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_SESSION
            || scope == window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_WINDOW
        {
            global = 1;
        }
        if (*data).hide_global && global != 0 {
            return 0;
        }
        if (*data).hide_default && !window_customize_option_is_changed(o, None) {
            return 0;
        }

        format_add!(ft, "option_name", "{}", name);
        format_add!(ft, "option_is_global", "{global}");
        format_add!(ft, "option_is_array", "{array}");
        format_add!(ft, "option_is_hook", "{}", (kind == OptionKind::Hook) as i32);
        format_add!(ft, "option_is_monitor", "{}", (kind == OptionKind::Monitor) as i32);

        let mut text = window_customize_scope_text(scope, fs);
        format_add!(ft, "option_scope", "{}", _s(text));
        free_(text);

        if let Some(unit) = oe.as_ref().and_then(|oe| oe.unit) {
            format_add!(ft, "option_unit", "{}", unit);
        } else {
            format_add!(ft, "option_unit", "{}", "");
        }

        let monitor = if kind == OptionKind::Monitor {
            crate::hook_monitor::hooks_monitor_to_string(o).unwrap_or_default()
        } else {
            String::new()
        };
        format_add!(ft, "option_monitor", "{monitor}");

        if array == 0 {
            let value = options_to_string(o, None, false);
            format_add_bytes(ft, b"option_value", &value);
        }

        if !filter.is_null() {
            let expanded = format_expand(ft, filter);
            if !format_true(expanded) {
                free_(expanded);
                return 0;
            }
            free_(expanded);
        }
        // The tree the option was found in is the scope's.
        let tree = window_customize_get_tree(scope, fs);
        debug_assert_eq!(tree.map_or(null_mut(), |tree| option_tree_ptr(tree)), options_owner(o));
        let item = window_customize_itemdata::option(scope, option_type, tree, name, None);

        if array != 0 {
            text = null_mut();
        } else {
            text = format_expand(ft, (*data).format);
        }
        let tag = window_customize_get_tag(o, None, oe);
        let top = mode_tree_add(
            (*data).data,
            Some(top),
            Some(item),
            tag,
            name,
            text,
            Some(false),
        );
        free_(text);

        if array == 0 {
            return 1;
        }
        1 + window_customize_build_array(data, top, scope, option_type, tree, o, ft)
    }
}

unsafe fn window_customize_find_user_options(
    oo: *mut options,
    list: &mut Vec<&str>
) {
    unsafe {
        for o in options_entries(oo) {
            let name = options_name(o);
            if !name.starts_with('@') {
                continue;
            }
            if list.contains(&name) {
                continue;
            }
            list.push(name);
        }
    }
}

unsafe fn window_customize_build_options(
    data: *mut window_customize_modedata,
    title: *const u8,
    tag: u64,
    scope0: window_customize_scope,
    oo0: *mut options,
    scope1: window_customize_scope,
    oo1: *mut options,
    scope2: window_customize_scope,
    oo2: *mut options,
    ft: *mut format_tree,
    filter: *const u8,
    fs: *mut cmd_find_state,
    option_type: window_customize_option_type,
) {
    unsafe {
        let mut list = Vec::new();
        let mut count = 0;

        let top = mode_tree_add(
            (*data).data,
            None,
            None,
            tag,
            cstr_to_str(title),
            null_mut(),
            Some(false),
        );
        mode_tree_no_tag((*data).data, top);

        // We get the options from the first tree, but build it using the
        // values from the other two. Any tree can have user options so we need
        // to build a separate list of them.

        window_customize_find_user_options(oo0, &mut list);
        if !oo1.is_null() {
            window_customize_find_user_options(oo1, &mut list);
        }
        if !oo2.is_null() {
            window_customize_find_user_options(oo2, &mut list);
        }

        // Each user option is looked up from the most specific tree
        // down, starting afresh for each name (3.8).
        for li in list {
            let mut o = null_mut();
            if !oo2.is_null() {
                o = options_get(&mut *oo2, li);
            }
            if o.is_null() && !oo1.is_null() {
                o = options_get(&mut *oo1, li);
            }
            if o.is_null() {
                o = options_get(&mut *oo0, li);
            }
            let scope = if options_owner(o) == oo2 {
                scope2
            } else if options_owner(o) == oo1 {
                scope1
            } else {
                scope0
            };
            count += window_customize_build_option(data, top, scope, o, ft, filter, fs, option_type);
        }

        for loop_ in options_entries(oo0) {
            let name = options_name(loop_);
            if name.starts_with('@') {
                continue;
            }
            let o = if !oo2.is_null() {
                options_get(&mut *oo2, name)
            } else if !oo1.is_null() {
                options_get(&mut *oo1, name)
            } else {
                loop_
            };
            let scope = if options_owner(o) == oo2 {
                scope2
            } else if options_owner(o) == oo1 {
                scope1
            } else {
                scope0
            };
            count += window_customize_build_option(data, top, scope, o, ft, filter, fs, option_type);
        }
        if (*data).hide_default && count == 0 {
            mode_tree_remove((*data).data, top);
        }
    }
}

unsafe fn window_customize_build_keys(
    data: *mut window_customize_modedata,
    kt: &[u8],
    _ft: *mut format_tree,
    filter: *const u8,
    fs: *mut cmd_find_state,
    number: i32,
) {
    unsafe {
        let tag: u64 = (1u64 << 62) | ((number as u64) << 54) | 1;

        let title: *mut u8 = format_nul!("Key Table - {}", String::from_utf8_lossy(kt));
        let top = mode_tree_add(
            (*data).data,
            None,
            None,
            tag,
            cstr_to_str(title),
            null_mut(),
            Some(false),
        );
        mode_tree_no_tag((*data).data, top);
        free_(title);

        let ft = format_create_from_state(null_mut(), null_mut(), fs);
        format_add!(ft, "is_option", "0");
        format_add!(ft, "is_key", "1");
        format_add!(ft, "is_environment", "0");

        let mut count = 0;
        for bd in key_bindings_list(kt) {
            if (*data).hide_default && !window_customize_key_is_changed(kt, &bd) {
                continue;
            }
            format_add!(ft, "key", "{}", key_string_lookup_key(bd.key, 0),);
            if let Some(note) = &bd.note {
                format_add_bytes(ft, b"key_note", note);
            }
            if !filter.is_null() {
                let expanded = format_expand(ft, filter);
                if !format_true(expanded) {
                    free_(expanded);
                    continue;
                }
                free_(expanded);
            }

            let item = window_customize_itemdata::key(kt, bd.key);

            let expanded = format_expand(ft, (*data).format);
            let child = mode_tree_add(
                (*data).data,
                Some(top),
                Some(item.clone()),
                // C tags the item with the binding's address. The serial
                // stands for it: kept by changes in place, new for a new
                // binding.
                (1u64 << 63) | bd.serial,
                // The format may expand to bytes that are not UTF-8.
                &cstr_to_string_lossy(expanded),
                null_mut(),
                Some(false),
            );
            free_(expanded);

            let tmp = cmd_list_print(&*bd.cmds.as_ptr(), 0);
            let mut text = format_nul!("#[fg=themelightgrey]#[ignore]{}", _s(tmp));
            free_(tmp);
            let mut mti = mode_tree_add(
                (*data).data,
                Some(child),
                Some(item.clone()),
                tag | (bd.key << 3) | 1,
                "Command",
                text,
                None,
            );
            mode_tree_draw_as_parent((*data).data, mti);
            mode_tree_no_tag((*data).data, mti);
            free_(text);

            if let Some(note) = &bd.note {
                text = format_nul!("#[fg=themelightgrey]#[ignore]{}", String::from_utf8_lossy(note));
            } else {
                text = xstrdup(c!("")).as_ptr();
            }
            mti = mode_tree_add(
                (*data).data,
                Some(child),
                Some(item.clone()),
                tag | (bd.key << 3) | (1 << 1) | 1,
                "Note",
                text,
                None,
            );
            mode_tree_draw_as_parent((*data).data, mti);
            mode_tree_no_tag((*data).data, mti);
            free_(text);

            let flag = if bd.repeat { "on" } else { "off" };
            text = format_nul!("#[fg=themelightgrey]#[ignore]{flag}");
            mti = mode_tree_add(
                (*data).data,
                Some(child),
                Some(item.clone()),
                tag | (bd.key << 3) | (2 << 1) | 1,
                "Repeat",
                text,
                None,
            );
            mode_tree_draw_as_parent((*data).data, mti);
            mode_tree_no_tag((*data).data, mti);
            free_(text);
            count += 1;
        }

        format_free(ft);
        if (*data).hide_default && count == 0 {
            mode_tree_remove((*data).data, top);
        }
    }
}

/// A category of environment variables, global or of the target's
/// session (`window_customize_build_environment`). A removed variable is
/// listed as -NAME without a value.
///
/// # Safety
/// `data` must be the mode's data, `ft` a format tree and `fs` a valid
/// find state.
unsafe fn window_customize_build_environment(
    data: *mut window_customize_modedata,
    title: &str,
    tag: u64,
    scope: window_customize_scope,
    env: &Environ,
    ft: *mut format_tree,
    filter: *const u8,
    fs: *mut cmd_find_state,
) {
    unsafe {
        if (*data).hide_default {
            return;
        }
        let top = mode_tree_add((*data).data, None, None, tag, title, null_mut(), Some(false));
        mode_tree_no_tag((*data).data, top);

        let global = scope == window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_ENVIRONMENT;
        format_add!(ft, "is_option", "0");
        format_add!(ft, "is_key", "0");
        format_add!(ft, "is_environment", "1");
        format_add!(ft, "environment_is_global", "{}", global as i32);
        let text = window_customize_scope_text(scope, fs);
        format_add!(ft, "environment_scope", "{}", _s(text));
        free_(text);

        for envent in env.iter() {
            format_add_bytes(ft, b"environment_name", envent.name());
            format_add!(ft, "environment_hidden", "{}", envent.is_hidden() as i32);
            format_add!(ft, "environment_removed", "{}", envent.value().is_none() as i32);
            format_add_bytes(ft, b"environment_value", envent.value().unwrap_or_default());

            if !filter.is_null() {
                let expanded = format_expand(ft, filter);
                if !format_true(expanded) {
                    free_(expanded);
                    continue;
                }
                free_(expanded);
            }

            let item = window_customize_itemdata::environment(
                scope,
                if global { None } else { (*fs).s },
                envent.name(),
                envent.is_hidden(),
            );
            let name = item.name.clone();
            let (line, text) = match envent.value() {
                None => (format!("-{name}"), null_mut()),
                Some(_) => (name, format_expand(ft, (*data).format)),
            };
            mode_tree_add(
                (*data).data,
                Some(top),
                Some(item),
                window_customize_environ_tag(global, envent.name()),
                &line,
                text,
                Some(false),
            );
            free_(text);
        }
    }
}

/// A tag for an environment variable that stays the same when the tree
/// is built again: its name hashed, with the scope (C uses the entry's
/// address). Bit 56 is never set in an option's tag.
fn window_customize_environ_tag(global: bool, name: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut hasher);
    (2u64 << 62) | (1 << 56) | (u64::from(global) << 55) | (hasher.finish() & 0xffff_ffff)
}

unsafe fn window_customize_build(
    data: NonNull<window_customize_modedata>,
    _: &SortCriteria,
    _: *mut u64,
    filter: *const u8,
) {
    unsafe {
        let data = data.as_ptr();
        let mut fs: cmd_find_state = zeroed();

        if cmd_find_valid_state(&raw mut (*data).fs) {
            cmd_find_copy_state(&raw mut fs, &raw mut (*data).fs);
        } else {
            cmd_find_from_pane(&raw mut fs, pane_ptr_from_id((*data).wp), cmd_find_flags::empty());
        }

        let mut ft = format_create_from_state(null_mut(), null_mut(), &raw mut fs);
        format_add!(ft, "is_option", "1");
        format_add!(ft, "is_key", "0");
        format_add!(ft, "is_environment", "0");
        let options = window_customize_option_type::WINDOW_CUSTOMIZE_OPTIONS;
        let hooks = window_customize_option_type::WINDOW_CUSTOMIZE_HOOKS;
        let session_options = (*fs.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut())).options;
        let window_options = (*fs.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut())).options;
        let pane_options = (*fs.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).options;

        window_customize_build_options(
            data,
            c!("Server Options"),
            (3u64 << 62) | ((OPTIONS_TABLE_SERVER as u64) << 1) | 1,
            window_customize_scope::WINDOW_CUSTOMIZE_SERVER,
            GLOBAL_OPTIONS,
            window_customize_scope::WINDOW_CUSTOMIZE_NONE,
            null_mut(),
            window_customize_scope::WINDOW_CUSTOMIZE_NONE,
            null_mut(),
            ft,
            filter,
            &raw mut fs,
            options,
        );
        window_customize_build_options(
            data,
            c!("Session Options"),
            (3u64 << 62) | ((OPTIONS_TABLE_SESSION as u64) << 1) | 1,
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_SESSION,
            GLOBAL_S_OPTIONS,
            window_customize_scope::WINDOW_CUSTOMIZE_SESSION,
            session_options,
            window_customize_scope::WINDOW_CUSTOMIZE_NONE,
            null_mut(),
            ft,
            filter,
            &raw mut fs,
            options,
        );
        window_customize_build_options(
            data,
            c!("Window & Pane Options"),
            (3u64 << 62) | ((OPTIONS_TABLE_WINDOW as u64) << 1) | 1,
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_WINDOW,
            GLOBAL_W_OPTIONS,
            window_customize_scope::WINDOW_CUSTOMIZE_WINDOW,
            window_options,
            window_customize_scope::WINDOW_CUSTOMIZE_PANE,
            pane_options,
            ft,
            filter,
            &raw mut fs,
            options,
        );
        window_customize_build_options(
            data,
            c!("Session Hooks"),
            (3u64 << 62) | (1 << 8) | ((OPTIONS_TABLE_SESSION as u64) << 1) | 1,
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_SESSION,
            GLOBAL_S_OPTIONS,
            window_customize_scope::WINDOW_CUSTOMIZE_SESSION,
            session_options,
            window_customize_scope::WINDOW_CUSTOMIZE_NONE,
            null_mut(),
            ft,
            filter,
            &raw mut fs,
            hooks,
        );
        window_customize_build_options(
            data,
            c!("Window & Pane Hooks"),
            (3u64 << 62) | (1 << 8) | ((OPTIONS_TABLE_WINDOW as u64) << 1) | 1,
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_WINDOW,
            GLOBAL_W_OPTIONS,
            window_customize_scope::WINDOW_CUSTOMIZE_WINDOW,
            window_options,
            window_customize_scope::WINDOW_CUSTOMIZE_PANE,
            pane_options,
            ft,
            filter,
            &raw mut fs,
            hooks,
        );
        window_customize_build_environment(
            data,
            "Global Environment",
            (3u64 << 62) | (2 << 8) | 1,
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_ENVIRONMENT,
            &crate::environ::global_environ_copy(),
            ft,
            filter,
            &raw mut fs,
        );
        if let Some(s) = fs.s.and_then(|id| session_from_id(id)) {
            let env = (*s).environ.clone();
            window_customize_build_environment(
                data,
                "Session Environment",
                (3u64 << 62) | (2 << 8) | 3,
                window_customize_scope::WINDOW_CUSTOMIZE_SESSION_ENVIRONMENT,
                &env,
                ft,
                filter,
                &raw mut fs,
            );
        }

        format_free(ft);
        ft = format_create_from_state(null_mut(), null_mut(), &raw mut fs);
        format_add!(ft, "is_environment", "0");

        let mut i = 0;
        for kt in key_bindings_table_names() {
            if !key_bindings_list(&kt).is_empty() {
                window_customize_build_keys(data, &kt, ft, filter, &raw mut fs, i);
                i += 1;
                if i == 256 {
                    break;
                }
            }
        }

        format_free(ft);
    }
}

/// Writes the paragraphs of a preview from the cursor, one after the
/// other, and stops at the first that does not fit in `sy` rows, as 3.8
/// returns at the first write that fails. A value is in theme light grey,
/// as 3.8's `window_customize_write_value` writes it.
///
/// # Safety
/// `ctx` must be a started context with the cursor at the preview.
unsafe fn window_customize_write(ctx: *mut screen_write_ctx, sx: u32, sy: u32, paras: &[Para]) {
    unsafe {
        let s = (*ctx).s;
        let (cx, cy) = ((*s).cx, (*s).cy);
        if sy == 0 {
            return;
        }
        let mut grey = GRID_DEFAULT_CELL;
        grey.fg = tmux_types::colour_theme(2);
        // The rows left below the cursor.
        let left = || sy.saturating_sub((*s).cy - cy);

        for para in paras {
            let fits = match para {
                Para::Text(text) => screen_write_text!(ctx, cx, sx, left(), 0, &GRID_DEFAULT_CELL, "{}", text),
                Para::Value { label, value } => {
                    let rows = left();
                    let y = (*s).cy;
                    rows != 0
                        && screen_write_text!(ctx, cx, sx, rows, 1, &GRID_DEFAULT_CELL, "{}", label)
                        && (*s).cy - y < rows
                        && screen_write_text!(ctx, cx, sx, rows - ((*s).cy - y), 0, &grey, "{}", value)
                }
                Para::Example { label, cell } => {
                    screen_write_text!(ctx, cx, sx, left(), 1, &GRID_DEFAULT_CELL, "{}", label)
                        && screen_write_text!(ctx, cx, sx, left(), 0, cell, "EXAMPLE")
                }
                Para::Gap { past_last } => {
                    screen_write_cursormove(ctx, cx as i32, (*s).cy as i32 + 1, 0);
                    let last = cy + sy - 1;
                    if *past_last { (*s).cy <= last } else { (*s).cy < last }
                }
            };
            if !fits {
                return;
            }
        }
    }
}

/// The preview of a key binding (`window_customize_draw_key`).
///
/// # Safety
/// `ctx` must be a started context with the cursor at the preview.
unsafe fn window_customize_draw_key(item: &window_customize_itemdata, ctx: *mut screen_write_ctx, sx: u32, sy: u32) {
    unsafe {
        let Some((kt, bd)) = window_customize_get_key(item) else {
            return;
        };
        let print = |cmds: &CmdList| {
            let cmd = cmd_list_print(&*cmds.as_ptr(), 0);
            let text = cstr_to_string_lossy(cmd);
            free_(cmd);
            text
        };
        let facts = KeyFacts {
            note: bd.note.as_deref().map(|n| String::from_utf8_lossy(n).into_owned()),
            table: String::from_utf8_lossy(&kt).into_owned(),
            repeat: bd.repeat,
            command: print(&bd.cmds),
            default_command: key_bindings_get_default(&kt, bd.key).map(|d| print(&d.cmds)),
        };
        window_customize_write(ctx, sx, sy, &customize_preview::key_paras(&facts));
    }
}

/// The preview of an option or hook (`window_customize_draw_option`):
/// the facts about it collected for `customize_preview`.
///
/// # Safety
/// `data` must be the mode's data and `ctx` a started context with the
/// cursor at the preview.
unsafe fn window_customize_draw_option(
    data: *mut window_customize_modedata,
    item: &window_customize_itemdata,
    ctx: *mut screen_write_ctx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let mut fs: cmd_find_state = zeroed();
        if !window_customize_check_item(data, item, &raw mut fs) {
            return;
        }
        let name = item.name.as_str();
        let key = window_customize_item_key(item);
        let oo = window_customize_item_options(item);
        if oo.is_null() {
            return;
        }
        let o = options_get(&mut *oo, name);
        if o.is_null() {
            return;
        }
        let oe = options_table_entry(o).as_ref();
        let kind = window_customize_option_kind(o);
        let ft = format_create_from_state(null_mut(), null_mut(), &raw mut fs);

        let lossy = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        let value_bytes = options_to_string(o, key.as_ref(), false);
        let mut facts = OptionFacts {
            kind,
            in_table: oe.is_some(),
            description: oe.and_then(|oe| oe.text),
            scope: match oe {
                None => "user",
                Some(oe) if oe.scope & (OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE)
                    == (OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE) => "window and pane",
                Some(oe) if oe.scope & OPTIONS_TABLE_WINDOW != 0 => "window",
                Some(oe) if oe.scope & OPTIONS_TABLE_SESSION != 0 => "session",
                Some(_) => "server",
            },
            monitor: crate::hook_monitor::hooks_monitor_to_string(o),
            is_array: oe.is_some_and(|oe| oe.flags & OPTIONS_TABLE_IS_ARRAY != 0),
            array_key: key.as_ref().map(ToString::to_string),
            value: lossy(&value_bytes),
            unit: oe.and_then(|oe| oe.unit),
            ..Default::default()
        };
        if let Some(oe) = oe
            && key.is_none()
        {
            facts.default_value = Some(options_default_to_string(oe).to_string());
        }
        if oe.is_none_or(|oe| oe.type_ == OptionType::String) {
            let value = xstrdup_bytes(&value_bytes);
            let expanded = format_expand(ft, value);
            facts.expanded = Some(cstr_to_string_lossy(expanded));
            free_(expanded);
            free_(value);
        }
        if let Some(oe) = oe {
            if oe.type_ == OptionType::Choice {
                facts.choices = Some(oe.choices);
            }
            if oe.type_ == OptionType::Colour {
                let mut gc = GRID_DEFAULT_CELL;
                gc.fg = options_get_number___::<i32>(&*oo, name);
                facts.colour = Some(gc);
            }
            if oe.flags & OPTIONS_TABLE_IS_COLOUR != 0 {
                let mut gc = GRID_DEFAULT_CELL;
                style_apply(&mut gc, oo, name, ft);
                facts.colour_string = Some(gc);
            }
            if oe.flags & OPTIONS_TABLE_IS_STYLE != 0 {
                let mut gc = GRID_DEFAULT_CELL;
                style_apply(&mut gc, oo, name, ft);
                facts.style = Some(gc);
            }
        }
        if kind.is_hook() {
            let (count, time) = if kind == OptionKind::Monitor {
                crate::hook_monitor::hooks_monitor_fired(o)
            } else {
                ((*o).fire_count(), (*o).fire_time())
            };
            facts.fire_count = count;
            if time != 0 {
                let tft = format_create(null_mut(), null_mut(), FORMAT_NONE, format_flags::empty());
                format_add_time(tft, b"hook_fire_time", time);
                let text = format_expand(tft, c!("#{t/p:hook_fire_time}"));
                facts.fire_time = Some(cstr_to_string_lossy(text));
                free_(text);
                format_free(tft);
            }
        }

        let (wo, go) = if facts.is_array {
            (null_mut(), null_mut())
        } else {
            match item.scope {
                window_customize_scope::WINDOW_CUSTOMIZE_PANE => {
                    let wo = options_get_parent(oo);
                    (wo, options_get_parent(wo))
                }
                window_customize_scope::WINDOW_CUSTOMIZE_WINDOW | window_customize_scope::WINDOW_CUSTOMIZE_SESSION => {
                    (null_mut(), options_get_parent(oo))
                }
                _ => (null_mut(), null_mut()),
            }
        };
        if !wo.is_null() && options_owner(o) != wo {
            let parent = options_get_only(wo, name);
            if !parent.is_null() {
                facts.window_value = Some((winlink_of(fs.wl).idx as u32, lossy(&options_to_string(parent, None, false))));
            }
        }
        if !go.is_null() && options_owner(o) != go {
            let parent = options_get_only(go, name);
            if !parent.is_null() {
                facts.global_value = Some(lossy(&options_to_string(parent, None, false)));
            }
        }

        window_customize_write(ctx, sx, sy, &customize_preview::option_paras(&facts));
        format_free(ft);
    }
}

/// The preview of an environment variable
/// (`window_customize_draw_environment`).
///
/// # Safety
/// `data` must be the mode's data and `ctx` a started context with the
/// cursor at the preview.
unsafe fn window_customize_draw_environment(
    data: *mut window_customize_modedata,
    item: &window_customize_itemdata,
    ctx: *mut screen_write_ctx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let mut fs: cmd_find_state = zeroed();
        if !window_customize_check_item(data, item, &raw mut fs) {
            return;
        }
        let global = crate::environ::global_environ_copy();
        let global_item = item.scope == window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_ENVIRONMENT;
        let session_env;
        let env: &Environ = if global_item {
            &global
        } else {
            let Some(s) = item.environ_session.and_then(|id| session_from_id(id)) else {
                return;
            };
            session_env = (*s).environ.clone();
            &session_env
        };
        let name = item.environ_name.as_slice();
        let Some(envent) = env.find(name) else {
            return;
        };
        let lossy = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        let facts = EnvironFacts {
            global: global_item,
            hidden: envent.is_hidden(),
            value: envent.value().map(lossy),
            global_entry: global.find(name).map(|parent| parent.value().map(lossy)),
        };
        window_customize_write(ctx, sx, sy, &customize_preview::environ_paras(&facts));
    }
}

unsafe fn window_customize_draw(
    data: NonNull<window_customize_modedata>,
    item: &Option<window_customize_itemdata>,
    ctx: *mut screen_write_ctx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let data = data.as_ptr();
        let Some(item) = item else {
            return;
        };

        if item.is_key() {
            window_customize_draw_key(item, ctx, sx, sy);
        } else if item.is_environment() {
            window_customize_draw_environment(data, item, ctx, sx, sy);
        } else {
            window_customize_draw_option(data, item, ctx, sx, sy);
        }
    }
}

unsafe fn window_customize_menu(data: NonNull<window_customize_modedata>, c: *mut client, key: key_code) {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*data.as_ptr()).wp);

        let Some(wme) = (*wp).modes.first().copied().and_then(NonNull::new) else {
            return;
        };

        if (*wme.as_ptr()).data != data.as_ptr().cast() {
            return;
        }

        window_customize_key(wme, c, null_mut(), None, key, null_mut());
    }
}

unsafe fn window_customize_height(_data: NonNull<window_customize_modedata>, _height: u32) -> u32 {
    12
}

pub unsafe fn window_customize_init(
    wme: NonNull<window_mode_entry>,
    fs: *mut cmd_find_state,
    args: *mut args,
) -> *mut screen {
    unsafe {
        let wp = pane_ptr_from_id((*wme.as_ptr()).wp);
        let mut s: *mut screen = null_mut();

        let data: *mut window_customize_modedata = xcalloc1() as *mut window_customize_modedata;
        (*wme.as_ptr()).data = data.cast();
        (*data).wp = pane_id_from_ptr(wp);
        (*data).references = 1;

        memcpy__(&raw mut (*data).fs, fs);

        if args.is_null() || !args_has(args, 'F') {
            (*data).format = xstrdup__(WINDOW_CUSTOMIZE_DEFAULT_FORMAT);
        } else {
            (*data).format = xstrdup(args_get_(args, 'F')).as_ptr();
        }
        if !args.is_null() && args_has(args, 'y') {
            (*data).prompt_flags = prompt_flags::PROMPT_ACCEPT;
        }

        (*data).data = mode_tree_start(
            wp,
            args,
            ModeTreeCallbacks {
                build: window_customize_build,
                draw: window_customize_draw,
                search: None,
                menu: Some(window_customize_menu),
                height: Some(window_customize_height),
                key: None,
                swap: None,
                help: Some(&crate::mode_tree::help::CUSTOMIZE),
            },
            NonNull::new(data).unwrap(),
            WINDOW_CUSTOMIZE_MENU_ITEMS.as_slice(),
            &[],
            &raw mut s,
        );
        mode_tree_zoom((*data).data, args);

        mode_tree_build((*data).data);
        mode_tree_draw(&mut *(*data).data);

        s
    }
}

pub unsafe fn window_customize_destroy(data: *mut window_customize_modedata) {
    unsafe {
        (*data).references -= 1;
        if (*data).references != 0 {
            return;
        }

        free_((*data).format);

        free_(data);
    }
}

pub unsafe fn window_customize_free(wme: NonNull<window_mode_entry>) {
    unsafe {
        let data: *mut window_customize_modedata = (*wme.as_ptr()).data.cast();

        if data.is_null() {
            return;
        }

        (*data).dead = 1;
        mode_tree_free((*data).data);
        window_customize_destroy(data);
    }
}

pub unsafe fn window_customize_resize(wme: NonNull<window_mode_entry>, sx: u32, sy: u32) {
    unsafe {
        let data: *mut window_customize_modedata = (*wme.as_ptr()).data.cast();

        mode_tree_resize((*data).data, sx, sy);
    }
}

pub unsafe fn window_customize_free_callback(modedata: NonNull<window_customize_modedata>) {
    unsafe {
        window_customize_destroy(modedata.as_ptr());
    }
}

/// Frees a prompt's box and gives back its reference on the mode.
///
/// # Safety
/// `prompt` must come from `Box::into_raw` and hold a reference on its
/// mode's data.
pub unsafe fn window_customize_free_item_callback(prompt: NonNull<window_customize_prompt>) {
    unsafe {
        let prompt = Box::from_raw(prompt.as_ptr());
        window_customize_destroy(prompt.data);
    }
}

pub unsafe fn window_customize_set_option_callback(
    c: *mut client,
    prompt: NonNull<window_customize_prompt>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let data = (*prompt.as_ptr()).data;
        let item = &(*prompt.as_ptr()).item;

        let oo: *mut options = window_customize_item_options(item);
        let name = item.name.as_str();

        let mut key = window_customize_item_key(item);

        if s.is_null() || *s == b'\0' || (*data).dead != 0 {
            return 0;
        }
        if !window_customize_check_item(data, item, null_mut()) || oo.is_null() {
            return 0;
        }
        let o = options_get(&mut *oo, name);
        if o.is_null() {
            return 0;
        }
        let oe = options_table_entry(o);

        if !oe.is_null() && (*oe).flags & OPTIONS_TABLE_IS_ARRAY != 0 {
            // A new item goes at the first free number.
            let key = key.get_or_insert_with(|| {
                let free = (0..u32::MAX).find(|&i| !options_array_has(o, &ArrayKey::Number(i)));
                ArrayKey::Number(free.unwrap_or(u32::MAX))
            });
            let value = CStr::from_ptr(s.cast()).to_bytes();
            if let Err(err) = options_array_set(o, key, Some(value), false) {
                window_customize_error(c, &err.to_string());
                return 0;
            }
        } else if let Err(err) =
            options_from_string(oo, oe, name, Some(CStr::from_ptr(s.cast()).to_bytes()), false)
        {
            window_customize_error(c, &err.to_string());
            return 0;
        }
        if item.option_type == window_customize_option_type::WINDOW_CUSTOMIZE_HOOKS && name.starts_with('@') {
            hooks_add_event(name);
        }

        options_push_changes(name);
        mode_tree_build((*data).data);
        mode_tree_draw(&mut *(*data).data);
        (*pane_ptr_from_id((*data).wp)).flags |= window_pane_flags::PANE_REDRAW;

        0
    }
}

pub unsafe fn window_customize_set_option(
    c: *mut client,
    data: *mut window_customize_modedata,
    item: &window_customize_itemdata,
    global: i32,
    mut pane: i32,
) {
    unsafe {
        let key = window_customize_item_key(item);

        let name = item.name.as_str();
        let mut space = c!("");
        let mut fs: cmd_find_state = zeroed();

        if !window_customize_check_item(data, item, &raw mut fs) {
            return;
        }
        let oo = window_customize_item_options(item);
        if oo.is_null() {
            return;
        }
        let o = options_get(&mut *oo, name);
        if o.is_null() {
            return;
        }

        let oe = options_table_entry(o);
        if !oe.is_null() && !(*oe).scope & OPTIONS_TABLE_PANE != 0 {
            pane = 0;
        }
        let scope: window_customize_scope;
        let tree: Option<OptionTree>;
        if !oe.is_null() && (*oe).flags & OPTIONS_TABLE_IS_ARRAY != 0 {
            scope = item.scope;
            tree = item.tree;
        } else {
            if global != 0 {
                match item.scope {
                    window_customize_scope::WINDOW_CUSTOMIZE_NONE
                    | window_customize_scope::WINDOW_CUSTOMIZE_KEY
                    | window_customize_scope::WINDOW_CUSTOMIZE_SERVER
                    | window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_SESSION
                    | window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_WINDOW
                    | window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_ENVIRONMENT
                    | window_customize_scope::WINDOW_CUSTOMIZE_SESSION_ENVIRONMENT => {
                        scope = item.scope;
                    }
                    window_customize_scope::WINDOW_CUSTOMIZE_SESSION => {
                        scope = window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_SESSION;
                    }
                    window_customize_scope::WINDOW_CUSTOMIZE_WINDOW
                    | window_customize_scope::WINDOW_CUSTOMIZE_PANE => {
                        scope = window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_WINDOW;
                    }
                }
            } else {
                match item.scope {
                    window_customize_scope::WINDOW_CUSTOMIZE_NONE
                    | window_customize_scope::WINDOW_CUSTOMIZE_KEY
                    | window_customize_scope::WINDOW_CUSTOMIZE_SERVER
                    | window_customize_scope::WINDOW_CUSTOMIZE_SESSION
                    | window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_ENVIRONMENT
                    | window_customize_scope::WINDOW_CUSTOMIZE_SESSION_ENVIRONMENT => scope = item.scope,
                    window_customize_scope::WINDOW_CUSTOMIZE_WINDOW
                    | window_customize_scope::WINDOW_CUSTOMIZE_PANE => {
                        if pane != 0 {
                            scope = window_customize_scope::WINDOW_CUSTOMIZE_PANE;
                        } else {
                            scope = window_customize_scope::WINDOW_CUSTOMIZE_WINDOW;
                        }
                    }
                    window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_SESSION => {
                        scope = window_customize_scope::WINDOW_CUSTOMIZE_SESSION;
                    }
                    window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_WINDOW => {
                        if pane != 0 {
                            scope = window_customize_scope::WINDOW_CUSTOMIZE_PANE;
                        } else {
                            scope = window_customize_scope::WINDOW_CUSTOMIZE_WINDOW;
                        }
                    }
                }
            }

            if scope == item.scope {
                tree = item.tree;
            } else {
                tree = window_customize_get_tree(scope, &raw mut fs);
            }
        }
        let oo = tree.map_or(null_mut(), |tree| option_tree_ptr(tree));
        if oo.is_null() {
            return;
        }

        if !oe.is_null() && (*oe).type_ == OptionType::Flag {
            let flag: i32 = options_get_number___(&*oo, name);
            options_set_number(oo, name, (flag == 0) as i64);
        } else if !oe.is_null() && (*oe).type_ == OptionType::Choice {
            let mut choice: u32 = options_get_number___(&*oo, name);
            #[expect(clippy::needless_borrow, reason = "false positive")]
            if choice as usize + 1 >= (&(*oe).choices).len() {
                choice = 0;
            } else {
                choice += 1;
            }
            options_set_number(oo, name, choice as i64);
        } else {
            let text = window_customize_scope_text(scope, &raw mut fs);
            if *text != b'\0' {
                space = c!(", for ");
            } else if scope != window_customize_scope::WINDOW_CUSTOMIZE_SERVER {
                space = c!(", global");
            }
            let prompt = if !oe.is_null() && (*oe).flags & OPTIONS_TABLE_IS_ARRAY != 0 {
                match &key {
                    None => format_nul!("({}[+]{}{}) ", name, _s(space), _s(text)),
                    Some(key) => format_nul!("({}[{}]{}{}) ", name, key, _s(space), _s(text)),
                }
            } else {
                format_nul!("({}{}{}) ", name, _s(space), _s(text))
            };
            free_(text);

            let value = xstrdup_bytes(&options_to_string(o, key.as_ref(), false));

            let new_item = Box::new(window_customize_prompt {
                data,
                item: window_customize_itemdata::option(scope, item.option_type, tree, name, key),
            });

            (*data).references += 1;
            mode_tree_set_prompt(
                (*data).data,
                c,
                prompt,
                value,
                PromptType::Command,
                prompt_flags::PROMPT_NOFORMAT,
                window_customize_set_option_callback,
                window_customize_free_item_callback,
                Box::into_raw(new_item),
            );

            free_(prompt);
            free_(value);
        }
    }
}

pub unsafe fn window_customize_unset_option(
    data: *mut window_customize_modedata,
    item: &window_customize_itemdata,
) {
    unsafe {
        if !window_customize_check_item(data, item, null_mut()) {
            return;
        }

        let o = options_get(&mut *window_customize_item_options(item), item.name.as_str());
        if o.is_null() {
            return;
        }
        let key = window_customize_item_key(item);
        if key.is_some() && window_customize_is_current(data, item) {
            mode_tree_up((*data).data, 0);
        }
        _ = options_remove_or_default(o, key.as_ref());
    }
}

pub unsafe fn window_customize_reset_option(
    data: *mut window_customize_modedata,
    item: &window_customize_itemdata,
) {
    unsafe {
        if !window_customize_check_item(data, item, null_mut()) {
            return;
        }
        if item.array_key.is_some() {
            return;
        }

        let mut oo = window_customize_item_options(item);
        while !oo.is_null() {
            let o = options_get_only(oo, item.name.as_str());
            if !o.is_null() {
                _ = options_remove_or_default(o, None);
            }
            oo = options_get_parent(oo);
        }
    }
}

pub unsafe fn window_customize_set_command_callback(
    c: *mut client,
    prompt: NonNull<window_customize_prompt>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let data = (*prompt.as_ptr()).data;
        let item = &(*prompt.as_ptr()).item;
        if s.is_null() || *s == b'\0' || (*data).dead != 0 {
            return 0;
        }
        let Some((kt, bd)) = window_customize_get_key(item) else {
            return 0;
        };

        let cmdlist = match cmd_parse_from_string(CStr::from_ptr(s.cast()).to_bytes(), None) {
            Ok(cmdlist) => cmdlist,
            Err(pr_error) => {
                let msg = pr_error.to_string_lossy().into_owned();
                let mut chars: Vec<u8> = msg.into_bytes();
                if let Some(first) = chars.first_mut() {
                    *first = first.to_ascii_uppercase();
                }
                let msg = String::from_utf8(chars).unwrap_or_default();
                status_message_set!(c, -1, 1, false, false, "{}", msg);
                return 0;
            }
        };
        // SAFETY: the parser returns a new list with one reference, which
        // goes to the binding.
        let cmds = CmdList::from_raw(NonNull::new(cmdlist).expect("parsed commands"));
        key_bindings_set_commands(&kt, bd.key, cmds);

        mode_tree_build((*data).data);
        mode_tree_draw(&mut *(*data).data);
        (*pane_ptr_from_id((*data).wp)).flags |= window_pane_flags::PANE_REDRAW;

        0
    }
}

pub unsafe fn window_customize_set_note_callback(
    _c: *mut client,
    prompt: NonNull<window_customize_prompt>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let data = (*prompt.as_ptr()).data;
        let item = &(*prompt.as_ptr()).item;
        if s.is_null() || *s == b'\0' || (*data).dead != 0 {
            return 0;
        }
        let Some((kt, bd)) = window_customize_get_key(item) else {
            return 0;
        };

        let note = CStr::from_ptr(s.cast()).to_bytes();
        key_bindings_add(&kt, bd.key, Some(note), false, None);

        mode_tree_build((*data).data);
        mode_tree_draw(&mut *(*data).data);
        (*pane_ptr_from_id((*data).wp)).flags |= window_pane_flags::PANE_REDRAW;

        0
    }
}

pub unsafe fn window_customize_set_key(
    c: *mut client,
    data: *mut window_customize_modedata,
    item: &window_customize_itemdata,
) {
    unsafe {
        let key = item.key;
        let Some((kt, bd)) = window_customize_get_key(item) else {
            return;
        };

        let prompt: *mut u8;
        let value: *mut u8;
        let s = mode_tree_get_current_name((*data).data);
        if s == "Repeat" {
            key_bindings_set_repeat(&kt, bd.key, !bd.repeat);
        } else if s == "Command" {
            prompt = format_nul!("({}) ", key_string_lookup_key(key, 0));
            value = cmd_list_print(&*bd.cmds.as_ptr(), 0);

            let new_item = Box::new(window_customize_prompt {
                data,
                item: window_customize_itemdata::key(&item.table, key),
            });

            (*data).references += 1;
            mode_tree_set_prompt(
                (*data).data,
                c,
                prompt,
                value,
                PromptType::Command,
                prompt_flags::PROMPT_NOFORMAT,
                window_customize_set_command_callback,
                window_customize_free_item_callback,
                Box::into_raw(new_item),
            );
            free_(prompt);
            free_(value);
        } else if s == "Note" {
            prompt = format_nul!("({}) ", key_string_lookup_key(key, 0));

            let new_item = Box::new(window_customize_prompt {
                data,
                item: window_customize_itemdata::key(&item.table, key),
            });

            (*data).references += 1;
            let note_cstr = CString::new(bd.note.clone().unwrap_or_default()).unwrap_or_default();
            mode_tree_set_prompt(
                (*data).data,
                c,
                prompt,
                note_cstr.as_ptr().cast(),
                PromptType::Command,
                prompt_flags::PROMPT_NOFORMAT,
                window_customize_set_note_callback,
                window_customize_free_item_callback,
                Box::into_raw(new_item),
            );
            free_(prompt);
        }
    }
}

pub unsafe fn window_customize_unset_key(
    data: *mut window_customize_modedata,
    item: &window_customize_itemdata,
) {
    unsafe {
        let Some((kt, bd)) = window_customize_get_key(item) else {
            return;
        };

        if window_customize_is_current(data, item) {
            mode_tree_up((*data).data, 0);
        }
        key_bindings_remove(&kt, bd.key);
    }
}

pub unsafe fn window_customize_reset_key(
    data: *mut window_customize_modedata,
    item: &window_customize_itemdata,
) {
    unsafe {
        let Some((kt, bd)) = window_customize_get_key(item) else {
            return;
        };

        let dd = key_bindings_get_default(&kt, bd.key);
        if dd.as_ref().is_some_and(|dd| dd.cmds.as_ptr() == bd.cmds.as_ptr()) {
            return;
        }
        if dd.is_none() && window_customize_is_current(data, item) {
            mode_tree_up((*data).data, 0);
        }
        key_bindings_reset(&kt, bd.key);
    }
}

/// Builds the tree again and redraws after a prompt changed something.
///
/// # Safety
/// `data` must be the mode's data.
unsafe fn window_customize_changed(data: *mut window_customize_modedata) {
    unsafe {
        mode_tree_build((*data).data);
        mode_tree_draw(&mut *(*data).data);
        (*pane_ptr_from_id((*data).wp)).flags |= window_pane_flags::PANE_REDRAW;
    }
}

/// Opens a prompt of the mode for `item`, holding a reference on the
/// mode until the prompt is freed.
///
/// # Safety
/// `data` must be the mode's data, `c` null or a live client.
unsafe fn window_customize_prompt_for(
    c: *mut client,
    data: *mut window_customize_modedata,
    prompt: &str,
    input: &[u8],
    callback: unsafe fn(*mut client, NonNull<window_customize_prompt>, *const u8, crate::prompt::KeyResult) -> i32,
    item: window_customize_itemdata,
) {
    unsafe {
        let prompt = CString::new(prompt).unwrap_or_default();
        let input = CString::new(input).unwrap_or_default();
        let new_item = Box::new(window_customize_prompt { data, item });
        (*data).references += 1;
        mode_tree_set_prompt(
            (*data).data,
            c,
            prompt.as_ptr().cast(),
            input.as_ptr().cast(),
            PromptType::Command,
            prompt_flags::PROMPT_NOFORMAT,
            callback,
            window_customize_free_item_callback,
            Box::into_raw(new_item),
        );
    }
}

/// Sets an environment variable to the answer, keeping the flags it has
/// now, or those it had when the prompt opened if it has gone.
pub unsafe fn window_customize_set_environment_callback(
    _c: *mut client,
    prompt: NonNull<window_customize_prompt>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let data = (*prompt.as_ptr()).data;
        let item = &(*prompt.as_ptr()).item;
        // An empty answer sets an empty value (3.8).
        if s.is_null() || (*data).dead != 0 {
            return 0;
        }
        if !window_customize_check_item(data, item, null_mut()) {
            return 0;
        }
        let value = CStr::from_ptr(s.cast()).to_bytes().to_vec();
        window_customize_change_environ(item, |env| {
            let hidden = env.find(&item.environ_name).map_or(item.environ_hidden, EnvironEntry::is_hidden);
            let flags = if hidden { EnvironFlags::HIDDEN } else { EnvironFlags::empty() };
            env.set(&item.environ_name, value, flags);
        });
        window_customize_changed(data);
        0
    }
}

/// s on a variable sets it where it is, S and W in the global
/// environment (`window_customize_set_environment`).
///
/// # Safety
/// `data` must be the mode's data, `c` null or a live client.
unsafe fn window_customize_set_environment(
    c: *mut client,
    data: *mut window_customize_modedata,
    item: &window_customize_itemdata,
    global: bool,
) {
    unsafe {
        let mut fs: cmd_find_state = zeroed();
        if !window_customize_check_item(data, item, &raw mut fs) {
            return;
        }
        let Some(env) = window_customize_item_environ(item) else {
            return;
        };
        let Some(envent) = env.find(&item.environ_name) else {
            return;
        };
        let (scope, session) = if global {
            (window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_ENVIRONMENT, None)
        } else {
            (item.scope, item.environ_session)
        };

        let text = window_customize_scope_text(scope, &raw mut fs);
        let text_str = cstr_to_string_lossy(text);
        free_(text);
        let space = if !text_str.is_empty() {
            ", for "
        } else if scope == window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_ENVIRONMENT {
            ", global"
        } else {
            ""
        };
        window_customize_prompt_for(
            c,
            data,
            &format!("({}{space}{text_str}) ", item.name),
            envent.value().unwrap_or_default(),
            window_customize_set_environment_callback,
            window_customize_itemdata::environment(scope, session, &item.environ_name, envent.is_hidden()),
        );
    }
}

/// u on a variable takes it out of its environment
/// (`window_customize_unset_environment`).
///
/// # Safety
/// `data` must be the mode's data.
unsafe fn window_customize_unset_environment(data: *mut window_customize_modedata, item: &window_customize_itemdata) {
    unsafe {
        if !window_customize_check_item(data, item, null_mut()) {
            return;
        }
        if window_customize_item_environ(item).is_none_or(|env| env.find(&item.environ_name).is_none()) {
            return;
        }
        if window_customize_is_current(data, item) {
            mode_tree_up((*data).data, 0);
        }
        window_customize_change_environ(item, |env| env.unset(&item.environ_name));
    }
}

/// Sets a new user option or hook from "@name value".
pub unsafe fn window_customize_add_option_callback(
    c: *mut client,
    prompt: NonNull<window_customize_prompt>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let data = (*prompt.as_ptr()).data;
        let item = &(*prompt.as_ptr()).item;
        if s.is_null() || *s == b'\0' || (*data).dead != 0 {
            return 0;
        }
        if !window_customize_check_item(data, item, null_mut()) {
            return 0;
        }
        let hooks = item.option_type == window_customize_option_type::WINDOW_CUSTOMIZE_HOOKS;
        let Some((name, value)) = customize_input::first_word_and_rest(CStr::from_ptr(s.cast()).to_bytes()) else {
            window_customize_error(c, "User option must be @name value");
            return 0;
        };
        let name = match std::str::from_utf8(name).ok().map(options_match) {
            Some(Ok((name, None))) if name.starts_with('@') => name,
            _ => {
                let what = if hooks { "hook" } else { "option" };
                window_customize_error(c, &format!("User {what} name must start with @"));
                return 0;
            }
        };
        let oo = window_customize_item_options(item);
        if oo.is_null() {
            return 0;
        }
        // User options, user hooks and monitors are all strings.
        options_set_string_bytes(oo, &name, value, false);
        if hooks {
            hooks_add_event(&name);
        }
        options_push_changes(&name);
        window_customize_changed(data);
        0
    }
}

/// s on Server Options and the other option and hook categories asks
/// for a new user option or hook (`window_customize_add_option`).
///
/// # Safety
/// `data` must be the mode's data, `c` null or a live client.
unsafe fn window_customize_add_option(
    c: *mut client,
    data: *mut window_customize_modedata,
    scope: window_customize_scope,
    tree: Option<OptionTree>,
    option_type: window_customize_option_type,
) {
    unsafe {
        let what = if option_type == window_customize_option_type::WINDOW_CUSTOMIZE_HOOKS {
            "hook"
        } else {
            "option"
        };
        window_customize_prompt_for(
            c,
            data,
            &format!("New user {what}: "),
            b"@",
            window_customize_add_option_callback,
            window_customize_itemdata::option(scope, option_type, tree, "", None),
        );
    }
}

/// Sets or clears a variable from "NAME=value" or "-NAME".
pub unsafe fn window_customize_add_environment_callback(
    c: *mut client,
    prompt: NonNull<window_customize_prompt>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let data = (*prompt.as_ptr()).data;
        let item = &(*prompt.as_ptr()).item;
        if s.is_null() || *s == b'\0' || (*data).dead != 0 {
            return 0;
        }
        if !window_customize_check_item(data, item, null_mut()) {
            return 0;
        }
        match customize_input::parse_environ(CStr::from_ptr(s.cast()).to_bytes()) {
            Err(err) => {
                window_customize_error(c, &err.to_string());
                return 0;
            }
            Ok(EnvironInput::Clear(name)) => window_customize_change_environ(item, |env| env.clear(name)),
            Ok(EnvironInput::Set { name, value }) => {
                window_customize_change_environ(item, |env| env.set(name, value, EnvironFlags::empty()));
            }
        }
        window_customize_changed(data);
        0
    }
}

/// s on an environment's category asks for a new variable
/// (`window_customize_add_environment`).
///
/// # Safety
/// `data` must be the mode's data, `c` null or a live client.
unsafe fn window_customize_add_environment(
    c: *mut client,
    data: *mut window_customize_modedata,
    scope: window_customize_scope,
    session: Option<SessionId>,
) {
    unsafe {
        window_customize_prompt_for(
            c,
            data,
            "New environment: ",
            b"",
            window_customize_add_environment_callback,
            window_customize_itemdata::environment(scope, session, b"", false),
        );
    }
}

/// Binds a key from "key command".
pub unsafe fn window_customize_add_key_callback(
    c: *mut client,
    prompt: NonNull<window_customize_prompt>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let data = (*prompt.as_ptr()).data;
        let item = &(*prompt.as_ptr()).item;
        if s.is_null() || *s == b'\0' || (*data).dead != 0 {
            return 0;
        }
        let Some((keystr, command)) = customize_input::first_word_and_rest(CStr::from_ptr(s.cast()).to_bytes())
        else {
            window_customize_error(c, "Key binding must be key command");
            return 0;
        };
        let keystr_c = CString::new(keystr).unwrap_or_default();
        let key = key_string_lookup_string(keystr_c.as_ptr().cast());
        if key == KEYC_NONE || key == KEYC_UNKNOWN {
            window_customize_error(c, &format!("Unknown key: {}", String::from_utf8_lossy(keystr)));
            return 0;
        }
        let cmdlist = match cmd_parse_from_string(command, None) {
            Ok(cmdlist) => cmdlist,
            Err(error) => {
                window_customize_error(c, &error.to_string_lossy());
                return 0;
            }
        };
        // SAFETY: the parser returns a new list with one reference, which
        // goes to the binding.
        let cmds = CmdList::from_raw(NonNull::new(cmdlist).expect("parsed commands"));
        key_bindings_add(&item.table, key, None, false, Some(cmds));
        window_customize_changed(data);
        0
    }
}

/// s on a key table asks for a new binding (`window_customize_add_key`).
///
/// # Safety
/// `data` must be the mode's data, `c` null or a live client.
unsafe fn window_customize_add_key(c: *mut client, data: *mut window_customize_modedata, table: &[u8]) {
    unsafe {
        window_customize_prompt_for(
            c,
            data,
            &format!("New key in {}: ", String::from_utf8_lossy(table)),
            b"",
            window_customize_add_key_callback,
            window_customize_itemdata::key(table, KEYC_NONE),
        );
    }
}

/// Moves an array item to the key in the answer, unless an item is there
/// already.
pub unsafe fn window_customize_set_array_key_callback(
    c: *mut client,
    prompt: NonNull<window_customize_prompt>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let data = (*prompt.as_ptr()).data;
        let item = &(*prompt.as_ptr()).item;
        if s.is_null() || *s == b'\0' || (*data).dead != 0 {
            return 0;
        }
        let Some(key) = &item.array_key else {
            return 0;
        };
        if !window_customize_check_item(data, item, null_mut()) {
            return 0;
        }
        let oo = window_customize_item_options(item);
        if oo.is_null() {
            return 0;
        }
        let o = options_get(&mut *oo, item.name.as_str());
        if o.is_null() {
            return 0;
        }
        let new_key = match ArrayKey::parse(&cstr_to_string_lossy(s)) {
            Ok(new_key) => new_key,
            Err(err) => {
                window_customize_error(c, &err.to_string());
                return 0;
            }
        };
        if options_array_has(o, &new_key) {
            return 0;
        }
        let value = options_to_string(o, Some(key), false);
        if let Err(err) = options_array_set(o, &new_key, Some(&value), false) {
            window_customize_error(c, &err.to_string());
            return 0;
        }
        _ = options_array_set(o, key, None, false);
        options_push_changes(item.name.as_str());
        window_customize_changed(data);
        0
    }
}

/// a on an array item asks for its new key
/// (`window_customize_set_array_key`).
///
/// # Safety
/// `data` must be the mode's data, `c` null or a live client.
unsafe fn window_customize_set_array_key(
    c: *mut client,
    data: *mut window_customize_modedata,
    item: &window_customize_itemdata,
) {
    unsafe {
        let Some(key) = &item.array_key else {
            return;
        };
        if !window_customize_check_item(data, item, null_mut()) {
            return;
        }
        let key_text = key.to_string();
        window_customize_prompt_for(
            c,
            data,
            &format!("({}[{key_text}]) ", item.name),
            key_text.as_bytes(),
            window_customize_set_array_key_callback,
            window_customize_itemdata::option(item.scope, item.option_type, item.tree, &item.name, Some(key.clone())),
        );
    }
}

/// s or Enter on a category's line asks for something new in it: a user
/// option or hook, a variable, or a key binding
/// (`window_customize_add_current`). Returns whether it opened a prompt.
///
/// # Safety
/// `data` must be the mode's data, `c` null or a live client.
unsafe fn window_customize_add_current(c: *mut client, data: *mut window_customize_modedata, name: &str) -> bool {
    unsafe {
        let mut fs: cmd_find_state = zeroed();
        if cmd_find_valid_state(&raw mut (*data).fs) {
            cmd_find_copy_state(&raw mut fs, &raw mut (*data).fs);
        } else {
            cmd_find_from_pane(&raw mut fs, pane_ptr_from_id((*data).wp), cmd_find_flags::empty());
        }
        use window_customize_option_type::{WINDOW_CUSTOMIZE_HOOKS as HOOKS, WINDOW_CUSTOMIZE_OPTIONS as OPTIONS};
        use window_customize_scope::*;
        let session = fs.s.map(OptionTree::Session);
        let pane = fs.wp.map(OptionTree::Pane);
        match name {
            "Server Options" => {
                window_customize_add_option(c, data, WINDOW_CUSTOMIZE_SERVER, Some(OptionTree::Server), OPTIONS);
            }
            "Session Options" => window_customize_add_option(c, data, WINDOW_CUSTOMIZE_SESSION, session, OPTIONS),
            "Window & Pane Options" => window_customize_add_option(c, data, WINDOW_CUSTOMIZE_PANE, pane, OPTIONS),
            "Session Hooks" => window_customize_add_option(c, data, WINDOW_CUSTOMIZE_SESSION, session, HOOKS),
            "Window & Pane Hooks" => window_customize_add_option(c, data, WINDOW_CUSTOMIZE_PANE, pane, HOOKS),
            "Global Environment" => {
                window_customize_add_environment(c, data, WINDOW_CUSTOMIZE_GLOBAL_ENVIRONMENT, None);
            }
            "Session Environment" => {
                window_customize_add_environment(c, data, WINDOW_CUSTOMIZE_SESSION_ENVIRONMENT, fs.s);
            }
            _ => match name.strip_prefix("Key Table - ") {
                Some(table) => window_customize_add_key(c, data, table.as_bytes()),
                None => return false,
            },
        }
        true
    }
}

/// Unsets or resets one item for u, d and their tagged forms, as the
/// mode's change says (3.8's `change_each` and `change_current`). An
/// option's changes are pushed after.
///
/// # Safety
/// `data` must be the mode's data.
unsafe fn window_customize_change_item(data: *mut window_customize_modedata, item: &window_customize_itemdata) {
    unsafe {
        match (*data).change {
            window_customize_change::WINDOW_CUSTOMIZE_UNSET => {
                if item.is_key() {
                    window_customize_unset_key(data, item);
                } else if item.is_environment() {
                    window_customize_unset_environment(data, item);
                } else {
                    window_customize_unset_option(data, item);
                }
            }
            window_customize_change::WINDOW_CUSTOMIZE_RESET => {
                if item.is_key() {
                    window_customize_reset_key(data, item);
                } else if !item.is_environment() {
                    window_customize_reset_option(data, item);
                }
            }
        }
        if !item.is_key() && !item.is_environment() {
            options_push_changes(item.name.as_str());
        }
    }
}

pub unsafe fn window_customize_change_each(
    data: NonNull<window_customize_modedata>,
    item: &Option<window_customize_itemdata>,
    _c: *mut client,
    _key: key_code,
) {
    unsafe {
        // A category's line cannot be tagged.
        if let Some(item) = item {
            window_customize_change_item(data.as_ptr(), item);
        }
    }
}

pub unsafe fn window_customize_change_current_callback(
    _c: *mut client,
    modedata: NonNull<window_customize_modedata>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let data: *mut window_customize_modedata = modedata.as_ptr();

        if s.is_null() || *s == b'\0' || (*data).dead != 0 {
            return 0;
        }
        if !(*s).eq_ignore_ascii_case(&b'y') || *s.add(1) != b'\0' {
            return 0;
        }

        let Some((Some(item), _)) = mode_tree_current_line((*data).data) else {
            return 0;
        };
        window_customize_change_item(data, &item);
        window_customize_changed(data);
        0
    }
}

pub unsafe fn window_customize_change_tagged_callback(
    c: *mut client,
    modedata: NonNull<window_customize_modedata>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let data: *mut window_customize_modedata = modedata.as_ptr();

        if s.is_null() || *s == b'\0' || (*data).dead != 0 {
            return 0;
        }
        if !(*s).eq_ignore_ascii_case(&b'y') || *s.add(1) != b'\0' {
            return 0;
        }

        mode_tree_each_tagged((*data).data, window_customize_change_each, c, KEYC_NONE, 0);
        window_customize_changed(data);
        0
    }
}

/// Opens one of the confirm prompts (d, D, u, U), which -y answers at
/// once, for `change`.
///
/// # Safety
/// `data` must be the mode's data, `c` null or a live client.
unsafe fn window_customize_confirm(
    c: *mut client,
    data: *mut window_customize_modedata,
    prompt: &str,
    change: window_customize_change,
    callback: unsafe fn(*mut client, NonNull<window_customize_modedata>, *const u8, crate::prompt::KeyResult) -> i32,
) {
    unsafe {
        let prompt = CString::new(prompt).unwrap_or_default();
        (*data).references += 1;
        (*data).change = change;
        mode_tree_set_prompt(
            (*data).data,
            c,
            prompt.as_ptr().cast(),
            c!(""),
            PromptType::Command,
            prompt_flags::PROMPT_SINGLE | prompt_flags::PROMPT_NOFORMAT | (*data).prompt_flags,
            callback,
            window_customize_free_callback,
            data,
        );
    }
}

pub unsafe fn window_customize_key(
    wme: NonNull<window_mode_entry>,
    c: *mut client,
    __s: *mut session,
    _wl: Option<WinlinkId>,
    mut key: key_code,
    m: *mut mouse_event,
) {
    unsafe {
        use window_customize_change::{WINDOW_CUSTOMIZE_RESET as RESET, WINDOW_CUSTOMIZE_UNSET as UNSET};
        let wp: *mut window_pane = pane_ptr_from_id((*wme.as_ptr()).wp);
        let data: *mut window_customize_modedata = (*wme.as_ptr()).data.cast();
        let finished: i32 = mode_tree_key((*data).data, c, &raw mut key, m, null_mut(), null_mut());
        // A category's line has no item. With C and a filter that
        // matches nothing there may be no line at all.
        let current = mode_tree_current_line((*data).data);
        let item = current.as_ref().and_then(|(item, _)| item.as_ref());
        let option = item.filter(|item| !item.is_key() && !item.is_environment());

        // Keys that do not fit in a byte (with modifiers or special keys) must
        // not match by their low byte, C compares the whole key code.
        match u8::try_from(key).unwrap_or(0) {
            b'a' => {
                if let Some(item) = option {
                    window_customize_set_array_key(c, data, item);
                }
            }
            b'\r' | b's' => match (item, &current) {
                (None, Some((_, name))) => {
                    if window_customize_add_current(c, data, name) {
                        mode_tree_build((*data).data);
                    }
                }
                (None, None) => (),
                (Some(item), _) => {
                    if item.is_key() {
                        window_customize_set_key(c, data, item);
                    } else if item.is_environment() {
                        window_customize_set_environment(c, data, item, false);
                    } else {
                        window_customize_set_option(c, data, item, 0, 1);
                        options_push_changes(item.name.as_str());
                    }
                    mode_tree_build((*data).data);
                }
            },
            b'w' => {
                if let Some(item) = option {
                    window_customize_set_option(c, data, item, 0, 0);
                    options_push_changes(item.name.as_str());
                    mode_tree_build((*data).data);
                }
            }
            b'S' | b'W' => {
                if let Some(item) = item.filter(|item| !item.is_key()) {
                    if item.is_environment() {
                        window_customize_set_environment(c, data, item, true);
                    } else {
                        window_customize_set_option(c, data, item, 1, 0);
                        options_push_changes(item.name.as_str());
                    }
                    mode_tree_build((*data).data);
                }
            }
            b'd' => {
                // Not an array item, not a variable.
                if let Some(item) = item.filter(|item| !item.is_environment())
                    && (item.is_key() || item.array_key.is_none())
                {
                    let prompt = format!("Reset {} to default? ", item.name);
                    window_customize_confirm(c, data, &prompt, RESET, window_customize_change_current_callback);
                }
            }
            b'D' => {
                let tagged = mode_tree_count_tagged((*data).data);
                if tagged != 0 {
                    let prompt = format!("Reset {tagged} tagged to default? ");
                    window_customize_confirm(c, data, &prompt, RESET, window_customize_change_tagged_callback);
                }
            }
            b'u' => {
                if let Some(item) = item {
                    let prompt = match &item.array_key {
                        Some(key) => format!("Unset {}[{}]? ", item.name, key),
                        None => format!("Unset {}? ", item.name),
                    };
                    window_customize_confirm(c, data, &prompt, UNSET, window_customize_change_current_callback);
                }
            }
            b'U' => {
                let tagged = mode_tree_count_tagged((*data).data);
                if tagged != 0 {
                    let prompt = format!("Unset {tagged} tagged? ");
                    window_customize_confirm(c, data, &prompt, UNSET, window_customize_change_tagged_callback);
                }
            }
            b'H' => {
                (*data).hide_global = !(*data).hide_global;
                mode_tree_build((*data).data);
            }
            b'C' => {
                (*data).hide_default = !(*data).hide_default;
                mode_tree_build((*data).data);
            }
            _ => (),
        }
        if finished != 0 {
            window_pane_reset_mode(wp);
        } else {
            mode_tree_draw(&mut *(*data).data);
            (*wp).flags |= window_pane_flags::PANE_REDRAW;
        }
    }
}
