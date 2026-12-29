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
use crate::server::client::{ClientFlag, ClientId};
use crate::server::state::{with_client_mut, with_client_opt};
use crate::status::status_message_set_for;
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
use tmux_grid::{GRID_DEFAULT_CELL, GridCell, GridFlag};

use self::command::{Action, CommandInput};
use self::search::SavedSearch;
pub(crate) use self::state::CopyMode;
use self::state::{CopyEffect, CopyHost, CopyLook, LineNumbers, WindowCopy, clone_screen};
use crate::events::events_fire_pane;
use crate::format::env::format_engine_expand;
use crate::links::WinlinkId;
use crate::options::{Options, options_get_number, options_get_string};
use crate::session::{SessionId, session_opt_ptr, session_options};

pub static WINDOW_COPY_MODE: WindowMode = WindowMode {
    name: "copy-mode",
    flags: WindowModeFlags::empty(),
    default_format: None,
    commands: true,
    init: window_copy_init,
};

thread_local! {
    /// A copy mode lent to the formats of its own pane while it runs a
    /// command, when its entry has lent it out. It is set only while the
    /// mode is borrowed shared, around an expansion (`lend`).
    static LENT: Cell<Option<(ModeId, *const WindowCopyModeData)>> = const { Cell::new(None) };
}

/// The data of the copy or view mode that is pane `wp`'s first mode.
/// None for another mode, no mode, or a mode busy running a command.
///
/// # Safety
/// `wp` must be a valid pane, and its mode must not be reached another
/// way while the reference is held.
unsafe fn window_copy_data_of<'a>(wp: *mut WindowPane) -> Option<&'a mut WindowCopyModeData> {
    unsafe { (*wp).modes.first_mut()?.imp.as_deref_mut()?.as_any_mut().downcast_mut() }
}

/// The screen copy or view mode shows a part of (3.8's `get_screen` of
/// the two modes): the clone of the pane's screen it was started on.
/// None when the pane shows neither.
///
/// # Safety
/// `wp` must be a valid pane.
pub unsafe fn window_copy_get_screen(wp: *mut WindowPane) -> Option<*mut Screen> {
    unsafe { window_copy_data_of(wp).map(|data| &raw mut *data.mode.backing) }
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


/// What copy mode and view mode keep for one pane: the safe core, and
/// what the server side of the mode needs.
///
/// The mode's entry owns it in a Box. The entry keeps a pointer to the
/// core's `screen` field, which the Box keeps in place.
///
/// Its methods reach the pane by id. They are unsafe because the pane
/// must be registered, which it is while its mode is.
pub struct WindowCopyModeData {
    /// The pane the mode is in.
    pane: PaneId,
    /// The pane the mode shows, None for view mode.
    swp: Option<PaneId>,
    /// The mode's entry.
    id: ModeId,

    /// The state the safe core decides and draws with.
    mode: CopyMode,

    /// The parser of lines written to view mode, None in copy mode.
    ictx: Option<InputCtx>,

    /// The timer that scrolls while a drag is held at the pane's edge.
    dragtimer: Option<TimerHandle>,

    /// The timer that refreshes the mode from its pane while
    /// `mode.refresh_active` is set (refresh-on, 3.8).
    refreshtimer: Option<TimerHandle>,
}

impl WindowModeImpl for WindowCopyModeData {
    fn screen(&mut self) -> *mut Screen {
        &raw mut self.mode.screen
    }

    unsafe fn resize(&mut self, _ctx: &ModeCtx, sx: u32, sy: u32) {
        unsafe { self.resize_to(sx, sy) }
    }

    unsafe fn style_changed(&mut self, _ctx: &ModeCtx) {
        unsafe {
            if self.mode.screen.sel.is_some() {
                self.set_selection(false, true);
            }
            self.redraw_screen();
        }
    }

    /// copy-mode-vi with vi keys, copy-mode otherwise.
    unsafe fn key_table(&self, _ctx: &ModeCtx) -> Option<&'static str> {
        let keys = unsafe { ModeKey::try_from(options_get_number(self.window_options(), "mode-keys") as i32) };
        Some(if matches!(keys, Ok(ModeKey::Vi)) { "copy-mode-vi" } else { "copy-mode" })
    }

    unsafe fn command(
        &mut self,
        _ctx: &ModeCtx,
        c: Option<ClientId>,
        s: Option<SessionId>,
        wl: Option<WinlinkId>,
        args: Option<&Args>,
        m: Option<&MouseEvent>,
    ) {
        unsafe { self.do_command(c, s, wl, args, m) }
    }

    unsafe fn formats(&self, _ctx: &ModeCtx, ft: &mut FormatTree) {
        unsafe { self.add_formats(ft) }
    }
}

/// How often refresh-on brings the mode up to date (3.8's
/// `WINDOW_COPY_REFRESH_INTERVAL`).
const WINDOW_COPY_REFRESH_INTERVAL: Duration = Duration::from_millis(50);

impl WindowCopyModeData {
    /// Where the mode is.
    fn ctx(&self) -> ModeCtx {
        ModeCtx { id: self.id, wp: self.pane, swp: self.swp }
    }

    /// The pane the mode is in.
    ///
    /// # Safety
    /// The mode's pane must be registered.
    unsafe fn wp(&self) -> *mut WindowPane {
        unsafe { pane_ptr_from_id(Some(self.pane)) }
    }

    /// The options of the window the mode's pane is in.
    ///
    /// # Safety
    /// The mode's pane must be registered.
    unsafe fn window_options(&self) -> *mut Options {
        unsafe { (*window_pane_window(self.wp())).options }
    }

    /// The copy-mode-line-numbers option of the window the mode's pane
    /// is in.
    ///
    /// # Safety
    /// The mode's pane must be registered.
    unsafe fn line_numbers_option(&self) -> LineNumbers {
        unsafe { LineNumbers::from_option(options_get_number(self.window_options(), "copy-mode-line-numbers")) }
    }

    /// Runs `f`, which expands formats for the mode's pane while the mode
    /// runs a command, with the mode lent to those formats. The entry has
    /// lent the mode out to run the command, so the formats find it here,
    /// as 3.8's find the mode's data. The mode is borrowed shared
    /// meanwhile, so reading it through the lent pointer is sound.
    fn lend<R>(&self, f: impl FnOnce() -> R) -> R {
        /// Puts back the mode lent before, also when `f` unwinds.
        struct Restore(Option<(ModeId, *const WindowCopyModeData)>);
        impl Drop for Restore {
            fn drop(&mut self) {
                LENT.set(self.0);
            }
        }
        let _restore = Restore(LENT.replace(Some((self.id, std::ptr::from_ref(self)))));
        f()
    }

    /// Arms the refresh timer while the mode's refresh is on
    /// (`window_copy_refresh_arm`), and drops it when it is off. The
    /// closure keeps the mode's entry id to compare it with the pane's
    /// first mode: the timer goes with the mode's data, so it never fires
    /// for a mode that is gone.
    fn refresh_arm(&mut self) {
        if !self.mode.refresh_active {
            self.refreshtimer = None;
            return;
        }
        let (pane, entry) = (self.pane, self.id);
        self.refreshtimer = timer_add(
            WINDOW_COPY_REFRESH_INTERVAL,
            // SAFETY: the timer runs from the event loop, outside any mode.
            Box::new(move || unsafe { window_copy_refresh_timer(pane, entry) }),
        );
    }

    /// Arms the drag-scroll timer. The closure keeps the pane and finds
    /// its copy mode again when it fires.
    fn drag_arm(&mut self) {
        let pane = self.pane;
        self.dragtimer = timer_add(
            WINDOW_COPY_DRAG_REPEAT_TIME,
            // SAFETY: the timer runs from the event loop, outside any mode.
            Box::new(move || unsafe { window_copy_scroll_timer_fire(pane) }),
        );
    }

    /// Moves a page, or with `half` half a page, into the history.
    ///
    /// # Safety
    /// The mode's pane must be registered and show the mode.
    unsafe fn pageup(&mut self, half: bool) {
        unsafe { self.draw(|mode, sink, look, host| mode.pageup(sink, look, host, half)) }
    }

    /// Moves a page, or with `half` half a page, towards the end. Returns
    /// true when the mode is to end: `scroll_exit` is set and the view
    /// reached the end.
    ///
    /// # Safety
    /// The mode's pane must be registered and show the mode.
    unsafe fn pagedown(&mut self, half: bool, scroll_exit: bool) -> bool {
        unsafe { self.draw(|mode, sink, look, host| mode.pagedown(sink, look, host, half, scroll_exit)) }
    }

    /// Adds the mode's formats to `ft` (`window_copy_formats`): the
    /// values the core works out, and callbacks for the word, line,
    /// hyperlink and match under the cursor.
    ///
    /// # Safety
    /// The mode's pane must be registered.
    unsafe fn add_formats(&self, ft: &mut FormatTree) {
        let numbers = unsafe { self.line_numbers_option() };
        for (name, value) in self.mode.format_values(numbers) {
            format_add!(ft, name, "{}", value);
        }
        format_add_cb(ft, b"search_match", formats::search_match);
        format_add_cb(ft, b"copy_cursor_word", formats::cursor_word);
        format_add_cb(ft, b"copy_cursor_line", formats::cursor_line);
        format_add_cb(ft, b"copy_cursor_hyperlink", formats::cursor_hyperlink);
    }

    /// Fits the mode to a pane of `sx` by `sy`, keeping the cursor on the
    /// same character of the backing screen when it reflows.
    ///
    /// # Safety
    /// The mode's pane must be registered and show the mode.
    unsafe fn resize_to(&mut self, sx: u32, sy: u32) {
        let m = &mut self.mode;
        m.screen.resize(sx, sy, false);
        let mut cx = m.cx;
        // The history may have shrunk below the scroll offset (upstream
        // 022b5cf1), which would underflow below.
        let hsize = m.backing.grid.hsize;
        if m.oy > hsize + m.cy {
            m.oy = hsize + m.cy;
        }
        let mut cy = hsize + m.cy - m.oy;
        let reflow = m.backing.grid.sx != sx;
        let (mut wx, mut wy) = (0, 0);
        if reflow {
            (wx, wy) = m.backing.grid.wrap_position(cx, cy);
        }
        m.backing.resize_cursor(sx, sy, true, false, false);
        if reflow {
            (cx, cy) = m.backing.grid.unwrap_position(wx, wy);
        }

        m.cx = cx;
        let hsize = m.backing.grid.hsize;
        if cy < hsize {
            m.cy = 0;
            m.oy = hsize - cy;
        } else {
            m.cy = cy - hsize;
            m.oy = 0;
        }

        unsafe {
            self.draw(CopyMode::size_changed);
            self.redraw_screen();
        }
    }

    /// Runs a copy mode command (`send-keys -X`): argument 0 is its name.
    /// A command of the core runs on the mode with the pane as sink, the
    /// others in the adapter. After it the search marks are cleared as the
    /// table says, and the mode is drawn again or left.
    ///
    /// # Safety
    /// The mode's pane must be registered and show the mode, `c` must be
    /// a valid client or null and `s` a valid session or null.
    unsafe fn do_command(
        &mut self,
        c: Option<ClientId>,
        s: Option<SessionId>,
        wl: Option<WinlinkId>,
        args: Option<&Args>,
        m: Option<&MouseEvent>,
    ) {
        unsafe {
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
                Self::move_mouse(Some(self), m);
            }

            // A command that is not found or whose arguments do not parse
            // still updates the position indicator, as in 3.8.
            let mut action = Action::Move;
            let mut clear = false;
            if let Some(entry) = command::find(command) {
                let read_only = with_client_opt(c, |c| c.is_some_and(|c| c.flags.intersects(ClientFlag::READONLY)));
                if read_only && !entry.readonly {
                    status_message_set_for!(c, -1, 1, false, false, "client is read-only");
                    return;
                }
                // A command whose arguments do not parse does nothing and
                // clears nothing, as in 3.8 (where the error is dropped).
                if let Ok(wargs) = args_parse(&entry.args, args_values(args)) {
                    let keys = options_get_number(self.window_options(), "mode-keys");
                    clear = entry.clears_marks(ModeKey::try_from(keys as i32).expect("invalid modekey"));
                    action = match (entry.command, m) {
                        // begin-selection from the mouse starts a drag,
                        // which needs the client and the event.
                        (command::CoreCommand::BeginSelection, Some(m)) => {
                            Self::start_drag(Some(self), c, m);
                            Action::Move
                        }
                        (cmd, _) => self.run_core(c, s, wl, args, &wargs, cmd),
                    };
                }
            }

            if !command.starts_with(b"search-") && self.mode.searchmark.is_some() {
                if clear {
                    self.mode.searchmark = None;
                    self.mode.searchx = -1;
                    self.mode.searchy = -1;
                }
                if action == Action::Move {
                    action = Action::Redraw;
                }
            }
            let wme = self.ctx().entry();
            if !wme.is_null() {
                (*wme).prefix = 1;
            }

            if action == Action::Cancel {
                window_pane_reset_mode(self.wp());
            } else if action == Action::Redraw {
                self.redraw_screen();
            } else if action == Action::Move {
                // Only the first line, where the position indicator is.
                self.redraw_lines(0, 1);
            }
        }
    }

    /// Runs a command of the core on the mode, with the session's
    /// `word-separators` (the global ones without a session), the
    /// command's parsed arguments, whether the client is dragging the
    /// mouse, for a search command its text and for a copy command its
    /// buffer prefix and command, expanded.
    ///
    /// # Safety
    /// As `do_command`, and `args` must be the arguments of send-keys and
    /// `wargs` the command's arguments parsed with its template.
    unsafe fn run_core(
        &mut self,
        c: Option<ClientId>,
        s: Option<SessionId>,
        wl: Option<WinlinkId>,
        args: &Args,
        wargs: &Args,
        cmd: command::CoreCommand,
    ) -> Action {
        unsafe {
            let oo = session_options(s).unwrap_or(GLOBAL_S_OPTIONS);
            let separators = options_get_string(oo, "word-separators");
            let arg = args_string(wargs, 0).map(CStr::to_bytes);
            use command::CoreCommand as C;
            let search = match cmd {
                C::SearchBackward | C::SearchBackwardText | C::SearchForward | C::SearchForwardText => {
                    self.expand_search_string(args, arg)
                }
                _ => None,
            };

            // The copy commands' prefix and command, expanded for the pane.
            // A pipe command takes the command first and the prefix second,
            // and expands the command only with a session.
            let wp = self.wp();
            let expand = |i: u32| {
                let a = args_string(wargs, i)?;
                let expanded =
                    self.lend(|| with_client_opt(c, |c| format_single(null_mut(), a.to_bytes(), c, session_opt_ptr(s), wl, wp)));
                Some(expanded)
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
                    let command = if s.is_some() && arg.is_some_and(|a| !a.is_empty()) {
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
                    let wme = self.ctx().entry();
                    if wme.is_null() { 1 } else { (*wme).prefix }
                },
                arg,
                start_output: args_has(wargs, 'o'),
                separators,
                dragging: with_client_opt(c, |c| c.is_some_and(|c| c.mouse.dragging())),
                search: search.as_deref(),
                copy_prefix: copy_prefix.as_deref(),
                pipe_command: pipe_command.as_deref(),
                paste: !args_has(wargs, 'P'),
                clipboard: !args_has(wargs, 'C'),
                has_session: s.is_some(),
                // The pane the mode shows is another object than the mode.
                // View mode shows none.
                source: self
                    .swp
                    .filter(|_| cmd == C::RefreshNow)
                    .and_then(|id| pane_from_id(id))
                    .map(|p| &(*p).term.base),
            };
            let was_active = self.mode.refresh_active;
            let action = self.draw_to(WriteTarget::Pane(self.pane), s, |mode, sink, look, host| {
                mode.run_command(sink, look, host, cmd, &input)
            });
            // refresh-on starts the timer only when it was off, refresh-off
            // stops it.
            if self.mode.refresh_active != was_active {
                self.refresh_arm();
            }
            // What refresh-now showed is seen.
            if cmd == C::RefreshNow && self.mode.refresh_allowed() {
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
    /// The mode's pane must be registered, and `args` must be the
    /// arguments of send-keys.
    unsafe fn expand_search_string(&self, args: &Args, arg: Option<&[u8]>) -> Option<Vec<u8>> {
        let arg = arg.filter(|a| !a.is_empty())?;
        if !args_has(args, 'F') {
            return Some(arg.to_vec());
        }
        let text = unsafe {
            let wp = self.wp();
            self.lend(|| format_single(null_mut(), arg, None, null_mut(), None, wp))
        };
        (!text.is_empty()).then_some(text)
    }

    /// The styles and options the core draws with, read from the options
    /// of the window the mode's pane is in.
    ///
    /// # Safety
    /// The mode's pane must be registered.
    unsafe fn look(&self) -> CopyLook {
        unsafe {
            let wp = self.wp();
            let oo = self.window_options();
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
                keys: ModeKey::try_from(options_get_number(oo, "mode-keys") as i32).expect("invalid modekey"),
                line_numbers: LineNumbers::from_option(options_get_number(oo, "copy-mode-line-numbers")),
                wrap_search: options_get_number(oo, "wrap-search") != 0,
                set_clipboard: options_get_number(GLOBAL_OPTIONS, "set-clipboard") != 0,
            }
        }
    }

    /// Runs `f` on the mode's core with a sink that draws on the mode's
    /// pane (where C used `screen_write_start_pane`), the look read from
    /// the options and the server as host. What the core left for the
    /// server is done after.
    ///
    /// # Safety
    /// The mode's pane must be registered and show the mode.
    unsafe fn draw<R>(&mut self, f: impl FnOnce(&mut CopyMode, &mut TargetSink, &CopyLook, &CopyServerHost) -> R) -> R {
        unsafe { self.draw_to(WriteTarget::Pane(self.pane), None, f) }
    }

    /// As `draw`, to `target` and with the session a pipe's job starts
    /// in. With no target (where C used `screen_write_start`) only the
    /// mode's screen changes and no terminal is drawn on.
    ///
    /// # Safety
    /// The mode's pane must be registered, and show the mode for a target,
    /// and `s` must be a valid session or null.
    unsafe fn draw_to<R>(
        &mut self,
        target: WriteTarget,
        s: Option<SessionId>,
        f: impl FnOnce(&mut CopyMode, &mut TargetSink, &CopyLook, &CopyServerHost) -> R,
    ) -> R {
        unsafe {
            let wp = self.wp();
            // The pane shows the mode's screen: C wrote to the pane's screen.
            debug_assert!(
                matches!(target, WriteTarget::None) || std::ptr::eq((*wp).active_screen(), &raw const self.mode.screen)
            );
            let look = self.look();
            let mut sink = TargetSink::new(target, None);
            let host = CopyServerHost {
                wp,
                hyperlinks: self.mode.screen.hyperlinks().cloned(),
                session: s,
                effects: RefCell::new(Vec::new()),
            };
            let result = f(&mut self.mode, &mut sink, &look, &host);
            host.finish();
            result
        }
    }

    /// Draws `ny` rows from row `py`.
    ///
    /// # Safety
    /// The mode's pane must be registered and show the mode.
    unsafe fn redraw_lines(&mut self, py: u32, ny: u32) {
        unsafe { self.draw(|mode, sink, look, host| mode.redraw_lines(sink, look, host, py, ny)) }
    }

    /// Draws every row of the mode's screen.
    ///
    /// # Safety
    /// The mode's pane must be registered and show the mode.
    unsafe fn redraw_screen(&mut self) {
        unsafe { self.draw(CopyMode::redraw_screen) }
    }

    /// Moves the selection's end to the cursor and sets the selection on
    /// the mode's screen. Returns true when it is set.
    ///
    /// # Safety
    /// The mode's pane must be registered and show the mode.
    unsafe fn set_selection(&mut self, may_redraw: bool, no_reset: bool) -> bool {
        unsafe { self.draw(|mode, sink, look, host| mode.set_selection(sink, look, host, may_redraw, no_reset)) }
    }

    /// The copy or view mode under the mouse of `m`, with the pane it is
    /// in: `this` when the mouse is over its pane, otherwise the mode of
    /// the pane there from its entry.
    ///
    /// # Safety
    /// The mouse event's session and pane must be valid or gone, and the
    /// mode found must not be reached another way while it is held.
    unsafe fn under_mouse<'a>(this: Option<&'a mut Self>, m: &MouseEvent) -> Option<(&'a mut Self, NonNull<WindowPane>)> {
        unsafe {
            let MousePane { wp, .. } = cmd_mouse_pane(m)?;
            let data = match this {
                Some(data) if pane_id_from_ptr(wp.as_ptr()) == Some(data.pane) => data,
                _ => window_copy_data_of(wp.as_ptr())?,
            };
            Some((data, wp))
        }
    }

    /// Moves the cursor of the mode under the mouse to the mouse.
    ///
    /// # Safety
    /// As `under_mouse`.
    unsafe fn move_mouse(this: Option<&mut Self>, m: &MouseEvent) {
        unsafe {
            let Some((data, wp)) = Self::under_mouse(this, m) else { return };
            let Some((x, y)) = cmd_mouse_at(wp.as_ptr(), m, false) else { return };
            let x = data.mode.unoffset(data.line_numbers_option(), x);
            data.draw(|mode, sink, look, host| mode.update_cursor(sink, look, host, x, y));
        }
    }

    /// Starts a drag that selects text in the mode under the mouse.
    ///
    /// # Safety
    /// As `under_mouse`, and `c` must be a valid client or null.
    unsafe fn start_drag(this: Option<&mut Self>, c: Option<ClientId>, m: &MouseEvent) {
        unsafe {
            let Some(c) = c else {
                return;
            };
            let Some((data, wp)) = Self::under_mouse(this, m) else { return };
            let Some((x, y)) = cmd_mouse_at(wp.as_ptr(), m, true) else { return };
            let taken = with_client_mut(c, |c| {
                c.mouse.take_drag(MouseDrag::CopySelection, Some(MouseDrag::CopySelection));
            });
            if taken.is_none() {
                return;
            }

            data.draw(|mode, sink, look, host| mode.start_drag(sink, look, host, x, y));
            Self::drag_update(Some(data), m);
        }
    }

    /// Moves the end of a drag's selection to the mouse, and scrolls
    /// while the mouse is past the pane's top or bottom.
    ///
    /// # Safety
    /// As `under_mouse`.
    unsafe fn drag_update(this: Option<&mut Self>, m: &MouseEvent) {
        unsafe {
            let Some((data, wp)) = Self::under_mouse(this, m) else { return };
            data.dragtimer = None;

            let Some((x, y)) = cmd_mouse_at(wp.as_ptr(), m, false) else { return };
            if data.draw(|mode, sink, look, host| mode.drag_update(sink, look, host, x, y)) {
                data.drag_arm();
            }
        }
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
        let Some(data) = window_copy_data_of(wp) else { return };
        if data.id != entry || !data.mode.refresh_active {
            return;
        }

        if (*wp).flags.intersects(WindowPaneFlags::PANE_UNSEENCHANGES) && data.mode.refresh_may_run() {
            let follow = data.mode.refresh_follows();
            // Refresh is only on for a mode that shows its own pane, whose
            // screen is another object than the mode.
            let src = &raw const (*wp).term.base;
            data.draw(|mode, sink, look, host| mode.do_refresh(sink, look, host, &*src, follow));
            data.redraw_screen();
            // The timer runs outside key handling, so force a repaint.
            (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
            (*wp).flags &= !WindowPaneFlags::PANE_UNSEENCHANGES;
        }

        data.refresh_arm();
    }
}

/// Drag-scroll timer callback: scroll up or down while the mouse is at
/// the pane edge.
unsafe fn window_copy_scroll_timer_fire(pane: PaneId) {
    unsafe {
        let Some(wp) = pane_from_id(pane) else { return };
        let Some(data) = window_copy_data_of(wp) else { return };

        // Cancel existing timer (will re-arm below if still at edge).
        data.dragtimer = None;

        if data.draw(CopyMode::drag_scroll) {
            data.drag_arm();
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
        let mut data = window_copy_common_init(ctx, backing);
        let option = data.line_numbers_option();
        let m = &mut data.mode;
        m.other_source = other;
        m.sync_snapshot(&(*base).grid);

        m.cx = cx;
        let hsize = m.backing.grid.hsize;
        if cy < hsize {
            m.cy = 0;
            m.oy = hsize - cy;
        } else {
            m.cy = cy - hsize;
            m.oy = 0;
        }

        m.scroll_exit = args.is_some_and(|a| args_has(a, 'e'));
        m.hide_position = args.is_some_and(|a| args_has(a, 'H'));

        if let Some(hl) = &(*base).hyperlinks {
            // The set screen::new made is dropped here (upstream 314f0ae9).
            m.screen.hyperlinks = Some(hl.clone());
        }
        (m.screen.cx, m.screen.cy) = m.screen_cursor(option);
        m.mx = m.cx;
        m.my = hsize + m.cy - m.oy;
        m.showmark = false;

        // The pane does not show the mode's screen yet.
        data.draw_to(WriteTarget::None, None, CopyMode::redraw_screen);

        Some(data)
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
            window_pane_set_mode(wp, null_mut(), &WINDOW_VIEW_MODE, null_mut(), None);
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
        let Some(data) = window_copy_data_of(wp) else { return };

        let line = data.draw(|mode, sink, _, _| mode.view_start_line(sink));
        if parse {
            if let Some(ictx) = data.ictx.as_mut() {
                ictx.parse_screen(&mut data.mode.backing, WriteTarget::None, None, None, text);
            }
        } else {
            data.draw(|mode, sink, _, _| mode.view_put(sink, text));
        }
        data.draw(|mode, sink, look, host| mode.view_end_line(sink, look, host, line));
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
        let Some(data) = window_copy_data_of(wp) else { return };
        data.draw(|mode, sink, look, host| mode.set_line_numbers(sink, look, host, enabled, false));
    }
}

/// Moves the pane's copy mode a page, or with `half_page` half a page,
/// into the history.
///
/// # Safety
/// `wp` must be a registered pane.
pub unsafe fn window_copy_pageup(wp: *mut WindowPane, half_page: i32) {
    unsafe {
        if let Some(data) = window_copy_data_of(wp) {
            data.pageup(half_page != 0);
        }
    }
}

/// Moves the pane's copy mode a page, or with `half_page` half a page,
/// towards the end, and leaves it when `scroll_exit` is set and the view
/// reached the end.
///
/// # Safety
/// `wp` must be a registered pane.
pub unsafe fn window_copy_pagedown(wp: *mut WindowPane, half_page: i32, scroll_exit: bool) {
    unsafe {
        if let Some(data) = window_copy_data_of(wp)
            && data.pagedown(half_page != 0, scroll_exit)
        {
            window_pane_reset_mode(wp);
        }
    }
}

/// The copy or view mode pane `wp` is in, None in any other mode or
/// none. A mode busy running a command is found while it lends itself
/// to formats.
///
/// # Safety
/// The pane's mode entries and their data must be valid, and must not
/// change while the reference is held.
pub unsafe fn window_copy_mode_of(wp: &WindowPane) -> Option<&CopyMode> {
    let wme = wp.mode()?;
    match wme.imp.as_deref() {
        Some(imp) => imp.as_any().downcast_ref::<WindowCopyModeData>().map(|data| &data.mode),
        // SAFETY: a lent mode stays borrowed shared until it is taken
        // back, and the caller holds the reference no longer.
        None => LENT.get().filter(|&(id, _)| id == wme.id).map(|(_, data)| unsafe { &(*data).mode }),
    }
}

/// Adds the formats of the copy mode that runs a command in pane `wp`
/// and lends itself to the pane's formats meanwhile, to `ft`.
///
/// # Safety
/// `wp` must be a valid pane.
pub unsafe fn window_copy_lent_formats(wp: *mut WindowPane, ft: &mut FormatTree) {
    unsafe {
        let Some(wme) = (*wp).mode() else { return };
        if wme.imp.is_none()
            && let Some((id, data)) = LENT.get()
            && id == wme.id
        {
            (*data).add_formats(ft);
        }
    }
}

/// Starts a drag in the copy mode under the mouse for client `c`
/// (copy-mode -M). Nothing starts without a client.
///
/// # Safety
/// The mouse event's session and pane must be valid or gone.
pub unsafe fn window_copy_start_drag(c: Option<ClientId>, m: &MouseEvent) {
    unsafe { WindowCopyModeData::start_drag(None, c, m) }
}

/// The drag callback of the copy mode under the mouse.
///
/// # Safety
/// As `window_copy_start_drag`.
pub unsafe fn window_copy_drag_update(m: &MouseEvent) {
    unsafe { WindowCopyModeData::drag_update(None, m) }
}

/// The drag-end callback of the copy mode under the mouse: ends the
/// drag.
///
/// # Safety
/// As `window_copy_start_drag`.
pub unsafe fn window_copy_drag_release(m: &MouseEvent) {
    unsafe {
        let Some((data, wp)) = WindowCopyModeData::under_mouse(None, m) else { return };
        if let Some((x, y)) = cmd_mouse_at(wp.as_ptr(), m, false) {
            data.draw(|mode, sink, look, host| mode.drag_release(sink, look, host, x, y));
        }
        data.dragtimer = None;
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
    session: Option<SessionId>,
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
                            job_write(job, &input);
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
        let mut ft = format_create(None, null_mut(), FORMAT_NONE, FormatFlags::FORMAT_NOMODE);
        format_defaults(&mut ft, None, None, None, NonNull::new(wp));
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
