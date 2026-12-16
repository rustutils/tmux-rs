// Copyright (c) 2021 Will <author@will.party>
// Copyright (c) 2022 Jeff Chiang <pobomp@gmail.com>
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

//! The adapter of the hyperlink store ([`store`]): a screen's handle on
//! its set of links, over the store in the bridge
//! (`crate::global::with_hyperlinks`).
//!
//! A screen holds a [`HyperlinksRef`]. Screens that show the same cells
//! (copy mode's, a popup's drawn copy) hold clones of it, and the set
//! goes with the last one. The handle escapes what it adds, as 3.8 does,
//! and answers the drawing code and captures through [`TtyLinks`] and
//! [`HyperlinkLookup`] with copies of the links, so no borrow of the
//! store outlives a lookup.

#![forbid(unsafe_code)]

pub mod store;

use std::rc::Rc;

use tmux_grid::{Hyperlink, HyperlinkLookup};

use self::store::{Link, SetId};
use crate::compat::VisFlags;
use crate::global::{try_with_hyperlinks, with_hyperlinks};
use crate::tty_out::{TtyLink, TtyLinks};
use crate::utf8::utf8_stravis_;

/// The set of a screen, removed from the store when the last handle on
/// it goes.
#[derive(Debug)]
struct SetOwner(SetId);

impl Drop for SetOwner {
    fn drop(&mut self) {
        // A screen dropped while the thread ends may find the store gone
        // already, and then there is nothing left to remove.
        let _ = try_with_hyperlinks(|h| h.remove_set(self.0));
    }
}

/// A counted handle on a set of hyperlinks. A screen holds one, screens
/// that show the same cells hold clones, and the set is removed from the
/// store with the last of them.
#[derive(Clone, Debug)]
pub struct HyperlinksRef(Rc<SetOwner>);

impl HyperlinksRef {
    /// A new, empty set (`hyperlinks_init`).
    pub fn new() -> Self {
        Self(Rc::new(SetOwner(with_hyperlinks(store::Hyperlinks::add_set))))
    }

    /// The set in the store.
    pub fn set(&self) -> SetId {
        self.0.0
    }

    /// Forgets every link of the set (`hyperlinks_reset`).
    pub fn reset(&self) {
        with_hyperlinks(|h| h.reset(self.set()));
    }

    /// Adds the link a program gave with OSC 8, address `uri` and ID
    /// `internal_id` (None for none), and returns the number cells hold
    /// for it, 0 when it makes no link (`hyperlinks_put`). Both are
    /// escaped first.
    pub fn put(&self, uri: &[u8], internal_id: Option<&[u8]>) -> u32 {
        let flags = VisFlags::VIS_OCTAL | VisFlags::VIS_CSTYLE;
        let uri = utf8_stravis_(uri, flags);
        let internal_id = utf8_stravis_(internal_id.unwrap_or_default(), flags);
        with_hyperlinks(|h| h.put(self.set(), &uri, &internal_id))
    }

    /// Link `inner` of the set (`hyperlinks_get`).
    pub fn get(&self, inner: u32) -> Option<Link> {
        with_hyperlinks(|h| h.get(self.set(), inner).cloned())
    }
}

impl Default for HyperlinksRef {
    fn default() -> Self {
        Self::new()
    }
}

/// What a terminal is told for a cell's link.
impl TtyLinks for HyperlinksRef {
    fn link(&self, id: u32) -> Option<TtyLink> {
        self.get(id).map(|link| TtyLink {
            id: link.external_id,
            uri: link.uri,
        })
    }
}

/// What a capture prints for a cell's link.
impl HyperlinkLookup for HyperlinksRef {
    fn hyperlink(&self, id: u32) -> Option<Hyperlink> {
        self.get(id).map(|link| Hyperlink {
            uri: link.uri,
            internal_id: link.internal_id,
        })
    }
}
