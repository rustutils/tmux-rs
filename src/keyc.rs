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
/// (constants in lib.rs). Mouse keys are made from a type, a button and
/// a location (`key_codes::mouse_key`).
#[repr(u64)]
#[expect(non_camel_case_types, reason = "the variants keep their C names until ENG-837")]
pub(crate) enum Keyc {
    // Focus events.
    KEYC_FOCUS_IN = KEYC_UNKNOWN + 1,
    KEYC_FOCUS_OUT,

    // "Any" key, used if not found in key table.
    KEYC_ANY,

    // Paste brackets.
    KEYC_PASTE_START,
    KEYC_PASTE_END,

    // Backspace key.
    KEYC_BSPACE,

    // Function keys.
    KEYC_F1,
    KEYC_F2,
    KEYC_F3,
    KEYC_F4,
    KEYC_F5,
    KEYC_F6,
    KEYC_F7,
    KEYC_F8,
    KEYC_F9,
    KEYC_F10,
    KEYC_F11,
    KEYC_F12,
    KEYC_IC,
    KEYC_DC,
    KEYC_HOME,
    KEYC_END,
    KEYC_NPAGE,
    KEYC_PPAGE,
    KEYC_BTAB,

    // Arrow keys.
    KEYC_UP,
    KEYC_DOWN,
    KEYC_LEFT,
    KEYC_RIGHT,

    // Numeric keypad.
    KEYC_KP_SLASH,
    KEYC_KP_STAR,
    KEYC_KP_MINUS,
    KEYC_KP_SEVEN,
    KEYC_KP_EIGHT,
    KEYC_KP_NINE,
    KEYC_KP_PLUS,
    KEYC_KP_FOUR,
    KEYC_KP_FIVE,
    KEYC_KP_SIX,
    KEYC_KP_ONE,
    KEYC_KP_TWO,
    KEYC_KP_THREE,
    KEYC_KP_ENTER,
    KEYC_KP_ZERO,
    KEYC_KP_PERIOD,

    // Theme reporting.
    KEYC_REPORT_DARK_THEME,
    KEYC_REPORT_LIGHT_THEME,

    // Mouse keys that are not made from a location.
    KEYC_MOUSE,       // unclassified mouse event
    KEYC_DRAGGING,    // dragging in progress
    KEYC_DOUBLECLICK, // double click complete
}
