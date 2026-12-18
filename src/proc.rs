// Copyright (c) 2015 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::{CStr, c_int, c_void};
use std::mem::{MaybeUninit, zeroed};
use std::ptr::null_mut;

use tmux_event::{
    EV_READ, EV_WRITE, EVLOOP_ONCE, IoHandle, SignalHandle, event_get_method, event_get_version,
    event_loop, io_register, signal_register,
};
use tmux_log::{fatal, log_open, log_toggle};
use tmux_protocol::{MsgType, PROTOCOL_VERSION};

use crate::client::client_dispatch;
use crate::compat::imsg::{
    Imsg, ImsgBuf, Message, imsg_clear, imsg_compose, imsg_flush, imsg_free, imsg_get, imsg_init,
    imsg_read,
};
use crate::compat::imsg_buffer::msgbuf_write;
use crate::compat::{getpeereid, setproctitle_};
#[cfg(feature = "utf8proc")]
use crate::ffi::cstr_to_string_lossy;
use crate::libc;
use crate::libc::{
    AF_UNIX, EAGAIN, PF_UNSPEC, SA_RESTART, SIG_DFL, SIG_IGN, SIG_UNBLOCK, SIGCHLD, SIGCONT,
    SIGHUP, SIGINT, SIGPIPE, SIGQUIT, SIGTERM, SIGTSTP, SIGTTIN, SIGTTOU, SIGUSR1, SIGUSR2,
    SIGWINCH, close, errno, gid_t, pid_t, sigaction, sigaddset, sigemptyset, sigprocmask,
    sigset_t, socketpair, uid_t, uname, utsname,
};
use crate::server::client::{ClientId, client_from_id, server_client_dispatch};
use crate::tmux::{getversion, socket_path};

/// The client or the server process: its name, whether its loop is to
/// end, and its signal events. There is one per process, in [`PROC`];
/// a server forked from a client replaces the client's.
pub struct TmuxProc {
    /// "client" or "server", for the log.
    name: &'static CStr,
    /// Set by [`proc_exit`]: the loop ends after the current pass.
    exit: bool,
    /// The signals the process handles, registered with the loop.
    signals: Vec<SignalHandle>,
}

/// The signals a process handles through its event loop.
const PROC_SIGNALS: [c_int; 8] = [SIGINT, SIGHUP, SIGCHLD, SIGCONT, SIGTERM, SIGUSR1, SIGUSR2, SIGWINCH];

impl TmuxProc {
    fn new(name: &'static CStr) -> Self {
        Self {
            name,
            exit: false,
            signals: Vec::new(),
        }
    }
}

pub const PEER_BAD: i32 = 0x1;

/// A peer's number, never reused. Who talks to a peer (a client, its
/// files, the client process) keeps this and looks the peer up for
/// each use, so a peer that was removed is found missing instead of
/// read after it was freed. 0 is no peer.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct PeerId(pub u32);

thread_local! {
    /// Every peer of the process by ID. The peers are boxed by
    /// proc_add_peer and dropped by proc_remove_peer.
    static PEERS: RefCell<BTreeMap<PeerId, *mut TmuxPeer>> =
        const { RefCell::new(BTreeMap::new()) };
    /// The ID of the next peer.
    static NEXT_PEER: std::cell::Cell<u32> = const { std::cell::Cell::new(1) };
    /// The process, from `proc_start` on.
    static PROC: RefCell<Option<TmuxProc>> = const { RefCell::new(None) };
}

/// Runs `f` on the process. Panics before `proc_start`.
fn with_proc<R>(f: impl FnOnce(&mut TmuxProc) -> R) -> R {
    PROC.with_borrow_mut(|p| f(p.as_mut().expect("proc_start was not called")))
}

/// The peer with `id`, if it was not removed.
fn peer_get(id: PeerId) -> Option<*mut TmuxPeer> {
    PEERS.with_borrow(|peers| peers.get(&id).copied())
}

/// Who handles the messages a peer receives. A message of None means the
/// peer is gone or broken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerHandler {
    /// A client connected to the server: `server_client_dispatch`.
    Server(ClientId),
    /// The server, seen from the client process: `client_dispatch`.
    Client,
}

pub struct TmuxPeer {
    pub id: PeerId,

    pub ibuf: ImsgBuf,
    pub event: Option<IoHandle>,
    pub uid: uid_t,
    pub gid: gid_t,

    pub flags: i32,

    pub handler: PeerHandler,
}

/// Hands a message (or None for a lost peer) to the peer's handler.
///
/// # Safety
/// `peer` must be a valid peer.
unsafe fn proc_dispatch(peer: *mut TmuxPeer, msg: Option<&mut Message<'_>>) {
    unsafe {
        match (*peer).handler {
            PeerHandler::Server(id) => {
                // The peer is removed when its client is lost, so the
                // client is there.
                if let Some(c) = client_from_id(id) {
                    server_client_dispatch(msg, c);
                }
            }
            PeerHandler::Client => client_dispatch(msg.as_deref()),
        }
    }
}

/// Peer I/O callback, called when the peer fd is readable or writable.
/// A handler may remove the peer (a client that is lost), so the peer
/// is looked up again after each message it handles.
///
/// # Safety
/// The handlers are C-shaped code.
pub unsafe fn proc_event_cb_fire(id: PeerId, events: i16) {
    unsafe {
        let Some(peer) = peer_get(id) else { return };
        let mut imsg: MaybeUninit<Imsg> = MaybeUninit::<Imsg>::uninit();
        let imsg = imsg.as_mut_ptr();

        if (*peer).flags & PEER_BAD == 0 && events & EV_READ != 0 {
            let mut n = imsg_read(&raw mut (*peer).ibuf);
            if (n == -1 && errno!() != EAGAIN) || n == 0 {
                proc_dispatch(peer, None);
                return;
            }
            loop {
                n = imsg_get(&raw mut (*peer).ibuf, imsg);
                if n == -1 {
                    proc_dispatch(peer, None);
                    return;
                }
                if n == 0 {
                    break;
                }
                let mut msg = Message::new(&mut *imsg);
                log_debug!("peer {:p} message {:?}", peer, msg.msg_type());

                if peer_check_version(peer, &msg) != 0 {
                    if let Some(fd) = msg.take_fd() {
                        close(fd);
                    }
                    imsg_free(imsg);
                    break;
                }

                proc_dispatch(peer, Some(&mut msg));
                imsg_free(imsg);
                if peer_get(id).is_none() {
                    return;
                }
            }
        }

        if events & EV_WRITE != 0
            && msgbuf_write((&raw mut (*peer).ibuf.w).cast()) <= 0
            && errno!() != EAGAIN
        {
            proc_dispatch(peer, None);
            return;
        }

        if ((*peer).flags & PEER_BAD != 0) && (*peer).ibuf.w.queued == 0 {
            proc_dispatch(peer, None);
            return;
        }

        proc_update_event(peer);
    }
}


unsafe fn peer_check_version(peer: *mut TmuxPeer, msg: &Message<'_>) -> i32 {
    unsafe {
        let version = msg.hdr().peerid & 0xff;
        if msg.hdr().type_ != MsgType::Version as u32 && version != PROTOCOL_VERSION as u32 {
            log_debug!("peer {:p} bad version {}", peer, version);

            proc_send((*peer).id, MsgType::Version, -1, null_mut(), 0);
            (*peer).flags |= PEER_BAD;

            return -1;
        }
        0
    }
}

unsafe fn proc_update_event(peer: *mut TmuxPeer) {
    unsafe {
        let id = (*peer).id;
        // Drop existing registration and re-register with current interest.
        (*peer).event = None;

        let mut events: i16 = EV_READ;
        if (*peer).ibuf.w.queued > 0 {
            events |= EV_WRITE;
        }
        (*peer).event = io_register(
            (*peer).ibuf.fd,
            events,
            Box::new(move |_fd, fired| proc_event_cb_fire(id, fired)),
        );
    }
}

/// Queues a message to the peer `id`. -1 if the peer is gone or bad
/// or the message cannot be composed.
///
/// # Safety
/// `buf` must be valid for `len` bytes.
pub unsafe fn proc_send(
    id: PeerId,
    type_: MsgType,
    fd: i32,
    buf: *const c_void,
    len: usize,
) -> i32 {
    unsafe {
        let Some(peer) = peer_get(id) else {
            return -1;
        };
        let ibuf = &raw mut (*peer).ibuf;
        let vp = buf;

        if (*peer).flags & PEER_BAD != 0 {
            return -1;
        }
        // log_debug_!("sending message {type_:?} to peer {peer:p} ({len} bytes)");

        let retval = imsg_compose(ibuf, type_ as u32, PROTOCOL_VERSION as u32, -1, fd, vp, len);
        if retval != 1 {
            return -1;
        }
        proc_update_event(peer);
        0
    }
}

/// Starts the process `name`: opens its log and makes it the process
/// of this thread, in place of any before.
pub unsafe fn proc_start(name: &'static CStr) {
    unsafe {
        log_open(name);
        setproctitle_(
            c"%s (%s)".as_ptr().cast(),
            name.as_ptr().cast::<u8>(),
            socket_path().as_ptr().cast(),
        );

        // All zero is an empty utsname, what is logged when uname fails.
        let mut u: utsname = zeroed();
        if uname(&raw mut u) < 0 {
            u = zeroed();
        }
        let field = |f| CStr::from_ptr(f).to_string_lossy().into_owned();

        log_debug!(
            "{} started ({}): version {}, socket {}, protocol {}",
            name.to_string_lossy(),
            std::process::id(),
            getversion(),
            socket_path().to_string_lossy(),
            PROTOCOL_VERSION,
        );
        log_debug!(
            "on {} {} {}",
            field(u.sysname.as_ptr()),
            field(u.release.as_ptr()),
            field(u.version.as_ptr()),
        );
        log_debug!(
            "using {} {}",
            event_get_version(),
            event_get_method()
        );
        #[cfg(feature = "utf8proc")]
        {
            log_debug!("using utf8proc {}", cstr_to_string_lossy(utf8proc_version().cast()));
        }

        PROC.set(Some(TmuxProc::new(name)));
    }
}

/// Runs the event loop until [`proc_exit`] is called or `loopcb`
/// returns non-zero.
pub unsafe fn proc_loop(loopcb: Option<unsafe fn() -> i32>) {
    unsafe {
        let name = with_proc(|p| p.name);
        log_debug!("{} loop enter", name.to_string_lossy());
        loop {
            event_loop(EVLOOP_ONCE);
            if with_proc(|p| p.exit) {
                break;
            }
            if let Some(loopcb) = loopcb
                && loopcb() != 0
            {
                break;
            }
        }
        log_debug!("{} loop exit", name.to_string_lossy());
    }
}

/// Writes what is queued for every peer and ends the loop after the
/// current pass.
pub unsafe fn proc_exit() {
    unsafe {
        for peer in PEERS.with_borrow(|peers| peers.values().copied().collect::<Vec<_>>()) {
            imsg_flush(&raw mut (*peer).ibuf);
        }
        with_proc(|p| p.exit = true);
    }
}

/// Ignores the signals tmux does not handle, and hands the ones it
/// does to `signalcb` from the event loop.
pub unsafe fn proc_set_signals(signalcb: unsafe fn(i32)) {
    unsafe {
        let mut sa: sigaction = zeroed();

        sigemptyset(&raw mut sa.sa_mask);
        sa.sa_flags = SA_RESTART;
        sa.sa_sigaction = SIG_IGN;

        sigaction(SIGPIPE, &sa, null_mut());
        sigaction(SIGTSTP, &sa, null_mut());
        sigaction(SIGTTIN, &sa, null_mut());
        sigaction(SIGTTOU, &sa, null_mut());
        sigaction(SIGQUIT, &sa, null_mut());

        let signals = PROC_SIGNALS
            .iter()
            .filter_map(|&sig| signal_register(sig, Box::new(move || signalcb(sig))))
            .collect();
        with_proc(|p| p.signals = signals);
    }
}

/// Clear signal event registrations and optionally reset signal dispositions.
///
/// When `defaults` is false, this is called in the server process itself (e.g. after
/// the initial fork in `server_start`) and we must go through `event_del` to
/// properly unregister calloop sources from this process's event loop.
///
/// When `defaults` is true, this is called in a **forked child** that is
/// about to `exec()` (`spawn_pane`, `job_run`, pipe-pane, etc.).  In that case we
/// must NOT call `event_del`, because calloop's unregister path issues
/// `epoll_ctl(DEL)` which operates on the **shared kernel epoll instance**,
/// removing the parent server's signal registrations.  The child's copies of
/// the signalfd and epoll file descriptors will be closed by `closefrom()` or
/// `exec()`'s CLOEXEC without affecting the parent.
pub unsafe fn proc_clear_signals(defaults: bool) {
    unsafe {
        let mut sa: sigaction = zeroed();

        sigemptyset(&raw mut sa.sa_mask);
        sa.sa_flags = SA_RESTART;
        sa.sa_sigaction = SIG_DFL;

        sigaction(SIGPIPE, &raw mut sa, null_mut());
        sigaction(SIGTSTP, &raw mut sa, null_mut());

        let signals = PROC.with_borrow_mut(|p| p.as_mut().map(|p| std::mem::take(&mut p.signals)));
        if !defaults {
            // Server process: properly unregister from our own event loop.
            drop(signals);
        } else {
            // Forked child: reset signal dispositions to defaults.
            // Do NOT drop the SignalHandles. Their Drop impl would call
            // epoll_ctl(DEL) on the shared kernel epoll, corrupting the
            // parent's event loop.  Forget them instead. The child will
            // exec() shortly and the leaked memory is harmless.
            std::mem::forget(signals);

            sigaction(SIGINT, &sa, null_mut());
            sigaction(SIGQUIT, &sa, null_mut());
            sigaction(SIGHUP, &sa, null_mut());
            sigaction(SIGCHLD, &sa, null_mut());
            sigaction(SIGCONT, &sa, null_mut());
            sigaction(SIGTERM, &sa, null_mut());
            sigaction(SIGUSR1, &sa, null_mut());
            sigaction(SIGUSR2, &sa, null_mut());
            sigaction(SIGWINCH, &sa, null_mut());
        }
    }
}

/// Unblock the signals that calloop's signalfd keeps masked.
///
/// The event backend blocks signals (INT, HUP, CHLD, CONT, TERM, USR1,
/// USR2, WINCH) so they are delivered to the signalfd rather than to
/// signal handlers.  Forked children inherit this mask, and the callers'
/// `sigprocmask(SIG_SETMASK, &oldset)` restores it, but `oldset` was
/// captured while the signals were blocked, so it keeps them blocked.
///
/// Call this in forked children **after** restoring `oldset` to ensure the
/// child process can receive signals normally before `exec()`.
pub unsafe fn proc_unblock_signals() {
    unsafe {
        let mut unblock: sigset_t = zeroed();
        sigemptyset(&raw mut unblock);
        sigaddset(&raw mut unblock, SIGINT);
        sigaddset(&raw mut unblock, SIGHUP);
        sigaddset(&raw mut unblock, SIGCHLD);
        sigaddset(&raw mut unblock, SIGCONT);
        sigaddset(&raw mut unblock, SIGTERM);
        sigaddset(&raw mut unblock, SIGUSR1);
        sigaddset(&raw mut unblock, SIGUSR2);
        sigaddset(&raw mut unblock, SIGWINCH);
        sigprocmask(SIG_UNBLOCK, &raw mut unblock, null_mut());
    }
}

/// Adds a peer on `fd` to the process and returns its ID.
pub unsafe fn proc_add_peer(fd: i32, handler: PeerHandler) -> PeerId {
    unsafe {
        let id = PeerId(NEXT_PEER.get());
        NEXT_PEER.set(id.0 + 1);
        // Zeroed, then every field that zero is not valid for is written
        // before the peer is used: the handler, the event and the imsgbuf.
        // Allocated as Box would, so proc_remove_peer drops it as a Box.
        let layout = std::alloc::Layout::new::<TmuxPeer>();
        let peer = std::alloc::alloc_zeroed(layout).cast::<TmuxPeer>();
        if peer.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        (*peer).id = id;

        std::ptr::write(&raw mut (*peer).handler, handler);

        imsg_init(&raw mut (*peer).ibuf, fd);
        std::ptr::write(&raw mut (*peer).event, None);

        if getpeereid(fd, &raw mut (*peer).uid, &raw mut (*peer).gid) != 0 {
            (*peer).uid = uid_t::MAX;
            (*peer).gid = gid_t::MAX;
        }

        log_debug!("add peer {:p}: {} ({:?})", peer, fd, handler);
        PEERS.with_borrow_mut(|peers| peers.insert(id, peer));

        proc_update_event(peer);
        id
    }
}

/// Removes the peer `id`: its events, its messages, its fd. Nothing if
/// it is gone already.
///
/// # Safety
/// Closes the peer's fd.
pub unsafe fn proc_remove_peer(id: PeerId) {
    unsafe {
        let Some(peer) = PEERS.with_borrow_mut(|peers| peers.remove(&id)) else {
            return;
        };
        log_debug!("remove peer {:p}", peer);

        (*peer).event = None;
        imsg_clear(&raw mut (*peer).ibuf);

        close((*peer).ibuf.fd);
        drop(Box::from_raw(peer));
    }
}

/// Marks the peer `id` bad: it sends nothing more and is dispatched as
/// lost once its queue is written.
pub fn proc_kill_peer(id: PeerId) {
    if let Some(peer) = peer_get(id) {
        // SAFETY: a peer in PEERS is valid until proc_remove_peer takes
        // it out, and nothing else borrows it here.
        unsafe { (*peer).flags |= PEER_BAD };
    }
}

/// Writes what is queued for the peer `id` now.
///
/// # Safety
/// Writes to the peer's fd.
pub unsafe fn proc_flush_peer(id: PeerId) {
    unsafe {
        if let Some(peer) = peer_get(id) {
            imsg_flush(&raw mut (*peer).ibuf);
        }
    }
}

/// Turns the log on or off.
pub fn proc_toggle_log() {
    log_toggle(with_proc(|p| p.name));
}

/// Forks the server: the child detaches with daemon and keeps one end
/// of a socket pair, the parent the other. Returns the child's PID in the
/// parent and 0 in the child, with the end of the pair each keeps.
pub unsafe fn proc_fork_and_daemon() -> (pid_t, i32) {
    unsafe {
        let mut pair: [c_int; 2] = [0; 2];

        if socketpair(
            AF_UNIX,
            libc::SOCK_STREAM,
            PF_UNSPEC,
            &raw mut pair as *mut i32,
        ) != 0
        {
            fatal("socketpair failed");
        }

        match libc::fork() {
            -1 => fatal("fork failed"),
            0 => {
                close(pair[0]);
                // libc has no daemon on macOS: tmux's own, as tmux uses.
                if tmux_compat::daemon(true, false).is_err() {
                    fatal("daemon failed");
                }
                (0, pair[1])
            }
            pid => {
                close(pair[1]);
                (pid, pair[0])
            }
        }
    }
}

/// The user ID of the peer's process, `uid_t::MAX` if unknown or the
/// peer is gone.
pub fn proc_get_peer_uid(id: PeerId) -> uid_t {
    // SAFETY: a peer in PEERS is valid until proc_remove_peer takes it
    // out.
    peer_get(id).map_or(uid_t::MAX, |peer| unsafe { (*peer).uid })
}

/// The group ID of the peer's process, `gid_t::MAX` if unknown or the
/// peer is gone.
pub fn proc_get_peer_gid(id: PeerId) -> gid_t {
    // SAFETY: as in proc_get_peer_uid.
    peer_get(id).map_or(gid_t::MAX, |peer| unsafe { (*peer).gid })
}
