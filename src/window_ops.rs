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
//! between the converted commands and the C-shaped session, winlink,
//! window, layout and spawn code.

use std::ffi::CString;

use crate::cmd_::window_op::WindowOp;
use crate::options_::*;
use crate::pane_ops::{spawn_context_for, spawn_context_free, spawn_cwd};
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
            } => {
                let cwd = spawn_cwd(&spawn);
                let mut flags = SPAWN_RESPAWN;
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
