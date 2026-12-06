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
//! Carries out the session commands' [`SessionOp`] values: the adapter
//! between the converted commands and the C-shaped session, client and
//! spawn code.

use crate::cmd_::session_op::SessionOp;
use crate::*;

/// Carries out `op` for the queue item `item`. An error is the
/// command's error, printed by the caller, or a
/// [`QuietError`](crate::cmd_::context::QuietError) where C fails
/// without a message.
///
/// # Safety
///
/// `item` is the live item of the command that recorded `op`.
pub unsafe fn session_op_apply(item: *mut cmdq_item, op: SessionOp) -> Result<(), Box<dyn std::error::Error>> {
    debug_assert!(!item.is_null(), "session commands do not run detached");
    // A session destroyed earlier in the command list stays in the
    // registry until the end of the loop's turn, so each op looks for a
    // live one.
    unsafe {
        match op {
            SessionOp::Rename { session, name } => rename_session(session, name)?,
            SessionOp::Kill(session) => {
                if let Some(s) = session_from_id(session).filter(|&s| session_alive(s)) {
                    server_destroy_session(s);
                    session_destroy(s, 1, c!("cmd_kill_session_exec"));
                }
            }
            SessionOp::KillOthers { keep } => {
                // Destroyed sessions stay in the registry until the end
                // of the loop's turn, so the pointers stay valid.
                for s in sessions_iter() {
                    if (*s).sid() != keep && session_alive(s) {
                        server_destroy_session(s);
                        session_destroy(s, 1, c!("cmd_kill_session_exec"));
                    }
                }
            }
            SessionOp::ClearAlerts(session) => {
                if let Some(s) = session_from_id(session).filter(|&s| session_alive(s)) {
                    for wl in (*s).windows() {
                        (*winlink_window(wl)).flags &= !WINDOW_ALERTFLAGS;
                        winlink_remove_flags(wl.id, WINLINK_ALERTFLAGS);
                    }
                    server_redraw_session(s);
                }
            }
        }
    }
    Ok(())
}

/// rename-session after the name was checked: fails when another session
/// has the name, then renames, redraws the status lines and fires
/// session-renamed with the old and new names.
unsafe fn rename_session(session: SessionId, name: String) -> Result<(), String> {
    unsafe {
        let Some(s) = session_from_id(session).filter(|&s| session_alive(s)) else {
            return Ok(());
        };
        if name == (*s).name {
            return Ok(());
        }
        if !session_find(&name).is_null() {
            return Err(format!("duplicate session: {name}"));
        }

        let mut payload = crate::events::payload_for_session(s);
        payload.set_string("old_name", &*(*s).name);
        payload.set_string("new_name", &*name);

        (*(&raw mut SESSIONS)).remove(&*(*s).name);
        (*s).name = name.clone().into();
        (*(&raw mut SESSIONS)).insert(name, s);
        // The payload was built before the rename, its session item has
        // to carry the new name.
        payload.set("session", crate::events::payload_session(s));

        server_status_session(s);
        crate::events::events_fire("session-renamed", payload, std::ptr::null_mut());
    }
    Ok(())
}
