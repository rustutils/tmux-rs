#![forbid(unsafe_code)]
//! The format variables: `#{session_name}`, `#{pane_id}` and the rest of
//! 3.8's table in format.c.
//!
//! A variable is a function of [`Vars`], what one lookup sees: the
//! session, winlink, window, pane and client of the format tree as
//! references, the paste buffer, the mouse event, and a [`VarsHost`]
//! for what crosses to other entities or leaves the process (links,
//! other clients, the marked pane, the mouse's pane, the OS). The
//! adapter in `src/format.rs` resolves the tree's IDs and makes the
//! references for one call only (`format_var_value`). No variable
//! changes anything.
//!
//! Every variable of the table is here (runs 71 to 74, the Linear
//! project document "Format callbacks design"). A mode adds its own
//! variables to a tree as functions of the same type
//! (`format_add_cb`).

mod buffer;
mod client_vars;
pub(crate) mod mouse;
mod pane_vars;
mod screen_vars;
mod server;
mod session_vars;
mod table;
mod window_vars;

#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::ffi::CString;

pub use table::TABLE;
use tmux_grid::GridCell;
use tmux_style::StyleRange;

use crate::window::mode::ScreenRef;
use crate::format::FormatType;
use crate::keys::mouse::MouseEvent;
use crate::links::{Winlink, WinlinkId};
use crate::modes::copy::CopyMode;
use crate::paste::PasteBuffer;
use crate::screen::Screen;
use crate::server::client::Client;
use crate::session::{Session, SessionId};
use crate::timestamp::Timestamp;
use crate::window::{PaneId, Window, WindowId, WindowMode, WindowPane};

/// What a variable gives: nothing (the variable is not set), bytes
/// (which need not be UTF-8, as option values and pane titles may not
/// be) or a time.
#[derive(Debug, Default, PartialEq, Eq)]
pub enum VarValue {
    #[default]
    None,
    Bytes(Cow<'static, [u8]>),
    Time(Timestamp),
}

impl VarValue {
    /// The value as bytes, empty for None and a time.
    pub fn into_bytes(self) -> Vec<u8> {
        match self {
            Self::Bytes(b) => b.into_owned(),
            Self::None | Self::Time(_) => Vec::new(),
        }
    }

    /// "1" for true and "0" for false, as C's flag variables.
    pub fn flag(set: bool) -> Self {
        if set { "1" } else { "0" }.into()
    }

    /// A number in decimal.
    pub fn number(n: impl std::fmt::Display) -> Self {
        n.to_string().into()
    }
}

impl From<Vec<u8>> for VarValue {
    fn from(value: Vec<u8>) -> Self {
        Self::Bytes(Cow::Owned(value))
    }
}

impl From<&'static [u8]> for VarValue {
    fn from(value: &'static [u8]) -> Self {
        Self::Bytes(Cow::Borrowed(value))
    }
}

impl From<String> for VarValue {
    fn from(value: String) -> Self {
        Self::Bytes(Cow::Owned(value.into_bytes()))
    }
}

impl From<&'static str> for VarValue {
    fn from(value: &'static str) -> Self {
        Self::Bytes(Cow::Borrowed(value.as_bytes()))
    }
}

/// What one lookup of a variable sees. The adapter makes it from a
/// format tree for one call.
pub struct Vars<'a> {
    /// What the tree was made for (the `session_format`,
    /// `window_format` and `pane_format` variables).
    pub kind: FormatType,
    pub session: Option<&'a Session>,
    pub winlink: Option<Winlink>,
    pub window: Option<&'a Window>,
    pub pane: Option<&'a WindowPane>,
    /// The client `format_defaults` was given.
    pub client: Option<&'a Client>,
    /// The client the tree was created for (3.8's `ft->client`), which
    /// decides the format of layouts.
    pub creator: Option<&'a Client>,
    pub buffer: Option<&'a PasteBuffer>,
    pub mouse: &'a MouseEvent,
    pub host: &'a dyn VarsHost,
}

/// A live client as the session variables see it.
#[derive(Clone, Debug)]
pub struct ClientSummary {
    pub name: Vec<u8>,
    /// Its session, when it has one that still exists.
    pub session: Option<SessionId>,
}

/// A session group.
#[derive(Clone, Debug)]
pub struct SessionGroup {
    pub name: String,
    /// How many sessions the group holds.
    pub size: usize,
    /// Its sessions that exist, in the order they joined.
    pub sessions: Vec<GroupMember>,
}

/// A session of a group.
#[derive(Clone, Debug)]
pub struct GroupMember {
    pub id: SessionId,
    pub name: String,
    /// How many clients are attached to it.
    pub attached: u32,
}

impl SessionGroup {
    /// How many clients the group's sessions have together.
    pub fn attached(&self) -> u32 {
        self.sessions.iter().map(|m| m.attached).sum()
    }
}

/// What a variable asks outside the entities of its lookup. The adapter
/// answers from the registries, the links and the OS.
pub trait VarsHost {
    /// The host name, None when it cannot be read.
    fn host_name(&self) -> Option<Vec<u8>>;
    /// The server's process ID.
    fn pid(&self) -> u32;
    /// The server's user ID.
    fn uid(&self) -> u32;
    /// The server's user name, None when it cannot be looked up.
    fn user(&self) -> Option<Vec<u8>>;
    /// The server's socket.
    fn socket_path(&self) -> Vec<u8>;
    /// The version this build prints.
    fn version(&self) -> &'static str;
    /// When the server started.
    fn start_time(&self) -> Timestamp;
    /// The configuration files loaded at start.
    fn config_files(&self) -> Vec<Vec<u8>>;
    /// The number the next session gets.
    fn next_session_id(&self) -> u32;
    /// How many sessions there are.
    fn session_count(&self) -> usize;

    /// A session's winlinks in index order.
    fn session_windows(&self, s: SessionId) -> Vec<Winlink>;
    /// A session's current winlink.
    fn session_current(&self, s: SessionId) -> Option<Winlink>;
    /// The windows a session used before its current one, most recent
    /// first.
    fn session_last_windows(&self, s: SessionId) -> Vec<Winlink>;
    /// The group a session is in.
    fn session_group(&self, s: SessionId) -> Option<SessionGroup>;
    /// A session's name, if it still exists.
    fn session_name(&self, s: SessionId) -> Option<String>;
    /// The session of the marked pane, while the mark is valid.
    fn marked_session(&self) -> Option<SessionId>;
    /// The winlink of the marked pane, while the mark is valid.
    fn marked_winlink(&self) -> Option<WinlinkId>;

    /// A window's winlinks, in the order they were linked.
    fn window_winlinks(&self, w: WindowId) -> Vec<Winlink>;
    /// Whether a window is linked more than once, in any sessions or
    /// groups.
    fn window_linked_anywhere(&self, w: WindowId) -> bool;
    /// How many sessions a window is in, a group counted once.
    fn window_linked_sessions(&self, w: WindowId) -> u32;
    /// Whether a window is zoomed, false when it is gone.
    fn window_zoomed(&self, w: WindowId) -> bool;
    /// Whether a window has a modal pane, false when it is gone.
    fn window_modal(&self, w: WindowId) -> bool;
    /// A number option of a window, from its options or the global ones.
    fn window_option(&self, w: &Window, name: &str) -> i64;

    /// Every live client, in the order of the server's list.
    fn clients(&self) -> Vec<ClientSummary>;
    /// A client's session, when it has one that still exists.
    fn client_session(&self, c: &Client) -> Option<SessionId>;

    /// Runs `f` on the window a pane is in, if it is in one.
    fn with_pane_window(&self, wp: &WindowPane, f: &mut dyn FnMut(&Window));
    /// The screen a pane shows now: its mode's while it is in one, its
    /// own otherwise (C's `wp->screen`).
    fn pane_screen<'a>(&self, wp: &'a WindowPane) -> Option<ScreenRef<'a>>;
    /// The mode a pane is in, the newest when there are several.
    fn pane_mode(&self, wp: &WindowPane) -> Option<&'static WindowMode>;
    /// A number option of a pane, from its options or those it inherits.
    fn pane_option(&self, wp: &WindowPane, name: &str) -> i64;
    /// The cells window-active-style and window-style make for a pane,
    /// in that order. The pane's cache is not changed: where it is out
    /// of date the styles are worked out again.
    fn pane_styles(&self, wp: &WindowPane) -> (GridCell, GridCell);
    /// A pane's command as one line, each argument escaped
    /// (`cmd_stringify_argv`).
    fn pane_start_command(&self, wp: &WindowPane) -> String;
    /// A pane's command, an item for each argument.
    fn pane_argv(&self, wp: &WindowPane) -> Vec<Vec<u8>>;
    /// The name of the program in the foreground of a pane's terminal,
    /// as automatic-rename names it, None for a pane without a shell.
    fn pane_current_command(&self, wp: &WindowPane) -> Option<Vec<u8>>;
    /// The working directory of the program in the foreground of a
    /// pane's terminal, None when it cannot be read.
    fn pane_current_path(&self, wp: &WindowPane) -> Option<Vec<u8>>;
    /// The marked pane, while the mark is valid.
    fn marked_pane(&self) -> Option<PaneId>;
    /// The time now.
    fn now(&self) -> Timestamp;

    /// Lends the pane a mouse event is for (`cmd_mouse_pane`), when
    /// there is one.
    fn with_mouse_pane(&self, m: &MouseEvent, f: &mut dyn FnMut(&WindowPane));
    /// The copy or view mode a pane is in, None in any other mode or
    /// none.
    fn copy_mode<'a>(&self, wp: &'a WindowPane) -> Option<&'a CopyMode>;
    /// The characters that end a word (the word-separators option).
    fn word_separators(&self) -> CString;
    /// The URI of hyperlink `link` of screen `s`.
    fn hyperlink(&self, s: &Screen, link: u32) -> Option<String>;
    /// The range of a client's status line at a column of a row.
    fn status_range(&self, c: &Client, x: u32, y: u32) -> Option<StyleRange>;
    /// Whether a client's key table is its session's key-table (root
    /// without a session).
    fn client_in_default_table(&self, c: &Client) -> bool;
    /// The name of the session a client was in before, while it exists.
    fn client_last_session(&self, c: &Client) -> Option<String>;
    /// The user ID of a client's process, None when it is not known.
    fn client_uid(&self, c: &Client) -> Option<u32>;
    /// The name of that user. The host keeps it in the client once
    /// found, because getpwuid can be slow (3.8).
    fn client_user(&self, c: &Client) -> Option<Vec<u8>>;
}

/// A converted variable.
pub type VarFn = fn(&Vars<'_>) -> VarValue;

/// A variable of the table, by name.
pub struct Var {
    pub name: &'static str,
    pub get: VarFn,
}

impl Var {
    /// The variable `name`, worked out by `get`.
    pub const fn vars(name: &'static str, get: VarFn) -> Self {
        Self { name, get }
    }
}

/// The variable called `name`, if the table has one.
pub fn find(name: &[u8]) -> Option<&'static Var> {
    let i = TABLE.binary_search_by(|v| v.name.as_bytes().cmp(name)).ok()?;
    Some(&TABLE[i])
}
