//! Drawing a line of a screen on a terminal (tmux 3.8's tty-draw.c).
//!
//! `line.rs` decides what to write: runs of text in one style and
//! stretches to clear. This file writes them to a tty and has the entry
//! points the rest of the server calls.

pub mod line;

use self::line::{LineSink, Span};
use crate::*;

/// What styles are drawn against: the default colours of what is drawn
/// (a pane's own, or the terminal's), its palette and its hyperlinks
/// (`struct tty_style_ctx`). tmux 3.8 also has how much to dim colours
/// here, which comes with the dim style.
#[derive(Clone, Copy)]
pub struct tty_style_ctx {
    /// The cell whose colours stand for "default".
    pub defaults: *const GridCell,
    /// The palette that maps colours, or null.
    pub palette: *const colour_palette,
    /// The hyperlinks that cells refer to, or null.
    pub hyperlinks: *mut hyperlinks,
}

impl tty_style_ctx {
    /// The style context for screen `s` drawn with `defaults` and
    /// `palette`.
    ///
    /// # Safety
    /// `s` must point to a valid screen.
    pub unsafe fn of(s: *const screen, defaults: *const GridCell, palette: *const colour_palette) -> Self {
        Self {
            defaults,
            palette,
            // SAFETY: the caller passes a valid screen.
            hyperlinks: unsafe { (*s).hyperlinks.unwrap_or(null_mut()) },
        }
    }

    /// The style context tmux uses when a caller passes none: the
    /// default cell, no palette and the screen's hyperlinks.
    ///
    /// # Safety
    /// `s` must point to a valid screen.
    pub unsafe fn plain(s: *const screen) -> Self {
        // SAFETY: the caller passes a valid screen.
        unsafe { Self::of(s, &raw const GRID_DEFAULT_CELL, null()) }
    }
}

/// Writes the runs of one line to a tty.
struct TtySink {
    tty: *mut tty,
    /// The terminal row the line is drawn on.
    aty: u32,
    style: tty_style_ctx,
}

impl TtySink {
    /// # Safety
    /// `tty` (with its client and terminal) and the pointers in `style`
    /// must be valid for as long as the sink is used.
    unsafe fn new(tty: *mut tty, aty: u32, style: tty_style_ctx) -> Self {
        Self { tty, aty, style }
    }
}

impl LineSink for TtySink {
    fn map(&mut self, gc: &GridCell) -> GridCell {
        // SAFETY: the tty is valid as `TtySink::new` asks.
        unsafe { tty_check_codeset(self.tty, gc) }
    }

    fn at_wrap(&self, _atx: u32, nx: u32) -> bool {
        // SAFETY: the tty is valid as `TtySink::new` asks.
        unsafe {
            let tty = self.tty;
            (*tty).state.cx >= (*tty).state.sx && (*tty).state.cy != u32::MAX && (*tty).state.cy + 1 == self.aty && nx == (*tty).state.sx
        }
    }

    fn clear(&mut self, style: &GridCell, x: u32, n: u32, bg: i32, wrapped: bool) {
        // SAFETY: the tty and the style's pointers are valid as
        // `TtySink::new` asks. One writer does the style and the clear.
        unsafe {
            let overlay = (*(*self.tty).client).overlay_check.is_some();
            let out_style = tty_out_style(
                self.style.defaults,
                self.style.palette,
                self.style.hyperlinks,
            );
            let aty = self.aty;
            tty_out(self.tty, |o| {
                o.attributes(style, &out_style);
                o.line_clear(x, aty, n, out_style.defaults, bg as u32, wrapped, overlay);
            });
        }
    }

    fn text(&mut self, style: &GridCell, x: u32, cursor: bool, text: &[u8], width: u32) {
        // SAFETY: as in `clear`.
        unsafe {
            let out_style = tty_out_style(
                self.style.defaults,
                self.style.palette,
                self.style.hyperlinks,
            );
            let aty = self.aty;
            tty_out(self.tty, |o| {
                o.attributes(style, &out_style);
                if cursor {
                    o.cursor(x, aty);
                }
                if line::is_charset(style) {
                    for &b in text {
                        o.putc(b);
                    }
                } else {
                    o.putn(text, width);
                }
            });
        }
    }
}

/// Draws `nx` cells of row `py` of screen `s` from column `px` on the
/// terminal at `atx`, `aty`. It draws all of them: a caller that may be
/// under an overlay uses [`tty_draw_line_visible`].
///
/// # Safety
/// `tty` (with its client and terminal), `s` and the pointers in `style`
/// must be valid.
pub unsafe fn tty_draw_line(
    tty: *mut tty,
    s: *mut screen,
    px: u32,
    py: u32,
    mut nx: u32,
    atx: u32,
    aty: u32,
    style: &tty_style_ctx,
) {
    unsafe {
        // There is no point in drawing more than the end of the terminal.
        if atx >= (*tty).state.sx {
            return;
        }
        if nx >= (*tty).state.sx - atx {
            nx = (*tty).state.sx - atx;
        }
        if nx == 0 {
            return;
        }

        // Turn off cursor while redrawing and reset region and margins.
        let flags = (*tty).flags & tty_flags::TTY_NOCURSOR;
        (*tty).flags |= tty_flags::TTY_NOCURSOR;
        tty_update_mode(tty, (*tty).state.mode, s);
        tty_region_off(tty);
        tty_margin_off(tty);

        tty_default_attributes(tty, style.defaults, style.palette, 8, style.hyperlinks);

        let span = Span {
            px,
            py,
            nx,
            atx,
            default_bg: (*style.defaults).bg,
            utf8: (*(*tty).client).flags.intersects(client_flag::UTF8),
        };
        let mut sink = TtySink::new(tty, aty, *style);
        line::draw_line(&*s, span, &mut sink);

        (*tty).flags = ((*tty).flags & !tty_flags::TTY_NOCURSOR) | flags;
        tty_update_mode(tty, (*tty).state.mode, s);
    }
}

/// Draws a line as [`tty_draw_line`] does, in the parts that an overlay
/// (a popup, a menu) leaves visible.
///
/// # Safety
/// As [`tty_draw_line`].
pub unsafe fn tty_draw_line_visible(
    tty: *mut tty,
    s: *mut screen,
    px: u32,
    py: u32,
    nx: u32,
    atx: u32,
    aty: u32,
    style: &tty_style_ctx,
) {
    unsafe {
        if (*(*tty).client).overlay_check.is_none() {
            tty_draw_line(tty, s, px, py, nx, atx, aty, style);
            return;
        }
        let mut r = VisibleRanges::new();
        tty_check_overlay_range(tty, atx, aty, nx, &mut r);
        for ri in r.iter() {
            tty_draw_line(tty, s, px + (ri.px - atx), py, ri.nx, ri.px, aty, style);
        }
    }
}
