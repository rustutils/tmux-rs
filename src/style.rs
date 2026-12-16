// Copyright (c) 2007 Nicholas Marriott <nicholas.marriott@gmail.com>
// Copyright (c) 2014 Tiago Cunha <tcunha@users.sourceforge.net>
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
//! Style parsing and formatting for tmux status line and option values.
//!
//! The adapter for styles: tmux-style's parser and printed form over the
//! link store in the bridge, and style.c's functions that read a style
//! option (`style_add`, `style_apply`).
//!
//! The types, the parser and the printed form are tmux-style's
//! ([`Style`], [`Style::parse`], [`Style::text`]). The link store is a
//! bridge store (global.rs), so the functions here lend it to them.

use std::ptr::null_mut;

use tmux_grid::{GRID_DEFAULT_CELL, GridCell};
use tmux_style::{Style, StyleError};
use tmux_types::Colour;

use crate::format::{FormatFlags, FormatTree, format_create, format_free};
use crate::options::{Options, options_string_to_style};

/// `style_parse`: applies `text` to `sy` with `base` as the default,
/// adding a new link to the bridge's store. On error `sy` is unchanged.
pub fn style_parse(sy: &mut Style, base: &GridCell, text: &[u8]) -> Result<(), StyleError> {
    crate::global::with_style_links(|links| sy.parse(base, text, links))
}

/// `style_parse_colour`: `sy` becomes the style of `base` with `text` as
/// its foreground colour. Empty text is no colour (-1), and `default`
/// keeps the base's foreground. On error `sy` is still reset.
pub fn style_parse_colour(sy: &mut Style, base: &GridCell, text: &[u8]) -> Result<(), StyleError> {
    *sy = Style::new(base);
    if text.is_empty() {
        sy.cell.fg = Colour::NONE;
        return Ok(());
    }
    let c = Colour::parse(&String::from_utf8_lossy(text)).ok_or(StyleError)?;
    sy.cell.fg = if c == Colour::DEFAULT { base.fg } else { c };
    Ok(())
}

/// Parses `text` over a style made from `start` with `gc` as the base,
/// and on success gives `gc` the style's colours. This is what the -s
/// and -S flags of menus and popups do to the cell from their option.
pub fn style_take_colours(gc: &mut GridCell, start: &GridCell, text: &[u8]) {
    let mut sy = Style::new(start);
    if style_parse(&mut sy, gc, text).is_ok() {
        gc.fg = sy.cell.fg;
        gc.bg = sy.cell.bg;
    }
}

/// `style_tostring`: the style as the parser reads it.
pub fn style_tostring(sy: &Style) -> String {
    crate::global::with_style_links(|links| sy.text(links))
}

/// Parses a style the fuzzer gives, from the default style and cell.
#[cfg(fuzzing)]
pub fn fuzz_style_parse(input: &[u8]) -> i32 {
    let mut sy = Style::DEFAULT;
    match style_parse(&mut sy, &GRID_DEFAULT_CELL, input) {
        Ok(()) => 0,
        Err(_) => -1,
    }
}

/// `style_add`: puts the colours and attributes of the style option `name`
/// of `oo` on `gc` (attributes are added). A style with formats is
/// expanded with `ft`, or a tree made for the call when `ft` is null.
/// Returns the style, for what a cell does not hold (such as `dim=`).
///
/// # Safety
///
/// `oo` must be a valid option tree and `ft` null or a valid format tree.
pub unsafe fn style_add(gc: &mut GridCell, oo: *mut Options, name: &str, ft: *mut FormatTree) -> Style {
    unsafe {
        let mut ft0: *mut FormatTree = null_mut();
        let ft = if ft.is_null() {
            ft0 = format_create(null_mut(), null_mut(), 0, FormatFlags::FORMAT_NOJOBS);
            ft0
        } else {
            ft
        };
        let sy = options_string_to_style(oo, name, ft).unwrap_or(Style::DEFAULT);
        sy.add_to(gc);
        if !ft0.is_null() {
            format_free(ft0);
        }
        sy
    }
}

/// `style_apply`: `gc` becomes the default cell with the style option
/// `name` of `oo` on it.
///
/// # Safety
///
/// As [`style_add`].
pub unsafe fn style_apply(gc: &mut GridCell, oo: *mut Options, name: &str, ft: *mut FormatTree) {
    *gc = GRID_DEFAULT_CELL;
    unsafe { style_add(gc, oo, name, ft) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The adapter shares one link store: the same URI parsed twice gets
    /// the same number, which prints back.
    #[test]
    fn links_go_through_the_bridge() {
        let mut a = Style::DEFAULT;
        let mut b = Style::DEFAULT;
        style_parse(&mut a, &GRID_DEFAULT_CELL, b"link=https://x.example").unwrap();
        style_parse(&mut b, &GRID_DEFAULT_CELL, b"link=https://x.example").unwrap();
        assert_eq!(a.link, b.link);
        assert_eq!(style_tostring(&a), "us=black,link=https://x.example");
        assert_eq!(
            style_parse(&mut a, &GRID_DEFAULT_CELL, b"bogus"),
            Err(StyleError)
        );
    }
}
