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
#![cfg_attr(doc, doc = include_str!("../README.md"))]
#![cfg_attr(
    fuzzing,
    allow(
        private_interfaces,
        reason = "we use the fuzzing config flag to mark modules public which otherwise wouldn't be in order to fuzz internal implementations"
    )
)]
use std::collections::BTreeMap;

use tmux_event::{IoHandle, TimerHandle};
use tmux_grid::GridCell;
use tmux_protocol::MsgType;
use tmux_style::StyleRange;

use crate::arguments::Args;
use crate::client_mouse::MouseEvent;
use crate::cmd::cmd_queue::{CmdqItem, CmdqList, ItemId};
use crate::control::ControlState;
use crate::environ::Environ;
use crate::format::FormatTree;
use crate::job::JobId;
use crate::key_codes::KeyCode;
use crate::layout::LayoutCellId;
use crate::libc::TTY_NAME_MAX;
use crate::libc::{pid_t, time_t};
use crate::menu::MenuData;
use crate::proc::PeerId;
use crate::screen::ProgressBar;
use crate::screen::Screen;
use crate::tty::ClientView;

mod libc;

macro_rules! cfg_pub_mods {
    ($( mod $mod_name:ident; )*) => {
        $(
            #[cfg(fuzzing)]
            pub mod $mod_name;

            #[cfg(not(fuzzing))]
            mod $mod_name;
        )*
    };
}

cfg_pub_mods! {
    mod alerts;
    mod arguments;
    mod bitstr;
    mod cfg;
    mod capture;
    mod placement;
    mod clean_name;
    mod cli;
    mod client;
    mod cmd;
    mod cmd_parse;
    mod colour;
    mod compat;
    mod control;
    mod control_notify;
    mod environ;
    mod events;
    mod file;
    mod ffi;
    mod format;
    mod format_draw;
    mod format_env;
    mod format_jobs;
    mod format_vars;
    mod fuzzy;
    mod hook_monitor;
    mod hooks;
    mod global;
    mod hyperlinks;
    mod input;
    mod input_parser;
    mod input_keys;
    mod job;
    mod json;
    mod key_bindings;
    mod key_string;
    mod layout;
    mod message_log;
    mod monitor;
    mod menu;
    mod mode_tree;
    mod names;
    mod options;
    mod options_table;
    mod osdep;
    mod pane_ops;
    mod pane_pipe;
    mod pane_prompt;
    mod pane_terminal;
    mod paste;
    mod prompt;
    mod prompt_draw;
    mod prompt_history;
    mod overlay;
    mod popup;
    mod proc;
    mod resize;
    mod screen;
    mod screen_redraw;
    mod screen_write;
    mod screen_writer;
    mod server;
    mod server_acl;
    mod server_client;
    mod server_fn;
    mod session;
    mod mode_ops;
    mod overlay_ops;
    mod session_ops;
    mod links;
    mod sort;
    mod timestamp;
    mod customize_input;
    mod customize_preview;
    mod tree_preview;
    mod pane_list;
    mod window_state;
    mod window_size;
    mod wait_channel;
    mod sort_get;
    mod spawn;
    mod status;
    mod style;
    mod tmux;
    mod text_bytes;
    mod tty;
    mod tty_acs;
    mod tty_cmd;
    mod tty_out;
    mod tty_shown;
    mod tty_store;
    mod tty_fd;
    mod redraw_scene;
    mod tty_draw;
    mod window_border;
    mod tty_features;
    mod client_keys;
    mod key_bytes;
    mod client_mouse;
    mod status_line;
    mod key_codes;
    mod tty_keys;
    mod tty_term;
    mod utf8;
    mod window;
    mod window_buffer;
    mod window_client;
    mod window_clock;
    mod window_copy;
    mod window_customize;
    mod window_ops;
    mod window_panes;
    mod window_switch;
    mod window_tree;
    mod window_visible;
}

#[macro_use] // log_debug!, fatalx_!
extern crate tmux_log;

use std::borrow::Cow;
use std::ffi::{CString, c_void};
use std::path::PathBuf;
use std::ptr::{NonNull, null_mut};
use std::rc::Rc;
use std::sync::atomic::AtomicU32;

use crate::links::WinlinkId;
use crate::options::Options;
use crate::overlay::ClientOverlay;
use crate::timestamp::Timestamp;
pub use crate::tmux::tmux_main;
use crate::window_clock::WINDOW_CLOCK_TABLE;
use crate::window_state::WindowState;
#[cfg(feature = "sixel")]
mod image;
#[cfg(feature = "sixel")]
mod image_sixel;
#[cfg(feature = "sixel")]
use image_sixel::SixelImage;

#[cfg(feature = "utempter")]
mod utempter;

// discriminant structs

/// Minimum layout cell size, NOT including border lines.
const PANE_MINIMUM: u32 = 1;
/// The largest size of a pane a command takes (3.8).
const PANE_MAXIMUM: u32 = 10000;

/// Automatic name refresh interval. Must be less than a second.
const NAME_INTERVAL: std::time::Duration = std::time::Duration::from_micros(500000);

/// Visual option values
#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq, num_enum::TryFromPrimitive)]
enum VisualOption {
    Off,
    On,
    Both,
}

// skipped C0 control characters

// Screen redraw context.

/// An item of a choose mode's menu: a name, or empty for a separator,
/// and the key it sends to the mode.
struct ModeMenuItem {
    name: &'static str,
    key: KeyCode,
}
impl ModeMenuItem {
    const fn new(name: &'static str, key: KeyCode) -> Self {
        Self { name, key }
    }
}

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
struct WindowMode {
    name: &'static str,
    flags: WindowModeFlags,
    default_format: Option<&'static str>,

    init: unsafe fn(NonNull<WindowModeEntry>, *mut CmdFindState, Option<&Args>) -> *mut Screen,
    free: unsafe fn(NonNull<WindowModeEntry>),
    resize: unsafe fn(NonNull<WindowModeEntry>, u32, u32),
    update: Option<unsafe fn(NonNull<WindowModeEntry>)>,
    /// Called when the pane's styles may have changed, so the mode can
    /// redraw what it drew with them.
    style_changed: Option<unsafe fn(NonNull<WindowModeEntry>)>,
    key: Option<
        unsafe fn(
            NonNull<WindowModeEntry>,
            *mut Client,
            *mut Session,
            Option<WinlinkId>,
            KeyCode,
            Option<&MouseEvent>,
        ),
    >,

    key_table: Option<unsafe fn(*mut WindowModeEntry) -> *const u8>,
    command: Option<
        unsafe fn(
            NonNull<WindowModeEntry>,
            *mut Client,
            *mut Session,
            Option<WinlinkId>,
            Option<&Args>,
            Option<&MouseEvent>,
        ),
    >,
    formats: Option<unsafe fn(*mut WindowModeEntry, &mut FormatTree)>,
}

// Active window mode.
struct WindowModeEntry {
    wp: Option<PaneId>,
    swp: Option<PaneId>,

    mode: *const WindowMode,
    data: *mut c_void,

    screen: *mut Screen,
    prefix: u32,
    /// -k: the pane is killed when the mode exits (3.8).
    kill: bool,
    /// What the command worked out for the mode's start, taken by its
    /// init (panes-mode's PanesStart): 3.8's inits read the queue item,
    /// which a mode here never sees.
    start: Option<Box<dyn std::any::Any>>,
}

/// Offsets into pane buffer.

#[derive(Copy, Clone)]
struct WindowPaneOffset {
    used: usize,
}

/// Queued pane resize.
#[derive(Copy, Clone)]
struct WindowPaneResize {
    sx: u32,
    sy: u32,
    osx: u32,
    osy: u32,
}
type WindowPaneResizes = Vec<WindowPaneResize>;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct WindowPaneFlags : i32 {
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
struct WindowPane {
    id: u32,
    active_point: u32,

    window: Option<WindowId>,
    options: *mut Options,

    sx: u32,
    sy: u32,

    xoff: i32,
    yoff: i32,

    flags: WindowPaneFlags,

    /// The command the pane runs, empty for the default shell.
    argv: Vec<CString>,
    shell: Option<PathBuf>,
    cwd: Option<PathBuf>,

    pid: pid_t,
    tty: [u8; TTY_NAME_MAX],
    status: i32,
    dead_time: Timestamp,

    fd: i32,
    /// Buffered data read from the PTY fd.
    event_input: tmux_event::Evbuffer,
    /// Buffered data to write to the PTY fd.
    event_output: tmux_event::Evbuffer,
    /// Calloop read registration for the PTY fd.
    event_read: Option<IoHandle>,
    /// Calloop write registration for the PTY fd.
    event_write: Option<IoHandle>,

    offset: WindowPaneOffset,
    base_offset: usize,

    resize_queue: WindowPaneResizes,
    resize_timer: Option<TimerHandle>,
    /// Ends synchronized output (`MODE_SYNC`) a second after the
    /// program turned it on.
    sync_timer: Option<TimerHandle>,
    /// The theme the pane's program was last told (mode 2031, DSR 996).
    last_theme: colour::ClientTheme,
    /// When the shell last showed a prompt (OSC 133 A), 0 before.
    last_prompt_time: time_t,
    /// When the last command started (OSC 133 C) and ended (D), 0 when
    /// it has not.
    cmd_start_time: time_t,
    cmd_end_time: time_t,
    /// The exit status of the last command (OSC 133 D), -1 when none
    /// is known.
    cmd_status: i32,
    /// Gives up on a string (OSC, DCS, APC) the program has not ended
    /// after five seconds, and resets the parser.
    input_timer: Option<TimerHandle>,
    /// Runs ten times a second while the parser has requests to an
    /// outside terminal, and gives up those that are too old.
    request_timer: Option<TimerHandle>,

    /// Counts the reads of the pane's output that reached the parser
    /// (`pane_output_generation`).
    output_generation: u64,
    /// When the pane's program last wrote, 0 before it has
    /// (`pane_last_output_time`).
    last_output_time: time_t,

    cached_gc: GridCell,
    cached_active_gc: GridCell,
    /// The `dim=` of window-style and window-active-style, cached with
    /// their cells.
    cached_dim: u32,
    cached_active_dim: u32,

    pipe_fd: i32,
    /// The process pipe-pane started, valid while `pipe_fd` is not -1
    /// (`pane_pipe_pid`).
    pipe_pid: pid_t,
    /// Buffered data to write to the pipe fd (pane output → pipe process).
    pipe_output: tmux_event::Evbuffer,
    /// Buffered data read from the pipe fd (pipe process → pane input).
    pipe_input: tmux_event::Evbuffer,
    /// Calloop read registration for the pipe fd.
    pipe_read: Option<IoHandle>,
    /// Calloop write registration for the pipe fd.
    pipe_write: Option<IoHandle>,
    pipe_offset: WindowPaneOffset,

    screen: *mut Screen,
    /// What the pane's program changes: its screen and palette
    /// (`pane_terminal.rs`).
    term: pane_terminal::PaneTerminal,

    status_screen: Screen,
    status_size: usize,
    /// The ranges of the pane's status line, from the start of its
    /// format (two cells in). The mouse finds control ranges with them.
    status_ranges: Vec<StyleRange>,

    modes: Vec<*mut WindowModeEntry>,

    searchstr: Option<String>,
    searchregex: i32,

    border_gc_set: i32,
    /// The border style of the pane while it is the active one, kept
    /// for one redraw (`active_border_gc_set` says whether it is set).
    active_border_gc: GridCell,
    active_border_gc_set: i32,
    border_gc: GridCell,

    control_bg: i32,
    control_fg: i32,

    /// The pane's prompt (command-prompt -P), drawn over its last line.
    prompt: Option<Box<pane_prompt::PanePrompt>>,
    /// The column of the pane prompt's cursor, set when it is drawn.
    prompt_cx: u32,
    /// The editor running in the pane (3.8's `wp->editor`).
    editor: Option<Box<spawn::EditorState>>,
    /// The item that split-window -W blocked until the pane's command
    /// exits, and its client (3.8's `wp->wait_item`).
    wait_item: Option<(ItemId, Option<ClientId>)>,
}
type WindowPaneTree = BTreeMap<u32, *mut WindowPane>;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct WindowFlag: i32 {
        const BELL = 0x1;
        const ACTIVITY = 0x2;
        const SILENCE = 0x4;
    }
}
const WINDOW_ALERTFLAGS: WindowFlag = WindowFlag::BELL
    .union(WindowFlag::ACTIVITY)
    .union(WindowFlag::SILENCE);

/// Window structure.
struct Window {
    id: u32,
    /// The client that used the window last, for window-size latest.
    latest: Option<ClientId>,

    name: Option<String>,
    name_event: Option<TimerHandle>,
    name_time: Timestamp,

    alerts_timer: Option<TimerHandle>,
    offset_timer: Option<TimerHandle>,

    activity_time: Timestamp,
    creation_time: Timestamp,

    /// What decides: sizes, panes, active pane, layout, zoom
    /// (`src/window_state.rs`).
    state: WindowState,

    /// Raised when the layout changes in a way a client's redraw scene
    /// depends on. A scene built for another number is out of date.
    redraw_scene_generation: std::cell::Cell<u64>,
    /// The window's open menu (3.8): every client that shows the window
    /// sees it.
    menu: Option<Box<MenuData>>,
    /// Where the last menu was placed, for display-menu -x L and -y L.
    menu_last_px: u32,
    menu_last_py: u32,
    /// The cell that fills unused space inside the window, from
    /// fill-character.
    inside_cell: GridCell,
    /// The cell that fills what a client shows outside the window.
    outside_cell: GridCell,
    flags: WindowFlag,

    alerts_queued: i32,

    options: *mut Options,

    references: u32,
}
type Windows = BTreeMap<u32, *mut Window>;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    struct WinlinkFlags: i32 {
        const WINLINK_BELL = 0x1;
        const WINLINK_ACTIVITY = 0x2;
        const WINLINK_SILENCE = 0x4;
        const WINLINK_VISITED = 0x8;
    }
}
const WINLINK_ALERTFLAGS: WinlinkFlags = WinlinkFlags::WINLINK_BELL
    .union(WinlinkFlags::WINLINK_ACTIVITY)
    .union(WinlinkFlags::WINLINK_SILENCE);

// A winlink (a window in a session at an index) is links::Winlink, kept in
// the Links store and named by WinlinkId.

/// Window size option.
#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq, num_enum::TryFromPrimitive)]
enum WindowSizeOption {
    Largest,
    Smallest,
    Manual,
    Latest,
}

/// Layout direction.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, num_enum::TryFromPrimitive)]
enum LayoutType {
    LeftRight,
    TopBottom,
    WindowPane,
}

const SESSION_ALERTED: i32 = 0x2;

/// Unique session identifier, wrapping the existing tmux session `id` field.
///
/// Monotonically increasing via `NEXT_SESSION_ID`, never reused.
/// Used as the key into `SESSION_REGISTRY` for ID-based ownership.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionId(pub u32);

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

struct Session {
    id: u32,
    name: Cow<'static, str>,
    cwd: Option<PathBuf>,

    creation_time: Timestamp,
    last_attached_time: Timestamp,
    activity_time: Timestamp,

    lock_timer: Option<TimerHandle>,

    statusat: i32,
    statuslines: u32,

    options: *mut Options,

    flags: i32,

    attached: u32,

    /// The modes of the terminal that made the session, whose control
    /// characters its panes start with.
    tio: Option<Box<rustix::termios::Termios>>,

    /// Shared, so a command can take a snapshot cheaply. Changed with
    /// `Rc::make_mut`.
    environ: Rc<Environ>,
}
type Sessions = BTreeMap<String, *mut Session>;

/// Argument value (tagged union as Rust enum).
///
/// Replaces the C-style `args_type` and `args_value_union` pair. The string variant
/// owns its allocation via `CString`. The commands variant carries a refcounted
/// shared [`CmdList`](crate::cmd::CmdList) and a lazily-populated cached printable form.
#[derive(Clone)]
enum ArgsValue {
    #[cfg_attr(not(test), expect(dead_code, reason = "only the tests construct it"))]
    None,
    String {
        string: std::ffi::CString,
    },
    Commands {
        cmdlist: crate::cmd::CmdList,
        cached: std::cell::OnceCell<std::ffi::CString>,
    },
}

impl ArgsValue {
    /// Create a `String` variant holding `string`.
    fn new_string(string: std::ffi::CString) -> Self {
        ArgsValue::String { string }
    }

    /// Create a `Commands` variant holding `cmdlist`.
    fn new_commands(cmdlist: crate::cmd::CmdList) -> Self {
        ArgsValue::Commands {
            cmdlist,
            cached: std::cell::OnceCell::new(),
        }
    }
}

/// Arguments parsing type.

#[derive(Eq, PartialEq)]
enum ArgsParseType {
    Invalid,
    String,
    CommandsOrString,
    #[expect(dead_code)]
    Commands,
}

/// A command's argument parse callback: given the arguments parsed so far
/// (the flags and the values before this one) and the index of the value,
/// says what kind of value it may be.
type ArgsParseCb = Option<fn(crate::cmd::context::CmdArgs<'_>, u32) -> ArgsParseType>;

struct ArgsParse {
    template: &'static str,
    lower: i32,
    upper: i32,
    cb: ArgsParseCb,
}

impl ArgsParse {
    const fn new(template: &'static str, lower: i32, upper: i32, cb: ArgsParseCb) -> Self {
        Self {
            template,
            lower,
            upper,
            cb,
        }
    }
}

/// Command find structures.

#[derive(Copy, Clone, Default)]
enum CmdFindType {
    #[default]
    Pane,
    Window,
    Session,
}

#[derive(Copy, Clone, Default)]
struct CmdFindState {
    flags: CmdFindFlags,

    s: Option<SessionId>,
    wl: Option<WinlinkId>,
    w: Option<WindowId>,
    wp: Option<PaneId>,
    idx: i32,
}

impl CmdFindState {
    /// A state with nothing found, as [`Default`] makes but usable in
    /// a constant.
    const EMPTY: Self = Self {
        flags: CmdFindFlags::empty(),
        s: None,
        wl: None,
        w: None,
        wp: None,
        idx: 0,
    };
}

bitflags::bitflags! {
    // Command find flags.
    #[repr(transparent)]
    #[derive(Copy, Clone, Default, Eq, PartialEq)]
    struct CmdFindFlags: i32 {
        const CMD_FIND_PREFER_UNATTACHED = 0x1;
        const CMD_FIND_QUIET = 0x2;
        const CMD_FIND_WINDOW_INDEX = 0x4;
        const CMD_FIND_DEFAULT_MARKED = 0x8;
        const CMD_FIND_EXACT_SESSION = 0x10;
        const CMD_FIND_EXACT_WINDOW = 0x20;
        const CMD_FIND_CANFAIL = 0x40;
    }
}

// Command return values.
#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
enum CmdRetval {
    Error = -1,
    Normal = 0,
    Wait,
    Stop,
}

type CmdParseResult = Result<crate::cmd::CmdList, CString>;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct CmdParseInputFlags: i32 {
        const CMD_PARSE_QUIET = 0x1;
        const CMD_PARSE_PARSEONLY = 0x2;
        const CMD_PARSE_NOALIAS = 0x4;
        const CMD_PARSE_VERBOSE = 0x8;
        const CMD_PARSE_ONEGROUP = 0x10;
    }
}

#[repr(transparent)]
#[derive(Default)]
struct AtomicCmdParseInputFlags(std::sync::atomic::AtomicI32);
impl From<CmdParseInputFlags> for AtomicCmdParseInputFlags {
    fn from(value: CmdParseInputFlags) -> Self {
        Self(std::sync::atomic::AtomicI32::new(value.bits()))
    }
}
impl AtomicCmdParseInputFlags {
    /// The flags as they are now.
    fn get(&self) -> CmdParseInputFlags {
        CmdParseInputFlags::from_bits_retain(self.0.load(std::sync::atomic::Ordering::SeqCst))
    }

    fn intersects(&self, rhs: CmdParseInputFlags) -> bool {
        CmdParseInputFlags::from_bits(self.0.load(std::sync::atomic::Ordering::SeqCst))
            .unwrap()
            .intersects(rhs)
    }
}
impl std::ops::BitOrAssign<CmdParseInputFlags> for &AtomicCmdParseInputFlags {
    fn bitor_assign(&mut self, rhs: CmdParseInputFlags) {
        self.0
            .fetch_or(rhs.bits(), std::sync::atomic::Ordering::SeqCst);
    }
}
impl std::ops::BitAndAssign<CmdParseInputFlags> for &AtomicCmdParseInputFlags {
    fn bitand_assign(&mut self, rhs: CmdParseInputFlags) {
        self.0
            .fetch_and(rhs.bits(), std::sync::atomic::Ordering::SeqCst);
    }
}

#[derive(Default)]
struct CmdParseInput<'a> {
    flags: AtomicCmdParseInputFlags,

    file: Option<&'a str>,
    line: AtomicU32, // work around borrow checker

    /// The item the commands are parsed for: %if expands its formats in
    /// a tree with it and source-file -v prints to it. Set only for the
    /// call that parses, null otherwise (a prepared command keeps only
    /// whether it parses for its item, `args_command_state.wait`).
    item: *mut CmdqItem,
    /// The client the commands come from, by ID.
    c: Option<ClientId>,
    fs: CmdFindState,
}

bitflags::bitflags! {
    /// Command queue flags.
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct CmdqStateFlags: i32 {
        const CMDQ_STATE_REPEAT = 0x1;
        const CMDQ_STATE_CONTROL = 0x2;
        const CMDQ_STATE_NOHOOKS = 0x4;
    }
}

// Command definition flag.

#[derive(Copy, Clone, Default)]
struct CmdEntryFlag {
    flag: u8,
    type_: CmdFindType,
    flags: CmdFindFlags,
}

impl CmdEntryFlag {
    const fn new(flag: u8, type_: CmdFindType, flags: CmdFindFlags) -> Self {
        Self { flag, type_, flags }
    }

    /// No flag: the command does not look this target up.
    const NONE: Self = Self {
        flag: b'\0',
        type_: CmdFindType::Pane,
        flags: CmdFindFlags::empty(),
    };
}

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct CmdFlag: i32 {
        const CMD_STARTSERVER = 0x1;
        const CMD_READONLY = 0x2;
        const CMD_AFTERHOOK = 0x4;
        const CMD_CLIENT_CFLAG = 0x8;
        const CMD_CLIENT_TFLAG = 0x10;
        const CMD_CLIENT_CANFAIL = 0x20;
    }
}

// Command definition.

struct CmdEntry {
    name: &'static str,
    alias: Option<&'static str>,

    args: ArgsParse,
    usage: &'static str,

    source: CmdEntryFlag,
    target: CmdEntryFlag,

    flags: CmdFlag,

    /// What the command does, run in a [`cmd::context::CmdCtx`].
    exec: cmd::context::CmdExecFn,
}

// Client window.
struct ClientWindow {
    sx: u32,
    sy: u32,
}
type ClientWindows = BTreeMap<u32, ClientWindow>;

bitflags::bitflags! {
    /// Client state flags. The whole word is exchanged with the peer in
    /// MSG_IDENTIFY_FLAGS, MSG_IDENTIFY_LONGFLAGS and MSG_FLAGS, so the
    /// values must match C tmux 3.8. Bits we do not know are kept as they
    /// are, like C does.
    #[repr(transparent)]
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    struct ClientFlag: u64 {
        const TERMINAL           = 0x0000000001u64;
        const LOGIN              = 0x0000000002u64;
        const EXIT               = 0x0000000004u64;
        const REDRAWWINDOW       = 0x0000000008u64;
        const REDRAWSTATUS       = 0x0000000010u64;
        /// C's CLIENT_REPEAT. Kept for the bit, the repeat is
        /// ClientKeys::repeating now.
        const REPEAT             = 0x0000000020u64;
        const SUSPENDED          = 0x0000000040u64;
        const ATTACHED           = 0x0000000080u64;
        const EXITED             = 0x0000000100u64;
        const DEAD               = 0x0000000200u64;
        const REDRAWBORDERS      = 0x0000000400u64;
        const READONLY           = 0x0000000800u64;
        const NOSTARTSERVER      = 0x0000001000u64;
        const CONTROL            = 0x0000002000u64;
        const CONTROLCONTROL     = 0x0000004000u64;
        const FOCUSED            = 0x0000008000u64;
        const UTF8               = 0x0000010000u64;
        const IGNORESIZE         = 0x0000020000u64;
        const IDENTIFIED         = 0x0000040000u64;
        const STATUSFORCE        = 0x0000080000u64;
        const DOUBLECLICK        = 0x0000100000u64;
        const TRIPLECLICK        = 0x0000200000u64;
        const SIZECHANGED        = 0x0000400000u64;
        const STATUSOFF          = 0x0000800000u64;
        const REDRAWSTATUSALWAYS = 0x0001000000u64;
        const REDRAWOVERLAY      = 0x0002000000u64;
        const CONTROL_NOOUTPUT   = 0x0004000000u64;
        const DEFAULTSOCKET      = 0x0008000000u64;
        const STARTSERVER        = 0x0010000000u64;
        const REDRAWMENU         = 0x0020000000u64;
        const NOFORK             = 0x0040000000u64;
        const REDRAWSCROLLBARS   = 0x0080000000u64;
        const CONTROL_PAUSEAFTER = 0x0100000000u64;
        const CONTROL_WAITEXIT   = 0x0200000000u64;
        const WINDOWSIZECHANGED  = 0x0400000000u64;
        const CONTROL_NEWLAYOUTS = 0x0800000000u64;
        const BRACKETPASTING     = 0x1000000000u64;
        const ASSUMEPASTING      = 0x2000000000u64;
        const WRITE_ACK          = 0x4000000000u64;
        const NO_DETACH_ON_DESTROY = 0x8000000000u64;
        const CONTROL_DISCARD    = 0x10000000000u64;
    }
}

const CLIENT_ALLREDRAWFLAGS: ClientFlag = ClientFlag::REDRAWWINDOW
    .union(ClientFlag::REDRAWSTATUS)
    .union(ClientFlag::REDRAWSTATUSALWAYS)
    .union(ClientFlag::REDRAWBORDERS)
    .union(ClientFlag::REDRAWOVERLAY)
    .union(ClientFlag::REDRAWMENU);
const CLIENT_UNATTACHEDFLAGS: ClientFlag = ClientFlag::DEAD
    .union(ClientFlag::SUSPENDED)
    .union(ClientFlag::EXIT);
const CLIENT_NODETACHFLAGS: ClientFlag = ClientFlag::DEAD.union(ClientFlag::EXIT);
const CLIENT_NOSIZEFLAGS: ClientFlag = ClientFlag::DEAD
    .union(ClientFlag::SUSPENDED)
    .union(ClientFlag::EXIT);

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Default, Eq, PartialEq)]
    struct PromptFlags: u32 {
        const PROMPT_SINGLE = 0x1;
        const PROMPT_NUMERIC = 0x2;
        const PROMPT_INCREMENTAL = 0x4;
        const PROMPT_NOFORMAT = 0x8;
        const PROMPT_KEY = 0x10;
        const PROMPT_ACCEPT = 0x20;
        const PROMPT_BSPACE_EXIT = 0x80;
        const PROMPT_NOFREEZE = 0x100;
        const PROMPT_ISPANE = 0x400;
        const PROMPT_ISMODE = 0x800;
        const PROMPT_EDITARROWS = 0x1000;
    }
}

/// Unique, monotonically increasing client identifier.
///
/// IDs are never reused (monotonic `u64`), eliminating ABA problems.
/// Used as the key into `CLIENT_REGISTRY` for ID-based ownership.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClientId(pub u64);

/// A request a pane's parser sent to a client's terminal (input.rs):
/// a palette entry or the clipboard. The terminal's answer finds the
/// pane and the request in its parser through this.
#[derive(Copy, Clone)]
struct ClientInputRequest {
    /// The pane whose program asked.
    pane: PaneId,
    /// The request's number in the pane's parser.
    id: u64,
    /// What was asked for.
    kind: input_parser::RequestKind,
    /// The palette entry.
    idx: i32,
}

struct Client {
    /// Unique identifier for this client in the global registry.
    id: ClientId,
    /// The requests of panes this client's terminal has not answered,
    /// oldest first.
    input_requests: Vec<ClientInputRequest>,
    /// How deep the client's source-file commands are nested.
    source_file_depth: u32,
    /// The redraw scene of what this client shows, kept until the
    /// window, its layout or the visible part changes.
    redraw_scene: Option<std::rc::Rc<screen_redraw::ClientScene>>,
    /// The client's name: its terminal's path, or client-PID when it has
    /// none (control clients and clients without a terminal). Empty until
    /// the client is identified.
    name: String,
    peer: PeerId,
    /// The client's command queue.
    queue: CmdqList,

    windows: ClientWindows,

    control_state: Option<Box<ControlState>>,
    pause_age: u32,

    pid: pid_t,
    fd: i32,
    out_fd: i32,
    retval: i32,
    /// The theme the client's terminal reported (DSR 997), Unknown
    /// until it reports one.
    theme: colour::ClientTheme,

    creation_time: Timestamp,
    activity_time: Timestamp,
    /// The activity time before the latest key, to guess at pastes from
    /// how quickly keys arrive.
    last_activity_time: Timestamp,

    environ: Box<Environ>,
    jobs: Option<Box<format_jobs::FormatJobs<JobId>>>,
    /// Redraws the status line while an animation of the A format modifier
    /// runs.
    cycle_timer: Option<TimerHandle>,

    title: Option<String>,
    path: Option<String>,
    /// The progress bar the client's terminal was sent last (3.8).
    progress_bar: ProgressBar,
    cwd: Option<PathBuf>,

    term_name: Option<String>,
    term_features: tty_features::Features,
    /// The features that a name with `@` in terminal-features took out
    /// for this client (3.8).
    term_nofeatures: tty_features::Features,
    term_type: Option<String>,
    /// The terminfo capabilities the client sent, one
    /// `MSG_IDENTIFY_TERMINFO` each, as name=value bytes without the NUL.
    term_caps: Vec<Vec<u8>>,

    ttyname: Option<String>,
    /// The name of the client's user, looked up once (getpwuid can be
    /// slow), for `#{client_user}`. A cell, so the format variable can
    /// fill it through a shared reference.
    user: std::cell::OnceCell<Vec<u8>>,
    /// The part of the current window the client shows
    /// (`tty_update_client_offset`).
    view: ClientView,

    repeat_timer: Option<TimerHandle>,

    /// Runs while a click waits for the next one (300 ms), see
    /// `client_mouse.rs`.
    click_timer: Option<TimerHandle>,
    /// The click sequence and the drag in progress.
    mouse: client_mouse::ClientMouse,
    /// Gives up on a client that does not finish exiting, see
    /// `server_client_check_exit`.
    exit_timer: Option<TimerHandle>,

    /// The status line: its screens, lines, ranges and message.
    status: status_line::StatusLine<Screen>,
    /// Redraws the status line every status-interval seconds.
    status_timer: Option<TimerHandle>,

    flags: ClientFlag,

    exit_type: ExitType,
    exit_msgtype: MsgType,
    exit_session: Option<String>,
    exit_message: Option<String>,

    /// The key table the next key is looked up in, and the repeat.
    keys: client_keys::ClientKeys,

    /// Clears the message on the status line after its delay.
    message_timer: Option<TimerHandle>,

    /// The status line prompt, if one is open. The command waiting for
    /// its answers is `prompt_wait`.
    prompt: Option<Box<prompt::Prompt>>,
    /// The target the prompt was opened with, for expanding its message.
    prompt_state: CmdFindState,
    /// The command waiting for the answers of the status line prompt.
    prompt_wait: Option<Box<cmd::run::PromptWait>>,

    session: Option<SessionId>,
    last_session: Option<SessionId>,

    /// The window refresh-client -L, -R, -U and -D panned, with the
    /// offset into it. Panning ends when another window is shown or the
    /// window fits the client again.
    pan_window: Option<WindowId>,
    pan_ox: u32,
    pan_oy: u32,

    /// What lies over the client's windows (a popup, a menu, the pane
    /// numbers), set with `server_client_set_overlay`.
    overlay: Option<ClientOverlay>,
    overlay_timer: Option<TimerHandle>,
}

// Option table entries, defined in options/store.rs.
type OptionsTableEntry = options::OptionTableEntry;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct SpawnFlags: i32 {
        const SPAWN_KILL = 0x1;
        const SPAWN_DETACHED = 0x2;
        const SPAWN_RESPAWN = 0x4;
        const SPAWN_BEFORE = 0x8;
        const SPAWN_NONOTIFY = 0x10;
        const SPAWN_FULLSIZE = 0x20;
        const SPAWN_EMPTY = 0x40;
        const SPAWN_ZOOM = 0x80;
        const SPAWN_FLOATING = 0x100;
        const SPAWN_HORIZONTAL = 0x200;
        const SPAWN_SPLIT = 0x400;
        /// The new pane floats over a zoom (new-pane -A).
        const SPAWN_FLOATOVERZOOM = 0x1000;
        /// The new pane is its window's modal pane (new-pane -O).
        const SPAWN_MODAL = 0x800;
    }
}

// TODO inline these and remove the definitions
const SPAWN_KILL: SpawnFlags = SpawnFlags::SPAWN_KILL;
const SPAWN_DETACHED: SpawnFlags = SpawnFlags::SPAWN_DETACHED;
const SPAWN_RESPAWN: SpawnFlags = SpawnFlags::SPAWN_RESPAWN;
const SPAWN_BEFORE: SpawnFlags = SpawnFlags::SPAWN_BEFORE;
const SPAWN_NONOTIFY: SpawnFlags = SpawnFlags::SPAWN_NONOTIFY;
const SPAWN_FULLSIZE: SpawnFlags = SpawnFlags::SPAWN_FULLSIZE;
const SPAWN_EMPTY: SpawnFlags = SpawnFlags::SPAWN_EMPTY;
const SPAWN_ZOOM: SpawnFlags = SpawnFlags::SPAWN_ZOOM;
const SPAWN_FLOATING: SpawnFlags = SpawnFlags::SPAWN_FLOATING;
const SPAWN_HORIZONTAL: SpawnFlags = SpawnFlags::SPAWN_HORIZONTAL;
const SPAWN_SPLIT: SpawnFlags = SpawnFlags::SPAWN_SPLIT;
const SPAWN_FLOATOVERZOOM: SpawnFlags = SpawnFlags::SPAWN_FLOATOVERZOOM;

/// Spawn common context.
struct SpawnContext {
    item: *mut CmdqItem,

    s: Option<SessionId>,
    wl: Option<WinlinkId>,
    /// The client the command came from, by ID.
    tc: Option<ClientId>,

    wp0: Option<PaneId>,
    /// The cell a new pane goes in, made by `layout_get_tiled_cell`.
    lc: Option<LayoutCellId>,

    /// The name of a new window, None for the default.
    name: Option<String>,
    argv: Vec<CString>,
    /// The -e variables, None when there are none.
    environ: Option<Environ>,

    idx: i32,
    /// The directory, a format when there is an item. None for the
    /// default.
    cwd: Option<CString>,

    flags: SpawnFlags,
}

impl SpawnContext {
    /// A context with nothing set.
    fn new() -> Self {
        Self {
            item: null_mut(),
            s: None,
            wl: None,
            tc: None,
            wp0: None,
            lc: None,
            name: None,
            argv: Vec::new(),
            environ: None,
            idx: 0,
            cwd: None,
            flags: SpawnFlags::empty(),
        }
    }
}

const WINDOW_MINIMUM: u32 = PANE_MINIMUM;
const WINDOW_MAXIMUM: u32 = 10_000;

#[repr(i32)]
enum ExitType {
    Return,
    Shutdown,
    Detach,
}

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Default, Eq, PartialEq)]
    struct JobFlag: i32 {
        const JOB_NOWAIT = 1;
        const JOB_KEEPWRITE = 2;
        const JOB_PTY = 4;
        const JOB_DEFAULTSHELL = 8;
        /// The command's standard error goes to the job too (run-shell -E).
        const JOB_SHOWSTDERR = 0x10;
    }
}
