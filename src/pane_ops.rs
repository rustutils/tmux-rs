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
//! the converted commands and the C-shaped window, layout and spawn code.

use std::ffi::CString;

use crate::cmd_::pane_op::{
    BreakPane, Direction, JoinPane, PaneOp, ResizePane, SelectPane, SpawnRequest, SplitWindow, SwapWith,
};
use crate::options_::*;
use crate::window_::{window_pane_next_in_list, window_pane_prev_in_list};
use crate::cmd_::context::QuietError;
use crate::*;

/// The spawn context for `req` from the command of `item`, with
/// `flags`. The directory is in `cwd`, which must live until the spawn
/// is done. The argument vector is allocated as `args_to_vector`'s, free
/// it with `spawn_context_free`.
pub(crate) unsafe fn spawn_context_for(
    item: *mut cmdq_item,
    req: &SpawnRequest,
    cwd: &Option<CString>,
    flags: spawn_flags,
) -> spawn_context {
    unsafe {
        let mut sc: spawn_context = zeroed();
        sc.item = item;
        for arg in &req.argv {
            // Arguments come from C strings and hold no NUL.
            let arg = CString::new(arg.as_slice()).expect("argument with a NUL");
            cmd_append_argv(&raw mut sc.argc, &raw mut sc.argv, arg.as_ptr().cast());
        }
        let mut extra = Environ::new();
        for var in &req.environ {
            extra.put(var, EnvironFlags::empty());
        }
        sc.environ = Some(Box::new(extra));
        sc.idx = -1;
        sc.cwd = cwd.as_ref().map_or(null(), |c| c.as_ptr().cast());
        sc.flags = flags;
        sc
    }
}

/// The directory of `req` as `spawn_pane` takes it.
pub(crate) fn spawn_cwd(req: &SpawnRequest) -> Option<CString> {
    req.cwd
        .as_ref()
        .map(|c| CString::new(c.as_slice()).expect("directory with a NUL"))
}

/// Frees what `spawn_context_for` allocated.
pub(crate) unsafe fn spawn_context_free(sc: &mut spawn_context) {
    unsafe {
        if !sc.argv.is_null() {
            cmd_free_argv(sc.argc, sc.argv);
            sc.argv = null_mut();
            sc.argc = 0;
        }
    }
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
pub unsafe fn pane_op_apply(item: *mut cmdq_item, op: PaneOp) -> Result<Applied, Box<dyn std::error::Error>> {
    debug_assert!(!item.is_null(), "pane commands do not run detached");
    unsafe {
        match op {
            PaneOp::Split(split) => return split_window(item, split),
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
                    server_client::server_client_remove_pane((*wp).id);
                    layout_close_pane(wp);
                    window_remove_pane(w, wp);
                }
                server_redraw_window(w);
            }
            PaneOp::Rotate { winlink, down, zoom } => {
                let w = winlink_window(winlink);
                let current = cmdq_get_current(item);
                let wl = winlink;
                let mut wp: *mut window_pane;
                let lc: *mut layout_cell;
                let sx: u32;
                let sy: u32;
                let xoff: u32;
                let yoff: u32;

                window_push_zoom(w, false, zoom);

                if down {
                    wp = window_pane_ptr((*w).panes.back());
                    (*w).panes.remove(PaneId((*wp).id));
                    (*w).panes.push_front(PaneId((*wp).id));

                    lc = pane_layout_cell(wp);
                    xoff = (*wp).xoff;
                    yoff = (*wp).yoff;

                    sx = (*wp).sx;
                    sy = (*wp).sy;

                    for wp_ in window_panes(w) {
                        wp = wp_;
                        let wp2 = window_pane_next_in_list(wp);
                        if wp2.is_null() {
                            break;
                        }
                        pane_set_layout_cell(wp, pane_layout_cell(wp2));
                        if !pane_layout_cell(wp).is_null() {
                            (*pane_layout_cell(wp)).wp = pane_id_from_ptr(wp);
                        }
                        (*wp).xoff = (*wp2).xoff;
                        (*wp).yoff = (*wp2).yoff;
                        window_pane_resize(wp, (*wp2).sx, (*wp2).sy);
                    }
                    pane_set_layout_cell(wp, lc);
                    if !pane_layout_cell(wp).is_null() {
                        (*pane_layout_cell(wp)).wp = pane_id_from_ptr(wp);
                    }
                    (*wp).xoff = xoff;
                    (*wp).yoff = yoff;
                    window_pane_resize(wp, sx, sy);

                    wp = window_pane_prev_in_list(window_active_pane(w));
                    if wp.is_null() {
                        wp = window_pane_ptr((*w).panes.back());
                    }
                } else {
                    wp = window_pane_ptr((*w).panes.first());
                    (*w).panes.remove(PaneId((*wp).id));
                    (*w).panes.push_back(PaneId((*wp).id));

                    lc = pane_layout_cell(wp);
                    xoff = (*wp).xoff;
                    yoff = (*wp).yoff;
                    sx = (*wp).sx;
                    sy = (*wp).sy;
                    for wp_ in window_panes(w).collect::<Vec<_>>().into_iter().rev() {
                        wp = wp_;
                        let wp2 = window_pane_prev_in_list(wp);
                        if wp2.is_null() {
                            break;
                        }
                        pane_set_layout_cell(wp, pane_layout_cell(wp2));
                        if !pane_layout_cell(wp).is_null() {
                            (*pane_layout_cell(wp)).wp = pane_id_from_ptr(wp);
                        }
                        (*wp).xoff = (*wp2).xoff;
                        (*wp).yoff = (*wp2).yoff;
                        window_pane_resize(wp, (*wp2).sx, (*wp2).sy);
                    }
                    pane_set_layout_cell(wp, lc);
                    if !pane_layout_cell(wp).is_null() {
                        (*pane_layout_cell(wp)).wp = pane_id_from_ptr(wp);
                    }
                    (*wp).xoff = xoff;
                    (*wp).yoff = yoff;
                    window_pane_resize(wp, sx, sy);

                    wp = window_pane_next_in_list(window_active_pane(w));
                    if wp.is_null() {
                        wp = window_pane_ptr((*w).panes.first());
                    }
                }

                window_set_active_pane(w, wp, 1);
                cmd_find_from_winlink_pane(current, wl, wp, cmd_find_flags::empty());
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

                if window_push_zoom(dst_w, false, zoom) {
                    server_redraw_window(dst_w);
                }

                'out: {
                    if with == SwapWith::Next {
                        src_w = dst_w;
                        src_wp = window_pane_next_in_list(dst_wp);
                        if src_wp.is_null() {
                            src_wp = window_pane_ptr((*dst_w).panes.first());
                        }
                    } else if with == SwapWith::Previous {
                        src_w = dst_w;
                        src_wp = window_pane_prev_in_list(dst_wp);
                        if src_wp.is_null() {
                            src_wp = window_pane_ptr((*dst_w).panes.back());
                        }
                    }

                    if src_w != dst_w && window_push_zoom(src_w, false, zoom) {
                        server_redraw_window(src_w);
                    }

                    if src_wp == dst_wp {
                        break 'out;
                    }

                    crate::server_client::server_client_remove_pane((*src_wp).id);
                    crate::server_client::server_client_remove_pane((*dst_wp).id);

                    let mut tmp_wp = window_pane_prev_in_list(dst_wp);
                    (*dst_w).panes.remove(PaneId((*dst_wp).id));
                    (*src_w).panes.replace(PaneId((*src_wp).id), PaneId((*dst_wp).id));
                    if tmp_wp == src_wp {
                        tmp_wp = dst_wp;
                    }
                    if tmp_wp.is_null() {
                        (*dst_w).panes.push_front(PaneId((*src_wp).id));
                    } else {
                        (*dst_w).panes.insert_after(PaneId((*tmp_wp).id), PaneId((*src_wp).id));
                    }

                    // Capture each pane's layout_cell pointer before any field
                    // changes. src_lc lives in src_w.layout, dst_lc in dst_w.layout.
                    let src_lc = pane_layout_cell(src_wp);
                    let dst_lc = pane_layout_cell(dst_wp);
                    // Re-aim the cells' back-pointers at their new panes.
                    (*src_lc).wp = pane_id_from_ptr(dst_wp);
                    (*dst_lc).wp = pane_id_from_ptr(src_wp);

                    // Move panes to their new windows BEFORE writing the swapped
                    // layout_cell fields. This keeps the per-window-arena invariant
                    // intact at every point: after this pair of calls, src_wp lives
                    // in dst_w (whose arena owns dst_lc) and dst_wp lives in src_w
                    // (whose arena owns src_lc), so the layout_cell writes below
                    // immediately satisfy "pane.layout_cell lives in pane's window
                    // arena". Both setters touch only `wp.window`, never layout_cell,
                    // so the temporarily-stale layout_cell field is unobserved.
                    window_pane_set_window(src_wp, dst_w);
                    options_set_parent(&mut *(*src_wp).options, (*dst_w).options);
                    (*src_wp).flags |=
                        window_pane_flags::PANE_STYLECHANGED | window_pane_flags::PANE_THEMECHANGED;
                    window_pane_set_window(dst_wp, src_w);
                    options_set_parent(&mut *(*dst_wp).options, (*src_w).options);
                    (*dst_wp).flags |=
                        window_pane_flags::PANE_STYLECHANGED | window_pane_flags::PANE_THEMECHANGED;

                    // Now both panes are in their new windows, so write the swapped
                    // layout_cell fields. Each pane gets the layout_cell that lives
                    // in its current window's arena.
                    pane_set_layout_cell(src_wp, dst_lc);
                    pane_set_layout_cell(dst_wp, src_lc);

                    let sx = (*src_wp).sx;
                    let sy = (*src_wp).sy;
                    let xoff = (*src_wp).xoff;
                    let yoff = (*src_wp).yoff;
                    (*src_wp).xoff = (*dst_wp).xoff;
                    (*src_wp).yoff = (*dst_wp).yoff;
                    window_pane_resize(src_wp, (*dst_wp).sx, (*dst_wp).sy);
                    (*dst_wp).xoff = xoff;
                    (*dst_wp).yoff = yoff;
                    window_pane_resize(dst_wp, sx, sy);

                    if !detached {
                        if src_w != dst_w {
                            window_set_active_pane(src_w, dst_wp, 1);
                            window_set_active_pane(dst_w, src_wp, 1);
                        } else {
                            tmp_wp = dst_wp;
                            window_set_active_pane(src_w, tmp_wp, 1);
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
                // Check for no last pane found in case the other pane was
                // spawned without being visited (for example split-window -d).
                let mut lastwp = window_pane_ptr((*w).panes.last_active());
                if lastwp.is_null() && window_count_panes(&*w) == 2 {
                    lastwp = window_pane_prev_in_list(window_active_pane(w));
                    if lastwp.is_null() {
                        lastwp = window_pane_next_in_list(window_active_pane(w));
                    }
                }
                if lastwp.is_null() {
                    return Err("no last pane".into());
                }
                match input {
                    Some(on) => {
                        if on {
                            (*lastwp).flags &= !window_pane_flags::PANE_INPUTOFF;
                        } else {
                            (*lastwp).flags |= window_pane_flags::PANE_INPUTOFF;
                        }
                        server_redraw_window_borders(window_pane_window(lastwp));
                        server_status_window(window_pane_window(lastwp));
                    }
                    None => {
                        if window_push_zoom(w, false, zoom) {
                            server_redraw_window(w);
                        }
                        window_redraw_active_switch(w, lastwp);
                        if window_set_active_pane(w, lastwp, 1) != 0 {
                            cmd_find_from_winlink(current, wl, cmd_find_flags::empty());
                            select_pane_redraw(w);
                        }
                        if window_pop_zoom(w) {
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
                        (*changed).flags |= window_pane_flags::PANE_REDRAW
                            | window_pane_flags::PANE_STYLECHANGED
                            | window_pane_flags::PANE_THEMECHANGED;
                        server_redraw_window_borders(window_pane_window(changed));
                        server_status_window(window_pane_window(changed));
                    }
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
                (*wp).flags |= window_pane_flags::PANE_REDRAW;
            }
            PaneOp::ResizeByMouse => {
                let event = cmdq_get_event(item);
                let c = cmdq_get_client(item);
                let mut s = (*cmdq_get_target(item))
                    .s
                    .and_then(|id| session_from_id(id))
                    .unwrap_or(null_mut());
                if !(*event).m.valid || cmd_mouse_window(&(*event).m, &raw mut s).is_none() {
                    return Ok(Applied::Done);
                }
                if c.is_null() || client_get_session(c) != s {
                    return Ok(Applied::Done);
                }
                (*c).mouse.take_drag(MouseDrag::ResizePane, None);
                resize_pane_mouse_update(c, &raw mut (*event).m);
            }
            PaneOp::ToggleZoom { winlink, pane } => {
                let w = winlink_window(winlink);
                if (*w).flags.intersects(window_flag::ZOOMED) {
                    window_unzoom(w, 1);
                } else {
                    window_zoom(window_pane_ptr(Some(pane)));
                }
                server_redraw_window(w);
            }
            PaneOp::Resize(resize) => resize_pane(resize)?,
            PaneOp::Join(join) => join_pane(item, join)?,
            PaneOp::Break(op) => break_pane(item, op)?,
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
                spawn_context_free(&mut sc);
                if let Err(cause) = spawned {
                    return Err(format!("respawn pane failed: {cause}").into());
                }
                if let Some(wp) = pane_from_id(pane) {
                    (*wp).flags |= window_pane_flags::PANE_REDRAW;
                    server_redraw_window_borders(window_pane_window(wp));
                    server_status_window(window_pane_window(wp));
                }
            }
        }
    }
    Ok(Applied::Done)
}

/// select-pane without -l, -m or -M, in C's order (see [`SelectPane`]).
unsafe fn select_pane(item: *mut cmdq_item, select: SelectPane) -> Result<(), String> {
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
            (*wp).flags |= window_pane_flags::PANE_REDRAW
                | window_pane_flags::PANE_STYLECHANGED
                | window_pane_flags::PANE_THEMECHANGED;
        }
        if select.print_style {
            cmdq_print!(item, "{}", _s(options_get_string_(oo, "window-style")));
            return Ok(());
        }

        if let Some(direction) = select.direction {
            window_push_zoom(w, false, true);
            wp = match direction {
                Direction::Left => window_pane_find_left(wp),
                Direction::Right => window_pane_find_right(wp),
                Direction::Up => window_pane_find_up(wp),
                Direction::Down => window_pane_find_down(wp),
            };
            window_pop_zoom(w);
        }
        if wp.is_null() {
            return Ok(());
        }

        if let Some(on) = select.input {
            if on {
                (*wp).flags &= !window_pane_flags::PANE_INPUTOFF;
            } else {
                (*wp).flags |= window_pane_flags::PANE_INPUTOFF;
            }
            server_redraw_window_borders(window_pane_window(wp));
            server_status_window(window_pane_window(wp));
            return Ok(());
        }

        if let Some(template) = &select.title {
            // Arguments come from C strings and hold no NUL.
            let template = CString::new(template.as_slice()).expect("title with a NUL");
            let title = format_single_from_target(item, template.as_ptr().cast());
            if screen_set_title(&raw mut (*wp).term.base, title) != 0 {
                input_fire_pane_title_changed(wp, &cstr_to_string_lossy(title));
                server_redraw_window_borders(window_pane_window(wp));
                server_status_window(window_pane_window(wp));
            }
            free_(title);
            return Ok(());
        }

        if wp == window_active_pane(w) {
            return Ok(());
        }
        if window_push_zoom(w, false, select.zoom) {
            server_redraw_window(w);
        }
        window_redraw_active_switch(w, wp);
        if window_set_active_pane(w, wp, 1) != 0 {
            cmd_find_from_winlink_pane(current, wl, wp, cmd_find_flags::empty());
        }
        cmdq_insert_hook!(s, item, current, "after-select-pane");
        select_pane_redraw(w);
        if window_pop_zoom(w) {
            server_redraw_window(w);
        }
        Ok(())
    }
}

/// Redraws what a change of the active pane of `w` changes: a client
/// that shows `w` and is smaller than it all of it (the offset may
/// change), otherwise the borders, and the status lines of clients
/// whose session has `w`.
unsafe fn select_pane_redraw(w: *mut window) {
    unsafe {
        for c in clients_iter() {
            if client_get_session(c).is_null() || ((*c).flags.intersects(client_flag::CONTROL)) {
                continue;
            }
            if winlink_window((*client_get_session(c)).curw_id()) == w && tty_window_bigger(c) {
                server_redraw_client(c);
            } else {
                if winlink_window((*client_get_session(c)).curw_id()) == w {
                    (*c).flags |= client_flag::REDRAWBORDERS;
                }
                if session_has(client_get_session(c), &*w) {
                    (*c).flags |= client_flag::REDRAWSTATUS;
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
        server_unzoom_window(w);

        // A zoomed window was unzoomed, which may have replaced the
        // pane's cell.
        let lc = (*wp).layout_cell;

        if let Some(width) = &resize.width {
            x = size_percentage(width, (*w).sx).map_err(|cause| format!("width {cause}"))?;
            layout_resize_pane_to(wp, layout_type::LAYOUT_LEFTRIGHT, x as u32);
        }
        if let Some(height) = &resize.height {
            y = size_percentage(height, (*w).sy).map_err(|cause| format!("height {cause}"))?;

            let status: i32 = options_get_number___(&*(*w).options, "pane-border-status");
            match pane_status::try_from(status) {
                Ok(pane_status::PANE_STATUS_TOP) => {
                    if y != i32::MAX && (*wp).yoff == 1 {
                        y += 1;
                    }
                }
                Ok(pane_status::PANE_STATUS_BOTTOM) => {
                    if y != i32::MAX && (*wp).yoff + (*wp).sy == (*w).sy - 1 {
                        y += 1;
                    }
                }
                Ok(pane_status::PANE_STATUS_OFF) | Err(_) => (),
            }
            layout_resize_pane_to(wp, layout_type::LAYOUT_TOPBOTTOM, y as u32);
        }

        // Each direction given moves the pane's edge, in C's order U, D,
        // L, R (3.8).
        for (direction, value) in &resize.edges {
            // Arguments come from C strings and hold no NUL.
            let value = CString::new(value.as_slice()).expect("adjustment with a NUL");
            let mut adjust = match strtonum(value.as_ptr().cast(), i32::MIN, i32::MAX) {
                Ok(n) => n,
                Err(errstr) => return Err(format!("adjustment {}", errstr.to_string_lossy())),
            };
            let type_ = match direction {
                Direction::Left | Direction::Right => layout_type::LAYOUT_LEFTRIGHT,
                Direction::Up | Direction::Down => layout_type::LAYOUT_TOPBOTTOM,
            };
            if matches!(direction, Direction::Left | Direction::Up) {
                // C negates an int: INT_MIN stays INT_MIN.
                adjust = adjust.wrapping_neg();
            }
            layout_resize_pane(wp, type_, adjust, 1);
        }

        if lc.and_then(|id| (*w).layout.get(id)).is_some_and(|cell| cell.parent.is_some()) {
            layout_fix_offsets(&*w);
        }
        layout_fix_panes(&*w, null_mut());
        events_fire_window("window-layout-changed", w);
        server_redraw_window(w);
        Ok(())
    }
}

/// A size of resize-pane -x or -y: cells, or a percentage of `whole`,
/// up to 10000.
fn size_percentage(value: &[u8], whole: u32) -> Result<i32, String> {
    // Arguments come from C strings and hold no NUL.
    let value = CString::new(value).expect("size with a NUL");
    // SAFETY: the pointer is to a NUL terminated string that lives for
    // the call.
    let size = unsafe { args_string_percentage(value.as_ptr().cast(), 0, PANE_MAXIMUM as i64, whole as i64) };
    // The size is at most PANE_MAXIMUM.
    size.map(|v| v as i32)
}

/// The drag update of resize-pane -M: moves the borders under the
/// mouse with it.
pub(crate) unsafe fn resize_pane_mouse_update(c: *mut client, m: *mut mouse_event) {
    unsafe {
        let mut y: u32;
        let mut ly: u32;

        const OFFSETS: [[c_int; 2]; 5] = [[0, 0], [0, 1], [1, 0], [0, -1], [-1, 0]];
        let mut ncells: u32 = 0;
        let mut cells: [*mut layout_cell; OFFSETS.len()] = zeroed();
        let mut resizes: u32 = 0;

        let Some(wl) = cmd_mouse_window(&*m, null_mut()) else {
            (*c).mouse.drag_update = None;
            return;
        };
        let w: *mut window = winlink_window(wl);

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
            let mut lc = layout_search_by_border(w, 
                window_layout_root(w),
                (lx as i32 + offset[0]).max(0) as u32,
                (ly as i32 + offset[1]).max(0) as u32,
            );
            if lc.is_null() {
                continue;
            }

            for j in 0..ncells {
                if cells[j as usize] == lc {
                    lc = null_mut();
                    break;
                }
            }
            if lc.is_null() {
                continue;
            }

            cells[ncells as usize] = lc;
            ncells += 1;
        }
        if ncells == 0 {
            return;
        }

        for i in 0..ncells {
            let type_ = (*lc_parent(w, cells[i as usize])).type_;
            if y != ly && type_ == layout_type::LAYOUT_TOPBOTTOM {
                layout_resize_layout(w, cells[i as usize], type_, y as i32 - ly as i32, 0);
                resizes += 1;
            } else if x != lx && type_ == layout_type::LAYOUT_LEFTRIGHT {
                layout_resize_layout(w, cells[i as usize], type_, x as i32 - lx as i32, 0);
                resizes += 1;
            }
        }
        if resizes != 0 {
            server_redraw_window(w);
        }
    }
}

/// join-pane and move-pane (see [`JoinPane`]), in C's order: both
/// windows are unzoomed before the checks.
unsafe fn join_pane(item: *mut cmdq_item, join: JoinPane) -> Result<(), String> {
    unsafe {
        let current = cmdq_get_current(item);

        let dst_s = join.session.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let dst_wl = Some(join.target);
        let dst_wp = window_pane_ptr(Some(join.target_pane));
        let dst_w = winlink_window(dst_wl);
        let dst_idx = winlink_of(dst_wl).idx;
        server_unzoom_window(dst_w);

        let src_wl = Some(join.source);
        let src_wp = window_pane_ptr(Some(join.source_pane));
        let src_w = winlink_window(src_wl);
        server_unzoom_window(src_w);

        if src_wp == dst_wp {
            return Err("source and target panes must be different".into());
        }

        let type_ = if join.horizontal {
            layout_type::LAYOUT_LEFTRIGHT
        } else {
            layout_type::LAYOUT_TOPBOTTOM
        };
        let mut flags: spawn_flags = spawn_flags::empty();
        if join.before {
            flags |= SPAWN_BEFORE;
        }
        if join.full {
            flags |= SPAWN_FULLSIZE;
        }

        let lc = layout_get_tiled_cell(item, join.size.as_ref(), dst_w, dst_wp, type_, flags)
            .map_err(|cause| format!("size or position {cause}"))?
            .as_ptr();

        layout_close_pane(src_wp);

        crate::server_client::server_client_remove_pane((*src_wp).id);
        // Moving a pane within its own window does not lose it, so the
        // active pane stays as it is.
        if src_w != dst_w {
            window_lost_pane(src_w, src_wp);
        }
        (*src_w).panes.remove(PaneId((*src_wp).id));

        window_pane_set_window(src_wp, dst_w);
        options_set_parent(&mut *(*src_wp).options, (*dst_w).options);
        (*src_wp).flags |=
            window_pane_flags::PANE_STYLECHANGED | window_pane_flags::PANE_THEMECHANGED;
        if flags.intersects(SPAWN_BEFORE) {
            (*dst_w).panes.insert_before(PaneId((*dst_wp).id), PaneId((*src_wp).id));
        } else {
            (*dst_w).panes.insert_after(PaneId((*dst_wp).id), PaneId((*src_wp).id));
        }
        layout_assign_pane(lc, src_wp, 0);
        colour_palette_from_option(Some(&mut (*src_wp).term.palette), (*src_wp).options);

        recalculate_sizes();

        redraw_invalidate_scene(&*src_w);
        redraw_invalidate_scene(&*dst_w);
        server_redraw_window(src_w);
        server_redraw_window(dst_w);

        if !join.detached {
            window_set_active_pane(dst_w, src_wp, 1);
            session_select(dst_s, dst_idx);
            cmd_find_from_session(current, dst_s, cmd_find_flags::empty());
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

/// break-pane (see [`BreakPane`]), in C's order.
unsafe fn break_pane(item: *mut cmdq_item, op: BreakPane) -> Result<(), Box<dyn std::error::Error>> {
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
            return Ok(());
        }
        if idx != -1 && winlink_find_by_index((*dst_s).sid(), idx).is_some() {
            return Err(format!("index in use: {idx}").into());
        }

        // 3.8 takes the pane out of the list first, and window_lost_pane
        // then finds its neighbours through the links the removed pane
        // keeps. Here it looks while the pane is still in the list,
        // which finds the same panes. Looking after crashed the server
        // when the pane was active and the window had no last pane.
        crate::server_client::server_client_remove_pane((*wp).id);
        window_lost_pane(w, wp);
        (*w).panes.remove(PaneId((*wp).id));
        layout_close_pane(wp);

        let new_w = window_create((*w).sx, (*w).sy, (*w).xpixel, (*w).ypixel);
        window_pane_set_window(wp, new_w);
        w = new_w;

        options_set_parent(&mut *(*wp).options, (*w).options);
        (*wp).flags |= window_pane_flags::PANE_STYLECHANGED | window_pane_flags::PANE_THEMECHANGED;
        (*w).panes.push_front(PaneId((*wp).id));
        window_set_active_pane_field(w, wp);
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
        (*wp).flags |= window_pane_flags::PANE_CHANGED;
        colour_palette_from_option(Some(&mut (*wp).term.palette), (*wp).options);

        if idx == -1 {
            idx = -1 - options_get_number___::<i32>(&*(*dst_s).options, "base-index");
        }
        let wl = winlink_of(Some(session_attach(dst_s, w, idx)?));
        events_fire_window("window-created", w);
        window_fire_pane_moved(wp, old_w, old_idx, w, wl.idx);
        if !op.detached {
            session_select(dst_s, wl.idx);
            cmd_find_from_session(current, dst_s, cmd_find_flags::empty());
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
    item: *mut cmdq_item,
    filter: Option<&CString>,
    s: *mut session,
    wl: Option<WinlinkId>,
    wp: *mut window_pane,
) -> bool {
    let Some(filter) = filter else {
        return true;
    };
    unsafe {
        let ft = format_create(cmdq_get_client(item), item, FORMAT_NONE, format_flags::empty());
        format_defaults(ft, null_mut(), NonNull::new(s), wl, NonNull::new(wp));
        let expanded = format_expand(ft, filter.as_ptr().cast());
        let flag = format_true(expanded);
        free_(expanded);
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
    item: *mut cmdq_item,
    template: Option<&[u8]>,
    tc: *mut client,
    s: *mut session,
    wl: Option<WinlinkId>,
    wp: *mut window_pane,
) {
    unsafe {
        // Arguments come from C strings and hold no NUL.
        let template = CString::new(template.unwrap_or(CREATED_TEMPLATE)).expect("format with a NUL");
        let cp = format_single_bytes(item, template.as_ptr().cast(), tc, s, wl, wp);
        cmdq_print_bytes(item, CStr::from_ptr(cp.cast()).to_bytes());
        free_(cp);
    }
}

/// split-window (see [`SplitWindow`]), in C's order: the cell, the
/// spawn, the client's input into an empty pane, the current pane, the
/// redraw, -P's print and the after-split-window hook for the new pane.
/// The item waits when the input is read.
unsafe fn split_window(item: *mut cmdq_item, split: SplitWindow) -> Result<Applied, Box<dyn std::error::Error>> {
    unsafe {
        let current = cmdq_get_current(item);
        let tc = split.client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let s = split.session.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl = Some(split.winlink);
        let w = winlink_window(wl);
        let wp = window_pane_ptr(Some(split.pane));

        let type_ = if split.horizontal {
            layout_type::LAYOUT_LEFTRIGHT
        } else {
            layout_type::LAYOUT_TOPBOTTOM
        };
        let mut input = split.input;
        let mut flags = spawn_flags::empty();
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

        let lc = layout_get_tiled_cell(item, split.size.as_ref(), w, wp, type_, flags)?.as_ptr();

        let cwd = spawn_cwd(&split.spawn);
        if split.detached {
            flags |= SPAWN_DETACHED;
        }
        let mut sc = spawn_context_for(item, &split.spawn, &cwd, flags);
        sc.s = split.session;
        sc.wl = wl;
        sc.wp0 = Some(split.pane);
        sc.lc = lc;
        let spawned = spawn_pane(&raw mut sc);
        spawn_context_free(&mut sc);
        let new_wp = match spawned {
            Ok(wp) => wp.as_ptr(),
            Err(cause) => return Err(format!("create pane failed: {cause}").into()),
        };
        if input {
            match window_pane_start_input(new_wp, item) {
                Err(cause) => {
                    server_client::server_client_remove_pane((*new_wp).id);
                    layout_close_pane(new_wp);
                    window_remove_pane(window_pane_window(wp), new_wp);
                    return Err(cause.into());
                }
                Ok(1) => input = false,
                Ok(_) => (),
            }
        }
        if !split.detached {
            cmd_find_from_winlink_pane(current, wl, new_wp, cmd_find_flags::empty());
        }
        window_pop_zoom(window_pane_window(wp));
        server_redraw_window(window_pane_window(wp));
        server_status_session(s);

        if let Some(template) = &split.print {
            print_created(item, template.as_deref(), tc, s, wl, new_wp);
        }

        let mut fs: cmd_find_state = zeroed();
        cmd_find_from_winlink_pane(&raw mut fs, wl, new_wp, cmd_find_flags::empty());
        cmdq_insert_hook!(s, item, &raw mut fs, "after-split-window");

        Ok(if input { Applied::Wait } else { Applied::Done })
    }
}
