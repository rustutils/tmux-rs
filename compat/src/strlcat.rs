/// The `strlcat()` function appends the NUL-terminated string src to the
/// end of dst. It will append at most size - strlen(dst) - 1 bytes,
/// NUL-terminating the result. It returns the length of the string it
/// tried to make, so a result of size or more means src was cut. When
/// dst has no NUL in its first size bytes, nothing is written and the
/// result is size plus the length of src.
///
/// # Safety
///
/// src must be a NUL-terminated string and dst valid for size bytes.
pub unsafe fn strlcat(dst: *mut u8, src: *const u8, size: usize) -> usize {
    unsafe {
        let src = core::slice::from_raw_parts(src, libc::strlen(src.cast()));
        append(core::slice::from_raw_parts_mut(dst, size), src)
    }
}

/// strlcat for a Rust string.
///
/// # Safety
///
/// dst must be valid for size bytes.
pub unsafe fn strlcat_(dst: *mut u8, src: &str, size: usize) -> usize {
    append(
        unsafe { core::slice::from_raw_parts_mut(dst, size) },
        src.as_bytes(),
    )
}

/// strlcat onto the string in `dst`, which is the whole buffer.
pub fn append(dst: &mut [u8], src: &[u8]) -> usize {
    let Some(dst_len) = dst.iter().position(|&b| b == 0) else {
        return dst.len() + src.len();
    };
    let n = src.len().min(dst.len() - dst_len - 1);
    dst[dst_len..dst_len + n].copy_from_slice(&src[..n]);
    dst[dst_len + n] = b'\0';
    dst_len + src.len()
}

#[cfg(test)]
mod tests {
    use super::append;

    /// Appends `src` to `start` in a buffer of 8 bytes with `size` as the
    /// size and a guard byte after it.
    fn cat(start: &[u8], src: &[u8], size: usize) -> (usize, [u8; 8], u8) {
        let mut buf = [0xaau8; 9];
        buf[..start.len()].copy_from_slice(start);
        let n = append(&mut buf[..size], src);
        (n, buf[..8].try_into().unwrap(), buf[size])
    }

    #[test]
    fn fits() {
        let (n, buf, _) = cat(b"ab\0", b"cd", 8);
        assert_eq!(n, 4);
        assert_eq!(&buf[..5], b"abcd\0");
    }

    /// A cut is seen in the result, and nothing is written after the
    /// buffer, also when it is full already.
    #[test]
    fn cut_and_full() {
        let (n, buf, guard) = cat(b"abcd\0", b"efghij", 8);
        assert_eq!(n, 10);
        assert_eq!(&buf, b"abcdefg\0");
        assert_eq!(guard, 0xaa);
        let (n, buf, guard) = cat(b"abcdefgh", b"ij", 8);
        assert_eq!(n, 10);
        assert_eq!(&buf, b"abcdefgh");
        assert_eq!(guard, 0xaa);
    }
}
