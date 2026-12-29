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

use std::ffi::CString;
use std::ptr::{NonNull, null_mut};

use tmux_grid::Grid;

use crate::arguments::string_percentage;
use crate::cmd::context::QuietError;
use crate::cmd::find::{CmdFindFlags, CmdFindState};
use crate::cmd::pane_op::{
    BreakPane, Direction, FloatingArgs, FloatingMove, JoinPane, MoveFloating, PaneOp, ResizePane,
    SelectPane, SpawnRequest, SplitKind, SplitWindow, SwapWith, percentage_and_expand,
};
use crate::cmd::queue::{
    CmdqItem, cmdq_client_id, cmdq_get_current, cmdq_get_event, cmdq_insert_hook, cmdq_print_bytes,
};
use crate::cmd::{MousePane, cmd_mouse_pane, cmd_mouse_window};
use crate::colour::colour_palette_from_option;
use crate::environ::{Environ, EnvironFlags};
use crate::events::events_fire_window;
use crate::format::{
    FORMAT_NONE, FormatFlags, format_create, format_defaults, format_expand, format_single,
    format_single_from_target, format_true,
};
use crate::input::input_fire_pane_title_changed;
use crate::keys::mouse::{MouseDrag, MouseEvent};
use crate::layout;
use crate::layout::{
    LayoutCellId, LayoutType, PANE_MAXIMUM, PANE_MINIMUM, layout_fix_offsets, layout_fix_panes,
    layout_floating_args_parse, layout_get_floating_cell, layout_get_tiled_cell, layout_init,
    layout_resize_layout, layout_resize_pane, layout_resize_pane_to, layout_search_by_border,
    pane_layout_cell,
};
use crate::links::WinlinkId;
use crate::options::{
    options_get_number_as, options_get_string, options_search, options_set_parent,
    options_set_string,
};
use crate::screen::redraw::redraw_invalidate_scene;
use crate::server::client::{ClientFlag, ClientId, client_session, server_client_remove_pane};
use crate::server::fns::{
    server_kill_pane, server_kill_window, server_link_window, server_redraw_client,
    server_redraw_session, server_redraw_window, server_redraw_window_borders,
    server_status_session, server_status_session_group, server_status_window, server_unlink_window,
    server_unzoom_window,
};
use crate::server::state::{client_exists, each_client_mut, session_exists, with_client, with_client_mut, with_client_opt, with_window, with_window_mut};
use crate::server::{
    MARKED_PANE, server_check_marked, server_clear_marked, server_is_marked,
    server_set_marked,
};
use crate::session::{SessionId, session_attach, session_curw_id, session_has, session_options, session_select};
use crate::spawn::{
    SPAWN_BEFORE, SPAWN_DETACHED, SPAWN_EMPTY, SPAWN_FLOATING, SPAWN_FLOATOVERZOOM, SPAWN_FULLSIZE,
    SPAWN_HORIZONTAL, SPAWN_KILL, SPAWN_RESPAWN, SPAWN_SPLIT, SPAWN_ZOOM, SpawnContext, SpawnFlags,
    spawn_pane,
};
use crate::tty::tty_window_bigger;
use crate::window::border::{PaneLines, PaneStatus, window_set_fill_cells};
use crate::window::names::default_window_name;
use crate::window::resize::recalculate_sizes;
use crate::window::{PaneId, Window, WindowId, WindowPane, WindowPaneFlags, pane_from_id, pane_window_id, window_active_pane, window_active_pane_is_over_zoom, window_apply, window_create, window_fire_pane_moved, window_modal, window_options, window_pane_find, window_pane_find_by_id, window_pane_floats, window_pane_has_border, window_pane_ids, window_pane_lines_of, window_pane_ptr, window_pane_set_window, window_pane_stack_remove, window_pane_start_input, window_pane_status_of, window_pane_visible, window_panes, window_pop_zoom, window_push_zoom, window_redraw_active_switch, window_remove_pane, window_set_active_pane, window_set_name, window_take_pane, window_unzoom, window_zoom, window_zoomed, winlink_find_by_index, winlink_find_by_window, winlink_of, winlink_shuffle_up, winlink_window_id};
use crate::tmux::GLOBAL_S_OPTIONS;

/// The spawn context for `req` from the command of `item`, with
/// `flags`.
pub(crate) fn spawn_context_for(item: *mut CmdqItem, req: &SpawnRequest, flags: SpawnFlags) -> SpawnContext {
    let mut sc = SpawnContext::new();
    sc.item = item;
    // Arguments come from C strings and hold no NUL.
    sc.argv = req.argv.iter().map(|arg| CString::new(arg.as_slice()).expect("argument with a NUL")).collect();
    let mut extra = Environ::new();
    for var in &req.environ {
        extra.put(var, EnvironFlags::empty());
    }
    sc.environ = Some(extra);
    sc.idx = -1;
    sc.cwd = req
        .cwd
        .as_ref()
        .map(|c| CString::new(c.as_slice()).expect("directory with a NUL"));
    sc.flags = flags;
    sc.lc = None;
    sc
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
#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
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
                let w = winlink_window_id(winlink);
                let s = session.filter(|&id| session_exists(id));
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
                let w = winlink_window_id(winlink);
                let current = cmdq_get_current(item);
                let wl = winlink;

                window_push_zoom(w, false, zoom);
                let (events, next) = with_window_mut(w, |w| w.state.rotate(down)).ok_or("window is gone")?;
                window_apply(w, events);
                let wp = window_pane_ptr(Some(next));

                window_set_active_pane(w, wp, 1);
                *current = CmdFindState::from_winlink_pane(wl, wp, CmdFindFlags::empty());
                window_pop_zoom(w);
                with_window(w, redraw_invalidate_scene);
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
                let dst_w = winlink_window_id(target);
                let dst_wp = window_pane_ptr(Some(target_pane));
                let mut src_w = winlink_window_id(source);
                let mut src_wp = window_pane_ptr(Some(source_pane));
                let dst_idx = winlink_of(Some(target)).idx;
                let src_idx = winlink_of(Some(source)).idx;

                if window_modal(src_w) == Some(source_pane) || window_modal(dst_w) == Some(target_pane) {
                    return Err("pane is modal".into());
                }

                if window_push_zoom(dst_w, false, zoom) {
                    server_redraw_window(dst_w);
                }

                if with != SwapWith::Source {
                    if window_pane_floats(dst_w, target_pane) {
                        let way = if with == SwapWith::Next { "down" } else { "up" };
                        if window_pop_zoom(dst_w) {
                            server_redraw_window(dst_w);
                        }
                        return Err(format!("cannot swap {way} on floating pane").into());
                    }
                    src_w = dst_w;
                    let forward = with == SwapWith::Next;
                    src_wp = window_pane_ptr(with_window(dst_w, |w| w.state.neighbour(target_pane, forward)));
                }

                if src_w != dst_w && window_push_zoom(src_w, false, zoom) {
                    server_redraw_window(src_w);
                }

                if src_wp != dst_wp {
                    server_client_remove_pane((*src_wp).id);
                    server_client_remove_pane((*dst_wp).id);

                    // The order, the cells and the places.
                    let (src_id, dst_id) = (PaneId((*src_wp).id), PaneId((*dst_wp).id));
                    let events = if src_w == dst_w {
                        with_window_mut(src_w, |w| w.state.swap_panes(src_id, dst_id))
                    } else {
                        with_window_mut(src_w, |src| {
                            with_window_mut(dst_w, |dst| src.state.swap_panes_with(src_id, &mut dst.state, dst_id))
                        })
                        .flatten()
                    }
                    .ok_or("window is gone")?;

                    window_pane_set_window(src_wp, Some(dst_w));
                    options_set_parent(&mut *(*src_wp).options, window_options(dst_w));
                    (*src_wp).flags |=
                        WindowPaneFlags::PANE_STYLECHANGED | WindowPaneFlags::PANE_THEMECHANGED;
                    window_pane_set_window(dst_wp, Some(src_w));
                    options_set_parent(&mut *(*dst_wp).options, window_options(src_w));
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
                    with_window(src_w, redraw_invalidate_scene);
                    with_window(dst_w, redraw_invalidate_scene);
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
                let w = winlink_window_id(wl);
                let current = cmdq_get_current(item);
                let Some(last) = with_window(w, |w| w.state.last_pane()).flatten() else {
                    return Err("no last pane".into());
                };
                let lastwp = window_pane_ptr(Some(last));
                match input {
                    Some(on) => {
                        (*lastwp).flags.set(WindowPaneFlags::PANE_INPUTOFF, !on);
                        server_redraw_window_borders(pane_window_id(lastwp));
                        server_status_window(pane_window_id(lastwp));
                    }
                    None => {
                        // Only a pane the zoom hides unzooms it (3.8).
                        let visible = with_window(w, |w| w.state.shown_for_select(last)) == Some(true);
                        if !visible && window_push_zoom(w, false, zoom) {
                            server_redraw_window(w);
                        }
                        window_redraw_active_switch(w, lastwp);
                        if window_set_active_pane(w, lastwp, 1) != 0 {
                            *current = CmdFindState::from_winlink(wl, CmdFindFlags::empty());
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
                let s = session.filter(|&id| session_exists(id));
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
                        server_redraw_window_borders(pane_window_id(changed));
                        server_status_window(pane_window_id(changed));
                    }
                }
                // Marking a floating pane brings it to the top (3.8).
                let w = pane_window_id(wp);
                if window_pane_floats(w, pane) {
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
                let mut adjust = (*wp).term.base.size_y() - 1 - (*wp).term.base.cy;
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
                let w = winlink_window_id(winlink);
                if window_zoomed(w) {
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
                let mut flags = SPAWN_RESPAWN;
                flags.set(SPAWN_EMPTY, empty);
                flags.set(SPAWN_KILL, kill);
                let mut sc = spawn_context_for(item, &spawn, flags);
                sc.s = session;
                sc.wl = winlink;
                sc.wp0 = Some(pane);
                let spawned = spawn_pane(&mut sc);
                if let Err(cause) = spawned {
                    return Err(format!("respawn pane failed: {cause}").into());
                }
                if let Some(wp) = pane_from_id(pane) {
                    (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
                    server_redraw_window_borders(pane_window_id(wp));
                    server_status_window(pane_window_id(wp));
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
        let w = winlink_window_id(wl);
        let s = select.session.filter(|&id| session_exists(id));
        let mut wp = window_pane_ptr(Some(select.pane));
        let oo = (*wp).options;

        if let Some(style) = &select.style {
            let style = String::from_utf8_lossy(style);
            // Setting a string option cannot fail (3.8 checks for a NULL
            // option that never comes): a bad style shows when it is used.
            options_set_string!(oo, "window-style", false, "{}", style);
            options_set_string!(oo, "window-active-style", false, "{}", style);
            (*wp).flags |= WindowPaneFlags::PANE_REDRAW
                | WindowPaneFlags::PANE_STYLECHANGED
                | WindowPaneFlags::PANE_THEMECHANGED;
        }
        if select.print_style {
            cmdq_print_bytes(item, options_get_string(oo, "window-style").to_bytes());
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
            (*wp).flags.set(WindowPaneFlags::PANE_INPUTOFF, !on);
            server_redraw_window_borders(pane_window_id(wp));
            server_status_window(pane_window_id(wp));
            return Ok(());
        }

        if let Some(template) = &select.title {
            let title = format_single_from_target(item, template);
            if (*wp).term.base.set_title(title.as_slice(), false) {
                input_fire_pane_title_changed(wp, &String::from_utf8_lossy(&title));
                server_redraw_window_borders(pane_window_id(wp));
                server_status_window(pane_window_id(wp));
            }
            return Ok(());
        }

        if wp == window_active_pane(w) {
            return Ok(());
        }
        // Only a pane the zoom hides unzooms it (3.8).
        let visible = with_window(w, |w| w.state.shown_for_select(PaneId((*wp).id))) == Some(true);
        if !visible && window_push_zoom(w, false, select.zoom) {
            server_redraw_window(w);
        }
        window_redraw_active_switch(w, wp);
        if window_set_active_pane(w, wp, 1) != 0 {
            *current = CmdFindState::from_winlink_pane(wl, wp, CmdFindFlags::empty());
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
unsafe fn select_pane_redraw(w: WindowId) {
    unsafe {
        each_client_mut(|c| {
            let s = client_session(c);
            if s.is_none() || c.flags.intersects(ClientFlag::CONTROL) {
                return;
            }
            let shows_w = winlink_window_id(session_curw_id(s)) == w;
            if shows_w && tty_window_bigger(c) {
                server_redraw_client(c);
            } else {
                if shows_w {
                    c.flags |= ClientFlag::REDRAWBORDERS;
                }
                if session_has(s, w) {
                    c.flags |= ClientFlag::REDRAWSTATUS;
                }
            }
        });
    }
}

/// resize-pane's sizes, edges and the layout events (see
/// [`ResizePane`]), in C's order: the window is unzoomed first, and an
/// error stops what is left.
unsafe fn resize_pane(resize: ResizePane) -> Result<(), String> {
    unsafe {
        let w = winlink_window_id(resize.winlink);
        let wp = window_pane_ptr(Some(resize.pane));
        // A floating pane is resized over a zoomed window (3.8). A zoom
        // hides the floating panes, so this unzooms for one of those,
        // which floats once it is shown.
        if !window_pane_floats(w, resize.pane) {
            server_unzoom_window(w);
        }
        let floating = window_pane_floats(w, resize.pane);
        let Some((no_lines, wsx, wsy)) =
            with_window(w, |w| (!window_pane_has_border(w, &*wp), w.state.sx, w.state.sy))
        else {
            return Err("window is gone".to_string());
        };

        // A zoomed window was unzoomed, which may have replaced the
        // pane's cell.
        let lc = pane_layout_cell(wp);

        if let Some(width) = &resize.width {
            let x = size_percentage(width, wsx).map_err(|cause| format!("width {cause}"))?;
            if floating {
                with_window_mut(w, |w| resize_floating_to(w, resize.pane, LayoutType::LeftRight, x as u32, no_lines)).unwrap_or(Ok(()))?;
            } else {
                layout_resize_pane_to(wp, LayoutType::LeftRight, x as u32);
            }
        }
        if let Some(height) = &resize.height {
            let mut y = size_percentage(height, wsy).map_err(|cause| format!("height {cause}"))?;

            if status_line_next_to(window_pane_status_of(w), (*wp).yoff, (*wp).sy, wsy) {
                y = y.saturating_add(1);
            }
            if floating {
                with_window_mut(w, |w| resize_floating_to(w, resize.pane, LayoutType::TopBottom, y as u32, no_lines)).unwrap_or(Ok(()))?;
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
                let changed = with_window_mut(w, |w| w.state.layout.resize_floating_pane(resize.pane, type_, adjust, opposite))
                    .unwrap_or(Ok(false))
                    .map_err(|cause| format!("adjustment {cause}"))?;
                if changed {
                    with_window(w, redraw_invalidate_scene);
                }
                continue;
            }
            if opposite {
                // C negates an int: INT_MIN stays INT_MIN.
                adjust = adjust.wrapping_neg();
            }
            layout_resize_pane(wp, type_, adjust, true);
        }

        if with_window(w, |w| lc.and_then(|id| w.state.layout.cell(id)).is_some_and(|cell| cell.parent.is_some())) == Some(true) {
            with_window_mut(w, layout_fix_offsets);
        }
        layout_fix_panes(w, null_mut());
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
pub(crate) unsafe fn resize_pane_mouse_update(c: ClientId, m: &MouseEvent) {
    unsafe {
        const OFFSETS: [[i32; 2]; 5] = [[0, 0], [0, 1], [1, 0], [0, -1], [-1, 0]];
        let mut cells: Vec<LayoutCellId> = Vec::with_capacity(OFFSETS.len());
        let mut resized = false;

        let Some(wl) = cmd_mouse_window(m).and_then(|(_, wl)| wl) else {
            with_client_mut(c, |c| c.mouse.drag_update = None);
            return;
        };
        let w: WindowId = winlink_window_id(wl);

        // The window's line of a mouse line: below a status line at the
        // top, or no further than one at the bottom.
        let row = |y: u32| {
            let y = y + m.oy;
            if m.statusat == 0 && y >= m.statuslines {
                y - m.statuslines
            } else if m.statusat > 0 && y >= m.statusat as u32 {
                (m.statusat - 1) as u32
            } else {
                y
            }
        };
        let (x, y) = (m.report.x + m.ox, row(m.report.y));
        let (lx, ly) = (m.report.lx + m.ox, row(m.report.ly));

        for offset in OFFSETS {
            let lc = with_window(w, |w| {
                layout_search_by_border(w, (lx as i32 + offset[0]).max(0) as u32, (ly as i32 + offset[1]).max(0) as u32)
            })
            .flatten();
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
            let Some(type_) = with_window(w, |w| {
                let parent = w.state.layout.cell(lc).and_then(|c| c.parent).expect("a border has a parent");
                w.state.layout.cell(parent).expect("a parent cell").type_
            }) else {
                return;
            };
            if y != ly && type_ == LayoutType::TopBottom {
                layout_resize_layout(w, lc, type_, y as i32 - ly as i32, false);
                resized = true;
            } else if x != lx && type_ == LayoutType::LeftRight {
                layout_resize_layout(w, lc, type_, x as i32 - lx as i32, false);
                resized = true;
            }
        }
        if resized {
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
        if !event.m.valid {
            return;
        }
        let Some(MousePane { wp, s, wl }) = cmd_mouse_pane(&event.m) else {
            return;
        };
        // The drag updates redraw the window, so the client is borrowed
        // only to take the drag.
        let Some(c) = cmdq_client_id(item)
            .filter(|&c| with_client(c, client_session) == Some(Some(s)))
        else {
            return;
        };
        let take = |drag| {
            with_client_mut(c, |c| c.mouse.take_drag(drag, None));
        };
        let wp = wp.as_ptr();
        let w = winlink_window_id(wl);
        let floating = window_pane_floats(w, PaneId((*wp).id));
        if resize && !floating {
            take(MouseDrag::ResizePane);
            resize_pane_mouse_update(c, &event.m);
            return;
        }
        // Only a floating pane moves.
        if !floating {
            return;
        }
        window_redraw_active_switch(w, wp);
        window_set_active_pane(w, wp, 1);
        if resize {
            take(MouseDrag::ResizeFloating);
            resize_floating_mouse_update(c, &event.m);
        } else {
            take(MouseDrag::MoveFloating);
            move_floating_mouse_update(c, &event.m);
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
unsafe fn mouse_floating_pane(c: ClientId, m: &MouseEvent) -> Option<(*mut WindowPane, WindowId, LayoutCellId)> {
    unsafe {
        let found = cmd_mouse_pane(m).and_then(|MousePane { wp, wl, .. }| {
            let w = winlink_window_id(wl);
            let pane = PaneId((*wp.as_ptr()).id);
            window_pane_floats(w, pane)
                .then(|| with_window(w, |w| w.state.layout.pane_cell(pane)).flatten())
                .flatten()
                .map(|lc| (wp.as_ptr(), w, lc))
        });
        if found.is_none() {
            with_client_mut(c, |c| c.mouse.drag_update = None);
        }
        found
    }
}

/// Sets the size and place of floating cell `lc` of `w` and redraws.
unsafe fn mouse_set_floating(w: WindowId, lc: LayoutCellId, sx: i32, sy: i32, xoff: i32, yoff: i32) {
    unsafe {
        with_window_mut(w, |w| w.state.layout.set_size(lc, sx as u32, sy as u32, xoff, yoff));
        layout_fix_panes(w, null_mut());
        server_redraw_window(w);
        server_redraw_window_borders(w);
    }
}

/// The drag update of resize-pane -M on a floating pane (3.8's
/// `cmd_resize_pane_mouse_resize_move_floating`). Where the drag was
/// decides: a corner resizes both ways (the cell next to a corner counts
/// as the corner, cells being narrow), a left, right or bottom border
/// one way, the top border moves the pane.
pub(crate) unsafe fn resize_floating_mouse_update(c: ClientId, m: &MouseEvent) {
    unsafe {
        let Some((wp, w, lc)) = mouse_floating_pane(c, m) else {
            return;
        };
        let Some((gsx, gsy, gx, gy)) = with_window(w, |w| {
            let cell = w.state.layout.cell(lc).expect("a cell");
            (cell.sx as i32, cell.sy as i32, cell.xoff, cell.yoff)
        }) else {
            return;
        };
        let (xoff, yoff, sx, sy) = ((*wp).xoff, (*wp).yoff, (*wp).sx as i32, (*wp).sy as i32);
        // No scrollbars yet (ENG-118).
        let (left, right) = (xoff - 1, xoff + sx);
        let ((x, y), (lx, ly)) = mouse_drag_points(m);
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
pub(crate) unsafe fn move_floating_mouse_update(c: ClientId, m: &MouseEvent) {
    unsafe {
        let Some((_, w, lc)) = mouse_floating_pane(c, m) else {
            return;
        };
        let ((x, y), (lx, ly)) = mouse_drag_points(m);
        if x != lx || y != ly {
            let Some((sx, sy, xoff, yoff)) = with_window(w, |w| {
                let cell = w.state.layout.cell(lc).expect("a cell");
                (cell.sx as i32, cell.sy as i32, cell.xoff, cell.yoff)
            }) else {
                return;
            };
            mouse_set_floating(w, lc, sx, sy, xoff + (x - lx), yoff + (y - ly));
        }
    }
}

/// The drag update of new-pane -M: the new floating pane (the drag's
/// pane) spans from where the drag started to the mouse, its border
/// included (3.8's `cmd_split_window_mouse_resize`).
pub(crate) unsafe fn new_pane_mouse_update(c: ClientId, m: &MouseEvent) {
    unsafe {
        let Some((last_pane, (start_x, start_y))) = with_client(c, |c| (c.mouse.last_pane, c.mouse.drag_start())) else {
            return;
        };
        let Some(id) = last_pane else {
            return;
        };
        let wp = window_pane_find_by_id(id.0);
        let found = (!wp.is_null())
            .then(|| pane_window_id(wp))
            .and_then(|w| {
                window_pane_floats(w, id).then(|| with_window(w, |w| w.state.layout.pane_cell(id)).flatten()).flatten().map(|lc| (w, lc))
            });
        let Some((w, lc)) = found else {
            with_client_mut(c, |c| c.mouse.drag_update = None);
            return;
        };
        let ((x, y), _) = mouse_drag_points(m);
        let (start_x, start_y) = (start_x as i32, start_y as i32);
        let border = i32::from(with_window(w, |w| window_pane_has_border(w, &*wp)) == Some(true));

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

        let dst_s = join.session.filter(|&id| session_exists(id));
        let dst_wl = Some(join.target);
        let dst_wp = window_pane_ptr(Some(join.target_pane));
        let dst_w = winlink_window_id(dst_wl);
        let dst_idx = winlink_of(dst_wl).idx;

        let src_wl = Some(join.source);
        let src_wp = window_pane_ptr(Some(join.source_pane));
        let src_w = winlink_window_id(src_wl);

        if window_modal(src_w) == Some(join.source_pane) || window_modal(dst_w) == Some(join.target_pane) {
            return Err("pane is modal".into());
        }

        server_unzoom_window(dst_w);
        server_unzoom_window(src_w);

        if src_wp == dst_wp {
            // A floating pane joins the tiled panes of its window.
            if window_pane_floats(src_w, join.source_pane) {
                return tile_pane(src_w, src_wp, join.detached);
            }
            return Err("source and target panes must be different".into());
        }

        let type_ = if join.horizontal {
            LayoutType::LeftRight
        } else {
            LayoutType::TopBottom
        };
        let mut flags = SpawnFlags::empty();
        flags.set(SPAWN_BEFORE, join.before);
        flags.set(SPAWN_FULLSIZE, join.full);

        let lc = layout_get_tiled_cell(item, join.size.as_ref(), dst_w, dst_wp, type_, flags)
            .map_err(|cause| format!("size or position {cause}"))?;

        // Moving a pane within its own window does not lose it, so the
        // active pane and the mark stay as they are.
        window_take_pane(src_w, src_wp, src_w != dst_w);
        let src = PaneId((*src_wp).id);

        window_pane_set_window(src_wp, Some(dst_w));
        options_set_parent(&mut *(*src_wp).options, window_options(dst_w));
        (*src_wp).flags |=
            WindowPaneFlags::PANE_STYLECHANGED | WindowPaneFlags::PANE_THEMECHANGED;
        let events = with_window_mut(dst_w, |w| w.state.join_in(src, join.target_pane, join.before, lc));
        window_apply(dst_w, events.unwrap_or_default());
        colour_palette_from_option(Some(&mut (*src_wp).term.palette), (*src_wp).options);

        recalculate_sizes();

        with_window(src_w, redraw_invalidate_scene);
        with_window(dst_w, redraw_invalidate_scene);
        server_redraw_window(src_w);
        server_redraw_window(dst_w);

        if !join.detached {
            window_set_active_pane(dst_w, src_wp, 1);
            if let Some(dst_s) = dst_s {
                session_select(dst_s, dst_idx);
                *current = CmdFindState::from_session(dst_s, CmdFindFlags::empty());
                server_redraw_session(dst_s);
            }
        } else if let Some(dst_s) = dst_s {
            server_status_session(dst_s);
        }

        window_fire_pane_moved(src_wp, src_w, winlink_of(src_wl).idx, dst_w, dst_idx);
        if window_pane_ids(src_w).is_empty() {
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
unsafe fn tile_pane(w: WindowId, wp: *mut WindowPane, detached: bool) -> Result<(), String> {
    unsafe {
        if window_zoomed(w) {
            return Err("can't tile a pane while window is zoomed".into());
        }
        let status = window_pane_status_of(w);
        with_window_mut(w, |w| w.state.tile_pane(PaneId((*wp).id), status)).unwrap_or(Ok(()))?;
        if !detached {
            window_set_active_pane(w, wp, 1);
        }
        with_window_mut(w, layout_fix_offsets);
        layout_fix_panes(w, null_mut());
        with_window(w, redraw_invalidate_scene);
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
    w: WindowId,
    wp: *mut WindowPane,
    geometry: &FloatingArgs,
    detached: bool,
) -> Result<(), String> {
    unsafe {
        let pane = PaneId((*wp).id);
        if window_pane_floats(w, pane) {
            return Err("pane is already floating".into());
        }
        if window_zoomed(w) {
            return Err("can't float a pane while window is zoomed".into());
        }
        let start = with_window(w, |w| {
            let layout = &w.state.layout;
            layout.pane_cell(pane).and_then(|lc| layout.cell(lc)).expect("a pane with a cell").fg
        })
        .ok_or("window is gone")?;
        let g = layout_floating_args_parse(item, geometry, window_pane_lines_of(w), w, start)
            .map_err(|cause| format!("failed to float pane: {cause}"))?;
        let status = window_pane_status_of(w);
        with_window_mut(w, |w| w.state.float_pane(pane, g, status));
        if !detached {
            window_set_active_pane(w, wp, 1);
        }
        with_window_mut(w, layout_fix_offsets);
        layout_fix_panes(w, null_mut());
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
        let w = winlink_window_id(Some(op.winlink));
        if !window_pane_floats(w, op.pane) {
            return Err("pane is not floating".into());
        }
        let (lc, (sx, sy, old_x, old_y), (wx, wy), border) = with_window(w, |w| {
            let lc = w.state.layout.pane_cell(op.pane).expect("a floating pane has a cell");
            let c = w.state.layout.cell(lc).expect("a cell");
            let border = i32::from(window_pane_has_border(w, &*window_pane_ptr(Some(op.pane))));
            (lc, (c.sx as i32, c.sy as i32, c.xoff, c.yoff), (w.state.sx as i32, w.state.sy as i32), border)
        })
        .ok_or("window is gone")?;
        let (mut xoff, mut yoff) = (old_x, old_y);
        match op.how {
            FloatingMove::Place(place) => {
                let place = String::from_utf8_lossy(&place);
                match layout::floating::place(&place, wx, wy, sx, sy, border) {
                    Some((x, y)) => (xoff, yoff) = (x, y),
                    None => {
                        if with_window_mut(w, |w| w.state.restack(op.pane, &place)) != Some(true) {
                            return Err(format!("unknown position: {place}"));
                        }
                    }
                }
                if (xoff, yoff) != (old_x, old_y) {
                    with_window_mut(w, |w| w.state.layout.set_size(lc, sx as u32, sy as u32, xoff, yoff));
                    layout_fix_panes(w, null_mut());
                }
                with_window(w, redraw_invalidate_scene);
                events_fire_window("window-layout-changed", w);
                server_redraw_window(w);
            }
            FloatingMove::ZIndex(z) => {
                // Bytes that are not UTF-8 are not a number, as in C.
                let text = std::str::from_utf8(&z).unwrap_or("\u{fffd}");
                let z = tmux_compat::strtonum_(text, 0, i64::from(u32::MAX))
                    .map_err(|errstr| format!("z-index {}", errstr.to_string_lossy()))?;
                with_window_mut(w, |w| w.state.set_zindex(op.pane, z as u32));
                with_window(w, redraw_invalidate_scene);
                events_fire_window("window-layout-changed", w);
                server_redraw_window(w);
            }
            FloatingMove::Move { x, y, edges } => {
                let expand = |template: &[u8]| {
                    format_single_from_target(item, template)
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
                    with_window_mut(w, |w| w.state.layout.set_size(lc, sx as u32, sy as u32, xoff, yoff));
                    layout_fix_panes(w, null_mut());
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
        let tc = op.client.filter(|&id| client_exists(id));
        // Arguments come from C strings and hold no NUL.
        let name = op.name.as_deref();
        let src_wl = winlink_of(Some(op.source));
        let (Some(src_s), Some(dst_s)) =
            (op.source_session.filter(|&id| session_exists(id)), op.session.filter(|&id| session_exists(id)))
        else {
            return Ok(());
        };
        let wp = window_pane_ptr(Some(op.source_pane));
        let mut w = winlink_window_id(src_wl);
        let old_w = w;

        if window_modal(w) == Some(op.source_pane) {
            return Err("pane is modal".into());
        }

        if let Some(geometry) = &op.float {
            return Ok(float_pane(item, w, wp, geometry, op.detached)?);
        }

        let mut idx = op.index.unwrap_or(-1);

        if op.after || op.before {
            let target = op.target.or_else(|| session_curw_id(Some(dst_s)));
            idx = winlink_shuffle_up(dst_s, target, op.before);
            if idx == -1 {
                return Err(QuietError.into());
            }
        }
        server_unzoom_window(w);

        if window_pane_ids(w).len() == 1 {
            server_link_window(src_s, src_wl, dst_s, idx, false, !op.detached)?;
            if let Some(name) = name {
                window_set_name(w, name, false);
                (*window_options(w)).set_number("automatic-rename", 0);
            }
            server_unlink_window(src_s, src_wl.id);
            let Some(new_wl) = winlink_find_by_window(dst_s, w) else {
                return Err(QuietError.into());
            };
            window_fire_pane_moved(wp, old_w, src_wl.idx, w, new_wl.idx);
            // -P prints here too (3.8).
            if let Some(template) = &op.print {
                print_created(item, template.as_deref(), tc, Some(dst_s), Some(new_wl.id), wp);
            }
            return Ok(());
        }
        if idx != -1 && winlink_find_by_index(dst_s, idx).is_some() {
            return Err(format!("index in use: {idx}").into());
        }

        // 3.8 takes the pane out of the list first and finds its
        // neighbours through the links the removed pane keeps. break_out
        // looks while it is still in the list, which finds the same panes.
        let pane = PaneId((*wp).id);
        server_client_remove_pane(pane.0);
        if MARKED_PANE.wp == Some(pane) {
            server_clear_marked();
        }
        let status = window_pane_status_of(w);
        let broke = with_window_mut(w, |w| (w.state.break_out(pane, status), w.state.sx, w.state.sy, w.state.xpixel, w.state.ypixel));
        let Some((events, sx, sy, xpixel, ypixel)) = broke else { return Ok(()) };
        window_apply(w, events);
        with_window(w, redraw_invalidate_scene);

        let new_w = window_create(sx, sy, xpixel, ypixel);
        window_pane_set_window(wp, Some(new_w));
        w = new_w;

        options_set_parent(&mut *(*wp).options, window_options(w));
        (*wp).flags |= WindowPaneFlags::PANE_STYLECHANGED | WindowPaneFlags::PANE_THEMECHANGED;
        with_window_mut(w, |w| {
            w.state.first_pane(pane);
            w.latest = tc;
        });

        match &name {
            None => window_set_name(w, default_window_name(w).as_bytes(), false),
            Some(name) => {
                window_set_name(w, name, false);
                (*window_options(w)).set_number("automatic-rename", 0);
            }
        }
        window_set_fill_cells(w);

        layout_init(w, wp);
        (*wp).flags |= WindowPaneFlags::PANE_CHANGED;
        colour_palette_from_option(Some(&mut (*wp).term.palette), (*wp).options);

        if idx == -1 {
            idx = -1 - options_get_number_as::<i32>(&*session_options(Some(dst_s)).unwrap_or(GLOBAL_S_OPTIONS), "base-index");
        }
        let wl = winlink_of(Some(session_attach(dst_s, w, idx)?));
        events_fire_window("window-created", w);
        window_fire_pane_moved(wp, old_w, src_wl.idx, w, wl.idx);
        if !op.detached {
            session_select(dst_s, wl.idx);
            *current = CmdFindState::from_session(dst_s, CmdFindFlags::empty());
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
            print_created(item, template.as_deref(), tc, Some(dst_s), Some(wl.id), wp);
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
    s: Option<SessionId>,
    wl: Option<WinlinkId>,
    wp: *mut WindowPane,
) -> bool {
    let Some(filter) = filter else {
        return true;
    };
    unsafe {
        let mut ft = with_client_opt(cmdq_client_id(item), |c| format_create(c, item, FORMAT_NONE, FormatFlags::empty()));
        format_defaults(&mut ft, None, s, wl, NonNull::new(wp));
        let expanded = format_expand(&ft, filter.to_bytes());
        format_true(expanded.as_slice())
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
/// `item` is a live item, `s` and `wp` live or null.
pub(crate) unsafe fn print_created(
    item: *mut CmdqItem,
    template: Option<&[u8]>,
    tc: Option<ClientId>,
    s: Option<SessionId>,
    wl: Option<WinlinkId>,
    wp: *mut WindowPane,
) {
    unsafe {
        // The client is lent only to expand: printing writes to the
        // item's client, which may be the same one.
        let cp = with_client_opt(tc, |tc| format_single(item, template.unwrap_or(CREATED_TEMPLATE), tc, s, wl, wp));
        cmdq_print_bytes(item, cp.as_slice());
    }
}

/// split-window and new-pane (see [`SplitWindow`]), in C's order: the
/// cell, the spawn, the client's input into an empty pane, the current
/// pane, the redraw, -P's print and the after-split-window hook for the
/// new pane. The item waits when the input is read. split-window
/// unzooms first; a floating pane leaves the window unzoomed after.
#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
unsafe fn split_window(item: *mut CmdqItem, split: SplitWindow) -> Result<Applied, Box<dyn std::error::Error>> {
    unsafe {
        let current = cmdq_get_current(item);
        let tc = split.client.filter(|&id| client_exists(id));
        let s = split.session.filter(|&id| session_exists(id));
        let wl = Some(split.winlink);
        let w = winlink_window_id(wl);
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
                if with_window(w, |w| w.state.is_visible(split.pane)) != Some(true) {
                    restore_zoom = false;
                }
                if !restore_zoom {
                    window_unzoom(w, 1);
                }
                flags |= SPAWN_SPLIT;
                window_pane_floats(w, split.pane)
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
            if window_modal(w).is_some() {
                return Err("window already has a modal pane".into());
            }
        }

        flags.set(SPAWN_FLOATING, floating);
        flags.set(SPAWN_HORIZONTAL, split.horizontal);
        flags.set(SPAWN_BEFORE, split.before);
        flags.set(SPAWN_FULLSIZE, split.full);
        flags.set(SPAWN_ZOOM, split.zoom);
        flags.set(SPAWN_EMPTY, split.empty);
        if modal.is_some() {
            flags |= SpawnFlags::SPAWN_MODAL | SPAWN_FLOATOVERZOOM;
        }
        if floating && matches!(split.kind, SplitKind::NewPane { over_zoom: true, .. }) {
            flags |= SPAWN_FLOATOVERZOOM;
        }
        if window_zoomed(w) && flags.intersects(SPAWN_FLOATOVERZOOM) {
            restore_zoom = true;
        }

        // new-pane -M runs from a mouse drag, and does nothing otherwise.
        let mouse = floating && matches!(split.kind, SplitKind::NewPane { mouse: true, .. });
        let event = cmdq_get_event(item);
        if mouse && (!event.m.valid || tc.is_none()) {
            return Ok(Applied::Done);
        }

        if split.command_with_empty {
            return Err("command cannot be given for empty pane".into());
        }

        // -B gives the pane its own border lines, else they are the
        // window's.
        let lines = match &split.border_lines {
            None => window_pane_lines_of(w),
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

        flags.set(SPAWN_DETACHED, split.detached);
        let mut sc = spawn_context_for(item, &split.spawn, flags);
        sc.s = split.session;
        sc.wl = wl;
        sc.wp0 = Some(split.pane);
        sc.lc = Some(lc);
        let spawned = spawn_pane(&mut sc);
        let new_wp = match spawned {
            Ok(wp) => wp.as_ptr(),
            Err(cause) => {
                if restore_zoom || !floating {
                    window_pop_zoom(pane_window_id(wp));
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
        // Setting a string option cannot fail (3.8 checks for a NULL
        // option that never comes): a bad style shows when it is used.
        let oo = (*new_wp).options;
        if let Some(style) = &split.style {
            let style = String::from_utf8_lossy(style);
            options_set_string!(oo, "window-style", false, "{}", style);
            options_set_string!(oo, "window-active-style", false, "{}", style);
            (*new_wp).flags |= WindowPaneFlags::PANE_REDRAW
                | WindowPaneFlags::PANE_STYLECHANGED
                | WindowPaneFlags::PANE_THEMECHANGED;
        }
        if let Some(style) = &split.active_border_style {
            let style = String::from_utf8_lossy(style);
            options_set_string!(oo, "pane-active-border-style", false, "{}", style);
        }
        if let Some(style) = &split.inactive_border_style {
            let style = String::from_utf8_lossy(style);
            options_set_string!(oo, "pane-border-style", false, "{}", style);
        }
        if split.border_lines.is_some() {
            (*(*new_wp).options).set_number("pane-border-lines", lines as i64);
        }
        if let Some(message) = &split.keep {
            // remain-on-exit key.
            (*(*new_wp).options).set_number("remain-on-exit", 3);
            if let Some(message) = message {
                (*(*new_wp).options).set_string("remain-on-exit-format", message, false);
            }
        }
        if let Some(template) = &split.title {
            // 3.8 fires pane-title-changed whether or not the title
            // changed.
            let title = format_single_from_target(item, template);
            (*new_wp).term.base.set_title(title.as_slice(), false);
            input_fire_pane_title_changed(new_wp, &String::from_utf8_lossy(&title));
        }
        if input {
            match window_pane_start_input(new_wp, item) {
                Err(cause) => {
                    window_remove_pane(pane_window_id(wp), new_wp);
                    if restore_zoom || !floating {
                        window_pop_zoom(pane_window_id(wp));
                    }
                    return Err(cause.into());
                }
                Ok(1) => input = false,
                Ok(_) => (),
            }
        }
        if !split.detached {
            *current = CmdFindState::from_winlink_pane(wl, new_wp, CmdFindFlags::empty());
        }
        if restore_zoom || !floating {
            window_pop_zoom(pane_window_id(wp));
            server_redraw_window(pane_window_id(wp));
        }
        if let Some(s) = s {
            server_redraw_session(s);
        }

        // The new pane follows the rest of the drag.
        if mouse
            && let Some(tc) = tc
        {
            let pane = PaneId((*new_wp).id);
            with_client_mut(tc, |tc| {
                tc.mouse.last_pane = Some(pane);
                tc.mouse.take_drag(MouseDrag::NewPane, None);
            });
            new_pane_mouse_update(tc, &event.m);
        }

        if let Some(template) = &split.print {
            print_created(item, template.as_deref(), tc, s, wl, new_wp);
        }

        let mut fs = CmdFindState::from_winlink_pane(wl, new_wp, CmdFindFlags::empty());
        cmdq_insert_hook!(s, item, &raw mut fs, "after-split-window");

        if input {
            return Ok(Applied::Wait);
        }
        // -W: the pane's exit lets the item go on.
        if split.wait {
            (*new_wp).wait_item = Some(((*item).id, cmdq_client_id(item)));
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
