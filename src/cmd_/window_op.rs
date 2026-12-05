// Copyright (c) 2009 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! What the window commands change, as values (run 48, F8 part 6). A
//! command decides and records a [`WindowOp`] with `CmdCtx::window_op`.
//! `src/window_ops.rs` carries it out once the command returns, in the
//! order C does the steps, and returns C's error when a step fails
//! after others were done.

#![forbid(unsafe_code)]

use crate::WindowId;

/// A change to windows that a window command makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowOp {
    /// Give a window a name and turn automatic-rename off for it
    /// (rename-window).
    Rename { window: WindowId, name: Vec<u8> },
}
