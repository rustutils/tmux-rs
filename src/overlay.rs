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
//! window since 3.8 (`src/menu/mod.rs`) and display-panes is a pane mode
//! (`src/window_panes/mod.rs`).
//!
//! C keeps six callbacks and a void pointer in the client for this
//! (`overlay_check`, `_mode`, `_draw`, `_key`, `_free` and `_resize`). Here the
//! client holds one [`ClientOverlay`], and the functions below do what
//! each callback did. A popup cuts what is under it, has its own cursor,
//! takes keys and follows a resize.

use std::ptr::NonNull;

use crate::popup::{
    PopupData, popup_check_cb, popup_draw_cb, popup_free_cb, popup_key_cb, popup_mode_cb,
    popup_resize_cb,
};
use crate::server_client::client_from_id;
use crate::tty_cmd::Overlay;
use crate::window_visible::VisibleRanges;
use crate::{Client, ClientId, KeyEvent, Screen};

/// What lies over a client's windows, held by the client until
/// [`overlay_free`] closes it.
pub enum ClientOverlay {
    /// A popup with a program in it (display-popup, the buffer editor).
    Popup(Box<PopupData>),
}

/// The popup over client `c`, if it has one. The pointer is the box's,
/// valid while the client keeps the overlay: the popup's functions may
/// close it, so it is not kept across one.
///
/// # Safety
/// `c` must be a valid client.
unsafe fn overlay_of(c: *mut Client) -> Option<NonNull<PopupData>> {
    unsafe {
        match (*c).overlay.as_mut()? {
            ClientOverlay::Popup(pd) => Some(NonNull::from(&mut **pd)),
        }
    }
}

/// The popup that client `cid` has open, None when the client has gone
/// or its overlay is not a popup.
///
/// # Safety
/// The clients in the registry must be valid.
pub(crate) unsafe fn client_popup(cid: ClientId) -> Option<*mut PopupData> {
    unsafe {
        overlay_of(client_from_id(cid)?).map(NonNull::as_ptr)
    }
}

/// What client `c`'s overlay leaves visible, as the drawing code asks
/// for it: None when nothing on the client cuts what is drawn.
///
/// # Safety
/// `c` must be a valid client.
pub(crate) unsafe fn overlay_cut(c: *mut Client) -> Option<OverlayCut> {
    unsafe {
        overlay_of(c).map(OverlayCut::Popup)
    }
}

/// Something that cuts what is drawn under it, as an [`Overlay`] for
/// the terminal writer. It is made for one drawing step and must not be
/// kept across a call that may close what it points to.
#[derive(Clone, Copy)]
pub(crate) enum OverlayCut {
    /// A popup.
    Popup(NonNull<PopupData>),
}

impl Overlay for OverlayCut {
    fn visible(&self, px: u32, py: u32, nx: u32, r: &mut VisibleRanges) {
        // SAFETY: a cut is made for one drawing step, while the popup
        // is open, and the check reads only its place and size.
        unsafe {
            match *self {
                Self::Popup(pd) => popup_check_cb(pd.as_ptr(), px, py, nx, r),
            }
        }
    }
}

/// The parts of `nx` cells from `px` on row `py` of client `c` that its
/// overlay leaves visible (`tty_check_overlay_range`): all of them
/// without an overlay that cuts.
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn overlay_visible(c: *mut Client, px: u32, py: u32, nx: u32, r: &mut VisibleRanges) {
    unsafe {
        match overlay_cut(c) {
            Some(cut) => cut.visible(px, py, nx, r),
            None => r.set_whole(px, nx),
        }
    }
}

/// The screen whose mode the terminal takes while client `c`'s overlay
/// is open, with the cursor's place on the terminal (`overlay_mode`).
/// None without an overlay or for one without a cursor.
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn overlay_mode(c: *mut Client) -> Option<(*mut Screen, u32, u32)> {
    unsafe {
        let (mut cx, mut cy) = (0, 0);
        let s = popup_mode_cb(overlay_of(c)?.as_ptr(), &mut cx, &mut cy);
        Some((s, cx, cy))
    }
}

/// Draws the overlay of client `c` (`overlay_draw`).
///
/// # Safety
/// `c` must be a valid client with a session.
pub unsafe fn overlay_draw(c: *mut Client) {
    unsafe {
        if let Some(pd) = overlay_of(c) {
            popup_draw_cb(c, pd.as_ptr());
        }
    }
}

/// Passes a key to the overlay of client `c` (`overlay_key`): None when
/// there is no overlay or it takes no keys, else 0 when the overlay used
/// the key and stays, 1 when it is to close, and anything else when it
/// is to close and the key goes on.
///
/// # Safety
/// `c` must be a valid client with a session and `event` a valid event.
pub unsafe fn overlay_key(c: *mut Client, event: *mut KeyEvent) -> Option<i32> {
    unsafe {
        Some(popup_key_cb(c, overlay_of(c)?.as_ptr(), event))
    }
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

/// Tells the overlay of client `c` that the client changed its size
/// (`overlay_resize`). Returns false when the overlay does not follow a
/// resize and is to be cleared.
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn overlay_resize(c: *mut Client) -> bool {
    unsafe {
        match overlay_of(c) {
            Some(pd) => {
                popup_resize_cb(pd.as_ptr());
                true
            }
            None => false,
        }
    }
}
