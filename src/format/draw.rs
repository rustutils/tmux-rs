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
use tmux_grid::GridCell;
use tmux_log::log_get_level;
use tmux_style::{Style, StyleRange};

use crate::hyperlinks::HyperlinksRef;
use crate::screen::writer::{ScreenWriter, WriterSink};
use crate::style::{style_parse, style_tostring};

/// The variation-selector-always-wide server option.
pub(crate) fn variation_selector_always_wide() -> bool {
    crate::options::global_option_number("variation-selector-always-wide") != 0
}

/// What the layout asks of tmux-rs: style.c's parser, the hyperlinks of
/// the screen drawn to and the server log.
struct ScreenHost {
    /// The hyperlinks of the target screen, if it has them.
    hyperlinks: Option<HyperlinksRef>,
    /// Whether the server logs.
    logging: bool,
}

impl ScreenHost {
    /// A host for a screen with these `hyperlinks`, logging when the
    /// server does.
    fn new(hyperlinks: Option<HyperlinksRef>) -> Self {
        Self { hyperlinks, logging: log_get_level() != 0 }
    }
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
        let Some(hl) = &self.hyperlinks else {
            return 0;
        };
        let Some(uri) = crate::global::with_style_links(|links| links.get(link).map(<[u8]>::to_vec)) else {
            return 0;
        };
        // The URI doubles as the internal ID, so repeated links share one
        // entry and the ID stays stable across redraws.
        hl.put(&uri, Some(&uri))
    }

    fn logging(&self) -> bool {
        self.logging
    }

    fn log(&mut self, message: &str) {
        log_debug!("{message}");
    }
}

/// Draws the expanded format `expanded` at the cursor of `w` in
/// `available` columns, with `base` as the default cell. Adds the ranges
/// to `srs` when given. With `default_colours` every style keeps the
/// colours of the default. The cursor is left where it was.
pub fn format_draw<S: WriterSink>(
    w: &mut ScreenWriter<'_, S>,
    base: &GridCell,
    available: u32,
    expanded: &[u8],
    srs: Option<&mut Vec<StyleRange>>,
    default_colours: bool,
) {
    let mut host = ScreenHost::new(w.screen().hyperlinks().cloned());
    let drawn = draw::draw(&mut host, base, available, expanded, srs.is_some(), default_colours);

    // The fill, each run at its column, and the cursor back where it was.
    w.drawn(&drawn, available);

    if let Some(srs) = srs {
        srs.extend_from_slice(&drawn.ranges);
    }
}

/// The layout of `format_draw` without ranges, as a function of the base
/// cell, the width and the expanded format, for a screen with these
/// `hyperlinks`. The screen writer draws box titles and menu items with
/// it.
pub(crate) fn format_drawer(
    hyperlinks: Option<HyperlinksRef>,
) -> impl FnMut(&GridCell, u32, &str) -> Drawn {
    let mut host = ScreenHost::new(hyperlinks);
    move |base, available, expanded| {
        draw::draw(&mut host, base, available, expanded.as_bytes(), false, false)
    }
}

/// The layout of `format_draw` without ranges for a screen with these
/// `hyperlinks`: `expanded` in `available` columns with `base` as the
/// default cell, keeping the colours of `base` with `default_colours`.
pub(crate) fn format_layout(
    hyperlinks: Option<HyperlinksRef>,
    base: &GridCell,
    available: u32,
    expanded: &[u8],
    default_colours: bool,
) -> Drawn {
    let mut host = ScreenHost::new(hyperlinks);
    draw::draw(&mut host, base, available, expanded, false, default_colours)
}

/// The display width of an expanded format, without its styles
/// (`format_width`, from the format crate).
pub fn format_width(expanded: &str) -> u32 {
    tmux_format::format_width(expanded.as_bytes())
}


#[cfg(test)]
mod tests {
    use tmux_grid::GRID_DEFAULT_CELL;
    use crate::screen::tests::init_globals;

    use super::*;
    use crate::screen::Screen;
    use crate::screen::write::WriteTarget;
    use crate::screen::write::ScreenPen;

    /// 3.8's default status-format[0] expanded for a session "main" with
    /// three windows, the second current (display -p '#{T:status-format[0]}'
    /// on tmux 3.8).
    pub(super) const STATUS_38: &str = "#[align=left range=left default]#[push-default][main] #[pop-default]#[norange default]#[list=on align=left]#[list=left-marker]<#[list=right-marker]>#[list=on]#[range=window|0 default]#[push-default]0:tmux #[pop-default]#[norange default] #[range=window|1 list=focus underscore]#[push-default]1:tmux*#[pop-default]#[norange list=on default] #[range=window|2 default]#[push-default]2:editor- #[pop-default]#[norange default]#[nolist align=right range=right default]#[push-default]\"server\" 19:51 27-Nov-26#[pop-default]#[norange default]";

    /// Times drawing 3.8's default status line into a 120 column screen
    /// with ranges. Run with `cargo test --release --lib
    /// format_draw::tests::draw_status_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing, run by hand"]
    fn draw_status_cost() {
        let n = 20_000u32;
        // SAFETY: nothing else runs in this test.
        unsafe { init_globals() };
        let mut s = Screen::new(120, 1, 0);
        let mut ranges: Vec<StyleRange> = Vec::new();
        let start = std::time::Instant::now();
        for _ in 0..n {
            ranges.clear();
            let mut pen = ScreenPen::new(WriteTarget::None);
            let mut w = pen.writer(&mut s);
            w.cursor_to(0, 0);
            format_draw(&mut w, &GRID_DEFAULT_CELL, 120, STATUS_38.as_bytes(), Some(&mut ranges), false);
            w.finish();
        }
        let each = start.elapsed() / n;
        eprintln!("format_draw of 3.8's status line: {each:?}, {} ranges", ranges.len());
    }
}
