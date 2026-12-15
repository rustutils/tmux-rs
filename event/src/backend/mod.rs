//! calloop-backed event loop.
//!
//! Provides safe RAII wrappers (`TimerHandle`, `SignalHandle`, `IoHandle`, defer)
//! and the core `event_init` and `event_loop` dispatch.

mod event_impl;

use std::ffi::{c_int, c_void};

use crate::{Evbuffer, evbuffer};

/// Opaque `event_base` handle.
#[derive(Debug, Copy, Clone)]
pub struct event_base {
    _unused: [u8; 0],
}

// Re-export all public API functions.
pub use event_impl::*;

// ---------------------------------------------------------------------------
// Evbuffer shim functions that bridge the C-shaped API to Evbuffer methods.
// ---------------------------------------------------------------------------

pub fn evbuffer_new() -> *mut evbuffer {
    Box::into_raw(Box::new(Evbuffer::new()))
}

pub unsafe fn evbuffer_free(buf: *mut evbuffer) {
    if !buf.is_null() {
        unsafe {
            drop(Box::from_raw(buf));
        }
    }
}

pub unsafe fn evbuffer_get_length(buf: *const evbuffer) -> usize {
    if buf.is_null() {
        return 0;
    }
    unsafe { (*buf).len() }
}

pub unsafe fn evbuffer_add(buf: *mut evbuffer, data: *const c_void, datlen: usize) -> c_int {
    if buf.is_null() || (data.is_null() && datlen > 0) {
        return -1;
    }
    unsafe {
        (*buf).add(std::slice::from_raw_parts(data.cast::<u8>(), datlen));
    }
    0
}

pub unsafe fn evbuffer_drain(buf: *mut evbuffer, len: usize) -> c_int {
    if buf.is_null() {
        return -1;
    }
    unsafe {
        (*buf).drain(len);
    }
    0
}

pub unsafe fn evbuffer_pullup(buf: *mut evbuffer, _size: isize) -> *mut u8 {
    if buf.is_null() {
        return std::ptr::null_mut();
    }
    unsafe { (*buf).as_mut_ptr() }
}

/// Reads and removes a line ending in `\n`, without the `\n`. The line
/// ends at its first NUL, as the C string libevent returns would. None
/// when there is no complete line.
///
/// # Safety
/// `buffer` must be null or a live evbuffer.
pub unsafe fn evbuffer_readline(buffer: *mut evbuffer) -> Option<Vec<u8>> {
    // SAFETY: the caller passes null or a live evbuffer.
    let mut line = unsafe { buffer.as_mut() }?.readln_lf()?;
    if let Some(nul) = line.iter().position(|&b| b == 0) {
        line.truncate(nul);
    }
    Some(line)
}

pub unsafe fn evbuffer_read(buffer: *mut evbuffer, fd: c_int, howmuch: c_int) -> c_int {
    if buffer.is_null() {
        return -1;
    }
    unsafe { (*buffer).read_from_fd(fd, howmuch) }
}

pub unsafe fn evbuffer_write(buffer: *mut evbuffer, fd: c_int) -> c_int {
    if buffer.is_null() {
        return -1;
    }
    unsafe { (*buffer).write_to_fd(fd) }
}
