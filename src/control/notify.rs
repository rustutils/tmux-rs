// Copyright (c) 2012 Nicholas Marriott <nicholas.marriott@gmail.com>
// Copyright (c) 2012 George Nachman <tmux@georgester.com>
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

//! Control mode notifications (`%window-add @1`) for events.
//!
//! The control sink is registered for the events in [`CONTROL_EVENTS`] when
//! the server starts. [`control_notify_event`] gets each such event with
//! its payload and writes the notification to every control client that
//! should see it. The text and the rules for who gets what follow tmux
//! 3.8's control-notify.c.

use std::ptr::{null_mut};

use crate::control::control_notify_write;
use crate::events::{Payload, Sink, events_add_sink};
use crate::format::{FORMAT_NONE, FormatFlags, format_create, format_defaults, format_expand};
use crate::server::client::{Client, ClientFlag, ClientId, client_session};
use crate::server::state::{each_client, with_client, with_client_mut};
use crate::session::{session_curw_id, session_from_id, session_name, session_ptr_id};
use crate::window::{
    Window, WindowId, window_active_pane, window_from_id, winlink_find_by_window,
    winlink_find_by_window_id, winlink_window,
};

/// The events control clients are told about.
const CONTROL_EVENTS: [&str; 14] = [
    "pane-mode-changed",
    "window-layout-changed",
    "window-pane-changed",
    "window-unlinked",
    "window-linked",
    "window-renamed",
    "client-session-changed",
    "client-detached",
    "session-renamed",
    "session-created",
    "session-closed",
    "session-window-changed",
    "paste-buffer-changed",
    "paste-buffer-deleted",
];

/// Registers the control sink for its events, at server start.
pub fn control_build_events() {
    for name in CONTROL_EVENTS {
        events_add_sink(name, Sink::Control);
    }
}

/// Whether `c` is a control client that is set up and not exiting.
fn control_should_notify(c: &Client) -> bool {
    c.flags.intersects(ClientFlag::CONTROL)
        && !c.flags.intersects(ClientFlag::EXIT)
        && c.control_state.is_some()
}

/// The control clients to notify, attached to a session if
/// `need_session`.
fn control_clients(need_session: bool) -> Vec<ClientId> {
    let mut ids = Vec::new();
    each_client(|c| {
        if control_should_notify(c) && (!need_session || client_session(c).is_some()) {
            ids.push(c.id);
        }
    });
    ids
}

/// Writes a notification line to every control client that should see
/// it, `attached` limiting it to clients with a session.
fn control_notify_all(line: &str, attached: bool) {
    for id in control_clients(attached) {
        with_client_mut(id, |c| control_notify_write!(c, "{}", line));
    }
}

/// The control sink: writes the notification for an event.
///
/// # Safety
/// The client registry must hold valid clients, and the payload's entities
/// must be valid or gone from their registries.
pub unsafe fn control_notify_event(name: &str, payload: &Payload) {
    unsafe {
        let window = || payload.get_window("window").and_then(|id| window_from_id(id));
        match name {
            "pane-mode-changed" => {
                if let Some(value) = payload.print("pane") {
                    control_notify_all(&format!("%pane-mode-changed {value}"), false);
                }
            }
            "window-layout-changed" => {
                if let Some(w) = window() {
                    control_notify_layout_changed(w);
                }
            }
            "window-pane-changed" => {
                let Some(w) = window() else { return };
                let active = window_active_pane(w);
                if active.is_null() {
                    return;
                }
                let line = format!("%window-pane-changed @{} %{}", (*w).id, (*active).id);
                control_notify_all(&line, false);
            }
            "window-unlinked" | "window-linked" | "window-renamed" => {
                if let Some(w) = window() {
                    control_notify_window(name, w);
                }
            }
            "client-session-changed" => {
                let Some(cc) = payload.get_client("client") else {
                    return;
                };
                let Some((name, s)) = with_client(cc, |c| (c.name.clone(), client_session(c))) else {
                    return;
                };
                let Some(s) = s else {
                    return;
                };
                let session = session_name(s);
                for id in control_clients(true) {
                    with_client_mut(id, |c| {
                        if id == cc {
                            control_notify_write!(c, "%session-changed ${} {}", s.0, session);
                        } else {
                            control_notify_write!(
                                c,
                                "%client-session-changed {} ${} {}",
                                name,
                                s.0,
                                session
                            );
                        }
                    });
                }
            }
            "client-detached" => {
                if let Some(name) = payload.get_client("client").and_then(|id| with_client(id, |c| c.name.clone())) {
                    control_notify_all(&format!("%client-detached {name}"), false);
                }
            }
            "session-renamed" => {
                if let Some(s) = payload.get_session("session").and_then(|id| session_from_id(id)) {
                    let line = format!("%session-renamed ${} {}", (*s).id, (*s).name);
                    control_notify_all(&line, false);
                }
            }
            "session-created" | "session-closed" => control_notify_all("%sessions-changed", false),
            "session-window-changed" => {
                // A session being destroyed has no current window any more.
                let Some(s) = payload.get_session("session").and_then(|id| session_from_id(id)) else {
                    return;
                };
                if session_curw_id(session_ptr_id(s)).is_none() {
                    return;
                }
                let line = format!(
                    "%session-window-changed ${} @{}",
                    (*s).id,
                    (*winlink_window(session_curw_id(session_ptr_id(s)))).id
                );
                control_notify_all(&line, false);
            }
            "paste-buffer-changed" | "paste-buffer-deleted" => {
                if let Some(buffer) = payload.get_string("paste_buffer") {
                    control_notify_all(&format!("%{name} {buffer}"), false);
                }
            }
            _ => {}
        }
    }
}

/// %layout-change for every control client whose session has the window,
/// formatted for that client.
///
/// # Safety
/// `w` must be a valid window and the client registry hold valid clients.
unsafe fn control_notify_layout_changed(w: *mut Window) {
    const TEMPLATE: &[u8] =
        b"%layout-change #{window_id} #{window_layout} #{window_visible_layout} #{window_raw_flags}";
    unsafe {
        // When the last pane in a window is closed it has no layout root,
        // and the window goes away soon, so there is nothing to tell.
        if (*w).winlinks().is_empty() || (*w).state.layout.root().is_none() {
            return;
        }
        for id in control_clients(true) {
            // The line is expanded before the client is borrowed to
            // write: expanding reads the client.
            let line = with_client(id, |c| {
                let s = client_session(c);
                let wl = winlink_find_by_window(s?, WindowId((*w).id))?;
                // The control client made the tree, so it picks the layout format.
                let mut ft = format_create(Some(c), null_mut(), FORMAT_NONE, FormatFlags::empty());
                format_defaults(&mut ft, Some(c), s, Some(wl.id), None);
                Some(format_expand(&ft, TEMPLATE))
            });
            if let Some(Some(cp)) = line {
                with_client_mut(id, |c| control_notify_write!(c, "{}", String::from_utf8_lossy(&cp)));
            }
        }
    }
}

/// %window-add, %window-close or %window-renamed for clients whose session
/// has the window, the %unlinked-window-* form for the others.
///
/// # Safety
/// `w` must be a valid window and the client registry hold valid clients.
unsafe fn control_notify_window(event: &str, w: *mut Window) {
    unsafe {
        let (kind, suffix) = match event {
            "window-linked" => ("window-add", String::new()),
            "window-unlinked" => ("window-close", String::new()),
            _ => (
                "window-renamed",
                format!(" {}", (*w).name.as_deref().unwrap_or("")),
            ),
        };
        for id in control_clients(true) {
            with_client_mut(id, |c| {
                let cs = client_session(c);
                if cs.is_none_or(|cs| winlink_find_by_window_id(cs, (*w).id).is_none()) {
                    control_notify_write!(c, "%unlinked-{} @{}{}", kind, (*w).id, suffix);
                } else {
                    control_notify_write!(c, "%{} @{}{}", kind, (*w).id, suffix);
                }
            });
        }
    }
}
