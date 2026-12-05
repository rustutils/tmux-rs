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

use crate::cmd_::pane_op::{PaneOp, SpawnRequest};
use crate::window_::{window_pane_next_in_list, window_pane_prev_in_list};
use crate::*;

/// The spawn context for `req` from the command of `item`, with
/// `flags`. The directory is in `cwd`, which must live until the spawn
/// is done. The argument vector is allocated as `args_to_vector`'s, free
/// it with `spawn_context_free`.
unsafe fn spawn_context_for(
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
fn spawn_cwd(req: &SpawnRequest) -> Option<CString> {
    req.cwd
        .as_ref()
        .map(|c| CString::new(c.as_slice()).expect("directory with a NUL"))
}

/// Frees what `spawn_context_for` allocated.
unsafe fn spawn_context_free(sc: &mut spawn_context) {
    unsafe {
        if !sc.argv.is_null() {
            cmd_free_argv(sc.argc, sc.argv);
            sc.argv = null_mut();
            sc.argc = 0;
        }
    }
}

/// Carries out `op` for the queue item `item`. An error is the
/// command's error, printed by the caller.
///
/// # Safety
///
/// `item` is the live item of the command that recorded `op`.
pub unsafe fn pane_op_apply(item: *mut cmdq_item, op: PaneOp) -> Result<(), String> {
    debug_assert!(!item.is_null(), "pane commands do not run detached");
    unsafe {
        match op {
            PaneOp::Kill(pane) => {
                if let Some(wp) = pane_from_id(pane) {
                    server_kill_pane(wp);
                }
            }
            PaneOp::KillOthers { window, keep } => {
                let Some(w) = window_from_id(window) else {
                    return Ok(());
                };
                server_unzoom_window(w);
                // window_panes copies the IDs: panes are removed as it goes.
                for wp in window_panes(w) {
                    if (*wp).id == keep.0 {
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
            PaneOp::Respawn {
                session,
                winlink,
                pane,
                spawn,
                kill,
            } => {
                let cwd = spawn_cwd(&spawn);
                let mut flags = SPAWN_RESPAWN;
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
                    return Err(format!("respawn pane failed: {cause}"));
                }
                if let Some(wp) = pane_from_id(pane) {
                    (*wp).flags |= window_pane_flags::PANE_REDRAW;
                    server_redraw_window_borders(window_pane_window(wp));
                    server_status_window(window_pane_window(wp));
                }
            }
        }
    }
    Ok(())
}
