//! What a client shows of a window, as spans (the scene of tmux 3.8's
//! screen-redraw.c).
//!
//! A scene covers the part of a client that shows the window: panes,
//! their borders and status lines, scrollbars and what lies outside the
//! window. The client's own status line and overlays are not in it. For
//! every visible line it holds spans: runs of cells that are drawn the
//! same way. A span says what kind of cells these are and what is needed
//! to draw them (which pane, where in it, which panes a border touches).
//! Styles and contents are not in the scene, they are worked out when it
//! is drawn, so a scene stays good until the layout, the offset or the
//! size changes.
//!
//! A scene is built in two stages, as in tmux. First every visible cell
//! gets its data in a grid: each pane, from the bottom of the stack up,
//! marks its inside, its borders (a border cell may belong to several
//! panes, each adds its side), its status line and its scrollbar.
//! Then neighbours with data that draws alike are joined into spans.
//!
//! Nothing here knows a pane or a client. The input is plain values and
//! panes are numbers.
#![forbid(unsafe_code)]

use crate::window_visible::PaneRect;
use crate::{cell_type, layout_type, pane_border_indicator, pane_lines, pane_status};

/// Border connections of a cell to its neighbours.
pub const BORDER_L: u8 = 0x1;
/// See [`BORDER_L`].
pub const BORDER_R: u8 = 0x2;
/// See [`BORDER_L`].
pub const BORDER_U: u8 = 0x4;
/// See [`BORDER_L`].
pub const BORDER_D: u8 = 0x8;

/// The kinds of span, in the order a line is drawn in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpanType {
    /// Inside a pane.
    Pane,
    /// Outside the window.
    Outside,
    /// Inside the window but nothing is there.
    Empty,
    /// A pane's status line.
    Status,
    /// A pane border.
    Border,
    /// A pane's scrollbar.
    Scrollbar,
    /// The window's menu.
    Menu,
}

impl SpanType {
    /// Every kind, in drawing order.
    pub const ALL: [SpanType; 7] = [
        SpanType::Pane,
        SpanType::Outside,
        SpanType::Empty,
        SpanType::Status,
        SpanType::Border,
        SpanType::Scrollbar,
        SpanType::Menu,
    ];
}

/// What a border cell knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Border {
    /// The pane above the cell (the cell is in that pane's bottom
    /// border).
    pub top: Option<u32>,
    /// The pane below.
    pub bottom: Option<u32>,
    /// The pane to the left.
    pub left: Option<u32>,
    /// The pane to the right.
    pub right: Option<u32>,
    /// The pane whose style colours the cell, when the scene decides it:
    /// with two panes each gives its colour to half of the border
    /// between them.
    pub style: Option<u32>,
    /// Which border character.
    pub cell_type: cell_type,
    /// The connections the character was worked out from.
    pub mask: u8,
    /// The line style of the pane on each side.
    pub top_lines: pane_lines,
    /// See `top_lines`.
    pub bottom_lines: pane_lines,
    /// See `top_lines`.
    pub left_lines: pane_lines,
    /// See `top_lines`.
    pub right_lines: pane_lines,
    /// Whether an arrow that points at the active pane goes here.
    pub arrow: bool,
}

impl Border {
    /// A border cell that nothing has marked yet.
    const NEW: Border = Border {
        top: None,
        bottom: None,
        left: None,
        right: None,
        style: None,
        cell_type: cell_type::CELL_OUTSIDE,
        mask: 0,
        top_lines: pane_lines::PANE_LINES_SINGLE,
        bottom_lines: pane_lines::PANE_LINES_SINGLE,
        left_lines: pane_lines::PANE_LINES_SINGLE,
        right_lines: pane_lines::PANE_LINES_SINGLE,
        arrow: false,
    };

    /// Whether the cell is next to `pane` (`redraw_data_has_pane`).
    pub fn has_pane(&self, pane: u32) -> bool {
        [self.top, self.bottom, self.left, self.right].contains(&Some(pane))
    }
}

/// What the cells of a span are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpanData {
    /// Cells of a pane, from column `px` of its row `py`.
    Pane {
        /// The pane.
        pane: u32,
        /// Column in the pane of the span's first cell.
        px: u32,
        /// Row in the pane.
        py: u32,
    },
    /// Outside the window.
    Outside,
    /// Inside the window, with nothing there.
    Empty,
    /// Cells of a pane's status line, from column `offset` of it.
    Status {
        /// The pane.
        pane: u32,
        /// Column in the status line of the span's first cell.
        offset: u32,
        /// The border character under the status line.
        cell_type: cell_type,
    },
    /// Border cells.
    Border(Border),
    /// Cells of a pane's scrollbar.
    Scrollbar {
        /// The pane.
        pane: u32,
        /// Row within the scrollbar.
        y: u32,
        /// Height of the scrollbar.
        height: u32,
        /// Whether it is left of the pane.
        left: bool,
        /// Whether it lies over the pane's last columns.
        overlay: bool,
    },
    /// Cells of the window's menu, from column `px` of its row `py`.
    Menu {
        /// Column in the menu of the span's first cell.
        px: u32,
        /// Row in the menu.
        py: u32,
    },
}

impl SpanData {
    /// The kind of span this is.
    pub fn kind(&self) -> SpanType {
        match self {
            SpanData::Pane { .. } => SpanType::Pane,
            SpanData::Outside => SpanType::Outside,
            SpanData::Empty => SpanType::Empty,
            SpanData::Status { .. } => SpanType::Status,
            SpanData::Border(_) => SpanType::Border,
            SpanData::Scrollbar { .. } => SpanType::Scrollbar,
            SpanData::Menu { .. } => SpanType::Menu,
        }
    }

    /// Whether the cell with data `next` right of a cell with this data
    /// goes into the same span (`redraw_compare_data`).
    fn joins(&self, next: &SpanData) -> bool {
        match (self, next) {
            (
                SpanData::Pane { pane, px, py },
                SpanData::Pane {
                    pane: pane2,
                    px: px2,
                    py: py2,
                },
            ) => pane == pane2 && py == py2 && px + 1 == *px2,
            // An arrow is a span of its own.
            (SpanData::Border(a), SpanData::Border(b)) => a == b && !a.arrow,
            (
                SpanData::Status {
                    pane,
                    offset,
                    cell_type,
                },
                SpanData::Status {
                    pane: pane2,
                    offset: offset2,
                    cell_type: cell_type2,
                },
            ) => pane == pane2 && offset + 1 == *offset2 && cell_type == cell_type2,
            (SpanData::Scrollbar { .. }, SpanData::Scrollbar { .. }) => self == next,
            (SpanData::Menu { px, py }, SpanData::Menu { px: px2, py: py2 }) => py == py2 && px + 1 == *px2,
            (SpanData::Outside, SpanData::Outside) | (SpanData::Empty, SpanData::Empty) => true,
            _ => false,
        }
    }
}

/// A run of cells on one line that are drawn the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// Column of the first cell, in the scene.
    pub x: u32,
    /// How many cells.
    pub width: u32,
    /// What they are. For data with a position (a pane's column, a
    /// status line's offset) it is that of the first cell.
    pub data: SpanData,
}

/// The spans of one visible line, kept by kind.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    spans: [Vec<Span>; 7],
}

impl Line {
    /// The spans of one kind, from left to right.
    pub fn spans(&self, kind: SpanType) -> &[Span] {
        &self.spans[kind as usize]
    }
}

/// A pane as the scene needs it.
#[derive(Clone, Copy, Debug)]
pub struct ScenePane {
    /// Where the pane is in its window. `scrollbar` is the columns its
    /// scrollbar takes, 0 without one.
    pub rect: PaneRect,
    /// The style of its border lines.
    pub lines: pane_lines,
    /// Where its status line is.
    pub status: pane_status,
    /// Whether its scrollbar lies over its own last columns and takes
    /// no room beside it.
    pub scrollbar_overlay: bool,
}

/// What a scene is built from.
#[derive(Clone, Debug)]
pub struct SceneInput {
    /// The window's width.
    pub wsx: u32,
    /// The window's height.
    pub wsy: u32,
    /// Column of the window that the scene's first column shows.
    pub ox: u32,
    /// Row of the window that the scene's first row shows.
    pub oy: u32,
    /// Width of the scene. Wider than what is left of the window when
    /// the client is.
    pub sx: u32,
    /// Height of the scene.
    pub sy: u32,
    /// The pane-border-indicators option.
    pub indicators: pane_border_indicator,
    /// Whether scrollbars are left of their panes.
    pub scrollbars_left: bool,
    /// The panes from the bottom of the stack up.
    pub panes: Vec<ScenePane>,
    /// When the window has exactly two tiled panes side by side or one
    /// above the other: which of the two (`redraw_check_two_pane_colours`).
    pub two_panes: Option<layout_type>,
    /// The window's menu as column, row, width and height in the window.
    pub menu: Option<(i32, i32, u32, u32)>,
}

/// The spans of a client's view of a window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scene {
    lines: Vec<Line>,
    /// Width in columns.
    pub sx: u32,
    /// Height in lines.
    pub sy: u32,
    /// Column of the window that the first column shows.
    pub ox: u32,
    /// Row of the window that the first row shows.
    pub oy: u32,
}

/// The border character for a set of connections
/// (`redraw_get_cell_type`).
fn cell_type_of(mask: u8) -> cell_type {
    const L: u8 = BORDER_L;
    const R: u8 = BORDER_R;
    const U: u8 = BORDER_U;
    const D: u8 = BORDER_D;
    match mask {
        m if m == L | R | U | D => cell_type::CELL_JOIN,
        m if m == L | R | U => cell_type::CELL_BOTTOMJOIN,
        m if m == L | R | D => cell_type::CELL_TOPJOIN,
        m if m == L | R || m == L || m == R => cell_type::CELL_LEFTRIGHT,
        m if m == L | U | D => cell_type::CELL_RIGHTJOIN,
        m if m == L | U => cell_type::CELL_BOTTOMRIGHT,
        m if m == L | D => cell_type::CELL_TOPRIGHT,
        m if m == R | U | D => cell_type::CELL_LEFTJOIN,
        m if m == R | U => cell_type::CELL_BOTTOMLEFT,
        m if m == R | D => cell_type::CELL_TOPLEFT,
        m if m == U | D || m == U || m == D => cell_type::CELL_TOPBOTTOM,
        _ => cell_type::CELL_OUTSIDE,
    }
}

/// The grid of cells a scene is built in.
struct Build<'a> {
    input: &'a SceneInput,
    cells: Vec<SpanData>,
}

impl Build<'_> {
    /// The cell for a position in the window, when the scene shows it
    /// (`redraw_window_to_scene`). The column right of the window and
    /// the row below it count, a border may be there.
    fn at(&self, wx: i32, wy: i32) -> Option<usize> {
        let i = self.input;
        if wx < 0 || wy < 0 {
            return None;
        }
        let (wx, wy) = (wx as u32, wy as u32);
        if wx > i.wsx || wy > i.wsy || wx < i.ox || wy < i.oy {
            return None;
        }
        let (x, y) = (wx - i.ox, wy - i.oy);
        if x >= i.sx || y >= i.sy {
            return None;
        }
        Some((y * i.sx + x) as usize)
    }

    /// The cell for a position in a pane. A floating pane is cut at the
    /// edge of the window (`redraw_pane_to_scene`).
    fn at_pane(&self, r: &PaneRect, px: u32, py: u32) -> Option<usize> {
        let (wsx, wsy) = (self.input.wsx as i32, self.input.wsy as i32);
        let wx = r.xoff.wrapping_add(px as i32);
        let wy = r.yoff.wrapping_add(py as i32);
        if r.floating {
            let left = r.xoff - 1;
            let right = r.xoff.wrapping_add(r.sx as i32);
            let top = r.yoff - 1;
            let bottom = r.yoff.wrapping_add(r.sy as i32);
            if (left < 0 && wx < 0) || (right > wsx && wx >= wsx) || (top < 0 && wy < 0) || (bottom > wsy && wy >= wsy)
            {
                return None;
            }
        }
        self.at(wx, wy)
    }

    /// Marks the cells of a pane (`redraw_mark_pane_inside`).
    fn mark_inside(&mut self, p: &ScenePane) {
        let r = &p.rect;
        for py in 0..r.sy {
            for px in 0..r.sx {
                if let Some(at) = self.at_pane(r, px, py) {
                    self.cells[at] = SpanData::Pane { pane: r.id, px, py };
                }
            }
        }
    }

    /// Marks the cells of a pane's scrollbar, `sb_w` columns wide
    /// (`redraw_mark_pane_scrollbar`).
    fn mark_scrollbar(&mut self, p: &ScenePane, sb_w: i32, left: bool, overlay: bool) {
        if sb_w == 0 {
            return;
        }
        let r = &p.rect;
        let (sx, ex) = if overlay && left {
            (r.xoff, r.xoff + sb_w - 1)
        } else if overlay {
            let ex = r.xoff + r.sx as i32 - 1;
            (ex - sb_w + 1, ex)
        } else if left {
            (r.xoff - sb_w, r.xoff - 1)
        } else {
            let sx = r.xoff + r.sx as i32;
            (sx, sx + sb_w - 1)
        };
        for y in 0..r.sy {
            let wy = r.yoff + y as i32;
            for wx in sx..=ex {
                if let Some(at) = self.at(wx, wy) {
                    self.cells[at] = SpanData::Scrollbar {
                        pane: r.id,
                        y,
                        height: r.sy,
                        left,
                        overlay,
                    };
                }
            }
        }
    }

    /// Marks one border cell of a pane. A cell that is no border yet
    /// becomes one. A cell that is one already gets this pane's side and
    /// connections added, unless a floating pane takes it over
    /// (`redraw_mark_border_cell`).
    fn mark_border_cell(&mut self, wx: i32, wy: i32, p: &ScenePane, top_owner: bool, bottom_owner: bool, mask: u8) {
        let Some(at) = self.at(wx, wy) else {
            return;
        };
        let r = &p.rect;

        // A tiled pane may only mark empty and border cells. A floating
        // pane marks any cell, and keeps only a border that is its own.
        let reset = match (&self.cells[at], r.floating) {
            (SpanData::Empty | SpanData::Outside, false) => true,
            (SpanData::Border(_), false) => false,
            (_, false) => return,
            (SpanData::Border(b), true) => !b.has_pane(r.id),
            (_, true) => true,
        };
        if reset {
            self.cells[at] = SpanData::Border(Border::NEW);
        }
        let SpanData::Border(b) = &mut self.cells[at] else {
            return;
        };

        if top_owner {
            b.top = Some(r.id);
            b.top_lines = p.lines;
        }
        if bottom_owner {
            b.bottom = Some(r.id);
            b.bottom_lines = p.lines;
        }
        if mask & (BORDER_U | BORDER_D) != 0 {
            if wx < r.xoff {
                b.right = Some(r.id);
                b.right_lines = p.lines;
            } else if wx >= r.xoff + r.sx as i32 {
                b.left = Some(r.id);
                b.left_lines = p.lines;
            }
        }
        b.mask |= mask;
        b.cell_type = cell_type_of(b.mask);
    }

    /// Turns the border cells under a pane's status line into status
    /// cells, which keep the border character
    /// (`redraw_mark_border_status`).
    fn mark_status(&mut self, p: &ScenePane, right: i32, top: i32, bottom: i32) {
        let wy = match p.status {
            pane_status::PANE_STATUS_OFF => return,
            pane_status::PANE_STATUS_TOP => top,
            pane_status::PANE_STATUS_BOTTOM => bottom,
        };
        let sx = p.rect.xoff + 2;
        let ex = right - 1;
        for (offset, wx) in (sx..=ex).enumerate() {
            let Some(at) = self.at(wx, wy) else {
                continue;
            };
            if let SpanData::Border(b) = self.cells[at] {
                self.cells[at] = SpanData::Status {
                    pane: p.rect.id,
                    offset: offset as u32,
                    cell_type: b.cell_type,
                };
            }
        }
    }

    /// Marks the border cells where arrows go that point at this pane
    /// when it is the active one (`redraw_mark_border_arrows`).
    fn mark_arrows(&mut self, p: &ScenePane, left: i32, right: i32, top: i32, bottom: i32) {
        if !matches!(
            self.input.indicators,
            pane_border_indicator::PANE_BORDER_ARROWS | pane_border_indicator::PANE_BORDER_BOTH
        ) {
            return;
        }
        let arrow = |b: &mut Build<'_>, wx: i32, wy: i32| {
            if let Some(at) = b.at(wx, wy)
                && let SpanData::Border(border) = &mut b.cells[at]
            {
                border.arrow = true;
            }
        };
        let wx = p.rect.xoff + 1;
        if wx >= left && wx <= right {
            arrow(self, wx, top);
            arrow(self, wx, bottom);
        }
        let wy = p.rect.yoff + 1;
        if wy >= top && wy <= bottom {
            arrow(self, left, wy);
            arrow(self, right, wy);
        }
    }

    /// Marks a pane's borders, its status line and its arrows
    /// (`redraw_mark_pane_borders`). `sb_w` is the columns a scrollbar
    /// beside the pane takes.
    fn mark_borders(&mut self, p: &ScenePane, sb_w: i32, sb_left: bool) {
        let r = &p.rect;
        let floating = r.floating;
        if floating && r.no_border {
            return;
        }
        let (wsx, wsy) = (self.input.wsx as i32, self.input.wsy as i32);

        let mut left = r.xoff - 1;
        let mut right = r.xoff + r.sx as i32;
        if sb_w != 0 {
            if sb_left {
                left -= sb_w;
            } else {
                right += sb_w;
            }
        }
        let mut top = r.yoff - 1;
        let mut bottom = r.yoff + r.sy as i32;

        let mark_left = left >= 0;
        let mut mark_top = top >= 0;
        let mark_right;
        let mut mark_bottom;
        if floating {
            mark_right = right < wsx;
            mark_bottom = bottom < wsy;
            left = left.max(0);
            right = right.min(wsx - 1);
            top = top.max(0);
            bottom = bottom.min(wsy - 1);
        } else {
            mark_right = right <= wsx;
            mark_bottom = bottom <= wsy;
            if p.status == pane_status::PANE_STATUS_TOP && bottom < wsy {
                mark_bottom = false;
            } else if p.status == pane_status::PANE_STATUS_BOTTOM {
                mark_top = false;
            }
        }

        let across = |wx: i32| {
            let mut mask = 0;
            if wx > left {
                mask |= BORDER_L;
            }
            if wx < right {
                mask |= BORDER_R;
            }
            mask
        };
        let down = |wy: i32| {
            let mut mask = 0;
            if wy > top {
                mask |= BORDER_U;
            }
            if wy < bottom {
                mask |= BORDER_D;
            }
            mask
        };
        if mark_top {
            for wx in left..=right {
                self.mark_border_cell(wx, top, p, false, true, across(wx));
            }
        }
        if mark_bottom {
            for wx in left..=right {
                self.mark_border_cell(wx, bottom, p, true, false, across(wx));
            }
        }
        if mark_left {
            for wy in top..=bottom {
                self.mark_border_cell(left, wy, p, false, false, down(wy));
            }
        }
        if mark_right {
            for wy in top..=bottom {
                self.mark_border_cell(right, wy, p, false, false, down(wy));
            }
        }

        self.mark_status(p, right, top, bottom);
        self.mark_arrows(p, left, right, top, bottom);
    }

    /// Marks all of a pane. A floating pane overwrites what is below it
    /// (`redraw_mark_pane`).
    fn mark_pane(&mut self, p: &ScenePane) {
        let r = &p.rect;
        if !r.visible {
            return;
        }
        let mut sb_w = r.scrollbar as i32;
        if p.scrollbar_overlay && sb_w > r.sx as i32 {
            // tmux falls back to the bar without its padding first. The
            // input has one number, so it is cut to the pane.
            sb_w = r.sx as i32;
        }
        let sb_left = sb_w != 0 && self.input.scrollbars_left;

        self.mark_inside(p);
        self.mark_borders(p, if p.scrollbar_overlay { 0 } else { sb_w }, sb_left);
        self.mark_scrollbar(p, sb_w, sb_left, p.scrollbar_overlay);
    }

    /// With two panes and colour indicators, gives each pane half of the
    /// border between them (`redraw_mark_two_pane_colours`).
    fn mark_two_pane_colours(&mut self) {
        let i = self.input;
        if !matches!(
            i.indicators,
            pane_border_indicator::PANE_BORDER_COLOUR | pane_border_indicator::PANE_BORDER_BOTH
        ) {
            return;
        }
        let Some(kind) = i.two_panes else {
            return;
        };
        for y in 0..i.sy {
            for x in 0..i.sx {
                let SpanData::Border(b) = &mut self.cells[(y * i.sx + x) as usize] else {
                    continue;
                };
                let (wx, wy) = (i.ox + x, i.oy + y);
                match kind {
                    layout_type::LAYOUT_LEFTRIGHT if b.left.is_some() && b.right.is_some() => {
                        b.style = if wy <= i.wsy / 2 { b.left } else { b.right };
                    }
                    layout_type::LAYOUT_TOPBOTTOM if b.top.is_some() && b.bottom.is_some() => {
                        b.style = if wx <= i.wsx / 2 { b.top } else { b.bottom };
                    }
                    _ => {}
                }
            }
        }
    }

    /// Marks the window's menu above all panes (`redraw_mark_menu`).
    fn mark_menu(&mut self) {
        let Some((mx, my, sx, sy)) = self.input.menu else {
            return;
        };
        for py in 0..sy {
            for px in 0..sx {
                if let Some(at) = self.at(mx + px as i32, my + py as i32) {
                    self.cells[at] = SpanData::Menu { px, py };
                }
            }
        }
    }
}

impl Scene {
    /// Builds the scene for `input`.
    pub fn build(input: &SceneInput) -> Scene {
        // Stage one: a grid with the data of every visible cell.
        let cells = (0..input.sy)
            .flat_map(|y| {
                (0..input.sx).map(move |x| {
                    if input.ox + x < input.wsx && input.oy + y < input.wsy {
                        SpanData::Empty
                    } else {
                        SpanData::Outside
                    }
                })
            })
            .collect();
        let mut b = Build { input, cells };
        for p in &input.panes {
            b.mark_pane(p);
        }
        b.mark_two_pane_colours();
        b.mark_menu();

        // Stage two: join neighbours that draw alike into spans.
        let mut lines = Vec::with_capacity(input.sy as usize);
        for y in 0..input.sy {
            let row = &b.cells[(y * input.sx) as usize..((y + 1) * input.sx) as usize];
            let mut line = Line::default();
            let mut x = 0;
            while x < row.len() {
                let x0 = x;
                x += 1;
                while x < row.len() && row[x - 1].joins(&row[x]) {
                    x += 1;
                }
                let data = row[x0];
                line.spans[data.kind() as usize].push(Span {
                    x: x0 as u32,
                    width: (x - x0) as u32,
                    data,
                });
            }
            lines.push(line);
        }

        Scene {
            lines,
            sx: input.sx,
            sy: input.sy,
            ox: input.ox,
            oy: input.oy,
        }
    }

    /// The visible lines from the top.
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// Whether the scene was built for this offset and size. Its owner
    /// also checks that the window and its layout are still the same.
    pub fn fits(&self, ox: u32, oy: u32, sx: u32, sy: u32) -> bool {
        (self.ox, self.oy, self.sx, self.sy) == (ox, oy, sx, sy)
    }

    /// The line of the scene that shows row `wy` of the window.
    #[cfg_attr(not(test), expect(dead_code, reason = "drawing uses this from the next commit"))]
    pub fn line_of(&self, wy: i32) -> Option<usize> {
        let y = i64::from(wy) - i64::from(self.oy);
        (y >= 0 && y < i64::from(self.sy)).then_some(y as usize)
    }

    /// How many columns of pane `pane`'s status line show on line `y`,
    /// counted from the line's start: the end of its last status span
    /// (`redraw_pane_status_width`).
    #[cfg_attr(not(test), expect(dead_code, reason = "drawing uses this from the next commit"))]
    pub fn status_width(&self, y: usize, pane: u32) -> u32 {
        self.status_spans(y, pane)
            .map(|(offset, span)| offset + span.width)
            .max()
            .unwrap_or(0)
    }

    /// The border character under column `x` of pane `pane`'s status
    /// line on line `y`. Where the status line has no cell the line is
    /// a plain horizontal one (`redraw_get_status_border_cell_type`).
    #[cfg_attr(not(test), expect(dead_code, reason = "drawing uses this from the next commit"))]
    pub fn status_cell_type(&self, y: usize, pane: u32, x: u32) -> cell_type {
        self.status_spans(y, pane)
            .find(|(offset, span)| x >= *offset && x < offset + span.width)
            .map_or(cell_type::CELL_LEFTRIGHT, |(_, span)| match span.data {
                SpanData::Status { cell_type, .. } => cell_type,
                _ => cell_type::CELL_LEFTRIGHT,
            })
    }

    /// The status spans of one pane on a line, each with its offset in
    /// the status line.
    #[cfg_attr(not(test), expect(dead_code, reason = "drawing uses this from the next commit"))]
    fn status_spans(&self, y: usize, pane: u32) -> impl Iterator<Item = (u32, &Span)> {
        self.lines
            .get(y)
            .map_or(&[][..], |line| line.spans(SpanType::Status))
            .iter()
            .filter_map(move |span| match span.data {
                SpanData::Status { pane: p, offset, .. } if p == pane => Some((offset, span)),
                _ => None,
            })
    }
}

#[cfg(test)]
mod tests;
