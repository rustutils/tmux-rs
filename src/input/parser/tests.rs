//! Tests of the parser with a recording sink and host: bytes in, the
//! screen and the effects out. They need no server and no globals.

use tmux_grid::{GRID_ATTR_ALL_UNDERSCORE, GridLineFlag};
use tmux_types::{COLOUR_FLAG_256, Colour};

use super::csi::{CsiSlice, csi};
use super::*;
use crate::screen::write::test_utf8_locale;
use crate::screen::writer::testing::{Rec, Recorder, cell, screen};
use crate::screen::writer::{ScreenWriter, WriterState};
use crate::screen::{ModeFlag, Screen};

/// A host with a palette of its own and a parser for `#rrggbb` and
/// `rgb:rr/gg/bb` colours.
struct Host {
    palette: std::collections::BTreeMap<i32, i32>,
    fg: Option<i32>,
    bg: Option<i32>,
    /// Without a palette the default colours cannot be set.
    no_palette: bool,
    // The options, as `InputOption` names them.
    extended_keys: i32,
    allow_passthrough: i32,
    allow_set_title: bool,
    allow_rename: bool,
    set_clipboard: i32,
    get_clipboard: i32,
    cursor_style: i32,
    buffer_size: usize,
    /// The time in milliseconds.
    now: u64,
}

impl Default for Host {
    /// The options a popup's screen sees: no pane options are on.
    fn default() -> Self {
        Self {
            palette: std::collections::BTreeMap::new(),
            fg: None,
            bg: None,
            no_palette: false,
            extended_keys: 1,
            allow_passthrough: 0,
            allow_set_title: false,
            allow_rename: false,
            set_clipboard: 2,
            get_clipboard: 1,
            cursor_style: 0,
            buffer_size: INPUT_BUF_DEFAULT_SIZE,
            now: 0,
        }
    }
}

impl InputHost for Host {
    fn option(&mut self, option: InputOption) -> i64 {
        match option {
            InputOption::ExtendedKeys => self.extended_keys.into(),
            InputOption::AllowPassthrough => self.allow_passthrough.into(),
            InputOption::AllowSetTitle => self.allow_set_title.into(),
            InputOption::AllowRename => self.allow_rename.into(),
            InputOption::SetClipboard => self.set_clipboard.into(),
            InputOption::GetClipboard => self.get_clipboard.into(),
            InputOption::CursorStyle => self.cursor_style.into(),
            InputOption::BufferSize => self.buffer_size as i64,
        }
    }

    fn now(&mut self) -> u64 {
        self.now
    }

    fn palette_get(&mut self, n: i32) -> i32 {
        // As the real palette: a bare number above 7 is no entry.
        if n & COLOUR_FLAG_256 == 0 && n >= 8 {
            return -1;
        }
        self.palette
            .get(&(n & !COLOUR_FLAG_256))
            .copied()
            .unwrap_or(-1)
    }

    fn palette_set(&mut self, n: i32, c: i32) -> bool {
        if c == -1 {
            self.palette.remove(&n).is_some()
        } else {
            self.palette.insert(n, c) != Some(c)
        }
    }

    fn palette_clear(&mut self) {
        self.palette.clear();
        self.fg = None;
        self.bg = None;
    }

    fn set_default_colour(&mut self, fg: bool, c: i32) -> bool {
        if self.no_palette {
            return false;
        }
        if fg {
            self.fg = Some(c);
        } else {
            self.bg = Some(c);
        }
        true
    }

    fn parse_colour(&mut self, s: &[u8]) -> i32 {
        let hex = |s: &[u8]| {
            std::str::from_utf8(s)
                .ok()
                .and_then(|s| u8::from_str_radix(s, 16).ok())
        };
        let parts: Option<Vec<u8>> = if let Some(rest) = s.strip_prefix(b"#")
            && rest.len() == 6
        {
            rest.chunks(2).map(hex).collect()
        } else if let Some(rest) = s.strip_prefix(b"rgb:")
            && rest.len() == 8
        {
            rest.split(|&b| b == b'/').map(hex).collect()
        } else {
            None
        };
        match parts.as_deref() {
            Some(&[r, g, b]) => Colour::rgb(r, g, b).raw(),
            _ => -1,
        }
    }
}

/// A parser with a screen to write on, a recording sink and a host.
struct Term {
    parser: InputParser,
    screen: Screen,
    state: WriterState,
    sink: Recorder,
    host: Host,
    cfg: InputConfig,
}

impl Term {
    /// A screen without a pane, as a popup has.
    fn new(cols: u32, rows: u32) -> Self {
        test_utf8_locale();
        let mut s = screen(cols, rows);
        s.reset_tabs();
        Self {
            parser: InputParser::new(),
            screen: s,
            state: WriterState::new(),
            sink: Recorder::default(),
            host: Host::default(),
            cfg: InputConfig::default(),
        }
    }

    /// A pane's screen, with every option on.
    fn pane(cols: u32, rows: u32) -> Self {
        let mut t = Self::new(cols, rows);
        t.sink.pane = true;
        t.cfg = InputConfig {
            has_pane: true,
            pixels: Some((8, 16)),
        };
        t.host.allow_passthrough = 1;
        t.host.allow_set_title = true;
        t.host.allow_rename = true;
        t
    }

    /// Parses `bytes` to their end and returns the effects, in order.
    /// A hyperlink gets the number 7.
    fn feed(&mut self, bytes: &[u8]) -> Vec<InputEffect> {
        let mut effects = Vec::new();
        let mut off = 0;
        while off < bytes.len() {
            let mut w = ScreenWriter::new(&mut self.screen, &mut self.state, &mut self.sink);
            off += self.parser.parse(&self.cfg, &bytes[off..], &mut w, &mut self.host);
            for effect in self.parser.take_effects() {
                if matches!(effect, InputEffect::Hyperlink { .. }) {
                    self.parser.set_link(7);
                }
                effects.push(effect);
            }
        }
        let mut w = ScreenWriter::new(&mut self.screen, &mut self.state, &mut self.sink);
        w.collect_end();
        w.collect_flush(false, "test");
        effects
    }

    /// The answers among the effects of `bytes`, joined.
    fn replies(&mut self, bytes: &[u8]) -> String {
        let mut out = Vec::new();
        for effect in self.feed(bytes) {
            if let InputEffect::Reply(reply) = effect {
                out.extend(reply);
            }
        }
        String::from_utf8(out).unwrap()
    }

    fn cursor(&self) -> (u32, u32) {
        (self.screen.cx, self.screen.cy)
    }

    fn cell(&self, x: u32, y: u32) -> GridCell {
        self.screen.grid.view_get_cell(x, y)
    }

    /// A row's text. Padding cells show as a space.
    fn line(&self, y: u32) -> String {
        let g = &self.screen.grid;
        let mut out: Vec<u8> = Vec::new();
        for x in 0..g.line_length(y) {
            let c = g.view_get_cell(x, y);
            let n = c.data.size as usize;
            if n == 0 {
                out.push(b' ');
            } else {
                out.extend_from_slice(&c.data.data[..n]);
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    fn mode(&self) -> ModeFlag {
        self.screen.mode
    }

    /// What reached the sink, without the starts of synchronized
    /// updates.
    fn drawn(&self) -> Vec<&Rec> {
        self.sink
            .recs
            .iter()
            .filter(|r| !matches!(r, Rec::Sync { .. }))
            .collect()
    }
}

// ---- The free handler functions ----

fn input_cell() -> InputCell {
    InputCell {
        cell: GRID_DEFAULT_CELL,
        set: 0,
        g0set: 0,
        g1set: 0,
    }
}

#[test]
fn invalid_utf8_prints_the_replacement_character() {
    // Valid UTF-8 depends on the locale in unit tests (mbtowc), so
    // only the invalid case is tested here: a lone continuation
    // byte shows as U+FFFD before the next character.
    let mut s = screen(10, 2);
    let (mut st, mut sink) = (WriterState::new(), Recorder::default());
    let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
    let (mut ic, mut ud, mut started) = (input_cell(), cell(b"", 0).data, 0);
    assert!(top_bit_set(&mut ic, &mut ud, &mut started, 0x80, &mut w).is_none());
    print(&mut ic, &mut started, b'x', &mut w);
    w.collect_end();
    assert_eq!(started, 0);
    assert_eq!(&s.grid.view_get_cell(0, 0).data.data[..3], "\u{fffd}".as_bytes());
    assert_eq!(s.grid.view_get_cell(1, 0).data.data[0], b'x');
}

#[test]
fn line_drawing_set_marks_the_cell() {
    let mut s = screen(10, 2);
    let (mut st, mut sink) = (WriterState::new(), Recorder::default());
    let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
    let (mut ic, mut started) = (input_cell(), 0);
    ic.g1set = 1;
    assert_eq!(c0(&mut ic, &mut started, 0o16, &mut w), None); // SO
    print(&mut ic, &mut started, b'q', &mut w);
    c0(&mut ic, &mut started, 0o17, &mut w); // SI
    print(&mut ic, &mut started, b'q', &mut w);
    w.collect_end();
    let attr = |x| s.grid.view_get_cell(x, 0).attr;
    assert!(attr(0).intersects(GridAttr::GRID_ATTR_CHARSET));
    assert!(!attr(1).intersects(GridAttr::GRID_ATTR_CHARSET));
}

#[test]
fn bell_is_an_effect_and_controls_move() {
    let mut s = screen(20, 3);
    let (mut st, mut sink) = (WriterState::new(), Recorder::default());
    let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
    let (mut ic, mut started) = (input_cell(), 0);
    assert_eq!(c0(&mut ic, &mut started, 0o07, &mut w), Some(InputEffect::Bell));
    print(&mut ic, &mut started, b'a', &mut w);
    w.collect_end();
    c0(&mut ic, &mut started, 0o11, &mut w); // HT, no tab stops: last column
    assert_eq!(w.position().ocx, 19);
    c0(&mut ic, &mut started, 0o15, &mut w); // CR
    c0(&mut ic, &mut started, 0o12, &mut w); // LF
    assert_eq!((w.position().ocx, w.position().ocy), (0, 1));
}

#[test]
fn csi_moves_and_erases() {
    let mut s = screen(10, 4);
    let (mut st, mut sink) = (WriterState::new(), Recorder::default());
    let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
    let params = |list: &'static [i32]| {
        move |i: u32, min: i32, def: i32| list.get(i as usize).map_or(def, |&n| n.max(min))
    };
    csi(CsiSlice::Cup, params(&[3, 5]), 8, &mut w);
    assert_eq!((w.position().ocx, w.position().ocy), (4, 2));
    csi(CsiSlice::Cuu, params(&[]), 8, &mut w);
    csi(CsiSlice::Cuf, params(&[2]), 8, &mut w);
    assert_eq!((w.position().ocx, w.position().ocy), (6, 1));
    csi(CsiSlice::Hpa, params(&[1]), 8, &mut w);
    csi(CsiSlice::Vpa, params(&[4]), 8, &mut w);
    assert_eq!((w.position().ocx, w.position().ocy), (0, 3));
    // A parameter that is not a number does nothing.
    csi(CsiSlice::Cuu, params(&[-1]), 8, &mut w);
    csi(CsiSlice::Ed, params(&[2]), 8, &mut w);
    assert!(sink.recs.contains(&Rec::ClearScreen));
}

// ---- Bytes in, screen out ----


#[test]
fn plain_ascii_advances_cursor() {
    let mut p = Term::new(80, 24);
    p.feed(b"hello");
    assert_eq!(p.cursor(), (5, 0));
    assert_eq!(&p.line(0)[..5], "hello");
}

#[test]
fn cr_returns_to_column_zero() {
    let mut p = Term::new(80, 24);
    p.feed(b"abc\rX");
    assert_eq!(p.cursor(), (1, 0));
    // CR moves cursor to col 0; 'X' overwrites 'a'.
    assert_eq!(&p.line(0)[..3], "Xbc");
}

#[test]
fn lf_moves_to_next_row() {
    let mut p = Term::new(80, 24);
    p.feed(b"a\nb");
    // LF advances row but does not reset column (no CR).
    assert_eq!(p.cursor(), (2, 1));
    assert_eq!(&p.line(0)[..1], "a");
    assert_eq!(p.line(1).chars().nth(1), Some('b'));
}

#[test]
fn crlf_starts_new_line_at_col_zero() {
    let mut p = Term::new(80, 24);
    p.feed(b"a\r\nb");
    assert_eq!(p.cursor(), (1, 1));
    assert_eq!(&p.line(0)[..1], "a");
    assert_eq!(&p.line(1)[..1], "b");
}

#[test]
fn backspace_moves_left() {
    let mut p = Term::new(80, 24);
    p.feed(b"abc\x08X");
    assert_eq!(p.cursor(), (3, 0));
    // BS leaves the existing 'c' visible until overwritten by 'X'.
    assert_eq!(&p.line(0)[..3], "abX");
}

#[test]
fn tab_moves_to_next_stop() {
    let mut p = Term::new(80, 24);
    p.feed(b"a\tb");
    // Default tab stops are every 8 columns.
    assert_eq!(p.cursor(), (9, 0));
}

#[test]
fn a_tab_over_empty_cells_is_one_cell() {
    let mut p = Term::new(80, 24);
    p.feed(b"a\tb");
    let tab = p.cell(1, 0);
    assert!(tab.is_tab());
    assert_eq!((tab.data.width, tab.data.size), (7, 7));
    for x in 2..8 {
        assert!(p.cell(x, 0).flags.intersects(tmux_grid::GridFlag::PADDING), "column {x}");
    }
    assert_eq!(p.cell(8, 0).data.data[0], b'b');
    assert!(!p.cell(0, 0).is_tab());
}

#[test]
fn a_tab_over_text_moves_the_cursor() {
    let mut p = Term::new(80, 24);
    p.feed(b"abcdefghijkl\r\tX");
    assert_eq!(p.cursor(), (9, 0));
    assert_eq!(p.line(0), "abcdefghXjkl");
    assert!(!p.cell(0, 0).is_tab());
    // Over spaces of two kinds too.
    p.feed(b"\r\n\x1b[41m    \x1b[0m\r\tY");
    assert!(!p.cell(0, 1).is_tab());
    assert_eq!(p.cursor(), (9, 1));
    // And over a tab that is already there.
    p.feed(b"\r\n\tZ\r\tW");
    assert!(p.cell(0, 2).is_tab());
    assert_eq!(p.cell(8, 2).data.data[0], b'W');
}

#[test]
fn a_tab_takes_the_style_of_the_cells_it_covers() {
    let mut p = Term::new(80, 24);
    // Cleared with a red background, then a tab in bold: the cell is
    // red and not bold.
    p.feed(b"\x1b[41m\x1b[K\x1b[0;1m\t");
    let tab = p.cell(0, 0);
    assert!(tab.is_tab());
    assert_eq!(tab.bg, Colour::from_raw(1));
    assert!(tab.attr.is_empty());
    assert_eq!(p.cursor(), (8, 0));
}

#[test]
fn a_tab_too_wide_for_a_cell_moves_the_cursor() {
    let mut p = Term::new(80, 24);
    // No tab stops: the tab goes to the last column.
    p.feed(b"\x1b[3g\t");
    assert!(!p.cell(0, 0).is_tab());
    assert_eq!(p.cursor(), (79, 0));
    // A stop 21 columns away is the widest tab that is a cell here.
    p.feed(b"\r\n\x1b[22G\x1bH\r\t");
    assert!(p.cell(0, 1).is_tab());
    assert_eq!(p.cell(0, 1).data.width, 21);
    p.feed(b"\r\n\x1b[3g\x1b[23G\x1bH\r\t");
    assert!(!p.cell(0, 2).is_tab());
    assert_eq!(p.cursor(), (22, 2));
}

#[test]
fn text_over_a_tab_leaves_spaces() {
    let mut p = Term::new(80, 24);
    p.feed(b"\tZ\x1b[4GA");
    assert!(!p.cell(0, 0).is_tab());
    for x in [0, 1, 2, 4, 5, 6, 7] {
        let gc = p.cell(x, 0);
        assert!(!gc.flags.intersects(tmux_grid::GridFlag::PADDING), "column {x}");
        assert_eq!(gc.data.data[0], b' ', "column {x}");
    }
    assert_eq!(p.line(0), "   A    Z");
}

#[test]
fn a_tab_at_the_last_column_does_nothing() {
    let mut p = Term::new(20, 2);
    p.feed(b"\x1b[20G\t");
    assert_eq!(p.cursor(), (19, 0));
    // One before it, the tab is one column wide and still a tab.
    p.feed(b"\r\x1b[19G\t");
    assert_eq!(p.cursor(), (19, 0));
    assert!(p.cell(18, 0).is_tab());
    assert_eq!(p.cell(18, 0).data.width, 1);
}

// ---- CSI cursor movement ----

#[test]
fn cup_sets_absolute_position() {
    let mut p = Term::new(80, 24);
    // CSI 3;5 H -> 1-based row 3, col 5 -> 0-based (4, 2).
    p.feed(b"\x1b[3;5H");
    assert_eq!(p.cursor(), (4, 2));
}

#[test]
fn cup_no_args_homes_cursor() {
    let mut p = Term::new(80, 24);
    p.feed(b"abc\x1b[H");
    assert_eq!(p.cursor(), (0, 0));
}

#[test]
fn cuf_moves_right() {
    let mut p = Term::new(80, 24);
    p.feed(b"\x1b[10C");
    assert_eq!(p.cursor(), (10, 0));
}

#[test]
fn cub_moves_left() {
    let mut p = Term::new(80, 24);
    p.feed(b"\x1b[20C\x1b[5D");
    assert_eq!(p.cursor(), (15, 0));
}

#[test]
fn cuu_cud_move_vertically() {
    let mut p = Term::new(80, 24);
    p.feed(b"\x1b[10;1H\x1b[3A");
    assert_eq!(p.cursor(), (0, 6));
    p.feed(b"\x1b[5B");
    assert_eq!(p.cursor(), (0, 11));
}

#[test]
fn hpa_sets_column() {
    let mut p = Term::new(80, 24);
    p.feed(b"\x1b[5;5H\x1b[20G");
    assert_eq!(p.cursor(), (19, 4));
}

#[test]
fn vpa_sets_row() {
    let mut p = Term::new(80, 24);
    p.feed(b"\x1b[5;5H\x1b[10d");
    assert_eq!(p.cursor(), (4, 9));
}

// ---- CSI erase ----

#[test]
fn ed_2_clears_screen() {
    let mut p = Term::new(20, 5);
    p.feed(b"hello\nworld");
    p.feed(b"\x1b[2J");
    assert_eq!(p.line(0).trim_end(), "");
    assert_eq!(p.line(1).trim_end(), "");
}

#[test]
fn el_0_clears_to_eol() {
    let mut p = Term::new(20, 5);
    p.feed(b"hello world");
    p.feed(b"\x1b[6G\x1b[K");
    assert_eq!(p.line(0).trim_end(), "hello");
}

// ---- CSI insert and delete ----

#[test]
fn ich_inserts_blanks() {
    let mut p = Term::new(20, 5);
    p.feed(b"abc\x1b[1G\x1b[2@");
    // Two blanks inserted before "abc".
    assert_eq!(&p.line(0)[..5], "  abc");
}

#[test]
fn dch_deletes_chars() {
    let mut p = Term::new(20, 5);
    p.feed(b"abcdef\x1b[1G\x1b[2P");
    // Delete first two chars; "cdef" shifts left.
    assert_eq!(&p.line(0)[..4], "cdef");
}

// ---- SGR ----

#[test]
fn sgr_bold_sets_attribute() {
    let mut p = Term::new(20, 5);
    p.feed(b"\x1b[1mA");
    let c = p.cell(0, 0);
    assert!(c.attr.contains(GridAttr::GRID_ATTR_BRIGHT));
}

#[test]
fn sgr_basic_color_sets_fg() {
    let mut p = Term::new(20, 5);
    p.feed(b"\x1b[31mR");
    let c = p.cell(0, 0);
    // Basic 8 colors land as 0..=7 (with the BASIC flag bit when stored).
    assert_eq!(i32::from(c.fg.index()), 1, "expected red index 1, got fg=0x{:x}", c.fg.raw());
}

#[test]
fn sgr_reset_clears_attributes() {
    let mut p = Term::new(20, 5);
    p.feed(b"\x1b[1;31mA\x1b[0mB");
    let a = p.cell(0, 0);
    let b = p.cell(1, 0);
    assert!(a.attr.contains(GridAttr::GRID_ATTR_BRIGHT));
    assert!(!b.attr.contains(GridAttr::GRID_ATTR_BRIGHT));
}

#[test]
fn sgr_256_color() {
    let mut p = Term::new(20, 5);
    p.feed(b"\x1b[38;5;208mX");
    let c = p.cell(0, 0);
    // 256-color uses the 0x100000000 flag.
    assert!(c.fg.is_256());
    assert_eq!(i32::from(c.fg.index()), 208);
}

#[test]
fn sgr_rgb_color() {
    let mut p = Term::new(20, 5);
    p.feed(b"\x1b[38;2;100;150;200mX");
    let c = p.cell(0, 0);
    assert!(c.fg.is_rgb());
}

// ---- OSC ----
//
// Note: OSC 2 (set title) requires a window_pane with the
// `allow-set-title` option enabled. The parser is wp-gated for
// those paths, so they aren't testable through this harness.
// OSC sequences that don't need wp can still be exercised, mainly
// to confirm the parser stays in ground state after the dispatch
// and doesn't corrupt subsequent input.

#[test]
fn osc_st_returns_to_ground() {
    let mut p = Term::new(20, 5);
    // OSC 0 (set title) is a no-op without wp, but the parser must
    // still consume the entire sequence and accept text after.
    p.feed(b"\x1b]0;ignored\x1b\\");
    p.feed(b"hi");
    assert_eq!(p.cursor(), (2, 0));
    assert_eq!(&p.line(0)[..2], "hi");
}

#[test]
fn osc_bel_returns_to_ground() {
    let mut p = Term::new(20, 5);
    p.feed(b"\x1b]0;ignored\x07");
    p.feed(b"hi");
    assert_eq!(p.cursor(), (2, 0));
    assert_eq!(&p.line(0)[..2], "hi");
}

/// OSC 10 and 11 set the default colours in the palette, also
/// without a pane.
#[test]
fn osc_10_and_11_set_palette_without_pane() {
    let mut p = Term::new(20, 5);
    p.feed(b"]10;rgb:ff/00/00");
    p.feed(b"]11;rgb:00/00/ff");
    assert_eq!(p.host.fg, Some(Colour::rgb(0xff, 0, 0).raw()));
    assert_eq!(p.host.bg, Some(Colour::rgb(0, 0, 0xff).raw()));
    assert!(p.sink.recs.contains(&Rec::FullRedraw));
}

// ---- Save and restore cursor ----

#[test]
fn decsc_decrc_round_trip() {
    let mut p = Term::new(80, 24);
    p.feed(b"\x1b[5;7H\x1b7"); // move and DECSC
    p.feed(b"\x1b[1;1H"); // move away
    assert_eq!(p.cursor(), (0, 0));
    p.feed(b"\x1b8"); // DECRC
    assert_eq!(p.cursor(), (6, 4));
}

// ---- DECSET and DECRST modes ----

#[test]
fn decset_25_toggles_cursor_visibility() {
    let mut p = Term::new(20, 5);
    // Cursor mode starts on by default.
    assert!(p.mode().contains(ModeFlag::MODE_CURSOR));
    p.feed(b"\x1b[?25l");
    assert!(!p.mode().contains(ModeFlag::MODE_CURSOR));
    p.feed(b"\x1b[?25h");
    assert!(p.mode().contains(ModeFlag::MODE_CURSOR));
}

// ---- UTF-8 ----

#[test]
fn utf8_two_byte_char() {
    let mut p = Term::new(20, 5);
    p.feed("é".as_bytes());
    assert_eq!(p.cursor(), (1, 0));
    let c = p.cell(0, 0);
    assert_eq!(&c.data.data[..c.data.size as usize], "é".as_bytes());
}

#[test]
fn utf8_three_byte_char() {
    let mut p = Term::new(20, 5);
    p.feed("€".as_bytes());
    assert_eq!(p.cursor(), (1, 0));
    let c = p.cell(0, 0);
    assert_eq!(&c.data.data[..c.data.size as usize], "€".as_bytes());
}

#[test]
fn utf8_wide_char_advances_two_columns() {
    let mut p = Term::new(20, 5);
    // "中" is East Asian Wide.
    p.feed("中".as_bytes());
    assert_eq!(p.cursor(), (2, 0));
    let c = p.cell(0, 0);
    assert_eq!(c.data.width, 2);
}

#[test]
fn utf8_split_across_feeds() {
    // A multibyte char delivered in two feed() calls (simulating a
    // PTY byte split). The parser must accumulate bytes and emit one
    // cell once the codepoint is complete.
    let mut p = Term::new(20, 5);
    let bytes = "é".as_bytes(); // 0xC3 0xA9
    p.feed(&bytes[..1]);
    assert_eq!(p.cursor(), (0, 0)); // not yet emitted
    p.feed(&bytes[1..]);
    assert_eq!(p.cursor(), (1, 0));
    let c = p.cell(0, 0);
    assert_eq!(&c.data.data[..c.data.size as usize], "é".as_bytes());
}

// ---- Edge cases ----

#[test]
fn unknown_csi_intermediate_is_ignored() {
    let mut p = Term::new(20, 5);
    // Garbage CSI with private intermediates that don't dispatch.
    // Should leave the parser in ground state, cursor unchanged.
    p.feed(b"\x1b[?99;99x");
    p.feed(b"hello");
    assert_eq!(p.cursor(), (5, 0));
    assert_eq!(&p.line(0)[..5], "hello");
}

#[test]
fn partial_csi_then_complete() {
    let mut p = Term::new(20, 5);
    p.feed(b"\x1b[3");
    p.feed(b";5H");
    assert_eq!(p.cursor(), (4, 2));
}

/// Two regional indicators make one flag cell, a skin tone joins
/// the emoji before it, and a third indicator starts a
/// cell of its own (one column wide).
/// The decision needs the UTF-8 locale the parser sets up.
#[test]
fn flags_and_skin_tones_combine() {
    use tmux_utf8::combined::utf8_should_combine;
    let mut p = Term::new(20, 1);
    let ud = |s: &str| {
        let mut ud = Utf8Data::new([0u8; 0], 0, 0, 0);
        ud.data[..s.len()].copy_from_slice(s.as_bytes());
        ud.size = s.len() as u8;
        ud
    };
    assert!(utf8_should_combine(&ud("\u{1f1ec}"), &ud("\u{1f1e7}")));
    assert!(!utf8_should_combine(&ud("\u{1f1ec}\u{1f1e7}"), &ud("\u{1f1eb}")));
    assert!(utf8_should_combine(&ud("\u{1f3fb}"), &ud("\u{1f44d}")));
    assert!(!utf8_should_combine(&ud("\u{1f3fb}"), &ud("\u{1f600}")));

    p.feed("\u{1f1ec}\u{1f1e7}\u{1f1eb}|\u{1f44d}\u{1f3fb}|".as_bytes());
    assert_eq!(p.cell(0, 0).data.initialized_slice(), "\u{1f1ec}\u{1f1e7}".as_bytes());
    assert_eq!(p.cell(2, 0).data.initialized_slice(), "\u{1f1eb}".as_bytes());
    assert_eq!(p.cell(4, 0).data.initialized_slice(), "\u{1f44d}\u{1f3fb}".as_bytes());
    assert_eq!(p.cursor(), (7, 0));
}

// ---- The state table and the parameters ----

#[test]
fn every_state_has_a_transition_for_every_byte() {
    let states = [
        State::Ground,
        State::EscEnter,
        State::EscIntermediate,
        State::CsiEnter,
        State::CsiParameter,
        State::CsiIntermediate,
        State::CsiIgnore,
        State::DcsEnter,
        State::DcsParameter,
        State::DcsIntermediate,
        State::DcsHandler,
        State::DcsEscape,
        State::DcsIgnore,
        State::OscString,
        State::ApcString,
        State::RenameString,
        State::ConsumeSt,
    ];
    for state in states {
        for ch in 0..=255u8 {
            let found = state
                .transitions()
                .iter()
                .filter(|tr| ch >= tr.first && ch <= tr.last)
                .count();
            assert_eq!(found, 1, "{} byte {ch:#x}", state.name());
        }
    }
}

/// The state after `bytes` from the ground state.
fn state_after(bytes: &[u8]) -> &'static str {
    let mut p = Term::new(20, 5);
    p.feed(bytes);
    p.parser.state_name()
}

#[test]
fn sequences_move_through_the_states() {
    assert_eq!(state_after(b"abc"), "ground");
    assert_eq!(state_after(b"\x1b"), "esc_enter");
    assert_eq!(state_after(b"\x1b("), "esc_intermediate");
    assert_eq!(state_after(b"\x1b["), "csi_enter");
    assert_eq!(state_after(b"\x1b[1"), "csi_parameter");
    assert_eq!(state_after(b"\x1b[1 "), "csi_intermediate");
    assert_eq!(state_after(b"\x1b[1<"), "csi_ignore");
    assert_eq!(state_after(b"\x1b[1m"), "ground");
    assert_eq!(state_after(b"\x1b]"), "osc_string");
    assert_eq!(state_after(b"\x1bP"), "dcs_enter");
    assert_eq!(state_after(b"\x1bP1"), "dcs_parameter");
    assert_eq!(state_after(b"\x1bPq"), "dcs_handler");
    assert_eq!(state_after(b"\x1bPq\x1b"), "dcs_escape");
    assert_eq!(state_after(b"\x1bPq\x1b\\"), "ground");
    assert_eq!(state_after(b"\x1bP:"), "dcs_ignore");
    assert_eq!(state_after(b"\x1b_"), "apc_string");
    assert_eq!(state_after(b"\x1bk"), "rename_string");
    assert_eq!(state_after(b"\x1bX"), "consume_st");
    assert_eq!(state_after(b"\x1b^"), "consume_st");
    // CAN and SUB leave any sequence but a DCS string.
    assert_eq!(state_after(b"\x1b[1\x18"), "ground");
    assert_eq!(state_after(b"\x1b]2;x\x1a"), "ground");
    assert_eq!(state_after(b"\x1bPq\x18"), "dcs_handler");
}

/// The parser after the parameter bytes `params` were split.
fn split(params: &[u8]) -> (InputParser, bool) {
    let mut p = InputParser::new();
    p.param[..params.len()].copy_from_slice(params);
    p.param_len = params.len();
    let ok = p.split();
    (p, ok)
}

#[test]
fn parameters_are_split_at_semicolons() {
    let (p, ok) = split(b"");
    assert!(ok && p.params.is_empty());

    let (p, ok) = split(b"42");
    assert!(ok);
    assert_eq!(p.params, [Param::Number(42)]);

    let (p, ok) = split(b"1;;0;38:2::1:2:3;");
    assert!(ok);
    assert_eq!(
        p.params,
        [
            Param::Number(1),
            Param::Missing,
            Param::Number(0),
            Param::String(b"38:2::1:2:3".to_vec()),
            Param::Missing,
        ]
    );
}

#[test]
fn a_parameter_that_does_not_fit_fails_the_split() {
    assert!(split(b"2147483647").1);
    assert!(!split(b"2147483648").1);
    assert!(!split(b"1;99999999999").1);
}

#[test]
fn twenty_three_parameters_are_the_most() {
    let params = |n: usize| vec!["1"; n].join(";").into_bytes();
    assert!(split(&params(23)).1);
    assert!(!split(&params(24)).1);
}

#[test]
fn a_split_forgets_the_parameters_before() {
    let (mut p, _) = split(b"4:3;5");
    p.param[..1].copy_from_slice(b"7");
    p.param_len = 1;
    assert!(p.split());
    assert_eq!(p.params, [Param::Number(7)]);
}

#[test]
fn get_gives_the_default_the_minimum_or_minus_one() {
    let (p, _) = split(b"0;;5;4:3");
    assert_eq!(p.get(0, 1, 9), 1, "below the minimum");
    assert_eq!(p.get(0, 0, 9), 0);
    assert_eq!(p.get(1, 1, 9), 9, "missing");
    assert_eq!(p.get(2, 1, 9), 5);
    assert_eq!(p.get(3, 1, 9), -1, "text with colons");
    assert_eq!(p.get(4, 1, 9), 9, "out of range");
}

#[test]
fn too_many_intermediates_or_parameter_bytes_discard_the_sequence() {
    let mut p = Term::new(20, 5);
    p.feed(b"\x1b[    mA");
    assert!(!p.cell(0, 0).attr.intersects(GridAttr::GRID_ATTR_BRIGHT));
    let long = format!("\x1b[{}1mB", "0;".repeat(32));
    assert!(long.len() - 4 > 63);
    p.feed(long.as_bytes());
    assert!(!p.cell(1, 0).attr.intersects(GridAttr::GRID_ATTR_BRIGHT));
    // The next sequence is taken again.
    p.feed(b"\x1b[1mC");
    assert!(p.cell(2, 0).attr.intersects(GridAttr::GRID_ATTR_BRIGHT));
}

#[test]
fn pending_input_is_kept_until_the_ground_state() {
    let mut p = Term::new(20, 5);
    p.feed(b"ab\x1b]2;tit");
    assert_eq!(p.parser.pending(), b"\x1b]2;tit");
    p.feed(b"le\x07");
    assert_eq!(p.parser.pending(), b"");
}

#[test]
fn a_string_starts_the_timer_and_the_ground_state_stops_it() {
    let mut p = Term::new(20, 5);
    p.feed(b"abc");
    assert_eq!(p.parser.take_timer(), None);
    p.feed(b"\x1b]2;x");
    assert_eq!(p.parser.take_timer(), Some(true));
    p.feed(b"y");
    assert_eq!(p.parser.take_timer(), None);
    p.feed(b"\x07");
    assert_eq!(p.parser.take_timer(), Some(false));
    // The timer's reset goes back to ground with the default cell.
    p.feed(b"\x1b[31m\x1b_title");
    p.parser.reset();
    assert_eq!(p.parser.state_name(), "ground");
    assert_eq!(p.parser.take_timer(), Some(false));
    p.feed(b"x");
    assert_eq!(p.cell(0, 0).fg, Colour::DEFAULT);
}

#[test]
fn a_string_that_is_too_long_is_discarded() {
    let mut p = Term::pane(20, 5);
    let title = |len: usize| {
        let mut osc = b"\x1b]2;".to_vec();
        osc.extend(std::iter::repeat_n(b'x', len));
        osc.push(0x07);
        osc
    };
    assert_eq!(p.feed(&title(INPUT_BUF_DEFAULT_SIZE)), []);
    assert_eq!(p.screen.title.as_bytes(), b"");
    // The string ("2;" and the title) and C's NUL must fit in the
    // buffer.
    assert_eq!(p.feed(&title(INPUT_BUF_DEFAULT_SIZE - 2)), []);
    assert_eq!(p.feed(&title(INPUT_BUF_DEFAULT_SIZE - 3)).len(), 1);
    // The buffer doubles, so a limit between two powers of two counts
    // as the lower one.
    p.host.buffer_size = INPUT_BUF_DEFAULT_SIZE * 2 - 1;
    assert_eq!(p.feed(&title(INPUT_BUF_DEFAULT_SIZE)), []);
    p.host.buffer_size = INPUT_BUF_DEFAULT_SIZE * 2;
    assert_eq!(p.feed(&title(INPUT_BUF_DEFAULT_SIZE)).len(), 1);
    assert_eq!(p.feed(b"\x1b]2;ok\x07"), [InputEffect::TitleChanged(b"ok".to_vec())]);
}

// ---- Effects ----

#[test]
fn queries_are_answered() {
    let mut p = Term::pane(20, 5);
    let da = if cfg!(feature = "sixel") {
        "\x1b[?1;2;4c"
    } else {
        "\x1b[?1;2c"
    };
    assert_eq!(p.replies(b"\x1b[c"), da);
    assert_eq!(p.replies(b"\x1b[>c"), "\x1b[>84;0;0c");
    assert_eq!(p.replies(b"\x1b[5n"), "\x1b[0n");
    assert_eq!(p.replies(b"\x1b[3;7H\x1b[6n"), "\x1b[3;7R");
    assert_eq!(p.replies(b"\x1b[18t\x1b[19t"), "\x1b[8;5;20t\x1b[9;5;20t");
    assert_eq!(p.replies(b"\x1b[14t\x1b[16t"), "\x1b[4;80;160t\x1b[6;16;8t");
    assert!(p.replies(b"\x1b[>q").starts_with("\x1bP>|tmux "));
    // Parameters that mean something else get no answer.
    assert_eq!(p.replies(b"\x1b[1c\x1b[>1c\x1b[7n\x1b[>1q"), "");
}

#[test]
fn modes_are_reported() {
    let mut p = Term::new(20, 5);
    assert_eq!(p.replies(b"\x1b[?25$p\x1b[?7$p"), "\x1b[?25;1$y\x1b[?7;1$y");
    assert_eq!(
        p.replies(b"\x1b[?25;7l\x1b[?25$p\x1b[?7$p"),
        "\x1b[?25;2$y\x1b[?7;2$y"
    );
    assert_eq!(
        p.replies(b"\x1b[?3$p\x1b[?9999$p\x1b[?$p"),
        "\x1b[?3;4$y\x1b[?9999;0$y"
    );
    assert_eq!(
        p.replies(b"\x1b[4$p\x1b[4h\x1b[4$p\x1b[20$p\x1b[$p"),
        "\x1b[4;2$y\x1b[4;1$y\x1b[20;0$y"
    );
    // Blinking comes from the option until the program sets it.
    assert_eq!(p.replies(b"\x1b[?12$p"), "\x1b[?12;2$y");
    p.host.cursor_style = 5;
    assert_eq!(p.replies(b"\x1b[?12$p"), "\x1b[?12;1$y");
    assert_eq!(p.replies(b"\x1b[?12l\x1b[?12$p"), "\x1b[?12;2$y");
}

#[test]
fn the_cursor_style_is_reported() {
    let mut p = Term::new(20, 5);
    assert_eq!(p.replies(b"\x1bP$q q\x1b\\"), "\x1bP1$r q0 q\x1b\\");
    p.host.cursor_style = 3;
    assert_eq!(p.replies(b"\x1bP$q q\x1b\\"), "\x1bP1$r q3 q\x1b\\");
    assert_eq!(
        p.replies(b"\x1b[6 q\x1bP$q q\x1b\\"),
        "\x1bP1$r q6 q\x1b\\"
    );
    assert_eq!(
        p.replies(b"\x1b[?12h\x1bP$q q\x1b\\"),
        "\x1bP1$r q5 q\x1b\\"
    );
    // Other settings are not known.
    assert_eq!(p.replies(b"\x1bP$qm\x1b\\"), "\x1bP0$r\x1b\\");
    assert_eq!(p.replies(b"\x1bP$q\x1b\\"), "\x1bP0$r\x1b\\");
    // Without the intermediate it is no query.
    assert_eq!(p.replies(b"\x1bPq q\x1b\\"), "");
}

#[test]
fn the_default_cursor_style_gives_blinking_back_to_the_option() {
    let mut p = Term::new(20, 5);
    p.feed(b"\x1b[?12h");
    assert!(p.mode().intersects(ModeFlag::MODE_CURSOR_BLINKING_SET));
    p.feed(b"\x1b[0 q");
    assert!(!p.mode().intersects(ModeFlag::MODE_CURSOR_BLINKING_SET));
}

#[test]
fn pixel_sizes_are_not_reported_without_a_pane() {
    let mut p = Term::new(20, 5);
    assert_eq!(p.replies(b"\x1b[14t\x1b[15t\x1b[16t\x1b[18t"), "\x1b[8;5;20t");
}

#[test]
fn parsing_stops_at_an_effect_and_goes_on_after_it() {
    let mut p = Term::pane(20, 5);
    let mut w = ScreenWriter::new(&mut p.screen, &mut p.state, &mut p.sink);
    let bytes = b"ab\x07cd";
    let taken = p.parser.parse(&p.cfg, bytes, &mut w, &mut p.host);
    assert_eq!(taken, 3);
    assert_eq!(p.parser.take_effects(), [InputEffect::Bell]);
    let taken = p.parser.parse(&p.cfg, &bytes[3..], &mut w, &mut p.host);
    assert_eq!(taken, 2);
    assert_eq!(p.parser.take_effects(), []);
}

#[test]
fn a_bell_rings_only_for_a_pane() {
    assert_eq!(Term::pane(20, 5).feed(b"a\x07b"), [InputEffect::Bell]);
    assert_eq!(Term::new(20, 5).feed(b"a\x07b"), []);
}

#[test]
fn titles_are_set_when_allowed() {
    let mut p = Term::pane(20, 5);
    assert_eq!(
        p.feed(b"\x1b]0;one\x07\x1b]2;two\x1b\\"),
        [
            InputEffect::TitleChanged(b"one".to_vec()),
            InputEffect::TitleChanged(b"two".to_vec())
        ]
    );
    assert_eq!(p.screen.title.as_bytes(), b"two");
    // Not valid UTF-8: the title stays.
    assert_eq!(p.feed(b"\x1b]2;b\xffd\x07"), []);
    assert_eq!(p.screen.title.as_bytes(), b"two");

    // APC is a title too.
    assert_eq!(
        p.feed(b"\x1b_three\x1b\\"),
        [InputEffect::TitleChanged(b"three".to_vec())]
    );
    p.host.allow_set_title = false;
    assert_eq!(p.feed(b"\x1b]2;four\x07\x1b_five\x1b\\"), []);
    assert_eq!(p.screen.title.as_bytes(), b"three");

    // Without a pane there is no title.
    let mut p = Term::new(20, 5);
    assert_eq!(p.feed(b"\x1b]2;one\x07\x1b_two\x1b\\"), []);
    assert_eq!(p.screen.title.as_bytes(), b"");
}

#[test]
fn a_title_from_a_program_is_cleaned() {
    let mut p = Term::pane(40, 5);
    // The event has the title as the program sent it.
    assert_eq!(
        p.feed(b"\x1b]2;a\\b #(date)\x07"),
        [InputEffect::TitleChanged(b"a\\b #(date)".to_vec())]
    );
    assert_eq!(p.screen.title.as_bytes(), b"a\\\\b _(date)");
    assert_eq!(p.feed(b"\x1b]2;del\x7f\x07"), []);
}

#[test]
fn the_title_stack_keeps_ten_titles() {
    let mut p = Term::pane(20, 5);
    for i in 0..12 {
        p.feed(format!("\x1b]2;t{i}\x07\x1b[22;0t").as_bytes());
    }
    assert_eq!(p.screen.titles.len(), 10);
    for _ in 0..10 {
        p.feed(b"\x1b[23;0t");
    }
    // The two oldest titles were dropped.
    assert_eq!(p.screen.title.as_bytes(), b"t2");
    p.feed(b"\x1b[23;0t");
    assert_eq!(p.screen.title.as_bytes(), b"t2");
}

#[test]
fn the_title_stack_pushes_and_pops() {
    let mut p = Term::pane(20, 5);
    p.feed(b"\x1b]2;one\x07\x1b[22;0t\x1b]2;two\x07");
    assert_eq!(
        p.feed(b"\x1b[23;0t"),
        [InputEffect::TitleChanged(b"one".to_vec())]
    );
    // An empty stack leaves the title, the event still fires.
    assert_eq!(
        p.feed(b"\x1b[23;2t"),
        [InputEffect::TitleChanged(b"one".to_vec())]
    );
    // Icon titles (1) are not kept.
    assert_eq!(p.feed(b"\x1b[22;1t\x1b[23;1t"), []);
}

#[test]
fn a_rename_needs_the_option_and_valid_text() {
    let mut p = Term::pane(20, 5);
    assert_eq!(
        p.feed(b"\x1bkname\x1b\\"),
        [InputEffect::Rename(b"name".to_vec())]
    );
    assert_eq!(p.feed(b"\x1bk\x1b\\"), [InputEffect::Rename(Vec::new())]);
    assert_eq!(p.feed(b"\x1bkb\xffd\x1b\\"), []);
    p.host.allow_rename = false;
    assert_eq!(p.feed(b"\x1bkname\x1b\\"), []);
    assert_eq!(Term::new(20, 5).feed(b"\x1bkname\x1b\\"), []);
}

#[test]
fn a_path_is_stored_for_a_pane() {
    let mut p = Term::pane(20, 5);
    assert_eq!(p.feed(b"\x1b]7;file:///tmp/a b\x07"), [InputEffect::Redraw]);
    assert_eq!(
        p.screen.path.as_ref().unwrap().as_bytes(),
        b"file:///tmp/a b"
    );
    // Not valid UTF-8: the path stays.
    assert_eq!(p.feed(b"\x1b]7;/b\xffd\x07"), []);
    assert_eq!(
        p.screen.path.as_ref().unwrap().as_bytes(),
        b"file:///tmp/a b"
    );
    // Without a pane there is no path.
    let mut p = Term::new(20, 5);
    assert_eq!(p.feed(b"\x1b]7;/x\x07"), []);
    assert!(p.screen.path.is_none());
}

#[test]
fn the_palette_is_set_asked_for_and_reset() {
    let mut p = Term::pane(20, 5);
    assert_eq!(p.feed(b"\x1b]4;1;#102030;2;rgb:ff/00/00\x07"), []);
    assert_eq!(p.host.palette[&1], Colour::rgb(0x10, 0x20, 0x30).raw());
    assert_eq!(p.host.palette[&2], Colour::rgb(0xff, 0, 0).raw());
    assert_eq!(p.drawn(), [&Rec::FullRedraw]);

    assert_eq!(
        p.replies(b"\x1b]4;1;?\x07"),
        "\x1b]4;1;rgb:1010/2020/3030\x07"
    );
    assert_eq!(
        p.replies(b"\x1b]4;2;?\x1b\\"),
        "\x1b]4;2;rgb:ffff/0000/0000\x1b\\"
    );
    // Several in one sequence, with an entry above the first eight.
    assert_eq!(
        p.replies(b"\x1b]4;1;?;200;#010203;200;?;2;?\x07"),
        "\x1b]4;1;rgb:1010/2020/3030\x07\x1b]4;200;rgb:0101/0202/0303\x07\x1b]4;2;rgb:ffff/0000/0000\x07"
    );
    // An entry that is not set has no answer, and a bad index or colour
    // changes nothing.
    assert_eq!(p.replies(b"\x1b]4;3;?\x07"), "");
    p.feed(b"\x1b]4;256;#000000\x07\x1b]4;5;nonsense\x07\x1b]4;x;#000000\x07");
    assert_eq!(p.host.palette.len(), 3);

    p.feed(b"\x1b]104;1;200\x07");
    assert_eq!(p.host.palette.len(), 1);
    p.feed(b"\x1b]104\x07");
    assert!(p.host.palette.is_empty());
}

#[test]
fn a_full_reset_forgets_the_palette_and_the_cell() {
    let mut p = Term::pane(20, 5);
    p.feed(b"\x1b]4;1;#102030\x07\x1b[31;4m\x1b(0\x1b[2;3r\x1b[4habc");
    p.sink.recs.clear();
    p.feed(b"\x1bcx");
    assert!(p.host.palette.is_empty());
    assert!(p.sink.recs.contains(&Rec::FullRedraw));
    assert_eq!(p.line(0), "x");
    assert_eq!(p.cell(0, 0).fg, Colour::DEFAULT);
    assert!(!p.cell(0, 0).attr.intersects(GridAttr::GRID_ATTR_CHARSET));
    assert_eq!((p.screen.rupper, p.screen.rlower), (0, 4));
    assert!(!p.mode().intersects(ModeFlag::MODE_INSERT));
}

#[test]
fn default_colours_are_set_asked_for_and_reset() {
    let mut p = Term::pane(20, 5);
    p.feed(b"\x1b]10;#112233\x07\x1b]11;#445566\x07");
    assert_eq!(p.host.fg, Some(Colour::rgb(0x11, 0x22, 0x33).raw()));
    assert_eq!(p.host.bg, Some(Colour::rgb(0x44, 0x55, 0x66).raw()));
    assert_eq!(
        p.feed(b"\x1b]10;?\x07\x1b]11;?\x1b\\"),
        [
            InputEffect::DefaultColourQuery {
                fg: true,
                end: InputEnd::Bel
            },
            InputEffect::DefaultColourQuery {
                fg: false,
                end: InputEnd::St
            },
        ]
    );
    p.feed(b"\x1b]110\x07\x1b]111\x07");
    assert_eq!((p.host.fg, p.host.bg), (Some(8), Some(8)));
    // With an argument the reset is ignored, and so is a bad colour.
    p.feed(b"\x1b]10;#112233\x07\x1b]110;x\x07\x1b]10;nonsense\x07");
    assert_eq!(p.host.fg, Some(Colour::rgb(0x11, 0x22, 0x33).raw()));

    // Without a palette nothing is drawn again.
    let mut p = Term::new(20, 5);
    p.host.no_palette = true;
    p.feed(b"\x1b]10;#112233\x07\x1b]111\x07");
    assert!(p.drawn().is_empty());
    // Without a pane a query has no answer.
    assert_eq!(p.feed(b"\x1b]10;?\x07\x1b]12;?\x07"), []);
}

#[test]
fn the_cursor_colour_is_set_asked_for_and_reset() {
    let mut p = Term::pane(20, 5);
    p.screen.ccolour = -1;
    p.screen.default_ccolour = -1;
    assert_eq!(p.replies(b"\x1b]12;?\x07"), "");
    p.feed(b"\x1b]12;#102030\x07");
    assert_eq!(p.screen.ccolour, Colour::rgb(0x10, 0x20, 0x30).raw());
    assert_eq!(
        p.replies(b"\x1b]12;?\x1b\\"),
        "\x1b]12;rgb:1010/2020/3030\x1b\\"
    );
    p.feed(b"\x1b]112;x\x07");
    assert_ne!(p.screen.ccolour, -1);
    p.feed(b"\x1b]112\x07");
    assert_eq!(p.screen.ccolour, -1);
}

#[test]
fn a_colour_answer_scales_to_sixteen_bits_and_ends_as_asked() {
    assert_eq!(osc_colour_reply(10, 0, -1, InputEnd::Bel), None);
    assert_eq!(
        osc_colour_reply(11, 0, Colour::rgb(1, 0x80, 0xff).raw(), InputEnd::St).unwrap(),
        b"\x1b]11;rgb:0101/8080/ffff\x1b\\"
    );
    // A colour of the 256 colour palette is answered as RGB.
    assert_eq!(
        osc_colour_reply(4, 9, 196 | COLOUR_FLAG_256, InputEnd::Bel).unwrap(),
        b"\x1b]4;9;rgb:ffff/0000/0000\x07"
    );
}

#[test]
fn the_clipboard_is_set() {
    let mut p = Term::pane(20, 5);
    assert_eq!(
        p.feed(b"\x1b]52;c;aGVsbG8=\x07"),
        [InputEffect::SetClipboard {
            clip: b"c".to_vec(),
            data: b"hello".to_vec()
        }]
    );
    // Each known clipboard once, unknown ones dropped.
    assert_eq!(
        p.feed(b"\x1b]52;cxpc0;aGk=\x07"),
        [InputEffect::SetClipboard {
            clip: b"cp0".to_vec(),
            data: b"hi".to_vec()
        }]
    );
    // Nothing without data, with bad base64 (also when its padding is
    // missing) or with the option not on.
    assert_eq!(p.feed(b"\x1b]52;c;aGk\x07"), []);
    assert_eq!(p.feed(b"\x1b]52;c;\x07\x1b]52;c\x07\x1b]52;c;!!!!\x07"), []);
    p.host.set_clipboard = 1;
    assert_eq!(p.feed(b"\x1b]52;c;aGk=\x07"), []);
    // A popup's program sets the clipboard too.
    assert_eq!(Term::new(20, 5).feed(b"\x1b]52;c;aGk=\x07").len(), 1);
}

#[test]
fn a_hyperlink_marks_the_cells_until_it_ends() {
    let mut p = Term::new(20, 5);
    assert_eq!(
        p.feed(b"\x1b]8;id=a;http://x\x1b\\AB\x1b]8;;\x1b\\C"),
        [InputEffect::Hyperlink {
            uri: b"http://x".to_vec(),
            id: Some(b"a".to_vec())
        }]
    );
    assert_eq!(p.cell(0, 0).link, 7);
    assert_eq!(p.cell(1, 0).link, 7);
    assert_eq!(p.cell(2, 0).link, 0);
    // Other parameters are skipped, an empty id is none.
    assert_eq!(
        p.feed(b"\x1b]8;foo=bar:id=;u\x07"),
        [InputEffect::Hyperlink {
            uri: b"u".to_vec(),
            id: None
        }]
    );
    // SGR 0 keeps the link.
    p.feed(b"\x1b[0mD");
    assert_eq!(p.cell(3, 0).link, 7);
    // Two ids or no semicolon are ignored.
    assert_eq!(p.feed(b"\x1b]8;id=a:id=b;u\x07\x1b]8;id=a\x07"), []);
}

#[test]
fn shell_marks_flag_the_line_and_tell_the_pane() {
    let mut p = Term::pane(20, 6);
    let flags = |p: &mut Term, y: u32| p.screen.grid.get_line(y).flags & GridLineFlag::OSC133;
    assert_eq!(
        p.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n"),
        [InputEffect::Shell(ShellMark::Prompt)]
    );
    assert!(flags(&mut p, 0) == GridLineFlag::START_PROMPT | GridLineFlag::START_COMMAND);
    assert_eq!(
        p.feed(b"\x1b]133;C\x07out\r\n"),
        [InputEffect::Shell(ShellMark::CommandStarted)]
    );
    assert!(flags(&mut p, 1) == GridLineFlag::START_OUTPUT);
    assert_eq!(
        p.feed(b"\x1b]133;D;3\x07\r\n"),
        [InputEffect::Shell(ShellMark::CommandFinished(3))]
    );
    assert!(flags(&mut p, 2) == GridLineFlag::END_OUTPUT);
    // A continuation prompt, and a prompt of another kind.
    assert_eq!(p.feed(b"\x1b]133;P;k=s\x07\r\n\x1b]133;P;k=i\x07\r\n"), []);
    assert!(flags(&mut p, 3) == GridLineFlag::SECOND_PROMPT);
    assert!(flags(&mut p, 4) == GridLineFlag::START_PROMPT);
    assert_eq!(
        p.feed(b"\x1b]133;N\x07"),
        [InputEffect::Shell(ShellMark::Prompt)]
    );

    // Without a pane only the lines are flagged.
    let mut p = Term::new(20, 5);
    assert_eq!(p.feed(b"\x1b]133;A\x07$ \x1b]133;C\x07\x1b]133;D\x07"), []);
    assert!(flags(&mut p, 0).contains(GridLineFlag::START_PROMPT | GridLineFlag::END_OUTPUT));
}

#[test]
fn shell_marks_keep_their_columns_and_the_exit_status() {
    use tmux_grid::Osc133Data;
    let mut p = Term::pane(20, 6);
    let data = |p: &mut Term, y: u32| p.screen.grid.get_line(y).osc133;
    p.feed(b"ab\x1b]133;A\x07$ \x1b]133;B\x07ls\x1b]133;C\x07\r\nout\x1b]133;D;300\x07");
    assert_eq!(
        data(&mut p, 0),
        Osc133Data { prompt_col: 2, cmd_col: 4, out_start_col: 6, ..Osc133Data::default() }
    );
    assert_eq!(data(&mut p, 1), Osc133Data { out_end_col: 3, exit_status: 255, ..Osc133Data::default() });
    // A new prompt on the line starts its data again.
    p.feed(b"\x1b]133;N\x07");
    assert_eq!(data(&mut p, 1), Osc133Data { prompt_col: 3, ..Osc133Data::default() });
    // A prompt line cleared to be drawn again keeps its marks.
    p.feed(b"\r\x1b[2K");
    assert_eq!(data(&mut p, 1).prompt_col, 3);
    assert!(p.screen.grid.get_line(1).flags.contains(GridLineFlag::START_PROMPT));
}

#[test]
fn the_exit_status_of_a_command_is_read() {
    let status = |bytes: &[u8]| match Term::pane(20, 5).feed(bytes).as_slice() {
        [InputEffect::Shell(ShellMark::CommandFinished(status))] => *status,
        other => panic!("{other:?}"),
    };
    assert_eq!(status(b"\x1b]133;D\x07"), 0);
    assert_eq!(status(b"\x1b]133;D;\x07"), 0);
    assert_eq!(status(b"\x1b]133;D;7\x07"), 7);
    assert_eq!(status(b"\x1b]133;D;255;aid=1\x07"), 255);
    assert_eq!(status(b"\x1b]133;D;err=2\x07"), 0);
    assert_eq!(status(b"\x1b]133;D;256\x07"), 255);
    assert_eq!(status(b"\x1b]133;D;x\x07"), 255);
    assert_eq!(status(b"\x1b]133;D;;1\x07"), 0);
}

#[test]
fn passthrough_goes_to_the_terminals_when_allowed() {
    let mut p = Term::pane(20, 5);
    p.feed(b"\x1bPtmux;\x1b\x1b[31m\x1b\\");
    assert_eq!(
        p.drawn(),
        [&Rec::RawString {
            data: b"\x1b[31m".to_vec(),
            invisible: false
        }]
    );
    p.sink.recs.clear();
    p.host.allow_passthrough = 2;
    p.feed(b"\x1bPtmux;x\x1b\\");
    assert_eq!(
        p.drawn(),
        [&Rec::RawString {
            data: b"x".to_vec(),
            invisible: true
        }]
    );
    p.sink.recs.clear();
    // Not with the option off or another prefix.
    p.host.allow_passthrough = 0;
    p.feed(b"\x1bPtmux;x\x1b\\");
    p.host.allow_passthrough = 1;
    p.feed(b"\x1bPother;x\x1b\\");
    assert!(p.drawn().is_empty());
    // A screen without a pane (a popup) passes on too.
    let mut p = Term::new(20, 5);
    p.host.allow_passthrough = 1;
    p.feed(b"\x1bPtmux;x\x1b\\");
    assert_eq!(p.drawn().len(), 1);
}

#[cfg(feature = "sixel")]
#[test]
fn a_string_that_may_be_sixel_is_handed_on() {
    let mut p = Term::pane(20, 5);
    assert_eq!(
        p.feed(b"\x1b[44m\x1bPq#0;2;0;0;0#0~\x1b\\"),
        [InputEffect::Sixel {
            data: b"q#0;2;0;0;0#0~".to_vec(),
            p2: 0,
            bg: 4
        }]
    );
    assert_eq!(Term::new(20, 5).feed(b"\x1bPq#0~\x1b\\"), []);
}

#[cfg(feature = "sixel")]
#[test]
fn a_sixel_string_hands_on_its_second_parameter() {
    let mut p = Term::pane(20, 5);
    assert_eq!(
        p.feed(b"\x1bP0;1q#0~\x1b\\"),
        [InputEffect::Sixel { data: b"q#0~".to_vec(), p2: 1, bg: 8 }]
    );
}

#[test]
fn synchronized_output_starts_at_once_and_ends_with_the_dirty_rows() {
    let mut p = Term::pane(20, 5);
    assert_eq!(p.feed(b"\x1b[?2026h"), [InputEffect::SyncStart]);
    assert!(p.mode().intersects(ModeFlag::MODE_SYNC));
    p.sink.recs.clear();
    p.feed(b"held");
    assert!(p.drawn().is_empty(), "nothing is drawn in the mode");
    p.feed(b"\x1b[?2026l");
    assert!(!p.mode().intersects(ModeFlag::MODE_SYNC));
    assert!(
        p.sink.recs.iter().any(|r| matches!(r, Rec::RedrawLine { at: (0, 0), .. })),
        "{:?}",
        p.sink.recs
    );
    // Not without a pane.
    let mut p = Term::new(20, 5);
    assert_eq!(p.feed(b"\x1b[?2026h"), []);
    assert!(!p.mode().intersects(ModeFlag::MODE_SYNC));
}

#[test]
fn theme_requests_are_effects_for_a_pane() {
    let mut p = Term::pane(20, 5);
    assert_eq!(
        p.feed(b"\x1b[?2031h"),
        [InputEffect::Theme(ThemeRequest::Updates)]
    );
    assert!(p.mode().intersects(ModeFlag::MODE_THEME_UPDATES));
    assert_eq!(p.replies(b"\x1b[?2031$p"), "\x1b[?2031;1$y");
    assert_eq!(
        p.feed(b"\x1b[?996n"),
        [InputEffect::Theme(ThemeRequest::Report)]
    );
    assert_eq!(
        p.feed(b"\x1b[?2031l"),
        [InputEffect::Theme(ThemeRequest::NoUpdates)]
    );
    assert!(!p.mode().intersects(ModeFlag::MODE_THEME_UPDATES));
    assert_eq!(p.feed(b"\x1b[?997n\x1b[996n"), []);

    // Without a pane the mode is kept and nobody is told.
    let mut p = Term::new(20, 5);
    assert_eq!(p.feed(b"\x1b[?2031h\x1b[?996n"), []);
    assert!(p.mode().intersects(ModeFlag::MODE_THEME_UPDATES));
}

#[test]
fn the_progress_bar_is_set_with_its_state_and_percentage() {
    use crate::screen::ProgressBarState::{Error, Hidden, Indeterminate, Normal};
    let mut p = Term::pane(20, 5);
    let bar = |p: &Term| (p.screen.progress_bar.state, p.screen.progress_bar.progress);
    assert_eq!(p.feed(b"\x1b]9;4;1;50\x07"), [InputEffect::Redraw]);
    assert_eq!(bar(&p), (Normal, 50));
    // Without a percentage, and when busy, the percentage stays.
    p.feed(b"\x1b]9;4;2\x07");
    assert_eq!(bar(&p), (Error, 50));
    p.feed(b"\x1b]9;4;3;70\x07");
    assert_eq!(bar(&p), (Indeterminate, 50));
    p.feed(b"\x1b]9;4;0;0\x07");
    assert_eq!(bar(&p), (Hidden, 0));
    // What is not a progress bar changes nothing.
    assert_eq!(
        p.feed(b"\x1b]9;4\x07\x1b]9;4;5;1\x07\x1b]9;4;1;101\x07\x1b]9;4;1;5x\x07\x1b]9;1;1\x07"),
        []
    );
    assert_eq!(bar(&p), (Hidden, 0));
    // Without a pane the bar is kept and nothing is drawn again.
    let mut p = Term::new(20, 5);
    assert_eq!(p.feed(b"\x1b]9;4;1;5\x07"), []);
    assert_eq!(bar(&p), (Normal, 5));
}

// ---- Requests to the outside terminal ----

/// The request among the effects.
fn request_of(effects: &[InputEffect]) -> (u64, RequestKind, i32) {
    effects
        .iter()
        .find_map(|e| match e {
            InputEffect::Request { id, kind, idx } => Some((*id, *kind, *idx)),
            _ => None,
        })
        .expect("a request")
}

#[test]
fn a_palette_entry_that_is_not_set_is_asked_from_the_terminal() {
    let mut p = Term::pane(20, 5);
    let effects = p.feed(b"\x1b]4;5;?\x1b\\");
    let (id, kind, idx) = request_of(&effects);
    assert_eq!((kind, idx), (RequestKind::Palette, 5));
    assert!(p.parser.has_requests());

    // Answers after it wait for it, in order.
    assert_eq!(p.feed(b"\x1b[5n\x1b[6n"), []);
    assert_eq!(
        p.parser.answer_request(id),
        [
            Released::Answered {
                id,
                kind: RequestKind::Palette,
                idx: 5,
                end: InputEnd::St
            },
            Released::Reply(b"\x1b[0n".to_vec()),
            Released::Reply(b"\x1b[1;1R".to_vec()),
        ]
    );
    assert!(!p.parser.has_requests());
    // With nothing waiting an answer is sent at once again.
    assert_eq!(p.replies(b"\x1b[5n"), "\x1b[0n");
}

#[test]
fn a_request_without_a_pane_is_not_made() {
    let mut p = Term::new(20, 5);
    p.host.get_clipboard = 2;
    assert_eq!(p.feed(b"\x1b]4;5;?\x07\x1b]52;c;?\x07"), []);
    assert!(!p.parser.has_requests());
}

#[test]
fn an_answer_stops_at_the_next_request() {
    let mut p = Term::pane(20, 5);
    let first = request_of(&p.feed(b"\x1b]4;1;?\x07")).0;
    p.feed(b"\x1b[5n");
    let second = request_of(&p.feed(b"\x1b]4;2;?\x07")).0;
    p.feed(b"\x1b[6n");

    let released = p.parser.answer_request(first);
    assert_eq!(released.len(), 2);
    assert!(matches!(released[0], Released::Answered { idx: 1, .. }));
    assert_eq!(released[1], Released::Reply(b"\x1b[0n".to_vec()));
    assert!(p.parser.has_requests());

    let released = p.parser.answer_request(second);
    assert!(matches!(
        released[0],
        Released::Answered {
            idx: 2,
            end: InputEnd::Bel,
            ..
        }
    ));
    assert_eq!(released[1], Released::Reply(b"\x1b[1;1R".to_vec()));
    assert!(!p.parser.has_requests());
}

#[test]
fn an_answer_to_a_later_request_gives_up_the_earlier_ones() {
    let mut p = Term::pane(20, 5);
    let first = request_of(&p.feed(b"\x1b]4;1;?\x07")).0;
    p.feed(b"\x1b[5n");
    let second = request_of(&p.feed(b"\x1b]4;2;?\x07")).0;
    let released = p.parser.answer_request(second);
    assert_eq!(released[0], Released::Dropped { id: first });
    assert_eq!(released[1], Released::Reply(b"\x1b[0n".to_vec()));
    assert!(matches!(released[2], Released::Answered { idx: 2, .. }));
    // An answer for a request that is gone does nothing.
    assert_eq!(p.parser.answer_request(first), []);
}

#[test]
fn a_request_nobody_can_answer_is_taken_back() {
    let mut p = Term::pane(20, 5);
    // The answers of the same sequence that waited for it are sent.
    p.host.palette.insert(2, Colour::rgb(1, 2, 3).raw());
    let effects = p.feed(b"\x1b]4;1;?;2;?\x07");
    let id = request_of(&effects).0;
    assert_eq!(
        p.parser.cancel_request(id),
        [b"\x1b]4;2;rgb:0101/0202/0303\x07".to_vec()]
    );
    assert!(!p.parser.has_requests());

    // Not when something older still waits before it.
    let first = request_of(&p.feed(b"\x1b]4;1;?\x07")).0;
    let second = request_of(&p.feed(b"\x1b]4;3;?\x07")).0;
    p.feed(b"\x1b[5n");
    assert_eq!(p.parser.cancel_request(second), Vec::<Vec<u8>>::new());
    let released = p.parser.answer_request(first);
    assert_eq!(released.len(), 2);
    assert_eq!(released[1], Released::Reply(b"\x1b[0n".to_vec()));
}

#[test]
fn requests_are_given_up_after_half_a_second() {
    let mut p = Term::pane(20, 5);
    p.host.now = 1000;
    let id = request_of(&p.feed(b"\x1b]4;1;?\x07")).0;
    p.host.now = 1300;
    p.feed(b"\x1b[5n");

    assert_eq!(p.parser.expire_requests(1500), []);
    assert_eq!(
        p.parser.expire_requests(1501),
        [Released::Dropped { id }]
    );
    // The answer behind it waits for its own half second.
    assert!(p.parser.has_requests());
    assert_eq!(p.parser.expire_requests(1800), []);
    assert_eq!(
        p.parser.expire_requests(1801),
        [Released::Reply(b"\x1b[0n".to_vec())]
    );
    assert!(!p.parser.has_requests());
}

#[test]
fn a_request_whose_client_is_gone_is_removed() {
    let mut p = Term::pane(20, 5);
    let id = request_of(&p.feed(b"\x1b]4;1;?\x07")).0;
    p.feed(b"\x1b[5n");
    p.parser.remove_request(id);
    // What waited behind it stays until it is too old.
    assert!(p.parser.has_requests());
    p.parser.clear_requests();
    assert!(!p.parser.has_requests());
}

#[test]
fn the_clipboard_is_asked_for_as_the_option_says() {
    let mut p = Term::pane(20, 5);
    p.host.get_clipboard = 0;
    assert_eq!(p.feed(b"\x1b]52;c;?\x07"), []);
    p.host.get_clipboard = 1;
    assert_eq!(
        p.feed(b"\x1b]52;pc;?\x07"),
        [InputEffect::ClipboardQuery {
            end: InputEnd::Bel,
            clip: b'p'
        }]
    );
    assert_eq!(
        p.feed(b"\x1b]52;;?\x1b\\"),
        [InputEffect::ClipboardQuery {
            end: InputEnd::St,
            clip: 0
        }]
    );
    for state in [2, 3] {
        p.host.get_clipboard = state;
        let effects = p.feed(b"\x1b]52;c;?\x1b\\");
        let (id, kind, _) = request_of(&effects);
        assert_eq!(kind, RequestKind::Clipboard);
        assert!(matches!(
            p.parser.answer_request(id)[0],
            Released::Answered {
                kind: RequestKind::Clipboard,
                end: InputEnd::St,
                ..
            }
        ));
    }
}

// ---- Handlers the old tests did not reach ----

#[test]
fn modes_are_set_and_reset() {
    let mut p = Term::new(20, 5);
    p.feed(b"\x1b[4h\x1b[?1;6;1000;1006;1004;2004h\x1b=\x1b[?7;25l\x1b[34l");
    let on = ModeFlag::MODE_INSERT
        | ModeFlag::MODE_KCURSOR
        | ModeFlag::MODE_ORIGIN
        | ModeFlag::MODE_MOUSE_STANDARD
        | ModeFlag::MODE_MOUSE_SGR
        | ModeFlag::MODE_FOCUSON
        | ModeFlag::MODE_BRACKETPASTE
        | ModeFlag::MODE_KKEYPAD
        | ModeFlag::MODE_CURSOR_VERY_VISIBLE;
    assert!(p.mode().contains(on), "{:#x}", p.mode().bits());
    assert!(!p.mode().intersects(ModeFlag::MODE_WRAP | ModeFlag::MODE_CURSOR));

    p.feed(b"\x1b[4l\x1b[?1;6;1000;1006;1004;2004l\x1b>\x1b[?7;25h\x1b[34h");
    assert!(!p.mode().intersects(on), "{:#x}", p.mode().bits());
    assert!(p.mode().contains(ModeFlag::MODE_WRAP | ModeFlag::MODE_CURSOR));
}

#[test]
fn mouse_modes_replace_each_other() {
    let mut p = Term::new(20, 5);
    p.feed(b"\x1b[?1000h\x1b[?1002h");
    assert!(p.mode().intersects(ModeFlag::MODE_MOUSE_BUTTON));
    assert!(!p.mode().intersects(ModeFlag::MODE_MOUSE_STANDARD));
    p.feed(b"\x1b[?1003h\x1b[?1001l");
    assert!(!p.mode().intersects(crate::screen::ALL_MOUSE_MODES));
}

#[test]
fn extended_keys_follow_the_option() {
    let keys = |ek: i32, bytes: &[u8]| {
        let mut p = Term::new(20, 5);
        p.host.extended_keys = ek;
        p.feed(bytes);
        (
            p.mode().intersects(ModeFlag::MODE_KEYS_EXTENDED),
            p.mode().intersects(ModeFlag::MODE_KEYS_EXTENDED_2),
        )
    };
    assert_eq!(keys(1, b"\x1b[>4;1m"), (true, false));
    assert_eq!(keys(1, b"\x1b[>4;2m"), (false, true));
    assert_eq!(keys(1, b"\x1b[>4;2m\x1b[>4n"), (false, false));
    assert_eq!(keys(1, b"\x1b[>4;2m\x1b[>4;0m"), (false, false));
    assert_eq!(keys(0, b"\x1b[>4;2m"), (false, false));
    assert_eq!(keys(2, b"\x1b[>4;0m"), (true, false));
    assert_eq!(keys(2, b"\x1b[>4;2m\x1b[>4n"), (true, false));
}

#[test]
fn the_cursor_style_sets_shape_and_blinking() {
    use crate::screen::ScreenCursorStyle;
    let mut p = Term::new(20, 5);
    p.feed(b"\x1b[3 q");
    assert_eq!(p.screen.cstyle, ScreenCursorStyle::Underline);
    assert!(p.mode().intersects(ModeFlag::MODE_CURSOR_BLINKING));
    p.feed(b"\x1b[6 q");
    assert_eq!(p.screen.cstyle, ScreenCursorStyle::Bar);
    assert!(!p.mode().intersects(ModeFlag::MODE_CURSOR_BLINKING));
    p.feed(b"\x1b[0 q");
    assert_eq!(p.screen.cstyle, ScreenCursorStyle::Default);
}

#[test]
fn tab_stops_are_set_cleared_and_walked_back() {
    let mut p = Term::new(40, 5);
    p.feed(b"\x1b[3g\x1b[5G\x1bH\x1b[12G\x1bH\r\t");
    assert_eq!(p.cursor().0, 4);
    p.feed(b"\t");
    assert_eq!(p.cursor().0, 11);
    p.feed(b"\t");
    assert_eq!(p.cursor().0, 39, "no stop left: the last column");
    p.feed(b"\x1b[Z");
    assert_eq!(p.cursor().0, 11);
    p.feed(b"\x1b[5Z");
    assert_eq!(p.cursor().0, 0);
    p.feed(b"\x1b[5G\x1b[g\r\t");
    assert_eq!(p.cursor().0, 11);
}

#[test]
fn repeat_prints_the_last_character_again() {
    let mut p = Term::new(10, 3);
    p.feed(b"x\x1b[3b");
    assert_eq!(p.line(0), "xxxx");
    // Not after anything but a printed character.
    p.feed(b"\r\ny\x1b[C\x1b[2b");
    assert_eq!(p.line(1), "y");
    // No further than the end of the line.
    p.feed(b"\r\nz\x1b[100b");
    assert_eq!(p.line(2), "zzzzzzzzzz");
}

#[test]
fn repeat_uses_the_character_set_that_is_shifted_in() {
    let mut p = Term::new(10, 3);
    p.feed(b"\x1b(0q\x1b[b\x1b(B\x1b[b");
    let charset = |x| p.cell(x, 0).attr.intersects(GridAttr::GRID_ATTR_CHARSET);
    assert_eq!([charset(0), charset(1), charset(2)], [true, true, false]);
}

#[test]
fn the_scroll_region_and_scrolling() {
    let mut p = Term::new(10, 5);
    p.feed(b"1\r\n2\r\n3\r\n4\r\n5\x1b[2;4r");
    assert_eq!((p.screen.rupper, p.screen.rlower), (1, 3));
    p.feed(b"\x1b[S");
    assert_eq!(
        (0..5).map(|y| p.line(y)).collect::<Vec<_>>(),
        ["1", "3", "4", "", "5"]
    );
    p.feed(b"\x1b[2T");
    assert_eq!(
        (0..5).map(|y| p.line(y)).collect::<Vec<_>>(),
        ["1", "", "", "3", "5"]
    );
    p.feed(b"\x1b[2;1H\x1bM\x1b[4;1H\x1bD\x1bEx");
    assert_eq!(p.cursor(), (1, 3));
    // A region that is upside down is not taken.
    p.feed(b"\x1b[4;2r");
    assert_eq!((p.screen.rupper, p.screen.rlower), (1, 3));
}

#[test]
fn line_drawing_sets_and_shifts() {
    let mut p = Term::new(20, 5);
    p.feed(b"\x1b(0q\x1b(Bq\x1b)0\x0eq\x0fq");
    let charset = |x| p.cell(x, 0).attr.intersects(GridAttr::GRID_ATTR_CHARSET);
    assert_eq!([charset(0), charset(1), charset(2), charset(3)], [true, false, true, false]);
}

#[test]
fn sgr_forms_with_colons_and_their_broken_ones() {
    let mut p = Term::new(40, 5);
    p.feed(b"\x1b[4:3mA\x1b[4:0mB\x1b[38:2::10:20:30mC\x1b[48:2:1:2:3mD\x1b[38:5:99mE\x1b[58:5:3mF");
    assert!(p.cell(0, 0).attr.intersects(GridAttr::GRID_ATTR_UNDERSCORE_3));
    assert!(!p.cell(1, 0).attr.intersects(GRID_ATTR_ALL_UNDERSCORE));
    assert_eq!(p.cell(2, 0).fg, Colour::rgb(10, 20, 30));
    assert_eq!(p.cell(3, 0).bg, Colour::rgb(1, 2, 3));
    assert_eq!(p.cell(4, 0).fg, Colour::palette(99));
    assert_eq!(p.cell(5, 0).us, Colour::palette(3));

    p.feed(b"\x1b[m\x1b[4:mG\x1b[38:2mH\x1b[38:2:1:2mI\x1b[38:5mJ\x1b[4:1:1mK\x1b[38:2:1:2:3:4:5:6:7mL");
    for x in 6..12 {
        let c = p.cell(x, 0);
        assert_eq!((c.fg, c.attr), (Colour::DEFAULT, GridAttr::empty()), "column {x}");
    }
    // A colour that is out of range gives the default for 256 colours
    // and changes nothing for RGB.
    p.feed(b"\x1b[31m\x1b[38;5;999mM\x1b[31m\x1b[38;2;300;1;1mN");
    assert_eq!(p.cell(12, 0).fg, Colour::DEFAULT);
    assert_eq!(p.cell(13, 0).fg, Colour::from_raw(1));
}

#[test]
fn the_alternate_screen_is_switched_through_the_sink() {
    let mut p = Term::new(20, 5);
    p.feed(b"\x1b[?1049h");
    assert!(p.sink.recs.contains(&Rec::Alternate { on: true }), "{:?}", p.sink.recs);
    p.feed(b"\x1b[?1049l");
    assert!(p.sink.recs.contains(&Rec::Alternate { on: false }));
}

// ---- Arbitrary input ----

/// A small generator of numbers that repeats for a seed (xorshift).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Bytes a program might send: text, any byte, and often the start of
/// a sequence followed by its usual bytes.
fn random_input(rng: &mut Random, len: usize) -> Vec<u8> {
    const STARTS: &[&[u8]] = &[
        b"\x1b[", b"\x1b]", b"\x1bP", b"\x1b_", b"\x1bk", b"\x1b", b"\x1b[?", b"\x1b[>", b"\x1b(",
        b"\x1b]52;c;", b"\x1b]4;", b"\x1b]8;", b"\x1b[38;", b"\x1b[4:", b"\x1bPtmux;", b"\x1bPq",
    ];
    const ENDS: &[u8] = b"\x07\x18\x1a\x1b\\mhlHJKrtnqcbgABCDLMPSTXZ@`dfsu78=>DEHMc";
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        match rng.below(10) {
            0..=2 => out.push(0x20 + rng.below(0x5f) as u8),
            3 => out.push(rng.below(256) as u8),
            4 => out.extend_from_slice(STARTS[rng.below(STARTS.len() as u64) as usize]),
            5 | 6 => {
                // A parameter.
                let n = [0, 1, 2, 4, 5, 6, 7, 12, 22, 23, 25, 38, 47, 48, 52, 104, 1049, 2026, 99999]
                    [rng.below(19) as usize];
                out.extend_from_slice(n.to_string().as_bytes());
                out.push(b";:?"[rng.below(3).min(rng.below(3)) as usize]);
            }
            7 => out.push(ENDS[rng.below(ENDS.len() as u64) as usize]),
            8 => out.push(rng.below(0x20) as u8),
            _ => out.extend_from_slice("\u{e9}\u{4e2d}\u{1f600}\u{301}".as_bytes()),
        }
    }
    out
}

/// Whatever a program writes, the parser neither panics nor leaves the
/// cursor or the region outside the screen. `INPUT_PARSER_SEEDS` runs more
/// inputs than the 300 of a normal run.
#[test]
fn arbitrary_input_keeps_the_screen_in_order() {
    let seeds = std::env::var("INPUT_PARSER_SEEDS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(300u64);
    for seed in 1..=seeds {
        let mut rng = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let (sx, sy) = (1 + rng.below(40) as u32, 1 + rng.below(12) as u32);
        let mut p = if seed % 2 == 0 {
            Term::pane(sx, sy)
        } else {
            Term::new(sx, sy)
        };
        // Images and the alternate screen need the real sink.
        p.host.allow_passthrough = (seed % 3) as i32;
        let input = random_input(&mut rng, 400);
        // In pieces, as a pane's output arrives.
        for piece in input.chunks(1 + rng.below(64) as usize) {
            p.feed(piece);
            let s = &p.screen;
            assert!(s.cx <= sx && s.cy < sy, "seed {seed}: cursor {},{}", s.cx, s.cy);
            assert!(
                s.rupper <= s.rlower && s.rlower < sy,
                "seed {seed}: region {} to {}",
                s.rupper,
                s.rlower
            );
        }
    }
}
