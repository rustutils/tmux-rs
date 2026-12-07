//! Dragging the mouse in copy mode.
//!
//! The methods here are window-copy.c's drag functions over a
//! `CopyMode`, given the place of the mouse on the shown screen (a
//! column of the screen, before the line number gutter is taken off,
//! and a row). The adapter finds the pane and the mode, takes the
//! client's drag over and runs the timer that scrolls while the mouse
//! is held at the top or bottom row: a method that wants it says so.

#![forbid(unsafe_code)]

use super::state::{CopyHost, CopyLook, CopyMode, cursordrag, line_sel, selflag};
use crate::screen_::screen_selected;
use crate::screen_writer::WriterSink;

/// Where a place of the shown screen is in the selection, for a drag
/// that starts there (`window_copy_mouse_in_selection`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum InSelection {
    /// Outside it, or there is none.
    Outside,
    /// On its start, or inside it nearer the start than the end.
    Start,
    /// On its end, or inside it nearer the end.
    End,
}

impl CopyMode {
    /// Where `x`, `y` of the shown screen is in the selection
    /// (`window_copy_mouse_in_selection`). The cursor counts as in it,
    /// and a place inside it belongs to the nearer end, the start when
    /// both are as near, counting each line as one column longer than
    /// the screen.
    pub(crate) fn mouse_in_selection(&self, look: &CopyLook, x: u32, y: u32) -> InSelection {
        if self.screen.sel.is_none() {
            return InSelection::Outside;
        }
        let sx = self.screen.grid.sx;
        let sy = self.screen.grid.sy;
        let width = self.line_number_width(look.line_numbers);
        let screeny = self.backing.grid.hsize - self.oy;

        // On one of the ends, if it is on the screen.
        let on = |px: u32, py: u32| {
            py >= screeny && py - screeny < sy && x == Self::cursor_offset(width, px, sx) && y == py - screeny
        };
        if on(self.selx, self.sely) {
            return InSelection::Start;
        }
        if on(self.endselx, self.endsely) {
            return InSelection::End;
        }

        let cursorx = Self::cursor_offset(width, self.cx, sx);
        if (x != cursorx || y != self.cy) && !screen_selected(&self.screen, x, y) {
            return InSelection::Outside;
        }

        let mx = i64::from(Self::cursor_unoffset(width, x, sx));
        let my = i64::from(screeny + y);
        let line = i64::from(sx) + 1;
        let mpos = my * line + mx;
        let spos = i64::from(self.sely) * line + i64::from(self.selx);
        let epos = i64::from(self.endsely) * line + i64::from(self.endselx);
        if (mpos - spos).abs() <= (mpos - epos).abs() {
            InSelection::Start
        } else {
            InSelection::End
        }
    }

    /// Starts a drag at `x`, `y` of the shown screen
    /// (`window_copy_start_drag`). A drag from an end of the selection,
    /// or from inside it, moves the nearer end. Otherwise a drag
    /// outside the word or line selected before starts a selection by
    /// character there, and one in it goes on selecting by word or
    /// line. The caller goes on with `drag_update` at where the mouse is
    /// now.
    pub(crate) fn start_drag<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        x: u32,
        mut y: u32,
    ) {
        let at = self.mouse_in_selection(look, x, y);
        let mut x = self.unoffset(look.line_numbers, x);

        let yg = self.backing.grid.hsize + y - self.oy;
        if at != InSelection::Outside || x < self.selrx || x > self.endselrx || yg != self.selry {
            self.lineflag = line_sel::LINE_SEL_NONE;
            self.selflag = selflag::SEL_CHAR;
        }
        match self.selflag {
            selflag::SEL_WORD => {
                if let Some(separators) = self.separators.clone() {
                    self.update_cursor(sink, look, host, x, y);
                    let (px, py) = self.previous_word_pos(&separators);
                    x = px;
                    y = py - (self.backing.grid.hsize - self.oy);
                }
                self.update_cursor(sink, look, host, x, y);
            }
            selflag::SEL_LINE => self.update_cursor(sink, look, host, 0, y),
            selflag::SEL_CHAR => {
                self.update_cursor(sink, look, host, x, y);
                match at {
                    InSelection::Outside => self.start_selection(sink, look, host),
                    InSelection::Start | InSelection::End => {
                        self.cursordrag = if at == InSelection::Start {
                            cursordrag::CURSORDRAG_SEL
                        } else {
                            cursordrag::CURSORDRAG_ENDSEL
                        };
                        self.update_selection(sink, look, host, true, false);
                    }
                }
            }
        }

        self.redraw_screen(sink, look, host);
    }

    /// Moves the cursor and the end of the selection to `x`, `y` of the
    /// shown screen (`window_copy_drag_update`). At the top or bottom
    /// row it scrolls a line and says the drag scroll timer should run.
    pub(crate) fn drag_update<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        x: u32,
        y: u32,
    ) -> bool {
        let x = self.unoffset(look.line_numbers, x);
        let old_cx = self.cx;
        let old_cy = self.cy;

        self.update_cursor(sink, look, host, x, y);
        if self.update_selection(sink, look, host, true, false) {
            self.redraw_selection(sink, look, host, old_cy);
        }
        if old_cy != self.cy || old_cx == self.cx {
            if y == 0 {
                self.cursor_up(sink, look, host, true);
                return true;
            } else if y == self.screen.grid.sy - 1 {
                self.cursor_down(sink, look, host, true);
                return true;
            }
        }
        false
    }

    /// Scrolls a line while a drag is held at the top or bottom row (the
    /// drag scroll timer). Says whether the timer should run again.
    pub(crate) fn drag_scroll<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) -> bool {
        if self.cy == 0 {
            self.cursor_up(sink, look, host, true);
            true
        } else if self.cy == self.screen.grid.sy - 1 {
            self.cursor_down(sink, look, host, true);
            true
        } else {
            false
        }
    }

    /// Ends a drag with the mouse released at `x`, `y` of the shown
    /// screen (`window_copy_drag_release`). With line numbers shown the
    /// cursor follows the release (3.8). The drag no longer holds an end
    /// of the selection, and the caller stops the drag scroll timer.
    pub(crate) fn drag_release<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        x: u32,
        y: u32,
    ) {
        if self.line_numbers_active(look.line_numbers) {
            self.drag_update(sink, look, host, x, y);
        }
        self.cursordrag = cursordrag::CURSORDRAG_NONE;
    }
}

#[cfg(test)]
mod tests {
    use super::super::command::{CommandInput, CoreCommand as C};
    use super::super::state::LineNumbers;
    use super::super::state::testing::{TestHost, look, mode};
    use super::*;
    use crate::modekey;
    use crate::screen_writer::testing::Recorder;

    const VI: modekey = modekey::MODEKEY_VI;

    /// Three lines, "one two three" selected from column 2 to 8 of row
    /// 0 with the cursor at the end.
    fn selected() -> CopyMode {
        let host = TestHost::default();
        let mut m = mode(20, 3, &["one two three four", "five", "six"]);
        let mut sink = Recorder::default();
        m.run_command(&mut sink, &look(VI), &host, C::CursorRight, &CommandInput::with_prefix(2));
        m.start_selection(&mut sink, &look(VI), &host);
        m.run_command(&mut sink, &look(VI), &host, C::CursorRight, &CommandInput::with_prefix(6));
        m
    }

    /// Drags `m` from `from` to `to` and lets go there.
    fn drag(m: &mut CopyMode, l: &CopyLook, from: (u32, u32), to: (u32, u32)) {
        let host = TestHost::default();
        let mut sink = Recorder::default();
        m.start_drag(&mut sink, l, &host, from.0, from.1);
        m.drag_update(&mut sink, l, &host, to.0, to.1);
        m.drag_release(&mut sink, l, &host, to.0, to.1);
    }

    #[test]
    fn a_place_is_on_an_end_inside_or_outside_the_selection() {
        let m = selected();
        let l = look(VI);
        assert_eq!((m.selx, m.endselx, m.cx), (2, 8, 8));
        assert_eq!(m.mouse_in_selection(&l, 2, 0), InSelection::Start);
        assert_eq!(m.mouse_in_selection(&l, 8, 0), InSelection::End);
        assert_eq!(m.mouse_in_selection(&l, 4, 0), InSelection::Start);
        // As near both ends: the start.
        assert_eq!(m.mouse_in_selection(&l, 5, 0), InSelection::Start);
        assert_eq!(m.mouse_in_selection(&l, 6, 0), InSelection::End);
        assert_eq!(m.mouse_in_selection(&l, 1, 0), InSelection::Outside);
        assert_eq!(m.mouse_in_selection(&l, 9, 0), InSelection::Outside);
        assert_eq!(m.mouse_in_selection(&l, 4, 1), InSelection::Outside);
        // Without a selection nothing is in it.
        let none = mode(20, 3, &["one"]);
        assert_eq!(none.mouse_in_selection(&l, 0, 0), InSelection::Outside);
    }

    #[test]
    fn line_numbers_move_the_ends_past_the_gutter() {
        let mut m = selected();
        let mut l = look(VI);
        l.line_numbers = LineNumbers::Absolute;
        let width = m.line_number_width(l.line_numbers);
        assert!(width > 0);
        assert_eq!(m.mouse_in_selection(&l, width + 2, 0), InSelection::Start);
        assert_eq!(m.mouse_in_selection(&l, width + 8, 0), InSelection::End);
        // A drag from the start moves it, in the mode's columns.
        drag(&mut m, &l, (width + 2, 0), (width, 0));
        assert_eq!((m.selx, m.endselx), (0, 8));
    }

    #[test]
    fn a_drag_from_an_end_moves_that_end_and_lets_it_go() {
        let mut m = selected();
        let l = look(VI);
        drag(&mut m, &l, (8, 0), (12, 0));
        assert_eq!((m.selx, m.endselx), (2, 12));
        assert_eq!(m.cursordrag, cursordrag::CURSORDRAG_NONE);
        drag(&mut m, &l, (2, 0), (1, 1));
        assert_eq!((m.selx, m.sely, m.endselx, m.endsely), (1, 1, 12, 0));
        assert_eq!(m.get_selection(VI), Some(b"e four\nfi".to_vec()));
    }

    #[test]
    fn a_drag_from_outside_starts_again_by_character() {
        let mut m = selected();
        let l = look(VI);
        m.lineflag = line_sel::LINE_SEL_LEFT_RIGHT;
        drag(&mut m, &l, (0, 1), (2, 1));
        assert_eq!((m.selx, m.sely, m.endselx, m.endsely), (0, 1, 2, 1));
        assert_eq!(m.get_selection(VI), Some(b"fiv".to_vec()));
    }

    #[test]
    fn a_drag_held_at_the_bottom_scrolls() {
        let host = TestHost::default();
        let mut m = mode(10, 3, &["a", "b", "c", "d", "e", "f"]);
        let mut sink = Recorder::default();
        let l = look(modekey::MODEKEY_EMACS);
        m.run_command(&mut sink, &l, &host, C::HistoryTop, &CommandInput::with_prefix(1));
        let oy = m.oy;
        m.start_drag(&mut sink, &l, &host, 0, 0);
        assert!(m.drag_update(&mut sink, &l, &host, 0, 2));
        assert_eq!(m.oy, oy - 1);
        assert!(m.drag_scroll(&mut sink, &l, &host));
        assert_eq!(m.oy, oy - 2);
        // Away from the edge it stops.
        assert!(!m.drag_update(&mut sink, &l, &host, 1, 1));
        assert!(!m.drag_scroll(&mut sink, &l, &host));
    }

    #[test]
    fn with_vi_keys_a_drag_scrolls_once_as_in_3_8() {
        // A scroll with vi keys moves the cursor a row up as well, so
        // the cursor leaves the bottom row and the timer stops.
        let host = TestHost::default();
        let mut m = mode(10, 3, &["a", "b", "c", "d", "e", "f"]);
        let mut sink = Recorder::default();
        let l = look(VI);
        m.run_command(&mut sink, &l, &host, C::HistoryTop, &CommandInput::with_prefix(1));
        let oy = m.oy;
        m.start_drag(&mut sink, &l, &host, 0, 0);
        assert!(m.drag_update(&mut sink, &l, &host, 0, 2));
        assert_eq!((m.oy, m.cy), (oy - 1, 1));
        assert!(!m.drag_scroll(&mut sink, &l, &host));
    }
}
