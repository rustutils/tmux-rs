//! A window's panes (run 46, ENG-406): their order and the stack of
//! panes that were active before, as pane IDs.
//!
//! 3.8 keeps both as TAILQs of panes (`w->panes` and `w->last_panes`),
//! and a pane's place in a list is the pane itself. Here the place is
//! the position of its ID. A window has a few dozen panes at most, so
//! vectors and linear searches are right. The operations are the ones
//! 3.8 does on the two lists: insert at either end or beside a pane,
//! remove, replace (swap-pane), the next and previous pane, and the
//! position counted from pane-base-index.
//!
//! An operation that names a pane the list does not hold is a bug in
//! the caller (C would corrupt its list) and panics.
//!
//! The stack is newest first. In 3.8 a pane's `PANE_VISITED` flag says
//! whether it is in a stack, and taking a pane out of a stack unlinks
//! it from whichever stack holds it, also another window's (swap-pane
//! moves panes between windows). Membership here says the same for
//! this window, and the adapter (`window_pane_stack_remove` in
//! `src/window.rs`) looks in the other windows when it is not here.
//!
//! The third list is the stacking order (3.8's `z_index`), the top
//! pane first: floating panes above tiled ones. Its operations are
//! named `z_*`, and each command does on it the steps 3.8 does, which
//! are not always the steps it does on the order: a tiled pane goes to
//! the bottom of the stack wherever it goes in the order, and
//! rotate-window leaves the stack alone. `remove` takes a pane out of
//! both lists, as 3.8 always does but in respawn-window.

#![forbid(unsafe_code)]

use crate::window::PaneId;

/// The panes of one window in order, and the panes that were active
/// before, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaneList {
    order: Vec<PaneId>,
    last: Vec<PaneId>,
    /// The stacking order, the top pane first.
    z: Vec<PaneId>,
}

impl PaneList {
    /// The panes in order.
    pub fn ids(&self) -> &[PaneId] {
        &self.order
    }

    /// The number of panes.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// Whether the window has no pane.
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// Whether `id` is one of the panes.
    pub fn contains(&self, id: PaneId) -> bool {
        self.order.contains(&id)
    }

    /// The first pane (`TAILQ_FIRST`).
    pub fn first(&self) -> Option<PaneId> {
        self.order.first().copied()
    }

    /// The last pane in order (`TAILQ_LAST`), not the last active one.
    pub fn back(&self) -> Option<PaneId> {
        self.order.last().copied()
    }

    /// Where `id` is, counted from 0.
    pub fn position(&self, id: PaneId) -> Option<usize> {
        self.order.iter().position(|&p| p == id)
    }

    /// The pane after `id`, None for the last (`TAILQ_NEXT`).
    pub fn next(&self, id: PaneId) -> Option<PaneId> {
        let i = self.expect_position(id);
        self.order.get(i + 1).copied()
    }

    /// The pane before `id`, None for the first (`TAILQ_PREV`).
    pub fn prev(&self, id: PaneId) -> Option<PaneId> {
        let i = self.expect_position(id);
        i.checked_sub(1).map(|i| self.order[i])
    }

    /// The pane `n` steps after `id`, going round from the last to the
    /// first (`window_pane_next_by_number`).
    pub fn next_by(&self, id: PaneId, n: u32) -> PaneId {
        let i = self.expect_position(id);
        self.order[(i + n as usize % self.order.len()) % self.order.len()]
    }

    /// The pane `n` steps before `id`, going round from the first to
    /// the last (`window_pane_previous_by_number`).
    pub fn prev_by(&self, id: PaneId, n: u32) -> PaneId {
        let len = self.order.len();
        let i = self.expect_position(id);
        self.order[(i + len - n as usize % len) % len]
    }

    /// The index of `id` as panes are numbered, from `base`
    /// (pane-base-index), None when it is not here (`window_pane_index`).
    pub fn index(&self, id: PaneId, base: u32) -> Option<u32> {
        self.position(id).map(|i| base.wrapping_add(i as u32))
    }

    /// The pane numbered `idx` when numbering starts at `base`
    /// (`window_pane_at_index`).
    pub fn at_index(&self, idx: u32, base: u32) -> Option<PaneId> {
        let i = idx.checked_sub(base)?;
        self.order.get(i as usize).copied()
    }

    /// Puts `id` first (`TAILQ_INSERT_HEAD`).
    pub fn push_front(&mut self, id: PaneId) {
        debug_assert!(!self.contains(id), "%{} twice", id.0);
        self.order.insert(0, id);
    }

    /// Puts `id` last (`TAILQ_INSERT_TAIL`).
    pub fn push_back(&mut self, id: PaneId) {
        debug_assert!(!self.contains(id), "%{} twice", id.0);
        self.order.push(id);
    }

    /// Puts `id` before `other` (`TAILQ_INSERT_BEFORE`).
    pub fn insert_before(&mut self, other: PaneId, id: PaneId) {
        debug_assert!(!self.contains(id), "%{} twice", id.0);
        let i = self.expect_position(other);
        self.order.insert(i, id);
    }

    /// Puts `id` after `other` (`TAILQ_INSERT_AFTER`).
    pub fn insert_after(&mut self, other: PaneId, id: PaneId) {
        debug_assert!(!self.contains(id), "%{} twice", id.0);
        let i = self.expect_position(other);
        self.order.insert(i + 1, id);
    }

    /// Takes `id` out of the order and the stacking order
    /// (`TAILQ_REMOVE` of both). It stays in the stack of panes active
    /// before: 3.8 takes it out of that separately.
    pub fn remove(&mut self, id: PaneId) {
        let i = self.expect_position(id);
        self.order.remove(i);
        let i = self.expect_z_position(id);
        self.z.remove(i);
    }

    /// Moves `id` to the front of the order, or the back, leaving the
    /// stacking order alone (rotate-window).
    pub fn move_in_order(&mut self, id: PaneId, front: bool) {
        let i = self.expect_position(id);
        self.order.remove(i);
        if front {
            self.order.insert(0, id);
        } else {
            self.order.push(id);
        }
    }

    /// Puts `new` where `old` is (`TAILQ_REPLACE`).
    pub fn replace(&mut self, old: PaneId, new: PaneId) {
        debug_assert!(!self.contains(new), "%{} twice", new.0);
        let i = self.expect_position(old);
        self.order[i] = new;
    }

    /// Takes every pane out of the lists and returns the order.
    pub fn take_all(&mut self) -> Vec<PaneId> {
        self.last.clear();
        self.z.clear();
        std::mem::take(&mut self.order)
    }

    /// The panes in stacking order, the top one first.
    pub fn z_ids(&self) -> &[PaneId] {
        &self.z
    }

    /// The pane above `id` in the stacking order, None for the top one
    /// (`TAILQ_PREV` of `z_index`).
    pub fn z_prev(&self, id: PaneId) -> Option<PaneId> {
        let i = self.expect_z_position(id);
        i.checked_sub(1).map(|i| self.z[i])
    }

    /// Puts `id` on top (`TAILQ_INSERT_HEAD` of `z_index`), taking it
    /// out of where it was.
    pub fn z_push_front(&mut self, id: PaneId) {
        self.z.retain(|&p| p != id);
        self.z.insert(0, id);
    }

    /// Puts `id` at the bottom (`TAILQ_INSERT_TAIL` of `z_index`),
    /// taking it out of where it was.
    pub fn z_push_back(&mut self, id: PaneId) {
        self.z.retain(|&p| p != id);
        self.z.push(id);
    }

    /// Takes `id` out of the stacking order, for a caller that puts it
    /// back.
    pub fn z_remove(&mut self, id: PaneId) {
        self.z.retain(|&p| p != id);
    }

    /// Puts `id`, which is not in the stacking order, just above or
    /// just below `other` (`TAILQ_INSERT_BEFORE` and `_AFTER`).
    pub fn z_insert(&mut self, other: PaneId, id: PaneId, above: bool) {
        debug_assert!(!self.z.contains(&id), "%{} twice", id.0);
        let i = self.expect_z_position(other);
        self.z.insert(if above { i } else { i + 1 }, id);
    }

    /// Puts `new` where `old` is in the stacking order (`TAILQ_REPLACE`).
    pub fn z_replace(&mut self, old: PaneId, new: PaneId) {
        debug_assert!(!self.z.contains(&new), "%{} twice", new.0);
        let i = self.expect_z_position(old);
        self.z[i] = new;
    }

    /// Checks that the stacking order holds the panes of the order, each
    /// once, for tests and debug builds.
    pub fn check(&self) -> Result<(), String> {
        let mut order = self.order.clone();
        let mut z = self.z.clone();
        order.sort_unstable();
        z.sort_unstable();
        if order != z {
            return Err(format!("panes {:?}, stacking order {:?}", self.order, self.z));
        }
        Ok(())
    }

    /// The panes that were active before, newest first.
    pub fn stack(&self) -> &[PaneId] {
        &self.last
    }

    /// The pane that was active before the active one, the window's
    /// last pane (`TAILQ_FIRST` of `last_panes`).
    pub fn last_active(&self) -> Option<PaneId> {
        self.last.first().copied()
    }

    /// Puts `id` on top of the stack, taking it out of where it was
    /// (`window_pane_stack_push`).
    pub fn stack_push(&mut self, id: PaneId) {
        self.stack_remove(id);
        self.last.insert(0, id);
    }

    /// Takes `id` out of the stack. False when it was not in it.
    pub fn stack_remove(&mut self, id: PaneId) -> bool {
        match self.last.iter().position(|&p| p == id) {
            Some(i) => {
                self.last.remove(i);
                true
            }
            None => false,
        }
    }

    fn expect_z_position(&self, id: PaneId) -> usize {
        match self.z.iter().position(|&p| p == id) {
            Some(i) => i,
            None => panic!("%{} is not in the stacking order", id.0),
        }
    }

    fn expect_position(&self, id: PaneId) -> usize {
        match self.position(id) {
            Some(i) => i,
            None => panic!("%{} is not in the window", id.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(n: u32) -> PaneId {
        PaneId(n)
    }

    fn list(ids: &[u32]) -> PaneList {
        let mut l = PaneList::default();
        for &n in ids {
            l.push_back(p(n));
            l.z_push_back(p(n));
        }
        l
    }

    fn z(l: &PaneList) -> Vec<u32> {
        l.z_ids().iter().map(|id| id.0).collect()
    }

    #[test]
    fn the_stacking_order_moves_apart_from_the_order() {
        let mut l = list(&[0, 1, 2]);
        l.z_push_front(p(2));
        assert_eq!(z(&l), [2, 0, 1]);
        assert_eq!(l.z_prev(p(0)), Some(p(2)));
        assert_eq!(l.z_prev(p(2)), None);
        l.move_in_order(p(2), true);
        assert_eq!(order(&l), [2, 0, 1]);
        l.move_in_order(p(0), false);
        assert_eq!(order(&l), [2, 1, 0]);
        assert_eq!(z(&l), [2, 0, 1]);
        l.z_push_back(p(2));
        assert_eq!(z(&l), [0, 1, 2]);
        l.push_back(p(3));
        assert!(l.check().is_err());
        l.z_insert(p(1), p(3), true);
        assert_eq!(z(&l), [0, 3, 1, 2]);
        l.check().unwrap();
        l.remove(p(1));
        assert_eq!(z(&l), [0, 3, 2]);
        l.z_push_back(p(3));
        assert_eq!(z(&l), [0, 2, 3]);
        l.replace(p(3), p(9));
        l.z_replace(p(3), p(9));
        l.check().unwrap();
        assert_eq!(l.take_all(), [p(2), p(0), p(9)]);
        assert!(l.z_ids().is_empty());
    }

    fn order(l: &PaneList) -> Vec<u32> {
        l.ids().iter().map(|id| id.0).collect()
    }

    #[test]
    fn inserts_where_asked() {
        let mut l = PaneList::default();
        assert!(l.is_empty());
        l.push_front(p(1));
        l.push_back(p(2));
        l.push_front(p(0));
        l.insert_before(p(2), p(3));
        l.insert_after(p(2), p(4));
        l.insert_after(p(0), p(5));
        assert_eq!(order(&l), [0, 5, 1, 3, 2, 4]);
        assert_eq!(l.len(), 6);
        assert_eq!(l.first(), Some(p(0)));
        assert_eq!(l.back(), Some(p(4)));
    }

    #[test]
    fn removes_and_replaces() {
        let mut l = list(&[0, 1, 2]);
        l.remove(p(1));
        assert_eq!(order(&l), [0, 2]);
        assert!(!l.contains(p(1)));
        l.replace(p(2), p(7));
        assert_eq!(order(&l), [0, 7]);
    }

    #[test]
    fn next_and_previous_stop_at_the_ends() {
        let l = list(&[0, 1, 2]);
        assert_eq!(l.next(p(0)), Some(p(1)));
        assert_eq!(l.next(p(2)), None);
        assert_eq!(l.prev(p(2)), Some(p(1)));
        assert_eq!(l.prev(p(0)), None);
    }

    #[test]
    fn next_and_previous_by_number_go_round() {
        let l = list(&[0, 1, 2]);
        assert_eq!(l.next_by(p(2), 1), p(0));
        assert_eq!(l.next_by(p(1), 0), p(1));
        assert_eq!(l.next_by(p(1), 5), p(0));
        assert_eq!(l.prev_by(p(0), 1), p(2));
        assert_eq!(l.prev_by(p(2), 2), p(0));
        assert_eq!(l.prev_by(p(0), 7), p(2));
        let one = list(&[4]);
        assert_eq!(one.next_by(p(4), 3), p(4));
        assert_eq!(one.prev_by(p(4), 3), p(4));
    }

    #[test]
    fn indexes_count_from_the_base() {
        let l = list(&[5, 6, 7]);
        assert_eq!(l.index(p(7), 0), Some(2));
        assert_eq!(l.index(p(5), 1), Some(1));
        assert_eq!(l.index(p(9), 0), None);
        assert_eq!(l.at_index(2, 1), Some(p(6)));
        assert_eq!(l.at_index(0, 1), None);
        assert_eq!(l.at_index(3, 0), None);
    }

    #[test]
    fn the_stack_is_newest_first() {
        let mut l = list(&[0, 1, 2]);
        assert_eq!(l.last_active(), None);
        l.stack_push(p(0));
        l.stack_push(p(1));
        l.stack_push(p(0));
        assert_eq!(l.stack(), [p(0), p(1)]);
        assert_eq!(l.last_active(), Some(p(0)));
        assert!(l.stack_remove(p(0)));
        assert!(!l.stack_remove(p(0)));
        assert_eq!(l.last_active(), Some(p(1)));
    }

    #[test]
    fn removing_a_pane_leaves_the_stack_alone() {
        let mut l = list(&[0, 1]);
        l.stack_push(p(1));
        l.remove(p(1));
        assert_eq!(l.stack(), [p(1)]);
    }

    #[test]
    fn take_all_empties_both() {
        let mut l = list(&[0, 1]);
        l.stack_push(p(0));
        assert_eq!(l.take_all(), [p(0), p(1)]);
        assert!(l.is_empty());
        assert_eq!(l.last_active(), None);
    }

    #[test]
    #[should_panic(expected = "%3 is not in the window")]
    fn a_pane_that_is_not_here_panics() {
        list(&[0]).insert_after(p(3), p(4));
    }
}
