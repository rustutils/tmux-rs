//! The keys a terminal can send, as a table from bytes to key codes.
//!
//! This is the key tree of tty-keys.c: the table is built from xterm's
//! keys with modifiers, a list of fixed sequences, the keys of the
//! terminal's description and the `user-keys` option, and looked up
//! with the bytes that wait in a terminal's input.

#![forbid(unsafe_code)]

use crate::tty_term_::desc::Term;
use crate::{
    KEYC_CTRL, KEYC_CURSOR, KEYC_IMPLIED_META, KEYC_KEYPAD, KEYC_META, KEYC_NUSER, KEYC_SHIFT, KEYC_USER, key_code,
    keyc, tty_code_code,
};

/// Default raw keys.
struct tty_default_key_raw {
    string: &'static [u8],
    key: key_code,
}
impl tty_default_key_raw {
    const fn new(string: &'static [u8], key: key_code) -> Self {
        Self { string, key }
    }
}

static TTY_DEFAULT_RAW_KEYS: [tty_default_key_raw; 102] = [
    // Application escape.
    tty_default_key_raw::new(b"\x1bO[", '\x1b' as u64),
    // Numeric keypad. Just use the vt100 escape sequences here and always
    // put the terminal into keypad_xmit mode. Translation of numbers
    // mode/applications mode is done in input-keys.c.
    tty_default_key_raw::new(b"\x1bOo", keyc::KEYC_KP_SLASH as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOj", keyc::KEYC_KP_STAR as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOm", keyc::KEYC_KP_MINUS as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOw", keyc::KEYC_KP_SEVEN as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOx", keyc::KEYC_KP_EIGHT as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOy", keyc::KEYC_KP_NINE as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOk", keyc::KEYC_KP_PLUS as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOt", keyc::KEYC_KP_FOUR as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOu", keyc::KEYC_KP_FIVE as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOv", keyc::KEYC_KP_SIX as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOq", keyc::KEYC_KP_ONE as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOr", keyc::KEYC_KP_TWO as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOs", keyc::KEYC_KP_THREE as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOM", keyc::KEYC_KP_ENTER as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOp", keyc::KEYC_KP_ZERO as u64 | KEYC_KEYPAD),
    tty_default_key_raw::new(b"\x1bOn", keyc::KEYC_KP_PERIOD as u64 | KEYC_KEYPAD),
    // Arrow keys.
    tty_default_key_raw::new(b"\x1bOA", keyc::KEYC_UP as u64 | KEYC_CURSOR),
    tty_default_key_raw::new(b"\x1bOB", keyc::KEYC_DOWN as u64 | KEYC_CURSOR),
    tty_default_key_raw::new(b"\x1bOC", keyc::KEYC_RIGHT as u64 | KEYC_CURSOR),
    tty_default_key_raw::new(b"\x1bOD", keyc::KEYC_LEFT as u64 | KEYC_CURSOR),
    tty_default_key_raw::new(b"\x1b[A", keyc::KEYC_UP as u64 | KEYC_CURSOR),
    tty_default_key_raw::new(b"\x1b[B", keyc::KEYC_DOWN as u64 | KEYC_CURSOR),
    tty_default_key_raw::new(b"\x1b[C", keyc::KEYC_RIGHT as u64 | KEYC_CURSOR),
    tty_default_key_raw::new(b"\x1b[D", keyc::KEYC_LEFT as u64 | KEYC_CURSOR),
    // Meta arrow keys. These do not get the IMPLIED_META flag so they
    // don't match the xterm-style meta keys in the output tree - Escape+Up
    // should stay as Escape+Up and not become M-Up.
    tty_default_key_raw::new(
        b"\x1b\x1bOA",
        keyc::KEYC_UP as u64 | KEYC_CURSOR | KEYC_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1bOB",
        keyc::KEYC_DOWN as u64 | KEYC_CURSOR | KEYC_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1bOC",
        keyc::KEYC_RIGHT as u64 | KEYC_CURSOR | KEYC_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1bOD",
        keyc::KEYC_LEFT as u64 | KEYC_CURSOR | KEYC_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1b[A",
        keyc::KEYC_UP as u64 | KEYC_CURSOR | KEYC_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1b[B",
        keyc::KEYC_DOWN as u64 | KEYC_CURSOR | KEYC_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1b[C",
        keyc::KEYC_RIGHT as u64 | KEYC_CURSOR | KEYC_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1b[D",
        keyc::KEYC_LEFT as u64 | KEYC_CURSOR | KEYC_META,
    ),
    // Other xterm keys.
    tty_default_key_raw::new(b"\x1bOH", keyc::KEYC_HOME as u64),
    tty_default_key_raw::new(b"\x1bOF", keyc::KEYC_END as u64),
    tty_default_key_raw::new(
        b"\x1b\x1bOH",
        keyc::KEYC_HOME as u64 | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1bOF",
        keyc::KEYC_END as u64 | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_raw::new(b"\x1b[H", keyc::KEYC_HOME as u64),
    tty_default_key_raw::new(b"\x1b[F", keyc::KEYC_END as u64),
    tty_default_key_raw::new(
        b"\x1b\x1b[H",
        keyc::KEYC_HOME as u64 | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_raw::new(
        b"\x1b\x1b[F",
        keyc::KEYC_END as u64 | KEYC_META | KEYC_IMPLIED_META,
    ),
    // rxvt arrow keys.
    tty_default_key_raw::new(b"\x1bOa", keyc::KEYC_UP as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1bOb", keyc::KEYC_DOWN as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1bOc", keyc::KEYC_RIGHT as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1bOd", keyc::KEYC_LEFT as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[a", keyc::KEYC_UP as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[b", keyc::KEYC_DOWN as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[c", keyc::KEYC_RIGHT as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[d", keyc::KEYC_LEFT as u64 | KEYC_SHIFT),
    // rxvt function keys.
    tty_default_key_raw::new(b"\x1b[11~", keyc::KEYC_F1 as u64),
    tty_default_key_raw::new(b"\x1b[12~", keyc::KEYC_F2 as u64),
    tty_default_key_raw::new(b"\x1b[13~", keyc::KEYC_F3 as u64),
    tty_default_key_raw::new(b"\x1b[14~", keyc::KEYC_F4 as u64),
    tty_default_key_raw::new(b"\x1b[15~", keyc::KEYC_F5 as u64),
    tty_default_key_raw::new(b"\x1b[17~", keyc::KEYC_F6 as u64),
    tty_default_key_raw::new(b"\x1b[18~", keyc::KEYC_F7 as u64),
    tty_default_key_raw::new(b"\x1b[19~", keyc::KEYC_F8 as u64),
    tty_default_key_raw::new(b"\x1b[20~", keyc::KEYC_F9 as u64),
    tty_default_key_raw::new(b"\x1b[21~", keyc::KEYC_F10 as u64),
    tty_default_key_raw::new(b"\x1b[23~", keyc::KEYC_F1 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[24~", keyc::KEYC_F2 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[25~", keyc::KEYC_F3 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[26~", keyc::KEYC_F4 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[28~", keyc::KEYC_F5 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[29~", keyc::KEYC_F6 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[31~", keyc::KEYC_F7 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[32~", keyc::KEYC_F8 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[33~", keyc::KEYC_F9 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[34~", keyc::KEYC_F10 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[23$", keyc::KEYC_F11 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[24$", keyc::KEYC_F12 as u64 | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[11^", keyc::KEYC_F1 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[12^", keyc::KEYC_F2 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[13^", keyc::KEYC_F3 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[14^", keyc::KEYC_F4 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[15^", keyc::KEYC_F5 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[17^", keyc::KEYC_F6 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[18^", keyc::KEYC_F7 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[19^", keyc::KEYC_F8 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[20^", keyc::KEYC_F9 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[21^", keyc::KEYC_F10 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[23^", keyc::KEYC_F11 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[24^", keyc::KEYC_F12 as u64 | KEYC_CTRL),
    tty_default_key_raw::new(b"\x1b[11@", keyc::KEYC_F1 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[12@", keyc::KEYC_F2 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[13@", keyc::KEYC_F3 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[14@", keyc::KEYC_F4 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[15@", keyc::KEYC_F5 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[17@", keyc::KEYC_F6 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[18@", keyc::KEYC_F7 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[19@", keyc::KEYC_F8 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[20@", keyc::KEYC_F9 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[21@", keyc::KEYC_F10 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[23@", keyc::KEYC_F11 as u64 | KEYC_CTRL | KEYC_SHIFT),
    tty_default_key_raw::new(b"\x1b[24@", keyc::KEYC_F12 as u64 | KEYC_CTRL | KEYC_SHIFT),
    // Focus tracking.
    tty_default_key_raw::new(b"\x1b[I", keyc::KEYC_FOCUS_IN as u64),
    tty_default_key_raw::new(b"\x1b[O", keyc::KEYC_FOCUS_OUT as u64),
    // Paste keys.
    tty_default_key_raw::new(b"\x1b[200~", keyc::KEYC_PASTE_START as u64 | KEYC_IMPLIED_META),
    tty_default_key_raw::new(b"\x1b[201~", keyc::KEYC_PASTE_END as u64 | KEYC_IMPLIED_META),
    // Extended keys.
    tty_default_key_raw::new(b"\x1b[1;5Z", '\x09' as u64 | KEYC_CTRL | KEYC_SHIFT),
    // Theme reporting.
    tty_default_key_raw::new(b"\x1b[?997;1n", keyc::KEYC_REPORT_DARK_THEME as u64),
    tty_default_key_raw::new(b"\x1b[?997;2n", keyc::KEYC_REPORT_LIGHT_THEME as u64),
];

/// Default xterm keys.
struct tty_default_key_xterm {
    template: &'static [u8],
    key: key_code,
}
impl tty_default_key_xterm {
    const fn new(template: &'static [u8], key: keyc) -> Self {
        Self {
            template,
            key: key as key_code,
        }
    }
}

static TTY_DEFAULT_XTERM_KEYS: [tty_default_key_xterm; 30] = [
    tty_default_key_xterm::new(b"\x1b[1;_P", keyc::KEYC_F1),
    tty_default_key_xterm::new(b"\x1bO1;_P", keyc::KEYC_F1),
    tty_default_key_xterm::new(b"\x1bO_P", keyc::KEYC_F1),
    tty_default_key_xterm::new(b"\x1b[1;_Q", keyc::KEYC_F2),
    tty_default_key_xterm::new(b"\x1bO1;_Q", keyc::KEYC_F2),
    tty_default_key_xterm::new(b"\x1bO_Q", keyc::KEYC_F2),
    tty_default_key_xterm::new(b"\x1b[1;_R", keyc::KEYC_F3),
    tty_default_key_xterm::new(b"\x1bO1;_R", keyc::KEYC_F3),
    tty_default_key_xterm::new(b"\x1bO_R", keyc::KEYC_F3),
    tty_default_key_xterm::new(b"\x1b[1;_S", keyc::KEYC_F4),
    tty_default_key_xterm::new(b"\x1bO1;_S", keyc::KEYC_F4),
    tty_default_key_xterm::new(b"\x1bO_S", keyc::KEYC_F4),
    tty_default_key_xterm::new(b"\x1b[15;_~", keyc::KEYC_F5),
    tty_default_key_xterm::new(b"\x1b[17;_~", keyc::KEYC_F6),
    tty_default_key_xterm::new(b"\x1b[18;_~", keyc::KEYC_F7),
    tty_default_key_xterm::new(b"\x1b[19;_~", keyc::KEYC_F8),
    tty_default_key_xterm::new(b"\x1b[20;_~", keyc::KEYC_F9),
    tty_default_key_xterm::new(b"\x1b[21;_~", keyc::KEYC_F10),
    tty_default_key_xterm::new(b"\x1b[23;_~", keyc::KEYC_F11),
    tty_default_key_xterm::new(b"\x1b[24;_~", keyc::KEYC_F12),
    tty_default_key_xterm::new(b"\x1b[1;_A", keyc::KEYC_UP),
    tty_default_key_xterm::new(b"\x1b[1;_B", keyc::KEYC_DOWN),
    tty_default_key_xterm::new(b"\x1b[1;_C", keyc::KEYC_RIGHT),
    tty_default_key_xterm::new(b"\x1b[1;_D", keyc::KEYC_LEFT),
    tty_default_key_xterm::new(b"\x1b[1;_H", keyc::KEYC_HOME),
    tty_default_key_xterm::new(b"\x1b[1;_F", keyc::KEYC_END),
    tty_default_key_xterm::new(b"\x1b[5;_~", keyc::KEYC_PPAGE),
    tty_default_key_xterm::new(b"\x1b[6;_~", keyc::KEYC_NPAGE),
    tty_default_key_xterm::new(b"\x1b[2;_~", keyc::KEYC_IC),
    tty_default_key_xterm::new(b"\x1b[3;_~", keyc::KEYC_DC),
];

static TTY_DEFAULT_XTERM_MODIFIERS: [key_code; 10] = [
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
    key: key_code,
}
impl tty_default_key_code {
    const fn new(code: tty_code_code, key: key_code) -> Self {
        Self { code, key }
    }
}

static TTY_DEFAULT_CODE_KEYS: [tty_default_key_code; 136] = [
    // Function keys.
    tty_default_key_code::new(tty_code_code::TTYC_KF1, keyc::KEYC_F1 as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KF2, keyc::KEYC_F2 as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KF3, keyc::KEYC_F3 as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KF4, keyc::KEYC_F4 as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KF5, keyc::KEYC_F5 as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KF6, keyc::KEYC_F6 as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KF7, keyc::KEYC_F7 as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KF8, keyc::KEYC_F8 as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KF9, keyc::KEYC_F9 as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KF10, keyc::KEYC_F10 as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KF11, keyc::KEYC_F11 as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KF12, keyc::KEYC_F12 as key_code),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF13,
        keyc::KEYC_F1 as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF14,
        keyc::KEYC_F2 as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF15,
        keyc::KEYC_F3 as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF16,
        keyc::KEYC_F4 as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF17,
        keyc::KEYC_F5 as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF18,
        keyc::KEYC_F6 as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF19,
        keyc::KEYC_F7 as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF20,
        keyc::KEYC_F8 as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF21,
        keyc::KEYC_F9 as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF22,
        keyc::KEYC_F10 as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF23,
        keyc::KEYC_F11 as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF24,
        keyc::KEYC_F12 as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF25,
        keyc::KEYC_F1 as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF26,
        keyc::KEYC_F2 as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF27,
        keyc::KEYC_F3 as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF28,
        keyc::KEYC_F4 as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF29,
        keyc::KEYC_F5 as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF30,
        keyc::KEYC_F6 as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF31,
        keyc::KEYC_F7 as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF32,
        keyc::KEYC_F8 as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF33,
        keyc::KEYC_F9 as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF34,
        keyc::KEYC_F10 as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF35,
        keyc::KEYC_F11 as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF36,
        keyc::KEYC_F12 as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF37,
        keyc::KEYC_F1 as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF38,
        keyc::KEYC_F2 as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF39,
        keyc::KEYC_F3 as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF40,
        keyc::KEYC_F4 as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF41,
        keyc::KEYC_F5 as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF42,
        keyc::KEYC_F6 as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF43,
        keyc::KEYC_F7 as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF44,
        keyc::KEYC_F8 as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF45,
        keyc::KEYC_F9 as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF46,
        keyc::KEYC_F10 as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF47,
        keyc::KEYC_F11 as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF48,
        keyc::KEYC_F12 as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF49,
        keyc::KEYC_F1 as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF50,
        keyc::KEYC_F2 as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF51,
        keyc::KEYC_F3 as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF52,
        keyc::KEYC_F4 as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF53,
        keyc::KEYC_F5 as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF54,
        keyc::KEYC_F6 as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF55,
        keyc::KEYC_F7 as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF56,
        keyc::KEYC_F8 as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF57,
        keyc::KEYC_F9 as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF58,
        keyc::KEYC_F10 as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF59,
        keyc::KEYC_F11 as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF60,
        keyc::KEYC_F12 as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF61,
        keyc::KEYC_F1 as key_code | KEYC_META | KEYC_IMPLIED_META | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF62,
        keyc::KEYC_F2 as key_code | KEYC_META | KEYC_IMPLIED_META | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KF63,
        keyc::KEYC_F3 as key_code | KEYC_META | KEYC_IMPLIED_META | KEYC_SHIFT,
    ),
    tty_default_key_code::new(tty_code_code::TTYC_KICH1, keyc::KEYC_IC as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KDCH1, keyc::KEYC_DC as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KHOME, keyc::KEYC_HOME as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KEND, keyc::KEYC_END as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KNP, keyc::KEYC_NPAGE as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KPP, keyc::KEYC_PPAGE as key_code),
    tty_default_key_code::new(tty_code_code::TTYC_KCBT, keyc::KEYC_BTAB as key_code),
    // Arrow keys from terminfo.
    tty_default_key_code::new(
        tty_code_code::TTYC_KCUU1,
        keyc::KEYC_UP as key_code | KEYC_CURSOR,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KCUD1,
        keyc::KEYC_DOWN as key_code | KEYC_CURSOR,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KCUB1,
        keyc::KEYC_LEFT as key_code | KEYC_CURSOR,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KCUF1,
        keyc::KEYC_RIGHT as key_code | KEYC_CURSOR,
    ),
    // Key and modifier capabilities.
    tty_default_key_code::new(
        tty_code_code::TTYC_KDC2,
        keyc::KEYC_DC as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDC3,
        keyc::KEYC_DC as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDC4,
        keyc::KEYC_DC as key_code | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDC5,
        keyc::KEYC_DC as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDC6,
        keyc::KEYC_DC as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDC7,
        keyc::KEYC_DC as key_code | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KIND,
        keyc::KEYC_DOWN as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDN2,
        keyc::KEYC_DOWN as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDN3,
        keyc::KEYC_DOWN as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDN4,
        keyc::KEYC_DOWN as key_code | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDN5,
        keyc::KEYC_DOWN as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDN6,
        keyc::KEYC_DOWN as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KDN7,
        keyc::KEYC_DOWN as key_code | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KEND2,
        keyc::KEYC_END as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KEND3,
        keyc::KEYC_END as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KEND4,
        keyc::KEYC_END as key_code | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KEND5,
        keyc::KEYC_END as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KEND6,
        keyc::KEYC_END as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KEND7,
        keyc::KEYC_END as key_code | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KHOM2,
        keyc::KEYC_HOME as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KHOM3,
        keyc::KEYC_HOME as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KHOM4,
        keyc::KEYC_HOME as key_code | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KHOM5,
        keyc::KEYC_HOME as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KHOM6,
        keyc::KEYC_HOME as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KHOM7,
        keyc::KEYC_HOME as key_code | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KIC2,
        keyc::KEYC_IC as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KIC3,
        keyc::KEYC_IC as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KIC4,
        keyc::KEYC_IC as key_code | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KIC5,
        keyc::KEYC_IC as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KIC6,
        keyc::KEYC_IC as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KIC7,
        keyc::KEYC_IC as key_code | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KLFT2,
        keyc::KEYC_LEFT as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KLFT3,
        keyc::KEYC_LEFT as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KLFT4,
        keyc::KEYC_LEFT as key_code | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KLFT5,
        keyc::KEYC_LEFT as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KLFT6,
        keyc::KEYC_LEFT as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KLFT7,
        keyc::KEYC_LEFT as key_code | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KNXT2,
        keyc::KEYC_NPAGE as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KNXT3,
        keyc::KEYC_NPAGE as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KNXT4,
        keyc::KEYC_NPAGE as key_code | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KNXT5,
        keyc::KEYC_NPAGE as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KNXT6,
        keyc::KEYC_NPAGE as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KNXT7,
        keyc::KEYC_NPAGE as key_code | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KPRV2,
        keyc::KEYC_PPAGE as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KPRV3,
        keyc::KEYC_PPAGE as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KPRV4,
        keyc::KEYC_PPAGE as key_code | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KPRV5,
        keyc::KEYC_PPAGE as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KPRV6,
        keyc::KEYC_PPAGE as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KPRV7,
        keyc::KEYC_PPAGE as key_code | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KRIT2,
        keyc::KEYC_RIGHT as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KRIT3,
        keyc::KEYC_RIGHT as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KRIT4,
        keyc::KEYC_RIGHT as key_code | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KRIT5,
        keyc::KEYC_RIGHT as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KRIT6,
        keyc::KEYC_RIGHT as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KRIT7,
        keyc::KEYC_RIGHT as key_code | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KRI,
        keyc::KEYC_UP as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KUP2,
        keyc::KEYC_UP as key_code | KEYC_SHIFT,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KUP3,
        keyc::KEYC_UP as key_code | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KUP4,
        keyc::KEYC_UP as key_code | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KUP5,
        keyc::KEYC_UP as key_code | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KUP6,
        keyc::KEYC_UP as key_code | KEYC_SHIFT | KEYC_CTRL,
    ),
    tty_default_key_code::new(
        tty_code_code::TTYC_KUP7,
        keyc::KEYC_UP as key_code | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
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
        key: key_code,
        size: usize,
        longer: bool,
    },
}

/// One byte on the way to a key.
#[derive(Debug, Default)]
struct Node {
    /// The key the bytes up to here are, if they are one.
    key: Option<key_code>,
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
    pub fn add(&mut self, bytes: &[u8], key: key_code) {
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

    fn table(keys: &[(&[u8], key_code)]) -> KeyTable {
        let mut table = KeyTable::new();
        for (bytes, key) in keys {
            table.add(bytes, *key);
        }
        table
    }

    fn key(key: key_code, size: usize, longer: bool) -> Lookup {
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
        assert_eq!(t.lookup(b"\x1bOA"), key(keyc::KEYC_UP as key_code | KEYC_CURSOR, 3, false));
        assert_eq!(t.lookup(b"\x1b[3~"), key(keyc::KEYC_DC as key_code, 4, false));
        assert_eq!(
            t.lookup(b"\x1b[1;5D"),
            key(keyc::KEYC_LEFT as key_code | KEYC_CTRL, 6, false)
        );
        // The paste markers have meta by themselves, so an escape
        // before one stays a key of its own.
        assert_eq!(
            t.lookup(b"\x1b[200~"),
            key(keyc::KEYC_PASTE_START as key_code | KEYC_IMPLIED_META, 6, false)
        );
        // xterm's keys with a modifier, whatever the description says.
        assert_eq!(
            t.lookup(b"\x1b[1;2P"),
            key(keyc::KEYC_F1 as key_code | KEYC_SHIFT, 6, false)
        );
        assert_eq!(
            t.lookup(b"\x1b[1;3P"),
            key(keyc::KEYC_F1 as key_code | KEYC_META | KEYC_IMPLIED_META, 6, false)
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
