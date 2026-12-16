//! Border and fill cells of a window (tmux 3.8's window-border.c).
//!
//! `cell.rs` picks the characters. This file reads a window's options,
//! expands fill-character and keeps the result in the window.

pub mod cell;

use std::ptr::{NonNull, null_mut};

use tmux_grid::{GRID_DEFAULT_CELL, Grid, GridAttr, GridCell};

use crate::format::{
    FORMAT_PANE, FORMAT_WINDOW, FormatFlags, format_add, format_create, format_create_defaults,
    format_defaults, format_expand, format_expand_time, format_free,
};
use crate::format_draw::format_draw;
use crate::options::options_get_string_;
use crate::screen_write::{
    screen_write_cell, screen_write_cursormove, screen_write_start, screen_write_stop,
};
use crate::server_client::client_get_session;
use crate::style::style_apply;
use crate::window::{
    window_active_pane, window_pane_get_pane_lines, window_pane_index, window_pane_window,
    winlink_window,
};
use crate::{CellType, Client, ModeFlag, PaneLines, Screen, ScreenWriteCtx, Window, WindowPane};

/// Works out one of a window's fill cells from its fill-character
/// option, which is a format that sees `is_inside` and `is_outside`. The
/// first cell it draws is the fill cell when it is one column wide,
/// otherwise the fill is the line drawing character for "no border".
///
/// # Safety
/// `w` must be a valid window.
unsafe fn window_set_fill_cell(w: *mut Window, inside: bool) -> GridCell {
    unsafe {
        let mut gc = cell::default_fill();

        let ft = format_create(
            null_mut(),
            null_mut(),
            (FORMAT_WINDOW | (*w).id) as i32,
            FormatFlags::FORMAT_NOJOBS,
        );
        format_defaults(ft, null_mut(), None, None, NonNull::new(window_active_pane(w)));
        format_add!(ft, "is_inside", "{}", i32::from(inside));
        format_add!(ft, "is_outside", "{}", i32::from(!inside));

        let value = options_get_string_((*w).options, "fill-character");
        let expanded = format_expand(ft, value);
        format_free(ft);

        let mut s = Screen::new(1, 1, 0);
        let mut ctx = ScreenWriteCtx::new();
        screen_write_start(&raw mut ctx, &raw mut s);
        format_draw(
            &raw mut ctx,
            &raw const GRID_DEFAULT_CELL,
            1,
            // The option may hold bytes that are not UTF-8.
            expanded.to_string_lossy().as_bytes(),
            null_mut(),
            0,
        );
        screen_write_stop(&raw mut ctx);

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
/// `w` must be a valid window.
pub unsafe fn window_set_fill_cells(w: *mut Window) {
    unsafe {
        (*w).inside_cell = window_set_fill_cell(w, true);
        (*w).outside_cell = window_set_fill_cell(w, false);
    }
}

/// Puts a window's fill cell over the style in `gc`: the inside one or
/// the outside one.
pub fn window_get_fill_cell(w: &Window, inside: bool, gc: &mut GridCell) {
    let fill = if inside { &w.inside_cell } else { &w.outside_cell };
    cell::merge_fill(gc, fill);
}

/// Sets in `gc` the character of a border cell of type `cell_type`
/// drawn with `lines`. `wp` is the pane the border belongs to, or null.
///
/// # Safety
/// `wp` must be null or a valid pane.
pub unsafe fn window_get_border_cell(
    wp: *mut WindowPane,
    lines: PaneLines,
    cell_type: CellType,
    gc: &mut GridCell,
) {
    let mut idx: u32 = 0;
    // SAFETY: the pane is valid when it is not null.
    let index = (!wp.is_null() && unsafe { window_pane_index(wp, &raw mut idx) } == 0).then_some(idx);
    cell::border_cell(lines, cell_type, index, gc);
}

/// Sets in `gc` the character of a border cell of pane `wp`, drawn with
/// the pane's line style (`window_pane_get_border_cell`): a floating
/// pane's own, a tiled pane's window's.
///
/// # Safety
/// `wp` must be a valid pane.
pub unsafe fn window_pane_get_border_cell(wp: *mut WindowPane, cell_type: CellType, gc: &mut GridCell) {
    unsafe {
        let lines = window_pane_get_pane_lines(&*window_pane_window(wp), &*wp);
        window_get_border_cell(wp, lines, cell_type, gc);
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
pub unsafe fn window_pane_get_border_style(wp: *mut WindowPane, c: *mut Client) -> GridCell {
    unsafe {
        let s = client_get_session(c);
        let active = window_active_pane(winlink_window((*s).curw_id()));
        let (flag, saved, option) = if wp == active {
            (
                &raw mut (*wp).active_border_gc_set,
                &raw mut (*wp).active_border_gc,
                "pane-active-border-style",
            )
        } else {
            (&raw mut (*wp).border_gc_set, &raw mut (*wp).border_gc, "pane-border-style")
        };
        if *flag == 0 {
            let ft = format_create_defaults(null_mut(), c, s, (*s).curw_id(), wp);
            style_apply(&mut *saved, (*wp).options, option, ft);
            format_free(ft);
            *flag = 1;
        }
        *saved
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
    wp: *mut WindowPane,
    c: *mut Client,
    width: u32,
    cell_type_at: impl Fn(u32) -> CellType,
) -> bool {
    unsafe {
        if width == 0 {
            return false;
        }
        let s = client_get_session(c);
        let ft = format_create(
            c,
            null_mut(),
            (FORMAT_PANE | (*wp).id) as i32,
            FormatFlags::FORMAT_STATUS,
        );
        format_defaults(ft, c, NonNull::new(s), (*s).curw_id(), NonNull::new(wp));

        let fmt = options_get_string_((*wp).options, "pane-border-format");
        let expanded = format_expand_time(ft, fmt);

        (*wp).status_size = width as usize;
        let old_grid: Box<Grid> = std::mem::replace(&mut (*wp).status_screen.grid, Box::new(Grid::new(0, 0, 0)));
        // The assignment drops the screen that was there.
        (*wp).status_screen = Screen::new(width, 1, 0);
        (*wp).status_screen.mode = ModeFlag::empty();

        let mut ctx = ScreenWriteCtx::new();
        screen_write_start(&raw mut ctx, &raw mut (*wp).status_screen);

        let mut gc = window_pane_get_border_style(wp, c);
        for i in 0..width {
            window_pane_get_border_cell(wp, cell_type_at(i), &mut gc);
            screen_write_cell(&raw mut ctx, &raw const gc);
        }
        gc.attr &= !GridAttr::GRID_ATTR_CHARSET;

        screen_write_cursormove(&raw mut ctx, 0, 0, 0);
        (*wp).status_ranges.clear();
        format_draw(
            &raw mut ctx,
            &raw const gc,
            width,
            // The format may hold bytes that are not UTF-8.
            expanded.to_string_lossy().as_bytes(),
            &raw mut (*wp).status_ranges,
            0,
        );
        screen_write_stop(&raw mut ctx);

        format_free(ft);

        !(*wp).status_screen.grid.visible_eq(&old_grid)
    }
}
