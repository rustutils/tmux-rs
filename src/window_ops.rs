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
//! Carries out the window commands' [`WindowOp`] values: the adapter
//! between the converted commands and the C-shaped session, winlink,
//! window, layout and spawn code.

use std::ffi::CString;

use crate::cmd_::window_op::WindowOp;
use crate::options_::*;
use crate::*;

/// Carries out `op` for the queue item `item`. An error is the
/// command's error, printed by the caller, or a
/// [`QuietError`](crate::cmd_::context::QuietError) where C fails
/// without a message.
///
/// # Safety
///
/// `item` is the live item of the command that recorded `op`.
pub unsafe fn window_op_apply(item: *mut cmdq_item, op: WindowOp) -> Result<(), Box<dyn std::error::Error>> {
    debug_assert!(!item.is_null(), "window commands do not run detached");
    unsafe {
        match op {
            WindowOp::Rename { window, name } => {
                let Some(w) = window_from_id(window) else {
                    return Ok(());
                };
                // Names come from C strings and hold no NUL.
                let name = CString::new(name).expect("name with a NUL");
                window_set_name(w, name.as_ptr().cast(), false);
                options_set_number((*w).options, "automatic-rename", 0);
                server_redraw_window_borders(w);
                server_status_window(w);
            }
        }
        Ok(())
    }
}
