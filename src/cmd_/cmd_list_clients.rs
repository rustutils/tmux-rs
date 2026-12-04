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
//! list-clients: one line per attached client, sorted with -O and -r,
//! filtered with -f, only those of the -t session if given.

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult, FormatEntities, FormatScope, FormatValue};
use crate::{
    CmdExec, args_parse, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag,
};

const LIST_CLIENTS_TEMPLATE: &[u8] = b"#{client_name}: #{session_name} [#{client_width}x#{client_height} #{client_termname}] #{?#{!=:#{client_uid},#{uid}},[user #{?client_user,#{client_user},#{client_uid},}] ,}#{?client_flags,(,}#{client_flags}#{?client_flags,),}";

pub static CMD_LIST_CLIENTS_ENTRY: cmd_entry = cmd_entry {
    name: "list-clients",
    alias: Some("lsc"),

    args: args_parse::new("F:f:O:rt:", 0, 0, None),
    usage: "[-F format] [-f filter] [-O order][-t target-session]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_SESSION,
        cmd_find_flags::empty(),
    ),

    flags: cmd_flag::CMD_READONLY.union(cmd_flag::CMD_AFTERHOOK),
    exec: CmdExec::Ctx(cmd_list_clients_exec),
    source: cmd_entry_flag::zeroed(),
};

/// Prints a line for each client with a session (of the target session
/// with -t), expanded for that client. #{line} is the client's place in
/// the sorted list, counting the clients -t leaves out, as in C.
fn cmd_list_clients_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let template = args.get('F').unwrap_or(LIST_CLIENTS_TEMPLATE);
    let filter = args.get('f');
    let criteria = args.sort_criteria()?;
    let only = if args.has('t') {
        ctx.target_session().map(|s| s.id)
    } else {
        None
    };

    for (n, (client, session)) in ctx.host().clients(&criteria).into_iter().enumerate() {
        if session.is_none() || (only.is_some() && session != only) {
            continue;
        }
        let scope = FormatScope::Entities(FormatEntities {
            client: Some(client),
            ..FormatEntities::default()
        });
        let values = [("line", FormatValue::number(n))];
        if let Some(line) = ctx.host().expand(&scope, &values, filter, template) {
            ctx.print(line);
        }
    }
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::cmd_::context::SessionInfo;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts, printed};
    use crate::environ::Environ;
    use crate::{ClientId, SessionId};

    fn host() -> TestHost {
        TestHost {
            clients: vec![
                (ClientId(1), Some(SessionId(0))),
                (ClientId(2), None),
                (ClientId(3), Some(SessionId(5))),
            ],
            ..TestHost::default()
        }
    }

    #[test]
    fn clients_with_a_session_and_their_place() {
        let a = args(&[('F', Some("x"))], &[]);
        let mut c = ctx_with(&a, parts(), host());
        cmd_list_clients_exec(&mut c).unwrap();
        assert_eq!(
            printed(&c.take_effects()),
            ["x c1 s- w- p- line=0", "x c3 s- w- p- line=2"]
        );
    }

    #[test]
    fn only_the_target_session_with_t() {
        let mut p = parts();
        p.target_session = Some(SessionInfo {
            id: SessionId(5),
            environ: Rc::new(Environ::default()),
        });
        let a = args(&[('F', Some("x")), ('t', Some("five"))], &[]);
        let mut c = ctx_with(&a, p, host());
        cmd_list_clients_exec(&mut c).unwrap();
        assert_eq!(printed(&c.take_effects()), ["x c3 s- w- p- line=2"]);
    }

    #[test]
    fn invalid_order() {
        let a = args(&[('O', Some("bogus"))], &[]);
        let result = cmd_list_clients_exec(&mut ctx_with(&a, parts(), host()));
        assert_eq!(result.err().map(|e| e.to_string()).as_deref(), Some("invalid sort order"));
    }
}
