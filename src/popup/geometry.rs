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

//! Where a popup is on its client and how the mouse moves and sizes it
//! (popup.c without the program, the screen or the client).
//!
//! A popup has the place and size it has now and the ones it was given
//! or last dragged to. When the client gets smaller the popup shrinks
//! and moves in, and when it grows again the popup goes back towards
//! the wanted place and size.
#![forbid(unsafe_code)]

use crate::window_visible::VisibleRanges;

/// What the mouse is doing to a popup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dragging {
    #[default]
    Off,
    /// Moving it, by the border or with the meta key.
    Move,
    /// Changing its size, with the right button.
    Size,
}

/// The part of a popup's border at a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Border {
    None,
    Left,
    Right,
    Top,
    Bottom,
}

/// What a mouse event did while a drag was on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragOutcome {
    /// Nothing changed.
    Nothing,
    /// The button is up: the drag is over.
    Stopped,
    /// The popup moved.
    Moved,
    /// The popup has a new size: its screen and program follow.
    Resized,
}

/// A popup's place and size on its client, with its border.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PopupGeometry {
    /// The top left corner and the size now, border included.
    pub px: u32,
    pub py: u32,
    pub sx: u32,
    pub sy: u32,
    /// The place and size wanted.
    pub ppx: u32,
    pub ppy: u32,
    pub psx: u32,
    pub psy: u32,
    /// Whether it has border lines.
    pub border: bool,
    pub dragging: Dragging,
    /// Where the mouse holds the popup, from its corner.
    pub dx: u32,
    pub dy: u32,
}

impl PopupGeometry {
    /// A popup of `sx` by `sy` at `px`, `py`, which is also where it is
    /// wanted.
    pub fn new(px: u32, py: u32, sx: u32, sy: u32, border: bool) -> Self {
        Self {
            px,
            py,
            sx,
            sy,
            ppx: px,
            ppy: py,
            psx: sx,
            psy: sy,
            border,
            ..Self::default()
        }
    }

    /// The place and size as a rectangle: x, y, width and height.
    pub fn rect(&self) -> (u32, u32, u32, u32) {
        (self.px, self.py, self.sx, self.sy)
    }

    /// Where the popup's screen starts: inside the border.
    pub fn origin(&self) -> (u32, u32) {
        if self.border {
            (self.px + 1, self.py + 1)
        } else {
            (self.px, self.py)
        }
    }

    /// The size of the popup's screen, inside the border. None when the
    /// border leaves no room, then the screen keeps its old size.
    pub fn inside(&self) -> Option<(u32, u32)> {
        if !self.border {
            Some((self.sx, self.sy))
        } else if self.sx > 2 && self.sy > 2 {
            Some((self.sx - 2, self.sy - 2))
        } else {
            None
        }
    }

    /// Whether the cell at `x`, `y` is on the popup.
    pub fn contains(&self, x: u32, y: u32) -> bool {
        x >= self.px && x < self.px + self.sx && y >= self.py && y < self.py + self.sy
    }

    /// The part of the border at `x`, `y`, a cell on the popup. The
    /// sides come before the top and the bottom, so a corner is a side.
    pub fn border_at(&self, x: u32, y: u32) -> Border {
        if !self.border {
            Border::None
        } else if x == self.px {
            Border::Left
        } else if x == self.px + self.sx - 1 {
            Border::Right
        } else if y == self.py {
            Border::Top
        } else if y == self.py + self.sy - 1 {
            Border::Bottom
        } else {
            Border::None
        }
    }

    /// The parts of `nx` cells from `px` on row `py` that the popup
    /// leaves visible.
    pub fn visible(&self, px: u32, py: u32, nx: u32, r: &mut VisibleRanges) {
        r.set_around_overlay(self.rect(), px, py, nx);
    }

    /// Fits the popup on a client of `tsx` by `tsy`: the wanted size,
    /// no larger than the client, at the wanted place, moved in from
    /// the right and the bottom.
    pub fn fit(&mut self, tsx: u32, tsy: u32) {
        self.sx = self.psx.min(tsx);
        self.sy = self.psy.min(tsy);
        self.px = if self.ppx + self.sx > tsx { tsx - self.sx } else { self.ppx };
        self.py = if self.ppy + self.sy > tsy { tsy - self.sy } else { self.ppy };
    }

    /// Fills a client of `tsx` by `tsy`, for now (the menu's Fill
    /// Space). The wanted place and size stay.
    pub fn fill(&mut self, tsx: u32, tsy: u32) {
        (self.px, self.py, self.sx, self.sy) = (0, 0, tsx, tsy);
    }

    /// Moves to the middle of a client of `tsx` by `tsy`, for now (the
    /// menu's Centre).
    pub fn centre(&mut self, tsx: u32, tsy: u32) {
        self.px = tsx / 2 - self.sx / 2;
        self.py = tsy / 2 - self.sy / 2;
    }

    /// Starts a drag of kind `d`, holding the popup where the mouse was
    /// last (`lx`, `ly`). The last place may be off the popup, then the
    /// offset wraps as in C.
    pub fn start_drag(&mut self, d: Dragging, lx: u32, ly: u32) {
        self.dragging = d;
        self.dx = lx.wrapping_sub(self.px);
        self.dy = ly.wrapping_sub(self.py);
    }

    /// The mouse at `x`, `y` on a client of `tsx` by `tsy` while a drag
    /// is on. `held` is whether a button is still down (a drag
    /// report): when it is not, the drag ends. A move keeps the popup
    /// on the client, a resize leaves room for the border and does not
    /// make the popup smaller than a cell.
    pub fn drag(&mut self, x: u32, y: u32, held: bool, tsx: u32, tsy: u32) -> DragOutcome {
        if !held {
            self.dragging = Dragging::Off;
            return DragOutcome::Stopped;
        }
        match self.dragging {
            Dragging::Off => DragOutcome::Nothing,
            Dragging::Move => {
                let px = if x < self.dx {
                    0
                } else if x - self.dx + self.sx > tsx {
                    tsx.saturating_sub(self.sx)
                } else {
                    x - self.dx
                };
                let py = if y < self.dy {
                    0
                } else if y - self.dy + self.sy > tsy {
                    tsy.saturating_sub(self.sy)
                } else {
                    y - self.dy
                };
                (self.px, self.py) = (px, py);
                (self.ppx, self.ppy) = (px, py);
                self.dx = x - px;
                self.dy = y - py;
                DragOutcome::Moved
            }
            Dragging::Size => {
                let least = if self.border { 3 } else { 1 };
                if x < self.px + least || y < self.py + least {
                    return DragOutcome::Nothing;
                }
                self.sx = x - self.px;
                self.sy = y - self.py;
                (self.psx, self.psy) = (self.sx, self.sy);
                DragOutcome::Resized
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_screen_is_inside_the_border() {
        let g = PopupGeometry::new(4, 2, 10, 6, true);
        assert_eq!(g.origin(), (5, 3));
        assert_eq!(g.inside(), Some((8, 4)));
        let g = PopupGeometry::new(4, 2, 10, 6, false);
        assert_eq!(g.origin(), (4, 2));
        assert_eq!(g.inside(), Some((10, 6)));
        assert_eq!(PopupGeometry::new(0, 0, 2, 6, true).inside(), None);
    }

    #[test]
    fn the_border_is_found_sides_first() {
        let g = PopupGeometry::new(4, 2, 10, 6, true);
        assert!(g.contains(4, 2) && g.contains(13, 7));
        assert!(!g.contains(14, 7) && !g.contains(3, 2) && !g.contains(4, 8));
        assert_eq!(g.border_at(4, 2), Border::Left);
        assert_eq!(g.border_at(13, 7), Border::Right);
        assert_eq!(g.border_at(6, 2), Border::Top);
        assert_eq!(g.border_at(6, 7), Border::Bottom);
        assert_eq!(g.border_at(6, 4), Border::None);
        let g = PopupGeometry::new(4, 2, 10, 6, false);
        assert_eq!(g.border_at(4, 2), Border::None);
    }

    #[test]
    fn a_smaller_client_moves_and_shrinks_the_popup_and_a_larger_gives_it_back() {
        let mut g = PopupGeometry::new(30, 10, 20, 8, true);
        g.fit(40, 12);
        assert_eq!(g.rect(), (20, 4, 20, 8));
        g.fit(15, 6);
        assert_eq!(g.rect(), (0, 0, 15, 6));
        g.fit(80, 24);
        assert_eq!(g.rect(), (30, 10, 20, 8));
    }

    #[test]
    fn fill_and_centre_do_not_change_what_is_wanted() {
        let mut g = PopupGeometry::new(1, 1, 10, 4, true);
        g.fill(80, 24);
        assert_eq!(g.rect(), (0, 0, 80, 24));
        g.fit(80, 24);
        assert_eq!(g.rect(), (1, 1, 10, 4));
        g.centre(80, 24);
        assert_eq!(g.rect(), (35, 10, 10, 4));
    }

    #[test]
    fn a_move_keeps_the_popup_on_the_client() {
        let mut g = PopupGeometry::new(10, 5, 10, 4, true);
        g.start_drag(Dragging::Move, 12, 5);
        assert_eq!(g.drag(20, 8, true, 40, 12), DragOutcome::Moved);
        assert_eq!(g.rect(), (18, 8, 10, 4));
        assert_eq!((g.ppx, g.ppy), (18, 8));
        assert_eq!(g.drag(39, 11, true, 40, 12), DragOutcome::Moved);
        assert_eq!(g.rect(), (30, 8, 10, 4));
        assert_eq!(g.drag(0, 0, true, 40, 12), DragOutcome::Moved);
        assert_eq!(g.rect(), (0, 0, 10, 4));
        assert_eq!(g.drag(0, 0, false, 40, 12), DragOutcome::Stopped);
        assert_eq!(g.dragging, Dragging::Off);
        assert_eq!(g.drag(5, 5, true, 40, 12), DragOutcome::Nothing);
    }

    #[test]
    fn a_resize_leaves_room_for_the_border() {
        let mut g = PopupGeometry::new(10, 5, 10, 4, true);
        g.start_drag(Dragging::Size, 19, 8);
        assert_eq!(g.drag(12, 7, true, 40, 12), DragOutcome::Nothing);
        assert_eq!(g.drag(13, 8, true, 40, 12), DragOutcome::Resized);
        assert_eq!(g.rect(), (10, 5, 3, 3));
        assert_eq!(g.inside(), Some((1, 1)));
        assert_eq!((g.psx, g.psy), (3, 3));
        let mut g = PopupGeometry::new(10, 5, 10, 4, false);
        g.start_drag(Dragging::Size, 19, 8);
        assert_eq!(g.drag(11, 6, true, 40, 12), DragOutcome::Resized);
        assert_eq!(g.rect(), (10, 5, 1, 1));
    }

    #[test]
    fn a_drag_from_off_the_popup_wraps_as_in_c() {
        let mut g = PopupGeometry::new(10, 5, 10, 4, true);
        g.start_drag(Dragging::Move, 2, 1);
        assert_eq!(g.dx, 2u32.wrapping_sub(10));
        // The mouse is never "before" a wrapped offset: the popup goes
        // to the left edge.
        assert_eq!(g.drag(12, 6, true, 40, 12), DragOutcome::Moved);
        assert_eq!((g.px, g.py), (0, 0));
    }
}
