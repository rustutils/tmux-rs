// Copyright (c) 2009 Nicholas Marriott <nicholas.marriott@gmail.com>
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

//! Where a new floating pane goes: 3.8's `layout_floating_args_parse`
//! (new-pane's -x, -y, -X and -Y, or a cascade of panes) and
//! `layout_split_floating_cell` (split-window on a floating pane).
//!
//! A geometry is the pane's inside: with a border, the border is one
//! cell around it. 3.8 works these out with `int` and `u_int` mixed;
//! the sums here wrap as 3.8's do.
#![forbid(unsafe_code)]

use super::tree::Geometry;
use crate::{PANE_MAXIMUM, PANE_MINIMUM};

/// What a floating geometry is worked out in: the window's size,
/// whether the pane has a border, and where the last new floating pane
/// went (3.8's `last_new_pane_x` and `_y`, 0 for none).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FloatingRoom {
    pub sx: u32,
    pub sy: u32,
    pub border: bool,
    pub last_x: i32,
    pub last_y: i32,
}

/// The geometry new-pane gives a floating pane
/// (`layout_floating_args_parse`). `value(flag, min, max, curval)` is
/// the argument `flag` (one of `x`, `y`, `X`, `Y`) as a number, a
/// percentage of `curval` or a format, between `min` and `max`
/// (`args_percentage_and_expand`), None when it is not given. Without
/// -x and -y the pane is half the window wide and a quarter high;
/// without -X and -Y it goes 4 columns and 2 lines further than the
/// last new floating pane, back to 4 and 2 when it would not fit.
/// `room.last_x` and `last_y` are updated as 3.8 updates the window's,
/// also when the geometry is refused.
pub fn args_geometry(
    room: &mut FloatingRoom,
    has_floating: bool,
    mut value: impl FnMut(u8, i64, i64, i64) -> Result<Option<i64>, String>,
) -> Result<Geometry, String> {
    let border = i32::from(room.border);
    let (wsx, wsy) = (room.sx as i32, room.sy as i32);
    let position = |e: String| format!("position {e}");

    let mut sx = wsx / 2;
    if let Some(v) = value(b'x', 0, i64::from(PANE_MAXIMUM), i64::from(room.sx)).map_err(position)? {
        sx = v as i32 - 2 * border;
    }
    let mut sy = wsy / 4;
    if let Some(v) = value(b'y', 0, i64::from(PANE_MAXIMUM), i64::from(room.sy)).map_err(position)? {
        sy = v as i32 - 2 * border;
    }
    let ox = value(b'X', -i64::from(sx), i64::from(room.sx), i64::from(room.sx)).map_err(position)?;
    let oy = value(b'Y', -i64::from(sy), i64::from(room.sy), i64::from(room.sy)).map_err(position)?;

    if !has_floating {
        room.last_x = 0;
        room.last_y = 0;
    }
    // Each new pane goes further down and right, until it would not fit.
    let cascade = |last: &mut i32, step: i32, size: i32, whole: i32| {
        let mut off = step;
        if *last != 0 {
            off = *last + step;
            if off + size + border > whole {
                off = step;
            }
        }
        *last = off;
        off
    };
    let xoff = match ox {
        None => cascade(&mut room.last_x, 4, sx, wsx),
        Some(v) => v as i32 + border,
    };
    let yoff = match oy {
        None => cascade(&mut room.last_y, 2, sy, wsy),
        Some(v) => v as i32 + border,
    };

    let fits = |v: i32| (PANE_MINIMUM as i32..=PANE_MAXIMUM as i32).contains(&v);
    if !fits(sx) {
        return Err("invalid width".to_string());
    }
    if !fits(sy) {
        return Err("invalid height".to_string());
    }
    Ok(Geometry { sx: sx as u32, sy: sy as u32, xoff, yoff })
}

/// How split-window splits a floating pane.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FloatingSplit {
    /// Beside it (-h), not below.
    pub horizontal: bool,
    /// Left of it or above it (-b).
    pub before: bool,
    /// As big as the window allows across (-f).
    pub full: bool,
}

/// Splits floating pane `old` in a window of `sx` by `sy`
/// (`layout_split_floating_cell`): the pane is moved inside the window
/// (3 columns and a line from its edges), and the new pane goes next to
/// it, the same size. When that does not fit, the two share the space
/// the old pane and the room on that side give. Returns the old pane's
/// new geometry and the new pane's.
pub fn split_geometry(
    mut old: Geometry,
    sx: u32,
    sy: u32,
    border: bool,
    how: FloatingSplit,
) -> Result<(Geometry, Geometry), String> {
    let (tborder, bborder) = (1i32, (sy as i32).wrapping_sub(1));
    let (lborder, rborder) = (3i32, (sx as i32).wrapping_sub(3));
    let border = i32::from(border);
    // C's u_int sizes added to int offsets: the sums wrap.
    let size = |v: u32| v as i32;

    // First, move the old pane in bounds.
    if lborder > old.xoff.wrapping_sub(border) {
        old.xoff = lborder + border;
    }
    if rborder < old.xoff.wrapping_add(size(old.sx)).wrapping_add(border) {
        old.xoff = rborder.wrapping_sub(size(old.sx)).wrapping_sub(border);
    }
    if tborder > old.yoff.wrapping_sub(border) {
        old.yoff = tborder + border;
    }
    if bborder < old.yoff.wrapping_add(size(old.sy)).wrapping_add(border) {
        old.yoff = bborder.wrapping_sub(size(old.sy)).wrapping_sub(border);
    }

    // Move the new pane to its ideal place.
    let mut new = old;
    let step_x = size(old.sx).wrapping_add(2 * border);
    let step_y = size(old.sy).wrapping_add(2 * border);
    match (how.horizontal, how.before) {
        (true, true) => new.xoff = new.xoff.wrapping_sub(step_x),
        (true, false) => new.xoff = new.xoff.wrapping_add(step_x),
        (false, true) => new.yoff = new.yoff.wrapping_sub(step_y),
        (false, false) => new.yoff = new.yoff.wrapping_add(step_y),
    }

    // A new pane out of bounds shares the space with the old one. The
    // space is the panes' insides, the 1 is for an odd space.
    if lborder > new.xoff.wrapping_sub(border) {
        let space = old.xoff.wrapping_add(size(old.sx)).wrapping_sub(lborder).wrapping_sub(3 * border) + 1;
        new.sx = (space / 2) as u32;
        old.sx = (space / 2) as u32;
        new.xoff = lborder + border;
        old.xoff = new.xoff.wrapping_add(size(new.sx)).wrapping_add(2 * border);
        if space % 2 == 0 {
            old.sx = old.sx.wrapping_sub(1);
        }
    } else if rborder < new.xoff.wrapping_add(size(new.sx)).wrapping_add(border) {
        let space = rborder.wrapping_sub(old.xoff).wrapping_sub(3 * border) + 1;
        new.sx = (space / 2) as u32;
        old.sx = (space / 2) as u32;
        new.xoff = old.xoff.wrapping_add(size(old.sx)).wrapping_add(2 * border);
        if space % 2 == 0 {
            new.sx = new.sx.wrapping_sub(1);
        }
    } else if tborder > new.yoff.wrapping_sub(border) {
        let space = size(old.sy).wrapping_add(old.yoff).wrapping_sub(tborder).wrapping_sub(3 * border) + 1;
        new.sy = (space / 2) as u32;
        old.sy = (space / 2) as u32;
        new.yoff = tborder + border;
        old.yoff = new.yoff.wrapping_add(size(new.sy)).wrapping_add(2 * border);
        if space % 2 == 0 {
            old.sy = old.sy.wrapping_sub(1);
        }
    } else if bborder < new.yoff.wrapping_add(size(new.sy)).wrapping_add(border) {
        let space = bborder.wrapping_sub(old.yoff).wrapping_sub(3 * border) + 1;
        new.sy = (space / 2) as u32;
        old.sy = (space / 2) as u32;
        new.yoff = old.yoff.wrapping_add(size(old.sy)).wrapping_add(2 * border);
        if space % 2 == 0 {
            new.sy = new.sy.wrapping_sub(1);
        }
    }

    // With -f the new pane takes all the room on its side.
    if how.full {
        if how.horizontal {
            new.yoff = tborder + border;
            new.sy = bborder.wrapping_sub(tborder).wrapping_sub(2 * border) as u32;
            if how.before {
                new.xoff = lborder + border;
                new.sx = old.xoff.wrapping_sub(new.xoff).wrapping_sub(2 * border) as u32;
            } else {
                new.sx = rborder.wrapping_sub(new.xoff).wrapping_sub(border) as u32;
            }
        } else {
            new.xoff = lborder + border;
            new.sx = rborder.wrapping_sub(lborder).wrapping_sub(2 * border) as u32;
            if how.before {
                new.yoff = tborder + border;
                new.sy = old.yoff.wrapping_sub(new.yoff).wrapping_sub(2 * border) as u32;
            } else {
                new.sy = bborder.wrapping_sub(new.yoff).wrapping_sub(border) as u32;
            }
        }
    }

    if new.sx < PANE_MINIMUM || new.sy < PANE_MINIMUM || old.sx < PANE_MINIMUM || old.sy < PANE_MINIMUM {
        return Err("no space for a new pane".to_string());
    }
    Ok((old, new))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room() -> FloatingRoom {
        FloatingRoom { sx: 80, sy: 24, border: true, last_x: 0, last_y: 0 }
    }

    fn g(xoff: i32, yoff: i32, sx: u32, sy: u32) -> Geometry {
        Geometry { sx, sy, xoff, yoff }
    }

    fn none(_: u8, _: i64, _: i64, _: i64) -> Result<Option<i64>, String> {
        Ok(None)
    }

    #[test]
    fn new_panes_cascade_down_and_right_until_they_do_not_fit() {
        let mut r = room();
        assert_eq!(args_geometry(&mut r, false, none), Ok(g(4, 2, 40, 6)));
        assert_eq!(args_geometry(&mut r, true, none), Ok(g(8, 4, 40, 6)));
        assert_eq!((r.last_x, r.last_y), (8, 4));
        // Without floating panes the cascade starts again.
        assert_eq!(args_geometry(&mut r, false, none), Ok(g(4, 2, 40, 6)));
        // Too far right: back to the start.
        r.last_x = 36;
        assert_eq!(args_geometry(&mut r, true, none), Ok(g(4, 4, 40, 6)));
    }

    #[test]
    fn sizes_count_the_border_and_offsets_skip_it() {
        let mut r = room();
        let v = |f: u8, min: i64, max: i64, cur: i64| {
            assert!(min <= max);
            Ok(match f {
                b'x' => Some(cur / 4),
                b'y' => Some(10),
                b'X' => Some(-3),
                b'Y' => Some(0),
                _ => None,
            })
        };
        assert_eq!(args_geometry(&mut r, false, v), Ok(g(-2, 1, 18, 8)));
        // Offsets given leave the cascade alone.
        assert_eq!((r.last_x, r.last_y), (0, 0));
        r.border = false;
        assert_eq!(args_geometry(&mut r, false, v), Ok(g(-3, 0, 20, 10)));
    }

    #[test]
    fn a_size_too_small_or_an_argument_refused_is_an_error() {
        let mut r = room();
        let one = |f: u8, _: i64, _: i64, _: i64| Ok((f == b'x').then_some(1));
        assert_eq!(args_geometry(&mut r, false, one), Err("invalid width".to_string()));
        // The cascade moved all the same, as in 3.8.
        assert_eq!(r.last_x, 4);
        let bad = |_: u8, _: i64, _: i64, _: i64| Err("too large".to_string());
        assert_eq!(args_geometry(&mut r, false, bad), Err("position too large".to_string()));
        let mut small = FloatingRoom { sx: 2, sy: 3, ..room() };
        assert_eq!(args_geometry(&mut small, false, none), Err("invalid height".to_string()));
    }

    #[test]
    fn a_split_puts_the_new_pane_next_to_the_old_one() {
        let below = FloatingSplit::default();
        assert_eq!(split_geometry(g(10, 3, 20, 5), 80, 24, true, below), Ok((g(10, 3, 20, 5), g(10, 10, 20, 5))));
        let right = FloatingSplit { horizontal: true, ..below };
        assert_eq!(split_geometry(g(10, 3, 20, 5), 80, 24, true, right), Ok((g(10, 3, 20, 5), g(32, 3, 20, 5))));
        // No room on the left: the two share the pane's space.
        let left = FloatingSplit { horizontal: true, before: true, ..below };
        assert_eq!(split_geometry(g(10, 3, 20, 5), 80, 24, true, left), Ok((g(18, 3, 12, 5), g(4, 3, 12, 5))));
        // No room below: the same.
        assert_eq!(split_geometry(g(10, 14, 20, 5), 80, 24, true, below), Ok((g(10, 14, 20, 3), g(10, 19, 20, 3))));
        // Moved inside first.
        assert_eq!(split_geometry(g(-5, 0, 20, 5), 80, 24, true, right), Ok((g(4, 2, 20, 5), g(26, 2, 20, 5))));
        // -f takes all of the window below.
        let full = FloatingSplit { full: true, ..below };
        assert_eq!(split_geometry(g(10, 3, 20, 5), 80, 24, true, full), Ok((g(10, 3, 20, 5), g(4, 10, 72, 12))));
        // Without room for both.
        assert_eq!(split_geometry(g(4, 2, 4, 2), 12, 6, true, below), Err("no space for a new pane".to_string()));
    }
}
