// Copyright (c) 2009 Nicholas Marriott <nicholas.marriott@gmail.com>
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

//! The preset layouts of select-layout: 3.8's layout-set.c.
//!
//! Each preset throws the tree away and builds a new one for the panes
//! in list order, then asks for the window to be resized to it.
#![forbid(unsafe_code)]

use super::tree::{Geometry, Layout, LayoutCellId, LayoutEvent};
use crate::arguments::string_percentage;
use crate::{PANE_MINIMUM, PaneId, layout_type, pane_status};

/// The presets in 3.8's order, which next-layout and previous-layout
/// follow and the window's last layout counts in.
pub const LAYOUT_SETS: [&str; 7] = [
    "even-horizontal",
    "even-vertical",
    "main-horizontal",
    "main-horizontal-mirrored",
    "main-vertical",
    "main-vertical-mirrored",
    "tiled",
];

/// What the presets read from the window: its size, its options and its
/// panes in list order.
#[derive(Clone, Debug)]
pub struct SetInput<'a> {
    pub panes: &'a [PaneId],
    pub sx: u32,
    pub sy: u32,
    /// pane-border-status.
    pub status: pane_status,
    pub main_pane_height: &'a [u8],
    pub main_pane_width: &'a [u8],
    pub other_pane_height: &'a [u8],
    pub other_pane_width: &'a [u8],
    /// tiled-layout-max-columns, 0 for no limit.
    pub max_columns: u32,
}

/// A pane as a preset takes it: tiled, or floating with the geometry
/// and the saved floating geometry of its cell, which it keeps.
#[derive(Copy, Clone, Debug)]
enum SetPane {
    Tiled(PaneId),
    Floating(PaneId, Geometry, Geometry),
}

/// The index of the preset `name` names, exactly or as the start of only
/// one name (`layout_set_lookup`).
pub fn lookup(name: &[u8]) -> Option<usize> {
    if let Some(i) = LAYOUT_SETS.iter().position(|ls| ls.as_bytes() == name) {
        return Some(i);
    }
    let mut matched = None;
    for (i, ls) in LAYOUT_SETS.iter().enumerate() {
        if ls.as_bytes().starts_with(name) {
            if matched.is_some() {
                // Ambiguous.
                return None;
            }
            matched = Some(i);
        }
    }
    matched
}

/// The sizes of the main and other panes along `size` (the window less
/// the border) from the options (the shared part of the main layouts).
/// `default` is the main size when the option is bad.
fn main_sizes(size: u32, main: &[u8], other: &[u8], default: u32) -> (u32, u32) {
    let mut mainsize = string_percentage(main, 0, size.into(), size.into()).map_or(default, |v| v as u32);
    let othersize;
    if mainsize + PANE_MINIMUM >= size {
        if size <= PANE_MINIMUM + PANE_MINIMUM {
            mainsize = PANE_MINIMUM;
        } else {
            mainsize = size - PANE_MINIMUM;
        }
        othersize = PANE_MINIMUM;
    } else {
        let parsed = string_percentage(other, 0, size.into(), size.into()).ok();
        let o = parsed.unwrap_or(0) as u32;
        if parsed.is_none() || o == 0 || o > size || size - o < mainsize {
            othersize = size - mainsize;
        } else {
            othersize = o;
            mainsize = size - o;
        }
    }
    (mainsize, othersize)
}

impl Layout {
    /// Arranges the panes in preset `layout` (an index in
    /// [`LAYOUT_SETS`], the last one if past the end). Nothing happens
    /// for a window with one pane.
    #[must_use]
    pub fn set_select(&mut self, layout: usize, input: &SetInput<'_>) -> Vec<LayoutEvent> {
        match layout.min(LAYOUT_SETS.len() - 1) {
            0 => self.set_even(layout_type::LAYOUT_LEFTRIGHT, input),
            1 => self.set_even(layout_type::LAYOUT_TOPBOTTOM, input),
            2 => self.set_main(layout_type::LAYOUT_TOPBOTTOM, false, input),
            3 => self.set_main(layout_type::LAYOUT_TOPBOTTOM, true, input),
            4 => self.set_main(layout_type::LAYOUT_LEFTRIGHT, false, input),
            5 => self.set_main(layout_type::LAYOUT_LEFTRIGHT, true, input),
            _ => self.set_tiled(input),
        }
    }

    /// The panes of `input` in their order, as the preset takes them,
    /// read before the old tree goes.
    fn set_panes(&self, input: &SetInput<'_>) -> Vec<SetPane> {
        input
            .panes
            .iter()
            .map(|&pane| match self.pane_cell(pane).and_then(|id| self.cell(id)) {
                Some(c) if c.floating => {
                    let g = Geometry { sx: c.sx, sy: c.sy, xoff: c.xoff, yoff: c.yoff };
                    SetPane::Floating(pane, g, c.fg)
                }
                _ => SetPane::Tiled(pane),
            })
            .collect()
    }

    /// Puts pane `p` in node `parent`: a floating pane where it floated,
    /// a tiled one of `sx` by `sy`.
    fn set_add(&mut self, parent: LayoutCellId, p: SetPane, sx: u32, sy: u32) {
        let new = self.create_cell(Some(parent));
        match p {
            SetPane::Tiled(pane) => {
                self.make_leaf(new, pane);
                self.set_size(new, sx, sy, 0, 0);
            }
            SetPane::Floating(pane, g, fg) => {
                self.make_leaf(new, pane);
                self.set_size(new, g.sx, g.sy, g.xoff, g.yoff);
                self.set_fg(new, fg);
                self.set_floating(new, true);
            }
        }
        self.push_child(parent, new);
    }

    /// Puts the floating panes of `panes` at the end of `root`, after
    /// the tiled ones (`layout_set_link_floating`).
    fn set_link_floating(&mut self, root: LayoutCellId, panes: &[SetPane]) {
        for &p in panes {
            if matches!(p, SetPane::Floating(..)) {
                self.set_add(root, p, 0, 0);
            }
        }
    }

    /// The events at the end of every preset.
    fn set_done(&self) -> Vec<LayoutEvent> {
        let root = self.cell(self.root().expect("a new root")).expect("a new root");
        vec![
            LayoutEvent::FixPanes { skip: None },
            LayoutEvent::WindowSize { sx: root.sx, sy: root.sy },
            LayoutEvent::Changed,
            LayoutEvent::Redraw,
        ]
    }

    /// A new root of `type_` and size, the old tree gone.
    fn set_root(&mut self, type_: layout_type, sx: u32, sy: u32) -> super::tree::LayoutCellId {
        self.free();
        let root = self.create_cell(None);
        self.set_root_id(root);
        self.set_size(root, sx, sy, 0, 0);
        self.make_node(root, type_);
        root
    }

    /// even-horizontal and even-vertical (`layout_set_even)`: every pane
    /// side by side, the same size.
    fn set_even(&mut self, type_: layout_type, input: &SetInput<'_>) -> Vec<LayoutEvent> {
        let panes = self.set_panes(input);
        let n = panes.iter().filter(|p| matches!(p, SetPane::Tiled(_))).count() as u32;
        if n <= 1 {
            return Vec::new();
        }

        let (sx, sy) = if type_ == layout_type::LAYOUT_LEFTRIGHT {
            ((n * (PANE_MINIMUM + 1) - 1).max(input.sx), input.sy)
        } else {
            (input.sx, (n * (PANE_MINIMUM + 1) - 1).max(input.sy))
        };

        // A new root, then a leaf for each pane, the floating ones among
        // them where they were.
        let root = self.set_root(type_, sx, sy);
        for &p in &panes {
            self.set_add(root, p, input.sx, input.sy);
        }

        // Spread out the cells.
        self.spread_cell(root, input.status);

        self.fix_offsets();
        self.set_done()
    }

    /// The main layouts (`layout_set_main_h`, `layout_set_main_v` and the
    /// mirrored ones): the first pane takes main-pane-height (or width)
    /// across the window, the others share the rest, and `mirrored`
    /// puts the others first. `type_` is the root's direction:
    /// top-bottom for main-horizontal.
    fn set_main(&mut self, type_: layout_type, mirrored: bool, input: &SetInput<'_>) -> Vec<LayoutEvent> {
        let panes = self.set_panes(input);
        let tiled: Vec<PaneId> = panes
            .iter()
            .filter_map(|p| match *p {
                SetPane::Tiled(pane) => Some(pane),
                SetPane::Floating(..) => None,
            })
            .collect();
        let n = tiled.len() as u32;
        if n <= 1 {
            return Vec::new();
        }
        // Take off the main pane.
        let n = n - 1;
        let horizontal = type_ == layout_type::LAYOUT_TOPBOTTOM;

        // The size along the main split less one line for the border,
        // and the sizes of the main and other panes.
        let (mainsize, othersize) = if horizontal {
            main_sizes(input.sy - 1, input.main_pane_height, input.other_pane_height, 24)
        } else {
            main_sizes(input.sx - 1, input.main_pane_width, input.other_pane_width, 80)
        };

        // The size across, enough for the other panes side by side.
        let across = (n * (PANE_MINIMUM + 1) - 1).max(if horizontal { input.sx } else { input.sy });

        // A new root.
        let (sx, sy) = if horizontal {
            (across, mainsize + othersize + 1)
        } else {
            (mainsize + othersize + 1, across)
        };
        let root = self.set_root(type_, sx, sy);
        let size = |along: u32| if horizontal { (across, along) } else { (along, across) };

        // The main pane is the first tiled one.
        let main = tiled[0];
        let add_main = |l: &mut Self| {
            let lcmain = l.create_cell(Some(root));
            let (x, y) = size(mainsize);
            l.set_size(lcmain, x, y, 0, 0);
            l.make_leaf(lcmain, main);
            l.push_child(root, lcmain);
        };
        if !mirrored {
            add_main(self);
        }

        // The other panes, one cell or a node of cells the other way.
        let lcother = self.create_cell(Some(root));
        let (x, y) = size(othersize);
        self.set_size(lcother, x, y, 0, 0);
        if n == 1 {
            self.make_leaf(lcother, tiled[1]);
            self.push_child(root, lcother);
        } else {
            let other_type = if horizontal { layout_type::LAYOUT_LEFTRIGHT } else { layout_type::LAYOUT_TOPBOTTOM };
            self.make_node(lcother, other_type);
            self.push_child(root, lcother);

            // Every pane but the main one, the floating ones among them.
            for &p in &panes {
                if matches!(p, SetPane::Tiled(pane) if pane == main) {
                    continue;
                }
                let (x, y) = if horizontal { (PANE_MINIMUM, othersize) } else { (othersize, PANE_MINIMUM) };
                self.set_add(lcother, p, x, y);
            }
            self.spread_cell(lcother, input.status);
        }

        if mirrored {
            add_main(self);
        }
        // With one other pane, the floating panes go last.
        if n == 1 {
            self.set_link_floating(root, &panes);
        }

        self.fix_offsets();
        self.set_done()
    }

    /// tiled (`layout_set_tiled)`: rows and columns of the same size, the
    /// last cell of a row and the last row taking what is left.
    fn set_tiled(&mut self, input: &SetInput<'_>) -> Vec<LayoutEvent> {
        let all = self.set_panes(input);
        let tiled: Vec<PaneId> = all
            .iter()
            .filter_map(|p| match *p {
                SetPane::Tiled(pane) => Some(pane),
                SetPane::Floating(..) => None,
            })
            .collect();
        let n = tiled.len() as u32;
        if n <= 1 {
            return Vec::new();
        }

        // How many rows and columns are wanted, with no more columns
        // than tiled-layout-max-columns unless it is 0?
        let mut rows = 1;
        let mut columns = 1;
        while rows * columns < n {
            rows += 1;
            if rows * columns < n && (input.max_columns == 0 || columns < input.max_columns) {
                columns += 1;
            }
        }

        // What width and height should they be? 3.8 subtracts in
        // unsigned ints, and a window with fewer lines than the borders
        // between the rows wraps to a height of about a billion, which
        // kills its server. Here such a window gets the smallest panes.
        let width = (input.sx.saturating_sub(columns - 1) / columns).max(PANE_MINIMUM);
        let height = (input.sy.saturating_sub(rows - 1) / rows).max(PANE_MINIMUM);

        // A new root.
        let sx = ((width + 1) * columns - 1).max(input.sx);
        let sy = ((height + 1) * rows - 1).max(input.sy);
        let root = self.set_root(layout_type::LAYOUT_TOPBOTTOM, sx, sy);

        // Make a grid of the cells.
        let mut panes = tiled.iter().copied().peekable();
        for j in 0..rows {
            let Some(&first) = panes.peek() else {
                break;
            };

            // A new row.
            let row = self.create_cell(Some(root));
            self.set_size(row, input.sx, height, 0, 0);
            self.push_child(root, row);

            // With only one column the row is the pane.
            if n - (j * columns) == 1 || columns == 1 {
                self.make_leaf(row, first);
                panes.next();
                continue;
            }

            // Add the columns.
            self.make_node(row, layout_type::LAYOUT_LEFTRIGHT);
            let mut i = 0;
            while i < columns {
                let pane = panes.next().expect("a pane for the cell");
                let child = self.create_cell(Some(row));
                self.set_size(child, width, height, 0, 0);
                self.make_leaf(child, pane);
                self.push_child(row, child);
                if panes.peek().is_none() {
                    break;
                }
                i += 1;
            }

            // Make the last column fill the row if needed.
            if i == columns {
                i -= 1;
            }
            let used = (i + 1) * (width + 1) - 1;
            if input.sx <= used {
                continue;
            }
            let last = *self.cell(row).expect("a new row").cells.last().expect("a cell in the row");
            self.resize_adjust(last, layout_type::LAYOUT_LEFTRIGHT, (input.sx - used) as i32, input.status);
        }

        // Make the last row fill the window if needed.
        let used = rows * height + rows - 1;
        if input.sy > used {
            let last = *self.cell(root).expect("a new root").cells.last().expect("a row");
            self.resize_adjust(last, layout_type::LAYOUT_TOPBOTTOM, (input.sy - used) as i32, input.status);
        }

        self.set_link_floating(root, &all);
        self.fix_offsets();
        self.set_done()
    }
}

#[cfg(test)]
mod tests {
    use super::lookup;

    #[test]
    fn lookup_takes_exact_names_and_unique_starts() {
        assert_eq!(lookup(b"tiled"), Some(6));
        assert_eq!(lookup(b"main-horizontal"), Some(2));
        assert_eq!(lookup(b"main-horizontal-m"), Some(3));
        assert_eq!(lookup(b"ti"), Some(6));
        assert_eq!(lookup(b"main"), None);
        assert_eq!(lookup(b"even"), None);
        assert_eq!(lookup(b""), None);
        assert_eq!(lookup(b"x"), None);
    }
}
