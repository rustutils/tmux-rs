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
//! `src/pane/ops.rs` carries it out once the command returns, in the
//! order C does the steps, and returns C's error when a step fails
//! after others were done.

#![forbid(unsafe_code)]

use crate::cmd::context::CmdArgs;
use crate::links::WinlinkId;
use crate::server::client::ClientId;
use crate::session::SessionId;
use crate::window::PaneId;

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
pub use crate::window::state::Direction;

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
/// formats: the adapter expands [`TiledSize::template`] for the target
/// before the window is unzoomed, and [`TiledSize::resolve`] turns the
/// result into cells (3.8's `layout_get_tiled_cell`).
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

    /// Whether this is -l with a trailing %. 3.8 looks for it before
    /// the expansion, so a format that makes a % is not a percentage.
    fn is_percent(&self) -> bool {
        matches!(self, Self::Size(v) if v.last() == Some(&b'%'))
    }

    /// The format to expand: the value, without the % of a -l
    /// percentage.
    pub fn template(&self) -> &[u8] {
        match self {
            Self::Size(v) if self.is_percent() => &v[..v.len() - 1],
            Self::Size(v) | Self::Percentage(v) => v,
        }
    }

    /// The size in cells from the expanded template, with `curval` the
    /// size of the pane (or of the window for -f) in the direction of
    /// the split. The error is what follows "invalid tiled geometry".
    pub fn resolve(&self, expanded: &[u8], curval: u32) -> Result<i32, String> {
        let number = |min: i64, max: i64| {
            // A value that is not UTF-8 has no digits strtonum takes.
            let text = std::str::from_utf8(expanded).unwrap_or("\u{fffd}");
            tmux_compat::strtonum_(text, min, max).map_err(|e| e.to_string_lossy().into_owned())
        };
        let curval = i64::from(curval);
        let cells = match self {
            Self::Size(_) if self.is_percent() => {
                let cells = curval * number(0, 1000)? / 100;
                if cells > i64::from(i32::MAX) {
                    return Err("too large".into());
                }
                cells
            }
            Self::Size(_) => number(0, i64::from(i32::MAX))?,
            Self::Percentage(_) => curval * number(0, 100)? / 100,
        };
        Ok(i32::try_from(cells).expect("checked against i32::MAX"))
    }
}

/// A number as a command's argument may give it, with its format
/// expanded by `expand` first: cells between `min` and `max`, or with a
/// trailing % that much of `curval` (`args_string_percentage_and_expand`).
/// The error is strtonum's or "too small" or "too large".
pub fn percentage_and_expand(
    value: &[u8],
    expand: impl FnOnce(&[u8]) -> Vec<u8>,
    min: i64,
    max: i64,
    curval: i64,
) -> Result<i64, String> {
    let number = |text: &[u8], min: i64, max: i64| {
        // A value that is not UTF-8 has no digits strtonum takes.
        let text = std::str::from_utf8(text).unwrap_or("\u{fffd}");
        tmux_compat::strtonum_(text, min, max).map_err(|e| e.to_string_lossy().into_owned())
    };
    if let Some(template) = value.strip_suffix(b"%") {
        let n = curval * number(&expand(template), 0, 1000)? / 100;
        if n < min {
            return Err("too small".to_string());
        }
        if n > max {
            return Err("too large".to_string());
        }
        Ok(n)
    } else {
        number(&expand(value), min, max)
    }
}

/// new-pane's -x, -y, -X and -Y as given: a floating pane's width,
/// height and place.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FloatingArgs {
    pub width: Option<Vec<u8>>,
    pub height: Option<Vec<u8>>,
    pub x: Option<Vec<u8>>,
    pub y: Option<Vec<u8>>,
}

impl FloatingArgs {
    /// A command's -x, -y, -X and -Y.
    pub fn from_args(args: CmdArgs<'_>) -> Self {
        let get = |f| args.get(f).map(<[u8]>::to_vec);
        Self { width: get('x'), height: get('y'), x: get('X'), y: get('Y') }
    }

    /// The value of new-pane's flag `flag` (`x`, `y`, `X` or `Y`).
    pub fn value(&self, flag: u8) -> Option<&[u8]> {
        match flag {
            b'x' => self.width.as_deref(),
            b'y' => self.height.as_deref(),
            b'X' => self.x.as_deref(),
            b'Y' => self.y.as_deref(),
            _ => None,
        }
    }
}

/// What new-pane -O makes of the modal pane.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ModalPane {
    /// -C: a click outside closes it.
    pub close_on_click: bool,
    /// -D: Escape or C-c closes it.
    pub close_on_cancel: bool,
    /// -K: it gets every key, the key tables are not looked at.
    pub capture_keys: bool,
}

/// Which command makes the pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SplitKind {
    /// split-window: a tiled pane, or next to a floating target a
    /// floating one.
    SplitWindow,
    /// new-pane: a floating pane where `geometry` says, or with `tiled`
    /// (-L) a tiled one as split-window makes. A floating pane with
    /// `over_zoom` (-A) floats over a zoom.
    NewPane {
        tiled: bool,
        over_zoom: bool,
        mouse: bool,
        geometry: FloatingArgs,
        /// -O: the window's modal pane, with what -C, -D and -K add.
        modal: Option<ModalPane>,
    },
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
    /// -W: float the pane in its window instead, where -x, -y, -X and
    /// -Y say, or where it floated last.
    pub float: Option<FloatingArgs>,
}

/// What move-pane does to a floating pane with its new flags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FloatingMove {
    /// -P: a place in the window (`top-left`, `centre` and the rest) or
    /// in the stacking order (`front`, `back` and the rest).
    Place(Vec<u8>),
    /// -z: how many floating panes are above it.
    ZIndex(Vec<u8>),
    /// -X and -Y: where it goes, then -U, -D, -L and -R (each with its
    /// value or 1, in C's order U, D, L, R): how far it moves.
    Move {
        x: Option<Vec<u8>>,
        y: Option<Vec<u8>>,
        edges: Vec<(Direction, Option<Vec<u8>>)>,
    },
}

/// move-pane on a floating pane: see [`FloatingMove`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveFloating {
    pub winlink: WinlinkId,
    pub pane: PaneId,
    pub how: FloatingMove,
}

/// What split-window does: splits the target pane (below, or beside it
/// with `horizontal`, before it with `before`, across the window with
/// `full`, `size` big) and starts `spawn` in the new pane, or leaves it
/// empty, reading the client's input into it with `input`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitWindow {
    /// split-window or new-pane.
    pub kind: SplitKind,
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
    /// -B: the new pane's pane-border-lines, by name.
    pub border_lines: Option<Vec<u8>>,
    /// -k or -m: the new pane stays after its command exits until a
    /// key is pressed (remain-on-exit key), with -m's message (its
    /// remain-on-exit-format) if given.
    pub keep: Option<Option<Vec<u8>>>,
    /// -s: the new pane's window-style and window-active-style.
    pub style: Option<Vec<u8>>,
    /// -S: the new pane's pane-active-border-style.
    pub active_border_style: Option<Vec<u8>>,
    /// -R: the new pane's pane-border-style.
    pub inactive_border_style: Option<Vec<u8>>,
    /// -T: the new pane's title, a format expanded for the target.
    pub title: Option<Vec<u8>>,
    /// -W: the command waits until the new pane's command exits.
    pub wait: bool,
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
    /// (resize-pane -M): tiled panes by the borders under the mouse, a
    /// floating pane by its own.
    ResizeByMouse,
    /// Start moving the floating pane under the mouse (move-pane -M).
    MoveByMouse,
    /// Unzoom the winlink's window, or zoom the pane (resize-pane -Z).
    ToggleZoom { winlink: WinlinkId, pane: PaneId },
    /// resize-pane without -T, -M or -Z.
    Resize(ResizePane),
    /// join-pane and move-pane.
    Join(JoinPane),
    /// break-pane.
    Break(BreakPane),
    /// move-pane with -P, -z, -X, -Y, -U, -D, -L or -R.
    MoveFloating(MoveFloating),
    /// split-window. The command's item may wait after it (see
    /// `src/pane/ops.rs`).
    Split(Box<SplitWindow>),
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

#[cfg(test)]
mod tests {
    use super::TiledSize;

    fn size(v: &str) -> TiledSize {
        TiledSize::Size(v.as_bytes().to_vec())
    }

    fn percentage(v: &str) -> TiledSize {
        TiledSize::Percentage(v.as_bytes().to_vec())
    }

    #[test]
    fn a_trailing_percent_is_cut_before_the_expansion() {
        assert_eq!(size("#{x}%").template(), b"#{x}");
        assert_eq!(size("#{l:%}").template(), b"#{l:%}");
        assert_eq!(size("%").template(), b"");
        assert_eq!(size("").template(), b"");
        assert_eq!(percentage("50%").template(), b"50%");
    }

    #[test]
    fn sizes_in_cells_and_percentages() {
        assert_eq!(size("12").resolve(b"12", 80), Ok(12));
        assert_eq!(size("25%").resolve(b"25", 80), Ok(20));
        assert_eq!(size("150%").resolve(b"150", 80), Ok(120));
        assert_eq!(percentage("30").resolve(b"30", 24), Ok(7));
        assert_eq!(size("1000%").resolve(b"1000", 10_000), Ok(100_000));
    }

    #[test]
    fn invalid_sizes_give_strtonums_errors() {
        assert_eq!(size("x").resolve(b"x", 80), Err("invalid".into()));
        assert_eq!(size("").resolve(b"", 80), Err("invalid".into()));
        assert_eq!(size("-5").resolve(b"-5", 80), Err("too small".into()));
        assert_eq!(size("3000000000").resolve(b"3000000000", 80), Err("too large".into()));
        assert_eq!(size("1001%").resolve(b"1001", 80), Err("too large".into()));
        assert_eq!(size("%").resolve(b"", 80), Err("invalid".into()));
        assert_eq!(size("10#{l:%}").resolve(b"10%", 80), Err("invalid".into()));
        assert_eq!(percentage("101").resolve(b"101", 80), Err("too large".into()));
        assert_eq!(percentage("").resolve(b"", 80), Err("invalid".into()));
        assert_eq!(size("\u{ff}").resolve(b"\xff", 80), Err("invalid".into()));
    }
}
