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
use crate::sort::{SortCriteria, SortOrder};
use crate::sort_get::sort_get_clients;
use crate::*;

static WINDOW_CLIENT_DEFAULT_COMMAND: &str = "detach-client -t '%%'";
static WINDOW_CLIENT_DEFAULT_FORMAT: &str =
    "#[fg=themelightgrey]#{t/p:client_activity}: session #[default]#{session_name}";
static WINDOW_CLIENT_DEFAULT_KEY_FORMAT: &str =
    "#{?#{e|<:#{line},10},#{line},#{e|<:#{line},36},M-#{a:#{e|+:97,#{e|-:#{line},10}}}}";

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
    flags: window_mode_flags::empty(),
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

/// The orders the O key cycles through, as 3.8's
/// `window_client_order_seq`.
static WINDOW_CLIENT_ORDER_SEQ: [SortOrder; 4] = [
    SortOrder::Name,
    SortOrder::Size,
    SortOrder::Creation,
    SortOrder::Activity,
];

/// A line of the client tree: the client by ID and its terminal's name,
/// copied when the line is built (the Enter command names the client by
/// it, as 3.8's item->ttyname).
#[derive(Clone, PartialEq, Eq)]
pub struct window_client_itemdata {
    c: ClientId,
    ttyname: Option<String>,
}

/// The client of a line, or null when it is gone.
///
/// # Safety
/// As `client_from_id`.
unsafe fn window_client_item_client(item: &window_client_itemdata) -> *mut client {
    unsafe { client_from_id(item.c).unwrap_or(null_mut()) }
}

/// The client mode's tree.
type ClientTree = mode_tree_data<window_client_modedata, window_client_itemdata>;

pub struct window_client_modedata {
    wp: Option<PaneId>,

    data: *mut ClientTree,
    format: *mut u8,
    key_format: *mut u8,
    command: *mut u8,

    /// Leave the mode's own pane out of the preview (-h): the
    /// client's last pane is shown instead, or no pane.
    hide_this_pane: bool,
    /// The preview shows the info view (-i, the i key).
    preview_is_info: bool,
}

/// The client mode's build callback: the attached clients with a session
/// in the order of `sort_crit` (`sort_get_clients`), filtered by `filter`.
///
/// # Safety
/// `modedata` must be the client mode's data.
pub unsafe fn window_client_build(
    data: NonNull<window_client_modedata>,
    sort_crit: &SortCriteria,
    _tag: *mut u64,
    filter: *const u8,
) {
    unsafe {
        let data = data.as_ptr();

        for c in sort_get_clients(sort_crit) {
            if client_get_session(c).is_null() || (*c).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
                continue;
            }
            let item = window_client_itemdata {
                c: (*c).id,
                ttyname: (*c).ttyname.clone(),
            };

            if !filter.is_null() {
                let cp = format_single_bytes(null_mut(), filter, c, null_mut(), None, null_mut());
                if !format_true(cp) {
                    free_(cp);
                    continue;
                }
                free_(cp);
            }

            let text = format_single_bytes(
                null_mut(),
                (*data).format,
                c,
                null_mut(),
                None,
                null_mut(),
            );
            // The client's ID is its tag, which keeps its tagged state
            // (3.8 uses its address).
            mode_tree_add((*data).data, None, item, (*c).id.0, (*c).name.as_str(), text, None);
            free_(text);
        }
    }
}

/// The info view of a client (`window_client_draw_info`): its
/// terminal, its features and the options that need them, then the line
/// after the keys down to the bottom.
///
/// # Safety
/// `c` must be a live client with a session and `ctx` a started context
/// with the cursor at the preview.
unsafe fn window_client_draw_info(c: *mut client, ctx: *mut screen_write_ctx, sx: u32, sy: u32) {
    unsafe {
        let (cx, cy) = ((*(*ctx).s).cx, (*(*ctx).s).cy);
        let w = winlink_window((*client_get_session(c)).curw_id());

        let ft = format_create_defaults(null_mut(), c, null_mut(), None, null_mut());
        let invalid = (*c).tty.term().flags.contains(term_flags::TERM_INVALIDMS);
        format_add!(ft, "clipboard_invalid", "{}", invalid as i32);

        let mut i = 0;
        for line in tree_preview::info::CLIENT.iter().take(sy as usize) {
            let expanded = crate::format_env::format_engine_expand(ft, line.as_bytes(), false);
            screen_write_cursormove(ctx, cx as i32, (cy + i) as i32, 0);
            format_draw(ctx, &GRID_DEFAULT_CELL, sx, &expanded, null_mut(), 0);
            i += 1;
        }
        if sx > 14 && i < sy {
            let mut gc = GRID_DEFAULT_CELL;
            style_apply(&mut gc, (*w).options, "tree-mode-border-style", null_mut());
            screen_write_cursormove(ctx, (cx + 14) as i32, (cy + i) as i32, 0);
            screen_write_vline(ctx, sy - i, 0, 0, &gc);
        }
        format_free(ft);
    }
}

/// Draws a client's preview: its active pane (with -h not the mode's
/// own, its last pane then), the line under it and its status line, or
/// its info view.
///
/// # Safety
/// `data` must be the client mode's data and `ctx` a started context
/// with the cursor at the preview.
pub unsafe fn window_client_draw(
    data: NonNull<window_client_modedata>,
    item: &window_client_itemdata,
    ctx: *mut screen_write_ctx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let c = window_client_item_client(item);
        if c.is_null() {
            return;
        }
        let s = (*ctx).s;

        let cx = (*s).cx;
        let cy = (*s).cy;

        if client_get_session(c).is_null() || (*c).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
            return;
        }
        let data = data.as_ptr();
        if (*data).preview_is_info {
            window_client_draw_info(c, ctx, sx, sy);
            return;
        }
        let w = winlink_window((*client_get_session(c)).curw_id());
        let mut wp = window_active_pane(w);
        if (*data).hide_this_pane && (*data).wp == Some(PaneId((*wp).id)) {
            wp = window_pane_ptr((*w).state.panes.last_active());
        }

        let mut lines = status_line_size(c);
        if lines >= sy {
            lines = 0;
        }
        let at = if status_at_line(c) == 0 { lines } else { 0 };

        screen_write_cursormove(ctx, cx as i32, (cy + at) as i32, 0);
        if !wp.is_null() {
            screen_write_preview(ctx, &raw mut (*wp).term.base, sx, sy - 2 - lines);
        }

        if at != 0 {
            screen_write_cursormove(ctx, cx as i32, (cy + 2) as i32, 0);
        } else {
            screen_write_cursormove(ctx, cx as i32, (cy + sy - 1 - lines) as i32, 0);
        }
        let mut gc = GRID_DEFAULT_CELL;
        style_apply(&mut gc, (*w).options, "tree-mode-border-style", null_mut());
        screen_write_hline(ctx, sx, 0, 0, box_lines::BOX_LINES_DEFAULT, &gc);

        if at != 0 {
            screen_write_cursormove(ctx, cx as i32, cy as i32, 0);
        } else {
            screen_write_cursormove(ctx, cx as i32, (cy + sy - lines) as i32, 0);
        }
        screen_write_fast_copy(ctx, (*c).status.base_mut(), 0, 0, sx, lines);
    }
}

pub unsafe fn window_client_menu(data: NonNull<window_client_modedata>, c: *mut client, key: key_code) {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*data.as_ptr()).wp);

        if let Some(wme) = (*wp).modes.first().copied().and_then(NonNull::new)
            && (*wme.as_ptr()).data == data.as_ptr().cast()
        {
            window_client_key(wme, c, null_mut(), None, key, null_mut());
        }
    }
}

pub unsafe fn window_client_get_key(
    data: NonNull<window_client_modedata>,
    item: &window_client_itemdata,
    line: u32,
) -> key_code {
    unsafe {
        let ft = format_create(null_mut(), null_mut(), FORMAT_NONE, format_flags::empty());
        format_defaults(ft, window_client_item_client(item), None, None, None);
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
        (*wme.as_ptr()).data = data.cast();
        (*data).wp = pane_id_from_ptr(wp);
        (*data).hide_this_pane = !args.is_null() && args_has(args, 'h');
        (*data).preview_is_info = !args.is_null() && args_has(args, 'i');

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
            ModeTreeCallbacks {
                build: window_client_build,
                draw: window_client_draw,
                search: None,
                menu: Some(window_client_menu),
                height: None,
                key: Some(window_client_get_key),
                swap: None,
                help: Some(&crate::mode_tree::help::CLIENT),
            },
            NonNull::new(data).unwrap(),
            WINDOW_CLIENT_MENU_ITEMS.as_slice(),
            &WINDOW_CLIENT_ORDER_SEQ,
            &raw mut s,
        );
        mode_tree_zoom((*data).data, args);
        mode_tree_view_name(&mut *(*data).data, if (*data).preview_is_info { "info" } else { "preview" });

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
    data: NonNull<window_client_modedata>,
    item: &window_client_itemdata,
    _c: *mut client,
    key: key_code,
) {
    unsafe {
        if *item == mode_tree_get_current((*data.as_ptr()).data) {
            mode_tree_down((*data.as_ptr()).data, 0);
        }
        let c = window_client_item_client(item);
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
        let mtd = (*data).data;

        let mut finished = mode_tree_key(mtd, c, &raw mut key, m, null_mut(), null_mut()) != 0;
        // Keys that do not fit in a byte (with modifiers or special keys) must
        // not match by their low byte, C compares the whole key code.
        match u8::try_from(key).unwrap_or(0) {
            b'd' | b'x' | b'z' => {
                let item = mode_tree_get_current(mtd);
                window_client_do_detach(NonNull::new(data).unwrap(), &item, c, key);
                mode_tree_build(mtd);
            }
            b'D' | b'X' | b'Z' => {
                mode_tree_each_tagged(mtd, window_client_do_detach, c, key, 0);
                mode_tree_build(mtd);
            }
            b'i' => {
                (*data).preview_is_info = !(*data).preview_is_info;
                mode_tree_view_name(&mut *mtd, if (*data).preview_is_info { "info" } else { "preview" });
                mode_tree_build(mtd);
            }
            b'\r' => {
                let item = mode_tree_get_current(mtd);
                mode_tree_run_command(c, null_mut(), (*data).command, item.ttyname.as_deref());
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
