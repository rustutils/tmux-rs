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

mod command;
mod draw;
mod motion;
mod select;
mod state;

use self::command::{Action, AdapterCommand, Command, CommandInput};
use self::state::{
    CopyHost, CopyLook, CopyMode, LineNumbers, cursordrag, line_sel, selflag, window_copy, window_copy_mark,
};
use crate::options_::*;
use crate::format_env::format_engine_expand;
use crate::screen_write::CtxSink;
use tmux_format::draw::Drawn;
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
        Some(&raw mut *(*(*wme).data.cast::<window_copy_mode_data>()).mode.backing)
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

pub struct window_copy_cmd_state {
    wme: *mut window_mode_entry,
    /// The arguments of send-keys: its own flags (-F) and the command's
    /// name as argument 0.
    args: *mut args,
    /// The command's own arguments, parsed with its template (3.8's
    /// wargs): argument 0 is the first after the name.
    wargs: *mut args,
    m: *mut mouse_event,

    /// The client the command came from, looked up where it is read.
    c: Option<ClientId>,
    s: Option<SessionId>,
    wl: Option<WinlinkId>,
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

/// What copy mode and view mode keep for one pane: the safe core and what
/// is not converted yet.
///
/// It lives in a Box from `window_copy_common_init` until `window_copy_free` and
/// must never move: the mode entry (`window_mode_entry.screen`) and the pane's
/// screen pointer point at the core's `screen` field.
///
/// A reference to `mode` is made for one call of a method of the core and
/// never held across a call into C-shaped code. Code that is not converted
/// reads and writes the core's fields through the pointer
/// (`(*data).mode.cx`).
pub struct window_copy_mode_data {
    /// The state the safe core decides and draws with.
    mode: CopyMode,

    /// A line was written to the backing screen (view mode).
    backing_written: bool,
    /// The screen a line with escape sequences is parsed into before it is
    /// copied to the backing screen. Only view mode has one.
    writing: Option<Box<screen>>,
    /// The parser of lines written to view mode, null in copy mode.
    ictx: *mut input_ctx,

    /// The timer that scrolls while a drag is held at the pane's edge.
    dragtimer: Option<TimerHandle>,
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

        if (*data).mode.cy == 0 {
            window_copy_drag_arm(data, pane_id);
            window_copy_cursor_up(wme, 1);
        } else if (*data).mode.cy == screen_size_y(&raw mut (*data).mode.screen) - 1 {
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

        let modekeys = modekey::try_from(
            options_get_number_((*window_pane_window(wp)).options, "mode-keys") as i32,
        )
        .expect("invalid modekey");
        let mut mode = CopyMode::new(
            screen::new(screen_size_x(base), screen_size_y(base), 0),
            backing,
            modekeys,
        );
        mode.searchtype = searchtype;
        mode.searchregex = searchregex;
        mode.searchstr = searchstr;

        let data: *mut window_copy_mode_data = Box::into_raw(Box::new(window_copy_mode_data {
            mode,
            backing_written: false,
            writing: None,
            ictx: null_mut(),
            dragtimer: None,
        }));
        // The mode's screen starts with the global cursor colour and
        // style, as 3.8 does.
        screen_set_default_cursor(&raw mut (*data).mode.screen, GLOBAL_W_OPTIONS);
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

        (*data).mode.cx = cx;
        if cy < (*data).mode.backing.grid.hsize {
            (*data).mode.cy = 0;
            (*data).mode.oy = (*data).mode.backing.grid.hsize - cy;
        } else {
            (*data).mode.cy = cy - (*data).mode.backing.grid.hsize;
            (*data).mode.oy = 0;
        }

        (*data).mode.scroll_exit = args_has(args, 'e');
        (*data).mode.hide_position = args_has(args, 'H');

        if let Some(hl) = &(*base).hyperlinks {
            // The set screen::new made is dropped here (upstream 314f0ae9).
            (*data).mode.screen.hyperlinks = Some(hl.clone());
        }
        let option = window_copy_line_numbers_option(wme);
        ((*data).mode.screen.cx, (*data).mode.screen.cy) = (*data).mode.screen_cursor(option);
        (*data).mode.mx = (*data).mode.cx;
        (*data).mode.my = (*data).mode.backing.grid.hsize + (*data).mode.cy - (*data).mode.oy;
        (*data).mode.showmark = false;

        // The pane does not show the mode's screen yet.
        window_copy_draw_screen(wme, |mode, sink, look, host| {
            mode.redraw_screen(sink, look, host);
        });

        &raw mut (*data).mode.screen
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
        (*data).mode.viewmode = true;
        (*data).mode.line_numbers = 0;

        (*data).writing = Some(Box::new(screen::new(sx, screen_size_y(base), 0)));
        (*data).ictx = input_init(null_mut(), null_mut(), null_mut());
        (*data).mode.mx = (*data).mode.cx;
        (*data).mode.my = (*data).mode.backing.grid.hsize + (*data).mode.cy - (*data).mode.oy;
        (*data).mode.showmark = false;

        &raw mut (*data).mode.screen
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
        let backing: *mut screen = &raw mut *(*data).mode.backing;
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

        let old_hsize = (*data).mode.backing.grid.hsize;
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

        (*data).mode.oy += (*data).mode.backing.grid.hsize - old_hsize;

        screen_write_start_pane(&raw mut ctx, wp, &raw mut (*data).mode.screen);

        // If the history has changed, draw the top line.
        // (If there's any history at all, it has changed.)
        if (*data).mode.backing.grid.hsize != 0 {
            window_copy_redraw_lines(wme, 0, 1);
        }

        // Write the new lines.
        window_copy_redraw_lines(wme, old_cy, (*backing).cy - old_cy + 1);

        screen_write_stop(&raw mut ctx);
    }
}

/// Turns line numbers on or off in the pane's copy mode, if copy mode
/// (not view mode) is its first mode (`window_copy_set_line_numbers`).
/// On follows the copy-mode-line-numbers option.
///
/// # Safety
/// `wp` must be a registered pane.
pub unsafe fn window_copy_set_line_numbers(wp: *mut window_pane, enabled: bool) {
    unsafe {
        let wme = (*wp).modes.first().copied().unwrap_or(null_mut());
        if wme.is_null() || !std::ptr::eq((*wme).mode, &raw const WINDOW_COPY_MODE) {
            return;
        }
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.set_line_numbers(sink, look, host, enabled, false);
        });
    }
}

pub unsafe fn window_copy_pageup(wp: *mut window_pane, half_page: i32) {
    unsafe {
        window_copy_pageup1((*wp).modes.first().copied().unwrap_or(null_mut()), half_page);
    }
}

/// Moves a page, or with `half_page` half a page, into the history.
pub unsafe fn window_copy_pageup1(wme: *mut window_mode_entry, half_page: i32) {
    unsafe {
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.pageup(sink, look, host, half_page != 0);
        });
    }
}

pub unsafe fn window_copy_pagedown(wp: *mut window_pane, half_page: i32, scroll_exit: bool) {
    unsafe {
        if window_copy_pagedown1((*wp).modes.first().copied().unwrap_or(null_mut()), half_page, scroll_exit) {
            window_pane_reset_mode(wp);
        }
    }
}

/// Moves a page, or with `half_page` half a page, towards the end.
/// Returns true when the mode is to end: `scroll_exit` is set and the
/// view reached the end.
pub unsafe fn window_copy_pagedown1(
    wme: *mut window_mode_entry,
    half_page: i32,
    scroll_exit: bool,
) -> bool {
    unsafe {
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.pagedown(sink, look, host, half_page != 0, scroll_exit)
        })
    }
}

pub unsafe fn window_copy_get_word(wp: *mut window_pane, x: u32, y: u32) -> String {
    unsafe {
        let wme: *mut window_mode_entry = (*wp).modes.first().copied().unwrap_or(null_mut());
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        // From the pane's contents, not from what the mode draws: the
        // mode's screen has the position text and no tabs (3.8).
        let gd: *mut Grid = &raw mut *(*data).mode.backing.grid;

        format_grid_word(gd, x, (*gd).hsize + y - (*data).mode.oy)
    }
}

pub unsafe fn window_copy_get_line(wp: *mut window_pane, y: u32) -> String {
    unsafe {
        let wme: *mut window_mode_entry = (*wp).modes.first().copied().unwrap_or(null_mut());
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let gd: *mut Grid = &raw mut *(*data).mode.backing.grid;

        format_grid_line(gd, (*gd).hsize + y - (*data).mode.oy)
    }
}

pub unsafe fn window_copy_cursor_hyperlink_cb(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp = format_get_pane(ft);
        let wme = (*wp).modes.first().copied().unwrap_or(null_mut());
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let gd: *mut Grid = &raw mut *(*data).mode.screen.grid;

        format_grid_hyperlink(
            gd,
            (*data).mode.cx,
            (*gd).hsize + (*data).mode.cy,
            &raw mut (*data).mode.screen,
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

        window_copy_get_word(wp, (*data).mode.cx, (*data).mode.cy).into()
    }
}

pub unsafe fn window_copy_cursor_line_cb(ft: &format_tree) -> format_table_type {
    unsafe {
        let wp: *mut window_pane = format_get_pane(ft);
        let wme: *mut window_mode_entry = (*wp).modes.first().copied().unwrap_or(null_mut());
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        window_copy_get_line(wp, (*data).mode.cy).into()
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

/// Adds the mode's formats to `ft` (`window_copy_formats`): the values
/// the core works out, and callbacks for the word, line, hyperlink and
/// match under the cursor.
pub unsafe fn window_copy_formats(wme: *mut window_mode_entry, ft: *mut format_tree) {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let oo = (*window_pane_window(pane_ptr_from_id((*wme).wp))).options;
        let numbers = LineNumbers::from_option(options_get_number_(oo, "copy-mode-line-numbers"));

        for (name, value) in (*data).mode.format_values(numbers) {
            format_add!(ft, name, "{}", value);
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
        let search = (*data).mode.searchmark.is_some();

        window_copy_clear_selection(wme);
        window_copy_clear_marks(wme);

        window_copy_draw_screen(wme, |mode, sink, look, host| {
            mode.write_screen(sink, look, host);
        });

        if search && !(*data).mode.timeout {
            window_copy_search_marks(
                &raw mut (*data).mode,
                null_mut(),
                (*data).mode.searchregex as i32,
                0,
            );
        }
        (*data).mode.searchx = (*data).mode.cx as i32;
        (*data).mode.searchy = (*data).mode.cy as i32;
        (*data).mode.searcho = (*data).mode.oy as i32;
    }
}

pub unsafe fn window_copy_resize(wme: NonNull<window_mode_entry>, sx: u32, sy: u32) {
    unsafe {
        let wme = wme.as_ptr();
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).mode.screen;
        let gd: *mut Grid = &raw mut *(*data).mode.backing.grid;
        let mut wx = 0;
        let mut wy = 0;
        // int reflow;

        screen_resize(s, sx, sy, 0);
        let mut cx = (*data).mode.cx;
        // The history may have shrunk below the scroll offset (upstream
        // 022b5cf1), which would underflow below.
        if (*data).mode.oy > (*gd).hsize + (*data).mode.cy {
            (*data).mode.oy = (*gd).hsize + (*data).mode.cy;
        }
        let mut cy = (*gd).hsize + (*data).mode.cy - (*data).mode.oy;
        let reflow = (*gd).sx != sx;
        if reflow {
            (wx, wy) = (*gd).wrap_position(cx, cy);
        }
        (*data).mode.backing.resize_cursor(sx, sy, true, false, false);
        if reflow {
            (cx, cy) = (*gd).unwrap_position(wx, wy);
        }

        (*data).mode.cx = cx;
        if cy < (*gd).hsize {
            (*data).mode.cy = 0;
            (*data).mode.oy = (*gd).hsize - cy;
        } else {
            (*data).mode.cy = cy - (*gd).hsize;
            (*data).mode.oy = 0;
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
        let ss = args_string((*cs).wargs, 0);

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
            (*data).mode.searchstr = Some(
                std::ffi::CStr::from_ptr(expanded.cast())
                    .to_string_lossy()
                    .into_owned(),
            );
            free_(expanded);
        } else {
            (*data).mode.searchstr = Some(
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
) -> Action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let s = (*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());

        if !s.is_null() {
            window_copy_append_selection(wme);
        }
        window_copy_clear_selection(wme);
        Action::Redraw
    }
}

pub unsafe fn window_copy_cmd_append_selection_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let wme = (*cs).wme;
        let s = (*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());

        if !s.is_null() {
            window_copy_append_selection(wme);
        }
        window_copy_clear_selection(wme);
        Action::Cancel
    }
}

pub unsafe fn window_copy_cmd_begin_selection(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme.cast();
        let c: *mut client = (*cs).c.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let m = (*cs).m;
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        if !m.is_null() {
            window_copy_start_drag(c, m);
            return Action::Move;
        }

        (*data).mode.lineflag = line_sel::LINE_SEL_NONE;
        (*data).mode.selflag = selflag::SEL_CHAR;
        window_copy_start_selection(wme);
        Action::Redraw
    }
}

pub unsafe fn window_copy_do_copy_end_of_line(
    cs: *mut window_copy_cmd_state,
    pipe: i32,
    cancel: i32,
) -> Action {
    unsafe {
        let set_paste = !args_has((*cs).wargs, 'P');
        let set_clip = !args_has((*cs).wargs, 'C');
        let wme = (*cs).wme;
        let c: *mut client = (*cs).c.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let s = (*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl = (*cs).wl;
        let wp = pane_ptr_from_id((*wme).wp);
        let count = args_count((*cs).wargs);
        let mut np = (*wme).prefix;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut prefix = null_mut();
        let mut command = null_mut();
        let arg1 = args_string((*cs).wargs, 0);
        let arg2 = args_string((*cs).wargs, 1);

        if pipe != 0 {
            if count == 2 {
                prefix = format_single_bytes(null_mut(), arg2, c, s, wl, wp);
            }
            if !s.is_null() && count > 0 && *arg1 != b'\0' {
                command = format_single_bytes(null_mut(), arg1, c, s, wl, wp);
            }
        } else if count == 1 {
            prefix = format_single_bytes(null_mut(), arg1, c, s, wl, wp);
        }

        let ocx = (*data).mode.cx;
        let ocy = (*data).mode.cy;
        let ooy = (*data).mode.oy;

        window_copy_start_selection(wme);
        while np > 1 {
            window_copy_cursor_down(wme, 0);
            np -= 1;
        }
        window_copy_cursor_end_of_line(wme);

        if !s.is_null() {
            if pipe != 0 {
                window_copy_copy_pipe(wme, s, prefix, command, set_paste, set_clip);
            } else {
                window_copy_copy_selection(wme, prefix, set_paste, set_clip);
            }

            if cancel != 0 {
                free_(prefix);
                free_(command);
                return Action::Cancel;
            }
        }
        window_copy_clear_selection(wme);

        (*data).mode.cx = ocx;
        (*data).mode.cy = ocy;
        (*data).mode.oy = ooy;

        free_(prefix);
        free_(command);
        Action::Redraw
    }
}

pub unsafe fn window_copy_cmd_copy_end_of_line(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe { window_copy_do_copy_end_of_line(cs, 0, 0) }
}

pub unsafe fn window_copy_cmd_copy_end_of_line_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe { window_copy_do_copy_end_of_line(cs, 0, 1) }
}

pub unsafe fn window_copy_cmd_copy_pipe_end_of_line(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe { window_copy_do_copy_end_of_line(cs, 1, 0) }
}

pub unsafe fn window_copy_cmd_copy_pipe_end_of_line_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe { window_copy_do_copy_end_of_line(cs, 1, 1) }
}

pub unsafe fn window_copy_do_copy_line(
    cs: *mut window_copy_cmd_state,
    pipe: i32,
    cancel: i32,
) -> Action {
    unsafe {
        let set_paste = !args_has((*cs).wargs, 'P');
        let set_clip = !args_has((*cs).wargs, 'C');
        let wme: *mut window_mode_entry = (*cs).wme;
        let c: *mut client = (*cs).c.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let s = (*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl = (*cs).wl;
        let wp = pane_ptr_from_id((*wme).wp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let count = args_count((*cs).wargs);
        let mut np = (*wme).prefix;
        // ocx, ocy, ooy;
        let mut prefix = null_mut();
        let mut command = null_mut();

        let arg1 = args_string((*cs).wargs, 0);
        let arg2 = args_string((*cs).wargs, 1);

        if pipe != 0 {
            if count == 2 {
                prefix = format_single_bytes(null_mut(), arg2, c, s, wl, wp);
            }
            if !s.is_null() && count > 0 && *arg1 != b'\0' {
                command = format_single_bytes(null_mut(), arg1, c, s, wl, wp);
            }
        } else if count == 1 {
            prefix = format_single_bytes(null_mut(), arg1, c, s, wl, wp);
        }

        let ocx = (*data).mode.cx;
        let ocy = (*data).mode.cy;
        let ooy = (*data).mode.oy;

        (*data).mode.selflag = selflag::SEL_CHAR;
        window_copy_cursor_start_of_line(wme);
        window_copy_start_selection(wme);
        while np > 1 {
            window_copy_cursor_down(wme, 0);
            np -= 1;
        }
        window_copy_cursor_end_of_line(wme);

        if !s.is_null() {
            if pipe != 0 {
                window_copy_copy_pipe(wme, s, prefix, command, set_paste, set_clip);
            } else {
                window_copy_copy_selection(wme, prefix, set_paste, set_clip);
            }

            if cancel != 0 {
                free_(prefix);
                free_(command);
                return Action::Cancel;
            }
        }
        window_copy_clear_selection(wme);

        (*data).mode.cx = ocx;
        (*data).mode.cy = ocy;
        (*data).mode.oy = ooy;

        free_(prefix);
        free_(command);
        Action::Redraw
    }
}

pub unsafe fn window_copy_cmd_copy_line(cs: *mut window_copy_cmd_state) -> Action {
    unsafe { window_copy_do_copy_line(cs, 0, 0) }
}

pub unsafe fn window_copy_cmd_copy_line_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe { window_copy_do_copy_line(cs, 0, 1) }
}

pub unsafe fn window_copy_cmd_copy_pipe_line(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe { window_copy_do_copy_line(cs, 1, 0) }
}

pub unsafe fn window_copy_cmd_copy_pipe_line_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe { window_copy_do_copy_line(cs, 1, 1) }
}

pub unsafe fn window_copy_cmd_copy_selection_no_clear(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let set_paste = !args_has((*cs).wargs, 'P');
        let set_clip = !args_has((*cs).wargs, 'C');
        let wme: *mut window_mode_entry = (*cs).wme;
        let c: *mut client = (*cs).c.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let s: *mut session = (*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl: Option<WinlinkId> = (*cs).wl;
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let mut prefix = null_mut();
        let arg1 = args_string((*cs).wargs, 0);

        if !arg1.is_null() {
            prefix = format_single_bytes(null_mut(), arg1, c, s, wl, wp);
        }

        if !s.is_null() {
            window_copy_copy_selection(wme, prefix, set_paste, set_clip);
        }

        free_(prefix);
        Action::Nothing
    }
}

pub unsafe fn window_copy_cmd_copy_selection(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let wme = (*cs).wme;

        window_copy_cmd_copy_selection_no_clear(cs);
        window_copy_clear_selection(wme);
        Action::Redraw
    }
}

pub unsafe fn window_copy_cmd_copy_selection_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let wme = (*cs).wme;

        window_copy_cmd_copy_selection_no_clear(cs);
        window_copy_clear_selection(wme);
        Action::Cancel
    }
}

// Scroll line containing the cursor to the given position.

// Scroll line containing the cursor to the bottom.

// Scroll line containing the cursor to the middle.

// Scroll line containing the cursor to the top.

pub unsafe fn window_copy_cmd_search_again(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        if (*data).mode.searchtype == window_copy::WINDOW_COPY_SEARCHUP {
            while np != 0 {
                window_copy_search_up(wme, (*data).mode.searchregex as i32);
                np -= 1;
            }
        } else if (*data).mode.searchtype == window_copy::WINDOW_COPY_SEARCHDOWN {
            while np != 0 {
                window_copy_search_down(wme, (*data).mode.searchregex as i32);
                np -= 1;
            }
        }
        Action::Move
    }
}

pub unsafe fn window_copy_cmd_search_reverse(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        if (*data).mode.searchtype == window_copy::WINDOW_COPY_SEARCHUP {
            while np != 0 {
                window_copy_search_down(wme, (*data).mode.searchregex as i32);
                np -= 1;
            }
        } else if (*data).mode.searchtype == window_copy::WINDOW_COPY_SEARCHDOWN {
            while np != 0 {
                window_copy_search_up(wme, (*data).mode.searchregex as i32);
                np -= 1;
            }
        }
        Action::Move
    }
}

pub unsafe fn window_copy_cmd_copy_pipe_no_clear(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let set_paste = !args_has((*cs).wargs, 'P');
        let set_clip = !args_has((*cs).wargs, 'C');
        let wme: *mut window_mode_entry = (*cs).wme;
        let c: *mut client = (*cs).c.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let s: *mut session = (*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl: Option<WinlinkId> = (*cs).wl;
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let mut command = null_mut();
        let mut prefix = null_mut();
        let arg1 = args_string((*cs).wargs, 0);
        let arg2 = args_string((*cs).wargs, 1);

        if !arg2.is_null() {
            prefix = format_single_bytes(null_mut(), arg2, c, s, wl, wp);
        }

        if !s.is_null() && !arg1.is_null() && *arg1 != b'\0' {
            command = format_single_bytes(null_mut(), arg1, c, s, wl, wp);
        }
        window_copy_copy_pipe(wme, s, prefix, command, set_paste, set_clip);
        free_(command);

        free_(prefix);
        Action::Nothing
    }
}

pub unsafe fn window_copy_cmd_copy_pipe(cs: *mut window_copy_cmd_state) -> Action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;

        window_copy_cmd_copy_pipe_no_clear(cs);
        window_copy_clear_selection(wme);
        Action::Redraw
    }
}

pub unsafe fn window_copy_cmd_copy_pipe_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;

        window_copy_cmd_copy_pipe_no_clear(cs);
        window_copy_clear_selection(wme);
        Action::Cancel
    }
}

pub unsafe fn window_copy_cmd_pipe_no_clear(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let c: *mut client = (*cs).c.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let s: *mut session = (*cs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl: Option<WinlinkId> = (*cs).wl;
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let mut command = null_mut();
        let arg1 = args_string((*cs).wargs, 0);

        if !s.is_null() && !arg1.is_null() && *arg1 != b'\0' {
            command = format_single_bytes(null_mut(), arg1, c, s, wl, wp);
        }
        window_copy_pipe(wme, s, command);
        free_(command);

        Action::Move
    }
}

pub unsafe fn window_copy_cmd_pipe(cs: *mut window_copy_cmd_state) -> Action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;

        window_copy_cmd_pipe_no_clear(cs);
        window_copy_clear_selection(wme);
        Action::Redraw
    }
}

pub unsafe fn window_copy_cmd_pipe_and_cancel(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;

        window_copy_cmd_pipe_no_clear(cs);
        window_copy_clear_selection(wme);
        Action::Cancel
    }
}

pub unsafe fn window_copy_cmd_search_backward(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        if !window_copy_expand_search_string(cs) {
            return Action::Move;
        }

        if (*data).mode.searchstr.is_some() {
            (*data).mode.searchtype = window_copy::WINDOW_COPY_SEARCHUP;
            (*data).mode.searchregex = true;
            (*data).mode.timeout = false;
            while np != 0 {
                window_copy_search_up(wme, 1);
                np -= 1;
            }
        }
        Action::Move
    }
}

pub unsafe fn window_copy_cmd_search_backward_text(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        if !window_copy_expand_search_string(cs) {
            return Action::Move;
        }

        if (*data).mode.searchstr.is_some() {
            (*data).mode.searchtype = window_copy::WINDOW_COPY_SEARCHUP;
            (*data).mode.searchregex = false;
            (*data).mode.timeout = false;
            while np != 0 {
                window_copy_search_up(wme, 0);
                np -= 1;
            }
        }
        Action::Move
    }
}

pub unsafe fn window_copy_cmd_search_forward(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        if !window_copy_expand_search_string(cs) {
            return Action::Move;
        }

        if (*data).mode.searchstr.is_some() {
            (*data).mode.searchtype = window_copy::WINDOW_COPY_SEARCHDOWN;
            (*data).mode.searchregex = true;
            (*data).mode.timeout = false;
            while np != 0 {
                window_copy_search_down(wme, 1);
                np -= 1;
            }
        }
        Action::Move
    }
}

pub unsafe fn window_copy_cmd_search_forward_text(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut np = (*wme).prefix;

        if !window_copy_expand_search_string(cs) {
            return Action::Move;
        }

        if (*data).mode.searchstr.is_some() {
            (*data).mode.searchtype = window_copy::WINDOW_COPY_SEARCHDOWN;
            (*data).mode.searchregex = false;
            (*data).mode.timeout = false;
            while np != 0 {
                window_copy_search_down(wme, 0);
                np -= 1;
            }
        }
        Action::Move
    }
}

pub unsafe fn window_copy_cmd_search_backward_incremental(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut arg1 = args_string((*cs).wargs, 0);
        let ss = (*data).mode.searchstr.clone();
        let mut action = Action::Move;

        (*data).mode.timeout = false;

        // log_debug("%s: %s", __func__, arg1);

        let prefix = *arg1;
        arg1 = arg1.add(1);
        let arg1_str = std::ffi::CStr::from_ptr(arg1.cast()).to_string_lossy();
        if (*data).mode.searchx == -1 || (*data).mode.searchy == -1 {
            (*data).mode.searchx = (*data).mode.cx as i32;
            (*data).mode.searchy = (*data).mode.cy as i32;
            (*data).mode.searcho = (*data).mode.oy as i32;
        } else if ss.as_deref().is_some_and(|s| s != arg1_str.as_ref()) {
            (*data).mode.cx = (*data).mode.searchx as u32;
            (*data).mode.cy = (*data).mode.searchy as u32;
            (*data).mode.oy = (*data).mode.searcho as u32;
            // 3.8 then puts the cursor at the limit of its line, wherever
            // it was on the line.
            let py = (*data).mode.cursor_line();
            let keys = window_copy_keys(wme);
            (*data).mode.cx = (*data).mode.cursor_limit(py, false, keys);
            action = Action::Redraw;
        }
        if *arg1 == b'\0' {
            window_copy_clear_marks(wme);
            return Action::Redraw;
        }
        let arg1_owned = arg1_str.into_owned();
        match prefix {
            b'=' | b'-' => {
                (*data).mode.searchtype = window_copy::WINDOW_COPY_SEARCHUP;
                (*data).mode.searchregex = false;
                (*data).mode.searchstr = Some(arg1_owned);
                if !window_copy_search_up(wme, 0) {
                    window_copy_clear_marks(wme);
                    return Action::Redraw;
                }
            }
            b'+' => {
                (*data).mode.searchtype = window_copy::WINDOW_COPY_SEARCHDOWN;
                (*data).mode.searchregex = false;
                (*data).mode.searchstr = Some(arg1_owned);
                if !window_copy_search_down(wme, 0) {
                    window_copy_clear_marks(wme);
                    return Action::Redraw;
                }
            }
            _ => (),
        }
        action
    }
}

pub unsafe fn window_copy_cmd_search_forward_incremental(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let mut arg1 = args_string((*cs).wargs, 0);
        let ss = (*data).mode.searchstr.clone();
        let mut action = Action::Move;

        (*data).mode.timeout = false;

        // log_debug("%s: %s", __func__, arg1);

        let prefix = *arg1;
        arg1 = arg1.add(1);
        let arg1_str = std::ffi::CStr::from_ptr(arg1.cast()).to_string_lossy();
        if (*data).mode.searchx == -1 || (*data).mode.searchy == -1 {
            (*data).mode.searchx = (*data).mode.cx as i32;
            (*data).mode.searchy = (*data).mode.cy as i32;
            (*data).mode.searcho = (*data).mode.oy as i32;
        } else if ss.as_deref().is_some_and(|s| s != arg1_str.as_ref()) {
            (*data).mode.cx = (*data).mode.searchx as u32;
            (*data).mode.cy = (*data).mode.searchy as u32;
            (*data).mode.oy = (*data).mode.searcho as u32;
            // 3.8 then puts the cursor at the limit of its line, wherever
            // it was on the line.
            let py = (*data).mode.cursor_line();
            let keys = window_copy_keys(wme);
            (*data).mode.cx = (*data).mode.cursor_limit(py, false, keys);
            action = Action::Redraw;
        }
        if *arg1 == b'\0' {
            window_copy_clear_marks(wme);
            return Action::Redraw;
        }
        let arg1_owned = arg1_str.into_owned();
        match prefix {
            b'=' | b'+' => {
                (*data).mode.searchtype = window_copy::WINDOW_COPY_SEARCHDOWN;
                (*data).mode.searchregex = false;
                (*data).mode.searchstr = Some(arg1_owned);
                if !window_copy_search_down(wme, 0) {
                    window_copy_clear_marks(wme);
                    return Action::Redraw;
                }
            }
            b'-' => {
                (*data).mode.searchtype = window_copy::WINDOW_COPY_SEARCHUP;
                (*data).mode.searchregex = false;
                (*data).mode.searchstr = Some(arg1_owned);
                if !window_copy_search_up(wme, 0) {
                    window_copy_clear_marks(wme);
                    return Action::Redraw;
                }
            }
            _ => (),
        }
        action
    }
}

pub unsafe fn window_copy_cmd_refresh_from_pane(
    cs: *mut window_copy_cmd_state,
) -> Action {
    unsafe {
        let wme: *mut window_mode_entry = (*cs).wme;
        let wp: *mut window_pane = pane_ptr_from_id((*wme).swp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        if (*data).mode.viewmode {
            return Action::Nothing;
        }

        // The assignment drops the screen the mode showed until now.
        (*data).mode.backing = window_copy_clone_screen(
            &raw mut (*wp).term.base,
            &raw mut (*data).mode.screen,
            null_mut(),
            null_mut(),
            ((*wme).swp != (*wme).wp) as i32,
        );

        window_copy_size_changed(wme);
        Action::Redraw
    }
}

/// Runs a copy mode command (`send-keys -X`): argument 0 is its name.
/// A command of the core runs on the mode with the pane as sink, the
/// others in the adapter. After it the search marks are cleared as the
/// table says, and the mode is drawn again or left.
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
        let count = args_count(args);

        if count == 0 {
            return;
        }
        let command = CStr::from_ptr(args_string(args, 0).cast()).to_bytes();

        if !m.is_null() && (*m).valid && !MOUSE_WHEEL((*m).report.b) {
            window_copy_move_mouse(m);
        }

        let mut cs = window_copy_cmd_state {
            wme,
            args,
            wargs: null_mut(),
            m,
            c: if c.is_null() { None } else { Some((*c).id) },
            s: if s.is_null() { None } else { Some(SessionId((*s).id)) },
            wl,
        };

        // A command that is not found or whose arguments do not parse
        // still updates the position indicator, as in 3.8.
        let mut action = Action::Move;
        let mut clear = false;
        if let Some(entry) = command::find(command) {
            if !c.is_null() && (*c).flags.intersects(client_flag::READONLY) && !entry.readonly {
                status_message_set!(c, -1, 1, false, false, "client is read-only");
                return;
            }
            // A command whose arguments do not parse does nothing and
            // clears nothing, as in 3.8 (where the error is dropped).
            if let Ok(wargs) = args_parse(&entry.args, args_values(args)) {
                cs.wargs = wargs;
                clear = entry.clears_marks(window_copy_keys(wme));
                action = match entry.command {
                    Command::Core(cmd) => window_copy_run_core(wme, c, s, wargs, cmd),
                    Command::Adapter(cmd) => match cmd {
                        AdapterCommand::AppendSelection => window_copy_cmd_append_selection(&raw mut cs),
                        AdapterCommand::AppendSelectionAndCancel => window_copy_cmd_append_selection_and_cancel(&raw mut cs),
                        AdapterCommand::BeginSelection => window_copy_cmd_begin_selection(&raw mut cs),
                        AdapterCommand::CopyEndOfLine => window_copy_cmd_copy_end_of_line(&raw mut cs),
                        AdapterCommand::CopyEndOfLineAndCancel => window_copy_cmd_copy_end_of_line_and_cancel(&raw mut cs),
                        AdapterCommand::CopyPipeEndOfLine => window_copy_cmd_copy_pipe_end_of_line(&raw mut cs),
                        AdapterCommand::CopyPipeEndOfLineAndCancel => window_copy_cmd_copy_pipe_end_of_line_and_cancel(&raw mut cs),
                        AdapterCommand::CopyLine => window_copy_cmd_copy_line(&raw mut cs),
                        AdapterCommand::CopyLineAndCancel => window_copy_cmd_copy_line_and_cancel(&raw mut cs),
                        AdapterCommand::CopyPipeLine => window_copy_cmd_copy_pipe_line(&raw mut cs),
                        AdapterCommand::CopyPipeLineAndCancel => window_copy_cmd_copy_pipe_line_and_cancel(&raw mut cs),
                        AdapterCommand::CopyPipeNoClear => window_copy_cmd_copy_pipe_no_clear(&raw mut cs),
                        AdapterCommand::CopyPipe => window_copy_cmd_copy_pipe(&raw mut cs),
                        AdapterCommand::CopyPipeAndCancel => window_copy_cmd_copy_pipe_and_cancel(&raw mut cs),
                        AdapterCommand::CopySelectionNoClear => window_copy_cmd_copy_selection_no_clear(&raw mut cs),
                        AdapterCommand::CopySelection => window_copy_cmd_copy_selection(&raw mut cs),
                        AdapterCommand::CopySelectionAndCancel => window_copy_cmd_copy_selection_and_cancel(&raw mut cs),
                        AdapterCommand::PipeNoClear => window_copy_cmd_pipe_no_clear(&raw mut cs),
                        AdapterCommand::Pipe => window_copy_cmd_pipe(&raw mut cs),
                        AdapterCommand::PipeAndCancel => window_copy_cmd_pipe_and_cancel(&raw mut cs),
                        AdapterCommand::RefreshFromPane => window_copy_cmd_refresh_from_pane(&raw mut cs),
                        AdapterCommand::SearchAgain => window_copy_cmd_search_again(&raw mut cs),
                        AdapterCommand::SearchBackward => window_copy_cmd_search_backward(&raw mut cs),
                        AdapterCommand::SearchBackwardText => window_copy_cmd_search_backward_text(&raw mut cs),
                        AdapterCommand::SearchBackwardIncremental => window_copy_cmd_search_backward_incremental(&raw mut cs),
                        AdapterCommand::SearchForward => window_copy_cmd_search_forward(&raw mut cs),
                        AdapterCommand::SearchForwardText => window_copy_cmd_search_forward_text(&raw mut cs),
                        AdapterCommand::SearchForwardIncremental => window_copy_cmd_search_forward_incremental(&raw mut cs),
                        AdapterCommand::SearchReverse => window_copy_cmd_search_reverse(&raw mut cs),
                    },
                };
                args_free(wargs);
            }
        }

        if !command.starts_with(b"search-") && (*data).mode.searchmark.is_some() {
            if clear {
                window_copy_clear_marks(wme);
                (*data).mode.searchx = -1;
                (*data).mode.searchy = -1;
            }
            if action == Action::Move {
                action = Action::Redraw;
            }
        }
        (*wme).prefix = 1;

        if action == Action::Cancel {
            window_pane_reset_mode(pane_ptr_from_id((*wme).wp));
        } else if action == Action::Redraw {
            window_copy_redraw_screen(wme);
        } else if action == Action::Move {
            // Only the first line, where the position indicator is.
            window_copy_redraw_lines(wme, 0, 1);
        }
    }
}

/// Runs a command of the core on the mode, with the session's
/// `word-separators` (the global ones without a session), the command's
/// parsed arguments and whether the client is dragging the mouse.
///
/// # Safety
/// `wme` must be a valid copy mode entry, `c` a valid client or null, `s`
/// a valid session or null, `wargs` the command's arguments parsed with
/// its template.
unsafe fn window_copy_run_core(
    wme: *mut window_mode_entry,
    c: *mut client,
    s: *mut session,
    wargs: *mut args,
    cmd: command::CoreCommand,
) -> Action {
    unsafe {
        let oo = if s.is_null() { GLOBAL_S_OPTIONS } else { (*s).options };
        let separators = CStr::from_ptr(options_get_string_(oo, "word-separators").cast());
        let arg = args_string(wargs, 0);
        let input = CommandInput {
            prefix: (*wme).prefix,
            arg: (!arg.is_null()).then(|| CStr::from_ptr(arg.cast()).to_bytes()),
            start_output: args_has(wargs, 'o'),
            separators,
            dragging: !c.is_null() && (*c).mouse.dragging(),
        };
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.run_command(sink, look, host, cmd, &input)
        })
    }
}

/// Puts the cursor at column `px` of the absolute line `py` and scrolls
/// there if the line is not shown.
pub unsafe fn window_copy_scroll_to(
    wme: *mut window_mode_entry,
    px: u32,
    py: u32,
    no_redraw: bool,
) {
    unsafe {
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.scroll_to(sink, look, host, px, py, no_redraw);
        });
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
        let s: *mut screen = &raw mut *(*data).mode.backing;

        if let Ok(start) = window_copy_search_mark_at(data, *fx, *fy)
            && window_copy_mark((*data).mode.searchmark.as_deref(), start as usize) != 0
        {
            while let Ok(at) = window_copy_search_mark_at(data, *fx, *fy) {
                if window_copy_mark((*data).mode.searchmark.as_deref(), at as usize) != window_copy_mark((*data).mode.searchmark.as_deref(), start as usize) {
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
        let s: *mut screen = &raw mut *(*data).mode.backing;
        let mut ss = MaybeUninit::<screen>::uninit();
        let mut ctx = screen_write_ctx::new();
        let gd: *mut Grid = &raw mut *(*s).grid;
        // Build a CString of the search string for the C interop calls below
        // (strcspn, strlen via screen_write_strlen, etc).
        let str_owned: String = (*data).mode.searchstr.clone().unwrap_or_default();
        let str_cstring = std::ffi::CString::new(str_owned.as_bytes()).unwrap_or_default();
        let str: *mut u8 = str_cstring.as_ptr() as *mut u8;
        let visible_only: i32;

        if regex != 0 && *str.add(libc::strcspn(str, c!("^$*+()?[].\\"))) == b'\0' {
            regex = 0;
        }

        (*data).mode.searchdirection = direction;

        if (*data).mode.timeout {
            return false;
        }

        if (*data).mode.searchall || (*wp).searchstr.is_none() || (*wp).searchregex != regex {
            visible_only = 0;
            (*data).mode.searchall = false;
        } else {
            visible_only = ((*wp).searchstr.as_deref() == Some(str_owned.as_str())) as i32;
        }
        if visible_only == 0 && (*data).mode.searchmark.is_some() {
            window_copy_clear_marks(wme);
        }
        (*wp).searchstr = Some(str_owned);
        (*wp).searchregex = regex;

        let mut fx = (*data).mode.cx;
        let mut fy = (*data).mode.backing.grid.hsize - (*data).mode.oy + (*data).mode.cy;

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
                if (*data).mode.searchmark.is_some() {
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
            window_copy_search_marks(&raw mut (*data).mode, &raw mut ss, regex, visible_only);
            fx = (*data).mode.cx;
            fy = (*data).mode.backing.grid.hsize - (*data).mode.oy + (*data).mode.cy;

            // When searching forward, if the cursor is not at the beginning
            // of the mark, search again.
            if direction != 0
                && let Ok(at) = window_copy_search_mark_at(data, fx, fy)
                && at > 0
                && (*data).mode.searchmark.is_some()
                && window_copy_mark((*data).mode.searchmark.as_deref(), at as usize) == window_copy_mark((*data).mode.searchmark.as_deref(), at as usize - 1)
            {
                window_copy_move_after_search_mark(data, &raw mut fx, &raw mut fy, wrapflag);
                window_copy_search_jump(
                    wme, gd, &raw mut *ss.grid, fx, fy, endline, cis, wrapflag, direction, regex,
                );
                fx = (*data).mode.cx;
                fy = (*data).mode.backing.grid.hsize - (*data).mode.oy + (*data).mode.cy;
            }

            if direction != 0 {
                // When in Emacs mode, position the cursor just after the mark.
                if keys == Ok(modekey::MODEKEY_EMACS) {
                    window_copy_move_after_search_mark(data, &raw mut fx, &raw mut fy, wrapflag);
                    (*data).mode.cx = fx;
                    // C's unsigned arithmetic: fy is below the history size
                    // while the view is scrolled back.
                    (*data).mode.cy = (fy + (*data).mode.oy).wrapping_sub((*data).mode.backing.grid.hsize);
                }
            } else {
                // When searching backward, position the cursor at the
                // beginning of the mark.
                if let Ok(start) = window_copy_search_mark_at(data, fx, fy) {
                    while let Ok(at) = window_copy_search_mark_at(data, fx, fy)
                        && (*data).mode.searchmark.is_some()
                        && window_copy_mark((*data).mode.searchmark.as_deref(), at as usize)
                            == window_copy_mark((*data).mode.searchmark.as_deref(), start as usize)
                    {
                        (*data).mode.cx = fx;
                        // C's unsigned arithmetic: fy is below the history size
                    // while the view is scrolled back.
                    (*data).mode.cy = (fy + (*data).mode.oy).wrapping_sub((*data).mode.backing.grid.hsize);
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

/// The absolute lines the search marks cover: from the start of the
/// wrapped line the top row is part of to the line after the bottom row.
///
/// # Safety
/// `mode`, `start` and `end` must be valid.
pub unsafe fn window_copy_visible_lines(
    mode: *mut CopyMode,
    start: *mut u32,
    end: *mut u32,
) {
    unsafe {
        let gd: *mut Grid = &raw mut *(*mode).backing.grid;

        *start = (*gd).hsize - (*mode).oy;

        while *start > 0 {
            let wrapped = (*gd)
                .peek_line((*start) - 1)
                .is_some_and(|gl| gl.flags.intersects(GridLineFlag::WRAPPED));
            if !wrapped {
                break;
            }
            (*start) -= 1;
        }
        *end = (*gd).hsize - (*mode).oy + (*gd).sy;
    }
}

/// The index in the search marks of the cell at `px` on the absolute line
/// `py`, an error for a line that is not shown.
pub unsafe fn window_copy_search_mark_at(
    data: *mut window_copy_mode_data,
    px: u32,
    py: u32,
) -> Result<u32, ()> {
    unsafe { (*data).mode.search_mark_at(px, py).ok_or(()) }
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
/// `mode` must be a valid copy mode with search marks for its screen.
unsafe fn window_copy_search_mark_match(
    mode: *mut CopyMode,
    px: u32,
    py: u32,
    width: u32,
    regex: i32,
) -> u32 {
    unsafe {
        let gd: *mut Grid = &raw mut *(*mode).backing.grid;
        let (sx, sy) = ((*gd).sx, (*gd).sy);
        let mut w = width;

        if let Some(b) = (*mode).search_mark_at(px, py) {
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
                if let Some(marks) = &mut (*mode).searchmark
                    && marks[i as usize] == 0
                {
                    marks[i as usize] = (*mode).searchgen;
                }
                i += 1;
            }
            if (*mode).searchgen == u8::MAX {
                (*mode).searchgen = 1;
            } else {
                (*mode).searchgen += 1;
            }
        }
        w
    }
}

/// Makes the search marks of `mode` for its search string, or for the
/// text on `ssp` if that is not null (`window_copy_search_marks`). With
/// `visible_only` only the lines shown are searched, otherwise all of
/// them and the matches are counted. Returns false for a regular
/// expression that does not compile.
///
/// The mode is reached only through `mode`. Nothing else of the server is
/// read but the clock: the text is laid out on a screen of the
/// function's own.
///
/// # Safety
/// `mode` must be valid and nothing else may use the mode during the
/// call. `ssp` must be null or a valid screen.
pub unsafe fn window_copy_search_marks(
    mode: *mut CopyMode,
    mut ssp: *mut screen,
    regex: i32,
    visible_only: i32,
) -> bool {
    unsafe {
        let s: *mut screen = &raw mut *(*mode).backing;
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
            let search_owned = (*mode).searchstr.clone().unwrap_or_default();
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
                window_copy_visible_lines(mode, &raw mut start, &raw mut end);
            } else {
                start = 0;
                end = (*gd).hsize + (*gd).sy;
                stop = get_timer() + WINDOW_COPY_SEARCH_ALL_TIMEOUT;
            }

            'again: loop {
                (*mode).searchmark = Some(vec![0; (*gd).sx as usize * (*gd).sy as usize]);
                (*mode).searchgen = 1;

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
                        px += window_copy_search_mark_match(mode, px, py, width, regex);
                    }

                    let t = get_timer();
                    if t - tstart > WINDOW_COPY_SEARCH_TIMEOUT {
                        (*mode).timeout = true;
                        break;
                    }
                    if stop != 0 && t > stop {
                        stopped = 1;
                        break;
                    }
                }
                if (*mode).timeout {
                    (*mode).searchmark = None;
                    break 'out;
                }

                if stopped != 0 && stop != 0 {
                    // Try again but just the visible context.
                    window_copy_visible_lines(mode, &raw mut start, &raw mut end);
                    stop = 0;
                    continue 'again;
                }

                if visible_only == 0 {
                    if stopped != 0 {
                        if nfound > 1000 {
                            (*mode).searchcount = 1000;
                        } else if nfound > 100 {
                            (*mode).searchcount = 100;
                        } else if nfound > 10 {
                            (*mode).searchcount = 10;
                        } else {
                            (*mode).searchcount = -1;
                        }
                        (*mode).searchmore = true;
                    } else {
                        (*mode).searchcount = nfound as i32;
                        (*mode).searchmore = false;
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

        (*data).mode.searchmark = None;
    }
}

pub unsafe fn window_copy_search_up(wme: *mut window_mode_entry, regex: i32) -> bool {
    unsafe { window_copy_search(wme, 0, regex) }
}

pub unsafe fn window_copy_search_down(wme: *mut window_mode_entry, regex: i32) -> bool {
    unsafe { window_copy_search(wme, 1, regex) }
}

/// The first and last index of the match that the mark at `at` belongs to.
pub unsafe fn window_copy_match_start_end(
    data: *mut window_copy_mode_data,
    at: u32,
    start: *mut u32,
    end: *mut u32,
) {
    unsafe {
        (*start, *end) = (*data).mode.match_start_end(at);
    }
}

pub unsafe fn window_copy_match_at_cursor(data: *mut window_copy_mode_data) -> Option<String> {
    unsafe {
        let gd: *mut Grid = &raw mut *(*data).mode.backing.grid;
        let mut start: u32 = 0;
        let mut end: u32 = 0;
        let sx = (*data).mode.backing.grid.sx;

        (*data).mode.searchmark.as_ref()?;

        let cy = (*data).mode.backing.grid.hsize - (*data).mode.oy + (*data).mode.cy;

        let Ok(mut at) = window_copy_search_mark_at(data, (*data).mode.cx, cy) else {
            return None;
        };

        if window_copy_mark((*data).mode.searchmark.as_deref(), at as usize) == 0
            && (at == 0
                || ({
                    at -= 1;
                    window_copy_mark((*data).mode.searchmark.as_deref(), at as usize) == 0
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

            let gc = (*gd).get_cell(px, (*gd).hsize + py - (*data).mode.oy);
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

/// What the core asks the server, for the mode of one pane.
struct CopyServerHost {
    /// The pane the mode is in.
    wp: *mut window_pane,
    /// The hyperlinks of the mode's screen. The set lives in its own
    /// allocation, not in the mode, so it may be changed while the core
    /// holds the mode.
    hyperlinks: Option<*mut hyperlinks>,
}

/// A format tree for the pane of a copy mode without the mode's own
/// formats: the mode reads its options with it (the styles), and gives
/// its own values for the position line.
///
/// # Safety
/// `wp` must be a registered pane. Free the tree with `format_free`.
unsafe fn window_copy_format_tree(wp: *mut window_pane) -> *mut format_tree {
    unsafe {
        let ft = format_create(null_mut(), null_mut(), FORMAT_NONE, format_flags::FORMAT_NOMODE);
        format_defaults(ft, null_mut(), None, None, NonNull::new(wp));
        ft
    }
}

impl CopyHost for CopyServerHost {
    fn position(
        &self,
        template: &[u8],
        values: Vec<(&'static str, String)>,
        base: &GridCell,
        width: u32,
    ) -> Option<Drawn> {
        // SAFETY: the pane is registered while its mode draws. The tree
        // has no formats of the mode (FORMAT_NOMODE), which the core
        // holds now: the mode's values come in as `values`. Callbacks
        // named in the template read the pane and its window, and the
        // keypad and extended key flags read the pane's screen, which is
        // the mode's: those read it while the core holds the mode, and
        // the core does not change it during this call. The hyperlinks
        // set is not part of the mode.
        unsafe {
            let ft = window_copy_format_tree(self.wp);
            for (name, value) in values {
                format_add!(ft, name, "{}", value);
            }
            let expanded = format_engine_expand(ft, template, false);
            format_free(ft);
            if expanded.is_empty() {
                return None;
            }
            let mut layout = format_drawer(self.hyperlinks);
            Some(layout(base, width, &String::from_utf8_lossy(&expanded)))
        }
    }

    fn search_marks(&self, mode: &mut CopyMode) {
        let regex = mode.searchregex as i32;
        // SAFETY: the pointer comes from the only reference to the mode
        // and is used for this call alone, so it is valid and nothing
        // else uses the mode meanwhile. window_copy_search_marks reaches
        // the mode through that pointer and by no other path: it takes
        // no mode entry and no pane. With a null screen it writes the
        // mode's search string to a screen of its own, and beyond that
        // it reads the clock.
        unsafe {
            window_copy_search_marks(mode, null_mut(), regex, 1);
        }
    }
}

/// The styles and options the core draws with, read from the options of
/// the window the mode's pane is in.
///
/// # Safety
/// `wme` must be a valid mode entry of a pane that is registered.
unsafe fn window_copy_look(wme: *mut window_mode_entry) -> CopyLook {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let oo: *mut options = (*window_pane_window(wp)).options;
        let ft = window_copy_format_tree(wp);
        let cell = |name: &str| {
            let mut gc = GRID_DEFAULT_CELL;
            style_apply(&mut gc, oo, name, ft);
            gc.flags |= GridFlag::NOPALETTE;
            gc
        };
        let look = CopyLook {
            position: cell("copy-mode-position-style"),
            selection: cell("copy-mode-selection-style"),
            current_line: cell("copy-mode-current-line-style"),
            current_line_active: CStr::from_ptr(
                options_get_string_(oo, "copy-mode-current-line-style").cast(),
            )
            .to_bytes()
                != b"default",
            position_format: CStr::from_ptr(
                options_get_string_(oo, "copy-mode-position-format").cast(),
            )
            .to_bytes()
            .to_vec(),
            matched: cell("copy-mode-match-style"),
            current: cell("copy-mode-current-match-style"),
            mark: cell("copy-mode-mark-style"),
            line_number: cell("copy-mode-line-number-style"),
            current_line_number: cell("copy-mode-current-line-number-style"),
            keys: modekey::try_from(options_get_number_(oo, "mode-keys") as i32)
                .expect("invalid modekey"),
            line_numbers: LineNumbers::from_option(options_get_number_(
                oo,
                "copy-mode-line-numbers",
            )),
        };
        format_free(ft);
        look
    }
}

/// The mode-keys option of the window the mode's pane is in.
///
/// # Safety
/// `wme` must be a valid mode entry of a pane that is registered.
unsafe fn window_copy_keys(wme: *mut window_mode_entry) -> modekey {
    unsafe {
        let oo = (*window_pane_window(pane_ptr_from_id((*wme).wp))).options;
        modekey::try_from(options_get_number_(oo, "mode-keys") as i32).expect("invalid modekey")
    }
}

/// The copy-mode-line-numbers option of the window the mode's pane is
/// in.
///
/// # Safety
/// `wme` must be a valid mode entry of a pane that is registered.
unsafe fn window_copy_line_numbers_option(wme: *mut window_mode_entry) -> LineNumbers {
    unsafe {
        let oo = (*window_pane_window(pane_ptr_from_id((*wme).wp))).options;
        LineNumbers::from_option(options_get_number_(oo, "copy-mode-line-numbers"))
    }
}

/// Runs `f` on the mode's core with a sink that draws on the mode's pane
/// (where C used `screen_write_start_pane`), the look read from the
/// options and the server as host. `f` calls one method of the core and
/// nothing C-shaped: the reference to the core lives only for it.
///
/// # Safety
/// `wme` must be a valid copy mode entry, the first mode of its pane.
unsafe fn window_copy_draw<R>(
    wme: *mut window_mode_entry,
    f: impl FnOnce(&mut CopyMode, &mut CtxSink, &CopyLook, &CopyServerHost) -> R,
) -> R {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        // The pane shows the mode's screen: C wrote to the pane's screen.
        debug_assert!(std::ptr::eq((*wp).screen, &raw const (*data).mode.screen));
        let look = window_copy_look(wme);
        let target = pane_id_from_ptr(wp).map_or(WriteTarget::None, WriteTarget::Pane);
        let mut sink = CtxSink::new(target, None);
        let host = CopyServerHost {
            wp,
            hyperlinks: (*data).mode.screen.hyperlinks_ptr(),
        };
        f(&mut (*data).mode, &mut sink, &look, &host)
    }
}

/// As `window_copy_draw`, with a sink for a screen that no terminal shows
/// (where C used `screen_write_start`): only the mode's screen changes.
///
/// # Safety
/// `wme` must be a valid copy mode entry.
unsafe fn window_copy_draw_screen<R>(
    wme: *mut window_mode_entry,
    f: impl FnOnce(&mut CopyMode, &mut CtxSink, &CopyLook, &CopyServerHost) -> R,
) -> R {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let look = window_copy_look(wme);
        let mut sink = CtxSink::new(WriteTarget::None, None);
        let host = CopyServerHost {
            wp: pane_ptr_from_id((*wme).wp),
            hyperlinks: (*data).mode.screen.hyperlinks_ptr(),
        };
        f(&mut (*data).mode, &mut sink, &look, &host)
    }
}




/// Draws the rows between `old_y` and the cursor's row.
pub unsafe fn window_copy_redraw_selection(wme: *mut window_mode_entry, old_y: u32) {
    unsafe {
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.redraw_selection(sink, look, host, old_y);
        });
    }
}

/// Draws `ny` rows from row `py`.
pub unsafe fn window_copy_redraw_lines(wme: *mut window_mode_entry, py: u32, ny: u32) {
    unsafe {
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.redraw_lines(sink, look, host, py, ny);
        });
    }
}

/// Redraw after a style change, recomputing the selection so it uses the
/// new mode-style.
pub unsafe fn window_copy_style_changed(wme: NonNull<window_mode_entry>) {
    unsafe {
        let wme = wme.as_ptr();
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        if (*data).mode.screen.sel.is_some() {
            window_copy_set_selection(wme, 0, 1);
        }
        window_copy_redraw_screen(wme);
    }
}

/// Draws every row of the mode's screen.
pub unsafe fn window_copy_redraw_screen(wme: *mut window_mode_entry) {
    unsafe {
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.redraw_screen(sink, look, host);
        });
    }
}



/// Moves the cursor to `cx`, `cy`.
pub unsafe fn window_copy_update_cursor(wme: *mut window_mode_entry, cx: u32, cy: u32) {
    unsafe {
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.update_cursor(sink, look, host, cx, cy);
        });
    }
}

/// Starts a selection at the cursor.
pub unsafe fn window_copy_start_selection(wme: *mut window_mode_entry) {
    unsafe {
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.start_selection(sink, look, host);
        });
    }
}


/// Sets the selection again if there is one. Returns 1 when it is set.
pub unsafe fn window_copy_update_selection(
    wme: *mut window_mode_entry,
    may_redraw: i32,
    no_reset: i32,
) -> i32 {
    unsafe {
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.update_selection(sink, look, host, may_redraw != 0, no_reset != 0)
        }) as i32
    }
}

/// Moves the selection's end to the cursor and sets the selection on the
/// mode's screen. Returns 1 when it is set.
pub unsafe fn window_copy_set_selection(
    wme: *mut window_mode_entry,
    may_redraw: i32,
    no_reset: i32,
) -> i32 {
    unsafe {
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.set_selection(sink, look, host, may_redraw != 0, no_reset != 0)
        }) as i32
    }
}

pub unsafe fn window_copy_get_selection(wme: *mut window_mode_entry, len: *mut usize) -> *mut u8 {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let s: *mut screen = &raw mut (*data).mode.screen;

        let mut buf: *mut u8;
        let mut off: usize;
        let lastex;
        let restex;
        let firstsx;
        let restsx;

        if (*data).mode.screen.sel.is_none() && (*data).mode.lineflag == line_sel::LINE_SEL_NONE {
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
        let mut xx = (*data).mode.endselx;
        let yy = (*data).mode.endsely;
        let (sx, sy, mut ex, ey) = if yy < (*data).mode.sely || (yy == (*data).mode.sely && xx < (*data).mode.selx)
        {
            (xx, yy, (*data).mode.selx, (*data).mode.sely)
        } else {
            ((*data).mode.selx, (*data).mode.sely, xx, yy)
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
        if (*data).mode.rectflag {
            // Need to ignore the column with the cursor in it, which for
            // rectangular copy means knowing which side the cursor is on.
            let selx = if (*data).mode.cursordrag == cursordrag::CURSORDRAG_ENDSEL {
                (*data).mode.selx
            } else {
                (*data).mode.endselx
            };

            if selx < (*data).mode.cx {
                // Selection start is on the left.
                if keys == Ok(modekey::MODEKEY_EMACS) {
                    lastex = (*data).mode.cx;
                    restex = (*data).mode.cx;
                } else {
                    lastex = (*data).mode.cx + 1;
                    restex = (*data).mode.cx + 1;
                }
                firstsx = selx;
                restsx = selx;
            } else {
                // Cursor is on the left.
                lastex = selx + 1;
                restex = selx + 1;
                firstsx = (*data).mode.cx;
                restsx = (*data).mode.cx;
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
            && (!(*data).mode.backing.grid.get_line(ey)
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

/// Puts a copied `buf` on the clipboard (with `set_clip` and the
/// set-clipboard option) and in a new paste buffer (with `set_paste`, 3.8's
/// -C and -P turn these off), then frees it.
pub unsafe fn window_copy_copy_buffer(
    wme: *mut window_mode_entry,
    prefix: *const u8,
    buf: *mut c_void,
    len: usize,
    set_paste: bool,
    set_clip: bool,
) {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme).wp);
        let mut ctx = screen_write_ctx::new();

        if set_clip && options_get_number_(GLOBAL_OPTIONS, "set-clipboard") != 0 {
            // A pane waiting for a redraw writes nothing, and with line
            // numbers the mode's drawing leaves it waiting: the flag is
            // put aside for the clipboard write.
            let data: *mut window_copy_mode_data = (*wme).data.cast();
            let redraw = if (*data)
                .mode
                .line_numbers_active(window_copy_line_numbers_option(wme))
            {
                let flags = (*wp).flags & window_pane_flags::PANE_REDRAW;
                (*wp).flags &= !window_pane_flags::PANE_REDRAW;
                flags
            } else {
                window_pane_flags::empty()
            };
            screen_write_start_pane(&raw mut ctx, wp, null_mut());
            screen_write_setselection(&raw mut ctx, c!(""), buf.cast(), len as u32);
            screen_write_stop(&raw mut ctx);
            (*wp).flags |= redraw;
            events_fire_pane("pane-set-clipboard", wp);
        }

        if set_paste {
            let prefix = cstr_to_bytes(prefix).map(String::from_utf8_lossy);
            paste_add(prefix.as_deref(), std::slice::from_raw_parts(buf.cast::<u8>(), len));
        }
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
    set_paste: bool,
    set_clip: bool,
) {
    unsafe {
        let mut len: usize = 0;
        let buf = window_copy_pipe_run(wme, s, cmd, &raw mut len);
        if !buf.is_null() {
            window_copy_copy_buffer(wme, prefix, buf, len, set_paste, set_clip);
        }
    }
}

pub unsafe fn window_copy_copy_selection(
    wme: *mut window_mode_entry,
    prefix: *const u8,
    set_paste: bool,
    set_clip: bool,
) {
    unsafe {
        let mut len: usize = 0;
        let buf = window_copy_get_selection(wme, &raw mut len);
        if !buf.is_null() {
            window_copy_copy_buffer(wme, prefix, buf.cast(), len, set_paste, set_clip);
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
        let gd: *mut Grid = &raw mut *(*data).mode.backing.grid;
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

/// Takes the selection away.
pub unsafe fn window_copy_clear_selection(wme: *mut window_mode_entry) {
    unsafe {
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.clear_selection(sink, look, host);
        });
    }
}

/// The length of line `py` of the backing screen.
pub unsafe fn window_copy_find_length(wme: *mut window_mode_entry, py: u32) -> u32 {
    unsafe {
        let data: *mut window_copy_mode_data = (*wme).data.cast();

        (*data).mode.find_length(py)
    }
}

/// Moves to the start of the line.
pub unsafe fn window_copy_cursor_start_of_line(wme: *mut window_mode_entry) {
    unsafe {
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.cursor_start_of_line(sink, look, host);
        });
    }
}

/// Moves to the end of the line.
pub unsafe fn window_copy_cursor_end_of_line(wme: *mut window_mode_entry) {
    unsafe {
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.cursor_end_of_line(sink, look, host);
        });
    }
}

/// Moves one row up, or with `scroll_only` scrolls a line instead.
pub unsafe fn window_copy_cursor_up(wme: *mut window_mode_entry, scroll_only: i32) {
    unsafe {
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.cursor_up(sink, look, host, scroll_only != 0);
        });
    }
}

/// Moves one row down, or with `scroll_only` scrolls a line instead.
pub unsafe fn window_copy_cursor_down(wme: *mut window_mode_entry, scroll_only: i32) {
    unsafe {
        window_copy_draw(wme, |mode, sink, look, host| {
            mode.cursor_down(sink, look, host, scroll_only != 0);
        });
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

        let sep = CStr::from_ptr(separators.cast());
        (*ppx, *ppy) = (*data).mode.previous_word_pos(sep);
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

        let data: *mut window_copy_mode_data = (*wme).data.cast();
        let x = (*data).mode.unoffset(window_copy_line_numbers_option(wme), x);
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
        let data: *mut window_copy_mode_data = (*wme).data.cast();
        x = (*data).mode.unoffset(window_copy_line_numbers_option(wme), x);

        (*c).mouse.take_drag(MouseDrag::CopySelection, Some(MouseDrag::CopySelection));

        let yg = (*data).mode.backing.grid.hsize + y - (*data).mode.oy;
        if x < (*data).mode.selrx || x > (*data).mode.endselrx || yg != (*data).mode.selry {
            (*data).mode.selflag = selflag::SEL_CHAR;
        }
        match (*data).mode.selflag {
            selflag::SEL_WORD => {
                if (*data).mode.separators.is_some() {
                    window_copy_update_cursor(wme, x, y);
                    window_copy_cursor_previous_word_pos(
                        wme,
                        window_copy_separators((*data).mode.separators.as_deref()),
                        &raw mut x,
                        &raw mut y,
                    );
                    y -= (*data).mode.backing.grid.hsize - (*data).mode.oy;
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
        x = (*data).mode.unoffset(window_copy_line_numbers_option(wme), x);
        let old_cx = (*data).mode.cx;
        let old_cy = (*data).mode.cy;

        window_copy_update_cursor(wme, x, y);
        if window_copy_update_selection(wme, 1, 0) != 0 {
            window_copy_redraw_selection(wme, old_cy);
        }
        let pane_id = (*wme).wp.unwrap();
        if old_cy != (*data).mode.cy || old_cx == (*data).mode.cx {
            if y == 0 {
                window_copy_drag_arm(data, pane_id);
                window_copy_cursor_up(wme, 1);
            } else if y == screen_size_y(&(*data).mode.screen) - 1 {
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
        // The cursor follows the release when line numbers are shown
        // (3.8).
        if (*data)
            .mode
            .line_numbers_active(window_copy_line_numbers_option(wme))
        {
            window_copy_drag_update(c, m);
        }
        (*data).dragtimer = None;
    }
}
