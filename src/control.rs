// Copyright (c) 2012 Nicholas Marriott <nicholas.marriott@gmail.com>
// Copyright (c) 2012 George Nachman <tmux@georgester.com>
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
use std::ffi::{c_uchar, c_ulonglong};
use std::ptr::{NonNull, null_mut};
use std::time::Duration;

use tmux_event::{
    EV_READ, EV_WRITE, EVBUFFER_DATA, EVBUFFER_LENGTH, Evbuffer, IoHandle, TimerHandle,
    evbuffer_add, evbuffer_add_printf, evbuffer_free, evbuffer_new, evbuffer_readline, io_register,
    timer_add,
};
use tmux_log::fatalx;

use crate::cmd::cmd_queue::{
    CmdqItem, cmdq_append, cmdq_get_client, cmdq_get_closure, cmdq_guard, cmdq_new_state,
};
use crate::cmd_parse::cmd_parse_and_append;
use crate::libc::memcpy__;
use crate::server_client::{client_from_id, client_get_session};
use crate::text_bytes::ByteText;
use crate::tmux::{get_timer, setblocking};
use crate::window::{
    window_pane_find_by_id, window_pane_get_new_data, window_pane_update_used_data,
    window_pane_window, winlink_find_by_window,
};
use crate::{
    CLIENT_UNATTACHEDFLAGS, Client, ClientFlag, ClientId, CmdRetval, CmdqStateFlags, Session,
    WindowId, WindowPane, WindowPaneOffset, c, libc, transmute_ptr,
};

pub struct ControlBlock {
    pub size: usize,
    /// A line to write, without its newline. Empty for a block of pane
    /// output.
    pub line: Vec<u8>,
    pub t: u64,
}

pub const CONTROL_PANE_OFF: i32 = 1;
pub const CONTROL_PANE_PAUSED: i32 = 2;

pub struct ControlPane {
    pub pane: u32,

    pub offset: WindowPaneOffset,
    pub queued: WindowPaneOffset,

    pub flags: i32,

    pub pending_flag: i32,

    pub blocks: Vec<*mut ControlBlock>,
}
pub type ControlPanes = BTreeMap<u32, Box<ControlPane>>;

pub struct ControlState {
    pub panes: ControlPanes,

    pub pending_list: Vec<*mut ControlPane>,

    pub pending_count: u32,

    pub all_blocks: Vec<*mut ControlBlock>,

    /// Buffered data read from the control client fd.
    pub read_input: tmux_event::Evbuffer,
    /// Calloop read registration for the control client fd.
    pub read_io: Option<IoHandle>,
    /// Buffered data to write to the control client (or `out_fd`).
    pub write_output: tmux_event::Evbuffer,
    /// Calloop write registration for the control client (or `out_fd`).
    pub write_io: Option<IoHandle>,

    /// Format subscriptions (refresh-client -B), checked once a second
    /// while there are any.
    pub subs: crate::monitor::MonitorSet,
    pub subs_timer: Option<TimerHandle>,

    /// How many %begin blocks are open. Notifications never go inside a
    /// block: they wait in `deferred` until the outermost one ends.
    pub guard_depth: u32,
    pub deferred: Vec<String>,
}

/// Low and high watermarks.
pub const CONTROL_BUFFER_LOW: i32 = 512;
pub const CONTROL_BUFFER_HIGH: i32 = 8192;

/// Minimum to write to each client.
pub const CONTROL_WRITE_MINIMUM: i32 = 32;

/// Write data to a control client's output buffer and arm the write `IoHandle`.
unsafe fn control_write_bytes(c: *mut Client, data: &[u8]) {
    unsafe {
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return;
        };
        let cs = &raw mut **cs_box;
        (*cs).write_output.add(data);
        control_arm_write(c);
    }
}

/// Arm the write `IoHandle` if it's not already registered.
unsafe fn control_arm_write(c: *mut Client) {
    unsafe {
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return;
        };
        let cs = &raw mut **cs_box;
        if (*cs).write_io.is_none() {
            let write_fd = if (*c).flags.intersects(ClientFlag::CONTROLCONTROL) {
                (*c).fd
            } else {
                (*c).out_fd
            };
            if write_fd >= 0 {
                let cid = (*c).id;
                (*cs).write_io = io_register(
                    write_fd,
                    EV_WRITE,
                    Box::new(move |_fd, _events| control_write_fire(cid)),
                );
            }
        }
    }
}

/// Maximum age for clients that are not using pause mode.
pub const CONTROL_MAXIMUM_AGE: u64 = 300000;

pub const CONTROL_IGNORE_FLAGS: ClientFlag =
    ClientFlag::CONTROL_NOOUTPUT.union(CLIENT_UNATTACHEDFLAGS);

pub unsafe fn control_free_block(cs: *mut ControlState, cb: *mut ControlBlock) {
    unsafe {
        (*cs).all_blocks.retain(|&p| p != cb);
        drop(Box::from_raw(cb));
    }
}

pub unsafe fn control_get_pane(c: *mut Client, wp: *mut WindowPane) -> *mut ControlPane {
    unsafe {
        let Some(cs) = (*c).control_state.as_mut() else {
            return null_mut();
        };
        match cs.panes.get_mut(&(*wp).id) {
            Some(cp) => &mut **cp as *mut ControlPane,
            None => null_mut(),
        }
    }
}

pub unsafe fn control_add_pane(
    c: *mut Client,
    wp: *mut WindowPane,
) -> Option<NonNull<ControlPane>> {
    unsafe {
        let cs_box = (*c).control_state.as_mut()?;
        let cs = &raw mut **cs_box;
        let id = (*wp).id;

        let cp = (*cs).panes.entry(id).or_insert_with(|| {
            Box::new(ControlPane {
                pane: id,
                offset: (*wp).offset,
                queued: (*wp).offset,
                flags: 0,
                pending_flag: 0,
                blocks: Vec::new(),
            })
        });

        Some(NonNull::new_unchecked(&mut **cp as *mut ControlPane))
    }
}

pub unsafe fn control_discard_pane(c: *mut Client, cp: *mut ControlPane) {
    unsafe {
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return;
        };
        let cs = &raw mut **cs_box;

        for &cb in &(*cp).blocks {
            control_free_block(cs, cb);
        }
        (*cp).blocks.clear();
    }
}

pub unsafe fn control_window_pane(c: *mut Client, pane: u32) -> Option<NonNull<WindowPane>> {
    unsafe {
        if client_get_session(c).is_null() {
            return None;
        }
        let wp = NonNull::new(window_pane_find_by_id(pane))?;

        winlink_find_by_window(
            (*client_get_session(c)).sid(),
            WindowId((*window_pane_window(wp.as_ptr())).id),
        )?;

        Some(wp)
    }
}

pub unsafe fn control_reset_offsets(c: *mut Client) {
    unsafe {
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return;
        };
        let cs = &raw mut **cs_box;

        // Free each pane's queued blocks first, or they stay in all_blocks
        // and control_all_done never becomes true (a hang on exit after
        // toggling no-output, upstream issue 5049).
        let panes: Vec<*mut ControlPane> = (*cs)
            .panes
            .values_mut()
            .map(|cp| &mut **cp as *mut ControlPane)
            .collect();
        for cp in panes {
            control_discard_pane(c, cp);
        }
        (*cs).panes.clear();

        (*cs).pending_list.clear();
        (*cs).pending_count = 0;
    }
}

pub unsafe fn control_pane_offset(
    c: *mut Client,
    wp: *mut WindowPane,
    off: *mut i32,
) -> *mut WindowPaneOffset {
    unsafe {
        let Some(cs_box) = (*c).control_state.as_mut() else {
            *off = 0;
            return null_mut();
        };
        let cs = &raw mut **cs_box;

        if (*c).flags.intersects(ClientFlag::CONTROL_NOOUTPUT) {
            *off = 0;
            return null_mut();
        }

        let cp = control_get_pane(c, wp);
        if cp.is_null() || ((*cp).flags & CONTROL_PANE_PAUSED != 0) {
            *off = 0;
            return null_mut();
        }
        if (*cp).flags & CONTROL_PANE_OFF != 0 {
            *off = 1;
            return null_mut();
        }
        *off = ((*cs).write_output.len() >= CONTROL_BUFFER_LOW as usize) as i32;
        &raw mut (*cp).offset
    }
}

pub unsafe fn control_set_pane_on(c: *mut Client, wp: *mut WindowPane) {
    unsafe {
        let cp = control_get_pane(c, wp);
        if !cp.is_null() && (*cp).flags & CONTROL_PANE_OFF != 0 {
            (*cp).flags &= !CONTROL_PANE_OFF;
            memcpy__(&raw mut (*cp).offset, &raw mut (*wp).offset);
            memcpy__(&raw mut (*cp).queued, &raw mut (*wp).offset);
        }
    }
}

pub unsafe fn control_set_pane_off(c: *mut Client, wp: *mut WindowPane) {
    unsafe {
        let Some(cp) = control_add_pane(c, wp) else {
            return;
        };
        (*cp.as_ptr()).flags |= CONTROL_PANE_OFF;
    }
}

pub unsafe fn control_continue_pane(c: *mut Client, wp: *mut WindowPane) {
    unsafe {
        let cp = control_get_pane(c, wp);
        if !cp.is_null() && ((*cp).flags & CONTROL_PANE_PAUSED) != 0 {
            (*cp).flags &= !CONTROL_PANE_PAUSED;
            memcpy__(&raw mut (*cp).offset, &raw const (*wp).offset);
            memcpy__(&raw mut (*cp).queued, &raw const (*wp).offset);
            control_notify_write!(c, "%continue %{}", (*wp).id);
        }
    }
}

pub unsafe fn control_pause_pane(c: *mut Client, wp: *mut WindowPane) {
    unsafe {
        let Some(cp) = control_add_pane(c, wp) else {
            return;
        };
        let cp = cp.as_ptr();
        if !(*cp).flags & CONTROL_PANE_PAUSED != 0 {
            (*cp).flags |= CONTROL_PANE_PAUSED;
            control_discard_pane(c, cp);
            control_notify_write!(c, "%pause %{}", (*wp).id);
        }
    }
}

pub unsafe fn control_vwrite(c: *mut Client, args: std::fmt::Arguments) {
    unsafe {
        let Some(_cs_box) = (*c).control_state.as_mut() else {
            return;
        };

        // Bytes, as 3.8 writes them: a name need not be UTF-8.
        let data = crate::text_bytes::text_bytes(args);

        log_debug!(
            "{}: {}: writing line: {}",
            "control_vwrite",
            (*c).name,
            String::from_utf8_lossy(&data)
        );

        control_write_bytes(c, &data);
        control_write_bytes(c, b"\n");
    }
}

macro_rules! control_write {
   ($c:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::control::control_write_($c, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use control_write;

/// Writes a %begin, %end or %error line around a command's output. This is
/// the only place guard lines are written, so it keeps the block depth,
/// and when the outermost block ends the notifications held back during
/// it are written after it.
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn control_write_guard(c: *mut Client, guard: &str, t: i64, number: u32, flags: bool) {
    unsafe {
        let Some(cs) = (*c).control_state.as_mut() else {
            return;
        };
        if guard == "begin" {
            cs.guard_depth += 1;
        }
        control_write!(c, "%{} {} {} {}", guard, t, number, flags as i32);

        let Some(cs) = (*c).control_state.as_mut() else {
            return;
        };
        if guard != "begin" && cs.guard_depth > 0 {
            cs.guard_depth -= 1;
            if cs.guard_depth == 0 {
                for line in std::mem::take(&mut cs.deferred) {
                    control_write!(c, "{}", line);
                }
            }
        }
    }
}

macro_rules! control_notify_write {
   ($c:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::control::control_notify_write_($c, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use control_notify_write;

/// Writes a notification line, or holds it back while a command's %begin
/// block is open so it comes after the %end.
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn control_notify_write_(c: *mut Client, args: std::fmt::Arguments) {
    unsafe {
        let Some(cs) = (*c).control_state.as_mut() else {
            return;
        };
        if cs.guard_depth == 0 {
            control_write_(c, args);
            return;
        }
        let line = args.to_string();
        log_debug!(
            "control_notify_write: {}: deferring notification: {}",
            (*c).name,
            line
        );
        cs.deferred.push(line);
    }
}

pub unsafe fn control_write_(c: *mut Client, args: std::fmt::Arguments) {
    unsafe {
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return;
        };
        let cs = &raw mut **cs_box;

        if (*cs).all_blocks.is_empty() {
            control_vwrite(c, args);
            return;
        }

        // Bytes, as 3.8 writes them: a name need not be UTF-8.
        let cb = Box::into_raw(Box::new(ControlBlock {
            size: 0,
            line: crate::text_bytes::text_bytes(args),
            t: get_timer(),
        }));
        (*cs).all_blocks.push(cb);

        log_debug!(
            "{}: {}: storing line: {}",
            "control_write",
            (*c).name,
            String::from_utf8_lossy(&(*cb).line)
        );
        control_arm_write(c);
    }
}

pub unsafe fn control_check_age(
    c: *mut Client,
    wp: *mut WindowPane,
    cp: *mut ControlPane,
) -> i32 {
    let __func__ = "control_check_age";
    unsafe {
        let cb = (*cp).blocks.first().copied().unwrap_or(null_mut());
        if cb.is_null() {
            return 0;
        }
        let t = get_timer();
        if (*cb).t >= t {
            return 0;
        }

        let age = t - (*cb).t;
        log_debug!(
            "{}: {}: %%{} is {} behind",
            __func__,
            (*c).name,
            (*wp).id,
            age as c_ulonglong,
        );

        if (*c).flags.intersects(ClientFlag::CONTROL_PAUSEAFTER) {
            if age < (*c).pause_age as u64 {
                return 0;
            }
            (*cp).flags |= CONTROL_PANE_PAUSED;
            control_discard_pane(c, cp);
            control_notify_write!(c, "%pause %{}", (*wp).id);
        } else {
            if age < CONTROL_MAXIMUM_AGE {
                return 0;
            }
            (*c).exit_message = Some("too far behind".to_string());
            (*c).flags |= ClientFlag::EXIT;
            control_discard(c);
        }
    }

    1
}

pub unsafe fn control_write_output(c: *mut Client, wp: *mut WindowPane) {
    let __func__ = "control_write_output";
    unsafe {
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return;
        };
        let cs = &raw mut **cs_box;
        let cp: *mut ControlPane;
        let mut new_size = 0usize;

        'ignore: {
            if winlink_find_by_window(
                (*client_get_session(c)).sid(),
                WindowId((*window_pane_window(wp)).id),
            )
            .is_none()
            {
                return;
            }

            if (*c).flags.intersects(CONTROL_IGNORE_FLAGS) {
                cp = control_get_pane(c, wp);
                if !cp.is_null() {
                    break 'ignore;
                }
                return;
            }
            let Some(cp_nn) = control_add_pane(c, wp) else {
                return;
            };
            cp = cp_nn.as_ptr();
            if (*cp).flags & (CONTROL_PANE_OFF | CONTROL_PANE_PAUSED) != 0 {
                break 'ignore;
            }
            if control_check_age(c, wp, cp) != 0 {
                return;
            }

            window_pane_get_new_data(wp, &raw mut (*cp).queued, &raw mut new_size);
            if new_size == 0 {
                return;
            }
            window_pane_update_used_data(wp, &raw mut (*cp).queued, new_size);

            let cb = Box::into_raw(Box::new(ControlBlock {
                size: new_size,
                line: Vec::new(),
                t: get_timer(),
            }));
            (*cs).all_blocks.push(cb);

            (*cp).blocks.push(cb);
            log_debug!(
                "{}: {}: new output block of {} for %%{}",
                __func__,
                (*c).name,
                (*cb).size,
                (*wp).id,
            );

            if (*cp).pending_flag == 0 {
                log_debug!(
                    "{}: {}: %%{} now pending",
                    __func__,
                    (*c).name,
                    (*wp).id
                );
                (*cs).pending_list.push(cp);
                (*cp).pending_flag = 1;
                (*cs).pending_count += 1;
            }
            control_arm_write(c);
            return;
        }
        // ignore:
        log_debug!(
            "{}: {}: ignoring pane %%{}",
            __func__,
            (*c).name,
            (*wp).id
        );
        window_pane_update_used_data(wp, &raw mut (*cp).offset, usize::MAX);
        window_pane_update_used_data(wp, &raw mut (*cp).queued, usize::MAX);
    }
}

/// Reports a command line that did not parse, in a guard block.
unsafe fn control_error(item: *mut CmdqItem, error: &ByteText) -> CmdRetval {
    unsafe {
        let c = cmdq_get_client(item);

        cmdq_guard(item, c!("begin"), true);
        control_write!(c, "parse error: {}", error);
        cmdq_guard(item, c!("error"), true);
    }
    CmdRetval::Normal
}

/// Read callback: reads data from the control client fd, parses lines as commands.
unsafe fn control_read_fire(cid: ClientId) {
    let __func__ = "control_read_callback";

    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return;
        };
        let cs = &raw mut **cs_box;

        let n = (*cs).read_input.read_from_fd((*c).fd, 4096);
        if n <= 0 {
            if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock {
                return;
            }
            // EOF or error.
            (*c).flags |= ClientFlag::EXIT;
            return;
        }

        let buffer = &raw mut (*cs).read_input;
        while let Some(line) = evbuffer_readline(buffer) {
            log_debug!("{}: {}: {}", __func__, (*c).name, String::from_utf8_lossy(&line));
            if line.is_empty() {
                (*c).flags |= ClientFlag::EXIT;
                break;
            }

            let state =
                cmdq_new_state(null_mut(), null_mut(), CmdqStateFlags::CMDQ_STATE_CONTROL);
            // A control client may send bytes that are not UTF-8.
            if let Err(error) = cmd_parse_and_append(&line, None, c, Some(&state)) {
                let error = ByteText::from(error.into_bytes());
                // The queue passes the running item.
                cmdq_append(c, cmdq_get_closure("control_error", move |item| control_error(item, &error)));
            }
            drop(state);
        }
    }
}

pub unsafe fn control_all_done(c: *mut Client) -> i32 {
    unsafe {
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return 1;
        };
        let cs = &raw mut **cs_box;

        if !(*cs).all_blocks.is_empty() {
            return 0;
        }
        (*cs).write_output.is_empty() as i32
    }
}

pub unsafe fn control_flush_all_blocks(c: *mut Client) {
    let __func__ = "control_flush_all_blocks";
    unsafe {
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return;
        };
        let cs = &raw mut **cs_box;

        while let Some(&cb) = (*cs).all_blocks.first() {
            if (*cb).size != 0 {
                break;
            }
            log_debug!(
                "{}: {}: flushing line: {}",
                __func__,
                (*c).name,
                String::from_utf8_lossy(&(*cb).line)
            );

            (*cs).write_output.add(&(*cb).line);
            (*cs).write_output.add(b"\n");
            (*cs).all_blocks.remove(0);
            drop(Box::from_raw(cb));
        }
    }
}

pub unsafe fn control_append_data(
    c: *mut Client,
    cp: *mut ControlPane,
    age: u64,
    mut message: *mut Evbuffer,
    wp: *mut WindowPane,
    size: usize,
) -> *mut Evbuffer {
    unsafe {
        if message.is_null() {
            message = evbuffer_new();
            if message.is_null() {
                fatalx("out of memory");
            }
            if (*c).flags.intersects(ClientFlag::CONTROL_PAUSEAFTER) {
                evbuffer_add_printf!(message, "%extended-output %{} {} : ", (*wp).id, age);
            } else {
                evbuffer_add_printf!(message, "%output %{} ", (*wp).id);
            }
        }

        let mut new_size = 0usize;
        let new_data: *mut c_uchar =
            window_pane_get_new_data(wp, &raw mut (*cp).offset, &raw mut new_size).cast();
        if new_size < size {
            fatalx_!("not enough data: {} < {}", new_size, size);
        }
        for i in 0..size {
            if *new_data.add(i) < b' ' || *new_data.add(i) == b'\\' {
                evbuffer_add_printf!(message, "\\{:03o}", *new_data.add(i) as i32);
            } else {
                evbuffer_add_printf!(message, "{}", *new_data.add(i) as char);
            }
        }
        window_pane_update_used_data(wp, &raw mut (*cp).offset, size);
        message
    }
}

pub unsafe fn control_write_data(c: *mut Client, message: *mut Evbuffer) {
    unsafe {
        let Some(cs_box) = (*c).control_state.as_mut() else {
            evbuffer_free(message);
            return;
        };
        let cs = &raw mut **cs_box;

        log_debug!(
            "control_write_data: {}: {}",
            (*c).name,
            String::from_utf8_lossy(std::slice::from_raw_parts(
                EVBUFFER_DATA(message),
                EVBUFFER_LENGTH(message)
            )),
        );

        evbuffer_add(message, c!("\n").cast(), 1);
        let data = std::slice::from_raw_parts(EVBUFFER_DATA(message), EVBUFFER_LENGTH(message));
        (*cs).write_output.add(data);
        control_arm_write(c);
        evbuffer_free(message);
    }
}

pub unsafe fn control_write_pending(c: *mut Client, cp: *mut ControlPane, limit: usize) -> i32 {
    unsafe {
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return 0;
        };
        let cs = &raw mut **cs_box;
        let mut message: *mut Evbuffer = null_mut();
        let mut used = 0;
        let mut size;
        let mut cb;
        let t = get_timer();

        let wp = control_window_pane(c, (*cp).pane);
        if wp.is_none() || (*wp.unwrap().as_ptr()).fd == -1 {
            for &cb in &(*cp).blocks {
                control_free_block(cs, cb);
            }
            (*cp).blocks.clear();
            control_flush_all_blocks(c);
            return 0;
        }

        while used != limit && !(*cp).blocks.is_empty() {
            if control_check_age(c, transmute_ptr(wp), cp) != 0 {
                if !message.is_null() {
                    evbuffer_free(message);
                }
                message = null_mut();
                break;
            }

            cb = (&(*cp).blocks)[0];
            let age = t.saturating_sub((*cb).t);
            log_debug!(
                "{}: {}: output block {} (age {}) for %%{} (used {}/{})",
                "control_write_pending",
                (*c).name,
                (*cb).size,
                age,
                (*cp).pane,
                used,
                limit,
            );

            size = (*cb).size;
            if size > limit - used {
                size = limit - used;
            }
            used += size;

            message = control_append_data(c, cp, age, message, transmute_ptr(wp), size);

            (*cb).size -= size;
            if (*cb).size == 0 {
                (*cp).blocks.remove(0);
                control_free_block(cs, cb);

                let first_all = (*cs).all_blocks.first().copied().unwrap_or(null_mut());
                if !first_all.is_null() && (*first_all).size == 0 {
                    if wp.is_some() && !message.is_null() {
                        control_write_data(c, message);
                        message = null_mut();
                    }
                    control_flush_all_blocks(c);
                }
            }
        }
        if !message.is_null() {
            control_write_data(c, message);
        }
        !(*cp).blocks.is_empty() as i32
    }
}

/// Write callback: drains `write_output` to the control client fd,
/// then flushes pending pane output blocks if there's room.
unsafe fn control_write_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return;
        };
        let cs = &raw mut **cs_box;

        // Drain buffered data to the fd.
        if !(*cs).write_output.is_empty() {
            let write_fd = if (*c).flags.intersects(ClientFlag::CONTROLCONTROL) {
                (*c).fd
            } else {
                (*c).out_fd
            };
            let n = (*cs).write_output.write_to_fd(write_fd);
            if n < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock {
                    return;
                }
                // Write error, so exit.
                (*c).flags |= ClientFlag::EXIT;
                return;
            }
        }

        control_flush_all_blocks(c);

        while (*cs).write_output.len() < CONTROL_BUFFER_HIGH as usize {
            if (*cs).pending_count == 0 {
                break;
            }
            let space = CONTROL_BUFFER_HIGH as usize - (*cs).write_output.len();
            log_debug!(
                "{}: {}: {} bytes available, {} panes",
                "control_write_callback",
                (*c).name,
                space,
                (*cs).pending_count,
            );

            let mut limit: usize = space / (*cs).pending_count as usize / 3;
            if limit < CONTROL_WRITE_MINIMUM as usize {
                limit = CONTROL_WRITE_MINIMUM as usize;
            }

            let pending = &mut (*cs).pending_list;
            let mut i = 0;
            while i < pending.len() {
                if (*cs).write_output.len() >= CONTROL_BUFFER_HIGH as usize {
                    break;
                }
                let cp = pending[i];
                if control_write_pending(c, cp, limit) != 0 {
                    i += 1;
                    continue;
                }
                pending.remove(i);
                (*cp).pending_flag = 0;
                (*cs).pending_count -= 1;
            }
        }
        if (*cs).write_output.is_empty() {
            (*cs).write_io = None; // deregisters from calloop
        }
    }
}

pub unsafe fn control_start(c: *mut Client) {
    unsafe {
        if (*c).flags.intersects(ClientFlag::CONTROLCONTROL) {
            libc::close((*c).out_fd);
            (*c).out_fd = -1;
        } else {
            setblocking((*c).out_fd, 0);
        }
        setblocking((*c).fd, 0);

        (*c).control_state = Some(Box::new(ControlState {
            panes: BTreeMap::new(),
            pending_list: Vec::new(),
            pending_count: 0,
            all_blocks: Vec::new(),
            read_input: tmux_event::Evbuffer::new(),
            read_io: None,
            write_output: tmux_event::Evbuffer::new(),
            write_io: None,
            subs: crate::monitor::MonitorSet::new(),
            subs_timer: None,
            guard_depth: 0,
            deferred: Vec::new(),
        }));

        // Read IoHandle is armed later in control_ready(), after the client
        // is fully set up and config is loaded.
        // Write IoHandle is armed on demand (control_arm_write).

        if (*c).flags.intersects(ClientFlag::CONTROLCONTROL) {
            control_write_bytes(c, b"\x1bP1000p");
        }
    }
}

pub unsafe fn control_ready(c: *mut Client) {
    unsafe {
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return;
        };
        let cs = &raw mut **cs_box;
        // Re-arm the read IoHandle if it was dropped by control_discard.
        if (*cs).read_io.is_none() {
            let cid = (*c).id;
            (*cs).read_io = io_register(
                (*c).fd,
                EV_READ,
                Box::new(move |_fd, _events| control_read_fire(cid)),
            );
        }
    }
}

/// Discard all queued output blocks of a control client and stop writing
/// to it. Used when the client takes too long to exit.
pub unsafe fn control_discard_all(c: *mut Client) {
    unsafe {
        control_discard(c);
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return;
        };
        let cs = &raw mut **cs_box;
        for cb in (*cs).all_blocks.clone() {
            control_free_block(cs, cb);
        }
        for cp in (*cs).panes.values_mut() {
            cp.blocks.clear();
        }
        // Stop writing. What is left in the buffer is freed with the client.
        (*cs).write_io = None;
    }
}

pub unsafe fn control_discard(c: *mut Client) {
    unsafe {
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return;
        };
        let cs = &raw mut **cs_box;
        for cp in (*cs).panes.values_mut() {
            control_discard_pane(c, &mut **cp as *mut ControlPane);
        }
        // Drop the read IoHandle to stop reading.
        (*cs).read_io = None;
    }
}

pub unsafe fn control_stop(c: *mut Client) {
    unsafe {
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return;
        };
        let cs: *mut ControlState = &mut **cs_box;
        // Drop IoHandles (deregisters from calloop).
        (*cs).read_io = None;
        (*cs).write_io = None;

        (*cs).subs = crate::monitor::MonitorSet::new();
        (*cs).subs_timer = None;

        for &cb in &(*cs).all_blocks {
            drop(Box::from_raw(cb));
        }
        (*cs).all_blocks.clear();
        control_reset_offsets(c);

        // Box drop handles all field cleanup (Vec, BTreeMap, Evbuffer, IoHandle, TimerHandle)
        (*c).control_state = None;
    }
}

/// Writes %subscription-changed for a monitor change, as C's
/// `control_sub_change`.
///
/// # Safety
/// `c` and `s` must be valid, and a pane or window in the change still
/// exist (it was just checked).
unsafe fn control_sub_change(
    c: *mut Client,
    s: *mut Session,
    change: &crate::monitor::MonitorChange,
) {
    use crate::monitor::MonitorKey;
    unsafe {
        let name = &change.name;
        let value = &change.value;
        match change.key {
            MonitorKey::Pane { pane, index } => {
                let wp = window_pane_find_by_id(pane);
                if wp.is_null() {
                    return;
                }
                let w = window_pane_window(wp);
                control_notify_write!(
                    c,
                    "%subscription-changed {} ${} @{} {} %{} : {}",
                    name,
                    (*s).id,
                    (*w).id,
                    index,
                    pane,
                    value,
                );
            }
            MonitorKey::Window { window, index } => {
                control_notify_write!(
                    c,
                    "%subscription-changed {} ${} @{} {} - : {}",
                    name,
                    (*s).id,
                    window,
                    index,
                    value,
                );
            }
            MonitorKey::Session => {
                control_notify_write!(
                    c,
                    "%subscription-changed {} ${} - - - : {}",
                    name,
                    (*s).id,
                    value,
                );
            }
        }
    }
}

/// The subscription timer: checks every subscription of a control client
/// and re-arms.
///
/// # Safety
/// The client registry must hold valid clients.
unsafe fn control_check_subs_timer_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return;
        };
        let cs = &raw mut **cs_box;

        log_debug!("{}: timer fired", "control_check_subs_timer");
        (*cs).subs_timer = timer_add(
            Duration::from_secs(1),
            Box::new(move || control_check_subs_timer_fire(cid)),
        );

        // No session, no check. The client may have lost its session
        // before it exits.
        let s = client_get_session(c);
        if s.is_null() {
            return;
        }

        let items = crate::monitor::monitor_items(&(*cs).subs);
        let observed = crate::monitor::monitor_observe(&items, c, s);
        let changes = (*cs).subs.check(observed, crate::monitor::monitor_now());
        for change in &changes {
            control_sub_change(c, s, change);
        }
    }
}

/// Adds or replaces a subscription. Its first value is reported too.
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn control_add_sub(
    c: *mut Client,
    name: &str,
    target: crate::monitor::MonitorTarget,
    format: &str,
) {
    unsafe {
        let Some(cs) = (*c).control_state.as_mut() else {
            return;
        };
        let flags = crate::monitor::MonitorFlags {
            initial: true,
            only_true: false,
        };
        cs.subs.add(name, target, format, flags);
        if cs.subs_timer.is_none() {
            let cid = (*c).id;
            cs.subs_timer = timer_add(
                Duration::from_secs(1),
                Box::new(move || control_check_subs_timer_fire(cid)),
            );
        }
    }
}

/// Removes a subscription, and stops the timer when none are left.
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn control_remove_sub(c: *mut Client, name: &str) {
    unsafe {
        let Some(cs) = (*c).control_state.as_mut() else {
            return;
        };
        cs.subs.remove(name);
        if cs.subs.is_empty() {
            cs.subs_timer = None;
        }
    }
}
