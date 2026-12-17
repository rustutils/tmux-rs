//! Text that may hold bytes that are not UTF-8, as 3.8 prints it.
//!
//! An error or message can name something a client sent: a key table, a
//! buffer, a session. 3.8 prints such a name as the bytes it was given.
//! Rust's formatting only carries `str`, so [`text_bytes`] renders
//! [`fmt::Arguments`] into bytes instead: the text the formatting writes
//! goes in as it is, and a [`ByteText`] (or a C string shown with `_s`)
//! adds its own bytes in its place, unchanged. Outside [`text_bytes`]
//! they show as text, with U+FFFD for bytes that are not UTF-8.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::fmt::{self, Write};

thread_local! {
    /// The bytes [`text_bytes`] is rendering into, None when it is not
    /// running.
    static SINK: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
}

/// Writes the formatter's text into the sink.
struct Sink;

impl Write for Sink {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        SINK.with_borrow_mut(|sink| {
            if let Some(sink) = sink {
                sink.extend_from_slice(s.as_bytes());
            }
        });
        Ok(())
    }
}

/// Renders `args` into bytes, with the bytes of each [`ByteText`] (and
/// each C string shown with `_s`) as they are.
pub fn text_bytes(args: fmt::Arguments<'_>) -> Vec<u8> {
    let outer = SINK.with_borrow_mut(|sink| sink.replace(Vec::new()));
    // Writing to the sink cannot fail, and an error from a Display impl
    // leaves what was written so far, as to_string() would panic.
    let _ = Sink.write_fmt(args);
    let bytes = SINK.with_borrow_mut(Option::take).unwrap_or_default();
    SINK.with_borrow_mut(|sink| *sink = outer);
    bytes
}

/// Adds `bytes` to the bytes [`text_bytes`] is rendering, if it is
/// running. Returns false if it is not, and the caller writes text.
pub(crate) fn write_raw(bytes: &[u8]) -> bool {
    SINK.with_borrow_mut(|sink| match sink {
        Some(sink) => {
            sink.extend_from_slice(bytes);
            true
        }
        None => false,
    })
}

/// Bytes that may not be UTF-8, such as a name a client sent, for an
/// error or message. [`text_bytes`] keeps them as they are; anywhere
/// else they show with U+FFFD for what is not UTF-8.
///
/// Its bytes go straight to the sink, so it must be formatted directly
/// in the arguments [`text_bytes`] renders, not first into a `String`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ByteText(pub Vec<u8>);

impl ByteText {
    /// `args` rendered with [`text_bytes`], so the bytes of the
    /// [`ByteText`]s in them stay as they are.
    pub fn format(args: fmt::Arguments<'_>) -> Self {
        ByteText(text_bytes(args))
    }
}

/// A message that is its own error, for an error built as text.
impl std::error::Error for ByteText {}

impl PartialEq<str> for ByteText {
    fn eq(&self, other: &str) -> bool {
        self.0 == other.as_bytes()
    }
}

impl PartialEq<&str> for ByteText {
    fn eq(&self, other: &&str) -> bool {
        self.0 == other.as_bytes()
    }
}

impl From<&[u8]> for ByteText {
    fn from(bytes: &[u8]) -> Self {
        ByteText(bytes.to_vec())
    }
}

impl From<Vec<u8>> for ByteText {
    fn from(bytes: Vec<u8>) -> Self {
        ByteText(bytes)
    }
}

impl From<&str> for ByteText {
    fn from(text: &str) -> Self {
        ByteText(text.as_bytes().to_vec())
    }
}

impl From<String> for ByteText {
    fn from(text: String) -> Self {
        ByteText(text.into_bytes())
    }
}

impl fmt::Display for ByteText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if write_raw(&self.0) {
            return Ok(());
        }
        f.write_str(&String::from_utf8_lossy(&self.0))
    }
}

/// Reads an unsigned number from the start of `s` as sscanf's `%u`
/// (`radix` 10) or `%x` (16) does: after leading white space and a sign,
/// with an optional `0x` for hexadecimal, up to the first byte that is
/// no digit. As glibc, a value too big is `u64::MAX` and a minus sign
/// negates, and the result is cut to 32 bits. Returns the number and
/// the bytes after it, None without a digit.
pub fn scan_u32(s: &[u8], radix: u32) -> Option<(u32, &[u8])> {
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
    Some((value as u32, &s[digits..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_stay_as_they_are() {
        let name = ByteText(b"a\xffb".to_vec());
        assert_eq!(text_bytes(format_args!("table {name} doesn't exist")), b"table a\xffb doesn't exist");
    }

    #[test]
    fn scan_u32_reads_like_sscanf() {
        assert_eq!(scan_u32(b"5", 10).map(|(n, _)| n), Some(5));
        assert_eq!(scan_u32(b"  12x", 10), Some((12, &b"x"[..])));
        assert_eq!(scan_u32(b"+3", 10).map(|(n, _)| n), Some(3));
        assert_eq!(scan_u32(b"-1", 10).map(|(n, _)| n), Some(u32::MAX));
        // A value past 32 bits keeps its low 32 bits, as in C.
        assert_eq!(scan_u32(b"4294967296", 10).map(|(n, _)| n), Some(0));
        assert_eq!(scan_u32(b"", 10), None);
        assert_eq!(scan_u32(b"x1", 10), None);
        assert_eq!(scan_u32(b"-", 10), None);
        assert_eq!(scan_u32(b"0x1f", 16).map(|(n, _)| n), Some(31));
    }

    #[test]
    fn outside_they_show_as_text() {
        let name = ByteText(b"a\xffb".to_vec());
        assert_eq!(format!("{name}"), "a\u{fffd}b");
        assert!(!write_raw(b"x"));
    }

    #[test]
    fn errors_render_through_display() {
        #[derive(Debug, thiserror::Error)]
        #[error("no buffer {0}")]
        struct NoBuffer(ByteText);
        let error: Box<dyn std::error::Error> = Box::new(NoBuffer(ByteText(b"q\xfe".to_vec())));
        assert_eq!(text_bytes(format_args!("{error}")), b"no buffer q\xfe");
    }

    #[test]
    fn renders_nest() {
        let inner = ByteText(b"\xff".to_vec());
        let outer = ByteText(text_bytes(format_args!("<{inner}>")));
        assert_eq!(text_bytes(format_args!("[{outer}]")), b"[<\xff>]");
    }
}
