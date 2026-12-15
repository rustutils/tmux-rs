//! `GridCell`, a cell with its character, attributes, flags, colours
//! and hyperlink, as code works with it. How a line stores cells is in
//! tmux-grid (`GridCellEntry`).

use tmux_utf8::Utf8Data;

use crate::{Colour, GridAttr, GridFlag};

/// Primary in-memory representation of a styled terminal cell.
///
/// `Copy` because it's tiny (~40 bytes) and gets passed around freely
/// by value during rendering. For the on-Grid packed form see
/// `GridCellEntry` (tmux-grid), and for the RGB and extended spill-over see
/// `GridExtdEntry`.
#[derive(Copy, Clone)]
pub struct GridCell {
    pub data: Utf8Data,
    pub attr: GridAttr,
    pub flags: GridFlag,
    pub fg: Colour,
    pub bg: Colour,
    pub us: Colour,
    pub link: u32,
}

impl GridCell {
    /// A cell with every field zero, as C's memset leaves one.
    pub const ZERO: GridCell = GridCell::new(
        Utf8Data::new([], 0, 0, 0),
        GridAttr::empty(),
        GridFlag::empty(),
        Colour::from_raw(0),
        Colour::from_raw(0),
        Colour::from_raw(0),
        0,
    );

    /// Const constructor used by the `GRID_DEFAULT_CELL`, `PADDING_CELL`
    /// and `CLEARED_CELL` statics. All fields are positional to mirror the
    /// original C struct literal form.
    pub const fn new(
        data: Utf8Data,
        attr: GridAttr,
        flags: GridFlag,
        fg: Colour,
        bg: Colour,
        us: Colour,
        link: u32,
    ) -> Self {
        Self {
            data,
            attr,
            flags,
            fg,
            bg,
            us,
            link,
        }
    }

    /// Makes the cell a tab `width` columns wide (`grid_set_tab`): its
    /// data is `width` spaces, and its style stays. `width` must fit a
    /// cell's data.
    pub fn set_tab(&mut self, width: u32) {
        debug_assert!(width as usize <= self.data.data.len());
        let width = (width as usize).min(self.data.data.len());
        self.flags |= GridFlag::TAB;
        self.flags &= !GridFlag::PADDING;
        self.data.data = [0; tmux_utf8::UTF8_SIZE];
        self.data.data[..width].fill(b' ');
        self.data.width = width as u8;
        self.data.size = width as u8;
        self.data.have = width as u8;
    }

    /// Whether the cell is a tab.
    pub fn is_tab(&self) -> bool {
        self.flags.intersects(GridFlag::TAB)
    }
}
