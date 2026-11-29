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

use crate::{colour_palette, input_ctx, mode_flag, screen, window_pane, window_pane_flags};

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
    /// The lines changed while synchronized output (`MODE_SYNC`) held
    /// drawing back.
    pub sync_dirty: SyncDirty,
}

impl PaneTerminal {
    /// Turns synchronized output on (DECSET 2026): the pane's changes
    /// are held back and its changed lines kept.
    pub fn start_sync(&mut self) {
        self.base.mode |= mode_flag::MODE_SYNC;
    }

    /// Turns synchronized output off and returns the rows to draw, in
    /// order. None when the mode was not on or nothing changed.
    pub fn stop_sync(&mut self) -> Option<Vec<u32>> {
        if !self.base.mode.intersects(mode_flag::MODE_SYNC) {
            return None;
        }
        self.base.mode.remove(mode_flag::MODE_SYNC);
        self.sync_dirty.take(self.base.grid.sy)
    }
}

/// The lines of a pane's screen that changed while synchronized output
/// held drawing back (`sync_dirty` in tmux 3.8). They are drawn when
/// the mode ends.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SyncDirty {
    /// One entry per screen row, None while nothing was marked.
    lines: Option<Vec<bool>>,
}

impl SyncDirty {
    /// Marks `ny` rows from `y` on a screen of `sy` rows. When the
    /// screen's height changed since the last mark, every row is marked.
    pub fn mark(&mut self, mut y: u32, mut ny: u32, sy: u32) {
        if y >= sy || ny == 0 {
            return;
        }
        ny = ny.min(sy - y);
        if self.lines.as_ref().is_none_or(|l| l.len() != sy as usize) {
            if self.lines.is_some() {
                y = 0;
                ny = sy;
            }
            self.lines = Some(vec![false; sy as usize]);
        }
        let lines = self.lines.as_mut().expect("just set");
        lines[y as usize..(y + ny) as usize].fill(true);
    }

    /// Takes the marked rows below `sy`, in order, and forgets them.
    /// None when nothing was marked since the last take or clear.
    pub fn take(&mut self, sy: u32) -> Option<Vec<u32>> {
        let lines = self.lines.take()?;
        Some(
            (0..sy)
                .zip(lines)
                .filter_map(|(y, dirty)| dirty.then_some(y))
                .collect(),
        )
    }

    /// Forgets the marked rows.
    pub fn clear(&mut self) {
        self.lines = None;
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirty_lines_are_marked_limited_and_taken_once() {
        let mut d = SyncDirty::default();
        assert_eq!(d.take(5), None);
        d.mark(1, 2, 5);
        d.mark(4, 9, 5);
        // Outside the screen, or nothing.
        d.mark(5, 1, 5);
        d.mark(0, 0, 5);
        assert_eq!(d.take(5), Some(vec![1, 2, 4]));
        assert_eq!(d.take(5), None);
    }

    #[test]
    fn a_new_height_marks_every_line() {
        let mut d = SyncDirty::default();
        d.mark(0, 1, 4);
        d.mark(2, 1, 6);
        assert_eq!(d.take(6), Some(vec![0, 1, 2, 3, 4, 5]));
        d.mark(3, 1, 6);
        d.clear();
        assert_eq!(d.take(6), None);
        // Rows the screen no longer has are left out.
        d.mark(0, 6, 6);
        assert_eq!(d.take(2), Some(vec![0, 1]));
    }
}
