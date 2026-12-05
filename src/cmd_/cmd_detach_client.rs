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

//! detach-client and suspend-client, converted to run in a [`CmdCtx`].

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult};
use crate::{ClientId, CmdExec, args_parse, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag};

pub static CMD_DETACH_CLIENT_ENTRY: cmd_entry = cmd_entry {
    name: "detach-client",
    alias: Some("detach"),

    args: args_parse::new("aE:s:t:P", 0, 0, None),
    usage: "[-aP] [-E shell-command] [-s target-session] [-t target-client]",

    source: cmd_entry_flag::new(
        b's',
        cmd_find_type::CMD_FIND_SESSION,
        cmd_find_flags::CMD_FIND_CANFAIL,
    ),

    flags: cmd_flag::CMD_READONLY.union(cmd_flag::CMD_CLIENT_TFLAG),
    exec: CmdExec::Ctx(cmd_detach_client_exec),
    target: cmd_entry_flag::zeroed(),
};

pub static CMD_SUSPEND_CLIENT_ENTRY: cmd_entry = cmd_entry {
    name: "suspend-client",
    alias: Some("suspendc"),

    args: args_parse::new("t:", 0, 0, None),
    usage: "[-t target-client]",

    flags: cmd_flag::CMD_CLIENT_TFLAG,
    exec: CmdExec::Ctx(cmd_suspend_client_exec),
    source: cmd_entry_flag::zeroed(),
    target: cmd_entry_flag::zeroed(),
};

/// What detach-client refuses.
#[derive(Debug, thiserror::Error)]
pub enum DetachError {
    /// A read-only client asked for -a, -s or another client.
    #[error("client is read-only")]
    ReadOnly,
}

/// detach-client: detaches the target client (-t), every client of a
/// session (-s), or every attached client but the target (-a). With -P
/// the clients kill their parent process, with -E they run a shell
/// command in their place. A detach that may include the command's own
/// client stops the rest of its queue, as C does.
fn cmd_detach_client_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    // CMD_CLIENT_TFLAG without CANFAIL: the queue found it or failed.
    let Some(tc) = ctx.target_client() else {
        debug_assert!(false, "detach-client without a target client");
        return Ok(CmdFlow::Done);
    };

    // A read-only client may detach only itself (3.8). 3.8 reads the
    // client without a check, a command without one is let through.
    if let Some(c) = ctx.client()
        && c.read_only
        && (args.has('s') || args.has('a') || c.id != tc.id)
    {
        return Err(DetachError::ReadOnly.into());
    }

    let kill = args.has('P');
    let command = args.get('E').map(<[u8]>::to_vec);
    let detach = |ctx: &mut CmdCtx<'_>, client: ClientId| match &command {
        Some(command) => ctx.exec_client(client, command.clone()),
        None => ctx.detach_client(client, kill),
    };

    if args.has('s') {
        let Some(s) = ctx.source_session() else {
            return Ok(CmdFlow::Done);
        };
        for (client, session) in ctx.host().all_clients() {
            if session == Some(s) {
                detach(ctx, client);
            }
        }
        return Ok(CmdFlow::Stop);
    }

    if args.has('a') {
        for (client, session) in ctx.host().all_clients() {
            if session.is_some() && client != tc.id {
                detach(ctx, client);
            }
        }
        return Ok(CmdFlow::Done);
    }

    detach(ctx, tc.id);
    Ok(CmdFlow::Stop)
}

/// suspend-client: the target client stops itself (SIGTSTP) until its
/// terminal brings it back.
fn cmd_suspend_client_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    if let Some(tc) = ctx.target_client() {
        ctx.suspend_client(tc.id);
    }
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SessionId;
    use crate::cmd_::context::testing::{TestHost, args, ctx, ctx_with, parts};
    use crate::cmd_::context::{ClientInfo, CmdEffect, CmdCtxParts};

    fn client(id: u64, read_only: bool) -> ClientInfo {
        ClientInfo {
            id: ClientId(id),
            attached: true,
            control: false,
            read_only,
        }
    }

    /// Parts with `c` as the command's client and `tc` as its target.
    fn with(c: Option<ClientInfo>, tc: ClientInfo) -> CmdCtxParts {
        let mut p = parts();
        p.client = c;
        p.target_client = Some(tc);
        p
    }

    /// A host with clients 1 and 2 in session 0, 3 in session 1, 4
    /// without one.
    fn host() -> TestHost {
        TestHost {
            plain: true,
            clients: vec![
                (ClientId(1), Some(SessionId(0))),
                (ClientId(2), Some(SessionId(0))),
                (ClientId(3), Some(SessionId(1))),
                (ClientId(4), None),
            ],
            ..TestHost::default()
        }
    }

    /// The clients detached (with kill) or given a command, in order.
    fn done(effects: &[CmdEffect]) -> Vec<String> {
        effects
            .iter()
            .map(|e| match e {
                CmdEffect::DetachClient { client, kill } => format!("detach {} {kill}", client.0),
                CmdEffect::ExecClient { client, command } => {
                    format!("exec {} {}", client.0, String::from_utf8_lossy(command))
                }
                CmdEffect::SuspendClient(client) => format!("suspend {}", client.0),
                _ => "other".to_string(),
            })
            .collect()
    }

    #[test]
    fn detaches_the_target_and_stops() {
        let a = args(&[], &[]);
        let mut c = ctx_with(&a, with(Some(client(1, false)), client(2, false)), host());
        assert!(matches!(cmd_detach_client_exec(&mut c), Ok(CmdFlow::Stop)));
        assert_eq!(done(&c.take_effects()), ["detach 2 false"]);
    }

    #[test]
    fn kills_the_parent_or_runs_a_command() {
        let a = args(&[('P', None)], &[]);
        let mut c = ctx_with(&a, with(None, client(2, false)), host());
        cmd_detach_client_exec(&mut c).unwrap();
        assert_eq!(done(&c.take_effects()), ["detach 2 true"]);

        let a = args(&[('E', Some("vi x"))], &[]);
        let mut c = ctx_with(&a, with(None, client(2, false)), host());
        cmd_detach_client_exec(&mut c).unwrap();
        assert_eq!(done(&c.take_effects()), ["exec 2 vi x"]);
    }

    #[test]
    fn detaches_all_but_the_target() {
        let a = args(&[('a', None)], &[]);
        let mut c = ctx_with(&a, with(None, client(2, false)), host());
        assert!(matches!(cmd_detach_client_exec(&mut c), Ok(CmdFlow::Done)));
        assert_eq!(done(&c.take_effects()), ["detach 1 false", "detach 3 false"]);
    }

    #[test]
    fn detaches_a_session() {
        let a = args(&[('s', Some("x"))], &[]);
        let mut p = with(None, client(3, false));
        p.source_session = Some(SessionId(0));
        let mut c = ctx_with(&a, p, host());
        assert!(matches!(cmd_detach_client_exec(&mut c), Ok(CmdFlow::Stop)));
        assert_eq!(done(&c.take_effects()), ["detach 1 false", "detach 2 false"]);

        // A session that was not found (CANFAIL) detaches nothing.
        let mut c = ctx_with(&a, with(None, client(3, false)), host());
        assert!(matches!(cmd_detach_client_exec(&mut c), Ok(CmdFlow::Done)));
        assert!(c.take_effects().is_empty());
    }

    #[test]
    fn read_only_detaches_only_itself() {
        for (flags, target) in [(&[('a', None)][..], 1), (&[('s', Some("x"))], 1), (&[], 2)] {
            let a = args(flags, &[]);
            let mut c = ctx_with(&a, with(Some(client(1, true)), client(target, false)), host());
            let Err(error) = cmd_detach_client_exec(&mut c) else {
                panic!("a read-only client detached {flags:?} {target}");
            };
            assert_eq!(error.to_string(), "client is read-only");
            assert!(c.take_effects().is_empty());
        }
        let a = args(&[], &[]);
        let mut c = ctx_with(&a, with(Some(client(1, true)), client(1, true)), host());
        cmd_detach_client_exec(&mut c).unwrap();
        assert_eq!(done(&c.take_effects()), ["detach 1 false"]);
    }

    #[test]
    fn suspends() {
        let a = args(&[], &[]);
        let mut c = ctx(&a, with(None, client(2, false)));
        cmd_suspend_client_exec(&mut c).unwrap();
        assert_eq!(done(&c.take_effects()), ["suspend 2"]);
    }
}
