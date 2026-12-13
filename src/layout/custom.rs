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

use super::tree::{Layout, LayoutCellId, LayoutEvent};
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

impl Layout {
    /// The layout under `root` as an old style string (`layout_dump`).
    pub fn dump(&self, root: LayoutCellId) -> String {
        let mut out = String::new();
        self.append(root, &mut out);
        format!("{:04x},{out}", layout_checksum(out.as_bytes()))
    }

    /// Appends cell `id` and its children to `out` (`layout_append`).
    fn append(&self, id: LayoutCellId, out: &mut String) {
        let lc = self.cell(id).expect("a cell in the tree");
        match lc.pane {
            Some(pane) => out.push_str(&format!("{}x{},{},{},{}", lc.sx, lc.sy, lc.xoff, lc.yoff, pane.0)),
            None => out.push_str(&format!("{}x{},{},{}", lc.sx, lc.sy, lc.xoff, lc.yoff)),
        }
        let (open, close) = match lc.type_ {
            layout_type::LAYOUT_LEFTRIGHT => ('{', '}'),
            layout_type::LAYOUT_TOPBOTTOM => ('[', ']'),
            layout_type::LAYOUT_WINDOWPANE => return,
        };
        out.push(open);
        for &child in &lc.cells {
            self.append(child, out);
            out.push(',');
        }
        // The last comma (or with no children the opening bracket) is
        // replaced by the closing bracket.
        out.pop();
        out.push(close);
    }

    /// Whether the children of every node fill it exactly
    /// (`layout_check`).
    fn check_sizes(&self, id: LayoutCellId) -> bool {
        let lc = self.cell(id).expect("a cell in the tree");
        let mut n: u32 = 0;
        match lc.type_ {
            layout_type::LAYOUT_WINDOWPANE => true,
            layout_type::LAYOUT_LEFTRIGHT => {
                for &child in &lc.cells {
                    let c = self.cell(child).expect("a cell in the tree");
                    if c.sy != lc.sy || !self.check_sizes(child) {
                        return false;
                    }
                    n = n.wrapping_add(c.sx + 1);
                }
                n.wrapping_sub(1) == lc.sx
            }
            layout_type::LAYOUT_TOPBOTTOM => {
                for &child in &lc.cells {
                    let c = self.cell(child).expect("a cell in the tree");
                    if c.sx != lc.sx || !self.check_sizes(child) {
                        return false;
                    }
                    n = n.wrapping_add(c.sy + 1);
                }
                n.wrapping_sub(1) == lc.sy
            }
        }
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

    /// Makes `layout` the layout of the window whose panes are `panes`
    /// in list order (`layout_parse`). A layout with more cells than there
    /// are panes loses cells from the bottom right. The error is C's.
    /// The layout is left alone when the string is not taken.
    pub fn parse(&mut self, layout: &[u8], panes: &[PaneId], status: pane_status) -> Result<Vec<LayoutEvent>, String> {
        // A header of four hex digits and a comma, then a layout with that
        // checksum.
        let mut start = 0;
        while layout.get(start).copied().is_some_and(is_space) {
            start += 1;
        }
        let layout = &layout[start..];
        let Some(csum) = header(layout) else {
            return Err("malformed layout header".to_string());
        };
        let layout = &layout[5..];
        if csum != layout_checksum(layout) {
            return Err("invalid layout checksum".to_string());
        }

        // Build the layout.
        let mut pos = 0;
        let Some(lc) = self.construct(None, layout, &mut pos, 0) else {
            return Err("invalid layout".to_string());
        };
        let mut root = Some(lc);
        match self.fit(&mut root, layout, pos, panes.len() as u32, status) {
            Ok(()) => (),
            Err(e) => {
                if let Some(root) = root {
                    self.free_cell(root);
                }
                return Err(e);
            }
        }
        let lc = root.expect("a layout with cells");

        let (sx, sy) = {
            let c = self.cell(lc).expect("the new root");
            (c.sx, c.sy)
        };
        // Resize to the layout size (first, in C), then destroy the old
        // layout and swap to the new.
        let mut events = vec![LayoutEvent::WindowSize { sx, sy }];
        self.free();
        self.set_root_id(lc);

        // Assign the panes into the cells.
        let mut panes = panes.iter().copied();
        self.assign(lc, &mut panes);

        // Update the pane offsets and sizes.
        self.fix_offsets();
        events.extend([LayoutEvent::FixPanes { skip: None }, LayoutEvent::RecalculateSizes, LayoutEvent::Changed]);
        Ok(events)
    }

    /// The checks of `layout_parse` on a tree that has been built: no
    /// trailing data, cells for exactly `npanes` panes, the sizes adding
    /// up. Cells are closed from the bottom right while there are more
    /// than panes.
    fn fit(
        &mut self,
        root: &mut Option<LayoutCellId>,
        layout: &[u8],
        pos: usize,
        npanes: u32,
        status: pane_status,
    ) -> Result<(), String> {
        if pos != layout.len() {
            return Err("trailing data".to_string());
        }

        // Check this window will fit into the layout.
        loop {
            let lc = root.expect("a layout with cells");
            let ncells = self.count_cells(lc, false);
            if npanes > ncells {
                return Err(format!("have {npanes} panes but need {ncells}"));
            }
            if npanes == ncells {
                break;
            }
            // Fewer panes than cells: close the bottom right.
            let child = self.find_bottomright(lc);
            self.destroy_cell(child, root, status);
        }

        // It appears older versions of tmux were able to generate
        // layouts with an incorrect top cell size: if it is larger than
        // the top child then correct that (if this is still wrong the
        // check catches it).
        let lc = root.expect("a layout with cells");
        let (mut sx, mut sy) = (0u32, 0u32);
        let c = self.cell(lc).expect("the new root");
        match c.type_ {
            layout_type::LAYOUT_WINDOWPANE => (),
            layout_type::LAYOUT_LEFTRIGHT => {
                for &child in &c.cells {
                    let child = self.cell(child).expect("a cell in the tree");
                    sy = child.sy + 1;
                    sx += child.sx + 1;
                }
            }
            layout_type::LAYOUT_TOPBOTTOM => {
                for &child in &c.cells {
                    let child = self.cell(child).expect("a cell in the tree");
                    sx = child.sx + 1;
                    sy += child.sy + 1;
                }
            }
        }
        if c.type_ != layout_type::LAYOUT_WINDOWPANE && (c.sx != sx || c.sy != sy) {
            let (xoff, yoff) = (c.xoff, c.yoff);
            self.set_size(lc, sx - 1, sy - 1, xoff, yoff);
        }

        // Check the new layout.
        if !self.check_sizes(lc) {
            return Err("size mismatch after applying layout".to_string());
        }
        Ok(())
    }

    /// Gives the cells under `id` the panes in order (`layout_assign`).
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
