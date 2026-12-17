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
//! list-sessions: one line per session, sorted with -O and -r, filtered
//! with -f.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult, FormatEntities, FormatScope, FormatValue};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};

pub static CMD_LIST_SESSIONS_ENTRY: CmdEntry = CmdEntry {
    name: "list-sessions",
    alias: Some("ls"),

    args: ArgsParse::new("F:f:O:r", 0, 0, None),
    usage: "[-r] [-F format] [-f filter] [-O order]",

    flags: CmdFlag::CMD_AFTERHOOK,
    exec: cmd_list_sessions_exec,
    source: CmdEntryFlag::NONE,
    target: CmdEntryFlag::NONE,
};

const LIST_SESSIONS_TEMPLATE: &[u8] = b"#{session_name}: #{session_windows} windows (created #{t:session_created})#{?session_grouped, (group ,}#{session_group}#{?session_grouped,),}#{?session_attached, (attached),}";

/// Prints a line for each session, expanded for the command's client and
/// the session, with #{line} the number of the line.
fn cmd_list_sessions_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let template = args.get('F').unwrap_or(LIST_SESSIONS_TEMPLATE);
    let filter = args.get('f');
    let criteria = args.sort_criteria()?;

    let client = ctx.client().map(|c| c.id);
    for (n, session) in ctx.host().sessions(&criteria).into_iter().enumerate() {
        let scope = FormatScope::Entities(FormatEntities {
            client,
            session: Some(session),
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
    use super::*;
    use crate::cmd::context::ClientInfo;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts, printed};
    use crate::server::client::ClientId;
    use crate::session::SessionId;

    fn host() -> TestHost {
        TestHost {
            sessions: vec![SessionId(2), SessionId(0)],
            ..TestHost::default()
        }
    }

    #[test]
    fn a_line_for_each_session_with_its_number() {
        let mut p = parts();
        p.client = Some(ClientInfo {
            id: ClientId(7),
            attached: false,
            control: false,
            read_only: false,
        });
        let a = args(&[('F', Some("x"))], &[]);
        let mut c = ctx_with(&a, p, host());
        cmd_list_sessions_exec(&mut c).unwrap();
        assert_eq!(
            printed(&c.take_effects()),
            ["x c7 s2 w- p- line=0", "x c7 s0 w- p- line=1"]
        );
    }

    #[test]
    fn the_filter_and_the_default_template() {
        let a = args(&[('f', Some("0"))], &[]);
        let mut c = ctx_with(&a, parts(), host());
        cmd_list_sessions_exec(&mut c).unwrap();
        assert!(printed(&c.take_effects()).is_empty());

        let a = args(&[], &[]);
        let mut c = ctx_with(&a, parts(), host());
        cmd_list_sessions_exec(&mut c).unwrap();
        let lines = printed(&c.take_effects());
        assert!(lines[0].starts_with("#{session_name}: "), "{lines:?}");
    }

    #[test]
    fn invalid_order() {
        let a = args(&[('O', Some("bogus"))], &[]);
        let result = cmd_list_sessions_exec(&mut ctx_with(&a, parts(), host()));
        assert_eq!(result.err().map(|e| e.to_string()).as_deref(), Some("invalid sort order"));
    }
}
