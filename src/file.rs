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
use crate::compat::imsg::{IMSG_HEADER_SIZE, MAX_IMSGSIZE};
use crate::errno;
use crate::libc::{
    BUFSIZ, E2BIG, EBADF, EINVAL, EIO, ENOMEM, O_APPEND, O_CREAT, O_NONBLOCK, O_RDONLY, O_WRONLY,
    STDERR_FILENO, STDIN_FILENO, STDOUT_FILENO, close, dup, fclose, ferror, fopen, fread, fwrite,
    open,
};
use crate::*;

pub static FILE_NEXT_STREAM: atomic::AtomicI32 = atomic::AtomicI32::new(3);

/// `file` as an absolute path: as it is if it starts with `/`, otherwise
/// under the client's working directory.
pub unsafe fn file_get_path(c: *mut client, file: *const u8) -> CString {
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

pub unsafe fn file_create_with_peer(
    peer: PeerId,
    files: *mut client_files,
    stream: c_int,
    cb: client_file_cb,
    cbdata: *mut c_void,
) -> *mut client_file {
    unsafe {
        let buffer = evbuffer_new();
        if buffer.is_null() {
            fatalx("out of memory");
        }

        let cf = Box::new(client_file {
            c: None,
            references: 1,
            stream,
            buffer,
            cb,
            data: cbdata,
            peer,
            tree: files,
            path: CString::default(),
            event_buf: tmux_event::Evbuffer::new(),
            event_io: None,
            fd: 0,
            error: 0,
            closed: 0,
        });
        (*files).insert(stream, cf);
        
        &mut **(*files).get_mut(&stream).unwrap() as *mut client_file
    }
}

pub unsafe fn file_create_with_client(
    mut c: *mut client,
    stream: c_int,
    cb: client_file_cb,
    cbdata: *mut c_void,
) -> *mut client_file {
    unsafe {
        if !c.is_null() && (*c).flags.intersects(client_flag::ATTACHED) {
            c = null_mut();
        }

        let buffer = evbuffer_new();
        if buffer.is_null() {
            fatalx("out of memory");
        }

        let peer = if !c.is_null() { (*c).peer } else { PeerId::default() };
        let tree = if !c.is_null() { &raw mut (*c).files } else { null_mut() };

        let cf = Box::new(client_file {
            c: client_to_id(c),
            references: 1,
            stream,
            buffer,
            cb,
            data: cbdata,
            peer,
            tree,
            path: CString::default(),
            event_buf: tmux_event::Evbuffer::new(),
            event_io: None,
            fd: 0,
            error: 0,
            closed: 0,
        });

        if c.is_null() {
            // No tree to insert into, so leak the Box and return a raw pointer.
            // The caller must ensure cleanup.
            Box::into_raw(cf)
        } else {
            (*c).files.insert(stream, cf);
            &mut **(*c).files.get_mut(&stream).unwrap() as *mut client_file
        }
    }
}

/// The file's client, or null when it has none or the client is gone.
///
/// # Safety
/// `cf` must be a valid file.
unsafe fn file_client(cf: *const client_file) -> *mut client {
    unsafe { (*cf).c.and_then(|id| client_from_id(id)).unwrap_or(null_mut()) }
}

/// Whether the file belongs to a client that is dead or gone.
///
/// # Safety
/// `cf` must be a valid file.
unsafe fn file_client_dead(cf: *const client_file) -> bool {
    unsafe {
        match (*cf).c {
            None => false,
            Some(id) => client_from_id(id).is_none_or(|c| (*c).flags.intersects(client_flag::DEAD)),
        }
    }
}

pub unsafe fn file_free(cf: *mut client_file) {
    unsafe {
        (*cf).references -= 1;
        if (*cf).references != 0 {
            return;
        }

        evbuffer_free((*cf).buffer);

        let c = file_client(cf);
        let tree = (*cf).tree;
        let stream = (*cf).stream;

        if !tree.is_null() {
            // Removing from the BTreeMap drops the Box and frees cf
            (*tree).remove(&stream);
        } else {
            // Not in a tree, was allocated with Box::into_raw
            drop(Box::from_raw(cf));
        }
        // A lost client may have waited for its last file.
        if !c.is_null() {
            server_client_free_when_done(c);
        }
    }
}

unsafe fn file_fire_done_cb(cf: *mut client_file) {
    unsafe {
        let c = file_client(cf);

        if let Some(cb) = (*cf).cb
            && ((*cf).closed != 0 || !file_client_dead(cf))
        {
            cb(c, (*cf).path.as_ptr().cast_mut().cast(), (*cf).error, 1, (*cf).buffer, (*cf).data);
        }
        file_free(cf);
    }
}

pub unsafe fn file_fire_done(cf: *mut client_file) {
    defer(Box::new(move || unsafe { file_fire_done_cb(cf) }));
}

pub unsafe fn file_fire_read(cf: *mut client_file) {
    unsafe {
        if let Some(cb) = (*cf).cb {
            cb(
                file_client(cf),
                (*cf).path.as_ptr().cast_mut().cast(),
                (*cf).error,
                0,
                (*cf).buffer,
                (*cf).data,
            );
        }
    }
}

pub unsafe fn file_can_print(c: *mut client) -> bool {
    unsafe {
        !(c.is_null()
            || (*c).flags.intersects(client_flag::ATTACHED)
            || (*c).flags.intersects(client_flag::CONTROL))
    }
}

macro_rules! file_print {
   ($client:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::file::file_vprint($client, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use file_print;

pub unsafe fn file_vprint(c: *mut client, args: std::fmt::Arguments) {
    unsafe {
        if !file_can_print(c) {
            return;
        }

        if let Some(cf) = (*c).files.get_mut(&1) {
            let cf = &mut **cf as *mut client_file;
            evbuffer_add_vprintf((*cf).buffer, args);
            file_push(cf);
        } else {
            let cf = file_create_with_client(c, 1, None, null_mut());
            c"-".clone_into(&mut (*cf).path);

            // TODO
            evbuffer_add_vprintf((*cf).buffer, args);

            let mut msg: msg_write_open = zeroed();
            msg.stream = 1;
            msg.fd = STDOUT_FILENO;
            msg.flags = 0;
            proc_send(
                (*c).peer,
                msgtype::MSG_WRITE_OPEN,
                -1,
                &raw mut msg as _,
                size_of::<msg_write_open>(),
            );
        }
    }
}

pub unsafe fn file_print_buffer(c: *mut client, data: *mut c_void, size: usize) {
    unsafe {
        if !file_can_print(c) {
            return;
        }

        if let Some(cf) = (*c).files.get_mut(&1) {
            let cf = &mut **cf as *mut client_file;
            evbuffer_add((*cf).buffer, data, size);
            file_push(cf);
        } else {
            let cf = file_create_with_client(c, 1, None, null_mut());
            c"-".clone_into(&mut (*cf).path);

            evbuffer_add((*cf).buffer, data, size);

            let mut msg: msg_write_open = zeroed();
            msg.stream = 1;
            msg.fd = STDOUT_FILENO;
            msg.flags = 0;
            proc_send(
                (*c).peer,
                msgtype::MSG_WRITE_OPEN,
                -1,
                &raw mut msg as _,
                size_of::<msg_write_open>(),
            );
        }
    }
}

macro_rules! file_error {
   ($client:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::file::file_error_($client, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use file_error;
pub unsafe fn file_error_(c: *mut client, args: std::fmt::Arguments) {
    unsafe {
        if !file_can_print(c) {
            return;
        }

        // Bytes, as 3.8 writes them: a name need not be UTF-8.
        let text = crate::text_bytes::text_bytes(args);
        if let Some(cf) = (*c).files.get_mut(&2) {
            let cf = &mut **cf as *mut client_file;
            evbuffer_add((*cf).buffer, text.as_ptr().cast(), text.len());
            file_push(cf);
        } else {
            let cf = file_create_with_client(c, 2, None, null_mut());
            c"-".clone_into(&mut (*cf).path);

            evbuffer_add((*cf).buffer, text.as_ptr().cast(), text.len());

            let mut msg: msg_write_open = zeroed();
            msg.stream = 2;
            msg.fd = STDERR_FILENO;
            msg.flags = 0;
            proc_send(
                (*c).peer,
                msgtype::MSG_WRITE_OPEN,
                -1,
                &raw mut msg as _,
                size_of::<msg_write_open>(),
            );
        }
    }
}

pub unsafe fn file_write(
    c: *mut client,
    path: *const u8,
    flags: c_int,
    bdata: *const c_void,
    bsize: usize,
    cb: client_file_cb,
    cbdata: *mut c_void,
) {
    unsafe {
        let cf: *mut client_file;
        let msglen: usize;
        let mut fd = -1;
        let stream: u32 = FILE_NEXT_STREAM.fetch_add(1, atomic::Ordering::Relaxed) as u32;
        let f: *mut FILE;
        let mode: *const u8;

        'done: {
            'skip: {
                if streq_(path, "-") {
                    cf = file_create_with_client(c, stream as i32, cb, cbdata);
                    c"-".clone_into(&mut (*cf).path);

                    fd = STDOUT_FILENO;
                    if c.is_null()
                        || ((*c).flags.intersects(client_flag::ATTACHED))
                        || ((*c).flags.intersects(client_flag::CONTROL))
                    {
                        (*cf).error = EBADF;
                        break 'done;
                    }
                    break 'skip;
                }

                cf = file_create_with_client(c, stream as i32, cb, cbdata);
                (*cf).path = file_get_path(c, path);

                if c.is_null() || (*c).flags.intersects(client_flag::ATTACHED) {
                    if flags & O_APPEND != 0 {
                        mode = c!("ab");
                    } else {
                        mode = c!("wb");
                    }
                    f = fopen((*cf).path.as_ptr().cast(), mode);
                    if f.is_null() {
                        (*cf).error = errno!();
                        break 'done;
                    }
                    if fwrite(bdata, 1, bsize, f) != bsize {
                        fclose(f);
                        (*cf).error = EIO;
                        break 'done;
                    }
                    fclose(f);
                    break 'done;
                }
            }

            // skip:
            evbuffer_add((*cf).buffer, bdata, bsize);

            msglen = (*cf).path.as_bytes_with_nul().len() + size_of::<msg_write_open>();
            if msglen > MAX_IMSGSIZE - IMSG_HEADER_SIZE {
                (*cf).error = E2BIG;
                break 'done;
            }
            // A msg_write_open followed by the path and its NUL.
            let mut msg = Vec::with_capacity(msglen);
            for field in [(*cf).stream, fd, flags] {
                msg.extend_from_slice(&field.to_ne_bytes());
            }
            msg.extend_from_slice((*cf).path.as_bytes_with_nul());
            if proc_send((*cf).peer, msgtype::MSG_WRITE_OPEN, -1, msg.as_ptr().cast(), msglen) != 0 {
                (*cf).error = EINVAL;
                break 'done;
            }
            return;
        }

        // done:
        file_fire_done(cf);
    }
}

pub unsafe fn file_read(
    c: *mut client,
    path: *const u8,
    cb: client_file_cb,
    cbdata: *mut c_void,
) -> *mut client_file {
    unsafe {
        let cf;
        let msglen: usize;
        let mut fd: i32 = -1;
        let stream: u32 = FILE_NEXT_STREAM.fetch_add(1, atomic::Ordering::Relaxed) as u32;
        // Closed at done so error paths do not leak it (upstream 4ce893eb).
        let mut f: *mut FILE = null_mut();
        let mut size: usize;
        let mut buffer = MaybeUninit::<[u8; BUFSIZ as usize]>::uninit();
        'done: {
            'skip: {
                if streq_(path, "-") {
                    cf = file_create_with_client(c, stream as i32, cb, cbdata);
                    c"-".clone_into(&mut (*cf).path);

                    fd = STDIN_FILENO;
                    if c.is_null()
                        || ((*c).flags.intersects(client_flag::ATTACHED))
                        || ((*c).flags.intersects(client_flag::CONTROL))
                    {
                        (*cf).error = EBADF;
                        break 'done;
                    }
                    break 'skip;
                }

                cf = file_create_with_client(c, stream as i32, cb, cbdata);
                (*cf).path = file_get_path(c, path);

                if c.is_null() || (*c).flags.intersects(client_flag::ATTACHED) {
                    f = fopen((*cf).path.as_ptr().cast(), c!("rb"));
                    if f.is_null() {
                        (*cf).error = errno!();
                        break 'done;
                    }
                    loop {
                        size = fread(buffer.as_mut_ptr().cast(), 1, BUFSIZ as usize, f);
                        if evbuffer_add((*cf).buffer, buffer.as_ptr().cast(), size) != 0 {
                            (*cf).error = ENOMEM;
                            break 'done;
                        }
                        if size != BUFSIZ as usize {
                            break;
                        }
                    }
                    if ferror(f) != 0 {
                        (*cf).error = EIO;
                        break 'done;
                    }
                    break 'done;
                }
            }

            // skip:
            msglen = (*cf).path.as_bytes_with_nul().len() + size_of::<msg_read_open>();
            if msglen > MAX_IMSGSIZE - IMSG_HEADER_SIZE {
                (*cf).error = E2BIG;
                break 'done;
            }
            // A msg_read_open followed by the path and its NUL.
            let mut msg = Vec::with_capacity(msglen);
            for field in [(*cf).stream, fd] {
                msg.extend_from_slice(&field.to_ne_bytes());
            }
            msg.extend_from_slice((*cf).path.as_bytes_with_nul());
            if proc_send((*cf).peer, msgtype::MSG_READ_OPEN, -1, msg.as_ptr().cast(), msglen) != 0 {
                (*cf).error = EINVAL;
                break 'done;
            }
            return cf;
        }

        // done:
        if !f.is_null() {
            fclose(f);
        }
        file_fire_done(cf);
        null_mut()
    }
}

pub unsafe fn file_cancel(cf: *mut client_file) {
    unsafe {
        log_debug!("read cancel file {}", (*cf).stream);

        if (*cf).closed != 0 {
            return;
        }
        (*cf).closed = 1;

        let msg: msg_read_cancel = msg_read_cancel {
            stream: (*cf).stream,
        };
        proc_send(
            (*cf).peer,
            msgtype::MSG_READ_CANCEL,
            -1,
            &raw const msg as *const c_void,
            size_of::<msg_read_cancel>(),
        );
    }
}

unsafe fn file_push_cb(cf: *mut client_file) {

    unsafe {
        if !file_client_dead(cf) {
            file_push(cf);
        }
        file_free(cf);
    }
}

pub unsafe fn file_push(cf: *mut client_file) {
    unsafe {
        let mut msglen: usize;
        let mut sent: usize;

        let mut msg: Vec<u8> = Vec::with_capacity(size_of::<msg_write_data>());
        let mut left = EVBUFFER_LENGTH((*cf).buffer);
        while left != 0 {
            sent = left;
            if sent > MAX_IMSGSIZE - IMSG_HEADER_SIZE - size_of::<msg_write_data>() {
                sent = MAX_IMSGSIZE - IMSG_HEADER_SIZE - size_of::<msg_write_data>();
            }

            msglen = size_of::<msg_write_data>() + sent;
            msg.clear();
            msg.reserve(msglen);
            let msg_header = msg_write_data { stream: (*cf).stream };
            msg.extend_from_slice(std::slice::from_raw_parts(
                &raw const msg_header as *const u8,
                size_of::<msg_write_data>(),
            ));
            msg.extend_from_slice(std::slice::from_raw_parts(
                EVBUFFER_DATA((*cf).buffer).cast(),
                sent,
            ));
            if proc_send(
                (*cf).peer,
                msgtype::MSG_WRITE,
                -1,
                msg.as_ptr().cast(),
                msglen,
            ) != 0
            {
                break;
            }
            evbuffer_drain((*cf).buffer, sent);

            left = EVBUFFER_LENGTH((*cf).buffer);
            log_debug!("file {} sent {}, left {}", (*cf).stream, sent, left);
        }
        if left != 0 {
            (*cf).references += 1;
            defer(Box::new(move || file_push_cb(cf)));
        } else if (*cf).stream > 2 {
            let close: msg_write_close = msg_write_close {
                stream: (*cf).stream,
            };
            proc_send(
                (*cf).peer,
                msgtype::MSG_WRITE_CLOSE,
                -1,
                &raw const close as *const c_void,
                size_of::<msg_write_close>(),
            );
            // A client with WRITE_ACK reports completion (and any write
            // error) with MSG_WRITE_DONE, see file_write_done.
            let c = file_client(cf);
            if c.is_null() || !(*c).flags.intersects(client_flag::WRITE_ACK) {
                file_fire_done(cf);
            }
        }
    }
}

pub unsafe fn file_write_left(files: *mut client_files) -> c_int {
    let mut left;
    let mut waiting: i32 = 0;

    unsafe {
        for cf in (*files).values() {
            if cf.event_io.is_none() {
                continue;
            }
            left = cf.event_buf.len();
            if left != 0 {
                waiting += 1;
                log_debug!("file {} {} bytes left", cf.stream, left);
            }
        }
    }

    (waiting != 0) as i32
}

/// Finish a write stream on the client: close the fd, report completion
/// and any error to the server with `MSG_WRITE_DONE`, call the callback and
/// free the file.
unsafe fn file_write_finished(cf: *mut client_file) {
    unsafe {
        (*cf).event_io = None;
        if (*cf).fd != -1 {
            if close((*cf).fd) != 0 && (*cf).error == 0 {
                (*cf).error = errno!();
            }
            (*cf).fd = -1;
        }

        let msg = msg_write_done {
            stream: (*cf).stream,
            error: (*cf).error,
        };
        proc_send(
            (*cf).peer,
            msgtype::MSG_WRITE_DONE,
            -1,
            &raw const msg as *const c_void,
            size_of::<msg_write_done>(),
        );

        if let Some(cb) = (*cf).cb {
            cb(null_mut(), null_mut(), 0, -1, null_mut(), (*cf).data);
        }
        file_free(cf);
    }
}

/// Write callback on the client: drains `event_buf` to the file fd. Once
/// the server has closed the stream and everything is written, or on a
/// write error, the stream is finished with `file_write_finished`.
unsafe fn file_write_fire(cf: *mut client_file) {
    unsafe {
        if !(*cf).event_buf.is_empty() {
            let n = (*cf).event_buf.write_to_fd((*cf).fd);
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::WouldBlock {
                    return;
                }
                log_debug!("write error file {}", (*cf).stream);
                (*cf).error = match err.raw_os_error() {
                    Some(e) if e != 0 => e,
                    _ => EIO,
                };
                (*cf).event_io = None;
                close((*cf).fd);
                (*cf).fd = -1;
                if (*cf).closed != 0 {
                    file_write_finished(cf);
                } else if let Some(cb) = (*cf).cb {
                    cb(null_mut(), null_mut(), 0, -1, null_mut(), (*cf).data);
                }
                return;
            }
        }

        if (*cf).event_buf.is_empty() {
            // Everything written, so stop waiting for the fd to be writable.
            (*cf).event_io = None;

            log_debug!("write check file {}", (*cf).stream);
            if (*cf).closed != 0 {
                file_write_finished(cf);
            } else if let Some(cb) = (*cf).cb {
                cb(null_mut(), null_mut(), 0, -1, null_mut(), (*cf).data);
            }
        }
    }
}

pub unsafe fn file_write_open(
    files: *mut client_files,
    peer: PeerId,
    imsg: *mut imsg,
    allow_streams: i32,
    close_received: i32,
    cb: client_file_cb,
    cbdata: *mut c_void,
) {
    unsafe {
        let msg = (*imsg).data as *mut msg_write_open;
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;
        let path: *const u8;
        let flags = O_NONBLOCK | O_WRONLY | O_CREAT;
        let mut error: i32 = 0;
        'reply: {
            if msglen < size_of::<msg_write_open>() {
                fatalx("bad MSG_WRITE_OPEN size");
            }
            if msglen == size_of::<msg_write_open>() {
                path = c!("-");
            } else {
                path = msg.add(1).cast();
            }
            log_debug!("open write file {} {}", (*msg).stream, _s(path));

            if (*files).contains_key(&(*msg).stream) {
                error = EBADF;
                break 'reply;
            }
            let cf = file_create_with_peer(peer, files, (*msg).stream, cb, cbdata);
            if (*cf).closed != 0 {
                error = EBADF;
                break 'reply;
            }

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
                error = errno!();
                break 'reply;
            }

            let cf_ptr = cf;
            (*cf).event_io = io_register(
                (*cf).fd,
                EV_WRITE,
                Box::new(move |_fd, _events| file_write_fire(cf_ptr)),
            );
            break 'reply;
        }
        // reply:
        let reply: msg_write_ready = msg_write_ready {
            stream: (*msg).stream,
            error,
        };

        proc_send(
            peer,
            msgtype::MSG_WRITE_READY,
            -1,
            &raw const reply as _,
            size_of::<msg_write_ready>(),
        );
    }
}

pub unsafe fn file_write_data(files: *mut client_files, imsg: *mut imsg) {
    unsafe {
        let msg = (*imsg).data as *mut msg_write_data;
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;
        let size = msglen - size_of::<msg_write_data>();

        if msglen < size_of::<msg_write_data>() {
            fatalx("bad MSG_WRITE size");
        }
        let cf = (*files)
            .get_mut(&(*msg).stream)
            .map_or(null_mut(), |cf| &mut **cf as *mut client_file);
        if cf.is_null() {
            fatalx("unknown stream number");
        }
        log_debug!("write {} to file {}", size, (*cf).stream);

        if (*cf).fd >= 0 {
            let data = std::slice::from_raw_parts(msg.add(1) as *const u8, size);
            (*cf).event_buf.add(data);
            // Arm write IoHandle if not already registered.
            if (*cf).event_io.is_none() {
                let cf_ptr = cf;
                (*cf).event_io = io_register(
                    (*cf).fd,
                    EV_WRITE,
                    Box::new(move |_fd, _events| file_write_fire(cf_ptr)),
                );
            }
        }
    }
}

pub unsafe fn file_write_close(files: *mut client_files, imsg: *mut imsg) {
    unsafe {
        let msg = (*imsg).data as *mut msg_write_close;
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;

        if msglen != size_of::<msg_write_close>() {
            fatalx("bad MSG_WRITE_CLOSE size");
        }
        let cf = (*files)
            .get_mut(&(*msg).stream)
            .map_or(null_mut(), |cf| &mut **cf as *mut client_file);
        if cf.is_null() {
            fatalx("unknown stream number");
        }
        log_debug!("close file {}", (*cf).stream);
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
unsafe fn file_read_error_fire(cf: *mut client_file, failed: bool) {
    unsafe {
        log_debug!("read error file {}", (*cf).stream);

        let msg: msg_read_done = msg_read_done {
            stream: (*cf).stream,
            error: if failed { EIO } else { 0 },
        };
        proc_send(
            (*cf).peer,
            msgtype::MSG_READ_DONE,
            -1,
            &raw const msg as *const c_void,
            size_of::<msg_read_done>(),
        );

        (*cf).event_io = None;
        close((*cf).fd);
        file_free(cf);
    }
}

/// Read callback: reads data from the file fd into `event_buf`,
/// then sends it via IPC in `MSG_READ` chunks.
unsafe fn file_read_fire(cf: *mut client_file) {
    unsafe {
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

        let mut msg: Vec<u8> = Vec::with_capacity(size_of::<msg_read_data>());

        loop {
            let bdata = (*cf).event_buf.as_mut_ptr();
            let mut bsize = (*cf).event_buf.len();

            if bsize == 0 {
                break;
            }
            if bsize > MAX_IMSGSIZE - IMSG_HEADER_SIZE - size_of::<msg_read_data>() {
                bsize = MAX_IMSGSIZE - IMSG_HEADER_SIZE - size_of::<msg_read_data>();
            }
            log_debug!("read {} from file {}", bsize, (*cf).stream);

            let msglen = size_of::<msg_read_data>() + bsize;
            msg.clear();
            msg.reserve(msglen);
            msg.extend_from_slice(
                std::slice::from_raw_parts(
                &raw const (*cf).stream as *const u8,
                size_of::<msg_read_data>()
                )
            );
            msg.extend_from_slice(
                std::slice::from_raw_parts(
                    bdata,
                    bsize
                )
            );
            proc_send(
                (*cf).peer,
                msgtype::MSG_READ,
                -1,
                msg.as_ptr().cast(),
                msglen,
            );

            (*cf).event_buf.drain(bsize);
        }
    }
}

pub unsafe fn file_read_open(
    files: *mut client_files,
    peer: PeerId,
    imsg: *mut imsg,
    allow_streams: c_int,
    close_received: c_int,
    cb: client_file_cb,
    cbdata: *mut c_void,
) {
    unsafe {
        let msg = (*imsg).data as *mut msg_read_open;
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;
        let path: *const u8;
        let cf: *mut client_file;
        let flags = O_NONBLOCK | O_RDONLY;
        let error;

        'reply: {
            if msglen < size_of::<msg_read_done>() {
                fatalx("bad MSG_READ_OPEN size");
            }
            if msglen == size_of::<msg_read_done>() {
                path = c!("-");
            } else {
                path = msg.add(1).cast();
            }
            log_debug!("open read file {} {}", (*msg).stream, _s(path));

            if (*files).contains_key(&(*msg).stream) {
                error = EBADF;
                break 'reply;
            }
            cf = file_create_with_peer(peer, files, (*msg).stream, cb, cbdata);
            if (*cf).closed != 0 {
                error = EBADF;
                break 'reply;
            }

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
                error = errno!();
                break 'reply;
            }

            let cf_ptr = cf;
            (*cf).event_io = io_register(
                (*cf).fd,
                EV_READ,
                Box::new(move |_fd, _events| file_read_fire(cf_ptr)),
            );
            return;
        }
        // reply:
        let reply = msg_read_done {
            stream: (*msg).stream,
            error,
        };
        proc_send(
            peer,
            msgtype::MSG_READ_DONE,
            -1,
            &raw const reply as _,
            size_of::<msg_read_done>(),
        );
    }
}

pub unsafe fn file_read_cancel(files: *mut client_files, imsg: *mut imsg) {
    unsafe {
        let msg = (*imsg).data as *mut msg_read_cancel;
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;

        if msglen != size_of::<msg_read_cancel>() {
            fatalx("bad MSG_READ_CANCEL size");
        }
        let cf = (*files)
            .get_mut(&(*msg).stream)
            .map_or(null_mut(), |cf| &mut **cf as *mut client_file);
        if cf.is_null() {
            fatalx("unknown stream number");
        }
        log_debug!("cancel file {}", (*cf).stream);

        file_read_error_fire(cf, false);
    }
}

/// Handle `MSG_WRITE_DONE` from a client (server side). The client sends it
/// once a stream is fully written and closed. If the client set `WRITE_ACK`,
/// `file_push` left the stream open waiting for this, so finish it now with
/// the error the client reported. Returns -1 for a malformed message.
pub unsafe fn file_write_done(files: *mut client_files, imsg: *mut imsg) -> i32 {
    unsafe {
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;
        if msglen != size_of::<msg_write_done>() {
            return -1;
        }
        let msg = (*imsg).data as *const msg_write_done;
        let Some(cf_box) = (*files).get_mut(&(*msg).stream) else {
            return 0;
        };
        let cf: *mut client_file = &mut **cf_box;
        let c = file_client(cf);
        if c.is_null() || !(*c).flags.intersects(client_flag::WRITE_ACK) {
            return 0;
        }

        log_debug!("file {} write done", (*cf).stream);
        (*cf).error = (*msg).error;
        file_fire_done(cf);
        0
    }
}

/// Handle `MSG_WRITE_READY` from a client (server side). Returns -1 for a
/// malformed message.
pub unsafe fn file_write_ready(files: *mut client_files, imsg: *mut imsg) -> i32 {
    unsafe {
        let msg = (*imsg).data as *mut msg_write_ready;
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;

        if msglen != size_of::<msg_write_ready>() {
            return -1;
        }
        let cf = (*files)
            .get_mut(&(*msg).stream)
            .map_or(null_mut(), |cf| &mut **cf as *mut client_file);
        if cf.is_null() {
            return 0;
        }
        if (*msg).error != 0 {
            (*cf).error = (*msg).error;
            file_fire_done(cf);
        } else {
            file_push(cf);
        }
        0
    }
}

/// Handle `MSG_READ` data from a client (server side). Returns -1 for a
/// malformed message.
pub unsafe fn file_read_data(files: *mut client_files, imsg: *mut imsg) -> i32 {
    unsafe {
        let msg = (*imsg).data as *mut msg_read_data;
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;

        if msglen < size_of::<msg_read_data>() {
            return -1;
        }
        let bdata: *mut c_void = msg.add(1).cast();
        let bsize = msglen - size_of::<msg_read_data>();
        let cf = (*files)
            .get_mut(&(*msg).stream)
            .map_or(null_mut(), |cf| &mut **cf as *mut client_file);
        if cf.is_null() {
            return 0;
        }

        log_debug!("file {} read {} bytes", (*cf).stream, bsize);
        if (*cf).error == 0 && (*cf).closed == 0 {
            if evbuffer_add((*cf).buffer, bdata, bsize) != 0 {
                (*cf).error = ENOMEM;
                file_fire_done(cf);
            } else {
                file_fire_read(cf);
            }
        }
        0
    }
}

/// Handle `MSG_READ_DONE` from a client (server side). Returns -1 for a
/// malformed message.
pub unsafe fn file_read_done(files: *mut client_files, imsg: *mut imsg) -> i32 {
    unsafe {
        let msg = (*imsg).data as *mut msg_read_done;
        let msglen = (*imsg).hdr.len as usize - IMSG_HEADER_SIZE;

        if msglen != size_of::<msg_read_done>() {
            return -1;
        }
        let cf = (*files)
            .get_mut(&(*msg).stream)
            .map_or(null_mut(), |cf| &mut **cf as *mut client_file);
        if cf.is_null() {
            return 0;
        }

        log_debug!("file {} read done", (*cf).stream);
        (*cf).error = (*msg).error;
        file_fire_done(cf);
        0
    }
}
