// Copyright (c) 2019 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use std::ffi::{CStr, CString, c_void};
use std::mem::{MaybeUninit, size_of};
use std::ptr::null_mut;
use std::sync::atomic;

use tmux_event::{EV_READ, EV_WRITE, Evbuffer, IoHandle, defer, io_register};
use tmux_log::fatalx;
use tmux_protocol::{
    MsgReadCancel, MsgReadData, MsgReadDone, MsgReadOpen, MsgType, MsgWriteClose, MsgWriteData,
    MsgWriteDone, MsgWriteOpen, MsgWriteReady,
};

use crate::compat::imsg::{IMSG_HEADER_SIZE, Imsg, MAX_IMSGSIZE};
use crate::libc::{
    BUFSIZ, E2BIG, EBADF, EINTR, EINVAL, EIO, FILE, O_APPEND, O_CREAT, O_NONBLOCK, O_RDONLY,
    O_WRONLY, STDERR_FILENO, STDIN_FILENO, STDOUT_FILENO, close, dup, errno, fclose, ferror, fopen,
    fread, fwrite, open,
};
use crate::proc::{PeerId, proc_send};
use crate::server_client::{
    client_from_id, client_to_id, server_client_free_when_done, server_client_get_cwd,
};
use crate::{_s, Client, ClientFlag, ClientId, c};

pub static FILE_NEXT_STREAM: atomic::AtomicI32 = atomic::AtomicI32::new(3);

/// A client file's key: the server's client it belongs to (none in the
/// client process and for a file without a client) and its stream.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct FileKey {
    pub client: Option<ClientId>,
    pub stream: i32,
}

/// What a server file's callback is told: that data has arrived, or
/// (`closed`) that the file is done.
pub struct FileEvent<'a> {
    /// The file's client: null when it has none or it is gone.
    pub client: *mut Client,
    pub path: &'a CStr,
    pub error: i32,
    pub closed: bool,
    /// What was read and not yet used.
    pub buffer: &'a mut Evbuffer,
}

/// A server file's callback. What it captures drops with the file.
pub type FileCb = Box<dyn FnMut(FileEvent<'_>)>;

/// Who a file tells of its progress.
enum FileNotify {
    None,
    /// The owner of a server file.
    Server(FileCb),
    /// The client process's check, run when a write drains or ends.
    Client(fn()),
}

/// A file a client reads or writes: on the server, a stream to or from a
/// client (or a local file when there is no client to use); in the
/// client process, the descriptor the server asked for.
pub struct ClientFile {
    key: FileKey,
    peer: PeerId,

    path: CString,
    buffer: Evbuffer,

    /// I/O buffer for local file operations (output in write mode, input in read mode).
    event_buf: Evbuffer,
    /// Calloop I/O registration for the local file fd.
    event_io: Option<IoHandle>,

    fd: i32,
    error: i32,
    closed: i32,

    notify: FileNotify,
}

thread_local! {
    /// Every file by key. Borrowed only to look up, add or take out a
    /// file, never across a call out. The files are boxed, so a pointer
    /// to one stays valid while it is in the map.
    static FILES: RefCell<BTreeMap<FileKey, Box<ClientFile>>> = const { RefCell::new(BTreeMap::new()) };
}

/// The file with key `key`, valid until it is freed.
fn file_ptr(key: FileKey) -> Option<*mut ClientFile> {
    FILES.with_borrow_mut(|files| files.get_mut(&key).map(|cf| &raw mut **cf))
}

/// The keys of client `id`'s files.
fn file_client_keys(id: ClientId) -> Vec<FileKey> {
    FILES.with_borrow(|files| files.keys().filter(|k| k.client == Some(id)).copied().collect())
}

/// Whether client `id` has files left.
pub fn file_client_has_files(id: ClientId) -> bool {
    FILES.with_borrow(|files| files.keys().any(|k| k.client == Some(id)))
}

/// Whether one of client `id`'s files has data not yet sent.
pub fn file_client_buffered(id: ClientId) -> bool {
    FILES.with_borrow(|files| files.iter().any(|(k, cf)| k.client == Some(id) && !cf.buffer.is_empty()))
}

/// Ends the files of client `id`, which is lost, with EINTR.
pub fn file_client_lost(id: ClientId) {
    for key in file_client_keys(id) {
        if let Some(cf) = file_ptr(key) {
            unsafe { (*cf).error = EINTR };
            file_fire_done(key);
        }
    }
}

/// Adds a file under `key`.
fn file_create(key: FileKey, peer: PeerId, notify: FileNotify) -> *mut ClientFile {
    let cf = Box::new(ClientFile {
        key,
        peer,
        path: CString::default(),
        buffer: Evbuffer::new(),
        event_buf: Evbuffer::new(),
        event_io: None,
        fd: 0,
        error: 0,
        closed: 0,
        notify,
    });
    FILES.with_borrow_mut(|files| {
        files.insert(key, cf);
        files.get_mut(&key).map(|cf| &raw mut **cf).expect("just inserted")
    })
}

/// Adds a file for client `c` (none if it is null or attached).
unsafe fn file_create_with_client(c: *mut Client, stream: i32, notify: FileNotify) -> *mut ClientFile {
    unsafe {
        let c = if !c.is_null() && (*c).flags.intersects(ClientFlag::ATTACHED) { null_mut() } else { c };
        let peer = if c.is_null() { PeerId::default() } else { (*c).peer };
        file_create(FileKey { client: client_to_id(c), stream }, peer, notify)
    }
}

/// The file's client, or null when it has none or the client is gone.
///
/// # Safety
/// `cf` must be a valid file.
unsafe fn file_client(cf: *const ClientFile) -> *mut Client {
    unsafe { (*cf).key.client.and_then(|id| client_from_id(id)).unwrap_or(null_mut()) }
}

/// Whether the file belongs to a client that is dead or gone.
///
/// # Safety
/// `cf` must be a valid file.
unsafe fn file_client_dead(cf: *const ClientFile) -> bool {
    unsafe {
        match (*cf).key.client {
            None => false,
            Some(id) => client_from_id(id).is_none_or(|c| (*c).flags.intersects(ClientFlag::DEAD)),
        }
    }
}

/// Frees file `key`. A file already gone is ignored.
fn file_free(key: FileKey) {
    let Some(cf) = FILES.with_borrow_mut(|files| files.remove(&key)) else {
        return;
    };
    unsafe {
        let c = file_client(&*cf);
        drop(cf);
        // A lost client may have waited for its last file.
        if !c.is_null() {
            server_client_free_when_done(c);
        }
    }
}

/// Tells a server file's owner of data (`closed` false) or the end. The
/// callback and buffer are taken out while it runs; after data they are
/// put back unless the file went.
unsafe fn file_fire(key: FileKey, closed: bool) {
    unsafe {
        let Some(cf) = file_ptr(key) else { return };
        let FileNotify::Server(mut cb) = std::mem::replace(&mut (*cf).notify, FileNotify::None) else {
            return;
        };
        let mut buffer = std::mem::take(&mut (*cf).buffer);
        let path = (*cf).path.clone();
        cb(FileEvent {
            client: file_client(cf),
            path: &path,
            error: (*cf).error,
            closed,
            buffer: &mut buffer,
        });
        if let Some(cf) = file_ptr(key) {
            (*cf).buffer = buffer;
            if matches!((*cf).notify, FileNotify::None) {
                (*cf).notify = FileNotify::Server(cb);
            }
        }
    }
}

/// Ends file `key` from the event loop: tells its owner and frees it. A
/// file gone by then is ignored.
pub fn file_fire_done(key: FileKey) {
    defer(Box::new(move || unsafe {
        let Some(cf) = file_ptr(key) else { return };
        if (*cf).closed != 0 || !file_client_dead(cf) {
            file_fire(key, true);
        }
        file_free(key);
    }));
}

/// `file` as an absolute path: as it is if it starts with `/`, otherwise
/// under the client's working directory.
pub unsafe fn file_get_path(c: *mut Client, file: *const u8) -> CString {
    unsafe {
        let file = CStr::from_ptr(file.cast());
        if file.to_bytes().starts_with(b"/") {
            file.to_owned()
        } else {
            let mut path = std::os::unix::ffi::OsStringExt::into_vec(server_client_get_cwd(c, null_mut()).into_os_string());
            path.push(b'/');
            path.extend_from_slice(file.to_bytes());
            CString::new(path).unwrap()
        }
    }
}

pub unsafe fn file_can_print(c: *mut Client) -> bool {
    unsafe {
        !(c.is_null()
            || (*c).flags.intersects(ClientFlag::ATTACHED)
            || (*c).flags.intersects(ClientFlag::CONTROL))
    }
}

macro_rules! file_print {
   ($client:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::file::file_vprint($client, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use file_print;

pub unsafe fn file_vprint(c: *mut Client, args: std::fmt::Arguments) {
    unsafe { file_print_to(c, 1, |buffer| buffer.add_printf(args)) }
}

pub unsafe fn file_print_buffer(c: *mut Client, data: &[u8]) {
    unsafe { file_print_to(c, 1, |buffer| buffer.add(data)) }
}

/// Adds output to client `c`'s stdout (stream 1) or stderr (stream 2)
/// with `add`, and sends it, opening the stream first if needed.
unsafe fn file_print_to(c: *mut Client, stream: i32, add: impl FnOnce(&mut Evbuffer)) {
    unsafe {
        if !file_can_print(c) {
            return;
        }

        let key = FileKey { client: client_to_id(c), stream };
        if let Some(cf) = file_ptr(key) {
            add(&mut (*cf).buffer);
            file_push(key);
        } else {
            let cf = file_create_with_client(c, stream, FileNotify::None);
            c"-".clone_into(&mut (*cf).path);

            add(&mut (*cf).buffer);

            let msg = MsgWriteOpen {
                stream,
                fd: if stream == 1 { STDOUT_FILENO } else { STDERR_FILENO },
                flags: 0,
            };
            proc_send(
                (*c).peer,
                MsgType::WriteOpen,
                -1,
                &raw const msg as _,
                size_of::<MsgWriteOpen>(),
            );
        }
    }
}

macro_rules! file_error {
   ($client:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::file::file_error_fmt($client, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use file_error;
pub unsafe fn file_error_fmt(c: *mut Client, args: std::fmt::Arguments) {
    // Bytes, as 3.8 writes them: a name need not be UTF-8.
    unsafe { file_print_to(c, 2, |buffer| buffer.add(&crate::text_bytes::text_bytes(args))) }
}

/// The message asking a client to open `path`: `header` (a `MsgWriteOpen`
/// or `MsgReadOpen`) followed by the path and its NUL. Fails with E2BIG if
/// it is too long for one imsg.
fn file_open_message(path: &CStr, header: &[i32]) -> Result<Vec<u8>, i32> {
    let msglen = path.to_bytes_with_nul().len() + size_of_val(header);
    if msglen > MAX_IMSGSIZE - IMSG_HEADER_SIZE {
        return Err(E2BIG);
    }
    let mut msg = Vec::with_capacity(msglen);
    for field in header {
        msg.extend_from_slice(&field.to_ne_bytes());
    }
    msg.extend_from_slice(path.to_bytes_with_nul());
    Ok(msg)
}

pub unsafe fn file_write(
    c: *mut Client,
    path: *const u8,
    flags: i32,
    data: &[u8],
    cb: Option<FileCb>,
) {
    unsafe {
        let stream = FILE_NEXT_STREAM.fetch_add(1, atomic::Ordering::Relaxed);
        let cf = file_create_with_client(c, stream, cb.map_or(FileNotify::None, FileNotify::Server));
        let key = (*cf).key;

        let fd;
        if CStr::from_ptr(path.cast()).to_bytes() == b"-" {
            c"-".clone_into(&mut (*cf).path);

            fd = STDOUT_FILENO;
            if c.is_null()
                || ((*c).flags.intersects(ClientFlag::ATTACHED))
                || ((*c).flags.intersects(ClientFlag::CONTROL))
            {
                (*cf).error = EBADF;
                file_fire_done(key);
                return;
            }
        } else {
            (*cf).path = file_get_path(c, path);

            fd = -1;
            if c.is_null() || (*c).flags.intersects(ClientFlag::ATTACHED) {
                // No client to write it, so write the file here.
                let mode = if flags & O_APPEND != 0 { c!("ab") } else { c!("wb") };
                let f: *mut FILE = fopen((*cf).path.as_ptr().cast(), mode);
                if f.is_null() {
                    (*cf).error = errno!();
                } else {
                    if fwrite(data.as_ptr().cast(), 1, data.len(), f) != data.len() {
                        (*cf).error = EIO;
                    }
                    fclose(f);
                }
                file_fire_done(key);
                return;
            }
        }

        (*cf).buffer.add(data);

        let sent = file_open_message(&(*cf).path, &[stream, fd, flags]).and_then(|msg| {
            match proc_send((*cf).peer, MsgType::WriteOpen, -1, msg.as_ptr().cast(), msg.len()) {
                0 => Ok(()),
                _ => Err(EINVAL),
            }
        });
        if let Err(error) = sent {
            (*cf).error = error;
            file_fire_done(key);
        }
    }
}

/// Starts reading `path` for client `c`. Returns the file's key while
/// it is being read, None when it is already done (its callback runs
/// from the event loop either way).
pub unsafe fn file_read(c: *mut Client, path: *const u8, cb: Option<FileCb>) -> Option<FileKey> {
    unsafe {
        let stream = FILE_NEXT_STREAM.fetch_add(1, atomic::Ordering::Relaxed);
        let cf = file_create_with_client(c, stream, cb.map_or(FileNotify::None, FileNotify::Server));
        let key = (*cf).key;

        let fd;
        if CStr::from_ptr(path.cast()).to_bytes() == b"-" {
            c"-".clone_into(&mut (*cf).path);

            fd = STDIN_FILENO;
            if c.is_null()
                || ((*c).flags.intersects(ClientFlag::ATTACHED))
                || ((*c).flags.intersects(ClientFlag::CONTROL))
            {
                (*cf).error = EBADF;
                file_fire_done(key);
                return None;
            }
        } else {
            (*cf).path = file_get_path(c, path);

            fd = -1;
            if c.is_null() || (*c).flags.intersects(ClientFlag::ATTACHED) {
                // No client to read it, so read the file here.
                let f: *mut FILE = fopen((*cf).path.as_ptr().cast(), c!("rb"));
                if f.is_null() {
                    (*cf).error = errno!();
                } else {
                    let mut buffer = MaybeUninit::<[u8; BUFSIZ as usize]>::uninit();
                    loop {
                        let size = fread(buffer.as_mut_ptr().cast(), 1, BUFSIZ as usize, f);
                        (*cf).buffer.add(std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size));
                        if size != BUFSIZ as usize {
                            break;
                        }
                    }
                    if ferror(f) != 0 {
                        (*cf).error = EIO;
                    }
                    // Closed on every path so errors do not leak it
                    // (upstream 4ce893eb).
                    fclose(f);
                }
                file_fire_done(key);
                return None;
            }
        }

        let sent = file_open_message(&(*cf).path, &[stream, fd]).and_then(|msg| {
            match proc_send((*cf).peer, MsgType::ReadOpen, -1, msg.as_ptr().cast(), msg.len()) {
                0 => Ok(()),
                _ => Err(EINVAL),
            }
        });
        if let Err(error) = sent {
            (*cf).error = error;
            file_fire_done(key);
            return None;
        }
        Some(key)
    }
}

/// Asks the client to stop reading file `key`. A file gone or already
/// cancelled is ignored.
pub unsafe fn file_cancel(key: FileKey) {
    unsafe {
        let Some(cf) = file_ptr(key) else { return };
        log_debug!("read cancel file {}", key.stream);

        if (*cf).closed != 0 {
            return;
        }
        (*cf).closed = 1;

        let msg: MsgReadCancel = MsgReadCancel { stream: key.stream };
        proc_send(
            (*cf).peer,
            MsgType::ReadCancel,
            -1,
            &raw const msg as *const c_void,
            size_of::<MsgReadCancel>(),
        );
    }
}

pub unsafe fn file_push(key: FileKey) {
    unsafe {
        let Some(cf) = file_ptr(key) else { return };
        let stream = key.stream;
        let max = MAX_IMSGSIZE - IMSG_HEADER_SIZE - size_of::<MsgWriteData>();

        let mut msg: Vec<u8> = Vec::with_capacity(size_of::<MsgWriteData>());
        let mut left = (*cf).buffer.len();
        while left != 0 {
            let sent = left.min(max);
            msg.clear();
            msg.extend_from_slice(&stream.to_ne_bytes());
            msg.extend_from_slice(&(*cf).buffer.as_slice()[..sent]);
            if proc_send((*cf).peer, MsgType::Write, -1, msg.as_ptr().cast(), msg.len()) != 0 {
                break;
            }
            (*cf).buffer.drain(sent);

            left = (*cf).buffer.len();
            log_debug!("file {} sent {}, left {}", stream, sent, left);
        }
        if left != 0 {
            // The rest from the event loop. A file that went in the
            // meantime (it ended) is ignored.
            defer(Box::new(move || {
                if let Some(cf) = file_ptr(key)
                    && !file_client_dead(cf)
                {
                    file_push(key);
                }
            }));
        } else if stream > 2 {
            let close = MsgWriteClose { stream };
            proc_send(
                (*cf).peer,
                MsgType::WriteClose,
                -1,
                &raw const close as *const c_void,
                size_of::<MsgWriteClose>(),
            );
            // A client with WRITE_ACK reports completion (and any write
            // error) with MSG_WRITE_DONE, see file_write_done.
            let c = file_client(cf);
            if c.is_null() || !(*c).flags.intersects(ClientFlag::WRITE_ACK) {
                file_fire_done(key);
            }
        }
    }
}

/// Whether the client process has output left to write.
pub fn file_write_left() -> bool {
    FILES.with_borrow(|files| {
        let mut waiting = false;
        for cf in files.values() {
            if cf.event_io.is_none() {
                continue;
            }
            let left = cf.event_buf.len();
            if left != 0 {
                waiting = true;
                log_debug!("file {} {} bytes left", cf.key.stream, left);
            }
        }
        waiting
    })
}

/// Runs the client process's check for file `cf`.
///
/// # Safety
/// `cf` must be a valid file.
unsafe fn file_check(cf: *const ClientFile) {
    unsafe {
        if let FileNotify::Client(check) = (*cf).notify {
            check();
        }
    }
}

/// Finish a write stream on the client: close the fd, report completion
/// and any error to the server with `MSG_WRITE_DONE`, call the callback and
/// free the file.
unsafe fn file_write_finished(cf: *mut ClientFile) {
    unsafe {
        (*cf).event_io = None;
        if (*cf).fd != -1 {
            if close((*cf).fd) != 0 && (*cf).error == 0 {
                (*cf).error = errno!();
            }
            (*cf).fd = -1;
        }

        let msg = MsgWriteDone {
            stream: (*cf).key.stream,
            error: (*cf).error,
        };
        proc_send(
            (*cf).peer,
            MsgType::WriteDone,
            -1,
            &raw const msg as *const c_void,
            size_of::<MsgWriteDone>(),
        );

        let key = (*cf).key;
        file_check(cf);
        file_free(key);
    }
}

/// Write callback on the client: drains `event_buf` to the file fd. Once
/// the server has closed the stream and everything is written, or on a
/// write error, the stream is finished with `file_write_finished`.
unsafe fn file_write_fire(key: FileKey) {
    unsafe {
        let Some(cf) = file_ptr(key) else { return };
        if !(*cf).event_buf.is_empty() {
            let n = (*cf).event_buf.write_to_fd((*cf).fd);
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::WouldBlock {
                    return;
                }
                log_debug!("write error file {}", key.stream);
                (*cf).error = match err.raw_os_error() {
                    Some(e) if e != 0 => e,
                    _ => EIO,
                };
                (*cf).event_io = None;
                close((*cf).fd);
                (*cf).fd = -1;
                if (*cf).closed != 0 {
                    file_write_finished(cf);
                } else {
                    file_check(cf);
                }
                return;
            }
        }

        if (*cf).event_buf.is_empty() {
            // Everything written, so stop waiting for the fd to be writable.
            (*cf).event_io = None;

            log_debug!("write check file {}", key.stream);
            if (*cf).closed != 0 {
                file_write_finished(cf);
            } else {
                file_check(cf);
            }
        }
    }
}

/// The client process's file for `stream`, which the server must have
/// opened.
fn file_client_stream(stream: i32) -> *mut ClientFile {
    file_ptr(FileKey { client: None, stream }).unwrap_or_else(|| fatalx("unknown stream number"))
}

pub unsafe fn file_write_open(
    peer: PeerId,
    imsg: *mut Imsg,
    allow_streams: i32,
    close_received: i32,
    check: fn(),
) {
    unsafe {
        let msg = (*imsg).data as *mut MsgWriteOpen;
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;
        let flags = O_NONBLOCK | O_WRONLY | O_CREAT;
        let reply = |error: i32| {
            let reply: MsgWriteReady = MsgWriteReady {
                stream: (*msg).stream,
                error,
            };

            proc_send(
                peer,
                MsgType::WriteReady,
                -1,
                &raw const reply as _,
                size_of::<MsgWriteReady>(),
            );
        };

        if msglen < size_of::<MsgWriteOpen>() {
            fatalx("bad MSG_WRITE_OPEN size");
        }
        let path: *const u8 = if msglen == size_of::<MsgWriteOpen>() {
            c!("-")
        } else {
            msg.add(1).cast()
        };
        log_debug!("open write file {} {}", (*msg).stream, _s(path));

        let key = FileKey { client: None, stream: (*msg).stream };
        if file_ptr(key).is_some() {
            reply(EBADF);
            return;
        }
        let cf = file_create(key, peer, FileNotify::Client(check));

        (*cf).fd = -1;
        if (*msg).fd == -1 {
            (*cf).fd = open(path, (*msg).flags | flags, 0o644);
        } else if allow_streams != 0 {
            if (*msg).fd != STDOUT_FILENO && (*msg).fd != STDERR_FILENO {
                errno!() = EBADF;
            } else {
                (*cf).fd = dup((*msg).fd);
                if close_received != 0 {
                    close((*msg).fd);
                } /* can only be used once */
            }
        } else {
            errno!() = EBADF;
        }
        if (*cf).fd == -1 {
            reply(errno!());
            return;
        }

        (*cf).event_io = io_register(
            (*cf).fd,
            EV_WRITE,
            Box::new(move |_fd, _events| file_write_fire(key)),
        );
        reply(0);
    }
}

pub unsafe fn file_write_data(imsg: *mut Imsg) {
    unsafe {
        let msg = (*imsg).data as *mut MsgWriteData;
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;
        let size = msglen - size_of::<MsgWriteData>();

        if msglen < size_of::<MsgWriteData>() {
            fatalx("bad MSG_WRITE size");
        }
        let cf = file_client_stream((*msg).stream);
        let key = (*cf).key;
        log_debug!("write {} to file {}", size, key.stream);

        if (*cf).fd >= 0 {
            let data = std::slice::from_raw_parts(msg.add(1) as *const u8, size);
            (*cf).event_buf.add(data);
            // Arm write IoHandle if not already registered.
            if (*cf).event_io.is_none() {
                (*cf).event_io = io_register(
                    (*cf).fd,
                    EV_WRITE,
                    Box::new(move |_fd, _events| file_write_fire(key)),
                );
            }
        }
    }
}

pub unsafe fn file_write_close(imsg: *mut Imsg) {
    unsafe {
        let msg = (*imsg).data as *mut MsgWriteClose;
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;

        if msglen != size_of::<MsgWriteClose>() {
            fatalx("bad MSG_WRITE_CLOSE size");
        }
        let cf = file_client_stream((*msg).stream);
        log_debug!("close file {}", (*cf).key.stream);
        (*cf).closed = 1;

        if (*cf).event_io.is_none() || (*cf).event_buf.is_empty() {
            file_write_finished(cf);
        }
    }
}

/// Read error and EOF handler: sends `MSG_READ_DONE`, cleans up the file.
/// A read that failed (`failed`, reading a directory) is sent as EIO, as
/// C's bufferevent error callback does, an end of file or a cancel as no
/// error.
unsafe fn file_read_error_fire(cf: *mut ClientFile, failed: bool) {
    unsafe {
        let key = (*cf).key;
        log_debug!("read error file {}", key.stream);

        let msg: MsgReadDone = MsgReadDone {
            stream: key.stream,
            error: if failed { EIO } else { 0 },
        };
        proc_send(
            (*cf).peer,
            MsgType::ReadDone,
            -1,
            &raw const msg as *const c_void,
            size_of::<MsgReadDone>(),
        );

        (*cf).event_io = None;
        close((*cf).fd);
        file_free(key);
    }
}

/// Read callback: reads data from the file fd into `event_buf`,
/// then sends it via IPC in `MSG_READ` chunks.
unsafe fn file_read_fire(key: FileKey) {
    unsafe {
        let Some(cf) = file_ptr(key) else { return };
        let n = (*cf).event_buf.read_from_fd((*cf).fd, 4096);
        if n <= 0 {
            if n < 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock
            {
                return;
            }
            // EOF or error.
            file_read_error_fire(cf, n < 0);
            return;
        }

        let max = MAX_IMSGSIZE - IMSG_HEADER_SIZE - size_of::<MsgReadData>();
        let mut msg: Vec<u8> = Vec::with_capacity(size_of::<MsgReadData>());
        while !(*cf).event_buf.is_empty() {
            let bsize = (*cf).event_buf.len().min(max);
            log_debug!("read {} from file {}", bsize, key.stream);

            msg.clear();
            msg.extend_from_slice(&key.stream.to_ne_bytes());
            msg.extend_from_slice(&(*cf).event_buf.as_slice()[..bsize]);
            proc_send((*cf).peer, MsgType::Read, -1, msg.as_ptr().cast(), msg.len());

            (*cf).event_buf.drain(bsize);
        }
    }
}

pub unsafe fn file_read_open(
    peer: PeerId,
    imsg: *mut Imsg,
    allow_streams: i32,
    close_received: i32,
    check: fn(),
) {
    unsafe {
        let msg = (*imsg).data as *mut MsgReadOpen;
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;
        let flags = O_NONBLOCK | O_RDONLY;
        let reply = |error: i32| {
            let reply = MsgReadDone {
                stream: (*msg).stream,
                error,
            };
            proc_send(
                peer,
                MsgType::ReadDone,
                -1,
                &raw const reply as _,
                size_of::<MsgReadDone>(),
            );
        };

        if msglen < size_of::<MsgReadDone>() {
            fatalx("bad MSG_READ_OPEN size");
        }
        let path: *const u8 = if msglen == size_of::<MsgReadDone>() {
            c!("-")
        } else {
            msg.add(1).cast()
        };
        log_debug!("open read file {} {}", (*msg).stream, _s(path));

        let key = FileKey { client: None, stream: (*msg).stream };
        if file_ptr(key).is_some() {
            reply(EBADF);
            return;
        }
        let cf = file_create(key, peer, FileNotify::Client(check));

        (*cf).fd = -1;
        if (*msg).fd == -1 {
            (*cf).fd = open(path, flags, 0);
        } else if allow_streams != 0 {
            if (*msg).fd != STDIN_FILENO {
                errno!() = EBADF;
            } else {
                (*cf).fd = dup((*msg).fd);
                if close_received != 0 {
                    close((*msg).fd);
                }
            }
        } else {
            errno!() = EBADF;
        }
        if (*cf).fd == -1 {
            reply(errno!());
            return;
        }

        (*cf).event_io = io_register(
            (*cf).fd,
            EV_READ,
            Box::new(move |_fd, _events| file_read_fire(key)),
        );
    }
}

pub unsafe fn file_read_cancel(imsg: *mut Imsg) {
    unsafe {
        let msg = (*imsg).data as *mut MsgReadCancel;
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;

        if msglen != size_of::<MsgReadCancel>() {
            fatalx("bad MSG_READ_CANCEL size");
        }
        let cf = file_client_stream((*msg).stream);
        log_debug!("cancel file {}", (*cf).key.stream);

        file_read_error_fire(cf, false);
    }
}

/// Handle `MSG_WRITE_DONE` from client `id` (server side). The client
/// sends it once a stream is fully written and closed. If the client set
/// `WRITE_ACK`, `file_push` left the stream open waiting for this, so
/// finish it now with the error the client reported. Returns -1 for a
/// malformed message.
pub unsafe fn file_write_done(id: ClientId, imsg: *mut Imsg) -> i32 {
    unsafe {
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;
        if msglen != size_of::<MsgWriteDone>() {
            return -1;
        }
        let msg = (*imsg).data as *const MsgWriteDone;
        let key = FileKey { client: Some(id), stream: (*msg).stream };
        let Some(cf) = file_ptr(key) else {
            return 0;
        };
        let c = file_client(cf);
        if c.is_null() || !(*c).flags.intersects(ClientFlag::WRITE_ACK) {
            return 0;
        }

        log_debug!("file {} write done", key.stream);
        (*cf).error = (*msg).error;
        file_fire_done(key);
        0
    }
}

/// Handle `MSG_WRITE_READY` from client `id` (server side). Returns -1
/// for a malformed message.
pub unsafe fn file_write_ready(id: ClientId, imsg: *mut Imsg) -> i32 {
    unsafe {
        let msg = (*imsg).data as *mut MsgWriteReady;
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;

        if msglen != size_of::<MsgWriteReady>() {
            return -1;
        }
        let key = FileKey { client: Some(id), stream: (*msg).stream };
        let Some(cf) = file_ptr(key) else {
            return 0;
        };
        if (*msg).error != 0 {
            (*cf).error = (*msg).error;
            file_fire_done(key);
        } else {
            file_push(key);
        }
        0
    }
}

/// Handle `MSG_READ` data from client `id` (server side). Returns -1 for
/// a malformed message.
pub unsafe fn file_read_data(id: ClientId, imsg: *mut Imsg) -> i32 {
    unsafe {
        let msg = (*imsg).data as *mut MsgReadData;
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;

        if msglen < size_of::<MsgReadData>() {
            return -1;
        }
        let bdata: *mut c_void = msg.add(1).cast();
        let bsize = msglen - size_of::<MsgReadData>();
        let key = FileKey { client: Some(id), stream: (*msg).stream };
        let Some(cf) = file_ptr(key) else {
            return 0;
        };

        log_debug!("file {} read {} bytes", key.stream, bsize);
        if (*cf).error == 0 && (*cf).closed == 0 {
            (*cf).buffer.add(std::slice::from_raw_parts(bdata.cast::<u8>(), bsize));
            file_fire(key, false);
        }
        0
    }
}

/// Handle `MSG_READ_DONE` from client `id` (server side). Returns -1 for
/// a malformed message.
pub unsafe fn file_read_done(id: ClientId, imsg: *mut Imsg) -> i32 {
    unsafe {
        let msg = (*imsg).data as *mut MsgReadDone;
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;

        if msglen != size_of::<MsgReadDone>() {
            return -1;
        }
        let key = FileKey { client: Some(id), stream: (*msg).stream };
        let Some(cf) = file_ptr(key) else {
            return 0;
        };

        log_debug!("file {} read done", key.stream);
        (*cf).error = (*msg).error;
        file_fire_done(key);
        0
    }
}
