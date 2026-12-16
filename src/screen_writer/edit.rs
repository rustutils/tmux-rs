//! Writer operations that edit the screen in place: inserting and
//! deleting characters and lines, scrolling down, the scroll region,
//! modes, the alternate screen, the alignment test and a reset.

use tmux_grid::{GRID_DEFAULT_CELL, GridCell};
use tmux_utf8::Utf8Data;

#[cfg(feature = "sixel")]
use super::ImageOp;
use super::{ScreenWriter, TtyCmd, WriterSink};
use crate::screen::ModeFlag;

impl<S: WriterSink> ScreenWriter<'_, S> {
    /// Limits a count of cells from the cursor to the rest of the line.
    /// None when there is nothing to do: no cells left, or the cursor
    /// past the last column (a pending wrap).
    fn cells_from_cursor(&self, mut nx: u32) -> Option<u32> {
        let sx = self.sx();
        if nx == 0 {
            nx = 1;
        }
        nx = nx.min(sx - self.s.cx);
        if nx == 0 || self.s.cx > sx - 1 {
            return None;
        }
        Some(nx)
    }

    /// Inserts `nx` blank cells at the cursor (ICH).
    pub fn insert_character(&mut self, nx: u32, bg: u32) {
        let Some(nx) = self.cells_from_cursor(nx) else {
            return;
        };

        #[cfg(feature = "sixel")]
        self.image(ImageOp::CheckLine {
            py: self.s.cy,
            ny: 1,
        });

        let pos = self.init_ctx(false);
        self.s.grid.view_insert_cells(self.s.cx, self.s.cy, nx, bg);

        self.collect_flush(false, "screen_write_insertcharacter");
        if self.should_draw_line(self.s.cy) {
            self.write_or_redraw(&pos, TtyCmd::InsertCharacter { bg, n: nx }, Some(self.s.cy));
        }
    }

    /// Deletes `nx` cells at the cursor (DCH).
    pub fn delete_character(&mut self, nx: u32, bg: u32) {
        let Some(nx) = self.cells_from_cursor(nx) else {
            return;
        };

        #[cfg(feature = "sixel")]
        self.image(ImageOp::CheckLine {
            py: self.s.cy,
            ny: 1,
        });

        let pos = self.init_ctx(false);
        self.s.grid.view_delete_cells(self.s.cx, self.s.cy, nx, bg);

        self.collect_flush(false, "screen_write_deletecharacter");
        if self.should_draw_line(self.s.cy) {
            self.write_or_redraw(&pos, TtyCmd::DeleteCharacter { bg, n: nx }, Some(self.s.cy));
        }
    }

    /// Clears `nx` cells at the cursor (ECH).
    pub fn clear_character(&mut self, nx: u32, bg: u32) {
        let Some(nx) = self.cells_from_cursor(nx) else {
            return;
        };

        #[cfg(feature = "sixel")]
        self.image(ImageOp::CheckLine {
            py: self.s.cy,
            ny: 1,
        });

        let pos = self.init_ctx(false);
        self.s.grid.view_clear(self.s.cx, self.s.cy, nx, 1, bg);

        self.collect_flush(false, "screen_write_clearcharacter");
        if self.should_draw_line(self.s.cy) {
            self.write_or_redraw(&pos, TtyCmd::ClearCharacter { bg, n: nx }, Some(self.s.cy));
        }
    }

    /// Limits a count of lines from the cursor: to the end of the region
    /// when the cursor is inside it (true), to the end of the screen
    /// otherwise.
    fn lines_from_cursor(&self, mut ny: u32) -> (u32, bool) {
        let s = &*self.s;
        if ny == 0 {
            ny = 1;
        }
        if s.cy < s.rupper || s.cy > s.rlower {
            (ny.min(self.sy() - s.cy), false)
        } else {
            (ny.min(s.rlower + 1 - s.cy), true)
        }
    }

    /// Inserts `ny` lines at the cursor (IL).
    pub fn insert_line(&mut self, ny: u32, bg: u32) {
        #[cfg(feature = "sixel")]
        self.image(ImageOp::CheckLine {
            py: self.s.cy,
            ny: self.sy() - self.s.cy,
        });

        let (ny, in_region) = self.lines_from_cursor(ny);
        if ny == 0 {
            return;
        }

        let pos = self.init_ctx(true);
        let (cy, rlower) = (self.s.cy, self.s.rlower);
        if in_region {
            self.s.grid.view_insert_lines_region(rlower, cy, ny, bg);
        } else {
            self.s.grid.view_insert_lines(cy, ny, bg);
        }

        self.collect_flush(false, "screen_write_insertline");
        // The rows that moved: to the end of the region or the screen.
        let moved = if in_region {
            rlower + 1 - cy
        } else {
            self.sy() - cy
        };
        if self.should_draw_lines(cy, moved) {
            self.write_or_redraw(&pos, TtyCmd::InsertLine { bg, n: ny }, None);
        }
    }

    /// Deletes `ny` lines at the cursor (DL).
    pub fn delete_line(&mut self, ny: u32, bg: u32) {
        #[cfg(feature = "sixel")]
        self.image(ImageOp::CheckLine {
            py: self.s.cy,
            ny: self.sy() - self.s.cy,
        });

        let (ny, in_region) = self.lines_from_cursor(ny);
        if ny == 0 {
            return;
        }

        let pos = self.init_ctx(true);
        let (cy, rlower) = (self.s.cy, self.s.rlower);
        if in_region {
            self.s.grid.view_delete_lines_region(rlower, cy, ny, bg);
        } else {
            self.s.grid.view_delete_lines(cy, ny, bg);
        }

        self.collect_flush(false, "screen_write_deleteline");
        // The rows that moved. Outside the region 3.8 marks the region.
        let (from, moved) = if in_region {
            (cy, rlower + 1 - cy)
        } else {
            (self.s.rupper, rlower + 1 - self.s.rupper)
        };
        if self.should_draw_lines(from, moved) {
            self.write_or_redraw(&pos, TtyCmd::DeleteLine { bg, n: ny }, None);
        }
    }

    /// Moves the cursor up, scrolling the region down at its top (RI).
    pub fn reverse_index(&mut self, bg: u32) {
        if self.s.cy == self.s.rupper {
            #[cfg(feature = "sixel")]
            self.image(ImageOp::FreeAll);

            let (rupper, rlower) = (self.s.rupper, self.s.rlower);
            self.s.grid.view_scroll_region_down(rupper, rlower, bg);
            self.collect_flush(false, "screen_write_reverseindex");

            let pos = self.init_ctx(true);
            if self.should_draw_lines(rupper, rlower + 1 - rupper) {
                self.write_or_redraw(&pos, TtyCmd::ReverseIndex { bg }, None);
            }
        } else if self.s.cy > 0 {
            self.set_cursor(None, Some(self.s.cy - 1));
        }
    }

    /// Sets the scroll region (DECSTBM) and moves the cursor to the top
    /// left. A region of one line is ignored.
    pub fn scroll_region(&mut self, rupper: u32, rlower: u32) {
        let last = self.sy() - 1;
        let rupper = rupper.min(last);
        let rlower = rlower.min(last);
        if rupper >= rlower {
            return;
        }

        self.collect_flush(false, "screen_write_scrollregion");
        self.set_cursor(Some(0), Some(0));

        self.s.rupper = rupper;
        self.s.rlower = rlower;
    }

    /// Scrolls the region down `lines` (SD).
    pub fn scroll_down(&mut self, mut lines: u32, bg: u32) {
        let pos = self.init_ctx(true);
        let (rupper, rlower) = (self.s.rupper, self.s.rlower);

        if lines == 0 {
            lines = 1;
        } else if lines > rlower - rupper + 1 {
            lines = rlower - rupper + 1;
        }

        #[cfg(feature = "sixel")]
        self.image(ImageOp::FreeAll);

        for _ in 0..lines {
            self.s.grid.view_scroll_region_down(rupper, rlower, bg);
        }

        self.collect_flush(false, "screen_write_scrolldown");
        if self.should_draw_lines(rupper, rlower + 1 - rupper) {
            self.write_or_redraw(&pos, TtyCmd::ScrollDown { bg, n: lines }, None);
        }
    }

    /// Fills the screen with E and resets the region (DECALN).
    pub fn alignment_test(&mut self) {
        let (sx, sy) = (self.sx(), self.sy());
        let mut gc = GRID_DEFAULT_CELL;
        gc.data = Utf8Data::single(b'E');

        #[cfg(feature = "sixel")]
        self.image(ImageOp::FreeAll);

        for yy in 0..sy {
            for xx in 0..sx {
                self.s.grid.view_set_cell(xx, yy, &gc);
            }
        }

        self.set_cursor(Some(0), Some(0));

        self.s.rupper = 0;
        self.s.rlower = sy - 1;

        // One line less than the screen, as C has it.
        self.collect_clear(0, sy - 1);

        let pos = self.init_ctx(true);
        if self.should_draw_lines(0, sy) {
            self.write_or_redraw(&pos, TtyCmd::AlignmentTest, None);
        }
    }

    /// Asks for the whole screen to be drawn again.
    pub fn full_redraw(&mut self) {
        self.collect_flush(false, "screen_write_fullredraw");
        let pos = self.init_ctx(true);
        self.sink.full_redraw(&pos, self.s);
    }

    /// Sets modes on the screen.
    pub fn mode_set(&mut self, mode: ModeFlag) {
        self.s.mode |= mode;
    }

    /// Clears modes on the screen.
    pub fn mode_clear(&mut self, mode: ModeFlag) {
        self.s.mode &= !mode;
    }

    /// Switches to the alternate screen, saving the cursor too with
    /// `cursor`, or back. `gc` is the parser's cell, saved or restored
    /// with the cursor. Nothing happens when the pane's
    /// alternate-screen option is off, and nothing is drawn again when
    /// the screen already was the one asked for.
    pub fn alternate(&mut self, on: bool, gc: Option<&mut GridCell>, cursor: bool) {
        if !self.sink.alternate_screen() {
            return;
        }

        self.collect_flush(
            false,
            if on {
                "screen_write_alternateon"
            } else {
                "screen_write_alternateoff"
            },
        );
        if !self.sink.alternate(self.s, on, gc, cursor) {
            return;
        }

        let pos = self.init_ctx(true);
        self.sink.full_redraw(&pos, self.s);
    }

    /// Resets the screen: tabs every eight columns, the whole screen as
    /// the region, cursor and wrap modes only (and extended keys when the
    /// extended-keys option is always, `extended_keys`), cleared, the
    /// cursor at the top left.
    pub fn reset(&mut self, extended_keys: bool) {
        self.s.reset_tabs();
        self.scroll_region(0, self.sy() - 1);

        self.s.mode = ModeFlag::MODE_CURSOR | ModeFlag::MODE_WRAP;
        if extended_keys {
            self.s.mode |= ModeFlag::MODE_KEYS_EXTENDED;
        }

        self.clear_screen(8);
        self.set_cursor(Some(0), Some(0));
    }

    /// Sets the terminals' clipboard (OSC 52). `flags` names the
    /// clipboard.
    pub fn set_selection(&mut self, flags: &std::ffi::CStr, data: &[u8]) {
        let pos = self.init_ctx(false);
        self.write(&pos, TtyCmd::SetSelection { flags, data });
    }

    /// Writes `data` to the terminals as it is (passthrough), also to
    /// clients that do not show the pane with `allow_invisible_panes`.
    pub fn raw_string(&mut self, data: &[u8], allow_invisible_panes: bool) {
        let pos = self.init_ctx(false);
        self.write(
            &pos,
            TtyCmd::RawString {
                data,
                allow_invisible_panes,
            },
        );
    }

    /// Writes the sixel image the sink holds at the cursor
    /// (`screen_write_sixelimage`): an image larger than the screen is
    /// cut to it, the screen scrolls to make room below the cursor, and
    /// the cursor ends below the image.
    #[cfg(feature = "sixel")]
    pub fn sixel_image(&mut self, bg: u32) {
        let (sx, sy) = (self.sx(), self.sy());
        let (cx, cy) = (self.s.cx, self.s.cy);

        // The cursor goes below the image, so one row is not enough.
        if sy == 1 {
            return;
        }

        let Some((mut x, mut y)) = self.sink.image_size() else {
            return;
        };
        if x > sx || y > sy - 1 {
            let nx = x.min(sx - cx);
            let ny = y.min(sy - 1);
            // Bail out if the image cannot be scaled.
            let Some(size) = self.sink.image_crop(y - ny, nx, ny) else {
                return;
            };
            (x, y) = size;
        }
        let _ = x;

        let rows = sy - cy;
        if rows <= y {
            let lines = y - rows + 1;
            self.image(ImageOp::ScrollUp { lines });
            let now = self.sink.now();
            for _ in 0..lines {
                self.s.grid.view_scroll_region_up(0, sy - 1, bg, now);
                self.collect_scroll(bg);
            }
            self.st.scrolled += lines;
            self.cursor_move(None, Some(cy.saturating_sub(lines)), false);
        }
        self.collect_flush(false, "screen_write_sixelimage");

        let pos = self.init_ctx(false);
        self.sink.write_image(&pos, self.s);

        self.cursor_move(Some(0), Some(cy + y), false);
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use super::super::*;

    fn row(s: &Screen, y: u32) -> String {
        (0..s.grid.sx)
            .map(|x| {
                let gc = s.grid.view_get_cell(x, y);
                String::from_utf8_lossy(&gc.data.data[..gc.data.size as usize]).into_owned()
            })
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    /// Puts `text` on row `y` without the terminal side.
    fn fill(s: &mut Screen, y: u32, text: &str) {
        for (x, b) in (0..).zip(text.bytes()) {
            s.grid.view_set_cell(x, y, &cell(&[b], 1));
        }
    }

    #[test]
    fn characters_are_inserted_deleted_and_cleared_up_to_the_margin() {
        let mut s = screen(10, 3);
        fill(&mut s, 0, "0123456789");
        let mut st = WriterState::new();
        let mut sink = Recorder::default();
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);

        w.set_cursor(Some(2), Some(0));
        w.insert_character(2, 8);
        w.set_cursor(Some(6), Some(0));
        w.delete_character(0, 8);
        w.set_cursor(Some(8), Some(0));
        w.clear_character(100, 8);
        // Past the last column nothing happens.
        w.set_cursor(Some(10), Some(0));
        w.insert_character(1, 8);

        assert_eq!(row(&s, 0), "01  2356");
        assert_eq!(
            sink.recs,
            [
                Rec::Sync { sync: false },
                Rec::InsertCharacter { at: (2, 0), n: 2 },
                Rec::DeleteCharacter { at: (6, 0), n: 1 },
                Rec::Clear {
                    at: (8, 0),
                    n: 2,
                    bg: 8
                },
            ]
        );
    }

    #[test]
    fn lines_are_inserted_and_deleted_inside_the_region() {
        let mut s = screen(5, 6);
        for (y, t) in (0..).zip(["a", "b", "c", "d", "e", "f"]) {
            fill(&mut s, y, t);
        }
        let mut st = WriterState::new();
        let mut sink = Recorder::default();
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);

        w.scroll_region(1, 3);
        w.set_cursor(Some(0), Some(2));
        // More than fits: limited to the rest of the region.
        w.insert_line(5, 8);
        w.set_cursor(Some(0), Some(1));
        w.delete_line(1, 8);
        // Below the region the rest of the screen moves.
        w.set_cursor(Some(0), Some(4));
        w.delete_line(1, 8);

        let rows: Vec<String> = (0..6).map(|y| row(&s, y)).collect();
        assert_eq!(rows, ["a", "", "", "", "f", ""]);
        assert_eq!(
            sink.recs,
            [
                Rec::Sync { sync: true },
                Rec::InsertLine { at: (0, 2), n: 2 },
                Rec::DeleteLine { at: (0, 1), n: 1 },
                Rec::DeleteLine { at: (0, 4), n: 1 },
            ]
        );
    }

    #[test]
    fn reverse_index_scrolls_only_at_the_top_of_the_region() {
        let mut s = screen(5, 4);
        for (y, t) in (0..).zip(["a", "b", "c", "d"]) {
            fill(&mut s, y, t);
        }
        let mut st = WriterState::new();
        let mut sink = Recorder::default();
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);

        w.scroll_region(1, 2);
        w.set_cursor(Some(0), Some(2));
        w.reverse_index(8);
        assert_eq!(w.position().ocy, 1);
        w.reverse_index(8);
        w.scroll_down(9, 8);
        // A region of one line is ignored.
        w.scroll_region(2, 2);
        assert_eq!((w.position().orupper, w.position().orlower), (1, 2));

        let rows: Vec<String> = (0..4).map(|y| row(&s, y)).collect();
        assert_eq!(rows, ["a", "", "", "d"]);
        assert_eq!(
            sink.recs,
            [
                Rec::Sync { sync: true },
                Rec::ReverseIndex,
                Rec::ScrollDown { n: 2 },
            ]
        );
    }

    #[test]
    fn alignment_test_and_reset() {
        let mut s = screen(4, 3);
        let mut st = WriterState::new();
        let mut sink = Recorder::default();
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);

        w.scroll_region(0, 1);
        w.mode_set(ModeFlag::MODE_INSERT);
        w.alignment_test();
        assert_eq!((w.position().orupper, w.position().orlower), (0, 2));
        assert!(w.mode(ModeFlag::MODE_INSERT));
        w.reset(true);
        assert!(!w.mode(ModeFlag::MODE_INSERT));
        assert!(w.mode(ModeFlag::MODE_KEYS_EXTENDED));
        w.alternate(true, None, true);
        // Already there: nothing is drawn again.
        w.alternate(true, None, true);
        w.set_selection(c"c", b"data");
        w.raw_string(b"raw", true);

        assert_eq!(row(&s, 0), "");
        assert!(s.tabs.is_some());
        assert_eq!(
            sink.recs,
            [
                Rec::Sync { sync: true },
                Rec::AlignmentTest,
                Rec::ClearScreen,
                Rec::Alternate { on: true },
                Rec::FullRedraw,
                Rec::Alternate { on: true },
                Rec::SetSelection {
                    flags: b"c".to_vec(),
                    data: b"data".to_vec()
                },
                Rec::RawString {
                    data: b"raw".to_vec(),
                    invisible: true
                },
            ]
        );
    }

    #[cfg(feature = "sixel")]
    #[test]
    fn an_image_scrolls_the_screen_to_fit_and_is_cut_to_it() {
        let mut s = screen(10, 5);
        let mut st = WriterState::new();
        let mut sink = Recorder {
            image: Some((4, 3)),
            ..Recorder::default()
        };
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);

        // Three rows from row 3 of 5: two lines scroll, and the cursor
        // ends below the image.
        w.set_cursor(Some(2), Some(3));
        w.sixel_image(8);
        assert_eq!((w.position().ocx, w.position().ocy), (0, 4));

        // On a screen of one row nothing is written.
        let mut one = screen(10, 1);
        let mut st1 = WriterState::new();
        ScreenWriter::new(&mut one, &mut st1, &mut sink).sixel_image(8);

        // Taller than the screen: cut to the screen less one row.
        sink.image = Some((4, 9));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.set_cursor(Some(0), Some(0));
        w.sixel_image(8);

        assert_eq!(
            sink.recs,
            [
                // The scrolled lines are written first, with the clears
                // collected for the new rows.
                Rec::Sync { sync: true },
                Rec::ScrollUp { n: 2 },
                Rec::Clear {
                    at: (0, 3),
                    n: 10,
                    bg: 8
                },
                Rec::Clear {
                    at: (0, 4),
                    n: 10,
                    bg: 8
                },
                Rec::Image { at: (2, 1) },
                Rec::ImageCrop {
                    oy: 5,
                    sx: 4,
                    sy: 4
                },
                Rec::Image { at: (0, 0) },
            ]
        );
    }

    #[test]
    fn synchronized_output_marks_lines_and_draws_nothing() {
        let mut s = screen(10, 6);
        fill(&mut s, 1, "abc");
        let mut st = WriterState::new();
        let mut sink = Recorder::default();
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);

        w.mode_set(ModeFlag::MODE_SYNC);
        // Collected text, an erase, an edit in a region and a scroll.
        w.collect_add(&cell(b"x", 1));
        w.collect_end();
        w.set_cursor(Some(1), Some(1));
        w.clear_character(1, 8);
        w.scroll_region(3, 5);
        w.set_cursor(Some(0), Some(4));
        w.insert_line(1, 8);
        w.collect_flush(false, "test");
        assert_eq!(
            sink.recs,
            [Rec::Sync { sync: false }],
            "nothing reaches the terminal"
        );
        assert_eq!(sink.dirty.take(6), Some(vec![0, 1, 4, 5]));

        // When the mode ends the dirty lines are drawn from the screen.
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.mode_clear(ModeFlag::MODE_SYNC);
        w.redraw_lines(&[0, 1, 9]);
        assert_eq!(
            sink.recs[1..],
            [
                Rec::RedrawLine { at: (0, 0), n: 10 },
                Rec::RedrawLine { at: (0, 1), n: 10 },
            ]
        );
    }

    #[test]
    fn a_pane_waiting_for_a_redraw_draws_nothing_and_drops_what_was_collected() {
        let mut s = screen(10, 3);
        let mut st = WriterState::new();
        let mut sink = Recorder {
            stopped: true,
            ..Recorder::default()
        };
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);

        w.collect_add(&cell(b"x", 1));
        w.collect_end();
        w.linefeed(false, 8);
        w.linefeed(false, 8);
        w.linefeed(false, 8);
        w.clear_screen(8);
        w.collect_flush(false, "test");

        assert_eq!(sink.recs, [Rec::Sync { sync: true }]);
        assert_eq!(sink.dirty.take(3), None);
        assert!(s.write_list.as_ref().unwrap().iter().all(|l| l.items.is_empty()));
        assert_eq!(st.scrolled, 0);
    }
}
