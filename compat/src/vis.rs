// Copyright (c) 1989, 1993
// The Regents of the University of California.  All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
// 1. Redistributions of source code must retain the above copyright
//    notice, this list of conditions and the following disclaimer.
// 2. Redistributions in binary form must reproduce the above copyright
//    notice, this list of conditions and the following disclaimer in the
//    documentation and/or other materials provided with the distribution.
// 3. Neither the name of the University nor the names of its contributors
//    may be used to endorse or promote products derived from this software
//    without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE REGENTS AND CONTRIBUTORS ``AS IS'' AND
// ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
// IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
// ARE DISCLAIMED.  IN NO EVENT SHALL THE REGENTS OR CONTRIBUTORS BE LIABLE
// FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
// DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
// OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
// HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
// LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
// OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
// SUCH DAMAGE.
use core::ffi::c_int;

// documentation from vis(3bsd)
bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    pub struct vis_flags: i32 {
        /// Use a three digit octal sequence. The form is '\ddd' where each 'd' represents an octal
        /// digit.
        ///
        /// tmux-rs considers this flag to be set unconditionally.
        const VIS_OCTAL   = 0x0001;

        /// Use C-style backslash sequences to represent standard non-printable characters.
        /// The following sequences are used to represent the indicated characters:
        /// \a - BEL (007)
        /// \b - BS  (010)
        /// \t - HT  (011)
        /// \n - NL  (012)
        /// \v - VT  (013)
        /// \f - NP  (014)
        /// \r - CR  (015)
        /// \s - SP  (040)
        /// \0 - NUL (000)
        ///
        /// tmux-rs considers this flag to be set unconditionally.
        const VIS_CSTYLE  = 0x0002;

        /// encode space
        const VIS_SP      = 0x0004;

        /// encode tab
        const VIS_TAB     = 0x0008;

        /// encode newline
        const VIS_NL      = 0x0010;

        /// inhibit the doubling of backslashes and the backslash before the default format
        /// (that is, control characters are represented by ‘^C’ and meta characters as ‘M-C’).
        /// with this flag set, the encoding is ambiguous and non-invertible.
        const VIS_NOSLASH = 0x0040;

        /// only encode "unsafe" characters: backspace, bell and carriage
        /// return are kept as they are.
        ///
        /// Only used without VIS_OCTAL and VIS_CSTYLE.
        const VIS_SAFE    = 0x0020;

        /// encode double quote
        const VIS_DQ      = 0x0200;
    }
}

/// copies into dst a string which represents the character c. If c needs no encoding, it is copied in unaltered.
/// The string is null terminated, and a pointer to the end of the string is returned.
pub unsafe fn vis_(dst: *mut u8, c: c_int, flag: vis_flags, nextc: c_int) -> *mut u8 {
    unsafe {
        match c as u8 {
            b'\0' if !matches!(nextc as u8, b'0'..=b'7') => encode_cstyle(dst, b'0'),
            b'\t' if flag.intersects(vis_flags::VIS_TAB) => encode_cstyle(dst, b't'),
            b'\n' if flag.intersects(vis_flags::VIS_NL) => encode_cstyle(dst, b'n'),
            b'\\' if !flag.intersects(vis_flags::VIS_NOSLASH) => encode_cstyle(dst, b'\\'),
            b'"' if flag.intersects(vis_flags::VIS_DQ) => encode_cstyle(dst, b'"'),
            7..9 | 11..14 => {
                const CSTYLE: [u8; 7] = [b'a', b'b', 0, 0, b'v', b'f', b'r'];
                encode_cstyle(dst, CSTYLE[c as usize - 7])
            }
            0..7 | 14..32 | 127.. => encode_octal(dst, c),
            _ => encode_passthrough(dst, c),
        }
    }
}

pub fn vis__(dst: &mut Vec<u8>, c: c_int, flag: vis_flags, nextc: c_int) {
    if !flag.intersects(vis_flags::VIS_OCTAL | vis_flags::VIS_CSTYLE) {
        vis_caret(dst, c as u8, flag);
        return;
    }
    match c as u8 {
        b'\0' if !matches!(nextc as u8, b'0'..=b'7') => encode_cstyle_(dst, b'0'),
        b'\t' if flag.intersects(vis_flags::VIS_TAB) => encode_cstyle_(dst, b't'),
        b'\n' if flag.intersects(vis_flags::VIS_NL) => encode_cstyle_(dst, b'n'),
        b'\\' if !flag.intersects(vis_flags::VIS_NOSLASH) => encode_cstyle_(dst, b'\\'),
        b'"' if flag.intersects(vis_flags::VIS_DQ) => encode_cstyle_(dst, b'"'),
        7..9 | 11..14 => {
            const CSTYLE: [u8; 7] = [b'a', b'b', 0, 0, b'v', b'f', b'r'];
            encode_cstyle_(dst, CSTYLE[c as usize - 7]);
        }
        0..7 | 14..32 | 127.. => encode_octal_(dst, c),
        _ => encode_passthrough_(dst, c),
    }
}

/// OpenBSD vis(3) without VIS_OCTAL and VIS_CSTYLE: control characters
/// become ^X, bytes with the top bit set M-x or M^X, each with a
/// backslash in front unless VIS_NOSLASH. Space-like bytes (0x20 and
/// 0xa0) that need encoding are octal. Only ASCII counts as printable,
/// since callers pass valid UTF-8 through before calling this.
fn vis_caret(dst: &mut Vec<u8>, c: u8, flag: vis_flags) {
    let graph = c.is_ascii_graphic();
    let visible = graph
        || (!flag.intersects(vis_flags::VIS_SP) && c == b' ')
        || (!flag.intersects(vis_flags::VIS_TAB) && c == b'\t')
        || (!flag.intersects(vis_flags::VIS_NL) && c == b'\n')
        || (flag.intersects(vis_flags::VIS_SAFE) && matches!(c, 0x08 | 0x07 | b'\r'));
    if visible {
        if (c == b'"' && flag.intersects(vis_flags::VIS_DQ))
            || (c == b'\\' && !flag.intersects(vis_flags::VIS_NOSLASH))
        {
            dst.push(b'\\');
        }
        dst.push(c);
        return;
    }
    if c & 0x7f == b' ' {
        encode_octal_(dst, i32::from(c));
        return;
    }
    if !flag.intersects(vis_flags::VIS_NOSLASH) {
        dst.push(b'\\');
    }
    let mut c = c;
    if c & 0x80 != 0 {
        c &= 0x7f;
        dst.push(b'M');
    }
    if c.is_ascii_control() {
        dst.push(b'^');
        dst.push(if c == 0x7f { b'?' } else { c + b'@' });
    } else {
        dst.push(b'-');
        dst.push(c);
    }
}

#[inline]
unsafe fn encode_passthrough(dst: *mut u8, ch: i32) -> *mut u8 {
    unsafe {
        *dst = ch as u8;
        *dst.add(1) = b'\0';
        dst.add(1)
    }
}

#[inline]
fn encode_passthrough_(dst: &mut Vec<u8>, ch: i32) {
    dst.push(ch as u8);
}

#[inline]
unsafe fn encode_cstyle(dst: *mut u8, ch: u8) -> *mut u8 {
    unsafe {
        *dst = b'\\';
        *dst.add(1) = ch;
        *dst.add(2) = b'\0';
        dst.add(2)
    }
}

#[inline]
fn encode_cstyle_(dst: &mut Vec<u8>, ch: u8) {
    dst.push(b'\\');
    dst.push(ch);
}

#[inline]
unsafe fn encode_octal(dst: *mut u8, c: i32) -> *mut u8 {
    unsafe {
        let c = c as u8;
        let ones_place = c % 8;
        let eights_place = (c / 8) % 8;
        let sixty_four_place = c / 64;
        *dst = b'\\';
        *dst.add(1) = sixty_four_place + b'0';
        *dst.add(2) = eights_place + b'0';
        *dst.add(3) = ones_place + b'0';
        *dst.add(4) = b'\0';
        dst.add(4)
    }
}

fn encode_octal_(dst: &mut Vec<u8>, c: i32) {
    let c = c as u8;
    let ones_place = c % 8;
    let eights_place = (c / 8) % 8;
    let sixty_four_place = c / 64;
    dst.push(b'\\');
    dst.push(sixty_four_place + b'0');
    dst.push(eights_place + b'0');
    dst.push(ones_place + b'0');
}

pub unsafe fn strvis(mut dst: *mut u8, mut src: *const u8, flag: vis_flags) -> i32 {
    unsafe {
        let start = dst;

        while *src != 0 {
            dst = vis_(dst, *src as i32, flag, *src.add(1) as i32);
            src = src.add(1);
        }
        *dst = 0;

        dst.offset_from(start) as i32
    }
}

/// `src` with its characters encoded as [`vis__`] does (BSD's `stravis`,
/// without the allocation). `src` ends at a NUL if it has one.
pub fn stravis_bytes(src: &[u8], flag: vis_flags) -> Vec<u8> {
    let end = src.iter().position(|&b| b == 0).unwrap_or(src.len());
    let src = &src[..end];
    let mut out = Vec::with_capacity(src.len());
    for (i, &c) in src.iter().enumerate() {
        let next = src.get(i + 1).copied().unwrap_or(0);
        vis__(&mut out, c_int::from(c), flag, c_int::from(next));
    }
    out
}

/// `src` with its characters encoded as [`vis__`] does, cut so that the
/// result with a NUL would fit a buffer of `dlen` bytes (OpenBSD's
/// `strnvis`). A character whose encoding does not fit any more ends
/// the result, so an encoding is never cut in two. `src` ends at a NUL
/// if it has one.
pub fn strnvis_bytes(src: &[u8], dlen: usize, flag: vis_flags) -> Vec<u8> {
    let end = src.iter().position(|&b| b == 0).unwrap_or(src.len());
    let src = &src[..end];
    let room = dlen.saturating_sub(1);
    let mut out = Vec::new();
    let mut one = Vec::new();
    for (i, &c) in src.iter().enumerate() {
        one.clear();
        let next = src.get(i + 1).copied().unwrap_or(0);
        vis__(&mut one, c_int::from(c), flag, c_int::from(next));
        if out.len() + one.len() > room {
            break;
        }
        out.extend_from_slice(&one);
    }
    out
}

pub unsafe fn vis(dst: *mut u8, c: c_int, flag: vis_flags, nextc: c_int) -> *mut u8 {
    unsafe { vis_(dst, c, flag, nextc) }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_vis() {
        let mut c_dst_arr: [u8; 16] = [0; 16];
        let mut rs_dst_arr: [u8; 16] = [0; 16];

        let c_dst = &raw mut c_dst_arr as *mut u8;
        let rs_dst = &raw mut rs_dst_arr as *mut u8;

        unsafe {
            for f1 in [
                vis_flags::VIS_OCTAL,
                vis_flags::VIS_CSTYLE,
                vis_flags::VIS_OCTAL | vis_flags::VIS_CSTYLE,
            ] {
                for f2 in [
                    vis_flags::VIS_TAB | vis_flags::VIS_NL,
                    vis_flags::VIS_TAB,
                    vis_flags::VIS_NL,
                    vis_flags::VIS_DQ,
                    vis_flags::VIS_NOSLASH,
                ] {
                    for ch in 0..=u8::MAX {
                        for nextc in [b'\0' as i32, b'0' as i32] {
                            let flag = f1 | f2;
                            let rs_out = vis_(rs_dst, ch as i32, flag, nextc);
                            let c_out = vis(c_dst, ch as i32, flag, nextc);

                            assert_eq!(
                                c_dst_arr,
                                rs_dst_arr,
                                "mismatch when encoding vis(_, _, _, {ch}) => {} != {}",
                                std::ffi::CStr::from_ptr(c_dst.cast()).to_string_lossy(),
                                std::ffi::CStr::from_ptr(rs_dst.cast()).to_string_lossy()
                            );

                            assert_eq!(rs_out.offset_from(rs_dst), c_out.offset_from(c_dst));

                            c_dst_arr.fill(0);
                            rs_dst_arr.fill(0);
                        }
                    }
                }
            }
        }
    }

    /// The form tmux 3.8 pastes with (VIS_SAFE | VIS_NOSLASH), checked
    /// against OpenBSD's vis.c by hand.
    #[test]
    fn caret_form() {
        let vis = |c: u8, flag: vis_flags| {
            let mut out = Vec::new();
            vis__(&mut out, i32::from(c), flag, 0);
            out
        };
        let paste = vis_flags::VIS_SAFE | vis_flags::VIS_NOSLASH;
        let cases: [(u8, &[u8]); 13] = [
            (b'a', b"a"),
            (b'\\', b"\\"),
            (b' ', b" "),
            (b'\t', b"\t"),
            (b'\n', b"\n"),
            (b'\r', b"\r"),
            (0x07, b"\x07"),
            (0x08, b"\x08"),
            (0x01, b"^A"),
            (0x1b, b"^["),
            (0x7f, b"^?"),
            (0xe9, b"M-i"),
            (0xa0, b"\\240"),
        ];
        for (c, expected) in cases {
            assert_eq!(vis(c, paste), expected, "{c:#x}");
        }
        assert_eq!(vis(0xff, paste), b"M^?");
        assert_eq!(vis(0x01, vis_flags::empty()), b"\\^A");
        assert_eq!(vis(b'\\', vis_flags::empty()), b"\\\\");
        assert_eq!(
            vis(0x0d, vis_flags::empty()),
            b"\\^M",
            "\\r without VIS_SAFE"
        );
        assert_eq!(
            vis(b'\t', vis_flags::VIS_TAB | vis_flags::VIS_NOSLASH),
            b"^I"
        );
    }
}

#[cfg(test)]
mod strnvis_tests {
    use super::*;

    #[test]
    fn stravis_bytes_matches_strvis() {
        // Every byte but NUL, each followed by every other, so the
        // encodings that look at the next character are covered too.
        let src: Vec<u8> = (1..=u8::MAX)
            .chain((1..=u8::MAX).rev())
            .chain(*b"0a\\")
            .collect();
        for flag in [
            vis_flags::VIS_OCTAL | vis_flags::VIS_CSTYLE | vis_flags::VIS_TAB | vis_flags::VIS_NL,
            vis_flags::VIS_OCTAL | vis_flags::VIS_DQ,
            vis_flags::VIS_CSTYLE | vis_flags::VIS_NOSLASH,
        ] {
            let mut c_src = src.clone();
            c_src.push(0);
            let mut dst = vec![0u8; 4 * c_src.len()];
            // SAFETY: c_src is NUL terminated and dst has room for four
            // bytes for each of its characters.
            let len = unsafe { strvis(dst.as_mut_ptr(), c_src.as_ptr(), flag) };
            assert_eq!(
                stravis_bytes(&src, flag),
                dst[..len as usize],
                "{:#x}",
                flag.bits()
            );
        }
        assert_eq!(
            stravis_bytes(b"a\tb\0c", vis_flags::VIS_CSTYLE | vis_flags::VIS_TAB),
            b"a\\tb"
        );
    }

    #[test]
    fn strnvis_bytes_cuts_at_a_whole_character() {
        let flag = vis_flags::VIS_OCTAL | vis_flags::VIS_CSTYLE;
        // An escape is four bytes encoded.
        assert_eq!(strnvis_bytes(b"\x1b[m", 128, flag), b"\\033[m");
        assert_eq!(strnvis_bytes(b"ab\x1b[m", 7, flag), b"ab\\033");
        assert_eq!(strnvis_bytes(b"ab\x1b[m", 6, flag), b"ab");
        assert_eq!(strnvis_bytes(b"abc", 3, flag), b"ab");
        assert_eq!(strnvis_bytes(b"abc", 1, flag), b"");
        assert_eq!(strnvis_bytes(b"abc", 0, flag), b"");
        assert_eq!(strnvis_bytes(b"ab\0cd", 10, flag), b"ab");
    }
}
