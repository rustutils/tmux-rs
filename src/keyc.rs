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

/// The special keys: the key codes of the function type
/// (`KeyType::Function` in `key_codes.rs`), in 3.8's order, which is the
/// order list-keys shows them in. `KEYC_NONE` and `KEYC_UNKNOWN` come first
/// (constants beside this enum). Mouse keys are made from a type, a button and
/// a location (`key_codes::mouse_key`).
#[repr(u64)]
pub(crate) enum Keyc {
    // Focus events.
    FocusIn = KEYC_UNKNOWN + 1,
    FocusOut,

    // "Any" key, used if not found in key table.
    Any,

    // Paste brackets.
    PasteStart,
    PasteEnd,

    // Backspace key.
    BSpace,

    // Function keys.
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    Ic,
    Dc,
    Home,
    End,
    NPage,
    PPage,
    BTab,

    // Arrow keys.
    Up,
    Down,
    Left,
    Right,

    // Numeric keypad.
    KpSlash,
    KpStar,
    KpMinus,
    KpSeven,
    KpEight,
    KpNine,
    KpPlus,
    KpFour,
    KpFive,
    KpSix,
    KpOne,
    KpTwo,
    KpThree,
    KpEnter,
    KpZero,
    KpPeriod,

    // Theme reporting.
    ReportDarkTheme,
    ReportLightTheme,

    // Mouse keys that are not made from a location.
    Mouse,       // unclassified mouse event
    Dragging,    // dragging in progress
    DoubleClick, // double click complete
}
