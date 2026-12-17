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

//! What a client remembers about the mouse, and how a mouse report
//! becomes a key (`server_client_check_mouse`).
//!
//! The path of a mouse report: `tty/keys.rs` reads it from the terminal
//! (the parser's `MouseReport`) and queues it as a `KEYC_MOUSE` key
//! whose event holds the report. When the key runs, the adapter in
//! `server/client.rs` collects a [`MouseView`] (the status line and its
//! ranges, the client's view of the window, the panes) and calls
//! [`ClientMouse::classify`]. That works out what happened (a press, a
//! second or third click, a release, a drag, the wheel, motion), where
//! (a [`MouseLocation`] with the session, window and pane, written into
//! the event) and returns the key (`MouseDown1Pane` and so on) in a
//! [`MouseOutcome`] with what the adapter must do: the click timer, the
//! end of a drag a command took over, focus-follows-mouse. The key then
//! goes through the key tables as any key does (`client_keys.rs`).
//!
//! A click starts a timer. A press before it fires is a second click,
//! and one after that a triple click. When the timer fires after a
//! second click, the adapter sends the event of that click again as a
//! `KEYC_DOUBLECLICK` key, which becomes `DoubleClick1Pane` and so on.

#![forbid(unsafe_code)]

use crate::keys::codes::{
    KEYC_CTRL, KEYC_META, KEYC_SHIFT, KEYC_UNKNOWN, KeyCode, KeyType, Keyc, MouseLocation,
    mouse_key_at,
};
use crate::session::SessionId;
use crate::window::border::PaneStatus;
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
    pub report: crate::tty::keys::parser::MouseReport,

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

/// Where the click sequence is: the timer of a click runs until it
/// fires or the next press.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Click {
    /// No click is waiting.
    #[default]
    None,
    /// One click: the next press is a second click (3.8's
    /// `CLIENT_DOUBLECLICK`).
    One,
    /// A second click: the next press is a triple click, and the timer
    /// fires a double click (3.8's `CLIENT_TRIPLECLICK`).
    Two,
}

/// A location as 3.8 works it out: the number of a [`MouseLocation`],
/// or a number past them. 3.8 adds a range's argument to Control0
/// without a check for a range on a pane status line, and gives a point
/// that is neither in a pane nor on a border `NOWHERE`. Such keys have
/// no name and match no binding.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Loc(u64);

impl Loc {
    /// 3.8's `KEYC_MOUSE_LOCATION_NOWHERE`, after Control9.
    const NOWHERE: Loc = Loc(MouseLocation::Control9 as u64 + 1);

    const fn of(location: MouseLocation) -> Loc {
        Loc(location as u64)
    }

    /// Control0 plus `n`.
    fn control(n: u32) -> Loc {
        Loc(MouseLocation::Control0 as u64 + u64::from(n))
    }
}

/// What a client remembers about the mouse between reports.
#[derive(Clone, Default)]
pub struct ClientMouse {
    /// Where the click sequence is.
    click: Click,
    /// The button, location and pane of the click that started the
    /// sequence: another one starts a new sequence.
    click_button: u32,
    click_location: Loc,
    click_pane: Option<PaneId>,
    /// The event of the last click, which the timer sends again as a
    /// double click.
    click_event: MouseEvent,
    /// The button of the drag in progress plus one, 0 for none (3.8's
    /// `mouse_drag_flag`).
    drag_flag: u32,
    /// The drag started on the status line. Its updates are then placed
    /// where it started, so a drag from the status line never runs a
    /// pane's bindings (3.8).
    drag_status: bool,
    drag_x: u32,
    drag_y: u32,
    /// The pane a drag started in (3.8's `mouse_last_pane`): its updates
    /// stay with it wherever the mouse goes.
    pub last_pane: Option<PaneId>,
    /// What updates of the drag in progress do, if a command took it
    /// over (3.8's `mouse_drag_update`).
    pub drag_update: Option<MouseDrag>,
    /// What the end of the drag does (3.8's `mouse_drag_release`).
    pub drag_release: Option<MouseDrag>,
}

/// What the status line has under the mouse (a style range, worked out
/// by the adapter).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusHit {
    /// A range that takes no clicks (range=none).
    Nothing,
    Left,
    Right,
    /// A pane range: the pane's ID, None when it is gone.
    Pane(Option<PaneId>),
    /// A window range: the window's ID, None when no window has the
    /// index.
    Window(Option<WindowId>),
    /// A session range: the session's ID, None when it is gone.
    Session(Option<SessionId>),
    User,
    /// A control range and its argument.
    Control(u32),
}

/// A style range of the status line: its columns (the end not
/// included) and what it is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StatusRange {
    pub start: u32,
    pub end: u32,
    pub hit: StatusHit,
}

/// A style range of a pane's status line: its columns from the start of
/// the format (two cells into the line, the end not included) and its
/// argument, whatever kind of range it is (3.8 uses only that).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PaneRange {
    pub start: u32,
    pub end: u32,
    pub argument: u32,
}

/// A pane as the mouse sees it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaneBox {
    pub id: PaneId,
    /// The pane's window.
    pub window: WindowId,
    /// The offsets, which a floating pane's may be left of or above
    /// the window.
    pub xoff: i32,
    pub yoff: i32,
    pub sx: u32,
    pub sy: u32,
    /// Not hidden by another pane's zoom.
    pub visible: bool,
    /// A floating pane, whose border all round is its own.
    pub floating: bool,
    /// A floating pane without a border (pane-border-lines none).
    pub no_border: bool,
    /// Where the pane's own status line is
    /// (`window_pane_get_pane_status`).
    pub status: PaneStatus,
    /// The ranges of the pane's status line.
    pub ranges: Vec<PaneRange>,
}

/// What a report is classified against, collected by the adapter.
#[derive(Clone, Debug)]
pub struct MouseView {
    /// The client's session.
    pub session: SessionId,
    /// The first row of the status line (-1 for none) and its rows.
    pub status_at: i32,
    pub status_lines: u32,
    /// The ranges of each status line.
    pub status: Vec<Vec<StatusRange>>,
    /// The part of the window the client shows: offset and size.
    pub ox: u32,
    pub oy: u32,
    pub sx: u32,
    pub sy: u32,
    /// The current window.
    pub window: WindowId,
    /// Where the window's tiled panes have their status lines
    /// (pane-border-status, `window_get_pane_status`).
    pub pane_status: PaneStatus,
    /// The window's panes, top first (3.8's `z_index`).
    pub panes: Vec<PaneBox>,
    /// The pane in [`ClientMouse::last_pane`], wherever it is. None
    /// when there is none or it is gone.
    pub last_pane: Option<PaneBox>,
    /// The window's modal pane (3.8's `w->modal`), and whether a click
    /// outside it closes it (`PANE_CLOSEONCLICK`).
    pub modal: Option<PaneId>,
    pub modal_close_on_click: bool,
}

impl Default for MouseView {
    fn default() -> Self {
        MouseView {
            session: SessionId(0),
            status_at: -1,
            status_lines: 0,
            status: Vec::new(),
            ox: 0,
            oy: 0,
            sx: 0,
            sy: 0,
            window: WindowId(0),
            pane_status: PaneStatus::Off,
            panes: Vec::new(),
            last_pane: None,
            modal: None,
            modal_close_on_click: false,
        }
    }
}

impl MouseView {
    /// What the status line has at column `x` of line `line`, None for
    /// no range.
    fn status_hit(&self, x: u32, line: u32) -> Option<StatusHit> {
        let ranges = self.status.get(line as usize)?;
        ranges.iter().find(|r| x >= r.start && x < r.end).map(|r| r.hit)
    }

    /// The pane at (x, y) of the window (3.8's `window_get_active_at`).
    /// A floating pane is above every tiled pane and their status
    /// lines, and has all its borders. A tiled pane goes to and
    /// includes its right border, but not the bottom one, with the
    /// status line above it when pane-border-status is top. A pane's
    /// own top status line wins over the bottom border of the pane
    /// above.
    fn pane_at(&self, x: u32, y: u32) -> Option<&PaneBox> {
        let (x, y) = (i64::from(x), i64::from(y));
        if let Some(modal) = self.modal {
            return self.panes.iter().find(|p| p.id == modal && p.visible && Self::in_floating(p, x, y));
        }
        if let Some(p) = self.panes.iter().find(|p| p.floating && p.visible && Self::in_floating(p, x, y)) {
            return Some(p);
        }
        let left_right = |p: &PaneBox| x >= i64::from(p.xoff) && x <= i64::from(p.xoff) + i64::from(p.sx);
        let top = self.pane_status == PaneStatus::Top;
        if top
            && let Some(p) = self
                .panes
                .iter()
                .find(|p| p.visible && !p.floating && left_right(p) && y == i64::from(p.yoff) - 1)
        {
            return Some(p);
        }
        self.panes.iter().find(|p| {
            if !p.visible {
                return false;
            }
            if p.floating {
                return Self::in_floating(p, x, y);
            }
            let first = if top { i64::from(p.yoff) - 1 } else { i64::from(p.yoff) };
            left_right(p) && y >= first && y <= i64::from(p.yoff) + i64::from(p.sy)
        })
    }

    /// Whether (x, y) is in floating pane `p` or on its border, if it
    /// has one.
    fn in_floating(p: &PaneBox, x: i64, y: i64) -> bool {
        let (xoff, yoff, sx, sy) = (i64::from(p.xoff), i64::from(p.yoff), i64::from(p.sx), i64::from(p.sy));
        if p.no_border {
            return x >= xoff && x < xoff + sx && y >= yoff && y < yoff + sy;
        }
        x >= xoff - 1 && x <= xoff + sx && y >= yoff - 1 && y <= yoff + sy
    }

    /// Whether (px, py) is inside pane `wp` or on a border (3.8's
    /// `server_client_check_mouse_in_pane` without scrollbars).
    fn place_in_pane(&self, wp: &PaneBox, px: u32, py: u32) -> Loc {
        let (px, py) = (i64::from(px), i64::from(py));
        let (xoff, yoff) = (i64::from(wp.xoff), i64::from(wp.yoff));
        let (sx, sy) = (i64::from(wp.sx), i64::from(wp.sy));
        let status_line = match wp.status {
            PaneStatus::Top => yoff - 1,
            PaneStatus::Bottom => yoff + sy,
            PaneStatus::Off => -1,
        };
        let status_on = wp.status != PaneStatus::Off;
        if ((status_on && py != status_line && py != yoff + sy)
            || (yoff == 0 && py < sy)
            || (py >= yoff && py < yoff + sy))
            && px < xoff + sx
        {
            // A floating pane's left, top or bottom border.
            if wp.floating && !wp.no_border && (px == xoff - 1 || py == yoff - 1 || py == yoff + sy) {
                return Loc::of(MouseLocation::Border);
            }
            return Loc::of(MouseLocation::Pane);
        }

        // Try the pane borders. 3.8 checks the left border of every
        // pane when the pane under the mouse floats.
        let on_border = self.panes.iter().filter(|f| f.visible && !(f.floating && f.no_border)).any(|f| {
            let (fx, fy) = (i64::from(f.xoff), i64::from(f.yoff));
            let (fsx, fsy) = (i64::from(f.sx), i64::from(f.sy));
            (py >= fy - 1 && py <= fy + fsy && (px == fx + fsx || (wp.floating && px == fx - 1)))
                || (px >= fx - 1 && px <= fx + fsx && (py == fy + fsy || py == fy - 1))
        });
        if on_border { Loc::of(MouseLocation::Border) } else { Loc::NOWHERE }
    }

    /// The range of pane `wp`'s status line at (px, py), if the line is
    /// there (3.8's `window_pane_status_get_range`).
    fn pane_range(&self, wp: &PaneBox, px: u32, py: u32) -> Option<PaneRange> {
        let line = match wp.status {
            PaneStatus::Off => return None,
            PaneStatus::Top => i64::from(wp.yoff) - 1,
            PaneStatus::Bottom => i64::from(wp.yoff) + i64::from(wp.sy),
        };
        if line != i64::from(py) {
            return None;
        }
        // The format starts two cells in, which the ranges leave out.
        let x = u32::try_from(i64::from(px) - i64::from(wp.xoff) - 2).ok()?;
        wp.ranges.iter().find(|r| x >= r.start && x < r.end).copied()
    }
}

/// What to do with the click timer.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ClickTimer {
    /// Leave it as it is.
    #[default]
    Leave,
    /// Stop it.
    Stop,
    /// Start it again (stopping it if it runs).
    Start,
}

/// What a report became and what the adapter must do.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MouseOutcome {
    /// The key, with modifiers. `KEYC_UNKNOWN` for none.
    pub key: KeyCode,
    /// What to do with the click timer, also when there is no key.
    pub timer: ClickTimer,
    /// A drag a command took over ended: run its release.
    pub released: Option<MouseDrag>,
    /// The mouse moved in this pane (for focus-follows-mouse).
    pub moved_into: Option<PaneId>,
    /// A click outside this modal pane closes it.
    pub close_modal: Option<PaneId>,
}

impl MouseOutcome {
    fn unknown(timer: ClickTimer) -> Self {
        MouseOutcome { key: KEYC_UNKNOWN, timer, released: None, moved_into: None, close_modal: None }
    }
}

/// The number a mouse button has in a key name (`MouseDown1Pane`), from
/// its bits in a report: 1 to 3 and 6 to 11, 0 for the wheel and
/// anything else.
fn button_number(button: u32) -> u32 {
    match button {
        MOUSE_BUTTON_1 => 1,
        MOUSE_BUTTON_2 => 2,
        MOUSE_BUTTON_3 => 3,
        MOUSE_BUTTON_6 => 6,
        MOUSE_BUTTON_7 => 7,
        MOUSE_BUTTON_8 => 8,
        MOUSE_BUTTON_9 => 9,
        MOUSE_BUTTON_10 => 10,
        MOUSE_BUTTON_11 => 11,
        _ => 0,
    }
}

impl ClientMouse {
    /// Whether a drag is in progress (3.8's `mouse_drag_flag` not 0).
    pub fn dragging(&self) -> bool {
        self.drag_flag != 0
    }

    /// Where the drag in progress started, in the window (on the status
    /// line when it started there).
    pub fn drag_start(&self) -> (u32, u32) {
        (self.drag_x, self.drag_y)
    }

    /// Forget the drag in progress (the terminal started again).
    pub fn reset_drag(&mut self) {
        self.drag_flag = 0;
        self.drag_update = None;
        self.drag_release = None;
    }

    /// A command takes over the drag in progress: its updates do
    /// `update` and its end `release` (window-copy has both, resizing a
    /// pane only updates).
    pub fn take_drag(&mut self, update: MouseDrag, release: Option<MouseDrag>) {
        self.drag_update = Some(update);
        self.drag_release = release;
    }

    /// Pane `id` goes away or moves (3.8's `server_client_remove_pane`):
    /// a drag that stays with it stops updating.
    pub fn remove_pane(&mut self, id: PaneId) {
        if self.last_pane == Some(id) {
            self.last_pane = None;
            self.drag_update = None;
        }
    }

    /// The click timer fired: the event to send again as a double click,
    /// if the sequence was at a second click. The sequence ends.
    pub fn click_timer_expired(&mut self) -> Option<MouseEvent> {
        let event = (self.click == Click::Two).then_some(self.click_event);
        self.click = Click::None;
        event
    }

    /// Classify a mouse report (`m.report`) as 3.8's
    /// `server_client_check_mouse` does, fill in the session, window,
    /// pane and the rest of `m`, and return the key it is.
    /// `double_click` is set for the event the click timer sends.
    pub fn classify(&mut self, m: &mut MouseEvent, double_click: bool, view: &MouseView) -> MouseOutcome {
        let r = m.report;
        let mut timer = ClickTimer::Leave;
        let mut ignore = false;
        log_debug!(
            "mouse 0x{:02x} at {},{} (last {},{}) ({})",
            r.b,
            r.x,
            r.y,
            r.lx,
            r.ly,
            self.drag_flag
        );
        // The pane of the drag in progress, if it is still there.
        let mut last = view.last_pane.as_ref().filter(|p| self.last_pane == Some(p.id));

        // What type of event is this?
        let (mut kind, x, y, b);
        if double_click {
            (kind, x, y, b) = (KeyType::DoubleClick, r.x, r.y, r.b);
            ignore = true;
            log_debug!("double-click at {x},{y}");
        } else if (r.sgr_type != b' ' && MOUSE_DRAG(r.sgr_b) && MOUSE_RELEASE(r.sgr_b))
            || (r.sgr_type == b' ' && MOUSE_DRAG(r.b) && MOUSE_RELEASE(r.b) && MOUSE_RELEASE(r.lb))
        {
            (kind, x, y, b) = (KeyType::MouseMove, r.x, r.y, 0);
            log_debug!("move at {x},{y}");
        } else if MOUSE_DRAG(r.b) {
            kind = KeyType::MouseDrag;
            if self.drag_flag != 0 {
                b = r.b;
                if r.x == r.lx && r.y == r.ly {
                    return MouseOutcome::unknown(timer);
                }
                (x, y) = if self.drag_status { (self.drag_x, self.drag_y) } else { (r.x, r.y) };
                log_debug!("drag update at {x},{y}");
            } else {
                (x, y, b) = (r.lx, r.ly, r.lb);
                self.drag_status = false;
                log_debug!("drag start at {x},{y}");
            }
        } else if MOUSE_WHEEL(r.b) {
            kind = if MOUSE_BUTTONS(r.b) == MOUSE_WHEEL_UP { KeyType::WheelUp } else { KeyType::WheelDown };
            (x, y, b) = (r.x, r.y, r.b);
            log_debug!("wheel at {x},{y}");
        } else if MOUSE_RELEASE(r.b) {
            kind = KeyType::MouseUp;
            (x, y) = (r.x, r.y);
            b = if r.sgr_type == b'm' { r.sgr_b } else { r.lb };
            log_debug!("up at {x},{y}");
        } else {
            // Whether a second or third click continues the sequence is
            // checked below, once it is known where the click landed.
            (x, y, b) = (r.x, r.y, r.b);
            match self.click {
                Click::One => {
                    timer = ClickTimer::Stop;
                    self.click = Click::Two;
                    kind = KeyType::SecondClick;
                    log_debug!("second-click at {x},{y}");
                }
                Click::Two => {
                    timer = ClickTimer::Stop;
                    self.click = Click::None;
                    kind = KeyType::TripleClick;
                    log_debug!("triple-click at {x},{y}");
                }
                Click::None => {
                    kind = KeyType::MouseDown;
                    self.click = Click::One;
                    log_debug!("down at {x},{y}");
                }
            }
        }

        // Save the session.
        m.s = Some(view.session);
        m.w = None;
        m.wp = None;
        m.ignore = ignore;

        // Is this on the status line?
        m.statusat = view.status_at;
        m.statuslines = view.status_lines;
        let mut location = None;
        if m.statusat != -1 && y >= m.statusat as u32 && y < m.statusat as u32 + m.statuslines {
            if kind == KeyType::MouseDrag && self.drag_flag == 0 {
                self.drag_status = true;
            }
            location = Some(match view.status_hit(x, y - m.statusat as u32) {
                None => Loc::of(MouseLocation::StatusDefault),
                Some(StatusHit::Nothing) => return MouseOutcome::unknown(timer),
                Some(StatusHit::Left) => Loc::of(MouseLocation::StatusLeft),
                Some(StatusHit::Right) => Loc::of(MouseLocation::StatusRight),
                Some(StatusHit::Pane(pane)) => {
                    let Some(pane) = pane else { return MouseOutcome::unknown(timer) };
                    m.wp = Some(pane);
                    log_debug!("mouse range: pane %{}", pane.0);
                    Loc::of(MouseLocation::Status)
                }
                Some(StatusHit::Window(window)) => {
                    let Some(window) = window else { return MouseOutcome::unknown(timer) };
                    m.w = Some(window);
                    log_debug!("mouse range: window @{}", window.0);
                    Loc::of(MouseLocation::Status)
                }
                Some(StatusHit::Session(session)) => {
                    let Some(session) = session else { return MouseOutcome::unknown(timer) };
                    m.s = Some(session);
                    log_debug!("mouse range: session ${}", session.0);
                    Loc::of(MouseLocation::Status)
                }
                Some(StatusHit::User) => Loc::of(MouseLocation::Status),
                Some(StatusHit::Control(n)) => {
                    log_debug!("mouse range: control {n}");
                    Loc::control(n)
                }
            });
        }

        // Not on the status line: a pane, a border or empty space.
        // Scrollbars (ENG-118) are not here yet.
        let mut window_point = None;
        let mut pane = None;
        let location = match location {
            Some(location) => location,
            None => {
                let px = x;
                let py = if m.statusat == 0 && y >= m.statuslines {
                    y - m.statuslines
                } else if m.statusat > 0 && y >= m.statusat as u32 {
                    m.statusat as u32 - 1
                } else {
                    y
                };
                (m.ox, m.oy) = (view.ox, view.oy);
                log_debug!("mouse window @{} at {},{} ({}x{})", view.window.0, m.ox, m.oy, view.sx, view.sy);
                if px > view.sx || py > view.sy {
                    return MouseOutcome::unknown(timer);
                }
                let (px, py) = (px + m.ox, py + m.oy);
                window_point = Some((px, py));

                // Outside a modal pane only a drag that started in it
                // goes on, still in it. Anything else is dropped, and a
                // click may close the modal pane.
                let mut modal_drag = false;
                if let Some(modal) = view.modal
                    && view.pane_at(px, py).is_none()
                {
                    match last {
                        Some(lwp)
                            if lwp.id == modal
                                && self.drag_flag != 0
                                && matches!(kind, KeyType::MouseDrag | KeyType::MouseUp) =>
                        {
                            modal_drag = true;
                        }
                        _ => {
                            self.drag_update = None;
                            self.drag_release = None;
                            self.drag_flag = 0;
                            self.last_pane = None;
                            let click = matches!(
                                kind,
                                KeyType::MouseDown | KeyType::SecondClick | KeyType::TripleClick
                            );
                            let mut outcome = MouseOutcome::unknown(timer);
                            if view.modal_close_on_click && click {
                                outcome.close_modal = Some(modal);
                            }
                            return outcome;
                        }
                    }
                }

                // A drag stays with the pane it started in.
                pane = match last {
                    Some(lwp) if modal_drag || kind == KeyType::MouseDrag => Some(lwp),
                    _ => view.pane_at(px, py),
                };
                match pane {
                    Some(wp) if modal_drag => {
                        m.wp = Some(wp.id);
                        m.w = Some(wp.window);
                        Loc::of(MouseLocation::Pane)
                    }
                    None => {
                        m.w = Some(view.window);
                        log_debug!("mouse {x},{y} on empty area");
                        Loc::of(MouseLocation::Empty)
                    }
                    Some(wp) => {
                        let mut location = view.place_in_pane(wp, px, py);
                        if location == Loc::of(MouseLocation::Pane) {
                            log_debug!("mouse {x},{y} on pane %{}", wp.id.0);
                        } else if location == Loc::of(MouseLocation::Border) {
                            if let Some(range) = view.pane_range(wp, px, py) {
                                location = Loc::control(range.argument);
                            }
                            log_debug!("mouse on pane %{} border", wp.id.0);
                        }
                        m.wp = Some(wp.id);
                        m.w = Some(wp.window);
                        location
                    }
                }
            }
        };

        // A second or third click with another button, somewhere else or
        // on another pane starts a new sequence. Otherwise remember this
        // click and start the timer for the next one.
        if matches!(kind, KeyType::MouseDown | KeyType::SecondClick | KeyType::TripleClick) {
            if kind != KeyType::MouseDown
                && (r.b != self.click_button || location != self.click_location || m.wp != self.click_pane)
            {
                kind = KeyType::MouseDown;
                log_debug!("click sequence reset at {x},{y}");
                self.click = Click::One;
            }
            if kind != KeyType::TripleClick {
                self.click_event = *m;
                self.click_button = r.b;
                self.click_location = location;
                self.click_pane = m.wp;
                log_debug!("click timer started");
                timer = ClickTimer::Start;
            }
        }

        // Stop dragging if needed. A double or triple click does not stop
        // it: the click timer fires the double click of a second press
        // that went on to drag. A drag ends with a MouseDragEnd key.
        let mut released = None;
        if !matches!(
            kind,
            KeyType::MouseDrag | KeyType::WheelUp | KeyType::WheelDown | KeyType::DoubleClick | KeyType::TripleClick
        ) && self.drag_flag != 0
        {
            released = self.drag_release.take();
            self.drag_update = None;
            kind = KeyType::MouseDragEnd;
            self.drag_flag = 0;
            self.last_pane = None;
        }

        // Convert to a key binding.
        let mut key = KEYC_UNKNOWN;
        let mut moved_into = None;
        if kind == KeyType::MouseMove && location == Loc::of(MouseLocation::Pane) {
            key = mouse_key_at(KeyType::MouseMove, 0, location.0);
            moved_into = pane.map(|p| p.id);
        }
        if kind == KeyType::MouseDrag {
            if self.drag_update.is_some() {
                key = Keyc::Dragging as KeyCode;
            }
            // Begin a drag by setting the flag to a value that stands
            // for the button. A drag from the status line keeps where it
            // started.
            if self.drag_flag == 0 {
                (self.drag_x, self.drag_y) = match window_point {
                    Some(point) if !self.drag_status => point,
                    _ => (x, y),
                };
            }
            self.drag_flag = MOUSE_BUTTONS(b) + 1;

            // Remember the pane if the drag did not start on the status
            // line.
            if !self.drag_status
                && last.is_none()
                && let Some((px, py)) = window_point
            {
                last = view.pane_at(px, py);
                if let Some(lwp) = last {
                    self.last_pane = Some(lwp.id);
                }
            }
        }
        if key == KEYC_UNKNOWN {
            key = mouse_key_at(kind, button_number(MOUSE_BUTTONS(b)), location.0);
        }

        // Apply modifiers if any.
        if b & MOUSE_MASK_META != 0 {
            key |= KEYC_META;
        }
        if b & MOUSE_MASK_CTRL != 0 {
            key |= KEYC_CTRL;
        }
        if b & MOUSE_MASK_SHIFT != 0 {
            key |= KEYC_SHIFT;
        }
        MouseOutcome { key, timer, released, moved_into, close_modal: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An event's ID as a number, -1 for none.
    macro_rules! raw {
        ($id:expr) => {
            $id.map_or(-1, |id| id.0 as i32)
        };
    }
    use crate::keys::codes::mouse_key_name;
    use crate::tty::keys::parser::MouseReport;

    /// Two panes side by side (%0 in columns 0 to 39, %1 in 41 to 79,
    /// the border at 40) above a status line of two rows (22 and 23).
    /// Row 0 of the status line has a left part (0 to 9), a window range
    /// (10 to 19), a range that takes no clicks (20 to 29) and a gone
    /// window (30 to 39).
    fn view() -> MouseView {
        let pane = |id, xoff, sx| PaneBox { id: PaneId(id), window: WindowId(3), xoff, yoff: 0, sx, sy: 22, visible: true, floating: false, no_border: false, status: PaneStatus::Off, ranges: Vec::new() };
        let range = |start, end, hit| StatusRange { start, end, hit };
        MouseView {
            session: SessionId(0),
            status_at: 22,
            status_lines: 2,
            status: vec![vec![
                range(0, 10, StatusHit::Left),
                range(10, 20, StatusHit::Window(Some(WindowId(7)))),
                range(20, 30, StatusHit::Nothing),
                range(30, 40, StatusHit::Window(None)),
            ]],
            sx: 80,
            sy: 22,
            window: WindowId(3),
            panes: vec![pane(0, 0, 40), pane(1, 41, 39)],
            ..MouseView::default()
        }
    }

    /// Feeds SGR reports as the parser leaves them (the last position
    /// and buttons kept) and returns each outcome's key name.
    struct Feed {
        mouse: ClientMouse,
        last: MouseReport,
        view: MouseView,
        event: MouseEvent,
    }

    impl Feed {
        fn new() -> Self {
            Feed { mouse: ClientMouse::default(), last: MouseReport::default(), view: view(), event: MouseEvent::default() }
        }

        /// An SGR report: `M` for a press, a drag or the wheel, `m` for a
        /// release.
        fn sgr(&mut self, b: u32, x: u32, y: u32, kind: u8) -> MouseOutcome {
            let report = MouseReport {
                x,
                y,
                b: if kind == b'm' { 3 } else { b },
                lx: self.last.x,
                ly: self.last.y,
                lb: self.last.b,
                sgr_type: kind,
                sgr_b: b,
            };
            self.last = report;
            self.event = MouseEvent { report, ..MouseEvent::default() };
            self.mouse.classify(&mut self.event, false, &self.view)
        }

        fn name(&mut self, b: u32, x: u32, y: u32, kind: u8) -> String {
            name(self.sgr(b, x, y, kind).key)
        }
    }

    fn name(key: KeyCode) -> String {
        if key == KEYC_UNKNOWN {
            return "unknown".into();
        }
        let mods = key & (KEYC_META | KEYC_CTRL | KEYC_SHIFT);
        let mut out = String::new();
        if mods & KEYC_META != 0 {
            out.push_str("M-");
        }
        if mods & KEYC_CTRL != 0 {
            out.push_str("C-");
        }
        if mods & KEYC_SHIFT != 0 {
            out.push_str("S-");
        }
        out + &mouse_key_name(key & !mods).unwrap_or_else(|| format!("{key:#x}"))
    }

    #[test]
    fn a_click_is_a_down_and_an_up_in_its_pane() {
        let mut f = Feed::new();
        let down = f.sgr(0, 5, 2, b'M');
        assert_eq!(name(down.key), "MouseDown1Pane");
        assert_eq!(down.timer, ClickTimer::Start);
        assert_eq!((raw!(f.event.wp), raw!(f.event.w), raw!(f.event.s)), (0, 3, 0));
        assert_eq!(f.name(0, 5, 2, b'm'), "MouseUp1Pane");
        assert_eq!(f.name(2, 50, 2, b'M'), "MouseDown3Pane");
        assert_eq!(raw!(f.event.wp), 1);
    }

    #[test]
    fn clicks_in_a_row_are_second_and_triple_clicks() {
        let mut f = Feed::new();
        f.sgr(0, 5, 2, b'M');
        f.sgr(0, 5, 2, b'm');
        let second = f.sgr(0, 5, 2, b'M');
        assert_eq!(name(second.key), "SecondClick1Pane");
        assert_eq!(second.timer, ClickTimer::Start);
        f.sgr(0, 5, 2, b'm');
        let triple = f.sgr(0, 5, 2, b'M');
        assert_eq!(name(triple.key), "TripleClick1Pane");
        assert_eq!(triple.timer, ClickTimer::Stop);
        assert!(f.mouse.click_timer_expired().is_none());
    }

    #[test]
    fn the_timer_after_a_second_click_sends_a_double_click() {
        let mut f = Feed::new();
        f.sgr(0, 5, 2, b'M');
        f.sgr(0, 5, 2, b'm');
        f.sgr(0, 5, 2, b'M');
        let again = f.mouse.click_timer_expired().expect("a double click");
        assert_eq!(again.report.x, 5);
        let mut event = again;
        let double = f.mouse.classify(&mut event, true, &f.view.clone());
        assert_eq!(name(double.key), "DoubleClick1Pane");
        assert!(event.ignore);
        // The sequence is over: the next press is a new click.
        assert_eq!(f.name(0, 5, 2, b'M'), "MouseDown1Pane");
    }

    #[test]
    fn the_timer_after_one_click_sends_nothing() {
        let mut f = Feed::new();
        f.sgr(0, 5, 2, b'M');
        assert!(f.mouse.click_timer_expired().is_none());
        assert_eq!(f.name(0, 5, 2, b'M'), "MouseDown1Pane");
    }

    #[test]
    fn another_button_pane_or_place_starts_a_new_sequence() {
        let mut f = Feed::new();
        f.sgr(0, 5, 2, b'M');
        assert_eq!(f.name(2, 5, 2, b'M'), "MouseDown3Pane");
        f.mouse.click_timer_expired();
        f.sgr(0, 5, 2, b'M');
        assert_eq!(f.name(0, 50, 2, b'M'), "MouseDown1Pane");
        f.mouse.click_timer_expired();
        f.sgr(0, 5, 2, b'M');
        assert_eq!(f.name(0, 40, 2, b'M'), "MouseDown1Border");
        // A reset click starts a sequence of its own.
        assert_eq!(f.name(0, 40, 2, b'M'), "SecondClick1Border");
    }

    #[test]
    fn a_drag_ends_with_the_button_that_started_it() {
        let mut f = Feed::new();
        f.sgr(0, 5, 2, b'M');
        assert_eq!(f.name(32, 6, 3, b'M'), "MouseDrag1Pane");
        assert_eq!(f.name(32, 7, 4, b'M'), "MouseDrag1Pane");
        // A drag report that does not move is no key.
        assert_eq!(f.name(32, 7, 4, b'M'), "unknown");
        assert_eq!(f.name(0, 7, 4, b'm'), "MouseDragEnd1Pane");
        assert_eq!(f.name(2, 7, 4, b'M'), "MouseDown3Pane");
        assert_eq!(f.name(34, 8, 4, b'M'), "MouseDrag3Pane");
        assert_eq!(f.name(2, 8, 4, b'm'), "MouseDragEnd3Pane");
    }

    #[test]
    fn a_drag_a_command_took_over_is_dragging_until_released() {
        let mut f = Feed::new();
        f.sgr(0, 5, 2, b'M');
        f.sgr(32, 6, 3, b'M');
        f.mouse.take_drag(MouseDrag::CopySelection, Some(MouseDrag::CopySelection));
        let update = f.sgr(32, 7, 3, b'M');
        assert_eq!(update.key, Keyc::Dragging as KeyCode);
        let end = f.sgr(0, 7, 3, b'm');
        assert_eq!(name(end.key), "MouseDragEnd1Pane");
        assert_eq!(end.released, Some(MouseDrag::CopySelection));
        assert_eq!(f.mouse.drag_update, None);
    }

    #[test]
    fn a_drag_from_the_status_line_stays_where_it_started() {
        let mut f = Feed::new();
        f.sgr(0, 12, 22, b'M');
        assert_eq!(f.name(32, 13, 22, b'M'), "MouseDrag1Status");
        assert_eq!(f.name(32, 5, 2, b'M'), "MouseDrag1Status");
        assert_eq!(raw!(f.event.w), 7);
    }

    #[test]
    fn the_border_is_found_unless_the_window_is_zoomed() {
        let mut f = Feed::new();
        assert_eq!(f.name(0, 40, 5, b'M'), "MouseDown1Border");
        // Zoomed, the other pane is hidden.
        let mut f = Feed::new();
        f.view.panes[0].sx = 80;
        f.view.panes[1].visible = false;
        assert_eq!(f.name(0, 40, 5, b'M'), "MouseDown1Pane");
    }

    #[test]
    fn the_status_line_ranges() {
        let mut f = Feed::new();
        assert_eq!(f.name(0, 2, 22, b'M'), "MouseDown1StatusLeft");
        f.mouse.click_timer_expired();
        assert_eq!(f.name(0, 12, 22, b'M'), "MouseDown1Status");
        assert_eq!((raw!(f.event.w), raw!(f.event.wp)), (7, -1));
        f.mouse.click_timer_expired();
        assert_eq!(f.name(0, 22, 22, b'M'), "unknown");
        f.mouse.click_timer_expired();
        assert_eq!(f.name(0, 32, 22, b'M'), "unknown");
        f.mouse.click_timer_expired();
        assert_eq!(f.name(0, 50, 22, b'M'), "MouseDown1StatusDefault");
        f.mouse.click_timer_expired();
        assert_eq!(f.name(0, 5, 23, b'M'), "MouseDown1StatusDefault");
    }

    #[test]
    fn a_status_line_at_the_top_moves_the_window_down() {
        let mut f = Feed::new();
        f.view.status_at = 0;
        assert_eq!(f.name(0, 5, 3, b'M'), "MouseDown1Pane");
        f.mouse.click_timer_expired();
        assert_eq!(f.name(0, 40, 3, b'M'), "MouseDown1Border");
    }

    #[test]
    fn the_wheel_motion_and_modifiers() {
        let mut f = Feed::new();
        assert_eq!(f.name(64, 5, 2, b'M'), "WheelUpPane");
        assert_eq!(f.name(65, 50, 2, b'M'), "WheelDownPane");
        assert_eq!(f.name(64 | 8, 5, 2, b'M'), "M-WheelUpPane");
        assert_eq!(f.name(16, 5, 2, b'M'), "C-MouseDown1Pane");
        f.mouse.click_timer_expired();
        assert_eq!(f.name(4, 5, 2, b'm'), "S-MouseUp1Pane");
        let moved = f.sgr(35, 50, 3, b'M');
        assert_eq!(name(moved.key), "MouseMovePane");
        assert_eq!(moved.moved_into, Some(PaneId(1)));
        let on_border = f.sgr(35, 40, 3, b'M');
        // Motion off a pane has button 1 in 3.8 (its b is 0, button 1).
        assert_eq!(on_border.key, mouse_key_at(KeyType::MouseMove, 1, MouseLocation::Border as u64));
        assert_eq!(on_border.moved_into, None);
    }

    #[test]
    fn a_point_in_no_pane_is_empty() {
        let mut f = Feed::new();
        f.view.panes.truncate(1);
        assert_eq!(f.name(0, 60, 2, b'M'), "MouseDown1Empty");
        assert_eq!((raw!(f.event.w), raw!(f.event.wp)), (3, -1));
    }

    #[test]
    fn a_drag_stays_with_the_pane_it_started_in() {
        let mut f = Feed::new();
        f.sgr(0, 5, 2, b'M');
        assert_eq!(f.name(32, 6, 3, b'M'), "MouseDrag1Pane");
        assert_eq!(f.mouse.last_pane, Some(PaneId(0)));
        // The adapter finds the last pane for the view.
        f.view.last_pane = Some(f.view.panes[0].clone());
        // Over the other pane the point is neither in %0 nor on a border:
        // 3.8's NOWHERE, a key without a name that runs no binding.
        let over = f.sgr(32, 50, 3, b'M').key;
        assert_eq!(over, mouse_key_at(KeyType::MouseDrag, 1, Loc::NOWHERE.0));
        assert_eq!(raw!(f.event.wp), 0);
        assert_eq!(f.name(32, 8, 3, b'M'), "MouseDrag1Pane");
        assert_eq!(f.name(0, 50, 3, b'm'), "MouseDragEnd1Pane");
        assert_eq!(raw!(f.event.wp), 1);
        assert_eq!(f.mouse.last_pane, None);
    }

    #[test]
    fn a_removed_pane_stops_the_drag_updates() {
        let mut f = Feed::new();
        f.sgr(0, 5, 2, b'M');
        f.sgr(32, 6, 3, b'M');
        f.mouse.take_drag(MouseDrag::CopySelection, Some(MouseDrag::CopySelection));
        f.mouse.remove_pane(PaneId(1));
        assert_eq!(f.mouse.drag_update, Some(MouseDrag::CopySelection));
        f.mouse.remove_pane(PaneId(0));
        assert_eq!(f.mouse.drag_update, None);
        assert_eq!(f.name(32, 7, 3, b'M'), "MouseDrag1Pane");
        let end = f.sgr(0, 7, 3, b'm');
        assert_eq!(end.released, Some(MouseDrag::CopySelection));
    }

    #[test]
    fn a_drag_ends_with_the_button_of_the_report_that_ends_it() {
        let mut f = Feed::new();
        f.sgr(2, 5, 2, b'M');
        assert_eq!(f.name(34, 6, 3, b'M'), "MouseDrag3Pane");
        // A press of another button ends it.
        assert_eq!(f.name(1, 6, 3, b'M'), "MouseDragEnd2Pane");
    }

    #[test]
    fn buttons_without_a_name_make_keys_with_button_0() {
        let mut f = Feed::new();
        // Button 10 is 130 and keeps its number when it is let go.
        assert_eq!(f.name(130, 5, 2, b'M'), "MouseDown10Pane");
        assert_eq!(f.name(130, 5, 2, b'm'), "MouseUp10Pane");
        let key = f.sgr(195, 5, 2, b'M').key;
        assert_eq!(key, mouse_key_at(KeyType::MouseDown, 0, MouseLocation::Pane as u64));
    }

    #[test]
    fn pane_status_lines_belong_to_their_pane() {
        // Two panes above each other, %0 in rows 1 to 10 under its status
        // line, %1 in rows 13 to 21 under its status line at 12.
        let mut f = Feed::new();
        f.view.pane_status = PaneStatus::Top;
        f.view.panes = vec![
            PaneBox { id: PaneId(0), window: WindowId(3), xoff: 0, yoff: 1, sx: 80, sy: 10, visible: true, floating: false, no_border: false, status: PaneStatus::Off, ranges: Vec::new() },
            PaneBox { id: PaneId(1), window: WindowId(3), xoff: 0, yoff: 13, sx: 80, sy: 9, visible: true, floating: false, no_border: false, status: PaneStatus::Off, ranges: Vec::new() },
        ];
        for p in &mut f.view.panes {
            p.status = PaneStatus::Top;
        }
        assert_eq!(f.name(0, 5, 12, b'M'), "MouseDown1Border");
        assert_eq!(raw!(f.event.wp), 1);
        f.mouse.click_timer_expired();
        assert_eq!(f.name(0, 5, 11, b'M'), "MouseDown1Border");
        assert_eq!(raw!(f.event.wp), 0);
        f.mouse.click_timer_expired();
        assert_eq!(f.name(0, 5, 0, b'M'), "MouseDown1Border");
        assert_eq!(raw!(f.event.wp), 0);
        f.mouse.click_timer_expired();
        assert_eq!(f.name(0, 5, 13, b'M'), "MouseDown1Pane");
        assert_eq!(raw!(f.event.wp), 1);
    }

    #[test]
    fn a_range_on_a_pane_status_line_is_a_control_location() {
        let mut f = Feed::new();
        f.view.pane_status = PaneStatus::Bottom;
        f.view.panes = vec![PaneBox {
            id: PaneId(0),
            window: WindowId(3),
            xoff: 0,
            yoff: 0,
            sx: 80,
            sy: 21,
            visible: true,
            floating: false,
            no_border: false,
            status: PaneStatus::Bottom,
            ranges: vec![PaneRange { start: 70, end: 73, argument: 8 }, PaneRange { start: 73, end: 76, argument: 12 }],
        }];
        assert_eq!(f.name(0, 72, 21, b'M'), "MouseDown1Control8");
        f.mouse.click_timer_expired();
        assert_eq!(f.name(0, 50, 21, b'M'), "MouseDown1Border");
        f.mouse.click_timer_expired();
        // 3.8 adds any argument to Control0.
        let key = f.sgr(0, 76, 21, b'M').key;
        assert_eq!(key, mouse_key_at(KeyType::MouseDown, 1, MouseLocation::Control0 as u64 + 12));
    }

    #[test]
    fn a_control_range_on_the_status_line() {
        let mut f = Feed::new();
        f.view.status[0].push(StatusRange { start: 40, end: 45, hit: StatusHit::Control(9) });
        assert_eq!(f.name(0, 41, 22, b'M'), "MouseDown1Control9");
    }

    #[test]
    fn outside_the_window_is_no_key() {
        let mut f = Feed::new();
        f.view.sx = 30;
        assert_eq!(f.name(0, 35, 2, b'M'), "unknown");
    }

    /// The view with a floating pane %2 on top: 18 by 4 at 10,5, its
    /// borders on columns 9 and 28 and rows 4 and 9.
    fn with_floating(f: &mut Feed) {
        let floating = PaneBox {
            id: PaneId(2),
            window: WindowId(3),
            xoff: 10,
            yoff: 5,
            sx: 18,
            sy: 4,
            visible: true,
            floating: true,
            no_border: false,
            status: PaneStatus::Off,
            ranges: Vec::new(),
        };
        f.view.panes.insert(0, floating);
    }

    #[test]
    fn a_floating_pane_is_above_the_tiled_ones_with_its_borders() {
        let mut f = Feed::new();
        with_floating(&mut f);
        fn at(f: &mut Feed, x: u32, y: u32) -> (String, i32) {
            let key = f.name(0, x, y, b'M');
            f.mouse.click_timer_expired();
            (key, raw!(f.event.wp))
        }
        assert_eq!(at(&mut f, 15, 7), ("MouseDown1Pane".into(), 2));
        for (x, y) in [(9, 7), (28, 7), (15, 4), (15, 9), (9, 4), (28, 9)] {
            assert_eq!(at(&mut f, x, y), ("MouseDown1Border".into(), 2), "{x},{y}");
        }
        assert_eq!(at(&mut f, 29, 7), ("MouseDown1Pane".into(), 0));
        assert_eq!(at(&mut f, 15, 10), ("MouseDown1Pane".into(), 0));
        // The tiled border under the floating pane is the floating
        // pane's, and beside it the tiled panes'.
        f.view.panes[0].xoff = 35;
        assert_eq!(at(&mut f, 40, 7), ("MouseDown1Pane".into(), 2));
        assert_eq!(at(&mut f, 40, 12), ("MouseDown1Border".into(), 0));
        // A hidden floating pane is not there.
        f.view.panes[0].visible = false;
        assert_eq!(at(&mut f, 40, 7), ("MouseDown1Border".into(), 0));
    }

    #[test]
    fn outside_a_modal_pane_the_mouse_does_nothing() {
        let mut f = Feed::new();
        with_floating(&mut f);
        f.view.modal = Some(PaneId(2));
        assert_eq!(f.name(0, 15, 7, b'M'), "MouseDown1Pane");
        assert_eq!(f.name(0, 15, 7, b'm'), "MouseUp1Pane");
        f.mouse.click_timer_expired();
        // On the tiled pane under it nothing happens.
        let outcome = f.sgr(0, 40, 15, b'M');
        assert_eq!((outcome.key, outcome.close_modal), (KEYC_UNKNOWN, None));
        f.sgr(0, 40, 15, b'm');
        // With new-pane -C a press closes it, a release does not.
        f.view.modal_close_on_click = true;
        assert_eq!(f.sgr(0, 40, 15, b'M').close_modal, Some(PaneId(2)));
        assert_eq!(f.sgr(0, 40, 15, b'm').close_modal, None);
        // A tiled pane's status line does not count either.
        f.view.pane_status = PaneStatus::Top;
        assert_eq!(f.sgr(0, 40, 0, b'M').close_modal, Some(PaneId(2)));
    }

    #[test]
    fn where_no_pane_is_is_empty() {
        let mut f = Feed::new();
        with_floating(&mut f);
        f.view.panes.truncate(1);
        assert_eq!(f.name(2, 50, 15, b'M'), "MouseDown3Empty");
        assert_eq!((raw!(f.event.wp), raw!(f.event.w)), (-1, 3));
        assert_eq!(f.name(2, 15, 7, b'M'), "MouseDown3Pane");
    }

    #[test]
    fn a_drag_remembers_where_it_started_in_the_window() {
        let mut f = Feed::new();
        f.view.status_at = 0;
        f.view.status_lines = 2;
        f.view.ox = 4;
        f.sgr(0, 15, 7, b'M');
        assert_eq!(f.name(32, 17, 8, b'M'), "MouseDrag1Pane");
        assert_eq!(f.mouse.drag_start(), (19, 5));
        // Later updates leave it.
        f.sgr(32, 20, 9, b'M');
        assert_eq!(f.mouse.drag_start(), (19, 5));
    }

    #[test]
    fn a_floating_pane_without_a_border_is_only_its_inside() {
        let mut f = Feed::new();
        with_floating(&mut f);
        f.view.panes[0].no_border = true;
        assert_eq!(f.name(0, 10, 5, b'M'), "MouseDown1Pane");
        assert_eq!(raw!(f.event.wp), 2);
        f.mouse.click_timer_expired();
        for (x, y) in [(9, 7), (28, 7), (15, 4), (15, 9)] {
            assert_eq!(f.name(0, x, y, b'M'), "MouseDown1Pane", "{x},{y}");
            assert_eq!(raw!(f.event.wp), 0, "{x},{y}");
            f.mouse.click_timer_expired();
        }
    }
}
