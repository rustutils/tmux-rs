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
//! rename-window, converted to run in a [`CmdCtx`]. The window is
//! renamed by `src/window_ops.rs`.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::clean_name;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::window_op::WindowOp;
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};
use crate::text_bytes::ByteText;

pub static CMD_RENAME_WINDOW_ENTRY: CmdEntry = CmdEntry {
    name: "rename-window",
    alias: Some("renamew"),

    args: ArgsParse::new("t:", 1, 1, None),
    usage: "[-t target-window] new-name",

    target: CmdEntryFlag::new(b't', CmdFindType::Window, CmdFindFlags::empty()),
    source: CmdEntryFlag::NONE,

    flags: CmdFlag::CMD_AFTERHOOK,
    exec: cmd_rename_window_exec,
};

/// rename-window's errors, with C's messages.
#[derive(Debug, thiserror::Error)]
enum RenameWindowError {
    #[error("invalid window name: {0}")]
    InvalidName(ByteText),
}

/// rename-window: expands the new name as a format for the target and
/// gives it to the target's window, unless it is not a valid name.
fn cmd_rename_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // A window target without CANFAIL: the queue found one.
    let Some(window) = ctx.target_window() else {
        debug_assert!(false, "rename-window without a target window");
        return Ok(CmdFlow::Done);
    };
    let template = ctx.args().string(0).unwrap_or_default().to_vec();
    let name = ctx.expand_target(&template);
    if !clean_name::check_name(&name) {
        return Err(RenameWindowError::InvalidName(name.into()).into());
    }
    ctx.window_op(WindowOp::Rename { window, name });
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::WindowId;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd::window_op::testing::window_ops;

    /// Runs rename-window with `name` on window @2 and returns the
    /// result and its window changes.
    fn run(name: &str) -> (Result<(), String>, Vec<WindowOp>) {
        let a = args(&[], &[name]);
        let mut p = parts();
        p.target_window = Some(WindowId(2));
        let mut c = ctx_with(&a, p, TestHost { plain: true, ..TestHost::default() });
        let result = cmd_rename_window_exec(&mut c).map(|_| ()).map_err(|e| e.to_string());
        (result, window_ops(&mut c))
    }

    #[test]
    fn renames_the_target_window() {
        assert_eq!(
            run("new"),
            (
                Ok(()),
                vec![WindowOp::Rename {
                    window: WindowId(2),
                    name: b"new".to_vec()
                }]
            )
        );
    }

    #[test]
    fn rejects_a_name_with_control_characters() {
        assert_eq!(
            run("a\u{1}b"),
            (Err("invalid window name: a\u{1}b".to_string()), vec![])
        );
    }
}
