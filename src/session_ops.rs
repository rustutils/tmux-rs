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

use crate::clean_name::clean_name;
use crate::cmd_::session_op::{Attach, NewSession, Others, SessionOp, SwitchClient, SwitchTo};
use crate::libc::{sscanf, tcgetattr};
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
            SessionOp::KillOthers { keep, filter } => {
                // Filters come from C strings and hold no NUL.
                let filter = filter.map(|f| CString::new(f).expect("filter with a NUL"));
                // Destroyed sessions stay in the registry until the end
                // of the loop's turn, so the pointers stay valid.
                for s in sessions_iter() {
                    if (*s).sid() != keep
                        && session_alive(s)
                        && filter_true(item, filter.as_ref(), s, None, null_mut())
                    {
                        server_destroy_session(s);
                        session_destroy(s, 1, c!("cmd_kill_session_exec"));
                    }
                }
            }
            SessionOp::Switch(op) => switch_client(item, op)?,
            SessionOp::Attach(op) => attach_client(item, op)?,
            SessionOp::New(op) => new_session(item, op)?,
            SessionOp::KillGroup(session) => {
                if let Some(s) = session_from_id(session).filter(|&s| session_alive(s)) {
                    let sessions = match session_group_contains(s) {
                        Some(group) => session_group_sessions(&group),
                        None => vec![s],
                    };
                    for s in sessions {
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

/// What new-session prints for -P without -F.
const NEW_SESSION_TEMPLATE: &[u8] = b"#{session_name}:";

/// new-session once the names were checked (see [`NewSession`]).
unsafe fn new_session(item: *mut cmdq_item, op: NewSession) -> Result<(), String> {
    unsafe {
        let current = cmdq_get_current(item);
        let c = match op.client {
            Some(id) => client_from_id(id).unwrap_or(null_mut()),
            None => null_mut(),
        };

        // Is this going to be part of a session group?
        let mut groupwith = null_mut();
        let mut sg: Option<String> = None;
        let mut prefix: Option<CString> = None;
        if let Some(group) = &op.group {
            if let Some(id) = op.group_with {
                groupwith = session_from_id(id).filter(|&s| session_alive(s)).unwrap_or(null_mut());
            }
            // Group names are checked names, so one that is not UTF-8
            // finds no group.
            sg = if groupwith.is_null() {
                std::str::from_utf8(group)
                    .ok()
                    .filter(|name| session_group_find(name))
                    .map(str::to_string)
            } else {
                session_group_contains(groupwith)
            };
            let name = if let Some(sg) = &sg {
                sg.clone()
            } else if !groupwith.is_null() {
                (*groupwith).name.to_string()
            } else {
                let Some(cleaned) = clean_name(group, false) else {
                    return Err(format!("invalid session group name: {}", String::from_utf8_lossy(group)));
                };
                cleaned
            };
            prefix = Some(CString::new(name).unwrap_or_default());
        }

        // Set -d if no client.
        let mut detached = op.detached;
        let mut is_control = false;
        if c.is_null() {
            detached = true;
        } else if (*c).flags.intersects(client_flag::CONTROL) {
            is_control = true;
        }

        // Is this client already attached?
        let already_attached = !c.is_null() && !client_get_session(c).is_null();

        // Get the new session working directory.
        let cwd = match &op.spawn.cwd {
            Some(template) => {
                let template = CString::new(template.as_slice()).unwrap_or_default();
                let expanded = format_single_bytes(item, template.as_ptr().cast(), c, null_mut(), None, null_mut());
                let cwd = CStr::from_ptr(expanded.cast()).to_owned();
                free_(expanded);
                cwd
            }
            None => {
                let p = server_client_get_cwd(c, null_mut());
                CString::new(p.to_string_lossy().as_bytes()).unwrap_or_default()
            }
        };

        // If this is a new client, check for nesting and save the
        // termios settings (part of which is used for new windows in
        // this session).
        //
        // tcgetattr() is used rather than using tty.tio since if the
        // client is detached, tty_open won't be called. It must be done
        // before opening the terminal as that calls tcsetattr() to
        // prepare for tmux taking over.
        let mut tio: termios = zeroed();
        let tiop = if !detached && !already_attached && (*c).fd != -1 && !is_control {
            if server_client_check_nested(c) {
                return Err("sessions should be nested with care, unset $TMUX to force".to_string());
            }
            if tcgetattr((*c).fd, &raw mut tio) != 0 {
                fatal("tcgetattr failed");
            }
            &raw mut tio
        } else {
            null_mut()
        };

        // Open the terminal if necessary.
        if !detached
            && !already_attached
            && let Err(cause) = server_client_open(c)
        {
            return Err(format!("open terminal failed: {cause}"));
        }

        // Get the default session size.
        let size = |given: &Option<Vec<u8>>, what: &str, from_client: u32, default: u32| -> Result<u32, String> {
            match given {
                None => Ok(default),
                Some(v) if v == b"-" => Ok(if c.is_null() { default } else { from_client }),
                Some(v) => {
                    let v = CString::new(v.as_slice()).unwrap_or_default();
                    match strtonum(v.as_ptr().cast(), 1, u16::MAX) {
                        Ok(n) => Ok(u32::from(n)),
                        Err(errstr) => Err(format!("{what} {}", errstr.to_string_lossy())),
                    }
                }
            }
        };
        let (client_sx, client_sy) = if c.is_null() {
            (0, 0)
        } else {
            ((*c).tty.state.sx, (*c).tty.state.sy)
        };
        let mut dsx = size(&op.width, "width", client_sx, 80)?;
        let mut dsy = size(&op.height, "height", client_sy, 24)?;

        // Find the new session's size.
        let mut sx = 0u32;
        let mut sy = 0u32;
        if !detached && !is_control {
            sx = client_sx;
            sy = client_sy;
            if sy > 0 && options_get_number___::<i64>(&*GLOBAL_S_OPTIONS, "status") != 0 {
                sy -= 1;
            }
        } else {
            let tmp = options_get_string_(GLOBAL_S_OPTIONS, "default-size");
            if sscanf(tmp.cast(), c"%ux%u".as_ptr(), &raw mut sx, &raw mut sy) != 2 {
                sx = dsx;
                sy = dsy;
            } else {
                if op.width.is_some() {
                    sx = dsx;
                }
                if op.height.is_some() {
                    sy = dsy;
                }
            }
        }
        if sx == 0 {
            sx = 1;
        }
        if sy == 0 {
            sy = 1;
        }

        // Create the new session.
        let oo = options_create(GLOBAL_S_OPTIONS);
        if op.width.is_some() || op.height.is_some() {
            if op.width.is_none() {
                dsx = sx;
            }
            if op.height.is_none() {
                dsy = sy;
            }
            options_set_string!(oo, "default-size", false, "{dsx}x{dsy}");
        }
        let mut env = Environ::new();
        if !c.is_null() && op.update_environ {
            environ_update(GLOBAL_S_OPTIONS, &(*c).environ, &mut env);
        }
        for var in &op.spawn.environ {
            env.put(var, EnvironFlags::empty());
        }
        let s = session_create(
            prefix.as_ref().map_or(null(), |p| p.as_ptr().cast()),
            op.session_name.as_deref(),
            cwd.as_ptr().cast(),
            env,
            oo,
            tiop,
        );

        // Spawn the initial window. -e is in the session's environment
        // already, and -c is passed on as given.
        let spawn_dir = spawn_cwd(&op.spawn);
        let mut sc = spawn_context_for(item, &op.spawn, &spawn_dir, spawn_flags::empty());
        sc.environ = None;
        sc.s = Some((*s).sid());
        if !detached {
            sc.tc = client_to_id(c);
        }
        let window_name = op.window_name.map(|n| CString::new(n).unwrap_or_default());
        sc.name = window_name.as_ref().map_or(null(), |n| n.as_ptr().cast());
        let spawned = spawn_window(&raw mut sc);
        spawn_context_free(&mut sc);
        if let Err(cause) = spawned {
            session_destroy(s, 0, c!("cmd_new_session_exec"));
            return Err(format!("create window failed: {cause}"));
        }

        // If a target session is given, this is to be part of a session
        // group, so add it to the group and synchronize.
        if let Some(group) = &op.group {
            let sg = match sg {
                Some(sg) => sg,
                None if !groupwith.is_null() => {
                    let name = (*groupwith).name.to_string();
                    session_group_add(&name, groupwith);
                    name
                }
                None => String::from_utf8_lossy(group).into_owned(),
            };
            session_group_add(&sg, s);
            session_group_synchronize_to(s);
            session_select(s, (*s).windows()[0].idx);
        }
        events_fire_session("session-created", s);

        // Set the client to the new session. If a command client exists,
        // it is taking this session and needs to get MSG_READY and stay
        // around.
        if !detached {
            if let Some(flags) = &op.flags {
                let flags = CString::new(flags.as_slice()).unwrap_or_default();
                server_client_set_flags(c, flags.as_ptr().cast());
            }
            if !already_attached {
                if !(*c).flags.intersects(client_flag::CONTROL) {
                    proc_send((*c).peer, msgtype::MSG_READY, -1, null(), 0);
                }
            } else if !client_get_session(c).is_null() {
                (*c).last_session = (*c).session;
            }
            server_client_set_session(c, s);
            if !cmdq_get_flags(item).intersects(cmdq_state_flags::CMDQ_STATE_REPEAT) {
                server_client_set_key_table(c, None);
            }
        }

        // Print if requested.
        if let Some(template) = &op.print {
            let template = template.as_deref().unwrap_or(NEW_SESSION_TEMPLATE);
            print_created(item, Some(template), c, s, (*s).curw_id(), null_mut());
        }

        if !detached {
            (*c).flags |= client_flag::ATTACHED;
        }
        if !op.detached {
            cmd_find_from_session(current, s, cmd_find_flags::empty());
        }

        let mut fs: cmd_find_state = zeroed();
        cmd_find_from_session(&raw mut fs, s, cmd_find_flags::empty());
        cmdq_insert_hook!(s, item, &raw mut fs, "after-new-session");

        if CFG_FINISHED.load(atomic::Ordering::Acquire) {
            cfg_show_causes(s);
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
