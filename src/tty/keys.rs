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
use std::ffi::CString;
use std::time::Duration;

use tmux_event::timer_add;

use crate::colour::colour_parse_x11;
use crate::compat::b64::b64_decode;
use crate::events::events_fire_client;
use crate::input::{InputRequestData, input_request_reply};
use crate::keys::bytes::KeyBytes;
use crate::keys::codes::{KEYC_UNKNOWN, KeyCode, KeyEvent, Keyc};
use crate::keys::mouse::MouseEvent;
use crate::libc;
use crate::options::{ArrayKey, global_option_array_strings, global_option_number};
use crate::paste::paste_add;
use crate::server::client::{
    ClientFlag, ClientId, client_get_session, server_client_handle_key,
    server_client_update_theme_colours,
};
use crate::session::{session_ptr_id, session_theme_changed};
use crate::tty::term::{tty_default_features, tty_parse_client_features};
use crate::tty::{Tty, TtyFlags, tty_invalidate, tty_set_size, tty_update_features};
use crate::window::{window_update_focus, winlink_window};
use crate::server::state::{with_client, with_client_mut};

pub mod parser;
pub mod table;

use parser::{Answer, Found, KeyConfig};
use table::KeyTable;

// Handle keys input from the outside terminal. The keys a terminal can
// send are a KeyTable (table.rs), built from the default tables, the
// terminal's description and the user-keys option.

/// Builds a terminal's key table (`tty_keys_build`). The tty must be
/// open, because the table has the keys of its description.
pub fn tty_keys_build(tty: &mut Tty) {
    // Only numeric keys map to user keys.
    let user_keys: Vec<(u32, Vec<u8>)> = global_option_array_strings("user-keys")
        .into_iter()
        .filter_map(|(key, value)| match key {
            ArrayKey::Number(i) => Some((i, value.as_bytes().to_vec())),
            _ => None,
        })
        .collect();
    tty.key_parser.set_table(KeyTable::build(tty.term(), &user_keys));
}

/// Drops a terminal's key table (`tty_keys_free`).
pub fn tty_keys_free(tty: &mut Tty) {
    tty.key_parser.set_table(KeyTable::new());
}

/// What the key loop needs to know of a terminal's client, read before
/// it parses.
#[derive(Clone, Copy)]
struct ParseEnv {
    /// The client has a session to send input to.
    has_session: bool,
    /// A pane waits for an answer of the terminal.
    requests_pending: bool,
    /// The escape-time option, in milliseconds.
    escape_time: i64,
}

/// What the key loop found at the start of a terminal's input.
enum Parsed {
    /// Nothing to take now: there is no input, or what is there may be
    /// the start of something and the escape timer decides.
    Wait,
    /// Input was thrown away. Look again.
    Again,
    /// A key, mouse report or answer, already taken from the input.
    Found {
        key: KeyCode,
        m: MouseEvent,
        bytes: KeyBytes,
        answer: Option<Answer>,
    },
}

/// The parse step of the key loop (the first half of 3.8's
/// `tty_keys_next`): looks at the start of the input of `tty`, starts or
/// waits for the escape timer, and takes what it found out of the
/// input. What the client does with it is the rest of
/// [`tty_keys_next`].
fn tty_keys_parse(tty: &mut Tty, env: ParseEnv) -> Parsed {
    let cid = tty.client;

    // Get key buffer.
    if tty.in_.as_slice().is_empty() {
        return Parsed::Wait;
    }
    log_debug!(
        "{cid:?}: keys are {} ({:?})",
        tty.in_.len(),
        String::from_utf8_lossy(tty.in_.as_slice())
    );

    // If the client has no session, there is nowhere to send input.
    if !env.has_session {
        log_debug!("{cid:?}: discard keys with no session");
        tty.key_timer = None;
        tty.flags &= !TtyFlags::TTY_TIMER;
        let len = tty.in_.len();
        tty.in_.drain(len);
        return Parsed::Again;
    }

    // The backspace key comes from termios VERASE. The terminfo kbs
    // entry is extremely unreliable, so cannot be safely used.
    let bspace: libc::cc_t =
        tty.tio.as_ref().map_or(0, |tio| tio.special_codes[rustix::termios::SpecialCodeIndex::VERASE]);
    let cfg = KeyConfig {
        erase: (bspace != libc::_POSIX_VDISABLE).then_some(bspace),
    };
    let queries = tty.queries;

    let mut found = tty.key_parser.next(tty.in_.as_slice(), false, cfg, queries);
    if found == Found::Partial {
        log_debug!("{cid:?}: partial key {:?}", String::from_utf8_lossy(tty.in_.as_slice()));

        if tty.flags.intersects(TtyFlags::TTY_TIMER) {
            // If the timer is going, wait for it. Its callback has
            // cleared the handle when it has fired.
            if tty.key_timer.is_some() {
                return Parsed::Wait;
            }
            found = tty.key_parser.next(tty.in_.as_slice(), true, cfg, queries);
        } else {
            // Get the time period.
            let mut delay = env.escape_time;
            if delay == 0 {
                delay = 1;
            }
            // Inside a paste, give the rest of the end marker time.
            if delay < 500 && tty.key_parser.waits_for_paste_end(tty.in_.as_slice()) {
                log_debug!("{cid:?}: increasing delay (partial paste end)");
                delay = 500;
            }
            // While the terminal owes an answer to tmux or to a pane,
            // give an answer that arrives in pieces time to end.
            if (tty.queries.open() || env.requests_pending) && delay < 500 {
                log_debug!("{cid:?}: increasing delay (active query)");
                delay = 500;
            }
            // Start the timer.
            tty.key_timer = timer_add(
                Duration::from_millis(delay as u64),
                Box::new(move || tty_keys_timer_fire(cid)),
            );

            tty.flags |= TtyFlags::TTY_TIMER;
            return Parsed::Wait;
        }
    }

    let mut m = MouseEvent::default();
    let (key, size, answer) = match found {
        Found::Partial => {
            debug_assert!(false, "the parser waits with the timer run out");
            return Parsed::Wait;
        }
        Found::Discard { size } => {
            log_debug!("{cid:?}: discard {size} bytes");
            tty.in_.drain(size);
            return Parsed::Again;
        }
        Found::Key { key, size } => (key, size, None),
        Found::Mouse { report, size } => {
            m.report = report;
            (Keyc::Mouse as KeyCode, size, None)
        }
        Found::Answer { answer, size } => (KEYC_UNKNOWN, size, Some(answer)),
    };
    log_debug!(
        "{cid:?}: complete key {:?} {:#x}",
        String::from_utf8_lossy(&tty.in_.as_slice()[..size]),
        key
    );

    // Remove key timer.
    tty.key_timer = None;
    tty.flags &= !TtyFlags::TTY_TIMER;

    // The key keeps the bytes it was read from, so a paste can be
    // written to the pane as it was received. They leave the input
    // now, before the client acts on the key (3.8 drains after).
    let bytes = KeyBytes::new(&tty.in_.as_slice()[..size]);
    tty.in_.drain(size);
    Parsed::Found { key, m, bytes, answer }
}

/// Takes one key, mouse report or answer from what the terminal of
/// client `c` sent (`tty_keys_next`). Returns 0 when there is nothing to
/// take, also when what is there may be the start of something and the
/// escape timer has to decide.
///
/// The parse step runs in one borrow of the tty; what the client does
/// with what it found runs after, without one.
///
/// # Safety
/// `c` must be a valid client with an open tty.
pub unsafe fn tty_keys_next(id: ClientId) -> i32 {
    unsafe {
        let Some(parsed) = with_client(id, |c| {
            let env = ParseEnv {
                has_session: !client_get_session(c).is_null(),
                requests_pending: !c.input_requests.is_empty(),
                escape_time: global_option_number("escape-time"),
            };
            c.with_tty(|tty| tty_keys_parse(tty, env))
        }) else {
            return 0;
        };
        match parsed {
            Parsed::Wait => 0,
            Parsed::Again => 1,
            // The dispatch step: what the client does with what was
            // found, without a borrow of the tty or the client.
            Parsed::Found { key, m, bytes, answer } => {
                if let Some(answer) = answer {
                    tty_keys_answer(id, answer);
                }

                // Check for focus events.
                if key == Keyc::FocusOut as u64 || key == Keyc::FocusIn as u64 {
                    let focused = key == Keyc::FocusIn as u64;
                    let s = with_client_mut(id, |c| {
                        c.flags.set(ClientFlag::FOCUSED, focused);
                        client_get_session(c)
                    });
                    let Some(s) = s else {
                        return 1;
                    };
                    if focused {
                        events_fire_client("client-focus-in", id);
                        window_update_focus(winlink_window((*s).curw_id()));
                    } else {
                        window_update_focus(winlink_window((*s).curw_id()));
                        events_fire_client("client-focus-out", id);
                    }
                }

                // Fire the key.
                if key != KEYC_UNKNOWN {
                    server_client_handle_key(id, KeyEvent { client: None, key, m }, bytes);
                }
                1
            }
        }
    }
}

/// Key timer callback: the escape-time has elapsed, process the partial key.
fn tty_keys_timer_fire(cid: ClientId) {
    // Clear the handle so the "expired" check (`key_timer.is_none()`) works.
    let waiting = crate::tty::try_with_tty(cid, |tty| {
        tty.key_timer = None;
        tty.flags.intersects(TtyFlags::TTY_TIMER)
    });
    if waiting == Some(true) {
        // SAFETY: the timer fires from the event loop, outside any other
        // use of the client, which is looked up by its ID in this turn.
        unsafe { while tty_keys_next(cid) != 0 {} }
    }
}

/// The colour a terminal wrote in an answer (`colour_parseX11`), None
/// when it is none.
fn tty_keys_colour(text: &[u8]) -> Option<i32> {
    let text = CString::new(text).ok()?;
    let colour = colour_parse_x11(&text);
    (!colour.is_none()).then_some(colour.raw())
}

/// The colour in a complete foreground or background colour answer at
/// the start of `buf`: whether it is the foreground, and the colour.
/// refresh-client -r passes on such an answer for a pane of a control
/// client.
pub fn tty_keys_colours(buf: &[u8]) -> Option<(bool, i32)> {
    let (foreground, text) = parser::colour_answer(buf)?;
    Some((foreground, tty_keys_colour(&text)?))
}

/// Takes the clipboard a terminal answered with: a pane's program that
/// asked is told. Returns the text to make a buffer of, when
/// refresh-client -l asked.
fn tty_keys_clipboard_answer(id: ClientId, clip: u8, base64: &[u8]) -> Option<Vec<u8>> {
    // Convert from base64. The output buffer must be big
    // enough for every 4 characters of input, rounded up.
    // C's string ends at a NUL byte.
    let needed = base64.len().div_ceil(4) * 3;
    let text = base64.split(|&b| b == 0).next().unwrap_or_default();
    let mut out = vec![0u8; needed];
    let outlen = b64_decode(text, &mut out)?;
    out.truncate(outlen);
    let data = out.as_slice();

    // Set reply if any: a pane's program may have asked.
    input_request_reply(id, &InputRequestData::Clipboard { buf: data, clip });

    // Create a buffer if requested (refresh-client -l).
    let asked = with_client(id, |c| {
        c.with_tty(|tty| {
            let asked = tty.queries.clipboard;
            if asked {
                tty.clipboard_timer = None;
                tty.queries.clipboard = false;
            }
            asked
        })
    });
    (asked == Some(true)).then_some(out)
}

/// Carries out what an answer of the terminal changes.
///
/// The client is borrowed per step: an answer to a pane's request goes
/// on to the pane.
///
/// # Safety
/// The client must have an open tty.
unsafe fn tty_keys_answer(id: ClientId, answer: Answer) {
    unsafe {
        match answer {
            Answer::Nothing => (),
            Answer::Clipboard { clip, base64 } => {
                if let Some(data) = tty_keys_clipboard_answer(id, clip, &base64) {
                    paste_add(None, data);
                }
            }
            Answer::Sync { supported } => {
                with_client_mut(id, |c| {
                    if supported {
                        tty_parse_client_features(c, "sync", b",");
                        tty_update_features(c);
                    }
                    c.with_tty(|tty| tty.queries.have_sync = true);
                });
            }
            Answer::DeviceAttributes { features } => {
                with_client_mut(id, |c| {
                    let disabled = c.term_nofeatures;
                    c.term_features.add_all(features, disabled);
                    tty_update_features(c);
                    c.with_tty(|tty| tty.queries.have_da = true);
                });
            }
            Answer::SecondaryDeviceAttributes { terminal } => {
                with_client_mut(id, |c| {
                    if let Some(terminal) = terminal {
                        tty_default_features(c, terminal, 0);
                    }
                    tty_update_features(c);
                    c.with_tty(|tty| tty.queries.have_da2 = true);
                });
            }
            Answer::ExtendedDeviceAttributes { name, terminal } => {
                with_client_mut(id, |c| {
                    if let Some(terminal) = terminal {
                        tty_default_features(c, terminal, 0);
                    }
                    c.term_type = Some(String::from_utf8_lossy(&name).into_owned());
                    tty_update_features(c);
                    c.with_tty(|tty| tty.queries.have_xda = true);
                });
            }
            Answer::SizeInCells { sx, sy } => {
                crate::tty::try_with_tty(id, |tty| {
                    let (xpixel, ypixel) = (tty.xpixel, tty.ypixel);
                    tty_set_size(tty, sx, sy, xpixel, ypixel);
                });
            }
            Answer::SizeInPixels { xpixel, ypixel } => {
                crate::tty::try_with_tty(id, |tty| {
                    // The size of a cell. C's test for zero is kept, a
                    // terminal without columns has no cell size.
                    let (sx, sy) = (tty.state.sx, tty.state.sy);
                    let char_x = if xpixel != 0 { xpixel.checked_div(sx).unwrap_or(0) } else { 0 };
                    let char_y = if ypixel != 0 { ypixel.checked_div(sy).unwrap_or(0) } else { 0 };
                    tty_set_size(tty, sx, sy, char_x, char_y);
                    tty_invalidate(tty);
                    tty.queries.window_size = false;
                    tty.queries.window_size_given_up = false;
                    tty.size_timer = None;
                });
            }
            Answer::Colour { foreground, text } => {
                if let Some(colour) = tty_keys_colour(&text) {
                    let changed = crate::tty::try_with_tty(id, |tty| {
                        if foreground {
                            tty.state.fg = colour;
                            tty.queries.wait_fg = false;
                            false
                        } else {
                            let changed = tty.state.bg != colour;
                            tty.state.bg = colour;
                            tty.queries.wait_bg = false;
                            changed
                        }
                    });
                    // The background may make another theme.
                    if changed == Some(true) {
                        with_client(id, |c| server_client_update_theme_colours(Some(c)));
                    }
                }
                // Programs that asked are told the theme again now that
                // the colours are known.
                if let Some(s) = with_client(id, |c| client_get_session(c)) {
                    session_theme_changed(session_ptr_id(s));
                }
            }
            Answer::Palette { index, text } => {
                if let Some(colour) = tty_keys_colour(&text) {
                    input_request_reply(id, &InputRequestData::Palette { idx: index, c: colour });
                }
            }
        }
    }
}
