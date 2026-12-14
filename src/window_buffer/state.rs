//! Buffer mode without the server: what a line of the mode is, what each
//! key does and what an edit of a buffer stores (window-buffer.c's
//! decisions).
//!
//! The adapter (`mod.rs`) builds the list from the paste buffers, draws
//! the preview, and carries out the [`KeyAction`] that [`key`] returns
//! for a key.

#![forbid(unsafe_code)]

use std::ffi::CString;

use crate::{PaneId, cmd_find_state, key_code};

/// A line of the buffer mode: a paste buffer by its name, and its order
/// number, which tells a buffer from a later one of the same name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub name: String,
    pub order: u32,
}

/// Buffer mode's own state: what it was started with. The list is the
/// adapter's.
pub struct Buffers {
    /// The target the mode was started for, whose session, window and
    /// pane the formats see while it is valid.
    pub target: cmd_find_state,
    /// The command template that Enter and p run.
    pub command: CString,
    /// The template of each line (-F).
    pub format: CString,
    /// The template of each line's key (-K).
    pub key_format: CString,
    /// The editor a buffer is being edited in, while it runs.
    pub editor: Option<crate::spawn::Editor>,
}

/// A buffer being edited in a modal pane: the mode's pane, and the buffer by
/// its name and order number, so the text is stored only if the buffer
/// of that name is still the same one.
pub struct Edit {
    pub pane: PaneId,
    pub name: String,
    pub order: u32,
}

/// What a key asks the adapter to do, after the mode tree had it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    /// Nothing more.
    None,
    /// e: edit the current buffer in a modal pane.
    Edit,
    /// d or D: delete the current buffer or the tagged ones, then build
    /// the list again.
    Delete { tagged: bool },
    /// p, Enter or P: paste the current buffer or the tagged ones with
    /// the mode's command, then leave the mode.
    Paste { tagged: bool },
}

/// Whether `key` leaves the mode while an editor runs: q, Escape and
/// C-c do, any other key does nothing.
pub fn leaves_while_editing(key: key_code) -> bool {
    matches!(key, 0x71 | 0x1b | 0x03)
}

/// What `key` does (`window_buffer_key` after `mode_tree_key`). Keys
/// with modifiers or outside a byte do nothing, as 3.8 compares the
/// whole key code.
pub fn key(key: key_code) -> KeyAction {
    match u8::try_from(key).unwrap_or(0) {
        b'e' => KeyAction::Edit,
        b'd' => KeyAction::Delete { tagged: false },
        b'D' => KeyAction::Delete { tagged: true },
        b'p' | b'\r' => KeyAction::Paste { tagged: false },
        b'P' => KeyAction::Paste { tagged: true },
        _ => KeyAction::None,
    }
}

/// What an edit of a buffer holding `old` stores when the editor left
/// `new`: the newline an editor adds is dropped unless the buffer ended
/// with one, and nothing is stored when nothing is left.
pub fn edited<'a>(old: &[u8], new: &'a [u8]) -> Option<&'a [u8]> {
    let new = match new {
        [rest @ .., b'\n'] if old.last().is_some_and(|&c| c != b'\n') => rest,
        _ => new,
    };
    (!new.is_empty()).then_some(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KEYC_META;

    #[test]
    fn keys_edit_delete_and_paste() {
        assert_eq!(key('e' as key_code), KeyAction::Edit);
        assert_eq!(key('D' as key_code), KeyAction::Delete { tagged: true });
        assert_eq!(key('\r' as key_code), KeyAction::Paste { tagged: false });
        assert_eq!(key('P' as key_code), KeyAction::Paste { tagged: true });
        assert_eq!(key('d' as key_code | KEYC_META), KeyAction::None);
    }

    #[test]
    fn while_editing_only_q_escape_and_c_c_do_something() {
        for key in ['q', '\x1b', '\x03'] {
            assert!(leaves_while_editing(key as key_code), "{key:?}");
        }
        for key in ['e', 'p', '\r'] {
            assert!(!leaves_while_editing(key as key_code), "{key:?}");
        }
        assert!(!leaves_while_editing('q' as key_code | KEYC_META));
    }

    #[test]
    fn an_edit_drops_the_editors_newline() {
        assert_eq!(edited(b"one", b"two\n"), Some(&b"two"[..]));
        assert_eq!(edited(b"one\n", b"two\n"), Some(&b"two\n"[..]));
        assert_eq!(edited(b"one", b"two"), Some(&b"two"[..]));
        assert_eq!(edited(b"one", b"\n"), None);
        assert_eq!(edited(b"one", b""), None);
        // An empty buffer has no last byte: the newline stays.
        assert_eq!(edited(b"", b"\n"), Some(&b"\n"[..]));
    }
}
