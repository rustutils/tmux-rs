//! The attributes and flags of a cell (`GridAttr`, `GridFlag`).
//!
//! tmux-grid re-exports them, so the rest of the code keeps naming them
//! through it.

bitflags::bitflags! {
    /// Per-cell text attributes: bright, dim, italic and other SGR state. Stored
    /// packed in `GridCell.attr` and propagated through the renderer.
    #[repr(transparent)]
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    pub struct GridAttr : u16 {
        const GRID_ATTR_BRIGHT = 0x1;
        const GRID_ATTR_DIM = 0x2;
        const GRID_ATTR_UNDERSCORE = 0x4;
        const GRID_ATTR_BLINK = 0x8;
        const GRID_ATTR_REVERSE = 0x10;
        const GRID_ATTR_HIDDEN = 0x20;
        const GRID_ATTR_ITALICS = 0x40;
        const GRID_ATTR_CHARSET = 0x80; // alternative character set
        const GRID_ATTR_STRIKETHROUGH = 0x100;
        const GRID_ATTR_UNDERSCORE_2 = 0x200;
        const GRID_ATTR_UNDERSCORE_3 = 0x400;
        const GRID_ATTR_UNDERSCORE_4 = 0x800;
        const GRID_ATTR_UNDERSCORE_5 = 0x1000;
        const GRID_ATTR_OVERLINE = 0x2000;
        /// `noattr` in a style (3.8): a selection drawn with the style
        /// keeps only the character set of the text under it, not its
        /// other attributes. It has no name of its own outside styles.
        const GRID_ATTR_NOATTR = 0x4000;
    }
}

/// Combined mask for every underscore variant, used to zero out all
/// underscore bits atomically when style resets (e.g. when `NOUNDERSCORE`
/// is selected).
pub const GRID_ATTR_ALL_UNDERSCORE: GridAttr = GridAttr::GRID_ATTR_UNDERSCORE
    .union(GridAttr::GRID_ATTR_UNDERSCORE_2)
    .union(GridAttr::GRID_ATTR_UNDERSCORE_3)
    .union(GridAttr::GRID_ATTR_UNDERSCORE_4)
    .union(GridAttr::GRID_ATTR_UNDERSCORE_5);

bitflags::bitflags! {
    /// Per-cell flags describing storage form and rendering state
    /// (padding cell, extended-style side-table entry, cleared, etc.).
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    pub struct GridFlag : u8 {
        const FG256 = 0x1;
        const BG256 = 0x2;
        const PADDING = 0x4;
        const EXTENDED = 0x8;
        const SELECTED = 0x10;
        const NOPALETTE = 0x20;
        const CLEARED = 0x40;
        /// The cell is a tab. Its data is as many spaces as the tab is
        /// wide, and the cells after it are padding.
        const TAB = 0x80;
    }
}
