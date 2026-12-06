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
//! Carries out the window commands' [`WindowOp`] values: the adapter
//! between the commands and the C-shaped session, winlink,
//! window, layout and spawn code.

use std::ffi::CString;

use crate::cmd_::context::QuietError;
use crate::cmd_::window_op::{Edge, Fit, LayoutChoice, LinkWindow, NewWindow, ResizeWindow, Step, WindowOp};
use crate::options_::*;
use crate::pane_ops::{filter_true, print_created, spawn_context_for, spawn_context_free, spawn_cwd};
use crate::*;

/// Carries out `op` for the queue item `item`. An error is the
/// command's error, printed by the caller, or a
/// [`QuietError`](crate::cmd_::context::QuietError) where C fails
/// without a message.
///
/// # Safety
///
/// `item` is the live item of the command that recorded `op`.
pub unsafe fn window_op_apply(item: *mut cmdq_item, op: WindowOp) -> Result<(), Box<dyn std::error::Error>> {
    debug_assert!(!item.is_null(), "window commands do not run detached");
    unsafe {
        match op {
            WindowOp::Rename { window, name } => {
                let Some(w) = window_from_id(window) else {
                    return Ok(());
                };
                // Names come from C strings and hold no NUL.
                let name = CString::new(name).expect("name with a NUL");
                window_set_name(w, name.as_ptr().cast(), false);
                options_set_number((*w).options, "automatic-rename", 0);
                server_redraw_window_borders(w);
                server_status_window(w);
            }
            WindowOp::Swap {
                source_session,
                source,
                target_session,
                target,
                detached,
            } => swap_window(source_session, source, target_session, target, detached)?,
            WindowOp::Respawn {
                session,
                winlink,
                client,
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
                sc.wl = Some(winlink);
                sc.tc = client;
                let spawned = spawn_window(&raw mut sc);
                spawn_context_free(&mut sc);
                if let Err(cause) = spawned {
                    return Err(format!("respawn window failed: {cause}").into());
                }
                server_redraw_window(winlink_window(winlink));
            }
            WindowOp::Step { session, step } => select_window(item, session, None, Some(step))?,
            WindowOp::Select {
                session,
                winlink,
                toggle,
            } => select_window(item, session, Some((winlink, toggle)), None)?,
            WindowOp::Kill(window) => {
                if let Some(w) = window_from_id(window) {
                    server_kill_window(w, 1);
                }
            }
            WindowOp::KillOthers { session, keep, filter } => {
                if let (Some(s), Some(w)) = (session_from_id(session), window_from_id(keep)) {
                    // Filters come from C strings and hold no NUL.
                    let filter = filter.map(|f| CString::new(f).expect("filter with a NUL"));
                    kill_other_windows(item, s, w, filter.as_ref());
                }
            }
            WindowOp::Unlink {
                session,
                winlink,
                force,
            } => {
                let Some(s) = session_from_id(session) else {
                    return Ok(());
                };
                if !force && !session_is_linked(s, &*winlink_window(winlink)) {
                    return Err("window only linked to one session".into());
                }
                server_unlink_window(s, winlink);
                recalculate_sizes();
            }
            WindowOp::Link(link) => link_window(link)?,
            WindowOp::Resize(resize) => resize_window(resize),
            WindowOp::New(new) => new_window(item, new)?,
            WindowOp::Layout { window, pane, choice } => select_layout(window, pane, choice)?,
            WindowOp::Renumber(session) => {
                if let Some(s) = session_from_id(session) {
                    session_renumber_windows(s);
                    recalculate_sizes();
                    server_status_session(s);
                }
            }
        }
        Ok(())
    }
}

/// swap-window as C does it, from the group check on.
unsafe fn swap_window(
    source_session: SessionId,
    source: WinlinkId,
    target_session: SessionId,
    target: WinlinkId,
    detached: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    unsafe {
        let (Some(src), Some(dst)) = (session_from_id(source_session), session_from_id(target_session)) else {
            return Ok(());
        };
        let wl_src = winlink_of(Some(source));
        let wl_dst = winlink_of(Some(target));

        let sg_src = session_group_contains(src);
        let sg_dst = session_group_contains(dst);
        if src != dst && sg_src.is_some() && sg_src == sg_dst {
            return Err("can't move window, sessions are grouped".into());
        }

        if wl_dst.window == wl_src.window {
            return Ok(());
        }

        winlink_swap_windows(wl_src.id, wl_dst.id);

        // The marked pane moves with its window.
        if MARKED_PANE.wl == Some(wl_src.id) {
            MARKED_PANE.wl = Some(wl_dst.id);
        }
        if detached {
            session_select(dst, wl_dst.idx);
            if src != dst {
                session_select(src, wl_src.idx);
            }
        }
        session_group_synchronize_from(src);
        server_redraw_session_group(src);
        if src != dst {
            session_group_synchronize_from(dst);
            server_redraw_session_group(dst);
        }
        recalculate_sizes();
        Ok(())
    }
}

/// select-window, next-window, previous-window and last-window as C
/// does them: a `step`, or else the `target` winlink with whether -T was
/// given.
unsafe fn select_window(
    item: *mut cmdq_item,
    session: SessionId,
    target: Option<(WinlinkId, bool)>,
    step: Option<Step>,
) -> Result<(), Box<dyn std::error::Error>> {
    unsafe {
        let Some(s) = session_from_id(session) else {
            return Ok(());
        };
        let c = cmdq_get_client(item);
        let current = cmdq_get_current(item);

        if let Some(step) = step {
            match step {
                Step::Next { alert } => {
                    if session_next(s, alert) != 0 {
                        return Err("no next window".into());
                    }
                }
                Step::Previous { alert } => {
                    if session_previous(s, alert) != 0 {
                        return Err("no previous window".into());
                    }
                }
                Step::Last => {
                    if session_last(s) != 0 {
                        return Err("no last window".into());
                    }
                }
            }
            cmd_find_from_session(current, s, cmd_find_flags::empty());
            server_redraw_session(s);
            cmdq_insert_hook!(s, item, current, "after-select-window");
        } else if let Some((wl, toggle)) = target {
            // With -T on the current window, go to the last window.
            if toggle && Some(wl) == (*s).curw_id() {
                if session_last(s) != 0 {
                    return Err("no last window".into());
                }
                if (*current).s == Some(session) {
                    cmd_find_from_session(current, s, cmd_find_flags::empty());
                }
                server_redraw_session(s);
            } else if session_select(s, winlink_of(Some(wl)).idx) == 0 {
                cmd_find_from_session(current, s, cmd_find_flags::empty());
                server_redraw_session(s);
            }
            cmdq_insert_hook!(s, item, current, "after-select-window");
        }
        if !c.is_null() && !client_get_session(c).is_null() {
            (*winlink_window((*s).curw_id())).latest = client_to_id(c);
        }
        recalculate_sizes();
        Ok(())
    }
}

/// kill-window -a: kills every window of `s` but `w` that `filter` is
/// true for, then `w` if `s` has it more than once and the filter is
/// true for one of its winlinks.
unsafe fn kill_other_windows(item: *mut cmdq_item, s: *mut session, w: *mut window, filter: Option<&CString>) {
    unsafe {
        if winlink_count((*s).sid()) <= 1 {
            return;
        }

        // Kill one window at a time and look again: a kill can change the
        // session's winlinks (in a group they are made again, so the
        // target winlink may be gone after the first kill, 3.8 reads it
        // after it was freed). Compare windows, not winlinks.
        while let Some(other) = (*s)
            .windows()
            .into_iter()
            .find(|wl| winlink_window(*wl) != w && filter_true(item, filter, s, Some(wl.id), null_mut()))
        {
            server_kill_window(winlink_window(other), 0);
        }

        // If the current window appears in the session more than once,
        // kill it as well if the filter is true for one of its winlinks.
        let mut found = 0;
        let mut kill_current = false;
        for wl in (*s).windows() {
            if winlink_window(wl) == w {
                found += 1;
                if filter_true(item, filter, s, Some(wl.id), null_mut()) {
                    kill_current = true;
                }
            }
        }
        if kill_current && found > 1 {
            server_kill_window(w, 0);
        }

        server_renumber_all();
    }
}

/// move-window and link-window as C does them, from making room on.
unsafe fn link_window(link: LinkWindow) -> Result<(), Box<dyn std::error::Error>> {
    unsafe {
        let (Some(src), Some(dst)) = (session_from_id(link.source_session), session_from_id(link.target_session))
        else {
            return Ok(());
        };
        let mut idx = link.index;
        if link.after || link.before {
            let wl = link.target.or_else(|| (*dst).curw_id());
            idx = winlink_shuffle_up(dst, wl, link.before);
            if idx == -1 {
                return Err(QuietError.into());
            }
        }

        server_link_window(src, winlink_of(Some(link.source)), dst, idx, link.kill, !link.detached)?;
        if link.unlink_source {
            server_unlink_window(src, link.source);
        }

        // Renumber the winlinks in the src session only, the destination
        // session already has the correct winlink id to us, either
        // automatically or specified by -s.
        if link.renumber_source && options_get_number___::<i64>(&*(*src).options, "renumber-windows") != 0 {
            session_renumber_windows(src);
        }

        recalculate_sizes();
        Ok(())
    }
}

/// resize-window as C does it, once the arguments are read.
unsafe fn resize_window(resize: ResizeWindow) {
    unsafe {
        let (Some(s), Some(w)) = (session_from_id(resize.session), window_from_id(resize.window)) else {
            return;
        };
        let mut sx = resize.width.unwrap_or((*w).state.sx);
        let mut sy = resize.height.unwrap_or((*w).state.sy);
        let mut xpixel = 0u32;
        let mut ypixel = 0u32;

        match resize.edge {
            Some(Edge::Left(adjust)) => {
                if sx >= adjust {
                    sx -= adjust;
                }
            }
            Some(Edge::Right(adjust)) => sx += adjust,
            Some(Edge::Up(adjust)) => {
                if sy >= adjust {
                    sy -= adjust;
                }
            }
            Some(Edge::Down(adjust)) => sy += adjust,
            None => (),
        }

        if let Some(fit) = resize.fit {
            let size = match fit {
                Fit::Largest => window_size_option::WINDOW_SIZE_LARGEST,
                Fit::Smallest => window_size_option::WINDOW_SIZE_SMALLEST,
            };
            default_window_size(
                null_mut(),
                s,
                w,
                &raw mut sx,
                &raw mut sy,
                &raw mut xpixel,
                &raw mut ypixel,
                Some(size),
            );
        }

        options_set_number((*w).options, "window-size", window_size_option::WINDOW_SIZE_MANUAL as i64);
        (*w).state.manual_sx = sx;
        (*w).state.manual_sy = sy;
        recalculate_size(w, 1);
    }
}

/// select-layout as C does it, from the unzoom on.
unsafe fn select_layout(
    window: WindowId,
    pane: Option<PaneId>,
    choice: LayoutChoice,
) -> Result<(), Box<dyn std::error::Error>> {
    unsafe {
        let Some(w) = window_from_id(window) else {
            return Ok(());
        };
        server_unzoom_window(w);

        let oldlayout = (*w).state.old_layout.take();
        (*w).state.old_layout = layout_dump(&*w, (*w).state.layout.root()).and_then(|s| CString::new(s).ok());

        match choice {
            LayoutChoice::Next => {
                layout_set_next(w);
            }
            LayoutChoice::Previous => {
                layout_set_previous(w);
            }
            LayoutChoice::Spread => {
                if let Some(wp) = pane.and_then(|id| pane_from_id(id)) {
                    layout_spread_out(wp);
                }
            }
            LayoutChoice::Named { name, undo } => {
                let name = match name {
                    Some(name) => Some(CString::new(name).expect("layout with a NUL")),
                    None if undo => oldlayout.clone(),
                    None => None,
                };
                let mut chosen = false;
                if !undo {
                    let layout = match &name {
                        None => (*w).state.lastlayout,
                        Some(name) => layout_set_lookup(name.as_bytes()),
                    };
                    if layout != -1 {
                        layout_set_select(w, layout as u32);
                        chosen = true;
                    }
                }
                if !chosen {
                    let Some(name) = name else {
                        // Nothing to do: no layout kept for -o.
                        return Ok(());
                    };
                    if let Err(cause) = layout_parse(w, name.as_bytes()) {
                        (*w).state.old_layout = oldlayout;
                        return Err(format!("{}: {}", cause, name.to_string_lossy()).into());
                    }
                }
            }
        }

        recalculate_sizes();
        server_redraw_window(w);
        events_fire_window("window-layout-changed", w);
        Ok(())
    }
}

/// new-window as C does it, from -S on (the name was checked by the
/// command).
unsafe fn new_window(item: *mut cmdq_item, new: NewWindow) -> Result<(), Box<dyn std::error::Error>> {
    unsafe {
        let Some(s) = session_from_id(new.session) else {
            return Ok(());
        };
        let c = new.client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let tc = new.target_client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let current = cmdq_get_current(item);
        // A clean name has no NUL.
        let wname = new.name.map(|name| CString::new(name).expect("name with a NUL"));

        // With -S, select an existing window instead of creating one: the
        // window -t names if there is one there, otherwise the only window
        // named -n. 3.8 expands the cleaned name again to compare it.
        let mut existing: Option<WinlinkId> = None;
        if new.select_existing && new.index != -1 {
            existing = winlink_find_by_index((*s).sid(), new.index).map(|wl| wl.id);
        } else if new.select_existing
            && let Some(wname) = wname.as_ref()
        {
            let expanded = format_single_bytes(item, wname.as_ptr().cast(), c, s, None, null_mut());
            let expanded_bytes = CStr::from_ptr(expanded.cast()).to_bytes().to_vec();
            free_(expanded);
            for wl in (*s).windows() {
                if (*winlink_window(wl)).name.as_deref().map(str::as_bytes) != Some(expanded_bytes.as_slice()) {
                    continue;
                }
                if existing.is_none() {
                    existing = Some(wl.id);
                    continue;
                }
                return Err(format!("multiple windows named {}", wname.to_string_lossy()).into());
            }
        }

        // Found an existing window to select instead of creating one.
        if existing.is_some() {
            if new.detached {
                return Ok(());
            }
            if session_set_current(s, existing) == 0 {
                server_redraw_session(s);
            }
            if !c.is_null() && !client_get_session(c).is_null() {
                (*winlink_window((*s).curw_id())).latest = client_to_id(c);
            }
            recalculate_sizes();
            return Ok(());
        }

        let mut idx = new.index;
        if new.after || new.before {
            idx = winlink_shuffle_up(s, new.target, new.before);
            if idx == -1 {
                idx = new.index;
            }
        }

        let cwd = spawn_cwd(&new.spawn);
        let mut flags = spawn_flags::empty();
        if new.empty {
            flags |= SPAWN_EMPTY;
        }
        if new.detached {
            flags |= SPAWN_DETACHED;
        }
        if new.kill {
            flags |= SPAWN_KILL;
        }
        let mut sc = spawn_context_for(item, &new.spawn, &cwd, flags);
        sc.s = Some(new.session);
        sc.tc = new.target_client;
        sc.name = wname.as_ref().map_or(null(), |n| n.as_ptr().cast());
        sc.idx = idx;
        let spawned = spawn_window(&raw mut sc);
        spawn_context_free(&mut sc);
        let new_wl = match spawned {
            Ok(wl) => winlink_of(Some(wl)),
            Err(cause) => return Err(format!("create window failed: {cause}").into()),
        };

        if !new.detached || Some(new_wl.id) == (*s).curw_id() {
            cmd_find_from_winlink(current, new_wl, cmd_find_flags::empty());
            server_redraw_session_group(s);
        } else {
            server_status_session_group(s);
        }

        if let Some(template) = &new.print {
            print_created(
                item,
                template.as_deref(),
                tc,
                s,
                Some(new_wl.id),
                window_active_pane(winlink_window(new_wl)),
            );
        }

        let mut fs: cmd_find_state = zeroed();
        cmd_find_from_winlink(&raw mut fs, new_wl, cmd_find_flags::empty());
        cmdq_insert_hook!(s, item, &raw mut fs, "after-new-window");
        Ok(())
    }
}
