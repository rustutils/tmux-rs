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

//! The hyperlinks of every screen (hyperlinks.c), as one store.
//!
//! A program in a pane gives a link with OSC 8: an address and an
//! optional ID. The screen keeps the link in its set and puts the set's
//! number for it (the inner number) in the cells. Links with the same ID
//! and address share one number, a link without an ID always gets a new
//! one. Each link also gets an external ID (`tmux` and a hexadecimal
//! number), unique in the server, which is what a terminal is told so
//! that its own grouping of links stays right across panes.
//!
//! Screens that show the same cells (copy mode, a popup's copy) share a
//! set. The server keeps at most [`MAX_LINKS`] links over every set: the
//! one added longest ago goes when a new one makes that many, from
//! whichever set holds it, and cells that name it then have no link.
//!
//! Sets are named by a [`SetId`], never reused. The adapter (`mod.rs`)
//! keeps the store in a thread local and gives each set to a screen.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

/// The number of links over every set at which the oldest goes.
pub const MAX_LINKS: usize = 5000;

/// The longest address, once escaped, that makes a link.
pub const MAX_ADDRESS: usize = 1024;

/// A set of links, as a screen holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SetId(u64);

/// A link as a set keeps it. The fields are shared, so a copy is cheap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// The address, escaped.
    pub uri: Rc<[u8]>,
    /// The ID the program gave, escaped, empty when it gave none.
    pub internal_id: Rc<[u8]>,
    /// The ID a terminal is told.
    pub external_id: Rc<[u8]>,
}

/// A link's ID and address, as the links with an ID are found.
type IdAndAddress = (Rc<[u8]>, Rc<[u8]>);

/// One set: its links by inner number, and the links with an ID by ID
/// and address.
#[derive(Debug, Default)]
struct Set {
    next_inner: u32,
    /// Each link with the serial it has in the list of all links.
    by_inner: BTreeMap<u32, (Link, u64)>,
    by_uri: HashMap<IdAndAddress, u32>,
}

/// Every set of links and the list of all their links, oldest first.
#[derive(Debug)]
pub struct Hyperlinks {
    sets: HashMap<SetId, Set>,
    next_set: u64,
    /// Every link by the serial it got when it was added: the first is
    /// the oldest.
    all: BTreeMap<u64, (SetId, u32)>,
    next_serial: u64,
    next_external: u64,
    max: usize,
}

impl Default for Hyperlinks {
    fn default() -> Self {
        Self::new()
    }
}

impl Hyperlinks {
    /// A store without sets, which keeps [`MAX_LINKS`] links.
    pub fn new() -> Self {
        Self::with_limit(MAX_LINKS)
    }

    /// A store that drops its oldest link when a new one makes `max`.
    pub fn with_limit(max: usize) -> Self {
        debug_assert!(max > 0);
        Self {
            sets: HashMap::new(),
            next_set: 1,
            all: BTreeMap::new(),
            next_serial: 0,
            next_external: 1,
            max,
        }
    }

    /// A new, empty set (`hyperlinks_init`).
    pub fn add_set(&mut self) -> SetId {
        let id = SetId(self.next_set);
        self.next_set += 1;
        self.sets.insert(
            id,
            Set {
                next_inner: 1,
                ..Set::default()
            },
        );
        id
    }

    /// Forgets set `id` and its links (`hyperlinks_free` of the last
    /// reference).
    pub fn remove_set(&mut self, id: SetId) {
        self.reset(id);
        self.sets.remove(&id);
    }

    /// Forgets the links of set `id` but keeps the set, whose numbers go
    /// on from where they were (`hyperlinks_reset`).
    pub fn reset(&mut self, id: SetId) {
        let Some(set) = self.sets.get_mut(&id) else {
            return;
        };
        for (_, (_, serial)) in std::mem::take(&mut set.by_inner) {
            self.all.remove(&serial);
        }
        set.by_uri.clear();
    }

    /// The number of links over every set.
    #[cfg(test)]
    fn len(&self) -> usize {
        self.all.len()
    }

    /// Adds a link with address `uri` and the ID `internal_id` (empty
    /// for none) to set `id`, both escaped already, and returns its
    /// number (`hyperlinks_put`). A link with the same ID and address
    /// gives the number it had. An address longer than [`MAX_ADDRESS`]
    /// makes no link, and so does a set that is gone: the number is
    /// then 0, which is no link.
    pub fn put(&mut self, id: SetId, uri: &[u8], internal_id: &[u8]) -> u32 {
        if uri.len() > MAX_ADDRESS {
            return 0;
        }
        let Some(set) = self.sets.get_mut(&id) else {
            return 0;
        };
        let uri: Rc<[u8]> = uri.into();
        let internal_id: Rc<[u8]> = internal_id.into();
        if !internal_id.is_empty()
            && let Some(&inner) = set.by_uri.get(&(Rc::clone(&internal_id), Rc::clone(&uri)))
        {
            return inner;
        }

        let external_id: Rc<[u8]> = format!("tmux{:X}", self.next_external).into_bytes().into();
        self.next_external += 1;
        let inner = set.next_inner;
        set.next_inner = set.next_inner.wrapping_add(1);
        let serial = self.next_serial;
        self.next_serial += 1;
        if !internal_id.is_empty() {
            set.by_uri.insert((Rc::clone(&internal_id), Rc::clone(&uri)), inner);
        }
        let link = Link {
            uri,
            internal_id,
            external_id,
        };
        set.by_inner.insert(inner, (link, serial));
        self.all.insert(serial, (id, inner));

        if self.all.len() == self.max
            && let Some((_, (set, inner))) = self.all.pop_first()
        {
            self.forget(set, inner);
        }
        inner
    }

    /// Takes link `inner` out of set `id`, after the list of all links
    /// has lost it.
    fn forget(&mut self, id: SetId, inner: u32) {
        let Some(set) = self.sets.get_mut(&id) else {
            return;
        };
        if let Some((link, _)) = set.by_inner.remove(&inner)
            && !link.internal_id.is_empty()
        {
            set.by_uri.remove(&(link.internal_id, link.uri));
        }
    }

    /// Link `inner` of set `id` (`hyperlinks_get`).
    pub fn get(&self, id: SetId, inner: u32) -> Option<&Link> {
        self.sets.get(&id)?.by_inner.get(&inner).map(|(link, _)| link)
    }

    /// Checks that the sets and the list of all links agree.
    #[cfg(test)]
    fn check(&self) {
        let mut n = 0;
        for (&id, set) in &self.sets {
            for (&inner, (link, serial)) in &set.by_inner {
                assert_eq!(self.all.get(serial), Some(&(id, inner)));
                if !link.internal_id.is_empty() {
                    let key = (Rc::clone(&link.internal_id), Rc::clone(&link.uri));
                    assert_eq!(set.by_uri.get(&key), Some(&inner));
                }
                n += 1;
            }
            assert!(set.by_uri.len() <= set.by_inner.len());
        }
        assert_eq!(n, self.all.len());
        assert!(self.all.len() < self.max);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uri(store: &Hyperlinks, set: SetId, inner: u32) -> Option<String> {
        store.get(set, inner).map(|l| String::from_utf8_lossy(&l.uri).into_owned())
    }

    #[test]
    fn numbers_start_at_one_in_each_set() {
        let mut s = Hyperlinks::new();
        let (a, b) = (s.add_set(), s.add_set());
        assert_eq!(s.put(a, b"http://a/", b""), 1);
        assert_eq!(s.put(a, b"http://b/", b""), 2);
        assert_eq!(s.put(b, b"http://c/", b""), 1);
        assert_eq!(uri(&s, a, 2).as_deref(), Some("http://b/"));
        assert_eq!(uri(&s, b, 1).as_deref(), Some("http://c/"));
        assert_eq!(s.get(a, 3), None);
        s.check();
    }

    #[test]
    fn external_ids_are_unique_in_the_store() {
        let mut s = Hyperlinks::new();
        let (a, b) = (s.add_set(), s.add_set());
        s.put(a, b"http://a/", b"");
        s.put(b, b"http://a/", b"");
        assert_eq!(&*s.get(a, 1).unwrap().external_id, b"tmux1");
        assert_eq!(&*s.get(b, 1).unwrap().external_id, b"tmux2");
    }

    #[test]
    fn the_same_id_and_address_share_a_number() {
        let mut s = Hyperlinks::new();
        let a = s.add_set();
        assert_eq!(s.put(a, b"http://a/", b"x"), 1);
        assert_eq!(s.put(a, b"http://a/", b"x"), 1);
        assert_eq!(s.put(a, b"http://b/", b"x"), 2);
        assert_eq!(s.put(a, b"http://a/", b"y"), 3);
        // Without an ID every link is new.
        assert_eq!(s.put(a, b"http://a/", b""), 4);
        assert_eq!(s.put(a, b"http://a/", b""), 5);
        assert_eq!(s.len(), 5);
        assert_eq!(&*s.get(a, 1).unwrap().internal_id, b"x");
        s.check();
    }

    #[test]
    fn a_long_address_makes_no_link() {
        let mut s = Hyperlinks::new();
        let a = s.add_set();
        assert_eq!(s.put(a, &[b'a'; MAX_ADDRESS], b""), 1);
        assert_eq!(s.put(a, &[b'a'; MAX_ADDRESS + 1], b""), 0);
        assert_eq!(s.put(a, &[b'a'; MAX_ADDRESS + 1], b"id"), 0);
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn the_oldest_link_goes_from_any_set() {
        let mut s = Hyperlinks::with_limit(4);
        let (a, b) = (s.add_set(), s.add_set());
        s.put(a, b"http://1/", b"one");
        s.put(b, b"http://2/", b"");
        s.put(a, b"http://3/", b"");
        assert_eq!(s.len(), 3);
        // The fourth makes four: the first goes, ID and all.
        s.put(b, b"http://4/", b"");
        assert_eq!(s.len(), 3);
        assert_eq!(s.get(a, 1), None);
        assert_eq!(uri(&s, a, 2).as_deref(), Some("http://3/"));
        // The same ID and address again is a new link now.
        assert_eq!(s.put(a, b"http://1/", b"one"), 3);
        assert_eq!(s.get(b, 1), None);
        s.check();
    }

    #[test]
    fn a_reset_keeps_the_numbers_going() {
        let mut s = Hyperlinks::new();
        let (a, b) = (s.add_set(), s.add_set());
        s.put(a, b"http://1/", b"one");
        s.put(a, b"http://2/", b"");
        s.put(b, b"http://3/", b"");
        s.reset(a);
        assert_eq!(s.len(), 1);
        assert_eq!(s.get(a, 1), None);
        assert_eq!(s.put(a, b"http://1/", b"one"), 3);
        s.check();
        s.remove_set(a);
        assert_eq!(s.len(), 1);
        assert_eq!(s.put(a, b"http://1/", b""), 0);
        assert_eq!(uri(&s, b, 1).as_deref(), Some("http://3/"));
        s.check();
    }

    /// Random puts, resets and removals keep the sets and the list in
    /// step and never hold as many links as the limit.
    #[test]
    fn random_changes_keep_the_store_consistent() {
        let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let mut s = Hyperlinks::with_limit(50);
        let mut sets = vec![s.add_set(), s.add_set()];
        for _ in 0..20_000 {
            let set = sets[next(sets.len() as u64) as usize];
            match next(100) {
                0 => s.reset(set),
                1 if sets.len() > 1 => {
                    s.remove_set(set);
                    sets.retain(|&x| x != set);
                }
                2 => sets.push(s.add_set()),
                _ => {
                    let id = if next(2) == 0 { String::new() } else { format!("{}", next(5)) };
                    let address = format!("http://{}/", next(10));
                    let inner = s.put(set, address.as_bytes(), id.as_bytes());
                    assert_eq!(uri(&s, set, inner).as_deref(), Some(address.as_str()));
                }
            }
            s.check();
        }
    }
}
