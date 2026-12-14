// Copyright (c) 2010 Nicholas Marriott <nicholas.marriott@gmail.com>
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

//! Layouts as strings: 3.8's layout-custom.c for the old format.
//!
//! A layout string is a checksum of four hex digits, a comma and the
//! root cell. A cell is `WxH,X,Y` with `,ID` (the pane) for a pane, or
//! followed by its children in `{}` (left to right) or `[]` (top to
//! bottom), separated by commas. #{`window_layout`} prints it and
//! select-layout reads it back. 3.8 also reads and writes JSON layouts
//! (ENG-157).
#![forbid(unsafe_code)]

use super::tree::{Cell, Geometry, Layout, LayoutCellId, LayoutEvent};
use crate::json::{self, Json};
use crate::{PANE_MAXIMUM, PANE_MINIMUM, PaneId, WINDOW_MAXIMUM, layout_type, pane_status};

/// The most cells deep an old style layout string may go (3.8's
/// `LAYOUT_V1_MAX_DEPTH`).
const MAX_DEPTH: u32 = 1000;

/// The checksum at the start of a layout string: each byte added to the
/// sum rotated right by one bit, wrapping as C's unsigned short does.
pub fn layout_checksum(layout: &[u8]) -> u16 {
    layout
        .iter()
        .fold(0u16, |csum, &b| csum.rotate_right(1).wrapping_add(u16::from(b)))
}

/// C's isspace in the C locale.
fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

/// The checksum of a layout header as `sscanf(s, "%hx,%n")` reads it,
/// when it takes exactly five bytes with the comma (`layout_parse`'s
/// check).
fn header(s: &[u8]) -> Option<u16> {
    let mut i = 0;
    while s.get(i).copied().is_some_and(is_space) {
        i += 1;
    }
    let negative = match s.get(i) {
        Some(b'-') => {
            i += 1;
            true
        }
        Some(b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    if s.get(i) == Some(&b'0')
        && matches!(s.get(i + 1), Some(b'x' | b'X'))
        && s.get(i + 2).is_some_and(u8::is_ascii_hexdigit)
    {
        i += 2;
    }
    let start = i;
    let mut value: u64 = 0;
    while let Some(d) = s.get(i).and_then(|&b| (b as char).to_digit(16)) {
        value = value.saturating_mul(16).saturating_add(d.into());
        i += 1;
    }
    if i == start || s.get(i) != Some(&b',') || i + 1 != 5 {
        return None;
    }
    let value = if negative { value.wrapping_neg() } else { value };
    Some(value as u16)
}

/// A field of a cell at `*pos` as 3.8 reads it (`sscanf` with `%5u` or
/// `%5d`, then a walk over the digits), moving past it. `None` when
/// there is no digit, or more than five where something follows the
/// field (the conversion stops after five and the next byte is not the
/// separator). The `last` field may have more digits: its value is the
/// first five and the walk skips the rest.
fn field(s: &[u8], pos: &mut usize, last: bool) -> Option<u32> {
    let start = *pos;
    while s.get(*pos).is_some_and(u8::is_ascii_digit) {
        *pos += 1;
    }
    let digits = &s[start..*pos];
    if digits.is_empty() || (digits.len() > 5 && !last) {
        return None;
    }
    Some(digits.iter().take(5).fold(0, |n, &b| n * 10 + u32::from(b - b'0')))
}

/// A layout that was taken: what the window does next, and for a JSON
/// layout the order of the panes it says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parsed {
    pub events: Vec<LayoutEvent>,
    pub order: Option<PaneOrder>,
}

/// The order of the panes a JSON layout says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaneOrder {
    /// The active pane.
    pub active: Option<PaneId>,
    /// The floating panes, top first.
    pub floating: Vec<PaneId>,
    /// The panes active before, newest first, without the active one.
    pub last: Vec<PaneId>,
}

/// What a JSON layout says of one pane's cell (3.8's
/// `layout_parse_cell_ctx`): -1 for no `a` or `l`, `i32::MAX` for no `z`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct CellCtx {
    cell: LayoutCellId,
    active: i32,
    last: i32,
    index: i32,
    zindex: i32,
}

/// No two panes with the same index, floating panes with the same place
/// in the stacking order or panes with the same place in the last panes
/// (`layout_parse_ctx_check_indexes`).
fn check_indexes(cells: &[CellCtx]) -> Result<(), String> {
    fn repeats(mut keys: Vec<i32>) -> bool {
        keys.sort_unstable();
        keys.windows(2).any(|w| w[0] == w[1])
    }
    if repeats(cells.iter().map(|c| c.index).collect()) {
        return Err("duplicate pane index".to_string());
    }
    if repeats(cells.iter().map(|c| c.zindex).filter(|&z| z != i32::MAX).collect()) {
        return Err("duplicate pane z-index".to_string());
    }
    if repeats(cells.iter().map(|c| c.last).filter(|&l| l >= 0).collect()) {
        return Err("duplicate last pane index".to_string());
    }
    Ok(())
}

/// What a JSON layout says of a pane besides its cell.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PaneFacts {
    /// The window's active pane.
    pub active: bool,
    /// Where it is in the stack of panes active before, 0 the latest.
    pub last: Option<u32>,
    /// Its index in the window.
    pub index: u32,
    /// Its place in the stacking order, for a floating pane's cell.
    pub z: u32,
}

/// A cell of the copy of the tiled part of a layout that the old
/// format is written from (`layout_custom_copy_layout`).
enum Compat {
    Pane { g: Geometry, pane: Option<PaneId> },
    Node { g: Geometry, type_: layout_type, cells: Vec<Compat> },
}

impl Layout {
    /// The layout under `root` as an old style string (`layout_dump`
    /// with `LAYOUT_CUSTOM_OLD_FORMAT`): the tiled part only, without
    /// floating panes, a node left with one cell giving way to it.
    /// "0000," when nothing is tiled.
    pub fn dump(&self, root: LayoutCellId) -> String {
        let Some(mut compat) = self.compat(root) else {
            return "0000,".to_string();
        };
        // A root that is a pane is at the top left (`layout_custom_create_compat`).
        if let Compat::Pane { g, .. } = &mut compat {
            (g.xoff, g.yoff) = (0, 0);
        }
        let mut out = String::new();
        Self::append(&compat, &mut out);
        format!("{:04x},{out}", layout_checksum(out.as_bytes()))
    }

    /// The tiled part of the tree under `id`, None when there is none.
    fn compat(&self, id: LayoutCellId) -> Option<Compat> {
        let lc = self.cell(id).expect("a cell in the tree");
        let g = Geometry {
            sx: lc.sx,
            sy: lc.sy,
            xoff: lc.xoff,
            yoff: lc.yoff,
        };
        if lc.type_ == layout_type::LAYOUT_WINDOWPANE {
            return (!lc.floating).then_some(Compat::Pane { g, pane: lc.pane });
        }
        let mut cells: Vec<Compat> = lc.cells.iter().filter_map(|&c| self.compat(c)).collect();
        match cells.len() {
            0 => None,
            1 => cells.pop(),
            _ => Some(Compat::Node {
                g,
                type_: lc.type_,
                cells,
            }),
        }
    }

    /// Appends a cell and its children to `out` (`layout_append_v1`).
    fn append(lc: &Compat, out: &mut String) {
        match lc {
            Compat::Pane { g, pane } => {
                out.push_str(&format!("{}x{},{},{}", g.sx, g.sy, g.xoff, g.yoff));
                if let Some(pane) = pane {
                    out.push_str(&format!(",{}", pane.0));
                }
            }
            Compat::Node { g, type_, cells } => {
                let (open, close) = if *type_ == layout_type::LAYOUT_LEFTRIGHT { ('{', '}') } else { ('[', ']') };
                out.push_str(&format!("{}x{},{},{}{open}", g.sx, g.sy, g.xoff, g.yoff));
                for child in cells {
                    Self::append(child, out);
                    out.push(',');
                }
                // The last comma is replaced by the closing bracket.
                out.pop();
                out.push(close);
            }
        }
    }

    /// The layout under `root` as JSON (`layout_dump`), with `facts`
    /// telling of each pane: `{"V":2,"L":cell}`. A cell is its type
    /// (`t`, `h` left to right, `v` top to bottom, `p` a pane), its size
    /// and place (`w`, `h`, `x`, `y`), and its children (`c`) or for a
    /// pane whether it is active (`a`) or where it is in the last panes
    /// (`l`), its index (`i`), its place in the stacking order if it
    /// floats (`z`) and its ID (`I`). None when a node has no children
    /// or `facts` knows nothing of a pane.
    pub fn dump_json(&self, root: LayoutCellId, facts: &dyn Fn(LayoutCellId, PaneId) -> Option<PaneFacts>) -> Option<String> {
        let mut out = String::new();
        self.append_json(root, facts, &mut out)?;
        Some(format!("{{\"V\":2,\"L\":{out}}}"))
    }

    /// Appends cell `id` as JSON (`layout_append_v2`).
    fn append_json(
        &self,
        id: LayoutCellId,
        facts: &dyn Fn(LayoutCellId, PaneId) -> Option<PaneFacts>,
        out: &mut String,
    ) -> Option<()> {
        let lc = self.cell(id).expect("a cell in the tree");
        let t = match lc.type_ {
            layout_type::LAYOUT_TOPBOTTOM => 'v',
            layout_type::LAYOUT_LEFTRIGHT => 'h',
            layout_type::LAYOUT_WINDOWPANE => 'p',
        };
        out.push_str(&format!(
            "{{\"t\":\"{t}\",\"w\":{},\"h\":{},\"x\":{},\"y\":{}",
            lc.sx, lc.sy, lc.xoff, lc.yoff
        ));
        if lc.type_ == layout_type::LAYOUT_WINDOWPANE {
            let pane = lc.pane?;
            let f = facts(id, pane)?;
            if f.active {
                out.push_str(",\"a\":true");
            } else if let Some(last) = f.last {
                out.push_str(&format!(",\"l\":{last}"));
            }
            out.push_str(&format!(",\"i\":{}", f.index));
            if lc.floating {
                out.push_str(&format!(",\"z\":{}", f.z));
            }
            out.push_str(&format!(",\"I\":\"%{}\"", pane.0));
        } else {
            if lc.cells.is_empty() {
                return None;
            }
            out.push_str(",\"c\":[");
            for &child in &lc.cells {
                self.append_json(child, facts, out)?;
                out.push(',');
            }
            out.pop();
            out.push(']');
        }
        out.push('}');
        Some(())
    }

    /// Whether the cells that take space in every node fill it exactly
    /// (`layout_check`). Floating cells take none.
    fn check_sizes(&self, id: LayoutCellId) -> bool {
        let lc = self.cell(id).expect("a cell in the tree");
        let across = match lc.type_ {
            layout_type::LAYOUT_WINDOWPANE => return true,
            layout_type::LAYOUT_LEFTRIGHT => true,
            layout_type::LAYOUT_TOPBOTTOM => false,
        };
        let mut n: u32 = 0;
        for &child in &lc.cells {
            if !self.takes_space(child) {
                continue;
            }
            let c = self.cell(child).expect("a cell in the tree");
            let (same, size) = if across { (c.sy == lc.sy, c.sx) } else { (c.sx == lc.sx, c.sy) };
            if !same || !self.check_sizes(child) {
                return false;
            }
            n = n.wrapping_add(size + 1);
        }
        n == 0 || n - 1 == if across { lc.sx } else { lc.sy }
    }

    /// The last pane cell under `id` (`layout_find_bottomright`).
    fn find_bottomright(&self, mut id: LayoutCellId) -> LayoutCellId {
        loop {
            let lc = self.cell(id).expect("a cell in the tree");
            if lc.type_ == layout_type::LAYOUT_WINDOWPANE {
                return id;
            }
            id = *lc.cells.last().expect("a node with children");
        }
    }

    /// Makes `layout` the layout of window `window` (`layout_parse`),
    /// whose panes are `panes` in list order, each with whether it
    /// floats. The error is C's, and the layout is left alone when the
    /// string is not taken.
    ///
    /// A JSON layout has a cell for every pane, floating ones too; the
    /// panes go to the cells in the order of their indexes. An old style
    /// layout has cells for the tiled panes, in order, and the floating
    /// panes keep where they are. A layout with more cells than there
    /// are panes loses cells from the bottom right.
    pub fn parse(
        &mut self,
        layout: &[u8],
        window: u32,
        panes: &[(PaneId, bool)],
        status: pane_status,
    ) -> Result<Parsed, String> {
        let mut start = 0;
        while layout.get(start).copied().is_some_and(is_space) {
            start += 1;
        }
        let layout = &layout[start..];

        // Build the layout (`layout_construct`).
        let json = layout.first() == Some(&b'{');
        let (root, mut cells) = if json {
            self.construct_json(layout)?
        } else {
            (self.construct_v1(layout)?, Vec::new())
        };
        let mut root = Some(root);
        match self.fit(&mut root, &mut cells, json, window, panes, status) {
            Ok(()) => (),
            Err(e) => {
                if let Some(root) = root {
                    self.free_cell(root);
                }
                return Err(e);
            }
        }
        let lc = root.expect("a layout with cells");

        // Resize to the layout size (first, in C), unless nothing in it
        // is tiled.
        let mut events = Vec::new();
        if self.takes_space(lc) {
            let c = self.cell(lc).expect("the new root");
            events.push(LayoutEvent::WindowSize { sx: c.sx, sy: c.sy });
        }

        // An old style layout keeps the floating panes as they are.
        let floating: Vec<(PaneId, Cell)> = if json {
            Vec::new()
        } else {
            panes
                .iter()
                .filter(|&&(_, floating)| floating)
                .filter_map(|&(p, _)| Some((p, self.cell(self.pane_cell(p)?)?.clone())))
                .collect()
        };

        // Destroy the old layout and swap to the new, then assign the
        // panes into the cells.
        self.free();
        self.set_root_id(lc);
        let order = if json {
            Some(self.assign_json(&mut cells, panes))
        } else {
            self.assign_v1(lc, panes, floating);
            None
        };

        // Update the pane offsets and sizes.
        self.fix_offsets();
        events.push(LayoutEvent::FixPanes { skip: None });
        Ok(Parsed { events, order })
    }

    /// The checks of `layout_parse` on a tree that has been built:
    /// cells for exactly the panes (the floating ones only in a JSON
    /// layout), the sizes adding up. Cells are closed from the bottom
    /// right while there are more than panes.
    fn fit(
        &mut self,
        root: &mut Option<LayoutCellId>,
        cells: &mut Vec<CellCtx>,
        json: bool,
        window: u32,
        panes: &[(PaneId, bool)],
        status: pane_status,
    ) -> Result<(), String> {
        // Check this window will fit into the layout.
        let npanes = panes.iter().filter(|&&(_, floating)| json || !floating).count() as u32;
        if npanes == 0 {
            return Err(format!("window @{window} has no panes"));
        }
        loop {
            let lc = root.expect("a layout with cells");
            let ncells = self.count_cells(lc, json);
            if npanes > ncells {
                return Err(format!("have {npanes} panes but need {ncells}"));
            }
            if npanes == ncells {
                break;
            }
            // Fewer panes than cells: close the bottom right.
            let child = self.find_bottomright(lc);
            cells.retain(|c| c.cell != child);
            self.destroy_cell(child, root, status);
        }

        // It appears older versions of tmux were able to generate
        // layouts with an incorrect top cell size: if it is larger than
        // the top child then correct that (if this is still wrong the
        // check catches it).
        let lc = root.expect("a layout with cells");
        let (mut sx, mut sy) = (0u32, 0u32);
        let c = self.cell(lc).expect("the new root");
        for &child in &c.cells {
            if !self.takes_space(child) {
                continue;
            }
            let child = self.cell(child).expect("a cell in the tree");
            match c.type_ {
                layout_type::LAYOUT_WINDOWPANE => (),
                layout_type::LAYOUT_LEFTRIGHT => {
                    sy = child.sy + 1;
                    sx += child.sx + 1;
                }
                layout_type::LAYOUT_TOPBOTTOM => {
                    sx = child.sx + 1;
                    sy += child.sy + 1;
                }
            }
        }
        if c.type_ != layout_type::LAYOUT_WINDOWPANE && sx != 0 && sy != 0 && (c.sx != sx || c.sy != sy) {
            let (xoff, yoff) = (c.xoff, c.yoff);
            self.set_size(lc, sx - 1, sy - 1, xoff, yoff);
        }

        // Check the new layout.
        if !self.check_sizes(lc) {
            return Err("size mismatch after applying layout".to_string());
        }
        Ok(())
    }

    /// Gives the tiled panes the cells under `root` in order, then hangs
    /// the cells of the floating panes, as they were, under the root, a
    /// root that is a pane becoming a node first
    /// (`layout_assign_fallback`).
    fn assign_v1(&mut self, mut root: LayoutCellId, panes: &[(PaneId, bool)], floating: Vec<(PaneId, Cell)>) {
        let mut tiled = panes.iter().filter(|&&(_, f)| !f).map(|&(p, _)| p);
        self.assign(root, &mut tiled);
        if floating.is_empty() {
            return;
        }
        if self.c(root).type_ == layout_type::LAYOUT_WINDOWPANE {
            // `layout_replace_with_node`.
            let c = self.c(root);
            let (sx, sy, xoff, yoff) = (c.sx, c.sy, c.xoff, c.yoff);
            let node = self.create_cell(None);
            self.cm(node).type_ = layout_type::LAYOUT_TOPBOTTOM;
            self.set_size(node, sx, sy, xoff, yoff);
            self.cm(root).parent = Some(node);
            self.push_child(node, root);
            self.set_root_id(node);
            root = node;
        }
        for (pane, old) in floating {
            let lc = self.create_cell(Some(root));
            self.set_size(lc, old.sx, old.sy, old.xoff, old.yoff);
            self.set_fg(lc, old.fg);
            self.set_floating(lc, true);
            self.push_child(root, lc);
            self.make_leaf(lc, pane);
        }
    }

    /// Gives the cells under `id` the panes in order (the tiled part of
    /// `layout_assign_fallback`).
    fn assign(&mut self, id: LayoutCellId, panes: &mut impl Iterator<Item = PaneId>) {
        let lc = self.cell(id).expect("a cell in the tree");
        if lc.type_ == layout_type::LAYOUT_WINDOWPANE {
            let pane = panes.next().expect("a pane for every cell");
            self.make_leaf(id, pane);
        } else {
            for child in lc.cells.clone() {
                self.assign(child, panes);
            }
        }
    }

    /// Gives the cells of a JSON layout the panes in list order, by the
    /// cells' indexes (`layout_assign_from_ctx`), and returns what the
    /// layout says of the panes' order.
    fn assign_json(&mut self, cells: &mut [CellCtx], panes: &[(PaneId, bool)]) -> PaneOrder {
        cells.sort_by_key(|c| c.index);
        let mut assigned = Vec::new();
        for (c, &(pane, _)) in cells.iter().zip(panes) {
            self.make_leaf(c.cell, pane);
            assigned.push((pane, *c));
        }

        // The floating panes, top first (`layout_parse_apply_ctx`).
        let mut z: Vec<&(PaneId, CellCtx)> = assigned.iter().filter(|(_, c)| self.c(c.cell).floating).collect();
        z.sort_by_key(|(_, c)| c.zindex);
        let active = assigned.iter().find(|(_, c)| c.active == 1).map(|&(p, _)| p);
        let mut last: Vec<&(PaneId, CellCtx)> = assigned.iter().filter(|(_, c)| c.last >= 0 && c.active != 1).collect();
        last.sort_by_key(|(_, c)| c.last);
        PaneOrder {
            active,
            floating: z.into_iter().map(|&(p, _)| p).collect(),
            last: last.into_iter().map(|&(p, _)| p).collect(),
        }
    }

    /// Builds an old style layout, after its checksum
    /// (`layout_construct`).
    fn construct_v1(&mut self, layout: &[u8]) -> Result<LayoutCellId, String> {
        // A header of four hex digits and a comma, then a layout with that
        // checksum.
        let Some(csum) = header(layout) else {
            return Err("malformed layout header".to_string());
        };
        let layout = &layout[5..];
        if csum != layout_checksum(layout) {
            return Err("invalid layout checksum".to_string());
        }
        let mut pos = 0;
        let Some(lc) = self.construct(None, layout, &mut pos, 0) else {
            return Err("invalid layout".to_string());
        };
        if pos != layout.len() {
            self.free_cell(lc);
            return Err("trailing data".to_string());
        }
        Ok(lc)
    }

    /// Builds a JSON layout (`layout_construct` and `layout_parse_json`),
    /// with what it says of each pane.
    fn construct_json(&mut self, layout: &[u8]) -> Result<(LayoutCellId, Vec<CellCtx>), String> {
        let json = json::parse(layout)?;
        let version = json.find_number("V")?;
        let l = json.find_object("L")?;
        let mut cells = Vec::new();
        let mut active = 0;
        let root = self.construct_json_cell(l, None, &mut cells, &mut active)?;
        let check = if version != 2 {
            Err("version mismatch".to_string())
        } else if active > 1 {
            Err("more than one active pane".to_string())
        } else if cells.is_empty() {
            Err("no panes".to_string())
        } else {
            check_indexes(&cells)
        };
        if let Err(e) = check {
            self.free_cell(root);
            return Err(e);
        }
        Ok((root, cells))
    }

    /// Builds a JSON cell and its children under `parent`
    /// (`layout_parse_json_layout`). Nothing is left built on an error.
    fn construct_json_cell(
        &mut self,
        node: &Json,
        parent: Option<LayoutCellId>,
        cells: &mut Vec<CellCtx>,
        active: &mut u32,
    ) -> Result<LayoutCellId, String> {
        let lc = self.create_cell(parent);
        let n = cells.len();
        let built = self.fill_json_cell(lc, node, cells, active);
        if built.is_err() {
            cells.truncate(n);
            self.free_cell(lc);
        }
        built.map(|()| lc)
    }

    fn fill_json_cell(&mut self, lc: LayoutCellId, node: &Json, cells: &mut Vec<CellCtx>, active: &mut u32) -> Result<(), String> {
        let t = node.find_string("t")?;
        let type_ = match t {
            b"p" => layout_type::LAYOUT_WINDOWPANE,
            b"v" => layout_type::LAYOUT_TOPBOTTOM,
            b"h" => layout_type::LAYOUT_LEFTRIGHT,
            _ => return Err(format!("unknown cell type \"{}\"", String::from_utf8_lossy(t))),
        };
        let size = i64::from(PANE_MINIMUM)..=i64::from(PANE_MAXIMUM);
        let offset = -i64::from(WINDOW_MAXIMUM)..=i64::from(WINDOW_MAXIMUM);
        let sx = node.find_number("w")?;
        if !size.contains(&sx) {
            return Err(format!("invalid width {sx}"));
        }
        let sy = node.find_number("h")?;
        if !size.contains(&sy) {
            return Err(format!("invalid height {sy}"));
        }
        let xoff = node.find_number("x")?;
        if !offset.contains(&xoff) {
            return Err(format!("invalid x-offset {xoff}"));
        }
        let yoff = node.find_number("y")?;
        if !offset.contains(&yoff) {
            return Err(format!("invalid y-offset {yoff}"));
        }
        self.set_size(lc, sx as u32, sy as u32, xoff as i32, yoff as i32);

        if type_ == layout_type::LAYOUT_WINDOWPANE {
            // "I" is ignored.
            if node.find("c").is_some() {
                return Err("panes cannot have children".to_string());
            }
            let index = node.find_number("i")?;
            if !(0..=i64::from(i32::MAX)).contains(&index) {
                return Err(format!("invalid index {index}"));
            }
            let (mut is_active, mut last) = (-1, -1);
            if node.find("a").is_some() {
                is_active = i32::from(node.find_boolean("a")?);
                if is_active == 1 {
                    *active += 1;
                }
            } else if node.find("l").is_some() {
                let l = node.find_number("l")?;
                if !(0..=i64::from(i32::MAX)).contains(&l) {
                    return Err(format!("invalid last {l}"));
                }
                last = l as i32;
            }
            let zindex = if node.find("z").is_some() {
                let z = node.find_number("z")?;
                if !(0..=i64::from(i32::MAX - 1)).contains(&z) {
                    return Err(format!("invalid floating zindex {z}"));
                }
                self.set_floating(lc, true);
                z as i32
            } else {
                i32::MAX
            };
            cells.push(CellCtx {
                cell: lc,
                active: is_active,
                last,
                index: index as i32,
                zindex,
            });
        } else {
            let members = node.find_array("c")?;
            if members.len() < 2 {
                return Err("nodes must have more than one child".to_string());
            }
            self.cm(lc).type_ = type_;
            for member in members {
                let child = self.construct_json_cell(member, Some(lc), cells, active)?;
                self.push_child(lc, child);
            }
        }
        Ok(())
    }

    /// Builds the cell at `*pos` of `layout` and its children, under
    /// `parent`, moving past it (`layout_construct_v1`). `None`, with
    /// nothing built, when it is not a cell: a field that is not as
    /// [`field`] reads it, a size outside 1 to 10000, an offset above
    /// 10000, or cells more than [`MAX_DEPTH`] deep.
    fn construct(
        &mut self,
        parent: Option<LayoutCellId>,
        layout: &[u8],
        pos: &mut usize,
        depth: u32,
    ) -> Option<LayoutCellId> {
        let at = |pos: usize| layout.get(pos).copied().unwrap_or(b'\0');
        if depth > MAX_DEPTH {
            return None;
        }

        // WxH,X,Y: the size and offset, digits only.
        let sx = field(layout, pos, false)?;
        if at(*pos) != b'x' {
            return None;
        }
        *pos += 1;
        let sy = field(layout, pos, false)?;
        if at(*pos) != b',' {
            return None;
        }
        *pos += 1;
        let xoff = field(layout, pos, false)?;
        if at(*pos) != b',' {
            return None;
        }
        *pos += 1;
        let yoff = field(layout, pos, true)?;
        let size = PANE_MINIMUM..=PANE_MAXIMUM;
        if !size.contains(&sx) || !size.contains(&sy) || xoff > WINDOW_MAXIMUM || yoff > WINDOW_MAXIMUM {
            return None;
        }

        // Then the pane, which is skipped: a comma and digits, unless
        // they are the size of the next cell.
        if at(*pos) == b',' {
            let saved = *pos;
            *pos += 1;
            while at(*pos).is_ascii_digit() {
                *pos += 1;
            }
            if at(*pos) == b'x' {
                *pos = saved;
            }
        }

        let lc = self.create_cell(parent);
        self.set_size(lc, sx, sy, xoff as i32, yoff as i32);

        let type_ = match at(*pos) {
            b',' | b'}' | b']' | b'\0' => return Some(lc),
            b'{' => layout_type::LAYOUT_LEFTRIGHT,
            b'[' => layout_type::LAYOUT_TOPBOTTOM,
            _ => {
                self.free_cell(lc);
                return None;
            }
        };
        self.make_node(lc, type_);

        loop {
            *pos += 1;
            let Some(child) = self.construct(Some(lc), layout, pos, depth + 1) else {
                self.free_cell(lc);
                return None;
            };
            self.push_child(lc, child);
            if at(*pos) != b',' {
                break;
            }
        }

        let close = if type_ == layout_type::LAYOUT_LEFTRIGHT { b'}' } else { b']' };
        if at(*pos) != close {
            self.free_cell(lc);
            return None;
        }
        *pos += 1;
        Some(lc)
    }
}

#[cfg(test)]
mod tests {
    use super::{field, header, layout_checksum};

    #[test]
    fn checksum_is_3_8s() {
        // 3.8 takes this layout with this checksum.
        let layout = c"80x24,0,0{40x24,0,0,0,39x24,41,0,1}";
        assert_eq!(layout_checksum(layout.to_bytes()), 0x8205);
    }

    #[test]
    fn checksum_wraps_as_an_unsigned_short() {
        assert_eq!(layout_checksum(&[0xff; 64]), 0xfbfb);
    }

    #[test]
    fn a_field_is_five_digits_unless_it_is_the_last() {
        let read = |s: &[u8], last| {
            let mut pos = 0;
            field(s, &mut pos, last).map(|n| (n, pos))
        };
        assert_eq!(read(b"80x", false), Some((80, 2)));
        assert_eq!(read(b"00080x", false), Some((80, 5)));
        assert_eq!(read(b"000080x", false), None);
        assert_eq!(read(b"000080,", true), Some((8, 6)));
        assert_eq!(read(b"99999", true), Some((99999, 5)));
        assert_eq!(read(b"x", false), None);
        assert_eq!(read(b"", true), None);
    }

    #[test]
    fn header_is_what_sscanf_reads_in_five_bytes() {
        assert_eq!(header(b"8205,80x24"), Some(0x8205));
        assert_eq!(header(b"0x82,80x24"), Some(0x82));
        assert_eq!(header(b"-001,"), Some(0xffff));
        assert_eq!(header(b"\x0bab1,"), Some(0xab1));
        assert_eq!(header(b"82051,"), None);
        assert_eq!(header(b"820,"), None);
        assert_eq!(header(b"82g5,"), None);
        assert_eq!(header(b"8205"), None);
    }
}
