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

//! The layout of a key code, as in tmux 3.8.
//!
//! A key code is 64 bits: flags (`KEYC_MASK_FLAGS`), modifiers
//! (`KEYC_MASK_MODIFIERS`), a type (`KEYC_MASK_TYPE`, bits 32 to 39) and
//! the key below it. The type says what the low 32 bits are:
//!
//! - [`KeyType::Unicode`] (type 0): an ASCII key, or a character outside
//!   ASCII as the packed character (`utf8_char`) its bytes were read into.
//! - [`KeyType::User`]: a user key, its number (User0 to User1000).
//! - [`KeyType::Function`]: the special keys of the `Keyc` enum
//!   (`KEYC_NONE` and `KEYC_UNKNOWN` first, then focus, paste,
//!   `BSpace`, F1 and on).
//! - a mouse type (`MouseMove` to TripleClick): a mouse key, whose button
//!   is bits 8 to 15 and whose location ([`MouseLocation`]) bits 0 to 7.
//!
//! Key codes never leave the server, but list-keys sorts bindings by
//! them, so the order of the types and of the keys in `keyc` is 3.8's.

#![forbid(unsafe_code)]

use crate::keys::mouse::MouseEvent;
use crate::server::client::ClientId;

// No key or unknown key: the first two keys of the function type.
pub const KEYC_NONE: u64 = KeyType::Function.base();
pub const KEYC_UNKNOWN: u64 = KEYC_NONE + 1;

/// The first user key (User0). Its number is the rest of the key.
pub const KEYC_USER: u64 = KeyType::User.base();
/// One past the last user key. 3.8 takes User0 to User1000 (one more
/// than `KEYC_NUSER`, its check is `<=`), so this does too.
pub const KEYC_USER_END: u64 = KEYC_USER + KEYC_NUSER + 1;

// Key modifier bits
pub const KEYC_META: u64 = 0x00100000000000;
pub const KEYC_CTRL: u64 = 0x00200000000000;
pub const KEYC_SHIFT: u64 = 0x00400000000000;

// Key flag bits.
pub const KEYC_LITERAL: u64 = 0x01000000000000;
pub const KEYC_KEYPAD: u64 = 0x02000000000000;
pub const KEYC_CURSOR: u64 = 0x04000000000000;
pub const KEYC_IMPLIED_META: u64 = 0x08000000000000;
pub const KEYC_BUILD_MODIFIERS: u64 = 0x10000000000000;
pub const KEYC_VI: u64 = 0x20000000000000;
pub const KEYC_SENT: u64 = 0x40000000000000;

// Masks for key bits (3.8's layout, see keys/codes.rs).
pub const KEYC_MASK_TYPE: u64 = 0x0000ff00000000;
pub const KEYC_MASK_MODIFIERS: u64 = 0x00ff0000000000;
pub const KEYC_MASK_FLAGS: u64 = 0xff000000000000;
pub const KEYC_MASK_KEY: u64 = 0x0000ffffffffff;

pub const KEYC_NUSER: u64 = 1000;

/// Whether `key` is the start or the end of a bracketed paste.
#[expect(non_snake_case)]
#[inline]
pub fn KEYC_IS_PASTE(key: KeyCode) -> bool {
    let key = key & KEYC_MASK_KEY;
    key == Keyc::PasteStart as KeyCode || key == Keyc::PasteEnd as KeyCode
}

/// Whether `key` is a mouse key: the unclassified mouse event, or a key
/// of one of the mouse types.
#[expect(non_snake_case)]
#[inline]
pub fn KEYC_IS_MOUSE(key: KeyCode) -> bool {
    (key & KEYC_MASK_KEY) == Keyc::Mouse as KeyCode
        || KeyType::of(key).is_some_and(KeyType::is_mouse)
}

/// Whether `key` is a character outside ASCII (a packed `utf8_char`).
#[expect(non_snake_case)]
#[inline]
pub fn KEYC_IS_UNICODE(key: KeyCode) -> bool {
    (key & KEYC_MASK_TYPE) == KeyType::Unicode.base() && (key & KEYC_MASK_KEY) > 0x7f
}

/// Whether `key` is a user key (User0 to User1000).
#[expect(non_snake_case)]
#[inline]
pub fn KEYC_IS_USER(key: KeyCode) -> bool {
    (key & KEYC_MASK_TYPE) == KEYC_USER
}

/// Whether `key` is a special key (the function type: the keyc enum).
#[expect(non_snake_case)]
#[inline]
pub fn KEYC_IS_SPECIAL(key: KeyCode) -> bool {
    (key & KEYC_MASK_TYPE) == KeyType::Function.base()
}

pub const KEYC_CLICK_TIMEOUT: i32 = 300;

/// A single key: a type, the key, modifiers and flags (the layout is in
/// `keys/codes.rs`).
pub type KeyCode = u64;

// C0 control characters
#[repr(u64)]
#[derive(Copy, Clone)]
pub enum C0 {
    Nul,
    Soh,
    Stx,
    Etx,
    Eot,
    Enq,
    Asc,
    Bel,
    Bs,
    Ht,
    Lf,
    Vt,
    Ff,
    Cr,
    So,
    Si,
    Dle,
    Dc1,
    Dc2,
    Dc3,
    Dc4,
    Nak,
    Syn,
    Etb,
    Can,
    Em,
    Sub,
    Esc,
    Fs,
    Gs,
    Rs,
    Us,
}

/// The special keys: the key codes of the function type
/// (`KeyType::Function` in `keys/codes.rs`), in 3.8's order, which is the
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

/// A key event: the key, its mouse event and, for a key queued after
/// another item, its client. A plain value: the key's queue item holds
/// it with the bytes it was read from (`key_bytes::KeyBytes`), and command
/// lists run by a binding keep a copy in their state.
#[derive(Copy, Clone)]
pub struct KeyEvent {
    /// The client to handle the key for, when the key was queued after
    /// another item instead of on the client's own queue (send-keys -K).
    /// None otherwise.
    pub client: Option<ClientId>,
    pub key: KeyCode,
    pub m: MouseEvent,
}

impl KeyEvent {
    /// A key with no mouse event, for no client in particular.
    pub fn new(key: KeyCode) -> Self {
        Self {
            client: None,
            key,
            m: MouseEvent::default(),
        }
    }
}

/// What the low 32 bits of a key code are (3.8's `enum key_code_type`).
/// The order is 3.8's: list-keys sorts by it.
#[repr(u64)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum KeyType {
    Unicode,
    User,
    Function,
    MouseMove,
    MouseDown,
    MouseUp,
    MouseDrag,
    MouseDragEnd,
    WheelDown,
    WheelUp,
    SecondClick,
    DoubleClick,
    TripleClick,
}

impl KeyType {
    /// The types, in order.
    const ALL: [KeyType; 13] = [
        KeyType::Unicode,
        KeyType::User,
        KeyType::Function,
        KeyType::MouseMove,
        KeyType::MouseDown,
        KeyType::MouseUp,
        KeyType::MouseDrag,
        KeyType::MouseDragEnd,
        KeyType::WheelDown,
        KeyType::WheelUp,
        KeyType::SecondClick,
        KeyType::DoubleClick,
        KeyType::TripleClick,
    ];

    /// The type bits of a key of this type (3.8's `KEYC_SHIFT_TYPE`).
    pub const fn base(self) -> KeyCode {
        (self as u64) << 32
    }

    /// The type of `key`, if it is one of the known types.
    pub fn of(key: KeyCode) -> Option<KeyType> {
        let n = (key & KEYC_MASK_TYPE) >> 32;
        Self::ALL.get(usize::try_from(n).ok()?).copied()
    }

    /// Whether this is one of the mouse types.
    pub fn is_mouse(self) -> bool {
        self >= KeyType::MouseMove
    }

    /// The name a mouse key of this type starts with.
    fn mouse_name(self) -> Option<&'static str> {
        Some(match self {
            KeyType::MouseMove => "MouseMove",
            KeyType::MouseDown => "MouseDown",
            KeyType::MouseUp => "MouseUp",
            KeyType::MouseDrag => "MouseDrag",
            KeyType::MouseDragEnd => "MouseDragEnd",
            KeyType::WheelDown => "WheelDown",
            KeyType::WheelUp => "WheelUp",
            KeyType::SecondClick => "SecondClick",
            KeyType::DoubleClick => "DoubleClick",
            KeyType::TripleClick => "TripleClick",
            KeyType::Unicode | KeyType::User | KeyType::Function => return None,
        })
    }

    /// Whether a mouse key of this type names its button (`MouseDown1Pane`)
    /// or not (`WheelUpPane`, `MouseMovePane`).
    fn has_button(self) -> bool {
        !matches!(self, KeyType::MouseMove | KeyType::WheelDown | KeyType::WheelUp)
    }
}

/// Where a mouse event happened (3.8's `enum key_code_mouse_location`,
/// in its order). 3.8's `KEYC_MOUSE_LOCATION_NOWHERE` is `None` where a
/// location may be missing.
#[repr(u64)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum MouseLocation {
    Pane,
    Status,
    StatusLeft,
    StatusRight,
    StatusDefault,
    Border,
    ScrollbarUp,
    ScrollbarSlider,
    ScrollbarDown,
    Empty,
    Control0,
    Control1,
    Control2,
    Control3,
    Control4,
    Control5,
    Control6,
    Control7,
    Control8,
    Control9,
}

impl MouseLocation {
    /// The locations, in order.
    const ALL: [MouseLocation; 20] = [
        MouseLocation::Pane,
        MouseLocation::Status,
        MouseLocation::StatusLeft,
        MouseLocation::StatusRight,
        MouseLocation::StatusDefault,
        MouseLocation::Border,
        MouseLocation::ScrollbarUp,
        MouseLocation::ScrollbarSlider,
        MouseLocation::ScrollbarDown,
        MouseLocation::Empty,
        MouseLocation::Control0,
        MouseLocation::Control1,
        MouseLocation::Control2,
        MouseLocation::Control3,
        MouseLocation::Control4,
        MouseLocation::Control5,
        MouseLocation::Control6,
        MouseLocation::Control7,
        MouseLocation::Control8,
        MouseLocation::Control9,
    ];

    /// The location's part of a key name.
    pub fn name(self) -> &'static str {
        match self {
            MouseLocation::Pane => "Pane",
            MouseLocation::Status => "Status",
            MouseLocation::StatusLeft => "StatusLeft",
            MouseLocation::StatusRight => "StatusRight",
            MouseLocation::StatusDefault => "StatusDefault",
            MouseLocation::Border => "Border",
            MouseLocation::ScrollbarUp => "ScrollbarUp",
            MouseLocation::ScrollbarSlider => "ScrollbarSlider",
            MouseLocation::ScrollbarDown => "ScrollbarDown",
            MouseLocation::Empty => "Empty",
            MouseLocation::Control0 => "Control0",
            MouseLocation::Control1 => "Control1",
            MouseLocation::Control2 => "Control2",
            MouseLocation::Control3 => "Control3",
            MouseLocation::Control4 => "Control4",
            MouseLocation::Control5 => "Control5",
            MouseLocation::Control6 => "Control6",
            MouseLocation::Control7 => "Control7",
            MouseLocation::Control8 => "Control8",
            MouseLocation::Control9 => "Control9",
        }
    }
}

/// Bit shift of the location in a mouse key.
const LOCATION_SHIFT: u32 = 0;

/// Bit shift of the button in a mouse key.
const BUTTON_SHIFT: u32 = 8;

/// The buttons that have names in a key (3.8's key-string.c table): 4
/// and 5 are the wheel, which has its own types.
const NAMED_BUTTONS: [u32; 9] = [1, 2, 3, 6, 7, 8, 9, 10, 11];

/// The mouse key of a type, button (0 for none) and location (3.8's
/// `KEYC_MAKE_MOUSE_KEY`).
pub const fn mouse_key(kind: KeyType, button: u32, location: MouseLocation) -> KeyCode {
    mouse_key_at(kind, button, location as u64)
}

/// The mouse key of a type, button and location number, which may be
/// past the last location (3.8 makes such keys, see `server/client/mouse.rs`).
pub const fn mouse_key_at(kind: KeyType, button: u32, location: u64) -> KeyCode {
    kind.base() | ((button as u64) << BUTTON_SHIFT) | (location << LOCATION_SHIFT)
}

/// The type, button and location of a mouse key, without its modifiers
/// and flags. None for a key that is not a mouse key of a known
/// location.
pub fn mouse_key_parts(key: KeyCode) -> Option<(KeyType, u32, MouseLocation)> {
    let kind = KeyType::of(key)?;
    if !kind.is_mouse() {
        return None;
    }
    if key & 0xffff_0000 != 0 {
        return None;
    }
    let button = ((key >> BUTTON_SHIFT) & 0xff) as u32;
    let location = MouseLocation::ALL.get(((key >> LOCATION_SHIFT) & 0xff) as usize)?;
    Some((kind, button, *location))
}

/// The name of a mouse key without modifiers, as 3.8's key-string.c
/// table has it: a type with a button of 1, 2, 3 or 6 to 11 (wheel keys
/// without one) and any location. `MouseMove` keys are not in the table,
/// but 3.8 prints five of them by hand: Pane, Status, `StatusLeft`,
/// `StatusRight` and Border. Any other key is None.
pub fn mouse_key_name(key: KeyCode) -> Option<String> {
    let (kind, button, location) = mouse_key_parts(key)?;
    let prefix = kind.mouse_name()?;
    match kind {
        KeyType::MouseMove => {
            let printed = matches!(
                location,
                MouseLocation::Pane
                    | MouseLocation::Status
                    | MouseLocation::StatusLeft
                    | MouseLocation::StatusRight
                    | MouseLocation::Border
            );
            (button == 0 && printed).then(|| format!("{prefix}{}", location.name()))
        }
        _ if kind.has_button() => NAMED_BUTTONS
            .contains(&button)
            .then(|| format!("{prefix}{button}{}", location.name())),
        _ => (button == 0).then(|| format!("{prefix}{}", location.name())),
    }
}

/// The mouse key a name stands for, case ignored as 3.8's table lookup
/// does. `MouseMove` keys have no name to look up (3.8 cannot bind them).
pub fn mouse_key_lookup(name: &[u8]) -> Option<KeyCode> {
    for kind in KeyType::ALL {
        if kind == KeyType::MouseMove {
            continue;
        }
        let Some(prefix) = kind.mouse_name() else { continue };
        let Some(rest) = strip_prefix_ignore_case(name, prefix.as_bytes()) else {
            continue;
        };
        if kind.has_button() {
            for button in NAMED_BUTTONS {
                let digits = button.to_string();
                if let Some(rest) = rest.strip_prefix(digits.as_bytes())
                    && let Some(location) = location_lookup(rest)
                {
                    return Some(mouse_key(kind, button, location));
                }
            }
        } else if let Some(location) = location_lookup(rest) {
            return Some(mouse_key(kind, 0, location));
        }
    }
    None
}

/// The location a whole name stands for, case ignored.
fn location_lookup(name: &[u8]) -> Option<MouseLocation> {
    MouseLocation::ALL
        .into_iter()
        .find(|location| name.eq_ignore_ascii_case(location.name().as_bytes()))
}

/// `name` without `prefix` at its start, case ignored.
fn strip_prefix_ignore_case<'a>(name: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    let (head, rest) = name.split_at_checked(prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then_some(rest)
}

// The mouse keys code asks for by name (3.8 has a constant for each).
pub const KEYC_MOUSEMOVE_PANE: KeyCode = mouse_key(KeyType::MouseMove, 0, MouseLocation::Pane);
pub const KEYC_MOUSEMOVE_STATUS: KeyCode = mouse_key(KeyType::MouseMove, 0, MouseLocation::Status);
pub const KEYC_MOUSEMOVE_STATUS_LEFT: KeyCode = mouse_key(KeyType::MouseMove, 0, MouseLocation::StatusLeft);
pub const KEYC_MOUSEMOVE_STATUS_RIGHT: KeyCode = mouse_key(KeyType::MouseMove, 0, MouseLocation::StatusRight);
pub const KEYC_MOUSEMOVE_STATUS_DEFAULT: KeyCode = mouse_key(KeyType::MouseMove, 0, MouseLocation::StatusDefault);
pub const KEYC_MOUSEMOVE_BORDER: KeyCode = mouse_key(KeyType::MouseMove, 0, MouseLocation::Border);
pub const KEYC_MOUSEDOWN1_PANE: KeyCode = mouse_key(KeyType::MouseDown, 1, MouseLocation::Pane);
pub const KEYC_MOUSEDOWN3_PANE: KeyCode = mouse_key(KeyType::MouseDown, 3, MouseLocation::Pane);
pub const KEYC_DOUBLECLICK1_PANE: KeyCode = mouse_key(KeyType::DoubleClick, 1, MouseLocation::Pane);
pub const KEYC_WHEELUP_PANE: KeyCode = mouse_key(KeyType::WheelUp, 0, MouseLocation::Pane);
pub const KEYC_WHEELDOWN_PANE: KeyCode = mouse_key(KeyType::WheelDown, 0, MouseLocation::Pane);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_keys_pack_type_button_and_location() {
        // KEYC_MAKE_MOUSE_KEY(KEYC_TYPE_MOUSEDOWN, 1, PANE).
        assert_eq!(mouse_key(KeyType::MouseDown, 1, MouseLocation::Pane), 0x4_0000_0100);
        assert_eq!(mouse_key(KeyType::WheelUp, 0, MouseLocation::Border), 0x9_0000_0005);
        assert_eq!(
            mouse_key_parts(mouse_key(KeyType::TripleClick, 11, MouseLocation::Control9)),
            Some((KeyType::TripleClick, 11, MouseLocation::Control9))
        );
        assert_eq!(mouse_key_parts(u64::from(b'a')), None);
        assert_eq!(mouse_key_parts(KeyType::Function.base() + 5), None);
    }

    #[test]
    fn key_types_sort_in_their_c_order() {
        assert!(KeyType::Function.base() < KeyType::MouseMove.base());
        assert!(KeyType::WheelDown < KeyType::WheelUp);
        assert!(
            mouse_key(KeyType::MouseDown, 3, MouseLocation::Control9)
                < mouse_key(KeyType::MouseUp, 1, MouseLocation::Pane)
        );
    }

    #[test]
    fn names_round_trip() {
        for name in [
            "MouseDown1Pane",
            "MouseUp11StatusDefault",
            "MouseDrag2Border",
            "MouseDragEnd3StatusLeft",
            "WheelUpPane",
            "WheelDownStatusRight",
            "SecondClick6ScrollbarUp",
            "DoubleClick10Empty",
            "TripleClick1Control7",
        ] {
            let key = mouse_key_lookup(name.as_bytes()).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(mouse_key_name(key).as_deref(), Some(name));
        }
        assert_eq!(
            mouse_key_lookup(b"mousedown1pane"),
            Some(mouse_key(KeyType::MouseDown, 1, MouseLocation::Pane))
        );
    }

    #[test]
    fn mouse_key_names_without_a_button_or_place_are_not_keys() {
        for name in [
            "MouseDown0Pane",
            "MouseDown4Pane",
            "MouseDown01Pane",
            "MouseDown12Pane",
            "MouseDown1",
            "MouseDown1Nowhere",
            "WheelUp1Pane",
            "MouseMovePane",
            "MouseDragEndPane",
        ] {
            assert_eq!(mouse_key_lookup(name.as_bytes()), None, "{name}");
        }
        assert_eq!(mouse_key_name(mouse_key(KeyType::MouseDown, 0, MouseLocation::Pane)), None);
        assert_eq!(mouse_key_name(mouse_key(KeyType::WheelUp, 1, MouseLocation::Pane)), None);
        // MouseMove prints for five locations only.
        assert_eq!(
            mouse_key_name(mouse_key(KeyType::MouseMove, 0, MouseLocation::Border)).as_deref(),
            Some("MouseMoveBorder")
        );
        assert_eq!(mouse_key_name(mouse_key(KeyType::MouseMove, 0, MouseLocation::StatusDefault)), None);
    }
}
