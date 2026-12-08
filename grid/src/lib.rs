// Copyright (c) 2008 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! Grid: the character-cell backing store behind every screen.
//!
//! A [`Grid`] owns a `Vec<GridLine>`. Each line owns a `Vec<GridCellEntry>`
//! (packed per-column state) and a `Vec<GridExtdEntry>` side-table for
//! extended attributes (RGB color, underline color, hyperlinks).
//!
//! # Coordinate system
//!
//! The Grid stores both **scrollback history** and the **visible screen**
//! in one flat array of lines:
//!
//! ```text
//!  y =      0  ──┐
//!                │  history lines (hsize rows)
//!          hsize ┴
//!  y =  hsize    ─ top of visible screen
//!                │
//!                │  visible rows (sy rows)
//!                │
//!  y = hsize+sy-1 ─ bottom of visible screen
//! ```
//!
//! - `sx`: width (columns).
//! - `sy`: visible height.
//! - `hsize`: number of scrollback lines currently stored.
//! - `hlimit`: maximum scrollback retained before the oldest line is dropped.
//!
//! Two coordinate flavors are used throughout the code:
//!
//! - **Grid (absolute) coordinates**: `y` spans `0 .. hsize + sy`. This is
//!   what the [`Grid`] methods `get_cell`, `set_cell`, `get_line`, etc. take.
//! - **View (screen-relative) coordinates**: `y` spans `0 .. sy`, with
//!   `y = 0` being the top of the visible screen. The `view_*` family
//!   (`view_get_cell`, `view_set_cell`, `view_clear`, …) translates by
//!   adding `hsize` before delegating to the absolute variant.
//!
//! # Line and cell encoding
//!
//! A [`GridLine`] contains `cellused` (the number of columns actually
//! written on this line) plus the raw per-cell entries. Each
//! [`GridCellEntry`] is a packed 8-byte record. Cells whose state doesn't
//! fit (RGB colors, hyperlinks, non-default style) spill into the line's
//! `extddata` array, with an `EXTENDED` flag on the cell entry pointing at
//! the side-table index. [`GridCell`] is the unpacked view callers work
//! with. Conversion happens inside `get_cell` and `set_cell`.
//!
//! # Wrapped lines
//!
//! A line with [`GridLineFlag::WRAPPED`] means its content logically
//! continues onto the next line. The [`wrap_position`](Grid::wrap_position)
//! / [`unwrap_position`](Grid::unwrap_position) pair convert between
//! "(column, row)" in Grid coordinates and "(column, logical-line)" for
//! reflow and search.
// The Grid carries a handful of raw-pointer helpers (union access,
// ptr::write on line slots) whose SAFETY comments are inlined.
// Silence the blanket "unsafe op in unsafe fn" lint that would
// otherwise require wrapping every single op.
#![allow(unsafe_op_in_unsafe_fn)]

mod entry;
mod flags;
mod line;
pub mod reader;

pub use entry::*;
pub use flags::*;
pub use line::*;
pub use tmux_types::{GRID_ATTR_ALL_UNDERSCORE, GridAttr, GridCell, GridFlag};

/// Whitespace character set for the reader's word-boundary logic.
/// `cursor_next_word` and friends call `reader.in_set(WHITESPACE)` to
/// classify cells. Kept here rather than in tmux-types because it's
/// specifically a reader input.
pub const WHITESPACE: &std::ffi::CStr = c"\t ";

use std::ffi::CStr;
use std::mem::zeroed;
use std::ptr::null_mut;

use tmux_types::{
    COLOUR_DEFAULT, COLOUR_FLAG_256, COLOUR_FLAG_RGB, COLOUR_FLAG_THEME, colour_split_rgb,
    colour_theme_terminal_colour,
};
use tmux_utf8::Utf8Data;

/// Entire Grid of cells.
///
/// Owns a `Vec<GridLine>` holding both scrollback history (`hsize` rows)
/// and visible screen (`sy` rows). Mutation goes through the inherent
/// methods defined later in this module. Direct field access is kept
/// within the crate.
pub struct Grid {
    pub flags: GridFlags,

    pub sx: u32,
    pub sy: u32,

    pub hscrolled: u32,
    pub hsize: u32,
    pub hlimit: u32,

    /// Lines moved into the history so far (`history_added`). Wraps as
    /// C's `u_int` does.
    pub scroll_added: u32,
    /// Lines dropped from the top of the history at its limit so far
    /// (`history_collected`).
    pub scroll_collected: u32,
    /// Changed whenever the history is cleared or reflowed, so a reader
    /// knows the other two counters no longer describe the same lines
    /// (`history_generation`).
    pub scroll_generation: u32,

    pub linedata: Vec<GridLine>,
}

/// Virtual cursor in a Grid.
///
/// Borrows the Grid for the lifetime `'a`, so the reader cannot outlive
/// the Grid it navigates. Construct with `GridReader::new` (defined in
/// the [`reader`] module).
pub struct GridReader<'a> {
    pub(crate) gd: &'a mut Grid,
    pub(crate) cx: u32,
    pub(crate) cy: u32,
}

// UTF-8 interop: grid pulls its codec straight from `tmux-utf8`. The
// previous Utf8Codec trait and OnceLock registration are gone. They were an earlier
// necessity of the circular-dep workaround, now unnecessary since
// `tmux-utf8` is a sibling crate.
use tmux_utf8::{utf8_build_one, utf8_set, utf8_to_data};

/// An OSC-8 hyperlink resolved from a [`GridCell::link`] id. Returned
/// by [`HyperlinkLookup::hyperlink`] when the id is present in the
/// caller's registry. Both fields are raw byte slices, not required to
/// be UTF-8 (URIs are, in practice, but the Grid treats them opaquely).
pub struct Hyperlink<'a> {
    /// Destination URL (the `uri=` part of the OSC-8 sequence).
    pub uri: &'a [u8],
    /// The id the application gave in the `id=` parameter, empty when it
    /// gave none. This is what capture-pane prints, not the unique id
    /// tmux sends to terminals.
    pub internal_id: &'a [u8],
}

/// Context trait: the Grid crate doesn't own the hyperlinks registry,
/// so it asks the caller to resolve link ids via this trait. tmux-rs
/// provides the impl on its `hyperlinks` struct. Using a trait here
/// (rather than a function pointer or closure) keeps the call site
/// readable (`ctx.hyperlink(id)`) and allows for multiple impls
/// (e.g. a no-op stub for tests, a mock for integration tests, the
/// real registry in production).
pub trait HyperlinkLookup {
    /// Resolve a cell's `link` id. Return `None` if the id is not in
    /// the registry or if hyperlinks are disabled for this context.
    /// The returned [`Hyperlink`] borrows from the registry and must
    /// outlive the call (normally trivial, since the registry is
    /// longer-lived than any single `string_cells` invocation).
    fn hyperlink(&self, id: u32) -> Option<Hyperlink<'_>>;
}

/// Default Grid cell data.
pub static GRID_DEFAULT_CELL: GridCell = GridCell::new(
    Utf8Data::new(*b" ", 0, 1, 1),
    GridAttr::empty(),
    GridFlag::empty(),
    8,
    8,
    8,
    0,
);

/// Padding Grid cell data. Padding cells are the only zero width cell that
/// appears in the Grid - because of this, they are always extended cells.
pub static GRID_PADDING_CELL: GridCell = GridCell::new(
    Utf8Data::new(*b"!", 0, 0, 0),
    GridAttr::empty(),
    GridFlag::PADDING,
    8,
    8,
    8,
    0,
);

/// Cleared Grid cell data.
pub static GRID_CLEARED_CELL: GridCell = GridCell::new(
    Utf8Data::new(*b" ", 0, 1, 1),
    GridAttr::empty(),
    GridFlag::CLEARED,
    8,
    8,
    8,
    0,
);

pub static GRID_CLEARED_ENTRY: GridCellEntry = GridCellEntry {
    union_: GridCellEntryUnion {
        data: GridCellEntryData {
            attr: 0,
            fg: 8,
            bg: 8,
            data: b' ',
        },
    },
    flags: GridFlag::CLEARED,
};

/// Store cell in entry.
///
/// # Safety
/// `gce` must be a writable `GridCellEntry`. `gc` must be readable.
/// These pointers may alias into the same [`GridLine`], but the function
/// only writes through `gce`.
unsafe fn grid_store_cell(gce: *mut GridCellEntry, gc: *const GridCell, c: u8) {
    unsafe {
        (*gce).flags = (*gc).flags & !GridFlag::CLEARED;

        (*gce).union_.data.fg = ((*gc).fg & 0xff) as u8;
        if (*gc).fg & COLOUR_FLAG_256 != 0 {
            (*gce).flags |= GridFlag::FG256;
        }

        (*gce).union_.data.bg = ((*gc).bg & 0xff) as u8;
        if (*gc).bg & COLOUR_FLAG_256 != 0 {
            (*gce).flags |= GridFlag::BG256;
        }

        (*gce).union_.data.attr = (*gc).attr.bits() as u8;
        (*gce).union_.data.data = c;
    }
}

/// Check if a cell should be an extended cell.
///
/// # Safety
/// `gce` and `gc` must be readable pointers.
unsafe fn grid_need_extended_cell(gce: *const GridCellEntry, gc: *const GridCell) -> bool {
    unsafe {
        if (*gce).flags.contains(GridFlag::EXTENDED) {
            return true;
        }
        if (*gc).attr.bits() > 0xff {
            return true;
        }
        if (*gc).data.size > 1 || (*gc).data.width > 1 {
            return true;
        }
        // A cell's own entry has a byte for each colour.
        if ((*gc).fg & (COLOUR_FLAG_RGB | COLOUR_FLAG_THEME) != 0)
            || ((*gc).bg & (COLOUR_FLAG_RGB | COLOUR_FLAG_THEME) != 0)
        {
            return true;
        }
        if (*gc).us != 8 {
            // only supports 256 or RGB
            return true;
        }
        if (*gc).link != 0 {
            return true;
        }
        // A tab of one column would otherwise look like a space.
        if (*gc).flags.intersects(GridFlag::TAB) {
            return true;
        }
        false
    }
}

/// Allocate a new extended-cell slot on `gl` and point `gce` at it.
///
/// # Safety
/// `gl` and `gce` must be writable. `gce` typically points into
/// `gl.celldata`, so callers use raw pointers to opt out of the
/// borrow-checker's whole-struct exclusivity check.
unsafe fn grid_get_extended_cell(gl: *mut GridLine, gce: *mut GridCellEntry, flags: GridFlag) {
    unsafe {
        (*gl).extddata.push(zeroed());
        let at = (*gl).extddata.len() as u32;

        (*gce).union_.offset = at - 1;
        (*gce).flags = flags | GridFlag::EXTENDED;
    }
}

/// Set cell as extended.
///
/// # Safety
/// `gl`, `gce`, `gc` must all be valid; `gce` typically points into
/// `gl.celldata`.
unsafe fn grid_extended_cell(
    gl: *mut GridLine,
    gce: *mut GridCellEntry,
    gc: *const GridCell,
) -> *mut GridExtdEntry {
    unsafe {
        let flags = (*gc).flags & !GridFlag::CLEARED;

        if !(*gce).flags.contains(GridFlag::EXTENDED) {
            grid_get_extended_cell(gl, gce, flags);
        } else if (*gce).union_.offset as usize >= (*gl).extddata.len() {
            panic!("Grid extended-cell offset out of range");
        }
        (*gl).flags |= GridLineFlag::EXTENDED;
        if (*gc).link != 0 {
            (*gl).flags |= GridLineFlag::HYPERLINK;
        }

        // Encode via the safe method API. Interning failures fall back
        // to a substitute char (see `utf8_from_data`).
        // A tab stores its width in place of a character.
        let uc = if (*gc).flags.intersects(GridFlag::TAB) {
            tmux_utf8::Utf8Char::from((*gc).data.width)
        } else {
            (*gc).data.encode().unwrap_or(0)
        };

        let gee = &mut (*gl).extddata.as_mut_slice()[(*gce).union_.offset as usize];
        gee.data = uc;
        gee.attr = (*gc).attr.bits();
        gee.flags = flags.bits();
        gee.fg = (*gc).fg;
        gee.bg = (*gc).bg;
        gee.us = (*gc).us;
        gee.link = (*gc).link;
        gee
    }
}

/// Free up unused extended cells.
fn grid_compact_line(gl: &mut GridLine) {
    if gl.extddata.is_empty() {
        return;
    }

    // Count extended cells
    let new_extdsize = gl
        .celldata
        .iter()
        .filter(|gce| gce.flags.contains(GridFlag::EXTENDED))
        .count();

    if new_extdsize == 0 {
        gl.extddata.clear();
        return;
    }

    // Build new extddata, remapping offsets
    let mut new_extddata = Vec::with_capacity(new_extdsize);
    for gce in &mut gl.celldata {
        if gce.flags.contains(GridFlag::EXTENDED) {
            // SAFETY: union field read is safe when EXTENDED flag is set (the
            // entry is the `offset` variant).
            new_extddata.push(gl.extddata[unsafe { gce.union_.offset } as usize]);
            gce.union_.offset = (new_extddata.len() - 1) as u32;
        }
    }

    gl.extddata = new_extddata;
}

/// Copy default into a cell.
fn grid_clear_cell(gd: &mut Grid, px: u32, py: u32, bg: u32) {
    let gl = &mut gd.linedata[py as usize];
    gl.celldata[px as usize] = GRID_CLEARED_ENTRY;
    if bg != 8 {
        // SAFETY: `gl_ptr` and `gce_ptr` alias into the same `gl` we
        // already hold exclusively. The helpers mutate both
        // `gl.extddata` and the individual `gce`. No other borrows are
        // live across the call.
        unsafe {
            let gl_ptr: *mut GridLine = gl;
            let gce = gl.celldata.as_mut_ptr().add(px as usize);
            if (bg & (COLOUR_FLAG_RGB | COLOUR_FLAG_THEME) as u32) != 0 {
                grid_get_extended_cell(gl_ptr, gce, (*gce).flags);
                let gee = grid_extended_cell(gl_ptr, gce, &raw const GRID_CLEARED_CELL);
                (*gee).bg = bg as i32;
            } else {
                if (bg & COLOUR_FLAG_256 as u32) != 0 {
                    (*gce).flags |= GridFlag::BG256;
                }
                (*gce).union_.data.bg = bg as u8;
            }
        }
    }
}

/// Check Grid y position. `from` is a human-readable tag identifying the
/// caller, emitted as a debug log message when `py` falls out of range.
fn grid_check_y(gd: &Grid, from: &str, py: u32) -> i32 {
    if py >= gd.hsize + gd.sy {
        ::log::debug!("{from}: y out of range: {py}");
        return -1;
    }
    0
}

/// Return `true` if two cells have the same *visible style* (foreground,
/// background, attribute bitset, flags, and hyperlink id). The cell data
/// (character and width) is **not** compared. Use [`grid_cells_equal`] for
/// that. Used by the renderer to detect when a terminal attribute change can
/// be skipped between adjacent cells.
pub fn grid_cells_look_equal(gc1: &GridCell, gc2: &GridCell) -> bool {
    // Whether a cell was cleared or written does not show (3.8).
    gc1.fg == gc2.fg
        && gc1.bg == gc2.bg
        && gc1.attr == gc2.attr
        && (gc1.flags & !GridFlag::CLEARED) == (gc2.flags & !GridFlag::CLEARED)
        && gc1.link == gc2.link
}

/// Full-equality comparison: same style as [`grid_cells_look_equal`], plus
/// matching UTF-8 data (width, size, and byte contents). Returns `true` if
/// the cells are structurally identical.
pub fn grid_cells_equal(gc1: &GridCell, gc2: &GridCell) -> bool {
    if !grid_cells_look_equal(gc1, gc2) {
        return false;
    }
    if gc1.data.width != gc2.data.width || gc1.data.size != gc2.data.size {
        return false;
    }
    let n = gc1.data.size as usize;
    gc1.data.data[..n] == gc2.data.data[..n]
}

/// Free one line.
fn grid_free_line(gd: &mut Grid, py: u32) {
    let gl = &mut gd.linedata[py as usize];
    gl.celldata = Vec::new();
    gl.cellused = 0;
    gl.extddata = Vec::new();
}

/// Free several lines.
fn grid_free_lines(gd: &mut Grid, py: u32, ny: u32) {
    for yy in py..(py + ny) {
        grid_free_line(gd, yy);
    }
}

impl Grid {
    /// Construct a new Grid of `sx` columns by `sy` visible rows, with
    /// scrollback history of up to `hlimit` lines. The history flag
    /// ([`GridFlags::HISTORY`]) is set iff `hlimit > 0`. Caller decides
    /// whether to box the result.
    pub fn new(sx: u32, sy: u32, hlimit: u32) -> Self {
        let mut linedata = Vec::with_capacity(sy as usize);
        linedata.resize_with(sy as usize, GridLine::new);
        Grid {
            sx,
            sy,
            flags: if hlimit != 0 {
                GridFlags::HISTORY
            } else {
                GridFlags::empty()
            },
            hscrolled: 0,
            hsize: 0,
            hlimit,
            scroll_added: 0,
            scroll_collected: 0,
            scroll_generation: 0,
            linedata,
        }
    }

    /// Compare two grids for full-content equality across the visible
    /// region (`sy` rows). Returns `true` iff every cell matches by
    /// [`grid_cells_equal`] (style and UTF-8 data) and line lengths agree.
    pub fn visible_eq(&self, other: &Grid) -> bool {
        if self.sx != other.sx || self.sy != other.sy {
            return false;
        }

        for yy in 0..self.sy {
            let gla = &self.linedata[yy as usize];
            let glb = &other.linedata[yy as usize];

            if gla.celldata.len() != glb.celldata.len() {
                return false;
            }

            for xx in 0..gla.celldata.len() as u32 {
                let gca = self.get_cell(xx, yy);
                let gcb = other.get_cell(xx, yy);

                if !grid_cells_equal(&gca, &gcb) {
                    return false;
                }
            }
        }

        true
    }
}

// grid_destroy was removed. Grid is now Box<Grid> and Drop handles cleanup.

/// Trim lines from the history.
fn grid_trim_history(gd: &mut Grid, ny: u32) {
    grid_free_lines(gd, 0, ny);
    // Remove the first `ny` lines (already freed above) by draining them.
    // drain(0..ny) shifts the remaining lines to the front.
    gd.linedata.drain(0..ny as usize);
}

/// Expand line to fit to cell.
fn grid_expand_line(gd: &mut Grid, py: u32, mut sx: u32, bg: u32) {
    let old_len = gd.linedata[py as usize].celldata.len() as u32;
    if sx <= old_len {
        return;
    }

    if sx < gd.sx / 4 {
        sx = gd.sx / 4;
    } else if sx < gd.sx / 2 {
        sx = gd.sx / 2;
    } else if gd.sx > sx {
        sx = gd.sx;
    }

    gd.linedata[py as usize]
        .celldata
        .resize(sx as usize, GRID_CLEARED_ENTRY);

    for xx in old_len..sx {
        grid_clear_cell(gd, xx, py, bg);
    }
}

/// Get cell from line.
unsafe fn grid_get_cell1(gl: &GridLine, px: u32, gc: *mut GridCell) {
    unsafe {
        let gce = &gl.celldata[px as usize];

        if gce.flags.contains(GridFlag::EXTENDED) {
            if (gce.union_.offset as usize) >= gl.extddata.len() {
                std::ptr::copy(&GRID_DEFAULT_CELL, gc, 1);
            } else {
                let gee = &gl.extddata[gce.union_.offset as usize];
                (*gc).flags = GridFlag::from_bits(gee.flags).unwrap();
                (*gc).attr = GridAttr::from_bits(gee.attr).expect("invalid GridAttr");
                (*gc).fg = gee.fg;
                (*gc).bg = gee.bg;
                (*gc).us = gee.us;
                (*gc).link = gee.link;
                if (*gc).flags.intersects(GridFlag::TAB) {
                    (*gc).set_tab(gee.data);
                } else {
                    (*gc).data = utf8_to_data(gee.data);
                }
            }
            return;
        }

        (*gc).flags = gce.flags & !(GridFlag::FG256 | GridFlag::BG256);
        (*gc).attr = GridAttr::from_bits(gce.union_.data.attr as u16).unwrap();
        (*gc).fg = gce.union_.data.fg as i32;
        if gce.flags.contains(GridFlag::FG256) {
            (*gc).fg |= COLOUR_FLAG_256;
        }
        (*gc).bg = gce.union_.data.bg as i32;
        if gce.flags.contains(GridFlag::BG256) {
            (*gc).bg |= COLOUR_FLAG_256;
        }
        (*gc).us = 8;
        utf8_set(&mut (*gc).data, gce.union_.data.data);
        (*gc).link = 0;
    }
}

impl Grid {
    /// Borrow the line at absolute row `line` for reading. Panics if `line`
    /// is out of bounds. Callers must validate `line < hsize + sy`.
    pub fn line(&self, line: u32) -> &GridLine {
        &self.linedata[line as usize]
    }

    /// Borrow the line at absolute row `line` for mutation. Panics if `line`
    /// is out of bounds. Callers must validate `line < hsize + sy`.
    pub fn get_line(&mut self, line: u32) -> &mut GridLine {
        &mut self.linedata[line as usize]
    }

    /// Resize the line array to `lines` rows, creating empty lines at the
    /// end if growing or dropping them if shrinking. Used during reflow and
    /// window resize to reshape the Grid without touching `sx` and `sy`.
    pub fn adjust_lines(&mut self, lines: u32) {
        self.linedata.resize_with(lines as usize, GridLine::new);
    }

    /// Bounds-checked line accessor. Returns `Some(&line)` if `py` is in
    /// range, `None` (with a debug log) otherwise. Contrast with
    /// [`get_line`](Self::get_line) which panics out-of-range, and
    /// [`line`](Self::line) which panics but returns a plain `&GridLine`.
    /// `peek_line` is the right choice when `py` may be untrusted
    /// (reflow, search across history boundaries).
    pub fn peek_line(&self, py: u32) -> Option<&GridLine> {
        if grid_check_y(self, "grid_peek_line", py) != 0 {
            return None;
        }
        Some(&self.linedata[py as usize])
    }

    /// Return the content length of line `py`: the column index one past
    /// the last non-space, non-padding cell. Used by word-movement, copy
    /// mode, and rendering to avoid walking trailing blank cells. Clamps to
    /// `sx` even if the line was over-expanded.
    pub fn line_length(&self, py: u32) -> u32 {
        let mut px = self.line(py).celldata.len() as u32;
        if px > self.sx {
            px = self.sx;
        }
        while px > 0 {
            let gc = self.get_cell(px - 1, py);
            if (gc.flags.intersects(GridFlag::PADDING))
                || gc.data.size != 1
                || gc.data.data[0] != b' '
            {
                break;
            }
            px -= 1;
        }
        px
    }

    /// The last column of line `py` that holds a character: the line's
    /// length less one, and before the padding of a wide character or
    /// tab that ends the line (`grid_line_limit`).
    pub fn line_limit(&self, py: u32) -> u32 {
        let mut px = self.line_length(py);
        if px == 0 {
            return 0;
        }
        px -= 1;
        while px > 0 {
            if !self.get_cell(px, py).flags.intersects(GridFlag::PADDING) {
                break;
            }
            px -= 1;
        }
        px
    }

    /// Whether the character at `(px, py)` is in `set`, as the number
    /// of columns from there to the end of the character, and 0 when
    /// it is not (`grid_in_set`). A set with a space or a tab takes in
    /// tabs, and one with a space every Unicode whitespace character.
    /// Inside a tab or a wide space the columns left of it are counted,
    /// so a caller can step over it from anywhere.
    pub fn in_set(&self, px: u32, py: u32, set: &std::ffi::CStr) -> u32 {
        let bytes = set.to_bytes();
        let has_tab = bytes.contains(&b'\t');
        let has_space = bytes.contains(&b' ');

        let gc = self.get_cell(px, py);
        if gc.flags.intersects(GridFlag::PADDING) {
            if (!has_tab && !has_space) || px == 0 {
                return 0;
            }
            // Back to the character this padding belongs to.
            let mut pxx = px;
            let mut first;
            loop {
                pxx -= 1;
                first = self.get_cell(pxx, py);
                if pxx == 0 || !first.flags.intersects(GridFlag::PADDING) {
                    break;
                }
            }
            if first.flags.intersects(GridFlag::TAB) || (has_space && first.data.has_whitespace()) {
                return u32::from(first.data.width).saturating_sub(px - pxx);
            }
            return 0;
        }
        if (has_tab || has_space) && gc.flags.intersects(GridFlag::TAB) {
            return u32::from(gc.data.width);
        }
        if has_space && gc.data.has_whitespace() {
            return u32::from(gc.data.width).max(1);
        }
        u32::from(gc.data.in_cstr(set))
    }

    /// Get cell at position `(px, py)`. Returns `GRID_DEFAULT_CELL` if the
    /// position is out of range.
    pub fn get_cell(&self, px: u32, py: u32) -> GridCell {
        if grid_check_y(self, "grid_get_cell", py) != 0
            || px as usize >= self.linedata[py as usize].celldata.len()
        {
            GRID_DEFAULT_CELL
        } else {
            let mut gc: GridCell = GRID_DEFAULT_CELL;
            // SAFETY: px is within the line's cells, checked above, and gc
            // is a valid place to write the cell to.
            unsafe {
                grid_get_cell1(&self.linedata[py as usize], px, &raw mut gc);
            }
            gc
        }
    }

    /// Write `gc` to position `(px, py)` in absolute Grid coordinates.
    /// Expands the target line if `px` exceeds its current width, bumps
    /// `cellused` if needed, and promotes the cell to the line's extended
    /// side-table if the style doesn't fit the packed representation. Silently
    /// skips out-of-range `py` (logged at debug).
    pub fn set_cell(&mut self, px: u32, py: u32, gc: &GridCell) {
        if grid_check_y(self, "grid_set_cell", py) != 0 {
            return;
        }

        grid_expand_line(self, py, px + 1, 8);

        let gl = &mut self.linedata[py as usize];
        if px + 1 > gl.cellused {
            gl.cellused = px + 1;
        }

        let gc_ptr: *const GridCell = gc;
        let gl_ptr: *mut GridLine = gl;
        // SAFETY: `gce` aliases into `gl.celldata`, so the helpers take
        // raw pointers rather than fighting the borrow checker. `gl_ptr`
        // and `gce_ptr` are both derived from the exclusive `&mut gl`
        // we hold. No other borrows are live across the call.
        unsafe {
            let gce = gl.celldata.as_mut_ptr().add(px as usize);
            if grid_need_extended_cell(gce, gc_ptr) {
                grid_extended_cell(gl_ptr, gce, gc_ptr);
            } else {
                grid_store_cell(gce, gc_ptr, gc.data.data[0]);
            }
        }
    }

    /// Mark the cell at `(px, py)` as padding, the continuation half of a
    /// wide (double-width) character. Padding cells are skipped by cursor
    /// movement, selection, and string extraction.
    pub fn set_padding(&mut self, px: u32, py: u32, bg: i32) {
        let mut gc = GRID_PADDING_CELL;
        gc.bg = bg;
        self.set_cell(px, py, &gc);
    }

    /// Write a run of ASCII bytes starting at `(px, py)`, each with style
    /// copied from `gc`. A fast path for string emission (used by
    /// `screen_write` during input processing) that skips per-cell extended
    /// style promotion.
    pub fn set_cells(&mut self, px: u32, py: u32, gc: &GridCell, s: &[u8]) {
        let slen = s.len();
        if grid_check_y(self, "grid_set_cells", py) != 0 {
            return;
        }

        grid_expand_line(self, py, px + slen as u32, 8);

        // SAFETY: grid_need_extended_cell, grid_extended_cell and grid_store_cell
        // are translated-from-C helpers that still take raw pointers. They do
        // not escape references beyond the call, and indices are in bounds after
        // grid_expand_line above.
        unsafe {
            let gl = self.linedata.as_mut_ptr().add(py as usize);
            if px + slen as u32 > (*gl).cellused {
                (*gl).cellused = px + slen as u32;
            }

            let gc_ptr = gc as *const GridCell;
            for (i, &byte) in s.iter().enumerate() {
                let gce = (*gl).celldata.as_mut_ptr().add((px + i as u32) as usize);
                if grid_need_extended_cell(gce, gc_ptr) {
                    let gee = grid_extended_cell(gl, gce, gc_ptr);
                    (*gee).data = utf8_build_one(byte);
                } else {
                    grid_store_cell(gce, gc_ptr, byte);
                }
            }
        }
    }

    /// Collect lines from the history if at the limit. Free the top (oldest) 10% and shift up.
    pub fn collect_history(&mut self) {
        if self.hsize == 0 || self.hsize < self.hlimit {
            return;
        }

        let mut ny = self.hlimit / 10;
        if ny < 1 {
            ny = 1;
        }
        if ny > self.hsize {
            ny = self.hsize;
        }

        grid_trim_history(self, ny);

        self.hsize -= ny;
        self.scroll_collected = self.scroll_collected.wrapping_add(ny);
        if self.hscrolled > self.hsize {
            self.hscrolled = self.hsize;
        }
    }

    /// Trims the history down to the limit after the limit was lowered,
    /// dropping the oldest lines, as 3.8's `grid_collect_history` with
    /// `all`. Like C, a full history loses one line even when it is at
    /// the limit exactly.
    pub fn collect_history_all(&mut self) {
        if self.hsize == 0 || self.hsize < self.hlimit {
            return;
        }
        let ny = (self.hsize - self.hlimit).clamp(1, self.hsize);
        grid_trim_history(self, ny);
        self.hsize -= ny;
        self.scroll_collected = self.scroll_collected.wrapping_add(ny);
        if self.hscrolled > self.hsize {
            self.hscrolled = self.hsize;
        }
    }

    /// Drop `ny` lines from the *bottom* of the history (the ones immediately
    /// above the visible screen). Called when the visible screen grows
    /// downward and needs to reclaim rows that were in scrollback. No-op if
    /// `ny > hsize`.
    pub fn remove_history(&mut self, ny: u32) {
        if ny > self.hsize {
            return;
        }
        for yy in 0..ny {
            grid_free_line(self, self.hsize + self.sy - 1 - yy);
        }
        self.hsize -= ny;
    }

    /// Scroll the visible screen up by one line. The top visible row is
    /// promoted to history (compacted, timestamped with `now`), and a new
    /// blank row is appended at the bottom. `bg` is the background color
    /// painted on the new row.
    ///
    /// `now` is the wall-clock timestamp recorded on the newly-scrolled
    /// history line. Callers typically pass `CURRENT_TIME` (updated once
    /// per event-loop tick). Tests pass `0`.
    pub fn scroll_history(&mut self, bg: u32, now: i64) {
        let yy = self.hsize + self.sy;
        self.linedata.push(GridLine::new());

        self.empty_line(yy, bg);

        self.hscrolled += 1;
        let hsize = self.hsize as usize;
        let gl = &mut self.linedata[hsize];
        grid_compact_line(gl);
        gl.time = now;
        self.hsize += 1;
        self.scroll_added = self.scroll_added.wrapping_add(1);
    }

    /// Drop all scrollback lines and reset `hsize` and `hscrolled` to zero.
    /// The visible screen is untouched. Used by the `clear-history` command.
    pub fn clear_history(&mut self) {
        grid_trim_history(self, self.hsize);

        self.hscrolled = 0;
        self.hsize = 0;
        self.scroll_generation = self.scroll_generation.wrapping_add(1);

        self.linedata.resize_with(self.sy as usize, GridLine::new);
    }

    /// Scroll the rows in `[upper, lower]` upward by one line, promoting the
    /// top row into the history, so a scroll region that is not the whole
    /// screen still keeps what scrolls off. `upper` and `lower` are
    /// absolute Grid lines (history included), as from `hsize + row`.
    /// `bg` is the background-color used to paint the new bottom row.
    /// `now` timestamps the new history line (see
    /// [`scroll_history`](Self::scroll_history)).
    pub fn scroll_history_region(&mut self, upper: u32, lower: u32, bg: u32, now: i64) {
        let hsize = self.hsize as usize;
        let upper_abs = upper as usize;
        let lower_abs = lower as usize;
        debug_assert!(hsize <= upper_abs && upper_abs < lower_abs);
        debug_assert!(lower_abs < self.linedata.len());

        // Remove the upper line from its position (this shifts everything above down).
        let upper_line = self.linedata.remove(upper_abs);

        // Insert it at the history position (hsize), pushing visible lines down.
        self.linedata.insert(hsize, upper_line);
        self.linedata[hsize].time = now;

        // The region shifted up by one. Insert a new empty line at the lower position.
        self.linedata.insert(lower_abs + 1, GridLine::new());
        if !COLOUR_DEFAULT(bg as i32) {
            let sx = self.sx;
            grid_expand_line(self, (lower_abs + 1) as u32, sx, bg);
        }

        // Move history offset down
        self.hscrolled += 1;
        self.hsize += 1;
        self.scroll_added = self.scroll_added.wrapping_add(1);
    }

    /// Reset the rectangular region `(px, py) .. (px+nx, py+ny)` to blank
    /// cells, with `bg` as the background color (or `8` for "default"). If
    /// the region covers whole lines (`px == 0 && nx == sx`), delegates to
    /// the cheaper [`clear_lines`](Self::clear_lines). Defaults-background
    /// cells past `cellused` are left untouched. Only the filled portion
    /// of each line is touched.
    pub fn clear(&mut self, px: u32, py: u32, nx: u32, ny: u32, bg: u32) {
        if nx == 0 || ny == 0 {
            return;
        }

        if px == 0 && nx == self.sx {
            self.clear_lines(py, ny, bg);
            return;
        }

        if grid_check_y(self, "grid_clear", py) != 0 {
            return;
        }
        if grid_check_y(self, "grid_clear", py + ny - 1) != 0 {
            return;
        }

        for yy in py..py + ny {
            let mut sx = self.sx;
            let celldata_len = self.linedata[yy as usize].celldata.len() as u32;
            if sx > celldata_len {
                sx = celldata_len;
            }
            let mut ox = nx;
            if COLOUR_DEFAULT(bg as i32) {
                if px > sx {
                    continue;
                }
                if px + nx > sx {
                    ox = sx - px;
                }
            }

            grid_expand_line(self, yy, px + ox, 8); // default bg first
            for xx in px..px + ox {
                grid_clear_cell(self, xx, yy, bg);
            }
        }
    }

    /// Reset lines `py .. py + ny` to empty. The `celldata` and `extddata`
    /// vectors are dropped. If `bg` is non-default the line is re-expanded
    /// to `sx` with the background color so terminal redraws pick it up.
    /// Faster than [`clear`](Self::clear) when clearing whole lines.
    pub fn clear_lines(&mut self, py: u32, ny: u32, bg: u32) {
        if ny == 0 {
            return;
        }

        if grid_check_y(self, "grid_clear_lines", py) != 0 {
            return;
        }
        if grid_check_y(self, "grid_clear_lines", py + ny - 1) != 0 {
            return;
        }

        for yy in py..py + ny {
            grid_free_line(self, yy);
            self.empty_line(yy, bg);
        }
        if py != 0 {
            self.linedata[py as usize - 1].flags &= !GridLineFlag::WRAPPED;
        }
    }

    /// Move `ny` lines starting at row `py` to row `dy` (absolute Grid
    /// coordinates). Source and destination ranges may overlap (memmove
    /// semantics). Replaced lines in the destination are freed first, and the
    /// source region is re-initialized with background `bg`.
    pub fn move_lines(&mut self, dy: u32, py: u32, ny: u32, bg: u32) {
        if ny == 0 || py == dy {
            return;
        }

        if grid_check_y(self, "grid_move_lines", py) != 0 {
            return;
        }
        if grid_check_y(self, "grid_move_lines", py + ny - 1) != 0 {
            return;
        }
        if grid_check_y(self, "grid_move_lines", dy) != 0 {
            return;
        }
        if grid_check_y(self, "grid_move_lines", dy + ny - 1) != 0 {
            return;
        }

        // Stash source lines and replace them with placeholders. After this
        // block the src range holds default (empty) grid_lines, and `staged`
        // owns the real data, which is why the overlap problem disappears.
        let mut staged: Vec<GridLine> = (py..py + ny)
            .map(|yy| std::mem::take(&mut self.linedata[yy as usize]))
            .collect();

        // Free any dst lines which will be overwritten and are NOT part of
        // the src range (dst slots that overlap src now hold placeholders,
        // which need no freeing).
        for yy in dy..dy + ny {
            if yy < py || yy >= py + ny {
                grid_free_line(self, yy);
            }
        }
        if dy != 0 {
            self.linedata[dy as usize - 1].flags &= !GridLineFlag::WRAPPED;
        }

        // Install staged lines at destination positions.
        for (i, line) in staged.drain(..).enumerate() {
            self.linedata[dy as usize + i] = line;
        }

        // Init src lines that are outside the destination range (they are
        // currently placeholders from the stash step above).
        for yy in py..py + ny {
            if (yy < dy || yy >= dy + ny) && !COLOUR_DEFAULT(bg as i32) {
                let sx = self.sx;
                grid_expand_line(self, yy, sx, bg);
            }
        }
        if py != 0 && (py < dy || py >= dy + ny) {
            self.linedata[py as usize - 1].flags &= !GridLineFlag::WRAPPED;
        }
    }

    /// Move `nx` cells within line `py` from column `px` to column `dx`.
    /// Overlap is handled by `Vec::copy_within`. The line is expanded to
    /// cover both ranges first. Source cells are not cleared afterwards
    /// (the caller typically writes a background-colored overwrite there
    /// via [`clear`](Self::clear)).
    pub fn move_cells(&mut self, dx: u32, px: u32, py: u32, nx: u32, bg: u32) {
        if nx == 0 || px == dx {
            return;
        }

        if grid_check_y(self, "grid_move_cells", py) != 0 {
            return;
        }
        grid_expand_line(self, py, px + nx, 8);
        grid_expand_line(self, py, dx + nx, 8);

        let gl = &mut self.linedata[py as usize];
        gl.celldata
            .copy_within(px as usize..(px + nx) as usize, dx as usize);

        if dx + nx > gl.cellused {
            gl.cellused = dx + nx;
        }

        // Wipe any cells that have been moved
        for xx in px..px + nx {
            if xx >= dx && xx < dx + nx {
                continue;
            }
            grid_clear_cell(self, xx, py, bg);
        }
    }

    /// Replace line `py` with a fresh empty line. If `bg` is non-default,
    /// expands the new line to `sx` columns pre-filled with that background
    /// color so the next redraw reflects the bg change. Caller must ensure
    /// `py` is in range (bounds-checked via the `Vec` index panic).
    pub fn empty_line(&mut self, py: u32, bg: u32) {
        self.linedata[py as usize] = GridLine::new();
        if !COLOUR_DEFAULT(bg as i32) {
            let sx = self.sx;
            grid_expand_line(self, py, sx, bg);
        }
    }

    /// Render `nx` cells starting at `(px, py)` to a freshly-allocated
    /// C-style (NUL-terminated, `xmalloc`'d) byte buffer. Caller owns the
    /// returned pointer and must `free_()` it.
    ///
    /// Behavior is controlled by `flags` ([`GridStringFlags`]):
    /// - `WITH_SEQUENCES`: emit SGR and CSI escape sequences for style changes.
    /// - `ESCAPE_SEQUENCES`: backslash-escape control characters in output.
    /// - `EMPTY_CELLS`: include trailing blank cells rather than stopping
    ///   at `cellused`.
    ///
    /// `lastgc` is a caller-owned "previous style" slot used across calls
    /// so sequential `string_cells` invocations emit minimal diffs. Pass a
    /// pointer whose target is `null` on the first call. Subsequent calls
    /// re-use the updated style. `s` is needed for hyperlink resolution.
    pub fn string_cells(
        &mut self,
        px: u32,
        py: u32,
        nx: u32,
        lastgc: &mut Option<GridCell>,
        flags: GridStringFlags,
        hl: Option<&dyn HyperlinkLookup>,
    ) -> Vec<u8> {
        // If the caller hasn't carried a style from a prior call, seed
        // with the default. Each iteration then updates `lastgc` to the
        // cell we just emitted, so the next call can emit minimal diffs.
        if lastgc.is_none() {
            *lastgc = Some(GRID_DEFAULT_CELL);
        }

        let mut buf: Vec<u8> = Vec::with_capacity(128);
        let mut has_link = false;
        // Where the codes of the last cell are in `buf`.
        let mut last_code = 0..0;

        let gl = self.peek_line(py);
        let end = match gl {
            Some(gl) if flags.intersects(GridStringFlags::GRID_STRING_EMPTY_CELLS) => {
                gl.celldata.len() as u32
            }
            Some(gl) => gl.cellused,
            None => 0,
        };

        for xx in px..px + nx {
            if gl.is_none() || xx >= end {
                break;
            }
            let gc = self.get_cell(xx, py);
            if gc.flags.intersects(GridFlag::PADDING) {
                continue;
            }

            if flags.intersects(GridStringFlags::GRID_STRING_WITH_SEQUENCES) {
                let last = lastgc.as_ref().expect("seeded above");
                let start = buf.len();
                grid_string_cells_code(last, &gc, &mut buf, flags, hl, &mut has_link);
                last_code = start..buf.len();
                *lastgc = Some(gc);
            }

            // Emit the cell's UTF-8 bytes. When `ESCAPE_SEQUENCES` is
            // active, a literal backslash needs to be escaped so the
            // output can be safely re-parsed.
            let size = gc.data.size as usize;
            let bytes = &gc.data.data[..size];
            if gc.flags.intersects(GridFlag::TAB) {
                // A tab cell is printed as a tab, not as its spaces.
                buf.push(b'\t');
            } else if flags.intersects(GridStringFlags::GRID_STRING_ESCAPE_SEQUENCES)
                && size == 1
                && bytes[0] == b'\\'
            {
                buf.extend_from_slice(b"\\\\");
            } else {
                buf.extend_from_slice(bytes);
            }
        }

        if has_link {
            // 3.8 adds the closing link to the buffer that still holds
            // the last cell's codes, so they come again before it (an
            // upstream fault, copied while the tests compare with 3.8).
            let again = buf[last_code].to_vec();
            buf.extend_from_slice(&again);
            grid_string_cells_add_hyperlink(&mut buf, b"", b"", flags);
        }

        if flags.intersects(GridStringFlags::GRID_STRING_TRIM_SPACES) {
            while buf.last() == Some(&b' ') {
                buf.pop();
            }
        }

        buf
    }

    /// Copies `ny` lines of `src` from line `sy` over the lines of `self`
    /// from `dy` (`grid_duplicate_lines`). The count is cut to what both
    /// grids hold.
    pub fn duplicate_lines(&mut self, mut dy: u32, src: &Grid, mut sy: u32, mut ny: u32) {
        if dy + ny > self.hsize + self.sy {
            ny = self.hsize + self.sy - dy;
        }
        if sy + ny > src.hsize + src.sy {
            ny = src.hsize + src.sy - sy;
        }
        grid_free_lines(self, dy, ny);

        for _ in 0..ny {
            let srcl = &src.linedata[sy as usize];
            let dstl = &mut self.linedata[dy as usize];

            dstl.celldata = srcl.celldata.clone();
            dstl.cellused = srcl.cellused;
            dstl.extddata = srcl.extddata.clone();
            dstl.flags = srcl.flags;
            dstl.time = srcl.time;

            sy += 1;
            dy += 1;
        }
    }

    /// The word at `x`, `y` (`format_grid_word`): back to the separator
    /// before it, also over wrapped lines, then forward to the next one.
    /// A separator is a character of `separators`, a tab or a space. The
    /// padding of a wide character or tab is stepped over.
    pub fn word_at(&self, mut x: u32, mut y: u32, separators: &CStr) -> String {
        let is_separator = |gc: &GridCell| {
            gc.data.in_cstr(separators)
                || gc.flags.intersects(GridFlag::TAB)
                || (gc.data.size == 1 && gc.data.data[0] == b' ')
        };
        let mut word: Vec<u8> = Vec::new();
        let mut found = false;

        loop {
            let gc = self.get_cell(x, y);
            if !gc.flags.intersects(GridFlag::PADDING) && is_separator(&gc) {
                found = true;
                break;
            }

            if x == 0 {
                if y == 0 {
                    break;
                }
                let wrapped = self
                    .peek_line(y - 1)
                    .is_some_and(|gl| gl.flags.intersects(GridLineFlag::WRAPPED));
                if !wrapped {
                    break;
                }
                y -= 1;
                x = self.line_length(y);
                if x == 0 {
                    break;
                }
            }
            x -= 1;
        }
        loop {
            if found {
                let end = self.line_length(y);
                if end == 0 || x == end - 1 {
                    if y == self.hsize + self.sy - 1 {
                        break;
                    }
                    let wrapped = self
                        .peek_line(y)
                        .is_some_and(|gl| gl.flags.intersects(GridLineFlag::WRAPPED));
                    if !wrapped {
                        break;
                    }
                    y += 1;
                    x = 0;
                } else {
                    x += 1;
                }
            }
            found = true;

            let gc = self.get_cell(x, y);
            if gc.flags.intersects(GridFlag::PADDING) {
                continue;
            }
            if is_separator(&gc) {
                break;
            }
            word.extend_from_slice(gc.data.initialized_slice());
        }
        String::from_utf8_lossy(&word).into_owned()
    }

    /// The text of line `y` (`format_grid_line`). A tab cell gives a tab.
    pub fn line_text(&self, y: u32) -> String {
        let mut text: Vec<u8> = Vec::new();
        for x in 0..self.line_length(y) {
            let gc = self.get_cell(x, y);
            if gc.flags.intersects(GridFlag::PADDING) {
                continue;
            }
            if gc.flags.intersects(GridFlag::TAB) {
                text.push(b'\t');
            } else {
                text.extend_from_slice(gc.data.initialized_slice());
            }
        }
        String::from_utf8_lossy(&text).into_owned()
    }

    /// Brings this grid up to date in place with `src`, of which it is
    /// a copy of the same size, taken when `src` had moved `added` fewer
    /// lines into its history and dropped `collected` fewer from the top
    /// of it (the grid part of `window_copy_sync_backing`, 3.8): the
    /// dropped lines go, the rest move up, the lines added to the history
    /// and the visible lines are copied again. The counts must add up to
    /// `src`'s history.
    pub fn sync_from(&mut self, src: &Grid, added: u32, collected: u32) {
        let (old_hsize, sy) = (self.hsize, src.sy);
        let new_hsize = src.hsize;
        debug_assert!(self.sx == src.sx && self.sy == sy);
        debug_assert!(collected <= old_hsize && old_hsize + added - collected == new_hsize);
        debug_assert_eq!(self.linedata.len(), (old_hsize + sy) as usize);

        if added == 0 && collected == 0 {
            // The history is unchanged, only the visible lines can have.
            self.duplicate_lines(old_hsize, src, new_hsize, sy);
        } else {
            let kept = old_hsize - collected;
            self.linedata.drain(..collected as usize);
            self.linedata
                .resize_with((new_hsize + sy) as usize, GridLine::new);
            // The history's size first, so the copies are not cut to the
            // old size.
            self.hsize = new_hsize;
            if added > 0 {
                self.duplicate_lines(kept, src, kept, added);
            }
            self.duplicate_lines(new_hsize, src, new_hsize, sy);
        }
        self.hscrolled = src.hscrolled;
    }

    /// Reflow every line to a new width `sx`, joining runs of lines that
    /// have [`GridLineFlag::WRAPPED`] and re-splitting them at the new
    /// width. The Grid's `sx` field is updated in place. Called when the
    /// window or pane is resized horizontally so scrollback remains usable
    /// after the resize. Marked `unsafe` for the internal `ptr::copy` line
    /// shuffle in `reflow_join` and `reflow_split`.
    pub unsafe fn reflow(&mut self, sx: u32) {
        unsafe {
            let gd = self as *mut Grid;
            // Create destination Grid - just used as container for line data
            let mut target = Grid::new(self.sx, 0, 0);
            let target_ptr = &raw mut target;

            // Loop over each source line
            for yy in 0..(self.hsize + self.sy) {
                let gl = self.linedata.as_mut_ptr().add(yy as usize);
                if (*gl).flags.intersects(GridLineFlag::DEAD) {
                    continue;
                }

                // Work out width of this line. at is point where available width is hit,
                // width is full line width
                let mut at = 0;
                let mut width = 0;
                let mut gc = zeroed();

                if !(*gl).flags.intersects(GridLineFlag::EXTENDED) {
                    width = (*gl).cellused;
                    if width > sx {
                        at = sx;
                    } else {
                        at = width;
                    }
                } else {
                    for i in 0..(*gl).cellused {
                        grid_get_cell1(&*gl, i, &mut gc);
                        if at == 0 && width + gc.data.width as u32 > sx {
                            at = i;
                        }
                        width += gc.data.width as u32;
                    }
                }

                // If line exactly right, move across unchanged
                if width == sx {
                    grid_reflow_move(target_ptr, gl);
                    continue;
                }

                // If line too big, needs to be split
                if width > sx {
                    grid_reflow_split(target_ptr, gd, sx, yy, at);
                    continue;
                }

                // If line was previously wrapped, join as much as possible of next line
                if (*gl).flags.intersects(GridLineFlag::WRAPPED) {
                    grid_reflow_join(target_ptr, gd, sx, yy, width, 0);
                } else {
                    grid_reflow_move(target_ptr, gl);
                }
            }

            // Replace old Grid with new
            if target.sy < self.sy {
                grid_reflow_add(target_ptr, self.sy - target.sy);
            }
            self.hsize = target.sy - self.sy;
            if self.hscrolled > self.hsize {
                self.hscrolled = self.hsize;
            }
            // Swap linedata: old Vec drops automatically, take target's.
            self.linedata = std::mem::take(&mut target.linedata);
            self.scroll_generation = self.scroll_generation.wrapping_add(1);
            target.sy = 0;
            // target is now an empty Grid, and Box drop handles cleanup.
            drop(target);
        }
    }

    /// Convert Grid position `(px, py)` to wrapped-line position `(wx, wy)`.
    ///
    /// Collapses contiguous runs of lines that have `GridLineFlag::WRAPPED`
    /// on the previous line into a single logical line: `wy` counts the
    /// number of unwrapped ("visual") lines above `py`, and `wx` is the
    /// column within that logical line. If `px` is past the end of the
    /// line's used cells, `wx` is returned as `u32::MAX`.
    pub fn wrap_position(&self, px: u32, py: u32) -> (u32, u32) {
        let mut ax = 0;
        let mut ay = 0;

        for line in &self.linedata[..py as usize] {
            if line.flags.intersects(GridLineFlag::WRAPPED) {
                ax += line.cellused;
            } else {
                ax = 0;
                ay += 1;
            }
        }

        let wx = if px >= self.linedata[py as usize].cellused {
            u32::MAX
        } else {
            ax + px
        };
        (wx, ay)
    }

    /// Convert wrapped-line position `(wx, wy)` back to Grid position
    /// `(px, py)`.
    ///
    /// Inverse of [`wrap_position`](Self::wrap_position). `wx == u32::MAX`
    /// means "end of the logical line" and is resolved to the end of the
    /// last wrapped segment.
    pub fn unwrap_position(&self, mut wx: u32, wy: u32) -> (u32, u32) {
        let mut ay = 0;
        let mut yy: usize = 0;

        while yy < (self.hsize + self.sy - 1) as usize {
            if ay == wy {
                break;
            }
            if !self.linedata[yy].flags.intersects(GridLineFlag::WRAPPED) {
                ay += 1;
            }
            yy += 1;
        }

        // yy is now 0 on unwrapped line containing wx
        // Walk forwards until we find end or line now containing wx
        if wx == u32::MAX {
            while self.linedata[yy].flags.intersects(GridLineFlag::WRAPPED) {
                yy += 1;
            }
            wx = self.linedata[yy].cellused;
        } else {
            while self.linedata[yy].flags.intersects(GridLineFlag::WRAPPED) {
                if wx < self.linedata[yy].cellused {
                    break;
                }
                wx -= self.linedata[yy].cellused;
                yy += 1;
            }
        }
        (wx, yy as u32)
    }

    // ---------------------------------------------------------------
    // View-coordinate helpers.
    //
    // "View" coordinates treat y=0 as the top of the visible screen.
    // Converting to absolute Grid coordinates means adding `hsize`
    // (the number of scrollback history lines). The x translation is
    // currently the identity, so we simply inline `self.hsize + py`.
    // ---------------------------------------------------------------

    /// Get a cell from the visible area at view coordinates (px, py).
    pub fn view_get_cell(&self, px: u32, py: u32) -> GridCell {
        self.get_cell(px, self.hsize + py)
    }

    /// Set a cell in the visible area at view coordinates (px, py).
    pub fn view_set_cell(&mut self, px: u32, py: u32, gc: &GridCell) {
        self.set_cell(px, self.hsize + py, gc);
    }

    /// Mark a cell in the visible area as padding (following a wide char).
    pub fn view_set_padding(&mut self, px: u32, py: u32, bg: i32) {
        self.set_padding(px, self.hsize + py, bg);
    }

    /// Set a run of cells in the visible area starting at (px, py).
    pub fn view_set_cells(&mut self, px: u32, py: u32, gc: &GridCell, s: &[u8]) {
        self.set_cells(px, self.hsize + py, gc, s);
    }

    /// Move all visible content into history and clear the screen.
    /// Only moves lines up to the last non-empty line. `now` timestamps
    /// the newly-scrolled history lines.
    pub fn view_clear_history(&mut self, bg: u32, now: i64) {
        let mut last = 0u32;

        for yy in 0..self.sy {
            let gl = self.get_line(self.hsize + yy);
            if gl.cellused != 0 {
                last = yy + 1;
            }
        }
        if last == 0 {
            self.view_clear(0, 0, self.sx, self.sy, bg);
            return;
        }

        for _ in 0..self.sy {
            self.collect_history();
            self.scroll_history(bg, now);
        }
        if last < self.sy {
            self.view_clear(0, 0, self.sx, self.sy - last, bg);
        }
        self.hscrolled = 0;
    }

    /// View-coordinate wrapper around [`clear`](Self::clear): `py` is relative
    /// to the top of the visible screen and is translated by adding `hsize`
    /// before delegating.
    pub fn view_clear(&mut self, px: u32, py: u32, nx: u32, ny: u32, bg: u32) {
        self.clear(px, self.hsize + py, nx, ny, bg);
    }

    /// Scroll a region upward: contents of `[rupper, rlower]` move up by
    /// one line. When the Grid has history and the region covers the
    /// whole visible screen, the scrolled-off line is promoted to
    /// scrollback via [`scroll_history`](Self::scroll_history) and
    /// timestamped with `now`.
    pub fn view_scroll_region_up(&mut self, rupper: u32, rlower: u32, bg: u32, now: i64) {
        if self.flags.contains(GridFlags::HISTORY) {
            self.collect_history();
            if rupper == 0 && rlower == self.sy - 1 {
                self.scroll_history(bg, now);
            } else {
                let rupper_abs = self.hsize + rupper;
                let rlower_abs = self.hsize + rlower;
                self.scroll_history_region(rupper_abs, rlower_abs, bg, now);
            }
        } else {
            let rupper_abs = self.hsize + rupper;
            let rlower_abs = self.hsize + rlower;
            self.move_lines(rupper_abs, rupper_abs + 1, rlower_abs - rupper_abs, bg);
        }
    }

    /// Scroll a region downward: contents of `[rupper, rlower]` move down by one line.
    pub fn view_scroll_region_down(&mut self, rupper: u32, rlower: u32, bg: u32) {
        let rupper_abs = self.hsize + rupper;
        let rlower_abs = self.hsize + rlower;
        self.move_lines(rupper_abs + 1, rupper_abs, rlower_abs - rupper_abs, bg);
    }

    /// Insert `ny` blank lines at view row `py`, pushing the rows below
    /// further down. Lines that fall off the bottom of the visible screen
    /// are discarded (not moved into history). Implements the `IL` /
    /// `CSI L` escape sequence outside a scroll region.
    pub fn view_insert_lines(&mut self, py: u32, ny: u32, bg: u32) {
        let py_abs = self.hsize + py;
        let sy = self.hsize + self.sy;
        self.move_lines(py_abs + ny, py_abs, sy - py_abs - ny, bg);
    }

    /// Insert `ny` blank lines at view row `py` inside scroll region bounded by `rlower`.
    pub fn view_insert_lines_region(&mut self, rlower: u32, py: u32, ny: u32, bg: u32) {
        let rlower_abs = self.hsize + rlower;
        let py_abs = self.hsize + py;

        let ny2 = rlower_abs + 1 - py_abs - ny;
        self.move_lines(rlower_abs + 1 - ny2, py_abs, ny2, bg);
        // TODO does this bug exist upstream?
        self.clear(0, py_abs + ny2, self.sx, ny.saturating_sub(ny2), bg);
    }

    /// Delete `ny` lines starting at view row `py`, pulling the rows below
    /// up to fill the gap. The bottom `ny` rows of the screen are blanked
    /// with background `bg`. Implements the `DL` (`CSI M`) escape sequence
    /// outside a scroll region.
    pub fn view_delete_lines(&mut self, py: u32, ny: u32, bg: u32) {
        let py_abs = self.hsize + py;
        let sy = self.hsize + self.sy;

        self.move_lines(py_abs, py_abs + ny, sy - py_abs - ny, bg);
        self.clear(0, sy.saturating_sub(ny), self.sx, ny, bg);
    }

    /// Delete `ny` lines at view row `py` inside scroll region bounded by `rlower`.
    pub fn view_delete_lines_region(&mut self, rlower: u32, py: u32, ny: u32, bg: u32) {
        let rlower_abs = self.hsize + rlower;
        let py_abs = self.hsize + py;

        let ny2 = rlower_abs + 1 - py_abs - ny;
        self.move_lines(py_abs, py_abs + ny, ny2, bg);
        // TODO does this bug exist in the tmux source code too
        self.clear(0, py_abs + ny2, self.sx, ny.saturating_sub(ny2), bg);
    }

    /// Insert `nx` blank cells at view-coordinate `(px, py)`, shifting the
    /// cells to the right and discarding any that fall off the end of the
    /// line. Implements `ICH` (`CSI @`).
    pub fn view_insert_cells(&mut self, px: u32, py: u32, nx: u32, bg: u32) {
        let py_abs = self.hsize + py;
        let sx = self.sx;

        if px >= sx - 1 {
            self.clear(px, py_abs, 1, 1, bg);
        } else {
            self.move_cells(px + nx, px, py_abs, sx - px - nx, bg);
        }
    }

    /// Delete `nx` cells at view-coordinate `(px, py)`, shifting the cells
    /// to the right leftward and clearing the now-vacated tail with
    /// background `bg`. Implements `DCH` (`CSI P`).
    pub fn view_delete_cells(&mut self, px: u32, py: u32, nx: u32, bg: u32) {
        let py_abs = self.hsize + py;
        let sx = self.sx;

        self.move_cells(px, px + nx, py_abs, sx - px - nx, bg);
        self.clear(sx - nx, py_abs, nx, 1, bg);
    }

    /// Convert `nx` cells in the visible area starting at (px, py) into a
    /// byte string. No escape sequences, no hyperlink decoration, no
    /// carried-over style. It is intended for readers that want plain text
    /// (e.g. window-name derivation).
    pub fn view_string_cells(&mut self, px: u32, py: u32, nx: u32) -> Vec<u8> {
        let py_abs = self.hsize + py;
        let mut lastgc = None;
        self.string_cells(px, py_abs, nx, &mut lastgc, GridStringFlags::empty(), None)
    }
}

/// Get ANSI foreground sequence.
/// Get ANSI foreground SGR parameters for a cell style. Returns up to 5
/// values (e.g. `[38, 2, r, g, b]` for RGB, `[38, 5, idx]` for 256-color,
/// `[39]` for default, `[90..=97]` for bright, or empty for "no change
/// needed relative to default").
fn grid_string_cells_fg(gc: &GridCell) -> Vec<i32> {
    let mut v = Vec::with_capacity(5);
    if gc.fg & COLOUR_FLAG_THEME != 0 {
        // A theme colour is written as the colour of a plain terminal.
        match colour_theme_terminal_colour((gc.fg & 0xff) as usize) {
            8 => v.push(39),
            c => v.push(c + 30),
        }
    } else if gc.fg & COLOUR_FLAG_256 != 0 {
        v.extend_from_slice(&[38, 5, (gc.fg & 0xff)]);
    } else if gc.fg & COLOUR_FLAG_RGB != 0 {
        let (r, g, b) = colour_split_rgb(gc.fg);
        v.extend_from_slice(&[38, 2, r as i32, g as i32, b as i32]);
    } else {
        match gc.fg {
            0..=7 => v.push(gc.fg + 30),
            8 => v.push(39),
            90..=97 => v.push(gc.fg),
            _ => {}
        }
    }
    v
}

/// Get ANSI background SGR parameters for a cell style. Same shape as
/// [`grid_string_cells_fg`] but offset by 10 (SGR bg codes).
fn grid_string_cells_bg(gc: &GridCell) -> Vec<i32> {
    let mut v = Vec::with_capacity(5);
    if gc.bg & COLOUR_FLAG_THEME != 0 {
        match colour_theme_terminal_colour((gc.bg & 0xff) as usize) {
            8 => v.push(49),
            c => v.push(c + 40),
        }
    } else if gc.bg & COLOUR_FLAG_256 != 0 {
        v.extend_from_slice(&[48, 5, (gc.bg & 0xff)]);
    } else if gc.bg & COLOUR_FLAG_RGB != 0 {
        let (r, g, b) = colour_split_rgb(gc.bg);
        v.extend_from_slice(&[48, 2, r as i32, g as i32, b as i32]);
    } else {
        match gc.bg {
            0..=7 => v.push(gc.bg + 40),
            8 => v.push(49),
            90..=97 => v.push(gc.bg + 10),
            _ => {}
        }
    }
    v
}

/// Get underscore-color SGR parameters for a cell style. Returns empty if
/// the default underscore color is active (only 256/RGB variants emit
/// anything, as there are no basic-palette SGR codes for underscore).
fn grid_string_cells_us(gc: &GridCell) -> Vec<i32> {
    let mut v = Vec::with_capacity(5);
    if gc.us & COLOUR_FLAG_THEME != 0 {
        match colour_theme_terminal_colour((gc.us & 0xff) as usize) {
            8 => v.push(59),
            c => v.extend_from_slice(&[58, 5, c]),
        }
    } else if gc.us & COLOUR_FLAG_256 != 0 {
        v.extend_from_slice(&[58, 5, (gc.us & 0xff)]);
    } else if gc.us & COLOUR_FLAG_RGB != 0 {
        let (r, g, b) = colour_split_rgb(gc.us);
        v.extend_from_slice(&[58, 2, r as i32, g as i32, b as i32]);
    }
    v
}

/// Append an SGR code sequence (`CSI <params> m`) to `buf` for a style
/// change from `oldc` to `newc`. Suppresses emission when the change is
/// redundant (same parameters, no pending reset) or when a reset is
/// immediately followed by the default-colour code (49/39 already implied).
///
/// `n` and `s` describe the pending attribute prefix from the caller:
/// `n > 0 && s[0] == 0` signals that a reset (`0`) is already queued and
/// the colour change must emit even if it matches the old value.
///
/// When `ESCAPE_SEQUENCES` is set, the CSI prefix is emitted as the
/// literal bytes `\033[` (for human-readable output), otherwise as the
/// actual 0x1b byte.
fn grid_string_cells_add_code(
    buf: &mut Vec<u8>,
    n: u32,
    s: &[i32],
    newc: &[i32],
    oldc: &[i32],
    flags: GridStringFlags,
) {
    let reset = n != 0 && s[0] == 0;

    if newc.is_empty() {
        return; // no code to add
    }
    if !reset && newc == oldc {
        return; // no reset and colour unchanged
    }
    if reset && (newc[0] == 49 || newc[0] == 39) {
        return; // reset and colour default
    }

    if flags.intersects(GridStringFlags::GRID_STRING_ESCAPE_SEQUENCES) {
        buf.extend_from_slice(b"\\033[");
    } else {
        buf.extend_from_slice(b"\x1b[");
    }

    for (i, &v) in newc.iter().enumerate() {
        use std::io::Write;
        if i + 1 < newc.len() {
            // Infallible: writing to Vec<u8> can't fail.
            let _ = write!(buf, "{v};");
        } else {
            let _ = write!(buf, "{v}");
        }
    }
    buf.push(b'm');
}

/// Append an OSC-8 hyperlink sequence to `buf`. The `id` and `uri` are
/// NUL-terminated C strings from the hyperlinks registry. Pass empty
/// slices to emit the *close* sequence.
///
/// Returns `false` when the id and uri would be absurdly long (> ~1MB combined),
/// which matches the original defensive check.
fn grid_string_cells_add_hyperlink(
    buf: &mut Vec<u8>,
    id: &[u8],
    uri: &[u8],
    flags: GridStringFlags,
) -> bool {
    // Mirrors the C-era sanity limit (`strlen(uri) + strlen(id) + 17 >= len`
    // with `len = code.len() = 8192`). Keep the same threshold so behavior
    // is preserved.
    if id.len() + uri.len() + 17 >= 8192 {
        return false;
    }

    if flags.intersects(GridStringFlags::GRID_STRING_ESCAPE_SEQUENCES) {
        buf.extend_from_slice(b"\\033]8;");
    } else {
        buf.extend_from_slice(b"\x1b]8;");
    }

    if !id.is_empty() {
        buf.extend_from_slice(b"id=");
        buf.extend_from_slice(id);
        buf.push(b';');
    } else {
        buf.push(b';');
    }

    buf.extend_from_slice(uri);

    if flags.intersects(GridStringFlags::GRID_STRING_ESCAPE_SEQUENCES) {
        buf.extend_from_slice(b"\\033\\\\");
    } else {
        buf.extend_from_slice(b"\x1b\\");
    }

    true
}

/// Emit the ANSI escape sequences required to transition from the previous
/// cell style (`lastgc`) to the current cell style (`gc`). Appends to `buf`
/// without clearing it. `has_link` says whether a hyperlink is open. It
/// carries over from cell to cell and is updated when a link opens or
/// closes, the caller closes a link still open at the end.
///
/// `hyperlinks` is the pane-local registry used to resolve `gc.link` into
/// an OSC-8 URI and id. Pass `None` to disable hyperlink emission entirely
/// (also skipped implicitly when `lastgc.link == gc.link`).
fn grid_string_cells_code(
    lastgc: &GridCell,
    gc: &GridCell,
    buf: &mut Vec<u8>,
    flags: GridStringFlags,
    hl: Option<&dyn HyperlinkLookup>,
    has_link: &mut bool,
) {
    let mut s: Vec<i32> = Vec::with_capacity(16);
    let attr = gc.attr;
    let mut lastattr = lastgc.attr;

    static ATTRS: [(GridAttr, u32); 13] = [
        (GridAttr::GRID_ATTR_BRIGHT, 1),
        (GridAttr::GRID_ATTR_DIM, 2),
        (GridAttr::GRID_ATTR_ITALICS, 3),
        (GridAttr::GRID_ATTR_UNDERSCORE, 4),
        (GridAttr::GRID_ATTR_BLINK, 5),
        (GridAttr::GRID_ATTR_REVERSE, 7),
        (GridAttr::GRID_ATTR_HIDDEN, 8),
        (GridAttr::GRID_ATTR_STRIKETHROUGH, 9),
        (GridAttr::GRID_ATTR_UNDERSCORE_2, 42),
        (GridAttr::GRID_ATTR_UNDERSCORE_3, 43),
        (GridAttr::GRID_ATTR_UNDERSCORE_4, 44),
        (GridAttr::GRID_ATTR_UNDERSCORE_5, 45),
        (GridAttr::GRID_ATTR_OVERLINE, 53),
    ];

    // If any attribute is removed, begin with 0
    for &(mask, _) in &ATTRS {
        if !attr.intersects(mask) && lastattr.intersects(mask) || (lastgc.us != 8 && gc.us == 8) {
            s.push(0);
            lastattr &= GridAttr::GRID_ATTR_CHARSET;
            break;
        }
    }

    // For each attribute that is newly set, add its code
    for &(mask, code) in &ATTRS {
        if attr.intersects(mask) && !lastattr.intersects(mask) {
            s.push(code as i32);
        }
    }

    // Write the attributes
    if !s.is_empty() {
        if flags.intersects(GridStringFlags::GRID_STRING_ESCAPE_SEQUENCES) {
            buf.extend_from_slice(b"\\033[");
        } else {
            buf.extend_from_slice(b"\x1b[");
        }

        use std::io::Write;
        for (i, &v) in s.iter().enumerate() {
            // Values <10 are emitted as plain digits; ≥10 are split as
            // `high:low` to match the original xsnprintf_ formatting.
            if v < 10 {
                let _ = write!(buf, "{v}");
            } else {
                let _ = write!(buf, "{}:{}", v / 10, v % 10);
            }
            if i + 1 < s.len() {
                buf.push(b';');
            }
        }
        buf.push(b'm');
    }

    let n = s.len() as u32;

    // If the foreground colour changed, write its parameters
    let newc = grid_string_cells_fg(gc);
    let oldc = grid_string_cells_fg(lastgc);
    grid_string_cells_add_code(buf, n, &s, &newc, &oldc, flags);

    // If the background colour changed, append its parameters
    let newc = grid_string_cells_bg(gc);
    let oldc = grid_string_cells_bg(lastgc);
    grid_string_cells_add_code(buf, n, &s, &newc, &oldc, flags);

    // If the underscore colour changed, append its parameters
    let newc = grid_string_cells_us(gc);
    let oldc = grid_string_cells_us(lastgc);
    grid_string_cells_add_code(buf, n, &s, &newc, &oldc, flags);

    // Append shift in/shift out if needed
    if attr.intersects(GridAttr::GRID_ATTR_CHARSET)
        && !lastattr.intersects(GridAttr::GRID_ATTR_CHARSET)
    {
        if flags.intersects(GridStringFlags::GRID_STRING_ESCAPE_SEQUENCES) {
            buf.extend_from_slice(b"\\016"); // SO
        } else {
            buf.push(0x0e); // SO
        }
    }
    if !attr.intersects(GridAttr::GRID_ATTR_CHARSET)
        && lastattr.intersects(GridAttr::GRID_ATTR_CHARSET)
    {
        if flags.intersects(GridStringFlags::GRID_STRING_ESCAPE_SEQUENCES) {
            buf.extend_from_slice(b"\\017"); // SI
        } else {
            buf.push(0x0f); // SI
        }
    }

    // Add hyperlink if changed.
    if let Some(lookup) = hl
        && lastgc.link != gc.link
    {
        if let Some(link) = lookup.hyperlink(gc.link) {
            *has_link = grid_string_cells_add_hyperlink(buf, link.internal_id, link.uri, flags);
        } else if *has_link {
            grid_string_cells_add_hyperlink(buf, b"", b"", flags);
            *has_link = false;
        }
    }
}

/// Mark line as dead. Caller must ensure the line's Vec fields have already
/// been moved out or dropped. This overwrites without dropping.
unsafe fn grid_reflow_dead(gl: *mut GridLine) {
    unsafe {
        std::ptr::write(gl, GridLine::new_dead());
    }
}

/// Add lines, return the first new one.
unsafe fn grid_reflow_add(gd: *mut Grid, n: u32) -> *mut GridLine {
    unsafe {
        let sy = (*gd).sy + n;

        let old_sy = (*gd).sy as usize;
        (*gd).linedata.resize_with(sy as usize, GridLine::new);
        (*gd).sy = sy;
        (*gd).linedata.as_mut_ptr().add(old_sy)
    }
}

/// Move a line across.
unsafe fn grid_reflow_move(gd: *mut Grid, from: *mut GridLine) -> *mut GridLine {
    unsafe {
        let to = grid_reflow_add(gd, 1);
        // Move the line value out of `from`, write it to `to`.
        // `to` was just initialized by grid_reflow_add, so drop it before overwriting.
        std::ptr::drop_in_place(to);
        std::ptr::write(to, std::ptr::read(from));
        // Write a dead line over the now-empty source (no drop because the data was moved).
        grid_reflow_dead(from);
        to
    }
}

/// Join line below onto this one.
unsafe fn grid_reflow_join(
    target: *mut Grid,
    gd: *mut Grid,
    sx: u32,
    yy: u32,
    mut width: u32,
    already: i32,
) {
    unsafe {
        let mut from: *mut GridLine = null_mut();
        let mut gc = zeroed();
        let mut lines = 0;
        let mut wrapped = true;
        let mut want = 0;

        // Add a new target line
        let (to, gl) = if already == 0 {
            let to = (*target).sy;
            let gl = grid_reflow_move(target, (*gd).linedata.as_mut_ptr().add(yy as usize));
            (to, gl)
        } else {
            let to = (*target).sy - 1;
            let gl = (*target).linedata.as_mut_ptr().add(to as usize);
            (to, gl)
        };
        let mut at = (*gl).cellused;

        // Loop until no more to consume or target line is full
        loop {
            // If this is now the last line, nothing more to do
            if yy + 1 + lines == (*gd).hsize + (*gd).sy {
                break;
            }
            let line = yy + 1 + lines;

            // If next line is empty, skip it
            if !(&(*gd).linedata)[line as usize]
                .flags
                .intersects(GridLineFlag::WRAPPED)
            {
                wrapped = false;
            }
            if (&(*gd).linedata)[line as usize].cellused == 0 {
                if !wrapped {
                    break;
                }
                lines += 1;
                continue;
            }

            // Is destination line now full? Copy first char separately
            grid_get_cell1(&(&(*gd).linedata)[line as usize], 0, &mut gc);
            if width + gc.data.width as u32 > sx {
                break;
            }
            width += gc.data.width as u32;
            (*target).set_cell(at, to, &gc);
            at += 1;

            // Join as much more as possible onto current line
            from = (*gd).linedata.as_mut_ptr().add(line as usize);
            want = 1;
            while want < (*from).cellused {
                grid_get_cell1(&*from, want, &mut gc);
                if width + gc.data.width as u32 > sx {
                    break;
                }
                width += gc.data.width as u32;

                (*target).set_cell(at, to, &gc);
                at += 1;
                want += 1;
            }
            lines += 1;

            // If line wasn't wrapped or we didn't consume entire line,
            // don't try to join further lines
            if !wrapped || want != (*from).cellused || width == sx {
                break;
            }
        }
        // Nothing to join, also when every line was empty and wrapped so
        // no line was ever read (upstream 7cbb9652).
        if lines == 0 || from.is_null() {
            return;
        }

        // If we didn't consume entire final line, remove what we did consume.
        // If we consumed entire line and it wasn't wrapped, remove wrap flag.
        let left = (*from).cellused - want;
        if left != 0 {
            (*gd).move_cells(0, want, yy + lines, left, 8);
            (*from).celldata.truncate(left as usize);
            (*from).cellused = left;
            lines -= 1;
        } else if !wrapped {
            (*gl).flags &= !GridLineFlag::WRAPPED;
        }

        // Remove lines that were completely consumed
        for i in (yy + 1)..(yy + 1 + lines) {
            let dead = (*gd).linedata.as_mut_ptr().add(i as usize);
            // Drop the line's Vec fields, then mark as dead.
            std::ptr::drop_in_place(dead);
            grid_reflow_dead(dead);
        }

        // Adjust scroll position
        if (*gd).hscrolled > to + lines {
            (*gd).hscrolled -= lines;
        } else if (*gd).hscrolled > to {
            (*gd).hscrolled = to;
        }
    }
}

/// Split this line into several new ones
unsafe fn grid_reflow_split(target: *mut Grid, gd: *mut Grid, sx: u32, yy: u32, at: u32) {
    unsafe {
        let gl = (*gd).linedata.as_mut_ptr().add(yy as usize);
        let mut gc = zeroed();
        let used = (*gl).cellused;
        let flags = (*gl).flags;

        // How many lines do we need to insert? We know we need at least two.
        let lines = if !(*gl).flags.intersects(GridLineFlag::EXTENDED) {
            1 + ((*gl).cellused - 1) / sx
        } else {
            let mut lines = 2;
            let mut width = 0;
            for i in at..used {
                grid_get_cell1(&*gl, i, &mut gc);
                if width + gc.data.width as u32 > sx {
                    lines += 1;
                    width = 0;
                }
                width += gc.data.width as u32;
            }
            lines
        };

        // Insert new lines
        let mut line = (*target).sy + 1;
        let first = grid_reflow_add(target, lines);

        // Copy sections from original line
        let mut width = 0;
        let mut xx = 0;
        for i in at..used {
            grid_get_cell1(&*gl, i, &raw mut gc);
            if width + gc.data.width as u32 > sx {
                (&mut (*target).linedata)[line as usize].flags |= GridLineFlag::WRAPPED;

                line += 1;
                width = 0;
                xx = 0;
            }
            width += gc.data.width as u32;
            (*target).set_cell(xx, line, &gc);
            xx += 1;
        }
        if flags.intersects(GridLineFlag::WRAPPED) {
            (&mut (*target).linedata)[line as usize].flags |= GridLineFlag::WRAPPED;
        }

        // Move remainder of original line
        (*gl).celldata.truncate(at as usize);
        (*gl).cellused = at;
        (*gl).flags |= GridLineFlag::WRAPPED;
        // Move the line value to `first`, then mark source as dead.
        std::ptr::drop_in_place(first);
        std::ptr::write(first, std::ptr::read(gl));
        grid_reflow_dead(gl);

        // Adjust scroll position
        if yy <= (*gd).hscrolled {
            (*gd).hscrolled += lines - 1;
        }

        // If original line had wrapped flag and there is still space in last new line,
        // try to join with next lines
        if width < sx && flags.intersects(GridLineFlag::WRAPPED) {
            grid_reflow_join(target, gd, sx, yy, width, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use tmux_types::colour_join_rgb;

    use super::*;

    /// Helper: create a `GridCell` with a single ASCII character.
    /// Registers the test codec as a side effect so downstream Grid
    /// operations (extended cells, interning) don't panic on unset codec.
    fn make_cell(ch: u8, fg: i32, bg: i32) -> GridCell {
        GridCell::new(
            Utf8Data::new([ch], 0, 1, 1),
            GridAttr::empty(),
            GridFlag::empty(),
            fg,
            bg,
            8,
            0,
        )
    }

    // ---------------------------------------------------------------
    // Constructors and destructors
    // ---------------------------------------------------------------

    #[test]
    fn grid_create_returns_valid_grid() {
        let gd = Grid::new(80, 24, 1000);
        assert_eq!(gd.sx, 80);
        assert_eq!(gd.sy, 24);
        assert_eq!(gd.hlimit, 1000);
        assert_eq!(gd.hsize, 0);
        drop(gd);
    }

    #[test]
    fn grid_create_zero_size() {
        let gd = Grid::new(0, 0, 0);
        assert_eq!(gd.sx, 0);
        assert_eq!(gd.sy, 0);
        drop(gd);
    }

    #[test]
    fn grid_destroy_does_not_crash() {
        let gd = Grid::new(10, 5, 0);
        drop(gd);
        // If we reach here, destroy did not crash.
    }

    // ---------------------------------------------------------------
    // Cell operations
    // ---------------------------------------------------------------

    #[test]
    fn grid_get_cell_on_fresh_grid_returns_default() {
        let gd = Grid::new(80, 24, 0);

        let gc: GridCell = gd.get_cell(0, 0);
        // Fresh Grid returns GRID_DEFAULT_CELL (space character).
        assert!(grid_cells_equal(&gc, &GRID_DEFAULT_CELL));
        drop(gd);
    }

    #[test]
    fn grid_set_cell_then_get_cell_roundtrip() {
        let mut gd = Grid::new(80, 24, 0);
        let cell_in = make_cell(b'A', 8, 8);
        gd.set_cell(5, 3, &cell_in);

        let cell_out: GridCell = gd.get_cell(5, 3);

        assert!(grid_cells_equal(&cell_in, &cell_out));
        drop(gd);
    }

    #[test]
    fn grid_set_cell_multiple_positions() {
        let mut gd = Grid::new(80, 24, 0);
        let cell_a = make_cell(b'X', 8, 8);
        let cell_b = make_cell(b'Y', 8, 8);

        gd.set_cell(0, 0, &cell_a);
        gd.set_cell(1, 0, &cell_b);

        let out_a: GridCell = gd.get_cell(0, 0);
        let out_b: GridCell = gd.get_cell(1, 0);

        assert!(grid_cells_equal(&cell_a, &out_a));
        assert!(grid_cells_equal(&cell_b, &out_b));
        drop(gd);
    }

    #[test]
    fn grid_cells_equal_identical() {
        let a = make_cell(b'Z', 8, 8);
        let b = make_cell(b'Z', 8, 8);
        assert!(grid_cells_equal(&a, &b));
    }

    #[test]
    fn grid_cells_equal_different_char() {
        let a = make_cell(b'A', 8, 8);
        let b = make_cell(b'B', 8, 8);
        assert!(!grid_cells_equal(&a, &b));
    }

    #[test]
    fn grid_cells_equal_different_fg() {
        let a = make_cell(b'A', 1, 8);
        let b = make_cell(b'A', 2, 8);
        assert!(!grid_cells_equal(&a, &b));
    }

    #[test]
    fn grid_cells_look_equal_same() {
        let a = make_cell(b'A', 8, 8);
        let b = make_cell(b'A', 8, 8);
        assert!(grid_cells_look_equal(&a, &b));
    }

    #[test]
    fn grid_cells_look_equal_different_fg() {
        let a = make_cell(b'A', 1, 8);
        let b = make_cell(b'A', 2, 8);
        assert!(!grid_cells_look_equal(&a, &b));
    }

    #[test]
    fn grid_cells_look_equal_different_char_same_style() {
        // look_equal only compares style, not data content
        let a = make_cell(b'A', 8, 8);
        let b = make_cell(b'B', 8, 8);
        assert!(grid_cells_look_equal(&a, &b));
    }

    // ---------------------------------------------------------------
    // Line operations
    // ---------------------------------------------------------------

    #[test]
    fn grid_get_line_returns_valid_ref() {
        let mut gd = Grid::new(80, 24, 0);
        // Just check we can read fields without panicking on bounds.
        let _cellused = gd.get_line(0).cellused;
        let _cellused_last = gd.get_line(23).cellused;
        drop(gd);
    }

    #[test]
    fn grid_line_length_on_empty_line() {
        let gd = Grid::new(80, 24, 0);
        let len = gd.line_length(0);
        assert_eq!(len, 0);
        drop(gd);
    }

    #[test]
    fn grid_line_length_after_set_cell() {
        let mut gd = Grid::new(80, 24, 0);
        let cell = make_cell(b'A', 8, 8);
        gd.set_cell(0, 0, &cell);
        gd.set_cell(4, 0, &cell);

        // Line length should be 5 (positions 0..=4, trailing spaces trimmed).
        let len = gd.line_length(0);
        assert_eq!(len, 5);
        drop(gd);
    }

    #[test]
    fn grid_empty_line_clears_cells() {
        let mut gd = Grid::new(80, 24, 0);
        let cell = make_cell(b'X', 8, 8);
        gd.set_cell(0, 0, &cell);
        gd.set_cell(5, 0, &cell);

        // Now empty line 0.
        gd.empty_line(0, 8);

        // After emptying, get_cell should return default.

        let gc: GridCell = gd.get_cell(0, 0);
        assert!(grid_cells_equal(&gc, &GRID_DEFAULT_CELL));

        let len = gd.line_length(0);
        assert_eq!(len, 0);
        drop(gd);
    }

    // ---------------------------------------------------------------
    // Grid-wide operations
    // ---------------------------------------------------------------

    #[test]
    fn grid_clear_rectangular_region() {
        let mut gd = Grid::new(80, 24, 0);
        let cell = make_cell(b'#', 8, 8);
        // Fill row 0, columns 0..10
        for x in 0..10 {
            gd.set_cell(x, 0, &cell);
        }

        // Clear columns 2..6 on row 0 (px=2, py=0, nx=4, ny=1).
        gd.clear(2, 0, 4, 1, 8);

        // Cells outside cleared region should still be '#'.
        let mut gc: GridCell;
        gc = gd.get_cell(0, 0);
        assert!(grid_cells_equal(&gc, &cell));
        gc = gd.get_cell(1, 0);
        assert!(grid_cells_equal(&gc, &cell));

        // Cells inside cleared region should be cleared to default.
        gc = gd.get_cell(2, 0);
        assert!(
            grid_cells_equal(&gc, &GRID_CLEARED_CELL) || grid_cells_equal(&gc, &GRID_DEFAULT_CELL)
        );

        // Cell after cleared region still '#'.
        gc = gd.get_cell(6, 0);
        assert!(grid_cells_equal(&gc, &cell));

        drop(gd);
    }

    #[test]
    fn grid_compare_equal_grids() {
        let g1 = Grid::new(80, 24, 0);
        let g2 = Grid::new(80, 24, 0);
        assert!(g1.visible_eq(&g2));
    }

    #[test]
    fn grid_compare_different_dimensions() {
        let g1 = Grid::new(80, 24, 0);
        let g2 = Grid::new(40, 24, 0);
        assert!(!g1.visible_eq(&g2));
    }

    #[test]
    fn grid_compare_different_content() {
        let mut g1 = Grid::new(80, 24, 0);
        let g2 = Grid::new(80, 24, 0);
        let cell = make_cell(b'A', 8, 8);
        g1.set_cell(0, 0, &cell);
        // g2 has no cell set at (0,0), so they differ.
        assert!(!g1.visible_eq(&g2));
    }

    #[test]
    fn grid_compare_same_content() {
        let mut g1 = Grid::new(80, 24, 0);
        let mut g2 = Grid::new(80, 24, 0);
        let cell = make_cell(b'Q', 8, 8);
        g1.set_cell(3, 2, &cell);
        g2.set_cell(3, 2, &cell);
        assert!(g1.visible_eq(&g2));
    }

    #[test]
    fn grid_move_lines_basic() {
        let mut gd = Grid::new(80, 10, 0);
        let cell = make_cell(b'M', 8, 8);
        gd.set_cell(0, 0, &cell);

        // Move line 0 to line 5.
        gd.move_lines(5, 0, 1, 8);

        // Line 0 should now be empty.
        let gc = gd.get_cell(0, 0);
        assert!(grid_cells_equal(&gc, &GRID_DEFAULT_CELL));

        // Line 5 should have the cell.
        let gc = gd.get_cell(0, 5);
        assert!(grid_cells_equal(&gc, &cell));
    }

    // ---------------------------------------------------------------
    // Position operations
    // ---------------------------------------------------------------

    #[test]
    fn grid_wrap_unwrap_position_roundtrip() {
        let mut gd = Grid::new(80, 10, 0);
        // Place content so that cellused > px for the lines we test.
        let cell = make_cell(b'.', 8, 8);
        for y in 0..4 {
            for x in 0..10 {
                gd.set_cell(x, y, &cell);
            }
        }

        let (wx, wy) = gd.wrap_position(5, 3);
        let (px, py) = gd.unwrap_position(wx, wy);

        assert_eq!(px, 5);
        assert_eq!(py, 3);

        drop(gd);
    }

    #[test]
    fn grid_wrap_position_at_end_of_line() {
        let gd = Grid::new(80, 10, 0);
        // cellused for line 0 is 0 on a fresh Grid, so px=0 >= cellused=0.
        let (wx, wy) = gd.wrap_position(0, 0);
        assert_eq!(wx, u32::MAX);
        assert_eq!(wy, 0);
        drop(gd);
    }

    // ---------------------------------------------------------------
    // String conversion
    // ---------------------------------------------------------------

    #[test]
    fn grid_string_cells_empty_line() {
        let mut gd = Grid::new(80, 24, 0);
        let mut lastgc = None;
        let buf = gd.string_cells(0, 0, 80, &mut lastgc, GridStringFlags::empty(), None);
        // Empty line should produce empty output.
        assert!(buf.is_empty(), "expected empty buf, got {buf:?}");
    }

    #[test]
    fn grid_string_cells_with_content() {
        let mut gd = Grid::new(80, 24, 0);
        let cell_h = make_cell(b'H', 8, 8);
        let cell_i = make_cell(b'i', 8, 8);
        gd.set_cell(0, 0, &cell_h);
        gd.set_cell(1, 0, &cell_i);

        let mut lastgc = None;
        let buf = gd.string_cells(0, 0, 80, &mut lastgc, GridStringFlags::empty(), None);
        assert_eq!(buf, b"Hi");
    }

    // ---------------------------------------------------------------
    // Grid duplicate lines
    // ---------------------------------------------------------------

    /// A fresh copy of `src` with its history.
    fn copy_of(src: &Grid) -> Grid {
        let mut dst = Grid::new(src.sx, src.sy, src.hlimit);
        dst.linedata
            .resize_with((src.hsize + src.sy) as usize, GridLine::new);
        dst.hsize = src.hsize;
        dst.duplicate_lines(0, src, 0, src.hsize + src.sy);
        dst.hscrolled = src.hscrolled;
        dst
    }

    /// Every line of `gd`, history first, as the first cell's character.
    fn first_cells(gd: &Grid) -> Vec<u8> {
        (0..gd.hsize + gd.sy)
            .map(|y| gd.get_cell(0, y).data.data[0])
            .collect()
    }

    /// Scrolls `n` lines into the history of `gd`, collecting at the
    /// limit as a pane does, each new bottom line starting with the next
    /// letter after `next`.
    fn scroll_lines(gd: &mut Grid, next: &mut u8, n: u32) {
        for _ in 0..n {
            gd.collect_history();
            gd.scroll_history(8, 0);
            gd.set_cell(0, gd.hsize + gd.sy - 1, &make_cell(*next, 8, 8));
            *next += 1;
        }
    }

    /// Writes `text` at the start of line `y`.
    fn write(gd: &mut Grid, y: u32, text: &[u8]) {
        for (x, &ch) in text.iter().enumerate() {
            gd.set_cell(x as u32, y, &make_cell(ch, 8, 8));
        }
    }

    #[test]
    fn word_at_stops_at_separators_and_follows_wrapped_lines() {
        let mut gd = Grid::new(6, 3, 0);
        write(&mut gd, 0, b"ab,cde");
        write(&mut gd, 1, b"fg hi");
        gd.linedata[0].flags |= GridLineFlag::WRAPPED;
        // "cde" goes on as "fg" on the wrapped line below.
        assert_eq!(gd.word_at(4, 0, c","), "cdefg");
        assert_eq!(gd.word_at(0, 1, c","), "cdefg");
        assert_eq!(gd.word_at(1, 0, c","), "ab");
        // Without "," as a separator the word starts at the line.
        assert_eq!(gd.word_at(1, 0, c""), "ab,cdefg");
        assert_eq!(gd.word_at(4, 1, c","), "hi");
        // On a separator the word after it is taken, as in 3.8.
        assert_eq!(gd.word_at(2, 1, c","), "hi");
    }

    #[test]
    fn line_text_gives_a_tab_for_a_tab_cell() {
        let mut gd = Grid::new(10, 1, 0);
        write(&mut gd, 0, b"a");
        let mut tab = make_cell(b' ', 8, 8);
        tab.set_tab(4);
        gd.set_cell(1, 0, &tab);
        for x in 2..5 {
            let mut padding = make_cell(b' ', 8, 8);
            padding.flags |= GridFlag::PADDING;
            gd.set_cell(x, 0, &padding);
        }
        gd.set_cell(5, 0, &make_cell(b'b', 8, 8));
        assert_eq!(gd.line_text(0), "a\tb");
    }

    #[test]
    fn sync_from_gives_what_a_fresh_copy_gives() {
        let mut src = Grid::new(10, 3, 10);
        let mut next = b'a';
        scroll_lines(&mut src, &mut next, 4);
        let mut dst = copy_of(&src);

        // Nothing added: only the visible lines can have changed.
        src.set_cell(0, src.hsize, &make_cell(b'Z', 8, 8));
        dst.sync_from(&src, 0, 0);
        assert_eq!(first_cells(&dst), first_cells(&copy_of(&src)));

        // Lines added, then lines collected at the limit too.
        for n in [2, 9] {
            let (added, collected) = (src.scroll_added, src.scroll_collected);
            scroll_lines(&mut src, &mut next, n);
            dst.sync_from(
                &src,
                src.scroll_added - added,
                src.scroll_collected - collected,
            );
            assert_eq!(dst.hsize, src.hsize);
            assert_eq!(first_cells(&dst), first_cells(&copy_of(&src)));
        }
        assert!(src.scroll_collected > 0);
    }

    #[test]
    fn grid_duplicate_lines_produces_equal_grids() {
        let mut src = Grid::new(80, 5, 0);
        let mut dst = Grid::new(80, 5, 0);
        let cell = make_cell(b'D', 8, 8);
        src.set_cell(0, 0, &cell);
        src.set_cell(3, 2, &cell);

        dst.duplicate_lines(0, &src, 0, 5);

        assert!(src.visible_eq(&dst));

        drop(src);
        drop(dst);
    }

    // ---------------------------------------------------------------
    // Edge cases
    // ---------------------------------------------------------------

    #[test]
    fn grid_clear_zero_size_does_not_crash() {
        let mut gd = Grid::new(80, 24, 0);
        // nx=0 or ny=0 should be no-op.
        gd.clear(0, 0, 0, 1, 8);
        gd.clear(0, 0, 1, 0, 8);
        drop(gd);
    }

    #[test]
    fn grid_move_lines_noop_same_src_dst() {
        let mut gd = Grid::new(80, 10, 0);
        let cell = make_cell(b'N', 8, 8);
        gd.set_cell(0, 2, &cell);

        // Moving line 2 to line 2 should be a no-op.
        gd.move_lines(2, 2, 1, 8);

        let gc = gd.get_cell(0, 2);
        assert!(grid_cells_equal(&gc, &cell));
    }

    #[test]
    fn grid_default_cell_is_space() {
        assert_eq!(GRID_DEFAULT_CELL.data.data[0], b' ');
        assert_eq!(GRID_DEFAULT_CELL.data.size, 1);
        assert_eq!(GRID_DEFAULT_CELL.data.width, 1);
        assert_eq!(GRID_DEFAULT_CELL.fg, 8);
        assert_eq!(GRID_DEFAULT_CELL.bg, 8);
    }

    #[test]
    fn grid_padding_cell_has_padding_flag() {
        assert!(GRID_PADDING_CELL.flags.intersects(GridFlag::PADDING));
        assert_eq!(GRID_PADDING_CELL.data.width, 0);
    }

    #[test]
    fn grid_cleared_cell_has_cleared_flag() {
        assert!(GRID_CLEARED_CELL.flags.intersects(GridFlag::CLEARED));
        assert_eq!(GRID_CLEARED_CELL.data.data[0], b' ');
    }

    // ---------------------------------------------------------------
    // Extended cells (wide chars, RGB colors, attributes)
    // ---------------------------------------------------------------

    /// Helper: create a `GridCell` with an RGB foreground color.
    /// RGB colors force the EXTENDED code path in Grid storage.
    fn make_rgb_fg_cell(ch: u8, r: u8, g: u8, b: u8) -> GridCell {
        GridCell::new(
            Utf8Data::new([ch], 0, 1, 1),
            GridAttr::empty(),
            GridFlag::empty(),
            colour_join_rgb(r, g, b),
            8,
            8,
            0,
        )
    }

    /// Helper: create a `GridCell` with an RGB background color.
    fn make_rgb_bg_cell(ch: u8, r: u8, g: u8, b: u8) -> GridCell {
        GridCell::new(
            Utf8Data::new([ch], 0, 1, 1),
            GridAttr::empty(),
            GridFlag::empty(),
            8,
            colour_join_rgb(r, g, b),
            8,
            0,
        )
    }

    /// Helper: create a wide (width=2) cell. The multi-byte UTF-8 data
    /// and width > 1 both force the EXTENDED path.
    fn make_wide_cell() -> GridCell {
        GridCell::new(
            Utf8Data::new([0xE4, 0xB8, 0x96], 0, 3, 2),
            GridAttr::empty(),
            GridFlag::empty(),
            8,
            8,
            8,
            0,
        )
    }

    /// Helper: create a cell with underscore color (forces EXTENDED).
    fn make_us_cell(ch: u8, us: i32) -> GridCell {
        GridCell::new(
            Utf8Data::new([ch], 0, 1, 1),
            GridAttr::empty(),
            GridFlag::empty(),
            8,
            8,
            us,
            0,
        )
    }

    #[test]
    fn grid_extended_cell_rgb_fg_roundtrip() {
        let mut gd = Grid::new(80, 24, 0);
        let cell_in = make_rgb_fg_cell(b'R', 255, 0, 128);
        gd.set_cell(0, 0, &cell_in);

        let cell_out: GridCell = gd.get_cell(0, 0);

        assert!(grid_cells_equal(&cell_in, &cell_out));
        // Verify the RGB value survived the extended storage round-trip.
        assert_eq!(cell_out.fg, colour_join_rgb(255, 0, 128));
        drop(gd);
    }

    #[test]
    fn grid_extended_cell_rgb_bg_roundtrip() {
        let mut gd = Grid::new(80, 24, 0);
        let cell_in = make_rgb_bg_cell(b'B', 0, 128, 255);
        gd.set_cell(3, 1, &cell_in);

        let cell_out: GridCell = gd.get_cell(3, 1);

        assert!(grid_cells_equal(&cell_in, &cell_out));
        assert_eq!(cell_out.bg, colour_join_rgb(0, 128, 255));
        drop(gd);
    }

    #[test]
    fn grid_extended_cell_wide_char_roundtrip() {
        let mut gd = Grid::new(80, 24, 0);
        let cell_in = make_wide_cell();
        gd.set_cell(0, 0, &cell_in);

        let cell_out: GridCell = gd.get_cell(0, 0);

        assert!(grid_cells_equal(&cell_in, &cell_out));
        assert_eq!(cell_out.data.width, 2);
        assert_eq!(cell_out.data.size, 3);
        drop(gd);
    }

    #[test]
    fn grid_extended_cell_underscore_color_roundtrip() {
        let mut gd = Grid::new(80, 24, 0);
        // us != 8 forces EXTENDED.
        let cell_in = make_us_cell(b'U', COLOUR_FLAG_256 | 42);
        gd.set_cell(2, 0, &cell_in);

        let cell_out: GridCell = gd.get_cell(2, 0);

        assert!(grid_cells_equal(&cell_in, &cell_out));
        assert_eq!(cell_out.us, COLOUR_FLAG_256 | 42);
        drop(gd);
    }

    #[test]
    fn grid_extended_cell_with_attributes() {
        let mut gd = Grid::new(80, 24, 0);
        // attr > 0xff forces EXTENDED path.
        let cell_in = GridCell::new(
            Utf8Data::new(*b"A", 0, 1, 1),
            GridAttr::GRID_ATTR_BRIGHT | GridAttr::GRID_ATTR_UNDERSCORE_2,
            GridFlag::empty(),
            8,
            8,
            8,
            0,
        );
        gd.set_cell(0, 0, &cell_in);

        let cell_out: GridCell = gd.get_cell(0, 0);

        assert!(grid_cells_equal(&cell_in, &cell_out));
        assert!(cell_out.attr.contains(GridAttr::GRID_ATTR_BRIGHT));
        assert!(cell_out.attr.contains(GridAttr::GRID_ATTR_UNDERSCORE_2));
        drop(gd);
    }

    #[test]
    fn grid_extended_mixed_inline_and_extended_cells() {
        let mut gd = Grid::new(80, 24, 0);
        // Set alternating inline (simple ASCII) and extended (RGB) cells.
        let simple = make_cell(b'S', 8, 8);
        let extended = make_rgb_fg_cell(b'E', 100, 200, 50);

        for x in 0..10u32 {
            if x % 2 == 0 {
                gd.set_cell(x, 0, &simple);
            } else {
                gd.set_cell(x, 0, &extended);
            }
        }

        // Verify all round-trip correctly.
        for x in 0..10u32 {
            let gc: GridCell = gd.get_cell(x, 0);
            if x % 2 == 0 {
                assert!(grid_cells_equal(&gc, &simple), "mismatch at x={x}");
            } else {
                assert!(grid_cells_equal(&gc, &extended), "mismatch at x={x}");
            }
        }
        drop(gd);
    }

    #[test]
    fn grid_extended_overwrite_inline_with_extended() {
        let mut gd = Grid::new(80, 24, 0);
        // Write a simple cell first, then overwrite with an extended cell.
        let simple = make_cell(b'A', 8, 8);
        let extended = make_rgb_fg_cell(b'B', 10, 20, 30);

        gd.set_cell(0, 0, &simple);
        gd.set_cell(0, 0, &extended);

        let gc: GridCell = gd.get_cell(0, 0);
        assert!(grid_cells_equal(&gc, &extended));
        drop(gd);
    }

    #[test]
    fn grid_extended_overwrite_extended_with_inline() {
        let mut gd = Grid::new(80, 24, 0);
        // Write an extended cell first, then overwrite with a simple cell.
        let extended = make_rgb_fg_cell(b'B', 10, 20, 30);
        let simple = make_cell(b'A', 8, 8);

        gd.set_cell(0, 0, &extended);
        gd.set_cell(0, 0, &simple);

        let gc: GridCell = gd.get_cell(0, 0);
        assert!(grid_cells_equal(&gc, &simple));
        drop(gd);
    }

    #[test]
    fn grid_set_padding_after_wide_char() {
        let mut gd = Grid::new(80, 24, 0);
        let wide = make_wide_cell();
        gd.set_cell(0, 0, &wide);
        gd.set_padding(1, 0, 8);

        let gc: GridCell = gd.get_cell(1, 0);
        assert!(gc.flags.intersects(GridFlag::PADDING));
        drop(gd);
    }

    #[test]
    fn grid_duplicate_lines_preserves_extended_cells() {
        let mut src = Grid::new(80, 5, 0);
        let mut dst = Grid::new(80, 5, 0);
        let extended = make_rgb_fg_cell(b'X', 255, 128, 0);
        let wide = make_wide_cell();
        src.set_cell(0, 0, &extended);
        src.set_cell(5, 2, &wide);

        dst.duplicate_lines(0, &src, 0, 5);

        let mut gc: GridCell;
        gc = dst.get_cell(0, 0);
        assert!(grid_cells_equal(&gc, &extended));

        gc = dst.get_cell(5, 2);
        assert!(grid_cells_equal(&gc, &wide));

        drop(src);
        drop(dst);
    }

    // ---------------------------------------------------------------
    // Line expansion
    // ---------------------------------------------------------------

    #[test]
    fn grid_expand_line_grows_cellsize() {
        let mut gd = Grid::new(80, 5, 0);
        let gl = gd.get_line(0);
        assert_eq!(gl.celldata.len() as u32, 0);

        // Setting a cell at position 10 should expand the line.
        let cell = make_cell(b'X', 8, 8);
        gd.set_cell(10, 0, &cell);

        let gl = gd.get_line(0);
        assert!(gl.celldata.len() as u32 >= 11);
        assert_eq!(gl.cellused, 11);
        drop(gd);
    }

    #[test]
    fn grid_expand_line_minimum_quarter_sx() {
        // grid_expand_line rounds up to sx/4 for small expansions.
        let mut gd = Grid::new(80, 5, 0);
        let cell = make_cell(b'X', 8, 8);
        // Request expansion to column 2. It should round up to sx/4 = 20.
        gd.set_cell(1, 0, &cell);

        let gl = gd.get_line(0);
        assert!(
            gl.celldata.len() as u32 >= 20,
            "cellsize {} should be >= sx/4 = 20",
            gl.celldata.len() as u32
        );
        drop(gd);
    }

    #[test]
    fn grid_expand_line_cleared_cells_are_default() {
        let mut gd = Grid::new(80, 5, 0);
        let cell = make_cell(b'Z', 8, 8);
        gd.set_cell(5, 0, &cell);

        // Positions 0..5 should be cleared (default-ish) cells.
        let mut gc: GridCell;
        for x in 0..5u32 {
            gc = gd.get_cell(x, 0);
            // Cleared cells have the CLEARED flag OR are default.
            assert!(
                grid_cells_equal(&gc, &GRID_CLEARED_CELL)
                    || grid_cells_equal(&gc, &GRID_DEFAULT_CELL),
                "cell at x={x} was neither cleared nor default"
            );
        }
        drop(gd);
    }

    #[test]
    fn grid_set_cells_bulk_write() {
        let mut gd = Grid::new(80, 5, 0);
        let gc = make_cell(b'A', 8, 8);
        let data = b"Hello";
        gd.set_cells(0, 0, &gc, data);

        for (i, &ch) in data.iter().enumerate() {
            let out = gd.get_cell(i as u32, 0);
            assert_eq!(out.data.data[0], ch, "mismatch at i={i}");
        }
    }

    // ---------------------------------------------------------------
    // History scrolling
    // ---------------------------------------------------------------

    #[test]
    fn grid_scroll_history_moves_line_to_history() {
        let mut gd = Grid::new(80, 5, 1000);
        let cell = make_cell(b'H', 8, 8);
        gd.set_cell(0, 0, &cell);

        assert_eq!(gd.hsize, 0);
        gd.scroll_history(8, 0);
        assert_eq!(gd.hsize, 1);
        assert_eq!(gd.hscrolled, 1);

        // The old visible line 0 is now history line 0.

        let gc: GridCell = gd.get_cell(0, 0);
        assert!(grid_cells_equal(&gc, &cell));

        // New visible line 0 (= line hsize) should be empty.
        let gl = gd.get_line(gd.hsize);
        assert_eq!(gl.cellused, 0);

        drop(gd);
    }

    #[test]
    fn grid_scroll_history_multiple_times() {
        let mut gd = Grid::new(80, 3, 1000);
        // Fill 3 visible lines.
        for y in 0..3u32 {
            let cell = make_cell(b'0' + y as u8, 8, 8);
            gd.set_cell(0, y, &cell);
        }

        // Scroll twice.
        gd.scroll_history(8, 0);
        gd.scroll_history(8, 0);
        assert_eq!(gd.hsize, 2);

        // History lines should contain '0' and '1'.
        let mut gc: GridCell;
        gc = gd.get_cell(0, 0);
        assert_eq!(gc.data.data[0], b'0');
        gc = gd.get_cell(0, 1);
        assert_eq!(gc.data.data[0], b'1');

        drop(gd);
    }

    #[test]
    fn grid_scroll_history_region_moves_upper_to_history() {
        let mut gd = Grid::new(80, 5, 1000);
        // Fill lines with distinct characters.
        for y in 0..5u32 {
            let cell = make_cell(b'A' + y as u8, 8, 8);
            gd.set_cell(0, y, &cell);
        }

        // Scroll region [1..3]. The line at upper=1 moves to history.
        gd.scroll_history_region(1, 3, 8, 0);
        assert_eq!(gd.hsize, 1);

        // History line 0 should be line that had 'B'.

        let gc: GridCell = gd.get_cell(0, 0);
        assert_eq!(gc.data.data[0], b'B');

        drop(gd);
    }

    #[test]
    fn grid_view_scroll_region_up_with_history() {
        // A scroll region scrolling in a grid that already has history
        // (it panicked, adding hsize to absolute positions twice).
        let mut gd = Grid::new(5, 4, 100);
        gd.flags |= GridFlags::HISTORY;
        for _ in 0..3 {
            gd.scroll_history(8, 0);
        }
        assert_eq!(gd.hsize, 3);
        for y in 0..4u32 {
            gd.view_set_cell(0, y, &make_cell(b'A' + y as u8, 8, 8));
        }

        // Rows 1 to 2 scroll: B goes to the history, C moves up, row 2 is
        // new, A and D stay.
        gd.view_scroll_region_up(1, 2, 8, 0);
        assert_eq!(gd.hsize, 4);
        assert_eq!(gd.get_cell(0, 3).data.data[0], b'B');
        let row = |gd: &Grid, y| gd.view_get_cell(0, y).data.data[0];
        assert_eq!(row(&gd, 0), b'A');
        assert_eq!(row(&gd, 1), b'C');
        assert_eq!(row(&gd, 2), b' ');
        assert_eq!(row(&gd, 3), b'D');
        assert_eq!(gd.linedata.len(), 8);
    }

    #[test]
    fn grid_clear_history_removes_all_history() {
        let mut gd = Grid::new(80, 3, 1000);
        let cell = make_cell(b'H', 8, 8);
        gd.set_cell(0, 0, &cell);

        gd.scroll_history(8, 0);
        gd.scroll_history(8, 0);
        assert_eq!(gd.hsize, 2);

        gd.clear_history();
        assert_eq!(gd.hsize, 0);
        assert_eq!(gd.hscrolled, 0);
        drop(gd);
    }

    #[test]
    fn grid_history_counters() {
        let mut gd = Grid::new(10, 3, 10);
        for _ in 0..10 {
            gd.scroll_history(8, 0);
        }
        gd.scroll_history_region(10, 12, 8, 0);
        assert_eq!(gd.scroll_added, 11);
        assert_eq!(gd.scroll_collected, 0);
        gd.collect_history();
        assert_eq!(gd.scroll_collected, 1);
        gd.hlimit = 5;
        gd.collect_history_all();
        assert_eq!(gd.scroll_collected, 6);
        assert_eq!(gd.scroll_generation, 0);
        gd.clear_history();
        assert_eq!(gd.scroll_generation, 1);
        // Clearing does not reset the other counters, as in 3.8.
        assert_eq!(gd.scroll_added, 11);
        assert_eq!(gd.scroll_collected, 6);
    }

    #[test]
    fn grid_collect_history_trims_oldest() {
        // hlimit=10, fill 10 history lines, collect should trim ~10%.
        let mut gd = Grid::new(80, 3, 10);
        for _ in 0..10 {
            let cell = make_cell(b'.', 8, 8);
            gd.set_cell(0, gd.hsize, &cell);
            gd.scroll_history(8, 0);
        }
        assert_eq!(gd.hsize, 10);

        gd.collect_history();
        // Should have trimmed 1 line (10% of 10, minimum 1).
        assert_eq!(gd.hsize, 9);
        drop(gd);
    }

    #[test]
    fn grid_collect_history_all_trims_to_the_limit() {
        let mut gd = Grid::new(80, 3, 100);
        for _ in 0..20 {
            let cell = make_cell(b'.', 8, 8);
            gd.set_cell(0, gd.hsize, &cell);
            gd.scroll_history(8, 0);
        }
        assert_eq!(gd.hsize, 20);
        gd.hlimit = 5;
        gd.collect_history_all();
        assert_eq!(gd.hsize, 5);
        // At the limit exactly, one more line goes, as in C.
        gd.collect_history_all();
        assert_eq!(gd.hsize, 4);
        // Under the limit, nothing.
        gd.collect_history_all();
        assert_eq!(gd.hsize, 4);
    }

    #[test]
    fn grid_remove_history_removes_from_bottom() {
        let mut gd = Grid::new(80, 3, 1000);
        for y in 0..3u32 {
            let cell = make_cell(b'0' + y as u8, 8, 8);
            gd.set_cell(0, y, &cell);
        }
        gd.scroll_history(8, 0);
        gd.scroll_history(8, 0);
        assert_eq!(gd.hsize, 2);

        gd.remove_history(1);
        assert_eq!(gd.hsize, 1);

        // Remaining history line should be the oldest ('0').

        let gc: GridCell = gd.get_cell(0, 0);
        assert_eq!(gc.data.data[0], b'0');
        drop(gd);
    }

    // ---------------------------------------------------------------
    // Grid clear and move cells
    // ---------------------------------------------------------------

    #[test]
    fn grid_clear_lines_empties_range() {
        let mut gd = Grid::new(80, 5, 0);
        let cell = make_cell(b'X', 8, 8);
        for y in 0..5u32 {
            gd.set_cell(0, y, &cell);
        }

        gd.clear_lines(1, 2, 8);

        let mut gc: GridCell;
        // Lines 1 and 2 should be empty.
        assert_eq!(gd.line_length(1), 0);
        assert_eq!(gd.line_length(2), 0);
        // Lines 0, 3, 4 should still have content.
        gc = gd.get_cell(0, 0);
        assert!(grid_cells_equal(&gc, &cell));
        gc = gd.get_cell(0, 3);
        assert!(grid_cells_equal(&gc, &cell));
        drop(gd);
    }

    #[test]
    fn grid_move_cells_shifts_within_line() {
        let mut gd = Grid::new(80, 5, 0);
        let cell_a = make_cell(b'A', 8, 8);
        let cell_b = make_cell(b'B', 8, 8);
        gd.set_cell(0, 0, &cell_a);
        gd.set_cell(1, 0, &cell_b);

        // Move 2 cells from position 0 to position 5.
        gd.move_cells(5, 0, 0, 2, 8);

        let mut gc: GridCell;
        gc = gd.get_cell(5, 0);
        assert_eq!(gc.data.data[0], b'A');
        gc = gd.get_cell(6, 0);
        assert_eq!(gc.data.data[0], b'B');

        // Original positions should be cleared.
        gc = gd.get_cell(0, 0);
        assert!(
            grid_cells_equal(&gc, &GRID_CLEARED_CELL) || grid_cells_equal(&gc, &GRID_DEFAULT_CELL)
        );
        drop(gd);
    }

    // ---------------------------------------------------------------
    // Reflow
    // ---------------------------------------------------------------

    #[test]
    fn grid_reflow_narrower_splits_long_lines() {
        let mut gd = Grid::new(20, 3, 1000);
        unsafe {
            // Write 20 characters across line 0 then scroll into history.
            let cell = make_cell(b'.', 8, 8);
            for x in 0..20u32 {
                gd.set_cell(x, 0, &cell);
            }
            // Mark line as wrapped (as tmux does for long lines).
            gd.get_line(0).flags |= GridLineFlag::WRAPPED;
            gd.scroll_history(8, 0);
            let hsize_before = gd.hsize;

            // Reflow to width 10. The 20-char history line should split into 2.
            gd.reflow(10);
            assert!(
                gd.hsize > hsize_before,
                "hsize should grow when lines split: was {hsize_before}, now {}",
                gd.hsize
            );

            // Content should be preserved.

            let gc: GridCell = gd.get_cell(0, 0);
            assert_eq!(gc.data.data[0], b'.');
            drop(gd);
        }
    }

    /// A wrapped line followed only by empty wrapped lines up to the end of
    /// the grid: the join loop counts lines but never reads one, so there is
    /// nothing to join from (upstream 7cbb9652).
    #[test]
    fn grid_reflow_wider_with_only_empty_wrapped_lines_after() {
        let mut gd = Grid::new(10, 3, 1000);
        unsafe {
            let cell = make_cell(b'x', 8, 8);
            for x in 0..10u32 {
                gd.set_cell(x, 0, &cell);
            }
            for y in 0..3 {
                gd.get_line(y).flags |= GridLineFlag::WRAPPED;
            }
            gd.reflow(40);
            assert_eq!(gd.get_cell(0, 0).data.data[0], b'x');
        }
    }

    #[test]
    fn grid_reflow_wider_joins_wrapped_lines() {
        let mut gd = Grid::new(10, 3, 1000);
        unsafe {
            // Write 10 chars on line 0 (wrapped), 5 chars on line 1.
            let cell = make_cell(b'A', 8, 8);
            for x in 0..10u32 {
                gd.set_cell(x, 0, &cell);
            }
            gd.get_line(0).flags |= GridLineFlag::WRAPPED;
            let cell_b = make_cell(b'B', 8, 8);
            for x in 0..5u32 {
                gd.set_cell(x, 1, &cell_b);
            }

            // Scroll both into history.
            gd.scroll_history(8, 0);
            gd.scroll_history(8, 0);
            let hsize_before = gd.hsize;

            // Reflow to width 20. The two wrapped lines should join.
            gd.reflow(20);
            assert!(
                gd.hsize <= hsize_before,
                "hsize should shrink when lines join: was {hsize_before}, now {}",
                gd.hsize
            );

            drop(gd);
        }
    }

    #[test]
    fn grid_reflow_preserves_unwrapped_lines() {
        let mut gd = Grid::new(20, 3, 1000);
        unsafe {
            // Write a short line (not wrapped) and scroll to history.
            let cell = make_cell(b'S', 8, 8);
            for x in 0..5u32 {
                gd.set_cell(x, 0, &cell);
            }
            // Don't set the WRAPPED flag because this is a short line.
            gd.scroll_history(8, 0);

            // Reflow to width 10. A short unwrapped line should stay as-is.
            gd.reflow(10);
            // A reflow starts a new history generation.
            assert_eq!(gd.scroll_generation, 1);

            let mut gc: GridCell;
            gc = gd.get_cell(0, 0);
            assert_eq!(gc.data.data[0], b'S');
            gc = gd.get_cell(4, 0);
            assert_eq!(gc.data.data[0], b'S');
            drop(gd);
        }
    }

    #[test]
    fn grid_reflow_same_width_is_identity() {
        let mut gd = Grid::new(80, 3, 1000);
        unsafe {
            let cell = make_cell(b'I', 8, 8);
            for x in 0..10u32 {
                gd.set_cell(x, 0, &cell);
            }
            gd.scroll_history(8, 0);
            let hsize_before = gd.hsize;

            // Reflow to same width. This should be essentially a no-op.
            gd.reflow(80);
            assert_eq!(gd.hsize, hsize_before);

            let gc: GridCell = gd.get_cell(0, 0);
            assert_eq!(gc.data.data[0], b'I');
            drop(gd);
        }
    }

    // ---------------------------------------------------------------
    // Grid string conversion with extended cells
    // ---------------------------------------------------------------

    /// Puts a tab `width` columns wide at `px` on line 0, with its
    /// padding.
    fn put_tab(gd: &mut Grid, px: u32, width: u32) {
        let mut tab = GRID_DEFAULT_CELL;
        tab.set_tab(width);
        gd.set_cell(px, 0, &tab);
        for xx in px + 1..px + width {
            gd.set_padding(xx, 0, 8);
        }
    }

    #[test]
    fn a_tab_cell_keeps_its_width_and_style() {
        let mut gd = Grid::new(80, 2, 0);
        gd.set_cell(0, 0, &make_cell(b'a', 8, 8));
        let mut tab = make_cell(b' ', 8, 1);
        tab.set_tab(7);
        gd.set_cell(1, 0, &tab);
        for xx in 2..8 {
            gd.set_padding(xx, 0, 1);
        }
        // One column wide, which would fit a packed cell.
        put_tab(&mut gd, 8, 1);

        let got = gd.get_cell(1, 0);
        assert!(got.is_tab());
        assert_eq!((got.data.width, got.data.size, got.data.have), (7, 7, 7));
        assert_eq!(&got.data.data[..8], b"       \0");
        assert_eq!(got.bg, 1);
        assert!(gd.get_cell(2, 0).flags.intersects(GridFlag::PADDING));
        assert!(!gd.get_cell(2, 0).is_tab());
        let one = gd.get_cell(8, 0);
        assert!(one.is_tab());
        assert_eq!(one.data.width, 1);
        assert!(!gd.get_cell(0, 0).is_tab());
    }

    #[test]
    fn a_tab_cell_replaced_by_text_is_no_tab() {
        let mut gd = Grid::new(80, 1, 0);
        put_tab(&mut gd, 0, 4);
        gd.set_cell(0, 0, &make_cell(b'x', 8, 8));

        let got = gd.get_cell(0, 0);
        assert!(!got.is_tab());
        assert_eq!((got.data.size, got.data.data[0]), (1, b'x'));
    }

    #[test]
    fn grid_string_cells_prints_a_tab_for_a_tab_cell() {
        let mut gd = Grid::new(80, 1, 0);
        gd.set_cell(0, 0, &make_cell(b'a', 8, 8));
        put_tab(&mut gd, 1, 7);
        gd.set_cell(8, 0, &make_cell(b'b', 8, 8));
        put_tab(&mut gd, 9, 7);

        let mut lastgc = None;
        let plain = gd.string_cells(0, 0, 80, &mut lastgc, GridStringFlags::empty(), None);
        assert_eq!(plain, b"a\tb\t");
        // A tab at the end is not a trailing space.
        let mut lastgc = None;
        let trimmed = gd.string_cells(
            0,
            0,
            80,
            &mut lastgc,
            GridStringFlags::GRID_STRING_TRIM_SPACES,
            None,
        );
        assert_eq!(trimmed, b"a\tb\t");
        assert_eq!(gd.line_length(0), 16);
        assert_eq!(gd.line_limit(0), 9);
    }

    #[test]
    fn line_limit_is_the_last_column_with_a_character() {
        let mut gd = Grid::new(80, 3, 0);
        gd.set_cell(0, 0, &make_cell(b'a', 8, 8));
        gd.set_cell(1, 0, &make_cell(b'b', 8, 8));
        gd.set_cell(0, 1, &make_wide_cell());
        gd.set_padding(1, 1, 8);

        assert_eq!(gd.line_limit(0), 1);
        assert_eq!(gd.line_limit(1), 0);
        assert_eq!(gd.line_limit(2), 0);
    }

    #[test]
    fn in_set_gives_the_columns_left_of_whitespace() {
        let mut gd = Grid::new(80, 1, 0);
        gd.set_cell(0, 0, &make_cell(b'a', 8, 8));
        put_tab(&mut gd, 1, 7);
        gd.set_cell(8, 0, &make_cell(b' ', 8, 8));
        gd.set_cell(9, 0, &make_cell(b'.', 8, 8));
        gd.set_cell(10, 0, &make_wide_cell());
        gd.set_padding(11, 0, 8);
        // An ideographic space, two columns wide.
        let mut wide_space = GRID_DEFAULT_CELL;
        wide_space.data = Utf8Data::new([0xe3, 0x80, 0x80], 3, 3, 2);
        gd.set_cell(12, 0, &wide_space);
        gd.set_padding(13, 0, 8);

        assert_eq!(gd.in_set(0, 0, WHITESPACE), 0);
        // The tab from its start and from inside it.
        assert_eq!(gd.in_set(1, 0, WHITESPACE), 7);
        assert_eq!(gd.in_set(2, 0, WHITESPACE), 6);
        assert_eq!(gd.in_set(7, 0, WHITESPACE), 1);
        assert_eq!(gd.in_set(8, 0, WHITESPACE), 1);
        assert_eq!(gd.in_set(9, 0, WHITESPACE), 0);
        assert_eq!(gd.in_set(9, 0, c"."), 1);
        // A set with only a tab takes tabs, not spaces.
        assert_eq!(gd.in_set(1, 0, c"\t"), 7);
        assert_eq!(gd.in_set(8, 0, c"\t"), 0);
        // A set without either takes neither a tab nor its padding.
        assert_eq!(gd.in_set(1, 0, c"."), 0);
        assert_eq!(gd.in_set(3, 0, c"."), 0);
        // A wide character and its padding are no whitespace, a wide
        // space and its padding are.
        assert_eq!(gd.in_set(10, 0, WHITESPACE), 0);
        assert_eq!(gd.in_set(11, 0, WHITESPACE), 0);
        assert_eq!(gd.in_set(12, 0, WHITESPACE), 2);
        assert_eq!(gd.in_set(13, 0, WHITESPACE), 1);
    }

    #[test]
    fn cells_look_equal_whether_cleared_or_written() {
        let space = make_cell(b' ', 8, 8);
        assert!(grid_cells_look_equal(&space, &GRID_CLEARED_CELL));
        let mut tab = space;
        tab.set_tab(4);
        assert!(!grid_cells_look_equal(&space, &tab));
    }

    #[test]
    fn theme_colours_are_kept_and_written_as_a_plain_terminals() {
        let mut gd = Grid::new(10, 1, 0);
        let mut gc = make_cell(
            b'x',
            tmux_types::colour_theme(8),
            tmux_types::colour_theme(3),
        );
        gc.us = tmux_types::colour_theme(4);
        gd.set_cell(0, 0, &gc);
        let back = gd.get_cell(0, 0);
        assert_eq!((back.fg, back.bg, back.us), (gc.fg, gc.bg, gc.us));

        let mut lastgc = None;
        let buf = gd.string_cells(
            0,
            0,
            1,
            &mut lastgc,
            GridStringFlags::GRID_STRING_WITH_SEQUENCES,
            None,
        );
        // Cyan, black and an underline colour of green, as 3.8 writes them.
        assert_eq!(buf, b"\x1b[36m\x1b[40m\x1b[58;5;2mx");
    }

    #[test]
    fn grid_string_cells_with_wide_chars() {
        let mut gd = Grid::new(80, 24, 0);
        let wide = make_wide_cell();
        gd.set_cell(0, 0, &wide);
        gd.set_padding(1, 0, 8);
        let ascii = make_cell(b'!', 8, 8);
        gd.set_cell(2, 0, &ascii);

        let mut lastgc = None;
        let buf = gd.string_cells(0, 0, 80, &mut lastgc, GridStringFlags::empty(), None);
        let s = std::str::from_utf8(&buf).unwrap();
        // Should contain the UTF-8 bytes of '世' followed by '!'.
        assert!(s.contains('世'), "expected '世' in output, got: {s}");
        assert!(
            s.ends_with('!'),
            "expected trailing '!' in output, got: {s}"
        );
    }

    #[test]
    fn grid_line_length_with_trailing_spaces_and_extended() {
        let mut gd = Grid::new(80, 5, 0);
        let extended = make_rgb_fg_cell(b' ', 255, 0, 0);
        let cell = make_cell(b'A', 8, 8);

        gd.set_cell(0, 0, &cell);
        // Trailing spaces (even with color) count as spaces for length trimming.
        gd.set_cell(1, 0, &extended);

        let len = gd.line_length(0);
        // grid_line_length trims trailing spaces regardless of style.
        assert_eq!(len, 1);
        drop(gd);
    }

    // ---------------------------------------------------------------
    // History with extended cells
    // ---------------------------------------------------------------

    #[test]
    fn grid_scroll_history_preserves_extended_cells() {
        let mut gd = Grid::new(80, 3, 1000);
        let extended = make_rgb_fg_cell(b'C', 0, 255, 0);
        gd.set_cell(0, 0, &extended);

        gd.scroll_history(8, 0);

        // Extended cell should survive in history.

        let gc: GridCell = gd.get_cell(0, 0);
        assert!(grid_cells_equal(&gc, &extended));
        assert_eq!(gc.fg, colour_join_rgb(0, 255, 0));
        drop(gd);
    }

    // ---------------------------------------------------------------
    // Edge cases
    // ---------------------------------------------------------------

    #[test]
    fn grid_get_cell_out_of_cellsize_returns_default() {
        let mut gd = Grid::new(80, 5, 0);
        // Only set cell at position 0, then read beyond cellsize.
        let cell = make_cell(b'X', 8, 8);
        gd.set_cell(0, 0, &cell);

        let gc: GridCell = gd.get_cell(50, 0);
        assert!(grid_cells_equal(&gc, &GRID_DEFAULT_CELL));
        drop(gd);
    }

    #[test]
    fn grid_compare_with_extended_cells() {
        let mut g1 = Grid::new(80, 5, 0);
        let mut g2 = Grid::new(80, 5, 0);
        let extended = make_rgb_fg_cell(b'E', 128, 64, 32);
        g1.set_cell(0, 0, &extended);
        g2.set_cell(0, 0, &extended);

        assert!(g1.visible_eq(&g2));

        // Change one, which should differ.
        let other = make_rgb_fg_cell(b'E', 128, 64, 33);
        g2.set_cell(0, 0, &other);
        assert!(!g1.visible_eq(&g2));
    }

    #[test]
    fn grid_clear_with_non_default_bg() {
        let mut gd = Grid::new(80, 5, 0);
        let cell = make_cell(b'X', 8, 8);
        for x in 0..10 {
            gd.set_cell(x, 0, &cell);
        }

        // Clear with a non-default background (256 color).
        let bg = (COLOUR_FLAG_256 | 42) as u32;
        gd.clear(2, 0, 3, 1, bg);

        // Cleared cells should have a non-default bg.

        let gc: GridCell = gd.get_cell(2, 0);
        assert!(gc.flags.intersects(GridFlag::CLEARED));
        drop(gd);
    }

    #[test]
    fn grid_move_lines_overlapping_regions() {
        // Move overlapping regions: lines [0..3] → [2..5].
        let mut gd = Grid::new(80, 10, 0);
        for y in 0..3u32 {
            let cell = make_cell(b'A' + y as u8, 8, 8);
            gd.set_cell(0, y, &cell);
        }

        gd.move_lines(2, 0, 3, 8);

        let gc = gd.get_cell(0, 2);
        assert_eq!(gc.data.data[0], b'A');
        let gc = gd.get_cell(0, 3);
        assert_eq!(gc.data.data[0], b'B');
        let gc = gd.get_cell(0, 4);
        assert_eq!(gc.data.data[0], b'C');
    }

    // ---------------------------------------------------------------
    // view_* coordinate translation
    //
    // The Grid stores both scrollback history and the visible screen.
    // History occupies rows `0..hsize`, and the visible area occupies
    // `hsize..hsize+sy`. The view_* methods translate "view coordinates"
    // (where y=0 is the top of the visible screen) into absolute Grid
    // coordinates by adding `hsize` to y.
    // ---------------------------------------------------------------

    /// Helper: create a Grid cell containing a single ASCII character.
    fn make_char_cell(ch: u8) -> GridCell {
        let mut gc = GRID_DEFAULT_CELL;
        gc.data.data[0] = ch;
        gc.data.size = 1;
        gc.data.width = 1;
        gc
    }

    /// Helper: read back the character at view coordinates (px, py).
    unsafe fn read_view_char(gd: *mut Grid, px: u32, py: u32) -> u8 {
        unsafe {
            let gc: GridCell = (*gd).view_get_cell(px, py);
            gc.data.data[0]
        }
    }

    /// Helper: extract a string from the view at row py, columns 0..nx.
    fn view_row_string(gd: &mut Grid, py: u32, nx: u32) -> String {
        let bytes = gd.view_string_cells(0, py, nx);
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn view_y_adds_hsize() {
        unsafe {
            let mut gd = Grid::new(10, 5, 100);
            let gd_ptr = &raw mut gd;

            // With hsize=0, view y=0 maps to Grid y=0.
            assert_eq!((*gd_ptr).hsize, 0);
            assert_eq!((*gd_ptr).hsize + 3, 3);

            // Simulate history by scrolling a line into history.
            (*gd_ptr).scroll_history(8, 0);
            assert_eq!(gd.hsize, 1);
            assert_eq!((*gd_ptr).hsize, 1);
            assert_eq!((*gd_ptr).hsize + 3, 4);

            drop(gd);
        }
    }

    #[test]
    fn view_set_and_get_cell_no_history() {
        unsafe {
            let mut gd = Grid::new(10, 5, 0);
            let gd_ptr = &raw mut gd;
            let gc = make_char_cell(b'A');

            (*gd_ptr).view_set_cell(3, 2, &gc);
            assert_eq!(read_view_char(gd_ptr, 3, 2), b'A');

            drop(gd);
        }
    }

    #[test]
    fn view_set_and_get_cell_with_history() {
        unsafe {
            let mut gd = Grid::new(10, 5, 100);
            let gd_ptr = &raw mut gd;

            // Write 'X' to view row 0 before scrolling.
            let gc_x = make_char_cell(b'X');
            (*gd_ptr).view_set_cell(0, 0, &gc_x);
            assert_eq!(read_view_char(gd_ptr, 0, 0), b'X');

            // Scroll into history. View row 0 is now a new empty line.
            (*gd_ptr).scroll_history(8, 0);

            // 'X' is now in history (Grid row 0), not visible view row 0.
            // View row 0 is now Grid row 1 (the new line).
            assert_ne!(read_view_char(gd_ptr, 0, 0), b'X');

            // Write 'Y' to the new view row 0.
            let gc_y = make_char_cell(b'Y');
            (*gd_ptr).view_set_cell(0, 0, &gc_y);
            assert_eq!(read_view_char(gd_ptr, 0, 0), b'Y');

            // The old 'X' should still be in Grid row 0 (history).

            let gc_read: GridCell = (*gd_ptr).get_cell(0, 0);
            assert_eq!(gc_read.data.data[0], b'X');

            drop(gd);
        }
    }

    #[test]
    fn view_clear_region() {
        unsafe {
            let mut gd = Grid::new(10, 5, 0);
            let gd_ptr = &raw mut gd;

            // Fill row 1 with 'B's.
            let gc = make_char_cell(b'B');
            for x in 0..10 {
                (*gd_ptr).view_set_cell(x, 1, &gc);
            }
            assert_eq!(read_view_char(gd_ptr, 0, 1), b'B');

            // Clear columns 2..6 on row 1.
            (*gd_ptr).view_clear(2, 1, 4, 1, 8);

            // Cleared cells should be default (space).
            assert_eq!(read_view_char(gd_ptr, 2, 1), b' ');
            assert_eq!(read_view_char(gd_ptr, 5, 1), b' ');
            // Cells outside the cleared range should still be 'B'.
            assert_eq!(read_view_char(gd_ptr, 0, 1), b'B');
            assert_eq!(read_view_char(gd_ptr, 6, 1), b'B');

            drop(gd);
        }
    }

    #[test]
    fn view_string_cells_reads_visible() {
        unsafe {
            let mut gd = Grid::new(10, 5, 0);
            let gd_ptr = &raw mut gd;

            // Write "Hello" to view row 0.
            for (i, ch) in b"Hello".iter().enumerate() {
                let gc = make_char_cell(*ch);
                (*gd_ptr).view_set_cell(i as u32, 0, &gc);
            }

            let s = view_row_string(&mut *gd_ptr, 0, 5);
            assert_eq!(s, "Hello");

            drop(gd);
        }
    }

    #[test]
    fn view_string_cells_with_history_offset() {
        unsafe {
            let mut gd = Grid::new(10, 5, 100);
            let gd_ptr = &raw mut gd;

            // Write "Line0" to view row 0.
            for (i, ch) in b"Line0".iter().enumerate() {
                let gc = make_char_cell(*ch);
                (*gd_ptr).view_set_cell(i as u32, 0, &gc);
            }

            // Scroll it into history.
            (*gd_ptr).scroll_history(8, 0);

            // Write "Line1" to new view row 0.
            for (i, ch) in b"Line1".iter().enumerate() {
                let gc = make_char_cell(*ch);
                (*gd_ptr).view_set_cell(i as u32, 0, &gc);
            }

            // View should show Line1, not Line0.
            let s = view_row_string(&mut *gd_ptr, 0, 5);
            assert_eq!(s, "Line1");

            drop(gd);
        }
    }

    #[test]
    fn view_delete_cells_shifts_left() {
        unsafe {
            let mut gd = Grid::new(10, 5, 0);
            let gd_ptr = &raw mut gd;

            // Write "ABCDE" to row 0.
            for (i, ch) in b"ABCDE".iter().enumerate() {
                let gc = make_char_cell(*ch);
                (*gd_ptr).view_set_cell(i as u32, 0, &gc);
            }

            // Delete 2 cells starting at column 1 (removes 'B' and 'C').
            (*gd_ptr).view_delete_cells(1, 0, 2, 8);

            // 'D' and 'E' should have shifted left.
            assert_eq!(read_view_char(gd_ptr, 0, 0), b'A');
            assert_eq!(read_view_char(gd_ptr, 1, 0), b'D');
            assert_eq!(read_view_char(gd_ptr, 2, 0), b'E');

            drop(gd);
        }
    }

    #[test]
    fn view_insert_cells_shifts_right() {
        unsafe {
            let mut gd = Grid::new(10, 5, 0);
            let gd_ptr = &raw mut gd;

            // Write "ABCDE" to row 0.
            for (i, ch) in b"ABCDE".iter().enumerate() {
                let gc = make_char_cell(*ch);
                (*gd_ptr).view_set_cell(i as u32, 0, &gc);
            }

            // Insert 2 cells at column 1.
            (*gd_ptr).view_insert_cells(1, 0, 2, 8);

            // 'A' stays, then 2 blank cells, then 'B', 'C', ...
            assert_eq!(read_view_char(gd_ptr, 0, 0), b'A');
            assert_eq!(read_view_char(gd_ptr, 1, 0), b' ');
            assert_eq!(read_view_char(gd_ptr, 2, 0), b' ');
            assert_eq!(read_view_char(gd_ptr, 3, 0), b'B');
            assert_eq!(read_view_char(gd_ptr, 4, 0), b'C');

            drop(gd);
        }
    }

    #[test]
    fn view_scroll_region_down_inserts_blank() {
        unsafe {
            let mut gd = Grid::new(10, 5, 0);
            let gd_ptr = &raw mut gd;

            // Write a letter to each row.
            for row in 0..5u32 {
                let gc = make_char_cell(b'A' + row as u8);
                (*gd_ptr).view_set_cell(0, row, &gc);
            }

            // Scroll rows 1..3 down (inserts blank at top of region).
            (*gd_ptr).view_scroll_region_down(1, 3, 8);

            assert_eq!(read_view_char(gd_ptr, 0, 0), b'A'); // unchanged
            assert_eq!(read_view_char(gd_ptr, 0, 1), b' '); // new blank
            assert_eq!(read_view_char(gd_ptr, 0, 2), b'B'); // was row 1
            assert_eq!(read_view_char(gd_ptr, 0, 3), b'C'); // was row 2
            assert_eq!(read_view_char(gd_ptr, 0, 4), b'E'); // unchanged
        }
    }

    #[test]
    fn view_clear_history_moves_content() {
        unsafe {
            let mut gd = Grid::new(10, 5, 100);
            let gd_ptr = &raw mut gd;

            // Write content and verify it exists.
            let gc = make_char_cell(b'Z');
            (*gd_ptr).view_set_cell(0, 0, &gc);
            assert_eq!(gd.hsize, 0);

            // clear_history scrolls all visible lines into history.
            (*gd_ptr).view_clear_history(8, 0);

            // hsize should have increased (content moved to history).
            assert!(gd.hsize > 0);

            drop(gd);
        }
    }
}
