// Copyright (c) 2009 Tiago Cunha <me@tiagocunha.org>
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
//! wait-for: wait on a named channel or for an event. Converted to run in
//! a [`CmdCtx`].
//!
//! Channels: `wait-for name` blocks the client's command until another
//! client runs `wait-for -S name`, `-L` and `-U` lock and unlock a channel.
//!
//! Events (tmux 3.8): `wait-for -E name` blocks until an event called
//! `name` fires (a hook name or an `@` name from set-hook -E). `-F` waits
//! until the format, expanded with the event's payload, is true, and `-v`
//! prints each event's payload as it arrives.
//!
//! For both, `-l` lists the clients waiting on a name and `-w client`
//! wakes one of them. The channels and event waiters are stores reached
//! through the context, the wait itself is a flow that run.rs starts
//! (`wait_channel/mod.rs`).

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult, FormatScope, FormatValue};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};
use crate::events::Payload;
use crate::hooks::hooks_valid_event_name;
use crate::server_client::ClientId;
use crate::wait_channel::NotLocked;

pub static CMD_WAIT_FOR_ENTRY: CmdEntry = CmdEntry {
    name: "wait-for",
    alias: Some("wait"),

    args: ArgsParse::new("EF:LSUlvw:", 1, 1, None),
    usage: "[-ELSUlv] [-F format] [-w waiter] name",

    flags: CmdFlag::empty(),
    exec: cmd_wait_for_exec,
    source: CmdEntryFlag::NONE,
    target: CmdEntryFlag::NONE,
};

/// wait-for's errors.
#[derive(Debug, thiserror::Error)]
pub enum WaitForError {
    #[error(transparent)]
    NotLocked(#[from] NotLocked),
    /// -L from a command without a client.
    #[error("not able to lock")]
    NotAbleToLock,
    /// A wait from a command without a client.
    #[error("not able to wait")]
    NotAbleToWait,
    /// -E with a name that is neither a hook nor an `@` name.
    #[error("invalid event: {0}")]
    InvalidEvent(String),
    /// -E -w with a client that does not wait.
    #[error("waiter {0} not found")]
    WaiterNotFound(String),
}

/// The name of a waiting command's client, or "" when it is gone.
fn client_name(ctx: &mut CmdCtx<'_>, client: ClientId) -> Vec<u8> {
    ctx.host().client_name(client).unwrap_or_default()
}

fn cmd_wait_for_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let name = args.string(0).unwrap_or_default();
    if args.has('E') {
        return cmd_wait_for_event(ctx, &String::from_utf8_lossy(name));
    }

    if args.has('l') {
        for client in ctx.channels().waiters(name) {
            let line = client_name(ctx, client);
            ctx.print(line);
        }
        return Ok(CmdFlow::Done);
    }
    if let Some(waiter) = args.get('w') {
        if let Some(client) = ctx.host().client_by_name(waiter) {
            ctx.channels().wake(name, client);
        }
        return Ok(CmdFlow::Done);
    }
    if args.has('S') {
        ctx.channels().signal(name);
        return Ok(CmdFlow::Done);
    }
    // As C, -L wins over -U.
    let lock = args.has('L');
    if !lock && args.has('U') {
        ctx.channels().unlock(name).map_err(WaitForError::from)?;
        return Ok(CmdFlow::Done);
    }
    if ctx.client().is_none() {
        return Err(if lock {
            WaitForError::NotAbleToLock
        } else {
            WaitForError::NotAbleToWait
        }
        .into());
    }
    Ok(CmdFlow::Channel {
        name: name.to_vec(),
        lock,
    })
}

/// wait-for -E: waits for an event, or lists (-l) or wakes (-w) waiters.
fn cmd_wait_for_event(ctx: &mut CmdCtx<'_>, name: &str) -> CmdResult {
    let args = ctx.args();
    if !hooks_valid_event_name(name) {
        return Err(WaitForError::InvalidEvent(name.to_string()).into());
    }
    if args.has('l') {
        for (_, client) in ctx.channels().event_waiters(name) {
            let line = client_name(ctx, client);
            ctx.print(line);
        }
        return Ok(CmdFlow::Done);
    }
    if let Some(waiter) = args.get('w') {
        let waiter = String::from_utf8_lossy(waiter).into_owned();
        for (id, client) in ctx.channels().event_waiters(name) {
            if String::from_utf8_lossy(&client_name(ctx, client)) == waiter {
                ctx.channels().end_event_wait(id);
                return Ok(CmdFlow::Done);
            }
        }
        return Err(WaitForError::WaiterNotFound(waiter).into());
    }
    if ctx.client().is_none() {
        return Err(WaitForError::NotAbleToWait.into());
    }
    Ok(CmdFlow::Event {
        name: name.to_string(),
        filter: args.get('F').map(<[u8]>::to_vec),
        verbose: args.has('v'),
    })
}

/// An event this command waits for has fired (3.8's
/// `cmd_wait_for_event_cb`): prints the payload with -v (`verbose`),
/// then says whether the command goes on, which it does unless the -F
/// `filter`, expanded with the payload's formats and without jobs, is
/// false. Runs in the waiting command's context.
pub fn event_fired(ctx: &mut CmdCtx<'_>, filter: Option<&[u8]>, verbose: bool, payload: &Payload) -> bool {
    if verbose {
        for line in payload.lines() {
            ctx.print(line.into_bytes());
        }
    }
    let Some(filter) = filter else {
        return true;
    };
    let formats = payload.formats("");
    let values: Vec<(&str, FormatValue)> = formats
        .iter()
        .map(|(name, value)| (name.as_str(), FormatValue::Bytes(value.clone().into_bytes())))
        .collect();
    ctx.host()
        .expand(&FormatScope::Plain, &values, Some(filter), b"")
        .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::cmd_queue::ItemId;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts, printed};
    use crate::cmd::context::{ClientInfo, CmdCtxParts, CmdEffect};
    use crate::global::with_wait_channels;
    use crate::wait_channel::{WaitOutcome, Waiter};

    fn host() -> TestHost {
        TestHost {
            plain: true,
            client_names: vec![(ClientId(1), b"one".to_vec()), (ClientId(2), b"two".to_vec())],
            ..TestHost::default()
        }
    }

    fn with_client() -> CmdCtxParts {
        let mut p = parts();
        p.client = Some(ClientInfo {
            id: ClientId(1),
            attached: false,
            control: false,
            read_only: false,
        });
        p
    }

    fn item(n: u64) -> ItemId {
        ItemId::for_test(n)
    }

    fn run(flags: &[(char, Option<&str>)], name: &str, parts: CmdCtxParts) -> (CmdResult, Vec<CmdEffect>) {
        let a = args(flags, &[name]);
        let mut ctx = ctx_with(&a, parts, host());
        let result = cmd_wait_for_exec(&mut ctx);
        (result, ctx.take_effects())
    }

    fn continued(effects: &[CmdEffect]) -> Vec<ItemId> {
        effects
            .iter()
            .filter_map(|e| match e {
                CmdEffect::Continue(id) => Some(*id),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn waits_and_locks_are_flows() {
        let (result, _) = run(&[], "c", with_client());
        assert!(matches!(result, Ok(CmdFlow::Channel { lock: false, .. })));
        let (result, _) = run(&[('L', None), ('U', None)], "c", with_client());
        assert!(matches!(result, Ok(CmdFlow::Channel { lock: true, .. })));
        let (result, _) = run(&[], "c", parts());
        assert_eq!(result.err().unwrap().to_string(), "not able to wait");
        let (result, _) = run(&[('L', None)], "c", parts());
        assert_eq!(result.err().unwrap().to_string(), "not able to lock");
    }

    #[test]
    fn signal_list_wake_and_unlock() {
        let waiter = |n, client| Waiter {
            item: item(n),
            client: ClientId(client),
        };
        with_wait_channels(|w| {
            assert_eq!(w.wait(b"c", waiter(5, 1)), WaitOutcome::Wait);
            assert_eq!(w.wait(b"c", waiter(6, 2)), WaitOutcome::Wait);
        });
        let (_, effects) = run(&[('l', None)], "c", parts());
        assert_eq!(printed(&effects), ["one", "two"]);
        let (_, effects) = run(&[('w', Some("two"))], "c", parts());
        assert_eq!(continued(&effects), [item(6)]);
        let (_, effects) = run(&[('w', Some("nobody"))], "c", parts());
        assert!(effects.is_empty());
        let (_, effects) = run(&[('S', None)], "c", parts());
        assert_eq!(continued(&effects), [item(5)]);
        let (result, _) = run(&[('U', None)], "d", parts());
        assert_eq!(result.err().unwrap().to_string(), "channel d not locked");
        with_wait_channels(|w| {
            assert_eq!(w.lock(b"d", waiter(7, 1)), WaitOutcome::Done);
            assert_eq!(w.lock(b"d", waiter(8, 2)), WaitOutcome::Wait);
        });
        let (result, effects) = run(&[('U', None)], "d", parts());
        assert!(matches!(result, Ok(CmdFlow::Done)));
        assert_eq!(continued(&effects), [item(8)]);
    }

    /// A fired event: -v prints the payload's visible items, and the
    /// filter (expanded without jobs, with the payload's formats) decides
    /// whether the command goes on.
    #[test]
    fn an_event_fired() {
        let mut payload = Payload::new();
        payload.set_string("x", "1");
        payload.set_uint("n", 2);
        let fire = |filter: Option<&[u8]>, verbose: bool| {
            let a = args(&[], &[]);
            let mut ctx = ctx_with(&a, with_client(), host());
            let go_on = event_fired(&mut ctx, filter, verbose, &payload);
            (go_on, printed(&ctx.take_effects()))
        };
        assert_eq!(fire(None, false), (true, vec![]));
        assert_eq!(fire(None, true), (true, payload.lines()));
        assert_eq!(fire(Some(b"0"), true), (false, payload.lines()));
        assert_eq!(fire(Some(b""), false), (false, vec![]));
        assert_eq!(fire(Some(b"#{x}"), false), (true, vec![]));

        // The filter sees the payload's formats, in a tree of its own.
        let a = args(&[], &[]);
        let mut ctx = ctx_with(&a, with_client(), TestHost::default());
        let values = [("x", FormatValue::Bytes(b"1".to_vec()))];
        let seen = ctx.host().expand(&FormatScope::Plain, &values, None, b"t");
        assert_eq!(seen.as_deref(), Some(&b"t plain x=1"[..]));
    }

    #[test]
    fn events() {
        let (result, _) = run(&[('E', None)], "bogus", with_client());
        assert_eq!(result.err().unwrap().to_string(), "invalid event: bogus");
        let (result, _) = run(&[('E', None), ('w', Some("x"))], "@e", with_client());
        assert_eq!(result.err().unwrap().to_string(), "waiter x not found");
        let (result, _) = run(&[('E', None), ('F', Some("#{x}")), ('v', None)], "@e", with_client());
        let Ok(CmdFlow::Event { name, filter, verbose }) = result else {
            panic!("no event flow");
        };
        assert_eq!(name, "@e");
        assert_eq!(filter.as_deref(), Some(&b"#{x}"[..]));
        assert!(verbose);
        let (result, _) = run(&[('E', None)], "@e", parts());
        assert_eq!(result.err().unwrap().to_string(), "not able to wait");
    }
}
