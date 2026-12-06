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
use crate::*;
use crate::options_::*;
use crate::cmd_::pane_op::TiledSize;
use std::ffi::CString;

/// Resolve a layout cell's parent id to a `*mut layout_cell` via the
/// window's arena. Returns null if the cell has no parent (`None`).
/// The window parameter is required because arena-issued ids are
/// scoped to the window that owns the tree.
#[inline]
pub(crate) unsafe fn lc_parent(w: *mut window, lc: *mut layout_cell) -> *mut layout_cell {
    unsafe {
        match (*lc).parent {
            Some(id) => (*w).layout.get_ptr(id),
            None => null_mut(),
        }
    }
}

/// Resolve a child `LayoutCellId` to a `*mut layout_cell` via the
/// window's arena. Convenience wrapper for call sites that iterate
/// `(*lc).cells`.
#[inline]
pub(crate) unsafe fn lc_ptr(w: *mut window, id: LayoutCellId) -> *mut layout_cell {
    unsafe { (*w).layout.get_ptr(id) }
}

/// Convert a `*mut layout_cell` to a `LayoutCellId` via the window's
/// arena. Panics (debug) if the pointer is not found.
#[inline]
pub(crate) unsafe fn lc_id(w: *mut window, lc: *mut layout_cell) -> LayoutCellId {
    unsafe {
        (*w).layout.id_of_ptr(lc).expect("lc_id: pointer not in arena")
    }
}

/// Collect a cell's children as resolved `*mut layout_cell` pointers.
///
/// Convenience for iteration sites that still work with raw pointers.
/// Allocates a temporary Vec, but layout cells per window are tiny
/// (~dozen), so the cost is negligible.
#[inline]
pub(crate) unsafe fn lc_children(w: *mut window, lc: *mut layout_cell) -> Vec<*mut layout_cell> {
    unsafe {
        (*lc).cells.iter().map(|&id| lc_ptr(w, id)).collect()
    }
}

/// Get the next sibling of `lc` in its parent's children list, or null
/// if `lc` is the last child (or the root cell).
unsafe fn layout_next_sibling(w: *mut window, lc: *mut layout_cell) -> *mut layout_cell {
    unsafe {
        let parent = lc_parent(w, lc);
        if parent.is_null() {
            return null_mut();
        }
        let siblings = &(*parent).cells;
        match siblings.iter().position(|&id| lc_ptr(w, id) == lc) {
            Some(i) if i + 1 < siblings.len() => lc_ptr(w, siblings[i + 1]),
            _ => null_mut(),
        }
    }
}

/// Get the previous sibling of `lc` in its parent's children list, or null
/// if `lc` is the first child (or the root cell).
unsafe fn layout_prev_sibling(w: *mut window, lc: *mut layout_cell) -> *mut layout_cell {
    unsafe {
        let parent = lc_parent(w, lc);
        if parent.is_null() {
            return null_mut();
        }
        let siblings = &(*parent).cells;
        match siblings.iter().position(|&id| lc_ptr(w, id) == lc) {
            Some(i) if i > 0 => lc_ptr(w, siblings[i - 1]),
            _ => null_mut(),
        }
    }
}

/// Allocate a new layout cell into `w`'s arena and return both the
/// stable id and a raw pointer. The pointer remains valid until the
/// cell is removed via [`LayoutArena::remove`] or the window (and its
/// arena) is dropped.
///
/// During Phase 2.5 the dual return is required because most callers
/// still hold raw pointers. Once Steps 4 and 5 migrate the field types
/// to `Option<LayoutCellId>`, the pointer return can go away.
pub unsafe fn layout_create_cell_in(
    w: *mut window,
    lcparent: *mut layout_cell,
) -> (LayoutCellId, *mut layout_cell) {
    unsafe {
        // Resolve the parent pointer to an arena id for storage. If the
        // parent is null (root cell), store None.
        let parent_id = if lcparent.is_null() {
            None
        } else {
            (*w).layout.id_of_ptr(lcparent)
        };
        (*w).layout.alloc_with_ptr(layout_cell {
            type_: layout_type::LAYOUT_WINDOWPANE,
            parent: parent_id,
            sx: u32::MAX,
            sy: u32::MAX,
            xoff: u32::MAX,
            yoff: u32::MAX,
            wp: None,
            cells: Vec::new(),
        })
    }
}

/// Recursively detach a layout cell subtree from the live layout.
///
/// Walks the subtree clearing `wp.layout_cell` back-pointers and emptying
/// each cell's `cells` Vec so subsequent traversals see no children. The
/// underlying Box storage is **not** reclaimed here. The window's
/// `LayoutArena` owns every cell and reclaims them all in one shot when
/// the window is dropped. This means a cell freed mid-window-lifetime
/// lingers in its arena slot until window destruction, which is fine
/// because layout cells per window are at most a few dozen.
///
/// Step 5 will replace this function with `arena.remove(id)` once the
/// `*mut layout_cell` callers are gone.
pub unsafe fn layout_free_cell(w: *mut window, lc: *mut layout_cell) {
    unsafe {
        match (*lc).type_ {
            layout_type::LAYOUT_LEFTRIGHT | layout_type::LAYOUT_TOPBOTTOM => {
                for &child in &lc_children(w as *const _ as *mut window, lc) {
                    layout_free_cell(w, child);
                }
                (*lc).cells.clear();
            }
            layout_type::LAYOUT_WINDOWPANE => {
                let __wp = pane_ptr_from_id((*lc).wp);
                if !__wp.is_null() {
                    pane_set_layout_cell(__wp, null_mut());
                }
            }
        }
    }
}

pub unsafe fn layout_print_cell(w: *mut window, lc: *mut layout_cell, hdr: *const u8, n: u32) {
    unsafe {
        let type_str = match (*lc).type_ {
            layout_type::LAYOUT_LEFTRIGHT => c"LEFTRIGHT",
            layout_type::LAYOUT_TOPBOTTOM => c"TOPBOTTOM",
            layout_type::LAYOUT_WINDOWPANE => c"WINDOWPANE",
        };

        log_debug!(
            "{}:{}{:p} type {} [parent {:?}] wp={:p} [{},{} {}x{}]",
            _s(hdr),
            if n == 0 { "" } else { " " },
            lc as *mut c_void,
            type_str.to_string_lossy(),
            (*lc).parent,
            pane_ptr_from_id((*lc).wp) as *mut c_void,
            (*lc).xoff,
            (*lc).yoff,
            (*lc).sx,
            (*lc).sy,
        );

        match (*lc).type_ {
            layout_type::LAYOUT_LEFTRIGHT | layout_type::LAYOUT_TOPBOTTOM => {
                for &lcchild in &lc_children(w as *const _ as *mut window, lc) {
                    layout_print_cell(w, lcchild, hdr, n + 1);
                }
            }
            layout_type::LAYOUT_WINDOWPANE => (),
        }
    }
}

pub unsafe fn layout_search_by_border(w: *mut window, lc: *mut layout_cell, x: u32, y: u32) -> *mut layout_cell {
    unsafe {
        let mut last: *mut layout_cell = null_mut();

        for &lcchild in &lc_children(w as *const _ as *mut window, lc) {
            if x >= (*lcchild).xoff
                && x < (*lcchild).xoff + (*lcchild).sx
                && y >= (*lcchild).yoff
                && y < (*lcchild).yoff + (*lcchild).sy
            {
                // Inside the cell - recurse
                return layout_search_by_border(w, lcchild, x, y);
            }

            if last.is_null() {
                last = lcchild;
                continue;
            }

            match (*lc).type_ {
                layout_type::LAYOUT_LEFTRIGHT => {
                    if x < (*lcchild).xoff && x >= (*last).xoff + (*last).sx {
                        return last;
                    }
                }
                layout_type::LAYOUT_TOPBOTTOM => {
                    if y < (*lcchild).yoff && y >= (*last).yoff + (*last).sy {
                        return last;
                    }
                }
                layout_type::LAYOUT_WINDOWPANE => (),
            }

            last = lcchild;
        }

        null_mut()
    }
}

pub unsafe fn layout_set_size(lc: *mut layout_cell, sx: u32, sy: u32, xoff: u32, yoff: u32) {
    unsafe {
        (*lc).sx = sx;
        (*lc).sy = sy;
        (*lc).xoff = xoff;
        (*lc).yoff = yoff;
    }
}

/// Convert `lc` into a leaf cell assigned to `wp`. Clears any existing children.
pub unsafe fn layout_make_leaf(lc: *mut layout_cell, wp: *mut window_pane) {
    unsafe {
        (*lc).type_ = layout_type::LAYOUT_WINDOWPANE;
        (*lc).cells.clear();
        pane_set_layout_cell(wp, lc);
        (*lc).wp = pane_id_from_ptr(wp);
    }
}

/// Convert `lc` into an interior node of the given split type. Clears any existing children.
pub unsafe fn layout_make_node(lc: *mut layout_cell, type_: layout_type) {
    unsafe {
        if type_ == layout_type::LAYOUT_WINDOWPANE {
            fatalx("bad layout type");
        }
        (*lc).type_ = type_;
        (*lc).cells.clear();

        let __wp = pane_ptr_from_id((*lc).wp);
        if !__wp.is_null() {
            pane_set_layout_cell(__wp, null_mut());
        }
        (*lc).wp = None;
    }
}

/// Fix cell offsets for a child cell.
unsafe fn layout_fix_offsets1(w: *mut window, lc: *mut layout_cell) {
    unsafe {
        if (*lc).type_ == layout_type::LAYOUT_LEFTRIGHT {
            let mut xoff = (*lc).xoff;
            for &lcchild in &lc_children(w as *const _ as *mut window, lc) {
                (*lcchild).xoff = xoff;
                (*lcchild).yoff = (*lc).yoff;
                if (*lcchild).type_ != layout_type::LAYOUT_WINDOWPANE {
                    layout_fix_offsets1(w, lcchild);
                }
                xoff += (*lcchild).sx + 1;
            }
        } else {
            let mut yoff = (*lc).yoff;
            for &lcchild in &lc_children(w as *const _ as *mut window, lc) {
                (*lcchild).xoff = (*lc).xoff;
                (*lcchild).yoff = yoff;
                if (*lcchild).type_ != layout_type::LAYOUT_WINDOWPANE {
                    layout_fix_offsets1(w, lcchild);
                }
                yoff += (*lcchild).sy + 1;
            }
        }
    }
}

/// Update cell offsets based on their sizes.
pub unsafe fn layout_fix_offsets(w: &window) {
    unsafe {
        let lc = window_layout_root(w as *const _ as *mut window);
        (*lc).xoff = 0;
        (*lc).yoff = 0;
        layout_fix_offsets1(w as *const _ as *mut window, lc);
    }
}

/// Whether `lc` is at the top of the layout under `root`: no
/// top-bottom cell on the way up has it below another cell
/// (`layout_cell_is_top`). The root is passed because a zoomed window's
/// saved cells hang under the saved root.
unsafe fn layout_cell_is_top(w: *mut window, root: *mut layout_cell, mut lc: *mut layout_cell) -> bool {
    unsafe {
        while lc != root {
            let next = lc_parent(w, lc);
            if next.is_null() {
                return false;
            }
            if (*next).type_ == layout_type::LAYOUT_TOPBOTTOM
                && lc != (*next).cells.first().copied().map_or(null_mut(), |id| lc_ptr(w, id))
            {
                return false;
            }
            lc = next;
        }
        true
    }
}

/// Whether `lc` is at the bottom of the layout under `root`
/// (`layout_cell_is_bottom`).
unsafe fn layout_cell_is_bottom(w: *mut window, root: *mut layout_cell, mut lc: *mut layout_cell) -> bool {
    unsafe {
        while lc != root {
            let next = lc_parent(w, lc);
            if next.is_null() {
                return false;
            }
            if (*next).type_ == layout_type::LAYOUT_TOPBOTTOM
                && lc != (*next).cells.last().copied().map_or(null_mut(), |id| lc_ptr(w, id))
            {
                return false;
            }
            lc = next;
        }
        true
    }
}

/// Whether cell `lc` of the layout under `root` gives a line to the
/// pane status line: the top cells with it at the top, the bottom cells
/// with it at the bottom (`layout_add_horizontal_border`).
///
/// # Safety
/// `root` and `lc` must be cells of window `w`'s arena.
pub unsafe fn layout_add_horizontal_border(
    w: *mut window,
    root: *mut layout_cell,
    lc: *mut layout_cell,
    status: pane_status,
) -> bool {
    unsafe {
        match status {
            pane_status::PANE_STATUS_TOP => layout_cell_is_top(w, root, lc),
            pane_status::PANE_STATUS_BOTTOM => layout_cell_is_bottom(w, root, lc),
            _ => false,
        }
    }
}

/// Update pane offsets and sizes based on their cells.
pub unsafe fn layout_fix_panes(w: &window, skip: *mut window_pane) {
    unsafe {
        // Every pane in the list exists, is live and says it belongs to
        // this window. Every change to a window's panes ends here.
        if cfg!(debug_assertions) {
            for &id in w.panes.ids() {
                let wp = window_pane_ptr(Some(id));
                debug_assert!((*(&raw const ALL_WINDOW_PANES)).contains_key(&id.0), "%{} is not live", id.0);
                debug_assert_eq!((*wp).window, Some(WindowId(w.id)), "%{} in @{}", id.0, w.id);
            }
        }
        let status: pane_status =
            pane_status::try_from(options_get_number_(w.options, "pane-border-status") as i32)
                .unwrap();

        for wp in window_panes(w) {
            let lc = pane_layout_cell(wp);
            if lc.is_null() || wp == skip {
                continue;
            }

            (*wp).xoff = (*lc).xoff;
            (*wp).yoff = (*lc).yoff;

            if layout_add_horizontal_border(w as *const _ as *mut _, window_layout_root(w as *const _ as *mut _), lc, status) {
                if status == pane_status::PANE_STATUS_TOP {
                    (*wp).yoff += 1;
                }
                window_pane_resize(wp, (*lc).sx, (*lc).sy - 1);
            } else {
                window_pane_resize(wp, (*lc).sx, (*lc).sy);
            }
        }
        // 3.8 does this only when a pane moved or changed size. A scene
        // is cheap to build, so no change is tracked here.
        redraw_invalidate_scene(w);
    }
}

/// Count the number of available cells in a layout.
pub unsafe fn layout_count_cells(w: *mut window, lc: *mut layout_cell) -> u32 {
    unsafe {
        match (*lc).type_ {
            layout_type::LAYOUT_WINDOWPANE => 1,
            layout_type::LAYOUT_LEFTRIGHT | layout_type::LAYOUT_TOPBOTTOM => {
                let mut count = 0;
                for &lcchild in &lc_children(w as *const _ as *mut window, lc) {
                    count += layout_count_cells(w, lcchild);
                }
                count
            }
        }
    }
}

/// Calculate how much size is available to be removed from a cell.
pub unsafe fn layout_resize_check(w: &window, lc: *mut layout_cell, type_: layout_type) -> u32 {
    unsafe {
        let mut available: u32;
        let mut minimum: u32;

        let status: pane_status =
            pane_status::try_from(options_get_number_(w.options, "pane-border-status") as i32)
                .unwrap();

        if (*lc).type_ == layout_type::LAYOUT_WINDOWPANE {
            // Space available in this cell only.
            if type_ == layout_type::LAYOUT_LEFTRIGHT {
                available = (*lc).sx;
                minimum = PANE_MINIMUM;
            } else {
                available = (*lc).sy;
                if layout_add_horizontal_border(w as *const _ as *mut _, window_layout_root(w as *const _ as *mut _), lc, status) {
                    minimum = PANE_MINIMUM + 1;
                } else {
                    minimum = PANE_MINIMUM;
                }
            }
            if available > minimum {
                available -= minimum;
            } else {
                available = 0;
            }
        } else if (*lc).type_ == type_ {
            // Same type: total of available space in all child cells.
            available = 0;
            for &lcchild in &lc_children(w as *const _ as *mut window, lc) {
                available += layout_resize_check(w, lcchild, type_);
            }
        } else {
            // Different type: minimum of available space in child cells.
            minimum = u32::MAX;
            for &lcchild in &lc_children(w as *const _ as *mut window, lc) {
                available = layout_resize_check(w, lcchild, type_);
                if available < minimum {
                    minimum = available;
                }
            }
            available = minimum;
        }

        available
    }
}

/// Adjust cell size evenly, including altering its children. This function
/// expects the change to have already been bounded to the space available.
pub unsafe fn layout_resize_adjust(
    w: *mut window,
    lc: *mut layout_cell,
    type_: layout_type,
    mut change: i32,
) {
    unsafe {
        // Adjust the cell size
        if type_ == layout_type::LAYOUT_LEFTRIGHT {
            (*lc).sx = ((*lc).sx as i32 + change) as u32;
        } else {
            (*lc).sy = ((*lc).sy as i32 + change) as u32;
        }

        // If this is a leaf cell, that is all that is necessary
        if (*lc).type_ == layout_type::LAYOUT_WINDOWPANE {
            return;
        }

        // Child cell runs in a different direction
        if (*lc).type_ != type_ {
            for &lcchild in &lc_children(w as *const _ as *mut window, lc) {
                layout_resize_adjust(w, lcchild, type_, change);
            }
            return;
        }

        // Child cell runs in the same direction. Adjust each child equally
        // until no further change is possible
        while change != 0 {
            for &lcchild in &lc_children(w as *const _ as *mut window, lc) {
                if change == 0 {
                    break;
                }
                if change > 0 {
                    layout_resize_adjust(w, lcchild, type_, 1);
                    change -= 1;
                    continue;
                }
                if layout_resize_check(&*w, lcchild, type_) > 0 {
                    layout_resize_adjust(w, lcchild, type_, -1);
                    change += 1;
                }
            }
        }
    }
}

/// Destroy a cell and redistribute the space.
pub unsafe fn layout_destroy_cell(
    w: *mut window,
    lc: *mut layout_cell,
    lcroot: *mut *mut layout_cell,
) {
    unsafe {
        let lcparent = lc_parent(w, lc);

        // If no parent, this is the last pane so window close is imminent and
        // there is no need to resize anything.
        if lcparent.is_null() {
            layout_free_cell(w, lc);
            *lcroot = std::ptr::null_mut();
            return;
        }

        // Merge the space into the next cell, or the previous one for the
        // last cell (3.8's layout_cell_get_neighbour: every cell is tiled
        // until floating panes come, ENG-152).
        let mut lcother = layout_next_sibling(w, lc);
        if lcother.is_null() {
            lcother = layout_prev_sibling(w, lc);
        }

        if !lcother.is_null() {
            if (*lcparent).type_ == layout_type::LAYOUT_LEFTRIGHT {
                layout_resize_adjust(w, lcother, (*lcparent).type_, (*lc).sx as i32 + 1);
            } else {
                layout_resize_adjust(w, lcother, (*lcparent).type_, (*lc).sy as i32 + 1);
            }
        }

        // Remove this from the parent's list
        (*lcparent).cells.retain(|&id| lc_ptr(w, id) != lc);
        layout_free_cell(w, lc);

        // If the parent now has one cell, remove the parent from the tree and
        // replace it by that cell
        let lc = (*lcparent).cells.first().copied().map_or(null_mut(), |id| lc_ptr(w as *const _ as *mut window, id));
        if layout_next_sibling(w, lc).is_null() {
            (*lcparent).cells.retain(|&id| lc_ptr(w, id) != lc);

            (*lc).parent = (*lcparent).parent;
            if (*lc).parent.is_none() {
                (*lc).xoff = 0;
                (*lc).yoff = 0;
                *lcroot = lc;
            } else {
                let pos = (*lc_parent(w, lc)).cells.iter().position(|&id| lc_ptr(w, id) == lcparent).unwrap();
                (&mut (*lc_parent(w, lc)).cells)[pos] = lc_id(w, lc);
            }

            layout_free_cell(w, lcparent);
        }
    }
}

pub unsafe fn layout_init(w: *mut window, wp: *mut window_pane) {
    unsafe {
        let (_lc_id, lc) = layout_create_cell_in(w, std::ptr::null_mut());
        window_set_layout_root(w, lc);
        layout_set_size(lc, (*w).sx, (*w).sy, 0, 0);
        layout_make_leaf(lc, wp);
        layout_fix_panes(&*w, std::ptr::null_mut());
    }
}

pub unsafe fn layout_free(w: *mut window) {
    unsafe {
        layout_free_cell(w, window_layout_root(w));
    }
}

/// Resize the entire layout after window resize.
pub unsafe fn layout_resize(w: *mut window, sx: c_uint, sy: c_uint) {
    unsafe {
        let lc = window_layout_root(w);

        // Adjust horizontally. Do not attempt to reduce the layout lower than
        // the minimum (more than the amount returned by layout_resize_check).
        //
        // This can mean that the window size is smaller than the total layout
        // size: redrawing this is handled at a higher level, but it does leave
        // a problem with growing the window size here: if the current size is
        // < the minimum, growing proportionately by adding to each pane is
        // wrong as it would keep the layout size larger than the window size.
        // Instead, spread the difference between the minimum and the new size
        // out proportionately - this should leave the layout fitting the new
        // window size.
        let mut xchange = sx as c_int - (*lc).sx as c_int;
        let xlimit = layout_resize_check(&*w, lc, layout_type::LAYOUT_LEFTRIGHT) as i32;
        if xchange < 0 && xchange < -xlimit {
            xchange = -xlimit;
        }
        if xlimit == 0 {
            if sx <= (*lc).sx {
                // lc->sx is minimum possible
                xchange = 0;
            } else {
                xchange = sx as c_int - (*lc).sx as c_int;
            }
        }
        if xchange != 0 {
            layout_resize_adjust(w, lc, layout_type::LAYOUT_LEFTRIGHT, xchange);
        }

        // Adjust vertically in a similar fashion.
        let mut ychange = sy as c_int - (*lc).sy as c_int;
        let ylimit = layout_resize_check(&*w, lc, layout_type::LAYOUT_TOPBOTTOM) as i32;
        if ychange < 0 && ychange < -ylimit {
            ychange = -ylimit;
        }
        if ylimit == 0 {
            if sy <= (*lc).sy {
                // lc->sy is minimum possible
                ychange = 0;
            } else {
                ychange = sy as c_int - (*lc).sy as c_int;
            }
        }
        if ychange != 0 {
            layout_resize_adjust(w, lc, layout_type::LAYOUT_TOPBOTTOM, ychange);
        }

        // Fix cell offsets.
        layout_fix_offsets(&*w);
        layout_fix_panes(&*w, std::ptr::null_mut());
    }
}

/// Resize a pane to an absolute size.
pub unsafe fn layout_resize_pane_to(wp: *mut window_pane, type_: layout_type, new_size: u32) {
    unsafe {
        let w = window_pane_window(wp);
        let mut lc = pane_layout_cell(wp);
        let mut lcparent;

        // Find next parent of the same type
        lcparent = lc_parent(w, lc);
        while !lcparent.is_null() && (*lcparent).type_ != type_ {
            lc = lcparent;
            lcparent = lc_parent(w, lc);
        }
        if lcparent.is_null() {
            return;
        }

        // Work out the size adjustment
        let size = if type_ == layout_type::LAYOUT_LEFTRIGHT {
            (*lc).sx
        } else {
            (*lc).sy
        };

        let change = if lc == (*lcparent).cells.last().copied().map_or(null_mut(), |id| lc_ptr(w as *const _ as *mut window, id)) {
            size as i32 - new_size as i32
        } else {
            new_size as i32 - size as i32
        };

        // Resize the pane
        layout_resize_pane(wp, type_, change, 1);
    }
}

pub unsafe fn layout_resize_layout(
    w: *mut window,
    lc: *mut layout_cell,
    type_: layout_type,
    change: c_int,
    opposite: c_int,
) {
    unsafe {
        let mut needed = change;
        let mut size;

        // Grow or shrink the cell
        while needed != 0 {
            if change > 0 {
                size = layout_resize_pane_grow(w, lc, type_, needed, opposite);
                needed -= size;
            } else {
                size = layout_resize_pane_shrink(w, lc, type_, needed);
                needed += size;
            }

            if size == 0 {
                // no more change possible
                break;
            }
        }

        // Fix cell offsets
        layout_fix_offsets(&*w);
        layout_fix_panes(&*w, null_mut());
        events_fire_window("window-layout-changed", w);
    }
}

pub unsafe fn layout_resize_pane(
    wp: *mut window_pane,
    type_: layout_type,
    change: c_int,
    opposite: c_int,
) {
    unsafe {
        let w = window_pane_window(wp);
        let mut lc = pane_layout_cell(wp);
        let mut lcparent;

        // Find next parent of the same type
        lcparent = lc_parent(w, lc);
        while !lcparent.is_null() && (*lcparent).type_ != type_ {
            lc = lcparent;
            lcparent = lc_parent(w, lc);
        }
        if lcparent.is_null() {
            return;
        }

        // If this is the last cell, move back one
        if lc == (*lcparent).cells.last().copied().map_or(null_mut(), |id| lc_ptr(w as *const _ as *mut window, id)) {
            lc = layout_prev_sibling(w, lc);
        }

        layout_resize_layout(window_pane_window(wp), lc, type_, change, opposite);
    }
}

/// Helper function to grow pane.
pub unsafe fn layout_resize_pane_grow(
    w: *mut window,
    lc: *mut layout_cell,
    type_: layout_type,
    needed: c_int,
    opposite: c_int,
) -> c_int {
    unsafe {
        let mut size: u32 = 0;

        // Growing. Always add to the current cell
        let lcadd = lc;

        // Look towards the tail for a suitable cell for reduction
        let mut lcremove = layout_next_sibling(w, lc);
        while !lcremove.is_null() {
            size = layout_resize_check(&*w, lcremove, type_);
            if size > 0 {
                break;
            }
            lcremove = layout_next_sibling(w, lcremove);
        }

        // If none found, look towards the head
        if opposite != 0 && lcremove.is_null() {
            lcremove = layout_prev_sibling(w, lc);
            while !lcremove.is_null() {
                size = layout_resize_check(&*w, lcremove, type_);
                if size > 0 {
                    break;
                }
                lcremove = layout_prev_sibling(w, lcremove);
            }
        }
        if lcremove.is_null() {
            return 0;
        }

        // Change the cells
        if size > needed as u32 {
            size = needed as u32;
        }
        layout_resize_adjust(w, lcadd, type_, size as c_int);
        layout_resize_adjust(w, lcremove, type_, -(size as c_int));
        size as c_int
    }
}

/// Helper function to shrink pane.
pub unsafe fn layout_resize_pane_shrink(
    w: *mut window,
    lc: *mut layout_cell,
    type_: layout_type,
    needed: c_int,
) -> c_int {
    unsafe {
        let mut size: u32;

        // Shrinking. Find cell to remove from by walking towards head
        let mut lcremove = lc;
        loop {
            size = layout_resize_check(&*w, lcremove, type_);
            if size != 0 {
                break;
            }
            lcremove = layout_prev_sibling(w, lcremove);
            if lcremove.is_null() {
                break;
            }
        }
        if lcremove.is_null() {
            return 0;
        }

        // And add onto the next cell (from the original cell)
        let lcadd = layout_next_sibling(w, lc);
        if lcadd.is_null() {
            return 0;
        }

        // Change the cells. needed is below 0 and may be INT_MIN
        // (resize-pane -U-2147483648), which C's (u_int)-needed turns
        // into 2^31.
        debug_assert!(needed < 0);
        if size > needed.unsigned_abs() {
            size = needed.unsigned_abs();
        }
        layout_resize_adjust(w, lcadd, type_, size as c_int);
        layout_resize_adjust(w, lcremove, type_, -(size as c_int));
        size as c_int
    }
}

/// Assign window pane to newly split cell.
pub unsafe fn layout_assign_pane(lc: *mut layout_cell, wp: *mut window_pane, do_not_resize: c_int) {
    unsafe {
        layout_make_leaf(lc, wp);
        if do_not_resize != 0 {
            layout_fix_panes(&*window_pane_window(wp), wp);
        } else {
            layout_fix_panes(&*window_pane_window(wp), null_mut());
        }
    }
}

/// Calculate the new pane size for resized parent.
pub unsafe fn layout_new_pane_size(
    w: *mut window,
    previous: u32,
    lc: *mut layout_cell,
    type_: layout_type,
    size: u32,
    count_left: u32,
    size_left: u32,
) -> u32 {
    unsafe {
        // If this is the last cell, it can take all of the remaining size.
        if count_left == 1 {
            return size_left;
        }

        // How much is available in this parent?
        let available: u32 = layout_resize_check(&*w, lc, type_);

        // Work out the minimum size of this cell and the new size
        // proportionate to the previous size.
        let mut min: u32 = (PANE_MINIMUM + 1) * (count_left - 1);
        let mut new_size: u32 = if type_ == layout_type::LAYOUT_LEFTRIGHT {
            if (*lc).sx.wrapping_sub(available) > min {
                min = (*lc).sx.wrapping_sub(available);
            }
            ((*lc).sx * size) / previous
        } else {
            if (*lc).sy.wrapping_sub(available) > min {
                min = (*lc).sy.wrapping_sub(available);
            }
            ((*lc).sy * size) / previous
        };

        // Check against the maximum and minimum size.
        let max: u32 = size_left.wrapping_sub(min);
        if new_size > max {
            new_size = max;
        }
        if new_size < PANE_MINIMUM {
            new_size = PANE_MINIMUM;
        }
        new_size
    }
}

/// Check if the cell and all its children can be resized to a specific size.
pub unsafe fn layout_set_size_check(
    w: *mut window,
    lc: *mut layout_cell,
    type_: layout_type,
    size: c_int,
) -> bool {
    unsafe {
        let mut new_size: u32;
        let mut available: u32;
        let previous: u32;
        let mut idx: u32;

        // Cells with no children must just be bigger than minimum
        if (*lc).type_ == layout_type::LAYOUT_WINDOWPANE {
            return size >= PANE_MINIMUM as i32;
        }
        available = size as u32;

        // Count number of children
        let count: u32 = (*lc).cells.len() as u32;

        // Check new size will work for each child
        if (*lc).type_ == type_ {
            if available < (count * 2) - 1 {
                return false;
            }

            if type_ == layout_type::LAYOUT_LEFTRIGHT {
                previous = (*lc).sx;
            } else {
                previous = (*lc).sy;
            }

            idx = 0;
            for &lcchild in &lc_children(w as *const _ as *mut window, lc) {
                new_size = layout_new_pane_size(
                    w,
                    previous,
                    lcchild,
                    type_,
                    size as u32,
                    count - idx,
                    available,
                );
                if idx == count - 1 {
                    if new_size > available {
                        return false;
                    }
                    available -= new_size;
                } else {
                    if new_size + 1 > available {
                        return false;
                    }
                    available -= new_size + 1;
                }
                if !layout_set_size_check(w, lcchild, type_, new_size as i32) {
                    return false;
                }
                idx += 1;
            }
        } else {
            for &lcchild in &lc_children(w as *const _ as *mut window, lc) {
                if (*lcchild).type_ == layout_type::LAYOUT_WINDOWPANE {
                    continue;
                }
                if !layout_set_size_check(w, lcchild, type_, size) {
                    return false;
                }
            }
        }

        true
    }
}

// unsafe extern "C" { pub fn layout_resize_child_cells(w: *mut window, lc: *mut layout_cell); }
/// Resize all child cells to fit within the current cell.
pub unsafe fn layout_resize_child_cells(w: *mut window, lc: *mut layout_cell) {
    unsafe {
        if (*lc).type_ == layout_type::LAYOUT_WINDOWPANE {
            return;
        }

        // What is the current size used?
        let mut count: u32 = 0;
        let mut previous: u32 = 0;
        for &lcchild in &lc_children(w as *const _ as *mut window, lc) {
            count += 1;
            if (*lc).type_ == layout_type::LAYOUT_LEFTRIGHT {
                previous += (*lcchild).sx;
            } else if (*lc).type_ == layout_type::LAYOUT_TOPBOTTOM {
                previous += (*lcchild).sy;
            }
        }
        previous += count - 1;

        // And how much is available?
        let mut available: u32 = 0;
        if (*lc).type_ == layout_type::LAYOUT_LEFTRIGHT {
            available = (*lc).sx;
        } else if (*lc).type_ == layout_type::LAYOUT_TOPBOTTOM {
            available = (*lc).sy;
        }

        // Resize children into the new size.
        for (idx, &lcchild) in lc_children(w as *const _ as *mut window, lc).iter().enumerate() {
            if (*lc).type_ == layout_type::LAYOUT_TOPBOTTOM {
                (*lcchild).sx = (*lc).sx;
                (*lcchild).xoff = (*lc).xoff;
            } else {
                (*lcchild).sx = layout_new_pane_size(
                    w,
                    previous,
                    lcchild,
                    (*lc).type_,
                    (*lc).sx,
                    count - idx as u32,
                    available,
                );
                available = available.wrapping_sub((*lcchild).sx + 1);
            }
            if (*lc).type_ == layout_type::LAYOUT_LEFTRIGHT {
                (*lcchild).sy = (*lc).sy;
            } else {
                (*lcchild).sy = layout_new_pane_size(
                    w,
                    previous,
                    lcchild,
                    (*lc).type_,
                    (*lc).sy,
                    count - idx as u32,
                    available,
                );
                available = available.wrapping_sub((*lcchild).sy + 1);
            }
            layout_resize_child_cells(w, lcchild);
        }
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
pub unsafe fn layout_get_tiled_cell(
    item: *mut cmdq_item,
    size: Option<&TiledSize>,
    w: *mut window,
    wp: *mut window_pane,
    type_: layout_type,
    flags: spawn_flags,
) -> Result<NonNull<layout_cell>, String> {
    unsafe {
        let (pane, whole) = match type_ {
            layout_type::LAYOUT_TOPBOTTOM => ((*wp).sy, (*w).sy),
            _ => ((*wp).sx, (*w).sx),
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
        NonNull::new(layout_split_pane(wp, type_, size, flags)).ok_or_else(|| "no space for a new pane".to_string())
    }
}

/// Split a pane into two. size is a hint, or -1 for default half/half
/// split. This must be followed by `layout_assign_pane` before much else happens!
pub unsafe fn layout_split_pane(
    wp: *mut window_pane,
    type_: layout_type,
    size: i32,
    flags: spawn_flags,
) -> *mut layout_cell {
    unsafe {
        let minimum: u32;
        let mut resize_first: u32 = 0;
        let full_size = flags.intersects(SPAWN_FULLSIZE);
        let w = window_pane_window(wp);

        // If full_size is specified, add a new cell at the top of the window
        // layout. Otherwise, split the cell for the current pane.
        let lc: *mut layout_cell = if full_size {
            window_layout_root(window_pane_window(wp))
        } else {
            pane_layout_cell(wp)
        };
        let status = pane_status::try_from(options_get_number_(
            (*window_pane_window(wp)).options,
            "pane-border-status",
        ) as i32)
        .unwrap();

        // Copy the old cell size
        let sx = (*lc).sx;
        let sy = (*lc).sy;
        let xoff = (*lc).xoff;
        let yoff = (*lc).yoff;

        // Check there is enough space for the two new panes
        match type_ {
            layout_type::LAYOUT_LEFTRIGHT => {
                if sx < PANE_MINIMUM * 2 + 1 {
                    return null_mut();
                }
            }
            layout_type::LAYOUT_TOPBOTTOM => {
                if layout_add_horizontal_border(window_pane_window(wp), window_layout_root(window_pane_window(wp)), lc, status) {
                    minimum = PANE_MINIMUM * 2 + 2;
                } else {
                    minimum = PANE_MINIMUM * 2 + 1;
                }
                if sy < minimum {
                    return null_mut();
                }
            }
            _ => fatalx("bad layout type"),
        }

        // Calculate new cell sizes. size is the target size or -1 for middle
        // split, size1 is the size of the top/left and size2 the bottom/right.
        let saved_size = if type_ == layout_type::LAYOUT_LEFTRIGHT {
            sx
        } else {
            sy
        };

        let mut size2 = if size < 0 {
            saved_size.div_ceil(2) - 1
        } else if flags.intersects(SPAWN_BEFORE) {
            saved_size - size as u32 - 1
        } else {
            size as u32
        };

        if size2 < PANE_MINIMUM {
            size2 = PANE_MINIMUM;
        } else if size2 > saved_size - 2 {
            size2 = saved_size - 2;
        }
        let size1 = saved_size - 1 - size2;

        // Which size are we using?
        let new_size = if flags.intersects(SPAWN_BEFORE) {
            size2
        } else {
            size1
        };

        // Confirm there is enough space for full size pane.
        if full_size && !layout_set_size_check(window_pane_window(wp), lc, type_, new_size as i32) {
            return null_mut();
        }

        let lcparent: *mut layout_cell;
        let lcnew: *mut layout_cell;

        if (*lc).parent.is_some() && (*lc_parent(w, lc)).type_ == type_ {
            // If the parent exists and is of the same type as the split,
            // create a new cell and insert it after this one.
            lcparent = lc_parent(w, lc);
            lcnew = layout_create_cell_in(w, lcparent).1;
            if flags.intersects(SPAWN_BEFORE) {
                let pos = (*lcparent).cells.iter().position(|&id| lc_ptr(w, id) == lc).unwrap();
                (*lcparent).cells.insert(pos, lc_id(w, lcnew));
            } else {
                let pos = (*lcparent).cells.iter().position(|&id| lc_ptr(w, id) == lc).unwrap();
                (*lcparent).cells.insert(pos + 1, lc_id(w, lcnew));
            }
        } else if full_size && (*lc).parent.is_none() && (*lc).type_ == type_ {
            // If the new full size pane is the same type as the root
            // split, insert the new pane under the existing root cell
            // instead of creating a new root cell. The existing layout
            // must be resized before inserting the new cell.
            if (*lc).type_ == layout_type::LAYOUT_LEFTRIGHT {
                (*lc).sx = new_size;
                layout_resize_child_cells(window_pane_window(wp), lc);
                (*lc).sx = saved_size;
            } else if (*lc).type_ == layout_type::LAYOUT_TOPBOTTOM {
                (*lc).sy = new_size;
                layout_resize_child_cells(window_pane_window(wp), lc);
                (*lc).sy = saved_size;
            }
            resize_first = 1;

            // Create the new cell.
            lcnew = layout_create_cell_in(w, lc).1;
            let size = saved_size - 1 - new_size;
            if (*lc).type_ == layout_type::LAYOUT_LEFTRIGHT {
                layout_set_size(lcnew, size, sy, 0, 0);
            } else if (*lc).type_ == layout_type::LAYOUT_TOPBOTTOM {
                layout_set_size(lcnew, sx, size, 0, 0);
            }
            if flags.intersects(SPAWN_BEFORE) {
                (*lc).cells.insert(0, lc_id(w, lcnew));
            } else {
                (*lc).cells.push(lc_id(w, lcnew));
            }
        } else {
            // Otherwise create a new parent and insert it.

            // Create and insert the replacement parent.
            lcparent = layout_create_cell_in(w, lc_parent(w, lc)).1;
            layout_make_node(lcparent, type_);
            layout_set_size(lcparent, sx, sy, xoff, yoff);
            if (*lc).parent.is_none() {
                window_set_layout_root(w, lcparent);
            } else {
                let pos = (*lc_parent(w, lc)).cells.iter().position(|&id| lc_ptr(w, id) == lc).unwrap();
                (&mut (*lc_parent(w, lc)).cells)[pos] = lc_id(w, lcparent);
            }

            // Insert the old cell.
            (*lc).parent = (*w).layout.id_of_ptr(lcparent);
            (*lcparent).cells.insert(0, lc_id(w, lc));

            // Create the new child cell.
            lcnew = layout_create_cell_in(w, lcparent).1;
            if flags.intersects(SPAWN_BEFORE) {
                (*lcparent).cells.insert(0, lc_id(w, lcnew));
            } else {
                (*lcparent).cells.push(lc_id(w, lcnew));
            }
        }

        let (lc1, lc2) = if flags.intersects(SPAWN_BEFORE) {
            (lcnew, lc)
        } else {
            (lc, lcnew)
        };

        // Set new cell sizes. size1 is the size of the top/left and size2 the
        // bottom/right.
        if resize_first == 0 && type_ == layout_type::LAYOUT_LEFTRIGHT {
            layout_set_size(lc1, size1, sy, xoff, yoff);
            layout_set_size(lc2, size2, sy, xoff + (*lc1).sx + 1, yoff);
        } else if resize_first == 0 && type_ == layout_type::LAYOUT_TOPBOTTOM {
            layout_set_size(lc1, sx, size1, xoff, yoff);
            layout_set_size(lc2, sx, size2, xoff, yoff + (*lc1).sy + 1);
        }

        if full_size {
            if resize_first == 0 {
                layout_resize_child_cells(window_pane_window(wp), lc);
            }
            layout_fix_offsets(&*window_pane_window(wp));
        } else {
            layout_make_leaf(lc, wp);
        }

        lcnew
    }
}

/// Destroy the cell associated with a pane.
pub unsafe fn layout_close_pane(wp: *mut window_pane) {
    unsafe {
        let w = window_pane_window(wp);

        // Remove the cell
        // Bridge: layout_destroy_cell mutates `*lcroot`. After step 5
        // flips window.layout_root to live inside the arena, we can't
        // pass &raw mut to it directly. Instead, route through a local
        // and propagate any change back via the accessor.
        let mut lcroot = window_layout_root(w);
        layout_destroy_cell(w, pane_layout_cell(wp), &raw mut lcroot);
        window_set_layout_root(w, lcroot);

        // Fix pane offsets and sizes
        if !window_layout_root(w).is_null() {
            layout_fix_offsets(&*w);
            layout_fix_panes(&*w, null_mut());
        }
        events_fire_window("window-layout-changed", w);
    }
}

/// Spreads the panes directly in a parent cell evenly, the first ones
/// taking what cannot be shared. Returns 1 when a size changed.
///
/// As in 3.8, only cells that are panes count and change: a cell that
/// holds other cells keeps its size (3.8's `layout_cell_is_tiled` is false
/// for it, which looks unintended and is on the upstream report list).
pub unsafe fn layout_spread_cell(w: *mut window, parent: *mut layout_cell) -> c_int {
    unsafe {
        let is_pane = |lc: *mut layout_cell| (*lc).type_ == layout_type::LAYOUT_WINDOWPANE;
        let number = lc_children(w, parent).into_iter().filter(|&lc| is_pane(lc)).count() as u32;
        if number <= 1 {
            return 0;
        }

        let status: pane_status = (options_get_number_((*w).options, "pane-border-status") as i32)
            .try_into()
            .unwrap();

        // Calculate available size
        let size = match (*parent).type_ {
            layout_type::LAYOUT_LEFTRIGHT => (*parent).sx,
            layout_type::LAYOUT_TOPBOTTOM => {
                if layout_add_horizontal_border(w, window_layout_root(w), parent, status) {
                    (*parent).sy - 1
                } else {
                    (*parent).sy
                }
            }
            _ => return 0,
        };

        if size < number - 1 {
            return 0;
        }

        let each = (size - (number - 1)) / number;
        if each == 0 {
            return 0;
        }

        // What is left after every cell has each: one more for the first
        // cells until it is used up, as 3.8 does (3.5a gave it all to the
        // last cell).
        let mut remainder = size + 1 - number * (each + 1);

        let mut changed = 0;
        for &lc in &lc_children(w, parent) {
            if !is_pane(lc) {
                continue;
            }
            let extra = if remainder > 0 {
                remainder -= 1;
                1
            } else {
                0
            };
            let change = match (*parent).type_ {
                layout_type::LAYOUT_LEFTRIGHT => {
                    let change = (each + extra) as i32 - (*lc).sx as i32;
                    layout_resize_adjust(w, lc, layout_type::LAYOUT_LEFTRIGHT, change);
                    change
                }
                layout_type::LAYOUT_TOPBOTTOM => {
                    let this = if layout_add_horizontal_border(w, window_layout_root(w), lc, status) {
                        each + 1
                    } else {
                        each
                    } + extra;
                    let change = this as i32 - (*lc).sy as i32;
                    layout_resize_adjust(w, lc, layout_type::LAYOUT_TOPBOTTOM, change);
                    change
                }
                _ => 0,
            };

            if change != 0 {
                changed = 1;
            }
        }

        changed
    }
}

/// Spread out a pane and its parent cells
pub unsafe fn layout_spread_out(wp: *mut window_pane) {
    unsafe {
        let w = window_pane_window(wp);
        let mut parent = pane_layout_cell(wp);
        if parent.is_null() {
            return;
        }
        parent = lc_parent(w, parent);
        if parent.is_null() {
            return;
        }
        while !parent.is_null() {
            if layout_spread_cell(w, parent) != 0 {
                layout_fix_offsets(&*w);
                layout_fix_panes(&*w, null_mut());
                break;
            }
            parent = lc_parent(w, parent);
        }
    }
}
