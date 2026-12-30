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
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString, c_int};
use std::path::{Path, PathBuf};
use std::ptr::{null_mut};
use std::rc::Rc;
use std::sync::atomic;
use std::sync::atomic::AtomicU32;

use tmux_event::{EV_READ, EV_WRITE, Evbuffer, IoHandle, TimerHandle, io_register};
use tmux_grid::{GRID_DEFAULT_CELL, GridCell, grid_cells_look_equal};
use tmux_log::{fatal, fatalx};
use tmux_regsub::Regex;
use tmux_style::StyleRange;
use tmux_types::Colour;

use crate::window::mode::{ScreenMut, ScreenRef};
use crate::server::state::{any_client, each_client, each_client_mut, find_client, live_window_ids, live_window_insert, live_window_remove, pane_exists, pane_insert, pane_remove, server_state, window_exists, window_is_alive, with_client, with_client_mut, with_client_opt, with_pane, with_pane_mut, with_window, with_window_mut, with_window_opt};
use crate::alerts::alerts_queue;
use crate::arguments::{Args, args_has};
use crate::cmd::find::CmdFindState;
use crate::cmd::queue::{CmdqItem, ItemId, cmdq_continue, cmdq_client_id};
use crate::colour::{
    colour_palette_from_option, colour_palette_get, colour_palette_init,
};
use crate::compat::strtonum_;
use crate::control::control_write_output;
use crate::events::{events_fire_pane, events_fire_window};
use crate::file::{FileCb, FileEvent, FileKey, file_cancel, file_read};
use crate::global::with_links;
use crate::input::keys::input_key_pane;
use crate::input::parser::InputParser;
use crate::input::{input_free_pane, input_init_pane, input_parse_buffer, input_parse_pane};
use crate::keys::codes::{KEYC_IS_MOUSE, KEYC_MASK_FLAGS, KEYC_MASK_KEY, KeyCode, Keyc};
use crate::keys::mouse::MouseEvent;
use crate::layout::{Layout, PANE_MINIMUM, layout_apply};
use crate::libc::{
    FIONREAD, FNM_CASEFOLD, REG_EXTENDED, REG_ICASE, TIOCSWINSZ, TTY_NAME_MAX, close, fnmatch,
    host_name, ioctl, isspace, pid_t, time_t,
    winsize,
};
use crate::links::{Winlink, WinlinkFlags, WinlinkId};
use crate::menu::{MenuData, menu_destroy, menu_resize};
use crate::options::{
    Options, option_id, options_create, options_free, options_get_number_as, options_get_number_id,
};
use crate::overlay::ClientOverlay;
use crate::pane::pipe::pane_pipe_write_fire;
use crate::pane::prompt;
use crate::pane::terminal::{PaneTerminal, SyncDirty};
use crate::screen::redraw::redraw_invalidate_scene;
use crate::screen::write::screen_write_stop_sync;
use crate::screen::{ModeFlag, Screen};
use crate::server::client::{CLIENT_UNATTACHEDFLAGS, ClientFlag, ClientId, client_session, server_client_remove_pane};
use crate::server::fns::{
    server_destroy_pane, server_kill_pane, server_redraw_window, server_redraw_window_borders,
    server_status_window,
};
use crate::server::{MARKED_PANE, server_clear_marked};
use crate::session::{SessionId, session_curw_id, session_has, session_is_attached};
use crate::spawn::{SPAWN_BEFORE, SPAWN_FLOATING, SPAWN_FULLSIZE, SpawnFlags};
use crate::style::style_apply;
use crate::timestamp::Timestamp;
use crate::tmux::{GLOBAL_OPTIONS, GLOBAL_W_OPTIONS, setblocking};
use crate::tty::{tty_default_colours, tty_update_window_offset};
#[cfg(feature = "utempter")]
use crate::utempter::utempter_remove_record;
use crate::window::border::{
    PANE_STATUS_BOTTOM_FLOATING, PANE_STATUS_TOP_FLOATING, PaneLines, PaneStatus,
    window_set_fill_cells,
};
use crate::window::mode::{
    ModeId, window_mode_kill_after, window_mode_start, window_pane_mode_resize,
    window_pane_mode_run,
};
use crate::window::state::{Direction, PaneSpot, WindowEvent, WindowState};
use crate::{clean_name, colour, libc};

pub mod border;
pub mod mode;
pub mod names;
pub mod ops;
pub mod resize;
pub mod size;
pub mod state;
pub mod visible;

pub use self::mode::{WindowMode, WindowModeEntry, WindowModeFlags};

/// Offsets into pane buffer.

#[derive(Copy, Clone)]
pub struct WindowPaneOffset {
    pub used: usize,
}

/// Queued pane resize.
#[derive(Copy, Clone)]
pub struct WindowPaneResize {
    pub sx: u32,
    pub sy: u32,
    pub osx: u32,
    pub osy: u32,
}
pub type WindowPaneResizes = Vec<WindowPaneResize>;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    pub struct WindowPaneFlags : i32 {
        const PANE_REDRAW = 0x1;
        const PANE_DROP = 0x2;
        const PANE_FOCUSED = 0x4;
        /// The pane its window is zoomed on (`pane_zoomed_flag`).
        const PANE_ZOOMED = 0x10;
        /// The pane's status line changed and has to be drawn.
        const PANE_NEWSTATUS = 0x20;
        const PANE_INPUTOFF = 0x40;
        const PANE_CHANGED = 0x80;
        const PANE_EXITED = 0x100;
        const PANE_STATUSREADY = 0x200;
        const PANE_STATUSDRAWN = 0x400;
        const PANE_EMPTY = 0x800;
        const PANE_STYLECHANGED = 0x1000;
        const PANE_UNSEENCHANGES = 0x2000;
        /// The colours behind the pane may have changed, so a program
        /// that asked for theme updates (mode 2031) may need one.
        const PANE_THEMECHANGED = 0x80000;
        /// A command runs in the pane's shell: OSC 133 C came and D has
        /// not yet.
        const PANE_CMDRUNNING = 0x100000;
        /// pane-activity fired since the last redraw loop.
        const PANE_ACTIVITY = 0x40000;
        /// The pane floats over a zoom of its window (new-pane -A).
        const PANE_FLOATOVERZOOM = 0x200000;
        /// A modal pane a click outside closes (new-pane -O -C).
        const PANE_CLOSEONCLICK = 0x4000;
        /// The pane gets every key, the key tables are not looked at
        /// (new-pane -O -K).
        const PANE_CAPTUREALLKEYS = 0x8000;
        /// A modal pane Escape or C-c closes (new-pane -O -D).
        const PANE_CLOSEONCANCEL = 0x400000;
    }
}

/// Child window structure.
pub struct WindowPane {
    pub id: u32,
    pub active_point: u32,

    pub window: Option<WindowId>,
    pub options: *mut Options,

    pub sx: u32,
    pub sy: u32,

    pub xoff: i32,
    pub yoff: i32,

    pub flags: WindowPaneFlags,

    /// The command the pane runs, empty for the default shell.
    pub argv: Vec<CString>,
    pub shell: Option<PathBuf>,
    pub cwd: Option<PathBuf>,

    pub pid: pid_t,
    pub tty: [u8; TTY_NAME_MAX],
    pub status: i32,
    pub dead_time: Timestamp,

    pub fd: i32,
    /// Buffered data read from the PTY fd.
    pub event_input: Evbuffer,
    /// Buffered data to write to the PTY fd.
    pub event_output: Evbuffer,
    /// Calloop read registration for the PTY fd.
    pub event_read: Option<IoHandle>,
    /// Calloop write registration for the PTY fd.
    pub event_write: Option<IoHandle>,

    pub offset: WindowPaneOffset,
    pub base_offset: usize,

    pub resize_queue: WindowPaneResizes,
    pub resize_timer: Option<TimerHandle>,
    /// Ends synchronized output (`MODE_SYNC`) a second after the
    /// program turned it on.
    pub sync_timer: Option<TimerHandle>,
    /// The theme the pane's program was last told (mode 2031, DSR 996).
    pub last_theme: colour::ClientTheme,
    /// When the shell last showed a prompt (OSC 133 A), 0 before.
    pub last_prompt_time: time_t,
    /// When the last command started (OSC 133 C) and ended (D), 0 when
    /// it has not.
    pub cmd_start_time: time_t,
    pub cmd_end_time: time_t,
    /// The exit status of the last command (OSC 133 D), -1 when none
    /// is known.
    pub cmd_status: i32,
    /// Gives up on a string (OSC, DCS, APC) the program has not ended
    /// after five seconds, and resets the parser.
    pub input_timer: Option<TimerHandle>,
    /// Runs ten times a second while the parser has requests to an
    /// outside terminal, and gives up those that are too old.
    pub request_timer: Option<TimerHandle>,

    /// Counts the reads of the pane's output that reached the parser
    /// (`pane_output_generation`).
    pub output_generation: u64,
    /// When the pane's program last wrote, 0 before it has
    /// (`pane_last_output_time`).
    pub last_output_time: time_t,

    pub cached_gc: GridCell,
    pub cached_active_gc: GridCell,
    /// The `dim=` of window-style and window-active-style, cached with
    /// their cells.
    pub cached_dim: u32,
    pub cached_active_dim: u32,

    pub pipe_fd: i32,
    /// The process pipe-pane started, valid while `pipe_fd` is not -1
    /// (`pane_pipe_pid`).
    pub pipe_pid: pid_t,
    /// Buffered data to write to the pipe fd (pane output → pipe process).
    pub pipe_output: Evbuffer,
    /// Buffered data read from the pipe fd (pipe process → pane input).
    pub pipe_input: Evbuffer,
    /// Calloop read registration for the pipe fd.
    pub pipe_read: Option<IoHandle>,
    /// Calloop write registration for the pipe fd.
    pub pipe_write: Option<IoHandle>,
    pub pipe_offset: WindowPaneOffset,

    /// What the pane's program changes: its screen and palette
    /// (`pane/terminal.rs`).
    pub term: PaneTerminal,

    pub status_screen: Screen,
    pub status_size: usize,
    /// The ranges of the pane's status line, from the start of its
    /// format (two cells in). The mouse finds control ranges with them.
    pub status_ranges: Vec<StyleRange>,

    /// The pane's modes, the one it shows first.
    pub modes: Vec<WindowModeEntry>,

    pub searchstr: Option<String>,
    pub searchregex: i32,

    pub border_gc_set: i32,
    /// The border style of the pane while it is the active one, kept
    /// for one redraw (`active_border_gc_set` says whether it is set).
    pub active_border_gc: GridCell,
    pub active_border_gc_set: i32,
    pub border_gc: GridCell,

    pub control_bg: i32,
    pub control_fg: i32,

    /// The pane's prompt (command-prompt -P), drawn over its last line.
    pub prompt: Option<Rc<RefCell<prompt::PanePrompt>>>,
    /// The column of the pane prompt's cursor, set when it is drawn.
    pub prompt_cx: u32,
    /// The editor running in the pane (3.8's `wp->editor`).
    pub editor: Option<Box<crate::spawn::EditorState>>,
    /// The item that split-window -W blocked until the pane's command
    /// exits, and its client (3.8's `wp->wait_item`).
    pub wait_item: Option<(ItemId, Option<ClientId>)>,
}

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    pub struct WindowFlag: i32 {
        const BELL = 0x1;
        const ACTIVITY = 0x2;
        const SILENCE = 0x4;
    }
}
pub const WINDOW_ALERTFLAGS: WindowFlag = WindowFlag::BELL
    .union(WindowFlag::ACTIVITY)
    .union(WindowFlag::SILENCE);

/// Window structure.
pub struct Window {
    pub id: u32,
    /// The client that used the window last, for window-size latest.
    pub latest: Option<ClientId>,

    pub name: Option<String>,
    pub name_event: Option<TimerHandle>,
    pub name_time: Timestamp,

    pub alerts_timer: Option<TimerHandle>,
    pub offset_timer: Option<TimerHandle>,

    pub activity_time: Timestamp,
    pub creation_time: Timestamp,

    /// What decides: sizes, panes, active pane, layout, zoom
    /// (`src/window/state.rs`).
    pub state: WindowState,

    /// Raised when the layout changes in a way a client's redraw scene
    /// depends on. A scene built for another number is out of date.
    pub redraw_scene_generation: Cell<u64>,
    /// The window's open menu (3.8): every client that shows the window
    /// sees it.
    pub menu: Option<Rc<RefCell<MenuData>>>,
    /// Where the last menu was placed, for display-menu -x L and -y L.
    pub menu_last_px: u32,
    pub menu_last_py: u32,
    /// The cell that fills unused space inside the window, from
    /// fill-character.
    pub inside_cell: GridCell,
    /// The cell that fills what a client shows outside the window.
    pub outside_cell: GridCell,
    pub flags: WindowFlag,

    pub alerts_queued: i32,

    pub options: *mut Options,

    pub references: u32,
}

/// Stable identifier for a window allocation.
///
/// Monotonically increasing via `Server::next_window_id`, never reused.
/// Used as the key into `Server::windows` for ID-based ownership.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WindowId(pub u32);

/// Stable identifier for a `window_pane` allocation.
///
/// Monotonically increasing via `Server::next_pane_id`, never reused.
/// Used as the key into `Server::panes` for ID-based ownership.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PaneId(pub u32);

pub const WINDOW_MINIMUM: u32 = PANE_MINIMUM;
pub const WINDOW_MAXIMUM: u32 = 10_000;

/// Default pixel cell sizes.
pub const DEFAULT_XPIXEL: u32 = 16;
pub const DEFAULT_YPIXEL: u32 = 32;

/// The window a pane is in.
///
/// # Panics
/// If the pane is in no window, which only a pane on its way between
/// two windows is.
#[track_caller]
pub fn pane_window_id(wp: PaneId) -> WindowId {
    pane_window(wp).expect("pane is in no window")
}

/// The window pane `wp` is in, none for a pane that is gone or on its
/// way between two windows.
pub fn pane_window(wp: PaneId) -> Option<WindowId> {
    with_pane(wp, |wp| wp.window).flatten()
}

/// A handle on the own screen of pane `wp`, none for a pane that is
/// gone. The screen has a cell of its own, so a writer can hold it
/// while the pane is looked up.
pub fn pane_screen(wp: PaneId) -> Option<Rc<RefCell<Screen>>> {
    with_pane(wp, |wp| Rc::clone(&wp.term.base))
}

/// The options of pane `wp`, null for a pane that is gone.
pub fn pane_options(wp: PaneId) -> *mut Options {
    with_pane(wp, |wp| wp.options).unwrap_or(null_mut())
}

/// The file descriptor of pane `wp`'s terminal, -1 when it has none or
/// the pane is gone.
pub fn pane_fd(wp: PaneId) -> i32 {
    with_pane(wp, |wp| wp.fd).unwrap_or(-1)
}

/// The flags of pane `wp`, none for a pane that is gone.
pub fn pane_flags(wp: PaneId) -> WindowPaneFlags {
    with_pane(wp, |wp| wp.flags).unwrap_or(WindowPaneFlags::empty())
}

/// Whether pane `wp` has any of `flags`.
pub fn pane_has_flags(wp: PaneId, flags: WindowPaneFlags) -> bool {
    pane_flags(wp).intersects(flags)
}

/// Sets `flags` on pane `wp`.
pub fn pane_set_flags(wp: PaneId, flags: WindowPaneFlags) {
    with_pane_mut(wp, |wp| wp.flags |= flags);
}

/// Clears `flags` on pane `wp`.
pub fn pane_clear_flags(wp: PaneId, flags: WindowPaneFlags) {
    with_pane_mut(wp, |wp| wp.flags &= !flags);
}

/// Reads the pane-colours option into the palette of pane `wp` again.
pub fn pane_reload_palette(wp: PaneId) {
    with_pane_mut(wp, |wp| {
        // SAFETY: a pane's options are allocated with it.
        unsafe { colour_palette_from_option(Some(Rc::make_mut(&mut wp.term.palette)), wp.options) };
    });
}

/// Whether pane `wp` of `w` has a border around it; a pane that is gone
/// has none.
pub fn pane_has_border(w: &Window, wp: PaneId) -> bool {
    with_pane(wp, |wp| window_pane_has_border(w, wp)) == Some(true)
}

/// Sets the title of the screen of pane `wp`. Whether it changed.
pub fn pane_set_title(wp: PaneId, title: &[u8]) -> bool {
    pane_screen(wp).is_some_and(|base| base.borrow_mut().set_title(title, false))
}

/// The size of pane `wp`, none for a pane that is gone.
pub fn pane_size(wp: PaneId) -> Option<(u32, u32)> {
    with_pane(wp, |wp| (wp.sx, wp.sy))
}

/// Where pane `wp` is in its window and its size: `(xoff, yoff, sx,
/// sy)`, none for a pane that is gone.
pub fn pane_geometry(wp: PaneId) -> Option<(i32, i32, u32, u32)> {
    with_pane(wp, |wp| (wp.xoff, wp.yoff, wp.sx, wp.sy))
}

/// The window of a winlink.
#[track_caller]
pub fn winlink_window_id(wl: impl WinlinkRef) -> WindowId {
    wl.winlink().window
}

/// A window's options, the global window options for a window that is
/// gone.
pub fn window_options(w: WindowId) -> *mut Options {
    // SAFETY: the global options are set up before any window is made.
    with_window(w, |w| w.options).unwrap_or(unsafe { GLOBAL_W_OPTIONS })
}

/// A window's name, empty for a window that is gone.
pub fn window_name(w: WindowId) -> String {
    with_window(w, |w| w.name.clone()).flatten().unwrap_or_default()
}

/// A window's winlinks, in the order they were linked.
pub fn window_winlinks(w: WindowId) -> Vec<Winlink> {
    with_links(|l| l.window_links(w))
}

/// Whether pane `pane` floats in window `w`, false for a window that is
/// gone.
pub fn window_pane_floats(w: WindowId, pane: PaneId) -> bool {
    with_window(w, |w| window_pane_is_floating(w, pane)).unwrap_or(false)
}

/// Where the pane status lines of window `w` are, off for a window that
/// is gone.
pub fn window_pane_status_of(w: WindowId) -> PaneStatus {
    with_window(w, window_get_pane_status).unwrap_or(PaneStatus::Off)
}

/// The lines the pane borders of window `w` are drawn with.
pub fn window_pane_lines_of(w: WindowId) -> PaneLines {
    with_window(w, window_get_pane_lines).unwrap_or_default()
}

/// The modal pane of window `w`, if it has one.
pub fn window_modal(w: WindowId) -> Option<PaneId> {
    with_window(w, |w| w.state.modal).flatten()
}

/// Whether window `w` is zoomed.
pub fn window_zoomed(w: WindowId) -> bool {
    with_window(w, |w| w.state.zoomed).unwrap_or(false)
}

/// A window's active pane, none for a window without one or one that is
/// gone.
pub fn window_active(w: WindowId) -> Option<PaneId> {
    with_window(w, |w| w.state.active).flatten()
}

/// Whether a window is linked more than once, in any sessions or groups
/// (#{`window_linked`}).
pub fn window_linked_anywhere(w: WindowId) -> bool {
    with_links(|l| l.is_linked_anywhere(w))
}

/// The number of sessions a window is in, counting a group once
/// (#{`window_linked_sessions`}).
pub fn window_linked_sessions(w: WindowId) -> u32 {
    with_links(|l| l.linked_sessions(w))
}

/// The winlink with this ID, which must exist (where C would follow its
/// pointer).
///
/// # Panics
/// If the ID is None or its winlink is gone.
#[track_caller]
pub fn winlink_of(id: Option<WinlinkId>) -> Winlink {
    winlink_get(id.expect("no winlink")).expect("winlink is gone")
}

/// The winlink with this ID, if it still exists.
pub fn winlink_get(id: WinlinkId) -> Option<Winlink> {
    with_links(|l| l.get(id))
}

/// The first winlink of a window in a session, by index.
pub fn winlink_find_by_window(s: SessionId, w: WindowId) -> Option<Winlink> {
    with_links(|l| l.find_by_window(s, w))
}

/// The winlink at an index in a session.
pub fn winlink_find_by_index(s: SessionId, idx: i32) -> Option<Winlink> {
    if idx < 0 {
        fatalx("bad index");
    }
    with_links(|l| l.find_by_index(s, idx))
}

/// The first winlink of the window with this ID in a session.
pub fn winlink_find_by_window_id(s: SessionId, id: u32) -> Option<Winlink> {
    winlink_find_by_window(s, WindowId(id))
}

/// The number of winlinks in a session.
pub fn winlink_count(s: SessionId) -> u32 {
    with_links(|l| l.count(s))
}

/// Something that names a winlink: a copy, or an ID of one that must
/// exist (as C follows its pointer).
pub trait WinlinkRef {
    /// The winlink.
    ///
    /// # Panics
    /// For an ID whose winlink is gone.
    fn winlink(self) -> Winlink;
}

impl WinlinkRef for Winlink {
    fn winlink(self) -> Winlink {
        self
    }
}

impl WinlinkRef for WinlinkId {
    #[track_caller]
    fn winlink(self) -> Winlink {
        winlink_of(Some(self))
    }
}

impl WinlinkRef for Option<WinlinkId> {
    #[track_caller]
    fn winlink(self) -> Winlink {
        winlink_of(self)
    }
}

/// Sets the window a pane is in, none for a pane on its way between two.
#[inline]
pub fn window_pane_set_window(wp: PaneId, w: Option<WindowId>) {
    with_pane_mut(wp, |wp| wp.window = w);
}

/// Where pane `wp`'s status line is (`window_pane_get_pane_status`):
/// none for a zoomed pane whose mode hides it (panes-mode,
/// `HIDE_PANE_STATUS`), its window's for a tiled pane, and for a
/// floating pane see [`floating_pane_status`].
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn window_pane_get_pane_status(wp: PaneId) -> PaneStatus {
    unsafe {
        let hidden = with_pane(wp, |wp| {
            wp.flags.intersects(WindowPaneFlags::PANE_ZOOMED)
                && wp.mode().is_some_and(|wme| wme.mode.flags.intersects(WindowModeFlags::HIDE_PANE_STATUS))
        });
        if hidden != Some(false) {
            return PaneStatus::Off;
        }
        with_window(pane_window_id(wp), |w| {
            if !window_pane_is_floating(w, wp) {
                return window_get_pane_status(w);
            }
            let status = options_get_number_as::<i64>(&*pane_options(wp), "pane-border-status");
            let lines = with_pane(wp, |wp| window_pane_get_pane_lines(w, wp)).unwrap_or(PaneLines::None);
            floating_pane_status(lines, status)
        })
        .unwrap_or(PaneStatus::Off)
    }
}

/// Where a floating pane's status line is, from its pane-border-lines
/// and pane-border-status (the floating part of
/// `window_pane_get_pane_status`): none without a border, otherwise its
/// pane-border-status, with top-floating and bottom-floating as top and
/// bottom.
pub fn floating_pane_status(lines: PaneLines, status: i64) -> PaneStatus {
    if lines == PaneLines::None {
        return PaneStatus::Off;
    }
    match status {
        PANE_STATUS_TOP_FLOATING => PaneStatus::Top,
        PANE_STATUS_BOTTOM_FLOATING => PaneStatus::Bottom,
        n => i32::try_from(n)
            .ok()
            .and_then(|n| PaneStatus::try_from(n).ok())
            .unwrap_or(PaneStatus::Off),
    }
}

/// Whether pane `pane` of window `w` is a floating pane
/// (`window_pane_is_floating`).
pub fn window_pane_is_floating(w: &Window, pane: PaneId) -> bool {
    let layout = &w.state.layout;
    layout.pane_cell(pane).and_then(|id| layout.cell(id)).is_some_and(|lc| lc.floating)
}

/// The lines pane `wp` of window `w` has its border drawn with:
/// pane-border-lines of the window, or of a floating pane its own
/// (`window_pane_get_pane_lines`).
pub fn window_pane_get_pane_lines(w: &Window, wp: &WindowPane) -> PaneLines {
    let oo = if window_pane_is_floating(w, PaneId(wp.id)) { wp.options } else { w.options };
    // SAFETY: a window's and a pane's options are allocated with them.
    let lines: i32 = unsafe { options_get_number_as(&*oo, "pane-border-lines") };
    PaneLines::try_from(lines).unwrap_or_default()
}

/// The lines window `w` draws its panes' borders with: its
/// pane-border-lines (`window_get_pane_lines`). A new floating pane has
/// a border unless they are none.
pub fn window_get_pane_lines(w: &Window) -> PaneLines {
    // SAFETY: a window's options are allocated with it.
    let lines: i32 = unsafe { options_get_number_as(&*w.options, "pane-border-lines") };
    PaneLines::try_from(lines).unwrap_or_default()
}

/// Whether pane `wp` of `w` has a border of one cell around it (its
/// pane-border-lines are not none). This matters to floating panes: a
/// tiled pane with none has its border drawn as spaces.
pub fn window_pane_has_border(w: &Window, wp: &WindowPane) -> bool {
    window_pane_get_pane_lines(w, wp) != PaneLines::None
}

/// Where window `w`'s pane status lines are (`window_get_pane_status`):
/// its pane-border-status, with top-floating and bottom-floating as off
/// (they are for floating panes only).
pub fn window_get_pane_status(w: &Window) -> PaneStatus {
    // SAFETY: a window's options are allocated with it.
    let status: i32 = unsafe { options_get_number_as(&*w.options, "pane-border-status") };
    PaneStatus::try_from(status).unwrap_or(PaneStatus::Off)
}

/// The index `winlink_add` would use for `idx` in a session (a negative one
/// asks for the first free one from -idx - 1 on), None if it is taken.
pub fn winlink_free_index(s: SessionId, idx: i32) -> Option<i32> {
    with_links(|l| l.free_index(s, idx))
}

/// Links a window into a session (`winlink_add` and `winlink_set_window`),
/// taking a window reference. None if the index is taken. The caller fires
/// window-linked.
pub fn winlink_add(s: SessionId, idx: i32, w: WindowId) -> Option<Winlink> {
    let wl = with_links(|l| l.add(s, idx, w))?;
    window_add_ref(w, "winlink_set_window");
    Some(wl)
}

/// Removes a winlink and drops its window reference (`winlink_remove`).
/// The caller fires window-unlinked first if it should.
pub unsafe fn winlink_remove(wl: WinlinkId) {
    unsafe {
        let Some(wl) = with_links(|l| l.remove(wl)) else {
            return;
        };
        if window_exists(wl.window) {
            window_remove_ref(wl.window, "winlink_remove");
        }
    }
}

/// n winlinks on, wrapping round.
pub fn winlink_next_by_number(wl: WinlinkId, n: i32) -> Option<Winlink> {
    with_links(|l| l.next_by_number(wl, n.max(0) as u32))
}

/// n winlinks back, wrapping round.
pub fn winlink_previous_by_number(wl: WinlinkId, n: i32) -> Option<Winlink> {
    with_links(|l| l.previous_by_number(wl, n.max(0) as u32))
}

/// Swaps the windows of two winlinks (swap-window).
pub fn winlink_swap_windows(a: WinlinkId, b: WinlinkId) {
    with_links(|l| l.swap_windows(a, b));
}

/// Sets flags on a winlink.
pub fn winlink_add_flags(wl: WinlinkId, flags: WinlinkFlags) {
    with_links(|l| l.add_flags(wl, flags));
}

/// Clears flags on a winlink.
pub fn winlink_remove_flags(wl: WinlinkId, flags: WinlinkFlags) {
    with_links(|l| l.clear_flags(wl, flags));
}

/// The window that has not been destroyed with the id in `s` (`@1`).
pub fn window_find_by_id_str(s: &str) -> Option<WindowId> {
    let id = strtonum_(s.strip_prefix('@')?, 0, u32::MAX).ok()?;
    window_find_by_id(id)
}

/// The window with the id `id` that has not been destroyed.
pub fn window_find_by_id(id: u32) -> Option<WindowId> {
    Some(WindowId(id)).filter(|&id| window_is_alive(id))
}

pub unsafe fn window_update_activity(w: WindowId) {
    unsafe {
        with_window_mut(w, |w| w.activity_time = Timestamp::now());
        alerts_queue(w, WindowFlag::ACTIVITY);
    }
}

/// The ids of the panes of window `w` in order, none for a window that
/// is gone.
pub fn window_pane_ids(w: WindowId) -> Vec<PaneId> {
    with_window(w, |w| w.state.panes.ids().to_vec()).unwrap_or_default()
}

/// The panes of window `w` in order. The ids are copied first, so the
/// caller may change the list while it walks it (C's
/// `TAILQ_FOREACH_SAFE`). A pane taken out of the window before the walk
/// reaches it is still yielded, so a caller that removes other panes
/// than the current one must check each pane again.
pub fn window_panes(w: WindowId) -> impl Iterator<Item = PaneId> {
    window_pane_ids(w).into_iter()
}

/// The size of window `w`, none for a window that is gone.
pub fn window_size(w: WindowId) -> Option<(u32, u32)> {
    with_window(w, |w| (w.state.sx, w.state.sy))
}

/// Create a new window.
///
/// The registry (`Server::windows`) owns the window.
pub unsafe fn window_create(sx: u32, sy: u32, mut xpixel: u32, mut ypixel: u32) -> WindowId {
    if xpixel == 0 {
        xpixel = DEFAULT_XPIXEL;
    }
    if ypixel == 0 {
        ypixel = DEFAULT_YPIXEL;
    }
    unsafe {
        let id = WindowId((*server_state()).new_window_id());
        let window = Window {
            id: id.0,
            latest: None,
            name: Some(String::new()),
            name_event: None,
            name_time: Timestamp::default(),
            alerts_timer: None,
            offset_timer: None,
            activity_time: Timestamp::default(),
            creation_time: Timestamp::default(),
            state: WindowState::new(sx, sy, xpixel, ypixel),
            redraw_scene_generation: Cell::new(0),
            menu: None,
            menu_last_px: 0,
            menu_last_py: 0,
            inside_cell: GridCell::ZERO,
            outside_cell: GridCell::ZERO,
            flags: WindowFlag::empty(),
            alerts_queued: 0,
            options: options_create(GLOBAL_W_OPTIONS),
            references: 0,
        };

        // The registry owns the window, and the index of the live ones
        // makes the lookups find it.
        (*server_state()).windows.insert(id, Rc::new(RefCell::new(window)));
        live_window_insert(id);

        window_set_fill_cells(id);
        with_window_mut(id, |w| w.creation_time = Timestamp::now());
        window_update_activity(id);

        log_debug!("window_create: @{} create {sx}x{sy} ({xpixel}x{ypixel})", id.0);
        id
    }
}

/// Free a window after its reference count drains.
///
/// Cleans up its panes, layout, options and timers, then takes it out
/// of `Server::windows`.
unsafe fn window_destroy(w: WindowId) {
    unsafe {
        log_debug!("window @{} destroyed", w.0);

        window_unzoom(w, 0);
        live_window_remove(w);

        with_window_mut(w, |w| {
            w.state.layout = Layout::new();
            w.state.old_layout = None;
        });

        menu_destroy(w);
        window_destroy_panes(w);

        // Dropping the timers takes them out of the event loop.
        let options = with_window_mut(w, |w| {
            w.name_event = None;
            w.alerts_timer = None;
            w.offset_timer = None;
            w.options
        });
        if let Some(options) = options {
            options_free(options);
        }

        // Take the window out of the registry, which frees it once no
        // handle on it is left.
        let _ = (*server_state()).windows.remove(&w);
    }
}

/// Whether an exited pane can be cleaned up: its process has exited and
/// everything it wrote has been read and piped. Output still waiting on
/// the pty must be read first, or the end of it is lost (upstream
/// 9e3653a6, which checks every pane, not only piped ones).
pub fn window_pane_destroy_ready(wp: &WindowPane) -> bool {
    let mut n = 0;
    // SAFETY: poll and ioctl only ask about the descriptor, and one that
    // is closed gives an error.
    unsafe {
        if wp.pipe_fd != -1 && !wp.pipe_output.is_empty() {
            return false;
        }
        // What the program wrote last may still be on its way through
        // the kernel to our end of the pty, and FIONREAD does not count
        // it then. A poll makes the kernel deliver it first (as a read
        // does), so ask that way before trusting the count. On macOS a
        // pty whose other end has closed stays readable for good (the
        // read gives EOF), so with POLLHUP only the count says whether
        // data is left.
        let mut pfd = libc::pollfd {
            fd: wp.fd,
            events: libc::POLLIN,
            revents: 0,
        };
        if libc::poll(&raw mut pfd, 1, 0) > 0
            && (pfd.revents & libc::POLLIN) != 0
            && (pfd.revents & libc::POLLHUP) == 0
        {
            return false;
        }
        if ioctl(wp.fd, FIONREAD, &raw mut n) != -1 && n > 0 {
            return false;
        }

        if !wp.flags.intersects(WindowPaneFlags::PANE_EXITED) {
            return false;
        }
    }
    // A pane that a command item waits on, and an editor's pane, wait
    // for the exit status: it is the client's exit status, and says
    // whether the edit is kept.
    (wp.wait_item.is_none() && wp.editor.is_none()) || wp.flags.intersects(WindowPaneFlags::PANE_STATUSREADY)
}

pub fn window_add_ref(w: WindowId, from: &str) {
    let now = with_window_mut(w, |w| {
        w.references += 1;
        w.references
    });
    log_debug!("window_add_ref: @{} {from}, now {}", w.0, now.unwrap_or(0));
}

pub unsafe fn window_remove_ref(w: WindowId, from: &str) {
    unsafe {
        let Some(references) = with_window(w, |w| w.references) else {
            return;
        };
        if references == 1 {
            events_fire_window("window-closed", w);
        }
        let now = with_window_mut(w, |w| {
            w.references -= 1;
            w.references
        });
        log_debug!("window_remove_ref: @{} {from}, now {}", w.0, now.unwrap_or(0));

        if now == Some(0) {
            window_destroy(w);
        }
    }
}

/// Fires window-pane-changed, with the new and old active pane.
///
/// # Safety
/// `w` and `wp` must be valid, `lastwp` null or a valid pane.
unsafe fn window_fire_pane_changed(w: WindowId, wp: PaneId, lastwp: Option<PaneId>) {
    unsafe {
        let mut payload = crate::events::payload_for_pane(wp);
        payload.set("window", crate::events::payload_window(w));
        payload.set("new_pane", crate::events::payload_pane(wp));
        if let Some(lastwp) = lastwp {
            payload.set("old_pane", crate::events::payload_pane(lastwp));
        }
        crate::events::events_fire("window-pane-changed", payload, null_mut());
    }
}

/// Fires pane-moved for a pane that moved to another window, with the old
/// and new window and their indexes (-1 when not known).
///
/// # Safety
/// `wp`, `old_w` and `new_w` must be valid.
pub unsafe fn window_fire_pane_moved(
    wp: PaneId,
    old_w: WindowId,
    old_idx: i32,
    new_w: WindowId,
    new_idx: i32,
) {
    unsafe {
        let mut payload = crate::events::payload_for_pane(wp);
        payload.set("window", crate::events::payload_window(new_w));
        payload.set("old_window", crate::events::payload_window(old_w));
        payload.set("new_window", crate::events::payload_window(new_w));
        if old_idx != -1 {
            payload.set_int("old_window_index", old_idx);
        }
        if new_idx != -1 {
            payload.set_int("window_index", new_idx);
            payload.set_int("new_window_index", new_idx);
        }
        crate::events::events_fire("pane-moved", payload, null_mut());
    }
}

/// Names a window and fires window-renamed. The name is cleaned as
/// names are (`clean_name`), and one that is not printable UTF-8 is not
/// taken. `untrusted` is for a name that comes from a program in a
/// pane.
pub unsafe fn window_set_name(w: WindowId, new_name: &[u8], untrusted: bool) {
    unsafe {
        let Some(name) = clean_name::clean_name(new_name, untrusted) else {
            return;
        };
        let Some(last) = with_window_mut(w, |w| w.name.replace(name.clone())) else {
            return;
        };
        let mut payload = crate::events::payload_for_window(w);
        payload.set_string("old_name", last.unwrap_or_default());
        payload.set_string("new_name", name);
        crate::events::events_fire("window-renamed", payload, null_mut());
    }
}

pub fn window_resize(w: WindowId, sx: u32, sy: u32, mut xpixel: i32, mut ypixel: i32) {
    if xpixel == 0 {
        xpixel = DEFAULT_XPIXEL as i32;
    }
    if ypixel == 0 {
        ypixel = DEFAULT_YPIXEL as i32;
    }

    log_debug!("window_resize: @{} resize {sx}x{sy} ({xpixel}x{ypixel})", w.0);

    let menu = with_window_mut(w, |w| {
        w.state.resize(sx, sy, u32::try_from(xpixel).ok(), u32::try_from(ypixel).ok());
        let menu = w.menu.is_some();
        if menu {
            menu_resize(w);
        }
        redraw_invalidate_scene(w);
        menu
    });
    if menu == Some(true) {
        server_redraw_window(w);
    }
}

pub unsafe fn window_pane_send_resize(wp: PaneId, sx: u32, sy: u32) {
    unsafe {
        if pane_fd(wp) == -1 {
            return;
        }
        let (xpixel, ypixel) =
            pane_window(wp).and_then(|w| with_window(w, |w| (w.state.xpixel, w.state.ypixel))).expect("pane is in no window");

        log_debug!(
            "{}: %%{} resize to {},{}",
            "window_pane_send_resize",
            wp.0,
            sx,
            sy,
        );

        let (ws_col, ws_row) = (sx as u16, sy as u16);
        // C multiplies in unsigned int and keeps the low 16 bits.
        let ws = winsize {
            ws_col,
            ws_row,
            ws_xpixel: xpixel.wrapping_mul(u32::from(ws_col)) as u16,
            ws_ypixel: ypixel.wrapping_mul(u32::from(ws_row)) as u16,
        };

        // TODO sun ifdef

        if ioctl(pane_fd(wp), TIOCSWINSZ, &ws) == -1 {
            fatal("ioctl failed");
        }
    }
}

/// Whether `wp` is one of the panes of `w` (false for None).
pub fn window_has_pane(w: &Window, wp: Option<PaneId>) -> bool {
    wp.is_some_and(|id| w.state.panes.contains(id))
}

pub unsafe fn window_update_focus(w: WindowId) {
    unsafe {
        log_debug!("{}: @{}", "window_update_focus", w.0);
        if let Some(wp) = window_active(w) {
            window_pane_update_focus(wp);
        }
    }
}

/// Queues a focus report for the program in pane `wp` if it asked for
/// them. Returns whether it did.
fn pane_focus_report(wp: PaneId, report: &[u8]) -> bool {
    with_pane_mut(wp, |wp| {
        let on = wp.term.base.borrow().mode.intersects(ModeFlag::MODE_FOCUSON);
        if on {
            wp.event_output.add(report);
        }
        on
    }) == Some(true)
}

pub unsafe fn window_pane_update_focus(wp: PaneId) {
    unsafe {
        if !pane_has_flags(wp, WindowPaneFlags::PANE_EXITED) && pane_exists(wp) {
            let w = pane_window(wp);
            let (active, menu) = with_window_opt(w, |w| w.map_or((None, false), |w| (w.state.active, w.menu.is_some())));
            let focused = active == Some(wp)
                && !menu
                && any_client(|c| {
                    client_session(c).is_some()
                        && session_is_attached(client_session(c))
                        && c.flags.intersects(ClientFlag::FOCUSED)
                        && session_curw_id(client_session(c)).and_then(winlink_get).map(|wl| wl.window) == w
                        // A popup takes the focus (3.8). display-panes
                        // is a mode there, not an overlay, and does not.
                        && !matches!(c.overlay, Some(ClientOverlay::Popup(_)))
                });
            if !focused && pane_has_flags(wp, WindowPaneFlags::PANE_FOCUSED) {
                log_debug!("{}: %%{} focus out", "window_pane_update_focus", wp.0);
                if pane_focus_report(wp, b"\x1b[O") {
                    window_pane_arm_write(wp);
                }
                events_fire_pane("pane-focus-out", wp);
                pane_clear_flags(wp, WindowPaneFlags::PANE_FOCUSED);
            } else if focused && !pane_has_flags(wp, WindowPaneFlags::PANE_FOCUSED) {
                log_debug!("{}: %%{} focus in", "window_pane_update_focus", wp.0);
                if pane_focus_report(wp, b"\x1b[I") {
                    window_pane_arm_write(wp);
                }
                events_fire_pane("pane-focus-in", wp);
                pane_set_flags(wp, WindowPaneFlags::PANE_FOCUSED);
            } else {
                log_debug!(
                    "{}: %%{} focus unchanged",
                    "window_pane_update_focus",
                    wp.0,
                );
            }
        }
    }
}

/// Makes `wp` the active pane of `w` (`WindowState::set_active`, then
/// what it sets off). Returns 1 when the active pane changed.
pub unsafe fn window_set_active_pane(w: WindowId, wp: PaneId, notify: i32) -> i32 {
    unsafe {
        log_debug!("{}: pane %%{}", "window_set_active_pane", wp.0);
        let events = with_window_mut(w, |w| w.state.set_active(wp, notify != 0)).unwrap_or_default();
        if events.is_empty() {
            return 0;
        }
        window_apply(w, events);
    }
    1
}

/// Carries out what a change of a window's state set off, in order
/// (as `links_apply` does for links).
pub unsafe fn window_apply(w: WindowId, events: Vec<WindowEvent>) {
    static NEXT_ACTIVE_POINT: AtomicU32 = AtomicU32::new(0);
    unsafe {
        for event in events {
            match event {
                WindowEvent::LeaveOtherStack(pane) => {
                    for other in live_window_ids() {
                        if other != w && with_window_mut(other, |o| o.state.panes.stack_remove(pane)) == Some(true) {
                            break;
                        }
                    }
                }
                WindowEvent::ActiveChanged { active, last, notify } => {
                    let (wp, lastwp) = (active, last);
                    let point = NEXT_ACTIVE_POINT.fetch_add(1, atomic::Ordering::Relaxed);
                    with_pane_mut(wp, |wp| {
                        wp.active_point = point;
                        wp.flags |= WindowPaneFlags::PANE_CHANGED;
                    });

                    if options_get_number_as::<i64>(&*GLOBAL_OPTIONS, "focus-events") != 0 {
                        if let Some(lastwp) = lastwp {
                            window_pane_update_focus(lastwp);
                        }
                        window_pane_update_focus(wp);
                    }

                    tty_update_window_offset(w);
                    // As 3.8: the whole window is drawn again, not only its borders.
                    server_redraw_window(w);

                    if notify {
                        window_fire_pane_changed(w, wp, lastwp);
                    }
                }
                WindowEvent::ActiveReplaced { active, lost } => {
                    pane_set_flags(active, WindowPaneFlags::PANE_CHANGED);
                    window_fire_pane_changed(w, active, Some(lost));
                    window_update_focus(w);
                }
                WindowEvent::Zoomed { pane, layout } => {
                    pane_set_flags(pane, WindowPaneFlags::PANE_ZOOMED);
                    layout_apply(w, layout);
                    events_fire_window("window-zoomed", w);
                    events_fire_window("window-layout-changed", w);
                    with_window(w, redraw_invalidate_scene);
                }
                WindowEvent::PanesMoved(pairs) => {
                    // Every place as it was before any pane moved.
                    let places: Vec<(i32, i32, u32, u32)> = pairs
                        .iter()
                        .map(|&(_, from)| pane_geometry(from).expect("pane of a window is gone"))
                        .collect();
                    for (&(pane, _), (xoff, yoff, sx, sy)) in pairs.iter().zip(places) {
                        with_pane_mut(pane, |wp| {
                            wp.xoff = xoff;
                            wp.yoff = yoff;
                        });
                        window_pane_resize(pane, sx, sy);
                    }
                }
                WindowEvent::Layout(layout) => layout_apply(w, layout),
                WindowEvent::Unzoomed { layout, notify } => {
                    for wp in window_pane_ids(w) {
                        pane_clear_flags(wp, WindowPaneFlags::PANE_ZOOMED);
                    }
                    layout_apply(w, layout);
                    if notify {
                        events_fire_window("window-unzoomed", w);
                        events_fire_window("window-layout-changed", w);
                    }
                    with_window(w, redraw_invalidate_scene);
                }
            }
        }
    }
}

fn window_pane_get_palette(wp: Option<&WindowPane>, c: i32) -> i32 {
    if let Some(wp) = wp {
        colour_palette_get(Some(&wp.term.palette), Colour::from_raw(c)).map_or(-1, Colour::raw)
    } else {
        -1
    }
}

pub fn window_redraw_active_switch(w: WindowId, mut wp: PaneId) {
    if with_window(w, |w| w.state.modal).flatten().is_some_and(|m| m != wp) {
        return;
    }
    if Some(wp) == window_active(w) {
        return;
    }

    loop {
        // If the active and inactive styles or palettes are different,
        // need to redraw the panes.
        let differ = with_pane(wp, |wp| {
            let (gc1, gc2) = (&wp.cached_gc, &wp.cached_active_gc);
            let palette = |c: Colour| window_pane_get_palette(Some(wp), c.raw());
            !grid_cells_look_equal(gc1, gc2)
                || wp.cached_dim != wp.cached_active_dim
                || palette(gc1.fg) != palette(gc2.fg)
                || palette(gc1.bg) != palette(gc2.bg)
        });
        if differ == Some(true) {
            pane_set_flags(wp, WindowPaneFlags::PANE_REDRAW);
        }
        if Some(wp) == window_active(w) {
            break;
        }
        // A floating pane comes to the top.
        let id = wp;
        let floating = with_window_mut(w, |w| {
            let floating = window_pane_is_floating(w, id);
            if floating {
                w.state.panes.z_push_front(id);
                redraw_invalidate_scene(w);
            }
            floating
        });
        if floating == Some(true) {
            pane_set_flags(wp, WindowPaneFlags::PANE_REDRAW);
        }
        let Some(active) = window_active(w) else {
            break;
        };
        wp = active;
    }
}

/// The pane at `x`, `y` of window `w` with its borders, floating panes
/// first (`window_get_active_at`). None when there is none.
pub fn window_get_active_at(w: &Window, x: u32, y: u32) -> Option<PaneId> {
    let geometry = window_geometry(w);
    let id = match w.state.modal {
        Some(modal) => geometry.modal_at(modal.0, x, y),
        None => geometry.active_at(x, y, window_get_pane_status(w)),
    };
    id.map(PaneId).filter(|&id| pane_exists(id))
}

pub unsafe fn window_find_string(w: &Window, s: &str) -> Option<PaneId> {
    unsafe {
        let mut top: u32 = 0;
        let mut bottom: u32 = w.state.sy - 1;

        let mut x = w.state.sx / 2;
        let mut y = w.state.sy / 2;

        let status: Result<PaneStatus, _> =
            options_get_number_as::<i32>(&*w.options, "pane-border-status").try_into();
        match status {
            Ok(PaneStatus::Top) => top += 1,
            Ok(PaneStatus::Bottom) => bottom -= 1,
            _ => (),
        }

        if s.eq_ignore_ascii_case("top") {
            y = top;
        } else if s.eq_ignore_ascii_case("bottom") {
            y = bottom;
        } else if s.eq_ignore_ascii_case("left") {
            x = 0;
        } else if s.eq_ignore_ascii_case("right") {
            x = w.state.sx - 1;
        } else if s.eq_ignore_ascii_case("top-left") {
            x = 0;
            y = top;
        } else if s.eq_ignore_ascii_case("top-right") {
            x = w.state.sx - 1;
            y = top;
        } else if s.eq_ignore_ascii_case("bottom-left") {
            x = 0;
            y = bottom;
        } else if s.eq_ignore_ascii_case("bottom-right") {
            x = w.state.sx - 1;
            y = bottom;
        } else {
            return None;
        }

        window_get_active_at(w, x, y)
    }
}

/// The panes of `w` that float over a zoom (`PANE_FLOATOVERZOOM`).
pub fn window_over_zoom_panes(w: WindowId) -> Vec<PaneId> {
    window_pane_ids(w)
        .into_iter()
        .filter(|&wp| pane_has_flags(wp, WindowPaneFlags::PANE_FLOATOVERZOOM))
        .collect()
}

/// Whether the active pane of `w` floats over its zoom
/// (`window_active_pane_is_over_zoom`).
pub fn window_active_pane_is_over_zoom(w: WindowId) -> bool {
    let over = window_over_zoom_panes(w);
    with_window(w, |w| w.state.active_is_over_zoom(&over)).unwrap_or(false)
}

/// Zooms `wp` (`WindowState::zoom`). Returns -1 when the window is
/// zoomed already or has one pane.
pub unsafe fn window_zoom(wp: PaneId) -> i32 {
    unsafe {
        let Some(w) = pane_window(wp) else { return -1 };
        let over = window_over_zoom_panes(w);
        match with_window_mut(w, |w| w.state.zoom(wp, &over)).flatten() {
            Some(events) => {
                window_apply(w, events);
                0
            }
            None => -1,
        }
    }
}

/// Unzooms `w` (`WindowState::unzoom`), firing the hooks when
/// `notify`. Returns -1 when it was not zoomed.
pub unsafe fn window_unzoom(w: WindowId, notify: i32) -> i32 {
    unsafe {
        match with_window_mut(w, |w| w.state.unzoom(notify != 0)).flatten() {
            Some(events) => {
                window_apply(w, events);
                0
            }
            None => -1,
        }
    }
}

/// Unzooms `w` for a command and remembers whether to zoom again
/// (`WindowState::push_zoom`). True when it was zoomed.
pub unsafe fn window_push_zoom(w: WindowId, always: bool, flag: bool) -> bool {
    unsafe {
        let events = with_window_mut(w, |w| {
            log_debug!("window_push_zoom: @{} {}", w.id, i32::from(flag && w.state.zoomed));
            w.state.push_zoom(always, flag)
        })
        .flatten();
        let unzoomed = events.is_some();
        window_apply(w, events.unwrap_or_default());
        unzoomed
    }
}

/// Zooms `w` again after [`window_push_zoom`] when it asked for that
/// (`WindowState::pop_zoom`). True when it zoomed.
pub unsafe fn window_pop_zoom(w: WindowId) -> bool {
    unsafe {
        let over = window_over_zoom_panes(w);
        let events = with_window_mut(w, |w| {
            log_debug!("window_pop_zoom: @{} {}", w.id, i32::from(w.state.was_zoomed));
            w.state.pop_zoom(&over)
        })
        .flatten();
        let zoomed = events.is_some();
        window_apply(w, events.unwrap_or_default());
        zoomed
    }
}

/// Makes a pane for `w` and puts it in the list beside `other` (the
/// active pane when none), as `WindowState::add_pane` decides.
pub unsafe fn window_add_pane(
    w: WindowId,
    other: Option<PaneId>,
    hlimit: u32,
    flags: SpawnFlags,
) -> PaneId {
    let func = "window_add_pane";
    unsafe {
        let (sx, sy, empty) = with_window(w, |w| (w.state.sx, w.state.sy, w.state.panes.is_empty())).expect("window is gone");
        let wp = window_pane_create(w, sx, sy, hlimit);
        if empty {
            log_debug!("{}: @{} at start", func, w.0);
        } else if flags.intersects(SPAWN_BEFORE) {
            log_debug!("{}: @{} before %%{}", func, w.0, wp.0);
        } else {
            log_debug!("{}: @{} after %%{}", func, w.0, wp.0);
        }
        let pane = wp;
        with_window_mut(w, |w| {
            w.state.add_pane(
                pane,
                other,
                flags.intersects(SPAWN_BEFORE),
                flags.intersects(SPAWN_FULLSIZE),
                flags.intersects(SPAWN_FLOATING),
            );
            redraw_invalidate_scene(w);
        });

        wp
    }
}

/// Takes pane `wp` out of `w` (`WindowState::take_pane`): clients
/// forget it, its cell closes, it is lost unless it stays in `w`
/// (`lose`, which also takes the mark off it), and it leaves the list.
/// It is not destroyed.
///
/// # Safety
/// `wp` must be a valid pane of the valid window `w`.
pub unsafe fn window_take_pane(w: WindowId, wp: PaneId, lose: bool) {
    unsafe {
        let pane = wp;
        log_debug!("{}: @{} pane %%{}", "window_take_pane", w.0, pane.0);
        server_client_remove_pane(pane.0);
        if lose && MARKED_PANE.wp == Some(pane) {
            server_clear_marked();
        }
        let events = with_window_mut(w, |w| {
            let status = window_get_pane_status(w);
            w.state.take_pane(pane, lose, status)
        });
        window_apply(w, events.unwrap_or_default());
        with_window(w, redraw_invalidate_scene);
    }
}

/// Takes pane `wp` out of `w` and destroys it: kill-pane, a pane that
/// exited, a pane that did not start.
///
/// # Safety
/// `wp` must be a valid pane of the valid window `w`.
pub unsafe fn window_remove_pane(w: WindowId, wp: PaneId) {
    unsafe {
        window_take_pane(w, wp, true);
        window_pane_destroy(wp);
    }
}

pub unsafe fn window_pane_at_index(w: &Window, idx: u32) -> Option<PaneId> {
    unsafe {
        let base: u32 = options_get_number_as::<u32>(&*w.options, "pane-base-index");
        w.state.panes.at_index(idx, base)
    }
}

pub fn window_pane_next_by_number(
    w: WindowId,
    wp: PaneId,
    n: u32,
) -> Option<PaneId> {
    with_window(w, |w| w.state.panes.next_by(wp, n))
}

pub fn window_pane_previous_by_number(
    w: WindowId,
    wp: PaneId,
    n: u32,
) -> Option<PaneId> {
    with_window(w, |w| w.state.panes.prev_by(wp, n))
}

/// The index of pane `wp` in its window, counted from `pane-base-index`,
/// or None if the window does not have it.
pub unsafe fn window_pane_index(wp: PaneId) -> Option<u32> {
    unsafe {
        let w = pane_window(wp)?;
        let base = options_get_number_as::<u32>(&*window_options(w), "pane-base-index");
        with_window(w, |w| w.state.panes.index(wp, base)).flatten()
    }
}

pub fn window_count_panes(w: &Window) -> u32 {
    w.state.panes.len() as u32
}

pub unsafe fn window_destroy_panes(w: WindowId) {
    unsafe {
        // From the first, as 3.8. Destroying a pane does not look at the
        // others, so the order is not seen.
        for id in with_window_mut(w, |w| w.state.panes.take_all()).unwrap_or_default() {
            window_pane_destroy(id);
        }
    }
}

pub fn window_pane_find_by_id_str(s: &str) -> Option<PaneId> {
    let id = s.strip_prefix('%')?;
    window_pane_find_by_id(strtonum_(id, 0, u32::MAX).ok()?)
}

pub fn window_pane_find_by_id(id: u32) -> Option<PaneId> {
    Some(PaneId(id)).filter(|&id| pane_exists(id))
}

/// Create a new `window_pane`.
///
/// The server's registry owns the pane until it is destroyed.
pub unsafe fn window_pane_create(
    w: WindowId,
    sx: u32,
    sy: u32,
    hlimit: u32,
) -> PaneId {
    unsafe {
        let options = options_create(window_options(w));
        let mut palette = colour_palette_init();
        colour_palette_from_option(Some(&mut palette), options);
        let palette = Rc::new(palette);
        let pane = WindowPane {
            id: (*server_state()).new_pane_id(),
            active_point: 0,
            window: Some(w),
            options,
            sx,
            sy,
            xoff: 0,
            yoff: 0,
            flags: WindowPaneFlags::PANE_STYLECHANGED,
            argv: Vec::new(),
            shell: None,
            cwd: None,
            pid: 0,
            tty: [0; TTY_NAME_MAX],
            status: 0,
            dead_time: Timestamp::default(),
            fd: -1,
            event_input: Evbuffer::new(),
            event_output: Evbuffer::new(),
            event_read: None,
            event_write: None,
            offset: WindowPaneOffset { used: 0 },
            base_offset: 0,
            resize_queue: Vec::new(),
            resize_timer: None,
            sync_timer: None,
            last_theme: colour::ClientTheme::default(),
            last_prompt_time: 0,
            cmd_start_time: 0,
            cmd_end_time: 0,
            cmd_status: -1,
            input_timer: None,
            request_timer: None,
            output_generation: 0,
            last_output_time: 0,
            cached_gc: GridCell::ZERO,
            cached_active_gc: GridCell::ZERO,
            cached_dim: 0,
            cached_active_dim: 0,
            pipe_fd: -1,
            pipe_pid: 0,
            pipe_output: Evbuffer::new(),
            pipe_input: Evbuffer::new(),
            pipe_read: None,
            pipe_write: None,
            pipe_offset: WindowPaneOffset { used: 0 },
            term: PaneTerminal {
                base: Rc::new(RefCell::new(Screen::new(sx, sy, hlimit))),
                palette,
                parser: Rc::new(RefCell::new(InputParser::new())),
                sync_dirty: SyncDirty::default(),
            },
            status_screen: Screen::new(1, 1, 0),
            status_size: 0,
            status_ranges: Vec::new(),
            modes: Vec::new(),
            searchstr: None,
            searchregex: 0,
            border_gc_set: 0,
            active_border_gc: GridCell::ZERO,
            active_border_gc_set: 0,
            border_gc: GridCell::ZERO,
            control_bg: -1,
            control_fg: -1,
            prompt: None,
            prompt_cx: 0,
            editor: None,
            wait_item: None,
        };
        let wp = PaneId(pane.id);
        pane_insert(wp, pane);

        window_pane_default_cursor(wp);

        if let Some(host) = host_name() {
            with_pane(wp, |wp| wp.term.base.borrow_mut().set_title(&host, false));
        }

        wp
    }
}

/// Lets the item that split-window -W blocked on pane `wp` go on
/// (`window_pane_wait_finish`). A client without a session exits with
/// the pane's exit status, 128 and the signal for a signal, or 128 and
/// SIGHUP when the pane went before its command exited.
pub fn window_pane_wait_finish(wp: &mut WindowPane) {
    let Some((item, client)) = wp.wait_item.take() else {
        return;
    };
    let mut retval = 128 + libc::SIGHUP;
    if wp.flags.intersects(WindowPaneFlags::PANE_STATUSREADY) {
        if libc::WIFEXITED(wp.status) {
            retval = libc::WEXITSTATUS(wp.status);
        } else if libc::WIFSIGNALED(wp.status) {
            retval = libc::WTERMSIG(wp.status) + 128;
        }
    }
    if let Some(id) = client {
        with_client_mut(id, |c| {
            if c.session.is_none() {
                c.retval = retval;
            }
        });
    }
    cmdq_continue(item);
}

unsafe fn window_pane_destroy(wp: PaneId) {
    unsafe {
        with_pane_mut(wp, window_pane_wait_finish);
        crate::spawn::spawn_editor_finish(wp);
        // Closed without pane-prompt-closed, the pane is going.
        prompt::window_pane_remove_prompt(wp, false);
        window_pane_clear_modes(wp);
        with_pane_mut(wp, |wp| {
            wp.term.sync_dirty.clear();
            if wp.fd != -1 {
                #[cfg(feature = "utempter")]
                {
                    utempter_remove_record(wp.fd);
                }
                wp.event_read = None;
                wp.event_write = None;
                close(wp.fd);
            }
        });
        input_free_pane(wp);

        // Out of the registry. The screens, the timers and the rest are
        // dropped with the pane, once no handle on it is left.
        let Some(pane) = pane_remove(wp) else { return };
        let mut pane = pane.borrow_mut();
        if pane.pipe_fd != -1 {
            pane.pipe_read = None;
            pane.pipe_write = None;
            close(pane.pipe_fd);
        }
        pane.resize_timer = None;
        pane.sync_timer = None;
        pane.input_timer = None;
        pane.resize_queue.clear();
        options_free(pane.options);
    }
}

/// Read callback: reads PTY data into `event_input`, forwards to pipe and
/// control clients, then parses via the input state machine.
/// The read `IoHandle` stays registered. `server_client_check_pane_buffer`
/// drops it when no client can take more data and arms it again later.
unsafe fn window_pane_read_fire(wp: PaneId) {
    unsafe {
        let Some(n) = with_pane_mut(wp, |wp| wp.event_input.read_from_fd(wp.fd, 4096)) else {
            return;
        };
        if n <= 0 {
            if n < 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock
            {
                return;
            }
            // EOF or error on the PTY.
            log_debug!("%%{} error", wp.0);
            window_pane_io_failed(wp);
            return;
        }

        let size = with_pane_mut(wp, |pane| {
            if pane.pipe_fd != -1 {
                let new_size = pane.new_data(pane.pipe_offset).len();
                if new_size > 0 {
                    let used = pane.pipe_offset.used - pane.base_offset;
                    pane.pipe_output.add(&pane.event_input.as_slice()[used..]);
                    // Arm the pipe write IoHandle if not already registered.
                    if pane.pipe_write.is_none() {
                        pane.pipe_write = io_register(
                            pane.pipe_fd,
                            EV_WRITE,
                            Box::new(move |_fd, _events| {
                                pane_pipe_write_fire(wp);
                            }),
                        );
                    }
                    pane.pipe_offset = pane.used_data(pane.pipe_offset, new_size);
                }
            }
            pane.event_input.len()
        })
        .unwrap_or(0);

        log_debug!("%%{} has {} bytes", wp.0, size);
        each_client_mut(|c| {
            if client_session(c).is_some() && c.flags.intersects(ClientFlag::CONTROL) {
                control_write_output(c, wp);
            }
        });
        input_parse_pane(wp);
        // Arm write if input_parse generated any reply data (e.g. terminal queries).
        if with_pane(wp, |wp| !wp.event_output.is_empty()) == Some(true) {
            window_pane_arm_write(wp);
        }
        // The read event stays registered, as C's bufferevent stays
        // enabled. server_client_check_pane_buffer runs before the next
        // turn of the event loop and drops it when no client can take
        // more data. Dropping it here cost five system calls per read.
    }
}

/// The pane's terminal gave an error or its end: the pane has exited,
/// and is destroyed when nothing is left to read or wait for.
unsafe fn window_pane_io_failed(wp: PaneId) {
    unsafe {
        let ready = with_pane_mut(wp, |wp| {
            wp.flags |= WindowPaneFlags::PANE_EXITED;
            window_pane_destroy_ready(wp)
        });
        if ready == Some(true) {
            server_destroy_pane(wp, 1);
        }
    }
}

/// Arm the read `IoHandle` for a pane's PTY fd.
pub fn window_pane_arm_read(wp: PaneId) {
    with_pane_mut(wp, |pane| {
        if pane.event_read.is_none() && pane.fd >= 0 {
            pane.event_read = io_register(
                pane.fd,
                EV_READ,
                // SAFETY: the callback runs from the event loop, with
                // nothing borrowed.
                Box::new(move |_fd, _events| unsafe { window_pane_read_fire(wp) }),
            );
        }
    });
}

/// Write data to a pane's PTY output buffer and arm the write `IoHandle`.
pub fn window_pane_write_to_pty(wp: PaneId, data: &[u8]) {
    with_pane_mut(wp, |wp| wp.event_output.add(data));
    window_pane_arm_write(wp);
}

/// Arm the write `IoHandle` for a pane's PTY fd.
pub fn window_pane_arm_write(wp: PaneId) {
    with_pane_mut(wp, |pane| {
        if pane.event_write.is_none() && pane.fd >= 0 {
            pane.event_write = io_register(
                pane.fd,
                EV_WRITE,
                // SAFETY: the callback runs from the event loop, with
                // nothing borrowed.
                Box::new(move |_fd, _events| unsafe { window_pane_write_fire(wp) }),
            );
        }
    });
}

/// Write callback: drains `event_output` to the PTY fd.
unsafe fn window_pane_write_fire(wp: PaneId) {
    unsafe {
        let n = with_pane_mut(wp, |wp| if wp.event_output.is_empty() { 0 } else { wp.event_output.write_to_fd(wp.fd) });
        let Some(n) = n else { return };
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock {
                return;
            }
            // Write error, so treat it as pane exit.
            window_pane_io_failed(wp);
            return;
        }

        with_pane_mut(wp, |wp| {
            if wp.event_output.is_empty() {
                wp.event_write = None;
            }
        });
    }
}

pub unsafe fn window_pane_set_event(wp: PaneId) {
    unsafe {
        setblocking(pane_fd(wp), 0);

        input_init_pane(wp);

        // Arm read. Write is armed on demand.
        window_pane_arm_read(wp);
    }
}

pub unsafe fn window_pane_resize(wp: PaneId, sx: u32, sy: u32) {
    unsafe {
        if pane_size(wp).is_none_or(|size| size == (sx, sy)) {
            return;
        }

        screen_write_stop_sync(wp);

        let old = with_pane_mut(wp, |wp| {
            let old = (wp.sx, wp.sy);
            wp.resize_queue.push(WindowPaneResize { sx, sy, osx: old.0, osy: old.1 });
            wp.sx = sx;
            wp.sy = sy;
            old
        });

        log_debug!(
            "{}: %%{} resize {}x{}",
            "window_pane_resize",
            wp.0,
            sx,
            sy,
        );
        if let Some(base) = pane_screen(wp) {
            let mut base = base.borrow_mut();
            let reflow = base.saved_grid.is_none();
            base.resize(sx, sy, reflow);
        }

        window_pane_mode_resize(wp, sx, sy);

        let (osx, osy) = old.unwrap_or((sx, sy));
        let mut payload = crate::events::payload_for_pane(wp);
        payload.set_uint("width", sx);
        payload.set_uint("height", sy);
        payload.set_uint("old_width", osx);
        payload.set_uint("old_height", osy);
        crate::events::events_fire("pane-resized", payload, null_mut());
    }
}

/// Fires a pane mode event, with the mode before and after and whether a
/// mode was entered or left.
///
/// # Safety
/// `wp` must be a valid pane in a valid window.
unsafe fn window_fire_pane_mode_changed(
    name: &str,
    wp: PaneId,
    previous: Option<&str>,
    current: Option<&str>,
    entered: bool,
) {
    unsafe {
        let mut payload = crate::events::payload_for_pane(wp);
        if let Some(current) = current {
            payload.set_string("current_mode", current);
        }
        if let Some(previous) = previous {
            payload.set_string("previous_mode", previous);
        }
        payload.set_int("mode_entered", entered as i32);
        crate::events::events_fire(name, payload, null_mut());
    }
}

pub unsafe fn window_pane_set_mode(
    wp: PaneId,
    swp: Option<PaneId>,
    mode: &'static WindowMode,
    fs: *mut CmdFindState,
    args: Option<&Args>,
) -> i32 {
    unsafe { window_pane_set_mode_with(wp, swp, mode, fs, args, None) }
}

/// Starts `mode` in pane `wp` (`window_pane_set_mode`), with `start` for
/// the mode's init to take: what the command worked out for it. Returns
/// 0 when the mode started, 1 when it was on already or did not start.
///
/// # Safety
/// `fs` must be valid or null.
pub unsafe fn window_pane_set_mode_with(
    wp: PaneId,
    swp: Option<PaneId>,
    mode: &'static WindowMode,
    fs: *mut CmdFindState,
    args: Option<&Args>,
    start: Option<Box<dyn std::any::Any>>,
) -> i32 {
    unsafe {
        let first = with_pane(wp, |wp| wp.mode().map(|wme| wme.mode)).flatten();
        if first.is_some_and(|first| std::ptr::eq(first, mode)) {
            return 1;
        }
        // A mode that does not stack (panes-mode) is left first. When it
        // was started with -k that kills the pane, and 3.8 goes on with
        // the freed pane: here nothing starts.
        if first.is_some_and(|first| first.flags.intersects(WindowModeFlags::NO_STACK)) && window_pane_reset_mode(wp) {
            return 1;
        }

        let kill = args.is_some_and(|a| args_has(a, 'k'));
        // The mode comes first: one the pane has already moves there, a
        // new one starts there.
        let entry = with_pane_mut(wp, |pane| {
            let oname = pane.mode().map(|wme| wme.mode.name);
            if let Some(idx) = pane.modes.iter().position(|wme| std::ptr::eq(wme.mode, mode)) {
                let found = pane.modes.remove(idx);
                let id = found.id;
                pane.modes.insert(0, found);
                return (oname, id, false);
            }
            let id = ModeId::next();
            pane.modes.insert(0, WindowModeEntry {
                id,
                wp: Some(wp),
                swp,
                mode,
                started: false,
                prefix: 1,
                kill: false,
                start,
                imp: None,
                resize_pending: false,
            });
            (oname, id, true)
        });
        let Some((oname, id, new)) = entry else { return 1 };
        if new && !window_mode_start(wp, id, fs, args) {
            // The mode did not start (3.8): nothing was set up to free.
            with_pane_mut(wp, |wp| wp.modes.retain(|wme| wme.id != id));
            return 1;
        }

        // Starting may have changed the pane's modes.
        let there = with_pane_mut(wp, |wp| wp.mode_by_id(id).map(|wme| wme.kill = kill).is_some());
        if there != Some(true) {
            return 1;
        }
        pane_set_flags(wp, WindowPaneFlags::PANE_REDRAW | WindowPaneFlags::PANE_CHANGED);

        server_redraw_window_borders(pane_window_id(wp));
        server_status_window(pane_window_id(wp));
        let name = mode.name;
        window_fire_pane_mode_changed("pane-mode-entered", wp, oname, Some(name), true);
        window_fire_pane_mode_changed("pane-mode-changed", wp, oname, Some(name), true);

        0
    }
}

/// Leaves the pane's first mode and shows the next one, if any. When
/// the mode was started with -k the pane is killed after it (when the
/// mode ended itself, once it has returned) and true returned: the
/// caller must not use `wp` again.
pub unsafe fn window_pane_reset_mode(wp: PaneId) -> bool {
    let func = "window_pane_reset_mode";
    unsafe {
        // The mode is freed with its entry, or when it is running, once
        // it has returned.
        let Some(wme) = with_pane_mut(wp, |wp| (!wp.modes.is_empty()).then(|| wp.modes.remove(0))).flatten() else {
            return false;
        };
        let previous = wme.mode.name;
        let kill = wme.kill;
        let busy = wme.imp.is_none().then_some(wme.id);
        drop(wme);

        let next = with_pane_mut(wp, |wp| {
            if wp.modes.is_empty() {
                wp.flags &= !WindowPaneFlags::PANE_UNSEENCHANGES;
            }
            wp.flags |= WindowPaneFlags::PANE_REDRAW | WindowPaneFlags::PANE_CHANGED;
            wp.mode().map(|wme| (wme.mode.name, wp.sx, wp.sy))
        })
        .flatten();
        if let Some((name, sx, sy)) = next {
            log_debug!("{}: next mode is {}", func, name);
            window_pane_mode_resize(wp, sx, sy);
        } else {
            log_debug!("{}: no next mode", func);
        }

        server_redraw_window_borders(pane_window_id(wp));
        server_status_window(pane_window_id(wp));
        let current = next.map(|(name, ..)| name);
        window_fire_pane_mode_changed("pane-mode-exited", wp, Some(previous), current, false);
        window_fire_pane_mode_changed("pane-mode-changed", wp, Some(previous), current, false);

        if kill {
            // A mode that ends itself is freed before its pane is killed.
            match busy {
                Some(id) => window_mode_kill_after(id),
                None => server_kill_pane(wp),
            }
        }
        kill
    }
}

/// Leaves every mode of the pane, and stops when one started with -k
/// killed it (3.8 goes on with the freed pane).
pub unsafe fn window_pane_reset_mode_all(wp: PaneId) {
    unsafe {
        while with_pane(wp, |wp| !wp.modes.is_empty()) == Some(true) {
            if window_pane_reset_mode(wp) {
                return;
            }
        }
    }
}

/// Leaves every mode of a pane that is going away or starts again,
/// without killing it for a mode started with -k. 3.8 kills it there
/// and crashes on a respawn.
pub unsafe fn window_pane_clear_modes(wp: PaneId) {
    unsafe {
        with_pane_mut(wp, |wp| {
            for wme in &mut wp.modes {
                wme.kill = false;
            }
        });
        window_pane_reset_mode_all(wp);
    }
}

/// The other panes of `wp`'s window that take what is typed into it:
/// those that are seen, take input, are in no mode and have
/// synchronize-panes on.
unsafe fn window_pane_synchronized(wp: PaneId) -> Vec<PaneId> {
    unsafe {
        let mut panes = window_pane_ids(pane_window_id(wp));
        panes.retain(|&loop_| {
            loop_ != wp
                && with_pane(loop_, |wp| {
                    wp.modes.is_empty() && wp.fd != -1 && !wp.flags.intersects(WindowPaneFlags::PANE_INPUTOFF)
                }) == Some(true)
                && window_pane_visible(loop_)
                && options_get_number_id(pane_options(loop_), option_id!("synchronize-panes")) != 0
        });
        panes
    }
}

unsafe fn window_pane_copy_key(wp: PaneId, key: KeyCode) {
    unsafe {
        for loop_ in window_pane_synchronized(wp) {
            input_key_pane(loop_, key, None);
        }
    }
}

/// Write pasted bytes to the other synchronized panes of the window.
unsafe fn window_pane_copy_paste(wp: PaneId, buf: &[u8]) {
    unsafe {
        for loop_ in window_pane_synchronized(wp) {
            with_pane_mut(loop_, |wp| wp.event_output.add(buf));
        }
    }
}

/// Write pasted bytes to the pane exactly as the terminal sent them,
/// without key processing. The bracketed paste start and end sequences
/// only go to a pane that turned bracketed paste on. Panes in a mode get
/// nothing, like C tmux.
pub unsafe fn window_pane_paste(wp: PaneId, key: KeyCode, buf: &[u8]) {
    unsafe {
        let k = key & KEYC_MASK_KEY;
        let marker = k == Keyc::PasteStart as u64 || k == Keyc::PasteEnd as u64;
        let pasted = with_pane_mut(wp, |wp| {
            if !wp.modes.is_empty() || wp.fd == -1 || wp.flags.intersects(WindowPaneFlags::PANE_INPUTOFF) {
                return false;
            }
            if marker && !wp.active_screen().is_some_and(|s| s.mode.intersects(ModeFlag::MODE_BRACKETPASTE)) {
                return false;
            }
            wp.event_output.add(buf);
            true
        });
        if pasted != Some(true) {
            return;
        }
        if options_get_number_id(pane_options(wp), option_id!("synchronize-panes")) != 0 {
            window_pane_copy_paste(wp, buf);
        }
    }
}

pub unsafe fn window_pane_key(
    wp: PaneId,
    c: Option<ClientId>,
    s: Option<SessionId>,
    wl: Option<WinlinkId>,
    key: KeyCode,
    m: Option<&MouseEvent>,
) -> i32 {
    if KEYC_IS_MOUSE(key) && m.is_none() {
        return -1;
    }
    unsafe {
        if c.is_some()
            && window_pane_mode_run(wp, |mode, ctx| {
                mode.key(ctx, c, s, wl, key & !KEYC_MASK_FLAGS, m)
            }) == Some(true)
        {
            return 0;
        }

        if pane_fd(wp) == -1 || pane_has_flags(wp, WindowPaneFlags::PANE_INPUTOFF) {
            return 0;
        }

        if input_key_pane(wp, key, m) != 0 {
            return -1;
        }

        if KEYC_IS_MOUSE(key) {
            return 0;
        }
        if options_get_number_id(pane_options(wp), option_id!("synchronize-panes")) != 0 {
            window_pane_copy_key(wp, key);
        }
    }

    0
}

pub fn window_pane_visible(wp: PaneId) -> bool {
    // While zoomed the panes shown are those with a cell
    // (`window_pane_is_visible`).
    pane_window(wp).and_then(|w| with_window(w, |w| w.state.is_visible(wp))).unwrap_or(false)
}

/// The background colour behind a pane: what a control client gave, the
/// pane's style, or the terminal's own colour of an attached client. -1
/// when none is known.
pub unsafe fn window_pane_get_bg(wp: PaneId) -> i32 {
    unsafe {
        let mut c = window_pane_get_bg_control_client(wp);
        if c == -1 {
            let (defaults, _) = tty_default_colours(wp);
            if defaults.bg.is_default() {
                c = window_get_bg_client(wp);
            } else {
                c = defaults.bg.raw();
            }
        }
        c
    }
}

/// Get a client with a background for the pane.
pub fn window_get_bg_client(wp: PaneId) -> i32 {
    let w = pane_window_id(wp);

    find_client(|c| {
        let s = client_session(c);
        let shows = !c.flags.intersects(CLIENT_UNATTACHEDFLAGS) && s.is_some() && session_has(s, w);
        (shows && c.tty_bg() != -1).then(|| c.tty_bg())
    })
    .unwrap_or(-1)
}

/// If any control mode client exists that has provided a bg color, return it.
/// Otherwise, return -1.
pub fn window_pane_get_bg_control_client(wp: PaneId) -> i32 {
    let bg = with_pane(wp, |wp| wp.control_bg).unwrap_or(-1);
    if bg != -1 && any_client(|c| c.flags.intersects(ClientFlag::CONTROL)) { bg } else { -1 }
}

/// Get a client with a foreground for the pane. There isn't much to choose
/// between them so just use the first.
pub fn window_pane_get_fg(wp: PaneId) -> i32 {
    let w = pane_window_id(wp);
    find_client(|c| {
        let s = client_session(c);
        let shows = !c.flags.intersects(CLIENT_UNATTACHEDFLAGS) && s.is_some() && session_has(s, w);
        (shows && c.tty_fg() != -1).then(|| c.tty_fg())
    })
    .unwrap_or(-1)
}

/// If any control mode client exists that has provided a fg color, return it.
/// Otherwise, return -1.
pub fn window_pane_get_fg_control_client(wp: PaneId) -> i32 {
    let fg = with_pane(wp, |wp| wp.control_fg).unwrap_or(-1);
    if fg != -1 && any_client(|c| c.flags.intersects(ClientFlag::CONTROL)) { fg } else { -1 }
}

/// Whether the colours behind a pane are dark or light, guessed from
/// its background colour. tmux 3.8 asks the attached terminals first,
/// which report their own theme. tmux-rs does not read those reports
/// yet (Track 3, themes).
pub unsafe fn window_pane_get_theme(wp: PaneId) -> colour::ClientTheme {
    unsafe {
        let Some(w) = pane_window(wp) else {
            return colour::ClientTheme::Unknown;
        };

        // A theme reported by an attached client showing the window wins:
        // the terminal knows its own light or dark mode.
        let (mut found_light, mut found_dark) = (false, false);
        each_client(|c| {
            if c.flags.intersects(CLIENT_UNATTACHEDFLAGS) {
                return;
            }
            let s = client_session(c);
            if s.is_none() || !session_has(s, w) {
                return;
            }
            match c.theme {
                colour::ClientTheme::Light => found_light = true,
                colour::ClientTheme::Dark => found_dark = true,
                colour::ClientTheme::Unknown => (),
            }
        });
        if found_dark && !found_light {
            return colour::ClientTheme::Dark;
        }
        if found_light && !found_dark {
            return colour::ClientTheme::Light;
        }

        // Otherwise a guess from the pane's background, for terminals
        // that report no theme.
        colour::colour_totheme(Colour::from_raw(window_pane_get_bg(wp)))
    }
}

/// Tells a pane's program the theme when it asked for updates (mode
/// 2031) and the theme is not the one it was told last.
pub unsafe fn window_pane_send_theme_update(wp: PaneId) {
    unsafe {
        if window_pane_exited(wp) || !pane_has_flags(wp, WindowPaneFlags::PANE_THEMECHANGED) {
            return;
        }
        let asked = with_pane(wp, |wp| wp.active_screen().is_some_and(|s| s.mode.intersects(ModeFlag::MODE_THEME_UPDATES)));
        if asked != Some(true) {
            return;
        }

        let theme = window_pane_get_theme(wp);
        let told = with_pane_mut(wp, |wp| {
            if theme == wp.last_theme {
                return false;
            }
            wp.last_theme = theme;
            wp.flags &= !WindowPaneFlags::PANE_THEMECHANGED;
            match theme {
                colour::ClientTheme::Light => wp.event_output.add(b"\x1b[?997;2n"),
                colour::ClientTheme::Dark => wp.event_output.add(b"\x1b[?997;1n"),
                colour::ClientTheme::Unknown => (),
            }
            true
        });
        if told != Some(true) {
            return;
        }

        match theme {
            colour::ClientTheme::Light => {
                log_debug!("window_pane_send_theme_update: %{} light theme", wp.0);
                window_pane_arm_write(wp);
            }
            colour::ClientTheme::Dark => {
                log_debug!("window_pane_send_theme_update: %{} dark theme", wp.0);
                window_pane_arm_write(wp);
            }
            colour::ClientTheme::Unknown => {
                log_debug!("window_pane_send_theme_update: %{} unknown theme", wp.0);
            }
        }
    }
}

/// A window's size and the rectangle of each of its panes in stacking
/// order, the top one first, for the visible ranges and the pane at a
/// place (`window/visible.rs`). tmux-rs has no scrollbars yet.
pub fn window_geometry(w: &Window) -> visible::WindowGeometry {
    let panes = w
        .state
        .panes
        .z_ids()
        .iter()
        .map(|&id| {
            let floating = window_pane_is_floating(w, id);
            with_pane(id, |wp| visible::PaneRect {
                visible: w.state.is_visible(id),
                floating,
                no_border: floating && window_pane_get_pane_lines(w, wp) == PaneLines::None,
                ..visible::PaneRect::tiled(id.0, wp.xoff, wp.yoff, wp.sx, wp.sy)
            })
            .expect("pane of a window is gone")
        })
        .collect();
    visible::WindowGeometry {
        sx: w.state.sx,
        sy: w.state.sy,
        scrollbars_left: false,
        panes,
    }
}

pub fn window_pane_exited(wp: PaneId) -> bool {
    pane_fd(wp) == -1 || pane_has_flags(wp, WindowPaneFlags::PANE_EXITED)
}

pub unsafe fn window_pane_search(
    wp: PaneId,
    term: &CStr,
    regex: i32,
    ignore: i32,
) -> u32 {
    unsafe {
        // The fnmatch pattern, the term with a * on each side, or the
        // compiled regular expression.
        let mut pattern = CString::default();
        let mut compiled = None;
        if regex == 0 {
            pattern = CString::new([b"*", term.to_bytes(), b"*"].concat()).unwrap();
        } else {
            let flags = if ignore != 0 { REG_ICASE } else { 0 };
            let Some(r) = Regex::new(term, flags | REG_EXTENDED) else {
                return 0;
            };
            compiled = Some(r);
        }
        let fnmatch_flags = if ignore != 0 { FNM_CASEFOLD } else { 0 };

        let found = with_pane(wp, |wp| {
            let s = &*wp.term.base.borrow();
            (0..s.size_y()).find(|&i| {
            // The row's text without trailing white space.
            let mut line = s.grid.view_string_cells(0, i, s.size_x());
            while line.last().is_some_and(|&b| isspace(c_int::from(b)) != 0) {
                line.pop();
            }
            let cline = CString::new(line).unwrap_or_default();
            log_debug!("{}: {}", "window_pane_search", cline.to_string_lossy());
            match &compiled {
                None => fnmatch(pattern.as_ptr().cast(), cline.as_ptr().cast(), fnmatch_flags) == 0,
                Some(r) => r.find(&cline, false).is_some(),
            }
            })
        })
        .flatten();
        found.map_or(0, |i| i + 1)
    }
}

/// The pane next to `wp` in `dir` (3.8's `window_pane_find_up`, down,
/// left and right), decided by `WindowState::pane_in_direction` over
/// the places of the window's panes.
pub fn window_pane_find(wp: PaneId, dir: Direction) -> Option<PaneId> {
    let w = pane_window(wp)?;
    let spots: Vec<PaneSpot> = window_pane_ids(w)
        .into_iter()
        .filter_map(|id| {
            with_pane(id, |p| PaneSpot {
                id,
                xoff: p.xoff,
                yoff: p.yoff,
                sx: p.sx,
                sy: p.sy,
                active_point: p.active_point,
            })
        })
        .collect();
    with_window(w, |w| w.state.pane_in_direction(wp, dir, window_get_pane_status(w), &spots)).flatten()
}

/// Takes `wp` out of the last pane stack it is in. That is the stack of
/// `w`, or the stack of the window `wp` was in before swap-pane moved
/// it: 3.8's `TAILQ_REMOVE` unlinks a pane from whichever list holds it
/// (its `PANE_VISITED` flag says it is in one), so a pane that moved away
/// leaves its old window's stack.
pub fn window_pane_stack_remove(w: WindowId, wp: PaneId) {
    let id = wp;
    if with_window_mut(w, |w| w.state.panes.stack_remove(id)) != Some(true) {
        for other in live_window_ids() {
            if with_window_mut(other, |o| o.state.panes.stack_remove(id)) == Some(true) {
                break;
            }
        }
    }
}

/// Shuffle window indexes up. Returns the free index, or -1.
pub fn winlink_shuffle_up(s: SessionId, wl: Option<WinlinkId>, before: bool) -> i32 {
    let Some(wl) = wl else {
        return -1;
    };
    with_links(|l| l.shuffle_up(s, wl, before)).unwrap_or(-1)
}

/// What `window_pane_start_input`'s file is told: data is parsed into
/// pane `wp`, and the end continues the waiting `item`. `file` is the
/// file's key, None when `file_read` was done at once.
unsafe fn window_pane_input_callback(
    ev: FileEvent<'_>,
    item: ItemId,
    wp: u32,
    file: Option<FileKey>,
) {
    unsafe {
        let c = ev.client;
        let wp = window_pane_find_by_id(wp);
        // A client that is gone counts as dead.
        let dead = c.and_then(|c| with_client(c, |c| c.flags.intersects(ClientFlag::DEAD))).unwrap_or(true);
        if let Some(file) = file
            && (wp.is_none() || dead)
        {
            if wp.is_none()
                && let Some(c) = c
            {
                with_client_mut(c, |c| {
                    c.retval = 1;
                    c.flags |= ClientFlag::EXIT;
                });
            }
            file_cancel(file);
        } else if file.is_none() || ev.closed || ev.error != 0 {
            // The item is in the client's queue, which goes with the
            // client.
            if c.is_some() {
                cmdq_continue(item);
            }
        } else if let Some(wp) = wp {
            let len = ev.buffer.len();
            input_parse_buffer(wp, &ev.buffer.as_slice()[..len]);
            ev.buffer.drain(len);
        }
    }
}

pub unsafe fn window_pane_start_input(
    wp: PaneId,
    item: *mut CmdqItem,
) -> Result<i32, String> {
    unsafe {
        let c = cmdq_client_id(item);

        if !pane_has_flags(wp, WindowPaneFlags::PANE_EMPTY) {
            return Err("pane is not empty".to_string());
        }
        // A client that is going, or one with a session, has no input.
        let reads = c.and_then(|c| {
            with_client(c, |c| {
                !c.flags.intersects(ClientFlag::DEAD | ClientFlag::EXITED) && client_session(c).is_none()
            })
        });
        if reads != Some(true) {
            return Ok(1);
        }

        // The callback only runs from the event loop, after the key is
        // set.
        let file = Rc::new(Cell::new(None));
        let (item, wp) = ((*item).id, wp.0);
        let key = file.clone();
        let cb: FileCb = Box::new(move |ev| window_pane_input_callback(ev, item, wp, key.get()));
        file.set(with_client_opt(c, |c| file_read(c, Path::new("-"), Some(cb))));

        Ok(0)
    }
}

/// The screen that a pane with `modes` and `term` shows, see
/// [`WindowPane::active_screen`]. Apart from the pane, so the rest of
/// the pane can be changed while the screen is read.
pub fn active_screen_of<'a>(modes: &'a [WindowModeEntry], term: &'a PaneTerminal) -> Option<ScreenRef<'a>> {
    match modes.iter().find(|wme| wme.started) {
        Some(wme) => wme.imp.as_deref()?.screen(),
        None => term.base.try_borrow().ok().map(ScreenRef::Cell),
    }
}

impl WindowPane {
    /// The mode the pane shows, None when it is in none.
    pub fn mode(&self) -> Option<&WindowModeEntry> {
        self.modes.first()
    }

    /// The pane's mode entry named `id`.
    pub fn mode_by_id(&mut self, id: ModeId) -> Option<&mut WindowModeEntry> {
        self.modes.iter_mut().find(|wme| wme.id == id)
    }

    /// The mode whose screen the pane shows: its first mode that has
    /// started. While a new mode's init runs, its entry is first but
    /// has not started, so the pane goes on showing what it showed
    /// before.
    pub fn shown_mode(&self) -> Option<&WindowModeEntry> {
        self.modes.iter().find(|wme| wme.started)
    }

    /// Whether the pane shows its own screen and not a mode's.
    pub fn shows_base(&self) -> bool {
        self.shown_mode().is_none()
    }

    /// The screen the pane shows (3.8's `wp->screen`): that of the mode
    /// it shows, or its own. None while the screen cannot be lent: the
    /// mode is out of its entry running one of its methods, or a writer
    /// holds the screen.
    pub fn active_screen(&self) -> Option<ScreenRef<'_>> {
        active_screen_of(&self.modes, &self.term)
    }

    /// The pane's own screen, for a reader that may run while a writer
    /// holds it: a format variable expanded for a style while the pane
    /// is drawn.
    pub fn base_screen(&self) -> &Screen {
        // SAFETY: the server has one thread, and a reader copies what it
        // needs out before the writer that may hold the screen goes on.
        unsafe { &*self.term.base.as_ptr() }
    }

    /// As `active_screen`, for writing to the screen.
    pub fn active_screen_mut(&mut self) -> Option<ScreenMut<'_>> {
        match self.modes.iter_mut().find(|wme| wme.started) {
            Some(wme) => wme.imp.as_deref_mut()?.screen_mut(),
            None => self.term.base.try_borrow_mut().ok().map(ScreenMut::Cell),
        }
    }

    /// The name of the pane's terminal, empty before it has one.
    pub fn tty_name(&self) -> &[u8] {
        let end = self.tty.iter().position(|&b| b == 0).unwrap_or(self.tty.len());
        &self.tty[..end]
    }

    /// The pane's output that a reader at `wpo` has not used yet
    /// (`window_pane_get_new_data`).
    pub fn new_data(&self, wpo: WindowPaneOffset) -> &[u8] {
        &self.event_input.as_slice()[wpo.used - self.base_offset..]
    }

    /// `wpo` moved on past `size` more bytes of output, at most to its
    /// end (`window_pane_update_used_data`).
    pub fn used_data(&self, wpo: WindowPaneOffset, size: usize) -> WindowPaneOffset {
        WindowPaneOffset { used: wpo.used + size.min(self.new_data(wpo).len()) }
    }
}

/// Sets the pane screen's cursor colour and style from the pane's
/// options.
pub unsafe fn window_pane_default_cursor(wp: PaneId) {
    unsafe {
        with_pane_mut(wp, |wp| {
            let options = wp.options;
            if let Some(mut s) = wp.active_screen_mut() {
                screen_set_default_cursor(&mut s, options);
            }
        });
    }
}

/// Sets the cursor colour and style that screen `s` starts with and goes
/// back to, from cursor-colour and cursor-style in `oo`
/// (`screen_set_default_cursor`).
///
/// # Safety
/// `oo` must be valid options.
pub unsafe fn screen_set_default_cursor(s: &mut Screen, oo: *mut Options) {
    unsafe {
        let mut gc = GRID_DEFAULT_CELL;
        style_apply(&mut gc, oo, "cursor-colour", None);
        s.default_ccolour = gc.fg.raw();

        let c: i32 = options_get_number_as::<i32>(&*oo, "cursor-style");
        s.default_mode = ModeFlag::empty();
        crate::screen::cursor_style(c as u32, &mut s.default_cstyle, &mut s.default_mode);
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_floating_pane_has_its_own_status_line() {
        assert_eq!(floating_pane_status(PaneLines::Single, 0), PaneStatus::Off);
        assert_eq!(floating_pane_status(PaneLines::Single, 1), PaneStatus::Top);
        assert_eq!(floating_pane_status(PaneLines::Single, 2), PaneStatus::Bottom);
        assert_eq!(floating_pane_status(PaneLines::Single, PANE_STATUS_TOP_FLOATING), PaneStatus::Top);
        assert_eq!(floating_pane_status(PaneLines::Single, PANE_STATUS_BOTTOM_FLOATING), PaneStatus::Bottom);
        // Without a border there is nowhere to put it.
        assert_eq!(floating_pane_status(PaneLines::None, PANE_STATUS_TOP_FLOATING), PaneStatus::Off);
        assert_eq!(floating_pane_status(PaneLines::Single, 99), PaneStatus::Off);
    }
}
