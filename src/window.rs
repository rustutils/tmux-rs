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
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_int, c_void};
use std::path::PathBuf;
use std::ptr::{NonNull, null_mut};
use std::rc::Rc;
use std::sync::atomic;
use std::sync::atomic::AtomicU32;

use tmux_event::{EV_READ, EV_WRITE, Evbuffer, IoHandle, TimerHandle, io_register};
use tmux_grid::{GRID_DEFAULT_CELL, GridCell, grid_cells_look_equal};
use tmux_log::{fatal, fatalx};
use tmux_regsub::Regex;
use tmux_style::StyleRange;
use tmux_types::Colour;

use crate::alerts::alerts_queue;
use crate::arguments::{Args, args_has};
use crate::cmd::find::CmdFindState;
use crate::cmd::queue::{CmdqItem, ItemId, cmdq_continue, cmdq_get_client};
use crate::colour::{
    colour_palette_free, colour_palette_from_option, colour_palette_get, colour_palette_init,
};
use crate::compat::strtonum_;
use crate::control::control_write_output;
use crate::events::{events_fire_pane, events_fire_window};
use crate::ffi::ptr_to_ref;
use crate::file::{FileCb, FileEvent, FileKey, file_cancel, file_read};
use crate::format::FormatTree;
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
use crate::server::client::{
    CLIENT_UNATTACHEDFLAGS, Client, ClientFlag, ClientId, client_from_id, client_get_session,
    server_client_remove_pane,
};
use crate::server::fns::{
    server_destroy_pane, server_kill_pane, server_redraw_window, server_redraw_window_borders,
    server_status_window,
};
use crate::server::{MARKED_PANE, clients_iter, server_clear_marked};
use crate::session::{Session, SessionId, session_has};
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
use crate::window::mode::ModeId;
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

bitflags::bitflags! {
    /// What a mode asks of the pane and window it is in (3.8's
    /// WINDOW_MODE_* flags).
    #[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
    pub struct WindowModeFlags: u32 {
        /// A zoomed pane in the mode shows no pane status line.
        const HIDE_PANE_STATUS = 0x1;
        /// Another mode replaces the mode instead of stacking on it.
        const NO_STACK = 0x2;
        /// Never read in 3.8.
        const FILL_WINDOW = 0x4;
        /// A zoomed active pane in the mode hides the window's
        /// scrollbars. Scrollbars are not ported.
        const HIDE_SCROLLBARS = 0x8;
    }
}

#[expect(clippy::type_complexity)]
/// Window mode. Windows can be in several modes and this is used to call the
/// right function to handle input and output.
pub struct WindowMode {
    pub name: &'static str,
    pub flags: WindowModeFlags,
    pub default_format: Option<&'static str>,

    pub init: unsafe fn(NonNull<WindowModeEntry>, *mut CmdFindState, Option<&Args>) -> *mut Screen,
    pub free: unsafe fn(NonNull<WindowModeEntry>),
    pub resize: unsafe fn(NonNull<WindowModeEntry>, u32, u32),
    pub update: Option<unsafe fn(NonNull<WindowModeEntry>)>,
    /// Called when the pane's styles may have changed, so the mode can
    /// redraw what it drew with them.
    pub style_changed: Option<unsafe fn(NonNull<WindowModeEntry>)>,
    pub key: Option<
        unsafe fn(
            NonNull<WindowModeEntry>,
            *mut Client,
            *mut Session,
            Option<WinlinkId>,
            KeyCode,
            Option<&MouseEvent>,
        ),
    >,

    pub key_table: Option<unsafe fn(*mut WindowModeEntry) -> *const u8>,
    pub command: Option<
        unsafe fn(
            NonNull<WindowModeEntry>,
            *mut Client,
            *mut Session,
            Option<WinlinkId>,
            Option<&Args>,
            Option<&MouseEvent>,
        ),
    >,
    pub formats: Option<unsafe fn(*mut WindowModeEntry, &mut FormatTree)>,
}

/// A mode a pane is in. The pane owns its entries, the one it shows
/// first.
pub struct WindowModeEntry {
    /// Names the entry: timers and callbacks find it again by it.
    pub id: ModeId,
    pub wp: Option<PaneId>,
    pub swp: Option<PaneId>,

    pub mode: *const WindowMode,
    pub data: *mut c_void,

    pub screen: *mut Screen,
    pub prefix: u32,
    /// -k: the pane is killed when the mode exits (3.8).
    pub kill: bool,
    /// What the command worked out for the mode's start, taken by its
    /// init (panes-mode's PanesStart): 3.8's inits read the queue item,
    /// which a mode here never sees.
    pub start: Option<Box<dyn std::any::Any>>,
}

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

    pub screen: *mut Screen,
    /// What the pane's program changes: its screen and palette
    /// (`pane/terminal.rs`).
    pub term: PaneTerminal,

    pub status_screen: Screen,
    pub status_size: usize,
    /// The ranges of the pane's status line, from the start of its
    /// format (two cells in). The mouse finds control ranges with them.
    pub status_ranges: Vec<StyleRange>,

    /// The pane's modes, the one it shows first.
    #[expect(
        clippy::vec_box,
        reason = "a mode's code holds its entry's address while it may start another mode"
    )]
    pub modes: Vec<Box<WindowModeEntry>>,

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
    pub prompt: Option<Box<prompt::PanePrompt>>,
    /// The column of the pane prompt's cursor, set when it is drawn.
    pub prompt_cx: u32,
    /// The editor running in the pane (3.8's `wp->editor`).
    pub editor: Option<Box<crate::spawn::EditorState>>,
    /// The item that split-window -W blocked until the pane's command
    /// exits, and its client (3.8's `wp->wait_item`).
    pub wait_item: Option<(ItemId, Option<ClientId>)>,
}
pub type WindowPaneTree = BTreeMap<u32, *mut WindowPane>;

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
    pub menu: Option<Box<MenuData>>,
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
pub type Windows = BTreeMap<u32, *mut Window>;

/// Stable identifier for a window allocation.
///
/// Monotonically increasing via `NEXT_WINDOW_ID`, never reused.
/// Used as the key into `WINDOW_REGISTRY` for ID-based ownership.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WindowId(pub u32);

/// Stable identifier for a `window_pane` allocation.
///
/// Monotonically increasing via `NEXT_WINDOW_PANE_ID`, never reused.
/// Used as the key into `PANE_REGISTRY` for ID-based ownership.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PaneId(pub u32);

pub const WINDOW_MINIMUM: u32 = PANE_MINIMUM;
pub const WINDOW_MAXIMUM: u32 = 10_000;

/// Default pixel cell sizes.
pub const DEFAULT_XPIXEL: u32 = 16;
pub const DEFAULT_YPIXEL: u32 = 32;

pub static mut WINDOWS: Windows = BTreeMap::new();

/// Central registry owning all window allocations. `Box<Window>` provides a
/// stable heap address, so `*mut Window` pointers derived from it remain valid
/// for the lifetime of the registry entry.
pub static mut WINDOW_REGISTRY: BTreeMap<WindowId, Box<Window>> = BTreeMap::new();

pub static NEXT_WINDOW_ID: AtomicU32 = AtomicU32::new(0);

pub static mut ALL_WINDOW_PANES: WindowPaneTree = BTreeMap::new();

/// Central registry owning all `window_pane` allocations. `Box<WindowPane>`
/// provides a stable heap address, so `*mut WindowPane` pointers derived
/// from it remain valid for the lifetime of the registry entry.
pub static mut PANE_REGISTRY: BTreeMap<PaneId, Box<WindowPane>> = BTreeMap::new();

pub static NEXT_WINDOW_PANE_ID: AtomicU32 = AtomicU32::new(0);

/// Iterate over all **alive** panes as `*mut WindowPane` pointers.
///
/// Uses `ALL_WINDOW_PANES` (alive set), not `PANE_REGISTRY`, because
/// destroyed panes remain in the registry until reclaimed.
#[cfg_attr(not(fuzzing), expect(dead_code, reason = "not used yet"))]
#[inline]
pub unsafe fn panes_iter() -> impl Iterator<Item = *mut WindowPane> {
    unsafe {
        (*(&raw mut ALL_WINDOW_PANES))
            .values()
            .copied()
            .collect::<Vec<_>>()
            .into_iter()
    }
}

/// Look up a `window_pane` by ID in the global registry.
///
/// Returns the registry-stable raw pointer, or `None` if no allocation exists
/// for that ID. Note: the returned pointer may refer to a destroyed pane that
/// hasn't yet been reclaimed. Use `ALL_WINDOW_PANES` lookup if you need an
/// *alive* pane.
pub unsafe fn pane_from_id(id: PaneId) -> Option<*mut WindowPane> {
    unsafe {
        (*(&raw mut PANE_REGISTRY))
            .get_mut(&id)
            .map(|b| &raw mut **b)
    }
}

/// Iterate over all **alive** windows as `*mut Window` pointers.
///
/// Uses the `WINDOWS` id index (not `WINDOW_REGISTRY`), because destroyed
/// windows remain in the registry until their reference count drains.
/// Callers expect to only see live, usable windows.
#[inline]
pub unsafe fn windows_iter() -> impl Iterator<Item = *mut Window> {
    unsafe {
        (*(&raw mut WINDOWS))
            .values()
            .copied()
            .collect::<Vec<_>>()
            .into_iter()
    }
}

/// Look up a window by ID in the global registry.
///
/// Returns the registry-stable raw pointer, or `None` if no allocation exists
/// for that ID. Note: the returned pointer may refer to a destroyed window
/// whose reference count has not yet drained. Use `WINDOWS` lookup if you
/// need an *alive* window.
pub unsafe fn window_from_id(id: WindowId) -> Option<*mut Window> {
    unsafe {
        (*(&raw mut WINDOW_REGISTRY))
            .get_mut(&id)
            .map(|b| &raw mut **b)
    }
}

impl Window {
    /// The window's winlinks, in the order they were linked.
    pub fn winlinks(&self) -> Vec<Winlink> {
        let wid = WindowId(self.id);
        with_links(|l| l.window_links(wid))
    }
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

/// The window of a winlink, or null if the window is gone.
#[inline]
#[track_caller]
pub unsafe fn winlink_window(wl: impl WinlinkRef) -> *mut Window {
    unsafe { window_from_id(wl.winlink().window).unwrap_or(null_mut()) }
}

/// Resolve a `window_pane`'s owner window through the registry.
///
/// Returns null if the pane has no owner (None) or the owner's allocation
/// has been reclaimed. Most callers can assume non-null since panes are
/// always created against a window.
#[inline]
pub unsafe fn window_pane_window(wp: *mut WindowPane) -> *mut Window {
    unsafe {
        (*wp).window
            .and_then(|id| window_from_id(id))
            .unwrap_or(null_mut())
    }
}

/// Set a `window_pane`'s owner window field from a `*mut Window` (possibly null).
#[inline]
pub unsafe fn window_pane_set_window(wp: *mut WindowPane, w: *mut Window) {
    unsafe {
        (*wp).window = if w.is_null() { None } else { Some(WindowId((*w).id)) };
    }
}

/// Resolve a window's active pane through the registry.
///
/// Returns null if the window has no active pane (None) or the pane's
/// allocation has been reclaimed.
#[inline]
pub unsafe fn window_active_pane(w: *mut Window) -> *mut WindowPane {
    unsafe {
        (*w).state.active
            .and_then(|id| pane_from_id(id))
            .unwrap_or(null_mut())
    }
}

/// Convert a `*mut WindowPane` (possibly null) to `Option<PaneId>`.
#[inline]
pub unsafe fn pane_id_from_ptr(wp: *mut WindowPane) -> Option<PaneId> {
    unsafe {
        if wp.is_null() { None } else { Some(PaneId((*wp).id)) }
    }
}

/// Resolve `Option<PaneId>` to a `*mut WindowPane`, returning null if None or
/// the allocation has been reclaimed.
#[inline]
pub unsafe fn pane_ptr_from_id(id: Option<PaneId>) -> *mut WindowPane {
    unsafe { id.and_then(|i| pane_from_id(i)).unwrap_or(null_mut()) }
}

/// Where pane `wp`'s status line is (`window_pane_get_pane_status`):
/// none for a zoomed pane whose mode hides it (panes-mode,
/// `HIDE_PANE_STATUS`), its window's for a tiled pane, and for a
/// floating pane see [`floating_pane_status`].
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn window_pane_get_pane_status(wp: *mut WindowPane) -> PaneStatus {
    unsafe {
        if let Some(wme) = (*wp).mode()
            && (*wme.mode).flags.intersects(WindowModeFlags::HIDE_PANE_STATUS)
            && (*wp).flags.intersects(WindowPaneFlags::PANE_ZOOMED)
        {
            return PaneStatus::Off;
        }
        let w = &*window_pane_window(wp);
        if !window_pane_is_floating(w, PaneId((*wp).id)) {
            return window_get_pane_status(w);
        }
        let status = options_get_number_as::<i64>(&*(*wp).options, "pane-border-status");
        floating_pane_status(window_pane_get_pane_lines(w, &*wp), status)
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
pub unsafe fn winlink_add(s: SessionId, idx: i32, w: *mut Window) -> Option<Winlink> {
    unsafe {
        let wid = WindowId((*w).id);
        let wl = with_links(|l| l.add(s, idx, wid))?;
        window_add_ref(w, "winlink_set_window");
        Some(wl)
    }
}

/// Removes a winlink and drops its window reference (`winlink_remove`).
/// The caller fires window-unlinked first if it should.
pub unsafe fn winlink_remove(wl: WinlinkId) {
    unsafe {
        let Some(wl) = with_links(|l| l.remove(wl)) else {
            return;
        };
        let w = winlink_window(wl);
        if !w.is_null() {
            window_remove_ref(w, "winlink_remove");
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

pub unsafe fn window_find_by_id_str(s: &str) -> *mut Window {
    unsafe {
        if !s.starts_with('@') {
            return null_mut();
        }

        let Ok(id) = strtonum_(&s[1..], 0, u32::MAX) else {
            return null_mut();
        };

        window_find_by_id(id)
    }
}

pub unsafe fn window_find_by_id(id: u32) -> *mut Window {
    unsafe {
        (*(&raw mut WINDOWS))
            .get(&id)
            .copied()
            .unwrap_or(null_mut())
    }
}

pub unsafe fn window_update_activity(w: NonNull<Window>) {
    unsafe {
        (*w.as_ptr()).activity_time = Timestamp::now();
        alerts_queue(w, WindowFlag::ACTIVITY);
    }
}

/// The pane `id` of a window's pane list, null for None. A window holds
/// only panes that exist, so a missing one is a bug and panics.
pub unsafe fn window_pane_ptr(id: Option<PaneId>) -> *mut WindowPane {
    let Some(id) = id else { return null_mut() };
    match unsafe { pane_from_id(id) } {
        Some(wp) => wp,
        None => panic!("%{} is in a window but gone", id.0),
    }
}

/// The panes of `w` in order. The IDs are copied first, so the caller
/// may change the list while it walks it (C's `TAILQ_FOREACH_SAFE`). A
/// pane taken out of the window before the walk reaches it is still
/// yielded, so a caller that removes other panes than the current one
/// must check each pane again.
pub unsafe fn window_panes(w: *const Window) -> impl Iterator<Item = *mut WindowPane> {
    unsafe { (*w).state.panes.ids().to_vec().into_iter().map(|id| window_pane_ptr(Some(id))) }
}

/// Create a new window.
///
/// Allocates the window in `WINDOW_REGISTRY`. The `Box` in the registry
/// provides a stable heap address, so the returned `*mut Window` is valid
/// for the lifetime of the registry entry.
pub unsafe fn window_create(sx: u32, sy: u32, mut xpixel: u32, mut ypixel: u32) -> *mut Window {
    if xpixel == 0 {
        xpixel = DEFAULT_XPIXEL;
    }
    if ypixel == 0 {
        ypixel = DEFAULT_YPIXEL;
    }
    unsafe {
        let mut boxed = Box::new(Window {
            id: 0,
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
        });
        let w: *mut Window = &mut *boxed;

        (*w).id = NEXT_WINDOW_ID.fetch_add(1, atomic::Ordering::Relaxed);
        let id = WindowId((*w).id);

        // Insert into the registry (owns the Box) and the alive set.
        let entry = (*(&raw mut WINDOW_REGISTRY)).entry(id).or_insert(boxed);
        let w_stable: *mut Window = &mut **entry;
        (*(&raw mut WINDOWS)).insert((*w_stable).id, w_stable);

        window_set_fill_cells(w_stable);
        (*w_stable).creation_time = Timestamp::now();
        window_update_activity(NonNull::new_unchecked(w_stable));

        log_debug!(
            "{}: @{} create {}x{} ({}x{})",
            "window_create",
            (*w_stable).id,
            sx,
            sy,
            (*w_stable).state.xpixel,
            (*w_stable).state.ypixel,
        );
        w_stable
    }
}

/// Free a window after its reference count drains.
///
/// Removes the window from `WINDOW_REGISTRY`, which drops the `Box<Window>`
/// and reclaims the allocation. Field cleanup that the old `free()` path did
/// (panes, layout, options, events) is performed first while the box is still
/// in the registry.
unsafe fn window_destroy(w: *mut Window) {
    unsafe {
        log_debug!(
            "window @{} destroyed ({} references)",
            (*w).id,
            (*w).references
        );

        window_unzoom(w, 0);
        (*(&raw mut WINDOWS)).remove(&(*w).id);

        (*w).state.layout = Layout::new();
        (*w).state.old_layout = None;

        menu_destroy(w);
        window_destroy_panes(w);

        // Drop timer handles to deregister from event loop.
        // (Also dropped automatically by Box drop below, but explicit is clearer.)
        (*w).name_event = None;
        (*w).alerts_timer = None;
        (*w).offset_timer = None;

        options_free((*w).options);

        // `name` is `Option<String>` and is dropped automatically by `Box`'s drop
        // when we remove the entry from `WINDOW_REGISTRY` below. Don't manually
        // drop it here because that would double-free.

        // Drop the Box from the registry. This deallocates the window.
        let _ = (*(&raw mut WINDOW_REGISTRY)).remove(&WindowId((*w).id));
    }
}

/// Whether an exited pane can be cleaned up: its process has exited and
/// everything it wrote has been read and piped. Output still waiting on
/// the pty must be read first, or the end of it is lost (upstream
/// 9e3653a6, which checks every pane, not only piped ones).
pub unsafe fn window_pane_destroy_ready(wp: &WindowPane) -> bool {
    let mut n = 0;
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

pub unsafe fn window_add_ref(w: *mut Window, from: &str) {
    unsafe {
        (*w).references += 1;
        log_debug!(
            "window_add_ref: @{} {from}, now {}",
            (*w).id,
            (*w).references,
        );
    }
}

pub unsafe fn window_remove_ref(w: *mut Window, from: &str) {
    unsafe {
        if (*w).references == 1 {
            events_fire_window("window-closed", w);
        }
        (*w).references -= 1;
        log_debug!(
            "window_remove_ref: @{} {from}, now {}",
            (*w).id,
            (*w).references,
        );

        if (*w).references == 0 {
            window_destroy(w);
        }
    }
}

/// Fires window-pane-changed, with the new and old active pane.
///
/// # Safety
/// `w` and `wp` must be valid, `lastwp` null or a valid pane.
unsafe fn window_fire_pane_changed(w: *mut Window, wp: *mut WindowPane, lastwp: *mut WindowPane) {
    unsafe {
        let mut payload = crate::events::payload_for_pane(wp);
        payload.set("window", crate::events::payload_window(w));
        payload.set("new_pane", crate::events::payload_pane(wp));
        if !lastwp.is_null() {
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
    wp: *mut WindowPane,
    old_w: *mut Window,
    old_idx: i32,
    new_w: *mut Window,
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
pub unsafe fn window_set_name(w: *mut Window, new_name: &[u8], untrusted: bool) {
    unsafe {
        let Some(name) = clean_name::clean_name(new_name, untrusted) else {
            return;
        };
        let last = (*w).name.replace(name);
        let mut payload = crate::events::payload_for_window(w);
        payload.set_string("old_name", last.unwrap_or_default());
        payload.set_string("new_name", (*w).name.as_deref().unwrap_or(""));
        crate::events::events_fire("window-renamed", payload, null_mut());
    }
}

pub unsafe fn window_resize(w: *mut Window, sx: u32, sy: u32, mut xpixel: i32, mut ypixel: i32) {
    if xpixel == 0 {
        xpixel = DEFAULT_XPIXEL as i32;
    }
    if ypixel == 0 {
        ypixel = DEFAULT_YPIXEL as i32;
    }

    unsafe {
        log_debug!(
            "{}: @{} resize {}x{} ({}x{})",
            "window_resize",
            (*w).id,
            sx,
            sy,
            if xpixel == -1 {
                (*w).state.xpixel
            } else {
                xpixel as u32
            },
            if ypixel == -1 {
                (*w).state.ypixel
            } else {
                ypixel as u32
            },
        );

        (*w).state.resize(
            sx,
            sy,
            u32::try_from(xpixel).ok(),
            u32::try_from(ypixel).ok(),
        );
        if (*w).menu.is_some() {
            menu_resize(&mut *w);
            server_redraw_window(w);
        }
        redraw_invalidate_scene(&*w);
    }
}

pub unsafe fn window_pane_send_resize(wp: *mut WindowPane, sx: u32, sy: u32) {
    unsafe {
        let w = window_pane_window(wp);

        if (*wp).fd == -1 {
            return;
        }

        log_debug!(
            "{}: %%{} resize to {},{}",
            "window_pane_send_resize",
            (*wp).id,
            sx,
            sy,
        );

        let (ws_col, ws_row) = (sx as u16, sy as u16);
        // C multiplies in unsigned int and keeps the low 16 bits.
        let ws = winsize {
            ws_col,
            ws_row,
            ws_xpixel: (*w).state.xpixel.wrapping_mul(u32::from(ws_col)) as u16,
            ws_ypixel: (*w).state.ypixel.wrapping_mul(u32::from(ws_row)) as u16,
        };

        // TODO sun ifdef

        if ioctl((*wp).fd, TIOCSWINSZ, &ws) == -1 {
            fatal("ioctl failed");
        }
    }
}

/// Whether `wp` is one of the panes of `w` (false for None).
pub fn window_has_pane(w: &Window, wp: Option<PaneId>) -> bool {
    wp.is_some_and(|id| w.state.panes.contains(id))
}

pub unsafe fn window_update_focus(w: *mut Window) {
    unsafe {
        if !w.is_null() {
            log_debug!("{}: @{}", "window_update_focus", (*w).id);
            window_pane_update_focus(window_active_pane(w));
        }
    }
}

pub unsafe fn window_pane_update_focus(wp: *mut WindowPane) {
    unsafe {
        let mut focused = false;

        if !wp.is_null() && !(*wp).flags.intersects(WindowPaneFlags::PANE_EXITED) {
            if wp != window_active_pane(window_pane_window(wp)) {
                focused = false;
            } else {
                for c in clients_iter() {
                    if !client_get_session(c).is_null()
                        && (*client_get_session(c)).attached != 0
                        && (*c).flags.intersects(ClientFlag::FOCUSED)
                        && winlink_window((*client_get_session(c)).curw_id()) == window_pane_window(wp)
                        && (*window_pane_window(wp)).menu.is_none()
                        // A popup takes the focus (3.8). display-panes
                        // is a mode there, not an overlay, and does not.
                        && !matches!((*c).overlay, Some(ClientOverlay::Popup(_)))
                    {
                        focused = true;
                        break;
                    }
                }
            }
            if !focused && (*wp).flags.intersects(WindowPaneFlags::PANE_FOCUSED) {
                log_debug!("{}: %%{} focus out", "window_pane_update_focus", (*wp).id);
                if (*wp).term.base.mode.intersects(ModeFlag::MODE_FOCUSON) {
                    (*wp).event_output.add(b"\x1b[O");
                    window_pane_arm_write(wp);
                }
                events_fire_pane("pane-focus-out", wp);
                (*wp).flags &= !WindowPaneFlags::PANE_FOCUSED;
            } else if focused && !(*wp).flags.intersects(WindowPaneFlags::PANE_FOCUSED) {
                log_debug!("{}: %%{} focus in", "window_pane_update_focus", (*wp).id);
                if (*wp).term.base.mode.intersects(ModeFlag::MODE_FOCUSON) {
                    (*wp).event_output.add(b"\x1b[I");
                    window_pane_arm_write(wp);
                }
                events_fire_pane("pane-focus-in", wp);
                (*wp).flags |= WindowPaneFlags::PANE_FOCUSED;
            } else {
                log_debug!(
                    "{}: %%{} focus unchanged",
                    "window_pane_update_focus",
                    (*wp).id,
                );
            }
        }
    }
}

/// Makes `wp` the active pane of `w` (`WindowState::set_active`, then
/// what it sets off). Returns 1 when the active pane changed.
pub unsafe fn window_set_active_pane(w: *mut Window, wp: *mut WindowPane, notify: i32) -> i32 {
    unsafe {
        log_debug!("{}: pane %%{}", "window_set_active_pane", (*wp).id);
        let events = (*w).state.set_active(PaneId((*wp).id), notify != 0);
        if events.is_empty() {
            return 0;
        }
        window_apply(w, events);
    }
    1
}

/// Carries out what a change of a window's state set off, in order
/// (as `links_apply` does for links).
pub unsafe fn window_apply(w: *mut Window, events: Vec<WindowEvent>) {
    static NEXT_ACTIVE_POINT: AtomicU32 = AtomicU32::new(0);
    unsafe {
        for event in events {
            match event {
                WindowEvent::LeaveOtherStack(pane) => {
                    for other in windows_iter() {
                        if other != w && (*other).state.panes.stack_remove(pane) {
                            break;
                        }
                    }
                }
                WindowEvent::ActiveChanged { active, last, notify } => {
                    let wp = window_pane_ptr(Some(active));
                    let lastwp = window_pane_ptr(last);
                    (*wp).active_point = NEXT_ACTIVE_POINT.fetch_add(1, atomic::Ordering::Relaxed);
                    (*wp).flags |= WindowPaneFlags::PANE_CHANGED;

                    if options_get_number_as::<i64>(&*GLOBAL_OPTIONS, "focus-events") != 0 {
                        window_pane_update_focus(lastwp);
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
                    let wp = window_pane_ptr(Some(active));
                    (*wp).flags |= WindowPaneFlags::PANE_CHANGED;
                    window_fire_pane_changed(w, wp, window_pane_ptr(Some(lost)));
                    window_update_focus(w);
                }
                WindowEvent::Zoomed { pane, layout } => {
                    let wp = window_pane_ptr(Some(pane));
                    (*wp).flags |= WindowPaneFlags::PANE_ZOOMED;
                    layout_apply(w, layout);
                    events_fire_window("window-zoomed", w);
                    events_fire_window("window-layout-changed", w);
                    redraw_invalidate_scene(&*w);
                }
                WindowEvent::PanesMoved(pairs) => {
                    // Every place as it was before any pane moved.
                    let places: Vec<(i32, i32, u32, u32)> = pairs
                        .iter()
                        .map(|&(_, from)| {
                            let from = window_pane_ptr(Some(from));
                            ((*from).xoff, (*from).yoff, (*from).sx, (*from).sy)
                        })
                        .collect();
                    for (&(pane, _), (xoff, yoff, sx, sy)) in pairs.iter().zip(places) {
                        let wp = window_pane_ptr(Some(pane));
                        (*wp).xoff = xoff;
                        (*wp).yoff = yoff;
                        window_pane_resize(wp, sx, sy);
                    }
                }
                WindowEvent::Layout(layout) => layout_apply(w, layout),
                WindowEvent::Unzoomed { layout, notify } => {
                    for wp in window_panes(w) {
                        (*wp).flags &= !WindowPaneFlags::PANE_ZOOMED;
                    }
                    layout_apply(w, layout);
                    if notify {
                        events_fire_window("window-unzoomed", w);
                        events_fire_window("window-layout-changed", w);
                    }
                    redraw_invalidate_scene(&*w);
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

pub unsafe fn window_redraw_active_switch(w: *mut Window, mut wp: *mut WindowPane) {
    unsafe {
        if (*w).state.modal.is_some_and(|m| m.0 != (*wp).id) {
            return;
        }
        if wp == window_active_pane(w) {
            return;
        }

        loop {
            // If the active and inactive styles or palettes are different,
            // need to redraw the panes.
            let gc1 = &raw mut (*wp).cached_gc;
            let gc2 = &raw mut (*wp).cached_active_gc;
            if !grid_cells_look_equal(&*gc1, &*gc2) || (*wp).cached_dim != (*wp).cached_active_dim {
                (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
            } else {
                let mut c1 = window_pane_get_palette(ptr_to_ref(wp), (*gc1).fg.raw());
                let mut c2 = window_pane_get_palette(ptr_to_ref(wp), (*gc2).fg.raw());
                if c1 != c2 {
                    (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
                } else {
                    c1 = window_pane_get_palette(ptr_to_ref(wp), (*gc1).bg.raw());
                    c2 = window_pane_get_palette(ptr_to_ref(wp), (*gc2).bg.raw());
                    if c1 != c2 {
                        (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
                    }
                }
            }
            if wp == window_active_pane(w) {
                break;
            }
            // A floating pane comes to the top.
            let id = PaneId((*wp).id);
            if window_pane_is_floating(&*w, id) {
                (*w).state.panes.z_push_front(id);
                (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
                redraw_invalidate_scene(&*w);
            }
            wp = window_active_pane(w);
        }
    }
}

/// The pane at `x`, `y` of window `w` with its borders, floating panes
/// first (`window_get_active_at`). Null when there is none.
pub unsafe fn window_get_active_at(w: &Window, x: u32, y: u32) -> *mut WindowPane {
    unsafe {
        let geometry = window_geometry(std::ptr::from_ref(w).cast_mut());
        let id = match w.state.modal {
            Some(modal) => geometry.modal_at(modal.0, x, y),
            None => geometry.active_at(x, y, window_get_pane_status(w)),
        };
        pane_ptr_from_id(id.map(PaneId))
    }
}

pub unsafe fn window_find_string(w: &Window, s: &str) -> *mut WindowPane {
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
            return null_mut();
        }

        window_get_active_at(w, x, y)
    }
}

/// The panes of `w` that float over a zoom (`PANE_FLOATOVERZOOM`).
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn window_over_zoom_panes(w: *mut Window) -> Vec<PaneId> {
    unsafe {
        window_panes(w)
            .filter(|&wp| (*wp).flags.intersects(WindowPaneFlags::PANE_FLOATOVERZOOM))
            .map(|wp| PaneId((*wp).id))
            .collect()
    }
}

/// Whether the active pane of `w` floats over its zoom
/// (`window_active_pane_is_over_zoom`).
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn window_active_pane_is_over_zoom(w: *mut Window) -> bool {
    unsafe { (*w).state.active_is_over_zoom(&window_over_zoom_panes(w)) }
}

/// Zooms `wp` (`WindowState::zoom`). Returns -1 when the window is
/// zoomed already or has one pane.
pub unsafe fn window_zoom(wp: *mut WindowPane) -> i32 {
    unsafe {
        let w = window_pane_window(wp);
        let over = window_over_zoom_panes(w);
        match (*w).state.zoom(PaneId((*wp).id), &over) {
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
pub unsafe fn window_unzoom(w: *mut Window, notify: i32) -> i32 {
    unsafe {
        match (*w).state.unzoom(notify != 0) {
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
pub unsafe fn window_push_zoom(w: *mut Window, always: bool, flag: bool) -> bool {
    unsafe {
        log_debug!(
            "{}: @{} {}",
            "window_push_zoom",
            (*w).id,
            (flag && (*w).state.zoomed) as i32,
        );
        let events = (*w).state.push_zoom(always, flag);
        let unzoomed = events.is_some();
        window_apply(w, events.unwrap_or_default());
        unzoomed
    }
}

/// Zooms `w` again after [`window_push_zoom`] when it asked for that
/// (`WindowState::pop_zoom`). True when it zoomed.
pub unsafe fn window_pop_zoom(w: *mut Window) -> bool {
    unsafe {
        log_debug!(
            "{}: @{} {}",
            "window_pop_zoom",
            (*w).id,
            (*w).state.was_zoomed as i32,
        );
        let over = window_over_zoom_panes(w);
        let events = (*w).state.pop_zoom(&over);
        let zoomed = events.is_some();
        window_apply(w, events.unwrap_or_default());
        zoomed
    }
}

/// Makes a pane for `w` and puts it in the list beside `other` (the
/// active pane when null), as `WindowState::add_pane` decides.
pub unsafe fn window_add_pane(
    w: *mut Window,
    other: *mut WindowPane,
    hlimit: u32,
    flags: SpawnFlags,
) -> *mut WindowPane {
    let func = "window_add_pane";
    unsafe {
        let wp = window_pane_create(w, (*w).state.sx, (*w).state.sy, hlimit);
        if (*w).state.panes.is_empty() {
            log_debug!("{}: @{} at start", func, (*w).id);
        } else if flags.intersects(SPAWN_BEFORE) {
            log_debug!("{}: @{} before %%{}", func, (*w).id, (*wp).id);
        } else {
            log_debug!("{}: @{} after %%{}", func, (*w).id, (*wp).id);
        }
        (*w).state.add_pane(
            PaneId((*wp).id),
            pane_id_from_ptr(other),
            flags.intersects(SPAWN_BEFORE),
            flags.intersects(SPAWN_FULLSIZE),
            flags.intersects(SPAWN_FLOATING),
        );
        redraw_invalidate_scene(&*w);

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
pub unsafe fn window_take_pane(w: *mut Window, wp: *mut WindowPane, lose: bool) {
    unsafe {
        let pane = PaneId((*wp).id);
        log_debug!("{}: @{} pane %%{}", "window_take_pane", (*w).id, pane.0);
        server_client_remove_pane(pane.0);
        if lose && MARKED_PANE.wp == Some(pane) {
            server_clear_marked();
        }
        let status = window_get_pane_status(&*w);
        window_apply(w, (*w).state.take_pane(pane, lose, status));
        redraw_invalidate_scene(&*w);
    }
}

/// Takes pane `wp` out of `w` and destroys it: kill-pane, a pane that
/// exited, a pane that did not start.
///
/// # Safety
/// `wp` must be a valid pane of the valid window `w`.
pub unsafe fn window_remove_pane(w: *mut Window, wp: *mut WindowPane) {
    unsafe {
        window_take_pane(w, wp, true);
        window_pane_destroy(wp);
    }
}

pub unsafe fn window_pane_at_index(w: &Window, idx: u32) -> *mut WindowPane {
    unsafe {
        let base: u32 = options_get_number_as::<u32>(&*w.options, "pane-base-index");
        window_pane_ptr(w.state.panes.at_index(idx, base))
    }
}

pub unsafe fn window_pane_next_by_number(
    w: *mut Window,
    wp: *mut WindowPane,
    n: u32,
) -> *mut WindowPane {
    unsafe { window_pane_ptr(Some((*w).state.panes.next_by(PaneId((*wp).id), n))) }
}

pub unsafe fn window_pane_previous_by_number(
    w: *mut Window,
    wp: *mut WindowPane,
    n: u32,
) -> *mut WindowPane {
    unsafe { window_pane_ptr(Some((*w).state.panes.prev_by(PaneId((*wp).id), n))) }
}

/// The index of pane `wp` in its window, counted from `pane-base-index`,
/// or None if the window does not have it.
pub unsafe fn window_pane_index(wp: *mut WindowPane) -> Option<u32> {
    unsafe {
        let w = window_pane_window(wp);

        let base = options_get_number_as::<u32>(&*(*w).options, "pane-base-index");
        (*w).state.panes.index(PaneId((*wp).id), base)
    }
}

pub fn window_count_panes(w: &Window) -> u32 {
    w.state.panes.len() as u32
}

pub unsafe fn window_destroy_panes(w: *mut Window) {
    unsafe {
        // From the first, as 3.8. Destroying a pane does not look at the
        // others, so the order is not seen.
        for id in (*w).state.panes.take_all() {
            window_pane_destroy(window_pane_ptr(Some(id)));
        }
    }
}

pub unsafe fn window_pane_find_by_id_str(s: &str) -> *mut WindowPane {
    unsafe {
        if !s.starts_with('%') {
            return null_mut();
        }

        match strtonum_(&s[1..], 0, u32::MAX) {
            Ok(id) => window_pane_find_by_id(id),
            Err(_errstr) => null_mut(),
        }
    }
}

pub unsafe fn window_pane_find_by_id(id: u32) -> *mut WindowPane {
    unsafe {
        (*(&raw mut ALL_WINDOW_PANES))
            .get(&id)
            .copied()
            .unwrap_or(null_mut())
    }
}

/// Create a new `window_pane`.
///
/// Allocates the pane in `PANE_REGISTRY`. The `Box` in the registry
/// provides a stable heap address, so the returned `*mut WindowPane`
/// is valid for the lifetime of the registry entry.
pub unsafe fn window_pane_create(
    w: *mut Window,
    sx: u32,
    sy: u32,
    hlimit: u32,
) -> *mut WindowPane {
    unsafe {
        let options = options_create((*w).options);
        let mut palette = colour_palette_init();
        colour_palette_from_option(Some(&mut palette), options);
        let boxed = Box::new(WindowPane {
            id: NEXT_WINDOW_PANE_ID.fetch_add(1, atomic::Ordering::Relaxed),
            active_point: 0,
            window: (!w.is_null()).then(|| WindowId((*w).id)),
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
            screen: null_mut(),
            term: PaneTerminal {
                base: Screen::new(sx, sy, hlimit),
                palette,
                parser: InputParser::new(),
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
        });
        let pid = PaneId(boxed.id);

        // Insert into the registry (owns the Box) and the alive set.
        let entry = (*(&raw mut PANE_REGISTRY)).entry(pid).or_insert(boxed);
        let wp: *mut WindowPane = &mut **entry;
        (*(&raw mut ALL_WINDOW_PANES)).insert((*wp).id, wp);

        // The pane's screen points into the pane, so it is set once the
        // pane has its place in the registry.
        (*wp).screen = &raw mut (*wp).term.base;
        window_pane_default_cursor(wp);

        std::ptr::write(&raw mut (*wp).status_screen, Screen::new(1, 1, 0));

        if let Some(host) = host_name() {
            (*wp).term.base.set_title(&host, false);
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
    // SAFETY: a client the registry finds is live.
    unsafe {
        if let Some(c) = client.and_then(|id| client_from_id(id))
            && (*c).session.is_none()
        {
            (*c).retval = retval;
        }
    }
    cmdq_continue(item);
}

unsafe fn window_pane_destroy(wp: *mut WindowPane) {
    unsafe {
        window_pane_wait_finish(&mut *wp);
        crate::spawn::spawn_editor_finish(&mut *wp);
        // Closed without pane-prompt-closed, the pane is going.
        prompt::window_pane_remove_prompt(wp, false);
        window_pane_clear_modes(wp);
        (*wp).term.sync_dirty.clear();
        // `searchstr` is `Option<String>`, dropped automatically by Box drop.

        if (*wp).fd != -1 {
            #[cfg(feature = "utempter")]
            {
                utempter_remove_record((*wp).fd);
            }
            (*wp).event_read = None;
            (*wp).event_write = None;
            close((*wp).fd);
        }
        input_free_pane(wp);

        // The screens are dropped with the pane, when it leaves the
        // registry below.

        if (*wp).pipe_fd != -1 {
            (*wp).pipe_read = None;
            (*wp).pipe_write = None;
            close((*wp).pipe_fd);
        }

        (*wp).resize_timer = None;
        (*wp).sync_timer = None;
        (*wp).input_timer = None;
        (*wp).resize_queue.clear();

        (*(&raw mut ALL_WINDOW_PANES)).remove(&(*wp).id);

        options_free((*wp).options);
        // `cwd` and `shell` are `Option<PathBuf>` and are dropped automatically
        // by Box drop when we remove from PANE_REGISTRY below.
        colour_palette_free(Some(&mut (*wp).term.palette));

        // Drop the Box from the registry. This deallocates the pane.
        let _ = (*(&raw mut PANE_REGISTRY)).remove(&PaneId((*wp).id));
    }
}

/// Read callback: reads PTY data into `event_input`, forwards to pipe and
/// control clients, then parses via the input state machine.
/// The read `IoHandle` stays registered. `server_client_check_pane_buffer`
/// drops it when no client can take more data and arms it again later.
unsafe fn window_pane_read_fire(pid: PaneId) {
    unsafe {
        let Some(wp) = pane_from_id(pid) else { return };
        let n = (*wp).event_input.read_from_fd((*wp).fd, 4096);
        if n <= 0 {
            if n < 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock
            {
                return;
            }
            // EOF or error on the PTY.
            log_debug!("%%{} error", (*wp).id);
            (*wp).flags |= WindowPaneFlags::PANE_EXITED;
            if window_pane_destroy_ready(&*wp) {
                server_destroy_pane(wp, 1);
            }
            return;
        }

        let size = (*wp).event_input.len();

        if (*wp).pipe_fd != -1 {
            let pane = &mut *wp;
            let new_size = pane.new_data(pane.pipe_offset).len();
            if new_size > 0 {
                let used = pane.pipe_offset.used - pane.base_offset;
                pane.pipe_output.add(&pane.event_input.as_slice()[used..]);
                // Arm the pipe write IoHandle if not already registered.
                if (*wp).pipe_write.is_none() {
                    let pipe_pid = pid;
                    (*wp).pipe_write = io_register(
                        (*wp).pipe_fd,
                        EV_WRITE,
                        Box::new(move |_fd, _events| {
                            pane_pipe_write_fire(pipe_pid);
                        }),
                    );
                }
                (*wp).pipe_offset = (*wp).used_data((*wp).pipe_offset, new_size);
            }
        }

        log_debug!("%%{} has {} bytes", (*wp).id, size);
        for c in clients_iter() {
            if !client_get_session(c).is_null() && (*c).flags.intersects(ClientFlag::CONTROL) {
                control_write_output(c, wp);
            }
        }
        input_parse_pane(wp);
        // Arm write if input_parse generated any reply data (e.g. terminal queries).
        if !(*wp).event_output.is_empty() {
            window_pane_arm_write(wp);
        }
        // The read event stays registered, as C's bufferevent stays
        // enabled. server_client_check_pane_buffer runs before the next
        // turn of the event loop and drops it when no client can take
        // more data. Dropping it here cost five system calls per read.
    }
}

/// Arm the read `IoHandle` for a pane's PTY fd.
pub unsafe fn window_pane_arm_read(wp: *mut WindowPane) {
    unsafe {
        if (*wp).event_read.is_none() && (*wp).fd >= 0 {
            let pid = PaneId((*wp).id);
            (*wp).event_read = io_register(
                (*wp).fd,
                EV_READ,
                Box::new(move |_fd, _events| window_pane_read_fire(pid)),
            );
        }
    }
}

/// Write data to a pane's PTY output buffer and arm the write `IoHandle`.
/// Drop-in replacement for `bufferevent_write((*wp).event, data, size)`.
pub unsafe fn window_pane_write_to_pty(wp: *mut WindowPane, data: *const c_void, size: usize) {
    unsafe {
        let slice = std::slice::from_raw_parts(data.cast::<u8>(), size);
        (*wp).event_output.add(slice);
        window_pane_arm_write(wp);
    }
}

/// Arm the write `IoHandle` for a pane's PTY fd.
pub unsafe fn window_pane_arm_write(wp: *mut WindowPane) {
    unsafe {
        if (*wp).event_write.is_none() && (*wp).fd >= 0 {
            let pid = PaneId((*wp).id);
            (*wp).event_write = io_register(
                (*wp).fd,
                EV_WRITE,
                Box::new(move |_fd, _events| window_pane_write_fire(pid)),
            );
        }
    }
}

/// Write callback: drains `event_output` to the PTY fd.
unsafe fn window_pane_write_fire(pid: PaneId) {
    unsafe {
        let Some(wp) = pane_from_id(pid) else { return };

        if !(*wp).event_output.is_empty() {
            let n = (*wp).event_output.write_to_fd((*wp).fd);
            if n < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock {
                    return;
                }
                // Write error, so treat it as pane exit.
                (*wp).flags |= WindowPaneFlags::PANE_EXITED;
                if window_pane_destroy_ready(&*wp) {
                    server_destroy_pane(wp, 1);
                }
                return;
            }
        }

        if (*wp).event_output.is_empty() {
            (*wp).event_write = None;
        }
    }
}

pub unsafe fn window_pane_set_event(wp: *mut WindowPane) {
    unsafe {
        setblocking((*wp).fd, 0);

        input_init_pane(wp);

        // Arm read. Write is armed on demand.
        window_pane_arm_read(wp);
    }
}

pub unsafe fn window_pane_resize(wp: *mut WindowPane, sx: u32, sy: u32) {
    unsafe {
        if sx == (*wp).sx && sy == (*wp).sy {
            return;
        }

        screen_write_stop_sync(wp);

        (*wp).resize_queue.push(WindowPaneResize {
            sx,
            sy,
            osx: (*wp).sx,
            osy: (*wp).sy,
        });

        (*wp).sx = sx;
        (*wp).sy = sy;

        log_debug!(
            "{}: %%{} resize {}x{}",
            "window_pane_resize",
            (*wp).id,
            sx,
            sy,
        );
        let reflow = (*wp).term.base.saved_grid.is_none();
        (*wp).term.base.resize(sx, sy, reflow);

        if let Some(wme) = NonNull::new((*wp).mode_ptr()) {
            ((*(*wme.as_ptr()).mode).resize)(wme, sx, sy);
        }

        let (osx, osy) = (*wp).resize_queue.last().map_or((sx, sy), |r| (r.osx, r.osy));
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
    wp: *mut WindowPane,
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
    wp: *mut WindowPane,
    swp: *mut WindowPane,
    mode: *const WindowMode,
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
/// `wp` must be a valid pane, `swp`, `fs` and `args` valid or null.
pub unsafe fn window_pane_set_mode_with(
    wp: *mut WindowPane,
    swp: *mut WindowPane,
    mode: *const WindowMode,
    fs: *mut CmdFindState,
    args: Option<&Args>,
    start: Option<Box<dyn std::any::Any>>,
) -> i32 {
    unsafe {
        if (*wp).mode().is_some_and(|wme| std::ptr::eq(wme.mode, mode)) {
            return 1;
        }
        // A mode that does not stack (panes-mode) is left first. When it
        // was started with -k that kills the pane, and 3.8 goes on with
        // the freed pane: here nothing starts.
        if let Some(first) = (*wp).mode()
            && (*first.mode).flags.intersects(WindowModeFlags::NO_STACK)
            && window_pane_reset_mode(wp)
        {
            return 1;
        }
        let oname = (*wp).mode().map(|wme| (*wme.mode).name);

        let wme;
        if let Some(idx) = (*wp).modes.iter().position(|wme| std::ptr::eq(wme.mode, mode)) {
            let found = (*wp).modes.remove(idx);
            (*wp).modes.insert(0, found);
            wme = (*wp).mode_ptr();
        } else {
            let id = ModeId::next();
            (*wp).modes.insert(0, Box::new(WindowModeEntry {
                id,
                wp: pane_id_from_ptr(wp),
                swp: pane_id_from_ptr(swp),
                mode,
                data: null_mut(),
                screen: null_mut(),
                prefix: 1,
                kill: false,
                start,
            }));
            wme = (*wp).mode_ptr();
            (*wme).screen = ((*(*wme).mode).init)(NonNull::new_unchecked(wme), fs, args);
            if (*wme).screen.is_null() {
                // The mode did not start (3.8): nothing was set up to free.
                (*wp).modes.retain(|wme| wme.id != id);
                return 1;
            }
        }

        (*wme).kill = args.is_some_and(|a| args_has(a, 'k'));
        (*wp).screen = (*wme).screen;
        (*wp).flags |= WindowPaneFlags::PANE_REDRAW | WindowPaneFlags::PANE_CHANGED;

        server_redraw_window_borders(window_pane_window(wp));
        server_status_window(window_pane_window(wp));
        let name = (*mode).name;
        window_fire_pane_mode_changed("pane-mode-entered", wp, oname, Some(name), true);
        window_fire_pane_mode_changed("pane-mode-changed", wp, oname, Some(name), true);

        0
    }
}

/// Leaves the pane's first mode and shows the next one, if any. When
/// the mode was started with -k the pane is killed after it and true
/// returned: the caller must not use `wp` again.
pub unsafe fn window_pane_reset_mode(wp: *mut WindowPane) -> bool {
    let func = "window_pane_reset_mode";
    unsafe {
        if (*wp).modes.is_empty() {
            return false;
        }

        let mut wme = (*wp).modes.remove(0);
        let previous = (*wme.mode).name;
        let kill = wme.kill;
        ((*wme.mode).free)(NonNull::from(&mut *wme));
        drop(wme);

        if let Some(next) = NonNull::new((*wp).mode_ptr()) {
            log_debug!("{}: next mode is {}", func, (*(*next.as_ptr()).mode).name);
            (*wp).screen = (*next.as_ptr()).screen;
            ((*(*next.as_ptr()).mode).resize)(next, (*wp).sx, (*wp).sy);
        } else {
            (*wp).flags &= !WindowPaneFlags::PANE_UNSEENCHANGES;
            log_debug!("{}: no next mode", func);
            (*wp).screen = &raw mut (*wp).term.base;
        }
        (*wp).flags |= WindowPaneFlags::PANE_REDRAW | WindowPaneFlags::PANE_CHANGED;

        server_redraw_window_borders(window_pane_window(wp));
        server_status_window(window_pane_window(wp));
        let current = (*wp).mode().map(|wme| (*wme.mode).name);
        window_fire_pane_mode_changed("pane-mode-exited", wp, Some(previous), current, false);
        window_fire_pane_mode_changed("pane-mode-changed", wp, Some(previous), current, false);

        if kill {
            server_kill_pane(wp);
        }
        kill
    }
}

/// Leaves every mode of the pane, and stops when one started with -k
/// killed it (3.8 goes on with the freed pane).
pub unsafe fn window_pane_reset_mode_all(wp: *mut WindowPane) {
    unsafe {
        while !(*wp).modes.is_empty() {
            if window_pane_reset_mode(wp) {
                return;
            }
        }
    }
}

/// Leaves every mode of a pane that is going away or starts again,
/// without killing it for a mode started with -k. 3.8 kills it there
/// and crashes on a respawn.
pub unsafe fn window_pane_clear_modes(wp: *mut WindowPane) {
    unsafe {
        for wme in &mut (*wp).modes {
            wme.kill = false;
        }
        window_pane_reset_mode_all(wp);
    }
}

unsafe fn window_pane_copy_key(wp: *mut WindowPane, key: KeyCode) {
    unsafe {
        for loop_ in window_panes(window_pane_window(wp)) {
            if loop_ != wp
                && (*loop_).modes.is_empty()
                && (*loop_).fd != -1
                && !(*loop_).flags.intersects(WindowPaneFlags::PANE_INPUTOFF)
                && window_pane_visible(loop_)
                && options_get_number_id((*loop_).options, option_id!("synchronize-panes")) != 0
            {
                input_key_pane(loop_, key, None);
            }
        }
    }
}

/// Write pasted bytes to the other synchronized panes of the window.
unsafe fn window_pane_copy_paste(wp: *mut WindowPane, buf: &[u8]) {
    unsafe {
        for loop_ in window_panes(window_pane_window(wp)) {
            if loop_ != wp
                && (*loop_).modes.is_empty()
                && (*loop_).fd != -1
                && !(*loop_).flags.intersects(WindowPaneFlags::PANE_INPUTOFF)
                && window_pane_visible(loop_)
                && options_get_number_id((*loop_).options, option_id!("synchronize-panes")) != 0
            {
                (*loop_).event_output.add(buf);
            }
        }
    }
}

/// Write pasted bytes to the pane exactly as the terminal sent them,
/// without key processing. The bracketed paste start and end sequences
/// only go to a pane that turned bracketed paste on. Panes in a mode get
/// nothing, like C tmux.
pub unsafe fn window_pane_paste(wp: *mut WindowPane, key: KeyCode, buf: &[u8]) {
    unsafe {
        if !(*wp).modes.is_empty() {
            return;
        }
        if (*wp).fd == -1 || (*wp).flags.intersects(WindowPaneFlags::PANE_INPUTOFF) {
            return;
        }
        let k = key & KEYC_MASK_KEY;
        if (k == Keyc::PasteStart as u64 || k == Keyc::PasteEnd as u64)
            && !(*(*wp).screen).mode.intersects(ModeFlag::MODE_BRACKETPASTE)
        {
            return;
        }
        (*wp).event_output.add(buf);
        if options_get_number_id((*wp).options, option_id!("synchronize-panes")) != 0 {
            window_pane_copy_paste(wp, buf);
        }
    }
}

pub unsafe fn window_pane_key(
    wp: *mut WindowPane,
    c: *mut Client,
    s: *mut Session,
    wl: Option<WinlinkId>,
    mut key: KeyCode,
    m: Option<&MouseEvent>,
) -> i32 {
    if KEYC_IS_MOUSE(key) && m.is_none() {
        return -1;
    }
    unsafe {
        if let Some(wme) = NonNull::new((*wp).mode_ptr())
            && let Some(key_fn) = (*(*wme.as_ptr()).mode).key
            && !c.is_null()
        {
            key &= !KEYC_MASK_FLAGS;
            key_fn(wme, c, s, wl, key, m);
            return 0;
        }

        if (*wp).fd == -1 || (*wp).flags.intersects(WindowPaneFlags::PANE_INPUTOFF) {
            return 0;
        }

        if input_key_pane(wp, key, m) != 0 {
            return -1;
        }

        if KEYC_IS_MOUSE(key) {
            return 0;
        }
        if options_get_number_id((*wp).options, option_id!("synchronize-panes")) != 0 {
            window_pane_copy_key(wp, key);
        }
    }

    0
}

pub unsafe fn window_pane_visible(wp: *const WindowPane) -> bool {
    unsafe {
        // While zoomed the panes shown are those with a cell
        // (`window_pane_is_visible`).
        let w = window_pane_window(wp.cast_mut());
        (*w).state.is_visible(PaneId((*wp).id))
    }
}

/// The background colour behind a pane: what a control client gave, the
/// pane's style, or the terminal's own colour of an attached client. -1
/// when none is known.
pub unsafe fn window_pane_get_bg(wp: *mut WindowPane) -> i32 {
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
pub unsafe fn window_get_bg_client(wp: *mut WindowPane) -> i32 {
    unsafe {
        let w = window_pane_window(wp);

        for loop_ in clients_iter() {
            if (*loop_).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
                continue;
            }
            if client_get_session(loop_).is_null() || !session_has(client_get_session(loop_), &*w) {
                continue;
            }
            if (*loop_).tty_bg() == -1 {
                continue;
            }
            return (*loop_).tty_bg();
        }
        -1
    }
}

/// If any control mode client exists that has provided a bg color, return it.
/// Otherwise, return -1.
pub unsafe fn window_pane_get_bg_control_client(wp: *mut WindowPane) -> i32 {
    unsafe {
        if (*wp).control_bg == -1 {
            return -1;
        }

        if clients_iter().any(|c| (*c).flags.intersects(ClientFlag::CONTROL)) {
            return (*wp).control_bg;
        }
    }

    -1
}

/// Get a client with a foreground for the pane. There isn't much to choose
/// between them so just use the first.
pub unsafe fn window_pane_get_fg(wp: *mut WindowPane) -> i32 {
    unsafe {
        let w = window_pane_window(wp);
        for loop_ in clients_iter() {
            if (*loop_).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
                continue;
            }
            if client_get_session(loop_).is_null() || !session_has(client_get_session(loop_), &*w) {
                continue;
            }
            if (*loop_).tty_fg() == -1 {
                continue;
            }
            return (*loop_).tty_fg();
        }

        -1
    }
}

/// If any control mode client exists that has provided a fg color, return it.
/// Otherwise, return -1.
pub unsafe fn window_pane_get_fg_control_client(wp: *mut WindowPane) -> i32 {
    unsafe {
        if (*wp).control_fg == -1 {
            return -1;
        }

        if clients_iter().any(|c| (*c).flags.intersects(ClientFlag::CONTROL)) {
            return (*wp).control_fg;
        }
    }
    -1
}

/// Whether the colours behind a pane are dark or light, guessed from
/// its background colour. tmux 3.8 asks the attached terminals first,
/// which report their own theme. tmux-rs does not read those reports
/// yet (Track 3, themes).
pub unsafe fn window_pane_get_theme(wp: *mut WindowPane) -> colour::ClientTheme {
    unsafe {
        if wp.is_null() {
            return colour::ClientTheme::Unknown;
        }
        let w = window_pane_window(wp);

        // A theme reported by an attached client showing the window wins:
        // the terminal knows its own light or dark mode.
        let (mut found_light, mut found_dark) = (false, false);
        for c in clients_iter() {
            if (*c).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
                continue;
            }
            let s = client_get_session(c);
            if s.is_null() || !session_has(s, &*w) {
                continue;
            }
            match (*c).theme {
                colour::ClientTheme::Light => found_light = true,
                colour::ClientTheme::Dark => found_dark = true,
                colour::ClientTheme::Unknown => (),
            }
        }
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
pub unsafe fn window_pane_send_theme_update(wp: *mut WindowPane) {
    unsafe {
        if wp.is_null() || window_pane_exited(wp) {
            return;
        }
        if !(*wp).flags.intersects(WindowPaneFlags::PANE_THEMECHANGED) {
            return;
        }
        if !(*(*wp).screen).mode.intersects(ModeFlag::MODE_THEME_UPDATES) {
            return;
        }

        let theme = window_pane_get_theme(wp);
        if theme == (*wp).last_theme {
            return;
        }
        (*wp).last_theme = theme;
        (*wp).flags &= !WindowPaneFlags::PANE_THEMECHANGED;

        match theme {
            colour::ClientTheme::Light => {
                log_debug!("window_pane_send_theme_update: %{} light theme", (*wp).id);
                (*wp).event_output.add(b"\x1b[?997;2n");
                window_pane_arm_write(wp);
            }
            colour::ClientTheme::Dark => {
                log_debug!("window_pane_send_theme_update: %{} dark theme", (*wp).id);
                (*wp).event_output.add(b"\x1b[?997;1n");
                window_pane_arm_write(wp);
            }
            colour::ClientTheme::Unknown => {
                log_debug!("window_pane_send_theme_update: %{} unknown theme", (*wp).id);
            }
        }
    }
}

/// A window's size and the rectangle of each of its panes in stacking
/// order, the top one first, for the visible ranges and the pane at a
/// place (`window/visible.rs`). tmux-rs has no scrollbars yet.
pub unsafe fn window_geometry(w: *mut Window) -> visible::WindowGeometry {
    unsafe {
        let panes = (*w)
            .state
            .panes
            .z_ids()
            .iter()
            .map(|&id| {
                let wp = window_pane_ptr(Some(id));
                let floating = window_pane_is_floating(&*w, id);
                visible::PaneRect {
                    visible: window_pane_visible(wp),
                    floating,
                    no_border: floating && window_pane_get_pane_lines(&*w, &*wp) == PaneLines::None,
                    ..visible::PaneRect::tiled(id.0, (*wp).xoff, (*wp).yoff, (*wp).sx, (*wp).sy)
                }
            })
            .collect();
        visible::WindowGeometry {
            sx: (*w).state.sx,
            sy: (*w).state.sy,
            scrollbars_left: false,
            panes,
        }
    }
}

pub unsafe fn window_pane_exited(wp: *mut WindowPane) -> bool {
    unsafe { (*wp).fd == -1 || (*wp).flags.intersects(WindowPaneFlags::PANE_EXITED) }
}

pub unsafe fn window_pane_search(
    wp: *mut WindowPane,
    term: *const u8,
    regex: i32,
    ignore: i32,
) -> u32 {
    unsafe {
        let s: *mut Screen = &raw mut (*wp).term.base;
        let term = CStr::from_ptr(term.cast());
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

        let found = (0..(*s).size_y()).find(|&i| {
            // The row's text without trailing white space.
            let mut line = (*s).grid.view_string_cells(0, i, (*s).size_x());
            while line.last().is_some_and(|&b| isspace(c_int::from(b)) != 0) {
                line.pop();
            }
            let cline = CString::new(line).unwrap_or_default();
            log_debug!("{}: {}", "window_pane_search", cline.to_string_lossy());
            match &compiled {
                None => fnmatch(pattern.as_ptr().cast(), cline.as_ptr().cast(), fnmatch_flags) == 0,
                Some(r) => r.find(&cline, false).is_some(),
            }
        });
        found.map_or(0, |i| i + 1)
    }
}

/// The pane next to `wp` in `dir` (3.8's `window_pane_find_up`, down,
/// left and right), decided by `WindowState::pane_in_direction` over
/// the places of the window's panes. None for a null pane.
pub unsafe fn window_pane_find(wp: *mut WindowPane, dir: Direction) -> Option<PaneId> {
    if wp.is_null() {
        return None;
    }
    unsafe {
        let w = window_pane_window(wp);
        let spots: Vec<PaneSpot> = window_panes(w)
            .map(|p| PaneSpot {
                id: PaneId((*p).id),
                xoff: (*p).xoff,
                yoff: (*p).yoff,
                sx: (*p).sx,
                sy: (*p).sy,
                active_point: (*p).active_point,
            })
            .collect();
        let status = window_get_pane_status(&*w);
        (*w).state.pane_in_direction(PaneId((*wp).id), dir, status, &spots)
    }
}

/// Takes `wp` out of the last pane stack it is in. That is the stack of
/// `w`, or the stack of the window `wp` was in before swap-pane moved
/// it: 3.8's `TAILQ_REMOVE` unlinks a pane from whichever list holds it
/// (its `PANE_VISITED` flag says it is in one), so a pane that moved away
/// leaves its old window's stack. Null does nothing.
pub unsafe fn window_pane_stack_remove(w: *mut Window, wp: *mut WindowPane) {
    unsafe {
        if wp.is_null() {
            return;
        }
        let id = PaneId((*wp).id);
        if !(*w).state.panes.stack_remove(id) {
            for other in windows_iter() {
                if (*other).state.panes.stack_remove(id) {
                    break;
                }
            }
        }
    }
}

/// Shuffle window indexes up. Returns the free index, or -1.
pub unsafe fn winlink_shuffle_up(s: *mut Session, wl: Option<WinlinkId>, before: bool) -> i32 {
    let Some(wl) = wl else {
        return -1;
    };
    let sid = unsafe { (*s).sid() };
    with_links(|l| l.shuffle_up(sid, wl, before)).unwrap_or(-1)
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
        // A client that is gone (null) counts as dead.
        let dead = c.is_null() || (*c).flags.intersects(ClientFlag::DEAD);
        if let Some(file) = file
            && (wp.is_null() || dead)
        {
            if wp.is_null() && !c.is_null() {
                (*c).retval = 1;
                (*c).flags |= ClientFlag::EXIT;
            }
            file_cancel(file);
        } else if file.is_none() || ev.closed || ev.error != 0 {
            // The item is in the client's queue, which goes with the
            // client.
            if !c.is_null() {
                cmdq_continue(item);
            }
        } else {
            let len = ev.buffer.len();
            input_parse_buffer(wp, ev.buffer.as_mut_ptr(), len);
            ev.buffer.drain(len);
        }
    }
}

pub unsafe fn window_pane_start_input(
    wp: *mut WindowPane,
    item: *mut CmdqItem,
) -> Result<i32, String> {
    unsafe {
        let c: *mut Client = cmdq_get_client(item);

        if !(*wp).flags.intersects(WindowPaneFlags::PANE_EMPTY) {
            return Err("pane is not empty".to_string());
        }
        if (*c)
            .flags
            .intersects(ClientFlag::DEAD | ClientFlag::EXITED)
        {
            return Ok(1);
        }
        if !client_get_session(c).is_null() {
            return Ok(1);
        }

        // The callback only runs from the event loop, after the key is
        // set.
        let file = Rc::new(Cell::new(None));
        let (item, wp) = ((*item).id, (*wp).id);
        let key = file.clone();
        let cb: FileCb = Box::new(move |ev| window_pane_input_callback(ev, item, wp, key.get()));
        file.set(file_read(c, c"-", Some(cb)));

        Ok(0)
    }
}

impl WindowPane {
    /// The mode the pane shows, None when it is in none.
    pub fn mode(&self) -> Option<&WindowModeEntry> {
        self.modes.first().map(|wme| &**wme)
    }

    /// The mode the pane shows, null when it is in none: for the code
    /// that reaches a mode through its entry.
    pub fn mode_ptr(&mut self) -> *mut WindowModeEntry {
        self.modes.first_mut().map_or(null_mut(), |wme| &raw mut **wme)
    }

    /// The pane's mode entry named `id`, null when it has none.
    pub fn mode_ptr_by_id(&mut self, id: ModeId) -> *mut WindowModeEntry {
        self.modes.iter_mut().find(|wme| wme.id == id).map_or(null_mut(), |wme| &raw mut **wme)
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
pub unsafe fn window_pane_default_cursor(wp: *mut WindowPane) {
    unsafe {
        screen_set_default_cursor(&mut *(*wp).screen, (*wp).options);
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
