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
//! list-panes: one line per pane of the target window, of every window
//! of the target session (-s) or of the server (-a). The panes of each
//! window are sorted with -O and -r and filtered with -f.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult, FormatEntities, FormatScope, FormatValue};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};
use crate::links::WinlinkId;
use crate::session::SessionId;
use crate::sort::SortCriteria;

pub static CMD_LIST_PANES_ENTRY: CmdEntry = CmdEntry {
    name: "list-panes",
    alias: Some("lsp"),

    args: ArgsParse::new("aF:f:O:rst:", 0, 0, None),
    usage: "[-asr] [-F format] [-f filter] [-O order][-t target-window]",

    target: CmdEntryFlag::new(
        b't',
        CmdFindType::Window,
        CmdFindFlags::empty(),
    ),

    flags: CmdFlag::CMD_AFTERHOOK,
    exec: cmd_list_panes_exec,
    source: CmdEntryFlag::NONE,
};

/// The default template for the panes of one window.
const LIST_PANES_WINDOW_TEMPLATE: &[u8] = concat!(
    "#{pane_index}: ",
    "[#{pane_width}x#{pane_height}",
    "#{?pane_floating_flag, ",
    "#{pane_x}#,#{pane_y}#,#{pane_z}}] [history ",
    "#{history_size}/#{history_limit}, ",
    "#{history_bytes} bytes] #{pane_id}",
    "#{?pane_active, (active),}#{?pane_dead, (dead),}"
)
.as_bytes();

/// The default template for the panes of a session (-s).
const LIST_PANES_SESSION_TEMPLATE: &[u8] = concat!(
    "#{window_index}.#{pane_index}: ",
    "[#{pane_width}x#{pane_height}",
    "#{?pane_floating_flag, ",
    "#{pane_x}#,#{pane_y}#,#{pane_z}}] [history ",
    "#{history_size}/#{history_limit}, ",
    "#{history_bytes} bytes] #{pane_id}",
    "#{?pane_active, (active),}#{?pane_dead, (dead),}"
)
.as_bytes();

/// The default template for every pane (-a).
const LIST_PANES_SERVER_TEMPLATE: &[u8] = concat!(
    "#{session_name}:#{window_index}.",
    "#{pane_index}: [#{pane_width}x#{pane_height}",
    "#{?pane_floating_flag, ",
    "#{pane_x}#,#{pane_y}#,#{pane_z}}] [history ",
    "#{history_size}/#{history_limit}, ",
    "#{history_bytes} bytes] #{pane_id}",
    "#{?pane_active, (active),}#{?pane_dead, (dead),}"
)
.as_bytes();

/// Lists the panes of the target window, or with -s and -a of every
/// window of a session, sessions by name and windows by index (-O and
/// -r sort only the panes of each window, as in C).
fn cmd_list_panes_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let criteria = args.sort_criteria()?;
    let session = ctx.target_session().map(|s| s.id);

    if args.has('a') {
        for session in ctx.host().sessions(&SortCriteria::default()) {
            cmd_list_panes_session(ctx, session, LIST_PANES_SERVER_TEMPLATE, &criteria);
        }
    } else if args.has('s') {
        if let Some(session) = session {
            cmd_list_panes_session(ctx, session, LIST_PANES_SESSION_TEMPLATE, &criteria);
        }
    } else if let Some(winlink) = ctx.target_winlink() {
        cmd_list_panes_window(ctx, session, winlink, LIST_PANES_WINDOW_TEMPLATE, &criteria);
    }
    Ok(CmdFlow::Done)
}

/// Lists the panes of every window of `session`, by index.
fn cmd_list_panes_session(
    ctx: &mut CmdCtx<'_>,
    session: SessionId,
    default_template: &[u8],
    criteria: &SortCriteria,
) {
    for wl in ctx.host().winlinks(Some(session), &SortCriteria::default()) {
        cmd_list_panes_window(ctx, Some(session), wl.id, default_template, criteria);
    }
}

/// Lists the panes of the window of `winlink`, expanded for the command's
/// client, `session`, the winlink and the pane. #{line} is the number of
/// panes in the window, not the line number, as in C.
fn cmd_list_panes_window(
    ctx: &mut CmdCtx<'_>,
    session: Option<SessionId>,
    winlink: WinlinkId,
    default_template: &[u8],
    criteria: &SortCriteria,
) {
    let args = ctx.args();
    let template = args.get('F').unwrap_or(default_template);
    let filter = args.get('f');
    let client = ctx.client().map(|c| c.id);

    let panes = ctx.host().panes(winlink, criteria);
    let values = [("line", FormatValue::number(panes.len()))];
    for pane in panes {
        let scope = FormatScope::Entities(FormatEntities {
            client,
            session,
            winlink: Some(winlink),
            pane: Some(pane),
        });
        if let Some(line) = ctx.host().expand(&scope, &values, filter, template) {
            ctx.print(line);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts, printed};
    use crate::cmd::context::{CmdCtxParts, SessionInfo};
    use crate::environ::Environ;
    use crate::links::Winlink;
    use crate::window::{PaneId, WindowId};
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

    /// Session 0 with windows 1 (panes 10 and 11) and 2 (pane 12),
    /// session 3 with window 4 (pane 13).
    fn host() -> TestHost {
        TestHost {
            sessions: vec![SessionId(0), SessionId(3)],
            winlinks: vec![winlink(1, 0), winlink(2, 0), winlink(4, 3)],
            panes: vec![
                (WinlinkId(1), vec![PaneId(10), PaneId(11)]),
                (WinlinkId(2), vec![PaneId(12)]),
                (WinlinkId(4), vec![PaneId(13)]),
            ],
            ..TestHost::default()
        }
    }

    fn target() -> CmdCtxParts {
        let mut p = parts();
        p.target_session = Some(SessionInfo {
            id: SessionId(0),
            environ: Rc::new(Environ::default()),
        });
        p.target_winlink = Some(WinlinkId(1));
        p
    }

    fn list(flags: &[(char, Option<&str>)]) -> Vec<String> {
        let a = args(flags, &[]);
        let mut c = ctx_with(&a, target(), host());
        cmd_list_panes_exec(&mut c).unwrap();
        printed(&c.take_effects())
    }

    #[test]
    fn the_panes_of_the_target_window() {
        assert_eq!(
            list(&[('F', Some("x"))]),
            ["x c- s0 w1 p10 line=2", "x c- s0 w1 p11 line=2"]
        );
    }

    #[test]
    fn the_panes_of_the_session_and_the_server() {
        assert_eq!(
            list(&[('F', Some("x")), ('s', None)]),
            ["x c- s0 w1 p10 line=2", "x c- s0 w1 p11 line=2", "x c- s0 w2 p12 line=1"]
        );
        assert_eq!(list(&[('F', Some("x")), ('a', None)]).len(), 4);
        assert!(list(&[('a', None)])[3].starts_with("#{session_name}:#{window_index}."));
        assert!(list(&[('s', None)])[0].starts_with("#{window_index}.#{pane_index}: "));
        assert!(list(&[])[0].starts_with("#{pane_index}: "));
    }

    #[test]
    fn a_false_filter_prints_nothing() {
        assert!(list(&[('a', None), ('f', Some("0"))]).is_empty());
    }

    #[test]
    fn invalid_order() {
        let a = args(&[('O', Some("bogus")), ('a', None)], &[]);
        let result = cmd_list_panes_exec(&mut ctx_with(&a, target(), host()));
        assert_eq!(result.err().map(|e| e.to_string()).as_deref(), Some("invalid sort order"));
    }
}
