// Copyright (c) 2008 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! lock-server, lock-session and lock-client, converted to run in a
//! [`CmdCtx`]. Locking is an effect: the clients run lock-command and
//! the window sizes are worked out again.

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult, LockTarget};
use crate::{CmdExec, args_parse, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag};

pub static CMD_LOCK_SERVER_ENTRY: cmd_entry = cmd_entry {
    name: "lock-server",
    alias: Some("lock"),

    args: args_parse::new("", 0, 0, None),
    usage: "",

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: CmdExec::Ctx(cmd_lock_server_exec),
    source: cmd_entry_flag::zeroed(),
    target: cmd_entry_flag::zeroed(),
};

pub static CMD_LOCK_SESSION_ENTRY: cmd_entry = cmd_entry {
    name: "lock-session",
    alias: Some("locks"),

    args: args_parse::new("t:", 0, 0, None),
    usage: "[-t target-session]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_SESSION,
        cmd_find_flags::empty(),
    ),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: CmdExec::Ctx(cmd_lock_session_exec),
    source: cmd_entry_flag::zeroed(),
};

pub static CMD_LOCK_CLIENT_ENTRY: cmd_entry = cmd_entry {
    name: "lock-client",
    alias: Some("lockc"),

    args: args_parse::new("t:", 0, 0, None),
    usage: "[-t target-client]",

    flags: cmd_flag::CMD_AFTERHOOK.union(cmd_flag::CMD_CLIENT_TFLAG),
    exec: CmdExec::Ctx(cmd_lock_client_exec),
    source: cmd_entry_flag::zeroed(),
    target: cmd_entry_flag::zeroed(),
};

/// lock-server: locks every attached client.
fn cmd_lock_server_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    ctx.lock(LockTarget::Server);
    Ok(CmdFlow::Done)
}

/// lock-session: locks the clients of the target session.
fn cmd_lock_session_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // The target is a session without CANFAIL: the queue found one.
    if let Some(s) = ctx.target_session() {
        let id = s.id;
        ctx.lock(LockTarget::Session(id));
    }
    Ok(CmdFlow::Done)
}

/// lock-client: locks the target client.
fn cmd_lock_client_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    if let Some(tc) = ctx.target_client() {
        ctx.lock(LockTarget::Client(tc.id));
    }
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::cmd_::context::testing::{args, ctx, parts};
    use crate::cmd_::context::{ClientInfo, CmdEffect, SessionInfo};
    use crate::environ::Environ;
    use crate::{ClientId, SessionId};

    fn locked(exec: fn(&mut CmdCtx<'_>) -> CmdResult) -> Vec<LockTarget> {
        let a = args(&[], &[]);
        let mut p = parts();
        p.target_session = Some(SessionInfo {
            id: SessionId(3),
            environ: Rc::new(Environ::default()),
        });
        p.target_client = Some(ClientInfo {
            id: ClientId(5),
            attached: true,
            control: false,
            read_only: false,
        });
        let mut c = ctx(&a, p);
        exec(&mut c).unwrap();
        c.take_effects()
            .into_iter()
            .map(|e| match e {
                CmdEffect::Lock(target) => target,
                _ => panic!("an effect that is not a lock"),
            })
            .collect()
    }

    #[test]
    fn locks_the_server_a_session_or_a_client() {
        assert_eq!(locked(cmd_lock_server_exec), [LockTarget::Server]);
        assert_eq!(locked(cmd_lock_session_exec), [LockTarget::Session(SessionId(3))]);
        assert_eq!(locked(cmd_lock_client_exec), [LockTarget::Client(ClientId(5))]);
    }
}
