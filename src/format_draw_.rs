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

//! Drawing an expanded format to a screen (format-draw.c).
//!
//! The layout is [`tmux_format::draw`]. This adapter parses styles for
//! it with tmux-style's parser and the bridge's link store, gives it the hyperlinks of the target
//! screen, and writes what it returns with `screen_write`: the fill, the
//! runs of cells at their columns, and the ranges.

use tmux_format::draw::{self, DrawHost, Drawn};

use crate::screen_write::with_writer;

use crate::*;

/// The variation-selector-always-wide server option.
pub(crate) fn variation_selector_always_wide() -> bool {
    crate::options_::global_option_number("variation-selector-always-wide") != 0
}

/// What the layout asks of tmux-rs: style.c's parser, the hyperlinks of
/// the screen drawn to and the server log.
struct ScreenHost {
    /// The hyperlinks of the target screen, if it has them.
    hyperlinks: Option<*mut hyperlinks>,
    /// Whether the server logs.
    logging: bool,
}

impl DrawHost for ScreenHost {
    fn parse_style(&mut self, sy: &mut Style, base: &GridCell, text: &[u8]) -> bool {
        if style_parse(sy, base, text).is_err() {
            return false;
        }
        if self.logging {
            log_debug!(
                "format_draw: style '{}' -> '{}'",
                String::from_utf8_lossy(text),
                style_tostring(sy)
            );
        }
        true
    }

    fn vs_always_wide(&self) -> bool {
        variation_selector_always_wide()
    }

    fn link(&mut self, link: u32) -> u32 {
        let Some(hl) = self.hyperlinks else {
            return 0;
        };
        let Some(uri) = crate::global::with_style_links(|links| links.get(link).map(<[u8]>::to_vec)) else {
            return 0;
        };
        let Ok(uri) = CString::new(uri) else {
            return 0;
        };
        // SAFETY: hl is the hyperlinks set of the screen being drawn,
        // which lives while format_draw runs. The URI doubles as the
        // internal ID, so repeated links share one entry and the ID stays
        // stable across redraws.
        unsafe { hyperlinks_put(hl, uri.as_ptr().cast(), uri.as_ptr().cast()) }
    }

    fn logging(&self) -> bool {
        self.logging
    }

    fn log(&mut self, message: &str) {
        log_debug!("{message}");
    }
}

/// Draws the expanded format `expanded` at the cursor of `octx` in
/// `available` columns, with `base` as the default cell. Adds the ranges
/// to `srs` when it is not null. With `default_colours` every style keeps
/// the colours of the default. The cursor is left where it was.
///
/// # Safety
/// `octx` must have been started on a valid screen, `base` must be
/// valid, and `srs` null or valid.
pub unsafe fn format_draw(
    octx: *mut screen_write_ctx,
    base: *const GridCell,
    available: c_uint,
    expanded: &[u8],
    srs: *mut Vec<StyleRange>,
    default_colours: c_int,
) {
    // SAFETY: the caller passes a started context with a valid screen,
    // a valid base cell and null or valid ranges.
    unsafe {
        let mut host = ScreenHost {
            hyperlinks: (*(*octx).s).hyperlinks_ptr(),
            logging: log_get_level() != 0,
        };
        let drawn = draw::draw(
            &mut host,
            &*base,
            available,
            expanded,
            !srs.is_null(),
            default_colours != 0,
        );

        // The fill, each run at its column, and the cursor back where it
        // was.
        with_writer(octx, |w| w.drawn(&drawn, available));

        if !srs.is_null() {
            (*srs).extend_from_slice(&drawn.ranges);
        }
    }
}

/// The layout of `format_draw` without ranges, as a function of the base
/// cell, the width and the expanded format, for a screen with these
/// `hyperlinks`. The screen writer draws box titles and menu items with
/// it.
///
/// # Safety
/// The hyperlinks must stay valid while the returned function is used.
pub(crate) unsafe fn format_drawer(
    hyperlinks: Option<*mut hyperlinks>,
) -> impl FnMut(&GridCell, u32, &str) -> Drawn {
    let mut host = ScreenHost {
        hyperlinks,
        logging: log_get_level() != 0,
    };
    move |base, available, expanded| {
        draw::draw(&mut host, base, available, expanded.as_bytes(), false, false)
    }
}

/// The layout of `format_draw` without ranges for a screen with these
/// `hyperlinks`: `expanded` in `available` columns with `base` as the
/// default cell, keeping the colours of `base` with `default_colours`.
///
/// # Safety
/// The hyperlinks must be valid or None.
pub(crate) unsafe fn format_layout(
    hyperlinks: Option<*mut hyperlinks>,
    base: &GridCell,
    available: u32,
    expanded: &[u8],
    default_colours: bool,
) -> Drawn {
    let mut host = ScreenHost {
        hyperlinks,
        logging: log_get_level() != 0,
    };
    draw::draw(&mut host, base, available, expanded, false, default_colours)
}

/// The display width of an expanded format, without its styles
/// (`format_width`, from the format crate).
pub fn format_width(expanded: &str) -> u32 {
    tmux_format::format_width(expanded.as_bytes())
}


#[cfg(test)]
mod tests {
    use super::*;

    /// 3.8's default status-format[0] expanded for a session "main" with
    /// three windows, the second current (display -p '#{T:status-format[0]}'
    /// on tmux 3.8).
    pub(super) const STATUS_38: &str = "#[align=left range=left default]#[push-default][main] #[pop-default]#[norange default]#[list=on align=left]#[list=left-marker]<#[list=right-marker]>#[list=on]#[range=window|0 default]#[push-default]0:tmux #[pop-default]#[norange default] #[range=window|1 list=focus underscore]#[push-default]1:tmux*#[pop-default]#[norange list=on default] #[range=window|2 default]#[push-default]2:editor- #[pop-default]#[norange default]#[nolist align=right range=right default]#[push-default]\"server\" 19:51 27-Nov-26#[pop-default]#[norange default]";

    /// Times drawing 3.8's default status line into a 120 column screen
    /// with ranges. Run with `cargo test --release --lib
    /// format_draw_::tests::draw_status_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing, run by hand"]
    fn draw_status_cost() {
        let n = 20_000u32;
        // SAFETY: the screen outlives the writer, nothing else runs in
        // this test.
        unsafe {
            crate::screen_::tests::init_globals();
            let mut drawn = screen::new(120, 1, 0);
            let s = &raw mut drawn;
            let mut ctx = screen_write_ctx::new();
            let mut ranges: Vec<StyleRange> = Vec::new();
            let start = std::time::Instant::now();
            for _ in 0..n {
                ranges.clear();
                screen_write_start(&raw mut ctx, s);
                screen_write_cursormove(&raw mut ctx, 0, 0, 0);
                format_draw(&raw mut ctx, &raw const GRID_DEFAULT_CELL, 120, STATUS_38.as_bytes(), &raw mut ranges, 0);
                screen_write_stop(&raw mut ctx);
            }
            let each = start.elapsed() / n;
            eprintln!("format_draw of 3.8's status line: {each:?}, {} ranges", ranges.len());
        }
    }
}
