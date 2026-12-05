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
//! Carries out the pane commands' [`PaneOp`] values: the adapter between
//! the converted commands and the C-shaped window, layout and spawn code.

use crate::cmd_::pane_op::PaneOp;
use crate::*;

/// Carries out `op` for the queue item `item`. An error is the
/// command's error, printed by the caller.
///
/// # Safety
///
/// `item` is the live item of the command that recorded `op`.
pub unsafe fn pane_op_apply(item: *mut cmdq_item, op: PaneOp) -> Result<(), String> {
    debug_assert!(!item.is_null(), "pane commands do not run detached");
    unsafe {
        match op {
            PaneOp::Kill(pane) => {
                if let Some(wp) = pane_from_id(pane) {
                    server_kill_pane(wp);
                }
            }
            PaneOp::KillOthers { window, keep } => {
                let Some(w) = window_from_id(window) else {
                    return Ok(());
                };
                server_unzoom_window(w);
                // window_panes copies the IDs: panes are removed as it goes.
                for wp in window_panes(w) {
                    if (*wp).id == keep.0 {
                        continue;
                    }
                    server_client::server_client_remove_pane((*wp).id);
                    layout_close_pane(wp);
                    window_remove_pane(w, wp);
                }
                server_redraw_window(w);
            }
        }
    }
    Ok(())
}
