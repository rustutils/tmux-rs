// Copyright (c) 2013 Nicholas Marriott <nicholas.marriott@gmail.com>
// Copyright (c) 2013 Thiago de Arruda <tpadilha84@gmail.com>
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
//! wait-for: wait on a named channel or for an event.
//!
//! Channels: `wait-for name` blocks the client's command until another
//! client runs `wait-for -S name`, `-L` and `-U` lock and unlock a channel.
//!
//! Events (tmux 3.8): `wait-for -E name` blocks until an event called
//! `name` fires (a hook name or an `@` name from set-hook -E). `-F` waits
//! until the format, expanded with the event's payload, is true, and `-v`
//! prints each event's payload as it arrives. Each waiting command is an
//! event sink.
//!
//! For both, `-l` lists the clients waiting on a name and `-w client`
//! wakes one of them.
use std::cell::RefCell;
use std::ffi::CStr;

use crate::events::{Payload, Sink, SinkId, events_add_sink, events_remove_sink};
use crate::global::with_wait_channels;
use crate::wait_channel::{WaitChannels, WaitOutcome};
use crate::*;

pub static CMD_WAIT_FOR_ENTRY: cmd_entry = cmd_entry {
    name: "wait-for",
    alias: Some("wait"),

    args: args_parse::new("EF:LSUlvw:", 1, 1, None),
    usage: "[-ELSUlv] [-F format] [-w waiter] name",

    flags: cmd_flag::empty(),
    exec: CmdExec::Old(cmd_wait_for_exec),
    source: cmd_entry_flag::zeroed(),
    target: cmd_entry_flag::zeroed(),
};

/// A command waiting for an event.
struct WaitEvent {
    /// Identifies it to its sink.
    id: u32,
    /// The waiting item.
    item: ItemId,
    /// The client the item came from, which a waiting command always has.
    client: ClientId,
    sink: SinkId,
    name: String,
    filter: Option<String>,
    verbose: bool,
}

thread_local! {
    /// Commands waiting for events, oldest first, and the last id used.
    /// Borrowed only to look up or change the list, never across a call
    /// out.
    static WAIT_EVENTS: RefCell<(Vec<WaitEvent>, u32)> = const { RefCell::new((Vec::new(), 0)) };
}

/// Takes the event waiters matching `f` out of the list.
fn wait_events_take(f: impl Fn(&WaitEvent) -> bool) -> Vec<WaitEvent> {
    WAIT_EVENTS.with_borrow_mut(|(list, _)| {
        let (taken, kept) = std::mem::take(list).into_iter().partition(|w| f(w));
        *list = kept;
        taken
    })
}

/// The name of a waiting command's client, or "" when it is gone.
///
/// # Safety
/// The client's name must be a valid string, as for every client in the
/// registry.
unsafe fn cmd_wait_for_client_name(client: ClientId) -> String {
    unsafe {
        match client_from_id(client) {
            Some(c) => cstr_to_string_lossy((*c).name),
            None => String::new(),
        }
    }
}

/// Lets a command that waited for an event run on, and removes its sink.
fn cmd_wait_for_event_done(wei: WaitEvent) {
    cmdq_continue(wei.item);
    events_remove_sink(wei.sink);
}

/// The wait-for sink: an event a command waits for has fired. Prints the
/// payload for -v, and lets the command run on unless the -F filter is
/// false.
///
/// # Safety
/// The waiting command must be valid, and the payload's entities valid or
/// gone from their registries.
pub unsafe fn cmd_wait_for_event(id: u32, payload: &Payload) {
    unsafe {
        let Some((item, filter, verbose)) = WAIT_EVENTS.with_borrow(|(list, _)| {
            list.iter()
                .find(|w| w.id == id)
                .map(|w| (w.item, w.filter.clone(), w.verbose))
        }) else {
            return;
        };
        let item = waiter_item(Some(item));
        if item.is_null() {
            return;
        }

        if verbose {
            for line in payload.lines() {
                cmdq_print!(item, "{}", line);
            }
        }

        if let Some(filter) = filter {
            let ft = format_create(cmdq_get_client(item), item, FORMAT_NONE, format_flags::FORMAT_NOJOBS);
            for (key, value) in payload.formats("") {
                format_add!(ft, &key, "{}", value);
            }
            let filter = CString::new(filter).unwrap_or_default();
            let expanded = format_expand(ft, filter.as_ptr().cast());
            let flag = format_true(expanded);
            free_(expanded);
            format_free(ft);
            if !flag {
                return;
            }
        }

        for wei in wait_events_take(|w| w.id == id) {
            cmd_wait_for_event_done(wei);
        }
    }
}

/// wait-for -E: waits for an event, or lists (-l) or wakes (-w) waiters.
///
/// # Safety
/// `item` and `args` must be valid.
unsafe fn cmd_wait_for_event_exec(item: *mut cmdq_item, name: &str, args: *mut args) -> cmd_retval {
    unsafe {
        if !hooks_valid_event_name(name) {
            cmdq_error!(item, "invalid event: {}", name);
            return cmd_retval::CMD_RETURN_ERROR;
        }
        if args_has(args, 'l') {
            let clients: Vec<ClientId> = WAIT_EVENTS.with_borrow(|(list, _)| {
                list.iter().filter(|w| w.name == name).map(|w| w.client).collect()
            });
            for client in clients {
                cmdq_print!(item, "{}", cmd_wait_for_client_name(client));
            }
            return cmd_retval::CMD_RETURN_NORMAL;
        }
        if args_has(args, 'w') {
            let client_name = cstr_to_string_lossy(args_get(args, b'w'));
            let candidates: Vec<(u32, ClientId)> = WAIT_EVENTS.with_borrow(|(list, _)| {
                list.iter().filter(|w| w.name == name).map(|w| (w.id, w.client)).collect()
            });
            for (id, client) in candidates {
                if cmd_wait_for_client_name(client) == client_name {
                    for wei in wait_events_take(|w| w.id == id) {
                        cmd_wait_for_event_done(wei);
                    }
                    return cmd_retval::CMD_RETURN_NORMAL;
                }
            }
            cmdq_error!(item, "waiter {} not found", client_name);
            return cmd_retval::CMD_RETURN_ERROR;
        }

        let c = cmdq_get_client(item);
        if c.is_null() {
            cmdq_error!(item, "not able to wait");
            return cmd_retval::CMD_RETURN_ERROR;
        }

        let filter = args_get(args, b'F');
        let filter = (!filter.is_null()).then(|| cstr_to_string_lossy(filter));
        let id = WAIT_EVENTS.with_borrow_mut(|(_, last)| {
            *last += 1;
            *last
        });
        let sink = events_add_sink(name, Sink::WaitFor(id));
        WAIT_EVENTS.with_borrow_mut(|(list, _)| {
            list.push(WaitEvent {
                id,
                item: (*item).id,
                client: (*c).id,
                sink,
                name: name.to_string(),
                filter,
                verbose: args_has(args, 'v'),
            });
        });
        cmd_retval::CMD_RETURN_WAIT
    }
}

/// A command waiting on a channel: its queue item and the client it came
/// from, which a waiting command always has.
#[derive(Clone, Copy, Debug)]
pub struct Waiter {
    item: ItemId,
    client: ClientId,
}

/// Lets the waiters run on.
fn cmd_wait_for_continue(waiters: Vec<Waiter>) {
    for w in waiters {
        cmdq_continue(w.item);
    }
}

pub unsafe fn cmd_wait_for_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    unsafe {
        let args = cmd_get_args(self_);
        let name_ptr = args_string(args, 0);

        if args_has(args, 'E') {
            return cmd_wait_for_event_exec(item, &cstr_to_string_lossy(name_ptr), args);
        }

        let name = CStr::from_ptr(name_ptr.cast()).to_bytes();
        if args_has(args, 'l') {
            return cmd_wait_for_list(item, name);
        }
        if args_has(args, 'w') {
            return cmd_wait_for_wake(args, name);
        }
        if args_has(args, 'S') {
            let woken = with_wait_channels(|w| w.signal(name));
            log_debug!(
                "signal wait channel {}, {} waiters",
                String::from_utf8_lossy(name),
                woken.len()
            );
            cmd_wait_for_continue(woken);
            return cmd_retval::CMD_RETURN_NORMAL;
        }
        // As C, -L wins over -U.
        let lock = args_has(args, 'L');
        if !lock && args_has(args, 'U') {
            return match with_wait_channels(|w| w.unlock(name)) {
                Err(e) => {
                    cmdq_error!(item, "{e}");
                    cmd_retval::CMD_RETURN_ERROR
                }
                Ok(next) => {
                    cmd_wait_for_continue(next.into_iter().collect());
                    cmd_retval::CMD_RETURN_NORMAL
                }
            };
        }

        let c = cmdq_get_client(item);
        if c.is_null() {
            if lock {
                cmdq_error!(item, "not able to lock");
            } else {
                cmdq_error!(item, "not able to wait");
            }
            return cmd_retval::CMD_RETURN_ERROR;
        }
        let waiter = Waiter {
            item: (*item).id,
            client: (*c).id,
        };
        let outcome = if lock {
            with_wait_channels(|w| w.lock(name, waiter))
        } else {
            with_wait_channels(|w| w.wait(name, waiter))
        };
        match outcome {
            WaitOutcome::Done => cmd_retval::CMD_RETURN_NORMAL,
            WaitOutcome::Wait => cmd_retval::CMD_RETURN_WAIT,
        }
    }
}

/// wait-for -l: the clients waiting on or locking a channel.
///
/// # Safety
/// `item` must be valid.
unsafe fn cmd_wait_for_list(item: *mut cmdq_item, name: &[u8]) -> cmd_retval {
    unsafe {
        for w in with_wait_channels(|ch| ch.list(name)) {
            cmdq_print!(item, "{}", cmd_wait_for_client_name(w.client));
        }
        cmd_retval::CMD_RETURN_NORMAL
    }
}

/// wait-for -w: lets the named client's command on a channel run on.
///
/// # Safety
/// `args` must be valid.
unsafe fn cmd_wait_for_wake(args: *mut args, name: &[u8]) -> cmd_retval {
    unsafe {
        let client_name = cstr_to_string_lossy(args_get(args, b'w'));
        let Some(client) = clients_iter().find(|&c| cstr_to_string_lossy((*c).name) == client_name)
        else {
            return cmd_retval::CMD_RETURN_NORMAL;
        };
        let id = (*client).id;
        let woken = with_wait_channels(|w| w.wake(name, |x| x.client == id));
        cmd_wait_for_continue(woken.into_iter().collect());
        cmd_retval::CMD_RETURN_NORMAL
    }
}

/// Release the items of a client that has gone away from every channel
/// they wait on, so the client and its queue can be freed. The items are
/// continued and then fail when they run, since their client is dead.
pub unsafe fn cmd_wait_for_client_lost(c: *mut client) {
    unsafe {
        let id = (*c).id;
        for wei in wait_events_take(|w| w.client == id) {
            cmd_wait_for_event_done(wei);
        }
        let woken = with_wait_channels(|w| w.client_lost(|x| x.client == id));
        cmd_wait_for_continue(woken);
    }
}

/// Lets every waiting command run on and frees every lock (server exit).
pub fn cmd_wait_for_flush() {
    for wei in wait_events_take(|_| true) {
        cmd_wait_for_event_done(wei);
    }
    let woken = with_wait_channels(WaitChannels::flush);
    cmd_wait_for_continue(woken);
}
