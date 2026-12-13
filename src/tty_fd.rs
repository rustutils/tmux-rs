// Copyright (c) 2024 Patrick Elsen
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

//! The terminal of a client, as the tty owns it: a file descriptor the
//! client sent, closed when the tty lets it go, with safe calls for
//! what the tty does to it.

use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};

/// A client's terminal.
#[derive(Debug)]
pub struct TtyFd(OwnedFd);

/// The result of a libc call that returns -1 on failure.
fn check(ret: libc::c_int) -> io::Result<()> {
    if ret == -1 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

impl TtyFd {
    /// Takes `fd` as the terminal. Fails, and closes it, when it is not
    /// a terminal.
    pub fn new(fd: OwnedFd) -> io::Result<Self> {
        // SAFETY: isatty only looks at the fd, which `fd` keeps open.
        if unsafe { libc::isatty(fd.as_raw_fd()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(TtyFd(fd))
    }

    /// The terminal's modes (`tcgetattr`).
    pub fn termios(&self) -> io::Result<libc::termios> {
        // SAFETY: the all-zero termios is a valid value, which tcgetattr
        // overwrites; the fd is open.
        unsafe {
            let mut tio: libc::termios = std::mem::zeroed();
            check(libc::tcgetattr(self.0.as_raw_fd(), &raw mut tio))?;
            Ok(tio)
        }
    }

    /// Sets the terminal's modes now (`tcsetattr` with `TCSANOW`).
    pub fn set_termios(&self, tio: &libc::termios) -> io::Result<()> {
        // SAFETY: the fd is open and `tio` is a termios.
        check(unsafe { libc::tcsetattr(self.0.as_raw_fd(), libc::TCSANOW, tio) })
    }

    /// Throws away output not yet sent (`tcflush` with `TCOFLUSH`).
    pub fn flush_output(&self) -> io::Result<()> {
        // SAFETY: tcflush only acts on the fd, which is open.
        check(unsafe { libc::tcflush(self.0.as_raw_fd(), libc::TCOFLUSH) })
    }

    /// The terminal's size (`TIOCGWINSZ`).
    pub fn window_size(&self) -> io::Result<libc::winsize> {
        let mut ws = libc::winsize { ws_row: 0, ws_col: 0, ws_xpixel: 0, ws_ypixel: 0 };
        // SAFETY: the fd is open and TIOCGWINSZ writes a winsize, which
        // `ws` is.
        check(unsafe { libc::ioctl(self.0.as_raw_fd(), libc::TIOCGWINSZ, &raw mut ws) })?;
        Ok(ws)
    }

    /// Makes reads and writes block or not (`setblocking`). Errors are
    /// ignored, as 3.8 does.
    pub fn set_blocking(&self, blocking: bool) {
        let fd = self.0.as_raw_fd();
        // SAFETY: F_GETFL and F_SETFL only read and change the flags of
        // the fd, which is open.
        unsafe {
            let mode = libc::fcntl(fd, libc::F_GETFL);
            if mode != -1 {
                let mode = if blocking { mode & !libc::O_NONBLOCK } else { mode | libc::O_NONBLOCK };
                libc::fcntl(fd, libc::F_SETFL, mode);
            }
        }
    }

    /// Writes as much of `buf` as the terminal takes now.
    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        // SAFETY: the fd is open and `buf` a valid buffer of its length.
        let n = unsafe { libc::write(self.0.as_raw_fd(), buf.as_ptr().cast(), buf.len()) };
        if n < 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) }
    }
}

impl AsRawFd for TtyFd {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}
