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

use table::{KeyTable, Lookup};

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

unsafe fn tty_keys_next1(
    tty: *mut tty,
    buf: *const u8,
    len: usize,
    key: *mut key_code,
    size: *mut usize,
    expired: i32,
) -> i32 {
    unsafe {
        let mut ud: Utf8Data = Utf8Data::empty();
        let mut more: Utf8State;

        // log_debug!("{}: next key is {} (%.*s) (expired=%d)", _s((*c).name), len, len as i32, buf, expired);

        // Is this a known key?
        *size = 0;
        if let Lookup::Key {
            key: found,
            size: found_size,
            longer,
        } = (*tty)
            .key_parser
            .table()
            .lookup(std::slice::from_raw_parts(buf, len))
        {
            *size = found_size;
            if longer && expired == 0 {
                return 1;
            }
            *key = found;
            return 0;
        }

        // Is this valid UTF-8?
        more = ud.open(*buf);
        if more == Utf8State::More {
            *size = ud.size as usize;
            if len < ud.size as usize {
                if expired == 0 {
                    return 1;
                }
                return -1;
            }
            for i in 1..ud.size {
                more = ud.append(*buf.add(i as usize));
            }
            if more != Utf8State::Done {
                return -1;
            }

            let Ok(uc_val) = ud.encode() else { return -1 };
            *key = uc_val as u64;

            return 0;
        }

        -1
    }
}

// Process at least one key in the buffer. Return 0 if no keys present.

pub unsafe fn tty_keys_next(tty: *mut tty) -> i32 {
    unsafe {
        let c = (*tty).client;
        let mut size: usize = 0;
        let mut expired = 0;
        let mut key: key_code = 0;
        let mut onlykey: key_code;
        let mut m: mouse_event = zeroed();

        // Get key buffer.
        let buf = (*tty).in_.as_slice().as_ptr();
        let len = (*tty).in_.len();
        if len == 0 {
            return 0;
        }
        log_debug!(
            "{}: keys are {} ({:?})",
            _s((*c).name),
            len,
            String::from_utf8_lossy(std::slice::from_raw_parts(buf, len))
        );

        // For one commit debug builds ask the new parser first and
        // compare what it says with what the old code does.
        #[cfg(debug_assertions)]
        let said = {
            let input = (*tty).in_.as_slice().to_vec();
            let bspace = (*tty).tio.c_cc[libc::VERASE];
            let cfg = parser::KeyConfig {
                erase: (bspace != libc::_POSIX_VDISABLE).then_some(bspace),
            };
            let queries = parser::Queries {
                have_da: (*tty).flags.intersects(tty_flags::TTY_HAVEDA),
                have_da2: (*tty).flags.intersects(tty_flags::TTY_HAVEDA2),
                have_xda: (*tty).flags.intersects(tty_flags::TTY_HAVEXDA),
                clipboard: (*tty).flags.intersects(tty_flags::TTY_OSC52QUERY),
            };
            let mut said = (*tty).key_parser.next(&input, false, cfg, queries);
            if said == parser::Found::Partial
                && (*tty).flags.intersects(tty_flags::TTY_TIMER)
                && (*tty).key_timer.is_none()
            {
                said = (*tty).key_parser.next(&input, true, cfg, queries);
            }
            (said, input)
        };

        let mut start = true;
        'first_key: loop {
            'discard_key: {
                'complete_key: {
                    'partial_key: {
                        if start {
                            start = false;

                            // Is this a clipboard response?
                            match tty_keys_clipboard(tty, buf.cast(), len, &raw mut size) {
                                0 => {
                                    // yes
                                    key = KEYC_UNKNOWN;
                                    break 'complete_key;
                                }
                                -1 => (),                // no, or not valid
                                1 => break 'partial_key, // partial
                                _ => (),
                            }

                            // Is this a primary device attributes response?
                            match tty_keys_device_attributes(tty, buf.cast(), len, &raw mut size) {
                                0 =>
                                // yes
                                {
                                    key = KEYC_UNKNOWN;
                                    break 'complete_key;
                                }
                                -1 => (),                // no, or not valid
                                1 => break 'partial_key, // partial
                                _ => (),
                            }

                            // Is this a secondary device attributes response?
                            match tty_keys_device_attributes2(tty, buf.cast(), len, &raw mut size) {
                                0 => {
                                    // yes
                                    key = KEYC_UNKNOWN;
                                    break 'complete_key;
                                }
                                -1 => (),                // no, or not valid
                                1 => break 'partial_key, // partial
                                _ => (),
                            }

                            // Is this an extended device attributes response?
                            match tty_keys_extended_device_attributes(
                                tty,
                                buf.cast(),
                                len,
                                &raw mut size,
                            ) {
                                0 => {
                                    // yes
                                    key = KEYC_UNKNOWN;
                                    break 'complete_key;
                                }
                                -1 => (), // no, or not valid
                                1 => break 'partial_key,
                                _ => (),
                            }

                            // Is this a colours response?
                            match tty_keys_colours(
                                tty,
                                buf.cast(),
                                len,
                                &raw mut size,
                                &raw mut (*tty).state.fg,
                                &raw mut (*tty).state.bg,
                            ) {
                                0 => {
                                    // yes
                                    key = KEYC_UNKNOWN;
                                    break 'complete_key;
                                }
                                -1 => (), // no, or not valid
                                1 => break 'partial_key,
                                _ => (),
                            }

                            // Is this a palette response?
                            match tty_keys_palette(tty, buf.cast(), len, &raw mut size) {
                                0 => {
                                    // yes
                                    key = KEYC_UNKNOWN;
                                    break 'complete_key;
                                }
                                -1 => (), // no, or not valid
                                1 => break 'partial_key,
                                _ => (),
                            }

                            // Is this a mouse key press?
                            match tty_keys_mouse(tty, buf.cast(), len, &raw mut size, &raw mut m) {
                                0 => {
                                    // yes
                                    key = keyc::KEYC_MOUSE as u64;
                                    break 'complete_key;
                                }
                                -1 => (), // no, or not valid
                                -2 => {
                                    // yes, but we don't care.
                                    key = keyc::KEYC_MOUSE as u64;
                                    break 'discard_key;
                                }
                                1 => break 'partial_key,
                                _ => (),
                            }

                            // Is this an extended key press?
                            match tty_keys_extended_key(
                                tty,
                                buf.cast(),
                                len,
                                &raw mut size,
                                &raw mut key,
                            ) {
                                0 => {
                                    // yes
                                    break 'complete_key;
                                }
                                -1 => (), // no, or not valid
                                1 => break 'partial_key,
                                _ => (),
                            }
                        } // if start

                        // 'first_key:
                        // Try to lookup complete key.
                        let n = tty_keys_next1(
                            tty,
                            buf.cast(),
                            len,
                            &raw mut key,
                            &raw mut size,
                            expired,
                        );
                        if n == 0 {
                            // found
                            break 'complete_key;
                        }
                        if n == 1 {
                            break 'partial_key;
                        }

                        // If not a complete key, look for key with an escape prefix (meta
                        // modifier).
                        if *buf == b'\x1b' && len > 1 {
                            // Look for a key without the escape.
                            let n = tty_keys_next1(
                                tty,
                                buf.add(1).cast(),
                                len - 1,
                                &raw mut key,
                                &raw mut size,
                                expired,
                            );
                            if n == 0 {
                                // found
                                if key & KEYC_IMPLIED_META != 0 {
                                    // We want the escape key as well as the xterm
                                    // key, because the xterm sequence implicitly
                                    // includes the escape (so if we see
                                    // \x1b\x1b[1;3D we know it is an Escape
                                    // followed by M-Left, not just M-Left).
                                    key = b'\x1b' as u64;
                                    size = 1;
                                    break 'complete_key;
                                }
                                key |= KEYC_META;
                                size += 1;
                                break 'complete_key;
                            }
                            if n == 1 {
                                // partial
                                break 'partial_key;
                            }
                        }

                        // At this point, we know the key is not partial (with or without
                        // escape). So pass it through even if the timer has not expired.
                        if *buf == b'\x1b' && len >= 2 {
                            key = *buf.add(1) as u64 | KEYC_META;
                            size = 2;
                        } else {
                            key = *buf as u64;
                            size = 1;
                        }

                        // C-Space is special.
                        if (key & KEYC_MASK_KEY) == c0::C0_NUL as u64 {
                            key = b' ' as u64 | KEYC_CTRL | (key & KEYC_META);
                        }

                        // Fix up all C0 control codes that don't have a dedicated key into
                        // corresponding Ctrl keys. Convert characters in the A-Z range into
                        // lowercase, so ^A becomes a|CTRL.
                        onlykey = key & KEYC_MASK_KEY;
                        if onlykey < 0x20
                            && onlykey != c0::C0_HT as u64
                            && onlykey != c0::C0_CR as u64
                            && onlykey != c0::C0_ESC as u64
                        {
                            onlykey |= 0x40;
                            if onlykey >= b'A' as u64 && onlykey <= b'Z' as u64 {
                                onlykey |= 0x20;
                            }
                            key = onlykey | KEYC_CTRL | (key & KEYC_META);
                        }

                        break 'complete_key;
                    } // partial_key:
                    log_debug!(
                        "{}: partial key {:?}",
                        _s((*c).name),
                        String::from_utf8_lossy(std::slice::from_raw_parts(buf, len))
                    );

                    // If timer is going, check for expiration.
                    if (*tty).flags.intersects(tty_flags::TTY_TIMER) {
                        #[cfg(debug_assertions)]
                        if (*tty).key_timer.is_some() {
                            assert!(said.0 == parser::Found::Partial, "{said:?}: old code waits");
                        }
                        if (*tty).key_timer.is_none() {
                            // Timer was armed but has already fired (handle cleared
                            // in the callback), so treat it as expired.
                            expired = 1;
                            continue 'first_key;
                        }
                        return 0;
                    }

                    #[cfg(debug_assertions)]
                    assert!(said.0 == parser::Found::Partial, "{said:?}: old code waits");

                    // Get the time period.
                    let mut delay = options_get_number___(&*GLOBAL_OPTIONS, "escape-time");
                    if delay == 0 {
                        delay = 1;
                    }
                    // While a pane waits for this terminal's answer, give
                    // an answer that arrives in pieces time to end.
                    if !(*c).input_requests.is_empty() && delay < 500 {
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
                // complete_key:
                log_debug!(
                    "{}: complete key {:?} {:#x}",
                    _s((*c).name),
                    String::from_utf8_lossy(std::slice::from_raw_parts(buf, size)),
                    key
                );

                // Check for backspace key using termios VERASE - the terminfo
                // kbs entry is extremely unreliable, so cannot be safely
                // used. termios should have a better idea.

                let bspace: libc::cc_t = (*tty).tio.c_cc[libc::VERASE];
                if bspace != libc::_POSIX_VDISABLE && (key & KEYC_MASK_KEY) as libc::cc_t == bspace
                {
                    key = (key & KEYC_MASK_MODIFIERS) | keyc::KEYC_BSPACE as u64;
                }

                #[cfg(debug_assertions)]
                {
                    let same = match &said.0 {
                        parser::Found::Answer { size: s, .. } => key == KEYC_UNKNOWN && *s == size,
                        parser::Found::Mouse { report: r, size: s } => {
                            key == keyc::KEYC_MOUSE as u64
                                && *s == size
                                && (r.x, r.y, r.b, r.lx, r.ly, r.lb) == (m.x, m.y, m.b, m.lx, m.ly, m.lb)
                                && (u32::from(r.sgr_type), r.sgr_b) == (m.sgr_type, m.sgr_b)
                        }
                        parser::Found::Key { key: k, size: s } => *k == key && *s == size,
                        _ => false,
                    };
                    assert!(same, "{said:?}: old code has key {key:#x} of {size} bytes");
                }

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
                    let event = Box::leak(Box::new(key_event { client: null_mut(), key, m, buf, len: size }))
                        as *mut key_event;
                    if server_client_handle_key(c, event) == 0 {
                        key_event_free(event);
                    }
                }

                // Remove data from buffer.
                (*tty).in_.drain(size);

                return 1;
            }
            // discard_key:

            log_debug!(
                "{}: discard key {:?} {:#x}",
                _s((*c).name),
                String::from_utf8_lossy(std::slice::from_raw_parts(buf, size)),
                key
            );

            #[cfg(debug_assertions)]
            assert!(
                said.0 == parser::Found::Discard { size },
                "{said:?}: old code drops {size} bytes"
            );

            // Remove data from buffer.
            (*tty).in_.drain(size);

            return 1;
        }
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
            while tty_keys_next(tty) != 0 {}
        }
    }
}

/// Handle extended key input. This has two forms: \x1b[27;m;k~ and \x1b[k;mu,
/// where k is key as a number and m is a modifier. Returns 0 for success, -1
/// for failure, 1 for partial;
unsafe fn tty_keys_extended_key(
    tty: *mut tty,
    buf: *const u8,
    len: usize,
    size: *mut usize,
    key: *mut key_code,
) -> i32 {
    unsafe {
        let c = (*tty).client;
        let mut number: u32 = 0;
        let mut modifiers: u32 = 0;
        const SIZE_OF_TMP: usize = 64;
        let mut tmp: [u8; 64] = [0; 64];

        *size = 0;

        // First two bytes are always \x1b[.
        if *buf != b'\x1b' {
            return -1;
        }
        if len == 1 {
            return 1;
        }
        if *buf.add(1) != b'[' {
            return -1;
        }
        if len == 2 {
            return 1;
        }

        // Look for a terminator. Stop at either '~' or anything that isn't a
        // number or ';'.
        // The place where the loop stops is used after it, so this is
        // not a for loop.
        let mut end: usize = 2;
        while end < len && end != SIZE_OF_TMP {
            if *buf.add(end) == b'~' {
                break;
            }
            if !(*buf.add(end)).is_ascii_digit() && *buf.add(end) != b';' {
                break;
            }
            end += 1;
        }
        if end == len {
            return 1;
        }
        if end == SIZE_OF_TMP || (*buf.add(end) != b'~' && *buf.add(end) != b'u') {
            return -1;
        }

        // Copy to the buffer.
        libc::memcpy(tmp.as_mut_ptr().cast(), buf.add(2).cast(), end - 2);
        tmp[end - 2] = 0;

        // Try to parse either form of key.
        if *buf.add(end) == b'~' {
            if libc::sscanf(
                tmp.as_ptr().cast(),
                c"27;%u;%u".as_ptr(),
                &raw mut modifiers,
                &raw mut number,
            ) != 2
            {
                return -1;
            }
        } else if libc::sscanf(
            tmp.as_ptr().cast(),
            c"%u;%u".as_ptr(),
            &raw mut number,
            &raw mut modifiers,
        ) != 2
        {
            return -1;
        }
        *size = end + 1;

        // Store the key.

        let bspace: libc::cc_t = (*tty).tio.c_cc[libc::VERASE];

        let mut nkey: key_code = if bspace != libc::_POSIX_VDISABLE && number == bspace as u32 {
            keyc::KEYC_BSPACE as key_code
        } else {
            number as key_code
        };

        // Convert UTF-32 codepoint into internal representation.
        if nkey != keyc::KEYC_BSPACE as key_code && (nkey & !0x7f) != 0 {
            match Utf8Data::from_wchar(nkey as wchar_t).and_then(|d| d.encode().ok()) {
                Some(enc) => nkey = enc as key_code,
                None => return -1,
            }
        }

        // Update the modifiers.
        if modifiers > 0 {
            modifiers -= 1;
            if (modifiers & 1) != 0 {
                nkey |= KEYC_SHIFT;
            }
            if (modifiers & 2) != 0 {
                nkey |= KEYC_META | KEYC_IMPLIED_META; /* Alt */
            }
            if (modifiers & 4) != 0 {
                nkey |= KEYC_CTRL;
            }
            if (modifiers & 8) != 0 {
                nkey |= KEYC_META | KEYC_IMPLIED_META; /* Meta */
            }
        }

        // Convert S-Tab into Backtab.
        if (nkey & KEYC_MASK_KEY) == b'\x09' as key_code && (nkey & KEYC_SHIFT) != 0 {
            nkey = (keyc::KEYC_BTAB as u64) | (nkey & !KEYC_MASK_KEY & !KEYC_SHIFT);
        }

        // Deal with the Shift modifier when present alone. The problem is that
        // in mode 2 some terminals would report shifted keys, like S-a, as
        // just A, and some as S-A.
        //
        // Because we need an unambiguous internal representation, and because
        // restoring the Shift modifier when it's missing would require knowing
        // the keyboard layout, and because S-A would cause a lot of issues
        // downstream, we choose to lose the Shift for all printable
        // characters.
        //
        // That still leaves some ambiguity, such as C-S-A vs. C-A, but that's
        // OK, and applications can handle that.
        let onlykey: key_code = nkey & KEYC_MASK_KEY;
        if ((onlykey > 0x20 && onlykey < 0x7f) || KEYC_IS_UNICODE(nkey))
            && (nkey & KEYC_MASK_MODIFIERS) == KEYC_SHIFT
        {
            nkey &= !KEYC_SHIFT;
        }

        if log_get_level() != 0 {
            log_debug!(
                "{0}: extended key {2:1$} is {3:#x} ({4})",
                _s((*c).name),
                *size,
                _s(buf),
                nkey,
                key_string_lookup_key(nkey, 1)
            );
        }

        *key = nkey;
        0
    }
}

/// Handle mouse key input. Returns 0 for success, -1 for failure, 1 for partial
/// (probably a mouse sequence but need more data), -2 if an invalid mouse
/// sequence.
unsafe fn tty_keys_mouse(
    tty: *mut tty,
    buf: *const u8,
    len: usize,
    size: *mut usize,
    m: *mut mouse_event,
) -> i32 {
    unsafe {
        let c = (*tty).client;
        let mut x: u32 = 0;
        let mut y: u32 = 0;
        let mut b: u32 = 0;
        let mut sgr_b: u32 = 0;
        let mut sgr_type: u8 = b' ';
        let mut ch: u8;

        // Standard mouse sequences are \x1b[M followed by three characters
        // indicating button, X and Y, all based at 32 with 1,1 top-left.
        //
        // UTF-8 mouse sequences are similar but the three are expressed as
        // UTF-8 characters.
        //
        // SGR extended mouse sequences are \x1b[< followed by three numbers in
        // decimal and separated by semicolons indicating button, X and Y. A
        // trailing 'M' is click or scroll and trailing 'm' release. All are
        // based at 0 with 1,1 top-left.

        *size = 0;

        // First two bytes are always \x1b[.
        if *buf != b'\x1b' {
            return -1;
        }
        if len == 1 {
            return 1;
        }
        if *buf.add(1) != b'[' {
            return -1;
        }
        if len == 2 {
            return 1;
        }

        // Third byte is M in old standard (and UTF-8 extension which we do not
        // support), < in SGR extension.
        if *buf.add(2) == b'M' {
            // Read the three inputs.
            *size = 3;
            for i in 0..3 {
                if len <= *size {
                    return 1;
                }
                ch = *buf.add(*size);
                *size += 1;
                if i == 0 {
                    b = ch as u32;
                } else if i == 1 {
                    x = ch as u32;
                } else {
                    y = ch as u32;
                }
            }
            log_debug!("{0}: mouse input: {2:1$}", _s((*c).name), *size, _s(buf));

            // Check and return the mouse input.
            if b < MOUSE_PARAM_BTN_OFF || x < MOUSE_PARAM_POS_OFF || y < MOUSE_PARAM_POS_OFF {
                return -2;
            }
            b -= MOUSE_PARAM_BTN_OFF;
            x -= MOUSE_PARAM_POS_OFF;
            y -= MOUSE_PARAM_POS_OFF;
        } else if *buf.add(2) == b'<' {
            // Read the three inputs.
            *size = 3;
            loop {
                if len <= *size {
                    return 1;
                }
                ch = *buf.add(*size);
                *size += 1;
                if ch == b';' {
                    break;
                }
                if !ch.is_ascii_digit() {
                    return -1;
                }
                // C's unsigned arithmetic wraps for a number that is
                // too long, here and for x and y.
                sgr_b = sgr_b.wrapping_mul(10).wrapping_add((ch - b'0') as u32);
            }
            loop {
                if len <= *size {
                    return 1;
                }
                ch = *buf.add(*size);
                *size += 1;
                if ch == b';' {
                    break;
                }
                if !ch.is_ascii_digit() {
                    return -1;
                }
                x = x.wrapping_mul(10).wrapping_add((ch - b'0') as u32);
            }
            loop {
                if len <= *size {
                    return 1;
                }
                ch = *buf.add(*size);
                *size += 1;
                if ch == b'M' || ch == b'm' {
                    break;
                }
                if !ch.is_ascii_digit() {
                    return -1;
                }
                y = y.wrapping_mul(10).wrapping_add((ch - b'0') as u32);
            }
            log_debug!(
                "{0}: mouse input (SGR): {2:1$}",
                _s((*c).name),
                *size,
                _s(buf)
            );

            // Check and return the mouse input.
            if x < 1 || y < 1 {
                return -2;
            }
            x -= 1;
            y -= 1;
            b = sgr_b;

            // Type is M for press, m for release.
            sgr_type = ch;
            if sgr_type == b'm' {
                b = 3;
            }

            // Some terminals (like PuTTY 0.63) mistakenly send
            // button-release events for scroll-wheel button-press event.
            // Discard it before it reaches any program running inside
            // tmux.
            if sgr_type == b'm' && MOUSE_WHEEL(sgr_b) {
                return -2;
            }
        } else {
            return -1;
        }

        // Fill mouse event.
        (*m).lx = (*tty).mouse_last_x;
        (*m).x = x;
        (*m).ly = (*tty).mouse_last_y;
        (*m).y = y;
        (*m).lb = (*tty).mouse_last_b;
        (*m).b = b;
        (*m).sgr_type = sgr_type as u32;
        (*m).sgr_b = sgr_b;

        // Update last mouse state.
        (*tty).mouse_last_x = x;
        (*tty).mouse_last_y = y;
        (*tty).mouse_last_b = b;

        0
    }
}

// Handle OSC 52 clipboard input. Returns 0 for success, -1 for failure, 1 for
// partial.

unsafe fn tty_keys_clipboard(
    tty: *mut tty,
    mut buf: *const u8,
    len: usize,
    size: *mut usize,
) -> i32 {
    unsafe {
        let mut end: usize;
        let mut terminator: usize = 0;

        *size = 0;

        // First five bytes are always \x1b]52;.
        if *buf != b'\x1b' {
            return -1;
        }
        if len == 1 {
            return 1;
        }
        if *buf.add(1) != b']' {
            return -1;
        }
        if len == 2 {
            return 1;
        }
        if *buf.add(2) != b'5' {
            return -1;
        }
        if len == 3 {
            return 1;
        }
        if *buf.add(3) != b'2' {
            return -1;
        }
        if len == 4 {
            return 1;
        }
        if *buf.add(4) != b';' {
            return -1;
        }
        if len == 5 {
            return 1;
        }

        // Find the terminator if any.
        end = 5;
        while end < len {
            if *buf.add(end) == b'\x07' {
                terminator = 1;
                break;
            }
            if end > 5 && *buf.add(end - 1) == b'\x1b' && *buf.add(end) == b'\\' {
                terminator = 2;
                break;
            }
            end += 1;
        }
        if end == len {
            return 1;
        }
        *size = end + 1;

        // Skip the initial part.
        buf = buf.add(5);
        end -= 5;

        // Adjust end so that it points to the start of the terminator.
        end -= terminator - 1;

        // Save which clipboard was used from the second argument. If more
        // than one is specified (should not happen), ignore the argument.
        let mut clip: u8 = 0;
        if end >= 2 && *buf != b';' && *buf.add(1) == b';' {
            clip = *buf;
        }

        // Skip the second argument.
        while end != 0 && *buf != b';' {
            buf = buf.add(1);
            end -= 1;
        }
        if end == 0 || end == 1 {
            return 0;
        }
        buf = buf.add(1);
        end -= 1;

        // It has to be a string so copy it.
        let copy: *mut u8 = xmalloc(end + 1).as_ptr().cast();
        libc::memcpy(copy.cast(), buf.cast(), end);
        *copy.add(end) = b'\0';

        // Convert from base64. The output buffer must be big enough for
        // every 4 characters of input, rounded up, and its size is what
        // b64_pton may write (it used to be given the input length).
        let needed: usize = end.div_ceil(4) * 3;
        if needed == 0 {
            free_(copy);
            return 0;
        }
        let out: *mut u8 = xmalloc(needed).as_ptr().cast();
        let outlen: i32 = b64_pton(copy, out.cast(), needed);
        free_(copy);
        if outlen == -1 {
            free_(out);
            return 0;
        }

        let data = std::slice::from_raw_parts(out.cast::<u8>(), outlen as usize);

        // Set reply if any: a pane's program may have asked.
        input_request_reply((*tty).client, &InputRequestData::Clipboard { buf: data, clip });

        // Create a buffer if requested (refresh-client -l).
        if (*tty).flags.intersects(tty_flags::TTY_OSC52QUERY) {
            paste_add(None, data);
            (*tty).clipboard_timer = None;
            (*tty).flags &= !tty_flags::TTY_OSC52QUERY;
        }
        free_(out);

        0
    }
}

/// Handles an OSC 4 palette colour answer from the terminal, which a
/// pane's program asked for. Returns 0 for success, -1 for failure, 1
/// for partial.
unsafe fn tty_keys_palette(tty: *mut tty, buf: *const u8, len: usize, size: *mut usize) -> i32 {
    unsafe {
        let buf = std::slice::from_raw_parts(buf, len);
        *size = 0;

        // First four bytes are always \x1b]4;.
        for (i, &want) in b"\x1b]4;".iter().enumerate() {
            if buf[i] != want {
                return -1;
            }
            if len == i + 1 {
                return 1;
            }
        }

        // Copy the rest up to \x1b\ or \x07.
        const TMP: usize = 128;
        let mut i = 0;
        while i < TMP - 1 {
            if 4 + i == len {
                return 1;
            }
            if buf[4 + i - 1] == b'\x1b' && buf[4 + i] == b'\\' {
                break;
            }
            if buf[4 + i] == b'\x07' {
                break;
            }
            i += 1;
        }
        if i == TMP - 1 {
            return -1;
        }
        *size = 5 + i;
        if i == 0 {
            return 0;
        }
        let mut text = &buf[4..4 + i];
        if text.last() == Some(&b'\x1b') {
            text = &text[..text.len() - 1];
        }

        // Parse index.
        let digits = text.iter().take_while(|b| b.is_ascii_digit()).count();
        if text.get(digits) != Some(&b';') {
            return -1;
        }
        // Without digits strtol gives 0.
        let idx = if digits == 0 {
            Some(0)
        } else {
            std::str::from_utf8(&text[..digits])
                .ok()
                .and_then(|s| s.parse::<i32>().ok())
        };
        let Some(idx) = idx.filter(|idx| (0..=255).contains(idx)) else {
            return -1;
        };

        // Work out the colour.
        let Ok(colour) = CString::new(&text[digits + 1..]) else {
            return 0;
        };
        let c = colour_parse_x11(colour.as_ptr().cast());
        if c == -1 {
            return 0;
        }
        input_request_reply((*tty).client, &InputRequestData::Palette { idx, c });

        0
    }
}

// Handle primary device attributes input. Returns 0 for success, -1 for
// failure, 1 for partial.

unsafe fn tty_keys_device_attributes(
    tty: *mut tty,
    buf: *const u8,
    len: usize,
    size: *mut usize,
) -> i32 {
    unsafe {
        let c = (*tty).client;
        let mut n: u32 = 0;
        let mut tmp: [u8; 128] = [0; 128];
        let mut endptr: *mut u8 = null_mut();
        let mut p: [u32; 32] = [0; 32];

        *size = 0;
        if (*tty).flags.intersects(tty_flags::TTY_HAVEDA) {
            return -1;
        }

        // First three bytes are always \x1b[?.
        if *buf != b'\x1b' {
            return -1;
        }
        if len == 1 {
            return 1;
        }
        if *buf.add(1) != b'[' {
            return -1;
        }
        if len == 2 {
            return 1;
        }
        if *buf.add(2) != b'?' {
            return -1;
        }
        if len == 3 {
            return 1;
        }

        // Copy the rest up to a c.
        let mut found = false;
        let mut i: usize = 0;
        for j in 0..tmp.len() {
            i = j;
            if 3 + i == len {
                return 1;
            }
            if *buf.add(3 + i) == b'c' {
                found = true;
                break;
            }
            tmp[i] = *buf.add(3 + i);
        }
        if !found {
            return -1;
        }
        tmp[i] = b'\0';
        *size = 4 + i;

        // Convert all arguments to numbers.
        let mut cp = tmp.as_mut_ptr();
        let mut next: *mut u8;
        while {
            next = strsep(&raw mut cp, c!(";"));
            !next.is_null()
        } {
            p[n as usize] = libc::strtoul(next, &raw mut endptr, 10) as u32;
            if *endptr != b'\0' {
                p[n as usize] = 0;
            }
            n += 1;
            if n == p.len() as u32 {
                break;
            }
        }

        // Add terminal features.
        if matches!(p[0], 61..=65) {
            // level 1-5
            for i in 1..n {
                // log_debug( c!("%s: DA feature: %d\0"), (*c).name, p[i as usize]);
                if p[i as usize] == 4 {
                    tty_parse_client_features(c, "sixel", b",");
                }
                if p[i as usize] == 21 {
                    tty_parse_client_features(c, "margins", b",");
                }
                if p[i as usize] == 28 {
                    tty_parse_client_features(c, "rectfill", b",");
                }
            }
        }
        // log_debug( c!("%s: received primary DA %.*s\0"), (*c).name, *size as i32, buf);

        tty_update_features(tty);
        (*tty).flags |= tty_flags::TTY_HAVEDA;

        0
    }
}

/// Handle secondary device attributes input. Returns 0 for success, -1 for failure, 1 for partial.
unsafe fn tty_keys_device_attributes2(
    tty: *mut tty,
    buf: *const u8,
    len: usize,
    size: *mut usize,
) -> i32 {
    unsafe {
        let c = (*tty).client;
        let mut n: u32 = 0;
        let mut tmp: [u8; 128] = [0; 128];
        let mut endptr: *mut u8 = null_mut();
        let mut p: [u32; 32] = [0; 32];

        *size = 0;
        if (*tty).flags.intersects(tty_flags::TTY_HAVEDA2) {
            return -1;
        }

        // First three bytes are always \x1b[>.
        if *buf != b'\x1b' {
            return -1;
        }
        if len == 1 {
            return 1;
        }
        if *buf.add(1) != b'[' {
            return -1;
        }
        if len == 2 {
            return 1;
        }
        if *buf.add(2) != b'>' {
            return -1;
        }
        if len == 3 {
            return 1;
        }

        // Copy the rest up to a c.
        let mut found = false;
        let mut i: usize = 0;
        for j in 0..tmp.len() {
            i = j;
            if 3 + i == len {
                return 1;
            }
            if *buf.add(3 + i) == b'c' {
                found = true;
                break;
            }
            tmp[i] = *buf.add(3 + i);
        }
        if !found {
            return -1;
        }
        tmp[i] = b'\0';
        *size = 4 + i;

        // Convert all arguments to numbers.
        let mut cp = tmp.as_mut_ptr();
        let mut next: *mut u8;
        while {
            next = strsep(&raw mut cp, c!(";"));
            !next.is_null()
        } {
            p[n as usize] = libc::strtoul(next, &raw mut endptr, 10) as u32;
            if *endptr != b'\0' {
                p[n as usize] = 0;
            }
            n += 1;
            if n == p.len() as u32 {
                break;
            }
        }

        // Add terminal features. We add DECSLRM and DECFRA for some
        // identification codes here, notably 64 will catch VT520, even though
        // we can't use level 5 from DA because of VTE.
        match p[0] as u8 {
            b'M' => {
                // mintty
                tty_default_features(c, "mintty", 0);
            }
            b'T' => {
                // tmux
                tty_default_features(c, "tmux", 0);
            }
            b'U' => {
                // rxvt-unicode
                tty_default_features(c, "rxvt-unicode", 0);
            }
            _ => {}
        }
        // log_debug( c!("%s: received secondary DA %.*s\0"), (*c).name, *size as i32, buf);

        tty_update_features(tty);
        (*tty).flags |= tty_flags::TTY_HAVEDA2;

        0
    }
}

// Handle extended device attributes input. Returns 0 for success, -1 for
// failure, 1 for partial.

unsafe fn tty_keys_extended_device_attributes(
    tty: *mut tty,
    buf: *const u8,
    len: usize,
    size: *mut usize,
) -> i32 {
    unsafe {
        let c = (*tty).client;
        let mut i: usize = 0;
        let mut tmp: [u8; 128] = [0; 128];

        *size = 0;
        if (*tty).flags.intersects(tty_flags::TTY_HAVEXDA) {
            return -1;
        }

        // First four bytes are always \x1bP>|.
        if *buf != b'\x1b' {
            return -1;
        }
        if len == 1 {
            return 1;
        }
        if *buf.add(1) != b'P' {
            return -1;
        }
        if len == 2 {
            return 1;
        }
        if *buf.add(2) != b'>' {
            return -1;
        }
        if len == 3 {
            return 1;
        }
        if *buf.add(3) != b'|' {
            return -1;
        }
        if len == 4 {
            return 1;
        }

        // Copy the rest up to \x1b\.
        let mut found = false;
        for j in 0..tmp.len() - 1 {
            i = j;
            if 4 + i == len {
                return 1;
            }
            if *buf.add(4 + i - 1) == b'\x1b' && *buf.add(4 + i) == b'\\' {
                found = true;
                break;
            }
            tmp[i] = *buf.add(4 + i);
        }
        if !found {
            return -1;
        }
        tmp[i - 1] = b'\0';
        *size = 5 + i;

        // Add terminal features.
        if libc::strncmp(tmp.as_ptr(), c!("iTerm2 "), 7) == 0 {
            tty_default_features(c, "iTerm2", 0);
        } else if libc::strncmp(tmp.as_ptr(), c!("tmux "), 5) == 0 {
            tty_default_features(c, "tmux", 0);
        } else if libc::strncmp(tmp.as_ptr(), c!("XTerm("), 6) == 0 {
            tty_default_features(c, "XTerm", 0);
        } else if libc::strncmp(tmp.as_ptr(), c!("mintty "), 7) == 0 {
            tty_default_features(c, "mintty", 0);
        }
        // log_debug( c!("%s: received extended DA %.*s\0"), (*c).name, *size as i32, buf);

        // tmp is NUL-terminated at index (i - 1). The trailing NUL was just written.
        let tt_bytes = &tmp[..i.saturating_sub(1)];
        (*c).term_type = Some(String::from_utf8_lossy(tt_bytes).into_owned());

        tty_update_features(tty);
        (*tty).flags |= tty_flags::TTY_HAVEXDA;

        0
    }
}

// Handle foreground or background input. Returns 0 for success, -1 for
// failure, 1 for partial.

pub unsafe fn tty_keys_colours(
    tty: *mut tty,
    buf: *const u8,
    len: usize,
    size: *mut usize,
    fg: *mut i32,
    bg: *mut i32,
) -> i32 {
    unsafe {
        let c = (*tty).client;
        let mut tmp: [u8; 128] = [0; 128];

        *size = 0;

        // First four bytes are always \x1b]1 and 0 or 1 and ;.
        if *buf != b'\x1b' {
            return -1;
        }
        if len == 1 {
            return 1;
        }
        if *buf.add(1) != b']' {
            return -1;
        }
        if len == 2 {
            return 1;
        }
        if *buf.add(2) != b'1' {
            return -1;
        }
        if len == 3 {
            return 1;
        }
        if *buf.add(3) != b'0' && *buf.add(3) != b'1' {
            return -1;
        }
        if len == 4 {
            return 1;
        }
        if *buf.add(4) != b';' {
            return -1;
        }
        if len == 5 {
            return 1;
        }

        let mut found = false;
        let mut i: usize = 0;
        // Copy the rest up to \x1b\ or \x07.
        for j in 0..tmp.len() - 1 {
            i = j;
            if 5 + i == len {
                return 1;
            }
            if *buf.add(5 + i - 1) == b'\x1b' && *buf.add(5 + i) == b'\\' {
                found = true;
                break;
            }
            if *buf.add(5 + i) == b'\x07' {
                found = true;
                break;
            }
            tmp[i] = *buf.add(5 + i);
        }
        if !found {
            return -1;
        }
        *size = 6 + i;
        // An answer with nothing in it is taken and changes nothing.
        if i == 0 {
            return 0;
        }
        if tmp[i - 1] == b'\x1b' {
            tmp[i - 1] = b'\0';
        } else {
            tmp[i] = b'\0';
        }

        let n: i32 = colour_parse_x11(tmp.as_ptr());
        if n != -1 && *buf.add(3) == b'0' {
            if !c.is_null() {
                // log_debug( c!("%s fg is %s\0"), (*c).name, colour_tostring(n));
            } else {
                // log_debug( c!("fg is %s\0"), colour_tostring(n));
            }
            *fg = n;
        } else if n != -1 {
            if !c.is_null() {
                // log_debug( c!("%s bg is %s\0"), (*c).name, colour_tostring(n));
            } else {
                // log_debug( c!("bg is %s\0"), colour_tostring(n));
            }
            *bg = n;
        }

        0
    }
}
