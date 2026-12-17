// Copyright (c) 2009 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! A pane's pipe (pipe-pane): a shell command whose standard input gets
//! the pane's output, whose standard output goes to the pane as input,
//! or both. The command (`src/cmd/pipe_pane.rs`) decides what to
//! start and the effect calls [`pane_pipe_open`]. The callbacks move
//! bytes between the pipe and the pane.

use std::ffi::{CString, c_void};
use std::mem::zeroed;
use std::ptr::null_mut;

use tmux_event::{EV_READ, EV_WRITE, io_register};

use crate::cmd::context::PipeStart;
use crate::compat::closefrom;
use crate::libc;
use crate::libc::{
    _PATH_BSHELL, _PATH_DEVNULL, _exit, AF_UNIX, O_WRONLY, PF_UNSPEC, SIG_BLOCK, SIG_SETMASK,
    STDERR_FILENO, STDIN_FILENO, STDOUT_FILENO, close, dup2, errno, execl, open, sigfillset,
    sigprocmask, sigset_t, socketpair, strerror,
};
use crate::proc::{proc_clear_signals, proc_unblock_signals};
use crate::server::fns::server_destroy_pane;
use crate::tmux::setblocking;
use crate::window::{
    PaneId, WindowPane, pane_from_id, window_pane_destroy_ready, window_pane_write_to_pty,
};

/// Closes the pane's pipe and, as `start` says, opens a new one: forks
/// `sh -c` with the command, its standard input the pane's output with
/// `output`, its standard output the pane's input with `input`. If the
/// pane is ready to be destroyed once its old pipe is closed, it is
/// destroyed and nothing starts. Returns C's message when the socket
/// pair or the fork fails.
///
/// # Safety
/// `wp` must be a valid pane that has not exited.
#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
pub unsafe fn pane_pipe_open(wp: *mut WindowPane, start: Option<PipeStart>) -> Result<(), String> {
    unsafe {
        let wpo = &raw mut (*wp).pipe_offset;
        let mut pipe_fd: [i32; 2] = [0; 2];
        let mut set: sigset_t = zeroed();
        let mut oldset: sigset_t = zeroed();

        // Destroy the old pipe.
                if (*wp).pipe_fd != -1 {
            (*wp).pipe_read = None;
            (*wp).pipe_write = None;
            close((*wp).pipe_fd);
            (*wp).pipe_fd = -1;

            if window_pane_destroy_ready(&*wp) {
                server_destroy_pane(wp, 1);
                return Ok(());
            }
        }

        let Some(start) = start else {
            return Ok(());
        };
        let (in_, out) = (start.input, start.output);

        // Open the new pipe.
        if socketpair(AF_UNIX, libc::SOCK_STREAM, PF_UNSPEC, pipe_fd.as_mut_ptr()) != 0 {
            return Err(format!("socketpair error: {}", strerror(errno!())));
        }

        let cmd = match CString::new(start.command) {
            Ok(cmd) => cmd,
            // A NUL cannot be in a C string, C's command ends at it.
            Err(e) => {
                let end = e.nul_position();
                let mut bytes = e.into_vec();
                bytes.truncate(end);
                CString::new(bytes).unwrap_or_default()
            }
        };

        // Fork the child.
        sigfillset(&raw mut set);
        sigprocmask(SIG_BLOCK, &raw const set, &raw mut oldset);
        let pid = libc::fork();
        match pid {
            -1 => {
                sigprocmask(SIG_SETMASK, &raw const oldset, null_mut());
                let error = format!("fork error: {}", strerror(errno!()));

                // Close the socketpair so it does not leak (upstream 763dec88).
                close(pipe_fd[0]);
                close(pipe_fd[1]);
                Err(error)
            }
            0 => {
                proc_clear_signals(true);
                sigprocmask(SIG_SETMASK, &oldset, null_mut());
                proc_unblock_signals();
                close(pipe_fd[0]);

                let null_fd = open(_PATH_DEVNULL, O_WRONLY, 0);
                #[expect(clippy::collapsible_else_if)]
                if out {
                    if dup2(pipe_fd[1], STDIN_FILENO) == -1 {
                        _exit(1);
                    }
                } else {
                    if dup2(null_fd, STDIN_FILENO) == -1 {
                        _exit(1);
                    }
                }
                #[expect(clippy::collapsible_else_if)]
                if in_ {
                    if dup2(pipe_fd[1], STDOUT_FILENO) == -1 {
                        _exit(1);
                    }
                    if pipe_fd[1] != STDOUT_FILENO {
                        close(pipe_fd[1]);
                    }
                } else {
                    if dup2(null_fd, STDOUT_FILENO) == -1 {
                        _exit(1);
                    }
                }
                if dup2(null_fd, STDERR_FILENO) == -1 {
                    _exit(1);
                }
                closefrom(STDERR_FILENO + 1);

                execl(
                    _PATH_BSHELL.cast(),
                    c"sh".as_ptr(),
                    c"-c".as_ptr(),
                    cmd.as_ptr(),
                    null_mut::<c_void>(),
                );
                _exit(1)
            }
            _ => {
                // Parent process.
                sigprocmask(SIG_SETMASK, &raw mut oldset, null_mut());
                close(pipe_fd[1]);

                (*wp).pipe_fd = pipe_fd[0];
                (*wp).pipe_pid = pid;
                *wpo = (*wp).offset;

                setblocking((*wp).pipe_fd, 0);
                let pid = PaneId((*wp).id);
                if out {
                    (*wp).pipe_write = io_register(
                        (*wp).pipe_fd,
                        EV_WRITE,
                        Box::new(move |_fd, _events| {
                            pane_pipe_write_fire(pid);
                        }),
                    );
                }
                if in_ {
                    (*wp).pipe_read = io_register(
                        (*wp).pipe_fd,
                        EV_READ,
                        Box::new(move |_fd, _events| {
                            pane_pipe_read_fire(pid);
                        }),
                    );
                }

                Ok(())
            }
        }
    }
}

/// Read callback: reads data from the pipe fd into `pipe_input`,
/// then writes it to the pane's PTY via `bufferevent_write`.
unsafe fn pane_pipe_read_fire(pid: PaneId) {
    unsafe {
        let Some(wp) = pane_from_id(pid) else { return };

        let n = (*wp).pipe_input.read_from_fd((*wp).pipe_fd, 4096);
        if n <= 0 {
            if n < 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock
            {
                return;
            }
            // EOF or error on the pipe.
            pane_pipe_error_fire(wp);
            return;
        }

        let available = (*wp).pipe_input.len();
        log_debug!("%%{} pipe read {}", (*wp).id, available);

        // Forward pipe data to the pane's PTY (still a bufferevent).
        window_pane_write_to_pty(wp, (*wp).pipe_input.as_mut_ptr().cast(), available);
        (*wp).pipe_input.drain(available);

        if window_pane_destroy_ready(&*wp) {
            server_destroy_pane(wp, 1);
        }
    }
}

/// Write callback: drains `pipe_output` to the pipe fd.
/// When the buffer is empty, drops the write `IoHandle`.
pub unsafe fn pane_pipe_write_fire(pid: PaneId) {
    unsafe {
        let Some(wp) = pane_from_id(pid) else { return };

        if !(*wp).pipe_output.is_empty() {
            let n = (*wp).pipe_output.write_to_fd((*wp).pipe_fd);
            if n < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock {
                    return;
                }
                // Write error on the pipe.
                pane_pipe_error_fire(wp);
                return;
            }
        }

        if (*wp).pipe_output.is_empty() {
            log_debug!("%%{} pipe empty", (*wp).id);
            // Drop the write IoHandle. It will be re-armed when new data arrives.
            (*wp).pipe_write = None;

            if window_pane_destroy_ready(&*wp) {
                server_destroy_pane(wp, 1);
            }
        }
    }
}

/// Error and EOF handler for the pipe fd.
unsafe fn pane_pipe_error_fire(wp: *mut WindowPane) {
    unsafe {
        log_debug!("%%{} pipe error", (*wp).id);

        (*wp).pipe_read = None;
        (*wp).pipe_write = None;
        close((*wp).pipe_fd);
        (*wp).pipe_fd = -1;

        if window_pane_destroy_ready(&*wp) {
            server_destroy_pane(wp, 1);
        }
    }
}
