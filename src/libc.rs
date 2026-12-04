#![allow(clippy::disallowed_types)]

// reexport everything in libc from this module, then override things we want to change the interface for
pub use ::libc::*;

/// Seconds since the epoch. Our own, shadowing the libc crate's alias,
/// which is deprecated on musl because its width will change there. It is
/// 64 bits on every target tmux-rs builds for (glibc and musl on 64-bit
/// machines, macOS), so it is passed to libc's time functions as it is.
pub type time_t = i64;

unsafe extern "C" {
    pub static mut environ: *mut *mut u8;
    pub fn strsep(_: *mut *mut u8, _delim: *const u8) -> *mut u8;
}

pub unsafe fn free_<T>(p: *mut T) {
    unsafe { ::libc::free(p as *mut c_void) }
}

#[allow(clippy::allow_attributes)]
#[allow(
    clippy::unnecessary_cast,
    reason = "mode_t is u16 on macos so cast is required for some platforms only (should be allow, not expect)"
)]
pub unsafe fn open(path: *const u8, oflag: i32, mode: libc::mode_t) -> i32 {
    unsafe { ::libc::open(path.cast(), oflag, mode as u32) }
}

pub unsafe fn fopen(filename: *const u8, mode: *const u8) -> *mut FILE {
    unsafe { ::libc::fopen(filename.cast(), mode.cast()) }
}

pub unsafe fn fnmatch(pattern: *const u8, name: *const u8, flags: c_int) -> c_int {
    unsafe { ::libc::fnmatch(pattern.cast(), name.cast(), flags) }
}

pub unsafe fn gethostname(name: *mut u8, len: size_t) -> c_int {
    unsafe { ::libc::gethostname(name.cast(), len) }
}

pub unsafe fn memcpy_<T>(dest: *mut T, src: *const T, n: usize) -> *mut T {
    unsafe { ::libc::memcpy(dest as *mut c_void, src as *const c_void, n).cast() }
}

pub unsafe fn memcpy__<T>(dest: *mut T, src: *const T) -> *mut T {
    unsafe { ::libc::memcpy(dest as *mut c_void, src as *const c_void, size_of::<T>()).cast() }
}

pub unsafe fn setlocale(category: i32, locale: *const u8) -> *mut u8 {
    unsafe { ::libc::setlocale(category, locale.cast()).cast() }
}

pub unsafe fn strftime(s: *mut u8, max: usize, format: *const u8, tm: *const tm) -> usize {
    unsafe { ::libc::strftime(s.cast(), max, format.cast(), tm.cast()) }
}

pub unsafe fn strdup(cs: *const u8) -> *mut u8 {
    unsafe { ::libc::strdup(cs.cast()).cast() }
}

pub unsafe fn strndup(cs: *const u8, n: usize) -> *mut u8 {
    unsafe {
        let duplen = strnlen(cs, n);
        let out = malloc(duplen + 1) as *mut u8;

        for i in 0..duplen {
            *out.add(i) = *cs.add(i);
        }
        *out.add(duplen) = 0;

        out
    }
}

pub unsafe fn strlen(cs: *const u8) -> usize {
    unsafe { ::libc::strlen(cs.cast()) }
}

pub unsafe fn strnlen(cs: *const u8, maxlen: usize) -> usize {
    unsafe { ::libc::strnlen(cs.cast(), maxlen) }
}

pub unsafe fn strcspn(cs: *const u8, ct: *const u8) -> usize {
    unsafe { ::libc::strcspn(cs.cast(), ct.cast()) }
}

pub unsafe fn strrchr(cs: *const u8, c: c_int) -> *mut u8 {
    unsafe { ::libc::strrchr(cs.cast(), c).cast() }
}

pub unsafe fn strchr(cs: *const u8, c: i32) -> *mut u8 {
    unsafe { ::libc::strchr(cs.cast(), c).cast() }
}

pub unsafe fn strstr(cs: *const u8, ct: *const u8) -> *mut u8 {
    unsafe { ::libc::strstr(cs.cast(), ct.cast()).cast() }
}

pub unsafe fn strtol(s: *const u8, endp: *mut *mut u8, base: i32) -> i64 {
    unsafe { ::libc::strtol(s.cast(), endp.cast(), base) }
}

pub unsafe fn strtoul(s: *const u8, endp: *mut *mut u8, base: i32) -> u64 {
    unsafe { ::libc::strtoul(s.cast(), endp.cast(), base) }
}

/// The time in seconds, as C's `time(NULL)`. glibc answers it from the
/// vDSO's cached seconds, without reading a clock, so it costs almost
/// nothing even where reading the clock is a system call (the hpet
/// clock source). The queue stamps every item with it, an item for
/// every typed key, and `SystemTime::now` here was a system call per key.
pub fn time(t: *mut time_t) -> time_t {
    assert!(t.is_null());
    // SAFETY: time with a null pointer only returns the time.
    unsafe { ::libc::time(std::ptr::null_mut()) }
}

pub unsafe fn tzset() {
    unsafe extern "C" {
        fn tzset();
    }
    unsafe { tzset() }
}

pub unsafe fn unlink(c: *const u8) -> i32 {
    unsafe { ::libc::unlink(c.cast()) }
}

#[cfg(target_os = "linux")]
macro_rules! errno {
    () => {
        *::libc::__errno_location()
    };
}
#[cfg(target_os = "macos")]
macro_rules! errno {
    () => {
        *::libc::__error()
    };
}
pub(crate) use errno;

// `MB_CUR_MAX`, `wcwidth`, `mbtowc` moved to the `tmux-utf8` crate
// (where they're used for width lookup and streaming decode). `wctomb`
// remains here because it's still used by cmd_parse and key_string
// for UTF-8 encoding short sequences.
unsafe extern "C" {
    pub fn wctomb(s: *mut u8, wc: wchar_t) -> i32;
}

#[inline]
pub unsafe fn memset0<T>(dest: *mut T) -> *mut T {
    unsafe { libc::memset(dest.cast(), 0, size_of::<T>()).cast() }
}

pub unsafe fn regcomp(preg: *mut regex_t, pattern: *const u8, cflags: i32) -> i32 {
    unsafe { ::libc::regcomp(preg, pattern.cast(), cflags) }
}

/// glob(3) with no flags: the paths matching `pattern`, sorted. On
/// failure, glob's return value (`GLOB_NOMATCH`, `GLOB_NOSPACE` or
/// another). A pattern with a NUL byte matches nothing.
pub fn glob_paths(pattern: &[u8]) -> Result<Vec<Vec<u8>>, i32> {
    let Ok(pattern) = std::ffi::CString::new(pattern) else {
        return Err(::libc::GLOB_NOMATCH);
    };
    let mut g = std::mem::MaybeUninit::<::libc::glob_t>::zeroed();
    // SAFETY: the pattern is NUL terminated, and glob fills `g`, which
    // is zeroed so globfree is sound after a failure too.
    let result = unsafe { ::libc::glob(pattern.as_ptr(), 0, None, g.as_mut_ptr()) };
    // SAFETY: after glob, gl_pathv holds gl_pathc NUL terminated strings
    // (on success), and globfree frees them once.
    unsafe {
        let g = g.as_mut_ptr();
        let paths = if result == 0 {
            (0..(*g).gl_pathc)
                .map(|i| {
                    std::ffi::CStr::from_ptr(*(*g).gl_pathv.add(i))
                        .to_bytes()
                        .to_vec()
                })
                .collect()
        } else {
            Vec::new()
        };
        ::libc::globfree(g);
        if result == 0 { Ok(paths) } else { Err(result) }
    }
}

pub unsafe fn regexec(
    preg: *const regex_t,
    input: *const u8,
    nmatch: usize,
    pmatch: *mut regmatch_t,
    eflags: i32,
) -> i32 {
    unsafe { ::libc::regexec(preg, input.cast(), nmatch, pmatch, eflags) }
}

/// result must be initialized after this function
#[inline]
pub unsafe fn timersub(a: *const timeval, b: *const timeval, result: *mut timeval) {
    // implemented as a macro by most libc's
    unsafe {
        (*result).tv_sec = (*a).tv_sec - (*b).tv_sec;
        (*result).tv_usec = (*a).tv_usec - (*b).tv_usec;
        if (*result).tv_usec < 0 {
            (*result).tv_sec -= 1;
            (*result).tv_usec += 1000000;
        }
    }
}

/// Compares timevals through pointers, for use with comparison operators.
pub struct timer(*const libc::timeval);
impl timer {
    /// # Safety
    ///
    /// `ptr` must stay valid for reads as long as the timer exists.
    pub unsafe fn new(ptr: *const libc::timeval) -> Self {
        Self(ptr)
    }
}
impl Eq for timer {}
impl PartialEq for timer {
    fn eq(&self, other: &Self) -> bool {
        // SAFETY: timer::new requires the pointer to stay valid.
        unsafe { (*self.0).tv_sec == (*other.0).tv_sec && (*self.0).tv_usec == (*other.0).tv_usec }
    }
}
impl Ord for timer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // SAFETY: timer::new requires the pointer to stay valid.
        unsafe {
            if (*self.0).tv_sec == (*other.0).tv_sec {
                (*self.0).tv_usec.cmp(&(*other.0).tv_usec)
            } else {
                (*self.0).tv_sec.cmp(&(*other.0).tv_sec)
            }
        }
    }
}
impl PartialOrd for timer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

pub unsafe fn strcmp(cs: *const u8, ct: *const u8) -> i32 {
    unsafe { ::libc::strcmp(cs.cast(), ct.cast()) }
}

pub unsafe fn strncmp(cs: *const u8, ct: *const u8, n: usize) -> i32 {
    unsafe { ::libc::strncmp(cs.cast(), ct.cast(), n) }
}

pub unsafe fn strcmp_(left: *const u8, right: &str) -> std::cmp::Ordering {
    unsafe {
        for (i, r_ch) in right.bytes().enumerate() {
            let l_ch = *left.add(i);

            if l_ch == b'\0' {
                return std::cmp::Ordering::Less;
            }

            match l_ch.cmp(&r_ch) {
                std::cmp::Ordering::Equal => continue,
                value => return value,
            }
        }

        if *left.add(right.len()) == b'\0' {
            std::cmp::Ordering::Equal
        } else {
            std::cmp::Ordering::Greater
        }
    }
}

pub unsafe fn streq_(left: *const u8, right: &str) -> bool {
    unsafe { matches!(strcmp_(left, right), std::cmp::Ordering::Equal) }
}

pub unsafe fn strcasecmp_(left: *const u8, right: &'static str) -> std::cmp::Ordering {
    unsafe {
        for (i, r_ch) in right.bytes().enumerate() {
            let l_ch = *left.add(i);

            if l_ch == b'\0' {
                return std::cmp::Ordering::Less;
            }

            match l_ch.to_ascii_lowercase().cmp(&r_ch.to_ascii_lowercase()) {
                std::cmp::Ordering::Equal => continue,
                value => return value,
            }
        }

        if *left.add(right.len()) == b'\0' {
            std::cmp::Ordering::Equal
        } else {
            std::cmp::Ordering::Greater
        }
    }
}

pub unsafe fn strcaseeq_(left: *const u8, right: &'static str) -> bool {
    unsafe { matches!(strcasecmp_(left, right), std::cmp::Ordering::Equal) }
}

pub unsafe fn strerror<'a>(n: c_int) -> &'a str {
    unsafe { crate::cstr_to_str(::libc::strerror(n).cast()) }
}

pub unsafe fn ttyname(fd: i32) -> *mut u8 {
    unsafe { ::libc::ttyname(fd).cast() }
}

/// POSIX basename(3) on bytes: the last component of `path`, ignoring
/// slashes at the end. An empty path gives "." and a path of only slashes
/// gives "/". Unlike `Path::file_name`, ".." is a component like any other.
pub(crate) fn basename_bytes(path: &[u8]) -> &[u8] {
    if path.is_empty() {
        return b".";
    }
    let Some(last) = path.iter().rposition(|&b| b != b'/') else {
        return b"/";
    };
    let trimmed = &path[..=last];
    let start = trimmed
        .iter()
        .rposition(|&b| b == b'/')
        .map_or(0, |slash| slash + 1);
    &trimmed[start..]
}

/// POSIX basename(3), see `basename_bytes`.
pub(crate) fn basename(path: &str) -> &str {
    // The result is cut at '/' bytes or is a literal, so it stays UTF-8.
    std::str::from_utf8(basename_bytes(path.as_bytes())).expect("cut at an ASCII byte")
}

#[cfg(test)]
mod basename_tests {
    use super::basename_bytes;

    /// The cases where POSIX basename differs from `Path::file_name`.
    #[test]
    fn posix_basename() {
        let cases: &[(&[u8], &[u8])] = &[
            (b"", b"."),
            (b"/", b"/"),
            (b"//", b"/"),
            (b"a", b"a"),
            (b"a/", b"a"),
            (b"/usr/bin/", b"bin"),
            (b"/usr/..", b".."),
            (b".", b"."),
            (b"/a/\xff", b"\xff"),
        ];
        for (path, expected) in cases {
            assert_eq!(basename_bytes(path), *expected, "{path:?}");
        }
    }
}
