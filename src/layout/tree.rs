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

//! A window's layout as a safe value: 3.8's layout.c.
//!
//! A layout is a tree of cells. A cell is either a pane (a leaf) or a
//! node that splits its space left to right or top to bottom between
//! its children, with one column or line of border between neighbours.
//! [`Layout`] holds the cells of one window by [`LayoutCellId`], the
//! root, the cell of each pane, and while the window is zoomed the tree
//! and the cells it had before.
//!
//! Its methods are layout.c's functions under the same names, without
//! the window. What they need from the window comes in as parameters:
//! the window's size, the panes in list order and the value of
//! pane-border-status (a `pane_status`). They never reach outside the
//! layout. What the window has to do afterwards comes back as
//! [`LayoutEvent`] values, in C's order, which the adapter in
//! `src/layout.rs` carries out: set the panes' sizes from their cells,
//! resize the window, fire window-layout-changed, redraw.
//!
//! Cell IDs are never reused, so an ID kept across a change finds
//! nothing once its cell is gone, where C would read freed memory.
//!
//! A floating pane's cell is a leaf flagged `floating`, a sibling of the
//! cell of the pane it was made from. It takes no space from the tiled
//! cells: the walks that share space out skip every cell that is not
//! tiled and holds no tiled cell, as 3.8's layout.c does.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use crate::{PANE_MAXIMUM, PANE_MINIMUM, PaneId, layout_type, pane_status};

/// A cell of a [`Layout`]. IDs are given out by one layout and are
/// never reused, a cell that is gone is not found.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct LayoutCellId(u64);

/// A size and an offset (3.8's `struct layout_geometry`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub sx: u32,
    pub sy: u32,
    pub xoff: i32,
    pub yoff: i32,
}

impl Geometry {
    /// Nothing set yet (`layout_geometry_init`).
    pub const UNSET: Self = Self { sx: u32::MAX, sy: u32::MAX, xoff: i32::MAX, yoff: i32::MAX };
}

/// One cell: a pane or a node with children.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    /// A pane (`LAYOUT_WINDOWPANE`) or the direction a node splits in.
    pub type_: layout_type,
    /// The node this cell is in, `None` for a root.
    pub parent: Option<LayoutCellId>,
    pub sx: u32,
    pub sy: u32,
    /// The offsets, which a floating pane's may be left of or above the
    /// window (`int` in 3.8).
    pub xoff: i32,
    pub yoff: i32,
    /// The pane of a leaf. A new leaf has none until a pane is assigned.
    pub pane: Option<PaneId>,
    /// A node's children in order (left to right or top to bottom).
    pub cells: Vec<LayoutCellId>,
    /// The cell of a floating pane (3.8's `LAYOUT_CELL_FLOATING`).
    pub floating: bool,
    /// Where a floating pane was while it is tiled (C's `fg`).
    pub fg: Geometry,
}

/// What the window has to do after a change of its layout, in the order
/// the events come.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LayoutEvent {
    /// Set the offsets and sizes of the panes from their cells, all but
    /// `skip` (`layout_fix_panes`).
    FixPanes { skip: Option<PaneId> },
    /// Resize the window to this size (`window_resize`).
    WindowSize { sx: u32, sy: u32 },
    /// Work the sizes of all windows out again (`recalculate_sizes`).
    RecalculateSizes,
    /// Fire window-layout-changed.
    Changed,
    /// Redraw the window.
    Redraw,
}

/// The layout of one window. See the module documentation.
#[derive(Debug, Default)]
pub struct Layout {
    cells: BTreeMap<LayoutCellId, Cell>,
    /// The ID the next cell gets.
    next: u64,
    root: Option<LayoutCellId>,
    /// Each pane's cell in the tree under `root` (C's wp->layout_cell).
    panes: BTreeMap<PaneId, LayoutCellId>,
    /// The root while the window is zoomed (C's `saved_layout_root`).
    saved_root: Option<LayoutCellId>,
    /// Each pane's cell in the tree under `saved_root` while zoomed
    /// (C's wp->saved_layout_cell).
    saved_panes: BTreeMap<PaneId, LayoutCellId>,
}

impl Layout {
    /// An empty layout, with no root.
    pub fn new() -> Self {
        Self::default()
    }

    /// The root of the layout, `None` before the first pane and after
    /// the last one is closed.
    pub fn root(&self) -> Option<LayoutCellId> {
        self.root
    }

    /// The root the layout had before the window was zoomed.
    pub fn saved_root(&self) -> Option<LayoutCellId> {
        self.saved_root
    }

    /// A cell, if it still exists.
    pub fn cell(&self, id: LayoutCellId) -> Option<&Cell> {
        self.cells.get(&id)
    }

    /// The cell of a pane in the tree under the root. A pane has none
    /// while another pane of a zoomed window fills it.
    pub fn pane_cell(&self, pane: PaneId) -> Option<LayoutCellId> {
        self.panes.get(&pane).copied()
    }

    /// The cell a pane had before the window was zoomed.
    pub fn saved_pane_cell(&self, pane: PaneId) -> Option<LayoutCellId> {
        self.saved_panes.get(&pane).copied()
    }

    fn c(&self, id: LayoutCellId) -> &Cell {
        match self.cells.get(&id) {
            Some(cell) => cell,
            None => panic!("layout cell {id:?} is gone"),
        }
    }

    fn cm(&mut self, id: LayoutCellId) -> &mut Cell {
        match self.cells.get_mut(&id) {
            Some(cell) => cell,
            None => panic!("layout cell {id:?} is gone"),
        }
    }

    /// A copy of a node's children, for walks that change the cells.
    fn children(&self, id: LayoutCellId) -> Vec<LayoutCellId> {
        self.c(id).cells.clone()
    }

    fn parent(&self, id: LayoutCellId) -> Option<LayoutCellId> {
        self.c(id).parent
    }

    /// A new leaf without a pane or a size, in `parent` (which does not
    /// list it yet) (`layout_create_cell`).
    pub fn create_cell(&mut self, parent: Option<LayoutCellId>) -> LayoutCellId {
        let id = LayoutCellId(self.next);
        self.next += 1;
        self.cells.insert(
            id,
            Cell {
                type_: layout_type::LAYOUT_WINDOWPANE,
                parent,
                sx: u32::MAX,
                sy: u32::MAX,
                xoff: i32::MAX,
                yoff: i32::MAX,
                pane: None,
                cells: Vec::new(),
                floating: false,
                fg: Geometry::UNSET,
            },
        );
        id
    }

    /// Takes a pane off the cell it is in, in the tree under the root
    /// and in the saved one.
    fn unlink_pane(&mut self, id: LayoutCellId) {
        if let Some(pane) = self.c(id).pane {
            if self.panes.get(&pane) == Some(&id) {
                self.panes.remove(&pane);
            }
            if self.saved_panes.get(&pane) == Some(&id) {
                self.saved_panes.remove(&pane);
            }
        }
    }

    /// Makes `id` the root.
    pub(super) fn set_root_id(&mut self, id: LayoutCellId) {
        self.root = Some(id);
    }

    /// Adds `child` at the end of node `parent`'s children.
    pub(super) fn push_child(&mut self, parent: LayoutCellId, child: LayoutCellId) {
        debug_assert_eq!(self.c(child).parent, Some(parent));
        self.cm(parent).cells.push(child);
    }

    /// Removes a cell and everything under it (`layout_free_cell`). The
    /// panes in it are left without a cell. The cell is not taken out of
    /// its parent's list.
    pub fn free_cell(&mut self, id: LayoutCellId) {
        for child in self.children(id) {
            self.free_cell(child);
        }
        self.unlink_pane(id);
        self.cells.remove(&id);
    }

    /// Removes the tree under the root (`layout_free`).
    pub fn free(&mut self) {
        if let Some(root) = self.root.take() {
            self.free_cell(root);
        }
    }

    /// Lines describing the tree under `id` for the log
    /// (`layout_print_cell`), one per cell, children indented.
    pub fn describe(&self, id: LayoutCellId) -> Vec<String> {
        let mut lines = Vec::new();
        self.describe1(id, 0, &mut lines);
        lines
    }

    fn describe1(&self, id: LayoutCellId, n: usize, lines: &mut Vec<String>) {
        let lc = self.c(id);
        let type_ = match lc.type_ {
            layout_type::LAYOUT_LEFTRIGHT => "LEFTRIGHT",
            layout_type::LAYOUT_TOPBOTTOM => "TOPBOTTOM",
            layout_type::LAYOUT_WINDOWPANE => "WINDOWPANE",
        };
        let pane = lc.pane.map_or_else(|| "none".to_string(), |p| format!("%{}", p.0));
        lines.push(format!(
            "{:indent$}{id:?} type {type_} [parent {:?}] {pane} [{},{} {}x{}]{}",
            "",
            lc.parent,
            lc.xoff,
            lc.yoff,
            lc.sx,
            lc.sy,
            if lc.floating { " floating" } else { "" },
            indent = n * 2
        ));
        for child in &lc.cells {
            self.describe1(*child, n + 1, lines);
        }
    }

    /// The child of `id` with the border at `x`, `y` on its right or
    /// below it, looking into the cell that holds the point
    /// (`layout_search_by_border`).
    pub fn search_by_border(&self, id: LayoutCellId, x: u32, y: u32) -> Option<LayoutCellId> {
        let lc = self.c(id);
        let (x, y) = (x as i32, y as i32);
        let mut last: Option<LayoutCellId> = None;
        for &child in &lc.cells {
            let c = self.c(child);
            if x >= c.xoff && x < c.xoff + c.sx as i32 && y >= c.yoff && y < c.yoff + c.sy as i32 {
                // Inside the cell: look in it.
                return self.search_by_border(child, x as u32, y as u32);
            }
            let Some(l) = last else {
                last = Some(child);
                continue;
            };
            let l_cell = self.c(l);
            match lc.type_ {
                layout_type::LAYOUT_LEFTRIGHT => {
                    if x < c.xoff && x >= l_cell.xoff + l_cell.sx as i32 {
                        return Some(l);
                    }
                }
                layout_type::LAYOUT_TOPBOTTOM => {
                    if y < c.yoff && y >= l_cell.yoff + l_cell.sy as i32 {
                        return Some(l);
                    }
                }
                layout_type::LAYOUT_WINDOWPANE => (),
            }
            last = Some(child);
        }
        None
    }

    /// Sets a cell's size and offset (`layout_set_size`).
    pub fn set_size(&mut self, id: LayoutCellId, sx: u32, sy: u32, xoff: i32, yoff: i32) {
        let lc = self.cm(id);
        lc.sx = sx;
        lc.sy = sy;
        lc.xoff = xoff;
        lc.yoff = yoff;
    }

    /// Flags a cell floating or tiled (C's `LAYOUT_CELL_FLOATING`). A
    /// cell leaving the tiled layout gives its space up first with
    /// `remove_tile`, one joining it takes some with `insert_tile`.
    pub fn set_floating(&mut self, id: LayoutCellId, floating: bool) {
        self.cm(id).floating = floating;
    }

    /// Makes a cell the leaf of `pane` (`layout_make_leaf`). Children it
    /// had are removed.
    pub fn make_leaf(&mut self, id: LayoutCellId, pane: PaneId) {
        for child in std::mem::take(&mut self.cm(id).cells) {
            self.free_cell(child);
        }
        self.cm(id).type_ = layout_type::LAYOUT_WINDOWPANE;
        self.give_cell(pane, Some(id));
    }

    /// Makes a cell a node that splits in direction `type_`
    /// (`layout_make_node`). A pane it held is left without a cell.
    pub fn make_node(&mut self, id: LayoutCellId, type_: layout_type) {
        assert!(type_ != layout_type::LAYOUT_WINDOWPANE, "bad layout type");
        for child in std::mem::take(&mut self.cm(id).cells) {
            self.free_cell(child);
        }
        self.unlink_pane(id);
        let lc = self.cm(id);
        lc.type_ = type_;
        lc.pane = None;
    }

    /// Gives `pane` the cell `id` in the tree under the root, or no cell
    /// (C's `wp->layout_cell = lc; lc->wp = wp`). The pane's old cell
    /// and the cell's old pane are let go of, so rotating and swapping
    /// panes, which give every pane a new cell, leave every pane and
    /// cell paired.
    pub fn give_cell(&mut self, pane: PaneId, id: Option<LayoutCellId>) {
        if let Some(old) = self.panes.remove(&pane)
            && let Some(cell) = self.cells.get_mut(&old)
            && cell.pane == Some(pane)
        {
            cell.pane = None;
        }
        let Some(id) = id else {
            return;
        };
        if let Some(other) = self.c(id).pane
            && self.panes.get(&other) == Some(&id)
        {
            self.panes.remove(&other);
        }
        self.cm(id).pane = Some(pane);
        self.panes.insert(pane, id);
    }

    /// Whether a cell is a pane of the tiled layout: a leaf that is not
    /// floating (`layout_cell_is_tiled`). A node is not tiled.
    pub fn is_tiled(&self, id: LayoutCellId) -> bool {
        let lc = self.c(id);
        lc.type_ == layout_type::LAYOUT_WINDOWPANE && !lc.floating
    }

    /// Whether a tiled cell is anywhere under node `id`
    /// (`layout_cell_has_tiled_child`).
    pub fn has_tiled_child(&self, id: LayoutCellId) -> bool {
        let lc = self.c(id);
        lc.type_ != layout_type::LAYOUT_WINDOWPANE
            && lc.cells.iter().any(|&c| self.is_tiled(c) || self.has_tiled_child(c))
    }

    /// Whether a cell takes space in the tiled layout: it is tiled or
    /// holds a tiled cell. The walks that share space skip the others.
    fn takes_space(&self, id: LayoutCellId) -> bool {
        self.is_tiled(id) || self.has_tiled_child(id)
    }

    /// Whether `id` is the first of its siblings that takes space, or a
    /// tiled root (`layout_cell_is_first_tiled`).
    fn is_first_tiled(&self, id: LayoutCellId) -> bool {
        match self.parent(id) {
            None => self.is_tiled(id),
            Some(p) => self.c(p).cells.iter().copied().find(|&c| self.takes_space(c)) == Some(id),
        }
    }

    /// Whether `id` is the last of its siblings that takes space, or a
    /// tiled root (`layout_cell_is_last_tiled`).
    fn is_last_tiled(&self, id: LayoutCellId) -> bool {
        match self.parent(id) {
            None => self.is_tiled(id),
            Some(p) => self.c(p).cells.iter().rev().copied().find(|&c| self.takes_space(c)) == Some(id),
        }
    }

    /// The first tiled cell at or under `id` (`layout_cell_get_first_tiled`).
    #[cfg_attr(not(test), expect(dead_code, reason = "used once panes float (ENG-152)"))]
    fn first_tiled(&self, id: LayoutCellId) -> Option<LayoutCellId> {
        if self.is_tiled(id) {
            return Some(id);
        }
        let lc = self.c(id);
        if lc.type_ == layout_type::LAYOUT_WINDOWPANE {
            return None;
        }
        for &child in &lc.cells {
            if self.is_tiled(child) {
                return Some(child);
            }
            if self.c(child).type_ != layout_type::LAYOUT_WINDOWPANE
                && let Some(found) = self.first_tiled(child)
            {
                return Some(found);
            }
        }
        None
    }

    /// The nearest sibling of `id` that takes space, after it with
    /// `forward` or before it (`layout_cell_get_neighbour_dir`).
    fn neighbour_dir(&self, id: LayoutCellId, forward: bool) -> Option<LayoutCellId> {
        let mut n = id;
        loop {
            n = self.sibling(n, if forward { 1 } else { -1 })?;
            if self.takes_space(n) {
                return Some(n);
            }
        }
    }

    /// The nearest sibling of `id` that takes space, after it unless it
    /// is the last cell (`layout_cell_get_neighbour`). This is the cell
    /// that gets the space of a cell that leaves the tiled layout.
    pub fn neighbour(&self, id: LayoutCellId) -> Option<LayoutCellId> {
        let parent = self.parent(id)?;
        let forward = self.c(parent).cells.last() != Some(&id);
        self.neighbour_dir(id, forward).or_else(|| self.neighbour_dir(id, !forward))
    }

    fn fix_offsets1(&mut self, id: LayoutCellId) {
        let (type_, xoff, yoff) = {
            let lc = self.c(id);
            (lc.type_, lc.xoff, lc.yoff)
        };
        if type_ == layout_type::LAYOUT_LEFTRIGHT {
            let mut x = xoff;
            for child in self.children(id) {
                if !self.takes_space(child) {
                    continue;
                }
                let c = self.cm(child);
                c.xoff = x;
                c.yoff = yoff;
                x += c.sx as i32 + 1;
                if c.type_ != layout_type::LAYOUT_WINDOWPANE {
                    self.fix_offsets1(child);
                }
            }
        } else {
            let mut y = yoff;
            for child in self.children(id) {
                if !self.takes_space(child) {
                    continue;
                }
                let c = self.cm(child);
                c.xoff = xoff;
                c.yoff = y;
                y += c.sy as i32 + 1;
                if c.type_ != layout_type::LAYOUT_WINDOWPANE {
                    self.fix_offsets1(child);
                }
            }
        }
    }

    /// Works the offsets of the cells out from their sizes, the root at
    /// the top left (`layout_fix_offsets`). Floating cells keep theirs.
    pub fn fix_offsets(&mut self) {
        let root = self.root.expect("a layout with a root");
        if self.c(root).floating {
            return;
        }
        let lc = self.cm(root);
        lc.xoff = 0;
        lc.yoff = 0;
        self.fix_offsets1(root);
    }

    /// Whether `id` is at the top of the tree under `root`: no
    /// top-bottom node on the way up has it below another cell
    /// (`layout_cell_is_top`).
    fn is_top(&self, root: LayoutCellId, mut id: LayoutCellId) -> bool {
        while id != root {
            let Some(next) = self.parent(id) else {
                return false;
            };
            if self.c(next).type_ == layout_type::LAYOUT_TOPBOTTOM && !self.is_first_tiled(id) {
                return false;
            }
            id = next;
        }
        true
    }

    /// Whether `id` is at the bottom of the tree under `root`
    /// (`layout_cell_is_bottom`).
    fn is_bottom(&self, root: LayoutCellId, mut id: LayoutCellId) -> bool {
        while id != root {
            let Some(next) = self.parent(id) else {
                return false;
            };
            if self.c(next).type_ == layout_type::LAYOUT_TOPBOTTOM && !self.is_last_tiled(id) {
                return false;
            }
            id = next;
        }
        true
    }

    /// Whether cell `id` of the tree under `root` gives a line to the
    /// pane status line: the top cells when it is at the top, the bottom
    /// cells when it is at the bottom (`layout_add_horizontal_border`).
    /// The root is a parameter because a zoomed window's saved cells
    /// hang under the saved root.
    pub fn add_horizontal_border(&self, root: LayoutCellId, id: LayoutCellId, status: pane_status) -> bool {
        match status {
            pane_status::PANE_STATUS_TOP => self.is_top(root, id),
            pane_status::PANE_STATUS_BOTTOM => self.is_bottom(root, id),
            _ => false,
        }
    }

    /// Where a pane goes and its size, from its cell, with `status` the
    /// pane status line the pane has (`window_pane_get_pane_status)`: the
    /// part of `layout_fix_panes` for one pane. `None` for a pane without
    /// a cell. A floating pane gives no line to the status line here.
    pub fn pane_place(&self, pane: PaneId, status: pane_status) -> Option<(i32, i32, u32, u32)> {
        let id = self.pane_cell(pane)?;
        let lc = self.c(id);
        let root = self.root.expect("a layout with a root");
        if !lc.floating && self.add_horizontal_border(root, id, status) {
            let yoff = if status == pane_status::PANE_STATUS_TOP { lc.yoff + 1 } else { lc.yoff };
            // 3.8 keeps a line for a cell of one line.
            Some((lc.xoff, yoff, lc.sx, if lc.sy > 1 { lc.sy - 1 } else { lc.sy }))
        } else {
            Some((lc.xoff, lc.yoff, lc.sx, lc.sy))
        }
    }

    /// The number of panes the tree under `id` has room for, floating
    /// ones only `with_floating` (`layout_count_cells`).
    pub fn count_cells(&self, id: LayoutCellId, with_floating: bool) -> u32 {
        let lc = self.c(id);
        match lc.type_ {
            layout_type::LAYOUT_WINDOWPANE => u32::from(with_floating || !lc.floating),
            _ => lc.cells.iter().map(|&c| self.count_cells(c, with_floating)).sum(),
        }
    }

    /// How much a cell can give up in direction `type_`
    /// (`layout_resize_check`).
    pub fn resize_check(&self, id: LayoutCellId, type_: layout_type, status: pane_status) -> u32 {
        // Floating cells do not take space from the tiled layout.
        if !self.takes_space(id) {
            return 0;
        }
        let lc = self.c(id);
        if lc.type_ == layout_type::LAYOUT_WINDOWPANE {
            // Space available in this cell only.
            let (available, minimum) = if type_ == layout_type::LAYOUT_LEFTRIGHT {
                (lc.sx, PANE_MINIMUM)
            } else {
                let root = self.root.expect("a layout with a root");
                let border = self.add_horizontal_border(root, id, status);
                (lc.sy, if border { PANE_MINIMUM + 1 } else { PANE_MINIMUM })
            };
            available.saturating_sub(minimum)
        } else if lc.type_ == type_ {
            // Same type: the space all children can give.
            lc.cells.iter().map(|&c| self.resize_check(c, type_, status)).sum()
        } else {
            // Different type: the least any child can give.
            lc.cells
                .iter()
                .filter(|&&c| self.takes_space(c))
                .map(|&c| self.resize_check(c, type_, status))
                .min()
                .unwrap_or(u32::MAX)
        }
    }

    /// Changes a cell's size in direction `type_` by `change`, spreading
    /// it over the children (`layout_resize_adjust`). The change must
    /// already fit what `resize_check` allows.
    pub fn resize_adjust(&mut self, id: LayoutCellId, type_: layout_type, mut change: i32, status: pane_status) {
        let lc = self.cm(id);
        if type_ == layout_type::LAYOUT_LEFTRIGHT {
            lc.sx = lc.sx.wrapping_add_signed(change);
        } else {
            lc.sy = lc.sy.wrapping_add_signed(change);
        }

        // A leaf needs nothing more.
        if lc.type_ == layout_type::LAYOUT_WINDOWPANE {
            return;
        }

        // Children run the other way: each changes by all of it.
        if lc.type_ != type_ {
            for child in self.children(id) {
                if self.takes_space(child) {
                    self.resize_adjust(child, type_, change, status);
                }
            }
            return;
        }

        // A node with no tiled cell has nothing to share out.
        if !self.has_tiled_child(id) {
            return;
        }

        // Children run the same way: one each in turn until it is used
        // up, or until no child can give up any more (3.8).
        while change != 0 {
            let mut changed = false;
            for child in self.children(id) {
                if change == 0 {
                    break;
                }
                if !self.takes_space(child) {
                    continue;
                }
                if change > 0 {
                    self.resize_adjust(child, type_, 1, status);
                    change -= 1;
                    changed = true;
                    continue;
                }
                if self.resize_check(child, type_, status) > 0 {
                    self.resize_adjust(child, type_, -1, status);
                    change += 1;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn sibling(&self, id: LayoutCellId, step: isize) -> Option<LayoutCellId> {
        let parent = self.parent(id)?;
        let siblings = &self.c(parent).cells;
        let i = siblings.iter().position(|&c| c == id)?;
        siblings.get(i.checked_add_signed(step)?).copied()
    }

    /// Removes cell `id`, giving its space to a neighbour, from the tree
    /// whose root `root` holds (`layout_destroy_cell`). A node left with
    /// one child is replaced by it. `root` is set to `None` when the
    /// last cell goes. It is not always the layout's root: a layout
    /// being parsed is a tree of its own.
    pub fn destroy_cell(&mut self, id: LayoutCellId, root: &mut Option<LayoutCellId>, status: pane_status) {
        // No parent: the last pane, the window closes.
        let Some(parent) = self.parent(id) else {
            self.free_cell(id);
            *root = None;
            return;
        };

        // A cell that is not tiled has no space to give. Otherwise the
        // space goes to the nearest neighbour, or with none the parent
        // leaves the tiled layout too.
        if self.is_tiled(id) {
            if let Some(other) = self.neighbour(id) {
                let ptype = self.c(parent).type_;
                let lc = self.c(id);
                let change = if ptype == layout_type::LAYOUT_LEFTRIGHT { lc.sx } else { lc.sy };
                self.resize_adjust(other, ptype, change as i32 + 1, status);
            } else {
                self.remove_tile(parent, status);
            }
        }

        // Take it out of the parent.
        self.cm(parent).cells.retain(|&c| c != id);
        self.free_cell(id);

        // A parent with one cell left is replaced by that cell.
        let p = self.c(parent);
        if let [only] = p.cells[..] {
            let grandparent = p.parent;
            self.cm(parent).cells.clear();
            self.cm(only).parent = grandparent;
            match grandparent {
                None => {
                    // A floating cell keeps its place.
                    if self.is_tiled(only) {
                        let lc = self.cm(only);
                        lc.xoff = 0;
                        lc.yoff = 0;
                    }
                    *root = Some(only);
                }
                Some(g) => {
                    let cells = &mut self.cm(g).cells;
                    let pos = cells.iter().position(|&c| c == parent).expect("a node in its parent");
                    cells[pos] = only;
                }
            }
            self.free_cell(parent);
        }
    }

    /// Takes cell `id` out of the tiled layout, giving its space to its
    /// nearest neighbour, or with none taking its parent out too
    /// (`layout_remove_tile`). The cell stays in the tree, of no size
    /// unless it is the root. False for a floating cell, which is not in
    /// the tiled layout.
    pub fn remove_tile(&mut self, id: LayoutCellId, status: pane_status) -> bool {
        if self.c(id).floating {
            return false;
        }
        match self.neighbour(id) {
            None => {
                if let Some(parent) = self.parent(id) {
                    self.remove_tile(parent, status);
                }
            }
            Some(n) => {
                if let Some(parent) = self.parent(n) {
                    // The cell and its border go to the neighbour.
                    let type_ = self.c(parent).type_;
                    let lc = self.c(id);
                    let change = if type_ == layout_type::LAYOUT_TOPBOTTOM { lc.sy } else { lc.sx };
                    self.resize_adjust(n, type_, change as i32 + 1, status);
                }
            }
        }

        // No size until the cell is tiled again, unless it is the root.
        if self.parent(id).is_some() {
            self.set_size(id, 0, 0, 0, 0);
        }
        true
    }

    /// Puts cell `id` back into the tiled layout, taking half the space
    /// of its nearest neighbour (`layout_insert_tile`). `sx` and `sy` are
    /// the window's size, for a cell that is the root. False when the
    /// cell is tiled already or there is no room.
    ///
    /// The cell must be a leaf: the floating flag is cleared by the
    /// caller after this, as 3.8's join-pane does, so the cell is not
    /// tiled while its place is worked out.
    #[cfg_attr(not(test), expect(dead_code, reason = "used once panes float (ENG-152)"))]
    pub fn insert_tile(&mut self, id: LayoutCellId, sx: u32, sy: u32, status: pane_status) -> bool {
        if self.is_tiled(id) {
            return false;
        }
        let Some(parent) = self.parent(id) else {
            // The only pane in the layout.
            self.set_size(id, sx, sy, 0, 0);
            return true;
        };

        let ptype = self.c(parent).type_;
        match self.neighbour(id) {
            None => {
                // The only cell of the parent that takes space: tile the
                // parent, then give the cell the parent's size.
                self.insert_tile(parent, sx, sy, status);
                let p = self.c(parent);
                let size = if ptype == layout_type::LAYOUT_LEFTRIGHT { p.sx } else { p.sy };
                self.resize_set_size(id, ptype, size, status);
            }
            Some(n) => {
                // For a node, a tiled cell under it says what the space
                // is checked against.
                if self.first_tiled(n).is_none() || !self.split_check_space(n, ptype, status) {
                    return false;
                }
                let (size1, size2, _) = self.split_sizes(n, -1, false, ptype);
                self.resize_set_size(id, ptype, size1, status);
                self.resize_set_size(n, ptype, size2, status);
            }
        }

        // The other way the cell is as big as its parent.
        let p = self.c(parent);
        let (size, type_) = if p.type_ == layout_type::LAYOUT_LEFTRIGHT {
            (p.sy, layout_type::LAYOUT_TOPBOTTOM)
        } else {
            (p.sx, layout_type::LAYOUT_LEFTRIGHT)
        };
        self.resize_set_size(id, type_, size, status);
        true
    }

    /// Changes a cell's size in direction `type_` to `size`
    /// (`layout_resize_set_size`).
    #[cfg_attr(not(test), expect(dead_code, reason = "used once panes float (ENG-152)"))]
    pub fn resize_set_size(&mut self, id: LayoutCellId, type_: layout_type, size: u32, status: pane_status) {
        let lc = self.c(id);
        let current = if type_ == layout_type::LAYOUT_LEFTRIGHT { lc.sx } else { lc.sy };
        // C's int change = size - lc->g.sx, with both unsigned.
        let change = size.wrapping_sub(current) as i32;
        self.resize_adjust(id, type_, change, status);
    }

    /// Moves and shrinks floating cells so they stay inside a window of
    /// `sx` by `sy` (`layout_clamp_floating_panes`). `panes` are the
    /// window's panes from the top, each with the width of its border:
    /// one, or none for pane-border-lines none.
    pub fn clamp_floating_panes(&mut self, panes: &[(PaneId, u32)], sx: u32, sy: u32) {
        for &(pane, pad) in panes {
            let Some(id) = self.pane_cell(pane) else {
                continue;
            };
            if !self.c(id).floating {
                continue;
            }
            let lc = self.cm(id);
            let fit = |size: u32, window: u32| {
                let avail = window.saturating_sub(2 * pad);
                if size > avail { avail.max(PANE_MINIMUM) } else { size }
            };
            lc.sx = fit(lc.sx, sx);
            lc.sy = fit(lc.sy, sy);

            // C works these out as unsigned.
            if (lc.xoff as u32).wrapping_add(lc.sx).wrapping_add(pad) > sx {
                lc.xoff = if lc.sx + 2 * pad >= sx { pad as i32 } else { (sx - lc.sx - pad) as i32 };
            }
            if (lc.yoff as u32).wrapping_add(lc.sy).wrapping_add(pad) > sy {
                lc.yoff = if lc.sy + 2 * pad >= sy { pad as i32 } else { (sy - lc.sy - pad) as i32 };
            }
        }
    }

    /// A new layout of one cell for `pane`, the size of the window
    /// (`layout_init`). The pane needs its size set from the cell.
    #[must_use]
    pub fn init(&mut self, pane: PaneId, sx: u32, sy: u32) -> Vec<LayoutEvent> {
        let id = self.create_cell(None);
        self.root = Some(id);
        self.set_size(id, sx, sy, 0, 0);
        self.make_leaf(id, pane);
        vec![LayoutEvent::FixPanes { skip: None }]
    }

    /// Fits the layout to a new window size, never making a cell
    /// smaller than the minimum, and keeps the floating cells inside it
    /// (`layout_resize`). `panes` are as for `clamp_floating_panes`.
    #[must_use]
    pub fn resize(&mut self, sx: u32, sy: u32, status: pane_status, panes: &[(PaneId, u32)]) -> Vec<LayoutEvent> {
        let root = self.root.expect("a layout with a root");
        if self.c(root).floating {
            self.clamp_floating_panes(panes, sx, sy);
            return vec![LayoutEvent::FixPanes { skip: None }];
        }

        // Adjust horizontally. Do not attempt to reduce the layout lower
        // than the minimum (more than the amount returned by
        // resize_check).
        //
        // This can mean that the window size is smaller than the total
        // layout size: redrawing this is handled at a higher level, but
        // it does leave a problem with growing the window size here: if
        // the current size is below the minimum, growing proportionately
        // by adding to each pane is wrong as it would keep the layout
        // size larger than the window size. Instead, spread the
        // difference between the minimum and the new size out
        // proportionately, which should leave the layout fitting the new
        // window size.
        for (type_, size) in [(layout_type::LAYOUT_LEFTRIGHT, sx), (layout_type::LAYOUT_TOPBOTTOM, sy)] {
            let current = if type_ == layout_type::LAYOUT_LEFTRIGHT { self.c(root).sx } else { self.c(root).sy };
            let mut change = size as i32 - current as i32;
            let limit = self.resize_check(root, type_, status) as i32;
            if change < 0 && change < -limit {
                change = -limit;
            }
            if limit == 0 {
                // The current size is the least it can be.
                change = if size <= current { 0 } else { size as i32 - current as i32 };
            }
            if change != 0 {
                self.resize_adjust(root, type_, change, status);
            }
        }

        self.fix_offsets();
        self.clamp_floating_panes(panes, sx, sy);
        vec![LayoutEvent::FixPanes { skip: None }]
    }

    /// The node above `id` that splits in direction `type_`, and the cell
    /// under it on the way up from `id`.
    fn parent_of_type(&self, mut id: LayoutCellId, type_: layout_type) -> Option<(LayoutCellId, LayoutCellId)> {
        let mut parent = self.parent(id);
        while let Some(p) = parent
            && self.c(p).type_ != type_
        {
            id = p;
            parent = self.parent(id);
        }
        Some((parent?, id))
    }

    /// Resizes a pane to `new_size` in direction `type_`
    /// (`layout_resize_pane_to`).
    #[must_use]
    pub fn resize_pane_to(&mut self, pane: PaneId, type_: layout_type, new_size: u32, status: pane_status) -> Vec<LayoutEvent> {
        let id = self.pane_cell(pane).expect("a pane with a cell");
        let Some((_, lc)) = self.parent_of_type(id, type_) else {
            return Vec::new();
        };

        // Work out the size adjustment.
        let size = if type_ == layout_type::LAYOUT_LEFTRIGHT { self.c(lc).sx } else { self.c(lc).sy };
        let change = if self.is_last_tiled(lc) {
            size as i32 - new_size as i32
        } else {
            new_size as i32 - size as i32
        };

        self.resize_pane(pane, type_, change, true, status)
    }

    /// Moves the border after cell `id` by `change` in direction `type_`,
    /// as far as the cells allow, taking from the other side when
    /// `opposite` and there is nothing after it (`layout_resize_layout`).
    #[must_use]
    pub fn resize_layout(
        &mut self,
        id: LayoutCellId,
        type_: layout_type,
        change: i32,
        opposite: bool,
        status: pane_status,
    ) -> Vec<LayoutEvent> {
        let mut needed = change;
        while needed != 0 {
            let size = if change > 0 {
                let size = self.resize_pane_grow(id, type_, needed, opposite, status);
                needed -= size;
                size
            } else {
                let size = self.resize_pane_shrink(id, type_, needed, status);
                needed += size;
                size
            };
            if size == 0 {
                // No more change possible.
                break;
            }
        }

        self.fix_offsets();
        vec![LayoutEvent::FixPanes { skip: None }, LayoutEvent::Changed]
    }

    /// Resizes a pane by `change` in direction `type_`
    /// (`layout_resize_pane`). Nothing changes for a pane with no node of
    /// that direction above it.
    #[must_use]
    pub fn resize_pane(
        &mut self,
        pane: PaneId,
        type_: layout_type,
        change: i32,
        opposite: bool,
        status: pane_status,
    ) -> Vec<LayoutEvent> {
        let id = self.pane_cell(pane).expect("a pane with a cell");
        let Some((_, mut lc)) = self.parent_of_type(id, type_) else {
            return Vec::new();
        };

        // The last tiled cell has no border after it: move back one.
        if self.is_last_tiled(lc) {
            let Some(prev) = self.neighbour_dir(lc, false) else {
                return Vec::new();
            };
            lc = prev;
        }

        self.resize_layout(lc, type_, change, opposite, status)
    }

    /// Grows `id` by up to `needed`, taking from the first cell after it
    /// that can give something, or before it when `opposite`
    /// (`layout_resize_pane_grow`). Returns how much it grew.
    fn resize_pane_grow(&mut self, id: LayoutCellId, type_: layout_type, needed: i32, opposite: bool, status: pane_status) -> i32 {
        let mut size = 0;

        // Look towards the tail for a cell to take from.
        let mut remove = self.neighbour_dir(id, true);
        while let Some(r) = remove {
            size = self.resize_check(r, type_, status);
            if size > 0 {
                break;
            }
            remove = self.neighbour_dir(r, true);
        }

        // If none found, look towards the head.
        if opposite && remove.is_none() {
            remove = self.neighbour_dir(id, false);
            while let Some(r) = remove {
                size = self.resize_check(r, type_, status);
                if size > 0 {
                    break;
                }
                remove = self.neighbour_dir(r, false);
            }
        }
        let Some(remove) = remove else {
            return 0;
        };

        // Change the cells.
        if size > needed as u32 {
            size = needed as u32;
        }
        self.resize_adjust(id, type_, size as i32, status);
        self.resize_adjust(remove, type_, -(size as i32), status);
        size as i32
    }

    /// Shrinks `id` (or the first cell before it that can give
    /// something) by up to `-needed`, giving it to the cell after `id`
    /// (`layout_resize_pane_shrink`). Returns how much moved.
    fn resize_pane_shrink(&mut self, id: LayoutCellId, type_: layout_type, needed: i32, status: pane_status) -> i32 {
        // Find the cell to take from by walking towards the head.
        let mut remove = Some(id);
        let mut size = 0;
        while let Some(r) = remove {
            size = self.resize_check(r, type_, status);
            if size != 0 {
                break;
            }
            remove = self.neighbour_dir(r, false);
        }
        let Some(remove) = remove else {
            return 0;
        };

        // And add onto the next cell (from the original cell).
        let Some(add) = self.neighbour_dir(id, true) else {
            return 0;
        };

        // needed is below 0 and may be i32::MIN (resize-pane
        // -U-2147483648), which C's (u_int)-needed turns into 2^31.
        debug_assert!(needed < 0);
        if size > needed.unsigned_abs() {
            size = needed.unsigned_abs();
        }
        self.resize_adjust(add, type_, size as i32, status);
        self.resize_adjust(remove, type_, -(size as i32), status);
        size as i32
    }

    /// Puts `pane` in a new cell made by `split_pane` (`layout_assign_pane`).
    /// With `do_not_resize` the pane keeps its size for now.
    #[must_use]
    pub fn assign_pane(&mut self, id: LayoutCellId, pane: PaneId, do_not_resize: bool) -> Vec<LayoutEvent> {
        self.make_leaf(id, pane);
        let skip = if do_not_resize { Some(pane) } else { None };
        vec![LayoutEvent::FixPanes { skip }]
    }

    /// A child's size when its parent goes from `previous` to `size`
    /// (`layout_new_pane_size)`: in proportion, leaving room for the
    /// `count_left` cells still to come in `size_left`.
    fn new_pane_size(
        &self,
        previous: u32,
        id: LayoutCellId,
        type_: layout_type,
        size: u32,
        count_left: u32,
        size_left: u32,
        status: pane_status,
    ) -> u32 {
        // The last cell takes what is left.
        if count_left == 1 {
            return size_left;
        }

        // How much is available in this parent?
        let available = self.resize_check(id, type_, status);

        // Work out the minimum size of this cell and the new size
        // proportionate to the previous size.
        let lc = self.c(id);
        let mut min = (PANE_MINIMUM + 1) * (count_left - 1);
        let current = if type_ == layout_type::LAYOUT_LEFTRIGHT { lc.sx } else { lc.sy };
        if current.wrapping_sub(available) > min {
            min = current.wrapping_sub(available);
        }
        // C multiplies as unsigned and lets it wrap.
        let mut new_size = current.wrapping_mul(size) / previous;

        // Check against the maximum and minimum size.
        let max = size_left.wrapping_sub(min);
        if new_size > max {
            new_size = max;
        }
        if new_size < PANE_MINIMUM {
            new_size = PANE_MINIMUM;
        }
        new_size
    }

    /// The smallest size the cells under `id` fit in, in direction
    /// `type_`: a pane takes one, a node in that direction its cells
    /// and the borders between them, a node the other way its largest
    /// cell.
    fn fit_size(&self, id: LayoutCellId, type_: layout_type) -> u32 {
        let lc = self.c(id);
        if lc.type_ == layout_type::LAYOUT_WINDOWPANE {
            return PANE_MINIMUM;
        }
        let sizes = lc.cells.iter().map(|&c| self.fit_size(c, type_));
        if lc.type_ == type_ {
            sizes.sum::<u32>() + lc.cells.len() as u32 - 1
        } else {
            sizes.max().unwrap_or(PANE_MINIMUM)
        }
    }

    /// Whether a cell and its children can be made `size` in direction
    /// `type_` (`layout_set_size_check`).
    fn set_size_check(&self, id: LayoutCellId, type_: layout_type, size: i32, status: pane_status) -> bool {
        let lc = self.c(id);

        // A leaf only has to stay above the minimum.
        if lc.type_ == layout_type::LAYOUT_WINDOWPANE {
            return size >= PANE_MINIMUM as i32;
        }
        let mut available = size as u32;
        let count = lc.cells.len() as u32;

        // Check the new size works for each child.
        if lc.type_ == type_ {
            if available < (count * 2) - 1 {
                return false;
            }
            let previous = if type_ == layout_type::LAYOUT_LEFTRIGHT { lc.sx } else { lc.sy };
            for (idx, &child) in lc.cells.iter().enumerate() {
                let idx = idx as u32;
                let new_size = self.new_pane_size(previous, child, type_, size as u32, count - idx, available, status);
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
                if !self.set_size_check(child, type_, new_size as i32, status) {
                    return false;
                }
            }
        } else {
            for &child in &lc.cells {
                if self.c(child).type_ == layout_type::LAYOUT_WINDOWPANE {
                    continue;
                }
                if !self.set_size_check(child, type_, size, status) {
                    return false;
                }
            }
        }
        true
    }

    /// Resizes the children of a cell to fit it (`layout_resize_child_cells`).
    /// `size` for a cell of a node that is being resized, but no smaller
    /// than the cell's cells fit in, as far as the cells after it keep
    /// two each. 3.8's `layout_new_pane_size` keeps the cell's own
    /// minimum free for the cells after it, so it can make a cell smaller
    /// than that when its minimum is more than they take. The space left
    /// then wraps further down, a cell gets a size of about four billion
    /// and 3.8's server dies (split-window -fh in a window whose root runs
    /// top to bottom). Where nothing wraps the size is 3.8's.
    fn no_smaller_than_fits(&self, id: LayoutCellId, type_: layout_type, size: u32, count_left: u32, size_left: u32) -> u32 {
        let fits = self.fit_size(id, type_);
        if size >= fits || count_left == 1 {
            return size;
        }
        fits.min(size_left.saturating_sub((PANE_MINIMUM + 1) * (count_left - 1)))
    }

    fn resize_child_cells(&mut self, id: LayoutCellId, status: pane_status) {
        let (type_, sx, sy, xoff, yoff) = {
            let lc = self.c(id);
            (lc.type_, lc.sx, lc.sy, lc.xoff, lc.yoff)
        };
        if type_ == layout_type::LAYOUT_WINDOWPANE {
            return;
        }

        // What is the current size used? Only cells that take space
        // count.
        let children: Vec<_> = self.children(id).into_iter().filter(|&c| self.takes_space(c)).collect();
        let count = children.len() as u32;
        let mut previous: u32 = 0;
        for &child in &children {
            let c = self.c(child);
            if type_ == layout_type::LAYOUT_LEFTRIGHT {
                previous += c.sx;
            } else if type_ == layout_type::LAYOUT_TOPBOTTOM {
                previous += c.sy;
            }
        }
        previous = previous.wrapping_add(count.wrapping_sub(1));

        // And how much is available?
        let mut available = if type_ == layout_type::LAYOUT_LEFTRIGHT { sx } else { sy };

        // Resize the children into the new size.
        for (idx, &child) in children.iter().enumerate() {
            let count_left = count - idx as u32;
            if type_ == layout_type::LAYOUT_TOPBOTTOM {
                let c = self.cm(child);
                c.sx = sx;
                c.xoff = xoff;
            } else {
                let new = self.new_pane_size(previous, child, type_, sx, count_left, available, status);
                let new = self.no_smaller_than_fits(child, type_, new, count_left, available);
                self.cm(child).sx = new;
                available = available.wrapping_sub(new + 1);
            }
            if type_ == layout_type::LAYOUT_LEFTRIGHT {
                let c = self.cm(child);
                c.sy = sy;
                c.yoff = yoff;
            } else {
                let new = self.new_pane_size(previous, child, type_, sy, count_left, available, status);
                let new = self.no_smaller_than_fits(child, type_, new, count_left, available);
                self.cm(child).sy = new;
                available = available.wrapping_sub(new + 1);
            }
            self.resize_child_cells(child, status);
        }
    }

    /// Whether cell `id` has room to be split in two in direction `type_`
    /// (`layout_split_check_space`).
    fn split_check_space(&self, id: LayoutCellId, type_: layout_type, status: pane_status) -> bool {
        let lc = self.c(id);
        assert!(!lc.floating, "floating cells cannot be split");
        match type_ {
            layout_type::LAYOUT_LEFTRIGHT => lc.sx > PANE_MINIMUM * 2,
            layout_type::LAYOUT_TOPBOTTOM => {
                let root = self.root.expect("a layout with a root");
                let minimum = if self.add_horizontal_border(root, id, status) {
                    PANE_MINIMUM * 2 + 2
                } else {
                    PANE_MINIMUM * 2 + 1
                };
                lc.sy >= minimum
            }
            layout_type::LAYOUT_WINDOWPANE => panic!("bad layout type"),
        }
    }

    /// The sizes of the two cells splitting cell `id` in direction
    /// `type_` makes, the top or left one first, and the size of the
    /// cell (`layout_split_sizes`). `size` is the wanted size of the new
    /// cell, after the old one or `before` it, or -1 for half.
    fn split_sizes(&self, id: LayoutCellId, size: i32, before: bool, type_: layout_type) -> (u32, u32, u32) {
        let lc = self.c(id);
        let saved_size = if type_ == layout_type::LAYOUT_LEFTRIGHT { lc.sx } else { lc.sy };
        let mut size2 = if size < 0 {
            saved_size.div_ceil(2) - 1
        } else if before {
            saved_size.wrapping_sub(size as u32).wrapping_sub(1)
        } else {
            size as u32
        };
        if size2 < PANE_MINIMUM {
            size2 = PANE_MINIMUM;
        } else if size2 > saved_size - 2 {
            size2 = saved_size - 2;
        }
        (saved_size - 1 - size2, size2, saved_size)
    }

    /// Splits the cell of `pane` (or with `full_size` the whole window)
    /// in two in direction `type_`, and returns the new cell, which
    /// `assign_pane` must fill before much else happens
    /// (`layout_split_pane`). `size` is the new cell's size, or -1 for
    /// half. With `before` the new cell goes before the old one. `None`
    /// when there is no room.
    pub fn split_pane(
        &mut self,
        pane: PaneId,
        type_: layout_type,
        size: i32,
        before: bool,
        full_size: bool,
        status: pane_status,
    ) -> Option<LayoutCellId> {
        // With full_size the new cell goes at the top of the layout.
        // Otherwise the pane's cell is split.
        let lc = if full_size {
            self.root.expect("a layout with a root")
        } else {
            self.pane_cell(pane).expect("a pane with a cell")
        };
        let mut resize_first = false;

        // Copy the old cell size.
        let (sx, sy, xoff, yoff) = {
            let c = self.c(lc);
            (c.sx, c.sy, c.xoff, c.yoff)
        };

        // Check there is enough space for the two new panes.
        if !self.split_check_space(lc, type_, status) {
            return None;
        }

        // Work out the new cell sizes. size is the wanted size or -1 for
        // the middle, size1 is the size of the top or left cell and size2
        // of the bottom or right one.
        let (size1, size2, saved_size) = self.split_sizes(lc, size, before, type_);

        // Which size are we using?
        let new_size = if before { size2 } else { size1 };

        // Check there is room for a pane the full size.
        if full_size && !self.set_size_check(lc, type_, new_size as i32, status) {
            return None;
        }

        let parent = self.parent(lc);
        let new = if let Some(p) = parent
            && self.c(p).type_ == type_
        {
            // The parent splits the same way: the new cell goes next to
            // this one.
            let new = self.create_cell(Some(p));
            let cells = &mut self.cm(p).cells;
            let pos = cells.iter().position(|&c| c == lc).expect("a cell in its parent");
            cells.insert(if before { pos } else { pos + 1 }, new);
            new
        } else if full_size && parent.is_none() && self.c(lc).type_ == type_ {
            // A full size pane that splits the same way as the root goes
            // into the root instead of a new root. The layout is resized
            // first.
            if type_ == layout_type::LAYOUT_LEFTRIGHT {
                self.cm(lc).sx = new_size;
                self.resize_child_cells(lc, status);
                self.cm(lc).sx = saved_size;
            } else {
                self.cm(lc).sy = new_size;
                self.resize_child_cells(lc, status);
                self.cm(lc).sy = saved_size;
            }
            resize_first = true;

            // Create the new cell.
            let new = self.create_cell(Some(lc));
            let size = saved_size - 1 - new_size;
            if type_ == layout_type::LAYOUT_LEFTRIGHT {
                self.set_size(new, size, sy, 0, 0);
            } else {
                self.set_size(new, sx, size, 0, 0);
            }
            let cells = &mut self.cm(lc).cells;
            if before {
                cells.insert(0, new);
            } else {
                cells.push(new);
            }
            new
        } else {
            // Otherwise a new node takes the cell's place, with the cell
            // and the new one in it.
            let node = self.replace_with_node(lc, type_);

            // Create the new child cell.
            let new = self.create_cell(Some(node));
            let cells = &mut self.cm(node).cells;
            if before {
                cells.insert(0, new);
            } else {
                cells.push(new);
            }
            new
        };

        let (lc1, lc2) = if before { (new, lc) } else { (lc, new) };

        // Set the new cell sizes.
        if !resize_first && type_ == layout_type::LAYOUT_LEFTRIGHT {
            self.set_size(lc1, size1, sy, xoff, yoff);
            let x = xoff + self.c(lc1).sx as i32 + 1;
            self.set_size(lc2, size2, sy, x, yoff);
        } else if !resize_first && type_ == layout_type::LAYOUT_TOPBOTTOM {
            self.set_size(lc1, sx, size1, xoff, yoff);
            let y = yoff + self.c(lc1).sy as i32 + 1;
            self.set_size(lc2, sx, size2, xoff, y);
        }

        if full_size {
            if !resize_first {
                self.resize_child_cells(lc, status);
            }
            self.fix_offsets();
        } else {
            self.make_leaf(lc, pane);
        }

        Some(new)
    }

    /// A new floating cell `g`, next to the cell of `pane` or with none
    /// next to the root, which `assign_pane` must fill
    /// (`layout_floating_pane`). A root that is a pane gets a new
    /// top-bottom node above it to hold both.
    pub fn floating_pane(&mut self, pane: Option<PaneId>, g: Geometry) -> LayoutCellId {
        let lc = match pane {
            Some(pane) => self.pane_cell(pane).expect("a pane with a cell"),
            None => self.root.expect("a layout with a root"),
        };
        let parent = match self.parent(lc) {
            Some(p) => p,
            None => self.replace_with_node(lc, layout_type::LAYOUT_TOPBOTTOM),
        };
        let new = self.create_cell(Some(parent));
        let cells = &mut self.cm(parent).cells;
        let pos = cells.iter().position(|&c| c == lc).expect("a cell in its parent");
        cells.insert(pos + 1, new);
        self.cm(new).floating = true;
        self.set_size(new, g.sx, g.sy, g.xoff, g.yoff);
        new
    }

    /// Puts a new node of direction `type_` in the place of cell `id`,
    /// with `id` in it, and returns the node
    /// (`layout_replace_with_node`).
    fn replace_with_node(&mut self, id: LayoutCellId, type_: layout_type) -> LayoutCellId {
        let parent = self.parent(id);
        let node = self.create_cell(parent);
        self.make_node(node, type_);
        let (sx, sy, xoff, yoff) = {
            let c = self.c(id);
            (c.sx, c.sy, c.xoff, c.yoff)
        };
        self.set_size(node, sx, sy, xoff, yoff);
        match parent {
            None => self.root = Some(node),
            Some(p) => {
                let cells = &mut self.cm(p).cells;
                let pos = cells.iter().position(|&c| c == id).expect("a cell in its parent");
                cells[pos] = node;
            }
        }
        self.cm(id).parent = Some(node);
        self.cm(node).cells.insert(0, id);
        node
    }

    /// Sets a floating pane's size in direction `type_` to `size`, which
    /// counts its border unless `no_lines` (`layout_resize_floating_pane_to`).
    /// Returns whether it changed.
    pub fn resize_floating_pane_to(
        &mut self,
        pane: PaneId,
        type_: layout_type,
        mut size: u32,
        no_lines: bool,
    ) -> Result<bool, String> {
        let id = self.pane_cell(pane).expect("a pane with a cell");
        if !self.c(id).floating {
            return Err("pane is not floating".to_string());
        }
        if !no_lines && size >= PANE_MINIMUM + 2 {
            size -= 2;
        }
        if !(PANE_MINIMUM..=PANE_MAXIMUM).contains(&size) {
            return Err("size is too big or too small".to_string());
        }
        let lc = self.cm(id);
        let current = if type_ == layout_type::LAYOUT_TOPBOTTOM { &mut lc.sy } else { &mut lc.sx };
        if *current == size {
            return Ok(false);
        }
        *current = size;
        Ok(true)
    }

    /// Changes a floating pane's size in direction `type_` by `change`,
    /// moving its top or left edge with `opposite`
    /// (`layout_resize_floating_pane`). Returns whether it changed.
    pub fn resize_floating_pane(
        &mut self,
        pane: PaneId,
        type_: layout_type,
        change: i32,
        opposite: bool,
    ) -> Result<bool, String> {
        let id = self.pane_cell(pane).expect("a pane with a cell");
        if !self.c(id).floating {
            return Err("pane is not floating".to_string());
        }
        if change == 0 {
            return Ok(false);
        }
        let lc = self.cm(id);
        let (size, off) = if type_ == layout_type::LAYOUT_TOPBOTTOM {
            (&mut lc.sy, &mut lc.yoff)
        } else {
            (&mut lc.sx, &mut lc.xoff)
        };
        // C's u_int size = lc->g.sy + change.
        let new = size.wrapping_add_signed(change);
        if !(PANE_MINIMUM..=PANE_MAXIMUM).contains(&new) {
            return Err("change is too big or too small".to_string());
        }
        *size = new;
        if opposite {
            *off = off.wrapping_sub(change);
        }
        Ok(true)
    }

    /// Removes the cell of a pane, giving its space to a neighbour
    /// (`layout_close_pane`).
    #[must_use]
    pub fn close_pane(&mut self, pane: PaneId, status: pane_status) -> Vec<LayoutEvent> {
        // A pane without a cell changes nothing (3.8).
        let Some(id) = self.pane_cell(pane) else {
            return Vec::new();
        };
        let mut root = self.root;
        self.destroy_cell(id, &mut root, status);
        self.root = root;

        let mut events = Vec::new();
        if self.root.is_some() {
            self.fix_offsets();
            events.push(LayoutEvent::FixPanes { skip: None });
        }
        events.push(LayoutEvent::Changed);
        events
    }

    /// Spreads the panes directly in `parent` evenly, the first ones
    /// taking what cannot be shared (`layout_spread_cell`). Returns whether
    /// a size changed.
    ///
    /// As in 3.8, only tiled panes count and change: a cell that holds
    /// other cells keeps its size (3.8's `layout_cell_is_tiled` is false
    /// for it, which looks unintended and is on the upstream report
    /// list).
    pub fn spread_cell(&mut self, parent: LayoutCellId, status: pane_status) -> bool {
        let children = self.children(parent);
        let number = children.iter().filter(|&&c| self.is_tiled(c)).count() as u32;
        if number <= 1 {
            return false;
        }

        // Work out the size available.
        let root = self.root.expect("a layout with a root");
        let p = self.c(parent);
        let ptype = p.type_;
        let size = match ptype {
            layout_type::LAYOUT_LEFTRIGHT => p.sx,
            layout_type::LAYOUT_TOPBOTTOM => {
                if self.add_horizontal_border(root, parent, status) {
                    p.sy - 1
                } else {
                    p.sy
                }
            }
            layout_type::LAYOUT_WINDOWPANE => return false,
        };
        if size < number - 1 {
            return false;
        }
        let each = (size - (number - 1)) / number;
        if each == 0 {
            return false;
        }

        // What is left after every cell has each: one more for the first
        // cells until it is used up, as 3.8 does (3.5a gave it all to the
        // last cell).
        let mut remainder = size + 1 - number * (each + 1);

        let mut changed = false;
        for lc in children {
            if !self.is_tiled(lc) {
                continue;
            }
            let extra = if remainder > 0 {
                remainder -= 1;
                1
            } else {
                0
            };
            let change = if ptype == layout_type::LAYOUT_LEFTRIGHT {
                let change = (each + extra) as i32 - self.c(lc).sx as i32;
                self.resize_adjust(lc, layout_type::LAYOUT_LEFTRIGHT, change, status);
                change
            } else {
                let this = if self.add_horizontal_border(root, lc, status) { each + 1 } else { each } + extra;
                let change = this as i32 - self.c(lc).sy as i32;
                self.resize_adjust(lc, layout_type::LAYOUT_TOPBOTTOM, change, status);
                change
            };
            if change != 0 {
                changed = true;
            }
        }
        changed
    }

    /// Spreads out the cells around a pane: the first node on the way up
    /// from it whose panes can be spread evenly (`layout_spread_out`).
    #[must_use]
    pub fn spread_out(&mut self, pane: PaneId, status: pane_status) -> Vec<LayoutEvent> {
        let Some(id) = self.pane_cell(pane) else {
            return Vec::new();
        };
        let mut parent = self.parent(id);
        while let Some(p) = parent {
            if self.spread_cell(p, status) {
                self.fix_offsets();
                return vec![LayoutEvent::FixPanes { skip: None }];
            }
            parent = self.parent(p);
        }
        Vec::new()
    }

    /// Zooms `pane`: the tree and the panes' cells are put aside and a
    /// layout of one cell for the pane, the size of the window, takes
    /// their place (the layout part of `window_zoom`). The floating
    /// panes in `over` float over it where they were, each put just
    /// after the zoomed cell, so the last ends first.
    #[must_use]
    pub fn zoom(&mut self, pane: PaneId, sx: u32, sy: u32, over: &[PaneId]) -> Vec<LayoutEvent> {
        debug_assert!(self.saved_root.is_none(), "a zoomed layout zoomed again");
        let over: Vec<(PaneId, Geometry)> = over
            .iter()
            .filter(|&&p| p != pane)
            .filter_map(|&p| {
                let c = self.cell(self.pane_cell(p)?)?;
                c.floating.then_some((p, Geometry { sx: c.sx, sy: c.sy, xoff: c.xoff, yoff: c.yoff }))
            })
            .collect();
        self.saved_panes = std::mem::take(&mut self.panes);
        self.saved_root = self.root.take();
        let events = self.init(pane, sx, sy);
        for (p, g) in over {
            let lc = self.floating_pane(Some(pane), g);
            self.make_leaf(lc, p);
        }
        events
    }

    /// Puts back the tree and the cells set aside by zoom (the layout
    /// part of `window_unzoom`). A pane floating over the zoom, any but
    /// `zoomed`, keeps where it went and its size.
    #[must_use]
    pub fn unzoom(&mut self, zoomed: Option<PaneId>) -> Vec<LayoutEvent> {
        let moved: Vec<(LayoutCellId, LayoutCellId)> = self
            .panes
            .iter()
            .filter(|&(&p, &now)| Some(p) != zoomed && self.c(now).floating)
            .filter_map(|(p, &now)| Some((now, *self.saved_panes.get(p)?)))
            .collect();
        for (now, saved) in moved {
            let c = self.c(now);
            let (sx, sy, xoff, yoff, fg) = (c.sx, c.sy, c.xoff, c.yoff, c.fg);
            let s = self.cm(saved);
            (s.sx, s.sy, s.xoff, s.yoff, s.fg) = (sx, sy, xoff, yoff, fg);
        }
        self.free();
        self.root = self.saved_root.take();
        self.panes = std::mem::take(&mut self.saved_panes);
        vec![LayoutEvent::FixPanes { skip: None }]
    }

    /// Checks that the layout hangs together, for tests and debug
    /// builds: every cell reachable from a root once, parents and
    /// children agree, nodes have children (one is allowed: 3.8 takes a
    /// layout string with such a node), every pane is
    /// paired with its cell and no cell is lost.
    pub fn check(&self) -> Result<(), String> {
        let mut seen = std::collections::BTreeSet::new();
        for root in [self.root, self.saved_root].into_iter().flatten() {
            if self.c(root).parent.is_some() {
                return Err(format!("root {root:?} has a parent"));
            }
            self.check1(root, &mut seen)?;
        }
        if seen.len() != self.cells.len() {
            return Err(format!("{} cells, {} in the trees", self.cells.len(), seen.len()));
        }
        for (panes, root) in [(&self.panes, self.root), (&self.saved_panes, self.saved_root)] {
            for (&pane, &id) in panes {
                let Some(cell) = self.cells.get(&id) else {
                    return Err(format!("%{} has cell {id:?}, which is gone", pane.0));
                };
                if cell.pane != Some(pane) {
                    return Err(format!("%{} has cell {id:?}, which has {:?}", pane.0, cell.pane));
                }
                let mut top = id;
                while let Some(p) = self.c(top).parent {
                    top = p;
                }
                if Some(top) != root {
                    return Err(format!("%{} has cell {id:?} of another tree", pane.0));
                }
            }
        }
        Ok(())
    }

    fn check1(&self, id: LayoutCellId, seen: &mut std::collections::BTreeSet<LayoutCellId>) -> Result<(), String> {
        if !seen.insert(id) {
            return Err(format!("{id:?} is in the tree twice"));
        }
        let Some(lc) = self.cells.get(&id) else {
            return Err(format!("{id:?} is gone but in the tree"));
        };
        match lc.type_ {
            layout_type::LAYOUT_WINDOWPANE => {
                if !lc.cells.is_empty() {
                    return Err(format!("leaf {id:?} has children"));
                }
            }
            _ => {
                if lc.cells.is_empty() {
                    return Err(format!("node {id:?} has {} children", lc.cells.len()));
                }
                if lc.pane.is_some() {
                    return Err(format!("node {id:?} has a pane"));
                }
                if lc.floating {
                    return Err(format!("node {id:?} is floating"));
                }
                for &child in &lc.cells {
                    if self.cells.get(&child).and_then(|c| c.parent) != Some(id) {
                        return Err(format!("{child:?} in {id:?} has another parent"));
                    }
                    self.check1(child, seen)?;
                }
            }
        }
        Ok(())
    }
}
