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
use std::ffi::{CStr, CString};

use tmux_event::Evbuffer;
use tmux_log::log_get_level;
use tmux_utf8::Utf8Data;

use crate::window::active_screen_of;
use crate::cmd::cmd_mouse_at;
use crate::ffi::function_name;
use crate::keys::codes::{
    C0, KEYC_BUILD_MODIFIERS, KEYC_CTRL, KEYC_CURSOR, KEYC_IMPLIED_META, KEYC_IS_MOUSE,
    KEYC_IS_SPECIAL, KEYC_IS_UNICODE, KEYC_IS_USER, KEYC_KEYPAD, KEYC_LITERAL, KEYC_MASK_FLAGS,
    KEYC_MASK_KEY, KEYC_MASK_MODIFIERS, KEYC_META, KEYC_SHIFT, KeyCode, Keyc,
};
use crate::keys::mouse::{MOUSE_DRAG, MOUSE_RELEASE, MouseEvent};
use crate::keys::string::key_string_lookup_key;
use crate::options::{option_id, options_get_number_id};
use crate::screen::{ALL_MOUSE_MODES, EXTENDED_KEY_MODES, MOTION_MOUSE_MODES, ModeFlag, Screen};
use crate::tmux::GLOBAL_OPTIONS;
use crate::window::{PaneId, window_pane_arm_write, window_pane_visible};
use crate::server::state::{with_pane, with_pane_mut};

// Mouse protocol constants.
pub const MOUSE_PARAM_MAX: u32 = 0xff;
pub const MOUSE_PARAM_UTF8_MAX: u32 = 0x7ff;
pub const MOUSE_PARAM_BTN_OFF: u32 = 0x20;
pub const MOUSE_PARAM_POS_OFF: u32 = 0x21;

// Entry in the key tree.
pub struct InputKeyEntry {
    pub key: KeyCode,
    pub data: &'static CStr,
}

impl InputKeyEntry {
    const fn new(key: KeyCode, data: &'static CStr) -> Self {
        Self { key, data }
    }
}

/// Output sequences by key, built once from [`INPUT_KEY_DEFAULTS`].
static INPUT_KEY_TREE: std::sync::LazyLock<BTreeMap<KeyCode, CString>> =
    std::sync::LazyLock::new(input_key_build_tree);

/// The keys tmux sends sequences for. Keys with `KEYC_BUILD_MODIFIERS` stand
/// for each modifier combination, with the `_` replaced by its number.
static INPUT_KEY_DEFAULTS: [InputKeyEntry; 85] = [
    // Paste keys.
    InputKeyEntry::new(Keyc::PasteStart as u64, c"\x1b[200~"),
    InputKeyEntry::new(Keyc::PasteStart as u64 | KEYC_IMPLIED_META, c"\x1b[200~"),
    InputKeyEntry::new(Keyc::PasteEnd as u64, c"\x1b[201~"),
    InputKeyEntry::new(Keyc::PasteEnd as u64 | KEYC_IMPLIED_META, c"\x1b[201~"),
    // Function keys.
    InputKeyEntry::new(Keyc::F1 as u64, c"\x1bOP"),
    InputKeyEntry::new(Keyc::F2 as u64, c"\x1bOQ"),
    InputKeyEntry::new(Keyc::F3 as u64, c"\x1bOR"),
    InputKeyEntry::new(Keyc::F4 as u64, c"\x1bOS"),
    InputKeyEntry::new(Keyc::F5 as u64, c"\x1b[15~"),
    InputKeyEntry::new(Keyc::F6 as u64, c"\x1b[17~"),
    InputKeyEntry::new(Keyc::F7 as u64, c"\x1b[18~"),
    InputKeyEntry::new(Keyc::F8 as u64, c"\x1b[19~"),
    InputKeyEntry::new(Keyc::F9 as u64, c"\x1b[20~"),
    InputKeyEntry::new(Keyc::F10 as u64, c"\x1b[21~"),
    InputKeyEntry::new(Keyc::F11 as u64, c"\x1b[23~"),
    InputKeyEntry::new(Keyc::F12 as u64, c"\x1b[24~"),
    InputKeyEntry::new(Keyc::Ic as u64, c"\x1b[2~"),
    InputKeyEntry::new(Keyc::Dc as u64, c"\x1b[3~"),
    InputKeyEntry::new(Keyc::Home as u64, c"\x1b[1~"),
    InputKeyEntry::new(Keyc::End as u64, c"\x1b[4~"),
    InputKeyEntry::new(Keyc::NPage as u64, c"\x1b[6~"),
    InputKeyEntry::new(Keyc::PPage as u64, c"\x1b[5~"),
    InputKeyEntry::new(Keyc::BTab as u64, c"\x1b[Z"),
    // Arrow keys.
    InputKeyEntry::new(Keyc::Up as u64 | KEYC_CURSOR, c"\x1bOA"),
    InputKeyEntry::new(Keyc::Down as u64 | KEYC_CURSOR, c"\x1bOB"),
    InputKeyEntry::new(Keyc::Right as u64 | KEYC_CURSOR, c"\x1bOC"),
    InputKeyEntry::new(Keyc::Left as u64 | KEYC_CURSOR, c"\x1bOD"),
    InputKeyEntry::new(Keyc::Up as u64, c"\x1b[A"),
    InputKeyEntry::new(Keyc::Down as u64, c"\x1b[B"),
    InputKeyEntry::new(Keyc::Right as u64, c"\x1b[C"),
    InputKeyEntry::new(Keyc::Left as u64, c"\x1b[D"),
    // Keypad keys.
    InputKeyEntry::new(Keyc::KpSlash as u64 | KEYC_KEYPAD, c"\x1bOo"),
    InputKeyEntry::new(Keyc::KpStar as u64 | KEYC_KEYPAD, c"\x1bOj"),
    InputKeyEntry::new(Keyc::KpMinus as u64 | KEYC_KEYPAD, c"\x1bOm"),
    InputKeyEntry::new(Keyc::KpSeven as u64 | KEYC_KEYPAD, c"\x1bOw"),
    InputKeyEntry::new(Keyc::KpEight as u64 | KEYC_KEYPAD, c"\x1bOx"),
    InputKeyEntry::new(Keyc::KpNine as u64 | KEYC_KEYPAD, c"\x1bOy"),
    InputKeyEntry::new(Keyc::KpPlus as u64 | KEYC_KEYPAD, c"\x1bOk"),
    InputKeyEntry::new(Keyc::KpFour as u64 | KEYC_KEYPAD, c"\x1bOt"),
    InputKeyEntry::new(Keyc::KpFive as u64 | KEYC_KEYPAD, c"\x1bOu"),
    InputKeyEntry::new(Keyc::KpSix as u64 | KEYC_KEYPAD, c"\x1bOv"),
    InputKeyEntry::new(Keyc::KpOne as u64 | KEYC_KEYPAD, c"\x1bOq"),
    InputKeyEntry::new(Keyc::KpTwo as u64 | KEYC_KEYPAD, c"\x1bOr"),
    InputKeyEntry::new(Keyc::KpThree as u64 | KEYC_KEYPAD, c"\x1bOs"),
    InputKeyEntry::new(Keyc::KpEnter as u64 | KEYC_KEYPAD, c"\x1bOM"),
    InputKeyEntry::new(Keyc::KpZero as u64 | KEYC_KEYPAD, c"\x1bOp"),
    InputKeyEntry::new(Keyc::KpPeriod as u64 | KEYC_KEYPAD, c"\x1bOn"),
    InputKeyEntry::new(Keyc::KpSlash as u64, c"/"),
    InputKeyEntry::new(Keyc::KpStar as u64, c"*"),
    InputKeyEntry::new(Keyc::KpMinus as u64, c"-"),
    InputKeyEntry::new(Keyc::KpSeven as u64, c"7"),
    InputKeyEntry::new(Keyc::KpEight as u64, c"8"),
    InputKeyEntry::new(Keyc::KpNine as u64, c"9"),
    InputKeyEntry::new(Keyc::KpPlus as u64, c"+"),
    InputKeyEntry::new(Keyc::KpFour as u64, c"4"),
    InputKeyEntry::new(Keyc::KpFive as u64, c"5"),
    InputKeyEntry::new(Keyc::KpSix as u64, c"6"),
    InputKeyEntry::new(Keyc::KpOne as u64, c"1"),
    InputKeyEntry::new(Keyc::KpTwo as u64, c"2"),
    InputKeyEntry::new(Keyc::KpThree as u64, c"3"),
    InputKeyEntry::new(Keyc::KpEnter as u64, c"\n"),
    InputKeyEntry::new(Keyc::KpZero as u64, c"0"),
    InputKeyEntry::new(Keyc::KpPeriod as u64, c"."),
    // Keys with an embedded modifier.
    InputKeyEntry::new(Keyc::F1 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_P"),
    InputKeyEntry::new(Keyc::F2 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_Q"),
    InputKeyEntry::new(Keyc::F3 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_R"),
    InputKeyEntry::new(Keyc::F4 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_S"),
    InputKeyEntry::new(Keyc::F5 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[15;_~"),
    InputKeyEntry::new(Keyc::F6 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[17;_~"),
    InputKeyEntry::new(Keyc::F7 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[18;_~"),
    InputKeyEntry::new(Keyc::F8 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[19;_~"),
    InputKeyEntry::new(Keyc::F9 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[20;_~"),
    InputKeyEntry::new(Keyc::F10 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[21;_~"),
    InputKeyEntry::new(Keyc::F11 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[23;_~"),
    InputKeyEntry::new(Keyc::F12 as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[24;_~"),
    InputKeyEntry::new(Keyc::Up as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_A"),
    InputKeyEntry::new(Keyc::Down as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_B"),
    InputKeyEntry::new(Keyc::Right as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_C"),
    InputKeyEntry::new(Keyc::Left as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_D"),
    InputKeyEntry::new(Keyc::Home as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_H"),
    InputKeyEntry::new(Keyc::End as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[1;_F"),
    InputKeyEntry::new(Keyc::PPage as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[5;_~"),
    InputKeyEntry::new(Keyc::NPage as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[6;_~"),
    InputKeyEntry::new(Keyc::Ic as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[2;_~"),
    InputKeyEntry::new(Keyc::Dc as u64 | KEYC_BUILD_MODIFIERS, c"\x1b[3;_~"),
];

static INPUT_KEY_MODIFIERS: [KeyCode; 9] = [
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
pub fn input_key_get(key: KeyCode) -> Option<&'static CStr> {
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
fn input_key_build_tree() -> BTreeMap<KeyCode, CString> {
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
pub unsafe fn input_key_pane(wp: PaneId, key: KeyCode, m: Option<&MouseEvent>) -> i32 {
    unsafe {
        if log_get_level() != 0 {
            log_debug!(
                "writing key 0x{:x} ({}) to %{}",
                key,
                key_string_lookup_key(key, 1),
                wp.0
            );
        }

        let ret = if KEYC_IS_MOUSE(key) {
            if let Some(m) = m
                && m.wp == Some(wp)
            {
                input_key_mouse(wp, m);
            }
            0
        } else {
            // The screen is read while the pane's output is changed.
            with_pane_mut(wp, |wp| {
                let s = active_screen_of(&wp.modes, &wp.term)?;
                Some(input_key(&s, &mut wp.event_output, key))
            })
            .flatten()
            .unwrap_or(0)
        };
        // Arm the write IoHandle to flush output to the PTY fd.
        if with_pane(wp, |wp| !wp.event_output.is_empty()) == Some(true) {
            window_pane_arm_write(wp);
        }
        ret
    }
}

pub fn input_key_write(from: &str, bev: &mut Evbuffer, data: &[u8]) {
    log_debug!("input_key_write {}: {}", from, String::from_utf8_lossy(data));
    bev.add(data);
}

pub unsafe fn input_key_extended(bev: &mut Evbuffer, mut key: KeyCode) -> i32 {
    unsafe {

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

        let tmp = if options_get_number_id(GLOBAL_OPTIONS, option_id!("extended-keys-format")) == 1 {
            format!("\x1b[27;{};{}~", modifier as char, key)
        } else {
            format!("\x1b[{};{}u", key, modifier as char)
        };

        input_key_write(function_name!(), bev, tmp.as_bytes());
        0
    }
}

/// The keys with Ctrl that vt10x mode maps to printable characters,
/// and what each one becomes. The last of `STANDARD_TO` is for NUL,
/// which C's strchr finds as the end of `STANDARD_FROM`.
const STANDARD_FROM: &[u8; 22] = b"1!9(0)=+;:'\",<.>/-8? 2";
const STANDARD_TO: &[u8; 23] = b"119900=+;;'',,..\x1f\x1f\x7f\x7f\0\0\0";

/// The byte vt10x mode sends for `onlykey` with Ctrl, if it maps it to
/// a printable one. Like C's strchr, this looks at the low byte only.
fn standard_map(onlykey: KeyCode) -> Option<u8> {
    let byte = onlykey as u8;
    if byte == 0 {
        return Some(STANDARD_TO[STANDARD_FROM.len()]);
    }
    STANDARD_FROM.iter().position(|&b| b == byte).map(|i| STANDARD_TO[i])
}

/// Outputs the key in the "standard" mode. This is by far the most
/// complicated output mode, with a lot of remapping in order to
/// emulate quirks of terminals that today can be only found in museums.
pub fn input_key_vt10x(bev: &mut Evbuffer, mut key: KeyCode) -> i32 {
    let mut ud = Utf8Data::ZERO;

    log_debug!("{}: key in {}", function_name!(), key);

    if key & KEYC_META != 0 {
        input_key_write(function_name!(), bev, b"\x1b");
    }

    /*
     * There's no way to report modifiers for unicode keys in standard mode
     * so lose the modifiers.
     */
    if KEYC_IS_UNICODE(key) {
        ud = Utf8Data::from_char(key as u32);
        input_key_write(function_name!(), bev, &ud.data[..ud.size as usize]);
        return 0;
    }

    // Prevent TAB, CR and LF from being swallowed by the C0 remapping
    // logic.
    let onlykey: KeyCode = key & KEYC_MASK_KEY;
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
        key = if let Some(mapped) = standard_map(onlykey) {
            u64::from(mapped)
        } else if onlykey >= b'3' as u64 && onlykey <= b'7' as u64 {
            onlykey - b'\x18' as u64
        } else if onlykey >= b'@' as u64 && onlykey <= b'~' as u64 {
            onlykey & 0x1f
        } else {
            return -1;
        };
    }

    log_debug!("{}: key out {}", function_name!(), key);

    ud.data[0] = (key & 0x7f) as u8;
    input_key_write(function_name!(), bev, &ud.data[..1]);

    0
}

/// Pick keys that are reported as vt10x keys in modifyOtherKeys=1 mode.
pub fn input_key_mode1(bev: &mut Evbuffer, key: KeyCode) -> i32 {
    log_debug!("{}: key in {}", function_name!(), key);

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

    -1
}

/// The one byte a pane gets for backspace without modifiers, from the
/// key in the backspace option: an ASCII key as it is, a Ctrl form as its
/// C0 byte (C-? is DEL). None for any other key, which goes on as a key.
fn backspace_byte(newkey: KeyCode) -> Option<u8> {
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
#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
pub unsafe fn input_key(s: &Screen, bev: &mut Evbuffer, mut key: KeyCode) -> i32 {
    unsafe {
        let mut ike: Option<&CStr> = None;
        let mut ud = Utf8Data::ZERO;

        // Mouse keys need a pane.
        if KEYC_IS_MOUSE(key) {
            return 0;
        }

        // Literal keys go as themselves (can't be more than eight bits).
        if key & KEYC_LITERAL != 0 {
            ud.data[0] = key as u8;
            input_key_write(function_name!(), bev, &ud.data[..1]);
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
        if (key & KEYC_MASK_KEY) == Keyc::BSpace as u64 {
            let newkey = options_get_number_id(GLOBAL_OPTIONS, option_id!("backspace")) as KeyCode;
            if key & KEYC_MASK_MODIFIERS == 0
                && let Some(byte) = backspace_byte(newkey)
            {
                input_key_write(function_name!(), bev, &[byte]);
                return 0;
            }
            key = newkey | (key & (KEYC_MASK_MODIFIERS | KEYC_MASK_FLAGS));
        }

        // Is this backtab?
        if (key & KEYC_MASK_KEY) == Keyc::BTab as u64 {
            if s.mode.intersects(EXTENDED_KEY_MODES) {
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
            if key == C0::Ht as u64
                || key == C0::Cr as u64
                || key == C0::Esc as u64
                || (0x20..=0x7f).contains(&key)
            {
                ud.data[0] = key as u8;
                input_key_write(function_name!(), bev, &ud.data[..1]);
                return 0;
            }
            if KEYC_IS_UNICODE(key) {
                ud = Utf8Data::from_char(key as u32);
                input_key_write(function_name!(), bev, &ud.data[..ud.size as usize]);
                return 0;
            }
        }

        // Look up the standard VT10x keys in the tree. If not in application
        // keypad or cursor mode, remove the respective flags from the key.
        if !s.mode.intersects(ModeFlag::MODE_KKEYPAD) {
            key &= !KEYC_KEYPAD;
        }
        if !s.mode.intersects(ModeFlag::MODE_KCURSOR) {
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
                function_name!(),
                key,
                data.to_string_lossy()
            );
            let k = key & KEYC_MASK_KEY;
            if (k == Keyc::PasteStart as u64 || k == Keyc::PasteEnd as u64)
                && !s.mode.intersects(ModeFlag::MODE_BRACKETPASTE)
            {
                return 0;
            }
            if (key & KEYC_META != 0) && (!key & KEYC_IMPLIED_META != 0) {
                input_key_write(function_name!(), bev, b"\x1b");
            }
            input_key_write(function_name!(), bev, data.to_bytes());
            return 0;
        }

        // Ignore internal function key codes.
        if KEYC_IS_USER(key) || KEYC_IS_SPECIAL(key) || KEYC_IS_MOUSE(key) {
            log_debug!("{}: ignoring key 0x{}", function_name!(), key);
            return 0;
        }

        // No builtin key sequence; construct an extended key sequence
        // depending on the client mode.
        //
        // If something invalid reaches here, an invalid output may be
        // produced. For example Ctrl-Shift-2 is invalid (as there's
        // no way to enter it). The correct form is Ctrl-Shift-@, at
        // least in US English keyboard layout.
        match s.mode & EXTENDED_KEY_MODES {
            ModeFlag::MODE_KEYS_EXTENDED_2 =>
            /*
             * The simplest mode to handle - *all* modified keys are
             * reported in the extended form.
             */
            {
                input_key_extended(bev, key)
            }
            ModeFlag::MODE_KEYS_EXTENDED => {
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
pub fn input_key_get_mouse(s: &Screen, m: &MouseEvent, x: u32, y: u32) -> Option<Vec<u8>> {
    // If this pane is not in button or all mode, discard motion events.
    if MOUSE_DRAG(m.report.b) && !s.mode.intersects(MOTION_MOUSE_MODES) {
        return None;
    }
    if !s.mode.intersects(ALL_MOUSE_MODES) {
        return None;
    }

    // If this event is a release event and not in all mode, discard it.
    // In SGR mode we can tell absolutely because a release is normally
    // shown by the last character. Without SGR, we check if the last
    // buttons was also a release.
    if m.report.sgr_type != b' ' {
        if MOUSE_DRAG(m.report.sgr_b)
            && MOUSE_RELEASE(m.report.sgr_b)
            && !s.mode.intersects(ModeFlag::MODE_MOUSE_ALL)
        {
            return None;
        }
    } else if MOUSE_DRAG(m.report.b)
        && MOUSE_RELEASE(m.report.b)
        && MOUSE_RELEASE(m.report.lb)
        && !s.mode.intersects(ModeFlag::MODE_MOUSE_ALL)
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
    if m.report.sgr_type != b' ' && s.mode.intersects(ModeFlag::MODE_MOUSE_SGR) {
        buf.extend_from_slice(
            format!(
                "\x1b[<{};{};{}{}",
                m.report.sgr_b,
                x.wrapping_add(1),
                y.wrapping_add(1),
                m.report.sgr_type as char
            )
            .as_bytes(),
        );
    } else if s.mode.intersects(ModeFlag::MODE_MOUSE_UTF8) {
        if m.report.b > (MOUSE_PARAM_UTF8_MAX - MOUSE_PARAM_BTN_OFF)
            || x > (MOUSE_PARAM_UTF8_MAX - MOUSE_PARAM_POS_OFF)
            || y > (MOUSE_PARAM_UTF8_MAX - MOUSE_PARAM_POS_OFF)
        {
            return None;
        }
        buf.extend_from_slice(b"\x1b[M");
        input_key_split2(m.report.b + MOUSE_PARAM_BTN_OFF, &mut buf);
        input_key_split2(x + MOUSE_PARAM_POS_OFF, &mut buf);
        input_key_split2(y + MOUSE_PARAM_POS_OFF, &mut buf);
    } else {
        if m.report.b + MOUSE_PARAM_BTN_OFF > MOUSE_PARAM_MAX {
            return None;
        }

        buf.extend_from_slice(b"\x1b[M");
        buf.push((m.report.b + MOUSE_PARAM_BTN_OFF) as u8);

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

/// Translate mouse and output.
pub unsafe fn input_key_mouse(wp: PaneId, m: &MouseEvent) {
    // Ignore events if no mouse mode or the pane is not visible.
    let mouse = with_pane(wp, |wp| wp.active_screen().is_some_and(|s| s.mode.intersects(ALL_MOUSE_MODES)));
    if m.ignore || mouse != Some(true) {
        return;
    }
    let Some((x, y)) = cmd_mouse_at(wp, m, false) else {
        return;
    };
    if !window_pane_visible(wp) {
        return;
    }
    let buf = with_pane(wp, |wp| input_key_get_mouse(&*wp.active_screen()?, m, x, y));
    let Some(buf) = buf.flatten() else {
        return;
    };
    log_debug!("writing mouse {} to %{}", String::from_utf8_lossy(&buf), wp.0);
    with_pane_mut(wp, |wp| input_key_write(function_name!(), &mut wp.event_output, &buf));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tty::keys::parser::MouseReport;
    use crate::screen::screen_placeholder;

    fn mouse(mode: ModeFlag, b: u32, sgr_type: u8, x: u32, y: u32) -> Option<Vec<u8>> {
        let mut s = screen_placeholder();
        s.mode = mode;
        let m = MouseEvent {
            report: MouseReport {
                b,
                sgr_b: b,
                sgr_type,
                ..Default::default()
            },
            ..MouseEvent::default()
        };
        input_key_get_mouse(&s, &m, x, y)
    }

    #[test]
    fn backspace_byte_is_one_byte_only_for_one_byte_keys() {
        assert_eq!(backspace_byte(u64::from(b'a')), Some(b'a'));
        assert_eq!(backspace_byte(0x7f), Some(0x7f));
        assert_eq!(backspace_byte(u64::from(b'?') | KEYC_CTRL), Some(0x7f));
        assert_eq!(backspace_byte(u64::from(b'h') | KEYC_CTRL), Some(0x08));
        assert_eq!(backspace_byte(u64::from(b'H') | KEYC_CTRL), Some(0x08));
        // Special keys, Unicode and other modified keys go on as keys.
        assert_eq!(backspace_byte(Keyc::Dc as u64), None);
        assert_eq!(backspace_byte(0xe9), None);
        assert_eq!(backspace_byte(u64::from(b'1') | KEYC_CTRL), None);
        assert_eq!(backspace_byte(u64::from(b'a') | KEYC_META), None);
    }

    /// What vt10x mode sends for `key`, or None when it sends nothing.
    fn vt10x(key: KeyCode) -> Option<Vec<u8>> {
        let mut bev = Evbuffer::new();
        (input_key_vt10x(&mut bev, key) == 0).then(|| bev.as_slice().to_vec())
    }

    #[test]
    fn vt10x_maps_ctrl_keys_as_tmux_does() {
        let ctrl = |b: u8| u64::from(b) | KEYC_CTRL;
        // The keys mapped to printable characters or C0 codes by table.
        for (key, sent) in [
            (b'1', b'1'),
            (b'!', b'1'),
            (b'(', b'9'),
            (b':', b';'),
            (b'"', b'\''),
            (b'>', b'.'),
            (b'/', 0x1f),
            (b'-', 0x1f),
            (b'8', 0x7f),
            (b'?', 0x7f),
            (b' ', 0),
            (b'2', 0),
            (0, 0),
        ] {
            assert_eq!(vt10x(ctrl(key)), Some(vec![sent]), "C-{}", key as char);
        }
        // 3 to 7 and @ to ~ by arithmetic, the rest not at all.
        assert_eq!(vt10x(ctrl(b'4')), Some(vec![0x1c]));
        assert_eq!(vt10x(ctrl(b'a')), Some(vec![0x01]));
        assert_eq!(vt10x(ctrl(b'&')), None);
        // Meta is an escape first.
        assert_eq!(vt10x(ctrl(b'a') | KEYC_META), Some(b"\x1b\x01".to_vec()));
    }

    #[test]
    fn mouse_needs_a_mouse_mode() {
        assert_eq!(mouse(ModeFlag::empty(), 0, b' ', 1, 2), None);
    }

    #[test]
    fn mouse_standard_encoding_clamps() {
        let m = ModeFlag::MODE_MOUSE_STANDARD;
        assert_eq!(mouse(m, 0, b' ', 1, 2).unwrap(), b"\x1b[M\x20\x22\x23");
        assert_eq!(mouse(m, 0, b' ', 300, 2).unwrap(), b"\x1b[M\x20\xff\x23");
    }

    #[test]
    fn mouse_utf8_encoding() {
        let m = ModeFlag::MODE_MOUSE_STANDARD | ModeFlag::MODE_MOUSE_UTF8;
        // 200 + 0x21 = 233 is sent as two bytes.
        assert_eq!(mouse(m, 0, b' ', 200, 2).unwrap(), b"\x1b[M\x20\xc3\xa9\x23");
    }

    #[test]
    fn mouse_sgr_encoding() {
        let m = ModeFlag::MODE_MOUSE_STANDARD | ModeFlag::MODE_MOUSE_SGR;
        assert_eq!(mouse(m, 0, b'M', 1, 2).unwrap(), b"\x1b[<0;2;3M");
        // Without an SGR event from the terminal the legacy form is used.
        assert_eq!(mouse(m, 0, b' ', 1, 2).unwrap(), b"\x1b[M\x20\x22\x23");
    }

    #[test]
    fn key_tree_has_defaults_and_modifier_forms() {
        assert_eq!(input_key_get(Keyc::F1 as u64), Some(c"\x1bOP"));
        assert_eq!(input_key_get(Keyc::Ic as u64 | KEYC_SHIFT), Some(c"\x1b[2;2~"));
        assert_eq!(
            input_key_get(Keyc::Dc as u64 | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL),
            Some(c"\x1b[3;8~")
        );
        // The template itself is not a key.
        assert_eq!(input_key_get(Keyc::Ic as u64 | KEYC_BUILD_MODIFIERS), None);
    }
}
