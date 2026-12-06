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
//! display-panes: starts panes-mode (`src/window_panes/mod.rs`) in the
//! target pane, as 3.8 does through choose-tree's exec. What 3.8's
//! mode init reads from the queue item is worked out here and passed to
//! the mode as a `PanesStart`.

use crate::arguments::CommandsState;
use crate::cmd_::context::CmdArgs;
use crate::cmd_::wait::PreparedCommands;
use crate::options_::options_get_number___;
use crate::window_panes::{PanesStart, WINDOW_PANES_MODE};
use crate::*;

pub static CMD_DISPLAY_PANES_ENTRY: cmd_entry = cmd_entry {
    name: "display-panes",
    alias: Some("displayp"),

    args: args_parse::new("d:kNs:t:Z", 0, 1, Some(cmd_display_panes_args_parse)),
    usage: "[-kNZ] [-d duration] [-s source-window] [-t target-pane] [template]",

    source: cmd_entry_flag::new(b's', cmd_find_type::CMD_FIND_WINDOW, cmd_find_flags::empty()),
    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: CmdExec::Old(cmd_display_panes_exec),
};

fn cmd_display_panes_args_parse(_: CmdArgs<'_>, _: u32) -> args_parse_type {
    args_parse_type::ARGS_PARSE_COMMANDS_OR_STRING
}

/// Starts panes-mode in the target pane. A bad -d is an error that does
/// not fail the command, as in 3.8, where the mode's init prints it and
/// the exec goes on.
unsafe fn cmd_display_panes_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    unsafe {
        let args = cmd_get_args(self_);
        let target = cmdq_get_target(item);
        let source = cmdq_get_source(item);
        let wp = (*target).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        if wp.is_null() {
            return cmd_retval::CMD_RETURN_NORMAL;
        }
        let w = window_pane_window(wp);

        let delay = if !args_has(args, 'd') {
            options_get_number___::<u32>(&*(*w).options, "display-panes-time")
        } else {
            match args_strtonum(args, b'd', 0, u32::MAX as i64) {
                Ok(delay) => delay as u32,
                Err(cause) => {
                    cmdq_error!(item, "delay {}", cause);
                    return cmd_retval::CMD_RETURN_NORMAL;
                }
            }
        };

        let state = args_make_commands_prepare(self_, item, 0, c!("select-pane -t \"%%%\""), false, false);
        let template = PreparedCommands::new(CommandsState::from_raw(state.cast()));
        let from = if args_has(args, 's') { source } else { target };
        let start = PanesStart {
            session: (*target).s.and_then(|id| session_from_id(id)).map(|s| SessionId((*s).id)),
            source_session: (*from).s,
            source_window: (*from).w.unwrap_or(WindowId((*w).id)),
            delay,
            ignore_keys: args_has(args, 'N'),
            zoom: !args_has(args, 'Z'),
            template,
        };
        window_pane_set_mode_with(wp, null_mut(), &raw const WINDOW_PANES_MODE, target, args, Some(Box::new(start)));
        cmd_retval::CMD_RETURN_NORMAL
    }
}
