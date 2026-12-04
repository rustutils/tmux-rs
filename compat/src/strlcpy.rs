/// The `strlcpy()` function copies up to size - 1 characters from the
/// NUL-terminated string src to dst, NUL-terminating the result unless
/// size is 0. It returns the length of src, so a result of size or more
/// means src was cut.
///
/// # Safety
///
/// src must be a NUL-terminated string and dst valid for size bytes.
pub unsafe fn strlcpy(dst: *mut u8, src: *const u8, siz: usize) -> usize {
    unsafe {
        let src = core::slice::from_raw_parts(src, libc::strlen(src.cast()));
        copy(core::slice::from_raw_parts_mut(dst, siz), src)
    }
}

/// strlcpy into all of `dst`.
pub fn copy(dst: &mut [u8], src: &[u8]) -> usize {
    if let Some(last) = dst.len().checked_sub(1) {
        let n = src.len().min(last);
        dst[..n].copy_from_slice(&src[..n]);
        dst[n] = b'\0';
    }
    src.len()
}

#[cfg(test)]
mod tests {
    use super::copy;

    /// Copies `src` into a buffer of 8 bytes with `size` as the size and
    /// a guard byte after it, returning the result, the buffer and the
    /// guard.
    fn copy_into(src: &[u8], size: usize) -> (usize, [u8; 8], u8) {
        let mut buf = [0xaau8; 9];
        let n = copy(&mut buf[..size], src);
        (n, buf[..8].try_into().unwrap(), buf[size])
    }

    #[test]
    fn fits() {
        let (n, buf, _) = copy_into(b"abc", 8);
        assert_eq!(n, 3);
        assert_eq!(&buf[..4], b"abc\0");
    }

    /// A string as long as the buffer is cut to size - 1 and nothing is
    /// written after the buffer.
    #[test]
    fn cut_and_nothing_written_past_the_end() {
        let (n, buf, guard) = copy_into(b"abcdefgh", 8);
        assert_eq!(n, 8);
        assert_eq!(&buf, b"abcdefg\0");
        let (n, buf, guard8) = copy_into(b"abcdefghijkl", 8);
        assert_eq!(n, 12);
        assert_eq!(&buf, b"abcdefg\0");
        assert_eq!((guard, guard8), (0xaa, 0xaa));
    }

    #[test]
    fn size_zero_writes_nothing() {
        let (n, buf, _) = copy_into(b"abc", 0);
        assert_eq!(n, 3);
        assert_eq!(buf[0], 0xaa);
    }
}
