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
use std::time::Duration;

use crate::*;
use crate::prompt::KeyResult;
use crate::{
    compat::imsg::{IMSG_HEADER_SIZE, imsg_get_fd},
    options_::options_get_number_,
};
use crate::options_::*;

/// Number of attached clients.
pub unsafe fn server_client_how_many() -> u32 {
    unsafe {
        clients_iter()
            .filter(|&c| {
                !client_get_session(c).is_null()
                    && !(*c).flags.intersects(CLIENT_UNATTACHEDFLAGS)
            })
            .count() as u32
    }
}

/// Overlay timer callback.
unsafe fn server_client_overlay_timer_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        server_client_clear_overlay(c);
    }
}

/// Puts `overlay` over the windows of client `c`, which owns it from
/// now on. With a `delay` in milliseconds it is cleared after that time.
///
/// # Safety
/// `c` must be a valid client and the overlay's data valid.
pub unsafe fn server_client_set_overlay(c: *mut client, delay: u32, overlay: ClientOverlay) {
    unsafe {
        if (*c).overlay.is_some() {
            server_client_clear_overlay(c);
        }

        (*c).overlay_timer = None;
        if delay != 0 {
            let cid = (*c).id;
            (*c).overlay_timer = timer_add(
                Duration::from_millis(delay as u64),
                Box::new(move || server_client_overlay_timer_fire(cid)),
            );
        }

        (*c).overlay = Some(overlay);

        if !overlay.cuts() {
            (*c).tty.flags |= tty_flags::TTY_FREEZE;
        }
        if !overlay.has_cursor() {
            (*c).tty.flags |= tty_flags::TTY_NOCURSOR;
        }
        let s = client_get_session(c);
        if !s.is_null() {
            window_update_focus(winlink_window((*s).curw_id()));
        }
        server_redraw_client(c);
    }
}

/// Takes the overlay off client `c` and frees it. The client no longer
/// has it while it is freed, so what the overlay's owner is told then
/// may open a new one.
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn server_client_clear_overlay(c: *mut client) {
    unsafe {
        let Some(overlay) = (*c).overlay.take() else {
            return;
        };

        (*c).overlay_timer = None;

        crate::overlay::overlay_free(overlay);

        (*c).tty.flags &= !(tty_flags::TTY_FREEZE | tty_flags::TTY_NOCURSOR);
        let s = client_get_session(c);
        if !s.is_null() {
            window_update_focus(winlink_window((*s).curw_id()));
        }
        server_redraw_client(c);
    }
}

/// Check if this client is inside this server.
pub unsafe fn server_client_check_nested(c: *mut client) -> bool {
    unsafe {
        match (*c).environ.value(b"TMUX") {
            None => return false,
            Some(v) if v.is_empty() || v[0] == b'\0' => return false,
            _ => {}
        }

        for wp in (*(&raw mut ALL_WINDOW_PANES)).values().map(|wp| NonNull::new(*wp).unwrap()) {
            if let Some(tn) = (*c).ttyname.as_deref()
                && std::ffi::CStr::from_ptr((&raw const (*wp.as_ptr()).tty).cast()).to_bytes() == tn.as_bytes()
            {
                return true;
            }
        }
        false
    }
}

/// Puts the client in the key table called `name`, or its default table
/// with None, creating the table, and records the time it entered.
pub unsafe fn server_client_set_key_table(c: *mut client, name: Option<&[u8]>) {
    unsafe {
        let table = match name {
            Some(name) => KeyTableRef::get_or_create(name),
            None => KeyTableRef::get_or_create(&server_client_default_key_table(c)),
        };
        key_table_touch(&table);
        (*c).keytable = table;
    }
}

/// Milliseconds since the client entered its key table. Like C, a client
/// whose activity is older than the table's gives a huge number.
pub unsafe fn server_client_key_table_activity_diff(c: *mut client) -> u64 {
    unsafe {
        let entered = key_table_activity(&(*c).keytable).unwrap_or_default();
        let activity = Duration::new(
            (*c).activity_time.tv_sec as u64,
            (*c).activity_time.tv_usec as u32 * 1000,
        );
        (activity.as_millis() as i64 - entered.as_millis() as i64) as u64
    }
}

/// The name of the client's default key table.
pub unsafe fn server_client_default_key_table(c: *mut client) -> Vec<u8> {
    unsafe { CStr::from_ptr(server_client_get_key_table(c).cast()).to_bytes().to_vec() }
}

/// Get default key table.
pub unsafe fn server_client_get_key_table(c: *mut client) -> *const u8 {
    unsafe {
        let s = client_get_session(c);
        if s.is_null() {
            return c!("root");
        }

        let name = options_get_string_((*s).options, "key-table");
        if *name == b'\0' {
            return c!("root");
        }
        name
    }
}

/// Is this table the default key table?
pub unsafe fn server_client_is_default_key_table(c: *mut client, table: &KeyTableRef) -> bool {
    unsafe { table.name == server_client_default_key_table(c) }
}

/// Create a new client.
///
/// Allocates the client in the global `CLIENT_REGISTRY` (as a `Box<client>`),
/// assigns a unique `ClientId`, and returns the raw pointer. The `Box` in the
/// registry provides a stable heap address, so the returned `*mut client` is
/// valid for the lifetime of the registry entry.
pub unsafe fn server_client_create(fd: i32) -> *mut client {
    unsafe {
        setblocking(fd, 0);

        // Allocate and register with a unique ClientId.
        // Uses xcalloc1 (zeroed malloc) for the allocation, same as before.
        // The raw pointer is wrapped in a Box via from_raw so the registry
        // owns the allocation. The Box uses the same allocator (libc malloc)
        // as xcalloc1 via the global allocator, so this is safe.
        let id = ClientId(NEXT_CLIENT_ID);
        NEXT_CLIENT_ID += 1;
        let c: *mut client = xcalloc1();
        (*c).id = id;
        // Explicitly initialize Option<String> fields. xcalloc1 zeroes the
        // memory, but `Option<String>::None` is not guaranteed to be the
        // all-zeros bit pattern unless the compiler decides to apply niche
        // optimization through Vec → RawVec → NonNull. Belt-and-suspenders.
        std::ptr::write(&raw mut (*c).input_requests, Vec::new());
        std::ptr::write(&raw mut (*c).redraw_scene, None);
        std::ptr::write(&raw mut (*c).ttyname, None);
        std::ptr::write(&raw mut (*c).user, None);
        std::ptr::write(&raw mut (*c).title, None);
        std::ptr::write(&raw mut (*c).path, None);
        (*c).progress_bar = progress_bar::default();
        std::ptr::write(&raw mut (*c).term_name, None);
        std::ptr::write(&raw mut (*c).term_type, None);
        std::ptr::write(&raw mut (*c).message_string, None);
        std::ptr::write(&raw mut (*c).prompt, None);
        std::ptr::write(&raw mut (*c).exit_session, None);
        std::ptr::write(&raw mut (*c).exit_message, None);
        std::ptr::write(&raw mut (*c).cwd, None);
        let boxed = Box::from_raw(c);
        (*(&raw mut CLIENT_REGISTRY)).insert(id, boxed);
        // c remains valid. Box::from_raw moved ownership to the registry,
        // but the heap address is stable.

        (*c).peer = proc_add_peer(SERVER_PROC, fd, PeerHandler::Server(id));

        if libc::gettimeofday(&raw mut (*c).creation_time, null_mut()) != 0 {
            fatal("gettimeofday failed");
        }
        memcpy__(&raw mut (*c).activity_time, &raw mut (*c).creation_time);

        std::ptr::write(&raw mut (*c).environ, Box::new(Environ::new()));

        (*c).fd = -1;
        (*c).out_fd = -1;

        (*c).queue = cmdq_new().as_ptr();
        (*c).windows = BTreeMap::new();
        (*c).files = BTreeMap::new();

        (*c).tty.state.sx = 80;
        (*c).tty.state.sy = 24;

        status_init(c);
        (*c).flags |= client_flag::FOCUSED;

        std::ptr::write(&raw mut (*c).keytable, KeyTableRef::get_or_create(b"root"));

        std::ptr::write(&raw mut (*c).repeat_timer, None);
        std::ptr::write(&raw mut (*c).click_timer, None);
        (*c).click_wp = -1;
        std::ptr::write(&raw mut (*c).exit_timer, None);
        std::ptr::write(&raw mut (*c).message_timer, None);
        std::ptr::write(&raw mut (*c).overlay, None);
        std::ptr::write(&raw mut (*c).overlay_timer, None);

        log_debug!("new client {:p} ({:?})", c, (*c).id);
        c
    }
}

/// Open client terminal if needed.
pub unsafe fn server_client_open(c: *mut client) -> Result<(), String> {
    unsafe {
        if (*c).flags.intersects(client_flag::CONTROL) {
            return Ok(());
        }

        // Compare client ttyname against /dev/tty and the names of stdin, stdout and stderr,
        // and refuse to reuse the server's own tty as a client tty.
        let tn_bytes: &[u8] = match (*c).ttyname.as_deref() {
            Some(s) => s.as_bytes(),
            None => return Err("can't use ".to_string()),
        };
        let cstr_eq = |p: *mut u8| -> bool {
            !p.is_null() && std::ffi::CStr::from_ptr(p.cast()).to_bytes() == tn_bytes
        };
        let path_tty_bytes = std::ffi::CStr::from_ptr(_PATH_TTY.cast()).to_bytes();
        let conflict = tn_bytes == path_tty_bytes
            || (libc::isatty(libc::STDIN_FILENO) != 0
                && cstr_eq(libc::ttyname(libc::STDIN_FILENO)))
            || (libc::isatty(libc::STDOUT_FILENO) != 0
                && cstr_eq(libc::ttyname(libc::STDOUT_FILENO)))
            || (libc::isatty(libc::STDERR_FILENO) != 0
                && cstr_eq(libc::ttyname(libc::STDERR_FILENO)));
        if conflict {
            return Err(format!("can't use {}", (*c).ttyname.as_deref().unwrap_or("")));
        }

        if !(*c).flags.intersects(client_flag::TERMINAL) {
            return Err("not a terminal".to_string());
        }

        tty_open(&raw mut (*c).tty)
    }
}

/// Lost an attached client.
pub unsafe fn server_client_attached_lost(c: *mut client) {
    unsafe {
        log_debug!("lost attached client {:p}", c);

        // By this point the session in the client has been cleared so walk all
        // windows to find any with this client as the latest.
        for w in windows_iter() {
            if (*w).latest != Some((*c).id) {
                continue;
            }

            let mut found: *mut client = null_mut();
            for loop_ in clients_iter() {
                let s = client_get_session(loop_);
                if loop_ == c || s.is_null() || winlink_window((*s).curw_id()) != w {
                    continue;
                }
                if found.is_null()
                    || timer::new(&raw const (*loop_).activity_time)
                        > timer::new(&raw const (*found).activity_time)
                {
                    found = loop_;
                }
            }
            if !found.is_null() {
                server_client_update_latest(found);
            }
        }
    }
}

/// Get the client's current session as a raw pointer.
/// Returns null if no session is attached or the session has been freed.
#[inline]
pub unsafe fn client_get_session(c: *const client) -> *mut session {
    unsafe {
        (*c).session
            .and_then(|id| session_from_id(id))
            .unwrap_or(null_mut())
    }
}

/// Get the client's last session as a raw pointer.
#[inline]
pub unsafe fn client_get_last_session(c: *const client) -> *mut session {
    unsafe {
        (*c).last_session
            .and_then(|id| session_from_id(id))
            .unwrap_or(null_mut())
    }
}

/// Set client session.
pub unsafe fn server_client_set_session(c: *mut client, s: *mut session) {
    unsafe {
        let new_id = if s.is_null() { None } else { Some(SessionId((*s).id)) };
        let old = client_get_session(c);

        if !s.is_null() && (*c).session.is_some() && (*c).session != new_id {
            (*c).last_session = (*c).session;
        } else if s.is_null() {
            (*c).last_session = None;
        }
        (*c).session = new_id;
        (*c).flags |= client_flag::FOCUSED;

        if !old.is_null() && !(*old).curw().is_none() {
            window_update_focus(winlink_window((*old).curw_id()));
        }
        if !s.is_null() {
            // The latest client first, so window-size latest sizes the
            // window for it (also when only the session of a group changes).
            (*winlink_window((*s).curw_id())).latest = client_to_id(c);
            recalculate_sizes();
            window_update_focus(winlink_window((*s).curw_id()));
            session_update_activity(s, null_mut());
            libc::gettimeofday(&raw mut (*s).last_attached_time, null_mut());
            winlink_remove_flags((*s).curw_id().expect("current window"), WINLINK_ALERTFLAGS);
            alerts_check_session(&*s);
            tty_update_client_offset(c);
            status_timer_start(NonNull::new_unchecked(c));
            server_client_fire_session_changed(c, old);
            server_redraw_client(c);
        }

        server_check_unattached();
        server_update_socket();
    }
}

/// Fires client-session-changed, with the new and old session.
///
/// # Safety
/// `c` must be a valid client, `old` null or a valid session.
unsafe fn server_client_fire_session_changed(c: *mut client, old: *mut session) {
    unsafe {
        let mut payload = crate::events::payload_for_client(c);
        if let Some(s) = payload.get("session").cloned() {
            payload.set("new_session", s);
        }
        if !old.is_null() {
            payload.set("old_session", crate::events::payload_session(old));
        }
        crate::events::events_fire("client-session-changed", payload, null_mut());
    }
}

/// Fires client-resized, with the new and old size.
///
/// # Safety
/// `c` must be a valid client.
unsafe fn server_client_fire_resized(c: *mut client, old_sx: u32, old_sy: u32) {
    unsafe {
        let mut payload = crate::events::payload_for_client(c);
        payload.set_uint("width", (*c).tty.state.sx);
        payload.set_uint("height", (*c).tty.state.sy);
        payload.set_uint("old_width", old_sx);
        payload.set_uint("old_height", old_sy);
        crate::events::events_fire("client-resized", payload, null_mut());
    }
}

/// Lost a client.
pub unsafe fn server_client_lost(c: *mut client) {
    unsafe {
        // New sessions no longer take a lost client's directory while the
        // configuration loads (3.8).
        if CFG_CLIENT == Some((*c).id) {
            CFG_CLIENT = None;
        }
        (*c).flags |= client_flag::DEAD;

        server_client_clear_overlay(c);
        status_prompt_clear(c);
        status_message_clear(NonNull::new_unchecked(c));

        for cf in (*c).files.values_mut() {
            cf.error = libc::EINTR;
            file_fire_done(&mut **cf as *mut client_file);
        }
        (*c).windows.clear();

        log_debug!("lost client {:p} ({:?})", c, (*c).id);

        // Let commands waiting in wait-for go, so they and the client are
        // freed instead of waiting forever.
        cmd_wait_for_client_lost(c);
        cmdq_next(c);

        if (*c).flags.intersects(client_flag::ATTACHED) {
            server_client_attached_lost(c);
            events_fire_client("client-detached", c);
        }
        if !(*c).name.is_null() && (*c).flags.intersects(client_flag::CONTROL | client_flag::TERMINAL) {
            events_fire_client("client-closed", c);
        }

        if (*c).flags.intersects(client_flag::CONTROL) {
            control_stop(c);
        }
        if (*c).flags.intersects(client_flag::TERMINAL) {
            tty_free(&raw mut (*c).tty);
        }
        // Note: ttyname, term_name, title and path are Option<String> and are
        // dropped automatically when the Box<client> is dropped in
        // server_client_free. Calling drop_in_place here would double-free.

        // term_type is Option<String>, dropped automatically by Box drop.
        for &cap in &(*c).term_caps { free_(cap); }
        (*c).term_caps.clear();

        status_free(c);
        input_cancel_requests(c);

        // `cwd` is `Option<PathBuf>`, dropped automatically by Box drop.

        (*c).repeat_timer = None;
        (*c).click_timer = None;
        (*c).exit_timer = None;

        // message_string is Option<String>, dropped automatically by Box drop.
        (*c).message_timer = None;

        // As prompt_free in 3.8: the prompt goes, and its callback data.
        if (*c).prompt.take().is_some()
            && let (Some(freecb), Some(data)) = ((*c).prompt_freecb, NonNull::new((*c).prompt_data))
        {
            freecb(data);
        }

        format_lost_client(c);
        // environ: Box<Environ> dropped automatically by registry removal

        proc_remove_peer((*c).peer);
        (*c).peer = null_mut();

        if (*c).out_fd != -1 {
            libc::close((*c).out_fd);
        }
        if (*c).fd != -1 {
            libc::close((*c).fd);
            (*c).fd = -1;
        }
        server_client_free_when_done(c);

        server_add_accept(0); /* may be more file descriptors now */

        recalculate_sizes();
        server_check_unattached();
        server_update_socket();
    }
}

/// The ID of `c`, or None for a null client.
///
/// # Safety
/// `c` must be null or a valid client.
pub unsafe fn client_to_id(c: *const client) -> Option<ClientId> {
    if c.is_null() { None } else { unsafe { Some((*c).id) } }
}

/// Look up a client by ID in the global registry.
///
/// Returns a raw pointer to the client, or `None` if the client has been freed
/// (removed from the registry). The returned pointer is valid as long as the
/// registry entry exists.
pub unsafe fn client_from_id(id: ClientId) -> Option<*mut client> {
    unsafe {
        (*(&raw mut CLIENT_REGISTRY))
            .get_mut(&id)
            .map(|b| &mut **b as *mut client)
    }
}

/// Look up a client by ID and return a shared reference, suitable for
/// read-only access. Returns `None` if the client has been freed.
///
/// Part of the Phase 2.4 structural lift: callers that only read from a
/// client should use this in preference to `client_from_id`. The returned
/// reference borrows from the registry for `'static` (the registry lives
/// for the program duration).
///
/// **Aliasing rule:** Multiple `&client` references can coexist freely,
/// but the caller must not also hold a `*mut client` to the same ID and
/// mutate through it while the reference is alive. There's no borrow
/// checker enforcement of this in the current hybrid state, so be careful.
#[expect(dead_code, reason = "Phase 2.4 hook; used opportunistically going forward")]
pub unsafe fn client_ref(id: ClientId) -> Option<&'static client> {
    unsafe {
        (*(&raw const CLIENT_REGISTRY))
            .get(&id)
            .map(|b| &**b as &client)
    }
}

/// Frees a lost client in the event loop's deferred work, once nothing
/// can run on it any more: its queue and its files are empty.
///
/// This is what C's reference count came to. `server_client_lost` runs the
/// client's queue one last time, and nothing runs a dead client's queue
/// after that, so a command left waiting there (run-shell, if-shell, a
/// file read, display-popup -E) keeps the client and its queue for good,
/// as in 3.8. A file's callbacks hold the file, which lives in the
/// client, so the last file to go calls this again. Everything else that
/// remembers the client holds its ID and finds nothing once it is freed.
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn server_client_free_when_done(c: *mut client) {
    unsafe {
        if !server_client_can_free(c) {
            return;
        }
        let cid = (*c).id;
        defer(Box::new(move || server_client_free_deferred(cid)));
    }
}

/// Whether a client is lost and nothing waits on it.
///
/// # Safety
/// `c` must be a valid client.
unsafe fn server_client_can_free(c: *const client) -> bool {
    unsafe {
        (*c).flags.intersects(client_flag::DEAD)
            && (*(*c).queue).list.is_empty()
            && (*c).files.is_empty()
    }
}

/// Frees a lost client: removes it from `CLIENT_REGISTRY`, which drops the
/// `Box<client>`. A client that got work again since it was deferred (a
/// command appended to its queue) stays.
unsafe fn server_client_free_deferred(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        if !server_client_can_free(c) {
            log_debug!("not freeing client {:p}, it has work", c);
            return;
        }
        log_debug!("free client {:p}", c);

        cmdq_free((*c).queue);
        free_((*c).name.cast_mut());
        // Remove from the registry. The Box drop deallocates the client.
        let removed = (*(&raw mut CLIENT_REGISTRY)).remove(&cid);
        debug_assert!(removed.is_some(), "client {cid:?} not found in registry");
    }
}

/// Suspend a client.
pub unsafe fn server_client_suspend(c: *mut client) {
    unsafe {
        let s: *mut session = client_get_session(c);

        if s.is_null() || (*c).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
            return;
        }

        tty_stop_tty(&raw mut (*c).tty);
        (*c).flags |= client_flag::SUSPENDED;
        proc_send((*c).peer, msgtype::MSG_SUSPEND, -1, null_mut(), 0);
    }
}

/// Detach a client.
pub unsafe fn server_client_detach(c: *mut client, msgtype: msgtype) {
    unsafe {
        let s = client_get_session(c);

        if s.is_null() || (*c).flags.intersects(CLIENT_NODETACHFLAGS) {
            return;
        }

        (*c).flags |= client_flag::EXIT;

        (*c).exit_type = exit_type::CLIENT_EXIT_DETACH;
        (*c).exit_msgtype = msgtype;
        (*c).exit_session = Some((*s).name.to_string());
    }
}

/// Execute command to replace a client.
pub unsafe fn server_client_exec(c: *mut client, cmd: *const u8) {
    unsafe {
        let s = client_get_session(c);
        if *cmd == b'\0' {
            return;
        }
        let cmdsize = strlen(cmd) + 1;

        let mut shell = if !s.is_null() {
            options_get_string_((*s).options, "default-shell")
        } else {
            options_get_string_(GLOBAL_S_OPTIONS, "default-shell")
        };
        if !checkshell_(shell) {
            shell = _PATH_BSHELL;
        }
        let shellsize = strlen(shell) + 1;

        let msg: *mut u8 = xmalloc(cmdsize + shellsize).as_ptr().cast();
        libc::memcpy(msg.cast(), cmd.cast(), cmdsize);
        libc::memcpy(msg.add(cmdsize).cast(), shell.cast(), shellsize);

        proc_send(
            (*c).peer,
            msgtype::MSG_EXEC,
            -1,
            msg.cast(),
            cmdsize + shellsize,
        );
        free_(msg);
    }
}

/// Check for mouse keys.
pub unsafe fn server_client_check_mouse(c: *mut client, event: *mut key_event) -> key_code {
    unsafe {
        let m = &raw mut (*event).m;
        let s = client_get_session(c);
        let fs: *mut session;

        let fwp: *mut window_pane;

        // u_int x, y, b, sx, sy, px, py;
        let mut x: u32 = 0;
        let mut y: u32 = 0;
        let mut b: u32 = 0;
        let mut sx: u32 = 0;
        let mut sy: u32 = 0;
        let mut px: u32;
        let mut py: u32;

        let mut ignore = 0;

        let mut key: key_code = 0;
        let sr: *mut style_range;

        #[derive(Copy, Clone, Eq, PartialEq)]
        enum type_ {
            NoType,
            Move,
            Down,
            Up,
            Drag,
            Wheel,
            Second,
            Double,
            Triple,
        }
        let mut type_ = type_::NoType;

        #[derive(Copy, Clone, Eq, PartialEq)]
        enum where_ {
            Nowhere,
            Pane,
            Status,
            StatusLeft,
            StatusRight,
            StatusDefault,
            Border,
        }
        let mut where_ = where_::Nowhere;

        'out: {
            'have_event: {
                log_debug!(
                    "{} mouse 0x{:02x} at {},{} (last {},{}) ({})",
                    _s((*c).name),
                    (*m).b,
                    (*m).x,
                    (*m).y,
                    (*m).lx,
                    (*m).ly,
                    (*c).tty.mouse_drag_flag
                );

                // What type of event is this?
                if (*event).key == keyc::KEYC_DOUBLECLICK as u64 {
                    type_ = type_::Double;
                    x = (*m).x;
                    y = (*m).y;
                    b = (*m).b;
                    ignore = 1;
                    log_debug!("double-click at {x},{y}");
                } else if ((*m).sgr_type != b' ' as u32
                    && MOUSE_DRAG((*m).sgr_b)
                    && MOUSE_RELEASE((*m).sgr_b))
                    || ((*m).sgr_type == b' ' as u32
                        && MOUSE_DRAG((*m).b)
                        && MOUSE_RELEASE((*m).b)
                        && MOUSE_RELEASE((*m).lb))
                {
                    type_ = type_::Move;
                    x = (*m).x;
                    y = (*m).y;
                    b = 0;
                    log_debug!("move at {x},{y}");
                } else if MOUSE_DRAG((*m).b) {
                    type_ = type_::Drag;
                    if (*c).tty.mouse_drag_flag != 0 {
                        x = (*m).x;
                        y = (*m).y;
                        b = (*m).b;
                        if x == (*m).lx && y == (*m).ly {
                            return KEYC_UNKNOWN;
                        }
                        log_debug!("drag update at {x},{y}");
                    } else {
                        x = (*m).lx;
                        y = (*m).ly;
                        b = (*m).lb;
                        log_debug!("drag start at {x},{y}");
                    }
                } else if MOUSE_WHEEL((*m).b) {
                    type_ = type_::Wheel;
                    x = (*m).x;
                    y = (*m).y;
                    b = (*m).b;
                    log_debug!("wheel at {},{}", x, y);
                } else if MOUSE_RELEASE((*m).b) {
                    type_ = type_::Up;
                    x = (*m).x;
                    y = (*m).y;
                    b = (*m).lb;
                    if (*m).sgr_type == b'm' as u32 {
                        b = (*m).sgr_b;
                    }
                    log_debug!("up at {},{}", x, y);
                } else {
                    // Whether a second or third click continues the
                    // sequence is checked below, once it is known where
                    // the click landed.
                    if (*c).flags.intersects(client_flag::DOUBLECLICK) {
                        (*c).click_timer = None;
                        (*c).flags &= !client_flag::DOUBLECLICK;
                        type_ = type_::Second;
                        x = (*m).x;
                        y = (*m).y;
                        b = (*m).b;
                        log_debug!("second-click at {},{}", x, y);
                        (*c).flags |= client_flag::TRIPLECLICK;
                    } else if (*c).flags.intersects(client_flag::TRIPLECLICK) {
                        (*c).click_timer = None;
                        (*c).flags &= !client_flag::TRIPLECLICK;
                        type_ = type_::Triple;
                        x = (*m).x;
                        y = (*m).y;
                        b = (*m).b;
                        log_debug!("triple-click at {},{}", x, y);
                        break 'have_event;
                    }

                    // DOWN is the only remaining event type.
                    if type_ == type_::NoType {
                        type_ = type_::Down;
                        x = (*m).x;
                        y = (*m).y;
                        b = (*m).b;
                        log_debug!("down at {},{}", x, y);
                        (*c).flags |= client_flag::DOUBLECLICK;
                    }

                }
            } // have_event:
            if type_ == type_::NoType {
                return KEYC_UNKNOWN;
            }

            // Save the session.
            (*m).s = (*s).id as i32;
            (*m).w = -1;
            (*m).wp = -1;
            (*m).ignore = ignore;

            // Is this on the status line?
            (*m).statusat = status_at_line(c);
            (*m).statuslines = status_line_size(c);
            if (*m).statusat != -1
                && y >= (*m).statusat as u32
                && y < (*m).statusat as u32 + (*m).statuslines
            {
                sr = status_get_range(c, x, y - (*m).statusat as u32);
                if sr.is_null() {
                    where_ = where_::StatusDefault;
                } else {
                    match (*sr).type_ {
                        style_range_type::STYLE_RANGE_NONE => return KEYC_UNKNOWN,
                        style_range_type::STYLE_RANGE_LEFT => {
                            log_debug!("mouse range: left");
                            where_ = where_::StatusLeft;
                        }
                        style_range_type::STYLE_RANGE_RIGHT => {
                            log_debug!("mouse range: right");
                            where_ = where_::StatusRight;
                        }
                        style_range_type::STYLE_RANGE_PANE => {
                            fwp = window_pane_find_by_id((*sr).argument);
                            if fwp.is_null() {
                                return KEYC_UNKNOWN;
                            }
                            (*m).wp = (*sr).argument as i32;

                            log_debug!("mouse range: pane %%{}", (*m).wp);
                            where_ = where_::Status;
                        }
                        style_range_type::STYLE_RANGE_WINDOW => {
                            let Some(fwl) =
                                winlink_find_by_index((*s).sid(), (*sr).argument as i32)
                            else {
                                return KEYC_UNKNOWN;
                            };
                            (*m).w = (*winlink_window(fwl)).id as i32;

                            log_debug!("mouse range: window @{}", (*m).w);
                            where_ = where_::Status;
                        }
                        style_range_type::STYLE_RANGE_SESSION => {
                            fs = transmute_ptr(session_find_by_id((*sr).argument));
                            if fs.is_null() {
                                return KEYC_UNKNOWN;
                            }
                            (*m).s = (*sr).argument as i32;

                            log_debug!("mouse range: session ${}", (*m).s);
                            where_ = where_::Status;
                        }
                        style_range_type::STYLE_RANGE_USER => where_ = where_::Status,
                        // 3.8 gives these their own mouse locations, Control0
                        // to Control9, whose keys tmux-rs does not have yet
                        // (Track 3, with 3.8's mouse locations). A click on
                        // one is no key.
                        style_range_type::STYLE_RANGE_CONTROL => {
                            log_debug!("mouse range: control {}", (*sr).argument);
                            return KEYC_UNKNOWN;
                        }
                    }
                }
            }

            // Not on status line. Adjust position and check for border or pane.
            if where_ == where_::Nowhere {
                px = x;
                if (*m).statusat == 0 && y >= (*m).statuslines {
                    py = y - (*m).statuslines;
                } else if (*m).statusat > 0 && y >= (*m).statusat as u32 {
                    py = (*m).statusat as u32 - 1;
                } else {
                    py = y;
                }

                tty_window_offset(
                    &raw mut (*c).tty,
                    &raw mut (*m).ox,
                    &raw mut (*m).oy,
                    &raw mut sx,
                    &raw mut sy,
                );
                log_debug!(
                    "mouse window @{} at {},{} ({}x{})",
                    (*winlink_window((*s).curw_id())).id,
                    (*m).ox,
                    (*m).oy,
                    sx,
                    sy
                );
                if px > sx || py > sy {
                    return KEYC_UNKNOWN;
                }
                px += (*m).ox;
                py += (*m).oy;

                let mut wp = null_mut();

                // Try the pane borders if not zoomed.
                if !(*winlink_window((*s).curw_id())).flags.intersects(window_flag::ZOOMED)
                    && let Some(&wp_) = (*winlink_window((*s).curw_id())).panes
                    .iter()
                    .find(|&&wp| {
                        ((*wp).xoff + (*wp).sx == px
                            && (*wp).yoff <= 1 + py
                            && (*wp).yoff + (*wp).sy >= py)
                            || ((*wp).yoff + (*wp).sy == py
                                && (*wp).xoff <= 1 + px
                                && (*wp).xoff + (*wp).sx >= px)
                    })
                {
                    wp = wp_;
                    where_ = where_::Border;
                }

                // Otherwise try inside the pane.
                if where_ == where_::Nowhere {
                    wp = window_get_active_at(&*winlink_window((*s).curw_id()), px, py);
                    if !wp.is_null() {
                        where_ = where_::Pane;
                    } else {
                        return KEYC_UNKNOWN;
                    }
                }
                if where_ == where_::Pane {
                    log_debug!("mouse {},{} on pane %%{}", x, y, (*wp).id);
                } else if where_ == where_::Border {
                    log_debug!("mouse on pane %%{} border", (*wp).id);
                }
                (*m).wp = (*wp).id as i32;
                (*m).w = (*window_pane_window(wp)).id as i32;
            }

            // A second or third click with another button, somewhere else
            // or on another pane starts a new sequence. Otherwise remember
            // this click and start the timer for the next one.
            if matches!(type_, type_::Down | type_::Second | type_::Triple) {
                if type_ != type_::Down
                    && ((*m).b != (*c).click_button
                        || where_ as i32 != (*c).click_where
                        || (*m).wp != (*c).click_wp)
                {
                    type_ = type_::Down;
                    log_debug!("click sequence reset at {},{}", x, y);
                    (*c).flags &= !client_flag::TRIPLECLICK;
                    (*c).flags |= client_flag::DOUBLECLICK;
                }

                if type_ != type_::Triple && KEYC_CLICK_TIMEOUT != 0 {
                    memcpy__(&raw mut (*c).click_event, m);
                    (*c).click_button = (*m).b;
                    (*c).click_where = where_ as i32;
                    (*c).click_wp = (*m).wp;

                    log_debug!("click timer started");
                    let cid = (*c).id;
                    let timeout_ms = KEYC_CLICK_TIMEOUT as u64;
                    (*c).click_timer = timer_add(
                        Duration::from_millis(timeout_ms),
                        Box::new(move || server_client_click_timer_fire(cid)),
                    );
                }
            }

            // Stop dragging if needed. A double or triple click does not
            // stop it: the click timer fires the double click of a second
            // press that went on to drag.
            if !matches!(type_, type_::Drag | type_::Wheel | type_::Double | type_::Triple)
                && (*c).tty.mouse_drag_flag != 0
            {
                if (*c).tty.mouse_drag == Some(MouseDrag::CopySelection) {
                    window_copy_drag_release(c, m);
                }

                (*c).tty.mouse_drag = None;

                // End a mouse drag by passing a MouseDragEnd key corresponding to the button that started the drag.
                match ((*c).tty.mouse_drag_flag - 1) as u32 {
                    crate::MOUSE_BUTTON_1 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDRAGEND1_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDRAGEND1_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDRAGEND1_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDRAGEND1_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_MOUSEDRAGEND1_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_MOUSEDRAGEND1_BORDER as u64,
                            where_::Nowhere => key,
                        }
                    }
                    crate::MOUSE_BUTTON_2 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDRAGEND2_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDRAGEND2_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDRAGEND2_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDRAGEND2_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_MOUSEDRAGEND2_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_MOUSEDRAGEND2_BORDER as u64,
                            where_::Nowhere => key,
                        }
                    }
                    crate::MOUSE_BUTTON_3 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDRAGEND3_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDRAGEND3_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDRAGEND3_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDRAGEND3_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_MOUSEDRAGEND3_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_MOUSEDRAGEND3_BORDER as u64,
                            where_::Nowhere => key,
                        }
                    }
                    crate::MOUSE_BUTTON_6 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDRAGEND6_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDRAGEND6_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDRAGEND6_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDRAGEND6_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_MOUSEDRAGEND6_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_MOUSEDRAGEND6_BORDER as u64,
                            where_::Nowhere => key,
                        }
                    }
                    crate::MOUSE_BUTTON_7 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDRAGEND7_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDRAGEND7_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDRAGEND7_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDRAGEND7_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_MOUSEDRAGEND7_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_MOUSEDRAGEND7_BORDER as u64,
                            where_::Nowhere => key,
                        }
                    }
                    crate::MOUSE_BUTTON_8 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDRAGEND8_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDRAGEND8_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDRAGEND8_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDRAGEND8_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_MOUSEDRAGEND8_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_MOUSEDRAGEND8_BORDER as u64,
                            where_::Nowhere => key,
                        }
                    }
                    crate::MOUSE_BUTTON_9 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDRAGEND9_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDRAGEND9_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDRAGEND9_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDRAGEND9_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_MOUSEDRAGEND9_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_MOUSEDRAGEND9_BORDER as u64,
                            where_::Nowhere => key,
                        }
                    }
                    crate::MOUSE_BUTTON_10 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDRAGEND10_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDRAGEND10_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDRAGEND10_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDRAGEND10_STATUS_RIGHT as u64,
                            where_::StatusDefault => {
                                keyc::KEYC_MOUSEDRAGEND10_STATUS_DEFAULT as u64
                            }
                            where_::Border => keyc::KEYC_MOUSEDRAGEND10_BORDER as u64,
                            where_::Nowhere => key,
                        }
                    }
                    crate::MOUSE_BUTTON_11 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDRAGEND11_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDRAGEND11_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDRAGEND11_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDRAGEND11_STATUS_RIGHT as u64,
                            where_::StatusDefault => {
                                keyc::KEYC_MOUSEDRAGEND11_STATUS_DEFAULT as u64
                            }
                            where_::Border => keyc::KEYC_MOUSEDRAGEND11_BORDER as u64,
                            where_::Nowhere => key,
                        }
                    }
                    _ => key = keyc::KEYC_MOUSE as u64,
                }
                (*c).tty.mouse_drag_flag = 0;
                break 'out;
            }

            // Convert to a key binding.
            key = KEYC_UNKNOWN;
            match type_ {
                type_::NoType => (),
                type_::Move => {
                    // focus-follows-mouse: moving into a pane selects it.
                    if where_ == where_::Pane
                        && options_get_number_((*s).options, "focus-follows-mouse") != 0
                    {
                        let w = winlink_window((*s).curw_id());
                        let wp = window_pane_find_by_id((*m).wp as u32);
                        if !wp.is_null() && (*w).active != Some(PaneId((*wp).id)) {
                            window_redraw_active_switch(w, wp);
                            window_set_active_pane(w, wp, 1);
                            server_redraw_window_borders(w);
                            server_status_window(w);
                        }
                    }
                    key = match where_ {
                        where_::Pane => keyc::KEYC_MOUSEMOVE_PANE as u64,
                        where_::Status => keyc::KEYC_MOUSEMOVE_STATUS as u64,
                        where_::StatusLeft => keyc::KEYC_MOUSEMOVE_STATUS_LEFT as u64,
                        where_::StatusRight => keyc::KEYC_MOUSEMOVE_STATUS_RIGHT as u64,
                        where_::StatusDefault => keyc::KEYC_MOUSEMOVE_STATUS_DEFAULT as u64,
                        where_::Border => keyc::KEYC_MOUSEMOVE_BORDER as u64,
                        where_::Nowhere => key,
                    };
                }
                type_::Drag => {
                    if (*c).tty.mouse_drag.is_some() {
                        key = keyc::KEYC_DRAGGING as u64;
                    } else {
                        match MOUSE_BUTTONS(b) {
                            crate::MOUSE_BUTTON_1 => {
                                key = match where_ {
                                    where_::Pane => keyc::KEYC_MOUSEDRAG1_PANE as u64,
                                    where_::Status => keyc::KEYC_MOUSEDRAG1_STATUS as u64,
                                    where_::StatusLeft => keyc::KEYC_MOUSEDRAG1_STATUS_LEFT as u64,
                                    where_::StatusRight => {
                                        keyc::KEYC_MOUSEDRAG1_STATUS_RIGHT as u64
                                    }
                                    where_::StatusDefault => {
                                        keyc::KEYC_MOUSEDRAG1_STATUS_DEFAULT as u64
                                    }
                                    where_::Border => keyc::KEYC_MOUSEDRAG1_BORDER as u64,
                                    where_::Nowhere => key,
                                };
                            }
                            crate::MOUSE_BUTTON_2 => {
                                key = match where_ {
                                    where_::Pane => keyc::KEYC_MOUSEDRAG2_PANE as u64,
                                    where_::Status => keyc::KEYC_MOUSEDRAG2_STATUS as u64,
                                    where_::StatusLeft => keyc::KEYC_MOUSEDRAG2_STATUS_LEFT as u64,
                                    where_::StatusRight => {
                                        keyc::KEYC_MOUSEDRAG2_STATUS_RIGHT as u64
                                    }
                                    where_::StatusDefault => {
                                        keyc::KEYC_MOUSEDRAG2_STATUS_DEFAULT as u64
                                    }
                                    where_::Border => keyc::KEYC_MOUSEDRAG2_BORDER as u64,
                                    where_::Nowhere => key,
                                };
                            }
                            crate::MOUSE_BUTTON_3 => {
                                key = match where_ {
                                    where_::Pane => keyc::KEYC_MOUSEDRAG3_PANE as u64,
                                    where_::Status => keyc::KEYC_MOUSEDRAG3_STATUS as u64,
                                    where_::StatusLeft => keyc::KEYC_MOUSEDRAG3_STATUS_LEFT as u64,
                                    where_::StatusRight => {
                                        keyc::KEYC_MOUSEDRAG3_STATUS_RIGHT as u64
                                    }
                                    where_::StatusDefault => {
                                        keyc::KEYC_MOUSEDRAG3_STATUS_DEFAULT as u64
                                    }
                                    where_::Border => keyc::KEYC_MOUSEDRAG3_BORDER as u64,
                                    where_::Nowhere => key,
                                };
                            }
                            crate::MOUSE_BUTTON_6 => {
                                key = match where_ {
                                    where_::Pane => keyc::KEYC_MOUSEDRAG6_PANE as u64,
                                    where_::Status => keyc::KEYC_MOUSEDRAG6_STATUS as u64,
                                    where_::StatusLeft => keyc::KEYC_MOUSEDRAG6_STATUS_LEFT as u64,
                                    where_::StatusRight => {
                                        keyc::KEYC_MOUSEDRAG6_STATUS_RIGHT as u64
                                    }
                                    where_::StatusDefault => {
                                        keyc::KEYC_MOUSEDRAG6_STATUS_DEFAULT as u64
                                    }
                                    where_::Border => keyc::KEYC_MOUSEDRAG6_BORDER as u64,
                                    where_::Nowhere => key,
                                };
                            }
                            crate::MOUSE_BUTTON_7 => {
                                key = match where_ {
                                    where_::Pane => keyc::KEYC_MOUSEDRAG7_PANE as u64,
                                    where_::Status => keyc::KEYC_MOUSEDRAG7_STATUS as u64,
                                    where_::StatusLeft => keyc::KEYC_MOUSEDRAG7_STATUS_LEFT as u64,
                                    where_::StatusRight => {
                                        keyc::KEYC_MOUSEDRAG7_STATUS_RIGHT as u64
                                    }
                                    where_::StatusDefault => {
                                        keyc::KEYC_MOUSEDRAG7_STATUS_DEFAULT as u64
                                    }
                                    where_::Border => keyc::KEYC_MOUSEDRAG7_BORDER as u64,
                                    where_::Nowhere => key,
                                };
                            }
                            crate::MOUSE_BUTTON_8 => {
                                key = match where_ {
                                    where_::Pane => keyc::KEYC_MOUSEDRAG8_PANE as u64,
                                    where_::Status => keyc::KEYC_MOUSEDRAG8_STATUS as u64,
                                    where_::StatusLeft => keyc::KEYC_MOUSEDRAG8_STATUS_LEFT as u64,
                                    where_::StatusRight => {
                                        keyc::KEYC_MOUSEDRAG8_STATUS_RIGHT as u64
                                    }
                                    where_::StatusDefault => {
                                        keyc::KEYC_MOUSEDRAG8_STATUS_DEFAULT as u64
                                    }
                                    where_::Border => keyc::KEYC_MOUSEDRAG8_BORDER as u64,
                                    where_::Nowhere => key,
                                };
                            }
                            crate::MOUSE_BUTTON_9 => {
                                key = match where_ {
                                    where_::Pane => keyc::KEYC_MOUSEDRAG9_PANE as u64,
                                    where_::Status => keyc::KEYC_MOUSEDRAG9_STATUS as u64,
                                    where_::StatusLeft => keyc::KEYC_MOUSEDRAG9_STATUS_LEFT as u64,
                                    where_::StatusRight => {
                                        keyc::KEYC_MOUSEDRAG9_STATUS_RIGHT as u64
                                    }
                                    where_::StatusDefault => {
                                        keyc::KEYC_MOUSEDRAG9_STATUS_DEFAULT as u64
                                    }
                                    where_::Border => keyc::KEYC_MOUSEDRAG9_BORDER as u64,
                                    where_::Nowhere => key,
                                };
                            }
                            crate::MOUSE_BUTTON_10 => {
                                key = match where_ {
                                    where_::Pane => keyc::KEYC_MOUSEDRAG10_PANE as u64,
                                    where_::Status => keyc::KEYC_MOUSEDRAG10_STATUS as u64,
                                    where_::StatusLeft => keyc::KEYC_MOUSEDRAG10_STATUS_LEFT as u64,
                                    where_::StatusRight => {
                                        keyc::KEYC_MOUSEDRAG10_STATUS_RIGHT as u64
                                    }
                                    where_::StatusDefault => {
                                        keyc::KEYC_MOUSEDRAG10_STATUS_DEFAULT as u64
                                    }
                                    where_::Border => keyc::KEYC_MOUSEDRAG10_BORDER as u64,
                                    where_::Nowhere => key,
                                };
                            }
                            crate::MOUSE_BUTTON_11 => {
                                key = match where_ {
                                    where_::Pane => keyc::KEYC_MOUSEDRAG11_PANE as u64,
                                    where_::Status => keyc::KEYC_MOUSEDRAG11_STATUS as u64,
                                    where_::StatusLeft => keyc::KEYC_MOUSEDRAG11_STATUS_LEFT as u64,
                                    where_::StatusRight => {
                                        keyc::KEYC_MOUSEDRAG11_STATUS_RIGHT as u64
                                    }
                                    where_::StatusDefault => {
                                        keyc::KEYC_MOUSEDRAG11_STATUS_DEFAULT as u64
                                    }
                                    where_::Border => keyc::KEYC_MOUSEDRAG11_BORDER as u64,
                                    where_::Nowhere => key,
                                };
                            }
                            _ => (),
                        }
                    }

                    // Begin a drag by setting the flag to a non-zero value that
                    // corresponds to the mouse button in use.
                    (*c).tty.mouse_drag_flag = MOUSE_BUTTONS(b) as i32 + 1;
                }
                type_::Wheel => {
                    if MOUSE_BUTTONS(b) == MOUSE_WHEEL_UP {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_WHEELUP_PANE as u64,
                            where_::Status => keyc::KEYC_WHEELUP_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_WHEELUP_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_WHEELUP_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_WHEELUP_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_WHEELUP_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    } else {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_WHEELDOWN_PANE as u64,
                            where_::Status => keyc::KEYC_WHEELDOWN_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_WHEELDOWN_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_WHEELDOWN_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_WHEELDOWN_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_WHEELDOWN_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                }
                type_::Up => {
                    match MOUSE_BUTTONS(b) {
                        crate::MOUSE_BUTTON_1 => {
                            key = match where_ {
                                where_::Pane => keyc::KEYC_MOUSEUP1_PANE as u64,
                                where_::Status => keyc::KEYC_MOUSEUP1_STATUS as u64,
                                where_::StatusLeft => keyc::KEYC_MOUSEUP1_STATUS_LEFT as u64,
                                where_::StatusRight => keyc::KEYC_MOUSEUP1_STATUS_RIGHT as u64,
                                where_::StatusDefault => keyc::KEYC_MOUSEUP1_STATUS_DEFAULT as u64,
                                where_::Border => keyc::KEYC_MOUSEUP1_BORDER as u64,
                                where_::Nowhere => key,
                            };
                        }
                        crate::MOUSE_BUTTON_2 => {
                            key = match where_ {
                                where_::Pane => keyc::KEYC_MOUSEUP2_PANE as u64,
                                where_::Status => keyc::KEYC_MOUSEUP2_STATUS as u64,
                                where_::StatusLeft => keyc::KEYC_MOUSEUP2_STATUS_LEFT as u64,
                                where_::StatusRight => keyc::KEYC_MOUSEUP2_STATUS_RIGHT as u64,
                                where_::StatusDefault => keyc::KEYC_MOUSEUP2_STATUS_DEFAULT as u64,
                                where_::Border => keyc::KEYC_MOUSEUP2_BORDER as u64,
                                where_::Nowhere => key,
                            };
                        }
                        crate::MOUSE_BUTTON_3 => {
                            key = match where_ {
                                where_::Pane => keyc::KEYC_MOUSEUP3_PANE as u64,
                                where_::Status => keyc::KEYC_MOUSEUP3_STATUS as u64,
                                where_::StatusLeft => keyc::KEYC_MOUSEUP3_STATUS_LEFT as u64,
                                where_::StatusRight => keyc::KEYC_MOUSEUP3_STATUS_RIGHT as u64,
                                where_::StatusDefault => keyc::KEYC_MOUSEUP3_STATUS_DEFAULT as u64,
                                where_::Border => keyc::KEYC_MOUSEUP3_BORDER as u64,
                                where_::Nowhere => key,
                            };
                        }
                        crate::MOUSE_BUTTON_6 => {
                            key = match where_ {
                                where_::Pane => keyc::KEYC_MOUSEUP6_PANE as u64,
                                where_::Status => keyc::KEYC_MOUSEUP6_STATUS as u64,
                                where_::StatusLeft => keyc::KEYC_MOUSEUP6_STATUS_LEFT as u64,
                                where_::StatusRight => keyc::KEYC_MOUSEUP6_STATUS_RIGHT as u64,
                                where_::StatusDefault => keyc::KEYC_MOUSEUP6_STATUS_DEFAULT as u64,
                                where_::Border => keyc::KEYC_MOUSEUP6_BORDER as u64,
                                where_::Nowhere => key,
                            };
                        }
                        crate::MOUSE_BUTTON_7 => {
                            key = match where_ {
                                where_::Pane => keyc::KEYC_MOUSEUP7_PANE as u64,
                                where_::Status => keyc::KEYC_MOUSEUP7_STATUS as u64,
                                where_::StatusLeft => keyc::KEYC_MOUSEUP7_STATUS_LEFT as u64,
                                where_::StatusRight => keyc::KEYC_MOUSEUP7_STATUS_RIGHT as u64,
                                where_::StatusDefault => keyc::KEYC_MOUSEUP7_STATUS_DEFAULT as u64,
                                where_::Border => keyc::KEYC_MOUSEUP7_BORDER as u64,
                                where_::Nowhere => key,
                            };
                        }
                        crate::MOUSE_BUTTON_8 => {
                            key = match where_ {
                                where_::Pane => keyc::KEYC_MOUSEUP8_PANE as u64,
                                where_::Status => keyc::KEYC_MOUSEUP8_STATUS as u64,
                                where_::StatusLeft => keyc::KEYC_MOUSEUP8_STATUS_LEFT as u64,
                                where_::StatusRight => keyc::KEYC_MOUSEUP8_STATUS_RIGHT as u64,
                                where_::StatusDefault => keyc::KEYC_MOUSEUP8_STATUS_DEFAULT as u64,
                                where_::Border => keyc::KEYC_MOUSEUP8_BORDER as u64,
                                where_::Nowhere => key,
                            };
                        }
                        crate::MOUSE_BUTTON_9 => {
                            key = match where_ {
                                where_::Pane => keyc::KEYC_MOUSEUP9_PANE as u64,
                                where_::Status => keyc::KEYC_MOUSEUP9_STATUS as u64,
                                where_::StatusLeft => keyc::KEYC_MOUSEUP9_STATUS_LEFT as u64,
                                where_::StatusRight => keyc::KEYC_MOUSEUP9_STATUS_RIGHT as u64,
                                where_::StatusDefault => keyc::KEYC_MOUSEUP9_STATUS_DEFAULT as u64,
                                where_::Border => keyc::KEYC_MOUSEUP9_BORDER as u64,
                                where_::Nowhere => key,
                            };
                        }
                        crate::MOUSE_BUTTON_10 => {
                            // TODO why is this mouseup1 and not mouse up 10, is that a typo?
                            key = match where_ {
                                where_::Pane => keyc::KEYC_MOUSEUP1_PANE as u64,
                                where_::Status => keyc::KEYC_MOUSEUP1_STATUS as u64,
                                where_::StatusLeft => keyc::KEYC_MOUSEUP1_STATUS_LEFT as u64,
                                where_::StatusRight => keyc::KEYC_MOUSEUP1_STATUS_RIGHT as u64,
                                where_::StatusDefault => keyc::KEYC_MOUSEUP1_STATUS_DEFAULT as u64,
                                where_::Border => keyc::KEYC_MOUSEUP1_BORDER as u64,
                                where_::Nowhere => key,
                            };
                        }
                        crate::MOUSE_BUTTON_11 => {
                            key = match where_ {
                                where_::Pane => keyc::KEYC_MOUSEUP11_PANE as u64,
                                where_::Status => keyc::KEYC_MOUSEUP11_STATUS as u64,
                                where_::StatusLeft => keyc::KEYC_MOUSEUP11_STATUS_LEFT as u64,
                                where_::StatusRight => keyc::KEYC_MOUSEUP11_STATUS_RIGHT as u64,
                                where_::StatusDefault => keyc::KEYC_MOUSEUP11_STATUS_DEFAULT as u64,
                                where_::Border => keyc::KEYC_MOUSEUP11_BORDER as u64,
                                where_::Nowhere => key,
                            };
                        }
                        _ => (),
                    }
                }
                type_::Down => match MOUSE_BUTTONS(b) {
                    crate::MOUSE_BUTTON_1 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDOWN1_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDOWN1_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDOWN1_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDOWN1_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_MOUSEDOWN1_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_MOUSEDOWN1_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_2 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDOWN2_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDOWN2_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDOWN2_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDOWN2_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_MOUSEDOWN2_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_MOUSEDOWN2_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_3 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDOWN3_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDOWN3_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDOWN3_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDOWN3_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_MOUSEDOWN3_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_MOUSEDOWN3_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_6 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDOWN6_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDOWN6_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDOWN6_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDOWN6_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_MOUSEDOWN6_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_MOUSEDOWN6_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_7 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDOWN7_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDOWN7_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDOWN7_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDOWN7_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_MOUSEDOWN7_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_MOUSEDOWN7_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_8 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDOWN8_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDOWN8_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDOWN8_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDOWN8_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_MOUSEDOWN8_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_MOUSEDOWN8_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_9 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDOWN9_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDOWN9_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDOWN9_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDOWN9_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_MOUSEDOWN9_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_MOUSEDOWN9_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_10 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDOWN10_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDOWN10_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDOWN10_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDOWN10_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_MOUSEDOWN10_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_MOUSEDOWN10_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_11 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_MOUSEDOWN11_PANE as u64,
                            where_::Status => keyc::KEYC_MOUSEDOWN11_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_MOUSEDOWN11_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_MOUSEDOWN11_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_MOUSEDOWN11_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_MOUSEDOWN11_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    _ => (),
                },
                type_::Second => match MOUSE_BUTTONS(b) {
                    crate::MOUSE_BUTTON_1 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_SECONDCLICK1_PANE as u64,
                            where_::Status => keyc::KEYC_SECONDCLICK1_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_SECONDCLICK1_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_SECONDCLICK1_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_SECONDCLICK1_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_SECONDCLICK1_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_2 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_SECONDCLICK2_PANE as u64,
                            where_::Status => keyc::KEYC_SECONDCLICK2_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_SECONDCLICK2_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_SECONDCLICK2_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_SECONDCLICK2_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_SECONDCLICK2_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_3 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_SECONDCLICK3_PANE as u64,
                            where_::Status => keyc::KEYC_SECONDCLICK3_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_SECONDCLICK3_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_SECONDCLICK3_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_SECONDCLICK3_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_SECONDCLICK3_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_6 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_SECONDCLICK6_PANE as u64,
                            where_::Status => keyc::KEYC_SECONDCLICK6_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_SECONDCLICK6_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_SECONDCLICK6_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_SECONDCLICK6_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_SECONDCLICK6_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_7 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_SECONDCLICK7_PANE as u64,
                            where_::Status => keyc::KEYC_SECONDCLICK7_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_SECONDCLICK7_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_SECONDCLICK7_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_SECONDCLICK7_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_SECONDCLICK7_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_8 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_SECONDCLICK8_PANE as u64,
                            where_::Status => keyc::KEYC_SECONDCLICK8_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_SECONDCLICK8_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_SECONDCLICK8_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_SECONDCLICK8_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_SECONDCLICK8_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_9 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_SECONDCLICK9_PANE as u64,
                            where_::Status => keyc::KEYC_SECONDCLICK9_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_SECONDCLICK9_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_SECONDCLICK9_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_SECONDCLICK9_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_SECONDCLICK9_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_10 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_SECONDCLICK10_PANE as u64,
                            where_::Status => keyc::KEYC_SECONDCLICK10_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_SECONDCLICK10_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_SECONDCLICK10_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_SECONDCLICK10_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_SECONDCLICK10_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_11 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_SECONDCLICK11_PANE as u64,
                            where_::Status => keyc::KEYC_SECONDCLICK11_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_SECONDCLICK11_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_SECONDCLICK11_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_SECONDCLICK11_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_SECONDCLICK11_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    _ => (),
                },
                type_::Double => match MOUSE_BUTTONS(b) {
                    crate::MOUSE_BUTTON_1 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_DOUBLECLICK1_PANE as u64,
                            where_::Status => keyc::KEYC_DOUBLECLICK1_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_DOUBLECLICK1_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_DOUBLECLICK1_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_DOUBLECLICK1_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_DOUBLECLICK1_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_2 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_DOUBLECLICK2_PANE as u64,
                            where_::Status => keyc::KEYC_DOUBLECLICK2_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_DOUBLECLICK2_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_DOUBLECLICK2_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_DOUBLECLICK2_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_DOUBLECLICK2_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_3 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_DOUBLECLICK3_PANE as u64,
                            where_::Status => keyc::KEYC_DOUBLECLICK3_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_DOUBLECLICK3_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_DOUBLECLICK3_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_DOUBLECLICK3_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_DOUBLECLICK3_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_6 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_DOUBLECLICK6_PANE as u64,
                            where_::Status => keyc::KEYC_DOUBLECLICK6_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_DOUBLECLICK6_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_DOUBLECLICK6_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_DOUBLECLICK6_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_DOUBLECLICK6_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_7 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_DOUBLECLICK7_PANE as u64,
                            where_::Status => keyc::KEYC_DOUBLECLICK7_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_DOUBLECLICK7_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_DOUBLECLICK7_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_DOUBLECLICK7_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_DOUBLECLICK7_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_8 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_DOUBLECLICK8_PANE as u64,
                            where_::Status => keyc::KEYC_DOUBLECLICK8_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_DOUBLECLICK8_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_DOUBLECLICK8_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_DOUBLECLICK8_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_DOUBLECLICK8_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_9 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_DOUBLECLICK9_PANE as u64,
                            where_::Status => keyc::KEYC_DOUBLECLICK9_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_DOUBLECLICK9_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_DOUBLECLICK9_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_DOUBLECLICK9_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_DOUBLECLICK9_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_10 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_DOUBLECLICK10_PANE as u64,
                            where_::Status => keyc::KEYC_DOUBLECLICK10_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_DOUBLECLICK10_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_DOUBLECLICK10_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_DOUBLECLICK10_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_DOUBLECLICK10_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_11 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_DOUBLECLICK11_PANE as u64,
                            where_::Status => keyc::KEYC_DOUBLECLICK11_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_DOUBLECLICK11_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_DOUBLECLICK11_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_DOUBLECLICK11_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_DOUBLECLICK11_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    _ => (),
                },
                type_::Triple => match MOUSE_BUTTONS(b) {
                    crate::MOUSE_BUTTON_1 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_TRIPLECLICK1_PANE as u64,
                            where_::Status => keyc::KEYC_TRIPLECLICK1_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_TRIPLECLICK1_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_TRIPLECLICK1_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_TRIPLECLICK1_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_TRIPLECLICK1_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_2 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_TRIPLECLICK2_PANE as u64,
                            where_::Status => keyc::KEYC_TRIPLECLICK2_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_TRIPLECLICK2_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_TRIPLECLICK2_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_TRIPLECLICK2_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_TRIPLECLICK2_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_3 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_TRIPLECLICK3_PANE as u64,
                            where_::Status => keyc::KEYC_TRIPLECLICK3_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_TRIPLECLICK3_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_TRIPLECLICK3_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_TRIPLECLICK3_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_TRIPLECLICK3_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_6 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_TRIPLECLICK6_PANE as u64,
                            where_::Status => keyc::KEYC_TRIPLECLICK6_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_TRIPLECLICK6_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_TRIPLECLICK6_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_TRIPLECLICK6_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_TRIPLECLICK6_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_7 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_TRIPLECLICK7_PANE as u64,
                            where_::Status => keyc::KEYC_TRIPLECLICK7_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_TRIPLECLICK7_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_TRIPLECLICK7_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_TRIPLECLICK7_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_TRIPLECLICK7_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_8 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_TRIPLECLICK8_PANE as u64,
                            where_::Status => keyc::KEYC_TRIPLECLICK8_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_TRIPLECLICK8_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_TRIPLECLICK8_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_TRIPLECLICK8_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_TRIPLECLICK8_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_9 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_TRIPLECLICK9_PANE as u64,
                            where_::Status => keyc::KEYC_TRIPLECLICK9_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_TRIPLECLICK9_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_TRIPLECLICK9_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_TRIPLECLICK9_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_TRIPLECLICK9_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_10 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_TRIPLECLICK10_PANE as u64,
                            where_::Status => keyc::KEYC_TRIPLECLICK10_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_TRIPLECLICK10_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_TRIPLECLICK10_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_TRIPLECLICK10_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_TRIPLECLICK10_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    crate::MOUSE_BUTTON_11 => {
                        key = match where_ {
                            where_::Pane => keyc::KEYC_TRIPLECLICK11_PANE as u64,
                            where_::Status => keyc::KEYC_TRIPLECLICK11_STATUS as u64,
                            where_::StatusLeft => keyc::KEYC_TRIPLECLICK11_STATUS_LEFT as u64,
                            where_::StatusRight => keyc::KEYC_TRIPLECLICK11_STATUS_RIGHT as u64,
                            where_::StatusDefault => keyc::KEYC_TRIPLECLICK11_STATUS_DEFAULT as u64,
                            where_::Border => keyc::KEYC_TRIPLECLICK11_BORDER as u64,
                            where_::Nowhere => key,
                        };
                    }
                    _ => (),
                },
            }

            if key == KEYC_UNKNOWN {
                return KEYC_UNKNOWN;
            }
        } // out:

        // Apply modifiers if any.
        if b & MOUSE_MASK_META != 0 {
            key |= KEYC_META;
        }
        if b & MOUSE_MASK_CTRL != 0 {
            key |= KEYC_CTRL;
        }
        if b & MOUSE_MASK_SHIFT != 0 {
            key |= KEYC_SHIFT;
        }

        if log_get_level() != 0 {
            log_debug!("mouse key is {}", key_string_lookup_key(key, 1));
        }

        key
    }
}

/// Track bracketed paste. The start and end keys turn it on and off and
/// are handled as ordinary keys. Returns whether `key` is inside a paste.
pub unsafe fn server_client_is_bracket_paste(c: *mut client, key: key_code) -> bool {
    unsafe {
        if key & KEYC_MASK_KEY == keyc::KEYC_PASTE_START as u64 {
            (*c).flags |= client_flag::BRACKETPASTING;
            log_debug!("{}: bracket paste on", _s((*c).name));
            return false;
        }

        if key & KEYC_MASK_KEY == keyc::KEYC_PASTE_END as u64 {
            (*c).flags &= !client_flag::BRACKETPASTING;
            log_debug!("{}: bracket paste off", _s((*c).name));
            return false;
        }

        (*c).flags.intersects(client_flag::BRACKETPASTING)
    }
}

/// Is this fast enough to probably be a paste? Keys that come quicker
/// than assume-paste-time after the previous one are treated as pasted
/// from the second one on. Not used when the terminal supports bracketed
/// paste, which says exactly what is pasted.
pub unsafe fn server_client_is_assume_paste(c: *mut client) -> bool {
    unsafe {
        let s = client_get_session(c);
        if (*c).flags.intersects(client_flag::BRACKETPASTING) {
            return false;
        }
        let t = options_get_number_((*s).options, "assume-paste-time");
        if t == 0 {
            return false;
        }
        if tty_term_has((*c).tty.term(), tty_code_code::TTYC_ENBP) {
            return false;
        }

        let mut tv: timeval = zeroed();
        timersub(&raw const (*c).activity_time, &raw const (*c).last_activity_time, &raw mut tv);
        if tv.tv_sec == 0 && (tv.tv_usec as i64) < t * 1000 {
            if (*c).flags.intersects(client_flag::ASSUMEPASTING) {
                return true;
            }
            (*c).flags |= client_flag::ASSUMEPASTING;
            log_debug!("{}: assume paste on", _s((*c).name));
            return false;
        }
        if (*c).flags.intersects(client_flag::ASSUMEPASTING) {
            (*c).flags &= !client_flag::ASSUMEPASTING;
            log_debug!("{}: assume paste off", _s((*c).name));
        }
        false
    }
}

/// Has the latest client changed?
pub unsafe fn server_client_update_latest(c: *mut client) {
    unsafe {
        if client_get_session(c).is_null() {
            return;
        }
        let w = winlink_window((*client_get_session(c)).curw_id());

        if (*w).latest == Some((*c).id) {
            return;
        }
        (*w).latest = Some((*c).id);

        if window_size_option::try_from(options_get_number_((*w).options, "window-size") as i32)
            == Ok(window_size_option::WINDOW_SIZE_LATEST)
        {
            recalculate_size(w, 0);
        }

        events_fire_client("client-active", c);
    }
}

/// Handle data key input from client. This owns and can modify the key event it is given and is responsible for freeing it.
pub unsafe fn server_client_key_callback(item: *mut cmdq_item, data: *mut c_void) -> cmd_retval {
    unsafe {
        let event = data as *mut key_event;
        // A client named by the event that is gone does nothing, as C's
        // dead client (unattached) did.
        let ec = match (*event).client {
            Some(id) => match client_from_id(id) {
                Some(ec) => ec,
                None => {
                    key_event_free(event);
                    return cmd_retval::CMD_RETURN_NORMAL;
                }
            },
            None => null_mut(),
        };
        let c = if ec.is_null() { cmdq_get_client(item) } else { ec };
        let mut key = (*event).key;
        let m = &raw mut (*event).m;
        let s = client_get_session(c);

        let _tv: libc::timeval = zeroed();
        let mut bd: Option<KeyBinding>;
        let mut table: KeyTableRef;
        let mut first: KeyTableRef;
        let wme: *mut window_mode_entry;
        let mut fs: cmd_find_state = zeroed();
        let wl: Option<WinlinkId>;
        let wp: *mut window_pane;

        let xtimeout: i32;
        let mut flags: client_flag;
        let mut prefix_delay: u64;
        let mut key0: key_code;
        let mut prefix: key_code;
        let mut prefix2: key_code;
        let mut paste = false;

        'out: {
            'forward_key: {
                // Check the client is good to accept input.
                if s.is_null() || (*c).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
                    break 'out;
                }
                wl = (*s).curw_id();

                // Update the activity timer.
                (*c).last_activity_time = (*c).activity_time;
                if libc::gettimeofday(&raw mut (*c).activity_time, null_mut()) != 0 {
                    fatal("gettimeofday failed");
                }
                session_update_activity(s, &raw mut (*c).activity_time);

                // Check for mouse keys.
                (*m).valid = false;
                if key == keyc::KEYC_MOUSE as u64 || key == keyc::KEYC_DOUBLECLICK as u64 {
                    if (*c).flags.intersects(client_flag::READONLY) {
                        break 'out;
                    }
                    key = server_client_check_mouse(c, event);
                    if key == KEYC_UNKNOWN {
                        break 'out;
                    }

                    (*m).valid = true;
                    (*m).key = key;

                    // Mouse drag is in progress, so fire the callback (now that
                    // the mouse event is valid).
                    if (key & KEYC_MASK_KEY) == keyc::KEYC_DRAGGING as u64 {
                        match (*c).tty.mouse_drag {
                            Some(MouseDrag::ResizePane) => {
                                crate::cmd_::cmd_resize_pane::cmd_resize_pane_mouse_update(c, m);
                            }
                            Some(MouseDrag::CopySelection) => window_copy_drag_update(c, m),
                            None => unreachable!("a drag in progress has an update"),
                        }
                        break 'out;
                    }
                    (*event).key = key;
                }

                // Find affected pane.
                if !KEYC_IS_MOUSE(key)
                    || cmd_find_from_mouse(&raw mut fs, m, cmd_find_flags::empty()) != 0
                {
                    cmd_find_from_client(&raw mut fs, c, cmd_find_flags::empty());
                }
                wp = fs.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

                // Forward mouse keys if disabled.
                if KEYC_IS_MOUSE(key) && options_get_number_((*s).options, "mouse") == 0 {
                    break 'forward_key;
                }

                // Write pasted text to the pane as it was received, without
                // key processing, so it cannot be read as key sequences.
                if server_client_is_bracket_paste(c, key) {
                    paste = true;
                    break 'forward_key;
                }
                if !KEYC_IS_MOUSE(key)
                    && key != keyc::KEYC_FOCUS_IN as u64
                    && key != keyc::KEYC_FOCUS_OUT as u64
                    && (!key & KEYC_SENT) != 0
                    && server_client_is_assume_paste(c)
                {
                    paste = true;
                    break 'forward_key;
                }

                // Focus events are not keys and cannot be bound, so they
                // go to the pane without ending a prefix or a repeat.
                if key == keyc::KEYC_FOCUS_IN as u64 || key == keyc::KEYC_FOCUS_OUT as u64 {
                    break 'forward_key;
                }

                // Work out the current key table. If the pane is in a mode, use
                // the mode table instead of the default key table.
                table = if server_client_is_default_key_table(c, &(*c).keytable)
                    && !wp.is_null()
                    && ({
                        wme = (*wp).modes.first().copied().unwrap_or(null_mut());
                        !wme.is_null()
                    })
                    && (*(*wme).mode).key_table.is_some()
                {
                    let name = (*(*wme).mode).key_table.unwrap()(wme);
                    KeyTableRef::get_or_create(CStr::from_ptr(name.cast()).to_bytes())
                } else {
                    (*c).keytable.clone()
                };
                first = table.clone();

                'table_changed: loop {
                    // The prefix always takes precedence and forces a switch to the prefix
                    // table, unless we are already there.
                    prefix = options_get_number_((*s).options, "prefix") as key_code;
                    prefix2 = options_get_number_((*s).options, "prefix2") as key_code;
                    key0 = key & (KEYC_MASK_KEY | KEYC_MASK_MODIFIERS);
                    if (key0 == (prefix & (KEYC_MASK_KEY | KEYC_MASK_MODIFIERS))
                        || key0 == (prefix2 & (KEYC_MASK_KEY | KEYC_MASK_MODIFIERS)))
                        && !table.is(b"prefix")
                    {
                        server_client_set_key_table(c, Some(b"prefix"));
                        server_status_client(c);
                        break 'out;
                    }
                    flags = (*c).flags;

                    'try_again: loop {
                        /* Log key table. */
                        if wp.is_null() {
                            log_debug!("key table {} (no pane)", table.name_lossy());
                        } else {
                            log_debug!("key table {} (pane %%{})", table.name_lossy(), (*wp).id);
                        }
                        if (*c).flags.intersects(client_flag::REPEAT) {
                            log_debug!("currently repeating");
                        }

                        bd = key_bindings_get(&table, key0);

                        /*
                         * If prefix-timeout is enabled and we're in the prefix table, see if
                         * the timeout has been exceeded. Revert to the root table if so.
                         */
                        prefix_delay = options_get_number_(GLOBAL_OPTIONS, "prefix-timeout") as u64;
                        if prefix_delay > 0
                            && table.is(b"prefix")
                            && server_client_key_table_activity_diff(c) > prefix_delay
                        {
                            if bd.as_ref().is_some_and(|bd| bd.repeat)
                                && (*c).flags.intersects(client_flag::REPEAT)
                            {
                                log_debug!("prefix timeout ignored, repeat is active");
                            } else {
                                log_debug!("prefix timeout exceeded");
                                server_client_set_key_table(c, None);
                                table = (*c).keytable.clone();
                                first = (*c).keytable.clone();
                                server_status_client(c);
                                continue 'table_changed;
                            }
                        } /*
                         * If repeating is active and this is a repeating binding,
                         * ignore the timeout.
                         */

                        /* Try to see if there is a key binding in the current table. */
                        if let Some(bd) = bd {
                            /*
                             * Key was matched in this table. If currently repeating but a
                             * non-repeating binding was found, stop repeating and try
                             * again in the root table.
                             */
                            if (*c).flags.intersects(client_flag::REPEAT) && !bd.repeat
                            {
                                log_debug!(
                                    "found in key table {} (not repeating)",
                                    table.name_lossy()
                                );
                                server_client_set_key_table(c, None);
                                table = (*c).keytable.clone();
                                first = (*c).keytable.clone();
                                (*c).flags &= !client_flag::REPEAT;
                                server_status_client(c);
                                continue 'table_changed;
                            }
                            log_debug!("found in key table {}", table.name_lossy());

                            // bd is a copy holding its own reference to the
                            // command list, so it stays valid whatever the
                            // binding runs.

                            /*
                             * If this is a repeating key, start the timer. Otherwise reset
                             * the client back to the root table.
                             */
                            xtimeout = server_client_repeat_time(
                                bd.repeat,
                                bd.key,
                                options_get_number_((*s).options, "repeat-time") as u32,
                                options_get_number_((*s).options, "initial-repeat-time") as u32,
                                (*c).flags.intersects(client_flag::REPEAT),
                                (*c).last_key,
                            ) as i32;
                            if xtimeout != 0 {
                                (*c).flags |= client_flag::REPEAT;
                                (*c).last_key = bd.key;

                                (*c).repeat_timer = None;
                                let cid = (*c).id;
                                (*c).repeat_timer = timer_add(
                                    Duration::from_millis(xtimeout as u64),
                                    Box::new(move || server_client_repeat_timer_fire(cid)),
                                );
                            } else {
                                (*c).flags &= !client_flag::REPEAT;
                                server_client_set_key_table(c, None);
                            }
                            server_status_client(c);

                            /* Execute the key binding. */
                            key_bindings_dispatch(&bd, item, c, event, &raw mut fs);
                            break 'out;
                        }

                        /*
                         * No match, try the ANY key.
                         */
                        if key0 != keyc::KEYC_ANY as u64 {
                            key0 = keyc::KEYC_ANY as u64;
                            continue 'try_again;
                        }

                        /*
                         * Binding movement keys is useless since we only turn them on when the
                         * application requests, so don't let them exit the prefix table.
                         */
                        if key == keyc::KEYC_MOUSEMOVE_PANE as u64
                            || key == keyc::KEYC_MOUSEMOVE_STATUS as u64
                            || key == keyc::KEYC_MOUSEMOVE_STATUS_LEFT as u64
                            || key == keyc::KEYC_MOUSEMOVE_STATUS_RIGHT as u64
                            || key == keyc::KEYC_MOUSEMOVE_STATUS_DEFAULT as u64
                            || key == keyc::KEYC_MOUSEMOVE_BORDER as u64
                        {
                            break 'forward_key;
                        }

                        /*
                         * No match in this table. If not in the root table or if repeating
                         * switch the client back to the root table and try again.
                         */
                        log_debug!("not found in key table {}", table.name_lossy());
                        if !server_client_is_default_key_table(c, &table)
                            || (*c).flags.intersects(client_flag::REPEAT)
                        {
                            log_debug!("trying in root table");
                            server_client_set_key_table(c, None);
                            table = (*c).keytable.clone();
                            if (*c).flags.intersects(client_flag::REPEAT) {
                                first = table.clone();
                            }
                            (*c).flags &= !client_flag::REPEAT;
                            server_status_client(c);
                            continue 'table_changed;
                        }

                        /*
                         * No match in the root table either. If this wasn't the first table
                         * tried, don't pass the key to the pane.
                         */
                        if first.id != table.id && !flags.intersects(client_flag::REPEAT) {
                            server_client_set_key_table(c, None);
                            server_status_client(c);
                            break 'out;
                        }

                        break;
                    } // 'try_again
                    break;
                } // 'table_changed
            } // forward_key:
            if (*c).flags.intersects(client_flag::READONLY) {
                break 'out;
            }
            if paste {
                if !(*event).buf.is_null() && !wp.is_null() {
                    let buf = std::slice::from_raw_parts((*event).buf, (*event).len);
                    window_pane_paste(wp, key, buf);
                }
                key = KEYC_NONE;
                break 'out;
            }
            if !wp.is_null() {
                window_pane_key(wp, c, s, wl, key, m);
            }
        } // 'out:
        if !s.is_null() && key != keyc::KEYC_FOCUS_OUT as u64 {
            server_client_update_latest(c);
        }
        key_event_free(event);
        cmd_retval::CMD_RETURN_NORMAL
    }
}

/// Free a key event and the bytes it was read from.
pub unsafe fn key_event_free(event: *mut key_event) {
    unsafe {
        free_((*event).buf);
        free_(event);
    }
}

/// Handle a key event. Returns 1 if the event was queued and is now owned
/// by the queue, 0 if the caller still owns it.
pub unsafe fn server_client_handle_key(c: *mut client, event: *mut key_event) -> i32 {
    unsafe { server_client_handle_key0(c, event, null_mut()).is_some() as i32 }
}

/// Handle a key event like `server_client_handle_key`, but queue it after
/// `after` instead of at the end of the client's queue, so it runs in order
/// with the commands around it. Returns the queued item, or None if the
/// caller still owns the event.
pub unsafe fn server_client_handle_key_after(
    c: *mut client,
    event: *mut key_event,
    after: *mut cmdq_item,
) -> Option<*mut cmdq_item> {
    unsafe { server_client_handle_key0(c, event, after) }
}

/// Passes a key to the menu of the client's window, if it has one
/// (`server_client_handle_menu_key`). A mouse position is moved into
/// the window: from the client's view, past the status lines, and off
/// the window (`u32::MAX`) on a status line. Returns whether the menu
/// took the key.
///
/// # Safety
/// `c` must be a valid client with a session and `event` a valid event.
unsafe fn server_client_handle_menu_key(c: *mut client, event: *mut key_event) -> bool {
    unsafe {
        let w = winlink_window((*client_get_session(c)).curw_id());
        let Some(md) = window_menu(w) else {
            return false;
        };

        let mut new_event = key_event {
            client: (*event).client,
            key: (*event).key,
            m: (*event).m,
            buf: null_mut(),
            len: 0,
        };
        if KEYC_IS_MOUSE((*event).key) {
            let m = &mut new_event.m;
            m.statusat = status_at_line(c);
            m.statuslines = status_line_size(c);

            let (mut ox, mut oy, mut sx, mut sy) = (0, 0, 0, 0);
            tty_window_offset(&raw mut (*c).tty, &mut ox, &mut oy, &mut sx, &mut sy);
            m.x = m.x.wrapping_add(ox);
            if m.statusat == 0 {
                if m.y < m.statuslines {
                    (m.x, m.y) = (u32::MAX, u32::MAX);
                } else {
                    m.y = m.y - m.statuslines + oy;
                }
            } else if m.statusat > 0 && m.y >= m.statusat as u32 {
                (m.x, m.y) = (u32::MAX, u32::MAX);
            } else {
                m.y += oy;
            }
        }

        if menu_key(c, md, &new_event) == 1 {
            menu_close(w);
        }
        true
    }
}

unsafe fn server_client_handle_key0(
    c: *mut client,
    event: *mut key_event,
    after: *mut cmdq_item,
) -> Option<*mut cmdq_item> {
    unsafe {
        let s = client_get_session(c);

        // Check the client is good to accept input.
        if s.is_null() || (*c).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
            return None;
        }

        // Key presses in overlay mode and the command prompt are a special
        // case. The queue might be blocked so they need to be processed
        // immediately rather than queued.
        if !(*c).flags.intersects(client_flag::READONLY) {
            if (*c).message_string.is_some() {
                if (*c).message_ignore_keys != 0 {
                    return None;
                }
                status_message_clear(NonNull::new_unchecked(c));
            }
            if let Some(done) = crate::overlay::overlay_key(c, event) {
                match done {
                    0 => return None,
                    1 => {
                        server_client_clear_overlay(c);
                        return None;
                    }
                    _ => (),
                }
            }
            server_client_clear_overlay(c);
            if server_client_handle_menu_key(c, event) {
                return None;
            }
            // A key the prompt did not use, or a cursor key that left an
            // incremental prompt, goes on to the key bindings.
            if (*c).prompt.is_some()
                && matches!(
                    status_prompt_key(c, (*event).key, &raw const (*event).m),
                    KeyResult::Handled | KeyResult::Close
                )
            {
                return None;
            }

            // Then a pane prompt: the active pane's, or the first visible
            // pane with one. A pane prompt keeps cursor keys, and mouse
            // keys it does not use go nowhere.
            let w = winlink_window((*s).curw_id());
            let mut wp = (*w).active.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
            if wp.is_null() || !pane_prompt::window_pane_has_prompt(wp) {
                wp = (*w)
                    .panes
                    .iter()
                    .copied()
                    .find(|&p| pane_prompt::window_pane_has_prompt(p) && window_pane_visible(p))
                    .unwrap_or(null_mut());
            }
            if !wp.is_null() && pane_prompt::window_pane_has_prompt(wp) && window_pane_visible(wp) {
                match pane_prompt::window_pane_prompt_key(wp, c, (*event).key, &raw const (*event).m) {
                    KeyResult::Handled | KeyResult::Close | KeyResult::Move => return None,
                    KeyResult::NotHandled if KEYC_IS_MOUSE((*event).key) => return None,
                    KeyResult::NotHandled => {}
                }
            }
        }

        // Add the key to the queue so it happens after any commands queued by previous keys.
        let item = cmdq_get_callback!(server_client_key_callback, event.cast());
        if !after.is_null() {
            (*event).client = Some((*c).id);
            return Some(cmdq_insert_after(after, item.as_ptr()));
        }
        cmdq_append(c, item.as_ptr());
        Some(item.as_ptr())
    }
}

/// Client functions that need to happen every loop.
pub unsafe fn server_client_loop() {
    unsafe {
        // Check for window resize. This is done before redrawing.
        for w in windows_iter() {
            server_client_check_window_resize(w);
        }

        // Notify modes that pane styles may have changed.
        for w in windows_iter() {
            for &wp in &(*w).panes.clone() {
                if (*wp).flags.intersects(window_pane_flags::PANE_STYLECHANGED)
                    && let Some(wme) = (*wp).modes.first().copied().and_then(NonNull::new)
                    && let Some(style_changed) = (*wme.as_ptr()).mode.as_ref().unwrap().style_changed
                {
                    style_changed(wme);
                }
            }
        }

        // Check clients.
        for c in clients_iter() {
            server_client_check_exit(c, false);
            if !client_get_session(c).is_null() {
                server_client_check_modes(c);
                server_client_check_redraw(c);
                server_client_reset_state(c);
            }
        }

        // Any windows will have been redrawn as part of clients, so clear their flags now.
        for w in windows_iter() {
            for &wp in &(*w).panes {
                if (*wp).fd != -1 {
                    server_client_check_pane_resize(wp);
                    server_client_check_pane_buffer(wp);
                }
                (*wp).flags &= !(window_pane_flags::PANE_REDRAW | window_pane_flags::PANE_ACTIVITY);
            }
            check_window_name(w);
        }

        // Send theme updates.
        for w in windows_iter() {
            for &wp in &(*w).panes.clone() {
                window_pane_send_theme_update(wp);
            }
        }
    }
}

/// Check if window needs to be resized.
pub unsafe fn server_client_check_window_resize(w: *mut window) {
    unsafe {
        if !(*w).flags.intersects(window_flag::RESIZE) {
            return;
        }

        // Only a window that is current in an attached session is
        // resized now (C's loop ends with wl NULL otherwise).
        let shown = (*w).winlinks().into_iter().any(|wl| {
            let s = session_from_id(wl.session).unwrap_or(null_mut());
            !s.is_null() && (*s).attached != 0 && (*s).curw_id() == Some(wl.id)
        });
        if !shown {
            return;
        }

        log_debug!(
            "{}: resizing window @{}",
            "server_client_check_window_resize",
            (*w).id
        );
        resize_window(
            w,
            (*w).new_sx,
            (*w).new_sy,
            (*w).new_xpixel as i32,
            (*w).new_ypixel as i32,
        );
    }
}

/// Resize timer callback: logs expiry and allows the next resize check.
unsafe fn server_client_resize_timer_fire(pid: PaneId) {
    unsafe {
        let wp = pane_ptr_from_id(Some(pid));
        if wp.is_null() {
            return;
        }
        log_debug!(
            "{}: %%{} resize timer expired",
            "server_client_resize_timer",
            (*wp).id
        );
        (*wp).resize_timer = None;
    }
}

/// Check if pane should be resized.
pub unsafe fn server_client_check_pane_resize(wp: *mut window_pane) {
    unsafe {
        let mut timeout_usec: i64 = 250000;

        let queue = &mut (*wp).resize_queue;
        if queue.is_empty() {
            return;
        }

        if (*wp).resize_timer.is_some() {
            return;
        }

        log_debug!(
            "{}: %%{} needs to be resized",
            "server_client_check_pane_resize",
            (*wp).id
        );
        for r in queue.iter() {
            log_debug!(
                "queued resize: {}x{} -> {}x{}",
                r.osx,
                r.osy,
                r.sx,
                r.sy
            );
        }

        // There are three cases that matter:
        //
        // - Only one resize. It can just be applied.
        //
        // - Multiple resizes and the ending size is different from the
        //   starting size. We can discard all resizes except the most recent.
        //
        // - Multiple resizes and the ending size is the same as the starting
        //   size. We must resize at least twice to force the application to
        //   redraw. So apply the first and leave the last on the queue for
        //   next time.
        let len = queue.len();
        let first = queue[0];
        let last = queue[len - 1];
        if len == 1 {
            // Only one resize.
            window_pane_send_resize(wp, first.sx, first.sy);
            queue.clear();
        } else if last.sx != first.osx || last.sy != first.osy {
            // Multiple resizes ending up with a different size.
            window_pane_send_resize(wp, last.sx, last.sy);
            queue.clear();
        } else {
            // Multiple resizes ending up with the same size. There will
            // not be more than one to the same size in succession so we
            // can just use the last-but-one on the list and leave the last
            // for later. We reduce the time until the next check to avoid
            // a long delay between the resizes.
            let second_last = queue[len - 2];
            window_pane_send_resize(wp, second_last.sx, second_last.sy);
            // Keep only the last entry
            let kept = last;
            queue.clear();
            queue.push(kept);
            timeout_usec = 10000;
        }
        let pid = PaneId((*wp).id);
        (*wp).resize_timer = timer_add(
            Duration::from_micros(timeout_usec as u64),
            Box::new(move || server_client_resize_timer_fire(pid)),
        );
    }
}

/// Check pane buffer size.
pub unsafe fn server_client_check_pane_buffer(wp: *mut window_pane) {
    unsafe {
        let evb = &raw mut (*wp).event_input;
        let mut minimum: usize;
        let mut wpo: *mut window_pane_offset;
        let mut off = 1;
        let mut flag: i32 = 0;
        let mut attached_clients = 0;
        let mut new_size: usize = 0;

        'out: {
            // Work out the minimum used size. This is the most that can be removed
            // from the buffer.
            minimum = (*wp).offset.used;
            if (*wp).pipe_fd != -1 && (*wp).pipe_offset.used < minimum {
                minimum = (*wp).pipe_offset.used;
            }
            for c in clients_iter() {
                if client_get_session(c).is_null() {
                    continue;
                }
                attached_clients += 1;

                if !(*c).flags.intersects(client_flag::CONTROL) {
                    off = 0;
                    continue;
                }
                wpo = control_pane_offset(c, wp, &raw mut flag);
                if wpo.is_null() {
                    if flag == 0 {
                        off = 0;
                    }
                    continue;
                }
                if flag == 0 {
                    off = 0;
                }

                window_pane_get_new_data(wp, wpo, &raw mut new_size);
                // log_debug("%s: %s has %zu bytes used and %zu left for %%%u", __func__, (*c).name, (*wpo).used - (*wp).base_offset, new_size, (*wp).id);
                if (*wpo).used < minimum {
                    minimum = (*wpo).used;
                }
            }
            if attached_clients == 0 {
                off = 0;
            }
            minimum -= (*wp).base_offset;
            if minimum == 0 {
                break 'out;
            }

            // Drain the buffer.
            log_debug!(
                "{}: %%{} has {} minimum (of {}) bytes used",
                "server_client_check_pane_buffer",
                (*wp).id,
                minimum,
                EVBUFFER_LENGTH(evb)
            );
            evbuffer_drain(evb, minimum);

            // Adjust the base offset. If it would roll over, all the offsets into
            // the buffer need to be adjusted.
            if (*wp).base_offset > (usize::MAX - minimum) {
                // log_debug("%s: %%%u base offset has wrapped", __func__, (*wp).id);
                (*wp).offset.used -= (*wp).base_offset;
                if (*wp).pipe_fd != -1 {
                    (*wp).pipe_offset.used -= (*wp).base_offset;
                }
                for c in clients_iter() {
                    if client_get_session(c).is_null() || !(*c).flags.intersects(client_flag::CONTROL) {
                        continue;
                    }
                    wpo = control_pane_offset(c, wp, &raw mut flag);
                    if !wpo.is_null() && flag == 0 {
                        (*wpo).used -= (*wp).base_offset;
                    }
                }
                (*wp).base_offset = minimum;
            } else {
                (*wp).base_offset += minimum;
            }
        } // 'out:

        // If there is data remaining, and there are no clients able to consume
        // it, do not read any more. This is true when there are attached
        // clients, all of which are control clients which are not able to
        // accept any more data.
        // log_debug("%s: pane %%%u is %s", __func__, (*wp).id, off ? "off" : "on");
        if off != 0 {
            (*wp).event_read = None;
        } else {
            window_pane_arm_read(wp);
        }
    }
}

/// Update cursor position and mode settings. The scroll region and attributes
/// are cleared when idle (waiting for an event) as this is the most likely time
/// a user may interrupt tmux, for example with ~^Z in ssh(1). This is a
/// compromise between excessive resets and likelihood of an interrupt.
///
/// `tty_region`, `tty_reset` and `tty_update_mode` already take care of not resetting
/// things that are already in their default state.
pub unsafe fn server_client_reset_state(c: *mut client) {
    unsafe {
        let tty = &raw mut (*c).tty;
        let w = winlink_window((*client_get_session(c)).curw_id());
        let wp = server_client_get_pane(c);
        let mut s = null_mut();
        let oo = (*client_get_session(c)).options;
        let mut mode = mode_flag::empty();
        let mut pane_mode = mode_flag::empty();
        let mut cursor;


        let mut cx = 0;
        let mut cy = 0;
        let mut ox = 0;
        let mut oy = 0;
        let mut sx = 0;
        let mut sy = 0;

        if (*c)
            .flags
            .intersects(client_flag::CONTROL | client_flag::SUSPENDED)
        {
            return;
        }

        // Disable the block flag.
        let flags = (*tty).flags & tty_flags::TTY_BLOCK;
        (*tty).flags &= !tty_flags::TTY_BLOCK;

        // Get mode from overlay if any, then the window's menu, else from
        // screen.
        let menu = window_menu(w);
        if (*c).overlay.is_some() {
            if let Some((os, ox_, oy_)) = crate::overlay::overlay_mode(c) {
                (s, cx, cy) = (os, ox_, oy_);
            }
        } else if let Some(md) = menu {
            (cx, cy) = (*md).state.cursor();
            s = &raw mut (*md).s;
        } else if (*c).prompt.is_none() {
            s = (*wp).screen;
        } else {
            // The prompt's screen, whose cursor style the prompt set.
            s = (*c).status.active;
        }
        if !s.is_null() {
            mode = (*s).mode;
        }
        if log_get_level() != 0 {
            // log_debug( "%s: client %s mode %s", __func__, (*c).name, screen_mode_to_string(mode),);
        }

        // Reset region and margin.
        tty_region_off(tty);
        tty_margin_off(tty);

        // Move cursor to pane cursor and offset.
        if (*c).prompt.is_some() {
            cy = status_prompt_screen_line(c);
            cx = (*c).status.prompt_cx;
        } else if (*c).overlay.is_none() && menu.is_some() {
            // The menu's cursor is in the window: on the terminal if the
            // client shows that part of the window.
            tty_window_offset(tty, &raw mut ox, &raw mut oy, &raw mut sx, &raw mut sy);
            if cx < ox || cx >= ox + sx || cy < oy || cy >= oy + sy {
                mode &= !mode_flag::MODE_CURSOR;
            } else {
                cx -= ox;
                cy -= oy;
                if status_at_line(c) == 0 {
                    cy += status_line_size(c);
                }
            }
        } else if (*c).overlay.is_none()
            && let Some((px, py, shown)) = pane_prompt::server_client_prompt_cursor(c, wp)
        {
            // The cursor of a pane prompt, in its style.
            cx = px;
            cy = py;
            mode &= !mode_flag::MODE_CURSOR;
            if shown {
                mode |= mode_flag::MODE_CURSOR;
            }
        } else if (*c).overlay.is_none() {
            cursor = 0;
            pane_mode = (*s).mode;
            tty_window_offset(tty, &raw mut ox, &raw mut oy, &raw mut sx, &raw mut sy);
            if (*wp).xoff + (*s).cx >= ox
                && (*wp).xoff + (*s).cx <= ox + sx
                && (*wp).yoff + (*s).cy >= oy
                && (*wp).yoff + (*s).cy <= oy + sy
            {
                cursor = 1;

                cx = (*wp).xoff + (*s).cx - ox;
                cy = (*wp).yoff + (*s).cy - oy;

                if status_at_line(c) == 0 {
                    cy += status_line_size(c);
                }
            }
            if cursor == 0 {
                mode &= !mode_flag::MODE_CURSOR;
            }
        }
        if pane_mode.intersects(mode_flag::MODE_SYNC) {
            // The pane holds its output back (synchronized output):
            // leave the cursor where and how the terminal has it.
            mode &= !CURSOR_MODES;
            mode |= (*tty).state.mode & CURSOR_MODES;
            s = null_mut();
        } else {
            // log_debug!("%s: cursor to %u,%u", __func__, cx, cy);
            tty_cursor(tty, cx, cy);
        }

        // Set mouse mode if requested. To support dragging, always use button
        // mode. focus-follows-mouse needs all motion, to see the mouse move.
        if options_get_number_(oo, "mouse") != 0 {
            if (*c).overlay.is_none() && menu.is_none() {
                mode &= !ALL_MOUSE_MODES;
                for &loop_ in &(*w).panes {
                    if (*(*loop_).screen)
                        .mode
                        .intersects(mode_flag::MODE_MOUSE_ALL)
                    {
                        mode |= mode_flag::MODE_MOUSE_ALL;
                    }
                }
            }
            if options_get_number_(oo, "focus-follows-mouse") != 0 {
                mode |= mode_flag::MODE_MOUSE_ALL;
            } else if !mode.intersects(mode_flag::MODE_MOUSE_ALL) {
                mode |= mode_flag::MODE_MOUSE_BUTTON;
            }
        }

        // Clear bracketed paste mode if at the prompt.
        if (*c).overlay.is_none() && (*c).prompt.is_some() {
            mode &= !mode_flag::MODE_BRACKETPASTE;
        }

        // Set the terminal mode and reset attributes.
        tty_update_mode(tty, mode, s);
        tty_reset(tty);

        // All writing must be done, send a sync end (if it was started).
        tty_sync_end(tty);
        (*tty).flags |= flags;
    }
}

/// Repeat time callback.
/// How long the binding of `key` waits for a repeat, in milliseconds, or
/// 0 when it does not repeat (`bound_repeat` is bind-key -r). `initial`
/// (initial-repeat-time), when not 0, replaces `repeat` (repeat-time) for
/// the first press: when the client is not repeating or the key differs
/// from `last_key`, the one that started the repeat.
fn server_client_repeat_time(
    bound_repeat: bool,
    key: key_code,
    repeat: u32,
    initial: u32,
    repeating: bool,
    last_key: key_code,
) -> u32 {
    if !bound_repeat || repeat == 0 {
        return 0;
    }
    if (!repeating || key != last_key) && initial != 0 {
        return initial;
    }
    repeat
}

unsafe fn server_client_repeat_timer_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        if (*c).flags.intersects(client_flag::REPEAT) {
            server_client_set_key_table(c, None);
            (*c).flags &= !client_flag::REPEAT;
            server_status_client(c);
        }
    }
}

/// Double-click callback.
unsafe fn server_client_click_timer_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        log_debug!("click timer expired");

        if (*c).flags.intersects(client_flag::TRIPLECLICK) {
            let event = Box::leak(Box::new(key_event {
                client: None,
                key: keyc::KEYC_DOUBLECLICK as u64,
                m: (*c).click_event,
                buf: null_mut(),
                len: 0,
            })) as *mut key_event;
            if server_client_handle_key(c, event) == 0 {
                key_event_free(event);
            }
        }
        (*c).flags &= !(client_flag::DOUBLECLICK | client_flag::TRIPLECLICK);
    }
}

/// Start the exit timer unless it is already running. If the client has
/// not finished exiting when it fires, `server_client_exit_timer_fire`
/// stops waiting for it.
unsafe fn server_client_start_exit_timer(c: *mut client) {
    unsafe {
        if (*c).exit_timer.is_some() {
            return;
        }
        let cid = (*c).id;
        (*c).exit_timer = timer_add(
            Duration::from_secs(10),
            Box::new(move || server_client_exit_timer_fire(cid)),
        );
    }
}

/// The exit timer fired. A client that was sent its exit message but did
/// not go away is dropped. A client that is still flushing output has
/// that output discarded and is sent its exit message.
unsafe fn server_client_exit_timer_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        (*c).exit_timer = None;
        if (*c).flags.intersects(client_flag::DEAD | client_flag::SUSPENDED) {
            return;
        }
        if (*c).flags.intersects(client_flag::EXITED) {
            log_debug!("client {:?} took too long to exit", cid);
            server_client_lost(c);
        } else if (*c).flags.intersects(client_flag::EXIT) {
            log_debug!("client {:?} took too long to flush", cid);
            server_client_check_exit(c, true);
        }
    }
}

/// Check if client should be exited.
/// Send the exit message to a client that should exit, once its output
/// has been written. If that takes too long the exit timer forces it:
/// with `force` set, pending output is discarded.
pub unsafe fn server_client_check_exit(c: *mut client, force: bool) {
    unsafe {
        if (*c)
            .flags
            .intersects(client_flag::DEAD | client_flag::EXITED)
        {
            return;
        }
        if !(*c).flags.intersects(client_flag::EXIT) {
            return;
        }

        if (*c).flags.intersects(client_flag::CONTROL) {
            if force {
                control_discard_all(c);
            } else {
                control_discard(c);
                if control_all_done(c) == 0 {
                    server_client_start_exit_timer(c);
                    return;
                }
            }
        }
        if !force {
            for cf in (*c).files.values() {
                if EVBUFFER_LENGTH(cf.buffer) != 0 {
                    server_client_start_exit_timer(c);
                    return;
                }
            }
        }
        (*c).flags |= client_flag::EXITED;

        // Restart the timer: now wait for the client to go away.
        (*c).exit_timer = None;
        server_client_start_exit_timer(c);

        match (*c).exit_type {
            exit_type::CLIENT_EXIT_RETURN => {
                // Pack as: i32 retval followed by an optional NUL-terminated message
                let msg_with_nul: Option<std::ffi::CString> = (*c)
                    .exit_message
                    .as_deref()
                    .map(|s| std::ffi::CString::new(s).unwrap_or_default());
                let msize = msg_with_nul.as_ref().map_or(0, |c| c.as_bytes_with_nul().len());
                let size = size_of::<i32>() + msize;
                let data = xmalloc(size).as_ptr();
                libc::memcpy(data, (&raw mut (*c).retval).cast(), size_of::<i32>());
                if let Some(ref m) = msg_with_nul {
                    libc::memcpy(
                        data.add(size_of::<i32>()).cast(),
                        m.as_ptr().cast(),
                        msize,
                    );
                }
                proc_send((*c).peer, msgtype::MSG_EXIT, -1, data, size);
                free_(data);
            }
            exit_type::CLIENT_EXIT_SHUTDOWN => {
                proc_send((*c).peer, msgtype::MSG_SHUTDOWN, -1, null(), 0);
            }
            exit_type::CLIENT_EXIT_DETACH => {
                let name_c = std::ffi::CString::new((*c).exit_session.as_deref().unwrap_or(""))
                    .unwrap_or_default();
                proc_send(
                    (*c).peer,
                    (*c).exit_msgtype,
                    -1,
                    name_c.as_ptr().cast(),
                    name_c.as_bytes_with_nul().len(),
                );
            }
        }
        // exit_session and exit_message are Option<String>, dropped by Box drop.
    }
}

thread_local! {
    /// The timer that wakes the loop to retry a deferred redraw, while it is
    /// pending.
    static REDRAW_TIMER: RefCell<Option<TimerHandle>> = const { RefCell::new(None) };
}

/// Fired once the terminal had time to drain. It does nothing itself, the
/// loop iteration it causes retries the redraw. Dropping the handle lets the
/// next deferred redraw start the timer again.
fn server_client_redraw_timer_fire() {
    log_debug!("redraw timer fired");
    REDRAW_TIMER.take();
}

// Check if modes need to be updated. Only modes in the current window are
// updated and it is done when the status line is redrawn.
pub unsafe fn server_client_check_modes(c: *mut client) {
    unsafe {
        let w = winlink_window((*client_get_session(c)).curw_id());

        if (*c)
            .flags
            .intersects(client_flag::CONTROL | client_flag::SUSPENDED)
        {
            return;
        }
        if !(*c).flags.intersects(client_flag::REDRAWSTATUS) {
            return;
        }
        for &wp in &(*w).panes {
            if let Some(wme) = NonNull::new((*wp).modes.first().copied().unwrap_or(null_mut()))
                && let Some(update) = (*(*wme.as_ptr()).mode).update
            {
                update(wme);
            }
        }
    }
}

/// Check for client redraws.
pub unsafe fn server_client_check_redraw(c: *mut client) {
    unsafe {
        let s = client_get_session(c);
        let tty = &raw mut (*c).tty;
        let w = winlink_window((*client_get_session(c)).curw_id());

        let mode = (*tty).state.mode;
        let mut client_flags: client_flag = client_flag::empty();

        if (*c)
            .flags
            .intersects(client_flag::CONTROL | client_flag::SUSPENDED)
        {
            return;
        }

        // Work out if a redraw is actually needed.
        let mut needed = false;
        if (*c).flags.intersects(CLIENT_ALLREDRAWFLAGS) {
            needed = true;
        } else {
            for &wp in &(*w).panes {
                if (*wp).flags.intersects(window_pane_flags::PANE_REDRAW) {
                    needed = true;
                    client_flags |= client_flag::REDRAWWINDOW;
                    break;
                }
            }
        }
        if !needed {
            (*c).flags &= !client_flag::STATUSFORCE;
            return;
        }

        // If there is outstanding data, defer the redraw until it has been
        // consumed. A timer gets us out of the event loop and back here.
        // A deferred client redraws the whole window rather than keeping
        // track of which panes changed (as tmux 3.8 does).
        let left = (*tty).out.len();
        if left != 0 || (*tty).flags.intersects(tty_flags::TTY_BLOCK) {
            log_debug!("redraw deferred ({} left)", left);
            if REDRAW_TIMER.with_borrow(Option::is_none) {
                log_debug!("redraw timer started");
                let timer = timer_add(Duration::from_micros(1000), Box::new(server_client_redraw_timer_fire));
                REDRAW_TIMER.set(timer);
            }
            (*c).flags |= client_flags;
            return;
        }

        // Unfreeze the tty and turn off the cursor.
        let tty_flags_ =
            (*tty).flags & (tty_flags::TTY_BLOCK | tty_flags::TTY_FREEZE | tty_flags::TTY_NOCURSOR);
        (*tty).flags = ((*tty).flags & !(tty_flags::TTY_BLOCK | tty_flags::TTY_FREEZE))
            | tty_flags::TTY_NOCURSOR;

        // If not redrawing the entire window, redraw each pane that needs it.
        if !(*c).flags.intersects(client_flag::REDRAWWINDOW) {
            for &wp in &(*w).panes {
                if (*wp).flags.intersects(window_pane_flags::PANE_REDRAW) {
                    redraw_pane(c, wp);
                }
            }
        }

        // Set titles and do the redraw if there are redraw flags (and we are
        // not here just to redraw panes).
        if (*c).flags.intersects(CLIENT_ALLREDRAWFLAGS) {
            if options_get_number_((*s).options, "set-titles") != 0 {
                server_client_set_title(c);
                server_client_set_path(c);
            }
            server_client_set_progress_bar(c);
            redraw_screen(c);
        }

        // Put the tty back how it was.
        (*tty).flags =
            ((*tty).flags & !tty_flags::TTY_NOCURSOR) | (tty_flags_ & tty_flags::TTY_NOCURSOR);
        tty_update_mode(tty, mode, null_mut());
        (*tty).flags = ((*tty).flags
            & !(tty_flags::TTY_BLOCK | tty_flags::TTY_FREEZE | tty_flags::TTY_NOCURSOR))
            | tty_flags_;

        // All the redraw flags can now be cleared. The output buffer was
        // empty, so record how many bytes the redraw generated.
        (*c).flags &= !(CLIENT_ALLREDRAWFLAGS | client_flag::STATUSFORCE);
        (*c).redraw = (*tty).out.len();
    }
}

/// Set client title.
pub unsafe fn server_client_set_title(c: *mut client) {
    unsafe {
        let s = client_get_session(c);

        let template = options_get_string_((*s).options, "set-titles-string");

        let ft = format_create(c, null_mut(), FORMAT_NONE, format_flags::empty());
        format_defaults(ft, c, None, None, None);

        let title_ptr = format_expand_time(ft, template);
        let new_title = std::ffi::CStr::from_ptr(title_ptr.cast())
            .to_string_lossy()
            .into_owned();
        if (*c).title.as_deref() != Some(new_title.as_str()) {
            // Reuse the freshly-allocated C string for tty_set_title to avoid
            // an extra allocation, then store the owned String in the field.
            tty_set_title(&raw mut (*c).tty, title_ptr);
            std::ptr::drop_in_place(&raw mut (*c).title);
            std::ptr::write(&raw mut (*c).title, Some(new_title));
        }
        free_(title_ptr);

        format_free(ft);
    }
}

/// Set client path.
pub unsafe fn server_client_set_path(c: *mut client) {
    unsafe {
        let s = client_get_session(c);

        if (*s).curw().is_none() {
            return;
        }
        let active = window_active_pane(winlink_window((*s).curw_id()));
        let path_ptr = match (*active).term.base.path.as_ref() {
            Some(p) => p.as_ptr().cast::<u8>(),
            None => c!(""),
        };
        let new_path = std::ffi::CStr::from_ptr(path_ptr.cast())
            .to_string_lossy()
            .into_owned();
        if (*c).path.as_deref() != Some(new_path.as_str()) {
            tty_set_path(&raw mut (*c).tty, path_ptr);
            std::ptr::drop_in_place(&raw mut (*c).path);
            std::ptr::write(&raw mut (*c).path, Some(new_path));
        }
    }
}

/// Passes the progress bar of the active pane of the client's current
/// window on to the client's terminal, when it changed since the
/// terminal was told (`server_client_set_progress_bar`).
///
/// # Safety
/// `c` must be a valid client with a session and an open tty.
pub unsafe fn server_client_set_progress_bar(c: *mut client) {
    unsafe {
        let s = client_get_session(c);
        if (*s).curw().is_none() {
            return;
        }
        let active = window_active_pane(winlink_window((*s).curw_id()));
        if active.is_null() {
            return;
        }
        let bar = (*active).term.base.progress_bar;
        if bar == (*c).progress_bar {
            return;
        }
        (*c).progress_bar = bar;
        tty_set_progress_bar(&raw mut (*c).tty, bar);
    }
}

/// Dispatch message from client. A malformed message drops that client
/// (like C tmux 3.8) instead of taking the whole server down.
/// Handles a message from client `c`, or its loss when `imsg` is null.
///
/// # Safety
/// `c` must be a valid client and `imsg` null or a valid message.
pub unsafe fn server_client_dispatch(imsg: *mut imsg, c: *mut client) {
    unsafe {
        if (*c).flags.intersects(client_flag::DEAD) {
            return;
        }

        if imsg.is_null() {
            server_client_lost(c);
            return;
        }

        if server_client_dispatch_message(c, imsg) != 0 {
            log_debug!("client {:p} invalid message type {}", c, (*imsg).hdr.type_);
            proc_kill_peer((*c).peer);
        }
    }
}

/// Handle one message from a client. Returns -1 if the message is
/// malformed, so the caller drops the client.
unsafe fn server_client_dispatch_message(c: *mut client, imsg: *mut imsg) -> i32 {
    unsafe {
        let datalen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;

        let Ok(msg_type) = msgtype::try_from((*imsg).hdr.type_) else {
            // Newer peers may send messages we do not know. C tmux ignores
            // them too.
            log_debug!("unknown message type {}", (*imsg).hdr.type_);
            return 0;
        };
        match msg_type {
            msgtype::MSG_IDENTIFY_CLIENTPID
            | msgtype::MSG_IDENTIFY_CWD
            | msgtype::MSG_IDENTIFY_ENVIRON
            | msgtype::MSG_IDENTIFY_FEATURES
            | msgtype::MSG_IDENTIFY_FLAGS
            | msgtype::MSG_IDENTIFY_LONGFLAGS
            | msgtype::MSG_IDENTIFY_STDIN
            | msgtype::MSG_IDENTIFY_STDOUT
            | msgtype::MSG_IDENTIFY_TERM
            | msgtype::MSG_IDENTIFY_TERMINFO
            | msgtype::MSG_IDENTIFY_TTYNAME
            | msgtype::MSG_IDENTIFY_DONE => return server_client_dispatch_identify(c, imsg),
            msgtype::MSG_COMMAND => return server_client_dispatch_command(c, imsg),
            msgtype::MSG_RESIZE => {
                if datalen != 0 {
                    return -1;
                }

                if !(*c).flags.intersects(client_flag::CONTROL) {
                    let (old_sx, old_sy) = ((*c).tty.state.sx, (*c).tty.state.sy);
                    server_client_update_latest(c);
                    tty_resize(&raw mut (*c).tty);
                    tty_repeat_requests(&raw mut (*c).tty);
                    recalculate_sizes();
                    if !crate::overlay::overlay_resize(c) {
                        server_client_clear_overlay(c);
                    }
                    server_redraw_client(c);
                    if !client_get_session(c).is_null() {
                        server_client_fire_resized(c, old_sx, old_sy);
                    }
                }
            }
            msgtype::MSG_EXITING => {
                if datalen != 0 {
                    return -1;
                }
                server_client_set_session(c, null_mut());
                recalculate_sizes();
                tty_close(&raw mut (*c).tty);
                proc_send((*c).peer, msgtype::MSG_EXITED, -1, null_mut(), 0);
            }
            msgtype::MSG_WAKEUP | msgtype::MSG_UNLOCK => {
                if datalen != 0 {
                    return -1;
                }

                if !(*c).flags.intersects(client_flag::SUSPENDED) {
                    return 0;
                }
                (*c).flags &= !client_flag::SUSPENDED;

                if (*c).fd == -1 || client_get_session(c).is_null() {
                    return 0;
                } /* exited already */
                let s = client_get_session(c);

                if libc::gettimeofday(&raw mut (*c).activity_time, null_mut()) != 0 {
                    fatal("gettimeofday failed");
                }

                tty_start_tty(&raw mut (*c).tty);
                server_redraw_client(c);
                recalculate_sizes();

                if !s.is_null() {
                    session_update_activity(s, &raw mut (*c).activity_time);
                }
            }
            msgtype::MSG_SHELL => {
                if datalen != 0 {
                    return -1;
                }

                server_client_dispatch_shell(c);
            }
            msgtype::MSG_WRITE_READY => return file_write_ready(&raw mut (*c).files, imsg),
            msgtype::MSG_WRITE_DONE => return file_write_done(&raw mut (*c).files, imsg),
            msgtype::MSG_READ => return file_read_data(&raw mut (*c).files, imsg),
            msgtype::MSG_READ_DONE => return file_read_done(&raw mut (*c).files, imsg),
            _ => (),
        }
        0
    }
}

/// Callback when command is not allowed.
pub unsafe fn server_client_read_only(item: *mut cmdq_item, _data: *mut c_void) -> cmd_retval {
    unsafe {
        cmdq_error!(item, "client is read-only");
        cmd_retval::CMD_RETURN_ERROR
    }
}

/// Runs default-client-command for a client that was started without a
/// command: its list goes into the queue after this item, unless the
/// client is read-only and a command in it is not allowed for that.
unsafe fn server_client_default_command(item: *mut cmdq_item, _data: *mut c_void) -> cmd_retval {
    unsafe {
        let c = cmdq_get_client(item);
        let cmdlist = options_get_command(GLOBAL_OPTIONS, "default-client-command");
        let new_item = if (*c).flags.intersects(client_flag::READONLY)
            && !cmd_list_all_have(cmdlist.as_ptr(), cmd_flag::CMD_READONLY)
        {
            cmdq_get_callback!(server_client_read_only, null_mut()).as_ptr()
        } else {
            cmdq_get_command(cmdlist.as_ptr(), null_mut())
        };
        cmdq_insert_after(item, new_item);
        cmd_retval::CMD_RETURN_NORMAL
    }
}

/// Callback when command is done.
pub unsafe fn server_client_command_done(item: *mut cmdq_item, _data: *mut c_void) -> cmd_retval {
    unsafe {
        let c = cmdq_get_client(item);

        if !(*c).flags.intersects(client_flag::ATTACHED) {
            (*c).flags |= client_flag::EXIT;
        } else if !(*c).flags.intersects(client_flag::EXIT) {
            if (*c).flags.intersects(client_flag::CONTROL) {
                control_ready(c);
            }
            tty_send_requests(&raw mut (*c).tty);
        }
        cmd_retval::CMD_RETURN_NORMAL
    }
}

/// Handle command message. Returns -1 if the message is malformed.
pub unsafe fn server_client_dispatch_command(c: *mut client, imsg: *mut imsg) -> i32 {
    unsafe {
        let mut data: msg_command = zeroed();
        let buf;
        let len: usize;
        let mut argc;
        let mut argv: *mut *mut u8 = null_mut();
        let cause: *mut u8;
        let values;
        let new_item;

        'error: {
            if (*c).flags.intersects(client_flag::EXIT) {
                return 0;
            }

            if (*imsg).hdr.len as usize - IMSG_HEADER_SIZE < size_of::<msg_command>() {
                return -1;
            }
            memcpy__(&raw mut data, (*imsg).data.cast());

            buf = (*imsg).data.cast::<u8>().add(size_of::<msg_command>());
            len = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE - size_of::<msg_command>();
            if len > 0 && *buf.add(len - 1) != b'\0' {
                return -1;
            }

            // argc stays 0 until unpacking worked: on failure
            // cmd_unpack_argv has already freed argv, so the error path
            // must not free it again.
            argc = 0;
            if cmd_unpack_argv(buf, len, data.argc, &raw mut argv) != 0 {
                cause = xstrdup(c!("command too long")).as_ptr();
                break 'error;
            }
            argc = data.argc;

            if argc == 0 {
                // default-client-command, read when the item runs.
                cmdq_append(c, cmdq_get_callback!(server_client_default_command, null_mut()).as_ptr());
                cmdq_append(
                    c,
                    cmdq_get_callback!(server_client_command_done, null_mut()).as_ptr(),
                );
                return 0;
            }

            values = args_from_vector(argc, argv);
            let cmdlist = match cmd_parse_from_arguments(&values, None) {
                Ok(cmdlist) => cmdlist,
                Err(err) => {
                    cause = err.into_raw().cast();
                    break 'error;
                }
            };
            drop(values);
            cmd_free_argv(argc, argv);

            if (*c).flags.intersects(client_flag::READONLY)
                && !cmd_list_all_have(cmdlist, cmd_flag::CMD_READONLY)
            {
                new_item = cmdq_get_callback!(server_client_read_only, null_mut()).as_ptr();
            } else {
                new_item = cmdq_get_command(cmdlist, null_mut());
            }
            cmdq_append(c, new_item);
            cmdq_append(
                c,
                cmdq_get_callback!(server_client_command_done, null_mut()).as_ptr(),
            );

            cmd_list_free(cmdlist);
            return 0;
        }
        // error:
        cmd_free_argv(argc, argv);

        cmdq_append(c, cmdq_get_error(cause).as_ptr());
        free_(cause);

        (*c).flags |= client_flag::EXIT;
        0
    }
}

/// Handle identify message. Returns -1 if the message is malformed or
/// arrives after identification finished.
pub unsafe fn server_client_dispatch_identify(c: *mut client, imsg: *mut imsg) -> i32 {
    unsafe {
        let mut feat: i32 = 0;
        let mut flags: i32 = 0;
        let mut longflags: u64 = 0;

        if (*c).flags.intersects(client_flag::IDENTIFIED) {
            return -1;
        }

        let data = (*imsg).data;
        let datalen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;

        let Ok(msg_type) = msgtype::try_from((*imsg).hdr.type_) else {
            log_debug!("unknown message type {}", (*imsg).hdr.type_);
            return 0;
        };
        match msg_type {
            msgtype::MSG_IDENTIFY_FEATURES => {
                if datalen != size_of::<i32>() {
                    return -1;
                }
                memcpy__(&raw mut feat, data.cast());
                (*c).term_features |= tty_features::Features::from_bits(feat);
                // log_debug("client %p IDENTIFY_FEATURES %s", c, tty_get_features(feat));
            }
            msgtype::MSG_IDENTIFY_FLAGS => {
                if datalen != size_of::<i32>() {
                    return -1;
                }
                memcpy__(&raw mut flags, data.cast());
                (*c).flags |= client_flag::from_bits_retain(flags as u64);
                // log_debug("client %p IDENTIFY_FLAGS %#x", c, flags);
            }
            msgtype::MSG_IDENTIFY_LONGFLAGS => {
                if datalen != size_of::<u64>() {
                    return -1;
                }
                memcpy__(&raw mut longflags, data.cast());
                (*c).flags |= client_flag::from_bits_retain(longflags);
                // log_debug("client %p IDENTIFY_LONGFLAGS %#llx", c, (unsigned long long)longflags);
            }
            msgtype::MSG_IDENTIFY_TERM => {
                if datalen == 0 || *data.cast::<u8>().add(datalen - 1) != b'\0' {
                    return -1;
                }
                let bytes = std::slice::from_raw_parts(data.cast::<u8>(), datalen - 1);
                let name = if bytes.is_empty() {
                    "unknown".to_string()
                } else {
                    String::from_utf8_lossy(bytes).into_owned()
                };
                (*c).term_name = Some(name);
                // log_debug("client %p IDENTIFY_TERM %s", c, data);
            }
            msgtype::MSG_IDENTIFY_TERMINFO => {
                if datalen == 0 || *data.cast::<u8>().add(datalen - 1) != b'\0' {
                    return -1;
                }
                (*c).term_caps.push(xstrdup(data.cast()).as_ptr());
                // log_debug("client %p IDENTIFY_TERMINFO %s", c, data);
            }
            msgtype::MSG_IDENTIFY_TTYNAME => {
                if datalen == 0 || *data.cast::<u8>().add(datalen - 1) != b'\0' {
                    return -1;
                }
                // datalen includes trailing NUL
                let bytes = std::slice::from_raw_parts(data.cast::<u8>(), datalen - 1);
                std::ptr::write(
                    &raw mut (*c).ttyname,
                    Some(String::from_utf8_lossy(bytes).into_owned()),
                );
                // log_debug("client %p IDENTIFY_TTYNAME %s", c, data);
            }
            msgtype::MSG_IDENTIFY_CWD => {
                if datalen == 0 || *data.cast::<u8>().add(datalen - 1) != b'\0' {
                    return -1;
                }
                if libc::access(data.cast(), libc::X_OK) == 0 {
                    let bytes = std::ffi::CStr::from_ptr(data.cast())
                        .to_string_lossy()
                        .into_owned();
                    (*c).cwd = Some(PathBuf::from(bytes));
                } else if let Some(home) = find_home() {
                    (*c).cwd = Some(PathBuf::from(home.to_string_lossy().into_owned()));
                } else {
                    (*c).cwd = Some(PathBuf::from("/"));
                }
                // log_debug("client %p IDENTIFY_CWD %s", c, data);
            }
            msgtype::MSG_IDENTIFY_STDIN => {
                if datalen != 0 {
                    return -1;
                }
                (*c).fd = imsg_get_fd(imsg);
                // log_debug("client %p IDENTIFY_STDIN %d", c, (*c).fd);
            }
            msgtype::MSG_IDENTIFY_STDOUT => {
                if datalen != 0 {
                    return -1;
                }
                (*c).out_fd = imsg_get_fd(imsg);
                // log_debug("client %p IDENTIFY_STDOUT %d", c, (*c).out_fd);
            }
            msgtype::MSG_IDENTIFY_ENVIRON => {
                if datalen == 0 || *data.cast::<u8>().add(datalen - 1) != b'\0' {
                    return -1;
                }
                if !libc::strchr(data.cast(), b'=' as i32).is_null() {
                    (*c).environ.put(
                        std::ffi::CStr::from_ptr(data.cast()).to_bytes(),
                        EnvironFlags::empty(),
                    );
                }
                // log_debug("client %p IDENTIFY_ENVIRON %s", c, data);
            }
            msgtype::MSG_IDENTIFY_CLIENTPID => {
                if datalen != size_of::<i32>() {
                    return -1;
                }
                memcpy__(&raw mut (*c).pid, data.cast());
                // log_debug("client %p IDENTIFY_CLIENTPID %ld", c, (long)(*c).pid);
            }
            _ => (),
        }

        if (*imsg).hdr.type_ != msgtype::MSG_IDENTIFY_DONE as u32 {
            return 0;
        }
        (*c).flags |= client_flag::IDENTIFIED;

        let name = match (*c).ttyname.as_deref() {
            Some(s) if !s.is_empty() => xstrdup__(s),
            _ => format_nul!("client-{}", (*c).pid),
        };
        (*c).name = name;
        // log_debug("client %p name is %s", c, (*c).name);

        // #[cfg(feature = "cygwin")] // I don't think rust even works on cygwin
        // {
        //     (*c).fd = open((*c).ttyname, O_RDWR | O_NOCTTY);
        // }

        if (*c).flags.intersects(client_flag::CONTROL) {
            control_start(c);
        } else if (*c).fd != -1 {
            if tty_init(&raw mut (*c).tty, c) != 0 {
                libc::close((*c).fd);
                (*c).fd = -1;
            } else {
                tty_resize(&raw mut (*c).tty);
                (*c).flags |= client_flag::TERMINAL;
            }
            libc::close((*c).out_fd);
            (*c).out_fd = -1;
        }
        if (*c).flags.intersects(client_flag::CONTROL | client_flag::TERMINAL) {
            events_fire_client("client-created", c);
        }

        // If this is the first client, load configuration files. Any later
        // clients are allowed to continue with their command even if the
        // config has not been loaded - they might have been run from inside it
        if !(*c).flags.intersects(client_flag::EXIT)
            && !CFG_FINISHED.load(atomic::Ordering::Acquire)
            && c == clients_iter().next().unwrap_or(null_mut())
        {
            start_cfg();
        }
        0
    }
}

/// Handle shell message.
pub unsafe fn server_client_dispatch_shell(c: *mut client) {
    unsafe {
        let mut shell = options_get_string_(GLOBAL_S_OPTIONS, "default-shell");
        if !checkshell_(shell) {
            shell = _PATH_BSHELL;
        }
        proc_send(
            (*c).peer,
            msgtype::MSG_SHELL,
            -1,
            shell.cast(),
            strlen(shell) + 1,
        );

        proc_kill_peer((*c).peer);
    }
}

/// Get client working directory.
pub unsafe fn server_client_get_cwd(c: *const client, s: *const session) -> PathBuf {
    unsafe {
        let from_session_ptr = |sp: *const session| -> Option<PathBuf> {
            if !sp.is_null() { (*sp).cwd.clone() } else { None }
        };
        if !CFG_FINISHED.load(atomic::Ordering::Acquire)
            && let Some(cfg) = CFG_CLIENT.and_then(|id| client_from_id(id))
            && let Some(p) = (*cfg).cwd.clone()
        {
            return p;
        }
        if !c.is_null() && client_get_session(c).is_null()
            && let Some(p) = (*c).cwd.clone()
        {
            return p;
        }
        if let Some(p) = from_session_ptr(s) {
            return p;
        }
        if !c.is_null() {
            let session = client_get_session(c);
            if let Some(p) = from_session_ptr(session) {
                return p;
            }
        }
        if let Some(home) = find_home() {
            return PathBuf::from(home.to_string_lossy().into_owned());
        }
        PathBuf::from("/")
    }
}

/// Get control client flags.
pub unsafe fn server_client_control_flags(c: *mut client, next: *const u8) -> client_flag {
    unsafe {
        if streq_(next, "pause-after") {
            (*c).pause_age = 0;
            client_flag::CONTROL_PAUSEAFTER
        } else if libc::sscanf(
            next.cast(),
            c"pause-after=%u".as_ptr(),
            &raw mut (*c).pause_age,
        ) == 1
        {
            (*c).pause_age *= 1000;
            client_flag::CONTROL_PAUSEAFTER
        } else if streq_(next, "no-output") {
            client_flag::CONTROL_NOOUTPUT
        } else if streq_(next, "wait-exit") {
            client_flag::CONTROL_WAITEXIT
        } else {
            client_flag::empty()
        }
    }
}

/// Set client flags.
pub unsafe fn server_client_set_flags(c: *mut client, flags: *const u8) {
    unsafe {
        let mut next;
        let mut flag: client_flag;
        let mut not;

        let copy = xstrdup(flags).as_ptr();
        let mut s = copy;
        while {
            next = strsep(&raw mut s, c!(","));
            !next.is_null()
        } {
            not = *next == b'!';
            if not {
                next = next.add(1);
            }

            if (*c).flags.intersects(client_flag::CONTROL) {
                flag = server_client_control_flags(c, next);
            } else {
                flag = client_flag::empty();
            }
            if streq_(next, "read-only") {
                flag = client_flag::READONLY;
            } else if streq_(next, "ignore-size") {
                flag = client_flag::IGNORESIZE;
            }
            if flag == client_flag::empty() {
                continue;
            }

            // log_debug("client %s set flag %s", (*c).name, next);
            if not {
                if (*c).flags.intersects(client_flag::READONLY) {
                    flag &= !client_flag::READONLY;
                }
                (*c).flags &= !flag;
            } else {
                (*c).flags |= flag;
            }
            if flag == client_flag::CONTROL_NOOUTPUT {
                control_reset_offsets(c);
            }
        }
        free_(copy);
        proc_send(
            (*c).peer,
            msgtype::MSG_FLAGS,
            -1,
            (&raw mut (*c).flags).cast(),
            size_of::<client_flag>(),
        );
    }
}

/// Client flags as a comma separated list, for the `client_flags` format.
/// Only the flags useful to show to users are listed.
pub fn server_client_get_flags(flags: client_flag, pause_age: c_uint) -> String {
    let mut names: Vec<String> = Vec::new();
    for (flag, name) in [
        (client_flag::ATTACHED, "attached"),
        (client_flag::FOCUSED, "focused"),
        (client_flag::CONTROL, "control-mode"),
        (client_flag::IGNORESIZE, "ignore-size"),
        (client_flag::CONTROL_NOOUTPUT, "no-output"),
        (client_flag::CONTROL_WAITEXIT, "wait-exit"),
    ] {
        if flags.intersects(flag) {
            names.push(name.to_string());
        }
    }
    if flags.intersects(client_flag::CONTROL_PAUSEAFTER) {
        names.push(format!("pause-after={}", pause_age / 1000));
    }
    for (flag, name) in [
        (client_flag::READONLY, "read-only"),
        (client_flag::SUSPENDED, "suspended"),
        (client_flag::UTF8, "UTF-8"),
    ] {
        if flags.intersects(flag) {
            names.push(name.to_string());
        }
    }
    names.join(",")
}

/// Get client window.
pub unsafe fn server_client_get_client_window(c: *mut client, id: u32) -> *mut client_window {
    unsafe {
        (*c).windows
            .get_mut(&id)
            .map_or(null_mut(), |cw| cw as *mut client_window)
    }
}

/// Add client window.
pub unsafe fn server_client_add_client_window(c: *mut client, id: u32) -> NonNull<client_window> {
    unsafe {
        let cw = (*c).windows.entry(id).or_insert(client_window { sx: 0, sy: 0 });
        NonNull::new(cw as *mut client_window).unwrap()
    }
}

/// Get the pane a client is looking at: the active pane of its session's
/// current window, or null without a session. tmux 3.5a could give each
/// client its own active pane (the active-pane client flag), 3.8 removed
/// that again.
pub unsafe fn server_client_get_pane(c: *mut client) -> *mut window_pane {
    unsafe {
        let s = client_get_session(c);
        if s.is_null() {
            return null_mut();
        }
        window_active_pane(winlink_window((*s).curw_id()))
    }
}

/// Print to a client.
pub unsafe fn server_client_print(c: *mut client, parse: i32, evb: *mut evbuffer) {
    unsafe {
        let data = EVBUFFER_DATA(evb);
        let mut size = EVBUFFER_LENGTH(evb);
        let msg: *mut u8;

        'out: {
            if parse == 0 {
                let v = utf8_stravisx(
                    data.cast(),
                    size,
                    vis_flags::VIS_OCTAL | vis_flags::VIS_CSTYLE | vis_flags::VIS_NOSLASH,
                );
                let cs = CString::new(v).unwrap_or_default();
                // Hand out an xmalloc'd copy so the `free_(msg)` at the
                // end of the `parse == 0` path still balances.
                msg = xstrdup(cs.as_ptr().cast()).as_ptr();
            } else if size == 0 {
                msg = c!("").cast_mut();
            } else {
                // Adding the NUL can move the data, so the pointer is
                // taken after it.
                if *data.add(size - 1) != b'\0' {
                    evbuffer_add(evb, c!("").cast(), 1);
                }
                msg = EVBUFFER_DATA(evb).cast();
            }

            if c.is_null() {
                break 'out;
            }

            if client_get_session(c).is_null() || (*c).flags.intersects(client_flag::CONTROL) {
                if !(*c).flags.intersects(client_flag::UTF8) {
                    let sanitized = utf8_sanitize(msg);
                    let cs = CString::new(sanitized).unwrap_or_default();
                    if (*c).flags.intersects(client_flag::CONTROL) {
                        control_write!(c, "{}", _s(cs.as_ptr().cast::<u8>()));
                    } else {
                        file_print!(c, "{}\n", _s(cs.as_ptr().cast::<u8>()));
                    }
                } else if (*c).flags.intersects(client_flag::CONTROL) {
                    control_write!(c, "{}", _s(msg));
                } else {
                    // The bytes as they are, which need not be UTF-8
                    // (show-environment prints names and values as they are).
                    let mut line = CStr::from_ptr(msg.cast()).to_bytes().to_vec();
                    line.push(b'\n');
                    file_print_buffer(c, line.as_mut_ptr().cast(), line.len());
                }
                break 'out;
            }

            let wp = server_client_get_pane(c);
            let wme = (*wp).modes.first().copied().unwrap_or(null_mut());
            if wme.is_null() || !std::ptr::eq((*wme).mode, &raw const WINDOW_VIEW_MODE) {
                window_pane_set_mode(
                    wp,
                    null_mut(),
                    &raw const WINDOW_VIEW_MODE,
                    null_mut(),
                    null_mut(),
                );
            }
            if parse != 0 {
                loop {
                    let line =
                        evbuffer_readln(evb, null_mut(), evbuffer_eol_style::EVBUFFER_EOL_LF);
                    if !line.is_null() {
                        window_copy_add!(wp, 1, "{}", _s(line));
                        free_(line);
                    }
                    if line.is_null() {
                        break;
                    }
                }

                size = EVBUFFER_LENGTH(evb);
                if size != 0 {
                    let line = EVBUFFER_DATA(evb);
                    window_copy_add!(wp, 1, "{:1$}", _s(line), size);
                }
            } else {
                window_copy_add!(wp, 0, "{}", _s(msg));
            }
        } // out:
        if parse == 0 {
            free_(msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const X: key_code = b'x' as key_code;
    const Y: key_code = b'y' as key_code;

    #[test]
    fn repeat_time_uses_the_initial_time_for_a_first_press() {
        // Not repeating yet: the initial time, or repeat-time without one.
        assert_eq!(server_client_repeat_time(true, X, 300, 1500, false, 0), 1500);
        assert_eq!(server_client_repeat_time(true, X, 300, 0, false, 0), 300);
        // Repeating with the same key: repeat-time.
        assert_eq!(server_client_repeat_time(true, X, 300, 1500, true, X), 300);
        // Repeating, but another key started it: the initial time again.
        assert_eq!(server_client_repeat_time(true, X, 300, 1500, true, Y), 1500);
    }

    #[test]
    fn repeat_time_is_zero_without_a_repeat() {
        assert_eq!(server_client_repeat_time(true, X, 0, 1500, false, 0), 0);
        assert_eq!(server_client_repeat_time(false, X, 300, 1500, false, 0), 0);
    }
}
