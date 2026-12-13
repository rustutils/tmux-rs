//! Drawing a line of a screen on a terminal (tmux 3.8's tty-draw.c).
//!
//! `line.rs` decides what to write: runs of text in one style and
//! stretches to clear. This file writes them to a tty and has the entry
//! points the rest of the server calls.

pub mod line;

use crate::tty_::{try_with_tty, tty_out, tty_out_style};
use crate::tty_cmd::Overlay;
use crate::tty_out::OutStyle;
use crate::*;

/// What screen `s` is drawn against: `defaults` for its default
/// colours, `palette` (or null) and the screen's hyperlinks.
///
/// # Safety
/// `s` must be a valid screen and `defaults` a valid cell, `palette`
/// null or valid, all for as long as the result is used.
pub unsafe fn tty_style_of<'a>(
    s: *const screen,
    defaults: *const GridCell,
    palette: *const colour_palette,
) -> OutStyle<'a> {
    unsafe { tty_out_style(defaults, palette, (*s).hyperlinks()) }
}

/// The style tmux uses when a caller has none: the default cell, no
/// palette and the screen's hyperlinks.
///
/// # Safety
/// `s` must be a valid screen for as long as the result is used.
pub unsafe fn tty_style_plain<'a>(s: *const screen) -> OutStyle<'a> {
    unsafe { tty_style_of(s, &raw const GRID_DEFAULT_CELL, null()) }
}

/// Draws `nx` cells of row `py` of screen `s` from column `px` on the
/// terminal at `atx`, `aty`. It draws all of them: a caller that may be
/// under an overlay uses [`tty_draw_line_visible`].
///
/// # Safety
/// `tty` (with its client and terminal) and `s` must be valid.
pub unsafe fn tty_draw_line(
    c: *mut client,
    s: *mut screen,
    px: u32,
    py: u32,
    nx: u32,
    atx: u32,
    aty: u32,
    style: &OutStyle<'_>,
) {
    unsafe {
        let overlay = overlay_cut(c).is_some();
        let screen = &*s;
        (*c).with_tty_out(|o| o.draw_line(screen, px, py, nx, atx, aty, style, overlay));
    }
}

/// Draws a line as [`tty_draw_line`] does, in the parts that an overlay
/// (a popup, a menu) leaves visible.
///
/// # Safety
/// As [`tty_draw_line`].
pub unsafe fn tty_draw_line_visible(
    c: *mut client,
    s: *mut screen,
    px: u32,
    py: u32,
    nx: u32,
    atx: u32,
    aty: u32,
    style: &OutStyle<'_>,
) {
    unsafe {
        let cut = overlay_cut(c);
        tty_draw_line_cut((*c).id, cut.as_ref().map(|o| o as &dyn Overlay), &*s, px, py, nx, atx, aty, style);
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
    screen: &screen,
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
