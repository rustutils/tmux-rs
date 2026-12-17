//! The keys a terminal can send, as a table from bytes to key codes.
//!
//! This is the key tree of tty-keys.c: the table is built from xterm's
//! keys with modifiers, a list of fixed sequences, the keys of the
//! terminal's description and the `user-keys` option, and looked up
//! with the bytes that wait in a terminal's input.

#![forbid(unsafe_code)]

use crate::keys::codes::{
    KEYC_CTRL, KEYC_CURSOR, KEYC_IMPLIED_META, KEYC_KEYPAD, KEYC_META, KEYC_NUSER, KEYC_SHIFT,
    KEYC_USER, KeyCode, Keyc,
};
use crate::tty::term::TtyCodeCode;
use crate::tty::term::desc::Term;

/// Default raw keys.
struct TtyDefaultKeyRaw {
    string: &'static [u8],
    key: KeyCode,
}
impl TtyDefaultKeyRaw {
    const fn new(string: &'static [u8], key: KeyCode) -> Self {
        Self { string, key }
    }
}

static TTY_DEFAULT_RAW_KEYS: [TtyDefaultKeyRaw; 102] = [
    // Application escape.
    TtyDefaultKeyRaw::new(b"\x1bO[", '\x1b' as u64),
    // Numeric keypad. Just use the vt100 escape sequences here and always
    // put the terminal into keypad_xmit mode. Translation of numbers
    // mode/applications mode is done in input-keys.c.
    TtyDefaultKeyRaw::new(b"\x1bOo", Keyc::KpSlash as u64 | KEYC_KEYPAD),
    TtyDefaultKeyRaw::new(b"\x1bOj", Keyc::KpStar as u64 | KEYC_KEYPAD),
    TtyDefaultKeyRaw::new(b"\x1bOm", Keyc::KpMinus as u64 | KEYC_KEYPAD),
    TtyDefaultKeyRaw::new(b"\x1bOw", Keyc::KpSeven as u64 | KEYC_KEYPAD),
    TtyDefaultKeyRaw::new(b"\x1bOx", Keyc::KpEight as u64 | KEYC_KEYPAD),
    TtyDefaultKeyRaw::new(b"\x1bOy", Keyc::KpNine as u64 | KEYC_KEYPAD),
    TtyDefaultKeyRaw::new(b"\x1bOk", Keyc::KpPlus as u64 | KEYC_KEYPAD),
    TtyDefaultKeyRaw::new(b"\x1bOt", Keyc::KpFour as u64 | KEYC_KEYPAD),
    TtyDefaultKeyRaw::new(b"\x1bOu", Keyc::KpFive as u64 | KEYC_KEYPAD),
    TtyDefaultKeyRaw::new(b"\x1bOv", Keyc::KpSix as u64 | KEYC_KEYPAD),
    TtyDefaultKeyRaw::new(b"\x1bOq", Keyc::KpOne as u64 | KEYC_KEYPAD),
    TtyDefaultKeyRaw::new(b"\x1bOr", Keyc::KpTwo as u64 | KEYC_KEYPAD),
    TtyDefaultKeyRaw::new(b"\x1bOs", Keyc::KpThree as u64 | KEYC_KEYPAD),
    TtyDefaultKeyRaw::new(b"\x1bOM", Keyc::KpEnter as u64 | KEYC_KEYPAD),
    TtyDefaultKeyRaw::new(b"\x1bOp", Keyc::KpZero as u64 | KEYC_KEYPAD),
    TtyDefaultKeyRaw::new(b"\x1bOn", Keyc::KpPeriod as u64 | KEYC_KEYPAD),
    // Arrow keys.
    TtyDefaultKeyRaw::new(b"\x1bOA", Keyc::Up as u64 | KEYC_CURSOR),
    TtyDefaultKeyRaw::new(b"\x1bOB", Keyc::Down as u64 | KEYC_CURSOR),
    TtyDefaultKeyRaw::new(b"\x1bOC", Keyc::Right as u64 | KEYC_CURSOR),
    TtyDefaultKeyRaw::new(b"\x1bOD", Keyc::Left as u64 | KEYC_CURSOR),
    TtyDefaultKeyRaw::new(b"\x1b[A", Keyc::Up as u64 | KEYC_CURSOR),
    TtyDefaultKeyRaw::new(b"\x1b[B", Keyc::Down as u64 | KEYC_CURSOR),
    TtyDefaultKeyRaw::new(b"\x1b[C", Keyc::Right as u64 | KEYC_CURSOR),
    TtyDefaultKeyRaw::new(b"\x1b[D", Keyc::Left as u64 | KEYC_CURSOR),
    // Meta arrow keys. These do not get the IMPLIED_META flag so they
    // don't match the xterm-style meta keys in the output tree - Escape+Up
    // should stay as Escape+Up and not become M-Up.
    TtyDefaultKeyRaw::new(
        b"\x1b\x1bOA",
        Keyc::Up as u64 | KEYC_CURSOR | KEYC_META,
    ),
    TtyDefaultKeyRaw::new(
        b"\x1b\x1bOB",
        Keyc::Down as u64 | KEYC_CURSOR | KEYC_META,
    ),
    TtyDefaultKeyRaw::new(
        b"\x1b\x1bOC",
        Keyc::Right as u64 | KEYC_CURSOR | KEYC_META,
    ),
    TtyDefaultKeyRaw::new(
        b"\x1b\x1bOD",
        Keyc::Left as u64 | KEYC_CURSOR | KEYC_META,
    ),
    TtyDefaultKeyRaw::new(
        b"\x1b\x1b[A",
        Keyc::Up as u64 | KEYC_CURSOR | KEYC_META,
    ),
    TtyDefaultKeyRaw::new(
        b"\x1b\x1b[B",
        Keyc::Down as u64 | KEYC_CURSOR | KEYC_META,
    ),
    TtyDefaultKeyRaw::new(
        b"\x1b\x1b[C",
        Keyc::Right as u64 | KEYC_CURSOR | KEYC_META,
    ),
    TtyDefaultKeyRaw::new(
        b"\x1b\x1b[D",
        Keyc::Left as u64 | KEYC_CURSOR | KEYC_META,
    ),
    // Other xterm keys.
    TtyDefaultKeyRaw::new(b"\x1bOH", Keyc::Home as u64),
    TtyDefaultKeyRaw::new(b"\x1bOF", Keyc::End as u64),
    TtyDefaultKeyRaw::new(
        b"\x1b\x1bOH",
        Keyc::Home as u64 | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyRaw::new(
        b"\x1b\x1bOF",
        Keyc::End as u64 | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyRaw::new(b"\x1b[H", Keyc::Home as u64),
    TtyDefaultKeyRaw::new(b"\x1b[F", Keyc::End as u64),
    TtyDefaultKeyRaw::new(
        b"\x1b\x1b[H",
        Keyc::Home as u64 | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyRaw::new(
        b"\x1b\x1b[F",
        Keyc::End as u64 | KEYC_META | KEYC_IMPLIED_META,
    ),
    // rxvt arrow keys.
    TtyDefaultKeyRaw::new(b"\x1bOa", Keyc::Up as u64 | KEYC_CTRL),
    TtyDefaultKeyRaw::new(b"\x1bOb", Keyc::Down as u64 | KEYC_CTRL),
    TtyDefaultKeyRaw::new(b"\x1bOc", Keyc::Right as u64 | KEYC_CTRL),
    TtyDefaultKeyRaw::new(b"\x1bOd", Keyc::Left as u64 | KEYC_CTRL),
    TtyDefaultKeyRaw::new(b"\x1b[a", Keyc::Up as u64 | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[b", Keyc::Down as u64 | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[c", Keyc::Right as u64 | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[d", Keyc::Left as u64 | KEYC_SHIFT),
    // rxvt function keys.
    TtyDefaultKeyRaw::new(b"\x1b[11~", Keyc::F1 as u64),
    TtyDefaultKeyRaw::new(b"\x1b[12~", Keyc::F2 as u64),
    TtyDefaultKeyRaw::new(b"\x1b[13~", Keyc::F3 as u64),
    TtyDefaultKeyRaw::new(b"\x1b[14~", Keyc::F4 as u64),
    TtyDefaultKeyRaw::new(b"\x1b[15~", Keyc::F5 as u64),
    TtyDefaultKeyRaw::new(b"\x1b[17~", Keyc::F6 as u64),
    TtyDefaultKeyRaw::new(b"\x1b[18~", Keyc::F7 as u64),
    TtyDefaultKeyRaw::new(b"\x1b[19~", Keyc::F8 as u64),
    TtyDefaultKeyRaw::new(b"\x1b[20~", Keyc::F9 as u64),
    TtyDefaultKeyRaw::new(b"\x1b[21~", Keyc::F10 as u64),
    TtyDefaultKeyRaw::new(b"\x1b[23~", Keyc::F1 as u64 | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[24~", Keyc::F2 as u64 | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[25~", Keyc::F3 as u64 | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[26~", Keyc::F4 as u64 | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[28~", Keyc::F5 as u64 | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[29~", Keyc::F6 as u64 | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[31~", Keyc::F7 as u64 | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[32~", Keyc::F8 as u64 | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[33~", Keyc::F9 as u64 | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[34~", Keyc::F10 as u64 | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[23$", Keyc::F11 as u64 | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[24$", Keyc::F12 as u64 | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[11^", Keyc::F1 as u64 | KEYC_CTRL),
    TtyDefaultKeyRaw::new(b"\x1b[12^", Keyc::F2 as u64 | KEYC_CTRL),
    TtyDefaultKeyRaw::new(b"\x1b[13^", Keyc::F3 as u64 | KEYC_CTRL),
    TtyDefaultKeyRaw::new(b"\x1b[14^", Keyc::F4 as u64 | KEYC_CTRL),
    TtyDefaultKeyRaw::new(b"\x1b[15^", Keyc::F5 as u64 | KEYC_CTRL),
    TtyDefaultKeyRaw::new(b"\x1b[17^", Keyc::F6 as u64 | KEYC_CTRL),
    TtyDefaultKeyRaw::new(b"\x1b[18^", Keyc::F7 as u64 | KEYC_CTRL),
    TtyDefaultKeyRaw::new(b"\x1b[19^", Keyc::F8 as u64 | KEYC_CTRL),
    TtyDefaultKeyRaw::new(b"\x1b[20^", Keyc::F9 as u64 | KEYC_CTRL),
    TtyDefaultKeyRaw::new(b"\x1b[21^", Keyc::F10 as u64 | KEYC_CTRL),
    TtyDefaultKeyRaw::new(b"\x1b[23^", Keyc::F11 as u64 | KEYC_CTRL),
    TtyDefaultKeyRaw::new(b"\x1b[24^", Keyc::F12 as u64 | KEYC_CTRL),
    TtyDefaultKeyRaw::new(b"\x1b[11@", Keyc::F1 as u64 | KEYC_CTRL | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[12@", Keyc::F2 as u64 | KEYC_CTRL | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[13@", Keyc::F3 as u64 | KEYC_CTRL | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[14@", Keyc::F4 as u64 | KEYC_CTRL | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[15@", Keyc::F5 as u64 | KEYC_CTRL | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[17@", Keyc::F6 as u64 | KEYC_CTRL | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[18@", Keyc::F7 as u64 | KEYC_CTRL | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[19@", Keyc::F8 as u64 | KEYC_CTRL | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[20@", Keyc::F9 as u64 | KEYC_CTRL | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[21@", Keyc::F10 as u64 | KEYC_CTRL | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[23@", Keyc::F11 as u64 | KEYC_CTRL | KEYC_SHIFT),
    TtyDefaultKeyRaw::new(b"\x1b[24@", Keyc::F12 as u64 | KEYC_CTRL | KEYC_SHIFT),
    // Focus tracking.
    TtyDefaultKeyRaw::new(b"\x1b[I", Keyc::FocusIn as u64),
    TtyDefaultKeyRaw::new(b"\x1b[O", Keyc::FocusOut as u64),
    // Paste keys.
    TtyDefaultKeyRaw::new(b"\x1b[200~", Keyc::PasteStart as u64 | KEYC_IMPLIED_META),
    TtyDefaultKeyRaw::new(b"\x1b[201~", Keyc::PasteEnd as u64 | KEYC_IMPLIED_META),
    // Extended keys.
    TtyDefaultKeyRaw::new(b"\x1b[1;5Z", '\x09' as u64 | KEYC_CTRL | KEYC_SHIFT),
    // Theme reporting.
    TtyDefaultKeyRaw::new(b"\x1b[?997;1n", Keyc::ReportDarkTheme as u64),
    TtyDefaultKeyRaw::new(b"\x1b[?997;2n", Keyc::ReportLightTheme as u64),
];

/// Default xterm keys.
struct TtyDefaultKeyXterm {
    template: &'static [u8],
    key: KeyCode,
}
impl TtyDefaultKeyXterm {
    const fn new(template: &'static [u8], key: Keyc) -> Self {
        Self {
            template,
            key: key as KeyCode,
        }
    }
}

static TTY_DEFAULT_XTERM_KEYS: [TtyDefaultKeyXterm; 30] = [
    TtyDefaultKeyXterm::new(b"\x1b[1;_P", Keyc::F1),
    TtyDefaultKeyXterm::new(b"\x1bO1;_P", Keyc::F1),
    TtyDefaultKeyXterm::new(b"\x1bO_P", Keyc::F1),
    TtyDefaultKeyXterm::new(b"\x1b[1;_Q", Keyc::F2),
    TtyDefaultKeyXterm::new(b"\x1bO1;_Q", Keyc::F2),
    TtyDefaultKeyXterm::new(b"\x1bO_Q", Keyc::F2),
    TtyDefaultKeyXterm::new(b"\x1b[1;_R", Keyc::F3),
    TtyDefaultKeyXterm::new(b"\x1bO1;_R", Keyc::F3),
    TtyDefaultKeyXterm::new(b"\x1bO_R", Keyc::F3),
    TtyDefaultKeyXterm::new(b"\x1b[1;_S", Keyc::F4),
    TtyDefaultKeyXterm::new(b"\x1bO1;_S", Keyc::F4),
    TtyDefaultKeyXterm::new(b"\x1bO_S", Keyc::F4),
    TtyDefaultKeyXterm::new(b"\x1b[15;_~", Keyc::F5),
    TtyDefaultKeyXterm::new(b"\x1b[17;_~", Keyc::F6),
    TtyDefaultKeyXterm::new(b"\x1b[18;_~", Keyc::F7),
    TtyDefaultKeyXterm::new(b"\x1b[19;_~", Keyc::F8),
    TtyDefaultKeyXterm::new(b"\x1b[20;_~", Keyc::F9),
    TtyDefaultKeyXterm::new(b"\x1b[21;_~", Keyc::F10),
    TtyDefaultKeyXterm::new(b"\x1b[23;_~", Keyc::F11),
    TtyDefaultKeyXterm::new(b"\x1b[24;_~", Keyc::F12),
    TtyDefaultKeyXterm::new(b"\x1b[1;_A", Keyc::Up),
    TtyDefaultKeyXterm::new(b"\x1b[1;_B", Keyc::Down),
    TtyDefaultKeyXterm::new(b"\x1b[1;_C", Keyc::Right),
    TtyDefaultKeyXterm::new(b"\x1b[1;_D", Keyc::Left),
    TtyDefaultKeyXterm::new(b"\x1b[1;_H", Keyc::Home),
    TtyDefaultKeyXterm::new(b"\x1b[1;_F", Keyc::End),
    TtyDefaultKeyXterm::new(b"\x1b[5;_~", Keyc::PPage),
    TtyDefaultKeyXterm::new(b"\x1b[6;_~", Keyc::NPage),
    TtyDefaultKeyXterm::new(b"\x1b[2;_~", Keyc::Ic),
    TtyDefaultKeyXterm::new(b"\x1b[3;_~", Keyc::Dc),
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
struct TtyDefaultKeyCode {
    code: TtyCodeCode,
    key: KeyCode,
}
impl TtyDefaultKeyCode {
    const fn new(code: TtyCodeCode, key: KeyCode) -> Self {
        Self { code, key }
    }
}

static TTY_DEFAULT_CODE_KEYS: [TtyDefaultKeyCode; 136] = [
    // Function keys.
    TtyDefaultKeyCode::new(TtyCodeCode::Kf1, Keyc::F1 as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Kf2, Keyc::F2 as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Kf3, Keyc::F3 as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Kf4, Keyc::F4 as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Kf5, Keyc::F5 as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Kf6, Keyc::F6 as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Kf7, Keyc::F7 as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Kf8, Keyc::F8 as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Kf9, Keyc::F9 as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Kf10, Keyc::F10 as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Kf11, Keyc::F11 as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Kf12, Keyc::F12 as KeyCode),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf13,
        Keyc::F1 as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf14,
        Keyc::F2 as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf15,
        Keyc::F3 as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf16,
        Keyc::F4 as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf17,
        Keyc::F5 as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf18,
        Keyc::F6 as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf19,
        Keyc::F7 as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf20,
        Keyc::F8 as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf21,
        Keyc::F9 as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf22,
        Keyc::F10 as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf23,
        Keyc::F11 as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf24,
        Keyc::F12 as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf25,
        Keyc::F1 as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf26,
        Keyc::F2 as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf27,
        Keyc::F3 as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf28,
        Keyc::F4 as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf29,
        Keyc::F5 as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf30,
        Keyc::F6 as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf31,
        Keyc::F7 as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf32,
        Keyc::F8 as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf33,
        Keyc::F9 as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf34,
        Keyc::F10 as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf35,
        Keyc::F11 as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf36,
        Keyc::F12 as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf37,
        Keyc::F1 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf38,
        Keyc::F2 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf39,
        Keyc::F3 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf40,
        Keyc::F4 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf41,
        Keyc::F5 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf42,
        Keyc::F6 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf43,
        Keyc::F7 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf44,
        Keyc::F8 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf45,
        Keyc::F9 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf46,
        Keyc::F10 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf47,
        Keyc::F11 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf48,
        Keyc::F12 as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf49,
        Keyc::F1 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf50,
        Keyc::F2 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf51,
        Keyc::F3 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf52,
        Keyc::F4 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf53,
        Keyc::F5 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf54,
        Keyc::F6 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf55,
        Keyc::F7 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf56,
        Keyc::F8 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf57,
        Keyc::F9 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf58,
        Keyc::F10 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf59,
        Keyc::F11 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf60,
        Keyc::F12 as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf61,
        Keyc::F1 as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf62,
        Keyc::F2 as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kf63,
        Keyc::F3 as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(TtyCodeCode::Kich1, Keyc::Ic as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Kdch1, Keyc::Dc as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Khome, Keyc::Home as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Kend, Keyc::End as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Knp, Keyc::NPage as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Kpp, Keyc::PPage as KeyCode),
    TtyDefaultKeyCode::new(TtyCodeCode::Kcbt, Keyc::BTab as KeyCode),
    // Arrow keys from terminfo.
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kcuu1,
        Keyc::Up as KeyCode | KEYC_CURSOR,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kcud1,
        Keyc::Down as KeyCode | KEYC_CURSOR,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kcub1,
        Keyc::Left as KeyCode | KEYC_CURSOR,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kcuf1,
        Keyc::Right as KeyCode | KEYC_CURSOR,
    ),
    // Key and modifier capabilities.
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kdc2,
        Keyc::Dc as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kdc3,
        Keyc::Dc as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kdc4,
        Keyc::Dc as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kdc5,
        Keyc::Dc as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kdc6,
        Keyc::Dc as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kdc7,
        Keyc::Dc as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kind,
        Keyc::Down as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kdn2,
        Keyc::Down as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kdn3,
        Keyc::Down as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kdn4,
        Keyc::Down as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kdn5,
        Keyc::Down as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kdn6,
        Keyc::Down as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kdn7,
        Keyc::Down as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kend2,
        Keyc::End as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kend3,
        Keyc::End as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kend4,
        Keyc::End as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kend5,
        Keyc::End as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kend6,
        Keyc::End as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kend7,
        Keyc::End as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Khom2,
        Keyc::Home as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Khom3,
        Keyc::Home as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Khom4,
        Keyc::Home as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Khom5,
        Keyc::Home as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Khom6,
        Keyc::Home as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Khom7,
        Keyc::Home as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kic2,
        Keyc::Ic as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kic3,
        Keyc::Ic as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kic4,
        Keyc::Ic as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kic5,
        Keyc::Ic as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kic6,
        Keyc::Ic as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kic7,
        Keyc::Ic as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Klft2,
        Keyc::Left as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Klft3,
        Keyc::Left as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Klft4,
        Keyc::Left as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Klft5,
        Keyc::Left as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Klft6,
        Keyc::Left as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Klft7,
        Keyc::Left as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Knxt2,
        Keyc::NPage as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Knxt3,
        Keyc::NPage as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Knxt4,
        Keyc::NPage as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Knxt5,
        Keyc::NPage as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Knxt6,
        Keyc::NPage as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Knxt7,
        Keyc::NPage as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kprv2,
        Keyc::PPage as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kprv3,
        Keyc::PPage as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kprv4,
        Keyc::PPage as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kprv5,
        Keyc::PPage as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kprv6,
        Keyc::PPage as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kprv7,
        Keyc::PPage as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Krit2,
        Keyc::Right as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Krit3,
        Keyc::Right as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Krit4,
        Keyc::Right as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Krit5,
        Keyc::Right as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Krit6,
        Keyc::Right as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Krit7,
        Keyc::Right as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kri,
        Keyc::Up as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kup2,
        Keyc::Up as KeyCode | KEYC_SHIFT,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kup3,
        Keyc::Up as KeyCode | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kup4,
        Keyc::Up as KeyCode | KEYC_SHIFT | KEYC_META | KEYC_IMPLIED_META,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kup5,
        Keyc::Up as KeyCode | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kup6,
        Keyc::Up as KeyCode | KEYC_SHIFT | KEYC_CTRL,
    ),
    TtyDefaultKeyCode::new(
        TtyCodeCode::Kup7,
        Keyc::Up as KeyCode | KEYC_META | KEYC_IMPLIED_META | KEYC_CTRL,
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
        assert_eq!(t.lookup(b"\x1bOA"), key(Keyc::Up as KeyCode | KEYC_CURSOR, 3, false));
        assert_eq!(t.lookup(b"\x1b[3~"), key(Keyc::Dc as KeyCode, 4, false));
        assert_eq!(
            t.lookup(b"\x1b[1;5D"),
            key(Keyc::Left as KeyCode | KEYC_CTRL, 6, false)
        );
        // The paste markers have meta by themselves, so an escape
        // before one stays a key of its own.
        assert_eq!(
            t.lookup(b"\x1b[200~"),
            key(Keyc::PasteStart as KeyCode | KEYC_IMPLIED_META, 6, false)
        );
        // xterm's keys with a modifier, whatever the description says.
        assert_eq!(
            t.lookup(b"\x1b[1;2P"),
            key(Keyc::F1 as KeyCode | KEYC_SHIFT, 6, false)
        );
        assert_eq!(
            t.lookup(b"\x1b[1;3P"),
            key(Keyc::F1 as KeyCode | KEYC_META | KEYC_IMPLIED_META, 6, false)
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
