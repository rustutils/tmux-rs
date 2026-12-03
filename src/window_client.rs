// Copyright (c) 2017 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use crate::libc::strcmp;
use crate::*;

static WINDOW_CLIENT_DEFAULT_COMMAND: &str = "detach-client -t '%%'";
static WINDOW_CLIENT_DEFAULT_FORMAT: &str = "#{t/p:client_activity}: session #{session_name}";
static WINDOW_CLIENT_DEFAULT_KEY_FORMAT: &str =
    "#{?#{e|<:#{line},10},#{line},#{?#{e|<:#{line},36},M-#{a:#{e|+:97,#{e|-:#{line},10}}},}}";

static WINDOW_CLIENT_MENU_ITEMS: [menu_item; 8] = [
    menu_item::new("Detach", b'd' as _, null()),
    menu_item::new("Detach Tagged", b'D' as _, null()),
    menu_item::new("", KEYC_NONE, null()),
    menu_item::new("Tag", b't' as _, null()),
    menu_item::new("Tag All", b'\x14' as _, null()),
    menu_item::new("Tag None", b'T' as _, null()),
    menu_item::new("", KEYC_NONE, null()),
    menu_item::new("Cancel", b'q' as _, null()),
];

pub static WINDOW_CLIENT_MODE: window_mode = window_mode {
    name: "client-mode",
    default_format: Some(WINDOW_CLIENT_DEFAULT_FORMAT),

    init: window_client_init,
    free: window_client_free,
    resize: window_client_resize,
    update: Some(window_client_update),
    style_changed: None,
    key: Some(window_client_key),
    key_table: None,
    command: None,
    formats: None,
};

#[derive(num_enum::TryFromPrimitive)]
#[repr(u32)]
pub enum window_client_sort_type {
    WINDOW_CLIENT_BY_NAME,
    WINDOW_CLIENT_BY_SIZE,
    WINDOW_CLIENT_BY_CREATION_TIME,
    WINDOW_CLIENT_BY_ACTIVITY_TIME,
}
static WINDOW_CLIENT_SORT_LIST: [&str; 4] = ["name", "size", "creation", "activity"];

/// A line of the client tree: the client by ID and its terminal's name,
/// copied when the line is built (the Enter command names the client by
/// it, as 3.8's item->ttyname).
pub struct window_client_itemdata {
    c: ClientId,
    ttyname: Option<String>,
}

/// The client of a line, or null when it is gone.
///
/// # Safety
/// `item` must point to a live line of the tree.
unsafe fn window_client_item_client(item: *const window_client_itemdata) -> *mut client {
    unsafe { client_from_id((*item).c).unwrap_or(null_mut()) }
}

pub struct window_client_modedata {
    wp: Option<PaneId>,

    data: *mut mode_tree_data,
    format: *mut u8,
    key_format: *mut u8,
    command: *mut u8,

    item_list: Vec<*mut window_client_itemdata>,
}

/// Adds a line for `c` to the tree's list and takes a reference to the
/// client.
///
/// # Safety
/// `data` must be the mode's data and `c` a live client.
pub unsafe fn window_client_add_item(data: *mut window_client_modedata, c: *mut client) {
    unsafe {
        (*c).references += 1;
        let item = Box::new(window_client_itemdata {
            c: (*c).id,
            ttyname: (*c).ttyname.clone(),
        });
        (*data).item_list.push(Box::into_raw(item));
    }
}

/// Frees a line made by [`window_client_add_item`] and gives its
/// reference back.
///
/// # Safety
/// `item` must come from [`window_client_add_item`] and not be used
/// after.
pub unsafe fn window_client_free_item(item: *mut window_client_itemdata) {
    unsafe {
        let item = Box::from_raw(item);
        if let Some(c) = client_from_id(item.c) {
            server_client_unref(c);
        }
    }
}

pub unsafe fn window_client_build(
    modedata: NonNull<c_void>,
    sort_crit: *mut mode_tree_sort_criteria,
    _tag: *mut u64,
    filter: *const u8,
) {
    unsafe {
        let data: NonNull<window_client_modedata> = modedata.cast();
        let data = data.as_ptr();

        for item in (*data).item_list.drain(..) {
            window_client_free_item(item);
        }
        (*data).item_list = Vec::new();

        for c in clients_iter() {
            if client_get_session(c).is_null() || (*c).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
                continue;
            }

            window_client_add_item(data, c);
        }

        // TODO double check this ordering is correct
        match window_client_sort_type::try_from((*sort_crit).field) {
            Ok(window_client_sort_type::WINDOW_CLIENT_BY_SIZE) => {
                (*data).item_list.sort_by(|itema, itemb| {
                    let ca = window_client_item_client(*itema);
                    let cb = window_client_item_client(*itemb);

                    (*cb)
                        .tty
                        .state.sx
                        .cmp(&(*ca).tty.state.sx)
                        .then_with(|| (*cb).tty.state.sy.cmp(&(*ca).tty.state.sy))
                        .then_with(|| i32_to_ordering(strcmp((*ca).name, (*cb).name)))
                        .maybe_reverse((*sort_crit).reversed)
                });
            }
            Ok(window_client_sort_type::WINDOW_CLIENT_BY_CREATION_TIME) => {
                (*data).item_list.sort_by(|itema, itemb| {
                    let ca = window_client_item_client(*itema);
                    let cb = window_client_item_client(*itemb);

                    timer::new(&raw const (*cb).creation_time)
                        .cmp(&timer::new(&raw const (*ca).creation_time))
                        .then_with(|| i32_to_ordering(strcmp((*ca).name, (*cb).name)))
                        .maybe_reverse((*sort_crit).reversed)
                });
            }
            Ok(window_client_sort_type::WINDOW_CLIENT_BY_ACTIVITY_TIME) => {
                (*data).item_list.sort_by(|itema, itemb| {
                    let ca = window_client_item_client(*itema);
                    let cb = window_client_item_client(*itemb);

                    timer::new(&raw const (*cb).activity_time)
                        .cmp(&timer::new(&raw const (*ca).activity_time))
                        .then_with(|| i32_to_ordering(strcmp((*ca).name, (*cb).name)))
                        .maybe_reverse((*sort_crit).reversed)
                });
            }
            _ => {}
        }

        for item in (*data).item_list.iter().copied() {
            let c = window_client_item_client(item);

            if !filter.is_null() {
                let cp = format_single(null_mut(), cstr_to_str(filter), c, null_mut(), None, null_mut());
                if !format_true(cp) {
                    free_(cp);
                    continue;
                }
                free_(cp);
            }

            let text = format_single(
                null_mut(),
                cstr_to_str((*data).format),
                c,
                null_mut(),
                None,
                null_mut(),
            );
            mode_tree_add(
                (*data).data,
                null_mut(),
                item.cast(),
                c as u64,
                cstr_to_str((*c).name),
                text,
                None,
            );
            free_(text);
        }
    }
}

pub unsafe fn window_client_draw(
    _modedata: *mut c_void,
    itemdata: Option<NonNull<c_void>>,
    ctx: *mut screen_write_ctx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let item: Option<NonNull<window_client_itemdata>> = itemdata.map(NonNull::cast);
        let c = window_client_item_client(item.unwrap().as_ptr());
        if c.is_null() {
            return;
        }
        let s = (*ctx).s;

        let cx = (*s).cx;
        let cy = (*s).cy;

        if client_get_session(c).is_null() || (*c).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
            return;
        }
        let wp = window_active_pane(winlink_window((*client_get_session(c)).curw_id()));

        let mut lines = status_line_size(c);
        if lines >= sy {
            lines = 0;
        }
        let at = if status_at_line(c) == 0 { lines } else { 0 };

        screen_write_cursormove(ctx, cx as i32, (cy + at) as i32, 0);
        screen_write_preview(ctx, &raw mut (*wp).term.base, sx, sy - 2 - lines);

        if at != 0 {
            screen_write_cursormove(ctx, cx as i32, (cy + 2) as i32, 0);
        } else {
            screen_write_cursormove(ctx, cx as i32, (cy + sy - 1 - lines) as i32, 0);
        }
        screen_write_hline(ctx, sx, 0, 0, box_lines::BOX_LINES_DEFAULT, null());

        if at != 0 {
            screen_write_cursormove(ctx, cx as i32, cy as i32, 0);
        } else {
            screen_write_cursormove(ctx, cx as i32, (cy + sy - lines) as i32, 0);
        }
        screen_write_fast_copy(ctx, &raw mut (*c).status.screen, 0, 0, sx, lines);
    }
}

pub unsafe fn window_client_menu(modedata: NonNull<c_void>, c: *mut client, key: key_code) {
    unsafe {
        let data: NonNull<window_client_modedata> = modedata.cast();
        let wp: *mut window_pane = pane_ptr_from_id((*data.as_ptr()).wp);

        if let Some(wme) = (*wp).modes.first().copied().and_then(NonNull::new)
            && (*wme.as_ptr()).data == modedata.as_ptr()
        {
            window_client_key(wme, c, null_mut(), None, key, null_mut());
        }
    }
}

pub unsafe fn window_client_get_key(
    modedata: NonNull<c_void>,
    itemdata: NonNull<c_void>,
    line: u32,
) -> key_code {
    unsafe {
        let data: NonNull<window_client_modedata> = modedata.cast();
        let item: NonNull<window_client_itemdata> = itemdata.cast();

        let ft = format_create(null_mut(), null_mut(), FORMAT_NONE, format_flags::empty());
        format_defaults(ft, window_client_item_client(item.as_ptr()), None, None, None);
        format_add!(ft, "line", "{line}");

        let expanded = format_expand(ft, (*data.as_ptr()).key_format);
        let key = key_string_lookup_string(expanded);
        free_(expanded);
        format_free(ft);
        key
    }
}

pub unsafe fn window_client_init(
    wme: NonNull<window_mode_entry>,
    _fs: *mut cmd_find_state,
    args: *mut args,
) -> *mut screen {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme.as_ptr()).wp);
        let mut s: *mut screen = null_mut();

        let data: *mut window_client_modedata =
            xcalloc1::<window_client_modedata>() as *mut window_client_modedata;
        // xcalloc returns zeroed memory, and a Vec is not valid when zeroed.
        std::ptr::write(&raw mut (*data).item_list, Vec::new());
        (*wme.as_ptr()).data = data.cast();
        (*data).wp = pane_id_from_ptr(wp);

        if args.is_null() || !args_has(args, 'F') {
            (*data).format = xstrdup__(WINDOW_CLIENT_DEFAULT_FORMAT);
        } else {
            (*data).format = xstrdup(args_get_(args, 'F')).as_ptr();
        }
        if args.is_null() || !args_has(args, 'K') {
            (*data).key_format = xstrdup__(WINDOW_CLIENT_DEFAULT_KEY_FORMAT);
        } else {
            (*data).key_format = xstrdup(args_get_(args, 'K')).as_ptr();
        }
        if args.is_null() || args_count(args) == 0 {
            (*data).command = xstrdup__(WINDOW_CLIENT_DEFAULT_COMMAND);
        } else {
            (*data).command = xstrdup(args_string(args, 0)).as_ptr();
        }

        (*data).data = mode_tree_start(
            wp,
            args,
            Some(window_client_build),
            Some(window_client_draw),
            None,
            Some(window_client_menu),
            None,
            Some(window_client_get_key),
            data.cast(),
            WINDOW_CLIENT_MENU_ITEMS.as_slice(),
            &WINDOW_CLIENT_SORT_LIST,
            &raw mut s,
        );
        mode_tree_zoom((*data).data, args);

        mode_tree_build((*data).data);
        mode_tree_draw(&mut *(*data).data);

        s
    }
}

pub unsafe fn window_client_free(wme: NonNull<window_mode_entry>) {
    unsafe {
        let data: *mut window_client_modedata = (*wme.as_ptr()).data as *mut window_client_modedata;

        if data.is_null() {
            return;
        }

        mode_tree_free((*data).data);

        for item in (*data).item_list.drain(..) {
            window_client_free_item(item);
        }
        // Drop the Vec before freeing the raw allocation.
        std::ptr::drop_in_place(&raw mut (*data).item_list);

        free_((*data).format);
        free_((*data).key_format);
        free_((*data).command);

        free_(data);
    }
}

pub unsafe fn window_client_resize(wme: NonNull<window_mode_entry>, sx: u32, sy: u32) {
    unsafe {
        let data = (*wme.as_ptr()).data as *mut window_client_modedata;

        mode_tree_resize((*data).data, sx, sy);
    }
}

pub unsafe fn window_client_update(wme: NonNull<window_mode_entry>) {
    unsafe {
        let data = (*wme.as_ptr()).data as *mut window_client_modedata;

        mode_tree_build((*data).data);
        mode_tree_draw(&mut *(*data).data);
        (*pane_ptr_from_id((*data).wp)).flags |= window_pane_flags::PANE_REDRAW;
    }
}

pub unsafe fn window_client_do_detach(
    modedata: NonNull<c_void>,
    itemdata: NonNull<c_void>,
    _c: *mut client,
    key: key_code,
) {
    let data: NonNull<window_client_modedata> = modedata.cast();
    let item: NonNull<window_client_itemdata> = itemdata.cast();

    // TODO I'm not conviced this NonNull (item) is correct here

    unsafe {
        if item == mode_tree_get_current((*data.as_ptr()).data).cast() {
            mode_tree_down((*data.as_ptr()).data, 0);
        }
        let c = window_client_item_client(item.as_ptr());
        if c.is_null() {
            return;
        }
        if key == 'd' as key_code || key == 'D' as key_code {
            server_client_detach(c, msgtype::MSG_DETACH);
        } else if key == 'x' as key_code || key == 'X' as key_code {
            server_client_detach(c, msgtype::MSG_DETACHKILL);
        } else if key == 'z' as key_code || key == 'Z' as key_code {
            server_client_suspend(c);
        }
    }
}

pub unsafe fn window_client_key(
    wme: NonNull<window_mode_entry>,
    c: *mut client,
    _: *mut session,
    _wl: Option<WinlinkId>,
    mut key: key_code,
    m: *mut mouse_event,
) {
    unsafe {
        let wp = pane_ptr_from_id((*wme.as_ptr()).wp);
        let data = (*wme.as_ptr()).data as *mut window_client_modedata;
        let mtd: *mut mode_tree_data = (*data).data;

        let mut finished = mode_tree_key(mtd, c, &raw mut key, m, null_mut(), null_mut()) != 0;
        // Keys that do not fit in a byte (with modifiers or special keys) must
        // not match by their low byte, C compares the whole key code.
        match u8::try_from(key).unwrap_or(0) {
            b'd' | b'x' | b'z' => {
                let item: NonNull<window_client_itemdata> = mode_tree_get_current(mtd).cast();
                window_client_do_detach(NonNull::new(data.cast()).unwrap(), item.cast(), c, key);
                mode_tree_build(mtd);
            }
            b'D' | b'X' | b'Z' => {
                mode_tree_each_tagged(mtd, Some(window_client_do_detach), c, key, 0);
                mode_tree_build(mtd);
            }
            b'\r' => {
                let item: NonNull<window_client_itemdata> = mode_tree_get_current(mtd).cast();
                mode_tree_run_command(
                    c,
                    null_mut(),
                    (*data).command,
                    (*item.as_ptr()).ttyname.as_deref(),
                );
                finished = true;
            }
            _ => (),
        }

        if finished || server_client_how_many() == 0 {
            window_pane_reset_mode(wp);
        } else {
            mode_tree_draw(&mut *mtd);
            (*wp).flags |= window_pane_flags::PANE_REDRAW;
        }
    }
}
