// Copyright (c) 2019 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! Where display-popup puts a popup and display-menu a menu
//! (`cmd_display_menu_get_position` and `cmd_display_menu_get_menu_pos`
//! of 3.8's cmd-display-menu.c).
//!
//! -x and -y are formats. They are expanded with the target's values
//! and the popup_* values made here from a [`PlaceView`], the plain
//! values the host collects: the client's terminal, its status lines,
//! the part of the window it shows, the target pane and the mouse. A
//! letter stands for one of the values ([`template`]). The expanded
//! text is read as a number and kept on the terminal (a popup) or in
//! the window (a menu). -y gives the bottom line.
//!
//! The arithmetic is 3.8's, also where C's unsigned arithmetic wraps:
//! the values are printed as C prints them, and the tests in
//! `tests/overlays.rs` compare the result with 3.8.

#![forbid(unsafe_code)]

/// What a placement reads, as plain values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlaceView {
    /// The client's terminal: columns and rows.
    pub term: (u32, u32),
    /// The client's status lines, None when it shows none.
    pub status: Option<StatusPlace>,
    /// The part of the window the client shows: its offset and size
    /// (`tty_window_offset`).
    pub view: (u32, u32, u32, u32),
    /// The target window's size.
    pub window: (u32, u32),
    /// The target pane: offset and size in the window.
    pub pane: (i32, i32, u32, u32),
    /// The mouse event the command runs for, if there is one.
    pub mouse: Option<MousePlace>,
    /// Where the window's menu was last (`menu_last_px` and `_py`).
    pub last_menu: (u32, u32),
}

/// A client's status lines as a placement sees them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatusPlace {
    /// The first line of the status lines on the terminal
    /// (`status_at_line`, not -1).
    pub at_line: i32,
    /// How many lines there are (`status_line_size`).
    pub lines: u32,
    /// Whether status-position is top.
    pub top: bool,
    /// The line and column of the target window's range, if a line has
    /// one.
    pub window_range: Option<(u32, u32)>,
}

/// The mouse event as a placement sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MousePlace {
    /// Where on the terminal.
    pub x: u32,
    pub y: u32,
    /// Where the status lines were when the mouse was read
    /// (`statusat`, -1 for none) and how many (`statuslines`).
    pub statusat: i32,
    pub statuslines: u32,
}

/// What is placed: a popup on the terminal or a menu in the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placed {
    Popup,
    Menu,
}

/// A popup_* value.
pub type Value = (&'static str, String);

/// The format `arg` (-x when `x`, otherwise -y) stands for: a letter
/// names a popup_* value, anything else is the format itself, and no
/// argument is the centre. L (the last place) is only a menu's.
pub fn template(placed: Placed, x: bool, arg: Option<&[u8]>) -> Vec<u8> {
    let name = match (arg, x) {
        (None | Some(b"C"), true) => "popup_centre_x",
        (None | Some(b"C"), false) => "popup_centre_y",
        (Some(b"R"), true) => "popup_pane_right",
        (Some(b"P"), true) => "popup_pane_left",
        (Some(b"P"), false) => "popup_pane_bottom",
        (Some(b"M"), true) => "popup_mouse_centre_x",
        (Some(b"M"), false) => "popup_mouse_top",
        (Some(b"S"), false) => "popup_status_line_y",
        (Some(b"W"), true) => "popup_window_status_line_x",
        (Some(b"W"), false) => "popup_window_status_line_y",
        (Some(b"L"), true) if placed == Placed::Menu => "popup_last_x",
        (Some(b"L"), false) if placed == Placed::Menu => "popup_last_y",
        (Some(arg), _) => return arg.to_vec(),
    };
    format!("#{{{name}}}").into_bytes()
}

/// The popup_* values for a popup of `w` by `h` on the terminal, or
/// None when it does not fit.
pub fn popup_values(v: &PlaceView, w: u32, h: u32) -> Option<Vec<Value>> {
    let (sx, sy) = v.term;
    if w > sx || h > sy {
        return None;
    }
    let mut out: Vec<Value> = Vec::new();
    let mut add = |name: &'static str, value: String| out.push((name, value));
    if let Some(m) = v.mouse {
        add("popup_mouse_x", m.x.to_string());
        add("popup_mouse_y", m.y.to_string());
    }

    // The line the window starts on.
    let mut top: i32 = 0;
    if let Some(status) = v.status {
        let lines = status.lines;
        top = if status.at_line == 0 { lines as i32 } else { 0 };
        if let Some((line, start)) = status.window_range {
            add("popup_window_status_line_x", start.to_string());
            let y = if status.top {
                line + 1 + h
            } else {
                sy.wrapping_sub(lines).wrapping_add(line)
            };
            add("popup_window_status_line_y", y.to_string());
        }
        let y = if status.top { lines + h } else { sy.wrapping_sub(lines) };
        add("popup_status_line_y", y.to_string());
    }

    add("popup_width", w.to_string());
    add("popup_height", h.to_string());

    let n = i64::from(sx.wrapping_sub(1)) / 2 - i64::from(w / 2);
    add("popup_centre_x", n.max(0).to_string());
    let n = i64::from(sy.wrapping_sub(1) / 2 + h / 2);
    add(
        "popup_centre_y",
        if n >= i64::from(sy) { (sy - h).to_string() } else { n.to_string() },
    );

    if let Some(m) = v.mouse {
        let n = i64::from(m.x) - i64::from(w / 2);
        add("popup_mouse_centre_x", n.max(0).to_string());
        // C subtracts in unsigned arithmetic, which wraps when the mouse
        // is nearer the top than half the popup, and the result then
        // counts as past the bottom.
        let n = i64::from(m.y.wrapping_sub(h / 2));
        add(
            "popup_mouse_centre_y",
            if n + i64::from(h) >= i64::from(sy) { (sy - h).to_string() } else { n.to_string() },
        );
        let n = i64::from(m.y) + i64::from(h);
        add(
            "popup_mouse_top",
            if n >= i64::from(sy) { (sy - 1).to_string() } else { n.to_string() },
        );
        // As above: wraps in C, and is printed as it is.
        add("popup_mouse_bottom", i64::from(m.y.wrapping_sub(h)).to_string());
    }

    let (ox, oy, _, _) = v.view;
    let (xoff, yoff, psx, psy) = v.pane;
    let n = i64::from(top) + i64::from(yoff) - i64::from(oy) + i64::from(h);
    add(
        "popup_pane_top",
        if n >= i64::from(sy) { (sy - h).to_string() } else { n.to_string() },
    );
    // C adds and subtracts as int.
    let bottom = top
        .wrapping_add(yoff)
        .wrapping_add(psy as i32)
        .wrapping_sub(oy as i32);
    add("popup_pane_bottom", bottom.to_string());
    add("popup_pane_left", (xoff as u32).wrapping_sub(ox).to_string());
    let n = i64::from(xoff) + i64::from(psx) - i64::from(ox) - i64::from(w);
    add("popup_pane_right", n.max(0).to_string());
    Some(out)
}

/// Where a popup of `w` by `h` goes, from -x and -y expanded.
pub fn popup_place(term: (u32, u32), w: u32, h: u32, x: &[u8], y: &[u8]) -> (u32, u32) {
    let (sx, sy) = (i64::from(term.0), i64::from(term.1));
    let (w, h) = (i64::from(w), i64::from(h));
    let mut n = strtol(x);
    if n + w >= sx {
        n = sx - w;
    } else if n < 0 {
        n = 0;
    }
    let px = n;
    let mut n = strtol(y);
    n = if n < h { 0 } else { n - h };
    if n + h >= sy {
        n = sy - h;
    } else if n < 0 {
        n = 0;
    }
    (px as u32, n as u32)
}

/// The popup_* values for a menu of `w` by `h` in the target's window,
/// in window coordinates (the mouse and the status line through the
/// client's view of the window).
pub fn menu_values(v: &PlaceView, w: u32, h: u32) -> Vec<Value> {
    let (wsx, wsy) = (i64::from(v.window.0), i64::from(v.window.1));
    let (w, h) = (i64::from(w), i64::from(h));
    let max_y = (wsy - h).max(0);
    let (ox, oy, _, vsy) = v.view;
    let (ox, oy, vsy) = (i64::from(ox), i64::from(oy), i64::from(vsy));
    let mut out: Vec<Value> = Vec::new();
    let mut add = |name: &'static str, value: i64| out.push((name, value.to_string()));

    let mouse = v.mouse.map(|m| {
        let x = i64::from(m.x) + ox;
        let y = if m.statusat == 0 {
            if m.y >= m.statuslines {
                i64::from(m.y - m.statuslines) + oy
            } else {
                oy
            }
        } else if m.statusat > 0 && m.y >= m.statusat as u32 {
            oy + vsy - 1
        } else {
            i64::from(m.y) + oy
        };
        (x, y)
    });
    if let Some((x, y)) = mouse {
        add("popup_mouse_x", x);
        add("popup_mouse_y", y);
    }

    add("popup_last_x", i64::from(v.last_menu.0));
    add("popup_last_y", i64::from(v.last_menu.1) + h);

    if let Some(status) = v.status.filter(|s| s.lines != 0) {
        if let Some((_, start)) = status.window_range {
            add("popup_window_status_line_x", i64::from(start) + ox);
            add("popup_window_status_line_y", if status.top { h } else { wsy });
        }
        add("popup_status_line_y", if status.top { h } else { wsy });
    }

    add("popup_width", w);
    add("popup_height", h);

    add("popup_centre_x", ((wsx - 1) / 2 - w / 2).max(0));
    let n = (wsy - 1) / 2 + h / 2;
    add("popup_centre_y", if n >= wsy { max_y } else { n });

    if let Some((x, y)) = mouse {
        add("popup_mouse_centre_x", (x - w / 2).max(0));
        let n = y - h / 2;
        add("popup_mouse_centre_y", if n + h >= wsy { max_y } else { n });
        let n = y + h;
        add("popup_mouse_top", if n >= wsy { wsy - 1 } else { n });
        add("popup_mouse_bottom", (y - h).max(0));
    }

    let (xoff, yoff, psx, psy) = v.pane;
    let (xoff, yoff) = (i64::from(xoff), i64::from(yoff));
    let n = yoff + h;
    add("popup_pane_top", if n >= wsy { max_y } else { n });
    add("popup_pane_bottom", yoff + i64::from(psy));
    add("popup_pane_left", xoff);
    add("popup_pane_right", (xoff + i64::from(psx) - w).max(0));
    out
}

/// Where a menu of `w` by `h` goes in a window of `window` size, from -x
/// and -y expanded. It is kept in the window.
pub fn menu_place(window: (u32, u32), w: u32, h: u32, x: &[u8], y: &[u8]) -> (u32, u32) {
    let (wsx, wsy) = (i64::from(window.0), i64::from(window.1));
    let (w, h) = (i64::from(w), i64::from(h));
    let max_x = (wsx - w).max(0);
    let max_y = (wsy - h).max(0);
    let px = strtol(x).max(0).min(max_x);
    let n = strtol(y);
    let py = if n < h { 0 } else { n - h }.min(max_y);
    (px as u32, py as u32)
}

/// `text` read as strtol reads it in base 10: spaces, a sign, digits, and
/// 0 when there are none. A number out of range saturates.
fn strtol(text: &[u8]) -> i64 {
    let mut rest = text;
    while let [b' ' | b'\t' | b'\n' | b'\r' | b'\x0b' | b'\x0c', tail @ ..] = rest {
        rest = tail;
    }
    let negative = match rest {
        [b'-', tail @ ..] => {
            rest = tail;
            true
        }
        [b'+', tail @ ..] => {
            rest = tail;
            false
        }
        _ => false,
    };
    let mut n: i64 = 0;
    for &b in rest.iter().take_while(|b| b.is_ascii_digit()) {
        let digit = i64::from(b - b'0');
        n = if negative {
            n.saturating_mul(10).saturating_sub(digit)
        } else {
            n.saturating_mul(10).saturating_add(digit)
        };
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value<'a>(values: &'a [Value], name: &str) -> Option<&'a str> {
        values.iter().find(|(n, _)| *n == name).map(|(_, v)| v.as_str())
    }

    /// A 40 by 12 terminal with a status line at the bottom that shows
    /// a 40 by 11 window, its right pane at column 20.
    fn view() -> PlaceView {
        PlaceView {
            term: (40, 12),
            status: Some(StatusPlace {
                at_line: 11,
                lines: 1,
                top: false,
                window_range: Some((0, 4)),
            }),
            view: (0, 0, 40, 11),
            window: (40, 11),
            pane: (20, 0, 20, 11),
            mouse: None,
            last_menu: (3, 4),
        }
    }

    #[test]
    fn letters_stand_for_values() {
        assert_eq!(template(Placed::Popup, true, None), b"#{popup_centre_x}");
        assert_eq!(template(Placed::Popup, false, Some(b"S")), b"#{popup_status_line_y}");
        assert_eq!(template(Placed::Menu, true, Some(b"L")), b"#{popup_last_x}");
        assert_eq!(template(Placed::Popup, true, Some(b"L")), b"L");
        assert_eq!(template(Placed::Popup, false, Some(b"R")), b"R");
        assert_eq!(template(Placed::Menu, true, Some(b"#{a}")), b"#{a}");
    }

    #[test]
    fn popup_values_of_a_pane_and_status_line() {
        let values = popup_values(&view(), 12, 4).unwrap();
        assert_eq!(value(&values, "popup_centre_x"), Some("13"));
        assert_eq!(value(&values, "popup_centre_y"), Some("7"));
        assert_eq!(value(&values, "popup_pane_left"), Some("20"));
        assert_eq!(value(&values, "popup_pane_right"), Some("28"));
        assert_eq!(value(&values, "popup_pane_top"), Some("4"));
        assert_eq!(value(&values, "popup_pane_bottom"), Some("11"));
        assert_eq!(value(&values, "popup_status_line_y"), Some("11"));
        assert_eq!(value(&values, "popup_window_status_line_x"), Some("4"));
        assert_eq!(value(&values, "popup_window_status_line_y"), Some("11"));
        assert_eq!(value(&values, "popup_mouse_x"), None);
    }

    #[test]
    fn a_popup_too_big_has_no_place() {
        assert_eq!(popup_values(&view(), 41, 4), None);
        assert_eq!(popup_values(&view(), 10, 13), None);
    }

    #[test]
    fn a_mouse_near_the_top_wraps_as_in_c() {
        let v = PlaceView {
            mouse: Some(MousePlace { x: 1, y: 1, statusat: 11, statuslines: 1 }),
            ..view()
        };
        let values = popup_values(&v, 12, 6).unwrap();
        assert_eq!(value(&values, "popup_mouse_centre_x"), Some("0"));
        // 1 - 3 wraps, so the popup counts as past the bottom.
        assert_eq!(value(&values, "popup_mouse_centre_y"), Some("6"));
        assert_eq!(value(&values, "popup_mouse_bottom"), Some("4294967291"));
        assert_eq!(value(&values, "popup_mouse_top"), Some("7"));
    }

    #[test]
    fn a_popup_is_kept_on_the_terminal() {
        assert_eq!(popup_place((40, 12), 12, 4, b"13", b"7"), (13, 3));
        assert_eq!(popup_place((40, 12), 12, 4, b"99", b"99"), (28, 8));
        assert_eq!(popup_place((40, 12), 12, 4, b"-5", b"-5"), (0, 0));
        assert_eq!(popup_place((40, 12), 12, 4, b"x", b""), (0, 0));
    }

    #[test]
    fn menu_values_in_the_window() {
        let v = PlaceView {
            view: (5, 2, 40, 11),
            mouse: Some(MousePlace { x: 3, y: 11, statusat: 11, statuslines: 1 }),
            ..view()
        };
        let values = menu_values(&v, 10, 4);
        // The mouse on the status line is on the window's last line.
        assert_eq!(value(&values, "popup_mouse_x"), Some("8"));
        assert_eq!(value(&values, "popup_mouse_y"), Some("12"));
        assert_eq!(value(&values, "popup_last_y"), Some("8"));
        assert_eq!(value(&values, "popup_window_status_line_x"), Some("9"));
        assert_eq!(value(&values, "popup_status_line_y"), Some("11"));
        assert_eq!(value(&values, "popup_pane_right"), Some("30"));
        assert_eq!(value(&values, "popup_mouse_top"), Some("10"));
    }

    #[test]
    fn a_menu_is_kept_in_the_window() {
        assert_eq!(menu_place((40, 11), 10, 4, b"35", b"2"), (30, 0));
        assert_eq!(menu_place((40, 11), 10, 4, b"-1", b"20"), (0, 7));
        assert_eq!(menu_place((8, 3), 10, 4, b"5", b"5"), (0, 0));
    }

    #[test]
    fn numbers_read_as_strtol_reads_them() {
        assert_eq!(strtol(b" -12x"), -12);
        assert_eq!(strtol(b"+7"), 7);
        assert_eq!(strtol(b"abc"), 0);
        assert_eq!(strtol(b"99999999999999999999"), i64::MAX);
    }
}
