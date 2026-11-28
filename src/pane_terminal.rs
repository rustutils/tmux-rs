//! The pane split of proof D: a pane's terminal state apart from its
//! geometry, flags and the rest of `window_pane`, so a writer can borrow
//! the terminal mutably while the code that draws reads the geometry
//! and sets the flags.
//!
//! [`PaneTerminal`] is the state the pane's program changes through the
//! parser and the writer: the base screen, the palette (OSC 4, 10, 11)
//! and the parser, which holds the writer's state between writes. The
//! parser is still the C-shaped `input_ctx` behind a pointer, with the
//! safe [`crate::input_parser::InputParser`] inside it, until F6c makes it
//! a safe object owned here by value. [`PaneView`] is the split borrow of one
//! pane: the terminal mutably, the geometry as a value, the flags
//! mutably. It is built from `&mut window_pane` by destructuring, so the
//! compiler checks that the parts do not overlap.

#![forbid(unsafe_code)]

use crate::{colour_palette, input_ctx, screen, window_pane, window_pane_flags};

/// What the pane's program changes.
pub struct PaneTerminal {
    /// The pane's own screen (modes draw on other screens).
    pub base: screen,
    /// The colours the program set.
    pub palette: colour_palette,
    /// The pane's input parser (`input_init`, freed with `input_free`), and
    /// with it the writer state of the pane's output. Null before the
    /// pane's program starts.
    pub ictx: *mut input_ctx,
}

/// Where a pane is in its window.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PaneGeometry {
    /// Column of the pane's left edge.
    pub xoff: u32,
    /// Row of the pane's top edge.
    pub yoff: u32,
    /// Width.
    pub sx: u32,
    /// Height.
    pub sy: u32,
}

/// One pane split for the output path: its terminal state to change,
/// its geometry to read and its flags to set, borrowed at once.
pub struct PaneView<'a> {
    /// The terminal state.
    pub term: &'a mut PaneTerminal,
    /// The geometry.
    pub geo: PaneGeometry,
    /// The pane's flags (redraw, changed, activity).
    pub flags: &'a mut window_pane_flags,
}

impl<'a> PaneView<'a> {
    /// The view of `wp`.
    pub fn of(wp: &'a mut window_pane) -> Self {
        let window_pane {
            term,
            flags,
            xoff,
            yoff,
            sx,
            sy,
            ..
        } = wp;
        Self {
            term,
            geo: PaneGeometry {
                xoff: *xoff,
                yoff: *yoff,
                sx: *sx,
                sy: *sy,
            },
            flags,
        }
    }
}

