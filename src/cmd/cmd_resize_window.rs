// Copyright (c) 2018 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! resize-window, converted to run in a [`CmdCtx`]. The window is
//! resized by `src/window_ops.rs`.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::window_op::{Edge, Fit, ResizeWindow, WindowOp};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};
use crate::compat::strtonum_;
use crate::window::{WINDOW_MAXIMUM, WINDOW_MINIMUM};

pub static CMD_RESIZE_WINDOW_ENTRY: CmdEntry = CmdEntry {
    name: "resize-window",
    alias: Some("resizew"),

    args: ArgsParse::new("aADLRt:Ux:y:", 0, 1, None),
    usage: "[-aADLRU] [-x width] [-y height] [-t target-window] [adjustment]",

    target: CmdEntryFlag::new(b't', CmdFindType::Window, CmdFindFlags::empty()),

    flags: CmdFlag::CMD_AFTERHOOK,
    exec: cmd_resize_window_exec,
    source: CmdEntryFlag::NONE,
};

/// resize-window's errors, with C's messages (strtonum's reason after
/// what was wrong).
#[derive(Debug, thiserror::Error)]
enum ResizeWindowError {
    #[error("adjustment {0}")]
    Adjustment(&'static str),
    #[error("width {0}")]
    Width(&'static str),
    #[error("height {0}")]
    Height(&'static str),
}

/// `text` as a number from `min` to `max`, or strtonum's reason.
fn number(text: &[u8], min: u32, max: u32) -> Result<u32, &'static str> {
    let text = std::str::from_utf8(text).map_err(|_| "invalid")?;
    strtonum_(text, i64::from(min), i64::from(max))
        .map(|n| u32::try_from(n).expect("in range"))
        .map_err(|e| e.to_str().expect("strtonum's reasons are ASCII"))
}

/// resize-window: sets the target window's manual size (-x, -y, an edge
/// moved by the adjustment, or the size of the largest or smallest
/// client with -A or -a) and turns window-size to manual.
fn cmd_resize_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // A window target without CANFAIL: the queue found one.
    let (Some(session), Some(window)) = (ctx.target_session().map(|s| s.id), ctx.target_window()) else {
        debug_assert!(false, "resize-window without a target window");
        return Ok(CmdFlow::Done);
    };
    let args = ctx.args();
    let adjust = match args.string(0) {
        None => 1,
        Some(text) => number(text, 1, i32::MAX as u32).map_err(ResizeWindowError::Adjustment)?,
    };
    let width = args
        .get('x')
        .map(|text| number(text, WINDOW_MINIMUM, WINDOW_MAXIMUM))
        .transpose()
        .map_err(ResizeWindowError::Width)?;
    let height = args
        .get('y')
        .map(|text| number(text, WINDOW_MINIMUM, WINDOW_MAXIMUM))
        .transpose()
        .map_err(ResizeWindowError::Height)?;
    let edge = if args.has('L') {
        Some(Edge::Left(adjust))
    } else if args.has('R') {
        Some(Edge::Right(adjust))
    } else if args.has('U') {
        Some(Edge::Up(adjust))
    } else if args.has('D') {
        Some(Edge::Down(adjust))
    } else {
        None
    };
    let fit = if args.has('A') {
        Some(Fit::Largest)
    } else if args.has('a') {
        Some(Fit::Smallest)
    } else {
        None
    };
    ctx.window_op(WindowOp::Resize(ResizeWindow {
        session,
        window,
        width,
        height,
        edge,
        fit,
    }));
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::context::SessionInfo;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd::window_op::testing::window_ops;
    use crate::environ::Environ;
    use crate::session::SessionId;
    use crate::window::WindowId;

    /// Runs resize-window on window @2 of session $1.
    fn run(flags: &[(char, Option<&str>)], values: &[&str]) -> Result<Vec<WindowOp>, String> {
        let a = args(flags, values);
        let mut p = parts();
        p.target_session = Some(SessionInfo {
            id: SessionId(1),
            environ: std::rc::Rc::new(Environ::new()),
        });
        p.target_window = Some(WindowId(2));
        let mut c = ctx_with(&a, p, TestHost::default());
        cmd_resize_window_exec(&mut c).map_err(|e| e.to_string())?;
        Ok(window_ops(&mut c))
    }

    fn resize(width: Option<u32>, height: Option<u32>, edge: Option<Edge>, fit: Option<Fit>) -> Vec<WindowOp> {
        vec![WindowOp::Resize(ResizeWindow {
            session: SessionId(1),
            window: WindowId(2),
            width,
            height,
            edge,
            fit,
        })]
    }

    #[test]
    fn reads_sizes_edges_and_fits() {
        assert_eq!(run(&[], &[]), Ok(resize(None, None, None, None)));
        assert_eq!(
            run(&[('x', Some("60")), ('y', Some("20"))], &[]),
            Ok(resize(Some(60), Some(20), None, None))
        );
        assert_eq!(run(&[('L', None)], &[]), Ok(resize(None, None, Some(Edge::Left(1)), None)));
        assert_eq!(
            run(&[('R', None), ('L', None)], &["5"]),
            Ok(resize(None, None, Some(Edge::Left(5)), None))
        );
        assert_eq!(run(&[('D', None)], &["3"]), Ok(resize(None, None, Some(Edge::Down(3)), None)));
        assert_eq!(
            run(&[('a', None), ('A', None)], &[]),
            Ok(resize(None, None, None, Some(Fit::Largest)))
        );
    }

    #[test]
    fn gives_c_errors() {
        assert_eq!(run(&[], &["0"]), Err("adjustment too small".to_string()));
        assert_eq!(run(&[], &["x"]), Err("adjustment invalid".to_string()));
        assert_eq!(run(&[('x', Some("0"))], &[]), Err("width too small".to_string()));
        assert_eq!(run(&[('y', Some("100000"))], &[]), Err("height too large".to_string()));
        assert_eq!(
            run(&[('x', Some("x")), ('y', Some("x"))], &["x"]),
            Err("adjustment invalid".to_string())
        );
    }
}
