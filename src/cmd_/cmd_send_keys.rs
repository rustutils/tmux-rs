// Copyright (c) 2008 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use crate::libc::strtol;
use crate::*;
use crate::key_bytes::KeyBytes;
use crate::options_::*;

pub static CMD_SEND_KEYS_ENTRY: cmd_entry = cmd_entry {
    name: "send-keys",
    alias: Some("send"),

    args: args_parse::new("c:FHKlMN:Rt:X", 0, -1, None),
    usage: "[-FHKlMRX] [-c target-client] [-N repeat-count] [-t target-pane] [key ...]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),

    flags: cmd_flag::CMD_AFTERHOOK
        .union(cmd_flag::CMD_CLIENT_CFLAG)
        .union(cmd_flag::CMD_CLIENT_CANFAIL)
        .union(cmd_flag::CMD_READONLY),
    exec: CmdExec::Old(cmd_send_keys_exec),

    source: cmd_entry_flag::zeroed(),
};

pub static CMD_SEND_PREFIX_ENTRY: cmd_entry = cmd_entry {
    name: "send-prefix",
    alias: None,

    args: args_parse::new("2t:", 0, 0, None),
    usage: "[-2] [-t target-pane]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: CmdExec::Old(cmd_send_keys_exec),
    source: cmd_entry_flag::zeroed(),
};

pub unsafe fn cmd_send_keys_inject_key(
    item: *mut cmdq_item,
    mut after: *mut cmdq_item,
    args: *mut args,
    key: key_code,
) -> *mut cmdq_item {
    unsafe {
        let target = cmdq_get_target(item);
        let tc = cmdq_get_target_client(item);
        let s = (*target).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl = (*target).wl;
        let wp = (*target).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

        if args_has(args, 'K') {
            if tc.is_null() {
                return item;
            }
            let event = key_event::new(key | KEYC_SENT);
            // Queue the key after the previous one, so keys and the
            // commands they run happen in order (upstream b6be437b).
            if after.is_null() {
                server_client_handle_key(tc, event, KeyBytes::default());
            } else if let Some(new_after) = server_client_handle_key_after(tc, event, after) {
                return new_after;
            }
            return item;
        }

        let wme = (*wp).modes.first().copied().unwrap_or(null_mut());
        if wme.is_null() || (*(*wme).mode).key_table.is_none() {
            if window_pane_key(wp, tc, s, wl, key, null_mut()) != 0 {
                return null_mut();
            }
            return item;
        }

        let name = (*(*wme).mode).key_table.unwrap()(wme);
        let table = KeyTableRef::get_or_create(CStr::from_ptr(name.cast()).to_bytes());
        if let Some(bd) = key_bindings_get(&table, key) {
            after = key_bindings_dispatch(&bd, after, tc, null_mut(), target);
        }
        after
    }
}

pub unsafe fn cmd_send_keys_inject_string(
    item: *mut cmdq_item,
    mut after: *mut cmdq_item,
    args: *mut args,
    i: i32,
) -> *mut cmdq_item {
    unsafe {
        let s = args_string(args, i as u32);
        let ud: *mut Utf8Data;
        let mut loop_: *mut Utf8Data;
        let mut key: key_code;
        let mut endptr: *mut u8 = null_mut();

        if args_has(args, 'H') {
            let n = strtol(s, &raw mut endptr, 16);
            if *s == b'\0' || !(0..=0xff).contains(&n) || *endptr != b'\0' {
                return item;
            }
            return cmd_send_keys_inject_key(item, after, args, KEYC_LITERAL | n as u64);
        }

        let mut literal = args_has(args, 'l');
        if !literal {
            key = key_string_lookup_string(s);
            if key != KEYC_NONE && key != KEYC_UNKNOWN {
                after = cmd_send_keys_inject_key(item, after, args, key);
                if !after.is_null() {
                    return after;
                }
            }
            literal = true;
        }
        if literal {
            ud = utf8_fromcstr(s);
            loop_ = ud;
            while (*loop_).size != 0 {
                if (*loop_).size == 1 && (*loop_).data[0] <= 0x7f {
                    key = (*loop_).data[0] as _;
                } else {
                    match (*loop_).encode() {
                        Ok(uc_val) => key = uc_val as _,
                        Err(_) => {
                            loop_ = loop_.add(1);
                            continue;
                        }
                    }
                }
                after = cmd_send_keys_inject_key(item, after, args, key);
                loop_ = loop_.add(1);
            }
            free_(ud);
        }
        after
    }
}

pub unsafe fn cmd_send_keys_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    unsafe {
        let args = cmd_get_args(self_);
        let target = cmdq_get_target(item);
        let tc = cmdq_get_target_client(item);
        let mut s = (*target).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl = (*target).wl;
        let mut wp = (*target).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        let event = cmdq_get_event(item);
        let mut m = &raw mut (*event).m;
        let wme = (*wp).modes.first().copied().unwrap_or(null_mut());
        let mut after: *mut cmdq_item = item;
        let mut np: u32 = 1;
        let count = args_count(args);

        // The client that ran the command is checked, not the client it
        // targets (upstream 90ac7184, after 3.8). A read-only client may
        // only send mode commands (-X), which check for themselves which
        // are allowed, and only to itself. Commands in the global queue
        // (hooks, the configuration) are not the client's.
        let c = cmdq_get_client(item);
        let xflag = args_has(args, 'X');
        if !c.is_null()
            && (*c).flags.intersects(client_flag::READONLY)
            && cmdq_running(null_mut()) != item
            && (c != tc || !xflag)
        {
            cmdq_error!(item, "client is read-only");
            return cmd_retval::CMD_RETURN_ERROR;
        }
        // Keys sent to a read-only client as if typed there (-K).
        if !xflag
            && !args_has(args, 'M')
            && args_has(args, 'K')
            && !tc.is_null()
            && (*tc).flags.intersects(client_flag::READONLY)
        {
            cmdq_error!(item, "client is read-only");
            return cmd_retval::CMD_RETURN_ERROR;
        }

        if args_has(args, 'N') {
            np = match args_strtonum_and_expand(args, b'N', 1, u32::MAX as i64, item) {
                Ok(v) => v as u32,
                Err(cause) => {
                    cmdq_error!(item, "repeat count {}", cause);
                    return cmd_retval::CMD_RETURN_ERROR;
                }
            };
            if !wme.is_null() && (args_has(args, 'X') || count == 0) {
                if (*(*wme).mode).command.is_none() {
                    cmdq_error!(item, "not in a mode");
                    return cmd_retval::CMD_RETURN_ERROR;
                }
                (*wme).prefix = np;
            }
        }

        if args_has(args, 'X') {
            if wme.is_null() || (*(*wme).mode).command.is_none() {
                cmdq_error!(item, "not in a mode");
                return cmd_retval::CMD_RETURN_ERROR;
            }
            if !(*m).valid {
                m = null_mut();
            }
            (*(*wme).mode).command.unwrap()(NonNull::new_unchecked(wme), tc, s, wl, args, m);
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        if args_has(args, 'M') {
            wp = transmute_ptr(cmd_mouse_pane(&*m, &raw mut s, null_mut()));
            if wp.is_null() {
                cmdq_error!(item, "no mouse target");
                return cmd_retval::CMD_RETURN_ERROR;
            }
            window_pane_key(wp, tc, s, wl, (*m).key, m);
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        if std::ptr::eq(cmd_get_entry(self_), &CMD_SEND_PREFIX_ENTRY) {
            let key = if args_has(args, '2') {
                options_get_number___::<u64>(&*(*s).options, "prefix2")
            } else {
                options_get_number___::<u64>(&*(*s).options, "prefix")
            };
            cmd_send_keys_inject_key(item, item, args, key);
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        if args_has(args, 'R') {
            colour_palette_clear(Some(&mut (*wp).term.palette));
            input_reset_pane(wp, true);
            (*wp).flags |= window_pane_flags::PANE_STYLECHANGED
                | window_pane_flags::PANE_THEMECHANGED
                | window_pane_flags::PANE_REDRAW;
        }

        if count == 0 {
            if args_has(args, 'N') || args_has(args, 'R') {
                return cmd_retval::CMD_RETURN_NORMAL;
            }
            after = if args_has(args, 'K') { item } else { null_mut() };
            while np != 0 {
                after = cmd_send_keys_inject_key(item, after, args, (*event).key);
                np -= 1;
            }
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        while np != 0 {
            for i in 0..count {
                after = cmd_send_keys_inject_string(item, after, args, i as i32);
            }
            np -= 1;
        }

        cmd_retval::CMD_RETURN_NORMAL
    }
}
