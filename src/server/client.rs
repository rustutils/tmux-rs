// Copyright (c) 2009 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use std::rc::Rc;
use std::collections::BTreeMap;
use std::ffi::{CStr, CString, OsStr};
use std::os::unix::ffi::OsStrExt as _;
use std::mem::{self, size_of};
use std::os::fd::{AsFd as _, BorrowedFd, FromRawFd as _, OwnedFd};
use std::path::PathBuf;
use std::ptr::{NonNull, null, null_mut};
use std::sync::atomic;
use std::time::Duration;

use tmux_event::{Evbuffer, TimerHandle, defer, timer_add};
use tmux_grid::GridCell;
use tmux_log::log_get_level;
use tmux_protocol::{MsgCommand, MsgType};
use tmux_style::{RangeType, StyleRange};
use tmux_types::{COLOUR_THEME_TABLE, Colour, ThemeColours};

use crate::server::state::{client_log_name, each_client, each_client_mut, live_client_ids, server_state, with_client, with_client_mut, with_client_opt};
use crate::alerts::alerts_check_session;
use crate::arguments::args_from_vector;
use crate::cfg::{CFG_CLIENT, CFG_FINISHED, start_cfg};
use crate::cmd::find::{CmdFindFlags, CmdFindState};
use crate::cmd::parse::cmd_parse_from_arguments;
use crate::cmd::queue::{
    CmdqItem, cmdq_append, cmdq_client_free, cmdq_client_is_empty, cmdq_client_new, cmdq_error,
    cmdq_client_id, cmdq_get_closure, cmdq_get_command, cmdq_get_error, cmdq_get_key,
    cmdq_insert_after, cmdq_next,
};
use crate::cmd::run::PromptWait;
use crate::cmd::{CmdFlag, CmdRetval, cmd_unpack_argv};
use crate::compat::VisFlags;
use crate::compat::imsg::Message;
use crate::control::{
    ControlPaneOffset, ControlState, control_all_done, control_discard, control_discard_all,
    control_pane_offset, control_ready, control_rebase_pane_offset, control_reset_offsets,
    control_start, control_stop, control_write,
};
use crate::environ::{Environ, EnvironFlags};
use crate::events::events_fire_client;
use crate::file::{
    file_client_buffered, file_client_has_files, file_client_lost, file_print, file_print_buffer,
    file_read_data, file_read_done, file_write_done, file_write_ready,
};
use crate::format::env::format_lost_client;
use crate::format::jobs::FormatJobs;
use crate::format::{
    FORMAT_NONE, FormatFlags, format_create, format_defaults, format_expand, format_expand_time,
};
use crate::global::with_ttys;
use crate::input::input_cancel_requests;
use crate::input::parser::RequestKind;
use crate::job::JobId;
use crate::keys::bindings::{
    KeyBinding, KeyTableRef, key_bindings_dispatch, key_bindings_get, key_table_activity,
    key_table_touch,
};
use crate::keys::bytes::KeyBytes;
use crate::keys::codes::{
    KEYC_CLICK_TIMEOUT, KEYC_CTRL, KEYC_IS_MOUSE, KEYC_IS_PASTE, KEYC_MASK_KEY, KEYC_NONE,
    KEYC_SENT, KEYC_UNKNOWN, KeyCode, KeyEvent, Keyc,
};
use crate::keys::mouse::MouseDrag;
use crate::keys::string::key_string_lookup_key;
use crate::libc::pid_t;
use crate::links::WINLINK_ALERTFLAGS;
use crate::menu::{MenuKey, menu_choose, menu_close, menu_closed, window_menu};
use crate::modes::copy::{
    window_copy_add, window_copy_drag_release, window_copy_drag_update, window_copy_view_mode,
};
use crate::options::{
    option_id, options_get_command, options_get_number, options_get_number_id, options_get_string,
    options_get_string_id,
};
use crate::overlay::ClientOverlay;
use crate::pane::ops::{
    move_floating_mouse_update, new_pane_mouse_update, resize_floating_mouse_update,
    resize_pane_mouse_update,
};
use crate::pane::prompt;
use crate::proc::{
    PeerHandler, PeerId, proc_add_peer, proc_kill_peer, proc_remove_peer, proc_send,
};
use crate::prompt::KeyResult;
use crate::screen::redraw::{ClientScene, redraw_pane, redraw_screen};
use crate::screen::{ALL_MOUSE_MODES, CURSOR_MODES, ModeFlag, ProgressBar, Screen};
use crate::server::client::keys::{Bound, ClientKeys, KeyAction, KeyEnv, KeyOptions};
use crate::server::client::mouse::{
    ClickTimer, ClientMouse, MouseView, PaneBox, PaneRange, StatusHit, StatusRange,
};
use crate::server::fns::{
    server_check_unattached, server_destroy_pane, server_kill_pane, server_redraw_client,
    server_redraw_window_borders, server_redraw_window_menu, server_status_client,
    server_status_window,
};
use crate::server::{
    server_add_accept, server_update_socket,
};
use crate::session::{
    Session, SessionId, session_find_by_id, session_from_id, session_theme_changed,
    session_update_activity,
};
use crate::status::{
    line, status_at_line, status_free, status_line_size, status_message_clear, status_prompt_clear,
    status_prompt_key, status_prompt_screen_line, status_timer_start,
};
use crate::text_bytes::{ByteText, scan_u32};
use crate::timestamp::Timestamp;
use crate::tmux::{GLOBAL_OPTIONS, GLOBAL_S_OPTIONS, find_home, setblocking, shell_or_default};
use crate::tty::term::{TtyCodeCode, tty_term_create, tty_term_has};
use crate::tty::{
    ClientView, Tty, TtyFlags, TtySize, features, out, term, tty_close, tty_cursor, tty_free,
    tty_init, tty_invalidate, tty_margin_off, tty_open, tty_region_off, tty_repeat_requests,
    tty_reset, tty_resize, tty_send_requests, tty_set_path, tty_set_progress_bar, tty_set_title,
    tty_start_tty, tty_stop_tty, tty_sync_end, tty_update_client_offset, tty_update_mode,
};
use crate::utf8::{utf8_sanitize, utf8_stravis};
use crate::window::border::PaneLines;
use crate::window::names::check_window_name;
use crate::window::resize::{recalculate_size, recalculate_sizes, resize_window};
use crate::window::size::WindowSizeOption;
use crate::window::mode::window_pane_mode_run;
use crate::window::{
    PaneId, Window, WindowId, WindowPane, WindowPaneFlags,
    pane_from_id, pane_ptr_from_id, window_active_pane, window_get_pane_status,
    window_pane_arm_read, window_pane_find_by_id, window_pane_get_pane_lines,
    window_pane_get_pane_status, window_pane_is_floating, window_pane_key, window_pane_paste,
    window_pane_ptr, window_pane_send_resize, window_pane_send_theme_update, window_pane_visible,
    window_pane_window, window_panes, window_redraw_active_switch, window_set_active_pane,
    window_update_focus, windows_iter, winlink_find_by_index, winlink_remove_flags, winlink_window,
};
use crate::{colour, libc, tty};

pub mod keys;
pub mod mouse;

// Client window.
pub struct ClientWindow {
    pub sx: u32,
    pub sy: u32,
}
pub type ClientWindows = BTreeMap<u32, ClientWindow>;

bitflags::bitflags! {
    /// Client state flags. The whole word is exchanged with the peer in
    /// MSG_IDENTIFY_FLAGS, MSG_IDENTIFY_LONGFLAGS and MSG_FLAGS, so the
    /// values must match C tmux 3.8. Bits we do not know are kept as they
    /// are, like C does.
    #[repr(transparent)]
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    pub struct ClientFlag: u64 {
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

pub const CLIENT_ALLREDRAWFLAGS: ClientFlag = ClientFlag::REDRAWWINDOW
    .union(ClientFlag::REDRAWSTATUS)
    .union(ClientFlag::REDRAWSTATUSALWAYS)
    .union(ClientFlag::REDRAWBORDERS)
    .union(ClientFlag::REDRAWOVERLAY)
    .union(ClientFlag::REDRAWMENU);
pub const CLIENT_UNATTACHEDFLAGS: ClientFlag = ClientFlag::DEAD
    .union(ClientFlag::SUSPENDED)
    .union(ClientFlag::EXIT);
pub const CLIENT_NODETACHFLAGS: ClientFlag = ClientFlag::DEAD.union(ClientFlag::EXIT);
pub const CLIENT_NOSIZEFLAGS: ClientFlag = ClientFlag::DEAD
    .union(ClientFlag::SUSPENDED)
    .union(ClientFlag::EXIT);

/// Unique, monotonically increasing client identifier.
///
/// IDs are never reused (monotonic `u64`), eliminating ABA problems.
/// Used as the key into `Server::clients` for ID-based ownership.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClientId(pub u64);

/// A request a pane's parser sent to a client's terminal (input.rs):
/// a palette entry or the clipboard. The terminal's answer finds the
/// pane and the request in its parser through this.
#[derive(Copy, Clone)]
pub struct ClientInputRequest {
    /// The pane whose program asked.
    pub pane: PaneId,
    /// The request's number in the pane's parser.
    pub id: u64,
    /// What was asked for.
    pub kind: RequestKind,
    /// The palette entry.
    pub idx: i32,
}

pub struct Client {
    /// Unique identifier for this client in the global registry.
    pub id: ClientId,
    /// The requests of panes this client's terminal has not answered,
    /// oldest first.
    pub input_requests: Vec<ClientInputRequest>,
    /// How deep the client's source-file commands are nested.
    pub source_file_depth: u32,
    /// The redraw scene of what this client shows, kept until the
    /// window, its layout or the visible part changes.
    pub redraw_scene: Option<Rc<ClientScene>>,
    /// The client's name: its terminal's path, or client-PID when it has
    /// none (control clients and clients without a terminal). Empty until
    /// the client is identified.
    pub name: String,
    pub peer: PeerId,

    pub windows: ClientWindows,

    pub control_state: Option<Box<ControlState>>,
    pub pause_age: u32,

    pub pid: pid_t,
    pub fd: i32,
    pub out_fd: i32,
    pub retval: i32,
    /// The theme the client's terminal reported (DSR 997), Unknown
    /// until it reports one.
    pub theme: colour::ClientTheme,

    pub creation_time: Timestamp,
    pub activity_time: Timestamp,
    /// The activity time before the latest key, to guess at pastes from
    /// how quickly keys arrive.
    pub last_activity_time: Timestamp,

    pub environ: Box<Environ>,
    /// The `#()` jobs of the formats expanded for this client. In a cell
    /// of their own, as expanding a format only reads the client and
    /// starts or reads a job on the way.
    pub jobs: RefCell<Option<Box<FormatJobs<JobId>>>>,
    /// Redraws the status line while an animation of the A format modifier
    /// runs. In a cell, as it is started while a format is expanded.
    pub cycle_timer: RefCell<Option<TimerHandle>>,

    pub title: Option<String>,
    pub path: Option<String>,
    /// The progress bar the client's terminal was sent last (3.8).
    pub progress_bar: ProgressBar,
    pub cwd: Option<PathBuf>,

    pub term_name: Option<String>,
    pub term_features: features::Features,
    /// The features that a name with `@` in terminal-features took out
    /// for this client (3.8).
    pub term_nofeatures: features::Features,
    pub term_type: Option<String>,
    /// The terminfo capabilities the client sent, one
    /// `MSG_IDENTIFY_TERMINFO` each, as name=value bytes without the NUL.
    pub term_caps: Vec<Vec<u8>>,

    pub ttyname: Option<String>,
    /// The name of the client's user, looked up once (getpwuid can be
    /// slow), for `#{client_user}`. A cell, so the format variable can
    /// fill it through a shared reference.
    pub user: std::cell::OnceCell<Vec<u8>>,
    /// The part of the current window the client shows
    /// (`tty_update_client_offset`).
    pub view: ClientView,

    pub repeat_timer: Option<TimerHandle>,

    /// Runs while a click waits for the next one (300 ms), see
    /// `server/client/mouse.rs`.
    pub click_timer: Option<TimerHandle>,
    /// The click sequence and the drag in progress.
    pub mouse: ClientMouse,
    /// Gives up on a client that does not finish exiting, see
    /// `server_client_check_exit`.
    pub exit_timer: Option<TimerHandle>,

    /// The status line: its screens, lines, ranges and message.
    pub status: line::StatusLine<Screen>,
    /// Redraws the status line every status-interval seconds.
    pub status_timer: Option<TimerHandle>,

    pub flags: ClientFlag,

    pub exit_type: ExitType,
    pub exit_msgtype: MsgType,
    pub exit_session: Option<String>,
    pub exit_message: Option<String>,

    /// The key table the next key is looked up in, and the repeat.
    pub keys: ClientKeys,

    /// Clears the message on the status line after its delay.
    pub message_timer: Option<TimerHandle>,

    /// The status line prompt, if one is open. The command waiting for
    /// its answers is `prompt_wait`.
    pub prompt: Option<Box<crate::prompt::Prompt>>,
    /// The target the prompt was opened with, for expanding its message.
    pub prompt_state: CmdFindState,
    /// The command waiting for the answers of the status line prompt.
    pub prompt_wait: Option<Box<PromptWait>>,

    pub session: Option<SessionId>,
    pub last_session: Option<SessionId>,

    /// The window refresh-client -L, -R, -U and -D panned, with the
    /// offset into it. Panning ends when another window is shown or the
    /// window fits the client again.
    pub pan_window: Option<WindowId>,
    pub pan_ox: u32,
    pub pan_oy: u32,

    /// What lies over the client's windows (a popup, a menu, the pane
    /// numbers), set with `server_client_set_overlay`.
    pub overlay: Option<ClientOverlay>,
    pub overlay_timer: Option<TimerHandle>,
}

#[repr(i32)]
pub enum ExitType {
    Return,
    Shutdown,
    Detach,
}

/// Number of attached clients.
pub fn server_client_how_many() -> u32 {
    let mut n = 0;
    // SAFETY: a client's session is one of the registry or null.
    each_client(|c| unsafe {
        if !client_get_session(c).is_null() && !c.flags.intersects(CLIENT_UNATTACHEDFLAGS) {
            n += 1;
        }
    });
    n
}

/// Puts `overlay` over the windows of client `id`, which owns it from
/// now on. With a `delay` in milliseconds it is cleared after that time.
/// The overlay the client had is cleared first. Without the client the
/// overlay is freed at once.
///
/// # Safety
/// The overlay's data must be valid.
pub unsafe fn server_client_set_overlay(id: ClientId, delay: u32, overlay: ClientOverlay) {
    unsafe {
        server_client_clear_overlay(id);

        // A popup cuts what is under it and has a cursor, so the
        // terminal is neither frozen nor without a cursor (3.8 does that
        // for an overlay without check or mode callbacks).
        let mut overlay = Some(overlay);
        let s = with_client_mut(id, |c| {
            c.overlay_timer = None;
            if delay != 0 {
                c.overlay_timer = timer_add(
                    Duration::from_millis(delay as u64),
                    Box::new(move || server_client_clear_overlay(id)),
                );
            }
            c.overlay = overlay.take();
            server_redraw_client(c);
            client_get_session(c)
        });
        if let Some(overlay) = overlay {
            crate::overlay::overlay_free(overlay);
        }
        if let Some(s) = s
            && !s.is_null()
        {
            window_update_focus(winlink_window((*s).curw_id()));
        }
    }
}

/// Takes the overlay off client `id` and frees it. The client no longer
/// has it while it is freed, so what the overlay's owner is told then
/// may open a new one.
///
/// # Safety
/// The client's session must be valid.
pub unsafe fn server_client_clear_overlay(id: ClientId) {
    unsafe {
        let overlay = with_client_mut(id, |c| {
            let overlay = c.overlay.take()?;
            c.overlay_timer = None;
            Some(overlay)
        });
        let Some(overlay) = overlay.flatten() else {
            return;
        };

        crate::overlay::overlay_free(overlay);

        let s = with_client_mut(id, |c| {
            c.clear_tty_flags(TtyFlags::TTY_FREEZE | TtyFlags::TTY_NOCURSOR);
            server_redraw_client(c);
            client_get_session(c)
        });
        if let Some(s) = s
            && !s.is_null()
        {
            window_update_focus(winlink_window((*s).curw_id()));
        }
    }
}

/// Check if this client is inside this server.
pub unsafe fn server_client_check_nested(c: &Client) -> bool {
    unsafe {
        match c.environ.value(b"TMUX") {
            None => return false,
            Some(v) if v.is_empty() || v[0] == b'\0' => return false,
            _ => {}
        }

        for wp in (*server_state()).live_panes.values().map(|wp| NonNull::new(*wp).unwrap()) {
            if let Some(tn) = c.ttyname.as_deref()
                && (*wp.as_ptr()).tty_name() == tn.as_bytes()
            {
                return true;
            }
        }
        false
    }
}

/// Puts the client in the key table called `name`, or its default table
/// with None, creating the table, and records the time it entered.
pub unsafe fn server_client_set_key_table(c: &mut Client, name: Option<&[u8]>) {
    unsafe {
        let table = match name {
            Some(name) => KeyTableRef::get_or_create(name),
            None => server_client_with_default_key_table(c, KeyTableRef::get_or_create),
        };
        key_table_touch(&table);
        c.keys.table = table;
    }
}

/// Calls `f` with the name of the client's default key table, the
/// key-table option of its session or root, without copying it. `f`
/// must not change options.
unsafe fn server_client_with_default_key_table<R>(c: &Client, f: impl FnOnce(&[u8]) -> R) -> R {
    unsafe {
        let s = client_get_session(c);
        if s.is_null() {
            return f(b"root");
        }
        match options_get_string_id((*s).options, option_id!("key-table")) {
            b"" => f(b"root"),
            name => f(name),
        }
    }
}

/// Milliseconds from when `table` was entered to `activity`. Like C, a
/// client whose activity is older than the table's gives a huge number.
fn ms_since_entered(table: &KeyTableRef, activity: Duration) -> u64 {
    let entered = key_table_activity(table).unwrap_or_default();
    (activity.as_millis() as i64 - entered.as_millis() as i64) as u64
}

/// The key tables as `ClientKeys::decide` sees them for one key of a
/// client: its default table and its activity time are values, so the
/// decision reaches nothing but the key tables.
struct TablesEnv {
    default: Vec<u8>,
    activity: Duration,
}

impl KeyEnv for TablesEnv {
    type Binding = KeyBinding;

    fn binding(&mut self, table: &KeyTableRef, key: KeyCode) -> Option<Bound<KeyBinding>> {
        key_bindings_get(table, key).map(|bd| Bound {
            repeat: bd.repeat,
            key: bd.key,
            binding: bd,
        })
    }

    fn enter(&mut self, name: &[u8]) -> KeyTableRef {
        let table = KeyTableRef::get_or_create(name);
        key_table_touch(&table);
        table
    }

    fn enter_default(&mut self) -> KeyTableRef {
        let name = self.default.clone();
        self.enter(&name)
    }

    fn is_default(&self, table: &KeyTableRef) -> bool {
        table.name == self.default
    }

    fn ms_in_table(&self, table: &KeyTableRef) -> u64 {
        ms_since_entered(table, self.activity)
    }
}

/// Is this table the default key table?
pub unsafe fn server_client_is_default_key_table(c: &Client, table: &KeyTableRef) -> bool {
    unsafe { server_client_with_default_key_table(c, |name| table.name == name) }
}

impl Client {
    /// `f` of the client's terminal, to read.
    ///
    /// # Panics
    /// When `f` reaches a terminal again, or the client has no tty
    /// (every client made with [`Client::new`] has one until it is
    /// freed).
    fn read_tty<R>(&self, f: impl FnOnce(&Tty) -> R) -> R {
        with_ttys(|ttys| f(ttys.get(self.id).expect("a client has a tty until it is freed")))
    }

    /// The size of the client's terminal.
    pub fn tty_size(&self) -> TtySize {
        self.read_tty(|tty| TtySize {
            sx: tty.state.sx,
            sy: tty.state.sy,
            xpixel: tty.xpixel,
            ypixel: tty.ypixel,
        })
    }

    /// The flags of the client's terminal.
    pub fn tty_flags(&self) -> TtyFlags {
        self.read_tty(|tty| tty.flags)
    }

    /// Turns `flags` of the client's terminal on.
    pub fn set_tty_flags(&self, flags: TtyFlags) {
        self.with_tty(|tty| tty.flags |= flags);
    }

    /// Turns `flags` of the client's terminal off.
    pub fn clear_tty_flags(&self, flags: TtyFlags) {
        self.with_tty(|tty| tty.flags &= !flags);
    }

    /// The terminal's foreground colour as it reported it, -1 when it
    /// has not.
    pub fn tty_fg(&self) -> i32 {
        self.read_tty(|tty| tty.state.fg)
    }

    /// The terminal's background colour as it reported it, -1 when it
    /// has not.
    pub fn tty_bg(&self) -> i32 {
        self.read_tty(|tty| tty.state.bg)
    }

    /// The colours theme colours are drawn in on the client's terminal.
    pub fn theme_colours(&self) -> ThemeColours {
        self.read_tty(|tty| tty.theme_colours)
    }

    /// Sets the colours theme colours are drawn in.
    pub fn set_theme_colours(&self, colours: ThemeColours) {
        self.with_tty(|tty| tty.theme_colours = colours);
    }

    /// How many bytes have been written to the client's terminal.
    pub fn tty_written(&self) -> usize {
        self.read_tty(|tty| tty.written)
    }

    /// How many bytes were thrown away because the terminal could not
    /// keep up.
    pub fn tty_discarded(&self) -> usize {
        self.read_tty(|tty| tty.discarded_total)
    }

    /// Whether the client's terminal has its fd: from when the client
    /// identified as a terminal until it is lost.
    pub fn has_tty_fd(&self) -> bool {
        self.read_tty(|tty| tty.fd.is_some())
    }

    /// Whether the client's terminal has a description, that is, it is
    /// open.
    pub fn has_tty_term(&self) -> bool {
        self.read_tty(|tty| tty.term.is_some())
    }

    /// `f` of the description of the client's terminal. Return owned
    /// values, the description stays in the tty.
    ///
    /// # Panics
    /// When the terminal is not open.
    pub fn with_tty_term<R>(&self, f: impl FnOnce(&term::Term) -> R) -> R {
        self.read_tty(|tty| f(tty.term()))
    }

    /// `f` of the client's terminal. The closure works on the tty only:
    /// it calls functions that take `&mut Tty` and never reaches the
    /// client or another tty.
    ///
    /// # Panics
    /// When `f` reaches a terminal again.
    pub fn with_tty<R>(&self, f: impl FnOnce(&mut Tty) -> R) -> R {
        with_ttys(|ttys| f(ttys.get_mut(self.id).expect("a client has a tty until it is freed")))
    }

    /// `f` with a writer over the client's terminal, as `with_tty`.
    ///
    /// # Panics
    /// When the terminal is not open, or `f` reaches a terminal again.
    pub(crate) fn with_tty_out<R>(
        &self,
        f: impl FnOnce(&mut out::TtyOut<'_, tty::TtyBuffer<'_>>) -> R,
    ) -> R {
        self.with_tty(|tty| tty::tty_out(tty, f))
    }

    /// A client with `id`, not connected to anything: no peer, no file
    /// descriptors, an 80 by 24 terminal state that is not open (kept
    /// in the tty store, in place of any tty `id` had), a one
    /// row status line, the root key table, a new environment and its
    /// creation time now. [`server_client_create`] makes one for each
    /// connection; tests make them to ask about a client.
    pub fn new(id: ClientId) -> Self {
        let now = Timestamp::now();
        with_ttys(|ttys| ttys.insert(Tty::new(id)));
        Client {
            id,
            input_requests: Vec::new(),
            source_file_depth: 0,
            redraw_scene: None,
            name: String::new(),
            peer: PeerId::default(),
            windows: BTreeMap::new(),
            control_state: None,
            pause_age: 0,
            pid: 0,
            fd: -1,
            out_fd: -1,
            retval: 0,
            theme: colour::ClientTheme::Unknown,
            creation_time: now,
            activity_time: now,
            last_activity_time: Timestamp::default(),
            environ: Box::new(Environ::new()),
            jobs: RefCell::new(None),
            cycle_timer: RefCell::new(None),
            title: None,
            path: None,
            progress_bar: ProgressBar::default(),
            cwd: None,
            term_name: None,
            term_features: features::Features::default(),
            term_nofeatures: features::Features::default(),
            term_type: None,
            term_caps: Vec::new(),
            ttyname: None,
            user: std::cell::OnceCell::new(),
            view: ClientView::default(),
            repeat_timer: None,
            click_timer: None,
            mouse: ClientMouse::default(),
            exit_timer: None,
            // 3.8 starts with a zeroed style.
            status: line::StatusLine::new(Screen::new(80, 1, 0), GridCell::ZERO),
            status_timer: None,
            flags: ClientFlag::FOCUSED,
            exit_type: ExitType::Return,
            exit_msgtype: MsgType::Zero,
            exit_session: None,
            exit_message: None,
            keys: ClientKeys::new(KeyTableRef::get_or_create(b"root")),
            message_timer: None,
            prompt: None,
            prompt_state: CmdFindState::default(),
            prompt_wait: None,
            session: None,
            last_session: None,
            pan_window: None,
            pan_ox: 0,
            pan_oy: 0,
            overlay: None,
            overlay_timer: None,
        }
    }
}

/// Create a new client.
/// Adds the client to `Server::clients` with a new `ClientId`, and
/// returns a pointer to it, which is valid until the client is freed.
/// valid for the lifetime of the registry entry.
pub unsafe fn server_client_create(fd: i32) -> *mut Client {
    unsafe {
        setblocking(fd, 0);

        let id = (*server_state()).new_client_id();
        let client = Rc::new(RefCell::new(Client::new(id)));
        let c: *mut Client = client.as_ptr();
        (*server_state()).clients.insert(id, client);
        cmdq_client_new(id);
        // c remains valid: the server owns the client, whose heap address
        // is stable.

        (*c).peer = proc_add_peer(fd, PeerHandler::Server(id));

        log_debug!("new client {:p} ({:?})", c, (*c).id);
        c
    }
}

/// Opens the terminal of client `id` if needed.
///
/// # Safety
/// The global options must exist.
pub unsafe fn server_client_open(id: ClientId) -> Result<(), String> {
    let opened = with_client_mut(id, |c| {
        if c.flags.intersects(ClientFlag::CONTROL) {
            return Ok(false);
        }

        // Compare client ttyname against /dev/tty and the names of stdin, stdout and stderr,
        // and refuse to reuse the server's own tty as a client tty.
        let tn_bytes: &[u8] = match c.ttyname.as_deref() {
            Some(s) => s.as_bytes(),
            None => return Err("can't use ".to_string()),
        };
        let is_tty_of = |fd: BorrowedFd<'_>| {
            rustix::termios::isatty(fd)
                && rustix::termios::ttyname(fd, Vec::new()).is_ok_and(|name| name.as_bytes() == tn_bytes)
        };
        let conflict = tn_bytes == b"/dev/tty"
            || is_tty_of(std::io::stdin().as_fd())
            || is_tty_of(std::io::stdout().as_fd())
            || is_tty_of(std::io::stderr().as_fd());
        if conflict {
            return Err(format!("can't use {}", c.ttyname.as_deref().unwrap_or("")));
        }

        if !c.flags.intersects(ClientFlag::TERMINAL) {
            return Err("not a terminal".to_string());
        }

        match tty_term_create(c) {
            Ok(term) => {
                // The utf8 feature makes the client one with UTF-8.
                if term.features().has_utf8() {
                    c.flags |= ClientFlag::UTF8;
                }
                let utf8 = c.flags.intersects(ClientFlag::UTF8);
                c.with_tty(|tty| tty_open(tty, term, utf8));
                c.mouse.reset_drag();
            }
            Err(cause) => {
                c.with_tty(|tty| {
                    tty.term = None;
                    tty_close(tty);
                });
                return Err(cause);
            }
        }
        Ok(true)
    });
    // The theme colours expand formats, which read the client.
    if opened.transpose()? == Some(true) {
        // SAFETY: the caller's.
        with_client(id, |c| unsafe { server_client_update_theme_colours(Some(c)) });
    }
    Ok(())
}

/// Works out the colours `c` draws theme colours in
/// (`server_client_update_theme_colours`). With `theme` set to terminal
/// each is its slot's ANSI colour. Otherwise each is the expanded
/// `dark-theme-*` or `light-theme-*` option of its slot, the default
/// colour when that is not a colour. The theme is light or dark as
/// forced by the option, or as the terminal's background says: the
/// terminal's own theme reports are not read yet (ENG-147).
///
/// # Safety
/// The global options must exist.
pub unsafe fn server_client_update_theme_colours(c: Option<&Client>) {
    unsafe {
        let Some(c) = c else {
            return;
        };

        let option = options_get_number(GLOBAL_OPTIONS, "theme");
        if option == 1 {
            c.set_theme_colours(ThemeColours::terminal());
            return;
        }

        let mut ft = format_create(Some(c), null_mut(), FORMAT_NONE, FormatFlags::FORMAT_NOJOBS);
        format_defaults(&mut ft, Some(c), None, None, None);

        // The theme the terminal reported, else the one its background
        // suggests.
        let light = match option {
            2 => true,
            3 => false,
            _ => match c.theme {
                colour::ClientTheme::Unknown => colour::colour_totheme(Colour::from_raw(c.tty_bg())) == colour::ClientTheme::Light,
                theme => theme == colour::ClientTheme::Light,
            },
        };
        let mut colours = ThemeColours::default();
        for (slot, colour) in COLOUR_THEME_TABLE.iter().zip(colours.0.iter_mut()) {
            let name = if light { slot.light_option } else { slot.dark_option };
            let value = options_get_string(GLOBAL_OPTIONS, name);
            let expanded = format_expand(&ft, value.to_bytes());
            let parsed = Colour::parse(&String::from_utf8_lossy(&expanded));
            if let Some(parsed) = parsed
                && !parsed.is_theme()
            {
                *colour = parsed.raw();
            }
        }
        c.set_theme_colours(colours);
    }
}

/// The client's terminal reported its theme (DSR 997): fires
/// client-light-theme or client-dark-theme, and with a new theme
/// updates the theme colours and redraws the client. The terminal's
/// colours are asked for again, and panes are not told of the theme
/// until they come (`server_client_report_theme`).
///
/// # Safety
/// The global options must exist.
unsafe fn server_client_report_theme(id: ClientId, theme: colour::ClientTheme) {
    unsafe {
        let Some(old) = with_client_mut(id, |c| {
            c.with_tty(|tty| tty.theme = theme);
            mem::replace(&mut c.theme, theme)
        }) else {
            return;
        };
        if theme == colour::ClientTheme::Light {
            events_fire_client("client-light-theme", id);
        } else {
            events_fire_client("client-dark-theme", id);
        }

        if theme != old {
            with_client(id, |c| server_client_update_theme_colours(Some(c)));
            with_client_mut(id, |c| {
                c.with_tty(|tty| {
                    if tty.flags.intersects(TtyFlags::TTY_OPENED) {
                        tty_invalidate(tty);
                    }
                });
                server_redraw_client(c);
            });
        }

        with_client(id, |c| c.with_tty(|tty| tty_repeat_requests(tty, true)));
    }
}

/// Lost the attached client `id`: a window it was the latest client of
/// gets the most recently active of the clients that still show it.
pub unsafe fn server_client_attached_lost(id: ClientId) {
    unsafe {
        log_debug!("lost attached client {:?}", id);

        // By this point the session in the client has been cleared so walk all
        // windows to find any with this client as the latest.
        for w in windows_iter() {
            if (*w).latest != Some(id) {
                continue;
            }

            let mut found: Option<(ClientId, Timestamp)> = None;
            for loop_ in live_client_ids() {
                if loop_ == id {
                    continue;
                }
                let shown = with_client(loop_, |c| {
                    let s = client_get_session(c);
                    (!s.is_null() && winlink_window((*s).curw_id()) == w).then_some(c.activity_time)
                });
                let Some(Some(time)) = shown else {
                    continue;
                };
                if found.is_none_or(|(_, latest)| time > latest) {
                    found = Some((loop_, time));
                }
            }
            if let Some((found, _)) = found {
                server_client_update_latest(found);
            }
        }
    }
}

thread_local! {
    /// Bumped whenever a client's session changes, see
    /// [`clients_generation`].
    static CLIENTS_GENERATION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A number that changes whenever a client moves to another session or
/// to none. With `Links::generation` it tells caches of which clients
/// show a window (`src/tty/shown.rs`) when to look again.
pub fn clients_generation() -> u64 {
    CLIENTS_GENERATION.get()
}

/// Notes that a client's session changed. Every assignment to
/// `client.session` calls it.
pub fn clients_moved() {
    CLIENTS_GENERATION.set(CLIENTS_GENERATION.get() + 1);
}

/// Get the client's current session as a raw pointer.
/// Returns null if no session is attached or the session has been freed.
#[inline]
pub unsafe fn client_get_session(c: &Client) -> *mut Session {
    unsafe {
        c.session
            .and_then(|id| session_from_id(id))
            .unwrap_or(null_mut())
    }
}

/// Get the client's last session as a raw pointer.
#[inline]
pub unsafe fn client_get_last_session(c: &Client) -> *mut Session {
    unsafe {
        c.last_session
            .and_then(|id| session_from_id(id))
            .unwrap_or(null_mut())
    }
}

/// Sets the session of client `id` to `s`, or to none when it is null.
/// The client is borrowed only while its own fields change: the focus,
/// size and activity updates reach other clients.
///
/// # Safety
/// `s` must be null or a valid session with a current window.
pub unsafe fn server_client_set_session(id: ClientId, s: *mut Session) {
    unsafe {
        let new_id = if s.is_null() { None } else { Some(SessionId((*s).id)) };
        let Some(old) = with_client_mut(id, |c| {
            let old = client_get_session(c);
            if !s.is_null() && c.session.is_some() && c.session != new_id {
                c.last_session = c.session;
            } else if s.is_null() {
                c.last_session = None;
            }
            c.session = new_id;
            c.flags |= ClientFlag::FOCUSED;
            old
        }) else {
            return;
        };
        clients_moved();

        if !old.is_null() && !(*old).curw().is_none() {
            window_update_focus(winlink_window((*old).curw_id()));
        }
        if !s.is_null() {
            // The latest client first, so window-size latest sizes the
            // window for it (also when only the session of a group changes).
            (*winlink_window((*s).curw_id())).latest = Some(id);
            recalculate_sizes();
            window_update_focus(winlink_window((*s).curw_id()));
            session_update_activity(s, None);
            session_theme_changed(s);
            (*s).last_attached_time = Timestamp::now();
            winlink_remove_flags((*s).curw_id().expect("current window"), WINLINK_ALERTFLAGS);
            alerts_check_session(&*s);
            with_client_mut(id, |c| tty_update_client_offset(c));
            status_timer_start(id);
            server_client_fire_session_changed(id, old);
            with_client_mut(id, server_redraw_client);
        }

        server_check_unattached();
        server_update_socket();
    }
}

/// Fires client-session-changed, with the new and old session.
///
/// # Safety
/// `c` must be a valid client, `old` null or a valid session.
unsafe fn server_client_fire_session_changed(id: ClientId, old: *mut Session) {
    unsafe {
        // The client is only borrowed while the payload is built.
        let Some(mut payload) = with_client(id, |c| crate::events::payload_for_client(c)) else {
            return;
        };
        if let Some(s) = payload.get("session").cloned() {
            payload.set("new_session", s);
        }
        if !old.is_null() {
            payload.set("old_session", crate::events::payload_session(old));
        }
        crate::events::events_fire("client-session-changed", payload, null_mut());
    }
}

/// Fires client-resized, with the new and old size.
///
/// # Safety
/// `c` must be a valid client.
unsafe fn server_client_fire_resized(id: ClientId, old_sx: u32, old_sy: u32) {
    unsafe {
        // The client is only borrowed while the payload is built.
        let Some(mut payload) = with_client(id, |c| {
            let mut payload = crate::events::payload_for_client(c);
            payload.set_uint("width", c.tty_size().sx);
            payload.set_uint("height", c.tty_size().sy);
            payload
        }) else {
            return;
        };
        payload.set_uint("old_width", old_sx);
        payload.set_uint("old_height", old_sy);
        crate::events::events_fire("client-resized", payload, null_mut());
    }
}

/// Lost the client `id`: it is marked dead, what it held is let go and it
/// is freed once nothing waits on it. The client is borrowed per step,
/// as its overlay, files, queue and events run code that reaches clients.
pub unsafe fn server_client_lost(id: ClientId) {
    unsafe {
        // New sessions no longer take a lost client's directory while the
        // configuration loads (3.8).
        if CFG_CLIENT == Some(id) {
            CFG_CLIENT = None;
        }
        if with_client_mut(id, |c| c.flags |= ClientFlag::DEAD).is_none() {
            return;
        }

        server_client_clear_overlay(id);
        with_client_mut(id, |c| {
            status_prompt_clear(c);
            status_message_clear(c);
        });

        file_client_lost(id);
        with_client_mut(id, |c| c.windows.clear());

        log_debug!("lost client {:?}", id);

        // Let commands waiting in wait-for go, so they and the client are
        // freed instead of waiting forever.
        crate::wait_channel::wait_for_client_lost(id);
        cmdq_next(Some(id));

        let Some((attached, closed)) = with_client(id, |c| {
            let closed = !c.name.is_empty() && c.flags.intersects(ClientFlag::CONTROL | ClientFlag::TERMINAL);
            (c.flags.intersects(ClientFlag::ATTACHED), closed)
        }) else {
            return;
        };
        if attached {
            server_client_attached_lost(id);
            events_fire_client("client-detached", id);
        }
        if closed {
            events_fire_client("client-closed", id);
        }

        let peer = with_client_mut(id, |c| {
            if c.flags.intersects(ClientFlag::CONTROL) {
                control_stop(c);
            }
            if c.flags.intersects(ClientFlag::TERMINAL) {
                c.with_tty(tty_free);
            }
            c.term_caps = Vec::new();

            status_free(c);
            input_cancel_requests(c);

            c.repeat_timer = None;
            c.click_timer = None;
            c.exit_timer = None;

            // The message stays in client.status until the client is dropped.
            c.message_timer = None;

            // As prompt_free in 3.8: the prompt goes, and the command that
            // waits for its answers.
            c.prompt = None;
            c.prompt_wait = None;

            format_lost_client(c);

            if c.out_fd != -1 {
                libc::close(c.out_fd);
            }
            // A control client's fd is the client's; a terminal client's is
            // its tty's, closed as it lets it go.
            if c.fd != -1 {
                libc::close(c.fd);
                c.fd = -1;
            }
            c.with_tty(|tty| tty.fd = None);
            mem::take(&mut c.peer)
        });
        if let Some(peer) = peer {
            proc_remove_peer(peer);
        }
        with_client(id, |c| server_client_free_when_done(c));

        server_add_accept(0); /* may be more file descriptors now */

        recalculate_sizes();
        server_check_unattached();
        server_update_socket();
    }
}

/// The ID of `c`, or None for a null client.
///
/// # Safety
/// `c` must be null or a valid client.
pub unsafe fn client_to_id(c: *const Client) -> Option<ClientId> {
    if c.is_null() { None } else { unsafe { Some((*c).id) } }
}

/// Look up a client by ID in the global registry.
///
/// Returns a raw pointer to the client, or `None` if the client has been freed
/// (removed from the registry). The returned pointer is valid as long as the
/// registry entry exists.
pub unsafe fn client_from_id(id: ClientId) -> Option<*mut Client> {
    unsafe {
        (*server_state()).clients
            .get(&id)
            .map(|c| c.as_ptr())
    }
}

/// Frees a lost client in the event loop's deferred work, once nothing
/// can run on it any more: its queue and its files are empty.
///
/// This is what C's reference count came to. `server_client_lost` runs the
/// client's queue one last time, and nothing runs a dead client's queue
/// after that, so a command left waiting there (run-shell, if-shell, a
/// file read, display-popup -E) keeps the client and its queue for good,
/// as in 3.8. A file's callbacks hold the file, which lives in the
/// client, so the last file to go calls this again. Everything else that
/// remembers the client holds its ID and finds nothing once it is freed.
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn server_client_free_when_done(c: &Client) {
    unsafe {
        if !server_client_can_free(c) {
            return;
        }
        let cid = c.id;
        defer(Box::new(move || server_client_free_deferred(cid)));
    }
}

/// Whether a client is lost and nothing waits on it.
fn server_client_can_free(c: &Client) -> bool {
    c.flags.intersects(ClientFlag::DEAD)
        && cmdq_client_is_empty(c.id)
        && !file_client_has_files(c.id)
}

/// Frees a lost client: removes it from `Server::clients`, which drops
/// it. A client that got work again since it was deferred (a
/// command appended to its queue) stays.
unsafe fn server_client_free_deferred(cid: ClientId) {
    unsafe {
        match with_client(cid, server_client_can_free) {
            None => return,
            Some(false) => {
                log_debug!("not freeing client {}, it has work", cid.0);
                return;
            }
            Some(true) => log_debug!("free client {}", cid.0),
        }

        // Remove from the server, which drops the client.
        let removed = (*server_state()).clients.remove(&cid);
        debug_assert!(removed.is_some(), "client {cid:?} not found in registry");
        cmdq_client_free(cid);
        // The tty goes after the client, dropped outside the store.
        let tty = with_ttys(|ttys| ttys.remove(cid));
        drop(tty);
    }
}

/// Suspend a client.
pub unsafe fn server_client_suspend(c: &mut Client) {
    unsafe {
        let s: *mut Session = client_get_session(c);

        if s.is_null() || c.flags.intersects(CLIENT_UNATTACHEDFLAGS) {
            return;
        }

        c.with_tty(tty_stop_tty);
        c.flags |= ClientFlag::SUSPENDED;
        proc_send(c.peer, MsgType::Suspend, -1, null_mut(), 0);
    }
}

/// Detach a client.
pub unsafe fn server_client_detach(c: &mut Client, msgtype: MsgType) {
    unsafe {
        let s = client_get_session(c);

        if s.is_null() || c.flags.intersects(CLIENT_NODETACHFLAGS) {
            return;
        }

        c.flags |= ClientFlag::EXIT;

        c.exit_type = ExitType::Detach;
        c.exit_msgtype = msgtype;
        c.exit_session = Some((*s).name.to_string());
    }
}

/// Execute command to replace a client.
pub unsafe fn server_client_exec(c: &Client, cmd: &[u8]) {
    unsafe {
        let s = client_get_session(c);
        // The command goes to the client as a C string, so it ends at a NUL.
        let cmd = cmd.split(|&b| b == 0).next().unwrap_or_default();
        if cmd.is_empty() {
            return;
        }

        let shell = shell_or_default(if !s.is_null() {
            options_get_string((*s).options, "default-shell")
        } else {
            options_get_string(GLOBAL_S_OPTIONS, "default-shell")
        })
        .to_bytes_with_nul();

        // The command and the shell, each with its NUL.
        let mut msg = Vec::with_capacity(cmd.len() + 1 + shell.len());
        msg.extend_from_slice(cmd);
        msg.push(0);
        msg.extend_from_slice(shell);

        proc_send(c.peer, MsgType::Exec, -1, msg.as_ptr().cast(), msg.len());
    }
}

/// Works out the key of a mouse report from client `id`, and does what
/// the report means besides the key: the click timer, the end of a
/// drag, a modal pane closed by a click outside it and
/// focus-follows-mouse. The client is borrowed only while the report is
/// classified.
pub unsafe fn server_client_check_mouse(id: ClientId, event: &mut KeyEvent) -> KeyCode {
    unsafe {
        let m = &mut event.m;
        let double_click = event.key == Keyc::DoubleClick as u64;
        let classified = with_client_mut(id, |c| {
            let s = client_get_session(c);
            let view = server_client_mouse_view(c, s);
            let outcome = c.mouse.classify(m, double_click, &view);

            match outcome.timer {
                ClickTimer::Leave => (),
                ClickTimer::Stop => c.click_timer = None,
                ClickTimer::Start => {
                    c.click_timer = timer_add(
                        Duration::from_millis(KEYC_CLICK_TIMEOUT as u64),
                        Box::new(move || server_client_click_timer_fire(id)),
                    );
                }
            }
            (s, outcome)
        });
        let Some((s, outcome)) = classified else {
            return KEYC_UNKNOWN;
        };
        if outcome.released == Some(MouseDrag::CopySelection) {
            window_copy_drag_release(m);
        }
        if let Some(modal) = outcome.close_modal {
            let wp = window_pane_find_by_id(modal.0);
            if !wp.is_null() {
                server_kill_pane(wp);
            }
        }

        // focus-follows-mouse: moving into a pane selects it.
        if let Some(pane) = outcome.moved_into
            && options_get_number((*s).options, "focus-follows-mouse") != 0
        {
            let w = winlink_window((*s).curw_id());
            let wp = window_pane_find_by_id(pane.0);
            if !wp.is_null() && (*w).state.active != Some(PaneId((*wp).id)) {
                window_redraw_active_switch(w, wp);
                window_set_active_pane(w, wp, 1);
                server_redraw_window_borders(w);
                server_status_window(w);
            }
        }

        let key = outcome.key;
        if key != KEYC_UNKNOWN && log_get_level() != 0 {
            log_debug!("{} mouse key is {}", client_log_name(id), key_string_lookup_key(key, 1));
        }
        key
    }
}

/// Collect what a mouse report is classified against: the status line
/// and its ranges, the part of the current window the client shows and
/// the window's panes.
unsafe fn server_client_mouse_view(c: &Client, s: *mut Session) -> MouseView {
    unsafe {
        // What a range is to the mouse, with its pane, window or session
        // looked up.
        let status_hit = |sr: &StyleRange| match sr.kind {
            RangeType::None => StatusHit::Nothing,
            RangeType::Left => StatusHit::Left,
            RangeType::Right => StatusHit::Right,
            RangeType::Pane => {
                StatusHit::Pane((!window_pane_find_by_id(sr.argument).is_null()).then_some(PaneId(sr.argument)))
            }
            RangeType::Window => StatusHit::Window(
                winlink_find_by_index((*s).sid(), sr.argument as i32).map(|wl| WindowId((*winlink_window(wl)).id)),
            ),
            RangeType::Session => {
                StatusHit::Session(session_find_by_id(sr.argument).map(|_| SessionId(sr.argument)))
            }
            RangeType::User => StatusHit::User,
            RangeType::Control => StatusHit::Control(sr.argument),
        };
        let w = winlink_window((*s).curw_id());
        let ClientView { ox, oy, sx, sy, .. } = c.view;
        let status = c
            .status
            .entries()
            .iter()
            .map(|entry| {
                entry
                    .ranges()
                    .iter()
                    .map(|sr| StatusRange {
                        start: sr.start,
                        end: sr.end,
                        hit: status_hit(sr),
                    })
                    .collect()
            })
            .collect();
        let pane_box = |wp: *mut WindowPane| PaneBox {
            id: PaneId((*wp).id),
            window: WindowId((*window_pane_window(wp)).id),
            xoff: (*wp).xoff,
            yoff: (*wp).yoff,
            sx: (*wp).sx,
            sy: (*wp).sy,
            visible: window_pane_visible(wp),
            floating: window_pane_is_floating(&*window_pane_window(wp), PaneId((*wp).id)),
            no_border: window_pane_is_floating(&*window_pane_window(wp), PaneId((*wp).id))
                && window_pane_get_pane_lines(&*window_pane_window(wp), &*wp) == PaneLines::None,
            status: window_pane_get_pane_status(wp),
            ranges: (*wp)
                .status_ranges
                .iter()
                .map(|sr| PaneRange { start: sr.start, end: sr.end, argument: sr.argument })
                .collect(),
        };
        // Top first, as 3.8 walks them.
        let panes = (*w).state.panes.z_ids().iter().map(|&id| pane_box(window_pane_ptr(Some(id)))).collect();
        let last_pane = c.mouse.last_pane.and_then(|id| {
            let wp = window_pane_find_by_id(id.0);
            (!wp.is_null()).then(|| pane_box(wp))
        });
        MouseView {
            session: SessionId((*s).id),
            status_at: status_at_line(c),
            status_lines: status_line_size(c),
            status,
            ox,
            oy,
            sx,
            sy,
            window: WindowId((*w).id),
            pane_status: window_get_pane_status(&*w),
            panes,
            last_pane,
            modal: (*w).state.modal,
            modal_close_on_click: (*w).state.modal.is_some_and(|m| {
                let wp = window_pane_ptr(Some(m));
                !wp.is_null() && (*wp).flags.intersects(WindowPaneFlags::PANE_CLOSEONCLICK)
            }),
        }
    }
}

/// Track bracketed paste. The start and end keys turn it on and off and
/// are handled as ordinary keys. Returns whether `key` is inside a paste.
pub fn server_client_is_bracket_paste(c: &mut Client, key: KeyCode) -> bool {
    if key & KEYC_MASK_KEY == Keyc::PasteStart as u64 {
        c.flags |= ClientFlag::BRACKETPASTING;
        log_debug!("{}: bracket paste on", c.name);
        return false;
    }

    if key & KEYC_MASK_KEY == Keyc::PasteEnd as u64 {
        c.flags &= !ClientFlag::BRACKETPASTING;
        log_debug!("{}: bracket paste off", c.name);
        return false;
    }

    c.flags.intersects(ClientFlag::BRACKETPASTING)
}

/// Is this fast enough to probably be a paste? Keys that come quicker
/// than assume-paste-time after the previous one are treated as pasted
/// from the second one on. Not used when the terminal supports bracketed
/// paste, which says exactly what is pasted.
pub unsafe fn server_client_is_assume_paste(c: &mut Client) -> bool {
    unsafe {
        let s = client_get_session(c);
        if c.flags.intersects(ClientFlag::BRACKETPASTING) {
            return false;
        }
        let t = options_get_number_id((*s).options, option_id!("assume-paste-time"));
        if t == 0 {
            return false;
        }
        if c.with_tty_term(|t| tty_term_has(t, TtyCodeCode::Enbp)) {
            return false;
        }

        let tv = c.activity_time.minus(c.last_activity_time);
        if tv.sec == 0 && tv.usec < t * 1000 {
            if c.flags.intersects(ClientFlag::ASSUMEPASTING) {
                return true;
            }
            c.flags |= ClientFlag::ASSUMEPASTING;
            log_debug!("{}: assume paste on", c.name);
            return false;
        }
        if c.flags.intersects(ClientFlag::ASSUMEPASTING) {
            c.flags &= !ClientFlag::ASSUMEPASTING;
            log_debug!("{}: assume paste off", c.name);
        }
        false
    }
}

/// Has the latest client changed?
pub unsafe fn server_client_update_latest(id: ClientId) {
    unsafe {
        // Resizing the window changes clients, so none is borrowed here.
        let s = with_client(id, |c| client_get_session(c)).unwrap_or(null_mut());
        if s.is_null() {
            return;
        }
        let w = winlink_window((*s).curw_id());

        if (*w).latest == Some(id) {
            return;
        }
        (*w).latest = Some(id);

        if WindowSizeOption::try_from(options_get_number((*w).options, "window-size") as i32)
            == Ok(WindowSizeOption::Latest)
        {
            recalculate_size(w, 0);
        }

        events_fire_client("client-active", id);
    }
}

#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
pub unsafe fn server_client_key_callback(item: *mut CmdqItem, mut ev: KeyEvent, bytes: &KeyBytes) -> CmdRetval {
    unsafe {
        // The event changes on the way (a mouse key is worked out) and
        // goes by pointer to code that is not converted yet.
        let event: *mut KeyEvent = &raw mut ev;
        // A client named by the event that is gone does nothing, as C's
        // dead client (unattached) did.
        let cid = match (*event).client {
            Some(id) => id,
            None => match cmdq_client_id(item) {
                Some(id) => id,
                None => return CmdRetval::Normal,
            },
        };
        // The client is borrowed per step: the key may run anything.
        let Some((s, flags)) = with_client(cid, |c| (client_get_session(c), c.flags)) else {
            return CmdRetval::Normal;
        };

        // Run on every way out, with the key as it ended up (a mouse key
        // is worked out and a paste is none).
        let finish = move |key: KeyCode| {
            if !s.is_null() && key != Keyc::FocusOut as u64 {
                server_client_update_latest(cid);
            }
            CmdRetval::Normal
        };

        // Check the client is good to accept input.
        if s.is_null() || flags.intersects(CLIENT_UNATTACHEDFLAGS) {
            return finish((*event).key);
        }
        let read_only = flags.intersects(ClientFlag::READONLY);
        let mut key = (*event).key;
        let m = &raw mut (*event).m;
        let wl = (*s).curw_id();

        // Update the activity timer.
        let now = Timestamp::now();
        with_client_mut(cid, |c| {
            c.last_activity_time = c.activity_time;
            c.activity_time = now;
        });
        session_update_activity(s, Some(now));

        // Check for mouse keys.
        (*m).valid = false;
        if key == Keyc::Mouse as u64 || key == Keyc::DoubleClick as u64 {
            if read_only {
                return finish(key);
            }
            key = server_client_check_mouse(cid, &mut *event);
            if key == KEYC_UNKNOWN {
                return finish(key);
            }

            (*m).valid = true;
            (*m).key = key;

            // Mouse drag is in progress, so fire the callback (now that
            // the mouse event is valid).
            if (key & KEYC_MASK_KEY) == Keyc::Dragging as u64 {
                match with_client(cid, |c| c.mouse.drag_update).flatten() {
                    Some(MouseDrag::ResizePane) => {
                        resize_pane_mouse_update(cid, &*m);
                    }
                    Some(MouseDrag::CopySelection) => window_copy_drag_update(&*m),
                    Some(MouseDrag::ResizeFloating) => {
                        resize_floating_mouse_update(cid, &*m);
                    }
                    Some(MouseDrag::MoveFloating) => move_floating_mouse_update(cid, &*m),
                    Some(MouseDrag::NewPane) => new_pane_mouse_update(cid, &*m),
                    None => unreachable!("a drag in progress has an update"),
                }
                return finish(key);
            }
            (*event).key = key;
        }

        // Find affected pane.
        let mut fs = if KEYC_IS_MOUSE(key)
            && let Some(found) = CmdFindState::from_mouse(Some(&*m), CmdFindFlags::empty())
        {
            found
        } else {
            with_client_opt(Some(cid), |c| CmdFindState::from_client(c, CmdFindFlags::empty()))
                .unwrap_or_else(|| CmdFindState::cleared(CmdFindFlags::empty()))
        };
        let wp = fs.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

        // Send the key to the pane, pasted text as it was read.
        let forward = move |paste: bool| {
            // A read-only client's key goes nowhere, not even to a dead
            // pane it would close (upstream 99e3c06d, after 3.8).
            if read_only {
                return finish(key);
            }
            if !paste && server_client_handle_dead_key(wp, key) {
                return finish(key);
            }
            if paste {
                if !bytes.is_empty() && !wp.is_null() {
                    window_pane_paste(wp, key, bytes.as_slice());
                }
                return finish(KEYC_NONE);
            }
            if !wp.is_null() {
                // Every key from a client comes with its event, a mouse
                // one or not, as in C (a tree mode's t moves down then).
                window_pane_key(wp, Some(cid), s, wl, key, Some(&*m));
            }
            finish(key)
        };

        // Forward mouse keys if disabled.
        if KEYC_IS_MOUSE(key) && options_get_number_id((*s).options, option_id!("mouse")) == 0 {
            return forward(false);
        }

        // Write pasted text to the pane as it was received, without
        // key processing, so it cannot be read as key sequences.
        if with_client_mut(cid, |c| server_client_is_bracket_paste(c, key)) == Some(true) {
            return forward(true);
        }
        if !KEYC_IS_MOUSE(key)
            && key != Keyc::FocusIn as u64
            && key != Keyc::FocusOut as u64
            && (!key & KEYC_SENT) != 0
            && with_client_mut(cid, |c| server_client_is_assume_paste(c)) == Some(true)
        {
            return forward(true);
        }

        // A pane that captures all keys gets them unbound.
        if !wp.is_null()
            && (*wp).flags.intersects(WindowPaneFlags::PANE_CAPTUREALLKEYS)
            && !(*wp).flags.intersects(WindowPaneFlags::PANE_EXITED)
            && !KEYC_IS_MOUSE(key)
            && (*wp).modes.is_empty()
        {
            return forward(false);
        }

        // Focus events are not keys and cannot be bound, so they
        // go to the pane without ending a prefix or a repeat.
        if key == Keyc::FocusIn as u64 || key == Keyc::FocusOut as u64 {
            return forward(false);
        }

        // The key tables. A pane in a mode with a key table uses
        // that table while the client is in its default table.
        let mode_table = if with_client(cid, |c| server_client_is_default_key_table(c, &c.keys.table)) == Some(true)
            && !wp.is_null()
            && let Some(name) = window_pane_mode_run(wp, |mode, ctx| mode.key_table(ctx)).flatten()
        {
            Some(KeyTableRef::get_or_create(name.as_bytes()))
        } else {
            None
        };
        let so = (*s).options;
        let options = KeyOptions {
            prefix: options_get_number_id(so, option_id!("prefix")) as KeyCode,
            prefix2: options_get_number_id(so, option_id!("prefix2")) as KeyCode,
            prefix_timeout: options_get_number_id(GLOBAL_OPTIONS, option_id!("prefix-timeout"))
                as u64,
            repeat_time: options_get_number_id(so, option_id!("repeat-time")) as u32,
            initial_repeat_time: options_get_number_id(so, option_id!("initial-repeat-time"))
                as u32,
        };
        let decided = with_client_mut(cid, |c| {
            let mut env = TablesEnv {
                default: server_client_with_default_key_table(c, <[u8]>::to_vec),
                activity: c.activity_time.as_duration(),
            };
            let outcome = c.keys.decide(&mut env, key, mode_table, options);
            if outcome.status {
                server_status_client(c);
            }
            if let KeyAction::Run { repeat_ms: Some(ms), .. } = &outcome.action {
                c.repeat_timer = None;
                c.repeat_timer = timer_add(
                    Duration::from_millis(u64::from(*ms)),
                    Box::new(move || server_client_repeat_timer_fire(cid)),
                );
            }
            outcome
        });
        let Some(outcome) = decided else {
            return finish(key);
        };
        match outcome.action {
            KeyAction::Done => finish(key),
            KeyAction::Forward => forward(false),
            KeyAction::Run { binding, .. } => {
                key_bindings_dispatch(&binding, item, Some(cid), Some(&*event), &raw mut fs);
                finish(key)
            }
        }
    }
}

/// Closes a dead pane whose remain-on-exit is key or failed-key when a
/// key would go to it. Mouse and paste keys do not count. Returns whether
/// the pane was closed and the key is used up.
///
/// # Safety
/// `wp` must be null or a valid pane.
unsafe fn server_client_handle_dead_key(wp: *mut WindowPane, key: KeyCode) -> bool {
    unsafe {
        if wp.is_null()
            || !(*wp).flags.intersects(WindowPaneFlags::PANE_EXITED)
            || KEYC_IS_MOUSE(key)
            || KEYC_IS_PASTE(key)
        {
            return false;
        }
        let remain_on_exit = options_get_number_id((*wp).options, option_id!("remain-on-exit"));
        if remain_on_exit != 3 && remain_on_exit != 4 {
            return false;
        }
        (*(*wp).options).set_number("remain-on-exit", 0);
        server_destroy_pane(wp, 0);
        true
    }
}

/// Handles a key from the client's terminal: an overlay, a menu or a
/// prompt takes it at once, otherwise it is queued. Returns whether it
/// was queued.
///
/// # Safety
/// The client's session must be valid or unset.
pub unsafe fn server_client_handle_key(id: ClientId, event: KeyEvent, bytes: KeyBytes) -> bool {
    unsafe { server_client_handle_key0(id, event, bytes, null_mut()).is_some() }
}

/// Handles a key like `server_client_handle_key`, but queues it after
/// `after` instead of at the end of the client's queue, so it runs in
/// order with the commands around it. Returns the queued item, or None
/// if the key was not queued.
///
/// # Safety
/// As `server_client_handle_key`, and `after` must be a valid item.
pub unsafe fn server_client_handle_key_after(
    id: ClientId,
    event: KeyEvent,
    after: *mut CmdqItem,
) -> Option<*mut CmdqItem> {
    unsafe { server_client_handle_key0(id, event, KeyBytes::default(), after) }
}

/// Passes a key to the menu of the client's window, if it has one
/// (`server_client_handle_menu_key`). A mouse position is moved into
/// the window: from the client's view, past the status lines, and off
/// the window (`u32::MAX`) on a status line. Returns whether the menu
/// took the key.
///
/// # Safety
/// The client must have a session.
unsafe fn server_client_handle_menu_key(id: ClientId, event: &KeyEvent) -> bool {
    unsafe {
        // The client is read for where the mouse is in the window, and
        // not borrowed while the menu takes the key.
        let moved = with_client(id, |c| {
            let w = winlink_window((*client_get_session(c)).curw_id());
            let mut new_event = *event;
            if KEYC_IS_MOUSE(event.key) {
                let m = &mut new_event.m;
                m.statusat = status_at_line(c);
                m.statuslines = status_line_size(c);

                let ClientView { ox, oy, .. } = c.view;
                m.report.x = m.report.x.wrapping_add(ox);
                if m.statusat == 0 {
                    if m.report.y < m.statuslines {
                        (m.report.x, m.report.y) = (u32::MAX, u32::MAX);
                    } else {
                        m.report.y = m.report.y - m.statuslines + oy;
                    }
                } else if m.statusat > 0 && m.report.y >= m.statusat as u32 {
                    (m.report.x, m.report.y) = (u32::MAX, u32::MAX);
                } else {
                    m.report.y += oy;
                }
            }
            (w, new_event)
        });
        let Some((w, new_event)) = moved else {
            return false;
        };
        let Some(md) = window_menu(w) else {
            return false;
        };

        match md.key(&new_event) {
            MenuKey::Stay => {}
            MenuKey::Redraw => server_redraw_window_menu(w),
            MenuKey::Close => menu_close(w),
            MenuKey::Choose(n) => {
                // Taken out first: the owner and the command may change
                // the window's menu.
                if let Some(md) = (*w).menu.take() {
                    menu_choose(id, md, n);
                    menu_closed(w);
                }
            }
        }
        true
    }
}

/// Handles a key for client `id`, see `server_client_handle_key`. The
/// client is borrowed per step: an overlay, a menu, a mode or a prompt
/// that takes the key may reach any client.
unsafe fn server_client_handle_key0(
    id: ClientId,
    mut event: KeyEvent,
    bytes: KeyBytes,
    after: *mut CmdqItem,
) -> Option<*mut CmdqItem> {
    unsafe {
        let (s, flags) = with_client(id, |c| (client_get_session(c), c.flags))?;

        // Check the client is good to accept input.
        if s.is_null() || flags.intersects(CLIENT_UNATTACHEDFLAGS) {
            return None;
        }

        // Theme reports are handled before overlays, so they work also
        // when a popup is open.
        if event.key == Keyc::ReportLightTheme as KeyCode {
            server_client_report_theme(id, colour::ClientTheme::Light);
            return None;
        }
        if event.key == Keyc::ReportDarkTheme as KeyCode {
            server_client_report_theme(id, colour::ClientTheme::Dark);
            return None;
        }

        // Key presses in overlay mode and the command prompt are a special
        // case. The queue might be blocked so they need to be processed
        // immediately rather than queued.
        if !flags.intersects(ClientFlag::READONLY) {
            let ignored = with_client_mut(id, |c| match c.status.message_key() {
                line::MessageKey::NoMessage => false,
                line::MessageKey::Ignore => true,
                line::MessageKey::Clear => {
                    status_message_clear(c);
                    false
                }
            });
            if ignored != Some(false) {
                return None;
            }
            if let Some(done) = crate::overlay::overlay_key(id, &event) {
                match done {
                    0 => return None,
                    1 => {
                        server_client_clear_overlay(id);
                        return None;
                    }
                    _ => (),
                }
            }
            server_client_clear_overlay(id);

            // A modal pane may close on Escape or C-c, and a pane that
            // captures all keys gets them before the menu, the prompt and
            // the key bindings.
            let wl = (*s).curw_id();
            let wp = window_active_pane(winlink_window(wl));
            if !wp.is_null() {
                let flags = (*wp).flags;
                let modal = (*winlink_window(wl)).state.modal == Some(PaneId((*wp).id));
                if modal
                    && flags.intersects(WindowPaneFlags::PANE_CLOSEONCANCEL)
                    && (event.key == 0o33 || event.key == b'c' as KeyCode | KEYC_CTRL)
                {
                    server_kill_pane(wp);
                    return None;
                }
                if flags.intersects(WindowPaneFlags::PANE_CAPTUREALLKEYS)
                    && (*wp).modes.is_empty()
                    && !KEYC_IS_MOUSE(event.key)
                    && !flags.intersects(WindowPaneFlags::PANE_EXITED)
                {
                    window_pane_key(wp, Some(id), s, wl, event.key, Some(&event.m));
                    return None;
                }
            }
            if server_client_handle_menu_key(id, &event) {
                return None;
            }
            // A key the prompt did not use, or a cursor key that left an
            // incremental prompt, goes on to the key bindings.
            if with_client(id, |c| c.prompt.is_some()) == Some(true)
                && matches!(
                    status_prompt_key(id, event.key, Some(&event.m)),
                    KeyResult::Handled | KeyResult::Close
                )
            {
                return None;
            }

            // Then a pane prompt: the active pane's, or the first visible
            // pane with one. A pane prompt keeps cursor keys, and mouse
            // keys it does not use go nowhere.
            let w = winlink_window((*s).curw_id());
            let mut wp = (*w).state.active.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
            if wp.is_null() || !prompt::window_pane_has_prompt(wp) {
                wp = window_panes(w)
                    .find(|&p| prompt::window_pane_has_prompt(p) && window_pane_visible(p))
                    .unwrap_or(null_mut());
            }
            if !wp.is_null() && prompt::window_pane_has_prompt(wp) && window_pane_visible(wp) {
                match prompt::window_pane_prompt_key(wp, id, event.key, Some(&event.m)) {
                    KeyResult::Handled | KeyResult::Close | KeyResult::Move => return None,
                    KeyResult::NotHandled if KEYC_IS_MOUSE(event.key) => return None,
                    KeyResult::NotHandled => {}
                }
            }
        }

        // Add the key to the queue so it happens after any commands queued by previous keys.
        if !after.is_null() {
            event.client = Some(id);
            return Some(cmdq_insert_after(after, cmdq_get_key(event, bytes)));
        }
        Some(cmdq_append(Some(id), cmdq_get_key(event, bytes)))
    }
}

/// Client functions that need to happen every loop.
pub unsafe fn server_client_loop() {
    unsafe {
        // Check for window resize. This is done before redrawing.
        for w in windows_iter() {
            server_client_check_window_resize(w);
        }

        // Notify modes that pane styles may have changed.
        for w in windows_iter() {
            for wp in window_panes(w) {
                if (*wp).flags.intersects(WindowPaneFlags::PANE_STYLECHANGED) {
                    window_pane_mode_run(wp, |mode, ctx| mode.style_changed(ctx));
                }
            }
        }

        // Check clients.
        for id in live_client_ids() {
            let attached = with_client_mut(id, |c| {
                server_client_check_exit(c, false);
                !client_get_session(c).is_null()
            });
            if attached == Some(true) {
                server_client_check_modes(id);
                server_client_check_redraw(id);
                with_client(id, |c| server_client_reset_state(c));
            }
        }

        // Any windows will have been redrawn as part of clients, so clear their flags now.
        for w in windows_iter() {
            for wp in window_panes(w) {
                if (*wp).fd != -1 {
                    server_client_check_pane_resize(wp);
                    server_client_check_pane_buffer(wp);
                }
                (*wp).flags &= !(WindowPaneFlags::PANE_REDRAW | WindowPaneFlags::PANE_ACTIVITY);
            }
            check_window_name(w);
        }

        // Send theme updates.
        for w in windows_iter() {
            for wp in window_panes(w) {
                window_pane_send_theme_update(wp);
            }
        }
    }
}

/// Check if window needs to be resized.
pub unsafe fn server_client_check_window_resize(w: *mut Window) {
    unsafe {
        if !(*w).state.resize_pending {
            return;
        }

        // Only a window that is current in an attached session is
        // resized now (C's loop ends with wl NULL otherwise).
        let shown = (*w).winlinks().into_iter().any(|wl| {
            let s = session_from_id(wl.session).unwrap_or(null_mut());
            !s.is_null() && (*s).attached != 0 && (*s).curw_id() == Some(wl.id)
        });
        if !shown {
            return;
        }

        log_debug!(
            "{}: resizing window @{}",
            "server_client_check_window_resize",
            (*w).id
        );
        resize_window(
            w,
            (*w).state.new_sx,
            (*w).state.new_sy,
            (*w).state.new_xpixel as i32,
            (*w).state.new_ypixel as i32,
        );
    }
}

/// Resize timer callback: logs expiry and allows the next resize check.
unsafe fn server_client_resize_timer_fire(pid: PaneId) {
    unsafe {
        let wp = pane_ptr_from_id(Some(pid));
        if wp.is_null() {
            return;
        }
        log_debug!(
            "{}: %%{} resize timer expired",
            "server_client_resize_timer",
            (*wp).id
        );
        (*wp).resize_timer = None;
    }
}

/// Check if pane should be resized.
pub unsafe fn server_client_check_pane_resize(wp: *mut WindowPane) {
    unsafe {
        let mut timeout_usec: i64 = 250000;

        let queue = &mut (*wp).resize_queue;
        if queue.is_empty() {
            return;
        }

        if (*wp).resize_timer.is_some() {
            return;
        }

        log_debug!(
            "{}: %%{} needs to be resized",
            "server_client_check_pane_resize",
            (*wp).id
        );
        for r in queue.iter() {
            log_debug!(
                "queued resize: {}x{} -> {}x{}",
                r.osx,
                r.osy,
                r.sx,
                r.sy
            );
        }

        // There are three cases that matter:
        //
        // - Only one resize. It can just be applied.
        //
        // - Multiple resizes and the ending size is different from the
        //   starting size. We can discard all resizes except the most recent.
        //
        // - Multiple resizes and the ending size is the same as the starting
        //   size. We must resize at least twice to force the application to
        //   redraw. So apply the first and leave the last on the queue for
        //   next time.
        let len = queue.len();
        let first = queue[0];
        let last = queue[len - 1];
        if len == 1 {
            // Only one resize.
            window_pane_send_resize(wp, first.sx, first.sy);
            queue.clear();
        } else if last.sx != first.osx || last.sy != first.osy {
            // Multiple resizes ending up with a different size.
            window_pane_send_resize(wp, last.sx, last.sy);
            queue.clear();
        } else {
            // Multiple resizes ending up with the same size. There will
            // not be more than one to the same size in succession so we
            // can just use the last-but-one on the list and leave the last
            // for later. We reduce the time until the next check to avoid
            // a long delay between the resizes.
            let second_last = queue[len - 2];
            window_pane_send_resize(wp, second_last.sx, second_last.sy);
            // Keep only the last entry
            let kept = last;
            queue.clear();
            queue.push(kept);
            timeout_usec = 10000;
        }
        let pid = PaneId((*wp).id);
        (*wp).resize_timer = timer_add(
            Duration::from_micros(timeout_usec as u64),
            Box::new(move || server_client_resize_timer_fire(pid)),
        );
    }
}

/// Check pane buffer size.
pub unsafe fn server_client_check_pane_buffer(wp: *mut WindowPane) {
    unsafe {
        let mut minimum: usize;
        let mut off = 1;
        let mut attached_clients = 0;

        // Work out the minimum used size. This is the most that can be removed
        // from the buffer.
        minimum = (*wp).offset.used;
        if (*wp).pipe_fd != -1 && (*wp).pipe_offset.used < minimum {
            minimum = (*wp).pipe_offset.used;
        }
        each_client(|c| {
            if client_get_session(c).is_null() {
                return;
            }
            attached_clients += 1;

            if !c.flags.intersects(ClientFlag::CONTROL) {
                off = 0;
                return;
            }
            match control_pane_offset(c, wp) {
                ControlPaneOffset::None => off = 0,
                ControlPaneOffset::Off => {}
                ControlPaneOffset::Ready { offset, full } => {
                    if !full {
                        off = 0;
                    }
                    if offset.used < minimum {
                        minimum = offset.used;
                    }
                }
            }
        });
        if attached_clients == 0 {
            off = 0;
        }
        minimum -= (*wp).base_offset;
        if minimum != 0 {
            // Drain the buffer.
            log_debug!(
                "{}: %%{} has {} minimum (of {}) bytes used",
                "server_client_check_pane_buffer",
                (*wp).id,
                minimum,
                (*wp).event_input.len()
            );
            (*wp).event_input.drain(minimum);

            // Adjust the base offset. If it would roll over, all the offsets into
            // the buffer need to be adjusted.
            if (*wp).base_offset > (usize::MAX - minimum) {
                // log_debug("%s: %%%u base offset has wrapped", function_name!(), (*wp).id);
                (*wp).offset.used -= (*wp).base_offset;
                if (*wp).pipe_fd != -1 {
                    (*wp).pipe_offset.used -= (*wp).base_offset;
                }
                let base = (*wp).base_offset;
                each_client_mut(|c| {
                    if !client_get_session(c).is_null() && c.flags.intersects(ClientFlag::CONTROL) {
                        control_rebase_pane_offset(c, wp, base);
                    }
                });
                (*wp).base_offset = minimum;
            } else {
                (*wp).base_offset += minimum;
            }
        }

        // If there is data remaining, and there are no clients able to consume
        // it, do not read any more. This is true when there are attached
        // clients, all of which are control clients which are not able to
        // accept any more data.
        // log_debug("%s: pane %%%u is %s", function_name!(), (*wp).id, off ? "off" : "on");
        if off != 0 {
            (*wp).event_read = None;
        } else {
            window_pane_arm_read(wp);
        }
    }
}

/// Update cursor position and mode settings. The scroll region and attributes
/// are cleared when idle (waiting for an event) as this is the most likely time
/// a user may interrupt tmux, for example with ~^Z in ssh(1). This is a
/// compromise between excessive resets and likelihood of an interrupt.
///
/// `tty_region`, `tty_reset` and `tty_update_mode` already take care of not resetting
/// things that are already in their default state.
#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
pub unsafe fn server_client_reset_state(c: &Client) {
    unsafe {
        let w = winlink_window((*client_get_session(c)).curw_id());
        let wp = server_client_get_pane(c);
        let mut s: *const Screen = null();
        let oo = (*client_get_session(c)).options;
        let mut mode = ModeFlag::empty();
        let mut pane_mode = ModeFlag::empty();
        let mut cursor;

        let mut cx = 0;
        let mut cy = 0;

        if c
            .flags
            .intersects(ClientFlag::CONTROL | ClientFlag::SUSPENDED)
        {
            return;
        }

        // Get mode from overlay if any, then the window's menu, else from
        // screen.
        let mut menu = window_menu(w);
        if c.overlay.is_some() {
            if let Some((os, ox_, oy_)) = crate::overlay::overlay_mode(c) {
                (s, cx, cy) = (os, ox_, oy_);
            }
        } else if let Some(md) = &mut menu {
            (cx, cy) = md.state.cursor();
            s = &raw mut md.s;
        } else if c.prompt.is_none() {
            s = (*wp).active_screen();
        } else {
            // The prompt's screen, whose cursor style the prompt set.
            s = c.status.active();
        }
        if !s.is_null() {
            mode = (*s).mode;
        }
        if log_get_level() != 0 {
            // log_debug( "%s: client %s mode %s", function_name!(), c.name, screen_mode_to_string(mode),);
        }

        // Move cursor to pane cursor and offset.
        if c.prompt.is_some() {
            cy = status_prompt_screen_line(c);
            cx = c.status.prompt_cx;
        } else if c.overlay.is_none() && menu.is_some() {
            // The menu's cursor is in the window: on the terminal if the
            // client shows that part of the window.
            let ClientView { ox, oy, sx, sy, .. } = c.view;
            if cx < ox || cx >= ox + sx || cy < oy || cy >= oy + sy {
                mode &= !ModeFlag::MODE_CURSOR;
            } else {
                cx -= ox;
                cy -= oy;
                if status_at_line(c) == 0 {
                    cy += status_line_size(c);
                }
            }
        } else if c.overlay.is_none()
            && let Some((px, py, shown)) = prompt::server_client_prompt_cursor(c, wp)
        {
            // The cursor of a pane prompt, in its style.
            cx = px;
            cy = py;
            mode &= !ModeFlag::MODE_CURSOR;
            if shown {
                mode |= ModeFlag::MODE_CURSOR;
            }
        } else if c.overlay.is_none() {
            cursor = 0;
            pane_mode = (*s).mode;
            let ClientView { ox, oy, sx, sy, .. } = c.view;
            // Signed as in C.
            let x = (*wp).xoff.wrapping_add((*s).cx as i32);
            let y = (*wp).yoff.wrapping_add((*s).cy as i32);
            if x >= ox as i32 && x <= ox as i32 + sx as i32 && y >= oy as i32 && y <= oy as i32 + sy as i32 {
                cursor = 1;

                cx = x.wrapping_sub(ox as i32) as u32;
                cy = y.wrapping_sub(oy as i32) as u32;

                if status_at_line(c) == 0 {
                    cy += status_line_size(c);
                }
            }
            if cursor == 0 {
                mode &= !ModeFlag::MODE_CURSOR;
            }
        }
        // A pane that holds its output back (synchronized output) leaves
        // the cursor where and how the terminal has it.
        let sync = pane_mode.intersects(ModeFlag::MODE_SYNC);
        if sync {
            s = null();
        }

        // Set mouse mode if requested. To support dragging, always use button
        // mode. focus-follows-mouse needs all motion, to see the mouse move.
        if options_get_number(oo, "mouse") != 0 {
            if c.overlay.is_none() && menu.is_none() {
                mode &= !ALL_MOUSE_MODES;
                for loop_ in window_panes(w) {
                    if (*(*loop_).active_screen())
                        .mode
                        .intersects(ModeFlag::MODE_MOUSE_ALL)
                    {
                        mode |= ModeFlag::MODE_MOUSE_ALL;
                    }
                }
            }
            if options_get_number(oo, "focus-follows-mouse") != 0 {
                mode |= ModeFlag::MODE_MOUSE_ALL;
            } else if !mode.intersects(ModeFlag::MODE_MOUSE_ALL) {
                mode |= ModeFlag::MODE_MOUSE_BUTTON;
            }
        }

        // Clear bracketed paste mode if at the prompt.
        if c.overlay.is_none() && c.prompt.is_some() {
            mode &= !ModeFlag::MODE_BRACKETPASTE;
        }

        // Everything is worked out: now the terminal. The cursor modes
        // that synchronized output keeps are apart from the mouse and
        // paste modes set above.
        let look = s.as_ref();
        c.with_tty(|tty| {
            // Disable the block flag.
            let flags = tty.flags & TtyFlags::TTY_BLOCK;
            tty.flags &= !TtyFlags::TTY_BLOCK;

            // Reset region and margin.
            tty_region_off(tty);
            tty_margin_off(tty);

            if sync {
                mode &= !CURSOR_MODES;
                mode |= tty.state.mode & CURSOR_MODES;
            } else {
                tty_cursor(tty, cx, cy);
            }

            // Set the terminal mode and reset attributes.
            tty_update_mode(tty, mode, look);
            tty_reset(tty);

            // All writing must be done, send a sync end (if it was started).
            tty_sync_end(tty);
            tty.flags |= flags;
        });
    }
}

fn server_client_repeat_timer_fire(cid: ClientId) {
    // SAFETY: called from the event loop with no client borrowed. The
    // client is found by its id, and its session is valid or unset.
    unsafe {
        with_client_mut(cid, |c| {
            let mut env = TablesEnv {
                default: server_client_with_default_key_table(c, <[u8]>::to_vec),
                activity: c.activity_time.as_duration(),
            };
            if c.keys.repeat_expired(&mut env) {
                server_status_client(c);
            }
        });
    }
}

/// Forget pane `id`, which goes away or moves, in every client's mouse
/// state (3.8's `server_client_remove_pane`): a drag that stays with it
/// stops updating.
pub fn server_client_remove_pane(id: u32) {
    for c in live_client_ids() {
        with_client_mut(c, |c| c.mouse.remove_pane(PaneId(id)));
    }
}

/// The click timer fired: send a double click if the sequence was at a
/// second click (see `server/client/mouse.rs`).
fn server_client_click_timer_fire(cid: ClientId) {
    // SAFETY: called from the event loop with no client borrowed. The
    // client is found by its id, and its session is valid or unset.
    unsafe {
        log_debug!("click timer expired");
        let expired = with_client_mut(cid, |c| {
            c.click_timer = None;
            c.mouse.click_timer_expired()
        });
        if let Some(Some(m)) = expired {
            let event = KeyEvent {
                client: None,
                key: Keyc::DoubleClick as u64,
                m,
            };
            server_client_handle_key(cid, event, KeyBytes::default());
        }
    }
}

/// Start the exit timer unless it is already running. If the client has
/// not finished exiting when it fires, `server_client_exit_timer_fire`
/// stops waiting for it.
fn server_client_start_exit_timer(c: &mut Client) {
    if c.exit_timer.is_some() {
        return;
    }
    let cid = c.id;
    c.exit_timer = timer_add(
        Duration::from_secs(10),
        Box::new(move || server_client_exit_timer_fire(cid)),
    );
}

/// The exit timer fired. A client that was sent its exit message but did
/// not go away is dropped. A client that is still flushing output has
/// that output discarded and is sent its exit message.
fn server_client_exit_timer_fire(cid: ClientId) {
    // SAFETY: called from the event loop with no client borrowed. The
    // client is found by its id, and its session is valid or unset.
    unsafe {
        let Some(flags) = with_client_mut(cid, |c| {
            c.exit_timer = None;
            c.flags
        }) else {
            return;
        };
        if flags.intersects(ClientFlag::DEAD | ClientFlag::SUSPENDED) {
            return;
        }
        if flags.intersects(ClientFlag::EXITED) {
            log_debug!("client {:?} took too long to exit", cid);
            server_client_lost(cid);
        } else if flags.intersects(ClientFlag::EXIT) {
            log_debug!("client {:?} took too long to flush", cid);
            with_client_mut(cid, |c| server_client_check_exit(c, true));
        }
    }
}

/// Check if client should be exited.
/// Send the exit message to a client that should exit, once its output
/// has been written. If that takes too long the exit timer forces it:
/// with `force` set, pending output is discarded.
pub unsafe fn server_client_check_exit(c: &mut Client, force: bool) {
    unsafe {
        if c
            .flags
            .intersects(ClientFlag::DEAD | ClientFlag::EXITED)
        {
            return;
        }
        if !c.flags.intersects(ClientFlag::EXIT) {
            return;
        }

        if c.flags.intersects(ClientFlag::CONTROL) {
            if force {
                control_discard_all(&mut *c);
            } else {
                control_discard(&mut *c);
                if control_all_done(c) == 0 {
                    server_client_start_exit_timer(c);
                    return;
                }
            }
        }
        if !force && file_client_buffered(c.id) {
            server_client_start_exit_timer(c);
            return;
        }
        c.flags |= ClientFlag::EXITED;

        // Restart the timer: now wait for the client to go away.
        c.exit_timer = None;
        server_client_start_exit_timer(c);

        match c.exit_type {
            ExitType::Return => {
                // Pack as: i32 retval followed by an optional NUL-terminated message
                let msg_with_nul: Option<CString> = c
                    .exit_message
                    .as_deref()
                    .map(|s| CString::new(s).unwrap_or_default());
                let mut data = c.retval.to_ne_bytes().to_vec();
                if let Some(ref m) = msg_with_nul {
                    data.extend_from_slice(m.as_bytes_with_nul());
                }
                proc_send(c.peer, MsgType::Exit, -1, data.as_ptr().cast(), data.len());
            }
            ExitType::Shutdown => {
                proc_send(c.peer, MsgType::Shutdown, -1, null(), 0);
            }
            ExitType::Detach => {
                let name_c = CString::new(c.exit_session.as_deref().unwrap_or(""))
                    .unwrap_or_default();
                proc_send(
                    c.peer,
                    c.exit_msgtype,
                    -1,
                    name_c.as_ptr().cast(),
                    name_c.as_bytes_with_nul().len(),
                );
            }
        }
        // exit_session and exit_message are Option<String>, dropped by Box drop.
    }
}

thread_local! {
    /// The timer that wakes the loop to retry a deferred redraw, while it is
    /// pending.
    static REDRAW_TIMER: RefCell<Option<TimerHandle>> = const { RefCell::new(None) };
}

/// Fired once the terminal had time to drain. It does nothing itself, the
/// loop iteration it causes retries the redraw. Dropping the handle lets the
/// next deferred redraw start the timer again.
fn server_client_redraw_timer_fire() {
    log_debug!("redraw timer fired");
    REDRAW_TIMER.take();
}

// Check if modes need to be updated. Only modes in the current window are
// updated and it is done when the status line is redrawn.
pub unsafe fn server_client_check_modes(id: ClientId) {
    unsafe {
        // A mode may reach the client, so it is not borrowed while the
        // modes update.
        let Some((s, flags)) = with_client(id, |c| (client_get_session(c), c.flags)) else {
            return;
        };
        let w = winlink_window((*s).curw_id());

        if flags.intersects(ClientFlag::CONTROL | ClientFlag::SUSPENDED) {
            return;
        }
        if !flags.intersects(ClientFlag::REDRAWSTATUS) {
            return;
        }
        for wp in window_panes(w) {
            window_pane_mode_run(wp, |mode, ctx| mode.update(ctx));
        }
    }
}

/// Redraws client `id` if it or a pane of its window asks for it. The
/// client is borrowed per step: the redraw itself goes by its id.
///
/// # Safety
/// The client must have a session.
pub unsafe fn server_client_check_redraw(id: ClientId) {
    unsafe {
        let Some((s, flags, mode)) =
            with_client(id, |c| (client_get_session(c), c.flags, c.with_tty(|tty| tty.state.mode)))
        else {
            return;
        };
        let w = winlink_window((*s).curw_id());
        let mut client_flags: ClientFlag = ClientFlag::empty();

        if flags.intersects(ClientFlag::CONTROL | ClientFlag::SUSPENDED) {
            return;
        }

        // Work out if a redraw is actually needed. Panes are looked at
        // even when the client has other redraw flags: a deferred redraw
        // must remember them, because their flags are cleared after this
        // loop (3.8 keeps them in `redraw_panes` whatever else is set).
        let panes = window_panes(w).any(|wp| (*wp).flags.intersects(WindowPaneFlags::PANE_REDRAW));
        if panes {
            client_flags |= ClientFlag::REDRAWWINDOW;
        }
        let needed = panes || flags.intersects(CLIENT_ALLREDRAWFLAGS);
        if !needed {
            with_client_mut(id, |c| c.flags &= !ClientFlag::STATUSFORCE);
            return;
        }

        // If there is outstanding data, defer the redraw until it has been
        // consumed. A timer gets us out of the event loop and back here.
        // A deferred client redraws the whole window rather than keeping
        // track of which panes changed (as tmux 3.8 does).
        let deferred = with_client_mut(id, |c| {
            let (left, blocked) = c.with_tty(|tty| (tty.out.len(), tty.flags.intersects(TtyFlags::TTY_BLOCK)));
            if left == 0 && !blocked {
                return false;
            }
            log_debug!("redraw deferred ({} left)", left);
            c.flags |= client_flags;
            true
        });
        if deferred != Some(false) {
            if REDRAW_TIMER.with_borrow(Option::is_none) {
                log_debug!("redraw timer started");
                let timer = timer_add(Duration::from_micros(1000), Box::new(server_client_redraw_timer_fire));
                REDRAW_TIMER.set(timer);
            }
            return;
        }

        // Unfreeze the tty and turn off the cursor.
        let Some(tty_flags_) = with_client(id, |c| {
            c.with_tty(|tty| {
                let saved = tty.flags & (TtyFlags::TTY_BLOCK | TtyFlags::TTY_FREEZE | TtyFlags::TTY_NOCURSOR);
                tty.flags = (tty.flags & !(TtyFlags::TTY_BLOCK | TtyFlags::TTY_FREEZE)) | TtyFlags::TTY_NOCURSOR;
                saved
            })
        }) else {
            return;
        };

        // If not redrawing the entire window, redraw each pane that needs it.
        if !flags.intersects(ClientFlag::REDRAWWINDOW) {
            for wp in window_panes(w) {
                if (*wp).flags.intersects(WindowPaneFlags::PANE_REDRAW) {
                    redraw_pane(id, wp);
                }
            }
        }

        // Set titles and do the redraw if there are redraw flags (and we are
        // not here just to redraw panes).
        if with_client(id, |c| c.flags.intersects(CLIENT_ALLREDRAWFLAGS)) == Some(true) {
            let titles = options_get_number((*s).options, "set-titles") != 0;
            if titles {
                server_client_set_title(id);
            }
            with_client_mut(id, |c| {
                if titles {
                    server_client_set_path(c);
                }
                server_client_set_progress_bar(c);
            });
            redraw_screen(id);
        }

        with_client_mut(id, |c| {
            // Put the tty back how it was. The output buffer was empty, so
            // record how many bytes the redraw generated.
            c.with_tty(|tty| {
                tty.flags = (tty.flags & !TtyFlags::TTY_NOCURSOR) | (tty_flags_ & TtyFlags::TTY_NOCURSOR);
                tty_update_mode(tty, mode, None);
                tty.flags =
                    (tty.flags & !(TtyFlags::TTY_BLOCK | TtyFlags::TTY_FREEZE | TtyFlags::TTY_NOCURSOR)) | tty_flags_;
                tty.redraw = tty.out.len();
            });

            // All the redraw flags can now be cleared.
            c.flags &= !(CLIENT_ALLREDRAWFLAGS | ClientFlag::STATUSFORCE);
        });
    }
}

/// Sets the title of the terminal of client `id` from set-titles-string.
/// The title is expanded first, which reads the client, and the client
/// is changed after.
///
/// # Safety
/// The client must have a session.
pub unsafe fn server_client_set_title(id: ClientId) {
    unsafe {
        let title = with_client(id, |c| {
            let s = client_get_session(c);
            let template = options_get_string((*s).options, "set-titles-string");

            let mut ft = format_create(Some(c), null_mut(), FORMAT_NONE, FormatFlags::empty());
            format_defaults(&mut ft, Some(c), None, None, None);
            format_expand_time(&ft, template.to_bytes())
        });
        let Some(title) = title else {
            return;
        };
        let new_title = String::from_utf8_lossy(&title).into_owned();
        with_client_mut(id, |c| {
            if c.title.as_deref() != Some(new_title.as_str()) {
                c.with_tty(|tty| tty_set_title(tty, &title));
                c.title = Some(new_title);
            }
        });
    }
}

/// Set client path.
pub unsafe fn server_client_set_path(c: &mut Client) {
    unsafe {
        let s = client_get_session(c);

        if (*s).curw().is_none() {
            return;
        }
        let active = window_active_pane(winlink_window((*s).curw_id()));
        let path = (*active).term.base.path.as_deref().unwrap_or(c"");
        let new_path = path.to_string_lossy().into_owned();
        if c.path.as_deref() != Some(new_path.as_str()) {
            c.with_tty(|tty| tty_set_path(tty, path.to_bytes()));
            c.path = Some(new_path);
        }
    }
}

/// Passes the progress bar of the active pane of the client's current
/// window on to the client's terminal, when it changed since the
/// terminal was told (`server_client_set_progress_bar`).
///
/// # Safety
/// `c` must be a valid client with a session and an open tty.
pub unsafe fn server_client_set_progress_bar(c: &mut Client) {
    unsafe {
        let s = client_get_session(c);
        if (*s).curw().is_none() {
            return;
        }
        let active = window_active_pane(winlink_window((*s).curw_id()));
        if active.is_null() {
            return;
        }
        let bar = (*active).term.base.progress_bar;
        if bar == c.progress_bar {
            return;
        }
        c.progress_bar = bar;
        c.with_tty(|tty| tty_set_progress_bar(tty, bar));
    }
}

/// Dispatch message from client. A malformed message drops that client
/// (like C tmux 3.8) instead of taking the whole server down.
/// Handles a message from client `c`, or its loss when `msg` is None.
///
/// # Safety
/// The client's session must be valid or unset.
pub unsafe fn server_client_dispatch(msg: Option<&mut Message<'_>>, id: ClientId) {
    unsafe {
        if with_client(id, |c| c.flags.intersects(ClientFlag::DEAD)) != Some(false) {
            return;
        }

        let Some(msg) = msg else {
            server_client_lost(id);
            return;
        };

        if server_client_dispatch_message(id, msg) != 0 {
            log_debug!("client {:?} invalid message type {}", id, msg.hdr().type_);
            if let Some(peer) = with_client(id, |c| c.peer) {
                proc_kill_peer(peer);
            }
        }
    }
}

/// The terminal of client `id` changed size: the window sizes and the
/// overlay follow, with the client not borrowed.
fn server_client_resized(id: ClientId) {
    // SAFETY: called from the event loop with no client borrowed. The
    // client is found by its id, and its session is valid or unset.
    unsafe {
        let old = with_client(id, |c| {
            (!c.flags.intersects(ClientFlag::CONTROL)).then(|| (c.tty_size().sx, c.tty_size().sy))
        });
        if let Some(Some((old_sx, old_sy))) = old {
            server_client_update_latest(id);
            with_client(id, |c| {
                c.with_tty(tty_resize);
                c.with_tty(|tty| tty_repeat_requests(tty, false));
            });
            recalculate_sizes();
            if !crate::overlay::overlay_resize(id) {
                server_client_clear_overlay(id);
            }
            let attached = with_client_mut(id, |c| {
                server_redraw_client(c);
                !client_get_session(c).is_null()
            });
            if attached == Some(true) {
                server_client_fire_resized(id, old_sx, old_sy);
            }
        }
    }
}

/// A suspended client `id` is back: its terminal is started again and
/// it is redrawn.
fn server_client_wakeup(id: ClientId) {
    // SAFETY: called from the event loop with no client borrowed. The
    // client is found by its id, and its session is valid or unset.
    unsafe {
        let now = Timestamp::now();
        let woken = with_client_mut(id, |c| {
            if !c.flags.intersects(ClientFlag::SUSPENDED) {
                return None;
            }
            c.flags &= !ClientFlag::SUSPENDED;

            let s = client_get_session(c);
            if !c.has_tty_fd() || s.is_null() {
                return None;
            } /* exited already */

            c.activity_time = now;

            c.with_tty(tty_start_tty);
            c.mouse.reset_drag();
            server_redraw_client(c);
            Some(s)
        });
        if let Some(Some(s)) = woken {
            recalculate_sizes();
            session_update_activity(s, Some(now));
        }
    }
}

/// Handle one message from a client. Returns -1 if the message is
/// malformed, so the caller drops the client.
unsafe fn server_client_dispatch_message(id: ClientId, msg: &mut Message<'_>) -> i32 {
    unsafe {
        let datalen = msg.payload().len();

        let msg_type = match msg.msg_type() {
            Ok(msg_type) => msg_type,
            Err(unknown) => {
                // Newer peers may send messages we do not know. C tmux
                // ignores them too.
                log_debug!("unknown message type {}", unknown);
                return 0;
            }
        };
        match msg_type {
            MsgType::IdentifyClientPid
            | MsgType::IdentifyCwd
            | MsgType::IdentifyEnviron
            | MsgType::IdentifyFeatures
            | MsgType::IdentifyFlags
            | MsgType::IdentifyLongFlags
            | MsgType::IdentifyStdin
            | MsgType::IdentifyStdout
            | MsgType::IdentifyTerm
            | MsgType::IdentifyTerminfo
            | MsgType::IdentifyTtyName
            | MsgType::IdentifyDone => return server_client_dispatch_identify(id, msg_type, msg),
            MsgType::Command => {
                return with_client_mut(id, |c| server_client_dispatch_command(c, msg)).unwrap_or(0);
            }
            MsgType::Resize => {
                if datalen != 0 {
                    return -1;
                }

                server_client_resized(id);
            }
            MsgType::Exiting => {
                if datalen != 0 {
                    return -1;
                }
                server_client_set_session(id, null_mut());
                recalculate_sizes();
                with_client(id, |c| {
                    c.with_tty(tty_close);
                    proc_send(c.peer, MsgType::Exited, -1, null_mut(), 0);
                });
            }
            MsgType::Wakeup | MsgType::Unlock => {
                if datalen != 0 {
                    return -1;
                }

                server_client_wakeup(id);
            }
            MsgType::Shell => {
                if datalen != 0 {
                    return -1;
                }

                with_client(id, |c| server_client_dispatch_shell(c));
            }
            MsgType::WriteReady => return file_write_ready(id, msg),
            MsgType::WriteDone => return file_write_done(id, msg),
            MsgType::Read => return file_read_data(id, msg),
            MsgType::ReadDone => return file_read_done(id, msg),
            _ => (),
        }
        0
    }
}

/// Callback when command is not allowed.
pub unsafe fn server_client_read_only(item: *mut CmdqItem) -> CmdRetval {
    unsafe {
        cmdq_error!(item, "client is read-only");
        CmdRetval::Error
    }
}

/// Runs default-client-command for a client that was started without a
/// command: its list goes into the queue after this item, unless the
/// client is read-only and a command in it is not allowed for that.
unsafe fn server_client_default_command(item: *mut CmdqItem) -> CmdRetval {
    unsafe {
        let read_only = cmdq_client_id(item)
            .and_then(|id| with_client(id, |c| c.flags.intersects(ClientFlag::READONLY)));
        let cmdlist = options_get_command(GLOBAL_OPTIONS, "default-client-command");
        let new_item = if read_only == Some(true)
            && !cmdlist.all_have(CmdFlag::CMD_READONLY)
        {
            cmdq_get_closure("server_client_read_only", |item| server_client_read_only(item))
        } else {
            cmdq_get_command(&cmdlist, None)
        };
        cmdq_insert_after(item, new_item);
        CmdRetval::Normal
    }
}

/// Callback when command is done.
pub unsafe fn server_client_command_done(item: *mut CmdqItem) -> CmdRetval {
    unsafe {
        if let Some(id) = cmdq_client_id(item) {
            with_client_mut(id, |c| {
                if !c.flags.intersects(ClientFlag::ATTACHED) {
                    c.flags |= ClientFlag::EXIT;
                } else if !c.flags.intersects(ClientFlag::EXIT) {
                    if c.flags.intersects(ClientFlag::CONTROL) {
                        control_ready(c);
                    }
                    c.with_tty(tty_send_requests);
                }
            });
        }
        CmdRetval::Normal
    }
}

/// Handle command message. Returns -1 if the message is malformed.
pub unsafe fn server_client_dispatch_command(c: &mut Client, msg: &Message<'_>) -> i32 {
    unsafe {
        let id = Some(c.id);
        // Queue the error for the client, which then exits.
        let error = |c: &mut Client, cause: &[u8]| {
            cmdq_append(id, cmdq_get_error(cause));

            c.flags |= ClientFlag::EXIT;
        };

        if c.flags.intersects(ClientFlag::EXIT) {
            return 0;
        }

        let Some((data, buf)) = msg.read_prefix::<MsgCommand>() else {
            return -1;
        };
        if buf.last().is_some_and(|&b| b != b'\0') {
            return -1;
        }

        let Some(argv) = cmd_unpack_argv(buf, data.argc) else {
            error(c, b"command too long");
            return 0;
        };

        if argv.is_empty() {
            // default-client-command, read when the item runs.
            cmdq_append(
                id,
                cmdq_get_closure("server_client_default_command", |item| server_client_default_command(item)),
            );
            cmdq_append(
                id,
                cmdq_get_closure("server_client_command_done", |item| server_client_command_done(item)),
            );
            return 0;
        }

        let values = args_from_vector(&argv);
        let cmdlist = match cmd_parse_from_arguments(&values, None) {
            Ok(cmdlist) => cmdlist,
            Err(err) => {
                error(c, err.as_bytes());
                return 0;
            }
        };
        drop(values);
        drop(argv);

        let new_item = if c.flags.intersects(ClientFlag::READONLY)
            && !cmdlist.all_have(CmdFlag::CMD_READONLY)
        {
            cmdq_get_closure("server_client_read_only", |item| server_client_read_only(item))
        } else {
            cmdq_get_command(&cmdlist, None)
        };
        cmdq_append(id, new_item);
        cmdq_append(
            id,
            cmdq_get_closure("server_client_command_done", |item| server_client_command_done(item)),
        );

        0
    }
}

/// Handle identify message. Returns -1 if the message is malformed or
/// arrives after identification finished. When identification is done
/// client-created fires and the first client loads the configuration,
/// with the client not borrowed.
pub unsafe fn server_client_dispatch_identify(id: ClientId, msg_type: MsgType, msg: &mut Message<'_>) -> i32 {
    unsafe {
        let Some(result) = with_client_mut(id, |c| server_client_identify(c, msg_type, msg)) else {
            return 0;
        };
        if result != 0 || msg_type != MsgType::IdentifyDone {
            return result;
        }
        let flags = with_client(id, |c| c.flags).unwrap_or(ClientFlag::empty());
        if flags.intersects(ClientFlag::CONTROL | ClientFlag::TERMINAL) {
            events_fire_client("client-created", id);
        }

        // If this is the first client, load configuration files. Any later
        // clients are allowed to continue with their command even if the
        // config has not been loaded - they might have been run from inside it
        if !flags.intersects(ClientFlag::EXIT)
            && !CFG_FINISHED.load(atomic::Ordering::Acquire)
            && live_client_ids().first() == Some(&id)
        {
            start_cfg();
        }
        0
    }
}

/// Takes what an identify message says into the client, and with the
/// last one names the client and starts its control mode or terminal.
/// Returns -1 if the message is malformed or arrives after
/// identification finished.
#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
unsafe fn server_client_identify(c: &mut Client, msg_type: MsgType, msg: &mut Message<'_>) -> i32 {
    unsafe {
        if c.flags.intersects(ClientFlag::IDENTIFIED) {
            return -1;
        }

        let datalen = msg.payload().len();
        match msg_type {
            MsgType::IdentifyFeatures => {
                let Some(feat) = msg.read::<i32>() else {
                    return -1;
                };
                c.term_features |= features::Features::from_bits(feat);
                // log_debug("client %p IDENTIFY_FEATURES %s", c, tty_get_features(feat));
            }
            MsgType::IdentifyFlags => {
                let Some(flags) = msg.read::<i32>() else {
                    return -1;
                };
                c.flags |= ClientFlag::from_bits_retain(flags as u64);
                // log_debug("client %p IDENTIFY_FLAGS %#x", c, flags);
            }
            MsgType::IdentifyLongFlags => {
                let Some(longflags) = msg.read::<u64>() else {
                    return -1;
                };
                c.flags |= ClientFlag::from_bits_retain(longflags);
                // log_debug("client %p IDENTIFY_LONGFLAGS %#llx", c, (unsigned long long)longflags);
            }
            MsgType::IdentifyTerm => {
                let Some((_, bytes)) = msg.payload().split_last().filter(|(nul, _)| **nul == 0) else {
                    return -1;
                };
                let name = if bytes.is_empty() {
                    "unknown".to_string()
                } else {
                    String::from_utf8_lossy(bytes).into_owned()
                };
                c.term_name = Some(name);
                // log_debug("client %p IDENTIFY_TERM %s", c, data);
            }
            MsgType::IdentifyTerminfo => {
                // Up to the first NUL, as C's xstrdup copies it.
                let Some(cap) = msg.string() else {
                    return -1;
                };
                c.term_caps.push(cap.to_bytes().to_vec());
                // log_debug("client %p IDENTIFY_TERMINFO %s", c, data);
            }
            MsgType::IdentifyTtyName => {
                // Everything before the trailing NUL.
                let Some((_, bytes)) = msg.payload().split_last().filter(|(nul, _)| **nul == 0) else {
                    return -1;
                };
                std::ptr::write(
                    &raw mut c.ttyname,
                    Some(String::from_utf8_lossy(bytes).into_owned()),
                );
                // log_debug("client %p IDENTIFY_TTYNAME %s", c, data);
            }
            MsgType::IdentifyCwd => {
                let Some(cwd) = msg.string() else {
                    return -1;
                };
                // The directory is kept as its bytes, which need not be
                // UTF-8.
                let path = |p: &CStr| PathBuf::from(OsStr::from_bytes(p.to_bytes()));
                c.cwd = Some(if rustix::fs::access(cwd, rustix::fs::Access::EXEC_OK).is_ok() {
                    path(cwd)
                } else if let Some(home) = find_home() {
                    path(home)
                } else {
                    PathBuf::from("/")
                });
                // log_debug("client %p IDENTIFY_CWD %s", c, data);
            }
            MsgType::IdentifyStdin => {
                if datalen != 0 {
                    return -1;
                }
                c.fd = msg.take_fd().unwrap_or(-1);
                // log_debug("client %p IDENTIFY_STDIN %d", c, c.fd);
            }
            MsgType::IdentifyStdout => {
                if datalen != 0 {
                    return -1;
                }
                c.out_fd = msg.take_fd().unwrap_or(-1);
                // log_debug("client %p IDENTIFY_STDOUT %d", c, c.out_fd);
            }
            MsgType::IdentifyEnviron => {
                let Some(var) = msg.string() else {
                    return -1;
                };
                if var.to_bytes().contains(&b'=') {
                    c.environ.put(var.to_bytes(), EnvironFlags::empty());
                }
                // log_debug("client %p IDENTIFY_ENVIRON %s", c, data);
            }
            MsgType::IdentifyClientPid => {
                let Some(pid) = msg.read::<i32>() else {
                    return -1;
                };
                c.pid = pid;
                // log_debug("client %p IDENTIFY_CLIENTPID %ld", c, (long)c.pid);
            }
            _ => (),
        }

        if msg_type != MsgType::IdentifyDone {
            return 0;
        }
        c.flags |= ClientFlag::IDENTIFIED;

        c.name = match c.ttyname.as_deref() {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => format!("client-{}", c.pid),
        };
        // log_debug("client %p name is %s", c, c.name);

        // #[cfg(feature = "cygwin")] // I don't think rust even works on cygwin
        // {
        //     c.fd = open(c.ttyname, O_RDWR | O_NOCTTY);
        // }

        if c.flags.intersects(ClientFlag::CONTROL) {
            control_start(&mut *c);
        } else if c.fd != -1 {
            // The terminal goes to the tty, which closes it if it cannot
            // be used.
            // SAFETY: the fd came with MSG_IDENTIFY_STDIN and nothing
            // else owns it; the client gives it up here.
            let fd = OwnedFd::from_raw_fd(mem::replace(&mut c.fd, -1));
            if c.with_tty(|tty| tty_init(tty, fd)).is_ok() {
                c.with_tty(tty_resize);
                c.flags |= ClientFlag::TERMINAL;
            }
            libc::close(c.out_fd);
            c.out_fd = -1;
        }
        0
    }
}

/// Handle shell message.
pub unsafe fn server_client_dispatch_shell(c: &Client) {
    unsafe {
        let shell = shell_or_default(options_get_string(GLOBAL_S_OPTIONS, "default-shell")).to_bytes_with_nul();
        proc_send(c.peer, MsgType::Shell, -1, shell.as_ptr().cast(), shell.len());

        proc_kill_peer(c.peer);
    }
}

/// Get client working directory.
///
/// The clients are read for this call, so none may be borrowed to change.
///
/// # Safety
/// `s` must be null or a valid session.
pub unsafe fn server_client_get_cwd(c: Option<ClientId>, s: *const Session) -> PathBuf {
    unsafe {
        let from_session_ptr = |sp: *const Session| -> Option<PathBuf> {
            if !sp.is_null() { (*sp).cwd.clone() } else { None }
        };
        if !CFG_FINISHED.load(atomic::Ordering::Acquire)
            && let Some(p) = CFG_CLIENT.and_then(|id| with_client(id, |cfg| cfg.cwd.clone())).flatten()
        {
            return p;
        }
        // The client's own directory before it has a session, and the
        // session it has.
        let (own, session) = with_client_opt(c, |c| match c {
            Some(c) => {
                let session = client_get_session(c);
                (if session.is_null() { c.cwd.clone() } else { None }, session)
            }
            None => (None, null_mut()),
        });
        if let Some(p) = own {
            return p;
        }
        if let Some(p) = from_session_ptr(s) {
            return p;
        }
        if let Some(p) = from_session_ptr(session) {
            return p;
        }
        if let Some(home) = find_home() {
            return PathBuf::from(home.to_string_lossy().into_owned());
        }
        PathBuf::from("/")
    }
}

/// Get control client flags.
pub fn server_client_control_flags(c: &mut Client, next: &[u8]) -> ClientFlag {
    if next == b"pause-after" {
        c.pause_age = 0;
        ClientFlag::CONTROL_PAUSEAFTER
    } else if let Some(age) = next.strip_prefix(b"pause-after=").and_then(|age| scan_u32(age, 10)).map(|(age, _)| age) {
        c.pause_age = age.wrapping_mul(1000);
        ClientFlag::CONTROL_PAUSEAFTER
    } else if next == b"no-output" {
        ClientFlag::CONTROL_NOOUTPUT
    } else if next == b"wait-exit" {
        ClientFlag::CONTROL_WAITEXIT
    } else if next == b"new-layouts" {
        ClientFlag::CONTROL_NEWLAYOUTS
    } else {
        ClientFlag::empty()
    }
}

/// Set client flags.
pub unsafe fn server_client_set_flags(c: &mut Client, flags: &[u8]) {
    unsafe {
        let mut flag: ClientFlag;

        for token in flags.split(|&b| b == b',') {
            let (not, next) = match token.strip_prefix(b"!") {
                Some(name) => (true, name),
                None => (false, token),
            };

            if c.flags.intersects(ClientFlag::CONTROL) {
                flag = server_client_control_flags(c, next);
            } else {
                flag = ClientFlag::empty();
            }
            if next == b"read-only" {
                flag = ClientFlag::READONLY;
            } else if next == b"ignore-size" {
                flag = ClientFlag::IGNORESIZE;
            }
            if flag == ClientFlag::empty() {
                continue;
            }

            // log_debug("client %s set flag %s", c.name, next);
            if not {
                if c.flags.intersects(ClientFlag::READONLY) {
                    flag &= !ClientFlag::READONLY;
                }
                c.flags &= !flag;
            } else {
                c.flags |= flag;
            }
            if flag == ClientFlag::CONTROL_NOOUTPUT {
                control_reset_offsets(&mut *c);
            }
        }
        proc_send(
            c.peer,
            MsgType::Flags,
            -1,
            (&raw mut c.flags).cast(),
            size_of::<ClientFlag>(),
        );
    }
}

/// Client flags as a comma separated list, for the `client_flags` format.
/// Only the flags useful to show to users are listed.
pub fn server_client_get_flags(flags: ClientFlag, pause_age: u32) -> String {
    let mut names: Vec<String> = Vec::new();
    for (flag, name) in [
        (ClientFlag::ATTACHED, "attached"),
        (ClientFlag::FOCUSED, "focused"),
        (ClientFlag::CONTROL, "control-mode"),
        (ClientFlag::IGNORESIZE, "ignore-size"),
        (ClientFlag::CONTROL_NOOUTPUT, "no-output"),
        (ClientFlag::CONTROL_WAITEXIT, "wait-exit"),
        (ClientFlag::CONTROL_NEWLAYOUTS, "new-layouts"),
    ] {
        if flags.intersects(flag) {
            names.push(name.to_string());
        }
    }
    if flags.intersects(ClientFlag::CONTROL_PAUSEAFTER) {
        names.push(format!("pause-after={}", pause_age / 1000));
    }
    for (flag, name) in [
        (ClientFlag::READONLY, "read-only"),
        (ClientFlag::SUSPENDED, "suspended"),
        (ClientFlag::UTF8, "UTF-8"),
    ] {
        if flags.intersects(flag) {
            names.push(name.to_string());
        }
    }
    names.join(",")
}

/// Get client window.
pub fn server_client_get_client_window(c: &mut Client, id: u32) -> *mut ClientWindow {
    c.windows
        .get_mut(&id)
        .map_or(null_mut(), |cw| cw as *mut ClientWindow)
}

/// Add client window.
pub fn server_client_add_client_window(c: &mut Client, id: u32) -> NonNull<ClientWindow> {
    let cw = c.windows.entry(id).or_insert(ClientWindow { sx: 0, sy: 0 });
    NonNull::new(cw as *mut ClientWindow).unwrap()
}

/// Get the pane a client is looking at: the active pane of its session's
/// current window, or null without a session. tmux 3.5a could give each
/// client its own active pane (the active-pane client flag), 3.8 removed
/// that again.
pub unsafe fn server_client_get_pane(c: &Client) -> *mut WindowPane {
    unsafe {
        let s = client_get_session(c);
        if s.is_null() {
            return null_mut();
        }
        window_active_pane(winlink_window((*s).curw_id()))
    }
}

/// Prints to client `c`: to its control stream or its stdout when it is
/// a control client or has no session, otherwise into a view mode in
/// its pane. The client is borrowed only for the first.
pub unsafe fn server_client_print(c: Option<ClientId>, parse: i32, evb: &mut Evbuffer) {
    unsafe {
        // The message as C has it: the escaped buffer, or the buffer up
        // to its first NUL.
        let msg: Vec<u8> = if parse == 0 {
            utf8_stravis(
                evb.as_slice(),
                VisFlags::VIS_OCTAL | VisFlags::VIS_CSTYLE | VisFlags::VIS_NOSLASH,
            )
        } else {
            let data = evb.as_slice();
            data[..data.iter().position(|&b| b == 0).unwrap_or(data.len())].to_vec()
        };

        let Some(id) = c else {
            return;
        };
        let Some((detached, flags, pane)) =
            with_client(id, |c| (client_get_session(c).is_null(), c.flags, server_client_get_pane(c)))
        else {
            return;
        };
        let control = flags.intersects(ClientFlag::CONTROL);

        if detached || control {
            if !flags.intersects(ClientFlag::UTF8) {
                let sanitized = ByteText(utf8_sanitize(&msg));
                if control {
                    with_client_mut(id, |c| control_write!(c, "{}", sanitized));
                } else {
                    with_client(id, |c| file_print!(Some(c), "{}\n", sanitized));
                }
            } else if control {
                with_client_mut(id, |c| control_write!(c, "{}", ByteText(msg)));
            } else {
                // The bytes as they are, which need not be UTF-8
                // (show-environment prints names and values as they are).
                let mut line = msg;
                line.push(b'\n');
                with_client(id, |c| file_print_buffer(Some(c), &line));
            }
            return;
        }

        let Some(wp) = window_copy_view_mode(pane) else { return };
        if parse != 0 {
            while let Some(line) = evb.readline() {
                window_copy_add(wp, true, &line);
            }

            if !evb.is_empty() {
                window_copy_add(wp, true, evb.as_slice());
            }
        } else {
            window_copy_add(wp, false, &msg);
        }
    }
}
