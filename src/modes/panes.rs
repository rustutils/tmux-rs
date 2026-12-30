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
//! panes-mode, 3.8's display-panes (window-panes.c). The pane is zoomed
//! (unless -Z) and its mode screen shows a map of the source window:
//! every pane's contents, scaled down when the window is bigger than the
//! screen, its number and display-panes-format, and the borders. A
//! digit, a letter or a click on a pane runs the template for that pane
//! and leaves the mode, as do Escape, q and any other key (unless -N).
//! The mode ends by itself after its delay.
//!
//! map.rs (safe) works out what goes where. This file collects the
//! layout and panes as plain values, draws with `screen_write` and runs
//! the template. Floating panes and z-index are not ported (ENG-116).

pub mod map;

use std::ptr::null_mut;
use std::time::Duration;

use map::{Area, Areas, BorderMap, MapCell, MapCellKind, MapPane, NumberLook, Scale, StatusAt};
use tmux_event::{TimerHandle, timer_add};
use tmux_grid::{GRID_DEFAULT_CELL, GridAttr, GridCell};
use tmux_utf8::utf8_set;

use crate::window::mode::{ScreenMut, ScreenRef};
use crate::cmd::cmd_mouse_at;
use crate::cmd::mode_op::PanesStart;
use crate::cmd::queue::{cmdq_append, cmdq_get_command, cmdq_get_error};
use crate::cmd::wait::PreparedCommands;
use crate::format::draw::format_draw;
use crate::format::{format_create_defaults, format_single};
use crate::keys::codes::{KEYC_IS_MOUSE, KEYC_MOUSEDOWN1_PANE, KeyCode};
use crate::keys::mouse::MouseEvent;
use crate::layout::{Layout, LayoutCellId, LayoutType, pane_layout_cell, pane_saved_layout_cell};
use crate::links::WinlinkId;
use crate::options::options_get_string;
use crate::screen::write::{PenWriter, ScreenPen, WriteTarget};
use crate::screen::{ModeFlag, Screen};
use crate::server::client::ClientId;
use crate::server::fns::{
    server_redraw_window, server_redraw_window_borders, server_status_window, server_unzoom_window,
};
use crate::session::{SessionId, session_curw_id};
use crate::style::style_apply;
use crate::window::border::{CELL_BORDERS, PaneStatus};
use crate::window::mode::{ModeCtx, ModeStart, WindowModeImpl};
use crate::window::{PaneId, WindowId, WindowMode, WindowModeFlags, WindowPaneFlags, pane_screen, pane_set_flags, pane_window_id, window_active, window_options, window_pane_at_index, window_pane_index, window_pane_reset_mode, window_pane_status_of, window_pane_visible, window_panes, window_unzoom, window_zoom, window_zoomed, winlink_find_by_window};
use crate::server::state::{pane_exists, session_exists, window_exists, with_window};

pub static WINDOW_PANES_MODE: WindowMode = WindowMode {
    name: "panes-mode",
    flags: WindowModeFlags::HIDE_PANE_STATUS
        .union(WindowModeFlags::NO_STACK)
        .union(WindowModeFlags::FILL_WINDOW)
        .union(WindowModeFlags::HIDE_SCROLLBARS),
    default_format: None,
    commands: false,
    init: window_panes_init,
};

/// The mode's data (`window_panes_modedata`).
struct PanesData {
    wp: PaneId,
    session: Option<SessionId>,
    source_session: Option<SessionId>,
    source_window: WindowId,
    screen: Screen,
    /// The pane's screen as it was before the zoom, drawn for the pane
    /// itself when it fits.
    preview: Option<Box<Screen>>,
    timer: Option<TimerHandle>,
    template: PreparedCommands,
    ignore_keys: bool,
    /// -1 with -Z, 1 when the window was zoomed already, 0 when the mode
    /// zoomed it (and unzooms it at the end).
    zoomed: i32,
    areas: Areas,
}

/// The session, winlink and window drawn: the source window in its
/// session, or in the target's session when it has gone from there, or
/// in neither (`window_panes_get_source`). None when the window has gone.
fn panes_source(data: &PanesData) -> Option<(Option<SessionId>, Option<WinlinkId>, WindowId)> {
    let w = Some(data.source_window).filter(|&id| window_exists(id))?;
    let find = |s: Option<SessionId>| s.and_then(|s| winlink_find_by_window(s, data.source_window)).map(|wl| wl.id);
    let (s, wl) = match find(data.source_session) {
        Some(wl) => (data.source_session, Some(wl)),
        None => (data.session, find(data.session)),
    };
    let s = s.filter(|&id| session_exists(id));
    Some((s, wl, w))
}

/// The layout under `lc` as the map reads it.
fn map_cell(layout: &Layout, lc: LayoutCellId) -> MapCell {
    let cell = layout.cell(lc).expect("a cell in the tree");
    let children = || cell.cells.iter().map(|&child| map_cell(layout, child)).collect();
    let kind = match cell.type_ {
        LayoutType::WindowPane => MapCellKind::Pane,
        LayoutType::LeftRight => MapCellKind::LeftRight(children()),
        LayoutType::TopBottom => MapCellKind::TopBottom(children()),
    };
    MapCell {
        kind,
        // Tiled cells are inside the window.
        xoff: cell.xoff as u32,
        yoff: cell.yoff as u32,
        sx: cell.sx,
        sy: cell.sy,
    }
}

/// The panes of window `w` as the map reads them: a pane's cell is its
/// saved one in a zoomed window.
unsafe fn map_panes(w: WindowId, root: LayoutCellId, status: PaneStatus) -> Vec<MapPane> {
    unsafe {
        window_panes(w)
            .filter_map(|wp| {
                let saved = pane_saved_layout_cell(wp);
                let lc = saved.or_else(|| pane_layout_cell(wp));
                let index = window_pane_index(wp);
                let visible = saved.is_some() || window_pane_visible(wp);
                with_window(w, |w| {
                    let layout = &w.state.layout;
                    MapPane {
                        id: wp,
                        index,
                        visible,
                        cell: lc.and_then(|lc| layout.cell(lc)).map(|c| (c.xoff as u32, c.yoff as u32, c.sx, c.sy)),
                        status_border: lc.is_some_and(|lc| layout.add_horizontal_border(root, lc, status)),
                    }
                })
            })
            .collect()
    }
}

/// Copies the pane's screen before the zoom changes it
/// (`window_panes_set_preview`).
fn panes_set_preview(data: &mut PanesData, wp: PaneId) {
    let Some(src) = pane_screen(wp) else { return };
    let src = &*src.borrow();
    let (sx, sy) = (src.grid.sx, src.grid.sy);
    let mut dst = Box::new(Screen::new(sx, sy, 0));
    let mut pen = ScreenPen::new(WriteTarget::None);
    let mut w = pen.writer(&mut dst);
    w.fast_copy(src, 0, src.grid.hsize, sx, sy);
    w.finish();
    dst.mode = src.mode;
    dst.cx = src.cx;
    dst.cy = src.cy;
    data.preview = Some(dst);
}

/// What drawing the map reads from the mode while a writer holds its
/// screen: the mode's pane and what [`panes_source`] found.
#[derive(Clone, Copy)]
struct PanesDraw {
    mode_wp: PaneId,
    source: (Option<SessionId>, Option<WinlinkId>),
}

/// display-panes-format expanded for pane `wp`, drawn at `x`, `y` in
/// `sx` columns (`window_panes_draw_format`).
unsafe fn panes_draw_format(d: PanesDraw, w: &mut PenWriter<'_>, wp: PaneId, area: Area, gc: &GridCell) {
    unsafe {
        if area.sx == 0 {
            return;
        }
        let format = options_get_string(window_options(pane_window_id(d.mode_wp)), "display-panes-format");
        if format.is_empty() {
            return;
        }
        let (s, wl) = d.source;
        if s.is_none() {
            return;
        }
        let expanded = format_single(null_mut(), format.to_bytes(), None, s, wl, Some(wp));
        let bytes = expanded.as_slice();
        if !bytes.is_empty() {
            w.cursor_to(area.x, area.y);
            format_draw(w, gc, area.sx, bytes, None, false);
        }
    }
}

/// Draws pane `wp`'s number `pane` in `area` (`window_panes_draw_number`).
unsafe fn panes_draw_number(d: PanesDraw, w: &mut PenWriter<'_>, wp: PaneId, pane: u32, area: Area) {
    unsafe {
        let oo = window_options(pane_window_id(d.mode_wp));
        let has_format = !options_get_string(oo, "display-panes-format").is_empty();
        let look = map::number_look(pane, area, has_format);
        if look == NumberLook::None {
            return;
        }

        // The colours are formats, expanded for the source session and
        // winlink (its current one if none) and the pane.
        let (s, wl) = match d.source {
            (s, wl) if s.is_some() => (s, wl.or(session_curw_id(s))),
            source => source,
        };
        let win = pane_window_id(wp);
        let name = if window_active(win) == Some(wp) {
            "display-panes-active-colour"
        } else {
            "display-panes-colour"
        };
        let ft = format_create_defaults(null_mut(), None, s, wl, Some(wp));
        let mut fgc = GRID_DEFAULT_CELL;
        style_apply(&mut fgc, oo, name, Some(&ft));
        let mut bgc = GRID_DEFAULT_CELL;
        bgc.bg = fgc.fg;

        match look {
            NumberLook::None => {}
            NumberLook::Small { at, text, format } => {
                w.cursor_to(at.0, at.1);
                w.nputs(-1, &fgc, text.to_string().as_bytes());
                if format {
                    panes_draw_format(d, w, wp, area, &fgc);
                }
            }
            NumberLook::Big { cells, format, letter } => {
                for (x, y) in cells {
                    w.cursor_to(x, y);
                    w.putc(&bgc, b' ');
                }
                if format {
                    panes_draw_format(d, w, wp, area, &fgc);
                }
                if let Some((at, letter)) = letter {
                    w.cursor_to(at.0, at.1);
                    w.nputs(-1, &fgc, letter.to_string().as_bytes());
                }
            }
        }
    }
}

/// Draws pane `pane` of the map: its contents, then its number
/// (`window_panes_draw_pane`). The pane's area goes in `areas`, and
/// `preview` is drawn for the mode's own pane when it fits.
#[expect(clippy::too_many_arguments, reason = "the mode's data split from its screen")]
unsafe fn panes_draw_pane(
    d: PanesDraw,
    w: &mut PenWriter<'_>,
    areas: &mut Areas,
    preview: Option<&Screen>,
    mode_pane: PaneId,
    pane: &MapPane,
    status: StatusAt,
    scale: Scale,
) {
    unsafe {
        let (Some(cell), Some(index)) = (pane.cell, pane.index) else { return };
        if !pane.visible {
            return;
        }
        let Some(area) = map::pane_area(cell, pane.status_border, status, scale) else { return };
        let wp = pane.id;
        let Some(base) = pane_screen(wp) else { return };
        areas.push(pane.id, area);

        w.cursor_to(area.x, area.y);
        let base = base.borrow();
        let mut s = &*base;
        if let Some(preview) = preview
            && pane.id == mode_pane
            && area.sx <= preview.grid.sx
            && area.sy <= preview.grid.sy
        {
            s = preview;
        }
        if scale.fits() {
            w.fast_copy(s, 0, s.grid.hsize, area.sx, area.sy);
        } else {
            w.preview(s, area.sx, area.sy);
        }
        // The colours are formats, which may read the pane's screen.
        drop(base);
        panes_draw_number(d, w, wp, index, area);
    }
}

/// Draws the map into the mode's screen (`window_panes_draw_screen`).
unsafe fn panes_draw_screen(data: &mut PanesData) {
    unsafe {
        let Some((source_s, source_wl, w)) = panes_source(data) else { return };
        let Some((root, (osx, osy), cells)) = with_window(w, |w| {
            let layout = &w.state.layout;
            let root = layout.saved_root().or(layout.root())?;
            let root_cell = layout.cell(root).expect("a root cell");
            Some((root, (root_cell.sx, root_cell.sy), map_cell(layout, root)))
        })
        .flatten() else {
            return;
        };
        let scale = Scale {
            osx,
            osy,
            dsx: data.screen.size_x(),
            dsy: data.screen.size_y(),
        };
        let pane_status = window_pane_status_of(w);
        let status = match pane_status {
            PaneStatus::Top => StatusAt::Top,
            PaneStatus::Bottom => StatusAt::Bottom,
            PaneStatus::Off => StatusAt::Off,
        };
        let panes = map_panes(w, root, pane_status);

        let mode_wp = data.wp;
        let d = PanesDraw {
            mode_wp,
            source: (source_s, source_wl),
        };
        let s = data.session.filter(|&id| session_exists(id));

        let PanesData { wp: mode_pane, screen, preview, areas, .. } = data;
        areas.clear();
        let mut pen = ScreenPen::new(WriteTarget::None);
        let mut wr = pen.writer(screen);
        wr.clear_screen(8);
        for pane in &panes {
            panes_draw_pane(d, &mut wr, areas, preview.as_deref(), *mode_pane, pane, status, scale);
        }

        // The border style is the mode pane's window's, expanded for
        // the target's session.
        let curw = if s.is_none() { None } else { session_curw_id(s) };
        let ft = format_create_defaults(null_mut(), None, s, curw, Some(mode_wp));
        let mut border_gc = GRID_DEFAULT_CELL;
        style_apply(&mut border_gc, window_options(pane_window_id(mode_wp)), "display-panes-border-style", Some(&ft));
        for (x, y, kind) in BorderMap::build(&cells, &panes, status, scale).cells() {
            let mut gc = border_gc;
            gc.attr |= GridAttr::GRID_ATTR_CHARSET;
            utf8_set(&mut gc.data, CELL_BORDERS[kind as usize]);
            wr.cursor_to(x, y);
            wr.cell(&gc);
        }
        wr.finish();

        pane_set_flags(mode_wp, WindowPaneFlags::PANE_REDRAW);
    }
}

/// Starts the mode with what the command worked out (`window_panes_init`).
/// Without it (another caller) the mode does not start.
unsafe fn window_panes_init(ctx: &ModeCtx, start: ModeStart<'_>) -> Option<Box<dyn WindowModeImpl>> {
    unsafe {
        let start = start.start?;
        let Ok(start) = start.downcast::<PanesStart>() else {
            debug_assert!(false, "panes-mode started without a PanesStart");
            return None;
        };
        let wp = ctx.wp;
        let w = pane_window_id(wp);
        let (sx, sy) = {
            let base = pane_screen(wp)?;
            let base = base.borrow();
            (base.size_x(), base.size_y())
        };

        let mut data = Box::new(PanesData {
            wp: ctx.wp,
            session: start.session,
            source_session: start.source_session,
            source_window: start.source_window,
            screen: Screen::new(sx, sy, 0),
            preview: None,
            timer: None,
            template: start.template,
            ignore_keys: start.ignore_keys,
            zoomed: -1,
            areas: Areas::default(),
        });
        data.screen.mode &= !ModeFlag::MODE_CURSOR;

        // The zoom resizes the pane, and the mode once it has started.
        if start.zoom {
            data.zoomed = i32::from(window_zoomed(w));
            if data.zoomed == 0 {
                panes_set_preview(&mut data, wp);
                if window_zoom(wp) == 0 {
                    server_redraw_window(w);
                }
            }
        }

        if start.delay != 0 {
            let pane = data.wp;
            data.timer = timer_add(
                Duration::from_millis(u64::from(start.delay)),
                Box::new(move || {
                    // The callback resets the pane's mode, which drops
                    // this timer: the event loop allows it.
                    if let Some(wp) = Some(pane).filter(|&id| pane_exists(id)) {
                        window_pane_reset_mode(wp);
                    }
                }),
            );
        }

        panes_draw_screen(&mut data);
        Some(data)
    }
}

/// Ends the mode: unzooms the window if the mode zoomed it and redraws
/// it (`window_panes_free`).
impl Drop for PanesData {
    fn drop(&mut self) {
        self.timer = None;
        // SAFETY: a mode is dropped outside the calls into it, and its
        // pane is found by its id.
        unsafe {
            let Some(wp) = Some(self.wp).filter(|&id| pane_exists(id)) else { return };
            let w = pane_window_id(wp);
            if self.zoomed == 0 {
                server_unzoom_window(w);
            }
            server_redraw_window(w);
            server_redraw_window_borders(w);
            server_status_window(w);
        }
    }
}

/// Runs the template for pane `target` in client `c`'s queue
/// (`window_panes_run_command`).
unsafe fn panes_run_command(data: &PanesData, c: Option<ClientId>, target: PaneId) {
    unsafe {
        let pane = format!("%{}", target.0).into_bytes();
        match data.template.make(&[pane]) {
            Ok(parsed) => {
                if let Some(list) = parsed.list() {
                    cmdq_append(c, cmdq_get_command(list, None));
                }
            }
            Err(error) => {
                cmdq_append(c, cmdq_get_error(error.as_bytes()));
            }
        }
    }
}

/// The pane a key or a click picks, None with -N
/// (`window_panes_get_target`).
unsafe fn panes_target(data: &PanesData, key: KeyCode, m: Option<&MouseEvent>) -> Option<PaneId> {
    unsafe {
        if data.ignore_keys {
            return None;
        }
        if KEYC_IS_MOUSE(key) {
            let wp = data.wp;
            if key != KEYC_MOUSEDOWN1_PANE {
                return None;
            }
            let (x, y) = m.and_then(|m| cmd_mouse_at(wp, m, false))?;
            return data.areas.find(x, y).filter(|&id| pane_exists(id));
        }
        let index = map::key_index(key)?;
        let (_, _, w) = panes_source(data)?;
        with_window(w, |w| window_pane_at_index(w, index)).flatten()
    }
}

impl WindowModeImpl for PanesData {
    fn screen(&self) -> Option<ScreenRef<'_>> {
        Some(ScreenRef::Plain(&self.screen))
    }

    fn screen_mut(&mut self) -> Option<ScreenMut<'_>> {
        Some(ScreenMut::Plain(&mut self.screen))
    }

    /// The pane's size changed: the map is drawn again
    /// (`window_panes_resize`).
    unsafe fn resize(&mut self, _ctx: &ModeCtx, sx: u32, sy: u32) {
        self.screen.resize(sx, sy, false);
        unsafe { panes_draw_screen(self) };
    }

    /// A key or click: Escape and q leave, a pane's number, letter or
    /// area runs the template for it and leaves, anything else leaves
    /// unless -N (`window_panes_key`).
    unsafe fn key(
        &mut self,
        ctx: &ModeCtx,
        c: Option<ClientId>,
        _s: Option<SessionId>,
        _wl: Option<WinlinkId>,
        key: KeyCode,
        m: Option<&MouseEvent>,
    ) -> bool {
        unsafe {
            let wp = ctx.wp;
            if key == KeyCode::from(b'\x1b') || key == KeyCode::from(b'q') {
                window_pane_reset_mode(wp);
                return true;
            }

            let Some(target) = panes_target(self, key, m) else {
                if !self.ignore_keys && !KEYC_IS_MOUSE(key) {
                    window_pane_reset_mode(wp);
                }
                return true;
            };

            let w = pane_window_id(wp);
            if window_zoomed(w) {
                window_unzoom(w, 1);
            }
            panes_run_command(self, c, target);
            window_pane_reset_mode(wp);
        }
        true
    }
}
