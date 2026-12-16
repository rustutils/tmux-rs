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
//! Helpers for code that still works with C strings and raw pointers:
//! displaying and converting NUL terminated strings, and the macros that
//! make C string constants.

use std::ffi::CStr;
use std::path::PathBuf;
use std::ptr::{NonNull, null_mut};

use crate::libc;

/// The pointer in `value`, or null for None.
#[inline]
pub const fn opt_as_ptr<T>(value: Option<NonNull<T>>) -> *mut T {
    match value {
        Some(ptr) => ptr.as_ptr(),
        None => null_mut(),
    }
}

#[inline]
pub const unsafe fn ptr_to_ref<'a, T>(value: *const T) -> Option<&'a T> {
    unsafe { if value.is_null() { None } else { Some(&*value) } }
}

unsafe impl Sync for SyncCharPtr {}
#[repr(transparent)]
#[derive(Copy, Clone, Debug, Default)]
pub struct SyncCharPtr(pub *const u8);
impl SyncCharPtr {
    pub const fn from_ptr(value: *const u8) -> Self {
        Self(value)
    }
    pub const fn as_ptr(&self) -> *const u8 {
        self.0
    }
}

/// Displays a C string.
///
/// # Safety
///
/// `ptr` must be null or a NUL terminated string that outlives the result.
pub unsafe fn _s(ptr: impl ToU8Ptr) -> DisplayCStrPtr {
    DisplayCStrPtr(ptr.to_u8_ptr())
}
pub trait ToU8Ptr {
    fn to_u8_ptr(self) -> *const u8;
}
impl ToU8Ptr for *mut u8 {
    fn to_u8_ptr(self) -> *const u8 {
        self.cast()
    }
}
impl ToU8Ptr for *const u8 {
    fn to_u8_ptr(self) -> *const u8 {
        self
    }
}
impl ToU8Ptr for *mut i8 {
    fn to_u8_ptr(self) -> *const u8 {
        self.cast()
    }
}
impl ToU8Ptr for *const i8 {
    fn to_u8_ptr(self) -> *const u8 {
        self.cast()
    }
}
impl ToU8Ptr for SyncCharPtr {
    fn to_u8_ptr(self) -> *const u8 {
        self.as_ptr()
    }
}
// TODO struct should have some sort of lifetime
/// Display wrapper for a *`c_char` pointer
#[repr(transparent)]
pub struct DisplayCStrPtr(pub *const u8);
impl std::fmt::Display for DisplayCStrPtr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_null() {
            return f.write_str("(null)");
        }

        // TODO alignment

        let limit = f.precision().or(f.width());
        // SAFETY: DisplayCStrPtr is only built by _s, whose caller
        // guarantees a NUL terminated string. strnlen and strlen stop at
        // the NUL, so the slice stays inside the string.
        let s: &[u8] = unsafe {
            let len = match limit {
                Some(width) => libc::strnlen(self.0, width),
                None => libc::strlen(self.0),
            };
            std::slice::from_raw_parts(self.0, len)
        };
        // Rendered into bytes (an error or message), the string goes as
        // it is, as C prints it.
        if crate::text_bytes::write_raw(s) {
            return Ok(());
        }
        let s = std::str::from_utf8(s).unwrap_or("%s-invalid-utf8");
        f.write_str(s)
    }
}

// TOOD make usable in const context
// https://stackoverflow.com/a/63904992
macro_rules! function_name {
    () => {{
        fn f() {}
        fn type_name_of<T>(_: T) -> &'static str {
            std::any::type_name::<T>()
        }
        let name = type_name_of(f);

        // Find and cut the rest of the path
        match &name[..name.len() - 3].rfind(':') {
            Some(pos) => &name[pos + 1..name.len() - 3],
            None => &name[..name.len() - 3],
        }
    }};
}
pub(crate) use function_name;

/// A C string as a String, with invalid UTF-8 replaced by U+FFFD and an
/// empty string for a null pointer.
///
/// # Safety
/// `ptr` must be null or a NUL terminated string.
pub(crate) unsafe fn cstr_to_string_lossy(ptr: *const u8) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: the caller guarantees a NUL terminated string.
    unsafe { CStr::from_ptr(ptr.cast()) }
        .to_string_lossy()
        .into_owned()
}

/// Bytes as a path, keeping bytes that are not UTF-8 (a directory may
/// have any name).
pub(crate) fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

pub(crate) unsafe fn cstr_to_str<'a>(ptr: *const u8) -> &'a str {
    unsafe { ptr_to_str(ptr).expect("cstr_to_str: null or non-UTF-8 pointer") }
}

/// The C string at `ptr` as a str, or None for null or not UTF-8.
pub(crate) unsafe fn ptr_to_str<'a>(ptr: *const u8) -> Option<&'a str> {
    unsafe {
        if ptr.is_null() {
            return None;
        }
        let len = libc::strlen(ptr);

        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), len);

        std::str::from_utf8(bytes).ok()
    }
}

// ideally we could just use c string literal until we transition to &str everywhere
// unfortunately, some platforms people use have
macro_rules! c {
    ($s:literal) => {{
        const S: &str = concat!($s, "\0");
        #[allow(clippy::allow_attributes)]
        #[allow(
            unused_unsafe,
            reason = "this macro should work in safe and unsafe blocks"
        )]
        unsafe { std::ffi::CStr::from_bytes_with_nul_unchecked(S.as_bytes()) }
            .as_ptr()
            .cast::<u8>()
    }};
}
pub(crate) use c;

macro_rules! const_unwrap_result {
    ($e:expr) => {
        match $e {
            Ok(value) => value,
            _ => panic!("const_unwrap_result"),
        }
    };
}
pub(crate) use const_unwrap_result;

macro_rules! cstring_concat {
    ($($e:expr),* $(,)?) => {
        $crate::ffi::const_unwrap_result!(::core::ffi::CStr::from_bytes_with_nul(concat!($($e),*, "\0").as_bytes()))
    };
}
pub(crate) use cstring_concat;
