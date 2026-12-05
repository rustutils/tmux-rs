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
use crate::libc::strcspn;
use crate::*;

pub static CMD_SWITCH_CLIENT_ENTRY: cmd_entry = cmd_entry {
    name: "switch-client",
    alias: Some("switchc"),

    args: args_parse::new("lc:EFnO:pt:rT:Z", 0, 0, None),
    usage: "[-ElnprZ] [-c target-client] [-t target-session] [-T key-table] [-O order]",

    flags: cmd_flag::CMD_READONLY.union(cmd_flag::CMD_CLIENT_CFLAG),
    exec: CmdExec::Old(cmd_switch_client_exec),
    source: cmd_entry_flag::zeroed(),
    target: cmd_entry_flag::zeroed(),
};

unsafe fn cmd_switch_client_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    unsafe {
        let args = cmd_get_args(self_);
        let current = cmdq_get_current(item);
        let mut target: cmd_find_state = zeroed(); // TODO use uninit
        let tflag = args_get_(args, 't');
        let tc = cmdq_get_target_client(item);
        let c = cmdq_get_client(item);
        // A read-only client switches only itself, and only between
        // sessions (upstream 610bf013, after 3.8).
        let ro = !c.is_null() && (*c).flags.intersects(client_flag::READONLY);
        if ro && c != tc {
            cmdq_error!(item, "client is read-only");
            return cmd_retval::CMD_RETURN_ERROR;
        }

        let type_: cmd_find_type;
        let flags: cmd_find_flags;
        // A target with a window or pane part, or the mouse target "=",
        // selects a pane, so a click on the status line picks a window.
        if !tflag.is_null()
            && (*tflag.add(strcspn(tflag, c!(":.%"))) != b'\0' || cstr_to_target(tflag).as_deref() == Some("="))
        {
            type_ = cmd_find_type::CMD_FIND_PANE;
            flags = cmd_find_flags::empty();
        } else {
            type_ = cmd_find_type::CMD_FIND_SESSION;
            flags = cmd_find_flags::CMD_FIND_PREFER_UNATTACHED;
        }
        if cmd_find_target(&raw mut target, item, cstr_to_target(tflag).as_deref(), type_, flags) != 0 {
            return cmd_retval::CMD_RETURN_ERROR;
        }
        let mut s = target.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl = target.wl;
        let wp = target.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

        if ro && (wl != (*s).curw_id() || (!wp.is_null() && wp != window_active_pane(window_pane_window(wp)))) {
            cmdq_error!(item, "client is read-only");
            return cmd_retval::CMD_RETURN_ERROR;
        }

        if args_has(args, 'r') {
            // Only a client of the server's user may make a read-only
            // client writable (3.8). Without a client the command comes
            // from the server itself (a configuration file), where 3.8
            // would read a null client.
            if (*tc).flags.intersects(client_flag::READONLY) {
                let uid = if c.is_null() { libc::getuid() } else { proc_get_peer_uid((*c).peer) };
                if uid != libc::getuid() {
                    cmdq_error!(item, "client is read-only");
                    return cmd_retval::CMD_RETURN_ERROR;
                }
            }
            if (*tc).flags.intersects(client_flag::READONLY) {
                (*tc).flags &= !(client_flag::READONLY | client_flag::IGNORESIZE);
            } else {
                (*tc).flags |= client_flag::READONLY | client_flag::IGNORESIZE;
            }
        }

        let tablename = args_get_(args, 'T');
        if !tablename.is_null() {
            let name = CStr::from_ptr(tablename.cast()).to_bytes();
            if !key_bindings_has_table(name) {
                cmdq_error!(item, "table {} doesn't exist", _s(tablename));
                return cmd_retval::CMD_RETURN_ERROR;
            }
            // As C, the table's activity time is not touched.
            (*tc).keys.table = KeyTableRef::get_or_create(name);
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        // -r also reverses the order, as in C.
        let criteria = match args_sort_criteria(args) {
            Ok(criteria) => criteria,
            Err(e) => {
                cmdq_error!(item, "{e}");
                return cmd_retval::CMD_RETURN_ERROR;
            }
        };

        if args_has(args, 'n') {
            s = session_next_session(client_get_session(tc), &criteria);
            if s.is_null() {
                cmdq_error!(item, "can't find next session");
                return cmd_retval::CMD_RETURN_ERROR;
            }
        } else if args_has(args, 'p') {
            s = session_previous_session(client_get_session(tc), &criteria);
            if s.is_null() {
                cmdq_error!(item, "can't find previous session");
                return cmd_retval::CMD_RETURN_ERROR;
            }
        } else if args_has(args, 'l') {
            if !client_get_last_session(tc).is_null() && session_alive(client_get_last_session(tc)) {
                s = client_get_last_session(tc);
            } else {
                s = null_mut();
            }
            if s.is_null() {
                cmdq_error!(item, "can't find last session");
                return cmd_retval::CMD_RETURN_ERROR;
            }
        } else {
            if cmdq_get_client(item).is_null() {
                return cmd_retval::CMD_RETURN_NORMAL;
            }
            if wl.is_some() && !wp.is_null() && wp != window_active_pane(winlink_window(wl)) {
                let w = winlink_window(wl);
                if window_push_zoom(w, false, args_has(args, 'Z')) {
                    server_redraw_window(w);
                }
                window_redraw_active_switch(w, wp);
                window_set_active_pane(w, wp, 1);
                if window_pop_zoom(w) {
                    server_redraw_window(w);
                }
            }
            if wl.is_some() {
                session_set_current(s, wl);
                cmd_find_from_session(current, s, cmd_find_flags::empty());
            }
        }

        if !args_has(args, 'E') && !(*tc).flags.intersects(client_flag::READONLY) {
            environ_update((*s).options, &(*tc).environ, Rc::make_mut(&mut (*s).environ));
        }

        server_client_set_session(tc, s);
        if !cmdq_get_flags(item).intersects(cmdq_state_flags::CMDQ_STATE_REPEAT) {
            server_client_set_key_table(tc, None);
        }

        cmd_retval::CMD_RETURN_NORMAL
    }
}
