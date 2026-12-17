// Copyright (c) 1990, 1993
// 	The Regents of the University of California.  All rights reserved.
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

//! daemon(3), as tmux's compat/daemon.c has it.
//!
//! libc has no daemon on macOS (Apple deprecated it), and tmux uses this one
//! there as well. It does what glibc's and the BSDs' daemon do, so tmux-rs uses
//! it on every platform. tmux's `daemon_darwin` (moving to the per user
//! bootstrap port on macOS) is not here: tmux-rs never did it.

use std::io;

/// Detaches the process from its terminal, as daemon(3) does.
///
/// It forks, the parent exits at once with status 0, and the child becomes the
/// leader of a new session. Unless `nochdir`, it changes to `/`. Unless
/// `noclose`, standard input, output and error go to `/dev/null`. Only the
/// child returns, with an error when fork or setsid fails (a failed fork
/// returns in the original process).
///
/// # Safety
///
/// As for fork: in a process with more than one thread, the child may
/// only do what is safe after fork. The parent leaves with `_exit`, so
/// nothing of it is cleaned up or flushed.
pub unsafe fn daemon(nochdir: bool, noclose: bool) -> io::Result<()> {
    unsafe {
        match libc::fork() {
            -1 => return Err(io::Error::last_os_error()),
            0 => {}
            _ => libc::_exit(0),
        }

        if libc::setsid() == -1 {
            return Err(io::Error::last_os_error());
        }

        if !nochdir {
            libc::chdir(c"/".as_ptr());
        }

        if !noclose {
            let fd = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR, 0);
            if fd != -1 {
                libc::dup2(fd, libc::STDIN_FILENO);
                libc::dup2(fd, libc::STDOUT_FILENO);
                libc::dup2(fd, libc::STDERR_FILENO);
                if fd > 2 {
                    libc::close(fd);
                }
            }
        }
        Ok(())
    }
}
