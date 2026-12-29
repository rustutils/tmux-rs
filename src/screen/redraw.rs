// Copyright (c) 2007 Nicholas Marriott <nicholas.marriott@gmail.com>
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

//! Drawing the visible area of a window to a client (tmux 3.8's
//! screen-redraw.c).
//!
//! What a client shows of a window is kept as a scene of spans
//! (`screen/redraw/scene.rs`, safe). This file collects the scene's input from
//! the window, keeps the scene in the client until it is out of date,
//! and draws from it: every span is cut to what an overlay leaves
//! visible and drawn by its kind. A pane's cells go through
//! `tty_draw_line`, borders are drawn cell by cell with the style of the
//! pane they belong to, pane status lines come from the pane's status
//! screen. The client's own status line, pane prompts and the overlay
//! are drawn after the scene.
use std::ptr::null_mut;
use std::rc::Rc;

use tmux_grid::{GRID_DEFAULT_CELL, GridAttr, GridCell};
use tmux_utf8::Utf8Data;

use crate::format::format_create_defaults;
use crate::layout::{LayoutType, pane_layout_cell};
use crate::menu::{client_menu, window_menu};
use crate::options::options_get_number;
use crate::pane::prompt;
use crate::screen::redraw::scene::{
    Border, Scene, SceneInput, ScenePane, Span, SpanData, SpanType,
};
use crate::screen::write::screen_write_stop_sync;
use crate::screen::CURSOR_MODES;
use crate::server::client::{Client, ClientFlag, ClientId, client_session};
use crate::server::{MARKED_PANE, server_is_marked};
use crate::server::state::{live_window_ids, pane_exists, with_client, with_client_mut, with_pane, with_pane_mut, with_window};
use crate::status::{status_line_size, status_message_redraw, status_prompt_redraw, status_redraw};
use crate::style::style_add;
use crate::tty::draw::{TtyLine, tty_draw_line, tty_draw_line_visible, tty_style_of, tty_style_plain};
use crate::tty::term::{TtyCodeCode, tty_term_has};
use crate::tty::{
    ClientView, out, tty_check_overlay_range, tty_default_colours, tty_reset, tty_sync_start,
    tty_update_mode,
};
use crate::window::border::{
    CellType, PaneBorderIndicator, PaneLines, PaneStatus, window_get_border_cell,
    window_get_fill_cell, window_make_pane_status, window_pane_get_border_cell,
    window_pane_get_border_style,
};
use crate::window::visible::VisibleRanges;
use crate::window::{PaneId, Window, WindowId, WindowPaneFlags, pane_clear_flags, pane_geometry, pane_has_flags, pane_set_flags, pane_window, window_active, window_geometry, window_options, window_pane_get_pane_lines, window_pane_get_pane_status, window_pane_ids, window_pane_is_floating, window_pane_visible, winlink_window_id};
use crate::session::{session_curw_id, session_options};
use crate::tmux::GLOBAL_S_OPTIONS;

pub mod scene;

/// Set before a border character that could be taken for part of
/// right to left text.
const START_ISOLATE: &[u8] = b"\xe2\x81\xa6";
/// Ends what [`START_ISOLATE`] started.
const END_ISOLATE: &[u8] = b"\xe2\x81\xa9";

bitflags::bitflags! {
    /// What a redraw draws.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub struct RedrawFlags: u32 {
        /// The contents of panes.
        const PANE = 0x1;
        /// What is outside the window.
        const OUTSIDE = 0x2;
        /// Space in the window that no pane uses.
        const EMPTY = 0x4;
        /// Pane borders.
        const PANE_BORDER = 0x8;
        /// Pane status lines.
        const PANE_STATUS = 0x10;
        /// Pane scrollbars.
        const PANE_SCROLLBAR = 0x20;
        /// The client's status line.
        const STATUS = 0x40;
        /// The window's menu.
        const MENU = 0x80;
        /// The overlay (a popup or a menu).
        const OVERLAY = 0x100;
    }
}

/// The part of a window a redraw shows and where the client's status
/// line is, as the pane prompt needs it.
pub struct RedrawView {
    /// Column of the window that the view starts at.
    pub ox: u32,
    /// Row of the window that the view starts at.
    pub oy: u32,
    /// Width of the view.
    pub sx: u32,
    /// Height of the view.
    pub sy: u32,
    /// Whether the client's status line is above the window.
    pub status_top: bool,
    /// How many lines the client's status line has.
    pub status_lines: u32,
}

/// A client's redraw scene with what it was built for.
pub struct ClientScene {
    /// The spans.
    pub scene: Scene,
    /// The window it shows.
    pub window: u32,
    /// The window's generation number when it was built.
    pub generation: u64,
}

/// Marks a window's cached redraw scenes as out of date. Called where
/// panes move, change size, come or go.
pub fn redraw_invalidate_scene(w: &Window) {
    w.redraw_scene_generation.set(w.redraw_scene_generation.get() + 1);
}

/// Marks all cached redraw scenes as out of date.
pub fn redraw_invalidate_all_scenes() {
    for w in live_window_ids() {
        with_window(w, redraw_invalidate_scene);
    }
}

/// The part of the window a client shows as offset and size, with the
/// size made as large as the client where the window is smaller, so
/// that what is outside the window is covered too
/// (`redraw_get_window_offset`).
unsafe fn redraw_get_window_offset(c: &Client) -> (u32, u32, u32, u32) {
    unsafe {
        let ClientView { ox, oy, sx, sy, .. } = c.view;
        let tty_sx = c.tty_size().sx;
        let tty_sy = c.tty_size().sy.saturating_sub(status_line_size(c));
        (ox, oy, sx.max(tty_sx), sy.max(tty_sy))
    }
}

/// When the window has exactly two tiled panes: how their parent lays
/// them out (`redraw_check_two_pane_colours`).
unsafe fn redraw_check_two_pane_colours(w: WindowId) -> Option<LayoutType> {
    unsafe {
        let mut count = 0;
        let mut kind = None;
        for wp in window_pane_ids(w) {
            let Some(lc) = pane_layout_cell(wp) else {
                continue;
            };
            let (floating, parent) = with_window(w, |w| {
                let layout = &w.state.layout;
                let parent = layout.cell(lc).and_then(|c| c.parent).and_then(|p| layout.cell(p)).map(|p| p.type_);
                (window_pane_is_floating(w, wp), parent)
            })?;
            if floating {
                continue;
            }
            count += 1;
            match parent {
                Some(parent) if count <= 2 => kind = Some(parent),
                _ => return None,
            }
        }
        if count == 2 { kind } else { None }
    }
}

/// Collects what a scene of window `w` for client `c` is built from.
unsafe fn redraw_scene_input(c: &Client, w: WindowId) -> SceneInput {
    unsafe {
        let wo = window_options(w);
        let (ox, oy, sx, sy) = redraw_get_window_offset(c);
        let indicators = PaneBorderIndicator::try_from(options_get_number(wo, "pane-border-indicators") as i32)
            .unwrap_or(PaneBorderIndicator::Off);
        let (geometry, lines) = with_window(w, |w| {
            let geometry = window_geometry(w);
            // Each pane has its own lines: a floating pane's may differ
            // from its window's.
            let lines: Vec<PaneLines> = geometry
                .panes
                .iter()
                .map(|rect| with_pane(PaneId(rect.id), |wp| window_pane_get_pane_lines(w, wp)).unwrap_or_default())
                .collect();
            (geometry, lines)
        })
        .expect("window is gone");
        SceneInput {
            wsx: geometry.sx,
            wsy: geometry.sy,
            ox,
            oy,
            sx,
            sy,
            indicators,
            scrollbars_left: geometry.scrollbars_left,
            // The geometry has the top pane first, the scene is built
            // from the bottom up.
            panes: geometry
                .panes
                .iter()
                .zip(lines)
                .rev()
                .map(|(&rect, lines)| ScenePane {
                    rect,
                    lines,
                    // The status line is each pane's own too.
                    status: window_pane_get_pane_status(PaneId(rect.id)),
                    scrollbar_overlay: false,
                })
                .collect(),
            two_panes: redraw_check_two_pane_colours(w),
            menu: window_menu(w).map(|md| {
                let st = &md.state;
                let (sx, sy) = st.size();
                (st.px as i32, st.py as i32, sx, sy)
            }),
        }
    }
}

/// The client's cached redraw scene and whether it was built just now:
/// it is built again when it is missing or out of date, that is for
/// another window, another generation of the window's layout, or another
/// offset or size (`redraw_get_scene`). The caller stores a new one.
unsafe fn redraw_get_scene(c: &Client) -> (Rc<ClientScene>, bool) {
    unsafe {
        let w = winlink_window_id(session_curw_id(client_session(c)));
        let (ox, oy, sx, sy) = redraw_get_window_offset(c);
        let generation = with_window(w, |w| w.redraw_scene_generation.get()).expect("window is gone");
        if let Some(cs) = &c.redraw_scene
            && cs.window == w.0
            && cs.generation == generation
            && cs.scene.fits(ox, oy, sx, sy)
        {
            return (cs.clone(), false);
        }
        log_debug!(
            "{}: building @{} scene ({}x{} {},{}, generation {})",
            c.name,
            w.0,
            sx,
            sy,
            ox,
            oy,
            generation
        );
        let cs = Rc::new(ClientScene {
            scene: Scene::build(&redraw_scene_input(c, w)),
            window: w.0,
            generation,
        });
        (cs, true)
    }
}

/// The pane a scene's number stands for, when it still exists and is
/// in window `w`.
fn redraw_pane_of(w: WindowId, id: u32) -> Option<PaneId> {
    Some(PaneId(id)).filter(|&wp| pane_window(wp) == Some(w))
}

/// What a redraw needs besides the scene. The client is a parameter of
/// the drawing functions, the context keeps no pointer to it.
struct DrawCtx {
    w: WindowId,
    cs: Rc<ClientScene>,
    /// The window's active pane.
    active: Option<PaneId>,
    /// The marked pane, when it is in this window.
    marked: Option<PaneId>,
    /// How many lines the client's status line has.
    status_lines: u32,
    /// Whether the status line is at the top.
    status_top: bool,
    /// Whether to wrap vertical border characters in isolates.
    isolates: bool,
    /// The style and line style of borders that belong to no pane, once
    /// they have been worked out.
    default_border: Option<(GridCell, PaneLines)>,
    flags: RedrawFlags,
}

impl DrawCtx {
    /// The terminal row of line `y` of the scene.
    fn row(&self, y: u32) -> u32 {
        if self.status_top { self.status_lines + y } else { y }
    }
}

/// Sets up the context of a redraw (`redraw_set_draw_context`).
unsafe fn redraw_set_draw_context(c: &Client, cs: Rc<ClientScene>, flags: RedrawFlags) -> DrawCtx {
    unsafe {
        let s = client_session(c);
        let w = winlink_window_id(session_curw_id(s));
        let marked_wp = MARKED_PANE.wp.filter(|&id| pane_exists(id));
        DrawCtx {
            w,
            cs,
            active: window_active(w),
            marked: marked_wp.filter(|&wp| server_is_marked(s, session_curw_id(s), Some(wp))),
            status_lines: status_line_size(c),
            status_top: options_get_number(session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "status-position") == 0,
            isolates: c.flags.intersects(ClientFlag::UTF8) && c.with_tty_term(|t| tty_term_has(t, TtyCodeCode::Bidi)),
            default_border: None,
            flags,
        }
    }
}

/// Draws `n` cells of a pane span at column `x` of terminal row `y`
/// (`redraw_draw_pane_span`).
unsafe fn redraw_draw_pane_span(d: &DrawCtx, c: &Client, span: &Span, x: u32, y: u32, n: u32) {
    unsafe {
        let SpanData::Pane { pane, px, py } = span.data else {
            return;
        };
        let Some(wp) = redraw_pane_of(d.w, pane) else {
            return;
        };
        let (defaults, dim) = tty_default_colours(wp);
        // The pane is read while its line is drawn. Drawing reaches the
        // client's terminal and no pane.
        with_pane(wp, |wp| {
            let s = &*wp.active_screen();
            let style = out::OutStyle {
                dim,
                ..tty_style_of(s, &defaults, Some(&wp.term.palette))
            };
            let line = TtyLine { px: px + (x - span.x), py, nx: n, atx: x, aty: y };
            tty_draw_line(c, s, line, &style);
        });
    }
}

/// The style and line style of border cells that belong to no pane
/// (`redraw_get_default_border_style`).
unsafe fn redraw_get_default_border_style(d: &mut DrawCtx, c: &Client) -> (GridCell, PaneLines) {
    unsafe {
        if let Some(found) = d.default_border {
            return found;
        }
        let s = client_session(c);
        let oo = window_options(d.w);
        let ft = format_create_defaults(null_mut(), Some(c), s, session_curw_id(s), None);
        let mut gc = GRID_DEFAULT_CELL;
        style_add(&mut gc, oo, "pane-border-style", Some(&ft));
        let lines = PaneLines::try_from(options_get_number(oo, "pane-border-lines") as i32).unwrap_or_default();
        d.default_border = Some((gc, lines));
        (gc, lines)
    }
}

/// The pane whose border style colours a border cell: the one the scene
/// chose, else the active pane when the cell is next to it, else any
/// pane next to it (`redraw_get_pane_for_border_style`).
fn redraw_get_pane_for_border_style(d: &DrawCtx, b: &Border) -> Option<PaneId> {
    let id = if b.style.is_some() {
        b.style
    } else if let Some(active) = d.active.filter(|active| b.has_pane(active.0)) {
        Some(active.0)
    } else {
        b.top.or(b.bottom).or(b.left).or(b.right)
    };
    redraw_pane_of(d.w, id?)
}

/// Turns a border cell into an arrow that points at the active pane,
/// where the scene has one (`redraw_draw_border_arrow`).
unsafe fn redraw_draw_border_arrow(d: &DrawCtx, b: &Border, gc: &mut GridCell) {
    if !b.arrow || d.active.is_none() {
        return;
    }
    let active = d.active.map(|active| active.0);
    let ch = if b.left == active {
        b','
    } else if b.right == active {
        b'+'
    } else if b.top == active {
        b'-'
    } else if b.bottom == active {
        b'.'
    } else {
        return;
    };
    gc.data = Utf8Data::single(ch);
    gc.attr |= GridAttr::GRID_ATTR_CHARSET;
}

/// Draws `n` cells of a border span, or of a span outside the window
/// or with nothing in it, at column `x` of terminal row `y`
/// (`redraw_draw_border_span`).
unsafe fn redraw_draw_border_span(d: &mut DrawCtx, c: &Client, span: &Span, x: u32, y: u32, n: u32) {
    unsafe {
        let border = match span.data {
            SpanData::Border(b) => Some(b),
            _ => None,
        };
        let cell_type = border.map_or(CellType::Outside, |b| b.cell_type);
        let wp = border.as_ref().and_then(|b| redraw_get_pane_for_border_style(d, b));

        let mut gc;
        match wp {
            None => {
                let (style, lines) = redraw_get_default_border_style(d, c);
                gc = style;
                match span.data {
                    SpanData::Outside => drop(with_window(d.w, |w| window_get_fill_cell(w, false, &mut gc))),
                    SpanData::Empty => drop(with_window(d.w, |w| window_get_fill_cell(w, true, &mut gc))),
                    SpanData::Border(_) => window_get_border_cell(None, lines, cell_type, &mut gc),
                    _ => window_get_border_cell(None, PaneLines::Single, cell_type, &mut gc),
                }
            }
            Some(wp) => {
                gc = window_pane_get_border_style(wp, c);
                window_pane_get_border_cell(wp, cell_type, &mut gc);
            }
        }

        if let Some(b) = &border {
            if d.marked.is_some_and(|marked| b.has_pane(marked.0)) {
                gc.attr ^= GridAttr::GRID_ATTR_REVERSE;
            }
            redraw_draw_border_arrow(d, b, &mut gc);
        }

        let isolates = cell_type == CellType::TopBottom && d.isolates;
        let plain = out::OutStyle {
            defaults: &GRID_DEFAULT_CELL,
            palette: None,
            links: None,
            dim: 0,
        };
        // One writer draws the span.
        c.with_tty_out(|o| {
            o.cursor(x, y);
            if isolates {
                o.puts(END_ISOLATE);
            }
            for _ in 0..n {
                o.cell(&gc, &plain);
            }
            if isolates {
                o.puts(START_ISOLATE);
            }
        });
    }
}

/// Draws `n` cells of a pane status span at column `x` of terminal row
/// `y` (`redraw_draw_status_span`).
unsafe fn redraw_draw_status_span(d: &DrawCtx, c: &Client, span: &Span, x: u32, y: u32, mut n: u32) {
    let SpanData::Status { pane, offset, .. } = span.data else {
        return;
    };
    let Some(wp) = redraw_pane_of(d.w, pane) else {
        return;
    };
    with_pane(wp, |wp| {
        let s = &wp.status_screen;
        let sx = s.size_x();
        let px = offset + (x - span.x);
        if px < sx {
            n = n.min(sx - px);
            let line = TtyLine { px, py: 0, nx: n, atx: x, aty: y };
            tty_draw_line(c, s, line, &tty_style_plain(s));
        }
    });
}

/// Draws the cells of a menu span from column `x` on terminal row `y`
/// (`redraw_draw_menu_span`).
unsafe fn redraw_draw_menu_span(d: &DrawCtx, c: &Client, span: &Span, x: u32, y: u32, n: u32) {
    unsafe {
        let SpanData::Menu { px, py } = span.data else {
            return;
        };
        let Some(md) = window_menu(d.w) else {
            return;
        };
        let s = &md.s;
        let line = TtyLine { px: px + (x - span.x), py, nx: n, atx: x, aty: y };
        tty_draw_line(c, s, line, &tty_style_plain(s));
    }
}

/// Draws the menu spans of the scene (`redraw_draw_menu_lines`).
unsafe fn redraw_draw_menu_lines(d: &mut DrawCtx, c: &Client) {
    unsafe {
        let cs = d.cs.clone();
        for (y, line) in cs.scene.lines().iter().enumerate() {
            let cy = d.row(y as u32);
            for span in line.spans(SpanType::Menu) {
                redraw_draw_span(d, c, span, cy);
            }
        }
    }
}

/// Draws a span on terminal row `y`, in the parts an overlay leaves
/// visible (`redraw_draw_span`).
unsafe fn redraw_draw_span(d: &mut DrawCtx, c: &Client, span: &Span, y: u32) {
    unsafe {
        if let SpanData::Status { pane, .. } = span.data {
            // A status line that has not changed is left as it is.
            match redraw_pane_of(d.w, pane) {
                Some(wp) if pane_has_flags(wp, WindowPaneFlags::PANE_NEWSTATUS) => {}
                _ => return,
            }
        }

        let mut r = VisibleRanges::new();
        tty_check_overlay_range(c, span.x, y, span.width, &mut r);
        for ri in r.iter() {
            let (x, n) = (ri.px, ri.nx);
            match span.data {
                SpanData::Pane { .. } => redraw_draw_pane_span(d, c, span, x, y, n),
                SpanData::Border(_) | SpanData::Empty | SpanData::Outside => redraw_draw_border_span(d, c, span, x, y, n),
                SpanData::Status { .. } => redraw_draw_status_span(d, c, span, x, y, n),
                SpanData::Menu { .. } => redraw_draw_menu_span(d, c, span, x, y, n),
                // Scrollbars are not ported, and no scene has such spans
                // yet.
                SpanData::Scrollbar { .. } => {}
            }
        }
    }
}

/// Draws the lines of one pane: its contents (`redraw_draw_pane_lines`).
unsafe fn redraw_draw_pane_lines(d: &mut DrawCtx, c: &Client, wp: PaneId) {
    unsafe {
        let cs = d.cs.clone();
        let scene = &cs.scene;
        let Some((_, yoff, _, sy)) = pane_geometry(wp) else {
            return;
        };
        let top = (yoff as i64 - i64::from(scene.oy)).max(0);
        let bottom = (yoff as i64 + i64::from(sy) - i64::from(scene.oy)).clamp(0, i64::from(scene.sy));
        if !d.flags.intersects(RedrawFlags::PANE) {
            return;
        }
        for y in top..bottom {
            let cy = d.row(y as u32);
            for span in scene.lines()[y as usize].spans(SpanType::Pane) {
                if matches!(span.data, SpanData::Pane { pane, .. } if pane == wp.0) {
                    redraw_draw_span(d, c, span, cy);
                }
            }
        }
    }
}

/// Draws the lines of the scene, each kind of span that `flags` asks
/// for (`redraw_draw_lines`).
unsafe fn redraw_draw_lines(d: &mut DrawCtx, c: &Client) {
    unsafe {
        let cs = d.cs.clone();
        let scene = &cs.scene;
        let all = d.flags == RedrawFlags::all();
        for (y, line) in scene.lines().iter().enumerate() {
            let cy = d.row(y as u32);
            for kind in SpanType::ALL {
                let wanted = match kind {
                    SpanType::Pane => RedrawFlags::PANE,
                    SpanType::Outside => RedrawFlags::OUTSIDE,
                    SpanType::Empty => RedrawFlags::EMPTY,
                    SpanType::Border => RedrawFlags::PANE_BORDER,
                    SpanType::Status => RedrawFlags::PANE_STATUS,
                    SpanType::Scrollbar => RedrawFlags::PANE_SCROLLBAR,
                    SpanType::Menu => RedrawFlags::MENU,
                };
                if !all && !d.flags.intersects(wanted) {
                    continue;
                }
                for span in line.spans(kind) {
                    redraw_draw_span(d, c, span, cy);
                }
            }
        }
    }
}

/// The line of the scene a pane's status line is on, when it shows
/// (`redraw_pane_status_line`).
unsafe fn redraw_pane_status_line(scene: &Scene, wp: PaneId) -> Option<usize> {
    unsafe {
        let (_, yoff, _, sy) = pane_geometry(wp)?;
        let wy = match window_pane_get_pane_status(wp) {
            PaneStatus::Off => return None,
            PaneStatus::Top => yoff - 1,
            PaneStatus::Bottom => yoff + sy as i32,
        };
        if wy < 0 {
            return None;
        }
        scene.line_of(wy)
    }
}

/// Makes the pane status lines of `panes` for a redraw of client `c` and
/// returns whether any of them changed.
unsafe fn redraw_make_pane_statuses(c: &Client, cs: &ClientScene, panes: &[PaneId], all: bool) -> bool {
    unsafe {
        let mut redraw = false;
        for &loop_ in panes {
            if all {
                pane_set_flags(loop_, WindowPaneFlags::PANE_NEWSTATUS);
            } else {
                pane_clear_flags(loop_, WindowPaneFlags::PANE_NEWSTATUS);
            }
            let Some(y) = redraw_pane_status_line(&cs.scene, loop_) else {
                continue;
            };
            let id = loop_.0;
            let width = cs.scene.status_width(y, id);
            if width == 0 {
                continue;
            }
            if window_make_pane_status(loop_, c, width, |x| cs.scene.status_cell_type(y, id, x)) {
                pane_set_flags(loop_, WindowPaneFlags::PANE_NEWSTATUS);
                redraw = true;
            }
        }
        redraw
    }
}

/// Draws the lines of a redraw to the terminal of client `c`: the
/// window, the pane prompts, the window's menu and the status line.
unsafe fn redraw_draw_client(c: &Client, d: &mut DrawCtx, panes: &[PaneId], wp: Option<PaneId>) {
    unsafe {
        let flags = d.flags;
        // The synchronized update ends in server_client_reset_state.
        c.with_tty(|tty| {
            tty_sync_start(tty);
            let mode = tty.state.mode & !CURSOR_MODES;
            tty_update_mode(tty, mode, None);
        });

        match wp {
            None => redraw_draw_lines(d, c),
            Some(wp) => redraw_draw_pane_lines(d, c, wp),
        }

        if flags.intersects(RedrawFlags::PANE) {
            let scene = &d.cs.scene;
            let view = RedrawView {
                ox: scene.ox,
                oy: scene.oy,
                sx: scene.sx,
                sy: scene.sy,
                status_top: d.status_top,
                status_lines: d.status_lines,
            };
            for &loop_ in panes {
                if (wp.is_none() && window_pane_visible(loop_)) || Some(loop_) == wp {
                    prompt::redraw_draw_pane_prompt(c, &view, loop_);
                }
            }
        }
        if window_menu(d.w).is_some() && flags.intersects(RedrawFlags::MENU) {
            redraw_draw_menu_lines(d, c);
        }

        if flags.intersects(RedrawFlags::STATUS) {
            let mut lines = d.status_lines;
            if c.status.message().is_some() || c.prompt.is_some() {
                lines = lines.max(1);
            }
            let size = c.tty_size();
            let y = if d.status_top { 0 } else { size.sy.saturating_sub(lines) };
            let sl = c.status.active();
            for i in 0..lines {
                let line = TtyLine { px: 0, py: i, nx: size.sx, atx: 0, aty: y + i };
                tty_draw_line_visible(c, sl, line, &tty_style_plain(sl));
            }
        }
    }
}

/// Draws what `flags` asks for of the view of client `id`: all of it, or
/// with `wp` only that pane (`redraw_draw`).
///
/// The client is borrowed per step. The status line is redrawn, and a
/// pane's synchronized output ended, while it is not borrowed: the first
/// changes the client and the second writes to every client that shows
/// the pane.
unsafe fn redraw_draw(id: ClientId, wp: Option<PaneId>, mut flags: RedrawFlags) {
    unsafe {
        let Some(status) = with_client(id, |c| {
            if c.flags.intersects(ClientFlag::SUSPENDED) {
                return None;
            }
            Some((c.status.message().is_some(), c.prompt.is_some()))
        }) else {
            return;
        };
        let Some((message, prompt)) = status else {
            return;
        };
        let all = flags == RedrawFlags::all();

        if flags.intersects(RedrawFlags::STATUS) {
            let redraw = if message {
                status_message_redraw(id)
            } else if prompt {
                status_prompt_redraw(id)
            } else {
                status_redraw(id)
            };
            if redraw == 0 && !all {
                flags.remove(RedrawFlags::STATUS);
                if flags.is_empty() {
                    return;
                }
            }
        }

        let planned = with_client(id, |c| {
            let w = winlink_window_id(session_curw_id(client_session(c)));
            let (cs, built) = redraw_get_scene(c);
            let mut d = redraw_set_draw_context(c, cs.clone(), flags);
            let panes = window_pane_ids(w);
            if let Some(md) = window_menu(w) {
                md.update();
            }

            if flags.intersects(RedrawFlags::PANE_BORDER | RedrawFlags::PANE_STATUS) {
                for &loop_ in &panes {
                    with_pane_mut(loop_, |wp| {
                        wp.border_gc_set = 0;
                        wp.active_border_gc_set = 0;
                    });
                }
            }
            if flags.intersects(RedrawFlags::PANE_STATUS) && !redraw_make_pane_statuses(c, &cs, &panes, all) && !all {
                flags.remove(RedrawFlags::PANE_STATUS);
            }
            d.flags = flags;
            (built.then_some(cs), d, panes)
        });
        let Some((built, mut d, panes)) = planned else {
            return;
        };
        if let Some(cs) = built {
            with_client_mut(id, |c| c.redraw_scene = Some(cs));
        }
        if d.flags.is_empty() {
            return;
        }

        if d.flags.intersects(RedrawFlags::PANE) {
            // A pane that is drawn whole ends its synchronized output
            // and forgets the lines it held back.
            for &loop_ in &panes {
                if (wp.is_none() && window_pane_visible(loop_)) || Some(loop_) == wp {
                    screen_write_stop_sync(loop_);
                    with_pane_mut(loop_, |wp| wp.term.sync_dirty.clear());
                }
            }
        }

        with_client(id, |c| redraw_draw_client(c, &mut d, &panes, wp));
        if d.flags.intersects(RedrawFlags::OVERLAY) {
            crate::overlay::overlay_draw(id);
        }
        with_client(id, |c| {
            c.with_tty(tty_reset);

            #[cfg(feature = "sixel")]
            for &loop_ in &panes {
                if wp.is_none() || Some(loop_) == wp {
                    crate::tty::tty_draw_images(c, loop_);
                }
            }
        });
    }
}

/// Draws what the redraw flags of client `id` ask for (`redraw_screen`).
pub unsafe fn redraw_screen(id: ClientId) {
    unsafe {
        let Some((cf, menu)) = with_client(id, |c| (c.flags, client_menu(c).is_some())) else {
            return;
        };
        if cf.intersects(ClientFlag::REDRAWWINDOW) {
            let mut flags = RedrawFlags::all();
            if !cf.intersects(ClientFlag::REDRAWOVERLAY) {
                flags.remove(RedrawFlags::OVERLAY);
            }
            redraw_draw(id, None, flags);
            return;
        }
        let mut flags = RedrawFlags::empty();
        if cf.intersects(ClientFlag::REDRAWBORDERS) {
            flags |= RedrawFlags::PANE_BORDER | RedrawFlags::PANE_STATUS;
        }
        if cf.intersects(ClientFlag::REDRAWSTATUS | ClientFlag::REDRAWSTATUSALWAYS) {
            flags |= RedrawFlags::STATUS | RedrawFlags::PANE_STATUS;
        }
        if cf.intersects(ClientFlag::REDRAWOVERLAY) {
            flags |= RedrawFlags::OVERLAY;
        }
        if cf.intersects(ClientFlag::REDRAWMENU) || menu {
            flags |= RedrawFlags::MENU;
        }
        if !flags.is_empty() {
            redraw_draw(id, None, flags);
        }
    }
}

/// Draws a single pane for client `id` (`redraw_pane`).
pub unsafe fn redraw_pane(id: ClientId, wp: PaneId) {
    unsafe {
        redraw_draw(id, Some(wp), RedrawFlags::PANE | RedrawFlags::PANE_SCROLLBAR);
        if with_client(id, |c| client_menu(c).is_some()) == Some(true) {
            redraw_draw(id, None, RedrawFlags::MENU);
        }
    }
}
