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
//! between the commands and the C-shaped session, client and
//! spawn code.

use std::ffi::CString;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::atomic;

use tmux_log::fatal;
use tmux_protocol::MsgType;

use crate::server::state::{client_exists, client_flags, each_client_mut, server_state, session_is_alive, with_client, with_client_mut, with_client_opt};
use crate::cfg::{CFG_FINISHED, cfg_show_causes};
use crate::cmd::find::{CmdFindFlags, CmdFindState};
use crate::cmd::queue::{
    CmdqItem, CmdqStateFlags, cmdq_get_current, cmdq_get_flags, cmdq_insert_hook,
};
use crate::cmd::session_op::{
    Attach, JoinGroup, NewSession, Others, SessionOp, SwitchClient, SwitchTo, may_change_read_only,
    read_only_may_go,
};
use crate::environ::{Environ, EnvironFlags, environ_update};
use crate::events::{events_fire_client, events_fire_session};
use crate::ffi::path_from_bytes;
use crate::format::format_single;
use crate::global::with_links;
use crate::keys::bindings::{KeyTableRef, key_bindings_has_table};
use crate::libc;
use crate::links::WINLINK_ALERTFLAGS;
use crate::options::{
    options_create, options_get_number_as, options_get_string, options_set_string,
};
use crate::pane::ops::{filter_true, print_created, spawn_context_for};
use crate::proc::{proc_get_peer_uid, proc_send};
use crate::server::client::{ClientFlag, client_get_last_session, client_get_session, client_session, server_client_check_nested, server_client_detach, server_client_get_cwd, server_client_open, server_client_set_flags, server_client_set_key_table, server_client_set_session};
use crate::server::fns::{
    server_destroy_session, server_redraw_session, server_redraw_window, server_status_session,
};
use crate::session::{SessionId, session_alive, session_create, session_destroy, session_find, session_from_id, session_group_add, session_group_contains, session_group_sessions, session_group_synchronize_to, session_next_session, session_previous_session, session_ptr_id, session_select, session_set_current, sessions_iter};
use crate::spawn::{SpawnFlags, spawn_window};
use crate::text_bytes::ByteText;
use crate::tmux::GLOBAL_S_OPTIONS;
use crate::tty::fd::TtyFd;
use crate::window::{
    PaneId, WINDOW_ALERTFLAGS, pane_from_id, window_active_pane, window_pane_window,
    window_pop_zoom, window_push_zoom, window_redraw_active_switch, window_set_active_pane,
    winlink_get, winlink_remove_flags, winlink_window,
};

/// Carries out `op` for the queue item `item`. An error is the
/// command's error, printed by the caller, or a
/// [`QuietError`](crate::cmd::context::QuietError) where C fails
/// without a message.
///
/// # Safety
///
/// `item` is the live item of the command that recorded `op`.
pub unsafe fn session_op_apply(item: *mut CmdqItem, op: SessionOp) -> Result<(), Box<dyn std::error::Error>> {
    debug_assert!(!item.is_null(), "session commands do not run detached");
    // A session destroyed earlier in the command list stays in the
    // registry until the end of the loop's turn, so each op looks for a
    // live one.
    unsafe {
        match op {
            SessionOp::Rename { session, name } => rename_session(session, name)?,
            SessionOp::Kill(session) => {
                if session_is_alive(session) {
                    server_destroy_session(session);
                    session_destroy(session, 1, "cmd_kill_session_exec");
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
                        server_destroy_session((*s).sid());
                        session_destroy((*s).sid(), 1, "cmd_kill_session_exec");
                    }
                }
            }
            SessionOp::Switch(op) => switch_client(item, op)?,
            SessionOp::Attach(op) => attach_client(item, op)?,
            SessionOp::New(op) => new_session(item, op)?,
            SessionOp::KillGroup(session) => {
                if session_is_alive(session) {
                    let sessions = match session_group_contains(Some(session)) {
                        Some(group) => session_group_sessions(&group),
                        None => vec![session],
                    };
                    for s in sessions {
                        server_destroy_session(s);
                        session_destroy(s, 1, "cmd_kill_session_exec");
                    }
                }
            }
            SessionOp::ClearAlerts(session) => {
                if let Some(s) = session_from_id(session).filter(|&s| session_alive(s)) {
                    for wl in (*s).windows() {
                        (*winlink_window(wl)).flags &= !WINDOW_ALERTFLAGS;
                        winlink_remove_flags(wl.id, WINLINK_ALERTFLAGS);
                    }
                    server_redraw_session(session);
                }
            }
        }
    }
    Ok(())
}

/// What new-session prints for -P without -F.
const NEW_SESSION_TEMPLATE: &[u8] = b"#{session_name}:";

/// new-session once the names were checked (see [`NewSession`]).
#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
unsafe fn new_session(item: *mut CmdqItem, op: NewSession) -> Result<(), ByteText> {
    unsafe {
        let current = cmdq_get_current(item);
        // The client is borrowed per step: opening its terminal and
        // giving it the session fire events.
        let c = op.client.filter(|&id| client_exists(id));

        // Is this going to be part of a session group?
        let mut groupwith = null_mut();
        let mut join = None;
        let mut prefix: Option<String> = None;
        if let Some(group) = &op.group {
            if let Some(id) = op.group_with {
                groupwith = session_from_id(id).filter(|&s| session_alive(s)).unwrap_or(null_mut());
            }
            let with = (!groupwith.is_null()).then(|| ((*groupwith).sid(), (*groupwith).name.to_string()));
            let (decided, name) = with_links(|l| JoinGroup::decide(group, with.as_ref().map(|(id, n)| (*id, n.as_str())), l))?;
            join = Some(decided);
            prefix = Some(name);
        }

        // Set -d if no client.
        let mut detached = op.detached;
        let mut is_control = false;
        match c {
            None => detached = true,
            Some(c) => is_control = client_flags(c).intersects(ClientFlag::CONTROL),
        }

        // Is this client already attached?
        let already_attached = c.is_some_and(|c| with_client(c, |c| client_session(c).is_some()) == Some(true));

        // Get the new session working directory.
        let cwd = match &op.spawn.cwd {
            Some(template) => {
                let expanded = with_client_opt(c, |c| format_single(item, template, c, None, None, null_mut()));
                path_from_bytes(expanded.as_slice())
            }
            None => server_client_get_cwd(c, null_mut()),
        };

        // If this is a new client, check for nesting and save the
        // termios settings (part of which is used for new windows in
        // this session).
        //
        // tcgetattr() is used rather than using tty.tio since if the
        // client is detached, tty_open won't be called. It must be done
        // before opening the terminal as that calls tcsetattr() to
        // prepare for tmux taking over.
        let mut tio = None;
        if !detached && !already_attached && !is_control
            && let Some(c) = c
        {
            let saved = with_client(c, |c| {
                c.has_tty_fd().then(|| {
                    (server_client_check_nested(c), c.with_tty(|tty| tty.fd.as_ref().map(TtyFd::termios)))
                })
            });
            if let Some(Some((nested, modes))) = saved {
                if nested {
                    return Err("sessions should be nested with care, unset $TMUX to force".into());
                }
                match modes {
                    Some(Ok(modes)) => tio = Some(modes),
                    _ => fatal("tcgetattr failed"),
                }
            }
        }

        // Open the terminal if necessary.
        if !detached
            && !already_attached
            && let Some(c) = c
            && let Err(cause) = server_client_open(c)
        {
            return Err(format!("open terminal failed: {cause}").into());
        }

        // Get the new session's size.
        let client_size = c.and_then(|c| with_client(c, |c| (c.tty_size().sx, c.tty_size().sy)));
        let status = options_get_number_as::<i64>(&*GLOBAL_S_OPTIONS, "status") != 0;
        let default_size = options_get_string(GLOBAL_S_OPTIONS, "default-size").to_bytes().to_vec();
        let size = op.size(client_size, !detached && !is_control, status, &default_size)?;

        // Create the new session.
        let oo = options_create(GLOBAL_S_OPTIONS);
        if let Some((dsx, dsy)) = size.default_size {
            options_set_string!(oo, "default-size", false, "{dsx}x{dsy}");
        }
        let mut env = Environ::new();
        if op.update_environ {
            with_client_opt(c, |c| {
                if let Some(c) = c {
                    environ_update(GLOBAL_S_OPTIONS, &c.environ, &mut env);
                }
            });
        }
        for var in &op.spawn.environ {
            env.put(var, EnvironFlags::empty());
        }
        let s = session_create(
            prefix.as_deref(),
            op.session_name.as_deref(),
            cwd,
            env,
            oo,
            tio,
        );

        // Spawn the initial window. -e is in the session's environment
        // already, and -c is passed on as given.
        let mut sc = spawn_context_for(item, &op.spawn, SpawnFlags::empty());
        sc.environ = None;
        sc.s = Some((*s).sid());
        if !detached {
            sc.tc = c;
        }
        sc.name = op.window_name;
        let spawned = spawn_window(&mut sc);
        if let Err(cause) = spawned {
            session_destroy((*s).sid(), 0, "cmd_new_session_exec");
            return Err(format!("create window failed: {cause}").into());
        }

        // If a target session is given, this is to be part of a session
        // group, so add it to the group and synchronize.
        if let Some(join) = join {
            if let JoinGroup::WithTarget(name) = &join {
                session_group_add(name, (*groupwith).sid());
            }
            session_group_add(join.name(), (*s).sid());
            session_group_synchronize_to((*s).sid());
            session_select((*s).sid(), (*s).windows()[0].idx);
        }
        events_fire_session("session-created", s);

        // Set the client to the new session. If a command client exists,
        // it is taking this session and needs to get MSG_READY and stay
        // around.
        if !detached
            && let Some(c) = c
        {
            if let Some(flags) = &op.flags {
                with_client_mut(c, |c| server_client_set_flags(c, flags));
            }
            if !already_attached {
                with_client(c, |c| {
                    if !c.flags.intersects(ClientFlag::CONTROL) {
                        proc_send(c.peer, MsgType::Ready, -1, null(), 0);
                    }
                });
            } else {
                with_client_mut(c, |c| {
                    if client_session(c).is_some() {
                        c.last_session = c.session;
                    }
                });
            }
            server_client_set_session(c, Some((*s).sid()));
            if !cmdq_get_flags(item).intersects(CmdqStateFlags::CMDQ_STATE_REPEAT) {
                with_client_mut(c, |c| server_client_set_key_table(c, None));
            }
        }

        // Print if requested.
        if let Some(template) = &op.print {
            let template = template.as_deref().unwrap_or(NEW_SESSION_TEMPLATE);
            print_created(item, Some(template), c, s, (*s).curw_id(), null_mut());
        }

        if !detached
            && let Some(c) = c
        {
            with_client_mut(c, |c| c.flags |= ClientFlag::ATTACHED);
        }
        if !op.detached {
            *current = CmdFindState::from_session(s, CmdFindFlags::empty());
        }

        let mut fs = CmdFindState::from_session(s, CmdFindFlags::empty());
        cmdq_insert_hook!(session_ptr_id(s), item, &raw mut fs, "after-new-session");

        if CFG_FINISHED.load(atomic::Ordering::Acquire) {
            cfg_show_causes(session_ptr_id(s));
        }
    }
    Ok(())
}

/// attach-session after the target was found.
unsafe fn attach_client(item: *mut CmdqItem, op: Attach) -> Result<(), String> {
    unsafe {
        // The client is borrowed per step: opening its terminal and
        // giving it the session fire events.
        let c = op.client;
        if !client_exists(c) {
            return Ok(());
        }
        let Some(s) = session_from_id(op.session).filter(|&s| session_alive(s)) else {
            return Ok(());
        };
        let wl = op.winlink;
        let wp = match op.pane {
            Some(id) => pane_from_id(id).unwrap_or(null_mut()),
            None => null_mut(),
        };

        let pane_is_active = (!wp.is_null()).then(|| wp == window_active_pane(window_pane_window(wp)));
        if op.read_only && !read_only_may_go((*s).curw_id(), wl, pane_is_active) {
            return Err("client is read-only".to_string());
        }

        if let Some(wl) = wl.and_then(winlink_get) {
            let current = cmdq_get_current(item);
            if !wp.is_null() {
                window_set_active_pane(window_pane_window(wp), wp, 1);
            }
            session_set_current((*s).sid(), Some(wl.id));
            if wp.is_null() {
                *current = CmdFindState::from_winlink(wl, CmdFindFlags::empty());
            } else {
                *current = CmdFindState::from_winlink_pane(wl, wp, CmdFindFlags::empty());
            }
        }

        if let Some(template) = op.cwd
            && let Some(cwd) = with_client(c, |c| format_single(item, &template, Some(c), session_ptr_id(s), wl, wp))
        {
            (*s).cwd = Some(path_from_bytes(cwd.as_slice()));
        }
        if let Some(flags) = op.flags {
            with_client_mut(c, |c| server_client_set_flags(c, &flags));
        }
        if op.make_read_only {
            // A read-only client may ask for -r again only when it runs
            // as the server's user (3.8).
            let uid = with_client(c, |c| proc_get_peer_uid(c.peer));
            if !uid.is_some_and(|uid| may_change_read_only(op.read_only, uid, libc::getuid())) {
                return Err("client is read-only".to_string());
            }
            with_client_mut(c, |c| c.flags |= ClientFlag::READONLY | ClientFlag::IGNORESIZE);
        }

        let attached = with_client_mut(c, |c| {
            c.last_session = c.session;
            client_session(c).is_some()
        }) == Some(true);
        if !attached && let Err(cause) = server_client_open(c) {
            return Err(format!("open terminal failed: {cause}"));
        }
        let msgtype = match op.detach {
            Others::Stay => None,
            Others::Detach => Some(MsgType::Detach),
            Others::Kill => Some(MsgType::DetachKill),
        };
        if let Some(msgtype) = msgtype {
            each_client_mut(|other| {
                if client_get_session(other) == s && other.id != c {
                    server_client_detach(other, msgtype);
                }
            });
        }
        // A read-only client leaves the session's environment alone.
        if op.update_environ {
            with_client(c, |c| {
                if !c.flags.intersects(ClientFlag::READONLY) {
                    environ_update((*s).options, &c.environ, Rc::make_mut(&mut (*s).environ));
                }
            });
        }

        server_client_set_session(c, Some((*s).sid()));
        if attached {
            if !cmdq_get_flags(item).intersects(CmdqStateFlags::CMDQ_STATE_REPEAT) {
                with_client_mut(c, |c| server_client_set_key_table(c, None));
            }
        } else {
            with_client_mut(c, |c| server_client_set_key_table(c, None));
            with_client(c, |c| {
                if !c.flags.intersects(ClientFlag::CONTROL) {
                    proc_send(c.peer, MsgType::Ready, -1, null_mut(), 0);
                }
            });
            events_fire_client("client-attached", c);
            with_client_mut(c, |c| c.flags |= ClientFlag::ATTACHED);
            if CFG_FINISHED.load(atomic::Ordering::Acquire) {
                cfg_show_causes(session_ptr_id(s));
            }
        }
    }
    Ok(())
}

/// switch-client after the target was found.
unsafe fn switch_client(item: *mut CmdqItem, op: SwitchClient) -> Result<(), String> {
    unsafe {
        let tc = op.client;
        if !client_exists(tc) {
            return Ok(());
        }
        let Some(mut s) = session_from_id(op.session).filter(|&s| session_alive(s)) else {
            return Ok(());
        };
        let wl = op.winlink;
        let wp = match op.pane {
            Some(id) => pane_from_id(id).unwrap_or(null_mut()),
            None => null_mut(),
        };

        let pane_is_active = (!wp.is_null()).then(|| wp == window_active_pane(window_pane_window(wp)));
        if op.read_only && !read_only_may_go((*s).curw_id(), wl, pane_is_active) {
            return Err("client is read-only".to_string());
        }

        if op.toggle_read_only {
            // Only a client of the server's user may make a read-only
            // client writable (3.8). Without a client the command comes
            // from the server itself (a configuration file), where 3.8
            // would read a null client.
            let uid = op
                .from
                .and_then(|id| with_client(id, |c| proc_get_peer_uid(c.peer)))
                .unwrap_or_else(|| libc::getuid());
            let read_only = client_flags(tc).intersects(ClientFlag::READONLY);
            if !may_change_read_only(read_only, uid, libc::getuid()) {
                return Err("client is read-only".to_string());
            }
            with_client_mut(tc, |tc| tc.flags.set(ClientFlag::READONLY | ClientFlag::IGNORESIZE, !read_only));
        }

        if let Some(name) = op.table {
            if !key_bindings_has_table(&name) {
                return Err(format!("table {} doesn't exist", String::from_utf8_lossy(&name)));
            }
            // As C, the table's activity time is not touched.
            with_client_mut(tc, |tc| tc.keys.table = KeyTableRef::get_or_create(&name));
            return Ok(());
        }

        let criteria = op.order.map_err(|e| e.to_string())?;
        let current = with_client(tc, |tc| client_get_session(tc)).unwrap_or(null_mut());
        match op.to {
            SwitchTo::Next => {
                s = session_next_session(session_ptr_id(current), &criteria).and_then(|id| session_from_id(id)).unwrap_or(null_mut());
                if s.is_null() {
                    return Err("can't find next session".to_string());
                }
            }
            SwitchTo::Previous => {
                s = session_previous_session(session_ptr_id(current), &criteria).and_then(|id| session_from_id(id)).unwrap_or(null_mut());
                if s.is_null() {
                    return Err("can't find previous session".to_string());
                }
            }
            SwitchTo::Last => {
                let last = with_client(tc, |tc| client_get_last_session(tc)).unwrap_or(null_mut());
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
                    // Only a pane the zoom hides unzooms it (3.8).
                    let visible = (*w).state.shown_for_select(PaneId((*wp).id));
                    if !visible && window_push_zoom(w, false, op.zoom) {
                        server_redraw_window(w);
                    }
                    window_redraw_active_switch(w, wp);
                    window_set_active_pane(w, wp, 1);
                    if !visible && window_pop_zoom(w) {
                        server_redraw_window(w);
                    }
                }
                if wl.is_some() {
                    session_set_current((*s).sid(), wl);
                    *cmdq_get_current(item) = CmdFindState::from_session(s, CmdFindFlags::empty());
                }
            }
        }

        if op.update_environ {
            with_client(tc, |tc| {
                if !tc.flags.intersects(ClientFlag::READONLY) {
                    environ_update((*s).options, &tc.environ, Rc::make_mut(&mut (*s).environ));
                }
            });
        }

        server_client_set_session(tc, Some((*s).sid()));
        if !cmdq_get_flags(item).intersects(CmdqStateFlags::CMDQ_STATE_REPEAT) {
            with_client_mut(tc, |tc| server_client_set_key_table(tc, None));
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

        (*server_state()).sessions_by_name.remove(&*(*s).name);
        (*s).name = name.clone().into();
        (*server_state()).sessions_by_name.insert(name, (*s).sid());
        // The payload was built before the rename, its session item has
        // to carry the new name.
        payload.set("session", crate::events::payload_session(s));

        server_status_session((*s).sid());
        crate::events::events_fire("session-renamed", payload, null_mut());
    }
    Ok(())
}
