// Copyright (c) 2015 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic;
use std::time::Duration;

use tmux_event::{defer, timer_add};

use crate::events::events_fire_winlink;
use crate::links::{Winlink, WinlinkFlags};
use crate::options::options_get_number_as;
use crate::server::client::{ClientFlag, client_session};
use crate::server::fns::server_status_session;
use crate::server::state::{each_client_mut, live_window_ids, session_exists, window_exists, with_session, with_session_mut, with_window, with_window_mut};
use crate::session::{SESSION_ALERTED, Session, SessionId, session_curw_id, session_is_attached, session_options};
use crate::status::status_message_set;
use crate::tty::term::TtyCodeCode;
use crate::tty::tty_putcode;
use crate::window::{WINDOW_ALERTFLAGS, WindowFlag, WindowId, window_add_ref, window_options, window_remove_ref, window_winlinks, winlink_add_flags};
use crate::tmux::GLOBAL_S_OPTIONS;

/// Visual option values
#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq, num_enum::TryFromPrimitive)]
pub enum VisualOption {
    Off,
    On,
    Both,
}

/// Alert option values
#[repr(i32)]
#[derive(Copy, Clone, num_enum::TryFromPrimitive)]
pub(crate) enum AlertOption {
    None,
    Any,
    Current,
    Other,
}

static ALERTS_FIRED: atomic::AtomicI32 = atomic::AtomicI32::new(0);

thread_local! {
    static ALERTS_LIST: RefCell<VecDeque<WindowId>> = const { RefCell::new(VecDeque::new()) };
}

/// Alerts timer callback: fires when silence timeout expires.
unsafe fn alerts_timer_fire(wid: WindowId) {
    unsafe {
        if !window_exists(wid) {
            return;
        }
        log_debug!("@{} alerts timer expired", wid.0);
        alerts_queue(wid, WindowFlag::SILENCE);
    }
}

unsafe fn alerts_callback() {
    unsafe {
        ALERTS_LIST.with_borrow_mut(|alerts_list| {
            while let Some(w) = alerts_list.pop_front() {
                let alerts = alerts_check_all(w);
                log_debug!("@{} alerts check, alerts {:#x}", w.0, alerts);

                with_window_mut(w, |w| {
                    w.alerts_queued = 0;
                    w.flags &= !WINDOW_ALERTFLAGS;
                });
                window_remove_ref(w, "alerts_callback");
            }
        });
        ALERTS_FIRED.store(0, atomic::Ordering::Release);
    }
}

unsafe fn alerts_action_applies(wl: Winlink, name: &str) -> bool {
    unsafe {
        let s = Some(wl.session).filter(|&id| session_exists(id));
        if s.is_none() {
            return false;
        }
        match AlertOption::try_from(options_get_number_as::<i32>(&*session_options(s).unwrap_or(GLOBAL_S_OPTIONS), name)) {
            Ok(AlertOption::Any) => true,
            Ok(AlertOption::Current) => Some(wl.id) == session_curw_id(s),
            Ok(AlertOption::Other) => Some(wl.id) != session_curw_id(s),
            _ => false,
        }
    }
}

unsafe fn alerts_check_all(w: WindowId) -> WindowFlag {
    unsafe { alerts_check_bell(w) | alerts_check_activity(w) | alerts_check_silence(w) }
}

pub(crate) unsafe fn alerts_check_session(s: SessionId) {
    unsafe {
        for wl in with_session(s, Session::windows).unwrap_or_default() {
            if window_exists(wl.window) {
                alerts_check_all(wl.window);
            }
        }
    }
}

unsafe fn alerts_enabled(w: WindowId, flags: WindowFlag) -> bool {
    unsafe {
        if flags.intersects(WindowFlag::BELL)
            && options_get_number_as::<i64>(&*window_options(w), "monitor-bell") != 0
        {
            return true;
        }
        if flags.intersects(WindowFlag::ACTIVITY)
            && options_get_number_as::<i64>(&*window_options(w), "monitor-activity") != 0
        {
            return true;
        }
        if flags.intersects(WindowFlag::SILENCE)
            && options_get_number_as::<i64>(&*window_options(w), "monitor-silence") != 0
        {
            return true;
        }
    }

    false
}

pub(crate) unsafe fn alerts_reset_all() {
    unsafe {
        for w in live_window_ids() {
            alerts_reset(w);
        }
    }
}

unsafe fn alerts_reset(w: WindowId) {
    unsafe {
        let silence: i64 = options_get_number_as(&*window_options(w), "monitor-silence");
        log_debug!("@{} alerts timer reset {}", w.0, silence);
        // Setting the timer drops the one there was, which cancels it.
        let timer = if silence != 0 {
            timer_add(Duration::from_secs(silence as u64), Box::new(move || alerts_timer_fire(w)))
        } else {
            None
        };
        with_window_mut(w, |w| {
            w.flags &= !WindowFlag::SILENCE;
            w.alerts_timer = timer;
        });
    }
}

pub(crate) unsafe fn alerts_queue(w: WindowId, flags: WindowFlag) {
    unsafe {
        alerts_reset(w);

        let added = with_window_mut(w, |w| {
            let added = (w.flags & flags) != flags;
            w.flags |= flags;
            added
        });
        if added == Some(true) {
            log_debug!("@{} alerts flags added {:#x}", w.0, flags);
        }

        if alerts_enabled(w, flags) {
            let queue = with_window_mut(w, |w| {
                let queue = w.alerts_queued == 0;
                w.alerts_queued = 1;
                queue
            });
            if queue == Some(true) {
                ALERTS_LIST.with_borrow_mut(|alerts_list| alerts_list.push_back(w));
                window_add_ref(w, "alerts_queue");
            }

            if ALERTS_FIRED.load(atomic::Ordering::Acquire) == 0 {
                log_debug!("alerts check queued (by @{})", w.0);
                defer(Box::new(|| alerts_callback()));
                ALERTS_FIRED.store(1, atomic::Ordering::Release);
            }
        }
    }
}

unsafe fn alerts_check_bell(w: WindowId) -> WindowFlag {
    unsafe {
        if !with_window(w, |w| w.flags.intersects(WindowFlag::BELL)).unwrap_or(false) {
            return WindowFlag::empty();
        }
        if options_get_number_as::<i64>(&*window_options(w), "monitor-bell") == 0 {
            return WindowFlag::empty();
        }

        for wl in window_winlinks(w) {
            let s = Some(wl.session).filter(|&id| session_exists(id));
            if let Some(s) = s {
                with_session_mut(s, |s| s.flags &= !SESSION_ALERTED);
            }
        }

        for wl in window_winlinks(w) {
            // Bells are allowed even if there is an existing bell (so do
            // not check WINLINK_BELL).
            let s = Some(wl.session).filter(|&id| session_exists(id));
            if s.is_none() { continue; }
            if session_curw_id(s) != Some(wl.id) || !session_is_attached(s) {
                winlink_add_flags(wl.id, WinlinkFlags::WINLINK_BELL);
                if let Some(s) = s {
                    server_status_session(s);
                }
            }
            if !alerts_action_applies(wl, "bell-action") {
                continue;
            }
            events_fire_winlink("alert-bell", wl);

            // Each session shows one message for the window.
            let alerted = s.and_then(|s| {
                with_session_mut(s, |s| {
                    let alerted = s.flags & SESSION_ALERTED != 0;
                    s.flags |= SESSION_ALERTED;
                    alerted
                })
            });
            if alerted != Some(false) {
                continue;
            }

            alerts_set_message(wl, "Bell", "visual-bell");
        }
    }
    WindowFlag::BELL
}

unsafe fn alerts_check_activity(w: WindowId) -> WindowFlag {
    unsafe {
        if !with_window(w, |w| w.flags.intersects(WindowFlag::ACTIVITY)).unwrap_or(false) {
            return WindowFlag::empty();
        }
        if options_get_number_as::<i64>(&*window_options(w), "monitor-activity") == 0 {
            return WindowFlag::empty();
        }

        for wl in window_winlinks(w) {
            let s = Some(wl.session).filter(|&id| session_exists(id));
            if let Some(s) = s {
                with_session_mut(s, |s| s.flags &= !SESSION_ALERTED);
            }
        }

        for wl in window_winlinks(w) {
            let s = Some(wl.session).filter(|&id| session_exists(id));
            if s.is_none() { continue; }
            if session_curw_id(s) != Some(wl.id) || !session_is_attached(s) {
                winlink_add_flags(wl.id, WinlinkFlags::WINLINK_ACTIVITY);
                if let Some(s) = s {
                    server_status_session(s);
                }
            }
            if !alerts_action_applies(wl, "activity-action") {
                continue;
            }
            events_fire_winlink("alert-activity", wl);

            // Each session shows one message for the window.
            let alerted = s.and_then(|s| {
                with_session_mut(s, |s| {
                    let alerted = s.flags & SESSION_ALERTED != 0;
                    s.flags |= SESSION_ALERTED;
                    alerted
                })
            });
            if alerted != Some(false) {
                continue;
            }

            alerts_set_message(wl, "Activity", "visual-activity");
        }
    }
    WindowFlag::ACTIVITY
}

unsafe fn alerts_check_silence(w: WindowId) -> WindowFlag {
    unsafe {
        if !with_window(w, |w| w.flags.intersects(WindowFlag::SILENCE)).unwrap_or(false) {
            return WindowFlag::empty();
        }
        if options_get_number_as::<i64>(&*window_options(w), "monitor-silence") == 0 {
            return WindowFlag::empty();
        }

        for wl in window_winlinks(w) {
            let s = Some(wl.session).filter(|&id| session_exists(id));
            if let Some(s) = s {
                with_session_mut(s, |s| s.flags &= !SESSION_ALERTED);
            }
        }

        for wl in window_winlinks(w) {
            if wl.flags.intersects(WinlinkFlags::WINLINK_SILENCE) {
                continue;
            }
            let s = Some(wl.session).filter(|&id| session_exists(id));
            if s.is_none() { continue; }
            if session_curw_id(s) != Some(wl.id) || !session_is_attached(s) {
                winlink_add_flags(wl.id, WinlinkFlags::WINLINK_SILENCE);
                if let Some(s) = s {
                    server_status_session(s);
                }
            }
            if !alerts_action_applies(wl, "silence-action") {
                continue;
            }
            events_fire_winlink("alert-silence", wl);

            // Each session shows one message for the window.
            let alerted = s.and_then(|s| {
                with_session_mut(s, |s| {
                    let alerted = s.flags & SESSION_ALERTED != 0;
                    s.flags |= SESSION_ALERTED;
                    alerted
                })
            });
            if alerted != Some(false) {
                continue;
            }

            alerts_set_message(wl, "Silence", "visual-silence");
        }
    }

    WindowFlag::SILENCE
}

unsafe fn alerts_set_message(wl: Winlink, type_: &str, option: &str) {
    unsafe {
        let s = Some(wl.session).filter(|&id| session_exists(id));
        if s.is_none() { return; }
        let visual =
            VisualOption::try_from(options_get_number_as::<i32>(&*session_options(s).unwrap_or(GLOBAL_S_OPTIONS), option));

        each_client_mut(|c| {
            if client_session(c) != s || c.flags.intersects(ClientFlag::CONTROL) {
                return;
            }

            if matches!(visual, Ok(VisualOption::Off | VisualOption::Both)) {
                c.with_tty(|tty| tty_putcode(tty, TtyCodeCode::Bel));
            }
            if matches!(visual, Ok(VisualOption::Off)) {
                return;
            }
            if session_curw_id(s) == Some(wl.id) {
                status_message_set!(Some(c), -1, 1, false, false, "{type_} in current window",);
            } else {
                status_message_set!(Some(c), -1, 1, false, false, "{type_} in window {}", wl.idx);
            }
        });
    }
}
