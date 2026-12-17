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
//! Mouse events: the buttons and modifiers of a mouse report, and the
//! event a mouse key carries, with what a command made of a drag.

use crate::keys::codes::KeyCode;
use crate::session::SessionId;
use crate::tty::keys::parser::MouseReport;
use crate::window::{PaneId, WindowId};

pub const MOUSE_MASK_BUTTONS: u32 = 195;
pub const MOUSE_MASK_SHIFT: u32 = 4;
pub const MOUSE_MASK_META: u32 = 8;
pub const MOUSE_MASK_CTRL: u32 = 16;
pub const MOUSE_MASK_DRAG: u32 = 32;
pub const MOUSE_MASK_MODIFIERS: u32 = MOUSE_MASK_SHIFT | MOUSE_MASK_META | MOUSE_MASK_CTRL;

// Mouse wheel type.
pub const MOUSE_WHEEL_UP: u32 = 64;
pub const MOUSE_WHEEL_DOWN: u32 = 65;

// Mouse button type.
pub const MOUSE_BUTTON_1: u32 = 0;
pub const MOUSE_BUTTON_2: u32 = 1;
pub const MOUSE_BUTTON_3: u32 = 2;
pub const MOUSE_BUTTON_6: u32 = 66;
pub const MOUSE_BUTTON_7: u32 = 67;
pub const MOUSE_BUTTON_8: u32 = 128;
pub const MOUSE_BUTTON_9: u32 = 129;
pub const MOUSE_BUTTON_10: u32 = 130;
pub const MOUSE_BUTTON_11: u32 = 131;

// Mouse helpers.
#[expect(non_snake_case)]
#[inline]
pub fn MOUSE_BUTTONS(b: u32) -> u32 {
    b & MOUSE_MASK_BUTTONS
}
#[expect(non_snake_case)]
#[inline]
pub fn MOUSE_WHEEL(b: u32) -> bool {
    ((b) & MOUSE_MASK_BUTTONS) == MOUSE_WHEEL_UP || ((b) & MOUSE_MASK_BUTTONS) == MOUSE_WHEEL_DOWN
}
#[expect(non_snake_case)]
#[inline]
pub fn MOUSE_DRAG(b: u32) -> bool {
    b & MOUSE_MASK_DRAG != 0
}
#[expect(non_snake_case)]
#[inline]
pub fn MOUSE_RELEASE(b: u32) -> bool {
    b & MOUSE_MASK_BUTTONS == 3
}

/// A mouse event: the report as the terminal sent it, and what the
/// classification (`server_client_check_mouse`) worked out from it.
#[derive(Copy, Clone, Default)]
pub struct MouseEvent {
    /// Whether this event came from the mouse (a key event without one
    /// has a default, invalid event).
    pub valid: bool,
    /// A double click from the click timer, which a pane must not get
    /// as a report.
    pub ignore: bool,

    /// The key the event became.
    pub key: KeyCode,

    /// The report: where and which buttons, and the report before it.
    pub report: MouseReport,

    /// Where the status line was: its first row (-1 for none) and how
    /// many rows it has.
    pub statusat: i32,
    pub statuslines: u32,

    /// The client's view of the window: its offset.
    pub ox: u32,
    pub oy: u32,

    /// The session, window and pane the event is for.
    pub s: Option<SessionId>,
    pub w: Option<WindowId>,
    pub wp: Option<PaneId>,
}

/// What a mouse drag does once a command took it over (C's
/// `mouse_drag_update` and `mouse_drag_release` callbacks).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseDrag {
    /// resize-pane -M: moves the border under the mouse.
    ResizePane,
    /// Copy mode's selection follows the mouse and ends at the release.
    CopySelection,
    /// resize-pane -M on a floating pane: a border or corner resizes
    /// it, its top border moves it.
    ResizeFloating,
    /// move-pane -M: the floating pane follows the mouse.
    MoveFloating,
    /// new-pane -M: the new floating pane spans from where the drag
    /// started to the mouse.
    NewPane,
}
