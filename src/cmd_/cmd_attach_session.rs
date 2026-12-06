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
use super::*;



pub static CMD_ATTACH_SESSION_ENTRY: cmd_entry = cmd_entry {
    name: "attach-session",
    alias: Some("attach"),

    args: args_parse::new("c:dEf:rt:x", 0, 0, None),
    usage: "[-dErx] [-c working-directory] [-f flags] [-t target-session]",

    flags: cmd_flag::CMD_STARTSERVER.union(cmd_flag::CMD_READONLY),
    exec: CmdExec::Old(cmd_attach_session_exec),
    source: cmd_entry_flag::zeroed(),
    target: cmd_entry_flag::zeroed(),
};

pub unsafe fn cmd_attach_session(
    item: *mut cmdq_item,
    tflag: Option<&str>,
    dflag: bool,
    xflag: bool,
    rflag: bool,
    cflag: *const u8,
    eflag: bool,
    fflag: *const u8,
) -> cmd_retval {
    unsafe {
        let current: *mut cmd_find_state = cmdq_get_current(item);
        let mut target: cmd_find_state = zeroed(); // TODO can be uninit
        let c: *mut client = cmdq_get_client(item);

        let cwd: *mut u8;

        let msgtype: msgtype;

        if (*(&raw mut SESSIONS)).is_empty() {
            cmdq_error!(item, "no sessions");
            return cmd_retval::CMD_RETURN_ERROR;
        }

        if c.is_null() {
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        // A read-only client may not detach or kill others, change the
        // directory, or (below) pick another window or pane (upstream
        // 610bf013, after 3.8).
        let ro = (*c).flags.intersects(client_flag::READONLY);
        if ro && (dflag || xflag || !cflag.is_null()) {
            cmdq_error!(item, "client is read-only");
            return cmd_retval::CMD_RETURN_ERROR;
        }

        if server_client_check_nested(c) {
            cmdq_error!(
                item,
                "sessions should be nested with care, unset $TMUX to force",
            );
            return cmd_retval::CMD_RETURN_ERROR;
        }

        // A target with a window or pane part names a pane, anything
        // else a session.
        let (type_, flags) =
            if tflag.is_some_and(|tflag| tflag.contains([':', '.'])) {
                (cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty())
            } else {
                (
                    cmd_find_type::CMD_FIND_SESSION,
                    cmd_find_flags::CMD_FIND_PREFER_UNATTACHED,
                )
            };
        if cmd_find_target(&raw mut target, item, tflag, type_, flags) != 0 {
            return cmd_retval::CMD_RETURN_ERROR;
        }

        let s = target.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl = target.wl;
        let wp = target.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

        if ro && (wl != (*s).curw_id() || (!wp.is_null() && wp != window_active_pane(window_pane_window(wp)))) {
            cmdq_error!(item, "client is read-only");
            return cmd_retval::CMD_RETURN_ERROR;
        }

        if let Some(wl) = wl.and_then(winlink_get) {
            if !wp.is_null() {
                window_set_active_pane(window_pane_window(wp), wp, 1);
            }
            session_set_current(s, Some(wl.id));
            if !wp.is_null() {
                cmd_find_from_winlink_pane(current, wl, wp, cmd_find_flags::empty());
            } else {
                cmd_find_from_winlink(current, wl, cmd_find_flags::empty());
            }
        }

        if !cflag.is_null() {
            cwd = format_single_bytes(item, cflag, c, s, wl, wp);
            (*s).cwd = Some(path_from_bytes(CStr::from_ptr(cwd.cast()).to_bytes()));
            free_(cwd);
        }
        if !fflag.is_null() {
            server_client_set_flags(c, fflag);
        }
        if rflag {
            // A read-only client may ask for -r again only when it runs as
            // the server's user (3.8).
            if ro && proc_get_peer_uid((*c).peer) != libc::getuid() {
                cmdq_error!(item, "client is read-only");
                return cmd_retval::CMD_RETURN_ERROR;
            }
            (*c).flags |= client_flag::READONLY | client_flag::IGNORESIZE;
        }

        (*c).last_session = (*c).session;
        if !client_get_session(c).is_null() {
            if dflag || xflag {
                if xflag {
                    msgtype = msgtype::MSG_DETACHKILL;
                } else {
                    msgtype = msgtype::MSG_DETACH;
                }
                for c_loop in clients_iter() {
                    {
                        if client_get_session(c_loop) != s || c == c_loop {
                            continue;
                        }
                        server_client_detach(c_loop, msgtype);
                    }
                }
            }
            // A read-only client leaves the session's environment alone.
            if !eflag && !(*c).flags.intersects(client_flag::READONLY) {
                environ_update((*s).options, &(*c).environ, Rc::make_mut(&mut (*s).environ));
            }

            server_client_set_session(c, s);
            if !cmdq_get_flags(item).intersects(cmdq_state_flags::CMDQ_STATE_REPEAT) {
                server_client_set_key_table(c, None);
            }
        } else {
            if let Err(cause) = server_client_open(c) {
                cmdq_error!(item, "open terminal failed: {}", cause);
                return cmd_retval::CMD_RETURN_ERROR;
            }

            if dflag || xflag {
                msgtype = if xflag {
                    msgtype::MSG_DETACHKILL
                } else {
                    msgtype::MSG_DETACH
                };
                for c_loop in clients_iter() {
                    if client_get_session(c_loop) != s || c == c_loop {
                        continue;
                    }
                    server_client_detach(c_loop, msgtype);
                }
            }
            // A read-only client leaves the session's environment alone.
            if !eflag && !(*c).flags.intersects(client_flag::READONLY) {
                environ_update((*s).options, &(*c).environ, Rc::make_mut(&mut (*s).environ));
            }

            server_client_set_session(c, s);
            server_client_set_key_table(c, None);

            if !(*c).flags.intersects(client_flag::CONTROL) {
                proc_send((*c).peer, msgtype::MSG_READY, -1, null_mut(), 0);
            }
            events_fire_client("client-attached", c);
            (*c).flags |= client_flag::ATTACHED;

            if CFG_FINISHED.load(atomic::Ordering::Acquire) {
                cfg_show_causes(s);
            }
        }
        cmd_retval::CMD_RETURN_NORMAL
    }
}

unsafe fn cmd_attach_session_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    unsafe {
        let args = cmd_get_args(self_);

        cmd_attach_session(
            item,
            cstr_to_target(args_get(args, b't')).as_deref(),
            args_has(args, 'd'),
            args_has(args, 'x'),
            args_has(args, 'r'),
            args_get(args, b'c'),
            args_has(args, 'E'),
            args_get(args, b'f'),
        )
    }
}
