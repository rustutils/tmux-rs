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
//! The adapter of the wait channels and event waiters (store.rs): starts
//! a wait-for command's wait, delivers events to commands that wait for
//! them, and lets waiters go when their client is lost or the server
//! exits. wait-for itself (`cmd_wait_for.rs`) reaches the stores through
//! its context, run.rs starts its waits here.

mod store;

pub use self::store::{EventWaiter, EventWaiters, NotLocked, WaitChannels, WaitOutcome, Waiter};

use crate::events::{Payload, Sink, events_add_sink, events_remove_sink};
use crate::global::{with_event_waiters, with_wait_channels};
use crate::*;

/// Waits on channel `name` (or queues for its lock with `lock`).
pub fn wait_channel_start(waiter: Waiter, name: &[u8], lock: bool) -> WaitOutcome {
    if lock {
        with_wait_channels(|w| w.lock(name, waiter))
    } else {
        with_wait_channels(|w| w.wait(name, waiter))
    }
}

/// Waits for event `name`, with -F's filter and -v.
pub fn wait_event_start(item: ItemId, client: ClientId, name: &str, filter: Option<Vec<u8>>, verbose: bool) {
    let id = with_event_waiters(EventWaiters::next_id);
    let sink = events_add_sink(name, Sink::WaitFor(id));
    with_event_waiters(|list| {
        list.add(EventWaiter {
            id,
            item,
            client,
            sink,
            name: name.to_string(),
            filter,
            verbose,
        });
    });
}

/// Lets a command that waited for an event run on, and removes its sink.
pub fn wait_event_done(waiter: &EventWaiter) {
    cmdq_continue(waiter.item);
    events_remove_sink(waiter.sink);
}

/// The wait-for sink: an event a command waits for has fired. Prints the
/// payload for -v, and lets the command run on unless the -F filter is
/// false.
///
/// # Safety
/// The waiting command must be valid, and the payload's entities valid or
/// gone from their registries.
pub unsafe fn wait_event_fired(id: u32, payload: &Payload) {
    unsafe {
        let Some(waiter) = with_event_waiters(|list| list.get(id).cloned()) else {
            return;
        };
        let item = waiter_item(Some(waiter.item));
        if item.is_null() {
            return;
        }

        if waiter.verbose {
            for line in payload.lines() {
                cmdq_print!(item, "{}", line);
            }
        }

        if let Some(filter) = waiter.filter {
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

        for waiter in with_event_waiters(|list| list.take(|w| w.id == id)) {
            wait_event_done(&waiter);
        }
    }
}

/// Lets the items of a client that has gone away run on from every
/// channel and event they wait on, so the client and its queue can be
/// freed. The items fail when they run, since their client is dead.
pub fn wait_for_client_lost(client: ClientId) {
    for waiter in with_event_waiters(|list| list.take(|w| w.client == client)) {
        wait_event_done(&waiter);
    }
    for w in with_wait_channels(|w| w.client_lost(|x| x.client == client)) {
        cmdq_continue(w.item);
    }
}

/// Lets every waiting command run on and frees every lock (server exit).
pub fn wait_for_flush() {
    for waiter in with_event_waiters(|list| list.take(|_| true)) {
        wait_event_done(&waiter);
    }
    for w in with_wait_channels(WaitChannels::flush) {
        cmdq_continue(w.item);
    }
}
