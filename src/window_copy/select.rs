//! The selection of copy mode.
//!
//! The selection's ends are kept as positions on the backing screen
//! (`selx`, `sely`, `endselx`, `endsely`). The methods here keep one end
//! with the cursor, work out which part of the selection the shown
//! screen has and set it there, as window-copy.c's selection functions
//! do.

#![forbid(unsafe_code)]

use std::ffi::CStr;

use super::state::{
    CopyHost, CopyLook, CopyMode, cursordrag, line_sel, selflag, window_copy_rel_pos,
};
use crate::screen_writer::WriterSink;
use crate::{GridReader, WHITESPACE, modekey};

impl CopyMode {
    /// The place where the word before the cursor begins
    /// (`window_copy_cursor_previous_word_pos`), as a column and an
    /// absolute line.
    pub(crate) fn previous_word_pos(&mut self, separators: &CStr) -> (u32, u32) {
        let px = self.cx;
        let py = self.cursor_line();

        let mut gr = GridReader::new(&mut self.backing.grid, px, py);
        // Nothing passed already, and stop at the end of a line.
        gr.cursor_previous_word(separators, 0, true);
        gr.cursor()
    }

    /// The place where the word at or after the cursor ends
    /// (`window_copy_cursor_next_word_end_pos`), as a column and an
    /// absolute line. With vi keys it is the word's last character.
    pub(crate) fn next_word_end_pos(&mut self, separators: &CStr, keys: modekey) -> (u32, u32) {
        let px = self.cx;
        let py = self.cursor_line();

        let mut gr = GridReader::new(&mut self.backing.grid, px, py);
        if keys == modekey::MODEKEY_VI {
            if !gr.in_set(WHITESPACE) {
                gr.cursor_right(0, 0, false);
            }
            gr.cursor_next_word_end(separators);
            gr.cursor_left(1);
        } else {
            gr.cursor_next_word_end(separators);
        }
        gr.cursor()
    }

    /// Moves one end of the selection to the cursor
    /// (`window_copy_synchronize_cursor_end`): the start with `begin`,
    /// otherwise the end. While words or lines are selected and
    /// `no_reset` is not set, the end that moves is chosen by where the
    /// cursor is from the drag's start, it goes to the edge of the word
    /// or line, and the other end goes back to where it was.
    fn synchronize_cursor_end(&mut self, mut begin: bool, no_reset: bool, keys: modekey) {
        let mut xx = self.cx;
        let mut yy = self.cursor_line();
        match self.selflag {
            selflag::SEL_WORD => {
                if !no_reset {
                    // A word is selected with its separators read before.
                    debug_assert!(self.separators.is_some());
                    let separators = self.separators.clone().unwrap_or_default();
                    begin = false;
                    if self.dy > yy || (self.dy == yy && self.dx > xx) {
                        // Right to left selection.
                        (xx, yy) = self.previous_word_pos(&separators);
                        begin = true;

                        // Reset the end.
                        self.endselx = self.endselrx;
                        self.endsely = self.endselry;
                    } else {
                        // Left to right selection.
                        if xx >= self.find_length(yy) || !self.in_set(xx + 1, yy, WHITESPACE) {
                            (xx, yy) = self.next_word_end_pos(&separators, keys);
                        }

                        // Reset the start.
                        self.selx = self.selrx;
                        self.sely = self.selry;
                    }
                }
            }
            selflag::SEL_LINE => {
                if !no_reset {
                    begin = false;
                    if self.dy > yy {
                        // Right to left selection.
                        xx = 0;
                        begin = true;

                        // Reset the end.
                        self.endselx = self.endselrx;
                        self.endsely = self.endselry;
                    } else {
                        // Left to right selection.
                        if yy < self.endselry {
                            yy = self.endselry;
                        }
                        xx = self.find_length(yy);

                        // Reset the start.
                        self.selx = self.selrx;
                        self.sely = self.selry;
                    }
                }
            }
            selflag::SEL_CHAR => (),
        }
        if begin {
            self.selx = xx;
            self.sely = yy;
        } else {
            self.endselx = xx;
            self.endsely = yy;
        }
    }

    /// Moves the end of the selection that follows the cursor to it
    /// (`window_copy_synchronize_cursor`).
    fn synchronize_cursor(&mut self, no_reset: bool, keys: modekey) {
        match self.cursordrag {
            cursordrag::CURSORDRAG_ENDSEL => self.synchronize_cursor_end(false, no_reset, keys),
            cursordrag::CURSORDRAG_SEL => self.synchronize_cursor_end(true, no_reset, keys),
            cursordrag::CURSORDRAG_NONE => (),
        }
    }

    /// Starts a selection at the cursor, whose end follows the cursor
    /// (`window_copy_start_selection`).
    pub(crate) fn start_selection<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        self.selx = self.cx;
        self.sely = self.cursor_line();

        self.endselx = self.selx;
        self.endsely = self.sely;

        self.cursordrag = cursordrag::CURSORDRAG_ENDSEL;

        self.set_selection(sink, look, host, true, false);
    }

    /// Turns the position `selx`, `sely` on the backing screen into one
    /// on the shown screen (`window_copy_adjust_selection`). A position
    /// above or below the screen becomes its first or last cell, or with
    /// a rectangle the same column of its first or last row. Returns
    /// the position and where it was.
    fn adjust_selection(&self, selx: u32, sely: u32) -> (u32, u32, window_copy_rel_pos) {
        let s = &self.screen;
        let mut sx = selx;
        let mut sy = sely;
        let relpos;

        let ty = self.backing.grid.hsize - self.oy;
        if sy < ty {
            relpos = window_copy_rel_pos::WINDOW_COPY_REL_POS_ABOVE;
            if !self.rectflag {
                sx = 0;
            }
            sy = 0;
        } else if sy > ty + s.grid.sy - 1 {
            relpos = window_copy_rel_pos::WINDOW_COPY_REL_POS_BELOW;
            if !self.rectflag {
                sx = s.grid.sx - 1;
            }
            sy = s.grid.sy - 1;
        } else {
            relpos = window_copy_rel_pos::WINDOW_COPY_REL_POS_ON_SCREEN;
            sy -= ty;
        }

        (sx, sy, relpos)
    }

    /// Sets the selection again if there is one or lines are selected
    /// (`window_copy_update_selection`). Returns whether it is set.
    pub(crate) fn update_selection<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        may_redraw: bool,
        no_reset: bool,
    ) -> bool {
        if self.screen.sel.is_none() && self.lineflag == line_sel::LINE_SEL_NONE {
            return false;
        }
        self.set_selection(sink, look, host, may_redraw, no_reset)
    }

    /// Moves the selection's end to the cursor and sets the part of the
    /// selection that the shown screen has, in copy-mode-selection-style
    /// (`window_copy_set_selection`). Returns false when the whole
    /// selection is above or below the screen, where it is only hidden.
    /// With a rectangle and `may_redraw` the rows between the cursor and
    /// the end that does not follow it are drawn.
    pub(crate) fn set_selection<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        may_redraw: bool,
        no_reset: bool,
    ) -> bool {
        self.synchronize_cursor(no_reset, look.keys);

        // Adjust the selection.
        let (sx, sy, startrelpos) = self.adjust_selection(self.selx, self.sely);

        // Adjust the end of selection.
        let (endsx, endsy, endrelpos) = self.adjust_selection(self.endselx, self.endsely);

        // Selection is outside of the current screen
        if startrelpos == endrelpos
            && startrelpos != window_copy_rel_pos::WINDOW_COPY_REL_POS_ON_SCREEN
        {
            self.screen.hide_selection();
            return false;
        }

        // Set colours and selection. The gutter is never selected, and
        // the ends are columns of the shown screen.
        let width = self.line_number_width(look.line_numbers);
        let screen_sx = self.screen.grid.sx;
        let clipx = width.min(screen_sx.saturating_sub(1));
        let (sx, endsx) = if width != 0 {
            (
                CopyMode::cursor_offset(width, sx, screen_sx),
                CopyMode::cursor_offset(width, endsx, screen_sx),
            )
        } else {
            (sx, endsx)
        };
        self.screen.set_selection(
            sx,
            sy,
            endsx,
            endsy,
            u32::from(self.rectflag),
            clipx,
            self.modekeys,
            &look.selection,
        );

        if self.rectflag && may_redraw {
            // Can't rely on the caller to redraw the right lines for
            // rectangle selection - find the highest line and the number
            // of lines, and redraw just past that in both directions
            let cy = self.cy;
            if self.cursordrag == cursordrag::CURSORDRAG_ENDSEL {
                if sy < cy {
                    self.redraw_lines(sink, look, host, sy, cy - sy + 1);
                } else {
                    self.redraw_lines(sink, look, host, cy, sy - cy + 1);
                }
            } else if endsy < cy {
                self.redraw_lines(sink, look, host, endsy, cy - endsy + 1);
            } else {
                self.redraw_lines(sink, look, host, cy, endsy - cy + 1);
            }
        }

        true
    }

    /// Takes the selection away (`window_copy_clear_selection`) and
    /// brings a cursor past the end of its line back to the end, the last
    /// character with vi keys.
    pub(crate) fn clear_selection<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        self.screen.clear_selection();

        self.cursordrag = cursordrag::CURSORDRAG_NONE;
        self.lineflag = line_sel::LINE_SEL_NONE;
        self.selflag = selflag::SEL_CHAR;

        let py = self.cursor_line();
        let px = self.cursor_limit(py, self.rectflag, look.keys);
        if self.cx > px {
            self.update_cursor(sink, look, host, px, self.cy);
        }
    }

    /// Turns the rectangle selection on or off
    /// (`window_copy_rectangle_set`), brings a cursor past the end of
    /// its line back to the end (the last character with vi keys and no
    /// rectangle) and draws the screen.
    pub(crate) fn rectangle_set<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        rectflag: bool,
    ) {
        self.rectflag = rectflag;

        let py = self.cursor_line();
        let px = self.cursor_limit(py, self.rectflag, look.keys);
        if self.cx > px {
            self.update_cursor(sink, look, host, px, self.cy);
        }

        self.update_selection(sink, look, host, true, false);
        self.redraw_screen(sink, look, host);
    }

    /// Turns the rectangle selection on and ends a line selection (the
    /// `rectangle-on` command).
    pub(crate) fn rectangle_on<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        self.lineflag = line_sel::LINE_SEL_NONE;
        self.rectangle_set(sink, look, host, true);
    }

    /// Turns the rectangle selection off and ends a line selection (the
    /// `rectangle-off` command).
    pub(crate) fn rectangle_off<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        self.lineflag = line_sel::LINE_SEL_NONE;
        self.rectangle_set(sink, look, host, false);
    }

    /// Turns the rectangle selection on if it is off and off if it is on,
    /// and ends a line selection (the `rectangle-toggle` command).
    pub(crate) fn rectangle_toggle<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        self.lineflag = line_sel::LINE_SEL_NONE;
        self.rectangle_set(sink, look, host, !self.rectflag);
    }

    /// Lets the selection stand where it is: neither end follows the
    /// cursor any more (the `stop-selection` command).
    pub(crate) fn stop_selection(&mut self) {
        self.cursordrag = cursordrag::CURSORDRAG_NONE;
        self.lineflag = line_sel::LINE_SEL_NONE;
        self.selflag = selflag::SEL_CHAR;
    }

    /// Updates the selection as `update_selection` does, but when no
    /// end follows the cursor both ends stay where they are
    /// (`window_copy_update_selection_view`, 3.8).
    pub(crate) fn update_selection_view<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        may_redraw: bool,
        no_reset: bool,
    ) -> bool {
        if self.cursordrag != cursordrag::CURSORDRAG_NONE {
            return self.update_selection(sink, look, host, may_redraw, no_reset);
        }
        let ends = (self.selx, self.sely, self.endselx, self.endsely);
        let changed = self.update_selection(sink, look, host, may_redraw, true);
        (self.selx, self.sely, self.endselx, self.endsely) = ends;
        changed
    }

    /// Makes the selection one of characters, words or lines
    /// (selection-mode, 3.8): `kind` is char or c (also when there is
    /// none), word or w, line or l, in any case. Word reads
    /// `separators`. Line widens a selection there is to whole lines and
    /// sets it up as select-line does, so the cursor can go on from the
    /// end it is nearer. Says whether the screen is to be drawn again.
    pub(crate) fn selection_mode<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        kind: Option<&[u8]>,
        separators: &CStr,
    ) -> bool {
        let is = |names: &[&[u8]]| kind.is_some_and(|k| names.iter().any(|n| k.eq_ignore_ascii_case(n)));
        if kind.is_none() || is(&[b"char", b"c"]) {
            self.selflag = selflag::SEL_CHAR;
            return false;
        }
        if is(&[b"word", b"w"]) {
            self.separators = Some(separators.to_owned());
            self.selflag = selflag::SEL_WORD;
            return false;
        }
        if !is(&[b"line", b"l"]) {
            return false;
        }
        self.selflag = selflag::SEL_LINE;
        if self.screen.sel.is_none() {
            return false;
        }

        // Line selection normally starts with select-line, which sets
        // up the reset positions used when the cursor changes
        // direction. Do the same when changing an existing selection to
        // line mode.
        let (fx, fy) = if self.cursordrag == cursordrag::CURSORDRAG_SEL {
            (self.endselx, self.endsely)
        } else {
            (self.selx, self.sely)
        };

        let (mut sx, mut sy) = (self.selx, self.sely);
        let (mut ex, mut ey) = (self.endselx, self.endsely);
        if ey < sy || (ey == sy && ex < sx) {
            std::mem::swap(&mut sx, &mut ex);
            std::mem::swap(&mut sy, &mut ey);
        }
        let mut gr = GridReader::new(&mut self.backing.grid, sx, sy);
        gr.cursor_start_of_line(1);
        (sx, sy) = gr.cursor();
        let mut gr = GridReader::new(&mut self.backing.grid, ex, ey);
        gr.cursor_end_of_line(1, 0);
        (ex, ey) = gr.cursor();

        self.rectflag = false;
        (self.selrx, self.selx) = (sx, sx);
        (self.selry, self.sely) = (sy, sy);
        (self.endselrx, self.endselx) = (ex, ex);
        (self.endselry, self.endsely) = (ey, ey);

        let x = self.cx;
        let y = self.cursor_line();
        self.dx = fx;
        self.dy = fy;
        if self.cursordrag != cursordrag::CURSORDRAG_NONE && (y < fy || (y == fy && x < fx)) {
            self.lineflag = line_sel::LINE_SEL_RIGHT_LEFT;
            self.cursordrag = cursordrag::CURSORDRAG_SEL;
            self.scroll_to(sink, look, host, sx, sy, true);
        } else {
            self.lineflag = line_sel::LINE_SEL_LEFT_RIGHT;
            if self.cursordrag != cursordrag::CURSORDRAG_NONE {
                self.cursordrag = cursordrag::CURSORDRAG_ENDSEL;
                let x = self.cursor_limit(ey, false, look.keys);
                self.scroll_to(sink, look, host, x, ey, true);
            }
        }
        if self.cursordrag == cursordrag::CURSORDRAG_NONE {
            self.set_selection(sink, look, host, false, false);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::state::testing::{TestHost, look, mode, rows};
    use super::*;
    use crate::Colour;
    use crate::screen_::screen_selected;
    use crate::screen_writer::testing::Recorder;

    /// Five lines, of which a screen of three rows shows the last three.
    const LINES: [&str; 5] = [
        "alpha beta gamma",
        "one two",
        "three four five",
        "six",
        "seven eight",
    ];

    /// The selection on the shown screen: a `#` for a selected cell.
    fn selected(m: &CopyMode) -> Vec<String> {
        (0..m.screen.grid.sy)
            .map(|y| {
                (0..m.screen.grid.sx)
                    .map(|x| if screen_selected(&m.screen, x, y) { '#' } else { '.' })
                    .collect()
            })
            .collect()
    }

    /// A mode of 16 by 3 over `LINES`, drawn, with its sink and look.
    fn drawn() -> (CopyMode, Recorder, CopyLook) {
        let mut m = mode(16, 3, &LINES);
        let mut sink = Recorder::default();
        let vi = look(modekey::MODEKEY_VI);
        m.redraw_screen(&mut sink, &vi, &TestHost::default());
        (m, sink, vi)
    }

    #[test]
    fn a_selection_runs_from_its_start_to_the_cursor() {
        let (mut m, mut sink, vi) = drawn();
        assert!(!m.update_selection(&mut sink, &vi, &TestHost::default(), true, false));

        m.cx = 2;
        m.start_selection(&mut sink, &vi, &TestHost::default());
        assert_eq!((m.selx, m.sely), (2, 2));
        assert_eq!(selected(&m)[0], "..#.............");

        m.cx = 3;
        m.cy = 1;
        assert!(m.update_selection(&mut sink, &vi, &TestHost::default(), true, false));
        assert_eq!((m.endselx, m.endsely), (3, 3));
        assert_eq!(
            selected(&m),
            ["..##############", "####............", "................"]
        );
        // The selection is in the mode style.
        assert_eq!(m.screen.sel.as_ref().unwrap().cell.fg, Colour::from_raw(1));
    }

    #[test]
    fn with_emacs_keys_the_last_cell_is_left_out() {
        let mut m = mode(16, 3, &LINES);
        m.modekeys = modekey::MODEKEY_EMACS;
        let mut sink = Recorder::default();
        let emacs = look(modekey::MODEKEY_EMACS);
        m.start_selection(&mut sink, &emacs, &TestHost::default());
        m.cx = 3;
        m.update_selection(&mut sink, &emacs, &TestHost::default(), true, false);
        assert_eq!(selected(&m)[0], "###.............");
    }

    #[test]
    fn a_selection_that_starts_above_the_screen_starts_at_its_top() {
        let (mut m, mut sink, vi) = drawn();
        // From "beta" in the first line of the history to the cursor.
        m.oy = 2;
        m.cx = 6;
        m.start_selection(&mut sink, &vi, &TestHost::default());
        assert_eq!((m.selx, m.sely), (6, 0));
        m.oy = 0;
        m.cx = 1;
        m.cy = 1;
        assert!(m.update_selection(&mut sink, &vi, &TestHost::default(), false, false));
        assert_eq!(
            selected(&m),
            ["################", "##..............", "................"]
        );
    }

    #[test]
    fn a_selection_outside_the_screen_is_hidden() {
        let (mut m, mut sink, vi) = drawn();
        m.oy = 2;
        m.cx = 6;
        m.start_selection(&mut sink, &vi, &TestHost::default());
        // The selection stops following the cursor and the view leaves it.
        m.cursordrag = cursordrag::CURSORDRAG_NONE;
        m.endselx = 3;
        m.endsely = 1;
        m.oy = 0;
        assert!(!m.update_selection(&mut sink, &vi, &TestHost::default(), false, false));
        assert!(m.screen.sel.is_some());
        assert_eq!(selected(&m)[0], "................");
    }

    #[test]
    fn a_rectangle_selects_the_columns_between_its_corners() {
        let (mut m, mut sink, vi) = drawn();
        m.cx = 2;
        m.start_selection(&mut sink, &vi, &TestHost::default());
        m.cx = 5;
        m.cy = 2;
        m.rectangle_set(&mut sink, &vi, &TestHost::default(), true);
        assert!(m.rectflag);
        assert_eq!(
            selected(&m),
            ["..####..........", "..####..........", "..####.........."]
        );
        // The screen was drawn again and shows the same text.
        assert_eq!(rows(&m)[1], "six");

        m.rectangle_set(&mut sink, &vi, &TestHost::default(), false);
        assert_eq!(
            selected(&m),
            ["..##############", "################", "######.........."]
        );
    }

    #[test]
    fn a_rectangle_brings_the_cursor_back_to_the_end_of_its_line() {
        let (mut m, mut sink, vi) = drawn();
        // Row 1 is "six", the cursor stands past it.
        m.cx = 9;
        m.cy = 1;
        m.rectangle_set(&mut sink, &vi, &TestHost::default(), true);
        assert_eq!((m.cx, m.cy), (3, 1));
    }

    #[test]
    fn clearing_the_selection_resets_its_kind_and_the_cursor() {
        let (mut m, mut sink, vi) = drawn();
        m.cx = 9;
        m.cy = 1;
        m.start_selection(&mut sink, &vi, &TestHost::default());
        m.lineflag = line_sel::LINE_SEL_LEFT_RIGHT;
        m.selflag = selflag::SEL_LINE;

        m.clear_selection(&mut sink, &vi, &TestHost::default());
        assert!(m.screen.sel.is_none());
        assert!(m.cursordrag == cursordrag::CURSORDRAG_NONE);
        assert!(m.lineflag == line_sel::LINE_SEL_NONE);
        assert!(m.selflag == selflag::SEL_CHAR);
        // The last character with vi keys, after it with emacs keys.
        assert_eq!((m.cx, m.cy), (2, 1));
        assert!(!m.update_selection(&mut sink, &vi, &TestHost::default(), true, false));

        m.cx = 9;
        let emacs = look(modekey::MODEKEY_EMACS);
        m.clear_selection(&mut sink, &emacs, &TestHost::default());
        assert_eq!((m.cx, m.cy), (3, 1));
    }

    #[test]
    fn word_ends_are_found_on_the_backing_screen() {
        let mut m = mode(16, 3, &LINES);
        // The cursor on the "u" of "four" in "three four five".
        m.cx = 8;
        assert_eq!(m.previous_word_pos(c""), (6, 2));
        assert_eq!(m.next_word_end_pos(c"", modekey::MODEKEY_VI), (9, 2));
        assert_eq!(m.next_word_end_pos(c"", modekey::MODEKEY_EMACS), (10, 2));
    }

    #[test]
    fn a_word_selection_grows_by_words_on_either_side() {
        let (mut m, mut sink, vi) = drawn();
        // "four" was selected by a double click: columns 6 to 9 of line 2.
        m.separators = Some(c"".to_owned());
        m.selflag = selflag::SEL_WORD;
        m.lineflag = line_sel::LINE_SEL_LEFT_RIGHT;
        (m.dx, m.dy) = (6, 2);
        (m.selrx, m.selry) = (6, 2);
        (m.endselrx, m.endselry) = (9, 2);
        m.cx = 6;
        m.start_selection(&mut sink, &vi, &TestHost::default());
        assert_eq!(selected(&m)[0], "......####......");

        // The cursor moves into "five": the end goes to the word's end.
        m.cx = 12;
        assert!(m.update_selection(&mut sink, &vi, &TestHost::default(), true, false));
        assert_eq!(selected(&m)[0], "......#########.");

        // The cursor moves into "three": the start goes to the word's
        // start and the end back to the end of "four".
        m.cx = 2;
        assert!(m.update_selection(&mut sink, &vi, &TestHost::default(), true, false));
        assert_eq!((m.selx, m.sely), (0, 2));
        assert_eq!((m.endselx, m.endsely), (9, 2));
        assert_eq!(selected(&m)[0], "##########......");
    }

    #[test]
    fn a_line_selection_grows_by_lines() {
        let (mut m, mut sink, vi) = drawn();
        // Line 3 ("six") was selected.
        m.selflag = selflag::SEL_LINE;
        m.lineflag = line_sel::LINE_SEL_LEFT_RIGHT;
        (m.dx, m.dy) = (0, 3);
        (m.selrx, m.selry) = (0, 3);
        (m.endselrx, m.endselry) = (3, 3);
        m.cy = 1;
        m.start_selection(&mut sink, &vi, &TestHost::default());
        assert_eq!(selected(&m)[1], "####............");

        // Down: the end goes to the end of the cursor's line.
        m.cx = 2;
        m.cy = 2;
        m.update_selection(&mut sink, &vi, &TestHost::default(), true, false);
        assert_eq!((m.endselx, m.endsely), (11, 4));
        assert_eq!(selected(&m)[2], "############....");

        // Up: the start goes to the start of the cursor's line.
        m.cy = 0;
        m.update_selection(&mut sink, &vi, &TestHost::default(), true, false);
        assert_eq!((m.selx, m.sely), (0, 2));
        assert_eq!((m.endselx, m.endsely), (3, 3));
        assert_eq!(
            selected(&m),
            ["################", "####............", "................"]
        );
    }
}
