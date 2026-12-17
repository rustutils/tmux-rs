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
//! attach-session, converted to run in a [`CmdCtx`]. The client is
//! attached by `src/session_ops.rs`. new-session -A attaches through
//! [`attach`] too.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult, QuietError};
use crate::cmd::session_op::{Attach, Others, SessionOp};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};
use crate::sort::SortCriteria;

pub static CMD_ATTACH_SESSION_ENTRY: CmdEntry = CmdEntry {
    name: "attach-session",
    alias: Some("attach"),

    args: ArgsParse::new("c:dEf:rt:x", 0, 0, None),
    usage: "[-dErx] [-c working-directory] [-f flags] [-t target-session]",

    flags: CmdFlag::CMD_STARTSERVER.union(CmdFlag::CMD_READONLY),
    exec: cmd_attach_session_exec,
    source: CmdEntryFlag::NONE,
    // -t is looked up by the command: what it names decides its type.
    target: CmdEntryFlag::NONE,
};

/// attach-session's errors, with C's messages.
#[derive(Debug, thiserror::Error)]
enum AttachSessionError {
    #[error("no sessions")]
    NoSessions,
    #[error("client is read-only")]
    ReadOnly,
    #[error("sessions should be nested with care, unset $TMUX to force")]
    Nested,
}

/// What attaching asks for, from attach-session's flags or
/// new-session -A's.
pub struct AttachRequest<'a> {
    /// -t: the session, window or pane to attach to.
    pub target: Option<&'a [u8]>,
    /// -d and -x: what happens to the other clients of the session.
    pub detach: Others,
    /// -r.
    pub read_only: bool,
    /// -c: the session's new working directory, as a format.
    pub cwd: Option<Vec<u8>>,
    /// Without -E.
    pub update_environ: bool,
    /// -f.
    pub flags: Option<Vec<u8>>,
}

/// attach-session: attaches the command's client as its flags say.
fn cmd_attach_session_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let detach = if args.has('x') {
        Others::Kill
    } else if args.has('d') {
        Others::Detach
    } else {
        Others::Stay
    };
    attach(
        ctx,
        &AttachRequest {
            target: args.get('t'),
            detach,
            read_only: args.has('r'),
            cwd: args.get('c').map(<[u8]>::to_vec),
            update_environ: !args.has('E'),
            flags: args.get('f').map(<[u8]>::to_vec),
        },
    )
}

/// Attaches the command's client as `request` says, C's
/// `cmd_attach_session`: fails without sessions, does nothing without a
/// client (a configuration file), and looks the target up as a pane
/// when it names a window or pane, otherwise as a session, preferring
/// one nobody is attached to. A read-only client may not detach others
/// or change the directory.
pub fn attach(ctx: &mut CmdCtx<'_>, request: &AttachRequest<'_>) -> CmdResult {
    if ctx.host().sessions(&SortCriteria::default()).is_empty() {
        return Err(AttachSessionError::NoSessions.into());
    }
    let Some(client) = ctx.client() else {
        return Ok(CmdFlow::Done);
    };

    // A read-only client may not detach or kill others, change the
    // directory, or (later) pick another window or pane (upstream
    // 610bf013, after 3.8).
    if client.read_only && (request.detach != Others::Stay || request.cwd.is_some()) {
        return Err(AttachSessionError::ReadOnly.into());
    }
    if ctx.host().nested(client.id) {
        return Err(AttachSessionError::Nested.into());
    }

    let (kind, flags) = if request.target.is_some_and(|t| t.iter().any(|b| b":.".contains(b))) {
        (CmdFindType::Pane, CmdFindFlags::empty())
    } else {
        (CmdFindType::Session, CmdFindFlags::CMD_FIND_PREFER_UNATTACHED)
    };
    let Some(found) = ctx.host().find_target(request.target, kind, flags) else {
        return Err(QuietError.into());
    };
    let Some(session) = found.session else {
        debug_assert!(false, "a target without a session");
        return Err(QuietError.into());
    };
    ctx.session_op(SessionOp::Attach(Attach {
        client: client.id,
        read_only: client.read_only,
        session,
        winlink: found.winlink,
        pane: found.pane,
        cwd: request.cwd.clone(),
        flags: request.flags.clone(),
        make_read_only: request.read_only,
        detach: request.detach,
        update_environ: request.update_environ,
    }));
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd::context::{ClientInfo, FoundTarget};
    use crate::cmd::session_op::testing::session_ops;
    use crate::links::WinlinkId;
    use crate::server_client::ClientId;
    use crate::session::SessionId;

    /// Runs attach-session with `flags` from `client`, with one session
    /// ($2, unless `no_sessions`) whose winlink 3 the target finds.
    fn run(
        flags: &[(char, Option<&str>)],
        client: Option<ClientInfo>,
        no_sessions: bool,
        nested: bool,
    ) -> Result<Vec<SessionOp>, String> {
        let a = args(flags, &[]);
        let mut p = parts();
        p.client = client;
        let host = TestHost {
            sessions: if no_sessions { vec![] } else { vec![SessionId(2)] },
            found: Some(FoundTarget {
                session: Some(SessionId(2)),
                winlink: Some(WinlinkId(3)),
                pane: None,
                index: 0,
            }),
            nested,
            ..TestHost::default()
        };
        let mut c = ctx_with(&a, p, host);
        cmd_attach_session_exec(&mut c).map_err(|e| e.to_string())?;
        Ok(session_ops(&mut c))
    }

    fn client(read_only: bool) -> Option<ClientInfo> {
        Some(ClientInfo {
            id: ClientId(1),
            attached: false,
            control: false,
            read_only,
        })
    }

    fn attach_op() -> Attach {
        Attach {
            client: ClientId(1),
            read_only: false,
            session: SessionId(2),
            winlink: Some(WinlinkId(3)),
            pane: None,
            cwd: None,
            flags: None,
            make_read_only: false,
            detach: Others::Stay,
            update_environ: true,
        }
    }

    #[test]
    fn attaches_the_client() {
        assert_eq!(run(&[], client(false), false, false), Ok(vec![SessionOp::Attach(attach_op())]));
    }

    #[test]
    fn passes_the_flags_on() {
        let mut want = attach_op();
        want.detach = Others::Kill;
        want.make_read_only = true;
        want.update_environ = false;
        want.cwd = Some(b"/tmp".to_vec());
        want.flags = Some(b"read-only".to_vec());
        assert_eq!(
            run(
                &[
                    ('d', None),
                    ('x', None),
                    ('r', None),
                    ('E', None),
                    ('c', Some("/tmp")),
                    ('f', Some("read-only"))
                ],
                client(false),
                false,
                false
            ),
            Ok(vec![SessionOp::Attach(want)])
        );
    }

    #[test]
    fn fails_without_sessions_before_anything_else() {
        assert_eq!(run(&[], None, true, true), Err("no sessions".to_string()));
    }

    #[test]
    fn does_nothing_without_a_client() {
        assert_eq!(run(&[], None, false, true), Ok(vec![]));
    }

    #[test]
    fn a_read_only_client_may_not_detach_others_or_change_the_directory() {
        assert_eq!(
            run(&[('d', None)], client(true), false, false),
            Err("client is read-only".to_string())
        );
        assert_eq!(
            run(&[('c', Some("/"))], client(true), false, false),
            Err("client is read-only".to_string())
        );
        let mut want = attach_op();
        want.read_only = true;
        assert_eq!(run(&[], client(true), false, false), Ok(vec![SessionOp::Attach(want)]));
    }

    #[test]
    fn refuses_a_nested_client() {
        assert_eq!(
            run(&[], client(false), false, true),
            Err("sessions should be nested with care, unset $TMUX to force".to_string())
        );
    }
}
