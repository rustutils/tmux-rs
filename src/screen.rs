// Copyright (c) 2007 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use std::cell::RefCell;
use std::cmp;
use std::ffi::CString;
use std::rc::Rc;

use tmux_grid::{Grid, GridAttr, GridCell, GridFlags};
use tmux_log::fatalx;

use crate::bitstr::BitStr;
use crate::ffi::function_name;
use crate::hyperlinks::HyperlinksRef;
#[cfg(feature = "sixel")]
use crate::image::Images;
use crate::keys::bindings::ModeKey;
use crate::options::global_option_number;

pub mod redraw;
pub mod write;
pub mod writer;

bitflags::bitflags! {
    /// Grid flags.
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    pub struct ModeFlag : i32 {
        const MODE_CURSOR = 0x1;
        const MODE_INSERT = 0x2;
        const MODE_KCURSOR = 0x4;
        const MODE_KKEYPAD = 0x8;
        const MODE_WRAP = 0x10;
        const MODE_MOUSE_STANDARD = 0x20;
        const MODE_MOUSE_BUTTON = 0x40;
        const MODE_CURSOR_BLINKING = 0x80;
        const MODE_MOUSE_UTF8 = 0x100;
        const MODE_MOUSE_SGR = 0x200;
        const MODE_BRACKETPASTE = 0x400;
        const MODE_FOCUSON = 0x800;
        const MODE_MOUSE_ALL = 0x1000;
        const MODE_ORIGIN = 0x2000;
        const MODE_CRLF = 0x4000;
        const MODE_KEYS_EXTENDED = 0x8000;
        const MODE_CURSOR_VERY_VISIBLE = 0x10000;
        const MODE_CURSOR_BLINKING_SET = 0x20000;
        const MODE_KEYS_EXTENDED_2 = 0x40000;
        /// The program asked to be told when the theme changes between
        /// dark and light (DECSET 2031).
        const MODE_THEME_UPDATES = 0x80000;
        /// Synchronized output (DECSET 2026): the pane's changes are
        /// held back until the mode ends.
        const MODE_SYNC = 0x100000;
    }
}

#[cfg_attr(not(fuzzing), expect(dead_code))]
pub const ALL_MODES: i32 = 0xffffff;
pub const ALL_MOUSE_MODES: ModeFlag = ModeFlag::MODE_MOUSE_STANDARD
    .union(ModeFlag::MODE_MOUSE_BUTTON)
    .union(ModeFlag::MODE_MOUSE_ALL);
pub const MOTION_MOUSE_MODES: ModeFlag = ModeFlag::MODE_MOUSE_BUTTON.union(ModeFlag::MODE_MOUSE_ALL);
pub const CURSOR_MODES: ModeFlag = ModeFlag::MODE_CURSOR
    .union(ModeFlag::MODE_CURSOR_BLINKING)
    .union(ModeFlag::MODE_CURSOR_VERY_VISIBLE);
pub const EXTENDED_KEY_MODES: ModeFlag =
    ModeFlag::MODE_KEYS_EXTENDED.union(ModeFlag::MODE_KEYS_EXTENDED_2);

/// Cursor style.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ScreenCursorStyle {
    Default,
    Block,
    Underline,
    Bar,
}

/// Virtual screen.
pub struct Screen {
    pub title: CString,
    pub path: Option<CString>,
    pub titles: Vec<CString>,

    /// Grid data
    pub grid: Box<Grid>,

    /// cursor x
    pub cx: u32,
    /// cursor y
    pub cy: u32,

    /// cursor style
    pub cstyle: ScreenCursorStyle,
    pub default_cstyle: ScreenCursorStyle,
    /// cursor colour
    pub ccolour: i32,
    /// default cursor colour
    pub default_ccolour: i32,

    /// scroll region top
    pub rupper: u32,
    /// scroll region bottom
    pub rlower: u32,

    pub mode: ModeFlag,
    pub default_mode: ModeFlag,

    pub saved_cx: u32,
    pub saved_cy: u32,
    pub saved_grid: Option<Box<Grid>>,
    pub saved_cell: GridCell,
    pub saved_flags: GridFlags,

    pub tabs: Option<Rc<RefCell<BitStr>>>,
    pub sel: Option<Box<ScreenSel>>,

    #[cfg(feature = "sixel")]
    pub images: Images,

    /// What the writer collected and has not written yet, one line per
    /// row (`screen/writer.rs`).
    pub write_list: Option<Vec<writer::CollectLine>>,

    pub hyperlinks: Option<HyperlinksRef>,

    /// The progress a program reports with OSC 9;4.
    pub progress_bar: ProgressBar,
}

/// What a progress bar shows (OSC 9;4).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum ProgressBarState {
    /// No progress bar.
    #[default]
    Hidden,
    /// Progress.
    Normal,
    /// An error.
    Error,
    /// Busy, without a known amount.
    Indeterminate,
    /// Paused.
    Paused,
}

impl ProgressBarState {
    /// The state of an OSC 9;4 state number, from 0 to 4.
    pub fn from_number(n: u8) -> Option<Self> {
        Some(match n {
            0 => Self::Hidden,
            1 => Self::Normal,
            2 => Self::Error,
            3 => Self::Indeterminate,
            4 => Self::Paused,
            _ => return None,
        })
    }
}

/// A progress bar: its state and the progress in percent.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct ProgressBar {
    pub state: ProgressBarState,
    pub progress: i32,
}

/// Selected area in screen.
#[derive(Clone)]
pub struct ScreenSel {
    pub hidden: i32,
    pub rectangle: i32,
    pub modekeys: ModeKey,

    pub sx: u32,
    pub sy: u32,

    pub ex: u32,
    pub ey: u32,

    /// Columns before this one are never selected: copy mode's line
    /// number gutter.
    pub clipx: u32,

    pub cell: GridCell,
}

/// A screen that holds nothing: no rows, no tab stops, no hyperlinks.
///
/// It is a valid value that drops like any other. It exists so that a
/// struct literal can have a `screen` field before the real screen is
/// known. Assign a [`Screen::new`] over it before the screen is used.
pub fn screen_placeholder() -> Screen {
    Screen::with_grid(Grid::new(0, 0, 0))
}

impl Screen {
    /// A screen over `grid` with every other field empty or zero.
    fn with_grid(grid: Grid) -> Screen {
        Screen {
            title: CString::default(),
            path: None,
            titles: Vec::new(),
            grid: Box::new(grid),
            cx: 0,
            cy: 0,
            cstyle: ScreenCursorStyle::Default,
            default_cstyle: ScreenCursorStyle::Default,
            ccolour: 0,
            default_ccolour: 0,
            rupper: 0,
            rlower: 0,
            mode: ModeFlag::empty(),
            default_mode: ModeFlag::empty(),
            saved_cx: 0,
            saved_cy: 0,
            saved_grid: None,
            // SAFETY: GridCell is integers, bitflags and byte arrays, all zero
            // is a valid value.
            saved_cell: GridCell::ZERO,
            saved_flags: GridFlags::empty(),
            tabs: None,
            sel: None,
            #[cfg(feature = "sixel")]
            images: Vec::new(),
            write_list: None,
            hyperlinks: None,
            progress_bar: ProgressBar::default(),
        }
    }

    /// A new screen of `sx` columns and `sy` rows that keeps up to
    /// `hlimit` lines of history (`screen_init`). It is empty, with the
    /// cursor at the top left, default tab stops and its own set of
    /// hyperlinks. Dropping it frees everything it holds.
    pub fn new(sx: u32, sy: u32, hlimit: u32) -> Screen {
        let mut s = Screen::with_grid(Grid::new(sx, sy, hlimit));
        s.ccolour = -1;
        s.default_ccolour = -1;
        s.mode = ModeFlag::MODE_CURSOR;
        s.reinit();
        s
    }

    /// Puts the screen back to how a new one is (`screen_reinit`): the
    /// cursor at the top left, the whole screen as scroll region, the
    /// default modes (`MODE_CRLF` is kept), the normal grid if the
    /// alternate one was on, default tab stops, the visible lines
    /// cleared, and no progress bar, selection, title stack, images or
    /// hyperlinks. The history stays.
    pub fn reinit(&mut self) {
        self.cx = 0;
        self.cy = 0;

        self.rupper = 0;
        // A screen may have no rows (the status screen while the status
        // line is off). C's unsigned value wraps then.
        self.rlower = self.grid.sy.wrapping_sub(1);

        self.mode =
            ModeFlag::MODE_CURSOR | ModeFlag::MODE_WRAP | (self.mode & ModeFlag::MODE_CRLF);

        if global_option_number("extended-keys") == 2 {
            self.mode = (self.mode & !EXTENDED_KEY_MODES) | ModeFlag::MODE_KEYS_EXTENDED;
        }

        if self.saved_grid.is_some() {
            self.alternate_off(None, false);
        }
        self.saved_cx = u32::MAX;
        self.saved_cy = u32::MAX;

        self.reset_tabs();

        self.grid.clear_lines(self.grid.hsize, self.grid.sy, 8);

        self.set_progress_bar(ProgressBarState::Hidden, 0);

        self.clear_selection();
        self.titles.clear();

        self.free_images();

        self.reset_hyperlinks();
    }

    /// Empties the screen's set of hyperlinks, or gives it a new set
    /// when it has none.
    pub fn reset_hyperlinks(&mut self) {
        match &self.hyperlinks {
            Some(hl) => hl.reset(),
            None => self.hyperlinks = Some(HyperlinksRef::new()),
        }
    }

    /// Frees the screen's sixel images. Does nothing in a build without
    /// the sixel feature.
    fn free_images(&mut self) {
        #[cfg(feature = "sixel")]
        crate::image::image_free_all(self);
    }
}

impl Drop for Screen {
    /// Takes the images out of the global image list. Every field drops
    /// by itself.
    fn drop(&mut self) {
        self.free_images();
    }
}

impl Screen {
    /// The screen's width.
    pub fn size_x(&self) -> u32 {
        self.grid.sx
    }

    /// The screen's height.
    pub fn size_y(&self) -> u32 {
        self.grid.sy
    }

    /// The screen's set of hyperlinks, None for a screen that holds
    /// nothing (`screen_placeholder`).
    pub fn hyperlinks(&self) -> Option<&HyperlinksRef> {
        self.hyperlinks.as_ref()
    }

    /// Sets a tab stop every eight columns, as a new screen has them.
    pub fn reset_tabs(&mut self) {
        let sx = self.grid.sx;
        let mut tabs = BitStr::new(sx);
        for i in (8..sx).step_by(8) {
            tabs.bit_set(i);
        }
        self.tabs = Some(Rc::new(RefCell::new(tabs)));
    }
}

impl Screen {
    /// Sets the progress bar's state, and its progress unless `p` is
    /// negative or the state is indeterminate.
    pub fn set_progress_bar(&mut self, state: ProgressBarState, p: i32) {
        self.progress_bar.state = state;
        if p >= 0 && state != ProgressBarState::Indeterminate {
            self.progress_bar.progress = p;
        }
    }

    /// Sets the cursor style from a DECSCUSR parameter (0 to 6), with
    /// the blinking mode that belongs to it. Other values do nothing.
    pub fn set_cursor_style(&mut self, style: u32) {
        cursor_style(style, &mut self.cstyle, &mut self.mode);
    }

    /// Sets the title, cleaned as a name is (`clean_name`). Returns
    /// false, leaving it as it is, when `title` is not printable UTF-8.
    /// `untrusted` is for a title from a program in a pane, which must
    /// not be able to run a command when the title is expanded as a
    /// format.
    pub fn set_title(&mut self, title: &[u8], untrusted: bool) -> bool {
        let Some(title) = crate::clean_name::clean_name(title, untrusted) else {
            return false;
        };
        // Valid titles have no control characters, so no NUL.
        self.title = CString::new(title).unwrap_or_default();
        true
    }

    /// Sets the path, checked and cleaned as [`Screen::set_title`] does.
    pub fn set_path(&mut self, path: &[u8], untrusted: bool) -> bool {
        let Some(path) = crate::clean_name::clean_name(path, untrusted) else {
            return false;
        };
        self.path = Some(CString::new(path).unwrap_or_default());
        true
    }

    /// Pushes the title onto the title stack, which keeps the ten
    /// newest titles.
    pub fn push_title(&mut self) {
        // The front is the top of the stack.
        self.titles.truncate(9);
        self.titles.insert(0, self.title.clone());
    }

    /// Pops the top of the title stack into the title. Nothing happens
    /// when the stack is empty.
    pub fn pop_title(&mut self) {
        if !self.titles.is_empty() {
            self.title = self.titles.remove(0);
        }
    }
}

/// The cursor style and blinking mode of a DECSCUSR parameter.
pub fn cursor_style(style: u32, cstyle: &mut ScreenCursorStyle, mode: &mut ModeFlag) {
    match style {
        0 => *cstyle = ScreenCursorStyle::Default,
        1 => {
            *cstyle = ScreenCursorStyle::Block;
            *mode |= ModeFlag::MODE_CURSOR_BLINKING;
        }
        2 => {
            *cstyle = ScreenCursorStyle::Block;
            *mode &= !ModeFlag::MODE_CURSOR_BLINKING;
        }
        3 => {
            *cstyle = ScreenCursorStyle::Underline;
            *mode |= ModeFlag::MODE_CURSOR_BLINKING;
        }
        4 => {
            *cstyle = ScreenCursorStyle::Underline;
            *mode &= !ModeFlag::MODE_CURSOR_BLINKING;
        }
        5 => {
            *cstyle = ScreenCursorStyle::Bar;
            *mode |= ModeFlag::MODE_CURSOR_BLINKING;
        }
        6 => {
            *cstyle = ScreenCursorStyle::Bar;
            *mode &= !ModeFlag::MODE_CURSOR_BLINKING;
        }
        _ => (),
    }
}

impl Screen {
    /// Resizes the screen to `sx` by `sy` (at least one by one). With
    /// `reflow`, wrapped lines are joined and split again when the width
    /// changes. `eat_empty` lets a screen that loses rows give up the
    /// empty ones below the cursor before lines go to the history.
    /// `cursor` keeps the cursor on its text through a reflow, without
    /// it the cursor ends at the start of the first visible line. The
    /// images are freed (`screen_resize_cursor`).
    pub fn resize_cursor(&mut self, sx: u32, sy: u32, mut reflow: bool, eat_empty: bool, cursor: bool) {
        let mut cx = self.cx;
        let mut cy = self.grid.hsize + self.cy;

        let had_write_list = self.write_list.is_some();
        if had_write_list {
            self.write_list = None;
        }

        log_debug!(
            "{}: new size {}{}, now {}x{} (cursor {},{} = {},{})",
            function_name!(),
            sx,
            sy,
            self.grid.sx,
            self.grid.sy,
            self.cx,
            self.cy,
            cx,
            cy,
        );

        let sx = if sx < 1 { 1 } else { sx };
        let sy = if sy < 1 { 1 } else { sy };

        if sx != self.grid.sx {
            self.grid.sx = sx;
            self.reset_tabs();
        } else {
            reflow = false;
        }

        if sy != self.grid.sy {
            self.resize_y(sy, eat_empty, &mut cy);
        }

        self.free_images();

        if reflow {
            self.reflow(sx, &mut cx, &mut cy, cursor);
        }

        if cy >= self.grid.hsize {
            self.cx = cx;
            self.cy = cy - self.grid.hsize;
        } else {
            self.cx = 0;
            self.cy = 0;
        }

        log_debug!(
            "{}: cursor finished at {},{} = {},{}",
            function_name!(),
            self.cx,
            self.cy,
            cx,
            cy,
        );

        if had_write_list {
            self.write_list = Some(writer::make_collect_list(self.grid.sy));
        }
    }

    /// Resizes the screen to `sx` by `sy`, eating empty rows and keeping
    /// the cursor on its text (`screen_resize`).
    pub fn resize(&mut self, sx: u32, sy: u32, reflow: bool) {
        self.resize_cursor(sx, sy, reflow, true, true);
    }

    /// Changes the number of rows to `sy`, which must not be zero. `cy`
    /// is the cursor's absolute line and moves up when lines are deleted
    /// from the top.
    fn resize_y(&mut self, sy: u32, eat_empty: bool, cy: &mut u32) {
        if sy == 0 {
            fatalx("zero size");
        }
        let cursor_y = self.cy;
        let gd = &mut *self.grid;
        let oldy = gd.sy;

        // When resizing:
        //
        // If the height is decreasing, delete lines from the bottom until
        // hitting the cursor, then push lines from the top into the history.
        //
        // When increasing, pull as many lines as possible from scrolled
        // history (not explicitly cleared from view) to the top, then fill the
        // remaining with blanks at the bottom.

        // Size decreasing
        if sy < oldy {
            let mut needed = oldy - sy;

            // Delete as many lines as possible from the bottom
            if eat_empty {
                let mut available = oldy - 1 - cursor_y;
                if available > 0 {
                    if available > needed {
                        available = needed;
                    }
                    gd.view_delete_lines(oldy - available, available, 8);
                }
                needed -= available;
            }

            // Now just increase the history size, if possible, to take
            // over the lines which are left. If history is off, delete
            // lines from the top.
            let mut available = cursor_y;
            if gd.flags.contains(GridFlags::HISTORY) {
                gd.hscrolled += needed;
                gd.hsize += needed;
            } else if needed > 0 && available > 0 {
                if available > needed {
                    available = needed;
                }
                gd.view_delete_lines(0, available, 8);
                *cy -= available;
            }
        }

        // Resize line array
        gd.adjust_lines(gd.hsize + sy);

        // Size increasing
        if sy > oldy {
            let mut needed = sy - oldy;

            // Try to pull as much as possible out of scrolled history, if
            // it is enabled.
            let mut available = gd.hscrolled;
            if gd.flags.contains(GridFlags::HISTORY) && available > 0 {
                if available > needed {
                    available = needed;
                }
                gd.hscrolled -= available;
                gd.hsize -= available;
            } else {
                available = 0;
            }
            needed -= available;

            // Then fill the rest in with blanks
            for i in (gd.hsize + sy - needed)..(gd.hsize + sy) {
                gd.empty_line(i, 8);
            }
        }

        // Set the new size, and reset the scroll region
        gd.sy = sy;
        self.rupper = 0;
        self.rlower = sy - 1;
    }

    /// Sets the selection from `sx`, `sy` to `ex`, `ey`, shown and drawn
    /// in the style of `gc` (`screen_set_selection`). `rectangle` is not
    /// zero for a rectangle, columns before `clipx` are never selected,
    /// and `modekeys` decides whether the cell at the end belongs to it.
    #[expect(clippy::too_many_arguments, reason = "screen_set_selection's arguments")]
    pub fn set_selection(
        &mut self,
        sx: u32,
        sy: u32,
        ex: u32,
        ey: u32,
        rectangle: u32,
        clipx: u32,
        modekeys: ModeKey,
        gc: &GridCell,
    ) {
        self.sel = Some(Box::new(ScreenSel {
            hidden: 0,
            rectangle: rectangle as i32,
            modekeys,
            sx,
            sy,
            ex,
            ey,
            clipx,
            cell: *gc,
        }));
    }

    /// Removes the selection.
    pub fn clear_selection(&mut self) {
        self.sel = None;
    }

    /// Hides the selection, which stays set but is not drawn.
    pub fn hide_selection(&mut self) {
        if let Some(sel) = self.sel.as_mut() {
            sel.hidden = 1;
        }
    }
}

/// Whether the cell at `px`, `py` is in the screen's selection (not when
/// the selection is hidden).
pub fn screen_selected(s: &Screen, px: u32, py: u32) -> bool {
    screen_check_selection(s, px, py) != 0
}

/// `screen_check_selection`: 1 when the cell is selected.
#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
fn screen_check_selection(s: &Screen, px: u32, py: u32) -> i32 {
    {
        let sel = match s.sel.as_ref() {
            Some(sel) if sel.hidden == 0 => sel,
            _ => return 0,
        };
        if px < sel.clipx {
            return 0;
        }
        let xx: u32;

        if sel.rectangle != 0 {
            match sel.sy.cmp(&sel.ey) {
                cmp::Ordering::Less => {
                    // start line < end line -- downward selection.
                    if py < sel.sy || py > sel.ey {
                        return 0;
                    }
                }
                cmp::Ordering::Greater => {
                    // start line > end line -- upward selection.
                    if py > sel.sy || py < sel.ey {
                        return 0;
                    }
                }
                cmp::Ordering::Equal => {
                    // starting line == ending line.
                    if py != sel.sy {
                        return 0;
                    }
                }
            }

            // Need to include the selection start row, but not the cursor
            // row, which means the selection changes depending on which
            // one is on the left.
            if sel.ex < sel.sx {
                // Cursor (ex) is on the left.
                if px < sel.ex {
                    return 0;
                }

                if px > sel.sx {
                    return 0;
                }
            } else {
                // Selection start (sx) is on the left.
                if px < sel.sx {
                    return 0;
                }

                if px > sel.ex {
                    return 0;
                }
            }
        } else {

            // Like emacs, keep the top-left-most character, and drop the
            // bottom-right-most, regardless of copy direction.
            match sel.sy.cmp(&(sel.ey)) {
                cmp::Ordering::Less => {
                    // starting line < ending line -- downward selection.
                    if py < sel.sy || py > sel.ey {
                        return 0;
                    }

                    if py == sel.sy && px < sel.sx {
                        return 0;
                    }

                    if sel.modekeys == ModeKey::Emacs {
                        xx = if sel.ex == 0 { 0 } else { sel.ex - 1 };
                    } else {
                        xx = sel.ex;
                    }
                    if py == sel.ey && px > xx {
                        return 0;
                    }
                }
                cmp::Ordering::Greater => {
                    // starting line > ending line -- upward selection.
                    if py > sel.sy || py < sel.ey {
                        return 0;
                    }

                    if py == sel.ey && px < sel.ex {
                        return 0;
                    }

                    if sel.modekeys == ModeKey::Emacs {
                        // C's unsigned sum wraps: with sx 0 the check below
                        // returns before xx is read.
                        xx = sel.sx.wrapping_sub(1);
                    } else {
                        xx = sel.sx;
                    }
                    if py == sel.sy && (sel.sx == 0 || px > xx) {
                        return 0;
                    }
                }
                cmp::Ordering::Equal => {
                    // starting line == ending line.
                    if py != sel.sy {
                        return 0;
                    }

                    if sel.ex < sel.sx {
                        // cursor (ex) is on the left
                        if sel.modekeys == ModeKey::Emacs {
                            // As above: with sx 0 nothing is past xx, as in C.
                            xx = sel.sx.wrapping_sub(1);
                        } else {
                            xx = sel.sx;
                        }
                        if px > xx || px < sel.ex {
                            return 0;
                        }
                    } else {
                        // selection start (sx) is on the left
                        if sel.modekeys == ModeKey::Emacs {
                            xx = if sel.ex == 0 { 0 } else { sel.ex - 1 };
                        } else {
                            xx = sel.ex;
                        }
                        if px < sel.sx || px > xx {
                            return 0;
                        }
                    }
                }
            }
        }

        1
    }
}

/// Sets `dst` to `src` drawn in the selection's style, when the screen has
/// a visible selection (`screen_select_cell`, 3.8). The text keeps its
/// colours where the style's are default, and its attributes unless the
/// style says noattr, which keeps only the character set.
pub fn screen_selected_cell(s: &Screen, dst: &mut GridCell, src: &GridCell) {
    let sel = match s.sel.as_ref() {
        Some(sel) if sel.hidden == 0 => sel,
        _ => return,
    };

    *dst = sel.cell;
    if dst.fg.is_default() {
        dst.fg = src.fg;
    }
    if dst.bg.is_default() {
        dst.bg = src.bg;
    }
    dst.data = src.data;
    dst.flags = src.flags;

    if dst.attr.intersects(GridAttr::GRID_ATTR_NOATTR) {
        dst.attr |= src.attr & GridAttr::GRID_ATTR_CHARSET;
    } else {
        dst.attr |= src.attr;
    }
}

impl Screen {
    /// Reflows wrapped lines to the width `new_x`. `cx` and `cy` are the
    /// cursor's column and absolute line: with `cursor` they follow the
    /// text, without it they become the start of the first visible line.
    fn reflow(&mut self, new_x: u32, cx: &mut u32, cy: &mut u32, cursor: bool) {
        let mut wx: u32 = 0;
        let mut wy: u32 = 0;

        if cursor {
            (wx, wy) = self.grid.wrap_position(*cx, *cy);
            log_debug!(
                "{}: cursor {},{} is {},{}",
                "screen_reflow",
                *cx,
                *cy,
                wx,
                wy,
            );
        }

        self.grid.reflow(new_x);

        if cursor {
            (*cx, *cy) = self.grid.unwrap_position(wx, wy);
            log_debug!("{}: new cursor is {},{}", "screen_reflow", *cx, *cy);
        } else {
            *cx = 0;
            *cy = self.grid.hsize;
        }
    }

    /// Enters the alternate screen (`screen_alternate_on`): a copy of
    /// the visible lines is saved with the cell `gc`, and with `cursor`
    /// the cursor position, then the screen is cleared and its history
    /// is turned off. Returns false, changing nothing, when the
    /// alternate screen is already on.
    pub fn alternate_on(&mut self, gc: &GridCell, cursor: bool) -> bool {
        if self.saved_grid.is_some() {
            return false;
        }
        let sx = self.grid.sx;
        let sy = self.grid.sy;

        let mut saved = Box::new(Grid::new(sx, sy, 0));
        saved.duplicate_lines(0, &self.grid, self.grid.hsize, sy);
        self.saved_grid = Some(saved);
        if cursor {
            self.saved_cx = self.cx;
            self.saved_cy = self.cy;
        }
        self.saved_cell = *gc;

        self.grid.view_clear(0, 0, sx, sy, 8);

        self.saved_flags = self.grid.flags;
        self.grid.flags.remove(GridFlags::HISTORY);
        true
    }

    /// Leaves the alternate screen and puts the saved lines back
    /// (`screen_alternate_off`). With `cursor` the saved cursor position
    /// is restored and `gc`, when given, gets the saved cell. This
    /// happens also when the alternate screen is not on. Returns whether
    /// the screen was the alternate one.
    pub fn alternate_off(&mut self, gc: Option<&mut GridCell>, cursor: bool) -> bool {
        let sx = self.grid.sx;
        let sy = self.grid.sy;

        // If the current size is different, temporarily resize to the old size
        // before copying back.
        if let Some((saved_sx, saved_sy)) = self.saved_grid.as_ref().map(|sg| (sg.sx, sg.sy)) {
            self.resize(saved_sx, saved_sy, false);
        }

        // Restore the cursor position and cell. This happens even if not
        // currently in the alternate screen.
        if cursor && self.saved_cx != u32::MAX && self.saved_cy != u32::MAX {
            self.cx = self.saved_cx;
            self.cy = self.saved_cy;
            if let Some(gc) = gc {
                *gc = self.saved_cell;
            }
        }

        // If not in the alternate screen, do nothing more.
        let Some(saved) = self.saved_grid.take() else {
            self.clamp_cursor();
            return false;
        };

        // Restore the saved Grid.
        let saved_sy = saved.sy;
        let hsize = self.grid.hsize;
        self.grid.duplicate_lines(hsize, &saved, 0, saved_sy);

        // Turn history back on (so resize can use it) and then resize back to
        // the current size.
        if self.saved_flags.contains(GridFlags::HISTORY) {
            self.grid.flags.insert(GridFlags::HISTORY);
        }
        self.resize(sx, sy, true);

        drop(saved);

        self.clamp_cursor();
        true
    }

    /// Moves a cursor that is outside the screen to its last column or
    /// row.
    fn clamp_cursor(&mut self) {
        if self.cx > self.grid.sx - 1 {
            self.cx = self.grid.sx - 1;
        }
        if self.cy > self.grid.sy - 1 {
            self.cy = self.grid.sy - 1;
        }
    }
}

/// Screen mode flags as a comma separated list, for logs.
pub fn screen_mode_to_string(mode: ModeFlag) -> String {
    if mode == ModeFlag::empty() {
        return "NONE".to_string();
    }
    if mode.is_all() {
        return "ALL".to_string();
    }
    [
        (ModeFlag::MODE_CURSOR, "CURSOR"),
        (ModeFlag::MODE_INSERT, "INSERT"),
        (ModeFlag::MODE_KCURSOR, "KCURSOR"),
        (ModeFlag::MODE_KKEYPAD, "KKEYPAD"),
        (ModeFlag::MODE_WRAP, "WRAP"),
        (ModeFlag::MODE_MOUSE_STANDARD, "MOUSE_STANDARD"),
        (ModeFlag::MODE_MOUSE_BUTTON, "MOUSE_BUTTON"),
        (ModeFlag::MODE_CURSOR_BLINKING, "CURSOR_BLINKING"),
        (ModeFlag::MODE_CURSOR_VERY_VISIBLE, "CURSOR_VERY_VISIBLE"),
        (ModeFlag::MODE_MOUSE_UTF8, "MOUSE_UTF8"),
        (ModeFlag::MODE_MOUSE_SGR, "MOUSE_SGR"),
        (ModeFlag::MODE_BRACKETPASTE, "BRACKETPASTE"),
        (ModeFlag::MODE_FOCUSON, "FOCUSON"),
        (ModeFlag::MODE_MOUSE_ALL, "MOUSE_ALL"),
        (ModeFlag::MODE_ORIGIN, "ORIGIN"),
        (ModeFlag::MODE_CRLF, "CRLF"),
        (ModeFlag::MODE_KEYS_EXTENDED, "KEYS_EXTENDED"),
        (ModeFlag::MODE_KEYS_EXTENDED_2, "KEYS_EXTENDED_2"),
        (ModeFlag::MODE_THEME_UPDATES, "THEME_UPDATES"),
        (ModeFlag::MODE_SYNC, "SYNC"),
    ]
    .into_iter()
    .filter(|(flag, _)| mode.intersects(*flag))
    .map(|(_, name)| name)
    .collect::<Vec<_>>()
    .join(",")
}

#[cfg(test)]
pub(crate) mod tests {
    use std::ptr::null_mut;

    use tmux_grid::GRID_DEFAULT_CELL;
    use tmux_utf8::Utf8Data;

    use super::*;
    use crate::options::store::{
        OPTIONS_TABLE_SERVER, OPTIONS_TABLE_SESSION, OPTIONS_TABLE_WINDOW,
    };
    use crate::options::table::OPTIONS_TABLE;

    /// Creates the global options with their defaults, for tests that
    /// read options.
    pub(crate) unsafe fn init_globals() {
        use std::sync::Once;
        static INIT: Once = Once::new();
        INIT.call_once(|| unsafe {
            use crate::options::options_create;
            use crate::tmux::{GLOBAL_OPTIONS, GLOBAL_S_OPTIONS, GLOBAL_W_OPTIONS};
            GLOBAL_OPTIONS = options_create(null_mut());
            GLOBAL_S_OPTIONS = options_create(null_mut());
            GLOBAL_W_OPTIONS = options_create(null_mut());
            for oe in &OPTIONS_TABLE {
                if oe.scope & OPTIONS_TABLE_SERVER != 0 {
                    (*GLOBAL_OPTIONS).set_default(oe);
                }
                if oe.scope & OPTIONS_TABLE_SESSION != 0 {
                    (*GLOBAL_S_OPTIONS).set_default(oe);
                }
                if oe.scope & OPTIONS_TABLE_WINDOW != 0 {
                    (*GLOBAL_W_OPTIONS).set_default(oe);
                }
            }
        });
    }

    // ---------------------------------------------------------------
    // Lifecycle
    // ---------------------------------------------------------------

    #[test]
    fn screen_init_sets_dimensions() {
        let s = Screen::new(80, 24, 0);
        assert_eq!(s.grid.sx, 80);
        assert_eq!(s.grid.sy, 24);
        assert_eq!(s.cx, 0);
        assert_eq!(s.cy, 0);
    }

    #[test]
    fn screen_init_sets_scroll_region() {
        let s = Screen::new(80, 24, 0);
        assert_eq!(s.rupper, 0);
        assert_eq!(s.rlower, 23);
    }

    #[test]
    fn screen_init_sets_cursor_mode() {
        let s = Screen::new(80, 24, 0);
        assert!(s.mode.contains(ModeFlag::MODE_CURSOR));
    }

    #[test]
    fn screen_init_creates_grid() {
        let s = Screen::new(40, 10, 0);
        assert_eq!(s.grid.sx, 40);
        assert_eq!(s.grid.sy, 10);
    }

    #[test]
    fn a_screen_drops() {
        let mut s = Screen::new(80, 24, 100);
        assert!(s.alternate_on(&GRID_DEFAULT_CELL, true));
        s.push_title();
        drop(s);
        // A placeholder holds nothing and drops too.
        drop(screen_placeholder());
    }

    // ---------------------------------------------------------------
    // Tab stops
    // ---------------------------------------------------------------

    #[test]
    fn screen_reset_tabs_sets_every_eighth() {
        let s = Screen::new(80, 24, 0);
        let tabs = s.tabs.as_ref().unwrap().borrow();
        // Tab stops at 8, 16, 24, ..., 72. Not at 0.
        assert!(!tabs.bit_test(0));
        assert!(tabs.bit_test(8));
        assert!(tabs.bit_test(16));
        assert!(tabs.bit_test(24));
        assert!(tabs.bit_test(72));
        assert!(!tabs.bit_test(79));
        drop(tabs);
    }

    #[test]
    fn screen_reset_tabs_small_screen() {
        let s = Screen::new(5, 5, 0);
        // Screen too narrow for any tab stop.
        let tabs = s.tabs.as_ref().unwrap().borrow();
        assert!(!tabs.bit_test(0));
        // No tab stops possible in a 5-column screen.
        drop(tabs);
    }

    // ---------------------------------------------------------------
    // Title management
    // ---------------------------------------------------------------

    #[test]
    fn screen_set_title_stores_title() {
        let mut s = Screen::new(80, 24, 0);
        assert!(s.set_title(b"hello", false));
        let title = &s.title;
        assert_eq!(title.to_str().unwrap(), "hello");
    }

    #[test]
    fn screen_set_title_replaces_previous() {
        let mut s = Screen::new(80, 24, 0);
        assert!(s.set_title(b"first", false));
        assert!(s.set_title(b"second", false));
        let title = &s.title;
        assert_eq!(title.to_str().unwrap(), "second");
    }

    #[test]
    fn screen_push_pop_title_stack() {
        let mut s = Screen::new(80, 24, 0);

        assert!(s.set_title(b"base", false));
        s.push_title();
        assert!(s.set_title(b"overlay", false));

        // Current title is "overlay".
        let title = &s.title;
        assert_eq!(title.to_str().unwrap(), "overlay");

        // Pop restores "base".
        s.pop_title();
        let title = &s.title;
        assert_eq!(title.to_str().unwrap(), "base");

    }

    #[test]
    fn screen_pop_title_on_empty_stack_does_nothing() {
        let mut s = Screen::new(80, 24, 0);
        assert!(s.set_title(b"keep", false));
        s.pop_title(); // No stack, so this should be a no-op.
        let title = &s.title;
        assert_eq!(title.to_str().unwrap(), "keep");
    }

    #[test]
    fn screen_push_multiple_pop_in_order() {
        let mut s = Screen::new(80, 24, 0);

        assert!(s.set_title(b"A", false));
        s.push_title();
        assert!(s.set_title(b"B", false));
        s.push_title();
        assert!(s.set_title(b"C", false));

        // Pop C → B
        s.pop_title();
        let title = &s.title;
        assert_eq!(title.to_str().unwrap(), "B");

        // Pop B → A
        s.pop_title();
        let title = &s.title;
        assert_eq!(title.to_str().unwrap(), "A");

    }

    // ---------------------------------------------------------------
    // Cursor style
    // ---------------------------------------------------------------

    #[test]
    fn screen_set_cursor_style_mappings() {
        let mut style = ScreenCursorStyle::Default;
        let mut mode = ModeFlag::empty();

        // Style 0 → DEFAULT
        cursor_style(0, &mut style, &mut mode);
        assert_eq!(style, ScreenCursorStyle::Default);

        // Style 1 → BLOCK with BLINKING
        cursor_style(1, &mut style, &mut mode);
        assert_eq!(style, ScreenCursorStyle::Block);
        assert!(mode.contains(ModeFlag::MODE_CURSOR_BLINKING));

        // Style 2 → BLOCK, no blinking
        cursor_style(2, &mut style, &mut mode);
        assert_eq!(style, ScreenCursorStyle::Block);
        assert!(!mode.contains(ModeFlag::MODE_CURSOR_BLINKING));

        // Style 3 → UNDERLINE with BLINKING
        cursor_style(3, &mut style, &mut mode);
        assert_eq!(style, ScreenCursorStyle::Underline);
        assert!(mode.contains(ModeFlag::MODE_CURSOR_BLINKING));

        // Style 4 → UNDERLINE, no blinking
        cursor_style(4, &mut style, &mut mode);
        assert_eq!(style, ScreenCursorStyle::Underline);
        assert!(!mode.contains(ModeFlag::MODE_CURSOR_BLINKING));

        // Style 5 → BAR with BLINKING
        cursor_style(5, &mut style, &mut mode);
        assert_eq!(style, ScreenCursorStyle::Bar);
        assert!(mode.contains(ModeFlag::MODE_CURSOR_BLINKING));

        // Style 6 → BAR, no blinking
        cursor_style(6, &mut style, &mut mode);
        assert_eq!(style, ScreenCursorStyle::Bar);
        assert!(!mode.contains(ModeFlag::MODE_CURSOR_BLINKING));

        // Style 99 → no change (unknown)
        let prev_style = style;
        cursor_style(99, &mut style, &mut mode);
        assert_eq!(style, prev_style);
    }

    // ---------------------------------------------------------------
    // Selection
    // ---------------------------------------------------------------

    #[test]
    fn screen_set_and_check_selection_rectangle() {
        let mut s = Screen::new(80, 24, 0);
        let gc = GRID_DEFAULT_CELL;

        // Set a rectangular selection from (2,1) to (5,3).
        s.set_selection(2, 1, 5, 3, 1, 0, ModeKey::Emacs, &gc);

        // Inside selection.
        assert_ne!(screen_check_selection(&s, 3, 2), 0);
        // On boundary.
        assert_ne!(screen_check_selection(&s, 2, 1), 0);
        assert_ne!(screen_check_selection(&s, 5, 3), 0);
        // Outside: wrong column.
        assert_eq!(screen_check_selection(&s, 1, 2), 0);
        assert_eq!(screen_check_selection(&s, 6, 2), 0);
        // Outside: wrong row.
        assert_eq!(screen_check_selection(&s, 3, 0), 0);
        assert_eq!(screen_check_selection(&s, 3, 4), 0);

    }

    #[test]
    fn screen_clear_selection_removes_it() {
        let mut s = Screen::new(80, 24, 0);
        let gc = GRID_DEFAULT_CELL;

        s.set_selection(0, 0, 10, 10, 1, 0, ModeKey::Emacs, &gc);
        assert_ne!(screen_check_selection(&s, 5, 5), 0);

        s.clear_selection();
        assert_eq!(screen_check_selection(&s, 5, 5), 0);

    }

    #[test]
    fn screen_hide_selection_hides_it() {
        let mut s = Screen::new(80, 24, 0);
        let gc = GRID_DEFAULT_CELL;

        s.set_selection(0, 0, 10, 10, 1, 0, ModeKey::Emacs, &gc);
        assert_ne!(screen_check_selection(&s, 5, 5), 0);

        s.hide_selection();
        assert_eq!(screen_check_selection(&s, 5, 5), 0);

    }

    #[test]
    fn screen_check_selection_linear_downward() {
        let mut s = Screen::new(80, 24, 0);
        let gc = GRID_DEFAULT_CELL;

        // Linear (non-rectangle) selection from (5,2) to (10,4) in vi mode.
        s.set_selection(5, 2, 10, 4, 0, 0, ModeKey::Vi, &gc);

        // Start line, before sx.
        assert_eq!(screen_check_selection(&s, 4, 2), 0);
        // Start line, at sx.
        assert_ne!(screen_check_selection(&s, 5, 2), 0);
        // Middle line: any column should be in selection.
        assert_ne!(screen_check_selection(&s, 0, 3), 0);
        assert_ne!(screen_check_selection(&s, 79, 3), 0);
        // End line, at ex.
        assert_ne!(screen_check_selection(&s, 10, 4), 0);
        // End line, past ex.
        assert_eq!(screen_check_selection(&s, 11, 4), 0);
        // Outside rows.
        assert_eq!(screen_check_selection(&s, 5, 1), 0);
        assert_eq!(screen_check_selection(&s, 5, 5), 0);

    }

    // ---------------------------------------------------------------
    // Resize
    // ---------------------------------------------------------------

    #[test]
    fn screen_resize_changes_dimensions() {
        let mut s = Screen::new(80, 24, 0);

        s.resize(40, 12, false);
        assert_eq!(s.grid.sx, 40);
        assert_eq!(s.grid.sy, 12);

    }

    #[test]
    fn screen_resize_updates_scroll_region() {
        let mut s = Screen::new(80, 24, 0);

        s.resize(80, 10, false);
        assert_eq!(s.rupper, 0);
        assert_eq!(s.rlower, 9);

    }

    #[test]
    fn screen_resize_grow_then_shrink() {
        let mut s = Screen::new(80, 24, 0);

        // Grow.
        s.resize(120, 40, false);
        assert_eq!(s.grid.sx, 120);
        assert_eq!(s.grid.sy, 40);

        // Shrink back.
        s.resize(80, 24, false);
        assert_eq!(s.grid.sx, 80);
        assert_eq!(s.grid.sy, 24);

    }

    #[test]
    fn screen_resize_minimum_1x1() {
        let mut s = Screen::new(80, 24, 0);

        s.resize(0, 0, false);
        // Should clamp to 1x1.
        assert_eq!(s.grid.sx, 1);
        assert_eq!(s.grid.sy, 1);

    }

    // ---------------------------------------------------------------
    // Reinit
    // ---------------------------------------------------------------

    #[test]
    fn screen_reinit_resets_cursor() {
        let mut s = Screen::new(80, 24, 0);
        s.cx = 40;
        s.cy = 12;

        s.reinit();
        assert_eq!(s.cx, 0);
        assert_eq!(s.cy, 0);

    }

    // ---------------------------------------------------------------
    // Placeholder
    // ---------------------------------------------------------------

    #[test]
    fn screen_placeholder_has_safe_defaults() {
        let s = screen_placeholder();
        assert!(s.title.is_empty());
        assert!(s.path.is_none());
        assert_eq!(s.grid.sx, 0); // placeholder Grid is empty
        assert!(s.saved_grid.is_none());
        assert!(s.sel.is_none());
        assert!(s.tabs.is_none());
        assert_eq!(s.cx, 0);
        assert_eq!(s.cy, 0);
    }

    // ---------------------------------------------------------------
    // Options, the alternate screen
    // ---------------------------------------------------------------

    /// A screen made before the options exist has the modes of one made
    /// with the default options: extended-keys is off by default, and a
    /// missing option tree reads as 0.
    #[test]
    fn a_new_screen_is_the_same_with_and_without_options() {
        let before = Screen::new(80, 24, 0);
        // SAFETY: the test runs in its own process under nextest, and
        // the options are created once.
        unsafe { init_globals() };
        let after = Screen::new(80, 24, 0);
        assert_eq!(before.mode.bits(), after.mode.bits());
        assert_eq!(
            before.mode.bits(),
            (ModeFlag::MODE_CURSOR | ModeFlag::MODE_WRAP).bits()
        );
        assert_eq!(before.rlower, after.rlower);
    }

    #[test]
    fn alternate_screen_saves_and_restores() {
        let mut s = Screen::new(10, 4, 100);
        let mut cell = GRID_DEFAULT_CELL;
        cell.data = Utf8Data::single(b'x');
        s.grid.view_set_cell(2, 1, &cell);
        s.cx = 3;
        s.cy = 1;

        assert!(s.alternate_on(&cell, true));
        // Already on: nothing changes.
        assert!(!s.alternate_on(&cell, true));
        assert!(!s.grid.flags.contains(GridFlags::HISTORY));
        assert_ne!(s.grid.view_get_cell(2, 1).data.initialized_slice(), b"x");

        // A resize in between is undone for the copy back.
        s.resize(20, 6, false);
        s.cx = 0;
        s.cy = 0;

        let mut restored = GRID_DEFAULT_CELL;
        assert!(s.alternate_off(Some(&mut restored), true));
        assert!(s.saved_grid.is_none());
        assert!(s.grid.flags.contains(GridFlags::HISTORY));
        assert_eq!((s.grid.sx, s.grid.sy), (20, 6));
        assert_eq!(s.grid.view_get_cell(2, 1).data.initialized_slice(), b"x");
        assert_eq!((s.cx, s.cy), (3, 1));
        assert_eq!(restored.data.initialized_slice(), b"x");

        // Not on: only the cursor is restored.
        assert!(!s.alternate_off(None, true));
    }

    #[test]
    fn reinit_leaves_the_alternate_screen() {
        let mut s = Screen::new(10, 4, 0);
        assert!(s.alternate_on(&GRID_DEFAULT_CELL, false));
        s.reinit();
        assert!(s.saved_grid.is_none());
        assert_eq!((s.saved_cx, s.saved_cy), (u32::MAX, u32::MAX));
    }
}
