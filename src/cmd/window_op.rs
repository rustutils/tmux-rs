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
//! What the window commands change, as values (run 48, F8 part 6). A
//! command decides and records a [`WindowOp`] with `CmdCtx::window_op`.
//! `src/window/ops.rs` carries it out once the command returns, in the
//! order C does the steps, and returns C's error when a step fails
//! after others were done.

#![forbid(unsafe_code)]

use crate::cmd::pane_op::SpawnRequest;
use crate::links::{LastTarget, Links, WinlinkId};
use crate::server::client::ClientId;
use crate::session::SessionId;
use crate::window::WindowId;

/// Where next-window, previous-window and last-window (and select-window
/// -n, -p and -l) move a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The window after the current one, the first after the last.
    /// With `alert` the next one with an alert.
    Next { alert: bool },
    /// The window before the current one, the last before the first.
    Previous { alert: bool },
    /// The window that was current before.
    Last,
}

impl Step {
    /// The winlink `session` moves to (session.c's `session_next`,
    /// `session_previous` and `session_last`), or None when there is none
    /// or it is the current one already, which C counts as failing.
    pub fn target(self, links: &Links, session: SessionId) -> Option<WinlinkId> {
        let target = match self {
            Step::Next { alert } => links.next_target(session, alert),
            Step::Previous { alert } => links.previous_target(session, alert),
            Step::Last => match links.last_target(session) {
                LastTarget::Window(id) => Some(id),
                LastTarget::None | LastTarget::Current => None,
            },
        };
        let current = links.current(session).map(|wl| wl.id);
        target.filter(|&id| Some(id) != current)
    }

    /// C's error when there is no [`Step::target`].
    pub fn error(self) -> &'static str {
        match self {
            Step::Next { .. } => "no next window",
            Step::Previous { .. } => "no previous window",
            Step::Last => "no last window",
        }
    }
}

/// What move-window and link-window do, in C's order: make room for
/// -a or -b, link the source's window at `index` (-1 for the next free
/// one), take the source winlink away for a move, renumber the source
/// session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkWindow {
    pub source_session: SessionId,
    pub source: WinlinkId,
    pub target_session: SessionId,
    /// The winlink at the target index, if there is one.
    pub target: Option<WinlinkId>,
    pub index: i32,
    /// -a or -b: the window goes after (or with `before` before) the
    /// target, or the target session's current window, moving others up.
    pub after: bool,
    pub before: bool,
    /// -k: a window at the index is replaced.
    pub kill: bool,
    /// -d: the session does not select the new winlink.
    pub detached: bool,
    /// move-window: the source winlink goes.
    pub unlink_source: bool,
    /// Without -s: the source session is renumbered when
    /// renumber-windows is on.
    pub renumber_source: bool,
}

/// Which way resize-window moves an edge (-L, -R, -U, -D), and by how
/// much.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left(u32),
    Right(u32),
    Up(u32),
    Down(u32),
}

/// What resize-window sizes a window to after the edge: the size of the
/// largest (-A) or smallest (-a) client that shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    Largest,
    Smallest,
}

/// resize-window: the window's size now, or `width` and `height` where
/// given, an edge moved, then fitted to clients. The result is the
/// window's manual size, and window-size becomes manual.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResizeWindow {
    pub session: SessionId,
    pub window: WindowId,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub edge: Option<Edge>,
    pub fit: Option<Fit>,
}

impl ResizeWindow {
    /// The size before the fit, for a window of `sx` by `sy`: `width`
    /// and `height` where given, then the edge moved. An edge does not
    /// move past the window's start, and moves out as C's unsigned sum.
    pub fn size(&self, sx: u32, sy: u32) -> (u32, u32) {
        let (mut sx, mut sy) = (self.width.unwrap_or(sx), self.height.unwrap_or(sy));
        match self.edge {
            Some(Edge::Left(adjust)) if sx >= adjust => sx -= adjust,
            Some(Edge::Right(adjust)) => sx = sx.wrapping_add(adjust),
            Some(Edge::Up(adjust)) if sy >= adjust => sy -= adjust,
            Some(Edge::Down(adjust)) => sy = sy.wrapping_add(adjust),
            _ => (),
        }
        (sx, sy)
    }
}

/// What select-layout sets a window's layout to, in C's order of
/// preference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutChoice {
    /// The next or previous preset layout (next-layout, previous-layout,
    /// -n, -p).
    Next,
    Previous,
    /// Spread out the cells around the target pane (-E).
    Spread,
    /// A preset by name, or a layout string. With `undo` (-o) the
    /// layout before the last select-layout instead, as a layout string
    /// only. Without a name and without -o, the last preset used.
    Named { name: Option<Vec<u8>>, undo: bool },
}

/// new-window, in C's order: with `select_existing` (-S) select the
/// window at the target index, or else the one window named `name`,
/// instead of making one. Otherwise make room for -a or -b, spawn the
/// window, select it unless `detached`, print it for -P and run
/// after-new-window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewWindow {
    pub session: SessionId,
    /// The target winlink and the index the target names (-1 for none).
    pub target: Option<WinlinkId>,
    pub index: i32,
    /// The command's client and target client.
    pub client: Option<ClientId>,
    pub target_client: Option<ClientId>,
    /// -n expanded, checked and cleaned.
    pub name: Option<Vec<u8>>,
    pub select_existing: bool,
    pub after: bool,
    pub before: bool,
    pub spawn: SpawnRequest,
    /// -E, or an empty command: no program is started.
    pub empty: bool,
    pub detached: bool,
    /// -k: a window at the index is replaced.
    pub kill: bool,
    /// -P with the -F format if given.
    pub print: Option<Option<Vec<u8>>>,
}

/// A change to windows that a window command makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowOp {
    /// Give a window a name and turn automatic-rename off for it
    /// (rename-window).
    Rename { window: WindowId, name: Vec<u8> },
    /// Swap the windows of two winlinks (swap-window). Fails when the
    /// sessions are different but in one group, does nothing when the
    /// winlinks show one window. With `detached` each session selects
    /// its winlink, so the windows change places but not the sessions'
    /// current indexes.
    Swap {
        source_session: SessionId,
        source: WinlinkId,
        target_session: SessionId,
        target: WinlinkId,
        detached: bool,
    },
    /// Start `spawn` in a window again (respawn-window), or with `empty`
    /// nothing (-E): its other panes go, and with `kill` what runs in the
    /// first pane is killed first, otherwise it fails when something runs
    /// there. The session and client are the target's, as `spawn_window`
    /// wants.
    Respawn {
        session: Option<SessionId>,
        winlink: WinlinkId,
        client: Option<ClientId>,
        spawn: SpawnRequest,
        kill: bool,
        empty: bool,
    },
    /// Move the session to another window as `step` says (fails with "no
    /// next window", "no previous window" or "no last window"), then
    /// run after-select-window.
    Step { session: SessionId, step: Step },
    /// Make the winlink the session's current window (select-window),
    /// or with `toggle` (-T) when it is already current, the last
    /// window. Then run after-select-window.
    Select {
        session: SessionId,
        winlink: WinlinkId,
        toggle: bool,
    },
    /// Kill a window (kill-window): close it in every session, then
    /// renumber the sessions that renumber-windows says.
    Kill(WindowId),
    /// Kill every window of the session but `keep` (kill-window -a)
    /// that `filter` is true for (-f, expanded for each winlink after
    /// the kills before it), and `keep` too when the session has it more
    /// than once and the filter is true for one of its winlinks. Nothing
    /// happens when the session has one window.
    KillOthers {
        session: SessionId,
        keep: WindowId,
        filter: Option<Vec<u8>>,
    },
    /// Take the winlink out of its session (unlink-window). Unless
    /// `force` (-k), this fails when no other session has the window.
    Unlink {
        session: SessionId,
        winlink: WinlinkId,
        force: bool,
    },
    /// move-window and link-window.
    Link(LinkWindow),
    /// Number a session's windows from base-index without gaps
    /// (move-window -r).
    Renumber(SessionId),
    /// resize-window.
    Resize(ResizeWindow),
    /// select-layout, next-layout and previous-layout: unzoom, keep the
    /// layout for -o, set the layout as `choice` says, and tell hooks
    /// and control clients the layout changed. Fails as C does for a
    /// layout string that does not fit, and the kept layout stays.
    Layout {
        window: WindowId,
        pane: Option<crate::window::PaneId>,
        /// The target client, whose flags say which format the layout
        /// kept for -o is in.
        client: Option<crate::server::client::ClientId>,
        choice: LayoutChoice,
    },
    /// new-window.
    New(NewWindow),
}

/// Helpers for the commands' unit tests.
#[cfg(test)]
pub mod testing {
    use super::WindowOp;
    use crate::cmd::context::{CmdCtx, CmdEffect};

    /// The window changes `ctx` recorded. Panics on any other effect.
    pub fn window_ops(ctx: &mut CmdCtx<'_>) -> Vec<WindowOp> {
        ctx.take_effects()
            .into_iter()
            .map(|e| match e {
                CmdEffect::Window(op) => op,
                _ => panic!("a window command recorded another effect"),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionId;
    use crate::window::WindowId;
    #[test]
    fn resize_window_sizes_then_moves_an_edge() {
        let op = |width, height, edge| ResizeWindow {
            session: SessionId(0),
            window: WindowId(0),
            width,
            height,
            edge,
            fit: None,
        };
        assert_eq!(op(None, None, None).size(80, 24), (80, 24));
        assert_eq!(op(Some(100), None, None).size(80, 24), (100, 24));
        assert_eq!(op(Some(100), Some(30), Some(Edge::Left(10))).size(80, 24), (90, 30));
        assert_eq!(op(None, None, Some(Edge::Right(5))).size(80, 24), (85, 24));
        assert_eq!(op(None, None, Some(Edge::Down(6))).size(80, 24), (80, 30));
        // Not past the start.
        assert_eq!(op(None, None, Some(Edge::Up(30))).size(80, 24), (80, 24));
        assert_eq!(op(None, None, Some(Edge::Up(24))).size(80, 24), (80, 0));
    }

    #[test]
    fn steps_move_round_and_skip_the_current_window() {
        let s = SessionId(1);
        let mut links = Links::new();
        let a = links.add(s, 0, WindowId(10)).unwrap().id;
        assert_eq!(Step::Next { alert: false }.target(&links, s), None, "no current window");
        links.set_current(s, a);
        // One window: next and previous wrap round to it, which fails.
        assert_eq!(Step::Next { alert: false }.target(&links, s), None);
        assert_eq!(Step::Previous { alert: false }.target(&links, s), None);
        assert_eq!(Step::Last.target(&links, s), None);

        let b = links.add(s, 1, WindowId(11)).unwrap().id;
        let c = links.add(s, 2, WindowId(12)).unwrap().id;
        assert_eq!(Step::Next { alert: false }.target(&links, s), Some(b));
        assert_eq!(Step::Previous { alert: false }.target(&links, s), Some(c));
        assert_eq!(Step::Last.target(&links, s), None, "no window was current before");

        // With alert only windows with an alert count.
        assert_eq!(Step::Next { alert: true }.target(&links, s), None);
        links.add_flags(c, crate::links::WinlinkFlags::WINLINK_BELL);
        assert_eq!(Step::Next { alert: true }.target(&links, s), Some(c));
        assert_eq!(Step::Previous { alert: true }.target(&links, s), Some(c));

        links.set_current(s, b);
        assert_eq!(Step::Last.target(&links, s), Some(a));
        assert_eq!(Step::Last.error(), "no last window");
    }
}
