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

//! A key on its way from a terminal (or send-keys -K) to its binding or
//! its pane.
//!
//! The key event itself (`key_event` in lib.rs: the key, the mouse event
//! and the client) is a plain Copy value that command lists keep in
//! their state. The bytes the key was read from are only needed by the
//! key's own queue item, which writes a paste to the pane as it was
//! received, so they travel beside the event in a [`KeyBytes`].
#![forbid(unsafe_code)]

/// How many bytes are kept without an allocation. Keys are a character
/// or an escape sequence, a mouse report is at most about 20 bytes.
const INLINE: usize = 24;

/// The bytes a key was read from: inline for a short sequence, on the
/// heap only for a longer one. Empty for a key that was not read from a
/// terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyBytes {
    Inline { len: u8, buf: [u8; INLINE] },
    Heap(Box<[u8]>),
}

impl Default for KeyBytes {
    fn default() -> Self {
        Self::Inline {
            len: 0,
            buf: [0; INLINE],
        }
    }
}

impl KeyBytes {
    pub fn new(bytes: &[u8]) -> Self {
        if bytes.len() <= INLINE {
            let mut buf = [0; INLINE];
            buf[..bytes.len()].copy_from_slice(bytes);
            Self::Inline {
                len: u8::try_from(bytes.len()).expect("INLINE fits in a u8"),
                buf,
            }
        } else {
            Self::Heap(bytes.into())
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        match self {
            Self::Inline { len, buf } => &buf[..usize::from(*len)],
            Self::Heap(bytes) => bytes,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.as_slice().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_bytes_are_inline() {
        let b = KeyBytes::new(b"\x1b[A");
        assert!(matches!(b, KeyBytes::Inline { len: 3, .. }));
        assert_eq!(b.as_slice(), b"\x1b[A");
        assert!(!b.is_empty());
    }

    #[test]
    fn long_bytes_are_kept_whole() {
        let long = [b'x'; INLINE + 1];
        let b = KeyBytes::new(&long);
        assert!(matches!(b, KeyBytes::Heap(_)));
        assert_eq!(b.as_slice(), &long[..]);
        let edge = [b'y'; INLINE];
        assert_eq!(KeyBytes::new(&edge).as_slice(), &edge[..]);
    }

    #[test]
    fn no_bytes() {
        assert!(KeyBytes::default().is_empty());
        assert_eq!(KeyBytes::new(b""), KeyBytes::default());
    }
}
