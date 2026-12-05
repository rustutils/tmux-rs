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

use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd_::window_op::WindowOp;
use crate::{CmdExec, args_parse, clean_name, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag};

pub static CMD_RENAME_WINDOW_ENTRY: cmd_entry = cmd_entry {
    name: "rename-window",
    alias: Some("renamew"),

    args: args_parse::new("t:", 1, 1, None),
    usage: "[-t target-window] new-name",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_WINDOW, cmd_find_flags::empty()),
    source: cmd_entry_flag::zeroed(),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: CmdExec::Ctx(cmd_rename_window_exec),
};

/// rename-window's errors, with C's messages.
#[derive(Debug, thiserror::Error)]
enum RenameWindowError {
    #[error("invalid window name: {}", String::from_utf8_lossy(.0))]
    InvalidName(Vec<u8>),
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
        return Err(RenameWindowError::InvalidName(name).into());
    }
    ctx.window_op(WindowOp::Rename { window, name });
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WindowId;
    use crate::cmd_::context::CmdEffect;
    use crate::cmd_::context::testing::{TestHost, args, ctx_with, parts};

    /// Runs rename-window with `name` on window @2 and returns the
    /// result and its window changes.
    fn run(name: &str) -> (Result<(), String>, Vec<WindowOp>) {
        let a = args(&[], &[name]);
        let mut p = parts();
        p.target_window = Some(WindowId(2));
        let mut c = ctx_with(&a, p, TestHost { plain: true, ..TestHost::default() });
        let result = cmd_rename_window_exec(&mut c).map(|_| ()).map_err(|e| e.to_string());
        let ops = c
            .take_effects()
            .into_iter()
            .map(|e| match e {
                CmdEffect::Window(op) => op,
                _ => panic!("rename-window recorded another effect"),
            })
            .collect();
        (result, ops)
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
