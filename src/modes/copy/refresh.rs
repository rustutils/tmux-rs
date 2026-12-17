//! Bringing copy mode up to date with its pane (3.8's refresh).
//!
//! The backing screen is a copy of the pane's screen made when the mode
//! started. refresh-now copies it again, and refresh-on does that every
//! 50 ms while the pane has output the mode has not shown and no
//! selection is made (the adapter runs the timer while
//! `refresh_active` is set). Where it can, the copy is brought up to date in
//! place from the pane grid's scroll counters (`sync_backing`), which
//! copies only what changed: the lines that went into the history and
//! the visible lines. Otherwise the whole screen is copied again. The
//! mode keeps its place counted from the top of the history, or follows
//! the output when its cursor was on the last row at the bottom.

#![forbid(unsafe_code)]

use tmux_grid::Grid;

use super::state::{CopyHost, CopyLook, CopyMode, CursorDrag, clone_screen};
use crate::screen::Screen;
use crate::screen::writer::WriterSink;

impl CopyMode {
    /// Whether the mode may be refreshed from its pane: not view mode,
    /// and not a view of another pane, which may go away and whose
    /// changes are not tracked here (`window_copy_refresh_allowed`).
    pub(crate) fn refresh_allowed(&self) -> bool {
        !self.viewmode && !self.other_source
    }

    /// Turns the refresh timer on where the mode may be refreshed
    /// (`window_copy_refresh_start`). The adapter runs the timer while
    /// `refresh_active` is set.
    pub(crate) fn refresh_start(&mut self) {
        if self.refresh_allowed() {
            self.refresh_active = true;
        }
    }

    /// Whether the timer refreshes now: not while a selection is made
    /// or dragged, which the refresh would move.
    pub(crate) fn refresh_may_run(&self) -> bool {
        self.screen.sel.is_none() && self.cursordrag == CursorDrag::None
    }

    /// Whether a refresh follows the output: the view is at the bottom
    /// and the cursor on the last row.
    pub(crate) fn refresh_follows(&self) -> bool {
        self.oy == 0 && self.cy == self.screen.grid.sy - 1
    }

    /// Remembers the source grid's scroll counters
    /// (`window_copy_sync_snapshot`), so the next refresh can tell what
    /// was added to the history and dropped from it since.
    pub(crate) fn sync_snapshot(&mut self, src: &Grid) {
        self.sync_counters = (src.scroll_added, src.scroll_collected, src.scroll_generation);
    }

    /// Brings the backing screen up to date with `src` in place
    /// (`window_copy_sync_backing`). Returns false when it cannot and
    /// the whole screen must be copied: another pane, another size, a
    /// cleared or reflowed history, or counters that do not add up.
    fn sync_backing(&mut self, src: &Screen) -> bool {
        if !self.refresh_allowed() {
            return false;
        }
        let (sg, dg) = (&src.grid, &self.backing.grid);
        let (sync_added, sync_collected, sync_generation) = self.sync_counters;

        // Lines only line up at the same size and generation.
        if sg.sx != dg.sx || sg.sy != dg.sy || sg.scroll_generation != sync_generation {
            return false;
        }
        // The counters wrap as C's do.
        let added = sg.scroll_added.wrapping_sub(sync_added);
        let collected = sg.scroll_collected.wrapping_sub(sync_collected);

        // Reject anything that does not balance: a counter that wrapped,
        // a history-limit change that collected past the snapshot, or
        // sums that do not give the new history size.
        let old_hsize = dg.hsize;
        if added > i32::MAX as u32
            || collected > i32::MAX as u32
            || collected > old_hsize
            || old_hsize + added - collected != sg.hsize
            || dg.linedata.len() != (old_hsize + dg.sy) as usize
        {
            return false;
        }

        self.backing.grid.sync_from(sg, added, collected);

        // Where the copy puts the backing screen's cursor.
        let sy = self.backing.grid.sy;
        if src.cy > sy - 1 {
            (self.backing.cx, self.backing.cy) = (0, sy - 1);
        } else {
            (self.backing.cx, self.backing.cy) = (src.cx, src.cy);
        }
        true
    }

    /// Brings the backing screen up to date with `src`, the pane's
    /// screen (`window_copy_do_refresh`). With `follow` the view goes to
    /// the bottom with the cursor on the last row. Otherwise it stays on
    /// the same line counted from the top of the history, or goes to the
    /// top when that line was dropped. The screen is written again
    /// without drawing it: the caller draws.
    pub(crate) fn do_refresh<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        src: &Screen,
        follow: bool,
    ) {
        let hsize = self.backing.grid.hsize;
        self.oy = self.oy.min(hsize);
        let oy_from_top = hsize - self.oy;

        if !self.sync_backing(src) {
            let (sx, sy) = (self.screen.grid.sx, self.screen.grid.sy);
            // The assignment drops the backing screen until now.
            self.backing = clone_screen(src, sx, sy, false, self.other_source).0;
        }

        let hsize = self.backing.grid.hsize;
        if follow {
            self.cy = self.screen.grid.sy - 1;
            self.cx = self.cursor_limit(hsize + self.cy, false, look.keys);
            self.oy = 0;
        } else if oy_from_top <= hsize {
            self.oy = hsize - oy_from_top;
        } else {
            self.cy = 0;
            self.oy = hsize;
        }

        self.sync_snapshot(&src.grid);
        self.size_changed(sink, look, host);
    }
}

#[cfg(test)]
mod tests {
    use super::super::state::testing::{TestHost, look, mode, rows};
    use super::*;
    use crate::keys::bindings::ModeKey;
    use crate::screen::writer::testing::Recorder;

    /// A pane's screen of `sx` by `sy` that has printed `lines`, with a
    /// history of up to 100 lines.
    fn pane(sx: u32, sy: u32, lines: &[&str]) -> Box<Screen> {
        let m = mode(sx, sy, lines);
        m.backing
    }

    /// Prints `lines` at the bottom of `pane`, scrolling as a pane does.
    fn print(pane: &mut Screen, lines: &[&str]) {
        let more = mode(pane.grid.sx, 1, lines);
        for y in 0..lines.len() as u32 {
            pane.grid.collect_history();
            pane.grid.scroll_history(8, 0);
            let bottom = pane.grid.hsize + pane.grid.sy - 1;
            pane.grid.duplicate_lines(bottom, &more.backing.grid, y, 1);
        }
    }

    /// Copy mode started on `pane`, as the adapter starts it.
    fn copy_mode_of(pane: &Screen) -> CopyMode {
        let (sx, sy) = (pane.grid.sx, pane.grid.sy);
        let (backing, _) = clone_screen(pane, sx, sy, false, false);
        let mut m = CopyMode::new(crate::screen::Screen::new(sx, sy, 0), backing, ModeKey::Vi);
        m.sync_snapshot(&pane.grid);
        // No position line, so the top row shows the text.
        m.hide_position = true;
        m
    }

    fn refresh(m: &mut CopyMode, pane: &Screen) {
        let follow = m.refresh_follows();
        let l = look(ModeKey::Vi);
        m.do_refresh(&mut Recorder::default(), &l, &TestHost::default(), pane, follow);
    }

    #[test]
    fn a_refresh_keeps_the_place_from_the_top() {
        let mut p = pane(10, 2, &["one", "two", "three", "four"]);
        let mut m = copy_mode_of(&p);
        // The top of the history shows.
        m.oy = m.backing.grid.hsize;
        print(&mut p, &["five", "six"]);
        refresh(&mut m, &p);
        assert_eq!(m.backing.grid.hsize, 4);
        assert_eq!(m.oy, 4);
        assert_eq!(rows(&m), ["one", "two"]);
    }

    #[test]
    fn a_refresh_at_the_bottom_follows() {
        let mut p = pane(10, 2, &["one", "two", "three"]);
        let mut m = copy_mode_of(&p);
        m.cy = 1;
        assert!(m.refresh_follows());
        print(&mut p, &["four", "five"]);
        refresh(&mut m, &p);
        assert_eq!((m.oy, m.cy), (0, 1));
        assert_eq!(rows(&m), ["four", "five"]);
        // The cursor is on the last character with vi keys.
        assert_eq!(m.cx, 3);
    }

    #[test]
    fn a_refresh_after_another_size_copies_again() {
        let mut p = pane(10, 2, &["one", "two", "three"]);
        let mut m = copy_mode_of(&p);
        // The pane's grid and the copy no longer line up.
        p.grid.scroll_generation += 1;
        print(&mut p, &["four"]);
        m.cy = 1;
        refresh(&mut m, &p);
        assert_eq!(rows(&m), ["three", "four"]);
        assert_eq!(m.sync_counters.2, p.grid.scroll_generation);
    }

    #[test]
    fn view_mode_and_another_pane_are_not_refreshed() {
        let p = pane(10, 2, &["one"]);
        let mut m = copy_mode_of(&p);
        assert!(m.refresh_allowed());
        m.other_source = true;
        assert!(!m.refresh_allowed());
        m.other_source = false;
        m.viewmode = true;
        assert!(!m.refresh_allowed());
    }
}
