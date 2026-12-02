// Copyright (c) 2019 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! Menus (menu.c): the adapter. state.rs has the menu and what keys and
//! the mouse do to it. This file builds a menu from items with formats,
//! keeps what is drawn with (the styles, a screen) and runs the chosen
//! item.

use crate::*;
use crate::options_::*;

pub mod state;
pub use state::{Menu, MenuAction, MenuItem, MenuMouse, MenuState};

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    pub struct menu_flags: i32 {
        const MENU_NOMOUSE = 0x1;
        const MENU_TAB = 0x2;
        const MENU_STAYOPEN = 0x4;
    }
}

/// An open menu: its state, what it is drawn with, and whom to tell
/// about a choice. Made by `menu_prepare`, freed by `menu_free_cb`.
pub struct menu_data {
    /// The command that waits for the menu to close, or null.
    pub item: *mut cmdq_item,
    pub state: MenuState,

    pub style: GridCell,
    pub border_style: GridCell,
    pub selected_style: GridCell,
    pub border_lines: box_lines,

    /// The target the chosen command runs with.
    pub fs: cmd_find_state,
    pub s: screen,

    /// Called with the choice instead of running its command, and with
    /// `u32::MAX` when the menu closes without one.
    pub cb: menu_choice_cb,
    pub data: *mut c_void,
}

/// Adds `items` to `menu`, as `menu_add_item` does.
///
/// # Safety
/// As `menu_add_item`.
pub unsafe fn menu_add_items(
    menu: &mut Menu,
    items: &[menu_item],
    qitem: *mut cmdq_item,
    c: *mut client,
    fs: *mut cmd_find_state,
) {
    for loop_ in items {
        unsafe {
            menu_add_item(menu, Some(loop_), qitem, c, fs);
        }
    }
}

/// Adds `item` to `menu`, or a separator for None or an item without a
/// name. The name and the command are formats, expanded with `qitem`,
/// `c` and `fs` (if not null). An item whose name expands to nothing is
/// left out. The name is cut to fit the client, with the item's key on
/// the right if there is room.
///
/// # Safety
/// `c` must be a valid client, `qitem` and `fs` valid or null.
pub unsafe fn menu_add_item(
    menu: &mut Menu,
    item: Option<&menu_item>,
    qitem: *mut cmdq_item,
    c: *mut client,
    fs: *mut cmd_find_state,
) {
    unsafe {
        let Some(item) = item.filter(|item| !item.name.is_empty()) else {
            menu.add_line();
            return;
        };
        let item = Some(item);

        let s0 = if !fs.is_null() {
            format_single_from_state(qitem, &item.as_ref().unwrap().name, c, fs)
        } else {
            format_single(
                qitem,
                &item.as_ref().unwrap().name,
                c,
                null_mut(),
                None,
                null_mut(),
            )
        };

        if *s0 == b'\0' {
            // Free the empty expanded name (upstream 9e804202).
            free_(s0);
            return;
        }
        let mut max_width = (*c).tty.state.sx - 4;

        let mut key = null();
        let keystring;
        let slen: usize = strlen(s0);
        if *s0 != b'-' && item.as_ref().unwrap().key != KEYC_UNKNOWN && item.as_ref().unwrap().key != KEYC_NONE {
            keystring = CString::new(key_string_lookup_key(item.as_ref().unwrap().key, 0)).unwrap_or_default();
            key = keystring.as_ptr().cast();
            let keylen: usize = strlen(key) + 3;

            if keylen <= max_width as usize / 4 {
                max_width -= keylen as u32;
            } else if keylen >= max_width as usize || slen >= max_width as usize - keylen {
                key = null_mut();
            }
        }

        let suffix = if slen > max_width as usize {
            max_width -= 1;
            c!(">")
        } else {
            c!("")
        };
        let trimmed = format_trim_right(s0, max_width);
        let name: String = if !key.is_null() {
            format!(
                "{}{}#[default] #[align=right]({})",
                _s(trimmed),
                _s(suffix),
                _s(key),
            )
        } else {
            format!("{}{}", _s(trimmed), _s(suffix))
        };
        free_(trimmed);
        free_(s0);

        let cmd: *const u8 = item.as_ref().unwrap().command.as_ptr();
        let command = if !cmd.is_null() {
            let s1 = if !fs.is_null() {
                format_single_from_state(qitem, cstr_to_str(cmd), c, fs)
            } else {
                format_single(qitem, cstr_to_str(cmd), c, null_mut(), None, null_mut())
            };
            let command = CStr::from_ptr(s1.cast()).to_string_lossy().into_owned();
            free_(s1);
            Some(command)
        } else {
            None
        };

        let mut width = format_width(&name);
        if name.starts_with('-') {
            width -= 1;
        }
        let new_item = MenuItem {
            name,
            key: item.as_ref().unwrap().key,
            command,
        };
        menu.add(new_item, width);
    }
}

/// A menu with `title` (a format) and no items.
pub fn menu_create(title: &str) -> Menu {
    Menu::new(title.to_string(), format_width(title))
}

/// The menu's screen, whose mode the terminal takes, with the cursor at
/// the chosen item (`menu_mode_cb`).
///
/// # Safety
/// `md` must be a valid menu.
pub unsafe fn menu_mode_cb(md: *mut menu_data, cx: *mut u32, cy: *mut u32) -> *mut screen {
    unsafe {
        (*cx, *cy) = (*md).state.cursor();
        &raw mut (*md).s
    }
}

/// The parts of `nx` cells from `px` on row `py` that the menu leaves
/// visible (`menu_check_cb`).
///
/// # Safety
/// `md` must be a valid menu.
pub unsafe fn menu_check_cb(md: *mut menu_data, px: u32, py: u32, nx: u32, r: &mut VisibleRanges) {
    unsafe {
        let st = &(*md).state;
        let (sx, sy) = st.size();
        r.set_around_overlay((st.px, st.py, sx, sy), px, py, nx);
    }
}

/// Draws the menu on client `c` (`menu_draw_cb`). Nothing lies over a
/// menu, so it is drawn whole.
///
/// # Safety
/// `c` must be a valid client and `md` a valid menu on it.
pub unsafe fn menu_draw_cb(c: *mut client, md: *mut menu_data) {
    unsafe {
        let s = &raw mut (*md).s;
        let mut ctx = MaybeUninit::<screen_write_ctx>::uninit();
        let ctx = ctx.as_mut_ptr();
        let (px, py) = ((*md).state.px, (*md).state.py);
        let (sx, sy) = (*md).state.size();
        let choice = (*md).state.choice.map_or(-1, |n| n as i32);

        screen_write_start(ctx, s);
        screen_write_clearscreen(ctx, 8);

        if (*md).border_lines != box_lines::BOX_LINES_NONE {
            screen_write_box(
                ctx,
                sx,
                sy,
                (*md).border_lines,
                &raw mut (*md).border_style,
                Some(&(*md).state.menu.title),
            );
        }

        screen_write_menu(
            ctx,
            &(*md).state.menu,
            choice,
            (*md).border_lines,
            &raw mut (*md).style,
            &raw mut (*md).border_style,
            &raw mut (*md).selected_style,
        );
        screen_write_stop(ctx);

        for i in 0..screen_size_y(&raw mut (*md).s) {
            tty_draw_line_cut(
                c,
                None,
                s,
                0,
                i,
                sx,
                px,
                py + i,
                &tty_style_plain(s),
            );
        }
    }
}

/// Frees the menu, after telling its owner that nothing was chosen if
/// it was not told yet (`menu_free_cb`).
///
/// # Safety
/// `md` must be a valid menu, which is gone afterwards.
pub unsafe fn menu_free_cb(md: *mut menu_data) {
    unsafe {
        if !(*md).item.is_null() {
            cmdq_continue((*md).item);
        }

        if let Some(cb) = (*md).cb {
            cb(u32::MAX, KEYC_NONE, (*md).data);
        }

        screen_free(&raw mut (*md).s);
        drop(Box::from_raw(md));
    }
}

/// Handles a key or a mouse event in the menu (`menu_key_cb`): 0 when
/// the menu stays, 1 when it is to close.
///
/// # Safety
/// `c` must be a valid client, `md` a valid menu on it and `event` a
/// valid event.
pub unsafe fn menu_key_cb(c: *mut client, md: *mut menu_data, event: *mut key_event) -> i32 {
    unsafe {
        let m = &(*event).m;
        let mouse = MenuMouse { x: m.x, y: m.y, b: m.b };
        let n = match (*md).state.key((*event).key, mouse) {
            MenuAction::Stay => return 0,
            MenuAction::Redraw => {
                (*c).flags |= client_flag::REDRAWOVERLAY;
                return 0;
            }
            MenuAction::Close => return 1,
            MenuAction::Choose(n) => n,
        };

        // Copied out: the callback and the commands may close the menu.
        let item = (&(*md).state.menu.items)[n].clone();
        if let Some(cb) = (*md).cb {
            cb(n as u32, item.key, (*md).data);
            (*md).cb = None;
            return 1;
        }

        let event = if !(*md).item.is_null() {
            cmdq_get_event((*md).item)
        } else {
            null_mut()
        };
        let state = cmdq_new_state(&raw mut (*md).fs, event, cmdq_state_flags::empty());

        let mut error = null_mut();
        let command = item.command.as_deref().unwrap_or_default();
        let status = cmd_parse_and_append(command, None, c, state, &raw mut error);
        if status == cmd_parse_status::CMD_PARSE_ERROR {
            cmdq_append(c, cmdq_get_error(error).as_ptr());
            free_(error);
        }
        cmdq_free_state(state);
        1
    }
}

pub unsafe fn menu_set_style(
    c: *mut client,
    gc: *mut GridCell,
    style: *const u8,
    option: *const u8,
) {
    unsafe {
        let o = (*winlink_window((*client_get_session(c)).curw_id())).options;

        memcpy__(gc, &raw const GRID_DEFAULT_CELL);
        style_apply(gc, o, option, null_mut());
        if !style.is_null() {
            let mut sytmp = MaybeUninit::<style>::uninit();
            let sytmp = sytmp.as_mut_ptr();

            style_set(sytmp, &raw const GRID_DEFAULT_CELL);
            if style_parse(sytmp, gc, style) == 0 {
                (*gc).fg = (*sytmp).gc.fg;
                (*gc).bg = (*sytmp).gc.bg;
            }
        }
        (*gc).attr = GridAttr::empty();
    }
}

/// Makes the data of an open menu: `menu` placed at `px`, `py` on
/// client `c` (moved in to fit), with border `lines`, the three styles
/// (options, changed by `style`, `selected_style` and `border_style` if
/// not null), the starting choice and whom to tell. Null when the
/// client is too small for the menu.
///
/// # Safety
/// `c` must be a valid client with a session, the styles valid or
/// null, `item` and `fs` valid or null.
#[expect(clippy::too_many_arguments, reason = "the arguments of the C function")]
pub unsafe fn menu_prepare(
    menu: Menu,
    flags: menu_flags,
    starting_choice: i32,
    item: *mut cmdq_item,
    px: u32,
    py: u32,
    c: *mut client,
    mut lines: box_lines,
    style: *const u8,
    selected_style: *const u8,
    border_style: *const u8,
    fs: *mut cmd_find_state,
    cb: menu_choice_cb,
    data: *mut c_void,
) -> *mut menu_data {
    unsafe {
        let o = (*winlink_window((*client_get_session(c)).curw_id())).options;

        let (tsx, tsy) = ((*c).tty.state.sx, (*c).tty.state.sy);
        let Some(mut state) = MenuState::place(menu, flags, px, py, tsx, tsy) else {
            return null_mut();
        };
        state.start_at(starting_choice);

        if lines == box_lines::BOX_LINES_DEFAULT {
            lines =
                box_lines::try_from(options_get_number_(o, "menu-border-lines") as i32).unwrap();
        }

        let (sx, sy) = state.size();
        let md = Box::into_raw(Box::new(menu_data {
            item,
            state,
            style: GRID_DEFAULT_CELL,
            border_style: GRID_DEFAULT_CELL,
            selected_style: GRID_DEFAULT_CELL,
            border_lines: lines,
            fs: cmd_find_state::default(),
            s: screen_placeholder(),
            cb,
            data,
        }));

        menu_set_style(c, &raw mut (*md).style, style, c!("menu-style"));
        menu_set_style(
            c,
            &raw mut (*md).selected_style,
            selected_style,
            c!("menu-selected-style"),
        );
        menu_set_style(
            c,
            &raw mut (*md).border_style,
            border_style,
            c!("menu-border-style"),
        );

        if !fs.is_null() {
            cmd_find_copy_state(&raw mut (*md).fs, fs);
        }
        screen_init(&raw mut (*md).s, sx, sy, 0);
        if !flags.intersects(menu_flags::MENU_NOMOUSE) {
            (*md).s.mode |= mode_flag::MODE_MOUSE_ALL | mode_flag::MODE_MOUSE_BUTTON;
        }
        (*md).s.mode &= !mode_flag::MODE_CURSOR;
        md
    }
}

/// Opens `menu` on client `c` as its overlay (`menu_display`), as
/// `menu_prepare` makes it. -1 when the client is too small.
///
/// # Safety
/// As `menu_prepare`.
#[expect(clippy::too_many_arguments, reason = "the arguments of the C function")]
pub unsafe fn menu_display(
    menu: Menu,
    flags: menu_flags,
    starting_choice: i32,
    item: *mut cmdq_item,
    px: u32,
    py: u32,
    c: *mut client,
    lines: box_lines,
    style: *const u8,
    selected_style: *const u8,
    border_style: *const u8,
    fs: *mut cmd_find_state,
    cb: menu_choice_cb,
    data: *mut c_void,
) -> i32 {
    unsafe {
        let md = menu_prepare(
            menu,
            flags,
            starting_choice,
            item,
            px,
            py,
            c,
            lines,
            style,
            selected_style,
            border_style,
            fs,
            cb,
            data,
        );
        let Some(md) = NonNull::new(md) else {
            return -1;
        };
        server_client_set_overlay(c, 0, ClientOverlay::Menu(md));
    }
    0
}
