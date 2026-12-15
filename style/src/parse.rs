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

//! style_parse and style_tostring: a style from its text and back.
//!
//! The text is words separated by spaces, commas and newlines. Each word
//! changes one thing (`fg=red`, `bold`, `align=right`, `default`), later
//! words win, and a word the parser does not know makes the whole text
//! invalid and leaves the style as it was. Keywords are matched without
//! case, apart from `nolink`, which 3.8 compares with strcmp.

use tmux_compat::strtonum_;
use tmux_types::{Colour, GridAttr, GridCell, GridFlag, colour_tostring};
use tmux_utf8::Utf8Data;

use crate::{Align, DefaultType, List, RangeType, Style, StyleLinks};

/// A style text that does not parse. C's parser gives no reason, only
/// -1, and its callers print their own messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StyleError;

impl std::fmt::Display for StyleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid style")
    }
}

impl std::error::Error for StyleError {}

/// The bytes that separate the words of a style.
const DELIMITERS: &[u8] = b" ,\n";

/// The longest word, as C's buffer of 256 bytes with its NUL.
const MAX_WORD: usize = 255;

/// Whether `word` starts with `prefix`, ignoring ASCII case (strncasecmp).
fn starts_with_nocase(word: &[u8], prefix: &[u8]) -> bool {
    word.len() >= prefix.len() && word[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// A colour named by `text` (colour_fromstring), None for text that is
/// no colour (C's -1).
fn colour(text: &[u8]) -> Option<Colour> {
    Colour::parse(std::str::from_utf8(text).ok()?)
}

/// The attributes named by `text` (attributes_fromstring).
fn attributes(text: &[u8]) -> Option<GridAttr> {
    std::str::from_utf8(text).ok()?.parse().ok()
}

/// A number from `min` to `max` (strtonum), None when it is not one.
fn number(text: &[u8], min: u32, max: u32) -> Option<u32> {
    let text = std::str::from_utf8(text).ok()?;
    strtonum_(text, i64::from(min), i64::from(max))
        .ok()
        .and_then(|n| u32::try_from(n).ok())
}

impl Style {
    /// The style C starts from (style_default): no colours, no
    /// attributes, nothing else set.
    pub const DEFAULT: Style = Style {
        cell: GridCell::new(
            Utf8Data::new(*b" ", 0, 1, 1),
            GridAttr::empty(),
            GridFlag::empty(),
            Colour::DEFAULT,
            Colour::DEFAULT,
            Colour::from_raw(0),
            0,
        ),
        ignore: false,
        fill: 8,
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
    };

    /// Sets the text of a user range, cut to 15 bytes as C's strlcpy
    /// into 16 does.
    pub fn set_range_string(&mut self, text: &[u8]) {
        let n = text.len().min(self.range_string.len() - 1);
        self.range_string = [0; 16];
        self.range_string[..n].copy_from_slice(&text[..n]);
    }

    /// The text of a user range, without the padding.
    pub fn range_text(&self) -> &[u8] {
        let n = self
            .range_string
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.range_string.len());
        &self.range_string[..n]
    }

    /// style_parse: applies the words of `text` to the style. `base` is
    /// what `default` and a colour of `default` go back to. A new link
    /// URI is added to `links`. Text after a NUL is ignored, as in C.
    /// On error the style is as it was.
    pub fn parse(
        &mut self,
        base: &GridCell,
        text: &[u8],
        links: &mut StyleLinks,
    ) -> Result<(), StyleError> {
        let text = text.split(|&b| b == 0).next().unwrap_or_default();
        let saved = *self;
        let result = self.parse_words(base, text, links);
        if result.is_err() {
            *self = saved;
        }
        result
    }

    /// The loop of style_parse, leaving the style half changed on error.
    fn parse_words(
        &mut self,
        base: &GridCell,
        text: &[u8],
        links: &mut StyleLinks,
    ) -> Result<(), StyleError> {
        for word in text.split(|b| DELIMITERS.contains(b)) {
            if word.is_empty() {
                continue;
            }
            if word.len() > MAX_WORD {
                return Err(StyleError);
            }
            self.parse_word(base, word, links)?;
        }
        Ok(())
    }

    /// One word of a style.
    fn parse_word(
        &mut self,
        base: &GridCell,
        word: &[u8],
        links: &mut StyleLinks,
    ) -> Result<(), StyleError> {
        let is = |name: &[u8]| word.eq_ignore_ascii_case(name);
        let end = word.len();

        if is(b"default") {
            self.cell.fg = base.fg;
            self.cell.bg = base.bg;
            self.cell.us = base.us;
            self.cell.attr = base.attr;
            self.cell.flags = base.flags;
            self.link = 0;
        } else if is(b"ignore") {
            self.ignore = true;
        } else if is(b"noignore") {
            self.ignore = false;
        } else if is(b"push-default") {
            self.default_type = DefaultType::Push;
        } else if is(b"pop-default") {
            self.default_type = DefaultType::Pop;
        } else if is(b"set-default") {
            self.default_type = DefaultType::Set;
        } else if is(b"nolist") {
            self.list = List::Off;
        } else if starts_with_nocase(word, b"list=") {
            self.list = match &word[5..] {
                v if v.eq_ignore_ascii_case(b"on") => List::On,
                v if v.eq_ignore_ascii_case(b"focus") => List::Focus,
                v if v.eq_ignore_ascii_case(b"left-marker") => List::LeftMarker,
                v if v.eq_ignore_ascii_case(b"right-marker") => List::RightMarker,
                _ => return Err(StyleError),
            };
        } else if is(b"norange") {
            self.range_type = Style::DEFAULT.range_type;
            self.range_argument = 0;
            self.range_string = Style::DEFAULT.range_string;
        } else if end > 6 && starts_with_nocase(word, b"range=") {
            self.parse_range(&word[6..])?;
        } else if is(b"noalign") {
            self.align = Style::DEFAULT.align;
        } else if end > 6 && starts_with_nocase(word, b"align=") {
            self.align = match &word[6..] {
                v if v.eq_ignore_ascii_case(b"left") => Align::Left,
                v if v.eq_ignore_ascii_case(b"centre") => Align::Centre,
                v if v.eq_ignore_ascii_case(b"right") => Align::Right,
                v if v.eq_ignore_ascii_case(b"absolute-centre") => Align::AbsoluteCentre,
                _ => return Err(StyleError),
            };
        } else if end > 5 && starts_with_nocase(word, b"fill=") {
            self.fill = colour(&word[5..]).ok_or(StyleError)?.raw();
        } else if end > 4 && starts_with_nocase(word, b"dim=") {
            let value = word[4..].strip_suffix(b"%").unwrap_or(&word[4..]);
            self.dim = number(value, 0, 100).ok_or(StyleError)? as i32;
        } else if end > 3 && word[1..3].eq_ignore_ascii_case(b"g=") {
            let value = colour(&word[3..]).ok_or(StyleError)?;
            match word[0] {
                b'f' | b'F' => {
                    self.cell.fg = if value != Colour::DEFAULT {
                        value
                    } else {
                        base.fg
                    }
                }
                b'b' | b'B' => {
                    self.cell.bg = if value != Colour::DEFAULT {
                        value
                    } else {
                        base.bg
                    }
                }
                _ => return Err(StyleError),
            }
        } else if end > 3 && starts_with_nocase(word, b"us=") {
            let value = colour(&word[3..]).ok_or(StyleError)?;
            self.cell.us = if value != Colour::DEFAULT {
                value
            } else {
                base.us
            };
        } else if is(b"none") {
            self.cell.attr = GridAttr::empty();
        } else if end > 2 && starts_with_nocase(word, b"no") {
            if &word[2..] == b"link" {
                self.link = 0;
            } else if &word[2..] == b"attr" {
                self.cell.attr |= GridAttr::GRID_ATTR_NOATTR;
            } else {
                self.cell.attr &= !attributes(&word[2..]).ok_or(StyleError)?;
            }
        } else if end > 6 && starts_with_nocase(word, b"width=") {
            // C keeps the number in an int, so a large one wraps.
            match word[6..].strip_suffix(b"%") {
                Some(value) if end > 7 => {
                    self.width = number(value, 0, 100).ok_or(StyleError)? as i32;
                    self.width_percentage = true;
                }
                _ => {
                    self.width = number(&word[6..], 0, u32::MAX).ok_or(StyleError)? as i32;
                    self.width_percentage = false;
                }
            }
        } else if end > 4 && starts_with_nocase(word, b"pad=") {
            self.pad = number(&word[4..], 0, u32::MAX).ok_or(StyleError)? as i32;
        } else if starts_with_nocase(word, b"link=") {
            let uri = &word[5..];
            self.link = if uri.is_empty() { 0 } else { links.put(uri) };
        } else {
            self.cell.attr |= attributes(word).ok_or(StyleError)?;
        }
        Ok(())
    }

    /// The value of `range=`: a kind and, for some, `|` and an argument.
    /// A kind the parser does not know changes nothing, as in C.
    fn parse_range(&mut self, value: &[u8]) -> Result<(), StyleError> {
        let (kind, found) = match value.iter().position(|&b| b == b'|') {
            Some(i) => {
                let found = &value[i + 1..];
                if found.is_empty() {
                    return Err(StyleError);
                }
                (&value[..i], Some(found))
            }
            None => (value, None),
        };
        let is = |name: &[u8]| kind.eq_ignore_ascii_case(name);
        // The argument after a sign, which must be there with something
        // after it.
        let signed = |sign: u8| -> Result<&[u8], StyleError> {
            match found {
                Some([first, rest @ ..]) if *first == sign && !rest.is_empty() => Ok(rest),
                _ => Err(StyleError),
            }
        };
        let (range_type, argument, string): (RangeType, u32, &[u8]) = if is(b"left") {
            if found.is_some() {
                return Err(StyleError);
            }
            (RangeType::Left, 0, b"")
        } else if is(b"right") {
            if found.is_some() {
                return Err(StyleError);
            }
            (RangeType::Right, 0, b"")
        } else if is(b"pane") {
            let n = number(signed(b'%')?, 0, u32::MAX).ok_or(StyleError)?;
            (RangeType::Pane, n, b"")
        } else if is(b"window") {
            let n = number(found.ok_or(StyleError)?, 0, u32::MAX).ok_or(StyleError)?;
            (RangeType::Window, n, b"")
        } else if is(b"session") {
            let n = number(signed(b'$')?, 0, u32::MAX).ok_or(StyleError)?;
            (RangeType::Session, n, b"")
        } else if is(b"control") {
            let n = number(found.ok_or(StyleError)?, 0, 9).ok_or(StyleError)?;
            (RangeType::Control, n, b"")
        } else if is(b"user") {
            (RangeType::User, 0, found.ok_or(StyleError)?)
        } else {
            return Ok(());
        };
        self.range_type = range_type;
        self.range_argument = argument;
        self.set_range_string(string);
        Ok(())
    }

    /// style_tostring: the style as words the parser reads, `default`
    /// when nothing is set. The URI of a link comes from `links`. 3.8
    /// prints a control range as `range=` and whatever its buffer last
    /// held, which is the list value when there is one: that is kept.
    pub fn text(&self, links: &StyleLinks) -> String {
        let gc = &self.cell;
        let mut parts: Vec<String> = Vec::new();

        if self.list != List::Off {
            parts.push(format!("list={}", self.list.name()));
        }
        if self.range_type != RangeType::None {
            let arg = self.range_argument;
            let range = match self.range_type {
                RangeType::Left => "left".to_string(),
                RangeType::Right => "right".to_string(),
                RangeType::Pane => format!("pane|%{arg}"),
                RangeType::Window => format!("window|{arg}"),
                RangeType::Session => format!("session|${arg}"),
                RangeType::User => {
                    format!("user|{}", String::from_utf8_lossy(self.range_text()))
                }
                RangeType::Control | RangeType::None => self.list.name().to_string(),
            };
            parts.push(format!("range={range}"));
        }
        if self.align != Align::Default {
            let align = match self.align {
                Align::Left => "left",
                Align::Centre => "centre",
                Align::Right => "right",
                Align::AbsoluteCentre => "absolute-centre",
                Align::Default => "",
            };
            parts.push(format!("align={align}"));
        }
        match self.default_type {
            DefaultType::Base => {}
            DefaultType::Push => parts.push("push-default".to_string()),
            DefaultType::Pop => parts.push("pop-default".to_string()),
            DefaultType::Set => parts.push("set-default".to_string()),
        }
        if self.fill != 8 {
            parts.push(format!("fill={}", colour_tostring(self.fill)));
        }
        if self.dim != 0 {
            parts.push(format!("dim={}%", self.dim));
        }
        if gc.fg != Colour::DEFAULT {
            parts.push(format!("fg={}", gc.fg.name()));
        }
        if gc.bg != Colour::DEFAULT {
            parts.push(format!("bg={}", gc.bg.name()));
        }
        if gc.us != Colour::DEFAULT {
            parts.push(format!("us={}", gc.us.name()));
        }
        if !gc.attr.is_empty() {
            parts.push(gc.attr.to_string());
        }
        if self.width >= 0 {
            let percent = if self.width_percentage { "%" } else { "" };
            parts.push(format!("width={}{percent}", self.width));
        }
        if self.pad >= 0 {
            parts.push(format!("pad={}", self.pad));
        }
        if let Some(uri) = links.get(self.link) {
            parts.push(format!("link={}", String::from_utf8_lossy(uri)));
        }

        if parts.is_empty() {
            return "default".to_string();
        }
        parts.join(",")
    }

    /// style_add: puts the style's colours and attributes on `gc`. A
    /// colour of 8 (none) leaves the cell's colour, attributes are added.
    pub fn add_to(&self, gc: &mut GridCell) {
        if self.cell.fg != Colour::DEFAULT {
            gc.fg = self.cell.fg;
        }
        if self.cell.bg != Colour::DEFAULT {
            gc.bg = self.cell.bg;
        }
        if self.cell.us != Colour::DEFAULT {
            gc.us = self.cell.us;
        }
        gc.attr |= self.cell.attr;
    }
}

impl List {
    /// The name of a list state in a style's text, empty when off.
    pub fn name(self) -> &'static str {
        match self {
            List::On => "on",
            List::Focus => "focus",
            List::LeftMarker => "left-marker",
            List::RightMarker => "right-marker",
            List::Off => "",
        }
    }
}
