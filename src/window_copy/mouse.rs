//! Dragging the mouse in copy mode.
//!
//! The methods here are window-copy.c's drag functions over a
//! `CopyMode`, given the place of the mouse on the shown screen (a
//! column of the screen, before the line number gutter is taken off,
//! and a row). The adapter finds the pane and the mode, takes the
//! client's drag over and runs the timer that scrolls while the mouse
//! is held at the top or bottom row: a method that wants it says so.

#![forbid(unsafe_code)]

use super::state::{CopyHost, CopyLook, CopyMode, selflag};
use crate::screen_writer::WriterSink;

impl CopyMode {
    /// Starts a drag at `x`, `y` of the shown screen
    /// (`window_copy_start_drag`): a click outside the word or line
    /// selected before starts a selection by character there, a click
    /// in it goes on selecting by word or line. The caller goes on with
    /// `drag_update` at where the mouse is now.
    pub(crate) fn start_drag<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        x: u32,
        mut y: u32,
    ) {
        let mut x = self.unoffset(look.line_numbers, x);

        let yg = self.backing.grid.hsize + y - self.oy;
        if x < self.selrx || x > self.endselrx || yg != self.selry {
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
                self.start_selection(sink, look, host);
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
    /// cursor follows the release (3.8). The drag scroll timer stops.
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
    }
}
