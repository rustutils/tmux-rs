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

use crate::server::state::{server_state, with_window, with_window_mut};
use crate::cmd::pane_op::{FloatingArgs, TiledSize, percentage_and_expand};
use crate::cmd::queue::CmdqItem;
use crate::events::events_fire_window;
use crate::format::format_single_from_target;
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
use crate::window::state::WindowState;
use crate::window::{PaneId, Window, WindowId, WindowPane, pane_ptr_from_id, pane_window_id, window_active_pane_is_over_zoom, window_apply, window_get_pane_status, window_options, window_pane_get_pane_status, window_pane_has_border, window_pane_is_floating, window_pane_ptr, window_pane_resize, window_panes, window_push_zoom, window_resize};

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
/// The panes of window `w` must be valid.
pub unsafe fn layout_apply(w: WindowId, events: Vec<LayoutEvent>) {
    unsafe {
        for event in events {
            match event {
                LayoutEvent::FixPanes { skip } => layout_fix_panes(w, pane_ptr_from_id(skip)),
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
        with_window((*wp).window?, |w| w.state.layout.pane_cell(PaneId((*wp).id))).flatten()
    }
}

/// The cell pane `wp` had before its window was zoomed.
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn pane_saved_layout_cell(wp: *mut WindowPane) -> Option<LayoutCellId> {
    unsafe {
        with_window((*wp).window?, |w| w.state.layout.saved_pane_cell(PaneId((*wp).id))).flatten()
    }
}

/// Sets the offsets and sizes of `w`'s panes from their cells, all but
/// `skip` (`layout_fix_panes`). Every change to a window's panes ends
/// here.
///
/// # Safety
/// `w` must be a valid window, `skip` a pane or null.
pub unsafe fn layout_fix_panes(w: WindowId, skip: *mut WindowPane) {
    unsafe {
        // Every pane in the list exists, is live and says it belongs to
        // this window, and the layout hangs together.
        if cfg!(debug_assertions) {
            with_window(w, |win| {
                for &id in win.state.panes.ids() {
                    let wp = window_pane_ptr(Some(id));
                    debug_assert!((*server_state()).live_panes.contains_key(&id.0), "%{} is not live", id.0);
                    debug_assert_eq!((*wp).window, Some(w), "%{} in @{}", id.0, w.0);
                }
                if let Err(e) = win.state.layout.check() {
                    panic!("layout of @{}: {e}", w.0);
                }
                if let Err(e) = win.state.panes.check() {
                    panic!("panes of @{}: {e}", w.0);
                }
            });
        }

        for wp in window_panes(w) {
            if wp == skip {
                continue;
            }
            // Per pane: a zoomed pane in panes-mode has no status line.
            let status = window_pane_get_pane_status(wp);
            let place = with_window(w, |w| w.state.layout.pane_place(PaneId((*wp).id), status)).flatten();
            let Some((xoff, yoff, sx, sy)) = place else {
                continue;
            };
            (*wp).xoff = xoff;
            (*wp).yoff = yoff;
            window_pane_resize(wp, sx, sy);
        }
        // 3.8 does this only when a pane moved or changed size. A scene
        // is cheap to build, so no change is tracked here.
        with_window(w, redraw_invalidate_scene);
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
pub unsafe fn layout_init(w: WindowId, wp: *mut WindowPane) {
    unsafe {
        let pane = PaneId((*wp).id);
        let events = with_window_mut(w, |w| w.state.layout.init(pane, w.state.sx, w.state.sy));
        layout_apply(w, events.unwrap_or_default());
    }
}

/// Removes `w`'s layout (`layout_free`).
pub fn layout_free(w: &mut Window) {
    w.state.layout.free();
}

/// Fits `w`'s layout to a new size (`layout_resize`).
///
/// # Safety
/// The panes of window `w` must be valid.
pub unsafe fn layout_resize(w: WindowId, sx: u32, sy: u32) {
    unsafe {
        let events = with_window_mut(w, |w| {
            let status = window_get_pane_status(w);
            // The panes from the top, each with the width of its border
            // (one, or none for pane-border-lines none), for the
            // floating ones.
            let panes: Vec<(PaneId, u32)> = w
                .state
                .panes
                .z_ids()
                .iter()
                .map(|&id| (id, u32::from(window_pane_has_border(w, &*window_pane_ptr(Some(id))))))
                .collect();
            w.state.layout.resize(sx, sy, status, &panes)
        });
        layout_apply(w, events.unwrap_or_default());
    }
}

/// Resizes pane `wp` to `new_size` in direction `type_`
/// (`layout_resize_pane_to`).
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn layout_resize_pane_to(wp: *mut WindowPane, type_: LayoutType, new_size: u32) {
    unsafe {
        let (w, pane) = (pane_window_id(wp), PaneId((*wp).id));
        let events = with_window_mut(w, |w| w.state.layout.resize_pane_to(pane, type_, new_size, window_get_pane_status(w)));
        layout_apply(w, events.unwrap_or_default());
    }
}

/// Moves the border after cell `lc` of `w` by `change`
/// (`layout_resize_layout`).
///
/// # Safety
/// The panes of window `w` must be valid.
pub unsafe fn layout_resize_layout(w: WindowId, lc: LayoutCellId, type_: LayoutType, change: i32, opposite: bool) {
    unsafe {
        let events =
            with_window_mut(w, |w| w.state.layout.resize_layout(lc, type_, change, opposite, window_get_pane_status(w)));
        layout_apply(w, events.unwrap_or_default());
    }
}

/// Resizes pane `wp` by `change` in direction `type_`
/// (`layout_resize_pane`).
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn layout_resize_pane(wp: *mut WindowPane, type_: LayoutType, change: i32, opposite: bool) {
    unsafe {
        let (w, pane) = (pane_window_id(wp), PaneId((*wp).id));
        let events =
            with_window_mut(w, |w| w.state.layout.resize_pane(pane, type_, change, opposite, window_get_pane_status(w)));
        layout_apply(w, events.unwrap_or_default());
    }
}

/// Puts pane `wp` in cell `lc` made by `layout_split_pane`
/// (`layout_assign_pane`).
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn layout_assign_pane(lc: LayoutCellId, wp: *mut WindowPane, do_not_resize: bool) {
    unsafe {
        let (w, pane) = (pane_window_id(wp), PaneId((*wp).id));
        let events = with_window_mut(w, |w| w.state.layout.assign_pane(lc, pane, do_not_resize));
        layout_apply(w, events.unwrap_or_default());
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
    w: WindowId,
    wp: *mut WindowPane,
    type_: LayoutType,
    flags: SpawnFlags,
) -> Result<LayoutCellId, String> {
    unsafe {
        let Some((floating, wsx, wsy)) =
            with_window(w, |w| (window_pane_is_floating(w, PaneId((*wp).id)), w.state.sx, w.state.sy))
        else {
            return Err("window is gone".to_string());
        };
        if floating {
            return Err("can't split a floating pane".to_string());
        }
        let (pane, whole) = match type_ {
            LayoutType::TopBottom => ((*wp).sy, wsy),
            _ => ((*wp).sx, wsx),
        };
        let curval = if flags.intersects(SPAWN_FULLSIZE) { whole } else { pane };

        let size = match size {
            None => -1,
            Some(size) => {
                let expanded = format_single_from_target(item, size.template());
                size.resolve(expanded.as_slice(), curval)
                    .map_err(|error| format!("invalid tiled geometry {error}"))?
            }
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
    w: WindowId,
    start: tree::Geometry,
) -> Result<tree::Geometry, String> {
    unsafe {
        // The window is not borrowed while the values are expanded:
        // the formats read it.
        let Some((mut room, has_floating)) = with_window(w, |w| {
            let state = &w.state;
            let room = floating::FloatingRoom {
                sx: state.sx,
                sy: state.sy,
                border: lines != PaneLines::None,
                last_x: state.last_new_pane.0,
                last_y: state.last_new_pane.1,
            };
            (room, state.has_floating_panes())
        }) else {
            return Err("window is gone".to_string());
        };
        let result = floating::args_geometry(&mut room, has_floating, start, |flag, min, max, curval| {
            let Some(value) = geometry.value(flag) else {
                return Ok(None);
            };
            let expand = |template: &[u8]| {
                format_single_from_target(item, template)
            };
            percentage_and_expand(value, expand, min, max, curval).map(Some)
        });
        with_window_mut(w, |w| w.state.last_new_pane = (room.last_x, room.last_y));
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
    w: WindowId,
    wp: *mut WindowPane,
    flags: SpawnFlags,
) -> Result<LayoutCellId, String> {
    unsafe {
        let pane = PaneId((*wp).id);
        let fg = if flags.intersects(SPAWN_SPLIT) {
            with_window_mut(w, |w| {
                let state = &mut w.state;
                let lc = state.layout.pane_cell(pane).expect("a pane with a cell");
                let c = state.layout.cell(lc).expect("a cell");
                let old = tree::Geometry { sx: c.sx, sy: c.sy, xoff: c.xoff, yoff: c.yoff };
                let how = floating::FloatingSplit {
                    horizontal: flags.intersects(SPAWN_HORIZONTAL),
                    before: flags.intersects(SPAWN_BEFORE),
                    full: flags.intersects(SPAWN_FULLSIZE),
                };
                let (old, new) = floating::split_geometry(old, state.sx, state.sy, lines != PaneLines::None, how)?;
                state.layout.set_size(lc, old.sx, old.sy, old.xoff, old.yoff);
                Ok::<_, String>(new)
            })
            .ok_or_else(|| "window is gone".to_string())??
        } else {
            layout_floating_args_parse(item, geometry, lines, w, tree::Geometry::UNSET)?
        };

        // A pane to float over the zoom, or next to one that does, keeps
        // the window zoomed.
        if flags.intersects(SPAWN_FLOATOVERZOOM) || window_active_pane_is_over_zoom(w) {
            window_push_zoom(w, false, true);
        } else {
            window_push_zoom(w, true, flags.intersects(SPAWN_ZOOM));
        }
        with_window_mut(w, |w| w.state.layout.floating_pane(Some(pane), fg)).ok_or_else(|| "window is gone".to_string())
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
        let pane = PaneId((*wp).id);
        with_window_mut((*wp).window?, |w| {
            let status = window_get_pane_status(w);
            w.state.layout.split_pane(
                pane,
                type_,
                size,
                flags.intersects(SPAWN_BEFORE),
                flags.intersects(SPAWN_FULLSIZE),
                status,
            )
        })
        .flatten()
    }
}

/// Spreads out the cells around pane `wp` (`layout_spread_out`).
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn layout_spread_out(wp: *mut WindowPane) {
    unsafe {
        let (w, pane) = (pane_window_id(wp), PaneId((*wp).id));
        let events = with_window_mut(w, |w| w.state.layout.spread_out(pane, window_get_pane_status(w)));
        layout_apply(w, events.unwrap_or_default());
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
/// The panes of window `w` must be valid.
pub unsafe fn layout_parse(w: WindowId, layout: &[u8]) -> Result<(), String> {
    unsafe {
        let parsed = with_window_mut(w, |win| {
            let status = window_get_pane_status(win);
            let state = &mut win.state;
            let panes: Vec<(PaneId, bool)> = state.panes.ids().iter().map(|&p| (p, state.is_floating(p))).collect();
            state.layout.parse(layout, w.0, &panes, status)
        })
        .ok_or_else(|| "window is gone".to_string())??;
        layout_apply(w, parsed.events);
        let after = match parsed.order {
            // A JSON layout puts the panes in its order.
            Some(order) => {
                let events = with_window_mut(w, |w| w.state.apply_pane_order(&order));
                window_apply(w, events.unwrap_or_default());
                vec![LayoutEvent::RecalculateSizes]
            }
            // An old style layout tells of the change itself (3.8 keeps
            // this for compatibility).
            None => vec![LayoutEvent::RecalculateSizes, LayoutEvent::Changed],
        };
        layout_apply(w, after);
        with_window(w, |w| layout_print_cell(w, w.state.layout.root(), "layout_parse"));
        Ok(())
    }
}

/// Arranges `w` in preset `layout` and makes it the last one used
/// (`layout_set_select`). Returns the preset used.
///
/// # Safety
/// The panes of window `w` must be valid.
pub unsafe fn layout_set_select(w: WindowId, layout: u32) -> u32 {
    unsafe {
        let layout = (layout as usize).min(set::LAYOUT_SETS.len() - 1);
        layout_set_arrange(w, layout);
        with_window_mut(w, |w| w.state.lastlayout = layout as i32);
        layout as u32
    }
}

/// Arranges `w` in the preset after the last one used
/// (`layout_set_next`).
///
/// # Safety
/// The panes of window `w` must be valid.
pub unsafe fn layout_set_next(w: WindowId) -> u32 {
    unsafe {
        let layout = with_window(w, |w| w.state.next_preset()).unwrap_or(0);
        layout_set_arrange(w, layout);
        with_window_mut(w, |w| w.state.lastlayout = layout as i32);
        layout as u32
    }
}

/// Arranges `w` in the preset before the last one used
/// (`layout_set_previous`).
///
/// # Safety
/// The panes of window `w` must be valid.
pub unsafe fn layout_set_previous(w: WindowId) -> u32 {
    unsafe {
        let layout = with_window(w, |w| w.state.previous_preset()).unwrap_or(0);
        layout_set_arrange(w, layout);
        with_window_mut(w, |w| w.state.lastlayout = layout as i32);
        layout as u32
    }
}

/// Runs preset `layout` on `w` with its options and panes.
unsafe fn layout_set_arrange(w: WindowId, layout: usize) {
    unsafe {
        let name = set::LAYOUT_SETS[layout];
        let options = window_options(w);
        let bytes = |name: &str| options_get_string(options, name).to_bytes().to_vec();
        let main_pane_height = bytes("main-pane-height");
        let main_pane_width = bytes("main-pane-width");
        let other_pane_height = bytes("other-pane-height");
        let other_pane_width = bytes("other-pane-width");
        let max_columns = options_get_number_as::<i64>(&*options, "tiled-layout-max-columns") as u32;
        let events = with_window_mut(w, |w| {
            layout_print_cell(w, w.state.layout.root(), name);
            let status = window_get_pane_status(w);
            let WindowState { panes, layout: tree, sx, sy, .. } = &mut w.state;
            let input = set::SetInput {
                panes: panes.ids(),
                sx: *sx,
                sy: *sy,
                status,
                main_pane_height: &main_pane_height,
                main_pane_width: &main_pane_width,
                other_pane_height: &other_pane_height,
                other_pane_width: &other_pane_width,
                max_columns,
            };
            let events = tree.set_select(layout, &input);
            if !events.is_empty() {
                layout_print_cell(w, w.state.layout.root(), name);
            }
            events
        });
        layout_apply(w, events.unwrap_or_default());
    }
}
