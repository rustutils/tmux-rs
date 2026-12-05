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

/// An open menu, which belongs to a window (window.menu) as in 3.8: its
/// state, what it is drawn with, and whom to tell about a choice. Every
/// client that shows the window sees it. Made by `menu_display`, freed
/// by `menu_close` and `menu_destroy`.
pub struct menu_data {
    /// The window the menu is on.
    pub w: WindowId,
    pub state: MenuState,

    /// The styles given to `menu_display`, applied over the options at
    /// every draw.
    pub style: Option<CString>,
    pub border_style: Option<CString>,
    pub selected_style: Option<CString>,

    pub style_gc: GridCell,
    pub border_style_gc: GridCell,
    pub selected_style_gc: GridCell,
    pub border_lines: box_lines,

    /// The target the chosen command runs with, and the styles are
    /// expanded with.
    pub fs: cmd_find_state,
    /// The key and mouse event that opened the menu, given to the
    /// chosen command. `KEYC_NONE` for none.
    pub key: key_code,
    pub m: mouse_event,
    /// The menu as drawn, at the size of the menu.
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
            format_single_from_state(qitem, item.as_ref().unwrap().name.as_bytes(), c, fs)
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
                format_single_from_state(qitem, CStr::from_ptr(cmd.cast()).to_bytes(), c, fs)
            } else {
                format_single_bytes(qitem, cmd, c, null_mut(), None, null_mut())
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

/// The menu of window `w`, if it has one.
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn window_menu(w: *mut window) -> Option<*mut menu_data> {
    unsafe { (*w).menu.as_deref_mut().map(|md| md as *mut menu_data) }
}

/// The menu of the current window of client `c`, if it has one.
///
/// # Safety
/// `c` must be a valid client with a session.
pub unsafe fn client_menu(c: *mut client) -> Option<*mut menu_data> {
    unsafe {
        let s = client_get_session(c);
        let curw = (*s).curw()?;
        window_menu(winlink_window(curw))
    }
}

/// Applies one style: the option `option` of window options `o`
/// expanded with `ft`, and over it the colours of `style` if given.
///
/// # Safety
/// `gc` must be valid, `o` and `ft` valid options and format tree.
unsafe fn menu_apply_style(
    gc: &mut GridCell,
    o: *mut options,
    option: &str,
    ft: *mut format_tree,
    style: Option<&CStr>,
) {
    unsafe {
        style_apply(gc, o, option, ft);
        if let Some(style) = style {
            style_take_colours(gc, &GRID_DEFAULT_CELL, style.to_bytes());
        }
    }
}

/// Looks at the three styles again, from the window's options expanded
/// with the menu's target (`menu_reapply_styles`).
///
/// # Safety
/// `md` must be a valid menu on a window that exists.
unsafe fn menu_reapply_styles(md: *mut menu_data) {
    unsafe {
        let Some(w) = window_from_id((*md).w) else {
            return;
        };
        let o = (*w).options;
        let fs = &(*md).fs;
        let s = fs.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wp = fs.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        let ft = format_create_defaults(null_mut(), null_mut(), s, fs.wl, wp);

        menu_apply_style(&mut (*md).style_gc, o, "menu-style", ft, (*md).style.as_deref());
        menu_apply_style(&mut (*md).selected_style_gc,
            o,
            "menu-selected-style",
            ft,
            (*md).selected_style.as_deref(),
        );
        menu_apply_style(&mut (*md).border_style_gc,
            o,
            "menu-border-style",
            ft,
            (*md).border_style.as_deref(),
        );

        format_free(ft);
    }
}

/// Draws the menu into its screen, with the styles as they are now
/// (`menu_update`). The redraw does this before it draws the window.
///
/// # Safety
/// `md` must be a valid menu.
pub unsafe fn menu_update(md: *mut menu_data) {
    unsafe {
        menu_reapply_styles(md);

        let s = &raw mut (*md).s;
        let mut write_ctx = screen_write_ctx::new();
        let ctx = &raw mut write_ctx;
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
                &raw mut (*md).border_style_gc,
                Some(&(*md).state.menu.title),
            );
        }

        screen_write_menu(
            ctx,
            &(*md).state.menu,
            choice,
            (*md).border_lines,
            &raw mut (*md).style_gc,
            &raw mut (*md).border_style_gc,
            &raw mut (*md).selected_style_gc,
        );
        screen_write_stop(ctx);
    }
}

/// Frees a menu, after telling its owner that nothing was chosen if it
/// was not told yet (`menu_free_data`).
///
/// # Safety
/// `md` must have been taken out of its window.
unsafe fn menu_free_data(md: Box<menu_data>) {
    unsafe {
        let md = Box::into_raw(md);
        if let Some(cb) = (*md).cb {
            cb(u32::MAX, KEYC_NONE, (*md).data);
        }
        screen_free(&raw mut (*md).s);
        drop(Box::from_raw(md));
    }
}

/// Closes the menu of window `w`, if it has one, and redraws the
/// window (`menu_close`).
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn menu_close(w: *mut window) {
    unsafe {
        if let Some(md) = (*w).menu.take() {
            menu_free_data(md);
            redraw_invalidate_scene(&*w);
            window_update_focus(w);
            server_redraw_window(w);
        }
    }
}

/// Frees the menu of window `w`, which is going away (`menu_destroy`).
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn menu_destroy(w: *mut window) {
    unsafe {
        if let Some(md) = (*w).menu.take() {
            menu_free_data(md);
        }
    }
}

/// Moves the menu of window `w` in after the window changed its size
/// (`menu_resize`).
pub fn menu_resize(w: &mut window) {
    let (sx, sy) = (w.sx, w.sy);
    if let Some(md) = w.menu.as_deref_mut() {
        md.state.resize(sx, sy);
    }
}

/// Handles a key or a mouse event (in window coordinates) in the menu
/// of client `c`'s window (`menu_key`): 0 when the menu stays, 1 when it
/// is to close.
///
/// # Safety
/// `c` must be a valid client, `md` a valid menu and `event` a valid
/// event.
pub unsafe fn menu_key(c: *mut client, md: *mut menu_data, event: *const key_event) -> i32 {
    unsafe {
        let m = &(*event).m;
        let mouse = MenuMouse { x: m.report.x, y: m.report.y, b: m.report.b };
        let n = match (*md).state.key((*event).key, mouse) {
            MenuAction::Stay => return 0,
            MenuAction::Redraw => {
                if let Some(w) = window_from_id((*md).w) {
                    server_redraw_window_menu(w);
                }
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

        // The command runs with the event that opened the menu.
        let saved = key_event {
            client: None,
            key: (*md).key,
            m: (*md).m,
        };
        let event: *const key_event = if (*md).key != KEYC_NONE { &saved } else { null() };
        let state = cmdq_new_state(&raw mut (*md).fs, event, cmdq_state_flags::empty());

        let mut error = null_mut();
        let command = item.command.as_deref().unwrap_or_default();
        let status = cmd_parse_and_append(command, None, c, Some(&state), &raw mut error);
        if status == cmd_parse_status::CMD_PARSE_ERROR {
            cmdq_append(c, cmdq_get_error(error));
            free_(error);
        }
        drop(state);
        1
    }
}

/// Opens `menu` on a window (`menu_display`): the target's window if `fs`
/// is given, else client `c`'s current one. It is placed at `px`, `py`
/// in the window (moved in to fit), with border `lines`, the three
/// styles (options, changed by `style`, `selected_style` and
/// `border_style` if not null), the starting choice and whom to tell.
/// A menu the window had before is closed. The menu runs its command
/// with the event of `item`, and nothing waits for it.
///
/// Returns false when there is no window to open it on (the target's
/// window has gone). The menu is dropped then and `cb` never runs, so
/// the caller frees `data`.
///
/// # Safety
/// `c` must be a valid client with a session unless `fs` is given, the
/// styles valid or null, `item` and `fs` valid or null.
#[expect(clippy::too_many_arguments, reason = "the arguments of the C function")]
#[must_use]
pub unsafe fn menu_display(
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
) -> bool {
    unsafe {
        let w = if fs.is_null() {
            winlink_window((*client_get_session(c)).curw_id())
        } else {
            (*fs).w.and_then(|id| window_from_id(id)).unwrap_or(null_mut())
        };
        if w.is_null() {
            return false;
        }
        let o = (*w).options;

        let mut state = MenuState::new(menu, flags, px, py, (*w).sx, (*w).sy);
        state.start_at(starting_choice);
        (*w).menu_last_px = state.px;
        (*w).menu_last_py = state.py;

        if lines == box_lines::BOX_LINES_DEFAULT {
            lines = box_lines::try_from(options_get_number_(o, "menu-border-lines") as i32).unwrap();
        }

        let (key, m) = if item.is_null() {
            (KEYC_NONE, mouse_event::default())
        } else {
            let event = cmdq_get_event(item);
            ((*event).key, (*event).m)
        };
        let copy = |s: *const u8| (!s.is_null()).then(|| CStr::from_ptr(s.cast()).to_owned());

        let (sx, sy) = state.size();
        let md = Box::new(menu_data {
            w: WindowId((*w).id),
            state,
            style: copy(style),
            border_style: copy(border_style),
            selected_style: copy(selected_style),
            style_gc: GRID_DEFAULT_CELL,
            border_style_gc: GRID_DEFAULT_CELL,
            selected_style_gc: GRID_DEFAULT_CELL,
            border_lines: lines,
            fs: cmd_find_state::default(),
            key,
            m,
            s: screen_placeholder(),
            cb,
            data,
        });
        let md = Box::into_raw(md);

        if !fs.is_null() {
            cmd_find_copy_state(&raw mut (*md).fs, fs);
        } else if cmd_find_from_window(&raw mut (*md).fs, w, cmd_find_flags::empty()) != 0 {
            cmd_find_clear_state(&raw mut (*md).fs, cmd_find_flags::empty());
        }
        screen_init(&raw mut (*md).s, sx, sy, 0);
        if !flags.intersects(menu_flags::MENU_NOMOUSE) {
            (*md).s.mode |= mode_flag::MODE_MOUSE_ALL | mode_flag::MODE_MOUSE_BUTTON;
        }
        (*md).s.mode &= !mode_flag::MODE_CURSOR;

        menu_close(w);
        (*w).menu = Some(Box::from_raw(md));

        redraw_invalidate_scene(&*w);
        window_update_focus(w);
        server_redraw_window(w);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A menu for a window that is gone does not open, and says so, so
    /// the caller can free what it gave the menu (ENG-224).
    #[test]
    fn a_menu_without_a_window_does_not_open() {
        let mut fs = cmd_find_state {
            w: Some(WindowId(u32::MAX)),
            ..Default::default()
        };
        // SAFETY: the target names a window that does not exist, so
        // menu_display returns before it reads the client or the item.
        let opened = unsafe {
            menu_display(
                menu_create(""),
                menu_flags::empty(),
                0,
                null_mut(),
                0,
                0,
                null_mut(),
                box_lines::BOX_LINES_DEFAULT,
                null(),
                null(),
                null(),
                &raw mut fs,
                None,
                null_mut(),
            )
        };
        assert!(!opened);
    }
}
