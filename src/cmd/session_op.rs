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
//! What the session commands change, as values (run 49, F8 part 7). A
//! command decides and records a [`SessionOp`] with
//! `CmdCtx::session_op`. `src/session/ops.rs` carries it out once the
//! command returns, in the order C does the steps, and returns C's
//! error when a step fails after others were done.

#![forbid(unsafe_code)]

use tmux_compat::strtonum_;

use crate::clean_name::clean_name;
use crate::cmd::pane_op::SpawnRequest;
use crate::links::{Links, WinlinkId};
use crate::server::client::ClientId;
use crate::session::SessionId;
use crate::sort::{SortCriteria, SortError};
use crate::text_bytes::ByteText;
use crate::window::PaneId;
use crate::window::size::parse_size;

/// Which session switch-client moves its client to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchTo {
    /// The target, and its window and pane when it names them.
    Target,
    /// The session after or before the client's in the sort order.
    Next,
    Previous,
    /// The session the client was attached to before.
    Last,
}

/// new-session without a session to attach to, in C's order: the
/// group, whether the client attaches (not with -d, never without a
/// client), the directory, the client's terminal (nesting, its
/// settings, opening it), the size, the session, its first window, the
/// group joined, session-created, the client attached, -P printed and
/// after-new-session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewSession {
    pub client: Option<ClientId>,
    /// -t as given: the group of the target session, or of that name.
    pub group: Option<Vec<u8>>,
    /// The session -t found, if any.
    pub group_with: Option<SessionId>,
    /// -s and -n, expanded, checked and cleaned.
    pub session_name: Option<String>,
    pub window_name: Option<String>,
    pub detached: bool,
    /// -x and -y as given: a number, or "-" for the client's size.
    pub width: Option<Vec<u8>>,
    pub height: Option<Vec<u8>>,
    /// Without -E.
    pub update_environ: bool,
    /// -f.
    pub flags: Option<Vec<u8>>,
    /// -P with the -F format if given.
    pub print: Option<Option<Vec<u8>>>,
    /// The command, -e and -c. -e goes into the session's environment.
    pub spawn: SpawnRequest,
}

/// The size of a new session, and the default-size the session keeps
/// when -x or -y was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewSize {
    pub sx: u32,
    pub sy: u32,
    pub default_size: Option<(u32, u32)>,
}

impl NewSession {
    /// The size of the new session, as 3.8 works it out after opening
    /// the client's terminal. `client` is the size of the client's
    /// terminal, if there is a client, `attaches` whether it attaches
    /// and is not a control client, `status` whether the global status
    /// option is on and `default_size` the global default-size.
    ///
    /// An attaching client gives its size, less a line for the status
    /// line. Otherwise default-size does, with -x and -y in place of its
    /// parts, or -x and -y alone (80 and 24 when not given) when it does
    /// not read. "-" in -x or -y is the client's size. Fails with C's
    /// error for a -x or -y that is not 1 to 65535.
    pub fn size(
        &self,
        client: Option<(u32, u32)>,
        attaches: bool,
        status: bool,
        default_size: &[u8],
    ) -> Result<NewSize, String> {
        let given = |value: &Option<Vec<u8>>, what: &str, from_client: Option<u32>, default: u32| match value {
            None => Ok(default),
            Some(v) if v == b"-" => Ok(from_client.unwrap_or(default)),
            Some(v) => std::str::from_utf8(v)
                .map_err(|_| c"invalid")
                .and_then(|v| strtonum_(v, 1, u32::from(u16::MAX)))
                .map_err(|errstr| format!("{what} {}", errstr.to_string_lossy())),
        };
        let dsx = given(&self.width, "width", client.map(|c| c.0), 80)?;
        let dsy = given(&self.height, "height", client.map(|c| c.1), 24)?;

        let (mut sx, mut sy) = match client {
            Some((cx, cy)) if attaches => (cx, if cy > 0 && status { cy - 1 } else { cy }),
            _ => match parse_size(default_size) {
                Some((x, y)) => (
                    if self.width.is_some() { dsx } else { x },
                    if self.height.is_some() { dsy } else { y },
                ),
                None => (dsx, dsy),
            },
        };
        sx = sx.max(1);
        sy = sy.max(1);

        let default_size = (self.width.is_some() || self.height.is_some()).then(|| {
            (
                if self.width.is_some() { dsx } else { sx },
                if self.height.is_some() { dsy } else { sy },
            )
        });
        Ok(NewSize { sx, sy, default_size })
    }
}

/// The session group new-session -t puts the new session in, decided
/// before the session exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JoinGroup {
    /// A group that exists: the target session's, or the one with the
    /// name given.
    Existing(String),
    /// A new group named after the target session, which joins it
    /// first.
    WithTarget(String),
    /// A new group with the name as given.
    New(String),
}

impl JoinGroup {
    /// Decides the group for -t `group`, where `with` is the session -t
    /// found and its name, and the prefix of the new session's name: the
    /// group's name, or for a new group of the name given that name
    /// cleaned. A name that is not UTF-8 finds no group and fails with
    /// C's error.
    pub fn decide(group: &[u8], with: Option<(SessionId, &str)>, links: &Links) -> Result<(Self, String), ByteText> {
        if let Some((id, name)) = with {
            return Ok(match links.group_of(id) {
                Some(existing) => (Self::Existing(existing.to_string()), existing.to_string()),
                None => (Self::WithTarget(name.to_string()), name.to_string()),
            });
        }
        let raw = std::str::from_utf8(group).ok();
        if let Some(name) = raw.filter(|name| links.group_exists(name)) {
            return Ok((Self::Existing(name.to_string()), name.to_string()));
        }
        match (raw, clean_name(group, false)) {
            (Some(raw), Some(prefix)) => Ok((Self::New(raw.to_string()), prefix)),
            _ => Err(ByteText::format(format_args!(
                "invalid session group name: {}",
                ByteText::from(group)
            ))),
        }
    }

    /// The group's name.
    pub fn name(&self) -> &str {
        match self {
            Self::Existing(name) | Self::WithTarget(name) | Self::New(name) => name,
        }
    }
}

/// Whether a read-only client may attach or switch to `winlink` and
/// `pane` (upstream after 3.8, ENG-388): only to the session's
/// `current` window, and when a pane is named only to the active pane of
/// its window (`pane_is_active`).
pub fn read_only_may_go(current: Option<WinlinkId>, winlink: Option<WinlinkId>, pane_is_active: Option<bool>) -> bool {
    winlink == current && pane_is_active != Some(false)
}

/// Whether a client may change its read-only state (attach-session -r
/// asked again, switch-client -r): a client that is not read-only
/// always may, a read-only one only when the client that asks runs as
/// the server's user (3.8).
pub fn may_change_read_only(read_only: bool, asker_uid: u32, server_uid: u32) -> bool {
    !read_only || asker_uid == server_uid
}

/// What attaching does to the other clients of the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Others {
    /// They stay.
    Stay,
    /// -d: they are detached.
    Detach,
    /// -x: they are detached and send SIGHUP to their parent.
    Kill,
}

/// attach-session and new-session -A, in C's order: a read-only client
/// may name only the current window and its active pane, the target
/// window and pane become current, -c sets the session's directory
/// (expanded for the target), -f the client's flags, -r makes it
/// read-only, the others are detached, the session's environment is
/// updated unless -E, and the client is attached: moved there when it
/// has a session, its terminal opened and the client told it is ready
/// when not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attach {
    pub client: ClientId,
    /// Whether the client is read-only.
    pub read_only: bool,
    /// The target that -t found.
    pub session: SessionId,
    pub winlink: Option<WinlinkId>,
    pub pane: Option<PaneId>,
    pub cwd: Option<Vec<u8>>,
    pub flags: Option<Vec<u8>>,
    /// -r: the client becomes read-only, if a read-only client asks it
    /// runs as the server's user.
    pub make_read_only: bool,
    pub detach: Others,
    pub update_environ: bool,
}

/// switch-client, in C's order: a read-only client may name only the
/// current window and its active pane, -r turns read-only on or off,
/// -T sets the key table and stops there, then the client moves as `to`
/// says, the session's environment is updated from the client unless
/// -E, and the key table is reset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchClient {
    /// The client that moves (-c, or the command's client).
    pub client: ClientId,
    /// The client that sent the command, if any.
    pub from: Option<ClientId>,
    /// Whether the client that sent the command is read-only.
    pub read_only: bool,
    /// The target that -t found.
    pub session: SessionId,
    pub winlink: Option<WinlinkId>,
    pub pane: Option<PaneId>,
    /// -r: a read-only client becomes writable, a writable one
    /// read-only.
    pub toggle_read_only: bool,
    /// -T: the key table to use, which must exist.
    pub table: Option<Vec<u8>>,
    /// -O and -r for -n and -p. A bad -O fails only once the steps
    /// before it are done, as in C.
    pub order: Result<SortCriteria, SortError>,
    pub to: SwitchTo,
    /// -Z: keep the window zoomed when the active pane changes.
    pub zoom: bool,
    /// Without -E.
    pub update_environ: bool,
}

/// A change to sessions, or to the clients attached to them, that a
/// session command makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionOp {
    /// Give a session a new name, checked and cleaned (rename-session).
    /// Nothing happens when it has the name already, and it fails when
    /// another session has it.
    Rename { session: SessionId, name: String },
    /// Kill a session (kill-session): detach its clients, destroy it.
    Kill(SessionId),
    /// Kill every session but `keep` (kill-session -a), in name order,
    /// that `filter` is true for (-f, expanded for each session after the
    /// kills before it).
    KillOthers { keep: SessionId, filter: Option<Vec<u8>> },
    /// Kill every session of the session's group in the group's order,
    /// or the session alone when it has none (kill-session -g).
    KillGroup(SessionId),
    /// Clear the alerts of the session's windows and winlinks
    /// (kill-session -C).
    ClearAlerts(SessionId),
    /// switch-client.
    Switch(SwitchClient),
    /// attach-session and new-session -A.
    Attach(Attach),
    /// new-session.
    New(NewSession),
}

/// Helpers for the commands' unit tests.
#[cfg(test)]
pub mod testing {
    use super::SessionOp;
    use crate::cmd::context::{CmdCtx, CmdEffect};

    /// The session changes `ctx` recorded. Panics on any other effect.
    pub fn session_ops(ctx: &mut CmdCtx<'_>) -> Vec<SessionOp> {
        ctx.take_effects()
            .into_iter()
            .map(|e| match e {
                CmdEffect::Session(op) => op,
                _ => panic!("a session command recorded another effect"),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_session(width: Option<&str>, height: Option<&str>) -> NewSession {
        NewSession {
            client: None,
            group: None,
            group_with: None,
            session_name: None,
            window_name: None,
            detached: false,
            width: width.map(|w| w.as_bytes().to_vec()),
            height: height.map(|h| h.as_bytes().to_vec()),
            update_environ: true,
            flags: None,
            print: None,
            spawn: SpawnRequest::default(),
        }
    }

    fn size(sx: u32, sy: u32, default_size: Option<(u32, u32)>) -> Result<NewSize, String> {
        Ok(NewSize { sx, sy, default_size })
    }

    #[test]
    fn an_attaching_client_gives_its_size_less_the_status_line() {
        let op = new_session(None, None);
        assert_eq!(op.size(Some((100, 40)), true, true, b"80x24"), size(100, 39, None));
        assert_eq!(op.size(Some((100, 40)), true, false, b"80x24"), size(100, 40, None));
        // A client with no size yet makes a session of one cell.
        assert_eq!(op.size(Some((0, 0)), true, true, b"80x24"), size(1, 1, None));
        // -x and -y do not change the size but are kept as default-size,
        // with the client's size for the one not given.
        let op = new_session(Some("50"), None);
        assert_eq!(op.size(Some((100, 40)), true, true, b"80x24"), size(100, 39, Some((50, 39))));
    }

    #[test]
    fn a_detached_session_takes_default_size_and_the_flags() {
        let op = new_session(None, None);
        assert_eq!(op.size(None, false, true, b"120x30"), size(120, 30, None));
        assert_eq!(op.size(None, false, true, b"bad"), size(80, 24, None));
        let op = new_session(Some("50"), None);
        assert_eq!(op.size(None, false, true, b"120x30"), size(50, 30, Some((50, 30))));
        assert_eq!(op.size(None, false, true, b"bad"), size(50, 24, Some((50, 24))));
        // "-" is the client's size, or the default without a client.
        let op = new_session(Some("-"), Some("-"));
        assert_eq!(op.size(Some((90, 33)), false, true, b"120x30"), size(90, 33, Some((90, 33))));
        assert_eq!(op.size(None, false, true, b"120x30"), size(80, 24, Some((80, 24))));
        // default-size of zero is one cell.
        let op = new_session(None, None);
        assert_eq!(op.size(None, false, true, b"0x0"), size(1, 1, None));
    }

    #[test]
    fn a_bad_width_or_height_fails_as_c() {
        let err = |w: Option<&str>, h: Option<&str>| new_session(w, h).size(None, false, true, b"80x24").unwrap_err();
        assert_eq!(err(Some("0"), None), "width too small");
        assert_eq!(err(Some("65536"), None), "width too large");
        assert_eq!(err(Some("ten"), None), "width invalid");
        assert_eq!(err(None, Some("0")), "height too small");
        let mut op = new_session(None, None);
        op.width = Some(vec![0xff]);
        assert_eq!(op.size(None, false, true, b"80x24").unwrap_err(), "width invalid");
        // The width fails first.
        assert_eq!(err(Some("0"), Some("0")), "width too small");
    }

    #[test]
    fn join_group_picks_the_group_and_the_prefix() {
        let (a, b) = (SessionId(1), SessionId(2));
        let mut links = Links::new();
        // The target session with no group starts one of its name.
        assert_eq!(
            JoinGroup::decide(b"main", Some((a, "main")), &links),
            Ok((JoinGroup::WithTarget("main".into()), "main".into()))
        );
        links.group_add("g", a);
        assert_eq!(
            JoinGroup::decide(b"main", Some((a, "main")), &links),
            Ok((JoinGroup::Existing("g".into()), "g".into()))
        );
        // Without a target session -t is a group's name.
        assert_eq!(
            JoinGroup::decide(b"g", None, &links),
            Ok((JoinGroup::Existing("g".into()), "g".into()))
        );
        assert!(!links.grouped_together(a, b));
        // A new group keeps the name as given, the prefix is cleaned.
        let (join, prefix) = JoinGroup::decide(br"a\b", None, &links).unwrap();
        assert_eq!(join.name(), r"a\b");
        assert_eq!((join, prefix), (JoinGroup::New(r"a\b".into()), r"a\\b".into()));
        // Control characters are not valid in a name.
        assert_eq!(
            JoinGroup::decide(b"a\tb", None, &links),
            Err(ByteText::from("invalid session group name: a\tb"))
        );
        assert_eq!(
            JoinGroup::decide(&[0xff], None, &links),
            Err(ByteText::from(&b"invalid session group name: \xff"[..]))
        );
    }

    #[test]
    fn read_only_clients_stay_on_the_current_window_and_pane() {
        let (one, two) = (Some(WinlinkId(1)), Some(WinlinkId(2)));
        assert!(read_only_may_go(one, one, None));
        assert!(read_only_may_go(one, one, Some(true)));
        assert!(!read_only_may_go(one, one, Some(false)));
        assert!(!read_only_may_go(one, two, None));
        assert!(!read_only_may_go(one, None, None));
        assert!(may_change_read_only(false, 1000, 0));
        assert!(may_change_read_only(true, 0, 0));
        assert!(!may_change_read_only(true, 1000, 0));
    }
}
