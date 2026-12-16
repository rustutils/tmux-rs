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
use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::ptr::{NonNull, null_mut};
use std::rc::Rc;
use std::time::Duration;

use tmux_event::{
    EV_READ, EV_WRITE, EVBUFFER_DATA, EVBUFFER_LENGTH, Evbuffer, IoHandle, TimerHandle,
    evbuffer_add, evbuffer_add_printf, evbuffer_free, evbuffer_new, evbuffer_readline, io_register,
    timer_add,
};
use tmux_log::fatalx;

use crate::function_name;
use crate::cmd::cmd_queue::{
    CmdqItem, cmdq_append, cmdq_get_client, cmdq_get_closure, cmdq_guard, cmdq_new_state,
};
use crate::cmd_parse::cmd_parse_and_append;
use crate::server_client::{client_from_id, client_get_session};
use crate::text_bytes::ByteText;
use crate::tmux::{get_timer, setblocking};
use crate::window::{
    window_pane_find_by_id,
    window_pane_window, winlink_find_by_window,
};
use crate::{
    CLIENT_UNATTACHEDFLAGS, Client, ClientFlag, ClientId, CmdRetval, CmdqStateFlags, Session,
    WindowId, WindowPane, WindowPaneOffset, c, libc,
};

/// A queued line or block of pane output. A block of pane output is in
/// both its pane's `blocks` and the client's `all_blocks`, as in C, so it
/// is shared; it is freed when the last of the two lets go of it.
pub struct ControlBlock {
    /// Pane output bytes still to write; 0 for a line.
    pub size: Cell<usize>,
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

    pub blocks: VecDeque<Rc<ControlBlock>>,
}
pub type ControlPanes = BTreeMap<u32, ControlPane>;

pub struct ControlState {
    pub panes: ControlPanes,

    /// Ids of the panes with output blocks waiting, in the order they
    /// became pending. A pane is pending while its id is here.
    pub pending_list: Vec<u32>,

    pub all_blocks: VecDeque<Rc<ControlBlock>>,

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

/// The control state of a client, if it is in control mode.
///
/// # Safety
/// `c` must be a valid client, and the reference not outlive its state.
unsafe fn control_state<'a>(c: *mut Client) -> Option<&'a mut ControlState> {
    unsafe { (*c).control_state.as_deref_mut() }
}

/// Takes a block out of the client-wide list. It is freed once its pane
/// lets go of it too.
pub fn control_free_block(all_blocks: &mut VecDeque<Rc<ControlBlock>>, cb: &Rc<ControlBlock>) {
    all_blocks.retain(|b| !Rc::ptr_eq(b, cb));
}

pub fn control_get_pane(cs: &mut ControlState, pane: u32) -> Option<&mut ControlPane> {
    cs.panes.get_mut(&pane)
}

pub fn control_add_pane<'a>(cs: &'a mut ControlState, wp: &WindowPane) -> &'a mut ControlPane {
    cs.panes.entry(wp.id).or_insert_with(|| ControlPane {
        pane: wp.id,
        offset: wp.offset,
        queued: wp.offset,
        flags: 0,
        blocks: VecDeque::new(),
    })
}

pub fn control_discard_pane(cs: &mut ControlState, pane: u32) {
    let Some(cp) = cs.panes.get_mut(&pane) else {
        return;
    };
    for cb in cp.blocks.drain(..) {
        control_free_block(&mut cs.all_blocks, &cb);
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
        let Some(cs) = control_state(c) else {
            return;
        };

        // Free each pane's queued blocks first, or they stay in all_blocks
        // and control_all_done never becomes true (a hang on exit after
        // toggling no-output, upstream issue 5049).
        let panes: Vec<u32> = cs.panes.keys().copied().collect();
        for pane in panes {
            control_discard_pane(cs, pane);
        }
        cs.panes.clear();

        cs.pending_list.clear();
    }
}

/// A control client's offset into a pane's output, as C's
/// `control_pane_offset` gives it with its `off` out-parameter.
#[derive(Clone, Copy)]
pub enum ControlPaneOffset {
    /// The client keeps no offset for the pane (no output wanted, a pane it
    /// has not seen, or a paused one), and does not stop it being read
    /// (`NULL` with `off` 0).
    None,
    /// The pane's output is off for the client (`NULL` with `off` 1).
    Off,
    /// The client's offset; `full` is set when its output buffer is at or
    /// past the low watermark, so it cannot take more yet (`off`).
    Ready { offset: WindowPaneOffset, full: bool },
}

pub unsafe fn control_pane_offset(c: *mut Client, wp: *mut WindowPane) -> ControlPaneOffset {
    unsafe {
        if (*c).flags.intersects(ClientFlag::CONTROL_NOOUTPUT) {
            return ControlPaneOffset::None;
        }
        let Some(cs) = control_state(c) else {
            return ControlPaneOffset::None;
        };
        let full = cs.write_output.len() >= CONTROL_BUFFER_LOW as usize;

        let Some(cp) = control_get_pane(cs, (*wp).id) else {
            return ControlPaneOffset::None;
        };
        if cp.flags & CONTROL_PANE_PAUSED != 0 {
            return ControlPaneOffset::None;
        }
        if cp.flags & CONTROL_PANE_OFF != 0 {
            return ControlPaneOffset::Off;
        }
        ControlPaneOffset::Ready { offset: cp.offset, full }
    }
}

/// Moves a control client's offset into a pane back by `base` when the
/// pane's base offset wraps. As in C, only an offset given with room in
/// the output buffer is moved.
pub unsafe fn control_rebase_pane_offset(c: *mut Client, wp: *mut WindowPane, base: usize) {
    unsafe {
        if let ControlPaneOffset::Ready { full: false, .. } = control_pane_offset(c, wp)
            && let Some(cs) = control_state(c)
            && let Some(cp) = control_get_pane(cs, (*wp).id)
        {
            cp.offset.used -= base;
        }
    }
}

pub unsafe fn control_set_pane_on(c: *mut Client, wp: *mut WindowPane) {
    unsafe {
        let Some(cs) = control_state(c) else {
            return;
        };
        if let Some(cp) = control_get_pane(cs, (*wp).id)
            && cp.flags & CONTROL_PANE_OFF != 0
        {
            cp.flags &= !CONTROL_PANE_OFF;
            cp.offset = (*wp).offset;
            cp.queued = (*wp).offset;
        }
    }
}

pub unsafe fn control_set_pane_off(c: *mut Client, wp: *mut WindowPane) {
    unsafe {
        let Some(cs) = control_state(c) else {
            return;
        };
        control_add_pane(cs, &*wp).flags |= CONTROL_PANE_OFF;
    }
}

pub unsafe fn control_continue_pane(c: *mut Client, wp: *mut WindowPane) {
    unsafe {
        let Some(cs) = control_state(c) else {
            return;
        };
        if let Some(cp) = control_get_pane(cs, (*wp).id)
            && cp.flags & CONTROL_PANE_PAUSED != 0
        {
            cp.flags &= !CONTROL_PANE_PAUSED;
            cp.offset = (*wp).offset;
            cp.queued = (*wp).offset;
            control_notify_write!(c, "%continue %{}", (*wp).id);
        }
    }
}

pub unsafe fn control_pause_pane(c: *mut Client, wp: *mut WindowPane) {
    unsafe {
        let Some(cs) = control_state(c) else {
            return;
        };
        let cp = control_add_pane(cs, &*wp);
        if !cp.flags & CONTROL_PANE_PAUSED != 0 {
            cp.flags |= CONTROL_PANE_PAUSED;
            control_discard_pane(cs, (*wp).id);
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
        crate::control::control_write_fmt($c, format_args!($fmt $(, $args)*))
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
        crate::control::control_notify_write_fmt($c, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use control_notify_write;

/// Writes a notification line, or holds it back while a command's %begin
/// block is open so it comes after the %end.
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn control_notify_write_fmt(c: *mut Client, args: std::fmt::Arguments) {
    unsafe {
        let Some(cs) = (*c).control_state.as_mut() else {
            return;
        };
        if cs.guard_depth == 0 {
            control_write_fmt(c, args);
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

pub unsafe fn control_write_fmt(c: *mut Client, args: std::fmt::Arguments) {
    unsafe {
        let Some(cs) = control_state(c) else {
            return;
        };

        if cs.all_blocks.is_empty() {
            control_vwrite(c, args);
            return;
        }

        // Bytes, as 3.8 writes them: a name need not be UTF-8.
        let cb = Rc::new(ControlBlock {
            size: Cell::new(0),
            line: crate::text_bytes::text_bytes(args),
            t: get_timer(),
        });
        log_debug!(
            "{}: {}: storing line: {}",
            "control_write",
            (*c).name,
            String::from_utf8_lossy(&cb.line)
        );
        cs.all_blocks.push_back(cb);

        control_arm_write(c);
    }
}

pub unsafe fn control_check_age(c: *mut Client, wp: *mut WindowPane, pane: u32) -> i32 {
    unsafe {
        let Some(cs) = control_state(c) else {
            return 0;
        };
        let Some(cb) = control_get_pane(cs, pane).and_then(|cp| cp.blocks.front()) else {
            return 0;
        };
        let t = get_timer();
        if cb.t >= t {
            return 0;
        }

        let age = t - cb.t;
        log_debug!(
            "{}: {}: %%{} is {} behind",
            function_name!(),
            (*c).name,
            (*wp).id,
            age,
        );

        if (*c).flags.intersects(ClientFlag::CONTROL_PAUSEAFTER) {
            if age < (*c).pause_age as u64 {
                return 0;
            }
            if let Some(cp) = control_get_pane(cs, pane) {
                cp.flags |= CONTROL_PANE_PAUSED;
            }
            control_discard_pane(cs, pane);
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
    unsafe {
        let Some(cs) = control_state(c) else {
            return;
        };
        let pane = (*wp).id;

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
                if control_get_pane(cs, pane).is_some() {
                    break 'ignore;
                }
                return;
            }
            let cp = control_add_pane(cs, &*wp);
            if cp.flags & (CONTROL_PANE_OFF | CONTROL_PANE_PAUSED) != 0 {
                break 'ignore;
            }
            if control_check_age(c, wp, pane) != 0 {
                return;
            }

            let Some(cs) = control_state(c) else {
                return;
            };
            let Some(cp) = control_get_pane(cs, pane) else {
                return;
            };
            let new_size = (*wp).new_data(cp.queued).len();
            if new_size == 0 {
                return;
            }
            cp.queued = (*wp).used_data(cp.queued, new_size);

            let cb = Rc::new(ControlBlock {
                size: Cell::new(new_size),
                line: Vec::new(),
                t: get_timer(),
            });
            cp.blocks.push_back(Rc::clone(&cb));
            cs.all_blocks.push_back(cb);
            log_debug!(
                "{}: {}: new output block of {} for %%{}",
                function_name!(),
                (*c).name,
                new_size,
                (*wp).id,
            );

            if !cs.pending_list.contains(&pane) {
                log_debug!(
                    "{}: {}: %%{} now pending",
                    function_name!(),
                    (*c).name,
                    (*wp).id
                );
                cs.pending_list.push(pane);
            }
            control_arm_write(c);
            return;
        }
        // ignore:
        log_debug!(
            "{}: {}: ignoring pane %%{}",
            function_name!(),
            (*c).name,
            (*wp).id
        );
        let Some(cs) = control_state(c) else {
            return;
        };
        if let Some(cp) = control_get_pane(cs, pane) {
            cp.offset = (*wp).used_data(cp.offset, usize::MAX);
            cp.queued = (*wp).used_data(cp.queued, usize::MAX);
        }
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
            log_debug!("{}: {}: {}", function_name!(), (*c).name, String::from_utf8_lossy(&line));
            if line.is_empty() {
                (*c).flags |= ClientFlag::EXIT;
                break;
            }

            let state =
                cmdq_new_state(null_mut(), None, CmdqStateFlags::CMDQ_STATE_CONTROL);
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
        let Some(cs) = control_state(c) else {
            return 1;
        };

        if !cs.all_blocks.is_empty() {
            return 0;
        }
        cs.write_output.is_empty() as i32
    }
}

pub unsafe fn control_flush_all_blocks(c: *mut Client) {
    unsafe {
        let Some(cs) = control_state(c) else {
            return;
        };

        while let Some(cb) = cs.all_blocks.front() {
            if cb.size.get() != 0 {
                break;
            }
            log_debug!(
                "{}: {}: flushing line: {}",
                function_name!(),
                (*c).name,
                String::from_utf8_lossy(&cb.line)
            );

            cs.write_output.add(&cb.line);
            cs.write_output.add(b"\n");
            cs.all_blocks.pop_front();
        }
    }
}

pub unsafe fn control_append_data(
    c: *mut Client,
    offset: &mut WindowPaneOffset,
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

        let new_data = (*wp).new_data(*offset);
        if new_data.len() < size {
            fatalx_!("not enough data: {} < {}", new_data.len(), size);
        }
        for &ch in &new_data[..size] {
            if ch < b' ' || ch == b'\\' {
                evbuffer_add_printf!(message, "\\{:03o}", ch as i32);
            } else {
                evbuffer_add_printf!(message, "{}", ch as char);
            }
        }
        *offset = (*wp).used_data(*offset, size);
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

pub unsafe fn control_write_pending(c: *mut Client, pane: u32, limit: usize) -> i32 {
    unsafe {
        let mut message: *mut Evbuffer = null_mut();
        let mut used = 0;
        let t = get_timer();

        let wp = match control_window_pane(c, pane) {
            Some(wp) if (*wp.as_ptr()).fd != -1 => wp.as_ptr(),
            _ => {
                if let Some(cs) = control_state(c) {
                    control_discard_pane(cs, pane);
                }
                control_flush_all_blocks(c);
                return 0;
            }
        };

        while used != limit
            && control_state(c)
                .and_then(|cs| control_get_pane(cs, pane))
                .is_some_and(|cp| !cp.blocks.is_empty())
        {
            if control_check_age(c, wp, pane) != 0 {
                if !message.is_null() {
                    evbuffer_free(message);
                }
                message = null_mut();
                break;
            }

            let Some(cs) = control_state(c) else {
                break;
            };
            let Some(cp) = cs.panes.get_mut(&pane) else {
                break;
            };
            let Some(cb) = cp.blocks.front().cloned() else {
                break;
            };
            let age = t.saturating_sub(cb.t);
            log_debug!(
                "{}: {}: output block {} (age {}) for %%{} (used {}/{})",
                "control_write_pending",
                (*c).name,
                cb.size.get(),
                age,
                cp.pane,
                used,
                limit,
            );

            let size = cb.size.get().min(limit - used);
            used += size;

            message = control_append_data(c, &mut cp.offset, age, message, wp, size);

            cb.size.set(cb.size.get() - size);
            if cb.size.get() == 0 {
                cp.blocks.pop_front();
                control_free_block(&mut cs.all_blocks, &cb);

                if cs.all_blocks.front().is_some_and(|first| first.size.get() == 0) {
                    if !message.is_null() {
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
        control_state(c)
            .and_then(|cs| control_get_pane(cs, pane))
            .is_some_and(|cp| !cp.blocks.is_empty()) as i32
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
            let pending_count = (*cs).pending_list.len();
            if pending_count == 0 {
                break;
            }
            let space = CONTROL_BUFFER_HIGH as usize - (*cs).write_output.len();
            log_debug!(
                "{}: {}: {} bytes available, {} panes",
                "control_write_callback",
                (*c).name,
                space,
                pending_count,
            );

            let mut limit: usize = space / pending_count / 3;
            if limit < CONTROL_WRITE_MINIMUM as usize {
                limit = CONTROL_WRITE_MINIMUM as usize;
            }

            let mut i = 0;
            while let Some(pane) = control_state(c).and_then(|cs| cs.pending_list.get(i).copied()) {
                if (*cs).write_output.len() >= CONTROL_BUFFER_HIGH as usize {
                    break;
                }
                if control_write_pending(c, pane, limit) != 0 {
                    i += 1;
                    continue;
                }
                (*cs).pending_list.remove(i);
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
            all_blocks: VecDeque::new(),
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
        cs_box.all_blocks.clear();
        for cp in cs_box.panes.values_mut() {
            cp.blocks.clear();
        }
        // Stop writing. What is left in the buffer is freed with the client.
        cs_box.write_io = None;
    }
}

pub unsafe fn control_discard(c: *mut Client) {
    unsafe {
        let Some(cs_box) = (*c).control_state.as_mut() else {
            return;
        };
        let panes: Vec<u32> = cs_box.panes.keys().copied().collect();
        for pane in panes {
            control_discard_pane(cs_box, pane);
        }
        // Drop the read IoHandle to stop reading.
        cs_box.read_io = None;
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

        // As C: the panes first, then the lines left in all_blocks.
        control_reset_offsets(c);
        (*cs).all_blocks.clear();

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
