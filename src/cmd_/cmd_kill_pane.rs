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

use crate::*;

pub static CMD_KILL_PANE_ENTRY: cmd_entry = cmd_entry {
    name: "kill-pane",
    alias: Some("killp"),

    args: args_parse::new("at:", 0, 0, None),
    usage: "[-a] [-t target-client]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: CmdExec::Old(cmd_kill_pane_exec),
    source: cmd_entry_flag::zeroed(),
};

unsafe fn cmd_kill_pane_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    unsafe {
        let args = cmd_get_args(self_);
        let target = cmdq_get_target(item);
        let wl = (*target).wl;
        let wp = (*target).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

        if args_has(args, 'a') {
            server_unzoom_window(winlink_window(wl));
            // Collect first: window_remove_pane removes from the list.
            let panes: Vec<*mut window_pane> = window_panes(winlink_window(wl)).collect();
            for loopwp in panes {
                if loopwp == wp {
                    continue;
                }
                crate::server_client::server_client_remove_pane((*loopwp).id);
                layout_close_pane(loopwp);
                window_remove_pane(winlink_window(wl), loopwp);
            }
            server_redraw_window(winlink_window(wl));
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        server_kill_pane(wp);
        cmd_retval::CMD_RETURN_NORMAL
    }
}
