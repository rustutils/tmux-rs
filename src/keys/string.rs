// Copyright (c) 2007 Nicholas Marriott <nichu8ott@gmail.com>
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
use std::ffi::CStr;

use tmux_utf8::{Utf8Data, Utf8State};

use crate::keys::codes::{
    C0, KEYC_BUILD_MODIFIERS, KEYC_CTRL, KEYC_CURSOR, KEYC_IMPLIED_META, KEYC_IS_UNICODE,
    KEYC_KEYPAD, KEYC_LITERAL, KEYC_MASK_FLAGS, KEYC_MASK_KEY, KEYC_META, KEYC_NONE, KEYC_NUSER,
    KEYC_SENT, KEYC_SHIFT, KEYC_UNKNOWN, KEYC_USER, KEYC_USER_END, KeyCode, Keyc, mouse_key_lookup,
    mouse_key_name,
};
use crate::libc::{wchar_t, wctomb};
use crate::utf8::utf8_decode;

unsafe impl Sync for KeyStringTableEntry {}
#[derive(Copy, Clone)]
struct KeyStringTableEntry {
    string: &'static str,
    key: KeyCode,
}

impl KeyStringTableEntry {
    const fn new(string: &'static str, key: KeyCode) -> Self {
        Self { string, key }
    }
}

/// The names of the keys that are not mouse keys, as 3.8's
/// key-string.c table has them. Mouse key names are made from their
/// parts (`key_codes::mouse_key_name` and `mouse_key_lookup`).
static KEY_STRING_TABLE: [KeyStringTableEntry; 79] = [
        KeyStringTableEntry::new("F1", Keyc::F1 as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("F2", Keyc::F2 as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("F3", Keyc::F3 as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("F4", Keyc::F4 as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("F5", Keyc::F5 as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("F6", Keyc::F6 as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("F7", Keyc::F7 as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("F8", Keyc::F8 as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("F9", Keyc::F9 as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("F10", Keyc::F10 as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("F11", Keyc::F11 as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("F12", Keyc::F12 as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("IC", Keyc::Ic as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("Insert", Keyc::Ic as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("DC", Keyc::Dc as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("Delete", Keyc::Dc as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("Home", Keyc::Home as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("End", Keyc::End as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("NPage", Keyc::NPage as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("PageDown", Keyc::NPage as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("PgDn", Keyc::NPage as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("PPage", Keyc::PPage as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("PageUp", Keyc::PPage as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("PgUp", Keyc::PPage as u64 | KEYC_IMPLIED_META),
        KeyStringTableEntry::new("BTab", Keyc::BTab as u64),
        KeyStringTableEntry::new("Space", ' ' as KeyCode),
        KeyStringTableEntry::new("BSpace", Keyc::BSpace as u64),
        // C0 control characters, with the exception of Tab, Enter,
        // and Esc, should never appear as keys. We still render them,
        // so to be able to spot them in logs in case of an abnormality.
        KeyStringTableEntry::new("[NUL]", C0::Nul as u64),
        KeyStringTableEntry::new("[SOH]", C0::Soh as u64),
        KeyStringTableEntry::new("[STX]", C0::Stx as u64),
        KeyStringTableEntry::new("[ETX]", C0::Etx as u64),
        KeyStringTableEntry::new("[EOT]", C0::Eot as u64),
        KeyStringTableEntry::new("[ENQ]", C0::Enq as u64),
        KeyStringTableEntry::new("[ASC]", C0::Asc as u64),
        KeyStringTableEntry::new("[BEL]", C0::Bel as u64),
        KeyStringTableEntry::new("[BS]", C0::Bs as u64),
        KeyStringTableEntry::new("Tab", C0::Ht as u64),
        KeyStringTableEntry::new("[LF]", C0::Lf as u64),
        KeyStringTableEntry::new("[VT]", C0::Vt as u64),
        KeyStringTableEntry::new("[FF]", C0::Ff as u64),
        KeyStringTableEntry::new("Enter", C0::Cr as u64),
        KeyStringTableEntry::new("[SO]", C0::So as u64),
        KeyStringTableEntry::new("[SI]", C0::Si as u64),
        KeyStringTableEntry::new("[DLE]", C0::Dle as u64),
        KeyStringTableEntry::new("[DC1]", C0::Dc1 as u64),
        KeyStringTableEntry::new("[DC2]", C0::Dc2 as u64),
        KeyStringTableEntry::new("[DC3]", C0::Dc3 as u64),
        KeyStringTableEntry::new("[DC4]", C0::Dc4 as u64),
        KeyStringTableEntry::new("[NAK]", C0::Nak as u64),
        KeyStringTableEntry::new("[SYN]", C0::Syn as u64),
        KeyStringTableEntry::new("[ETB]", C0::Etb as u64),
        KeyStringTableEntry::new("[CAN]", C0::Can as u64),
        KeyStringTableEntry::new("[EM]", C0::Em as u64),
        KeyStringTableEntry::new("[SUB]", C0::Sub as u64),
        KeyStringTableEntry::new("Escape", C0::Esc as u64),
        KeyStringTableEntry::new("[FS]", C0::Fs as u64),
        KeyStringTableEntry::new("[GS]", C0::Gs as u64),
        KeyStringTableEntry::new("[RS]", C0::Rs as u64),
        KeyStringTableEntry::new("[US]", C0::Us as u64),
        // Arrow keys.
        KeyStringTableEntry::new("Up", Keyc::Up as u64 | KEYC_CURSOR | KEYC_IMPLIED_META),
        KeyStringTableEntry::new(
            "Down",
            Keyc::Down as u64 | KEYC_CURSOR | KEYC_IMPLIED_META,
        ),
        KeyStringTableEntry::new(
            "Left",
            Keyc::Left as u64 | KEYC_CURSOR | KEYC_IMPLIED_META,
        ),
        KeyStringTableEntry::new(
            "Right",
            Keyc::Right as u64 | KEYC_CURSOR | KEYC_IMPLIED_META,
        ),
        // Numeric keypad.
        KeyStringTableEntry::new("KP/", Keyc::KpSlash as u64 | KEYC_KEYPAD),
        KeyStringTableEntry::new("KP*", Keyc::KpStar as u64 | KEYC_KEYPAD),
        KeyStringTableEntry::new("KP-", Keyc::KpMinus as u64 | KEYC_KEYPAD),
        KeyStringTableEntry::new("KP7", Keyc::KpSeven as u64 | KEYC_KEYPAD),
        KeyStringTableEntry::new("KP8", Keyc::KpEight as u64 | KEYC_KEYPAD),
        KeyStringTableEntry::new("KP9", Keyc::KpNine as u64 | KEYC_KEYPAD),
        KeyStringTableEntry::new("KP+", Keyc::KpPlus as u64 | KEYC_KEYPAD),
        KeyStringTableEntry::new("KP4", Keyc::KpFour as u64 | KEYC_KEYPAD),
        KeyStringTableEntry::new("KP5", Keyc::KpFive as u64 | KEYC_KEYPAD),
        KeyStringTableEntry::new("KP6", Keyc::KpSix as u64 | KEYC_KEYPAD),
        KeyStringTableEntry::new("KP1", Keyc::KpOne as u64 | KEYC_KEYPAD),
        KeyStringTableEntry::new("KP2", Keyc::KpTwo as u64 | KEYC_KEYPAD),
        KeyStringTableEntry::new("KP3", Keyc::KpThree as u64 | KEYC_KEYPAD),
        KeyStringTableEntry::new("KPEnter", Keyc::KpEnter as u64 | KEYC_KEYPAD),
        KeyStringTableEntry::new("KP0", Keyc::KpZero as u64 | KEYC_KEYPAD),
        KeyStringTableEntry::new("KP.", Keyc::KpPeriod as u64 | KEYC_KEYPAD),
];

/// Reads an unsigned number from the start of `s` as sscanf's `%u`
/// (`radix` 10) or `%x` (16) does: after leading white space and a sign,
/// with an optional `0x` for hexadecimal, up to the first byte that is
/// no digit. As glibc, a value too big is `u64::MAX` and a minus sign
/// negates, and the result is cut to 32 bits. None without a digit.
fn scan_u32(s: &[u8], radix: u32) -> Option<u32> {
    let mut s = &s[s.iter().take_while(|&&b| matches!(b, b' ' | b'\t'..=b'\r')).count()..];
    let negative = s.first() == Some(&b'-');
    if matches!(s.first(), Some(b'+' | b'-')) {
        s = &s[1..];
    }
    // Unlike strtoul, scanf takes a 0x without digits after it and fails.
    if radix == 16 && let [b'0', b'x' | b'X', ..] = s {
        s = &s[2..];
    }
    let digits = s.iter().take_while(|b| char::from(**b).is_digit(radix)).count();
    if digits == 0 {
        return None;
    }
    let value = s[..digits].iter().try_fold(0u64, |value, &b| {
        let digit = u64::from(char::from(b).to_digit(radix)?);
        value.checked_mul(u64::from(radix))?.checked_add(digit)
    });
    let value = match value {
        Some(value) if negative => value.wrapping_neg(),
        Some(value) => value,
        None => u64::MAX,
    };
    Some(value as u32)
}

/// Find key string in table.
fn key_string_search_table(string: &[u8]) -> KeyCode {
    for key_string in &KEY_STRING_TABLE {
        if string.eq_ignore_ascii_case(key_string.string.as_bytes()) {
            return key_string.key;
        }
    }
    if let Some(key) = mouse_key_lookup(string) {
        return key;
    }
    if let Some(user) = string.strip_prefix(b"User").and_then(|n| scan_u32(n, 10))
        && user <= KEYC_NUSER as u32
    {
        return KEYC_USER + u64::from(user);
    }
    KEYC_UNKNOWN
}

/// Find modifiers: those `string` starts with and the rest of it after
/// them, or None if it starts with an unknown modifier.
fn key_string_get_modifiers(mut string: &[u8]) -> Option<(KeyCode, &[u8])> {
    let mut modifiers: KeyCode = 0;
    while let [modifier, b'-', rest @ ..] = string {
        modifiers |= match modifier {
            b'C' | b'c' => KEYC_CTRL,
            b'M' | b'm' => KEYC_META,
            b'S' | b's' => KEYC_SHIFT,
            _ => return None,
        };
        string = rest;
    }
    Some((modifiers, string))
}

// TODO
const MB_LEN_MAX: usize = 16;

/// The key named by `name` (`key_string_lookup_string` on bytes): None for a
/// name that is no key or holds a NUL.
pub fn key_string_lookup_bytes(name: &[u8]) -> Option<KeyCode> {
    let key = key_string_lookup_name(name);
    (key != KEYC_NONE && key != KEYC_UNKNOWN).then_some(key)
}

/// Lookup a string and convert to a key value.
///
/// # Safety
/// `string` must be a NUL-terminated string.
pub unsafe fn key_string_lookup_string(string: *const u8) -> KeyCode {
    // SAFETY: the caller passes a NUL-terminated string.
    key_string_lookup_name(unsafe { CStr::from_ptr(string.cast()) }.to_bytes())
}

/// The key named by `name` as `key_string_lookup_string` returns it:
/// `KEYC_UNKNOWN` for a name that is no key or holds a NUL, `KEYC_NONE` for
/// "None".
pub fn key_string_lookup_name(name: &[u8]) -> KeyCode {
    if name.contains(&0) {
        return KEYC_UNKNOWN;
    }

    // Is this no key or any key?
    if name.eq_ignore_ascii_case(b"None") {
        return KEYC_NONE;
    }
    if name.eq_ignore_ascii_case(b"Any") {
        return Keyc::Any as KeyCode;
    }

    // Is this a hexadecimal value?
    if let Some(hex) = name.strip_prefix(b"0x") {
        let Some(u) = scan_u32(hex, 16) else {
            return KEYC_UNKNOWN;
        };
        if u < 32 {
            return u64::from(u);
        }
        let mut m = [0u8; MB_LEN_MAX + 1];
        // SAFETY: `m` has room for the MB_LEN_MAX bytes wctomb writes at
        // most.
        let mlen = unsafe { wctomb(m.as_mut_ptr().cast(), u as wchar_t) };
        if mlen <= 0 || mlen > MB_LEN_MAX as i32 {
            return KEYC_UNKNOWN;
        }
        // One whole character, or the key is unknown.
        let [ud] = utf8_decode(&m[..mlen as usize])[..] else {
            return KEYC_UNKNOWN;
        };
        return ud.encode().map_or(KEYC_UNKNOWN, |uc| uc as u64);
    }

    // Check for short Ctrl key.
    let mut string = name;
    let mut modifiers: KeyCode = 0;
    if let [b'^', ch, rest @ ..] = string {
        if rest.is_empty() {
            return u64::from(ch.to_ascii_lowercase()) | KEYC_CTRL;
        }
        modifiers |= KEYC_CTRL;
        string = &string[1..];
    }

    // Check for modifiers.
    let Some((mods, rest)) = key_string_get_modifiers(string) else {
        return KEYC_UNKNOWN;
    };
    modifiers |= mods;
    string = rest;

    let key = match *string {
        [] => return KEYC_UNKNOWN,
        // Is this a standard ASCII key?
        [ch] if ch <= 127 => {
            if ch < 32 {
                return KEYC_UNKNOWN;
            }
            u64::from(ch)
        }
        [first, ref rest @ ..] => {
            // Try as a UTF-8 key.
            let mut ud = Utf8Data::empty();
            let mut more = ud.open(first);
            if more == Utf8State::More {
                if string.len() != usize::from(ud.size) {
                    return KEYC_UNKNOWN;
                }
                for &b in rest {
                    more = ud.append(b);
                }
                if more != Utf8State::Done {
                    return KEYC_UNKNOWN;
                }
                let Ok(uc_val) = ud.encode() else { return KEYC_UNKNOWN };
                return uc_val as u64 | modifiers;
            }

            // Otherwise look the key up in the table.
            let mut key = key_string_search_table(string);
            if key == KEYC_UNKNOWN {
                return KEYC_UNKNOWN;
            }
            if !modifiers & KEYC_META != 0 {
                key &= !KEYC_IMPLIED_META;
            }
            key
        }
    };

    key | modifiers
}

/// The name of `key` with its modifier prefixes, without its flags.
fn key_string_name(mut key: KeyCode) -> String {
    let saved = key;
    let mut out = String::new();

    // Literal keys are themselves.
    if key & KEYC_LITERAL != 0 {
        let byte = (key & 0xff) as u8;
        if byte != 0 {
            out.push_str(&String::from_utf8_lossy(&[byte]));
        }
        return out;
    }

    // Fill in the modifiers.
    if key & KEYC_CTRL != 0 {
        out.push_str("C-");
    }
    if key & KEYC_META != 0 {
        out.push_str("M-");
    }
    if key & KEYC_SHIFT != 0 {
        out.push_str("S-");
    }
    key &= KEYC_MASK_KEY;

    // Special keys.
    let special = match key {
        KEYC_NONE => Some("None"),
        KEYC_UNKNOWN => Some("Unknown"),
        _ if key == Keyc::Any as u64 => Some("Any"),
        _ if key == Keyc::FocusIn as u64 => Some("FocusIn"),
        _ if key == Keyc::FocusOut as u64 => Some("FocusOut"),
        _ if key == Keyc::PasteStart as u64 => Some("PasteStart"),
        _ if key == Keyc::PasteEnd as u64 => Some("PasteEnd"),
        _ if key == Keyc::ReportDarkTheme as u64 => Some("ReportDarkTheme"),
        _ if key == Keyc::ReportLightTheme as u64 => Some("ReportLightTheme"),
        _ if key == Keyc::Mouse as u64 => Some("Mouse"),
        _ if key == Keyc::Dragging as u64 => Some("Dragging"),
        _ => None,
    };
    if let Some(special) = special {
        out.push_str(special);
        return out;
    }
    if (KEYC_USER..KEYC_USER_END).contains(&key) {
        // 3.8 writes the name into eight bytes with the NUL and
        // lists User1000 as User100 (an upstream-report issue). The
        // whole name is written here, so it reads back as the same key.
        out.push_str(&format!("User{}", key - KEYC_USER));
        return out;
    }

    // Mouse keys, from their type, button and location.
    if let Some(name) = mouse_key_name(key) {
        out.push_str(&name);
        return out;
    }

    // Try the key against the string table.
    if let Some(e) = KEY_STRING_TABLE.iter().find(|e| key == e.key & KEYC_MASK_KEY) {
        out.push_str(e.string);
        return out;
    }

    // Is this a Unicode key?
    // Its value is the packed character (utf8_char) its bytes were
    // read into, as in 3.8, not a code point.
    if KEYC_IS_UNICODE(key) {
        let ud = tmux_utf8::utf8_to_data(key as tmux_utf8::Utf8Char);
        out.push_str(&String::from_utf8_lossy(ud.initialized_slice()));
        return out;
    }

    // Invalid keys are errors.
    if key > 255 {
        return format!("Invalid#{saved:x}");
    }

    // Printable ASCII keys.
    if key > 32 && key <= 126 {
        out.push(key as u8 as char);
    } else if key == 127 {
        out.push_str("C-?");
    } else if key >= 128 {
        out.push_str(&format!("\\{key:o}"));
    }
    out
}

/// Convert a key code into its name, with modifier prefixes. With
/// `with_flags`, the key flags are appended in brackets (for logs).
///
/// A literal key (from send-keys -H) is its byte. C prints a byte above
/// 0x7f as it is, here it becomes U+FFFD so the name is valid UTF-8.
pub fn key_string_lookup_key(key: KeyCode, with_flags: i32) -> String {
    let mut out = key_string_name(key);

    if with_flags != 0 && (key & KEYC_MASK_FLAGS) != 0 {
        out.push('[');
        for (flag, letter) in [
            (KEYC_LITERAL, 'L'),
            (KEYC_KEYPAD, 'K'),
            (KEYC_CURSOR, 'C'),
            (KEYC_IMPLIED_META, 'I'),
            (KEYC_BUILD_MODIFIERS, 'B'),
            (KEYC_SENT, 'S'),
        ] {
            if key & flag != 0 {
                out.push(letter);
            }
        }
        out.push(']');
    }
    out
}

#[cfg(test)]
mod tests {
    use tmux_utf8::Utf8Data;
    use crate::screen::write::test_utf8_locale;

    use super::*;

    // ---------------------------------------------------------------
    // key_string_lookup_string: parse key name to key code
    // ---------------------------------------------------------------

    #[test]
    fn lookup_single_ascii_chars() {
        unsafe {
            assert_eq!(key_string_lookup_string(c"a".as_ptr().cast()), b'a' as KeyCode);
            // User keys go up to User1000, as in 3.8.
            assert_eq!(key_string_lookup_string(c"User1000".as_ptr().cast()), KEYC_USER + 1000);
            assert_eq!(key_string_lookup_string(c"User1001".as_ptr().cast()), KEYC_UNKNOWN);
            assert_eq!(key_string_lookup_string(c"z".as_ptr().cast()), b'z' as KeyCode);
            assert_eq!(key_string_lookup_string(c"0".as_ptr().cast()), b'0' as KeyCode);

            // scan_u32 reads numbers as sscanf's %u and %x do.
            let inputs: [&CStr; 22] = [
                c"7", c" 42x", c"+5", c"-0", c"-3", c"", c"x", c"0x1f", c"0X", c"0xg",
                c"\t\x0b 12", c"99999999999", c"4294967296", c"184467440737095516160", c"ff", c"-",
                c"0x0x5", c"- 5", c"+-5", c"0x-5", c" -0x10", c"0",
            ];
            for input in inputs {
                for (radix, format) in [(10, c"%u"), (16, c"%x")] {
                    let mut value = 0u32;
                    let read = crate::libc::sscanf(input.as_ptr().cast(), format.as_ptr(), &raw mut value);
                    let expected = (read == 1).then_some(value);
                    assert_eq!(scan_u32(input.to_bytes(), radix), expected, "{input:?} {format:?}");
                }
            }
        }
    }

    #[test]
    fn lookup_control_keys() {
        unsafe {
            let key = key_string_lookup_string(c"C-a".as_ptr().cast());
            assert_eq!(key, b'a' as KeyCode | KEYC_CTRL);

            let key = key_string_lookup_string(c"C-z".as_ptr().cast());
            assert_eq!(key, b'z' as KeyCode | KEYC_CTRL);

            // C-Space should parse: Space maps to ' ' with KEYC_CTRL
            let key = key_string_lookup_string(c"C-Space".as_ptr().cast());
            assert_eq!(key, b' ' as KeyCode | KEYC_CTRL);
        }
    }

    #[test]
    fn lookup_meta_keys() {
        unsafe {
            let key = key_string_lookup_string(c"M-a".as_ptr().cast());
            assert_eq!(key, b'a' as KeyCode | KEYC_META);

            // M-C-a should have both meta and control
            let key = key_string_lookup_string(c"M-C-a".as_ptr().cast());
            assert_eq!(key, b'a' as KeyCode | KEYC_META | KEYC_CTRL);
        }
    }

    #[test]
    fn lookup_special_keys() {
        unsafe {
            let key = key_string_lookup_string(c"Enter".as_ptr().cast());
            assert_eq!(key, C0::Cr as KeyCode);

            let key = key_string_lookup_string(c"Tab".as_ptr().cast());
            assert_eq!(key, C0::Ht as KeyCode);

            let key = key_string_lookup_string(c"Escape".as_ptr().cast());
            assert_eq!(key, C0::Esc as KeyCode);

            let key = key_string_lookup_string(c"Space".as_ptr().cast());
            assert_eq!(key, b' ' as KeyCode);

            let key = key_string_lookup_string(c"BSpace".as_ptr().cast());
            assert_eq!(key, Keyc::BSpace as KeyCode);
        }
    }

    #[test]
    fn lookup_arrow_keys() {
        unsafe {
            for name in [c"Up", c"Down", c"Left", c"Right"] {
                let key = key_string_lookup_string(name.as_ptr().cast());
                assert_ne!(
                    key & KEYC_MASK_KEY,
                    KEYC_NONE,
                    "arrow key {name:?} should resolve to a valid keycode"
                );
            }
        }
    }

    #[test]
    fn lookup_function_keys() {
        unsafe {
            for name in [c"F1", c"F2", c"F3", c"F10", c"F12"] {
                let key = key_string_lookup_string(name.as_ptr().cast());
                assert_ne!(
                    key & KEYC_MASK_KEY,
                    KEYC_NONE,
                    "function key {name:?} should resolve"
                );
            }
        }
    }

    #[test]
    fn lookup_named_keys() {
        unsafe {
            for name in [c"Home", c"End", c"IC", c"DC", c"PPage", c"NPage"] {
                let key = key_string_lookup_string(name.as_ptr().cast());
                assert_ne!(
                    key & KEYC_MASK_KEY,
                    KEYC_NONE,
                    "named key {name:?} should resolve"
                );
            }
        }
    }

    #[test]
    fn lookup_none_and_invalid() {
        unsafe {
            let key = key_string_lookup_string(c"None".as_ptr().cast());
            assert_eq!(key, KEYC_NONE);

            let key = key_string_lookup_string(c"NotAKey".as_ptr().cast());
            assert_eq!(key, KEYC_UNKNOWN);
        }
    }

    // ---------------------------------------------------------------
    // key_string_lookup_key: format key code back to string
    // ---------------------------------------------------------------

    #[test]
    fn lookup_key_single_char() {
        let s = key_string_lookup_key(b'a' as KeyCode, 0);
        assert_eq!(s, "a");
    }

    #[test]
    fn lookup_key_special() {
        let s = key_string_lookup_key(C0::Cr as KeyCode, 0);
        assert_eq!(s, "Enter");

        let s = key_string_lookup_key(C0::Ht as KeyCode, 0);
        assert_eq!(s, "Tab");

        let s = key_string_lookup_key(C0::Esc as KeyCode, 0);
        assert_eq!(s, "Escape");
    }

    #[test]
    fn lookup_key_with_modifiers() {
        let s = key_string_lookup_key(b'a' as KeyCode | KEYC_CTRL, 0);
        assert_eq!(s, "C-a");

        let s = key_string_lookup_key(b'a' as KeyCode | KEYC_META, 0);
        assert_eq!(s, "M-a");

        let s = key_string_lookup_key(b'a' as KeyCode | KEYC_CTRL | KEYC_META, 0);
        assert_eq!(s, "C-M-a");
    }

    #[test]
    fn lookup_key_none() {
        let s = key_string_lookup_key(KEYC_NONE, 0);
        assert_eq!(s, "None");
    }

    // ---------------------------------------------------------------
    // Round-trip: parse then format
    // ---------------------------------------------------------------

    #[test]
    fn round_trip_simple_keys() {
        unsafe {
            for name in &[c"a", c"z", c"Enter", c"Tab", c"Escape", c"Space", c"BSpace"] {
                let key = key_string_lookup_string(name.as_ptr().cast());
                let result = key_string_lookup_key(key, 0);
                let expected = CStr::from_ptr(name.as_ptr()).to_str().unwrap();
                assert_eq!(result, expected, "round-trip failed for {expected}");
            }
        }
    }

    #[test]
    fn round_trip_with_modifiers() {
        unsafe {
            for name in &[c"C-a", c"M-a", c"M-C-a"] {
                let key = key_string_lookup_string(name.as_ptr().cast());
                assert_ne!(key, KEYC_UNKNOWN, "parse failed");
                let result = key_string_lookup_key(key, 0);
                let expected = CStr::from_ptr(name.as_ptr()).to_str().unwrap();
                // Note: the formatter outputs modifiers in C-M-S- order,
                // so M-C-a round-trips as C-M-a.
                if expected == "M-C-a" {
                    assert_eq!(result, "C-M-a");
                } else {
                    assert_eq!(result, expected, "round-trip failed for {expected}");
                }
            }
        }
    }

    // ---------------------------------------------------------------
    // key_string_get_modifiers: extract modifier prefix
    // ---------------------------------------------------------------

    #[test]
    fn get_modifiers_ctrl() {
        let (mods, rest) = key_string_get_modifiers(b"C-x").unwrap();
        assert_eq!(mods, KEYC_CTRL);
        assert_eq!(rest, b"x");
    }

    #[test]
    fn get_modifiers_meta() {
        let (mods, rest) = key_string_get_modifiers(b"M-x").unwrap();
        assert_eq!(mods, KEYC_META);
        assert_eq!(rest, b"x");
    }

    #[test]
    fn get_modifiers_meta_ctrl() {
        let (mods, rest) = key_string_get_modifiers(b"M-C-x").unwrap();
        assert_eq!(mods, KEYC_META | KEYC_CTRL);
        assert_eq!(rest, b"x");
    }

    #[test]
    fn get_modifiers_shift() {
        let (mods, rest) = key_string_get_modifiers(b"S-x").unwrap();
        assert_eq!(mods, KEYC_SHIFT);
        assert_eq!(rest, b"x");
    }

    #[test]
    fn get_modifiers_none() {
        let (mods, rest) = key_string_get_modifiers(b"x").unwrap();
        assert_eq!(mods, 0);
        assert_eq!(rest, b"x");
    }

    /// A Unicode key is a packed character (`utf8_char`), as in 3.8, and
    /// prints as the character it packs.
    #[test]
    fn unicode_keys_print_as_their_character() {
        test_utf8_locale();
        for name in ["\u{e9}", "\u{20ac}", "\u{1f600}"] {
            // What key_string_lookup_string and the terminal make of it.
            let mut ud = Utf8Data::empty();
            let bytes = name.as_bytes();
            ud.open(bytes[0]);
            for &b in &bytes[1..] {
                ud.append(b);
            }
            let key = ud.encode().unwrap() as KeyCode;
            assert_eq!(key_string_lookup_key(key, 0), name);
            assert_eq!(key_string_lookup_key(key | KEYC_META, 0), format!("M-{name}"));
        }
    }

    #[test]
    fn lookup_key_other_forms() {
        assert_eq!(key_string_lookup_key(KEYC_USER + 3, 0), "User3");
        assert_eq!(key_string_lookup_key(KEYC_USER + 300, 0), "User300");
        // Not cut to seven characters as 3.8 does: the name reads back.
        assert_eq!(key_string_lookup_key(KEYC_USER + 1000, 0), "User1000");
        assert_eq!(key_string_lookup_key(127, 0), "C-?");
        // Keys above 0x7f are packed characters, not code points (see
        // unicode_keys_print_as_their_character).
        assert_eq!(key_string_lookup_key(KEYC_LITERAL | b'x' as KeyCode, 0), "x");
        assert_eq!(key_string_lookup_key(KEYC_UNKNOWN, 0), "Unknown");
    }

    #[test]
    fn lookup_key_with_flags() {
        let key = b'a' as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_SENT;
        assert_eq!(key_string_lookup_key(key, 0), "M-a");
        assert_eq!(key_string_lookup_key(key, 1), "M-a[IS]");
        assert_eq!(key_string_lookup_key(KEYC_LITERAL | b'x' as KeyCode, 1), "x[L]");
    }
}
