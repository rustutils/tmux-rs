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
use crate::*;

const NEW_WINDOW_TEMPLATE: *const u8 = c!("#{session_name}:#{window_index}.#{pane_index}");

pub static CMD_NEW_WINDOW_ENTRY: cmd_entry = cmd_entry {
    name: "new-window",
    alias: Some("neww"),

    args: args_parse::new("abc:de:F:kn:PSt:", 0, -1, None),
    usage: "[-abdkPS] [-c start-directory] [-e environment] [-F format] [-n window-name] [-t target-window] [shell-command]",

    target: cmd_entry_flag::new(
        b't',
        cmd_find_type::CMD_FIND_WINDOW,
        cmd_find_flags::CMD_FIND_WINDOW_INDEX,
    ),

    flags: cmd_flag::empty(),
    exec: CmdExec::Old(cmd_new_window_exec),
    source: cmd_entry_flag::zeroed(),
};

unsafe fn cmd_new_window_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    unsafe {
        let args = cmd_get_args(self_);
        let c = cmdq_get_client(item);
        let current = cmdq_get_current(item);
        let target = cmdq_get_target(item);
        let mut sc: spawn_context = zeroed();
        let tc = cmdq_get_target_client(item);
        let s = (*target).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl = (*target).wl;
        let mut new_wl: Option<WinlinkId> = None;
        let mut idx = (*target).idx;
        // before;

        // The name is expanded, checked and cleaned here, as in 3.8, and
        // spawn takes it as it is. The expansion may hold bytes that are
        // not UTF-8, which the check refuses.
        let name = args_get(args, b'n');
        let mut wname: Option<CString> = None;
        if !name.is_null() {
            let expanded = format_single_bytes(item, name, c, s, None, null_mut());
            let bytes = CStr::from_ptr(expanded.cast()).to_bytes().to_vec();
            free_(expanded);
            let Some(cleaned) = clean_name::clean_name(&bytes, false) else {
                cmdq_error!(item, "invalid window name: {}", String::from_utf8_lossy(&bytes));
                return cmd_retval::CMD_RETURN_ERROR;
            };
            // A clean name has no NUL.
            wname = CString::new(cleaned).ok();
        }

        // With -S, select an existing window instead of creating one: the
        // window -t names if there is one there, otherwise the only window
        // named -n. 3.8 expands the cleaned name again to compare it.
        if args_has(args, 'S') && idx != -1 {
            new_wl = winlink_find_by_index((*s).sid(), idx).map(|wl| wl.id);
        } else if args_has(args, 'S')
            && let Some(wname) = wname.as_ref()
        {
            let expanded = format_single_bytes(item, wname.as_ptr().cast(), c, s, None, null_mut());
            let expanded_bytes = CStr::from_ptr(expanded.cast()).to_bytes().to_vec();
            free_(expanded);
            for wl in (*s).windows() {
                if (*winlink_window(wl)).name.as_deref().map(str::as_bytes) != Some(expanded_bytes.as_slice()) {
                    continue;
                }
                if new_wl.is_none() {
                    new_wl = Some(wl.id);
                    continue;
                }
                cmdq_error!(item, "multiple windows named {}", wname.to_string_lossy());
                return cmd_retval::CMD_RETURN_ERROR;
            }
        }

        // Found an existing window to select instead of creating one.
        if new_wl.is_some() {
            if args_has(args, 'd') {
                return cmd_retval::CMD_RETURN_NORMAL;
            }
            if session_set_current(s, new_wl) == 0 {
                server_redraw_session(s);
            }
            if !c.is_null() && !client_get_session(c).is_null() {
                (*winlink_window((*s).curw_id())).latest = client_to_id(c);
            }
            recalculate_sizes();
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        let before = args_has(args, 'b');
        if args_has(args, 'a') || before {
            idx = winlink_shuffle_up(s, wl, before);
            if idx == -1 {
                idx = (*target).idx;
            }
        }

        sc.item = item;
        sc.s = if s.is_null() { None } else { Some(SessionId((*s).id)) };
        sc.tc = client_to_id(tc);

        sc.name = wname.as_ref().map_or(null(), |n| n.as_ptr().cast());
        args_to_vector(args, &raw mut sc.argc, &raw mut sc.argv);
        let mut extra = Environ::new();

        for av in args_flag_values(args, b'e') {
            if let args_value::String { string } = av {
                extra.put(string.as_bytes(), EnvironFlags::empty());
            }
        }
        sc.environ = Some(Box::new(extra));

        sc.idx = idx;
        sc.cwd = args_get_(args, 'c');

        sc.flags = spawn_flags::empty();
        if args_has(args, 'd') {
            sc.flags |= SPAWN_DETACHED;
        }
        if args_has(args, 'k') {
            sc.flags |= SPAWN_KILL;
        }

        let new_wl = match spawn_window(&raw mut sc) {
            Ok(wl) => winlink_of(Some(wl)),
            Err(cause) => {
                cmdq_error!(item, "create window failed: {}", cause);
                if !sc.argv.is_null() {
                    cmd_free_argv(sc.argc, sc.argv);
                }
                return cmd_retval::CMD_RETURN_ERROR;
            }
        };
        if !args_has(args, 'd') || Some(new_wl.id) == (*s).curw_id() {
            cmd_find_from_winlink(current, new_wl, cmd_find_flags::empty());
            server_redraw_session_group(s);
        } else {
            server_status_session_group(s);
        }

        if args_has(args, 'P') {
            let mut template = args_get_(args, 'F');
            if template.is_null() {
                template = NEW_WINDOW_TEMPLATE;
            }
            let cp = format_single_bytes(item, template, tc, s, Some(new_wl.id), window_active_pane(winlink_window(new_wl)));
            cmdq_print_bytes(item, CStr::from_ptr(cp.cast()).to_bytes());
            free_(cp);
        }

        let mut fs: cmd_find_state = zeroed(); //TODO can be uninit
        cmd_find_from_winlink(&raw mut fs, new_wl, cmd_find_flags::empty());
        cmdq_insert_hook!(s, item, &raw mut fs, "after-new-window");

        if !sc.argv.is_null() {
            cmd_free_argv(sc.argc, sc.argv);
        }
        cmd_retval::CMD_RETURN_NORMAL
    }
}
