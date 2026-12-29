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

//! A client's status line (3.8's `struct status_line` and the decisions
//! of status.c), without drawing, timers or options.
//!
//! A client has one [`StatusLine`] (`client.status`). It holds:
//!
//! - The screen the status lines are drawn into (the base), and while a
//!   message or the prompt shows, a second screen drawn over a copy of
//!   it (the overlay). Messages and the prompt can be open at once, so
//!   the overlay is counted: [`StatusLine::push`] makes it the first
//!   time, [`StatusLine::pop`] hands it back when the last one goes. The
//!   line is generic over the screen, so this module never makes or
//!   frees one: `status.rs` does, with `Screen::new`.
//! - For each line of status-format, what it expanded to last time and
//!   the ranges drawn on it. A line whose expansion is the same is not
//!   drawn again ([`StatusLine::update_line`]).
//! - The style the lines were last drawn with. A change draws them all.
//! - The message: its text and whether it takes keys and styles.
//! - The column of the prompt's cursor.
//!
//! `status.rs` is the adapter: it reads the options, expands the formats,
//! draws with `screen_write` and runs the timers, and asks this module what
//! to do. The free functions are the arithmetic of where the lines, the
//! message and the prompt go.

#![forbid(unsafe_code)]

use tmux_grid::{GridCell, grid_cells_equal};
use tmux_style::{Align, Style, StyleRange};

/// The most status lines (status 2 to 5).
pub const STATUS_LINES_LIMIT: usize = 5;

/// One line of status-format.
#[derive(Debug, Default)]
pub struct StatusEntry {
    /// What the format expanded to when the line was drawn last.
    expanded: Option<Vec<u8>>,
    /// The ranges drawn on the line.
    ranges: Vec<StyleRange>,
}

impl StatusEntry {
    /// What the line's format expanded to when it was drawn last.
    pub fn expanded(&self) -> Option<&[u8]> {
        self.expanded.as_deref()
    }

    /// The ranges drawn on the line.
    pub fn ranges(&self) -> &[StyleRange] {
        &self.ranges
    }
}

/// A message on the status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusMessage {
    /// The text as it was set.
    pub text: String,
    /// Whether styles in the text are shown as text (`#[...]` is not
    /// a style). Errors are shown so.
    pub ignore_styles: bool,
}

impl StatusMessage {
    /// The text for #{message} in message-format: with styles ignored,
    /// every # is doubled so it is drawn as it is (3.8's
    /// `status_message_escape`).
    pub fn format_text(&self) -> String {
        if self.ignore_styles {
            self.text.replace('#', "##")
        } else {
            self.text.clone()
        }
    }
}

/// What a key does while a message shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageKey {
    /// No message shows: the key goes on.
    NoMessage,
    /// The message ignores keys (display-message -N): the key is dropped.
    Ignore,
    /// The key clears the message and goes on.
    Clear,
}

/// A client's status line. `S` is the screen type.
pub struct StatusLine<S> {
    base: S,
    overlay: Option<S>,
    /// How many of the message and the prompt use the overlay.
    depth: u32,
    style: GridCell,
    entries: [StatusEntry; STATUS_LINES_LIMIT],
    message: Option<StatusMessage>,
    /// Whether keys are ignored while a message shows. Set only by a
    /// message with a delay, and kept until the next one sets it, as
    /// 3.8 does: a message without a delay after one with -N ignores
    /// keys too.
    ignore_keys: bool,
    /// The column of the prompt's cursor, set when the prompt is drawn.
    pub prompt_cx: u32,
}

impl<S> StatusLine<S> {
    /// A status line drawing into `base`, last drawn with `style` (3.8
    /// starts with a zeroed cell).
    pub fn new(base: S, style: GridCell) -> Self {
        Self {
            base,
            overlay: None,
            depth: 0,
            style,
            entries: Default::default(),
            message: None,
            ignore_keys: false,
            prompt_cx: 0,
        }
    }

    /// The screen the status lines are drawn into, to read.
    pub fn base(&self) -> &S {
        &self.base
    }

    /// The screen the status lines are drawn into, to draw.
    pub fn base_mut(&mut self) -> &mut S {
        &mut self.base
    }

    /// Whether a message or the prompt has the overlay.
    pub fn overlaid(&self) -> bool {
        self.overlay.is_some()
    }

    /// The screen the client shows, to read: the overlay while a message
    /// or the prompt has it, otherwise the base.
    pub fn active(&self) -> &S {
        self.overlay.as_ref().unwrap_or(&self.base)
    }

    /// The screen the client shows, to change.
    pub fn active_mut(&mut self) -> &mut S {
        self.overlay.as_mut().unwrap_or(&mut self.base)
    }

    /// The base and the overlay, to change both (a resize of the base
    /// while the overlay is drawn from it).
    pub fn base_and_active(&mut self) -> (&mut S, Option<&mut S>) {
        (&mut self.base, self.overlay.as_mut())
    }

    /// A message or the prompt starts using the overlay. `make` makes
    /// it when nothing has it yet (`status_push_screen`).
    pub fn push(&mut self, make: impl FnOnce() -> S) {
        if self.overlay.is_none() {
            self.overlay = Some(make());
        }
        self.depth += 1;
    }

    /// A message or the prompt stops using the overlay. When nothing
    /// uses it any more it is handed back, for the caller to free
    /// (`status_pop_screen`).
    pub fn pop(&mut self) -> Option<S> {
        debug_assert!(self.depth > 0, "status line popped more than pushed");
        self.depth = self.depth.saturating_sub(1);
        if self.depth == 0 { self.overlay.take() } else { None }
    }

    /// Takes the overlay off whatever uses it, for the caller to free
    /// when the client goes.
    pub fn take_overlay(&mut self) -> Option<S> {
        self.depth = 0;
        self.overlay.take()
    }

    /// Remembers `style` as the one the lines are drawn with. True if it
    /// changed, which draws every line again.
    pub fn set_style(&mut self, style: GridCell) -> bool {
        if grid_cells_equal(&self.style, &style) {
            return false;
        }
        self.style = style;
        true
    }

    /// The lines of status-format.
    pub fn entries(&self) -> &[StatusEntry] {
        &self.entries
    }

    /// Line `line` of status-format expanded to `expanded`. Unless
    /// `force` is set, a line that expanded to the same text as last time
    /// is left as it is (None). Otherwise the text is kept, the line's
    /// ranges are emptied and handed back to be drawn again.
    pub fn update_line(&mut self, line: usize, expanded: Vec<u8>, force: bool) -> Option<&mut Vec<StyleRange>> {
        let entry = self.entries.get_mut(line)?;
        if !force && entry.expanded.as_deref() == Some(expanded.as_slice()) {
            return None;
        }
        entry.expanded = Some(expanded);
        entry.ranges.clear();
        Some(&mut entry.ranges)
    }

    /// The range at column `x` of status line `y` (`status_get_range`).
    pub fn range_at(&self, x: u32, y: u32) -> Option<StyleRange> {
        self.entries
            .get(y as usize)?
            .ranges
            .iter()
            .find(|sr| x >= sr.start && x < sr.end)
            .copied()
    }

    /// The message that shows, if any.
    pub fn message(&self) -> Option<&StatusMessage> {
        self.message.as_ref()
    }

    /// Shows `message`. With a delay (`timed`, -d not 0) whether it
    /// ignores keys is `ignore_keys`, otherwise it stays as the last
    /// message with a delay left it (3.8). The caller clears the message
    /// before and pushes the overlay.
    pub fn set_message(&mut self, message: StatusMessage, timed: bool, ignore_keys: bool) {
        debug_assert!(self.message.is_none(), "a message set over another");
        if timed {
            self.ignore_keys = ignore_keys;
        }
        self.message = Some(message);
    }

    /// Takes the message off. The caller pops the overlay if there was
    /// one.
    pub fn take_message(&mut self) -> Option<StatusMessage> {
        self.message.take()
    }

    /// What a key does now (3.8's `server_client_key_callback`).
    pub fn message_key(&self) -> MessageKey {
        match self.message {
            None => MessageKey::NoMessage,
            Some(_) if self.ignore_keys => MessageKey::Ignore,
            Some(_) => MessageKey::Clear,
        }
    }
}

/// The terminal row of the first status line, or -1 for none
/// (`status_at_line`). `statusat` is the session's cached position (-1
/// off, 0 top, 1 bottom), `sy` the terminal's rows and `lines` how many
/// status lines the client has.
pub fn at_line(off: bool, statusat: i32, sy: u32, lines: u32) -> i32 {
    if off {
        return -1;
    }
    if statusat != 1 {
        return statusat;
    }
    sy as i32 - lines as i32
}

/// The status line the message and the prompt are on (0 the first): the
/// message-line option, the last line when it is past it
/// (`status_prompt_line_at`). 0 without status lines.
pub fn prompt_line(lines: u32, message_line: u32) -> u32 {
    if lines == 0 {
        return 0;
    }
    message_line.min(lines - 1)
}

/// The terminal row of the prompt (`status_prompt_screen_line`): `line`
/// from the top with the status line at the top, otherwise counted from
/// the bottom, and the last row if that does not fit.
pub fn prompt_screen_line(top: bool, sy: u32, lines: u32, line: u32) -> u32 {
    if top {
        return line;
    }
    let n = lines - line;
    if n <= sy { sy - n } else { sy.wrapping_sub(1) }
}

/// How many lines the overlay has: the status lines, or one when there
/// are none and the message or the prompt takes the last row.
pub fn overlay_lines(lines: u32) -> u32 {
    lines.max(1)
}

/// Where the message and the prompt go on a line `sx` wide: the first
/// column and the width (`status_message_area`). message-style gives
/// both, `style` is None when it does not parse. Its width directive is
/// columns or a percentage of the line, and the whole line when it is
/// not given, 0 or wider than the line. Its align directive places the
/// area.
pub fn message_area(sx: u32, style: Option<&Style>) -> (u32, u32) {
    let mut w = match style {
        Some(sy) if sy.width >= 0 => {
            // width is not negative here.
            let width = sy.width.unsigned_abs();
            if sy.width_percentage {
                // As 3.8, in unsigned arithmetic.
                sx.wrapping_mul(width) / 100
            } else {
                width
            }
        }
        _ => sx,
    };
    if w == 0 || w > sx {
        w = sx;
    }
    let x = match style.map(|sy| sy.align) {
        Some(Align::Centre | Align::AbsoluteCentre) => (sx - w) / 2,
        Some(Align::Right) => sx - w,
        _ => 0,
    };
    (x, w)
}

#[cfg(test)]
mod tests {
    use tmux_grid::GRID_DEFAULT_CELL;
    use tmux_style::RangeType;
    use tmux_types::Colour;

    use super::*;

    fn range(kind: RangeType, start: u32, end: u32) -> StyleRange {
        StyleRange {
            kind,
            argument: 0,
            string: [0; 16],
            start,
            end,
        }
    }

    fn line() -> StatusLine<&'static str> {
        StatusLine::new("base", GRID_DEFAULT_CELL)
    }

    #[test]
    fn the_overlay_is_made_once_and_handed_back_by_the_last_pop() {
        let mut sl = line();
        let mut made = 0;
        sl.push(|| {
            made += 1;
            "overlay"
        });
        sl.push(|| {
            made += 1;
            "another"
        });
        assert_eq!(made, 1);
        assert_eq!(*sl.active_mut(), "overlay");
        assert_eq!(*sl.base_mut(), "base");
        assert_eq!(sl.pop(), None);
        assert!(sl.overlaid());
        assert_eq!(sl.pop(), Some("overlay"));
        assert_eq!(*sl.active_mut(), "base");
        assert!(!sl.overlaid());
    }

    #[test]
    fn take_overlay_empties_the_count() {
        let mut sl = line();
        sl.push(|| "overlay");
        sl.push(|| "overlay");
        assert_eq!(sl.take_overlay(), Some("overlay"));
        sl.push(|| "new");
        assert_eq!(sl.pop(), Some("new"));
    }

    #[test]
    fn a_line_is_drawn_again_only_when_it_changed_or_is_forced() {
        let mut sl = line();
        let ranges = sl.update_line(0, b"one".to_vec(), false).unwrap();
        ranges.push(range(RangeType::Left, 0, 3));
        assert!(sl.update_line(0, b"one".to_vec(), false).is_none());
        assert_eq!(sl.entries()[0].ranges().len(), 1);
        let ranges = sl.update_line(0, b"one".to_vec(), true).unwrap();
        assert!(ranges.is_empty());
        assert!(sl.update_line(0, b"two".to_vec(), false).is_some());
        assert!(sl.update_line(STATUS_LINES_LIMIT, b"x".to_vec(), true).is_none());
    }

    #[test]
    fn range_at_finds_the_range_under_a_column() {
        let mut sl = line();
        let ranges = sl.update_line(1, b"x".to_vec(), false).unwrap();
        ranges.push(range(RangeType::Left, 0, 3));
        ranges.push(range(RangeType::Right, 5, 8));
        assert_eq!(sl.range_at(2, 1).map(|r| r.kind), Some(RangeType::Left));
        assert_eq!(sl.range_at(3, 1), None);
        assert_eq!(sl.range_at(7, 1).map(|r| r.kind), Some(RangeType::Right));
        assert_eq!(sl.range_at(8, 1), None);
        assert_eq!(sl.range_at(2, 0), None);
        assert_eq!(sl.range_at(2, 9), None);
    }

    #[test]
    fn a_style_change_is_reported_once() {
        let mut sl = line();
        let mut gc = GRID_DEFAULT_CELL;
        assert!(!sl.set_style(gc));
        gc.fg = Colour::from_raw(2);
        assert!(sl.set_style(gc));
        assert!(!sl.set_style(gc));
    }

    fn message(text: &str, ignore_styles: bool) -> StatusMessage {
        StatusMessage {
            text: text.to_string(),
            ignore_styles,
        }
    }

    #[test]
    fn keys_clear_a_message_unless_it_ignores_them() {
        let mut sl = line();
        assert_eq!(sl.message_key(), MessageKey::NoMessage);
        sl.set_message(message("a", false), true, false);
        assert_eq!(sl.message_key(), MessageKey::Clear);
        sl.take_message();
        sl.set_message(message("b", false), true, true);
        assert_eq!(sl.message_key(), MessageKey::Ignore);
        assert_eq!(sl.take_message().map(|m| m.text), Some("b".to_string()));
        assert_eq!(sl.message_key(), MessageKey::NoMessage);
    }

    #[test]
    fn a_message_without_a_delay_keeps_the_last_ignore_keys() {
        let mut sl = line();
        sl.set_message(message("a", false), true, true);
        sl.take_message();
        sl.set_message(message("b", false), false, false);
        assert_eq!(sl.message_key(), MessageKey::Ignore);
    }

    #[test]
    fn hashes_are_doubled_when_styles_are_ignored() {
        assert_eq!(message("a #[x] #b", true).format_text(), "a ##[x] ##b");
        assert_eq!(message("a #[x]", false).format_text(), "a #[x]");
    }

    #[test]
    fn line_arithmetic() {
        assert_eq!(at_line(true, 0, 24, 1), -1);
        assert_eq!(at_line(false, -1, 24, 0), -1);
        assert_eq!(at_line(false, 0, 24, 2), 0);
        assert_eq!(at_line(false, 1, 24, 2), 22);

        assert_eq!(prompt_line(0, 3), 0);
        assert_eq!(prompt_line(3, 1), 1);
        assert_eq!(prompt_line(3, 4), 2);

        assert_eq!(prompt_screen_line(true, 24, 3, 1), 1);
        assert_eq!(prompt_screen_line(false, 24, 3, 0), 21);
        assert_eq!(prompt_screen_line(false, 24, 3, 2), 23);
        assert_eq!(prompt_screen_line(false, 2, 3, 0), 1);

        assert_eq!(overlay_lines(0), 1);
        assert_eq!(overlay_lines(3), 3);
    }

    fn style(width: i32, width_percentage: bool, align: Align) -> Style {
        Style {
            width,
            width_percentage,
            align,
            ..Style::new(&GRID_DEFAULT_CELL)
        }
    }

    #[test]
    fn the_message_area_is_the_whole_line_without_a_width() {
        assert_eq!(message_area(80, None), (0, 80));
        assert_eq!(message_area(80, Some(&style(-1, false, Align::Right))), (0, 80));
        assert_eq!(message_area(80, Some(&style(-1, false, Align::Centre))), (0, 80));
    }

    #[test]
    fn the_message_area_takes_the_width_of_the_style() {
        assert_eq!(message_area(80, Some(&style(20, false, Align::Default))), (0, 20));
        assert_eq!(message_area(80, Some(&style(20, false, Align::Left))), (0, 20));
        assert_eq!(message_area(80, Some(&style(20, false, Align::Right))), (60, 20));
        assert_eq!(message_area(80, Some(&style(20, false, Align::Centre))), (30, 20));
        assert_eq!(message_area(80, Some(&style(21, false, Align::AbsoluteCentre))), (29, 21));
        assert_eq!(message_area(80, Some(&style(50, true, Align::Right))), (40, 40));
        assert_eq!(message_area(80, Some(&style(10, true, Align::Centre))), (36, 8));
    }

    #[test]
    fn the_message_area_is_the_whole_line_for_a_width_of_0_or_too_wide() {
        assert_eq!(message_area(80, Some(&style(0, false, Align::Right))), (0, 80));
        assert_eq!(message_area(80, Some(&style(81, false, Align::Right))), (0, 80));
        assert_eq!(message_area(80, Some(&style(1, true, Align::Right))), (0, 80));
        assert_eq!(message_area(80, Some(&style(200, true, Align::Centre))), (0, 80));
    }
}
