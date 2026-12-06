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

//! A menu and what keys and the mouse do to it, without a client or a
//! screen (menu.c's `menu_key` and the place of a menu).
//!
//! [`Menu`] is the list: a title, items and the width they need.
//! [`MenuState`] is an open menu: the list, where it is, its flags and
//! the item that is chosen. [`MenuState::key`] returns a [`MenuAction`]
//! and the owner does the rest: draw again, close, or run the item.
#![forbid(unsafe_code)]

use crate::menu_::menu_flags;
use crate::key_string::key_string_lookup_key;
use crate::{
    KEYC_CTRL, KEYC_IS_MOUSE, KEYC_MASK_FLAGS, KEYC_NONE, KEYC_UNKNOWN, MOUSE_BUTTON_1, MOUSE_BUTTONS, MOUSE_DRAG,
    MOUSE_RELEASE, MOUSE_WHEEL, key_code, keyc,
};

/// One line of a menu.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuItem {
    /// The name as drawn, a format. Empty for a separator line, and a
    /// name that starts with `-` is a disabled item.
    pub name: String,
    /// The key that chooses the item.
    pub key: key_code,
    /// The command run when the item is chosen, if the menu has no
    /// callback.
    pub command: Option<String>,
}

impl MenuItem {
    /// Whether the item can be chosen: it is no separator and not
    /// disabled.
    pub fn enabled(&self) -> bool {
        !self.name.is_empty() && !self.name.starts_with('-')
    }
}

/// A menu's title and items (menu.c's `struct menu`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Menu {
    /// The title, drawn in the top border.
    pub title: String,
    /// The lines, separators included.
    pub items: Vec<MenuItem>,
    /// The width the title and the widest item need.
    pub width: u32,
}

impl Menu {
    /// A menu with `title` that is `width` cells wide, and no items.
    pub fn new(title: String, width: u32) -> Self {
        Self {
            title,
            items: Vec::new(),
            width,
        }
    }

    /// Adds a separator line, unless the menu has no item yet or ends
    /// with a separator (3.8).
    pub fn add_line(&mut self) {
        if self.items.last().is_some_and(|item| !item.name.is_empty()) {
            self.items.push(MenuItem::default());
        }
    }

    /// Adds `item`, which needs `width` cells.
    pub fn add(&mut self, item: MenuItem, width: u32) {
        self.items.push(item);
        self.width = self.width.max(width);
    }

    /// Adds an item whose name and command were expanded already
    /// (`menu_add_item` after its expansion), for a client whose
    /// terminal is `client_sx` columns wide. A name that expanded to
    /// nothing adds nothing. The name is cut to fit, with a `>` when it
    /// was cut, and the key's name goes on the right if there is room
    /// for it. A disabled item (a name starting with `-`) shows no key.
    pub fn add_expanded(&mut self, name: &[u8], key: key_code, command: Option<&[u8]>, client_sx: u32) {
        if name.is_empty() {
            return;
        }
        // C's unsigned arithmetic: a terminal narrower than four
        // columns leaves room for anything.
        let mut max_width = client_sx.wrapping_sub(4);
        let slen = name.len() as u32;

        let mut keystring = None;
        if name[0] != b'-' && key != KEYC_UNKNOWN && key != KEYC_NONE {
            let k = key_string_lookup_key(key, 0);
            let keylen = k.len() as u32 + 3;
            if keylen <= max_width / 4 {
                max_width -= keylen;
                keystring = Some(k);
            } else if keylen < max_width && slen < max_width - keylen {
                keystring = Some(k);
            }
        }
        let suffix = if slen > max_width {
            max_width -= 1;
            ">"
        } else {
            ""
        };
        let trimmed = String::from_utf8_lossy(&tmux_format::trim_right(name, max_width)).into_owned();
        let name = match keystring {
            Some(k) => format!("{trimmed}{suffix}#[default] #[align=right]({k})"),
            None => format!("{trimmed}{suffix}"),
        };

        let mut width = tmux_format::format_width(name.as_bytes());
        if name.starts_with('-') {
            width -= 1;
        }
        let item = MenuItem {
            name,
            key,
            command: command.map(|c| String::from_utf8_lossy(c).into_owned()),
        };
        self.add(item, width);
    }

    /// The size of the menu with its border: the width and the height.
    pub fn size(&self) -> (u32, u32) {
        (self.width + 4, self.items.len() as u32 + 2)
    }
}

/// A mouse event as a menu sees it: where (in the window) and the
/// button byte.
#[derive(Clone, Copy, Debug)]
pub struct MenuMouse {
    pub x: u32,
    pub y: u32,
    pub b: u32,
}

/// What a key or a mouse event did to an open menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    /// Nothing that shows.
    Stay,
    /// The choice moved: the menu is drawn again and stays.
    Redraw,
    /// The menu is to close without a choice.
    Close,
    /// Item `n` is chosen: the owner runs it and the menu closes.
    Choose(usize),
}

/// What came of a menu, as its owner is told when it closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuOutcome {
    /// Item `index` was chosen, which has `key`.
    Chosen { index: usize, key: key_code },
    /// The menu closed without a choice (a key, a click outside, its
    /// window went, another menu took its place).
    Closed,
}

/// An open menu: the list, its place in the window, its flags and the
/// item that is chosen.
#[derive(Clone, Debug)]
pub struct MenuState {
    pub menu: Menu,
    pub flags: menu_flags,
    /// The top left corner of the border.
    pub px: u32,
    pub py: u32,
    /// The chosen item, None when nothing is.
    pub choice: Option<usize>,
}

/// Where a menu of `size` cells wanted at `at` goes in a window of
/// `room` cells, in one direction: moved in so it ends in the window,
/// or at 0 when it is not smaller than the window.
fn fit(at: u32, size: u32, room: u32) -> u32 {
    if size >= room {
        0
    } else if at + size > room {
        room - size
    } else {
        at
    }
}

impl MenuState {
    /// Places `menu` at `px`, `py` in a window of `wsx` by `wsy`, moved
    /// in from the right and the bottom so it fits (`menu_display`). A
    /// menu larger than the window starts at its edge, and the part
    /// that does not fit is not seen.
    pub fn new(menu: Menu, flags: menu_flags, px: u32, py: u32, wsx: u32, wsy: u32) -> Self {
        let (w, h) = menu.size();
        Self {
            menu,
            flags,
            px: fit(px, w, wsx),
            py: fit(py, h, wsy),
            choice: None,
        }
    }

    /// Moves the menu in when its window is now `wsx` by `wsy`
    /// (`menu_resize`).
    pub fn resize(&mut self, wsx: u32, wsy: u32) {
        let (w, h) = self.size();
        if self.px + w > wsx {
            self.px = fit(self.px, w, wsx);
        }
        if self.py + h > wsy {
            self.py = fit(self.py, h, wsy);
        }
    }

    /// The size with the border.
    pub fn size(&self) -> (u32, u32) {
        self.menu.size()
    }

    /// The place of the cursor in the window (`menu_get_cursor`): on the
    /// chosen item, or on the top border.
    pub fn cursor(&self) -> (u32, u32) {
        let y = match self.choice {
            None => self.py,
            Some(n) => self.py + 1 + n as u32,
        };
        (self.px + 2, y)
    }

    /// Whether item `n` can be chosen.
    fn enabled(&self, n: usize) -> bool {
        self.menu.items[n].enabled()
    }

    /// Chooses the first item from `starting` on that can be chosen,
    /// going round. Only a menu without the mouse starts with a choice.
    /// A starting choice past the end looks backwards from the last
    /// item.
    pub fn start_at(&mut self, starting: i32) {
        if !self.flags.intersects(menu_flags::MENU_NOMOUSE) || starting < 0 {
            return;
        }
        let n = self.menu.items.len();
        if n == 0 {
            return;
        }
        let starting = starting as usize;
        if starting >= n {
            let mut choice = n;
            loop {
                if self.enabled(choice - 1) {
                    self.choice = Some(choice - 1);
                    break;
                }
                choice -= 1;
                if choice == 0 {
                    choice = n;
                }
                if choice == n {
                    break;
                }
            }
        } else {
            let mut choice = starting;
            loop {
                if self.enabled(choice) {
                    self.choice = Some(choice);
                    break;
                }
                choice += 1;
                if choice == n {
                    choice = 0;
                }
                if choice == starting {
                    break;
                }
            }
        }
    }

    /// Handles `key`, with `mouse` in window coordinates for a mouse key
    /// (`menu_key`).
    pub fn key(&mut self, key: key_code, mouse: MenuMouse) -> MenuAction {
        let n = self.menu.items.len();
        if n == 0 {
            return MenuAction::Close;
        }
        if KEYC_IS_MOUSE(key) {
            return self.mouse(mouse);
        }

        // Keys are compared without their modifier flags (3.8).
        for (i, item) in self.menu.items.iter().enumerate() {
            if item.enabled() && key & !KEYC_MASK_FLAGS == item.key & !KEYC_MASK_FLAGS {
                self.choice = Some(i);
                return self.chosen();
            }
        }

        const UP: key_code = keyc::KEYC_UP as key_code;
        const DOWN: key_code = keyc::KEYC_DOWN as key_code;
        const BTAB: key_code = keyc::KEYC_BTAB as key_code;
        const BSPACE: key_code = keyc::KEYC_BSPACE as key_code;
        const HOME: key_code = keyc::KEYC_HOME as key_code;
        const END: key_code = keyc::KEYC_END as key_code;
        const NPAGE: key_code = keyc::KEYC_NPAGE as key_code;
        const PPAGE: key_code = keyc::KEYC_PPAGE as key_code;
        const TAB: key_code = b'\t' as key_code;
        const ESCAPE: key_code = b'\x1b' as key_code;
        const RETURN: key_code = b'\r' as key_code;
        const CTRL_B: key_code = b'b' as key_code | KEYC_CTRL;
        const CTRL_C: key_code = b'c' as key_code | KEYC_CTRL;
        const CTRL_LBRACKET: key_code = b'[' as key_code | KEYC_CTRL;
        const CTRL_F: key_code = b'f' as key_code | KEYC_CTRL;
        const CTRL_G: key_code = b'g' as key_code | KEYC_CTRL;
        const G: key_code = b'g' as key_code;
        const G_UPPER: key_code = b'G' as key_code;
        const J: key_code = b'j' as key_code;
        const K: key_code = b'k' as key_code;
        const Q: key_code = b'q' as key_code;

        let tab = self.flags.intersects(menu_flags::MENU_TAB);
        match key & !KEYC_MASK_FLAGS {
            BTAB | UP | K => {
                self.up();
                MenuAction::Redraw
            }
            BSPACE if tab => MenuAction::Close,
            TAB if tab && self.choice == Some(n - 1) => MenuAction::Close,
            TAB if tab => {
                self.down();
                MenuAction::Redraw
            }
            DOWN | J => {
                self.down();
                MenuAction::Redraw
            }
            PPAGE | CTRL_B => {
                self.page_up();
                MenuAction::Redraw
            }
            NPAGE => {
                self.page_down();
                MenuAction::Redraw
            }
            G | HOME => {
                // The first item that can be chosen, or the last.
                let first = (0..n).find(|&i| self.enabled(i)).unwrap_or(n - 1);
                self.choice = Some(first);
                MenuAction::Redraw
            }
            G_UPPER | END => {
                // The last item that can be chosen, or the first.
                let last = (0..n).rev().find(|&i| self.enabled(i)).unwrap_or(0);
                self.choice = Some(last);
                MenuAction::Redraw
            }
            RETURN => self.chosen(),
            ESCAPE | CTRL_LBRACKET | CTRL_C | CTRL_G | Q => MenuAction::Close,
            // C-f is taken and does nothing, as is any other key.
            CTRL_F => MenuAction::Stay,
            _ => MenuAction::Stay,
        }
    }

    /// Moves the choice up to the item before that can be chosen, round
    /// from the first to the last. It stops where it started when no
    /// other item can be chosen.
    fn up(&mut self) {
        let n = self.menu.items.len();
        let old = self.choice.unwrap_or(0);
        let mut choice = self.choice;
        loop {
            let next = match choice {
                None | Some(0) => n - 1,
                Some(c) => c - 1,
            };
            choice = Some(next);
            if self.enabled(next) || next == old {
                break;
            }
        }
        self.choice = choice;
    }

    /// Moves the choice down as [`MenuState::up`] moves it up.
    fn down(&mut self) {
        let n = self.menu.items.len();
        let old = self.choice.unwrap_or(0);
        let mut choice = self.choice;
        loop {
            let next = match choice {
                Some(c) if c != n - 1 => c + 1,
                _ => 0,
            };
            choice = Some(next);
            if self.enabled(next) || next == old {
                break;
            }
        }
        self.choice = choice;
    }

    /// Moves the choice up by five items that can be chosen, or to the
    /// first item. The first item may be one that cannot be chosen.
    fn page_up(&mut self) {
        let mut choice = match self.choice {
            Some(c) if c >= 6 => c,
            _ => {
                self.choice = Some(0);
                return;
            }
        };
        let mut left = 5;
        while left > 0 {
            choice -= 1;
            if choice == 0 {
                break;
            }
            if self.enabled(choice) {
                left -= 1;
            }
        }
        self.choice = Some(choice);
    }

    /// Moves the choice down by five items that can be chosen, or to the
    /// last item, then back up to one that can be chosen if there is
    /// one.
    fn page_down(&mut self) {
        let n = self.menu.items.len();
        let last = n - 1;
        // C compares as int: no choice (-1) is before every item.
        let from = self.choice.map_or(-1, |c| c as i64);
        let mut choice = if from > n as i64 - 6 {
            last
        } else {
            let mut choice = (from + 1) as usize;
            let mut left = 5;
            loop {
                if choice == last {
                    break;
                }
                if self.enabled(choice) {
                    left -= 1;
                    if left == 0 {
                        break;
                    }
                }
                choice += 1;
            }
            choice
        };
        while !self.enabled(choice) && choice != 0 {
            choice -= 1;
        }
        self.choice = Some(choice);
    }

    /// Handles a mouse event: a release over an item chooses it (with
    /// `MENU_STAYOPEN` a press), a release outside closes the menu (with
    /// `MENU_STAYOPEN` a press), anything else over an item moves the
    /// choice there. A move with no button held reports as a release
    /// and only moves the choice (3.8), so a menu opened without a
    /// button down does not go away when the mouse moves over it.
    fn mouse(&mut self, m: MenuMouse) -> MenuAction {
        let stay_open = self.flags.intersects(menu_flags::MENU_STAYOPEN);
        let release = MOUSE_RELEASE(m.b) && !MOUSE_DRAG(m.b);
        if self.flags.intersects(menu_flags::MENU_NOMOUSE) {
            if MOUSE_BUTTONS(m.b) != MOUSE_BUTTON_1 {
                return MenuAction::Close;
            }
            return MenuAction::Stay;
        }
        let n = self.menu.items.len() as u32;
        if m.x < self.px || m.x > self.px + 4 + self.menu.width || m.y < self.py + 1 || m.y > self.py + n {
            if !stay_open {
                if release {
                    return MenuAction::Close;
                }
            } else if !MOUSE_RELEASE(m.b) && !MOUSE_WHEEL(m.b) && !MOUSE_DRAG(m.b) {
                return MenuAction::Close;
            }
            if self.choice.take().is_some() {
                return MenuAction::Redraw;
            }
            return MenuAction::Stay;
        }
        if !stay_open {
            if release {
                return self.chosen();
            }
        } else if !MOUSE_WHEEL(m.b) && !MOUSE_DRAG(m.b) {
            return self.chosen();
        }
        let old = self.choice;
        self.choice = Some((m.y - (self.py + 1)) as usize);
        if self.choice == old {
            MenuAction::Stay
        } else {
            MenuAction::Redraw
        }
    }

    /// What choosing the current item does: nothing chosen closes, an
    /// item that cannot be chosen closes (or stays with
    /// `MENU_STAYOPEN`), anything else is run.
    fn chosen(&self) -> MenuAction {
        let Some(n) = self.choice else {
            return MenuAction::Close;
        };
        if !self.enabled(n) {
            if self.flags.intersects(menu_flags::MENU_STAYOPEN) {
                return MenuAction::Stay;
            }
            return MenuAction::Close;
        }
        MenuAction::Choose(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{KEYC_IMPLIED_META, KEYC_KEYPAD, KEYC_META};

    const MOUSE: key_code = keyc::KEYC_MOUSE as key_code;
    const UP: key_code = keyc::KEYC_UP as key_code;
    const DOWN: key_code = keyc::KEYC_DOWN as key_code;
    const HOME: key_code = keyc::KEYC_HOME as key_code;
    const END: key_code = keyc::KEYC_END as key_code;
    const NPAGE: key_code = keyc::KEYC_NPAGE as key_code;
    const PPAGE: key_code = keyc::KEYC_PPAGE as key_code;
    const NO_MOUSE: MenuMouse = MenuMouse { x: 0, y: 0, b: 0 };
    const PRESS: u32 = 0;
    const RELEASE: u32 = 3;
    const DRAG: u32 = 32;

    #[test]
    fn an_expanded_item_shows_its_key_where_there_is_room() {
        let mut m = Menu::new(String::new(), 0);
        m.add_expanded(b"first", b'a' as key_code, Some(b"run a"), 40);
        assert_eq!(m.items[0].name, "first#[default] #[align=right](a)");
        assert_eq!(m.items[0].command.as_deref(), Some("run a"));
        // The styles take no columns.
        assert_eq!(m.width, 9);
        // Disabled: no key, the dash does not count.
        m.add_expanded(b"-off", b'b' as key_code, None, 40);
        assert_eq!(m.items[1].name, "-off");
        // Nothing for an empty name.
        m.add_expanded(b"", b'c' as key_code, None, 40);
        assert_eq!(m.items.len(), 2);
    }

    #[test]
    fn a_long_expanded_name_is_cut() {
        let mut m = Menu::new(String::new(), 0);
        // 14 columns leave 10, too few for the name and the key's
        // "(a)", and the name keeps its last 9 columns and a ">" (3.8).
        m.add_expanded(b"abcdefghijkl", b'a' as key_code, None, 14);
        assert_eq!(m.items[0].name, "defghijkl>");
        assert_eq!(m.width, 10);
    }

    /// A menu from names: "" is a separator, "-x" disabled. Each item
    /// has its first letter as its key.
    fn menu(names: &[&str]) -> Menu {
        let mut m = Menu::new("title".into(), 5);
        for name in names {
            if name.is_empty() {
                m.add_line();
                continue;
            }
            let key = name.trim_start_matches('-').as_bytes()[0] as key_code;
            let item = MenuItem {
                name: (*name).into(),
                key,
                command: Some(format!("run {name}")),
            };
            m.add(item, name.len() as u32);
        }
        m
    }

    fn open(names: &[&str], flags: menu_flags) -> MenuState {
        MenuState::new(menu(names), flags, 3, 2, 80, 24)
    }

    fn key(st: &mut MenuState, key: key_code) -> MenuAction {
        st.key(key, NO_MOUSE)
    }

    fn mouse(st: &mut MenuState, x: u32, y: u32, b: u32) -> MenuAction {
        st.key(MOUSE, MenuMouse { x, y, b })
    }

    #[test]
    fn a_separator_is_not_added_first() {
        let m = menu(&["", "one", "", "two"]);
        let names: Vec<_> = m.items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["one", "", "two"]);
        assert_eq!(m.size(), (9, 5));
    }

    #[test]
    fn separators_next_to_each_other_are_one() {
        let m = menu(&["one", "", "", "", "-two", "", "", "three", "", ""]);
        let names: Vec<_> = m.items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["one", "", "-two", "", "three", ""]);
    }

    #[test]
    fn keys_are_compared_without_their_flags() {
        let mut st = open(&["one", "two"], menu_flags::empty());
        assert_eq!(key(&mut st, b't' as key_code | KEYC_KEYPAD), MenuAction::Choose(1));
        // An item's key with a flag is chosen by the key without it.
        let mut m = menu(&["one"]);
        m.items[0].key |= KEYC_IMPLIED_META;
        let mut st = MenuState::new(m, menu_flags::empty(), 3, 2, 80, 24);
        assert_eq!(key(&mut st, b'o' as key_code), MenuAction::Choose(0));
        // A modifier is part of the key.
        let mut st = open(&["one"], menu_flags::empty());
        assert_eq!(key(&mut st, b'o' as key_code | KEYC_META), MenuAction::Stay);
    }

    #[test]
    fn ctrl_left_bracket_closes() {
        let mut st = open(&["one"], menu_flags::empty());
        assert_eq!(key(&mut st, b'[' as key_code | KEYC_CTRL), MenuAction::Close);
    }

    #[test]
    fn a_menu_is_moved_in_to_fit() {
        let m = menu(&["one", "two"]);
        let st = MenuState::new(m.clone(), menu_flags::empty(), 78, 30, 80, 24);
        assert_eq!((st.px, st.py), (71, 20));
        // Not smaller than the window: at its edge.
        let st = MenuState::new(m.clone(), menu_flags::empty(), 5, 5, 9, 24);
        assert_eq!((st.px, st.py), (0, 5));
        let st = MenuState::new(m, menu_flags::empty(), 5, 5, 80, 3);
        assert_eq!((st.px, st.py), (5, 0));
    }

    #[test]
    fn a_menu_moves_in_when_its_window_shrinks() {
        let mut st = MenuState::new(menu(&["one", "two"]), menu_flags::empty(), 60, 15, 80, 24);
        st.resize(65, 18);
        assert_eq!((st.px, st.py), (56, 14));
        // It does not move back when the window grows.
        st.resize(80, 24);
        assert_eq!((st.px, st.py), (56, 14));
        st.resize(9, 4);
        assert_eq!((st.px, st.py), (0, 0));
    }

    #[test]
    fn the_cursor_is_on_the_choice_or_the_border() {
        let mut st = open(&["one", "two"], menu_flags::empty());
        assert_eq!(st.cursor(), (5, 2));
        st.choice = Some(1);
        assert_eq!(st.cursor(), (5, 4));
    }

    #[test]
    fn moves_skip_separators_and_disabled_items_and_go_round() {
        let mut st = open(&["one", "", "-two", "three"], menu_flags::empty());
        assert_eq!(key(&mut st, DOWN), MenuAction::Redraw);
        assert_eq!(st.choice, Some(0));
        key(&mut st, DOWN);
        assert_eq!(st.choice, Some(3));
        key(&mut st, b'j' as key_code);
        assert_eq!(st.choice, Some(0));
        key(&mut st, UP);
        assert_eq!(st.choice, Some(3));
        key(&mut st, b'k' as key_code);
        assert_eq!(st.choice, Some(0));
    }

    #[test]
    fn up_with_nothing_chosen_starts_at_the_last_item() {
        let mut st = open(&["one", "two", "three"], menu_flags::empty());
        key(&mut st, UP);
        assert_eq!(st.choice, Some(2));
    }

    #[test]
    fn moves_stop_when_nothing_can_be_chosen() {
        let mut st = open(&["-one", "", "-two"], menu_flags::empty());
        for k in [UP, DOWN, HOME, END, NPAGE, PPAGE] {
            assert_eq!(key(&mut st, k), MenuAction::Redraw);
            assert!(st.choice.is_some_and(|c| c < 3));
        }
        assert_eq!(key(&mut st, b'\r' as key_code), MenuAction::Close);
    }

    #[test]
    fn home_and_end_find_the_first_and_last_item() {
        let mut st = open(&["-one", "two", "three", "-four"], menu_flags::empty());
        key(&mut st, HOME);
        assert_eq!(st.choice, Some(1));
        key(&mut st, END);
        assert_eq!(st.choice, Some(2));
        key(&mut st, b'g' as key_code);
        assert_eq!(st.choice, Some(1));
        key(&mut st, b'G' as key_code);
        assert_eq!(st.choice, Some(2));
    }

    #[test]
    fn pages_move_five_items() {
        let names: Vec<String> = (0..12).map(|i| format!("{}", (b'a' + i) as char)).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut st = open(&names, menu_flags::empty());
        key(&mut st, NPAGE);
        assert_eq!(st.choice, Some(4));
        key(&mut st, NPAGE);
        assert_eq!(st.choice, Some(9));
        key(&mut st, NPAGE);
        assert_eq!(st.choice, Some(11));
        key(&mut st, PPAGE);
        assert_eq!(st.choice, Some(6));
        key(&mut st, PPAGE);
        assert_eq!(st.choice, Some(1));
        key(&mut st, PPAGE);
        assert_eq!(st.choice, Some(0));
    }

    #[test]
    fn an_item_key_chooses_the_item() {
        let mut st = open(&["one", "-two", "three"], menu_flags::empty());
        assert_eq!(key(&mut st, b't' as key_code), MenuAction::Choose(2));
        // A disabled item's key is not looked at.
        let mut st = open(&["-two", "one"], menu_flags::empty());
        assert_eq!(key(&mut st, b't' as key_code), MenuAction::Stay);
    }

    #[test]
    fn enter_chooses_and_the_close_keys_close() {
        let mut st = open(&["one", "two"], menu_flags::empty());
        assert_eq!(key(&mut st, b'\r' as key_code), MenuAction::Close);
        key(&mut st, DOWN);
        assert_eq!(key(&mut st, b'\r' as key_code), MenuAction::Choose(0));
        for k in [0x1b, b'q' as key_code, b'c' as key_code | KEYC_CTRL, b'g' as key_code | KEYC_CTRL] {
            assert_eq!(key(&mut st, k), MenuAction::Close);
        }
        assert_eq!(key(&mut st, b'x' as key_code), MenuAction::Stay);
    }

    #[test]
    fn tab_and_backspace_only_with_menu_tab() {
        let mut st = open(&["one", "two"], menu_flags::empty());
        assert_eq!(key(&mut st, b'\t' as key_code), MenuAction::Stay);
        assert_eq!(key(&mut st, keyc::KEYC_BSPACE as key_code), MenuAction::Stay);
        let mut st = open(&["one", "two"], menu_flags::MENU_TAB);
        assert_eq!(key(&mut st, b'\t' as key_code), MenuAction::Redraw);
        key(&mut st, b'\t' as key_code);
        assert_eq!(key(&mut st, b'\t' as key_code), MenuAction::Close);
        assert_eq!(key(&mut st, keyc::KEYC_BSPACE as key_code), MenuAction::Close);
    }

    #[test]
    fn a_menu_without_the_mouse_starts_at_its_choice() {
        let mut st = open(&["one", "", "-two", "three"], menu_flags::MENU_NOMOUSE);
        st.start_at(1);
        assert_eq!(st.choice, Some(3));
        st.start_at(9);
        assert_eq!(st.choice, Some(3));
        let mut st = open(&["one", "two"], menu_flags::empty());
        st.start_at(1);
        assert_eq!(st.choice, None);
    }

    #[test]
    fn the_mouse_highlights_and_a_release_chooses() {
        // Items are on rows 3 to 5, from column 3.
        let mut st = open(&["one", "", "three"], menu_flags::empty());
        assert_eq!(mouse(&mut st, 5, 3, PRESS), MenuAction::Redraw);
        assert_eq!(st.choice, Some(0));
        assert_eq!(mouse(&mut st, 5, 3, PRESS | DRAG), MenuAction::Stay);
        assert_eq!(mouse(&mut st, 5, 5, RELEASE), MenuAction::Choose(0));
        // A release on the separator after a drag there closes.
        mouse(&mut st, 5, 4, PRESS | DRAG);
        assert_eq!(mouse(&mut st, 5, 4, RELEASE), MenuAction::Close);
    }

    #[test]
    fn a_move_with_no_button_held_only_highlights() {
        let mut st = open(&["one", "", "three"], menu_flags::empty());
        assert_eq!(mouse(&mut st, 5, 5, RELEASE | DRAG), MenuAction::Redraw);
        assert_eq!(st.choice, Some(2));
        assert_eq!(mouse(&mut st, 40, 3, RELEASE | DRAG), MenuAction::Redraw);
        assert_eq!(st.choice, None);
        assert_eq!(mouse(&mut st, 40, 3, RELEASE | DRAG), MenuAction::Stay);
    }

    #[test]
    fn the_mouse_outside_clears_the_choice_and_a_release_there_closes() {
        let mut st = open(&["one", "two"], menu_flags::empty());
        mouse(&mut st, 5, 3, PRESS);
        assert_eq!(mouse(&mut st, 40, 3, PRESS | DRAG), MenuAction::Redraw);
        assert_eq!(st.choice, None);
        assert_eq!(mouse(&mut st, 40, 3, PRESS | DRAG), MenuAction::Stay);
        assert_eq!(mouse(&mut st, 40, 3, RELEASE), MenuAction::Close);
    }

    #[test]
    fn a_menu_that_stays_open_chooses_on_a_press() {
        let mut st = open(&["one", "-two"], menu_flags::MENU_STAYOPEN);
        assert_eq!(mouse(&mut st, 40, 3, RELEASE), MenuAction::Stay);
        assert_eq!(mouse(&mut st, 5, 4, DRAG), MenuAction::Redraw);
        assert_eq!(mouse(&mut st, 5, 4, PRESS), MenuAction::Stay);
        mouse(&mut st, 5, 3, DRAG);
        assert_eq!(mouse(&mut st, 5, 3, PRESS), MenuAction::Choose(0));
        assert_eq!(mouse(&mut st, 40, 3, PRESS), MenuAction::Close);
    }

    #[test]
    fn a_menu_without_the_mouse_closes_on_other_buttons() {
        let mut st = open(&["one"], menu_flags::MENU_NOMOUSE);
        assert_eq!(mouse(&mut st, 5, 3, PRESS), MenuAction::Stay);
        assert_eq!(mouse(&mut st, 5, 3, 2), MenuAction::Close);
    }
}
