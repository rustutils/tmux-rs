// Copyright (c) 2026 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! The list of switch-mode: its items, the ones that match the filter,
//! best first, and the current one with the first line shown.

#![forbid(unsafe_code)]

use crate::bitstr::BitStr;
use crate::fuzzy::FuzzyMatch;
use crate::{KEYC_CTRL, SessionId, key_code, keyc};

/// What the mode lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Session,
    Window,
}

/// An item: a session, or a window by its index in a session.
pub struct Item {
    pub session: SessionId,
    /// The window's index, None for a session.
    pub winlink: Option<i32>,
    /// The format expanded for the item.
    pub text: Vec<u8>,
    /// The columns of the matched characters, None without a filter.
    pub columns: Option<BitStr>,
    score: u32,
    order: u32,
}

/// What a key does before the prompt sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Enter: run the command for the current item and leave.
    Run,
    /// Escape, C-[, C-c or C-g: leave.
    Leave,
    /// Anything else, with C-p and C-k made Up and C-n and C-j Down.
    Key(key_code),
}

const UP: key_code = keyc::KEYC_UP as key_code;
const DOWN: key_code = keyc::KEYC_DOWN as key_code;
const PPAGE: key_code = keyc::KEYC_PPAGE as key_code;
const NPAGE: key_code = keyc::KEYC_NPAGE as key_code;
const HOME: key_code = keyc::KEYC_HOME as key_code;
const END: key_code = keyc::KEYC_END as key_code;

const fn ctrl(c: u8) -> key_code {
    c as key_code | KEYC_CTRL
}

/// What `key` does before the prompt sees it.
pub fn action(key: key_code) -> Action {
    let key = match key {
        k if k == ctrl(b'p') || k == ctrl(b'k') => UP,
        k if k == ctrl(b'n') || k == ctrl(b'j') => DOWN,
        k => k,
    };
    match key {
        k if k == b'\r' as key_code => Action::Run,
        k if k == 0x1b || k == ctrl(b'[') || k == ctrl(b'c') || k == ctrl(b'g') => Action::Leave,
        k => Action::Key(k),
    }
}

/// The filter from the prompt's answer: the input after its first
/// character, which says how it changed.
pub fn filter_from_answer(text: Option<&[u8]>) -> Vec<u8> {
    match text {
        Some([_, rest @ ..]) => rest.to_vec(),
        _ => Vec::new(),
    }
}

/// The lines for items on a screen `sy` high: all but the prompt's.
pub fn visible(sy: u32) -> u32 {
    sy.saturating_sub(1)
}

/// The items, those that match, the current match and the first shown.
pub struct Switch {
    pub kind: Kind,
    pub filter: Vec<u8>,
    items: Vec<Item>,
    matches: Vec<usize>,
    pub current: u32,
    pub offset: u32,
}

impl Switch {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            filter: Vec::new(),
            items: Vec::new(),
            matches: Vec::new(),
            current: 0,
            offset: 0,
        }
    }

    /// Replaces the items with `items` (session, window index, text) in
    /// their order and keeps those that match the filter, best first and
    /// then in order (`window_switch_build`). `matcher` matches the
    /// filter against an item's text.
    pub fn build(
        &mut self,
        items: impl IntoIterator<Item = (SessionId, Option<i32>, Vec<u8>)>,
        mut matcher: impl FnMut(&[u8], &[u8]) -> Option<FuzzyMatch>,
    ) {
        self.items = items
            .into_iter()
            .zip(0..)
            .map(|((session, winlink, text), order)| Item {
                session,
                winlink,
                text,
                columns: None,
                score: 0,
                order,
            })
            .collect();

        let mut matches = Vec::new();
        for (i, item) in self.items.iter_mut().enumerate() {
            if self.filter.is_empty() {
                matches.push(i);
                continue;
            }
            if let Some(m) = matcher(&self.filter, &item.text) {
                item.columns = Some(m.columns);
                item.score = m.score;
                matches.push(i);
            }
        }
        let items = &self.items;
        matches.sort_by(|&a, &b| items[b].score.cmp(&items[a].score).then(items[a].order.cmp(&items[b].order)));
        self.matches = matches;
    }

    /// How many items match.
    pub fn len(&self) -> u32 {
        self.matches.len() as u32
    }

    /// The match at `index`.
    pub fn get(&self, index: u32) -> Option<&Item> {
        self.matches.get(index as usize).map(|&i| &self.items[i])
    }

    /// The current match.
    pub fn selected(&self) -> Option<&Item> {
        self.get(self.current)
    }

    /// Makes match `current` (or the last) current and scrolls to it on a
    /// screen `sy` high (`window_switch_set_current`).
    pub fn set_current(&mut self, current: u32, sy: u32) {
        let visible = visible(sy);
        if self.matches.is_empty() {
            self.current = 0;
            self.offset = 0;
            return;
        }
        self.current = current.min(self.len() - 1);
        if self.current < self.offset {
            self.offset = self.current;
        } else if visible != 0 && self.current >= self.offset + visible {
            self.offset = self.current - visible + 1;
        }
    }

    /// Moves for a key the prompt left (the end of `window_switch_key`):
    /// Up and Down wrap round, Page Up and Page Down move by a screen,
    /// Home and End go to the ends.
    pub fn navigate(&mut self, key: key_code, sy: u32) {
        let (current, size) = (self.current, self.len());
        match key {
            UP if size != 0 => self.set_current(if current == 0 { size - 1 } else { current - 1 }, sy),
            DOWN if size != 0 => self.set_current(if current == size - 1 { 0 } else { current + 1 }, sy),
            PPAGE => self.set_current(current.saturating_sub(visible(sy)), sy),
            NPAGE => self.set_current(current + visible(sy), sy),
            HOME => self.set_current(0, sy),
            END if size > 0 => self.set_current(size - 1, sy),
            _ => {}
        }
    }

    /// The wheel: up or down one, not wrapping.
    pub fn wheel(&mut self, up: bool, sy: u32) {
        let (current, size) = (self.current, self.len());
        if up && size != 0 && current != 0 {
            self.set_current(current - 1, sy);
        } else if !up && size != 0 && current != size - 1 {
            self.set_current(current + 1, sy);
        }
    }

    /// A click on line `y`: makes its match current, false when the line
    /// shows none.
    pub fn click(&mut self, y: u32, sy: u32) -> bool {
        if y >= visible(sy) || self.offset + y >= self.len() {
            return false;
        }
        self.set_current(self.offset + y, sy);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A matcher that matches text holding the filter, scoring by where.
    fn contains(filter: &[u8], text: &[u8]) -> Option<FuzzyMatch> {
        let at = text.windows(filter.len()).position(|w| w == filter)?;
        let mut columns = BitStr::new(text.len() as u32);
        for i in at..at + filter.len() {
            columns.bit_set(i as u32);
        }
        Some(FuzzyMatch {
            columns,
            score: 100 - at as u32,
        })
    }

    fn items(names: &[&str]) -> Vec<(SessionId, Option<i32>, Vec<u8>)> {
        names
            .iter()
            .zip(0..)
            .map(|(n, i)| (SessionId(i), None, n.as_bytes().to_vec()))
            .collect()
    }

    fn names(s: &Switch) -> Vec<String> {
        (0..s.len())
            .map(|i| String::from_utf8_lossy(&s.get(i).unwrap().text).into_owned())
            .collect()
    }

    #[test]
    fn without_a_filter_every_item_matches_in_order() {
        let mut s = Switch::new(Kind::Session);
        s.build(items(&["b", "a", "c"]), |_, _| unreachable!());
        assert_eq!(names(&s), ["b", "a", "c"]);
        assert!(s.get(0).unwrap().columns.is_none());
    }

    #[test]
    fn matches_are_best_first_then_in_order() {
        let mut s = Switch::new(Kind::Session);
        s.filter = b"x".to_vec();
        s.build(items(&["ax", "x1", "none", "x2", "bx"]), contains);
        assert_eq!(names(&s), ["x1", "x2", "ax", "bx"]);
        assert!(s.get(0).unwrap().columns.as_ref().unwrap().bit_test(0));
    }

    #[test]
    fn keys_before_the_prompt() {
        assert_eq!(action(b'\r' as key_code), Action::Run);
        for k in [0x1b, ctrl(b'['), ctrl(b'c'), ctrl(b'g')] {
            assert_eq!(action(k), Action::Leave);
        }
        assert_eq!(action(ctrl(b'p')), Action::Key(UP));
        assert_eq!(action(ctrl(b'k')), Action::Key(UP));
        assert_eq!(action(ctrl(b'n')), Action::Key(DOWN));
        assert_eq!(action(ctrl(b'j')), Action::Key(DOWN));
        assert_eq!(action(b'q' as key_code), Action::Key(b'q' as key_code));
    }

    #[test]
    fn the_filter_drops_the_first_character() {
        assert_eq!(filter_from_answer(None), b"");
        assert_eq!(filter_from_answer(Some(b"")), b"");
        assert_eq!(filter_from_answer(Some(b"=ab")), b"ab");
    }

    #[test]
    fn moving_wraps_and_scrolls() {
        let mut s = Switch::new(Kind::Window);
        s.build(items(&["0", "1", "2", "3", "4", "5"]), |_, _| None);
        // Three lines: two items and the prompt.
        s.navigate(UP, 3);
        assert_eq!((s.current, s.offset), (5, 4));
        s.navigate(DOWN, 3);
        assert_eq!((s.current, s.offset), (0, 0));
        s.navigate(NPAGE, 3);
        assert_eq!((s.current, s.offset), (2, 1));
        s.navigate(NPAGE, 3);
        s.navigate(NPAGE, 3);
        assert_eq!((s.current, s.offset), (5, 4));
        s.navigate(PPAGE, 3);
        assert_eq!((s.current, s.offset), (3, 3));
        s.navigate(HOME, 3);
        assert_eq!((s.current, s.offset), (0, 0));
        s.navigate(END, 3);
        assert_eq!((s.current, s.offset), (5, 4));
    }

    #[test]
    fn the_wheel_and_clicks() {
        let mut s = Switch::new(Kind::Window);
        s.build(items(&["0", "1", "2"]), |_, _| None);
        s.wheel(true, 10);
        assert_eq!(s.current, 0);
        s.wheel(false, 10);
        s.wheel(false, 10);
        s.wheel(false, 10);
        assert_eq!(s.current, 2);
        assert!(s.click(1, 10));
        assert_eq!(s.current, 1);
        assert!(!s.click(3, 10));
        assert!(!s.click(9, 10));
    }

    #[test]
    fn nothing_matches() {
        let mut s = Switch::new(Kind::Window);
        s.filter = b"zz".to_vec();
        s.build(items(&["a"]), contains);
        assert_eq!(s.len(), 0);
        s.navigate(UP, 10);
        s.navigate(END, 10);
        s.set_current(4, 10);
        assert_eq!((s.current, s.offset), (0, 0));
        assert!(s.selected().is_none());
    }
}
