//! Which clients show a window (ENG-129). Every write to a pane goes to
//! the clients whose session's current window is the pane's window
//! (`tty_write`). Walking every client for that cost a few map lookups
//! per client and write, which doubled the work of a busy pane with 20
//! clients attached elsewhere. [`ShownClients`] keeps the answer for
//! every window and works it out again only when something may have
//! changed it: a change to the links between sessions and windows
//! (`Links::generation`) or a client that moved to another session
//! (`clients_generation`). The adapter in `src/tty.rs` collects the
//! clients and checks the answer against the walk in debug builds.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::rc::Rc;

use crate::server::client::ClientId;
use crate::window::WindowId;

/// The two generation numbers the answer was worked out at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShownKey {
    /// `Links::generation`.
    pub links: u64,
    /// `clients_generation`.
    pub clients: u64,
}

/// The clients that show each window, in the order of the client
/// registry (the order `tty_write` walks them in, which matters: the
/// first client that cannot take a write stops it).
#[derive(Debug, Default)]
pub struct ShownClients {
    key: Option<ShownKey>,
    by_window: BTreeMap<WindowId, Rc<[ClientId]>>,
}

impl ShownClients {
    /// Whether the answer is out of date at `key`.
    pub fn stale(&self, key: ShownKey) -> bool {
        self.key != Some(key)
    }

    /// Works the answer out again at `key` from every live client with
    /// the window its session shows (None without a session), in
    /// registry order.
    pub fn rebuild(&mut self, key: ShownKey, clients: impl IntoIterator<Item = (ClientId, Option<WindowId>)>) {
        let mut lists: BTreeMap<WindowId, Vec<ClientId>> = BTreeMap::new();
        for (c, w) in clients {
            if let Some(w) = w {
                lists.entry(w).or_default().push(c);
            }
        }
        self.by_window = lists.into_iter().map(|(w, cs)| (w, Rc::from(cs))).collect();
        self.key = Some(key);
    }

    /// The clients that show window `w`. Call [`ShownClients::stale`]
    /// first.
    pub fn clients(&self, w: WindowId) -> Rc<[ClientId]> {
        debug_assert!(self.key.is_some(), "asked before it was built");
        self.by_window.get(&w).cloned().unwrap_or_else(|| Rc::from([]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const K: ShownKey = ShownKey { links: 1, clients: 1 };

    #[test]
    fn keeps_clients_by_window_in_order() {
        let mut shown = ShownClients::default();
        assert!(shown.stale(K));
        shown.rebuild(
            K,
            [
                (ClientId(1), Some(WindowId(5))),
                (ClientId(2), None),
                (ClientId(3), Some(WindowId(6))),
                (ClientId(4), Some(WindowId(5))),
            ],
        );
        assert!(!shown.stale(K));
        assert_eq!(&*shown.clients(WindowId(5)), &[ClientId(1), ClientId(4)]);
        assert_eq!(&*shown.clients(WindowId(6)), &[ClientId(3)]);
        assert!(shown.clients(WindowId(7)).is_empty());
    }

    #[test]
    fn either_generation_makes_it_stale() {
        let mut shown = ShownClients::default();
        shown.rebuild(K, []);
        assert!(shown.stale(ShownKey { links: 2, ..K }));
        assert!(shown.stale(ShownKey { clients: 2, ..K }));
    }
}
