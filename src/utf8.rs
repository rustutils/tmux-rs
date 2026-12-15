// Copyright (c) 2008 Nicholas Marriott <nicholas.marriott@gmail.com>
//
// Permission u8, copy, modify, and distribute this software for any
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
//! UTF-8 helpers that retain tmux-rs-specific dependencies.
//!
//! The core codec (`utf8_from_data`, `utf8_to_data`, `utf8_set`,
//! `utf8_build_one`, `utf8_copy`, `utf8_cstrhas`, `utf8_width`,
//! `utf8_towc`, `utf8_fromwc`, `utf8_open`, `utf8_append`, `utf8_isvalid`),
//! the intern table, and the data types (`Utf8Data`, `Utf8Char`,
//! `UTF8_SIZE`) live in the `tmux-utf8` crate. They're re-exported here
//! so existing tmux-rs call sites continue to resolve via `crate::`.
//!
//! What stays in this file:
//!
//! - **vis-escape helpers** (`utf8_strvis`, `utf8_stravis`, `utf8_sanitize`):
//!   they depend on `compat::vis` (the tmux-rs internal escaper) and
//!   aren't part of the Unicode core.
//! - **byte string helpers**: `utf8_decode` (C's `utf8_fromcstr`, as a
//!   `Vec`) and `utf8_cstrwidth_`.

use crate::*;

// Re-export the core utf8 surface from `tmux-utf8`. External call sites
// now use the safe method API (`Utf8Data::single`, `.encode()`, etc.).
// The freestanding underscore-prefix fns are kept only for use inside
// this file's own vis and cstring helpers.
pub(crate) use tmux_utf8::{Utf8Data, Utf8State, utf8_set};
#[cfg(fuzzing)]
use tmux_utf8::{utf8_append, utf8_open};

// ---------------------------------------------------------------
// vis-escape helpers
//
// These format a byte string for safe display, clipboard and log use,
// escaping control chars according to vis(3) flags. They walk the
// input in UTF-8 steps (so multi-byte characters stay intact) and
// emit one vis-escaped output byte at a time via the local vis()
// wrapper.
// ---------------------------------------------------------------

// `utf8_strvis` (buf-writing variant) has been removed. It was the
// only caller writing into a pre-allocated C-style buffer and returning
// a length. The remaining vis helpers (`utf8_stravis`, `utf8_stravisx` and
// `utf8_stravis_`) cover every shape we actually use.

/// Walk `src` as UTF-8 and append each character to `dst`, escaping
/// non-printable bytes per the vis(3) flags. Complete multi-byte
/// sequences pass through unchanged, and malformed bytes are individually
/// vis-escaped. The `VIS_DQ` flag additionally backslash-escapes `$`
/// before an identifier-start character so the output is safe inside
/// double-quoted shell strings.
pub fn utf8_strvis_(dst: &mut Vec<u8>, src: &[u8], flag: vis_flags) {
    let mut ud: Utf8Data = Utf8Data::empty();
    let mut i = 0;
    while i < src.len() {
        let byte = src[i];
        let mut more = ud.open(byte);
        if more == Utf8State::More {
            let mut j = i + 1;
            while j < src.len() && more == Utf8State::More {
                more = ud.append(src[j]);
                j += 1;
            }
            if more == Utf8State::Done {
                dst.extend(ud.initialized_slice());
                i = j;
                continue;
            }
            // Decode failed, so fall through and vis-escape the lead byte.
        }
        let next = if i + 1 < src.len() { src[i + 1] as i32 } else { b'\0' as i32 };
        if flag.intersects(vis_flags::VIS_DQ) && byte == b'$' && i + 1 < src.len() {
            let nb = src[i + 1];
            if nb.is_ascii_alphabetic() || nb == b'_' || nb == b'{' {
                dst.push(b'\\');
            }
            dst.push(b'$');
        } else {
            vis__(dst, byte as i32, flag, next);
        }
        i += 1;
    }
}

/// Unsafe wrapper over [`utf8_stravis_`] for callers that hold a raw
/// NUL-terminated `*const u8`. Returns an owned `Vec<u8>`.
///
/// # Safety
/// `src` must be a valid NUL-terminated byte string.
pub unsafe fn utf8_stravis(src: *const u8, flag: vis_flags) -> Vec<u8> {
    let bytes = unsafe { CStr::from_ptr(src.cast()).to_bytes() };
    utf8_stravis_(bytes, flag)
}

/// Owning counterpart of [`utf8_strvis_`]: allocate a `Vec<u8>`, run
/// the vis-escape pass on `src`, and return the result.
pub fn utf8_stravis_(src: &[u8], flag: vis_flags) -> Vec<u8> {
    let mut buf: Vec<u8> = Vec::with_capacity(4 * (src.len() + 1));
    utf8_strvis_(&mut buf, src, flag);
    buf.shrink_to_fit();
    buf
}

/// Explicit-length variant of [`utf8_stravis`], useful when `src`
/// isn't NUL-terminated (e.g. lives inside an `evbuffer`). Returns an
/// owned `Vec<u8>`.
///
/// # Safety
/// `src` must be valid for `srclen` bytes.
pub unsafe fn utf8_stravisx(src: *const u8, srclen: usize, flag: vis_flags) -> Vec<u8> {
    let bytes = unsafe { std::slice::from_raw_parts(src, srclen) };
    utf8_stravis_(bytes, flag)
}

/// Replace every non-printable byte (and every non-ASCII UTF-8
/// character) in `src` with ASCII underscores. Multi-byte characters
/// collapse to `width` underscores so column layout is preserved.
/// Printable ASCII (0x20..=0x7e) passes through unchanged.
pub fn utf8_sanitize_(src: &[u8]) -> Vec<u8> {
    let mut dst: Vec<u8> = Vec::with_capacity(src.len());
    let mut ud: Utf8Data = Utf8Data::empty();
    let mut i = 0;
    while i < src.len() {
        let byte = src[i];
        let mut more = ud.open(byte);
        if more == Utf8State::More {
            let mut j = i + 1;
            while j < src.len() && more == Utf8State::More {
                more = ud.append(src[j]);
                j += 1;
            }
            if more == Utf8State::Done {
                dst.extend(std::iter::repeat_n(b'_', ud.width as usize));
                i = j;
                continue;
            }
            // Decode failed, so fall through and handle `src[i]` byte-at-a-time.
        }
        if byte > 0x1f && byte < 0x7f {
            dst.push(byte);
        } else {
            dst.push(b'_');
        }
        i += 1;
    }
    dst
}

/// C-string-pointer wrapper around [`utf8_sanitize_`].
///
/// # Safety
/// `src` must be a valid NUL-terminated byte string.
pub unsafe fn utf8_sanitize(src: *const u8) -> Vec<u8> {
    let bytes = unsafe { CStr::from_ptr(src.cast()).to_bytes() };
    utf8_sanitize_(bytes)
}

/// Decodes `s` into characters as C's `utf8_fromcstr` does: a valid
/// UTF-8 sequence is one character, and a byte that does not start one
/// is a character on its own (the bytes after it are read again).
pub fn utf8_decode(s: &[u8]) -> Vec<Utf8Data> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let mut ud = Utf8Data::empty();
        let mut more = ud.open(s[i]);
        if more == Utf8State::More {
            let mut j = i + 1;
            while j < s.len() && more == Utf8State::More {
                more = ud.append(s[j]);
                j += 1;
            }
            if more == Utf8State::Done {
                out.push(ud);
                i = j;
                continue;
            }
        }
        out.push(Utf8Data::single(s[i]));
        i += 1;
    }
    out
}

/// Compute the display width (in terminal columns) of a byte slice,
/// treating complete UTF-8 sequences as their intrinsic width and
/// counting every other printable ASCII byte as 1. Malformed sequences
/// and control bytes (0x00..=0x1f, 0x7f) contribute 0.
pub fn utf8_cstrwidth_(s: &[u8]) -> u32 {
    let mut tmp: Utf8Data = Utf8Data::empty();
    let mut width: u32 = 0;
    let mut i = 0;
    while i < s.len() {
        let byte = s[i];
        let mut more = tmp.open(byte);
        if more == Utf8State::More {
            let mut j = i + 1;
            while j < s.len() && more == Utf8State::More {
                more = tmp.append(s[j]);
                j += 1;
            }
            if more == Utf8State::Done {
                width += tmp.width as u32;
                i = j;
                continue;
            }
            // Decode failed, so fall through and treat `s[i]` singly.
        }
        if byte > 0x1f && byte != 0x7f {
            width += 1;
        }
        i += 1;
    }
    width
}

/// Fuzz-friendly wrapper: feeds arbitrary bytes through the UTF-8 decoder
/// state machine (utf8_open and utf8_append). Pure computation, no side effects.
#[cfg(fuzzing)]
pub fn fuzz_utf8_decode(data: &[u8]) {
    unsafe {
        let mut ud: Utf8Data = std::mem::zeroed();
        let mut in_sequence = false;

        for &byte in data {
            if !in_sequence {
                match utf8_open(&raw mut ud, byte) {
                    Utf8State::More => in_sequence = true,
                    _ => {}
                }
            } else {
                match utf8_append(&raw mut ud, byte) {
                    Utf8State::More => {}
                    _ => in_sequence = false,
                }
            }
        }
    }
}
