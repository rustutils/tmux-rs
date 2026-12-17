// Copyright (c) 1989, 1993
// The Regents of the University of California.  All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
// 1. Redistributions of source code must retain the above copyright notice,
//    this list of conditions and the following disclaimer.
// 2. Redistributions in binary form must reproduce the above copyright notice,
//    this list of conditions and the following disclaimer in the documentation
//    and/or other materials provided with the distribution.
// 3. Neither the name of the University nor the names of its contributors may
//    be used to endorse or promote products derived from this software without
//    specific prior written permission.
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

/// One step of decoding vis text: the state machine of unvis(3).
/// `cp` is the byte being built, `state` the decoder's state and `end`
/// marks the end of the text. Returns 1 when `cp` is a decoded byte, 2
/// when it is one and `c` has to be decoded again, 0 or 3 when there is
/// nothing yet and -1 when the text is not valid.
fn unvis_step(cp: &mut u8, c: u8, state: &mut i32, end: bool) -> i32 {
    if end {
        if *state == 5 || *state == 6 {
            *state = 0;
            return 1;
        }
        return if *state == 0 { 3 } else { -1 };
    }
    match *state {
        // Normal text: a backslash starts an escape.
        0 => {
            *cp = 0;
            if c == b'\\' {
                *state = 1;
                return 0;
            }
            *cp = c;
            1
        }
        // After a backslash.
        1 => {
            let decoded = match c {
                b'\\' => c,
                b'0'..=b'7' => {
                    *cp = c - b'0';
                    *state = 5;
                    return 0;
                }
                b'M' => {
                    *cp = 0o200;
                    *state = 2;
                    return 0;
                }
                b'^' => {
                    *state = 4;
                    return 0;
                }
                b'n' => b'\n',
                b'r' => b'\r',
                b'b' => 0x08,
                b'a' => 0x07,
                b'v' => 0x0b,
                b't' => b'\t',
                b'f' => 0x0c,
                b's' => b' ',
                b'E' => 0x1b,
                // An escaped newline or $ is nothing.
                b'\n' | b'$' => {
                    *state = 0;
                    return 3;
                }
                _ => {
                    *state = 0;
                    return -1;
                }
            };
            *cp = decoded;
            *state = 0;
            1
        }
        // After \M: - or ^.
        2 => match c {
            b'-' => {
                *state = 3;
                0
            }
            b'^' => {
                *state = 4;
                0
            }
            _ => {
                *state = 0;
                -1
            }
        },
        // After \M-: the byte with its meta bit.
        3 => {
            *state = 0;
            *cp |= c;
            1
        }
        // After ^: a control character, ? for DEL.
        4 => {
            *cp |= if c == b'?' { 0o177 } else { c & 0o37 };
            *state = 0;
            1
        }
        // The second and third digits of an octal escape.
        5 | 6 => {
            let first = *state == 5;
            *state = 0;
            if (b'0'..=b'7').contains(&c) {
                *cp = (*cp << 3) + (c - b'0');
                if first {
                    *state = 6;
                    return 0;
                }
                return 1;
            }
            2
        }
        _ => {
            *state = 0;
            -1
        }
    }
}

/// Decodes vis text (`strunvis`): `\\E` is an escape, `\\033` an octal
/// byte, `^C` a control character and so on. None when the text is not
/// valid. `src` ends at a NUL if it has one.
pub fn strunvis_bytes(src: &[u8]) -> Option<Vec<u8>> {
    let end = src.iter().position(|&b| b == 0).unwrap_or(src.len());
    let mut out = Vec::with_capacity(end);
    let (mut cp, mut state) = (0u8, 0);
    for &c in &src[..end] {
        loop {
            match unvis_step(&mut cp, c, &mut state, false) {
                1 => {
                    out.push(cp);
                    break;
                }
                // Decoded, and c starts the next byte.
                2 => out.push(cp),
                0 | 3 => break,
                _ => return None,
            }
        }
    }
    if unvis_step(&mut cp, 0, &mut state, true) == 1 {
        out.push(cp);
    }
    Some(out)
}

#[cfg(test)]
mod strunvis_tests {
    use super::*;

    #[test]
    fn strunvis_bytes_decodes_vis_text() {
        assert_eq!(
            strunvis_bytes(b"\\E[2 q").as_deref(),
            Some(&b"\x1b[2 q"[..])
        );
        assert_eq!(
            strunvis_bytes(b"\\033]7;\\a").as_deref(),
            Some(&b"\x1b]7;\x07"[..])
        );
        assert_eq!(strunvis_bytes(b"plain").as_deref(), Some(&b"plain"[..]));
        assert_eq!(strunvis_bytes(b"").as_deref(), Some(&b""[..]));
    }

    #[test]
    fn strunvis_bytes_takes_meta_control_and_octal_escapes() {
        assert_eq!(
            strunvis_bytes(b"\\M-a\\M^A\\^?\\^A").as_deref(),
            Some(&b"\xe1\x81\x7f\x01"[..])
        );
        // An octal escape ends after three digits or at a byte that is no
        // digit, which then stands for itself.
        assert_eq!(
            strunvis_bytes(b"\\0123\\12x\\7").as_deref(),
            Some(&b"\n3\nx\x07"[..])
        );
        // An escaped newline or $ is nothing, a NUL ends the text.
        assert_eq!(
            strunvis_bytes(b"a\\\nb\\$c\0d").as_deref(),
            Some(&b"abc"[..])
        );
        // A backslash at the end is dropped, an unknown escape is invalid.
        assert_eq!(strunvis_bytes(b"a\\").as_deref(), Some(&b"a"[..]));
        assert_eq!(strunvis_bytes(b"\\q"), None);
        assert_eq!(strunvis_bytes(b"\\Mx"), None);
    }
}
