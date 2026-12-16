//! The keys a terminal can send, as a table from bytes to key codes.
//!
//! This is the key tree of tty-keys.c: the table is built from xterm's
//! keys with modifiers, a list of fixed sequences, the keys of the
//! terminal's description and the `user-keys` option, and looked up
//! with the bytes that wait in a terminal's input.

#![forbid(unsafe_code)]

use crate::tty_term::desc::Term;
use crate::{
    KEYC_CTRL, KEYC_CURSOR, KEYC_IMPLIED_META, KEYC_KEYPAD, KEYC_META, KEYC_NUSER, KEYC_SHIFT, KEYC_USER, KeyCode,
    Keyc, tty_code_code,
};

/// Default raw keys.
struct tty_default_key_raw {
    string: &'static [u8],
    key: KeyCode,
}
impl tty_default_key_raw {
    const fn new(string: &'static [u8], key: KeyCode) -> Self {
        Self { string, key }
    }
}

static TTY_DEFAULT_RAW_KEYS: [tty_default_key_raw; 102] = [
    // Application escape.
    tty_default_key_raw::new(b"\x1bO[", '\x1b' as u64),
    // Numeric keypad. Just use the vt100 escape sequences here and always
    // put the terminal into keypad_xmit mode. Translation of numbers
    // mode/applications mode is done in input-keys.c.
    tty_default_key_raw::new(b"\x1bOo", Keyc::KEYC_KP_SLASH as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOj", Keyc::KEYC_KP_STAR as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOm", Keyc::KEYC_KP_MINUS as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOw", Keyc::KEYC_KP_SEVEN as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOx", Keyc::KEYC_KP_EIGHT as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOy", Keyc::KEYC_KP_NINE as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOk", Keyc::KEYC_KP_PLUS as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOt", Keyc::KEYC_KP_FOUR as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOu", Keyc::KEYC_KP_FIVE as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOv", Keyc::KEYC_KP_SIX as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOq", Keyc::KEYC_KP_ONE as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOr", Keyc::KEYC_KP_TWO as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOs", Keyc::KEYC_KP_THREE as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOM", Keyc::KEYC_KP_ENTER as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOp", Keyc::KEYC_KP_ZERO as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOn", Keyc::KEYC_KP_PERIOD as u64 | KEYC_KEYPAD),
    // Arrow keys.
    tty_default_key_raw::new(b"\x1bOA", Keyc::KEYC_UP as u64 | KEYC_CURSOR),
    tty_default_key_raw::new(b"\x1bOB", Keyc::KEYC_DOWN as u64 | KEYC_CURSOR),
    tty_default_key_raw::new(b"\x1bOC", Keyc::KEYC_RIGHT as u64 | KEYC_CURSOR),
    tty_default_key_raw::new(b"\x1bOD", Keyc::KEYC_LEFT as u64 | KEYC_CURSOR),
    tty_default_key_raw::new(b"\x1b[A", Keyc::KEYC_UP as u64 | KEYC_CURSOR),
    tty_default_key_raw::new(b"\x1b[B", Keyc::KEYC_DOWN as u64 | KEYC_CURSOR),
    tty_default_key_raw::new(b"\x1b[C", Keyc::KEYC_RIGHT as u64 | KEYC_CURSOR),
    tty_default_key_raw::new(b"\x1b[D", Keyc::KEYC_LEFT as u64 | KEYC_CURSOR),
    // Meta arrow keys. These do not get the IMPLIED_META flag so they
    // don't match the xterm-style meta keys in the output tree - Escape+Up
    // should stay as Escape+Up and not become M-Up.
    tty_default_key_raw::new(
        b"\x1b\x1bOA",
        Keyc::KEYC_UP as u64 | KEYC_CURSOR | KEYC_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1bOB",
        Keyc::KEYC_DOWN as u64 | KEYC_CURSOR | KEYC_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1bOC",
        Keyc::KEYC_RIGHT as u64 | KEYC_CURSOR | KEYC_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1bOD",
        Keyc::KEYC_LEFT as u64 | KEYC_CURSOR | KEYC_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1b[A",
        Keyc::KEYC_UP as u64 | KEYC_CURSOR | KEYC_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1b[B",
        Keyc::KEYC_DOWN as u64 | KEYC_CURSOR | KEYC_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1b[C",
        Keyc::KEYC_RIGHT as u64 | KEYC_CURSOR | KEYC_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1b[D",
        Keyc::KEYC_LEFT as u64 | KEYC_CURSOR | KEYC_META,
    ),
    // Other xterm keys.
    tty_default_key_raw::new(b"\x1bOH", Keyc::KEYC_HOME as u64),
    tty_default_key_raw::new(b"\x1bOF", Keyc::KEYC_END as u64),
    tty_default_key_raw::new(
        b"\x1b\x1bOH",
        Keyc::KEYC_HOME as u64 | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1bOF",
        Keyc::KEYC_END as u64 | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_raw::new(b"\x1b[H", Keyc::KEYC_HOME as u64),
    tty_default_key_raw::new(b"\x1b[F", Keyc::KEYC_END as u64),
    tty_default_key_raw::new(
        b"\x1b\x1b[H",
        Keyc::KEYC_HOME as u64 | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1b[F",
        Keyc::KEYC_END as u64 | KEYC_META | KEYC_IMPLIED_META,
    ),
    // rxvt arrow keys.
    tty_default_key_raw::new(b"\x1bOa", Keyc::KEYC_UP as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1bOb", Keyc::KEYC_DOWN as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1bOc", Keyc::KEYC_RIGHT as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1bOd", Keyc::KEYC_LEFT as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[a", Keyc::KEYC_UP as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[b", Keyc::KEYC_DOWN as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[c", Keyc::KEYC_RIGHT as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[d", Keyc::KEYC_LEFT as u64 | KEYC_SHIFT),
    // rxvt function keys.
    tty_default_key_raw::new(b"\x1b[11~", Keyc::KEYC_F1 as u64),
    tty_default_key_raw::new(b"\x1b[12~", Keyc::KEYC_F2 as u64),
    tty_default_key_raw::new(b"\x1b[13~", Keyc::KEYC_F3 as u64),
    tty_default_key_raw::new(b"\x1b[14~", Keyc::KEYC_F4 as u64),
    tty_default_key_raw::new(b"\x1b[15~", Keyc::KEYC_F5 as u64),
    tty_default_key_raw::new(b"\x1b[17~", Keyc::KEYC_F6 as u64),
    tty_default_key_raw::new(b"\x1b[18~", Keyc::KEYC_F7 as u64),
    tty_default_key_raw::new(b"\x1b[19~", Keyc::KEYC_F8 as u64),
    tty_default_key_raw::new(b"\x1b[20~", Keyc::KEYC_F9 as u64),
    tty_default_key_raw::new(b"\x1b[21~", Keyc::KEYC_F10 as u64),
    tty_default_key_raw::new(b"\x1b[23~", Keyc::KEYC_F1 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[24~", Keyc::KEYC_F2 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[25~", Keyc::KEYC_F3 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[26~", Keyc::KEYC_F4 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[28~", Keyc::KEYC_F5 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[29~", Keyc::KEYC_F6 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[31~", Keyc::KEYC_F7 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[32~", Keyc::KEYC_F8 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[33~", Keyc::KEYC_F9 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[34~", Keyc::KEYC_F10 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[23$", Keyc::KEYC_F11 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[24$", Keyc::KEYC_F12 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[11^", Keyc::KEYC_F1 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[12^", Keyc::KEYC_F2 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[13^", Keyc::KEYC_F3 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[14^", Keyc::KEYC_F4 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[15^", Keyc::KEYC_F5 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[17^", Keyc::KEYC_F6 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[18^", Keyc::KEYC_F7 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[19^", Keyc::KEYC_F8 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[20^", Keyc::KEYC_F9 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[21^", Keyc::KEYC_F10 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[23^", Keyc::KEYC_F11 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[24^", Keyc::KEYC_F12 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[11@", Keyc::KEYC_F1 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[12@", Keyc::KEYC_F2 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[13@", Keyc::KEYC_F3 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[14@", Keyc::KEYC_F4 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[15@", Keyc::KEYC_F5 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[17@", Keyc::KEYC_F6 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[18@", Keyc::KEYC_F7 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[19@", Keyc::KEYC_F8 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[20@", Keyc::KEYC_F9 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[21@", Keyc::KEYC_F10 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[23@", Keyc::KEYC_F11 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[24@", Keyc::KEYC_F12 as u64 | KEYC_CTRL | KEYC_SHIFT),
    // Focus tracking.
    tty_default_key_raw::new(b"\x1b[I", Keyc::KEYC_FOCUS_IN as u64),
    tty_default_key_raw::new(b"\x1b[O", Keyc::KEYC_FOCUS_OUT as u64),
    // Paste keys.
    tty_default_key_raw::new(b"\x1b[200~", Keyc::KEYC_PASTE_START as u64 | KEYC_IMPLIED_META),
    tty_default_key_raw::new(b"\x1b[201~", Keyc::KEYC_PASTE_END as u64 | KEYC_IMPLIED_META),
    // Extended keys.
    tty_default_key_raw::new(b"\x1b[1;5Z", '\x09' as u64 | KEYC_CTRL | KEYC_SHIFT),
    // Theme reporting.
    tty_default_key_raw::new(b"\x1b[?997;1n", Keyc::KEYC_REPORT_DARK_THEME as u64),
    tty_default_key_raw::new(b"\x1b[?997;2n", Keyc::KEYC_REPORT_LIGHT_THEME as u64),
];

/// Default xterm keys.
struct tty_default_key_xterm {
    template: &'static [u8],
    key: KeyCode,
}
impl tty_default_key_xterm {
    const fn new(template: &'static [u8], key: Keyc) -> Self {
        Self {
            template,
            key: key as KeyCode,
        }
    }
}

static TTY_DEFAULT_XTERM_KEYS: [tty_default_key_xterm; 30] = [
    tty_default_key_xterm::new(b"\x1b[1;_P", Keyc::KEYC_F1),
    tty_default_key_xterm::new(b"\x1bO1;_P", Keyc::KEYC_F1),
    tty_default_key_xterm::new(b"\x1bO_P", Keyc::KEYC_F1),
    tty_default_key_xterm::new(b"\x1b[1;_Q", Keyc::KEYC_F2),
    tty_default_key_xterm::new(b"\x1bO1;_Q", Keyc::KEYC_F2),
    tty_default_key_xterm::new(b"\x1bO_Q", Keyc::KEYC_F2),
    tty_default_key_xterm::new(b"\x1b[1;_R", Keyc::KEYC_F3),
    tty_default_key_xterm::new(b"\x1bO1;_R", Keyc::KEYC_F3),
    tty_default_key_xterm::new(b"\x1bO_R", Keyc::KEYC_F3),
    tty_default_key_xterm::new(b"\x1b[1;_S", Keyc::KEYC_F4),
    tty_default_key_xterm::new(b"\x1bO1;_S", Keyc::KEYC_F4),
    tty_default_key_xterm::new(b"\x1bO_S", Keyc::KEYC_F4),
    tty_default_key_xterm::new(b"\x1b[15;_~", Keyc::KEYC_F5),
    tty_default_key_xterm::new(b"\x1b[17;_~", Keyc::KEYC_F6),
    tty_default_key_xterm::new(b"\x1b[18;_~", Keyc::KEYC_F7),
    tty_default_key_xterm::new(b"\x1b[19;_~", Keyc::KEYC_F8),
    tty_default_key_xterm::new(b"\x1b[20;_~", Keyc::KEYC_F9),
    tty_default_key_xterm::new(b"\x1b[21;_~", Keyc::KEYC_F10),
    tty_default_key_xterm::new(b"\x1b[23;_~", Keyc::KEYC_F11),
    tty_default_key_xterm::new(b"\x1b[24;_~", Keyc::KEYC_F12),
    tty_default_key_xterm::new(b"\x1b[1;_A", Keyc::KEYC_UP),
    tty_default_key_xterm::new(b"\x1b[1;_B", Keyc::KEYC_DOWN),
    tty_default_key_xterm::new(b"\x1b[1;_C", Keyc::KEYC_RIGHT),
    tty_default_key_xterm::new(b"\x1b[1;_D", Keyc::KEYC_LEFT),
    tty_default_key_xterm::new(b"\x1b[1;_H", Keyc::KEYC_HOME),
    tty_default_key_xterm::new(b"\x1b[1;_F", Keyc::KEYC_END),
    tty_default_key_xterm::new(b"\x1b[5;_~", Keyc::KEYC_PPAGE),
    tty_default_key_xterm::new(b"\x1b[6;_~", Keyc::KEYC_NPAGE),
    tty_default_key_xterm::new(b"\x1b[2;_~", Keyc::KEYC_IC),
    tty_default_key_xterm::new(b"\x1b[3;_~", Keyc::KEYC_DC),
];

static TTY_DEFAULT_XTERM_MODIFIERS: [KeyCode; 10] = [
    0,
    0,
    KEYC_SHIFT,
    KEYC_META | KEYC_IMPLIED_META,
    KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    KEYC_CTRL,
    KEYC_SHIFT | KEYC_CTRL,
    KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    KEYC_META | KEYC_IMPLIED_META,
];

// Default terminfo(5) keys. Any keys that have builtin modifiers (that is,
// where the key itself contains the modifiers) has the KEYC_XTERM flag set so
// a leading escape is not treated as meta (and probably removed).
struct tty_default_key_code {
    code: tty_code_code,
    key: KeyCode,
}
impl tty_default_key_code {
    const fn new(code: tty_code_code, key: KeyCode) -> Self {
        Self { code, key }
    }
}

static TTY_DEFAULT_CODE_KEYS: [tty_default_key_code; 136] = [
    // Function keys.
    tty_default_key_code::new(tty_code_code::TTYC_KF1, Keyc::KEYC_F1 as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KF2, Keyc::KEYC_F2 as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KF3, Keyc::KEYC_F3 as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KF4, Keyc::KEYC_F4 as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KF5, Keyc::KEYC_F5 as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KF6, Keyc::KEYC_F6 as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KF7, Keyc::KEYC_F7 as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KF8, Keyc::KEYC_F8 as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KF9, Keyc::KEYC_F9 as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KF10, Keyc::KEYC_F10 as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KF11, Keyc::KEYC_F11 as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KF12, Keyc::KEYC_F12 as KeyCode),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF13,
        Keyc::KEYC_F1 as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF14,
        Keyc::KEYC_F2 as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF15,
        Keyc::KEYC_F3 as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF16,
        Keyc::KEYC_F4 as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF17,
        Keyc::KEYC_F5 as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF18,
        Keyc::KEYC_F6 as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF19,
        Keyc::KEYC_F7 as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF20,
        Keyc::KEYC_F8 as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF21,
        Keyc::KEYC_F9 as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF22,
        Keyc::KEYC_F10 as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF23,
        Keyc::KEYC_F11 as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF24,
        Keyc::KEYC_F12 as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF25,
        Keyc::KEYC_F1 as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF26,
        Keyc::KEYC_F2 as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF27,
        Keyc::KEYC_F3 as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF28,
        Keyc::KEYC_F4 as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF29,
        Keyc::KEYC_F5 as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF30,
        Keyc::KEYC_F6 as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF31,
        Keyc::KEYC_F7 as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF32,
        Keyc::KEYC_F8 as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF33,
        Keyc::KEYC_F9 as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF34,
        Keyc::KEYC_F10 as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF35,
        Keyc::KEYC_F11 as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF36,
        Keyc::KEYC_F12 as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF37,
        Keyc::KEYC_F1 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF38,
        Keyc::KEYC_F2 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF39,
        Keyc::KEYC_F3 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF40,
        Keyc::KEYC_F4 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF41,
        Keyc::KEYC_F5 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF42,
        Keyc::KEYC_F6 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF43,
        Keyc::KEYC_F7 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF44,
        Keyc::KEYC_F8 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF45,
        Keyc::KEYC_F9 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF46,
        Keyc::KEYC_F10 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF47,
        Keyc::KEYC_F11 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF48,
        Keyc::KEYC_F12 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF49,
        Keyc::KEYC_F1 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF50,
        Keyc::KEYC_F2 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF51,
        Keyc::KEYC_F3 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF52,
        Keyc::KEYC_F4 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF53,
        Keyc::KEYC_F5 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF54,
        Keyc::KEYC_F6 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF55,
        Keyc::KEYC_F7 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF56,
        Keyc::KEYC_F8 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF57,
        Keyc::KEYC_F9 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF58,
        Keyc::KEYC_F10 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF59,
        Keyc::KEYC_F11 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF60,
        Keyc::KEYC_F12 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF61,
        Keyc::KEYC_F1 as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF62,
        Keyc::KEYC_F2 as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF63,
        Keyc::KEYC_F3 as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_SHIFT,
    ),
    tty_default_key_code::new(tty_code_code::TTYC_KICH1, Keyc::KEYC_IC as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KDCH1, Keyc::KEYC_DC as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KHOME, Keyc::KEYC_HOME as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KEND, Keyc::KEYC_END as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KNP, Keyc::KEYC_NPAGE as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KPP, Keyc::KEYC_PPAGE as KeyCode),
    tty_default_key_code::new(tty_code_code::TTYC_KCBT, Keyc::KEYC_BTAB as KeyCode),
    // Arrow keys from terminfo.
    tty_default_key_code::new(
        tty_code_code::TTYC_KCUU1,
        Keyc::KEYC_UP as KeyCode | KEYC_CURSOR,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KCUD1,
        Keyc::KEYC_DOWN as KeyCode | KEYC_CURSOR,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KCUB1,
        Keyc::KEYC_LEFT as KeyCode | KEYC_CURSOR,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KCUF1,
        Keyc::KEYC_RIGHT as KeyCode | KEYC_CURSOR,
    ),
    // Key and modifier capabilities.
    tty_default_key_code::new(
        tty_code_code::TTYC_KDC2,
        Keyc::KEYC_DC as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDC3,
        Keyc::KEYC_DC as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDC4,
        Keyc::KEYC_DC as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDC5,
        Keyc::KEYC_DC as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDC6,
        Keyc::KEYC_DC as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDC7,
        Keyc::KEYC_DC as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KIND,
        Keyc::KEYC_DOWN as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDN2,
        Keyc::KEYC_DOWN as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDN3,
        Keyc::KEYC_DOWN as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDN4,
        Keyc::KEYC_DOWN as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDN5,
        Keyc::KEYC_DOWN as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDN6,
        Keyc::KEYC_DOWN as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDN7,
        Keyc::KEYC_DOWN as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KEND2,
        Keyc::KEYC_END as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KEND3,
        Keyc::KEYC_END as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KEND4,
        Keyc::KEYC_END as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KEND5,
        Keyc::KEYC_END as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KEND6,
        Keyc::KEYC_END as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KEND7,
        Keyc::KEYC_END as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KHOM2,
        Keyc::KEYC_HOME as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KHOM3,
        Keyc::KEYC_HOME as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KHOM4,
        Keyc::KEYC_HOME as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KHOM5,
        Keyc::KEYC_HOME as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KHOM6,
        Keyc::KEYC_HOME as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KHOM7,
        Keyc::KEYC_HOME as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KIC2,
        Keyc::KEYC_IC as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KIC3,
        Keyc::KEYC_IC as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KIC4,
        Keyc::KEYC_IC as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KIC5,
        Keyc::KEYC_IC as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KIC6,
        Keyc::KEYC_IC as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KIC7,
        Keyc::KEYC_IC as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KLFT2,
        Keyc::KEYC_LEFT as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KLFT3,
        Keyc::KEYC_LEFT as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KLFT4,
        Keyc::KEYC_LEFT as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KLFT5,
        Keyc::KEYC_LEFT as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KLFT6,
        Keyc::KEYC_LEFT as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KLFT7,
        Keyc::KEYC_LEFT as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KNXT2,
        Keyc::KEYC_NPAGE as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KNXT3,
        Keyc::KEYC_NPAGE as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KNXT4,
        Keyc::KEYC_NPAGE as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KNXT5,
        Keyc::KEYC_NPAGE as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KNXT6,
        Keyc::KEYC_NPAGE as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KNXT7,
        Keyc::KEYC_NPAGE as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KPRV2,
        Keyc::KEYC_PPAGE as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KPRV3,
        Keyc::KEYC_PPAGE as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KPRV4,
        Keyc::KEYC_PPAGE as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KPRV5,
        Keyc::KEYC_PPAGE as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KPRV6,
        Keyc::KEYC_PPAGE as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KPRV7,
        Keyc::KEYC_PPAGE as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KRIT2,
        Keyc::KEYC_RIGHT as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KRIT3,
        Keyc::KEYC_RIGHT as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KRIT4,
        Keyc::KEYC_RIGHT as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KRIT5,
        Keyc::KEYC_RIGHT as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KRIT6,
        Keyc::KEYC_RIGHT as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KRIT7,
        Keyc::KEYC_RIGHT as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KRI,
        Keyc::KEYC_UP as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KUP2,
        Keyc::KEYC_UP as KeyCode | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KUP3,
        Keyc::KEYC_UP as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KUP4,
        Keyc::KEYC_UP as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KUP5,
        Keyc::KEYC_UP as KeyCode | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KUP6,
        Keyc::KEYC_UP as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KUP7,
        Keyc::KEYC_UP as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
];


/// What a lookup found at the start of some bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Lookup {
    /// No key starts with these bytes, or they are the start of keys
    /// and not yet one themselves.
    Nothing,
    /// The first `size` bytes are this key. `longer` says that more
    /// bytes could make another key, so a caller that can wait should.
    Key {
        key: KeyCode,
        size: usize,
        longer: bool,
    },
}

/// One byte on the way to a key.
#[derive(Debug, Default)]
struct Node {
    /// The key the bytes up to here are, if they are one.
    key: Option<KeyCode>,
    /// The bytes that can follow, each with its node.
    children: Vec<(u8, usize)>,
}

/// The keys of one terminal by the bytes it sends for them.
#[derive(Debug)]
pub struct KeyTable {
    /// Node 0 is the root, which stands for no bytes.
    nodes: Vec<Node>,
}

impl Default for KeyTable {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyTable {
    /// A table without keys.
    pub fn new() -> Self {
        Self {
            nodes: vec![Node::default()],
        }
    }

    /// The table of a terminal (`tty_keys_build`): xterm's keys with
    /// each modifier, the fixed sequences, the keys `term` has, and the
    /// user keys by number. Later entries replace earlier ones with the
    /// same bytes. User keys above `KEYC_NUSER` and empty ones are left
    /// out.
    pub fn build(term: &Term, user_keys: &[(u32, Vec<u8>)]) -> Self {
        let mut table = Self::new();

        for xterm in &TTY_DEFAULT_XTERM_KEYS {
            for (j, &modifier) in TTY_DEFAULT_XTERM_MODIFIERS.iter().enumerate().skip(2) {
                let mut copy = xterm.template.to_vec();
                if let Some(at) = copy.iter().position(|&b| b == b'_') {
                    copy[at] = b'0' + j as u8;
                }
                table.add(&copy, xterm.key | modifier);
            }
        }

        for raw in &TTY_DEFAULT_RAW_KEYS {
            table.add(raw.string, raw.key);
        }

        for code in &TTY_DEFAULT_CODE_KEYS {
            table.add(term.string(code.code), code.key);
        }

        for (number, value) in user_keys {
            if u64::from(*number) <= KEYC_NUSER {
                table.add(value, KEYC_USER + u64::from(*number));
            }
        }
        table
    }

    /// The child of `node` for `byte`.
    fn child(&self, node: usize, byte: u8) -> Option<usize> {
        self.nodes[node]
            .children
            .iter()
            .find(|(b, _)| *b == byte)
            .map(|&(_, child)| child)
    }

    /// Walks the table with `buf` (`tty_keys_find`). Returns the node
    /// where the walk ends and how many bytes led there: the node of
    /// all of `buf`, or before that a node that is a key and has
    /// nothing after it. A key that has longer keys after it is passed
    /// by when the next byte fits none of them, and then nothing is
    /// found, as in C.
    fn find(&self, buf: &[u8]) -> Option<(usize, usize)> {
        let mut node = 0;
        for (i, &byte) in buf.iter().enumerate() {
            node = self.child(node, byte)?;
            let here = &self.nodes[node];
            if i + 1 == buf.len() || (here.children.is_empty() && here.key.is_some()) {
                return Some((node, i + 1));
            }
        }
        None
    }

    /// Adds a key (`tty_keys_add`). Empty bytes are no key. Where the
    /// walk for `bytes` ends at a node, that node gets the key, also
    /// when it is a shorter key with nothing after it (C replaces that
    /// key and does not add the longer one).
    pub fn add(&mut self, bytes: &[u8], key: KeyCode) {
        if bytes.is_empty() {
            return;
        }
        if let Some((node, _)) = self.find(bytes) {
            self.nodes[node].key = Some(key);
            return;
        }
        let mut node = 0;
        for &byte in bytes {
            node = match self.child(node, byte) {
                Some(child) => child,
                None => {
                    let child = self.nodes.len();
                    self.nodes.push(Node::default());
                    self.nodes[node].children.push((byte, child));
                    child
                }
            };
        }
        self.nodes[node].key = Some(key);
    }

    /// Looks for a key at the start of `buf`.
    pub fn lookup(&self, buf: &[u8]) -> Lookup {
        match self.find(buf) {
            Some((node, size)) => match self.nodes[node].key {
                Some(key) => Lookup::Key {
                    key,
                    size,
                    longer: !self.nodes[node].children.is_empty(),
                },
                None => Lookup::Nothing,
            },
            None => Lookup::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(keys: &[(&[u8], KeyCode)]) -> KeyTable {
        let mut table = KeyTable::new();
        for (bytes, key) in keys {
            table.add(bytes, *key);
        }
        table
    }

    fn key(key: KeyCode, size: usize, longer: bool) -> Lookup {
        Lookup::Key { key, size, longer }
    }

    #[test]
    fn a_key_is_found_at_the_start_of_the_bytes() {
        let t = table(&[(b"\x1b[A", 1), (b"\x1b[B", 2)]);
        assert_eq!(t.lookup(b"\x1b[A"), key(1, 3, false));
        assert_eq!(t.lookup(b"\x1b[Bxyz"), key(2, 3, false));
        assert_eq!(t.lookup(b"\x1b[C"), Lookup::Nothing);
        assert_eq!(t.lookup(b"x"), Lookup::Nothing);
        assert_eq!(t.lookup(b""), Lookup::Nothing);
    }

    #[test]
    fn the_start_of_a_key_is_nothing_yet() {
        let t = table(&[(b"\x1b[A", 1)]);
        assert_eq!(t.lookup(b"\x1b"), Lookup::Nothing);
        assert_eq!(t.lookup(b"\x1b["), Lookup::Nothing);
    }

    #[test]
    fn a_key_with_longer_keys_after_it_says_so() {
        let t = table(&[(b"\x1b[1;5A", 2), (b"\x1b[1", 1)]);
        assert_eq!(t.lookup(b"\x1b[1"), key(1, 3, true));
        assert_eq!(t.lookup(b"\x1b[1;5A"), key(2, 6, false));
        // The walk went past the shorter key and the next byte fits no
        // longer one: nothing, not the shorter key.
        assert_eq!(t.lookup(b"\x1b[1x"), Lookup::Nothing);
        // All of the bytes end between the two keys.
        assert_eq!(t.lookup(b"\x1b[1;"), Lookup::Nothing);
    }

    #[test]
    fn the_same_bytes_again_replace_the_key() {
        let t = table(&[(b"ab", 1), (b"ab", 2)]);
        assert_eq!(t.lookup(b"ab"), key(2, 2, false));
    }

    /// C's `tty_keys_add` looks the new bytes up first, and the lookup
    /// stops at a key with nothing after it.
    #[test]
    fn a_longer_key_after_a_key_at_the_end_replaces_it() {
        let t = table(&[(b"ab", 1), (b"abcd", 2)]);
        assert_eq!(t.lookup(b"ab"), key(2, 2, false));
        assert_eq!(t.lookup(b"abcd"), key(2, 2, false));
        // The other order adds both.
        let t = table(&[(b"abcd", 2), (b"ab", 1)]);
        assert_eq!(t.lookup(b"ab"), key(1, 2, true));
        assert_eq!(t.lookup(b"abcd"), key(2, 4, false));
    }

    #[test]
    fn empty_bytes_are_no_key() {
        let t = table(&[(b"", 1)]);
        assert_eq!(t.lookup(b""), Lookup::Nothing);
        assert_eq!(t.lookup(b"a"), Lookup::Nothing);
    }

    fn xterm() -> Term {
        Term::from_caps(
            b"xterm",
            &[b"kcuu1=\x1bOA", b"kcub1=\x1bOD", b"kf1=\x1bOP", b"kdch1=\x1b[3~", b"kLFT5=\x1b[1;5D"],
        )
    }

    #[test]
    fn a_terminals_table_has_its_keys_and_the_fixed_ones() {
        let t = KeyTable::build(&xterm(), &[]);
        assert_eq!(t.lookup(b"\x1bOA"), key(Keyc::KEYC_UP as KeyCode | KEYC_CURSOR, 3, false));
        assert_eq!(t.lookup(b"\x1b[3~"), key(Keyc::KEYC_DC as KeyCode, 4, false));
        assert_eq!(
            t.lookup(b"\x1b[1;5D"),
            key(Keyc::KEYC_LEFT as KeyCode | KEYC_CTRL, 6, false)
        );
        // The paste markers have meta by themselves, so an escape
        // before one stays a key of its own.
        assert_eq!(
            t.lookup(b"\x1b[200~"),
            key(Keyc::KEYC_PASTE_START as KeyCode | KEYC_IMPLIED_META, 6, false)
        );
        // xterm's keys with a modifier, whatever the description says.
        assert_eq!(
            t.lookup(b"\x1b[1;2P"),
            key(Keyc::KEYC_F1 as KeyCode | KEYC_SHIFT, 6, false)
        );
        assert_eq!(
            t.lookup(b"\x1b[1;3P"),
            key(Keyc::KEYC_F1 as KeyCode | KEYC_META | KEYC_IMPLIED_META, 6, false)
        );
        // A key the terminal does not have.
        assert_eq!(t.lookup(b"\x1b[99~"), Lookup::Nothing);
    }

    #[test]
    fn user_keys_are_keys_by_their_number() {
        let user = [
            (0, b"\x1b[5;30012~".to_vec()),
            (7, b"\x1bXY".to_vec()),
            (1001, b"\x1bXZ".to_vec()),
            (2, Vec::new()),
        ];
        let t = KeyTable::build(&xterm(), &user);
        assert_eq!(t.lookup(b"\x1b[5;30012~"), key(KEYC_USER, 10, false));
        assert_eq!(t.lookup(b"\x1bXY"), key(KEYC_USER + 7, 3, false));
        assert_eq!(t.lookup(b"\x1bXZ"), Lookup::Nothing);
    }
}
