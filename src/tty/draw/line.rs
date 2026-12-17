//! What to write to draw a line of a screen (tmux 3.8's `tty_draw_line`).
//!
//! A line is drawn as runs: cells that look the same are collected and
//! written as one piece of text, and a stretch of empty cells is cleared
//! in one go. This file decides the runs. What a terminal needs to show
//! them (attributes, the cursor, the escape sequence that clears) is the
//! [`LineSink`]'s business, so nothing here knows a terminal.
#![forbid(unsafe_code)]

use tmux_grid::{GRID_DEFAULT_CELL, GridAttr, GridCell, GridFlag, GridLineFlag};
use tmux_types::Colour;

use crate::screen::{Screen, screen_selected_cell};

/// The most bytes of text collected before a run is written. tmux uses a
/// buffer of this size.
const BUFFER: usize = 1000;

/// Where the runs of a line go.
pub trait LineSink {
    /// The cell to draw in place of `gc`, which is not ASCII, on a
    /// terminal that is not UTF-8 (`tty_check_codeset`).
    fn map(&mut self, gc: &GridCell) -> GridCell;

    /// Whether the terminal's cursor waits at the end of the row above
    /// a line of `nx` columns drawn at column `atx`, so that text
    /// written now lands at the start of the line by itself.
    fn at_wrap(&self, atx: u32, nx: u32) -> bool;

    /// Clears `n` columns from terminal column `x` with background `bg`,
    /// with the attributes of `style` set. `wrapped` says the cursor may
    /// be left where it is when the clear starts at column 0.
    fn clear(&mut self, style: &GridCell, x: u32, n: u32, bg: Colour, wrapped: bool);

    /// Writes `text`, `width` columns wide, in the style of `style` at
    /// terminal column `x`. Without `cursor` the terminal's cursor is
    /// already there.
    fn text(&mut self, style: &GridCell, x: u32, cursor: bool, text: &[u8], width: u32);
}

/// Which part of a line to draw and where.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// First column of the screen's row to draw.
    pub px: u32,
    /// Row of the screen (a view row).
    pub py: u32,
    /// How many columns to draw. Not more than the terminal has from
    /// `atx` on.
    pub nx: u32,
    /// Terminal column the first one is drawn at.
    pub atx: u32,
    /// The default background of what is drawn (a pane's, or 8).
    pub default_bg: Colour,
    /// Whether the terminal shows UTF-8.
    pub utf8: bool,
}

/// The state of the loop over the cells (`enum tty_draw_line_state`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    /// Before the first cell.
    First,
    /// The buffer is full and has to be written.
    Flush,
    /// A cell that looks different from the one before.
    New1,
    /// The same, when the one before was new too.
    New2,
    /// Empty cells.
    Empty,
    /// A cell that looks like the one before.
    Same,
    /// Past the last cell.
    Done,
}

/// Whether two cells look the same on a terminal. A cleared cell looks
/// like one that was written with the same style
/// (`grid_cells_look_equal` of tmux 3.8).
fn look_equal(a: &GridCell, b: &GridCell) -> bool {
    a.fg == b.fg
        && a.bg == b.bg
        && a.attr == b.attr
        && (a.flags & !GridFlag::CLEARED) == (b.flags & !GridFlag::CLEARED)
        && a.link == b.link
}

/// How many columns from `gc` on are empty, so that a clear draws them:
/// 0 when the cell has to be written (`tty_draw_line_get_empty`). `nx`
/// columns are left to draw.
fn empty_columns(gc: &GridCell, last: &GridCell, nx: u32) -> u32 {
    if u32::from(gc.data.width) > nx {
        // A wide character that does not fit any more.
        nx
    } else if gc.flags.intersects(GridFlag::PADDING) || gc.data.width == 0 {
        1
    } else if gc.flags.intersects(GridFlag::SELECTED) {
        0
    } else if gc.bg == last.bg && gc.attr.is_empty() && gc.link == 0 {
        if gc.flags.intersects(GridFlag::CLEARED) {
            1
        } else if gc.flags.intersects(GridFlag::TAB) {
            // A tab is empty for as many columns as it is wide.
            u32::from(gc.data.width)
        } else {
            u32::from(gc.data.size == 1 && gc.data.data[0] == b' ')
        }
    } else {
        0
    }
}

/// Draws the part `span` of a row of `s` through `sink`.
#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
pub fn draw_line(s: &Screen, span: Span, sink: &mut impl LineSink) {
    let gd = &s.grid;
    let Span {
        mut px,
        py,
        mut nx,
        mut atx,
        default_bg,
        utf8,
    } = span;
    if nx == 0 {
        return;
    }

    // Clamp the width to the cells the line has. This is not the cells
    // used, because there may be empty background cells after them.
    let cellsize = gd.line(gd.hsize + py).celldata.len() as u32;
    let ex = s.grid.sx.min(cellsize);

    // Start with the default cell as the last cell.
    let mut last = GRID_DEFAULT_CELL;
    last.bg = default_bg;

    // If there is padding at the start, we must have truncated a wide
    // character. Clear it.
    let mut cx = 0;
    for i in px..px + nx {
        if !gd.view_get_cell(i, py).flags.intersects(GridFlag::PADDING) {
            break;
        }
        cx += 1;
    }
    if cx != 0 {
        // Find the previous cell for the background colour.
        let mut bg = default_bg;
        for i in (0..=px).rev() {
            let gc = gd.view_get_cell(i, py);
            if !gc.flags.intersects(GridFlag::PADDING) {
                bg = gc.bg;
                if gc.flags.intersects(GridFlag::SELECTED) {
                    let mut selected = gc;
                    screen_selected_cell(s, &mut selected, &gc);
                    bg = selected.bg;
                }
                break;
            }
        }
        sink.clear(&last, atx, cx, bg, false);
        if cx == ex {
            return;
        }
        atx += cx;
        px += cx;
        nx -= cx;
    }

    // Did the previous line wrap on to this one?
    let mut wrapped = py != 0
        && atx == 0
        && sink.at_wrap(atx, nx)
        && gd.line(gd.hsize + py - 1).flags.intersects(GridLineFlag::WRAPPED);

    // Loop over each character in the range.
    let mut buf = [0u8; BUFFER];
    let mut len = 0;
    let mut width = 0;
    let mut i = 0;
    let mut last_i = 0;
    let mut current = State::First;
    loop {
        // Work out the next state and the cell it is for.
        let mut empty = 0;
        let mut gc = GRID_DEFAULT_CELL;
        let next = if i == nx {
            // Past the last cell. Go through the loop once more to
            // write what is collected.
            State::Done
        } else {
            debug_assert!(i < nx, "position {i} past width {nx}");
            if px >= ex || i >= ex - px {
                // Outside the cells the line has.
                empty = nx - i;
            } else {
                gc = gd.view_get_cell(px + i, py);
                empty = empty_columns(&gc, &last, nx - i);
                if empty == 0 {
                    // Update for the codeset if needed, and for the
                    // selection.
                    if !utf8 && !(gc.data.size == 1 && gc.data.data[0] < 0x7f) {
                        gc = sink.map(&gc);
                    }
                    if gc.flags.intersects(GridFlag::SELECTED) {
                        let plain = gc;
                        screen_selected_cell(s, &mut gc, &plain);
                    }
                }
            }

            if empty != 0 {
                State::Empty
            } else if current == State::First {
                State::Same
            } else if look_equal(&gc, &last) {
                if usize::from(gc.data.size) > BUFFER - len {
                    State::Flush
                } else {
                    State::Same
                }
            } else if current == State::New1 {
                State::New2
            } else {
                State::New1
            }
        };

        // If the state has changed, write what is collected.
        if next != current {
            if current == State::Empty {
                sink.clear(&last, atx + last_i, i - last_i, last.bg, wrapped);
                wrapped = false;
            } else if next != State::Same && len != 0 {
                let x = atx + i - width;
                sink.text(&last, x, x != 0 || !wrapped, &buf[..len], width);
                len = 0;
                width = 0;
                wrapped = false;
            }
            last_i = i;
        }

        // Collect the cell if it is not empty.
        if next != State::Empty && next != State::Done {
            let size = usize::from(gc.data.size);
            buf[len..len + size].copy_from_slice(&gc.data.data[..size]);
            len += size;
            width += u32::from(gc.data.width);
        }

        if next == State::Done {
            break;
        }

        // Otherwise move to the next.
        current = next;
        last = gc;
        i += if empty != 0 {
            empty
        } else {
            u32::from(gc.data.width)
        };
    }
}

/// Whether text in the style of `style` is line drawing characters,
/// which a terminal gets one byte at a time.
pub fn is_charset(style: &GridCell) -> bool {
    style.attr.intersects(GridAttr::GRID_ATTR_CHARSET)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::writer::testing::{cell, screen};

    /// What a line was drawn as.
    #[derive(Debug, PartialEq, Eq)]
    enum Run {
        /// Columns cleared: column, count, background, whether wrapped.
        Clear(u32, u32, i32, bool),
        /// Text: column, whether the cursor was moved, the bytes, width.
        Text(u32, bool, Vec<u8>, u32),
    }

    #[derive(Default)]
    struct Recorder {
        runs: Vec<Run>,
        /// The styles the runs were drawn with.
        styles: Vec<GridCell>,
        /// What `at_wrap` says.
        wrap: bool,
        /// How often a cell was mapped.
        mapped: usize,
    }

    impl LineSink for Recorder {
        fn map(&mut self, gc: &GridCell) -> GridCell {
            self.mapped += 1;
            let mut new = *gc;
            new.data = cell(b"_", 1).data;
            new
        }

        fn at_wrap(&self, _atx: u32, _nx: u32) -> bool {
            self.wrap
        }

        fn clear(&mut self, style: &GridCell, x: u32, n: u32, bg: Colour, wrapped: bool) {
            self.runs.push(Run::Clear(x, n, bg.raw(), wrapped));
            self.styles.push(*style);
        }

        fn text(&mut self, style: &GridCell, x: u32, cursor: bool, text: &[u8], width: u32) {
            self.runs.push(Run::Text(x, cursor, text.to_vec(), width));
            self.styles.push(*style);
        }
    }

    fn span(px: u32, nx: u32, atx: u32) -> Span {
        Span {
            px,
            py: 0,
            nx,
            atx,
            default_bg: Colour::DEFAULT,
            utf8: true,
        }
    }

    /// Sets `text` on row `y` from column `x`, one cell per byte.
    fn put(s: &mut Screen, x: u32, y: u32, text: &[u8], style: &GridCell) {
        for (i, &b) in text.iter().enumerate() {
            let mut gc = *style;
            gc.data = cell(&[b], 1).data;
            s.grid.view_set_cell(x + i as u32, y, &gc);
        }
    }

    /// Sets a wide character at `x` with its padding cell.
    fn put_wide(s: &mut Screen, x: u32, y: u32, bg: Colour) {
        let mut gc = cell("\u{4e2d}".as_bytes(), 2);
        gc.bg = bg;
        s.grid.view_set_cell(x, y, &gc);
        s.grid.view_set_padding(x + 1, y, bg);
    }

    fn draw(s: &Screen, span: Span) -> Vec<Run> {
        let mut sink = Recorder::default();
        draw_line(s, span, &mut sink);
        sink.runs
    }

    #[test]
    fn text_is_one_run_and_the_rest_is_cleared() {
        let mut s = screen(20, 2);
        put(&mut s, 0, 0, b"abc", &GRID_DEFAULT_CELL);
        assert_eq!(
            draw(&s, span(0, 20, 0)),
            [Run::Text(0, true, b"abc".to_vec(), 3), Run::Clear(3, 17, 8, false)]
        );
        // A part of the line, drawn somewhere else on the terminal.
        assert_eq!(
            draw(&s, span(1, 4, 30)),
            [Run::Text(30, true, b"bc".to_vec(), 2), Run::Clear(32, 2, 8, false)]
        );
    }

    #[test]
    fn a_row_without_cells_is_cleared_whole() {
        let s = screen(20, 2);
        assert_eq!(draw(&s, span(0, 20, 5)), [Run::Clear(5, 20, 8, false)]);
        // More columns than the screen has are cleared too.
        assert_eq!(draw(&s, span(0, 30, 0)), [Run::Clear(0, 30, 8, false)]);
    }

    #[test]
    fn a_change_of_style_starts_a_new_run() {
        let mut s = screen(20, 2);
        let mut red = GRID_DEFAULT_CELL;
        red.fg = Colour::from_raw(1);
        put(&mut s, 0, 0, b"ab", &GRID_DEFAULT_CELL);
        put(&mut s, 2, 0, b"c", &red);
        put(&mut s, 3, 0, b"d", &GRID_DEFAULT_CELL);
        put(&mut s, 4, 0, b"e", &red);
        put(&mut s, 5, 0, b"fg", &red);
        let mut sink = Recorder::default();
        draw_line(&s, span(0, 7, 0), &mut sink);
        assert_eq!(
            sink.runs,
            [
                Run::Text(0, true, b"ab".to_vec(), 2),
                Run::Text(2, true, b"c".to_vec(), 1),
                Run::Text(3, true, b"d".to_vec(), 1),
                Run::Text(4, true, b"efg".to_vec(), 3),
            ]
        );
        assert_eq!(sink.styles[1].fg, Colour::from_raw(1));
        assert_eq!(sink.styles[2].fg, Colour::DEFAULT);
    }

    /// Sets a tab `width` columns wide at `x` with its padding.
    fn put_tab(s: &mut Screen, x: u32, width: u32, style: &GridCell) {
        let mut gc = *style;
        gc.set_tab(width);
        s.grid.view_set_cell(x, 0, &gc);
        for xx in x + 1..x + width {
            s.grid.view_set_padding(xx, 0, style.bg);
        }
    }

    #[test]
    fn a_tab_is_empty_for_its_width() {
        let mut s = screen(20, 2);
        put(&mut s, 0, 0, b"a", &GRID_DEFAULT_CELL);
        put_tab(&mut s, 1, 7, &GRID_DEFAULT_CELL);
        put(&mut s, 8, 0, b"b", &GRID_DEFAULT_CELL);
        assert_eq!(
            draw(&s, span(0, 9, 0)),
            [
                Run::Text(0, true, b"a".to_vec(), 1),
                Run::Clear(1, 7, 8, false),
                Run::Text(8, true, b"b".to_vec(), 1),
            ]
        );
        // From inside the tab its padding is cleared.
        assert_eq!(
            draw(&s, span(4, 5, 4)),
            [Run::Clear(4, 4, 8, false), Run::Text(8, true, b"b".to_vec(), 1)]
        );
        // A tab that does not fit what is drawn is cleared as far as
        // that goes.
        assert_eq!(
            draw(&s, span(0, 4, 0)),
            [Run::Text(0, true, b"a".to_vec(), 1), Run::Clear(1, 3, 8, false)]
        );
    }

    #[test]
    fn a_tab_with_a_style_is_written_as_spaces() {
        // On another background than the cell before, and underlined.
        let mut s = screen(20, 2);
        let mut blue = GRID_DEFAULT_CELL;
        blue.bg = Colour::from_raw(4);
        put(&mut s, 0, 0, b"a", &GRID_DEFAULT_CELL);
        put_tab(&mut s, 1, 3, &blue);
        put(&mut s, 4, 0, b"b", &GRID_DEFAULT_CELL);
        assert_eq!(
            draw(&s, span(0, 5, 0)),
            [
                Run::Text(0, true, b"a".to_vec(), 1),
                Run::Text(1, true, b"   ".to_vec(), 3),
                Run::Text(4, true, b"b".to_vec(), 1),
            ]
        );

        let mut s = screen(20, 2);
        let mut under = GRID_DEFAULT_CELL;
        under.attr = GridAttr::GRID_ATTR_UNDERSCORE;
        put_tab(&mut s, 0, 4, &under);
        assert_eq!(draw(&s, span(0, 4, 0)), [Run::Text(0, true, b"    ".to_vec(), 4)]);
    }

    #[test]
    fn spaces_and_cleared_cells_are_empty_only_on_the_same_background() {
        let mut s = screen(20, 2);
        let mut blue = GRID_DEFAULT_CELL;
        blue.bg = Colour::from_raw(4);
        put(&mut s, 0, 0, b"a  ", &GRID_DEFAULT_CELL);
        // Spaces on another background are text first, and empty once
        // the cell before has that background.
        put(&mut s, 3, 0, b"   ", &blue);
        put(&mut s, 6, 0, b"b", &GRID_DEFAULT_CELL);
        assert_eq!(
            draw(&s, span(0, 7, 0)),
            [
                Run::Text(0, true, b"a".to_vec(), 1),
                Run::Clear(1, 2, 8, false),
                Run::Text(3, true, b" ".to_vec(), 1),
                Run::Clear(4, 2, 4, false),
                Run::Text(6, true, b"b".to_vec(), 1),
            ]
        );

        // An attribute makes a space text.
        let mut s = screen(20, 2);
        let mut under = GRID_DEFAULT_CELL;
        under.attr = GridAttr::GRID_ATTR_UNDERSCORE;
        put(&mut s, 0, 0, b"  ", &under);
        assert_eq!(draw(&s, span(0, 2, 0)), [Run::Text(0, true, b"  ".to_vec(), 2)]);
    }

    #[test]
    fn padding_at_the_start_is_cleared_with_the_background_of_its_character() {
        // The span starts on the second half of a wide character.
        let mut s = screen(20, 2);
        put_wide(&mut s, 2, 0, Colour::from_raw(5));
        put(&mut s, 4, 0, b"x", &GRID_DEFAULT_CELL);
        assert_eq!(
            draw(&s, span(3, 2, 10)),
            [Run::Clear(10, 1, 5, false), Run::Text(11, true, b"x".to_vec(), 1)]
        );
    }

    #[test]
    fn padding_without_a_character_ends() {
        // A row of nothing but padding cells, which no wide character
        // owns. Upstream fixed an endless loop on these.
        let mut s = screen(8, 2);
        for x in 0..8 {
            s.grid.view_set_padding(x, 0, Colour::DEFAULT);
        }
        assert_eq!(draw(&s, span(0, 8, 0)), [Run::Clear(0, 8, 8, false)]);

        // Padding in the middle of text counts as one empty column.
        let mut s = screen(8, 2);
        put(&mut s, 0, 0, b"ab", &GRID_DEFAULT_CELL);
        s.grid.view_set_padding(2, 0, Colour::DEFAULT);
        put(&mut s, 3, 0, b"c", &GRID_DEFAULT_CELL);
        assert_eq!(
            draw(&s, span(0, 4, 0)),
            [
                Run::Text(0, true, b"ab".to_vec(), 2),
                Run::Clear(2, 1, 8, false),
                Run::Text(3, true, b"c".to_vec(), 1),
            ]
        );
    }

    #[test]
    fn a_cell_without_width_is_passed_over() {
        let mut s = screen(8, 2);
        put(&mut s, 0, 0, b"a", &GRID_DEFAULT_CELL);
        s.grid.view_set_cell(1, 0, &cell("\u{301}".as_bytes(), 0));
        put(&mut s, 2, 0, b"b", &GRID_DEFAULT_CELL);
        assert_eq!(
            draw(&s, span(0, 3, 0)),
            [
                Run::Text(0, true, b"a".to_vec(), 1),
                Run::Clear(1, 1, 8, false),
                Run::Text(2, true, b"b".to_vec(), 1),
            ]
        );
    }

    #[test]
    fn a_wide_character_that_does_not_fit_is_cleared() {
        let mut s = screen(20, 2);
        put(&mut s, 0, 0, b"ab", &GRID_DEFAULT_CELL);
        put_wide(&mut s, 2, 0, Colour::DEFAULT);
        // Three columns: the wide character has only one left.
        assert_eq!(
            draw(&s, span(0, 3, 0)),
            [Run::Text(0, true, b"ab".to_vec(), 2), Run::Clear(2, 1, 8, false)]
        );
        // Four columns: it fits.
        assert_eq!(
            draw(&s, span(0, 4, 0)),
            [Run::Text(0, true, "ab\u{4e2d}".as_bytes().to_vec(), 4)]
        );
    }

    #[test]
    fn a_long_run_is_written_when_the_buffer_is_full() {
        let mut s = screen(400, 2);
        let gc = cell("\u{20ac}".as_bytes(), 1);
        for x in 0..400 {
            s.grid.view_set_cell(x, 0, &gc);
        }
        let runs = draw(&s, span(0, 400, 0));
        // 333 characters of three bytes fit in 1000 bytes.
        assert_eq!(runs.len(), 2);
        assert!(matches!(&runs[0], Run::Text(0, true, t, 333) if t.len() == 999));
        assert!(matches!(&runs[1], Run::Text(333, true, t, 67) if t.len() == 201));
    }

    #[test]
    fn after_a_wrapped_line_the_cursor_stays() {
        let mut s = screen(10, 3);
        put(&mut s, 0, 0, b"0123456789", &GRID_DEFAULT_CELL);
        put(&mut s, 0, 1, b"ab", &GRID_DEFAULT_CELL);
        s.grid.get_line(0).flags |= GridLineFlag::WRAPPED;
        let row1 = Span { py: 1, ..span(0, 10, 0) };

        // The terminal's cursor waits at the end of the row above.
        let mut sink = Recorder {
            wrap: true,
            ..Recorder::default()
        };
        draw_line(&s, row1, &mut sink);
        assert_eq!(
            sink.runs,
            [Run::Text(0, false, b"ab".to_vec(), 2), Run::Clear(2, 8, 8, false)]
        );

        // It does not: the cursor is moved.
        let mut sink = Recorder::default();
        draw_line(&s, row1, &mut sink);
        assert_eq!(sink.runs[0], Run::Text(0, true, b"ab".to_vec(), 2));

        // The line above did not wrap.
        s.grid.get_line(0).flags.remove(GridLineFlag::WRAPPED);
        let mut sink = Recorder {
            wrap: true,
            ..Recorder::default()
        };
        draw_line(&s, row1, &mut sink);
        assert_eq!(sink.runs[0], Run::Text(0, true, b"ab".to_vec(), 2));

        // A wrapped line that starts empty: the clear is told.
        let mut s = screen(10, 3);
        s.grid.get_line(0).flags |= GridLineFlag::WRAPPED;
        put(&mut s, 3, 1, b"x", &GRID_DEFAULT_CELL);
        let mut sink = Recorder {
            wrap: true,
            ..Recorder::default()
        };
        draw_line(&s, Span { nx: 4, ..row1 }, &mut sink);
        assert_eq!(
            sink.runs,
            [Run::Clear(0, 3, 8, true), Run::Text(3, true, b"x".to_vec(), 1)]
        );
    }

    #[test]
    fn a_terminal_without_utf8_gets_mapped_cells() {
        let mut s = screen(10, 2);
        put(&mut s, 0, 0, b"a", &GRID_DEFAULT_CELL);
        s.grid.view_set_cell(1, 0, &cell("\u{e9}".as_bytes(), 1));
        put(&mut s, 2, 0, b"b", &GRID_DEFAULT_CELL);
        let mut sink = Recorder::default();
        draw_line(
            &s,
            Span {
                utf8: false,
                ..span(0, 3, 0)
            },
            &mut sink,
        );
        assert_eq!(sink.mapped, 1);
        assert_eq!(sink.runs, [Run::Text(0, true, b"a_b".to_vec(), 3)]);

        let mut sink = Recorder::default();
        draw_line(&s, span(0, 3, 0), &mut sink);
        assert_eq!(sink.mapped, 0);
    }
}
