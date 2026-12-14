//! Bitflag types for lines, string conversion and grids. The cell's
//! attributes and flags are in tmux-types, re-exported here.

bitflags::bitflags! {
    /// Per-line flags: wrapping, liveness, and prompt and output markers used
    /// for copy-mode search and command-history scrubbing.
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    pub struct GridLineFlag: i32 {
        const WRAPPED      = 1 << 0; // 0x1
        const EXTENDED     = 1 << 1; // 0x2
        const DEAD         = 1 << 2; // 0x4
        const START_PROMPT = 1 << 3; // 0x8
        /// A continuation prompt starts on the line (OSC 133 P with
        /// k=s).
        const SECOND_PROMPT = 1 << 4; // 0x10
        /// The command the user typed starts on the line (OSC 133 B).
        const START_COMMAND = 1 << 5; // 0x20
        /// A command's output starts on the line (OSC 133 C).
        const START_OUTPUT = 1 << 6; // 0x40
        /// A command's output ends on the line (OSC 133 D).
        const END_OUTPUT = 1 << 7; // 0x80
        /// A cell of the line has a hyperlink (3.8, capture-pane -F
        /// and -H).
        const HYPERLINK = 1 << 8; // 0x100
    }
}

impl GridLineFlag {
    /// The marks a shell sets with OSC 133.
    pub const OSC133: Self = Self::START_PROMPT
        .union(Self::SECOND_PROMPT)
        .union(Self::START_COMMAND)
        .union(Self::START_OUTPUT)
        .union(Self::END_OUTPUT);
}

bitflags::bitflags! {
    /// Options for `Grid::string_cells`: whether to emit escape sequences,
    /// escape them for printing, trim trailing spaces, or include padding cells.
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    pub struct GridStringFlags: i32 {
        const GRID_STRING_WITH_SEQUENCES = 0x1;
        const GRID_STRING_ESCAPE_SEQUENCES = 0x2;
        const GRID_STRING_TRIM_SPACES = 0x4;
        const GRID_STRING_USED_ONLY = 0x8;
        const GRID_STRING_EMPTY_CELLS = 0x10;
    }
}

bitflags::bitflags! {
    /// Grid-level flags. Currently only `HISTORY`, set when the Grid
    /// retains scrollback history. Omitted for ephemeral screens
    /// (popups, menus, alternate-screen mode).
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    pub struct GridFlags: i32 {
        const HISTORY = 0x1;
    }
}
