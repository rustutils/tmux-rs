//! Border and fill cells of a window (tmux 3.8's window-border.c).
//!
//! `cell.rs` picks the characters. This file reads a window's options,
//! expands fill-character and keeps the result in the window.

pub mod cell;

use crate::options_::options_get_string_;
use crate::*;

/// Works out one of a window's fill cells from its fill-character
/// option, which is a format that sees `is_inside` and `is_outside`. The
/// first cell it draws is the fill cell when it is one column wide,
/// otherwise the fill is the line drawing character for "no border".
///
/// # Safety
/// `w` must be a valid window.
unsafe fn window_set_fill_cell(w: *mut window, inside: bool) -> GridCell {
    unsafe {
        let mut gc = cell::default_fill();

        let ft = format_create(
            null_mut(),
            null_mut(),
            (FORMAT_WINDOW | (*w).id) as i32,
            format_flags::FORMAT_NOJOBS,
        );
        format_defaults(ft, null_mut(), None, None, NonNull::new(window_active_pane(w)));
        format_add!(ft, "is_inside", "{}", i32::from(inside));
        format_add!(ft, "is_outside", "{}", i32::from(!inside));

        let value = options_get_string_((*w).options, "fill-character");
        let expanded = format_expand(ft, value);
        format_free(ft);

        let mut s = screen_placeholder();
        screen_init(&raw mut s, 1, 1, 0);
        let mut ctx: screen_write_ctx = zeroed();
        screen_write_start(&raw mut ctx, &raw mut s);
        format_draw(
            &raw mut ctx,
            &raw const GRID_DEFAULT_CELL,
            1,
            // The option may hold bytes that are not UTF-8.
            &cstr_to_string_lossy(expanded),
            null_mut(),
            0,
        );
        screen_write_stop(&raw mut ctx);
        free_(expanded);

        let new_gc = s.grid.view_get_cell(0, 0);
        if new_gc.data.width == 1 {
            gc = new_gc;
        }
        screen_free(&raw mut s);
        gc
    }
}

/// Works out a window's fill cells again: the cell for unused space
/// inside the window and the one for space outside it. Called when the
/// window is made and when fill-character changes.
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn window_set_fill_cells(w: *mut window) {
    unsafe {
        (*w).inside_cell = window_set_fill_cell(w, true);
        (*w).outside_cell = window_set_fill_cell(w, false);
    }
}

/// Puts a window's fill cell over the style in `gc`: the inside one or
/// the outside one.
pub fn window_get_fill_cell(w: &window, inside: bool, gc: &mut GridCell) {
    let fill = if inside { &w.inside_cell } else { &w.outside_cell };
    cell::merge_fill(gc, fill);
}

/// Sets in `gc` the character of a border cell of type `cell_type`
/// drawn with `lines`. `wp` is the pane the border belongs to, or null.
///
/// # Safety
/// `wp` must be null or a valid pane.
pub unsafe fn window_get_border_cell(
    wp: *mut window_pane,
    lines: pane_lines,
    cell_type: cell_type,
    gc: &mut GridCell,
) {
    let mut idx: u32 = 0;
    // SAFETY: the pane is valid when it is not null.
    let index = (!wp.is_null() && unsafe { window_pane_index(wp, &raw mut idx) } == 0).then_some(idx);
    cell::border_cell(lines, cell_type, index, gc);
}
