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
//! The path of a mouse report: `tty_keys.rs` reads it from the terminal
//! (the parser's `MouseReport`) and queues it as a `KEYC_MOUSE` key
//! whose event holds the report. When the key runs, the adapter in
//! `server_client.rs` collects a [`MouseView`] (the status line and its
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

use crate::key_codes::{KeyType, MouseLocation, mouse_key};
use crate::{
    KEYC_CTRL, KEYC_META, KEYC_SHIFT, KEYC_UNKNOWN, MOUSE_BUTTON_1, MOUSE_BUTTON_2,
    MOUSE_BUTTON_3, MOUSE_BUTTON_6, MOUSE_BUTTON_7, MOUSE_BUTTON_8, MOUSE_BUTTON_9,
    MOUSE_BUTTON_10, MOUSE_BUTTON_11, MOUSE_BUTTONS, MOUSE_DRAG, MOUSE_MASK_CTRL, MOUSE_MASK_META,
    MOUSE_MASK_SHIFT, MOUSE_RELEASE, MOUSE_WHEEL, MOUSE_WHEEL_UP, MouseDrag, key_code, keyc,
    mouse_event,
};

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

/// What a client remembers about the mouse between reports.
#[derive(Clone, Default)]
pub struct ClientMouse {
    /// Where the click sequence is.
    click: Click,
    /// The button, location and pane of the click that started the
    /// sequence: another one starts a new sequence.
    click_button: u32,
    click_location: Option<MouseLocation>,
    click_pane: i32,
    /// The event of the last click, which the timer sends again as a
    /// double click.
    click_event: mouse_event,
    /// The button of the drag in progress plus one, 0 for none (3.8's
    /// `mouse_drag_flag`).
    drag_flag: u32,
    /// The drag started on the status line. Its updates are then placed
    /// where it started, so a drag from the status line never runs a
    /// pane's bindings (3.8).
    drag_status: bool,
    drag_x: u32,
    drag_y: u32,
    /// What the drag in progress does, if a command took it over.
    pub drag_handler: Option<MouseDrag>,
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
    Pane(Option<i32>),
    /// A window range: the window's ID, None when no window has the
    /// index.
    Window(Option<i32>),
    /// A session range: the session's ID, None when it is gone.
    Session(Option<i32>),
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

/// A pane of the window as the mouse sees it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PaneBox {
    pub id: i32,
    pub xoff: u32,
    pub yoff: u32,
    pub sx: u32,
    pub sy: u32,
    pub visible: bool,
}

/// What a report is classified against, collected by the adapter.
#[derive(Clone, Debug, Default)]
pub struct MouseView {
    /// The client's session.
    pub session: i32,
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
    /// The current window: its ID and whether it is zoomed.
    pub window: i32,
    pub zoomed: bool,
    /// The window's panes, in its order.
    pub panes: Vec<PaneBox>,
}

impl MouseView {
    /// What the status line has at column `x` of line `line`, None for
    /// no range.
    fn status_hit(&self, x: u32, line: u32) -> Option<StatusHit> {
        let ranges = self.status.get(line as usize)?;
        ranges.iter().find(|r| x >= r.start && x < r.end).map(|r| r.hit)
    }

    /// The pane and place at (px, py) of the window: a border first
    /// (unless the window is zoomed), then inside a pane.
    fn window_place(&self, px: u32, py: u32) -> Option<(MouseLocation, i32)> {
        if !self.zoomed
            && let Some(p) = self.panes.iter().find(|p| {
                (p.xoff + p.sx == px && p.yoff <= 1 + py && p.yoff + p.sy >= py)
                    || (p.yoff + p.sy == py && p.xoff <= 1 + px && p.xoff + p.sx >= px)
            })
        {
            return Some((MouseLocation::Border, p.id));
        }
        self.panes
            .iter()
            .find(|p| p.visible && px >= p.xoff && px <= p.xoff + p.sx && py >= p.yoff && py <= p.yoff + p.sy)
            .map(|p| (MouseLocation::Pane, p.id))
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
    pub key: key_code,
    /// What to do with the click timer, also when there is no key.
    pub timer: ClickTimer,
    /// A drag a command took over ended: run its release.
    pub released: Option<MouseDrag>,
    /// The mouse moved in this pane (for focus-follows-mouse).
    pub moved_into: Option<i32>,
}

impl MouseOutcome {
    fn unknown(timer: ClickTimer) -> Self {
        MouseOutcome { key: KEYC_UNKNOWN, timer, released: None, moved_into: None }
    }
}

/// The number a mouse button has in a key name (`MouseDown1Pane`), from
/// its bits in a report: 1 to 3 and 6 to 11. The wheel (4 and 5) and
/// anything else has none.
fn button_number(button: u32) -> Option<u32> {
    Some(match button {
        MOUSE_BUTTON_1 => 1,
        MOUSE_BUTTON_2 => 2,
        MOUSE_BUTTON_3 => 3,
        MOUSE_BUTTON_6 => 6,
        MOUSE_BUTTON_7 => 7,
        MOUSE_BUTTON_8 => 8,
        MOUSE_BUTTON_9 => 9,
        MOUSE_BUTTON_10 => 10,
        MOUSE_BUTTON_11 => 11,
        _ => return None,
    })
}

impl ClientMouse {
    /// Forget the drag in progress (the terminal started again).
    pub fn reset_drag(&mut self) {
        self.drag_flag = 0;
        self.drag_handler = None;
    }

    /// The click timer fired: the event to send again as a double click,
    /// if the sequence was at a second click. The sequence ends.
    pub fn click_timer_expired(&mut self) -> Option<mouse_event> {
        let event = (self.click == Click::Two).then_some(self.click_event);
        self.click = Click::None;
        event
    }

    /// Classify a mouse report (`m.report`), fill in the session, window,
    /// pane and the rest of `m`, and return the key it is.
    /// `double_click` is set for the event the click timer sends.
    pub fn classify(&mut self, m: &mut mouse_event, double_click: bool, view: &MouseView) -> MouseOutcome {
        let r = m.report;
        let mut timer = ClickTimer::Leave;
        let mut ignore = 0;
        log_debug!(
            "mouse 0x{:02x} at {},{} (last {},{}) ({})",
            r.b,
            r.x,
            r.y,
            r.lx,
            r.ly,
            self.drag_flag
        );

        // What type of event is this?
        let (mut kind, x, y, b);
        if double_click {
            (kind, x, y, b) = (KeyType::DoubleClick, r.x, r.y, r.b);
            ignore = 1;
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
        m.s = view.session;
        m.w = -1;
        m.wp = -1;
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
                None => MouseLocation::StatusDefault,
                Some(StatusHit::Nothing) => return MouseOutcome::unknown(timer),
                Some(StatusHit::Left) => MouseLocation::StatusLeft,
                Some(StatusHit::Right) => MouseLocation::StatusRight,
                Some(StatusHit::Pane(pane)) => {
                    let Some(pane) = pane else { return MouseOutcome::unknown(timer) };
                    m.wp = pane;
                    log_debug!("mouse range: pane %{pane}");
                    MouseLocation::Status
                }
                Some(StatusHit::Window(window)) => {
                    let Some(window) = window else { return MouseOutcome::unknown(timer) };
                    m.w = window;
                    log_debug!("mouse range: window @{window}");
                    MouseLocation::Status
                }
                Some(StatusHit::Session(session)) => {
                    let Some(session) = session else { return MouseOutcome::unknown(timer) };
                    m.s = session;
                    log_debug!("mouse range: session ${session}");
                    MouseLocation::Status
                }
                Some(StatusHit::User) => MouseLocation::Status,
                // 3.8 gives these their own mouse locations, Control0 to
                // Control9, not made here yet. A click on one is no key.
                Some(StatusHit::Control(n)) => {
                    log_debug!("mouse range: control {n}");
                    return MouseOutcome::unknown(timer);
                }
            });
        }

        // Not on the status line: a border or a pane.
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
                log_debug!("mouse window @{} at {},{} ({}x{})", view.window, m.ox, m.oy, view.sx, view.sy);
                if px > view.sx || py > view.sy {
                    return MouseOutcome::unknown(timer);
                }
                let (px, py) = (px + m.ox, py + m.oy);
                let Some((location, pane)) = view.window_place(px, py) else {
                    return MouseOutcome::unknown(timer);
                };
                if location == MouseLocation::Pane {
                    log_debug!("mouse {x},{y} on pane %{pane}");
                } else {
                    log_debug!("mouse on pane %{pane} border");
                }
                m.wp = pane;
                m.w = view.window;
                location
            }
        };

        // A second or third click with another button, somewhere else or
        // on another pane starts a new sequence. Otherwise remember this
        // click and start the timer for the next one.
        if matches!(kind, KeyType::MouseDown | KeyType::SecondClick | KeyType::TripleClick) {
            if kind != KeyType::MouseDown
                && (r.b != self.click_button || Some(location) != self.click_location || m.wp != self.click_pane)
            {
                kind = KeyType::MouseDown;
                log_debug!("click sequence reset at {x},{y}");
                self.click = Click::One;
            }
            if kind != KeyType::TripleClick {
                self.click_event = *m;
                self.click_button = r.b;
                self.click_location = Some(location);
                self.click_pane = m.wp;
                log_debug!("click timer started");
                timer = ClickTimer::Start;
            }
        }

        let mut released = None;
        let mut moved_into = None;
        let mut key;

        // Stop dragging if needed. A double or triple click does not stop
        // it: the click timer fires the double click of a second press
        // that went on to drag. A drag ends with a MouseDragEnd key of the
        // button that started it.
        if !matches!(
            kind,
            KeyType::MouseDrag | KeyType::WheelUp | KeyType::WheelDown | KeyType::DoubleClick | KeyType::TripleClick
        ) && self.drag_flag != 0
        {
            released = self.drag_handler.take();
            key = match button_number(self.drag_flag - 1) {
                Some(n) => mouse_key(KeyType::MouseDragEnd, n, location),
                None => keyc::KEYC_MOUSE as key_code,
            };
            self.drag_flag = 0;
        } else {
            // Convert to a key binding.
            let named = |kind, button: u32| button_number(button).map(|n| mouse_key(kind, n, location));
            let made = match kind {
                KeyType::MouseMove => {
                    if location == MouseLocation::Pane {
                        moved_into = Some(m.wp);
                    }
                    Some(mouse_key(KeyType::MouseMove, 0, location))
                }
                KeyType::MouseDrag => {
                    let made = if self.drag_handler.is_some() {
                        Some(keyc::KEYC_DRAGGING as key_code)
                    } else {
                        named(KeyType::MouseDrag, MOUSE_BUTTONS(b))
                    };
                    // Begin a drag by setting the flag to a value that
                    // stands for the button. A drag from the status line
                    // keeps where it started.
                    if self.drag_flag == 0 && self.drag_status {
                        (self.drag_x, self.drag_y) = (x, y);
                    }
                    self.drag_flag = MOUSE_BUTTONS(b) + 1;
                    made
                }
                KeyType::WheelUp | KeyType::WheelDown => Some(mouse_key(kind, 0, location)),
                // 3.5a names button 10's release MouseUp1 (3.8 does not).
                KeyType::MouseUp if MOUSE_BUTTONS(b) == MOUSE_BUTTON_10 => named(KeyType::MouseUp, MOUSE_BUTTON_1),
                _ => named(kind, MOUSE_BUTTONS(b)),
            };
            let Some(made) = made else {
                return MouseOutcome { key: KEYC_UNKNOWN, timer, released, moved_into: None };
            };
            key = made;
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
        MouseOutcome { key, timer, released, moved_into }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key_codes::mouse_key_name;
    use crate::tty_keys::parser::MouseReport;

    /// Two panes side by side (%0 in columns 0 to 39, %1 in 41 to 79,
    /// the border at 40) above a status line of two rows (22 and 23).
    /// Row 0 of the status line has a left part (0 to 9), a window range
    /// (10 to 19), a range that takes no clicks (20 to 29) and a gone
    /// window (30 to 39).
    fn view() -> MouseView {
        let pane = |id, xoff, sx| PaneBox { id, xoff, yoff: 0, sx, sy: 22, visible: true };
        let range = |start, end, hit| StatusRange { start, end, hit };
        MouseView {
            session: 0,
            status_at: 22,
            status_lines: 2,
            status: vec![vec![
                range(0, 10, StatusHit::Left),
                range(10, 20, StatusHit::Window(Some(7))),
                range(20, 30, StatusHit::Nothing),
                range(30, 40, StatusHit::Window(None)),
            ]],
            sx: 80,
            sy: 22,
            window: 3,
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
        event: mouse_event,
    }

    impl Feed {
        fn new() -> Self {
            Feed { mouse: ClientMouse::default(), last: MouseReport::default(), view: view(), event: mouse_event::default() }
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
            self.event = mouse_event { report, ..mouse_event::default() };
            self.mouse.classify(&mut self.event, false, &self.view)
        }

        fn name(&mut self, b: u32, x: u32, y: u32, kind: u8) -> String {
            name(self.sgr(b, x, y, kind).key)
        }
    }

    fn name(key: key_code) -> String {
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
        assert_eq!((f.event.wp, f.event.w, f.event.s), (0, 3, 0));
        assert_eq!(f.name(0, 5, 2, b'm'), "MouseUp1Pane");
        assert_eq!(f.name(2, 50, 2, b'M'), "MouseDown3Pane");
        assert_eq!(f.event.wp, 1);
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
        assert_eq!(event.ignore, 1);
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
        f.mouse.drag_handler = Some(MouseDrag::CopySelection);
        let update = f.sgr(32, 7, 3, b'M');
        assert_eq!(update.key, keyc::KEYC_DRAGGING as key_code);
        let end = f.sgr(0, 7, 3, b'm');
        assert_eq!(name(end.key), "MouseDragEnd1Pane");
        assert_eq!(end.released, Some(MouseDrag::CopySelection));
        assert_eq!(f.mouse.drag_handler, None);
    }

    #[test]
    fn a_drag_from_the_status_line_stays_where_it_started() {
        let mut f = Feed::new();
        f.sgr(0, 12, 22, b'M');
        assert_eq!(f.name(32, 13, 22, b'M'), "MouseDrag1Status");
        assert_eq!(f.name(32, 5, 2, b'M'), "MouseDrag1Status");
        assert_eq!(f.event.w, 7);
    }

    #[test]
    fn the_border_is_found_unless_the_window_is_zoomed() {
        let mut f = Feed::new();
        assert_eq!(f.name(0, 40, 5, b'M'), "MouseDown1Border");
        let mut f = Feed::new();
        f.view.zoomed = true;
        f.view.panes = vec![PaneBox { id: 0, xoff: 0, yoff: 0, sx: 80, sy: 22, visible: true }];
        assert_eq!(f.name(0, 40, 5, b'M'), "MouseDown1Pane");
    }

    #[test]
    fn the_status_line_ranges() {
        let mut f = Feed::new();
        assert_eq!(f.name(0, 2, 22, b'M'), "MouseDown1StatusLeft");
        f.mouse.click_timer_expired();
        assert_eq!(f.name(0, 12, 22, b'M'), "MouseDown1Status");
        assert_eq!((f.event.w, f.event.wp), (7, -1));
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
        assert_eq!(moved.moved_into, Some(1));
        let on_border = f.sgr(35, 40, 3, b'M');
        assert_eq!(name(on_border.key), "MouseMoveBorder");
        assert_eq!(on_border.moved_into, None);
    }

    #[test]
    fn outside_the_window_is_no_key() {
        let mut f = Feed::new();
        f.view.sx = 30;
        assert_eq!(f.name(0, 35, 2, b'M'), "unknown");
    }
}
