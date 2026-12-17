//! Unit tests of the parser and the printed form. The inputs and
//! outcomes are style.c's, the comparisons with a 3.8 server are in
//! `tests/style_net.rs`.

use tmux_types::{Colour, GridAttr, GridCell, GridFlag};
use tmux_utf8::Utf8Data;

use crate::{Align, DefaultType, List, RangeType, Style, StyleError, StyleLinks};

/// tmux's default cell (`GRID_DEFAULT_CELL`), the base most callers use.
const BASE: GridCell = GridCell::new(
    Utf8Data::new(*b" ", 0, 1, 1),
    GridAttr::empty(),
    GridFlag::empty(),
    Colour::DEFAULT,
    Colour::DEFAULT,
    Colour::DEFAULT,
    0,
);

/// `input` parsed over `Style::DEFAULT`, None on error.
fn parse(input: &str) -> Option<Style> {
    let mut links = StyleLinks::new();
    let mut sy = Style::DEFAULT;
    sy.parse(&BASE, input.as_bytes(), &mut links)
        .ok()
        .map(|()| sy)
}

/// The printed form of a style without links.
fn tostring(sy: &Style) -> String {
    sy.text(&StyleLinks::new())
}

#[test]
fn parse_empty_string() {
    // Empty string is valid, with no changes to style.
    let sy = parse("").unwrap();
    // Style::DEFAULT has us=0 (black), so it's not fully "default".
    assert_eq!(sy.cell.fg, Colour::DEFAULT);
    assert_eq!(sy.cell.bg, Colour::DEFAULT);
}

#[test]
fn parse_default_keyword() {
    let sy = parse("default").unwrap();
    assert_eq!(sy.cell.fg, Colour::DEFAULT);
    assert_eq!(sy.cell.bg, Colour::DEFAULT);
}

#[test]
fn parse_invalid_returns_none() {
    assert!(parse("completely-invalid-gibberish").is_none());
}

#[test]
fn parse_fg_color() {
    let sy = parse("fg=red").unwrap();
    assert_eq!(sy.cell.fg, Colour::from_raw(1)); // red = colour index 1
    // Style::DEFAULT has us=0, so us=black follows, as in C.
    assert_eq!(tostring(&sy), "fg=red,us=black");
}

#[test]
fn parse_bg_color() {
    let sy = parse("bg=blue").unwrap();
    assert_eq!(sy.cell.bg, Colour::from_raw(4)); // blue = colour index 4
    assert!(tostring(&sy).contains("bg=blue"));
}

#[test]
fn parse_fg_and_bg() {
    let sy = parse("fg=red,bg=blue").unwrap();
    assert_eq!(sy.cell.fg, Colour::from_raw(1));
    assert_eq!(sy.cell.bg, Colour::from_raw(4));
}

#[test]
fn parse_us_color() {
    let sy = parse("us=green").unwrap();
    assert_eq!(sy.cell.us, Colour::from_raw(2)); // green = 2
    assert!(tostring(&sy).contains("us=green"));
}

#[test]
fn parse_fill_color() {
    let sy = parse("fill=yellow").unwrap();
    assert_eq!(sy.fill, Colour::from_raw(3)); // yellow = 3
    assert!(tostring(&sy).contains("fill=yellow"));
}

#[test]
fn parse_invalid_color_is_error() {
    assert!(parse("fg=notacolor").is_none());
}

#[test]
fn parse_bold() {
    let sy = parse("bold").unwrap();
    assert!(sy.cell.attr.intersects(GridAttr::GRID_ATTR_BRIGHT));
}

#[test]
fn parse_multiple_attrs() {
    let sy = parse("bold,italics").unwrap();
    assert!(sy.cell.attr.intersects(GridAttr::GRID_ATTR_BRIGHT));
    assert!(sy.cell.attr.intersects(GridAttr::GRID_ATTR_ITALICS));
}

#[test]
fn parse_none_clears_attrs() {
    // First set bold, then clear with none.
    let mut sy = Style::DEFAULT;
    let mut links = StyleLinks::new();
    sy.parse(&BASE, b"bold", &mut links).unwrap();
    assert!(!sy.cell.attr.is_empty());

    sy.parse(&BASE, b"none", &mut links).unwrap();
    assert!(sy.cell.attr.is_empty());
}

#[test]
fn parse_no_prefix_removes_attr() {
    let mut sy = Style::DEFAULT;
    let mut links = StyleLinks::new();
    sy.parse(&BASE, b"bold,italics", &mut links).unwrap();

    sy.parse(&BASE, b"nobold", &mut links).unwrap();
    assert!(!sy.cell.attr.intersects(GridAttr::GRID_ATTR_BRIGHT));
    assert!(sy.cell.attr.intersects(GridAttr::GRID_ATTR_ITALICS));
}

#[test]
fn parse_align_left() {
    let sy = parse("align=left").unwrap();
    assert_eq!(sy.align, Align::Left);
}

#[test]
fn parse_align_centre() {
    let sy = parse("align=centre").unwrap();
    assert_eq!(sy.align, Align::Centre);
}

#[test]
fn parse_align_right() {
    let sy = parse("align=right").unwrap();
    assert_eq!(sy.align, Align::Right);
}

#[test]
fn parse_align_absolute_centre() {
    let sy = parse("align=absolute-centre").unwrap();
    assert_eq!(sy.align, Align::AbsoluteCentre);
}

#[test]
fn parse_noalign() {
    let mut sy = Style::DEFAULT;
    let mut links = StyleLinks::new();
    sy.parse(&BASE, b"align=left", &mut links).unwrap();
    sy.parse(&BASE, b"noalign", &mut links).unwrap();
    assert_eq!(sy.align, Align::Default);
}

#[test]
fn parse_invalid_align_is_error() {
    assert!(parse("align=invalid").is_none());
}

#[test]
fn parse_list_on() {
    let sy = parse("list=on").unwrap();
    assert_eq!(sy.list, List::On);
}

#[test]
fn parse_list_focus() {
    let sy = parse("list=focus").unwrap();
    assert_eq!(sy.list, List::Focus);
}

#[test]
fn parse_nolist() {
    let mut sy = Style::DEFAULT;
    let mut links = StyleLinks::new();
    sy.parse(&BASE, b"list=on", &mut links).unwrap();
    sy.parse(&BASE, b"nolist", &mut links).unwrap();
    assert_eq!(sy.list, List::Off);
}

#[test]
fn parse_range_left() {
    let sy = parse("range=left").unwrap();
    assert_eq!(sy.range_type, RangeType::Left);
}

#[test]
fn parse_range_right() {
    let sy = parse("range=right").unwrap();
    assert_eq!(sy.range_type, RangeType::Right);
}

#[test]
fn parse_range_window() {
    let sy = parse("range=window|42").unwrap();
    assert_eq!(sy.range_type, RangeType::Window);
    assert_eq!(sy.range_argument, 42);
}

#[test]
fn parse_range_pane() {
    let sy = parse("range=pane|%7").unwrap();
    assert_eq!(sy.range_type, RangeType::Pane);
    assert_eq!(sy.range_argument, 7);
}

#[test]
fn parse_norange() {
    let mut sy = Style::DEFAULT;
    let mut links = StyleLinks::new();
    sy.parse(&BASE, b"range=left", &mut links).unwrap();
    sy.parse(&BASE, b"norange", &mut links).unwrap();
    assert_eq!(sy.range_type, RangeType::None);
}

#[test]
fn parse_push_default() {
    let sy = parse("push-default").unwrap();
    assert_eq!(sy.default_type, DefaultType::Push);
}

#[test]
fn parse_pop_default() {
    let sy = parse("pop-default").unwrap();
    assert_eq!(sy.default_type, DefaultType::Pop);
}

#[test]
fn parse_ignore() {
    let sy = parse("ignore").unwrap();
    assert!(sy.ignore);
}

#[test]
fn parse_noignore() {
    let mut sy = Style::DEFAULT;
    let mut links = StyleLinks::new();
    sy.parse(&BASE, b"ignore", &mut links).unwrap();
    sy.parse(&BASE, b"noignore", &mut links).unwrap();
    assert!(!sy.ignore);
}

#[test]
fn parse_complex_style() {
    let sy = parse("fg=red,bg=blue,bold,align=centre").unwrap();
    assert_eq!(sy.cell.fg, Colour::from_raw(1));
    assert_eq!(sy.cell.bg, Colour::from_raw(4));
    assert!(sy.cell.attr.intersects(GridAttr::GRID_ATTR_BRIGHT));
    assert_eq!(sy.align, Align::Centre);
}

#[test]
fn parse_space_delimited() {
    let sy = parse("fg=red bg=blue").unwrap();
    assert_eq!(sy.cell.fg, Colour::from_raw(1));
    assert_eq!(sy.cell.bg, Colour::from_raw(4));
}

#[test]
fn tostring_default_has_us_black() {
    // Style::DEFAULT has us=0 (black), so tostring shows "us=black".
    let s = tostring(&Style::DEFAULT);
    assert_eq!(s, "us=black");
}

#[test]
fn tostring_round_trip_colors() {
    let sy = parse("fg=red").unwrap();
    let s = tostring(&sy);
    assert!(s.contains("fg=red"), "got: {s}");
}

#[test]
fn tostring_round_trip_align() {
    let sy = parse("align=centre").unwrap();
    let s = tostring(&sy);
    assert!(s.contains("align=centre"), "got: {s}");
}

#[test]
fn tostring_round_trip_list() {
    let sy = parse("list=on").unwrap();
    let s = tostring(&sy);
    assert!(s.contains("list=on"), "got: {s}");
}

#[test]
fn parse_error_restores_style() {
    let mut sy = Style::DEFAULT;
    let mut links = StyleLinks::new();
    sy.parse(&BASE, b"fg=red", &mut links).unwrap();
    let original_fg = sy.cell.fg;

    // This should fail and restore the style.
    let rc = sy.parse(&BASE, b"fg=notacolor", &mut links);
    assert_eq!(rc, Err(StyleError));
    assert_eq!(sy.cell.fg, original_fg);
}

/// Bytes that are not UTF-8 are an error, not a panic.
#[test]
fn non_utf8_returns_error() {
    let mut sy = Style::DEFAULT;
    let mut links = StyleLinks::new();
    assert_eq!(sy.parse(&BASE, b"\xd0", &mut links), Err(StyleError));
    assert_eq!(sy.parse(&BASE, b"fg=\xc3\x28", &mut links), Err(StyleError));
}

#[test]
fn tostring_lists_every_property() {
    let sy = parse("fg=red,bg=blue,bold,align=right,list=on,fill=green").unwrap();
    assert_eq!(
        tostring(&sy),
        "list=on,align=right,fill=green,fg=red,bg=blue,us=black,bright"
    );
}

#[test]
fn set_default_is_a_default_type() {
    let sy = parse("set-default").unwrap();
    assert_eq!(sy.default_type, DefaultType::Set);
    assert_eq!(tostring(&sy), "set-default,us=black");
    let sy = parse("SET-DEFAULT,push-default").unwrap();
    assert_eq!(sy.default_type, DefaultType::Push);
}

/// link= keeps the URI as a number, the same for the same URI,
/// nolink (lower case only, as 3.8 compares it exactly) and default
/// drop it, and an empty link= means none.
#[test]
fn links() {
    let mut links = StyleLinks::new();
    let mut parse = |text: &str| {
        let mut sy = Style::DEFAULT;
        sy.parse(&BASE, text.as_bytes(), &mut links)
            .ok()
            .map(|()| sy)
    };
    let a = parse("link=https://a.example/x").unwrap();
    assert_ne!(a.link, 0);
    assert_eq!(parse("LINK=https://a.example/x").unwrap().link, a.link);
    assert_ne!(parse("link=https://b.example").unwrap().link, a.link);
    assert_eq!(parse("link=https://a.example/x nolink").unwrap().link, 0);
    assert!(parse("NOLINK").is_none());
    assert_eq!(parse("link=https://a.example/x,default").unwrap().link, 0);
    assert_eq!(parse("link=https://a.example/x link=").unwrap().link, 0);
    assert_eq!(parse("link=").unwrap().link, 0);
    assert_eq!(links.get(a.link), Some(&b"https://a.example/x"[..]));
    assert_eq!(a.text(&links), "us=black,link=https://a.example/x");
}

#[test]
fn default_takes_the_base_and_its_flags() {
    let mut base = BASE;
    base.fg = Colour::from_raw(3);
    base.bg = Colour::from_raw(4);
    base.us = Colour::from_raw(5);
    base.attr = GridAttr::GRID_ATTR_ITALICS;
    base.flags = GridFlag::NOPALETTE;
    let mut sy = Style::DEFAULT;
    let mut links = StyleLinks::new();
    sy.parse(&base, b"fg=red,bold default", &mut links).unwrap();
    assert_eq!(
        (sy.cell.fg.raw(), sy.cell.bg.raw(), sy.cell.us.raw()),
        (3, 4, 5)
    );
    assert_eq!(sy.cell.attr, GridAttr::GRID_ATTR_ITALICS);
    assert!(sy.cell.flags == GridFlag::NOPALETTE);
    // A colour of default is the base's colour too.
    sy.parse(&base, b"fg=red bg=default us=default", &mut links)
        .unwrap();
    assert_eq!(
        (sy.cell.fg.raw(), sy.cell.bg.raw(), sy.cell.us.raw()),
        (1, 4, 5)
    );
}

#[test]
fn ranges() {
    let sy = parse("range=user|abcdefghijklmnopqrstuvwxyz").unwrap();
    assert_eq!(sy.range_type, RangeType::User);
    assert_eq!(sy.range_text(), b"abcdefghijklmno");
    let sy = parse("range=user|a|b").unwrap();
    assert_eq!(sy.range_text(), b"a|b");
    let sy = parse("range=session|$7").unwrap();
    assert_eq!((sy.range_type, sy.range_argument), (RangeType::Session, 7));
    let sy = parse("range=control|9").unwrap();
    assert_eq!((sy.range_type, sy.range_argument), (RangeType::Control, 9));
    // A kind the parser does not know changes nothing.
    let sy = parse("range=window|2 range=nosuch|x").unwrap();
    assert_eq!((sy.range_type, sy.range_argument), (RangeType::Window, 2));
    for bad in [
        "range=control|10",
        "range=pane|1",
        "range=pane|%",
        "range=session|2",
        "range=window",
        "range=window|x",
        "range=left|1",
        "range=user|",
        "range=user",
    ] {
        assert!(parse(bad).is_none(), "{bad}");
    }
    // range= alone is too short to be a range and is no attribute.
    assert!(parse("range=").is_none());
}

#[test]
fn a_control_range_prints_its_list_value() {
    assert_eq!(
        tostring(&parse("range=control|3").unwrap()),
        "range=,us=black"
    );
    assert_eq!(
        tostring(&parse("list=focus range=control|3").unwrap()),
        "list=focus,range=focus,us=black"
    );
}

#[test]
fn words_and_their_limits() {
    let long = format!("fg={}", "x".repeat(300));
    assert!(parse(&long).is_none());
    let fits = format!("{}bold", ",".repeat(300));
    assert!(parse(&fits).is_some());
    // Text after a NUL is not read, as in C.
    let mut sy = Style::DEFAULT;
    let mut links = StyleLinks::new();
    sy.parse(&BASE, b"bold\0bogus", &mut links).unwrap();
    assert!(sy.cell.attr.intersects(GridAttr::GRID_ATTR_BRIGHT));
    // The first letter decides fg or bg, any other is an error.
    assert!(parse("xg=red").is_none());
    assert_eq!(parse("Fg=red").unwrap().cell.fg, Colour::from_raw(1));
}

#[test]
fn add_to_keeps_what_the_style_leaves_alone() {
    let mut gc = BASE;
    gc.fg = Colour::from_raw(2);
    gc.attr = GridAttr::GRID_ATTR_ITALICS;
    let mut sy = parse("bg=blue,bold").unwrap();
    sy.cell.us = Colour::DEFAULT;
    sy.add_to(&mut gc);
    assert_eq!((gc.fg.raw(), gc.bg.raw(), gc.us.raw()), (2, 4, 8));
    assert_eq!(
        gc.attr,
        GridAttr::GRID_ATTR_ITALICS | GridAttr::GRID_ATTR_BRIGHT
    );
}

/// `input` parsed over a style made from the default cell, as most
/// callers start, None on error.
fn over_base(input: &str) -> Option<Style> {
    let mut links = StyleLinks::new();
    let mut sy = Style::new(&BASE);
    sy.parse(&BASE, input.as_bytes(), &mut links)
        .ok()
        .map(|()| sy)
}

/// dim takes 0 to 100 with or without a percent sign and prints with one.
#[test]
fn parse_dim() {
    let sy = over_base("dim=50%").unwrap();
    assert_eq!(sy.dim, 50);
    assert_eq!(tostring(&sy), "dim=50%");
    assert_eq!(over_base("dim=7").unwrap().dim, 7);
    assert_eq!(
        over_base("dim=0").map(|sy| tostring(&sy)).as_deref(),
        Some("default")
    );
    assert!(over_base("dim=101").is_none());
    assert!(over_base("dim=").is_none());
    assert!(over_base("dim=x").is_none());
}

/// width is a number of columns or a percentage up to 100.
#[test]
fn parse_width() {
    let sy = over_base("width=3").unwrap();
    assert_eq!((sy.width, sy.width_percentage), (3, false));
    assert_eq!(tostring(&sy), "width=3");
    let sy = over_base("width=40%").unwrap();
    assert_eq!((sy.width, sy.width_percentage), (40, true));
    assert_eq!(tostring(&sy), "width=40%");
    assert!(over_base("width=101%").is_none());
    assert!(over_base("width=-1").is_none());
    // "%" alone is too short for a percentage and is not a number.
    assert!(over_base("width=%").is_none());
    // C keeps it in an int, so the largest number wraps to -1, which
    // prints as no width.
    let sy = over_base("width=4294967295").unwrap();
    assert_eq!(sy.width, -1);
    assert!(over_base("width=4294967296").is_none());
}

/// pad is a number of columns.
#[test]
fn parse_pad() {
    let sy = over_base("pad=2").unwrap();
    assert_eq!(sy.pad, 2);
    assert_eq!(tostring(&sy), "pad=2");
    assert!(over_base("pad=-1").is_none());
    assert!(over_base("pad=").is_none());
}

/// noattr is an attribute bit that only the style parser sets, and
/// "none" does not clear it from a cell's other attributes.
#[test]
fn parse_noattr() {
    let sy = over_base("noattr,bold").unwrap();
    assert_eq!(
        sy.cell.attr,
        GridAttr::GRID_ATTR_NOATTR | GridAttr::GRID_ATTR_BRIGHT
    );
    assert_eq!(tostring(&sy), "bright,noattr");
    // Matched case sensitively after "no", as in C.
    assert!(over_base("NOATTR").is_none());
    assert!(over_base("attr").is_none());
}
