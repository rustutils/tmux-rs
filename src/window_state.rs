//! The part of a window that decides things (run 56, ENG-441): its
//! size, the size it should have next, its panes and active pane, its
//! layout and whether it is zoomed.
//!
//! 3.8 keeps these in `struct window` beside what only shows the window
//! (name, alerts, menu, options). Here they are one value held by the
//! window (`window.state`), so that the decisions of window.c can be
//! methods over plain values with unit tests that need no server. What
//! a decision sets off (focus, hooks, redraws, the layout applied to
//! the panes) is for the adapter in `src/window_.rs`.

#![forbid(unsafe_code)]

use std::ffi::CString;

use crate::PaneId;
use crate::layout::Layout;
use crate::pane_list::PaneList;

/// The deciding state of one window.
pub struct WindowState {
    /// The window's size in cells.
    pub sx: u32,
    pub sy: u32,
    /// The size resize-window gave (window-size manual).
    pub manual_sx: u32,
    pub manual_sy: u32,
    /// The size of a cell in pixels.
    pub xpixel: u32,
    pub ypixel: u32,

    /// The size the window should take at the next resize (3.8's
    /// `new_sx` and the rest), set with `resize` when a pane is zoomed
    /// or a resize is put off.
    pub new_sx: u32,
    pub new_sy: u32,
    pub new_xpixel: u32,
    pub new_ypixel: u32,

    /// The active pane, one of `panes`.
    pub active: Option<PaneId>,
    /// The panes in order and the stack of panes active before
    /// (`src/pane_list.rs`). Read them through `window_panes`.
    pub panes: PaneList,

    /// The preset layout chosen last (next-layout goes on from it), -1
    /// for none.
    pub lastlayout: i32,
    /// The layout before the last change, for select-layout -o.
    pub old_layout: Option<CString>,
    /// The layout: the cells, the root, each pane's cell and what a zoom
    /// put aside. Its panes are the ones in `panes`.
    pub layout: Layout,

    /// A pane is zoomed (3.8's `WINDOW_ZOOMED`).
    pub zoomed: bool,
    /// The window was zoomed before a command unzoomed it for a while,
    /// and `pop_zoom` will zoom it again (`WINDOW_WASZOOMED`).
    pub was_zoomed: bool,
    /// A resize is waiting for `new_sx` and the rest (`WINDOW_RESIZE`).
    pub resize_pending: bool,
}

impl WindowState {
    /// The state of a new window of `sx` by `sy` cells, each `xpixel` by
    /// `ypixel` pixels, with no panes.
    pub fn new(sx: u32, sy: u32, xpixel: u32, ypixel: u32) -> Self {
        Self {
            sx,
            sy,
            manual_sx: sx,
            manual_sy: sy,
            xpixel,
            ypixel,
            new_sx: 0,
            new_sy: 0,
            new_xpixel: 0,
            new_ypixel: 0,
            active: None,
            panes: PaneList::default(),
            lastlayout: -1,
            old_layout: None,
            layout: Layout::new(),
            zoomed: false,
            was_zoomed: false,
            resize_pending: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_window_has_its_size_and_nothing_else() {
        let s = WindowState::new(80, 24, 10, 20);
        assert_eq!((s.sx, s.sy, s.manual_sx, s.manual_sy), (80, 24, 80, 24));
        assert_eq!((s.xpixel, s.ypixel), (10, 20));
        assert_eq!(s.active, None);
        assert_eq!(s.lastlayout, -1);
        assert!(!s.zoomed && !s.was_zoomed && !s.resize_pending);
    }
}
