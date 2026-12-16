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

use std::ffi::{CStr, CString};
use std::ptr::{null, null_mut};

use tmux_grid::{GRID_DEFAULT_CELL, GridCell};

use crate::cmd::cmd_find::{cmd_find_clear_state, cmd_find_copy_state, cmd_find_from_window};
use crate::cmd::cmd_queue::{
    CmdqItem, cmdq_append, cmdq_get_error, cmdq_get_event, cmdq_new_state,
};
use crate::cmd_parse::cmd_parse_and_append;
use crate::format::{
    FormatTree, format_create_defaults, format_free, format_single, format_single_from_state,
};
use crate::format_draw::format_width;
use crate::options::{Options, options_get_number_};
use crate::screen_redraw::redraw_invalidate_scene;
use crate::screen_write::{
    screen_write_box, screen_write_clearscreen, screen_write_menu, screen_write_start,
    screen_write_stop,
};
use crate::server_client::client_get_session;
use crate::server_fn::{server_redraw_window, server_redraw_window_menu};
use crate::session::session_from_id;
use crate::style::{style_apply, style_take_colours};
use crate::window::{pane_from_id, window_from_id, window_update_focus, winlink_window};
use crate::{
    BoxLines, Client, CmdFindFlags, CmdFindState, CmdqStateFlags, KEYC_NONE, KeyCode, KeyEvent,
    ModeFlag, ModeMenuItem, MouseEvent, Screen, ScreenWriteCtx, Window, WindowId,
};

pub mod state;
#[cfg(test)]
pub use state::MenuItem;
pub use state::{Menu, MenuAction, MenuMouse, MenuOutcome, MenuState};

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    pub struct MenuFlags: i32 {
        const MENU_NOMOUSE = 0x1;
        const MENU_TAB = 0x2;
        const MENU_STAYOPEN = 0x4;
    }
}

/// An open menu, which belongs to a window (window.menu) as in 3.8: its
/// state, what it is drawn with, and whom to tell about a choice. Every
/// client that shows the window sees it. Made by `menu_display`, freed
/// by `menu_close` and `menu_destroy`.
pub struct MenuData {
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
    pub border_lines: BoxLines,

    /// The target the chosen command runs with, and the styles are
    /// expanded with.
    pub fs: CmdFindState,
    /// The key and mouse event that opened the menu, given to the
    /// chosen command. `KEYC_NONE` for none.
    pub key: KeyCode,
    pub m: MouseEvent,
    /// The menu as drawn, at the size of the menu.
    pub s: Screen,

    /// Who is told what came of the menu instead of running the chosen
    /// item's command. Taken when told, so it is told once.
    pub owner: Option<MenuOwner>,
}

/// The owner of a menu, told its [`MenuOutcome`] when it closes. A menu
/// without one (display-menu's) runs the chosen item's command.
pub enum MenuOwner {
    /// A tree mode's menu (`mode_tree_display_menu`).
    Tree(crate::mode_tree::TreeMenu),
}


/// Adds `items` to `menu`, as `menu_add_item` does.
///
/// # Safety
/// As `menu_add_item`.
pub unsafe fn menu_add_items(
    menu: &mut Menu,
    items: &[ModeMenuItem],
    qitem: *mut CmdqItem,
    c: *mut Client,
    fs: *mut CmdFindState,
) {
    for loop_ in items {
        unsafe {
            menu_add_item(menu, Some(loop_), qitem, c, fs);
        }
    }
}

/// Adds `item` to `menu`, or a separator for None or an item without a
/// name. The name is a format, expanded with `qitem`,
/// `c` and `fs` (if not null). An item whose name expands to nothing is
/// left out. The name is cut to fit the client, with the item's key on
/// the right if there is room.
///
/// # Safety
/// `c` must be a valid client, `qitem` and `fs` valid or null.
pub unsafe fn menu_add_item(
    menu: &mut Menu,
    item: Option<&ModeMenuItem>,
    qitem: *mut CmdqItem,
    c: *mut Client,
    fs: *mut CmdFindState,
) {
    unsafe {
        let Some(item) = item.filter(|item| !item.name.is_empty()) else {
            menu.add_line();
            return;
        };

        let s0 = if !fs.is_null() {
            format_single_from_state(qitem, item.name.as_bytes(), c, fs)
        } else {
            format_single(qitem, item.name, c, null_mut(), None, null_mut())
        };
        let name = s0.into_bytes();
        if name.is_empty() {
            return;
        }

        menu.add_expanded(&name, item.key, None, (*c).tty_size().sx);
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
pub unsafe fn window_menu(w: *mut Window) -> Option<*mut MenuData> {
    unsafe { (*w).menu.as_deref_mut().map(|md| md as *mut MenuData) }
}

/// The menu of the current window of client `c`, if it has one.
///
/// # Safety
/// `c` must be a valid client with a session.
pub unsafe fn client_menu(c: *mut Client) -> Option<*mut MenuData> {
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
    o: *mut Options,
    option: &str,
    ft: *mut FormatTree,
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
unsafe fn menu_reapply_styles(md: *mut MenuData) {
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
pub unsafe fn menu_update(md: *mut MenuData) {
    unsafe {
        menu_reapply_styles(md);

        let s = &raw mut (*md).s;
        let mut write_ctx = ScreenWriteCtx::new();
        let ctx = &raw mut write_ctx;
        let (sx, sy) = (*md).state.size();
        let choice = (*md).state.choice.map_or(-1, |n| n as i32);

        screen_write_start(ctx, s);
        screen_write_clearscreen(ctx, 8);

        if (*md).border_lines != BoxLines::None {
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
unsafe fn menu_free_data(md: Box<MenuData>) {
    unsafe {
        let md = Box::into_raw(md);
        if let Some(MenuOwner::Tree(menu)) = (*md).owner.take() {
            crate::mode_tree::mode_tree_menu_done(menu, MenuOutcome::Closed);
        }
        // The screen is dropped with the menu.
        drop(Box::from_raw(md));
    }
}

/// Closes the menu of window `w`, if it has one, and redraws the
/// window (`menu_close`).
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn menu_close(w: *mut Window) {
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
pub unsafe fn menu_destroy(w: *mut Window) {
    unsafe {
        if let Some(md) = (*w).menu.take() {
            menu_free_data(md);
        }
    }
}

/// Moves the menu of window `w` in after the window changed its size
/// (`menu_resize`).
pub fn menu_resize(w: &mut Window) {
    let (sx, sy) = (w.state.sx, w.state.sy);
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
pub unsafe fn menu_key(c: *mut Client, md: *mut MenuData, event: *const KeyEvent) -> i32 {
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

        // Copied out: the owner and the commands may close the menu.
        let item = (&(*md).state.menu.items)[n].clone();
        if let Some(MenuOwner::Tree(menu)) = (*md).owner.take() {
            crate::mode_tree::mode_tree_menu_done(menu, MenuOutcome::Chosen { index: n, key: item.key });
            return 1;
        }

        // The command runs with the event that opened the menu.
        let saved = KeyEvent {
            client: None,
            key: (*md).key,
            m: (*md).m,
        };
        let event: *const KeyEvent = if (*md).key != KEYC_NONE { &saved } else { null() };
        let state = cmdq_new_state(&raw mut (*md).fs, event, CmdqStateFlags::empty());

        let command = item.command.as_deref().unwrap_or_default();
        if let Err(error) = cmd_parse_and_append(command, None, c, Some(&state)) {
            cmdq_append(c, cmdq_get_error(error.as_bytes()));
        }
        drop(state);
        1
    }
}

/// Opens `menu` on a window (`menu_display`): the target's window if `fs`
/// is given, else client `c`'s current one. It is placed at `px`, `py`
/// in the window (moved in to fit), with border `lines`, the three
/// styles (options, changed by `style`, `selected_style` and
/// `border_style` if not null), the starting choice and the owner to
/// tell what came of it. A menu the window had before is closed. A menu
/// without an owner runs the chosen command with the event of `item`,
/// and nothing waits for it.
///
/// Fails when there is no window to open it on (the target's window has
/// gone). The menu is dropped then and the owner is given back untold
/// (ENG-224, upstream bec6ce54).
///
/// # Safety
/// `c` must be a valid client with a session unless `fs` is given, the
/// styles valid or null, `item` and `fs` valid or null.
#[expect(clippy::too_many_arguments, reason = "the arguments of the C function")]
pub unsafe fn menu_display(
    menu: Menu,
    flags: MenuFlags,
    starting_choice: i32,
    item: *mut CmdqItem,
    px: u32,
    py: u32,
    c: *mut Client,
    mut lines: BoxLines,
    style: *const u8,
    selected_style: *const u8,
    border_style: *const u8,
    fs: *mut CmdFindState,
    owner: Option<MenuOwner>,
) -> Result<(), Option<MenuOwner>> {
    unsafe {
        let w = if fs.is_null() {
            winlink_window((*client_get_session(c)).curw_id())
        } else {
            (*fs).w.and_then(|id| window_from_id(id)).unwrap_or(null_mut())
        };
        if w.is_null() {
            return Err(owner);
        }
        let o = (*w).options;

        let mut state = MenuState::new(menu, flags, px, py, (*w).state.sx, (*w).state.sy);
        state.start_at(starting_choice);
        (*w).menu_last_px = state.px;
        (*w).menu_last_py = state.py;

        if lines == BoxLines::Default {
            lines = BoxLines::try_from(options_get_number_(o, "menu-border-lines") as i32).unwrap();
        }

        let (key, m) = if item.is_null() {
            (KEYC_NONE, MouseEvent::default())
        } else {
            let event = cmdq_get_event(item);
            ((*event).key, (*event).m)
        };
        let copy = |s: *const u8| (!s.is_null()).then(|| CStr::from_ptr(s.cast()).to_owned());

        let (sx, sy) = state.size();
        let md = Box::new(MenuData {
            w: WindowId((*w).id),
            state,
            style: copy(style),
            border_style: copy(border_style),
            selected_style: copy(selected_style),
            style_gc: GRID_DEFAULT_CELL,
            border_style_gc: GRID_DEFAULT_CELL,
            selected_style_gc: GRID_DEFAULT_CELL,
            border_lines: lines,
            fs: CmdFindState::default(),
            key,
            m,
            s: Screen::new(sx, sy, 0),
            owner,
        });
        let md = Box::into_raw(md);

        if !fs.is_null() {
            cmd_find_copy_state(&raw mut (*md).fs, fs);
        } else if cmd_find_from_window(&raw mut (*md).fs, w, CmdFindFlags::empty()) != 0 {
            cmd_find_clear_state(&raw mut (*md).fs, CmdFindFlags::empty());
        }
        if !flags.intersects(MenuFlags::MENU_NOMOUSE) {
            (*md).s.mode |= ModeFlag::MODE_MOUSE_ALL | ModeFlag::MODE_MOUSE_BUTTON;
        }
        (*md).s.mode &= !ModeFlag::MODE_CURSOR;

        menu_close(w);
        (*w).menu = Some(Box::from_raw(md));

        redraw_invalidate_scene(&*w);
        window_update_focus(w);
        server_redraw_window(w);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A menu for a window that is gone does not open, and gives its
    /// owner back untold, so the owner can let go of what it holds
    /// (ENG-224).
    #[test]
    fn a_menu_without_a_window_does_not_open() {
        let mut fs = CmdFindState {
            w: Some(WindowId(u32::MAX)),
            ..Default::default()
        };
        // SAFETY: the target names a window that does not exist, so
        // menu_display returns before it reads the client or the item.
        let opened = unsafe {
            menu_display(
                menu_create(""),
                MenuFlags::empty(),
                0,
                null_mut(),
                0,
                0,
                null_mut(),
                BoxLines::Default,
                null(),
                null(),
                null(),
                &raw mut fs,
                Some(MenuOwner::Tree(crate::mode_tree::TreeMenu::detached())),
            )
        };
        assert!(matches!(opened, Err(Some(MenuOwner::Tree(_)))));
    }
}
