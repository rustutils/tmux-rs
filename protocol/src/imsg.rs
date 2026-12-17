//! High-level imsg framing over a unix-domain socket.
//!
//! An `imsgbuf` holds the per-connection state: the socket fd, the
//! read-side byte buffer, the write-side message queue, and a queue of
//! file descriptors received via `SCM_RIGHTS`.
//!
//! `imsg_read` pulls bytes (and any accompanying fds) from the socket
//! into the read buffer. `imsg_get` peels one complete message off the
//! read buffer. `imsg_compose`, `imsg_composev` and `imsg_compose_ibuf`
//! queue a message for sending. `imsg_flush` drains the write queue
//! until it's empty or the socket blocks.
//!
//! Ported from OpenBSD's `imsg.c`. The public API preserves the
//! C-shaped free-function surface so existing call sites keep working.

#![allow(dead_code)]

use core::ffi::{c_int, c_uchar, c_void};
use std::{mem::MaybeUninit, ptr::null_mut};

use libc::{
    CMSG_DATA, CMSG_FIRSTHDR, CMSG_NXTHDR, CMSG_SPACE, EAGAIN, EBADMSG, EINTR, EINVAL, ERANGE,
    SCM_RIGHTS, SOL_SOCKET, calloc, close, cmsghdr, free, getdtablesize, iovec, memcpy, memmove,
    memset, msghdr, pid_t,
};

use crate::compat::{errno, getdtablecount};
use crate::imsg_buffer::{
    ibuf_add, ibuf_add_buf, ibuf_close, ibuf_data, ibuf_dynamic, ibuf_fd_avail, ibuf_fd_set,
    ibuf_free, ibuf_get, ibuf_get_ibuf, ibuf_open, ibuf_rewind, ibuf_size, msgbuf_clear,
    msgbuf_init, msgbuf_write,
};

// begin imsg.h

pub const IBUF_READ_SIZE: usize = 65535;
pub const IMSG_HEADER_SIZE: usize = size_of::<ImsgHdr>();
pub const MAX_IMSGSIZE: usize = 16384;

/// Bit set in `imsg_hdr.len` on the wire when a file descriptor is passed
/// with the message. This is the framing of the imsg version in tmux 3.6
/// and later. Older imsg had a 16 bit length and a separate flags field.
const IMSG_FD_MARK: u32 = 0x8000_0000;

/// IPC message buffer. Holds data being sent or received over the socket.
/// Allocated with C calloc, freed with `ibuf_free`.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct Ibuf {
    pub buf: *mut c_uchar,
    pub size: usize,
    pub max: usize,
    pub wpos: usize,
    pub rpos: usize,
    pub fd: c_int,
}

/// Output message queue. Holds ibuf messages waiting to be written to the
/// socket.
#[repr(C)]
#[derive(Debug)]
pub struct MsgBuf {
    pub bufs: Vec<*mut Ibuf>,
    pub queued: u32,
    pub fd: c_int,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct IbufRead {
    pub buf: [u8; IBUF_READ_SIZE],
    pub rptr: *mut u8,
    pub wpos: usize,
}
/// IPC message buffer context. Holds the read state, write queue, and
/// received file descriptors for one end of a unix socket connection.
#[repr(C)]
#[derive(Debug)]
pub struct ImsgBuf {
    pub fds: Vec<*mut ImsgFd>,
    pub r: IbufRead,
    pub w: MsgBuf,
    pub fd: c_int,
    pub pid: pid_t,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
/// Message header, 16 bytes on the wire. `len` includes the header. When
/// a message has been read, `len` no longer carries `IMSG_FD_MARK`.
pub struct ImsgHdr {
    pub type_: u32,
    pub len: u32,
    pub peerid: u32,
    pub pid: u32,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct Imsg {
    pub hdr: ImsgHdr,
    pub fd: c_int,
    pub data: *mut c_void,
    pub buf: *mut Ibuf,
}
// end imsg.h

/// A received message while its handler runs: its header, its payload
/// as bytes, and the descriptor it carried.
pub struct Message<'a> {
    hdr: ImsgHdr,
    payload: &'a [u8],
    fd: c_int,
}

impl<'a> Message<'a> {
    /// The message `imsg`, taking its descriptor.
    ///
    /// # Safety
    /// `imsg` must have come from [`imsg_get`] and not been freed.
    pub unsafe fn new(imsg: &'a mut Imsg) -> Self {
        let len = (imsg.hdr.len as usize).saturating_sub(IMSG_HEADER_SIZE);
        let payload = if imsg.data.is_null() || len == 0 {
            &[][..]
        } else {
            // SAFETY: imsg_get points data at the message's payload,
            // which lives until the message is freed.
            unsafe { std::slice::from_raw_parts(imsg.data.cast::<u8>(), len) }
        };
        let fd = std::mem::replace(&mut imsg.fd, -1);
        Message {
            hdr: imsg.hdr,
            payload,
            fd,
        }
    }

    /// The header as received.
    pub fn hdr(&self) -> &ImsgHdr {
        &self.hdr
    }

    /// The message type, or the number when it is not one we know.
    pub fn msg_type(&self) -> Result<crate::MsgType, u32> {
        crate::MsgType::try_from(self.hdr.type_).map_err(|_| self.hdr.type_)
    }

    /// The payload.
    pub fn payload(&self) -> &'a [u8] {
        self.payload
    }

    /// The payload as a `T`: None unless it is exactly `T`'s size.
    pub fn read<T: crate::Payload>(&self) -> Option<T> {
        (self.payload.len() == T::SIZE).then(|| T::read(self.payload))
    }

    /// A `T` at the front of the payload and the bytes after it: None
    /// when the payload is shorter than `T`.
    pub fn read_prefix<T: crate::Payload>(&self) -> Option<(T, &'a [u8])> {
        (self.payload.len() >= T::SIZE).then(|| (T::read(self.payload), &self.payload[T::SIZE..]))
    }

    /// The payload as a C string, up to its first NUL: None unless the
    /// payload ends with a NUL.
    pub fn string(&self) -> Option<&'a core::ffi::CStr> {
        if self.payload.last() != Some(&0) {
            return None;
        }
        core::ffi::CStr::from_bytes_until_nul(self.payload).ok()
    }

    /// Takes the descriptor the message carried, if any.
    pub fn take_fd(&mut self) -> Option<c_int> {
        let fd = std::mem::replace(&mut self.fd, -1);
        (fd != -1).then_some(fd)
    }
}
// begin imsg.c

/// A received file descriptor, queued for consumption by the next message
/// that expects one.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct ImsgFd {
    fd: i32,
}

pub unsafe fn imsg_init(imsgbuf: *mut ImsgBuf, fd: c_int) {
    unsafe {
        msgbuf_init(&raw mut (*imsgbuf).w);
        memset((&raw mut (*imsgbuf).r).cast(), 0, size_of::<IbufRead>());
        (*imsgbuf).fd = fd;
        (*imsgbuf).w.fd = fd;
        (*imsgbuf).pid = std::process::id() as i32;
        std::ptr::write(&raw mut (*imsgbuf).fds, Vec::new());
    }
}

pub unsafe fn imsg_read(imsgbuf: *mut ImsgBuf) -> isize {
    const BUFSIZE: usize = unsafe { CMSG_SPACE(size_of::<c_int>() as u32) } as usize;
    union CmsgBuf {
        _hdr: cmsghdr,
        buf: [u8; BUFSIZE],
    }

    unsafe {
        let mut msg: msghdr = core::mem::zeroed();
        let mut cmsgbuf: CmsgBuf = core::mem::zeroed();

        let mut iov: iovec = iovec {
            iov_base: (*imsgbuf).r.buf.as_mut_ptr().add((*imsgbuf).r.wpos) as *mut c_void,
            iov_len: IBUF_READ_SIZE - (*imsgbuf).r.wpos, // size_of(imsgbuf->.r.buf)
        };
        msg.msg_iov = &raw mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = &raw mut cmsgbuf.buf as *mut c_void;
        msg.msg_controllen = BUFSIZE as _;

        let mut ifd: *mut ImsgFd = calloc(1, size_of::<ImsgFd>()) as *mut ImsgFd;
        if ifd.is_null() {
            return -1;
        }

        let mut n: isize;
        // this extra labeled block isn't necessary, but makes the breaks more
        // semantic goto fail => break 'fail
        // goto again => continue 'again
        'fail: {
            'again: loop {
                // C also added the received descriptors not taken yet, but the
                // port never counted them and tmux 3.8 dropped this check.
                if getdtablecount()
                    + ((CMSG_SPACE(size_of::<libc::c_int>() as u32) - CMSG_SPACE(0)) as i32
                        / size_of::<c_int>() as i32)
                    >= getdtablesize()
                {
                    errno!() = EAGAIN;
                    free(ifd as *mut c_void);
                    return -1;
                }

                n = libc::recvmsg((*imsgbuf).fd, &raw mut msg, 0);
                if n == -1 {
                    if errno!() == EINTR {
                        continue 'again;
                    }
                    break 'fail;
                }

                (*imsgbuf).r.wpos += n as usize;

                // really?
                let mut cmsg: *mut cmsghdr = CMSG_FIRSTHDR(&raw const msg);
                while !cmsg.is_null() {
                    if (*cmsg).cmsg_level == SOL_SOCKET && (*cmsg).cmsg_type == SCM_RIGHTS {
                        let j: i32 = (((cmsg as *mut u8).add((*cmsg).cmsg_len as usize).addr()
                            - CMSG_DATA(cmsg).addr())
                            / size_of::<c_int>()) as i32;
                        for i in 0..j {
                            let fd = *(CMSG_DATA(cmsg) as *mut c_int).add(i as usize);
                            if !ifd.is_null() {
                                (*ifd).fd = fd;
                                (*imsgbuf).fds.push(ifd);
                                ifd = null_mut();
                            } else {
                                close(fd);
                            }
                        }
                    }

                    cmsg = CMSG_NXTHDR(&raw const msg, cmsg);
                }

                break; // no looping on success
            }
        }

        // fail:
        free(ifd as *mut c_void);
        n
    }
}

pub unsafe fn imsg_get(imsgbuf: *mut ImsgBuf, imsg: *mut Imsg) -> isize {
    unsafe {
        let mut m = MaybeUninit::<Imsg>::uninit();
        #[expect(clippy::shadow_reuse)]
        let m = m.as_mut_ptr();
        let av: usize = (*imsgbuf).r.wpos;

        if IMSG_HEADER_SIZE > av {
            return 0;
        }

        memcpy(
            &raw mut (*m).hdr as *mut c_void,
            (*imsgbuf).r.buf.as_ptr() as *const c_void,
            size_of::<ImsgHdr>(),
        );
        let has_fd = (*m).hdr.len & IMSG_FD_MARK != 0;
        (*m).hdr.len &= !IMSG_FD_MARK;
        if ((*m).hdr.len as usize) < IMSG_HEADER_SIZE || (*m).hdr.len as usize > MAX_IMSGSIZE {
            errno!() = ERANGE;
            return -1;
        }
        if ((*m).hdr.len as usize) > av {
            return 0;
        }

        (*m).fd = -1;
        (*m).buf = null_mut();
        (*m).data = null_mut();

        let datalen = (*m).hdr.len as usize - IMSG_HEADER_SIZE;
        (*imsgbuf).r.rptr = (*imsgbuf).r.buf.as_mut_ptr().add(IMSG_HEADER_SIZE);
        if datalen != 0 {
            (*m).buf = ibuf_open(datalen);
            if (*m).buf.is_null() {
                return -1;
            }
            if ibuf_add((*m).buf, (*imsgbuf).r.rptr as *mut c_void, datalen) == -1 {
                // this should never fail
                ibuf_free((*m).buf);
                return -1;
            }
            (*m).data = ibuf_data((*m).buf);
        }

        if has_fd {
            (*m).fd = imsg_dequeue_fd(imsgbuf);
        }

        if ((*m).hdr.len as usize) < av {
            let left = av - (*m).hdr.len as usize;
            memmove(
                &raw mut (*imsgbuf).r.buf as *mut c_void,
                (*imsgbuf).r.buf.as_ptr().add((*m).hdr.len as usize) as *const c_void,
                left,
            );
            (*imsgbuf).r.wpos = left;
        } else {
            (*imsgbuf).r.wpos = 0;
        }

        core::ptr::copy_nonoverlapping(m, imsg, 1);

        (datalen + IMSG_HEADER_SIZE) as isize
    }
}

pub unsafe fn imsg_get_ibuf(imsg: *mut Imsg, ibuf: *mut Ibuf) -> c_int {
    unsafe {
        if (*imsg).buf.is_null() {
            errno!() = EBADMSG;
            return -1;
        }
        ibuf_get_ibuf((*imsg).buf, ibuf_size((*imsg).buf), ibuf)
    }
}

pub unsafe fn imsg_get_data(imsg: *mut Imsg, data: *mut c_void, len: usize) -> i32 {
    unsafe {
        if len == 0 {
            errno!() = EINVAL;
            return -1;
        }
        if (*imsg).buf.is_null() || ibuf_size((*imsg).buf) != len {
            errno!() = EBADMSG;
            return -1;
        }
        ibuf_get((*imsg).buf, data, len)
    }
}

pub unsafe fn imsg_get_id(imsg: *const Imsg) -> u32 {
    unsafe { (*imsg).hdr.peerid }
}

pub unsafe fn imsg_get_len(imsg: *const Imsg) -> usize {
    unsafe {
        if (*imsg).buf.is_null() {
            return 0;
        }
        ibuf_size((*imsg).buf)
    }
}

pub unsafe fn imsg_get_pid(imsg: *const Imsg) -> pid_t {
    unsafe { (*imsg).hdr.pid as pid_t }
}

pub unsafe fn imsg_get_type(imsg: *const Imsg) -> u32 {
    unsafe { (*imsg).hdr.type_ }
}

pub unsafe fn imsg_compose(
    imsgbuf: *mut ImsgBuf,
    type_: u32,
    id: u32,
    pid: pid_t,
    fd: c_int,
    data: *const c_void,
    datalen: usize,
) -> i32 {
    unsafe {
        let wbuf = imsg_create(imsgbuf, type_, id, pid, datalen);
        if wbuf.is_null() {
            return -1;
        }

        if imsg_add(wbuf, data, datalen) == -1 {
            return -1;
        }

        ibuf_fd_set(wbuf, fd);
        imsg_close(imsgbuf, wbuf);

        1
    }
}

pub unsafe fn imsg_composev(
    imsgbuf: *mut ImsgBuf,
    type_: u32,
    id: u32,
    pid: pid_t,
    fd: c_int,
    iov: *const iovec,
    iovcnt: c_int,
) -> c_int {
    unsafe {
        let mut datalen: usize = 0;

        for i in 0..iovcnt {
            datalen += (*iov.add(i as usize)).iov_len;
        }

        let wbuf = imsg_create(imsgbuf, type_, id, pid, datalen);
        if wbuf.is_null() {
            return -1;
        }

        for i in 0..iovcnt {
            if imsg_add(
                wbuf,
                (*iov.add(i as usize)).iov_base,
                (*iov.add(i as usize)).iov_len,
            ) == -1
            {
                return -1;
            }
        }

        ibuf_fd_set(wbuf, fd);
        imsg_close(imsgbuf, wbuf);

        1
    }
}

pub unsafe fn imsg_compose_ibuf(
    imsgbuf: *mut ImsgBuf,
    type_: u32,
    id: u32,
    pid: pid_t,
    buf: *mut Ibuf,
) -> i32 {
    unsafe {
        let mut hdrbuf: *mut Ibuf = null_mut();

        'fail: {
            if ibuf_size(buf) + IMSG_HEADER_SIZE > MAX_IMSGSIZE {
                errno!() = ERANGE;
                break 'fail;
            }

            let mut hdr: ImsgHdr = ImsgHdr {
                type_,
                len: (ibuf_size(buf) + IMSG_HEADER_SIZE) as u32,
                peerid: id,
                pid: if pid != 0 {
                    pid as u32
                } else {
                    (*imsgbuf).pid as u32
                },
            };

            hdrbuf = ibuf_open(IMSG_HEADER_SIZE);
            if hdrbuf.is_null() {
                break 'fail;
            }
            if imsg_add(hdrbuf, &raw mut hdr as *mut c_void, size_of::<ImsgHdr>()) == -1 {
                break 'fail;
            }

            ibuf_close(&raw mut (*imsgbuf).w, hdrbuf);
            ibuf_close(&raw mut (*imsgbuf).w, buf);
            return 1;
        }

        let save_errno = errno!();
        ibuf_free(buf);
        ibuf_free(hdrbuf);
        errno!() = save_errno;
        -1
    }
}

pub unsafe fn imsg_forward(imsgbuf: *mut ImsgBuf, msg: *mut Imsg) -> c_int {
    unsafe {
        let mut len = 0;

        if (*msg).fd != -1 {
            close((*msg).fd);
            (*msg).fd = -1;
        }

        if !(*msg).buf.is_null() {
            ibuf_rewind((*msg).buf);
            len = ibuf_size((*msg).buf);
        }

        let wbuf = imsg_create(
            imsgbuf,
            (*msg).hdr.type_,
            (*msg).hdr.peerid,
            (*msg).hdr.pid as pid_t,
            len,
        );
        if wbuf.is_null() {
            return -1;
        }

        if !(*msg).buf.is_null() && ibuf_add_buf(wbuf, (*msg).buf) == -1 {
            ibuf_free(wbuf);
            return -1;
        }

        imsg_close(imsgbuf, wbuf);
        1
    }
}

pub unsafe fn imsg_create(
    imsgbuf: *mut ImsgBuf,
    type_: u32,
    id: u32,
    pid: pid_t,
    mut datalen: usize,
) -> *mut Ibuf {
    unsafe {
        datalen += IMSG_HEADER_SIZE;
        if datalen > MAX_IMSGSIZE {
            errno!() = ERANGE;
            return null_mut();
        }

        let hdr: ImsgHdr = ImsgHdr {
            type_,
            peerid: id,
            pid: if pid != 0 {
                pid as u32
            } else {
                (*imsgbuf).pid as u32
            },
            len: 0, // TODO can be uninit
        };

        let wbuf = ibuf_dynamic(datalen, MAX_IMSGSIZE);
        if wbuf.is_null() {
            return null_mut();
        }
        if imsg_add(wbuf, &raw const hdr as *const c_void, size_of::<ImsgHdr>()) == -1 {
            return null_mut();
        }

        wbuf
    }
}

pub unsafe fn imsg_add(msg: *mut Ibuf, data: *const c_void, datalen: usize) -> i32 {
    unsafe {
        if datalen != 0 && ibuf_add(msg, data, datalen) == -1 {
            ibuf_free(msg);
            return -1;
        }
        datalen as i32
    }
}

pub unsafe fn imsg_close(imsgbuf: *mut ImsgBuf, msg: *mut Ibuf) {
    unsafe {
        let hdr: *mut ImsgHdr = (*msg).buf as *mut ImsgHdr;

        let mut len = ibuf_size(msg) as u32;
        if ibuf_fd_avail(msg) != 0 {
            len |= IMSG_FD_MARK;
        }
        (*hdr).len = len;

        ibuf_close(&raw mut (*imsgbuf).w, msg);
    }
}

pub unsafe fn imsg_free(imsg: *mut Imsg) {
    unsafe { ibuf_free((*imsg).buf) }
}

/// Pop the next received file descriptor from the queue, or return -1 if empty.
unsafe fn imsg_dequeue_fd(imsgbuf: *mut ImsgBuf) -> i32 {
    unsafe {
        let Some(ifd) = (*imsgbuf).fds.first().copied() else {
            return -1;
        };

        let fd = (*ifd).fd;
        (*imsgbuf).fds.remove(0);
        free(ifd as *mut c_void);

        fd
    }
}

pub unsafe fn imsg_flush(imsgbuf: *mut ImsgBuf) -> c_int {
    unsafe {
        while (*imsgbuf).w.queued != 0 {
            if msgbuf_write(&raw mut (*imsgbuf).w) <= 0 {
                return -1;
            }
        }
        0
    }
}

pub unsafe fn imsg_clear(imsgbuf: *mut ImsgBuf) {
    unsafe {
        msgbuf_clear(&raw mut (*imsgbuf).w);

        let mut fd;
        while {
            fd = imsg_dequeue_fd(imsgbuf);
            fd != -1
        } {
            close(fd);
        }
    }
}
