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
use std::collections::BTreeMap;
use std::ffi::{CStr, c_int};
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::time::Duration;

use tmux_event::{EV_READ, EventBase, IoHandle, TimerHandle, event_reinit, io_register, timer_add};
use tmux_log::{fatal, fatalx, log_close, log_get_level};

use crate::cmd::cmd_find::{cmd_find_clear_state, cmd_find_valid_state};
use crate::cmd::cmd_queue::cmdq_next;
use crate::compat::{ACCESSPERMS, strlcpy};
use crate::control_notify::control_build_events;
use crate::format_env::format_tidy_jobs;
use crate::hooks::hooks_build_events;
use crate::input_keys::input_key_build;
use crate::job::{job_check_died, job_kill_all, job_still_running};
use crate::key_bindings::key_bindings_init;
use crate::libc::{
    AF_UNIX, ECHILD, ENAMETOOLONG, S_IRGRP, S_IROTH, S_IRUSR, S_IRWXG, S_IRWXO, S_IXGRP, S_IXOTH,
    S_IXUSR, SIG_BLOCK, SIG_SETMASK, SIGCONT, SIGTTIN, SIGTTOU, SOCK_STREAM, WIFEXITED,
    WIFSIGNALED, WIFSTOPPED, WNOHANG, WSTOPSIG, WUNTRACED, accept, bind, chmod, close, errno, kill,
    killpg, listen, pid_t, sigfillset, sigprocmask, sigset_t, sockaddr_storage, sockaddr_un,
    socket, socklen_t, stat, strerror, strsignal, time_t, umask, unlink, waitpid,
};
use crate::links::WinlinkId;
use crate::message_log::message_log_reset;
use crate::options::{options_get_number_, options_set_number};
use crate::proc::{
    TmuxProc, proc_clear_signals, proc_fork_and_daemon, proc_loop, proc_set_signals, proc_start,
    proc_toggle_log,
};
use crate::server_acl::{server_acl_init, server_acl_join};
use crate::server_client::{
    client_get_session, clients_moved, server_client_create, server_client_loop, server_client_lost,
};
use crate::server_fn::server_destroy_pane;
use crate::session::{SESSIONS, session_destroy, session_from_id, sessions_iter};
use crate::timestamp::Timestamp;
use crate::tmux::{GLOBAL_OPTIONS, START_TIME, get_timer, setblocking, socket_path};
use crate::tty::tty_create_log;
use crate::window::{
    ALL_WINDOW_PANES, WINDOWS, pane_from_id, window_pane_destroy_ready, window_pane_wait_finish,
    window_panes, windows_iter, winlink_get,
};
use crate::{
    _s, Client, ClientFlag, ClientId, CmdFindFlags, CmdFindState, ExitType, PaneId, Session,
    SessionId, WindowPane, WindowPaneFlags, c, cstr_to_string_lossy, libc, spawn,
};

/// The registry owns every client, by ID. `Box<Client>` gives a stable
/// heap address, so a `*mut Client` from it is valid while the entry is
/// there.
///
/// The lifecycle: `server_client_create` adds a client.
/// `server_client_lost` marks it dead (`clients_iter` skips it from then
/// on), ends its files, runs its queue a last time and calls
/// `server_client_free_when_done`, which removes it in the event loop's
/// deferred work once its queue and its files are empty. A command left
/// waiting in a dead client's queue keeps it for good, as in 3.8.
/// Nothing else holds a client: whatever remembers one keeps its
/// `ClientId` and finds nothing after the free, so never keep a
/// `*mut Client` across a turn of the event loop.
pub static mut CLIENT_REGISTRY: BTreeMap<ClientId, Box<Client>> = BTreeMap::new();
/// Monotonically increasing counter for generating unique `ClientId` values.
pub static mut NEXT_CLIENT_ID: u64 = 1;

/// Iterate over all live clients as `*mut Client` pointers.
///
/// A lost client stays in `CLIENT_REGISTRY` until nothing waits on it,
/// but C takes it off the client list at once, so dead clients are
/// skipped. The pointers are collected first, so the loop body may add or
/// free clients.
pub unsafe fn clients_iter() -> impl Iterator<Item = *mut Client> {
    unsafe {
        (*(&raw mut CLIENT_REGISTRY))
            .values_mut()
            .filter(|c| !c.flags.intersects(ClientFlag::DEAD))
            .map(|b| &mut **b as *mut Client)
            .collect::<Vec<_>>()
            .into_iter()
    }
}

/// Number of live clients, as C's client list would hold.
pub unsafe fn clients_count() -> usize {
    unsafe {
        (*(&raw const CLIENT_REGISTRY))
            .values()
            .filter(|c| !c.flags.intersects(ClientFlag::DEAD))
            .count()
    }
}
pub static mut SERVER_PROC: *mut TmuxProc = null_mut();
pub static mut SERVER_FD: c_int = -1;
pub static mut SERVER_CLIENT_FLAGS: ClientFlag = ClientFlag::empty();
pub static mut SERVER_EXIT: c_int = 0;
/// Accept event: either an `IoHandle` (listening for connections) or `TimerHandle` (retry timeout).
pub static mut SERVER_EV_ACCEPT_IO: Option<IoHandle> = None;
pub static mut SERVER_EV_ACCEPT_TIMER: Option<TimerHandle> = None;
/// Hourly tidy timer.
pub static mut SERVER_EV_TIDY: Option<TimerHandle> = None;
pub static mut MARKED_PANE: CmdFindState = unsafe { zeroed() };
pub static mut CURRENT_TIME: time_t = unsafe { zeroed() };

pub unsafe fn server_set_marked(s: *mut Session, wl: Option<WinlinkId>, wp: *mut WindowPane) {
    unsafe {
        cmd_find_clear_state(&raw mut MARKED_PANE, CmdFindFlags::empty());
        MARKED_PANE.s = if s.is_null() { None } else { Some(SessionId((*s).id)) };
        MARKED_PANE.wl = wl;
        MARKED_PANE.w = wl.and_then(winlink_get).map(|wl| wl.window);
        MARKED_PANE.wp = if wp.is_null() { None } else { Some(PaneId((*wp).id)) };
    }
}

pub unsafe fn server_clear_marked() {
    unsafe {
        cmd_find_clear_state(&raw mut MARKED_PANE, CmdFindFlags::empty());
    }
}

pub unsafe fn server_is_marked(s: *mut Session, wl: Option<WinlinkId>, wp: *mut WindowPane) -> bool {
    if s.is_null() || wl.is_none() || wp.is_null() {
        return false;
    }

    unsafe {
        if MARKED_PANE.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()) != s || MARKED_PANE.wl != wl {
            return false;
        }
        let mp_wp = MARKED_PANE.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        if mp_wp != wp {
            return false;
        }
        server_check_marked()
    }
}

pub unsafe fn server_check_marked() -> bool {
    unsafe { cmd_find_valid_state(&raw mut MARKED_PANE) }
}

pub unsafe fn server_create_socket(flags: ClientFlag) -> Result<c_int, String> {
    unsafe {
        'fail: {
            let mut sa: sockaddr_un = zeroed();
            sa.sun_family = AF_UNIX as _;
            let size = strlcpy(
                sa.sun_path.as_mut_ptr().cast(),
                socket_path().as_ptr().cast(),
                size_of_val(&sa.sun_path),
            );
            if size >= size_of_val(&sa.sun_path) {
                errno!() = ENAMETOOLONG;
                break 'fail;
            }
            unlink(sa.sun_path.as_ptr().cast());

            let fd = socket(AF_UNIX, SOCK_STREAM, 0);
            if fd == -1 {
                break 'fail;
            }

            let mask = if flags.intersects(ClientFlag::DEFAULTSOCKET) {
                umask(S_IXUSR | S_IXGRP | S_IRWXO)
            } else {
                umask(S_IXUSR | S_IRWXG | S_IRWXO)
            };

            let saved_errno: c_int;
            if bind(fd, &raw const sa as _, size_of::<sockaddr_un>() as _) == -1 {
                saved_errno = errno!();
                close(fd);
                errno!() = saved_errno;
                break 'fail;
            }
            umask(mask);

            if listen(fd, 128) == -1 {
                saved_errno = errno!();
                close(fd);
                errno!() = saved_errno;
                break 'fail;
            }
            setblocking(fd, 0);

            return Ok(fd);
        }

        // fail:
        Err(format!(
            "error creating {} ({})",
            socket_path().to_string_lossy(),
            strerror(errno!())
        ))
    }
}

/// Tidy up every hour with a self-rearming timer.
unsafe fn server_tidy_fire() {
    unsafe {
        let t = get_timer();

        format_tidy_jobs();

        // Only glibc has malloc_trim, as C tmux checks with HAVE_MALLOC_TRIM.
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        {
            libc::malloc_trim(0);
        }

        log_debug!(
            "{}: took {} milliseconds",
            "server_tidy_event",
            get_timer() - t
        );
        // Re-arm for next hour.
        (*(&raw mut SERVER_EV_TIDY)) = timer_add(
            Duration::from_secs(3600),
            Box::new(|| server_tidy_fire()),
        );
    }
}

pub unsafe fn server_start(
    client: *mut TmuxProc,
    flags: ClientFlag,
    base: *mut EventBase,
    lockfd: c_int,
    lockfile: Option<&CStr>,
) -> c_int {
    unsafe {
        let mut fd = 0;
        let mut set: sigset_t = zeroed();
        let mut oldset: sigset_t = zeroed();

        let mut c: *mut Client = null_mut();
        let mut cause: Option<String> = None;

        sigfillset(&raw mut set);
        sigprocmask(SIG_BLOCK, &raw const set, &raw mut oldset);

        if !flags.intersects(ClientFlag::NOFORK) && proc_fork_and_daemon(&raw mut fd) != 0 {
            // in parent process i.e. client
            sigprocmask(SIG_SETMASK, &raw mut oldset, null_mut());
            return fd;
        }

        std::panic::set_hook(Box::new(|panic_info| {
            use std::fmt::Write;
            let backtrace = std::backtrace::Backtrace::force_capture();
            let location = panic_info.location();

            let mut err_str = String::new();

            if let Some(s) = panic_info.payload().downcast_ref::<&str>() {
                _ = write!(&mut err_str, "panic! {s:?}\n{backtrace:#?}");
                log_debug!(
                    "panic{}: {s}",
                    location
                        .map(|loc| format!(" at {}:{}", loc.file(), loc.line()))
                        .unwrap_or_default()
                );
            } else if let Some(s) = panic_info.payload().downcast_ref::<String>() {
                _ = write!(&mut err_str, "panic! {s:?}\n{backtrace:#?}");
                log_debug!(
                    "panic{}: {s}",
                    location
                        .map(|loc| format!(" at {}:{}", loc.file(), loc.line()))
                        .unwrap_or_default()
                );
            }

            log_close();

            if let Err(err) =
                std::fs::write(format!("server-panic-{}.txt", std::process::id()), err_str)
            {
                eprintln!("error in panic handler! {err}");
            }
        }));

        // now in child process i.e. server
        proc_clear_signals(client, 0);
        SERVER_CLIENT_FLAGS = flags;

        if event_reinit(base) != 0 {
            fatalx("event_reinit failed");
        }
        SERVER_PROC = proc_start(c"server");

        proc_set_signals(SERVER_PROC, Some(server_signal));
        sigprocmask(SIG_SETMASK, &raw mut oldset, null_mut());

        if log_get_level() > 1 {
            tty_create_log();
        }

        // TODO pledge

        input_key_build();
        WINDOWS = BTreeMap::new();
        ALL_WINDOW_PANES = BTreeMap::new();
        // CLIENT_REGISTRY is already initialized as BTreeMap::new() in the static.
        SESSIONS = BTreeMap::new();
        key_bindings_init();
        control_build_events();
        hooks_build_events();
        message_log_reset();
        _ = START_TIME.set(Timestamp::now());

        if cfg!(feature = "systemd") {
            // TODO we could be truncating important bits
            let mut systemd_cause: *mut u8 = null_mut();
            SERVER_FD = crate::compat::systemd::systemd_create_socket(
                flags.bits() as i32,
                &raw mut systemd_cause,
            );
            if !systemd_cause.is_null() {
                cause = Some(cstr_to_string_lossy(systemd_cause));
                // The C code allocated it with malloc.
                libc::free(systemd_cause.cast());
            }
        } else {
            match server_create_socket(flags) {
                Ok(fd) => SERVER_FD = fd,
                Err(msg) => {
                    SERVER_FD = -1;
                    cause = Some(msg.to_string());
                }
            }
        }
        if SERVER_FD != -1 {
            server_update_socket();
        }
        if !flags.intersects(ClientFlag::NOFORK) {
            c = server_client_create(fd);
        } else {
            options_set_number(GLOBAL_OPTIONS, "exit-empty", 0);
        }

        if lockfd >= 0 {
            if let Some(lockfile) = lockfile {
                unlink(lockfile.as_ptr().cast());
            }
            close(lockfd);
        }

        if let Some(cause) = cause {
            if !c.is_null() {
                (*c).exit_message = Some(cause);
                (*c).retval = 1;
                (*c).flags |= ClientFlag::EXIT;
            } else {
                eprintln!("{cause}");
                libc::exit(1);
            }
        }

        (*(&raw mut SERVER_EV_TIDY)) = timer_add(
            Duration::from_secs(3600),
            Box::new(|| server_tidy_fire()),
        );

        server_acl_init();

        server_add_accept(0);
        proc_loop(SERVER_PROC, Some(server_loop));

        job_kill_all();
        crate::prompt_history::prompt_history_save();

        libc::exit(0)
    }
}

pub unsafe fn server_loop() -> i32 {
    unsafe {
        CURRENT_TIME = libc::time(null_mut());

        loop {
            let mut items = cmdq_next(null_mut());
            for c in clients_iter() {
                if (*c).flags.intersects(ClientFlag::IDENTIFIED) {
                    items += cmdq_next(c);
                }
            }

            if items == 0 {
                break;
            }
        }

        server_client_loop();

        if options_get_number_(GLOBAL_OPTIONS, "exit-empty") == 0 && SERVER_EXIT == 0 {
            return 0;
        }

        if options_get_number_(GLOBAL_OPTIONS, "exit-unattached") == 0
            && !(*(&raw mut SESSIONS)).is_empty()
        {
            return 0;
        }

        for c in clients_iter() {
            if !client_get_session(c).is_null() {
                return 0;
            }
        }

        // No attached clients therefore want to exit - flush any waiting
        // clients but don't actually exit until they've gone.
        crate::wait_channel::wait_for_flush();
        if clients_count() > 0 {
            return 0;
        }

        if job_still_running() {
            return 0;
        }

        1
    }
}

unsafe fn server_send_exit() {
    unsafe {
        crate::wait_channel::wait_for_flush();

        for c in clients_iter() {
            if (*c).flags.intersects(ClientFlag::SUSPENDED) {
                server_client_lost(c);
            } else {
                (*c).flags |= ClientFlag::EXIT;
                (*c).exit_type = ExitType::Shutdown;
            }
            (*c).session = None;
            clients_moved();
        }

        let sessions: Vec<*mut Session> =
            sessions_iter().collect();
        for s in sessions {
            session_destroy(s, 1, c!("server_send_exit"));
        }
    }
}

pub unsafe fn server_update_socket() {
    thread_local! {
        /// Whether a session was attached at the last update, -1 at first.
        static LAST: std::cell::Cell<c_int> = const { std::cell::Cell::new(-1) };
    }
    unsafe {
        let mut sb: stat = zeroed(); // TODO remove unecessary init

        let mut n = 0;
        for s in sessions_iter() {
            if (*s).attached != 0 {
                n += 1;
                break;
            }
        }

        if n != LAST.get() {
            LAST.set(n);

            if stat(socket_path().as_ptr().cast(), &raw mut sb) != 0 {
                return;
            }
            let mut mode = sb.st_mode & ACCESSPERMS;
            if n != 0 {
                if mode & S_IRUSR != 0 {
                    mode |= S_IXUSR;
                }
                if mode & S_IRGRP != 0 {
                    mode |= S_IXGRP;
                }
                if mode & S_IROTH != 0 {
                    mode |= S_IXOTH;
                }
            } else {
                mode &= !(S_IXUSR | S_IXGRP | S_IXOTH);
            }
            chmod(socket_path().as_ptr().cast(), mode);
        }
    }
}

/// Accept callback: accepts a new client connection on `SERVER_FD`.
unsafe fn server_accept_fire(readable: bool) {
    unsafe {
        // Re-arm for next accept.
        server_add_accept(0);

        if !readable {
            return;
        }

        let mut sa: sockaddr_storage = zeroed();
        let mut slen: socklen_t = size_of::<sockaddr_storage>() as socklen_t;

        let newfd = accept(SERVER_FD, &raw mut sa as _, &raw mut slen);
        if newfd == -1 {
            match errno!() {
                libc::EAGAIN | libc::EINTR | libc::ECONNABORTED => return,
                libc::ENFILE | libc::EMFILE => {
                    // Delete and don't try again for 1 second.
                    server_add_accept(1);
                    return;
                }
                _ => fatal("accept failed"),
            }
        }

        if SERVER_EXIT != 0 {
            close(newfd);
            return;
        }
        let c = server_client_create(newfd);
        if !server_acl_join(c) {
            (*c).exit_message = Some("access not allowed".to_string());
            (*c).retval = 1;
            (*c).flags |= ClientFlag::EXIT;
        }
    }
}

pub unsafe fn server_add_accept(timeout: c_int) {
    unsafe {
        if SERVER_FD == -1 {
            return;
        }

        // Drop any existing accept registration.
        (*(&raw mut SERVER_EV_ACCEPT_IO)) = None;
        (*(&raw mut SERVER_EV_ACCEPT_TIMER)) = None;

        if timeout == 0 {
            // Watch for incoming connections.
            (*(&raw mut SERVER_EV_ACCEPT_IO)) = io_register(
                SERVER_FD,
                EV_READ,
                Box::new(|_fd, _events| server_accept_fire(true)),
            );
        } else {
            // Back off and retry after timeout.
            (*(&raw mut SERVER_EV_ACCEPT_TIMER)) = timer_add(
                Duration::from_secs(timeout as u64),
                Box::new(|| server_accept_fire(false)),
            );
        }
    }
}

/// Signal handler.
unsafe fn server_signal(sig: i32) {
    unsafe {
        log_debug!("{}: {}", "server_signal", _s(strsignal(sig).cast::<u8>()));
        match sig {
            libc::SIGINT | libc::SIGTERM => {
                SERVER_EXIT = 1;
                server_send_exit();
            }
            libc::SIGCHLD => server_child_signal(),
            libc::SIGUSR1 => {
                (*(&raw mut SERVER_EV_ACCEPT_IO)) = None;
                (*(&raw mut SERVER_EV_ACCEPT_TIMER)) = None;
                if let Ok(fd) = server_create_socket(SERVER_CLIENT_FLAGS) {
                    close(SERVER_FD);
                    SERVER_FD = fd;
                    server_update_socket();
                }
                server_add_accept(0);
            }
            libc::SIGUSR2 => proc_toggle_log(SERVER_PROC),
            _ => {
                // nop
            }
        }
    }
}

// handle SIGCHLD

unsafe fn server_child_signal() {
    let mut status = 0i32;
    unsafe {
        loop {
            let pid: pid_t = waitpid(
                crate::compat::WAIT_ANY,
                &raw mut status,
                WNOHANG | WUNTRACED,
            );
            match pid {
                -1 => {
                    if errno!() == ECHILD {
                        return;
                    }
                    fatal("waitpid failed");
                }
                0 => return,
                _ => {
                    if WIFSTOPPED(status) {
                        server_child_stopped(pid, status);
                    } else if WIFEXITED(status) || WIFSIGNALED(status) {
                        server_child_exited(pid, status);
                    }
                }
            }
        }
    }
}

unsafe fn server_child_exited(pid: pid_t, status: i32) {
    unsafe {
        'outer: for w in windows_iter() {
            for wp in window_panes(w) {
                if (*wp).pid == pid {
                    (*wp).status = status;
                    (*wp).flags |= WindowPaneFlags::PANE_STATUSREADY;

                    log_debug!("%%{} exited", (*wp).id);
                    (*wp).flags |= WindowPaneFlags::PANE_EXITED;

                    window_pane_wait_finish(&mut *wp);
                    spawn::spawn_editor_finish(&mut *wp);

                    if window_pane_destroy_ready(&*wp) {
                        server_destroy_pane(wp, 1);
                    }
                    break 'outer;
                }
            }
        }
        job_check_died(pid, status);
    }
}

unsafe fn server_child_stopped(pid: pid_t, status: i32) {
    unsafe {
        if WSTOPSIG(status) == SIGTTIN || WSTOPSIG(status) == SIGTTOU {
            return;
        }

        for w in windows_iter() {
            for wp in window_panes(w) {
                if (*wp).pid == pid && killpg(pid, SIGCONT) != 0 {
                    kill(pid, SIGCONT);
                }
            }
        }
        job_check_died(pid, status);
    }
}

