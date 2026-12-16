//! The state of copy mode as a safe value.
//!
//! `CopyMode` holds what copy mode and view mode decide with: the screen
//! that is shown, the backing screen with the whole content, the cursor,
//! the scroll offset, the selection, the mark and the fields of the last
//! search and jump. The drawing and the scrolling are in `draw.rs`, the
//! selection in `select.rs`, the motions in `motion.rs`, the search in
//! `search.rs`. None of them sees a pane: they draw through a
//! `WriterSink`, take option values as a `CopyLook` or as arguments and
//! ask a `CopyHost` for the rest (the position line, the time, the
//! search the pane remembers).
//!
//! The adapter in `mod.rs` keeps a `CopyMode` in its data next to what is
//! not converted. It makes a reference to it for one call and never holds
//! one across a call into C-shaped code.

#![forbid(unsafe_code)]

use std::ffi::{CStr, CString};

use super::search::SavedSearch;
use crate::{GridCell, GridFlag, GridFlags, Utf8Data, ModeKey, Screen};
use tmux_format::draw::Drawn;

/// The kind of the last search or jump.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[expect(non_camel_case_types, reason = "the variants keep their C names until ENG-837")]
pub(crate) enum WindowCopy {
    WINDOW_COPY_OFF,
    WINDOW_COPY_SEARCHUP,
    WINDOW_COPY_SEARCHDOWN,
    WINDOW_COPY_JUMPFORWARD,
    WINDOW_COPY_JUMPBACKWARD,
    WINDOW_COPY_JUMPTOFORWARD,
    WINDOW_COPY_JUMPTOBACKWARD,
}

/// Where an end of the selection is, seen from the shown screen.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[expect(non_camel_case_types, reason = "the variants keep their C names until ENG-837")]
pub(crate) enum WindowCopyRelPos {
    WINDOW_COPY_REL_POS_ABOVE,
    WINDOW_COPY_REL_POS_ON_SCREEN,
    WINDOW_COPY_REL_POS_BELOW,
}

/// What a selection is made of.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[expect(non_camel_case_types, reason = "the variants keep their C names until ENG-837")]
pub(crate) enum SelFlag {
    /// select one char at a time
    SEL_CHAR,
    /// select one word at a time
    SEL_WORD,
    /// select one line at a time
    SEL_LINE,
}

/// Which end of the selection follows the cursor.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[expect(non_camel_case_types, reason = "the variants keep their C names until ENG-837")]
pub(crate) enum CursorDrag {
    /// selection is independent of cursor
    CURSORDRAG_NONE,
    /// end is synchronized with cursor
    CURSORDRAG_ENDSEL,
    /// start is synchronized with cursor
    CURSORDRAG_SEL,
}

/// The direction of a line selection.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[expect(non_camel_case_types, reason = "the variants keep their C names until ENG-837")]
pub(crate) enum LineSel {
    LINE_SEL_NONE,
    LINE_SEL_LEFT_RIGHT,
    LINE_SEL_RIGHT_LEFT,
}

/// The option values the drawing and the selection read, filled by the
/// adapter from the window's options before each call.
#[derive(Clone)]
pub(crate) struct CopyLook {
    /// The cell of `copy-mode-position-style`: the position line's base.
    pub(crate) position: GridCell,
    /// The cell of `copy-mode-selection-style`: the selection.
    pub(crate) selection: GridCell,
    /// The cell of `copy-mode-current-line-style`: the cursor's line.
    pub(crate) current_line: GridCell,
    /// Whether `copy-mode-current-line-style` is not "default", so a
    /// move to another line draws both lines again.
    pub(crate) current_line_active: bool,
    /// The `copy-mode-position-format` option, not expanded.
    pub(crate) position_format: Vec<u8>,
    /// The cell of `copy-mode-match-style`: a search match.
    pub(crate) matched: GridCell,
    /// The cell of `copy-mode-current-match-style`: the match the cursor
    /// is in.
    pub(crate) current: GridCell,
    /// The cell of `copy-mode-mark-style`: the line of the mark.
    pub(crate) mark: GridCell,
    /// The cell of `copy-mode-line-number-style`: a line's number.
    pub(crate) line_number: GridCell,
    /// The cell of `copy-mode-current-line-number-style`: the number of
    /// the cursor's line.
    pub(crate) current_line_number: GridCell,
    /// The `mode-keys` option as it is now. `CopyMode::modekeys` is the
    /// value when the mode started.
    pub(crate) keys: ModeKey,
    /// The `copy-mode-line-numbers` option.
    pub(crate) line_numbers: LineNumbers,
    /// The `wrap-search` option: a search goes on from the other end.
    pub(crate) wrap_search: bool,
    /// The `set-clipboard` option is not off: a copy goes to the
    /// clipboard of the terminals too.
    pub(crate) set_clipboard: bool,
}

/// How line numbers are shown (the `copy-mode-line-numbers` option, in
/// its order).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum LineNumbers {
    /// No line numbers.
    Off,
    /// The distance of each line from the bottom of the history.
    Default,
    /// Each line's number from the top of the history, counted from 1.
    Absolute,
    /// The distance of each line from the cursor's.
    Relative,
    /// As relative, with the absolute number on the cursor's line.
    Hybrid,
}

impl LineNumbers {
    /// The mode for the option's number, Off for one out of range.
    pub(crate) fn from_option(n: i64) -> Self {
        match n {
            1 => Self::Default,
            2 => Self::Absolute,
            3 => Self::Relative,
            4 => Self::Hybrid,
            _ => Self::Off,
        }
    }
}

/// What the core asks while it draws and moves.
pub(crate) trait CopyHost {
    /// The position line: `template` (copy-mode-position-format)
    /// expanded with the pane's formats and the mode's own `values`
    /// (`CopyMode::format_values`), laid out over `base` in `width`
    /// columns as `format_draw` does. None when the expansion is empty.
    fn position(
        &self,
        template: &[u8],
        values: Vec<(&'static str, String)>,
        base: &GridCell,
        width: u32,
    ) -> Option<Drawn>;

    /// The time in milliseconds (`get_timer`), for the search's
    /// timeouts.
    fn timer(&self) -> u64;

    /// The search the pane remembers (`wp->searchstr` and
    /// `wp->searchregex`).
    fn saved_search(&self) -> SavedSearch;

    /// Makes `search` the one the pane remembers.
    fn save_search(&self, search: SavedSearch);

    /// Takes away the pane's wait for a redraw, so the clipboard can be
    /// written, and says whether it waited (3.8 clears `PANE_REDRAW`).
    fn take_redraw(&self) -> bool;

    /// Gives the pane back the wait `take_redraw` took.
    fn restore_redraw(&self);

    /// The word-separators option, which `copy_cursor_word` splits
    /// words with.
    fn word_separators(&self) -> CString;

    /// The URI of link `link` of the mode's screen, None when the set
    /// has no such link.
    fn hyperlink_uri(&self, link: u32) -> Option<String>;

    /// Something for the adapter to do once the core is done: what may
    /// run hooks or other code that reads the mode.
    fn effect(&self, effect: CopyEffect);
}

/// What a copy command leaves for the adapter, carried out in order
/// after the core returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CopyEffect {
    /// The clipboard was written: fire pane-set-clipboard.
    ClipboardSet,
    /// Add `data` as a new paste buffer named after `prefix`
    /// (`paste_add`).
    PasteAdd { prefix: Option<Vec<u8>>, data: Vec<u8> },
    /// Set the top paste buffer to its data followed by `data`, or add
    /// `data` as a new buffer when there is none.
    PasteAppend { data: Vec<u8> },
    /// Start `command`, or `copy-command` when it is None or empty, with
    /// `input` written to it. Nothing runs when both are empty.
    Pipe { command: Option<Vec<u8>>, input: Vec<u8> },
}

/// Where recentre-top-bottom puts the cursor's line, in turn.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum Recentre {
    Middle,
    Top,
    Bottom,
}

/// What copy mode and view mode keep for one pane, without what is not
/// converted yet (the adapter's `window_copy_mode_data` holds that).
///
/// Positions on the backing screen are absolute lines: the history comes
/// first, and line `hsize - oy` is the top row of the shown screen.
pub(crate) struct CopyMode {
    /// The screen the mode draws, a window onto `backing`.
    pub(crate) screen: Screen,

    /// The whole content the mode shows, with its history.
    pub(crate) backing: Box<Screen>,

    /// This is view mode.
    pub(crate) viewmode: bool,

    /// View mode has written a line to the backing screen, so the next
    /// one starts on a new line.
    pub(crate) backing_written: bool,

    /// The mode shows another pane than its own (copy-mode -s), which
    /// it never refreshes from.
    pub(crate) other_source: bool,
    /// The refresh timer is on (refresh-on, 3.8).
    pub(crate) refresh_active: bool,
    /// The source grid's `scroll_added`, `scroll_collected` and
    /// `scroll_generation` when the backing screen was last brought up
    /// to date, for the next refresh in place.
    pub(crate) sync_counters: (u32, u32, u32),

    /// Number of lines scrolled up.
    pub(crate) oy: u32,

    /// Column where the selection begins.
    pub(crate) selx: u32,
    /// Line where the selection begins.
    pub(crate) sely: u32,

    /// Column where the selection ends.
    pub(crate) endselx: u32,
    /// Line where the selection ends.
    pub(crate) endsely: u32,

    /// Which end of the selection follows the cursor.
    pub(crate) cursordrag: CursorDrag,

    /// The mode-keys option when the mode started.
    pub(crate) modekeys: ModeKey,
    /// Line selection mode.
    pub(crate) lineflag: LineSel,
    /// In rectangle copy mode.
    pub(crate) rectflag: bool,
    /// Leave the mode on a scroll to the end.
    pub(crate) scroll_exit: bool,
    /// Hide the position marker.
    pub(crate) hide_position: bool,

    /// What a selection is made of: characters, words or lines.
    pub(crate) selflag: SelFlag,

    /// The word separators read when a word was selected, None before.
    pub(crate) separators: Option<CString>,

    /// Drag start position x.
    pub(crate) dx: u32,
    /// Drag start position y.
    pub(crate) dy: u32,

    /// Column the selection's start goes back to.
    pub(crate) selrx: u32,
    /// Line the selection's start goes back to.
    pub(crate) selry: u32,
    /// Column the selection's end goes back to.
    pub(crate) endselrx: u32,
    /// Line the selection's end goes back to.
    pub(crate) endselry: u32,

    /// Cursor column.
    pub(crate) cx: u32,
    /// Cursor row on the visible screen.
    pub(crate) cy: u32,

    /// Position in the last line with content.
    pub(crate) lastcx: u32,
    /// Size of the last line with content.
    pub(crate) lastsx: u32,

    /// Where recentre-top-bottom puts the cursor's line next.
    pub(crate) recentre_state: Recentre,
    /// The absolute line recentre-top-bottom last ran on: on another
    /// line it starts again with the middle.
    pub(crate) recentre_line: u32,

    /// Column of the mark.
    pub(crate) mx: u32,
    /// Line of the mark.
    pub(crate) my: u32,
    /// The mark is shown.
    pub(crate) showmark: bool,

    /// The kind of the last search.
    pub(crate) searchtype: WindowCopy,
    /// Direction of the last search, nonzero is forward.
    pub(crate) searchdirection: i32,
    /// The last search was a regular expression.
    pub(crate) searchregex: bool,
    /// The text searched for.
    pub(crate) searchstr: Option<String>,
    /// One byte per cell of the visible screen: 0, or the number of the
    /// match the cell belongs to. None when no marks are shown.
    pub(crate) searchmark: Option<Vec<u8>>,
    /// Number of matches, or -1 when not known.
    pub(crate) searchcount: i32,
    /// There are more matches than `searchcount`.
    pub(crate) searchmore: bool,
    /// The next search marks everything, not only what is visible.
    pub(crate) searchall: bool,
    /// Cursor column when the search started, or -1.
    pub(crate) searchx: i32,
    /// Cursor row when the search started, or -1.
    pub(crate) searchy: i32,
    /// Scroll offset when the search started, or -1.
    pub(crate) searcho: i32,
    /// The number the next match is marked with.
    pub(crate) searchgen: u8,

    /// The search has timed out.
    pub(crate) timeout: bool,

    /// The kind of the last jump.
    pub(crate) jumptype: WindowCopy,
    /// The character of the last jump, None before the first.
    pub(crate) jumpchar: Option<Utf8Data>,

    /// Whether line numbers are shown: 0 never (view mode), 1 as the
    /// `copy-mode-line-numbers` option says, 2 at least in the default
    /// mode when the option is off.
    pub(crate) line_numbers: u8,
}

/// The search mark of cell `at`, 0 for no match. Panics when no marks are
/// shown. The cursor may stand after the last column, and on the bottom
/// row its cell is then the one after the last mark: that one has no
/// match. 3.8 reads the byte after its array there.
pub(crate) fn window_copy_mark(marks: Option<&[u8]>, at: usize) -> u8 {
    let marks = marks.expect("no search marks");
    debug_assert!(at <= marks.len(), "mark {at} of {}", marks.len());
    marks.get(at).copied().unwrap_or(0)
}

/// A copy of `src` for a mode's backing screen, sized for a mode's
/// screen of `sx` by `sy` (`window_copy_clone_screen`). With `trim` the
/// empty lines at the bottom are left out, but one line below the
/// history always stays (a view of another pane, as copy-mode -s, 3.8). The history is kept through the resize. With `cursor`
/// it returns where `src`'s cursor is in the copy, as a column and an
/// absolute line, wrapped again when the width differs.
pub(crate) fn clone_screen(
    src: &Screen,
    sx: u32,
    sy: u32,
    cursor: bool,
    trim: bool,
) -> (Box<Screen>, Option<(u32, u32)>) {
    let hsize = src.grid.hsize;
    let mut lines = hsize + src.grid.sy;
    if trim {
        while lines > hsize + 1 {
            match src.grid.peek_line(lines - 1) {
                Some(gl) if gl.cellused == 0 => lines -= 1,
                _ => break,
            }
        }
    }
    let mut dst = Box::new(Screen::new(src.grid.sx, lines, src.grid.hlimit));

    // Ensure history is on for the backing grid so lines are not
    // deleted during resizing.
    dst.grid.flags.insert(GridFlags::HISTORY);
    dst.grid.duplicate_lines(0, &src.grid, 0, lines);

    dst.grid.sy = lines - hsize;
    dst.grid.hsize = hsize;
    dst.grid.hscrolled = src.grid.hscrolled;
    if src.cy > dst.grid.sy - 1 {
        dst.cx = 0;
        dst.cy = dst.grid.sy - 1;
    } else {
        dst.cx = src.cx;
        dst.cy = src.cy;
    }

    let mut position = cursor.then(|| (dst.cx, dst.grid.hsize + dst.cy));
    let reflow = position.is_some() && sx != dst.grid.sx;
    let mut wrapped = (0, 0);
    if reflow && let Some((cx, cy)) = position {
        wrapped = dst.grid.wrap_position(cx, cy);
    }
    dst.resize_cursor(sx, sy, true, false, false);
    if reflow {
        position = Some(dst.grid.unwrap_position(wrapped.0, wrapped.1));
    }
    (dst, position)
}

impl CopyMode {
    /// A mode that shows `backing` on `screen`, at the bottom, with the
    /// cursor at the top left, no selection, no mark and no search.
    pub(crate) fn new(screen: Screen, backing: Box<Screen>, modekeys: ModeKey) -> Self {
        Self {
            screen,
            backing,
            viewmode: false,
            backing_written: false,
            other_source: false,
            refresh_active: false,
            sync_counters: (0, 0, 0),
            oy: 0,
            selx: 0,
            sely: 0,
            endselx: 0,
            endsely: 0,
            cursordrag: CursorDrag::CURSORDRAG_NONE,
            modekeys,
            lineflag: LineSel::LINE_SEL_NONE,
            rectflag: false,
            scroll_exit: false,
            hide_position: false,
            selflag: SelFlag::SEL_CHAR,
            separators: None,
            dx: 0,
            dy: 0,
            selrx: 0,
            selry: 0,
            endselrx: 0,
            endselry: 0,
            cx: 0,
            cy: 0,
            lastcx: 0,
            lastsx: 0,
            recentre_state: Recentre::Middle,
            recentre_line: 0,
            mx: 0,
            my: 0,
            showmark: false,
            searchtype: WindowCopy::WINDOW_COPY_OFF,
            searchdirection: 0,
            searchregex: false,
            searchstr: None,
            searchmark: None,
            searchcount: 0,
            searchmore: false,
            searchall: true,
            searchx: -1,
            searchy: -1,
            searcho: -1,
            searchgen: 0,
            timeout: false,
            jumptype: WindowCopy::WINDOW_COPY_OFF,
            jumpchar: None,
            line_numbers: 1,
        }
    }

    /// How line numbers are shown now (`window_copy_line_number_mode`),
    /// with `option` the copy-mode-line-numbers option.
    pub(crate) fn line_number_mode(&self, option: LineNumbers) -> LineNumbers {
        match self.line_numbers {
            0 => LineNumbers::Off,
            2 if option == LineNumbers::Off => LineNumbers::Default,
            _ => option,
        }
    }

    /// Whether positions count lines from the top of the history
    /// (`window_copy_line_number_is_absolute`).
    pub(crate) fn line_number_is_absolute(&self, option: LineNumbers) -> bool {
        matches!(
            self.line_number_mode(option),
            LineNumbers::Absolute | LineNumbers::Relative | LineNumbers::Hybrid
        )
    }

    /// Whether line numbers are shown (`window_copy_line_numbers_active`).
    pub(crate) fn line_numbers_active(&self, option: LineNumbers) -> bool {
        self.line_number_mode(option) != LineNumbers::Off
    }

    /// The width of the line number gutter, the number and a space after
    /// it, 0 when no numbers are shown (`window_copy_line_number_width`).
    /// The number has room for every line of the backing screen and one
    /// more, and at least three digits.
    pub(crate) fn line_number_width(&self, option: LineNumbers) -> u32 {
        if !self.line_numbers_active(option) {
            return 0;
        }
        let mut lines = self.backing.grid.hsize + self.backing.grid.sy + 1;
        let mut digits = 1;
        while lines >= 10 {
            lines /= 10;
            digits += 1;
        }
        digits.max(3) + 1
    }

    /// The column of the shown screen where the mode's column `cx` is
    /// drawn, past a gutter of `width` on a screen of `sx` columns
    /// (`window_copy_cursor_offset`). A column past the room left after
    /// the gutter is the last column.
    pub(crate) fn cursor_offset(width: u32, cx: u32, sx: u32) -> u32 {
        if width == 0 {
            return cx;
        }
        let content = if width >= sx { 1 } else { sx - width };
        if cx >= content {
            return sx.saturating_sub(1);
        }
        width + cx
    }

    /// The mode's column for the column `vx` of the shown screen, the
    /// reverse of `cursor_offset` (`window_copy_cursor_unoffset`): the
    /// gutter is column 0, a column past the room left after it the last
    /// one there is.
    pub(crate) fn cursor_unoffset(width: u32, vx: u32, sx: u32) -> u32 {
        if width == 0 {
            return vx;
        }
        let content = if width >= sx { 1 } else { sx - width };
        if vx < width {
            return 0;
        }
        (vx - width).min(content - 1)
    }

    /// The mode's column for the column `x` of the shown screen, a
    /// click's, with `option` the copy-mode-line-numbers option.
    pub(crate) fn unoffset(&self, option: LineNumbers, x: u32) -> u32 {
        let width = self.line_number_width(option);
        Self::cursor_unoffset(width, x, self.screen.grid.sx)
    }

    /// Where the screen's cursor goes for the mode's cursor: past the
    /// gutter, on the mode's row.
    pub(crate) fn screen_cursor(&self, option: LineNumbers) -> (u32, u32) {
        let width = self.line_number_width(option);
        (Self::cursor_offset(width, self.cx, self.screen.grid.sx), self.cy)
    }

    /// The word at column `x` of row `y` of the screen
    /// (`window_copy_get_word`), split with `separators`. It is read
    /// from the backing screen, not from what the mode draws, which has
    /// the position text and no tabs (3.8).
    pub(crate) fn word_at(&self, x: u32, y: u32, separators: &CStr) -> String {
        let gd = &self.backing.grid;
        gd.word_at(x, gd.hsize + y - self.oy, separators)
    }

    /// The text of row `y` of the screen (`window_copy_get_line`), from
    /// the backing screen.
    pub(crate) fn line_at(&self, y: u32) -> String {
        let gd = &self.backing.grid;
        gd.line_text(gd.hsize + y - self.oy)
    }

    /// The mode's own format values (`window_copy_formats`, without the
    /// four that are worked out only when asked for: `search_match`,
    /// `copy_cursor_word`, `copy_cursor_line` and `copy_cursor_hyperlink`),
    /// with `numbers` the copy-mode-line-numbers option.
    pub(crate) fn format_values(&self, numbers: LineNumbers) -> Vec<(&'static str, String)> {
        let hsize = self.backing.grid.hsize;
        let mut v: Vec<(&'static str, String)> = Vec::with_capacity(24);
        let flag = |b: bool| u8::from(b).to_string();

        let time = self.backing.grid.line(hsize - self.oy).time;
        v.push(("top_line_time", time.max(0).to_string()));
        v.push(("scroll_position", self.oy.to_string()));
        let (position, limit) = if self.line_number_is_absolute(numbers) {
            (hsize - self.oy + 1, hsize + self.backing.grid.sy)
        } else {
            (self.oy, hsize)
        };
        v.push(("copy_position", position.to_string()));
        v.push(("copy_position_limit", limit.to_string()));
        v.push(("copy_line_numbers", flag(self.line_numbers_active(numbers))));
        v.push(("refresh_active", flag(self.refresh_active)));
        v.push(("rectangle_toggle", flag(self.rectflag)));

        v.push(("copy_cursor_x", self.cx.to_string()));
        v.push(("copy_cursor_y", self.cy.to_string()));

        if self.screen.sel.is_some() {
            v.push(("selection_start_x", self.selx.to_string()));
            v.push(("selection_start_y", self.sely.to_string()));
            v.push(("selection_end_x", self.endselx.to_string()));
            v.push(("selection_end_y", self.endsely.to_string()));
            v.push((
                "selection_active",
                flag(self.cursordrag != CursorDrag::CURSORDRAG_NONE),
            ));
            v.push((
                "selection_present",
                flag(self.endselx != self.selx || self.endsely != self.sely),
            ));
        } else {
            v.push(("selection_active", "0".to_string()));
            v.push(("selection_present", "0".to_string()));
        }

        let mode = match self.selflag {
            SelFlag::SEL_CHAR => "char",
            SelFlag::SEL_WORD => "word",
            SelFlag::SEL_LINE => "line",
        };
        v.push(("selection_mode", mode.to_string()));

        v.push(("search_present", flag(self.searchmark.is_some())));
        v.push(("search_timed_out", flag(self.timeout)));
        if self.searchcount != -1 {
            v.push(("search_count", self.searchcount.to_string()));
            v.push(("search_count_partial", flag(self.searchmore)));
        }
        v
    }

    /// Adds to `values` the four values 3.8 works out only when a format
    /// asks for them (`window_copy_formats`' callbacks), each when
    /// `template` names it: `search_match`, `copy_cursor_word`,
    /// `copy_cursor_line` and `copy_cursor_hyperlink`. A value with
    /// nothing to show is empty, as 3.8 makes a callback's NULL. A name
    /// that only a nested format makes up is not seen.
    pub(crate) fn cursor_values<H: CopyHost>(
        &self,
        template: &[u8],
        host: &H,
        values: &mut Vec<(&'static str, String)>,
    ) {
        let named = |name: &str| template.windows(name.len()).any(|w| w == name.as_bytes());
        if named("search_match") {
            values.push(("search_match", self.match_at_cursor().unwrap_or_default()));
        }
        if named("copy_cursor_word") {
            let word = self.word_at(self.cx, self.cy, &host.word_separators());
            values.push(("copy_cursor_word", word));
        }
        if named("copy_cursor_line") {
            values.push(("copy_cursor_line", self.line_at(self.cy)));
        }
        if named("copy_cursor_hyperlink") {
            // 3.8 reads the mode's own screen here, not the backing one.
            let gd = &self.screen.grid;
            let gc = gd.get_cell(self.cx, gd.hsize + self.cy);
            let uri = if gc.flags.intersects(GridFlag::PADDING) || gc.link == 0 {
                None
            } else {
                host.hyperlink_uri(gc.link)
            };
            values.push(("copy_cursor_hyperlink", uri.unwrap_or_default()));
        }
    }

    /// The length of line `py` of the backing screen
    /// (`window_copy_find_length`).
    pub(crate) fn find_length(&self, py: u32) -> u32 {
        self.backing.grid.line_length(py)
    }

    /// The last column the cursor may take on line `py`
    /// (`window_copy_cursor_limit`, 3.8). With vi keys it is the line's
    /// last character, as in vi(1), unless `allow_onemore`. Otherwise it
    /// is the column after the text.
    pub(crate) fn cursor_limit(&self, py: u32, allow_onemore: bool, keys: ModeKey) -> u32 {
        if allow_onemore || keys != ModeKey::MODEKEY_VI {
            return self.find_length(py);
        }
        self.backing.grid.line_limit(py)
    }

    /// Whether the cell at `px`, `py` of the backing screen holds a
    /// character of `set` (`window_copy_in_set`).
    pub(crate) fn in_set(&self, px: u32, py: u32, set: &std::ffi::CStr) -> bool {
        self.backing.grid.in_set(px, py, set) != 0
    }

    /// The absolute line of the backing screen the cursor is on.
    pub(crate) fn cursor_line(&self) -> u32 {
        self.backing.grid.hsize + self.cy - self.oy
    }

    /// The index in the search marks of the cell at `px` on the absolute
    /// line `py`, None for a line that is not shown
    /// (`window_copy_search_mark_at`).
    pub(crate) fn search_mark_at(&self, px: u32, py: u32) -> Option<u32> {
        let gd = &self.backing.grid;

        if py < gd.hsize - self.oy {
            return None;
        }
        if py > gd.hsize - self.oy + gd.sy - 1 {
            return None;
        }
        Some(((py - (gd.hsize - self.oy)) * gd.sx) + px)
    }

    /// The first and last index of the match that the mark at `at`
    /// belongs to (`window_copy_match_start_end`). Panics without marks.
    pub(crate) fn match_start_end(&self, at: u32) -> (u32, u32) {
        let gd = &self.backing.grid;
        let marks = self.searchmark.as_deref();
        let last = (gd.sy * gd.sx) - 1;
        let mark = window_copy_mark(marks, at as usize);

        let mut start = at;
        let mut end = at;
        while start != 0 && window_copy_mark(marks, start as usize) == mark {
            start -= 1;
        }
        if window_copy_mark(marks, start as usize) != mark {
            start += 1;
        }
        while end != last && window_copy_mark(marks, end as usize) == mark {
            end += 1;
        }
        if window_copy_mark(marks, end as usize) != mark {
            end -= 1;
        }
        (start, end)
    }
}

/// Helpers for the unit tests of the core: a `CopyMode` made from lines
/// of text, a look with cells that can be told apart and a host with a
/// fixed time.
#[cfg(test)]
pub(crate) mod testing {
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::Colour;
    use crate::screen_writer::testing::{Recorder, cell};
    use crate::screen_writer::{ScreenWriter, WriterState, make_collect_list};
    use crate::GRID_DEFAULT_CELL;
    use tmux_format::draw::Put;

    /// A host whose pretty time is the number in angle brackets, whose
    /// clock moves on by `tick` milliseconds each time it is read, and
    /// which keeps the pane's search.
    #[derive(Default)]
    pub(crate) struct TestHost {
        /// The time the clock shows next.
        pub(crate) time: Cell<u64>,
        /// How far the clock moves each time it is read.
        pub(crate) tick: u64,
        /// The search the pane remembers.
        pub(crate) saved: RefCell<SavedSearch>,
        /// What the copy commands did, in order: the effects and the
        /// redraw taken and given back.
        pub(crate) done: RefCell<Vec<String>>,
    }

    impl CopyHost for TestHost {
        /// The position as `[position/limit]` after the time of the
        /// top line when it has one (`<time>`), at the right, as the
        /// default format draws it. A template of "-" expands to
        /// nothing.
        fn position(
            &self,
            template: &[u8],
            values: Vec<(&'static str, String)>,
            base: &GridCell,
            width: u32,
        ) -> Option<Drawn> {
            if template == b"-" {
                return None;
            }
            let value = |name: &str| {
                values
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map_or(String::new(), |(_, v)| v.clone())
            };
            let time = value("top_line_time");
            let mut text = String::new();
            if time != "0" {
                text += &format!("<{time}> ");
            }
            text += &format!("[{}/{}]", value("copy_position"), value("copy_position_limit"));
            let cells: Vec<GridCell> = text
                .bytes()
                .take(width as usize)
                .map(|b| {
                    let mut gc = *base;
                    gc.data = Utf8Data::single(b);
                    gc
                })
                .collect();
            Some(Drawn {
                fill: None,
                puts: vec![Put {
                    x: width - cells.len() as u32,
                    cells,
                }],
                ranges: Vec::new(),
            })
        }

        fn timer(&self) -> u64 {
            let t = self.time.get();
            self.time.set(t + self.tick);
            t
        }

        fn saved_search(&self) -> SavedSearch {
            self.saved.borrow().clone()
        }

        fn save_search(&self, search: SavedSearch) {
            *self.saved.borrow_mut() = search;
        }

        fn take_redraw(&self) -> bool {
            self.done.borrow_mut().push("take redraw".to_string());
            true
        }

        fn restore_redraw(&self) {
            self.done.borrow_mut().push("restore redraw".to_string());
        }

        /// Words end at a comma (and at spaces and tabs, always).
        fn word_separators(&self) -> CString {
            CString::new(",").unwrap()
        }

        /// Link n is "uri-n".
        fn hyperlink_uri(&self, link: u32) -> Option<String> {
            Some(format!("uri-{link}"))
        }

        fn effect(&self, effect: CopyEffect) {
            self.done.borrow_mut().push(format!("{effect:?}"));
        }
    }

    /// A mark the search never writes, so marks made again can be told
    /// from old ones.
    const UNMADE: u8 = 0xee;

    /// Gives `m` search marks that are all `UNMADE`, and a search text
    /// if it has none.
    pub(crate) fn unmade_marks(m: &mut CopyMode) {
        m.searchstr.get_or_insert_with(|| "line".to_string());
        let size = m.backing.grid.sx * m.backing.grid.sy;
        m.searchmark = Some(vec![UNMADE; size as usize]);
    }

    /// Whether the search marks of `m` were made since `unmade_marks`.
    pub(crate) fn marks_made(m: &CopyMode) -> bool {
        m.searchmark.as_ref().is_some_and(|v| !v.contains(&UNMADE))
    }

    /// A look whose cells differ in their foreground: 1 for the
    /// position line and the selection, 2 for a match, 3 for the
    /// current match, 4 for the mark, 5 for a line number and 6 for the
    /// cursor's line number, each on background 9. The current line
    /// style is default.
    pub(crate) fn look(keys: ModeKey) -> CopyLook {
        let with = |fg| {
            let mut gc = GRID_DEFAULT_CELL;
            gc.fg = Colour::from_raw(fg);
            gc.bg = Colour::TERMINAL;
            gc.flags |= GridFlag::NOPALETTE;
            gc
        };
        CopyLook {
            position: with(1),
            selection: with(1),
            current_line: {
                let mut gc = GRID_DEFAULT_CELL;
                gc.flags |= GridFlag::NOPALETTE;
                gc
            },
            current_line_active: false,
            position_format: b"default".to_vec(),
            matched: with(2),
            current: with(3),
            mark: with(4),
            line_number: with(5),
            current_line_number: with(6),
            keys,
            line_numbers: LineNumbers::Off,
            wrap_search: true,
            set_clipboard: true,
        }
    }

    /// A mode of `sx` by `sy` over `lines`, one line of the backing
    /// screen each. Lines above the last `sy` are history. The mode
    /// starts at the bottom with the cursor at the top left, and nothing
    /// is drawn yet.
    pub(crate) fn mode(sx: u32, sy: u32, lines: &[&str]) -> CopyMode {
        let mut backing = Box::new(Screen::new(sx, sy, 1000));
        backing.write_list = Some(make_collect_list(sy));
        {
            let mut st = WriterState::new();
            let mut sink = Recorder::default();
            let mut w = ScreenWriter::new(&mut backing, &mut st, &mut sink);
            for (i, line) in lines.iter().enumerate() {
                if i != 0 {
                    w.collect_end();
                    w.carriage_return();
                    w.linefeed(false, 8);
                }
                for &b in line.as_bytes() {
                    w.collect_add(&cell(&[b], 1));
                }
            }
            w.collect_end();
            w.collect_flush(false, "test");
        }
        CopyMode::new(Screen::new(sx, sy, 0), backing, ModeKey::MODEKEY_VI)
    }

    /// Row `y` of the shown screen as text, without trailing spaces.
    pub(crate) fn row(m: &CopyMode, y: u32) -> String {
        let s = &m.screen;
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

    /// Every row of the shown screen as text.
    pub(crate) fn rows(m: &CopyMode) -> Vec<String> {
        (0..m.screen.grid.sy).map(|y| row(m, y)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::{CopyLook, CopyMode, LineNumbers, clone_screen};
    use crate::ModeKey;

    /// The text of the absolute line `y` of `s`.
    fn line(s: &crate::Screen, y: u32) -> String {
        (0..s.grid.sx)
            .map(|x| {
                let gc = s.grid.get_cell(x, y);
                String::from_utf8_lossy(&gc.data.data[..gc.data.size as usize]).into_owned()
            })
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn a_clone_keeps_the_history_and_the_cursor() {
        let lines = ["one", "two", "three", "four", "five"];
        let mut m = mode(10, 3, &lines);
        (m.backing.cx, m.backing.cy) = (2, 1);
        let (copy, position) = clone_screen(&m.backing, 10, 3, true, false);
        assert_eq!((copy.grid.hsize, copy.grid.sy), (2, 3));
        assert_eq!((0..5).map(|y| line(&copy, y)).collect::<Vec<_>>(), lines);
        // The cursor's line is absolute.
        assert_eq!(position, Some((2, 3)));
        assert_eq!(clone_screen(&m.backing, 10, 3, false, false).1, None);
    }

    #[test]
    fn a_clone_for_a_narrower_screen_follows_the_cursor() {
        let mut m = mode(10, 2, &["abcdefghij", "x"]);
        (m.backing.cx, m.backing.cy) = (8, 0);
        let (copy, position) = clone_screen(&m.backing, 5, 2, true, false);
        // "abcdefghij" wraps into two lines, and column 8 is column 3 of
        // the second, absolute line 1. The first went into the history.
        assert_eq!((copy.grid.sx, copy.grid.hsize), (5, 1));
        assert_eq!(position, Some((3, 1)));
    }

    #[test]
    fn a_trimmed_clone_leaves_out_empty_lines_at_the_bottom() {
        let m = mode(10, 4, &["one", "two"]);
        let (copy, _) = clone_screen(&m.backing, 10, 4, false, true);
        assert_eq!(line(&copy, 1), "two");
        assert_eq!(copy.grid.hsize + copy.grid.sy, 4);

        // Of an empty screen one line stays.
        let m = mode(10, 4, &[]);
        let (copy, position) = clone_screen(&m.backing, 10, 4, true, true);
        assert_eq!(position, Some((0, 0)));
        assert_eq!((copy.grid.hsize, copy.grid.sy), (0, 4));
    }

    /// The value of format `name`, None when it is not set.
    fn value(m: &CopyMode, look: &CopyLook, name: &str) -> Option<String> {
        m.format_values(look.line_numbers)
            .into_iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v)
    }

    #[test]
    fn positions_count_from_the_bottom_unless_line_numbers_are_absolute() {
        let mut m = mode(10, 2, &["a", "b", "c", "d", "e"]);
        m.oy = 1;
        let mut look = look(ModeKey::MODEKEY_VI);
        assert_eq!(value(&m, &look, "copy_position").as_deref(), Some("1"));
        assert_eq!(value(&m, &look, "copy_position_limit").as_deref(), Some("3"));
        assert_eq!(value(&m, &look, "copy_line_numbers").as_deref(), Some("0"));

        // Absolute, relative and hybrid count lines from the top.
        for numbers in [LineNumbers::Absolute, LineNumbers::Relative, LineNumbers::Hybrid] {
            look.line_numbers = numbers;
            assert_eq!(value(&m, &look, "copy_position").as_deref(), Some("3"));
            assert_eq!(value(&m, &look, "copy_position_limit").as_deref(), Some("5"));
            assert_eq!(value(&m, &look, "copy_line_numbers").as_deref(), Some("1"));
        }

        // Default counts as the option off does. View mode never shows
        // numbers.
        look.line_numbers = LineNumbers::Default;
        assert_eq!(value(&m, &look, "copy_position").as_deref(), Some("1"));
        m.line_numbers = 0;
        assert_eq!(value(&m, &look, "copy_line_numbers").as_deref(), Some("0"));

        // Numbers turned on by a command show with the option off.
        m.line_numbers = 2;
        look.line_numbers = LineNumbers::Off;
        assert_eq!(m.line_number_mode(look.line_numbers), LineNumbers::Default);
    }

    /// The values `cursor_values` adds for `template`.
    fn cursor_values(m: &CopyMode, template: &str) -> Vec<(&'static str, String)> {
        let mut values = Vec::new();
        m.cursor_values(template.as_bytes(), &TestHost::default(), &mut values);
        values
    }

    #[test]
    fn the_cursor_values_are_added_when_the_template_names_them() {
        let mut m = mode(10, 2, &["ab,cd ef", "x"]);
        (m.cx, m.cy) = (4, 0);
        assert_eq!(cursor_values(&m, "#{copy_cursor_x}"), []);
        assert_eq!(
            cursor_values(&m, "#{copy_cursor_word}:#{copy_cursor_line}"),
            [
                ("copy_cursor_word", "cd".to_string()),
                ("copy_cursor_line", "ab,cd ef".to_string())
            ]
        );
        // No search and no link give empty values, as in 3.8.
        assert_eq!(
            cursor_values(&m, "#{search_match}#{copy_cursor_hyperlink}"),
            [("search_match", String::new()), ("copy_cursor_hyperlink", String::new())]
        );
        // The link is read from the mode's own screen.
        let mut gc = m.screen.grid.get_cell(4, 0);
        gc.link = 3;
        m.screen.grid.set_cell(4, 0, &gc);
        assert_eq!(
            cursor_values(&m, "#{copy_cursor_hyperlink}"),
            [("copy_cursor_hyperlink", "uri-3".to_string())]
        );
    }

    #[test]
    fn the_search_count_is_a_format_only_when_known() {
        let mut m = mode(10, 2, &["a", "b"]);
        let look = look(ModeKey::MODEKEY_VI);
        m.searchcount = -1;
        assert_eq!(value(&m, &look, "search_count"), None);
        m.searchcount = 7;
        m.searchmore = true;
        assert_eq!(value(&m, &look, "search_count").as_deref(), Some("7"));
        assert_eq!(value(&m, &look, "search_count_partial").as_deref(), Some("1"));
        assert_eq!(value(&m, &look, "selection_mode").as_deref(), Some("char"));
        assert_eq!(value(&m, &look, "top_line_time").as_deref(), Some("0"));
    }

    #[test]
    fn a_mode_made_from_lines_has_history_above_the_screen() {
        let m = mode(10, 3, &["one", "two", "three", "four", "five"]);
        assert_eq!(m.backing.grid.hsize, 2);
        assert_eq!(m.find_length(0), 3);
        assert_eq!(m.find_length(2), 5);
        assert_eq!(m.cursor_line(), 2);
        assert!(m.in_set(3, 0, c" "));
        assert!(!m.in_set(0, 0, c" "));
    }

    #[test]
    fn a_search_mark_index_is_only_for_shown_lines() {
        let mut m = mode(10, 3, &["one", "two", "three", "four", "five"]);
        assert_eq!(m.search_mark_at(4, 1), None);
        assert_eq!(m.search_mark_at(4, 2), Some(4));
        assert_eq!(m.search_mark_at(1, 4), Some(21));
        assert_eq!(m.search_mark_at(0, 5), None);
        m.oy = 2;
        assert_eq!(m.search_mark_at(4, 1), Some(14));
        assert_eq!(m.search_mark_at(0, 3), None);
    }

    #[test]
    fn a_match_runs_over_the_cells_with_its_mark() {
        let mut m = mode(10, 3, &["one", "two", "three"]);
        let mut marks = vec![0u8; 30];
        marks[0..3].fill(1);
        marks[3..5].fill(2);
        marks[28..30].fill(3);
        m.searchmark = Some(marks);
        assert_eq!(m.match_start_end(1), (0, 2));
        assert_eq!(m.match_start_end(3), (3, 4));
        assert_eq!(m.match_start_end(29), (28, 29));
        assert_eq!(m.match_start_end(10), (5, 27));
    }
}
