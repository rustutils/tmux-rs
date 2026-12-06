// Copyright (c) 2009 Nicholas Marriott <nicholas.marriott@gmail.com>
// Copyright (c) 2016 Stephen Kent <smkent@smkent.net>
//
// Permission to use, copy, modify, and distribute this software for any
// purpose with or without fee is hereby granted, provided that the above
// copyright notice and this permission notice appear in all copies.
//
// THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
// WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
// MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
// ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
// WHATSOEVER RESULTING FROM LOSS OF MIND, USE, DATA OR PROFITS, WHETHER
// IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING
// OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

//! The adapter between windows and their layouts.
//!
//! A window's layout is a [`Layout`] (`window.state.layout`, safe, in
//! `src/layout/`). The functions here have layout.c's, layout-set.c's and
//! layout-custom.c's names and take a window or a pane: they read what
//! the layout needs (the window's size, its panes, pane-border-status and
//! the main pane options), call the layout and carry out the
//! [`LayoutEvent`]s it returns in order with [`layout_apply`]. Cells are
//! named by [`LayoutCellId`], which find nothing once the cell is gone.
use crate::*;
use crate::cmd_::pane_op::TiledSize;
use crate::options_::*;
use std::ffi::CString;

pub mod custom;
pub mod set;
pub mod tree;

#[cfg(test)]
#[rustfmt::skip]
mod cases38;
#[cfg(test)]
mod tests;

pub use tree::{Layout, LayoutCellId, LayoutEvent};

/// Carries out what a change of `w`'s layout asks for, in order.
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn layout_apply(w: *mut window, events: Vec<LayoutEvent>) {
    unsafe {
        for event in events {
            match event {
                LayoutEvent::FixPanes { skip } => layout_fix_panes(&*w, pane_ptr_from_id(skip)),
                LayoutEvent::WindowSize { sx, sy } => window_resize(w, sx, sy, -1, -1),
                LayoutEvent::RecalculateSizes => recalculate_sizes(),
                LayoutEvent::Changed => events_fire_window("window-layout-changed", w),
                LayoutEvent::Redraw => server_redraw_window(w),
            }
        }
    }
}

/// Logs the tree under `id` of `w`'s layout (`layout_print_cell`).
pub fn layout_print_cell(w: &window, id: Option<LayoutCellId>, hdr: &str) {
    if let Some(id) = id {
        for line in w.state.layout.describe(id) {
            log_debug!("{hdr}: {line}");
        }
    }
}

/// The cell of pane `wp` in its window's layout, `None` for a pane
/// without one (one hidden by a zoomed pane, or one being closed).
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn pane_layout_cell(wp: *mut window_pane) -> Option<LayoutCellId> {
    unsafe {
        let w = window_pane_window(wp);
        if w.is_null() {
            return None;
        }
        (*w).state.layout.pane_cell(PaneId((*wp).id))
    }
}

/// The cell pane `wp` had before its window was zoomed.
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn pane_saved_layout_cell(wp: *mut window_pane) -> Option<LayoutCellId> {
    unsafe {
        let w = window_pane_window(wp);
        if w.is_null() {
            return None;
        }
        (*w).state.layout.saved_pane_cell(PaneId((*wp).id))
    }
}

/// Sets the offsets and sizes of `w`'s panes from their cells, all but
/// `skip` (`layout_fix_panes`). Every change to a window's panes ends
/// here.
///
/// # Safety
/// `w` must be a valid window, `skip` a pane or null.
pub unsafe fn layout_fix_panes(w: &window, skip: *mut window_pane) {
    unsafe {
        // Every pane in the list exists, is live and says it belongs to
        // this window, and the layout hangs together.
        if cfg!(debug_assertions) {
            for &id in w.state.panes.ids() {
                let wp = window_pane_ptr(Some(id));
                debug_assert!((*(&raw const ALL_WINDOW_PANES)).contains_key(&id.0), "%{} is not live", id.0);
                debug_assert_eq!((*wp).window, Some(WindowId(w.id)), "%{} in @{}", id.0, w.id);
            }
            if let Err(e) = w.state.layout.check() {
                panic!("layout of @{}: {e}", w.id);
            }
        }

        for wp in window_panes(w) {
            if wp == skip {
                continue;
            }
            // Per pane: a zoomed pane in panes-mode has no status line.
            let status = window_pane_get_pane_status(wp);
            let Some((xoff, yoff, sx, sy)) = w.state.layout.pane_place(PaneId((*wp).id), status) else {
                continue;
            };
            (*wp).xoff = xoff;
            (*wp).yoff = yoff;
            window_pane_resize(wp, sx, sy);
        }
        // 3.8 does this only when a pane moved or changed size. A scene
        // is cheap to build, so no change is tracked here.
        redraw_invalidate_scene(w);
    }
}

/// Works the offsets of `w`'s cells out again (`layout_fix_offsets`).
pub fn layout_fix_offsets(w: &mut window) {
    w.state.layout.fix_offsets();
}

/// A layout of one cell for pane `wp`, the size of window `w`
/// (`layout_init`).
///
/// # Safety
/// `w` must be a valid window and `wp` one of its panes.
pub unsafe fn layout_init(w: *mut window, wp: *mut window_pane) {
    unsafe {
        let events = (*w).state.layout.init(PaneId((*wp).id), (*w).state.sx, (*w).state.sy);
        layout_apply(w, events);
    }
}

/// Removes `w`'s layout (`layout_free`).
pub fn layout_free(w: &mut window) {
    w.state.layout.free();
}

/// Fits `w`'s layout to a new size (`layout_resize`).
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn layout_resize(w: *mut window, sx: c_uint, sy: c_uint) {
    unsafe {
        let status = window_get_pane_status(&*w);
        let events = (*w).state.layout.resize(sx, sy, status);
        layout_apply(w, events);
    }
}

/// Resizes pane `wp` to `new_size` in direction `type_`
/// (`layout_resize_pane_to`).
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn layout_resize_pane_to(wp: *mut window_pane, type_: layout_type, new_size: u32) {
    unsafe {
        let w = window_pane_window(wp);
        let status = window_get_pane_status(&*w);
        let events = (*w).state.layout.resize_pane_to(PaneId((*wp).id), type_, new_size, status);
        layout_apply(w, events);
    }
}

/// Moves the border after cell `lc` of `w` by `change`
/// (`layout_resize_layout`).
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn layout_resize_layout(w: *mut window, lc: LayoutCellId, type_: layout_type, change: c_int, opposite: bool) {
    unsafe {
        let status = window_get_pane_status(&*w);
        let events = (*w).state.layout.resize_layout(lc, type_, change, opposite, status);
        layout_apply(w, events);
    }
}

/// Resizes pane `wp` by `change` in direction `type_`
/// (`layout_resize_pane`).
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn layout_resize_pane(wp: *mut window_pane, type_: layout_type, change: c_int, opposite: bool) {
    unsafe {
        let w = window_pane_window(wp);
        let status = window_get_pane_status(&*w);
        let events = (*w).state.layout.resize_pane(PaneId((*wp).id), type_, change, opposite, status);
        layout_apply(w, events);
    }
}

/// Puts pane `wp` in cell `lc` made by `layout_split_pane`
/// (`layout_assign_pane`).
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn layout_assign_pane(lc: LayoutCellId, wp: *mut window_pane, do_not_resize: bool) {
    unsafe {
        let w = window_pane_window(wp);
        let events = (*w).state.layout.assign_pane(lc, PaneId((*wp).id), do_not_resize);
        layout_apply(w, events);
    }
}

/// The cell for a new tiled pane next to `wp` in `w`, 3.8's
/// `layout_get_tiled_cell` for split-window and join-pane (floating
/// panes are not here yet). `size` is the -l (a number or a percentage)
/// or -p (a percentage) value, expanded as a format for the command of
/// `item`, of the pane or, with `SPAWN_FULLSIZE`, of the window. The
/// window is unzoomed first, and is zoomed again afterwards when
/// `SPAWN_ZOOM` is in `flags`. The error is C's cause, which
/// split-window prints as it is and join-pane after "size or position".
///
/// # Safety
/// `w` must be a valid window, `wp` one of its panes and `item` the
/// queue item running.
pub unsafe fn layout_get_tiled_cell(
    item: *mut cmdq_item,
    size: Option<&TiledSize>,
    w: *mut window,
    wp: *mut window_pane,
    type_: layout_type,
    flags: spawn_flags,
) -> Result<LayoutCellId, String> {
    unsafe {
        let (pane, whole) = match type_ {
            layout_type::LAYOUT_TOPBOTTOM => ((*wp).sy, (*w).state.sy),
            _ => ((*wp).sx, (*w).state.sx),
        };
        let curval = if flags.intersects(SPAWN_FULLSIZE) { whole } else { pane };

        // Arguments come from C strings and hold no NUL.
        let value = |v: &[u8]| CString::new(v).expect("size with a NUL");
        let parsed = match size {
            None => Ok(-1),
            Some(TiledSize::Size(v)) => {
                let v = value(v);
                args_string_percentage_and_expand(v.as_ptr().cast(), 0, i32::MAX as i64, curval as i64, item)
                    .map(|v| v as i32)
            }
            Some(TiledSize::Percentage(v)) => {
                let v = value(v);
                let f = format_single_from_target(item, v.as_ptr().cast());
                let n = strtonum(f, 0i64, 100);
                free_(f);
                // C multiplies as unsigned: curval is at most PANE_MAXIMUM
                // and the percentage at most 100, so this does not overflow.
                n.map(|n| (curval as i64 * n / 100) as i32)
                    .map_err(|errstr| errstr.to_string_lossy().into_owned())
            }
        };
        let size = match parsed {
            Ok(v) => v,
            Err(error) => return Err(format!("invalid tiled geometry {error}")),
        };

        window_push_zoom(w, true, flags.intersects(SPAWN_ZOOM));
        layout_split_pane(wp, type_, size, flags).ok_or_else(|| "no space for a new pane".to_string())
    }
}

/// Splits the cell of pane `wp` in two and returns the new cell, which
/// `layout_assign_pane` must fill before much else happens
/// (`layout_split_pane`). `size` is a hint, or -1 for half.
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn layout_split_pane(wp: *mut window_pane, type_: layout_type, size: i32, flags: spawn_flags) -> Option<LayoutCellId> {
    unsafe {
        let w = window_pane_window(wp);
        let status = window_get_pane_status(&*w);
        (*w).state.layout.split_pane(
            PaneId((*wp).id),
            type_,
            size,
            flags.intersects(SPAWN_BEFORE),
            flags.intersects(SPAWN_FULLSIZE),
            status,
        )
    }
}

/// Removes the cell of pane `wp` (`layout_close_pane`).
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn layout_close_pane(wp: *mut window_pane) {
    unsafe {
        let w = window_pane_window(wp);
        let status = window_get_pane_status(&*w);
        let events = (*w).state.layout.close_pane(PaneId((*wp).id), status);
        layout_apply(w, events);
    }
}

/// Spreads out the cells around pane `wp` (`layout_spread_out`).
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn layout_spread_out(wp: *mut window_pane) {
    unsafe {
        let w = window_pane_window(wp);
        let status = window_get_pane_status(&*w);
        let events = (*w).state.layout.spread_out(PaneId((*wp).id), status);
        layout_apply(w, events);
    }
}

/// The cell of `w` with the border at `x`, `y` after it
/// (`layout_search_by_border` from the root).
pub fn layout_search_by_border(w: &window, x: u32, y: u32) -> Option<LayoutCellId> {
    w.state.layout.search_by_border(w.state.layout.root()?, x, y)
}

/// The layout under `root` of `w` as a string (`layout_dump`).
pub fn layout_dump(w: &window, root: Option<LayoutCellId>) -> Option<String> {
    Some(w.state.layout.dump(root?))
}

/// Makes `layout` the layout of `w` (`layout_parse`), with C's error.
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn layout_parse(w: *mut window, layout: &[u8]) -> Result<(), String> {
    unsafe {
        let status = window_get_pane_status(&*w);
        let events = (*w).state.layout.parse(layout, (*w).state.panes.ids(), status)?;
        layout_print_cell(&*w, (*w).state.layout.root(), "layout_parse");
        layout_apply(w, events);
        Ok(())
    }
}

/// The index of the preset layout `name` names, or -1
/// (`layout_set_lookup`).
pub fn layout_set_lookup(name: &[u8]) -> i32 {
    set::lookup(name).map_or(-1, |i| i as i32)
}

/// Arranges `w` in preset `layout` and makes it the last one used
/// (`layout_set_select`). Returns the preset used.
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn layout_set_select(w: *mut window, layout: u32) -> u32 {
    unsafe {
        let layout = (layout as usize).min(set::LAYOUT_SETS.len() - 1);
        layout_set_arrange(w, layout);
        (*w).state.lastlayout = layout as i32;
        layout as u32
    }
}

/// Arranges `w` in the preset after the last one used
/// (`layout_set_next`).
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn layout_set_next(w: *mut window) -> u32 {
    unsafe {
        let layout = match (*w).state.lastlayout {
            -1 => 0,
            last if last as usize + 1 >= set::LAYOUT_SETS.len() => 0,
            last => last as usize + 1,
        };
        layout_set_arrange(w, layout);
        (*w).state.lastlayout = layout as i32;
        layout as u32
    }
}

/// Arranges `w` in the preset before the last one used
/// (`layout_set_previous`).
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn layout_set_previous(w: *mut window) -> u32 {
    unsafe {
        let layout = match (*w).state.lastlayout {
            -1 | 0 => set::LAYOUT_SETS.len() - 1,
            last => last as usize - 1,
        };
        layout_set_arrange(w, layout);
        (*w).state.lastlayout = layout as i32;
        layout as u32
    }
}

/// Runs preset `layout` on `w` with its options and panes.
unsafe fn layout_set_arrange(w: *mut window, layout: usize) {
    unsafe {
        let name = set::LAYOUT_SETS[layout];
        layout_print_cell(&*w, (*w).state.layout.root(), name);
        let options = (*w).options;
        let bytes = |name: &str| CStr::from_ptr(options_get_string_(options, name).cast()).to_bytes().to_vec();
        let main_pane_height = bytes("main-pane-height");
        let main_pane_width = bytes("main-pane-width");
        let other_pane_height = bytes("other-pane-height");
        let other_pane_width = bytes("other-pane-width");
        let input = set::SetInput {
            panes: (*w).state.panes.ids(),
            sx: (*w).state.sx,
            sy: (*w).state.sy,
            status: window_get_pane_status(&*w),
            main_pane_height: &main_pane_height,
            main_pane_width: &main_pane_width,
            other_pane_height: &other_pane_height,
            other_pane_width: &other_pane_width,
        };
        let events = (*w).state.layout.set_select(layout, &input);
        if !events.is_empty() {
            layout_print_cell(&*w, (*w).state.layout.root(), name);
        }
        layout_apply(w, events);
    }
}
