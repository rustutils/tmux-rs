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
//! rename-session, converted to run in a [`CmdCtx`]. The session is
//! renamed by `src/session_ops.rs`.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::clean_name::clean_name;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::session_op::SessionOp;
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};
use crate::text_bytes::ByteText;

pub static CMD_RENAME_SESSION_ENTRY: CmdEntry = CmdEntry {
    name: "rename-session",
    alias: Some("rename"),

    args: ArgsParse::new("t:", 1, 1, None),
    usage: "[-t target-session] new-name",

    target: CmdEntryFlag::new(b't', CmdFindType::Session, CmdFindFlags::empty()),
    source: CmdEntryFlag::NONE,

    flags: CmdFlag::CMD_AFTERHOOK,
    exec: cmd_rename_session_exec,
};

/// rename-session's errors, with C's messages.
#[derive(Debug, thiserror::Error)]
enum RenameSessionError {
    #[error("invalid session name: {0}")]
    InvalidName(ByteText),
}

/// rename-session: expands the new name as a format for the target,
/// checks and cleans it and gives it to the target session. That
/// another session has the name is found out when it is renamed.
fn cmd_rename_session_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // A session target without CANFAIL: the queue found one.
    let Some(session) = ctx.target_session().map(|s| s.id) else {
        debug_assert!(false, "rename-session without a target session");
        return Ok(CmdFlow::Done);
    };
    let template = ctx.args().string(0).unwrap_or_default().to_vec();
    let expanded = ctx.expand_target(&template);
    let Some(name) = clean_name(&expanded, false) else {
        return Err(RenameSessionError::InvalidName(expanded.into()).into());
    };
    ctx.session_op(SessionOp::Rename { session, name });
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::session::SessionId;
    use crate::cmd::context::SessionInfo;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd::session_op::testing::session_ops;

    /// Runs rename-session with `name` on session $3 and returns the
    /// result and its session changes.
    fn run(name: &str) -> (Result<(), String>, Vec<SessionOp>) {
        let a = args(&[], &[name]);
        let mut p = parts();
        p.target_session = Some(SessionInfo {
            id: SessionId(3),
            environ: Rc::default(),
        });
        let mut c = ctx_with(&a, p, TestHost { plain: true, ..TestHost::default() });
        let result = cmd_rename_session_exec(&mut c).map(|_| ()).map_err(|e| e.to_string());
        (result, session_ops(&mut c))
    }

    #[test]
    fn renames_the_target_session() {
        assert_eq!(
            run("new"),
            (
                Ok(()),
                vec![SessionOp::Rename {
                    session: SessionId(3),
                    name: "new".to_string()
                }]
            )
        );
    }

    #[test]
    fn cleans_the_name() {
        assert_eq!(
            run("a\\b"),
            (
                Ok(()),
                vec![SessionOp::Rename {
                    session: SessionId(3),
                    name: "a\\\\b".to_string()
                }]
            )
        );
    }

    #[test]
    fn rejects_a_name_with_control_characters() {
        assert_eq!(
            run("a\u{1}b"),
            (Err("invalid session name: a\u{1}b".to_string()), vec![])
        );
    }
}
