// Copyright (c) 2007 Nicholas Marriott <nicholas.marriott@gmail.com>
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

//! What lies over a client's windows: a popup. A menu belongs to its
//! window since 3.8 (`src/menu.rs`) and display-panes is a pane mode
//! (`src/modes/panes.rs`).
//!
//! C keeps six callbacks and a void pointer in the client for this
//! (`overlay_check`, `_mode`, `_draw`, `_key`, `_free` and `_resize`). Here the
//! client holds one [`ClientOverlay`], and the functions below do what
//! each callback did. A popup cuts what is under it, has its own cursor,
//! takes keys and follows a resize.

use crate::keys::codes::KeyEvent;
use crate::popup::geometry::PopupGeometry;
use crate::popup::{PopupData, popup_free_cb};
use crate::screen::Screen;
use crate::server::client::{Client, ClientId};
use crate::tty::cmd::Overlay;
use crate::window::visible::VisibleRanges;
use crate::server::state::client_overlay_ptr;

pub mod ops;
pub mod placement;

/// What lies over a client's windows, held by the client until
/// [`overlay_free`] closes it.
pub enum ClientOverlay {
    /// A popup with a program in it (display-popup, the buffer editor).
    Popup(Box<PopupData>),
}

/// The popup over client `cid`, if the client is there and has one.
///
/// # Safety
/// The popup is the client's, borrowed for as long as the caller says: it
/// is not kept across a call that may close the popup or reach the
/// client's overlay again. The popup is in a box of its own, so the
/// client itself may be borrowed while the popup is.
unsafe fn overlay_of<'a>(cid: ClientId) -> Option<&'a mut PopupData> {
    unsafe {
        match (*client_overlay_ptr(cid)?).as_mut()? {
            ClientOverlay::Popup(pd) => Some(&mut **pd),
        }
    }
}

/// The popup that client `cid` has open, None when the client has gone
/// or its overlay is not a popup.
///
/// # Safety
/// The clients in the registry must be valid. The popup is not kept
/// across a call that may close it.
pub(crate) unsafe fn client_popup<'a>(cid: ClientId) -> Option<&'a PopupData> {
    unsafe {
        match (*client_overlay_ptr(cid)?).as_ref()? {
            ClientOverlay::Popup(pd) => Some(&**pd),
        }
    }
}

/// What client `c`'s overlay leaves visible, as the drawing code asks
/// for it: None when nothing on the client cuts what is drawn.
pub(crate) fn overlay_cut(c: &Client) -> Option<OverlayCut> {
    match c.overlay.as_ref()? {
        ClientOverlay::Popup(pd) => Some(OverlayCut::Popup(pd.geo)),
    }
}

/// Something that cuts what is drawn under it, as an [`Overlay`] for
/// the terminal writer: a copy of its place and size, made for one
/// drawing step.
#[derive(Clone, Copy)]
pub(crate) enum OverlayCut {
    /// A popup.
    Popup(PopupGeometry),
}

impl Overlay for OverlayCut {
    fn visible(&self, px: u32, py: u32, nx: u32, r: &mut VisibleRanges) {
        match self {
            Self::Popup(geo) => geo.visible(px, py, nx, r),
        }
    }
}

/// The parts of `nx` cells from `px` on row `py` of client `c` that its
/// overlay leaves visible (`tty_check_overlay_range`): all of them
/// without an overlay that cuts.
pub fn overlay_visible(c: &Client, px: u32, py: u32, nx: u32, r: &mut VisibleRanges) {
    match overlay_cut(c) {
        Some(cut) => cut.visible(px, py, nx, r),
        None => r.set_whole(px, nx),
    }
}

/// The screen whose mode the terminal takes while client `c`'s overlay
/// is open, with the cursor's place on the terminal (`overlay_mode`).
/// None without an overlay or for one without a cursor. The screen is
/// the overlay's, valid while the client keeps it.
pub fn overlay_mode(c: &Client) -> Option<(*const Screen, u32, u32)> {
    match c.overlay.as_ref()? {
        ClientOverlay::Popup(pd) => {
            let (s, cx, cy) = pd.mode_screen();
            Some((s, cx, cy))
        }
    }
}

/// Draws the overlay of client `cid` (`overlay_draw`).
///
/// # Safety
/// The client must have a session.
pub unsafe fn overlay_draw(cid: ClientId) {
    unsafe {
        if let Some(pd) = overlay_of(cid) {
            pd.draw(cid);
        }
    }
}

/// Passes a key to the overlay of client `cid` (`overlay_key`): None when
/// there is no overlay or it takes no keys, else 0 when the overlay used
/// the key and stays, 1 when it is to close, and anything else when it
/// is to close and the key goes on.
///
/// # Safety
/// The client must have a session.
pub unsafe fn overlay_key(cid: ClientId, event: &KeyEvent) -> Option<i32> {
    unsafe { Some(overlay_of(cid)?.key(event)) }
}

/// Frees `overlay`, which a client held until now (`overlay_free`).
///
/// # Safety
/// The popup's client must be valid.
pub unsafe fn overlay_free(overlay: ClientOverlay) {
    unsafe {
        match overlay {
            ClientOverlay::Popup(pd) => popup_free_cb(pd),
        }
    }
}

/// Tells the overlay of client `cid` that the client changed its size
/// (`overlay_resize`). Returns false when the overlay does not follow a
/// resize and is to be cleared.
///
/// # Safety
/// The popup's program must be valid.
pub unsafe fn overlay_resize(cid: ClientId) -> bool {
    unsafe {
        match overlay_of(cid) {
            Some(pd) => {
                pd.resize();
                true
            }
            None => false,
        }
    }
}
