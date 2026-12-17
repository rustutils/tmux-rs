// Copyright (c) 2026 tmux-rs contributors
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
//! The command context: what a command works with.
//!
//! A command is a safe function, [`CmdExecFn`], that takes a
//! [`CmdCtx`] and returns a [`CmdResult`]. The context gives it its
//! arguments ([`CmdArgs`]), its client and targets as plain values
//! ([`ClientInfo`], [`PaneInfo`], [`SessionInfo`]), the paste buffers
//! ([`PasteAccess`]) and a copy of the global environment.
//!
//! What a command asks of unconverted parts of tmux while it runs goes
//! through its [`CmdHost`] (`ctx.host()`): format expansion for a
//! [`FormatScope`], sorted lists of sessions, winlinks, panes, clients
//! and key bindings, and the user and group database. The dispatcher's
//! host builds format trees and calls the sort functions, a test host
//! answers from tables.
//!
//! Everything a command wants done to unconverted parts of tmux (printing,
//! writing to a pane, setting a client's clipboard, raising notifications
//! for changed buffers) is recorded as a [`CmdEffect`]. The dispatcher in
//! `run.rs` carries the effects out in order once the command returns,
//! whether it succeeded or not, since in C what happened before an error
//! stays done. An error is printed as `cmdq_error` prints it, so its
//! Display text is the C message.
//!
//! A command that has to wait returns a [`CmdFlow`] naming what it waits
//! for and what to do then: a client file, a delay, a job or a prompt
//! (see `wait.rs`), or a wait channel or event (wait-for). The
//! dispatcher starts the wait and calls the continuation with a new
//! context when it is over.

#![forbid(unsafe_code)]

use std::rc::Rc;

use crate::arguments::{Args, ArgsValue};
use crate::cmd::find::{CmdFindFlags, CmdFindType};
use crate::cmd::options_access::{OptionAccess, OptionTree};
use crate::cmd::parse::CmdParseInputFlags;
use crate::cmd::queue::ItemId;
use crate::cmd::wait::{ParsedCommands, PreparedCommands, WaitOn};
use crate::environ::Environ;
use crate::events::SinkId;
use crate::global::{
    with_acl, with_event_waiters, with_global_environ, with_key_tables, with_message_log,
    with_paste, with_prompt_history, with_wait_channels,
};
use crate::keys::codes::KeyCode;
use crate::links::{Winlink, WinlinkId};
use crate::message_log::Message;
use crate::monitor::store::{MonitorFlags, MonitorTarget};
use crate::paste::{PasteBuffer, PasteError, PasteEvent};
use crate::prompt::history::PromptType;
use crate::server::acl::AclId;
use crate::server::client::ClientId;
use crate::session::SessionId;
use crate::sort::get::sort_buffers;
use crate::sort::{SortCriteria, SortError};
use crate::text_bytes::ByteText;
use crate::wait_channel::{NotLocked, Waiter};
use crate::window::{PaneId, WindowId};

/// What a command returns.
pub type CmdResult = Result<CmdFlow, Box<dyn std::error::Error>>;

/// An error that prints nothing (unbind-key -q). The command fails, which
/// stops the rest of its command list, but the client is not told.
#[derive(Debug, thiserror::Error)]
#[error("")]
pub struct QuietError;

/// The exec function of a command.
pub type CmdExecFn = fn(&mut CmdCtx<'_>) -> CmdResult;

/// What runs when a client file is done: the context of that moment and
/// the outcome.
pub type FileThen = Box<dyn FnOnce(&mut CmdCtx<'_>, FileDone) -> CmdResult>;

/// How a command goes on after its exec function returns.
pub enum CmdFlow {
    /// The command is finished.
    Done,
    /// The command is finished and the rest of its client's queue is
    /// dropped (C's `CMD_RETURN_STOP`, after a client detaches).
    Stop,
    /// Copy the client's standard input into the pane, which must be
    /// empty, and wait until it ends (display-message -I). The command
    /// is finished at once if the client is attached or gone.
    PaneInput(PaneId),
    /// Read a client file, then call `then` with its contents. The
    /// command waits until then. A path of "-" is the client's standard
    /// input.
    ReadFile { path: Vec<u8>, then: FileThen },
    /// Write `data` to a client file, appending or truncating, then call
    /// `then`. The command waits until then. A path of "-" is the
    /// client's standard output.
    WriteFile {
        path: Vec<u8>,
        append: bool,
        data: Rc<[u8]>,
        then: FileThen,
    },
    /// Wait for a delay, a job or a prompt, then run its continuation.
    /// With `background` the command is finished now and the
    /// continuation runs later in a detached context, with no item.
    Wait { on: WaitOn, background: bool },
    /// Wait on a channel (`lock` false) or lock it (wait-for). The
    /// command needs a client. Another command lets it go on.
    Channel { name: Vec<u8>, lock: bool },
    /// Wait for an event (wait-for -E): until the filter, expanded with
    /// the event's payload, is true. With `verbose` each event's
    /// payload is printed. The command needs a client.
    Event {
        name: String,
        filter: Option<Vec<u8>>,
        verbose: bool,
    },
}

/// The outcome of reading or writing a client file: what was read
/// (empty after a write), or the error.
pub type FileDone = Result<Vec<u8>, FileError>;

/// A client file that could not be read or written. Shown as tmux 3.8
/// does, the error first and the path last.
#[derive(Debug, thiserror::Error)]
#[error("{message}: {path}")]
pub struct FileError {
    /// The strerror text.
    pub message: String,
    /// The path the client used, as its bytes.
    pub path: ByteText,
}

/// Work for unconverted parts of tmux, done by the dispatcher after the
/// command returns, in the order it was recorded.
pub enum CmdEffect {
    /// A paste buffer changed or was deleted, which raises a
    /// notification.
    Paste(PasteEvent),
    /// Output for the command's client, shown as it is.
    Print(Vec<u8>),
    /// Show `text` as a status message on a client that is not a
    /// control client, as `look` says.
    StatusMessage {
        client: ClientId,
        text: Vec<u8>,
        look: MessageLook,
    },
    /// Write `%message text` to a control client.
    ControlMessage { client: ClientId, text: Vec<u8> },
    /// Change the server's access list (server-access).
    Acl(AclChange),
    /// Set the clipboard of a client's terminal, if the client is still
    /// attached.
    SetSelection { client: ClientId, data: Rc<[u8]> },
    /// Write bytes to a pane's program.
    WritePane { pane: PaneId, data: Vec<u8> },
    /// Print the terminals in use (show-messages -T), only the one of
    /// `terminal_client` if given, then the jobs (-J), with a blank line
    /// between when both print something.
    PrintSummaries {
        terminals: bool,
        terminal_client: Option<ClientId>,
        jobs: bool,
    },
    /// Remove a key table with its defaults, moving the clients in it to
    /// their default table.
    RemoveKeyTable { name: Vec<u8> },
    /// Bind a key (bind-key).
    BindKey {
        table: Vec<u8>,
        key: KeyCode,
        note: Option<Vec<u8>>,
        repeat: bool,
        commands: Option<ParsedCommands>,
    },
    /// Pushes a changed option to the sessions, windows, panes and
    /// clients that use it (`options_push_changes`).
    PushOptionChanges(String),
    /// Registers the hooks sink for an event, so a user option set with
    /// set-hook runs when the event fires.
    AddHookEvent(String),
    /// Queues the commands of a hook after the item, with its target
    /// (set-hook -R).
    RunHook(String),
    /// Fires a user event with the item's target as payload (set-hook
    /// -E).
    FireEvent(String),
    /// Adds a monitor to a hook option (set-hook -B), for `session` or
    /// for every session if None.
    AddHookMonitor {
        tree: OptionTree,
        name: String,
        target: MonitorTarget,
        format: String,
        flags: MonitorFlags,
        session: Option<SessionId>,
    },
    /// Removes a hook option's monitor (set-hook -B -u).
    RemoveHookMonitor { tree: OptionTree, name: String },
    /// Change a variable of the global environment (`session` None) or
    /// of a session's.
    Environ {
        session: Option<SessionId>,
        change: EnvironChange,
    },
    /// Prints an error for the item without failing the command
    /// (source-file goes on after a file it cannot read).
    Error(crate::text_bytes::ByteText),
    /// Adds an error to the configuration's causes, printed when
    /// source-file ends.
    ConfigCause(String),
    /// Queues a configuration file's commands after the item (after the
    /// file before), with `current_file` set to `path`.
    QueueConfig { commands: ParsedCommands, path: String },
    /// Raises the source-file nesting depth of a client (or of the
    /// commands without one).
    EnterSource(Option<ClientId>),
    /// Queues the item that ends a source-file command after its files'
    /// commands: it lowers the depth again and prints the causes.
    SourceFileDone(Option<ClientId>),
    /// Lets a waiting item go on (wait-for -S, -U, -w).
    Continue(ItemId),
    /// Removes an event sink (a wait-for -E that is over).
    RemoveSink(SinkId),
    /// Queues commands after the item (after those this command queued
    /// before), or in a detached context on the client's queue.
    Queue(ParsedCommands),
    /// Queues an error for `client` (command-prompt's parse errors).
    QueueError { client: Option<ClientId>, text: Vec<u8> },
    /// Sets the exit status of the item's client, if it is not attached.
    /// Nothing in a detached context.
    ClientRetval(i32),
    /// Shows a line in view mode in `pane`, or without one in the
    /// active pane of the context's client or the best pane
    /// (run-shell's output without an item).
    ShowInPane { pane: Option<PaneId>, text: Vec<u8> },
    /// Detach a client, telling it to kill its parent process with
    /// `kill` (`MSG_DETACHKILL`).
    DetachClient { client: ClientId, kill: bool },
    /// Detach a client and have it run `command` in place of itself.
    ExecClient { client: ClientId, command: Vec<u8> },
    /// Suspend a client (it stops itself with SIGTSTP).
    SuspendClient(ClientId),
    /// Ask the server to exit, as SIGTERM does.
    KillServer,
    /// Lock clients (they run lock-command), then recalculate the
    /// window sizes.
    Lock(LockTarget),
    /// Send keys to a pane (or through its mode's key table), or with
    /// `through_client` to `client` as if typed there (send-keys -K).
    /// The keys are sent `repeat` times. Bindings they run are queued
    /// after the command's item with `after_item`, else at the end of
    /// the queue, and each moves that place on, as C's after pointer.
    SendKeys {
        pane: PaneId,
        client: Option<ClientId>,
        through_client: bool,
        keys: Vec<SentKey>,
        repeat: u32,
        after_item: bool,
    },
    /// Set the repeat count of the pane's mode (send-keys -N).
    SetModePrefix { pane: PaneId, prefix: u32 },
    /// Run the command's arguments as a command of the pane's mode
    /// (send-keys -X), for `client`.
    ModeCommand { pane: PaneId, client: Option<ClientId> },
    /// Send the mouse event that ran the command to the pane under it
    /// (send-keys -M).
    MouseKey { client: Option<ClientId> },
    /// Reset a pane's terminal and palette (send-keys -R).
    ResetPane(PaneId),
    /// Change what a client shows or knows (refresh-client).
    Refresh { client: ClientId, change: ClientRefresh },
    /// Close a pane's pipe and start a new one if `start` says
    /// (pipe-pane). This effect may fail (see [`CmdEffect`]).
    PipePane { pane: PaneId, start: Option<PipeStart> },
    /// Change panes as a pane command decided (`src/pane/ops.rs`).
    /// This effect may fail (see [`CmdEffect`]).
    Pane(super::pane_op::PaneOp),
    /// Change windows as a window command decided
    /// (`src/window/ops.rs`). This effect may fail (see [`CmdEffect`]).
    Window(super::window_op::WindowOp),
    /// Change sessions or attach a client as a session command decided
    /// (`src/session/ops.rs`). This effect may fail (see [`CmdEffect`]).
    Session(super::session_op::SessionOp),
    /// Start or leave a pane's modes as a mode command decided
    /// (`src/modes/ops.rs`).
    Mode(super::mode_op::ModeOp),
    /// Write `data` to the client as capture-pane -p does: a control
    /// client gets it as one block, any other in its output followed by
    /// a newline.
    ClientOutput { client: ClientId, data: Vec<u8> },
    /// A change to a client's overlay (display-menu, display-popup),
    /// carried out by `src/overlay/ops.rs`.
    Overlay(super::overlay_op::OverlayOp),
}

/// The pipe pipe-pane starts: `sh -c` with the command, given the pane's
/// output with `output` and writing to the pane with `input`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipeStart {
    pub command: Vec<u8>,
    pub input: bool,
    pub output: bool,
}

/// A change refresh-client makes to its target client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientRefresh {
    /// Stop panning, show the window where it fits (-c).
    PanClear,
    /// Pan the client's view of its window by a number of cells, starting
    /// from where it shows now if it was not panning this window.
    Pan(PanDirection, u32),
    /// Ask the terminal for its clipboard (-l).
    QueryClipboard,
    /// Set the client's flags (-f and -F), a list as
    /// `server_client_set_flags` takes it.
    SetFlags(Vec<u8>),
    /// A control client's terminal colour for a pane (-r): the
    /// foreground with `fg`, else the background.
    PaneColour { pane: PaneId, fg: bool, colour: i32 },
    /// Turn a pane's output to a control client on or off, or pause or
    /// continue it (-A).
    PaneOutput { pane: PaneId, state: PaneOutputState },
    /// Add a control client's subscription (-B name:what:format).
    Subscribe {
        name: String,
        target: crate::monitor::MonitorTarget,
        format: String,
    },
    /// Remove a control client's subscription (-B name).
    Unsubscribe(String),
    /// Set the size a control client has for one window, or take it away
    /// (None, only if the client had one) (-C @window:size).
    WindowSize { window: u32, size: Option<(u32, u32)> },
    /// Set a control client's size (-C size).
    Size(u32, u32),
    /// Redraw the client, or only its status line.
    Redraw { status_only: bool },
}

/// Which way refresh-client pans (-L, -R, -U, -D).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanDirection {
    Left,
    Right,
    Up,
    Down,
}

/// What refresh-client -A does with a pane's output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneOutputState {
    On,
    Off,
    Continue,
    Pause,
}

/// A key send-keys sends, as C's inject functions see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SentKey {
    /// One key. A failure moves the queue place to the end.
    Key(KeyCode),
    /// A key by its name, with the keys of the name's characters sent
    /// instead when the pane refuses the key (which depends on the
    /// pane's modes when it is sent, so the adapter decides).
    Named { key: KeyCode, fallback: Vec<KeyCode> },
    /// Nothing sent, the queue place goes back to the command's item
    /// (C returns the item for a -H value that is not a byte).
    Skip,
}

/// How a status message shows (`status_message_set`'s arguments).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MessageLook {
    /// Milliseconds, -1 for display-time, 0 until a key is pressed.
    /// Values above `i32::MAX` wrap as C's int does.
    pub delay: i32,
    /// Whether style directives in the text are drawn as text.
    pub ignore_styles: bool,
    /// Whether keys go on to the client while it shows (-N).
    pub ignore_keys: bool,
    /// Whether pane output is still drawn while it shows (-C).
    pub no_freeze: bool,
}

impl MessageLook {
    /// display-time, styles as text, keys close it, output frozen: the
    /// look of messages from commands other than display-message.
    pub const PLAIN: Self = Self {
        delay: -1,
        ignore_styles: true,
        ignore_keys: false,
        no_freeze: false,
    };
}

/// Which clients a lock command locks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockTarget {
    /// Every attached client (lock-server).
    Server,
    /// The clients of a session (lock-session).
    Session(SessionId),
    /// One client (lock-client).
    Client(ClientId),
}

/// A change to one environment variable.
pub enum EnvironChange {
    /// Set `name` to `value`.
    Set {
        name: Vec<u8>,
        value: Vec<u8>,
        hidden: bool,
    },
    /// Mark `name` as removed (-r).
    Clear { name: Vec<u8> },
    /// Delete `name` (-u).
    Unset { name: Vec<u8> },
}

/// A change to the server's access list. The dispatcher updates the
/// clients the entry applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AclChange {
    /// Add an entry with write access, if there is none.
    Allow(AclId),
    /// Remove an entry, detaching clients that no longer match.
    Deny(AclId),
    /// Give an entry write access.
    AllowWrite(AclId),
    /// Make an entry read only.
    DenyWrite(AclId),
}

/// What a format is expanded for, which decides the tree it is expanded
/// in.
#[derive(Clone, Debug)]
pub enum FormatScope {
    /// A tree for the command's client with the values of these
    /// entities (`format_defaults`). The listing commands use it.
    Entities(FormatEntities),
    /// The tree of the command's target (`format_create_from_target`).
    Target,
    /// A paste buffer: the buffer_* values, nothing else.
    PasteBuffer(PasteBuffer),
    /// The command's client and item, nothing else, and no #() jobs run
    /// (wait-for -E's filter: `format_create` with `FORMAT_NOJOBS`).
    Plain,
}

/// The entities a format's values come from. A winlink needs its
/// session, a pane its session and winlink.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FormatEntities {
    pub client: Option<ClientId>,
    pub session: Option<SessionId>,
    pub winlink: Option<WinlinkId>,
    pub pane: Option<PaneId>,
}

/// A value a command adds to a format tree before it expands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormatValue {
    /// Bytes, as they are.
    Bytes(Vec<u8>),
    /// A time in seconds since the epoch, which the t: modifier prints.
    Time(i64),
}

impl FormatValue {
    /// A number, printed in decimal.
    pub fn number(n: impl std::fmt::Display) -> Self {
        Self::Bytes(n.to_string().into_bytes())
    }
}

/// A key binding as list-keys shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedBinding {
    /// The name of its table.
    pub table: Vec<u8>,
    pub key: KeyCode,
    pub note: Option<Vec<u8>>,
    /// Whether it repeats (bind-key -r).
    pub repeat: bool,
    /// Its commands, printed as list-keys prints them.
    pub command: Vec<u8>,
}

/// What a command asks of unconverted parts of tmux while it
/// runs. The dispatcher's implementation builds format trees and calls
/// the sort functions for the queue item. A command only asks, the
/// changes it wants are effects.
pub trait CmdHost {
    /// Expands `template` in a tree for `scope` with `values` added.
    /// With a `filter`, expands it first and returns None unless it is
    /// true (`format_true`).
    fn expand(
        &mut self,
        scope: &FormatScope,
        values: &[(&str, FormatValue)],
        filter: Option<&[u8]>,
        template: &[u8],
    ) -> Option<Vec<u8>>;

    /// The sessions, by name unless sorted otherwise.
    fn sessions(&mut self, criteria: &SortCriteria) -> Vec<SessionId>;

    /// The winlinks of `session`, or of every session (sessions by
    /// name), by index unless sorted otherwise.
    fn winlinks(&mut self, session: Option<SessionId>, criteria: &SortCriteria) -> Vec<Winlink>;

    /// The panes of the window of `winlink`, in layout order unless
    /// sorted otherwise. Empty if the winlink has gone.
    fn panes(&mut self, winlink: WinlinkId, criteria: &SortCriteria) -> Vec<PaneId>;

    /// The attached clients with their sessions, by name unless sorted
    /// otherwise.
    fn clients(&mut self, criteria: &SortCriteria) -> Vec<(ClientId, Option<SessionId>)>;

    /// Every client that has not gone away, with its session, in the
    /// server's list order (oldest first). Unlike [`CmdHost::clients`]
    /// this keeps suspended and exiting clients, as C's walks of the
    /// client list do.
    fn all_clients(&mut self) -> Vec<(ClientId, Option<SessionId>)>;

    /// The client a command for `session` uses when none is given: the
    /// most recently active client attached to it, or any attached
    /// client (`cmd_find_best_client`).
    fn best_client(&mut self, session: SessionId) -> Option<ClientId>;

    /// The pane under the mouse event that ran the command, if the event
    /// is a valid mouse event (`cmd_mouse_pane`).
    fn mouse_pane(&mut self) -> Option<PaneId>;

    /// The session of the pane under the mouse event that ran the
    /// command, as `cmd_mouse_pane` finds it with the pane.
    fn mouse_session(&mut self) -> Option<SessionId>;

    /// What placing a menu or popup on the target client reads, for the
    /// command's target and mouse event. None without a target client
    /// in a session.
    fn place_view(&mut self) -> Option<crate::overlay::placement::PlaceView>;

    /// What `client` shows over its panes.
    fn client_overlay(&mut self, client: ClientId) -> super::overlay_op::OverlayState;

    /// The lines of `pane` that `request` asks for, as text
    /// (`crate::pane::capture::capture`). None when it asks for the saved
    /// screen and the alternate screen is not on.
    fn capture(&mut self, pane: PaneId, request: &crate::pane::capture::CaptureRequest) -> Option<Vec<u8>>;

    /// The input `pane` has received and not parsed yet.
    fn pending_input(&mut self, pane: PaneId) -> Vec<u8>;

    /// Every line and cell of `pane`'s screen, as capture-pane -R dumps
    /// them (`crate::pane::capture::dump_grid`).
    fn dump_grid(&mut self, pane: PaneId) -> Vec<u8>;

    /// Whether output can be written to `client` (`file_can_print`): it
    /// is not attached and has not gone away.
    fn can_print(&mut self, client: ClientId) -> bool;

    /// Finds a target for the command as `cmd_find_target` does, for a
    /// command that looks its target up itself (move-window, whose -r
    /// wants a session): `target` is the text given, None for the
    /// default. A target that is not found is None, and its error has
    /// been printed as C prints it (none with `CMD_FIND_QUIET`).
    fn find_target(&mut self, target: Option<&[u8]>, kind: CmdFindType, flags: CmdFindFlags) -> Option<FoundTarget>;

    /// Expands `template` with strftime conversions, as
    /// `format_expand_time` does: in a tree of the command's client with
    /// the values of `entities`, logging each step with `verbose`
    /// (display-message, pipe-pane).
    fn expand_with_time(&mut self, entities: &FormatEntities, verbose: bool, template: &[u8]) -> Vec<u8>;

    /// Every format of a tree for `entities` with its value, in
    /// `format_each`'s order (the table, then the added values).
    fn format_entries(&mut self, entities: &FormatEntities) -> Vec<(Vec<u8>, Vec<u8>)>;

    /// The bindings of the table called `table`, or of every table
    /// (tables by name), by key unless sorted otherwise.
    fn key_bindings(&mut self, table: Option<&[u8]>, criteria: &SortCriteria) -> Vec<ListedBinding>;

    /// The prefix option.
    fn prefix_key(&mut self) -> KeyCode;

    /// The user called `name`: its ID and name as the database spells
    /// it.
    fn user_by_name(&mut self, name: &[u8]) -> Option<(u32, Vec<u8>)>;

    /// The group called `name`: its ID and name.
    fn group_by_name(&mut self, name: &[u8]) -> Option<(u32, Vec<u8>)>;

    /// The name of user `uid`.
    fn user_name(&mut self, uid: u32) -> Option<Vec<u8>>;

    /// The name of group `gid`.
    fn group_name(&mut self, gid: u32) -> Option<Vec<u8>>;

    /// The user running the server.
    fn uid(&mut self) -> u32;

    /// Argument `idx` of the command as commands to parse later
    /// (`args_make_commands_prepare`): a command block as it is, or a
    /// string (`default` when the argument is missing), expanded as a
    /// format for the target if `expand`. With `wait` the commands are
    /// parsed for the waiting item.
    fn prepare_commands(&mut self, idx: usize, default: Option<&[u8]>, wait: bool, expand: bool) -> PreparedCommands;

    /// Parses prepared commands with `%1`, `%2` and so on replaced by
    /// `argv`, for the item this context runs for when they were
    /// prepared with `wait` (`PreparedCommands::make` parses for none).
    fn make_commands(&mut self, commands: &PreparedCommands, argv: &[Vec<u8>]) -> Result<ParsedCommands, String> {
        commands.make(argv)
    }

    /// The paths matching a glob pattern, sorted (glob(3) with no flags).
    fn glob(&mut self, pattern: &[u8]) -> Result<Vec<Vec<u8>>, GlobFailed>;

    /// How deep source-file commands are nested for `client`, or for the
    /// commands without one.
    fn source_depth(&mut self, client: Option<ClientId>) -> u32;

    /// Whether the configuration has finished loading.
    fn config_loaded(&mut self) -> bool;

    /// Parses the command's arguments from `from` on as a command list,
    /// as bind-key takes its command: a command block alone, a string
    /// alone (parsed as a line of a configuration file) or the arguments
    /// as they are. The error is the parser's message.
    fn parse_arguments(&mut self, from: usize) -> Result<ParsedCommands, String>;

    /// The panes of a window (set-option -U).
    fn window_panes(&mut self, window: WindowId) -> Vec<PaneId>;

    /// The option trees. A change through them is made at once (see
    /// [`options_access`](super::options_access)).
    fn options(&mut self) -> &mut dyn OptionAccess;

    /// Parses a configuration file's contents for the command's client,
    /// after the commands queued so far. None with -n (parse only).
    fn parse_config(&mut self, data: &[u8], path: &str, flags: CmdParseInputFlags) -> Result<Option<ParsedCommands>, String>;

    /// The name of a client, None when it has gone.
    fn client_name(&mut self, client: ClientId) -> Option<Vec<u8>>;

    /// The client called `name`, if one is there.
    fn client_by_name(&mut self, name: &[u8]) -> Option<ClientId>;

    /// Whether `pane`, or the status line of `client` without one, has a
    /// prompt open.
    fn has_prompt(&mut self, client: ClientId, pane: Option<PaneId>) -> bool;

    /// The live session called exactly `name` (`session_find`).
    fn session_by_name(&mut self, name: &[u8]) -> Option<SessionId>;

    /// The name of the live session `session`.
    fn session_name(&mut self, session: SessionId) -> Option<Vec<u8>>;

    /// Whether `client` runs inside a pane of this server
    /// (`server_client_check_nested`), where attaching needs care.
    fn nested(&mut self, client: ClientId) -> bool;

    /// Where a command started for `client` and `session` runs
    /// (`server_client_get_cwd`).
    fn cwd(&mut self, client: Option<ClientId>, session: Option<SessionId>) -> Vec<u8>;
}

/// A glob pattern that matched nothing or failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlobFailed {
    /// Whether it matched nothing (`GLOB_NOMATCH`).
    pub no_match: bool,
    /// The error as C prints it (strerror of ENOENT, ENOMEM or EINVAL).
    pub message: String,
}

/// A client, as a command sees it.
#[derive(Clone, Copy, Debug)]
pub struct ClientInfo {
    pub id: ClientId,
    /// Whether it is attached to a session.
    pub attached: bool,
    /// Whether it is a control mode client.
    pub control: bool,
    /// Whether it is read-only (attach -r, server-access -r).
    pub read_only: bool,
}

/// A pane, as a command sees it.
#[derive(Clone, Copy, Debug)]
pub struct PaneInfo {
    pub id: PaneId,
    /// Whether its program has exited.
    pub exited: bool,
    /// Whether input to it is turned off (select-pane -d).
    pub input_off: bool,
    /// Whether its program asked for bracketed paste.
    pub bracket_paste: bool,
    /// The mode it is in (the first of its modes), if any.
    pub mode: Option<PaneMode>,
    /// Whether it has a pipe (pipe-pane).
    pub piped: bool,
}

/// A pane's mode, as a command sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaneMode {
    /// The mode's name (copy-mode, panes-mode and so on).
    pub name: &'static str,
    /// Whether the mode runs commands (send-keys -X), as copy mode does.
    pub has_command: bool,
}

/// A session, as a command sees it.
#[derive(Clone, Debug)]
pub struct SessionInfo {
    pub id: SessionId,
    /// Its environment, shared with the session until either changes.
    pub environ: Rc<Environ>,
}

/// A target found by [`CmdHost::find_target`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FoundTarget {
    pub session: Option<SessionId>,
    pub winlink: Option<WinlinkId>,
    /// The pane, for a pane target.
    pub pane: Option<PaneId>,
    /// The index the target names, also when no winlink is there
    /// (`CMD_FIND_WINDOW_INDEX`), or -1.
    pub index: i32,
}

/// A command's parsed arguments.
#[derive(Clone, Copy)]
pub struct CmdArgs<'a> {
    args: &'a Args,
}

impl<'a> CmdArgs<'a> {
    /// Wraps parsed arguments. Command blocks among the values must have
    /// been printed already (see `args_value_as_string`), or they read as
    /// missing.
    pub fn new(args: &'a Args) -> Self {
        Self { args }
    }

    /// Whether `flag` was given.
    pub fn has(self, flag: char) -> bool {
        debug_assert!(flag.is_ascii());
        self.args
            .tree
            .get(&(flag as u8))
            .is_some_and(|entry| entry.count != 0)
    }

    /// How many times `flag` was given (`args_has`, which counts).
    pub fn times(self, flag: char) -> u32 {
        debug_assert!(flag.is_ascii());
        self.args.tree.get(&(flag as u8)).map_or(0, |entry| entry.count)
    }

    /// The value of `flag` as a number between `min` and `max` or a
    /// percentage of `whole` (`args_percentage`). None when the flag was
    /// not given.
    pub fn percentage(self, flag: char, min: i64, max: i64, whole: i64) -> Option<Result<i64, String>> {
        self.get(flag)
            .map(|value| crate::arguments::string_percentage(value, min, max, whole))
    }

    /// The last value given with `flag`, as `args_get`.
    pub fn get(self, flag: char) -> Option<&'a [u8]> {
        debug_assert!(flag.is_ascii());
        match self.args.tree.get(&(flag as u8))?.values.last()? {
            ArgsValue::String { string } => Some(string.to_bytes()),
            _ => None,
        }
    }

    /// Every value given with `flag`, in order (`args_flag_values`).
    pub fn values(self, flag: char) -> impl Iterator<Item = &'a [u8]> {
        debug_assert!(flag.is_ascii());
        self.args
            .tree
            .get(&(flag as u8))
            .into_iter()
            .flat_map(|entry| entry.values.iter())
            .filter_map(|value| match value {
                ArgsValue::String { string } => Some(string.to_bytes()),
                _ => None,
            })
    }

    /// The number of arguments after the flags.
    pub fn count(self) -> usize {
        self.args.values.len()
    }

    /// The sort criteria of -O and -r. An order that is not UTF-8 is
    /// not an order name.
    pub fn sort_criteria(self) -> Result<SortCriteria, SortError> {
        let order = self.get('O').map(|o| std::str::from_utf8(o).unwrap_or(""));
        SortCriteria::from_args(order, self.has('r'))
    }

    /// The arguments after the flags as a command's argument vector, as
    /// `args_to_vector`: empty values are left out, command blocks are
    /// printed.
    pub fn vector(self) -> Vec<Vec<u8>> {
        self.args
            .values
            .iter()
            .enumerate()
            .filter(|(_, value)| !matches!(value, ArgsValue::None))
            .filter_map(|(i, _)| self.string(i).map(<[u8]>::to_vec))
            .collect()
    }

    /// Argument `idx` after the flags, as `args_string`.
    pub fn string(self, idx: usize) -> Option<&'a [u8]> {
        match self.args.values.get(idx)? {
            ArgsValue::None => Some(b""),
            ArgsValue::String { string } => Some(string.to_bytes()),
            ArgsValue::Commands { cached, .. } => {
                debug_assert!(cached.get().is_some(), "command block not printed");
                cached.get().map(|c| c.to_bytes())
            }
        }
    }
}

/// The context a command runs in.
pub struct CmdCtx<'a> {
    args: CmdArgs<'a>,
    host: Box<dyn CmdHost + 'a>,
    client: Option<ClientInfo>,
    target_client: Option<ClientInfo>,
    target_pane: Option<PaneInfo>,
    target_winlink: Option<WinlinkId>,
    target_window: Option<WindowId>,
    target_index: Option<i32>,
    target_session: Option<SessionInfo>,
    source_session: Option<SessionId>,
    source_pane: Option<PaneInfo>,
    source_winlink: Option<WinlinkId>,
    source_window: Option<WindowId>,
    now: i64,
    buffer_limit: u32,
    parse_flags: CmdParseInputFlags,
    event_key: KeyCode,
    in_global_queue: bool,
    effects: Vec<CmdEffect>,
}

/// The values a context is built from, collected by the dispatcher.
pub struct CmdCtxParts {
    /// The client the command came from.
    pub client: Option<ClientInfo>,
    /// The client found for -t or -c, or the best client.
    pub target_client: Option<ClientInfo>,
    /// The pane of the command's target.
    pub target_pane: Option<PaneInfo>,
    /// The winlink of the command's target.
    pub target_winlink: Option<WinlinkId>,
    /// The window of that winlink.
    pub target_window: Option<WindowId>,
    /// The window index the target names, which may have no winlink
    /// (`CMD_FIND_WINDOW_INDEX`), None for -1.
    pub target_index: Option<i32>,
    /// The session of the command's target.
    pub target_session: Option<SessionInfo>,
    /// The session of the command's source (-s), for commands that
    /// have one.
    pub source_session: Option<SessionId>,
    /// The pane of the command's source.
    pub source_pane: Option<PaneInfo>,
    /// The winlink of the command's source.
    pub source_winlink: Option<WinlinkId>,
    /// The window of the source (-s), if it has one.
    pub source_window: Option<WindowId>,
    /// Seconds since the epoch.
    pub now: i64,
    /// The buffer-limit option.
    pub buffer_limit: u32,
    /// The flags the command was parsed with.
    pub parse_flags: CmdParseInputFlags,
    /// The key of the event that ran the command (a binding's key), or
    /// `KEYC_NONE`.
    pub event_key: KeyCode,
    /// Whether the command's item is the one the global queue is
    /// running (`cmdq_running(NULL) == item`): a hook or the
    /// configuration, not a client's own command.
    pub in_global_queue: bool,
}

impl<'a> CmdCtx<'a> {
    pub fn new(args: CmdArgs<'a>, parts: CmdCtxParts, host: Box<dyn CmdHost + 'a>) -> Self {
        Self {
            args,
            host,
            client: parts.client,
            target_client: parts.target_client,
            target_pane: parts.target_pane,
            target_winlink: parts.target_winlink,
            target_window: parts.target_window,
            target_index: parts.target_index,
            target_session: parts.target_session,
            source_session: parts.source_session,
            source_pane: parts.source_pane,
            source_winlink: parts.source_winlink,
            source_window: parts.source_window,
            now: parts.now,
            buffer_limit: parts.buffer_limit,
            parse_flags: parts.parse_flags,
            event_key: parts.event_key,
            in_global_queue: parts.in_global_queue,
            effects: Vec::new(),
        }
    }

    /// The command's arguments.
    pub fn args(&self) -> CmdArgs<'a> {
        self.args
    }

    /// The client the command came from, if any (commands from the
    /// configuration have none).
    pub fn client(&self) -> Option<ClientInfo> {
        self.client
    }

    /// The target client, for commands that have one.
    pub fn target_client(&self) -> Option<ClientInfo> {
        self.target_client
    }

    /// The target pane, for commands that target one.
    pub fn target_pane(&self) -> Option<PaneInfo> {
        self.target_pane
    }

    /// The winlink of the command's target, for commands that target a
    /// window or pane.
    pub fn target_winlink(&self) -> Option<WinlinkId> {
        self.target_winlink
    }

    /// Show `data` to the command's client.
    pub fn print(&mut self, data: impl Into<Vec<u8>>) {
        self.effects.push(CmdEffect::Print(data.into()));
    }

    /// What the command asks of the rest of tmux: formats, sorted lists,
    /// users and groups.
    pub fn host(&mut self) -> &mut dyn CmdHost {
        &mut *self.host
    }

    /// `text` expanded as a format for the command's target: the target
    /// client and the target's session, winlink and pane
    /// (`format_single_from_target`).
    pub fn expand_target(&mut self, text: &[u8]) -> Vec<u8> {
        let scope = FormatScope::Entities(FormatEntities {
            client: self.target_client.map(|c| c.id),
            session: self.target_session.as_ref().map(|s| s.id),
            winlink: self.target_winlink,
            pane: self.target_pane.map(|p| p.id),
        });
        self.host.expand(&scope, &[], None, text).unwrap_or_default()
    }

    /// Show `text` as a status message on `client` once the command
    /// returns.
    pub fn status_message(&mut self, client: ClientId, text: Vec<u8>) {
        self.status_message_look(client, text, MessageLook::PLAIN);
    }

    /// Show `text` as a status message on `client`, as `look` says, once
    /// the command returns.
    pub fn status_message_look(&mut self, client: ClientId, text: Vec<u8>, look: MessageLook) {
        self.effects.push(CmdEffect::StatusMessage { client, text, look });
    }

    /// Write `%message text` to the control client `client` once the
    /// command returns.
    pub fn control_message(&mut self, client: ClientId, text: Vec<u8>) {
        self.effects.push(CmdEffect::ControlMessage { client, text });
    }

    /// The server's access list in order (users first), with whether
    /// each entry is read only.
    pub fn acl(&self) -> Vec<(AclId, bool)> {
        with_acl(|acl| acl.iter().collect())
    }

    /// Changes the server's access list once the command returns.
    pub fn change_acl(&mut self, change: AclChange) {
        self.effects.push(CmdEffect::Acl(change));
    }

    /// Set the clipboard of `client`'s terminal to `data`.
    pub fn set_selection(&mut self, client: ClientId, data: Rc<[u8]>) {
        self.effects.push(CmdEffect::SetSelection { client, data });
    }

    /// Write `data` to the program in `pane`.
    pub fn write_pane(&mut self, pane: PaneId, data: Vec<u8>) {
        self.effects.push(CmdEffect::WritePane { pane, data });
    }

    /// The paste buffers.
    pub fn paste(&mut self) -> PasteAccess<'_> {
        PasteAccess {
            limit: self.buffer_limit,
            now: self.now,
            effects: &mut self.effects,
        }
    }

    /// The wait channels and the commands waiting for events.
    pub fn channels(&mut self) -> ChannelAccess<'_> {
        ChannelAccess {
            effects: &mut self.effects,
        }
    }

    /// The prompt history.
    pub fn prompt_history(&self) -> PromptHistoryAccess {
        PromptHistoryAccess
    }

    /// Pushes a changed option to what uses it, once the command
    /// returns.
    pub fn push_option_changes(&mut self, name: &str) {
        self.effects.push(CmdEffect::PushOptionChanges(name.to_string()));
    }

    /// Registers the hooks sink for `name`, once the command returns.
    pub fn add_hook_event(&mut self, name: &str) {
        self.effects.push(CmdEffect::AddHookEvent(name.to_string()));
    }

    /// Queues hook `name` after the item, once the command returns.
    pub fn run_hook(&mut self, name: &str) {
        self.effects.push(CmdEffect::RunHook(name.to_string()));
    }

    /// Fires user event `name` for the target, once the command returns.
    pub fn fire_event(&mut self, name: &str) {
        self.effects.push(CmdEffect::FireEvent(name.to_string()));
    }

    /// Records a change to hook monitors (`AddHookMonitor` or
    /// `RemoveHookMonitor`).
    pub fn change_hook_monitor(&mut self, effect: CmdEffect) {
        debug_assert!(matches!(
            effect,
            CmdEffect::AddHookMonitor { .. } | CmdEffect::RemoveHookMonitor { .. }
        ));
        self.effects.push(effect);
    }

    /// The window of the command's target winlink, if it has one.
    pub fn target_window(&self) -> Option<WindowId> {
        self.target_window
    }

    /// The window index the command's target names, which may have no
    /// winlink yet (a target with `CMD_FIND_WINDOW_INDEX`).
    pub fn target_index(&self) -> Option<i32> {
        self.target_index
    }

    /// The option trees (see [`options_access`](super::options_access)).
    pub fn options(&mut self) -> &mut dyn OptionAccess {
        self.host.options()
    }

    /// The panes of a window.
    pub fn window_panes(&mut self, window: WindowId) -> Vec<PaneId> {
        self.host.window_panes(window)
    }

    /// The key of the event that ran the command, `KEYC_NONE` if none.
    pub fn event_key(&self) -> KeyCode {
        self.event_key
    }

    /// Whether the command runs in the global queue (a hook or the
    /// configuration) rather than its client's queue.
    pub fn in_global_queue(&self) -> bool {
        self.in_global_queue
    }

    /// The session of the command's source (-s), if it has one.
    pub fn source_session(&self) -> Option<SessionId> {
        self.source_session
    }

    /// The pane of the command's source (-s), if it has one.
    pub fn source_pane(&self) -> Option<PaneInfo> {
        self.source_pane
    }

    /// The winlink of the command's source (-s), if it has one.
    pub fn source_winlink(&self) -> Option<WinlinkId> {
        self.source_winlink
    }

    /// The window of the command's source (-s), if it has one.
    pub fn source_window(&self) -> Option<WindowId> {
        self.source_window
    }

    /// The session of the command's target, if it has one.
    pub fn target_session(&self) -> Option<&SessionInfo> {
        self.target_session.as_ref()
    }

    /// Whether a key table called `name` exists.
    pub fn has_key_table(&self, name: &[u8]) -> bool {
        with_key_tables(|t| t.id(name).is_some())
    }

    /// Unbinds `key` (flags masked off) in the table called `name`.
    pub fn unbind_key(&self, name: &[u8], key: u64) {
        // The binding is dropped outside the store, its command list may
        // be freed.
        let _old = with_key_tables(|t| {
            let old = t.get_by_name(name, key);
            t.remove(name, key);
            old
        });
    }

    /// Binds `key` in the table called `name`, which is made if it does
    /// not exist, replacing a binding it had, once the command returns.
    /// Without commands only the note and repeat flag of a binding there
    /// change.
    pub fn bind_key(
        &mut self,
        name: &[u8],
        key: u64,
        note: Option<&[u8]>,
        repeat: bool,
        commands: Option<ParsedCommands>,
    ) {
        self.effects.push(CmdEffect::BindKey {
            table: name.to_vec(),
            key,
            note: note.map(<[u8]>::to_vec),
            repeat,
            commands,
        });
    }

    /// Removes the key table called `name`, once the command returns.
    pub fn remove_key_table(&mut self, name: &[u8]) {
        self.effects.push(CmdEffect::RemoveKeyTable {
            name: name.to_vec(),
        });
    }

    /// The logged messages, newest first.
    pub fn messages(&self) -> Vec<Message> {
        with_message_log(|log| log.iter().cloned().collect())
    }

    /// A copy of the global environment.
    pub fn global_environ(&self) -> Environ {
        with_global_environ(|env| env.clone())
    }

    /// Changes a variable of the global environment (`session` None) or
    /// of a session's environment, once the command returns.
    pub fn change_environ(&mut self, session: Option<SessionId>, change: EnvironChange) {
        self.effects.push(CmdEffect::Environ { session, change });
    }

    /// Prints the terminals in use (`terminals`, only the one of
    /// `terminal_client` if given) and the jobs, once the command returns.
    pub fn print_summaries(&mut self, terminals: bool, terminal_client: Option<ClientId>, jobs: bool) {
        self.effects.push(CmdEffect::PrintSummaries {
            terminals,
            terminal_client,
            jobs,
        });
    }

    /// The flags the command was parsed with (source-file's verbose
    /// reaches the files a verbose file sources).
    pub fn parse_flags(&self) -> CmdParseInputFlags {
        self.parse_flags
    }

    /// Prints `text` as an error once the command returns, without
    /// failing it.
    pub fn error(&mut self, text: impl Into<crate::text_bytes::ByteText>) {
        self.effects.push(CmdEffect::Error(text.into()));
    }

    /// Adds `text` to the configuration's causes.
    pub fn config_cause(&mut self, text: String) {
        self.effects.push(CmdEffect::ConfigCause(text));
    }

    /// Queues a configuration file's commands after those of the file
    /// before.
    pub fn queue_config(&mut self, commands: ParsedCommands, path: String) {
        self.effects.push(CmdEffect::QueueConfig { commands, path });
    }

    /// Raises the source-file nesting depth of `client`.
    pub fn enter_source(&mut self, client: Option<ClientId>) {
        self.effects.push(CmdEffect::EnterSource(client));
    }

    /// Queues the end of a source-file command after its files' commands.
    pub fn source_file_done(&mut self, client: Option<ClientId>) {
        self.effects.push(CmdEffect::SourceFileDone(client));
    }

    /// Queues `commands` after the command's item, after any it queued
    /// before, once the command returns. In a detached context they go
    /// on the client's queue.
    pub fn queue(&mut self, commands: ParsedCommands) {
        self.effects.push(CmdEffect::Queue(commands));
    }

    /// Queues an error for `client`, shown as a queued command's error.
    pub fn queue_error(&mut self, client: Option<ClientId>, text: Vec<u8>) {
        self.effects.push(CmdEffect::QueueError { client, text });
    }

    /// Sets the exit status of the item's client, if it is not attached.
    pub fn set_client_retval(&mut self, retval: i32) {
        self.effects.push(CmdEffect::ClientRetval(retval));
    }

    /// Shows `text` as a line in view mode in `pane`, or in the active
    /// pane of the client's session (or the best pane) without one.
    pub fn show_in_pane(&mut self, pane: Option<PaneId>, text: Vec<u8>) {
        self.effects.push(CmdEffect::ShowInPane { pane, text });
    }

    /// Detach `client`, with `kill` telling it to kill its parent.
    pub fn detach_client(&mut self, client: ClientId, kill: bool) {
        self.effects.push(CmdEffect::DetachClient { client, kill });
    }

    /// Detach `client` and have it run `command` in its place.
    pub fn exec_client(&mut self, client: ClientId, command: Vec<u8>) {
        self.effects.push(CmdEffect::ExecClient { client, command });
    }

    /// Suspend `client`.
    pub fn suspend_client(&mut self, client: ClientId) {
        self.effects.push(CmdEffect::SuspendClient(client));
    }

    /// Ask the server to exit once the command returns.
    pub fn kill_server(&mut self) {
        self.effects.push(CmdEffect::KillServer);
    }

    /// Send `keys` once the command returns (see [`CmdEffect::SendKeys`]).
    pub fn send_keys(
        &mut self,
        pane: PaneId,
        client: Option<ClientId>,
        through_client: bool,
        keys: Vec<SentKey>,
        repeat: u32,
        after_item: bool,
    ) {
        self.effects.push(CmdEffect::SendKeys {
            pane,
            client,
            through_client,
            keys,
            repeat,
            after_item,
        });
    }

    /// Set the repeat count of `pane`'s mode.
    pub fn set_mode_prefix(&mut self, pane: PaneId, prefix: u32) {
        self.effects.push(CmdEffect::SetModePrefix { pane, prefix });
    }

    /// Run the command's arguments as a command of `pane`'s mode.
    pub fn mode_command(&mut self, pane: PaneId, client: Option<ClientId>) {
        self.effects.push(CmdEffect::ModeCommand { pane, client });
    }

    /// Send the command's mouse event to the pane under it.
    pub fn mouse_key(&mut self, client: Option<ClientId>) {
        self.effects.push(CmdEffect::MouseKey { client });
    }

    /// Close `pane`'s pipe and start `start` once the command returns.
    pub fn pipe_pane(&mut self, pane: PaneId, start: Option<PipeStart>) {
        self.effects.push(CmdEffect::PipePane { pane, start });
    }

    /// Make the change `op` to panes once the command returns.
    pub fn pane_op(&mut self, op: super::pane_op::PaneOp) {
        self.effects.push(CmdEffect::Pane(op));
    }

    /// Make the change `op` to windows once the command returns.
    pub fn window_op(&mut self, op: super::window_op::WindowOp) {
        self.effects.push(CmdEffect::Window(op));
    }

    /// Make the change `op` to sessions or clients once the command
    /// returns.
    pub fn session_op(&mut self, op: super::session_op::SessionOp) {
        self.effects.push(CmdEffect::Session(op));
    }

    /// Make the change `op` to a pane's modes once the command returns.
    pub fn mode_op(&mut self, op: super::mode_op::ModeOp) {
        self.effects.push(CmdEffect::Mode(op));
    }

    /// Make `op` to a client's overlay once the command returns.
    pub fn overlay_op(&mut self, op: super::overlay_op::OverlayOp) {
        self.effects.push(CmdEffect::Overlay(op));
    }

    /// Write `data` to `client` once the command returns, as
    /// capture-pane -p does (see [`CmdEffect::ClientOutput`]).
    pub fn client_output(&mut self, client: ClientId, data: Vec<u8>) {
        self.effects.push(CmdEffect::ClientOutput { client, data });
    }

    /// Make `change` to `client` once the command returns.
    pub fn refresh(&mut self, client: ClientId, change: ClientRefresh) {
        self.effects.push(CmdEffect::Refresh { client, change });
    }

    /// Reset `pane`'s terminal and palette.
    pub fn reset_pane(&mut self, pane: PaneId) {
        self.effects.push(CmdEffect::ResetPane(pane));
    }

    /// Lock `target` once the command returns.
    pub fn lock(&mut self, target: LockTarget) {
        self.effects.push(CmdEffect::Lock(target));
    }

    /// Takes the recorded effects, oldest first.
    pub fn take_effects(&mut self) -> Vec<CmdEffect> {
        std::mem::take(&mut self.effects)
    }
}

/// The wait channels and event waiters, for wait-for. Changes happen at
/// once, the items they let go on are continued once the command
/// returns.
pub struct ChannelAccess<'c> {
    effects: &'c mut Vec<CmdEffect>,
}

impl ChannelAccess<'_> {
    fn continue_all(&mut self, waiters: impl IntoIterator<Item = Waiter>) {
        for w in waiters {
            self.effects.push(CmdEffect::Continue(w.item));
        }
    }

    /// wait-for -S: lets the waiters on `name` go on, or keeps the signal.
    pub fn signal(&mut self, name: &[u8]) {
        let woken = with_wait_channels(|w| w.signal(name));
        self.continue_all(woken);
    }

    /// wait-for -U: unlocks `name`, the next locker gets it.
    pub fn unlock(&mut self, name: &[u8]) -> Result<(), NotLocked> {
        let next = with_wait_channels(|w| w.unlock(name))?;
        self.continue_all(next);
        Ok(())
    }

    /// The clients waiting on or locking `name`.
    pub fn waiters(&self, name: &[u8]) -> Vec<ClientId> {
        with_wait_channels(|w| w.list(name)).into_iter().map(|w| w.client).collect()
    }

    /// wait-for -w: lets `client`'s command on `name` go on.
    pub fn wake(&mut self, name: &[u8], client: ClientId) {
        let woken = with_wait_channels(|w| w.wake(name, |x| x.client == client));
        self.continue_all(woken);
    }

    /// The commands waiting for event `name`, oldest first: their
    /// numbers and clients.
    pub fn event_waiters(&self, name: &str) -> Vec<(u32, ClientId)> {
        with_event_waiters(|list| list.waiting_for(name))
            .into_iter()
            .map(|w| (w.id, w.client))
            .collect()
    }

    /// Lets the command waiting for an event numbered `id` go on.
    pub fn end_event_wait(&mut self, id: u32) {
        for w in with_event_waiters(|list| list.take(|w| w.id == id)) {
            self.effects.push(CmdEffect::Continue(w.item));
            self.effects.push(CmdEffect::RemoveSink(w.sink));
        }
    }
}

/// The prompt history, for a command.
pub struct PromptHistoryAccess;

impl PromptHistoryAccess {
    /// The entries of `ty`, oldest first.
    pub fn entries(&self, ty: PromptType) -> Vec<Vec<u8>> {
        with_prompt_history(|h| h.entries(ty).to_vec())
    }

    /// Delete all entries of `ty`.
    pub fn clear(&self, ty: PromptType) {
        with_prompt_history(|h| h.clear(ty));
    }
}

/// The paste buffers, for a command. Changes are recorded as effects so
/// the dispatcher raises their notifications.
pub struct PasteAccess<'c> {
    limit: u32,
    now: i64,
    effects: &'c mut Vec<CmdEffect>,
}

impl PasteAccess<'_> {
    /// The buffer called `name`. Names that are not UTF-8 find nothing,
    /// no buffer can have one.
    pub fn get(self, name: &[u8]) -> Option<PasteBuffer> {
        let name = std::str::from_utf8(name).ok()?;
        with_paste(|store| store.get(name).cloned())
    }

    /// Whether there are no buffers, named or automatic.
    pub fn is_empty(&self) -> bool {
        with_paste(|store| store.is_empty())
    }

    /// The newest automatic buffer.
    pub fn top(&self) -> Option<PasteBuffer> {
        with_paste(|store| store.top().cloned())
    }

    /// All buffers, sorted by `criteria` (newest first without -O).
    pub fn sorted(&self, criteria: &SortCriteria) -> Vec<PasteBuffer> {
        let buffers = with_paste(|store| store.iter().cloned().collect());
        sort_buffers(buffers, criteria)
    }

    /// Set buffer `name` to `data`, or add an automatic buffer if `name`
    /// is `None`.
    pub fn set(&mut self, name: Option<&[u8]>, data: Rc<[u8]>) -> Result<(), PasteError> {
        let (limit, now) = (self.limit, self.now);
        let events = with_paste(|store| store.set(name, data, limit, now))?;
        self.effects.extend(events.into_iter().map(CmdEffect::Paste));
        Ok(())
    }

    /// Rename buffer `old` to `new`.
    pub fn rename(&mut self, old: &str, new: &[u8]) -> Result<(), PasteError> {
        let events = with_paste(|store| store.rename(old, new))?;
        self.effects.extend(events.into_iter().map(CmdEffect::Paste));
        Ok(())
    }

    /// Delete buffer `name`. Returns false if there is none.
    pub fn delete(&mut self, name: &str) -> bool {
        let event = with_paste(|store| store.delete(name));
        let found = event.is_some();
        self.effects.extend(event.map(CmdEffect::Paste));
        found
    }
}

/// Helpers for testing commands without a server.
#[cfg(test)]
pub(crate) mod testing {
    use std::collections::BTreeMap;
    use std::ffi::CString;

    use super::{
        CmdArgs, CmdCtx, CmdCtxParts, CmdEffect, CmdHost, FormatEntities, FormatScope, FormatValue,
        FoundTarget, GlobFailed, ListedBinding,
    };
    use crate::arguments::{Args, ArgsEntry};
    use crate::cmd::options_access::{OptionAccess, TestOptions};
    use crate::cmd::wait::{ParsedCommands, PreparedCommands};
    use crate::links::{Winlink, WinlinkId};
    use crate::paste::PasteEvent;
    use crate::sort::SortCriteria;
    use crate::server::client::ClientId;
    use crate::arguments::ArgsValue;
    use crate::cmd::find::{CmdFindFlags, CmdFindType};
    use crate::cmd::parse::CmdParseInputFlags;
    use crate::window::{PaneId, WindowId};
    use crate::session::SessionId;
    use crate::keys::codes::KeyCode;

    /// A host that answers from tables. An expansion is the template
    /// followed by what it was expanded for (`describe`), or only the
    /// template if `plain`, and a filter is true unless it is empty or
    /// "0". Sorted lists come in table
    /// order whatever the criteria, the sorting is tested elsewhere.
    #[derive(Default)]
    pub struct TestHost {
        pub plain: bool,
        /// Whether expansions for entities (arguments expanded for the
        /// target) are the template alone, when others are described.
        pub plain_entities: bool,
        pub sessions: Vec<SessionId>,
        pub winlinks: Vec<Winlink>,
        pub panes: Vec<(WinlinkId, Vec<PaneId>)>,
        pub clients: Vec<(ClientId, Option<SessionId>)>,
        pub bindings: Vec<ListedBinding>,
        pub prefix: KeyCode,
        pub users: Vec<(u32, Vec<u8>)>,
        pub groups: Vec<(u32, Vec<u8>)>,
        pub uid: u32,
        /// The command arguments, by index, for `prepare_commands`.
        pub commands: Vec<Vec<u8>>,
        pub cwd: Vec<u8>,
        /// Client names.
        pub client_names: Vec<(ClientId, Vec<u8>)>,
        /// Glob patterns and what they match (no entry: no match).
        pub globs: Vec<(Vec<u8>, Vec<Vec<u8>>)>,
        pub source_depth: u32,
        pub config_loaded: bool,
        /// Whether a prompt is open (for every client and pane).
        pub prompt_open: bool,
        /// The option trees.
        pub options: TestOptions,
        /// The pane under the mouse and its session.
        pub mouse_pane: Option<PaneId>,
        pub mouse_session: Option<SessionId>,
        /// What `place_view` answers.
        pub place_view: Option<crate::overlay::placement::PlaceView>,
        /// What every client shows over its panes (None when unset).
        pub overlay: Option<crate::cmd::overlay_op::OverlayState>,
        /// What `capture` returns, whatever it is asked, and the
        /// requests it was asked.
        pub captured: Option<Vec<u8>>,
        pub capture_requests: std::rc::Rc<std::cell::RefCell<Vec<(PaneId, crate::pane::capture::CaptureRequest)>>>,
        /// What `pending_input` returns.
        pub pending: Vec<u8>,
        /// What `dump_grid` returns.
        pub grid_dump: Vec<u8>,
        /// Whether every client can be printed to.
        pub can_print: bool,
        /// What `find_target` finds, whatever it is asked.
        pub found: Option<FoundTarget>,
        /// Whether every client is nested.
        pub nested: bool,
        /// Session names.
        pub session_names: Vec<(SessionId, Vec<u8>)>,
    }

    /// What the test host appends to an expanded template: the scope,
    /// then each value as name=value.
    pub fn describe(scope: &FormatScope, values: &[(&str, FormatValue)]) -> String {
        let id = |id: Option<u64>| id.map_or("-".to_string(), |id| id.to_string());
        let mut out = match scope {
            FormatScope::Entities(e) => format!(
                " c{} s{} w{} p{}",
                id(e.client.map(|c| c.0)),
                id(e.session.map(|s| s.0.into())),
                id(e.winlink.map(|w| w.0.into())),
                id(e.pane.map(|p| p.0.into())),
            ),
            FormatScope::Target => " target".to_string(),
            FormatScope::PasteBuffer(pb) => format!(" buffer {}", pb.name()),
            FormatScope::Plain => " plain".to_string(),
        };
        for (name, value) in values {
            match value {
                FormatValue::Bytes(b) => out += &format!(" {name}={}", String::from_utf8_lossy(b)),
                FormatValue::Time(t) => out += &format!(" {name}=@{t}"),
            }
        }
        out
    }

    impl CmdHost for TestHost {
        fn expand(
            &mut self,
            scope: &FormatScope,
            values: &[(&str, FormatValue)],
            filter: Option<&[u8]>,
            template: &[u8],
        ) -> Option<Vec<u8>> {
            if filter.is_some_and(|f| f.is_empty() || f == b"0") {
                return None;
            }
            let mut out = template.to_vec();
            let plain = self.plain || (self.plain_entities && matches!(scope, FormatScope::Entities(_)));
            if !plain {
                out.extend_from_slice(describe(scope, values).as_bytes());
            }
            Some(out)
        }

        fn sessions(&mut self, _criteria: &SortCriteria) -> Vec<SessionId> {
            self.sessions.clone()
        }

        fn winlinks(&mut self, session: Option<SessionId>, _criteria: &SortCriteria) -> Vec<Winlink> {
            self.winlinks
                .iter()
                .filter(|wl| session.is_none_or(|s| wl.session == s))
                .copied()
                .collect()
        }

        fn panes(&mut self, winlink: WinlinkId, _criteria: &SortCriteria) -> Vec<PaneId> {
            self.panes
                .iter()
                .find(|(id, _)| *id == winlink)
                .map(|(_, panes)| panes.clone())
                .unwrap_or_default()
        }

        fn clients(&mut self, _criteria: &SortCriteria) -> Vec<(ClientId, Option<SessionId>)> {
            self.clients.clone()
        }

        fn all_clients(&mut self) -> Vec<(ClientId, Option<SessionId>)> {
            self.clients.clone()
        }

        fn mouse_pane(&mut self) -> Option<PaneId> {
            self.mouse_pane
        }

        fn mouse_session(&mut self) -> Option<SessionId> {
            self.mouse_session
        }

        fn place_view(&mut self) -> Option<crate::overlay::placement::PlaceView> {
            self.place_view
        }

        fn client_overlay(&mut self, _client: ClientId) -> crate::cmd::overlay_op::OverlayState {
            self.overlay.unwrap_or(crate::cmd::overlay_op::OverlayState::None)
        }

        fn capture(&mut self, pane: PaneId, request: &crate::pane::capture::CaptureRequest) -> Option<Vec<u8>> {
            self.capture_requests.borrow_mut().push((pane, *request));
            self.captured.clone()
        }

        fn pending_input(&mut self, _pane: PaneId) -> Vec<u8> {
            self.pending.clone()
        }

        fn dump_grid(&mut self, _pane: PaneId) -> Vec<u8> {
            self.grid_dump.clone()
        }

        fn can_print(&mut self, _client: ClientId) -> bool {
            self.can_print
        }

        fn find_target(
            &mut self,
            _target: Option<&[u8]>,
            _kind: CmdFindType,
            _flags: CmdFindFlags,
        ) -> Option<FoundTarget> {
            self.found
        }

        fn best_client(&mut self, session: SessionId) -> Option<ClientId> {
            self.clients.iter().find(|(_, s)| *s == Some(session)).map(|(c, _)| *c)
        }

        fn expand_with_time(&mut self, entities: &FormatEntities, verbose: bool, template: &[u8]) -> Vec<u8> {
            let mut out = template.to_vec();
            if !self.plain {
                out.extend(format!(" {entities:?} verbose={verbose}").bytes());
            }
            out
        }

        fn format_entries(&mut self, entities: &FormatEntities) -> Vec<(Vec<u8>, Vec<u8>)> {
            vec![
                (b"pane".to_vec(), format!("{:?}", entities.pane).into_bytes()),
                (b"session".to_vec(), format!("{:?}", entities.session).into_bytes()),
            ]
        }

        fn key_bindings(&mut self, table: Option<&[u8]>, _criteria: &SortCriteria) -> Vec<ListedBinding> {
            self.bindings
                .iter()
                .filter(|b| table.is_none_or(|t| b.table == t))
                .cloned()
                .collect()
        }

        fn prefix_key(&mut self) -> KeyCode {
            self.prefix
        }

        fn user_by_name(&mut self, name: &[u8]) -> Option<(u32, Vec<u8>)> {
            self.users.iter().find(|(_, n)| n == name).cloned()
        }

        fn group_by_name(&mut self, name: &[u8]) -> Option<(u32, Vec<u8>)> {
            self.groups.iter().find(|(_, n)| n == name).cloned()
        }

        fn user_name(&mut self, uid: u32) -> Option<Vec<u8>> {
            self.users.iter().find(|(id, _)| *id == uid).map(|(_, n)| n.clone())
        }

        fn group_name(&mut self, gid: u32) -> Option<Vec<u8>> {
            self.groups.iter().find(|(id, _)| *id == gid).map(|(_, n)| n.clone())
        }

        fn uid(&mut self) -> u32 {
            self.uid
        }

        fn prepare_commands(
            &mut self,
            idx: usize,
            default: Option<&[u8]>,
            _wait: bool,
            _expand: bool,
        ) -> PreparedCommands {
            let text = self.commands.get(idx).map(Vec::as_slice).or(default).unwrap_or_default();
            PreparedCommands::text(text)
        }

        fn glob(&mut self, pattern: &[u8]) -> Result<Vec<Vec<u8>>, GlobFailed> {
            self.globs
                .iter()
                .find(|(p, _)| p == pattern)
                .map(|(_, paths)| paths.clone())
                .ok_or(GlobFailed {
                    no_match: true,
                    message: "No such file or directory".to_string(),
                })
        }

        fn source_depth(&mut self, _client: Option<ClientId>) -> u32 {
            self.source_depth
        }

        fn config_loaded(&mut self) -> bool {
            self.config_loaded
        }

        fn parse_arguments(&mut self, from: usize) -> Result<ParsedCommands, String> {
            let text = self.commands.get(from..).unwrap_or_default().join(&b' ');
            PreparedCommands::text(&text).make(&[])
        }

        fn window_panes(&mut self, window: WindowId) -> Vec<PaneId> {
            self.options
                .pane_windows
                .iter()
                .filter(|(_, w)| *w == window)
                .map(|(p, _)| *p)
                .collect()
        }

        fn options(&mut self) -> &mut dyn OptionAccess {
            &mut self.options
        }

        /// The file's contents as the commands' text (after "verbose: "
        /// with -v), or the error when they start with "bad".
        fn parse_config(
            &mut self,
            data: &[u8],
            path: &str,
            flags: CmdParseInputFlags,
        ) -> Result<Option<ParsedCommands>, String> {
            if data.starts_with(b"bad") {
                return Err(format!("{path}:1: {}", String::from_utf8_lossy(data).trim_end()));
            }
            if flags.intersects(CmdParseInputFlags::CMD_PARSE_PARSEONLY) {
                return Ok(None);
            }
            if flags.intersects(CmdParseInputFlags::CMD_PARSE_VERBOSE) {
                let text = [&b"verbose: "[..], data].concat();
                return PreparedCommands::text(&text).make(&[]).map(Some);
            }
            PreparedCommands::text(data).make(&[]).map(Some)
        }

        fn client_name(&mut self, client: ClientId) -> Option<Vec<u8>> {
            self.client_names.iter().find(|(id, _)| *id == client).map(|(_, n)| n.clone())
        }

        fn client_by_name(&mut self, name: &[u8]) -> Option<ClientId> {
            self.client_names.iter().find(|(_, n)| n == name).map(|(id, _)| *id)
        }

        fn has_prompt(&mut self, _client: ClientId, _pane: Option<PaneId>) -> bool {
            self.prompt_open
        }

        fn session_by_name(&mut self, name: &[u8]) -> Option<SessionId> {
            self.session_names.iter().find(|(_, n)| n == name).map(|(id, _)| *id)
        }

        fn session_name(&mut self, session: SessionId) -> Option<Vec<u8>> {
            self.session_names.iter().find(|(id, _)| *id == session).map(|(_, n)| n.clone())
        }

        fn nested(&mut self, _client: ClientId) -> bool {
            self.nested
        }

        fn cwd(&mut self, _client: Option<ClientId>, _session: Option<SessionId>) -> Vec<u8> {
            self.cwd.clone()
        }
    }

    /// What `effects` queue, as the test host's text.
    pub fn queued(effects: &[CmdEffect]) -> Vec<String> {
        effects
            .iter()
            .filter_map(|e| match e {
                CmdEffect::Queue(c) => Some(String::from_utf8_lossy(c.text()).into_owned()),
                _ => None,
            })
            .collect()
    }

    /// The lines printed among `effects`, as text.
    pub fn printed(effects: &[CmdEffect]) -> Vec<String> {
        effects
            .iter()
            .filter_map(|e| match e {
                CmdEffect::Print(data) => Some(String::from_utf8_lossy(data).into_owned()),
                _ => None,
            })
            .collect()
    }

    /// Parsed arguments: `flags` are flags with an optional value, then
    /// `values` after them.
    pub fn args(flags: &[(char, Option<&str>)], values: &[&str]) -> Args {
        let mut tree = BTreeMap::new();
        for &(flag, value) in flags {
            let entry = tree.entry(flag as u8).or_insert_with(|| ArgsEntry {
                flag: flag as u8,
                values: Vec::new(),
                count: 0,
                flags: 0,
            });
            entry.count += 1;
            if let Some(value) = value {
                entry.values.push(ArgsValue::String {
                    string: CString::new(value).unwrap(),
                });
            }
        }
        let values = values
            .iter()
            .map(|v| ArgsValue::String {
                string: CString::new(*v).unwrap(),
            })
            .collect();
        Args { tree, values }
    }

    /// Context parts with no client or target, buffer-limit 50 and time
    /// 1000.
    pub fn parts() -> CmdCtxParts {
        CmdCtxParts {
            client: None,
            target_client: None,
            target_pane: None,
            target_winlink: None,
            target_window: None,
            target_index: None,
            target_session: None,
            source_session: None,
            source_pane: None,
            source_winlink: None,
            source_window: None,
            now: 1000,
            buffer_limit: 50,
            parse_flags: CmdParseInputFlags::empty(),
            event_key: crate::keys::codes::KEYC_NONE,
            in_global_queue: false,
        }
    }

    /// A context for `args` with an empty test host whose expansions
    /// are the templates as they are.
    pub fn ctx(args: &Args, parts: CmdCtxParts) -> CmdCtx<'_> {
        let host = TestHost {
            plain: true,
            ..TestHost::default()
        };
        ctx_with(args, parts, host)
    }

    /// A context for `args` with `host`.
    pub fn ctx_with(args: &Args, parts: CmdCtxParts, host: TestHost) -> CmdCtx<'_> {
        CmdCtx::new(CmdArgs::new(args), parts, Box::new(host))
    }

    /// The paste events among `effects`.
    pub fn paste_events(effects: &[CmdEffect]) -> Vec<PasteEvent> {
        effects
            .iter()
            .filter_map(|e| match e {
                CmdEffect::Paste(event) => Some(event.clone()),
                _ => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{args, ctx, parts, paste_events};
    use super::*;
    #[test]
    fn args_accessors() {
        let a = args(&[('a', None), ('b', Some("x")), ('b', Some("y"))], &["one", ""]);
        let args = CmdArgs::new(&a);
        assert!(args.has('a'));
        assert!(args.has('b'));
        assert!(!args.has('c'));
        assert_eq!(args.get('b'), Some(&b"y"[..]), "the last value counts");
        assert_eq!(args.get('a'), None);
        assert_eq!(args.get('c'), None);
        assert_eq!(args.count(), 2);
        assert_eq!(args.string(0), Some(&b"one"[..]));
        assert_eq!(args.string(1), Some(&b""[..]));
        assert_eq!(args.string(2), None);
    }

    #[test]
    fn paste_changes_are_recorded_in_order() {
        let a = args(&[], &[]);
        let mut ctx = ctx(&a, parts());
        ctx.paste().set(Some(b"one"), Rc::from(&b"1"[..])).unwrap();
        ctx.print("between");
        ctx.paste().rename("one", b"two").unwrap();
        assert!(ctx.paste().delete("two"));
        assert!(!ctx.paste().delete("two"));
        let effects = ctx.take_effects();
        assert!(matches!(effects[1], CmdEffect::Print(ref p) if p == b"between"));
        assert_eq!(
            paste_events(&effects),
            [
                PasteEvent::Changed("one".into()),
                PasteEvent::Deleted("one".into()),
                PasteEvent::Changed("two".into()),
                PasteEvent::Deleted("two".into()),
            ]
        );
    }

    #[test]
    fn paste_uses_the_limit_and_time_given() {
        let a = args(&[], &[]);
        let mut p = parts();
        p.buffer_limit = 1;
        p.now = 77;
        let mut ctx = ctx(&a, p);
        ctx.paste().set(None, Rc::from(&b"1"[..])).unwrap();
        ctx.paste().set(None, Rc::from(&b"2"[..])).unwrap();
        let all = ctx.paste().sorted(&SortCriteria::default());
        assert_eq!(all.len(), 1, "buffer-limit 1 keeps one");
        assert_eq!(&all[0].data()[..], b"2");
        assert_eq!(all[0].created(), 77);
        assert_eq!(ctx.paste().get(b"buffer1").map(|pb| pb.order()), Some(all[0].order()));
        assert_eq!(ctx.paste().get(b"bad\xff"), None);
    }

    #[test]
    fn file_errors_put_the_path_last() {
        let e = FileError {
            message: "No such file or directory".into(),
            path: "/x".into(),
        };
        assert_eq!(e.to_string(), "No such file or directory: /x");
    }
}
