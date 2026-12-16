// Copyright (c) 2008 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use std::ffi::{CString, c_int, c_void};
use std::ptr::{NonNull, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32};
use std::sync::{Mutex, atomic};

use crate::cmd::cmd_list_free;
use crate::cmd::cmd_queue::{
    CmdqItem, ItemId, NewItems, cmdq_add_format, cmdq_append, cmdq_continue, cmdq_copy_state,
    cmdq_get_callback, cmdq_get_client, cmdq_get_command, cmdq_get_state, cmdq_insert_after,
    cmdq_new_state, cmdq_print,
};
use crate::cmd_parse::{cmd_parse_from_buffer, cmd_parse_from_file};
use crate::control::control_notify_write;
use crate::options::CmdList;
use crate::server::clients_iter;
use crate::server_client::{client_from_id, client_get_session, client_to_id};
use crate::session::sessions_iter;
use crate::window::{window_active_pane, winlink_window};
use crate::window_copy::{window_copy_add, window_copy_view_mode};
use crate::{
    Client, ClientFlag, ClientId, CmdFindState, CmdParseInput, CmdParseInputFlags, CmdRetval,
    CmdqStateFlags, Session, c,
};

/// The client that started the server, whose commands wait until the
/// configuration is loaded. New sessions take its directory meanwhile.
pub static mut CFG_CLIENT: Option<ClientId> = None;

pub static CFG_FINISHED: AtomicBool = AtomicBool::new(false);

static CFG_CAUSES: Mutex<Vec<CString>> = Mutex::new(Vec::new());

thread_local! {
    /// The item that holds the first client's commands back until the
    /// configuration is loaded, continued by cfg_done.
    static CFG_ITEM: std::cell::Cell<Option<ItemId>> = const { std::cell::Cell::new(None) };
}

pub static CFG_QUIET: AtomicBool = AtomicBool::new(true);

pub static CFG_FILES: Mutex<Vec<CString>> = Mutex::new(Vec::new());

fn cfg_client_done(_item: *mut CmdqItem, _data: *mut c_void) -> CmdRetval {
    if !CFG_FINISHED.load(atomic::Ordering::Acquire) {
        CmdRetval::Wait
    } else {
        CmdRetval::Normal
    }
}

unsafe fn cfg_done(_item: *mut CmdqItem, _data: *mut c_void) -> CmdRetval {
    unsafe {
        if CFG_FINISHED.load(atomic::Ordering::Acquire) {
            return CmdRetval::Normal;
        }
        CFG_FINISHED.store(true, atomic::Ordering::Release);

        cfg_show_causes(null_mut());

        if let Some(id) = CFG_ITEM.get() {
            cmdq_continue(id);
        }

        crate::prompt_history::prompt_history_load();

        CmdRetval::Normal
    }
}

pub unsafe fn start_cfg() {
    // Configuration files are loaded without a client, so commands are run
    // in the global queue with item->client NULL.
    //
    // However, we must block the initial client (but just the initial
    // client) so that its command runs after the configuration is loaded.
    // Because start_cfg() is called so early, we can be sure the client's
    // command queue is currently empty and our callback will be at the
    // front - we need to get in before MSG_COMMAND.

    unsafe {
        let c = clients_iter().next().unwrap_or(null_mut());
        CFG_CLIENT = client_to_id(c);
        if !c.is_null() {
            let item = cmdq_append(c, cmdq_get_callback!(cfg_client_done, null_mut()));
            CFG_ITEM.set(Some((*item).id));
        }

        let flags: CmdParseInputFlags = if CFG_QUIET.load(atomic::Ordering::Relaxed) {
            CmdParseInputFlags::CMD_PARSE_QUIET
        } else {
            CmdParseInputFlags::empty()
        };

        for file in CFG_FILES.lock().unwrap().iter() {
            load_cfg(
                file.to_str().expect("cfg file isn't valid utf8"),
                c,
                null_mut(),
                null_mut(),
                flags,
                null_mut(),
            );
        }

        cmdq_append(
            null_mut(),
            cmdq_get_callback!(cfg_done, null_mut()),
        );
    }
}

pub unsafe fn load_cfg(
    path: &str,
    c: *mut Client,
    item: *mut CmdqItem,
    current: *mut CmdFindState,
    flags: CmdParseInputFlags,
    new_item: *mut *mut CmdqItem,
) -> c_int {
    unsafe {
        if !new_item.is_null() {
            *new_item = null_mut();
        }

        log_debug!("loading {}", path);
        let mut f = match std::fs::OpenOptions::new().read(true).open(path) {
            Ok(f) => std::io::BufReader::new(f),
            Err(err) => {
                if matches!(err.kind(), std::io::ErrorKind::NotFound)
                    && flags.intersects(CmdParseInputFlags::CMD_PARSE_QUIET)
                {
                    return 0;
                }
                cfg_add_cause!("{path}: {err}");
                return -1;
            }
        };

        let pi = CmdParseInput {
            flags: flags.into(),
            file: Some(path),
            line: AtomicU32::new(1),
            item,
            c: client_to_id(c),
            ..Default::default()
        };

        let pr = cmd_parse_from_file(&mut f, Some(&pi));
        drop(f);
        let cmdlist = match pr {
            Err(error) => {
                cfg_add_cause!("{}", error.to_string_lossy());
                return -1;
            }
            Ok(cmdlist) => cmdlist,
        };
        if flags.intersects(CmdParseInputFlags::CMD_PARSE_PARSEONLY) {
            cmd_list_free(cmdlist);
            return 0;
        }

        let state = if !item.is_null() {
            cmdq_copy_state(&cmdq_get_state(item), current)
        } else {
            cmdq_new_state(null_mut(), None, CmdqStateFlags::empty())
        };
        cmdq_add_format!(&state, c!("current_file"), "{}", pi.file.as_ref().unwrap());

        let items = cmdq_get_command(cmdlist, Some(&state));
        let new_item0 = if !item.is_null() {
            cmdq_insert_after(item, items)
        } else {
            cmdq_append(null_mut(), items)
        };
        cmd_list_free(cmdlist);
        drop(state);

        if !new_item.is_null() {
            *new_item = new_item0;
        }

        0
    }
}

/// Parses a configuration file's contents for `item` and client `c`.
/// Returns the commands, None with -n (parse only), or the error.
///
/// # Safety
/// `c` and `item` must be null or valid.
pub unsafe fn cfg_parse_buffer(
    buf: &[u8],
    path: &str,
    c: *mut Client,
    item: *mut CmdqItem,
    flags: CmdParseInputFlags,
) -> Result<Option<CmdList>, String> {
    unsafe {
        log_debug!("loading {}", path);

        let pi = CmdParseInput {
            flags: flags.into(),
            file: Some(path),
            line: AtomicU32::new(1),
            item,
            c: client_to_id(c),
            ..Default::default()
        };

        let cmdlist = cmd_parse_from_buffer(buf, Some(&pi)).map_err(|e| e.to_string_lossy().into_owned())?;
        let list = CmdList::from_raw(NonNull::new(cmdlist).expect("a parsed list"));
        if flags.intersects(CmdParseInputFlags::CMD_PARSE_PARSEONLY) {
            return Ok(None);
        }
        Ok(Some(list))
    }
}

/// Queues a configuration file's commands after `item`, with its state
/// copied for target `current` and `current_file` set, or on the global
/// queue without an item. Returns the last new item.
///
/// # Safety
/// `item` and `current` must be null or valid.
pub unsafe fn cfg_queue(
    list: &CmdList,
    path: &str,
    item: *mut CmdqItem,
    current: *mut CmdFindState,
) -> *mut CmdqItem {
    unsafe {
        let state = if !item.is_null() {
            cmdq_copy_state(&cmdq_get_state(item), current)
        } else {
            cmdq_new_state(null_mut(), None, CmdqStateFlags::empty())
        };
        cmdq_add_format!(&state, c!("current_file"), "{}", path);

        let items = cmdq_get_command(list.as_ptr(), Some(&state));
        if !item.is_null() {
            cmdq_insert_after(item, items)
        } else {
            cmdq_append(null_mut(), items)
        }
    }
}

/// How deep source-file commands may nest, for a client or for the
/// commands without one.
pub const SOURCE_FILE_DEPTH_LIMIT: u32 = 50;

thread_local! {
    /// How deep the source-file commands without a client are nested.
    static SOURCE_FILE_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// How deep source-file commands are nested for `client` (or for the
/// commands without one).
///
/// # Safety
/// The client registry must hold valid clients.
pub unsafe fn source_file_depth(client: Option<ClientId>) -> u32 {
    unsafe {
        match client {
            None => SOURCE_FILE_DEPTH.get(),
            Some(id) => client_from_id(id).map_or(0, |c| (*c).source_file_depth),
        }
    }
}

/// Raises the nesting depth of `client` (or of the commands without one).
///
/// # Safety
/// The client registry must hold valid clients.
pub unsafe fn source_file_enter(client: Option<ClientId>) {
    unsafe {
        let depth = match client {
            None => {
                SOURCE_FILE_DEPTH.set(SOURCE_FILE_DEPTH.get() + 1);
                SOURCE_FILE_DEPTH.get()
            }
            Some(id) => match client_from_id(id) {
                Some(c) => {
                    (*c).source_file_depth += 1;
                    (*c).source_file_depth
                }
                None => return,
            },
        };
        log_debug!("source_file_enter: depth now {}", depth);
    }
}

/// The item that ends a source-file command after the last file's
/// commands: it lowers the depth the command raised and prints the
/// configuration's errors.
pub fn source_file_done_item(client: Option<ClientId>) -> NewItems {
    let data = Box::into_raw(Box::new(client));
    // SAFETY: the callback gets the boxed client ID it frees.
    unsafe { cmdq_get_callback!(source_file_done_cb, data.cast()) }
}

/// Runs after the commands of every file: lowers the depth the command
/// raised and prints the configuration's errors. `data` is the boxed
/// client ID from `source_file_done_item`.
unsafe fn source_file_done_cb(item: *mut CmdqItem, data: *mut c_void) -> CmdRetval {
    unsafe {
        let client = *Box::from_raw(data.cast::<Option<ClientId>>());
        match client {
            None => {
                SOURCE_FILE_DEPTH.set(SOURCE_FILE_DEPTH.get().saturating_sub(1));
                log_debug!("source_file_done_cb: depth now {}", SOURCE_FILE_DEPTH.get());
            }
            Some(id) => {
                // A client that is gone has no depth to lower.
                if let Some(c) = client_from_id(id) {
                    (*c).source_file_depth = (*c).source_file_depth.saturating_sub(1);
                    log_debug!("source_file_done_cb: depth now {}", (*c).source_file_depth);
                }
            }
        }
        cfg_print_causes(item);
        CmdRetval::Normal
    }
}

macro_rules! cfg_add_cause {
   ($fmt:literal $(, $args:expr)* $(,)?) => {
        crate::cfg::cfg_add_cause_(format_args!($fmt $(, $args)*))
    };
}
pub(crate) use cfg_add_cause;

pub fn cfg_add_cause_(args: std::fmt::Arguments) {
    CFG_CAUSES
        .lock()
        .unwrap()
        .push(CString::new(crate::text_bytes::text_bytes(args)).unwrap());
}

/// Prints the configuration's errors and forgets them. A control client
/// gets them as %config-error notifications, held while a %begin block
/// is open.
pub unsafe fn cfg_print_causes(item: *mut CmdqItem) {
    let causes: Vec<_> = CFG_CAUSES.lock().unwrap().drain(..).collect();
    unsafe {
        let c = cmdq_get_client(item);
        let control = !c.is_null() && (*c).flags.intersects(ClientFlag::CONTROL);
        for cause in causes {
            if control {
                control_notify_write!(c, "%config-error {}", cause.to_string_lossy());
            } else {
                cmdq_print!(item, "{}", cause.to_string_lossy());
            }
        }
    }
}

pub unsafe fn cfg_show_causes(mut s: *mut Session) {
    unsafe {
        let c = clients_iter().next().unwrap_or(null_mut());

        if CFG_CAUSES.lock().unwrap().is_empty() {
            return;
        }

        if !c.is_null() && (*c).flags.intersects(ClientFlag::CONTROL) {
            let causes: Vec<_> = CFG_CAUSES.lock().unwrap().drain(..).collect();
            for cause in causes {
                control_notify_write!(c, "%config-error {}", cause.to_string_lossy());
            }
            return;
        }

        if s.is_null() {
            if !c.is_null() && !client_get_session(c).is_null() {
                s = client_get_session(c);
            } else {
                s = sessions_iter().next().unwrap_or(null_mut());
            }
        }
        if s.is_null() || (*s).attached == 0 {
            return;
        }
        let cfg_w = winlink_window((*s).curw_id());
        if cfg_w.is_null() { return; }
        let wp = window_active_pane(cfg_w);

        let Some(wp) = window_copy_view_mode(wp) else { return };
        for cause in CFG_CAUSES.lock().unwrap().drain(..) {
            window_copy_add(wp, false, cause.as_bytes());
        }
    }
}
