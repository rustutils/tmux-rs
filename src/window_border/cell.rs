//! Which cell draws a border or fills the space around a window (the
//! parts of tmux 3.8's window-border.c that need no server).
#![forbid(unsafe_code)]

use crate::Colour;
use crate::tty_acs::{tty_acs_double_borders, tty_acs_heavy_borders};
use crate::{CELL_BORDERS, GRID_DEFAULT_CELL, GridAttr, GridCell, SIMPLE_BORDERS, Utf8Data, cell_type, pane_lines};

/// Sets in `gc` the character for a border cell of type `cell_type`
/// drawn with `lines`, keeping the style `gc` has
/// (`window_get_border_cell`). `index` is the index of the pane the
/// border belongs to, for the number style, when there is one.
pub fn border_cell(lines: pane_lines, cell_type: cell_type, index: Option<u32>, gc: &mut GridCell) {
    match lines {
        pane_lines::PANE_LINES_NUMBER => {
            if cell_type == cell_type::CELL_OUTSIDE {
                gc.attr |= GridAttr::GRID_ATTR_CHARSET;
                gc.data = Utf8Data::single(CELL_BORDERS[cell_type::CELL_OUTSIDE as usize]);
                return;
            }
            gc.attr &= !GridAttr::GRID_ATTR_CHARSET;
            gc.data = match index {
                Some(idx) => Utf8Data::single(b'0' + (idx % 10) as u8),
                None => Utf8Data::single(b'*'),
            };
        }
        pane_lines::PANE_LINES_DOUBLE => {
            gc.attr &= !GridAttr::GRID_ATTR_CHARSET;
            gc.data = *tty_acs_double_borders(cell_type);
        }
        pane_lines::PANE_LINES_HEAVY => {
            gc.attr &= !GridAttr::GRID_ATTR_CHARSET;
            gc.data = *tty_acs_heavy_borders(cell_type);
        }
        pane_lines::PANE_LINES_SIMPLE => {
            gc.attr &= !GridAttr::GRID_ATTR_CHARSET;
            gc.data = Utf8Data::single(SIMPLE_BORDERS[cell_type as usize]);
        }
        pane_lines::PANE_LINES_NONE | pane_lines::PANE_LINES_SPACES => {
            gc.attr &= !GridAttr::GRID_ATTR_CHARSET;
            gc.data = Utf8Data::single(b' ');
        }
        pane_lines::PANE_LINES_SINGLE => {
            gc.attr |= GridAttr::GRID_ATTR_CHARSET;
            gc.data = Utf8Data::single(CELL_BORDERS[cell_type as usize]);
        }
    }
}

/// The fill cell a window has when its fill-character gives no cell of
/// one column: the line drawing character for "no border".
pub fn default_fill() -> GridCell {
    let mut gc = GRID_DEFAULT_CELL;
    gc.attr |= GridAttr::GRID_ATTR_CHARSET;
    gc.data = Utf8Data::single(CELL_BORDERS[cell_type::CELL_OUTSIDE as usize]);
    gc
}

/// Puts the fill cell `fill` over the style in `gc`: its character,
/// its attributes and flags added, and its colours where it has any
/// (`window_copy_fill_cell`).
pub fn merge_fill(gc: &mut GridCell, fill: &GridCell) {
    gc.data = fill.data;
    gc.attr |= fill.attr;
    gc.flags |= fill.flags;
    if fill.fg != Colour::DEFAULT {
        gc.fg = fill.fg;
    }
    if fill.bg != Colour::DEFAULT {
        gc.bg = fill.bg;
    }
    if fill.us != Colour::DEFAULT {
        gc.us = fill.us;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(gc: &GridCell) -> &[u8] {
        &gc.data.data[..usize::from(gc.data.size)]
    }

    #[test]
    fn each_style_of_lines_has_its_characters() {
        let cell = |lines, cell_type, index| {
            let mut gc = GRID_DEFAULT_CELL;
            border_cell(lines, cell_type, index, &mut gc);
            gc
        };
        let charset = |gc: &GridCell| gc.attr.intersects(GridAttr::GRID_ATTR_CHARSET);

        let gc = cell(pane_lines::PANE_LINES_SINGLE, cell_type::CELL_LEFTRIGHT, None);
        assert!(charset(&gc) && text(&gc) == b"q");
        let gc = cell(pane_lines::PANE_LINES_DOUBLE, cell_type::CELL_LEFTRIGHT, None);
        assert!(!charset(&gc) && text(&gc) == "\u{2550}".as_bytes());
        let gc = cell(pane_lines::PANE_LINES_HEAVY, cell_type::CELL_LEFTRIGHT, None);
        assert!(!charset(&gc) && text(&gc) == "\u{2501}".as_bytes());
        let gc = cell(pane_lines::PANE_LINES_SIMPLE, cell_type::CELL_TOPBOTTOM, None);
        assert!(!charset(&gc) && text(&gc) == b"|");
        let gc = cell(pane_lines::PANE_LINES_SPACES, cell_type::CELL_JOIN, None);
        assert!(!charset(&gc) && text(&gc) == b" ");
    }

    #[test]
    fn numbered_lines_show_the_index_of_the_pane() {
        let mut gc = GRID_DEFAULT_CELL;
        gc.attr |= GridAttr::GRID_ATTR_CHARSET;
        border_cell(pane_lines::PANE_LINES_NUMBER, cell_type::CELL_LEFTRIGHT, Some(13), &mut gc);
        assert_eq!(text(&gc), b"3");
        assert!(!gc.attr.intersects(GridAttr::GRID_ATTR_CHARSET));
        border_cell(pane_lines::PANE_LINES_NUMBER, cell_type::CELL_LEFTRIGHT, None, &mut gc);
        assert_eq!(text(&gc), b"*");
        // Where no border is, the cell is the same as with single lines.
        border_cell(pane_lines::PANE_LINES_NUMBER, cell_type::CELL_OUTSIDE, Some(1), &mut gc);
        assert_eq!(text(&gc), b"~");
        assert!(gc.attr.intersects(GridAttr::GRID_ATTR_CHARSET));
    }

    #[test]
    fn the_style_of_the_border_is_kept() {
        let mut gc = GRID_DEFAULT_CELL;
        gc.fg = Colour::from_raw(2);
        gc.attr = GridAttr::GRID_ATTR_BRIGHT;
        border_cell(pane_lines::PANE_LINES_SINGLE, cell_type::CELL_JOIN, None, &mut gc);
        assert_eq!(gc.fg, Colour::from_raw(2));
        assert_eq!(gc.attr, GridAttr::GRID_ATTR_BRIGHT | GridAttr::GRID_ATTR_CHARSET);
    }

    #[test]
    fn a_fill_cell_goes_over_a_style() {
        let mut style = GRID_DEFAULT_CELL;
        style.fg = Colour::from_raw(2);
        style.bg = Colour::from_raw(3);
        style.attr = GridAttr::GRID_ATTR_BRIGHT;

        // The default fill has no colours: the style keeps its own.
        let mut gc = style;
        merge_fill(&mut gc, &default_fill());
        assert_eq!(text(&gc), b"~");
        assert_eq!((gc.fg.raw(), gc.bg.raw()), (2, 3));
        assert_eq!(gc.attr, GridAttr::GRID_ATTR_BRIGHT | GridAttr::GRID_ATTR_CHARSET);

        // A fill with colours brings them.
        let mut fill = GRID_DEFAULT_CELL;
        fill.data = Utf8Data::single(b'x');
        fill.fg = Colour::from_raw(1);
        fill.us = Colour::from_raw(5);
        let mut gc = style;
        merge_fill(&mut gc, &fill);
        assert_eq!(text(&gc), b"x");
        assert_eq!((gc.fg.raw(), gc.bg.raw(), gc.us.raw()), (1, 3, 5));
    }
}
