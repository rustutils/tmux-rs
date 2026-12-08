//! How the cursor of copy mode moves.
//!
//! The methods here are window-copy.c's motions over a `CopyMode`: the
//! cursor keys, words, jumps to a character, matching brackets,
//! paragraphs, pages, prompts, lines by number, the mark and the other
//! end of the selection. They also hold the commands whose whole work is
//! a motion (the top, middle and bottom line, the ends of the history,
//! selecting a line or a word).
//!
//! A motion works out the new place on the backing screen, mostly with a
//! `GridReader`, then scrolls until the place is shown and draws what
//! changed, in C's order. Option values come in with the `CopyLook`
//! (`mode-keys`) or as arguments (the word separators). A motion that
//! can end the mode says so in what it returns, and the adapter acts on
//! it.
//!
//! Sums of unsigned numbers are written as window-copy.c has them. Where
//! C's sum wraps and still comes out right the code says so and uses the
//! wrapping operations.

#![forbid(unsafe_code)]

use std::ffi::CStr;

use super::state::{
    CopyHost, CopyLook, CopyMode, Recentre, cursordrag, line_sel, selflag, window_copy,
};
use crate::screen_writer::WriterSink;
use crate::{GridFlag, GridLineFlag, GridReader, WHITESPACE, modekey};

/// The opening brackets the bracket motions know, with C's terminator: a
/// cell that holds a NUL byte counts as found, as with `strchr`.
const OPEN: [u8; 4] = *b"{[(\0";
/// The closing brackets, in the order of `OPEN`.
const CLOSE: [u8; 4] = *b"}])\0";

impl CopyMode {
    /// Moves a page or half a page into the history
    /// (`window_copy_pageup1`). A page is the screen less two rows. At
    /// the top of the history the cursor moves up instead. The cursor
    /// keeps the column it wants (`lastcx`) and is brought back to the
    /// end of a shorter line.
    pub(crate) fn pageup<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        half_page: bool,
    ) {
        let oy = self.backing.grid.hsize + self.cy - self.oy;
        let ox = self.find_length(oy);

        if self.cx != ox {
            self.lastcx = self.cx;
            self.lastsx = ox;
        }
        self.cx = self.lastcx;

        let mut n = 1;
        if self.screen.grid.sy > 2 {
            if half_page {
                n = self.screen.grid.sy / 2;
            } else {
                n = self.screen.grid.sy - 2;
            }
        }

        if self.oy + n > self.backing.grid.hsize {
            self.oy = self.backing.grid.hsize;
            if self.cy < n {
                self.cy = 0;
            } else {
                self.cy -= n;
            }
        } else {
            self.oy += n;
        }

        if self.screen.sel.is_none() || !self.rectflag {
            let py = self.backing.grid.hsize + self.cy - self.oy;
            let px = self.find_length(py);
            if (self.cx >= self.lastsx && self.cx != px) || self.cx > px {
                self.cursor_end_of_line(sink, look, host);
            }
        }

        self.search_marks_again(sink, host);
        self.update_selection(sink, look, host, true, false);
        self.redraw_screen(sink, look, host);
    }

    /// Moves a page or half a page towards the end
    /// (`window_copy_pagedown1`). At the end the cursor moves down
    /// instead. Returns true when the mode is to end: `scroll_exit` is
    /// set and the view reached the end. Nothing is drawn then.
    #[must_use]
    pub(crate) fn pagedown<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        half_page: bool,
        scroll_exit: bool,
    ) -> bool {
        let oy = self.backing.grid.hsize + self.cy - self.oy;
        let ox = self.find_length(oy);

        if self.cx != ox {
            self.lastcx = self.cx;
            self.lastsx = ox;
        }
        self.cx = self.lastcx;

        let mut n = 1;
        if self.screen.grid.sy > 2 {
            if half_page {
                n = self.screen.grid.sy / 2;
            } else {
                n = self.screen.grid.sy - 2;
            }
        }

        if self.oy < n {
            // The offset is 0 before the cursor's rows are counted, as in
            // C: the cursor moves by the whole page.
            self.oy = 0;
            if self.cy + (n - self.oy) >= self.backing.grid.sy {
                self.cy = self.backing.grid.sy - 1;
            } else {
                self.cy += n - self.oy;
            }
        } else {
            self.oy -= n;
        }

        if self.screen.sel.is_none() || !self.rectflag {
            let py = self.backing.grid.hsize + self.cy - self.oy;
            let px = self.find_length(py);
            if (self.cx >= self.lastsx && self.cx != px) || self.cx > px {
                self.cursor_end_of_line(sink, look, host);
            }
        }

        if scroll_exit && self.oy == 0 {
            return true;
        }
        self.search_marks_again(sink, host);
        self.update_selection(sink, look, host, true, false);
        self.redraw_screen(sink, look, host);

        false
    }

    /// Moves to the empty line before the paragraph the cursor is in or
    /// after (`window_copy_previous_paragraph`).
    pub(crate) fn previous_paragraph<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        let mut oy = self.backing.grid.hsize + self.cy - self.oy;

        while oy > 0 && self.find_length(oy) == 0 {
            oy -= 1;
        }

        while oy > 0 && self.find_length(oy) > 0 {
            oy -= 1;
        }

        self.scroll_to(sink, look, host, 0, oy, false);
    }

    /// Moves to the empty line after the paragraph the cursor is in or
    /// before, or to the end of the last line
    /// (`window_copy_next_paragraph`).
    pub(crate) fn next_paragraph<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        let mut oy = self.backing.grid.hsize + self.cy - self.oy;
        let maxy = self.backing.grid.hsize + self.screen.grid.sy - 1;

        while oy < maxy && self.find_length(oy) == 0 {
            oy += 1;
        }

        while oy < maxy && self.find_length(oy) > 0 {
            oy += 1;
        }

        let ox = self.find_length(oy);
        self.scroll_to(sink, look, host, ox, oy, false);
    }

    /// Puts the cursor at column `px` of the absolute line `py`
    /// (`window_copy_scroll_to`). A line that is not shown is scrolled
    /// to, with a quarter of the screen below it where the content
    /// allows. With `no_redraw` neither the search marks are made again
    /// nor the screen drawn.
    pub(crate) fn scroll_to<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        px: u32,
        py: u32,
        no_redraw: bool,
    ) {
        let (hsize, sy) = (self.backing.grid.hsize, self.backing.grid.sy);

        self.cx = px;

        if py >= hsize - self.oy && py < hsize - self.oy + sy {
            self.cy = py - (hsize - self.oy);
        } else {
            // At least one row: with no gap (a screen of fewer than four
            // rows) the last case below puts the cursor on row `sy`,
            // under the screen. 3.8 has that fault.
            let gap = (sy / 4).max(1);
            let offset;
            if py < sy {
                offset = 0;
                self.cy = py;
            } else if py > hsize + sy - gap {
                offset = hsize;
                self.cy = py - hsize;
            } else {
                offset = py + gap - sy;
                self.cy = py - offset;
            }
            self.oy = hsize - offset;
        }

        if !no_redraw {
            self.search_marks_again(sink, host);
        }
        self.update_selection(sink, look, host, true, false);
        if !no_redraw {
            self.redraw_screen(sink, look, host);
        }
    }

    /// Scrolls so that the cursor's line is on row `to` and keeps the
    /// cursor on its line (`window_copy_cmd_scroll_to`, the scroll-top,
    /// scroll-middle and scroll-bottom commands). Nothing moves when the
    /// content does not reach that far. The caller draws the screen.
    pub(crate) fn scroll_cursor_to<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        to: u32,
    ) {
        let scroll_up: i32 = self.cy as i32 - to as i32;
        let delta: u32 = scroll_up.unsigned_abs();
        let oy = self.backing.grid.hsize - self.oy;

        // oy is the maximum scroll down amount, while self.oy is the
        // maximum scroll up amount.
        if scroll_up > 0 && self.oy >= delta {
            self.scroll_up(sink, look, host, delta);
            self.cy -= delta;
        } else if scroll_up < 0 && oy >= delta {
            self.scroll_down(sink, look, host, delta);
            self.cy += delta;
        }

        self.update_selection(sink, look, host, false, false);
    }

    /// The row that the scroll-middle command puts the cursor's line on
    /// and the middle-line command the cursor.
    pub(crate) fn middle_row(&self) -> u32 {
        (self.screen.grid.sy - 1) / 2
    }

    /// The last row of the shown screen.
    pub(crate) fn bottom_row(&self) -> u32 {
        self.screen.grid.sy - 1
    }

    /// Scrolls so that `linestr` lines of the history are below the
    /// screen (`window_copy_goto_line`). A number below 0 or above the
    /// history's size is the top of the history. With absolute line
    /// numbers shown `linestr` is the number of the line to show at the
    /// top, counted from 1 at the top of the history. Text that is not a
    /// number of at least -1 changes nothing.
    pub(crate) fn goto_line<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        linestr: &[u8],
    ) {
        let Some(mut lineno) = std::str::from_utf8(linestr)
            .ok()
            .and_then(|text| tmux_compat::strtonum_(text, -1, i32::MAX).ok())
        else {
            return;
        };
        let hsize = self.backing.grid.hsize;
        if self.line_number_is_absolute(look.line_numbers) {
            // The number of a line from the top, as the gutter shows it.
            let line = (lineno.max(1) as u32).min(hsize + 1);
            self.oy = hsize - (line - 1);
        } else {
            if lineno < 0 || lineno as u32 > hsize {
                lineno = hsize as i32;
            }
            self.oy = lineno as u32;
        }
        self.update_selection(sink, look, host, true, false);
        self.redraw_screen(sink, look, host);
    }

    /// Moves to the start of the line, of the first one if it is wrapped
    /// (`window_copy_cursor_start_of_line`).
    pub(crate) fn cursor_start_of_line<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        let px = self.cx;
        let hsize = self.backing.grid.hsize;
        let py = hsize + self.cy - self.oy;
        let oldy = self.cy;

        let mut gr = GridReader::new(&mut self.backing.grid, px, py);
        gr.cursor_start_of_line(1);
        let (px, py) = gr.cursor();
        self.acquire_cursor_up(sink, look, host, hsize, self.oy, oldy, px, py);
    }

    /// Moves to the first character of the line that is not a space
    /// (`window_copy_cursor_back_to_indentation`).
    pub(crate) fn cursor_back_to_indentation<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        let px = self.cx;
        let hsize = self.backing.grid.hsize;
        let py = hsize + self.cy - self.oy;
        let oldy = self.cy;

        let mut gr = GridReader::new(&mut self.backing.grid, px, py);
        gr.cursor_back_to_indentation();
        let (px, py) = gr.cursor();
        self.acquire_cursor_up(sink, look, host, hsize, self.oy, oldy, px, py);
    }

    /// Moves to the end of the line, of the last one if it is wrapped
    /// (`window_copy_cursor_end_of_line`). With a rectangle selection
    /// the end is the last column of the screen, otherwise the cursor
    /// limit of the line (the last character with vi keys).
    pub(crate) fn cursor_end_of_line<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        let px = self.cx;
        let hsize = self.backing.grid.hsize;
        let sy = self.backing.grid.sy;
        let py = hsize + self.cy - self.oy;
        let oldy = self.cy;

        let all = self.screen.sel.is_some() && self.rectflag;
        let mut gr = GridReader::new(&mut self.backing.grid, px, py);
        if all {
            gr.cursor_end_of_line(1, 1);
        } else {
            gr.cursor_end_of_line(1, 0);
        }
        let (mut px, py) = gr.cursor();
        if !all {
            px = self.cursor_limit(py, false, look.keys);
        }
        self.acquire_cursor_down(sink, look, host, hsize, sy, self.oy, oldy, px, py, false);
    }

    /// Moves the cursor to the other end of the selection, which then
    /// is the end that follows it (`window_copy_other_end`). Nothing
    /// happens without a selection.
    pub(crate) fn other_end<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        if self.screen.sel.is_none() && self.lineflag == line_sel::LINE_SEL_NONE {
            return;
        }

        if self.lineflag == line_sel::LINE_SEL_LEFT_RIGHT {
            self.lineflag = line_sel::LINE_SEL_RIGHT_LEFT;
        } else if self.lineflag == line_sel::LINE_SEL_RIGHT_LEFT {
            self.lineflag = line_sel::LINE_SEL_LEFT_RIGHT;
        }

        match self.cursordrag {
            cursordrag::CURSORDRAG_NONE | cursordrag::CURSORDRAG_SEL => {
                self.cursordrag = cursordrag::CURSORDRAG_ENDSEL;
            }
            cursordrag::CURSORDRAG_ENDSEL => self.cursordrag = cursordrag::CURSORDRAG_SEL,
        }

        let mut selx = self.endselx;
        let mut sely = self.endsely;
        if self.cursordrag == cursordrag::CURSORDRAG_SEL {
            selx = self.selx;
            sely = self.sely;
        }

        let cy = self.cy;
        let yy = self.backing.grid.hsize + self.cy - self.oy;
        let sy = self.screen.grid.sy;

        self.cx = selx;

        let hsize = self.backing.grid.hsize;
        if sely < hsize - self.oy {
            // above
            self.oy = hsize - sely;
            self.cy = 0;
        } else if sely >= hsize - self.oy + sy {
            // below. 3.8 compares with `>` and so takes the line just
            // under the bottom row as shown, which puts the cursor on
            // row `sy`, under the screen.
            // sely is past hsize here: add before subtracting, C's
            // unsigned sum wraps and comes out the same.
            self.oy = hsize + sy - 1 - sely;
            self.cy = sy - 1;
        } else {
            self.cy = cy + sely - yy;
        }
        let yy = self.backing.grid.hsize + self.cy - self.oy;
        self.cx = self.cx.min(self.cursor_limit(yy, self.rectflag, look.keys));

        self.update_selection(sink, look, host, true, true);
        self.redraw_screen(sink, look, host);
    }

    /// Moves one character left, to the end of the line before at the
    /// start of a line (`window_copy_cursor_left`).
    pub(crate) fn cursor_left<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        let px = self.cx;
        let hsize = self.backing.grid.hsize;
        let py = hsize + self.cy - self.oy;
        let oldy = self.cy;

        let mut gr = GridReader::new(&mut self.backing.grid, px, py);
        gr.cursor_left(1);
        let (px, py) = gr.cursor();
        self.acquire_cursor_up(sink, look, host, hsize, self.oy, oldy, px, py);
    }

    /// Moves one character right, to the start of the next line at the
    /// end of a line (`window_copy_cursor_right`). With `all` the end of
    /// a line is the last column of the screen, for a rectangle
    /// selection.
    pub(crate) fn cursor_right<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        all: bool,
    ) {
        let px = self.cx;
        let hsize = self.backing.grid.hsize;
        let sy = self.backing.grid.sy;
        let py = hsize + self.cy - self.oy;
        let oldy = self.cy;

        let mut gr = GridReader::new(&mut self.backing.grid, px, py);
        gr.cursor_right(1, i32::from(all), look.keys != modekey::MODEKEY_VI);
        let (px, py) = gr.cursor();
        self.acquire_cursor_down(sink, look, host, hsize, sy, self.oy, oldy, px, py, false);
    }

    /// Draws the cursor's row and the one below it, if there is one.
    /// `window_copy_cursor_up` does this after it moved.
    fn redraw_cursor_rows<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        if self.cy == self.screen.grid.sy - 1 {
            self.redraw_lines(sink, look, host, self.cy, 1);
        } else {
            self.redraw_lines(sink, look, host, self.cy, 2);
        }
    }

    /// What `window_copy_cursor_up` and `window_copy_cursor_down` do
    /// after the cursor changed its row: a cursor past the end of its
    /// new line comes back to the end, and while lines are selected it
    /// goes to the end of the selection's side.
    fn cursor_settle<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        norectsel: bool,
    ) {
        if norectsel {
            let py = self.backing.grid.hsize + self.cy - self.oy;
            let px = self.find_length(py);
            if (self.cx >= self.lastsx && self.cx != px) || self.cx > px {
                self.update_cursor(sink, look, host, px, self.cy);
                if self.update_selection(sink, look, host, true, false) {
                    self.redraw_lines(sink, look, host, self.cy, 1);
                }
            }
        }

        if self.lineflag == line_sel::LINE_SEL_LEFT_RIGHT {
            let py = self.backing.grid.hsize + self.cy - self.oy;
            let px = if self.rectflag {
                self.backing.grid.sx
            } else {
                self.find_length(py)
            };
            self.update_cursor(sink, look, host, px, self.cy);
            if self.update_selection(sink, look, host, true, false) {
                self.redraw_lines(sink, look, host, self.cy, 1);
            }
        } else if self.lineflag == line_sel::LINE_SEL_RIGHT_LEFT {
            self.update_cursor(sink, look, host, 0, self.cy);
            if self.update_selection(sink, look, host, true, false) {
                self.redraw_lines(sink, look, host, self.cy, 1);
            }
        }
    }

    /// Moves one row up (`window_copy_cursor_up`). On the top row, or
    /// with `scroll_only`, the view scrolls a line into the history
    /// instead. The cursor goes to the column it wants (`lastcx`).
    pub(crate) fn cursor_up<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        scroll_only: bool,
    ) {
        let norectsel = self.screen.sel.is_none() || !self.rectflag;
        let oy = self.backing.grid.hsize + self.cy - self.oy;
        let ox = self.find_length(oy);
        if norectsel && self.cx != ox {
            self.lastcx = self.cx;
            self.lastsx = ox;
        }

        if self.lineflag == line_sel::LINE_SEL_LEFT_RIGHT && oy == self.sely {
            self.other_end(sink, look, host);
        }

        // With vi keys the cursor stays on its line of text while the
        // view moves (3.8): a row down, which the scroll takes back.
        if scroll_only && look.keys == modekey::MODEKEY_VI && self.cy < self.screen.grid.sy - 1 {
            self.update_cursor(sink, look, host, self.cx, self.cy + 1);
        }

        if scroll_only || self.cy == 0 {
            if norectsel {
                self.cx = self.lastcx;
            }
            self.scroll_down(sink, look, host, 1);
            if scroll_only {
                self.redraw_cursor_rows(sink, look, host);
            }
        } else {
            if norectsel {
                self.update_cursor(sink, look, host, self.lastcx, self.cy - 1);
            } else {
                self.update_cursor(sink, look, host, self.cx, self.cy - 1);
            }
            if self.update_selection(sink, look, host, true, false) {
                self.redraw_cursor_rows(sink, look, host);
            }
        }

        self.cursor_settle(sink, look, host, norectsel);
    }

    /// Moves one row down (`window_copy_cursor_down`). On the bottom
    /// row, or with `scroll_only`, the view scrolls a line towards the
    /// end instead. The cursor goes to the column it wants (`lastcx`).
    pub(crate) fn cursor_down<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        scroll_only: bool,
    ) {
        let norectsel = self.screen.sel.is_none() || !self.rectflag;
        let oy = self.backing.grid.hsize + self.cy - self.oy;
        let ox = self.find_length(oy);
        if norectsel && self.cx != ox {
            self.lastcx = self.cx;
            self.lastsx = ox;
        }

        if self.lineflag == line_sel::LINE_SEL_RIGHT_LEFT && oy == self.endsely {
            self.other_end(sink, look, host);
        }

        // With vi keys the cursor stays on its line of text while the
        // view moves (3.8): a row up, which the scroll takes back.
        if scroll_only && look.keys == modekey::MODEKEY_VI && self.cy > 0 {
            self.update_cursor(sink, look, host, self.cx, self.cy - 1);
        }

        if scroll_only || self.cy == self.screen.grid.sy - 1 {
            if norectsel {
                self.cx = self.lastcx;
            }
            self.scroll_up(sink, look, host, 1);
            if scroll_only && self.cy > 0 {
                self.redraw_lines(sink, look, host, self.cy - 1, 2);
            }
        } else {
            if norectsel {
                self.update_cursor(sink, look, host, self.lastcx, self.cy + 1);
            } else {
                self.update_cursor(sink, look, host, self.cx, self.cy + 1);
            }
            if self.update_selection(sink, look, host, true, false) {
                self.redraw_lines(sink, look, host, self.cy - 1, 2);
            }
        }

        self.cursor_settle(sink, look, host, norectsel);
    }

    /// Moves forward to the jump's character on the cursor's line
    /// (`window_copy_cursor_jump`). Panics before the first jump set
    /// its character.
    pub(crate) fn cursor_jump<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        let px = self.cx + 1;
        let hsize = self.backing.grid.hsize;
        let sy = self.backing.grid.sy;
        let py = hsize + self.cy - self.oy;
        let oldy = self.cy;
        let jumpchar = self.jumpchar.expect("a jump has its character");

        let mut gr = GridReader::new(&mut self.backing.grid, px, py);
        if gr.cursor_jump(&jumpchar) {
            let (px, py) = gr.cursor();
            self.acquire_cursor_down(sink, look, host, hsize, sy, self.oy, oldy, px, py, false);
        }
    }

    /// Moves back to the jump's character on the cursor's line
    /// (`window_copy_cursor_jump_back`).
    pub(crate) fn cursor_jump_back<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        let px = self.cx;
        let hsize = self.backing.grid.hsize;
        let py = hsize + self.cy - self.oy;
        let oldy = self.cy;
        let jumpchar = self.jumpchar.expect("a jump has its character");

        let mut gr = GridReader::new(&mut self.backing.grid, px, py);
        gr.cursor_left(0);
        if gr.cursor_jump_back(&jumpchar) {
            let (px, py) = gr.cursor();
            self.acquire_cursor_up(sink, look, host, hsize, self.oy, oldy, px, py);
        }
    }

    /// Moves forward to the character before the jump's character
    /// (`window_copy_cursor_jump_to`).
    pub(crate) fn cursor_jump_to<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        let px = self.cx + 2;
        let hsize = self.backing.grid.hsize;
        let sy = self.backing.grid.sy;
        let py = hsize + self.cy - self.oy;
        let oldy = self.cy;
        let jumpchar = self.jumpchar.expect("a jump has its character");

        let mut gr = GridReader::new(&mut self.backing.grid, px, py);
        if gr.cursor_jump(&jumpchar) {
            gr.cursor_left(1);
            let (px, py) = gr.cursor();
            self.acquire_cursor_down(sink, look, host, hsize, sy, self.oy, oldy, px, py, false);
        }
    }

    /// Moves back to the character after the jump's character
    /// (`window_copy_cursor_jump_to_back`).
    pub(crate) fn cursor_jump_to_back<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        let px = self.cx;
        let hsize = self.backing.grid.hsize;
        let py = hsize + self.cy - self.oy;
        let oldy = self.cy;
        let jumpchar = self.jumpchar.expect("a jump has its character");

        let mut gr = GridReader::new(&mut self.backing.grid, px, py);
        gr.cursor_left(0);
        gr.cursor_left(0);
        if gr.cursor_jump_back(&jumpchar) {
            gr.cursor_right(1, 0, look.keys != modekey::MODEKEY_VI);
            let (px, py) = gr.cursor();
            self.acquire_cursor_up(sink, look, host, hsize, self.oy, oldy, px, py);
        }
    }

    /// Does the last jump again, `np` times (the `jump-again` command).
    /// Nothing happens before the first jump.
    pub(crate) fn jump_again<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        np: u32,
    ) {
        for _ in 0..np {
            match self.jumptype {
                window_copy::WINDOW_COPY_JUMPFORWARD => self.cursor_jump(sink, look, host),
                window_copy::WINDOW_COPY_JUMPBACKWARD => self.cursor_jump_back(sink, look, host),
                window_copy::WINDOW_COPY_JUMPTOFORWARD => self.cursor_jump_to(sink, look, host),
                window_copy::WINDOW_COPY_JUMPTOBACKWARD => {
                    self.cursor_jump_to_back(sink, look, host);
                }
                _ => (),
            }
        }
    }

    /// Does the last jump in the other direction, `np` times (the
    /// `jump-reverse` command). Nothing happens before the first jump.
    pub(crate) fn jump_reverse<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        np: u32,
    ) {
        for _ in 0..np {
            match self.jumptype {
                window_copy::WINDOW_COPY_JUMPFORWARD => self.cursor_jump_back(sink, look, host),
                window_copy::WINDOW_COPY_JUMPBACKWARD => self.cursor_jump(sink, look, host),
                window_copy::WINDOW_COPY_JUMPTOFORWARD => {
                    self.cursor_jump_to_back(sink, look, host);
                }
                window_copy::WINDOW_COPY_JUMPTOBACKWARD => self.cursor_jump_to(sink, look, host),
                _ => (),
            }
        }
    }

    /// Moves to the start of the next word
    /// (`window_copy_cursor_next_word`). `separators` are the characters
    /// that are words of their own.
    pub(crate) fn cursor_next_word<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        separators: &CStr,
    ) {
        let px = self.cx;
        let hsize = self.backing.grid.hsize;
        let sy = self.backing.grid.sy;
        let py = hsize + self.cy - self.oy;
        let oldy = self.cy;

        let mut gr = GridReader::new(&mut self.backing.grid, px, py);
        gr.cursor_next_word(separators);
        let (px, py) = gr.cursor();
        self.acquire_cursor_down(sink, look, host, hsize, sy, self.oy, oldy, px, py, false);
    }

    /// Moves to the next place where a word ends
    /// (`window_copy_cursor_next_word_end`): its last character with vi
    /// keys, the cell after it with emacs keys. `no_reset` is passed on
    /// to the selection's update.
    pub(crate) fn cursor_next_word_end<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        separators: &CStr,
        no_reset: bool,
    ) {
        let px = self.cx;
        let hsize = self.backing.grid.hsize;
        let sy = self.backing.grid.sy;
        let py = hsize + self.cy - self.oy;
        let oldy = self.cy;

        let mut gr = GridReader::new(&mut self.backing.grid, px, py);
        if look.keys == modekey::MODEKEY_VI {
            if !gr.in_set(WHITESPACE) {
                gr.cursor_right(0, 0, false);
            }
            gr.cursor_next_word_end(separators);
            gr.cursor_left(1);
        } else {
            gr.cursor_next_word_end(separators);
        }
        let (px, py) = gr.cursor();
        self.acquire_cursor_down(sink, look, host, hsize, sy, self.oy, oldy, px, py, no_reset);
    }

    /// Moves to the previous place where a word begins
    /// (`window_copy_cursor_previous_word`). `already` is what the
    /// reader takes as passed before it starts. With emacs keys the
    /// motion stops at the end of the line before.
    pub(crate) fn cursor_previous_word<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        separators: &CStr,
        already: i32,
    ) {
        let stop_at_eol = look.keys == modekey::MODEKEY_EMACS;

        let px = self.cx;
        let hsize = self.backing.grid.hsize;
        let py = hsize + self.cy - self.oy;
        let oldy = self.cy;

        let mut gr = GridReader::new(&mut self.backing.grid, px, py);
        gr.cursor_previous_word(separators, already, stop_at_eol);
        let (px, py) = gr.cursor();
        self.acquire_cursor_up(sink, look, host, hsize, self.oy, oldy, px, py);
    }

    /// Moves to the bracket that opens what the closing bracket at the
    /// cursor closes, `np` times (the `previous-matching-bracket`
    /// command). Away from a bracket, emacs keys try the cell before
    /// and then move a word back, vi keys do nothing.
    pub(crate) fn previous_matching_bracket<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        mut np: u32,
    ) {
        let mut found: u8 = b'\0';

        'outer: while np != 0 {
            // Get cursor position and line length.
            let mut px = self.cx;
            let mut py = self.backing.grid.hsize + self.cy - self.oy;
            let mut xx = self.find_length(py);
            if xx == 0 {
                break;
            }

            // Get the current character. If not on a bracket, try the
            // previous. If still not, then behave like previous-word.
            let mut tried = false;
            'retry: loop {
                let mut gc = self.backing.grid.get_cell(px, py);
                let cp = if gc.data.size != 1 || gc.flags.intersects(GridFlag::PADDING) {
                    None
                } else {
                    found = gc.data.data[0];
                    CLOSE.iter().position(|&b| b == found)
                };
                let Some(cp) = cp else {
                    if self.modekeys == modekey::MODEKEY_EMACS {
                        if !tried && px > 0 {
                            px -= 1;
                            tried = true;
                            continue 'retry;
                        }
                        self.cursor_previous_word(sink, look, host, c"}])", 1);
                    }

                    np -= 1;
                    continue 'outer;
                };
                let start = OPEN[cp];

                // Walk backward until the matching bracket is reached.
                let mut n: u32 = 1;
                let mut failed = false;
                loop {
                    if px == 0 {
                        if py == 0 {
                            failed = true;
                            break;
                        }
                        loop {
                            py -= 1;
                            xx = self.find_length(py);
                            if !(xx == 0 && py > 0) {
                                break;
                            }
                        }
                        if xx == 0 && py == 0 {
                            failed = true;
                            break;
                        }
                        px = xx - 1;
                    } else {
                        px -= 1;
                    }

                    gc = self.backing.grid.get_cell(px, py);
                    if gc.data.size == 1 && !gc.flags.intersects(GridFlag::PADDING) {
                        if gc.data.data[0] == found {
                            n += 1;
                        } else if gc.data.data[0] == start {
                            n -= 1;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }

                // Move the cursor to the found location if any.
                if !failed {
                    self.scroll_to(sink, look, host, px, py, false);
                }
                break;
            }
            np -= 1;
        }
    }

    /// Moves to the bracket that closes what the opening bracket at the
    /// cursor opens, `np` times (the `next-matching-bracket` command).
    /// With vi keys a closing bracket at the cursor moves to its opening
    /// one, and away from a bracket the next one on the line is looked
    /// for. Emacs keys try the next cell and then move to the end of the
    /// word.
    pub(crate) fn next_matching_bracket<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        mut np: u32,
    ) {
        // The whole prefix again for each closing bracket, as in C, where
        // the other command runs with the same state.
        let prefix = np;
        let mut found: u8 = b'\0';

        'outer: while np != 0 {
            // Get cursor position and line length.
            let mut px = self.cx;
            let mut py = self.backing.grid.hsize + self.cy - self.oy;
            let mut xx = self.find_length(py);
            let yy = self.backing.grid.hsize + self.backing.grid.sy - 1;
            if xx == 0 {
                break;
            }

            // Get the current character. If not on a bracket, try the
            // next. If still not, then behave like next-word.
            let mut tried = false;
            'retry: loop {
                let mut gc = self.backing.grid.get_cell(px, py);
                let cp = if gc.data.size != 1 || gc.flags.intersects(GridFlag::PADDING) {
                    None
                } else {
                    found = gc.data.data[0];

                    // In vi mode, attempt to move to previous bracket if a
                    // closing bracket is found first. If this fails,
                    // return to the original cursor position.
                    if CLOSE.contains(&found) && self.modekeys == modekey::MODEKEY_VI {
                        let sx = self.cx;
                        let sy = self.backing.grid.hsize + self.cy - self.oy;

                        self.scroll_to(sink, look, host, px, py, false);
                        self.previous_matching_bracket(sink, look, host, prefix);

                        px = self.cx;
                        py = self.backing.grid.hsize + self.cy - self.oy;
                        gc = self.backing.grid.get_cell(px, py);
                        if gc.data.size == 1
                            && !gc.flags.intersects(GridFlag::PADDING)
                            && CLOSE.contains(&gc.data.data[0])
                        {
                            self.scroll_to(sink, look, host, sx, sy, false);
                        }
                        break;
                    }

                    OPEN.iter().position(|&b| b == found)
                };
                let Some(cp) = cp else {
                    if self.modekeys == modekey::MODEKEY_EMACS {
                        if !tried && px <= xx {
                            px += 1;
                            tried = true;
                            continue 'retry;
                        }
                        self.cursor_next_word_end(sink, look, host, c"{[(", false);
                        np -= 1;
                        continue 'outer;
                    }
                    // For vi, continue searching for bracket until EOL.
                    if px > xx {
                        if py == yy {
                            np -= 1;
                            continue 'outer;
                        }
                        let sx = self.backing.grid.sx;
                        let gl = self.backing.grid.get_line(py);
                        if !gl.flags.intersects(GridLineFlag::WRAPPED) {
                            np -= 1;
                            continue 'outer;
                        }
                        if gl.celldata.len() as u32 > sx {
                            np -= 1;
                            continue 'outer;
                        }
                        px = 0;
                        py += 1;
                        xx = self.find_length(py);
                    } else {
                        px += 1;
                    }
                    continue 'retry;
                };
                let end = CLOSE[cp];

                // Walk forward until the matching bracket is reached.
                let mut n = 1;
                let mut failed = false;
                loop {
                    if px > xx {
                        if py == yy {
                            failed = true;
                            break;
                        }
                        px = 0;
                        py += 1;
                        xx = self.find_length(py);
                    } else {
                        px += 1;
                    }

                    gc = self.backing.grid.get_cell(px, py);
                    if gc.data.size == 1 && !gc.flags.intersects(GridFlag::PADDING) {
                        if gc.data.data[0] == found {
                            n += 1;
                        } else if gc.data.data[0] == end {
                            n -= 1;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }

                // Move the cursor to the found location if any.
                if !failed {
                    self.scroll_to(sink, look, host, px, py, false);
                }
                break;
            }
            np -= 1;
        }
    }

    /// Moves to the next or previous line where a prompt starts, or with
    /// `start_output` (the flag -o) where a command's output starts
    /// (`window_copy_cursor_prompt`). `down` is the direction. Nothing
    /// happens when there is no such line.
    pub(crate) fn cursor_prompt<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        down: bool,
        start_output: bool,
    ) {
        let (hsize, sy) = (self.backing.grid.hsize, self.backing.grid.sy);
        let mut line = hsize - self.oy + self.cy;

        let line_flag = if start_output {
            GridLineFlag::START_OUTPUT
        } else {
            GridLineFlag::START_PROMPT
        };

        let end_line: u32;
        let add: i32;
        if down {
            add = 1;
            end_line = hsize + sy - 1;
        } else {
            add = -1;
            end_line = 0;
        }

        if line == end_line {
            return;
        }
        loop {
            if line == end_line {
                return;
            }
            line = line.wrapping_add_signed(add);

            if self.backing.grid.get_line(line).flags.intersects(line_flag) {
                break;
            }
        }

        self.cx = 0;
        if line > hsize {
            self.cy = line - hsize;
            self.oy = 0;
        } else {
            self.cy = 0;
            self.oy = hsize - line;
        }

        self.update_selection(sink, look, host, true, false);
        self.redraw_screen(sink, look, host);
    }

    /// Puts the mark at the cursor and shows it (the `set-mark`
    /// command). The caller draws the screen.
    pub(crate) fn set_mark(&mut self) {
        self.mx = self.cx;
        self.my = self.backing.grid.hsize + self.cy - self.oy;
        self.showmark = true;
    }

    /// Moves the cursor to the mark and the mark to where the cursor
    /// was (`window_copy_jump_to_mark`).
    pub(crate) fn jump_to_mark<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        let tmx = self.cx;
        let tmy = self.backing.grid.hsize + self.cy - self.oy;
        self.cx = self.mx;
        if self.my < self.backing.grid.hsize {
            self.cy = 0;
            self.oy = self.backing.grid.hsize - self.my;
        } else {
            self.cy = self.my - self.backing.grid.hsize;
            self.oy = 0;
        }
        self.mx = tmx;
        self.my = tmy;
        self.showmark = true;
        self.update_selection(sink, look, host, false, false);
        self.redraw_screen(sink, look, host);
    }

    /// Brings the cursor to column `px` of the absolute line `py`, which
    /// is on its row or above (`window_copy_acquire_cursor_up`): the
    /// view scrolls up a line at a time until the line is shown. `hsize`
    /// and `oy` are the history's size and the offset before the move,
    /// `oldy` the cursor's row then. A line below the cursor's row is
    /// left to `acquire_cursor_down`.
    pub(crate) fn acquire_cursor_up<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        hsize: u32,
        oy: u32,
        oldy: u32,
        px: u32,
        py: u32,
    ) {
        let yy = hsize - oy;
        if py > yy + oldy {
            // The place is below the cursor's row, which two motions
            // come to: back-to-indentation on a wrapped line whose
            // first row is all spaces, and a jump back to after a space
            // from the blank end of a line, which steps on to the next
            // line. In 3.8 the count of rows below (`oldy - cy + 1`)
            // wraps, so nothing is drawn again, and the cursor's row is
            // not checked, so from the bottom row the cursor leaves the
            // screen. Here it moves as any motion downwards does: the
            // view scrolls when the line is not shown and the rows the
            // cursor passed are drawn again.
            let sy = self.backing.grid.sy;
            self.acquire_cursor_down(sink, look, host, hsize, sy, oy, oldy, px, py, false);
            return;
        }
        let mut ny;
        let nd;
        let cy;
        if py < yy {
            ny = yy - py;
            cy = 0;
            nd = 1;
        } else {
            ny = 0;
            cy = py - yy;
            nd = oldy - cy + 1;
        }
        while ny > 0 {
            self.cursor_up(sink, look, host, true);
            ny -= 1;
        }
        self.update_cursor(sink, look, host, px, cy);
        if self.update_selection(sink, look, host, true, false) {
            self.redraw_lines(sink, look, host, cy, nd);
        }
    }

    /// Brings the cursor to column `px` of the absolute line `py`, which
    /// is on its row or below (`window_copy_acquire_cursor_down`): the
    /// view scrolls down a line at a time until the line is shown. `sy`
    /// is the height of the screen, the rest as for
    /// `acquire_cursor_up`. `no_reset` is passed on to the selection's
    /// update.
    pub(crate) fn acquire_cursor_down<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        hsize: u32,
        sy: u32,
        oy: u32,
        mut oldy: u32,
        px: u32,
        py: u32,
        no_reset: bool,
    ) {
        let cy = oy + py - hsize;
        let yy = sy - 1;
        let mut ny;
        let nd;
        if cy > yy {
            ny = cy - yy;
            oldy = yy;
            nd = 1;
        } else {
            ny = 0;
            nd = cy - oldy + 1;
        }
        while ny > 0 {
            self.cursor_down(sink, look, host, true);
            ny -= 1;
        }
        if cy > yy {
            self.update_cursor(sink, look, host, px, yy);
        } else {
            self.update_cursor(sink, look, host, px, cy);
        }
        if self.update_selection(sink, look, host, true, no_reset) {
            self.redraw_lines(sink, look, host, oldy, nd);
        }
    }

    /// Puts the cursor at the start of the top row (the `top-line`
    /// command). The caller draws the screen.
    pub(crate) fn top_line<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        self.cx = 0;
        self.cy = 0;

        self.update_selection(sink, look, host, true, false);
    }

    /// Puts the cursor at the start of the middle row (the
    /// `middle-line` command). The caller draws the screen.
    pub(crate) fn middle_line<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        self.cx = 0;
        self.cy = (self.screen.grid.sy - 1) / 2;

        self.update_selection(sink, look, host, true, false);
    }

    /// Puts the cursor at the start of the bottom row (the
    /// `bottom-line` command). The caller draws the screen.
    pub(crate) fn bottom_line<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        self.cx = 0;
        self.cy = self.screen.grid.sy - 1;

        self.update_selection(sink, look, host, true, false);
    }

    /// Goes to the end of the content: the view to the bottom, the
    /// cursor to the end of the last row (the `history-bottom` command).
    /// The caller draws the screen.
    pub(crate) fn history_bottom<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        let hsize = self.backing.grid.hsize;

        let oy = hsize + self.cy - self.oy;
        if self.lineflag == line_sel::LINE_SEL_RIGHT_LEFT && oy == self.endsely {
            self.other_end(sink, look, host);
        }

        self.cy = self.screen.grid.sy - 1;
        self.cx = self.cursor_limit(hsize + self.cy, false, look.keys);
        self.oy = 0;

        self.search_marks_again(sink, host);
        self.update_selection(sink, look, host, true, false);
    }

    /// Goes to the start of the content: the view to the top of the
    /// history, the cursor to the top left (the `history-top` command).
    /// The caller draws the screen.
    pub(crate) fn history_top<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        let oy = self.backing.grid.hsize + self.cy - self.oy;
        if self.lineflag == line_sel::LINE_SEL_LEFT_RIGHT && oy == self.sely {
            self.other_end(sink, look, host);
        }

        self.cy = 0;
        self.cx = 0;
        self.oy = self.backing.grid.hsize;

        self.search_marks_again(sink, host);
        self.update_selection(sink, look, host, true, false);
    }

    /// Selects the cursor's line and `np - 1` lines after it (the
    /// `select-line` command). The selection then grows by lines. The
    /// caller draws the screen.
    pub(crate) fn select_line<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        mut np: u32,
    ) {
        self.lineflag = line_sel::LINE_SEL_LEFT_RIGHT;
        self.rectflag = false;
        self.selflag = selflag::SEL_LINE;
        self.dx = self.cx;
        self.dy = self.backing.grid.hsize + self.cy - self.oy;

        self.cursor_start_of_line(sink, look, host);
        self.selrx = self.cx;
        self.selry = self.backing.grid.hsize + self.cy - self.oy;
        self.endselry = self.selry;
        self.start_selection(sink, look, host);
        self.cursor_end_of_line(sink, look, host);
        self.endselry = self.backing.grid.hsize + self.cy - self.oy;
        self.endselrx = self.find_length(self.endselry);
        // The line itself counts as the first of the prefix.
        while np > 1 {
            self.cursor_down(sink, look, host, false);
            self.cursor_end_of_line(sink, look, host);
            np -= 1;
        }
    }

    /// Selects the word at the cursor (the `select-word` command), with
    /// `separators` as the characters that are words of their own. The
    /// selection then grows by words. The caller draws the screen.
    pub(crate) fn select_word<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        separators: &CStr,
    ) {
        self.lineflag = line_sel::LINE_SEL_LEFT_RIGHT;
        self.rectflag = false;
        self.selflag = selflag::SEL_WORD;
        self.dx = self.cx;
        self.dy = self.backing.grid.hsize + self.cy - self.oy;

        self.separators = Some(separators.to_owned());
        self.cursor_previous_word(sink, look, host, separators, 0);
        let px = self.cx;
        let py = self.backing.grid.hsize + self.cy - self.oy;
        self.selrx = px;
        self.selry = py;
        self.start_selection(sink, look, host);

        // Handle single character words.
        let mut nextx = px + 1;
        let mut nexty = py;
        if self
            .backing
            .grid
            .get_line(nexty)
            .flags
            .intersects(GridLineFlag::WRAPPED)
            && nextx > self.backing.grid.sx - 1
        {
            nextx = 0;
            nexty += 1;
        }
        if px >= self.find_length(py) || !self.in_set(nextx, nexty, WHITESPACE) {
            self.cursor_next_word_end(sink, look, host, separators, true);
        } else {
            self.update_cursor(sink, look, host, px, self.cy);
            if self.update_selection(sink, look, host, true, true) {
                self.redraw_lines(sink, look, host, self.cy, 1);
            }
        }
        self.endselrx = self.cx;
        self.endselry = self.backing.grid.hsize + self.cy - self.oy;
        if self.dy > self.endselry {
            self.dy = self.endselry;
            self.dx = self.endselrx;
        } else if self.dx > self.endselrx {
            self.dx = self.endselrx;
        }
    }

    /// Moves the cursor to the middle row, in its column
    /// (cursor-centre-vertical, 3.8). 3.8 takes the pane's height, which
    /// is the mode's.
    pub(crate) fn centre_vertical<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        self.update_cursor(sink, look, host, self.cx, self.screen.grid.sy / 2);
        self.update_selection(sink, look, host, true, false);
    }

    /// Moves the cursor to the middle column, on its row
    /// (cursor-centre-horizontal, 3.8). 3.8 takes the pane's width,
    /// which is the mode's.
    pub(crate) fn centre_horizontal<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        self.update_cursor(sink, look, host, self.screen.grid.sx / 2, self.cy);
        self.update_selection(sink, look, host, true, false);
    }

    /// Scrolls the cursor's line to the middle row, then to the top,
    /// then to the bottom, in turn while the cursor stays on the line
    /// (recentre-top-bottom, 3.8, as Emacs's C-l). The cursor stays on
    /// its line where the history allows the scroll.
    pub(crate) fn recentre_top_bottom<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        let cy = self.cy;
        let sy = self.screen.grid.sy - 1;
        let sm = sy / 2;

        let backing_row = self.cursor_line();
        if self.recentre_line != backing_row {
            self.recentre_state = Recentre::Middle;
            self.recentre_line = backing_row;
        }
        let target = self.recentre_state;
        self.recentre_state = match target {
            Recentre::Middle => Recentre::Top,
            Recentre::Top => Recentre::Bottom,
            Recentre::Bottom => Recentre::Middle,
        };

        // The scrolls leave the cursor's row alone, so it moves by as
        // much as the view did. 3.8's sums are unsigned and wrap where
        // the view moved the other way, which these keep.
        let oy = self.oy;
        match target {
            Recentre::Middle => {
                if cy < sm {
                    self.scroll_down(sink, look, host, sm - cy);
                } else if cy > sm {
                    self.scroll_up(sink, look, host, cy - sm);
                }
                if self.oy != oy {
                    self.cy = cy.wrapping_add(self.oy.wrapping_sub(oy));
                }
            }
            Recentre::Top => {
                self.scroll_up(sink, look, host, cy);
                self.cy = cy.wrapping_sub(oy - self.oy);
            }
            Recentre::Bottom => {
                self.scroll_down(sink, look, host, sy - cy);
                self.cy = cy + (self.oy - oy);
            }
        }
        self.update_selection_view(sink, look, host, false, false);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use super::super::state::testing::{TestHost, look, marks_made, rows, unmade_marks};
    use super::*;
    use crate::screen;
    use crate::screen_writer::testing::{Recorder, cell};
    use crate::screen_writer::{ScreenWriter, WriterState, make_collect_list};

    /// A mode of `sx` by `sy` over `text`, written as a program writes
    /// it: a line feed starts a new line, a line longer than the screen
    /// wraps, a tab is a tab cell and a character that is not ASCII is
    /// two columns wide. Lines above the last `sy` are history.
    fn text_mode(sx: u32, sy: u32, text: &str) -> CopyMode {
        let mut backing = Box::new(screen::new(sx, sy, 1000));
        backing.write_list = Some(make_collect_list(sy));
        {
            let mut st = WriterState::new();
            let mut sink = Recorder::default();
            let mut w = ScreenWriter::new(&mut backing, &mut st, &mut sink);
            for ch in text.chars() {
                match ch {
                    '\n' => {
                        w.collect_end();
                        w.carriage_return();
                        w.linefeed(false, 8);
                    }
                    '\t' => {
                        w.collect_end();
                        w.tab();
                    }
                    _ if ch.is_ascii() => w.collect_add(&cell(&[ch as u8], 1)),
                    _ => {
                        let mut bytes = [0; 4];
                        w.collect_end();
                        w.cell(&cell(ch.encode_utf8(&mut bytes).as_bytes(), 2));
                    }
                }
            }
            w.collect_end();
            w.collect_flush(false, "test");
        }
        CopyMode::new(screen::new(sx, sy, 0), backing, modekey::MODEKEY_VI)
    }

    /// A mode with what its methods are called with.
    struct Tm {
        m: CopyMode,
        sink: Recorder,
        look: CopyLook,
        host: TestHost,
    }

    /// Calls a method of the mode of a `Tm` with its sink, look and host.
    macro_rules! go {
        ($t:expr, $f:ident $(, $a:expr)*) => {
            $t.m.$f(&mut $t.sink, &$t.look, &$t.host $(, $a)*)
        };
    }

    impl Tm {
        /// A drawn mode over `text` with `keys` as the mode-keys option,
        /// now and when the mode started.
        fn new(sx: u32, sy: u32, text: &str, keys: modekey) -> Self {
            let mut m = text_mode(sx, sy, text);
            m.modekeys = keys;
            let mut t = Self {
                m,
                sink: Recorder::default(),
                look: look(keys),
                host: TestHost::default(),
            };
            go!(t, redraw_screen);
            t
        }

        /// Puts the cursor at column `x` of the absolute line `line`,
        /// scrolling as little as it takes, and draws the screen.
        fn at(&mut self, x: u32, line: u32) {
            let (hsize, sy) = (self.m.backing.grid.hsize, self.m.screen.grid.sy);
            let top = hsize - self.m.oy;
            if line < top {
                self.m.oy = hsize - line;
                self.m.cy = 0;
            } else if line >= top + sy {
                self.m.oy = hsize + sy - 1 - line;
                self.m.cy = sy - 1;
            } else {
                self.m.cy = line - top;
            }
            self.m.cx = x;
            go!(self, redraw_screen);
        }

        /// The cursor as a column and an absolute line.
        fn pos(&self) -> (u32, u32) {
            (self.m.cx, self.m.cursor_line())
        }

        /// The screen as a redraw from nothing draws it.
        fn fresh(&mut self) -> Vec<String> {
            go!(self, redraw_screen);
            rows(&self.m)
        }

        /// Checks that the motions left the screen as a redraw draws it.
        fn assert_drawn(&mut self) {
            let shown = rows(&self.m);
            assert_eq!(shown, self.fresh());
        }
    }

    /// Six lines, of which a screen of four rows shows the last four.
    const TEXT: &str = "alpha beta\n\n  indented (a [b] c)\nfoo.bar baz\none two\nlast";

    const VI: modekey = modekey::MODEKEY_VI;
    const EMACS: modekey = modekey::MODEKEY_EMACS;

    #[test]
    fn the_test_text_is_laid_out_as_written() {
        let t = Tm::new(24, 4, TEXT, VI);
        assert_eq!(t.m.backing.grid.hsize, 2);
        assert_eq!(
            rows(&t.m),
            ["  indented (a [b] c[0/2]", "foo.bar baz", "one two", "last"]
        );
        assert_eq!(t.pos(), (0, 2));

        // A long line wraps, a wide character takes two cells and a tab
        // is one cell as wide as the way to the next stop.
        let m = text_mode(8, 3, "0123456789ab\n\u{3042}x\n\ty");
        assert!(m.backing.grid.line(0).flags.intersects(GridLineFlag::WRAPPED));
        assert_eq!(m.find_length(0), 8);
        assert_eq!(m.find_length(1), 4);
        assert_eq!(m.backing.grid.get_cell(0, 2).data.width, 2);
        assert!(m.backing.grid.get_cell(1, 2).flags.intersects(GridFlag::PADDING));
        assert!(m.backing.grid.get_cell(0, 3).flags.intersects(GridFlag::TAB));
    }

    #[test]
    fn left_and_right_wrap_to_the_neighbouring_line() {
        for keys in [VI, EMACS] {
            let mut t = Tm::new(24, 4, TEXT, keys);
            t.at(0, 3);
            go!(t, cursor_left);
            // The last character with vi keys, after it with emacs keys.
            assert_eq!(t.pos(), (if keys == VI { 19 } else { 20 }, 2));
            go!(t, cursor_right, false);
            assert_eq!(t.pos(), (0, 3));
            go!(t, cursor_right, false);
            assert_eq!(t.pos(), (1, 3));
            go!(t, cursor_left);
            assert_eq!(t.pos(), (0, 3));
            t.assert_drawn();
        }
    }

    #[test]
    fn left_at_the_top_row_scrolls_into_the_history() {
        let mut t = Tm::new(24, 4, TEXT, VI);
        t.at(0, 2);
        assert_eq!(t.m.oy, 0);
        go!(t, cursor_left);
        // The empty line above, now the top row.
        assert_eq!(t.pos(), (0, 1));
        assert_eq!((t.m.oy, t.m.cy), (1, 0));
        go!(t, cursor_left);
        assert_eq!(t.pos(), (9, 0));
        assert_eq!((t.m.oy, t.m.cy), (2, 0));
        // At the very start nothing moves.
        t.at(0, 0);
        go!(t, cursor_left);
        assert_eq!(t.pos(), (0, 0));
        t.assert_drawn();
    }

    #[test]
    fn right_at_the_bottom_row_scrolls_towards_the_end() {
        let mut t = Tm::new(24, 4, TEXT, VI);
        t.at(10, 0);
        assert_eq!(t.m.oy, 2);
        t.at(11, 3);
        assert_eq!((t.m.oy, t.m.cy), (2, 3));
        go!(t, cursor_right, false);
        assert_eq!(t.pos(), (0, 4));
        assert_eq!((t.m.oy, t.m.cy), (1, 3));
        // At the very end, the last character with vi keys, nothing
        // moves.
        t.at(3, 5);
        go!(t, cursor_right, false);
        assert_eq!(t.pos(), (3, 5));
    }

    #[test]
    fn right_with_all_goes_up_to_the_last_column() {
        let mut t = Tm::new(24, 4, TEXT, VI);
        // A rectangle, which is when the mode passes `all`, lets the
        // cursor past the text.
        t.m.rectflag = true;
        t.at(4, 5);
        go!(t, cursor_right, true);
        assert_eq!(t.pos(), (5, 5));
        t.at(23, 5);
        go!(t, cursor_right, true);
        // Past the last column the cursor is drawn as a dollar.
        assert_eq!(t.pos(), (24, 5));
        assert!(rows(&t.m)[3].ends_with('$'));
    }

    #[test]
    fn up_and_down_keep_the_wanted_column() {
        for keys in [VI, EMACS] {
            let mut t = Tm::new(24, 4, TEXT, keys);
            t.at(9, 3);
            go!(t, cursor_up, false);
            assert_eq!(t.pos(), (9, 2));
            assert_eq!(t.m.lastcx, 9);
            // On the top row the view scrolls. The line is empty.
            assert_eq!(t.m.cy, 0);
            go!(t, cursor_up, false);
            assert_eq!(t.pos(), (0, 1));
            assert_eq!((t.m.oy, t.m.cy), (1, 0));
            go!(t, cursor_up, false);
            assert_eq!(t.pos(), (9, 0));
            go!(t, cursor_down, false);
            assert_eq!(t.pos(), (0, 1));
            go!(t, cursor_down, false);
            assert_eq!(t.pos(), (9, 2));
            go!(t, cursor_down, false);
            go!(t, cursor_down, false);
            // "one two" is shorter: the cursor stands at its end, on the
            // last character with vi keys.
            assert_eq!(t.pos(), (if keys == VI { 6 } else { 7 }, 4));
            go!(t, cursor_up, false);
            // A vi cursor on the last character is not at the line's
            // length, so 3.8 takes its column as the one wanted now.
            assert_eq!(t.pos(), (if keys == VI { 6 } else { 9 }, 3));
        }
    }

    #[test]
    fn down_at_the_bottom_row_scrolls_and_stops_at_the_end() {
        let mut t = Tm::new(24, 4, TEXT, VI);
        t.at(0, 0);
        t.at(3, 3);
        assert_eq!((t.m.oy, t.m.cy), (2, 3));
        go!(t, cursor_down, false);
        assert_eq!(t.pos(), (3, 4));
        assert_eq!((t.m.oy, t.m.cy), (1, 3));
        go!(t, cursor_down, false);
        go!(t, cursor_down, false);
        assert_eq!(t.pos(), (3, 5));
        assert_eq!((t.m.oy, t.m.cy), (0, 3));
        t.assert_drawn();
    }

    #[test]
    fn scrolling_only_moves_the_view_and_the_cursor_with_it() {
        let mut t = Tm::new(24, 4, TEXT, EMACS);
        t.at(3, 3);
        assert_eq!(t.m.cy, 1);
        go!(t, cursor_up, true);
        // The cursor keeps its row and is on the line above.
        assert_eq!((t.m.oy, t.m.cy), (1, 1));
        assert_eq!(t.pos(), (3, 2));
        go!(t, cursor_down, true);
        assert_eq!((t.m.oy, t.m.cy), (0, 1));
        assert_eq!(t.pos(), (3, 3));
        // At the end the view stays.
        go!(t, cursor_down, true);
        assert_eq!((t.m.oy, t.m.cy), (0, 1));
        t.assert_drawn();
    }

    #[test]
    fn scrolling_with_vi_keys_keeps_the_cursor_on_its_text() {
        let mut t = Tm::new(24, 4, TEXT, VI);
        t.at(3, 3);
        assert_eq!(t.m.cy, 1);
        go!(t, cursor_up, true);
        // The view moved up a line and the cursor a row down with it.
        assert_eq!((t.m.oy, t.m.cy), (1, 2));
        assert_eq!(t.pos(), (3, 3));
        go!(t, cursor_down, true);
        assert_eq!((t.m.oy, t.m.cy), (0, 1));
        assert_eq!(t.pos(), (3, 3));
        // On the top row the cursor cannot keep its text: it stays on
        // the row, which then shows the next line.
        t.at(3, 1);
        assert_eq!((t.m.oy, t.m.cy), (1, 0));
        go!(t, cursor_down, true);
        assert_eq!((t.m.oy, t.m.cy), (0, 0));
        assert_eq!(t.pos().1, 2);
        t.assert_drawn();
    }

    #[test]
    fn start_end_and_indentation_of_a_line() {
        for keys in [VI, EMACS] {
            let mut t = Tm::new(24, 4, TEXT, keys);
            t.at(6, 2);
            go!(t, cursor_end_of_line);
            assert_eq!(t.pos(), (if keys == VI { 19 } else { 20 }, 2));
            go!(t, cursor_start_of_line);
            assert_eq!(t.pos(), (0, 2));
            go!(t, cursor_back_to_indentation);
            assert_eq!(t.pos(), (2, 2));
        }
    }

    #[test]
    fn start_and_end_follow_a_wrapped_line() {
        // Lines 1 to 3 are one line of 20 characters on 8 columns.
        let mut t = Tm::new(8, 3, "top\n  23456789abcdefghij\nend", VI);
        assert_eq!(t.m.backing.grid.hsize, 2);
        t.at(1, 2);
        go!(t, cursor_start_of_line);
        // The start is in the history: the view scrolls to it.
        assert_eq!(t.pos(), (0, 1));
        assert_eq!(t.m.oy, 1);
        go!(t, cursor_end_of_line);
        assert_eq!(t.pos(), (3, 3));
        go!(t, cursor_back_to_indentation);
        assert_eq!(t.pos(), (2, 1));
        t.assert_drawn();
    }

    #[test]
    fn the_end_of_a_line_is_the_last_column_in_a_rectangle() {
        let mut t = Tm::new(24, 4, TEXT, VI);
        t.at(2, 4);
        go!(t, start_selection);
        go!(t, rectangle_on);
        go!(t, cursor_end_of_line);
        assert_eq!(t.pos(), (24, 4));
        go!(t, rectangle_off);
        // Back on the last character (vi keys).
        assert_eq!(t.pos(), (6, 4));
    }

    #[test]
    fn words_with_vi_keys() {
        let mut t = Tm::new(24, 4, TEXT, VI);
        // "foo.bar baz" with the dot as a separator.
        t.at(0, 3);
        let mut seen = Vec::new();
        for _ in 0..4 {
            go!(t, cursor_next_word, c".");
            seen.push(t.pos());
        }
        // After the last word the motion goes on to the next line.
        assert_eq!(seen, [(3, 3), (4, 3), (8, 3), (0, 4)]);

        t.at(0, 3);
        seen.clear();
        for _ in 0..4 {
            go!(t, cursor_next_word_end, c".", false);
            seen.push(t.pos());
        }
        // With vi keys the end is the word's last character.
        assert_eq!(seen, [(2, 3), (3, 3), (6, 3), (10, 3)]);

        seen.clear();
        for _ in 0..5 {
            go!(t, cursor_previous_word, c".", 1);
            seen.push(t.pos());
        }
        // From the first word the motion goes on to the line before.
        assert_eq!(seen, [(8, 3), (4, 3), (3, 3), (0, 3), (18, 2)]);

        // Without separators only spaces part words.
        t.at(0, 3);
        go!(t, cursor_next_word, c"");
        assert_eq!(t.pos(), (8, 3));
        go!(t, cursor_previous_word, c"", 1);
        assert_eq!(t.pos(), (0, 3));
        go!(t, cursor_next_word_end, c"", false);
        assert_eq!(t.pos(), (6, 3));
    }

    #[test]
    fn words_with_emacs_keys() {
        let mut t = Tm::new(24, 4, TEXT, EMACS);
        t.at(0, 3);
        let mut seen = Vec::new();
        for _ in 0..3 {
            go!(t, cursor_next_word_end, c".", false);
            seen.push(t.pos());
        }
        // With emacs keys the end is the cell after the word. The dot
        // is a word of its own.
        assert_eq!(seen, [(3, 3), (4, 3), (7, 3)]);

        seen.clear();
        for _ in 0..4 {
            go!(t, cursor_previous_word, c".", 1);
            seen.push(t.pos());
        }
        assert_eq!(seen, [(4, 3), (3, 3), (0, 3), (18, 2)]);
    }

    #[test]
    fn a_word_back_stops_after_a_trailing_tab_with_emacs_keys() {
        // The first line ends in a tab, which counts for its length
        // where spaces do not.
        for (keys, to) in [(VI, (0, 0)), (EMACS, (8, 0))] {
            let mut t = Tm::new(12, 2, "ab\t\ncd", keys);
            assert_eq!(t.m.find_length(0), 8);
            t.at(0, 1);
            go!(t, cursor_previous_word, c"", 1);
            assert_eq!(t.pos(), to);
        }
    }

    /// Sets the jump's character as the jump commands do.
    fn jump(t: &mut Tm, kind: window_copy, ch: u8) {
        t.m.jumptype = kind;
        t.m.jumpchar = Some(cell(&[ch], 1).data);
    }

    #[test]
    fn jumps_find_a_character_on_the_line() {
        let mut t = Tm::new(24, 4, TEXT, VI);
        // "foo.bar baz": an a at 5 and at 9.
        t.at(0, 3);
        jump(&mut t, window_copy::WINDOW_COPY_JUMPFORWARD, b'a');
        go!(t, cursor_jump);
        assert_eq!(t.pos(), (5, 3));
        go!(t, jump_again, 1);
        assert_eq!(t.pos(), (9, 3));
        // No third one: the cursor stays.
        go!(t, jump_again, 1);
        assert_eq!(t.pos(), (9, 3));
        go!(t, jump_reverse, 1);
        assert_eq!(t.pos(), (5, 3));
        go!(t, jump_again, 2);
        assert_eq!(t.pos(), (9, 3));

        jump(&mut t, window_copy::WINDOW_COPY_JUMPBACKWARD, b'o');
        go!(t, cursor_jump_back);
        assert_eq!(t.pos(), (2, 3));
        go!(t, jump_again, 1);
        assert_eq!(t.pos(), (1, 3));
        go!(t, jump_reverse, 1);
        assert_eq!(t.pos(), (2, 3));
        // A character that is not on the line.
        jump(&mut t, window_copy::WINDOW_COPY_JUMPBACKWARD, b'q');
        go!(t, jump_again, 3);
        go!(t, jump_reverse, 3);
        assert_eq!(t.pos(), (2, 3));
    }

    #[test]
    fn jumps_to_stop_next_to_the_character() {
        let mut t = Tm::new(24, 4, TEXT, VI);
        t.at(0, 3);
        jump(&mut t, window_copy::WINDOW_COPY_JUMPTOFORWARD, b'a');
        go!(t, cursor_jump_to);
        assert_eq!(t.pos(), (4, 3));
        // Again goes past the character it stands before.
        go!(t, jump_again, 1);
        assert_eq!(t.pos(), (8, 3));
        go!(t, jump_reverse, 1);
        assert_eq!(t.pos(), (6, 3));

        t.at(10, 3);
        jump(&mut t, window_copy::WINDOW_COPY_JUMPTOBACKWARD, b'a');
        go!(t, cursor_jump_to_back);
        assert_eq!(t.pos(), (6, 3));
        go!(t, jump_reverse, 1);
        assert_eq!(t.pos(), (8, 3));
        go!(t, jump_again, 1);
        assert_eq!(t.pos(), (6, 3));
    }

    #[test]
    fn a_jump_before_the_first_one_does_nothing() {
        let mut t = Tm::new(24, 4, TEXT, VI);
        t.at(0, 3);
        go!(t, jump_again, 2);
        go!(t, jump_reverse, 2);
        assert_eq!(t.pos(), (0, 3));
    }

    #[test]
    fn matching_brackets_with_vi_keys() {
        let mut t = Tm::new(24, 4, TEXT, VI);
        // "  indented (a [b] c)": ( at 11, [ at 14, ] at 16, ) at 19.
        t.at(11, 2);
        go!(t, next_matching_bracket, 1);
        assert_eq!(t.pos(), (19, 2));
        go!(t, previous_matching_bracket, 1);
        assert_eq!(t.pos(), (11, 2));

        // On a closing bracket the next one is its opening bracket.
        t.at(16, 2);
        go!(t, next_matching_bracket, 1);
        assert_eq!(t.pos(), (14, 2));

        // Away from a bracket the next one on the line is taken.
        t.at(3, 2);
        go!(t, next_matching_bracket, 1);
        assert_eq!(t.pos(), (19, 2));
        // The previous command does nothing there.
        t.at(3, 2);
        go!(t, previous_matching_bracket, 1);
        assert_eq!(t.pos(), (3, 2));

        // A line without brackets, and an empty line.
        t.at(2, 4);
        go!(t, next_matching_bracket, 1);
        assert_eq!(t.pos(), (2, 4));
        t.at(0, 1);
        go!(t, next_matching_bracket, 1);
        go!(t, previous_matching_bracket, 1);
        assert_eq!(t.pos(), (0, 1));
    }

    #[test]
    fn matching_brackets_with_emacs_keys() {
        let mut t = Tm::new(24, 4, TEXT, EMACS);
        // After the closing bracket, where emacs keys leave the cursor.
        t.at(20, 2);
        go!(t, previous_matching_bracket, 1);
        assert_eq!(t.pos(), (11, 2));
        // Before the opening bracket.
        t.at(10, 2);
        go!(t, next_matching_bracket, 1);
        assert_eq!(t.pos(), (19, 2));
        // Away from brackets the commands move by words that brackets
        // part.
        t.at(4, 2);
        go!(t, next_matching_bracket, 1);
        assert_eq!(t.pos(), (10, 2));
        t.at(6, 2);
        go!(t, previous_matching_bracket, 1);
        assert_eq!(t.pos(), (2, 2));
    }

    #[test]
    fn brackets_match_over_lines_and_fail_without_a_partner() {
        let mut t = Tm::new(12, 4, "f(a,\n  {b}\n  c)\n(open\n", VI);
        t.at(1, 0);
        go!(t, next_matching_bracket, 1);
        assert_eq!(t.pos(), (3, 2));
        go!(t, previous_matching_bracket, 1);
        assert_eq!(t.pos(), (1, 0));
        // No closing bracket: the cursor stays.
        t.at(0, 3);
        go!(t, next_matching_bracket, 1);
        assert_eq!(t.pos(), (0, 3));
    }

    #[test]
    fn paragraphs_end_at_empty_lines() {
        let mut t = Tm::new(24, 4, TEXT, VI);
        t.at(5, 3);
        go!(t, previous_paragraph);
        assert_eq!(t.pos(), (0, 1));
        go!(t, previous_paragraph);
        assert_eq!(t.pos(), (0, 0));
        go!(t, next_paragraph);
        assert_eq!(t.pos(), (0, 1));
        // No empty line below: the end of the last line.
        go!(t, next_paragraph);
        assert_eq!(t.pos(), (4, 5));
        t.assert_drawn();
    }

    /// Twelve numbered lines.
    const NUMBERS: &str = "l0\nl1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nl10\nl11";

    #[test]
    fn a_page_is_the_screen_less_two_rows() {
        let mut t = Tm::new(10, 6, NUMBERS, VI);
        assert_eq!(t.m.backing.grid.hsize, 6);
        t.at(1, 8);
        go!(t, pageup, false);
        assert_eq!((t.m.oy, t.m.cy), (4, 2));
        assert_eq!(t.pos(), (1, 4));
        // Less than a page is left: the view goes to the top and the
        // cursor moves up by the page.
        go!(t, pageup, false);
        assert_eq!((t.m.oy, t.m.cy), (6, 0));
        go!(t, pageup, false);
        assert_eq!((t.m.oy, t.m.cy), (6, 0));
        assert_eq!(rows(&t.m)[0], "l0   [6/6]");

        assert!(!go!(t, pagedown, false, false));
        assert_eq!((t.m.oy, t.m.cy), (2, 0));
        // Less than a page is left: the view goes to the end and the
        // cursor moves down by the page.
        assert!(!go!(t, pagedown, false, false));
        assert_eq!((t.m.oy, t.m.cy), (0, 4));
        assert!(!go!(t, pagedown, false, false));
        assert_eq!((t.m.oy, t.m.cy), (0, 5));
        assert_eq!(t.pos(), (1, 11));
        t.assert_drawn();
    }

    #[test]
    fn half_a_page_is_half_the_screen() {
        let mut t = Tm::new(10, 6, NUMBERS, VI);
        go!(t, pageup, true);
        assert_eq!(t.m.oy, 3);
        assert!(!go!(t, pagedown, true, false));
        assert_eq!(t.m.oy, 0);
        // A screen of two rows or less moves by one line.
        let mut t = Tm::new(10, 2, NUMBERS, VI);
        go!(t, pageup, false);
        assert_eq!(t.m.oy, 1);
        go!(t, pageup, true);
        assert_eq!(t.m.oy, 2);
    }

    #[test]
    fn a_page_down_to_the_end_can_end_the_mode() {
        let mut t = Tm::new(10, 6, NUMBERS, VI);
        go!(t, pageup, false);
        go!(t, pageup, false);
        assert_eq!(t.m.oy, 6);
        assert!(!go!(t, pagedown, false, true));
        assert_eq!(t.m.oy, 2);
        let before = rows(&t.m);
        assert!(go!(t, pagedown, false, true));
        assert_eq!(t.m.oy, 0);
        // Nothing is drawn when the mode is to end.
        assert_eq!(rows(&t.m), before);
        // Already at the end.
        assert!(go!(t, pagedown, true, true));
    }

    #[test]
    fn a_page_brings_the_cursor_back_to_the_end_of_a_shorter_line() {
        let mut t = Tm::new(10, 4, "long line\nb\nc\nd\ne\nf", VI);
        t.at(7, 0);
        assert!(!go!(t, pagedown, false, false));
        assert_eq!(t.pos(), (0, 2));
        // The vi cursor on the last character forgot the column (3.8).
        go!(t, pageup, false);
        assert_eq!(t.pos(), (0, 0));

        let mut t = Tm::new(10, 4, "long line\nb\nc\nd\ne\nf", EMACS);
        t.at(7, 0);
        assert!(!go!(t, pagedown, false, false));
        assert_eq!(t.pos(), (1, 2));
        go!(t, pageup, false);
        assert_eq!(t.pos(), (7, 0));
    }

    #[test]
    fn views_that_move_ask_for_the_search_marks() {
        let mut t = Tm::new(10, 6, NUMBERS, VI);
        t.m.searchcount = -1;
        let made = |t: &mut Tm, step: &dyn Fn(&mut Tm)| {
            unmade_marks(&mut t.m);
            step(t);
            marks_made(&t.m)
        };
        assert!(made(&mut t, &|t| go!(t, pageup, false)));
        assert!(made(&mut t, &|t| assert!(!go!(t, pagedown, false, false))));
        // A page down that ends the mode does not ask.
        assert!(!made(&mut t, &|t| assert!(go!(t, pagedown, false, true))));
        assert!(made(&mut t, &|t| go!(t, history_top)));
        assert!(made(&mut t, &|t| go!(t, history_bottom)));
        assert!(made(&mut t, &|t| go!(t, scroll_to, 0, 2, false)));
        assert!(!made(&mut t, &|t| go!(t, scroll_to, 0, 9, true)));
        // A line at a time, through the scroll.
        assert!(made(&mut t, &|t| go!(t, cursor_up, true)));
    }

    #[test]
    fn scroll_to_shows_a_line_with_a_gap_below() {
        let mut t = Tm::new(10, 8, &"x\n".repeat(40), VI);
        let hsize = t.m.backing.grid.hsize;
        assert_eq!(hsize, 33);
        // A line that is shown: only the cursor moves.
        go!(t, scroll_to, 1, 35, false);
        assert_eq!((t.m.oy, t.m.cy), (0, 2));
        // A line in the middle of the history gets two rows below it.
        go!(t, scroll_to, 0, 20, false);
        assert_eq!((t.m.oy, t.m.cy), (19, 6));
        assert_eq!(t.pos(), (0, 20));
        // A line of the first screen: the top of the history.
        go!(t, scroll_to, 0, 3, false);
        assert_eq!((t.m.oy, t.m.cy), (33, 3));
        // A line near the end: the bottom.
        go!(t, scroll_to, 0, 40, false);
        assert_eq!((t.m.oy, t.m.cy), (0, 7));
    }

    #[test]
    fn the_cursor_line_scrolls_to_a_row() {
        let mut t = Tm::new(10, 6, NUMBERS, VI);
        t.at(1, 8);
        assert_eq!(t.m.cy, 2);
        assert_eq!((t.m.middle_row(), t.m.bottom_row()), (2, 5));
        go!(t, scroll_cursor_to, 5);
        assert_eq!((t.m.oy, t.m.cy), (3, 5));
        assert_eq!(t.pos(), (1, 8));
        go!(t, scroll_cursor_to, 2);
        assert_eq!((t.m.oy, t.m.cy), (0, 2));
        // The content does not reach: nothing moves.
        go!(t, scroll_cursor_to, 0);
        assert_eq!((t.m.oy, t.m.cy), (0, 2));
        assert_eq!(t.pos(), (1, 8));
    }

    #[test]
    fn goto_line_takes_a_number_of_lines_from_the_end() {
        let mut t = Tm::new(10, 6, NUMBERS, VI);
        go!(t, goto_line, b"3");
        assert_eq!(t.m.oy, 3);
        assert_eq!(rows(&t.m)[0], "l3   [3/6]");
        go!(t, goto_line, b"0");
        assert_eq!(t.m.oy, 0);
        // Past the history, and -1, are its top.
        go!(t, goto_line, b"99");
        assert_eq!(t.m.oy, 6);
        go!(t, goto_line, b"1");
        go!(t, goto_line, b"-1");
        assert_eq!(t.m.oy, 6);
        // Not a number, or too small: nothing changes.
        go!(t, goto_line, b"2");
        go!(t, goto_line, b"x");
        go!(t, goto_line, b"-2");
        go!(t, goto_line, b"\xff");
        go!(t, goto_line, b"");
        assert_eq!(t.m.oy, 2);
    }

    #[test]
    fn the_top_middle_and_bottom_line() {
        let mut t = Tm::new(10, 6, NUMBERS, VI);
        t.at(2, 8);
        go!(t, top_line);
        assert_eq!((t.m.cx, t.m.cy), (0, 0));
        go!(t, middle_line);
        assert_eq!((t.m.cx, t.m.cy), (0, 2));
        go!(t, bottom_line);
        assert_eq!((t.m.cx, t.m.cy), (0, 5));
    }

    #[test]
    fn the_ends_of_the_history() {
        let mut t = Tm::new(10, 6, NUMBERS, VI);
        t.at(1, 8);
        go!(t, history_top);
        assert_eq!(t.pos(), (0, 0));
        assert_eq!(t.m.oy, 6);
        go!(t, history_bottom);
        assert_eq!(t.pos(), (2, 11));
        assert_eq!((t.m.oy, t.m.cy), (0, 5));
    }

    #[test]
    fn prompts_are_lines_with_the_flag() {
        let mut t = Tm::new(10, 6, NUMBERS, VI);
        t.m.backing.grid.get_line(2).flags |= GridLineFlag::START_PROMPT;
        t.m.backing.grid.get_line(4).flags |= GridLineFlag::START_OUTPUT;
        t.m.backing.grid.get_line(9).flags |= GridLineFlag::START_PROMPT;
        t.at(1, 7);
        go!(t, cursor_prompt, false, false);
        assert_eq!(t.pos(), (0, 2));
        assert_eq!((t.m.oy, t.m.cy), (4, 0));
        // No prompt above: nothing moves.
        go!(t, cursor_prompt, false, false);
        assert_eq!(t.pos(), (0, 2));
        go!(t, cursor_prompt, true, true);
        assert_eq!(t.pos(), (0, 4));
        go!(t, cursor_prompt, true, false);
        assert_eq!(t.pos(), (0, 9));
        assert_eq!((t.m.oy, t.m.cy), (0, 3));
        go!(t, cursor_prompt, true, false);
        assert_eq!(t.pos(), (0, 9));
        go!(t, cursor_prompt, false, true);
        assert_eq!(t.pos(), (0, 4));
    }

    #[test]
    fn the_other_end_of_a_selection() {
        let mut t = Tm::new(24, 4, TEXT, VI);
        // Nothing selected: nothing happens.
        t.at(2, 3);
        go!(t, other_end);
        assert_eq!(t.pos(), (2, 3));

        go!(t, start_selection);
        go!(t, cursor_down, false);
        go!(t, cursor_right, false);
        assert_eq!(t.pos(), (3, 4));
        go!(t, other_end);
        assert_eq!(t.pos(), (2, 3));
        assert!(t.m.cursordrag == cursordrag::CURSORDRAG_SEL);
        // The start now follows the cursor.
        go!(t, cursor_left);
        assert_eq!((t.m.selx, t.m.sely), (1, 3));
        assert_eq!((t.m.endselx, t.m.endsely), (3, 4));
        go!(t, other_end);
        assert_eq!(t.pos(), (3, 4));
        assert!(t.m.cursordrag == cursordrag::CURSORDRAG_ENDSEL);
    }

    #[test]
    fn the_other_end_is_scrolled_to() {
        let mut t = Tm::new(10, 6, NUMBERS, VI);
        t.at(1, 10);
        go!(t, start_selection);
        go!(t, history_top);
        go!(t, redraw_screen);
        assert_eq!((t.m.endselx, t.m.endsely), (0, 0));
        // The start is below the screen: it becomes the bottom row.
        go!(t, other_end);
        assert_eq!(t.pos(), (1, 10));
        assert_eq!((t.m.oy, t.m.cy), (1, 5));
        // The end is above the screen: it becomes the top row.
        go!(t, other_end);
        assert_eq!(t.pos(), (0, 0));
        assert_eq!((t.m.oy, t.m.cy), (6, 0));
    }

    #[test]
    fn the_mark_and_the_cursor_change_places() {
        let mut t = Tm::new(10, 6, NUMBERS, VI);
        t.at(2, 9);
        t.m.set_mark();
        assert_eq!((t.m.mx, t.m.my), (2, 9));
        assert!(t.m.showmark);
        go!(t, history_top);
        go!(t, jump_to_mark);
        assert_eq!(t.pos(), (2, 9));
        assert_eq!((t.m.oy, t.m.cy), (0, 3));
        assert_eq!((t.m.mx, t.m.my), (0, 0));
        // A mark in the history becomes the top row.
        go!(t, jump_to_mark);
        assert_eq!(t.pos(), (0, 0));
        assert_eq!((t.m.oy, t.m.cy), (6, 0));
        assert_eq!((t.m.mx, t.m.my), (2, 9));
    }

    #[test]
    fn selecting_a_line_selects_whole_lines() {
        let mut t = Tm::new(24, 4, TEXT, VI);
        t.at(4, 3);
        go!(t, select_line, 1);
        assert_eq!((t.m.selx, t.m.sely), (0, 3));
        assert_eq!((t.m.endselx, t.m.endsely), (11, 3));
        assert!(t.m.selflag == selflag::SEL_LINE);
        assert!(t.m.lineflag == line_sel::LINE_SEL_LEFT_RIGHT);
        assert_eq!((t.m.dx, t.m.dy), (4, 3));
        // The selection grows by lines.
        go!(t, cursor_down, false);
        assert_eq!((t.m.endselx, t.m.endsely), (7, 4));
        // Up past the first line the other end takes over.
        go!(t, cursor_up, false);
        go!(t, cursor_up, false);
        assert_eq!((t.m.selx, t.m.sely), (0, 2));
        assert_eq!((t.m.endselx, t.m.endsely), (11, 3));

        // With a prefix more lines are selected at once.
        let mut t = Tm::new(24, 4, TEXT, VI);
        t.at(4, 3);
        go!(t, select_line, 3);
        assert_eq!((t.m.selx, t.m.sely), (0, 3));
        assert_eq!((t.m.endselx, t.m.endsely), (4, 5));
    }

    #[test]
    fn selecting_a_word_selects_from_its_start_to_its_end() {
        for (keys, end) in [(VI, 6), (EMACS, 7)] {
            let mut t = Tm::new(24, 4, TEXT, keys);
            // The a of "bar" in "foo.bar baz".
            t.at(5, 3);
            go!(t, select_word, c".");
            assert_eq!((t.m.selx, t.m.sely), (4, 3));
            assert_eq!((t.m.endselx, t.m.endsely), (end, 3));
            assert_eq!((t.m.selrx, t.m.selry), (4, 3));
            assert_eq!((t.m.endselrx, t.m.endselry), (end, 3));
            assert!(t.m.selflag == selflag::SEL_WORD);
            assert_eq!(t.m.separators.as_deref(), Some(c"."));
            assert_eq!((t.m.dx, t.m.dy), (5, 3));
        }
    }

    #[test]
    fn selecting_a_word_of_one_character() {
        let mut t = Tm::new(24, 4, TEXT, VI);
        // The a of "(a [b] c)" with the brackets as separators.
        t.at(12, 2);
        go!(t, select_word, c"()[]");
        assert_eq!((t.m.selx, t.m.sely), (12, 2));
        assert_eq!((t.m.endselx, t.m.endsely), (12, 2));
    }

    /// 3.8 leaves no gap on a screen of fewer than four rows and puts the
    /// cursor under it.
    #[test]
    fn scroll_to_keeps_the_cursor_on_a_small_screen() {
        for sy in 1..4 {
            let mut t = Tm::new(10, sy, &"x\n".repeat(20), VI);
            let hsize = t.m.backing.grid.hsize;
            assert_eq!(hsize, 21 - sy);
            // A line in the middle of the history becomes the bottom row.
            go!(t, scroll_to, 0, 10, false);
            assert_eq!(t.pos(), (0, 10));
            assert_eq!((t.m.oy, t.m.cy), (hsize + sy - 11, sy - 1));
            // The first and the last line.
            go!(t, scroll_to, 0, 0, false);
            assert_eq!((t.m.oy, t.m.cy), (hsize, 0));
            go!(t, scroll_to, 0, 20, false);
            assert_eq!((t.m.oy, t.m.cy), (0, sy - 1));
            assert_eq!(t.pos(), (0, 20));
        }
    }

    /// 3.8 takes an end on the line just under the bottom row as shown
    /// and puts the cursor under the screen.
    #[test]
    fn the_other_end_just_past_the_screen_is_scrolled_to() {
        let mut t = Tm::new(10, 6, NUMBERS, VI);
        t.at(1, 10);
        go!(t, start_selection);
        // Up until the start is the line under the bottom row.
        for _ in 0..6 {
            go!(t, cursor_up, false);
        }
        assert_eq!(t.pos(), (1, 4));
        assert_eq!((t.m.oy, t.m.cy), (t.m.backing.grid.hsize - 4, 0));
        go!(t, other_end);
        assert_eq!(t.pos(), (1, 10));
        assert_eq!(t.m.cy, 5);
        t.assert_drawn();

        // The other end is now the line just above the top row.
        assert_eq!(t.m.backing.grid.hsize - t.m.oy, 5);
        go!(t, other_end);
        assert_eq!(t.pos(), (1, 4));
        assert_eq!(t.m.cy, 0);
        t.assert_drawn();
    }

    /// A jump back to after a space finds the blank cell under a cursor
    /// that is past the end of its line and steps on to the next line.
    /// 3.8 counts the rows to draw from the wrong end there and lets
    /// the cursor leave the screen.
    #[test]
    fn a_jump_to_a_space_back_from_an_empty_line_goes_down() {
        const LINES: &str = "one\ntwo\nthree\nfour\n\nsix\nseven";
        let mut t = Tm::new(10, 4, LINES, VI);
        assert_eq!(t.m.backing.grid.hsize, 3);
        t.at(0, 4);
        assert_eq!((t.m.oy, t.m.cy), (0, 1));
        go!(t, start_selection);
        jump(&mut t, window_copy::WINDOW_COPY_JUMPTOBACKWARD, b' ');
        go!(t, jump_again, 1);
        assert_eq!(t.pos(), (0, 5));
        assert_eq!((t.m.oy, t.m.cy), (0, 2));
        t.assert_drawn();

        // From the bottom row the view follows.
        let mut t = Tm::new(10, 4, LINES, VI);
        t.at(0, 0);
        t.at(0, 4);
        assert_eq!((t.m.oy, t.m.cy), (2, 3));
        go!(t, start_selection);
        jump(&mut t, window_copy::WINDOW_COPY_JUMPTOBACKWARD, b' ');
        go!(t, jump_again, 1);
        assert_eq!(t.pos(), (0, 5));
        assert_eq!((t.m.oy, t.m.cy), (1, 3));
        t.assert_drawn();
    }

    /// The first character of a wrapped line can be on a row below the
    /// cursor's, where 3.8 has the same faults as for the jump.
    #[test]
    fn back_to_indentation_goes_down_a_wrapped_line_of_spaces() {
        let text = format!("one\ntwo\nthree\n{}word\nfive\nsix", " ".repeat(8));
        let mut t = Tm::new(8, 4, &text, VI);
        assert_eq!(t.m.backing.grid.hsize, 3);
        t.at(3, 3);
        assert_eq!((t.m.oy, t.m.cy), (0, 0));
        go!(t, start_selection);
        go!(t, cursor_back_to_indentation);
        assert_eq!(t.pos(), (0, 4));
        assert_eq!((t.m.oy, t.m.cy), (0, 1));
        t.assert_drawn();

        // From the bottom row the view follows.
        let mut t = Tm::new(8, 4, &text, VI);
        t.at(0, 0);
        t.at(3, 3);
        assert_eq!((t.m.oy, t.m.cy), (3, 3));
        go!(t, start_selection);
        go!(t, cursor_back_to_indentation);
        assert_eq!(t.pos(), (0, 4));
        assert_eq!((t.m.oy, t.m.cy), (2, 3));
        t.assert_drawn();
    }

    /// The cursor after the last column of the bottom row has no search
    /// mark. 3.8 reads the byte after its marks there. Only emacs keys
    /// let the cursor that far.
    #[test]
    fn marks_are_drawn_with_the_cursor_after_the_last_cell() {
        {
            let mut t = Tm::new(5, 2, "one\nab cd", EMACS);
            let mut marks = vec![0; 10];
            marks[8] = 1;
            marks[9] = 1;
            t.m.searchmark = Some(marks);
            t.m.searchcount = -1;
            t.at(3, 1);
            go!(t, cursor_end_of_line);
            assert_eq!((t.m.cx, t.m.cy), (5, 1));
            t.assert_drawn();
            assert_eq!(t.m.search_mark_at(t.m.cx, 1), Some(10));
        }
    }

    /// On the last line of the grid the reader's word motions stop one
    /// past the line's length, which 3.8 lets be a column past the one
    /// after the last.
    #[test]
    fn words_end_on_the_screen_on_a_full_last_line() {
        for keys in [VI, EMACS] {
            let mut t = Tm::new(5, 2, "one\nab cd", keys);
            t.at(3, 1);
            // The cursor limit takes the vi cursor back to the last cell.
            let end = if keys == VI { 4 } else { 5 };
            go!(t, cursor_next_word, c"");
            assert_eq!(t.pos(), (end, 1));
            go!(t, cursor_next_word, c"");
            assert_eq!(t.pos(), (end, 1));
            t.at(3, 1);
            go!(t, cursor_next_word_end, c"", false);
            assert_eq!(t.pos(), (if keys == VI { 4 } else { 5 }, 1));
            go!(t, cursor_next_word_end, c"", false);
            assert_eq!(t.pos(), (if keys == VI { 4 } else { 5 }, 1));
            t.at(3, 1);
            go!(t, select_word, c"");
            assert!(t.m.endselx <= 5, "selection end {}", t.m.endselx);
            assert!(t.m.cx <= 5, "cursor {}", t.m.cx);
        }
    }

    /// A small random number generator (xorshift).
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
    }

    /// Text of up to 40 lines for the random test: words, brackets and
    /// punctuation, empty lines, lines longer than `sx`, wide characters
    /// and tabs.
    fn random_text(rng: &mut Rng, sx: u32) -> String {
        const PIECES: [&str; 14] = [
            "word", "a", " ", "  ", ".", "(", ")", "[x]", "{", "}", "\u{3042}", "\u{6f22}\u{5b57}",
            "\t", "foo_bar",
        ];
        let mut text = String::new();
        for line in 0..rng.below(41) {
            if line != 0 {
                text.push('\n');
            }
            let pieces = match rng.below(6) {
                0 => 0,
                1 => u64::from(sx) / 2 + rng.below(u64::from(sx) * 2),
                _ => rng.below(8),
            };
            for _ in 0..pieces {
                text.push_str(PIECES[rng.below(PIECES.len() as u64) as usize]);
            }
        }
        text
    }

    /// What must hold after every motion: the cursor is on the screen
    /// (its column may be one past the last), the view is not past the
    /// history, and the ends of the selection are on the grid.
    fn check(m: &CopyMode) -> Result<(), String> {
        let (sx, sy) = (m.screen.grid.sx, m.screen.grid.sy);
        let hsize = m.backing.grid.hsize;
        if m.cy >= sy {
            return Err(format!("cursor row {} of {sy}", m.cy));
        }
        if m.cx > sx {
            return Err(format!("cursor column {} of {sx}", m.cx));
        }
        if m.oy > hsize {
            return Err(format!("offset {} with a history of {hsize}", m.oy));
        }
        if m.screen.sel.is_some() || m.lineflag != line_sel::LINE_SEL_NONE {
            for (name, x, y) in [("start", m.selx, m.sely), ("end", m.endselx, m.endsely)] {
                if y >= hsize + sy || x > sx {
                    return Err(format!("selection {name} at {x},{y}, grid {sx} by {}", hsize + sy));
                }
            }
        }
        Ok(())
    }

    /// One random step of the random test. It tells `note` its name
    /// before it runs.
    fn random_step(t: &mut Tm, rng: &mut Rng, note: &mut dyn FnMut(&'static str)) {
        let np = 1 + rng.below(3) as u32;
        let seps = if rng.below(2) == 0 { c"" } else { c".()[]{}_" };
        match rng.below(46) {
            0 => {
                note("left");
                go!(t, cursor_left);
            }
            1 => {
                note("right");
                let all = t.m.screen.sel.is_some() && t.m.rectflag;
                go!(t, cursor_right, all);
            }
            2 => {
                note("up");
                go!(t, cursor_up, false);
            }
            3 => {
                note("down");
                go!(t, cursor_down, false);
            }
            4 => {
                note("scroll-up");
                go!(t, cursor_up, true);
            }
            5 => {
                note("scroll-down");
                go!(t, cursor_down, true);
            }
            6 => {
                note("start-of-line");
                go!(t, cursor_start_of_line);
            }
            7 => {
                note("end-of-line");
                go!(t, cursor_end_of_line);
            }
            8 => {
                note("back-to-indentation");
                go!(t, cursor_back_to_indentation);
            }
            9 => {
                note("next-word");
                go!(t, cursor_next_word, seps);
            }
            10 => {
                note("next-word-end");
                go!(t, cursor_next_word_end, seps, false);
            }
            11 => {
                note("previous-word");
                go!(t, cursor_previous_word, seps, 1);
            }
            12..=15 => {
                note("jump");
                let kinds = [
                    window_copy::WINDOW_COPY_JUMPFORWARD,
                    window_copy::WINDOW_COPY_JUMPBACKWARD,
                    window_copy::WINDOW_COPY_JUMPTOFORWARD,
                    window_copy::WINDOW_COPY_JUMPTOBACKWARD,
                ];
                let chars = *b"a (xq";
                let ch = chars[rng.below(5) as usize];
                t.m.jumptype = kinds[rng.below(4) as usize];
                t.m.jumpchar = Some(cell(&[ch], 1).data);
                go!(t, jump_again, np);
            }
            16 => {
                note("jump-again");
                go!(t, jump_again, np);
            }
            17 => {
                note("jump-reverse");
                go!(t, jump_reverse, np);
            }
            18 => {
                note("next-matching-bracket");
                go!(t, next_matching_bracket, np);
            }
            19 => {
                note("previous-matching-bracket");
                go!(t, previous_matching_bracket, np);
            }
            20 => {
                note("previous-paragraph");
                go!(t, previous_paragraph);
            }
            21 => {
                note("next-paragraph");
                go!(t, next_paragraph);
            }
            22 => {
                note("page-up");
                go!(t, pageup, rng.below(2) == 0);
            }
            23 => {
                note("page-down");
                // The mode would end: the test goes on with the mode as
                // it is, which the adapter never does.
                let _ = go!(t, pagedown, rng.below(2) == 0, false);
            }
            24 => {
                note("goto-line");
                let line = rng.below(u64::from(t.m.backing.grid.hsize) + 3) as i64 - 1;
                go!(t, goto_line, line.to_string().as_bytes());
            }
            25 => {
                note("other-end");
                go!(t, other_end);
            }
            26 => {
                note("set-mark");
                t.m.set_mark();
            }
            27 => {
                note("jump-to-mark");
                go!(t, jump_to_mark);
            }
            28 => {
                note("top-line");
                go!(t, top_line);
            }
            29 => {
                note("middle-line");
                go!(t, middle_line);
            }
            30 => {
                note("bottom-line");
                go!(t, bottom_line);
            }
            31 => {
                note("history-top");
                go!(t, history_top);
            }
            32 => {
                note("history-bottom");
                go!(t, history_bottom);
            }
            33 => {
                note("scroll-to");
                let to = [0, t.m.middle_row(), t.m.bottom_row()][rng.below(3) as usize];
                go!(t, scroll_cursor_to, to);
            }
            34 => {
                note("prompt");
                go!(t, cursor_prompt, rng.below(2) == 0, rng.below(2) == 0);
            }
            35 | 36 => {
                note("begin-selection");
                t.m.lineflag = line_sel::LINE_SEL_NONE;
                t.m.selflag = selflag::SEL_CHAR;
                go!(t, start_selection);
            }
            37 => {
                note("clear-selection");
                go!(t, clear_selection);
            }
            38 => {
                note("stop-selection");
                t.m.stop_selection();
            }
            39 => {
                note("rectangle-toggle");
                go!(t, rectangle_toggle);
            }
            40 => {
                note("select-line");
                go!(t, select_line, np);
            }
            41 => {
                note("select-word");
                go!(t, select_word, seps);
            }
            42 => {
                note("redraw");
                go!(t, redraw_screen);
            }
            43 => {
                note("scroll command");
                // The commands, which move only the view with a
                // selection, by up to two screens.
                use super::super::command::{CommandInput, CoreCommand};
                let cmd = [CoreCommand::ScrollUp, CoreCommand::ScrollDown, CoreCommand::ScrollDownAndCancel]
                    [rng.below(3) as usize];
                let input = CommandInput {
                    prefix: 1 + rng.below(u64::from(2 * t.m.screen.grid.sy)) as u32,
                    arg: None,
                    start_output: false,
                    separators: seps,
                    dragging: rng.below(2) == 0,
                    search: None,
                    copy_prefix: None,
                    pipe_command: None,
                    paste: true,
                    clipboard: true,
                    has_session: true,
            source: None,
                };
                let _ = t.m.run_command(&mut t.sink, &t.look, &t.host, cmd, &input);
            }
            _ => {
                note("cursor");
                // The cursor keys again: they are what is used most.
                match rng.below(4) {
                    0 => go!(t, cursor_left),
                    1 => go!(t, cursor_right, false),
                    2 => go!(t, cursor_up, false),
                    _ => go!(t, cursor_down, false),
                }
            }
        }
    }

    /// Random motions at random sizes over random text, with and without
    /// a selection, checking after each that the cursor, the view and
    /// the selection are where they can be. `COPY_MODE_SEEDS=n` runs
    /// more seeds.
    #[test]
    fn random_motions_keep_the_cursor_and_the_view_in_place() {
        let seeds: u64 = std::env::var("COPY_MODE_SEEDS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(300);
        // COPY_MODE_SEED=n runs that seed alone and prints every step.
        let one: Option<u64> = std::env::var("COPY_MODE_SEED").ok().and_then(|s| s.parse().ok());
        let mut failures = Vec::new();
        for seed in one.map_or(1..=seeds, |seed| seed..=seed) {
            let trail = RefCell::new(Vec::new());
            let result = catch_unwind(AssertUnwindSafe(|| {
                let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
                let (sx, sy) = (4 + rng.below(40) as u32, 1 + rng.below(12) as u32);
                let keys = if rng.below(2) == 0 { VI } else { EMACS };
                let text = random_text(&mut rng, sx);
                let mut t = Tm::new(sx, sy, &text, keys);
                let lines = t.m.backing.grid.hsize + sy;
                for _ in 0..rng.below(4) {
                    let line = rng.below(u64::from(lines)) as u32;
                    t.m.backing.grid.get_line(line).flags |= if rng.below(2) == 0 {
                        GridLineFlag::START_PROMPT
                    } else {
                        GridLineFlag::START_OUTPUT
                    };
                }
                if rng.below(4) == 0 {
                    // A search was made: its marks are made again as the
                    // view moves.
                    let (text, regex) = [("a", false), ("b c", false), ("[a-c]+", true), ("^b", true)]
                        [rng.below(4) as usize];
                    t.m.searchstr = Some(text.to_string());
                    t.m.searchregex = regex;
                    t.m.searchmark = Some(vec![0u8; (sx * sy) as usize]);
                    t.m.searchcount = -1;
                }
                trail.borrow_mut().push(format!("{sx}x{sy} keys {} {lines} lines", keys as i32));
                for _ in 0..120 {
                    let before = format!(
                        "at {},{} oy {} sel {} rect {} line {:?}",
                        t.m.cx,
                        t.m.cy,
                        t.m.oy,
                        t.m.screen.sel.is_some(),
                        t.m.rectflag,
                        t.m.lineflag as i32
                    );
                    trail.borrow_mut().push(before);
                    random_step(&mut t, &mut rng, &mut |name| {
                        trail.borrow_mut().push(name.to_string());
                    });
                    if let Err(e) = check(&t.m) {
                        panic!("{e}");
                    }
                }
            }));
            if let Err(e) = result {
                let why = e
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| e.downcast_ref::<&str>().map(ToString::to_string))
                    .unwrap_or_default();
                let trail = trail.borrow();
                let n = trail.len();
                if one.is_some() {
                    println!("{}", trail.join("\n"));
                }
                failures.push(format!(
                    "seed {seed} ({}): {why}, after {:?}",
                    trail[0],
                    &trail[n.saturating_sub(4)..]
                ));
            }
        }
        assert!(failures.is_empty(), "{} seeds failed:\n{}", failures.len(), failures.join("\n"));
    }
}
