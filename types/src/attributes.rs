// Copyright (c) 2009 Joshua Elsasser <josh@elsasser.org>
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
//! Terminal text attribute parsing and formatting.
//!
//! Converts between [`GridAttr`] bitflags and their string representation.
//! Supports 14 attributes (bright or bold, dim, underscore variants, blink,
//! reverse, hidden, italics, strikethrough, overline, acs or charset).
//!
//! String format uses comma-separated names (e.g. `"bold,italics,underline"`).
//! Delimiters can be commas, spaces, or pipes. Parsing is case-insensitive.
//! `"none"` and `"default"` both map to empty attributes.

use std::fmt;
use std::str::FromStr;

use crate::GridAttr;

/// One attribute name and the attribute it stands for.
struct TableEntry {
    name: &'static str,
    attr: GridAttr,
}

/// Maps `GridAttr` to attribute names.
///
/// May contain duplicates (aliases). When converting to string, the first one
/// is used. When parsing, either one is accepted.
const TABLE: [TableEntry; 15] = [
    TableEntry {
        name: "acs",
        attr: GridAttr::GRID_ATTR_CHARSET,
    },
    TableEntry {
        name: "bright",
        attr: GridAttr::GRID_ATTR_BRIGHT,
    },
    TableEntry {
        name: "bold",
        attr: GridAttr::GRID_ATTR_BRIGHT,
    },
    TableEntry {
        name: "dim",
        attr: GridAttr::GRID_ATTR_DIM,
    },
    TableEntry {
        name: "underscore",
        attr: GridAttr::GRID_ATTR_UNDERSCORE,
    },
    TableEntry {
        name: "blink",
        attr: GridAttr::GRID_ATTR_BLINK,
    },
    TableEntry {
        name: "reverse",
        attr: GridAttr::GRID_ATTR_REVERSE,
    },
    TableEntry {
        name: "hidden",
        attr: GridAttr::GRID_ATTR_HIDDEN,
    },
    TableEntry {
        name: "italics",
        attr: GridAttr::GRID_ATTR_ITALICS,
    },
    TableEntry {
        name: "strikethrough",
        attr: GridAttr::GRID_ATTR_STRIKETHROUGH,
    },
    TableEntry {
        name: "double-underscore",
        attr: GridAttr::GRID_ATTR_UNDERSCORE_2,
    },
    TableEntry {
        name: "curly-underscore",
        attr: GridAttr::GRID_ATTR_UNDERSCORE_3,
    },
    TableEntry {
        name: "dotted-underscore",
        attr: GridAttr::GRID_ATTR_UNDERSCORE_4,
    },
    TableEntry {
        name: "dashed-underscore",
        attr: GridAttr::GRID_ATTR_UNDERSCORE_5,
    },
    TableEntry {
        name: "overline",
        attr: GridAttr::GRID_ATTR_OVERLINE,
    },
];

/// Parse attributes from a string, fuzz-friendly wrapper.
#[cfg(fuzzing)]
pub fn fuzz_attributes(input: &str) {
    let _ = input.parse::<GridAttr>();
}

/// The attribute names with commas between, and `none` for no
/// attributes (`attributes_tostring` in tmux's attributes.c). This is
/// the form style strings use, and [`FromStr`] reads it back.
impl fmt::Display for GridAttr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return f.write_str("none");
        }

        let mut left = *self;
        let mut first = true;
        for entry in &TABLE {
            if left.intersects(entry.attr) {
                // Strip what was printed, so that an alias for the same
                // attribute is not printed again.
                left -= entry.attr;
                if !first {
                    f.write_str(",")?;
                }
                first = false;
                f.write_str(entry.name)?;
            }
        }
        // Last, as attributes_tostring has it. The parser of attribute
        // names does not know it: only a style's parser sets it.
        if left.intersects(GridAttr::GRID_ATTR_NOATTR) {
            if !first {
                f.write_str(",")?;
            }
            f.write_str("noattr")?;
        }
        Ok(())
    }
}

/// A string that is not a list of attribute names.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ParseAttrError;

impl fmt::Display for ParseAttrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid attributes")
    }
}

impl std::error::Error for ParseAttrError {}

/// Attribute names with commas, spaces or pipes between, in any case
/// (`attributes_fromstring` in tmux's attributes.c). `none` and
/// `default` give no attributes, and `bold` is another name for
/// `bright`. An empty string, one that starts or ends with a delimiter
/// and one with an unknown name are errors.
impl FromStr for GridAttr {
    type Err = ParseAttrError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let delimiters = &[' ', ',', '|'];

        if s.is_empty() || s.starts_with(delimiters) || s.ends_with(delimiters) {
            return Err(ParseAttrError);
        }

        if s.eq_ignore_ascii_case("default") || s.eq_ignore_ascii_case("none") {
            return Ok(GridAttr::empty());
        }

        let mut attr = GridAttr::empty();
        for name in s.split(delimiters) {
            let Some(entry) = TABLE.iter().find(|t| name.eq_ignore_ascii_case(t.name)) else {
                return Err(ParseAttrError);
            };
            attr |= entry.attr;
        }

        Ok(attr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parses attribute names.
    fn parse(s: &str) -> Result<GridAttr, ParseAttrError> {
        s.parse()
    }

    // ---------------------------------------------------------------
    // Display
    // ---------------------------------------------------------------

    #[test]
    fn tostring_empty_is_none() {
        assert_eq!(GridAttr::empty().to_string(), "none");
    }

    #[test]
    fn tostring_single_attributes() {
        // Each single attribute produces its name.
        let cases = [
            (GridAttr::GRID_ATTR_BRIGHT, "bright"),
            (GridAttr::GRID_ATTR_DIM, "dim"),
            (GridAttr::GRID_ATTR_UNDERSCORE, "underscore"),
            (GridAttr::GRID_ATTR_BLINK, "blink"),
            (GridAttr::GRID_ATTR_REVERSE, "reverse"),
            (GridAttr::GRID_ATTR_HIDDEN, "hidden"),
            (GridAttr::GRID_ATTR_ITALICS, "italics"),
            (GridAttr::GRID_ATTR_CHARSET, "acs"),
            (GridAttr::GRID_ATTR_STRIKETHROUGH, "strikethrough"),
            (GridAttr::GRID_ATTR_UNDERSCORE_2, "double-underscore"),
            (GridAttr::GRID_ATTR_UNDERSCORE_3, "curly-underscore"),
            (GridAttr::GRID_ATTR_UNDERSCORE_4, "dotted-underscore"),
            (GridAttr::GRID_ATTR_UNDERSCORE_5, "dashed-underscore"),
            (GridAttr::GRID_ATTR_OVERLINE, "overline"),
        ];
        for (attr, expected) in &cases {
            assert_eq!(attr.to_string(), *expected, "failed for {expected}");
        }
    }

    #[test]
    fn tostring_multiple_attributes() {
        let attr = GridAttr::GRID_ATTR_BRIGHT | GridAttr::GRID_ATTR_ITALICS;
        let s = attr.to_string();
        assert_eq!(s, "bright,italics");
    }

    // ---------------------------------------------------------------
    // FromStr: valid inputs
    // ---------------------------------------------------------------

    #[test]
    fn fromstring_none() {
        assert_eq!(parse("none"), Ok(GridAttr::empty()));
        assert_eq!(parse("None"), Ok(GridAttr::empty()));
        assert_eq!(parse("NONE"), Ok(GridAttr::empty()));
    }

    #[test]
    fn fromstring_default() {
        assert_eq!(parse("default"), Ok(GridAttr::empty()));
        assert_eq!(parse("Default"), Ok(GridAttr::empty()));
    }

    #[test]
    fn fromstring_single_attributes() {
        let cases = [
            ("bright", GridAttr::GRID_ATTR_BRIGHT),
            ("bold", GridAttr::GRID_ATTR_BRIGHT), // alias
            ("dim", GridAttr::GRID_ATTR_DIM),
            ("underscore", GridAttr::GRID_ATTR_UNDERSCORE),
            ("blink", GridAttr::GRID_ATTR_BLINK),
            ("reverse", GridAttr::GRID_ATTR_REVERSE),
            ("hidden", GridAttr::GRID_ATTR_HIDDEN),
            ("italics", GridAttr::GRID_ATTR_ITALICS),
            ("acs", GridAttr::GRID_ATTR_CHARSET),
            ("strikethrough", GridAttr::GRID_ATTR_STRIKETHROUGH),
            ("double-underscore", GridAttr::GRID_ATTR_UNDERSCORE_2),
            ("curly-underscore", GridAttr::GRID_ATTR_UNDERSCORE_3),
            ("dotted-underscore", GridAttr::GRID_ATTR_UNDERSCORE_4),
            ("dashed-underscore", GridAttr::GRID_ATTR_UNDERSCORE_5),
            ("overline", GridAttr::GRID_ATTR_OVERLINE),
        ];
        for (name, expected) in &cases {
            assert_eq!(parse(name), Ok(*expected), "failed for {name}");
        }
    }

    #[test]
    fn fromstring_case_insensitive() {
        assert_eq!(parse("BOLD"), Ok(GridAttr::GRID_ATTR_BRIGHT));
        assert_eq!(parse("Italics"), Ok(GridAttr::GRID_ATTR_ITALICS));
    }

    #[test]
    fn fromstring_comma_delimiter() {
        let result = parse("bold,italics").unwrap();
        assert!(result.intersects(GridAttr::GRID_ATTR_BRIGHT));
        assert!(result.intersects(GridAttr::GRID_ATTR_ITALICS));
    }

    #[test]
    fn fromstring_space_delimiter() {
        let result = parse("bold italics").unwrap();
        assert!(result.intersects(GridAttr::GRID_ATTR_BRIGHT));
        assert!(result.intersects(GridAttr::GRID_ATTR_ITALICS));
    }

    #[test]
    fn fromstring_pipe_delimiter() {
        let result = parse("bold|italics").unwrap();
        assert!(result.intersects(GridAttr::GRID_ATTR_BRIGHT));
        assert!(result.intersects(GridAttr::GRID_ATTR_ITALICS));
    }

    #[test]
    fn fromstring_three_attributes() {
        let result = parse("bold,dim,blink").unwrap();
        assert!(result.intersects(GridAttr::GRID_ATTR_BRIGHT));
        assert!(result.intersects(GridAttr::GRID_ATTR_DIM));
        assert!(result.intersects(GridAttr::GRID_ATTR_BLINK));
    }

    // ---------------------------------------------------------------
    // FromStr: invalid inputs
    // ---------------------------------------------------------------

    #[test]
    fn fromstring_empty_is_error() {
        assert_eq!(parse(""), Err(ParseAttrError));
    }

    #[test]
    fn fromstring_leading_delimiter_is_error() {
        assert_eq!(parse(",bold"), Err(ParseAttrError));
        assert_eq!(parse(" bold"), Err(ParseAttrError));
        assert_eq!(parse("|bold"), Err(ParseAttrError));
    }

    #[test]
    fn fromstring_trailing_delimiter_is_error() {
        assert_eq!(parse("bold,"), Err(ParseAttrError));
        assert_eq!(parse("bold "), Err(ParseAttrError));
        assert_eq!(parse("bold|"), Err(ParseAttrError));
    }

    #[test]
    fn fromstring_unknown_attribute_is_error() {
        assert_eq!(parse("foobar"), Err(ParseAttrError));
        assert_eq!(parse("bold,foobar"), Err(ParseAttrError));
    }

    // ---------------------------------------------------------------
    // Round-trip: fromstring → tostring
    // ---------------------------------------------------------------

    #[test]
    fn round_trip_single_attributes() {
        // Each attribute should survive a round-trip (parse then format).
        // Note: "bold" → BRIGHT → "bright," (alias doesn't round-trip to same
        // name).
        let names = [
            "bright",
            "dim",
            "underscore",
            "blink",
            "reverse",
            "hidden",
            "italics",
            "acs",
            "strikethrough",
            "double-underscore",
            "curly-underscore",
            "dotted-underscore",
            "dashed-underscore",
            "overline",
        ];
        for name in &names {
            let attr = parse(name).unwrap();
            let s = attr.to_string();
            assert_eq!(s, *name, "round-trip failed for {name}");
        }
    }

    /// noattr prints last and only a style can set it.
    #[test]
    fn noattr_prints_but_does_not_parse() {
        let attr = GridAttr::GRID_ATTR_BRIGHT | GridAttr::GRID_ATTR_NOATTR;
        assert_eq!(attr.to_string(), "bright,noattr");
        assert_eq!(GridAttr::GRID_ATTR_NOATTR.to_string(), "noattr");
        assert!("noattr".parse::<GridAttr>().is_err());
    }
}
