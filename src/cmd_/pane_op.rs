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
//! What the pane commands change, as values (run 47, F8 part 5). A
//! command decides and records a [`PaneOp`] with `CmdCtx::pane_op`.
//! `src/pane_ops.rs` carries it out once the command returns, in the
//! order C does the steps, and returns C's error when a step fails
//! after others were done.

#![forbid(unsafe_code)]

use crate::cmd_::context::CmdArgs;
use crate::{ClientId, PaneId, SessionId, WinlinkId};

/// What a pane command starts in a pane: the command (none for the
/// default command), the -e variables and the -c directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpawnRequest {
    pub argv: Vec<Vec<u8>>,
    pub environ: Vec<Vec<u8>>,
    pub cwd: Option<Vec<u8>>,
}

impl SpawnRequest {
    /// The request of a command's arguments: the arguments after the
    /// flags, every -e and the last -c.
    pub fn from_args(args: CmdArgs<'_>) -> Self {
        Self {
            argv: args.vector(),
            environ: args.values('e').map(<[u8]>::to_vec).collect(),
            cwd: args.get('c').map(<[u8]>::to_vec),
        }
    }
}

/// Which pane swap-pane swaps the target with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapWith {
    /// The source pane (-s).
    Source,
    /// The pane after the target, or the first (-D).
    Next,
    /// The pane before the target, or the last (-U).
    Previous,
}

/// A direction to look for a pane in (select-pane -L, -R, -U, -D).
pub use crate::window_state::Direction;

/// What select-pane does to a pane, in C's order: set the deprecated
/// style (-P) and print it (-g), find the pane in `direction`, turn its
/// input on or off, set its title, or else make it active.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectPane {
    pub session: Option<SessionId>,
    pub winlink: WinlinkId,
    pub pane: PaneId,
    /// -P: window-style and window-active-style of the target pane.
    pub style: Option<Vec<u8>>,
    /// -g: print the target pane's window-style and stop.
    pub print_style: bool,
    pub direction: Option<Direction>,
    /// -e (true) or -d (false).
    pub input: Option<bool>,
    /// -T, a format expanded for the target.
    pub title: Option<Vec<u8>>,
    /// -Z: keep a zoomed window zoomed.
    pub zoom: bool,
}

/// What resize-pane changes besides zoom: the pane's width and height
/// (-x, -y, cells or a percentage of the window) and its edges (-U, -D,
/// -L, -R in that order, each with its adjustment). Sizes and
/// adjustments are parsed when they are reached, as in C, so an error
/// comes after the window was unzoomed and the sizes before it set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResizePane {
    pub winlink: WinlinkId,
    pub pane: PaneId,
    pub width: Option<Vec<u8>>,
    pub height: Option<Vec<u8>>,
    pub edges: Vec<(Direction, Vec<u8>)>,
}

/// The size of a new tiled pane (split-window and join-pane), as given:
/// -l (cells, or a percentage with %) or -p (a percentage). Both are
/// formats, expanded when the size is worked out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TiledSize {
    Size(Vec<u8>),
    Percentage(Vec<u8>),
}

impl TiledSize {
    /// The size of a command's -l, or else -p.
    pub fn from_args(args: CmdArgs<'_>) -> Option<Self> {
        if args.has('l') {
            Some(Self::Size(args.get('l').unwrap_or_default().to_vec()))
        } else if args.has('p') {
            Some(Self::Percentage(args.get('p').unwrap_or_default().to_vec()))
        } else {
            None
        }
    }
}

/// What join-pane and move-pane do: split the target pane (below, or
/// beside it with `horizontal`, before it with `before`, across the
/// whole window with `full`, `size` big) and move the source pane into
/// the new cell. Without `detached` the moved pane becomes active and
/// the target's window current.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinPane {
    pub source: WinlinkId,
    pub source_pane: PaneId,
    pub session: Option<SessionId>,
    pub target: WinlinkId,
    pub target_pane: PaneId,
    pub horizontal: bool,
    pub before: bool,
    pub full: bool,
    pub size: Option<TiledSize>,
    pub detached: bool,
}

/// What break-pane does: moves the source pane into a window of its own
/// (or links the source window when the pane is its only one) in the
/// target session, at the target's index, or the first free index
/// after (`after`) or before (`before`) the target winlink, which other
/// windows move up for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BreakPane {
    pub source_session: Option<SessionId>,
    pub source: WinlinkId,
    pub source_pane: PaneId,
    pub session: Option<SessionId>,
    pub target: Option<WinlinkId>,
    pub index: Option<i32>,
    /// The target client, the new window's latest client.
    pub client: Option<ClientId>,
    pub after: bool,
    pub before: bool,
    /// -n: the new window's name, automatic-rename turned off.
    pub name: Option<Vec<u8>>,
    /// -d: the new window does not become current.
    pub detached: bool,
    /// -P with the -F format if given: print the new pane.
    pub print: Option<Option<Vec<u8>>>,
}

/// What split-window does: splits the target pane (below, or beside it
/// with `horizontal`, before it with `before`, across the window with
/// `full`, `size` big) and starts `spawn` in the new pane, or leaves it
/// empty, reading the client's input into it with `input`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitWindow {
    pub session: Option<SessionId>,
    pub winlink: WinlinkId,
    pub pane: PaneId,
    /// The target client, for -P's format.
    pub client: Option<ClientId>,
    pub horizontal: bool,
    pub before: bool,
    pub full: bool,
    /// -Z: keep a zoomed window zoomed.
    pub zoom: bool,
    pub size: Option<TiledSize>,
    pub spawn: SpawnRequest,
    /// No program: -I, or an empty command.
    pub empty: bool,
    /// -I: the client's input goes to the new pane.
    pub input: bool,
    /// -I with a command that is not empty: an error once the window is
    /// unzoomed (3.8's "command cannot be given for empty pane").
    pub command_with_empty: bool,
    /// -d: the new pane does not become active.
    pub detached: bool,
    /// -P with the -F format if given: print the new pane.
    pub print: Option<Option<Vec<u8>>>,
}

/// A change to panes that a pane command makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaneOp {
    /// Kill a pane (kill-pane), and its window when it was the last.
    Kill(PaneId),
    /// Kill every pane of the winlink's window but `keep` (kill-pane -a)
    /// that `filter` is true for (-f, expanded for each pane after the
    /// kills before it): the window is unzoomed first and redrawn after.
    KillOthers {
        session: Option<SessionId>,
        winlink: WinlinkId,
        keep: PaneId,
        filter: Option<Vec<u8>>,
    },
    /// Move every pane of the winlink's window to the place of the next
    /// (rotate-window), or of the one before with `down`, and make the
    /// pane after the active one active. With `zoom` a zoomed window is
    /// zoomed again after.
    Rotate { winlink: WinlinkId, down: bool, zoom: bool },
    /// Swap two panes (swap-pane): the source pane, or the target's
    /// neighbour as `with` says, takes the target's place and the target
    /// the source's. Without `detached` the panes stay active where they
    /// go. With `zoom` zoomed windows are zoomed again after.
    Swap {
        source: WinlinkId,
        source_pane: PaneId,
        target: WinlinkId,
        target_pane: PaneId,
        with: SwapWith,
        detached: bool,
        zoom: bool,
    },
    /// Make the window's last pane active (last-pane, select-pane -l),
    /// or with `input` turn its input on or off instead. Fails with "no
    /// last pane" when it has none.
    LastPane {
        winlink: WinlinkId,
        input: Option<bool>,
        zoom: bool,
    },
    /// Mark the pane, or clear the mark when it is marked or `clear` is
    /// set (select-pane -m and -M). With `only_visible` (-m) a pane that
    /// is not visible is left alone.
    Mark {
        session: Option<SessionId>,
        winlink: WinlinkId,
        pane: PaneId,
        clear: bool,
        only_visible: bool,
    },
    /// select-pane without -l, -m or -M.
    Select(SelectPane),
    /// Drop the history lines below the cursor of a pane not in a mode
    /// (resize-pane -T).
    TrimHistory(PaneId),
    /// Start resizing panes with the mouse event of the command
    /// (resize-pane -M).
    ResizeByMouse,
    /// Unzoom the winlink's window, or zoom the pane (resize-pane -Z).
    ToggleZoom { winlink: WinlinkId, pane: PaneId },
    /// resize-pane without -T, -M or -Z.
    Resize(ResizePane),
    /// join-pane and move-pane.
    Join(JoinPane),
    /// break-pane.
    Break(BreakPane),
    /// split-window. The command's item may wait after it (see
    /// `src/pane_ops.rs`).
    Split(SplitWindow),
    /// Start `spawn` in a pane again (respawn-pane), or with `empty`
    /// nothing (-E), killing what runs there first with `kill`, otherwise
    /// failing when something does. The session and winlink are the
    /// target's, as `spawn_pane` wants.
    Respawn {
        session: Option<SessionId>,
        winlink: Option<WinlinkId>,
        pane: PaneId,
        spawn: SpawnRequest,
        kill: bool,
        empty: bool,
    },
}
