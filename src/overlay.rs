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

//! What lies over a client's windows: a popup, a menu, or the pane
//! numbers of display-panes.
//!
//! C keeps six callbacks and a void pointer in the client for this
//! (`overlay_check`, `_mode`, `_draw`, `_key`, `_free` and `_resize`). Here the
//! client holds one [`ClientOverlay`], and the functions below do what
//! each callback did, by kind:
//!
//! | kind          | cuts what is under it | cursor | keys        | resize    |
//! |---------------|-----------------------|--------|-------------|-----------|
//! | popup         | yes                   | its own| yes         | follows   |
//! | menu          | no                    | its own| yes         | closes    |
//! | display-panes | no                    | hidden | without -N  | closes    |
//!
//! An overlay that cuts nothing freezes the terminal (`TTY_FREEZE`): what
//! the panes write is not drawn while it is open, and the overlay is
//! drawn over the last redraw.

use crate::cmd_::cmd_display_panes::{
    cmd_display_panes_data, cmd_display_panes_draw, cmd_display_panes_free, cmd_display_panes_key,
};
use crate::tty_cmd::Overlay;
use crate::*;

/// What lies over a client's windows. The value in the client owns the
/// data, which [`overlay_free`] frees when the overlay is cleared.
/// Copies are only for reaching the data while the client keeps it.
#[derive(Clone, Copy)]
pub enum ClientOverlay {
    /// A popup with a program in it (display-popup, the buffer editor).
    Popup(NonNull<popup_data>),
    /// A menu (display-menu, the menus of the modes).
    Menu(NonNull<menu_data>),
    /// The pane numbers of display-panes. `keys` is false with -N: then
    /// the first key closes it and goes on as usual.
    DisplayPanes {
        data: NonNull<cmd_display_panes_data<'static>>,
        keys: bool,
    },
}

impl ClientOverlay {
    /// Whether the overlay cuts what is drawn under it. Only a popup
    /// does, the others freeze the terminal instead.
    pub fn cuts(self) -> bool {
        matches!(self, Self::Popup(_))
    }

    /// Whether the overlay has a cursor of its own. Without one the
    /// terminal's cursor is hidden while it is open.
    pub fn has_cursor(self) -> bool {
        !matches!(self, Self::DisplayPanes { .. })
    }
}

/// A copy of the overlay of client `c`, to reach its data.
///
/// # Safety
/// `c` must be a valid client.
unsafe fn overlay_of(c: *mut client) -> Option<ClientOverlay> {
    unsafe { (*c).overlay }
}

/// The popup that client `cid` has open, None when the client has gone
/// or its overlay is not a popup.
///
/// # Safety
/// The clients in the registry must be valid.
pub(crate) unsafe fn client_popup(cid: ClientId) -> Option<*mut popup_data> {
    unsafe {
        match overlay_of(client_from_id(cid)?)? {
            ClientOverlay::Popup(pd) => Some(pd.as_ptr()),
            _ => None,
        }
    }
}

/// What client `c`'s overlay leaves visible, as the drawing code asks
/// for it: None when nothing on the client cuts what is drawn.
///
/// # Safety
/// `c` must be a valid client.
pub(crate) unsafe fn overlay_cut(c: *mut client) -> Option<OverlayCut> {
    unsafe {
        match overlay_of(c)? {
            ClientOverlay::Popup(pd) => Some(OverlayCut::Popup(pd)),
            ClientOverlay::Menu(_) | ClientOverlay::DisplayPanes { .. } => None,
        }
    }
}

/// What lies over the lines of popup `pd` itself: its menu, if one is
/// open. A popup does not cut its own lines.
///
/// # Safety
/// `pd` must be a valid popup.
pub(crate) unsafe fn popup_own_cut(pd: *mut popup_data) -> Option<OverlayCut> {
    unsafe { NonNull::new((*pd).md).map(OverlayCut::Menu) }
}

/// Something that cuts what is drawn under it, as an [`Overlay`] for
/// the terminal writer. It is made for one drawing step and must not be
/// kept across a call that may close what it points to.
#[derive(Clone, Copy)]
pub(crate) enum OverlayCut {
    /// A popup and the menu it may have open.
    Popup(NonNull<popup_data>),
    /// A popup's menu, over the popup's own lines.
    Menu(NonNull<menu_data>),
}

impl Overlay for OverlayCut {
    fn visible(&self, px: u32, py: u32, nx: u32, r: &mut VisibleRanges) {
        // SAFETY: a cut is made for one drawing step, while the popup
        // or menu is open, and the checks read only their place and
        // size.
        unsafe {
            match *self {
                Self::Popup(pd) => popup_check_cb(pd.as_ptr(), px, py, nx, r),
                Self::Menu(md) => menu_check_cb(md.as_ptr(), px, py, nx, r),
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
pub unsafe fn overlay_visible(c: *mut client, px: u32, py: u32, nx: u32, r: &mut VisibleRanges) {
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
pub unsafe fn overlay_mode(c: *mut client) -> Option<(*mut screen, u32, u32)> {
    unsafe {
        let (mut cx, mut cy) = (0, 0);
        let s = match overlay_of(c)? {
            ClientOverlay::Popup(pd) => popup_mode_cb(pd.as_ptr(), &mut cx, &mut cy),
            ClientOverlay::Menu(md) => menu_mode_cb(md.as_ptr(), &mut cx, &mut cy),
            ClientOverlay::DisplayPanes { .. } => return None,
        };
        Some((s, cx, cy))
    }
}

/// Draws the overlay of client `c` (`overlay_draw`).
///
/// # Safety
/// `c` must be a valid client with a session.
pub unsafe fn overlay_draw(c: *mut client) {
    unsafe {
        match overlay_of(c) {
            Some(ClientOverlay::Popup(pd)) => popup_draw_cb(c, pd.as_ptr()),
            Some(ClientOverlay::Menu(md)) => menu_draw_cb(c, md.as_ptr()),
            Some(ClientOverlay::DisplayPanes { .. }) => cmd_display_panes_draw(c),
            None => (),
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
pub unsafe fn overlay_key(c: *mut client, event: *mut key_event) -> Option<i32> {
    unsafe {
        match overlay_of(c)? {
            ClientOverlay::Popup(pd) => Some(popup_key_cb(c, pd.as_ptr(), event)),
            ClientOverlay::Menu(md) => Some(menu_key_cb(c, md.as_ptr(), event)),
            ClientOverlay::DisplayPanes { data, keys: true } => {
                Some(cmd_display_panes_key(c, data.as_ptr(), event))
            }
            ClientOverlay::DisplayPanes { keys: false, .. } => None,
        }
    }
}

/// Frees `overlay`, which a client held until now (`overlay_free`).
///
/// # Safety
/// `overlay` must have been taken out of the client that held it.
pub unsafe fn overlay_free(overlay: ClientOverlay) {
    unsafe {
        match overlay {
            ClientOverlay::Popup(pd) => popup_free_cb(pd.as_ptr()),
            ClientOverlay::Menu(md) => menu_free_cb(md.as_ptr()),
            ClientOverlay::DisplayPanes { data, .. } => cmd_display_panes_free(data.as_ptr()),
        }
    }
}

/// Tells the overlay of client `c` that the client changed its size
/// (`overlay_resize`). Returns false when the overlay does not follow a
/// resize and is to be cleared.
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn overlay_resize(c: *mut client) -> bool {
    unsafe {
        match overlay_of(c) {
            Some(ClientOverlay::Popup(pd)) => {
                popup_resize_cb(pd.as_ptr());
                true
            }
            _ => false,
        }
    }
}
