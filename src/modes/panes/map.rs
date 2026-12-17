// Copyright (c) 2026 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! What panes-mode draws, worked out from plain values (3.8's
//! window-panes.c without floating panes): where each pane goes on the
//! map, which cells are borders and of what kind, how a pane's number is
//! laid out, and which pane a key or a click picks.
//!
//! The map is the mode's screen, `dsx` by `dsy`. The window's layout is
//! `osx` by `osy`. When the layout is bigger than the screen in either
//! direction every position is scaled by `d / o`, otherwise positions
//! are kept as they are.

#![forbid(unsafe_code)]

use crate::keys::codes::{KEYC_MASK_KEY, KEYC_MASK_MODIFIERS, KeyCode};
use crate::modes::clock::WINDOW_CLOCK_TABLE;
use crate::window::PaneId;
use crate::window::border::CellType;

/// A cell of the window's layout, as the map reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapCell {
    pub kind: MapCellKind,
    pub xoff: u32,
    pub yoff: u32,
    pub sx: u32,
    pub sy: u32,
}

/// What a layout cell holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MapCellKind {
    /// A pane.
    Pane,
    /// Cells side by side, left to right.
    LeftRight(Vec<MapCell>),
    /// Cells one above the other, top to bottom.
    TopBottom(Vec<MapCell>),
}

/// A pane of the window, in the window's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapPane {
    pub id: PaneId,
    /// Its index (pane-base-index counted), None when it has none.
    pub index: Option<u32>,
    /// Whether it is shown: every pane of a zoomed window counts.
    pub visible: bool,
    /// Its layout cell before a zoom, None for a pane without one.
    pub cell: Option<(u32, u32, u32, u32)>,
    /// Whether its cell gives a line to the pane status line
    /// (`layout_add_horizontal_border` with the window's status).
    pub status_border: bool,
}

/// Where the window's pane status lines are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusAt {
    Off,
    Top,
    Bottom,
}

/// A rectangle on the map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub sx: u32,
    pub sy: u32,
}

/// The sizes the map scales between.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scale {
    /// The layout's size.
    pub osx: u32,
    pub osy: u32,
    /// The map's size.
    pub dsx: u32,
    pub dsy: u32,
}

impl Scale {
    /// A column of the layout on the map (`window_panes_map_x`).
    fn x(self, x: u32) -> i64 {
        if self.osx <= self.dsx {
            i64::from(x)
        } else {
            i64::from(x) * i64::from(self.dsx) / i64::from(self.osx)
        }
    }

    /// A line of the layout on the map (`window_panes_map_y`).
    fn y(self, y: u32) -> i64 {
        if self.osy <= self.dsy {
            i64::from(y)
        } else {
            i64::from(y) * i64::from(self.dsy) / i64::from(self.osy)
        }
    }

    /// Whether the layout fits on the map as it is, so panes are copied
    /// and not drawn as a preview.
    pub fn fits(self) -> bool {
        self.osx <= self.dsx && self.osy <= self.dsy
    }
}

/// Where pane `cell` goes on the map, less the line of its pane status
/// line, or None when nothing of it is left (`window_panes_get_geometry`).
pub fn pane_area(cell: (u32, u32, u32, u32), status_border: bool, status: StatusAt, scale: Scale) -> Option<Area> {
    let Scale { osx, osy, dsx, dsy } = scale;
    if osx == 0 || osy == 0 || dsx == 0 || dsy == 0 {
        return None;
    }
    let (xoff, yoff, csx, csy) = cell;
    let (x, y, mut x2, mut y2) = if scale.fits() {
        (xoff, yoff, xoff + csx, yoff + csy)
    } else {
        // The products are in u64: u_int arithmetic in C, which a
        // layout never makes wrap.
        let map = |v: u32, d: u32, o: u32| (u64::from(v) * u64::from(d) / u64::from(o)) as u32;
        (
            map(xoff, dsx, osx),
            map(yoff, dsy, osy),
            map(xoff + csx, dsx, osx),
            map(yoff + csy, dsy, osy),
        )
    };
    if x >= dsx || y >= dsy {
        return None;
    }
    if x2 <= x {
        x2 = x + 1;
    }
    if y2 <= y {
        y2 = y + 1;
    }
    let (x2, y2) = (x2.min(dsx), y2.min(dsy));
    let (mut y, sx, mut sy) = (y, x2 - x, y2 - y);
    if sx == 0 || sy == 0 {
        return None;
    }
    if status_border && sy > 1 {
        if status == StatusAt::Top {
            y += 1;
        }
        sy -= 1;
    }
    Some(Area { x, y, sx, sy })
}

/// The directions a border cell joins to.
const L: u8 = 0x1;
const R: u8 = 0x2;
const U: u8 = 0x4;
const D: u8 = 0x8;

/// The border cells of a map, as the directions each joins to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BorderMap {
    sx: u32,
    sy: u32,
    map: Vec<u8>,
}

impl BorderMap {
    fn new(sx: u32, sy: u32) -> Self {
        BorderMap {
            sx,
            sy,
            map: vec![0; sx as usize * sy as usize],
        }
    }

    fn at(&self, x: i64, y: i64) -> u8 {
        self.map[(y * i64::from(self.sx) + x) as usize]
    }

    /// `window_panes_mark_border`.
    fn mark(&mut self, x: i64, y: i64, mask: u8) {
        if x >= 0 && y >= 0 && x < i64::from(self.sx) && y < i64::from(self.sy) {
            self.map[(y * i64::from(self.sx) + x) as usize] |= mask;
        }
    }

    /// A vertical line from `y` up to `y2` at `x` (`window_panes_mark_vline`).
    fn vline(&mut self, x: i64, y: i64, y2: i64) {
        if x < 0 || x >= i64::from(self.sx) || y2 <= y {
            return;
        }
        let (y, y2) = (y.max(0), y2.min(i64::from(self.sy)));
        for yy in y..y2 {
            let mut mask = 0;
            if yy > y {
                mask |= U;
            }
            if yy + 1 < y2 {
                mask |= D;
            }
            if mask == 0 {
                mask = U | D;
            }
            self.mark(x, yy, mask);
        }
    }

    /// A horizontal line from `x` up to `x2` at `y` (`window_panes_mark_hline`).
    fn hline(&mut self, x: i64, x2: i64, y: i64) {
        if y < 0 || y >= i64::from(self.sy) || x2 <= x {
            return;
        }
        let (x, x2) = (x.max(0), x2.min(i64::from(self.sx)));
        for xx in x..x2 {
            let mut mask = 0;
            if xx > x {
                mask |= L;
            }
            if xx + 1 < x2 {
                mask |= R;
            }
            if mask == 0 {
                mask = L | R;
            }
            self.mark(xx, y, mask);
        }
    }

    /// The lines between neighbouring cells (`window_panes_mark_borders_cell`).
    fn cell_lines(&mut self, lc: &MapCell, scale: Scale) {
        let (children, across) = match &lc.kind {
            MapCellKind::Pane => return,
            MapCellKind::LeftRight(children) => (children, true),
            MapCellKind::TopBottom(children) => (children, false),
        };
        for (i, child) in children.iter().enumerate() {
            self.cell_lines(child, scale);
            if i + 1 == children.len() {
                continue;
            }
            if across {
                let x = scale.x(child.xoff + child.sx);
                self.vline(x, scale.y(lc.yoff), scale.y(lc.yoff + lc.sy));
            } else {
                let y = scale.y(child.yoff + child.sy);
                self.hline(scale.x(lc.xoff), scale.x(lc.xoff + lc.sx), y);
            }
        }
    }

    /// Where a line between cells meets a line that crosses its end,
    /// both get the direction to the other
    /// (`window_panes_mark_border_joins_cell`).
    fn cell_joins(&mut self, lc: &MapCell, scale: Scale) {
        let (children, across) = match &lc.kind {
            MapCellKind::Pane => return,
            MapCellKind::LeftRight(children) => (children, true),
            MapCellKind::TopBottom(children) => (children, false),
        };
        let (sx, sy) = (i64::from(self.sx), i64::from(self.sy));
        for (i, child) in children.iter().enumerate() {
            self.cell_joins(child, scale);
            if i + 1 == children.len() {
                continue;
            }
            if across {
                let x = scale.x(child.xoff + child.sx);
                let (y, y2) = (scale.y(lc.yoff), scale.y(lc.yoff + lc.sy));
                if x < 0 || x >= sx {
                    continue;
                }
                if y > 0 && self.at(x, y - 1) & (L | R) != 0 {
                    self.mark(x, y - 1, D);
                    self.mark(x, y, U);
                }
                if y2 < sy && self.at(x, y2) & (L | R) != 0 {
                    self.mark(x, y2, U);
                    self.mark(x, y2 - 1, D);
                }
            } else {
                let (x, x2) = (scale.x(lc.xoff), scale.x(lc.xoff + lc.sx));
                let y = scale.y(child.yoff + child.sy);
                if y < 0 || y >= sy {
                    continue;
                }
                if x > 0 && self.at(x - 1, y) & (U | D) != 0 {
                    self.mark(x - 1, y, R);
                    self.mark(x, y, L);
                }
                if x2 < sx && self.at(x2, y) & (U | D) != 0 {
                    self.mark(x2, y, L);
                    self.mark(x2 - 1, y, R);
                }
            }
        }
    }

    /// The borders of a window on a map of `scale.dsx` by `scale.dsy`:
    /// the lines between cells, the pane status lines, then the joins
    /// (`window_panes_draw_borders` before it draws).
    pub fn build(root: &MapCell, panes: &[MapPane], status: StatusAt, scale: Scale) -> Self {
        let mut map = BorderMap::new(scale.dsx, scale.dsy);
        if scale.dsx == 0 || scale.dsy == 0 {
            return map;
        }
        map.cell_lines(root, scale);
        if status != StatusAt::Off {
            for pane in panes {
                let Some((xoff, yoff, sx, sy)) = pane.cell else { continue };
                if !pane.visible || !pane.status_border {
                    continue;
                }
                let (x, x2) = (scale.x(xoff), scale.x(xoff + sx));
                let y = if status == StatusAt::Top {
                    scale.y(yoff)
                } else {
                    scale.y(yoff + sy) - 1
                };
                map.hline(x, x2, y);
            }
        }
        map.cell_joins(root, scale);
        map
    }

    /// Every border cell with its kind, row by row
    /// (`window_panes_border_cell_type`).
    pub fn cells(&self) -> impl Iterator<Item = (u32, u32, CellType)> + '_ {
        self.map.iter().enumerate().filter(|(_, m)| **m != 0).map(|(i, &m)| {
            let (x, y) = (i as u32 % self.sx, i as u32 / self.sx);
            (x, y, border_cell_type(m))
        })
    }
}

/// The character a border cell joining to the directions of `mask` is
/// drawn with.
fn border_cell_type(mask: u8) -> CellType {
    match mask {
        m if m == L | R | U | D => CellType::Join,
        m if m == L | R | U => CellType::BottomJoin,
        m if m == L | R | D => CellType::TopJoin,
        m if m == L | R || m == L || m == R => CellType::LeftRight,
        m if m == L | U | D => CellType::RightJoin,
        m if m == L | U => CellType::BottomRight,
        m if m == L | D => CellType::TopRight,
        m if m == R | U | D => CellType::LeftJoin,
        m if m == R | U => CellType::BottomLeft,
        m if m == R | D => CellType::TopLeft,
        m if m == U | D || m == U || m == D => CellType::TopBottom,
        _ => CellType::Outside,
    }
}

/// How a pane's number is drawn in its area (`window_panes_draw_number`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NumberLook {
    /// The area is narrower than the number: nothing.
    None,
    /// Too small for big digits: the number (and its letter after a
    /// space when there is room) as text at `at`, then the format at the
    /// area's top left when `format`.
    Small { at: (u32, u32), text: String, format: bool },
    /// Big digits: the cells to paint in the number's colour, then the
    /// format at the area's top left when `format`, then the letter.
    Big {
        cells: Vec<(u32, u32)>,
        format: bool,
        letter: Option<((u32, u32), char)>,
    },
}

/// Lays out number `pane` in `area`. `has_format` is whether
/// display-panes-format is not empty. Panes 10 to 34 also have a letter,
/// a for 10 on, which picks them.
pub fn number_look(pane: u32, area: Area, has_format: bool) -> NumberLook {
    let Area { x, y, sx, sy } = area;
    let digits = pane.to_string();
    let len = digits.len() as u32;
    let letter = (10..35).contains(&pane).then(|| char::from(b'a' + (pane - 10) as u8));
    let llen = u32::from(letter.is_some());
    if sx < len {
        return NumberLook::None;
    }

    let mut width = len * 6 - 1;
    if sx < width || sy < if has_format { 7 } else { 5 } {
        width = len;
        let mut text = digits;
        if let Some(letter) = letter
            && sx > len + llen
        {
            width += llen + 1;
            text.push(' ');
            text.push(letter);
        }
        return NumberLook::Small {
            at: (x + (sx - width) / 2, y + sy / 2),
            text,
            format: has_format && sy > 1,
        };
    }

    let mut px = (sx - width) / 2;
    let py = (sy - 5) / 2;
    let mut cells = Vec::new();
    for digit in digits.bytes() {
        let shape = &WINDOW_CLOCK_TABLE[usize::from(digit - b'0')];
        for (j, row) in shape.iter().enumerate() {
            for (i, on) in row.iter().enumerate() {
                if *on != 0 {
                    cells.push((x + px + i as u32, y + py + j as u32));
                }
            }
        }
        px += 6;
    }
    // C returns before the format and the letter here.
    if sy <= 6 {
        return NumberLook::Big {
            cells,
            format: false,
            letter: None,
        };
    }
    NumberLook::Big {
        cells,
        format: true,
        letter: letter.map(|l| ((x + px - llen - 1, y + py + 5), l)),
    }
}

/// The index of the pane a key picks: a digit, or a letter without
/// modifiers for 10 on (`window_panes_key_pane`).
pub fn key_index(key: KeyCode) -> Option<u32> {
    if (KeyCode::from(b'0')..=KeyCode::from(b'9')).contains(&key) {
        return Some((key - KeyCode::from(b'0')) as u32);
    }
    if key & KEYC_MASK_MODIFIERS != 0 {
        return None;
    }
    let key = key & KEYC_MASK_KEY;
    (KeyCode::from(b'a')..=KeyCode::from(b'z'))
        .contains(&key)
        .then(|| 10 + (key - KeyCode::from(b'a')) as u32)
}

/// The areas panes were drawn in, in the order they were drawn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Areas(Vec<(PaneId, Area)>);

impl Areas {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn push(&mut self, pane: PaneId, area: Area) {
        self.0.push((pane, area));
    }

    /// The pane drawn last at `x`, `y` (`window_panes_find_pane`).
    pub fn find(&self, x: u32, y: u32) -> Option<PaneId> {
        self.0
            .iter()
            .rev()
            .find(|(_, a)| x >= a.x && x < a.x + a.sx && y >= a.y && y < a.y + a.sy)
            .map(|(id, _)| *id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::codes::KEYC_META;
    use crate::window::border::CELL_BORDERS;

    /// Three panes as `tests/display_panes.rs` makes them in a 40 by 12
    /// window: one on the left, two on the right one above the other.
    fn three() -> (MapCell, Vec<MapPane>) {
        let cell = |xoff, yoff, sx, sy| MapCell {
            kind: MapCellKind::Pane,
            xoff,
            yoff,
            sx,
            sy,
        };
        let root = MapCell {
            kind: MapCellKind::LeftRight(vec![
                cell(0, 0, 20, 12),
                MapCell {
                    kind: MapCellKind::TopBottom(vec![cell(21, 0, 19, 6), cell(21, 7, 19, 5)]),
                    xoff: 21,
                    yoff: 0,
                    sx: 19,
                    sy: 12,
                },
            ]),
            xoff: 0,
            yoff: 0,
            sx: 40,
            sy: 12,
        };
        let pane = |id, index, cell| MapPane {
            id: PaneId(id),
            index: Some(index),
            visible: true,
            cell: Some(cell),
            status_border: false,
        };
        let panes = vec![
            pane(0, 0, (0, 0, 20, 12)),
            pane(1, 1, (21, 0, 19, 6)),
            pane(2, 2, (21, 7, 19, 5)),
        ];
        (root, panes)
    }

    /// The map as text: border characters from `CELL_BORDERS`, dots
    /// elsewhere.
    fn picture(map: &BorderMap) -> Vec<String> {
        let mut rows = vec![vec![b'.'; map.sx as usize]; map.sy as usize];
        for (x, y, kind) in map.cells() {
            rows[y as usize][x as usize] = CELL_BORDERS[kind as usize];
        }
        rows.into_iter().map(|r| String::from_utf8(r).unwrap()).collect()
    }

    const SAME: Scale = Scale {
        osx: 40,
        osy: 12,
        dsx: 40,
        dsy: 12,
    };

    #[test]
    fn borders_of_three_panes_as_3_8_draws_them() {
        let (root, panes) = three();
        let map = BorderMap::build(&root, &panes, StatusAt::Off, SAME);
        let rows = picture(&map);
        // 3.8 draws a straight line down and a line to the right that
        // joins it (tests/display_panes.rs, the map of three panes).
        assert_eq!(rows[0], "....................x...................");
        assert_eq!(rows[6], "....................tqqqqqqqqqqqqqqqqqqq");
        assert_eq!(rows[11], "....................x...................");
    }

    #[test]
    fn a_status_line_at_the_top_marks_a_line_over_each_top_pane() {
        let (root, mut panes) = three();
        panes[0].status_border = true;
        panes[1].status_border = true;
        let rows = picture(&BorderMap::build(&root, &panes, StatusAt::Top, SAME));
        // The line between the panes starts on row 0 and is not joined
        // to the status lines there: C joins only above and below it.
        assert_eq!(rows[0], "qqqqqqqqqqqqqqqqqqqqxqqqqqqqqqqqqqqqqqqq");
        assert_eq!(rows[1], "....................x...................");
    }

    #[test]
    fn areas_are_scaled_when_the_layout_is_bigger() {
        let scale = Scale {
            osx: 80,
            osy: 24,
            dsx: 40,
            dsy: 12,
        };
        assert_eq!(
            pane_area((41, 13, 39, 11), false, StatusAt::Off, scale),
            Some(Area { x: 20, y: 6, sx: 20, sy: 6 })
        );
        // A one column pane keeps one column.
        assert_eq!(
            pane_area((0, 0, 1, 24), false, StatusAt::Off, scale),
            Some(Area { x: 0, y: 0, sx: 1, sy: 12 })
        );
        // A pane status line at the bottom takes the last line.
        assert_eq!(
            pane_area((0, 0, 40, 12), true, StatusAt::Bottom, SAME),
            Some(Area { x: 0, y: 0, sx: 40, sy: 11 })
        );
        assert_eq!(
            pane_area((0, 0, 40, 12), true, StatusAt::Top, SAME),
            Some(Area { x: 0, y: 1, sx: 40, sy: 11 })
        );
        assert_eq!(pane_area((40, 0, 4, 4), false, StatusAt::Off, SAME), None);
    }

    #[test]
    fn numbers_big_and_small() {
        // 3.8 draws 0 in the left pane of 20 by 12 with five rows of big
        // digits from row 3 at column 7.
        let NumberLook::Big { cells, format, letter } = number_look(0, Area { x: 0, y: 0, sx: 20, sy: 12 }, true) else {
            panic!()
        };
        assert_eq!(cells[0], (7, 3));
        assert!(format && letter.is_none());
        // 19 by 5 with a format is too low: the number as text.
        assert_eq!(
            number_look(2, Area { x: 21, y: 7, sx: 19, sy: 5 }, true),
            NumberLook::Small {
                at: (30, 9),
                text: "2".into(),
                format: true
            }
        );
        assert_eq!(
            number_look(10, Area { x: 0, y: 0, sx: 6, sy: 2 }, false),
            NumberLook::Small {
                at: (1, 1),
                text: "10 a".into(),
                format: false
            }
        );
        assert_eq!(number_look(10, Area { x: 0, y: 0, sx: 1, sy: 2 }, false), NumberLook::None);
        // Big digits with a letter under the last digit.
        let NumberLook::Big { letter, .. } = number_look(11, Area { x: 0, y: 0, sx: 20, sy: 9 }, false) else {
            panic!()
        };
        // Two digits of 11 columns from column 4 end at 16: the letter
        // is at 16 less 2.
        assert_eq!(letter, Some(((14, 7), 'b')));
        // Six rows: no format and no letter.
        let NumberLook::Big { format, letter, .. } = number_look(11, Area { x: 0, y: 0, sx: 20, sy: 6 }, false) else {
            panic!()
        };
        assert!(!format && letter.is_none());
    }

    #[test]
    fn keys_pick_panes() {
        assert_eq!(key_index(KeyCode::from(b'0')), Some(0));
        assert_eq!(key_index(KeyCode::from(b'9')), Some(9));
        assert_eq!(key_index(KeyCode::from(b'a')), Some(10));
        assert_eq!(key_index(KeyCode::from(b'z')), Some(35));
        assert_eq!(key_index(KeyCode::from(b'A')), None);
        assert_eq!(key_index(KeyCode::from(b'a') | KEYC_META), None);
    }

    #[test]
    fn a_click_finds_the_pane_drawn_last() {
        let mut areas = Areas::default();
        areas.push(PaneId(1), Area { x: 0, y: 0, sx: 10, sy: 10 });
        areas.push(PaneId(2), Area { x: 5, y: 5, sx: 10, sy: 10 });
        assert_eq!(areas.find(6, 6), Some(PaneId(2)));
        assert_eq!(areas.find(1, 1), Some(PaneId(1)));
        assert_eq!(areas.find(20, 20), None);
    }
}
