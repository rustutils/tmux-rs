//! The safe screen writer: what screen-write.c does to a screen, and
//! what a terminal must do to show each change.
//!
//! A [`ScreenWriter`] is a view of split borrows: the screen it changes
//! (`&mut Screen`), the writer's own state between operations
//! ([`WriterState`], kept by the caller for a run of operations),
//! and a [`WriterSink`] that does what the writer cannot: draw on the
//! clients' terminals, mark the pane for a redraw, arm the window's
//! offset timer, switch to the alternate screen, read options and the
//! time, and look after sixel images. Each operation changes the screen
//! first and then hands the sink a [`TtyCmd`] with the screen lent
//! read-only, because the terminal side may redraw lines from the
//! screen as it is after the change (`tty_draw_pane`). That is C's
//! order, so the terminal sees the same bytes.
//!
//! This file has text, wide and combined characters, cursor moves,
//! erases, line feeds, scrolling up and the collect lists: plain ASCII
//! is collected per line ([`CollectLine`]) and written in runs when
//! something flushes it, as `screen_write_collect_*` does. `edit.rs` has
//! the operations that edit in place (insert, delete, scroll down, the
//! region, modes, the alternate screen, images) and `draw.rs` what tmux
//! draws on its own screens (strings, boxes, menus, copies).
//!
//! Before an operation draws it asks [`ScreenWriter::should_draw_lines`]
//! (tmux 3.8): nothing is drawn while the pane waits for a redraw
//! anyway, and during synchronized output (`MODE_SYNC`, DECSET 2026) the
//! rows are marked dirty and drawn when the mode ends.
//!
//! `screen/write.rs` is the adapter for screens a terminal shows: a
//! `ScreenPen` owns a writer's state and a sink (`TargetSink`) that passes
//! each command with the writer's target to `tty_write`, and makes a
//! writer over a screen from `screen_write_start` to `screen_write_stop`
//! ([`ScreenWriter::finish`]).

#![forbid(unsafe_code)]

mod draw;
mod edit;

pub use draw::text_width;
use tmux_grid::{
    GRID_DEFAULT_CELL, GridAttr, GridCell, GridFlag, GridFlags, GridLineFlag, grid_cells_equal,
};
use tmux_types::Colour;
use tmux_utf8::Utf8Data;
use tmux_utf8::combined::{Combine, utf8_combine};

use crate::screen::{ModeFlag, Screen, screen_selected, screen_selected_cell};
use crate::window::visible::{PaneFrame, VisibleRanges};


/// Whether a cell is one plain ASCII character
/// (`screen_write_cell_is_single`).
fn cell_is_single(gc: &GridCell) -> bool {
    gc.data.width == 1
        && gc.data.size == 1
        && gc.data.data[0] >= 0x20
        && gc.data.data[0] != 0x7f
        && !gc
            .flags
            .intersects(GridFlag::CLEARED | GridFlag::PADDING | GridFlag::TAB)
}

/// What a collected item draws.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum CItemKind {
    /// Characters from the line's buffer, in the item's cell style.
    #[default]
    Text,
    /// A clear to the item's background.
    Clear,
}

/// One collected run on a line (`screen_write_citem`).
#[derive(Copy, Clone)]
pub struct CItem {
    /// First column.
    pub x: u32,
    /// Number of columns.
    pub used: u32,
    /// Whether the run continues a wrapped line (the terminal can wrap
    /// to it instead of moving the cursor).
    pub wrapped: bool,
    /// Text or clear.
    pub kind: CItemKind,
    /// The background of a clear.
    pub bg: u32,
    /// The style of the text.
    pub gc: GridCell,
}

impl Default for CItem {
    fn default() -> Self {
        Self {
            x: 0,
            used: 0,
            wrapped: false,
            kind: CItemKind::Text,
            bg: 0,
            gc: GridCell::ZERO,
        }
    }
}

/// The collected runs of one screen line (`screen_write_cline`): the
/// characters, in a buffer as wide as the screen, and the runs sorted by
/// column without overlaps.
#[derive(Clone, Default)]
pub struct CollectLine {
    /// The characters of text runs, by column.
    pub data: Vec<u8>,
    /// The runs, by column.
    pub items: Vec<CItem>,
}

/// A screen's collect lists, one per row.
pub fn make_collect_list(sy: u32) -> Vec<CollectLine> {
    vec![CollectLine::default(); sy as usize]
}

/// What a writer keeps between operations: the run being collected,
/// scrolled lines not yet written and their background, and whether the
/// terminal's synchronized update was started. A new writer starts
/// from [`WriterState::new`].
#[derive(Copy, Clone, Default)]
pub struct WriterState {
    /// The run being collected.
    pub item: CItem,
    /// Lines scrolled at the bottom of the region and not yet written.
    pub scrolled: u32,
    /// The background of those lines.
    pub bg: u32,
    /// Whether the sink was asked to start a synchronized update
    /// (`SCREEN_WRITE_SYNC`).
    pub synced: bool,
    /// Whether the pane is obscured, once the sink was asked
    /// (`SCREEN_WRITE_CHECKED_IF_OBSCURED`).
    pub obscured: Option<bool>,
}

impl WriterState {
    /// The state of a new writer (`screen_write_init`).
    pub fn new() -> Self {
        Self {
            bg: 8,
            ..Self::default()
        }
    }
}

/// Where a terminal command applies: the cursor and scroll region from
/// before the screen changed, and the screen's size. The tty side adds
/// the place on each client and makes a `TtyCtx` of it.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct TtyPos {
    /// Cursor column.
    pub ocx: u32,
    /// Cursor row.
    pub ocy: u32,
    /// Top of the scroll region.
    pub orupper: u32,
    /// Bottom of the scroll region.
    pub orlower: u32,
    /// Screen width.
    pub sx: u32,
    /// Screen height.
    pub sy: u32,
}

/// What a terminal must do to show a change (tmux's `tty_cmd_*` functions, each
/// with the arguments it uses). `TtyOut::command` runs one.
#[derive(Copy, Clone)]
pub enum TtyCmd<'a> {
    /// Draw one cell at the cursor (`tty_cmd_cell`). With `invalidate`
    /// the terminal's cursor is not trusted after it (a combined
    /// character was made wide).
    Cell { cell: &'a GridCell, invalidate: bool },
    /// Draw a run of ASCII characters in one style (`tty_cmd_cells`).
    Cells {
        cell: &'a GridCell,
        wrapped: bool,
        data: &'a [u8],
    },
    /// Clear `n` cells from the cursor (`tty_cmd_clearcharacter`).
    ClearCharacter { bg: u32, n: u32 },
    /// Scroll the region up `n` lines (`tty_cmd_scrollup`).
    ScrollUp { bg: u32, n: u32 },
    /// Clear from the cursor to the end of the screen.
    ClearEndOfScreen { bg: u32 },
    /// Clear from the start of the screen to the cursor.
    ClearStartOfScreen { bg: u32 },
    /// Clear the screen.
    ClearScreen { bg: u32 },
    /// Insert `n` blank cells at the cursor (`tty_cmd_insertcharacter`).
    InsertCharacter { bg: u32, n: u32 },
    /// Delete `n` cells at the cursor (`tty_cmd_deletecharacter`).
    DeleteCharacter { bg: u32, n: u32 },
    /// Insert `n` lines at the cursor (`tty_cmd_insertline`).
    InsertLine { bg: u32, n: u32 },
    /// Delete `n` lines at the cursor (`tty_cmd_deleteline`).
    DeleteLine { bg: u32, n: u32 },
    /// Scroll the region down one line with the cursor at its top
    /// (`tty_cmd_reverseindex`).
    ReverseIndex { bg: u32 },
    /// Scroll the region down `n` lines (`tty_cmd_scrolldown`).
    ScrollDown { bg: u32, n: u32 },
    /// Fill the screen with E (`tty_cmd_alignmenttest`).
    AlignmentTest,
    /// Set the clipboard `flags` names to `data` (`tty_cmd_setselection`).
    SetSelection {
        flags: &'a std::ffi::CStr,
        data: &'a [u8],
    },
    /// Draw `n` cells of the cursor's row again from the screen
    /// (`tty_cmd_redrawline`).
    RedrawLine { n: u32 },
    /// Write bytes as they are (`tty_cmd_rawstring`), also to clients
    /// that do not show the pane with `allow_invisible_panes`.
    RawString {
        data: &'a [u8],
        allow_invisible_panes: bool,
    },
}

/// A sixel image check (image.c), which may free images.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ImageOp {
    /// Images on rows `py` to `py + ny`.
    CheckLine { py: u32, ny: u32 },
    /// Images over an area.
    CheckArea { px: u32, py: u32, nx: u32, ny: u32 },
    /// The screen scrolled up `lines`.
    ScrollUp { lines: u32 },
    /// Every image.
    FreeAll,
}

/// What a writer needs from outside the screen. The adapter implements it
/// for a pane, a popup or a screen with no terminal.
pub trait WriterSink {
    /// Start a synchronized update on the terminals that show this screen
    /// (the first `screen_write_initctx` of a writer). `sync` is whether
    /// the command moves the cursor.
    fn sync_start(&mut self, pos: &TtyPos, sync: bool, s: &Screen);
    /// Show a change on the terminals. `s` is the screen after it.
    fn write(&mut self, pos: &TtyPos, cmd: TtyCmd<'_>, s: &Screen);
    /// The cursor moved (a pane arms its window's offset timer).
    fn cursor_moved(&mut self);
    /// The pane must be redrawn (nothing without a pane).
    fn redraw(&mut self);
    /// Whether the screen is a pane's.
    fn has_pane(&self) -> bool;
    /// Where the screen's pane is in its window, None without a pane.
    fn frame(&mut self) -> Option<PaneFrame>;
    /// Fills `r` with the parts of the line of `width` columns from
    /// `px`, `py` (window coordinates) that the screen's pane can draw
    /// on: what lies in its window and no pane above it covers
    /// (`window_visible_ranges`). Without a pane the whole stretch.
    fn visible_ranges(&mut self, px: i32, py: i32, width: u32, r: &mut VisibleRanges);
    /// Whether the pane cannot use terminal operations that work on a
    /// whole region, because a floating pane covers part of it or it
    /// reaches outside its window. False without a pane.
    fn obscured(&mut self) -> bool;
    /// Whether drawing is off for the pane: it waits for a redraw or its
    /// output is dropped (`PANE_REDRAW`, `PANE_DROP`). False without a
    /// pane.
    fn draw_stopped(&mut self) -> bool;
    /// Rows `y` to `y + ny` of a screen of `sy` rows changed while
    /// synchronized output held drawing back. A pane keeps them for the
    /// end of the mode, without a pane nothing is kept.
    fn mark_dirty(&mut self, y: u32, ny: u32, sy: u32);
    /// The pane's program ended synchronized output: stops the pane's
    /// timer and, when the mode was on (`on`), returns the rows marked
    /// dirty, in order. None when there are none or without a pane.
    fn sync_end(&mut self, on: bool, sy: u32) -> Option<Vec<u32>>;
    /// Everything that shows the screen must be drawn again: the pane, or
    /// the popup.
    fn full_redraw(&mut self, pos: &TtyPos, s: &Screen);
    /// Whether the alternate screen may be used (the pane's
    /// alternate-screen option, true without a pane).
    fn alternate_screen(&mut self) -> bool;
    /// Switches the screen to its alternate grid or back
    /// (`screen_alternate_on` and `_off`, which resize the screen).
    /// Returns whether it switched: false when it already was there.
    fn alternate(
        &mut self,
        s: &mut Screen,
        on: bool,
        gc: Option<&mut GridCell>,
        cursor: bool,
    ) -> bool;
    /// Checks the screen's images, returning whether any changed.
    fn image(&mut self, s: &mut Screen, op: ImageOp) -> bool;
    /// The size in cells of the sixel image being written, None without
    /// one.
    #[cfg(feature = "sixel")]
    fn image_size(&mut self) -> Option<(u32, u32)>;
    /// Cuts the image being written to `sx` by `sy` cells, leaving out
    /// its top `oy` rows of cells, and returns its new size. None when
    /// it cannot be scaled, and the image is gone then.
    #[cfg(feature = "sixel")]
    fn image_crop(&mut self, oy: u32, sx: u32, sy: u32) -> Option<(u32, u32)>;
    /// Stores the image being written in the screen at its cursor and
    /// draws it on the terminals (`image_store`, `tty_cmd_sixelimage`).
    #[cfg(feature = "sixel")]
    fn write_image(&mut self, pos: &TtyPos, s: &mut Screen);
    /// The variation-selector-always-wide option: whether variation
    /// selector 16 makes the character before it two columns wide.
    fn vs_always_wide(&mut self) -> bool;
    /// The pane's scroll-on-clear option (false without a pane).
    fn scroll_on_clear(&mut self) -> bool;
    /// The time for history lines.
    fn now(&self) -> i64;
}

/// A writer for one screen: the screen, the state kept between
/// operations, and the sink.
pub struct ScreenWriter<'a, S: WriterSink> {
    s: &'a mut Screen,
    st: &'a mut WriterState,
    sink: &'a mut S,
}

impl<'a, S: WriterSink> ScreenWriter<'a, S> {
    /// A writer over `s`. The screen must have its collect list.
    pub fn new(s: &'a mut Screen, st: &'a mut WriterState, sink: &'a mut S) -> Self {
        debug_assert!(s.write_list.is_some());
        Self { s, st, sink }
    }

    fn sx(&self) -> u32 {
        self.s.grid.sx
    }

    fn sy(&self) -> u32 {
        self.s.grid.sy
    }

    /// Whether any of the modes `m` is set on the screen.
#[inline]
    pub fn mode(&self, m: ModeFlag) -> bool {
        self.s.mode.intersects(m)
    }

#[inline]
    fn lines(&mut self) -> &mut Vec<CollectLine> {
        self.s
            .write_list
            .as_mut()
            .expect("a writer's screen has a collect list")
    }

    /// Checks images and marks the pane for a redraw if any changed.
    #[cfg(feature = "sixel")]
    fn image(&mut self, op: ImageOp) {
        if self.sink.image(self.s, op) {
            self.sink.redraw();
        }
    }

    /// The position for a terminal command, from the screen as it is now
    /// (`screen_write_initctx`). The first one starts a synchronized
    /// update.
    pub fn init_ctx(&mut self, sync: bool) -> TtyPos {
        let pos = self.position();
        if !self.st.synced {
            self.sink.sync_start(&pos, sync, self.s);
            self.st.synced = true;
        }
        pos
    }

    /// Whether a change to rows `y` to `y + ny` is drawn now
    /// (`screen_write_should_draw_lines`). It is not when the pane waits
    /// for a redraw anyway, and not during synchronized output, which
    /// marks the rows dirty for the end of the mode.
    pub fn should_draw_lines(&mut self, y: u32, ny: u32) -> bool {
        if self.sink.draw_stopped() {
            return false;
        }
        if self.mode(ModeFlag::MODE_SYNC) {
            self.sink.mark_dirty(y, ny, self.sy());
            return false;
        }
        true
    }

    /// Whether a change to row `y` is drawn now.
    pub fn should_draw_line(&mut self, y: u32) -> bool {
        self.should_draw_lines(y, 1)
    }

    /// Draws row `yy` again from the screen (`screen_write_redraw_line`),
    /// with the position of a command already set up.
    fn redraw_line(&mut self, pos: &TtyPos, yy: u32) {
        let sx = self.sx();
        let (xoff, yoff) = self.offset();
        let mut r = VisibleRanges::new();
        self.sink
            .visible_ranges(xoff, yoff.wrapping_add(yy as i32), sx, &mut r);

        for ri in r.iter() {
            // From the window's columns back to the pane's.
            let cx = (ri.px as i32).wrapping_sub(xoff) as u32;
            if cx >= sx {
                continue;
            }
            let n = ri.nx.min(sx - cx);
            if n == 0 {
                continue;
            }
            let at = TtyPos {
                ocx: cx,
                ocy: yy,
                ..*pos
            };
            if n != 1 {
                self.write(&at, TtyCmd::RedrawLine { n });
                continue;
            }

            // One column: a plain character is drawn as a cell.
            let gc = self.s.grid.view_get_cell(cx, yy);
            if !cell_is_single(&gc) {
                self.write(&at, TtyCmd::RedrawLine { n: 1 });
            } else if gc.flags.intersects(GridFlag::SELECTED) {
                let mut ngc = GridCell::ZERO;
                screen_selected_cell(self.s, &mut ngc, &gc);
                self.write(
                    &at,
                    TtyCmd::Cell {
                        cell: &ngc,
                        invalidate: false,
                    },
                );
            } else {
                self.write(
                    &at,
                    TtyCmd::Cell {
                        cell: &gc,
                        invalidate: false,
                    },
                );
            }
        }
    }

    /// Shows a change that the terminal can do with one operation on a
    /// line or a region. An obscured pane cannot use it, because the
    /// operation would move or erase what covers the pane, so its line
    /// `line` or, with None, all of it is drawn again from the screen.
    pub(crate) fn write_or_redraw(&mut self, pos: &TtyPos, cmd: TtyCmd<'_>, line: Option<u32>) {
        if !self.sink.has_pane() || !self.obscured() {
            self.write(pos, cmd);
            return;
        }
        match line {
            Some(y) => self.redraw_line(pos, y),
            None => self.redraw_pane(pos),
        }
    }

    /// Draws every row again from the screen, each cut to what can be
    /// seen (`screen_write_redraw_pane`). An obscured pane does this
    /// where another would use one terminal operation.
    fn redraw_pane(&mut self, pos: &TtyPos) {
        for yy in 0..self.sy() {
            self.redraw_line(pos, yy);
        }
    }

    /// The pane's left column and top row in its window, 0 without a
    /// pane.
    fn offset(&mut self) -> (i32, i32) {
        self.sink.frame().map_or((0, 0), |f| (f.xoff, f.yoff))
    }

    /// Whether the pane is obscured: a floating pane covers part of it
    /// or it reaches outside its window, so terminal operations on a
    /// region would touch what is not the pane's. Asked once per writer.
    fn obscured(&mut self) -> bool {
        if let Some(obscured) = self.st.obscured {
            return obscured;
        }
        let obscured = self.sink.obscured();
        self.st.obscured = Some(obscured);
        obscured
    }

    /// Draws the rows `lines` again from the screen, as the end of
    /// synchronized output does for the rows that changed
    /// (`screen_write_flush_dirty`).
    pub fn redraw_lines(&mut self, lines: &[u32]) {
        let pos = self.init_ctx(true);
        for &y in lines {
            if y < self.sy() {
                self.redraw_line(&pos, y);
            }
        }
    }

    /// Ends synchronized output from the pane's own program (DECRST
    /// 2026): what is collected is marked dirty first, then the mode
    /// ends and the rows that changed are drawn. Nothing without a pane.
    pub fn end_sync(&mut self) {
        if !self.sink.has_pane() {
            return;
        }
        let on = self.s.mode.intersects(ModeFlag::MODE_SYNC);
        if on {
            self.collect_flush(false, "screen_write_end_sync");
        }
        self.s.mode.remove(ModeFlag::MODE_SYNC);
        if let Some(lines) = self.sink.sync_end(on, self.sy()) {
            self.redraw_lines(&lines);
            self.collect_end();
            self.collect_flush(false, "screen_write_stop");
        }
    }

    /// The screen.
    pub fn screen(&self) -> &Screen {
        self.s
    }

    /// The screen, for what has no writer operation: tab stops, the
    /// title and path, the cursor's style and colour, line flags.
    pub fn screen_mut(&mut self) -> &mut Screen {
        self.s
    }

    /// The position for a terminal command, without starting the
    /// synchronized update.
    pub fn position(&self) -> TtyPos {
        TtyPos {
            ocx: self.s.cx,
            ocy: self.s.cy,
            orupper: self.s.rupper,
            orlower: self.s.rlower,
            sx: self.sx(),
            sy: self.sy(),
        }
    }

    /// Hands a command to the sink with the screen as it is now.
    fn write(&mut self, pos: &TtyPos, cmd: TtyCmd<'_>) {
        self.sink.write(pos, cmd, self.s);
    }

    /// Moves the cursor (`screen_write_set_cursor`). None keeps a
    /// coordinate. The column may be one past the last (a pending wrap).
    pub fn set_cursor(&mut self, cx: Option<u32>, cy: Option<u32>) {
        if cx == Some(self.s.cx) && cy == Some(self.s.cy) {
            return;
        }
        if let Some(mut cx) = cx {
            if cx > self.sx() {
                cx = self.sx() - 1;
            }
            self.s.cx = cx;
        }
        if let Some(mut cy) = cy {
            if cy > self.sy() - 1 {
                cy = self.sy() - 1;
            }
            self.s.cy = cy;
        }
        self.sink.cursor_moved();
    }

    /// Cursor up by `ny`, stopping at the top of the region (CUU).
    pub fn cursor_up(&mut self, mut ny: u32) {
        let mut cx = self.s.cx;
        let mut cy = self.s.cy;
        if ny == 0 {
            ny = 1;
        }
        if cy < self.s.rupper {
            // Above region.
            if ny > cy {
                ny = cy;
            }
        } else if ny > cy - self.s.rupper {
            // Below region.
            ny = cy - self.s.rupper;
        }
        if cx == self.sx() {
            cx -= 1;
        }
        cy -= ny;
        self.set_cursor(Some(cx), Some(cy));
    }

    /// Cursor down by `ny`, stopping at the bottom of the region (CUD).
    pub fn cursor_down(&mut self, mut ny: u32) {
        let mut cx = self.s.cx;
        let mut cy = self.s.cy;
        if ny == 0 {
            ny = 1;
        }
        if cy > self.s.rlower {
            // Below region.
            if ny > self.sy() - 1 - cy {
                ny = self.sy() - 1 - cy;
            }
        } else if ny > self.s.rlower - cy {
            // Above region.
            ny = self.s.rlower - cy;
        }
        if cx == self.sx() {
            cx -= 1;
        } else if ny == 0 {
            return;
        }
        cy += ny;
        self.set_cursor(Some(cx), Some(cy));
    }

    /// Cursor right by `nx` (CUF).
    pub fn cursor_right(&mut self, mut nx: u32) {
        let mut cx = self.s.cx;
        let cy = self.s.cy;
        if nx == 0 {
            nx = 1;
        }
        // After a full line the cursor is one past the last column. C's
        // unsigned subtraction wraps there, so nothing is cut and
        // set_cursor brings the cursor back to the last column.
        let room = (self.sx() - 1).wrapping_sub(cx);
        if nx > room {
            nx = room;
        }
        if nx == 0 {
            return;
        }
        cx = cx.wrapping_add(nx);
        self.set_cursor(Some(cx), Some(cy));
    }

    /// Cursor left by `nx` (CUB).
    pub fn cursor_left(&mut self, mut nx: u32) {
        let mut cx = self.s.cx;
        let cy = self.s.cy;
        if nx == 0 {
            nx = 1;
        }
        if nx > cx {
            nx = cx;
        }
        if nx == 0 {
            return;
        }
        cx -= nx;
        self.set_cursor(Some(cx), Some(cy));
    }

    /// Backspace: left one, or to the end of the line above when this
    /// line continues it.
    pub fn backspace(&mut self) {
        let mut cx = self.s.cx;
        let mut cy = self.s.cy;
        if cx == 0 {
            if cy == 0 {
                return;
            }
            let gl = self.s.grid.line(self.s.grid.hsize + cy - 1);
            if gl.flags.intersects(GridLineFlag::WRAPPED) {
                cy -= 1;
                cx = self.sx() - 1;
            }
        } else {
            cx -= 1;
        }
        self.set_cursor(Some(cx), Some(cy));
    }

    /// Carriage return.
    pub fn carriage_return(&mut self) {
        self.set_cursor(Some(0), None);
    }

    /// A tab (HT): to the next tab stop, or the last column when there
    /// is none. When every cell on the way is a space that looks like
    /// the first, the tab is written as one cell that knows its width
    /// (and padding after it), so that it can be copied as a tab. Over
    /// anything else, and when the tab is wider than a cell's data, only
    /// the cursor moves. This is 3.8's handler in input.c.
    pub fn tab(&mut self) {
        let sx = self.sx();
        // Don't tab beyond the end of the line.
        let start = self.s.cx;
        if start >= sx - 1 {
            return;
        }

        let cy = self.s.cy;
        let first = self.s.grid.view_get_cell(start, cy);
        let mut has_content = false;
        let mut cx = start;
        loop {
            if !has_content {
                let gc = self.s.grid.view_get_cell(cx, cy);
                if gc.data.size != 1
                    || gc.data.data[0] != b' '
                    || !tmux_grid::grid_cells_look_equal(&gc, &first)
                {
                    has_content = true;
                }
            }
            cx += 1;
            let stop = self
                .s
                .tabs
                .as_ref()
                .is_some_and(|tabs| tabs.borrow().bit_test(cx));
            if stop || cx >= sx - 1 {
                break;
            }
        }

        let width = cx - start;
        if has_content || width as usize > first.data.data.len() {
            self.s.cx = cx;
        } else {
            let mut gc = first;
            gc.set_tab(width);
            self.collect_add(&gc);
        }
    }

    /// Drops the history (ED 3).
    pub fn clear_history(&mut self) {
        self.s.grid.clear_history();
    }

    /// Moves the cursor to column `px` of row `py`, ignoring origin mode
    /// (`screen_write_cursormove` with both coordinates).
    pub fn cursor_to(&mut self, px: u32, py: u32) {
        self.cursor_move(Some(px), Some(py), false);
    }

    /// Moves the cursor to `px`, `py` (CUP), in the region when `origin`
    /// and origin mode is on. None keeps a coordinate.
    pub fn cursor_move(&mut self, mut px: Option<u32>, mut py: Option<u32>, origin: bool) {
        if origin
            && self.mode(ModeFlag::MODE_ORIGIN)
            && let Some(y) = py
        {
            py = Some(if y > self.s.rlower - self.s.rupper {
                self.s.rlower
            } else {
                y + self.s.rupper
            });
        }
        if let Some(x) = px
            && x > self.sx() - 1
        {
            px = Some(self.sx() - 1);
        }
        if let Some(y) = py
            && y > self.sy() - 1
        {
            py = Some(self.sy() - 1);
        }
        self.set_cursor(px, py);
    }

    /// Takes the run being collected for a clear of `used` columns from
    /// `x` and puts a fresh one in its place.
    fn clear_item(&mut self, x: u32, used: u32, bg: u32) -> CItem {
        let mut ci = std::mem::take(&mut self.st.item);
        ci.x = x;
        ci.used = used;
        ci.kind = CItemKind::Clear;
        ci.bg = bg;
        ci
    }

    /// Puts `ci` in row `y`'s list before index `before`, or last.
    fn insert_item(&mut self, y: u32, before: Option<usize>, ci: CItem) {
        let items = &mut self.lines()[y as usize].items;
        match before {
            Some(i) => items.insert(i, ci),
            None => items.push(ci),
        }
    }

    /// Clears the cursor's line (EL 2).
    pub fn clear_line(&mut self, bg: u32) {
        let sx = self.sx();
        let cy = self.s.cy;
        let gl = self.s.grid.line(self.s.grid.hsize + cy);
        if gl.celldata.is_empty() && Colour::from_raw(bg as i32).is_default() {
            return;
        }
        #[cfg(feature = "sixel")]
        self.image(ImageOp::CheckLine { py: cy, ny: 1 });

        // The line stays the start of a prompt or of a command's output
        // (OSC 133): a shell clears its prompt line to draw it again.
        let line = self.s.grid.hsize + cy;
        let marks = self.s.grid.line(line).flags
            & GridLineFlag::OSC133;
        let osc133 = self.s.grid.line(line).osc133;
        self.s.grid.view_clear(0, cy, sx, 1, bg);
        let gl = self.s.grid.get_line(line);
        gl.flags |= marks;
        gl.osc133 = osc133;

        self.collect_clear(cy, 1);
        let ci = self.clear_item(0, sx, bg);
        self.insert_item(cy, None, ci);
    }

    /// Clears from the cursor to the end of the line (EL 0).
    pub fn clear_end_of_line(&mut self, bg: u32) {
        let sx = self.sx();
        let (cx, cy) = (self.s.cx, self.s.cy);
        if cx == 0 {
            self.clear_line(bg);
            return;
        }
        let gl = self.s.grid.line(self.s.grid.hsize + cy);
        if cx > sx - 1 || (cx as usize >= gl.celldata.len() && Colour::from_raw(bg as i32).is_default()) {
            return;
        }
        #[cfg(feature = "sixel")]
        self.image(ImageOp::CheckLine { py: cy, ny: 1 });

        self.s.grid.view_clear(cx, cy, sx - cx, 1, bg);

        let (before, _) = self.collect_trim(cy, cx, sx - cx);
        let ci = self.clear_item(cx, sx - cx, bg);
        self.insert_item(cy, before, ci);
    }

    /// Clears from the start of the line to the cursor (EL 1).
    pub fn clear_start_of_line(&mut self, bg: u32) {
        let sx = self.sx();
        let (cx, cy) = (self.s.cx, self.s.cy);
        if cx >= sx - 1 {
            self.clear_line(bg);
            return;
        }
        #[cfg(feature = "sixel")]
        self.image(ImageOp::CheckLine { py: cy, ny: 1 });

        if cx > sx - 1 {
            self.s.grid.view_clear(0, cy, sx, 1, bg);
        } else {
            self.s.grid.view_clear(0, cy, cx + 1, 1, bg);
        }

        let (before, _) = self.collect_trim(cy, 0, cx + 1);
        let ci = self.clear_item(0, cx + 1, bg);
        self.insert_item(cy, before, ci);
    }

    /// Line feed: down one, scrolling the region at its bottom. Scrolls
    /// are counted and written by the next flush.
    pub fn linefeed(&mut self, wrapped: bool, bg: u32) {
        let hsize = self.s.grid.hsize;
        let (rupper, rlower) = (self.s.rupper, self.s.rlower);
        let gl = self.s.grid.get_line(hsize + self.s.cy);
        if wrapped {
            gl.flags |= GridLineFlag::WRAPPED;
        }

        log_debug!(
            "screen_write_linefeed: at {},{} (region {}-{})",
            self.s.cx,
            self.s.cy,
            rupper,
            rlower
        );

        if bg != self.st.bg {
            self.collect_flush(true, "screen_write_linefeed");
            self.st.bg = bg;
        }

        if self.s.cy == self.s.rlower {
            #[cfg(feature = "sixel")]
            {
                let op = if rlower == self.sy() - 1 {
                    ImageOp::ScrollUp { lines: 1 }
                } else {
                    ImageOp::CheckLine {
                        py: rupper,
                        ny: rlower - rupper,
                    }
                };
                self.image(op);
            }
            let now = self.sink.now();
            self.s
                .grid
                .view_scroll_region_up(self.s.rupper, self.s.rlower, bg, now);
            self.collect_scroll(bg);
            self.st.scrolled += 1;
        } else if self.s.cy < self.sy() - 1 {
            self.set_cursor(None, Some(self.s.cy + 1));
        }
    }

    /// Scrolls the region up `lines` (SU).
    pub fn scroll_up(&mut self, mut lines: u32, bg: u32) {
        if lines == 0 {
            lines = 1;
        } else if lines > self.s.rlower - self.s.rupper + 1 {
            lines = self.s.rlower - self.s.rupper + 1;
        }

        if bg != self.st.bg {
            self.collect_flush(true, "screen_write_scrollup");
            self.st.bg = bg;
        }

        #[cfg(feature = "sixel")]
        self.image(ImageOp::ScrollUp { lines });

        let now = self.sink.now();
        for _ in 0..lines {
            self.s
                .grid
                .view_scroll_region_up(self.s.rupper, self.s.rlower, bg, now);
            self.collect_scroll(bg);
        }
        self.st.scrolled += lines;
    }

    /// Clears from the cursor to the end of the screen (ED 0), into the
    /// history when the cursor is at the top left and scroll-on-clear is
    /// on.
    pub fn clear_end_of_screen(&mut self, bg: u32) {
        let (sx, sy) = (self.sx(), self.sy());
        let (cx, cy) = (self.s.cx, self.s.cy);

        #[cfg(feature = "sixel")]
        self.image(ImageOp::CheckLine { py: cy, ny: sy - cy });

        let pos = self.init_ctx(true);

        if cx == 0
            && cy == 0
            && self.s.grid.flags.contains(GridFlags::HISTORY)
            && self.sink.scroll_on_clear()
        {
            let now = self.sink.now();
            self.s.grid.view_clear_history(bg, now);
        } else {
            if cx < sx {
                self.s.grid.view_clear(cx, cy, sx - cx, 1, bg);
            }
            self.s.grid.view_clear(0, cy + 1, sx, sy - (cy + 1), bg);
        }

        self.collect_clear(cy + 1, sy - (cy + 1));
        self.collect_flush(false, "screen_write_clearendofscreen");
        if !self.should_draw_lines(cy, sy - cy) {
            return;
        }
        if !self.sink.has_pane() || !self.obscured() {
            self.write(&pos, TtyCmd::ClearEndOfScreen { bg });
            return;
        }

        // Can't just clear the screen, must avoid what covers the pane.
        // First the line with the cursor, then those below it.
        if cx < sx {
            self.clear_visible(cx, cy, sx - cx, bg);
        }
        for y in cy + 1..sy {
            self.set_cursor(Some(0), Some(y));
            self.clear_visible(0, y, sx, bg);
        }
        self.set_cursor(Some(cx), Some(cy));
    }

    /// Collects clears for the parts that can be seen of the `nx`
    /// columns from `px` on row `y`, on the row of the cursor. An
    /// obscured pane clears with these where another would clear a
    /// region of the terminal.
    fn clear_visible(&mut self, px: u32, y: u32, nx: u32, bg: u32) {
        let (xoff, yoff) = self.offset();
        let mut r = VisibleRanges::new();
        self.sink.visible_ranges(
            xoff.wrapping_add(px as i32),
            yoff.wrapping_add(y as i32),
            nx,
            &mut r,
        );
        for ri in r.iter() {
            self.collect_insert_clear((ri.px as i32).wrapping_sub(xoff) as u32, ri.nx, bg);
        }
    }

    /// Clears from the start of the screen to the cursor (ED 1).
    pub fn clear_start_of_screen(&mut self, bg: u32) {
        let sx = self.sx();
        let (cx, cy) = (self.s.cx, self.s.cy);

        // C passes cy - 1 unsigned, so on the first row the check covers
        // every line.
        #[cfg(feature = "sixel")]
        self.image(ImageOp::CheckLine {
            py: 0,
            ny: cy.wrapping_sub(1),
        });

        let pos = self.init_ctx(true);

        if cy > 0 {
            self.s.grid.view_clear(0, 0, sx, cy, bg);
        }
        if cx > sx - 1 {
            self.s.grid.view_clear(0, cy, sx, 1, bg);
        } else {
            self.s.grid.view_clear(0, cy, cx + 1, 1, bg);
        }

        self.collect_clear(0, cy);
        self.collect_flush(false, "screen_write_clearstartofscreen");
        if !self.should_draw_lines(0, cy + 1) {
            return;
        }
        if !self.sink.has_pane() || !self.obscured() {
            self.write(&pos, TtyCmd::ClearStartOfScreen { bg });
            return;
        }

        // Can't just clear the screen, must avoid what covers the pane.
        // The lines above the cursor first.
        for y in 0..cy {
            self.set_cursor(Some(0), Some(y));
            self.clear_visible(0, y, sx, bg);
        }
        // Then the line with the cursor, up to and with the cursor. tmux
        // 3.8 reads the cursor after the loop above moved it, so it
        // clears one column of the row above instead (question 2 of run
        // 24, ENG-152): the cursor from before the loop is meant.
        self.set_cursor(Some(0), Some(cy));
        let nx = (cx + 1).min(sx);
        let (xoff, yoff) = self.offset();
        let mut r = VisibleRanges::new();
        self.sink
            .visible_ranges(xoff, yoff.wrapping_add(cy as i32), nx, &mut r);
        for ri in r.iter() {
            self.collect_insert_clear((ri.px as i32).wrapping_sub(xoff) as u32, ri.nx, bg);
        }
        self.set_cursor(Some(cx), Some(cy));
    }

    /// Clears the screen (ED 2), into the history when scroll-on-clear is
    /// on.
    pub fn clear_screen(&mut self, bg: u32) {
        let (sx, sy) = (self.sx(), self.sy());

        #[cfg(feature = "sixel")]
        self.image(ImageOp::FreeAll);

        let pos = self.init_ctx(true);

        if self.s.grid.flags.contains(GridFlags::HISTORY) && self.sink.scroll_on_clear() {
            let now = self.sink.now();
            self.s.grid.view_clear_history(bg, now);
        } else {
            self.s.grid.view_clear(0, 0, sx, sy, bg);
        }

        self.collect_clear(0, sy);
        if !self.should_draw_lines(0, sy) {
            return;
        }
        if !self.sink.has_pane() || !self.obscured() {
            self.write(&pos, TtyCmd::ClearScreen { bg });
            return;
        }

        // Can't just clear the screen, must avoid what covers the pane:
        // every line in the parts that can be seen.
        let (cx, cy) = (self.s.cx, self.s.cy);
        for y in 0..sy {
            self.set_cursor(Some(0), Some(y));
            self.clear_visible(0, y, sx, bg);
        }
        self.set_cursor(Some(cx), Some(cy));
    }

    /// Cuts the runs of row `y` that overlap columns `x` to `x + used`,
    /// dropping those inside, and returns the index the new run goes
    /// before (`screen_write_collect_trim`), and whether a run that was
    /// dropped started a wrapped line.
    pub fn collect_trim(&mut self, y: u32, x: u32, used: u32) -> (Option<usize>, bool) {
        let items = &mut self.lines()[y as usize].items;
        let mut wrapped = false;
        let sx = x;
        let ex = x + used - 1;

        let mut i = 0;
        while i < items.len() {
            let ci = &mut items[i];
            let csx = ci.x;
            let cex = ci.x + ci.used - 1;

            // Item is entirely before.
            if cex < sx {
                i += 1;
                continue;
            }

            // Item is entirely after.
            if csx > ex {
                return (Some(i), wrapped);
            }

            // Item is entirely inside.
            if csx >= sx && cex <= ex {
                let ci = items.remove(i);
                if csx == 0 && ci.wrapped {
                    wrapped = true;
                }
                continue;
            }

            // Item under the start.
            if csx < sx && cex >= sx && cex <= ex {
                ci.used = sx - csx;
                i += 1;
                continue;
            }

            // Item covers the end.
            if cex > ex && csx >= sx && csx <= ex {
                ci.x = ex + 1;
                ci.used = cex - ex;
                return (Some(i), wrapped);
            }

            // Item must cover both sides.
            let ci2 = CItem {
                x: ex + 1,
                used: cex - ex,
                kind: ci.kind,
                bg: ci.bg,
                gc: ci.gc,
                ..CItem::default()
            };
            ci.used = sx - csx;
            items.insert(i + 1, ci2);
            return (Some(i + 1), wrapped);
        }
        (None, wrapped)
    }

    /// Drops the runs of `n` rows from `y`.
    pub fn collect_clear(&mut self, y: u32, n: u32) {
        for line in &mut self.lines()[y as usize..(y + n) as usize] {
            line.items.clear();
        }
    }

    /// Moves the runs of the region up a row, with a clear at its bottom
    /// (`screen_write_collect_scroll`).
    pub fn collect_scroll(&mut self, bg: u32) {
        let (rupper, rlower) = (self.s.rupper as usize, self.s.rlower as usize);
        let sx = self.sx();

        // The top line, its runs dropped, becomes the bottom one, and the
        // others move up a row with their runs and characters.
        self.collect_clear(rupper as u32, 1);
        let lines = self.lines();
        lines[rupper..=rlower].rotate_left(1);
        lines[rlower].items.push(CItem {
            x: 0,
            used: sx,
            kind: CItemKind::Clear,
            bg,
            ..CItem::default()
        });
    }

    /// Writes what was collected: the scrolled lines, then unless
    /// `scroll_only` every run, row by row (`screen_write_collect_flush`).
    pub fn collect_flush(&mut self, scroll_only: bool, from: &str) {
        // Nothing is drawn while the pane waits for a redraw or during
        // synchronized output, which marks what was collected dirty.
        if self.sink.draw_stopped() {
            self.collect_discard();
            return;
        }
        if self.mode(ModeFlag::MODE_SYNC) {
            if self.st.scrolled != 0 {
                let (rupper, rlower) = (self.s.rupper, self.s.rlower);
                self.should_draw_lines(rupper, rlower + 1 - rupper);
            }
            for y in 0..self.sy() {
                if !self.lines()[y as usize].items.is_empty() {
                    self.should_draw_line(y);
                }
            }
            self.collect_discard();
            return;
        }

        if self.st.scrolled != 0 && !self.collect_flush_scrolled() {
            self.collect_discard();
            return;
        }
        self.st.scrolled = 0;
        self.st.bg = 8;

        if scroll_only {
            return;
        }

        let (cx, cy) = (self.s.cx, self.s.cy);
        let mut written = 0;
        for y in 0..self.sy() {
            written += self.collect_flush_line(y);
        }
        self.s.cx = cx;
        self.s.cy = cy;

        log_debug!("screen_write_collect_flush: flushed {written} items ({from})");
    }

    /// Writes the lines scrolled at the bottom of the region as one
    /// scroll. Returns false when the pane is obscured: a scroll would
    /// move what covers it, so the whole pane was drawn again and what
    /// was collected is to be dropped.
    fn collect_flush_scrolled(&mut self) -> bool {
        let mut pos = self.init_ctx(true);
        if self.sink.has_pane() && self.obscured() {
            self.redraw_pane(&pos);
            return false;
        }

        if self.st.scrolled > self.s.rlower - self.s.rupper + 1 {
            self.st.scrolled = self.s.rlower - self.s.rupper + 1;
        }
        // A pane that ends below its window scrolls only what is in it.
        if let Some(frame) = self.sink.frame() {
            let below = i64::from(frame.yoff) + i64::from(self.sy()) - i64::from(frame.wsy);
            if below > 0 {
                pos.orlower = pos.orlower.wrapping_sub(below as u32);
            }
        }
        let cmd = TtyCmd::ScrollUp {
            bg: self.st.bg,
            n: self.st.scrolled,
        };
        self.write(&pos, cmd);
        true
    }

    /// Writes the runs collected for row `y`, each cut to the parts of
    /// the row that can be seen, and returns how many pieces were
    /// written. A run of which nothing can be seen stays collected.
    fn collect_flush_line(&mut self, y: u32) -> u32 {
        if self.lines()[y as usize].items.is_empty() {
            return 0;
        }
        // A pane that nothing covers and that lies in its window, or a
        // screen without a pane, is written whole: this runs for every
        // line of output, so it does not ask for ranges then. The answer
        // would be the whole row.
        let mut r = VisibleRanges::new();
        let mut xoff = 0;
        if self.sink.has_pane() && self.obscured() {
            let Some(frame) = self.sink.frame() else {
                return 0;
            };
            if i64::from(y) + i64::from(frame.yoff) >= i64::from(frame.wsy) {
                return 0;
            }
            xoff = frame.xoff;
            self.sink
                .visible_ranges(0, y as i32 + frame.yoff, frame.wsx, &mut r);
        } else {
            r.set_whole(0, self.sx());
        }

        // The runs are taken out while they are written and the list put
        // back, keeping its allocation. Writing reads only the grid.
        let mut items = std::mem::take(&mut self.lines()[y as usize].items);
        let mut count = 0;
        let mut last = None;
        items.retain(|ci| {
            if let Some(last) = last
                && ci.x <= last
            {
                panic!("collect list not in order: {} <= {last}", ci.x);
            }

            let (c_start, c_end) = (i64::from(ci.x), i64::from(ci.x) + i64::from(ci.used));
            let xoff = i64::from(xoff);
            let mut written = false;
            for ri in r.iter() {
                let (r_start, r_end) = (i64::from(ri.px), i64::from(ri.px) + i64::from(ri.nx));
                if c_start + xoff >= r_end || c_end + xoff <= r_start {
                    continue;
                }
                let w_start = c_start.max(r_start - xoff);
                let w_end = c_end.min(r_end - xoff);
                if w_end <= w_start {
                    continue;
                }
                let (w_start, w_length) = (w_start as u32, (w_end - w_start) as u32);

                self.set_cursor(Some(w_start), Some(y));
                match ci.kind {
                    CItemKind::Clear => {
                        let pos = self.init_ctx(true);
                        let cmd = TtyCmd::ClearCharacter {
                            bg: ci.bg,
                            n: w_length,
                        };
                        self.write(&pos, cmd);
                    }
                    CItemKind::Text => {
                        let pos = self.init_ctx(false);
                        let s: &Screen = self.s;
                        let line = &s.write_list.as_ref().expect("collect list")[y as usize];
                        let data = &line.data[w_start as usize..(w_start + w_length) as usize];
                        let cmd = TtyCmd::Cells {
                            cell: &ci.gc,
                            wrapped: ci.wrapped,
                            data,
                        };
                        self.sink.write(&pos, cmd, s);
                    }
                }
                count += 1;
                written = true;
            }
            if written {
                last = Some(ci.x);
            }
            !written
        });
        self.lines()[y as usize].items = items;
        count
    }

    /// Drops everything collected and the scrolled lines.
    fn collect_discard(&mut self) {
        for line in self.lines() {
            line.items.clear();
        }
        self.st.scrolled = 0;
        self.st.bg = 8;
    }

    /// Ends writing (`screen_write_stop`): the collected run ends and
    /// what was collected is written.
    pub fn finish(mut self) {
        self.collect_end();
        self.collect_flush(false, "screen_write_stop");
    }

    /// Ends the run being collected: puts it in its line's list and sets
    /// its cells in the grid, clearing wide characters it cut
    /// (`screen_write_collect_end`).
    pub fn collect_end(&mut self) {
        if self.st.item.used == 0 {
            return;
        }
        let (cx, cy) = (self.s.cx, self.s.cy);
        let sx = self.sx();

        let (before, wrapped) = self.collect_trim(cy, cx, self.st.item.used);
        let mut ci = std::mem::take(&mut self.st.item);
        ci.x = cx;
        ci.wrapped |= wrapped;
        self.insert_item(cy, before, ci);

        // A wide character the run starts inside is broken up: its cells
        // become blanks that keep their background, and are cleared on
        // the terminal too.
        let (mut bx, mut bnx) = (0, 0);
        if cx != 0 {
            let mut xx = cx;
            let mut gc = GridCell::ZERO;
            while xx > 0 {
                gc = self.s.grid.view_get_cell(xx, cy);
                if !gc.flags.intersects(GridFlag::PADDING) {
                    break;
                }
                self.clear_cell(xx, cy);
                xx -= 1;
            }
            if xx != cx {
                if xx == 0 {
                    gc = self.s.grid.view_get_cell(0, cy);
                }
                if gc.data.width > 1 || gc.flags.intersects(GridFlag::PADDING) {
                    self.clear_cell(xx, cy);
                }
                bx = xx;
                bnx = cx - xx;
            }
        }

        #[cfg(feature = "sixel")]
        self.image(ImageOp::CheckArea {
            px: cx,
            py: cy,
            nx: ci.used,
            ny: 1,
        });

        let s = &mut *self.s;
        let line = &s.write_list.as_ref().expect("collect list")[cy as usize];
        s.grid.view_set_cells(
            cx,
            cy,
            &ci.gc,
            &line.data[ci.x as usize..(ci.x + ci.used) as usize],
        );
        if bnx != 0 {
            self.insert_clears(bx, bnx);
        }
        self.set_cursor(Some(cx + ci.used), None);

        // The same for a wide character the run ends inside.
        let start = self.s.cx;
        let mut xx = start;
        while xx < sx {
            let gc = self.s.grid.view_get_cell(xx, cy);
            if !gc.flags.intersects(GridFlag::PADDING) {
                break;
            }
            self.clear_cell(xx, cy);
            xx += 1;
        }
        if xx != start {
            self.insert_clears(start, xx - start);
        }
    }

    /// Makes a cell of a wide character that is being broken up a blank
    /// that keeps its background (`screen_write_clear_cell`).
    fn clear_cell(&mut self, px: u32, py: u32) {
        let mut gc = GRID_DEFAULT_CELL;
        gc.bg = self.s.grid.view_get_cell(px, py).bg;
        self.s.grid.view_set_cell(px, py, &gc);
    }

    /// Collects a clear of `nx` cells from `px` on the cursor's row
    /// (`screen_write_collect_insert_clear`).
    fn collect_insert_clear(&mut self, px: u32, nx: u32, bg: u32) {
        if nx != 0 {
            let cy = self.s.cy;
            let (before, _) = self.collect_trim(cy, px, nx);
            let ci = self.clear_item(px, nx, bg);
            self.insert_item(cy, before, ci);
        }
    }

    /// Collects clears for `nx` cells from `px` on the cursor's row that
    /// are already blank in the grid, one per run of the same background
    /// (`screen_write_insert_clears`).
    fn insert_clears(&mut self, px: u32, nx: u32) {
        let cy = self.s.cy;
        let mut start = px;
        let mut bg = Colour::DEFAULT;
        for xx in px..px + nx {
            let cell_bg = self.s.grid.view_get_cell(xx, cy).bg;
            if xx == start {
                bg = cell_bg;
            } else if cell_bg != bg {
                self.collect_insert_clear(start, xx - start, bg.raw() as u32);
                start = xx;
                bg = cell_bg;
            }
        }
        self.collect_insert_clear(start, px + nx - start, bg.raw() as u32);
    }

    /// Adds a character to the run being collected, or writes it as a
    /// cell when it cannot be collected (`screen_write_collect_add`). Only
    /// printable ASCII is collected, with wrap on, insert mode off and no
    /// selection.
#[inline]
    pub fn collect_add(&mut self, gc: &GridCell) {
        let sx = self.sx();

        // The attributes are not checked: input_parse ends the run when
        // anything but a plain character arrives.
        if gc.data.width != 1
            || gc.data.size != 1
            || gc.data.data[0] >= 0x7f
            || gc.flags.intersects(GridFlag::TAB)
            || gc.attr.intersects(GridAttr::GRID_ATTR_CHARSET)
            || !self.mode(ModeFlag::MODE_WRAP)
            || self.mode(ModeFlag::MODE_INSERT)
            || self.s.sel.is_some()
        {
            self.collect_end();
            self.collect_flush(false, "screen_write_collect_add");
            self.cell(gc);
            return;
        }

        if self.s.cx > sx - 1 || self.st.item.used > sx - 1 - self.s.cx {
            self.collect_end();
        }

        if self.s.cx > sx - 1 {
            self.st.item.wrapped = true;
            self.linefeed(true, 8);
            self.set_cursor(Some(0), None);
        }

        if self.st.item.used == 0 {
            self.st.item.gc = *gc;
        }
        let at = (self.s.cx + self.st.item.used) as usize;
        let cy = self.s.cy as usize;
        let line = &mut self.lines()[cy];
        if line.data.len() < sx as usize {
            line.data.resize(sx as usize, 0);
        }
        line.data[at] = gc.data.data[0];
        self.st.item.used += 1;
    }

    /// Writes one cell at the cursor and moves it on (`screen_write_cell`):
    /// combines with the cell before when it should, wraps, pads wide
    /// characters, clears what it cuts, keeps the selection's style, and
    /// skips drawing when the cell is unchanged.
    #[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
    pub fn cell(&mut self, gc: &GridCell) {
        let (sx, sy) = (self.sx(), self.sy());
        let width = u32::from(gc.data.width);
        let mut skip = true;
        let mut redraw = false;

        // Ignore padding cells.
        if gc.flags.intersects(GridFlag::PADDING) {
            return;
        }

        // Get the previous cell to check for combining.
        if self.combine(gc) {
            return;
        }

        // Flush any existing scrolling.
        self.collect_flush(true, "screen_write_cell");

        // If this character doesn't fit, ignore it. C's unsigned
        // arithmetic wraps when the character is wider than the screen.
        let wrap = self.mode(ModeFlag::MODE_WRAP);
        if !wrap
            && width > 1
            && (width > sx || (self.s.cx != sx && self.s.cx > sx.wrapping_sub(width)))
        {
            return;
        }

        // If in insert mode, make space for the cells.
        if self.mode(ModeFlag::MODE_INSERT) {
            self.s.grid.view_insert_cells(self.s.cx, self.s.cy, width, 8);
            skip = false;
        }

        // Check this will fit on the current line and wrap if not.
        if wrap && self.s.cx > sx.wrapping_sub(width) {
            self.linefeed(true, 8);
            self.set_cursor(Some(0), None);
            self.collect_flush(false, "screen_write_cell");
        }

        // Sanity check cursor position.
        if self.s.cx > sx.wrapping_sub(width) || self.s.cy > sy - 1 {
            return;
        }
        let pos = self.init_ctx(false);
        let (cx, cy) = (self.s.cx, self.s.cy);
        let line = self.s.grid.hsize + cy;

        // Handle overwriting of UTF-8 characters.
        if self.s.grid.line(line).flags.intersects(GridLineFlag::EXTENDED) {
            let now_gc = self.s.grid.view_get_cell(cx, cy);
            if self.overwrite(&now_gc, width) {
                redraw = true;
                skip = false;
            }
        }

        // If the new character is UTF-8 wide, fill in padding cells. Have
        // already ensured there is enough room.
        for xx in (cx + 1)..(cx + width) {
            self.s.grid.view_set_padding(xx, cy, gc.bg);
            skip = false;
        }

        // If no change, do not draw.
        if skip {
            let gl = self.s.grid.line(line);
            match gl.celldata.get(cx as usize) {
                None => skip = grid_cells_equal(gc, &GRID_DEFAULT_CELL),
                Some(gce) => match gce.packed() {
                    None => skip = false,
                    Some(d) => {
                        if gc.flags != gce.flags
                            || gc.attr.bits() != u16::from(d.attr)
                            || gc.fg.raw() != i32::from(d.fg)
                            || gc.bg.raw() != i32::from(d.bg)
                            || gc.data.width != 1
                            || gc.data.size != 1
                            || d.data != gc.data.data[0]
                        {
                            skip = false;
                        }
                    }
                },
            }
        }

        // Update the selected flag and set the cell.
        let selected = screen_selected(self.s, cx, cy);
        let mut tmp_gc = *gc;
        if selected && !gc.flags.intersects(GridFlag::SELECTED) {
            tmp_gc.flags |= GridFlag::SELECTED;
            self.s.grid.view_set_cell(cx, cy, &tmp_gc);
        } else if !selected && gc.flags.intersects(GridFlag::SELECTED) {
            tmp_gc.flags &= !GridFlag::SELECTED;
            self.s.grid.view_set_cell(cx, cy, &tmp_gc);
        } else if !skip {
            self.s.grid.view_set_cell(cx, cy, gc);
        }
        if selected {
            skip = false;
        }

        // Which columns of the character can be seen, before the cursor
        // moves. A pane nothing covers shows all of it.
        let covered = self.sink.has_pane() && self.obscured();
        let mut r = VisibleRanges::new();
        let (xoff, yoff) = if covered { self.offset() } else { (0, 0) };
        if covered {
            self.sink.visible_ranges(
                xoff.wrapping_add(cx as i32),
                yoff.wrapping_add(cy as i32),
                width,
                &mut r,
            );
        }

        // Move the cursor. If not wrapping, stick at the last character and
        // replace it.
        let not_wrap = i32::from(!wrap);
        if cx <= (sx as i32 - not_wrap - width as i32) as u32 {
            self.set_cursor(Some(cx + width), None);
        } else {
            self.set_cursor(Some((sx as i32 - not_wrap) as u32), None);
        }

        // Create space for character in insert mode.
        if self.mode(ModeFlag::MODE_INSERT) {
            self.collect_flush(false, "screen_write_cell");
            // C leaves the background 0 here.
            if self.should_draw_line(self.s.cy) {
                self.write(&pos, TtyCmd::InsertCharacter { bg: 0, n: width });
            }
        }

        // If not writing, done now.
        if skip || !self.should_draw_line(self.s.cy) {
            return;
        }

        // A wide character was broken up: draw the whole line again.
        if redraw && self.sink.has_pane() {
            self.redraw_line(&pos, self.s.cy);
            return;
        }

        // Work out the cell attributes.
        if selected {
            screen_selected_cell(self.s, &mut tmp_gc, gc);
        } else {
            tmp_gc = *gc;
        }

        // If the cell is fully visible, it can be written entirely.
        if !covered || r.columns() >= width {
            self.write(
                &pos,
                TtyCmd::Cell {
                    cell: &tmp_gc,
                    invalidate: false,
                },
            );
            return;
        }

        // Otherwise this is a wide character partly obscured. Write
        // spaces in the columns that can be seen.
        tmp_gc.data = Utf8Data::single(b' ');
        for ri in r.iter() {
            for n in 0..ri.nx {
                let at = TtyPos {
                    ocx: (ri.px as i32).wrapping_sub(xoff) as u32 + n,
                    ..pos
                };
                self.write(
                    &at,
                    TtyCmd::Cell {
                        cell: &tmp_gc,
                        invalidate: false,
                    },
                );
            }
        }
    }

    /// Joins a zero width or combining character to the cell before when
    /// it should (`screen_write_combine`). Returns true when the character
    /// was combined or dropped, false when it goes in a cell of its own.
    /// The decision is [`utf8_combine`].
    pub fn combine(&mut self, gc: &GridCell) -> bool {
        let mut cx = self.s.cx;
        let cy = self.s.cy;

        // Find the cell to combine with: the one before the cursor, or the
        // one before that when the cell before is padding. It must start
        // that far back.
        let mut n = 1;
        let mut last: Option<GridCell> = None;
        if cx != 0 {
            let mut cell = self.s.grid.view_get_cell(cx - n, cy);
            if cx != 1 && cell.flags.intersects(GridFlag::PADDING) {
                n = 2;
                cell = self.s.grid.view_get_cell(cx - n, cy);
            }
            if n == u32::from(cell.data.width) && !cell.flags.intersects(GridFlag::PADDING) {
                last = Some(cell);
            }
        }

        let vs_wide = self.sink.vs_always_wide();
        let (data, widen) = match utf8_combine(last.as_ref().map(|l| &l.data), &gc.data, vs_wide) {
            Combine::Discard => return true,
            Combine::Separate => return false,
            Combine::Combined { data, widen } => (data, widen),
        };
        let Some(mut last) = last else {
            unreachable!("combined without a cell")
        };

        // Combining, so flush any pending output.
        self.collect_flush(false, "screen_write_combine");

        // Set the new cell, two columns wide when forced.
        last.data = data;
        if widen {
            n = 2;
            cx += 1;
        }
        self.s.grid.view_set_cell(cx - n, cy, &last);
        if widen {
            self.s.grid.view_set_padding(cx - 1, cy, last.bg);
        }

        // Check if all of this character is visible. When part of it is
        // obscured it is not drawn, as in tmux 3.8.
        if self.sink.has_pane() && self.obscured() {
            let (xoff, yoff) = self.offset();
            let mut r = VisibleRanges::new();
            self.sink.visible_ranges(
                xoff.wrapping_add((cx - n) as i32),
                yoff.wrapping_add(cy as i32),
                n,
                &mut r,
            );
            if r.columns() < n {
                return true;
            }
        }

        // Redraw the combined cell. If forcing the cell to width 2, reset the
        // cached cursor position in the tty, since we don't really know
        // whether the terminal thought the character was width 1 or width 2
        // and what it is going to do now.
        self.set_cursor(Some(cx - n), Some(cy));
        let pos = self.init_ctx(false);
        if self.should_draw_line(cy) {
            self.write(
                &pos,
                TtyCmd::Cell {
                    cell: &last,
                    invalidate: widen,
                },
            );
        }
        self.set_cursor(Some(cx), Some(cy));

        true
    }

    /// Clears the rest of wide characters that a cell of `width` at the
    /// cursor cuts (`screen_write_overwrite`). `gc` is the cell there now.
    /// Returns whether anything was cleared.
    pub fn overwrite(&mut self, gc: &GridCell, width: u32) -> bool {
        let (cx, cy) = (self.s.cx, self.s.cy);
        let mut done = false;

        if gc.flags.intersects(GridFlag::PADDING) {
            // A padding cell, so clear any following and leading padding
            // cells back to the character. Don't overwrite the current
            // cell as that happens later anyway.
            let mut xx = cx + 1;
            loop {
                xx -= 1;
                if xx == 0 {
                    break;
                }
                let tmp_gc = self.s.grid.view_get_cell(xx, cy);
                if !tmp_gc.flags.intersects(GridFlag::PADDING) {
                    break;
                }
                self.clear_cell(xx, cy);
            }

            // Overwrite the character at the start of this padding.
            self.clear_cell(xx, cy);
            done = true;
        }

        // Overwrite any padding cells that belong to any UTF-8 characters
        // we'll be overwriting with the current character.
        if width != 1 || gc.data.width != 1 || gc.flags.intersects(GridFlag::PADDING) {
            let mut xx = cx + width - 1;
            loop {
                xx += 1;
                if xx >= self.sx() {
                    break;
                }
                let tmp_gc = self.s.grid.view_get_cell(xx, cy);
                if !tmp_gc.flags.intersects(GridFlag::PADDING) {
                    break;
                }
                self.clear_cell(xx, cy);
                done = true;
            }
        }

        done
    }
}

/// A recording sink and screens for tests of the writer and its callers.
#[cfg(test)]
pub(crate) mod testing {
    use tmux_grid::Grid;
    use crate::pane::terminal::SyncDirty;

    use super::*;
    use crate::screen::screen_placeholder;
    use crate::window::visible::WindowGeometry;

    /// A command as the recording sink keeps it.
    #[derive(Debug, PartialEq, Eq)]
    pub(crate) enum Rec {
        Sync { sync: bool },
        Cell { at: (u32, u32), text: Vec<u8>, invalidate: bool },
        Cells { at: (u32, u32), text: Vec<u8>, wrapped: bool },
        Clear { at: (u32, u32), n: u32, bg: u32 },
        ScrollUp { n: u32 },
        ClearScreen,
        ClearEndOfScreen { at: (u32, u32) },
        ClearStartOfScreen { at: (u32, u32) },
        InsertCharacter { at: (u32, u32), n: u32 },
        DeleteCharacter { at: (u32, u32), n: u32 },
        InsertLine { at: (u32, u32), n: u32 },
        DeleteLine { at: (u32, u32), n: u32 },
        ReverseIndex,
        ScrollDown { n: u32 },
        AlignmentTest,
        SetSelection { flags: Vec<u8>, data: Vec<u8> },
        RawString { data: Vec<u8>, invisible: bool },
        RedrawLine { at: (u32, u32), n: u32 },
        FullRedraw,
        Alternate { on: bool },
        ImageCrop { oy: u32, sx: u32, sy: u32 },
        Image { at: (u32, u32) },
    }

    /// A sink that records what reaches it.
    #[derive(Default)]
    pub(crate) struct Recorder {
        pub(crate) recs: Vec<Rec>,
        pub(crate) moves: usize,
        /// How often the pane was asked to be redrawn.
        pub(crate) redraws: usize,
        /// The size in cells of the image being written.
        pub(crate) image: Option<(u32, u32)>,
        /// Whether the screen is the alternate one.
        pub(crate) alternate: bool,
        /// The variation-selector-always-wide option turned off.
        pub(crate) vs_narrow: bool,
        /// Whether the screen is a pane's.
        pub(crate) pane: bool,
        /// The pane's window, in which the pane has the number 0. None
        /// for a window the size of the screen with only this pane.
        pub(crate) window: Option<WindowGeometry>,
        /// Whether drawing is off (a pane waiting for a redraw).
        pub(crate) stopped: bool,
        /// The rows marked during synchronized output.
        pub(crate) dirty: SyncDirty,
    }

    impl WriterSink for Recorder {
        fn sync_start(&mut self, _pos: &TtyPos, sync: bool, _s: &Screen) {
            self.recs.push(Rec::Sync { sync });
        }

        fn write(&mut self, pos: &TtyPos, cmd: TtyCmd<'_>, _s: &Screen) {
            let at = (pos.ocx, pos.ocy);
            self.recs.push(match cmd {
                TtyCmd::Cell { cell, invalidate } => Rec::Cell {
                    at,
                    text: cell.data.data[..cell.data.size as usize].to_vec(),
                    invalidate,
                },
                TtyCmd::Cells {
                    data, wrapped, ..
                } => Rec::Cells {
                    at,
                    text: data.to_vec(),
                    wrapped,
                },
                TtyCmd::ClearCharacter { bg, n } => Rec::Clear { at, n, bg },
                TtyCmd::ScrollUp { n, .. } => Rec::ScrollUp { n },
                TtyCmd::ClearScreen { .. } => Rec::ClearScreen,
                TtyCmd::ClearEndOfScreen { .. } => Rec::ClearEndOfScreen { at },
                TtyCmd::ClearStartOfScreen { .. } => Rec::ClearStartOfScreen { at },
                TtyCmd::InsertCharacter { n, .. } => Rec::InsertCharacter { at, n },
                TtyCmd::DeleteCharacter { n, .. } => Rec::DeleteCharacter { at, n },
                TtyCmd::InsertLine { n, .. } => Rec::InsertLine { at, n },
                TtyCmd::DeleteLine { n, .. } => Rec::DeleteLine { at, n },
                TtyCmd::ReverseIndex { .. } => Rec::ReverseIndex,
                TtyCmd::ScrollDown { n, .. } => Rec::ScrollDown { n },
                TtyCmd::AlignmentTest => Rec::AlignmentTest,
                TtyCmd::SetSelection { flags, data } => Rec::SetSelection {
                    flags: flags.to_bytes().to_vec(),
                    data: data.to_vec(),
                },
                TtyCmd::RedrawLine { n } => Rec::RedrawLine { at, n },
                TtyCmd::RawString {
                    data,
                    allow_invisible_panes,
                } => Rec::RawString {
                    data: data.to_vec(),
                    invisible: allow_invisible_panes,
                },
            });
        }

        fn cursor_moved(&mut self) {
            self.moves += 1;
        }

        fn redraw(&mut self) {
            self.redraws += 1;
        }

        fn has_pane(&self) -> bool {
            self.pane
        }

        fn frame(&mut self) -> Option<PaneFrame> {
            if !self.pane {
                return None;
            }
            self.window.as_ref().and_then(|w| w.frame(0))
        }

        fn visible_ranges(&mut self, px: i32, py: i32, width: u32, r: &mut VisibleRanges) {
            match &self.window {
                Some(window) if self.pane => window.visible_ranges(Some(0), px, py, width, r),
                _ => WindowGeometry::default().visible_ranges(None, px, py, width, r),
            }
        }

        fn obscured(&mut self) -> bool {
            self.pane && self.window.as_ref().is_some_and(|w| w.pane_is_obscured(0))
        }

        fn draw_stopped(&mut self) -> bool {
            self.stopped
        }

        fn mark_dirty(&mut self, y: u32, ny: u32, sy: u32) {
            self.dirty.mark(y, ny, sy);
        }

        fn sync_end(&mut self, on: bool, sy: u32) -> Option<Vec<u32>> {
            if on { self.dirty.take(sy) } else { None }
        }

        fn full_redraw(&mut self, _pos: &TtyPos, _s: &Screen) {
            self.recs.push(Rec::FullRedraw);
        }

        fn alternate_screen(&mut self) -> bool {
            true
        }

        fn alternate(
            &mut self,
            _s: &mut Screen,
            on: bool,
            _gc: Option<&mut GridCell>,
            _cursor: bool,
        ) -> bool {
            self.recs.push(Rec::Alternate { on });
            let switched = self.alternate != on;
            self.alternate = on;
            switched
        }

        fn image(&mut self, _s: &mut Screen, _op: ImageOp) -> bool {
            false
        }

        #[cfg(feature = "sixel")]
        fn image_size(&mut self) -> Option<(u32, u32)> {
            self.image
        }

        #[cfg(feature = "sixel")]
        fn image_crop(&mut self, oy: u32, sx: u32, sy: u32) -> Option<(u32, u32)> {
            self.recs.push(Rec::ImageCrop { oy, sx, sy });
            self.image = Some((sx, sy));
            self.image
        }

        #[cfg(feature = "sixel")]
        fn write_image(&mut self, pos: &TtyPos, _s: &mut Screen) {
            self.recs.push(Rec::Image {
                at: (pos.ocx, pos.ocy),
            });
        }

        fn vs_always_wide(&mut self) -> bool {
            !self.vs_narrow
        }

        fn scroll_on_clear(&mut self) -> bool {
            false
        }

        fn now(&self) -> i64 {
            0
        }
    }

    /// A screen of `sx` by `sy` in wrap mode, with its collect list.
    pub(crate) fn screen(sx: u32, sy: u32) -> Screen {
        let mut s = screen_placeholder();
        s.grid = Box::new(Grid::new(sx, sy, 0));
        s.rlower = sy - 1;
        s.mode = ModeFlag::MODE_CURSOR | ModeFlag::MODE_WRAP;
        s.write_list = Some(make_collect_list(sy));
        s
    }

    pub(crate) fn cell(bytes: &[u8], width: u8) -> GridCell {
        let mut gc = GRID_DEFAULT_CELL;
        let mut data = [0u8; 4];
        data[..bytes.len()].copy_from_slice(bytes);
        gc.data = Utf8Data::new(data, bytes.len() as u8, bytes.len() as u8, width);
        gc
    }

}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use crate::window::visible::{PaneRect, WindowGeometry};

    /// Writes `text` as `input_parse` does: ASCII collected, line feeds
    /// and carriage returns ending the run.
    fn type_text<S: WriterSink>(w: &mut ScreenWriter<'_, S>, text: &[u8]) {
        for &b in text {
            match b {
                b'\n' => {
                    w.collect_end();
                    w.linefeed(false, 8);
                }
                b'\r' => {
                    w.collect_end();
                    w.carriage_return();
                }
                _ => w.collect_add(&cell(&[b], 1)),
            }
        }
        w.collect_end();
    }

    fn row(s: &Screen, y: u32) -> String {
        (0..s.grid.sx)
            .map(|x| {
                let gc = s.grid.view_get_cell(x, y);
                if gc.flags.intersects(GridFlag::PADDING) {
                    String::new()
                } else {
                    String::from_utf8_lossy(&gc.data.data[..gc.data.size as usize]).into_owned()
                }
            })
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    /// A window of 20 by 6 with the writer's pane (number 0) over all
    /// of it and `above` on top of it.
    fn covered(above: &[PaneRect]) -> Recorder {
        let mut panes = above.to_vec();
        panes.push(PaneRect::tiled(0, 0, 0, 20, 6));
        Recorder {
            pane: true,
            window: Some(WindowGeometry {
                sx: 20,
                sy: 6,
                scrollbars_left: false,
                panes,
            }),
            ..Recorder::default()
        }
    }

    /// A floating pane with a border.
    fn floating(xoff: i32, yoff: i32, sx: u32, sy: u32) -> PaneRect {
        PaneRect {
            floating: true,
            xoff,
            yoff,
            ..PaneRect::tiled(1, 0, 0, sx, sy)
        }
    }

    /// What reached the sink, without the starts of synchronized updates.
    fn drawn(sink: &Recorder) -> Vec<&Rec> {
        sink.recs
            .iter()
            .filter(|r| !matches!(r, Rec::Sync { .. }))
            .collect()
    }

    #[test]
    fn collected_runs_are_cut_to_what_can_be_seen() {
        // A floating pane at columns 8 to 11 of rows 1 and 2, with its
        // border one cell around that: columns 7 to 12, rows 0 to 3.
        let mut s = screen(20, 6);
        let (mut st, mut sink) = (WriterState::new(), covered(&[floating(8, 1, 4, 2)]));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        type_text(&mut w, b"0123456789abcdefghij");
        w.set_cursor(Some(0), Some(4));
        type_text(&mut w, b"below");
        w.set_cursor(Some(0), Some(2));
        type_text(&mut w, b"abcdefghijklmnop");
        w.set_cursor(Some(5), Some(2));
        w.clear_end_of_line(8);
        w.collect_flush(false, "test");
        assert_eq!(
            drawn(&sink),
            [
                // Row 0: left and right of the border.
                &Rec::Cells {
                    at: (0, 0),
                    text: b"0123456".to_vec(),
                    wrapped: false
                },
                &Rec::Cells {
                    at: (13, 0),
                    text: b"defghij".to_vec(),
                    wrapped: false
                },
                // Row 2: the clear from column 5 is cut in two as well.
                &Rec::Cells {
                    at: (0, 2),
                    text: b"abcde".to_vec(),
                    wrapped: false
                },
                &Rec::Clear {
                    at: (5, 2),
                    n: 2,
                    bg: 8
                },
                &Rec::Clear {
                    at: (13, 2),
                    n: 7,
                    bg: 8
                },
                // Row 4 is below the floating pane.
                &Rec::Cells {
                    at: (0, 4),
                    text: b"below".to_vec(),
                    wrapped: false
                },
            ]
        );
        // The screen has all of it, also what could not be drawn.
        assert_eq!(row(&s, 0), "0123456789abcdefghij");
    }

    #[test]
    fn a_run_nothing_of_which_can_be_seen_stays_collected() {
        let mut s = screen(20, 6);
        let (mut st, mut sink) = (WriterState::new(), covered(&[floating(8, 1, 4, 2)]));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.set_cursor(Some(8), Some(1));
        type_text(&mut w, b"xy");
        w.collect_flush(false, "test");
        assert!(drawn(&sink).is_empty());
        assert_eq!(s.write_list.as_ref().unwrap()[1].items.len(), 1);
    }

    #[test]
    fn a_line_is_redrawn_in_the_parts_that_can_be_seen() {
        let mut s = screen(20, 6);
        let (mut st, mut sink) = (WriterState::new(), covered(&[floating(8, 1, 4, 2)]));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.redraw_lines(&[1, 5]);
        assert_eq!(
            drawn(&sink),
            [
                &Rec::RedrawLine { at: (0, 1), n: 7 },
                &Rec::RedrawLine { at: (13, 1), n: 7 },
                &Rec::RedrawLine { at: (0, 5), n: 20 },
            ]
        );

        // A part of one column is drawn as a cell.
        let (mut st, mut sink) = (WriterState::new(), covered(&[floating(2, 1, 17, 2)]));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.redraw_lines(&[1]);
        assert!(
            matches!(drawn(&sink)[..], [&Rec::Cell { at: (0, 1), .. }]),
            "{:?}",
            sink.recs
        );
    }

    #[test]
    fn an_obscured_pane_is_redrawn_where_it_would_scroll() {
        let mut s = screen(20, 6);
        let (mut st, mut sink) = (WriterState::new(), covered(&[floating(8, 1, 4, 2)]));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.set_cursor(Some(0), Some(5));
        type_text(&mut w, b"last\nnext");
        w.collect_flush(false, "test");
        // No scroll, which would move the floating pane's cells: every
        // row is drawn again around it, and the text collected is
        // dropped because the redraw has it.
        let recs = drawn(&sink);
        assert!(!recs.iter().any(|r| matches!(r, Rec::ScrollUp { .. })));
        assert!(!recs.iter().any(|r| matches!(r, Rec::Cells { .. })));
        assert_eq!(
            recs.iter()
                .filter(|r| matches!(r, Rec::RedrawLine { .. }))
                .count(),
            // Rows 0 to 3 in two parts, rows 4 and 5 whole.
            10
        );
        assert!(s.write_list.as_ref().unwrap().iter().all(|l| l.items.is_empty()));

        // A pane nothing covers scrolls.
        let mut s = screen(20, 6);
        let (mut st, mut sink) = (WriterState::new(), covered(&[]));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.set_cursor(Some(0), Some(5));
        type_text(&mut w, b"last\nnext");
        w.collect_flush(false, "test");
        assert!(drawn(&sink).iter().any(|r| matches!(r, Rec::ScrollUp { n: 1 })));
    }

    /// The clears among what was drawn, as (column, row, columns).
    fn clears(sink: &Recorder) -> Vec<(u32, u32, u32)> {
        sink.recs
            .iter()
            .filter_map(|r| match r {
                Rec::Clear { at, n, .. } => Some((at.0, at.1, *n)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_obscured_pane_redraws_where_it_would_insert_or_delete() {
        let mut s = screen(20, 6);
        let (mut st, mut sink) = (WriterState::new(), covered(&[floating(8, 1, 4, 2)]));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        // Characters: the line with the cursor, in its visible parts.
        w.set_cursor(Some(2), Some(1));
        w.insert_character(2, 8);
        w.delete_character(1, 8);
        w.clear_character(3, 8);
        assert_eq!(
            drawn(w.sink),
            [
                &Rec::RedrawLine { at: (0, 1), n: 7 },
                &Rec::RedrawLine { at: (13, 1), n: 7 },
                &Rec::RedrawLine { at: (0, 1), n: 7 },
                &Rec::RedrawLine { at: (13, 1), n: 7 },
                &Rec::RedrawLine { at: (0, 1), n: 7 },
                &Rec::RedrawLine { at: (13, 1), n: 7 },
            ]
        );

        // Lines and scrolls: every row, each in its visible parts (rows
        // 0 to 3 in two parts, rows 4 and 5 whole).
        for op in 0..5 {
            w.sink.recs.clear();
            w.set_cursor(Some(0), Some(0));
            match op {
                0 => w.insert_line(1, 8),
                1 => w.delete_line(1, 8),
                2 => w.reverse_index(8),
                3 => w.scroll_down(1, 8),
                _ => w.alignment_test(),
            }
            let recs = drawn(w.sink);
            assert_eq!(recs.len(), 10, "operation {op}: {recs:?}");
            assert!(recs.iter().all(|r| matches!(r, Rec::RedrawLine { .. })));
        }

        // A pane nothing covers uses the terminal's operations.
        let (mut st, mut sink) = (WriterState::new(), covered(&[]));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.set_cursor(Some(2), Some(1));
        w.insert_character(2, 8);
        w.insert_line(1, 8);
        assert_eq!(
            drawn(&sink),
            [
                &Rec::InsertCharacter { at: (2, 1), n: 2 },
                &Rec::InsertLine { at: (2, 1), n: 1 },
            ]
        );
    }

    #[test]
    fn an_obscured_pane_clears_around_what_covers_it() {
        // The floating pane with its border covers columns 7 to 12 of
        // rows 0 to 3.
        let mut s = screen(20, 6);
        let (mut st, mut sink) = (WriterState::new(), covered(&[floating(8, 1, 4, 2)]));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.set_cursor(Some(3), Some(2));
        w.clear_screen(8);
        assert_eq!((w.s.cx, w.s.cy), (3, 2), "the cursor stays");
        w.collect_flush(false, "test");
        assert!(!sink.recs.contains(&Rec::ClearScreen));
        assert_eq!(
            clears(&sink),
            [
                (0, 0, 7),
                (13, 0, 7),
                (0, 1, 7),
                (13, 1, 7),
                (0, 2, 7),
                (13, 2, 7),
                (0, 3, 7),
                (13, 3, 7),
                (0, 4, 20),
                (0, 5, 20),
            ]
        );

        // From the cursor to the end of the screen.
        let (mut st, mut sink) = (WriterState::new(), covered(&[floating(8, 1, 4, 2)]));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.set_cursor(Some(3), Some(2));
        w.clear_end_of_screen(8);
        w.collect_flush(false, "test");
        assert_eq!(
            clears(&sink),
            [(3, 2, 4), (13, 2, 7), (0, 3, 7), (13, 3, 7), (0, 4, 20), (0, 5, 20)]
        );

        // From the start of the screen to the cursor: the rows above it,
        // and the row of the cursor up to it (tmux 3.8 clears one column
        // of the row above instead, ENG-152).
        let (mut st, mut sink) = (WriterState::new(), covered(&[floating(8, 1, 4, 2)]));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.set_cursor(Some(15), Some(2));
        w.clear_start_of_screen(8);
        assert_eq!((w.s.cx, w.s.cy), (15, 2));
        w.collect_flush(false, "test");
        assert_eq!(
            clears(&sink),
            [(0, 0, 7), (13, 0, 7), (0, 1, 7), (13, 1, 7), (0, 2, 7), (13, 2, 3)]
        );

        // A pane nothing covers clears with one operation.
        let (mut st, mut sink) = (WriterState::new(), covered(&[]));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.clear_screen(8);
        assert!(sink.recs.contains(&Rec::ClearScreen));
        assert!(clears(&sink).is_empty());
    }

    #[test]
    fn a_copy_from_another_screen_draws_the_cells_that_can_be_seen() {
        // The source has "abcdefghij" on its first row.
        let mut src = screen(20, 2);
        {
            let (mut st, mut sink) = (WriterState::new(), Recorder::default());
            let mut w = ScreenWriter::new(&mut src, &mut st, &mut sink);
            type_text(&mut w, b"abcdefghij");
            w.collect_end();
        }
        let cells = |sink: &Recorder| -> Vec<((u32, u32), Vec<u8>)> {
            sink.recs
                .iter()
                .filter_map(|r| match r {
                    Rec::Cell { at, text, .. } => Some((*at, text.clone())),
                    _ => None,
                })
                .collect()
        };

        // A pane nothing covers draws every copied cell and keeps its
        // cursor.
        let mut s = screen(20, 6);
        let (mut st, mut sink) = (WriterState::new(), covered(&[]));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.set_cursor(Some(2), Some(1));
        w.fast_copy(&src, 0, 0, 10, 1);
        assert_eq!((w.s.cx, w.s.cy), (2, 1));
        let got = cells(&sink);
        assert_eq!(got.len(), 10);
        assert_eq!(got[0], ((2, 1), b"a".to_vec()));
        assert_eq!(got[9], ((11, 1), b"j".to_vec()));
        assert_eq!(row(&s, 1), "  abcdefghij");

        // Under a floating pane that covers columns 7 to 12 the row
        // stops at the first cell that cannot be seen, as in tmux 3.8,
        // which also stops copying there.
        let mut s = screen(20, 6);
        let (mut st, mut sink) = (WriterState::new(), covered(&[floating(8, 1, 4, 2)]));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.set_cursor(Some(2), Some(1));
        w.fast_copy(&src, 0, 0, 10, 1);
        let got = cells(&sink);
        assert_eq!(got.len(), 5);
        assert_eq!(got[4], ((6, 1), b"e".to_vec()));
        assert_eq!(row(&s, 1), "  abcdef");
    }

    #[test]
    fn a_wide_character_that_is_partly_covered_is_drawn_as_spaces() {
        // The floating pane with its border covers columns 7 to 12, so
        // a wide character at column 6 shows only its first half.
        let wide = cell("\u{3042}".as_bytes(), 2);
        let mut s = screen(20, 6);
        let (mut st, mut sink) = (WriterState::new(), covered(&[floating(8, 1, 4, 2)]));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.set_cursor(Some(6), Some(1));
        w.cell(&wide);
        assert_eq!(w.s.cx, 8);
        assert_eq!(
            drawn(&sink),
            [&Rec::Cell {
                at: (6, 1),
                text: b" ".to_vec(),
                invalidate: false
            }]
        );
        // The screen keeps the character.
        assert_eq!(row(&s, 1), "      \u{3042}");

        // Where all of it can be seen it is written as it is, and where
        // none of it can be seen nothing is written.
        let (mut st, mut sink) = (WriterState::new(), covered(&[floating(8, 1, 4, 2)]));
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.set_cursor(Some(2), Some(1));
        w.cell(&wide);
        w.set_cursor(Some(8), Some(1));
        w.cell(&wide);
        assert_eq!(
            drawn(&sink),
            [&Rec::Cell {
                at: (2, 1),
                text: "\u{3042}".as_bytes().to_vec(),
                invalidate: false
            }]
        );
    }

    #[test]
    fn a_pane_that_ends_below_its_window_is_redrawn_inside_it() {
        // The pane starts at row 2 of a window of 6 rows, so its last
        // two rows are outside. That makes it obscured: a scroll would
        // reach outside the window, so its rows are drawn again, and
        // only those in the window.
        let mut s = screen(20, 6);
        let mut sink = Recorder {
            pane: true,
            window: Some(WindowGeometry {
                sx: 20,
                sy: 6,
                scrollbars_left: false,
                panes: vec![PaneRect::tiled(0, 0, 2, 20, 6)],
            }),
            ..Recorder::default()
        };
        let mut st = WriterState::new();
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.set_cursor(Some(0), Some(5));
        type_text(&mut w, b"a\nb");
        w.collect_flush(false, "test");
        let recs = drawn(&sink);
        assert!(!recs.iter().any(|r| matches!(r, Rec::ScrollUp { .. })));
        let rows: Vec<u32> = recs
            .iter()
            .filter_map(|r| match r {
                Rec::RedrawLine { at, n: 20 } => Some(at.1),
                _ => None,
            })
            .collect();
        assert_eq!(rows, [0, 1, 2, 3]);

        // Text on a row below the window is not written and stays
        // collected.
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.set_cursor(Some(0), Some(5));
        type_text(&mut w, b"x");
        w.sink.recs.clear();
        w.collect_flush(false, "test");
        assert!(drawn(&sink).is_empty());
        assert_eq!(s.write_list.as_ref().unwrap()[5].items.len(), 1);
    }

    #[test]
    fn text_is_collected_and_written_in_runs() {
        let mut s = screen(10, 3);
        let (mut st, mut sink) = (WriterState::new(), Recorder::default());
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        type_text(&mut w, b"abc");
        assert!(w.sink.recs.is_empty(), "nothing is written before a flush");
        w.collect_flush(false, "test");
        assert_eq!(
            sink.recs,
            [
                Rec::Sync { sync: false },
                Rec::Cells {
                    at: (0, 0),
                    text: b"abc".to_vec(),
                    wrapped: false
                }
            ]
        );
        assert_eq!(row(&s, 0), "abc");
        assert_eq!((s.cx, s.cy), (3, 0));
    }

    #[test]
    fn text_wraps_into_a_wrapped_run() {
        let mut s = screen(5, 3);
        let (mut st, mut sink) = (WriterState::new(), Recorder::default());
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        type_text(&mut w, b"abcdefg");
        w.collect_flush(false, "test");
        assert_eq!(
            sink.recs[1..],
            [
                Rec::Cells {
                    at: (0, 0),
                    text: b"abcde".to_vec(),
                    wrapped: false
                },
                Rec::Cells {
                    at: (0, 1),
                    text: b"fg".to_vec(),
                    wrapped: true
                }
            ]
        );
        assert!(s.grid.line(0).flags.intersects(GridLineFlag::WRAPPED));
        assert_eq!((row(&s, 0), row(&s, 1)), ("abcde".into(), "fg".into()));
    }

    #[test]
    fn line_feeds_at_the_bottom_are_counted_then_scrolled() {
        let mut s = screen(5, 2);
        let (mut st, mut sink) = (WriterState::new(), Recorder::default());
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        type_text(&mut w, b"1\r\n2\r\n3\r\n4");
        w.collect_flush(false, "test");
        // Two scrolls in one command, then what is left on the screen:
        // each line's text and the rest of the clear that scrolling in
        // the line added.
        assert_eq!(sink.recs[1], Rec::ScrollUp { n: 2 });
        let line = |y, text: &[u8]| {
            [
                Rec::Cells {
                    at: (0, y),
                    text: text.to_vec(),
                    wrapped: false,
                },
                Rec::Clear {
                    at: (1, y),
                    n: 4,
                    bg: 8,
                },
            ]
        };
        assert_eq!(sink.recs[2..4], line(0, b"3"));
        assert_eq!(sink.recs[4..], line(1, b"4"));
        assert_eq!((row(&s, 0), row(&s, 1)), ("3".into(), "4".into()));
    }

    #[test]
    fn wide_and_combined_characters_are_cells() {
        let mut s = screen(10, 2);
        let (mut st, mut sink) = (WriterState::new(), Recorder::default());
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        // U+4E2D is wide, U+0301 combines with the e before it.
        w.collect_add(&cell("\u{4e2d}".as_bytes(), 2));
        w.collect_add(&cell(b"e", 1));
        w.collect_add(&cell("\u{301}".as_bytes(), 0));
        w.collect_end();
        assert_eq!(
            sink.recs,
            [
                Rec::Sync { sync: false },
                Rec::Cell {
                    at: (0, 0),
                    text: "\u{4e2d}".as_bytes().to_vec(),
                    invalidate: false
                },
                Rec::Cells {
                    at: (2, 0),
                    text: b"e".to_vec(),
                    wrapped: false
                },
                Rec::Cell {
                    at: (2, 0),
                    text: "e\u{301}".as_bytes().to_vec(),
                    invalidate: false
                },
            ]
        );
        assert_eq!(row(&s, 0), "\u{4e2d}e\u{301}");
        assert_eq!(s.cx, 3);
    }

    #[test]
    fn a_run_over_wide_characters_clears_their_halves_in_their_colours() {
        let mut s = screen(10, 1);
        let mut st = WriterState::new();
        let mut sink = Recorder::default();
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);

        // Two wide characters with different backgrounds, then "x" over
        // the second half of the first and the first half of the second.
        let mut a = cell("\u{4e2d}".as_bytes(), 2);
        a.bg = Colour::from_raw(4);
        let mut b = cell("\u{6587}".as_bytes(), 2);
        b.bg = Colour::from_raw(2);
        w.cell(&a);
        w.cell(&b);
        w.set_cursor(Some(1), Some(0));
        w.collect_add(&cell(b"x", 1));
        w.collect_add(&cell(b"y", 1));
        w.collect_end();
        w.collect_flush(false, "test");

        // The halves left over are blanks in their old colours.
        let bg = |x| s.grid.view_get_cell(x, 0).bg.raw();
        assert_eq!(row(&s, 0), " xy");
        assert_eq!((bg(0), bg(1), bg(2), bg(3)), (4, 8, 8, 2));
        assert_eq!(
            sink.recs[3..],
            [
                Rec::Clear {
                    at: (0, 0),
                    n: 1,
                    bg: 4
                },
                Rec::Cells {
                    at: (1, 0),
                    text: b"xy".to_vec(),
                    wrapped: false
                },
                Rec::Clear {
                    at: (3, 0),
                    n: 1,
                    bg: 2
                },
            ]
        );
    }

    #[test]
    fn an_unchanged_cell_is_not_drawn() {
        let mut s = screen(10, 2);
        let (mut st, mut sink) = (WriterState::new(), Recorder::default());
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        let x = cell("\u{e9}".as_bytes(), 1);
        w.cell(&x);
        w.cursor_move(Some(0), Some(0), false);
        w.cell(&x);
        let cells = sink
            .recs
            .iter()
            .filter(|r| matches!(r, Rec::Cell { .. }))
            .count();
        // A cell that is not ASCII is extended, which is always drawn.
        assert_eq!(cells, 2);

        let mut s = screen(10, 2);
        let (mut st, mut sink) = (WriterState::new(), Recorder::default());
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        let a = cell(b"a", 1);
        w.cell(&a);
        w.cursor_move(Some(0), Some(0), false);
        w.cell(&a);
        let cells = sink
            .recs
            .iter()
            .filter(|r| matches!(r, Rec::Cell { .. }))
            .count();
        assert_eq!(cells, 1);
    }

    #[test]
    fn clears_cut_collected_runs() {
        let mut s = screen(10, 2);
        let (mut st, mut sink) = (WriterState::new(), Recorder::default());
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        type_text(&mut w, b"abcdefgh");
        w.cursor_move(Some(3), Some(0), false);
        w.clear_end_of_line(8);
        w.cursor_move(Some(1), Some(0), false);
        w.clear_start_of_line(8);
        w.collect_flush(false, "test");
        assert_eq!(
            sink.recs[1..],
            [
                Rec::Clear {
                    at: (0, 0),
                    n: 2,
                    bg: 8
                },
                Rec::Cells {
                    at: (2, 0),
                    text: b"c".to_vec(),
                    wrapped: false
                },
                Rec::Clear {
                    at: (3, 0),
                    n: 7,
                    bg: 8
                },
            ]
        );
        assert_eq!(row(&s, 0), "  c");
    }

    #[test]
    fn erasing_the_screen_flushes_first() {
        let mut s = screen(10, 3);
        let (mut st, mut sink) = (WriterState::new(), Recorder::default());
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        type_text(&mut w, b"ab\r\ncd");
        w.cursor_move(Some(1), Some(0), false);
        w.clear_end_of_screen(8);
        w.clear_screen(8);
        assert_eq!(sink.recs[0], Rec::Sync { sync: true });
        assert_eq!(
            sink.recs[1..],
            [
                Rec::Cells {
                    at: (0, 0),
                    text: b"ab".to_vec(),
                    wrapped: false
                },
                Rec::ClearEndOfScreen { at: (1, 0) },
                Rec::ClearScreen,
            ]
        );
        assert_eq!(row(&s, 0), "");
    }

    #[test]
    fn cursor_moves_stop_at_the_region_and_edges() {
        let mut s = screen(10, 6);
        s.rupper = 1;
        s.rlower = 4;
        let (mut st, mut sink) = (WriterState::new(), Recorder::default());
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        w.cursor_move(Some(3), Some(2), false);
        w.cursor_up(10);
        assert_eq!((w.s.cx, w.s.cy), (3, 1));
        w.cursor_down(10);
        assert_eq!((w.s.cx, w.s.cy), (3, 4));
        w.cursor_right(100);
        assert_eq!(w.s.cx, 9);
        w.cursor_left(100);
        assert_eq!(w.s.cx, 0);
        w.cursor_move(Some(50), Some(50), false);
        assert_eq!((w.s.cx, w.s.cy), (9, 5));
        w.backspace();
        assert_eq!(w.s.cx, 8);
        assert!(sink.recs.is_empty());
        assert_eq!(sink.moves, 7);
    }
}
