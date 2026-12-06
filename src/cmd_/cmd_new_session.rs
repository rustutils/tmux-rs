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
//! new-session and has-session, converted to run in a [`CmdCtx`]. The
//! session is made by `src/session_ops.rs`.

#![forbid(unsafe_code)]

use crate::clean_name::clean_name;
use crate::cmd_::cmd_attach_session::{AttachRequest, attach};
use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult, FormatEntities, FormatScope};
use crate::cmd_::pane_op::SpawnRequest;
use crate::cmd_::session_op::{NewSession, Others, SessionOp};
use crate::{CmdExec, args_parse, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag};

pub static CMD_NEW_SESSION_ENTRY: cmd_entry = cmd_entry {
    name: "new-session",
    alias: Some("new"),

    args: args_parse::new("Ac:dDe:EF:f:n:Ps:t:x:Xy:", 0, -1, None),
    usage: "[-AdDEPX] [-c start-directory] [-e environment] [-F format] [-f flags] [-n window-name] [-s session-name] [-t target-session] [-x width] [-y height] [shell-command [argument ...]]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_SESSION, cmd_find_flags::CMD_FIND_CANFAIL),

    flags: cmd_flag::CMD_STARTSERVER,
    exec: CmdExec::Ctx(cmd_new_session_exec),
    source: cmd_entry_flag::zeroed(),
};

pub static CMD_HAS_SESSION_ENTRY: cmd_entry = cmd_entry {
    name: "has-session",
    alias: Some("has"),

    args: args_parse::new("t:", 0, 0, None),
    usage: "[-t target-session]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_SESSION, cmd_find_flags::empty()),

    flags: cmd_flag::empty(),
    exec: CmdExec::Ctx(cmd_has_session_exec),

    source: cmd_entry_flag::zeroed(),
};

/// new-session's errors, with C's messages.
#[derive(Debug, thiserror::Error)]
enum NewSessionError {
    #[error("command or window name given with target")]
    WithTarget,
    #[error("invalid window name: {}", String::from_utf8_lossy(.0))]
    InvalidWindowName(Vec<u8>),
    #[error("invalid session name: {}", String::from_utf8_lossy(.0))]
    InvalidSessionName(Vec<u8>),
    #[error("duplicate session: {0}")]
    Duplicate(String),
}

/// has-session: the queue looked the target session up before the
/// command runs and failed it with "can't find session" when there is
/// none, so there is nothing left to do.
fn cmd_has_session_exec(_ctx: &mut CmdCtx<'_>) -> CmdResult {
    Ok(CmdFlow::Done)
}

/// new-session: checks the window and session names (expanded for the
/// client), attaches to the session of that name or the target with -A
/// if there is one (with -c as its directory), and otherwise records the new session. A target
/// (-t) makes it part of the target's group, or of a group of that
/// name.
fn cmd_new_session_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    if args.has('t') && (args.count() != 0 || args.has('n')) {
        return Err(NewSessionError::WithTarget.into());
    }
    let client = ctx.client();

    // The names are expanded for the client alone, checked and cleaned
    // here, as in 3.8. The expansion may hold bytes that are not UTF-8,
    // which the check refuses.
    let scope = FormatScope::Entities(FormatEntities {
        client: client.map(|c| c.id),
        session: None,
        winlink: None,
        pane: None,
    });
    let window_name = match args.get('n') {
        None => None,
        Some(template) => {
            let expanded = ctx.host().expand(&scope, &[], None, template).unwrap_or_default();
            let Some(cleaned) = clean_name(&expanded, false) else {
                return Err(NewSessionError::InvalidWindowName(expanded).into());
            };
            Some(cleaned)
        }
    };
    let session_name = match args.get('s') {
        None => None,
        Some(template) => {
            let expanded = ctx.host().expand(&scope, &[], None, template).unwrap_or_default();
            let Some(cleaned) = clean_name(&expanded, false) else {
                return Err(NewSessionError::InvalidSessionName(expanded).into());
            };
            Some(cleaned)
        }
    };

    if args.has('A') {
        let existing = match &session_name {
            Some(name) => ctx.host().session_by_name(name.as_bytes()),
            None => ctx.target_session().map(|s| s.id),
        };
        if let Some(name) = existing.and_then(|id| ctx.host().session_name(id)) {
            let detach = if args.has('X') {
                Others::Kill
            } else if args.has('D') {
                Others::Detach
            } else {
                Others::Stay
            };
            return attach(
                ctx,
                &AttachRequest {
                    target: Some(&name),
                    detach,
                    read_only: false,
                    // The attach sets the session's directory (3.8).
                    cwd: args.get('c').map(<[u8]>::to_vec),
                    update_environ: !args.has('E'),
                    flags: args.get('f').map(<[u8]>::to_vec),
                },
            );
        }
    }
    if let Some(name) = &session_name
        && ctx.host().session_by_name(name.as_bytes()).is_some()
    {
        return Err(NewSessionError::Duplicate(name.clone()).into());
    }

    ctx.session_op(SessionOp::New(NewSession {
        client: client.map(|c| c.id),
        group: args.get('t').map(<[u8]>::to_vec),
        group_with: ctx.target_session().map(|s| s.id),
        session_name,
        window_name,
        detached: args.has('d'),
        width: args.get('x').map(<[u8]>::to_vec),
        height: args.get('y').map(<[u8]>::to_vec),
        update_environ: !args.has('E'),
        flags: args.get('f').map(<[u8]>::to_vec),
        print: args.has('P').then(|| args.get('F').map(<[u8]>::to_vec)),
        spawn: SpawnRequest::from_args(args),
    }));
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::cmd_::context::testing::{TestHost, args, ctx, ctx_with, parts};
    use crate::cmd_::context::{ClientInfo, FoundTarget, SessionInfo};
    use crate::cmd_::session_op::Attach;
    use crate::cmd_::session_op::testing::session_ops;
    use crate::{ClientId, SessionId};

    #[test]
    fn has_session_succeeds_and_changes_nothing() {
        let a = args(&[], &[]);
        let mut c = ctx(&a, parts());
        assert!(matches!(cmd_has_session_exec(&mut c), Ok(CmdFlow::Done)));
        assert!(c.take_effects().is_empty());
    }

    /// Runs new-session with `flags` and `values` from client 1, with
    /// session $2 called "main" and `target` found by -t.
    fn run(
        flags: &[(char, Option<&str>)],
        values: &[&str],
        target: Option<SessionId>,
    ) -> Result<Vec<SessionOp>, String> {
        let a = args(flags, values);
        let mut p = parts();
        p.client = Some(ClientInfo {
            id: ClientId(1),
            attached: false,
            control: false,
            read_only: false,
        });
        p.target_session = target.map(|id| SessionInfo {
            id,
            environ: Rc::default(),
        });
        let host = TestHost {
            plain: true,
            sessions: vec![SessionId(2)],
            session_names: vec![(SessionId(2), b"main".to_vec())],
            found: Some(FoundTarget {
                session: Some(SessionId(2)),
                ..FoundTarget::default()
            }),
            ..TestHost::default()
        };
        let mut c = ctx_with(&a, p, host);
        cmd_new_session_exec(&mut c).map_err(|e| e.to_string())?;
        Ok(session_ops(&mut c))
    }

    fn new_session() -> NewSession {
        NewSession {
            client: Some(ClientId(1)),
            group: None,
            group_with: None,
            session_name: None,
            window_name: None,
            detached: false,
            width: None,
            height: None,
            update_environ: true,
            flags: None,
            print: None,
            spawn: SpawnRequest {
                argv: vec![],
                environ: vec![],
                cwd: None,
            },
        }
    }

    #[test]
    fn records_a_new_session() {
        let mut want = new_session();
        want.session_name = Some("x".to_string());
        want.window_name = Some("w".to_string());
        want.detached = true;
        want.width = Some(b"100".to_vec());
        want.print = Some(Some(b"#{session_id}".to_vec()));
        want.spawn.argv = vec![b"sleep".to_vec(), b"1".to_vec()];
        want.spawn.environ = vec![b"A=1".to_vec()];
        want.spawn.cwd = Some(b"/tmp".to_vec());
        assert_eq!(
            run(
                &[
                    ('s', Some("x")),
                    ('n', Some("w")),
                    ('d', None),
                    ('x', Some("100")),
                    ('P', None),
                    ('F', Some("#{session_id}")),
                    ('e', Some("A=1")),
                    ('c', Some("/tmp")),
                ],
                &["sleep", "1"],
                None
            ),
            Ok(vec![SessionOp::New(want)])
        );
    }

    #[test]
    fn a_target_is_the_group() {
        let mut want = new_session();
        want.group = Some(b"main".to_vec());
        want.group_with = Some(SessionId(2));
        assert_eq!(
            run(&[('t', Some("main"))], &[], Some(SessionId(2))),
            Ok(vec![SessionOp::New(want)])
        );
        assert_eq!(
            run(&[('t', Some("main")), ('n', Some("w"))], &[], Some(SessionId(2))),
            Err("command or window name given with target".to_string())
        );
        assert_eq!(
            run(&[('t', Some("main"))], &["sleep"], Some(SessionId(2))),
            Err("command or window name given with target".to_string())
        );
    }

    #[test]
    fn checks_the_window_name_before_the_session_name() {
        assert_eq!(
            run(&[('s', Some("a\u{1}")), ('n', Some("b\u{1}"))], &[], None),
            Err("invalid window name: b\u{1}".to_string())
        );
        assert_eq!(
            run(&[('s', Some("a\u{1}"))], &[], None),
            Err("invalid session name: a\u{1}".to_string())
        );
    }

    #[test]
    fn refuses_a_duplicate() {
        assert_eq!(
            run(&[('s', Some("main"))], &[], None),
            Err("duplicate session: main".to_string())
        );
    }

    #[test]
    fn attaches_with_a_to_a_session_that_exists() {
        let want = Attach {
            client: ClientId(1),
            read_only: false,
            session: SessionId(2),
            winlink: None,
            pane: None,
            cwd: None,
            flags: None,
            make_read_only: false,
            detach: Others::Kill,
            update_environ: true,
        };
        assert_eq!(
            run(&[('A', None), ('s', Some("main")), ('D', None), ('X', None)], &[], None),
            Ok(vec![SessionOp::Attach(want.clone())])
        );
        let mut with_cwd = want;
        with_cwd.detach = Others::Stay;
        with_cwd.cwd = Some(b"/tmp".to_vec());
        assert_eq!(
            run(&[('A', None), ('s', Some("main")), ('c', Some("/tmp"))], &[], None),
            Ok(vec![SessionOp::Attach(with_cwd)])
        );
        let mut want = new_session();
        want.session_name = Some("other".to_string());
        assert_eq!(
            run(&[('A', None), ('s', Some("other"))], &[], None),
            Ok(vec![SessionOp::New(want)])
        );
    }
}
