//! How copy mode draws its screen, and how it scrolls.
//!
//! The methods here are window-copy.c's drawing functions over a
//! `CopyMode`. One that draws takes a `WriterSink` and makes a
//! `ScreenWriter` over the mode's own shown screen for each operation, as
//! `screen_write_start`, the `screen_write_*` wrappers and
//! `screen_write_stop` do for C-shaped code. The adapter passes a pane's
//! sink, or one for a screen that no terminal shows.

#![forbid(unsafe_code)]

use super::state::{CopyHost, CopyLook, CopyMode, selflag, window_copy_mark};
use crate::screen_writer::{ScreenWriter, WriterSink, WriterState, make_collect_list};
use crate::{GRID_DEFAULT_CELL, GridCell, GridFlag, modekey};

/// What a run of drawing writes with, from `CopyMode::start` to
/// `CopyMode::stop`: the writer's state, the sink and what the drawing
/// reads from outside.
pub(super) struct Pen<'a, S: WriterSink, H: CopyHost> {
    /// The writer's state between operations.
    st: WriterState,
    /// Where commands for a terminal go.
    sink: &'a mut S,
    /// The styles and options.
    pub(super) look: &'a CopyLook,
    /// Answers the core cannot work out.
    host: &'a H,
}

impl CopyMode {
    /// Starts writing to the shown screen (`screen_write_start`): the
    /// screen gets its collect list if it has none, and the writer's
    /// state is new.
    pub(super) fn start<'a, S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &'a mut S,
        look: &'a CopyLook,
        host: &'a H,
    ) -> Pen<'a, S, H> {
        if self.screen.write_list.is_none() {
            self.screen.write_list = Some(make_collect_list(self.screen.grid.sy));
        }
        Pen {
            st: WriterState::new(),
            sink,
            look,
            host,
        }
    }

    /// A writer over the shown screen for one operation.
    pub(super) fn writer<'a, S: WriterSink, H: CopyHost>(
        &'a mut self,
        pen: &'a mut Pen<'_, S, H>,
    ) -> ScreenWriter<'a, S> {
        ScreenWriter::new(&mut self.screen, &mut pen.st, &mut *pen.sink)
    }

    /// Ends writing (`screen_write_stop`): the collected run ends and
    /// what was collected is written.
    pub(super) fn stop<S: WriterSink, H: CopyHost>(&mut self, mut pen: Pen<'_, S, H>) {
        let mut w = self.writer(&mut pen);
        w.collect_end();
        w.collect_flush(false, "screen_write_stop");
    }

    /// Gives the cell at column `fx` of the absolute line `fy` the style
    /// of the cursor's line, of the mark's line and of a search match
    /// (`window_copy_update_style`).
    pub(super) fn update_style(&self, fx: u32, fy: u32, gc: &mut GridCell, look: &CopyLook) {
        let marks = self.searchmark.as_deref();
        let mut inv = false;
        let mut found = false;

        let cy = self.backing.grid.hsize - self.oy + self.cy;
        if fy == cy {
            let cl = &look.current_line;
            if cl.fg != 8 {
                gc.fg = cl.fg;
            }
            if cl.bg != 8 {
                gc.bg = cl.bg;
            }
            gc.attr |= cl.attr;
        }

        if self.showmark && fy == self.my {
            gc.attr = look.mark.attr;
            if fx == self.mx {
                inv = true;
            }
            if inv {
                gc.fg = look.mark.bg;
                gc.bg = look.mark.fg;
            } else {
                gc.fg = look.mark.fg;
                gc.bg = look.mark.bg;
            }
        }

        if marks.is_none() {
            return;
        }

        let Some(current) = self.search_mark_at(fx, fy) else {
            return;
        };

        let mark = window_copy_mark(marks, current as usize);
        if mark == 0 {
            return;
        }

        if let Some(mut cursor) = self.search_mark_at(self.cx, cy) {
            if cursor != 0 && look.keys == modekey::MODEKEY_EMACS && self.searchdirection != 0 {
                if window_copy_mark(marks, cursor as usize - 1) == mark {
                    cursor -= 1;
                    found = true;
                }
            } else if window_copy_mark(marks, cursor as usize) == mark {
                found = true;
            }
            if found {
                let (start, end) = self.match_start_end(cursor);
                if current >= start && current <= end {
                    gc.attr = look.current.attr;
                    if inv {
                        gc.fg = look.current.bg;
                        gc.bg = look.current.fg;
                    } else {
                        gc.fg = look.current.fg;
                        gc.bg = look.current.bg;
                    }
                    return;
                }
            }
        }

        gc.attr = look.matched.attr;
        if inv {
            gc.fg = look.matched.bg;
            gc.bg = look.matched.fg;
        } else {
            gc.fg = look.matched.fg;
            gc.bg = look.matched.bg;
        }
    }

    /// Writes the first `nx` columns of the absolute line `fy` of the
    /// backing screen on row `py` from column `px`
    /// (`window_copy_write_one`).
    fn write_one<S: WriterSink, H: CopyHost>(
        &mut self,
        pen: &mut Pen<'_, S, H>,
        px: u32,
        py: u32,
        fy: u32,
        nx: u32,
    ) {
        let look = pen.look;

        self.writer(pen).cursor_move(Some(px), Some(py), false);
        for fx in 0..nx {
            let mut gc = self.backing.grid.get_cell(fx, fy);
            if fx + u32::from(gc.data.width) <= nx {
                self.update_style(fx, fy, &mut gc, look);
                if gc.flags.intersects(GridFlag::PADDING) {
                    // Padding whose character was not written here (the
                    // cursor has not passed it) is drawn as a space.
                    if self.screen.cy == py && self.screen.cx <= px + fx {
                        gc.flags &= !GridFlag::PADDING;
                        let mut w = self.writer(pen);
                        w.cursor_move(Some(px + fx), Some(py), false);
                        w.putc(&gc, b' ');
                    }
                } else if gc.flags.intersects(GridFlag::TAB) {
                    // The mode's screen shows a tab as spaces. Copying
                    // and searching read the tab from the pane's screen.
                    let width = gc.data.width;
                    gc.flags &= !GridFlag::TAB;
                    let mut w = self.writer(pen);
                    for _ in 0..width {
                        w.putc(&gc, b' ');
                    }
                } else {
                    self.writer(pen).cell(&gc);
                }
            } else {
                // A wide character or tab that does not fit.
                self.writer(pen).putc(&GRID_DEFAULT_CELL, b' ');
            }
        }
    }

    /// Writes row `py` of the shown screen (`window_copy_write_line`):
    /// the line of the backing screen, on the top row the position line
    /// (copy-mode-position-format laid out over the row), and a `$`
    /// where the cursor is past the last column.
    pub(super) fn write_line<S: WriterSink, H: CopyHost>(
        &mut self,
        pen: &mut Pen<'_, S, H>,
        py: u32,
    ) {
        let look = pen.look;
        let hsize = self.backing.grid.hsize;
        let sx = self.screen.grid.sx;
        let width = 0;
        let content_sx = sx;

        self.writer(pen).cursor_move(Some(0), Some(py), false);

        self.write_one(pen, width, py, hsize - self.oy + py, content_sx);

        if py == 0
            && self.screen.rupper < self.screen.rlower
            && !self.hide_position
            && !look.position_format.is_empty()
        {
            let values = self.format_values(look.line_numbers);
            if let Some(drawn) =
                pen.host
                    .position(&look.position_format, values, &look.position, content_sx)
            {
                let mut w = self.writer(pen);
                w.cursor_move(Some(width), Some(0), false);
                w.drawn(&drawn, content_sx);
            }
        }

        if py == self.cy && self.cx >= content_sx {
            let cx = self.cx;
            let mut w = self.writer(pen);
            w.cursor_move(Some(cx), Some(py), false);
            w.putc(&GRID_DEFAULT_CELL, b'$');
        }
    }

    /// Writes `ny` rows from row `py` (`window_copy_write_lines`).
    pub(super) fn write_lines<S: WriterSink, H: CopyHost>(
        &mut self,
        pen: &mut Pen<'_, S, H>,
        py: u32,
        ny: u32,
    ) {
        for yy in py..(py + ny) {
            self.write_line(pen, yy);
        }
    }

    /// Writes every row and leaves the screen's cursor where the last
    /// row ended. A change of size does this before the search marks
    /// are made again (`window_copy_size_changed`).
    pub(crate) fn write_screen<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        let mut pen = self.start(sink, look, host);
        self.write_lines(&mut pen, 0, self.screen.grid.sy);
        self.stop(pen);
    }

    /// Draws the rows between `old_y` and the cursor's row, and one more
    /// while words are selected (`window_copy_redraw_selection`).
    pub(crate) fn redraw_selection<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        old_y: u32,
    ) {
        let new_y = self.cy;
        let (start, mut end) = if old_y <= new_y {
            (old_y, new_y)
        } else {
            (new_y, old_y)
        };

        // In word selection mode the first word on the line below the cursor
        // might be selected, so add this line to the redraw area.
        // The bound is the last grid line in data coordinates.
        if self.selflag == selflag::SEL_WORD && end < self.backing.grid.sy + self.oy - 1 {
            end += 1;
        }
        self.redraw_lines(sink, look, host, start, end - start + 1);
    }

    /// Draws `ny` rows from row `py` and puts the screen's cursor on the
    /// mode's (`window_copy_redraw_lines`).
    pub(crate) fn redraw_lines<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        py: u32,
        ny: u32,
    ) {
        let mut pen = self.start(sink, look, host);
        for i in py..(py + ny) {
            self.write_line(&mut pen, i);
        }
        let (cx, cy) = (self.cx, self.cy);
        self.writer(&mut pen).cursor_move(Some(cx), Some(cy), false);
        self.stop(pen);
    }

    /// Draws every row (`window_copy_redraw_screen`).
    pub(crate) fn redraw_screen<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        self.redraw_lines(sink, look, host, 0, self.screen.grid.sy);
    }

    /// Moves the cursor to `cx`, `cy` (`window_copy_update_cursor`). A
    /// column past the cursor limit of the row becomes the limit, unless
    /// a rectangle selection is on (3.8, as vi's virtualedit=block). A
    /// row the cursor leaves or reaches past its last column is drawn
    /// again, for the `$` there.
    pub(crate) fn update_cursor<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        mut cx: u32,
        cy: u32,
    ) {
        if !self.rectflag && cy < self.screen.grid.sy {
            // 3.8 asks for the rectangle here too, which is never on.
            let py = self.backing.grid.hsize + cy - self.oy;
            cx = cx.min(self.cursor_limit(py, false, look.keys));
        }

        let sx = self.screen.grid.sx;
        let old_cx = self.cx;
        let old_cy = self.cy;
        self.cx = cx;
        self.cy = cy;
        if old_cy != self.cy && look.current_line_active {
            // Both lines change their style.
            self.redraw_lines(sink, look, host, old_cy, 1);
            self.redraw_lines(sink, look, host, self.cy, 1);
            return;
        }
        if old_cx == sx {
            self.redraw_lines(sink, look, host, old_cy, 1);
        }
        if self.cx == sx {
            self.redraw_lines(sink, look, host, self.cy, 1);
        } else {
            let mut pen = self.start(sink, look, host);
            let (cx, cy) = (self.cx, self.cy);
            self.writer(&mut pen).cursor_move(Some(cx), Some(cy), false);
            self.stop(pen);
        }
    }

    /// Moves the view `ny` lines towards the end, as far as there are
    /// lines, and draws what changed (`window_copy_scroll_up`): the
    /// search marks are made again, the selection is updated, `ny` rows
    /// are deleted at the top and the rows that changed are written.
    pub(crate) fn scroll_up<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        mut ny: u32,
    ) {
        if self.oy < ny {
            ny = self.oy;
        }
        if ny == 0 {
            return;
        }
        self.oy -= ny;

        self.search_marks_again(host);
        self.update_selection(sink, look, host, false, false);
        if look.current_line_active {
            self.redraw_screen(sink, look, host);
            return;
        }

        let sy = self.screen.grid.sy;
        if ny >= sy {
            // Every row changed. 3.8's sum of rows wraps here and leaves
            // rows empty (a view only scroll of a selection can ask for
            // more lines than the screen has).
            self.redraw_screen(sink, look, host);
            return;
        }
        let mut pen = self.start(sink, look, host);
        {
            let mut w = self.writer(&mut pen);
            w.cursor_move(Some(0), Some(0), false);
            w.delete_line(ny, 8);
        }
        self.write_lines(&mut pen, sy - ny, ny);
        self.write_line(&mut pen, 0);
        if sy > 1 {
            self.write_line(&mut pen, 1);
        }
        if sy > 3 {
            self.write_line(&mut pen, sy - 2);
        }
        if self.screen.sel.is_some() && sy > ny {
            self.write_line(&mut pen, sy - ny - 1);
        }
        let (cx, cy) = (self.cx, self.cy);
        self.writer(&mut pen).cursor_move(Some(cx), Some(cy), false);
        self.stop(pen);
    }

    /// Moves the view `ny` lines into the history, as far as it goes,
    /// and draws what changed (`window_copy_scroll_down`): the search
    /// marks are made again, the selection is updated, `ny` rows are
    /// inserted at the top and the rows that changed are written.
    /// Nothing moves when `ny` is more than the whole history.
    pub(crate) fn scroll_down<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        mut ny: u32,
    ) {
        let hsize = self.backing.grid.hsize;
        if ny > hsize {
            return;
        }

        if self.oy > hsize - ny {
            ny = hsize - self.oy;
        }
        if ny == 0 {
            return;
        }
        self.oy += ny;

        self.search_marks_again(host);
        self.update_selection(sink, look, host, false, false);
        if look.current_line_active {
            self.redraw_screen(sink, look, host);
            return;
        }

        let sy = self.screen.grid.sy;
        if ny >= sy {
            // Every row changed. 3.8 writes the lines past the screen on
            // its last row.
            self.redraw_screen(sink, look, host);
            return;
        }
        let mut pen = self.start(sink, look, host);
        {
            let mut w = self.writer(&mut pen);
            w.cursor_move(Some(0), Some(0), false);
            w.insert_line(ny, 8);
        }
        self.write_lines(&mut pen, 0, ny);
        if self.screen.sel.is_some() && sy > ny {
            self.write_line(&mut pen, ny);
        } else if ny == 1 {
            // Take the old position line away.
            self.write_line(&mut pen, 1);
        }
        let (cx, cy) = (self.cx, self.cy);
        self.writer(&mut pen).cursor_move(Some(cx), Some(cy), false);
        self.stop(pen);
    }

    /// Shows or hides the position line (the `toggle-position` command).
    /// The caller draws the screen.
    pub(crate) fn toggle_position(&mut self) {
        self.hide_position = !self.hide_position;
    }
}

#[cfg(test)]
mod tests {
    use super::super::state::testing::{TestHost, look, mode, row, rows};
    use super::*;
    use crate::screen_writer::testing::{Rec, Recorder};

    /// Eight lines, of which a screen of four rows shows the last four.
    const LINES: [&str; 8] = ["zero", "one", "two", "three", "four", "five", "six", "seven"];

    /// The foreground of each cell of row `y`.
    fn fgs(m: &CopyMode, y: u32) -> Vec<i32> {
        (0..m.screen.grid.sx)
            .map(|x| m.screen.grid.view_get_cell(x, y).fg)
            .collect()
    }

    /// Draws every row of `m` with vi keys.
    fn redraw(m: &mut CopyMode) {
        let mut sink = Recorder::default();
        m.redraw_screen(&mut sink, &look(modekey::MODEKEY_VI), &TestHost::default());
    }

    #[test]
    fn a_redraw_shows_the_last_lines_and_the_position() {
        let mut m = mode(12, 4, &LINES);
        redraw(&mut m);
        assert_eq!(rows(&m), ["four   [0/4]", "five", "six", "seven"]);
        // The position line is in the mode style, the text is not.
        assert_eq!(fgs(&m, 0)[7..], [1; 5]);
        assert_eq!(fgs(&m, 0)[..7], [8; 7]);
        // The screen's cursor is the mode's.
        assert_eq!((m.screen.cx, m.screen.cy), (0, 0));
    }

    #[test]
    fn the_position_line_can_be_hidden_and_needs_two_rows() {
        let mut m = mode(12, 4, &LINES);
        m.hide_position = true;
        redraw(&mut m);
        assert_eq!(row(&m, 0), "four");

        let mut m = mode(12, 1, &LINES);
        redraw(&mut m);
        assert_eq!(rows(&m), ["seven"]);
    }

    #[test]
    fn the_position_line_is_laid_out_from_the_modes_values() {
        let mut m = mode(30, 4, &LINES);
        m.oy = 3;
        m.backing.grid.get_line(1).time = 77;
        redraw(&mut m);
        // The test host draws the time and the position at the right.
        assert_eq!(row(&m, 0), format!("one{}<77> [3/4]", " ".repeat(17)));

        // A template that expands to nothing leaves the line alone, an
        // empty one is not expanded.
        let mut look = look(modekey::MODEKEY_VI);
        for template in [&b"-"[..], b""] {
            look.position_format = template.to_vec();
            m.redraw_screen(&mut Recorder::default(), &look, &TestHost::default());
            assert_eq!(row(&m, 0), "one");
        }
    }

    #[test]
    fn the_cursors_line_has_its_style_and_both_lines_are_drawn_on_a_move() {
        let mut m = mode(12, 4, &LINES);
        let mut look = look(modekey::MODEKEY_VI);
        look.current_line.bg = 4;
        look.current_line_active = true;
        m.cy = 2;
        m.redraw_screen(&mut Recorder::default(), &look, &TestHost::default());
        let bgs = |m: &CopyMode, y: u32| {
            (0..3)
                .map(|x| m.screen.grid.view_get_cell(x, y).bg)
                .collect::<Vec<_>>()
        };
        assert_eq!((bgs(&m, 1), bgs(&m, 2)), (vec![8; 3], vec![4; 3]));

        // The old and the new line are drawn again, nothing else.
        let mut sink = Recorder::default();
        m.update_cursor(&mut sink, &look, &TestHost::default(), 0, 1);
        assert_eq!((bgs(&m, 1), bgs(&m, 2)), (vec![4; 3], vec![8; 3]));
        assert_eq!(bgs(&m, 3), vec![8; 3]);
    }

    #[test]
    fn a_position_line_wider_than_the_screen_takes_the_whole_row() {
        let mut m = mode(4, 2, &["ab", "cd", "ef"]);
        redraw(&mut m);
        // Five columns of text on four: the last one wraps to the next
        // row, which is then drawn over.
        assert_eq!(rows(&m), ["[0/1", "ef"]);
    }

    #[test]
    fn scrolling_moves_the_offset_and_stops_at_the_ends() {
        let vi = look(modekey::MODEKEY_VI);
        let host = TestHost::default();
        let mut sink = Recorder::default();
        let mut m = mode(12, 4, &LINES);
        m.scroll_up(&mut sink, &vi, &host, 1);
        assert_eq!(m.oy, 0);
        // More than the whole history moves nothing.
        m.scroll_down(&mut sink, &vi, &host, 5);
        assert_eq!(m.oy, 0);
        assert!(sink.recs.is_empty());
        m.scroll_down(&mut sink, &vi, &host, 3);
        assert_eq!(m.oy, 3);
        // Less than the history, but more than what is left of it.
        m.scroll_down(&mut sink, &vi, &host, 2);
        assert_eq!(m.oy, 4);
        m.scroll_down(&mut sink, &vi, &host, 1);
        assert_eq!(m.oy, 4);
        m.scroll_up(&mut sink, &vi, &host, 6);
        assert_eq!(m.oy, 0);
    }

    #[test]
    fn a_scroll_asks_for_the_search_marks_only_when_they_are_shown() {
        let vi = look(modekey::MODEKEY_VI);
        let host = TestHost::default();
        let mut sink = Recorder::default();
        let mut m = mode(12, 4, &LINES);

        // No marks: nothing is asked.
        m.scroll_down(&mut sink, &vi, &host, 1);
        assert_eq!(host.marks_asked.get(), 0);

        m.searchmark = Some(vec![0; 48]);
        m.searchcount = -1;
        m.scroll_down(&mut sink, &vi, &host, 1);
        assert_eq!(host.marks_asked.get(), 1);
        m.scroll_up(&mut sink, &vi, &host, 1);
        assert_eq!(host.marks_asked.get(), 2);

        // A scroll that moves nothing asks nothing.
        m.scroll_down(&mut sink, &vi, &host, 9);
        assert_eq!(host.marks_asked.get(), 2);

        // A search that timed out is not made again.
        m.timeout = true;
        m.scroll_up(&mut sink, &vi, &host, 1);
        assert_eq!(m.oy, 0);
        assert_eq!(host.marks_asked.get(), 2);
    }

    #[test]
    fn a_scroll_leaves_the_screen_a_redraw_leaves() {
        let vi = look(modekey::MODEKEY_VI);
        let host = TestHost::default();
        let mut m = mode(12, 4, &LINES);
        redraw(&mut m);

        // Down one line at a time: only then the old position line is
        // taken away by the scroll itself.
        let mut sink = Recorder::default();
        for oy in 1..=3 {
            m.scroll_down(&mut sink, &vi, &host, 1);
            assert_eq!(m.oy, oy);

            let mut fresh = mode(12, 4, &LINES);
            fresh.oy = oy;
            redraw(&mut fresh);
            assert_eq!(rows(&m), rows(&fresh));
            assert_eq!(fgs(&m, 0), fgs(&fresh, 0));
            assert_eq!(fgs(&m, 1), fgs(&fresh, 1));
        }
        assert_eq!(rows(&m), ["one    [3/4]", "two", "three", "four"]);
        assert!(sink.recs.contains(&Rec::InsertLine { at: (0, 0), n: 1 }));

        // Up two lines at once.
        let mut sink = Recorder::default();
        m.scroll_up(&mut sink, &vi, &host, 2);
        assert_eq!(m.oy, 1);
        let mut fresh = mode(12, 4, &LINES);
        fresh.oy = 1;
        redraw(&mut fresh);
        assert_eq!(rows(&m), rows(&fresh));
        assert_eq!(rows(&m), ["three  [1/4]", "four", "five", "six"]);
        assert_eq!(fgs(&m, 0), fgs(&fresh, 0));
        assert!(sink.recs.contains(&Rec::DeleteLine { at: (0, 0), n: 2 }));
    }

    #[test]
    fn a_scroll_down_of_several_lines_leaves_the_old_position_line() {
        // As in C: callers that scroll more than a line draw the whole
        // screen after.
        let mut m = mode(12, 4, &LINES);
        redraw(&mut m);
        let mut sink = Recorder::default();
        m.scroll_down(&mut sink, &look(modekey::MODEKEY_VI), &TestHost::default(), 2);
        assert_eq!(rows(&m), ["two    [2/4]", "three", "four   [0/4]", "five"]);
    }

    #[test]
    fn a_cursor_past_the_last_column_is_a_dollar() {
        // Only a rectangle lets the cursor go that far (3.8).
        let emacs = look(modekey::MODEKEY_EMACS);
        let mut m = mode(12, 4, &LINES);
        m.rectflag = true;
        redraw(&mut m);
        let mut sink = Recorder::default();

        m.update_cursor(&mut sink, &emacs, &TestHost::default(), 12, 2);
        assert_eq!((m.cx, m.cy), (12, 2));
        assert_eq!(row(&m, 2), "six        $");

        // Leaving the place draws the row again.
        m.update_cursor(&mut sink, &emacs, &TestHost::default(), 1, 3);
        assert_eq!(row(&m, 2), "six");
        assert_eq!((m.screen.cx, m.screen.cy), (1, 3));
    }

    #[test]
    fn a_vi_cursor_stops_at_the_last_character_unless_in_a_rectangle() {
        let vi = look(modekey::MODEKEY_VI);
        let mut m = mode(12, 4, &LINES);
        redraw(&mut m);
        let mut sink = Recorder::default();

        m.update_cursor(&mut sink, &vi, &TestHost::default(), 12, 2);
        assert_eq!((m.cx, m.cy), (2, 2));
        assert_eq!(row(&m, 2), "six");

        // Emacs keys stop after the text.
        m.update_cursor(&mut sink, &look(modekey::MODEKEY_EMACS), &TestHost::default(), 12, 2);
        assert_eq!((m.cx, m.cy), (3, 2));

        m.rectflag = true;
        m.update_cursor(&mut sink, &vi, &TestHost::default(), 12, 2);
        assert_eq!((m.cx, m.cy), (12, 2));
    }

    #[test]
    fn the_line_of_the_mark_is_styled_and_the_mark_inverted() {
        let mut m = mode(12, 4, &LINES);
        m.showmark = true;
        m.mx = 2;
        m.my = 5;
        redraw(&mut m);
        let fg = fgs(&m, 1);
        assert_eq!(fg[0], 4);
        assert_eq!(fg[2], 9);
        assert_eq!(m.screen.grid.view_get_cell(2, 1).bg, 4);
        assert_eq!(fg[3], 4);
        // Other rows keep their colours.
        assert_eq!(fgs(&m, 2)[0], 8);
    }

    #[test]
    fn matches_are_styled_and_the_one_under_the_cursor_differs() {
        let mut m = mode(12, 4, &LINES);
        let mut marks = vec![0u8; 48];
        // "fo" of four on row 0 and "fi" of five on row 1.
        marks[0..2].fill(1);
        marks[12..14].fill(2);
        m.searchmark = Some(marks);
        m.searchcount = -1;
        m.cx = 1;
        m.cy = 1;
        redraw(&mut m);
        assert_eq!(fgs(&m, 0)[..3], [2, 2, 8]);
        assert_eq!(fgs(&m, 1)[..3], [3, 3, 8]);

        // With emacs keys after a forward search the cursor stands one
        // past the match it is in.
        m.cx = 2;
        m.searchdirection = 1;
        let mut sink = Recorder::default();
        m.redraw_screen(&mut sink, &look(modekey::MODEKEY_EMACS), &TestHost::default());
        assert_eq!(fgs(&m, 1)[..3], [3, 3, 8]);
        m.redraw_screen(&mut sink, &look(modekey::MODEKEY_VI), &TestHost::default());
        assert_eq!(fgs(&m, 1)[..3], [2, 2, 8]);
    }

    #[test]
    fn writing_the_screen_leaves_the_cursor_after_the_last_row() {
        let mut m = mode(12, 4, &LINES);
        m.cx = 3;
        m.cy = 1;
        let mut sink = Recorder::default();
        m.write_screen(&mut sink, &look(modekey::MODEKEY_VI), &TestHost::default());
        assert_eq!(rows(&m), ["four   [0/4]", "five", "six", "seven"]);
        assert_eq!(m.screen.cy, 3);
        m.redraw_lines(&mut sink, &look(modekey::MODEKEY_VI), &TestHost::default(), 1, 1);
        assert_eq!((m.screen.cx, m.screen.cy), (3, 1));
    }
}
