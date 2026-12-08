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
use crate::sort::SortCriteria;
use crate::*;
use crate::options_::*;

static WINDOW_CUSTOMIZE_DEFAULT_FORMAT: &str = concat!(
    "#{?is_option,",
    "#{?option_is_global,,#[reverse](#{option_scope})#[default] }",
    "#[ignore]",
    "#{option_value}#{?option_unit, #{option_unit},}",
    ",",
    "#{key}",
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
}

#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
enum window_customize_change {
    WINDOW_CUSTOMIZE_UNSET,
    WINDOW_CUSTOMIZE_RESET,
}

pub struct window_customize_itemdata {
    data: *mut window_customize_modedata,
    scope: window_customize_scope,

    table: *mut u8,
    key: key_code,

    oo: *mut options,
    name: *mut u8,
    /// The array key of an array item, null for a whole option.
    array_key: *mut u8,
}

pub struct window_customize_modedata {
    wp: Option<PaneId>,
    dead: i32,
    references: i32,

    data: *mut mode_tree_data,
    format: *mut u8,
    hide_global: bool,

    item_list: *mut *mut window_customize_itemdata,
    item_size: u32,

    fs: cmd_find_state,
    change: window_customize_change,
}

/// The array key of an item, None for a whole option.
unsafe fn window_customize_item_key(item: *mut window_customize_itemdata) -> Option<ArrayKey> {
    unsafe {
        if (*item).array_key.is_null() {
            return None;
        }
        ArrayKey::parse(&cstr_to_string_lossy((*item).array_key)).ok()
    }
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

unsafe fn window_customize_get_tree(
    scope: window_customize_scope,
    fs: *mut cmd_find_state,
) -> *mut options {
    unsafe {
        match scope {
            window_customize_scope::WINDOW_CUSTOMIZE_NONE
            | window_customize_scope::WINDOW_CUSTOMIZE_KEY => null_mut(),
            window_customize_scope::WINDOW_CUSTOMIZE_SERVER => GLOBAL_OPTIONS,
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_SESSION => GLOBAL_S_OPTIONS,
            window_customize_scope::WINDOW_CUSTOMIZE_SESSION => (*(*fs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut())).options,
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_WINDOW => GLOBAL_W_OPTIONS,
            window_customize_scope::WINDOW_CUSTOMIZE_WINDOW => (*(*fs).w.and_then(|id| window_from_id(id)).unwrap_or(null_mut())).options,
            window_customize_scope::WINDOW_CUSTOMIZE_PANE => (*(*fs).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).options,
        }
    }
}

unsafe fn window_customize_check_item(
    data: *mut window_customize_modedata,
    item: *mut window_customize_itemdata,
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

        (*item).oo == window_customize_get_tree((*item).scope, fsp)
    }
}

/// The table name and a copy of the binding a key item refers to, None
/// when the binding is gone.
unsafe fn window_customize_get_key(item: *const window_customize_itemdata) -> Option<(Vec<u8>, KeyBinding)> {
    unsafe {
        let name = CStr::from_ptr((*item).table.cast()).to_bytes();
        let bd = key_bindings_get_by_name(name, (*item).key)?;
        Some((name.to_vec(), bd))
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
            window_customize_scope::WINDOW_CUSTOMIZE_SESSION => {
                format_nul!("session {}", (*(*fs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut())).name)
            }
            window_customize_scope::WINDOW_CUSTOMIZE_WINDOW => {
                format_nul!("window {}", winlink_of((*fs).wl).idx)
            }
            _ => xstrdup_(c"").as_ptr(),
        }
    }
}

unsafe fn window_customize_add_item(
    data: *mut window_customize_modedata,
) -> *mut window_customize_itemdata {
    unsafe {
        (*data).item_list =
            xreallocarray_((*data).item_list, (*data).item_size as usize + 1).as_ptr();
        let item = xcalloc1() as *mut window_customize_itemdata;
        *(*data).item_list.add((*data).item_size as usize) = item;
        (*data).item_size += 1;

        item
    }
}

unsafe fn window_customize_free_item(item: *mut window_customize_itemdata) {
    unsafe {
        free_((*item).table);
        free_((*item).name);
        free_((*item).array_key);
        free_(item);
    }
}

unsafe fn window_customize_build_array(
    data: *mut window_customize_modedata,
    top: TreeItemId,
    scope: window_customize_scope,
    o: *mut options_entry,
    ft: *mut format_tree,
) {
    unsafe {
        let oe = options_table_entry(o);
        let oo = options_owner(o);

        for key in options_array_keys(o) {
            let name: String = format!("{}[{}]", options_name(o), key);

            format_add!(ft, "option_name", "{}", name);
            let value = options_to_string(o, Some(&key), false);
            format_add_bytes(ft, b"option_value", &value);

            let item = window_customize_add_item(data);
            (*item).scope = scope;
            (*item).oo = oo;
            (*item).name = xstrdup__(options_name(o));
            (*item).array_key = xstrdup__(&key.to_string());

            let text: *mut u8 = format_expand(ft, (*data).format);
            let tag = window_customize_get_tag(o, Some(&key), oe);
            mode_tree_add(
                (*data).data,
                Some(top),
                item.cast(),
                tag,
                &name,
                text,
                None,
            );
            free_(text);
        }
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
) {
    unsafe {
        let oe = options_table_entry(o);
        let oo = options_owner(o);
        let name: &str = options_name(o);

        let mut global: i32 = 0;
        let mut array: i32 = 0;

        if !oe.is_null() && (*oe).flags & OPTIONS_TABLE_IS_HOOK != 0 {
            return;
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
            return;
        }

        format_add!(ft, "option_name", "{}", name);
        format_add!(ft, "option_is_global", "{global}");
        format_add!(ft, "option_is_array", "{array}");

        let mut text = window_customize_scope_text(scope, fs);
        format_add!(ft, "option_scope", "{}", _s(text));
        free_(text);

        if let Some(unit) = oe.as_ref().and_then(|oe| oe.unit) {
            format_add!(ft, "option_unit", "{}", unit);
        } else {
            format_add!(ft, "option_unit", "{}", "");
        }

        if array == 0 {
            let value = options_to_string(o, None, false);
            format_add_bytes(ft, b"option_value", &value);
        }

        if !filter.is_null() {
            let expanded = format_expand(ft, filter);
            if !format_true(expanded) {
                free_(expanded);
                return;
            }
            free_(expanded);
        }
        let item = window_customize_add_item(data);
        (*item).oo = oo;
        (*item).scope = scope;
        (*item).name = xstrdup__(name);

        if array != 0 {
            text = null_mut();
        } else {
            text = format_expand(ft, (*data).format);
        }
        let tag = window_customize_get_tag(o, None, oe);
        let top = mode_tree_add(
            (*data).data,
            Some(top),
            item.cast(),
            tag,
            name,
            text,
            Some(false),
        );
        free_(text);

        if array != 0 {
            window_customize_build_array(data, top, scope, o, ft);
        }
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
) {
    unsafe {
        let mut o = null_mut();
        let mut list = Vec::new();

        let top = mode_tree_add(
            (*data).data,
            None,
            null_mut(),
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

        for li in list {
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
            window_customize_build_option(data, top, scope, o, ft, filter, fs);
        }

        for loop_ in options_entries(oo0) {
            let name = options_name(loop_);
            if name.starts_with('@') {
                continue;
            }
            if !oo2.is_null() {
                o = options_get(&mut *oo2, name);
            } else if !oo1.is_null() {
                o = options_get(&mut *oo1, name);
            } else {
                o = loop_;
            }
            let scope = if options_owner(o) == oo2 {
                scope2
            } else if options_owner(o) == oo1 {
                scope1
            } else {
                scope0
            };
            window_customize_build_option(data, top, scope, o, ft, filter, fs);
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
            null_mut(),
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

        for bd in key_bindings_list(kt) {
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

            let item = window_customize_add_item(data);
            (*item).scope = window_customize_scope::WINDOW_CUSTOMIZE_KEY;
            let c_kt_name = CString::new(kt).unwrap_or_default();
            (*item).table = xstrdup(c_kt_name.as_ptr().cast()).as_ptr();
            (*item).key = bd.key;
            (*item).name = xstrdup__(&key_string_lookup_key((*item).key, 0));

            let expanded = format_expand(ft, (*data).format);
            let child = mode_tree_add(
                (*data).data,
                Some(top),
                item.cast(),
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
            let mut text = format_nul!("#[ignore]{}", _s(tmp));
            free_(tmp);
            let mut mti = mode_tree_add(
                (*data).data,
                Some(child),
                item.cast(),
                tag | (bd.key << 3) | 1,
                "Command",
                text,
                None,
            );
            mode_tree_draw_as_parent((*data).data, mti);
            mode_tree_no_tag((*data).data, mti);
            free_(text);

            if let Some(note) = &bd.note {
                text = format_nul!("#[ignore]{}", String::from_utf8_lossy(note));
            } else {
                text = xstrdup(c!("")).as_ptr();
            }
            mti = mode_tree_add(
                (*data).data,
                Some(child),
                item.cast(),
                tag | (bd.key << 3) | (1 << 1) | 1,
                "Note",
                text,
                None,
            );
            mode_tree_draw_as_parent((*data).data, mti);
            mode_tree_no_tag((*data).data, mti);
            free_(text);

            let flag = if bd.repeat {
                c!("on")
            } else {
                c!("off")
            };
            mti = mode_tree_add(
                (*data).data,
                Some(child),
                item.cast(),
                tag | (bd.key << 3) | (2 << 1) | 1,
                "Repeat",
                flag,
                None,
            );
            mode_tree_draw_as_parent((*data).data, mti);
            mode_tree_no_tag((*data).data, mti);

        }

        format_free(ft);
    }
}

unsafe fn window_customize_build(
    modedata: NonNull<c_void>,
    _: &SortCriteria,
    _: *mut u64,
    filter: *const u8,
) {
    unsafe {
        let data: NonNull<window_customize_modedata> = modedata.cast();
        let data = data.as_ptr();
        let mut fs: cmd_find_state = zeroed();

        for i in 0..(*data).item_size {
            window_customize_free_item(*(*data).item_list.add(i as usize));
        }
        free_((*data).item_list);
        (*data).item_list = null_mut();
        (*data).item_size = 0;

        if cmd_find_valid_state(&raw mut (*data).fs) {
            cmd_find_copy_state(&raw mut fs, &raw mut (*data).fs);
        } else {
            cmd_find_from_pane(&raw mut fs, pane_ptr_from_id((*data).wp), cmd_find_flags::empty());
        }

        let mut ft = format_create_from_state(null_mut(), null_mut(), &raw mut fs);
        format_add!(ft, "is_option", "1");
        format_add!(ft, "is_key", "0");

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
        );
        window_customize_build_options(
            data,
            c!("Session Options"),
            (3u64 << 62) | ((OPTIONS_TABLE_SESSION as u64) << 1) | 1,
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_SESSION,
            GLOBAL_S_OPTIONS,
            window_customize_scope::WINDOW_CUSTOMIZE_SESSION,
            (*fs.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut())).options,
            window_customize_scope::WINDOW_CUSTOMIZE_NONE,
            null_mut(),
            ft,
            filter,
            &raw mut fs,
        );
        window_customize_build_options(
            data,
            c!("Window & Pane Options"),
            (3u64 << 62) | ((OPTIONS_TABLE_WINDOW as u64) << 1) | 1,
            window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_WINDOW,
            GLOBAL_W_OPTIONS,
            window_customize_scope::WINDOW_CUSTOMIZE_WINDOW,
            (*fs.w.and_then(|id| window_from_id(id)).unwrap_or(null_mut())).options,
            window_customize_scope::WINDOW_CUSTOMIZE_PANE,
            (*fs.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())).options,
            ft,
            filter,
            &raw mut fs,
        );

        format_free(ft);
        ft = format_create_from_state(null_mut(), null_mut(), &raw mut fs);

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

unsafe fn window_customize_draw_key(
    _: *mut window_customize_modedata,
    item: *mut window_customize_itemdata,
    ctx: *mut screen_write_ctx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let s = (*ctx).s;
        let cx = (*s).cx;
        let cy = (*s).cy;

        let mut period = c!("");

        if item.is_null() {
            return;
        }
        let Some((kt, bd)) = window_customize_get_key(item) else {
            return;
        };

        let note = bd.note.as_deref().map(String::from_utf8_lossy);
        let note_str = note.as_deref().unwrap_or("There is no note for this key.");
        if !note_str.is_empty() && !note_str.ends_with('.') {
            period = c!(".");
        }
        if !screen_write_text!(
            ctx,
            cx,
            sx,
            sy,
            0,
            &GRID_DEFAULT_CELL,
            "{}{}",
            note_str,
            _s(period),
        ) {
            return;
        }
        screen_write_cursormove(ctx, cx as i32, (*s).cy as i32 + 1, 0); /* skip line */
        if (*s).cy >= cy + sy - 1 {
            return;
        }

        if !screen_write_text!(
            ctx,
            cx,
            sx,
            sy - ((*s).cy - cy),
            0,
            &raw const GRID_DEFAULT_CELL,
            "This key is in the {} table.",
            String::from_utf8_lossy(&kt),
        ) {
            return;
        }
        if !screen_write_text!(
            ctx,
            cx,
            sx,
            sy - ((*s).cy - cy),
            0,
            &raw const GRID_DEFAULT_CELL,
            "This key {} repeat.",
            if bd.repeat {
                "does"
            } else {
                "does not"
            },
        ) {
            return;
        }
        screen_write_cursormove(ctx, cx as i32, (*s).cy as i32 + 1, 0); /* skip line */
        if (*s).cy >= cy + sy - 1 {
            return;
        }

        let cmd = cmd_list_print(&*bd.cmds.as_ptr(), 0);
        if !screen_write_text!(
            ctx,
            cx,
            sx,
            sy - ((*s).cy - cy),
            0,
            &raw const GRID_DEFAULT_CELL,
            "Command: {}",
            _s(cmd),
        ) {
            free_(cmd);
            return;
        }
        if let Some(default_bd) = key_bindings_get_default(&kt, bd.key) {
            let default_cmd = cmd_list_print(&*default_bd.cmds.as_ptr(), 0);
            if libc::strcmp(cmd, default_cmd) != 0
                && !screen_write_text!(
                    ctx,
                    cx,
                    sx,
                    sy - ((*s).cy - cy),
                    0,
                    &GRID_DEFAULT_CELL,
                    "The default is: {}",
                    _s(default_cmd),
                )
            {
                free_(default_cmd);
                free_(cmd);
                return;
            }
            free_(default_cmd);
        }
        free_(cmd);
    }
}

unsafe fn window_customize_draw_option(
    data: *mut window_customize_modedata,
    item: *mut window_customize_itemdata,
    ctx: *mut screen_write_ctx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let s = (*ctx).s;
        let cx = (*s).cx;
        let cy = (*s).cy;

        let mut gc: GridCell = zeroed();
        let mut space = "";
        let mut unit = "";

        let expanded: *mut u8;
        let mut value: *mut u8 = null_mut();
        let mut default_value: *mut u8 = null_mut();

        let mut fs: cmd_find_state = zeroed();
        let ft;

        'out: {
            if !window_customize_check_item(data, item, &raw mut fs) {
                return;
            }
            let name = (*item).name;
            let key = window_customize_item_key(item);

            let o = options_get(&mut *(*item).oo, cstr_to_str(name));
            if o.is_null() {
                return;
            }
            let oe = options_table_entry(o);

            if let Some(oe_unit) = oe.as_ref().and_then(|oe| oe.unit) {
                space = " ";
                unit = oe_unit;
            }
            ft = format_create_from_state(null_mut(), null_mut(), &raw mut fs);

            let mut text = oe
                .as_ref()
                .and_then(|oe| oe.text)
                .unwrap_or("This option doesn't have a description.");

            if !screen_write_text!(
                ctx,
                cx,
                sx,
                sy,
                0,
                &raw const GRID_DEFAULT_CELL,
                "{}",
                text,
            ) {
                break 'out;
            }
            screen_write_cursormove(ctx, cx as i32, (*s).cy as i32 + 1, 0); /* skip line */
            if (*s).cy >= cy + sy - 1 {
                break 'out;
            }

            if oe.is_null() {
                text = "user";
            } else if ((*oe).scope & (OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE))
                == (OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE)
            {
                text = "window and pane";
            } else if (*oe).scope & OPTIONS_TABLE_WINDOW != 0 {
                text = "window";
            } else if (*oe).scope & OPTIONS_TABLE_SESSION != 0 {
                text = "session";
            } else {
                text = "server";
            }
            if !screen_write_text!(
                ctx,
                cx,
                sx,
                sy - ((*s).cy - cy),
                0,
                &raw const GRID_DEFAULT_CELL,
                "This is a {} option.",
                text,
            ) {
                break 'out;
            }
            if !oe.is_null() && (*oe).flags & OPTIONS_TABLE_IS_ARRAY != 0 {
                if let Some(key) = &key {
                    if !screen_write_text!(
                        ctx,
                        cx,
                        sx,
                        sy - ((*s).cy - cy),
                        0,
                        &raw const GRID_DEFAULT_CELL,
                        "This is an array option, key {key}."
                    ) {
                        break 'out;
                    }
                } else if !screen_write_text!(
                    ctx,
                    cx,
                    sx,
                    sy - ((*s).cy - cy),
                    0,
                    &raw const GRID_DEFAULT_CELL,
                    "This is an array option.",
                ) {
                    break 'out;
                }
                if key.is_none() {
                    break 'out;
                }
            }
            screen_write_cursormove(ctx, cx as i32, (*s).cy as i32 + 1, 0); /* skip line */
            if (*s).cy >= cy + sy - 1 {
                break 'out;
            }

            value = xstrdup_bytes(&options_to_string(o, key.as_ref(), false));
            if !oe.is_null() && key.is_none() {
                default_value = xstrdup__(&options_default_to_string(&*oe));
                if libc::strcmp(default_value, value) == 0 {
                    free_(default_value);
                    default_value = null_mut();
                }
            }
            if !screen_write_text!(
                ctx,
                cx,
                sx,
                sy - ((*s).cy - cy),
                0,
                &raw const GRID_DEFAULT_CELL,
                "Option value: {}{}{}",
                _s(value),
                space,
                unit,
            ) {
                break 'out;
            }
            if oe.is_null() || (*oe).type_ == OptionType::String {
                expanded = format_expand(ft, value);
                if libc::strcmp(expanded, value) != 0
                    && !screen_write_text!(
                        ctx,
                        cx,
                        sx,
                        sy - ((*s).cy - cy),
                        0,
                        &raw const GRID_DEFAULT_CELL,
                        "This expands to: {}",
                        _s(expanded),
                    )
                {
                    // Free the expansion when the text does not fit (upstream d8370864).
                    free_(expanded);
                    break 'out;
                }
                free_(expanded);
            }

            let mut choices = String::with_capacity(256);
            if !oe.is_null() && (*oe).type_ == OptionType::Choice {
                for &choice in (*oe).choices {
                    choices.push_str(choice);
                    choices.push_str(", ");
                }
                let choices = choices.strip_suffix(", ").unwrap();
                if !screen_write_text!(
                    ctx,
                    cx,
                    sx,
                    sy - ((*s).cy - cy),
                    0,
                    &raw const GRID_DEFAULT_CELL,
                    "Available values are: {}",
                    choices
                ) {
                    break 'out;
                }
            }
            if !oe.is_null() && (*oe).type_ == OptionType::Colour {
                if !screen_write_text!(
                    ctx,
                    cx,
                    sx,
                    sy - ((*s).cy - cy),
                    1,
                    &raw const GRID_DEFAULT_CELL,
                    "This is a colour option: ",
                ) {
                    break 'out;
                }
                memcpy__(&raw mut gc, &raw const GRID_DEFAULT_CELL);
                gc.fg = options_get_number___(&*(*item).oo, cstr_to_str(name));
                if !screen_write_text!(
                    ctx,
                    cx,
                    sx,
                    sy - ((*s).cy - cy),
                    0,
                    &raw const gc,
                    "EXAMPLE",
                ) {
                    break 'out;
                }
            }
            if !oe.is_null() && (*oe).flags & OPTIONS_TABLE_IS_STYLE != 0 {
                if !screen_write_text!(
                    ctx,
                    cx,
                    sx,
                    sy - ((*s).cy - cy),
                    1,
                    &raw const GRID_DEFAULT_CELL,
                    "This is a style option: "
                ) {
                    break 'out;
                }
                style_apply(&mut gc, (*item).oo, cstr_to_str(name), ft);
                if !screen_write_text!(ctx, cx, sx, sy - ((*s).cy - cy), 0, &raw mut gc, "EXAMPLE")
                {
                    break 'out;
                }
            }
            if !default_value.is_null()
                && !screen_write_text!(
                    ctx,
                    cx,
                    sx,
                    sy - ((*s).cy - cy),
                    0,
                    &raw const GRID_DEFAULT_CELL,
                    "The default is: {}{}{}",
                    _s(default_value),
                    space,
                    unit,
                )
            {
                break 'out;
            }

            screen_write_cursormove(ctx, cx as i32, (*s).cy as i32 + 1, 0); /* skip line */
            if (*s).cy > cy + sy - 1 {
                break 'out;
            }
            let (wo, go) = if !oe.is_null() && (*oe).flags & OPTIONS_TABLE_IS_ARRAY != 0 {
                (null_mut(), null_mut())
            } else {
                match (*item).scope {
                    window_customize_scope::WINDOW_CUSTOMIZE_PANE => {
                        let wo = options_get_parent((*item).oo);
                        (wo, options_get_parent(wo))
                    }
                    window_customize_scope::WINDOW_CUSTOMIZE_WINDOW
                    | window_customize_scope::WINDOW_CUSTOMIZE_SESSION => {
                        (null_mut(), options_get_parent((*item).oo))
                    }
                    _ => (null_mut(), null_mut()),
                }
            };
            if !wo.is_null() && options_owner(o) != wo {
                let parent = options_get_only(wo, cstr_to_str(name));
                if !parent.is_null() {
                    value = xstrdup_bytes(&options_to_string(parent, None, false));
                    if !screen_write_text!(
                        ctx,
                        (*s).cx,
                        sx,
                        sy - ((*s).cy - cy),
                        0,
                        &raw const GRID_DEFAULT_CELL,
                        "Window value (from window {}): {}{}{}",
                        winlink_of(fs.wl).idx,
                        _s(value),
                        space,
                        unit,
                    ) {
                        break 'out;
                    }
                }
            }
            if !go.is_null() && options_owner(o) != go {
                let parent = options_get_only(go, cstr_to_str(name));
                if !parent.is_null() {
                    value = xstrdup_bytes(&options_to_string(parent, None, false));
                    if !screen_write_text!(
                        ctx,
                        (*s).cx,
                        sx,
                        sy - ((*s).cy - cy),
                        0,
                        &raw const GRID_DEFAULT_CELL,
                        "Global value: {}{}{}",
                        _s(value),
                        space,
                        unit,
                    ) {
                        break 'out;
                    }
                }
            }
        } // 'out:
        free_(value);
        free_(default_value);
        format_free(ft);
    }
}

unsafe fn window_customize_draw(
    modedata: *mut c_void,
    itemdata: Option<NonNull<c_void>>,
    ctx: *mut screen_write_ctx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let data = modedata as *mut window_customize_modedata;
        let item: Option<NonNull<window_customize_itemdata>> = itemdata.map(NonNull::cast);

        let Some(item) = item else {
            return;
        };

        if (*item.as_ptr()).scope == window_customize_scope::WINDOW_CUSTOMIZE_KEY {
            window_customize_draw_key(data, item.as_ptr(), ctx, sx, sy);
        } else {
            window_customize_draw_option(data, item.as_ptr(), ctx, sx, sy);
        }
    }
}

unsafe fn window_customize_menu(modedata: NonNull<c_void>, c: *mut client, key: key_code) {
    unsafe {
        let data: NonNull<window_customize_modedata> = modedata.cast();
        let wp: *mut window_pane = pane_ptr_from_id((*data.as_ptr()).wp);

        let Some(wme) = (*wp).modes.first().copied().and_then(NonNull::new) else {
            return;
        };

        if (*wme.as_ptr()).data != modedata.as_ptr() {
            return;
        }

        window_customize_key(wme, c, null_mut(), None, key, null_mut());
    }
}

unsafe fn window_customize_height(_modedata: *mut c_void, _height: u32) -> u32 {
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

        (*data).data = mode_tree_start(
            wp,
            args,
            Some(window_customize_build),
            Some(window_customize_draw),
            None,
            Some(window_customize_menu),
            Some(window_customize_height),
            None,
            None,
            data.cast(),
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

        for i in 0..(*data).item_size {
            window_customize_free_item(*(*data).item_list.add(i as usize));
        }
        free_((*data).item_list);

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

pub unsafe fn window_customize_free_item_callback(item: NonNull<window_customize_itemdata>) {
    unsafe {
        let data: *mut window_customize_modedata = (*item.as_ptr()).data;

        window_customize_free_item(item.as_ptr());
        window_customize_destroy(data);
    }
}

pub unsafe fn window_customize_set_option_callback(
    c: *mut client,
    item: NonNull<window_customize_itemdata>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let item = item.as_ptr();
        let data: *mut window_customize_modedata = (*item).data.cast();

        let oo: *mut options = (*item).oo;
        let name = cstr_to_str((*item).name);

        let mut key = window_customize_item_key(item);

        if s.is_null() || *s == b'\0' || (*data).dead != 0 {
            return 0;
        }
        if item.is_null() || !window_customize_check_item(data, item, null_mut()) {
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
                let mut err_msg = err.to_string();
                err_msg[0..=0].make_ascii_uppercase();
                status_message_set!(c, -1, 1, false, false, "{err_msg}");
            }
        } else if let Err(err) =
            options_from_string(oo, oe, name, Some(CStr::from_ptr(s.cast()).to_bytes()), false)
        {
            let mut err_msg = err.to_string();
            err_msg[0..=0].make_ascii_uppercase();
            status_message_set!(c, -1, 1, false, false, "{err_msg}");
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
    item: *mut window_customize_itemdata,
    global: i32,
    mut pane: i32,
) {
    unsafe {
        let key = window_customize_item_key(item);

        let name_ptr = (*item).name;
        let name = cstr_to_str((*item).name);
        let mut space = c!("");
        let mut fs: cmd_find_state = zeroed();

        if item.is_null() || !window_customize_check_item(data, item, &raw mut fs) {
            return;
        }
        let o = options_get(&mut *(*item).oo, name);
        if o.is_null() {
            return;
        }

        let oe = options_table_entry(o);
        if !oe.is_null() && !(*oe).scope & OPTIONS_TABLE_PANE != 0 {
            pane = 0;
        }
        let scope: window_customize_scope;
        let oo: *mut options;
        if !oe.is_null() && (*oe).flags & OPTIONS_TABLE_IS_ARRAY != 0 {
            scope = (*item).scope;
            oo = (*item).oo;
        } else {
            if global != 0 {
                match (*item).scope {
                    window_customize_scope::WINDOW_CUSTOMIZE_NONE
                    | window_customize_scope::WINDOW_CUSTOMIZE_KEY
                    | window_customize_scope::WINDOW_CUSTOMIZE_SERVER
                    | window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_SESSION
                    | window_customize_scope::WINDOW_CUSTOMIZE_GLOBAL_WINDOW => {
                        scope = (*item).scope;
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
                match (*item).scope {
                    window_customize_scope::WINDOW_CUSTOMIZE_NONE
                    | window_customize_scope::WINDOW_CUSTOMIZE_KEY
                    | window_customize_scope::WINDOW_CUSTOMIZE_SERVER
                    | window_customize_scope::WINDOW_CUSTOMIZE_SESSION => scope = (*item).scope,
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

            if scope == (*item).scope {
                oo = (*item).oo;
            } else {
                oo = window_customize_get_tree(scope, &raw mut fs);
            }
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

            let new_item = Box::new(window_customize_itemdata {
                data,
                scope,
                oo,
                name: xstrdup(name_ptr).as_ptr(),
                array_key: key.map_or(null_mut(), |key| xstrdup__(&key.to_string())),
                table: null_mut(),
                key: 0,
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
    item: *mut window_customize_itemdata,
) {
    unsafe {
        if item.is_null() || !window_customize_check_item(data, item, null_mut()) {
            return;
        }

        let o = options_get(&mut *(*item).oo, cstr_to_str((*item).name));
        if o.is_null() {
            return;
        }
        let key = window_customize_item_key(item);
        if key.is_some() && item.cast() == mode_tree_get_current_ptr((*data).data) {
            mode_tree_up((*data).data, 0);
        }
        _ = options_remove_or_default(o, key.as_ref());
    }
}

pub unsafe fn window_customize_reset_option(
    data: *mut window_customize_modedata,
    item: *mut window_customize_itemdata,
) {
    unsafe {
        if item.is_null() || !window_customize_check_item(data, item, null_mut()) {
            return;
        }
        if !(*item).array_key.is_null() {
            return;
        }

        let mut oo = (*item).oo;
        while !oo.is_null() {
            let o = options_get_only((*item).oo, cstr_to_str((*item).name));
            if !o.is_null() {
                _ = options_remove_or_default(o, None);
            }
            oo = options_get_parent(oo);
        }
    }
}

pub unsafe fn window_customize_set_command_callback(
    c: *mut client,
    item: NonNull<window_customize_itemdata>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let item = item.as_ptr();
        let data: *mut window_customize_modedata = (*item).data;
        if s.is_null() || *s == b'\0' || (*data).dead != 0 {
            return 0;
        }
        if item.is_null() {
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
    item: NonNull<window_customize_itemdata>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let item = item.as_ptr();
        let data: *mut window_customize_modedata = (*item).data;
        if s.is_null() || *s == b'\0' || (*data).dead != 0 {
            return 0;
        }
        if item.is_null() {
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
    item: *mut window_customize_itemdata,
) {
    unsafe {
        if item.is_null() {
            return;
        }
        let key = (*item).key;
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

            let new_item = Box::new(window_customize_itemdata {
                data,
                scope: (*item).scope,
                table: xstrdup((*item).table).as_ptr(),
                key,
                oo: null_mut(),
                name: null_mut(),
                array_key: null_mut(),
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

            let new_item = Box::new(window_customize_itemdata {
                data,
                scope: (*item).scope,
                table: xstrdup((*item).table).as_ptr(),
                key,
                oo: null_mut(),
                name: null_mut(),
                array_key: null_mut(),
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
                Box::leak(new_item),
            );
            free_(prompt);
        }
    }
}

pub unsafe fn window_customize_unset_key(
    data: *mut window_customize_modedata,
    item: *mut window_customize_itemdata,
) {
    unsafe {
        if item.is_null() {
            return;
        }
        let Some((kt, bd)) = window_customize_get_key(item) else {
            return;
        };

        if item == mode_tree_get_current_ptr((*data).data).cast() {
            mode_tree_collapse_current((*data).data);
            mode_tree_up((*data).data, 0);
        }
        key_bindings_remove(&kt, bd.key);
    }
}

pub unsafe fn window_customize_reset_key(
    data: *mut window_customize_modedata,
    item: *mut window_customize_itemdata,
) {
    unsafe {
        if item.is_null() {
            return;
        }
        let Some((kt, bd)) = window_customize_get_key(item) else {
            return;
        };

        let dd = key_bindings_get_default(&kt, bd.key);
        if dd.as_ref().is_some_and(|dd| dd.cmds.as_ptr() == bd.cmds.as_ptr()) {
            return;
        }
        if dd.is_none() && item == mode_tree_get_current_ptr((*data).data).cast() {
            mode_tree_collapse_current((*data).data);
            mode_tree_up((*data).data, 0);
        }
        key_bindings_reset(&kt, bd.key);
    }
}

pub unsafe fn window_customize_change_each(
    modedata: NonNull<c_void>,
    itemdata: NonNull<c_void>,
    _c: *mut client,
    _key: key_code,
) {
    unsafe {
        let data: NonNull<window_customize_modedata> = modedata.cast();
        let item: NonNull<window_customize_itemdata> = itemdata.cast();

        let data = data.as_ptr();
        let item = item.as_ptr();

        match (*data).change {
            window_customize_change::WINDOW_CUSTOMIZE_UNSET => {
                if (*item).scope == window_customize_scope::WINDOW_CUSTOMIZE_KEY {
                    window_customize_unset_key(data, item);
                } else {
                    window_customize_unset_option(data, item);
                }
            }
            window_customize_change::WINDOW_CUSTOMIZE_RESET => {
                if (*item).scope == window_customize_scope::WINDOW_CUSTOMIZE_KEY {
                    window_customize_reset_key(data, item);
                } else {
                    window_customize_reset_option(data, item);
                }
            }
        }
        if (*item).scope != window_customize_scope::WINDOW_CUSTOMIZE_KEY {
            options_push_changes(cstr_to_str((*item).name));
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

        let item: *mut window_customize_itemdata = mode_tree_get_current_ptr((*data).data).cast();
        // The prompt opens only on an item, where 3.8 reads it without a
        // check.
        if item.is_null() {
            return 0;
        }
        match (*data).change {
            window_customize_change::WINDOW_CUSTOMIZE_UNSET => {
                if (*item).scope == window_customize_scope::WINDOW_CUSTOMIZE_KEY {
                    window_customize_unset_key(data, item);
                } else {
                    window_customize_unset_option(data, item);
                }
            }
            window_customize_change::WINDOW_CUSTOMIZE_RESET => {
                if (*item).scope == window_customize_scope::WINDOW_CUSTOMIZE_KEY {
                    window_customize_reset_key(data, item);
                } else {
                    window_customize_reset_option(data, item);
                }
            }
        }
        if (*item).scope != window_customize_scope::WINDOW_CUSTOMIZE_KEY {
            options_push_changes(cstr_to_str((*item).name));
        }
        mode_tree_build((*data).data);
        mode_tree_draw(&mut *(*data).data);
        (*pane_ptr_from_id((*data).wp)).flags |= window_pane_flags::PANE_REDRAW;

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

        mode_tree_each_tagged(
            (*data).data,
            Some(window_customize_change_each),
            c,
            KEYC_NONE,
            0,
        );
        mode_tree_build(&mut *(*data).data);
        mode_tree_draw(&mut *(*data).data);
        (*pane_ptr_from_id((*data).wp)).flags |= window_pane_flags::PANE_REDRAW;

        0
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
        // A category's line has no item.
        let mut item: *mut window_customize_itemdata = mode_tree_get_current_ptr((*data).data).cast();
        let prompt: *mut u8;
        let finished: i32 = mode_tree_key((*data).data, c, &raw mut key, m, null_mut(), null_mut());

        let new_item: *mut window_customize_itemdata = mode_tree_get_current_ptr((*data).data).cast();
        if item != new_item {
            item = new_item;
        }

        // Keys that do not fit in a byte (with modifiers or special keys) must
        // not match by their low byte, C compares the whole key code.
        match u8::try_from(key).unwrap_or(0) {
            b'\r' | b's' => {
                if !item.is_null() {
                    if (*item).scope == window_customize_scope::WINDOW_CUSTOMIZE_KEY {
                        window_customize_set_key(c, data, item);
                    } else {
                        window_customize_set_option(c, data, item, 0, 1);
                        options_push_changes(cstr_to_str((*item).name));
                    }
                    mode_tree_build((*data).data);
                }
            }
            b'w' => {
                if !(item.is_null()
                    || (*item).scope == window_customize_scope::WINDOW_CUSTOMIZE_KEY)
                {
                    window_customize_set_option(c, data, item, 0, 0);
                    options_push_changes(cstr_to_str((*item).name));
                    mode_tree_build((*data).data);
                }
            }
            b'S' | b'W' => {
                if !(item.is_null()
                    || (*item).scope == window_customize_scope::WINDOW_CUSTOMIZE_KEY)
                {
                    window_customize_set_option(c, data, item, 1, 0);
                    options_push_changes(cstr_to_str((*item).name));
                    mode_tree_build((*data).data);
                }
            }
            b'd' => {
                if !(item.is_null() || !(*item).array_key.is_null()) {
                    prompt = format_nul!("Reset {} to default? ", _s((*item).name));
                    (*data).references += 1;
                    (*data).change = window_customize_change::WINDOW_CUSTOMIZE_RESET;
                    mode_tree_set_prompt(
                        (*data).data,
                        c,
                        prompt,
                        c!(""),
                        PromptType::Command,
                        prompt_flags::PROMPT_SINGLE | prompt_flags::PROMPT_NOFORMAT,
                        window_customize_change_current_callback,
                        window_customize_free_callback,
                        data,
                    );
                    free_(prompt);
                }
            }
            b'D' => {
                let tagged = mode_tree_count_tagged((*data).data);
                if tagged != 0 {
                    prompt = format_nul!("Reset {} tagged to default? ", tagged);
                    (*data).references += 1;
                    (*data).change = window_customize_change::WINDOW_CUSTOMIZE_RESET;
                    mode_tree_set_prompt(
                        (*data).data,
                        c,
                        prompt,
                        c!(""),
                        PromptType::Command,
                        prompt_flags::PROMPT_SINGLE | prompt_flags::PROMPT_NOFORMAT,
                        window_customize_change_tagged_callback,
                        window_customize_free_callback,
                        data,
                    );
                    free_(prompt);
                }
            }
            b'u' => {
                if !item.is_null() {
                    prompt = if !(*item).array_key.is_null() {
                        format_nul!("Unset {}[{}]? ", _s((*item).name), _s((*item).array_key))
                    } else {
                        format_nul!("Unset {}? ", _s((*item).name))
                    };
                    (*data).references += 1;
                    (*data).change = window_customize_change::WINDOW_CUSTOMIZE_UNSET;
                    mode_tree_set_prompt(
                        (*data).data,
                        c,
                        prompt,
                        c!(""),
                        PromptType::Command,
                        prompt_flags::PROMPT_SINGLE | prompt_flags::PROMPT_NOFORMAT,
                        window_customize_change_current_callback,
                        window_customize_free_callback,
                        data,
                    );
                    free_(prompt);
                }
            }
            b'U' => {
                let tagged = mode_tree_count_tagged((*data).data);
                if tagged != 0 {
                    prompt = format_nul!("Unset {} tagged? ", tagged);
                    (*data).references += 1;
                    (*data).change = window_customize_change::WINDOW_CUSTOMIZE_UNSET;
                    mode_tree_set_prompt(
                        (*data).data,
                        c,
                        prompt,
                        c!(""),
                        PromptType::Command,
                        prompt_flags::PROMPT_SINGLE | prompt_flags::PROMPT_NOFORMAT,
                        window_customize_change_tagged_callback,
                        window_customize_free_callback,
                        data,
                    );
                    free_(prompt);
                }
            }
            b'H' => {
                (*data).hide_global = !(*data).hide_global;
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
