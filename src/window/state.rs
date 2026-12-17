//! The part of a window that decides things (run 56, ENG-441): its
//! size, the size it should have next, its panes and active pane, its
//! layout and whether it is zoomed.
//!
//! 3.8 keeps these in `struct window` beside what only shows the window
//! (name, alerts, menu, options). Here they are one value held by the
//! window (`window.state`), so that the decisions of window.c can be
//! methods over plain values with unit tests that need no server. What
//! a decision sets off (focus, hooks, redraws, the layout applied to
//! the panes) is for the adapter in `src/window.rs`.

#![forbid(unsafe_code)]

use std::ffi::CString;

use crate::layout::custom::{PaneFacts, PaneOrder};
use crate::layout::set::{LAYOUT_SETS, lookup};
use crate::layout::tree::Geometry;
use crate::layout::{Layout, LayoutCellId, LayoutEvent};
use crate::pane::list::PaneList;
use crate::window::PaneId;
use crate::window::border::PaneStatus;
use crate::window::size::Size;

/// A direction to look for a pane in (select-pane -L, -R, -U, -D and
/// the targets {left-of} and the rest).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// Where a pane is and when it was last active: what looking for a
/// pane in a direction needs to know of each pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaneSpot {
    pub id: PaneId,
    pub xoff: i32,
    pub yoff: i32,
    pub sx: u32,
    pub sy: u32,
    /// When the pane was last made active, larger is later.
    pub active_point: u32,
}

/// What a change of [`WindowState`] sets off, for `window_apply` in
/// `src/window.rs` to carry out in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowEvent {
    /// `pane` was not in this window's stack of panes active before, so
    /// it may be in another window's (swap-pane moves panes between
    /// windows and 3.8 unlinks a pane from whichever stack holds it).
    /// Take it out of that one.
    LeaveOtherStack(PaneId),
    /// `set_active` made `active` the active pane, `last` was before:
    /// its active point, focus, the window offset, a redraw, and
    /// window-pane-changed when `notify`.
    ActiveChanged {
        active: PaneId,
        last: Option<PaneId>,
        notify: bool,
    },
    /// The active pane `lost` left the window and `active` took its
    /// place: window-pane-changed and the window's focus.
    ActiveReplaced { active: PaneId, lost: PaneId },
    /// `pane` was zoomed: mark it, apply the layout's events, fire
    /// window-zoomed and window-layout-changed.
    Zoomed { pane: PaneId, layout: Vec<LayoutEvent> },
    /// The window was unzoomed: unmark the panes, apply the layout's
    /// events, and fire window-unzoomed and window-layout-changed when
    /// `notify`.
    Unzoomed { layout: Vec<LayoutEvent>, notify: bool },
    /// Each first pane takes the place (offset and size) the second had
    /// before any of them moved, in this order (rotate-window,
    /// swap-pane). Their cells have moved already.
    PanesMoved(Vec<(PaneId, PaneId)>),
    /// The layout changed: apply its events (`layout_apply`).
    Layout(Vec<LayoutEvent>),
}

/// The layout select-layout with a name, without one or with -o picks
/// (`WindowState::pick_layout`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutPick {
    /// The preset of this index in `layout::set::LAYOUT_SETS`.
    Preset(usize),
    /// A layout string to parse.
    Parse(CString),
    /// Nothing: no name, no preset used before and no layout kept.
    Nothing,
}

/// What a size worked out for a window does (`WindowState::size_change`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeChange {
    /// Nothing: no size was found or the window has it already.
    Same,
    /// Resize the window to this size now.
    Now(Size),
    /// The size is kept as `new_sx` and the rest, and the window waits
    /// for the resize.
    Later,
}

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
    /// (`src/pane/list.rs`). Read them through `window_panes`.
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
    /// The pane that was zoomed then (`was_zoomed`).
    pub was_zoomed_pane: Option<PaneId>,
    /// A resize is waiting for `new_sx` and the rest (`WINDOW_RESIZE`).
    pub resize_pending: bool,
    /// Where the last new floating pane went, for the next one to go
    /// further down and right (`last_new_pane_x` and `_y`), 0 for none.
    pub last_new_pane: (i32, i32),
    /// The modal pane, a floating pane that keeps the focus while it is
    /// there (new-pane -O, 3.8's `modal`).
    pub modal: Option<PaneId>,
    /// The pane that was active when the modal pane came, active again
    /// when it goes (`modal_last`).
    pub modal_last: Option<PaneId>,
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
            was_zoomed_pane: None,
            resize_pending: false,
            last_new_pane: (0, 0),
            modal: None,
            modal_last: None,
        }
    }

    /// Takes `pane` out of the stack of panes active before. When this
    /// window's stack does not hold it, another window's may.
    fn stack_remove(&mut self, pane: PaneId, events: &mut Vec<WindowEvent>) {
        if !self.panes.stack_remove(pane) {
            events.push(WindowEvent::LeaveOtherStack(pane));
        }
    }

    /// Makes `pane`, one of the window's panes, the active one (3.8's
    /// `window_set_active_pane`): the pane active before goes on top of
    /// the stack. Nothing happens when it is active already. A pane a
    /// zoom hides unzooms the window first (3.8). While there is a modal
    /// pane no other pane becomes active.
    pub fn set_active(&mut self, pane: PaneId, notify: bool) -> Vec<WindowEvent> {
        debug_assert!(self.panes.contains(pane), "{pane:?} is not in the window");
        let mut events = Vec::new();
        if self.active == Some(pane) || self.modal.is_some_and(|m| m != pane) {
            return events;
        }
        if self.zoomed && !self.is_visible(pane) {
            events.extend(self.unzoom(true).unwrap_or_default());
        }
        let last = self.active;
        self.stack_remove(pane, &mut events);
        if let Some(last) = last {
            self.stack_remove(last, &mut events);
            self.panes.stack_push(last);
        }
        self.active = Some(pane);
        events.push(WindowEvent::ActiveChanged {
            active: pane,
            last,
            notify,
        });
        events
    }

    /// Whether `pane` is a floating pane (`window_pane_is_floating`).
    pub fn is_floating(&self, pane: PaneId) -> bool {
        let layout = &self.layout;
        layout.pane_cell(pane).and_then(|id| layout.cell(id)).is_some_and(|lc| lc.floating)
    }

    /// Whether any pane floats (`window_has_floating_panes`).
    pub fn has_floating_panes(&self) -> bool {
        self.panes.ids().iter().any(|&p| self.is_floating(p))
    }

    /// Where `pane` is in the stacking order, for `pane_z`
    /// (`window_pane_zindex`): a floating pane counts the floating panes
    /// above it, a tiled one is under all of them.
    pub fn zindex(&self, pane: PaneId) -> Option<u32> {
        let mut i = 0;
        for &p in self.panes.z_ids() {
            let floating = self.is_floating(p);
            if p == pane {
                return Some(if floating { i } else { i + 1 });
            }
            if floating {
                i += 1;
            }
        }
        None
    }

    /// Whether `pane` floats, or would float when the zoom that hides
    /// it ends (`window_pane_is_floating_with_hidden`).
    pub fn is_floating_with_hidden(&self, pane: PaneId) -> bool {
        let layout = &self.layout;
        layout
            .pane_cell(pane)
            .or_else(|| layout.saved_pane_cell(pane))
            .and_then(|id| layout.cell(id))
            .is_some_and(|lc| lc.floating)
    }

    /// Takes tiled `pane` out of the tiled layout and floats it at `g`,
    /// on top of the others (break-pane -W). Its neighbour takes its
    /// space.
    pub fn float_pane(&mut self, pane: PaneId, g: Geometry, status: PaneStatus) {
        let lc = self.layout.pane_cell(pane).expect("a pane with a cell");
        self.layout.set_fg(lc, g);
        self.layout.remove_tile(lc, status);
        self.layout.set_size(lc, g.sx, g.sy, g.xoff, g.yoff);
        self.layout.set_floating(lc, true);
        self.panes.z_push_front(pane);
    }

    /// Puts floating `pane` back into the tiled layout, under the
    /// floating panes, half of its neighbour's space (join-pane on a
    /// floating pane). Where it floated is kept for break-pane -W. An
    /// error when there is no room.
    pub fn tile_pane(&mut self, pane: PaneId, status: PaneStatus) -> Result<(), String> {
        let lc = self.layout.pane_cell(pane).expect("a pane with a cell");
        let c = self.layout.cell(lc).expect("a cell");
        let g = Geometry { sx: c.sx, sy: c.sy, xoff: c.xoff, yoff: c.yoff };
        self.layout.set_fg(lc, g);
        if !self.layout.insert_tile(lc, self.sx, self.sy, status) {
            return Err("no space for a new pane".to_string());
        }
        self.layout.set_floating(lc, false);
        self.panes.z_push_back(pane);
        Ok(())
    }

    /// The first pane in the stacking order, from the top, that neither
    /// floats nor would float after a zoom, other than `pane`: the
    /// floating panes go above it.
    fn first_tiled_in_z(&self, pane: PaneId) -> Option<PaneId> {
        self.panes.z_ids().iter().copied().find(|&p| p != pane && !self.is_floating_with_hidden(p))
    }

    /// Puts `pane` right above `below`, or at the bottom with None.
    fn z_put_above(&mut self, pane: PaneId, below: Option<PaneId>) {
        self.panes.z_remove(pane);
        match below {
            Some(b) => self.panes.z_insert(b, pane, true),
            None => self.panes.z_push_back(pane),
        }
    }

    /// The pane next to `pane` in the stacking order, above it with
    /// `up`, that has a cell (a zoom hides the others).
    fn z_shown_next(&self, pane: PaneId, up: bool) -> Option<PaneId> {
        let z = self.panes.z_ids();
        let i = z.iter().position(|&p| p == pane)?;
        let shown = |&&p: &&PaneId| self.layout.pane_cell(p).is_some();
        if up { z[..i].iter().rev().find(shown).copied() } else { z[i + 1..].iter().find(shown).copied() }
    }

    /// Moves floating `pane` in the stacking order as move-pane -P says
    /// (`front`, `back`, `forward`, `backward`, `forward-loop` or
    /// `backward-loop`, from `cmd_join_pane_place`). False for another
    /// word.
    pub fn restack(&mut self, pane: PaneId, how: &str) -> bool {
        match how {
            "front" => self.panes.z_push_front(pane),
            "back" => self.z_put_above(pane, self.first_tiled_in_z(pane)),
            "forward" => {
                if let Some(above) = self.z_shown_next(pane, true) {
                    self.z_put_above(pane, Some(above));
                }
            }
            "backward" => {
                if let Some(below) = self.z_shown_next(pane, false).filter(|&b| self.is_floating(b)) {
                    self.panes.z_remove(pane);
                    self.panes.z_insert(below, pane, false);
                }
            }
            "forward-loop" => match self.z_shown_next(pane, true) {
                Some(above) => self.z_put_above(pane, Some(above)),
                None => self.z_put_above(pane, self.first_tiled_in_z(pane)),
            },
            "backward-loop" => match self.z_shown_next(pane, false).filter(|&b| self.is_floating(b)) {
                Some(below) => {
                    self.panes.z_remove(pane);
                    self.panes.z_insert(below, pane, false);
                }
                None => self.panes.z_push_front(pane),
            },
            _ => return false,
        }
        true
    }

    /// Puts floating `pane` `z` floating panes from the top, among those
    /// that show (move-pane -z, `cmd_join_pane_zindex`).
    pub fn set_zindex(&mut self, pane: PaneId, z: u32) {
        self.panes.z_remove(pane);
        let mut n = 0;
        let mut at = None;
        for &p in self.panes.z_ids() {
            if !self.is_floating_with_hidden(p) {
                at = Some(p);
                break;
            }
            if self.layout.pane_cell(p).is_none() {
                continue;
            }
            if n >= z {
                at = Some(p);
                break;
            }
            n += 1;
        }
        match at {
            Some(p) => self.panes.z_insert(p, pane, true),
            None => self.panes.z_push_back(pane),
        }
    }

    /// Whether `pane` shows: every pane does unless a zoom hides it
    /// (3.8's `window_pane_is_visible` for tiled panes).
    pub fn is_visible(&self, pane: PaneId) -> bool {
        !self.zoomed || self.layout.pane_cell(pane).is_some()
    }

    /// Puts a new pane in the list (3.8's `window_add_pane`): first in an
    /// empty window, otherwise before or after `other` (the active pane
    /// when None), or at the start or the end for a full size split. A
    /// floating pane not `before` goes at the end. A tiled pane goes to
    /// the bottom of the stacking order, a floating one to the top, under
    /// the modal pane if there is one.
    pub fn add_pane(&mut self, pane: PaneId, other: Option<PaneId>, before: bool, full_size: bool, floating: bool) {
        if !floating {
            self.panes.z_push_back(pane);
        } else if let Some(modal) = self.modal {
            self.panes.z_insert(modal, pane, false);
        } else {
            self.panes.z_push_front(pane);
        }
        let other = other.or(self.active);
        if self.panes.is_empty() || (before && full_size) {
            self.panes.push_front(pane);
        } else if !before && (full_size || floating) {
            self.panes.push_back(pane);
        } else {
            let other = other.expect("a window with panes has an active pane");
            if before {
                self.panes.insert_before(other, pane);
            } else {
                self.panes.insert_after(other, pane);
            }
        }
    }

    /// `pane` leaves the window (3.8's `window_lost_pane`). It leaves the
    /// stack, and when it was active the pane active before a modal pane
    /// takes its place, or the pane on top of the stack, or the pane
    /// before it in the list, or the one after. The pane stays in the
    /// list, the caller removes it.
    pub fn lose_pane(&mut self, pane: PaneId) -> Vec<WindowEvent> {
        let mut events = Vec::new();
        if self.modal_last == Some(pane) {
            self.modal_last = None;
        }
        self.stack_remove(pane, &mut events);
        if self.active == Some(pane) {
            let mut last = None;
            if self.modal == Some(pane) {
                last = self.modal_last.take();
                self.modal = None;
            }
            let next = last
                .filter(|&l| self.panes.contains(l))
                .or_else(|| self.panes.last_active())
                .or_else(|| self.panes.prev(pane))
                .or_else(|| self.panes.next(pane));
            self.active = next;
            if let Some(next) = next {
                self.stack_remove(next, &mut events);
                events.push(WindowEvent::ActiveReplaced { active: next, lost: pane });
            }
        } else if self.modal == Some(pane) {
            self.modal = None;
            self.modal_last = None;
        }
        events
    }

    /// Whether selecting `pane` needs no unzoom first: it is shown, or a
    /// modal pane that is not `pane` keeps the focus anyway, so nothing
    /// changes (select-pane and switch-client in 3.8).
    pub fn shown_for_select(&self, pane: PaneId) -> bool {
        self.modal.is_some_and(|m| m != pane) || self.is_visible(pane)
    }

    /// Whether the active pane floats over the zoom: the window is
    /// zoomed, and the active pane is in `over` (its pane has
    /// `PANE_FLOATOVERZOOM`) and floats (3.8's
    /// `window_active_pane_is_over_zoom`).
    pub fn active_is_over_zoom(&self, over: &[PaneId]) -> bool {
        self.zoomed && self.active.is_some_and(|a| over.contains(&a) && self.is_floating(a))
    }

    /// The pane a zoom shows, the lowest tiled pane with a cell in the
    /// stacking order (3.8's `window_zoomed_pane`). None unless zoomed.
    pub fn zoomed_pane(&self) -> Option<PaneId> {
        if !self.zoomed {
            return None;
        }
        self.panes
            .z_ids()
            .iter()
            .rev()
            .copied()
            .find(|&p| self.layout.pane_cell(p).is_some() && !self.is_floating(p))
    }

    /// Zooms `pane` (3.8's `window_zoom`): it becomes the active pane
    /// and the only tiled cell of the layout, the tree is set aside. The
    /// floating panes of `over` (each with `PANE_FLOATOVERZOOM`) float
    /// over it, and an active one of them stays active. A floating
    /// `pane` goes to the bottom of the stacking order while zoomed.
    /// None when the window is zoomed already or has one pane.
    pub fn zoom(&mut self, pane: PaneId, over: &[PaneId]) -> Option<Vec<WindowEvent>> {
        if self.zoomed || self.panes.len() == 1 {
            return None;
        }
        let mut events = Vec::new();
        let active_over = self.active.is_some_and(|a| over.contains(&a) && self.is_floating(a));
        if self.active != Some(pane) && !active_over {
            events.extend(self.set_active(pane, true));
        }
        let was_floating = self.is_floating(pane);
        // 3.8 goes through the panes in their order.
        let over: Vec<PaneId> = self.panes.ids().iter().copied().filter(|p| over.contains(p)).collect();
        let layout = self.layout.zoom(pane, self.sx, self.sy, &over);
        if was_floating {
            self.panes.z_push_back(pane);
        }
        self.zoomed = true;
        events.push(WindowEvent::Zoomed { pane, layout });
        Some(events)
    }

    /// Puts the layout a zoom set aside back (3.8's `window_unzoom`).
    /// The panes that floated over the zoom keep where they went. A
    /// floating pane that was zoomed goes back on top when active,
    /// otherwise above the tiled panes. None when the window is not
    /// zoomed.
    pub fn unzoom(&mut self, notify: bool) -> Option<Vec<WindowEvent>> {
        if !self.zoomed {
            return None;
        }
        let target = self.zoomed_pane();
        self.zoomed = false;
        let layout = self.layout.unzoom(target);
        if let Some(target) = target.filter(|&t| self.is_floating(t)) {
            if self.active == Some(target) {
                self.panes.z_push_front(target);
            } else {
                let tiled = self.panes.z_ids().iter().copied().find(|&p| p != target && !self.is_floating(p));
                match tiled {
                    Some(tiled) => {
                        self.panes.z_remove(target);
                        self.panes.z_insert(tiled, target, true);
                    }
                    None => self.panes.z_push_back(target),
                }
            }
        }
        Some(vec![WindowEvent::Unzoomed { layout, notify }])
    }

    /// Unzooms for a command that needs every pane in its place (3.8's
    /// `window_push_zoom`), remembering whether `pop_zoom` should zoom
    /// again, and which pane: when `flag` is set and the window is
    /// zoomed, or `always`.
    pub fn push_zoom(&mut self, always: bool, flag: bool) -> Option<Vec<WindowEvent>> {
        self.was_zoomed = flag && (always || self.zoomed);
        self.was_zoomed_pane = if self.was_zoomed { self.zoomed_pane() } else { None };
        self.unzoom(true)
    }

    /// Zooms again after `push_zoom` when it asked for that (3.8's
    /// `window_pop_zoom`): the active pane, or the pane zoomed before
    /// when the active pane floats over the zoom (is in `over`). None
    /// when nothing was zoomed.
    pub fn pop_zoom(&mut self, over: &[PaneId]) -> Option<Vec<WindowEvent>> {
        if !self.was_zoomed {
            return None;
        }
        // 3.8 forgets it once used.
        self.was_zoomed = false;
        let mut pane = self.was_zoomed_pane.take();
        if let Some(active) = self.active
            && (!over.contains(&active) || !self.is_floating(active))
        {
            pane = Some(active);
        }
        if pane.is_none_or(|p| !self.panes.contains(p)) {
            pane = self.active;
        }
        self.zoom(pane?, over)
    }

    /// Takes the size `sx` by `sy`, and cells of `xpixel` by `ypixel`
    /// pixels unless None (3.8's `window_resize`, which the caller
    /// passes 0 for the default size and -1 for no change).
    pub fn resize(&mut self, sx: u32, sy: u32, xpixel: Option<u32>, ypixel: Option<u32>) {
        self.sx = sx;
        self.sy = sy;
        if let Some(xpixel) = xpixel {
            self.xpixel = xpixel;
        }
        if let Some(ypixel) = ypixel {
            self.ypixel = ypixel;
        }
    }

    /// What to do with the size `found` for the window (the end of
    /// resize.c's `recalculate_size)`: nothing when none was found or the
    /// window has it (or will have it, when a resize waits), otherwise
    /// resize now when `now` or the size is `manual`, or keep it for
    /// later.
    pub fn size_change(&mut self, found: Option<Size>, now: bool, manual: bool) -> SizeChange {
        let Some(size) = found else {
            return SizeChange::Same;
        };
        let (sx, sy) = if self.resize_pending {
            (self.new_sx, self.new_sy)
        } else {
            (self.sx, self.sy)
        };
        if !now && (size.sx, size.sy) == (sx, sy) {
            return SizeChange::Same;
        }
        if now || manual {
            return SizeChange::Now(size);
        }
        self.new_sx = size.sx;
        self.new_sy = size.sy;
        self.new_xpixel = size.xpixel;
        self.new_ypixel = size.ypixel;
        self.resize_pending = true;
        SizeChange::Later
    }

    /// rotate-window: the last pane goes to the front (`down`) or the
    /// first to the back, and every pane takes the cell and place of
    /// the pane after it (`down`) or before it, which is where it stood
    /// in the order. Returns the event that moves the panes and the pane
    /// to make active: the one before the active pane (`down`) or after
    /// it, wrapping.
    pub fn rotate(&mut self, down: bool) -> (Vec<WindowEvent>, PaneId) {
        let moved = if down { self.panes.back() } else { self.panes.first() };
        let moved = moved.expect("a window with panes");
        // 3.8 leaves the stacking order alone.
        self.panes.move_in_order(moved, down);
        let order = self.panes.ids().to_vec();
        let n = order.len();
        // Pairs (pane, the pane whose cell and place it takes), in C's
        // order: front to back for down, back to front for up.
        let pairs: Vec<(PaneId, PaneId)> = if down {
            (0..n).map(|i| (order[i], order[(i + 1) % n])).collect()
        } else {
            (0..n).rev().map(|i| (order[i], order[(i + n - 1) % n])).collect()
        };
        let cells: Vec<_> = pairs.iter().map(|&(_, from)| self.layout.pane_cell(from)).collect();
        for (&(pane, _), cell) in pairs.iter().zip(cells) {
            self.layout.give_cell(pane, cell);
        }
        let active = self.active.expect("a window with panes has an active pane");
        let next = if down {
            self.panes.prev(active).or(self.panes.back())
        } else {
            self.panes.next(active).or(self.panes.first())
        };
        (vec![WindowEvent::PanesMoved(pairs)], next.expect("a window with panes"))
    }

    /// swap-pane within one window: `src` and `dst` change places in the
    /// order and take each other's cells (3.8's list steps, which put
    /// `src` after the pane before `dst`).
    pub fn swap_panes(&mut self, src: PaneId, dst: PaneId) -> Vec<WindowEvent> {
        let mut after = self.panes.prev(dst);
        let mut above = self.panes.z_prev(dst);
        // Out of the order and the stacking order.
        self.panes.remove(dst);
        self.panes.replace(src, dst);
        if after == Some(src) {
            after = Some(dst);
        }
        match after {
            Some(after) => self.panes.insert_after(after, src),
            None => self.panes.push_front(src),
        }
        // The same steps in the stacking order.
        self.panes.z_replace(src, dst);
        if above == Some(src) {
            above = Some(dst);
        }
        match above {
            Some(above) => self.panes.z_insert(above, src, false),
            None => self.panes.z_push_front(src),
        }
        let (src_lc, dst_lc) = (self.layout.pane_cell(src), self.layout.pane_cell(dst));
        self.layout.give_cell(src, dst_lc);
        self.layout.give_cell(dst, src_lc);
        vec![WindowEvent::PanesMoved(vec![(src, dst), (dst, src)])]
    }

    /// swap-pane across two windows: `src` of this window and `dst` of
    /// `other` change windows, places in the order and cells. The active
    /// panes and stacks are the caller's to fix, as in 3.8.
    pub fn swap_panes_with(&mut self, src: PaneId, other: &mut WindowState, dst: PaneId) -> Vec<WindowEvent> {
        let after = other.panes.prev(dst);
        let above = other.panes.z_prev(dst);
        // Out of the order and the stacking order.
        other.panes.remove(dst);
        self.panes.replace(src, dst);
        match after {
            Some(after) => other.panes.insert_after(after, src),
            None => other.panes.push_front(src),
        }
        // The same steps in the stacking orders.
        self.panes.z_replace(src, dst);
        match above {
            Some(above) => other.panes.z_insert(above, src, false),
            None => other.panes.z_push_front(src),
        }
        let (src_lc, dst_lc) = (self.layout.pane_cell(src), other.layout.pane_cell(dst));
        self.layout.give_cell(dst, src_lc);
        other.layout.give_cell(src, dst_lc);
        vec![WindowEvent::PanesMoved(vec![(src, dst), (dst, src)])]
    }

    /// `pane` leaves the window as kill-pane and join-pane take it out,
    /// in 3.8's order: its cell closes, it is lost (another pane becomes
    /// active when it was) when `lose` (join-pane within one window does
    /// not lose it), and it leaves the list. The caller makes its
    /// clients forget it first.
    pub fn take_pane(&mut self, pane: PaneId, lose: bool, status: PaneStatus) -> Vec<WindowEvent> {
        debug_assert!(self.panes.contains(pane), "{pane:?} is not in the window");
        let mut events = vec![WindowEvent::Layout(self.layout.close_pane(pane, status))];
        if lose {
            events.extend(self.lose_pane(pane));
        }
        self.panes.remove(pane);
        events
    }

    /// join-pane, the window `pane` comes to: it goes before or after
    /// `next_to` and takes the cell `cell` that a split made for it.
    pub fn join_in(&mut self, pane: PaneId, next_to: PaneId, before: bool, cell: LayoutCellId) -> Vec<WindowEvent> {
        if before {
            self.panes.insert_before(next_to, pane);
        } else {
            self.panes.insert_after(next_to, pane);
        }
        // Next to it in the stacking order too.
        self.panes.z_insert(next_to, pane, before);
        vec![WindowEvent::Layout(self.layout.assign_pane(cell, pane, false))]
    }

    /// break-pane, the window `pane` leaves for a new one, in 3.8's
    /// order (not join-pane's): it is lost, leaves the list, and its
    /// cell closes. The neighbours that may become active are looked for
    /// while it is still in the list (a crash of run 46 looked after).
    pub fn break_out(&mut self, pane: PaneId, status: PaneStatus) -> Vec<WindowEvent> {
        debug_assert!(self.panes.contains(pane), "{pane:?} is not in the window");
        let mut events = self.lose_pane(pane);
        self.panes.remove(pane);
        events.push(WindowEvent::Layout(self.layout.close_pane(pane, status)));
        events
    }

    /// The pane last-pane goes to: the one active before the active
    /// pane, or with two panes the other one (it may have been made
    /// without being active, split-window -d).
    pub fn last_pane(&self) -> Option<PaneId> {
        let last = self.panes.last_active();
        if last.is_some() || self.panes.len() != 2 {
            return last;
        }
        let active = self.active?;
        self.panes.prev(active).or_else(|| self.panes.next(active))
    }

    /// The tiled pane after `pane` in the list, or the first after the
    /// last (`forward`), or the one before it, or the last before the
    /// first, skipping floating panes: the source of swap-pane -D and
    /// -U. `pane` is tiled, so there is one.
    pub fn neighbour(&self, pane: PaneId, forward: bool) -> PaneId {
        let ids = self.panes.ids();
        let i = self.panes.position(pane).expect("a pane of the window");
        let tiled = |p: &&PaneId| self.layout.pane_cell(**p).is_some() && !self.is_floating(**p);
        let found = if forward {
            ids[i + 1..].iter().find(tiled).or_else(|| ids.iter().find(tiled))
        } else {
            ids[..i].iter().rev().find(tiled).or_else(|| ids.iter().rev().find(tiled))
        };
        *found.expect("a window with a tiled pane")
    }

    /// select-layout keeps the layout it is about to replace for -o, and
    /// returns the one kept before (put back with `old_layout` when the
    /// new layout cannot be parsed).
    pub fn keep_old_layout(&mut self, base: u32, old: bool) -> Option<CString> {
        let kept = self.old_layout.take();
        self.old_layout = self
            .layout
            .root()
            .and_then(|root| self.dump_layout(root, base, old))
            .and_then(|l| CString::new(l).ok());
        kept
    }

    /// Puts the panes in the order a JSON layout says, after its cells
    /// are assigned (`layout_parse_apply_ctx`): the floating panes on top
    /// of the stacking order as it lists them, the active pane, and the
    /// stack of panes active before in its place of the old one.
    pub fn apply_pane_order(&mut self, order: &PaneOrder) -> Vec<WindowEvent> {
        let floating: Vec<PaneId> = self.panes.z_ids().iter().copied().filter(|&p| self.is_floating(p)).collect();
        for p in floating {
            self.panes.z_remove(p);
        }
        for &p in order.floating.iter().rev() {
            self.panes.z_push_front(p);
        }
        let events = order.active.map(|a| self.set_active(a, true)).unwrap_or_default();
        for p in self.panes.stack().to_vec() {
            self.panes.stack_remove(p);
        }
        for &p in order.last.iter().rev() {
            self.panes.stack_push(p);
        }
        events
    }

    /// The layout under `root` as a string (`layout_dump`): JSON, or
    /// with `old` the old format. `base` is pane-base-index. None when
    /// it cannot be written as JSON.
    pub fn dump_layout(&self, root: LayoutCellId, base: u32, old: bool) -> Option<String> {
        if old {
            return Some(self.layout.dump(root));
        }
        let facts = |cell: LayoutCellId, pane: PaneId| {
            Some(PaneFacts {
                active: self.active == Some(pane),
                last: self.panes.stack().iter().position(|&p| p == pane).map(|i| i as u32),
                index: self.panes.index(pane, base)?,
                z: self.layout_zindex(cell, pane),
            })
        };
        self.layout.dump_json(root, &facts)
    }

    /// The place in the stacking order of floating pane `pane`, whose
    /// cell in the layout being written is `cell`
    /// (`layout_cell_zindex`): the floating panes above it, counted in
    /// the tree that cell is in. While a floating pane is zoomed, its
    /// cell in the tree put aside is above all the others.
    fn layout_zindex(&self, cell: LayoutCellId, pane: PaneId) -> u32 {
        let layout = &self.layout;
        let saved = layout.saved_pane_cell(pane) == Some(cell);
        let floating = |c: Option<LayoutCellId>| c.and_then(|c| layout.cell(c)).is_some_and(|lc| lc.floating);
        let mut i = 0;
        if saved
            && let Some(active) = self.active
            && self.zoomed_pane() == Some(active)
            && floating(layout.saved_pane_cell(active))
        {
            if pane == active {
                return 0;
            }
            i += 1;
        }
        for &p in self.panes.z_ids() {
            if p == pane {
                break;
            }
            let other = if saved { layout.saved_pane_cell(p) } else { layout.pane_cell(p) };
            if floating(other) {
                i += 1;
            }
        }
        i
    }

    /// The preset next-layout arranges: the one after the last used,
    /// the first after the last or when none was used.
    pub fn next_preset(&self) -> usize {
        match usize::try_from(self.lastlayout) {
            Ok(last) if last + 1 < LAYOUT_SETS.len() => last + 1,
            _ => 0,
        }
    }

    /// The preset previous-layout arranges: the one before the last
    /// used, the last before the first or when none was used.
    pub fn previous_preset(&self) -> usize {
        match usize::try_from(self.lastlayout) {
            Ok(last) if last > 0 => last - 1,
            _ => LAYOUT_SETS.len() - 1,
        }
    }

    /// What select-layout picks for a `name` (a preset or a layout
    /// string), none (the last preset used) or -o (`undo`, the layout
    /// `kept` before the last select-layout, parsed even when it names
    /// a preset).
    pub fn pick_layout(&self, name: Option<&[u8]>, undo: bool, kept: Option<&CString>) -> LayoutPick {
        let name: Option<CString> = match name {
            // Arguments come from C strings and hold no NUL.
            Some(name) => Some(CString::new(name).expect("layout with a NUL")),
            None if undo => kept.cloned(),
            None => None,
        };
        if !undo {
            let preset = match &name {
                None => usize::try_from(self.lastlayout).ok(),
                Some(name) => lookup(name.as_bytes()),
            };
            if let Some(preset) = preset {
                return LayoutPick::Preset(preset);
            }
        }
        name.map_or(LayoutPick::Nothing, LayoutPick::Parse)
    }

    /// A new window's first pane (break-pane): the only one in the list
    /// and active. The layout is made later.
    pub fn first_pane(&mut self, pane: PaneId) {
        debug_assert!(self.panes.is_empty(), "the window has panes");
        self.panes.push_front(pane);
        self.panes.z_push_front(pane);
        self.active = Some(pane);
    }

    /// The pane next to `from` in `dir` (3.8's `window_pane_find_up`,
    /// down, left and right): among the panes whose edge touches that
    /// side of `from` and that overlap it along the side, the one that
    /// was active last, the first in the list on a tie. A pane at the
    /// edge of the window looks at the panes along the other edge, and
    /// with `status` on a border line takes the place of the first or
    /// last row. `spots` are the window's panes in list order.
    ///
    /// Scrollbars widen a pane in 3.8 here. They are not ported, so a
    /// pane is its own size.
    pub fn pane_in_direction(
        &self,
        from: PaneId,
        dir: Direction,
        status: PaneStatus,
        spots: &[PaneSpot],
    ) -> Option<PaneId> {
        debug_assert!(
            spots.iter().map(|s| s.id).eq(self.panes.ids().iter().copied()),
            "spots are not the window's panes in order"
        );
        let me = spots.iter().find(|s| s.id == from)?;
        // C works in int here, so do sums in i64 and nothing wraps.
        let (wsx, wsy) = (i64::from(self.sx), i64::from(self.sy));
        let (x, y) = (i64::from(me.xoff), i64::from(me.yoff));
        let (w, h) = (i64::from(me.sx), i64::from(me.sy));
        // The edge a pane must touch, and whether the side is along x.
        let (edge, along_x) = match dir {
            Direction::Up => {
                let edge = match status {
                    PaneStatus::Top if y == 1 => wsy + 1,
                    PaneStatus::Bottom if y == 0 => wsy,
                    PaneStatus::Off if y == 0 => wsy + 1,
                    _ => y,
                };
                (edge, true)
            }
            Direction::Down => {
                let edge = y + h + 1;
                let edge = match status {
                    PaneStatus::Top if edge >= wsy => 1,
                    PaneStatus::Bottom if edge >= wsy - 1 => 0,
                    PaneStatus::Off if edge >= wsy => 0,
                    _ => edge,
                };
                (edge, true)
            }
            Direction::Left => (if x == 0 { wsx + 1 } else { x }, false),
            Direction::Right => {
                let edge = x + w + 1;
                (if edge >= wsx { 0 } else { edge }, false)
            }
        };
        let (lo, hi) = if along_x { (x, x + w) } else { (y, y + h) };
        let mut best: Option<&PaneSpot> = None;
        for next in spots.iter().filter(|s| s.id != from) {
            let (nx, ny) = (i64::from(next.xoff), i64::from(next.yoff));
            let (nw, nh) = (i64::from(next.sx), i64::from(next.sy));
            let touches = match dir {
                Direction::Up => ny + nh + 1 == edge,
                Direction::Down => ny == edge,
                Direction::Left => nx + nw + 1 == edge,
                Direction::Right => nx == edge,
            };
            if !touches {
                continue;
            }
            let (start, size) = if along_x { (nx, nw) } else { (ny, nh) };
            let end = start + size - 1;
            let overlaps = (start < lo && end > hi)
                || (start >= lo && start <= hi)
                || (end >= lo && end <= hi);
            if !overlaps {
                continue;
            }
            if best.is_none_or(|b| next.active_point > b.active_point) {
                best = Some(next);
            }
        }
        best.map(|b| b.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::set::lookup;

    #[test]
    fn a_new_window_has_its_size_and_nothing_else() {
        let s = WindowState::new(80, 24, 10, 20);
        assert_eq!((s.sx, s.sy, s.manual_sx, s.manual_sy), (80, 24, 80, 24));
        assert_eq!((s.xpixel, s.ypixel), (10, 20));
        assert_eq!(s.active, None);
        assert_eq!(s.lastlayout, -1);
        assert!(!s.zoomed && !s.was_zoomed && !s.resize_pending);
    }

    /// A window of `sx` by `sy` with panes given as (x, y, w, h,
    /// active point), numbered from 0.
    fn window(sx: u32, sy: u32, panes: &[(u32, u32, u32, u32, u32)]) -> (WindowState, Vec<PaneSpot>) {
        let mut s = WindowState::new(sx, sy, 0, 0);
        let spots: Vec<PaneSpot> = panes
            .iter()
            .enumerate()
            .map(|(i, &(xoff, yoff, sx, sy, active_point))| PaneSpot {
                id: PaneId(i as u32),
                xoff: xoff as i32,
                yoff: yoff as i32,
                sx,
                sy,
                active_point,
            })
            .collect();
        for spot in &spots {
            s.panes.push_back(spot.id);
            s.panes.z_push_back(spot.id);
        }
        (s, spots)
    }

    fn find(s: &WindowState, spots: &[PaneSpot], from: u32, dir: Direction, status: PaneStatus) -> Option<u32> {
        s.pane_in_direction(PaneId(from), dir, status, spots).map(|p| p.0)
    }

    fn ids(v: &[u32]) -> Vec<PaneId> {
        v.iter().map(|&i| PaneId(i)).collect()
    }

    /// A window with panes 0 to n - 1, 0 active.
    fn with_panes(n: u32) -> WindowState {
        let mut s = WindowState::new(80, 24, 0, 0);
        for i in 0..n {
            s.add_pane(PaneId(i), None, false, true, false);
        }
        s.set_active(PaneId(0), false);
        s
    }

    /// The events without `LeaveOtherStack`, which comes for every pane
    /// this window's stack does not hold, and without the layout's.
    fn changes(events: Vec<WindowEvent>) -> Vec<WindowEvent> {
        events
            .into_iter()
            .filter(|e| !matches!(e, WindowEvent::LeaveOtherStack(_) | WindowEvent::Layout(_)))
            .collect()
    }

    #[test]
    fn set_active_stacks_the_pane_before() {
        let mut s = with_panes(3);
        assert_eq!(s.set_active(PaneId(0), true), vec![]);
        assert_eq!(
            changes(s.set_active(PaneId(2), true)),
            vec![WindowEvent::ActiveChanged { active: PaneId(2), last: Some(PaneId(0)), notify: true }]
        );
        s.set_active(PaneId(1), false);
        assert_eq!(s.active, Some(PaneId(1)));
        assert_eq!(s.panes.stack(), ids(&[2, 0]).as_slice());
        // The pane made active leaves the stack.
        s.set_active(PaneId(0), false);
        assert_eq!(s.panes.stack(), ids(&[1, 2]).as_slice());
    }

    #[test]
    fn set_active_on_a_pane_from_elsewhere_looks_in_other_stacks() {
        let mut s = WindowState::new(80, 24, 0, 0);
        s.add_pane(PaneId(5), None, false, false, false);
        let events = s.set_active(PaneId(5), true);
        assert_eq!(events[0], WindowEvent::LeaveOtherStack(PaneId(5)));
    }

    #[test]
    fn add_pane_goes_beside_the_other_or_the_active_pane() {
        let mut s = with_panes(2);
        s.add_pane(PaneId(7), None, false, false, false);
        assert_eq!(s.panes.ids(), ids(&[0, 7, 1]).as_slice());
        s.add_pane(PaneId(8), Some(PaneId(1)), true, false, false);
        assert_eq!(s.panes.ids(), ids(&[0, 7, 8, 1]).as_slice());
        s.add_pane(PaneId(9), Some(PaneId(1)), true, true, false);
        s.add_pane(PaneId(10), Some(PaneId(1)), false, true, false);
        assert_eq!(s.panes.ids(), ids(&[9, 0, 7, 8, 1, 10]).as_slice());
    }

    #[test]
    fn a_floating_pane_goes_at_the_end_and_on_top() {
        let mut s = with_panes(2);
        s.add_pane(PaneId(7), None, false, false, true);
        assert_eq!(s.panes.ids(), ids(&[0, 1, 7]).as_slice());
        assert_eq!(s.panes.z_ids(), ids(&[7, 0, 1]).as_slice());
        // Before another pane it goes before it, as 3.8 does.
        s.add_pane(PaneId(8), Some(PaneId(1)), true, false, true);
        assert_eq!(s.panes.ids(), ids(&[0, 8, 1, 7]).as_slice());
        assert_eq!(s.panes.z_ids(), ids(&[8, 7, 0, 1]).as_slice());
    }

    #[test]
    fn a_modal_pane_keeps_the_focus_and_the_top() {
        let mut s = with_panes(2);
        s.set_active(PaneId(1), false);
        s.add_pane(PaneId(7), None, false, false, true);
        s.modal_last = s.active;
        s.modal = Some(PaneId(7));
        s.set_active(PaneId(7), false);
        // No other pane can be made active.
        assert_eq!(s.set_active(PaneId(0), true), vec![]);
        assert_eq!(s.active, Some(PaneId(7)));
        assert!(s.shown_for_select(PaneId(0)) && s.shown_for_select(PaneId(7)));
        // A new floating pane goes under it.
        s.add_pane(PaneId(8), None, false, false, true);
        assert_eq!(s.panes.z_ids(), ids(&[7, 8, 0, 1]).as_slice());
        // When it goes, the pane active before it is again.
        s.lose_pane(PaneId(7));
        s.panes.remove(PaneId(7));
        assert_eq!((s.active, s.modal, s.modal_last), (Some(PaneId(1)), None, None));
    }

    #[test]
    fn a_modal_pane_that_was_not_active_just_goes() {
        let mut s = with_panes(3);
        s.add_pane(PaneId(7), None, false, false, true);
        s.modal = Some(PaneId(7));
        s.modal_last = Some(PaneId(2));
        // The pane to go back to goes first.
        s.lose_pane(PaneId(2));
        s.panes.remove(PaneId(2));
        assert_eq!(s.modal_last, None);
        s.lose_pane(PaneId(7));
        assert_eq!((s.modal, s.modal_last), (None, None));
    }

    #[test]
    fn losing_the_active_pane_picks_the_last_then_the_neighbours() {
        let mut s = with_panes(4);
        s.set_active(PaneId(2), false);
        s.set_active(PaneId(3), false);
        // The stack is 2, 0: 2 takes 3's place.
        assert_eq!(
            changes(s.lose_pane(PaneId(3))),
            vec![WindowEvent::ActiveReplaced { active: PaneId(2), lost: PaneId(3) }]
        );
        s.panes.remove(PaneId(3));
        assert_eq!(s.panes.stack(), ids(&[0]).as_slice());
        s.lose_pane(PaneId(2));
        s.panes.remove(PaneId(2));
        assert_eq!(s.active, Some(PaneId(0)));
        // With an empty stack the pane before it, then the one after.
        s.lose_pane(PaneId(0));
        assert_eq!(s.active, Some(PaneId(1)));
        s.panes.remove(PaneId(0));
        let mut s = with_panes(3);
        s.set_active(PaneId(1), false);
        s.panes.stack_remove(PaneId(0));
        s.lose_pane(PaneId(1));
        assert_eq!(s.active, Some(PaneId(0)));
        // A pane that was not active leaves only the stack.
        let mut s = with_panes(3);
        s.set_active(PaneId(1), false);
        assert_eq!(s.lose_pane(PaneId(0)), vec![]);
        assert_eq!(s.active, Some(PaneId(1)));
        assert!(s.panes.stack().is_empty());
    }

    #[test]
    fn losing_the_only_pane_leaves_no_active_pane() {
        let mut s = with_panes(1);
        assert_eq!(s.lose_pane(PaneId(0)), vec![WindowEvent::LeaveOtherStack(PaneId(0))]);
        assert_eq!(s.active, None);
    }

    /// A window with panes 0 to n - 1 side by side in its layout, 0
    /// active.
    fn laid_out(n: u32) -> WindowState {
        let mut s = WindowState::new(80, 24, 0, 0);
        s.add_pane(PaneId(0), None, false, false, false);
        let _ = s.layout.init(PaneId(0), 80, 24);
        s.set_active(PaneId(0), false);
        for i in 1..n {
            let lc = s
                .layout
                .split_pane(PaneId(i - 1), crate::layout::LayoutType::LeftRight, -1, false, false, PaneStatus::Off)
                .expect("room");
            let _ = s.layout.assign_pane(lc, PaneId(i), false);
            s.add_pane(PaneId(i), Some(PaneId(i - 1)), false, false, false);
        }
        s
    }

    #[test]
    fn zoom_makes_the_pane_active_and_the_only_cell() {
        let mut s = laid_out(3);
        let events = changes(s.zoom(PaneId(2), &[]).expect("zooms"));
        assert!(s.zoomed);
        assert_eq!(s.active, Some(PaneId(2)));
        assert!(matches!(events[0], WindowEvent::ActiveChanged { active: PaneId(2), notify: true, .. }));
        assert!(matches!(events[1], WindowEvent::Zoomed { pane: PaneId(2), .. }));
        assert_eq!(s.layout.pane_cell(PaneId(0)), None);
        assert!(s.layout.saved_pane_cell(PaneId(0)).is_some());
        // Not twice.
        assert_eq!(s.zoom(PaneId(1), &[]), None);
        s.layout.check().unwrap();

        let events = s.unzoom(false).expect("unzooms");
        assert!(matches!(events[..], [WindowEvent::Unzoomed { notify: false, .. }]));
        assert!(!s.zoomed);
        assert!(s.layout.pane_cell(PaneId(0)).is_some());
        assert_eq!(s.unzoom(true), None);
        s.layout.check().unwrap();
    }

    /// `laid_out(2)` with floating panes 2 and 3 above them, 3 on top
    /// and active.
    fn with_floating() -> WindowState {
        let mut s = laid_out(2);
        for (i, x) in [(2, 10), (3, 40)] {
            let g = Geometry { sx: 20, sy: 6, xoff: x, yoff: 4 };
            let lc = s.layout.floating_pane(Some(PaneId(0)), g);
            let _ = s.layout.assign_pane(lc, PaneId(i), false);
            s.add_pane(PaneId(i), Some(PaneId(0)), false, false, true);
        }
        s.set_active(PaneId(3), false);
        s
    }

    #[test]
    fn a_zoom_hides_floating_panes_but_those_over_it() {
        let mut s = with_floating();
        // Pane 3 floats over the zoom and stays active; 2 is hidden.
        let over = [PaneId(3)];
        s.zoom(PaneId(1), &over).unwrap();
        assert_eq!(s.active, Some(PaneId(3)));
        assert!(s.active_is_over_zoom(&over));
        assert!(!s.active_is_over_zoom(&[]));
        assert!(s.is_floating(PaneId(3)));
        assert!(!s.is_visible(PaneId(2)) && !s.is_floating(PaneId(2)));
        assert_eq!(s.zoomed_pane(), Some(PaneId(1)));
        s.layout.check().unwrap();

        // It moves while zoomed and keeps the place after.
        let lc = s.layout.pane_cell(PaneId(3)).unwrap();
        s.layout.set_size(lc, 25, 6, 30, 2);
        s.unzoom(true).unwrap();
        let c = s.layout.cell(s.layout.pane_cell(PaneId(3)).unwrap()).unwrap();
        assert_eq!((c.sx, c.sy, c.xoff, c.yoff), (25, 6, 30, 2));
        assert!(s.is_floating(PaneId(2)));
        assert_eq!(s.zoomed_pane(), None);
        s.layout.check().unwrap();
        s.panes.check().unwrap();
    }

    #[test]
    fn a_zoomed_floating_pane_goes_below_and_comes_back_up() {
        let mut s = with_floating();
        assert_eq!(s.panes.z_ids(), [PaneId(3), PaneId(2), PaneId(0), PaneId(1)]);
        s.zoom(PaneId(2), &[]).unwrap();
        assert_eq!(s.active, Some(PaneId(2)));
        assert_eq!(s.panes.z_ids(), [PaneId(3), PaneId(0), PaneId(1), PaneId(2)]);
        assert_eq!(s.zoomed_pane(), Some(PaneId(2)));
        // Active, it goes back on top.
        s.unzoom(true).unwrap();
        assert_eq!(s.panes.z_ids(), [PaneId(2), PaneId(3), PaneId(0), PaneId(1)]);
        s.panes.check().unwrap();

        // Not active, it goes back above the tiled panes.
        let mut s = with_floating();
        s.zoom(PaneId(2), &[PaneId(3)]).unwrap();
        assert_eq!(s.active, Some(PaneId(3)));
        s.unzoom(true).unwrap();
        assert_eq!(s.panes.z_ids(), [PaneId(3), PaneId(2), PaneId(0), PaneId(1)]);
        s.layout.check().unwrap();
    }

    #[test]
    fn a_pane_floats_and_tiles_again() {
        let mut s = with_floating();
        let g = Geometry { sx: 30, sy: 10, xoff: 5, yoff: 3 };
        s.float_pane(PaneId(1), g, PaneStatus::Off);
        assert!(s.is_floating(PaneId(1)));
        assert_eq!(s.panes.z_ids()[0], PaneId(1));
        // Pane 0 takes the whole window.
        let c = s.layout.cell(s.layout.pane_cell(PaneId(0)).unwrap()).unwrap();
        assert_eq!((c.sx, c.sy), (80, 24));
        s.layout.check().unwrap();

        s.tile_pane(PaneId(1), PaneStatus::Off).unwrap();
        assert!(!s.is_floating(PaneId(1)));
        assert_eq!(s.panes.z_ids().last(), Some(&PaneId(1)));
        // It keeps where it floated, for the next float.
        let c = s.layout.cell(s.layout.pane_cell(PaneId(1)).unwrap()).unwrap();
        assert_eq!(c.fg, g);
        s.layout.check().unwrap();
        s.panes.check().unwrap();
    }

    #[test]
    fn floating_panes_restack() {
        let mut s = with_floating();
        let z = |s: &WindowState| s.panes.z_ids().to_vec();
        let (p0, p1, p2, p3) = (PaneId(0), PaneId(1), PaneId(2), PaneId(3));
        assert_eq!(z(&s), [p3, p2, p0, p1]);
        assert!(s.restack(p3, "back"));
        assert_eq!(z(&s), [p2, p3, p0, p1]);
        assert!(s.restack(p3, "forward"));
        assert_eq!(z(&s), [p3, p2, p0, p1]);
        // On top already: forward does nothing, forward-loop goes back.
        assert!(s.restack(p3, "forward"));
        assert_eq!(z(&s), [p3, p2, p0, p1]);
        assert!(s.restack(p3, "forward-loop"));
        assert_eq!(z(&s), [p2, p3, p0, p1]);
        // At the back of the floating panes: backward-loop comes to the top.
        assert!(s.restack(p3, "backward"));
        assert_eq!(z(&s), [p2, p3, p0, p1]);
        assert!(s.restack(p3, "backward-loop"));
        assert_eq!(z(&s), [p3, p2, p0, p1]);
        assert!(s.restack(p2, "front"));
        assert_eq!(z(&s), [p2, p3, p0, p1]);
        assert!(!s.restack(p2, "sideways"));

        s.set_zindex(p2, 1);
        assert_eq!(z(&s), [p3, p2, p0, p1]);
        s.set_zindex(p2, 0);
        assert_eq!(z(&s), [p2, p3, p0, p1]);
        s.set_zindex(p2, 9);
        assert_eq!(z(&s), [p3, p2, p0, p1]);
        s.panes.check().unwrap();
    }

    #[test]
    fn a_pop_zooms_the_pane_zoomed_before_under_a_pane_over_it() {
        let over = [PaneId(3)];
        let mut s = with_floating();
        s.zoom(PaneId(1), &over).unwrap();
        s.push_zoom(false, true).unwrap();
        assert_eq!(s.was_zoomed_pane, Some(PaneId(1)));
        s.pop_zoom(&over).unwrap();
        assert_eq!(s.zoomed_pane(), Some(PaneId(1)));
        assert_eq!(s.active, Some(PaneId(3)));
        // Without a pane over it, the active pane is zoomed.
        s.push_zoom(false, true).unwrap();
        s.pop_zoom(&[]).unwrap();
        assert_eq!(s.zoomed_pane(), Some(PaneId(3)));
        s.layout.check().unwrap();
    }

    #[test]
    fn making_a_hidden_pane_active_unzooms() {
        let mut s = laid_out(3);
        s.zoom(PaneId(0), &[]).unwrap();
        assert!(s.is_visible(PaneId(0)) && !s.is_visible(PaneId(1)));
        let events = changes(s.set_active(PaneId(1), true));
        assert!(matches!(events[0], WindowEvent::Unzoomed { notify: true, .. }));
        assert!(matches!(events[1], WindowEvent::ActiveChanged { active: PaneId(1), .. }));
        assert!(!s.zoomed && s.is_visible(PaneId(2)));
        s.layout.check().unwrap();
    }

    #[test]
    fn rotate_moves_the_order_the_cells_and_the_active_pane() {
        let mut s = laid_out(3);
        let cells: Vec<_> = (0..3).map(|i| s.layout.pane_cell(PaneId(i))).collect();
        s.set_active(PaneId(1), false);
        let (events, next) = s.rotate(true);
        assert_eq!(s.panes.ids(), ids(&[2, 0, 1]).as_slice());
        // Each pane takes the cell of the pane after it.
        assert_eq!(s.layout.pane_cell(PaneId(2)), cells[0]);
        assert_eq!(s.layout.pane_cell(PaneId(0)), cells[1]);
        assert_eq!(s.layout.pane_cell(PaneId(1)), cells[2]);
        assert_eq!(
            events,
            vec![WindowEvent::PanesMoved(vec![
                (PaneId(2), PaneId(0)),
                (PaneId(0), PaneId(1)),
                (PaneId(1), PaneId(2))
            ])]
        );
        // The pane before the active one.
        assert_eq!(next, PaneId(0));
        s.layout.check().unwrap();

        let (events, next) = s.rotate(false);
        assert_eq!(s.panes.ids(), ids(&[0, 1, 2]).as_slice());
        assert_eq!(s.layout.pane_cell(PaneId(0)), cells[0]);
        assert_eq!(
            events,
            vec![WindowEvent::PanesMoved(vec![
                (PaneId(2), PaneId(1)),
                (PaneId(1), PaneId(0)),
                (PaneId(0), PaneId(2))
            ])]
        );
        assert_eq!(next, PaneId(2));
        s.layout.check().unwrap();
    }

    #[test]
    fn swap_exchanges_places_and_cells() {
        let mut s = laid_out(4);
        let (c1, c3) = (s.layout.pane_cell(PaneId(1)), s.layout.pane_cell(PaneId(3)));
        s.swap_panes(PaneId(1), PaneId(3));
        assert_eq!(s.panes.ids(), ids(&[0, 3, 2, 1]).as_slice());
        assert_eq!((s.layout.pane_cell(PaneId(1)), s.layout.pane_cell(PaneId(3))), (c3, c1));
        s.layout.check().unwrap();
        // Neighbours, both ways round.
        s.swap_panes(PaneId(3), PaneId(2));
        assert_eq!(s.panes.ids(), ids(&[0, 2, 3, 1]).as_slice());
        s.swap_panes(PaneId(1), PaneId(0));
        assert_eq!(s.panes.ids(), ids(&[1, 2, 3, 0]).as_slice());
        s.layout.check().unwrap();
    }

    #[test]
    fn swap_across_windows_moves_each_pane_into_the_other() {
        let mut a = laid_out(2);
        let mut b = WindowState::new(80, 24, 0, 0);
        b.add_pane(PaneId(10), None, false, false, false);
        let _ = b.layout.init(PaneId(10), 80, 24);
        b.set_active(PaneId(10), false);
        let (ca, cb) = (a.layout.pane_cell(PaneId(1)), b.layout.pane_cell(PaneId(10)));
        let events = a.swap_panes_with(PaneId(1), &mut b, PaneId(10));
        assert_eq!(a.panes.ids(), ids(&[0, 10]).as_slice());
        assert_eq!(b.panes.ids(), ids(&[1]).as_slice());
        assert_eq!((a.layout.pane_cell(PaneId(10)), b.layout.pane_cell(PaneId(1))), (ca, cb));
        assert_eq!(a.layout.pane_cell(PaneId(1)), None);
        assert_eq!(events, vec![WindowEvent::PanesMoved(vec![(PaneId(1), PaneId(10)), (PaneId(10), PaneId(1))])]);
        a.layout.check().unwrap();
        b.layout.check().unwrap();
    }

    /// A cell split off `at` for a pane to join.
    fn cell_next_to(s: &mut WindowState, at: u32) -> LayoutCellId {
        s.layout
            .split_pane(PaneId(at), crate::layout::LayoutType::TopBottom, -1, false, false, PaneStatus::Off)
            .expect("room")
    }

    #[test]
    fn join_within_a_window_keeps_the_active_pane() {
        let mut s = laid_out(3);
        let events = s.take_pane(PaneId(0), false, PaneStatus::Off);
        // Only the layout: the pane is not lost.
        assert!(matches!(events[..], [WindowEvent::Layout(_)]));
        assert_eq!(s.panes.ids(), ids(&[1, 2]).as_slice());
        let lc = cell_next_to(&mut s, 2);
        s.join_in(PaneId(0), PaneId(2), false, lc);
        assert_eq!(s.panes.ids(), ids(&[1, 2, 0]).as_slice());
        assert_eq!(s.active, Some(PaneId(0)));
        check(&s).unwrap();
        let lc = cell_next_to(&mut s, 1);
        s.take_pane(PaneId(2), false, PaneStatus::Off);
        s.join_in(PaneId(2), PaneId(1), true, lc);
        assert_eq!(s.panes.ids(), ids(&[2, 1, 0]).as_slice());
        check(&s).unwrap();
    }

    #[test]
    fn join_across_windows_loses_the_pane_in_the_first() {
        let mut a = laid_out(3);
        a.set_active(PaneId(2), false);
        a.set_active(PaneId(1), false);
        let mut b = WindowState::new(80, 24, 0, 0);
        b.add_pane(PaneId(10), None, false, false, false);
        let _ = b.layout.init(PaneId(10), 80, 24);
        b.set_active(PaneId(10), false);
        let events = changes(a.take_pane(PaneId(1), true, PaneStatus::Off));
        // The pane active before it takes its place.
        assert_eq!(
            events,
            vec![WindowEvent::ActiveReplaced {
                active: PaneId(2),
                lost: PaneId(1)
            }]
        );
        assert!(matches!(a.take_pane(PaneId(0), true, PaneStatus::Off)[..], [WindowEvent::Layout(_)]));
        assert_eq!(a.panes.ids(), ids(&[2]).as_slice());
        check(&a).unwrap();
        let lc = cell_next_to(&mut b, 10);
        b.join_in(PaneId(1), PaneId(10), true, lc);
        assert_eq!(b.panes.ids(), ids(&[1, 10]).as_slice());
        assert_eq!(b.active, Some(PaneId(10)));
        check(&b).unwrap();
    }

    #[test]
    fn break_loses_the_pane_before_its_cell_closes() {
        let mut s = laid_out(3);
        s.set_active(PaneId(1), false);
        let events = changes(s.break_out(PaneId(1), PaneStatus::Off));
        // The pane active before it takes its place.
        assert_eq!(
            events,
            vec![WindowEvent::ActiveReplaced {
                active: PaneId(0),
                lost: PaneId(1)
            }]
        );
        assert!(matches!(s.break_out(PaneId(2), PaneStatus::Off).last(), Some(WindowEvent::Layout(_))));
        assert_eq!(s.panes.ids(), ids(&[0]).as_slice());
        check(&s).unwrap();
        let mut new = WindowState::new(80, 24, 0, 0);
        new.first_pane(PaneId(1));
        let _ = new.layout.init(PaneId(1), 80, 24);
        check(&new).unwrap();
    }

    #[test]
    fn the_last_pane_is_the_one_active_before_or_the_other_of_two() {
        let mut s = laid_out(3);
        assert_eq!(s.last_pane(), None);
        s.set_active(PaneId(2), false);
        assert_eq!(s.last_pane(), Some(PaneId(0)));
        let mut two = laid_out(2);
        assert_eq!(two.last_pane(), Some(PaneId(1)));
        two.set_active(PaneId(1), false);
        two.panes.stack_remove(PaneId(0));
        assert_eq!(two.last_pane(), Some(PaneId(0)));
        assert_eq!(laid_out(1).last_pane(), None);
    }

    #[test]
    fn neighbours_wrap_around() {
        let s = laid_out(3);
        assert_eq!(s.neighbour(PaneId(1), true), PaneId(2));
        assert_eq!(s.neighbour(PaneId(2), true), PaneId(0));
        assert_eq!(s.neighbour(PaneId(1), false), PaneId(0));
        assert_eq!(s.neighbour(PaneId(0), false), PaneId(2));
        assert_eq!(laid_out(1).neighbour(PaneId(0), true), PaneId(0));
    }

    #[test]
    fn presets_go_round() {
        let mut s = WindowState::new(80, 24, 0, 0);
        let n = LAYOUT_SETS.len();
        assert_eq!((s.next_preset(), s.previous_preset()), (0, n - 1));
        s.lastlayout = 0;
        assert_eq!((s.next_preset(), s.previous_preset()), (1, n - 1));
        s.lastlayout = (n - 1) as i32;
        assert_eq!((s.next_preset(), s.previous_preset()), (0, n - 2));
    }

    #[test]
    fn select_layout_picks_a_preset_a_string_or_nothing() {
        let mut s = laid_out(2);
        let tiled = lookup(b"tiled").expect("a preset");
        assert_eq!(s.pick_layout(Some(b"tiled"), false, None), LayoutPick::Preset(tiled));
        let text = CString::new("bb62,80x24,0,0,0").unwrap();
        assert_eq!(s.pick_layout(Some(text.as_bytes()), false, None), LayoutPick::Parse(text.clone()));
        // No name: the last preset, or nothing.
        assert_eq!(s.pick_layout(None, false, Some(&text)), LayoutPick::Nothing);
        s.lastlayout = 2;
        assert_eq!(s.pick_layout(None, false, None), LayoutPick::Preset(2));
        // -o parses what was kept, also a preset's name.
        let named = CString::new("tiled").unwrap();
        assert_eq!(s.pick_layout(None, true, Some(&named)), LayoutPick::Parse(named.clone()));
        assert_eq!(s.pick_layout(None, true, None), LayoutPick::Nothing);
        // What is kept is the layout before.
        assert_eq!(s.keep_old_layout(0, true), None);
        let kept = s.old_layout.clone().expect("a layout kept");
        assert!(kept.to_str().unwrap().contains("80x24"), "{kept:?}");
        assert_eq!(s.keep_old_layout(0, true), Some(kept));
    }

    #[test]
    fn a_window_of_one_pane_does_not_zoom() {
        let mut s = laid_out(1);
        assert_eq!(s.zoom(PaneId(0), &[]), None);
        assert!(!s.zoomed);
    }

    #[test]
    fn push_and_pop_zoom_again_the_active_pane() {
        let mut s = laid_out(3);
        s.zoom(PaneId(1), &[]).unwrap();
        // Unzoomed for the command, zoomed again after.
        assert!(s.push_zoom(false, true).is_some());
        assert!(s.was_zoomed && !s.zoomed);
        s.set_active(PaneId(2), false);
        let events = s.pop_zoom(&[]).expect("zooms again");
        assert!(matches!(events[..], [WindowEvent::Zoomed { pane: PaneId(2), .. }]));
        // Once only.
        assert!(!s.was_zoomed);
        // Without the flag nothing zooms again.
        assert!(s.push_zoom(false, false).is_some());
        assert_eq!(s.pop_zoom(&[]), None);
        // A window that was not zoomed is zoomed with always.
        assert_eq!(s.push_zoom(true, true), None);
        assert!(s.pop_zoom(&[]).is_some());
        assert!(s.zoomed);
    }

    #[test]
    fn a_size_changes_now_later_or_not_at_all() {
        let size = |sx, sy| Size { sx, sy, xpixel: 0, ypixel: 0 };
        let mut s = WindowState::new(80, 24, 0, 0);
        assert_eq!(s.size_change(None, true, false), SizeChange::Same);
        assert_eq!(s.size_change(Some(size(80, 24)), false, false), SizeChange::Same);
        // now resizes even to the same size.
        assert_eq!(s.size_change(Some(size(80, 24)), true, false), SizeChange::Now(size(80, 24)));
        assert_eq!(s.size_change(Some(size(90, 24)), false, true), SizeChange::Now(size(90, 24)));
        assert_eq!(s.size_change(Some(size(90, 24)), false, false), SizeChange::Later);
        assert!(s.resize_pending);
        assert_eq!((s.new_sx, s.new_sy), (90, 24));
        // While a resize waits, its size is the one compared.
        assert_eq!(s.size_change(Some(size(90, 24)), false, false), SizeChange::Same);
        assert_eq!(s.size_change(Some(size(80, 24)), false, false), SizeChange::Later);
        assert_eq!((s.new_sx, s.new_sy), (80, 24));
    }

    /// A small generator of numbers from a seed (xorshift), so the
    /// random test runs the same every time.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
    }

    /// What must hold after every operation: the active pane is in the
    /// list and not in the stack, the stack holds panes of the list once
    /// each, the layout hangs together, and the zoom flag agrees with
    /// the layout (zoomed: only the active pane has a cell, every pane
    /// has a saved one; not zoomed: every pane has a cell).
    fn check(s: &WindowState) -> Result<(), String> {
        s.panes.check()?;
        let panes = s.panes.ids();
        let active = s.active.ok_or("no active pane")?;
        if !panes.contains(&active) {
            return Err(format!("active {active:?} is not in the list"));
        }
        let stack = s.panes.stack();
        if stack.contains(&active) {
            return Err("the active pane is in the stack".into());
        }
        for (i, p) in stack.iter().enumerate() {
            if !panes.contains(p) || stack[..i].contains(p) {
                return Err(format!("stack {stack:?} against list {panes:?}"));
            }
        }
        s.layout.check()?;
        if s.zoomed != s.layout.saved_root().is_some() {
            return Err("zoomed and the layout disagree".into());
        }
        for &p in panes {
            let has_cell = s.layout.pane_cell(p).is_some();
            if s.zoomed && (has_cell != (p == active) || s.layout.saved_pane_cell(p).is_none()) {
                return Err(format!("zoomed on {active:?} and {p:?} has the wrong cells"));
            }
            if !s.zoomed && !has_cell {
                return Err(format!("{p:?} has no cell"));
            }
        }
        Ok(())
    }

    /// Random splits, kills, selections, zooms, pushed zooms, rotations,
    /// swaps, joins within the window and breaks as the commands do them (a split or kill unzooms first), checking the
    /// invariants after each. `WINDOW_STATE_SEEDS=n` runs more seeds.
    #[test]
    #[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
    fn random_operations_keep_the_window_whole() {
        let seeds: u64 = std::env::var("WINDOW_STATE_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(300);
        for seed in 1..=seeds {
            let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
            let (sx, sy) = (10 + rng.below(150) as u32, 5 + rng.below(45) as u32);
            let mut s = WindowState::new(sx, sy, 0, 0);
            s.add_pane(PaneId(0), None, false, false, false);
            let _ = s.layout.init(PaneId(0), sx, sy);
            s.set_active(PaneId(0), false);
            let mut next = 1;
            for step in 0..80 {
                let pick = |rng: &mut Rng, s: &WindowState| {
                    let panes = s.panes.ids();
                    panes[rng.below(panes.len() as u64) as usize]
                };
                let what = rng.below(11);
                match what {
                    0 | 1 => {
                        let _ = s.unzoom(true);
                        let at = pick(&mut rng, &s);
                        let type_ = if rng.below(2) == 0 {
                            crate::layout::LayoutType::LeftRight
                        } else {
                            crate::layout::LayoutType::TopBottom
                        };
                        let (before, full) = (rng.below(3) == 0, rng.below(5) == 0);
                        if let Some(lc) = s.layout.split_pane(at, type_, -1, before, full, PaneStatus::Off) {
                            let new = PaneId(next);
                            next += 1;
                            s.add_pane(new, Some(at), before, full, false);
                            let _ = s.layout.assign_pane(lc, new, false);
                            if rng.below(2) == 0 {
                                s.set_active(new, true);
                            }
                        }
                    }
                    2 if s.panes.len() > 1 => {
                        let _ = s.unzoom(true);
                        let gone = pick(&mut rng, &s);
                        let _ = s.layout.close_pane(gone, PaneStatus::Off);
                        s.lose_pane(gone);
                        s.panes.remove(gone);
                    }
                    3 => {
                        let to = pick(&mut rng, &s);
                        s.set_active(to, true);
                    }
                    4 => {
                        let to = pick(&mut rng, &s);
                        let _ = s.zoom(to, &[]);
                    }
                    5 => {
                        let _ = s.unzoom(true);
                    }
                    6 => {
                        // rotate-window unzooms for the move.
                        let _ = s.push_zoom(false, rng.below(2) == 0);
                        let (_, next) = s.rotate(rng.below(2) == 0);
                        s.set_active(next, true);
                        let _ = s.pop_zoom(&[]);
                    }
                    7 => {
                        let _ = s.push_zoom(false, rng.below(2) == 0);
                        let (a, b) = (pick(&mut rng, &s), pick(&mut rng, &s));
                        if a != b {
                            s.swap_panes(a, b);
                            s.set_active(b, true);
                        }
                        let _ = s.pop_zoom(&[]);
                    }
                    8 if s.panes.len() > 1 => {
                        // join-pane within the window unzooms first.
                        let _ = s.unzoom(true);
                        let (a, b) = (pick(&mut rng, &s), pick(&mut rng, &s));
                        if a != b {
                            let type_ = if rng.below(2) == 0 {
                                crate::layout::LayoutType::LeftRight
                            } else {
                                crate::layout::LayoutType::TopBottom
                            };
                            let before = rng.below(2) == 0;
                            if let Some(lc) = s.layout.split_pane(b, type_, -1, before, false, PaneStatus::Off) {
                                s.take_pane(a, false, PaneStatus::Off);
                                s.join_in(a, b, before, lc);
                                s.set_active(a, true);
                            }
                        }
                    }
                    9 if s.panes.len() > 1 => {
                        let _ = s.unzoom(true);
                        let gone = pick(&mut rng, &s);
                        s.break_out(gone, PaneStatus::Off);
                    }
                    _ => {
                        let _ = s.push_zoom(rng.below(2) == 0, rng.below(2) == 0);
                        let to = pick(&mut rng, &s);
                        s.set_active(to, true);
                        let _ = s.pop_zoom(&[]);
                    }
                }
                if let Err(e) = check(&s) {
                    panic!("seed {seed} step {step} after {what}: {e}");
                }
            }
        }
    }

    #[test]
    fn resize_keeps_pixels_it_is_not_given() {
        let mut s = WindowState::new(80, 24, 10, 20);
        s.resize(100, 30, None, Some(16));
        assert_eq!((s.sx, s.sy, s.xpixel, s.ypixel), (100, 30, 10, 16));
        assert_eq!((s.manual_sx, s.manual_sy), (80, 24));
    }


    #[test]
    fn side_by_side_panes_find_each_other_and_wrap() {
        // 0 | 1 in a window of 81 columns.
        let (s, spots) = window(81, 24, &[(0, 0, 40, 24, 1), (41, 0, 40, 24, 2)]);
        assert_eq!(find(&s, &spots, 0, Direction::Right, PaneStatus::Off), Some(1));
        assert_eq!(find(&s, &spots, 1, Direction::Left, PaneStatus::Off), Some(0));
        // At the edge they look along the other edge.
        assert_eq!(find(&s, &spots, 1, Direction::Right, PaneStatus::Off), Some(0));
        assert_eq!(find(&s, &spots, 0, Direction::Left, PaneStatus::Off), Some(1));
        // A pane is never its own neighbour.
        assert_eq!(find(&s, &spots, 0, Direction::Up, PaneStatus::Off), None);
        assert_eq!(find(&s, &spots, 0, Direction::Down, PaneStatus::Off), None);
    }

    #[test]
    fn the_pane_active_last_wins_and_the_first_on_a_tie() {
        // 0 on top, 1 and 2 below it side by side.
        let (s, spots) = window(81, 24, &[(0, 0, 81, 12, 0), (0, 13, 40, 11, 3), (41, 13, 40, 11, 5)]);
        assert_eq!(find(&s, &spots, 0, Direction::Down, PaneStatus::Off), Some(2));
        assert_eq!(find(&s, &spots, 0, Direction::Up, PaneStatus::Off), Some(2));
        let (s, spots) = window(81, 24, &[(0, 0, 81, 12, 0), (0, 13, 40, 11, 4), (41, 13, 40, 11, 4)]);
        assert_eq!(find(&s, &spots, 0, Direction::Down, PaneStatus::Off), Some(1));
        assert_eq!(find(&s, &spots, 2, Direction::Up, PaneStatus::Off), Some(0));
    }

    #[test]
    fn a_pane_must_overlap_along_the_side() {
        // 0 is top left, 1 bottom right, 2 bottom left. 1 starts at
        // column 40, one past 0's last column, and still counts: C
        // compares with the left edge plus the width.
        let (s, spots) = window(81, 24, &[(0, 0, 40, 12, 0), (40, 13, 41, 11, 9), (0, 13, 39, 11, 1)]);
        assert_eq!(find(&s, &spots, 0, Direction::Down, PaneStatus::Off), Some(1));
        // One column further it does not.
        let (s, spots) = window(81, 24, &[(0, 0, 40, 12, 0), (41, 13, 40, 11, 9), (0, 13, 40, 11, 1)]);
        assert_eq!(find(&s, &spots, 0, Direction::Down, PaneStatus::Off), Some(2));
    }

    #[test]
    fn border_status_lines_move_the_wrapping_edge() {
        // With status top the panes start on row 1.
        let (s, spots) = window(80, 25, &[(0, 1, 80, 11, 0), (0, 13, 80, 12, 1)]);
        assert_eq!(find(&s, &spots, 0, Direction::Up, PaneStatus::Top), Some(1));
        assert_eq!(find(&s, &spots, 1, Direction::Down, PaneStatus::Top), Some(0));
        assert_eq!(find(&s, &spots, 0, Direction::Down, PaneStatus::Top), Some(1));
        // With status bottom the last row is a status line.
        let (s, spots) = window(80, 25, &[(0, 0, 80, 11, 0), (0, 12, 80, 12, 1)]);
        assert_eq!(find(&s, &spots, 0, Direction::Up, PaneStatus::Bottom), Some(1));
        assert_eq!(find(&s, &spots, 1, Direction::Down, PaneStatus::Bottom), Some(0));
    }
}
