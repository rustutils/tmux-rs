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
use crate::customize_input::{BindingLook, binding_is_changed};
use crate::prompt::{CallbackResult, answered_yes};
use crate::customize_preview::{self, EnvironFacts, KeyFacts, OptionFacts, OptionKind, Para};
use crate::environ::Environ;
use crate::sort::SortCriteria;
use crate::*;
use crate::options_::*;

mod answer;
mod build;
mod state;
use self::answer::CustomizeHost;
use self::build::{BindingLine, BuildHost, OptionLine};
use crate::cmd_::options_access::OptionAccess;
use crate::options_::access::ServerOptions;
use self::state::{Change, Customize, Item, KeyAction, Listed, Scope, Target, set_scope};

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

/// The customize mode's tree. A category's line has no item.
type CustomizeTree = mode_tree_data<window_customize_modedata, Option<Item>>;

/// The mode's data: its state and the tree that shows it.
pub struct window_customize_modedata {
    /// The tree, made by `mode_tree_start` and freed with the mode.
    data: *mut CustomizeTree,
    /// Set when the mode is freed, for a prompt that answers late.
    dead: bool,
    state: Customize,
}

/// The array key of an item, None for a whole option.
fn window_customize_item_key(item: &Item) -> Option<ArrayKey> {
    item.array_key.clone()
}

/// The options of an item's tree, null for a key binding or a tree whose
/// session, window or pane is gone.
///
/// # Safety
/// As `option_tree_ptr`.
unsafe fn window_customize_item_options(item: &Item) -> *mut options {
    unsafe { item.tree.map_or(null_mut(), |tree| option_tree_ptr(tree)) }
}

/// The target of a find state, by IDs.
fn window_customize_target_of(fs: &cmd_find_state) -> Target {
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
/// `data` must be the mode's data.
unsafe fn window_customize_find_state(data: *mut window_customize_modedata) -> cmd_find_state {
    unsafe {
        let target = (*data).state.target;
        let saved = cmd_find_state {
            s: target.session,
            wl: target.winlink,
            w: target.window,
            wp: target.pane,
            idx: -1,
            ..Default::default()
        };
        let mut fs = cmd_find_state::default();
        if cmd_find_valid_state(&raw const saved) {
            cmd_find_copy_state(&raw mut fs, &raw const saved);
        } else {
            cmd_find_from_pane(&raw mut fs, pane_ptr_from_id((*data).state.pane), cmd_find_flags::empty());
        }
        fs
    }
}

/// The options tree of a scope for the target in `fs`, by IDs. None for
/// no scope, a key binding, or a target without that part.
fn window_customize_get_tree(scope: Scope, fs: &cmd_find_state) -> Option<OptionTree> {
    window_customize_target_of(fs).tree(scope)
}

/// Whether `item` is still about the mode's target, and that target in
/// `fsp` when it is not null.
///
/// # Safety
/// `data` must be the mode's data, `fsp` null or valid.
unsafe fn window_customize_check_item(
    data: *mut window_customize_modedata,
    item: &Item,
    fsp: *mut cmd_find_state,
) -> bool {
    unsafe {
        let fs = window_customize_find_state(data);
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
///
/// # Safety
/// `data` must be the mode's data.
unsafe fn window_customize_is_current(data: *mut window_customize_modedata, item: &Item) -> bool {
    unsafe {
        mode_tree_current_line((*data).data).is_some_and(|(current, _)| current.as_ref() == Some(item))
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
    fs: *mut cmd_find_state,
) -> *mut u8 {
    unsafe {
        let mut idx: u32 = 0;

        match scope {
            Scope::Pane => {
                window_pane_index((*fs).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut()), &raw mut idx);
                format_nul!("pane {}", idx)
            }
            Scope::Session
            | Scope::SessionEnvironment => {
                format_nul!("session {}", (*(*fs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut())).name)
            }
            Scope::Window => {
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

/// The server as the build sees it, for the target in `fs`.
struct BuildServer {
    fs: cmd_find_state,
    /// The format tree the lines are expanded in, null before the first
    /// `start_formats`.
    ft: *mut format_tree,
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
unsafe fn window_customize_option_line(o: *mut options_entry, depth: usize) -> OptionLine {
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
            oe.offset_from_unsigned(NonNull::new((&raw const OPTIONS_TABLE) as *mut options_table_entry).unwrap())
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
            let text = window_customize_scope_text(scope, &raw mut fs);
            let s = cstr_to_string_lossy(text);
            free_(text);
            s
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
                // SAFETY: a binding's list is live while the copy holds
                // it, and cmd_list_print returns a new string, freed here.
                let command = unsafe {
                    let s = cmd_list_print(&*bd.cmds.as_ptr(), 0);
                    let bytes = CStr::from_ptr(s.cast()).to_bytes().to_vec();
                    free_(s);
                    bytes
                };
                BindingLine {
                    key: bd.key,
                    name: key_string_lookup_key(bd.key, 0),
                    note: bd.note.clone(),
                    repeat: bd.repeat,
                    serial: bd.serial,
                    // 3.8 writes the bytes, this marks a list that is
                    // not UTF-8 (ENG issue to come).
                    command: String::from_utf8(command).unwrap_or_else(|_| "%s-invalid-utf8".to_string()),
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
            let bytes = CStr::from_ptr(text.cast()).to_bytes().to_vec();
            free_(text);
            bytes
        }
    }
}

unsafe fn window_customize_build(
    data: NonNull<window_customize_modedata>,
    _: &SortCriteria,
    _: *mut u64,
    filter: *const u8,
) {
    unsafe {
        let data = data.as_ptr();
        let fs = window_customize_find_state(data);
        let filter = (!filter.is_null()).then(|| CStr::from_ptr(filter.cast()).to_bytes());
        let mut host = BuildServer { fs, ft: null_mut() };
        build::build(
            (*(*data).data).tree_mut(),
            &(*data).state,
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
unsafe fn window_customize_draw_key(item: &Item, ctx: *mut screen_write_ctx, sx: u32, sy: u32) {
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
    item: &Item,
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
/// `data` must be the mode's data and `ctx` a started context with the
/// cursor at the preview.
unsafe fn window_customize_draw_environment(
    data: *mut window_customize_modedata,
    item: &Item,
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
    data: NonNull<window_customize_modedata>,
    item: &Option<Item>,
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
        let wp: *mut window_pane = pane_ptr_from_id((*data.as_ptr()).state.pane);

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

        let format = if args.is_null() || !args_has(args, 'F') {
            WINDOW_CUSTOMIZE_DEFAULT_FORMAT.as_bytes().to_vec()
        } else {
            CStr::from_ptr(args_get_(args, 'F').cast()).to_bytes().to_vec()
        };
        let accept = !args.is_null() && args_has(args, 'y');
        let state = Customize::new(pane_id_from_ptr(wp), window_customize_target_of(&*fs), format, accept);
        let data = Box::into_raw(Box::new(window_customize_modedata {
            data: null_mut(),
            dead: false,
            state,
        }));
        (*wme.as_ptr()).data = data.cast();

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

/// Frees the mode's data.
///
/// # Safety
/// `data` must come from `window_customize_init` and not be used after.
pub unsafe fn window_customize_destroy(data: *mut window_customize_modedata) {
    unsafe { drop(Box::from_raw(data)) }
}

pub unsafe fn window_customize_free(wme: NonNull<window_mode_entry>) {
    unsafe {
        let data: *mut window_customize_modedata = (*wme.as_ptr()).data.cast();

        if data.is_null() {
            return;
        }

        (*data).dead = true;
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

pub unsafe fn window_customize_set_option(
    c: *mut client,
    data: *mut window_customize_modedata,
    item: &Item,
    global: bool,
    pane: bool,
) {
    unsafe {
        let key = window_customize_item_key(item);

        let name = item.name.as_str();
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
        let pane = pane && (oe.is_null() || (*oe).scope & OPTIONS_TABLE_PANE != 0);
        let (scope, tree) = if !oe.is_null() && (*oe).flags & OPTIONS_TABLE_IS_ARRAY != 0 {
            (item.scope, item.tree)
        } else {
            let scope = set_scope(item.scope, global, pane);
            let tree = if scope == item.scope {
                item.tree
            } else {
                window_customize_get_tree(scope, &fs)
            };
            (scope, tree)
        };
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
            let text_str = cstr_to_string_lossy(text);
            free_(text);
            let space = if !text_str.is_empty() {
                ", for "
            } else if scope != Scope::Server {
                ", global"
            } else {
                ""
            };
            let prompt = if !oe.is_null() && (*oe).flags & OPTIONS_TABLE_IS_ARRAY != 0 {
                match &key {
                    None => format!("({name}[+]{space}{text_str}) "),
                    Some(key) => format!("({name}[{key}]{space}{text_str}) "),
                }
            } else {
                format!("({name}{space}{text_str}) ")
            };
            let value = options_to_string(o, key.as_ref(), false);
            window_customize_prompt_for(
                c,
                data,
                &prompt,
                &value,
                answer::set_option,
                Item::option(scope, item.option_type, tree, name, key),
            );
        }
    }
}

pub unsafe fn window_customize_unset_option(
    data: *mut window_customize_modedata,
    item: &Item,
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
    item: &Item,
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

pub unsafe fn window_customize_set_key(
    c: *mut client,
    data: *mut window_customize_modedata,
    item: &Item,
) {
    unsafe {
        let key = item.key;
        let Some((kt, bd)) = window_customize_get_key(item) else {
            return;
        };

        let s = mode_tree_get_current_name((*data).data);
        let name = key_string_lookup_key(key, 0);
        let prompt = format!("({name}) ");
        let new_item = Item::key(&item.table, key, name);
        if s == "Repeat" {
            key_bindings_set_repeat(&kt, bd.key, !bd.repeat);
        } else if s == "Command" {
            let value = cmd_list_print(&*bd.cmds.as_ptr(), 0);
            let input = CStr::from_ptr(value.cast()).to_bytes().to_vec();
            free_(value);
            window_customize_prompt_for(c, data, &prompt, &input, answer::set_command, new_item);
        } else if s == "Note" {
            let note = bd.note.clone().unwrap_or_default();
            window_customize_prompt_for(c, data, &prompt, &note, answer::set_note, new_item);
        }
    }
}

pub unsafe fn window_customize_unset_key(
    data: *mut window_customize_modedata,
    item: &Item,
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
    item: &Item,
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
        (*pane_ptr_from_id((*data).state.pane)).flags |= window_pane_flags::PANE_REDRAW;
    }
}

/// How a prompt of the mode answers for the line it was opened on (one
/// of the functions in [`answer`]): whether the answer changed something.
type CustomizeAnswer = fn(&mut dyn CustomizeHost, &Item, Option<&[u8]>) -> bool;

/// Opens a prompt of the mode that answers with `answer` for `item`.
///
/// # Safety
/// `data` must be the mode's data, `c` null or a live client.
unsafe fn window_customize_prompt_for(
    c: *mut client,
    data: *mut window_customize_modedata,
    prompt: &str,
    input: &[u8],
    answer: CustomizeAnswer,
    item: Item,
) {
    unsafe {
        let prompt = CString::new(prompt).unwrap_or_default();
        let input = CString::new(input).unwrap_or_default();
        mode_tree_set_prompt(
            (*data).data,
            c,
            prompt.as_ptr().cast(),
            input.as_ptr().cast(),
            PromptType::Command,
            prompt_flags::PROMPT_NOFORMAT,
            // The prompt is called only while the mode is live.
            Box::new(move |_, data, c, text| {
                let data = data.as_ptr();
                if (*data).dead {
                    return CallbackResult::Close;
                }
                let mut host = AnswerHost {
                    c,
                    target: window_customize_target_of(&window_customize_find_state(data)),
                    options: ServerOptions,
                };
                if answer(&mut host, &item, text) {
                    window_customize_changed(data);
                }
                CallbackResult::Close
            }),
        );
    }
}

/// The server as the answers see it, for one answer from client `c`.
struct AnswerHost {
    c: *mut client,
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

    fn key_bound(&self, table: &[u8], key: key_code) -> bool {
        key_bindings_get_by_name(table, key).is_some()
    }

    fn lookup_key(&self, name: &[u8]) -> Option<key_code> {
        let name = CString::new(name).ok()?;
        // SAFETY: the name is a NUL terminated string that lives for the
        // call.
        let key = unsafe { key_string_lookup_string(name.as_ptr().cast()) };
        (key != KEYC_NONE && key != KEYC_UNKNOWN).then_some(key)
    }

    fn set_key_commands(&mut self, table: &[u8], key: key_code, command: &[u8]) -> Result<(), String> {
        let cmds = window_customize_parse_commands(command)?;
        key_bindings_set_commands(table, key, cmds);
        Ok(())
    }

    fn set_key_note(&mut self, table: &[u8], key: key_code, note: &[u8]) {
        key_bindings_add(table, key, Some(note), false, None);
    }

    fn add_key(&mut self, table: &[u8], key: key_code, command: &[u8]) -> Result<(), String> {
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

/// s on a variable sets it where it is, S and W in the global
/// environment (`window_customize_set_environment`).
///
/// # Safety
/// `data` must be the mode's data, `c` null or a live client.
unsafe fn window_customize_set_environment(
    c: *mut client,
    data: *mut window_customize_modedata,
    item: &Item,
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
            (Scope::GlobalEnvironment, None)
        } else {
            (item.scope, item.environ_session)
        };

        let text = window_customize_scope_text(scope, &raw mut fs);
        let text_str = cstr_to_string_lossy(text);
        free_(text);
        let space = if !text_str.is_empty() {
            ", for "
        } else if scope == Scope::GlobalEnvironment {
            ", global"
        } else {
            ""
        };
        window_customize_prompt_for(
            c,
            data,
            &format!("({}{space}{text_str}) ", item.name),
            envent.value().unwrap_or_default(),
            answer::set_environment,
            Item::environment(scope, session, &item.environ_name, envent.is_hidden()),
        );
    }
}

/// u on a variable takes it out of its environment
/// (`window_customize_unset_environment`).
///
/// # Safety
/// `data` must be the mode's data.
unsafe fn window_customize_unset_environment(data: *mut window_customize_modedata, item: &Item) {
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

/// s on Server Options and the other option and hook categories asks
/// for a new user option or hook (`window_customize_add_option`).
///
/// # Safety
/// `data` must be the mode's data, `c` null or a live client.
unsafe fn window_customize_add_option(
    c: *mut client,
    data: *mut window_customize_modedata,
    scope: Scope,
    tree: Option<OptionTree>,
    option_type: Listed,
) {
    unsafe {
        let what = if option_type == Listed::Hooks {
            "hook"
        } else {
            "option"
        };
        window_customize_prompt_for(
            c,
            data,
            &format!("New user {what}: "),
            b"@",
            answer::add_option,
            Item::option(scope, option_type, tree, "", None),
        );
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
    scope: Scope,
    session: Option<SessionId>,
) {
    unsafe {
        window_customize_prompt_for(
            c,
            data,
            "New environment: ",
            b"",
            answer::add_environment,
            Item::environment(scope, session, b"", false),
        );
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
            answer::add_key,
            Item::key(table, KEYC_NONE, key_string_lookup_key(KEYC_NONE, 0)),
        );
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
    item: &Item,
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
            answer::set_array_key,
            Item::option(item.scope, item.option_type, item.tree, &item.name, Some(key.clone())),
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
        let fs = window_customize_find_state(data);
        use Listed::{Hooks as HOOKS, Options as OPTIONS};
        let session = fs.s.map(OptionTree::Session);
        let pane = fs.wp.map(OptionTree::Pane);
        match name {
            "Server Options" => {
                window_customize_add_option(c, data, Scope::Server, Some(OptionTree::Server), OPTIONS);
            }
            "Session Options" => window_customize_add_option(c, data, Scope::Session, session, OPTIONS),
            "Window & Pane Options" => window_customize_add_option(c, data, Scope::Pane, pane, OPTIONS),
            "Session Hooks" => window_customize_add_option(c, data, Scope::Session, session, HOOKS),
            "Window & Pane Hooks" => window_customize_add_option(c, data, Scope::Pane, pane, HOOKS),
            "Global Environment" => {
                window_customize_add_environment(c, data, Scope::GlobalEnvironment, None);
            }
            "Session Environment" => {
                window_customize_add_environment(c, data, Scope::SessionEnvironment, fs.s);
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
unsafe fn window_customize_change_item(data: *mut window_customize_modedata, item: &Item) {
    unsafe {
        match (*data).state.change {
            Change::Unset => {
                if item.is_key() {
                    window_customize_unset_key(data, item);
                } else if item.is_environment() {
                    window_customize_unset_environment(data, item);
                } else {
                    window_customize_unset_option(data, item);
                }
            }
            Change::Reset => {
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
    item: &Option<Item>,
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

/// The answer to d or u: y resets or unsets the current line.
///
/// # Safety
/// `data` must be the mode's live data.
unsafe fn window_customize_change_current_answer(
    _c: *mut client,
    data: *mut window_customize_modedata,
    text: Option<&[u8]>,
) -> CallbackResult {
    unsafe {
        if (*data).dead || !answered_yes(text) {
            return CallbackResult::Close;
        }

        let Some((Some(item), _)) = mode_tree_current_line((*data).data) else {
            return CallbackResult::Close;
        };
        window_customize_change_item(data, &item);
        window_customize_changed(data);
        CallbackResult::Close
    }
}

/// The answer to D or U: y resets or unsets every tagged line.
///
/// # Safety
/// `data` must be the mode's live data, `c` null or a live client.
unsafe fn window_customize_change_tagged_answer(
    c: *mut client,
    data: *mut window_customize_modedata,
    text: Option<&[u8]>,
) -> CallbackResult {
    unsafe {
        if (*data).dead || !answered_yes(text) {
            return CallbackResult::Close;
        }

        mode_tree_each_tagged((*data).data, window_customize_change_each, c, KEYC_NONE, 0);
        window_customize_changed(data);
        CallbackResult::Close
    }
}

/// Opens one of the confirm prompts (d, D, u, U), which -y answers at
/// once. The mode's state holds the change to make.
///
/// # Safety
/// `data` must be the mode's data, `c` null or a live client.
unsafe fn window_customize_confirm(
    c: *mut client,
    data: *mut window_customize_modedata,
    prompt: &str,
    answer: unsafe fn(*mut client, *mut window_customize_modedata, Option<&[u8]>) -> CallbackResult,
) {
    unsafe {
        let prompt = CString::new(prompt).unwrap_or_default();
        mode_tree_set_prompt(
            (*data).data,
            c,
            prompt.as_ptr().cast(),
            c!(""),
            PromptType::Command,
            prompt_flags::PROMPT_SINGLE | prompt_flags::PROMPT_NOFORMAT | (*data).state.accept_flags(),
            // The prompt is called only while the mode is live.
            Box::new(move |_, data, c, text| answer(c, data.as_ptr(), text)),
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
        let wp: *mut window_pane = pane_ptr_from_id((*wme.as_ptr()).wp);
        let data: *mut window_customize_modedata = (*wme.as_ptr()).data.cast();
        let finished: i32 = mode_tree_key((*data).data, c, &raw mut key, m, null_mut(), null_mut());
        // A category's line has no item. With C and a filter that
        // matches nothing there may be no line at all.
        let current = mode_tree_current_line((*data).data);
        let line = current.as_ref().map(|(item, name)| (item.as_ref(), name.as_str()));
        let tagged = mode_tree_count_tagged((*data).data);
        match (*data).state.key(key, line, tagged) {
            KeyAction::None => (),
            KeyAction::Rebuild => mode_tree_build((*data).data),
            KeyAction::SetArrayKey(item) => window_customize_set_array_key(c, data, &item),
            KeyAction::AddTo(name) => {
                if window_customize_add_current(c, data, &name) {
                    mode_tree_build((*data).data);
                }
            }
            KeyAction::SetKey(item) => {
                window_customize_set_key(c, data, &item);
                mode_tree_build((*data).data);
            }
            KeyAction::SetEnvironment { item, global } => {
                window_customize_set_environment(c, data, &item, global);
                mode_tree_build((*data).data);
            }
            KeyAction::SetOption { item, global, pane } => {
                window_customize_set_option(c, data, &item, global, pane);
                options_push_changes(item.name.as_str());
                mode_tree_build((*data).data);
            }
            KeyAction::Confirm { prompt, tagged } => {
                let answer = if tagged {
                    window_customize_change_tagged_answer
                } else {
                    window_customize_change_current_answer
                };
                window_customize_confirm(c, data, &prompt, answer);
            }
        }
        if finished != 0 {
            window_pane_reset_mode(wp);
        } else {
            mode_tree_draw(&mut *(*data).data);
            (*wp).flags |= window_pane_flags::PANE_REDRAW;
        }
    }
}
