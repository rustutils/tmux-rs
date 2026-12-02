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
use std::time::Duration;

use crate::compat::b64::b64_pton;
use crate::*;
use crate::options_::*;

pub mod parser;
pub mod table;

use parser::{Answer, Found, KeyConfig};
use table::KeyTable;

// Handle keys input from the outside terminal. The keys a terminal can
// send are a KeyTable (table.rs), built from the default tables, the
// terminal's description and the user-keys option.

/// Builds a terminal's key table (`tty_keys_build`). The tty must be
/// open, because the table has the keys of its description.
pub unsafe fn tty_keys_build(tty: *mut tty) {
    unsafe {
        // Only numeric keys map to user keys.
        let mut user_keys = Vec::new();
        let o = options_get(&mut *GLOBAL_OPTIONS, "user-keys");
        if !o.is_null() {
            for (key, value) in options_array_strings(o) {
                if let ArrayKey::Number(i) = key {
                    user_keys.push((i, value.as_bytes().to_vec()));
                }
            }
        }
        (*tty)
            .key_parser
            .set_table(KeyTable::build((*tty).term(), &user_keys));
    }
}

/// Drops a terminal's key table (`tty_keys_free`).
pub unsafe fn tty_keys_free(tty: *mut tty) {
    unsafe {
        (*tty).key_parser.set_table(KeyTable::new());
    }
}

/// Takes one key, mouse report or answer from what the terminal sent
/// (`tty_keys_next`). Returns 0 when there is nothing to take, also
/// when what is there may be the start of something and the escape
/// timer has to decide.
///
/// The parser says what stands at the start of the input. This
/// function does the rest: the timer, what an answer changes, focus,
/// and passing the key on.
pub unsafe fn tty_keys_next(c: *mut client) -> i32 {
    unsafe {
        let tty = &raw mut (*c).tty;

        // Get key buffer.
        if (*tty).in_.as_slice().is_empty() {
            return 0;
        }
        log_debug!(
            "{}: keys are {} ({:?})",
            _s((*c).name),
            (*tty).in_.len(),
            String::from_utf8_lossy((*tty).in_.as_slice())
        );

        // If the client has no session, there is nowhere to send input.
        if client_get_session(c).is_null() {
            log_debug!("{}: discard keys with no session", _s((*c).name));
            (*tty).key_timer = None;
            (*tty).flags &= !tty_flags::TTY_TIMER;
            let len = (*tty).in_.len();
            (*tty).in_.drain(len);
            return 1;
        }

        // The backspace key comes from termios VERASE. The terminfo kbs
        // entry is extremely unreliable, so cannot be safely used.
        let bspace: libc::cc_t = (*tty).tio.c_cc[libc::VERASE];
        let cfg = KeyConfig {
            erase: (bspace != libc::_POSIX_VDISABLE).then_some(bspace),
        };
        let queries = (*tty).queries;

        let mut found = (*tty)
            .key_parser
            .next((*tty).in_.as_slice(), false, cfg, queries);
        if found == Found::Partial {
            log_debug!(
                "{}: partial key {:?}",
                _s((*c).name),
                String::from_utf8_lossy((*tty).in_.as_slice())
            );

            if (*tty).flags.intersects(tty_flags::TTY_TIMER) {
                // If the timer is going, wait for it. Its callback has
                // cleared the handle when it has fired.
                if (*tty).key_timer.is_some() {
                    return 0;
                }
                found = (*tty)
                    .key_parser
                    .next((*tty).in_.as_slice(), true, cfg, queries);
            } else {
                // Get the time period.
                let mut delay = options_get_number___(&*GLOBAL_OPTIONS, "escape-time");
                if delay == 0 {
                    delay = 1;
                }
                // Inside a paste, give the rest of the end marker time.
                if delay < 500 && (*tty).key_parser.waits_for_paste_end((*tty).in_.as_slice()) {
                    log_debug!("{}: increasing delay (partial paste end)", _s((*c).name));
                    delay = 500;
                }
                // While the terminal owes an answer to tmux or to a
                // pane, give an answer that arrives in pieces time to
                // end.
                if ((*tty).queries.open() || !(*c).input_requests.is_empty()) && delay < 500 {
                    log_debug!("{}: increasing delay (active query)", _s((*c).name));
                    delay = 500;
                }
                // Start the timer.
                (*tty).key_timer = None;
                let cid = (*c).id;
                (*tty).key_timer = timer_add(
                    Duration::from_millis(delay as u64),
                    Box::new(move || tty_keys_timer_fire(cid)),
                );

                (*tty).flags |= tty_flags::TTY_TIMER;
                return 0;
            }
        }

        let mut m: mouse_event = zeroed();
        let (key, size) = match found {
            Found::Partial => {
                debug_assert!(false, "the parser waits with the timer run out");
                return 0;
            }
            Found::Discard { size } => {
                log_debug!("{}: discard {} bytes", _s((*c).name), size);
                (*tty).in_.drain(size);
                return 1;
            }
            Found::Key { key, size } => (key, size),
            Found::Mouse { report, size } => {
                m.x = report.x;
                m.y = report.y;
                m.b = report.b;
                m.lx = report.lx;
                m.ly = report.ly;
                m.lb = report.lb;
                m.sgr_type = u32::from(report.sgr_type);
                m.sgr_b = report.sgr_b;
                (keyc::KEYC_MOUSE as key_code, size)
            }
            Found::Answer { answer, size } => {
                tty_keys_answer(c, answer);
                (KEYC_UNKNOWN, size)
            }
        };
        log_debug!(
            "{}: complete key {:?} {:#x}",
            _s((*c).name),
            String::from_utf8_lossy(&(*tty).in_.as_slice()[..size]),
            key
        );

        // Remove key timer.
        (*tty).key_timer = None;
        (*tty).flags &= !tty_flags::TTY_TIMER;

        // Check for focus events.
        if key == keyc::KEYC_FOCUS_OUT as u64 {
            (*c).flags &= !client_flag::FOCUSED;
            window_update_focus(winlink_window((*client_get_session(c)).curw_id()));
            events_fire_client("client-focus-out", c);
        } else if key == keyc::KEYC_FOCUS_IN as u64 {
            (*c).flags |= client_flag::FOCUSED;
            events_fire_client("client-focus-in", c);
            window_update_focus(winlink_window((*client_get_session(c)).curw_id()));
        }

        // Fire the key.
        // The key keeps the bytes it was read from, so a paste can be
        // written to the pane as it was received.
        if key != KEYC_UNKNOWN {
            let buf = xmalloc(size).as_ptr().cast::<u8>();
            std::ptr::copy_nonoverlapping((*tty).in_.as_slice().as_ptr(), buf, size);
            let event =
                Box::leak(Box::new(key_event { client: null_mut(), key, m, buf, len: size })) as *mut key_event;
            if server_client_handle_key(c, event) == 0 {
                key_event_free(event);
            }
        }

        // Remove data from buffer.
        (*tty).in_.drain(size);

        1
    }
}

/// Key timer callback: the escape-time has elapsed, process the partial key.
unsafe fn tty_keys_timer_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        let tty = &raw mut (*c).tty;
        // Clear the handle so the "expired" check (`key_timer.is_none()`) works.
        (*tty).key_timer = None;
        if (*tty).flags.intersects(tty_flags::TTY_TIMER) {
            while tty_keys_next(c) != 0 {}
        }
    }
}

/// The colour a terminal wrote in an answer (`colour_parseX11`), None
/// when it is none.
fn tty_keys_colour(text: &[u8]) -> Option<i32> {
    let text = CString::new(text).ok()?;
    // SAFETY: the pointer is to a NUL terminated string that lives for
    // the call.
    let colour = unsafe { colour_parse_x11(text.as_ptr().cast()) };
    (colour != -1).then_some(colour)
}

/// The colour in a complete foreground or background colour answer at
/// the start of `buf`: whether it is the foreground, and the colour.
/// refresh-client -r passes on such an answer for a pane of a control
/// client.
pub fn tty_keys_colours(buf: &[u8]) -> Option<(bool, i32)> {
    let (foreground, text) = parser::colour_answer(buf)?;
    Some((foreground, tty_keys_colour(&text)?))
}

/// Carries out what an answer of the terminal changes.
unsafe fn tty_keys_answer(c: *mut client, answer: Answer) {
    unsafe {
        let tty = &raw mut (*c).tty;
        match answer {
            Answer::Nothing => (),
            Answer::Clipboard { clip, base64 } => {
                // Convert from base64. The output buffer must be big
                // enough for every 4 characters of input, rounded up.
                // C's string ends at a NUL byte.
                let needed = base64.len().div_ceil(4) * 3;
                let text = base64.split(|&b| b == 0).next().unwrap_or_default();
                let Ok(text) = CString::new(text) else { return };
                let mut out = vec![0u8; needed];
                let outlen = b64_pton(text.as_ptr().cast(), out.as_mut_ptr(), needed);
                if outlen == -1 {
                    return;
                }
                let data = &out[..outlen as usize];

                // Set reply if any: a pane's program may have asked.
                input_request_reply(c, &InputRequestData::Clipboard { buf: data, clip });

                // Create a buffer if requested (refresh-client -l).
                if (*tty).queries.clipboard {
                    paste_add(None, data);
                    (*tty).clipboard_timer = None;
                    (*tty).queries.clipboard = false;
                }
            }
            Answer::Sync { supported } => {
                if supported {
                    tty_parse_client_features(c, "sync", b",");
                    tty_update_features(tty);
                }
                (*tty).queries.have_sync = true;
            }
            Answer::DeviceAttributes { features } => {
                for feature in features {
                    tty_parse_client_features(c, feature, b",");
                }
                tty_update_features(tty);
                (*tty).queries.have_da = true;
            }
            Answer::SecondaryDeviceAttributes { terminal } => {
                if let Some(terminal) = terminal {
                    tty_default_features(c, terminal, 0);
                }
                tty_update_features(tty);
                (*tty).queries.have_da2 = true;
            }
            Answer::ExtendedDeviceAttributes { name, terminal } => {
                if let Some(terminal) = terminal {
                    tty_default_features(c, terminal, 0);
                }
                (*c).term_type = Some(String::from_utf8_lossy(&name).into_owned());
                tty_update_features(tty);
                (*tty).queries.have_xda = true;
            }
            Answer::SizeInCells { sx, sy } => {
                tty_set_size(tty, sx, sy, (*tty).xpixel, (*tty).ypixel);
            }
            Answer::SizeInPixels { xpixel, ypixel } => {
                // The size of a cell. C's test for zero is kept, a
                // terminal without columns has no cell size.
                let (sx, sy) = ((*tty).state.sx, (*tty).state.sy);
                let char_x = if xpixel != 0 { xpixel.checked_div(sx).unwrap_or(0) } else { 0 };
                let char_y = if ypixel != 0 { ypixel.checked_div(sy).unwrap_or(0) } else { 0 };
                tty_set_size(tty, sx, sy, char_x, char_y);
                tty_invalidate(tty);
                (*tty).queries.window_size = false;
                (*tty).queries.window_size_given_up = false;
                (*tty).size_timer = None;
            }
            Answer::Colour { foreground, text } => {
                if let Some(colour) = tty_keys_colour(&text) {
                    if foreground {
                        (*tty).state.fg = colour;
                        (*tty).queries.wait_fg = false;
                    } else {
                        (*tty).state.bg = colour;
                        (*tty).queries.wait_bg = false;
                    }
                }
            }
            Answer::Palette { index, text } => {
                if let Some(colour) = tty_keys_colour(&text) {
                    input_request_reply(c, &InputRequestData::Palette { idx: index, c: colour });
                }
            }
        }
    }
}
