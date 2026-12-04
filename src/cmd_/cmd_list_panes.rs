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

pub static CMD_LIST_PANES_ENTRY: cmd_entry = cmd_entry {
    name: "list-panes",
    alias: Some("lsp"),

    args: args_parse::new("aF:f:O:rst:", 0, 0, None),
    usage: "[-asr] [-F format] [-f filter] [-O order][-t target-window]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_WINDOW,
        cmd_find_flags::empty(),
    ),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: CmdExec::Old(cmd_list_panes_exec),
    source: cmd_entry_flag::zeroed(),
};

unsafe fn cmd_list_panes_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    unsafe {
        let args = cmd_get_args(self_);
        let target = cmdq_get_target(item);
        let s = (*target).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl = (*target).wl;

        if let Err(e) = args_sort_criteria(args) {
            cmdq_error!(item, "{e}");
            return cmd_retval::CMD_RETURN_ERROR;
        }

        if args_has(args, 'a') {
            cmd_list_panes_server(self_, item);
        } else if args_has(args, 's') {
            cmd_list_panes_session(self_, s, item, 1);
        } else {
            cmd_list_panes_window(self_, s, wl, item, 0);
        }

        cmd_retval::CMD_RETURN_NORMAL
    }
}

unsafe fn cmd_list_panes_server(self_: *mut cmd, item: *mut cmdq_item) {
    unsafe {
        for s in sessions_iter() {
            cmd_list_panes_session(self_, s, item, 2);
        }
    }
}

unsafe fn cmd_list_panes_session(
    self_: *mut cmd,
    s: *mut session,
    item: *mut cmdq_item,
    type_: i32,
) {
    unsafe {
        for wl in (*s).windows() {
            cmd_list_panes_window(self_, s, Some(wl.id), item, type_);
        }
    }
}

unsafe fn cmd_list_panes_window(
    self_: *mut cmd,
    s: *mut session,
    wl: Option<WinlinkId>,
    item: *mut cmdq_item,
    type_: i32,
) {
    unsafe {
        let args = cmd_get_args(self_);

        let mut template = args_get_(args, 'F');
        if template.is_null() {
            match type_ {
                0 => {
                    template = cstring_concat!(
                        "#{pane_index}: ",
                        "[#{pane_width}x#{pane_height}",
                        "#{?pane_floating_flag, ",
                        "#{pane_x}#,#{pane_y}#,#{pane_z}}] [history ",
                        "#{history_size}/#{history_limit}, ",
                        "#{history_bytes} bytes] #{pane_id}",
                        "#{?pane_active, (active),}#{?pane_dead, (dead),}"
                    )
                    .as_ptr()
                    .cast();
                }
                1 => {
                    template = cstring_concat!(
                        "#{window_index}.#{pane_index}: ",
                        "[#{pane_width}x#{pane_height}",
                        "#{?pane_floating_flag, ",
                        "#{pane_x}#,#{pane_y}#,#{pane_z}}] [history ",
                        "#{history_size}/#{history_limit}, ",
                        "#{history_bytes} bytes] #{pane_id}",
                        "#{?pane_active, (active),}#{?pane_dead, (dead),}"
                    )
                    .as_ptr()
                    .cast();
                }
                2 => {
                    template = cstring_concat!(
                        "#{session_name}:#{window_index}.",
                        "#{pane_index}: [#{pane_width}x#{pane_height}",
                        "#{?pane_floating_flag, ",
                        "#{pane_x}#,#{pane_y}#,#{pane_z}}] [history ",
                        "#{history_size}/#{history_limit}, ",
                        "#{history_bytes} bytes] #{pane_id}",
                        "#{?pane_active, (active),}#{?pane_dead, (dead),}"
                    )
                    .as_ptr()
                    .cast();
                }
                _ => (),
            }
        }
        let filter = args_get_(args, 'f');

        // The order was checked in cmd_list_panes_exec.
        let criteria = args_sort_criteria(args).unwrap_or_default();
        let w = winlink_window(wl);
        if w.is_null() {
            return;
        }
        let l = sort_get_panes_window(w, &criteria);
        let n = l.len();
        let c = cmdq_get_client(item);
        for wp in l {
            let ft = format_create(
                cmdq_get_client(item),
                item,
                FORMAT_NONE,
                format_flags::empty(),
            );
            // C sets line to the number of panes, not the line number.
            format_add!(ft, "line", "{n}");
            format_defaults(ft, c, NonNull::new(s), wl, NonNull::new(wp));

            let flag;
            if !filter.is_null() {
                let expanded = format_expand(ft, filter);
                flag = format_true(expanded);
                free_(expanded);
            } else {
                flag = true;
            }
            if flag {
                let line = format_expand(ft, template);
                cmdq_print_bytes(item, CStr::from_ptr(line.cast()).to_bytes());
                free_(line);
            }

            format_free(ft);
        }
    }
}
