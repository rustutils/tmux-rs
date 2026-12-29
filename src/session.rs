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
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::ptr::{NonNull, null_mut};
use std::rc::Rc;
use std::time::Duration;

use tmux_event::{TimerHandle, defer, timer_add};

use crate::server::state::{live_session_ids, server_state, session_handle, session_is_alive, with_session, with_session_mut};
use crate::cmd::window_op::Step;


use crate::cmd::find::{CmdFindFlags, CmdFindState};
use crate::compat::strtonum_;
use crate::environ::Environ;
use crate::events::{events_fire_session, events_fire_winlink};
use crate::ffi::opt_as_ptr;
use crate::global::with_links;
use crate::links::{LinkEvent, Winlink, WinlinkId};
use crate::options::{
    Options, option_id, options_free, options_get_number, options_get_number_as,
    options_get_number_id,
};
use crate::server::fns::{server_lock_session, server_status_session};
use crate::sort::SortCriteria;
use crate::sort::get::sort_get_sessions;
use crate::timestamp::Timestamp;
use crate::tmux::GLOBAL_OPTIONS;
use crate::tty::tty_update_window_offset;
use crate::window::resize::recalculate_sizes;
use crate::window::{
    WINDOW_ALERTFLAGS, Window, WindowId, WindowPaneFlags, window_add_ref, window_panes,
    window_remove_ref, window_update_activity, window_update_focus, winlink_add,
    winlink_find_by_index, winlink_get, winlink_remove, winlink_window,
};
use crate::status::status_cache;

pub mod ops;

pub const SESSION_ALERTED: i32 = 0x2;

/// Unique session identifier, wrapping the existing tmux session `id` field.
///
/// Monotonically increasing via `Server::next_session_id`, never reused.
/// Used as the key into `Server::sessions` for ID-based ownership.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionId(pub u32);

pub struct Session {
    pub id: u32,
    pub name: Cow<'static, str>,
    pub cwd: Option<PathBuf>,

    pub creation_time: Timestamp,
    pub last_attached_time: Timestamp,
    pub activity_time: Timestamp,

    pub lock_timer: Option<TimerHandle>,

    pub statusat: i32,
    pub statuslines: u32,

    pub options: *mut Options,

    pub flags: i32,

    pub attached: u32,

    /// The modes of the terminal that made the session, whose control
    /// characters its panes start with.
    pub tio: Option<Box<rustix::termios::Termios>>,

    /// Shared, so a command can take a snapshot cheaply. Changed with
    /// `Rc::make_mut`.
    pub environ: Rc<Environ>,
}
/// The sessions that have not been destroyed, by name.
pub type Sessions = BTreeMap<String, SessionId>;

/// Iterate over all **alive** sessions as `*mut Session` pointers.
///
/// Uses the `Server::sessions_by_name` name index (not `Server::sessions`), because
/// destroyed sessions remain in the registry until their reference count
/// drains. Callers expect to only see live, usable sessions.
#[inline]
pub unsafe fn sessions_iter() -> impl Iterator<Item = *mut Session> {
    unsafe { live_session_ids().into_iter().filter_map(|id| session_from_id(id)) }
}

/// Look up a session by ID in the global registry.
pub unsafe fn session_from_id(id: SessionId) -> Option<*mut Session> {
    session_handle(id).map(|s| s.as_ptr())
}

/// Check whether a session is still alive (not yet destroyed).
///
/// Uses the `Server::sessions_by_name` name index, not `Server::sessions`, because a destroyed
/// session remains in the registry until its reference count reaches zero and
/// `session_free` runs.
pub unsafe fn session_alive(s: *mut Session) -> bool {
    unsafe { !s.is_null() && session_is_alive((*s).sid()) }
}

/// Find session by name.
pub unsafe fn session_find(name: &str) -> *mut Session {
    unsafe {
        let id = (*server_state()).sessions_by_name.get(name).copied();
        id.and_then(|id| session_from_id(id)).unwrap_or(null_mut())
    }
}

/// Find session by id parsed from a string.
pub unsafe fn session_find_by_id_str(s: &str) -> *mut Session {
    unsafe {
        if !s.starts_with('$') {
            return null_mut();
        }

        let Ok(id) = strtonum_(&s[1..], 0, u32::MAX) else {
            return null_mut();
        };
        opt_as_ptr(session_find_by_id(id))
    }
}

/// Find session by id. O(log n) via `Server::sessions`.
pub unsafe fn session_find_by_id(id: u32) -> Option<NonNull<Session>> {
    unsafe { session_from_id(SessionId(id)).and_then(NonNull::new) }
}

impl Session {
    /// The session's ID.
    pub fn sid(&self) -> SessionId {
        SessionId(self.id)
    }

    /// The current winlink. None only while the session is built or
    /// destroyed.
    pub fn curw(&self) -> Option<Winlink> {
        let sid = self.sid();
        with_links(|l| l.current(sid))
    }

    /// The ID of the current winlink.
    pub fn curw_id(&self) -> Option<WinlinkId> {
        self.curw().map(|wl| wl.id)
    }

    /// The winlinks in index order.
    pub fn windows(&self) -> Vec<Winlink> {
        let sid = self.sid();
        with_links(|l| l.windows(sid))
    }

    unsafe fn create(
        prefix: Option<&str>,
        name: Option<&str>,
        cwd: PathBuf,
        env: Environ,
        oo: *mut Options,
        tio: Option<rustix::termios::Termios>,
    ) -> Box<Self> {
        unsafe {
            let mut s = Box::new(Session {
                id: 0,
                name: Cow::Borrowed(""),
                cwd: Some(cwd),
                creation_time: Timestamp::default(),
                last_attached_time: Timestamp::default(),
                activity_time: Timestamp::default(),
                lock_timer: None,
                statusat: 0,
                statuslines: 0,
                options: oo,
                flags: 0,
                attached: 0,
                tio: tio.map(Box::new),
                environ: Rc::new(env),
            });

            (s.statuslines, s.statusat) = status_cache(
                options_get_number(s.options, "status"),
                options_get_number(s.options, "status-position"),
            );

            if let Some(name) = name {
                s.name = name.to_string().into();
                s.id = (*server_state()).new_session_id();
            } else {
                loop {
                    s.id = (*server_state()).new_session_id();
                    s.name = match prefix {
                        Some(prefix) => format!("{prefix}-{}", s.id).into(),
                        None => format!("{}", s.id).into(),
                    };

                    if !(*server_state()).sessions_by_name.contains_key(&*s.name) {
                        break;
                    }
                }
            }
            (*server_state()).sessions_by_name.insert(s.name.to_string(), s.sid());

            log_debug!("new session {} ${}", s.name, s.id);

            // A new session is not attached, so it has no lock timer.
            s.creation_time = Timestamp::now();
            s.activity_time = s.creation_time;

            s
        }
    }
}

/// Create a new session.
///
/// Puts the session in `Server::sessions`, where it stays at one address
/// until it is freed, so the returned `*mut Session` is valid for as
/// long as the registry has the session.
pub unsafe fn session_create(
    prefix: Option<&str>,
    name: Option<&str>,
    cwd: PathBuf,
    env: Environ,
    oo: *mut Options,
    tio: Option<rustix::termios::Termios>,
) -> *mut Session {
    unsafe {
        let session = Session::create(prefix, name, cwd, env, oo, tio);
        let id = session.sid();
        let session = Rc::new(RefCell::new(*session));
        let s = session.as_ptr();
        (*server_state()).sessions.insert(id, session);
        s
    }
}

/// Free a destroyed session, from the event loop after the destroy, so
/// pointers the code that destroyed it still holds stay valid until it
/// returns. Nothing keeps a session across the loop: everything else
/// holds its ID, and a stale ID finds nothing.
///
/// Removes the session from `Server::sessions`, which drops it.
unsafe fn session_free_deferred(sid: SessionId) {
    unsafe {
        let options = with_session_mut(sid, |s| {
            log_debug!("session {} freed", s.name);
            s.name = Cow::Borrowed("");
            s.options
        });
        let Some(options) = options else { return };
        options_free(options);
        // Dropped outside the registry: dropping its fields reaches
        // nothing, and no borrow of it is alive in the event loop.
        let freed = (*server_state()).sessions.remove(&sid);
        drop(freed);
    }
}

/// Destroys session `sid`, which does nothing when it is gone or
/// destroyed already.
///
/// # Safety
/// The windows of the session must be valid.
pub unsafe fn session_destroy(sid: SessionId, notify: i32, from: &str) {
    unsafe {
        let Some(s) = session_from_id(sid) else { return };
        log_debug!("session {} destroyed ({from})", (*s).name);

        // Destroyed already. C checks for a current window, which a
        // session whose first window failed has as a dangling pointer, and
        // here does not.
        if !session_alive(s) {
            return;
        }

        (*server_state()).sessions_by_name.remove(&*(*s).name);
        if notify != 0 {
            events_fire_session("session-closed", s);
        }

        (*s).tio = None; // Box<termios> dropped

        // Drop the timer handle to deregister from the event loop.
        (*s).lock_timer = None;

        session_group_remove(sid);

        // Each window is unlinked while it is still linked, as in C.
        for wl in (*s).windows() {
            events_fire_winlink("window-unlinked", wl);
            winlink_remove(wl.id);
        }
        with_links(|l| l.remove_session(sid));

        defer(Box::new(move || session_free_deferred(sid)));
    }
}

/// Sets the session's activity time to `from`, or to now, and restarts
/// its lock timer (lock-after-time) when it is attached.
///
/// # Safety
/// The session's options must be valid.
pub unsafe fn session_update_activity(sid: SessionId, from: Option<Timestamp>) {
    unsafe {
        // How long until the session locks, when it is attached and
        // locks at all.
        let lock_after = with_session_mut(sid, |s| {
            s.activity_time = from.unwrap_or_else(Timestamp::now);

            log_debug!(
                "session ${} {} activity {}.{:06}",
                s.id,
                s.name,
                s.activity_time.sec,
                s.activity_time.usec,
            );

            // Cancel any existing lock timer.
            s.lock_timer = None;

            if s.attached == 0 {
                return 0;
            }
            options_get_number_id(s.options, option_id!("lock-after-time"))
        });
        {
            if let Some(lock_after) = lock_after.filter(|&n| n != 0) {
                let timer = timer_add(
                    Duration::from_secs(lock_after as u64),
                    Box::new(move || {
                        // The session is let go before it is locked,
                        // which changes its clients.
                        let attached = with_session(sid, |s| {
                            if s.attached != 0 {
                                log_debug!("session {} locked, activity time {}", s.name, s.activity_time.sec);
                            }
                            s.attached != 0
                        });
                        if attached != Some(true) {
                            return;
                        }
                        server_lock_session(sid);
                        recalculate_sizes();
                    }),
                );
                with_session_mut(sid, |s| s.lock_timer = timer);
            }
        }
    }
}

/// The session before or after `s` in `l`, wrapping around. This is `s`
/// itself when it is the only one, and none when `s` is not in `l`.
fn session_neighbour(l: &[SessionId], s: SessionId, forward: bool) -> Option<SessionId> {
    let i = l.iter().position(|&x| x == s);
    debug_assert!(i.is_some(), "session not found in sorted list");
    let n = l.len();
    Some(if forward { l[(i? + 1) % n] } else { l[(i? + n - 1) % n] })
}

/// Find the next session in the order `criteria` sorts them, wrapping
/// around. This is `s` itself when it is the only session.
///
/// None when `s` is none or not alive.
///
/// # Safety
/// The session registry must hold valid sessions.
pub unsafe fn session_next_session(s: Option<SessionId>, criteria: &SortCriteria) -> Option<SessionId> {
    unsafe { session_neighbour(&sort_get_sessions(criteria), s.filter(|&s| session_is_alive(s))?, true) }
}

/// Find the previous session in the order `criteria` sorts them, wrapping
/// around. This is `s` itself when it is the only session.
///
/// None when `s` is none or not alive.
///
/// # Safety
/// The session registry must hold valid sessions.
pub unsafe fn session_previous_session(s: Option<SessionId>, criteria: &SortCriteria) -> Option<SessionId> {
    unsafe { session_neighbour(&sort_get_sessions(criteria), s.filter(|&s| session_is_alive(s))?, false) }
}

/// The ID of the session `s` points to, none when it is null. For the
/// code that still has a pointer.
///
/// # Safety
/// `s` must be null or a valid session.
/// The session `s` as a pointer, null for none or a freed one. For the
/// code that has not moved to ids yet.
/// The pointer is valid until the session is freed.
pub fn session_opt_ptr(s: Option<SessionId>) -> *mut Session {
    s.and_then(session_handle).map_or(null_mut(), |s| s.as_ptr())
}

/// The options of session `s`, or none without a session.
pub fn session_options(s: Option<SessionId>) -> Option<*mut Options> {
    with_session(s?, |s| s.options)
}

pub unsafe fn session_ptr_id(s: *const Session) -> Option<SessionId> {
    // SAFETY: the caller passes null or a valid session.
    unsafe { s.as_ref() }.map(Session::sid)
}

/// The winlinks of a session by ID, in index order.
pub fn session_windows(s: Option<SessionId>) -> Vec<Winlink> {
    match s {
        Some(s) => with_links(|l| l.windows(s)),
        None => Vec::new(),
    }
}

/// The last window stack of a session by ID, most recent first.
pub fn session_lastw(s: Option<SessionId>) -> Vec<Winlink> {
    match s {
        Some(s) => with_links(|l| l.last_stack(s)),
        None => Vec::new(),
    }
}

/// The current winlink of a session by ID.
pub fn session_curw_id(s: Option<SessionId>) -> Option<WinlinkId> {
    let s = s?;
    with_links(|l| l.current(s)).map(|wl| wl.id)
}

/// Sets a session's current winlink without the effects of
/// `session_set_current`, for a session that has none (a new one).
pub fn session_set_curw_only(s: SessionId, wl: Option<WinlinkId>) {
    with_links(|l| l.set_current_only(s, wl));
}

/// Attach a window to a session.
pub unsafe fn session_attach(
    s: SessionId,
    w: *mut Window,
    idx: i32,
) -> Result<WinlinkId, String> {
    unsafe {
        let Some(wl) = winlink_add(s, idx, w) else {
            return Err(format!("index in use: {idx}"));
        };
        events_fire_winlink("window-linked", wl);

        session_group_synchronize_from(s);
        Ok(wl.id)
    }
}

/// Detach a window from a session. Returns 1 if the window has not been
/// detached because it is the session's only one: the caller must destroy
/// the session.
pub unsafe fn session_detach(s: SessionId, wl: WinlinkId) -> i32 {
    unsafe {
        let mut events = Vec::new();
        if !with_links(|l| l.detach_prepare(wl, &mut events)) {
            return 1;
        }
        links_apply(events);

        // Fired while the window is still linked, so control clients see
        // %window-close rather than %unlinked-window-close.
        if let Some(wl) = winlink_get(wl) {
            events_fire_winlink("window-unlinked", wl);
        }
        winlink_remove(wl);

        session_group_synchronize_from(s);
        0
    }
}

/// Return if session has window.
///
/// Without a session (an unattached client's) the answer is always
/// `false`.
pub fn session_has(s: Option<SessionId>, w: &Window) -> bool {
    let wid = WindowId(w.id);
    s.is_some_and(|sid| with_links(|l| l.has(sid, wid)))
}

/// Flags every pane of every window of `s` as having a new theme, so
/// the programs that asked are told it (`session_theme_changed`). No
/// session changes nothing.
///
/// # Safety
/// The windows of the session must be valid.
pub unsafe fn session_theme_changed(s: Option<SessionId>) {
    unsafe {
        for wl in session_windows(s) {
            for wp in window_panes(winlink_window(wl.id)) {
                (*wp).flags |= WindowPaneFlags::PANE_THEMECHANGED;
            }
        }
    }
}

/// Return if a window is linked outside this session (not including
/// session groups). The window must be in this session. Like 3.8 this
/// compares the window's reference count with the group size.
pub fn session_is_linked(s: SessionId, w: &Window) -> bool {
    match session_group_contains(Some(s)) {
        Some(name) => w.references != session_group_count(&name),
        None => w.references != 1,
    }
}

/// Carries out what a change to the links did, in order: window
/// references, window-linked and window-unlinked, and the effects of a
/// new current window.
///
/// # Safety
/// The sessions and windows the events name must be valid or gone from
/// the registries.
pub unsafe fn links_apply(events: Vec<LinkEvent>) {
    unsafe {
        for event in events {
            match event {
                LinkEvent::Linked(wl) => {
                    let w = winlink_window(wl);
                    if !w.is_null() {
                        window_add_ref(w, "winlink_set_window");
                    }
                    events_fire_winlink("window-linked", wl);
                }
                LinkEvent::Unlinked(wl) => events_fire_winlink("window-unlinked", wl),
                LinkEvent::Removed(wl) => {
                    let w = winlink_window(wl);
                    if !w.is_null() {
                        window_remove_ref(w, "winlink_remove");
                    }
                }
                LinkEvent::CurrentChanged(change) => session_current_changed(change),
            }
        }
    }
}

/// Moves the session to the next, previous or last window as `step`
/// says (`session_next`, `session_previous` and `session_last`). False when
/// there is no such window or it is current already.
///
/// # Safety
/// The windows of the session must be valid.
pub unsafe fn session_step(sid: SessionId, step: Step) -> bool {
    unsafe {
        match with_links(|l| step.target(l, sid)) {
            Some(wl) => session_set_current(sid, Some(wl)) == 0,
            None => false,
        }
    }
}

/// Move session to specific window.
pub unsafe fn session_select(s: SessionId, idx: i32) -> i32 {
    unsafe {
        let wl = winlink_find_by_index(s, idx);
        session_set_current(s, wl.map(|wl| wl.id))
    }
}

/// Set current winlink to wl. Returns -1 if it is missing, 1 if it is
/// current already.
pub unsafe fn session_set_current(sid: SessionId, wl: Option<WinlinkId>) -> i32 {
    unsafe {
        let Some(wl) = wl else {
            return -1;
        };
        if session_curw_id(Some(sid)) == Some(wl) {
            return 1;
        }
        match with_links(|l| l.set_current(sid, wl)) {
            Some(change) => {
                session_current_changed(change);
                0
            }
            None => -1,
        }
    }
}

/// The effects of a new current window (the rest of `session_set_current`):
/// focus, the window's alert flags, activity, the offset and
/// session-window-changed.
unsafe fn session_current_changed(change: crate::links::CurrentChange) {
    unsafe {
        let w_cur = winlink_window(change.new);
        if w_cur.is_null() {
            return;
        }
        if options_get_number(GLOBAL_OPTIONS, "focus-events") != 0 {
            if let Some(old) = change.old {
                let w_old = winlink_window(old);
                if !w_old.is_null() {
                    window_update_focus(w_old);
                }
            }
            window_update_focus(w_cur);
        }
        (*w_cur).flags &= !WINDOW_ALERTFLAGS;
        for sid in change.cleared {
            server_status_session(sid);
        }
        window_update_activity(NonNull::new_unchecked(w_cur));
        tty_update_window_offset(w_cur);
        if let Some(s) = session_from_id(change.session) {
            session_fire_window_changed(s, change.new, change.old);
        }
    }
}

/// Fires session-window-changed, with the new and old current window.
///
/// # Safety
/// `s` must be valid.
unsafe fn session_fire_window_changed(s: *mut Session, wl: Winlink, old: Option<Winlink>) {
    unsafe {
        let fs = CmdFindState::from_winlink(wl, CmdFindFlags::empty());
        let mut payload = crate::events::Payload::new();
        payload.set_target(crate::events::payload_target(&raw const fs));
        payload.set("session", crate::events::payload_session(s));
        let w = winlink_window(wl);
        payload.set("window", crate::events::payload_window(w));
        payload.set("new_window", crate::events::payload_window(w));
        payload.set_int("window_index", wl.idx);
        payload.set_int("new_window_index", wl.idx);
        if let Some(old) = old {
            payload.set("old_window", crate::events::payload_window(winlink_window(old)));
            payload.set_int("old_window_index", old.idx);
        }
        crate::events::events_fire("session-window-changed", payload, null_mut());
    }
}

/// The name of the session group containing a session.
pub fn session_group_contains(target: Option<SessionId>) -> Option<String> {
    let sid = target?;
    with_links(|l| l.group_of(sid).map(str::to_string))
}

/// The sessions of a group, in the order they joined.
pub fn session_group_sessions(name: &str) -> Vec<SessionId> {
    let ids = with_links(|l| l.group_sessions(name));
    ids.into_iter().filter(|&id| session_handle(id).is_some()).collect()
}

/// Fires a session group event, with the group's name and size.
///
/// # Safety
/// The session's windows must be valid.
unsafe fn session_group_fire(event: &str, name: &str, s: SessionId) {
    unsafe {
        let Some(s) = session_from_id(s) else { return };
        let mut payload = crate::events::payload_for_session(s);
        payload.set_string("group", name);
        payload.set_uint("group_size", session_group_count(name));
        crate::events::events_fire(event, payload, null_mut());
    }
}

/// Add a session to a session group, creating the group if needed
/// (`session_group_new` and `session_group_add`).
pub unsafe fn session_group_add(name: &str, sid: SessionId) {
    unsafe {
        if with_links(|l| l.group_add(name, sid)) {
            session_group_fire("session-added-to-group", name, sid);
        }
    }
}

/// Remove a session from its group and destroy the group if empty.
pub unsafe fn session_group_remove(sid: SessionId) {
    unsafe {
        let Some(name) = session_group_contains(Some(sid)) else {
            return;
        };
        session_group_fire("session-removed-from-group", &name, sid);
        with_links(|l| l.group_remove(sid));
    }
}

/// Count number of sessions in session group.
pub fn session_group_count(name: &str) -> u32 {
    with_links(|l| l.group_sessions(name).len() as u32)
}

/// Synchronize a session to its session group.
pub unsafe fn session_group_synchronize_to(sid: SessionId) {
    unsafe {
        let mut events = Vec::new();
        with_links(|l| l.sync_to(sid, &mut events));
        links_apply(events);
    }
}

/// Synchronize a session group to a session.
pub unsafe fn session_group_synchronize_from(sid: SessionId) {
    unsafe {
        let mut events = Vec::new();
        with_links(|l| l.sync_from(sid, &mut events));
        links_apply(events);
    }
}

/// Renumber the windows across winlinks attached to a specific session.
/// The winlinks keep their IDs, so the marked pane needs no fixing.
pub unsafe fn session_renumber_windows(sid: SessionId) {
    unsafe {
        let Some(options) = with_session(sid, |s| s.options) else { return };
        let base = options_get_number(options, "base-index") as i32;
        with_links(|l| l.renumber(sid, base));
    }
}

/// Applies the session's history-limit to the panes of its windows,
/// trimming histories that are over it.
///
/// # Safety
/// The session's options and the panes of its windows must be valid.
pub unsafe fn session_update_history(sid: SessionId) {
    unsafe {
        let Some(options) = with_session(sid, |s| s.options) else { return };
        let limit: u32 = options_get_number_as(&*options, "history-limit");
        for wl in session_windows(Some(sid)) {
            let w = winlink_window(wl);
            for wp in window_panes(w) {
                let gd = &mut (*wp).term.base.grid;
                let osize = gd.hsize;
                gd.hlimit = limit;
                gd.collect_history_all();
                if gd.hsize != osize {
                    log_debug!("session_update_history: %{} {} -> {}", (*wp).id, osize, gd.hsize);
                }
            }
        }
    }
}
