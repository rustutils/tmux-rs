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
//! switch-client, converted to run in a [`CmdCtx`]. The client is moved
//! by `src/session_ops.rs`.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult, QuietError};
use crate::cmd::session_op::{SessionOp, SwitchClient, SwitchTo};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};

pub static CMD_SWITCH_CLIENT_ENTRY: CmdEntry = CmdEntry {
    name: "switch-client",
    alias: Some("switchc"),

    args: ArgsParse::new("lc:EFnO:pt:rT:Z", 0, 0, None),
    usage: "[-ElnprZ] [-c target-client] [-t target-session] [-T key-table] [-O order]",

    flags: CmdFlag::CMD_READONLY.union(CmdFlag::CMD_CLIENT_CFLAG),
    exec: cmd_switch_client_exec,
    source: CmdEntryFlag::NONE,
    // -t is looked up by the command: what it names decides its type.
    target: CmdEntryFlag::NONE,
};

/// switch-client's errors, with C's messages.
#[derive(Debug, thiserror::Error)]
enum SwitchClientError {
    #[error("client is read-only")]
    ReadOnly,
}

/// switch-client: looks the target up (a pane when it names a window or
/// pane or is the mouse target "=", otherwise a session, preferring one
/// nobody is attached to) and records the switch. A read-only client may
/// switch only itself.
fn cmd_switch_client_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let from = ctx.client();
    // CMD_CLIENT_CFLAG: the queue found the target client or failed.
    let Some(client) = ctx.target_client() else {
        debug_assert!(false, "switch-client without a target client");
        return Ok(CmdFlow::Done);
    };
    // A read-only client switches only itself, and only between
    // sessions (upstream 610bf013, after 3.8).
    let read_only = from.is_some_and(|c| c.read_only);
    if read_only && from.map(|c| c.id) != Some(client.id) {
        return Err(SwitchClientError::ReadOnly.into());
    }

    let target = args.get('t');
    let (kind, flags) = if target.is_some_and(|t| t.iter().any(|b| b":.%".contains(b)) || t == b"=") {
        (CmdFindType::Pane, CmdFindFlags::empty())
    } else {
        (CmdFindType::Session, CmdFindFlags::CMD_FIND_PREFER_UNATTACHED)
    };
    let Some(found) = ctx.host().find_target(target, kind, flags) else {
        return Err(QuietError.into());
    };
    let Some(session) = found.session else {
        debug_assert!(false, "a target without a session");
        return Err(QuietError.into());
    };

    let to = if args.has('n') {
        SwitchTo::Next
    } else if args.has('p') {
        SwitchTo::Previous
    } else if args.has('l') {
        SwitchTo::Last
    } else {
        SwitchTo::Target
    };
    ctx.session_op(SessionOp::Switch(SwitchClient {
        client: client.id,
        from: from.map(|c| c.id),
        read_only,
        session,
        winlink: found.winlink,
        pane: found.pane,
        toggle_read_only: args.has('r'),
        table: args.get('T').map(<[u8]>::to_vec),
        // -r also reverses the order, as in C.
        order: args.sort_criteria(),
        to,
        zoom: args.has('Z'),
        update_environ: !args.has('E'),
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
    use crate::sort::SortError;
    use crate::server_client::ClientId;
    use crate::window::PaneId;
    use crate::session::SessionId;

    fn client(id: u64, read_only: bool) -> ClientInfo {
        ClientInfo {
            id: ClientId(id),
            attached: true,
            control: false,
            read_only,
        }
    }

    /// Runs switch-client with `flags`, sent by `from` to client 1, with
    /// the target found as pane %4 of winlink 3 in session $2.
    fn run(flags: &[(char, Option<&str>)], from: Option<ClientInfo>) -> Result<Vec<SessionOp>, String> {
        let a = args(flags, &[]);
        let mut p = parts();
        p.client = from;
        p.target_client = Some(client(1, false));
        let host = TestHost {
            found: Some(FoundTarget {
                session: Some(SessionId(2)),
                winlink: Some(WinlinkId(3)),
                pane: Some(PaneId(4)),
                index: 0,
            }),
            ..TestHost::default()
        };
        let mut c = ctx_with(&a, p, host);
        cmd_switch_client_exec(&mut c).map_err(|e| e.to_string())?;
        Ok(session_ops(&mut c))
    }

    fn switch(to: SwitchTo) -> SwitchClient {
        SwitchClient {
            client: ClientId(1),
            from: Some(ClientId(1)),
            read_only: false,
            session: SessionId(2),
            winlink: Some(WinlinkId(3)),
            pane: Some(PaneId(4)),
            toggle_read_only: false,
            table: None,
            order: Ok(crate::sort::SortCriteria::default()),
            to,
            zoom: false,
            update_environ: true,
        }
    }

    #[test]
    fn switches_to_the_target() {
        assert_eq!(
            run(&[('t', Some("main:1"))], Some(client(1, false))),
            Ok(vec![SessionOp::Switch(switch(SwitchTo::Target))])
        );
    }

    #[test]
    fn next_previous_and_last_win_in_that_order() {
        assert_eq!(
            run(&[('n', None), ('p', None), ('l', None)], Some(client(1, false))),
            Ok(vec![SessionOp::Switch(switch(SwitchTo::Next))])
        );
        assert_eq!(
            run(&[('p', None), ('l', None)], Some(client(1, false))),
            Ok(vec![SessionOp::Switch(switch(SwitchTo::Previous))])
        );
    }

    #[test]
    fn keeps_a_bad_order_for_later() {
        let Ok(ops) = run(&[('n', None), ('O', Some("bad"))], Some(client(1, false))) else {
            panic!("failed");
        };
        let [SessionOp::Switch(op)] = ops.as_slice() else {
            panic!("{ops:?}");
        };
        assert_eq!(op.order, Err(SortError::InvalidOrder));
    }

    #[test]
    fn a_read_only_client_switches_only_itself() {
        assert_eq!(
            run(&[], Some(client(5, true))),
            Err("client is read-only".to_string())
        );
        let Ok(ops) = run(&[], Some(client(1, true))) else {
            panic!("failed");
        };
        let [SessionOp::Switch(op)] = ops.as_slice() else {
            panic!("{ops:?}");
        };
        assert!(op.read_only);
    }

    #[test]
    fn passes_the_flags_on() {
        let Ok(ops) = run(
            &[('r', None), ('E', None), ('Z', None), ('T', Some("mytable"))],
            None,
        ) else {
            panic!("failed");
        };
        let [SessionOp::Switch(op)] = ops.as_slice() else {
            panic!("{ops:?}");
        };
        assert_eq!(op.from, None);
        assert!(op.toggle_read_only && op.zoom && !op.update_environ);
        assert_eq!(op.table.as_deref(), Some(&b"mytable"[..]));
    }
}
