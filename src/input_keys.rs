// Copyright (c) 2007 Nicholas Marriott <nichu8gmail.com>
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
use std::collections::BTreeMap;

use crate::options_::{option_id, options_get_number_id};
use crate::*;

// Entry in the key tree.
pub struct input_key_entry {
    pub key: key_code,
    pub data: &'static CStr,
}

impl input_key_entry {
    const fn new(key: key_code, data: &'static CStr) -> Self {
        Self { key, data }
    }
}

/// Output sequences by key, built once from [`INPUT_KEY_DEFAULTS`].
static INPUT_KEY_TREE: std::sync::LazyLock<BTreeMap<key_code, CString>> =
    std::sync::LazyLock::new(input_key_build_tree);

/// The keys tmux sends sequences for. Keys with `KEYC_BUILD_MODIFIERS` stand
/// for each modifier combination, with the `_` replaced by its number.
static INPUT_KEY_DEFAULTS: [input_key_entry; 85] = [
    // Paste keys.
    input_key_entry::new(keyc::KEYC_PASTE_START as u64, c"\x1b[200~"),
    input_key_entry::new(keyc::KEYC_PASTE_START as u64 | KEYC_IMPLIED_META, c"\x1b[200~"),
    input_key_entry::new(keyc::KEYC_PASTE_END as u64, c"\x1b[201~"),
    input_key_entry::new(keyc::KEYC_PASTE_END as u64 | KEYC_IMPLIED_META, c"\x1b[201~"),
    // Function keys.
    input_key_entry::new(keyc::KEYC_F1 as u64, c"\x1bOP"),
    input_key_entry::new(keyc::KEYC_F2 as u64, c"\x1bOQ"),
    input_key_entry::new(keyc::KEYC_F3 as u64, c"\x1bOR"),
    input_key_entry::new(keyc::KEYC_F4 as u64, c"\x1bOS"),
    input_key_entry::new(keyc::KEYC_F5 as u64, c"\x1b[15~"),
    input_key_entry::new(keyc::KEYC_F6 as u64, c"\x1b[17~"),
    input_key_entry::new(keyc::KEYC_F7 as u64, c"\x1b[18~"),
    input_key_entry::new(keyc::KEYC_F8 as u64, c"\x1b[19~"),
    input_key_entry::new(keyc::KEYC_F9 as u64, c"\x1b[20~"),
    input_key_entry::new(keyc::KEYC_F10 as u64, c"\x1b[21~"),
    input_key_entry::new(keyc::KEYC_F11 as u64, c"\x1b[23~"),
    input_key_entry::new(keyc::KEYC_F12 as u64, c"\x1b[24~"),
    input_key_entry::new(keyc::KEYC_IC as u64, c"\x1b[2~"),
    input_key_entry::new(keyc::KEYC_DC as u64, c"\x1b[3~"),
    input_key_entry::new(keyc::KEYC_HOME as u64, c"\x1b[1~"),
    input_key_entry::new(keyc::KEYC_END as u64, c"\x1b[4~"),
    input_key_entry::new(keyc::KEYC_NPAGE as u64, c"\x1b[6~"),
    input_key_entry::new(keyc::KEYC_PPAGE as u64, c"\x1b[5~"),
    input_key_entry::new(keyc::KEYC_BTAB as u64, c"\x1b[Z"),
    // Arrow keys.
    input_key_entry::new(keyc::KEYC_UP as u64 | KEYC_CURSOR, c"\x1bOA"),
    input_key_entry::new(keyc::KEYC_DOWN as u64 | KEYC_CURSOR, c"\x1bOB"),
    input_key_entry::new(keyc::KEYC_RIGHT as u64 | KEYC_CURSOR, c"\x1bOC"),
    input_key_entry::new(keyc::KEYC_LEFT as u64 | KEYC_CURSOR, c"\x1bOD"),
    input_key_entry::new(keyc::KEYC_UP as u64, c"\x1b[A"),
    input_key_entry::new(keyc::KEYC_DOWN as u64, c"\x1b[B"),
    input_key_entry::new(keyc::KEYC_RIGHT as u64, c"\x1b[C"),
    input_key_entry::new(keyc::KEYC_LEFT as u64, c"\x1b[D"),
    // Keypad keys.
    input_key_entry::new(keyc::KEYC_KP_SLASH as u64 | KEYC_KEYPAD, c"\x1bOo"),
    input_key_entry::new(keyc::KEYC_KP_STAR as u64 | KEYC_KEYPAD, c"\x1bOj"),
    input_key_entry::new(keyc::KEYC_KP_MINUS as u64 | KEYC_KEYPAD, c"\x1bOm"),
    input_key_entry::new(keyc::KEYC_KP_SEVEN as u64 | KEYC_KEYPAD, c"\x1bOw"),
    input_key_entry::new(keyc::KEYC_KP_EIGHT as u64 | KEYC_KEYPAD, c"\x1bOx"),
    input_key_entry::new(keyc::KEYC_KP_NINE as u64 | KEYC_KEYPAD, c"\x1bOy"),
    input_key_entry::new(keyc::KEYC_KP_PLUS as u64 | KEYC_KEYPAD, c"\x1bOk"),
    input_key_entry::new(keyc::KEYC_KP_FOUR as u64 | KEYC_KEYPAD, c"\x1bOt"),
    input_key_entry::new(keyc::KEYC_KP_FIVE as u64 | KEYC_KEYPAD, c"\x1bOu"),
    input_key_entry::new(keyc::KEYC_KP_SIX as u64 | KEYC_KEYPAD, c"\x1bOv"),
    input_key_entry::new(keyc::KEYC_KP_ONE as u64 | KEYC_KEYPAD, c"\x1bOq"),
    input_key_entry::new(keyc::KEYC_KP_TWO as u64 | KEYC_KEYPAD, c"\x1bOr"),
    input_key_entry::new(keyc::KEYC_KP_THREE as u64 | KEYC_KEYPAD, c"\x1bOs"),
    input_key_entry::new(keyc::KEYC_KP_ENTER as u64 | KEYC_KEYPAD, c"\x1bOM"),
    input_key_entry::new(keyc::KEYC_KP_ZERO as u64 | KEYC_KEYPAD, c"\x1bOp"),
    input_key_entry::new(keyc::KEYC_KP_PERIOD as u64 | KEYC_KEYPAD, c"\x1bOn"),
    input_key_entry::new(keyc::KEYC_KP_SLASH as u64, c"/"),
    input_key_entry::new(keyc::KEYC_KP_STAR as u64, c"*"),
    input_key_entry::new(keyc::KEYC_KP_MINUS as u64, c"-"),
    input_key_entry::new(keyc::KEYC_KP_SEVEN as u64, c"7"),
    input_key_entry::new(keyc::KEYC_KP_EIGHT as u64, c"8"),
    input_key_entry::new(keyc::KEYC_KP_NINE as u64, c"9"),
    input_key_entry::new(keyc::KEYC_KP_PLUS as u64, c"+"),
    input_key_entry::new(keyc::KEYC_KP_FOUR as u64, c"4"),
    input_key_entry::new(keyc::KEYC_KP_FIVE as u64, c"5"),
    input_key_entry::new(keyc::KEYC_KP_SIX as u64, c"6"),
    input_key_entry::new(keyc::KEYC_KP_ONE as u64, c"1"),
    input_key_entry::new(keyc::KEYC_KP_TWO as u64, c"2"),
    input_key_entry::new(keyc::KEYC_KP_THREE as u64, c"3"),
    input_key_entry::new(keyc::KEYC_KP_ENTER as u64, c"\n"),
    input_key_entry::new(keyc::KEYC_KP_ZERO as u64, c"0"),
    input_key_entry::new(keyc::KEYC_KP_PERIOD as u64, c"."),
    // Keys with an embedded modifier.
    input_key_entry::new(keyc::KEYC_F1 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_P"),
    input_key_entry::new(keyc::KEYC_F2 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_Q"),
    input_key_entry::new(keyc::KEYC_F3 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_R"),
    input_key_entry::new(keyc::KEYC_F4 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_S"),
    input_key_entry::new(keyc::KEYC_F5 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[15;_~"),
    input_key_entry::new(keyc::KEYC_F6 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[17;_~"),
    input_key_entry::new(keyc::KEYC_F7 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[18;_~"),
    input_key_entry::new(keyc::KEYC_F8 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[19;_~"),
    input_key_entry::new(keyc::KEYC_F9 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[20;_~"),
    input_key_entry::new(keyc::KEYC_F10 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[21;_~"),
    input_key_entry::new(keyc::KEYC_F11 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[23;_~"),
    input_key_entry::new(keyc::KEYC_F12 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[24;_~"),
    input_key_entry::new(keyc::KEYC_UP as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_A"),
    input_key_entry::new(keyc::KEYC_DOWN as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_B"),
    input_key_entry::new(keyc::KEYC_RIGHT as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_C"),
    input_key_entry::new(keyc::KEYC_LEFT as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_D"),
    input_key_entry::new(keyc::KEYC_HOME as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_H"),
    input_key_entry::new(keyc::KEYC_END as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_F"),
    input_key_entry::new(keyc::KEYC_PPAGE as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[5;_~"),
    input_key_entry::new(keyc::KEYC_NPAGE as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[6;_~"),
    input_key_entry::new(keyc::KEYC_IC as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[2;_~"),
    input_key_entry::new(keyc::KEYC_DC as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[3;_~"),
];

static INPUT_KEY_MODIFIERS: [key_code; 9] = [
    0,
    0,
    KEYC_SHIFT,
    KEYC_META | KEYC_IMPLIED_META,
    KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    KEYC_CTRL,
    KEYC_SHIFT | KEYC_CTRL,
    KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
];

/// The output sequence for `key`, if it has one.
pub fn input_key_get(key: key_code) -> Option<&'static CStr> {
    INPUT_KEY_TREE.get(&key).map(CString::as_c_str)
}

/// Append `c` to `dst` as one byte, or as two bytes UTF-8 style if it is
/// above 0x7f (the 1005 mouse protocol).
pub fn input_key_split2(c: u32, dst: &mut Vec<u8>) {
    if c > 0x7f {
        dst.push((c >> 6) as u8 | 0xc0);
        dst.push((c as u8 & 0x3f) | 0x80);
    } else {
        dst.push(c as u8);
    }
}

/// Build the key tree from the defaults.
fn input_key_build_tree() -> BTreeMap<key_code, CString> {
    let mut tree = BTreeMap::new();
    for ike in &INPUT_KEY_DEFAULTS {
        if ike.key & KEYC_BUILD_MODIFIERS == 0 {
            tree.insert(ike.key, ike.data.to_owned());
            continue;
        }

        let key = ike.key & !KEYC_BUILD_MODIFIERS;
        for (j, modifiers) in INPUT_KEY_MODIFIERS.iter().copied().enumerate().skip(2) {
            let mut data = ike.data.to_bytes().to_vec();
            if let Some(underscore) = data.iter().position(|&c| c == b'_') {
                data[underscore] = b'0' + j as u8;
            }
            tree.insert(key | modifiers, CString::new(data).expect("no NUL in a key sequence"));
        }
    }
    tree
}

/// Build the input key tree now and log it.
pub fn input_key_build() {
    for (key, data) in INPUT_KEY_TREE.iter() {
        log_debug!(
            "{}:{} : 0x{:x} ({}) is {}",
            file!(),
            line!(),
            key,
            key_string_lookup_key(*key, 1),
            data.to_string_lossy()
        );
    }
}

/// Translate a key code into an output key sequence for a pane.
pub unsafe fn input_key_pane(wp: *mut window_pane, key: key_code, m: *mut mouse_event) -> i32 {
    unsafe {
        if log_get_level() != 0 {
            log_debug!(
                "writing key 0x{:x} ({}) to %{}",
                key,
                key_string_lookup_key(key, 1),
                (*wp).id
            );
        }

        if KEYC_IS_MOUSE(key) {
            if !m.is_null() && (*m).wp != -1 && (*m).wp as u32 == (*wp).id {
                input_key_mouse(wp, m);
                if !(*wp).event_output.is_empty() {
                    window_pane_arm_write(wp);
                }
            }
            return 0;
        }
        let ret = input_key((*wp).screen, &raw mut (*wp).event_output, key);
        // Arm the write IoHandle to flush output to the PTY fd.
        if !(*wp).event_output.is_empty() {
            window_pane_arm_write(wp);
        }
        ret
    }
}

pub unsafe fn input_key_write(
    from: *const u8,
    bev: *mut evbuffer,
    data: *const u8,
    size: usize,
) {
    unsafe {
        log_debug!("input_key_write {0}: {2:1$}", _s(from), size, _s(data));
        let slice = std::slice::from_raw_parts(data, size);
        (*bev).add(slice);
    }
}

pub unsafe fn input_key_extended(bev: *mut evbuffer, mut key: key_code) -> i32 {
    let __func__ = c!("input_key_extended");
    unsafe {
        let sizeof_tmp = 64;
        let mut tmp = MaybeUninit::<[u8; 64]>::uninit();

        const KEYC_SHIFT_OR_META: u64 = KEYC_SHIFT | KEYC_META;
        const KEYC_SHIFT_OR_CTRL: u64 = KEYC_SHIFT | KEYC_CTRL;
        const KEYC_META_OR_CTRL: u64 = KEYC_META | KEYC_CTRL;
        const KEYC_SHIFT_OR_META_OR_CTRL: u64 = KEYC_SHIFT | KEYC_META | KEYC_CTRL;

        let modifier = match key & KEYC_MASK_MODIFIERS {
            KEYC_SHIFT => b'2',
            KEYC_META => b'3',
            KEYC_SHIFT_OR_META => b'4',
            KEYC_CTRL => b'5',
            KEYC_SHIFT_OR_CTRL => b'6',
            KEYC_META_OR_CTRL => b'7',
            KEYC_SHIFT_OR_META_OR_CTRL => b'8',
            _ => return -1,
        };

        if KEYC_IS_UNICODE(key) {
            let ud = Utf8Data::from_char((key & KEYC_MASK_KEY) as u32);
            match ud.to_wchar() {
                Some(w) => key = w as u64,
                None => return -1,
            }
        } else {
            key &= KEYC_MASK_KEY;
        }

        if options_get_number_id(GLOBAL_OPTIONS, option_id!("extended-keys-format")) == 1 {
            _ = xsnprintf_!(
                tmp.as_mut_ptr().cast(),
                sizeof_tmp,
                "\x1b[27;{};{}~",
                modifier as char,
                key,
            );
        } else {
            _ = xsnprintf_!(
                tmp.as_mut_ptr().cast(),
                sizeof_tmp,
                "\x1b[{};{}u",
                key,
                modifier as char,
            );
        }

        input_key_write(
            __func__,
            bev,
            tmp.as_ptr().cast(),
            strlen(tmp.as_ptr().cast()),
        );
        0
    }
}

#[expect(
    clippy::manual_c_str_literals,
    reason = "false positive if c string contains NUL"
)]
static STANDARD_MAP: [SyncCharPtr; 2] = [
    SyncCharPtr::from_ptr(c!("1!9(0)=+;:'\",<.>/-8? 2")),
    SyncCharPtr::from_ptr(b"119900=+;;'',,..\x1f\x1f\x7f\x7f\0\0\0".as_ptr().cast()),
];

/// Outputs the key in the "standard" mode. This is by far the most
/// complicated output mode, with a lot of remapping in order to
/// emulate quirks of terminals that today can be only found in museums.
pub unsafe fn input_key_vt10x(bev: *mut evbuffer, mut key: key_code) -> i32 {
    let __func__ = c!("input_key_vt10x");
    unsafe {
        let mut ud: Utf8Data = zeroed(); // TODO use uninit

        log_debug!("{}: key in {}", _s(__func__), key);

        if key & KEYC_META != 0 {
            input_key_write(__func__, bev, c!("\x1b"), 1);
        }

        /*
         * There's no way to report modifiers for unicode keys in standard mode
         * so lose the modifiers.
         */
        if KEYC_IS_UNICODE(key) {
            ud = Utf8Data::from_char(key as u32);
            input_key_write(__func__, bev, ud.data.as_ptr().cast(), ud.size as usize);
            return 0;
        }

        // Prevent TAB, CR and LF from being swallowed by the C0 remapping
        // logic.
        let onlykey: key_code = key & KEYC_MASK_KEY;
        if onlykey == b'\r' as u64 || onlykey == b'\n' as u64 || onlykey == b'\t' as u64 {
            key &= !KEYC_CTRL;
        }

        /*
         * Convert keys with Ctrl modifier into corresponding C0 control codes,
         * with the exception of *some* keys, which are remapped into printable
         * ASCII characters.
         *
         * There is no special handling for Shift modifier, which is pretty
         * much redundant anyway, as no terminal will send <base key>|SHIFT,
         * but only <shifted key>|SHIFT.
         */
        if key & KEYC_CTRL != 0 {
            let p = libc::strchr(STANDARD_MAP[0].as_ptr(), onlykey as i32);
            key = if !p.is_null() {
                *STANDARD_MAP[1]
                    .as_ptr()
                    .add(p.addr() - STANDARD_MAP[0].as_ptr().addr()) as u64
            } else if onlykey >= b'3' as u64 && onlykey <= b'7' as u64 {
                onlykey - b'\x18' as u64
            } else if onlykey >= b'@' as u64 && onlykey <= b'~' as u64 {
                onlykey & 0x1f
            } else {
                return -1;
            };
        }

        log_debug!("{}: key out {}", _s(__func__), key);

        ud.data[0] = (key & 0x7f) as u8;
        input_key_write(__func__, bev, ud.data.as_ptr().cast(), 1);

        0
    }
}

/// Pick keys that are reported as vt10x keys in modifyOtherKeys=1 mode.
pub unsafe fn input_key_mode1(bev: *mut evbuffer, key: key_code) -> i32 {
    unsafe {
        log_debug!("{}: key in {}", "input_key_mode1", key);

        // As per https://invisible-island.net/xterm/modified-keys-us-pc105.html.
        let onlykey = key & KEYC_MASK_KEY;
        if (key & (KEYC_META | KEYC_CTRL)) == KEYC_CTRL
            && (onlykey == ' ' as u64
                || onlykey == '/' as u64
                || onlykey == '@' as u64
                || onlykey == '^' as u64
                || (onlykey >= '2' as u64 && onlykey <= '8' as u64)
                || (onlykey >= '@' as u64 && onlykey <= '~' as u64))
        {
            return input_key_vt10x(bev, key);
        }

        // A regular key with Meta. In the absence of a standard to back this, we mimic what iTerm 2 does.
        if (key & (KEYC_CTRL | KEYC_META)) == KEYC_META {
            return input_key_vt10x(bev, key);
        }
    }

    -1
}

/// The one byte a pane gets for backspace without modifiers, from the
/// key in the backspace option: an ASCII key as it is, a Ctrl form as its
/// C0 byte (C-? is DEL). None for any other key, which goes on as a key.
fn backspace_byte(newkey: key_code) -> Option<u8> {
    let modifiers = newkey & KEYC_MASK_MODIFIERS;
    let base = newkey & KEYC_MASK_KEY;
    if modifiers == 0 && newkey & !KEYC_MASK_KEY == 0 && base < 0x80 {
        return Some(base as u8);
    }
    if modifiers == KEYC_CTRL {
        return match base {
            0x3f => Some(0x7f),
            0x40..=0x5f => Some((base - 0x40) as u8),
            0x61..=0x7a => Some((base - 0x60) as u8),
            _ => None,
        };
    }
    None
}

/// Translate a key code into an output key sequence.
pub unsafe fn input_key(s: *mut screen, bev: *mut evbuffer, mut key: key_code) -> i32 {
    let __func__ = c!("input_key");
    unsafe {
        let mut ike: Option<&CStr> = None;
        let mut ud: Utf8Data = zeroed();

        // Mouse keys need a pane.
        if KEYC_IS_MOUSE(key) {
            return 0;
        }

        // Literal keys go as themselves (can't be more than eight bits).
        if key & KEYC_LITERAL != 0 {
            ud.data[0] = key as u8;
            input_key_write(__func__, bev, ud.data.as_ptr().cast(), 1);
            return 0;
        }

        // Is this backspace?
        // Backspace without modifiers is one byte when the backspace
        // option is one: an ASCII key as it is, or a Ctrl form with a C0
        // byte (C-? is DEL). Any other key goes on as that key, so DC
        // sends what the Delete key sends. 3.8 writes the low byte of its
        // key code for those, or nothing (ENG-353), a deliberate
        // difference. With modifiers, the option's key takes them and
        // goes on as a key, as in 3.8.
        if (key & KEYC_MASK_KEY) == keyc::KEYC_BSPACE as u64 {
            let newkey = options_get_number_id(GLOBAL_OPTIONS, option_id!("backspace")) as key_code;
            if key & KEYC_MASK_MODIFIERS == 0
                && let Some(byte) = backspace_byte(newkey)
            {
                input_key_write(__func__, bev, (&raw const byte).cast(), 1);
                return 0;
            }
            key = newkey | (key & (KEYC_MASK_MODIFIERS | KEYC_MASK_FLAGS));
        }

        // Is this backtab?
        if (key & KEYC_MASK_KEY) == keyc::KEYC_BTAB as u64 {
            if (*s).mode.intersects(EXTENDED_KEY_MODES) {
                // When in xterm extended mode, remap into S-Tab.
                key = '\x09' as u64 | (key & !KEYC_MASK_KEY) | KEYC_SHIFT;
            } else {
                // Otherwise clear modifiers.
                key &= !KEYC_MASK_MODIFIERS;
            }
        }

        // A trivial case, that is a 7-bit key, excluding C0 control characters
        // that can't be entered from the keyboard, and no modifiers; or a UTF-8
        // key and no modifiers.
        if (key & !KEYC_MASK_KEY) == 0 {
            if key == c0::C0_HT as u64
                || key == c0::C0_CR as u64
                || key == c0::C0_ESC as u64
                || (0x20..=0x7f).contains(&key)
            {
                ud.data[0] = key as u8;
                input_key_write(__func__, bev, ud.data.as_ptr().cast(), 1);
                return 0;
            }
            if KEYC_IS_UNICODE(key) {
                ud = Utf8Data::from_char(key as u32);
                input_key_write(__func__, bev, ud.data.as_ptr().cast(), ud.size as usize);
                return 0;
            }
        }

        // Look up the standard VT10x keys in the tree. If not in application
        // keypad or cursor mode, remove the respective flags from the key.
        if !(*s).mode.intersects(mode_flag::MODE_KKEYPAD) {
            key &= !KEYC_KEYPAD;
        }
        if !(*s).mode.intersects(mode_flag::MODE_KCURSOR) {
            key &= !KEYC_CURSOR;
        }
        if ike.is_none() {
            ike = input_key_get(key);
        }
        if ike.is_none() && (key & KEYC_META != 0) && (!key & KEYC_IMPLIED_META != 0) {
            ike = input_key_get(key & !KEYC_META);
        }
        if ike.is_none() && (key & KEYC_CURSOR != 0) {
            ike = input_key_get(key & !KEYC_CURSOR);
        }
        if ike.is_none() && (key & KEYC_KEYPAD != 0) {
            ike = input_key_get(key & !KEYC_KEYPAD);
        }
        if let Some(data) = ike {
            log_debug!(
                "{}: found key 0x{}: \"{}\"",
                _s(__func__),
                key,
                data.to_string_lossy()
            );
            let k = key & KEYC_MASK_KEY;
            if (k == keyc::KEYC_PASTE_START as u64 || k == keyc::KEYC_PASTE_END as u64)
                && !(*s).mode.intersects(mode_flag::MODE_BRACKETPASTE)
            {
                return 0;
            }
            if (key & KEYC_META != 0) && (!key & KEYC_IMPLIED_META != 0) {
                input_key_write(__func__, bev, c!("\x1b"), 1);
            }
            input_key_write(__func__, bev, data.as_ptr().cast(), data.count_bytes());
            return 0;
        }

        // Ignore internal function key codes.
        if KEYC_IS_USER(key) || KEYC_IS_SPECIAL(key) || KEYC_IS_MOUSE(key) {
            log_debug!("{}: ignoring key 0x{}", _s(__func__), key);
            return 0;
        }

        // No builtin key sequence; construct an extended key sequence
        // depending on the client mode.
        //
        // If something invalid reaches here, an invalid output may be
        // produced. For example Ctrl-Shift-2 is invalid (as there's
        // no way to enter it). The correct form is Ctrl-Shift-@, at
        // least in US English keyboard layout.
        match (*s).mode & EXTENDED_KEY_MODES {
            mode_flag::MODE_KEYS_EXTENDED_2 =>
            /*
             * The simplest mode to handle - *all* modified keys are
             * reported in the extended form.
             */
            {
                input_key_extended(bev, key)
            }
            mode_flag::MODE_KEYS_EXTENDED => {
                /*
                 * Some keys are still reported in standard mode, to maintain
                 * compatibility with applications unaware of extended keys.
                 */
                if input_key_mode1(bev, key) == -1 {
                    return input_key_extended(bev, key);
                }
                0
            }
            _ =>
            /* The standard mode. */
            {
                input_key_vt10x(bev, key)
            }
        }
    }
}

/// The bytes to send to an application for mouse event `m` at `x`, `y`,
/// in the mouse protocol screen `s` asked for. `None` if the application
/// does not want this event.
///
/// # Safety
/// `s` and `m` must be valid.
pub unsafe fn input_key_get_mouse(s: *mut screen, m: *mut mouse_event, x: u32, y: u32) -> Option<Vec<u8>> {
    unsafe {
        // If this pane is not in button or all mode, discard motion events.
        if MOUSE_DRAG((*m).report.b) && !(*s).mode.intersects(MOTION_MOUSE_MODES) {
            return None;
        }
        if !(*s).mode.intersects(ALL_MOUSE_MODES) {
            return None;
        }

        // If this event is a release event and not in all mode, discard it.
        // In SGR mode we can tell absolutely because a release is normally
        // shown by the last character. Without SGR, we check if the last
        // buttons was also a release.
        if (*m).report.sgr_type != b' ' {
            if MOUSE_DRAG((*m).report.sgr_b)
                && MOUSE_RELEASE((*m).report.sgr_b)
                && !(*s).mode.intersects(mode_flag::MODE_MOUSE_ALL)
            {
                return None;
            }
        } else if MOUSE_DRAG((*m).report.b)
            && MOUSE_RELEASE((*m).report.b)
            && MOUSE_RELEASE((*m).report.lb)
            && !(*s).mode.intersects(mode_flag::MODE_MOUSE_ALL)
        {
            return None;
        }

        // Use the SGR (1006) extension only if the application requested it
        // and the underlying terminal also sent the event in this format (this
        // is because an old style mouse release event cannot be converted into
        // the new SGR format, since the released button is unknown). Otherwise
        // pretend that tmux doesn't speak this extension, and fall back to the
        // UTF-8 (1005) extension if the application requested, or to the
        // legacy format.
        // A popup passes a place on its border as one before its screen,
        // which wraps in C's unsigned arithmetic and is reported so.
        let mut buf: Vec<u8> = Vec::with_capacity(40);
        if (*m).report.sgr_type != b' ' && (*s).mode.intersects(mode_flag::MODE_MOUSE_SGR) {
            buf.extend_from_slice(
                format!(
                    "\x1b[<{};{};{}{}",
                    (*m).report.sgr_b,
                    x.wrapping_add(1),
                    y.wrapping_add(1),
                    (*m).report.sgr_type as char
                )
                .as_bytes(),
            );
        } else if (*s).mode.intersects(mode_flag::MODE_MOUSE_UTF8) {
            if (*m).report.b > (MOUSE_PARAM_UTF8_MAX - MOUSE_PARAM_BTN_OFF)
                || x > (MOUSE_PARAM_UTF8_MAX - MOUSE_PARAM_POS_OFF)
                || y > (MOUSE_PARAM_UTF8_MAX - MOUSE_PARAM_POS_OFF)
            {
                return None;
            }
            buf.extend_from_slice(b"\x1b[M");
            input_key_split2((*m).report.b + MOUSE_PARAM_BTN_OFF, &mut buf);
            input_key_split2(x + MOUSE_PARAM_POS_OFF, &mut buf);
            input_key_split2(y + MOUSE_PARAM_POS_OFF, &mut buf);
        } else {
            if (*m).report.b + MOUSE_PARAM_BTN_OFF > MOUSE_PARAM_MAX {
                return None;
            }

            buf.extend_from_slice(b"\x1b[M");
            buf.push(((*m).report.b + MOUSE_PARAM_BTN_OFF) as u8);

            // The incoming x and y may be out of the range which can be
            // supported by the "normal" mouse protocol. Clamp the
            // coordinates to the supported range.
            for pos in [x, y] {
                let pos = pos.wrapping_add(MOUSE_PARAM_POS_OFF);
                if pos > MOUSE_PARAM_MAX {
                    buf.push(MOUSE_PARAM_MAX as u8);
                } else {
                    buf.push(pos as u8);
                }
            }
        }
        Some(buf)
    }
}

/// Translate mouse and output.
pub unsafe fn input_key_mouse(wp: *mut window_pane, m: *mut mouse_event) {
    let __func__ = c!("input_key_mouse");
    unsafe {
        let s = (*wp).screen;
        let mut x = 0;
        let mut y = 0;
        // Ignore events if no mouse mode or the pane is not visible.
        if (*m).ignore != 0 || !(*s).mode.intersects(ALL_MOUSE_MODES) {
            return;
        }
        if cmd_mouse_at(wp, &*m, &raw mut x, &raw mut y, 0) != 0 {
            return;
        }
        if !window_pane_visible(wp) {
            return;
        }
        let Some(buf) = input_key_get_mouse(s, m, x, y) else {
            return;
        };
        log_debug!("writing mouse {} to %{}", String::from_utf8_lossy(&buf), (*wp).id);
        input_key_write(__func__, &raw mut (*wp).event_output, buf.as_ptr(), buf.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mouse(mode: mode_flag, b: u32, sgr_type: u8, x: u32, y: u32) -> Option<Vec<u8>> {
        let mut s = screen_placeholder();
        s.mode = mode;
        // SAFETY: both pointers are to locals.
        unsafe {
            let mut m = mouse_event {
                report: crate::tty_keys::parser::MouseReport {
                    b,
                    sgr_b: b,
                    sgr_type,
                    ..Default::default()
                },
                ..mouse_event::default()
            };
            input_key_get_mouse(&raw mut s, &raw mut m, x, y)
        }
    }

    #[test]
    fn backspace_byte_is_one_byte_only_for_one_byte_keys() {
        assert_eq!(backspace_byte(u64::from(b'a')), Some(b'a'));
        assert_eq!(backspace_byte(0x7f), Some(0x7f));
        assert_eq!(backspace_byte(u64::from(b'?') | KEYC_CTRL), Some(0x7f));
        assert_eq!(backspace_byte(u64::from(b'h') | KEYC_CTRL), Some(0x08));
        assert_eq!(backspace_byte(u64::from(b'H') | KEYC_CTRL), Some(0x08));
        // Special keys, Unicode and other modified keys go on as keys.
        assert_eq!(backspace_byte(keyc::KEYC_DC as u64), None);
        assert_eq!(backspace_byte(0xe9), None);
        assert_eq!(backspace_byte(u64::from(b'1') | KEYC_CTRL), None);
        assert_eq!(backspace_byte(u64::from(b'a') | KEYC_META), None);
    }

    #[test]
    fn mouse_needs_a_mouse_mode() {
        assert_eq!(mouse(mode_flag::empty(), 0, b' ', 1, 2), None);
    }

    #[test]
    fn mouse_standard_encoding_clamps() {
        let m = mode_flag::MODE_MOUSE_STANDARD;
        assert_eq!(mouse(m, 0, b' ', 1, 2).unwrap(), b"\x1b[M\x20\x22\x23");
        assert_eq!(mouse(m, 0, b' ', 300, 2).unwrap(), b"\x1b[M\x20\xff\x23");
    }

    #[test]
    fn mouse_utf8_encoding() {
        let m = mode_flag::MODE_MOUSE_STANDARD | mode_flag::MODE_MOUSE_UTF8;
        // 200 + 0x21 = 233 is sent as two bytes.
        assert_eq!(mouse(m, 0, b' ', 200, 2).unwrap(), b"\x1b[M\x20\xc3\xa9\x23");
    }

    #[test]
    fn mouse_sgr_encoding() {
        let m = mode_flag::MODE_MOUSE_STANDARD | mode_flag::MODE_MOUSE_SGR;
        assert_eq!(mouse(m, 0, b'M', 1, 2).unwrap(), b"\x1b[<0;2;3M");
        // Without an SGR event from the terminal the legacy form is used.
        assert_eq!(mouse(m, 0, b' ', 1, 2).unwrap(), b"\x1b[M\x20\x22\x23");
    }

    #[test]
    fn key_tree_has_defaults_and_modifier_forms() {
        assert_eq!(input_key_get(keyc::KEYC_F1 as u64), Some(c"\x1bOP"));
        assert_eq!(input_key_get(keyc::KEYC_IC as u64 | KEYC_SHIFT), Some(c"\x1b[2;2~"));
        assert_eq!(
            input_key_get(keyc::KEYC_DC as u64 | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL),
            Some(c"\x1b[3;8~")
        );
        // The template itself is not a key.
        assert_eq!(input_key_get(keyc::KEYC_IC as u64 | KEYC_BUILD_MODIFIERS), None);
    }
}
