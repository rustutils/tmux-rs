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
//! kill-server and start-server, converted to run in a [`CmdCtx`].

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult};
use crate::{CmdExec, args_parse, cmd_entry, cmd_entry_flag, cmd_flag};

pub static CMD_KILL_SERVER_ENTRY: cmd_entry = cmd_entry {
    name: "kill-server",
    alias: None,

    args: args_parse::new("", 0, 0, None),
    usage: "",

    flags: cmd_flag::empty(),
    exec: CmdExec::Ctx(cmd_kill_server_exec),
    source: cmd_entry_flag::zeroed(),
    target: cmd_entry_flag::zeroed(),
};

pub static CMD_START_SERVER_ENTRY: cmd_entry = cmd_entry {
    name: "start-server",
    alias: Some("start"),
    args: args_parse::new("", 0, 0, None),
    usage: "",
    flags: cmd_flag::CMD_STARTSERVER,
    exec: CmdExec::Ctx(cmd_start_server_exec),
    source: cmd_entry_flag::zeroed(),
    target: cmd_entry_flag::zeroed(),
};

/// kill-server: the server exits, as on SIGTERM, once the command
/// returns.
fn cmd_kill_server_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    ctx.kill_server();
    Ok(CmdFlow::Done)
}

/// start-server: nothing to do, its flag (`CMD_STARTSERVER`) made the
/// client start a server.
fn cmd_start_server_exec(_ctx: &mut CmdCtx<'_>) -> CmdResult {
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_::context::CmdEffect;
    use crate::cmd_::context::testing::{args, ctx, parts};

    #[test]
    fn kill_asks_the_server_to_exit() {
        let a = args(&[], &[]);
        let mut c = ctx(&a, parts());
        cmd_kill_server_exec(&mut c).unwrap();
        assert!(matches!(c.take_effects().as_slice(), [CmdEffect::KillServer]));
    }

    #[test]
    fn start_does_nothing() {
        let a = args(&[], &[]);
        let mut c = ctx(&a, parts());
        cmd_start_server_exec(&mut c).unwrap();
        assert!(c.take_effects().is_empty());
    }
}
