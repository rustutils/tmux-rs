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

use crate::cmd_::session_op::{Attach, Others, SessionOp, SwitchClient, SwitchTo};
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
            SessionOp::Switch(op) => switch_client(item, op)?,
            SessionOp::Attach(op) => attach_client(item, op)?,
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

/// attach-session after the target was found.
unsafe fn attach_client(item: *mut cmdq_item, op: Attach) -> Result<(), String> {
    unsafe {
        let Some(c) = client_from_id(op.client) else {
            return Ok(());
        };
        let Some(s) = session_from_id(op.session).filter(|&s| session_alive(s)) else {
            return Ok(());
        };
        let wl = op.winlink;
        let wp = match op.pane {
            Some(id) => pane_from_id(id).unwrap_or(null_mut()),
            None => null_mut(),
        };

        if op.read_only
            && (wl != (*s).curw_id() || (!wp.is_null() && wp != window_active_pane(window_pane_window(wp))))
        {
            return Err("client is read-only".to_string());
        }

        if let Some(wl) = wl.and_then(winlink_get) {
            let current = cmdq_get_current(item);
            if !wp.is_null() {
                window_set_active_pane(window_pane_window(wp), wp, 1);
            }
            session_set_current(s, Some(wl.id));
            if wp.is_null() {
                cmd_find_from_winlink(current, wl, cmd_find_flags::empty());
            } else {
                cmd_find_from_winlink_pane(current, wl, wp, cmd_find_flags::empty());
            }
        }

        if let Some(template) = op.cwd {
            let template = CString::new(template).unwrap_or_default();
            let cwd = format_single_bytes(item, template.as_ptr().cast(), c, s, wl, wp);
            (*s).cwd = Some(path_from_bytes(CStr::from_ptr(cwd.cast()).to_bytes()));
            free_(cwd);
        }
        if let Some(flags) = op.flags {
            let flags = CString::new(flags).unwrap_or_default();
            server_client_set_flags(c, flags.as_ptr().cast());
        }
        if op.make_read_only {
            // A read-only client may ask for -r again only when it runs
            // as the server's user (3.8).
            if op.read_only && proc_get_peer_uid((*c).peer) != libc::getuid() {
                return Err("client is read-only".to_string());
            }
            (*c).flags |= client_flag::READONLY | client_flag::IGNORESIZE;
        }

        (*c).last_session = (*c).session;
        let attached = !client_get_session(c).is_null();
        if !attached && let Err(cause) = server_client_open(c) {
            return Err(format!("open terminal failed: {cause}"));
        }
        let msgtype = match op.detach {
            Others::Stay => None,
            Others::Detach => Some(msgtype::MSG_DETACH),
            Others::Kill => Some(msgtype::MSG_DETACHKILL),
        };
        if let Some(msgtype) = msgtype {
            for c_loop in clients_iter() {
                if client_get_session(c_loop) != s || c == c_loop {
                    continue;
                }
                server_client_detach(c_loop, msgtype);
            }
        }
        // A read-only client leaves the session's environment alone.
        if op.update_environ && !(*c).flags.intersects(client_flag::READONLY) {
            environ_update((*s).options, &(*c).environ, Rc::make_mut(&mut (*s).environ));
        }

        server_client_set_session(c, s);
        if attached {
            if !cmdq_get_flags(item).intersects(cmdq_state_flags::CMDQ_STATE_REPEAT) {
                server_client_set_key_table(c, None);
            }
        } else {
            server_client_set_key_table(c, None);
            if !(*c).flags.intersects(client_flag::CONTROL) {
                proc_send((*c).peer, msgtype::MSG_READY, -1, null_mut(), 0);
            }
            events_fire_client("client-attached", c);
            (*c).flags |= client_flag::ATTACHED;
            if CFG_FINISHED.load(atomic::Ordering::Acquire) {
                cfg_show_causes(s);
            }
        }
    }
    Ok(())
}

/// switch-client after the target was found.
unsafe fn switch_client(item: *mut cmdq_item, op: SwitchClient) -> Result<(), String> {
    unsafe {
        let Some(tc) = client_from_id(op.client) else {
            return Ok(());
        };
        let Some(mut s) = session_from_id(op.session).filter(|&s| session_alive(s)) else {
            return Ok(());
        };
        let wl = op.winlink;
        let wp = match op.pane {
            Some(id) => pane_from_id(id).unwrap_or(null_mut()),
            None => null_mut(),
        };

        if op.read_only
            && (wl != (*s).curw_id() || (!wp.is_null() && wp != window_active_pane(window_pane_window(wp))))
        {
            return Err("client is read-only".to_string());
        }

        if op.toggle_read_only {
            // Only a client of the server's user may make a read-only
            // client writable (3.8). Without a client the command comes
            // from the server itself (a configuration file), where 3.8
            // would read a null client.
            if (*tc).flags.intersects(client_flag::READONLY) {
                let from = match op.from {
                    Some(id) => client_from_id(id),
                    None => None,
                };
                let uid = match from {
                    Some(c) => proc_get_peer_uid((*c).peer),
                    None => libc::getuid(),
                };
                if uid != libc::getuid() {
                    return Err("client is read-only".to_string());
                }
            }
            if (*tc).flags.intersects(client_flag::READONLY) {
                (*tc).flags &= !(client_flag::READONLY | client_flag::IGNORESIZE);
            } else {
                (*tc).flags |= client_flag::READONLY | client_flag::IGNORESIZE;
            }
        }

        if let Some(name) = op.table {
            if !key_bindings_has_table(&name) {
                return Err(format!("table {} doesn't exist", String::from_utf8_lossy(&name)));
            }
            // As C, the table's activity time is not touched.
            (*tc).keys.table = KeyTableRef::get_or_create(&name);
            return Ok(());
        }

        let criteria = op.order.map_err(|e| e.to_string())?;
        match op.to {
            SwitchTo::Next => {
                s = session_next_session(client_get_session(tc), &criteria);
                if s.is_null() {
                    return Err("can't find next session".to_string());
                }
            }
            SwitchTo::Previous => {
                s = session_previous_session(client_get_session(tc), &criteria);
                if s.is_null() {
                    return Err("can't find previous session".to_string());
                }
            }
            SwitchTo::Last => {
                let last = client_get_last_session(tc);
                if last.is_null() || !session_alive(last) {
                    return Err("can't find last session".to_string());
                }
                s = last;
            }
            SwitchTo::Target => {
                if op.from.is_none() {
                    return Ok(());
                }
                if wl.is_some() && !wp.is_null() && wp != window_active_pane(winlink_window(wl)) {
                    let w = winlink_window(wl);
                    if window_push_zoom(w, false, op.zoom) {
                        server_redraw_window(w);
                    }
                    window_redraw_active_switch(w, wp);
                    window_set_active_pane(w, wp, 1);
                    if window_pop_zoom(w) {
                        server_redraw_window(w);
                    }
                }
                if wl.is_some() {
                    session_set_current(s, wl);
                    cmd_find_from_session(cmdq_get_current(item), s, cmd_find_flags::empty());
                }
            }
        }

        if op.update_environ && !(*tc).flags.intersects(client_flag::READONLY) {
            environ_update((*s).options, &(*tc).environ, Rc::make_mut(&mut (*s).environ));
        }

        server_client_set_session(tc, s);
        if !cmdq_get_flags(item).intersects(cmdq_state_flags::CMDQ_STATE_REPEAT) {
            server_client_set_key_table(tc, None);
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
