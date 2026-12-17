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

#![forbid(unsafe_code)]

use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};

use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::termios::{
    OptionalActions, QueueSelector, Termios, Winsize, isatty, tcflush, tcgetattr, tcgetwinsize, tcsetattr,
};

/// A client's terminal.
#[derive(Debug)]
pub struct TtyFd(OwnedFd);

impl TtyFd {
    /// Takes `fd` as the terminal. Fails, and closes it, when it is not
    /// a terminal.
    pub fn new(fd: OwnedFd) -> io::Result<Self> {
        if !isatty(&fd) {
            return Err(io::Error::from_raw_os_error(libc::ENOTTY));
        }
        Ok(TtyFd(fd))
    }

    /// The terminal's modes (`tcgetattr`).
    pub fn termios(&self) -> io::Result<Termios> {
        Ok(tcgetattr(&self.0)?)
    }

    /// Sets the terminal's modes now (`tcsetattr` with `TCSANOW`).
    pub fn set_termios(&self, tio: &Termios) -> io::Result<()> {
        Ok(tcsetattr(&self.0, OptionalActions::Now, tio)?)
    }

    /// Throws away output not yet sent (`tcflush` with `TCOFLUSH`).
    pub fn flush_output(&self) -> io::Result<()> {
        Ok(tcflush(&self.0, QueueSelector::OFlush)?)
    }

    /// The terminal's size (`TIOCGWINSZ`).
    pub fn window_size(&self) -> io::Result<Winsize> {
        Ok(tcgetwinsize(&self.0)?)
    }

    /// Makes reads and writes block or not (`setblocking`). Errors are
    /// ignored, as 3.8 does.
    pub fn set_blocking(&self, blocking: bool) {
        if let Ok(mut mode) = fcntl_getfl(&self.0) {
            mode.set(OFlags::NONBLOCK, !blocking);
            let _ = fcntl_setfl(&self.0, mode);
        }
    }

    /// Writes as much of `buf` as the terminal takes now.
    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        Ok(rustix::io::write(&self.0, buf)?)
    }
}

impl AsRawFd for TtyFd {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}
