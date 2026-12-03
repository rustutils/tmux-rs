// Copyright (c) 2008 Tiago Cunha <me@tiagocunha.org>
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
use crate::libc::{EINVAL, ENOENT, ENOMEM, GLOB_NOMATCH, GLOB_NOSPACE, glob, glob_t, globfree};
use crate::*;

/// How deep source-file commands may nest, for a client or for the
/// commands without one.
const CMD_SOURCE_FILE_DEPTH_LIMIT: u32 = 50;

thread_local! {
    /// How deep the source-file commands without a client are nested.
    static CMD_SOURCE_FILE_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Raises the nesting depth of a source-file command's client (or of the
/// commands without one), or returns false when it is at the limit.
fn cmd_source_file_enter(c: Option<&mut client>) -> bool {
    let depth = match &c {
        None => CMD_SOURCE_FILE_DEPTH.get(),
        Some(c) => c.source_file_depth,
    };
    if depth >= CMD_SOURCE_FILE_DEPTH_LIMIT {
        return false;
    }
    match c {
        None => CMD_SOURCE_FILE_DEPTH.set(depth + 1),
        Some(c) => c.source_file_depth = depth + 1,
    }
    log_debug!("cmd_source_file_exec: depth now {}", depth + 1);
    true
}

pub static CMD_SOURCE_FILE_ENTRY: cmd_entry = cmd_entry {
    name: "source-file",
    alias: Some("source"),

    args: args_parse::new("t:Fnqv", 1, -1, None),
    usage: "[-Fnqv] [-t target-pane] path ...",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_PANE,
        cmd_find_flags::CMD_FIND_CANFAIL,
    ),

    flags: cmd_flag::empty(),
    exec: CmdExec::Old(cmd_source_file_exec),
    source: cmd_entry_flag::zeroed(),
};

pub struct cmd_source_file_data {
    /// The waiting item, continued when every file is read.
    pub item: Option<ItemId>,
    /// The client whose depth the command raised, None for the commands
    /// without one.
    pub client: Option<ClientId>,
    pub flags: cmd_parse_input_flags,

    /// The item the next file's commands go after: the waiting item, then
    /// the last command of the file before.
    pub after: Option<ItemId>,
    pub retval: cmd_retval,

    pub current: u32,
    pub files: *mut *mut u8,
    pub nfiles: u32,
}

/// Runs after the commands of every file: lowers the depth the command
/// raised and prints the configuration's errors. `data` is the boxed
/// client ID from `cmd_source_file_complete`.
unsafe fn cmd_source_file_complete_cb(item: *mut cmdq_item, data: *mut c_void) -> cmd_retval {
    unsafe {
        let client = *Box::from_raw(data.cast::<Option<ClientId>>());
        match client {
            None => {
                CMD_SOURCE_FILE_DEPTH.set(CMD_SOURCE_FILE_DEPTH.get().saturating_sub(1));
                log_debug!("cmd_source_file_complete_cb: depth now {}", CMD_SOURCE_FILE_DEPTH.get());
            }
            Some(id) => {
                // A client that is gone has no depth to lower.
                if let Some(c) = client_from_id(id) {
                    (*c).source_file_depth = (*c).source_file_depth.saturating_sub(1);
                    log_debug!("cmd_source_file_complete_cb: depth now {}", (*c).source_file_depth);
                }
            }
        }
        cfg_print_causes(item);
        cmd_retval::CMD_RETURN_NORMAL
    }
}

/// Queues the callback that ends the command after the last file's
/// commands. While the configuration loads it frees the data without
/// the callback, so the depth stays raised, as in 3.8 (a configuration
/// that sources more than 50 files fails from the 51st on there).
unsafe fn cmd_source_file_complete(c: *mut client, cdata: *mut cmd_source_file_data) {
    unsafe {
        if CFG_FINISHED.load(atomic::Ordering::Acquire) {
            if (*cdata).retval == cmd_retval::CMD_RETURN_ERROR
                && !c.is_null()
                && client_get_session(c).is_null()
            {
                (*c).retval = 1;
            }
            let after = waiter_item((*cdata).after);
            if !after.is_null() {
                let client = Box::into_raw(Box::new((*cdata).client));
                let new_item = cmdq_get_callback!(cmd_source_file_complete_cb, client.cast());
                cmdq_insert_after(after, new_item);
            }
        }

        for i in 0..(*cdata).nfiles {
            free_(*(*cdata).files.add(i as usize));
        }
        free_((*cdata).files);
        free_(cdata);
    }
}

unsafe fn cmd_source_file_done(
    c: *mut client,
    path: *mut u8,
    error: i32,
    closed: i32,
    buffer: *mut evbuffer,
    data: *mut c_void,
) {
    unsafe {
        let cdata = data as *mut cmd_source_file_data;
        let item = waiter_item((*cdata).item);
        if item.is_null() {
            return;
        }
        let bdata = EVBUFFER_DATA(buffer);
        let bsize = EVBUFFER_LENGTH(buffer);
        let mut new_item: *mut cmdq_item = null_mut();
        let target = cmdq_get_target(item);

        if closed == 0 {
            return;
        }

        if error != 0 {
            cmdq_error!(item, "{}: {}", strerror(error), _s(path));
        } else if bsize != 0 {
            if load_cfg_from_buffer(
                std::slice::from_raw_parts(bdata, bsize),
                cstr_to_str(path),
                c,
                waiter_item((*cdata).after),
                target,
                (*cdata).flags,
                &raw mut new_item,
            ) < 0
            {
                (*cdata).retval = cmd_retval::CMD_RETURN_ERROR;
            } else if !new_item.is_null() {
                (*cdata).after = Some((*new_item).id);
            }
        }

        (*cdata).current += 1;
        let n = (*cdata).current;
        if n < (*cdata).nfiles {
            file_read(
                c,
                *(*cdata).files.add(n as usize),
                Some(cmd_source_file_done),
                cdata.cast(),
            );
        } else {
            cmd_source_file_complete(c, cdata);
            cmdq_continue((*item).id);
        }
    }
}

unsafe fn cmd_source_file_add(cdata: *mut cmd_source_file_data, path: *const u8) {
    unsafe {
        log_debug!("cmd_source_file_add: {}", _s(path));
        (*cdata).files = xreallocarray_((*cdata).files, ((*cdata).nfiles + 1) as usize).as_ptr();
        *(*cdata).files.add((*cdata).nfiles as usize) = xstrdup(path).as_ptr();
        (*cdata).nfiles += 1;
    }
}

unsafe fn cmd_source_file_quote_for_glob(path: *const u8) -> *mut u8 {
    unsafe {
        let quoted: *mut u8 = xmalloc(2 * strlen(path) + 1).as_ptr().cast();
        let mut q = quoted;
        let mut p = path;

        let mut c;
        while {
            c = *p;
            c != b'\0'
        } {
            if c < 128 && libc::isalnum(c.into()) == 0 && c != b'/' {
                q.write(b'\\');
                q = q.add(1);
            }
            q.write(c);
            q = q.add(1);
            p = p.add(1);
        }
        q.write(b'\0');
        quoted
    }
}

unsafe fn cmd_source_file_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    let __func__ = "cmd_source_file_exec";

    unsafe {
        let args = cmd_get_args(self_);
        let c = cmdq_get_client(item);
        let mut retval = cmd_retval::CMD_RETURN_NORMAL;
        let mut pattern: *mut u8;
        let mut expanded: *mut u8 = null_mut();
        let mut g = MaybeUninit::<glob_t>::uninit();
        let mut result;

        if !cmd_source_file_enter(c.as_mut()) {
            cmdq_error!(item, "too many nested files");
            return cmd_retval::CMD_RETURN_ERROR;
        }

        let cdata = xcalloc_::<cmd_source_file_data>(1).as_ptr();
        (*cdata).item = Some((*item).id);
        (*cdata).client = client_to_id(c);

        if args_has(args, 'q') {
            (*cdata).flags |= cmd_parse_input_flags::CMD_PARSE_QUIET;
        }
        if args_has(args, 'n') {
            (*cdata).flags |= cmd_parse_input_flags::CMD_PARSE_PARSEONLY;
        }
        // Verbose reaches the files a verbose file sources, but not for a
        // control client.
        if (c.is_null() || !(*c).flags.intersects(client_flag::CONTROL))
            && (args_has(args, 'v')
                || (*self_).parse_flags.intersects(cmd_parse_input_flags::CMD_PARSE_VERBOSE))
        {
            (*cdata).flags |= cmd_parse_input_flags::CMD_PARSE_VERBOSE;
        }

        let cwd_path = server_client_get_cwd(c, null_mut());
        let cwd_c = std::ffi::CString::new(cwd_path.to_string_lossy().as_bytes()).unwrap_or_default();
        let cwd = cmd_source_file_quote_for_glob(cwd_c.as_ptr().cast());

        for i in 0..args_count(args) {
            let mut path = args_string(args, i);
            if args_has(args, 'F') {
                free_(expanded);
                expanded = format_single_from_target(item, path);
                path = expanded;
            }
            if streq_(path, "-") {
                cmd_source_file_add(cdata, c!("-"));
                continue;
            }

            if *path == b'/' {
                pattern = xstrdup(path).as_ptr();
            } else {
                pattern = format_nul!("{}/{}", _s(cwd), _s(path));
            }
            log_debug!("{}: {}", __func__, _s(pattern));

            result = glob(pattern, 0, None, g.as_mut_ptr());
            if result != 0 {
                if result != GLOB_NOMATCH
                    || !(*cdata)
                        .flags
                        .intersects(cmd_parse_input_flags::CMD_PARSE_QUIET)
                {
                    let error = if result == GLOB_NOMATCH {
                        strerror(ENOENT)
                    } else if result == GLOB_NOSPACE {
                        strerror(ENOMEM)
                    } else {
                        strerror(EINVAL)
                    };
                    cmdq_error!(item, "{}: {}", error, _s(path));
                    retval = cmd_retval::CMD_RETURN_ERROR;
                }
                globfree(g.as_mut_ptr());
                free_(pattern);
                continue;
            }
            free_(pattern);

            for j in 0..(*g.as_ptr()).gl_pathc {
                cmd_source_file_add(cdata, *(*g.as_ptr()).gl_pathv.add(j).cast());
            }
            globfree(g.as_mut_ptr());
        }
        free_(expanded);

        (*cdata).after = Some((*item).id);
        (*cdata).retval = retval;

        if (*cdata).nfiles != 0 {
            file_read(c, *(*cdata).files, Some(cmd_source_file_done), cdata as _);
            retval = cmd_retval::CMD_RETURN_WAIT;
        } else {
            cmd_source_file_complete(c, cdata);
        }

        free_(cwd);
        retval
    }
}
