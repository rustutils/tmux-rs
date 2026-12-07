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
use std::time::Duration;

use crate::options_::*;
use tmux_regsub::Regex;
use crate::*;

pub static WINDOW_COPY_MODE: window_mode = window_mode {
    name: "copy-mode",
    flags: window_mode_flags::empty(),
    init: window_copy_init,
    free: window_copy_free,
    resize: window_copy_resize,
    key_table: Some(window_copy_key_table),
    command: Some(window_copy_command),
    formats: Some(window_copy_formats),
    default_format: None,
    update: None,
    style_changed: Some(window_copy_style_changed),
    key: None,
};

/// The screen copy or view mode shows a part of (3.8's `get_screen` of
/// the two modes): the clone of the pane's screen it was started on.
/// None for a mode that is neither.
pub unsafe fn window_copy_get_screen(wme: *mut window_mode_entry) -> Option<*mut screen> {
    unsafe {
        let mode = (*wme).mode;
        if !std::ptr::eq(mode, &WINDOW_COPY_MODE) && !std::ptr::eq(mode, &WINDOW_VIEW_MODE) {
            return None;
        }
        Some(&raw mut *(*(*wme).data.cast::<window_copy_mode_data>()).backing)
    }
}

pub static WINDOW_VIEW_MODE: window_mode = window_mode {
    name: "view-mode",
    flags: window_mode_flags::empty(),
    init: window_copy_view_init,
    free: window_copy_free,
    resize: window_copy_resize,
    key_table: Some(window_copy_key_table),
    command: Some(window_copy_command),
    formats: Some(window_copy_formats),
    default_format: None,
    update: None,
    style_changed: Some(window_copy_style_changed),
    key: None,
};

#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
pub enum window_copy {
    WINDOW_COPY_OFF,
    WINDOW_COPY_SEARCHUP,
    WINDOW_COPY_SEARCHDOWN,
    WINDOW_COPY_JUMPFORWARD,
    WINDOW_COPY_JUMPBACKWARD,
    WINDOW_COPY_JUMPTOFORWARD,
    WINDOW_COPY_JUMPTOBACKWARD,
}

#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
pub enum window_copy_rel_pos {
    WINDOW_COPY_REL_POS_ABOVE,
    WINDOW_COPY_REL_POS_ON_SCREEN,
    WINDOW_COPY_REL_POS_BELOW,
}

#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
pub enum window_copy_cmd_action {
    WINDOW_COPY_CMD_NOTHING,
    WINDOW_COPY_CMD_REDRAW,
    WINDOW_COPY_CMD_CANCEL,
}

#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
pub enum window_copy_cmd_clear {
    WINDOW_COPY_CMD_CLEAR_ALWAYS,
    WINDOW_COPY_CMD_CLEAR_NEVER,
    WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
}

pub struct window_copy_cmd_state {
    wme: *mut window_mode_entry,
    args: *mut args,
    m: *mut mouse_event,

    /// The client the command came from, looked up where it is read.
    c: Option<ClientId>,
    s: Option<SessionId>,
    wl: Option<WinlinkId>,
}

#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
enum selflag {
    /// select one char at a time
    SEL_CHAR,
    /// select one word at a time
    SEL_WORD,
    /// select one line at a time
    SEL_LINE,
}

#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
enum cursordrag {
    /// selection is independent of cursor
    CURSORDRAG_NONE,
    /// end is synchronized with cursor
    CURSORDRAG_ENDSEL,
    /// start is synchronized with cursor
    CURSORDRAG_SEL,
}

#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
enum line_sel {
    LINE_SEL_NONE,
    LINE_SEL_LEFT_RIGHT,
    LINE_SEL_RIGHT_LEFT,
}

const WINDOW_COPY_SEARCH_TIMEOUT: u64 = 10000;
const WINDOW_COPY_SEARCH_ALL_TIMEOUT: u64 = 200;
const WINDOW_COPY_SEARCH_MAX_LINE: u32 = 2000;

/// How often a drag held past the top or bottom of the pane scrolls.
const WINDOW_COPY_DRAG_REPEAT_TIME: Duration = Duration::from_millis(50);

// Copy mode's visible screen (the "screen" field) is filled from one of two
// sources: the original contents of the pane (used when we actually enter via
// the "copy-mode" command, to copy the contents of the current pane), or else
// a series of lines containing the output from an output-writing tmux command
// (such as any of the "show-*" or "list-*" commands).
//
// In either case, the full content of the copy-mode Grid is pointed at by the
// "backing" field, and is copied into "screen" as needed (that is, when
// scrolling occurs). When copy-mode is backed by a pane, backing points
// directly at that pane's screen structure (&wp->base); when backed by a list
// of output-lines from a command, it points at a newly-allocated screen
// structure (which is deallocated when the mode ends).
//
// In this port the backing screen is always the mode's own: a clone of the
// pane's screen, or the screen a view mode's lines are written to.

/// What copy mode and view mode keep for one pane.
///
/// It lives in a Box from `window_copy_common_init` until `window_copy_free` and
/// must never move: the mode entry (`window_mode_entry.screen`) and the pane's
/// screen pointer point at its `screen` field.
pub struct window_copy_mode_data {
    /// The screen the mode draws, a window onto `backing`.
    screen: screen,

    /// The whole content the mode shows, with its history.
    backing: Box<screen>,
    /// A line was written to the backing screen (view mode).
    backing_written: bool,
    /// The screen a line with escape sequences is parsed into before it is
    /// copied to the backing screen. Only view mode has one.
    writing: Option<Box<screen>>,
    /// The parser of lines written to view mode, null in copy mode.
    ictx: *mut input_ctx,

    /// This is view mode.
    viewmode: bool,

    /// Number of lines scrolled up.
    oy: u32,

    /// Column where the selection begins.
    selx: u32,
    /// Line where the selection begins.
    sely: u32,

    /// Column where the selection ends.
    endselx: u32,
    /// Line where the selection ends.
    endsely: u32,

    /// Which end of the selection follows the cursor.
    cursordrag: cursordrag,

    /// The mode-keys option when the mode started.
    modekeys: modekey,
    /// Line selection mode.
    lineflag: line_sel,
    /// In rectangle copy mode.
    rectflag: bool,
    /// Leave the mode on a scroll to the end.
    scroll_exit: bool,
    /// Hide the position marker.
    hide_position: bool,

    /// What a selection is made of: characters, words or lines.
    selflag: selflag,

    /// The word separators read when a word was selected, None before.
    separators: Option<CString>,

    /// Drag start position x.
    dx: u32,
    /// Drag start position y.
    dy: u32,

    /// Column the selection's start goes back to.
    selrx: u32,
    /// Line the selection's start goes back to.
    selry: u32,
    /// Column the selection's end goes back to.
    endselrx: u32,
    /// Line the selection's end goes back to.
    endselry: u32,

    /// Cursor column.
    cx: u32,
    /// Cursor row on the visible screen.
    cy: u32,

    /// Position in the last line with content.
    lastcx: u32,
    /// Size of the last line with content.
    lastsx: u32,

    /// Column of the mark.
    mx: u32,
    /// Line of the mark.
    my: u32,
    /// The mark is shown.
    showmark: bool,

    /// The kind of the last search.
    searchtype: window_copy,
    /// Direction of the last search, nonzero is forward.
    searchdirection: i32,
    /// The last search was a regular expression.
    searchregex: bool,
    /// The text searched for.
    searchstr: Option<String>,
    /// One byte per cell of the visible screen: 0, or the number of the
    /// match the cell belongs to. None when no marks are shown.
    searchmark: Option<Vec<u8>>,
    /// Number of matches, or -1 when not known.
    searchcount: i32,
    /// There are more matches than `searchcount`.
    searchmore: bool,
    /// The next search marks everything, not only what is visible.
    searchall: bool,
    /// Cursor column when the search started, or -1.
    searchx: i32,
    /// Cursor row when the search started, or -1.
    searchy: i32,
    /// Scroll offset when the search started, or -1.
    searcho: i32,
    /// The number the next match is marked with.
    searchgen: u8,

    /// The search has timed out.
    timeout: bool,

    /// The kind of the last jump.
    jumptype: window_copy,
    /// The character of the last jump, None before the first.
    jumpchar: Option<Utf8Data>,

    /// The timer that scrolls while a drag is held at the pane's edge.
    dragtimer: Option<TimerHandle>,
}

/// The search mark of cell `at`. Panics when no marks are shown or `at` is
/// outside of them, where C reads past its array.
fn window_copy_mark(marks: Option<&[u8]>, at: usize) -> u8 {
    marks.expect("no search marks")[at]
}

/// The word separators as the C string the word functions take, null
/// before a word was selected.
fn window_copy_separators(separators: Option<&CStr>) -> *const u8 {
    separators.map_or(null(), |separators| separators.as_ptr().cast())
}

/// Arm the drag-scroll timer for copy mode.  The closure captures the pane ID
/// and re-looks-up the mode entry when it fires.
unsafe fn window_copy_drag_arm(data: *mut window_copy_mode_data, pane_id: PaneId) {
    unsafe {
        (*data).dragtimer = timer_add(
            WINDOW_COPY_DRAG_REPEAT_TIME,
            Box::new(move || { window_copy_scroll_timer_fire(pane_id) }),
        );
    }
}

/// Drag-scroll timer callback: scroll up or down while the mouse is at the pane edge.
unsafe fn window_copy_scroll_timer_fire(pane_id: PaneId) {
    unsafe {
        let wp = pane_ptr_from_id(Some(pane_id));
        if wp.is_null() {
            return;
        }
        let wme = (*wp).modes.first().copied().unwrap_or(null_mut());
        if wme.is_null() {
            return;
        }
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        // Cancel existing timer (will re-arm below if still at edge).
        (*data).dragtimer = None;

        if (*data).cy == 0 {
            window_copy_drag_arm(data, pane_id);
            window_copy_cursor_up(wme, 1);
        } else if (*data).cy == screen_size_y(&raw mut (*data).screen) - 1 {
            window_copy_drag_arm(data, pane_id);
            window_copy_cursor_down(wme, 1);
        }
    }
}

pub unsafe fn window_copy_clone_screen(
    src: *mut screen,
    hint: *mut screen,
    cx: *mut u32,
    cy: *mut u32,
    trim: i32,
) -> Box<screen> {
    unsafe {
        let mut wx: u32 = 0;
        let mut wy: u32 = 0;


        let mut sy = screen_hsize(src) + screen_size_y(src);
        if trim != 0 {
            while sy > screen_hsize(src) {
                let cellused = (*src)
                    .grid
                    .peek_line(sy - 1)
                    .map_or(0, |gl| gl.cellused);
                if cellused != 0 {
                    break;
                }
                sy -= 1;
            }
        }
        // log_debug( "%s: target screen is %ux%u, source %ux%u", __func__, screen_size_x(src), sy, screen_size_x(hint), screen_hsize(src) + screen_size_y(src),);
        let mut dst = Box::new(screen::new(screen_size_x(src), sy, screen_hlimit(src)));

        // Ensure history is on for the backing Grid so lines are not deleted
        // during resizing.
        dst.grid.flags.insert(GridFlags::HISTORY);
        dst.grid.duplicate_lines(0, &raw mut *(*src).grid, 0, sy);

        dst.grid.sy = sy - screen_hsize(src);
        dst.grid.hsize = screen_hsize(src);
        dst.grid.hscrolled = (*src).grid.hscrolled;
        if (*src).cy > dst.grid.sy - 1 {
            dst.cx = 0;
            dst.cy = dst.grid.sy - 1;
        } else {
            dst.cx = (*src).cx;
            dst.cy = (*src).cy;
        }

        let reflow = if !cx.is_null() && !cy.is_null() {
            *cx = dst.cx;
            *cy = dst.grid.hsize + dst.cy;
            screen_size_x(hint) != dst.grid.sx
        } else {
            false
        };
        if reflow {
            (wx, wy) = dst.grid.wrap_position(*cx, *cy);
        }
        dst.resize_cursor(screen_size_x(hint), screen_size_y(hint), true, false, false);
        if reflow {
            (*cx, *cy) = dst.grid.unwrap_position(wx, wy);
        }

        dst
    }
}

/// Make the data of a mode that shows `backing` and hang it on the mode
/// entry. The caller gives it back to `window_copy_free`.
pub unsafe fn window_copy_common_init(
    wme: *mut window_mode_entry,
    backing: Box<screen>,
) -> *mut window_copy_mode_data {
    unsafe {
        let wp = pane_ptr_from_id((*wme).wp);
        let base = &raw mut (*wp).term.base;

        let (searchtype, searchregex, searchstr) = if (*wp).searchstr.is_some() {
            (window_copy::WINDOW_COPY_SEARCHUP, (*wp).searchregex != 0, (*wp).searchstr.clone())
        } else {
            (window_copy::WINDOW_COPY_OFF, false, None)
        };

        let data: *mut window_copy_mode_data = Box::into_raw(Box::new(window_copy_mode_data {
            screen: screen::new(screen_size_x(base), screen_size_y(base), 0),

            backing,
            backing_written: false,
            writing: None,
            ictx: null_mut(),

            viewmode: false,

            oy: 0,

            selx: 0,
            sely: 0,

            endselx: 0,
            endsely: 0,

            cursordrag: cursordrag::CURSORDRAG_NONE,

            modekeys: modekey::try_from(
                options_get_number_((*window_pane_window(wp)).options, "mode-keys") as i32,
            )
            .expect("invalid modekey"),
            lineflag: line_sel::LINE_SEL_NONE,
            rectflag: false,
            scroll_exit: false,
            hide_position: false,

            selflag: selflag::SEL_CHAR,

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

            mx: 0,
            my: 0,
            showmark: false,

            searchtype,
            searchdirection: 0,
            searchregex,
            searchstr,
            searchmark: None,
            searchcount: 0,
            searchmore: false,
            searchall: true,
            searchx: -1,
            searchy: -1,
            searcho: -1,
            searchgen: 0,

            timeout: false,

            jumptype: window_copy::WINDOW_COPY_OFF,
            jumpchar: None,

            dragtimer: None,
        }));
        (*wme).data = data.cast();

        data
    }
}

pub unsafe fn window_copy_init(
    wme: NonNull<window_mode_entry>,
    _fs: *mut cmd_find_state,
    args: *mut args,
) -> *mut screen {
    let wme = wme.as_ptr();
    unsafe {
        let wp = pane_ptr_from_id((*wme).swp);
        let base = &raw mut (*wp).term.base;
        let mut ctx = screen_write_ctx::new();
        let mut cx = 0;
        let mut cy = 0;

        // The size to clone for is the size of the mode's screen, which is
        // made as large as the screen of the pane the mode is in.
        let backing = window_copy_clone_screen(
            base,
            &raw mut (*pane_ptr_from_id((*wme).wp)).term.base,
            &raw mut cx,
            &raw mut cy,
            ((*wme).swp != (*wme).wp) as i32,
        );
        let data = window_copy_common_init(wme, backing);

        (*data).cx = cx;
        if cy < (*data).backing.grid.hsize {
            (*data).cy = 0;
            (*data).oy = (*data).backing.grid.hsize - cy;
        } else {
            (*data).cy = cy - (*data).backing.grid.hsize;
            (*data).oy = 0;
        }

        (*data).scroll_exit = args_has(args, 'e');
        (*data).hide_position = args_has(args, 'H');

        if let Some(hl) = &(*base).hyperlinks {
            // The set screen::new made is dropped here (upstream 314f0ae9).
            (*data).screen.hyperlinks = Some(hl.clone());
        }
        (*data).screen.cx = (*data).cx;
        (*data).screen.cy = (*data).cy;
        (*data).mx = (*data).cx;
        (*data).my = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        (*data).showmark = false;

        screen_write_start(&raw mut ctx, &raw mut (*data).screen);
        for i in 0..screen_size_y(&raw mut (*data).screen) {
            window_copy_write_line(wme, &raw mut ctx, i);
        }
        screen_write_cursormove(&raw mut ctx, (*data).cx as i32, (*data).cy as i32, 0);
        screen_write_stop(&raw mut ctx);

        &raw mut (*data).screen
    }
}

pub unsafe fn window_copy_view_init(
    wme: NonNull<window_mode_entry>,
    _fs: *mut cmd_find_state,
    _args: *mut args,
) -> *mut screen {
    let wme = wme.as_ptr();
    unsafe {
        let wp = pane_ptr_from_id((*wme).wp);
        // struct window_copy_mode_data *data;
        let base: *mut screen = &raw mut (*wp).term.base;
        let sx = screen_size_x(base);

        let backing = Box::new(screen::new(sx, screen_size_y(base), u32::MAX));
        let data = window_copy_common_init(wme, backing);
        (*data).viewmode = true;

        (*data).writing = Some(Box::new(screen::new(sx, screen_size_y(base), 0)));
        (*data).ictx = input_init(null_mut(), null_mut(), null_mut());
        (*data).mx = (*data).cx;
        (*data).my = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        (*data).showmark = false;

        &raw mut (*data).screen
    }
}

pub unsafe fn window_copy_free(wme: NonNull<window_mode_entry>) {
    unsafe {
        let wme = wme.as_ptr();
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        // The parser is the one part the data does not own as a value.
        if !(*data).ictx.is_null() {
            input_free((*data).ictx);
        }

        // Drops the timer handle, the screens and the rest.
        drop(Box::from_raw(data));
    }
}

macro_rules! window_copy_add {
   ($wp:expr, $parse:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::window_copy::window_copy_vadd($wp, $parse, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use window_copy_add;

pub unsafe fn window_copy_vadd(wp: *mut window_pane, parse: i32, args: std::fmt::Arguments) {
    unsafe {
        let wme: *mut window_mode_entry = (*wp).modes.first().copied().unwrap_or(null_mut());
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let backing: *mut screen = &raw mut *(*data).backing;
        let writing: *mut screen = match &mut (*data).writing {
            Some(writing) => &raw mut **writing,
            None => null_mut(),
        };

        let mut writing_ctx = screen_write_ctx::new();
        let mut backing_ctx = screen_write_ctx::new();
        let mut ctx = screen_write_ctx::new();

        let mut gc: GridCell = zeroed();
        let sx = screen_size_x(backing);

        if parse != 0 {
            let mut text = args.to_string();
            text.push('\0');
            screen_write_start(&raw mut writing_ctx, writing);
            screen_write_reset(&raw mut writing_ctx);
            input_parse_screen(
                (*data).ictx,
                writing,
                WriteTarget::None,
                text.as_mut_ptr(),
                text.len(),
            );
        }

        let old_hsize = (*data).backing.grid.hsize;
        screen_write_start(&raw mut backing_ctx, backing);
        if (*data).backing_written {
            // On the second or later line, do a CRLF before writing
            // (so it's on a new line).
            screen_write_carriagereturn(&raw mut backing_ctx);
            screen_write_linefeed(&raw mut backing_ctx, false, 8);
        } else {
            (*data).backing_written = true;
        }
        let old_cy = (*backing).cy;
        if parse != 0 {
            screen_write_fast_copy(&raw mut backing_ctx, writing, 0, 0, sx, 1);
        } else {
            memcpy__(&raw mut gc, &raw const GRID_DEFAULT_CELL);
            screen_write_vnputs_(&raw mut backing_ctx, 0, &raw const gc, args);
        }
        screen_write_stop(&raw mut backing_ctx);

        (*data).oy += (*data).backing.grid.hsize - old_hsize;

        screen_write_start_pane(&raw mut ctx, wp, &raw mut (*data).screen);

        // If the history has changed, draw the top line.
        // (If there's any history at all, it has changed.)
        if (*data).backing.grid.hsize != 0 {
            window_copy_redraw_lines(wme, 0, 1);
        }

        // Write the new lines.
        window_copy_redraw_lines(wme, old_cy, (*backing).cy - old_cy + 1);

        screen_write_stop(&raw mut ctx);
    }
}

pub unsafe fn window_copy_pageup(wp: *mut window_pane, half_page: i32) {
    unsafe {
        window_copy_pageup1((*wp).modes.first().copied().unwrap_or(null_mut()), half_page);
    }
}

pub unsafe fn window_copy_pageup1(wme: *mut window_mode_entry, half_page: i32) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).screen;
        // u_int n, ox, oy, px, py;

        let oy = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        let ox = window_copy_find_length(wme, oy);

        if (*data).cx != ox {
            (*data).lastcx = (*data).cx;
            (*data).lastsx = ox;
        }
        (*data).cx = (*data).lastcx;

        let mut n = 1;
        if screen_size_y(s) > 2 {
            if half_page != 0 {
                n = screen_size_y(s) / 2;
            } else {
                n = screen_size_y(s) - 2;
            }
        }

        if (*data).oy + n > (*data).backing.grid.hsize {
            (*data).oy = (*data).backing.grid.hsize;
            if (*data).cy < n {
                (*data).cy = 0;
            } else {
                (*data).cy -= n;
            }
        } else {
            (*data).oy += n;
        }

        if (*data).screen.sel.is_none() || !(*data).rectflag {
            let py = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
            let px = window_copy_find_length(wme, py);
            if ((*data).cx >= (*data).lastsx && (*data).cx != px) || (*data).cx > px {
                window_copy_cursor_end_of_line(wme);
            }
        }

        if (*data).searchmark.is_some() && !(*data).timeout {
            window_copy_search_marks(wme, null_mut(), (*data).searchregex as i32, 1);
        }
        window_copy_update_selection(wme, 1, 0);
        window_copy_redraw_screen(wme);
    }
}

pub unsafe fn window_copy_pagedown(wp: *mut window_pane, half_page: i32, scroll_exit: bool) {
    unsafe {
        if window_copy_pagedown1((*wp).modes.first().copied().unwrap_or(null_mut()), half_page, scroll_exit) {
            window_pane_reset_mode(wp);
        }
    }
}

pub unsafe fn window_copy_pagedown1(
    wme: *mut window_mode_entry,
    half_page: i32,
    scroll_exit: bool,
) -> bool {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).screen;

        let oy = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        let ox = window_copy_find_length(wme, oy);

        if (*data).cx != ox {
            (*data).lastcx = (*data).cx;
            (*data).lastsx = ox;
        }
        (*data).cx = (*data).lastcx;

        let mut n = 1;
        if screen_size_y(s) > 2 {
            if half_page != 0 {
                n = screen_size_y(s) / 2;
            } else {
                n = screen_size_y(s) - 2;
            }
        }

        if (*data).oy < n {
            (*data).oy = 0;
            if (*data).cy + (n - (*data).oy) >= (*data).backing.grid.sy {
                (*data).cy = (*data).backing.grid.sy - 1;
            } else {
                (*data).cy += n - (*data).oy;
            }
        } else {
            (*data).oy -= n;
        }

        if (*data).screen.sel.is_none() || !(*data).rectflag {
            let py = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
            let px = window_copy_find_length(wme, py);
            if ((*data).cx >= (*data).lastsx && (*data).cx != px) || (*data).cx > px {
                window_copy_cursor_end_of_line(wme);
            }
        }

        if scroll_exit && (*data).oy == 0 {
            return true;
        }
        if (*data).searchmark.is_some() && !(*data).timeout {
            window_copy_search_marks(wme, null_mut(), (*data).searchregex as i32, 1);
        }
        window_copy_update_selection(wme, 1, 0);
        window_copy_redraw_screen(wme);

        false
    }
}

pub unsafe fn window_copy_previous_paragraph(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        let mut oy = (*data).backing.grid.hsize + (*data).cy - (*data).oy;

        while oy > 0 && window_copy_find_length(wme, oy) == 0 {
            oy -= 1;
        }

        while oy > 0 && window_copy_find_length(wme, oy) > 0 {
            oy -= 1;
        }

        window_copy_scroll_to(wme, 0, oy, false);
    }
}

pub unsafe fn window_copy_next_paragraph(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).screen;

        let mut oy = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        let maxy = (*data).backing.grid.hsize + screen_size_y(s) - 1;

        while oy < maxy && window_copy_find_length(wme, oy) == 0 {
            oy += 1;
        }

        while oy < maxy && window_copy_find_length(wme, oy) > 0 {
            oy += 1;
        }

        let ox = window_copy_find_length(wme, oy);
        window_copy_scroll_to(wme, ox, oy, false);
    }
}

pub unsafe fn window_copy_get_word(wp: *mut window_pane, x: u32, y: u32) -> String {
    unsafe {
        let wme: *mut window_mode_entry = (*wp).modes.first().copied().unwrap_or(null_mut());
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        // From the pane's contents, not from what the mode draws: the
        // mode's screen has the position text and no tabs (3.8).
        let gd: *mut Grid = &raw mut *(*data).backing.grid;

        format_grid_word(gd, x, (*gd).hsize + y - (*data).oy)
    }
}

pub unsafe fn window_copy_get_line(wp: *mut window_pane, y: u32) -> String {
    unsafe {
        let wme: *mut window_mode_entry = (*wp).modes.first().copied().unwrap_or(null_mut());
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let gd: *mut Grid = &raw mut *(*data).backing.grid;

        format_grid_line(gd, (*gd).hsize + y - (*data).oy)
    }
}

pub unsafe fn window_copy_cursor_hyperlink_cb(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = format_get_pane(ft);
        let wme = (*wp).modes.first().copied().unwrap_or(null_mut());
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let gd: *mut Grid = &raw mut *(*data).screen.grid;

        format_grid_hyperlink(
            gd,
            (*data).cx,
            (*gd).hsize + (*data).cy,
            &raw mut (*data).screen,
        )
        .map(Into::into)
        .unwrap_or_default()
    }
}

pub unsafe fn window_copy_cursor_word_cb(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp: *mut window_pane = format_get_pane(ft);
        let wme: *mut window_mode_entry = (*wp).modes.first().copied().unwrap_or(null_mut());
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        window_copy_get_word(wp, (*data).cx, (*data).cy).into()
    }
}

pub unsafe fn window_copy_cursor_line_cb(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp: *mut window_pane = format_get_pane(ft);
        let wme: *mut window_mode_entry = (*wp).modes.first().copied().unwrap_or(null_mut());
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        window_copy_get_line(wp, (*data).cy).into()
    }
}

pub unsafe fn window_copy_search_match_cb(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp: *mut window_pane = format_get_pane(ft);
        let wme: *mut window_mode_entry = (*wp).modes.first().copied().unwrap_or(null_mut());
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        window_copy_match_at_cursor(data)
            .map(Into::into)
            .unwrap_or_default()
    }
}

pub unsafe fn window_copy_formats(wme: *mut window_mode_entry, ft: *mut format_tree) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        format_add!(ft, "scroll_position", "{}", (*data).oy);
        format_add!(ft, "rectangle_toggle", "{}", (*data).rectflag as i32);

        format_add!(ft, "copy_cursor_x", "{}", (*data).cx);
        format_add!(ft, "copy_cursor_y", "{}", (*data).cy);

        if (*data).screen.sel.is_some() {
            format_add!(ft, "selection_start_x", "{}", (*data).selx,);
            format_add!(ft, "selection_start_y", "{}", (*data).sely,);
            format_add!(ft, "selection_end_x", "{}", (*data).endselx,);
            format_add!(ft, "selection_end_y", "{}", (*data).endsely,);

            if (*data).cursordrag != cursordrag::CURSORDRAG_NONE {
                format_add!(ft, "selection_active", "1");
            } else {
                format_add!(ft, "selection_active", "0");
            }
            if (*data).endselx != (*data).selx || (*data).endsely != (*data).sely {
                format_add!(ft, "selection_present", "1");
            } else {
                format_add!(ft, "selection_present", "0");
            }
        } else {
            format_add!(ft, "selection_active", "0");
            format_add!(ft, "selection_present", "0");
        }

        format_add!(
            ft,
            "search_present",
            "{}",
            (*data).searchmark.is_some() as i32,
        );
        if (*data).searchcount != -1 {
            format_add!(ft, "search_count", "{}", (*data).searchcount,);
            format_add!(ft, "search_count_partial", "{}", (*data).searchmore as i32,);
        }
        format_add_cb(ft, c!("search_match"), window_copy_search_match_cb);

        format_add_cb(ft, c!("copy_cursor_word"), window_copy_cursor_word_cb);
        format_add_cb(ft, c!("copy_cursor_line"), window_copy_cursor_line_cb);
        format_add_cb(
            ft,
            c!("copy_cursor_hyperlink"),
            window_copy_cursor_hyperlink_cb,
        );
    }
}

pub unsafe fn window_copy_size_changed(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).screen;
        let mut ctx = screen_write_ctx::new();
        let search = (*data).searchmark.is_some();

        window_copy_clear_selection(wme);
        window_copy_clear_marks(wme);

        screen_write_start(&raw mut ctx, s);
        window_copy_write_lines(wme, &raw mut ctx, 0, screen_size_y(s));
        screen_write_stop(&raw mut ctx);

        if search && !(*data).timeout {
            window_copy_search_marks(wme, null_mut(), (*data).searchregex as i32, 0);
        }
        (*data).searchx = (*data).cx as i32;
        (*data).searchy = (*data).cy as i32;
        (*data).searcho = (*data).oy as i32;
    }
}

pub unsafe fn window_copy_resize(wme: NonNull<window_mode_entry>, sx: u32, sy: u32) {
    unsafe {
        let wme = wme.as_ptr();
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).screen;
        let gd: *mut Grid = &raw mut *(*data).backing.grid;
        let mut wx = 0;
        let mut wy = 0;
        // int reflow;

        screen_resize(s, sx, sy, 0);
        let mut cx = (*data).cx;
        // The history may have shrunk below the scroll offset (upstream
        // 022b5cf1), which would underflow below.
        if (*data).oy > (*gd).hsize + (*data).cy {
            (*data).oy = (*gd).hsize + (*data).cy;
        }
        let mut cy = (*gd).hsize + (*data).cy - (*data).oy;
        let reflow = (*gd).sx != sx;
        if reflow {
            (wx, wy) = (*gd).wrap_position(cx, cy);
        }
        (*data).backing.resize_cursor(sx, sy, true, false, false);
        if reflow {
            (cx, cy) = (*gd).unwrap_position(wx, wy);
        }

        (*data).cx = cx;
        if cy < (*gd).hsize {
            (*data).cy = 0;
            (*data).oy = (*gd).hsize - cy;
        } else {
            (*data).cy = cy - (*gd).hsize;
            (*data).oy = 0;
        }

        window_copy_size_changed(wme);
        window_copy_redraw_screen(wme);
    }
}

pub unsafe fn window_copy_key_table(wme: *mut window_mode_entry) -> *const u8 {
    unsafe {
        if matches!(
            modekey::try_from(
                options_get_number_((*window_pane_window(pane_ptr_from_id((*wme).wp))).options, "mode-keys") as i32
            ),
            Ok(modekey::MODEKEY_VI)
        ) {
            c!("copy-mode-vi")
        } else {
            c!("copy-mode")
        }
    }
}

pub unsafe fn window_copy_expand_search_string(cs: *mut window_copy_cmd_state) -> bool {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let ss = args_string((*cs).args, 1);

        if ss.is_null() || *ss == b'\0' {
            return false;
        }

        if args_has((*cs).args, 'F') {
            let expanded = format_single_bytes(
                null_mut(),
                ss,
                null_mut(),
                null_mut(),
                None,
                pane_ptr_from_id((*wme).wp),
            );
            if *expanded == b'\0' {
                free_(expanded);
                return false;
            }
            (*data).searchstr = Some(
                std::ffi::CStr::from_ptr(expanded.cast())
                    .to_string_lossy()
                    .into_owned(),
            );
            free_(expanded);
        } else {
            (*data).searchstr = Some(
                std::ffi::CStr::from_ptr(ss.cast())
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        true
    }
}

pub unsafe fn window_copy_cmd_append_selection(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let s = (*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());

        if !s.is_null() {
            window_copy_append_selection(wme);
        }
        window_copy_clear_selection(wme);
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_cmd_append_selection_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme = (*cs).wme;
        let s = (*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());

        if !s.is_null() {
            window_copy_append_selection(wme);
        }
        window_copy_clear_selection(wme);
        window_copy_cmd_action::WINDOW_COPY_CMD_CANCEL
    }
}

pub unsafe fn window_copy_cmd_back_to_indentation(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        window_copy_cursor_back_to_indentation((*cs).wme);
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_begin_selection(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme.cast();
        let c: *mut client = (*cs).c.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let m = (*cs).m;
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        if !m.is_null() {
            window_copy_start_drag(c, m);
            return window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING;
        }

        (*data).lineflag = line_sel::LINE_SEL_NONE;
        (*data).selflag = selflag::SEL_CHAR;
        window_copy_start_selection(wme);
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_cmd_stop_selection(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        (*data).cursordrag = cursordrag::CURSORDRAG_NONE;
        (*data).lineflag = line_sel::LINE_SEL_NONE;
        (*data).selflag = selflag::SEL_CHAR;
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_bottom_line(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        (*data).cx = 0;
        (*data).cy = screen_size_y(&raw mut (*data).screen) - 1;

        window_copy_update_selection(wme, 1, 0);
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_cmd_cancel(_cs: *mut window_copy_cmd_state) -> window_copy_cmd_action {
    window_copy_cmd_action::WINDOW_COPY_CMD_CANCEL
}

pub unsafe fn window_copy_cmd_clear_selection(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;

        window_copy_clear_selection(wme);
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_do_copy_end_of_line(
    cs: *mut window_copy_cmd_state,
    pipe: i32,
    cancel: i32,
) -> window_copy_cmd_action {
    unsafe {
        let wme = (*cs).wme;
        let c: *mut client = (*cs).c.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let s = (*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl = (*cs).wl;
        let wp = pane_ptr_from_id((*wme).wp);
        let count = args_count((*cs).args);
        let mut np = (*wme).prefix;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut prefix = null_mut();
        let mut command = null_mut();
        let arg1 = args_string((*cs).args, 1);
        let arg2 = args_string((*cs).args, 2);

        if pipe != 0 {
            if count == 3 {
                prefix = format_single_bytes(null_mut(), arg2, c, s, wl, wp);
            }
            if !s.is_null() && count > 1 && *arg1 != b'\0' {
                command = format_single_bytes(null_mut(), arg1, c, s, wl, wp);
            }
        } else if count == 2 {
            prefix = format_single_bytes(null_mut(), arg1, c, s, wl, wp);
        }

        let ocx = (*data).cx;
        let ocy = (*data).cy;
        let ooy = (*data).oy;

        window_copy_start_selection(wme);
        while np > 1 {
            window_copy_cursor_down(wme, 0);
            np -= 1;
        }
        window_copy_cursor_end_of_line(wme);

        if !s.is_null() {
            if pipe != 0 {
                window_copy_copy_pipe(wme, s, prefix, command);
            } else {
                window_copy_copy_selection(wme, prefix);
            }

            if cancel != 0 {
                free_(prefix);
                free_(command);
                return window_copy_cmd_action::WINDOW_COPY_CMD_CANCEL;
            }
        }
        window_copy_clear_selection(wme);

        (*data).cx = ocx;
        (*data).cy = ocy;
        (*data).oy = ooy;

        free_(prefix);
        free_(command);
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_cmd_copy_end_of_line(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe { window_copy_do_copy_end_of_line(cs, 0, 0) }
}

pub unsafe fn window_copy_cmd_copy_end_of_line_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe { window_copy_do_copy_end_of_line(cs, 0, 1) }
}

pub unsafe fn window_copy_cmd_copy_pipe_end_of_line(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe { window_copy_do_copy_end_of_line(cs, 1, 0) }
}

pub unsafe fn window_copy_cmd_copy_pipe_end_of_line_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe { window_copy_do_copy_end_of_line(cs, 1, 1) }
}

pub unsafe fn window_copy_do_copy_line(
    cs: *mut window_copy_cmd_state,
    pipe: i32,
    cancel: i32,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let c: *mut client = (*cs).c.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let s = (*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl = (*cs).wl;
        let wp = pane_ptr_from_id((*wme).wp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let count = args_count((*cs).args);
        let mut np = (*wme).prefix;
        // ocx, ocy, ooy;
        let mut prefix = null_mut();
        let mut command = null_mut();

        let arg1 = args_string((*cs).args, 1);
        let arg2 = args_string((*cs).args, 2);

        if pipe != 0 {
            if count == 3 {
                prefix = format_single_bytes(null_mut(), arg2, c, s, wl, wp);
            }
            if !s.is_null() && count > 1 && *arg1 != b'\0' {
                command = format_single_bytes(null_mut(), arg1, c, s, wl, wp);
            }
        } else if count == 2 {
            prefix = format_single_bytes(null_mut(), arg1, c, s, wl, wp);
        }

        let ocx = (*data).cx;
        let ocy = (*data).cy;
        let ooy = (*data).oy;

        (*data).selflag = selflag::SEL_CHAR;
        window_copy_cursor_start_of_line(wme);
        window_copy_start_selection(wme);
        while np > 1 {
            window_copy_cursor_down(wme, 0);
            np -= 1;
        }
        window_copy_cursor_end_of_line(wme);

        if !s.is_null() {
            if pipe != 0 {
                window_copy_copy_pipe(wme, s, prefix, command);
            } else {
                window_copy_copy_selection(wme, prefix);
            }

            if cancel != 0 {
                free_(prefix);
                free_(command);
                return window_copy_cmd_action::WINDOW_COPY_CMD_CANCEL;
            }
        }
        window_copy_clear_selection(wme);

        (*data).cx = ocx;
        (*data).cy = ocy;
        (*data).oy = ooy;

        free_(prefix);
        free_(command);
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_cmd_copy_line(cs: *mut window_copy_cmd_state) -> window_copy_cmd_action {
    unsafe { window_copy_do_copy_line(cs, 0, 0) }
}

pub unsafe fn window_copy_cmd_copy_line_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe { window_copy_do_copy_line(cs, 0, 1) }
}

pub unsafe fn window_copy_cmd_copy_pipe_line(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe { window_copy_do_copy_line(cs, 1, 0) }
}

pub unsafe fn window_copy_cmd_copy_pipe_line_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe { window_copy_do_copy_line(cs, 1, 1) }
}

pub unsafe fn window_copy_cmd_copy_selection_no_clear(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let c: *mut client = (*cs).c.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let s: *mut session = (*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl: Option<WinlinkId> = (*cs).wl;
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let mut prefix = null_mut();
        let arg1 = args_string((*cs).args, 1);

        if !arg1.is_null() {
            prefix = format_single_bytes(null_mut(), arg1, c, s, wl, wp);
        }

        if !s.is_null() {
            window_copy_copy_selection(wme, prefix);
        }

        free_(prefix);
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_copy_selection(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme = (*cs).wme;

        window_copy_cmd_copy_selection_no_clear(cs);
        window_copy_clear_selection(wme);
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_cmd_copy_selection_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme = (*cs).wme;

        window_copy_cmd_copy_selection_no_clear(cs);
        window_copy_clear_selection(wme);
        window_copy_cmd_action::WINDOW_COPY_CMD_CANCEL
    }
}

pub unsafe fn window_copy_cmd_cursor_down(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme = (*cs).wme;
        let mut np = (*wme).prefix;

        while np != 0 {
            window_copy_cursor_down(wme, 0);
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_cursor_down_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        let cy = (*data).cy;
        while np != 0 {
            window_copy_cursor_down(wme, 0);
            np -= 1;
        }

        if cy == (*data).cy && (*data).oy == 0 {
            window_copy_cmd_action::WINDOW_COPY_CMD_CANCEL
        } else {
            window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
        }
    }
}

pub unsafe fn window_copy_cmd_cursor_left(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let mut np = (*wme).prefix;

        while np != 0 {
            window_copy_cursor_left(wme);
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_cursor_right(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        while np != 0 {
            window_copy_cursor_right(
                wme,
                ((*data).screen.sel.is_some() && (*data).rectflag) as i32,
            );
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

// Scroll line containing the cursor to the given position.

pub unsafe fn window_copy_cmd_scroll_to(
    cs: *mut window_copy_cmd_state,
    to: u32,
) -> window_copy_cmd_action {
    unsafe {
        let wme = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let scroll_up: i32 = (*data).cy as i32 - to as i32;
        let delta: u32 = scroll_up.unsigned_abs();
        let oy = (*data).backing.grid.hsize - (*data).oy;

        /*
         * oy is the maximum scroll down amount, while (*data).oy is the maximum
         * scroll up amount.
         */
        if scroll_up > 0 && (*data).oy >= delta {
            window_copy_scroll_up(wme, delta);
            (*data).cy -= delta;
        } else if scroll_up < 0 && oy >= delta {
            window_copy_scroll_down(wme, delta);
            (*data).cy += delta;
        }

        window_copy_update_selection(wme, 0, 0);
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

// Scroll line containing the cursor to the bottom.

pub unsafe fn window_copy_cmd_scroll_bottom(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let data: *mut window_copy_mode_data = (*(*cs).wme).data.cast();

        let bottom = screen_size_y(&raw mut (*data).screen) - 1;
        window_copy_cmd_scroll_to(cs, bottom)
    }
}

// Scroll line containing the cursor to the middle.

pub unsafe fn window_copy_cmd_scroll_middle(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let data: *mut window_copy_mode_data = (*(*cs).wme).data.cast();
        let mid_value = (screen_size_y(&raw mut (*data).screen) - 1) / 2;
        window_copy_cmd_scroll_to(cs, mid_value)
    }
}

// Scroll line containing the cursor to the top.

pub unsafe fn window_copy_cmd_scroll_top(cs: *mut window_copy_cmd_state) -> window_copy_cmd_action {
    unsafe { window_copy_cmd_scroll_to(cs, 0) }
}

pub unsafe fn window_copy_cmd_cursor_up(cs: *mut window_copy_cmd_state) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let mut np = (*wme).prefix;

        while np != 0 {
            window_copy_cursor_up(wme, 0);
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_end_of_line(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme = (*cs).wme;

        window_copy_cursor_end_of_line(wme);
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_halfpage_down(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        while np != 0 {
            if window_copy_pagedown1(wme, 1, (*data).scroll_exit) {
                return window_copy_cmd_action::WINDOW_COPY_CMD_CANCEL;
            }
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_halfpage_down_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme = (*cs).wme;
        let mut np = (*wme).prefix;

        while np != 0 {
            if window_copy_pagedown1(wme, 1, true) {
                return window_copy_cmd_action::WINDOW_COPY_CMD_CANCEL;
            }
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_halfpage_up(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let mut np = (*wme).prefix;

        while np != 0 {
            window_copy_pageup1(wme, 1);
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_toggle_position(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        (*data).hide_position = !(*data).hide_position;
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_cmd_history_bottom(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut *(*data).backing;

        let oy = screen_hsize(s) + (*data).cy - (*data).oy;
        if (*data).lineflag == line_sel::LINE_SEL_RIGHT_LEFT && oy == (*data).endsely {
            window_copy_other_end(wme);
        }

        (*data).cy = screen_size_y(&(*data).screen) - 1;
        (*data).cx = window_copy_find_length(wme, screen_hsize(s) + (*data).cy);
        (*data).oy = 0;

        if (*data).searchmark.is_some() && !(*data).timeout {
            window_copy_search_marks(wme, null_mut(), (*data).searchregex as i32, 1);
        }
        window_copy_update_selection(wme, 1, 0);
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_cmd_history_top(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        let oy = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        if (*data).lineflag == line_sel::LINE_SEL_LEFT_RIGHT && oy == (*data).sely {
            window_copy_other_end(wme);
        }

        (*data).cy = 0;
        (*data).cx = 0;
        (*data).oy = (*data).backing.grid.hsize;

        if (*data).searchmark.is_some() && !(*data).timeout {
            window_copy_search_marks(wme, null_mut(), (*data).searchregex as i32, 1);
        }
        window_copy_update_selection(wme, 1, 0);
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_cmd_jump_again(cs: *mut window_copy_cmd_state) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        match (*data).jumptype {
            window_copy::WINDOW_COPY_JUMPFORWARD => {
                while np != 0 {
                    window_copy_cursor_jump(wme);
                    np -= 1;
                }
            }
            window_copy::WINDOW_COPY_JUMPBACKWARD => {
                while np != 0 {
                    window_copy_cursor_jump_back(wme);
                    np -= 1;
                }
            }
            window_copy::WINDOW_COPY_JUMPTOFORWARD => {
                while np != 0 {
                    window_copy_cursor_jump_to(wme);
                    np -= 1;
                }
            }
            window_copy::WINDOW_COPY_JUMPTOBACKWARD => {
                while np != 0 {
                    window_copy_cursor_jump_to_back(wme);
                    np -= 1;
                }
            }
            _ => (),
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_jump_reverse(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        match (*data).jumptype {
            window_copy::WINDOW_COPY_JUMPFORWARD => {
                while np != 0 {
                    window_copy_cursor_jump_back(wme);
                    np -= 1;
                }
            }
            window_copy::WINDOW_COPY_JUMPBACKWARD => {
                while np != 0 {
                    window_copy_cursor_jump(wme);
                    np -= 1;
                }
            }
            window_copy::WINDOW_COPY_JUMPTOFORWARD => {
                while np != 0 {
                    window_copy_cursor_jump_to_back(wme);
                    np -= 1;
                }
            }
            window_copy::WINDOW_COPY_JUMPTOBACKWARD => {
                while np != 0 {
                    window_copy_cursor_jump_to(wme);
                    np -= 1;
                }
            }
            _ => (),
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_middle_line(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        (*data).cx = 0;
        (*data).cy = (screen_size_y(&raw mut (*data).screen) - 1) / 2;

        window_copy_update_selection(wme, 1, 0);
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_cmd_previous_matching_bracket(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let mut np = (*wme).prefix;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut *(*data).backing;
        let open: [u8; 4] = *b"{[(\0";
        let close: [u8; 4] = *b"}])\0";

        let mut found: u8 = b'\0';
        let mut cp: *mut u8;
        let mut gc: GridCell;

        'outer: while np != 0 {
            // Get cursor position and line length.
            let mut px = (*data).cx;
            let mut py = screen_hsize(s) + (*data).cy - (*data).oy;
            let mut xx = window_copy_find_length(wme, py);
            if xx == 0 {
                break;
            }

            // Get the current character. If not on a bracket, try the
            // previous. If still not, then behave like previous-word.
            let mut tried = false;
            'retry: loop {
                gc = (*s).grid.get_cell(px, py);
                if gc.data.size != 1 || gc.flags.intersects(GridFlag::PADDING) {
                    cp = null_mut();
                } else {
                    found = gc.data.data[0];
                    cp = libc::strchr((&raw const close).cast(), found as i32);
                }
                if cp.is_null() {
                    if (*data).modekeys == modekey::MODEKEY_EMACS {
                        if !tried && px > 0 {
                            px -= 1;
                            tried = true;
                            continue 'retry;
                        }
                        window_copy_cursor_previous_word(wme, (&raw const close).cast(), 1);
                    }

                    np -= 1;
                    continue 'outer;
                }
                let start = open[cp.offset_from_unsigned((&raw const close).cast())];

                // Walk backward until the matching bracket is reached.
                let mut n: u32 = 1;
                let mut failed = 0;
                loop {
                    if px == 0 {
                        if py == 0 {
                            failed = 1;
                            break;
                        }
                        loop {
                            py -= 1;
                            xx = window_copy_find_length(wme, py);
                            if !(xx == 0 && py > 0) {
                                break;
                            }
                        }
                        if xx == 0 && py == 0 {
                            failed = 1;
                            break;
                        }
                        px = xx - 1;
                    } else {
                        px -= 1;
                    }

                    gc = (*s).grid.get_cell(px, py);
                    if gc.data.size == 1 && !gc.flags.intersects(GridFlag::PADDING) {
                        if gc.data.data[0] == found {
                            n += 1;
                        } else if gc.data.data[0] == start {
                            n -= 1;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }

                // Move the cursor to the found location if any.
                if failed == 0 {
                    window_copy_scroll_to(wme, px, py, false);
                }
                break;
            } // retry
            np -= 1;
        }

        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_next_matching_bracket(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let mut np = (*wme).prefix;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut *(*data).backing;
        let open: [u8; 4] = *b"{[(\0";
        let close: [u8; 4] = *b"}])\0";

        let mut found = b'\0';
        let mut gc: GridCell;
        let mut cp;

        'outer: while np != 0 {
            // Get cursor position and line length.
            let mut px = (*data).cx;
            let mut py = screen_hsize(s) + (*data).cy - (*data).oy;
            let mut xx = window_copy_find_length(wme, py);
            let yy = screen_hsize(s) + screen_size_y(s) - 1;
            if xx == 0 {
                break;
            }

            // Get the current character. If not on a bracket, try the
            // next. If still not, then behave like next-word.
            let mut tried = false;
            'retry: loop {
                gc = (*s).grid.get_cell(px, py);
                if gc.data.size != 1 || gc.flags.intersects(GridFlag::PADDING) {
                    cp = null_mut();
                } else {
                    found = gc.data.data[0];

                    // In vi mode, attempt to move to previous bracket if a
                    // closing bracket is found first. If this fails,
                    // return to the original cursor position.
                    cp = libc::strchr((&raw const close).cast(), found as i32);
                    if !cp.is_null() && (*data).modekeys == modekey::MODEKEY_VI {
                        let sx = (*data).cx;
                        let sy = screen_hsize(s) + (*data).cy - (*data).oy;

                        window_copy_scroll_to(wme, px, py, false);
                        window_copy_cmd_previous_matching_bracket(cs);

                        px = (*data).cx;
                        py = screen_hsize(s) + (*data).cy - (*data).oy;
                        gc = (*s).grid.get_cell(px, py);
                        if gc.data.size == 1
                            && !gc.flags.intersects(GridFlag::PADDING)
                            && !libc::strchr((&raw const close).cast(), gc.data.data[0] as i32)
                                .is_null()
                        {
                            window_copy_scroll_to(wme, sx, sy, false);
                        }
                        break;
                    }

                    cp = libc::strchr((&raw const open).cast(), found as i32);
                }
                if cp.is_null() {
                    if (*data).modekeys == modekey::MODEKEY_EMACS {
                        if !tried && px <= xx {
                            px += 1;
                            tried = true;
                            continue 'retry;
                        }
                        window_copy_cursor_next_word_end(wme, (&raw const open).cast(), 0);
                        np -= 1;
                        continue 'outer;
                    }
                    // For vi, continue searching for bracket until EOL.
                    if px > xx {
                        if py == yy {
                            np -= 1;
                            continue 'outer;
                        }
                        let gl = (*s).grid.get_line(py);
                        if !gl.flags.intersects(GridLineFlag::WRAPPED) {
                            np -= 1;
                            continue 'outer;
                        }
                        if gl.celldata.len() as u32 > (*s).grid.sx {
                            np -= 1;
                            continue 'outer;
                        }
                        px = 0;
                        py += 1;
                        xx = window_copy_find_length(wme, py);
                    } else {
                        px += 1;
                    }
                    continue 'retry;
                }
                let end = close[cp.offset_from_unsigned((&raw const open).cast())];

                // Walk forward until the matching bracket is reached.
                let mut n = 1;
                let mut failed = false;
                loop {
                    if px > xx {
                        if py == yy {
                            failed = true;
                            break;
                        }
                        px = 0;
                        py += 1;
                        xx = window_copy_find_length(wme, py);
                    } else {
                        px += 1;
                    }

                    gc = (*s).grid.get_cell(px, py);
                    if gc.data.size == 1 && !gc.flags.intersects(GridFlag::PADDING) {
                        if gc.data.data[0] == found {
                            n += 1;
                        } else if gc.data.data[0] == end {
                            n -= 1;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }

                // Move the cursor to the found location if any.
                if !failed {
                    window_copy_scroll_to(wme, px, py, false);
                }
                break;
            }
            np -= 1;
        }

        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_next_paragraph(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let mut np = (*wme).prefix;

        while np != 0 {
            window_copy_next_paragraph(wme);
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_next_space(cs: *mut window_copy_cmd_state) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let mut np = (*wme).prefix;

        while np != 0 {
            window_copy_cursor_next_word(wme, c!(""));
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_next_space_end(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let mut np: u32 = (*wme).prefix;

        while np != 0 {
            window_copy_cursor_next_word_end(wme, c!(""), 0);
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_next_word(cs: *mut window_copy_cmd_state) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let mut np = (*wme).prefix;

        let separators = options_get_string_((*(*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut())).options, "word-separators");

        while np != 0 {
            window_copy_cursor_next_word(wme, separators);
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_next_word_end(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let mut np = (*wme).prefix;

        let separators = options_get_string_((*(*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut())).options, "word-separators");

        while np != 0 {
            window_copy_cursor_next_word_end(wme, separators, 0);
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_other_end(cs: *mut window_copy_cmd_state) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let np = (*wme).prefix;
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        (*data).selflag = selflag::SEL_CHAR;
        if !np.is_multiple_of(2) {
            window_copy_other_end(wme);
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_page_down(cs: *mut window_copy_cmd_state) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        while np != 0 {
            if window_copy_pagedown1(wme, 0, (*data).scroll_exit) {
                return window_copy_cmd_action::WINDOW_COPY_CMD_CANCEL;
            }
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_page_down_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let mut np = (*wme).prefix;

        while np != 0 {
            if window_copy_pagedown1(wme, 0, true) {
                return window_copy_cmd_action::WINDOW_COPY_CMD_CANCEL;
            }
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_page_up(cs: *mut window_copy_cmd_state) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let mut np = (*wme).prefix;

        while np != 0 {
            window_copy_pageup1(wme, 0);
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_previous_paragraph(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let mut np = (*wme).prefix;

        while np != 0 {
            window_copy_previous_paragraph(wme);
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_previous_space(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let mut np = (*wme).prefix;

        while np != 0 {
            window_copy_cursor_previous_word(wme, c!(""), 1);
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_previous_word(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let mut np = (*wme).prefix;

        let separators = options_get_string_((*(*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut())).options, "word-separators");

        while np != 0 {
            window_copy_cursor_previous_word(wme, separators, 1);
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_rectangle_on(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        (*data).lineflag = line_sel::LINE_SEL_NONE;
        window_copy_rectangle_set(wme, true);

        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_rectangle_off(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        (*data).lineflag = line_sel::LINE_SEL_NONE;
        window_copy_rectangle_set(wme, false);

        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_rectangle_toggle(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        (*data).lineflag = line_sel::LINE_SEL_NONE;
        window_copy_rectangle_set(wme, !(*data).rectflag);

        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_scroll_down(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        while np != 0 {
            window_copy_cursor_down(wme, 1);
            np -= 1;
        }
        if (*data).scroll_exit && (*data).oy == 0 {
            window_copy_cmd_action::WINDOW_COPY_CMD_CANCEL
        } else {
            window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
        }
    }
}

pub unsafe fn window_copy_cmd_scroll_down_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        while np != 0 {
            window_copy_cursor_down(wme, 1);
            np -= 1;
        }
        if (*data).oy == 0 {
            window_copy_cmd_action::WINDOW_COPY_CMD_CANCEL
        } else {
            window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
        }
    }
}

pub unsafe fn window_copy_cmd_scroll_up(cs: *mut window_copy_cmd_state) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let mut np = (*wme).prefix;

        while np != 0 {
            window_copy_cursor_up(wme, 1);
            np -= 1;
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_search_again(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        if (*data).searchtype == window_copy::WINDOW_COPY_SEARCHUP {
            while np != 0 {
                window_copy_search_up(wme, (*data).searchregex as i32);
                np -= 1;
            }
        } else if (*data).searchtype == window_copy::WINDOW_COPY_SEARCHDOWN {
            while np != 0 {
                window_copy_search_down(wme, (*data).searchregex as i32);
                np -= 1;
            }
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_search_reverse(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        if (*data).searchtype == window_copy::WINDOW_COPY_SEARCHUP {
            while np != 0 {
                window_copy_search_down(wme, (*data).searchregex as i32);
                np -= 1;
            }
        } else if (*data).searchtype == window_copy::WINDOW_COPY_SEARCHDOWN {
            while np != 0 {
                window_copy_search_up(wme, (*data).searchregex as i32);
                np -= 1;
            }
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_select_line(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        (*data).lineflag = line_sel::LINE_SEL_LEFT_RIGHT;
        (*data).rectflag = false;
        (*data).selflag = selflag::SEL_LINE;
        (*data).dx = (*data).cx;
        (*data).dy = (*data).backing.grid.hsize + (*data).cy - (*data).oy;

        window_copy_cursor_start_of_line(wme);
        (*data).selrx = (*data).cx;
        (*data).selry = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        (*data).endselry = (*data).selry;
        window_copy_start_selection(wme);
        window_copy_cursor_end_of_line(wme);
        (*data).endselry = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        (*data).endselrx = window_copy_find_length(wme, (*data).endselry);
        // The line itself counts as the first of the prefix.
        while np > 1 {
            window_copy_cursor_down(wme, 0);
            window_copy_cursor_end_of_line(wme);
            np -= 1;
        }

        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_cmd_select_word(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let session_options: *mut options = (*(*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut())).options;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        // u_int px, py, nextx, nexty;

        (*data).lineflag = line_sel::LINE_SEL_LEFT_RIGHT;
        (*data).rectflag = false;
        (*data).selflag = selflag::SEL_WORD;
        (*data).dx = (*data).cx;
        (*data).dy = (*data).backing.grid.hsize + (*data).cy - (*data).oy;

        (*data).separators =
            Some(CStr::from_ptr(options_get_string_(session_options, "word-separators").cast()).to_owned());
        window_copy_cursor_previous_word(wme, window_copy_separators((*data).separators.as_deref()), 0);
        let px = (*data).cx;
        let py = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        (*data).selrx = px;
        (*data).selry = py;
        window_copy_start_selection(wme);

        // Handle single character words.
        let mut nextx = px + 1;
        let mut nexty = py;
        if (*data).backing.grid.get_line(nexty)
            .flags
            .intersects(GridLineFlag::WRAPPED)
            && nextx > (*data).backing.grid.sx - 1
        {
            nextx = 0;
            nexty += 1;
        }
        if px >= window_copy_find_length(wme, py)
            || !window_copy_in_set(wme, nextx, nexty, WHITESPACE)
        {
            window_copy_cursor_next_word_end(wme, window_copy_separators((*data).separators.as_deref()), 1);
        } else {
            window_copy_update_cursor(wme, px, (*data).cy);
            if window_copy_update_selection(wme, 1, 1) != 0 {
                window_copy_redraw_lines(wme, (*data).cy, 1);
            }
        }
        (*data).endselrx = (*data).cx;
        (*data).endselry = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        if (*data).dy > (*data).endselry {
            (*data).dy = (*data).endselry;
            (*data).dx = (*data).endselrx;
        } else if (*data).dx > (*data).endselrx {
            (*data).dx = (*data).endselrx;
        }

        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_cmd_set_mark(cs: *mut window_copy_cmd_state) -> window_copy_cmd_action {
    unsafe {
        let data: *mut window_copy_mode_data = (*(*cs).wme).data.cast();

        (*data).mx = (*data).cx;
        (*data).my = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        (*data).showmark = true;
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_cmd_start_of_line(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        window_copy_cursor_start_of_line((*cs).wme);
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_top_line(cs: *mut window_copy_cmd_state) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        (*data).cx = 0;
        (*data).cy = 0;

        window_copy_update_selection(wme, 1, 0);
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_cmd_copy_pipe_no_clear(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let c: *mut client = (*cs).c.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let s: *mut session = (*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl: Option<WinlinkId> = (*cs).wl;
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let mut command = null_mut();
        let mut prefix = null_mut();
        let arg1 = args_string((*cs).args, 1);
        let arg2 = args_string((*cs).args, 2);

        if !arg2.is_null() {
            prefix = format_single_bytes(null_mut(), arg2, c, s, wl, wp);
        }

        if !s.is_null() && !arg1.is_null() && *arg1 != b'\0' {
            command = format_single_bytes(null_mut(), arg1, c, s, wl, wp);
        }
        window_copy_copy_pipe(wme, s, prefix, command);
        free_(command);

        free_(prefix);
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_copy_pipe(cs: *mut window_copy_cmd_state) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;

        window_copy_cmd_copy_pipe_no_clear(cs);
        window_copy_clear_selection(wme);
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_cmd_copy_pipe_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;

        window_copy_cmd_copy_pipe_no_clear(cs);
        window_copy_clear_selection(wme);
        window_copy_cmd_action::WINDOW_COPY_CMD_CANCEL
    }
}

pub unsafe fn window_copy_cmd_pipe_no_clear(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let c: *mut client = (*cs).c.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let s: *mut session = (*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl: Option<WinlinkId> = (*cs).wl;
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let mut command = null_mut();
        let arg1 = args_string((*cs).args, 1);

        if !s.is_null() && !arg1.is_null() && *arg1 != b'\0' {
            command = format_single_bytes(null_mut(), arg1, c, s, wl, wp);
        }
        window_copy_pipe(wme, s, command);
        free_(command);

        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_pipe(cs: *mut window_copy_cmd_state) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;

        window_copy_cmd_pipe_no_clear(cs);
        window_copy_clear_selection(wme);
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

pub unsafe fn window_copy_cmd_pipe_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;

        window_copy_cmd_pipe_no_clear(cs);
        window_copy_clear_selection(wme);
        window_copy_cmd_action::WINDOW_COPY_CMD_CANCEL
    }
}

pub unsafe fn window_copy_cmd_goto_line(cs: *mut window_copy_cmd_state) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let arg1 = args_string((*cs).args, 1);

        if *arg1 != b'\0' {
            window_copy_goto_line(wme, arg1);
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_jump_backward(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;
        let arg1 = args_string((*cs).args, 1);

        if *arg1 != b'\0' {
            (*data).jumptype = window_copy::WINDOW_COPY_JUMPBACKWARD;
            // Only the first character of the argument is the jump's.
            let chars = utf8_fromcstr(arg1);
            (*data).jumpchar = Some(*chars);
            free_(chars);
            while np != 0 {
                window_copy_cursor_jump_back(wme);
                np -= 1;
            }
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_jump_forward(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;
        let arg1 = args_string((*cs).args, 1);

        if *arg1 != b'\0' {
            (*data).jumptype = window_copy::WINDOW_COPY_JUMPFORWARD;
            // Only the first character of the argument is the jump's.
            let chars = utf8_fromcstr(arg1);
            (*data).jumpchar = Some(*chars);
            free_(chars);
            while np != 0 {
                window_copy_cursor_jump(wme);
                np -= 1;
            }
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_jump_to_backward(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;
        let arg1 = args_string((*cs).args, 1);

        if *arg1 != b'\0' {
            (*data).jumptype = window_copy::WINDOW_COPY_JUMPTOBACKWARD;
            // Only the first character of the argument is the jump's.
            let chars = utf8_fromcstr(arg1);
            (*data).jumpchar = Some(*chars);
            free_(chars);
            while np != 0 {
                window_copy_cursor_jump_to_back(wme);
                np -= 1;
            }
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_jump_to_forward(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;
        let arg1 = args_string((*cs).args, 1);

        if *arg1 != b'\0' {
            (*data).jumptype = window_copy::WINDOW_COPY_JUMPTOFORWARD;
            // Only the first character of the argument is the jump's.
            let chars = utf8_fromcstr(arg1);
            (*data).jumpchar = Some(*chars);
            free_(chars);
            while np != 0 {
                window_copy_cursor_jump_to(wme);
                np -= 1;
            }
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_jump_to_mark(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;

        window_copy_jump_to_mark(wme);
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_next_prompt(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let arg1 = args_string((*cs).args, 1);

        window_copy_cursor_prompt(wme, 1, arg1);
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_previous_prompt(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let arg1 = args_string((*cs).args, 1);

        window_copy_cursor_prompt(wme, 0, arg1);
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_search_backward(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        if !window_copy_expand_search_string(cs) {
            return window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING;
        }

        if (*data).searchstr.is_some() {
            (*data).searchtype = window_copy::WINDOW_COPY_SEARCHUP;
            (*data).searchregex = true;
            (*data).timeout = false;
            while np != 0 {
                window_copy_search_up(wme, 1);
                np -= 1;
            }
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_search_backward_text(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        if !window_copy_expand_search_string(cs) {
            return window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING;
        }

        if (*data).searchstr.is_some() {
            (*data).searchtype = window_copy::WINDOW_COPY_SEARCHUP;
            (*data).searchregex = false;
            (*data).timeout = false;
            while np != 0 {
                window_copy_search_up(wme, 0);
                np -= 1;
            }
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_search_forward(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        if !window_copy_expand_search_string(cs) {
            return window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING;
        }

        if (*data).searchstr.is_some() {
            (*data).searchtype = window_copy::WINDOW_COPY_SEARCHDOWN;
            (*data).searchregex = true;
            (*data).timeout = false;
            while np != 0 {
                window_copy_search_down(wme, 1);
                np -= 1;
            }
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_search_forward_text(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        if !window_copy_expand_search_string(cs) {
            return window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING;
        }

        if (*data).searchstr.is_some() {
            (*data).searchtype = window_copy::WINDOW_COPY_SEARCHDOWN;
            (*data).searchregex = false;
            (*data).timeout = false;
            while np != 0 {
                window_copy_search_down(wme, 0);
                np -= 1;
            }
        }
        window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING
    }
}

pub unsafe fn window_copy_cmd_search_backward_incremental(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut arg1 = args_string((*cs).args, 1);
        let ss = (*data).searchstr.clone();
        let mut action = window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING;

        (*data).timeout = false;

        // log_debug("%s: %s", __func__, arg1);

        let prefix = *arg1;
        arg1 = arg1.add(1);
        let arg1_str = std::ffi::CStr::from_ptr(arg1.cast()).to_string_lossy();
        if (*data).searchx == -1 || (*data).searchy == -1 {
            (*data).searchx = (*data).cx as i32;
            (*data).searchy = (*data).cy as i32;
            (*data).searcho = (*data).oy as i32;
        } else if ss.as_deref().is_some_and(|s| s != arg1_str.as_ref()) {
            (*data).cx = (*data).searchx as u32;
            (*data).cy = (*data).searchy as u32;
            (*data).oy = (*data).searcho as u32;
            action = window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW;
        }
        if *arg1 == b'\0' {
            window_copy_clear_marks(wme);
            return window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW;
        }
        let arg1_owned = arg1_str.into_owned();
        match prefix {
            b'=' | b'-' => {
                (*data).searchtype = window_copy::WINDOW_COPY_SEARCHUP;
                (*data).searchregex = false;
                (*data).searchstr = Some(arg1_owned);
                if !window_copy_search_up(wme, 0) {
                    window_copy_clear_marks(wme);
                    return window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW;
                }
            }
            b'+' => {
                (*data).searchtype = window_copy::WINDOW_COPY_SEARCHDOWN;
                (*data).searchregex = false;
                (*data).searchstr = Some(arg1_owned);
                if !window_copy_search_down(wme, 0) {
                    window_copy_clear_marks(wme);
                    return window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW;
                }
            }
            _ => (),
        }
        action
    }
}

pub unsafe fn window_copy_cmd_search_forward_incremental(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut arg1 = args_string((*cs).args, 1);
        let ss = (*data).searchstr.clone();
        let mut action = window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING;

        (*data).timeout = false;

        // log_debug("%s: %s", __func__, arg1);

        let prefix = *arg1;
        arg1 = arg1.add(1);
        let arg1_str = std::ffi::CStr::from_ptr(arg1.cast()).to_string_lossy();
        if (*data).searchx == -1 || (*data).searchy == -1 {
            (*data).searchx = (*data).cx as i32;
            (*data).searchy = (*data).cy as i32;
            (*data).searcho = (*data).oy as i32;
        } else if ss.as_deref().is_some_and(|s| s != arg1_str.as_ref()) {
            (*data).cx = (*data).searchx as u32;
            (*data).cy = (*data).searchy as u32;
            (*data).oy = (*data).searcho as u32;
            action = window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW;
        }
        if *arg1 == b'\0' {
            window_copy_clear_marks(wme);
            return window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW;
        }
        let arg1_owned = arg1_str.into_owned();
        match prefix {
            b'=' | b'+' => {
                (*data).searchtype = window_copy::WINDOW_COPY_SEARCHDOWN;
                (*data).searchregex = false;
                (*data).searchstr = Some(arg1_owned);
                if !window_copy_search_down(wme, 0) {
                    window_copy_clear_marks(wme);
                    return window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW;
                }
            }
            b'-' => {
                (*data).searchtype = window_copy::WINDOW_COPY_SEARCHUP;
                (*data).searchregex = false;
                (*data).searchstr = Some(arg1_owned);
                if !window_copy_search_up(wme, 0) {
                    window_copy_clear_marks(wme);
                    return window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW;
                }
            }
            _ => (),
        }
        action
    }
}

pub unsafe fn window_copy_cmd_refresh_from_pane(
    cs: *mut window_copy_cmd_state,
) -> window_copy_cmd_action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let wp: *mut window_pane = pane_ptr_from_id((*wme).swp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        if (*data).viewmode {
            return window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING;
        }

        // The assignment drops the screen the mode showed until now.
        (*data).backing = window_copy_clone_screen(
            &raw mut (*wp).term.base,
            &raw mut (*data).screen,
            null_mut(),
            null_mut(),
            ((*wme).swp != (*wme).wp) as i32,
        );

        window_copy_size_changed(wme);
        window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW
    }
}

struct window_copy_cmd_table_entry {
    command: &'static str,
    /// A read-only client may run it: it moves, scrolls or leaves, and
    /// copies nothing (3.8's `WINDOW_COPY_CMD_FLAG_READONLY`).
    readonly: bool,
    minargs: u32,
    maxargs: u32,
    clear: window_copy_cmd_clear,
    f: unsafe fn(*mut window_copy_cmd_state) -> window_copy_cmd_action,
}

static WINDOW_COPY_CMD_TABLE: [window_copy_cmd_table_entry; 85] = [
    window_copy_cmd_table_entry {
        command: "append-selection",
        readonly: false,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_append_selection,
    },
    window_copy_cmd_table_entry {
        command: "append-selection-and-cancel",
        readonly: false,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_append_selection_and_cancel,
    },
    window_copy_cmd_table_entry {
        command: "back-to-indentation",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_back_to_indentation,
    },
    window_copy_cmd_table_entry {
        command: "begin-selection",
        readonly: false,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_begin_selection,
    },
    window_copy_cmd_table_entry {
        command: "bottom-line",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_bottom_line,
    },
    window_copy_cmd_table_entry {
        command: "cancel",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_cancel,
    },
    window_copy_cmd_table_entry {
        command: "clear-selection",
        readonly: false,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_clear_selection,
    },
    window_copy_cmd_table_entry {
        command: "copy-end-of-line",
        readonly: false,
        minargs: 0,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_copy_end_of_line,
    },
    window_copy_cmd_table_entry {
        command: "copy-end-of-line-and-cancel",
        readonly: false,
        minargs: 0,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_copy_end_of_line_and_cancel,
    },
    window_copy_cmd_table_entry {
        command: "copy-pipe-end-of-line",
        readonly: false,
        minargs: 0,
        maxargs: 2,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_copy_pipe_end_of_line,
    },
    window_copy_cmd_table_entry {
        command: "copy-pipe-end-of-line-and-cancel",
        readonly: false,
        minargs: 0,
        maxargs: 2,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_copy_pipe_end_of_line_and_cancel,
    },
    window_copy_cmd_table_entry {
        command: "copy-line",
        readonly: false,
        minargs: 0,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_copy_line,
    },
    window_copy_cmd_table_entry {
        command: "copy-line-and-cancel",
        readonly: false,
        minargs: 0,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_copy_line_and_cancel,
    },
    window_copy_cmd_table_entry {
        command: "copy-pipe-line",
        readonly: false,
        minargs: 0,
        maxargs: 2,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_copy_pipe_line,
    },
    window_copy_cmd_table_entry {
        command: "copy-pipe-line-and-cancel",
        readonly: false,
        minargs: 0,
        maxargs: 2,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_copy_pipe_line_and_cancel,
    },
    window_copy_cmd_table_entry {
        command: "copy-pipe-no-clear",
        readonly: false,
        minargs: 0,
        maxargs: 2,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_NEVER,
        f: window_copy_cmd_copy_pipe_no_clear,
    },
    window_copy_cmd_table_entry {
        command: "copy-pipe",
        readonly: false,
        minargs: 0,
        maxargs: 2,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_copy_pipe,
    },
    window_copy_cmd_table_entry {
        command: "copy-pipe-and-cancel",
        readonly: false,
        minargs: 0,
        maxargs: 2,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_copy_pipe_and_cancel,
    },
    window_copy_cmd_table_entry {
        command: "copy-selection-no-clear",
        readonly: false,
        minargs: 0,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_NEVER,
        f: window_copy_cmd_copy_selection_no_clear,
    },
    window_copy_cmd_table_entry {
        command: "copy-selection",
        readonly: false,
        minargs: 0,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_copy_selection,
    },
    window_copy_cmd_table_entry {
        command: "copy-selection-and-cancel",
        readonly: false,
        minargs: 0,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_copy_selection_and_cancel,
    },
    window_copy_cmd_table_entry {
        command: "cursor-down",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_cursor_down,
    },
    window_copy_cmd_table_entry {
        command: "cursor-down-and-cancel",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_cursor_down_and_cancel,
    },
    window_copy_cmd_table_entry {
        command: "cursor-left",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_cursor_left,
    },
    window_copy_cmd_table_entry {
        command: "cursor-right",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_cursor_right,
    },
    window_copy_cmd_table_entry {
        command: "cursor-up",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_cursor_up,
    },
    window_copy_cmd_table_entry {
        command: "end-of-line",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_end_of_line,
    },
    window_copy_cmd_table_entry {
        command: "goto-line",
        readonly: true,
        minargs: 1,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_goto_line,
    },
    window_copy_cmd_table_entry {
        command: "halfpage-down",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_halfpage_down,
    },
    window_copy_cmd_table_entry {
        command: "halfpage-down-and-cancel",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_halfpage_down_and_cancel,
    },
    window_copy_cmd_table_entry {
        command: "halfpage-up",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_halfpage_up,
    },
    window_copy_cmd_table_entry {
        command: "history-bottom",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_history_bottom,
    },
    window_copy_cmd_table_entry {
        command: "history-top",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_history_top,
    },
    window_copy_cmd_table_entry {
        command: "jump-again",
        readonly: false,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_jump_again,
    },
    window_copy_cmd_table_entry {
        command: "jump-backward",
        readonly: false,
        minargs: 1,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_jump_backward,
    },
    window_copy_cmd_table_entry {
        command: "jump-forward",
        readonly: false,
        minargs: 1,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_jump_forward,
    },
    window_copy_cmd_table_entry {
        command: "jump-reverse",
        readonly: false,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_jump_reverse,
    },
    window_copy_cmd_table_entry {
        command: "jump-to-backward",
        readonly: false,
        minargs: 1,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_jump_to_backward,
    },
    window_copy_cmd_table_entry {
        command: "jump-to-forward",
        readonly: false,
        minargs: 1,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_jump_to_forward,
    },
    window_copy_cmd_table_entry {
        command: "jump-to-mark",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_jump_to_mark,
    },
    window_copy_cmd_table_entry {
        command: "next-prompt",
        readonly: true,
        minargs: 0,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_next_prompt,
    },
    window_copy_cmd_table_entry {
        command: "previous-prompt",
        readonly: true,
        minargs: 0,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_previous_prompt,
    },
    window_copy_cmd_table_entry {
        command: "middle-line",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_middle_line,
    },
    window_copy_cmd_table_entry {
        command: "next-matching-bracket",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_next_matching_bracket,
    },
    window_copy_cmd_table_entry {
        command: "next-paragraph",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_next_paragraph,
    },
    window_copy_cmd_table_entry {
        command: "next-space",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_next_space,
    },
    window_copy_cmd_table_entry {
        command: "next-space-end",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_next_space_end,
    },
    window_copy_cmd_table_entry {
        command: "next-word",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_next_word,
    },
    window_copy_cmd_table_entry {
        command: "next-word-end",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_next_word_end,
    },
    window_copy_cmd_table_entry {
        command: "other-end",
        readonly: false,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_other_end,
    },
    window_copy_cmd_table_entry {
        command: "page-down",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_page_down,
    },
    window_copy_cmd_table_entry {
        command: "page-down-and-cancel",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_page_down_and_cancel,
    },
    window_copy_cmd_table_entry {
        command: "page-up",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_page_up,
    },
    window_copy_cmd_table_entry {
        command: "pipe-no-clear",
        readonly: false,
        minargs: 0,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_NEVER,
        f: window_copy_cmd_pipe_no_clear,
    },
    window_copy_cmd_table_entry {
        command: "pipe",
        readonly: false,
        minargs: 0,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_pipe,
    },
    window_copy_cmd_table_entry {
        command: "pipe-and-cancel",
        readonly: false,
        minargs: 0,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_pipe_and_cancel,
    },
    window_copy_cmd_table_entry {
        command: "previous-matching-bracket",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_previous_matching_bracket,
    },
    window_copy_cmd_table_entry {
        command: "previous-paragraph",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_previous_paragraph,
    },
    window_copy_cmd_table_entry {
        command: "previous-space",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_previous_space,
    },
    window_copy_cmd_table_entry {
        command: "previous-word",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_previous_word,
    },
    window_copy_cmd_table_entry {
        command: "rectangle-on",
        readonly: false,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_rectangle_on,
    },
    window_copy_cmd_table_entry {
        command: "rectangle-off",
        readonly: false,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_rectangle_off,
    },
    window_copy_cmd_table_entry {
        command: "rectangle-toggle",
        readonly: false,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_rectangle_toggle,
    },
    window_copy_cmd_table_entry {
        command: "refresh-from-pane",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_refresh_from_pane,
    },
    window_copy_cmd_table_entry {
        command: "scroll-bottom",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_scroll_bottom,
    },
    window_copy_cmd_table_entry {
        command: "scroll-down",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_scroll_down,
    },
    window_copy_cmd_table_entry {
        command: "scroll-down-and-cancel",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_scroll_down_and_cancel,
    },
    window_copy_cmd_table_entry {
        command: "scroll-middle",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_scroll_middle,
    },
    window_copy_cmd_table_entry {
        command: "scroll-top",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_scroll_top,
    },
    window_copy_cmd_table_entry {
        command: "scroll-up",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_scroll_up,
    },
    window_copy_cmd_table_entry {
        command: "search-again",
        readonly: false,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_search_again,
    },
    window_copy_cmd_table_entry {
        command: "search-backward",
        readonly: false,
        minargs: 0,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_search_backward,
    },
    window_copy_cmd_table_entry {
        command: "search-backward-text",
        readonly: false,
        minargs: 0,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_search_backward_text,
    },
    window_copy_cmd_table_entry {
        command: "search-backward-incremental",
        readonly: false,
        minargs: 1,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_search_backward_incremental,
    },
    window_copy_cmd_table_entry {
        command: "search-forward",
        readonly: false,
        minargs: 0,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_search_forward,
    },
    window_copy_cmd_table_entry {
        command: "search-forward-text",
        readonly: false,
        minargs: 0,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_search_forward_text,
    },
    window_copy_cmd_table_entry {
        command: "search-forward-incremental",
        readonly: false,
        minargs: 1,
        maxargs: 1,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_search_forward_incremental,
    },
    window_copy_cmd_table_entry {
        command: "search-reverse",
        readonly: false,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_search_reverse,
    },
    window_copy_cmd_table_entry {
        command: "select-line",
        readonly: false,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_select_line,
    },
    window_copy_cmd_table_entry {
        command: "select-word",
        readonly: false,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_select_word,
    },
    window_copy_cmd_table_entry {
        command: "set-mark",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_set_mark,
    },
    window_copy_cmd_table_entry {
        command: "start-of-line",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_start_of_line,
    },
    window_copy_cmd_table_entry {
        command: "stop-selection",
        readonly: false,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_ALWAYS,
        f: window_copy_cmd_stop_selection,
    },
    window_copy_cmd_table_entry {
        command: "toggle-position",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_NEVER,
        f: window_copy_cmd_toggle_position,
    },
    window_copy_cmd_table_entry {
        command: "top-line",
        readonly: true,
        minargs: 0,
        maxargs: 0,
        clear: window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY,
        f: window_copy_cmd_top_line,
    },
];

pub unsafe fn window_copy_command(
    wme: NonNull<window_mode_entry>,
    c: *mut client,
    s: *mut session,
    wl: Option<WinlinkId>,
    args: *mut args,
    m: *mut mouse_event,
) {
    unsafe {
        let wme = wme.as_ptr();
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut clear = window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_NEVER;
        let count = args_count(args);

        if count == 0 {
            return;
        }
        let command = args_string(args, 0);

        if !m.is_null() && (*m).valid && !MOUSE_WHEEL((*m).report.b) {
            window_copy_move_mouse(m);
        }

        let mut cs = window_copy_cmd_state {
            wme,
            args,
            m,
            c: if c.is_null() { None } else { Some((*c).id) },
            s: if s.is_null() { None } else { Some(SessionId((*s).id)) },
            wl,
        };

        let mut action = window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING;
        for window_copy_cmd_table_i in &WINDOW_COPY_CMD_TABLE {
            if libc::streq_(command, window_copy_cmd_table_i.command) {
                if !c.is_null()
                    && (*c).flags.intersects(client_flag::READONLY)
                    && !window_copy_cmd_table_i.readonly
                {
                    status_message_set!(c, -1, 1, false, false, "client is read-only");
                    return;
                }
                if count - 1 < window_copy_cmd_table_i.minargs
                    || count - 1 > window_copy_cmd_table_i.maxargs
                {
                    break;
                }
                clear = window_copy_cmd_table_i.clear;
                action = (window_copy_cmd_table_i.f)(&raw mut cs);
                break;
            }
        }

        if libc::strncmp(command, c!("search-"), 7) != 0 && (*data).searchmark.is_some() {
            let keys = modekey::try_from(options_get_number_(
                (*window_pane_window(pane_ptr_from_id((*wme).wp))).options,
                "mode-keys",
            ) as i32);
            if clear == window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_EMACS_ONLY
                && keys == Ok(modekey::MODEKEY_VI)
            {
                clear = window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_NEVER;
            }
            if clear != window_copy_cmd_clear::WINDOW_COPY_CMD_CLEAR_NEVER {
                window_copy_clear_marks(wme);
                (*data).searchx = -1;
                (*data).searchy = -1;
            }
            if action == window_copy_cmd_action::WINDOW_COPY_CMD_NOTHING {
                action = window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW;
            }
        }
        (*wme).prefix = 1;

        if action == window_copy_cmd_action::WINDOW_COPY_CMD_CANCEL {
            window_pane_reset_mode(pane_ptr_from_id((*wme).wp));
        } else if action == window_copy_cmd_action::WINDOW_COPY_CMD_REDRAW {
            window_copy_redraw_screen(wme);
        }
    }
}

pub unsafe fn window_copy_scroll_to(
    wme: *mut window_mode_entry,
    px: u32,
    py: u32,
    no_redraw: bool,
) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let gd: *mut Grid = &raw mut *(*data).backing.grid;

        (*data).cx = px;

        if py >= (*gd).hsize - (*data).oy && py < (*gd).hsize - (*data).oy + (*gd).sy {
            (*data).cy = py - ((*gd).hsize - (*data).oy);
        } else {
            let gap = (*gd).sy / 4;
            let offset;
            if py < (*gd).sy {
                offset = 0;
                (*data).cy = py;
            } else if py > (*gd).hsize + (*gd).sy - gap {
                offset = (*gd).hsize;
                (*data).cy = py - (*gd).hsize;
            } else {
                offset = py + gap - (*gd).sy;
                (*data).cy = py - offset;
            }
            (*data).oy = (*gd).hsize - offset;
        }

        if !no_redraw && (*data).searchmark.is_some() && !(*data).timeout {
            window_copy_search_marks(wme, null_mut(), (*data).searchregex as i32, 1);
        }
        window_copy_update_selection(wme, 1, 0);
        if !no_redraw {
            window_copy_redraw_screen(wme);
        }
    }
}

pub unsafe fn window_copy_search_compare(
    gd: *mut Grid,
    px: u32,
    py: u32,
    sgd: *mut Grid,
    spx: u32,
    cis: i32,
) -> bool {
    unsafe {
        let gc: GridCell = (*gd).get_cell(px, py);
        let ud = &raw const gc.data;
        let sgc: GridCell = (*sgd).get_cell(spx, 0);
        let sud = &raw const sgc.data;

        // A tab in the text to search for is a cell that holds the tab
        // byte. It matches a tab cell, whatever its width.
        if (*sud).data[0] == b'\t' && (*sud).size == 1 && gc.flags.intersects(GridFlag::TAB) {
            return true;
        }

        if (*ud).size != (*sud).size || (*ud).width != (*sud).width {
            return false;
        }

        if cis != 0 && (*ud).size == 1 {
            return (*ud).data[0].to_ascii_lowercase() == (*sud).data[0];
        }

        libc::memcmp(
            (&raw const (*ud).data).cast(),
            (&raw const (*sud).data).cast(),
            (*ud).size as usize,
        ) == 0
    }
}

pub unsafe fn window_copy_search_lr(
    gd: *mut Grid,
    sgd: *mut Grid,
    ppx: *mut u32,
    py: u32,
    first: u32,
    last: u32,
    cis: i32,
) -> bool {
    unsafe {
        let mut gl: *mut GridLine;

        let endline = (*gd).hsize + (*gd).sy - 1;
        for ax in first..last {
            // C-style: bx ends at sgd.sx on full match, otherwise stops early.
            let mut bx: u32 = 0;
            // The columns of tabs matched so far beyond one each: a tab
            // is one cell of the text to search for and several here.
            let mut padding: u32 = 0;
            while bx < (*sgd).sx {
                let mut px = ax + bx + padding;
                let mut pywrap = py;
                // Wrap line.
                while px >= (*gd).sx && pywrap < endline {
                    gl = (*gd).get_line(pywrap);
                    if !(*gl).flags.intersects(GridLineFlag::WRAPPED) {
                        break;
                    }
                    px -= (*gd).sx;
                    pywrap += 1;
                }
                // We have run off the end of the Grid.
                if px.wrapping_sub(padding) >= (*gd).sx {
                    break;
                }
                let gc = (*gd).get_cell(px, pywrap);
                if gc.flags.intersects(GridFlag::TAB) {
                    padding += u32::from(gc.data.width).saturating_sub(1);
                }
                if !window_copy_search_compare(gd, px, pywrap, sgd, bx, cis) {
                    break;
                }
                bx += 1;
            }
            if bx == (*sgd).sx {
                *ppx = ax;
                return true;
            }
        }
        false
    }
}

pub unsafe fn window_copy_search_rl(
    gd: *mut Grid,
    sgd: *mut Grid,
    ppx: *mut u32,
    py: u32,
    first: u32,
    last: u32,
    cis: i32,
) -> bool {
    unsafe {
        let mut gl: *mut GridLine;
        let endline = (*gd).hsize + (*gd).sy - 1;

        let mut ax = last;
        while ax > first {
            // C-style: bx ends at sgd.sx on full match, otherwise stops early.
            let mut bx: u32 = 0;
            // The columns of tabs matched so far beyond one each: a tab
            // is one cell of the text to search for and several here.
            let mut padding: u32 = 0;
            while bx < (*sgd).sx {
                let mut px = ax - 1 + bx + padding;
                let mut pywrap = py;
                // Wrap line.
                while px >= (*gd).sx && pywrap < endline {
                    gl = (*gd).get_line(pywrap);
                    if !(*gl).flags.intersects(GridLineFlag::WRAPPED) {
                        break;
                    }
                    px -= (*gd).sx;
                    pywrap += 1;
                }
                // We have run off the end of the Grid.
                if px.wrapping_sub(padding) >= (*gd).sx {
                    break;
                }
                let gc = (*gd).get_cell(px, pywrap);
                if gc.flags.intersects(GridFlag::TAB) {
                    padding += u32::from(gc.data.width).saturating_sub(1);
                }
                if !window_copy_search_compare(gd, px, pywrap, sgd, bx, cis) {
                    break;
                }
                bx += 1;
            }
            if bx == (*sgd).sx {
                *ppx = ax - 1;
                return true;
            }
            ax -= 1;
        }
        false
    }
}

pub unsafe fn window_copy_search_lr_regex(
    gd: *mut Grid,
    ppx: *mut u32,
    psx: *mut u32,
    py: u32,
    first: u32,
    last: u32,
    reg: &Regex,
) -> bool {
    unsafe {
        let mut not_bol = false;
        let mut size: u32 = 1;
        // u_int endline, foundx, foundy, len, pywrap, size = 1;
        // char *buf;
        // struct GridLine *gl;

        // This can happen during search if the last match was the last
        // character on a line.
        if first >= last {
            return false;
        }

        // Set flags for regex search.
        if first != 0 {
            not_bol = true;
        }

        // Need to look at the entire string.
        let mut buf = xmalloc(size as usize).cast::<u8>().as_ptr();
        *buf = b'\0';
        buf = window_copy_stringify(gd, py, first, (*gd).sx, buf, &raw mut size);
        let mut len = (*gd).sx - first;
        let endline = (*gd).hsize + (*gd).sy - 1;
        let mut pywrap = py;
        while !buf.is_null() && pywrap <= endline && len < WINDOW_COPY_SEARCH_MAX_LINE {
            let gl = (*gd).get_line(pywrap);
            if !gl.flags.intersects(GridLineFlag::WRAPPED) {
                break;
            }
            pywrap += 1;
            buf = window_copy_stringify(gd, pywrap, 0, (*gd).sx, buf, &raw mut size);
            len += (*gd).sx;
        }

        if let Some(m) = reg.find(CStr::from_ptr(buf.cast()), not_bol)
            && m.0 != m.1
        {
            let regmatch = m;
            let mut foundx = first;
            let mut foundy = py;
            window_copy_cstrtocellpos(
                gd,
                len,
                &raw mut foundx,
                &raw mut foundy,
                buf.add(regmatch.0),
            );
            if foundy == py && foundx < last {
                *ppx = foundx;
                len -= foundx - first;
                window_copy_cstrtocellpos(
                    gd,
                    len,
                    &raw mut foundx,
                    &raw mut foundy,
                    buf.add(regmatch.1),
                );
                *psx = foundx;
                while foundy > py {
                    *psx += (*gd).sx;
                    foundy -= 1;
                }
                *psx -= *ppx;
                free_(buf);
                return true;
            }
        }

        free_(buf);
        *ppx = 0;
        *psx = 0;
        false
    }
}

pub unsafe fn window_copy_search_rl_regex(
    gd: *mut Grid,
    ppx: *mut u32,
    psx: *mut u32,
    py: u32,
    first: u32,
    last: u32,
    reg: &Regex,
) -> bool {
    unsafe {
        let mut not_bol = false;
        let mut size: u32 = 1;

        // Set flags for regex search.
        if first != 0 {
            not_bol = true;
        }

        // Need to look at the entire string.
        let mut buf = xmalloc(size as usize).cast::<u8>().as_ptr();
        *buf = b'\0';
        buf = window_copy_stringify(gd, py, first, (*gd).sx, buf, &raw mut size);
        let mut len = (*gd).sx - first;
        let endline = (*gd).hsize + (*gd).sy - 1;
        let mut pywrap = py;
        while !buf.is_null() && pywrap <= endline && len < WINDOW_COPY_SEARCH_MAX_LINE {
            let gl = (*gd).get_line(pywrap);
            if !gl.flags.intersects(GridLineFlag::WRAPPED) {
                break;
            }
            pywrap += 1;
            buf = window_copy_stringify(gd, pywrap, 0, (*gd).sx, buf, &raw mut size);
            len += (*gd).sx;
        }

        if window_copy_last_regex(gd, py, first, last, len, ppx, psx, buf, reg, not_bol) {
            free_(buf);
            return true;
        }

        free_(buf);
        *ppx = 0;
        *psx = 0;
        false
    }
}

pub unsafe fn window_copy_cellstring(
    gl: &GridLine,
    px: u32,
    size: *mut usize,
    allocated: *mut i32,
) -> *mut u8 {
    unsafe {
        if px as usize >= gl.celldata.len() {
            *size = 1;
            *allocated = 0;
            return c!(" ") as *mut u8; // TODO think of a better type-safe way to represent returning a MaybeAllocated type
        }

        let gce = &gl.celldata[px as usize];
        if gce.flags.intersects(GridFlag::PADDING) {
            *size = 0;
            *allocated = 0;
            return null_mut();
        }
        if !gce.flags.intersects(GridFlag::EXTENDED) {
            *size = 1;
            *allocated = 0;
            return (&raw const gce.union_.data.data).cast::<u8>() as *mut u8;
        }
        // A tab cell is a tab in the text a regex runs over.
        if gce.flags.intersects(GridFlag::TAB) {
            *size = 1;
            *allocated = 0;
            return c!("\t") as *mut u8;
        }

        let ud = Utf8Data::from_char(gl.extddata[gce.union_.offset as usize].data);
        if ud.size == 0 {
            *size = 0;
            *allocated = 0;
            return null_mut();
        }
        *size = ud.size as usize;
        *allocated = 1;

        let copy: *mut u8 = xmalloc(ud.size as usize).as_ptr().cast();
        libc::memcpy(copy.cast(), (&raw const ud.data).cast(), ud.size as usize);
        copy
    }
}

/// Find last match in given range.
pub unsafe fn window_copy_last_regex(
    gd: *mut Grid,
    py: u32,
    first: u32,
    last: u32,
    mut len: u32,
    ppx: *mut u32,
    psx: *mut u32,
    buf: *const u8,
    preg: &Regex,
    not_bol: bool,
) -> bool {
    unsafe {
        let mut px = 0;
        let mut savepx = 0;
        let mut savesx = 0;

        let mut foundx = first;
        let mut foundy = py;
        let mut oldx = first;
        while let Some(m) = preg.find(CStr::from_ptr(buf.add(px).cast()), not_bol) {
            let regmatch = m;
            if regmatch.0 == regmatch.1 {
                break;
            }
            window_copy_cstrtocellpos(
                gd,
                len,
                &raw mut foundx,
                &raw mut foundy,
                buf.add(px + regmatch.0),
            );
            if foundy > py || foundx >= last {
                break;
            }
            len -= foundx - oldx;
            savepx = foundx;
            window_copy_cstrtocellpos(
                gd,
                len,
                &raw mut foundx,
                &raw mut foundy,
                buf.add(px + regmatch.1),
            );
            if foundy > py || foundx >= last {
                *ppx = savepx;
                *psx = foundx;
                while foundy > py {
                    *psx += (*gd).sx;
                    foundy -= 1;
                }
                *psx -= *ppx;
                return true;
            } else {
                savesx = foundx - savepx;
                len -= savesx;
                oldx = foundx;
            }
            px += regmatch.1;
        }

        if savesx > 0 {
            *ppx = savepx;
            *psx = savesx;
            true
        } else {
            *ppx = 0;
            *psx = 0;
            false
        }
    }
}

/// Stringify line and append to input buffer. Caller frees.
pub unsafe fn window_copy_stringify(
    gd: *mut Grid,
    py: u32,
    first: u32,
    last: u32,
    mut buf: *mut u8,
    size: *mut u32,
) -> *mut u8 {
    unsafe {
        let mut newsize = *size;

        let mut bufsize: usize = 1024;
        let mut dlen: usize = 0;
        let mut allocated = 0;

        while bufsize < newsize as usize {
            bufsize *= 2;
        }
        buf = xrealloc(buf.cast(), bufsize).as_ptr().cast();

        let Some(gl) = (*gd).peek_line(py) else {
            return buf;
        };
        let mut bx = *size - 1;
        for ax in first..last {
            let d = window_copy_cellstring(gl, ax, &raw mut dlen, &raw mut allocated);
            newsize += dlen as u32;
            while bufsize < newsize as usize {
                bufsize *= 2;
                buf = xrealloc(buf.cast(), bufsize).as_ptr().cast();
            }
            if dlen == 1 {
                *buf.add(bx as usize) = *d;
                bx += 1;
            } else {
                libc::memcpy(buf.add(bx as usize).cast(), d.cast(), dlen);
                bx += dlen as u32;
            }
            if allocated != 0 {
                free_(d);
            }
        }
        *buf.add(newsize as usize - 1) = b'\0';

        *size = newsize;
        buf
    }
}

/// Map start of C string containing UTF-8 data to Grid cell position.
pub unsafe fn window_copy_cstrtocellpos(
    gd: *mut Grid,
    ncells: u32,
    ppx: *mut u32,
    ppy: *mut u32,
    str: *const u8,
) {
    unsafe {
        let mut match_: i32;

        struct Cell {
            d: *const u8,
            dlen: usize,
            allocated: i32,
        }

        // Populate the array of cell data.
        let mut cells: Vec<Cell> = Vec::with_capacity(ncells as usize);
        let mut px = *ppx;
        let mut pywrap = *ppy;
        let Some(mut gl) = (*gd).peek_line(pywrap) else {
            return;
        };
        for _ in 0..ncells {
            let mut dlen: usize = 0;
            let mut allocated: i32 = 0;
            let d = window_copy_cellstring(gl, px, &raw mut dlen, &raw mut allocated);
            cells.push(Cell { d, dlen, allocated });
            px += 1;
            if px == (*gd).sx {
                px = 0;
                pywrap += 1;
                let Some(new_gl) = (*gd).peek_line(pywrap) else {
                    break;
                };
                gl = new_gl;
            }
        }
        // The grid may end before ncells cells were read (3.8 sets the
        // count to the cells filled).
        let ncells = cells.len() as u32;

        // Locate starting cell.
        let mut cell = 0u32;
        let len = strlen(str) as u32;
        while cell < ncells {
            let mut ccell = cell;
            let mut pos = 0;
            match_ = 1;
            while ccell < ncells {
                if *str.add(pos) == b'\0' {
                    match_ = 0;
                    break;
                }
                let d = cells[ccell as usize].d;
                let mut dlen = cells[ccell as usize].dlen;
                if dlen == 1 {
                    if *str.add(pos) != *d {
                        match_ = 0;
                        break;
                    }
                    pos += 1;
                } else {
                    if dlen > len as usize - pos {
                        dlen = len as usize - pos;
                    }
                    if memcmp(str.add(pos).cast(), d.cast(), dlen) != 0 {
                        match_ = 0;
                        break;
                    }
                    pos += dlen;
                }
                ccell += 1;
            }
            if match_ != 0 {
                break;
            }
            cell += 1;
        }

        // If not found this will be one past the end.
        px = *ppx + cell;
        pywrap = *ppy;
        while px >= (*gd).sx {
            px -= (*gd).sx;
            pywrap += 1;
        }

        *ppx = px;
        *ppy = pywrap;

        // Free cell data.
        for cell in &cells {
            if cell.allocated != 0 {
                free_(cell.d as *mut c_void);
            } // TODO cast away const
        }
        // Vec automatically deallocates when dropped
    }
}

pub unsafe fn window_copy_move_left(s: *mut screen, fx: *mut u32, fy: *mut u32, wrapflag: i32) {
    unsafe {
        if *fx == 0 {
            // left
            if *fy == 0 {
                // top
                if wrapflag != 0 {
                    *fx = screen_size_x(s) - 1;
                    *fy = screen_hsize(s) + screen_size_y(s) - 1;
                }
                return;
            }
            *fx = screen_size_x(s) - 1;
            *fy -= 1;
        } else {
            *fx -= 1;
        }
    }
}

pub unsafe fn window_copy_move_right(s: *mut screen, fx: *mut u32, fy: *mut u32, wrapflag: i32) {
    unsafe {
        if *fx == screen_size_x(s) - 1 {
            // right
            if *fy == screen_hsize(s) + screen_size_y(s) - 1 {
                // bottom
                if wrapflag != 0 {
                    *fx = 0;
                    *fy = 0;
                }
                return;
            }
            *fx = 0;
            *fy += 1;
        } else {
            *fx += 1;
        }
    }
}

pub unsafe fn window_copy_is_lowercase(mut ptr: *const u8) -> bool {
    unsafe {
        while *ptr != b'\0' {
            if *ptr != (*ptr).to_ascii_lowercase() {
                return false;
            }
            ptr = ptr.add(1);
        }
        true
    }
}

// Handle backward wrapped regex searches with overlapping matches. In this case
// find the longest overlapping match from previous wrapped lines.

pub unsafe fn window_copy_search_back_overlap(
    gd: *mut Grid,
    preg: &Regex,
    ppx: *mut u32,
    psx: *mut u32,
    ppy: *mut u32,
    endline: u32,
) {
    unsafe {
        let mut sx = 0;

        let mut found = true;

        let mut oldendx = *ppx + *psx;
        let mut oldendy = *ppy - 1;
        while oldendx > (*gd).sx - 1 {
            oldendx -= (*gd).sx;
            oldendy += 1;
        }
        let mut endx = oldendx;
        let mut endy = oldendy;
        let mut px = *ppx;
        let mut py = *ppy;
        while found
            && px == 0
            && py - 1 > endline
            && (*gd).get_line(py - 2)
                .flags
                .intersects(GridLineFlag::WRAPPED)
            && endx == oldendx
            && endy == oldendy
        {
            py -= 1;
            found = window_copy_search_rl_regex(
                gd,
                &raw mut px,
                &raw mut sx,
                py - 1,
                0,
                (*gd).sx,
                preg,
            );
            if found {
                endx = px + sx;
                endy = py - 1;
                while endx > (*gd).sx - 1 {
                    endx -= (*gd).sx;
                    endy += 1;
                }
                if endx == oldendx && endy == oldendy {
                    *ppx = px;
                    *ppy = py;
                }
            }
        }
    }
}

// Search for text stored in sgd starting from position fx,fy up to endline. If
// found, jump to it. If cis then ignore case. The direction is 0 for searching
// up, down otherwise. If wrap then go to begin/end of Grid and try again if
// not found.
pub unsafe fn window_copy_search_jump(
    wme: *mut window_mode_entry,
    gd: *mut Grid,
    sgd: *mut Grid,
    mut fx: u32,
    fy: u32,
    endline: u32,
    cis: i32,
    wrap: i32,
    direction: i32,
    regex: i32,
) -> bool {
    unsafe {
        let mut px = 0;
        let mut sx = 0;
        let mut ssize: u32 = 1;
        let mut found = false;
        let mut cflags = libc::REG_EXTENDED;
        let mut reg: Option<Regex> = None;

        if regex != 0 {
            let mut sbuf: *mut u8 = xmalloc(ssize as usize).as_ptr().cast();
            *sbuf = b'\0';
            sbuf = window_copy_stringify(sgd, 0, 0, (*sgd).sx, sbuf, &raw mut ssize);
            if cis != 0 {
                cflags |= REG_ICASE;
            }
            reg = Regex::new(CStr::from_ptr(sbuf.cast()), cflags);
                if reg.is_none() {
                free_(sbuf);
                return false;
            }
            free_(sbuf);
        }

        let mut i = 0;
        if direction != 0 {
            for i_ in fy..=endline {
                i = i_;

                if regex != 0 {
                    found = window_copy_search_lr_regex(
                        gd,
                        &raw mut px,
                        &raw mut sx,
                        i,
                        fx,
                        (*gd).sx,
                        reg.as_ref().expect("compiled above"),
                    );
                } else {
                    found = window_copy_search_lr(gd, sgd, &raw mut px, i, fx, (*gd).sx, cis);
                }
                if found {
                    break;
                }
                fx = 0;
            }
        } else {
            i = fy + 1;
            while endline < i {
                if regex != 0 {
                    found = window_copy_search_rl_regex(
                        gd,
                        &raw mut px,
                        &raw mut sx,
                        i - 1,
                        0,
                        fx + 1,
                        reg.as_ref().expect("compiled above"),
                    );
                    if found {
                        window_copy_search_back_overlap(
                            gd,
                            reg.as_ref().expect("compiled above"),
                            &raw mut px,
                            &raw mut sx,
                            &raw mut i,
                            endline,
                        );
                    }
                } else {
                    found = window_copy_search_rl(gd, sgd, &raw mut px, i - 1, 0, fx + 1, cis);
                }
                if found {
                    i -= 1;
                    break;
                }
                fx = (*gd).sx - 1;
                i -= 1;
            }
        }

        if found {
            window_copy_scroll_to(wme, px, i, true);
            return true;
        }
        if wrap != 0 {
            return window_copy_search_jump(
                wme,
                gd,
                sgd,
                if direction != 0 { 0 } else { (*gd).sx - 1 },
                if direction != 0 {
                    0
                } else {
                    (*gd).hsize + (*gd).sy - 1
                },
                fy,
                cis,
                0,
                direction,
                regex,
            );
        }
        false
    }
}

pub unsafe fn window_copy_move_after_search_mark(
    data: *mut window_copy_mode_data,
    fx: *mut u32,
    fy: *mut u32,
    wrapflag: i32,
) {
    unsafe {
        let s: *mut screen = &raw mut *(*data).backing;

        if let Ok(start) = window_copy_search_mark_at(data, *fx, *fy)
            && window_copy_mark((*data).searchmark.as_deref(), start as usize) != 0
        {
            while let Ok(at) = window_copy_search_mark_at(data, *fx, *fy) {
                if window_copy_mark((*data).searchmark.as_deref(), at as usize) != window_copy_mark((*data).searchmark.as_deref(), start as usize) {
                    break;
                }
                // Stop if not wrapping and at the end of the Grid.
                if wrapflag == 0
                    && *fx == screen_size_x(s) - 1
                    && *fy == screen_hsize(s) + screen_size_y(s) - 1
                {
                    break;
                }

                window_copy_move_right(s, fx, fy, wrapflag);
            }
        }
    }
}

/// Search in for text searchstr.
///
/// If direction is 0 then search up, otherwise down.
pub unsafe fn window_copy_search(
    wme: *mut window_mode_entry,
    direction: i32,
    mut regex: i32,
) -> bool {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut *(*data).backing;
        let mut ss = MaybeUninit::<screen>::uninit();
        let mut ctx = screen_write_ctx::new();
        let gd: *mut Grid = &raw mut *(*s).grid;
        // Build a CString of the search string for the C interop calls below
        // (strcspn, strlen via screen_write_strlen, etc).
        let str_owned: String = (*data).searchstr.clone().unwrap_or_default();
        let str_cstring = std::ffi::CString::new(str_owned.as_bytes()).unwrap_or_default();
        let str: *mut u8 = str_cstring.as_ptr() as *mut u8;
        let visible_only: i32;

        if regex != 0 && *str.add(libc::strcspn(str, c!("^$*+()?[].\\"))) == b'\0' {
            regex = 0;
        }

        (*data).searchdirection = direction;

        if (*data).timeout {
            return false;
        }

        if (*data).searchall || (*wp).searchstr.is_none() || (*wp).searchregex != regex {
            visible_only = 0;
            (*data).searchall = false;
        } else {
            visible_only = ((*wp).searchstr.as_deref() == Some(str_owned.as_str())) as i32;
        }
        if visible_only == 0 && (*data).searchmark.is_some() {
            window_copy_clear_marks(wme);
        }
        (*wp).searchstr = Some(str_owned);
        (*wp).searchregex = regex;

        let mut fx = (*data).cx;
        let mut fy = (*data).backing.grid.hsize - (*data).oy + (*data).cy;

        ss.write(screen::new(screen_write_strlen!("{}", _s(str)) as u32, 1, 0));
        let mut ss = ss.assume_init();
        screen_write_start(&raw mut ctx, &raw mut ss);
        screen_write_nputs!(
            &raw mut ctx,
            -1,
            &raw const GRID_DEFAULT_CELL,
            "{}",
            _s(str),
        );
        screen_write_stop(&raw mut ctx);

        let wrapflag = options_get_number_((*window_pane_window(wp)).options, "wrap-search") as i32;
        let cis = window_copy_is_lowercase(str) as i32;

        let keys =
            modekey::try_from(options_get_number_((*window_pane_window(wp)).options, "mode-keys") as i32);

        let endline = if direction != 0 {
            // Behave according to mode-keys. If it is emacs, search forward
            // leaves the cursor after the match. If it is vi, the cursor
            // remains at the beginning of the match, regardless of
            // direction, which means that we need to start the next search
            // after the term the cursor is currently on when searching
            // forward.
            if keys == Ok(modekey::MODEKEY_VI) {
                if (*data).searchmark.is_some() {
                    window_copy_move_after_search_mark(data, &raw mut fx, &raw mut fy, wrapflag);
                } else {
                    // When there are no search marks, start the
                    // search after the current cursor position.
                    window_copy_move_right(s, &raw mut fx, &raw mut fy, wrapflag);
                }
            }
            (*gd).hsize + (*gd).sy - 1
        } else {
            window_copy_move_left(s, &raw mut fx, &raw mut fy, wrapflag);
            0
        };

        let found = window_copy_search_jump(
            wme, gd, &raw mut *ss.grid, fx, fy, endline, cis, wrapflag, direction, regex,
        );
        if found {
            window_copy_search_marks(wme, &raw mut ss, regex, visible_only);
            fx = (*data).cx;
            fy = (*data).backing.grid.hsize - (*data).oy + (*data).cy;

            // When searching forward, if the cursor is not at the beginning
            // of the mark, search again.
            if direction != 0
                && let Ok(at) = window_copy_search_mark_at(data, fx, fy)
                && at > 0
                && (*data).searchmark.is_some()
                && window_copy_mark((*data).searchmark.as_deref(), at as usize) == window_copy_mark((*data).searchmark.as_deref(), at as usize - 1)
            {
                window_copy_move_after_search_mark(data, &raw mut fx, &raw mut fy, wrapflag);
                window_copy_search_jump(
                    wme, gd, &raw mut *ss.grid, fx, fy, endline, cis, wrapflag, direction, regex,
                );
                fx = (*data).cx;
                fy = (*data).backing.grid.hsize - (*data).oy + (*data).cy;
            }

            if direction != 0 {
                // When in Emacs mode, position the cursor just after the mark.
                if keys == Ok(modekey::MODEKEY_EMACS) {
                    window_copy_move_after_search_mark(data, &raw mut fx, &raw mut fy, wrapflag);
                    (*data).cx = fx;
                    // C's unsigned arithmetic: fy is below the history size
                    // while the view is scrolled back.
                    (*data).cy = (fy + (*data).oy).wrapping_sub((*data).backing.grid.hsize);
                }
            } else {
                // When searching backward, position the cursor at the
                // beginning of the mark.
                if let Ok(start) = window_copy_search_mark_at(data, fx, fy) {
                    while let Ok(at) = window_copy_search_mark_at(data, fx, fy)
                        && (*data).searchmark.is_some()
                        && window_copy_mark((*data).searchmark.as_deref(), at as usize)
                            == window_copy_mark((*data).searchmark.as_deref(), start as usize)
                    {
                        (*data).cx = fx;
                        // C's unsigned arithmetic: fy is below the history size
                    // while the view is scrolled back.
                    (*data).cy = (fy + (*data).oy).wrapping_sub((*data).backing.grid.hsize);
                        if at == 0 {
                            break;
                        }

                        window_copy_move_left(s, &raw mut fx, &raw mut fy, 0);
                    }
                }
            }
        }
        window_copy_redraw_screen(wme);

        found
    }
}

pub unsafe fn window_copy_visible_lines(
    data: *mut window_copy_mode_data,
    start: *mut u32,
    end: *mut u32,
) {
    unsafe {
        let gd: *mut Grid = &raw mut *(*data).backing.grid;

        *start = (*gd).hsize - (*data).oy;

        while *start > 0 {
            let wrapped = (*gd)
                .peek_line((*start) - 1)
                .is_some_and(|gl| gl.flags.intersects(GridLineFlag::WRAPPED));
            if !wrapped {
                break;
            }
            (*start) -= 1;
        }
        *end = (*gd).hsize - (*data).oy + (*gd).sy;
    }
}

pub unsafe fn window_copy_search_mark_at(
    data: *mut window_copy_mode_data,
    px: u32,
    py: u32,
) -> Result<u32, ()> {
    unsafe {
        let s: *mut screen = &raw mut *(*data).backing;
        let gd: *mut Grid = &raw mut *(*s).grid;

        if py < (*gd).hsize - (*data).oy {
            return Err(());
        }
        if py > (*gd).hsize - (*data).oy + (*gd).sy - 1 {
            return Err(());
        }
        Ok(((py - ((*gd).hsize - (*data).oy)) * (*gd).sx) + px)
    }
}

/// `width` cut so that a mark of that width from `b` stays on the
/// screen of `sx` by `sy` cells (`window_copy_clip_width`).
fn window_copy_clip_width(width: u32, b: u32, sx: u32, sy: u32) -> u32 {
    if b + width > sx * sy {
        (sx * sy).saturating_sub(b)
    } else {
        width
    }
}

/// Marks a match of `width` cells at `px`, `py` and returns how many
/// columns it takes (`window_copy_search_mark_match`). A plain search
/// counts cells of the text searched for, so every tab in the match
/// adds its other columns.
///
/// # Safety
/// `data` must be a valid copy mode with search marks for its screen.
unsafe fn window_copy_search_mark_match(
    data: *mut window_copy_mode_data,
    px: u32,
    py: u32,
    width: u32,
    regex: i32,
) -> u32 {
    unsafe {
        let gd: *mut Grid = &raw mut *(*data).backing.grid;
        let (sx, sy) = ((*gd).sx, (*gd).sy);
        let mut w = width;

        if let Ok(b) = window_copy_search_mark_at(data, px, py) {
            w = window_copy_clip_width(width, b, sx, sy);
            let mut i = b;
            while i < b + w {
                if regex == 0 {
                    let gc = (*gd).get_cell(px + (i - b), py);
                    if gc.flags.intersects(GridFlag::TAB) {
                        w += u32::from(gc.data.width).saturating_sub(1);
                    }
                    w = window_copy_clip_width(w, b, sx, sy);
                }
                if let Some(marks) = &mut (*data).searchmark
                    && marks[i as usize] == 0
                {
                    marks[i as usize] = (*data).searchgen;
                }
                i += 1;
            }
            if (*data).searchgen == u8::MAX {
                (*data).searchgen = 1;
            } else {
                (*data).searchgen += 1;
            }
        }
        w
    }
}

pub unsafe fn window_copy_search_marks(
    wme: *mut window_mode_entry,
    mut ssp: *mut screen,
    regex: i32,
    visible_only: i32,
) -> bool {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut *(*data).backing;
        let mut ss = MaybeUninit::<screen>::uninit();
        let mut ctx = screen_write_ctx::new();
        let gd: *mut Grid = &raw mut *(*s).grid;
        let mut found: bool;
        let mut stopped: i32 = 0;

        let mut cflags = libc::REG_EXTENDED;
        let mut px: u32;
        let mut nfound: u32 = 0;
        let mut width: u32;

        let mut ssize: u32 = 1;
        let mut start: u32 = 0;
        let mut end: u32 = 0;

        let mut reg: Option<Regex> = None;
        let mut stop: u64 = 0;
        'out: {
            let search_owned = (*data).searchstr.clone().unwrap_or_default();
            let search_c = std::ffi::CString::new(search_owned.as_bytes()).unwrap_or_default();
            if ssp.is_null() {
                width = screen_write_strlen!("{}", search_owned) as u32;
                ss.write(screen::new(width, 1, 0));
                screen_write_start(&raw mut ctx, ss.as_mut_ptr());
                screen_write_nputs!(
                    &raw mut ctx,
                    -1,
                    &raw const GRID_DEFAULT_CELL,
                    "{}",
                    search_owned,
                );
                screen_write_stop(&raw mut ctx);
                ssp = ss.as_mut_ptr();
            } else {
                width = screen_size_x(ssp);
            }

            let cis = window_copy_is_lowercase(search_c.as_ptr().cast()) as i32;

            if regex != 0 {
                let mut sbuf = xmalloc(ssize as usize).as_ptr().cast();
                *sbuf = b'\0';
                sbuf = window_copy_stringify(
                    &raw mut *(*ssp).grid,
                    0,
                    0,
                    (*ssp).grid.sx,
                    sbuf,
                    &raw mut ssize,
                );
                if cis != 0 {
                    cflags |= REG_ICASE;
                }
                reg = Regex::new(CStr::from_ptr(sbuf.cast()), cflags);
                if reg.is_none() {
                    free_(sbuf);
                    return false;
                }
                free_(sbuf);
            }
            let tstart = get_timer();

            if visible_only != 0 {
                window_copy_visible_lines(data, &raw mut start, &raw mut end);
            } else {
                start = 0;
                end = (*gd).hsize + (*gd).sy;
                stop = get_timer() + WINDOW_COPY_SEARCH_ALL_TIMEOUT;
            }

            'again: loop {
                (*data).searchmark = Some(vec![0; (*gd).sx as usize * (*gd).sy as usize]);
                (*data).searchgen = 1;

                for py in start..end {
                    px = 0;
                    loop {
                        if regex != 0 {
                            found = window_copy_search_lr_regex(
                                gd,
                                &raw mut px,
                                &raw mut width,
                                py,
                                px,
                                (*gd).sx,
                                reg.as_ref().expect("compiled above"),
                            );
                            if !found {
                                break;
                            }
                            // A match that ends in a tab takes in the
                            // tab's columns (3.8 asks for a cell wider
                            // than two).
                            let last = (*gd).get_cell((px + width).wrapping_sub(1), py);
                            if last.data.width > 2 {
                                width += u32::from(last.data.width) - 1;
                            }
                        } else {
                            found = window_copy_search_lr(
                                gd,
                                &raw mut *(*ssp).grid,
                                &raw mut px,
                                py,
                                px,
                                (*gd).sx,
                                cis,
                            );
                            if !found {
                                break;
                            }
                        }
                        nfound += 1;
                        px += window_copy_search_mark_match(data, px, py, width, regex);
                    }

                    let t = get_timer();
                    if t - tstart > WINDOW_COPY_SEARCH_TIMEOUT {
                        (*data).timeout = true;
                        break;
                    }
                    if stop != 0 && t > stop {
                        stopped = 1;
                        break;
                    }
                }
                if (*data).timeout {
                    window_copy_clear_marks(wme);
                    break 'out;
                }

                if stopped != 0 && stop != 0 {
                    // Try again but just the visible context.
                    window_copy_visible_lines(data, &raw mut start, &raw mut end);
                    stop = 0;
                    continue 'again;
                }

                if visible_only == 0 {
                    if stopped != 0 {
                        if nfound > 1000 {
                            (*data).searchcount = 1000;
                        } else if nfound > 100 {
                            (*data).searchcount = 100;
                        } else if nfound > 10 {
                            (*data).searchcount = 10;
                        } else {
                            (*data).searchcount = -1;
                        }
                        (*data).searchmore = true;
                    } else {
                        (*data).searchcount = nfound as i32;
                        (*data).searchmore = false;
                    }
                }

                break;
            }
        } // out:
        if ssp == ss.as_mut_ptr() {
            std::ptr::drop_in_place(ss.as_mut_ptr());
        }
        true
    }
}

pub unsafe fn window_copy_clear_marks(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        (*data).searchmark = None;
    }
}

pub unsafe fn window_copy_search_up(wme: *mut window_mode_entry, regex: i32) -> bool {
    unsafe { window_copy_search(wme, 0, regex) }
}

pub unsafe fn window_copy_search_down(wme: *mut window_mode_entry, regex: i32) -> bool {
    unsafe { window_copy_search(wme, 1, regex) }
}

pub unsafe fn window_copy_goto_line(wme: *mut window_mode_entry, linestr: *const u8) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        let Ok(mut lineno) = strtonum(linestr, -1, i32::MAX) else {
            return;
        };
        if lineno < 0 || lineno as u32 > (*data).backing.grid.hsize {
            lineno = (*data).backing.grid.hsize as i32;
        }

        (*data).oy = lineno as u32;
        window_copy_update_selection(wme, 1, 0);
        window_copy_redraw_screen(wme);
    }
}

pub unsafe fn window_copy_match_start_end(
    data: *mut window_copy_mode_data,
    at: u32,
    start: *mut u32,
    end: *mut u32,
) {
    unsafe {
        let gd: *mut Grid = &raw mut *(*data).backing.grid;
        let last = ((*gd).sy * (*gd).sx) - 1;
        let mark = window_copy_mark((*data).searchmark.as_deref(), at as usize);

        *start = at;
        *end = at;
        while *start != 0 && window_copy_mark((*data).searchmark.as_deref(), *start as usize) == mark {
            (*start) -= 1;
        }
        if window_copy_mark((*data).searchmark.as_deref(), *start as usize) != mark {
            (*start) += 1;
        }
        while *end != last && window_copy_mark((*data).searchmark.as_deref(), *end as usize) == mark {
            (*end) += 1;
        }
        if window_copy_mark((*data).searchmark.as_deref(), *end as usize) != mark {
            (*end) -= 1;
        }
    }
}

pub unsafe fn window_copy_match_at_cursor(data: *mut window_copy_mode_data) -> Option<String> {
    unsafe {
        let gd: *mut Grid = &raw mut *(*data).backing.grid;
        let mut start: u32 = 0;
        let mut end: u32 = 0;
        let sx = (*data).backing.grid.sx;

        (*data).searchmark.as_ref()?;

        let cy = (*data).backing.grid.hsize - (*data).oy + (*data).cy;

        let Ok(mut at) = window_copy_search_mark_at(data, (*data).cx, cy) else {
            return None;
        };

        if window_copy_mark((*data).searchmark.as_deref(), at as usize) == 0
            && (at == 0
                || ({
                    at -= 1;
                    window_copy_mark((*data).searchmark.as_deref(), at as usize) == 0
                }))
        {
            return None;
        } /* Allow one position after the match. */
        window_copy_match_start_end(data, at, &raw mut start, &raw mut end);

        let mut buf: Vec<u8> = Vec::new();
        // Cells will not be set in the marked array unless they are valid text
        // and wrapping will be taken care of, so we can just copy.
        for at in start..=end {
            let py = at / sx;
            let px = at - (py * sx);

            let gc = (*gd).get_cell(px, (*gd).hsize + py - (*data).oy);
            if gc.flags.intersects(GridFlag::TAB) {
                // A tab, not the spaces it is drawn as.
                buf.push(b'\t');
            } else if !gc.flags.intersects(GridFlag::PADDING) {
                buf.extend(gc.data.initialized_slice());
            }
        }
        Some(String::from_utf8(buf).unwrap())
    }
}

pub unsafe fn window_copy_update_style(
    wme: *mut window_mode_entry,
    fx: u32,
    fy: u32,
    gc: *mut GridCell,
    mgc: *const GridCell,
    cgc: *const GridCell,
    mkgc: *const GridCell,
) {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut start: u32 = 0;
        let mut end: u32 = 0;
        let mut inv = 0;
        let mut found = 0;

        if (*data).showmark && fy == (*data).my {
            (*gc).attr = (*mkgc).attr;
            if fx == (*data).mx {
                inv = 1;
            }
            if inv != 0 {
                (*gc).fg = (*mkgc).bg;
                (*gc).bg = (*mkgc).fg;
            } else {
                (*gc).fg = (*mkgc).fg;
                (*gc).bg = (*mkgc).bg;
            }
        }

        if (*data).searchmark.is_none() {
            return;
        }

        let Ok(current) = window_copy_search_mark_at(data, fx, fy) else {
            return;
        };

        let mark = window_copy_mark((*data).searchmark.as_deref(), current as usize) as u32;
        if mark == 0 {
            return;
        }

        let cy = (*data).backing.grid.hsize - (*data).oy + (*data).cy;
        if let Ok(mut cursor) = window_copy_search_mark_at(data, (*data).cx, cy) {
            let keys =
                modekey::try_from(options_get_number_((*window_pane_window(wp)).options, "mode-keys") as i32);
            if cursor != 0 && keys == Ok(modekey::MODEKEY_EMACS) && (*data).searchdirection != 0 {
                if window_copy_mark((*data).searchmark.as_deref(), cursor as usize - 1) as u32 == mark {
                    cursor -= 1;
                    found = 1;
                }
            } else if window_copy_mark((*data).searchmark.as_deref(), cursor as usize) as u32 == mark {
                found = 1;
            }
            if found != 0 {
                window_copy_match_start_end(data, cursor, &raw mut start, &raw mut end);
                if current >= start && current <= end {
                    (*gc).attr = (*cgc).attr;
                    if inv != 0 {
                        (*gc).fg = (*cgc).bg;
                        (*gc).bg = (*cgc).fg;
                    } else {
                        (*gc).fg = (*cgc).fg;
                        (*gc).bg = (*cgc).bg;
                    }
                    return;
                }
            }
        }

        (*gc).attr = (*mgc).attr;
        if inv != 0 {
            (*gc).fg = (*mgc).bg;
            (*gc).bg = (*mgc).fg;
        } else {
            (*gc).fg = (*mgc).fg;
            (*gc).bg = (*mgc).bg;
        }
    }
}

pub unsafe fn window_copy_write_one(
    wme: *mut window_mode_entry,
    ctx: *mut screen_write_ctx,
    py: u32,
    fy: u32,
    nx: u32,
    mgc: *const GridCell,
    cgc: *const GridCell,
    mkgc: *const GridCell,
) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let gd: *mut Grid = &raw mut *(*data).backing.grid;

        screen_write_cursormove(ctx, 0, py as i32, 0);
        for fx in 0..nx {
            let mut gc = (*gd).get_cell(fx, fy);
            if fx + gc.data.width as u32 <= nx {
                window_copy_update_style(wme, fx, fy, &raw mut gc, mgc, cgc, mkgc);
                if gc.flags.intersects(GridFlag::PADDING) {
                    // Padding whose character was not written here (the
                    // cursor has not passed it) is drawn as a space.
                    let s = (*ctx).s;
                    if (*s).cy == py && (*s).cx <= fx {
                        gc.flags &= !GridFlag::PADDING;
                        screen_write_cursormove(ctx, fx as i32, py as i32, 0);
                        screen_write_putc(ctx, &raw const gc, b' ');
                    }
                } else if gc.flags.intersects(GridFlag::TAB) {
                    // The mode's screen shows a tab as spaces. Copying
                    // and searching read the tab from the pane's screen.
                    let width = gc.data.width;
                    gc.flags &= !GridFlag::TAB;
                    for _ in 0..width {
                        screen_write_putc(ctx, &raw const gc, b' ');
                    }
                } else {
                    screen_write_cell(ctx, &raw mut gc);
                }
            } else {
                // A wide character or tab that does not fit.
                screen_write_putc(ctx, &raw const GRID_DEFAULT_CELL, b' ');
            }
        }
    }
}

pub unsafe fn window_copy_write_line(
    wme: *mut window_mode_entry,
    ctx: *mut screen_write_ctx,
    py: u32,
) {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).screen;
        let oo: *mut options = (*window_pane_window(wp)).options;
        let gl: *mut GridLine;
        let mut gc: GridCell = zeroed();
        let mut mgc: GridCell = zeroed();
        let mut cgc: GridCell = zeroed();
        let mut mkgc: GridCell = zeroed();
        let mut hdr: [u8; 512] = zeroed();
        let mut tmp: [u8; 512] = zeroed();
        let t: *mut u8;
        let mut size: usize;
        let hsize = (*data).backing.grid.hsize;

        style_apply(&mut gc, oo, "mode-style", null_mut());
        gc.flags |= GridFlag::NOPALETTE;
        style_apply(&mut mgc, oo, "copy-mode-match-style", null_mut());
        mgc.flags |= GridFlag::NOPALETTE;
        style_apply(&mut cgc,
            oo,
            "copy-mode-current-match-style",
            null_mut(),
        );
        cgc.flags |= GridFlag::NOPALETTE;
        style_apply(&mut mkgc, oo, "copy-mode-mark-style", null_mut());
        mkgc.flags |= GridFlag::NOPALETTE;

        if py == 0 && (*s).rupper < (*s).rlower && !(*data).hide_position {
            gl = (*data).backing.grid.get_line(hsize - (*data).oy);
            if (*gl).time == 0 {
                _ = xsnprintf_!((&raw mut tmp).cast(), 512, "[{}/{}]", (*data).oy, hsize,);
            } else {
                t = format_pretty_time((*gl).time, 1);
                _ = xsnprintf_!(
                    (&raw mut tmp).cast(),
                    512,
                    "{} [{}/{}]",
                    _s(t),
                    (*data).oy,
                    hsize,
                );
                free_(t);
            }

            if (*data).searchmark.is_none() {
                if (*data).timeout {
                    size = xsnprintf_!(
                        (&raw mut hdr).cast(),
                        512,
                        "(timed out) {}",
                        _s(&raw const tmp as *mut u8)
                    )
                    .unwrap() as usize;
                } else {
                    size = xsnprintf_!(
                        (&raw mut hdr).cast(),
                        512,
                        "{}",
                        _s(&raw const tmp as *const u8)
                    )
                    .unwrap() as usize;
                }
            } else if (*data).searchcount == -1 {
                size = xsnprintf_!(
                    (&raw mut hdr).cast(),
                    512,
                    "{}",
                    _s(&raw const tmp as *const u8)
                )
                .unwrap() as usize;
            } else {
                size = xsnprintf_!(
                    (&raw mut hdr).cast(),
                    512,
                    "({}{} results) {}",
                    (*data).searchcount,
                    if (*data).searchmore { "+" } else { "" },
                    _s(&raw const tmp as *const u8)
                )
                .unwrap() as usize;
            }
            if size > screen_size_x(s) as usize {
                size = screen_size_x(s) as usize;
            }
            screen_write_cursormove(ctx, screen_size_x(s) as i32 - size as i32, 0, 0);
            screen_write_puts!(ctx, &raw mut gc, "{}", _s((&raw const hdr).cast::<u8>()));
        } else {
            size = 0;
        }

        if size < screen_size_x(s) as usize {
            window_copy_write_one(
                wme,
                ctx,
                py,
                hsize - (*data).oy + py,
                screen_size_x(s) - size as u32,
                &raw mut mgc,
                &raw mut cgc,
                &raw mut mkgc,
            );
        }

        if py == (*data).cy && (*data).cx == screen_size_x(s) {
            screen_write_cursormove(ctx, screen_size_x(s) as i32 - 1, py as i32, 0);
            screen_write_putc(ctx, &raw const GRID_DEFAULT_CELL, b'$');
        }
    }
}

pub unsafe fn window_copy_write_lines(
    wme: *mut window_mode_entry,
    ctx: *mut screen_write_ctx,
    py: u32,
    ny: u32,
) {
    unsafe {
        for yy in py..(py + ny) {
            window_copy_write_line(wme, ctx, yy);
        }
    }
}

pub unsafe fn window_copy_redraw_selection(wme: *mut window_mode_entry, old_y: u32) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let gd: *mut Grid = &raw mut *(*data).backing.grid;

        let new_y = (*data).cy;
        let (start, mut end) = if old_y <= new_y {
            (old_y, new_y)
        } else {
            (new_y, old_y)
        };

        // In word selection mode the first word on the line below the cursor
        // might be selected, so add this line to the redraw area.
        if (*data).selflag == selflag::SEL_WORD && end < (*gd).sy + (*data).oy - 1 {
            end += 1;
        } /* Last Grid line in data coordinates. */
        window_copy_redraw_lines(wme, start, end - start + 1);
    }
}

pub unsafe fn window_copy_redraw_lines(wme: *mut window_mode_entry, py: u32, ny: u32) {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut ctx = screen_write_ctx::new();

        screen_write_start_pane(&raw mut ctx, wp, null_mut());
        for i in py..(py + ny) {
            window_copy_write_line(wme, &raw mut ctx, i);
        }
        screen_write_cursormove(&raw mut ctx, (*data).cx as i32, (*data).cy as i32, 0);
        screen_write_stop(&raw mut ctx);
    }
}

/// Redraw after a style change, recomputing the selection so it uses the
/// new mode-style.
pub unsafe fn window_copy_style_changed(wme: NonNull<window_mode_entry>) {
    unsafe {
        let wme = wme.as_ptr();
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        if (*data).screen.sel.is_some() {
            window_copy_set_selection(wme, 0, 1);
        }
        window_copy_redraw_screen(wme);
    }
}

pub unsafe fn window_copy_redraw_screen(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        window_copy_redraw_lines(wme, 0, screen_size_y(&raw mut (*data).screen));
    }
}

pub unsafe fn window_copy_synchronize_cursor_end(
    wme: *mut window_mode_entry,
    mut begin: i32,
    no_reset: i32,
) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        let mut xx = (*data).cx;
        let mut yy = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        match (*data).selflag {
            selflag::SEL_WORD => {
                if no_reset == 0 {
                    begin = 0;
                    if (*data).dy > yy || ((*data).dy == yy && (*data).dx > xx) {
                        // Right to left selection.
                        window_copy_cursor_previous_word_pos(
                            wme,
                            window_copy_separators((*data).separators.as_deref()),
                            &raw mut xx,
                            &raw mut yy,
                        );
                        begin = 1;

                        // Reset the end.
                        (*data).endselx = (*data).endselrx;
                        (*data).endsely = (*data).endselry;
                    } else {
                        // Left to right selection.
                        if xx >= window_copy_find_length(wme, yy)
                            || !window_copy_in_set(wme, xx + 1, yy, WHITESPACE)
                        {
                            window_copy_cursor_next_word_end_pos(
                                wme,
                                window_copy_separators((*data).separators.as_deref()),
                                &raw mut xx,
                                &raw mut yy,
                            );
                        }

                        // Reset the start.
                        (*data).selx = (*data).selrx;
                        (*data).sely = (*data).selry;
                    }
                }
            }
            selflag::SEL_LINE => {
                if no_reset == 0 {
                    begin = 0;
                    if (*data).dy > yy {
                        // Right to left selection.
                        xx = 0;
                        begin = 1;

                        // Reset the end.
                        (*data).endselx = (*data).endselrx;
                        (*data).endsely = (*data).endselry;
                    } else {
                        // Left to right selection.
                        if yy < (*data).endselry {
                            yy = (*data).endselry;
                        }
                        xx = window_copy_find_length(wme, yy);

                        // Reset the start.
                        (*data).selx = (*data).selrx;
                        (*data).sely = (*data).selry;
                    }
                }
            }
            selflag::SEL_CHAR => (),
        }
        if begin != 0 {
            (*data).selx = xx;
            (*data).sely = yy;
        } else {
            (*data).endselx = xx;
            (*data).endsely = yy;
        }
    }
}

pub unsafe fn window_copy_synchronize_cursor(wme: *mut window_mode_entry, no_reset: i32) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        match (*data).cursordrag {
            cursordrag::CURSORDRAG_ENDSEL => window_copy_synchronize_cursor_end(wme, 0, no_reset),
            cursordrag::CURSORDRAG_SEL => window_copy_synchronize_cursor_end(wme, 1, no_reset),
            cursordrag::CURSORDRAG_NONE => (),
        }
    }
}

pub unsafe fn window_copy_update_cursor(wme: *mut window_mode_entry, cx: u32, cy: u32) {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).screen;
        let mut ctx = screen_write_ctx::new();

        let old_cx = (*data).cx;
        let old_cy = (*data).cy;
        (*data).cx = cx;
        (*data).cy = cy;
        if old_cx == screen_size_x(s) {
            window_copy_redraw_lines(wme, old_cy, 1);
        }
        if (*data).cx == screen_size_x(s) {
            window_copy_redraw_lines(wme, (*data).cy, 1);
        } else {
            screen_write_start_pane(&raw mut ctx, wp, null_mut());
            screen_write_cursormove(&raw mut ctx, (*data).cx as i32, (*data).cy as i32, 0);
            screen_write_stop(&raw mut ctx);
        }
    }
}

pub unsafe fn window_copy_start_selection(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        (*data).selx = (*data).cx;
        (*data).sely = (*data).backing.grid.hsize + (*data).cy - (*data).oy;

        (*data).endselx = (*data).selx;
        (*data).endsely = (*data).sely;

        (*data).cursordrag = cursordrag::CURSORDRAG_ENDSEL;

        window_copy_set_selection(wme, 1, 0);
    }
}

unsafe fn window_copy_adjust_selection(
    wme: *mut window_mode_entry,
    selx: &mut u32,
    sely: &mut u32,
) -> window_copy_rel_pos {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).screen;

        let mut sx = *selx;
        let mut sy = *sely;
        let relpos;

        let ty = (*data).backing.grid.hsize - (*data).oy;
        if sy < ty {
            relpos = window_copy_rel_pos::WINDOW_COPY_REL_POS_ABOVE;
            if !(*data).rectflag {
                sx = 0;
            }
            sy = 0;
        } else if sy > ty + screen_size_y(s) - 1 {
            relpos = window_copy_rel_pos::WINDOW_COPY_REL_POS_BELOW;
            if !(*data).rectflag {
                sx = screen_size_x(s) - 1;
            }
            sy = screen_size_y(s) - 1;
        } else {
            relpos = window_copy_rel_pos::WINDOW_COPY_REL_POS_ON_SCREEN;
            sy -= ty;
        }

        *selx = sx;
        *sely = sy;
        relpos
    }
}

pub unsafe fn window_copy_update_selection(
    wme: *mut window_mode_entry,
    may_redraw: i32,
    no_reset: i32,
) -> i32 {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).screen;

        if (*s).sel.is_none() && (*data).lineflag == line_sel::LINE_SEL_NONE {
            return 0;
        }
        window_copy_set_selection(wme, may_redraw, no_reset)
    }
}

pub unsafe fn window_copy_set_selection(
    wme: *mut window_mode_entry,
    may_redraw: i32,
    no_reset: i32,
) -> i32 {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).screen;
        let oo: *mut options = (*window_pane_window(wp)).options;
        let mut gc: GridCell = zeroed();

        window_copy_synchronize_cursor(wme, no_reset);

        // Adjust the selection.
        let mut sx = (*data).selx;
        let mut sy = (*data).sely;
        let startrelpos = window_copy_adjust_selection(wme, &mut sx, &mut sy);

        // Adjust the end of selection.
        let mut endsx = (*data).endselx;
        let mut endsy = (*data).endsely;
        let endrelpos = window_copy_adjust_selection(wme, &mut endsx, &mut endsy);

        // Selection is outside of the current screen
        if startrelpos == endrelpos
            && startrelpos != window_copy_rel_pos::WINDOW_COPY_REL_POS_ON_SCREEN
        {
            (*s).hide_selection();
            return 0;
        }

        // Set colours and selection.
        style_apply(&mut gc, oo, "mode-style", null_mut());
        gc.flags |= GridFlag::NOPALETTE;
        (*s).set_selection(
            sx,
            sy,
            endsx,
            endsy,
            (*data).rectflag as u32,
            (*data).modekeys,
            &gc,
        );

        if (*data).rectflag && may_redraw != 0 {
            // Can't rely on the caller to redraw the right lines for
            // rectangle selection - find the highest line and the number
            // of lines, and redraw just past that in both directions
            let cy = (*data).cy;
            if (*data).cursordrag == cursordrag::CURSORDRAG_ENDSEL {
                if sy < cy {
                    window_copy_redraw_lines(wme, sy, cy - sy + 1);
                } else {
                    window_copy_redraw_lines(wme, cy, sy - cy + 1);
                }
            } else if endsy < cy {
                window_copy_redraw_lines(wme, endsy, cy - endsy + 1);
            } else {
                window_copy_redraw_lines(wme, cy, endsy - cy + 1);
            }
        }

        1
    }
}

pub unsafe fn window_copy_get_selection(wme: *mut window_mode_entry, len: *mut usize) -> *mut u8 {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).screen;

        let mut buf: *mut u8;
        let mut off: usize;
        let lastex;
        let restex;
        let firstsx;
        let restsx;

        if (*data).screen.sel.is_none() && (*data).lineflag == line_sel::LINE_SEL_NONE {
            buf = window_copy_match_at_cursor(data)
                .map(|s| String::leak(s).as_mut_ptr())
                .unwrap_or_default();
            if !buf.is_null() {
                *len = strlen(buf);
            } else {
                *len = 0;
            }
            return buf;
        }

        buf = xmalloc(1).as_ptr().cast();
        off = 0;

        *buf = b'\0';

        // The selection extends from selx,sely to (adjusted) cx,cy on
        // the base screen.

        // Find start and end.
        let mut xx = (*data).endselx;
        let yy = (*data).endsely;
        let (sx, sy, mut ex, ey) = if yy < (*data).sely || (yy == (*data).sely && xx < (*data).selx)
        {
            (xx, yy, (*data).selx, (*data).sely)
        } else {
            ((*data).selx, (*data).sely, xx, yy)
        };

        // Trim ex to end of line.
        let ey_last = window_copy_find_length(wme, ey);
        if ex > ey_last {
            ex = ey_last;
        }

        // Deal with rectangle-copy if necessary; four situations: start of
        // first line (firstsx), end of last line (lastex), start (restsx) and
        // end (restex) of all other lines.
        xx = screen_size_x(s);

        // Behave according to mode-keys. If it is emacs, copy like emacs,
        // keeping the top-left-most character, and dropping the
        // bottom-right-most, regardless of copy direction. If it is vi, also
        // keep bottom-right-most character.
        let keys =
            modekey::try_from(options_get_number_((*window_pane_window(wp)).options, "mode-keys") as i32);
        if (*data).rectflag {
            // Need to ignore the column with the cursor in it, which for
            // rectangular copy means knowing which side the cursor is on.
            let selx = if (*data).cursordrag == cursordrag::CURSORDRAG_ENDSEL {
                (*data).selx
            } else {
                (*data).endselx
            };

            if selx < (*data).cx {
                // Selection start is on the left.
                if keys == Ok(modekey::MODEKEY_EMACS) {
                    lastex = (*data).cx;
                    restex = (*data).cx;
                } else {
                    lastex = (*data).cx + 1;
                    restex = (*data).cx + 1;
                }
                firstsx = selx;
                restsx = selx;
            } else {
                // Cursor is on the left.
                lastex = selx + 1;
                restex = selx + 1;
                firstsx = (*data).cx;
                restsx = (*data).cx;
            }
        } else {
            if keys == Ok(modekey::MODEKEY_EMACS) {
                lastex = ex;
            } else {
                lastex = ex + 1;
            }
            restex = xx;
            firstsx = sx;
            restsx = 0;
        }

        // Copy the lines.
        for i in sy..=ey {
            window_copy_copy_line(
                wme,
                &raw mut buf,
                &raw mut off,
                i,
                if i == sy { firstsx } else { restsx },
                if i == ey { lastex } else { restex },
            );
        }

        // Don't bother if no data.
        if off == 0 {
            free_(buf);
            *len = 0;
            return null_mut();
        }
        // Remove final \n (unless at end in vi mode).
        if (keys == Ok(modekey::MODEKEY_EMACS) || lastex <= ey_last)
            && (!(*data).backing.grid.get_line(ey)
                .flags
                .intersects(GridLineFlag::WRAPPED)
                || lastex != ey_last)
        {
            off -= 1;
        }
        *len = off;
        buf
    }
}

pub unsafe fn window_copy_copy_buffer(
    wme: *mut window_mode_entry,
    prefix: *const u8,
    buf: *mut c_void,
    len: usize,
) {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let mut ctx = screen_write_ctx::new();

        if options_get_number_(GLOBAL_OPTIONS, "set-clipboard") != 0 {
            screen_write_start_pane(&raw mut ctx, wp, null_mut());
            screen_write_setselection(&raw mut ctx, c!(""), buf.cast(), len as u32);
            screen_write_stop(&raw mut ctx);
            events_fire_pane("pane-set-clipboard", wp);
        }

        let prefix = cstr_to_bytes(prefix).map(String::from_utf8_lossy);
        paste_add(prefix.as_deref(), std::slice::from_raw_parts(buf.cast::<u8>(), len));
        free_(buf);
    }
}

pub unsafe fn window_copy_pipe_run(
    wme: *mut window_mode_entry,
    s: *mut session,
    mut cmd: *const u8,
    len: *mut usize,
) -> *mut c_void {
    unsafe {
        let buf = window_copy_get_selection(wme, len);
        if cmd.is_null() || *cmd == b'\0' {
            cmd = options_get_string_(GLOBAL_OPTIONS, "copy-command");
        }
        if !cmd.is_null() && *cmd != b'\0' {
            let job = job_run(
                cmd,
                0,
                null_mut(),
                None,
                s,
                null_mut(),
                None,
                None,
                None,
                null_mut(),
                job_flag::JOB_NOWAIT,
                -1,
                -1,
            );
            // job_run fails if fork or socketpair do (upstream 2a5715fa).
            if let Some(job) = job {
                job_write(job, buf.cast(), *len);
            }
        }
        buf.cast()
    }
}

pub unsafe fn window_copy_pipe(wme: *mut window_mode_entry, s: *mut session, cmd: *const u8) {
    unsafe {
        let mut len: usize = 0;

        // The selection is only piped, so free it here (upstream 05b2893b).
        let buf = window_copy_pipe_run(wme, s, cmd, &raw mut len);
        free_(buf);
    }
}

pub unsafe fn window_copy_copy_pipe(
    wme: *mut window_mode_entry,
    s: *mut session,
    prefix: *const u8,
    cmd: *const u8,
) {
    unsafe {
        let mut len: usize = 0;
        let buf = window_copy_pipe_run(wme, s, cmd, &raw mut len);
        if !buf.is_null() {
            window_copy_copy_buffer(wme, prefix, buf, len);
        }
    }
}

pub unsafe fn window_copy_copy_selection(wme: *mut window_mode_entry, prefix: *const u8) {
    unsafe {
        let mut len: usize = 0;
        let buf = window_copy_get_selection(wme, &raw mut len);
        if !buf.is_null() {
            window_copy_copy_buffer(wme, prefix, buf.cast(), len);
        }
    }
}

pub unsafe fn window_copy_append_selection(wme: *mut window_mode_entry) {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let mut ctx = screen_write_ctx::new();
        let mut len: usize = 0;
        let buf = window_copy_get_selection(wme, &raw mut len);
        if buf.is_null() {
            return;
        }

        if options_get_number_(GLOBAL_OPTIONS, "set-clipboard") != 0 {
            screen_write_start_pane(&raw mut ctx, wp, null_mut());
            screen_write_setselection(&raw mut ctx, c!(""), buf.cast(), len as u32);
            screen_write_stop(&raw mut ctx);
            events_fire_pane("pane-set-clipboard", wp);
        }

        // The top buffer followed by the selection, under the top buffer's
        // name.
        let top = paste_get_top();
        let mut data = Vec::new();
        if let Some(pb) = &top {
            data.extend_from_slice(pb.data());
        }
        data.extend_from_slice(std::slice::from_raw_parts(buf.cast::<u8>(), len));
        free_(buf);
        let _ = paste_set(data, top.as_ref().map(|pb| pb.name().as_bytes()));
    }
}

pub unsafe fn window_copy_copy_line(
    wme: *mut window_mode_entry,
    buf: *mut *mut u8,
    off: *mut usize,
    sy: u32,
    mut sx: u32,
    mut ex: u32,
) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let gd: *mut Grid = &raw mut *(*data).backing.grid;
        let mut gc: GridCell;
        let mut ud: Utf8Data;
        let mut wrapped = false;

        if sx > ex {
            return;
        }

        // Work out if the line was wrapped at the screen edge and all of it is on screen.
        let gl = (*gd).get_line(sy);
        if gl.flags.intersects(GridLineFlag::WRAPPED) && gl.celldata.len() as u32 <= (*gd).sx {
            wrapped = true;
        }

        // If the line was wrapped, don't strip spaces (use the full length).
        let xx = if wrapped {
            gl.celldata.len() as u32
        } else {
            window_copy_find_length(wme, sy)
        };

        if ex > xx {
            ex = xx;
        }
        if sx > xx {
            sx = xx;
        }

        if sx < ex {
            for i in sx..ex {
                gc = (*gd).get_cell(i, sy);
                if gc.flags.intersects(GridFlag::PADDING) {
                    continue;
                }
                // A tab cell is copied as a tab.
                ud = if gc.flags.intersects(GridFlag::TAB) {
                    Utf8Data::single(b'\t')
                } else {
                    gc.data
                };
                if ud.size == 1 && gc.attr.intersects(GridAttr::GRID_ATTR_CHARSET) {
                    // The line drawing character as UTF-8.
                    if let Some(s) = tty_acs::acs_utf8(ud.data[0]) {
                        ud.size = s.len() as u8;
                        ud.data[..s.len()].copy_from_slice(s);
                    }
                }

                *buf = xrealloc((*buf).cast(), (*off) + ud.size as usize)
                    .as_ptr()
                    .cast();
                libc::memcpy(
                    (*buf).add(*off).cast(),
                    (&raw const ud.data).cast(),
                    ud.size as usize,
                );
                *off += ud.size as usize;
            }
        }

        // Only add a newline if the line wasn't wrapped.
        if !wrapped || ex != xx {
            *buf = xrealloc((*buf).cast(), (*off) + 1).as_ptr().cast();
            *(*buf).add(*off) = b'\n';
            (*off) += 1;
        }
    }
}

pub unsafe fn window_copy_clear_selection(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        (*data).screen.clear_selection();

        (*data).cursordrag = cursordrag::CURSORDRAG_NONE;
        (*data).lineflag = line_sel::LINE_SEL_NONE;
        (*data).selflag = selflag::SEL_CHAR;

        let py = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        let px = window_copy_find_length(wme, py);
        if (*data).cx > px {
            window_copy_update_cursor(wme, px, (*data).cy);
        }
    }
}

pub unsafe fn window_copy_in_set(
    wme: *mut window_mode_entry,
    px: u32,
    py: u32,
    set: &CStr,
) -> bool {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        (*data).backing.grid.in_set(px, py, set) != 0
    }
}

pub unsafe fn window_copy_find_length(wme: *mut window_mode_entry, py: u32) -> u32 {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        (*data).backing.grid.line_length(py)
    }
}

pub unsafe fn window_copy_cursor_start_of_line(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let back_s: *mut screen = &raw mut *(*data).backing;

        let mut px = (*data).cx;
        let hsize = screen_hsize(back_s);
        let mut py = hsize + (*data).cy - (*data).oy;
        let oldy = (*data).cy;

        let mut gr = GridReader::new(&mut (*back_s).grid, px, py);
        gr.cursor_start_of_line(1);
        (px, py) = gr.cursor();
        window_copy_acquire_cursor_up(wme, hsize, (*data).oy, oldy, px, py);
    }
}

pub unsafe fn window_copy_cursor_back_to_indentation(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let back_s: *mut screen = &raw mut *(*data).backing;

        let mut px = (*data).cx;
        let hsize = screen_hsize(back_s);
        let mut py = hsize + (*data).cy - (*data).oy;
        let oldy = (*data).cy;

        let mut gr = GridReader::new(&mut (*back_s).grid, px, py);
        gr.cursor_back_to_indentation();
        (px, py) = gr.cursor();
        window_copy_acquire_cursor_up(wme, hsize, (*data).oy, oldy, px, py);
    }
}

pub unsafe fn window_copy_cursor_end_of_line(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let back_s: *mut screen = &raw mut *(*data).backing;

        let mut px = (*data).cx;
        let hsize = screen_hsize(back_s);
        let mut py = hsize + (*data).cy - (*data).oy;
        let oldy = (*data).cy;

        let mut gr = GridReader::new(&mut (*back_s).grid, px, py);
        if (*data).screen.sel.is_some() && (*data).rectflag {
            gr.cursor_end_of_line(1, 1);
        } else {
            gr.cursor_end_of_line(1, 0);
        }
        (px, py) = gr.cursor();
        window_copy_acquire_cursor_down(
            wme,
            hsize,
            screen_size_y(back_s),
            (*data).oy,
            oldy,
            px,
            py,
            0,
        );
    }
}

pub unsafe fn window_copy_other_end(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).screen;
        // u_int selx, sely, cy, yy, hsize;

        if (*s).sel.is_none() && (*data).lineflag == line_sel::LINE_SEL_NONE {
            return;
        }

        if (*data).lineflag == line_sel::LINE_SEL_LEFT_RIGHT {
            (*data).lineflag = line_sel::LINE_SEL_RIGHT_LEFT;
        } else if (*data).lineflag == line_sel::LINE_SEL_RIGHT_LEFT {
            (*data).lineflag = line_sel::LINE_SEL_LEFT_RIGHT;
        }

        match (*data).cursordrag {
            cursordrag::CURSORDRAG_NONE | cursordrag::CURSORDRAG_SEL => {
                (*data).cursordrag = cursordrag::CURSORDRAG_ENDSEL;
            }
            cursordrag::CURSORDRAG_ENDSEL => (*data).cursordrag = cursordrag::CURSORDRAG_SEL,
        }

        let mut selx = (*data).endselx;
        let mut sely = (*data).endsely;
        if (*data).cursordrag == cursordrag::CURSORDRAG_SEL {
            selx = (*data).selx;
            sely = (*data).sely;
        }

        let cy = (*data).cy;
        let yy = (*data).backing.grid.hsize + (*data).cy - (*data).oy;

        (*data).cx = selx;

        let hsize = (*data).backing.grid.hsize;
        if sely < hsize - (*data).oy {
            // above
            (*data).oy = hsize - sely;
            (*data).cy = 0;
        } else if sely > hsize - (*data).oy + screen_size_y(s) {
            // below
            // sely is past hsize here: add before subtracting, C's
            // unsigned sum wraps and comes out the same.
            (*data).oy = hsize + screen_size_y(s) - 1 - sely;
            (*data).cy = screen_size_y(s) - 1;
        } else {
            (*data).cy = cy + sely - yy;
        }

        window_copy_update_selection(wme, 1, 1);
        window_copy_redraw_screen(wme);
    }
}

pub unsafe fn window_copy_cursor_left(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let back_s: *mut screen = &raw mut *(*data).backing;

        let mut px = (*data).cx;
        let hsize = screen_hsize(back_s);
        let mut py = hsize + (*data).cy - (*data).oy;
        let oldy = (*data).cy;

        let mut gr = GridReader::new(&mut (*back_s).grid, px, py);
        gr.cursor_left(1);
        (px, py) = gr.cursor();
        window_copy_acquire_cursor_up(wme, hsize, (*data).oy, oldy, px, py);
    }
}

pub unsafe fn window_copy_cursor_right(wme: *mut window_mode_entry, all: i32) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let back_s: *mut screen = &raw mut *(*data).backing;

        let mut px = (*data).cx;
        let hsize = screen_hsize(back_s);
        let mut py = hsize + (*data).cy - (*data).oy;
        let oldy = (*data).cy;

        let mut gr = GridReader::new(&mut (*back_s).grid, px, py);
        gr.cursor_right(1, all);
        (px, py) = gr.cursor();
        window_copy_acquire_cursor_down(
            wme,
            hsize,
            screen_size_y(back_s),
            (*data).oy,
            oldy,
            px,
            py,
            0,
        );
    }
}

pub unsafe fn window_copy_cursor_up(wme: *mut window_mode_entry, scroll_only: i32) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).screen;

        let norectsel = (*data).screen.sel.is_none() || !(*data).rectflag;
        let oy = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        let ox = window_copy_find_length(wme, oy);
        if norectsel && (*data).cx != ox {
            (*data).lastcx = (*data).cx;
            (*data).lastsx = ox;
        }

        if (*data).lineflag == line_sel::LINE_SEL_LEFT_RIGHT && oy == (*data).sely {
            window_copy_other_end(wme);
        }

        if scroll_only != 0 || (*data).cy == 0 {
            if norectsel {
                (*data).cx = (*data).lastcx;
            }
            window_copy_scroll_down(wme, 1);
            if scroll_only != 0 {
                if (*data).cy == screen_size_y(s) - 1 {
                    window_copy_redraw_lines(wme, (*data).cy, 1);
                } else {
                    window_copy_redraw_lines(wme, (*data).cy, 2);
                }
            }
        } else {
            if norectsel {
                window_copy_update_cursor(wme, (*data).lastcx, (*data).cy - 1);
            } else {
                window_copy_update_cursor(wme, (*data).cx, (*data).cy - 1);
            }
            if window_copy_update_selection(wme, 1, 0) != 0 {
                if (*data).cy == screen_size_y(s) - 1 {
                    window_copy_redraw_lines(wme, (*data).cy, 1);
                } else {
                    window_copy_redraw_lines(wme, (*data).cy, 2);
                }
            }
        }

        let mut px;
        let mut py;
        if norectsel {
            py = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
            px = window_copy_find_length(wme, py);
            if ((*data).cx >= (*data).lastsx && (*data).cx != px) || (*data).cx > px {
                window_copy_update_cursor(wme, px, (*data).cy);
                if window_copy_update_selection(wme, 1, 0) != 0 {
                    window_copy_redraw_lines(wme, (*data).cy, 1);
                }
            }
        }

        if (*data).lineflag == line_sel::LINE_SEL_LEFT_RIGHT {
            py = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
            if (*data).rectflag {
                px = (*data).backing.grid.sx;
            } else {
                px = window_copy_find_length(wme, py);
            }
            window_copy_update_cursor(wme, px, (*data).cy);
            if window_copy_update_selection(wme, 1, 0) != 0 {
                window_copy_redraw_lines(wme, (*data).cy, 1);
            }
        } else if (*data).lineflag == line_sel::LINE_SEL_RIGHT_LEFT {
            window_copy_update_cursor(wme, 0, (*data).cy);
            if window_copy_update_selection(wme, 1, 0) != 0 {
                window_copy_redraw_lines(wme, (*data).cy, 1);
            }
        }
    }
}

pub unsafe fn window_copy_cursor_down(wme: *mut window_mode_entry, scroll_only: i32) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).screen;

        let norectsel = (*data).screen.sel.is_none() || !(*data).rectflag;
        let oy = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        let ox = window_copy_find_length(wme, oy);
        if norectsel && (*data).cx != ox {
            (*data).lastcx = (*data).cx;
            (*data).lastsx = ox;
        }

        if (*data).lineflag == line_sel::LINE_SEL_RIGHT_LEFT && oy == (*data).endsely {
            window_copy_other_end(wme);
        }

        if scroll_only != 0 || (*data).cy == screen_size_y(s) - 1 {
            if norectsel {
                (*data).cx = (*data).lastcx;
            }
            window_copy_scroll_up(wme, 1);
            if scroll_only != 0 && (*data).cy > 0 {
                window_copy_redraw_lines(wme, (*data).cy - 1, 2);
            }
        } else {
            if norectsel {
                window_copy_update_cursor(wme, (*data).lastcx, (*data).cy + 1);
            } else {
                window_copy_update_cursor(wme, (*data).cx, (*data).cy + 1);
            }
            if window_copy_update_selection(wme, 1, 0) != 0 {
                window_copy_redraw_lines(wme, (*data).cy - 1, 2);
            }
        }

        let mut px;
        let mut py;
        if norectsel {
            py = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
            px = window_copy_find_length(wme, py);
            if ((*data).cx >= (*data).lastsx && (*data).cx != px) || (*data).cx > px {
                window_copy_update_cursor(wme, px, (*data).cy);
                if window_copy_update_selection(wme, 1, 0) != 0 {
                    window_copy_redraw_lines(wme, (*data).cy, 1);
                }
            }
        }

        if (*data).lineflag == line_sel::LINE_SEL_LEFT_RIGHT {
            py = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
            if (*data).rectflag {
                px = (*data).backing.grid.sx;
            } else {
                px = window_copy_find_length(wme, py);
            }
            window_copy_update_cursor(wme, px, (*data).cy);
            if window_copy_update_selection(wme, 1, 0) != 0 {
                window_copy_redraw_lines(wme, (*data).cy, 1);
            }
        } else if (*data).lineflag == line_sel::LINE_SEL_RIGHT_LEFT {
            window_copy_update_cursor(wme, 0, (*data).cy);
            if window_copy_update_selection(wme, 1, 0) != 0 {
                window_copy_redraw_lines(wme, (*data).cy, 1);
            }
        }
    }
}

pub unsafe fn window_copy_cursor_jump(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let back_s: *mut screen = &raw mut *(*data).backing;

        let mut px = (*data).cx + 1;
        let hsize = screen_hsize(back_s);
        let mut py = hsize + (*data).cy - (*data).oy;
        let oldy = (*data).cy;

        let mut gr = GridReader::new(&mut (*back_s).grid, px, py);
        if gr.cursor_jump(&(*data).jumpchar.expect("a jump has its character")) {
            (px, py) = gr.cursor();
            window_copy_acquire_cursor_down(
                wme,
                hsize,
                screen_size_y(back_s),
                (*data).oy,
                oldy,
                px,
                py,
                0,
            );
        }
    }
}

pub unsafe fn window_copy_cursor_jump_back(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let back_s: *mut screen = &raw mut *(*data).backing;

        let mut px = (*data).cx;
        let hsize = screen_hsize(back_s);
        let mut py = hsize + (*data).cy - (*data).oy;
        let oldy = (*data).cy;

        let mut gr = GridReader::new(&mut (*back_s).grid, px, py);
        gr.cursor_left(0);
        if gr.cursor_jump_back(&(*data).jumpchar.expect("a jump has its character")) {
            (px, py) = gr.cursor();
            window_copy_acquire_cursor_up(wme, hsize, (*data).oy, oldy, px, py);
        }
    }
}

pub unsafe fn window_copy_cursor_jump_to(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let back_s: *mut screen = &raw mut *(*data).backing;

        let mut px = (*data).cx + 2;
        let hsize = screen_hsize(back_s);
        let mut py = hsize + (*data).cy - (*data).oy;
        let oldy = (*data).cy;

        let mut gr = GridReader::new(&mut (*back_s).grid, px, py);
        if gr.cursor_jump(&(*data).jumpchar.expect("a jump has its character")) {
            gr.cursor_left(1);
            (px, py) = gr.cursor();
            window_copy_acquire_cursor_down(
                wme,
                hsize,
                screen_size_y(back_s),
                (*data).oy,
                oldy,
                px,
                py,
                0,
            );
        }
    }
}

pub unsafe fn window_copy_cursor_jump_to_back(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let back_s: *mut screen = &raw mut *(*data).backing;

        let mut px = (*data).cx;
        let hsize = screen_hsize(back_s);
        let mut py = hsize + (*data).cy - (*data).oy;
        let oldy = (*data).cy;

        let mut gr = GridReader::new(&mut (*back_s).grid, px, py);
        gr.cursor_left(0);
        gr.cursor_left(0);
        if gr.cursor_jump_back(&(*data).jumpchar.expect("a jump has its character")) {
            gr.cursor_right(1, 0);
            (px, py) = gr.cursor();
            window_copy_acquire_cursor_up(wme, hsize, (*data).oy, oldy, px, py);
        }
    }
}

pub unsafe fn window_copy_cursor_next_word(wme: *mut window_mode_entry, separators: *const u8) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let back_s: *mut screen = &raw mut *(*data).backing;

        let mut px = (*data).cx;
        let hsize = screen_hsize(back_s);
        let mut py = hsize + (*data).cy - (*data).oy;
        let oldy = (*data).cy;

        let sep = CStr::from_ptr(separators.cast());
        let mut gr = GridReader::new(&mut (*back_s).grid, px, py);
        gr.cursor_next_word(sep);
        (px, py) = gr.cursor();
        window_copy_acquire_cursor_down(
            wme,
            hsize,
            screen_size_y(back_s),
            (*data).oy,
            oldy,
            px,
            py,
            0,
        );
    }
}

/// Compute the next place where a word ends.
pub unsafe fn window_copy_cursor_next_word_end_pos(
    wme: *mut window_mode_entry,
    separators: *const u8,
    ppx: *mut u32,
    ppy: *mut u32,
) {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let oo: *mut options = (*window_pane_window(wp)).options;
        let back_s: *mut screen = &raw mut *(*data).backing;

        let mut px = (*data).cx;
        let hsize = screen_hsize(back_s);
        let mut py = hsize + (*data).cy - (*data).oy;

        let sep = CStr::from_ptr(separators.cast());
        let mut gr = GridReader::new(&mut (*back_s).grid, px, py);
        if modekey::try_from(options_get_number_(oo, "mode-keys") as i32) == Ok(modekey::MODEKEY_VI)
        {
            if !gr.in_set(WHITESPACE) {
                gr.cursor_right(0, 0);
            }
            gr.cursor_next_word_end(sep);
            gr.cursor_left(1);
        } else {
            gr.cursor_next_word_end(sep);
        }
        (px, py) = gr.cursor();
        *ppx = px;
        *ppy = py;
    }
}

/// Move to the next place where a word ends.
pub unsafe fn window_copy_cursor_next_word_end(
    wme: *mut window_mode_entry,
    separators: *const u8,
    no_reset: i32,
) {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let oo: *mut options = (*window_pane_window(wp)).options;
        let back_s: *mut screen = &raw mut *(*data).backing;

        let mut px = (*data).cx;
        let hsize = screen_hsize(back_s);
        let mut py = hsize + (*data).cy - (*data).oy;
        let oldy = (*data).cy;

        let sep = CStr::from_ptr(separators.cast());
        let mut gr = GridReader::new(&mut (*back_s).grid, px, py);
        if modekey::try_from(options_get_number_(oo, "mode-keys") as i32) == Ok(modekey::MODEKEY_VI)
        {
            if !gr.in_set(WHITESPACE) {
                gr.cursor_right(0, 0);
            }
            gr.cursor_next_word_end(sep);
            gr.cursor_left(1);
        } else {
            gr.cursor_next_word_end(sep);
        }
        (px, py) = gr.cursor();
        window_copy_acquire_cursor_down(
            wme,
            hsize,
            screen_size_y(back_s),
            (*data).oy,
            oldy,
            px,
            py,
            no_reset,
        );
    }
}

/// Compute the previous place where a word begins.
pub unsafe fn window_copy_cursor_previous_word_pos(
    wme: *mut window_mode_entry,
    separators: *const u8,
    ppx: *mut u32,
    ppy: *mut u32,
) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let back_s: *mut screen = &raw mut *(*data).backing;

        let mut px = (*data).cx;
        let hsize = screen_hsize(back_s);
        let mut py = hsize + (*data).cy - (*data).oy;

        let sep = CStr::from_ptr(separators.cast());
        let mut gr = GridReader::new(&mut (*back_s).grid, px, py);
        gr.cursor_previous_word(
            sep,
            // already=
            0,
            // stop_at_eol=
            true,
        );
        (px, py) = gr.cursor();
        *ppx = px;
        *ppy = py;
    }
}

/// Move to the previous place where a word begins.
pub unsafe fn window_copy_cursor_previous_word(
    wme: *mut window_mode_entry,
    separators: *const u8,
    already: i32,
) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let w: *mut window = window_pane_window(pane_ptr_from_id((*wme).wp));
        let back_s: *mut screen = &raw mut *(*data).backing;

        let stop_at_eol = matches!(modekey::try_from(options_get_number_((*w).options, "mode-keys") as i32), Ok(modekey::MODEKEY_EMACS));

        let mut px = (*data).cx;
        let hsize = screen_hsize(back_s);
        let mut py = hsize + (*data).cy - (*data).oy;
        let oldy = (*data).cy;

        let sep = CStr::from_ptr(separators.cast());
        let mut gr = GridReader::new(&mut (*back_s).grid, px, py);
        gr.cursor_previous_word(sep, already, stop_at_eol);
        (px, py) = gr.cursor();
        window_copy_acquire_cursor_up(wme, hsize, (*data).oy, oldy, px, py);
    }
}

pub unsafe fn window_copy_cursor_prompt(
    wme: *mut window_mode_entry,
    direction: i32,
    args: *const u8,
) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut *(*data).backing;
        let gd: *mut Grid = &raw mut *(*s).grid;
        let mut line = (*gd).hsize - (*data).oy + (*data).cy;

        let line_flag = if !args.is_null() && streq_(args, "-o") {
            GridLineFlag::START_OUTPUT
        } else {
            GridLineFlag::START_PROMPT
        };

        let end_line: u32;
        let add: i32;
        if direction == 0 {
            // up
            add = -1;
            end_line = 0;
        } else {
            // down
            add = 1;
            end_line = (*gd).hsize + (*gd).sy - 1;
        }

        if line == end_line {
            return;
        }
        loop {
            if line == end_line {
                return;
            }
            line = line.wrapping_add_signed(add);

            if (*gd).get_line(line).flags.intersects(line_flag) {
                break;
            }
        }

        (*data).cx = 0;
        if line > (*gd).hsize {
            (*data).cy = line - (*gd).hsize;
            (*data).oy = 0;
        } else {
            (*data).cy = 0;
            (*data).oy = (*gd).hsize - line;
        }

        window_copy_update_selection(wme, 1, 0);
        window_copy_redraw_screen(wme);
    }
}

pub unsafe fn window_copy_scroll_up(wme: *mut window_mode_entry, mut ny: u32) {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).screen;
        let mut ctx = screen_write_ctx::new();

        if (*data).oy < ny {
            ny = (*data).oy;
        }
        if ny == 0 {
            return;
        }
        (*data).oy -= ny;

        if (*data).searchmark.is_some() && !(*data).timeout {
            window_copy_search_marks(wme, null_mut(), (*data).searchregex as i32, 1);
        }
        window_copy_update_selection(wme, 0, 0);

        screen_write_start_pane(&raw mut ctx, wp, null_mut());
        screen_write_cursormove(&raw mut ctx, 0, 0, 0);
        screen_write_deleteline(&raw mut ctx, ny, 8);
        window_copy_write_lines(wme, &raw mut ctx, screen_size_y(s) - ny, ny);
        window_copy_write_line(wme, &raw mut ctx, 0);
        if screen_size_y(s) > 1 {
            window_copy_write_line(wme, &raw mut ctx, 1);
        }
        if screen_size_y(s) > 3 {
            window_copy_write_line(wme, &raw mut ctx, screen_size_y(s) - 2);
        }
        if (*s).sel.is_some() && screen_size_y(s) > ny {
            window_copy_write_line(wme, &raw mut ctx, screen_size_y(s) - ny - 1);
        }
        screen_write_cursormove(&raw mut ctx, (*data).cx as i32, (*data).cy as i32, 0);
        screen_write_stop(&raw mut ctx);
    }
}

pub unsafe fn window_copy_scroll_down(wme: *mut window_mode_entry, mut ny: u32) {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).screen;
        let mut ctx = screen_write_ctx::new();

        if ny > (*data).backing.grid.hsize {
            return;
        }

        if (*data).oy > (*data).backing.grid.hsize - ny {
            ny = (*data).backing.grid.hsize - (*data).oy;
        }
        if ny == 0 {
            return;
        }
        (*data).oy += ny;

        if (*data).searchmark.is_some() && !(*data).timeout {
            window_copy_search_marks(wme, null_mut(), (*data).searchregex as i32, 1);
        }
        window_copy_update_selection(wme, 0, 0);

        screen_write_start_pane(&raw mut ctx, wp, null_mut());
        screen_write_cursormove(&raw mut ctx, 0, 0, 0);
        screen_write_insertline(&raw mut ctx, ny, 8);
        window_copy_write_lines(wme, &raw mut ctx, 0, ny);
        if (*s).sel.is_some() && screen_size_y(s) > ny {
            window_copy_write_line(wme, &raw mut ctx, ny);
        } else if ny == 1 {
            window_copy_write_line(wme, &raw mut ctx, 1);
        } /* nuke position */
        screen_write_cursormove(&raw mut ctx, (*data).cx as i32, (*data).cy as i32, 0);
        screen_write_stop(&raw mut ctx);
    }
}

pub unsafe fn window_copy_rectangle_set(wme: *mut window_mode_entry, rectflag: bool) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        (*data).rectflag = rectflag;

        let py = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        let px = window_copy_find_length(wme, py);
        if (*data).cx > px {
            window_copy_update_cursor(wme, px, (*data).cy);
        }

        window_copy_update_selection(wme, 1, 0);
        window_copy_redraw_screen(wme);
    }
}

pub unsafe fn window_copy_move_mouse(m: *mut mouse_event) {
    unsafe {
        let Some(wp) = cmd_mouse_pane(&*m, null_mut(), null_mut()) else {
            return;
        };
        let wme = (*wp.as_ptr()).modes.first().copied().unwrap_or(null_mut());
        if wme.is_null() {
            return;
        }
        if (*wme).mode != &WINDOW_COPY_MODE && (*wme).mode != &WINDOW_VIEW_MODE {
            return;
        }

        let mut x = 0;
        let mut y = 0;
        if cmd_mouse_at(wp.as_ptr(), &*m, &raw mut x, &raw mut y, 0) != 0 {
            return;
        }

        window_copy_update_cursor(wme, x, y);
    }
}

pub unsafe fn window_copy_start_drag(c: *mut client, m: *mut mouse_event) {
    unsafe {
        if c.is_null() {
            return;
        }

        let Some(wp) = cmd_mouse_pane(&*m, null_mut(), null_mut()) else {
            return;
        };
        let wme = (*wp.as_ptr()).modes.first().copied().unwrap_or(null_mut());
        if wme.is_null() {
            return;
        }
        if (*wme).mode != &WINDOW_COPY_MODE && (*wme).mode != &WINDOW_VIEW_MODE {
            return;
        }

        let mut x = 0;
        let mut y = 0;
        if cmd_mouse_at(wp.as_ptr(), &*m, &raw mut x, &raw mut y, 1) != 0 {
            return;
        }

        (*c).mouse.take_drag(MouseDrag::CopySelection, Some(MouseDrag::CopySelection));

        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let yg = (*data).backing.grid.hsize + y - (*data).oy;
        if x < (*data).selrx || x > (*data).endselrx || yg != (*data).selry {
            (*data).selflag = selflag::SEL_CHAR;
        }
        match (*data).selflag {
            selflag::SEL_WORD => {
                if (*data).separators.is_some() {
                    window_copy_update_cursor(wme, x, y);
                    window_copy_cursor_previous_word_pos(
                        wme,
                        window_copy_separators((*data).separators.as_deref()),
                        &raw mut x,
                        &raw mut y,
                    );
                    y -= (*data).backing.grid.hsize - (*data).oy;
                }
                window_copy_update_cursor(wme, x, y);
            }
            selflag::SEL_LINE => window_copy_update_cursor(wme, 0, y),
            selflag::SEL_CHAR => {
                window_copy_update_cursor(wme, x, y);
                window_copy_start_selection(wme);
            }
        }

        window_copy_redraw_screen(wme);
        window_copy_drag_update(c, m);
    }
}

pub unsafe fn window_copy_drag_update(c: *mut client, m: *mut mouse_event) {
    unsafe {
        let mut x: u32 = 0;
        let mut y: u32 = 0;

        if c.is_null() {
            return;
        }

        let Some(wp) = cmd_mouse_pane(&*m, null_mut(), null_mut()) else {
            return;
        };
        let wme: *mut window_mode_entry = (*wp.as_ptr()).modes.first().copied().unwrap_or(null_mut());
        if wme.is_null() {
            return;
        }
        if (*wme).mode != &WINDOW_COPY_MODE && (*wme).mode != &WINDOW_VIEW_MODE {
            return;
        }

        let data: *mut window_copy_mode_data = (*wme).data.cast();
        (*data).dragtimer = None;

        if cmd_mouse_at(wp.as_ptr(), &*m, &raw mut x, &raw mut y, 0) != 0 {
            return;
        }
        let old_cx = (*data).cx;
        let old_cy = (*data).cy;

        window_copy_update_cursor(wme, x, y);
        if window_copy_update_selection(wme, 1, 0) != 0 {
            window_copy_redraw_selection(wme, old_cy);
        }
        let pane_id = (*wme).wp.unwrap();
        if old_cy != (*data).cy || old_cx == (*data).cx {
            if y == 0 {
                window_copy_drag_arm(data, pane_id);
                window_copy_cursor_up(wme, 1);
            } else if y == screen_size_y(&(*data).screen) - 1 {
                window_copy_drag_arm(data, pane_id);
                window_copy_cursor_down(wme, 1);
            }
        }
    }
}

pub unsafe fn window_copy_drag_release(c: *mut client, m: *mut mouse_event) {
    unsafe {
        if c.is_null() {
            return;
        }

        let Some(wp) = cmd_mouse_pane(&*m, null_mut(), null_mut()) else {
            return;
        };
        let wme = (*wp.as_ptr()).modes.first().copied().unwrap_or(null_mut());
        if wme.is_null() {
            return;
        }
        if (*wme).mode != &raw const WINDOW_COPY_MODE && (*wme).mode != &raw const WINDOW_VIEW_MODE
        {
            return;
        }

        let data: *mut window_copy_mode_data = (*wme).data.cast();
        (*data).dragtimer = None;
    }
}

pub unsafe fn window_copy_jump_to_mark(wme: *mut window_mode_entry) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        let tmx = (*data).cx;
        let tmy = (*data).backing.grid.hsize + (*data).cy - (*data).oy;
        (*data).cx = (*data).mx;
        if (*data).my < (*data).backing.grid.hsize {
            (*data).cy = 0;
            (*data).oy = (*data).backing.grid.hsize - (*data).my;
        } else {
            (*data).cy = (*data).my - (*data).backing.grid.hsize;
            (*data).oy = 0;
        }
        (*data).mx = tmx;
        (*data).my = tmy;
        (*data).showmark = true;
        window_copy_update_selection(wme, 0, 0);
        window_copy_redraw_screen(wme);
    }
}

/// Scroll up if the cursor went off the visible screen.
pub unsafe fn window_copy_acquire_cursor_up(
    wme: *mut window_mode_entry,
    hsize: u32,
    oy: u32,
    oldy: u32,
    px: u32,
    py: u32,
) {
    unsafe {
        let yy = hsize - oy;
        let mut ny;
        let nd;
        let cy;
        if py < yy {
            ny = yy - py;
            cy = 0;
            nd = 1;
        } else {
            ny = 0;
            cy = py - yy;
            nd = oldy - cy + 1;
        }
        while ny > 0 {
            window_copy_cursor_up(wme, 1);
            ny -= 1;
        }
        window_copy_update_cursor(wme, px, cy);
        if window_copy_update_selection(wme, 1, 0) != 0 {
            window_copy_redraw_lines(wme, cy, nd);
        }
    }
}

/// Scroll down if the cursor went off the visible screen.
unsafe fn window_copy_acquire_cursor_down(
    wme: *mut window_mode_entry,
    hsize: u32,
    sy: u32,
    oy: u32,
    mut oldy: u32,
    px: u32,
    py: u32,
    no_reset: i32,
) {
    unsafe {
        let cy = oy + py - hsize;
        let yy = sy - 1;
        let mut ny;
        let nd;
        if cy > yy {
            ny = cy - yy;
            oldy = yy;
            nd = 1;
        } else {
            ny = 0;
            nd = cy - oldy + 1;
        }
        while ny > 0 {
            window_copy_cursor_down(wme, 1);
            ny -= 1;
        }
        if cy > yy {
            window_copy_update_cursor(wme, px, yy);
        } else {
            window_copy_update_cursor(wme, px, cy);
        }
        if window_copy_update_selection(wme, 1, no_reset) != 0 {
            window_copy_redraw_lines(wme, oldy, nd);
        }
    }
}
