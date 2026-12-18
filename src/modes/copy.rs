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

use tmux_event::{TimerHandle, timer_add};

use crate::arguments::{Args, args_count, args_has, args_parse, args_string, args_values};
use crate::cmd::{MousePane, cmd_mouse_at, cmd_mouse_pane};
use crate::format::draw::format_drawer;
use crate::format::{
    FORMAT_NONE, FormatFlags, FormatTree, format_add, format_add_cb, format_create,
    format_defaults, format_single, format_word_separators,
};
use crate::hyperlinks::HyperlinksRef;
use crate::input::InputCtx;
use crate::job::{JobFlag, job_run, job_write};
use crate::keys::bindings::ModeKey;
use crate::keys::mouse::{MOUSE_WHEEL, MouseDrag, MouseEvent};
use crate::paste::{paste_add, paste_get_top, paste_set};
use crate::screen::Screen;
use crate::screen::write::{TargetSink, WriteTarget};
use crate::server::client::{Client, ClientFlag};
use crate::session::Session;
use crate::status::status_message_set;
use crate::style::style_apply;
use crate::tmux::{GLOBAL_OPTIONS, GLOBAL_S_OPTIONS, GLOBAL_W_OPTIONS, get_timer};
use crate::window::mode::ModeId;
use crate::window::mode::{ModeCtx, ModeStart, WindowModeImpl};
use crate::window::{
    PaneId, WindowMode, WindowModeFlags, WindowPane, WindowPaneFlags,
    pane_from_id, pane_id_from_ptr, pane_ptr_from_id, screen_set_default_cursor,
    window_pane_reset_mode, window_pane_set_mode, window_pane_window,
};

mod command;
mod copying;
mod draw;
pub(crate) mod formats;
mod motion;
mod mouse;
mod refresh;
mod search;
mod select;
mod state;
mod view;

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString};
use std::ptr::{NonNull, null_mut};

use tmux_format::draw::Drawn;
use tmux_grid::{GRID_DEFAULT_CELL, Grid, GridCell, GridFlag};

use self::command::{Action, CommandInput};
use self::search::SavedSearch;
pub(crate) use self::state::CopyMode;
use self::state::{CopyEffect, CopyHost, CopyLook, LineNumbers, WindowCopy, clone_screen};
use crate::events::events_fire_pane;
use crate::format::env::format_engine_expand;
use crate::links::WinlinkId;
use crate::options::{Options, options_get_number, options_get_string};

pub static WINDOW_COPY_MODE: WindowMode = WindowMode {
    name: "copy-mode",
    flags: WindowModeFlags::empty(),
    default_format: None,
    commands: true,
    init: window_copy_init,
};

thread_local! {
    /// The copy mode whose command runs, lent out by its entry. Formats
    /// expanded meanwhile for its pane read it, as 3.8's do.
    static RUNNING: Cell<Option<(ModeId, *mut WindowCopyModeData)>> = const { Cell::new(None) };
}

/// The data of the copy or view mode pane `wp` shows: in its entry, or
/// lent out while it runs a command. Null for another mode or none.
///
/// # Safety
/// `wp` must be a valid pane.
unsafe fn window_copy_data_of(wp: *mut WindowPane) -> *mut WindowCopyModeData {
    unsafe {
        let Some(wme) = (*wp).modes.first_mut() else { return null_mut() };
        match wme.imp.as_deref_mut() {
            Some(imp) => imp
                .as_any_mut()
                .downcast_mut::<WindowCopyModeData>()
                .map_or(null_mut(), |data| &raw mut *data),
            None => RUNNING.get().filter(|&(id, _)| id == wme.id).map_or(null_mut(), |(_, data)| data),
        }
    }
}

/// The screen copy or view mode shows a part of (3.8's `get_screen` of
/// the two modes): the clone of the pane's screen it was started on.
/// None when the pane shows neither.
///
/// # Safety
/// `wp` must be a valid pane.
pub unsafe fn window_copy_get_screen(wp: *mut WindowPane) -> Option<*mut Screen> {
    unsafe {
        let cm = window_copy_data_of(wp);
        (!cm.is_null()).then(|| &raw mut *(*cm).mode.backing)
    }
}

pub static WINDOW_VIEW_MODE: WindowMode = WindowMode {
    name: "view-mode",
    flags: WindowModeFlags::empty(),
    default_format: None,
    commands: true,
    init: window_copy_view_init,
};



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
pub struct WindowCopyModeData {
    /// The pane the mode is in.
    pane: PaneId,
    /// The pane the mode shows, None for view mode.
    swp: Option<PaneId>,
    /// The mode's entry.
    id: ModeId,

    /// The state the safe core decides and draws with.
    mode: CopyMode,

    /// The parser of lines written to view mode, null in copy mode.
    ictx: Option<InputCtx>,

    /// The timer that scrolls while a drag is held at the pane's edge.
    dragtimer: Option<TimerHandle>,

    /// The timer that refreshes the mode from its pane while
    /// `mode.refresh_active` is set (refresh-on, 3.8).
    refreshtimer: Option<TimerHandle>,
}

impl WindowCopyModeData {
    /// Where the mode is.
    fn ctx(&self) -> ModeCtx {
        ModeCtx { id: self.id, wp: self.pane, swp: self.swp }
    }
}

impl WindowModeImpl for WindowCopyModeData {
    fn screen(&mut self) -> *mut Screen {
        &raw mut self.mode.screen
    }

    unsafe fn resize(&mut self, _ctx: &ModeCtx, sx: u32, sy: u32) {
        unsafe { window_copy_resize(self, sx, sy) }
    }

    unsafe fn style_changed(&mut self, _ctx: &ModeCtx) {
        unsafe { window_copy_style_changed(self) }
    }

    unsafe fn key_table(&self, ctx: &ModeCtx) -> Option<&'static str> {
        Some(unsafe { window_copy_key_table(ctx.wp) })
    }

    /// Runs a command of the mode. Meanwhile the mode is lent out to the
    /// formats expanded for its pane.
    unsafe fn command(
        &mut self,
        ctx: &ModeCtx,
        c: *mut Client,
        s: *mut Session,
        wl: Option<WinlinkId>,
        args: Option<&Args>,
        m: Option<&MouseEvent>,
    ) {
        let cm: *mut Self = self;
        let outer = RUNNING.replace(Some((ctx.id, cm)));
        unsafe { window_copy_command(cm, c, s, wl, args, m) };
        RUNNING.set(outer);
    }

    unsafe fn formats(&self, _ctx: &ModeCtx, ft: &mut FormatTree) {
        unsafe { window_copy_formats(std::ptr::from_ref(self).cast_mut(), ft) }
    }
}

/// How often refresh-on brings the mode up to date (3.8's
/// `WINDOW_COPY_REFRESH_INTERVAL`).
const WINDOW_COPY_REFRESH_INTERVAL: Duration = Duration::from_millis(50);

/// Arms the refresh timer while the mode's refresh is on
/// (`window_copy_refresh_arm`), and drops it when it is off. The
/// closure keeps the mode's entry id to compare it with the pane's
/// first mode: the timer goes with the mode's data, so it never fires
/// for a mode that is gone.
///
/// # Safety
/// `cm` must be the data of a live copy mode.
unsafe fn window_copy_refresh_arm(cm: *mut WindowCopyModeData) {
    unsafe {
        if !(*cm).mode.refresh_active {
            (*cm).refreshtimer = None;
            return;
        }
        let (pane, entry) = ((*cm).pane, (*cm).id);
        (*cm).refreshtimer = timer_add(
            WINDOW_COPY_REFRESH_INTERVAL,
            Box::new(move || window_copy_refresh_timer(pane, entry)),
        );
    }
}

/// The refresh timer (`window_copy_refresh_timer`): when the pane has
/// output the mode has not shown and no selection is being made, the
/// mode is brought up to date from the pane and drawn, following the
/// output when its cursor was on the last row. Nothing happens and the
/// timer stops while another mode is over this one, as in 3.8 (where
/// `refresh_active` stays on).
unsafe fn window_copy_refresh_timer(pane: PaneId, entry: ModeId) {
    unsafe {
        let Some(wp) = pane_from_id(pane) else { return };
        let cm = window_copy_data_of(wp);
        if cm.is_null() || (*cm).id != entry || !(*cm).mode.refresh_active {
            return;
        }

        if (*wp).flags.intersects(WindowPaneFlags::PANE_UNSEENCHANGES) && (*cm).mode.refresh_may_run() {
            let follow = (*cm).mode.refresh_follows();
            // Refresh is only on for a mode that shows its own pane, whose
            // screen is another object than the mode.
            let src = &raw const (*wp).term.base;
            window_copy_draw(cm, |mode, sink, look, host| {
                mode.do_refresh(sink, look, host, &*src, follow);
            });
            window_copy_redraw_screen(cm);
            // The timer runs outside key handling, so force a repaint.
            (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
            (*wp).flags &= !WindowPaneFlags::PANE_UNSEENCHANGES;
        }

        window_copy_refresh_arm(cm);
    }
}

/// Arms the drag-scroll timer for copy mode. The closure keeps the pane
/// and finds its copy mode again when it fires.
unsafe fn window_copy_drag_arm(cm: *mut WindowCopyModeData) {
    unsafe {
        let pane = (*cm).pane;
        (*cm).dragtimer = timer_add(
            WINDOW_COPY_DRAG_REPEAT_TIME,
            Box::new(move || window_copy_scroll_timer_fire(pane)),
        );
    }
}

/// Drag-scroll timer callback: scroll up or down while the mouse is at
/// the pane edge.
unsafe fn window_copy_scroll_timer_fire(pane: PaneId) {
    unsafe {
        let Some(wp) = pane_from_id(pane) else { return };
        let cm = window_copy_data_of(wp);
        if cm.is_null() {
            return;
        }

        // Cancel existing timer (will re-arm below if still at edge).
        (*cm).dragtimer = None;

        if window_copy_draw(cm, CopyMode::drag_scroll) {
            window_copy_drag_arm(cm);
        }
    }
}

/// Makes the data of a mode in the pane of `ctx` that shows `backing`.
///
/// # Safety
/// The pane of `ctx` must be valid.
unsafe fn window_copy_common_init(ctx: &ModeCtx, backing: Box<Screen>) -> Box<WindowCopyModeData> {
    unsafe {
        let wp = ctx.pane();
        let base = &raw mut (*wp).term.base;

        let (searchtype, searchregex, searchstr) = if (*wp).searchstr.is_some() {
            (WindowCopy::SearchUp, (*wp).searchregex != 0, (*wp).searchstr.clone())
        } else {
            (WindowCopy::Off, false, None)
        };

        let modekeys = ModeKey::try_from(
            options_get_number((*window_pane_window(wp)).options, "mode-keys") as i32,
        )
        .expect("invalid modekey");
        let mut mode = CopyMode::new(
            Screen::new((*base).size_x(), (*base).size_y(), 0),
            backing,
            modekeys,
        );
        mode.searchtype = searchtype;
        mode.searchregex = searchregex;
        mode.searchstr = searchstr;

        let mut data = Box::new(WindowCopyModeData {
            pane: ctx.wp,
            swp: ctx.swp,
            id: ctx.id,
            mode,
            ictx: None,
            dragtimer: None,
            refreshtimer: None,
        });
        // The mode's screen starts with the global cursor colour and
        // style, as 3.8 does.
        screen_set_default_cursor(&mut data.mode.screen, GLOBAL_W_OPTIONS);
        data
    }
}

/// Starts copy mode, on a clone of the screen of the pane it shows
/// (`window_copy_init`).
unsafe fn window_copy_init(ctx: &ModeCtx, start: ModeStart<'_>) -> Option<Box<dyn WindowModeImpl>> {
    unsafe {
        let args = start.args;
        let wp = pane_ptr_from_id(ctx.swp);
        let base = &raw mut (*wp).term.base;

        // The size to clone for is the size of the mode's screen, which is
        // made as large as the screen of the pane the mode is in.
        let hint = &(*ctx.pane()).term.base.grid;
        let (sx, sy) = (hint.sx, hint.sy);
        let other = ctx.swp != Some(ctx.wp);
        let (backing, position) = clone_screen(&*base, sx, sy, true, other);
        let (cx, cy) = position.expect("asked for the cursor");
        let mut boxed = window_copy_common_init(ctx, backing);
        // The data is reached through the pointer while the functions
        // below run, as everywhere in this file.
        let cm: *mut WindowCopyModeData = &raw mut *boxed;
        let data = cm;
        (*data).mode.other_source = other;
        (*data).mode.sync_snapshot(&(*base).grid);

        (*data).mode.cx = cx;
        if cy < (*data).mode.backing.grid.hsize {
            (*data).mode.cy = 0;
            (*data).mode.oy = (*data).mode.backing.grid.hsize - cy;
        } else {
            (*data).mode.cy = cy - (*data).mode.backing.grid.hsize;
            (*data).mode.oy = 0;
        }

        (*data).mode.scroll_exit = args.is_some_and(|a| args_has(a, 'e'));
        (*data).mode.hide_position = args.is_some_and(|a| args_has(a, 'H'));

        if let Some(hl) = &(*base).hyperlinks {
            // The set screen::new made is dropped here (upstream 314f0ae9).
            (*data).mode.screen.hyperlinks = Some(hl.clone());
        }
        let option = window_copy_line_numbers_option(cm);
        ((*data).mode.screen.cx, (*data).mode.screen.cy) = (*data).mode.screen_cursor(option);
        (*data).mode.mx = (*data).mode.cx;
        (*data).mode.my = (*data).mode.backing.grid.hsize + (*data).mode.cy - (*data).mode.oy;
        (*data).mode.showmark = false;

        // The pane does not show the mode's screen yet.
        window_copy_draw_screen(cm, |mode, sink, look, host| {
            mode.redraw_screen(sink, look, host);
        });

        Some(boxed)
    }
}

/// Starts view mode, on an empty screen that output is written to
/// (`window_copy_view_init`).
unsafe fn window_copy_view_init(ctx: &ModeCtx, _start: ModeStart<'_>) -> Option<Box<dyn WindowModeImpl>> {
    unsafe {
        let wp = ctx.pane();
        let base: *mut Screen = &raw mut (*wp).term.base;
        let sx = (*base).size_x();

        let backing = Box::new(Screen::new(sx, (*base).size_y(), u32::MAX));
        let mut data = window_copy_common_init(ctx, backing);
        data.mode.viewmode = true;
        data.mode.line_numbers = 0;

        data.ictx = Some(InputCtx::new(None));
        data.mode.mx = data.mode.cx;
        data.mode.my = data.mode.backing.grid.hsize + data.mode.cy - data.mode.oy;
        data.mode.showmark = false;

        Some(data)
    }
}

/// Starts view mode in the pane unless it is its first mode already,
/// for output that is added to it after. Leaving a mode started with
/// -k (display-panes) kills the pane, and then there is no pane left:
/// None. 3.8 adds the output to the freed pane.
///
/// # Safety
/// `wp` must be a registered pane.
pub unsafe fn window_copy_view_mode(wp: *mut WindowPane) -> Option<*mut WindowPane> {
    unsafe {
        let id = pane_id_from_ptr(wp);
        if !(*wp).mode().is_some_and(|wme| std::ptr::eq(wme.mode, &WINDOW_VIEW_MODE)) {
            window_pane_set_mode(wp, null_mut(), &raw const WINDOW_VIEW_MODE, null_mut(), None);
        }
        id.and_then(|id| pane_from_id(id))
    }
}

/// Adds `text` as a line of output to the view mode that is the pane's
/// first mode (`window_copy_vadd`). With `parse` escape sequences in it
/// are parsed into the backing screen by the mode's parser, which keeps
/// its state from one line to the next. Otherwise it is written as it
/// is. The bytes need not be UTF-8.
///
/// # Safety
/// `wp` must be a registered pane whose first mode is view mode.
pub unsafe fn window_copy_add(wp: *mut WindowPane, parse: bool, text: &[u8]) {
    unsafe {
        debug_assert!((*wp).mode().is_some_and(|wme| std::ptr::eq(wme.mode, &WINDOW_VIEW_MODE)));
        let cm = window_copy_data_of(wp);
        if cm.is_null() {
            return;
        }
        let data = cm;

        let line = window_copy_draw(cm, |mode, sink, _, _| mode.view_start_line(sink));
        if parse {
            let copy = &mut *data;
            if let Some(ictx) = copy.ictx.as_mut() {
                ictx.parse_screen(&mut copy.mode.backing, WriteTarget::None, None, None, text);
            }
        } else {
            window_copy_draw(cm, |mode, sink, _, _| mode.view_put(sink, text));
        }
        window_copy_draw(cm, |mode, sink, look, host| mode.view_end_line(sink, look, host, line));
    }
}

/// Turns line numbers on or off in the pane's copy mode, if copy mode
/// (not view mode) is its first mode (`window_copy_set_line_numbers`).
/// On follows the copy-mode-line-numbers option.
///
/// # Safety
/// `wp` must be a registered pane.
pub unsafe fn window_copy_set_line_numbers(wp: *mut WindowPane, enabled: bool) {
    unsafe {
        if !(*wp).mode().is_some_and(|wme| std::ptr::eq(wme.mode, &WINDOW_COPY_MODE)) {
            return;
        }
        let cm = window_copy_data_of(wp);
        if cm.is_null() {
            return;
        }
        window_copy_draw(cm, |mode, sink, look, host| {
            mode.set_line_numbers(sink, look, host, enabled, false);
        });
    }
}

pub unsafe fn window_copy_pageup(wp: *mut WindowPane, half_page: i32) {
    unsafe {
        let cm = window_copy_data_of(wp);
        if !cm.is_null() {
            window_copy_pageup1(cm, half_page);
        }
    }
}

/// Moves a page, or with `half_page` half a page, into the history.
pub unsafe fn window_copy_pageup1(cm: *mut WindowCopyModeData, half_page: i32) {
    unsafe {
        window_copy_draw(cm, |mode, sink, look, host| {
            mode.pageup(sink, look, host, half_page != 0);
        });
    }
}

pub unsafe fn window_copy_pagedown(wp: *mut WindowPane, half_page: i32, scroll_exit: bool) {
    unsafe {
        let cm = window_copy_data_of(wp);
        if !cm.is_null() && window_copy_pagedown1(cm, half_page, scroll_exit) {
            window_pane_reset_mode(wp);
        }
    }
}

/// Moves a page, or with `half_page` half a page, towards the end.
/// Returns true when the mode is to end: `scroll_exit` is set and the
/// view reached the end.
pub unsafe fn window_copy_pagedown1(
    cm: *mut WindowCopyModeData,
    half_page: i32,
    scroll_exit: bool,
) -> bool {
    unsafe {
        window_copy_draw(cm, |mode, sink, look, host| {
            mode.pagedown(sink, look, host, half_page != 0, scroll_exit)
        })
    }
}

/// The copy or view mode pane `wp` is in, None in any other mode or
/// none.
///
/// # Safety
/// The pane's mode entries and their data must be valid, and must not
/// change while the reference is held.
pub unsafe fn window_copy_mode_of(wp: &WindowPane) -> Option<&CopyMode> {
    let wme = wp.mode()?;
    match wme.imp.as_deref() {
        Some(imp) => imp.as_any().downcast_ref::<WindowCopyModeData>().map(|data| &data.mode),
        // SAFETY: the caller keeps the running mode valid.
        None => RUNNING.get().filter(|&(id, _)| id == wme.id).map(|(_, data)| unsafe { &(*data).mode }),
    }
}

/// Adds the formats of the copy mode that runs a command in pane `wp`,
/// lent out by its entry, to `ft`.
///
/// # Safety
/// `wp` must be a valid pane.
pub unsafe fn window_copy_running_formats(wp: *mut WindowPane, ft: &mut FormatTree) {
    unsafe {
        let Some(wme) = (*wp).mode() else { return };
        if wme.imp.is_none()
            && let Some((id, cm)) = RUNNING.get()
            && id == wme.id
        {
            window_copy_formats(cm, ft);
        }
    }
}

/// Adds the mode's formats to `ft` (`window_copy_formats`): the values
/// the core works out, and callbacks for the word, line, hyperlink and
/// match under the cursor.
pub unsafe fn window_copy_formats(cm: *mut WindowCopyModeData, ft: &mut FormatTree) {
    unsafe {
        let data = cm;
        let oo = (*window_pane_window(pane_ptr_from_id(Some((*cm).pane)))).options;
        let numbers = LineNumbers::from_option(options_get_number(oo, "copy-mode-line-numbers"));

        for (name, value) in (*data).mode.format_values(numbers) {
            format_add!(ft, name, "{}", value);
        }
        format_add_cb(ft, b"search_match", formats::search_match);
        format_add_cb(ft, b"copy_cursor_word", formats::cursor_word);
        format_add_cb(ft, b"copy_cursor_line", formats::cursor_line);
        format_add_cb(ft, b"copy_cursor_hyperlink", formats::cursor_hyperlink);
    }
}

pub unsafe fn window_copy_size_changed(cm: *mut WindowCopyModeData) {
    unsafe {
        window_copy_draw(cm, CopyMode::size_changed);
    }
}

unsafe fn window_copy_resize(cm: *mut WindowCopyModeData, sx: u32, sy: u32) {
    unsafe {
        let data = cm;
        let s: *mut Screen = &raw mut (*data).mode.screen;
        let gd: *mut Grid = &raw mut *(*data).mode.backing.grid;
        let mut wx = 0;
        let mut wy = 0;
        // int reflow;

        (*s).resize(sx, sy, false);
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

        window_copy_size_changed(cm);
        window_copy_redraw_screen(cm);
    }
}

/// The key table of the mode in pane `pane`: copy-mode-vi with vi keys.
unsafe fn window_copy_key_table(pane: PaneId) -> &'static str {
    unsafe {
        if matches!(
            ModeKey::try_from(
                options_get_number((*window_pane_window(pane_ptr_from_id(Some(pane)))).options, "mode-keys") as i32
            ),
            Ok(ModeKey::Vi)
        ) {
            "copy-mode-vi"
        } else {
            "copy-mode"
        }
    }
}

/// Runs a copy mode command (`send-keys -X`): argument 0 is its name.
/// A command of the core runs on the mode with the pane as sink, the
/// others in the adapter. After it the search marks are cleared as the
/// table says, and the mode is drawn again or left.
unsafe fn window_copy_command(
    cm: *mut WindowCopyModeData,
    c: *mut Client,
    s: *mut Session,
    wl: Option<WinlinkId>,
    args: Option<&Args>,
    m: Option<&MouseEvent>,
) {
    unsafe {
        let data = cm;
        let Some(args) = args else { return };
        let count = args_count(args);

        if count == 0 {
            return;
        }
        let command = args_string(args, 0).unwrap_or_default().to_bytes();

        if let Some(m) = m
            && m.valid
            && !MOUSE_WHEEL(m.report.b)
        {
            window_copy_move_mouse(m);
        }

        // A command that is not found or whose arguments do not parse
        // still updates the position indicator, as in 3.8.
        let mut action = Action::Move;
        let mut clear = false;
        if let Some(entry) = command::find(command) {
            if !c.is_null() && (*c).flags.intersects(ClientFlag::READONLY) && !entry.readonly {
                status_message_set!(c, -1, 1, false, false, "client is read-only");
                return;
            }
            // A command whose arguments do not parse does nothing and
            // clears nothing, as in 3.8 (where the error is dropped).
            if let Ok(wargs) = args_parse(&entry.args, args_values(args)) {
                clear = entry.clears_marks(window_copy_keys(cm));
                action = match (entry.command, m) {
                    // begin-selection from the mouse starts a drag,
                    // which needs the client and the event.
                    (command::CoreCommand::BeginSelection, Some(m)) => {
                        window_copy_start_drag(c, m);
                        Action::Move
                    }
                    (cmd, _) => window_copy_run_core(cm, c, s, wl, args, &wargs, cmd),
                };
            }
        }

        if !command.starts_with(b"search-") && (*data).mode.searchmark.is_some() {
            if clear {
                (*data).mode.searchmark = None;
                (*data).mode.searchx = -1;
                (*data).mode.searchy = -1;
            }
            if action == Action::Move {
                action = Action::Redraw;
            }
        }
        let wme = (*cm).ctx().entry();
        if !wme.is_null() {
            (*wme).prefix = 1;
        }

        if action == Action::Cancel {
            window_pane_reset_mode(pane_ptr_from_id(Some((*cm).pane)));
        } else if action == Action::Redraw {
            window_copy_redraw_screen(cm);
        } else if action == Action::Move {
            // Only the first line, where the position indicator is.
            window_copy_redraw_lines(cm, 0, 1);
        }
    }
}

/// Runs a command of the core on the mode, with the session's
/// `word-separators` (the global ones without a session), the command's
/// parsed arguments, whether the client is dragging the mouse, for a
/// search command its text and for a copy command its buffer prefix and
/// command, expanded.
///
/// # Safety
/// `cm` must be the data of a live copy mode, `c` a valid client or null, `s`
/// a valid session or null, `args` the arguments of send-keys and
/// `wargs` the command's arguments parsed with its template.
unsafe fn window_copy_run_core(
    cm: *mut WindowCopyModeData,
    c: *mut Client,
    s: *mut Session,
    wl: Option<WinlinkId>,
    args: &Args,
    wargs: &Args,
    cmd: command::CoreCommand,
) -> Action {
    unsafe {
        let oo = if s.is_null() { GLOBAL_S_OPTIONS } else { (*s).options };
        let separators = options_get_string(oo, "word-separators");
        let arg = args_string(wargs, 0).map(CStr::to_bytes);
        use command::CoreCommand as C;
        let search = match cmd {
            C::SearchBackward | C::SearchBackwardText | C::SearchForward | C::SearchForwardText => {
                window_copy_expand_search_string(cm, args, arg)
            }
            _ => None,
        };

        // The copy commands' prefix and command, expanded for the pane.
        // A pipe command takes the command first and the prefix second,
        // and expands the command only with a session.
        let wp = pane_ptr_from_id(Some((*cm).pane));
        let expand = |i: u32| {
            let a = args_string(wargs, i)?;
            let expanded = format_single(null_mut(), a.to_bytes(), c, s, wl, wp);
            let text = expanded.to_bytes().to_vec();
            Some(text)
        };
        let (copy_prefix, pipe_command) = match cmd {
            C::CopyPipeEndOfLine
            | C::CopyPipeEndOfLineAndCancel
            | C::CopyPipeLine
            | C::CopyPipeLineAndCancel
            | C::CopyPipeNoClear
            | C::CopyPipe
            | C::CopyPipeAndCancel
            | C::PipeNoClear
            | C::Pipe
            | C::PipeAndCancel => {
                let command = if !s.is_null() && arg.is_some_and(|a| !a.is_empty()) {
                    expand(0)
                } else {
                    None
                };
                (expand(1), command)
            }
            C::CopyEndOfLine
            | C::CopyEndOfLineAndCancel
            | C::CopyLine
            | C::CopyLineAndCancel
            | C::CopySelectionNoClear
            | C::CopySelection
            | C::CopySelectionAndCancel => (expand(0), None),
            _ => (None, None),
        };

        let input = CommandInput {
            prefix: {
                let wme = (*cm).ctx().entry();
                if wme.is_null() { 1 } else { (*wme).prefix }
            },
            arg,
            start_output: args_has(wargs, 'o'),
            separators,
            dragging: !c.is_null() && (*c).mouse.dragging(),
            search: search.as_deref(),
            copy_prefix: copy_prefix.as_deref(),
            pipe_command: pipe_command.as_deref(),
            paste: !args_has(wargs, 'P'),
            clipboard: !args_has(wargs, 'C'),
            has_session: !s.is_null(),
            // The pane the mode shows is another object than the mode.
            // View mode shows none.
            source: (*cm)
                .swp
                .filter(|_| cmd == C::RefreshNow)
                .and_then(|id| pane_from_id(id))
                .map(|p| &(*p).term.base),
        };
        let data = cm;
        let was_active = (*data).mode.refresh_active;
        let action = window_copy_draw_in(cm, s, |mode, sink, look, host| {
            mode.run_command(sink, look, host, cmd, &input)
        });
        // refresh-on starts the timer only when it was off, refresh-off
        // stops it.
        if (*data).mode.refresh_active != was_active {
            window_copy_refresh_arm(cm);
        }
        // What refresh-now showed is seen.
        if cmd == C::RefreshNow && (*data).mode.refresh_allowed() {
            (*wp).flags &= !WindowPaneFlags::PANE_UNSEENCHANGES;
        }
        action
    }
}

/// The text of a search command (`window_copy_expand_search_string`):
/// its argument, expanded as a format for the pane when send-keys had
/// -F. None for no argument, an empty one or an empty expansion.
///
/// # Safety
/// `cm` must be the data of a live copy mode and `args` the arguments of
/// send-keys.
unsafe fn window_copy_expand_search_string(
    cm: *mut WindowCopyModeData,
    args: &Args,
    arg: Option<&[u8]>,
) -> Option<Vec<u8>> {
    unsafe {
        let arg = arg.filter(|a| !a.is_empty())?;
        if !args_has(args, 'F') {
            return Some(arg.to_vec());
        }
        let expanded = format_single(
            null_mut(),
            arg,
            null_mut(),
            null_mut(),
            None,
            pane_ptr_from_id(Some((*cm).pane)),
        );
        let text = expanded.into_bytes();
        (!text.is_empty()).then_some(text)
    }
}


/// What the core asks the server, for the mode of one pane.
struct CopyServerHost {
    /// The pane the mode is in.
    wp: *mut WindowPane,
    /// The hyperlinks of the mode's screen, a handle of its own, so the
    /// set may be read and changed while the core holds the mode.
    hyperlinks: Option<HyperlinksRef>,
    /// The session a pipe's job starts in, null for none.
    session: *mut Session,
    /// What the core left to do, carried out when it is done.
    effects: RefCell<Vec<CopyEffect>>,
}

impl CopyServerHost {
    /// Carries out the effects the core left, in order
    /// (window-copy.c's paste, job and event calls).
    ///
    /// # Safety
    /// The pane must be registered and the session valid or null. No
    /// reference into the mode may be held: the effects run hooks.
    unsafe fn finish(self) {
        unsafe {
            for effect in self.effects.into_inner() {
                match effect {
                    CopyEffect::ClipboardSet => events_fire_pane("pane-set-clipboard", self.wp),
                    CopyEffect::PasteAdd { prefix, data } => {
                        let prefix = prefix.as_deref().map(String::from_utf8_lossy);
                        paste_add(prefix.as_deref(), data);
                    }
                    CopyEffect::PasteAppend { data: buf } => {
                        // The top buffer followed by the copy, under the
                        // top buffer's name.
                        let top = paste_get_top();
                        let mut data = Vec::new();
                        if let Some(pb) = &top {
                            data.extend_from_slice(pb.data());
                        }
                        data.extend_from_slice(&buf);
                        let _ = paste_set(data, top.as_ref().map(|pb| pb.name().as_bytes()));
                    }
                    CopyEffect::Pipe { command, input } => {
                        let command = command.filter(|c| !c.is_empty()).unwrap_or_else(|| {
                            options_get_string(GLOBAL_OPTIONS, "copy-command").to_bytes().to_vec()
                        });
                        if command.is_empty() {
                            continue;
                        }
                        let command = CString::new(command).expect("an option has no NUL");
                        let job = job_run(
                            Some(&command),
                            &[],
                            None,
                            self.session,
                            None,
                            None,
                            None,
                            JobFlag::JOB_NOWAIT,
                            -1,
                            -1,
                        );
                        // job_run fails if fork or socketpair do
                        // (upstream 2a5715fa).
                        if let Some(job) = job {
                            job_write(job, input.as_ptr().cast(), input.len());
                        }
                    }
                }
            }
        }
    }
}

/// A format tree for the pane of a copy mode without the mode's own
/// formats: the mode reads its options with it (the styles), and gives
/// its own values for the position line.
///
/// # Safety
/// `wp` must be a registered pane.
unsafe fn window_copy_format_tree(wp: *mut WindowPane) -> FormatTree {
    unsafe {
        let mut ft = format_create(null_mut(), null_mut(), FORMAT_NONE, FormatFlags::FORMAT_NOMODE);
        format_defaults(&mut ft, null_mut(), None, None, NonNull::new(wp));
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
            let mut ft = window_copy_format_tree(self.wp);
            for (name, value) in values {
                format_add!(&mut ft, name, "{}", value);
            }
            let expanded = format_engine_expand(&ft, template, false);
            if expanded.is_empty() {
                return None;
            }
            let mut layout = format_drawer(self.hyperlinks.clone());
            Some(layout(base, width, &String::from_utf8_lossy(&expanded)))
        }
    }

    fn timer(&self) -> u64 {
        get_timer()
    }

    fn saved_search(&self) -> SavedSearch {
        // SAFETY: the pane is registered while its mode runs. Its search
        // fields are not part of the mode the core holds.
        unsafe {
            SavedSearch {
                text: (*self.wp).searchstr.clone(),
                regex: (*self.wp).searchregex,
            }
        }
    }

    fn save_search(&self, search: SavedSearch) {
        // SAFETY: as for saved_search.
        unsafe {
            (*self.wp).searchstr = search.text;
            (*self.wp).searchregex = search.regex;
        }
    }

    fn take_redraw(&self) -> bool {
        // SAFETY: the pane is registered while its mode runs. Its flags
        // are not part of the mode.
        unsafe {
            let had = (*self.wp).flags.intersects(WindowPaneFlags::PANE_REDRAW);
            (*self.wp).flags &= !WindowPaneFlags::PANE_REDRAW;
            had
        }
    }

    fn restore_redraw(&self) {
        // SAFETY: as for take_redraw.
        unsafe {
            (*self.wp).flags |= WindowPaneFlags::PANE_REDRAW;
        }
    }

    fn effect(&self, effect: CopyEffect) {
        self.effects.borrow_mut().push(effect);
    }

    fn word_separators(&self) -> CString {
        // SAFETY: the global options exist while a pane does.
        unsafe { format_word_separators().to_owned() }
    }

    fn hyperlink_uri(&self, link: u32) -> Option<String> {
        let found = self.hyperlinks.as_ref()?.get(link)?;
        Some(String::from_utf8_lossy(&found.uri).into_owned())
    }
}

/// The styles and options the core draws with, read from the options of
/// the window the mode's pane is in.
///
/// # Safety
/// `cm` must be the data of a live copy mode.
unsafe fn window_copy_look(cm: *mut WindowCopyModeData) -> CopyLook {
    unsafe {
        let wp: *mut WindowPane = pane_ptr_from_id(Some((*cm).pane));
        let oo: *mut Options = (*window_pane_window(wp)).options;
        let ft = window_copy_format_tree(wp);
        let cell = |name: &str| {
            let mut gc = GRID_DEFAULT_CELL;
            style_apply(&mut gc, oo, name, Some(&ft));
            gc.flags |= GridFlag::NOPALETTE;
            gc
        };
        CopyLook {
            position: cell("copy-mode-position-style"),
            selection: cell("copy-mode-selection-style"),
            current_line: cell("copy-mode-current-line-style"),
            current_line_active: options_get_string(oo, "copy-mode-current-line-style").to_bytes() != b"default",
            position_format: options_get_string(oo, "copy-mode-position-format").to_bytes().to_vec(),
            matched: cell("copy-mode-match-style"),
            current: cell("copy-mode-current-match-style"),
            mark: cell("copy-mode-mark-style"),
            line_number: cell("copy-mode-line-number-style"),
            current_line_number: cell("copy-mode-current-line-number-style"),
            keys: ModeKey::try_from(options_get_number(oo, "mode-keys") as i32)
                .expect("invalid modekey"),
            line_numbers: LineNumbers::from_option(options_get_number(
                oo,
                "copy-mode-line-numbers",
            )),
            wrap_search: options_get_number(oo, "wrap-search") != 0,
            set_clipboard: options_get_number(GLOBAL_OPTIONS, "set-clipboard") != 0,
        }
    }
}

/// The mode-keys option of the window the mode's pane is in.
///
/// # Safety
/// `cm` must be the data of a live copy mode.
unsafe fn window_copy_keys(cm: *mut WindowCopyModeData) -> ModeKey {
    unsafe {
        let oo = (*window_pane_window(pane_ptr_from_id(Some((*cm).pane)))).options;
        ModeKey::try_from(options_get_number(oo, "mode-keys") as i32).expect("invalid modekey")
    }
}

/// The copy-mode-line-numbers option of the window the mode's pane is
/// in.
///
/// # Safety
/// `cm` must be the data of a live copy mode.
unsafe fn window_copy_line_numbers_option(cm: *mut WindowCopyModeData) -> LineNumbers {
    unsafe {
        let oo = (*window_pane_window(pane_ptr_from_id(Some((*cm).pane)))).options;
        LineNumbers::from_option(options_get_number(oo, "copy-mode-line-numbers"))
    }
}

/// Runs `f` on the mode's core with a sink that draws on the mode's pane
/// (where C used `screen_write_start_pane`), the look read from the
/// options and the server as host. `f` calls one method of the core and
/// nothing C-shaped: the reference to the core lives only for it. What
/// the core left for the server is done after.
///
/// # Safety
/// `cm` must be the data of a live copy mode, the first mode of its pane.
unsafe fn window_copy_draw<R>(
    cm: *mut WindowCopyModeData,
    f: impl FnOnce(&mut CopyMode, &mut TargetSink, &CopyLook, &CopyServerHost) -> R,
) -> R {
    unsafe { window_copy_draw_in(cm, null_mut(), f) }
}

/// As `window_copy_draw`, with the session a pipe's job starts in.
///
/// # Safety
/// As `window_copy_draw`, and `s` must be a valid session or null.
unsafe fn window_copy_draw_in<R>(
    cm: *mut WindowCopyModeData,
    s: *mut Session,
    f: impl FnOnce(&mut CopyMode, &mut TargetSink, &CopyLook, &CopyServerHost) -> R,
) -> R {
    unsafe {
        let wp: *mut WindowPane = pane_ptr_from_id(Some((*cm).pane));
        let data = cm;
        // The pane shows the mode's screen: C wrote to the pane's screen.
        debug_assert!(std::ptr::eq((*wp).screen, &raw const (*data).mode.screen));
        let look = window_copy_look(cm);
        let target = pane_id_from_ptr(wp).map_or(WriteTarget::None, WriteTarget::Pane);
        let mut sink = TargetSink::new(target, None);
        let host = CopyServerHost {
            wp,
            hyperlinks: (*data).mode.screen.hyperlinks().cloned(),
            session: s,
            effects: RefCell::new(Vec::new()),
        };
        let result = f(&mut (*data).mode, &mut sink, &look, &host);
        host.finish();
        result
    }
}

/// As `window_copy_draw`, with a sink for a screen that no terminal shows
/// (where C used `screen_write_start`): only the mode's screen changes.
///
/// # Safety
/// `cm` must be the data of a live copy mode.
unsafe fn window_copy_draw_screen<R>(
    cm: *mut WindowCopyModeData,
    f: impl FnOnce(&mut CopyMode, &mut TargetSink, &CopyLook, &CopyServerHost) -> R,
) -> R {
    unsafe {
        let data = cm;
        let look = window_copy_look(cm);
        let mut sink = TargetSink::new(WriteTarget::None, None);
        let host = CopyServerHost {
            wp: pane_ptr_from_id(Some((*cm).pane)),
            hyperlinks: (*data).mode.screen.hyperlinks().cloned(),
            session: null_mut(),
            effects: RefCell::new(Vec::new()),
        };
        let result = f(&mut (*data).mode, &mut sink, &look, &host);
        host.finish();
        result
    }
}




/// Draws `ny` rows from row `py`.
pub unsafe fn window_copy_redraw_lines(cm: *mut WindowCopyModeData, py: u32, ny: u32) {
    unsafe {
        window_copy_draw(cm, |mode, sink, look, host| {
            mode.redraw_lines(sink, look, host, py, ny);
        });
    }
}

/// Redraw after a style change, recomputing the selection so it uses the
/// new mode-style.
unsafe fn window_copy_style_changed(cm: *mut WindowCopyModeData) {
    unsafe {
        let data = cm;
        if (*data).mode.screen.sel.is_some() {
            window_copy_set_selection(cm, 0, 1);
        }
        window_copy_redraw_screen(cm);
    }
}

/// Draws every row of the mode's screen.
pub unsafe fn window_copy_redraw_screen(cm: *mut WindowCopyModeData) {
    unsafe {
        window_copy_draw(cm, |mode, sink, look, host| {
            mode.redraw_screen(sink, look, host);
        });
    }
}



/// Moves the cursor to `cx`, `cy`.
pub unsafe fn window_copy_update_cursor(cm: *mut WindowCopyModeData, cx: u32, cy: u32) {
    unsafe {
        window_copy_draw(cm, |mode, sink, look, host| {
            mode.update_cursor(sink, look, host, cx, cy);
        });
    }
}


/// Moves the selection's end to the cursor and sets the selection on the
/// mode's screen. Returns 1 when it is set.
pub unsafe fn window_copy_set_selection(
    cm: *mut WindowCopyModeData,
    may_redraw: i32,
    no_reset: i32,
) -> i32 {
    unsafe {
        window_copy_draw(cm, |mode, sink, look, host| {
            mode.set_selection(sink, look, host, may_redraw != 0, no_reset != 0)
        }) as i32
    }
}

pub unsafe fn window_copy_move_mouse(m: &MouseEvent) {
    unsafe {
        let Some(MousePane { wp, .. }) = cmd_mouse_pane(m) else {
            return;
        };
        // The copy or view mode the pane shows, also while it runs a
        // command (a mouse command finds the mode it runs in).
        let cm = window_copy_data_of(wp.as_ptr());
        if cm.is_null() {
            return;
        }

        let Some((x, y)) = cmd_mouse_at(wp.as_ptr(), m, false) else {
            return;
        };

        let data = cm;
        let x = (*data).mode.unoffset(window_copy_line_numbers_option(cm), x);
        window_copy_update_cursor(cm, x, y);
    }
}

pub unsafe fn window_copy_start_drag(c: *mut Client, m: &MouseEvent) {
    unsafe {
        if c.is_null() {
            return;
        }

        let Some(MousePane { wp, .. }) = cmd_mouse_pane(m) else {
            return;
        };
        // The copy or view mode the pane shows, also while it runs a
        // command (a mouse command finds the mode it runs in).
        let cm = window_copy_data_of(wp.as_ptr());
        if cm.is_null() {
            return;
        }

        let Some((x, y)) = cmd_mouse_at(wp.as_ptr(), m, true) else {
            return;
        };
        (*c).mouse.take_drag(MouseDrag::CopySelection, Some(MouseDrag::CopySelection));

        window_copy_draw(cm, |mode, sink, look, host| mode.start_drag(sink, look, host, x, y));
        window_copy_drag_update(c, m);
    }
}

pub unsafe fn window_copy_drag_update(c: *mut Client, m: &MouseEvent) {
    unsafe {
        if c.is_null() {
            return;
        }

        let Some(MousePane { wp, .. }) = cmd_mouse_pane(m) else {
            return;
        };
        // The copy or view mode the pane shows, also while it runs a
        // command (a mouse command finds the mode it runs in).
        let cm = window_copy_data_of(wp.as_ptr());
        if cm.is_null() {
            return;
        }

        let data = cm;
        (*data).dragtimer = None;

        let Some((x, y)) = cmd_mouse_at(wp.as_ptr(), m, false) else {
            return;
        };
        if window_copy_draw(cm, |mode, sink, look, host| mode.drag_update(sink, look, host, x, y)) {
            window_copy_drag_arm(cm);
        }
    }
}

pub unsafe fn window_copy_drag_release(c: *mut Client, m: &MouseEvent) {
    unsafe {
        if c.is_null() {
            return;
        }

        let Some(MousePane { wp, .. }) = cmd_mouse_pane(m) else {
            return;
        };
        // The copy or view mode the pane shows, also while it runs a
        // command (a mouse command finds the mode it runs in).
        let cm = window_copy_data_of(wp.as_ptr());
        if cm.is_null() {
            return;
        }

        let data = cm;
        if let Some((x, y)) = cmd_mouse_at(wp.as_ptr(), m, false) {
            window_copy_draw(cm, |mode, sink, look, host| mode.drag_release(sink, look, host, x, y));
        }
        (*data).dragtimer = None;
    }
}
