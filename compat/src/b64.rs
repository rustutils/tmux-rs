// https://www.rfc-editor.org/rfc/rfc4648

/// Decodes base64 from `src` into `dst`, as the BSD `b64_pton` that C tmux
/// uses.
///
/// White space anywhere is skipped and `=` padding is accepted. Returns the
/// number of bytes stored, None when the input is not valid base64 or does not
/// fit.
pub fn b64_decode(src: &[u8], dst: &mut [u8]) -> Option<usize> {
    pton(src, dst).ok()
}

/// Encodes `src` as base64 with padding, as the BSD `b64_ntop` does.
pub fn b64_encode(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 * src.len().div_ceil(3));
    for chunk in src.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(ALPHABET[usize::from(b[0] >> 2)]);
        out.push(ALPHABET[usize::from((b[0] & 0x03) << 4 | b[1] >> 4)]);
        if chunk.len() > 1 {
            out.push(ALPHABET[usize::from((b[1] & 0x0f) << 2 | b[2] >> 6)]);
        } else {
            out.push(PAD);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[usize::from(b[2] & 0x3f)]);
        } else {
            out.push(PAD);
        }
    }
    out
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const PAD: u8 = b'=';

/// Value of a base64 character, or None if it is not one.
fn value(ch: u8) -> Option<u8> {
    ALPHABET.iter().position(|&a| a == ch).map(|v| v as u8)
}

/// C `isspace` in the C locale.
fn is_space(ch: u8) -> bool {
    matches!(ch, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

/// Decode `src` into `dst`, a port of the BSD `b64_pton` state machine.
/// Returns the number of bytes written.
fn pton(src: &[u8], dst: &mut [u8]) -> Result<usize, ()> {
    let mut state = 0;
    let mut tarindex = 0;
    let mut it = src.iter().copied();
    let mut pad = false;

    for ch in it.by_ref() {
        if is_space(ch) {
            continue;
        }
        if ch == PAD {
            pad = true;
            break;
        }
        let v = value(ch).ok_or(())?;
        if tarindex >= dst.len() {
            return Err(());
        }
        match state {
            0 => {
                dst[tarindex] = v << 2;
                state = 1;
            }
            1 => {
                dst[tarindex] |= v >> 4;
                let nextbyte = (v & 0x0f) << 4;
                if tarindex + 1 < dst.len() {
                    dst[tarindex + 1] = nextbyte;
                } else if nextbyte != 0 {
                    return Err(());
                }
                tarindex += 1;
                state = 2;
            }
            2 => {
                dst[tarindex] |= v >> 2;
                let nextbyte = (v & 0x03) << 6;
                if tarindex + 1 < dst.len() {
                    dst[tarindex + 1] = nextbyte;
                } else if nextbyte != 0 {
                    return Err(());
                }
                tarindex += 1;
                state = 3;
            }
            _ => {
                dst[tarindex] |= v;
                tarindex += 1;
                state = 0;
            }
        }
    }

    if !pad {
        // Ended at the end of the input: no partial byte may be left.
        return if state == 0 { Ok(tarindex) } else { Err(()) };
    }

    // A pad character: one byte of information after two characters (needs
    // a second =), two bytes after three. Only whitespace may follow.
    match state {
        2 => {
            let next = it.by_ref().find(|&ch| !is_space(ch));
            if next != Some(PAD) {
                return Err(());
            }
        }
        3 => {}
        _ => return Err(()),
    }
    if it.any(|ch| !is_space(ch)) {
        return Err(());
    }
    // The bits past the last full byte must be zero.
    if tarindex < dst.len() && dst[tarindex] != 0 {
        return Err(());
    }
    Ok(tarindex)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decode with a target of `size` bytes, None on error.
    fn decode(input: &std::ffi::CStr, size: usize) -> Option<Vec<u8>> {
        let mut out = vec![0u8; size];
        let n = b64_decode(input.to_bytes(), &mut out)?;
        out.truncate(n);
        Some(out)
    }

    #[test]
    fn encode_pads_as_ntop_does() {
        assert_eq!(b64_encode(b""), b"");
        assert_eq!(b64_encode(b"M"), b"TQ==");
        assert_eq!(b64_encode(b"Ma"), b"TWE=");
        assert_eq!(b64_encode(b"Man"), b"TWFu");
        assert_eq!(b64_encode(b"hello world!"), b"aGVsbG8gd29ybGQh");
        assert_eq!(b64_encode(&[0xfb, 0xff, 0xbf, 0x00]), b"+/+/AA==");
    }

    #[test]
    fn pton_full_groups() {
        assert_eq!(decode(c"TWFu", 3).as_deref(), Some(&b"Man"[..]));
        assert_eq!(
            decode(c"aGVsbG8gd29ybGQh", 12).as_deref(),
            Some(&b"hello world!"[..])
        );
    }

    #[test]
    fn pton_accepts_digits_and_symbols() {
        // "\xfb\xff\xbf" encodes with + and /, "09" with digits.
        assert_eq!(decode(c"+/+/", 3).as_deref(), Some(&[0xfb, 0xff, 0xbf][..]));
        assert_eq!(decode(c"MDk=", 3).as_deref(), Some(&b"09"[..]));
    }

    #[test]
    fn pton_padding() {
        assert_eq!(decode(c"TWE=", 2).as_deref(), Some(&b"Ma"[..]));
        assert_eq!(decode(c"TQ==", 1).as_deref(), Some(&b"M"[..]));
        assert_eq!(decode(c"aGVsbG8=", 6).as_deref(), Some(&b"hello"[..]));
        assert_eq!(decode(c"TQ= =  ", 3).as_deref(), Some(&b"M"[..]));
    }

    #[test]
    fn pton_skips_whitespace() {
        assert_eq!(decode(c" TW\nFu\t", 3).as_deref(), Some(&b"Man"[..]));
    }

    #[test]
    fn pton_rejects_invalid() {
        assert_eq!(decode(c"****", 3), None);
        // Missing padding leaves a partial byte.
        assert_eq!(decode(c"aGVsbG", 6), None);
        // = in the first or second position of a group.
        assert_eq!(decode(c"=AAA", 3), None);
        assert_eq!(decode(c"T===", 3), None);
        // Single = after two characters needs a second one.
        assert_eq!(decode(c"TQ=", 3), None);
        // Data after the padding.
        assert_eq!(decode(c"TQ==TQ==", 6), None);
        // Non-zero bits after the last byte.
        assert_eq!(decode(c"TR==", 3), None);
    }

    #[test]
    fn pton_rejects_too_small_target() {
        assert_eq!(decode(c"TWFu", 2), None);
        assert_eq!(decode(c"aGVsbG8=", 4), None);
    }

    #[test]
    fn round_trip() {
        for data in [&b""[..], b"M", b"Ma", b"Man", b"hello world!"] {
            let enc = b64_encode(data);
            assert_eq!(enc.len(), data.len().div_ceil(3) * 4);
            let mut dec = vec![0u8; data.len().max(1) + 2];
            let m = b64_decode(&enc, &mut dec).unwrap();
            assert_eq!(&dec[..m], data);
        }
    }
}
