// Copyright (c) 2009 Jonathan Alvarado <radobobo@users.u8forge.net>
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
//! What capture-pane takes from a pane (run 50, F8 part 8): the lines
//! between -S and -E of a grid as text, and the input the pane has not
//! parsed yet. The command decides the request, the host lends the
//! pane's grid to [`capture`].

#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::io::Write as _;

use tmux_grid::{Grid, GridCell, GridLineFlag, GridStringFlags, HyperlinkLookup};

/// One end of the lines to capture, as -S or -E gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bound {
    /// Not given, or not a number: the top of the visible part for -S,
    /// its bottom for -E.
    Default,
    /// "-": the start of the history for -S, the bottom for -E.
    Edge,
    /// A line, 0 the first visible one and negative ones in the
    /// history.
    Line(i64),
}

/// The screen whose lines capture-pane takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureScreen {
    /// The pane's own.
    Base,
    /// -a: the one saved while the alternate screen is on.
    Alternate,
    /// -M: the one the pane's mode shows a part of, copy mode's copy of
    /// the screen it was started on. The pane's own for other modes.
    Mode,
}

/// What capture-pane asks for from the pane's lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureRequest {
    pub start: Bound,
    pub end: Bound,
    /// Which screen's lines.
    pub screen: CaptureScreen,
    /// -J: wrapped lines joined, trailing spaces kept.
    pub join: bool,
    /// -e: styles as escape sequences.
    pub sequences: bool,
    /// -C: nonprintable characters escaped as octal.
    pub escape: bool,
    /// -N: trailing spaces kept.
    pub trailing_spaces: bool,
    /// -T: empty cells at the end of a line left out.
    pub used_only: bool,
    /// -L: each line starts with its number, 0 the first visible one.
    pub numbers: bool,
    /// -I: each line starts with the time it went into the history (0
    /// for one that has not).
    pub times: bool,
    /// -F: each line starts with its flags as letters.
    pub flags: bool,
    /// -H: in place of its text, each line lists the hyperlinks it has
    /// that no line before had, and a line without one is left out.
    pub hyperlinks: bool,
}

/// The first and last absolute line (history included) that `start`
/// and `end` stand for in a grid of `hsize` history lines and `sy`
/// visible ones, in order.
pub fn line_range(hsize: u32, sy: u32, start: Bound, end: Bound) -> (u32, u32) {
    let last = hsize + sy - 1;
    let line = |n: i64| {
        if n < 0 && n.unsigned_abs() > u64::from(hsize) {
            0
        } else {
            // n is at least -hsize here, and C's unsigned sum wraps.
            hsize.wrapping_add_signed(n as i32)
        }
    };
    let top = match start {
        Bound::Default => hsize,
        Bound::Edge => 0,
        Bound::Line(n) => line(n).min(last),
    };
    let bottom = match end {
        Bound::Default | Bound::Edge => last,
        Bound::Line(n) => line(n).min(last),
    };
    if bottom < top { (bottom, top) } else { (top, bottom) }
}

/// The text of the lines of `grid` that `request` asks for, `sx`
/// columns wide, each line ending in a newline unless -J joins it to
/// the next. Hyperlinks come from `links` with -e.
pub fn capture(grid: &mut Grid, sx: u32, request: &CaptureRequest, links: Option<&dyn HyperlinkLookup>) -> Vec<u8> {
    let (top, bottom) = line_range(grid.hsize, grid.sy, request.start, request.end);
    let mut flags = GridStringFlags::empty();
    if request.sequences {
        flags |= GridStringFlags::GRID_STRING_WITH_SEQUENCES;
    }
    if request.escape {
        flags |= GridStringFlags::GRID_STRING_ESCAPE_SEQUENCES;
    }
    if !request.join && !request.used_only {
        flags |= GridStringFlags::GRID_STRING_EMPTY_CELLS;
    }
    if !request.join && !request.trailing_spaces {
        flags |= GridStringFlags::GRID_STRING_TRIM_SPACES;
    }
    let mut buf = Vec::new();
    let mut last: Option<GridCell> = None;
    let mut seen = Vec::new();
    for i in top..=bottom {
        let line = if request.hyperlinks {
            let line = line_hyperlinks(grid, i, links, &mut seen);
            if line.is_empty() {
                continue;
            }
            line
        } else {
            grid.string_cells(0, i, sx, &mut last, flags, links)
        };
        let (line_flags, time) = grid.peek_line(i).map_or((GridLineFlag::empty(), 0), |gl| (gl.flags, gl.time));
        if request.numbers {
            _ = write!(buf, "{} ", i64::from(i) - i64::from(grid.hsize));
        }
        if request.times {
            _ = write!(buf, "{} ", time.max(0));
        }
        if request.flags {
            buf.extend_from_slice(&flag_letters(line_flags));
            buf.push(b' ');
        }
        buf.extend_from_slice(&line);
        if !request.join || !line_flags.intersects(GridLineFlag::WRAPPED) {
            buf.push(b'\n');
        }
    }
    buf
}

/// The hyperlinks of line `py` not in `seen` yet, separated by spaces,
/// and added to `seen`. At most as many as the grid is wide are kept,
/// and once that many are seen a line lists no more (3.8).
fn line_hyperlinks(grid: &Grid, py: u32, links: Option<&dyn HyperlinkLookup>, seen: &mut Vec<u32>) -> Vec<u8> {
    let mut out = Vec::new();
    let Some(links) = links else { return out };
    let Some(gl) = grid.peek_line(py) else { return out };
    if !gl.flags.intersects(GridLineFlag::HYPERLINK) {
        return out;
    }
    for x in 0..gl.cellused {
        let link = grid.get_cell(x, py).link;
        if link == 0 || seen.contains(&link) {
            continue;
        }
        let Some(hyperlink) = links.hyperlink(link) else {
            continue;
        };
        if seen.len() == grid.sx as usize {
            break;
        }
        seen.push(link);
        if !out.is_empty() {
            out.push(b' ');
        }
        out.extend_from_slice(&hyperlink.uri);
    }
    out
}

/// A line's flags as -F shows them: D dead, H with a hyperlink, O
/// output starts, P prompt starts, W wrapped, X extended cells, or -
/// for none.
fn flag_letters(flags: GridLineFlag) -> Vec<u8> {
    let letters = [
        (GridLineFlag::DEAD, b'D'),
        (GridLineFlag::HYPERLINK, b'H'),
        (GridLineFlag::START_OUTPUT, b'O'),
        (GridLineFlag::START_PROMPT, b'P'),
        (GridLineFlag::WRAPPED, b'W'),
        (GridLineFlag::EXTENDED, b'X'),
    ];
    let out: Vec<u8> = letters
        .iter()
        .filter(|(flag, _)| flags.intersects(*flag))
        .map(|&(_, letter)| letter)
        .collect();
    if out.is_empty() { b"-".to_vec() } else { out }
}

/// The pane's input not parsed yet (-P), with -C every byte below a
/// space and every backslash as three octal digits after a backslash.
pub fn escape_pending(pending: &[u8], escape: bool) -> Vec<u8> {
    if !escape {
        return pending.to_vec();
    }
    let mut out = String::new();
    let mut buf = Vec::new();
    for &b in pending {
        if b >= b' ' && b != b'\\' {
            buf.push(b);
        } else {
            out.clear();
            _ = write!(out, "\\{b:03o}");
            buf.extend_from_slice(out.as_bytes());
        }
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use tmux_grid::GRID_DEFAULT_CELL;

    #[test]
    fn ranges_as_capture_pane_takes_them() {
        // 36 lines of history, 24 visible: lines 0 to 59.
        let r = |s, e| line_range(36, 24, s, e);
        assert_eq!(r(Bound::Default, Bound::Default), (36, 59));
        assert_eq!(r(Bound::Edge, Bound::Edge), (0, 59));
        assert_eq!(r(Bound::Line(0), Bound::Line(3)), (36, 39));
        assert_eq!(r(Bound::Line(-5), Bound::Line(-1)), (31, 35));
        assert_eq!(r(Bound::Line(-36), Bound::Default), (0, 59));
        assert_eq!(r(Bound::Line(-1000), Bound::Line(1000)), (0, 59));
        // In the wrong order they swap.
        assert_eq!(r(Bound::Line(10), Bound::Line(5)), (41, 46));
        assert_eq!(r(Bound::Line(20), Bound::Edge), (56, 59));
    }

    fn grid(lines: &[&str]) -> Grid {
        let mut g = Grid::new(10, lines.len() as u32, 0);
        for (y, line) in lines.iter().enumerate() {
            g.set_cells(0, y as u32, &GRID_DEFAULT_CELL, line.as_bytes());
        }
        g
    }

    fn request() -> CaptureRequest {
        CaptureRequest {
            start: Bound::Default,
            end: Bound::Default,
            screen: CaptureScreen::Base,
            join: false,
            sequences: false,
            escape: false,
            trailing_spaces: false,
            used_only: false,
            numbers: false,
            times: false,
            flags: false,
            hyperlinks: false,
        }
    }

    #[test]
    fn captures_lines_without_trailing_spaces() {
        let mut g = grid(&["one  ", "two"]);
        assert_eq!(capture(&mut g, 10, &request(), None), b"one\ntwo\n");
        let mut keep = request();
        keep.trailing_spaces = true;
        keep.end = Bound::Line(0);
        assert_eq!(capture(&mut g, 10, &keep, None), b"one       \n");
    }

    #[test]
    fn joins_wrapped_lines() {
        let mut g = grid(&["0123456789", "ab"]);
        g.get_line(0).flags |= GridLineFlag::WRAPPED;
        let mut join = request();
        join.join = true;
        assert_eq!(capture(&mut g, 10, &join, None), b"0123456789ab\n");
        assert_eq!(capture(&mut g, 10, &request(), None), b"0123456789\nab\n");
    }

    #[test]
    fn numbers_times_and_flags_before_each_line() {
        let mut g = grid(&["0123456789", "ab", "c"]);
        g.get_line(0).flags |= GridLineFlag::WRAPPED | GridLineFlag::START_PROMPT;
        g.get_line(1).flags |= GridLineFlag::HYPERLINK | GridLineFlag::DEAD;
        g.get_line(1).time = 1_700_000_000;
        let mut r = request();
        r.numbers = true;
        r.times = true;
        r.flags = true;
        assert_eq!(
            String::from_utf8(capture(&mut g, 10, &r, None)).unwrap(),
            "0 0 PW 0123456789\n1 1700000000 DH ab\n2 0 - c\n"
        );
    }

    /// Links 1 and 2, and 3 that is not in the store.
    struct Links;

    impl HyperlinkLookup for Links {
        fn hyperlink(&self, id: u32) -> Option<tmux_grid::Hyperlink> {
            let uri: &[u8] = match id {
                1 => b"http://a/",
                2 => b"http://b/",
                _ => return None,
            };
            Some(tmux_grid::Hyperlink {
                uri: uri.into(),
                internal_id: b""[..].into(),
            })
        }
    }

    #[test]
    fn hyperlinks_once_each_and_lines_without_left_out() {
        let mut g = Grid::new(10, 3, 0);
        let mut cell = GRID_DEFAULT_CELL;
        for (y, x, link) in [(0, 0, 1), (0, 2, 3), (0, 4, 2), (0, 6, 1), (2, 0, 2), (2, 1, 0)] {
            cell.link = link;
            g.set_cells(x, y, &cell, b"x");
        }
        let mut r = request();
        r.hyperlinks = true;
        r.numbers = true;
        assert_eq!(capture(&mut g, 10, &r, Some(&Links)), b"0 http://a/ http://b/\n");
        assert_eq!(capture(&mut g, 10, &r, None), b"");
    }

    #[test]
    fn line_numbers_in_the_history_are_negative() {
        let mut g = grid(&["a", "b", "c"]);
        g.hsize = 2;
        g.sy = 1;
        let mut r = request();
        r.numbers = true;
        r.start = Bound::Edge;
        assert_eq!(capture(&mut g, 10, &r, None), b"-2 a\n-1 b\n0 c\n");
    }

    #[test]
    fn pending_input_escaped() {
        assert_eq!(escape_pending(b"a\x1b[\\", false), b"a\x1b[\\");
        assert_eq!(escape_pending(b"a\x1b[\\", true), b"a\\033[\\134");
    }
}
