//! The output side of a terminal (tty.c): what tmux believes about
//! the terminal and the code that changes it by writing.
//!
//! [`TtyState`] is the terminal as tmux believes it to be: its size,
//! where the cursor is, which style and modes are on, the scroll
//! region and the margins. Everything written to the terminal keeps it
//! up to date, so that the next write can send only what differs.

#![forbid(unsafe_code)]

use tmux_grid::GridCell;

use crate::{mode_flag, screen_cursor_style};

/// What tmux believes about a terminal. A value of `u32::MAX` for a
/// position means that tmux does not know it and will set it outright.
///
/// A tty is set up from zeroed memory, so every field must be valid
/// when all its bytes are zero.
#[derive(Clone, Copy)]
pub struct TtyState {
    /// The width in columns.
    pub sx: u32,
    /// The height in rows.
    pub sy: u32,

    /// The cursor's column. Equal to `sx` after a character was written
    /// in the last column and the terminal waits to wrap.
    pub cx: u32,
    /// The cursor's row.
    pub cy: u32,
    /// The cursor's style.
    pub cstyle: screen_cursor_style,
    /// The cursor's colour, -1 for the terminal's own.
    pub ccolour: i32,

    /// The modes that are on (cursor, mouse, bracketed paste and so on).
    pub mode: mode_flag,
    /// The terminal's default foreground colour as it reported it, -1
    /// when not known.
    pub fg: i32,
    /// The terminal's default background colour, -1 when not known.
    pub bg: i32,

    /// The last row of the scroll region.
    pub rlower: u32,
    /// The first row of the scroll region.
    pub rupper: u32,

    /// The left margin.
    pub rleft: u32,
    /// The right margin.
    pub rright: u32,

    /// The style that is on at the terminal.
    pub cell: GridCell,
    /// The cell that attributes were last set for, before defaults and
    /// the palette changed its colours. Setting the same again is
    /// skipped.
    pub last_cell: GridCell,
}
