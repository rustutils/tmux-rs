//! The modes of a pane: copy mode, the choose modes, clock mode and the
//! others that a pane shows instead of its program.

use std::sync::atomic::{AtomicU64, Ordering};

/// Names a mode entry for as long as the server runs. A timer or a
/// callback keeps it to find its mode again, which may be gone by then.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ModeId(u64);

impl ModeId {
    /// An id no other mode entry had.
    pub fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_mode_id_is_new() {
        let a = ModeId::next();
        let b = ModeId::next();
        assert_ne!(a, b);
    }
}
