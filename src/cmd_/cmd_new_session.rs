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
use crate::libc::{sscanf, tcgetattr};
use crate::*;
use crate::clean_name::clean_name;
use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult};
use crate::options_::*;

const NEW_SESSION_TEMPLATE: *const u8 = c!("#{session_name}:");

pub static CMD_NEW_SESSION_ENTRY: cmd_entry = cmd_entry {
    name: "new-session",
    alias: Some("new"),

    args: args_parse::new("Ac:dDe:EF:f:n:Ps:t:x:Xy:", 0, -1, None),
    usage: "[-AdDEPX] [-c start-directory] [-e environment] [-F format] [-f flags] [-n window-name] [-s session-name] [-t target-session] [-x width] [-y height] [shell-command]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_SESSION,
        cmd_find_flags::CMD_FIND_CANFAIL,
    ),

    flags: cmd_flag::CMD_STARTSERVER,
    exec: CmdExec::Old(cmd_new_session_exec),
    source: cmd_entry_flag::zeroed(),
};

pub static CMD_HAS_SESSION_ENTRY: cmd_entry = cmd_entry {
    name: "has-session",
    alias: Some("has"),

    args: args_parse::new("t:", 0, 0, None),
    usage: "[-t target-session]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_SESSION,
        cmd_find_flags::empty(),
    ),

    flags: cmd_flag::empty(),
    exec: CmdExec::Ctx(cmd_has_session_exec),

    source: cmd_entry_flag::zeroed(),
};

/// C's `cmd_attach_session` for new-session -A, until new-session is
/// converted.
unsafe fn cmd_attach_session(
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

/// has-session: the queue looked the target session up before the
/// command runs and failed it with "can't find session" when there is
/// none, so there is nothing left to do.
fn cmd_has_session_exec(_ctx: &mut CmdCtx<'_>) -> CmdResult {
    Ok(CmdFlow::Done)
}

unsafe fn cmd_new_session_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    let __func__ = c!("cmd_new_session_exec");

    unsafe {
        let args = cmd_get_args(self_);
        let current = cmdq_get_current(item);
        let target = cmdq_get_target(item);
        let c = cmdq_get_client(item);
        let s;
        let as_;
        let mut groupwith = null_mut();
        let oo;
        let mut tio: termios = zeroed();
        let tiop;
        let mut sg: Option<String> = None;
        let group: *const u8;
        let mut tmp: *const u8;
        let mut cwd = null_mut();
        let cp;
        let name;
        let mut prefix = null_mut();
        let mut detached;
        let mut already_attached;
        let mut is_control = false;
        let mut sx = 0u32;
        let mut sy = 0u32;
        let mut dsx;
        let mut dsy;
        let count = args_count(args);
        let mut sc: spawn_context = zeroed();
        let retval;

        'fail: {
            if args_has(args, 't') && (count != 0 || args_has(args, 'n')) {
                cmdq_error!(item, "command or window name given with target");
                return cmd_retval::CMD_RETURN_ERROR;
            }

            // The window name is expanded, checked and cleaned here, as in
            // 3.8, and spawn takes it as it is.
            let mut wname: Option<CString> = None;
            tmp = args_get_(args, 'n');
            if !tmp.is_null() {
                let expanded = format_single_bytes(item, tmp, c, null_mut(), None, null_mut());
                let bytes = CStr::from_ptr(expanded.cast()).to_bytes().to_vec();
                free_(expanded);
                let Some(cleaned) = clean_name(&bytes, false) else {
                    cmdq_error!(item, "invalid window name: {}", String::from_utf8_lossy(&bytes));
                    return cmd_retval::CMD_RETURN_ERROR;
                };
                // A clean name has no NUL.
                wname = CString::new(cleaned).ok();
            }

            let mut newname = None;
            tmp = args_get_(args, 's');
            if !tmp.is_null() {
                name = format_single_bytes(item, tmp, c, null_mut(), None, null_mut());
                let bytes = CStr::from_ptr(name.cast()).to_bytes();
                newname = clean_name(bytes, false);
                if newname.is_none() {
                    cmdq_error!(item, "invalid session name: {}", String::from_utf8_lossy(bytes));
                    free_(name);
                    return cmd_retval::CMD_RETURN_ERROR;
                }
            }
            if args_has(args, 'A') {
                as_ = if let Some(nn) = newname.as_deref() {
                    session_find(nn)
                } else {
                    (*target).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut())
                };
                if !as_.is_null() {
                    retval = cmd_attach_session(
                        item,
                        Some(&(*as_).name),
                        args_has(args, 'D'),
                        args_has(args, 'X'),
                        false,
                        null(),
                        args_has(args, 'E'),
                        args_get(args, b'f'),
                    );
                    return retval;
                }
            }
            if let Some(newname) = newname.as_deref()
                && !session_find(newname).is_null()
            {
                cmdq_error!(item, "duplicate session: {newname}");
                break 'fail;
            }

            // Is this going to be part of a session group?
            group = args_get_(args, 't');
            if !group.is_null() {
                groupwith = (*target).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
                // Group names are checked names, so one that is not UTF-8
                // finds no group.
                let group_bytes = CStr::from_ptr(group.cast()).to_bytes();
                sg = if groupwith.is_null() {
                    std::str::from_utf8(group_bytes)
                        .ok()
                        .filter(|name| session_group_find(name))
                        .map(str::to_string)
                } else {
                    session_group_contains(groupwith)
                };
                if let Some(sg) = &sg {
                    prefix = xstrdup__(sg);
                } else if !groupwith.is_null() {
                    prefix = xstrdup__(&(*groupwith).name);
                } else {
                    let Some(cleaned) = clean_name(group_bytes, false) else {
                        cmdq_error!(
                            item,
                            "invalid session group name: {}",
                            String::from_utf8_lossy(group_bytes)
                        );
                        break 'fail;
                    };
                    prefix = xstrdup__(&cleaned);
                }
            }

            // Set -d if no client.
            detached = args_has(args, 'd');
            if c.is_null() {
                detached = true;
            } else if (*c).flags.intersects(client_flag::CONTROL) {
                is_control = true;
            }

            // Is this client already attached?
            already_attached = false;
            if !c.is_null() && !client_get_session(c).is_null() {
                already_attached = true;
            }

            // Get the new session working directory.
            tmp = args_get_(args, 'c');
            cwd = if !tmp.is_null() {
                format_single_bytes(item, tmp, c, null_mut(), None, null_mut())
            } else {
                {
                    let p = server_client_get_cwd(c, null_mut());
                    let pc = std::ffi::CString::new(p.to_string_lossy().as_bytes()).unwrap_or_default();
                    xstrdup(pc.as_ptr().cast()).as_ptr()
                }
            };

            // If this is a new client, check for nesting and save the termios
            // settings (part of which is used for new windows in this session).
            //
            // tcgetattr() is used rather than using tty.tio since if the client is
            // detached, tty_open won't be called. It must be done before opening
            // the terminal as that calls tcsetattr() to prepare for tmux taking
            // over.
            if !detached
                && !already_attached
                && (*c).fd != -1
                && !(*c).flags.intersects(client_flag::CONTROL)
            {
                if server_client_check_nested(cmdq_get_client(item)) {
                    cmdq_error!(
                        item,
                        "sessions should be nested with care, unset $TMUX to force"
                    );
                    break 'fail;
                }
                if tcgetattr((*c).fd, &raw mut tio) != 0 {
                    fatal("tcgetattr failed");
                }
                tiop = &raw mut tio;
            } else {
                tiop = null_mut();
            }

            // Open the terminal if necessary.
            if !detached
                && !already_attached
                && let Err(cause_msg) = server_client_open(c)
            {
                cmdq_error!(item, "open terminal failed: {}", cause_msg);
                break 'fail;
            }

            // Get default session size.
            dsx = if args_has(args, 'x') {
                tmp = args_get_(args, 'x');
                if streq_(tmp, "-") {
                    if !c.is_null() { (*c).tty.state.sx } else { 80 }
                } else {
                    match strtonum(tmp, 1, u16::MAX) {
                        Ok(n) => u32::from(n),
                        Err(errstr) => {
                            cmdq_error!(item, "width {}", errstr.to_string_lossy());
                            break 'fail;
                        }
                    }
                }
            } else {
                80
            };

            dsy = if args_has(args, 'y') {
                tmp = args_get_(args, 'y');
                if streq_(tmp, "-") {
                    if !c.is_null() { (*c).tty.state.sy } else { 24 }
                } else {
                    match strtonum(tmp, 1, u16::MAX) {
                        Ok(n) => u32::from(n),
                        Err(errstr) => {
                            cmdq_error!(item, "height {}", errstr.to_string_lossy());
                            break 'fail;
                        }
                    }
                }
            } else {
                24
            };

            // sx = 0;
            // sy = 0;
            // Find new session size.
            if !detached && !is_control {
                sx = (*c).tty.state.sx;
                sy = (*c).tty.state.sy;
                if sy > 0 && options_get_number___::<i64>(&*GLOBAL_S_OPTIONS, "status") != 0 {
                    sy -= 1;
                }
            } else {
                tmp = options_get_string_(GLOBAL_S_OPTIONS, "default-size");
                if sscanf(tmp.cast(), c"%ux%u".as_ptr(), &raw mut sx, &raw mut sy) != 2 {
                    sx = dsx;
                    sy = dsy;
                } else {
                    if args_has(args, 'x') {
                        sx = dsx;
                    }
                    if args_has(args, 'y') {
                        sy = dsy;
                    }
                }
            }
            if sx == 0 {
                sx = 1;
            }
            if sy == 0 {
                sy = 1;
            }

            // Create the new session.
            oo = options_create(GLOBAL_S_OPTIONS);
            if args_has(args, 'x') || args_has(args, 'y') {
                if !args_has(args, 'x') {
                    dsx = sx;
                }
                if !args_has(args, 'y') {
                    dsy = sy;
                }
                options_set_string!(oo, "default-size", false, "{dsx}x{dsy}");
            }
            let mut env = Environ::new();
            if !c.is_null() && !args_has(args, 'E') {
                environ_update(GLOBAL_S_OPTIONS, &(*c).environ, &mut env);
            }
            for av in args_flag_values(args, b'e') {
                if let args_value::String { string } = av {
                    env.put(string.as_bytes(), EnvironFlags::empty());
                }
            }
            s = session_create(prefix, newname.as_deref(), cwd, env, oo, tiop);

            // Spawn the initial window.
            sc.item = item;
            sc.s = if s.is_null() { None } else { Some(SessionId((*s).id)) };
            if !detached {
                sc.tc = client_to_id(c);
            }

            sc.name = wname.as_ref().map_or(null(), |n| n.as_ptr().cast());
            args_to_vector(args, &raw mut sc.argc, &raw mut sc.argv);

            sc.idx = -1;
            sc.cwd = args_get_(args, 'c');

            sc.flags = spawn_flags::empty();

            if let Err(cause) = spawn_window(&raw mut sc) {
                session_destroy(s, 0, __func__);
                cmdq_error!(item, "create window failed: {}", cause);
                break 'fail;
            }

            // If a target session is given, this is to be part of a session group,
            // so add it to the group and synchronize.
            if !group.is_null() {
                let sg = match sg {
                    Some(sg) => sg,
                    None if !groupwith.is_null() => {
                        let name = (*groupwith).name.to_string();
                        session_group_add(&name, groupwith);
                        name
                    }
                    None => cstr_to_str(group).to_string(),
                };
                session_group_add(&sg, s);
                session_group_synchronize_to(s);
                session_select(s, (*s).windows()[0].idx);
            }
            events_fire_session("session-created", s);

            // Set the client to the new session. If a command client exists, it is
            // taking this session and needs to get MSG_READY and stay around.
            if !detached {
                if args_has(args, 'f') {
                    server_client_set_flags(c, args_get_(args, 'f'));
                }
                if !already_attached {
                    if !(*c).flags.intersects(client_flag::CONTROL) {
                        proc_send((*c).peer, msgtype::MSG_READY, -1, null(), 0);
                    }
                } else if !client_get_session(c).is_null() {
                    (*c).last_session = (*c).session;
                }
                server_client_set_session(c, s);
                if !cmdq_get_flags(item).intersects(cmdq_state_flags::CMDQ_STATE_REPEAT) {
                    server_client_set_key_table(c, None);
                }
            }

            // Print if requested.
            if args_has(args, 'P') {
                let mut template: *const u8 = args_get_(args, 'F');
                if template.is_null() {
                    template = NEW_SESSION_TEMPLATE;
                }
                cp = format_single_bytes(item, template, c, s, (*s).curw_id(), null_mut());
                cmdq_print_bytes(item, CStr::from_ptr(cp.cast()).to_bytes());
                free_(cp);
            }

            if !detached {
                (*c).flags |= client_flag::ATTACHED;
            }
            if !args_has(args, 'd') {
                cmd_find_from_session(current, s, cmd_find_flags::empty());
            }

            let mut fs: MaybeUninit<cmd_find_state> = MaybeUninit::<cmd_find_state>::uninit(); //TODO use uninit;
            cmd_find_from_session(fs.as_mut_ptr(), s, cmd_find_flags::empty());
            cmdq_insert_hook!(s, item, fs.as_mut_ptr(), "after-new-session");

            if CFG_FINISHED.load(atomic::Ordering::Acquire) {
                cfg_show_causes(s);
            }

            if !sc.argv.is_null() {
                cmd_free_argv(sc.argc, sc.argv);
            }
            free_(cwd);
            drop(newname);
            free_(prefix);
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        // fail:
        if !sc.argv.is_null() {
            cmd_free_argv(sc.argc, sc.argv);
        }

        free_(cwd);
        // newname = None;
        free_(prefix);
        cmd_retval::CMD_RETURN_ERROR
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_::context::testing::{args, ctx, parts};

    #[test]
    fn has_session_succeeds_and_changes_nothing() {
        let a = args(&[], &[]);
        let mut c = ctx(&a, parts());
        assert!(matches!(cmd_has_session_exec(&mut c), Ok(CmdFlow::Done)));
        assert!(c.take_effects().is_empty());
    }
}
