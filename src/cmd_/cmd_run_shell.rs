// Copyright (c) 2009 Tiago Cunha <me@tiagocunha.org>
// Copyright (c) 2009 Nicholas Marriott <nicm@openbsd.org>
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
use std::time::Duration;

use crate::libc::{WEXITSTATUS, WIFEXITED, WIFSIGNALED, WTERMSIG, memcpy, strtod};
use crate::*;

pub static CMD_RUN_SHELL_ENTRY: cmd_entry = cmd_entry {
    name: "run-shell",
    alias: Some("run"),

    args: args_parse::new("bd:Ct:Ec:", 0, -1, Some(cmd_run_shell_args_parse)),
    usage: "[-bCE] [-c start-directory] [-d delay] [-t target-pane] [shell-command [argument ...]]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_PANE,
        cmd_find_flags::CMD_FIND_CANFAIL,
    ),

    flags: cmd_flag::empty(),
    exec: CmdExec::Old(cmd_run_shell_exec),
    source: cmd_entry_flag::zeroed(),
};

pub struct cmd_run_shell_data<'a> {
    pub client: Option<ClientId>,
    pub cmd: *mut u8,
    pub state: *mut args_command_state<'a>,
    pub cwd: *mut u8,
    /// The waiting item, continued when the command is done.
    pub item: Option<ItemId>,
    pub s: Option<SessionId>,
    pub wp_id: i32,
    pub timer: Option<TimerHandle>,
    pub flags: job_flag,
}

pub unsafe fn cmd_run_shell_args_parse(args: *mut args, _idx: u32) -> args_parse_type {
    unsafe {
        if args_has(args, 'C') {
            return args_parse_type::ARGS_PARSE_COMMANDS_OR_STRING;
        }
    }

    args_parse_type::ARGS_PARSE_STRING
}

pub unsafe fn cmd_run_shell_print(job: JobId, msg: *const u8) {
    unsafe {
        let cdata: *mut cmd_run_shell_data = job_get_data(job) as *mut cmd_run_shell_data;
        let mut wp = null_mut();
        let mut fs: cmd_find_state = zeroed();

        if (*cdata).wp_id != -1 {
            wp = window_pane_find_by_id((*cdata).wp_id as u32);
        }
        if wp.is_null() {
            let item = waiter_item((*cdata).item);
            if !item.is_null() {
                // Bytes as the program wrote them, as 3.8.
                cmdq_print_bytes(item, CStr::from_ptr(msg.cast()).to_bytes());
                return;
            }
            // Without an item, the active pane of the client's session.
            let c = (*cdata).client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
            if !c.is_null() && !client_get_session(c).is_null() {
                wp = window_active_pane(winlink_window((*client_get_session(c)).curw_id()));
            }
            if wp.is_null() && cmd_find_from_nothing(&raw mut fs, cmd_find_flags::empty()) == 0 {
                wp = fs.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
            }
            if wp.is_null() {
                return;
            }
        }

        let wme = (*wp).modes.first().copied().unwrap_or(null_mut());
        if wme.is_null() || (*wme).mode != &raw const WINDOW_VIEW_MODE {
            window_pane_set_mode(
                wp,
                null_mut(),
                &raw const WINDOW_VIEW_MODE,
                null_mut(),
                null_mut(),
            );
        }
        window_copy_add!(wp, 1, "{}", _s(msg));
    }
}

pub unsafe fn cmd_run_shell_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    let __func__ = c!("cmd_run_shell_exec");
    unsafe {
        let args = cmd_get_args(self_);
        let target = cmdq_get_target(item);
        let c = cmdq_get_client(item);
        let tc = cmdq_get_target_client(item);
        let s = (*target).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wp = (*target).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        let mut d: f64 = 0.0;
        let mut end: *mut u8 = null_mut();
        let wait = !args_has(args, 'b');

        let delay = args_get(args, b'd');
        if !delay.is_null() {
            d = strtod(delay, &raw mut end);
            if *end != b'\0' {
                cmdq_error!(item, "invalid delay time: {}", _s(delay));
                return cmd_retval::CMD_RETURN_ERROR;
            }
        } else if args_count(args) == 0 {
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        let cdata = xcalloc1::<cmd_run_shell_data>() as *mut cmd_run_shell_data;
        std::ptr::write(&raw mut (*cdata).timer, None);
        if !args_has(args, 'C') {
            // The arguments after the command are #{1}, #{2} and so on
            // when it is expanded.
            let cmd = args_string(args, 0);
            if !cmd.is_null() {
                let ft = format_create_from_target(item);
                for i in 1..args_count(args) {
                    format_add_bytes(ft, i.to_string().as_bytes(), CStr::from_ptr(args_string(args, i).cast()).to_bytes());
                }
                (*cdata).cmd = format_expand(ft, cmd);
                format_free(ft);
            }
        } else if args_count(args) != 0 {
            (*cdata).state = args_make_commands_prepare(self_, item, 0, null_mut(), wait, true);
        }
        // -C with a delay and no command waits and runs nothing, where
        // 3.8 stops the server (fatalx in args_make_commands_prepare).

        if args_has(args, 't') && !wp.is_null() {
            (*cdata).wp_id = (*wp).id as i32;
        } else {
            (*cdata).wp_id = -1;
        }

        if wait {
            (*cdata).client = if c.is_null() { None } else { Some((*c).id) };
            (*cdata).item = Some((*item).id);
        } else {
            (*cdata).client = if tc.is_null() { None } else { Some((*tc).id) };
            (*cdata).flags |= job_flag::JOB_NOWAIT;
        }
        if args_has(args, 'E') {
            (*cdata).flags |= job_flag::JOB_SHOWSTDERR;
        }
        if args_has(args, 'c') {
            (*cdata).cwd = format_single_from_target(item, args_get(args, b'c'));
        } else {
            let p = server_client_get_cwd(c, s);
            let pc = std::ffi::CString::new(p.to_string_lossy().as_bytes()).unwrap_or_default();
            (*cdata).cwd = xstrdup(pc.as_ptr().cast()).as_ptr();
        }

        // An ID, not a reference: if the session is killed before the job
        // starts, the job runs without it.
        (*cdata).s = if s.is_null() { None } else { Some(SessionId((*s).id)) };

        let duration = if !delay.is_null() {
            let secs = d as u64;
            let usecs = ((d - secs as f64) * 1_000_000.0) as u64;
            Duration::from_secs(secs) + Duration::from_micros(usecs)
        } else {
            Duration::ZERO
        };
        (*cdata).timer = timer_add(duration, Box::new(move || {
            cmd_run_shell_timer_fire(cdata);
        }));

        if !wait {
            return cmd_retval::CMD_RETURN_NORMAL;
        }
    }
    cmd_retval::CMD_RETURN_WAIT
}

/// Run-shell timer callback: either starts the job or continues the command queue.
unsafe fn cmd_run_shell_timer_fire(cdata: *mut cmd_run_shell_data) {
    unsafe {
        let c = (*cdata).client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let cmd = (*cdata).cmd;
        let item = waiter_item((*cdata).item);
        let mut error = null_mut::<u8>();

        if (*cdata).state.is_null() {
            if cmd.is_null() {
                if !item.is_null() {
                    cmdq_continue((*item).id);
                }
                cmd_run_shell_free(cdata.cast());
                return;
            }
            if job_run(
                cmd,
                0,
                null_mut(),
                None,
                (*cdata).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()),
                (*cdata).cwd,
                None,
                Some(cmd_run_shell_callback),
                Some(cmd_run_shell_free),
                cdata.cast(),
                (*cdata).flags,
                -1,
                -1,
            )
            .is_none()
            {
                // Report the failure and let the queue go on, otherwise a
                // waiting run-shell hangs forever (upstream ec58272b).
                let cmd = _s(cmd);
                if item.is_null() {
                    status_message_set!(c, -1, 1, false, "failed to run command: {}", cmd);
                } else {
                    cmdq_error!(item, "failed to run command: {}", cmd);
                    cmdq_continue((*item).id);
                }
                cmd_run_shell_free(cdata.cast());
            }
            return;
        }

        let cmdlist = args_make_commands((*cdata).state, 0, null_mut(), &raw mut error);
        if cmdlist.is_null() {
            if item.is_null() {
                *error = (*error).to_ascii_uppercase();
                status_message_set!(c, -1, 1, false, "{}", _s(error));
            } else {
                cmdq_error!(item, "{}", _s(error));
            }
            free_(error);
        } else if item.is_null() {
            let new_item = cmdq_get_command(cmdlist, None);
            cmdq_append(c, new_item);
            cmd_list_free(cmdlist);
        } else {
            let new_item = cmdq_get_command(cmdlist, Some(&cmdq_get_state(item)));
            cmdq_insert_after(item, new_item);
            cmd_list_free(cmdlist);
        }

        if !item.is_null() {
            cmdq_continue((*item).id);
        }
        cmd_run_shell_free(cdata.cast());
    }
}

pub unsafe fn cmd_run_shell_callback(job: JobId) {
    unsafe {
        let cdata = job_get_data(job) as *mut cmd_run_shell_data;
        let evb = job_get_input(job);
        let item = waiter_item((*cdata).item);
        let cmd = (*cdata).cmd;
        let mut msg = null_mut();
        let mut retcode: i32;

        let mut line;
        loop {
            line = evbuffer_readln(
                evb,
                null_mut(),
                evbuffer_eol_style::EVBUFFER_EOL_LF,
            );
            if !line.is_null() {
                cmd_run_shell_print(job, line);
                free_(line);
            }
            if line.is_null() {
                break;
            }
        }

        let size = EVBUFFER_LENGTH(evb);
        if size != 0 {
            line = xmalloc(size + 1).cast().as_ptr();
            memcpy(line.cast(), EVBUFFER_DATA(evb).cast(), size);
            *line.add(size) = b'\0';

            cmd_run_shell_print(job, line);

            free_(line);
        }

        let status = job_get_status(job);
        if WIFEXITED(status) {
            retcode = WEXITSTATUS(status);
            if retcode != 0 {
                msg = format_nul!("'{}' returned {}", _s(cmd), retcode);
            }
        } else if WIFSIGNALED(status) {
            retcode = WTERMSIG(status);
            msg = format_nul!("'{}' terminated by signal {}", _s(cmd), retcode);
            retcode += 128;
        } else {
            retcode = 0;
        }
        if !msg.is_null() {
            cmd_run_shell_print(job, msg);
        }
        free_(msg);

        if !item.is_null() {
            if !cmdq_get_client(item).is_null() && client_get_session(cmdq_get_client(item)).is_null() {
                (*cmdq_get_client(item)).retval = retcode;
            }
            cmdq_continue((*item).id);
        }
    }
}

pub unsafe fn cmd_run_shell_free(data: *mut c_void) {
    unsafe {
        let __func__ = c!("cmd_run_shell_free");
        let cdata = data as *mut cmd_run_shell_data;

        std::ptr::drop_in_place(&raw mut (*cdata).timer);
        if !(*cdata).state.is_null() {
            args_make_commands_free((*cdata).state);
        }
        free_((*cdata).cwd);
        free_((*cdata).cmd);
        free_(cdata);
    }
}
