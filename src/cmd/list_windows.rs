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
//! list-windows: one line per window of the target session, or of every
//! session with -a, sorted with -O and -r, filtered with -f.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult, FormatEntities, FormatScope, FormatValue};
use crate::cmd::find::{CmdFindFlags, CmdFindType};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};

const LIST_WINDOWS_TEMPLATE: &[u8] = b"#{window_index}: #{window_name}#{window_raw_flags} (#{window_panes} panes) [#{window_width}x#{window_height}] [layout #{window_layout}] #{window_id}#{?window_active, (active),}";
const LIST_WINDOWS_WITH_SESSION_TEMPLATE: &[u8] = b"#{session_name}:#{window_index}: #{window_name}#{window_raw_flags} (#{window_panes} panes) [#{window_width}x#{window_height}] ";

pub static CMD_LIST_WINDOWS_ENTRY: CmdEntry = CmdEntry {
    name: "list-windows",
    alias: Some("lsw"),

    args: ArgsParse::new("aF:f:O:rt:", 0, 0, None),
    usage: "[-ar] [-F format] [-f filter] [-O order][-t target-session]",

    target: CmdEntryFlag::new(
        b't',
        CmdFindType::Session,
        CmdFindFlags::empty(),
    ),

    flags: CmdFlag::CMD_AFTERHOOK,
    exec: cmd_list_windows_exec,
    source: CmdEntryFlag::NONE,
};

/// Prints a line for each window, expanded for the command's client, the
/// window's session and its winlink. #{line} is the number of windows
/// listed, not the line number, as in C.
fn cmd_list_windows_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let filter = args.get('f');
    let criteria = args.sort_criteria()?;

    let (winlinks, default_template) = if args.has('a') {
        (ctx.host().winlinks(None, &criteria), LIST_WINDOWS_WITH_SESSION_TEMPLATE)
    } else {
        // A session target without CANFAIL: the queue found one.
        let Some(session) = ctx.target_session().map(|s| s.id) else {
            debug_assert!(false, "list-windows without a target session");
            return Ok(CmdFlow::Done);
        };
        (ctx.host().winlinks(Some(session), &criteria), LIST_WINDOWS_TEMPLATE)
    };
    let template = args.get('F').unwrap_or(default_template);

    let client = ctx.client().map(|c| c.id);
    let values = [("line", FormatValue::number(winlinks.len()))];
    for wl in winlinks {
        let scope = FormatScope::Entities(FormatEntities {
            client,
            session: Some(wl.session),
            winlink: Some(wl.id),
            pane: None,
        });
        if let Some(line) = ctx.host().expand(&scope, &values, filter, template) {
            ctx.print(line);
        }
    }
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use crate::cmd::context::CmdCtxParts;

    use super::*;
    use crate::cmd::context::SessionInfo;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts, printed};
    use crate::environ::Environ;
    use crate::links::{Winlink, WinlinkId};
    use crate::session::SessionId;
    use crate::window::WindowId;
    use crate::links::WinlinkFlags;

    fn winlink(id: u32, session: u32) -> Winlink {
        Winlink {
            id: WinlinkId(id),
            idx: 0,
            session: SessionId(session),
            window: WindowId(id),
            flags: WinlinkFlags::empty(),
        }
    }

    fn host() -> TestHost {
        TestHost {
            winlinks: vec![winlink(1, 0), winlink(2, 3), winlink(4, 0)],
            ..TestHost::default()
        }
    }

    fn in_session(id: u32) -> CmdCtxParts {
        let mut p = parts();
        p.target_session = Some(SessionInfo {
            id: SessionId(id),
            environ: Rc::new(Environ::default()),
        });
        p
    }

    #[test]
    fn the_windows_of_the_target_session_with_their_count() {
        let a = args(&[('F', Some("x"))], &[]);
        let mut c = ctx_with(&a, in_session(0), host());
        cmd_list_windows_exec(&mut c).unwrap();
        assert_eq!(
            printed(&c.take_effects()),
            ["x c- s0 w1 p- line=2", "x c- s0 w4 p- line=2"]
        );
    }

    #[test]
    fn every_window_with_a_and_its_template() {
        let a = args(&[('a', None)], &[]);
        let mut c = ctx_with(&a, in_session(0), host());
        cmd_list_windows_exec(&mut c).unwrap();
        let lines = printed(&c.take_effects());
        assert_eq!(lines.len(), 3);
        assert!(lines[1].starts_with("#{session_name}:#{window_index}: "), "{lines:?}");
        assert!(lines[1].ends_with(" s3 w2 p- line=3"), "{lines:?}");
    }

    #[test]
    fn invalid_order() {
        let a = args(&[('O', Some("bogus"))], &[]);
        let result = cmd_list_windows_exec(&mut ctx_with(&a, in_session(0), host()));
        assert_eq!(result.err().map(|e| e.to_string()).as_deref(), Some("invalid sort order"));
    }
}
