// Copyright (c) 2024 Patrick Elsen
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


//! The terminals of the clients, by client ID.
//!
//! Each client has one tty from when it is made until it is freed.
//! Code reaches it with `with_ttys` (global.rs) or through its client's
//! methods (`Client::with_tty`). A closure on one tty works on that tty
//! only: it calls functions that take `&mut Tty`, `&Tty` or a writer,
//! and never reaches a client or another tty.
#![forbid(unsafe_code)]

use std::collections::HashMap;

use crate::server::client::ClientId;
use crate::tty::Tty;

/// The terminals of the clients.
#[derive(Default)]
pub struct TtyStore {
    /// Boxed, so that a tty stays where it is while others come and
    /// go: sixel drawing still holds a pointer to it across calls into
    /// the rest of the server (ENG-134).
    ttys: HashMap<ClientId, Box<Tty>>,
}

impl TtyStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Keeps `tty` for its client, in place of the one it had.
    pub fn insert(&mut self, tty: Tty) {
        self.ttys.insert(tty.client, Box::new(tty));
    }

    /// Takes the tty of client `id` out. The caller drops it, outside
    /// the store: its timers and handles go with it.
    pub fn remove(&mut self, id: ClientId) -> Option<Box<Tty>> {
        self.ttys.remove(&id)
    }

    /// The tty of client `id`.
    pub fn get(&self, id: ClientId) -> Option<&Tty> {
        self.ttys.get(&id).map(|t| &**t)
    }

    /// The tty of client `id`, to change.
    pub fn get_mut(&mut self, id: ClientId) -> Option<&mut Tty> {
        self.ttys.get_mut(&id).map(|t| &mut **t)
    }
}
