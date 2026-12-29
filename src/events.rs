// Copyright (c) 2026 Nicholas Marriott <nicholas.marriott@gmail.com>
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

//! Events: something happened, and everyone who asked is told.
//!
//! Code that changes state fires an event with a name (`window-renamed`)
//! and a [`Payload`]. The event goes to every sink registered under that
//! name, at once and in the order they were added:
//!
//! - control mode notifications (`%window-renamed`), in
//!   `control/notify.rs`,
//! - hooks, which queue the commands of the hook option, in hooks.rs,
//! - `wait-for -E` waiters, in `cmd_wait_for.rs`.
//!
//! [`EventBus`] in [`bus`] decides which sinks get an event and [`Payload`]
//! in [`payload`] holds what it carries. Both are safe Rust. This file is
//! the adapter: it builds payloads from entities, reaches the bus through
//! the bridge in global.rs and calls the sinks. It stays unsafe until the
//! entities and the sinks are converted.
//!
//! This replaces notify.c, which queued a callback for each notification
//! and ran hooks and control notifications later from the command queue.
//! Events are delivered when they fire, as in tmux 3.8.

pub mod bus;
pub mod payload;

use std::ptr::null_mut;

pub use bus::{EventBus, Sink, SinkId};
pub use payload::{Payload, PayloadValue, Target};

use crate::cmd::find::{CmdFindFlags, CmdFindState, cmd_find_valid_state};
use crate::cmd::queue::CmdqItem;
use crate::control::notify::control_notify_event;
use crate::global::with_events;
use crate::hooks::hooks_event;
use crate::hooks::monitor::hooks_monitor_event;
use crate::links::Winlink;
use crate::server::client::{Client, ClientId};
use crate::server::state::{with_client, with_session};
use crate::session::{Session, SessionId, session_alive, session_from_id};
use crate::window::{
    PaneId, Window, WindowId, WindowPane, pane_from_id, window_from_id, window_has_pane,
    winlink_find_by_index, winlink_get, winlink_window,
};

/// Registers a sink for events called `name`.
pub fn events_add_sink(name: &str, sink: Sink) -> SinkId {
    with_events(|bus| bus.add(name, sink))
}

/// Removes a sink. Safe to call from a sink while an event is delivered.
pub fn events_remove_sink(id: SinkId) {
    with_events(|bus| bus.remove(id));
}

/// Whether a sink is registered for `name`.
pub fn events_has_sink(name: &str, sink: Sink) -> bool {
    with_events(|bus| bus.has(name, sink))
}

/// A client as a payload value, by ID with its name.
pub fn payload_client(c: &Client) -> PayloadValue {
    PayloadValue::Client {
        id: c.id,
        name: c.name.clone(),
    }
}

/// A session as a payload value, by ID with its name.
///
/// # Safety
/// `s` must be a valid session.
pub unsafe fn payload_session(s: *mut Session) -> PayloadValue {
    unsafe {
        PayloadValue::Session {
            id: SessionId((*s).id),
            name: (*s).name.to_string(),
        }
    }
}

/// The session `id` as a payload value, or none if it has been freed.
pub fn payload_session_id(id: SessionId) -> Option<PayloadValue> {
    with_session(id, |s| PayloadValue::Session { id, name: s.name.to_string() })
}

/// A window as a payload value, by ID with its name.
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn payload_window(w: *mut Window) -> PayloadValue {
    unsafe {
        PayloadValue::Window {
            id: WindowId((*w).id),
            name: (*w).name.as_deref().unwrap_or("").to_string(),
        }
    }
}

/// A pane as a payload value.
///
/// # Safety
/// `wp` must be a valid pane.
pub unsafe fn payload_pane(wp: *mut WindowPane) -> PayloadValue {
    unsafe { PayloadValue::Pane(PaneId((*wp).id)) }
}

/// The payload target for a command target, as C's
/// `event_payload_set_target`: the winlink becomes its index, and its
/// session and window fill in what the target lacks.
///
/// # Safety
/// `fs` must be a valid find state whose winlink, if any, is valid.
pub unsafe fn payload_target(fs: *const CmdFindState) -> Target {
    unsafe {
        let mut t = Target {
            session: (*fs).s,
            window: (*fs).w,
            pane: (*fs).wp,
            index: None,
        };
        if let Some(wl) = (*fs).wl.and_then(winlink_get) {
            t.index = Some(wl.idx);
            if t.session.is_none() {
                t.session = Some(wl.session);
            }
            if t.window.is_none() {
                t.window = Some(wl.window);
            }
        }
        t
    }
}

/// Turns a payload target back into a command target, as C's
/// `event_payload_get_target`. Parts that are gone are dropped and the
/// target is rebuilt from what is left: the winlink and pane, the pane,
/// the winlink, the session and window, the session, and finally the best
/// session. Returns false if there is nothing to target. The flags of
/// `fs` are kept.
///
/// # Safety
/// As `cmd_find_valid_state`.
pub unsafe fn payload_get_target(payload: &Payload, fs: &mut CmdFindState) -> bool {
    unsafe {
        let t = payload.target();
        let flags = fs.flags;
        let s = t
            .session
            .and_then(|id| session_from_id(id))
            .unwrap_or(null_mut());
        let w = t.window.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
        let wp = t.pane.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        let s_alive = !s.is_null() && session_alive(s);

        let mut wl: Option<Winlink> = None;
        if let Some(idx) = t.index
            && s_alive
            && !w.is_null()
        {
            wl = winlink_find_by_index((*s).sid(), idx).filter(|wl| Some(wl.window) == t.window);
        }

        *fs = CmdFindState {
            s: if s.is_null() { None } else { t.session },
            w: if w.is_null() { None } else { t.window },
            wp: if wp.is_null() { None } else { t.pane },
            wl: wl.map(|wl| wl.id),
            idx: wl.map_or(-1, |wl| wl.idx),
            ..CmdFindState::cleared(flags)
        };
        if cmd_find_valid_state(fs) {
            return true;
        }

        if let Some(wl) = wl
            && !wp.is_null()
            && window_has_pane(&*winlink_window(wl), Some(PaneId((*wp).id)))
        {
            *fs = CmdFindState::from_winlink_pane(wl, wp, flags);
            if cmd_find_valid_state(fs) {
                return true;
            }
        }
        if !wp.is_null()
            && let Some(found) = CmdFindState::from_pane(wp, flags)
            && cmd_find_valid_state(&found)
        {
            *fs = found;
            return true;
        }
        if let Some(wl) = wl {
            *fs = CmdFindState::from_winlink(wl, flags);
            if cmd_find_valid_state(fs) {
                return true;
            }
        }
        if s_alive
            && !w.is_null()
            && let Some(found) = CmdFindState::from_session_window(s, w, flags)
            && cmd_find_valid_state(&found)
        {
            *fs = found;
            return true;
        }
        if s_alive {
            *fs = CmdFindState::from_session(s, flags);
            if cmd_find_valid_state(fs) {
                return true;
            }
        }
        match CmdFindState::from_nothing(flags) {
            Some(found) => {
                *fs = found;
                true
            }
            None => {
                *fs = CmdFindState::cleared(flags);
                false
            }
        }
    }
}

/// Delivers an event to its sinks.
///
/// `item` is the command an after-* or command-error hook belongs to,
/// null for everything else. Hooks for it are inserted right after it
/// rather than at the end of the queue. (C passes it in the payload as
/// `_cmdq_item`.)
///
/// # Safety
/// The sinks run unconverted code: every entity the payload names must be
/// valid or gone from its registry, and `item` must be null or valid.
pub unsafe fn events_fire(name: &str, mut payload: Payload, item: *mut CmdqItem) {
    payload.set_string("event", name);
    log_debug!("events_fire: {}: {}", name, payload);

    let sinks = with_events(|bus| bus.begin(name));
    for (id, sink) in sinks {
        if !with_events(|bus| bus.is_live(id)) {
            continue;
        }
        // SAFETY: the caller guarantees the payload's entities and item.
        unsafe {
            match sink {
                Sink::Control => control_notify_event(name, &payload),
                Sink::Hooks => hooks_event(name, &payload, item),
                Sink::WaitFor(waiter) => crate::wait_channel::wait_event_fired(waiter, &payload),
                Sink::HookMonitor(id) => {
                    hooks_monitor_event(id, name, &payload);
                }
            }
        }
    }
    with_events(EventBus::end);
}

/// Adds the client, session, window, `window_index` and pane items for a
/// command target, the payload C's client events and set-hook -E carry.
///
/// # Safety
/// `fs` must be a valid find state.
pub unsafe fn payload_add_find_state(
    payload: &mut Payload,
    c: Option<&Client>,
    fs: *const CmdFindState,
) {
    unsafe {
        if let Some(c) = c {
            payload.set("client", payload_client(c));
        }
        if let Some(s) = (*fs).s.and_then(|id| session_from_id(id)) {
            payload.set("session", payload_session(s));
        }
        if let Some(w) = (*fs).w.and_then(|id| window_from_id(id)) {
            payload.set("window", payload_window(w));
        }
        if let Some(wl) = (*fs).wl.and_then(winlink_get) {
            payload.set_int("window_index", wl.idx);
        } else if (*fs).idx != -1 {
            payload.set_int("window_index", (*fs).idx);
        }
        if let Some(wp) = (*fs).wp.and_then(|id| pane_from_id(id)) {
            payload.set("pane", payload_pane(wp));
        }
    }
}

/// The payload of a client event: the client and where it is.
///
/// # Safety
/// The server must hold valid sessions, windows and panes.
pub unsafe fn payload_for_client(c: &Client) -> Payload {
    unsafe {
        let fs = CmdFindState::from_client(Some(c), CmdFindFlags::empty())
            .unwrap_or_else(|| CmdFindState::cleared(CmdFindFlags::empty()));
        let mut payload = Payload::new();
        payload.set_target(payload_target(&raw const fs));
        payload_add_find_state(&mut payload, Some(c), &raw const fs);
        payload
    }
}

/// Fires a client event, unless the client is gone. The client is only
/// borrowed while the payload is built, not while the event runs.
///
/// # Safety
/// The server must hold valid sessions, windows and panes.
pub unsafe fn events_fire_client(name: &str, id: ClientId) {
    unsafe {
        if let Some(payload) = with_client(id, |c| payload_for_client(c)) {
            events_fire(name, payload, null_mut());
        }
    }
}

/// The payload of a session event. A session that is being destroyed
/// has no target.
///
/// # Safety
/// `s` must be a valid session.
pub unsafe fn payload_for_session(s: *mut Session) -> Payload {
    unsafe {
        let mut payload = Payload::new();
        if session_alive(s) {
            let fs = CmdFindState::from_session(s, CmdFindFlags::empty());
            payload.set_target(payload_target(&raw const fs));
        }
        payload.set("session", payload_session(s));
        payload
    }
}

/// Fires a session event.
///
/// # Safety
/// `s` must be a valid session.
pub unsafe fn events_fire_session(name: &str, s: *mut Session) {
    unsafe { events_fire(name, payload_for_session(s), null_mut()) }
}

/// The payload of a window event.
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn payload_for_window(w: *mut Window) -> Payload {
    unsafe {
        let fs = CmdFindState::from_window(w, CmdFindFlags::empty())
            .unwrap_or_else(|| CmdFindState::cleared(CmdFindFlags::empty()));
        let mut payload = Payload::new();
        payload.set_target(payload_target(&raw const fs));
        payload.set("window", payload_window(w));
        payload
    }
}

/// Fires a window event.
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn events_fire_window(name: &str, w: *mut Window) {
    unsafe { events_fire(name, payload_for_window(w), null_mut()) }
}

/// The payload of a pane event: the pane and its window.
///
/// # Safety
/// `wp` must be a valid pane in a valid window.
pub unsafe fn payload_for_pane(wp: *mut WindowPane) -> Payload {
    unsafe {
        let fs = CmdFindState::from_pane(wp, CmdFindFlags::empty())
            .unwrap_or_else(|| CmdFindState::cleared(CmdFindFlags::empty()));
        let mut payload = Payload::new();
        payload.set_target(payload_target(&raw const fs));
        payload.set("pane", payload_pane(wp));
        if let Some(w) = (*wp).window.and_then(|id| window_from_id(id)) {
            payload.set("window", payload_window(w));
        }
        payload
    }
}

/// Fires a pane event.
///
/// # Safety
/// `wp` must be a valid pane in a valid window.
pub unsafe fn events_fire_pane(name: &str, wp: *mut WindowPane) {
    unsafe { events_fire(name, payload_for_pane(wp), null_mut()) }
}

/// The payload of a winlink event: its session, window and index. The
/// winlink is a copy, so this works for one that was just removed.
///
/// # Safety
/// The winlink's session and window must be valid or gone from the
/// registries.
pub unsafe fn payload_for_winlink(wl: Winlink) -> Payload {
    unsafe {
        let fs = CmdFindState::from_winlink(wl, CmdFindFlags::empty());
        let mut payload = Payload::new();
        let mut target = payload_target(&raw const fs);
        target.index = Some(wl.idx);
        payload.set_target(target);
        if let Some(s) = session_from_id(wl.session) {
            payload.set("session", payload_session(s));
        }
        if let Some(w) = window_from_id(wl.window) {
            payload.set("window", payload_window(w));
        }
        payload.set_int("window_index", wl.idx);
        payload
    }
}

/// Fires a winlink event.
///
/// # Safety
/// The winlink's session and window must be valid or gone from the
/// registries.
pub unsafe fn events_fire_winlink(name: &str, wl: Winlink) {
    unsafe { events_fire(name, payload_for_winlink(wl), null_mut()) }
}
