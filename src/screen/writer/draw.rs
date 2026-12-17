//! Writer operations that draw text and shapes for tmux's own screens:
//! strings, wrapped text, lines, boxes, menus, an expanded format, and
//! copies and previews of another screen.

use tmux_format::draw::Drawn;
use tmux_grid::{GRID_DEFAULT_CELL, GridAttr, GridCell, GridFlag};
use tmux_utf8::{Utf8Data, Utf8State};

use super::{ScreenWriter, TtyCmd, TtyPos, WriterSink};
use crate::menu::Menu;
use crate::screen::write::BoxLines;
use crate::screen::{ModeFlag, Screen};
use crate::tty::acs::{tty_acs_double_borders, tty_acs_heavy_borders, tty_acs_rounded_borders};
use crate::utf8::utf8_decode;
use crate::window::border::{CELL_BORDERS, CellType, PADDED_BORDERS, SIMPLE_BORDERS};
use crate::window::visible::VisibleRanges;

/// A coordinate C passes as an int: -1, which an unsigned sum reaches
/// when it wraps, keeps the cursor's.
fn unless_wrapped(v: u32) -> Option<u32> {
    (v != u32::MAX).then_some(v)
}

/// The columns `text` takes when written with [`ScreenWriter::nputs`]:
/// printable ASCII, tabs (one column each) and complete UTF-8
/// characters (`screen_write_strlen`). The text ends at a NUL.
pub fn text_width(text: &[u8]) -> usize {
    let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
    let text = &text[..end];
    let mut size = 0;
    let mut i = 0;
    while i < text.len() {
        let mut ud = Utf8Data::single(0);
        if text[i] > 0x7f && ud.open(text[i]) == Utf8State::More {
            i += 1;
            if text.len() - i < ud.size as usize - 1 {
                break;
            }
            let mut more = Utf8State::More;
            while more == Utf8State::More {
                more = ud.append(text[i]);
                i += 1;
            }
            if more == Utf8State::Done {
                size += ud.width as usize;
            }
        } else {
            // A tab is one column: it is written as a cell that
            // holds a tab (see nputs).
            if text[i] == b'\t' || (text[i] > 0x1f && text[i] < 0x7f) {
                size += 1;
            }
            i += 1;
        }
    }
    size
}

/// Sets the character of `gc` to the border piece `cell_type` in the
/// style `lines` (`screen_write_box_border_set`).
pub fn box_border_set(lines: BoxLines, cell_type: CellType, gc: &mut GridCell) {
    match lines {
        BoxLines::None => (),
        BoxLines::Double => {
            gc.attr &= !GridAttr::GRID_ATTR_CHARSET;
            gc.data = *tty_acs_double_borders(cell_type);
        }
        BoxLines::Heavy => {
            gc.attr &= !GridAttr::GRID_ATTR_CHARSET;
            gc.data = *tty_acs_heavy_borders(cell_type);
        }
        BoxLines::Rounded => {
            gc.attr &= !GridAttr::GRID_ATTR_CHARSET;
            gc.data = *tty_acs_rounded_borders(cell_type);
        }
        BoxLines::Simple => {
            gc.attr &= !GridAttr::GRID_ATTR_CHARSET;
            gc.data = Utf8Data::single(SIMPLE_BORDERS[cell_type as usize]);
        }
        BoxLines::Padded => {
            gc.attr &= !GridAttr::GRID_ATTR_CHARSET;
            gc.data = Utf8Data::single(PADDED_BORDERS[cell_type as usize]);
        }
        BoxLines::Single | BoxLines::Default => {
            gc.attr |= GridAttr::GRID_ATTR_CHARSET;
            gc.data = Utf8Data::single(CELL_BORDERS[cell_type as usize]);
        }
    }
}

/// Lays out an expanded format for a base cell and a width, for the
/// titles of boxes and the items of menus. The adapter passes
/// `format_draw`'s layout, which parses styles.
pub type DrawFormat<'a> = &'a mut dyn FnMut(&GridCell, u32, &str) -> Drawn;

impl<S: WriterSink> ScreenWriter<'_, S> {
    /// Writes the ASCII character `ch` in `style`.
    pub fn putc(&mut self, style: &GridCell, ch: u8) {
        let mut gc = *style;
        gc.data = Utf8Data::single(ch);
        self.cell(&gc);
    }

    /// Writes `text` in `style`, at most `maxlen` columns when
    /// that is positive (`screen_write_vnputs`). A character that does
    /// not fit is replaced by spaces. Byte 1 switches the alternate
    /// character set, a newline starts a line. The text ends at a NUL.
    pub fn nputs(&mut self, maxlen: isize, style: &GridCell, text: &[u8]) {
        let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
        let text = &text[..end];
        let limit = (maxlen > 0).then_some(maxlen as usize);
        let mut gc = *style;
        let mut size: usize = 0;
        let mut i = 0;
        while i < text.len() {
            if text[i] > 0x7f && gc.data.open(text[i]) == Utf8State::More {
                i += 1;
                if text.len() - i < gc.data.size as usize - 1 {
                    break;
                }
                let mut more = Utf8State::More;
                while more == Utf8State::More {
                    more = gc.data.append(text[i]);
                    i += 1;
                }
                if more != Utf8State::Done {
                    continue;
                }
                if let Some(limit) = limit
                    && size + gc.data.width as usize > limit
                {
                    while size < limit {
                        self.putc(&gc, b' ');
                        size += 1;
                    }
                    break;
                }
                size += gc.data.width as usize;
                self.cell(&gc);
            } else {
                if limit.is_some_and(|limit| size + 1 > limit) {
                    break;
                }
                if text[i] == 0x01 {
                    gc.attr ^= GridAttr::GRID_ATTR_CHARSET;
                } else if text[i] == b'\n' {
                    self.linefeed(false, 8);
                    self.carriage_return();
                } else if text[i] == b'\t' || (text[i] > 0x1f && text[i] < 0x7f) {
                    // A tab becomes a cell that holds the tab byte.
                    // Copy mode's search text is written this way and
                    // compares that cell with a tab in the pane.
                    size += 1;
                    self.putc(&gc, text[i]);
                }
                i += 1;
            }
        }
    }

    /// Writes `text` wrapped at spaces into `width` columns from column
    /// `cx`, on at most `lines` lines from the cursor's
    /// (`screen_write_text`). With `more` the cursor stays after the
    /// text for more to follow. Returns false when the text did not fit
    /// or nothing can follow it.
    pub fn text(
        &mut self,
        cx: u32,
        width: u32,
        lines: u32,
        more: bool,
        style: &GridCell,
        text: &[u8],
    ) -> bool {
        let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
        let text = utf8_decode(&text[..end]);
        let is = |i: usize, b: u8| text.get(i).is_some_and(|u| u.size == 1 && u.data[0] == b);
        let cy = self.s.cy;
        let last = cy + lines - 1;
        let mut gc = *style;
        let mut idx = 0;

        let mut left = (cx + width) - self.s.cx;
        loop {
            // Find the end of what can fit on the line.
            let mut at = 0;
            let mut end = idx;
            while let Some(u) = text.get(end) {
                if is(end, b'\n') || at + u32::from(u.width) > left {
                    break;
                }
                at += u32::from(u.width);
                end += 1;
            }

            // If we're on a space, that's the end. If not, walk back to
            // try and find one.
            let next = if text.get(end).is_none() {
                end
            } else if is(end, b'\n') || is(end, b' ') {
                end + 1
            } else {
                let mut i = end;
                while i > idx && !is(i, b' ') {
                    i -= 1;
                }
                if i == idx {
                    end
                } else {
                    end = i;
                    i + 1
                }
            };

            // Print the line.
            for u in &text[idx..end] {
                gc.data = *u;
                self.cell(&gc);
            }

            // If at the bottom, stop.
            idx = next;
            if self.s.cy == last || text.get(idx).is_none() {
                break;
            }

            self.cursor_move(unless_wrapped(cx), Some(self.s.cy + 1), false);
            left = width;
        }

        // Fail if on the last line and there is more to come or at the
        // end, or if the text was not entirely consumed.
        if (self.s.cy == last && (!more || self.s.cx == cx + width)) || text.get(idx).is_some() {
            return false;
        }

        // If no more to come, move to the next line. Otherwise, leave on
        // the same line (except if at the end).
        if !more || self.s.cx == cx + width {
            self.cursor_move(unless_wrapped(cx), Some(self.s.cy + 1), false);
        }
        true
    }

    /// Copies `nx` by `ny` cells of `src` from `px`, `py` (an absolute
    /// line) to the cursor and draws each cell, as far as it can be
    /// seen (`screen_write_fast_copy`). Cells past the end of a source
    /// line are copied as long as the target line has cells there, so
    /// what was on the target is replaced. The cursor stays. The target
    /// must be large enough.
    pub fn fast_copy(&mut self, src: &Screen, px: u32, py: u32, nx: u32, ny: u32) {
        let gd = &src.grid;
        if nx == 0 || ny == 0 {
            return;
        }
        let (cx, cy) = (self.s.cx, self.s.cy);
        // A pane nothing covers, or a screen without one, shows every
        // cell.
        let covered = self.sink.has_pane() && self.obscured();
        let (xoff, yoff) = if covered { self.offset() } else { (0, 0) };
        let mut r = VisibleRanges::new();

        for yy in py..py + ny {
            if yy >= gd.hsize + gd.sy {
                break;
            }
            self.s.cx = cx;
            let pos = self.init_ctx(false);
            if covered {
                self.sink.visible_ranges(
                    xoff.wrapping_add(cx as i32),
                    yoff.wrapping_add(self.s.cy as i32),
                    nx,
                    &mut r,
                );
            }
            for (ocx, xx) in (pos.ocx..).zip(px..px + nx) {
                // C looks at the target's line by the cursor's row, also
                // when the target has history.
                let target = self.s.grid.line(self.s.cy).celldata.len();
                if xx as usize >= gd.line(yy).celldata.len() && self.s.cx as usize >= target {
                    break;
                }

                let gc = gd.get_cell(xx, yy);
                if xx + u32::from(gc.data.width) > px + nx {
                    break;
                }
                let (tx, ty) = (self.s.cx, self.s.cy);
                self.s.grid.view_set_cell(tx, ty, &gc);

                if covered && !r.contains(xoff.wrapping_add(tx as i32) as u32) {
                    break;
                }
                let at = TtyPos { ocx, ..pos };
                self.write(
                    &at,
                    TtyCmd::Cell {
                        cell: &gc,
                        invalidate: false,
                    },
                );

                self.s.cx += 1;
            }
            self.s.cy += 1;
        }

        self.s.cx = cx;
        self.s.cy = cy;
    }

    /// Writes a small view of `src` in `nx` by `ny` cells at the cursor:
    /// the area around its cursor, which is shown reversed, or its top
    /// left when its cursor is off (`screen_write_preview`). The target
    /// must be big enough and cleared.
    pub fn preview(&mut self, src: &Screen, nx: u32, ny: u32) {
        let (cx, cy) = (self.s.cx, self.s.cy);
        let (ssx, ssy) = (src.grid.sx, src.grid.sy);
        let cursor = src.mode.intersects(ModeFlag::MODE_CURSOR);

        // If the cursor is on, pick the area around the cursor, otherwise
        // use the top left.
        let around = |at: u32, n: u32, size: u32| {
            let mut p = at.saturating_sub(n / 3);
            if p + n > size {
                p = size.saturating_sub(n);
            }
            p
        };
        let (px, py) = if cursor {
            (around(src.cx, nx, ssx), around(src.cy, ny, ssy))
        } else {
            (0, 0)
        };

        self.fast_copy(src, px, src.grid.hsize + py, nx, ny);

        if cursor {
            let mut gc = src.grid.view_get_cell(src.cx, src.cy);
            gc.attr |= GridAttr::GRID_ATTR_REVERSE;
            self.set_cursor(
                unless_wrapped(cx.wrapping_add(src.cx.wrapping_sub(px))),
                unless_wrapped(cy.wrapping_add(src.cy.wrapping_sub(py))),
            );
            self.cell(&gc);
        }
    }

    /// Draws a horizontal line of `nx` cells from the cursor, joined to
    /// borders at its ends with `left` and `right`. The cursor stays.
    pub fn hline(
        &mut self,
        nx: u32,
        left: bool,
        right: bool,
        lines: BoxLines,
        border_gc: Option<&GridCell>,
    ) {
        let (cx, cy) = (self.s.cx, self.s.cy);
        let mut gc = border_gc.copied().unwrap_or(GRID_DEFAULT_CELL);
        gc.attr |= GridAttr::GRID_ATTR_CHARSET;

        let end = |join: bool, piece| {
            if join {
                piece
            } else {
                CellType::LeftRight
            }
        };
        box_border_set(lines, end(left, CellType::LeftJoin), &mut gc);
        self.cell(&gc);

        box_border_set(lines, CellType::LeftRight, &mut gc);
        for _ in 1..nx.saturating_sub(1) {
            self.cell(&gc);
        }

        box_border_set(lines, end(right, CellType::RightJoin), &mut gc);
        self.cell(&gc);

        self.set_cursor(unless_wrapped(cx), unless_wrapped(cy));
    }

    /// Draws a vertical line of `ny` cells from the cursor in
    /// `border_gc` (the default cell for None), joined to borders at its
    /// ends with `top` and `bottom`. The cursor stays.
    pub fn vline(&mut self, ny: u32, top: bool, bottom: bool, border_gc: Option<&GridCell>) {
        let (cx, cy) = (self.s.cx, self.s.cy);
        let mut gc = border_gc.copied().unwrap_or(GRID_DEFAULT_CELL);
        gc.attr |= GridAttr::GRID_ATTR_CHARSET;

        self.putc(&gc, if top { b'w' } else { b'x' });
        for i in 1..ny.saturating_sub(1) {
            self.set_cursor(unless_wrapped(cx), unless_wrapped(cy + i));
            self.putc(&gc, b'x');
        }
        self.set_cursor(unless_wrapped(cx), unless_wrapped((cy + ny).wrapping_sub(1)));
        self.putc(&gc, if bottom { b'v' } else { b'x' });

        self.set_cursor(unless_wrapped(cx), unless_wrapped(cy));
    }

    /// Draws a box of `nx` by `ny` cells from the cursor, with a title
    /// in its top border. The cursor stays.
    pub fn draw_box(
        &mut self,
        nx: u32,
        ny: u32,
        lines: BoxLines,
        gcp: Option<&GridCell>,
        title: Option<&str>,
        draw: DrawFormat<'_>,
    ) {
        let (cx, cy) = (self.s.cx, self.s.cy);
        let mut gc = gcp.copied().unwrap_or(GRID_DEFAULT_CELL);
        gc.attr |= GridAttr::GRID_ATTR_CHARSET;
        gc.flags |= GridFlag::NOPALETTE;

        // Draw top border.
        box_border_set(lines, CellType::TopLeft, &mut gc);
        self.cell(&gc);
        box_border_set(lines, CellType::LeftRight, &mut gc);
        for _ in 1..nx.saturating_sub(1) {
            self.cell(&gc);
        }
        box_border_set(lines, CellType::TopRight, &mut gc);
        self.cell(&gc);

        // Draw bottom border.
        self.set_cursor(unless_wrapped(cx), unless_wrapped((cy + ny).wrapping_sub(1)));
        box_border_set(lines, CellType::BottomLeft, &mut gc);
        self.cell(&gc);
        box_border_set(lines, CellType::LeftRight, &mut gc);
        for _ in 1..nx.saturating_sub(1) {
            self.cell(&gc);
        }
        box_border_set(lines, CellType::BottomRight, &mut gc);
        self.cell(&gc);

        // Draw sides.
        box_border_set(lines, CellType::TopBottom, &mut gc);
        for i in 1..ny.saturating_sub(1) {
            self.set_cursor(unless_wrapped(cx), unless_wrapped(cy + i));
            self.cell(&gc);
            self.set_cursor(unless_wrapped((cx + nx).wrapping_sub(1)), unless_wrapped(cy + i));
            self.cell(&gc);
        }

        if let Some(title) = title {
            gc.attr &= !GridAttr::GRID_ATTR_CHARSET;
            self.cursor_move(unless_wrapped(cx + 2), unless_wrapped(cy), false);
            let width = nx.wrapping_sub(4);
            let drawn = draw(&gc, width, title);
            self.drawn(&drawn, width);
        }

        self.set_cursor(unless_wrapped(cx), unless_wrapped(cy));
    }

    /// Draws `menu` in a box at the cursor, with item `choice` (if not
    /// negative) in `choice_gc`. Items starting with `-` are dimmed and
    /// an empty name is a separator line. The cursor stays.
    #[expect(clippy::too_many_arguments, reason = "as screen_write_menu")]
    pub fn menu(
        &mut self,
        menu: &Menu,
        choice: i32,
        lines: BoxLines,
        menu_gc: &GridCell,
        border_gc: Option<&GridCell>,
        choice_gc: &GridCell,
        draw: DrawFormat<'_>,
    ) {
        let (cx, cy) = (self.s.cx, self.s.cy);
        let width = menu.width;
        let mut default_gc = *menu_gc;
        let mut chosen = false;

        self.draw_box(
            width + 4,
            menu.items.len() as u32 + 2,
            lines,
            border_gc,
            Some(&menu.title),
            draw,
        );

        for (i, item) in (0u32..).zip(&menu.items) {
            let name: &str = &item.name;
            let y = cy + 1 + i;
            if name.is_empty() {
                self.cursor_move(unless_wrapped(cx), unless_wrapped(y), false);
                self.hline(width + 4, true, true, lines, border_gc);
                continue;
            }

            if choice >= 0 && i == choice as u32 && !name.starts_with('-') {
                chosen = true;
            }

            self.cursor_move(unless_wrapped(cx + 1), unless_wrapped(y), false);
            for _ in 0..width + 2 {
                self.putc(if chosen { choice_gc } else { &default_gc }, b' ');
            }

            self.cursor_move(unless_wrapped(cx + 2), unless_wrapped(y), false);
            if let Some(stripped) = name.strip_prefix('-') {
                default_gc.attr |= GridAttr::GRID_ATTR_DIM;
                let drawn = draw(if chosen { choice_gc } else { &default_gc }, width, stripped);
                self.drawn(&drawn, width);
                default_gc.attr &= !GridAttr::GRID_ATTR_DIM;
                continue;
            }

            let drawn = draw(if chosen { choice_gc } else { &default_gc }, width, name);
            self.drawn(&drawn, width);
            chosen = false;
        }

        self.set_cursor(unless_wrapped(cx), unless_wrapped(cy));
    }

    /// Sets `cells` from the cursor and draws each one, as far as the
    /// pane shows them, as `screen_write_fast_copy` does for one row of
    /// a source whose cells are all there. The cursor stays.
    fn copy_cells(&mut self, cells: &[GridCell]) {
        if cells.is_empty() {
            return;
        }
        let (cx, cy) = (self.s.cx, self.s.cy);
        let covered = self.sink.has_pane() && self.obscured();
        let mut r = VisibleRanges::new();
        let pos = self.init_ctx(false);
        let xoff = if covered {
            let (xoff, yoff) = self.offset();
            self.sink.visible_ranges(
                xoff.wrapping_add(cx as i32),
                yoff.wrapping_add(cy as i32),
                cells.len() as u32,
                &mut r,
            );
            xoff
        } else {
            0
        };
        for (ocx, gc) in (pos.ocx..).zip(cells) {
            let tx = self.s.cx;
            self.s.grid.view_set_cell(tx, cy, gc);
            if covered && !r.contains(xoff.wrapping_add(tx as i32) as u32) {
                break;
            }
            let at = TtyPos { ocx, ..pos };
            self.write(
                &at,
                TtyCmd::Cell {
                    cell: gc,
                    invalidate: false,
                },
            );
            self.s.cx += 1;
        }
        self.s.cx = cx;
        self.s.cy = cy;
    }

    /// Writes a laid out format (`format_draw`) at the cursor: the fill
    /// over `available` columns, then each run at its column, copied
    /// and drawn as `screen_write_fast_copy` does (a writer without a
    /// pane only sets the cells). The cursor stays.
    pub fn drawn(&mut self, drawn: &Drawn, available: u32) {
        let (ocx, ocy) = (self.s.cx, self.s.cy);

        // Clear the available area.
        if let Some(fill) = drawn.fill {
            let mut gc = GRID_DEFAULT_CELL;
            gc.bg = fill;
            for _ in 0..available {
                self.putc(&gc, b' ');
            }
        }

        // The column wraps as C's unsigned sum does and the move clamps
        // it.
        for put in &drawn.puts {
            self.cursor_move(unless_wrapped(ocx.wrapping_add(put.x)), unless_wrapped(ocy), false);
            self.copy_cells(&put.cells);
        }

        // Restore the original cursor position.
        self.cursor_move(unless_wrapped(ocx), unless_wrapped(ocy), false);
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use crate::screen::write::test_utf8_locale;
    use super::super::*;
    use super::*;

    fn row(s: &Screen, y: u32) -> String {
        (0..s.grid.sx)
            .map(|x| {
                let gc = s.grid.view_get_cell(x, y);
                if gc.flags.intersects(GridFlag::PADDING) {
                    String::new()
                } else {
                    String::from_utf8_lossy(&gc.data.data[..gc.data.size as usize]).into_owned()
                }
            })
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    fn rows(s: &Screen) -> Vec<String> {
        (0..s.grid.sy).map(|y| row(s, y)).collect()
    }

    /// A layout that puts the text as it is, one cell per byte.
    fn plain(base: &GridCell, _width: u32, text: &str) -> Drawn {
        let cells = text
            .bytes()
            .map(|b| {
                let mut gc = *base;
                gc.data = Utf8Data::single(b);
                gc
            })
            .collect();
        Drawn {
            fill: None,
            puts: vec![tmux_format::draw::Put { x: 0, cells }],
            ranges: Vec::new(),
        }
    }

    #[test]
    fn a_laid_out_format_is_drawn_cell_by_cell_from_its_column() {
        let mut s = screen(10, 2);
        let mut st = WriterState::new();
        let mut sink = Recorder {
            pane: true,
            ..Recorder::default()
        };
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);

        w.cursor_move(Some(3), Some(1), false);
        let mut drawn = plain(&GRID_DEFAULT_CELL, 10, "ab");
        drawn.puts[0].x = 2;
        w.drawn(&drawn, 10);
        // The cursor stays.
        assert_eq!((w.position().ocx, w.position().ocy), (3, 1));

        assert_eq!(rows(&s), ["", "     ab"]);
        let cells: Vec<_> = sink
            .recs
            .iter()
            .filter_map(|r| match r {
                Rec::Cell { at, text, .. } => Some((*at, text.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(cells, [((5, 1), b"a".to_vec()), ((6, 1), b"b".to_vec())]);
    }

    #[test]
    fn width_counts_printable_and_complete_characters() {
        test_utf8_locale();
        assert_eq!(text_width(b"abc"), 3);
        assert_eq!(text_width("a\u{4e2d}b".as_bytes()), 4);
        assert_eq!(text_width(b"a\x01\nb"), 2);
        // A character cut short ends the text, a NUL too.
        assert_eq!(text_width(b"ab\xe4\xb8"), 2);
        assert_eq!(text_width(b"ab\0cd"), 2);
        // A tab is a column, other control characters are none.
        assert_eq!(text_width(b"a\tb\x08"), 3);
    }

    #[test]
    fn nputs_limits_columns_and_pads_a_wide_character_that_does_not_fit() {
        test_utf8_locale();
        let mut s = screen(10, 2);
        let mut st = WriterState::new();
        let mut sink = Recorder::default();
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);

        w.nputs(4, &GRID_DEFAULT_CELL, "abc\u{4e2d}d".as_bytes());
        assert_eq!(w.position().ocx, 4);
        w.cursor_move(Some(0), Some(1), false);
        w.nputs(-1, &GRID_DEFAULT_CELL, b"x\x01q\x01y");
        let q = s.grid.view_get_cell(1, 1);

        assert_eq!(rows(&s), ["abc", "xqy"]);
        assert!(q.attr.intersects(GridAttr::GRID_ATTR_CHARSET));
    }

    #[test]
    fn nputs_writes_a_tab_as_a_cell_that_holds_it() {
        let mut s = screen(10, 1);
        let mut st = WriterState::new();
        let mut sink = Recorder::default();
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);

        w.nputs(-1, &GRID_DEFAULT_CELL, b"a\tb\x08c");
        assert_eq!(w.position().ocx, 4);
        let tab = s.grid.view_get_cell(1, 0);

        assert_eq!((tab.data.size, tab.data.data[0]), (1, b'\t'));
        assert_eq!(s.grid.view_get_cell(2, 0).data.data[0], b'b');
        assert_eq!(s.grid.view_get_cell(3, 0).data.data[0], b'c');
    }

    #[test]
    fn text_wraps_at_spaces_and_reports_what_did_not_fit() {
        let mut s = screen(12, 4);
        let mut st = WriterState::new();
        let mut sink = Recorder::default();
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);

        w.cursor_move(Some(2), Some(0), false);
        assert!(w.text(2, 8, 3, false, &GRID_DEFAULT_CELL, b"one two three"));
        assert_eq!((w.position().ocx, w.position().ocy), (2, 2));
        // Two lines are not enough for this.
        w.cursor_move(Some(0), Some(2), false);
        assert!(!w.text(0, 4, 2, false, &GRID_DEFAULT_CELL, b"aaaa bbbb cccc"));

        assert_eq!(rows(&s), ["  one two", "  three", "aaaa", "bbbb"]);
    }

    #[test]
    fn a_box_has_its_title_and_leaves_the_cursor() {
        let mut s = screen(10, 4);
        let mut st = WriterState::new();
        let mut sink = Recorder::default();
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);

        w.cursor_move(Some(1), Some(0), false);
        w.draw_box(
            8,
            3,
            BoxLines::Simple,
            None,
            Some("hi"),
            &mut plain,
        );
        assert_eq!((w.position().ocx, w.position().ocy), (1, 0));
        w.cursor_move(Some(1), Some(3), false);
        w.hline(8, true, false, BoxLines::Simple, None);

        assert_eq!(rows(&s), [" +-hi---+", " |      |", " +------+", " +-------"]);
    }

    #[test]
    fn a_menu_draws_items_separators_and_the_choice() {
        let mut s = screen(12, 5);
        let mut st = WriterState::new();
        let mut sink = Recorder::default();
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        let item = |name: &str| crate::menu::MenuItem {
            name: name.into(),
            ..Default::default()
        };
        let m = Menu {
            title: "t".to_string(),
            items: vec![item("one"), item(""), item("-off")],
            width: 4,
        };
        let mut chosen = GRID_DEFAULT_CELL;
        chosen.attr |= GridAttr::GRID_ATTR_REVERSE;

        w.menu(
            &m,
            0,
            BoxLines::Simple,
            &GRID_DEFAULT_CELL,
            None,
            &chosen,
            &mut plain,
        );

        assert_eq!(rows(&s), ["+-t----+", "| one  |", "+------+", "| off  |", "+------+"]);
        let attr = |x, y| s.grid.view_get_cell(x, y).attr;
        assert!(attr(2, 1).intersects(GridAttr::GRID_ATTR_REVERSE));
        assert!(attr(2, 3).intersects(GridAttr::GRID_ATTR_DIM));
        assert!(!attr(1, 3).intersects(GridAttr::GRID_ATTR_DIM));
    }

    #[test]
    fn a_preview_shows_the_area_around_the_cursor() {
        let mut src = screen(20, 10);
        for y in 0..10u32 {
            for x in 0..20u32 {
                let b = b'a' + ((x + y) % 26) as u8;
                src.grid.view_set_cell(x, y, &cell(&[b], 1));
            }
        }
        src.cx = 15;
        src.cy = 8;
        let mut s = screen(6, 3);
        let mut st = WriterState::new();
        let mut sink = Recorder::default();
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);

        w.preview(&src, 6, 3);

        // Columns 13 to 18 of rows 7 to 9, the cursor's cell reversed.
        assert_eq!(rows(&s), ["uvwxyz", "vwxyza", "wxyzab"]);
        let gc = s.grid.view_get_cell(2, 1);
        assert!(gc.attr.intersects(GridAttr::GRID_ATTR_REVERSE));
    }
}
