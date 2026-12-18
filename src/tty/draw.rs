//! Drawing a line of a screen on a terminal (tmux 3.8's tty-draw.c).
//!
//! `line.rs` decides what to write: runs of text in one style and
//! stretches to clear. This file writes them to a tty and has the entry
//! points the rest of the server calls.

pub mod line;

use tmux_grid::{GRID_DEFAULT_CELL, GridCell};

use crate::colour::ColourPalette;
use crate::overlay::overlay_cut;
use crate::screen::Screen;
use crate::server::client::{Client, ClientId};
use crate::tty::cmd::Overlay;
use crate::tty::out::{OutStyle, TtyLinks};
use crate::tty::{try_with_tty, tty_out};

/// What screen `s` is drawn against: `defaults` for its default
/// colours, `palette` if any and the screen's hyperlinks.
pub fn tty_style_of<'a>(
    s: &'a Screen,
    defaults: &'a GridCell,
    palette: Option<&'a ColourPalette>,
) -> OutStyle<'a> {
    OutStyle {
        defaults,
        palette,
        links: s.hyperlinks().map(|hl| hl as &dyn TtyLinks),
        dim: 0,
    }
}

/// The style tmux uses when a caller has none: the default cell, no
/// palette and the screen's hyperlinks.
pub fn tty_style_plain(s: &Screen) -> OutStyle<'_> {
    tty_style_of(s, &GRID_DEFAULT_CELL, None)
}

/// Which cells of a screen's row to draw, and where on the terminal:
/// `nx` cells of row `py` from column `px`, drawn at `atx`, `aty`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TtyLine {
    /// First column of the screen's row to draw.
    pub px: u32,
    /// Row of the screen.
    pub py: u32,
    /// How many columns to draw.
    pub nx: u32,
    /// Terminal column the first one is drawn at.
    pub atx: u32,
    /// Terminal row the line is drawn on.
    pub aty: u32,
}

/// Draws `line` of `screen` on the terminal of `c`. It draws all of it:
/// a caller that may be under an overlay uses [`tty_draw_line_visible`].
///
/// # Safety
/// `c` (with its terminal) must be valid.
pub unsafe fn tty_draw_line(c: *mut Client, screen: &Screen, line: TtyLine, style: &OutStyle<'_>) {
    unsafe {
        let overlay = overlay_cut(&*c).is_some();
        (*c).with_tty_out(|o| o.draw_line(screen, line, style, overlay));
    }
}

/// Draws a line as [`tty_draw_line`] does, in the parts that an overlay
/// (a popup, a menu) leaves visible.
///
/// # Safety
/// As [`tty_draw_line`].
pub unsafe fn tty_draw_line_visible(c: *mut Client, screen: &Screen, line: TtyLine, style: &OutStyle<'_>) {
    unsafe {
        let cut = overlay_cut(&*c);
        tty_draw_line_cut((*c).id, cut.as_ref().map(|o| o as &dyn Overlay), screen, line, style);
    }
}

/// Draws a line of `screen` on the terminal of client `cid` as
/// [`tty_draw_line`] does, in the parts that `overlay` leaves visible:
/// for what lies over the client's own overlay (the menu of a popup),
/// or nothing for an overlay drawn whole. Nothing is drawn once the
/// client is freed.
///
/// # Panics
/// When the terminal is not open.
pub fn tty_draw_line_cut(
    cid: ClientId,
    overlay: Option<&dyn Overlay>,
    screen: &Screen,
    line: TtyLine,
    style: &OutStyle<'_>,
) {
    try_with_tty(cid, |tty| {
        tty_out(tty, |o| o.draw_line_visible(screen, line, style, overlay));
    });
}
