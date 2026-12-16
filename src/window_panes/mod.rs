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

use std::any::Any;
use std::ffi::CStr;
use std::ptr::{NonNull, null_mut};
use std::time::Duration;

use map::{Area, Areas, BorderMap, MapCell, MapCellKind, MapPane, NumberLook, Scale, StatusAt};
use tmux_event::{TimerHandle, timer_add};
use tmux_grid::{GRID_DEFAULT_CELL, GridAttr, GridCell};
use tmux_utf8::utf8_set;

use crate::arguments::Args;
use crate::cmd::cmd_mouse_at;
use crate::cmd::cmd_queue::{cmdq_append, cmdq_get_command, cmdq_get_error};
use crate::cmd::mode_op::PanesStart;
use crate::cmd::wait::PreparedCommands;
use crate::format::{format_create_defaults, format_free, format_single};
use crate::format_draw::format_draw;
use crate::layout::{Layout, LayoutCellId, pane_layout_cell, pane_saved_layout_cell};
use crate::links::WinlinkId;
use crate::options::options_get_string;
use crate::screen::screen_resize;
use crate::screen_write::{
    screen_write_cell, screen_write_clearscreen, screen_write_cursormove, screen_write_fast_copy,
    screen_write_preview, screen_write_putc, screen_write_puts, screen_write_start,
    screen_write_stop,
};
use crate::server_fn::{
    server_redraw_window, server_redraw_window_borders, server_status_window, server_unzoom_window,
};
use crate::session::session_from_id;
use crate::style::style_apply;
use crate::window::{
    pane_from_id, pane_ptr_from_id, window_from_id, window_get_pane_status, window_pane_at_index,
    window_pane_index, window_pane_reset_mode, window_pane_visible, window_pane_window,
    window_panes, window_unzoom, window_zoom, winlink_find_by_window,
};
use crate::{
    CELL_BORDERS, Client, CmdFindState, KEYC_IS_MOUSE, KeyCode, LayoutType, ModeFlag, MouseEvent,
    PaneId, PaneStatus, Screen, ScreenWriteCtx, Session, SessionId, Window, WindowId, WindowMode,
    WindowModeEntry, WindowModeFlags, WindowPane, WindowPaneFlags, screen_size_x, screen_size_y,
};

pub static WINDOW_PANES_MODE: WindowMode = WindowMode {
    name: "panes-mode",
    flags: WindowModeFlags::HIDE_PANE_STATUS
        .union(WindowModeFlags::NO_STACK)
        .union(WindowModeFlags::FILL_WINDOW)
        .union(WindowModeFlags::HIDE_SCROLLBARS),

    init: window_panes_init,
    free: window_panes_free,
    resize: window_panes_resize,
    key: Some(window_panes_key),
    default_format: None,
    update: None,
    style_changed: None,
    key_table: None,
    command: None,
    formats: None,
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
unsafe fn panes_source(data: &PanesData) -> Option<(*mut Session, Option<WinlinkId>, *mut Window)> {
    unsafe {
        let w = window_from_id(data.source_window)?;
        let find = |s: Option<SessionId>| s.and_then(|s| winlink_find_by_window(s, data.source_window)).map(|wl| wl.id);
        let mut s = data.source_session;
        let mut wl = find(s);
        if wl.is_none() {
            s = data.session;
            wl = find(s);
        }
        let s = s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        Some((s, wl, w))
    }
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
unsafe fn map_panes(w: *mut Window, root: LayoutCellId, status: PaneStatus) -> Vec<MapPane> {
    unsafe {
        window_panes(&*w)
            .map(|wp| {
                let layout = &(*w).state.layout;
                let saved = pane_saved_layout_cell(wp);
                let lc = saved.or_else(|| pane_layout_cell(wp));
                let mut index = 0;
                MapPane {
                    id: PaneId((*wp).id),
                    index: (window_pane_index(wp, &raw mut index) == 0).then_some(index),
                    visible: saved.is_some() || window_pane_visible(wp),
                    cell: lc.and_then(|lc| layout.cell(lc)).map(|c| (c.xoff as u32, c.yoff as u32, c.sx, c.sy)),
                    status_border: lc.is_some_and(|lc| layout.add_horizontal_border(root, lc, status)),
                }
            })
            .collect()
    }
}

/// Copies the pane's screen before the zoom changes it
/// (`window_panes_set_preview`).
unsafe fn panes_set_preview(data: &mut PanesData, wp: *mut WindowPane) {
    unsafe {
        let src = &raw mut (*wp).term.base;
        let (sx, sy) = (screen_size_x(src), screen_size_y(src));
        let mut dst = Box::new(Screen::new(sx, sy, 0));
        let mut ctx = ScreenWriteCtx::new();
        screen_write_start(&raw mut ctx, &mut *dst);
        screen_write_fast_copy(&raw mut ctx, src, 0, (*src).grid.hsize, sx, sy);
        screen_write_stop(&raw mut ctx);
        dst.mode = (*src).mode;
        dst.cx = (*src).cx;
        dst.cy = (*src).cy;
        data.preview = Some(dst);
    }
}

/// display-panes-format expanded for pane `wp`, drawn at `x`, `y` in
/// `sx` columns (`window_panes_draw_format`).
unsafe fn panes_draw_format(data: &PanesData, ctx: *mut ScreenWriteCtx, wp: *mut WindowPane, area: Area, gc: &GridCell) {
    unsafe {
        if area.sx == 0 {
            return;
        }
        let mode_wp = pane_ptr_from_id(Some(data.wp));
        let format = options_get_string((*window_pane_window(mode_wp)).options, "display-panes-format");
        if *format == b'\0' {
            return;
        }
        let Some((s, wl, _)) = panes_source(data) else { return };
        if s.is_null() {
            return;
        }
        let format = CStr::from_ptr(format.cast()).to_string_lossy();
        let expanded = format_single(null_mut(), &format, null_mut(), s, wl, wp);
        let bytes = expanded.to_bytes();
        if !bytes.is_empty() {
            screen_write_cursormove(ctx, area.x as i32, area.y as i32, 0);
            format_draw(ctx, gc, area.sx, bytes, null_mut(), 0);
        }
    }
}

/// Draws pane `wp`'s number `pane` in `area` (`window_panes_draw_number`).
unsafe fn panes_draw_number(data: &PanesData, ctx: *mut ScreenWriteCtx, wp: *mut WindowPane, pane: u32, area: Area) {
    unsafe {
        let mode_wp = pane_ptr_from_id(Some(data.wp));
        let oo = (*window_pane_window(mode_wp)).options;
        let has_format = *options_get_string(oo, "display-panes-format") != b'\0';
        let look = map::number_look(pane, area, has_format);
        if look == NumberLook::None {
            return;
        }

        // The colours are formats, expanded for the source session and
        // winlink (its current one if none) and the pane.
        let (s, wl) = match panes_source(data) {
            Some((s, wl, _)) if !s.is_null() => (s, wl.or((*s).curw_id())),
            Some((s, wl, _)) => (s, wl),
            None => (null_mut(), None),
        };
        let w = window_pane_window(wp);
        let name = if (*w).state.active == Some(PaneId((*wp).id)) {
            "display-panes-active-colour"
        } else {
            "display-panes-colour"
        };
        let ft = format_create_defaults(null_mut(), null_mut(), s, wl, wp);
        let mut fgc = GRID_DEFAULT_CELL;
        style_apply(&mut fgc, oo, name, ft);
        format_free(ft);
        let mut bgc = GRID_DEFAULT_CELL;
        bgc.bg = fgc.fg;

        match look {
            NumberLook::None => {}
            NumberLook::Small { at, text, format } => {
                screen_write_cursormove(ctx, at.0 as i32, at.1 as i32, 0);
                screen_write_puts!(ctx, &fgc, "{}", text);
                if format {
                    panes_draw_format(data, ctx, wp, area, &fgc);
                }
            }
            NumberLook::Big { cells, format, letter } => {
                for (x, y) in cells {
                    screen_write_cursormove(ctx, x as i32, y as i32, 0);
                    screen_write_putc(ctx, &bgc, b' ');
                }
                if format {
                    panes_draw_format(data, ctx, wp, area, &fgc);
                }
                if let Some((at, letter)) = letter {
                    screen_write_cursormove(ctx, at.0 as i32, at.1 as i32, 0);
                    screen_write_puts!(ctx, &fgc, "{}", letter);
                }
            }
        }
    }
}

/// Draws pane `pane` of the map: its contents, then its number
/// (`window_panes_draw_pane`).
unsafe fn panes_draw_pane(
    data: &mut PanesData,
    ctx: *mut ScreenWriteCtx,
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
        let Some(wp) = pane_from_id(pane.id) else { return };
        data.areas.push(pane.id, area);

        screen_write_cursormove(ctx, area.x as i32, area.y as i32, 0);
        let mut s = &raw mut (*wp).term.base;
        if let Some(preview) = data.preview.as_deref_mut()
            && pane.id == data.wp
            && area.sx <= screen_size_x(preview)
            && area.sy <= screen_size_y(preview)
        {
            s = preview;
        }
        if scale.fits() {
            screen_write_fast_copy(ctx, s, 0, (*s).grid.hsize, area.sx, area.sy);
        } else {
            screen_write_preview(ctx, s, area.sx, area.sy);
        }
        panes_draw_number(data, ctx, wp, index, area);
    }
}

/// Draws the map into the mode's screen (`window_panes_draw_screen`).
unsafe fn panes_draw_screen(data: &mut PanesData) {
    unsafe {
        let Some((_, _, w)) = panes_source(data) else { return };
        let Some(root) = (*w).state.layout.saved_root().or((*w).state.layout.root()) else {
            return;
        };
        let root_cell = (*w).state.layout.cell(root).expect("a root cell");
        let scale = Scale {
            osx: root_cell.sx,
            osy: root_cell.sy,
            dsx: screen_size_x(&data.screen),
            dsy: screen_size_y(&data.screen),
        };
        let pane_status = window_get_pane_status(&*w);
        let status = match pane_status {
            PaneStatus::Top => StatusAt::Top,
            PaneStatus::Bottom => StatusAt::Bottom,
            PaneStatus::Off => StatusAt::Off,
        };
        let cells = map_cell(&(*w).state.layout, root);
        let panes = map_panes(w, root, pane_status);

        data.areas.clear();
        let mut ctx = ScreenWriteCtx::new();
        screen_write_start(&raw mut ctx, &mut data.screen);
        screen_write_clearscreen(&raw mut ctx, 8);
        for pane in &panes {
            panes_draw_pane(data, &raw mut ctx, pane, status, scale);
        }

        // The border style is the mode pane's window's, expanded for
        // the target's session.
        let mode_wp = pane_ptr_from_id(Some(data.wp));
        let s = data.session.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let curw = if s.is_null() { None } else { (*s).curw_id() };
        let ft = format_create_defaults(null_mut(), null_mut(), s, curw, mode_wp);
        let mut border_gc = GRID_DEFAULT_CELL;
        style_apply(&mut border_gc, (*window_pane_window(mode_wp)).options, "display-panes-border-style", ft);
        format_free(ft);
        for (x, y, kind) in BorderMap::build(&cells, &panes, status, scale).cells() {
            let mut gc = border_gc;
            gc.attr |= GridAttr::GRID_ATTR_CHARSET;
            utf8_set(&mut gc.data, CELL_BORDERS[kind as usize]);
            screen_write_cursormove(&raw mut ctx, x as i32, y as i32, 0);
            screen_write_cell(&raw mut ctx, &gc);
        }
        screen_write_stop(&raw mut ctx);

        (*mode_wp).flags |= WindowPaneFlags::PANE_REDRAW;
    }
}

/// The mode's data.
///
/// # Safety
/// `wme` must be a panes-mode entry whose init has run.
unsafe fn panes_data<'a>(wme: NonNull<WindowModeEntry>) -> &'a mut PanesData {
    unsafe { &mut *(*wme.as_ptr()).data.cast::<PanesData>() }
}

/// Starts the mode with what the command worked out (`window_panes_init`).
/// Without it (another caller) the mode does not start.
unsafe fn window_panes_init(wme: NonNull<WindowModeEntry>, _fs: *mut CmdFindState, _args: Option<&Args>) -> *mut Screen {
    unsafe {
        let Some(start) = (*wme.as_ptr()).start.take() else {
            return null_mut();
        };
        let Ok(start) = (start as Box<dyn Any>).downcast::<PanesStart>() else {
            debug_assert!(false, "panes-mode started without a PanesStart");
            return null_mut();
        };
        let wp = pane_ptr_from_id((*wme.as_ptr()).wp);
        let w = window_pane_window(wp);
        let (sx, sy) = (screen_size_x(&(*wp).term.base), screen_size_y(&(*wp).term.base));

        let mut data = Box::new(PanesData {
            wp: PaneId((*wp).id),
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

        // The data is the entry's before the zoom, which resizes the
        // pane and so the mode (3.8 sets it first too). From here on it
        // is reached through the pointer only, never a borrow held
        // across a call that may come back to it.
        let data = Box::into_raw(data);
        (*wme.as_ptr()).data = data.cast();

        if start.zoom {
            (*data).zoomed = i32::from((*w).state.zoomed);
            if (*data).zoomed == 0 {
                panes_set_preview(&mut *data, wp);
                if window_zoom(wp) == 0 {
                    server_redraw_window(w);
                }
            }
        }

        if start.delay != 0 {
            let pane = (*data).wp;
            (*data).timer = timer_add(
                Duration::from_millis(u64::from(start.delay)),
                Box::new(move || {
                    // The callback resets the pane's mode, which drops
                    // this timer: the event loop allows it.
                    if let Some(wp) = pane_from_id(pane) {
                        window_pane_reset_mode(wp);
                    }
                }),
            );
        }

        panes_draw_screen(&mut *data);
        &raw mut (*data).screen
    }
}

/// Ends the mode: unzooms the window if the mode zoomed it and redraws
/// it (`window_panes_free`).
unsafe fn window_panes_free(wme: NonNull<WindowModeEntry>) {
    unsafe {
        let mut data = Box::from_raw((*wme.as_ptr()).data.cast::<PanesData>());
        (*wme.as_ptr()).data = null_mut();
        data.timer = None;

        let w = window_pane_window(pane_ptr_from_id((*wme.as_ptr()).wp));
        if data.zoomed == 0 {
            server_unzoom_window(w);
        }
        server_redraw_window(w);
        server_redraw_window_borders(w);
        server_status_window(w);

        // The screen and the preview are dropped with the data.
        drop(data);
    }
}

/// The pane's size changed: the map is drawn again (`window_panes_resize`).
unsafe fn window_panes_resize(wme: NonNull<WindowModeEntry>, sx: u32, sy: u32) {
    unsafe {
        let data = panes_data(wme);
        screen_resize(&mut data.screen, sx, sy, 0);
        panes_draw_screen(data);
    }
}

/// Runs the template for pane `target` in client `c`'s queue
/// (`window_panes_run_command`).
unsafe fn panes_run_command(data: &PanesData, c: *mut Client, target: *mut WindowPane) {
    unsafe {
        let pane = format!("%{}", (*target).id).into_bytes();
        match data.template.make(&[pane]) {
            Ok(parsed) => {
                if let Some(list) = parsed.list() {
                    cmdq_append(c, cmdq_get_command(list.as_ptr(), None));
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
unsafe fn panes_target(wme: NonNull<WindowModeEntry>, key: KeyCode, m: *mut MouseEvent) -> *mut WindowPane {
    unsafe {
        let data = panes_data(wme);
        if data.ignore_keys {
            return null_mut();
        }
        if KEYC_IS_MOUSE(key) {
            let (mut x, mut y) = (0, 0);
            let wp = pane_ptr_from_id((*wme.as_ptr()).wp);
            if key != crate::key_codes::KEYC_MOUSEDOWN1_PANE
                || m.is_null()
                || cmd_mouse_at(wp, &*m, &raw mut x, &raw mut y, 0) != 0
            {
                return null_mut();
            }
            return data
                .areas
                .find(x, y)
                .and_then(|id| pane_from_id(id))
                .unwrap_or(null_mut());
        }
        let Some(index) = map::key_index(key) else { return null_mut() };
        let Some((_, _, w)) = panes_source(data) else { return null_mut() };
        window_pane_at_index(&*w, index)
    }
}

/// A key or click: Escape and q leave, a pane's number, letter or area
/// runs the template for it and leaves, anything else leaves unless -N
/// (`window_panes_key`).
unsafe fn window_panes_key(
    wme: NonNull<WindowModeEntry>,
    c: *mut Client,
    _s: *mut Session,
    _wl: Option<WinlinkId>,
    key: KeyCode,
    m: *mut MouseEvent,
) {
    unsafe {
        let wp = pane_ptr_from_id((*wme.as_ptr()).wp);
        if key == KeyCode::from(b'\x1b') || key == KeyCode::from(b'q') {
            window_pane_reset_mode(wp);
            return;
        }

        let target = panes_target(wme, key, m);
        if target.is_null() {
            if !panes_data(wme).ignore_keys && !KEYC_IS_MOUSE(key) {
                window_pane_reset_mode(wp);
            }
            return;
        }

        let w = window_pane_window(wp);
        if (*w).state.zoomed {
            window_unzoom(w, 1);
        }
        panes_run_command(panes_data(wme), c, target);
        window_pane_reset_mode(wp);
    }
}
