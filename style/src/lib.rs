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

//! Styles, style.c of tmux 3.8.
//!
//! A style says how text is drawn and what it is part of: colours and
//! attributes (a [`GridCell`] whose character is unused), a fill
//! colour, the alignment, the list state and the range of a status
//! line, how it changes the default colours, a hyperlink, and whether
//! `#[]` is drawn as text. Options of the style type, `#[]` in formats
//! and the -s and -S flags of menus and popups are all parsed into a
//! [`Style`] by [`Style::parse`], and [`Style::text`] prints one in
//! the form the parser reads.
//!
//! Hyperlinks are kept in a [`StyleLinks`] table and a style holds the
//! number, so a style stays `Copy`. The caller owns the table and lends
//! it to the parser and the printer.
#![forbid(unsafe_code)]

mod links;
mod parse;

pub use links::StyleLinks;
pub use parse::StyleError;
pub use tmux_types::{Colour, GridCell};

/// Where a style aligns what follows (`align=`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    /// No alignment given, which is left.
    #[default]
    Default,
    /// `align=left`.
    Left,
    /// `align=centre`.
    Centre,
    /// `align=right`.
    Right,
    /// `align=absolute-centre`.
    AbsoluteCentre,
}

impl Align {
    /// The index in C's map of alignments to sections (format-draw.c).
    pub fn index(self) -> usize {
        match self {
            Align::Default => 0,
            Align::Left => 1,
            Align::Centre => 2,
            Align::Right => 3,
            Align::AbsoluteCentre => 4,
        }
    }
}

/// The list state of a style (`list=`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum List {
    /// Not in a list (`nolist`).
    #[default]
    Off,
    /// `list=on`.
    On,
    /// `list=focus`, the item to keep visible.
    Focus,
    /// `list=left-marker`, shown when the list is trimmed on the left.
    LeftMarker,
    /// `list=right-marker`, shown when the list is trimmed on the right.
    RightMarker,
}

/// The kind of a range (`range=`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RangeType {
    /// No range.
    #[default]
    None,
    /// `range=left`, the left of the status line.
    Left,
    /// `range=right`, the right of the status line.
    Right,
    /// `range=pane|%N`.
    Pane,
    /// `range=window|N`.
    Window,
    /// `range=session|$N`.
    Session,
    /// `range=user|text`.
    User,
    /// `range=control|N`, N from 0 to 9 (3.8).
    Control,
}

/// How a style changes the default colours (`push-default` and so on).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DefaultType {
    /// No change.
    #[default]
    Base,
    /// `push-default`: the style before this one becomes the default.
    Push,
    /// `pop-default`: back to the default drawing started with.
    Pop,
    /// `set-default`: the style before this one becomes the default and
    /// what `pop-default` goes back to (3.8).
    Set,
}

/// A style (C's struct style): what a `#[]` or a style option says.
#[derive(Clone, Copy)]
pub struct Style {
    /// The colours and attributes of the cells drawn with it. Its link
    /// is the hyperlink of the target screen, set while drawing.
    pub cell: GridCell,
    /// Whether `#[]` is drawn as text (`ignore`).
    pub ignore: bool,
    /// The fill colour (`fill=`), 8 for none.
    pub fill: Colour,
    /// The alignment.
    pub align: Align,
    /// The list state.
    pub list: List,
    /// The kind of range.
    pub range_type: RangeType,
    /// The number of a pane, window, session or control range.
    pub range_argument: u32,
    /// The text of a user range, NUL padded, at most 15 bytes.
    pub range_string: [u8; 16],
    /// How much a pane's default colours are dimmed (`dim=N%`, 3.8),
    /// from 0 (not at all) to 100. Only window-style and
    /// window-active-style use it, and this build does not draw it yet
    /// (ENG-150).
    pub dim: i32,
    /// The width of a scrollbar (`width=N` or `width=N%`, 3.8), -1 for
    /// none. Scrollbars are not ported yet (ENG-118).
    pub width: i32,
    /// Whether `width` is a percentage.
    pub width_percentage: bool,
    /// The padding of a scrollbar (`pad=N`, 3.8), -1 for none.
    pub pad: i32,
    /// How the style changes the default.
    pub default_type: DefaultType,
    /// The style's hyperlink (`link=`), a number the parser hands out, 0
    /// for none.
    pub link: u32,
}

impl Style {
    /// `style_set`: the default style with the cell `base`.
    pub fn new(base: &GridCell) -> Self {
        Self {
            cell: *base,
            ignore: false,
            fill: Colour::DEFAULT,
            align: Align::Default,
            list: List::Off,
            range_type: RangeType::None,
            range_argument: 0,
            range_string: [0; 16],
            dim: 0,
            width: -1,
            width_percentage: false,
            pad: -1,
            default_type: DefaultType::Base,
            link: 0,
        }
    }
}

/// A range and the columns it covers (`style_range)`: from the cursor
/// when the format crate draws, on the screen once a caller placed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StyleRange {
    /// The kind.
    pub kind: RangeType,
    /// The number of a pane, window, session or control range.
    pub argument: u32,
    /// The text of a user range, NUL padded.
    pub string: [u8; 16],
    /// The first column.
    pub start: u32,
    /// The column after the last.
    pub end: u32,
}

impl StyleRange {
    /// The text of a user range, without the padding.
    pub fn text(&self) -> &[u8] {
        let n = self
            .string
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.string.len());
        &self.string[..n]
    }
}

#[cfg(test)]
mod tests;
