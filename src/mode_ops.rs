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

use crate::ArgsValue;
use crate::arguments::{Args, args_create, args_free, args_set};
use crate::cmd::cmd_get_args;
use crate::cmd::cmd_queue::{CmdqItem, cmdq_get_event, cmdq_get_target};
use crate::cmd::mode_op::{CopyMode, Mode, ModeOp};
use crate::server_client::{client_from_id, server_client_how_many};
use crate::server_fn::server_redraw_window;
use crate::window::{
    pane_from_id, window_pane_reset_mode_all, window_pane_set_mode, window_pane_set_mode_with,
    window_pane_window,
};
use crate::window_buffer::WINDOW_BUFFER_MODE;
use crate::window_client::WINDOW_CLIENT_MODE;
use crate::window_clock::WINDOW_CLOCK_MODE;
use crate::window_copy::{
    WINDOW_COPY_MODE, window_copy_pagedown, window_copy_pageup, window_copy_set_line_numbers,
    window_copy_start_drag,
};
use crate::window_customize::WINDOW_CUSTOMIZE_MODE;
use crate::window_switch::WINDOW_SWITCH_MODE;
use crate::window_tree::WINDOW_TREE_MODE;

/// Carries out `op` for the command of `item`, whose arguments the
/// mode reads when it starts.
pub unsafe fn mode_op_apply(item: *mut CmdqItem, op: ModeOp) {
    debug_assert!(!item.is_null(), "mode commands do not run detached");
    unsafe {
        match op {
            ModeOp::ResetAll(pane) => {
                if let Some(wp) = pane_from_id(pane) {
                    window_pane_reset_mode_all(wp);
                }
            }
            ModeOp::Enter { pane, mode } => {
                let Some(wp) = pane_from_id(pane) else { return };
                let target = cmdq_get_target(item);
                let args = cmd_get_args((*item).cmd);
                let (mode, target, args) = match mode {
                    Mode::Clock => (&raw const WINDOW_CLOCK_MODE, null_mut(), null_mut()),
                    Mode::Tree => (&raw const WINDOW_TREE_MODE, target, args),
                    Mode::Client => {
                        if server_client_how_many() == 0 {
                            return;
                        }
                        (&raw const WINDOW_CLIENT_MODE, target, args)
                    }
                    Mode::Buffer => (&raw const WINDOW_BUFFER_MODE, target, args),
                    Mode::Customize => (&raw const WINDOW_CUSTOMIZE_MODE, target, args),
                    Mode::Switch => (&raw const WINDOW_SWITCH_MODE, target, args),
                };
                window_pane_set_mode(wp, null_mut(), mode, target, args);
            }
            ModeOp::Copy(copy) => copy_mode(item, copy),
            ModeOp::ClearHistory { pane, hyperlinks } => {
                let Some(wp) = pane_from_id(pane) else { return };
                window_pane_reset_mode_all(wp);
                // A mode started with -k may have killed the pane (3.8
                // goes on with the freed pane).
                let Some(wp) = pane_from_id(pane) else { return };
                (*wp).term.base.grid.clear_history();
                if hyperlinks {
                    (*(*wp).screen).reset_hyperlinks();
                }
                // 3.8 redraws the window, for a client in copy mode
                // before.
                server_redraw_window(window_pane_window(wp));
            }
            ModeOp::FindWindow { pane, zoom, filter } => {
                let Some(wp) = pane_from_id(pane) else { return };
                // The filter is made of the command's arguments, which
                // hold no NUL.
                let filter = CString::new(filter).expect("filter with a NUL");
                let new_args: *mut Args = args_create();
                if zoom {
                    args_set(new_args, b'Z', None, 0);
                }
                args_set(new_args, b'f', Some(ArgsValue::String { string: filter }), 0);
                window_pane_set_mode(wp, null_mut(), &raw const WINDOW_TREE_MODE, cmdq_get_target(item), new_args);
                args_free(new_args);
            }
            ModeOp::Panes(start) => {
                let Some(wp) = pane_from_id(start.pane) else { return };
                let args = cmd_get_args((*item).cmd);
                window_pane_set_mode_with(
                    wp,
                    null_mut(),
                    &raw const crate::window_panes::WINDOW_PANES_MODE,
                    cmdq_get_target(item),
                    args,
                    Some(Box::new(start)),
                );
            }
        }
    }
}

/// copy-mode's steps after the checks.
unsafe fn copy_mode(item: *mut CmdqItem, copy: CopyMode) {
    unsafe {
        let Some(wp) = pane_from_id(copy.pane) else { return };
        let swp = pane_from_id(copy.source).unwrap_or(wp);
        let args = cmd_get_args((*item).cmd);
        let started = window_pane_set_mode(wp, swp, &raw const WINDOW_COPY_MODE, null_mut(), args) == 0;
        // Leaving a mode started with -k may have killed the pane (3.8
        // goes on with the freed pane).
        let Some(wp) = pane_from_id(copy.pane) else { return };
        window_copy_set_line_numbers(wp, copy.line_numbers);
        if started && let Some(c) = copy.drag.and_then(|id| client_from_id(id)) {
            let mut event = cmdq_get_event(item);
            window_copy_start_drag(c, &raw mut event.m);
        }
        if copy.page_up {
            window_copy_pageup(wp, 0);
        }
        if copy.page_down {
            window_copy_pagedown(wp, 0, copy.exit_at_bottom);
        }
    }
}
