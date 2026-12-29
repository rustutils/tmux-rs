//! Border and fill cells of a window (tmux 3.8's window-border.c).
//!
//! `cell.rs` picks the characters. This file reads a window's options,
//! expands fill-character and keeps the result in the window.

pub mod cell;

use std::ptr::{null_mut};

use tmux_grid::{GRID_DEFAULT_CELL, GridAttr, GridCell};

use crate::format::draw::format_draw;
use crate::format::{
    FORMAT_PANE, FORMAT_WINDOW, FormatFlags, format_add, format_create, format_create_defaults,
    format_defaults, format_expand, format_expand_time,
};
use crate::options::options_get_string;
use crate::screen::write::{ScreenPen, WriteTarget};
use crate::screen::{ModeFlag, Screen};
use crate::server::client::{Client, client_session};
use crate::style::style_apply;
use crate::window::{PaneId, Window, WindowId, pane_options, pane_window_id, window_active, window_options, window_pane_get_pane_lines, window_pane_index, winlink_window_id};
use crate::session::session_curw_id;
use crate::server::state::{with_pane, with_pane_mut, with_window, with_window_mut};

/// Cell positions.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CellType {
    /// Inside a pane. Nothing asks for this one since the redraw scene
    /// knows what is a pane, it keeps the numbers of the others.
    #[cfg_attr(not(fuzzing), expect(dead_code, reason = "keeps the numbers of the other variants"))]
    Inside = 0,
    TopBottom = 1,
    LeftRight = 2,
    TopLeft = 3,
    TopRight = 4,
    BottomLeft = 5,
    BottomRight = 6,
    TopJoin = 7,
    BottomJoin = 8,
    LeftJoin = 9,
    RightJoin = 10,
    Join = 11,
    Outside = 12,
}

/// Cell borders.
pub const CELL_BORDERS: [u8; 13] = *b" xqlkmjwvtun~";
pub const SIMPLE_BORDERS: [u8; 13] = *b" |-+++++++++.";
pub const PADDED_BORDERS: [u8; 13] = [b' '; 13];

/// Pane border lines option.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, num_enum::TryFromPrimitive)]
pub enum PaneLines {
    #[default]
    Single,
    Double,
    Heavy,
    Simple,
    Number,
    Spaces,
    /// Spaces for a tiled pane, no border for a floating one.
    None,
}

#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, num_enum::TryFromPrimitive)]
pub enum PaneBorderIndicator {
    Off,
    Colour,
    Arrows,
    Both,
}

/// Pane border status option.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, num_enum::TryFromPrimitive)]
pub enum PaneStatus {
    Off,
    Top,
    Bottom,
}

/// pane-border-status values past [`PaneStatus`]: a status line at the
/// top or bottom of floating panes only, off for tiled ones (3.8 has
/// them as plain numbers too).
pub const PANE_STATUS_TOP_FLOATING: i64 = 3;
pub const PANE_STATUS_BOTTOM_FLOATING: i64 = 4;

/// Works out one of a window's fill cells from its fill-character
/// option, which is a format that sees `is_inside` and `is_outside`. The
/// first cell it draws is the fill cell when it is one column wide,
/// otherwise the fill is the line drawing character for "no border".
///
/// # Safety
/// The panes of window `w` must be valid.
unsafe fn window_set_fill_cell(w: WindowId, inside: bool) -> GridCell {
    unsafe {
        let mut gc = cell::default_fill();

        let mut ft = format_create(
            None,
            null_mut(),
            (FORMAT_WINDOW | w.0) as i32,
            FormatFlags::FORMAT_NOJOBS,
        );
        format_defaults(&mut ft, None, None, None, window_active(w));
        format_add!(&mut ft, "is_inside", "{}", i32::from(inside));
        format_add!(&mut ft, "is_outside", "{}", i32::from(!inside));

        let value = options_get_string(window_options(w), "fill-character");
        let expanded = format_expand(&ft, value.to_bytes());

        let mut s = Screen::new(1, 1, 0);
        let mut pen = ScreenPen::new(WriteTarget::None);
        let mut w = pen.writer(&mut s);
        format_draw(
            &mut w,
            &GRID_DEFAULT_CELL,
            1,
            // The option may hold bytes that are not UTF-8.
            String::from_utf8_lossy(&expanded).as_bytes(),
            None,
            false,
        );
        w.finish();

        let new_gc = s.grid.view_get_cell(0, 0);
        if new_gc.data.width == 1 {
            gc = new_gc;
        }
        gc
    }
}

/// Works out a window's fill cells again: the cell for unused space
/// inside the window and the one for space outside it. Called when the
/// window is made and when fill-character changes.
///
/// # Safety
/// The panes of window `w` must be valid.
pub unsafe fn window_set_fill_cells(w: WindowId) {
    unsafe {
        let inside = window_set_fill_cell(w, true);
        let outside = window_set_fill_cell(w, false);
        with_window_mut(w, |w| {
            w.inside_cell = inside;
            w.outside_cell = outside;
        });
    }
}

/// Puts a window's fill cell over the style in `gc`: the inside one or
/// the outside one.
pub fn window_get_fill_cell(w: &Window, inside: bool, gc: &mut GridCell) {
    let fill = if inside { &w.inside_cell } else { &w.outside_cell };
    cell::merge_fill(gc, fill);
}

/// Sets in `gc` the character of a border cell of type `cell_type`
/// drawn with `lines`. `wp` is the pane the border belongs to, if any.
///
/// # Safety
/// The window of `wp` must have valid options.
pub unsafe fn window_get_border_cell(
    wp: Option<PaneId>,
    lines: PaneLines,
    cell_type: CellType,
    gc: &mut GridCell,
) {
    // SAFETY: as the caller promises.
    let index = wp.and_then(|wp| unsafe { window_pane_index(wp) });
    cell::border_cell(lines, cell_type, index, gc);
}

/// Sets in `gc` the character of a border cell of pane `wp`, drawn with
/// the pane's line style (`window_pane_get_border_cell`): a floating
/// pane's own, a tiled pane's window's.
///
/// # Safety
/// `wp` must be a valid pane.
pub unsafe fn window_pane_get_border_cell(wp: PaneId, cell_type: CellType, gc: &mut GridCell) {
    unsafe {
        let lines = with_window(pane_window_id(wp), |w| with_pane(wp, |wp| window_pane_get_pane_lines(w, wp)))
            .flatten()
            .unwrap_or_default();
        window_get_border_cell(Some(wp), lines, cell_type, gc);
    }
}

/// The border style of pane `wp` for client `c`: pane-active-border-style
/// when it is the active pane of the client's window, otherwise
/// pane-border-style. The style is worked out once and kept in the pane
/// until a redraw of the borders clears it
/// (`window_pane_get_border_style`).
///
/// # Safety
/// `wp` must be a valid pane and `c` a valid client with a session.
pub unsafe fn window_pane_get_border_style(wp: PaneId, c: &Client) -> GridCell {
    unsafe {
        let s = client_session(c);
        let active = window_active(winlink_window_id(session_curw_id(s))) == Some(wp);
        let option = if active { "pane-active-border-style" } else { "pane-border-style" };
        let saved = with_pane(wp, |wp| {
            if active { (wp.active_border_gc_set != 0, wp.active_border_gc) } else { (wp.border_gc_set != 0, wp.border_gc) }
        });
        let Some((set, mut gc)) = saved else {
            return GridCell::ZERO;
        };
        if !set {
            let ft = format_create_defaults(null_mut(), Some(c), s, session_curw_id(s), Some(wp));
            style_apply(&mut gc, pane_options(wp), option, Some(&ft));
            with_pane_mut(wp, |wp| {
                if active {
                    (wp.active_border_gc_set, wp.active_border_gc) = (1, gc);
                } else {
                    (wp.border_gc_set, wp.border_gc) = (1, gc);
                }
            });
        }
        gc
    }
}

/// Builds the status line of pane `wp` for client `c`, `width` columns
/// wide, in the pane's status screen: border characters in the pane's
/// border style, with pane-border-format drawn over them. `cell_type_at`
/// gives the border character under a column of the line. Returns
/// whether the line changed (`window_make_pane_status`).
///
/// # Safety
/// `wp` must be a valid pane and `c` a valid client with a session.
pub unsafe fn window_make_pane_status(
    wp: PaneId,
    c: &Client,
    width: u32,
    cell_type_at: impl Fn(u32) -> CellType,
) -> bool {
    unsafe {
        if width == 0 {
            return false;
        }
        let s = client_session(c);
        let mut ft = format_create(
            Some(c),
            null_mut(),
            (FORMAT_PANE | wp.0) as i32,
            FormatFlags::FORMAT_STATUS,
        );
        format_defaults(&mut ft, Some(c), s, session_curw_id(s), Some(wp));

        let fmt = options_get_string(pane_options(wp), "pane-border-format");
        let expanded = format_expand_time(&ft, fmt.to_bytes());

        // The line is drawn on a new screen, which the pane takes when
        // it is done: working out the cells reads the pane.
        let mut screen = Screen::new(width, 1, 0);
        screen.mode = ModeFlag::empty();
        let mut ranges = Vec::new();

        let mut gc = window_pane_get_border_style(wp, c);
        let cells: Vec<GridCell> = (0..width)
            .map(|i| {
                window_pane_get_border_cell(wp, cell_type_at(i), &mut gc);
                gc
            })
            .collect();
        gc.attr &= !GridAttr::GRID_ATTR_CHARSET;

        let mut pen = ScreenPen::new(WriteTarget::None);
        let mut w = pen.writer(&mut screen);
        for cell in &cells {
            w.cell(cell);
        }

        w.cursor_to(0, 0);
        format_draw(
            &mut w,
            &gc,
            width,
            // The format may hold bytes that are not UTF-8.
            String::from_utf8_lossy(&expanded).as_bytes(),
            Some(&mut ranges),
            false,
        );
        w.finish();

        with_pane_mut(wp, |wp| {
            let changed = !screen.grid.visible_eq(&wp.status_screen.grid);
            wp.status_size = width as usize;
            wp.status_screen = screen;
            wp.status_ranges = ranges;
            changed
        })
        .unwrap_or(false)
    }
}
