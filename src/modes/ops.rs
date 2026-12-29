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
//! Carries out what the mode commands decided (run 50, F8 part 8): the
//! C-shaped steps of copy-mode, clock-mode, find-window, the choose
//! commands and clear-history,
//! moved here from the command files as they were, in C's order.

use std::ffi::CString;
use std::ptr::null_mut;

use crate::arguments::{Args, ArgsValue, args_set};
use crate::cmd::cmd_get_args;
use crate::cmd::mode_op::{CopyMode, Mode, ModeOp};
use crate::cmd::queue::{CmdqItem, cmdq_get_event, cmdq_get_target};
use crate::modes::buffer::WINDOW_BUFFER_MODE;
use crate::modes::client::WINDOW_CLIENT_MODE;
use crate::modes::clock::WINDOW_CLOCK_MODE;
use crate::modes::copy::{
    WINDOW_COPY_MODE, window_copy_pagedown, window_copy_pageup, window_copy_set_line_numbers,
    window_copy_start_drag,
};
use crate::modes::customize::WINDOW_CUSTOMIZE_MODE;
use crate::modes::panes::WINDOW_PANES_MODE;
use crate::modes::switch::WINDOW_SWITCH_MODE;
use crate::modes::tree::WINDOW_TREE_MODE;
use crate::server::client::server_client_how_many;
use crate::server::fns::server_redraw_window;
use crate::window::{WindowPane, pane_screen, pane_window_id, window_pane_reset_mode_all, window_pane_set_mode, window_pane_set_mode_with};
use crate::server::state::{pane_exists, with_pane_mut};

/// Carries out `op` for the command of `item`, whose arguments the
/// mode reads when it starts.
pub unsafe fn mode_op_apply(item: *mut CmdqItem, op: ModeOp) {
    debug_assert!(!item.is_null(), "mode commands do not run detached");
    unsafe {
        match op {
            ModeOp::ResetAll(pane) => {
                if let Some(wp) = Some(pane).filter(|&id| pane_exists(id)) {
                    window_pane_reset_mode_all(wp);
                }
            }
            ModeOp::Enter { pane, mode } => {
                let Some(wp) = Some(pane).filter(|&id| pane_exists(id)) else { return };
                let target = cmdq_get_target(item);
                let args = Some(cmd_get_args((*item).cmd));
                let (mode, target, args) = match mode {
                    Mode::Clock => (&WINDOW_CLOCK_MODE, null_mut(), None),
                    Mode::Tree => (&WINDOW_TREE_MODE, target, args),
                    Mode::Client => {
                        if server_client_how_many() == 0 {
                            return;
                        }
                        (&WINDOW_CLIENT_MODE, target, args)
                    }
                    Mode::Buffer => (&WINDOW_BUFFER_MODE, target, args),
                    Mode::Customize => (&WINDOW_CUSTOMIZE_MODE, target, args),
                    Mode::Switch => (&WINDOW_SWITCH_MODE, target, args),
                };
                window_pane_set_mode(wp, None, mode, target, args);
            }
            ModeOp::Copy(copy) => copy_mode(item, copy),
            ModeOp::ClearHistory { pane, hyperlinks } => {
                let Some(wp) = Some(pane).filter(|&id| pane_exists(id)) else { return };
                window_pane_reset_mode_all(wp);
                // A mode started with -k may have killed the pane (3.8
                // goes on with the freed pane).
                let Some(wp) = Some(pane).filter(|&id| pane_exists(id)) else { return };
                if let Some(base) = pane_screen(wp) {
                    base.borrow_mut().grid.clear_history();
                }
                if hyperlinks
                    && let Some(shown) = with_pane_mut(wp, WindowPane::active_screen_mut)
                {
                    // The screen the pane shows is valid while the pane
                    // is, and nothing else holds it here.
                    (*shown).reset_hyperlinks();
                }
                // 3.8 redraws the window, for a client in copy mode
                // before.
                server_redraw_window(pane_window_id(wp));
            }
            ModeOp::FindWindow { pane, zoom, filter } => {
                let Some(wp) = Some(pane).filter(|&id| pane_exists(id)) else { return };
                // The filter is made of the command's arguments, which
                // hold no NUL.
                let filter = CString::new(filter).expect("filter with a NUL");
                let mut new_args = Args::new();
                if zoom {
                    args_set(&mut new_args, b'Z', None, 0);
                }
                args_set(&mut new_args, b'f', Some(ArgsValue::String { string: filter }), 0);
                window_pane_set_mode(wp, None, &WINDOW_TREE_MODE, cmdq_get_target(item), Some(&new_args));
            }
            ModeOp::Panes(start) => {
                let Some(wp) = Some(start.pane).filter(|&id| pane_exists(id)) else { return };
                let args = cmd_get_args((*item).cmd);
                window_pane_set_mode_with(
                    wp,
                    None,
                    &WINDOW_PANES_MODE,
                    cmdq_get_target(item),
                    Some(args),
                    Some(Box::new(start)),
                );
            }
        }
    }
}

/// copy-mode's steps after the checks.
unsafe fn copy_mode(item: *mut CmdqItem, copy: CopyMode) {
    unsafe {
        let Some(wp) = Some(copy.pane).filter(|&id| pane_exists(id)) else { return };
        let swp = Some(copy.source).filter(|&id| pane_exists(id)).unwrap_or(wp);
        let args = cmd_get_args((*item).cmd);
        let started = window_pane_set_mode(wp, Some(swp), &WINDOW_COPY_MODE, null_mut(), Some(args)) == 0;
        // Leaving a mode started with -k may have killed the pane (3.8
        // goes on with the freed pane).
        let Some(wp) = Some(copy.pane).filter(|&id| pane_exists(id)) else { return };
        window_copy_set_line_numbers(wp, copy.line_numbers);
        if started && copy.drag.is_some() {
            window_copy_start_drag(copy.drag, &cmdq_get_event(item).m);
        }
        if copy.page_up {
            window_copy_pageup(wp, 0);
        }
        if copy.page_down {
            window_copy_pagedown(wp, 0, copy.exit_at_bottom);
        }
    }
}
