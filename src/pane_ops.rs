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
//! Carries out the pane commands' [`PaneOp`] values: the adapter between
//! the commands and the C-shaped window, layout and spawn code.

use std::ffi::{CString, c_int};
use std::mem::zeroed;
use std::ptr::{NonNull, null, null_mut};

use tmux_grid::Grid;

use crate::arguments::string_percentage;
use crate::cmd::cmd_find::{
    cmd_find_from_session, cmd_find_from_winlink, cmd_find_from_winlink_pane,
};
use crate::cmd::cmd_queue::{
    CmdqItem, cmdq_get_client, cmdq_get_current, cmdq_get_event, cmdq_get_target, cmdq_insert_hook,
    cmdq_print, cmdq_print_bytes,
};
use crate::cmd::context::QuietError;
use crate::cmd::pane_op::{
    BreakPane, Direction, FloatingArgs, FloatingMove, JoinPane, MoveFloating, PaneOp, ResizePane,
    SelectPane, SpawnRequest, SplitKind, SplitWindow, SwapWith, percentage_and_expand,
};
use crate::cmd::{cmd_mouse_pane, cmd_mouse_window};
use crate::colour::colour_palette_from_option;
use crate::environ::{Environ, EnvironFlags};
use crate::events::events_fire_window;
use crate::format::{
    FORMAT_NONE, FormatFlags, format_create, format_defaults, format_expand, format_free,
    format_single_bytes, format_single_from_target, format_true,
};
use crate::input::input_fire_pane_title_changed;
use crate::layout::{
    LayoutCellId, layout_fix_offsets, layout_fix_panes, layout_floating_args_parse,
    layout_get_floating_cell, layout_get_tiled_cell, layout_init, layout_resize_layout,
    layout_resize_pane, layout_resize_pane_to, layout_search_by_border, pane_layout_cell,
};
use crate::links::WinlinkId;
use crate::names::default_window_name;
use crate::options::{
    options_get_number___, options_get_string_, options_search, options_set_number,
    options_set_parent, options_set_string, options_set_string_bytes,
};
use crate::resize::recalculate_sizes;
use crate::screen_redraw::redraw_invalidate_scene;
use crate::server::{
    MARKED_PANE, clients_iter, server_check_marked, server_clear_marked, server_is_marked,
    server_set_marked,
};
use crate::server_client::{client_from_id, client_get_session, client_to_id};
use crate::server_fn::{
    server_kill_pane, server_kill_window, server_link_window, server_redraw_client,
    server_redraw_session, server_redraw_window, server_redraw_window_borders,
    server_status_session, server_status_session_group, server_status_window, server_unlink_window,
    server_unzoom_window,
};
use crate::session::{session_attach, session_from_id, session_has, session_select};
use crate::spawn::spawn_pane;
use crate::tty::tty_window_bigger;
use crate::window::{
    pane_from_id, window_active_pane, window_active_pane_is_over_zoom, window_apply,
    window_count_panes, window_create, window_fire_pane_moved, window_get_pane_lines,
    window_get_pane_status, window_pane_find, window_pane_find_by_id, window_pane_has_border,
    window_pane_is_floating, window_pane_ptr, window_pane_set_window, window_pane_stack_remove,
    window_pane_start_input, window_pane_visible, window_pane_window, window_panes,
    window_pop_zoom, window_push_zoom, window_redraw_active_switch, window_remove_pane,
    window_set_active_pane, window_set_name, window_take_pane, window_unzoom, window_zoom,
    winlink_find_by_index, winlink_find_by_window, winlink_of, winlink_shuffle_up, winlink_window,
};
use crate::window_border::window_set_fill_cells;
use crate::{
    _s, Client, ClientFlag, CmdFindFlags, CmdFindState, LayoutType, MouseDrag, MouseEvent,
    PANE_MAXIMUM, PANE_MINIMUM, PaneId, PaneLines, PaneStatus, SPAWN_BEFORE, SPAWN_DETACHED,
    SPAWN_EMPTY, SPAWN_FLOATING, SPAWN_FLOATOVERZOOM, SPAWN_FULLSIZE, SPAWN_HORIZONTAL, SPAWN_KILL,
    SPAWN_RESPAWN, SPAWN_SPLIT, SPAWN_ZOOM, Session, SpawnContext, SpawnFlags, Window, WindowId,
    WindowPane, WindowPaneFlags, layout, screen_size_y,
};

/// The spawn context for `req` from the command of `item`, with
/// `flags`. The directory is in `cwd`, which must live until the spawn
/// is done.
pub(crate) fn spawn_context_for(
    item: *mut CmdqItem,
    req: &SpawnRequest,
    cwd: &Option<CString>,
    flags: SpawnFlags,
) -> SpawnContext {
    let mut sc = SpawnContext::new();
    sc.item = item;
    // Arguments come from C strings and hold no NUL.
    sc.argv = req.argv.iter().map(|arg| CString::new(arg.as_slice()).expect("argument with a NUL")).collect();
    let mut extra = Environ::new();
    for var in &req.environ {
        extra.put(var, EnvironFlags::empty());
    }
    sc.environ = Some(Box::new(extra));
    sc.idx = -1;
    sc.cwd = cwd.as_ref().map_or(null(), |c| c.as_ptr().cast());
    sc.flags = flags;
    sc.lc = None;
    sc
}

/// The directory of `req` as `spawn_pane` takes it.
pub(crate) fn spawn_cwd(req: &SpawnRequest) -> Option<CString> {
    req.cwd
        .as_ref()
        .map(|c| CString::new(c.as_slice()).expect("directory with a NUL"))
}

/// What carrying out a [`PaneOp`] left the command's item to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    /// Nothing: the item is done.
    Done,
    /// Wait: something was started that continues the item when it is
    /// done (split-window -I reading the client's input).
    Wait,
}

/// Carries out `op` for the queue item `item`. An error is the
/// command's error, printed by the caller, or a [`QuietError`] where C
/// fails without a message.
///
/// # Safety
///
/// `item` is the live item of the command that recorded `op`.
pub unsafe fn pane_op_apply(item: *mut CmdqItem, op: PaneOp) -> Result<Applied, Box<dyn std::error::Error>> {
    debug_assert!(!item.is_null(), "pane commands do not run detached");
    unsafe {
        match op {
            PaneOp::Split(split) => return split_window(item, *split),
            PaneOp::Kill(pane) => {
                if let Some(wp) = pane_from_id(pane) {
                    server_kill_pane(wp);
                }
            }
            PaneOp::KillOthers {
                session,
                winlink,
                keep,
                filter,
            } => {
                let w = winlink_window(winlink);
                let s = session.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
                // Filters come from C strings and hold no NUL.
                let filter = filter.map(|f| CString::new(f).expect("filter with a NUL"));
                server_unzoom_window(w);
                // window_panes copies the IDs: panes are removed as it goes.
                for wp in window_panes(w) {
                    if (*wp).id == keep.0 || !filter_true(item, filter.as_ref(), s, Some(winlink), wp) {
                        continue;
                    }
                    window_remove_pane(w, wp);
                }
                server_redraw_window(w);
            }
            PaneOp::Rotate { winlink, down, zoom } => {
                let w = winlink_window(winlink);
                let current = cmdq_get_current(item);
                let wl = winlink;

                window_push_zoom(w, false, zoom);
                let (events, next) = (*w).state.rotate(down);
                window_apply(w, events);
                let wp = window_pane_ptr(Some(next));

                window_set_active_pane(w, wp, 1);
                cmd_find_from_winlink_pane(current, wl, wp, CmdFindFlags::empty());
                window_pop_zoom(w);
                redraw_invalidate_scene(&*w);
                server_redraw_window(w);
            }
            PaneOp::Swap {
                source,
                source_pane,
                target,
                target_pane,
                with,
                detached,
                zoom,
            } => {
                let dst_w = winlink_window(target);
                let dst_wp = window_pane_ptr(Some(target_pane));
                let mut src_w = winlink_window(source);
                let mut src_wp = window_pane_ptr(Some(source_pane));
                let dst_idx = winlink_of(Some(target)).idx;
                let src_idx = winlink_of(Some(source)).idx;

                if (*src_w).state.modal == Some(source_pane) || (*dst_w).state.modal == Some(target_pane) {
                    return Err("pane is modal".into());
                }

                if window_push_zoom(dst_w, false, zoom) {
                    server_redraw_window(dst_w);
                }

                'out: {
                    if with != SwapWith::Source {
                        if window_pane_is_floating(&*dst_w, target_pane) {
                            let way = if with == SwapWith::Next { "down" } else { "up" };
                            if window_pop_zoom(dst_w) {
                                server_redraw_window(dst_w);
                            }
                            return Err(format!("cannot swap {way} on floating pane").into());
                        }
                        src_w = dst_w;
                        let forward = with == SwapWith::Next;
                        src_wp = window_pane_ptr(Some((*dst_w).state.neighbour(target_pane, forward)));
                    }

                    if src_w != dst_w && window_push_zoom(src_w, false, zoom) {
                        server_redraw_window(src_w);
                    }

                    if src_wp == dst_wp {
                        break 'out;
                    }

                    crate::server_client::server_client_remove_pane((*src_wp).id);
                    crate::server_client::server_client_remove_pane((*dst_wp).id);

                    // The order, the cells and the places.
                    let (src_id, dst_id) = (PaneId((*src_wp).id), PaneId((*dst_wp).id));
                    let events = if src_w == dst_w {
                        (*src_w).state.swap_panes(src_id, dst_id)
                    } else {
                        (*src_w).state.swap_panes_with(src_id, &mut (*dst_w).state, dst_id)
                    };

                    window_pane_set_window(src_wp, dst_w);
                    options_set_parent(&mut *(*src_wp).options, (*dst_w).options);
                    (*src_wp).flags |=
                        WindowPaneFlags::PANE_STYLECHANGED | WindowPaneFlags::PANE_THEMECHANGED;
                    window_pane_set_window(dst_wp, src_w);
                    options_set_parent(&mut *(*dst_wp).options, (*src_w).options);
                    (*dst_wp).flags |=
                        WindowPaneFlags::PANE_STYLECHANGED | WindowPaneFlags::PANE_THEMECHANGED;

                    window_apply(src_w, events);

                    if !detached {
                        if src_w != dst_w {
                            window_set_active_pane(src_w, dst_wp, 1);
                            window_set_active_pane(dst_w, src_wp, 1);
                        } else {
                            window_set_active_pane(src_w, dst_wp, 1);
                        }
                    } else {
                        if window_active_pane(src_w) == src_wp {
                            window_set_active_pane(src_w, dst_wp, 1);
                        }
                        if window_active_pane(dst_w) == dst_wp {
                            window_set_active_pane(dst_w, src_wp, 1);
                        }
                    }
                    if src_w != dst_w {
                        window_pane_stack_remove(src_w, src_wp);
                        window_pane_stack_remove(dst_w, dst_wp);
                        colour_palette_from_option(Some(&mut (*src_wp).term.palette), (*src_wp).options);
                        colour_palette_from_option(Some(&mut (*dst_wp).term.palette), (*dst_wp).options);
                    }
                    redraw_invalidate_scene(&*src_w);
                    redraw_invalidate_scene(&*dst_w);
                    server_redraw_window(src_w);
                    server_redraw_window(dst_w);
                    if src_w != dst_w {
                        window_fire_pane_moved(src_wp, src_w, src_idx, dst_w, dst_idx);
                        window_fire_pane_moved(dst_wp, dst_w, dst_idx, src_w, src_idx);
                    }
                    events_fire_window("window-layout-changed", src_w);
                    if src_w != dst_w {
                        events_fire_window("window-layout-changed", dst_w);
                    }
                }

                if window_pop_zoom(src_w) {
                    server_redraw_window(src_w);
                }
                if src_w != dst_w && window_pop_zoom(dst_w) {
                    server_redraw_window(dst_w);
                }
            }
            PaneOp::LastPane { winlink, input, zoom } => {
                let wl = winlink;
                let w = winlink_window(wl);
                let current = cmdq_get_current(item);
                let Some(last) = (*w).state.last_pane() else {
                    return Err("no last pane".into());
                };
                let lastwp = window_pane_ptr(Some(last));
                match input {
                    Some(on) => {
                        if on {
                            (*lastwp).flags &= !WindowPaneFlags::PANE_INPUTOFF;
                        } else {
                            (*lastwp).flags |= WindowPaneFlags::PANE_INPUTOFF;
                        }
                        server_redraw_window_borders(window_pane_window(lastwp));
                        server_status_window(window_pane_window(lastwp));
                    }
                    None => {
                        // Only a pane the zoom hides unzooms it (3.8).
                        let visible = (*w).state.shown_for_select(last);
                        if !visible && window_push_zoom(w, false, zoom) {
                            server_redraw_window(w);
                        }
                        window_redraw_active_switch(w, lastwp);
                        if window_set_active_pane(w, lastwp, 1) != 0 {
                            cmd_find_from_winlink(current, wl, CmdFindFlags::empty());
                            select_pane_redraw(w);
                        }
                        if !visible && window_pop_zoom(w) {
                            server_redraw_window(w);
                        }
                    }
                }
            }
            PaneOp::Mark {
                session,
                winlink,
                pane,
                clear,
                only_visible,
            } => {
                let s = session.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
                let wl = Some(winlink);
                let wp = window_pane_ptr(Some(pane));
                if only_visible && !window_pane_visible(wp) {
                    return Ok(Applied::Done);
                }
                let lastwp = if server_check_marked() {
                    MARKED_PANE.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut())
                } else {
                    null_mut()
                };

                if clear || server_is_marked(s, wl, wp) {
                    server_clear_marked();
                } else {
                    server_set_marked(s, wl, wp);
                }
                let markedwp = MARKED_PANE.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

                // The event is about the marked pane, or else the pane that
                // lost the mark, or else the target.
                let subject = if !markedwp.is_null() {
                    markedwp
                } else if !lastwp.is_null() {
                    lastwp
                } else {
                    wp
                };
                let mut payload = crate::events::payload_for_pane(subject);
                if !markedwp.is_null() {
                    payload.set("new_pane", crate::events::payload_pane(markedwp));
                }
                if !lastwp.is_null() {
                    payload.set("old_pane", crate::events::payload_pane(lastwp));
                }
                payload.set_int("marked", (!markedwp.is_null()) as i32);
                crate::events::events_fire("marked-pane-changed", payload, null_mut());

                for changed in [lastwp, markedwp] {
                    if !changed.is_null() {
                        (*changed).flags |= WindowPaneFlags::PANE_REDRAW
                            | WindowPaneFlags::PANE_STYLECHANGED
                            | WindowPaneFlags::PANE_THEMECHANGED;
                        server_redraw_window_borders(window_pane_window(changed));
                        server_status_window(window_pane_window(changed));
                    }
                }
                // Marking a floating pane brings it to the top (3.8).
                let w = window_pane_window(wp);
                if window_pane_is_floating(&*w, pane) {
                    window_redraw_active_switch(w, wp);
                    window_set_active_pane(w, wp, 1);
                }
            }
            PaneOp::Select(select) => select_pane(item, select)?,
            PaneOp::TrimHistory(pane) => {
                let Some(wp) = pane_from_id(pane) else {
                    return Ok(Applied::Done);
                };
                if !(*wp).modes.is_empty() {
                    return Ok(Applied::Done);
                }
                let gd: *mut Grid = &raw mut *(*wp).term.base.grid;
                let mut adjust = screen_size_y(&raw mut (*wp).term.base) - 1 - (*wp).term.base.cy;
                if adjust > (*gd).hsize {
                    adjust = (*gd).hsize;
                }
                (*gd).remove_history(adjust);
                (*wp).term.base.cy += adjust;
                (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
            }
            PaneOp::ResizeByMouse => start_mouse_drag(item, true),
            PaneOp::MoveByMouse => start_mouse_drag(item, false),
            PaneOp::ToggleZoom { winlink, pane } => {
                let w = winlink_window(winlink);
                if (*w).state.zoomed {
                    window_unzoom(w, 1);
                } else {
                    window_zoom(window_pane_ptr(Some(pane)));
                }
                server_redraw_window(w);
            }
            PaneOp::Resize(resize) => resize_pane(resize)?,
            PaneOp::Join(join) => join_pane(item, join)?,
            PaneOp::Break(op) => break_pane(item, op)?,
            PaneOp::MoveFloating(op) => move_floating(item, op)?,
            PaneOp::Respawn {
                session,
                winlink,
                pane,
                spawn,
                kill,
                empty,
            } => {
                let cwd = spawn_cwd(&spawn);
                let mut flags = SPAWN_RESPAWN;
                if empty {
                    flags |= SPAWN_EMPTY;
                }
                if kill {
                    flags |= SPAWN_KILL;
                }
                let mut sc = spawn_context_for(item, &spawn, &cwd, flags);
                sc.s = session;
                sc.wl = winlink;
                sc.wp0 = Some(pane);
                let spawned = spawn_pane(&raw mut sc);
                if let Err(cause) = spawned {
                    return Err(format!("respawn pane failed: {cause}").into());
                }
                if let Some(wp) = pane_from_id(pane) {
                    (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
                    server_redraw_window_borders(window_pane_window(wp));
                    server_status_window(window_pane_window(wp));
                }
            }
        }
    }
    Ok(Applied::Done)
}

/// select-pane without -l, -m or -M, in C's order (see [`SelectPane`]).
unsafe fn select_pane(item: *mut CmdqItem, select: SelectPane) -> Result<(), String> {
    unsafe {
        let current = cmdq_get_current(item);
        let wl = select.winlink;
        let w = winlink_window(wl);
        let s = select.session.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let mut wp = window_pane_ptr(Some(select.pane));
        let oo = (*wp).options;

        if let Some(style) = &select.style {
            let style = String::from_utf8_lossy(style);
            let o = options_set_string!(oo, "window-style", false, "{}", style);
            if o.is_null() {
                return Err(format!("bad style: {style}"));
            }
            options_set_string!(oo, "window-active-style", false, "{}", style);
            (*wp).flags |= WindowPaneFlags::PANE_REDRAW
                | WindowPaneFlags::PANE_STYLECHANGED
                | WindowPaneFlags::PANE_THEMECHANGED;
        }
        if select.print_style {
            cmdq_print!(item, "{}", _s(options_get_string_(oo, "window-style")));
            return Ok(());
        }

        if let Some(direction) = select.direction {
            window_push_zoom(w, false, true);
            wp = window_pane_ptr(window_pane_find(wp, direction));
            window_pop_zoom(w);
        }
        if wp.is_null() {
            return Ok(());
        }

        if let Some(on) = select.input {
            if on {
                (*wp).flags &= !WindowPaneFlags::PANE_INPUTOFF;
            } else {
                (*wp).flags |= WindowPaneFlags::PANE_INPUTOFF;
            }
            server_redraw_window_borders(window_pane_window(wp));
            server_status_window(window_pane_window(wp));
            return Ok(());
        }

        if let Some(template) = &select.title {
            // Arguments come from C strings and hold no NUL.
            let template = CString::new(template.as_slice()).expect("title with a NUL");
            let title = format_single_from_target(item, template.as_ptr().cast());
            if (*wp).term.base.set_title(title.to_bytes(), false) {
                input_fire_pane_title_changed(wp, &title.to_string_lossy());
                server_redraw_window_borders(window_pane_window(wp));
                server_status_window(window_pane_window(wp));
            }
            return Ok(());
        }

        if wp == window_active_pane(w) {
            return Ok(());
        }
        // Only a pane the zoom hides unzooms it (3.8).
        let visible = (*w).state.shown_for_select(PaneId((*wp).id));
        if !visible && window_push_zoom(w, false, select.zoom) {
            server_redraw_window(w);
        }
        window_redraw_active_switch(w, wp);
        if window_set_active_pane(w, wp, 1) != 0 {
            cmd_find_from_winlink_pane(current, wl, wp, CmdFindFlags::empty());
        }
        cmdq_insert_hook!(s, item, current, "after-select-pane");
        select_pane_redraw(w);
        if !visible && window_pop_zoom(w) {
            server_redraw_window(w);
        }
        Ok(())
    }
}

/// Redraws what a change of the active pane of `w` changes: a client
/// that shows `w` and is smaller than it all of it (the offset may
/// change), otherwise the borders, and the status lines of clients
/// whose session has `w`.
unsafe fn select_pane_redraw(w: *mut Window) {
    unsafe {
        for c in clients_iter() {
            if client_get_session(c).is_null() || ((*c).flags.intersects(ClientFlag::CONTROL)) {
                continue;
            }
            if winlink_window((*client_get_session(c)).curw_id()) == w && tty_window_bigger(c) {
                server_redraw_client(c);
            } else {
                if winlink_window((*client_get_session(c)).curw_id()) == w {
                    (*c).flags |= ClientFlag::REDRAWBORDERS;
                }
                if session_has(client_get_session(c), &*w) {
                    (*c).flags |= ClientFlag::REDRAWSTATUS;
                }
            }
        }
    }
}

/// resize-pane's sizes, edges and the layout events (see
/// [`ResizePane`]), in C's order: the window is unzoomed first, and an
/// error stops what is left.
unsafe fn resize_pane(resize: ResizePane) -> Result<(), String> {
    unsafe {
        let w = winlink_window(resize.winlink);
        let wp = window_pane_ptr(Some(resize.pane));
        let x: i32;
        let mut y: i32;
        // A floating pane is resized over a zoomed window (3.8). A zoom
        // hides the floating panes, so this unzooms for one of those,
        // which floats once it is shown.
        if !window_pane_is_floating(&*w, resize.pane) {
            server_unzoom_window(w);
        }
        let floating = window_pane_is_floating(&*w, resize.pane);
        let no_lines = !window_pane_has_border(&*w, &*wp);

        // A zoomed window was unzoomed, which may have replaced the
        // pane's cell.
        let lc = pane_layout_cell(wp);

        if let Some(width) = &resize.width {
            x = size_percentage(width, (*w).state.sx).map_err(|cause| format!("width {cause}"))?;
            if floating {
                resize_floating_to(&mut *w, resize.pane, LayoutType::LeftRight, x as u32, no_lines)?;
            } else {
                layout_resize_pane_to(wp, LayoutType::LeftRight, x as u32);
            }
        }
        if let Some(height) = &resize.height {
            y = size_percentage(height, (*w).state.sy).map_err(|cause| format!("height {cause}"))?;

            if status_line_next_to(window_get_pane_status(&*w), (*wp).yoff, (*wp).sy, (*w).state.sy) {
                y = y.saturating_add(1);
            }
            if floating {
                resize_floating_to(&mut *w, resize.pane, LayoutType::TopBottom, y as u32, no_lines)?;
            } else {
                layout_resize_pane_to(wp, LayoutType::TopBottom, y as u32);
            }
        }

        // Each direction given moves the pane's edge, in C's order U, D,
        // L, R (3.8).
        for (direction, value) in &resize.edges {
            // Bytes that are not UTF-8 are not a number, as in C.
            let text = std::str::from_utf8(value).unwrap_or("\u{fffd}");
            let mut adjust = tmux_compat::strtonum_(text, i32::MIN, i32::MAX)
                .map_err(|errstr| format!("adjustment {}", errstr.to_string_lossy()))?;
            let type_ = match direction {
                Direction::Left | Direction::Right => LayoutType::LeftRight,
                Direction::Up | Direction::Down => LayoutType::TopBottom,
            };
            let opposite = matches!(direction, Direction::Left | Direction::Up);
            if floating {
                // A floating pane grows by the adjustment, at its left or
                // top edge for -L and -U.
                let changed = (*w)
                    .state
                    .layout
                    .resize_floating_pane(resize.pane, type_, adjust, opposite)
                    .map_err(|cause| format!("adjustment {cause}"))?;
                if changed {
                    redraw_invalidate_scene(&*w);
                }
                continue;
            }
            if opposite {
                // C negates an int: INT_MIN stays INT_MIN.
                adjust = adjust.wrapping_neg();
            }
            layout_resize_pane(wp, type_, adjust, true);
        }

        if lc.and_then(|id| (*w).state.layout.cell(id)).is_some_and(|cell| cell.parent.is_some()) {
            layout_fix_offsets(&mut *w);
        }
        layout_fix_panes(&*w, null_mut());
        events_fire_window("window-layout-changed", w);
        server_redraw_window(w);
        Ok(())
    }
}

/// Sets floating pane `pane` of `w` to `size` cells in direction
/// `type_`, with its border unless `no_lines`
/// (`layout_resize_floating_pane_to`).
fn resize_floating_to(w: &mut Window, pane: PaneId, type_: LayoutType, size: u32, no_lines: bool) -> Result<(), String> {
    let changed = w
        .state
        .layout
        .resize_floating_pane_to(pane, type_, size, no_lines)
        .map_err(|cause| format!("size {cause}"))?;
    if changed {
        redraw_invalidate_scene(w);
    }
    Ok(())
}

/// A size of resize-pane -x or -y: cells, or a percentage of `whole`,
/// up to 10000.
fn size_percentage(value: &[u8], whole: u32) -> Result<i32, String> {
    // The size is at most PANE_MAXIMUM.
    string_percentage(value, 0, PANE_MAXIMUM as i64, whole as i64).map(|v| v as i32)
}

/// Whether resize-pane -y adds a line for a pane status line (3.8):
/// with pane-border-status top for a pane on the window's first line
/// (`yoff` 1, the status line above it), bottom for one whose last line
/// is the window's last but one.
fn status_line_next_to(status: PaneStatus, yoff: i32, sy: u32, window_sy: u32) -> bool {
    match status {
        PaneStatus::Top => yoff == 1,
        // C's unsigned sum: a window of no lines wraps and matches nothing.
        PaneStatus::Bottom => (yoff as u32).wrapping_add(sy) == window_sy.wrapping_sub(1),
        PaneStatus::Off => false,
    }
}

/// The drag update of resize-pane -M: moves the borders under the
/// mouse with it.
pub(crate) unsafe fn resize_pane_mouse_update(c: *mut Client, m: *mut MouseEvent) {
    unsafe {
        let mut y: u32;
        let mut ly: u32;

        const OFFSETS: [[c_int; 2]; 5] = [[0, 0], [0, 1], [1, 0], [0, -1], [-1, 0]];
        let mut cells: Vec<LayoutCellId> = Vec::with_capacity(OFFSETS.len());
        let mut resizes: u32 = 0;

        let Some(wl) = cmd_mouse_window(&*m, null_mut()) else {
            (*c).mouse.drag_update = None;
            return;
        };
        let w: *mut Window = winlink_window(wl);

        y = (*m).report.y + (*m).oy;
        let x: u32 = (*m).report.x + (*m).ox;
        if (*m).statusat == 0 && y >= (*m).statuslines {
            y -= (*m).statuslines;
        } else if (*m).statusat > 0 && y >= (*m).statusat as u32 {
            y = ((*m).statusat - 1) as u32;
        }
        ly = (*m).report.ly + (*m).oy;
        let lx: u32 = (*m).report.lx + (*m).ox;
        if (*m).statusat == 0 && ly >= (*m).statuslines {
            ly -= (*m).statuslines;
        } else if (*m).statusat > 0 && ly >= (*m).statusat as u32 {
            ly = ((*m).statusat - 1) as u32;
        }

        for offset in OFFSETS {
            let lc = layout_search_by_border(
                &*w,
                (lx as i32 + offset[0]).max(0) as u32,
                (ly as i32 + offset[1]).max(0) as u32,
            );
            if let Some(lc) = lc
                && !cells.contains(&lc)
            {
                cells.push(lc);
            }
        }
        if cells.is_empty() {
            return;
        }

        for lc in cells {
            let parent = (*w).state.layout.cell(lc).and_then(|c| c.parent).expect("a border has a parent");
            let type_ = (*w).state.layout.cell(parent).expect("a parent cell").type_;
            if y != ly && type_ == LayoutType::TopBottom {
                layout_resize_layout(w, lc, type_, y as i32 - ly as i32, false);
                resizes += 1;
            } else if x != lx && type_ == LayoutType::LeftRight {
                layout_resize_layout(w, lc, type_, x as i32 - lx as i32, false);
                resizes += 1;
            }
        }
        if resizes != 0 {
            server_redraw_window(w);
        }
    }
}

/// resize-pane -M (`resize`) and move-pane -M: the client's drag goes
/// on with the pane under the mouse. Tiled panes are resized by the
/// borders under the mouse, a floating pane resized or moved by its own
/// (3.8's `cmd_resize_pane_mouse_update` and `cmd_join_pane_mouse_update`).
unsafe fn start_mouse_drag(item: *mut CmdqItem, resize: bool) {
    unsafe {
        let event = cmdq_get_event(item);
        let c = cmdq_get_client(item);
        let mut s = (*cmdq_get_target(item))
            .s
            .and_then(|id| session_from_id(id))
            .unwrap_or(null_mut());
        if !(*event).m.valid {
            return;
        }
        let mut wl = None;
        let Some(wp) = cmd_mouse_pane(&(*event).m, &raw mut s, &raw mut wl) else {
            return;
        };
        if c.is_null() || client_get_session(c) != s {
            return;
        }
        let wp = wp.as_ptr();
        let w = winlink_window(wl);
        let floating = window_pane_is_floating(&*w, PaneId((*wp).id));
        if resize && !floating {
            (*c).mouse.take_drag(MouseDrag::ResizePane, None);
            resize_pane_mouse_update(c, &raw mut (*event).m);
            return;
        }
        // Only a floating pane moves.
        if !floating {
            return;
        }
        window_redraw_active_switch(w, wp);
        window_set_active_pane(w, wp, 1);
        if resize {
            (*c).mouse.take_drag(MouseDrag::ResizeFloating, None);
            resize_floating_mouse_update(c, &raw mut (*event).m);
        } else {
            (*c).mouse.take_drag(MouseDrag::MoveFloating, None);
            move_floating_mouse_update(c, &raw mut (*event).m);
        }
    }
}

/// Where the mouse is and was in the window, as 3.8's drag updates of
/// floating panes work it out: below a status line at the top its rows
/// come off, and a point on a status line at the bottom is on the row
/// above it.
fn mouse_drag_points(m: &MouseEvent) -> ((i32, i32), (i32, i32)) {
    let place = |x: u32, y: u32| {
        let (x, y) = ((x + m.ox) as i32, (y + m.oy) as i32);
        let y = if m.statusat == 0 && y >= m.statuslines as i32 {
            y - m.statuslines as i32
        } else if m.statusat > 0 && y >= m.statusat {
            m.statusat - 1
        } else {
            y
        };
        (x, y)
    };
    (place(m.report.x, m.report.y), place(m.report.lx, m.report.ly))
}

/// The floating pane under the mouse of a drag, its window and its cell.
/// None stops the drag: the pane is gone or no longer floats (3.8 would
/// resize whatever cell it has then).
unsafe fn mouse_floating_pane(c: *mut Client, m: *mut MouseEvent) -> Option<(*mut WindowPane, *mut Window, LayoutCellId)> {
    unsafe {
        let mut wl = None;
        let found = cmd_mouse_pane(&*m, null_mut(), &raw mut wl).and_then(|wp| {
            let w = winlink_window(wl);
            let pane = PaneId((*wp.as_ptr()).id);
            window_pane_is_floating(&*w, pane)
                .then(|| (*w).state.layout.pane_cell(pane))
                .flatten()
                .map(|lc| (wp.as_ptr(), w, lc))
        });
        if found.is_none() {
            (*c).mouse.drag_update = None;
        }
        found
    }
}

/// Sets the size and place of floating cell `lc` of `w` and redraws.
unsafe fn mouse_set_floating(w: *mut Window, lc: LayoutCellId, sx: i32, sy: i32, xoff: i32, yoff: i32) {
    unsafe {
        (*w).state.layout.set_size(lc, sx as u32, sy as u32, xoff, yoff);
        layout_fix_panes(&*w, null_mut());
        server_redraw_window(w);
        server_redraw_window_borders(w);
    }
}

/// The drag update of resize-pane -M on a floating pane (3.8's
/// `cmd_resize_pane_mouse_resize_move_floating`). Where the drag was
/// decides: a corner resizes both ways (the cell next to a corner counts
/// as the corner, cells being narrow), a left, right or bottom border
/// one way, the top border moves the pane.
pub(crate) unsafe fn resize_floating_mouse_update(c: *mut Client, m: *mut MouseEvent) {
    unsafe {
        let Some((wp, w, lc)) = mouse_floating_pane(c, m) else {
            return;
        };
        let cell = (*w).state.layout.cell(lc).expect("a cell");
        let (gsx, gsy, gx, gy) = (cell.sx as i32, cell.sy as i32, cell.xoff, cell.yoff);
        let (xoff, yoff, sx, sy) = ((*wp).xoff, (*wp).yoff, (*wp).sx as i32, (*wp).sy as i32);
        // No scrollbars yet (ENG-118).
        let (left, right) = (xoff - 1, xoff + sx);
        let ((x, y), (lx, ly)) = mouse_drag_points(&*m);
        let min = PANE_MINIMUM as i32;

        let (top, bottom) = (ly == yoff - 1, ly == yoff + sy);
        let (at_left, at_right) = (lx == left || lx == left + 1, lx == right + 1 || lx == right);
        let (new_sx, new_sy, new_xoff, new_yoff) = if at_left && top {
            ((gsx + (lx - x)).max(min), (gsy + (ly - y)).max(min), x + 1, y + 1)
        } else if at_right && top {
            ((x - gx).max(min), (gsy + (ly - y)).max(min), gx, y + 1)
        } else if at_left && bottom {
            if y - gy < min {
                return;
            }
            ((gsx + (lx - x)).max(min), y - gy, x + 1, gy)
        } else if at_right && bottom {
            ((x - gx).max(min), (y - gy).max(min), gx, gy)
        } else if lx == right {
            if x - gx < min {
                return;
            }
            (x - gx, gsy, gx, gy)
        } else if lx == left {
            if gsx + (lx - x) < min {
                return;
            }
            (gsx + (lx - x), gsy, x + 1, gy)
        } else if bottom {
            if y - gy < min {
                return;
            }
            (gsx, y - gy, gx, gy)
        } else if top {
            (gsx, gsy, gx + (x - lx), y + 1)
        } else {
            return;
        };
        mouse_set_floating(w, lc, new_sx, new_sy, new_xoff, new_yoff);
    }
}

/// The drag update of move-pane -M: the floating pane moves as the mouse
/// does (3.8's `cmd_join_pane_mouse_move`).
pub(crate) unsafe fn move_floating_mouse_update(c: *mut Client, m: *mut MouseEvent) {
    unsafe {
        let Some((_, w, lc)) = mouse_floating_pane(c, m) else {
            return;
        };
        let ((x, y), (lx, ly)) = mouse_drag_points(&*m);
        if x != lx || y != ly {
            let cell = (*w).state.layout.cell(lc).expect("a cell");
            let (sx, sy, xoff, yoff) = (cell.sx as i32, cell.sy as i32, cell.xoff, cell.yoff);
            mouse_set_floating(w, lc, sx, sy, xoff + (x - lx), yoff + (y - ly));
        }
    }
}

/// The drag update of new-pane -M: the new floating pane (the drag's
/// pane) spans from where the drag started to the mouse, its border
/// included (3.8's `cmd_split_window_mouse_resize`).
pub(crate) unsafe fn new_pane_mouse_update(c: *mut Client, m: *mut MouseEvent) {
    unsafe {
        let Some(id) = (*c).mouse.last_pane else {
            return;
        };
        let wp = window_pane_find_by_id(id as u32);
        let found = (!wp.is_null())
            .then(|| window_pane_window(wp))
            .and_then(|w| {
                let pane = PaneId(id as u32);
                window_pane_is_floating(&*w, pane).then(|| (*w).state.layout.pane_cell(pane)).flatten().map(|lc| (w, lc))
            });
        let Some((w, lc)) = found else {
            (*c).mouse.drag_update = None;
            return;
        };
        let ((x, y), _) = mouse_drag_points(&*m);
        let (start_x, start_y) = (*c).mouse.drag_start();
        let (start_x, start_y) = (start_x as i32, start_y as i32);
        let border = i32::from(window_pane_has_border(&*w, &*wp));

        // C's unsigned sizes: a size of 0 wraps and is clamped below.
        let (xoff, mut sx) = if x >= start_x {
            (start_x + border, (x - start_x + 1) as u32)
        } else {
            let sx = (start_x - x + 1) as u32;
            (start_x - sx as i32 + 1 + border, sx)
        };
        let (yoff, mut sy) = if y >= start_y {
            (start_y + border, (y - start_y + 1) as u32)
        } else {
            let sy = (start_y - y + 1) as u32;
            (start_y - sy as i32 + 1 + border, sy)
        };
        if border != 0 {
            sx = if sx <= 2 { PANE_MINIMUM } else { sx - 2 };
            sy = if sy <= 2 { PANE_MINIMUM } else { sy - 2 };
        }
        sx = sx.max(PANE_MINIMUM);
        sy = sy.max(PANE_MINIMUM);
        mouse_set_floating(w, lc, sx as i32, sy as i32, xoff, yoff);
    }
}

/// join-pane and move-pane (see [`JoinPane`]), in C's order: both
/// windows are unzoomed before the checks.
unsafe fn join_pane(item: *mut CmdqItem, join: JoinPane) -> Result<(), String> {
    unsafe {
        let current = cmdq_get_current(item);

        let dst_s = join.session.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let dst_wl = Some(join.target);
        let dst_wp = window_pane_ptr(Some(join.target_pane));
        let dst_w = winlink_window(dst_wl);
        let dst_idx = winlink_of(dst_wl).idx;

        let src_wl = Some(join.source);
        let src_wp = window_pane_ptr(Some(join.source_pane));
        let src_w = winlink_window(src_wl);

        if (*src_w).state.modal == Some(join.source_pane) || (*dst_w).state.modal == Some(join.target_pane) {
            return Err("pane is modal".into());
        }

        server_unzoom_window(dst_w);
        server_unzoom_window(src_w);

        if src_wp == dst_wp {
            // A floating pane joins the tiled panes of its window.
            if window_pane_is_floating(&*src_w, join.source_pane) {
                return tile_pane(src_w, src_wp, join.detached);
            }
            return Err("source and target panes must be different".into());
        }

        let type_ = if join.horizontal {
            LayoutType::LeftRight
        } else {
            LayoutType::TopBottom
        };
        let mut flags: SpawnFlags = SpawnFlags::empty();
        if join.before {
            flags |= SPAWN_BEFORE;
        }
        if join.full {
            flags |= SPAWN_FULLSIZE;
        }

        let lc = layout_get_tiled_cell(item, join.size.as_ref(), dst_w, dst_wp, type_, flags)
            .map_err(|cause| format!("size or position {cause}"))?;

        // Moving a pane within its own window does not lose it, so the
        // active pane and the mark stay as they are.
        window_take_pane(src_w, src_wp, src_w != dst_w);
        let src = PaneId((*src_wp).id);

        window_pane_set_window(src_wp, dst_w);
        options_set_parent(&mut *(*src_wp).options, (*dst_w).options);
        (*src_wp).flags |=
            WindowPaneFlags::PANE_STYLECHANGED | WindowPaneFlags::PANE_THEMECHANGED;
        window_apply(dst_w, (*dst_w).state.join_in(src, join.target_pane, join.before, lc));
        colour_palette_from_option(Some(&mut (*src_wp).term.palette), (*src_wp).options);

        recalculate_sizes();

        redraw_invalidate_scene(&*src_w);
        redraw_invalidate_scene(&*dst_w);
        server_redraw_window(src_w);
        server_redraw_window(dst_w);

        if !join.detached {
            window_set_active_pane(dst_w, src_wp, 1);
            session_select(dst_s, dst_idx);
            cmd_find_from_session(current, dst_s, CmdFindFlags::empty());
            server_redraw_session(dst_s);
        } else {
            server_status_session(dst_s);
        }

        window_fire_pane_moved(src_wp, src_w, winlink_of(src_wl).idx, dst_w, dst_idx);
        if window_count_panes(&*src_w) == 0 {
            server_kill_window(src_w, 1);
        } else {
            events_fire_window("window-layout-changed", src_w);
        }
        events_fire_window("window-layout-changed", dst_w);
        Ok(())
    }
}

/// Puts floating pane `wp` of `w` into the tiled layout, and makes it
/// active unless `detached` (join-pane on a floating pane,
/// `cmd_join_pane_tile`).
///
/// # Safety
/// `w` must be a valid window and `wp` one of its panes.
unsafe fn tile_pane(w: *mut Window, wp: *mut WindowPane, detached: bool) -> Result<(), String> {
    unsafe {
        if (*w).state.zoomed {
            return Err("can't tile a pane while window is zoomed".into());
        }
        let status = window_get_pane_status(&*w);
        (*w).state.tile_pane(PaneId((*wp).id), status)?;
        if !detached {
            window_set_active_pane(w, wp, 1);
        }
        layout_fix_offsets(&mut *w);
        layout_fix_panes(&*w, null_mut());
        redraw_invalidate_scene(&*w);
        events_fire_window("window-layout-changed", w);
        server_redraw_window(w);
        Ok(())
    }
}

/// Floats tiled pane `wp` of `w` where `geometry` says, or where it
/// floated last, and makes it active unless `detached` (break-pane -W,
/// `cmd_break_pane_float`).
///
/// # Safety
/// `item` must be the running item, `w` a valid window and `wp` one of
/// its panes.
unsafe fn float_pane(
    item: *mut CmdqItem,
    w: *mut Window,
    wp: *mut WindowPane,
    geometry: &FloatingArgs,
    detached: bool,
) -> Result<(), String> {
    unsafe {
        let pane = PaneId((*wp).id);
        if window_pane_is_floating(&*w, pane) {
            return Err("pane is already floating".into());
        }
        if (*w).state.zoomed {
            return Err("can't float a pane while window is zoomed".into());
        }
        let layout = &(*w).state.layout;
        let start = layout.pane_cell(pane).and_then(|lc| layout.cell(lc)).expect("a pane with a cell").fg;
        let g = layout_floating_args_parse(item, geometry, window_get_pane_lines(&*w), w, start)
            .map_err(|cause| format!("failed to float pane: {cause}"))?;
        let status = window_get_pane_status(&*w);
        (*w).state.float_pane(pane, g, status);
        if !detached {
            window_set_active_pane(w, wp, 1);
        }
        layout_fix_offsets(&mut *w);
        layout_fix_panes(&*w, null_mut());
        events_fire_window("window-layout-changed", w);
        server_redraw_window(w);
        Ok(())
    }
}

/// move-pane on a floating pane (see [`FloatingMove`]):
/// `cmd_join_pane_place`, `_zindex` and `_move`.
///
/// # Safety
/// `item` must be the running item and the pane and winlink of `op`
/// must exist.
unsafe fn move_floating(item: *mut CmdqItem, op: MoveFloating) -> Result<(), String> {
    unsafe {
        let w = winlink_window(Some(op.winlink));
        if !window_pane_is_floating(&*w, op.pane) {
            return Err("pane is not floating".into());
        }
        let lc = (*w).state.layout.pane_cell(op.pane).expect("a floating pane has a cell");
        let c = (*w).state.layout.cell(lc).expect("a cell");
        let (sx, sy, old_x, old_y) = (c.sx as i32, c.sy as i32, c.xoff, c.yoff);
        let (wx, wy) = ((*w).state.sx as i32, (*w).state.sy as i32);
        let border = i32::from(window_pane_has_border(&*w, &*window_pane_ptr(Some(op.pane))));
        let (mut xoff, mut yoff) = (old_x, old_y);
        match op.how {
            FloatingMove::Place(place) => {
                let place = String::from_utf8_lossy(&place);
                match layout::floating::place(&place, wx, wy, sx, sy, border) {
                    Some((x, y)) => (xoff, yoff) = (x, y),
                    None => {
                        if !(*w).state.restack(op.pane, &place) {
                            return Err(format!("unknown position: {place}"));
                        }
                    }
                }
                if (xoff, yoff) != (old_x, old_y) {
                    (*w).state.layout.set_size(lc, sx as u32, sy as u32, xoff, yoff);
                    layout_fix_panes(&*w, null_mut());
                }
                redraw_invalidate_scene(&*w);
                events_fire_window("window-layout-changed", w);
                server_redraw_window(w);
            }
            FloatingMove::ZIndex(z) => {
                // Bytes that are not UTF-8 are not a number, as in C.
                let text = std::str::from_utf8(&z).unwrap_or("\u{fffd}");
                let z = tmux_compat::strtonum_(text, 0, i64::from(u32::MAX))
                    .map_err(|errstr| format!("z-index {}", errstr.to_string_lossy()))?;
                (*w).state.set_zindex(op.pane, z as u32);
                redraw_invalidate_scene(&*w);
                events_fire_window("window-layout-changed", w);
                server_redraw_window(w);
            }
            FloatingMove::Move { x, y, edges } => {
                let expand = |template: &[u8]| {
                    // Arguments come from C strings and hold no NUL.
                    let template = CString::new(template).expect("argument with a NUL");
                    let f = format_single_from_target(item, template.as_ptr().cast());
                    f.to_bytes().to_vec()
                };
                if let Some(x) = x {
                    let v = percentage_and_expand(&x, expand, -i64::from(wx), i64::from(wx), i64::from(wx))
                        .map_err(|cause| format!("position {cause}"))?;
                    xoff = v as i32 + border;
                }
                if let Some(y) = y {
                    let v = percentage_and_expand(&y, expand, -i64::from(wy), i64::from(wy), i64::from(wy))
                        .map_err(|cause| format!("position {cause}"))?;
                    yoff = v as i32 + border;
                }
                for (direction, value) in edges {
                    let value = value.unwrap_or_else(|| b"1".to_vec());
                    // Bytes that are not UTF-8 are not a number, as in C.
                    let text = std::str::from_utf8(&value).unwrap_or("\u{fffd}");
                    let adjust = tmux_compat::strtonum_(text, i32::MIN, i32::MAX)
                        .map_err(|errstr| format!("offset {}", errstr.to_string_lossy()))?;
                    // C's int sums.
                    match direction {
                        Direction::Up => yoff = yoff.wrapping_sub(adjust),
                        Direction::Down => yoff = yoff.wrapping_add(adjust),
                        Direction::Left => xoff = xoff.wrapping_sub(adjust),
                        Direction::Right => xoff = xoff.wrapping_add(adjust),
                    }
                }
                if (xoff, yoff) != (old_x, old_y) {
                    (*w).state.layout.set_size(lc, sx as u32, sy as u32, xoff, yoff);
                    layout_fix_panes(&*w, null_mut());
                    events_fire_window("window-layout-changed", w);
                    server_redraw_window(w);
                }
            }
        }
        Ok(())
    }
}

/// break-pane (see [`BreakPane`]), in C's order.
unsafe fn break_pane(item: *mut CmdqItem, op: BreakPane) -> Result<(), Box<dyn std::error::Error>> {
    unsafe {
        let current = cmdq_get_current(item);
        let tc = op.client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        // Arguments come from C strings and hold no NUL.
        let name = op.name.as_ref().map(|n| CString::new(n.as_slice()).expect("name with a NUL"));
        let src_wl = winlink_of(Some(op.source));
        let src_s = op.source_session.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let dst_s = op.session.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wp = window_pane_ptr(Some(op.source_pane));
        let mut w = winlink_window(src_wl);
        let old_w = w;
        let old_idx = src_wl.idx;

        if (*w).state.modal == Some(op.source_pane) {
            return Err("pane is modal".into());
        }

        if let Some(geometry) = &op.float {
            return Ok(float_pane(item, w, wp, geometry, op.detached)?);
        }

        let mut idx = op.index.unwrap_or(-1);

        let before = op.before;
        if op.after || before {
            idx = if op.target.is_some() {
                winlink_shuffle_up(dst_s, op.target, before)
            } else {
                winlink_shuffle_up(dst_s, (*dst_s).curw_id(), before)
            };
            if idx == -1 {
                return Err(QuietError.into());
            }
        }
        server_unzoom_window(w);

        if window_count_panes(&*w) == 1 {
            if let Err(cause) = server_link_window(
                src_s,
                src_wl,
                dst_s,
                idx,
                false,
                !op.detached,
            ) {
                return Err(cause.into());
            }
            if let Some(name) = &name {
                window_set_name(w, name.as_ptr().cast(), false);
                options_set_number((*w).options, "automatic-rename", 0);
            }
            server_unlink_window(src_s, src_wl.id);
            let Some(new_wl) = winlink_find_by_window((*dst_s).sid(), WindowId((*w).id)) else {
                return Err(QuietError.into());
            };
            window_fire_pane_moved(wp, old_w, old_idx, w, new_wl.idx);
            // -P prints here too (3.8).
            if let Some(template) = &op.print {
                print_created(item, template.as_deref(), tc, dst_s, Some(new_wl.id), wp);
            }
            return Ok(());
        }
        if idx != -1 && winlink_find_by_index((*dst_s).sid(), idx).is_some() {
            return Err(format!("index in use: {idx}").into());
        }

        // 3.8 takes the pane out of the list first and finds its
        // neighbours through the links the removed pane keeps. break_out
        // looks while it is still in the list, which finds the same panes.
        let pane = PaneId((*wp).id);
        crate::server_client::server_client_remove_pane(pane.0);
        if MARKED_PANE.wp == Some(pane) {
            server_clear_marked();
        }
        let status = window_get_pane_status(&*w);
        window_apply(w, (*w).state.break_out(pane, status));
        redraw_invalidate_scene(&*w);

        let new_w = window_create((*w).state.sx, (*w).state.sy, (*w).state.xpixel, (*w).state.ypixel);
        window_pane_set_window(wp, new_w);
        w = new_w;

        options_set_parent(&mut *(*wp).options, (*w).options);
        (*wp).flags |= WindowPaneFlags::PANE_STYLECHANGED | WindowPaneFlags::PANE_THEMECHANGED;
        (*w).state.first_pane(pane);
        (*w).latest = client_to_id(tc);

        match &name {
            None => {
                let name = CString::new(default_window_name(w)).unwrap();
                window_set_name(w, name.as_ptr().cast(), false);
            }
            Some(name) => {
                window_set_name(w, name.as_ptr().cast(), false);
                options_set_number((*w).options, "automatic-rename", 0);
            }
        }
        window_set_fill_cells(w);

        layout_init(w, wp);
        (*wp).flags |= WindowPaneFlags::PANE_CHANGED;
        colour_palette_from_option(Some(&mut (*wp).term.palette), (*wp).options);

        if idx == -1 {
            idx = -1 - options_get_number___::<i32>(&*(*dst_s).options, "base-index");
        }
        let wl = winlink_of(Some(session_attach(dst_s, w, idx)?));
        events_fire_window("window-created", w);
        window_fire_pane_moved(wp, old_w, old_idx, w, wl.idx);
        if !op.detached {
            session_select(dst_s, wl.idx);
            cmd_find_from_session(current, dst_s, CmdFindFlags::empty());
        }

        server_redraw_session(src_s);
        if src_s != dst_s {
            server_redraw_session(dst_s);
        }
        server_status_session_group(src_s);
        if src_s != dst_s {
            server_status_session_group(dst_s);
        }

        if let Some(template) = &op.print {
            print_created(item, template.as_deref(), tc, dst_s, Some(wl.id), wp);
        }
        Ok(())
    }
}

/// Whether `filter` (kill-pane -f, kill-window -f) is true for a pane or
/// winlink: expanded in a tree of its own for the command's client, with
/// what `format_defaults` adds for `s`, `wl` and `wp` (null for none).
/// No filter is true.
///
/// # Safety
///
/// `item` is a live item, `s` and `wp` live or null.
pub(crate) unsafe fn filter_true(
    item: *mut CmdqItem,
    filter: Option<&CString>,
    s: *mut Session,
    wl: Option<WinlinkId>,
    wp: *mut WindowPane,
) -> bool {
    let Some(filter) = filter else {
        return true;
    };
    unsafe {
        let ft = format_create(cmdq_get_client(item), item, FORMAT_NONE, FormatFlags::empty());
        format_defaults(ft, null_mut(), NonNull::new(s), wl, NonNull::new(wp));
        let expanded = format_expand(ft, filter.as_ptr().cast());
        let flag = format_true(expanded.as_ptr().cast());
        format_free(ft);
        flag
    }
}

/// What -P prints without -F (split-window, break-pane and new-window
/// each define it in C, with this text).
const CREATED_TEMPLATE: &[u8] = b"#{session_name}:#{window_index}.#{pane_index}";

/// Prints what -P asks for a pane or window a command made: `template`
/// (-F), or [`CREATED_TEMPLATE`], expanded for the client, session,
/// winlink and pane.
///
/// # Safety
///
/// `item` is a live item, `tc`, `s` and `wp` live or null.
pub(crate) unsafe fn print_created(
    item: *mut CmdqItem,
    template: Option<&[u8]>,
    tc: *mut Client,
    s: *mut Session,
    wl: Option<WinlinkId>,
    wp: *mut WindowPane,
) {
    unsafe {
        // Arguments come from C strings and hold no NUL.
        let template = CString::new(template.unwrap_or(CREATED_TEMPLATE)).expect("format with a NUL");
        let cp = format_single_bytes(item, template.as_ptr().cast(), tc, s, wl, wp);
        cmdq_print_bytes(item, cp.to_bytes());
    }
}

/// split-window and new-pane (see [`SplitWindow`]), in C's order: the
/// cell, the spawn, the client's input into an empty pane, the current
/// pane, the redraw, -P's print and the after-split-window hook for the
/// new pane. The item waits when the input is read. split-window
/// unzooms first; a floating pane leaves the window unzoomed after.
unsafe fn split_window(item: *mut CmdqItem, split: SplitWindow) -> Result<Applied, Box<dyn std::error::Error>> {
    unsafe {
        let current = cmdq_get_current(item);
        let tc = split.client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let s = split.session.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl = Some(split.winlink);
        let w = winlink_window(wl);
        let wp = window_pane_ptr(Some(split.pane));

        let type_ = if split.horizontal {
            LayoutType::LeftRight
        } else {
            LayoutType::TopBottom
        };
        let mut input = split.input;
        let mut flags = SpawnFlags::empty();

        // With the active pane floating over a zoom, the zoom is kept.
        let mut restore_zoom = window_active_pane_is_over_zoom(w);
        let floating = match &split.kind {
            SplitKind::NewPane { tiled, .. } => !tiled,
            SplitKind::SplitWindow => {
                // Otherwise 3.8 unzooms before anything else, so sizes
                // are of the panes as they are tiled and a split that
                // fails leaves the window unzoomed. -Z zooms it again
                // after (layout_get_tiled_cell).
                if !(*w).state.is_visible(split.pane) {
                    restore_zoom = false;
                }
                if !restore_zoom {
                    window_unzoom(w, 1);
                }
                flags |= SPAWN_SPLIT;
                window_pane_is_floating(&*w, split.pane)
            }
        };
        // new-pane -O makes the window's modal pane, which floats.
        let modal = match &split.kind {
            SplitKind::NewPane { modal, .. } => *modal,
            SplitKind::SplitWindow => None,
        };
        if modal.is_some() {
            if !floating {
                return Err("modal pane must be floating".into());
            }
            if (*w).state.modal.is_some() {
                return Err("window already has a modal pane".into());
            }
        }

        if floating {
            flags |= SPAWN_FLOATING;
        }
        if split.horizontal {
            flags |= SPAWN_HORIZONTAL;
        }
        if split.before {
            flags |= SPAWN_BEFORE;
        }
        if split.full {
            flags |= SPAWN_FULLSIZE;
        }
        if split.zoom {
            flags |= SPAWN_ZOOM;
        }
        if split.empty {
            flags |= SPAWN_EMPTY;
        }
        if modal.is_some() {
            flags |= SpawnFlags::SPAWN_MODAL | SPAWN_FLOATOVERZOOM;
        }
        if floating && matches!(split.kind, SplitKind::NewPane { over_zoom: true, .. }) {
            flags |= SPAWN_FLOATOVERZOOM;
        }
        if (*w).state.zoomed && flags.intersects(SPAWN_FLOATOVERZOOM) {
            restore_zoom = true;
        }

        // new-pane -M runs from a mouse drag, and does nothing otherwise.
        let mouse = floating && matches!(split.kind, SplitKind::NewPane { mouse: true, .. });
        let event = cmdq_get_event(item);
        if mouse && (event.is_null() || !(*event).m.valid || tc.is_null()) {
            return Ok(Applied::Done);
        }

        if split.command_with_empty {
            return Err("command cannot be given for empty pane".into());
        }

        // -B gives the pane its own border lines, else they are the
        // window's.
        let lines = match &split.border_lines {
            None => window_get_pane_lines(&*w),
            Some(name) => {
                let name = String::from_utf8_lossy(name);
                let entry = options_search("pane-border-lines").expect("pane-border-lines is in the table");
                let n = entry.find_choice(&name).map_err(|cause| format!("pane-border-lines {cause}"))?;
                PaneLines::try_from(n as i32).expect("a choice of pane-border-lines")
            }
        };

        let lc = if floating {
            let geometry = match &split.kind {
                SplitKind::NewPane { geometry, .. } => geometry.clone(),
                SplitKind::SplitWindow => FloatingArgs::default(),
            };
            layout_get_floating_cell(item, &geometry, lines, w, wp, flags)
        } else {
            layout_get_tiled_cell(item, split.size.as_ref(), w, wp, type_, flags)
        };
        let lc = match lc {
            Ok(lc) => lc,
            Err(cause) => {
                if restore_zoom {
                    window_pop_zoom(w);
                }
                return Err(cause.into());
            }
        };

        let cwd = spawn_cwd(&split.spawn);
        if split.detached {
            flags |= SPAWN_DETACHED;
        }
        let mut sc = spawn_context_for(item, &split.spawn, &cwd, flags);
        sc.s = split.session;
        sc.wl = wl;
        sc.wp0 = Some(split.pane);
        sc.lc = Some(lc);
        let spawned = spawn_pane(&raw mut sc);
        let new_wp = match spawned {
            Ok(wp) => wp.as_ptr(),
            Err(cause) => {
                if restore_zoom || !floating {
                    window_pop_zoom(window_pane_window(wp));
                }
                return Err(format!("create pane failed: {cause}").into());
            }
        };
        if let Some(modal) = modal {
            for (on, flag) in [
                (modal.capture_keys, WindowPaneFlags::PANE_CAPTUREALLKEYS),
                (modal.close_on_click, WindowPaneFlags::PANE_CLOSEONCLICK),
                (modal.close_on_cancel, WindowPaneFlags::PANE_CLOSEONCANCEL),
            ] {
                if on {
                    (*new_wp).flags |= flag;
                }
            }
        }
        // As 3.8, a pane whose options cannot be set goes again.
        let fail = |cause: String| {
            window_remove_pane(window_pane_window(wp), new_wp);
            if restore_zoom || !floating {
                window_pop_zoom(window_pane_window(wp));
            }
            Err(cause.into())
        };
        let oo = (*new_wp).options;
        if let Some(style) = &split.style {
            let style = String::from_utf8_lossy(style);
            if options_set_string!(oo, "window-style", false, "{}", style).is_null() {
                return fail(format!("bad style: {style}"));
            }
            options_set_string!(oo, "window-active-style", false, "{}", style);
            (*new_wp).flags |= WindowPaneFlags::PANE_REDRAW
                | WindowPaneFlags::PANE_STYLECHANGED
                | WindowPaneFlags::PANE_THEMECHANGED;
        }
        if let Some(style) = &split.active_border_style {
            let style = String::from_utf8_lossy(style);
            if options_set_string!(oo, "pane-active-border-style", false, "{}", style).is_null() {
                return fail(format!("bad active border style: {style}"));
            }
        }
        if let Some(style) = &split.inactive_border_style {
            let style = String::from_utf8_lossy(style);
            if options_set_string!(oo, "pane-border-style", false, "{}", style).is_null() {
                return fail(format!("bad inactive border style: {style}"));
            }
        }
        if split.border_lines.is_some() {
            options_set_number((*new_wp).options, "pane-border-lines", lines as i64);
        }
        if let Some(message) = &split.keep {
            // remain-on-exit key.
            options_set_number((*new_wp).options, "remain-on-exit", 3);
            if let Some(message) = message {
                options_set_string_bytes((*new_wp).options, "remain-on-exit-format", message, false);
            }
        }
        if let Some(template) = &split.title {
            // Arguments come from C strings and hold no NUL. 3.8 fires
            // pane-title-changed whether or not the title changed.
            let template = CString::new(template.as_slice()).expect("title with a NUL");
            let title = format_single_from_target(item, template.as_ptr().cast());
            (*new_wp).term.base.set_title(title.to_bytes(), false);
            input_fire_pane_title_changed(new_wp, &title.to_string_lossy());
        }
        if input {
            match window_pane_start_input(new_wp, item) {
                Err(cause) => {
                    window_remove_pane(window_pane_window(wp), new_wp);
                    if restore_zoom || !floating {
                        window_pop_zoom(window_pane_window(wp));
                    }
                    return Err(cause.into());
                }
                Ok(1) => input = false,
                Ok(_) => (),
            }
        }
        if !split.detached {
            cmd_find_from_winlink_pane(current, wl, new_wp, CmdFindFlags::empty());
        }
        if restore_zoom || !floating {
            window_pop_zoom(window_pane_window(wp));
            server_redraw_window(window_pane_window(wp));
        }
        server_redraw_session(s);

        // The new pane follows the rest of the drag.
        if mouse {
            (*tc).mouse.last_pane = Some((*new_wp).id as i32);
            (*tc).mouse.take_drag(MouseDrag::NewPane, None);
            new_pane_mouse_update(tc, &raw mut (*event).m);
        }

        if let Some(template) = &split.print {
            print_created(item, template.as_deref(), tc, s, wl, new_wp);
        }

        let mut fs: CmdFindState = zeroed();
        cmd_find_from_winlink_pane(&raw mut fs, wl, new_wp, CmdFindFlags::empty());
        cmdq_insert_hook!(s, item, &raw mut fs, "after-split-window");

        if input {
            return Ok(Applied::Wait);
        }
        // -W: the pane's exit lets the item go on.
        if split.wait {
            let client = cmdq_get_client(item);
            (*new_wp).wait_item = Some(((*item).id, (!client.is_null()).then(|| (*client).id)));
            return Ok(Applied::Wait);
        }
        Ok(Applied::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pane_status_line_adds_a_line_at_its_edge() {
        assert!(status_line_next_to(PaneStatus::Top, 1, 10, 24));
        assert!(!status_line_next_to(PaneStatus::Top, 12, 10, 24));
        assert!(status_line_next_to(PaneStatus::Bottom, 12, 11, 24));
        assert!(!status_line_next_to(PaneStatus::Bottom, 0, 11, 24));
        assert!(!status_line_next_to(PaneStatus::Off, 1, 22, 24));
        assert!(!status_line_next_to(PaneStatus::Bottom, 0, 0, 0));
    }

    #[test]
    fn sizes_are_cells_or_a_percentage() {
        assert_eq!(size_percentage(b"10", 80), Ok(10));
        assert_eq!(size_percentage(b"50%", 80), Ok(40));
        assert_eq!(size_percentage(b"x", 80), Err("invalid".into()));
        assert_eq!(size_percentage(b"", 80), Err("empty".into()));
    }
}
