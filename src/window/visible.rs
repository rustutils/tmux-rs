//! What of a pane can be seen: tmux 3.8's window-visible.c as safe code.
//!
//! A pane may be covered by panes above it in its window (floating
//! panes, with their borders and scrollbars), and anything on a client
//! may be covered by an overlay (a popup). Code that draws asks for a
//! line, or a stretch of one, and gets back the ranges of columns that
//! nothing covers ([`VisibleRanges`]). It then draws only those.
//!
//! [`WindowGeometry`] is what the question needs to know about a
//! window: its size and the rectangle of every pane, from the top one
//! down. It is a plain value that the adapter fills from a window, so
//! the functions here need no pane and no window. It also answers
//! which pane is at a place in the window (`window_get_active_at`).
//! Until panes float (ENG-152), no pane covers another and every
//! answer is the whole stretch, cut to the window.

#![forbid(unsafe_code)]

/// A stretch of a line that can be seen: `nx` columns from column `px`.
/// A range of no columns is left in place where one was covered, as in C.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct VisibleRange {
    /// The first column.
    pub px: u32,
    /// How many columns.
    pub nx: u32,
}

/// How many ranges a list holds without the heap: a line cut by one
/// popup has two, and more than four need several floating panes.
const INLINE: usize = 4;

/// The parts of a line that nothing covers, from left to right. A list
/// is cheap to make: up to four ranges live in it, only more go to the
/// heap. So code that draws makes one where it needs it.
#[derive(Clone, Debug, Default)]
pub struct VisibleRanges {
    /// How many of `inline` are used, when `spill` is empty.
    len: usize,
    inline: [VisibleRange; INLINE],
    /// All ranges, once there are more than fit in `inline`.
    spill: Vec<VisibleRange>,
}

impl PartialEq for VisibleRanges {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl Eq for VisibleRanges {}

impl VisibleRanges {
    /// No ranges: nothing can be seen.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every range, also those of no columns.
    fn as_slice(&self) -> &[VisibleRange] {
        if self.spill.is_empty() {
            &self.inline[..self.len]
        } else {
            &self.spill
        }
    }

    fn as_mut_slice(&mut self) -> &mut [VisibleRange] {
        if self.spill.is_empty() {
            &mut self.inline[..self.len]
        } else {
            &mut self.spill
        }
    }

    /// Puts `range` at place `at`, moving the ranges from there on.
    fn insert(&mut self, at: usize, range: VisibleRange) {
        if self.spill.is_empty() && self.len < INLINE {
            self.inline.copy_within(at..self.len, at + 1);
            self.inline[at] = range;
            self.len += 1;
            return;
        }
        if self.spill.is_empty() {
            self.spill.extend_from_slice(&self.inline[..self.len]);
        }
        self.spill.insert(at, range);
    }

    #[inline]
    fn push(&mut self, range: VisibleRange) {
        if self.spill.is_empty() && self.len < INLINE {
            self.inline[self.len] = range;
            self.len += 1;
        } else {
            self.insert(self.as_slice().len(), range);
        }
    }

    /// Makes the list one range of `nx` columns from `px`. The code
    /// that draws a line asks for every cell when nothing covers the
    /// client, so this is two stores.
    #[inline]
    pub fn set_whole(&mut self, px: u32, nx: u32) {
        self.spill.clear();
        self.inline[0] = VisibleRange { px, nx };
        self.len = 1;
    }

    /// Makes the list empty.
    #[inline]
    pub fn clear(&mut self) {
        self.len = 0;
        self.spill.clear();
    }

    /// The ranges that have columns, from left to right.
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = VisibleRange> + '_ {
        self.as_slice().iter().copied().filter(|r| r.nx != 0)
    }

    /// How many columns can be seen in all. None when this is 0
    /// (`server_client_ranges_is_empty`).
    #[inline]
    pub fn columns(&self) -> u32 {
        self.as_slice().iter().map(|r| r.nx).sum()
    }

    /// Whether column `px` can be seen (`window_position_is_visible`).
    pub fn contains(&self, px: u32) -> bool {
        self.as_slice()
            .iter()
            .any(|r| r.nx != 0 && px >= r.px && px - r.px < r.nx)
    }

    /// The parts of the stretch of `nx` columns from `px` on row `py`
    /// that an overlay of `sx` by `sy` at `x`, `y` leaves to be seen
    /// (`server_client_overlay_range`): all of it on a row the overlay
    /// does not reach, else what is left and right of the overlay.
    pub fn set_around_overlay(
        &mut self,
        (x, y, sx, sy): (u32, u32, u32, u32),
        px: u32,
        py: u32,
        nx: u32,
    ) {
        // Trivial case of no overlap in the y direction. An overlay of
        // no rows wraps in C and covers nothing here.
        if py < y || py > y.wrapping_add(sy).wrapping_sub(1) {
            self.set_whole(px, nx);
            return;
        }
        self.clear();

        // Visible bit to the left of the popup.
        self.push(if px < x {
            VisibleRange {
                px,
                nx: (x - px).min(nx),
            }
        } else {
            VisibleRange::default()
        });

        // Visible bit to the right of the popup.
        let ox = (x + sx).max(px);
        let onx = px + nx;
        self.push(if onx > ox {
            VisibleRange {
                px: ox,
                nx: onx - ox,
            }
        } else {
            VisibleRange::default()
        });
    }

}

/// A pane as the visible ranges see it: where it is in its window and
/// what it keeps around itself.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PaneRect {
    /// The pane's number, to find it in the window.
    pub id: u32,
    /// Column of the pane's left edge. A floating pane may start left of
    /// its window.
    pub xoff: i32,
    /// Row of the pane's top edge.
    pub yoff: i32,
    /// Width.
    pub sx: u32,
    /// Height.
    pub sy: u32,
    /// Whether the pane floats above the tiled ones.
    pub floating: bool,
    /// A floating pane drawn without a border.
    pub no_border: bool,
    /// Whether the pane is shown at all. With a zoomed window only the
    /// zoomed pane is.
    pub visible: bool,
    /// The columns the pane keeps for its scrollbar and the padding next
    /// to it, 0 without one.
    pub scrollbar: u32,
}

impl PaneRect {
    /// The pane's place and size with its scrollbar
    /// (`window_pane_full_size_offset`).
    fn full_size(&self, scrollbars_left: bool) -> (i32, i32, u32, u32) {
        let xoff = if scrollbars_left { self.xoff - self.scrollbar as i32 } else { self.xoff };
        (xoff, self.yoff, self.sx + self.scrollbar, self.sy)
    }

    /// Whether the pane covers `x`, `y` (`window_pane_contains`): a
    /// tiled pane up to and with the border on its right and below it,
    /// a floating one with the border all round unless it has none.
    fn contains(&self, x: u32, y: u32, scrollbars_left: bool) -> bool {
        if !self.visible {
            return false;
        }
        let (xoff, yoff, sx, sy) = self.full_size(scrollbars_left);
        // C compares the start signed and the end mostly unsigned.
        let past = |v: u32, off: i32, size: u32| v > (off as u32).wrapping_add(size);
        let (xi, yi) = (x as i32, y as i32);
        if !self.floating {
            !(xi < xoff || past(x, xoff, sx) || yi < yoff || past(y, yoff, sy))
        } else if self.no_border {
            !(xi < xoff || xi >= xoff + sx as i32 || yi < yoff || yi >= yoff + sy as i32)
        } else {
            !(xi < xoff - 1 || past(x, xoff, sx) || yi < yoff - 1 || past(y, yoff, sy))
        }
    }

    /// A tiled pane that is shown, without a scrollbar.
    pub fn tiled(id: u32, xoff: i32, yoff: i32, sx: u32, sy: u32) -> Self {
        Self {
            id,
            xoff,
            yoff,
            sx,
            sy,
            floating: false,
            no_border: false,
            visible: true,
            scrollbar: 0,
        }
    }
}

/// Where a pane is in its window, for code that turns the pane's
/// columns and rows into the window's.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PaneFrame {
    /// Column of the pane's left edge in the window.
    pub xoff: i32,
    /// Row of the pane's top edge in the window.
    pub yoff: i32,
    /// The window's width.
    pub wsx: u32,
    /// The window's height.
    pub wsy: u32,
}

/// A window as the visible ranges see it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WindowGeometry {
    /// The window's width.
    pub sx: u32,
    /// The window's height.
    pub sy: u32,
    /// Whether scrollbars are on the left of their panes.
    pub scrollbars_left: bool,
    /// The panes from the top one down (3.8's z order list).
    pub panes: Vec<PaneRect>,
}

impl WindowGeometry {
    /// The pane at `x`, `y` when pane `modal` is modal: only it, where it
    /// covers the place (`window_get_active_at` with `w->modal`).
    pub fn modal_at(&self, modal: u32, x: u32, y: u32) -> Option<u32> {
        let wp = self.panes.iter().find(|wp| wp.id == modal)?;
        wp.contains(x, y, self.scrollbars_left).then_some(modal)
    }

    /// The pane at `x`, `y` of the window, with its borders, `status`
    /// the window's pane-border-status (`window_get_active_at`). Floating
    /// panes are above the tiled ones and their status lines, so they
    /// come first. With the status lines at the top, a pane's status
    /// line counts before the bottom border of the pane above it. With a
    /// modal pane, see [`Self::modal_at`] instead.
    pub fn active_at(&self, x: u32, y: u32, status: crate::window::border::PaneStatus) -> Option<u32> {
        let left = self.scrollbars_left;
        if let Some(wp) = self.panes.iter().find(|wp| wp.floating && wp.contains(x, y, left)) {
            return Some(wp.id);
        }

        let past = |v: u32, off: i32, size: u32| v > (off as u32).wrapping_add(size);
        let (xi, yi) = (x as i32, y as i32);
        let top = status == crate::window::border::PaneStatus::Top;
        if top {
            // A pane's own status line first.
            for wp in &self.panes {
                if !wp.visible || wp.floating {
                    continue;
                }
                let (xoff, yoff, sx, _) = wp.full_size(left);
                if xi < xoff || past(x, xoff, sx) {
                    continue;
                }
                if yi == yoff - 1 {
                    return Some(wp.id);
                }
            }
        }

        for wp in &self.panes {
            if !wp.visible {
                continue;
            }
            if wp.floating {
                if wp.contains(x, y, left) {
                    return Some(wp.id);
                }
                continue;
            }
            // Tiled: to and with the border on the right and below, and
            // with the status line above when it is at the top.
            let (xoff, yoff, sx, sy) = wp.full_size(left);
            if xi < xoff || past(x, xoff, sx) {
                continue;
            }
            let start = if top { yoff - 1 } else { yoff };
            if yi < start || past(y, yoff, sy) {
                continue;
            }
            return Some(wp.id);
        }
        None
    }

    /// Where pane `id` is in the list.
    fn position(&self, id: u32) -> Option<usize> {
        self.panes.iter().position(|p| p.id == id)
    }

    /// Fills `r` with the parts of the line of `width` columns from
    /// `px`, `py` (window coordinates) that pane `base` can draw on:
    /// what lies in the window and is not covered by a pane above it
    /// (`window_visible_ranges`). Without a pane (`base` None, a popup's
    /// or a mode's screen) the whole stretch can be seen.
    pub fn visible_ranges(
        &self,
        base: Option<u32>,
        mut px: i32,
        py: i32,
        mut width: u32,
        r: &mut VisibleRanges,
    ) {
        r.clear();
        if py < 0 || width == 0 {
            return;
        }
        if px < 0 {
            if px.unsigned_abs() >= width {
                return;
            }
            width -= px.unsigned_abs();
            px = 0;
        }
        let (px, py) = (px as u32, py as u32);

        let Some(base) = base else {
            r.set_whole(px, width);
            return;
        };
        if py >= self.sy || px >= self.sx {
            return;
        }
        if width > self.sx - px {
            width = self.sx - px;
        }

        // Start with the entire width of the range.
        r.set_whole(px, width);

        // The panes above the base pane take away what they cover.
        let above = self.position(base).unwrap_or(0);
        for wp in self.panes[..above].iter().rev() {
            self.cut(wp, py as i32, r);
        }
    }

    /// Takes the columns pane `wp` covers on row `py` out of `r`.
    fn cut(&self, wp: &PaneRect, py: i32, r: &mut VisibleRanges) {
        let no_border = wp.floating && wp.no_border;
        let (tb, bb) = if no_border {
            (wp.yoff, wp.yoff + wp.sy as i32 - 1)
        } else {
            (
                if wp.yoff > 0 { wp.yoff - 1 } else { 0 },
                wp.yoff + wp.sy as i32,
            )
        };
        if !wp.visible || py < tb || py > bb {
            return;
        }
        // The border rows of a tiled pane cover nothing.
        if !wp.floating && (py == tb || py == bb) {
            return;
        }

        let sb_w = wp.scrollbar as i32;
        let sb_left = sb_w != 0 && self.scrollbars_left;
        let wsx = self.sx as i32;

        // The pane's left and right edge with its border and scrollbar.
        let mut lb;
        let mut rb;
        if no_border {
            lb = wp.xoff;
            rb = wp.xoff + wp.sx as i32 - 1;
        } else if sb_left {
            lb = if wp.xoff > sb_w {
                wp.xoff - 1 - sb_w
            } else {
                0
            };
            rb = wp.xoff + wp.sx as i32;
        } else {
            lb = if wp.xoff > 0 { wp.xoff - 1 } else { 0 };
            rb = wp.xoff + wp.sx as i32 + sb_w;
        }
        if lb < 0 {
            lb = 0;
        }
        if rb < 0 {
            return;
        }
        if (no_border && rb >= wsx) || (!no_border && rb > wsx) {
            rb = wsx - 1;
        }
        if lb > rb {
            return;
        }

        let mut i = 0;
        while i < r.as_slice().len() {
            let ri = r.as_slice()[i];
            if ri.nx == 0 {
                i += 1;
                continue;
            }
            let sx = ri.px as i32;
            let ex = sx + ri.nx as i32 - 1;
            if lb > sx && lb <= ex && rb > ex {
                // The pane's left edge is inside the range and the pane
                // covers the rest of it: the range ends at the edge.
                r.as_mut_slice()[i].nx = (lb - sx) as u32;
            } else if rb >= sx && rb <= ex && lb <= sx {
                // The pane's right edge is inside the range and the pane
                // covers its start: the range starts after the edge.
                r.as_mut_slice()[i].nx = (ex - rb) as u32;
                r.as_mut_slice()[i].px = (rb + 1) as u32;
            } else if lb > sx && rb <= ex {
                // The pane is inside the range: two ranges, left and
                // right of it.
                r.as_mut_slice()[i].nx = (lb - sx) as u32;
                r.insert(
                    i + 1,
                    VisibleRange {
                        px: (rb + 1) as u32,
                        nx: (ex - rb) as u32,
                    },
                );
            } else if lb <= sx && rb > ex {
                // The pane covers the whole range.
                r.as_mut_slice()[i].nx = 0;
            }
            // Otherwise the pane does not touch the range.
            i += 1;
        }
    }

    /// Where pane `id` is in the window.
    pub fn frame(&self, id: u32) -> Option<PaneFrame> {
        let wp = &self.panes[self.position(id)?];
        Some(PaneFrame {
            xoff: wp.xoff,
            yoff: wp.yoff,
            wsx: self.sx,
            wsy: self.sy,
        })
    }

    /// Whether pane `id` cannot be drawn with terminal operations that
    /// take a whole region: it reaches outside its window, or a floating
    /// pane above it overlaps it (`screen_write_pane_is_obscured`).
    pub fn pane_is_obscured(&self, id: u32) -> bool {
        let Some(pos) = self.position(id) else {
            return false;
        };
        let wp = &self.panes[pos];
        if wp.xoff < 0
            || wp.yoff < 0
            || wp.xoff as i64 + i64::from(wp.sx) > i64::from(self.sx)
            || wp.yoff as i64 + i64::from(wp.sy) > i64::from(self.sy)
        {
            return true;
        }
        self.panes[..pos]
            .iter()
            .any(|fwp| floating_overlaps(fwp, wp))
    }
}

/// Whether floating pane `fwp`, with its border, overlaps pane `wp`
/// (`window_pane_floating_overlaps`).
fn floating_overlaps(fwp: &PaneRect, wp: &PaneRect) -> bool {
    if !fwp.floating {
        return false;
    }
    let border = i32::from(!fwp.no_border);
    if fwp.xoff - border >= wp.xoff + wp.sx as i32 || fwp.xoff + fwp.sx as i32 + border <= wp.xoff
    {
        return false;
    }
    if fwp.yoff - border >= wp.yoff + wp.sy as i32 || fwp.yoff + fwp.sy as i32 + border <= wp.yoff
    {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A floating pane with a border.
    fn floating(id: u32, xoff: i32, yoff: i32, sx: u32, sy: u32) -> PaneRect {
        PaneRect {
            id,
            xoff,
            yoff,
            sx,
            sy,
            floating: true,
            no_border: false,
            visible: true,
            scrollbar: 0,
        }
    }

    /// An 80 by 24 window with pane 0 over all of it and `above` on top,
    /// the first of them topmost.
    fn window(above: &[PaneRect]) -> WindowGeometry {
        let mut panes = above.to_vec();
        panes.push(PaneRect::tiled(0, 0, 0, 80, 24));
        WindowGeometry {
            sx: 80,
            sy: 24,
            scrollbars_left: false,
            panes,
        }
    }

    #[test]
    fn with_a_modal_pane_only_it_is_anywhere() {
        let w = WindowGeometry {
            sx: 80,
            sy: 24,
            scrollbars_left: false,
            panes: vec![floating(2, 10, 3, 20, 5), floating(1, 40, 3, 20, 5), PaneRect::tiled(0, 0, 0, 80, 24)],
        };
        // With its border, and nothing outside it.
        assert_eq!(w.modal_at(1, 39, 2), Some(1));
        assert_eq!(w.modal_at(1, 45, 5), Some(1));
        assert_eq!(w.modal_at(1, 15, 5), None);
        assert_eq!(w.modal_at(1, 70, 20), None);
        // A modal pane that is not there is nowhere.
        assert_eq!(w.modal_at(9, 15, 5), None);
    }

    #[test]
    fn the_pane_at_a_place_is_the_top_one() {
        let top = crate::window::border::PaneStatus::Top;
        let off = crate::window::border::PaneStatus::Off;
        // Two tiled panes above each other, the border at row 12.
        let mut w = WindowGeometry {
            sx: 80,
            sy: 24,
            scrollbars_left: false,
            panes: vec![PaneRect::tiled(0, 0, 0, 80, 12), PaneRect::tiled(1, 0, 13, 80, 11)],
        };
        assert_eq!(w.active_at(5, 5, off), Some(0));
        // The border below a pane is the pane's.
        assert_eq!(w.active_at(5, 12, off), Some(0));
        assert_eq!(w.active_at(5, 13, off), Some(1));
        // With the status lines at the top, the line above pane 1 is
        // its status line, before pane 0's border.
        w.panes[1].yoff = 14;
        w.panes[1].sy = 10;
        w.panes[0].yoff = 1;
        w.panes[0].sy = 11;
        assert_eq!(w.active_at(5, 13, top), Some(1));
        assert_eq!(w.active_at(5, 0, top), Some(0));
        // Without them the line is nobody's in this geometry.
        assert_eq!(w.active_at(5, 13, off), None);

        // A floating pane on top takes its border too, even over a status
        // line.
        w.panes.insert(0, floating(2, 10, 3, 20, 5));
        assert_eq!(w.active_at(9, 2, top), Some(2));
        assert_eq!(w.active_at(30, 8, top), Some(2));
        assert_eq!(w.active_at(31, 8, top), Some(0));
        assert_eq!(w.active_at(8, 2, top), Some(0));
        // Without a border only its inside.
        w.panes[0].no_border = true;
        assert_eq!(w.active_at(9, 2, top), Some(0));
        assert_eq!(w.active_at(10, 3, top), Some(2));
        assert_eq!(w.active_at(29, 7, top), Some(2));
        assert_eq!(w.active_at(30, 7, top), Some(0));
        // A pane that is not shown is not found.
        w.panes[0].visible = false;
        assert_eq!(w.active_at(10, 3, top), Some(0));
        // Outside every pane.
        assert_eq!(w.active_at(100, 3, top), None);
    }

    /// The ranges pane 0 can draw on in a line, as (start, length).
    fn ranges(w: &WindowGeometry, px: i32, py: i32, width: u32) -> Vec<(u32, u32)> {
        let mut r = VisibleRanges::new();
        w.visible_ranges(Some(0), px, py, width, &mut r);
        r.iter().map(|r| (r.px, r.nx)).collect()
    }

    #[test]
    fn a_line_nothing_covers_is_one_range() {
        let w = window(&[]);
        assert_eq!(ranges(&w, 0, 0, 80), [(0, 80)]);
        assert_eq!(ranges(&w, 10, 5, 20), [(10, 20)]);
    }

    #[test]
    fn a_line_is_cut_to_the_window() {
        let w = window(&[]);
        assert_eq!(ranges(&w, 70, 0, 30), [(70, 10)]);
        assert_eq!(ranges(&w, -5, 0, 20), [(0, 15)]);
        assert_eq!(ranges(&w, -20, 0, 20), []);
        assert_eq!(ranges(&w, 0, -1, 80), []);
        assert_eq!(ranges(&w, 0, 24, 80), []);
        assert_eq!(ranges(&w, 80, 0, 5), []);
        assert_eq!(ranges(&w, 0, 0, 0), []);
    }

    #[test]
    fn a_screen_without_a_pane_sees_the_whole_stretch() {
        let w = window(&[floating(1, 10, 5, 20, 5)]);
        let mut r = VisibleRanges::new();
        w.visible_ranges(None, 3, 7, 200, &mut r);
        assert_eq!(r.iter().collect::<Vec<_>>(), [VisibleRange { px: 3, nx: 200 }]);
        w.visible_ranges(None, -3, 7, 10, &mut r);
        assert_eq!(r.iter().collect::<Vec<_>>(), [VisibleRange { px: 0, nx: 7 }]);
    }

    #[test]
    fn a_floating_pane_splits_the_line_with_its_border() {
        // The pane is at columns 10 to 29 and rows 5 to 9, its border
        // one cell around that.
        let w = window(&[floating(1, 10, 5, 20, 5)]);
        assert_eq!(ranges(&w, 0, 7, 80), [(0, 9), (31, 49)]);
        // The border rows are covered too, the rows beyond are not.
        assert_eq!(ranges(&w, 0, 4, 80), [(0, 9), (31, 49)]);
        assert_eq!(ranges(&w, 0, 10, 80), [(0, 9), (31, 49)]);
        assert_eq!(ranges(&w, 0, 3, 80), [(0, 80)]);
        assert_eq!(ranges(&w, 0, 11, 80), [(0, 80)]);
    }

    #[test]
    fn a_floating_pane_without_a_border_covers_only_itself() {
        let mut pane = floating(1, 10, 5, 20, 5);
        pane.no_border = true;
        let w = window(&[pane]);
        assert_eq!(ranges(&w, 0, 7, 80), [(0, 10), (30, 50)]);
        assert_eq!(ranges(&w, 0, 4, 80), [(0, 80)]);
        assert_eq!(ranges(&w, 0, 9, 80), [(0, 10), (30, 50)]);
        assert_eq!(ranges(&w, 0, 10, 80), [(0, 80)]);
    }

    #[test]
    fn a_stretch_is_cut_at_the_side_the_pane_covers() {
        let w = window(&[floating(1, 10, 5, 20, 5)]);
        // The pane covers the end of the stretch.
        assert_eq!(ranges(&w, 0, 7, 20), [(0, 9)]);
        // The pane covers the start of the stretch.
        assert_eq!(ranges(&w, 20, 7, 30), [(31, 19)]);
        // The pane covers all of it.
        assert_eq!(ranges(&w, 12, 7, 10), []);
        // The stretch ends before the pane.
        assert_eq!(ranges(&w, 0, 7, 9), [(0, 9)]);
    }

    #[test]
    fn several_panes_cut_one_after_the_other() {
        let w = window(&[floating(2, 40, 5, 10, 5), floating(1, 10, 5, 20, 5)]);
        assert_eq!(ranges(&w, 0, 7, 80), [(0, 9), (31, 8), (51, 29)]);
        // Two panes that overlap each other cover one stretch.
        let w = window(&[floating(2, 20, 5, 20, 5), floating(1, 10, 5, 20, 5)]);
        assert_eq!(ranges(&w, 0, 7, 80), [(0, 9), (41, 39)]);
    }

    #[test]
    fn only_panes_above_cover() {
        // Pane 1 floats below pane 0 in the list, so it covers nothing
        // of pane 0.
        let mut w = window(&[]);
        w.panes.push(floating(1, 10, 5, 20, 5));
        assert_eq!(ranges(&w, 0, 7, 80), [(0, 80)]);
        // And pane 0 covers pane 1 where a tiled pane lies: not on its
        // own border rows.
        let mut r = VisibleRanges::new();
        w.visible_ranges(Some(1), 10, 7, 20, &mut r);
        assert_eq!(r.columns(), 0);
    }

    #[test]
    fn a_pane_that_is_not_shown_covers_nothing() {
        let mut pane = floating(1, 10, 5, 20, 5);
        pane.visible = false;
        assert_eq!(ranges(&window(&[pane]), 0, 7, 80), [(0, 80)]);
    }

    #[test]
    fn tiled_panes_side_by_side_do_not_cut_each_other() {
        // Pane 1 on the left, a border at column 40, pane 0 on the
        // right. Each sees its own columns whole, whatever the order.
        for order in [[1, 0], [0, 1]] {
            let rect = |id| {
                if id == 1 {
                    PaneRect::tiled(1, 0, 0, 40, 24)
                } else {
                    PaneRect::tiled(0, 41, 0, 39, 24)
                }
            };
            let w = WindowGeometry {
                sx: 80,
                sy: 24,
                scrollbars_left: false,
                panes: order.map(rect).to_vec(),
            };
            let mut r = VisibleRanges::new();
            w.visible_ranges(Some(0), 41, 3, 39, &mut r);
            assert_eq!(r.iter().collect::<Vec<_>>(), [VisibleRange { px: 41, nx: 39 }]);
            w.visible_ranges(Some(1), 0, 3, 40, &mut r);
            assert_eq!(r.iter().collect::<Vec<_>>(), [VisibleRange { px: 0, nx: 40 }]);
        }
    }

    #[test]
    fn a_pane_at_the_edges_of_the_window() {
        // Left of the window and above it (upstream fixed an overflow in
        // x and y here).
        let w = window(&[floating(1, -5, -2, 20, 5)]);
        assert_eq!(ranges(&w, 0, 0, 80), [(16, 64)]);
        assert_eq!(ranges(&w, 0, 3, 80), [(16, 64)]);
        assert_eq!(ranges(&w, 0, 4, 80), [(0, 80)]);
        // Wholly left of the window.
        let w = window(&[floating(1, -30, 5, 20, 5)]);
        assert_eq!(ranges(&w, 0, 7, 80), [(0, 80)]);
        // Reaching past the right edge.
        let w = window(&[floating(1, 70, 5, 20, 5)]);
        assert_eq!(ranges(&w, 0, 7, 80), [(0, 69)]);
        // Wholly right of the window (upstream fixed an endless loop
        // with the borders the wrong way round here).
        let w = window(&[floating(1, 90, 5, 20, 5)]);
        assert_eq!(ranges(&w, 0, 7, 80), [(0, 80)]);
    }

    #[test]
    fn a_scrollbar_is_part_of_what_a_pane_covers() {
        let mut pane = floating(1, 10, 5, 20, 5);
        pane.scrollbar = 2;
        let mut w = window(&[pane]);
        assert_eq!(ranges(&w, 0, 7, 80), [(0, 9), (33, 47)]);
        w.scrollbars_left = true;
        assert_eq!(ranges(&w, 0, 7, 80), [(0, 7), (31, 49)]);
    }

    #[test]
    fn a_pane_is_obscured_by_a_floating_pane_above_or_by_the_window_edge() {
        let w = window(&[]);
        assert!(!w.pane_is_obscured(0));
        let w = window(&[floating(1, 10, 5, 20, 5)]);
        assert!(w.pane_is_obscured(0));
        // The floating pane itself has nothing above it.
        assert!(!w.pane_is_obscured(1));
        // A floating pane below does not count, and neither does a
        // tiled pane above.
        let mut w = window(&[PaneRect::tiled(2, 0, 0, 10, 10)]);
        w.panes.push(floating(1, 10, 5, 20, 5));
        assert!(!w.pane_is_obscured(0));

        // A floating pane next to another: its border may lie on the
        // other's last column, not beside it.
        let w = window(&[floating(2, 30, 5, 10, 5), floating(1, 10, 5, 20, 5)]);
        assert!(w.pane_is_obscured(1));
        let w = window(&[floating(2, 31, 5, 10, 5), floating(1, 10, 5, 20, 5)]);
        assert!(!w.pane_is_obscured(1));

        // A pane that reaches outside the window.
        for pane in [
            floating(1, -1, 5, 20, 5),
            floating(1, 5, -1, 20, 5),
            floating(1, 70, 5, 20, 5),
            floating(1, 5, 22, 20, 5),
        ] {
            assert!(window(&[pane]).pane_is_obscured(1), "{pane:?}");
        }
        assert!(!w.pane_is_obscured(99), "a pane that is not in the window");
    }

    #[test]
    fn more_ranges_than_fit_inline_are_kept() {
        // Five panes in a row cut the line into six ranges.
        let panes: Vec<PaneRect> = (0..5).map(|i| floating(i + 1, 5 + i as i32 * 12, 5, 4, 3)).collect();
        let w = window(&panes);
        assert_eq!(
            ranges(&w, 0, 6, 80),
            [(0, 4), (10, 6), (22, 6), (34, 6), (46, 6), (58, 22)]
        );
        let mut a = VisibleRanges::new();
        let mut b = VisibleRanges::new();
        w.visible_ranges(Some(0), 0, 6, 80, &mut a);
        w.visible_ranges(Some(0), 0, 6, 80, &mut b);
        assert_eq!(a, b);
        assert_eq!(a.columns(), 50);
        // Used again for a line nothing covers.
        w.visible_ranges(Some(0), 0, 0, 80, &mut a);
        assert_eq!(a.iter().collect::<Vec<_>>(), [VisibleRange { px: 0, nx: 80 }]);
        assert_ne!(a, b);
    }

    #[test]
    fn a_position_is_visible_inside_a_range_that_has_columns() {
        let w = window(&[floating(1, 10, 5, 20, 5)]);
        let mut r = VisibleRanges::new();
        w.visible_ranges(Some(0), 0, 7, 80, &mut r);
        assert!(r.contains(0) && r.contains(8) && r.contains(31) && r.contains(79));
        assert!(!r.contains(9) && !r.contains(30) && !r.contains(80));
        assert_ne!(r.columns(), 0);
        w.visible_ranges(Some(0), 12, 7, 10, &mut r);
        assert!(r.columns() == 0 && !r.contains(12));
    }

    #[test]
    fn an_overlay_leaves_what_is_left_and_right_of_it() {
        let overlay = (20, 5, 30, 8);
        let around = |px, py, nx| {
            let mut r = VisibleRanges::new();
            r.set_around_overlay(overlay, px, py, nx);
            r.iter().map(|r| (r.px, r.nx)).collect::<Vec<_>>()
        };
        // Rows the overlay does not reach.
        assert_eq!(around(0, 4, 80), [(0, 80)]);
        assert_eq!(around(0, 13, 80), [(0, 80)]);
        // Rows it covers.
        assert_eq!(around(0, 5, 80), [(0, 20), (50, 30)]);
        assert_eq!(around(0, 12, 80), [(0, 20), (50, 30)]);
        assert_eq!(around(10, 8, 5), [(10, 5)]);
        assert_eq!(around(10, 8, 20), [(10, 10)]);
        assert_eq!(around(25, 8, 10), []);
        assert_eq!(around(40, 8, 30), [(50, 20)]);
        assert_eq!(around(60, 8, 10), [(60, 10)]);
    }
}
