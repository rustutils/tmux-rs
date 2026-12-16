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
use std::ffi::{CStr, CString};
use std::ptr::{NonNull, null_mut};
use std::rc::Rc;

use tmux_grid::GRID_DEFAULT_CELL;
use tmux_types::Colour;

use crate::arguments::args_get;
use crate::arguments::{Args, args_has};
use crate::cmd::cmd_find::{cmd_find_copy_state, cmd_find_from_pane, cmd_find_valid_state};
use crate::cmd::cmd_list_print;
use crate::cmd::options_access::OptionTree;
use crate::cmd_parse::cmd_parse_from_string;
use crate::customize_input::{BindingLook, binding_is_changed};
use crate::customize_preview::{self, EnvironFacts, KeyFacts, OptionFacts, OptionKind, Para};
use crate::environ::Environ;
use crate::format::{
    FORMAT_NONE, FormatFlags, FormatTree, format_add_bytes, format_add_time, format_create,
    format_create_from_state, format_expand, format_free,
};
use crate::hook_monitor::option_tree_ptr;
use crate::hooks::hooks_add_event;
use crate::key_bindings::{
    KeyBinding, key_bindings_add, key_bindings_get_by_name, key_bindings_get_default,
    key_bindings_list, key_bindings_remove, key_bindings_reset, key_bindings_set_commands,
    key_bindings_set_note, key_bindings_set_repeat, key_bindings_table_names,
};
use crate::key_string::{key_string_lookup_key, key_string_lookup_string};
use crate::links::WinlinkId;
use crate::mode_tree::{
    ChooseMode, ModeTree, ModeTreeCallbacks, mode_tree_build, mode_tree_count_tagged,
    mode_tree_current_line, mode_tree_draw, mode_tree_each_tagged, mode_tree_enter, mode_tree_free,
    mode_tree_key, mode_tree_leave, mode_tree_of, mode_tree_resize, mode_tree_set_prompt,
    mode_tree_start, mode_tree_up, mode_tree_zoom,
};
use crate::options::store::{
    OPTIONS_TABLE_IS_ARRAY, OPTIONS_TABLE_IS_COLOUR, OPTIONS_TABLE_IS_HOOK, OPTIONS_TABLE_IS_STYLE,
    OPTIONS_TABLE_PANE, OPTIONS_TABLE_SESSION, OPTIONS_TABLE_WINDOW, OptionType,
};
use crate::options::{
    ArrayKey, CmdList, Options, OptionsEntry, options_array_has, options_array_keys,
    options_create, options_default, options_default_to_string, options_entries, options_free,
    options_get, options_get_number___, options_get_only, options_get_parent, options_name,
    options_owner, options_push_changes, options_table_entry, options_to_string,
};
use crate::options_table::OPTIONS_TABLE;
use crate::prompt::{CallbackResult, answered_yes};
use crate::prompt_history::PromptType;
use crate::screen_write::{screen_write_cursormove, screen_write_text};
use crate::session::session_from_id;
use crate::sort::SortCriteria;
use crate::status::status_message_set;
use crate::style::style_apply;
use crate::window::{
    pane_from_id, pane_id_from_ptr, pane_ptr_from_id, window_pane_find_by_id, window_pane_index,
    window_pane_reset_mode, winlink_of,
};
use crate::{
    Client, CmdFindFlags, CmdFindState, KEYC_NONE, KEYC_UNKNOWN, KeyCode, Keyc, ModeMenuItem,
    MouseEvent, OptionsTableEntry, PaneId, PromptFlags, Screen, ScreenWriteCtx, Session,
    WindowMode, WindowModeEntry, WindowModeFlags, WindowPane, WindowPaneFlags, c, spawn,
};

mod answer;
mod ask;
mod build;
mod edit;
mod state;
use self::answer::{BindingView, CustomizeHost};
use self::ask::Asked;
use self::build::{BindingLine, BuildHost, OptionLine};
use self::state::{Customize, Item, KeyAction, Scope, Target};
use crate::cmd::options_access::OptionAccess;
use crate::options::access::ServerOptions;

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

static WINDOW_CUSTOMIZE_MENU_ITEMS: [ModeMenuItem; 8] = [
    ModeMenuItem::new("Select", '\r' as KeyCode),
    ModeMenuItem::new("Expand", Keyc::Right as KeyCode),
    ModeMenuItem::new("", KEYC_NONE),
    ModeMenuItem::new("Tag", 't' as KeyCode),
    ModeMenuItem::new("Tag All", '\x14' as KeyCode),
    ModeMenuItem::new("Tag None", 'T' as KeyCode),
    ModeMenuItem::new("", KEYC_NONE),
    ModeMenuItem::new("Cancel", 'q' as KeyCode),
];

pub static WINDOW_CUSTOMIZE_MODE: WindowMode = WindowMode {
    name: "options-mode",
    flags: WindowModeFlags::empty(),
    default_format: Some(WINDOW_CUSTOMIZE_DEFAULT_FORMAT),

    init: window_customize_init,
    free: window_customize_free,
    resize: window_customize_resize,
    key: Some(window_customize_key),
    update: Some(window_customize_update),
    style_changed: None,
    key_table: None,
    command: None,
    formats: None,
};

/// The customize mode: its state is the mode's data. A category's line
/// has no item.
type CustomizeMode = ChooseMode<Customize, Option<Item>>;

/// The array key of an item, None for a whole option.
fn window_customize_item_key(item: &Item) -> Option<ArrayKey> {
    item.array_key.clone()
}

/// The options of an item's tree, null for a key binding or a tree whose
/// session, window or pane is gone.
///
/// # Safety
/// As `option_tree_ptr`.
unsafe fn window_customize_item_options(item: &Item) -> *mut Options {
    unsafe { item.tree.map_or(null_mut(), |tree| option_tree_ptr(tree)) }
}

/// The target of a find state, by IDs.
fn window_customize_target_of(fs: &CmdFindState) -> Target {
    Target {
        session: fs.s,
        winlink: fs.wl,
        window: fs.w,
        pane: fs.wp,
    }
}

/// The find state the mode works on: its target while that is valid,
/// else its pane's.
///
/// # Safety
/// As `cmd_find_valid_state`.
unsafe fn window_customize_find_state(state: &Customize) -> CmdFindState {
    unsafe {
        let target = state.target;
        let saved = CmdFindState {
            s: target.session,
            wl: target.winlink,
            w: target.window,
            wp: target.pane,
            idx: -1,
            ..Default::default()
        };
        let mut fs = CmdFindState::default();
        if cmd_find_valid_state(&raw const saved) {
            cmd_find_copy_state(&raw mut fs, &raw const saved);
        } else {
            cmd_find_from_pane(&raw mut fs, pane_ptr_from_id(state.pane), CmdFindFlags::empty());
        }
        fs
    }
}

/// Whether `item` is still about the mode's target, and that target in
/// `fsp` when it is not null.
///
/// # Safety
/// `fsp` must be null or valid.
unsafe fn window_customize_check_item(
    state: &Customize,
    item: &Item,
    fsp: *mut CmdFindState,
) -> bool {
    unsafe {
        let fs = window_customize_find_state(state);
        if !fsp.is_null() {
            *fsp = fs;
        }
        window_customize_target_of(&fs).holds(item)
    }
}

/// The table name and a copy of the binding a key item refers to, None
/// when the binding is gone.
fn window_customize_get_key(item: &Item) -> Option<(Vec<u8>, KeyBinding)> {
    let bd = key_bindings_get_by_name(&item.table, item.key)?;
    Some((item.table.clone(), bd))
}

/// Whether `item` is the current line's item.
fn window_customize_is_current(mode: &CustomizeMode, item: &Item) -> bool {
    mode_tree_current_line(mode).is_some_and(|(current, _)| current.as_ref() == Some(item))
}

/// Whether an option or one of its array items differs from its default
/// (3.8's `window_customize_option_is_changed`). User options and options
/// with a monitor always count as changed.
///
/// # Safety
/// `o` must be a valid entry.
unsafe fn window_customize_option_is_changed(o: *mut OptionsEntry, key: Option<&ArrayKey>) -> bool {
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

/// A binding's commands as list-keys prints them. The printer escapes
/// bytes that are not printable, so the text is ASCII.
fn window_customize_print_commands(cmds: &CmdList) -> Vec<u8> {
    // SAFETY: a binding's list is live while a copy of the binding holds
    // it.
    unsafe { cmd_list_print(&*cmds.as_ptr(), 0) }.into_bytes()
}

/// Whether a key binding differs from the table's default binding for
/// its key (3.8's `window_customize_key_is_changed`).
fn window_customize_key_is_changed(table: &[u8], bd: &KeyBinding) -> bool {
    let printed = |bd: &KeyBinding| window_customize_print_commands(&bd.cmds);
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
unsafe fn window_customize_item_environ(item: &Item) -> Option<Environ> {
    unsafe {
        match item.scope {
            Scope::GlobalEnvironment => {
                Some(crate::environ::global_environ_copy())
            }
            Scope::SessionEnvironment => item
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
unsafe fn window_customize_change_environ(item: &Item, f: impl FnOnce(&mut Environ)) {
    unsafe {
        match item.scope {
            Scope::GlobalEnvironment => crate::environ::global_environ_change(f),
            Scope::SessionEnvironment => {
                if let Some(s) = item.environ_session.and_then(|id| session_from_id(id)) {
                    f(std::rc::Rc::make_mut(&mut (*s).environ));
                }
            }
            _ => (),
        }
    }
}

unsafe fn window_customize_scope_text(
    scope: Scope,
    fs: *mut CmdFindState,
) -> String {
    unsafe {
        let mut idx: u32 = 0;

        match scope {
            Scope::Pane => {
                window_pane_index((*fs).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut()), &raw mut idx);
                format!("pane {idx}")
            }
            Scope::Session
            | Scope::SessionEnvironment => {
                format!("session {}", (*(*fs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut())).name)
            }
            Scope::Window => {
                format!("window {}", winlink_of((*fs).wl).idx)
            }
            _ => String::new(),
        }
    }
}

/// How an option is listed: a hook of the table, an option with a
/// monitor, a user option named after an event, or an option.
///
/// # Safety
/// `o` must be a valid entry.
unsafe fn window_customize_option_kind(o: *mut OptionsEntry) -> OptionKind {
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

/// The server as the build sees it, for the target in `fs`.
struct BuildServer {
    fs: CmdFindState,
    /// The format tree the lines are expanded in, null before the first
    /// `start_formats`.
    ft: *mut FormatTree,
}

impl Drop for BuildServer {
    fn drop(&mut self) {
        if !self.ft.is_null() {
            // SAFETY: the tree was made by format_create_from_state and
            // is freed once.
            unsafe { format_free(self.ft) }
        }
    }
}

/// An option entry as the build sees it, found `depth` up from the tree
/// it was asked in.
///
/// # Safety
/// `o` must be a valid entry.
unsafe fn window_customize_option_line(o: *mut OptionsEntry, depth: usize) -> OptionLine {
    unsafe {
        let oe = options_table_entry(o);
        let kind = window_customize_option_kind(o);
        let array = !oe.is_null() && (*oe).flags & OPTIONS_TABLE_IS_ARRAY != 0;
        let items = if array {
            options_array_keys(o)
                .into_iter()
                .map(|key| {
                    let value = options_to_string(o, Some(&key), false);
                    let changed = window_customize_option_is_changed(o, Some(&key));
                    (key, value, changed)
                })
                .collect()
        } else {
            Vec::new()
        };
        let table_index = NonNull::new(oe.cast_mut()).map(|oe| {
            oe.offset_from_unsigned(NonNull::new((&raw const OPTIONS_TABLE) as *mut OptionsTableEntry).unwrap())
        });
        OptionLine {
            name: options_name(o).to_string(),
            table_index,
            address: o.addr() as u64,
            depth,
            kind,
            array,
            unit: oe.as_ref().and_then(|oe| oe.unit),
            monitor: (kind == OptionKind::Monitor)
                .then(|| crate::hook_monitor::hooks_monitor_to_string(o).unwrap_or_default()),
            value: options_to_string(o, None, false),
            changed: window_customize_option_is_changed(o, None),
            items,
        }
    }
}

impl BuildHost for BuildServer {
    fn names(&self, tree: OptionTree) -> Vec<String> {
        // SAFETY: a tree found by ID is live, its entries for the call.
        unsafe {
            let oo = option_tree_ptr(tree);
            if oo.is_null() {
                return Vec::new();
            }
            options_entries(oo).into_iter().map(|o| options_name(o).to_string()).collect()
        }
    }

    fn lookup(&self, tree: OptionTree, name: &str) -> Option<OptionLine> {
        // SAFETY: as names.
        unsafe {
            let oo = option_tree_ptr(tree);
            if oo.is_null() {
                return None;
            }
            let o = options_get(&mut *oo, name);
            if o.is_null() {
                return None;
            }
            let owner = options_owner(o);
            let mut depth = 0;
            let mut p = oo;
            while !p.is_null() && p != owner {
                p = options_get_parent(p);
                depth += 1;
            }
            Some(window_customize_option_line(o, depth))
        }
    }

    fn scope_text(&self, scope: Scope) -> String {
        // SAFETY: the target was valid when the build started and the
        // build runs no commands.
        unsafe {
            let mut fs = self.fs;
            window_customize_scope_text(scope, &raw mut fs)
        }
    }

    fn environ(&self, scope: Scope) -> Option<Environ> {
        match scope {
            Scope::GlobalEnvironment => Some(crate::environ::global_environ_copy()),
            // SAFETY: a session found by ID is live.
            Scope::SessionEnvironment => unsafe {
                self.fs.s.and_then(|id| session_from_id(id)).map(|s| (*(*s).environ).clone())
            },
            _ => None,
        }
    }

    fn tables(&self) -> Vec<Vec<u8>> {
        key_bindings_table_names()
    }

    fn bindings(&self, table: &[u8]) -> Vec<BindingLine> {
        key_bindings_list(table)
            .into_iter()
            .map(|bd| {
                let command = window_customize_print_commands(&bd.cmds);
                BindingLine {
                    key: bd.key,
                    name: key_string_lookup_key(bd.key, 0),
                    note: bd.note.clone(),
                    repeat: bd.repeat,
                    serial: bd.serial,
                    command: String::from_utf8_lossy(&command).into_owned(),
                    changed: window_customize_key_is_changed(table, &bd),
                }
            })
            .collect()
    }

    fn start_formats(&mut self) {
        // SAFETY: the old tree is freed once, the new one made for the
        // target.
        unsafe {
            if !self.ft.is_null() {
                format_free(self.ft);
            }
            self.ft = format_create_from_state(null_mut(), null_mut(), &raw mut self.fs);
        }
    }

    fn add(&mut self, name: &str, value: &[u8]) {
        // SAFETY: start_formats made the tree.
        unsafe { format_add_bytes(self.ft, name.as_bytes(), value) }
    }

    fn expand(&mut self, template: &[u8]) -> Vec<u8> {
        let template = CString::new(template).unwrap_or_default();
        // SAFETY: start_formats made the tree, format_expand returns a
        // new string, freed here.
        unsafe {
            let text = format_expand(self.ft, template.as_ptr().cast());
            text.to_bytes().to_vec()
        }
    }
}

unsafe fn window_customize_build(
    mode: &CustomizeMode,
    tree: &mut ModeTree<Option<Item>>,
    _: &SortCriteria,
    _: &mut u64,
    filter: *const u8,
) {
    unsafe {
        let state = mode.data();
        let fs = window_customize_find_state(&state);
        let filter = (!filter.is_null()).then(|| CStr::from_ptr(filter.cast()).to_bytes());
        let mut host = BuildServer { fs, ft: null_mut() };
        build::build(
            tree,
            &state,
            window_customize_target_of(&fs),
            filter,
            &mut host,
        );
    }
}

/// Writes the paragraphs of a preview from the cursor, one after the
/// other, and stops at the first that does not fit in `sy` rows, as 3.8
/// returns at the first write that fails. A value is in theme light grey,
/// as 3.8's `window_customize_write_value` writes it.
///
/// # Safety
/// `ctx` must be a started context with the cursor at the preview.
unsafe fn window_customize_write(ctx: *mut ScreenWriteCtx, sx: u32, sy: u32, paras: &[Para]) {
    unsafe {
        let s = (*ctx).s;
        let (cx, cy) = ((*s).cx, (*s).cy);
        if sy == 0 {
            return;
        }
        let mut grey = GRID_DEFAULT_CELL;
        grey.fg = Colour::theme(2);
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
unsafe fn window_customize_draw_key(item: &Item, ctx: *mut ScreenWriteCtx, sx: u32, sy: u32) {
    unsafe {
        let Some((kt, bd)) = window_customize_get_key(item) else {
            return;
        };
        let print = |cmds: &CmdList| String::from_utf8_lossy(&window_customize_print_commands(cmds)).into_owned();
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
/// `ctx` must be a started context with the cursor at the preview.
unsafe fn window_customize_draw_option(
    state: &Customize,
    item: &Item,
    ctx: *mut ScreenWriteCtx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let mut fs = CmdFindState::default();
        if !window_customize_check_item(state, item, &raw mut fs) {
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
            let value = crate::format_env::format_to_cstring(value_bytes.clone());
            let expanded = format_expand(ft, value.as_ptr().cast());
            facts.expanded = Some(expanded.to_string_lossy().into_owned());
        }
        if let Some(oe) = oe {
            if oe.type_ == OptionType::Choice {
                facts.choices = Some(oe.choices);
            }
            if oe.type_ == OptionType::Colour {
                let mut gc = GRID_DEFAULT_CELL;
                gc.fg = Colour::from_raw(options_get_number___::<i32>(&*oo, name));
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
                let tft = format_create(null_mut(), null_mut(), FORMAT_NONE, FormatFlags::empty());
                format_add_time(tft, b"hook_fire_time", time);
                let text = format_expand(tft, c!("#{t/p:hook_fire_time}"));
                facts.fire_time = Some(text.to_string_lossy().into_owned());
                format_free(tft);
            }
        }

        let (wo, go) = if facts.is_array {
            (null_mut(), null_mut())
        } else {
            match item.scope {
                Scope::Pane => {
                    let wo = options_get_parent(oo);
                    (wo, options_get_parent(wo))
                }
                Scope::Window | Scope::Session => {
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
/// `ctx` must be a started context with the cursor at the preview.
unsafe fn window_customize_draw_environment(
    state: &Customize,
    item: &Item,
    ctx: *mut ScreenWriteCtx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let mut fs = CmdFindState::default();
        if !window_customize_check_item(state, item, &raw mut fs) {
            return;
        }
        let global = crate::environ::global_environ_copy();
        let global_item = item.scope == Scope::GlobalEnvironment;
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
    mode: &CustomizeMode,
    item: &Option<Item>,
    ctx: *mut ScreenWriteCtx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let Some(item) = item else {
            return;
        };

        let state = mode.data();
        if item.is_key() {
            window_customize_draw_key(item, ctx, sx, sy);
        } else if item.is_environment() {
            window_customize_draw_environment(&state, item, ctx, sx, sy);
        } else {
            window_customize_draw_option(&state, item, ctx, sx, sy);
        }
    }
}

unsafe fn window_customize_menu(mode: &CustomizeMode, c: *mut Client, key: KeyCode) {
    unsafe {
        let wp: *mut WindowPane = pane_ptr_from_id(mode.data().pane);

        let Some(wme) = (*wp).modes.first().copied().and_then(NonNull::new) else {
            return;
        };

        if !mode.is((*wme.as_ptr()).data) {
            return;
        }

        window_customize_key(wme, c, null_mut(), None, key, null_mut());
    }
}

fn window_customize_height(_mode: &CustomizeMode, _height: u32) -> u32 {
    12
}

pub unsafe fn window_customize_init(
    wme: NonNull<WindowModeEntry>,
    fs: *mut CmdFindState,
    args: *mut Args,
) -> *mut Screen {
    unsafe {
        let wp = pane_ptr_from_id((*wme.as_ptr()).wp);

        let format = if args.is_null() || !args_has(args, 'F') {
            WINDOW_CUSTOMIZE_DEFAULT_FORMAT.as_bytes().to_vec()
        } else {
            CStr::from_ptr(args_get(args, b'F').cast()).to_bytes().to_vec()
        };
        let accept = !args.is_null() && args_has(args, 'y');
        let state = Customize::new(pane_id_from_ptr(wp), window_customize_target_of(&*fs), format, accept);

        let mode = mode_tree_start(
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
            state,
            WINDOW_CUSTOMIZE_MENU_ITEMS.as_slice(),
            &[],
        );
        let s = mode_tree_enter(wme, &mode);
        mode_tree_zoom(&mode, args);

        mode_tree_build(&mode);
        mode_tree_draw(&mode);

        s
    }
}

pub unsafe fn window_customize_free(wme: NonNull<WindowModeEntry>) {
    unsafe {
        if let Some(mode) = mode_tree_leave::<Customize, Option<Item>>(wme) {
            // An editor still running no longer tells the mode.
            if let Some(editor) = mode.data_mut().editor.take() {
                spawn::spawn_cancel_editor(window_pane_find_by_id(editor.pane.0).as_mut());
            }
            mode_tree_free(&mode);
        }
    }
}

pub unsafe fn window_customize_resize(wme: NonNull<WindowModeEntry>, sx: u32, sy: u32) {
    unsafe {
        if let Some(mode) = mode_tree_of::<Customize, Option<Item>>(wme) {
            mode_tree_resize(&mode, sx, sy);
        }
    }
}

/// Draws the editor's waiting box again (`window_customize_update`).
pub unsafe fn window_customize_update(wme: NonNull<WindowModeEntry>) {
    unsafe {
        if let Some(mode) = mode_tree_of::<Customize, Option<Item>>(wme) {
            spawn::spawn_draw_editor_waiting(mode.screen(), mode.data().editor);
        }
    }
}

/// The editor of `edit` started from the mode in `pane` is done: the
/// mode no longer waits for it, and the text it left (None when there
/// is none) is set (`window_customize_edit_close_cb`).
///
/// # Safety
/// The panes in the registry must be valid.
unsafe fn window_customize_edited(pane: PaneId, edit: &edit::Edit, text: Option<Vec<u8>>) {
    unsafe {
        // The customize mode in the pane, if it is in it. A mode that
        // was left cancelled its editor, so this is the mode's own.
        let mode = window_pane_find_by_id(pane.0)
            .as_ref()
            .and_then(|wp| wp.modes.first().copied().and_then(NonNull::new))
            .filter(|wme| (*wme.as_ptr()).mode == &raw const WINDOW_CUSTOMIZE_MODE)
            .and_then(|wme| mode_tree_of::<Customize, Option<Item>>(wme));
        let Some(mode) = mode else {
            return;
        };
        mode.data_mut().editor = None;
        let Some(text) = text else {
            return;
        };
        let mut host = window_customize_host(&mode, null_mut());
        if edit::finish(&mut host, edit, &text) {
            window_customize_changed(&mode);
        }
    }
}

/// Builds the tree again and redraws after a prompt changed something.
///
/// # Safety
/// The mode's pane must be live.
unsafe fn window_customize_changed(mode: &CustomizeMode) {
    unsafe {
        mode_tree_build(mode);
        mode_tree_draw(mode);
        (*pane_ptr_from_id(mode.pane())).flags |= WindowPaneFlags::PANE_REDRAW;
    }
}

/// Opens the prompt a key asked for. A change made at once needs
/// nothing here: the key handler builds the tree again after it.
///
/// # Safety
/// `c` must be null or a live client.
unsafe fn window_customize_ask(c: *mut Client, mode: &Rc<CustomizeMode>, asked: Asked) {
    unsafe {
        if let Asked::Prompt(a) = asked {
            window_customize_prompt_for(c, mode, &a.prompt, &a.input, a.answer, a.item);
        }
    }
}

/// Opens a prompt of the mode that answers with `answer` for `item`.
///
/// # Safety
/// `c` must be null or a live client.
unsafe fn window_customize_prompt_for(
    c: *mut Client,
    mode: &Rc<CustomizeMode>,
    prompt: &str,
    input: &[u8],
    answer: ask::Answer,
    item: Item,
) {
    unsafe {
        let prompt = CString::new(prompt).unwrap_or_default();
        let input = CString::new(input).unwrap_or_default();
        mode_tree_set_prompt(
            mode,
            c,
            prompt.as_ptr().cast(),
            input.as_ptr().cast(),
            PromptType::Command,
            PromptFlags::PROMPT_NOFORMAT,
            Box::new(move |mode, c, text| {
                if mode.is_dead() {
                    return CallbackResult::Close;
                }
                // The client that answered is null or live, and so is
                // the mode's pane while the mode is.
                let mut host = window_customize_host(mode, c);
                if answer(&mut host, &item, text) {
                    window_customize_changed(mode);
                }
                CallbackResult::Close
            }),
        );
    }
}

/// The server as the answers see it, for client `c` (null for none).
///
/// # Safety
/// As `cmd_find_valid_state`.
unsafe fn window_customize_host(mode: &CustomizeMode, c: *mut Client) -> AnswerHost {
    unsafe {
        let fs = window_customize_find_state(&mode.data());
        AnswerHost {
            c,
            fs,
            target: window_customize_target_of(&fs),
            options: ServerOptions,
        }
    }
}

/// The server as the answers see it, for one answer from client `c`.
struct AnswerHost {
    c: *mut Client,
    /// The mode's target when the host was made.
    fs: CmdFindState,
    /// The mode's target when the answer came.
    target: Target,
    options: ServerOptions,
}

impl CustomizeHost for AnswerHost {
    fn options(&mut self) -> &mut dyn OptionAccess {
        &mut self.options
    }

    fn item_live(&self, item: &Item) -> bool {
        self.target.holds(item)
    }

    fn binding(&self, table: &[u8], key: KeyCode) -> Option<BindingView> {
        let bd = key_bindings_get_by_name(table, key)?;
        Some(BindingView {
            command: window_customize_print_commands(&bd.cmds),
            note: bd.note,
            repeat: bd.repeat,
        })
    }

    fn set_key_repeat(&mut self, table: &[u8], key: KeyCode, repeat: bool) {
        key_bindings_set_repeat(table, key, repeat);
    }

    fn scope_text(&self, scope: Scope) -> String {
        // SAFETY: the target was valid when the host was made, and the
        // host runs no commands.
        unsafe {
            let mut fs = self.fs;
            window_customize_scope_text(scope, &raw mut fs)
        }
    }

    fn lookup_key(&self, name: &[u8]) -> Option<KeyCode> {
        let name = CString::new(name).ok()?;
        // SAFETY: the name is a NUL terminated string that lives for the
        // call.
        let key = unsafe { key_string_lookup_string(name.as_ptr().cast()) };
        (key != KEYC_NONE && key != KEYC_UNKNOWN).then_some(key)
    }

    fn set_key_commands(&mut self, table: &[u8], key: KeyCode, command: &[u8]) -> Result<(), String> {
        let cmds = window_customize_parse_commands(command)?;
        key_bindings_set_commands(table, key, cmds);
        Ok(())
    }

    fn set_key_note(&mut self, table: &[u8], key: KeyCode, note: Option<&[u8]>) {
        key_bindings_set_note(table, key, note);
    }

    fn add_key(&mut self, table: &[u8], key: KeyCode, command: &[u8]) -> Result<(), String> {
        let cmds = window_customize_parse_commands(command)?;
        key_bindings_add(table, key, None, false, Some(cmds));
        Ok(())
    }

    fn change_environ(&mut self, item: &Item, f: &mut dyn FnMut(&mut Environ)) {
        // SAFETY: an item's session is found again by its ID.
        unsafe { window_customize_change_environ(item, f) }
    }

    fn error(&mut self, message: &str) {
        // SAFETY: the client that answered is live while its prompt
        // answers.
        unsafe { status_message_set!(self.c, -1, 1, false, false, "{message}") }
    }

    fn push_changes(&mut self, name: &str) {
        // SAFETY: the option trees are live.
        unsafe { options_push_changes(name) }
    }

    fn add_hook_event(&mut self, name: &str) {
        hooks_add_event(name);
    }

    fn unset_key(&mut self, table: &[u8], key: KeyCode) {
        key_bindings_remove(table, key);
    }

    fn key_is_default(&self, table: &[u8], key: KeyCode) -> Option<bool> {
        let bd = key_bindings_get_by_name(table, key)?;
        key_bindings_get_default(table, key).map(|dd| dd.cmds.as_ptr() == bd.cmds.as_ptr())
    }

    fn reset_key(&mut self, table: &[u8], key: KeyCode) {
        key_bindings_reset(table, key);
    }

    fn environ_entry(&self, item: &Item) -> Option<(Option<Vec<u8>>, bool)> {
        // SAFETY: an item's session is found again by its ID.
        let env = unsafe { window_customize_item_environ(item)? };
        env.find(&item.environ_name).map(|e| (e.value().map(<[u8]>::to_vec), e.is_hidden()))
    }
}

/// The commands parsed from `command`, or the parser's error.
fn window_customize_parse_commands(command: &[u8]) -> Result<CmdList, String> {
    // SAFETY: without parse input the parser reaches no queue item, and
    // a list it returns is new with one reference, which goes to the
    // binding.
    unsafe {
        match cmd_parse_from_string(command, None) {
            Ok(cmdlist) => Ok(CmdList::from_raw(NonNull::new(cmdlist).expect("parsed commands"))),
            Err(error) => Err(error.to_string_lossy().into_owned()),
        }
    }
}

/// Unsets or resets one item for u, d and their tagged forms, as the
/// mode's change says (3.8's `change_each` and `change_current`). An
/// option's changes are pushed after.
///
/// # Safety
/// As `cmd_find_valid_state`.
unsafe fn window_customize_change_item(mode: &CustomizeMode, item: &Item) {
    unsafe {
        let current = window_customize_is_current(mode, item);
        let mut host = window_customize_host(mode, null_mut());
        let change = mode.data().change;
        if answer::change(&mut host, item, change, current) {
            mode_tree_up(mode, 0);
        }
    }
}

pub unsafe fn window_customize_change_each(
    mode: &CustomizeMode,
    item: &Option<Item>,
    _c: *mut Client,
    _key: KeyCode,
) {
    unsafe {
        // A category's line cannot be tagged.
        if let Some(item) = item {
            window_customize_change_item(mode, item);
        }
    }
}

/// The answer to d or u: y resets or unsets the current line.
///
/// # Safety
/// The mode's pane must be live while the mode is.
unsafe fn window_customize_change_current_answer(
    _c: *mut Client,
    mode: &CustomizeMode,
    text: Option<&[u8]>,
) -> CallbackResult {
    unsafe {
        if mode.is_dead() || !answered_yes(text) {
            return CallbackResult::Close;
        }

        let Some((Some(item), _)) = mode_tree_current_line(mode) else {
            return CallbackResult::Close;
        };
        window_customize_change_item(mode, &item);
        window_customize_changed(mode);
        CallbackResult::Close
    }
}

/// The answer to D or U: y resets or unsets every tagged line.
///
/// # Safety
/// `c` must be null or a live client, the mode's pane live while the
/// mode is.
unsafe fn window_customize_change_tagged_answer(
    c: *mut Client,
    mode: &CustomizeMode,
    text: Option<&[u8]>,
) -> CallbackResult {
    unsafe {
        if mode.is_dead() || !answered_yes(text) {
            return CallbackResult::Close;
        }

        mode_tree_each_tagged(mode, window_customize_change_each, c, KEYC_NONE, 0);
        window_customize_changed(mode);
        CallbackResult::Close
    }
}

/// Opens one of the confirm prompts (d, D, u, U), which -y answers at
/// once. The mode's state holds the change to make.
///
/// # Safety
/// `c` must be null or a live client.
unsafe fn window_customize_confirm(
    c: *mut Client,
    mode: &Rc<CustomizeMode>,
    prompt: &str,
    answer: unsafe fn(*mut Client, &CustomizeMode, Option<&[u8]>) -> CallbackResult,
) {
    unsafe {
        let prompt = CString::new(prompt).unwrap_or_default();
        let flags = mode.data().accept_flags();
        mode_tree_set_prompt(
            mode,
            c,
            prompt.as_ptr().cast(),
            c!(""),
            PromptType::Command,
            PromptFlags::PROMPT_SINGLE | PromptFlags::PROMPT_NOFORMAT | flags,
            // The client that answered is null or live.
            Box::new(move |mode, c, text| answer(c, mode, text)),
        );
    }
}

pub unsafe fn window_customize_key(
    wme: NonNull<WindowModeEntry>,
    c: *mut Client,
    __s: *mut Session,
    _wl: Option<WinlinkId>,
    mut key: KeyCode,
    m: *mut MouseEvent,
) {
    unsafe {
        let wp: *mut WindowPane = pane_ptr_from_id((*wme.as_ptr()).wp);
        let Some(mode) = mode_tree_of::<Customize, Option<Item>>(wme) else {
            return;
        };
        // While an editor runs only q, Escape and C-c do something.
        if mode.data().editor.is_some() {
            if spawn::spawn_editor_leaves_mode(key) {
                window_pane_reset_mode(wp);
            } else {
                mode_tree_draw(&mode);
                window_customize_update(wme);
                (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
            }
            return;
        }
        let finished: i32 = mode_tree_key(&mode, c, &mut key, m, None, None);
        // A category's line has no item. With C and a filter that
        // matches nothing there may be no line at all.
        let current = mode_tree_current_line(&mode);
        let line = current.as_ref().map(|(item, name)| (item.as_ref(), name.as_str()));
        let tagged = mode_tree_count_tagged(&mode);
        let name = line.map(|(_, name)| name.to_string()).unwrap_or_default();
        let action = mode.data_mut().key(key, line, tagged);
        let mut host = window_customize_host(&mode, c);
        match action {
            KeyAction::None => (),
            KeyAction::Rebuild => mode_tree_build(&mode),
            // e: an editor with the line's value
            // (`window_customize_start_edit`). Without an editor the
            // edit is dropped.
            KeyAction::Edit(item) => {
                // The mode's state is not borrowed across the editor's start.
                let pane = mode.data().pane;
                if let Some(pane) = pane
                    && let Some((edit, text)) = edit::start(&mut host, &item, &name)
                {
                    // The editor's pane runs this when it is done.
                    let edited = Box::new(move |text| window_customize_edited(pane, &edit, text));
                    let editor = spawn::spawn_editor(c, &text, edited);
                    mode.data_mut().editor = editor;
                }
            }
            KeyAction::SetArrayKey(item) => {
                window_customize_ask(c, &mode, ask::set_array_key(&host, &item));
            }
            KeyAction::AddTo(name) => {
                if let Some(asked) = ask::add_current(host.target, &name) {
                    window_customize_ask(c, &mode, Asked::Prompt(asked));
                    mode_tree_build(&mode);
                }
            }
            KeyAction::SetKey(item) => {
                window_customize_ask(c, &mode, ask::set_key(&mut host, &item, &name));
                mode_tree_build(&mode);
            }
            KeyAction::SetEnvironment { item, global } => {
                window_customize_ask(c, &mode, ask::set_environment(&host, &item, global));
                mode_tree_build(&mode);
            }
            KeyAction::SetOption { item, global, pane } => {
                let target = host.target;
                let asked = ask::set_option(&mut host, target, &item, global, pane);
                window_customize_ask(c, &mode, asked);
                options_push_changes(item.name.as_str());
                mode_tree_build(&mode);
            }
            KeyAction::Confirm { prompt, tagged } => {
                let answer = if tagged {
                    window_customize_change_tagged_answer
                } else {
                    window_customize_change_current_answer
                };
                window_customize_confirm(c, &mode, &prompt, answer);
            }
        }
        if finished != 0 {
            window_pane_reset_mode(wp);
        } else {
            mode_tree_draw(&mode);
            window_customize_update(wme);
            (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
        }
    }
}
