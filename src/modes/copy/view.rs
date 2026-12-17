//! Output added to view mode.
//!
//! View mode shows what commands print (run-shell, the configuration's
//! errors) as lines added to the end of its backing screen
//! (`window_copy_vadd`). A line goes in three steps: `view_start_line`
//! moves the backing screen's cursor to a new line, then the adapter
//! parses the text into the backing screen with the mode's parser
//! (which keeps its state from line to line, as in 3.8) or the core
//! writes it as it is (`view_put`), and `view_end_line` follows the
//! history and draws what changed.

#![forbid(unsafe_code)]

use tmux_grid::GRID_DEFAULT_CELL;

use super::draw::Offline;
use super::state::{CopyHost, CopyLook, CopyMode};
use crate::screen::writer::{ScreenWriter, WriterSink, WriterState, make_collect_list};

/// Where the backing screen stood when a line of view mode output
/// started, for `view_end_line`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[must_use]
pub(crate) struct ViewLine {
    /// The size of the history.
    hsize: u32,
    /// The row of the backing screen's cursor.
    cy: u32,
}

impl CopyMode {
    /// Runs `f` with a writer on the backing screen, which no terminal
    /// shows.
    fn with_backing<S: WriterSink>(&mut self, sink: &mut S, f: impl FnOnce(&mut ScreenWriter<'_, Offline<'_, S>>)) {
        let sy = self.backing.grid.sy;
        self.backing.write_list.get_or_insert_with(|| make_collect_list(sy));
        let mut st = WriterState::new();
        let mut offline = Offline(sink);
        let mut w = ScreenWriter::new(&mut self.backing, &mut st, &mut offline);
        f(&mut w);
        w.collect_end();
        w.collect_flush(false, "window_copy_vadd");
    }

    /// Starts a line of output: on the second or later line the backing
    /// screen's cursor goes to the start of a new line.
    pub(crate) fn view_start_line<S: WriterSink>(&mut self, sink: &mut S) -> ViewLine {
        let hsize = self.backing.grid.hsize;
        if self.backing_written {
            self.with_backing(sink, |w| {
                w.carriage_return();
                w.linefeed(false, 8);
            });
        } else {
            self.backing_written = true;
        }
        ViewLine {
            hsize,
            cy: self.backing.cy,
        }
    }

    /// Writes `text` at the backing screen's cursor in the default style,
    /// without parsing it (`screen_write_vnputs`).
    pub(crate) fn view_put<S: WriterSink>(&mut self, sink: &mut S, text: &[u8]) {
        self.with_backing(sink, |w| w.nputs(0, &GRID_DEFAULT_CELL, text));
    }

    /// Ends a line of output: the view stays where it was when the
    /// history grew, the top row is drawn again when there is history
    /// and the rows the output reached are drawn.
    pub(crate) fn view_end_line<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        line: ViewLine,
    ) {
        self.oy += self.backing.grid.hsize - line.hsize;

        // If the history has changed, draw the top line. (If there's
        // any history at all, it has changed.)
        if self.backing.grid.hsize != 0 {
            self.redraw_lines(sink, look, host, 0, 1);
        }

        // Write the new lines.
        self.redraw_lines(sink, look, host, line.cy, self.backing.cy - line.cy + 1);
    }
}

#[cfg(test)]
mod tests {
    use tmux_grid::GridLineFlag;

    use super::super::state::testing::{TestHost, look, rows};
    use super::*;
    use crate::screen::writer::testing::Recorder;
    use crate::screen::Screen;
    use crate::keys::bindings::ModeKey;

    /// An empty view mode of `sx` by `sy`.
    fn view(sx: u32, sy: u32) -> CopyMode {
        let mut m = CopyMode::new(
            Screen::new(sx, sy, 0),
            Box::new(Screen::new(sx, sy, u32::MAX)),
            ModeKey::Vi,
        );
        m.viewmode = true;
        m
    }

    /// Adds `text` as a line written as it is.
    fn add(m: &mut CopyMode, text: &str) {
        let host = TestHost::default();
        let mut sink = Recorder::default();
        let line = m.view_start_line(&mut sink);
        m.view_put(&mut sink, text.as_bytes());
        // No position line, so the top row shows the text.
        let mut l = look(ModeKey::Vi);
        l.position_format = b"-".to_vec();
        m.view_end_line(&mut sink, &l, &host, line);
    }

    #[test]
    fn lines_go_one_below_the_other_and_into_the_history() {
        let mut m = view(10, 2);
        add(&mut m, "one");
        add(&mut m, "two");
        assert_eq!(rows(&m), ["one", "two"]);
        assert_eq!((m.backing.grid.hsize, m.oy), (0, 0));
        add(&mut m, "three");
        // The view stays on what it showed.
        assert_eq!((m.backing.grid.hsize, m.oy), (1, 1));
        assert_eq!(rows(&m), ["one", "two"]);
    }

    #[test]
    fn a_long_line_wraps_on_the_backing_screen() {
        let mut m = view(4, 3);
        add(&mut m, "abcdef");
        assert_eq!(rows(&m), ["abcd", "ef", ""]);
        assert!(m.backing.grid.line(0).flags.intersects(GridLineFlag::WRAPPED));
        add(&mut m, "g");
        assert_eq!(rows(&m), ["abcd", "ef", "g"]);
    }
}
