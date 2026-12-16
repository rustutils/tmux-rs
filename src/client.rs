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

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_ulonglong, c_void};
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use tmux_event::{Evbuffer, EventBase};
use tmux_log::{fatal, fatalx};
use tmux_protocol::{MsgCommand, MsgType, PROTOCOL_VERSION};

use crate::arguments::args_from_vector;
use crate::cmd::{cmd_list_any_have, cmd_list_free, cmd_pack_argv};
use crate::cmd_parse::cmd_parse_from_arguments;
use crate::compat::imsg::{IMSG_HEADER_SIZE, Imsg, MAX_IMSGSIZE};
use crate::compat::{WAIT_ANY, closefrom, strlcpy};
use crate::file::{
    file_read_cancel, file_read_open, file_write_close, file_write_data, file_write_left,
    file_write_open,
};
use crate::libc::{
    AF_UNIX, CREAD, CS8, EAGAIN, ECHILD, ECONNREFUSED, EINTR, ENAMETOOLONG, ENOENT, HUPCL, ICRNL,
    IXANY, LOCK_EX, LOCK_NB, O_CREAT, O_WRONLY, ONLCR, OPOST, SA_RESTART, SIG_DFL, SIG_IGN,
    SIGCHLD, SIGCONT, SIGHUP, SIGTERM, SIGTSTP, SIGWINCH, SOCK_STREAM, STDERR_FILENO, STDIN_FILENO,
    STDOUT_FILENO, TCSAFLUSH, TCSANOW, VMIN, VTIME, WNOHANG, cfgetispeed, cfgetospeed, cfmakeraw,
    cfsetispeed, cfsetospeed, close, connect, dup, environ, errno, execl, flock, getppid, isatty,
    kill, memcpy, memset, open, pid_t, sigaction, sigemptyset, sockaddr, sockaddr_un, socket,
    strerror, strlen, strsignal, system, tcgetattr, tcsetattr, termios, ttyname, unlink, waitpid,
};
use crate::options::options_free;
use crate::proc::{
    PeerHandler, PeerId, TmuxProc, proc_add_peer, proc_clear_signals, proc_exit, proc_flush_peer,
    proc_loop, proc_send, proc_set_signals, proc_start, proc_unblock_signals,
};
use crate::server::server_start;
use crate::tmux::{
    GLOBAL_OPTIONS, GLOBAL_S_OPTIONS, GLOBAL_W_OPTIONS, find_cwd, find_home, ptm_fd, setblocking,
    shell_argv0, shell_command, socket_path,
};
use crate::tty_term::tty_term_read_list;
use crate::{_s, ArgsValue, Client, ClientFiles, ClientFlag, CmdFlag, c, libc};

pub static mut CLIENT_PROC: *mut TmuxProc = null_mut();
pub static mut CLIENT_PEER: PeerId = PeerId(0);
pub static mut CLIENT_FLAGS: ClientFlag = ClientFlag::empty();
pub static mut CLIENT_SUSPENDED: i32 = 0;

#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
pub enum ClientExitReason {
    None,
    Detached,
    DetachedHup,
    LostTty,
    Terminated,
    LostServer,
    Exited,
    ServerExited,
    MessageProvided,
}

pub static mut CLIENT_EXITREASON: ClientExitReason = ClientExitReason::None;
pub static mut CLIENT_EXITFLAG: i32 = 0;
pub static mut CLIENT_EXITVAL: i32 = 0;
static mut CLIENT_EXITTYPE: MsgType = MsgType::Zero; // TODO
static mut CLIENT_EXITSESSION: Option<String> = None;
static mut CLIENT_EXITMESSAGE: Option<String> = None;
static mut CLIENT_EXECSHELL: Option<CString> = None;
static mut CLIENT_EXECCMD: Option<CString> = None;
static mut CLIENT_ATTACHED: i32 = 0;
static mut CLIENT_FILES: ClientFiles = BTreeMap::new();

pub unsafe fn client_get_lock(lockfile: &CStr) -> i32 {
    unsafe {
        log_debug!("lock file is {}", lockfile.to_string_lossy());

        let lockfd = open(lockfile.as_ptr().cast(), O_WRONLY | O_CREAT, 0o600);
        if lockfd == -1 {
            log_debug!("open failed: {}", strerror(errno!()));
            return -1;
        }

        if flock(lockfd, LOCK_EX | LOCK_NB) == -1 {
            log_debug!("flock failed: {}", strerror(errno!()));
            if errno!() != EAGAIN {
                return lockfd;
            }
            while flock(lockfd, LOCK_EX) == -1 && errno!() == EINTR {}
            close(lockfd);
            return -2;
        }
        log_debug!("flock succeeded");

        lockfd
    }
}

pub unsafe fn client_connect(base: *mut EventBase, path: *const u8, flags: ClientFlag) -> i32 {
    unsafe {
        let mut sa: sockaddr_un = zeroed();
        let mut fd;
        let mut lockfd = -1;
        let mut locked: i32 = 0;
        let mut lockfile: Option<CString> = None;

        sa.sun_family = AF_UNIX as libc::sa_family_t;
        let size = strlcpy(&raw mut sa.sun_path as _, path, size_of_val(&sa.sun_path));
        if size >= size_of_val(&sa.sun_path) {
            errno!() = ENAMETOOLONG;
            return -1;
        }
        log_debug!("socket is {}", _s(path));

        'failed: {
            'retry: loop {
                fd = socket(AF_UNIX, SOCK_STREAM, 0);
                if fd == -1 {
                    return -1;
                }

                log_debug!("trying connect");
                if connect(
                    fd,
                    &raw const sa as *const sockaddr,
                    size_of::<sockaddr_un>() as u32,
                ) == -1
                {
                    log_debug!("connect failed: {}", strerror(errno!()));
                    if errno!() != ECONNREFUSED && errno!() != ENOENT {
                        break 'failed;
                    }
                    if flags.intersects(ClientFlag::NOSTARTSERVER) {
                        break 'failed;
                    }
                    if !flags.intersects(ClientFlag::STARTSERVER) {
                        break 'failed;
                    }
                    close(fd);

                    if locked == 0 {
                        let mut name = CStr::from_ptr(path.cast()).to_bytes().to_vec();
                        name.extend_from_slice(b".lock");
                        let name = CString::new(name).unwrap();
                        lockfd = client_get_lock(&name);
                        lockfile = Some(name);
                        if lockfd < 0 {
                            log_debug!("didn't get lock ({})", lockfd);

                            lockfile = None;

                            if lockfd == -2 {
                                continue 'retry;
                            }
                        }
                        log_debug!("got lock ({})", lockfd);

                        locked = 1;
                        continue 'retry;
                    }

                    if lockfd >= 0 && unlink(path) != 0 && errno!() != ENOENT {
                        close(lockfd);
                        return -1;
                    }
                    fd = server_start(CLIENT_PROC, flags, base, lockfd, lockfile.as_deref());
                }

                break 'retry;
            }

            if locked != 0 && lockfd >= 0 {
                close(lockfd);
            }
            setblocking(fd, 0);
            return fd;
        }

        // failed:
        if locked != 0 {
            close(lockfd);
        }
        close(fd);
        -1
    }
}

pub unsafe fn client_exit_message() -> Cow<'static, str> {
    match unsafe { CLIENT_EXITREASON } {
        ClientExitReason::Detached => {
            unsafe {
                if let Some(session) = &*&raw const CLIENT_EXITSESSION {
                    return format!("detached (from session {session})").into();
                }
            }
            "detached".into()
        }
        ClientExitReason::DetachedHup => {
            unsafe {
                if let Some(session) = &*&raw const CLIENT_EXITSESSION {
                    return format!("detached and SIGHUP (from session {session})").into();
                }
            }
            "detached and SIGHUP".into()
        }
        ClientExitReason::LostTty => "lost tty".into(),
        ClientExitReason::Terminated => "terminated".into(),
        ClientExitReason::LostServer => "server exited unexpectedly".into(),
        ClientExitReason::Exited => "exited".into(),
        ClientExitReason::ServerExited => "server exited".into(),
        ClientExitReason::MessageProvided => unsafe {
            (*&raw const CLIENT_EXITMESSAGE).clone().unwrap_or_default().into()
        },
        ClientExitReason::None => "unknown reason".into(),
    }
}

unsafe fn client_exit() {
    unsafe {
        if file_write_left(&raw mut CLIENT_FILES) == 0 {
            proc_exit(CLIENT_PROC);
        }
    }
}

#[expect(clippy::deref_addrof)]
pub unsafe fn client_main(
    base: *mut EventBase,
    argv: &[CString],
    mut flags: ClientFlag,
    feat: i32,
) -> i32 {
    unsafe {
        let fd;
        let mut ttynam: *const u8;
        let msg: MsgType;
        let mut tio: termios = zeroed();
        let mut saved_tio: termios = zeroed();
        let mut caps = Vec::new();
        let values: Vec<ArgsValue>;

        if shell_command().is_some() {
            msg = MsgType::Shell;
            flags |= ClientFlag::STARTSERVER;
        } else if argv.is_empty() {
            msg = MsgType::Command;
            flags |= ClientFlag::STARTSERVER;
        } else {
            msg = MsgType::Command;

            values = args_from_vector(argv);
            match cmd_parse_from_arguments(&values, None) {
                Ok(cmdlist) => {
                    if cmd_list_any_have(cmdlist, CmdFlag::CMD_STARTSERVER) {
                        flags |= ClientFlag::STARTSERVER;
                    }
                    cmd_list_free(cmdlist);
                }
                Err(_error) => {}
            }
            // values Vec drops, freeing string allocations.
        }

        CLIENT_PROC = proc_start(c"client");
        proc_set_signals(CLIENT_PROC, Some(client_signal));

        // Like tmux 3.8, ask the server to wait for MSG_WRITE_DONE before it
        // treats a file write as finished, so write errors reach it.
        CLIENT_FLAGS = flags | ClientFlag::WRITE_ACK;
        log_debug!(
            "flags are {:#x}",
            (*&raw mut CLIENT_FLAGS).bits() as c_ulonglong
        );

        // #ifdef HAVE_SYSTEMD
        #[cfg(feature = "systemd")]
        {
            unsafe extern "C" {
                fn systemd_activated() -> i32;
            }
            if systemd_activated() != 0 {
                fd = server_start(CLIENT_PROC, flags, base, 0, None);
            } else {
                fd = client_connect(base, socket_path().as_ptr().cast(), CLIENT_FLAGS);
            }
        }
        #[cfg(not(feature = "systemd"))]
        {
            fd = client_connect(base, socket_path().as_ptr().cast(), CLIENT_FLAGS);
        }
        if fd == -1 {
            if errno!() == ECONNREFUSED {
                eprintln!("no server running on {}", socket_path().to_string_lossy());
            } else {
                eprintln!(
                    "error connecting to {} ({})",
                    socket_path().to_string_lossy(),
                    strerror(errno!())
                );
            }
            return 1;
        }
        CLIENT_PEER = proc_add_peer(CLIENT_PROC, fd, PeerHandler::Client);

        let cwd =
            find_cwd().map(|e| CString::new(e.into_os_string().into_string().unwrap()).unwrap());
        let cwd = cwd.as_deref().or_else(|| find_home()).unwrap_or(c"/");

        ttynam = ttyname(STDIN_FILENO);
        if ttynam.is_null() {
            ttynam = c!("");
        }

        let termname = std::env::var("TERM")
            .map(|s| CString::new(s).unwrap())
            .unwrap_or_default();

        /*
            // TODO no pledge
            if pledge( c!("stdio rpath wpath cpath unix sendfd proc exec tty"), null_mut()) != 0 {
                fatal( c!("pledge failed"));
            }
        */

        if isatty(STDIN_FILENO) != 0
            && !termname.is_empty()
        {
            match tty_term_read_list(&termname) {
                Ok(list) => caps = list,
                Err(cause) => {
                    eprintln!("{cause}");
                    return 1;
                }
            }
        }

        if ptm_fd() != -1 {
            close(ptm_fd());
        }
        options_free(GLOBAL_OPTIONS);
        options_free(GLOBAL_S_OPTIONS);
        options_free(GLOBAL_W_OPTIONS);

        if (*&raw const CLIENT_FLAGS).intersects(ClientFlag::CONTROLCONTROL) {
            if tcgetattr(STDIN_FILENO, &raw mut saved_tio) != 0 {
                eprintln!("tcgetattr failed: {}", strerror(errno!()));
                return 1;
            }
            cfmakeraw(&raw mut tio);
            tio.c_iflag = ICRNL | IXANY;
            tio.c_oflag = OPOST | ONLCR;
            #[cfg(feature = "nokerninfo")]
            {
                // tio.c_lflag = NOKERNINFO;
            }
            tio.c_cflag = CREAD | CS8 | HUPCL;
            tio.c_cc[VMIN] = 1;
            tio.c_cc[VTIME] = 0;
            cfsetispeed(&raw mut tio, cfgetispeed(&raw mut saved_tio));
            cfsetospeed(&raw mut tio, cfgetospeed(&raw mut saved_tio));
            tcsetattr(STDIN_FILENO, TCSANOW, &tio);
        }

        client_send_identify(ttynam, &termname, &caps, cwd, feat);
        proc_flush_peer(CLIENT_PEER);

        if msg == MsgType::Command {
            let packed = cmd_pack_argv(argv);
            if packed.len() > MAX_IMSGSIZE - size_of::<MsgCommand>() {
                eprintln!("command too long");
                return 1;
            }
            // A msg_command header (argc) followed by the packed argv.
            let argc = argv.len() as i32;
            let mut data = argc.to_ne_bytes().to_vec();
            data.extend_from_slice(&packed);

            if proc_send(CLIENT_PEER, msg, -1, data.as_ptr().cast(), data.len()) != 0 {
                eprintln!("failed to send command");
                return 1;
            }
        } else if msg == MsgType::Shell {
            proc_send(CLIENT_PEER, msg, -1, null_mut(), 0);
        }

        proc_loop(CLIENT_PROC, None);

        if CLIENT_EXITTYPE == MsgType::Exec {
            if (*&raw const CLIENT_FLAGS).intersects(ClientFlag::CONTROLCONTROL) {
                tcsetattr(STDOUT_FILENO, TCSAFLUSH, &saved_tio);
            }
            if let (Some(shell), Some(cmd)) = (&*&raw const CLIENT_EXECSHELL, &*&raw const CLIENT_EXECCMD) {
                client_exec(shell, Some(cmd));
            }
        }

        // Print the exit message, if any. The streams may still be
        // non-blocking here, they are only restored at the end so a control
        // client is not stuck while the terminal still has data for it
        // (upstream issue 5356). Output still in Rust's stdout buffer goes
        // first, the exit message is written to the fd directly.
        let _ = std::io::Write::flush(&mut std::io::stdout());
        if CLIENT_ATTACHED != 0 {
            if CLIENT_EXITREASON != ClientExitReason::None {
                client_write_all(STDOUT_FILENO, format!("[{}]\n", client_exit_message()).as_bytes());
            }

            let ppid = getppid();
            if CLIENT_EXITTYPE == MsgType::DetachKill && ppid > 1 {
                kill(ppid, SIGHUP);
            }
        } else if (*&raw const CLIENT_FLAGS).intersects(ClientFlag::CONTROL) {
            if CLIENT_EXITREASON != ClientExitReason::None {
                client_write_all(STDOUT_FILENO, format!("%exit {}\n", client_exit_message()).as_bytes());
            } else {
                client_write_all(STDOUT_FILENO, b"%exit\n");
            }
            if (*&raw const CLIENT_FLAGS).intersects(ClientFlag::CONTROL_WAITEXIT) {
                client_wait_exit(STDIN_FILENO);
            }
            if (*&raw const CLIENT_FLAGS).intersects(ClientFlag::CONTROLCONTROL) {
                client_write_all(STDOUT_FILENO, b"\x1b\\");
                tcsetattr(STDOUT_FILENO, TCSAFLUSH, &raw mut saved_tio);
            }
        } else if CLIENT_EXITREASON != ClientExitReason::None {
            client_write_all(STDERR_FILENO, format!("{}\n", client_exit_message()).as_bytes());
        }

        // Restore the streams to blocking.
        setblocking(STDIN_FILENO, 1);
        setblocking(STDOUT_FILENO, 1);
        setblocking(STDERR_FILENO, 1);

        CLIENT_EXITVAL
    }
}

/// Write all of `data` to `fd`. The client prints its exit message while
/// stdout may still be non-blocking, where `println!` would panic on
/// EAGAIN. When the fd would block this waits up to a second for it to
/// drain and then gives up, so a reader that never reads cannot hang the
/// client (C's stdio drops the data at once). Other errors also give up.
fn client_write_all(fd: i32, mut data: &[u8]) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    while !data.is_empty() {
        // SAFETY: data is a valid slice for its whole length.
        let n = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
        if n >= 0 {
            data = &data[n as usize..];
            continue;
        }
        match std::io::Error::last_os_error().raw_os_error() {
            Some(libc::EINTR) => {}
            Some(libc::EAGAIN) => {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    return;
                }
                let mut pfd = libc::pollfd { fd, events: libc::POLLOUT, revents: 0 };
                // SAFETY: pfd is a single valid pollfd.
                unsafe { libc::poll(&raw mut pfd, 1, left.as_millis().max(1) as i32) };
            }
            _ => return,
        }
    }
}

/// Wait until the terminal sends an empty line or closes `fd`. A control
/// client started with the wait-exit flag does this after printing %exit,
/// so a terminal that wraps tmux (such as iTerm2) can finish reading.
/// `fd` may be non-blocking, so this polls instead of blocking in read.
fn client_wait_exit(fd: i32) {
    let mut buf: Vec<u8> = Vec::new();
    loop {
        // Use lines that are already buffered first.
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let empty = pos == 0;
            buf.drain(..=pos);
            if empty {
                break;
            }
            continue;
        }

        let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        // SAFETY: pfd is a single valid pollfd.
        if unsafe { libc::poll(&raw mut pfd, 1, -1) } == -1 {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            break;
        }

        let mut chunk = [0u8; 4096];
        // SAFETY: chunk is writable for its whole length.
        let n = unsafe { libc::read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
        if n == 0 {
            break;
        }
        if n < 0 {
            match std::io::Error::last_os_error().raw_os_error() {
                Some(libc::EAGAIN) | Some(libc::EINTR) => continue,
                _ => break,
            }
        }
        buf.extend_from_slice(&chunk[..n as usize]);
    }
}

unsafe fn client_send_identify(
    ttynam: *const u8,
    termname: &CStr,
    caps: &[CString],
    cwd: &CStr,
    mut feat: i32,
) {
    unsafe {
        let mut flags: ClientFlag = CLIENT_FLAGS;

        proc_send(
            CLIENT_PEER,
            MsgType::IdentifyLongFlags,
            -1,
            &raw mut flags as _,
            size_of::<u64>(),
        );
        proc_send(
            CLIENT_PEER,
            MsgType::IdentifyLongFlags,
            -1,
            &raw mut CLIENT_FLAGS as _,
            size_of::<u64>(),
        );

        proc_send(
            CLIENT_PEER,
            MsgType::IdentifyTerm,
            -1,
            termname.as_ptr().cast(),
            termname.to_bytes_with_nul().len(),
        );
        proc_send(
            CLIENT_PEER,
            MsgType::IdentifyFeatures,
            -1,
            &raw mut feat as _,
            size_of::<i32>(),
        );

        proc_send(
            CLIENT_PEER,
            MsgType::IdentifyTtyName,
            -1,
            ttynam as _,
            strlen(ttynam) + 1,
        );
        proc_send(
            CLIENT_PEER,
            MsgType::IdentifyCwd,
            -1,
            cwd.as_ptr().cast(),
            cwd.to_bytes_with_nul().len(),
        );

        for cap in caps {
            let cap = cap.as_bytes_with_nul();
            proc_send(CLIENT_PEER, MsgType::IdentifyTerminfo, -1, cap.as_ptr().cast(), cap.len());
        }

        let fd = dup(STDIN_FILENO);
        if fd == -1 {
            fatal("dup failed");
        }
        proc_send(CLIENT_PEER, MsgType::IdentifyStdin, fd, null_mut(), 0);

        let fd = dup(STDOUT_FILENO);
        if fd == -1 {
            fatal("dup failed");
        }
        proc_send(CLIENT_PEER, MsgType::IdentifyStdout, fd, null_mut(), 0);

        let mut pid = std::process::id() as i32;
        proc_send(
            CLIENT_PEER,
            MsgType::IdentifyClientPid,
            -1,
            &raw mut pid as _,
            size_of::<i32>(),
        );

        let mut ss = environ;
        while !(*ss).is_null() {
            let sslen = strlen(*ss) + 1;
            if sslen > MAX_IMSGSIZE - IMSG_HEADER_SIZE {
                ss = ss.add(1);
                continue;
            }
            proc_send(
                CLIENT_PEER,
                MsgType::IdentifyEnviron,
                -1,
                *ss as _,
                sslen,
            );
            ss = ss.add(1);
        }

        proc_send(CLIENT_PEER, MsgType::IdentifyDone, -1, null_mut(), 0);
    }
}

#[expect(clippy::deref_addrof)]
unsafe fn client_exec(shell: &CStr, shellcmd: Option<&CStr>) {
    unsafe {
        log_debug!("shell {}, command {:?}", shell.to_string_lossy(), shellcmd);
        let argv0 = shell_argv0(
            shell.to_bytes(),
            (*&raw const CLIENT_FLAGS).intersects(ClientFlag::LOGIN),
        );

        std::env::set_var("SHELL", <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(shell.to_bytes()));

        proc_clear_signals(CLIENT_PROC, 1);
        proc_unblock_signals();

        setblocking(STDIN_FILENO, 1);
        setblocking(STDOUT_FILENO, 1);
        setblocking(STDERR_FILENO, 1);
        closefrom(STDERR_FILENO + 1);

        execl(
            shell.as_ptr(),
            argv0.as_ptr(),
            c"-c".as_ptr(),
            shellcmd.map_or(null(), CStr::as_ptr),
            null_mut::<c_void>(),
        );
        fatal("execl failed");
    }
}

unsafe fn client_signal(sig: i32) {
    unsafe {
        let mut sigact: sigaction = zeroed();
        let mut status: i32 = 0;
        let mut pid: pid_t;

        log_debug!("{}: {}", "client_signal", _s(strsignal(sig).cast::<u8>()));
        if sig == SIGCHLD {
            loop {
                pid = waitpid(WAIT_ANY, &raw mut status, WNOHANG);
                if pid == 0 {
                    break;
                }
                if pid == -1 {
                    if errno!() == ECHILD {
                        break;
                    }
                    log_debug!("waitpid failed: {}", strerror(errno!()));
                }
            }
        } else if CLIENT_ATTACHED == 0 {
            if sig == SIGTERM || sig == SIGHUP {
                proc_exit(CLIENT_PROC);
            }
        } else {
            match sig {
                SIGHUP => {
                    CLIENT_EXITREASON = ClientExitReason::LostTty;
                    CLIENT_EXITVAL = 1;
                    proc_send(CLIENT_PEER, MsgType::Exiting, -1, null_mut(), 0);
                }
                SIGTERM => {
                    if CLIENT_SUSPENDED == 0 {
                        CLIENT_EXITREASON = ClientExitReason::Terminated;
                    }
                    CLIENT_EXITVAL = 1;
                    proc_send(CLIENT_PEER, MsgType::Exiting, -1, null_mut(), 0);
                }
                SIGWINCH => {
                    proc_send(CLIENT_PEER, MsgType::Resize, -1, null_mut(), 0);
                }
                SIGCONT => {
                    memset(&raw mut sigact as _, 0, size_of::<sigaction>());
                    sigemptyset(&raw mut sigact.sa_mask);
                    sigact.sa_flags = SA_RESTART;
                    sigact.sa_sigaction = SIG_IGN;
                    if sigaction(SIGTSTP, &raw mut sigact, null_mut()) != 0 {
                        fatal("sigaction failed");
                    }
                    proc_send(CLIENT_PEER, MsgType::Wakeup, -1, null_mut(), 0);
                    CLIENT_SUSPENDED = 0;
                }
                _ => (),
            }
        }
    }
}

unsafe fn client_file_check_cb(
    _c: *mut Client,
    _path: *mut u8,
    _error: i32,
    _closed: i32,
    _buffer: *mut Evbuffer,
    _data: *mut c_void,
) {
    unsafe {
        if CLIENT_EXITFLAG != 0 {
            client_exit();
        }
    }
}

/// Handles a message from the server, or its loss when `imsg` is null.
///
/// # Safety
/// `imsg` must be null or a valid message.
pub(crate) unsafe fn client_dispatch(imsg: *mut Imsg) {
    unsafe {
        if imsg.is_null() {
            if CLIENT_EXITFLAG == 0 {
                CLIENT_EXITREASON = ClientExitReason::LostServer;
                CLIENT_EXITVAL = 1;
            }
            proc_exit(CLIENT_PROC);
            return;
        }

        if CLIENT_ATTACHED != 0 {
            client_dispatch_attached(imsg);
        } else {
            client_dispatch_wait(imsg);
        }
    }
}

unsafe fn client_dispatch_exit_message(mut data: *const u8, mut datalen: usize) {
    unsafe {
        let mut retval = 0;
        const SIZE_OF_RETVAL: usize = size_of::<i32>();

        if datalen < SIZE_OF_RETVAL && datalen != 0 {
            fatalx("bad MSG_EXIT size");
        }

        if datalen >= SIZE_OF_RETVAL {
            memcpy(&raw mut retval as _, data as _, SIZE_OF_RETVAL);
            CLIENT_EXITVAL = retval;
        }

        if datalen > SIZE_OF_RETVAL {
            datalen -= SIZE_OF_RETVAL;
            data = data.add(SIZE_OF_RETVAL);

            // The message ends at its first NUL; the last byte is always
            // taken as one.
            let bytes = std::slice::from_raw_parts(data, datalen - 1);
            let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            CLIENT_EXITMESSAGE = Some(String::from_utf8_lossy(&bytes[..end]).into_owned());

            CLIENT_EXITREASON = ClientExitReason::MessageProvided;
        }
    }
}

#[expect(clippy::deref_addrof)]
unsafe fn client_dispatch_wait(imsg: *mut Imsg) {
    // static mut PLEDGE_APPLIED: i32 = 0;

    unsafe {
        /*
        // TODO no pledge
        if pledge_applied == 0 {
            if pledge("stdio rpath wpath cpath unix proc exec tty", null_mut()) != 0 {
                fatal( c!("pledge failed"));
            }
            pledge_applied = 1;
        }
        */

        let data: *mut u8 = (*imsg).data as _;
        let datalen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;

        let Ok(msg_hdr_type) = MsgType::try_from((*imsg).hdr.type_) else {
            // Like C tmux, ignore message types we do not know.
            log_debug!("unknown message type {}", (*imsg).hdr.type_);
            return;
        };
        match msg_hdr_type {
            MsgType::Exit | MsgType::Shutdown => {
                client_dispatch_exit_message(data, datalen);
                CLIENT_EXITFLAG = 1;
                client_exit();
            }
            MsgType::Ready => {
                if datalen != 0 {
                    fatalx("bad MSG_READY size");
                }

                CLIENT_ATTACHED = 1;
                proc_send(CLIENT_PEER, MsgType::Resize, -1, null_mut(), 0);
            }
            MsgType::Version => {
                if datalen != 0 {
                    fatalx("bad MSG_VERSION size");
                }

                eprintln!(
                    "protocol version mismatch (client {}, server {})",
                    PROTOCOL_VERSION,
                    (*imsg).hdr.peerid & 0xff,
                );
                CLIENT_EXITVAL = 1;
                proc_exit(CLIENT_PROC);
            }
            MsgType::Flags => {
                if datalen != size_of::<u64>() {
                    fatalx("bad MSG_FLAGS string");
                }

                memcpy(
                    &raw mut CLIENT_FLAGS as *mut c_void,
                    data as *const c_void,
                    size_of::<u64>(),
                );
                log_debug!(
                    "new flags are {:#x}",
                    (*&raw const CLIENT_FLAGS).bits() as c_ulonglong
                );
            }
            MsgType::Shell => {
                if datalen == 0 || *data.add(datalen - 1) != b'\0' {
                    fatalx("bad MSG_SHELL string");
                }

                client_exec(CStr::from_ptr(data.cast()), shell_command());
            }
            MsgType::Detach | MsgType::DetachKill => {
                proc_send(CLIENT_PEER, MsgType::Exiting, -1, null_mut(), 0);
            }
            MsgType::Exited => proc_exit(CLIENT_PROC),
            MsgType::ReadOpen => {
                file_read_open(
                    &raw mut CLIENT_FILES,
                    CLIENT_PEER,
                    imsg,
                    1,
                    !(*&raw const CLIENT_FLAGS).intersects(ClientFlag::CONTROL) as i32,
                    Some(client_file_check_cb),
                    null_mut(),
                );
            }
            MsgType::ReadCancel => file_read_cancel(&raw mut CLIENT_FILES, imsg),
            MsgType::WriteOpen => {
                file_write_open(
                    &raw mut CLIENT_FILES,
                    CLIENT_PEER,
                    imsg,
                    1,
                    !(*&raw const CLIENT_FLAGS).intersects(ClientFlag::CONTROL) as i32,
                    Some(client_file_check_cb),
                    null_mut(),
                );
            }
            MsgType::Write => file_write_data(&raw mut CLIENT_FILES, imsg),
            MsgType::WriteClose => file_write_close(&raw mut CLIENT_FILES, imsg),
            MsgType::OldStderr | MsgType::OldStdin | MsgType::OldStdout => {
                eprintln!("server version is too old for client");
                proc_exit(CLIENT_PROC);
            }
            _ => (), // TODO
        }
    }
}

#[expect(clippy::deref_addrof)]
unsafe fn client_dispatch_attached(imsg: *mut Imsg) {
    unsafe {
        let mut sigact: sigaction = zeroed();
        let data: *mut u8 = (*imsg).data as _;
        let datalen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;

        let Ok(mht) = MsgType::try_from((*imsg).hdr.type_) else {
            // Like C tmux, ignore message types we do not know.
            log_debug!("unknown message type {}", (*imsg).hdr.type_);
            return;
        };
        match mht {
            MsgType::Flags => {
                if datalen != size_of::<u64>() {
                    // TODO use size_of_val_raw
                    fatalx("bad MSG_FLAGS string");
                }

                memcpy(
                    &raw mut CLIENT_FLAGS as *mut c_void,
                    data as *const c_void,
                    size_of::<u64>(),
                );
                log_debug!(
                    "new flags are {:#x}",
                    (*&raw const CLIENT_FLAGS).bits() as c_ulonglong
                );
            }
            MsgType::Detach | MsgType::DetachKill => {
                if datalen == 0 || *data.add(datalen - 1) != b'\0' {
                    fatalx("bad MSG_DETACH string");
                }

                CLIENT_EXITSESSION = Some(CStr::from_ptr(data.cast()).to_string_lossy().into_owned());
                CLIENT_EXITTYPE = mht;
                if (*imsg).hdr.type_ == MsgType::DetachKill as u32 {
                    CLIENT_EXITREASON = ClientExitReason::DetachedHup;
                } else {
                    CLIENT_EXITREASON = ClientExitReason::Detached;
                }
                proc_send(CLIENT_PEER, MsgType::Exiting, -1, null_mut(), 0);
            }
            MsgType::Exec => {
                if datalen == 0 || *data.add(datalen - 1) != b'\0' || strlen(data) + 1 == datalen {
                    fatalx("bad MSG_EXEC string");
                }
                CLIENT_EXECCMD = Some(CStr::from_ptr(data.cast()).to_owned());
                CLIENT_EXECSHELL = Some(CStr::from_ptr(data.add(strlen(data) + 1).cast()).to_owned());

                CLIENT_EXITTYPE = mht;
                proc_send(CLIENT_PEER, MsgType::Exiting, -1, null_mut(), 0);
            }
            MsgType::Exit => {
                client_dispatch_exit_message(data, datalen);
                if CLIENT_EXITREASON == ClientExitReason::None {
                    CLIENT_EXITREASON = ClientExitReason::Exited;
                }
                proc_send(CLIENT_PEER, MsgType::Exiting, -1, null_mut(), 0);
            }
            MsgType::Exited => {
                if datalen != 0 {
                    fatalx("bad MSG_EXITED size");
                }

                proc_exit(CLIENT_PROC);
            }
            MsgType::Shutdown => {
                if datalen != 0 {
                    fatalx("bad MSG_SHUTDOWN size");
                }

                proc_send(CLIENT_PEER, MsgType::Exiting, -1, null_mut(), 0);
                CLIENT_EXITREASON = ClientExitReason::ServerExited;
                CLIENT_EXITVAL = 1;
            }
            MsgType::Suspend => {
                if datalen != 0 {
                    fatalx("bad MSG_SUSPEND size");
                }

                memset(&raw mut sigact as _, 0, size_of::<sigaction>());
                sigemptyset(&raw mut sigact.sa_mask);
                sigact.sa_flags = SA_RESTART;
                sigact.sa_sigaction = SIG_DFL;
                if sigaction(SIGTSTP, &raw mut sigact, null_mut()) != 0 {
                    fatal("sigaction failed");
                }
                CLIENT_SUSPENDED = 1;
                kill(std::process::id() as i32, SIGTSTP);
            }
            MsgType::Lock => {
                if datalen == 0 || *data.add(datalen - 1) != b'\0' {
                    fatalx("bad MSG_LOCK string");
                }

                system(data.cast());
                proc_send(CLIENT_PEER, MsgType::Unlock, -1, null_mut(), 0);
            }
            _ => (),
        }
    }
}
