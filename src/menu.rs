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

use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::ptr::null_mut;
use std::rc::Rc;

use tmux_grid::{GRID_DEFAULT_CELL, GridCell};

use crate::cmd::find::{CmdFindFlags, CmdFindState, cmd_find_copy_state};
use crate::cmd::parse::cmd_parse_and_append;
use crate::cmd::queue::{
    CmdqItem, CmdqStateFlags, cmdq_append, cmdq_get_error, cmdq_get_event, cmdq_new_state,
};
use crate::format::draw::format_width;
use crate::format::{FormatTree, format_create_defaults, format_single, format_single_from_state};
use crate::keys::codes::{KEYC_NONE, KeyCode, KeyEvent};
use crate::keys::mouse::MouseEvent;
use crate::modes::mode_tree::{ModeMenuItem, TreeMenu, mode_tree_menu_done};
use crate::options::{Options, options_get_number};
use crate::screen::redraw::redraw_invalidate_scene;
use crate::screen::write::{BoxLines, ScreenPen, WriteTarget};
use crate::screen::{ModeFlag, Screen};
use crate::server::client::{Client, ClientId, client_session};
use crate::server::fns::server_redraw_window;
use crate::server::state::{pane_exists, session_exists, window_exists, with_client, with_window, with_window_mut};
use crate::session::{session_curw_id};
use crate::style::{style_apply, style_take_colours};
use crate::window::{Window, WindowId, window_options, window_update_focus, winlink_get};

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
    Tree(TreeMenu),
}


/// Adds `items` to `menu`, as `menu_add_item` does.
///
/// # Safety
/// As `menu_add_item`.
pub unsafe fn menu_add_items(
    menu: &mut Menu,
    items: &[ModeMenuItem],
    qitem: *mut CmdqItem,
    c: &Client,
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
    c: &Client,
    fs: *mut CmdFindState,
) {
    unsafe {
        let Some(item) = item.filter(|item| !item.name.is_empty()) else {
            menu.add_line();
            return;
        };

        let name = if !fs.is_null() {
            format_single_from_state(qitem, item.name.as_bytes(), Some(c), fs)
        } else {
            format_single(qitem, item.name.as_bytes(), Some(c), None, None, None)
        };
        if name.is_empty() {
            return;
        }

        menu.add_expanded(&name, item.key, None, c.tty_size().sx);
    }
}

/// A menu with `title` (a format) and no items.
pub fn menu_create(title: &str) -> Menu {
    Menu::new(title.to_string(), format_width(title))
}

/// A handle on the menu of window `w`, if it has one. The menu is in a
/// cell of its own, so the window is borrowed only to find it: the menu
/// may be closed or replaced while the handle is held.
///
/// # Panics
/// If the window is borrowed to change.
pub fn window_menu(w: WindowId) -> Option<Rc<RefCell<MenuData>>> {
    with_window(w, |w| w.menu.clone()).flatten()
}

/// The menu of the current window of client `c`, if it has one.
pub fn client_menu(c: &Client) -> Option<Rc<RefCell<MenuData>>> {
    let curw = session_curw_id(client_session(c))?;
    window_menu(winlink_get(curw)?.window)
}

/// Applies one style: the option `option` of window options `o`
/// expanded with `ft`, and over it the colours of `style` if given.
///
/// # Safety
/// `gc` must be valid, `o` valid options.
unsafe fn menu_apply_style(
    gc: &mut GridCell,
    o: *mut Options,
    option: &str,
    ft: &FormatTree,
    style: Option<&CStr>,
) {
    unsafe {
        style_apply(gc, o, option, Some(ft));
        if let Some(style) = style {
            style_take_colours(gc, &GRID_DEFAULT_CELL, style.to_bytes());
        }
    }
}

/// What a key did to a menu ([`MenuData::key`]).
pub enum MenuKey {
    /// The menu stays open.
    Stay,
    /// The menu stays open and is to be drawn again.
    Redraw,
    /// The menu is to close with nothing chosen.
    Close,
    /// Item `n` was chosen: the menu is to close and the choice be
    /// given to [`menu_choose`].
    Choose(usize),
}

impl MenuData {
    /// Looks at the three styles again, from the window's options
    /// expanded with the menu's target (`menu_reapply_styles`).
    fn reapply_styles(&mut self) {
        // SAFETY: the registry's window, session and pane are valid.
        unsafe {
            if !window_exists(self.w) {
                return;
            }
            let o = window_options(self.w);
            let fs = &self.fs;
            let s = fs.s.filter(|&id| session_exists(id));
            let wp = fs.wp.filter(|&id| pane_exists(id));
            let ft = format_create_defaults(null_mut(), None, s, fs.wl, wp);

            menu_apply_style(&mut self.style_gc, o, "menu-style", &ft, self.style.as_deref());
            menu_apply_style(
                &mut self.selected_style_gc,
                o,
                "menu-selected-style",
                &ft,
                self.selected_style.as_deref(),
            );
            menu_apply_style(
                &mut self.border_style_gc,
                o,
                "menu-border-style",
                &ft,
                self.border_style.as_deref(),
            );
        }
    }

    /// Draws the menu into its screen, with the styles as they are now
    /// (`menu_update`). The redraw does this before it draws the window.
    pub fn update(&mut self) {
        self.reapply_styles();

        let (sx, sy) = self.state.size();
        let choice = self.state.choice.map_or(-1, |n| n as i32);

        let mut pen = ScreenPen::new(WriteTarget::None);
        let mut w = pen.writer(&mut self.s);
        w.clear_screen(8);

        if self.border_lines != BoxLines::None {
            w.format_box(
                sx,
                sy,
                self.border_lines,
                Some(&self.border_style_gc),
                Some(&self.state.menu.title),
            );
        }

        w.format_menu(
            &self.state.menu,
            choice,
            self.border_lines,
            &self.style_gc,
            Some(&self.border_style_gc),
            &self.selected_style_gc,
        );
        w.finish();
    }

    /// Handles a key or a mouse event (in window coordinates) in the
    /// menu (`menu_key`).
    pub fn key(&mut self, event: &KeyEvent) -> MenuKey {
        let m = &event.m;
        let mouse = MenuMouse { x: m.report.x, y: m.report.y, b: m.report.b };
        match self.state.key(event.key, mouse) {
            MenuAction::Stay => MenuKey::Stay,
            MenuAction::Redraw => MenuKey::Redraw,
            MenuAction::Close => MenuKey::Close,
            MenuAction::Choose(n) => MenuKey::Choose(n),
        }
    }
}

/// Frees a menu, after telling its owner that nothing was chosen if it
/// was not told yet (`menu_free_data`).
///
/// The menu is not borrowed while its owner is told.
///
/// # Safety
/// `md` must have been taken out of its window.
unsafe fn menu_free_data(md: &RefCell<MenuData>) {
    unsafe {
        let owner = md.borrow_mut().owner.take();
        if let Some(MenuOwner::Tree(menu)) = owner {
            mode_tree_menu_done(menu, MenuOutcome::Closed);
        }
    }
}

/// Closes the menu of window `w`, if it has one, and redraws the
/// window (`menu_close`).
///
/// # Safety
/// The panes of window `w` must be valid.
pub unsafe fn menu_close(w: WindowId) {
    unsafe {
        if let Some(md) = with_window_mut(w, |w| w.menu.take()).flatten() {
            menu_free_data(&md);
            menu_closed(w);
        }
    }
}

/// Redraws window `w` after its menu was taken out.
///
/// # Safety
/// The panes of window `w` must be valid.
pub unsafe fn menu_closed(w: WindowId) {
    unsafe {
        with_window(w, redraw_invalidate_scene);
        window_update_focus(w);
        server_redraw_window(w);
    }
}

/// Frees the menu of window `w`, which is going away (`menu_destroy`).
///
/// # Safety
/// The panes of window `w` must be valid.
pub unsafe fn menu_destroy(w: WindowId) {
    unsafe {
        if let Some(md) = with_window_mut(w, |w| w.menu.take()).flatten() {
            menu_free_data(&md);
        }
    }
}

/// Moves the menu of window `w` in after the window changed its size
/// (`menu_resize`).
pub fn menu_resize(w: &Window) {
    let (sx, sy) = (w.state.sx, w.state.sy);
    if let Some(md) = &w.menu {
        md.borrow_mut().state.resize(sx, sy);
    }
}

/// Gives item `n` of menu `md`, taken out of its window, to its owner,
/// or runs the item's command for client `cid` with the event that
/// opened the menu. Then frees the menu.
///
/// # Safety
/// The menu's target must be valid.
pub unsafe fn menu_choose(cid: ClientId, md: &RefCell<MenuData>, n: usize) {
    unsafe {
        // What is needed is taken out, so the menu is not borrowed while
        // its owner is told or the command is queued.
        let (item, owner, key, m, mut fs) = {
            let mut md = md.borrow_mut();
            (md.state.menu.items[n].clone(), md.owner.take(), md.key, md.m, md.fs)
        };
        if let Some(MenuOwner::Tree(menu)) = owner {
            mode_tree_menu_done(menu, MenuOutcome::Chosen { index: n, key: item.key });
            return;
        }

        // The command runs with the event that opened the menu.
        let saved = KeyEvent { client: None, key, m };
        let event = (key != KEYC_NONE).then_some(&saved);
        let state = cmdq_new_state(&raw mut fs, event, CmdqStateFlags::empty());

        let command = item.command.as_deref().unwrap_or_default();
        if let Err(error) = cmd_parse_and_append(command, None, Some(cid), Some(&state)) {
            cmdq_append(Some(cid), cmdq_get_error(error.as_bytes()));
        }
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
/// `c` must have a session when `fs` is not given,
/// `item` and `fs` valid or null.
#[expect(clippy::too_many_arguments, reason = "the arguments of the C function")]
pub unsafe fn menu_display(
    menu: Menu,
    flags: MenuFlags,
    starting_choice: i32,
    item: *mut CmdqItem,
    px: u32,
    py: u32,
    c: Option<ClientId>,
    mut lines: BoxLines,
    style: Option<&CStr>,
    selected_style: Option<&CStr>,
    border_style: Option<&CStr>,
    fs: *mut CmdFindState,
    owner: Option<MenuOwner>,
) -> Result<(), Option<MenuOwner>> {
    unsafe {
        let w = if fs.is_null() {
            // The client is borrowed only here: opening the menu redraws
            // the clients that show the window.
            c.and_then(|id| with_client(id, |c| session_curw_id(client_session(c)))).flatten().and_then(winlink_get).map(|wl| wl.window)
        } else {
            (*fs).w
        };
        let Some((w, sx, sy)) = w.and_then(|w| with_window(w, |win| (w, win.state.sx, win.state.sy))) else {
            return Err(owner);
        };
        let o = window_options(w);

        let mut state = MenuState::new(menu, flags, px, py, sx, sy);
        state.start_at(starting_choice);
        with_window_mut(w, |w| {
            w.menu_last_px = state.px;
            w.menu_last_py = state.py;
        });

        if lines == BoxLines::Default {
            lines = BoxLines::try_from(options_get_number(o, "menu-border-lines") as i32).unwrap();
        }

        let (key, m) = if item.is_null() {
            (KEYC_NONE, MouseEvent::default())
        } else {
            let event = cmdq_get_event(item);
            (event.key, event.m)
        };

        let (sx, sy) = state.size();
        let mut md = MenuData {
            w,
            state,
            style: style.map(CStr::to_owned),
            border_style: border_style.map(CStr::to_owned),
            selected_style: selected_style.map(CStr::to_owned),
            style_gc: GRID_DEFAULT_CELL,
            border_style_gc: GRID_DEFAULT_CELL,
            selected_style_gc: GRID_DEFAULT_CELL,
            border_lines: lines,
            fs: CmdFindState::default(),
            key,
            m,
            s: Screen::new(sx, sy, 0),
            owner,
        };
        if !fs.is_null() {
            cmd_find_copy_state(&mut md.fs, &*fs);
        } else {
            md.fs = CmdFindState::from_window(w, CmdFindFlags::empty())
                .unwrap_or_else(|| CmdFindState::cleared(CmdFindFlags::empty()));
        }
        if !flags.intersects(MenuFlags::MENU_NOMOUSE) {
            md.s.mode |= ModeFlag::MODE_MOUSE_ALL | ModeFlag::MODE_MOUSE_BUTTON;
        }
        md.s.mode &= !ModeFlag::MODE_CURSOR;

        menu_close(w);
        with_window_mut(w, |w| w.menu = Some(Rc::new(RefCell::new(md))));

        with_window(w, redraw_invalidate_scene);
        window_update_focus(w);
        server_redraw_window(w);
        Ok(())
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::modes::mode_tree::TreeMenu;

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
                None,
                BoxLines::Default,
                None,
                None,
                None,
                &raw mut fs,
                Some(MenuOwner::Tree(TreeMenu::detached())),
            )
        };
        assert!(matches!(opened, Err(Some(MenuOwner::Tree(_)))));
    }
}
