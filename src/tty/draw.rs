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

/// Draws `nx` cells of row `py` of screen `s` from column `px` on the
/// terminal at `atx`, `aty`. It draws all of them: a caller that may be
/// under an overlay uses [`tty_draw_line_visible`].
///
/// # Safety
/// `c` (with its terminal) must be valid.
#[expect(clippy::too_many_arguments, reason = "the arguments of tmux's tty_draw_line")]
pub unsafe fn tty_draw_line(
    c: *mut Client,
    screen: &Screen,
    px: u32,
    py: u32,
    nx: u32,
    atx: u32,
    aty: u32,
    style: &OutStyle<'_>,
) {
    unsafe {
        let overlay = overlay_cut(c).is_some();
        (*c).with_tty_out(|o| o.draw_line(screen, px, py, nx, atx, aty, style, overlay));
    }
}

/// Draws a line as [`tty_draw_line`] does, in the parts that an overlay
/// (a popup, a menu) leaves visible.
///
/// # Safety
/// As [`tty_draw_line`].
#[expect(clippy::too_many_arguments, reason = "the arguments of tmux's tty_draw_line")]
pub unsafe fn tty_draw_line_visible(
    c: *mut Client,
    screen: &Screen,
    px: u32,
    py: u32,
    nx: u32,
    atx: u32,
    aty: u32,
    style: &OutStyle<'_>,
) {
    unsafe {
        let cut = overlay_cut(c);
        tty_draw_line_cut((*c).id, cut.as_ref().map(|o| o as &dyn Overlay), screen, px, py, nx, atx, aty, style);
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
#[expect(clippy::too_many_arguments, reason = "the arguments of the C function and the cut")]
pub fn tty_draw_line_cut(
    cid: ClientId,
    overlay: Option<&dyn Overlay>,
    screen: &Screen,
    px: u32,
    py: u32,
    nx: u32,
    atx: u32,
    aty: u32,
    style: &OutStyle<'_>,
) {
    try_with_tty(cid, |tty| {
        tty_out(tty, |o| o.draw_line_visible(screen, px, py, nx, atx, aty, style, overlay));
    });
}
