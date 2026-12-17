//! How a cell is stored on a line: packed, or extended into a side table.

use tmux_utf8::Utf8Char;

use crate::{Colour, GridFlag};

/// Side-table entry for cells whose style overflows the packed form
/// (RGB colours, extended attributes, hyperlinks). Indexed by
/// `GridCellEntry.union_.offset` when `GridFlag::EXTENDED` is set.
#[derive(Copy, Clone)]
pub struct GridExtdEntry {
    pub data: Utf8Char,
    pub attr: u16,
    pub flags: u8,
    pub fg: Colour,
    pub bg: Colour,
    pub us: Colour,
    pub link: u32,
}

impl GridExtdEntry {
    /// An entry with every field zero, as a new slot starts.
    pub const ZERO: Self = Self {
        data: 0,
        attr: 0,
        flags: 0,
        fg: Colour::from_raw(0),
        bg: Colour::from_raw(0),
        us: Colour::from_raw(0),
        link: 0,
    };
}

/// Packed form used when the cell's style fits in 8-bit-per-channel
/// colours and the base attribute set. Lives inside the tagged union
/// [`GridCellEntryUnion`].
#[derive(Copy, Clone)]
#[repr(C, align(4))]
pub struct GridCellEntryData {
    pub attr: u8,
    pub fg: u8,
    pub bg: u8,
    pub data: u8,
}

/// Tagged union discriminated by `GridCellEntry::flags`:
/// - `GridFlag::EXTENDED` set → `offset` is an index into the line's `extddata:
///   Vec<GridExtdEntry>`.
/// - otherwise → `data` holds the packed-form cell directly.
#[derive(Copy, Clone)]
pub union GridCellEntryUnion {
    pub offset: u32,
    pub data: GridCellEntryData,
}

/// One cell as stored on a `GridLine`. 5 bytes packed (`union_` is 4
/// bytes wide and aligned to 4). Turn into a full [`GridCell`](crate::GridCell) via
/// [`grid_get_cell`](../../tmux_rs/fn.grid_get_cell.html) or the
/// corresponding method on `Grid`.
#[derive(Copy, Clone)]
pub struct GridCellEntry {
    pub union_: GridCellEntryUnion,
    pub flags: GridFlag,
}

impl GridCellEntry {
    /// The packed cell, or None when the cell is extended (its style or
    /// character is in the line's extended cells).
    pub fn packed(&self) -> Option<GridCellEntryData> {
        if self.flags.intersects(GridFlag::EXTENDED) {
            return None;
        }
        // SAFETY: both fields of the union are four plain bytes, so any
        // bits are a valid GridCellEntryData. The flag says which one
        // the line meant.
        Some(unsafe { self.union_.data })
    }
}
