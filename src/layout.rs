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

use crate::cmd::pane_op::{FloatingArgs, TiledSize, percentage_and_expand};
use crate::cmd::queue::CmdqItem;
use crate::events::events_fire_window;
use crate::format::format_single_from_target;
use crate::layout;
use crate::options::{options_get_number_as, options_get_string};
use crate::screen::redraw::redraw_invalidate_scene;
use crate::server::client::{Client, ClientFlag};
use crate::server::fns::server_redraw_window;
use crate::spawn::{
    SPAWN_BEFORE, SPAWN_FLOATOVERZOOM, SPAWN_FULLSIZE, SPAWN_HORIZONTAL, SPAWN_SPLIT, SPAWN_ZOOM,
    SpawnFlags,
};
use crate::window::border::PaneLines;
use crate::window::resize::recalculate_sizes;
use crate::window::{
    ALL_WINDOW_PANES, PaneId, Window, WindowId, WindowPane, pane_ptr_from_id,
    window_active_pane_is_over_zoom, window_apply, window_get_pane_status,
    window_pane_get_pane_status, window_pane_has_border, window_pane_is_floating, window_pane_ptr,
    window_pane_resize, window_pane_window, window_panes, window_push_zoom, window_resize,
};

pub mod custom;
pub mod set;
pub mod floating;
pub mod tree;

#[cfg(test)]
#[rustfmt::skip]
mod cases38;
#[cfg(test)]
mod tests;

pub use tree::{Layout, LayoutCellId, LayoutEvent};

/// Minimum layout cell size, NOT including border lines.
pub const PANE_MINIMUM: u32 = 1;
/// The largest size of a pane a command takes (3.8).
pub const PANE_MAXIMUM: u32 = 10000;

/// Layout direction.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, num_enum::TryFromPrimitive)]
pub enum LayoutType {
    LeftRight,
    TopBottom,
    WindowPane,
}

/// Carries out what a change of `w`'s layout asks for, in order.
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn layout_apply(w: *mut Window, events: Vec<LayoutEvent>) {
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
pub fn layout_print_cell(w: &Window, id: Option<LayoutCellId>, hdr: &str) {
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
pub unsafe fn pane_layout_cell(wp: *mut WindowPane) -> Option<LayoutCellId> {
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
pub unsafe fn pane_saved_layout_cell(wp: *mut WindowPane) -> Option<LayoutCellId> {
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
pub unsafe fn layout_fix_panes(w: &Window, skip: *mut WindowPane) {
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
            if let Err(e) = w.state.panes.check() {
                panic!("panes of @{}: {e}", w.id);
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
pub fn layout_fix_offsets(w: &mut Window) {
    w.state.layout.fix_offsets();
}

/// A layout of one cell for pane `wp`, the size of window `w`
/// (`layout_init`).
///
/// # Safety
/// `w` must be a valid window and `wp` one of its panes.
pub unsafe fn layout_init(w: *mut Window, wp: *mut WindowPane) {
    unsafe {
        let events = (*w).state.layout.init(PaneId((*wp).id), (*w).state.sx, (*w).state.sy);
        layout_apply(w, events);
    }
}

/// Removes `w`'s layout (`layout_free`).
pub fn layout_free(w: &mut Window) {
    w.state.layout.free();
}

/// Fits `w`'s layout to a new size (`layout_resize`).
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn layout_resize(w: *mut Window, sx: u32, sy: u32) {
    unsafe {
        let status = window_get_pane_status(&*w);
        // The panes from the top, each with the width of its border (one,
        // or none for pane-border-lines none), for the floating ones.
        let panes: Vec<(PaneId, u32)> = (*w)
            .state
            .panes
            .z_ids()
            .iter()
            .map(|&id| (id, u32::from(window_pane_has_border(&*w, &*window_pane_ptr(Some(id))))))
            .collect();
        let events = (*w).state.layout.resize(sx, sy, status, &panes);
        layout_apply(w, events);
    }
}

/// Resizes pane `wp` to `new_size` in direction `type_`
/// (`layout_resize_pane_to`).
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn layout_resize_pane_to(wp: *mut WindowPane, type_: LayoutType, new_size: u32) {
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
pub unsafe fn layout_resize_layout(w: *mut Window, lc: LayoutCellId, type_: LayoutType, change: i32, opposite: bool) {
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
pub unsafe fn layout_resize_pane(wp: *mut WindowPane, type_: LayoutType, change: i32, opposite: bool) {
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
pub unsafe fn layout_assign_pane(lc: LayoutCellId, wp: *mut WindowPane, do_not_resize: bool) {
    unsafe {
        let w = window_pane_window(wp);
        let events = (*w).state.layout.assign_pane(lc, PaneId((*wp).id), do_not_resize);
        layout_apply(w, events);
    }
}

/// The cell for a new tiled pane next to `wp` in `w`, 3.8's
/// `layout_get_tiled_cell` for split-window, new-pane -L and join-pane.
/// A floating pane cannot be split this way. `size` is the -l (a number or a percentage)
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
    item: *mut CmdqItem,
    size: Option<&TiledSize>,
    w: *mut Window,
    wp: *mut WindowPane,
    type_: LayoutType,
    flags: SpawnFlags,
) -> Result<LayoutCellId, String> {
    unsafe {
        if window_pane_is_floating(&*w, PaneId((*wp).id)) {
            return Err("can't split a floating pane".to_string());
        }
        let (pane, whole) = match type_ {
            LayoutType::TopBottom => ((*wp).sy, (*w).state.sy),
            _ => ((*wp).sx, (*w).state.sx),
        };
        let curval = if flags.intersects(SPAWN_FULLSIZE) { whole } else { pane };

        let parsed = match size {
            None => Ok(-1),
            Some(size) => {
                let f = format_single_from_target(item, size.template());
                let expanded = f.to_bytes().to_vec();
                size.resolve(&expanded, curval)
            }
        };
        let size = match parsed {
            Ok(v) => v,
            Err(error) => return Err(format!("invalid tiled geometry {error}")),
        };

        // A pane floating over the zoom keeps the window zoomed.
        if window_active_pane_is_over_zoom(w) {
            window_push_zoom(w, false, true);
        } else {
            window_push_zoom(w, true, flags.intersects(SPAWN_ZOOM));
        }
        layout_split_pane(wp, type_, size, flags).ok_or_else(|| "no space for a new pane".to_string())
    }
}

/// Where a pane floats in `w` with the -x, -y, -X and -Y of
/// `geometry`, `item`'s command expanding them as formats, the rest from
/// `start` (`layout_floating_args_parse`). The pane has a border unless
/// `lines` are none.
///
/// # Safety
/// `item` must be a valid item and `w` a valid window.
pub unsafe fn layout_floating_args_parse(
    item: *mut CmdqItem,
    geometry: &FloatingArgs,
    lines: PaneLines,
    w: *mut Window,
    start: layout::tree::Geometry,
) -> Result<layout::tree::Geometry, String> {
    unsafe {
        let state = &mut (*w).state;
        let mut room = layout::floating::FloatingRoom {
            sx: state.sx,
            sy: state.sy,
            border: lines != PaneLines::None,
            last_x: state.last_new_pane.0,
            last_y: state.last_new_pane.1,
        };
        let has_floating = state.has_floating_panes();
        let result = layout::floating::args_geometry(&mut room, has_floating, start, |flag, min, max, curval| {
            let Some(value) = geometry.value(flag) else {
                return Ok(None);
            };
            let expand = |template: &[u8]| {
                let f = format_single_from_target(item, template);
                f.to_bytes().to_vec()
            };
            percentage_and_expand(value, expand, min, max, curval).map(Some)
        });
        (*w).state.last_new_pane = (room.last_x, room.last_y);
        result
    }
}

/// The cell for a new floating pane next to `wp` in `w`
/// (`layout_get_floating_cell`): with `SPAWN_SPLIT` (split-window on a
/// floating pane) next to it, the same size or sharing its space,
/// otherwise where new-pane's `geometry` says. `item`'s command expands
/// the values as formats. The new pane has a border unless `lines` are
/// none.
///
/// # Safety
/// `item` must be a valid item, `w` a valid window and `wp` one of its
/// panes.
pub unsafe fn layout_get_floating_cell(
    item: *mut CmdqItem,
    geometry: &FloatingArgs,
    lines: PaneLines,
    w: *mut Window,
    wp: *mut WindowPane,
    flags: SpawnFlags,
) -> Result<LayoutCellId, String> {
    unsafe {
        let pane = PaneId((*wp).id);
        let state = &mut (*w).state;
        let fg = if flags.intersects(SPAWN_SPLIT) {
            let lc = state.layout.pane_cell(pane).expect("a pane with a cell");
            let c = state.layout.cell(lc).expect("a cell");
            let old = layout::tree::Geometry { sx: c.sx, sy: c.sy, xoff: c.xoff, yoff: c.yoff };
            let how = layout::floating::FloatingSplit {
                horizontal: flags.intersects(SPAWN_HORIZONTAL),
                before: flags.intersects(SPAWN_BEFORE),
                full: flags.intersects(SPAWN_FULLSIZE),
            };
            let (old, new) = layout::floating::split_geometry(old, state.sx, state.sy, lines != PaneLines::None, how)?;
            state.layout.set_size(lc, old.sx, old.sy, old.xoff, old.yoff);
            new
        } else {
            layout_floating_args_parse(item, geometry, lines, w, layout::tree::Geometry::UNSET)?
        };

        // A pane to float over the zoom, or next to one that does, keeps
        // the window zoomed.
        if flags.intersects(SPAWN_FLOATOVERZOOM) || window_active_pane_is_over_zoom(w) {
            window_push_zoom(w, false, true);
        } else {
            window_push_zoom(w, true, flags.intersects(SPAWN_ZOOM));
        }
        Ok((*w).state.layout.floating_pane(Some(pane), fg))
    }
}

/// Splits the cell of pane `wp` in two and returns the new cell, which
/// `layout_assign_pane` must fill before much else happens
/// (`layout_split_pane`). `size` is a hint, or -1 for half.
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn layout_split_pane(wp: *mut WindowPane, type_: LayoutType, size: i32, flags: SpawnFlags) -> Option<LayoutCellId> {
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

/// Spreads out the cells around pane `wp` (`layout_spread_out`).
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn layout_spread_out(wp: *mut WindowPane) {
    unsafe {
        let w = window_pane_window(wp);
        let status = window_get_pane_status(&*w);
        let events = (*w).state.layout.spread_out(PaneId((*wp).id), status);
        layout_apply(w, events);
    }
}

/// The cell of `w` with the border at `x`, `y` after it
/// (`layout_search_by_border` from the root).
pub fn layout_search_by_border(w: &Window, x: u32, y: u32) -> Option<LayoutCellId> {
    w.state.layout.search_by_border(w.state.layout.root()?, x, y)
}

/// Whether client `c` reads layouts in the old format: a control client
/// that has not asked for new-layouts.
pub fn layout_old_format(c: Option<&Client>) -> bool {
    c.is_some_and(|c| c.flags.contains(ClientFlag::CONTROL) && !c.flags.contains(ClientFlag::CONTROL_NEWLAYOUTS))
}

/// The layout under `root` of `w` as a string (`layout_dump`): JSON, or
/// with `old` the old format. `base` is the window's pane-base-index.
pub fn layout_dump(w: &Window, root: Option<LayoutCellId>, base: u32, old: bool) -> Option<String> {
    w.state.dump_layout(root?, base, old)
}

/// Makes `layout` the layout of `w` (`layout_parse`), with C's error.
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn layout_parse(w: *mut Window, layout: &[u8]) -> Result<(), String> {
    unsafe {
        let status = window_get_pane_status(&*w);
        let state = &(*w).state;
        let panes: Vec<(PaneId, bool)> = state.panes.ids().iter().map(|&p| (p, state.is_floating(p))).collect();
        let parsed = (*w).state.layout.parse(layout, (*w).id, &panes, status)?;
        layout_apply(w, parsed.events);
        let after = match parsed.order {
            // A JSON layout puts the panes in its order.
            Some(order) => {
                let events = (*w).state.apply_pane_order(&order);
                window_apply(w, events);
                vec![LayoutEvent::RecalculateSizes]
            }
            // An old style layout tells of the change itself (3.8 keeps
            // this for compatibility).
            None => vec![LayoutEvent::RecalculateSizes, LayoutEvent::Changed],
        };
        layout_apply(w, after);
        layout_print_cell(&*w, (*w).state.layout.root(), "layout_parse");
        Ok(())
    }
}

/// Arranges `w` in preset `layout` and makes it the last one used
/// (`layout_set_select`). Returns the preset used.
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn layout_set_select(w: *mut Window, layout: u32) -> u32 {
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
pub unsafe fn layout_set_next(w: *mut Window) -> u32 {
    unsafe {
        let layout = (*w).state.next_preset();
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
pub unsafe fn layout_set_previous(w: *mut Window) -> u32 {
    unsafe {
        let layout = (*w).state.previous_preset();
        layout_set_arrange(w, layout);
        (*w).state.lastlayout = layout as i32;
        layout as u32
    }
}

/// Runs preset `layout` on `w` with its options and panes.
unsafe fn layout_set_arrange(w: *mut Window, layout: usize) {
    unsafe {
        let name = set::LAYOUT_SETS[layout];
        layout_print_cell(&*w, (*w).state.layout.root(), name);
        let options = (*w).options;
        let bytes = |name: &str| options_get_string(options, name).to_bytes().to_vec();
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
            max_columns: options_get_number_as::<i64>(&*options, "tiled-layout-max-columns") as u32,
        };
        let events = (*w).state.layout.set_select(layout, &input);
        if !events.is_empty() {
            layout_print_cell(&*w, (*w).state.layout.root(), name);
        }
        layout_apply(w, events);
    }
}
