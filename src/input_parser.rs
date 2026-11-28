//! The input parser's handlers for proof D's slice, as safe code: printed
//! characters (ASCII and UTF-8), the C0 controls, and the CSI cursor
//! moves and erases. They drive a [`ScreenWriter`] directly and return
//! what they cannot do as an [`InputEffect`], which the caller carries
//! out at once (so nothing reorders). input.rs keeps the state table, the
//! parameters and the other handlers, and calls these with the fields
//! they use and a writer for the call.
//!
//! This is the start of `input_ctx` as a safe object (`InputParser` in the
//! output path design in PLAN.md): the handlers take the parser state
//! they need and the writer, never the pane.

#![forbid(unsafe_code)]

use tmux_utf8::{Utf8Data, Utf8State};

use crate::screen_writer::{ScreenWriter, WriterSink};
use crate::{GridAttr, GridCell, mode_flag};

/// The cell the parser writes with and the character sets
/// (`input_cell` in input.c).
#[derive(Copy, Clone)]
pub struct InputCell {
    /// Style and character of the next cell.
    pub cell: GridCell,
    /// Which set is shifted in: 0 for G0, 1 for G1.
    pub set: i32,
    /// 1 when G0 is the line drawing set.
    pub g0set: i32,
    /// 1 when G1 is the line drawing set.
    pub g1set: i32,
}

/// What a handler cannot do itself.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum InputEffect {
    /// BEL: the pane-bell event and the window's bell alert.
    Bell,
}

/// The CSI sequences of the slice.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CsiSlice {
    /// Cursor back (left).
    Cub,
    /// Cursor down.
    Cud,
    /// Cursor forward (right).
    Cuf,
    /// Cursor position.
    Cup,
    /// Cursor up.
    Cuu,
    /// Cursor to the start of a following line.
    Cnl,
    /// Cursor to the start of a previous line.
    Cpl,
    /// Erase in display.
    Ed,
    /// Erase in line.
    El,
    /// Cursor to a column.
    Hpa,
    /// Cursor to a row.
    Vpa,
}

/// The parser state the slice's handlers keep: the cell and character
/// sets, the UTF-8 character being decoded, and the last character
/// printed (for REP). `input_ctx` holds one, the rest of its state follows
/// in F6c.
#[derive(Copy, Clone)]
pub struct InputParser {
    /// The cell the parser writes with.
    pub cell: InputCell,
    /// The UTF-8 character being decoded.
    pub utf8data: Utf8Data,
    /// Whether a UTF-8 character is being decoded (1) or not (0).
    pub utf8started: i32,
    /// The last character printed.
    pub last: Utf8Data,
}

impl InputParser {
    /// Prints a run of ASCII ([`print_run`]) and keeps the last
    /// character.
    #[inline]
    pub fn print_run<S: WriterSink>(&mut self, run: &[u8], w: &mut ScreenWriter<'_, S>) {
        self.last = print_run(&mut self.cell, &mut self.utf8started, run, w);
    }

    /// A byte with the top bit set ([`top_bit_set`]). Returns whether a
    /// character was printed, which is then the last one.
    pub fn top_bit_set<S: WriterSink>(&mut self, ch: u8, w: &mut ScreenWriter<'_, S>) -> bool {
        match top_bit_set(&mut self.cell, &mut self.utf8data, &mut self.utf8started, ch, w) {
            Some(last) => {
                self.last = last;
                true
            }
            None => false,
        }
    }

    /// A C0 control character ([`c0`]).
    pub fn c0<S: WriterSink>(&mut self, ch: u8, w: &mut ScreenWriter<'_, S>) -> Option<InputEffect> {
        c0(&mut self.cell, &mut self.utf8started, ch, w)
    }

    /// A CSI sequence of the slice ([`csi`]), erasing with the cell's
    /// background.
    pub fn csi<S: WriterSink>(
        &self,
        kind: CsiSlice,
        param: impl Fn(u32, i32, i32) -> i32,
        w: &mut ScreenWriter<'_, S>,
    ) {
        csi(kind, param, self.cell.cell.bg as u32, w);
    }
}

/// Ends an unfinished UTF-8 character. Like most terminals and tmux 3.8,
/// the bytes show as U+FFFD instead of being dropped.
#[inline]
pub fn stop_utf8<S: WriterSink>(cell: &mut InputCell, started: &mut i32, w: &mut ScreenWriter<'_, S>) {
    if *started != 0 {
        cell.cell.data = Utf8Data::new(*b"\xef\xbf\xbd", 3, 3, 1);
        let gc = cell.cell;
        w.collect_add(&gc);
    }
    *started = 0;
}

/// Prints an ASCII character in the current character set. Returns the
/// character for REP.
#[inline]
pub fn print<S: WriterSink>(
    cell: &mut InputCell,
    started: &mut i32,
    ch: u8,
    w: &mut ScreenWriter<'_, S>,
) -> Utf8Data {
    stop_utf8(cell, started, w); // can't be valid UTF-8

    let set = if cell.set == 0 { cell.g0set } else { cell.g1set };
    if set == 1 {
        cell.cell.attr |= GridAttr::GRID_ATTR_CHARSET;
    } else {
        cell.cell.attr &= !GridAttr::GRID_ATTR_CHARSET;
    }

    cell.cell.data = Utf8Data::single(ch);
    let gc = cell.cell;
    w.collect_add(&gc);
    let last = cell.cell.data;

    cell.cell.attr &= !GridAttr::GRID_ATTR_CHARSET;
    last
}

/// Prints a run of ASCII characters, each as [`print`] does. Returns the
/// last one for REP. The run must not be empty.
pub fn print_run<S: WriterSink>(
    cell: &mut InputCell,
    started: &mut i32,
    run: &[u8],
    w: &mut ScreenWriter<'_, S>,
) -> Utf8Data {
    debug_assert!(!run.is_empty());
    let mut last = cell.cell.data;
    for &ch in run {
        last = print(cell, started, ch, w);
    }
    last
}

/// A byte with the top bit set: starts or continues a UTF-8 character,
/// and prints it when complete. Returns the character when printed.
pub fn top_bit_set<S: WriterSink>(
    cell: &mut InputCell,
    ud: &mut Utf8Data,
    started: &mut i32,
    ch: u8,
    w: &mut ScreenWriter<'_, S>,
) -> Option<Utf8Data> {
    if *started == 0 {
        *started = 1;
        if ud.open(ch) != Utf8State::More {
            stop_utf8(cell, started, w);
        }
        return None;
    }

    match ud.append(ch) {
        Utf8State::More => return None,
        Utf8State::Error => {
            stop_utf8(cell, started, w);
            return None;
        }
        Utf8State::Done => (),
    }
    *started = 0;

    cell.cell.data = *ud;
    let gc = cell.cell;
    w.collect_add(&gc);
    Some(cell.cell.data)
}

/// A C0 control character.
pub fn c0<S: WriterSink>(
    cell: &mut InputCell,
    started: &mut i32,
    ch: u8,
    w: &mut ScreenWriter<'_, S>,
) -> Option<InputEffect> {
    stop_utf8(cell, started, w); // can't be valid UTF-8

    log_debug!("input_c0_dispatch: '{}'", ch as char);

    match ch {
        0o00 => {}                                  // NUL
        0o07 => return Some(InputEffect::Bell),     // BEL
        0o10 => w.backspace(),                      // BS
        0o11 => w.tab(),                            // HT
        0o12..=0o14 => {
            // LF, VT, FF
            w.linefeed(false, cell.cell.bg as u32);
            if w.mode(mode_flag::MODE_CRLF) {
                w.carriage_return();
            }
        }
        0o15 => w.carriage_return(), // CR
        0o16 => cell.set = 1,        // SO
        0o17 => cell.set = 0,        // SI
        _ => log_debug!("input_c0_dispatch: unknown '{ch}'"),
    }
    None
}

/// A CSI sequence of the slice. `param(index, min, default)` is
/// `input_get`: the parameter clamped to `min`, the default when missing,
/// -1 when it is not a number.
pub fn csi<S: WriterSink>(
    kind: CsiSlice,
    param: impl Fn(u32, i32, i32) -> i32,
    bg: u32,
    w: &mut ScreenWriter<'_, S>,
) {
    let n = |default| param(0, 1, default);
    match kind {
        CsiSlice::Cub | CsiSlice::Cud | CsiSlice::Cuf | CsiSlice::Cuu => {
            let n = n(1);
            if n == -1 {
                return;
            }
            let n = n as u32;
            match kind {
                CsiSlice::Cub => w.cursor_left(n),
                CsiSlice::Cud => w.cursor_down(n),
                CsiSlice::Cuf => w.cursor_right(n),
                _ => w.cursor_up(n),
            }
        }
        CsiSlice::Cnl | CsiSlice::Cpl => {
            let n = n(1);
            if n != -1 {
                w.carriage_return();
                if kind == CsiSlice::Cnl {
                    w.cursor_down(n as u32);
                } else {
                    w.cursor_up(n as u32);
                }
            }
        }
        CsiSlice::Cup => {
            let (n, m) = (param(0, 1, 1), param(1, 1, 1));
            if n != -1 && m != -1 {
                w.cursor_move(Some((m - 1) as u32), Some((n - 1) as u32), true);
            }
        }
        CsiSlice::Hpa => {
            let n = n(1);
            if n != -1 {
                w.cursor_move(Some((n - 1) as u32), None, true);
            }
        }
        CsiSlice::Vpa => {
            let n = n(1);
            if n != -1 {
                w.cursor_move(None, Some((n - 1) as u32), true);
            }
        }
        CsiSlice::Ed => match param(0, 0, 0) {
            -1 => (),
            0 => w.clear_end_of_screen(bg),
            1 => w.clear_start_of_screen(bg),
            2 => w.clear_screen(bg),
            3 => {
                if param(1, 0, 0) == 0 {
                    // Linux console extension to clear history (for
                    // example before locking the screen).
                    w.clear_history();
                }
            }
            n => log_debug!("input_csi_dispatch: unknown ED {n}"),
        },
        CsiSlice::El => match param(0, 0, 0) {
            -1 => (),
            0 => w.clear_end_of_line(bg),
            1 => w.clear_start_of_line(bg),
            2 => w.clear_line(bg),
            n => log_debug!("input_csi_dispatch: unknown EL {n}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GRID_DEFAULT_CELL;
    use crate::screen_writer::testing::{Rec, Recorder, cell, screen};
    use crate::screen_writer::{ScreenWriter, WriterState};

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
}
