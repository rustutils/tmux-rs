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

//! Where tree mode's preview puts its pictures, written from 3.8's
//! `window_tree_draw_session` and `window_tree_draw_window`.
//!
//! The preview of a session shows its windows side by side, the preview
//! of a window its panes. Each picture is at least 24 columns wide, so
//! when not all fit the strip shows as many as fit around the current
//! one, moved by the mode's scroll offset (< and >), with an arrow at
//! each side that has more. [`Strip`] is that arithmetic, [`label_at`]
//! the place of a picture's label (`window_tree_draw_label`).

#![forbid(unsafe_code)]

/// The pictures a preview strip shows and their columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Strip {
    /// The first item shown.
    pub start: u32,
    /// One past the last item shown.
    pub end: u32,
    /// The width of each picture with the line after it.
    pub each: u32,
    /// The columns left over, given to the last picture.
    pub remaining: u32,
    /// There are items before the first shown: an arrow on the left.
    pub left: bool,
    /// There are items after the last shown: an arrow on the right.
    pub right: bool,
}

impl Strip {
    /// The strip of `total` items with `current` the current one's
    /// position, in `sx` columns. `offset` is the mode's scroll, which
    /// is first kept between the ends. None when there is nothing to
    /// draw or no column for a picture.
    pub fn new(total: u32, current: u32, sx: u32, offset: &mut i32) -> Option<Self> {
        if total == 0 {
            return None;
        }
        let visible = if sx / total < 24 { (sx / 24).max(1) } else { total };
        debug_assert!(visible <= total);

        let (start, end) = if current < visible {
            (0, visible)
        } else if current >= total - visible {
            (total - visible, total)
        } else {
            let start = current - visible / 2;
            (start, start + visible)
        };

        if *offset < -(start as i32) {
            *offset = -(start as i32);
        }
        if *offset > (total - end) as i32 {
            *offset = (total - end) as i32;
        }
        let start = start.wrapping_add_signed(*offset);
        let end = end.wrapping_add_signed(*offset);

        let mut left = start != 0;
        let mut right = end != total;
        if (left && right && sx <= 6) || ((left || right) && sx <= 3) {
            left = false;
            right = false;
        }
        let room = match (left, right) {
            (true, true) => sx - 6,
            (true, false) | (false, true) => sx - 3,
            (false, false) => sx,
        };
        let each = room / visible;
        if each == 0 {
            return None;
        }
        Some(Self {
            start,
            end,
            each,
            remaining: room - visible * each,
            left,
            right,
        })
    }

    /// The column from the strip's left and the width of the picture of
    /// item `at` (from `start` to `end`). Pictures but the last leave a
    /// column for the line after them.
    pub fn slot(&self, at: u32) -> (u32, u32) {
        debug_assert!((self.start..self.end).contains(&at));
        let i = at - self.start;
        let offset = if self.left { 3 + i * self.each } else { i * self.each };
        let width = if at == self.end - 1 { self.each + self.remaining } else { self.each - 1 };
        (offset, width)
    }
}

/// Where a label `width` columns wide goes in a picture of `sx` by `sy`:
/// the column and row of its text, centred, with its box one row above
/// and two columns to the left. None when the picture is too small for
/// a box. The caller trims a label wider than `sx - 4` first.
pub fn label_at(sx: u32, sy: u32, width: u32) -> Option<(u32, u32)> {
    if sx < 5 || sy < 3 || width == 0 {
        return None;
    }
    debug_assert!(width <= sx - 4);
    Some((sx.saturating_sub(width).div_ceil(2), sy.div_ceil(2)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(total: u32, current: u32, sx: u32, mut offset: i32) -> (Option<Strip>, i32) {
        (Strip::new(total, current, sx, &mut offset), offset)
    }

    #[test]
    fn all_fit_side_by_side() {
        let (s, _) = strip(3, 1, 80, 0);
        let s = s.unwrap();
        assert_eq!((s.start, s.end, s.left, s.right), (0, 3, false, false));
        assert_eq!((s.each, s.remaining), (26, 2));
        assert_eq!(s.slot(0), (0, 25));
        assert_eq!(s.slot(1), (26, 25));
        assert_eq!(s.slot(2), (52, 28));
    }

    #[test]
    fn too_many_show_around_the_current_one_with_arrows() {
        // 80 columns hold three pictures of 24.
        let (s, _) = strip(10, 5, 80, 0);
        let s = s.unwrap();
        assert_eq!((s.start, s.end, s.left, s.right), (4, 7, true, true));
        assert_eq!((s.each, s.remaining), (24, 2));
        assert_eq!(s.slot(4), (3, 23));
        assert_eq!(s.slot(6), (51, 26));
        // At the start and the end there is one arrow.
        let (s, _) = strip(10, 0, 80, 0);
        assert_eq!(s.map(|s| (s.start, s.end, s.left, s.right)), Some((0, 3, false, true)));
        let (s, _) = strip(10, 9, 80, 0);
        assert_eq!(s.map(|s| (s.start, s.end, s.left, s.right)), Some((7, 10, true, false)));
    }

    #[test]
    fn the_offset_moves_the_strip_and_stops_at_the_ends() {
        let (s, offset) = strip(10, 5, 80, 2);
        assert_eq!((s.map(|s| (s.start, s.end)), offset), (Some((6, 9)), 2));
        let (s, offset) = strip(10, 5, 80, 100);
        assert_eq!((s.map(|s| (s.start, s.end)), offset), (Some((7, 10)), 3));
        let (s, offset) = strip(10, 5, 80, -100);
        assert_eq!((s.map(|s| (s.start, s.end)), offset), (Some((0, 3)), -4));
    }

    #[test]
    fn narrow_strips_drop_the_arrows_or_draw_nothing() {
        // One picture with both arrows needs more than 6 columns.
        let (s, _) = strip(3, 1, 6, 0);
        assert_eq!(s.map(|s| (s.left, s.right, s.each)), Some((false, false, 6)));
        let (s, _) = strip(3, 1, 7, 0);
        assert_eq!(s.map(|s| (s.left, s.right, s.each)), Some((true, true, 1)));
        assert_eq!(strip(3, 0, 0, 0).0, None);
        assert_eq!(strip(0, 0, 80, 0).0, None);
    }

    #[test]
    fn labels_are_centred_with_room_for_their_box() {
        assert_eq!(label_at(25, 10, 8), Some((9, 5)));
        assert_eq!(label_at(5, 3, 1), Some((2, 2)));
        assert_eq!(label_at(4, 10, 1), None);
        assert_eq!(label_at(25, 2, 1), None);
        assert_eq!(label_at(25, 10, 0), None);
    }
}
