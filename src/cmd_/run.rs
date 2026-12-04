// Copyright (c) 2026 tmux-rs contributors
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
//! Runs converted commands: the adapter between the command queue and
//! [`CmdCtx`].
//!
//! [`cmd_run_converted`] collects what the command may see from the queue
//! item into plain values, runs the command, then carries out the effects
//! it recorded and acts on the flow it returned. Client files are read
//! and written here, and the continuation runs from the file callback
//! with a new context.

use crate::cmd_::context::{
    AclChange, ClientInfo, CmdArgs, CmdCtx, CmdCtxParts, CmdEffect, CmdFlow, CmdHost,
    CmdResult, EnvironChange, FileError, FilePath, FileThen, FormatScope, FormatValue,
    ListedBinding, PaneInfo, QuietError, SessionInfo,
};
use crate::libc::{O_APPEND, O_TRUNC, getgrgid, getgrnam, getpwnam, getpwuid, getuid, strerror};
use crate::links::Winlink;
use crate::options_::{option_id, options_get_number_id};
use crate::server_acl::{
    server_acl_allow, server_acl_allow_write, server_acl_deny, server_acl_deny_write,
};
use crate::sort::SortCriteria;
use crate::paste::{buffer_limit, now, paste_notify};
use crate::*;

/// Runs a converted command for `item`: builds a context, calls `f` in
/// it, carries out the effects and starts any file the result waits for.
/// The file callback runs continuations through here too.
///
/// # Safety
/// `item` must be a valid queue item whose command is being fired.
pub unsafe fn cmd_run_converted(
    item: *mut cmdq_item,
    f: impl FnOnce(&mut CmdCtx<'_>) -> CmdResult,
) -> cmd_retval {
    unsafe {
        let args = cmd_get_args((*item).cmd);
        // Command blocks among the arguments are printed into their
        // cache, so CmdArgs::string can return them.
        for value in &(*args).values {
            if matches!(value, args_value::Commands { .. }) {
                args_value_as_string(value);
            }
        }
        let parts = cmd_ctx_parts(item);
        // The arguments are borrowed only while the command runs. It is
        // safe code that reaches nothing but the context, and what its
        // host runs (format expansion, sorting) does not touch the
        // command being fired, so nothing changes them meanwhile.
        let (result, effects) = {
            let mut ctx = CmdCtx::new(CmdArgs::new(&*args), parts, Box::new(ItemHost { item }));
            let result = f(&mut ctx);
            (result, ctx.take_effects())
        };
        cmd_apply_effects(item, effects);
        cmd_finish(item, result)
    }
}

/// Collects the values a context is built from: the item's clients and
/// target pane as plain values, the time and buffer-limit.
///
/// # Safety
/// `item` must be a valid queue item, and the global options must exist.
unsafe fn cmd_ctx_parts(item: *mut cmdq_item) -> CmdCtxParts {
    unsafe {
        let client_info = |c: *mut client| {
            (!c.is_null()).then(|| ClientInfo {
                id: (*c).id,
                attached: !client_get_session(c).is_null(),
                control: (*c).flags.intersects(client_flag::CONTROL),
            })
        };
        let pane_info = |id: PaneId| {
            let wp = pane_from_id(id)?;
            Some(PaneInfo {
                id,
                exited: window_pane_exited(wp),
                input_off: (*wp).flags.intersects(window_pane_flags::PANE_INPUTOFF),
                bracket_paste: (*(*wp).screen)
                    .mode
                    .intersects(mode_flag::MODE_BRACKETPASTE),
            })
        };
        let target = cmdq_get_target(item);
        CmdCtxParts {
            client: client_info(cmdq_get_client(item)),
            target_client: client_info(cmdq_get_target_client(item)),
            target_pane: (*target).wp.and_then(pane_info),
            target_winlink: (*target).wl,
            target_session: (*target).s.and_then(|id| {
                let s = session_from_id(id)?;
                Some(SessionInfo {
                    id,
                    environ: Rc::clone(&(*s).environ),
                })
            }),
            now: now(),
            buffer_limit: buffer_limit(),
        }
    }
}

/// The host of a converted command: answers for the queue item being
/// fired. Only [`cmd_run_converted`] makes one, from a valid item, and it
/// is dropped before that returns.
struct ItemHost {
    item: *mut cmdq_item,
}

impl ItemHost {
    /// Builds the tree for `scope` with `values` added.
    ///
    /// # Safety
    /// `self.item` must be valid, and the entities in `scope` valid or
    /// gone.
    unsafe fn tree(&self, scope: &FormatScope, values: &[(&str, FormatValue)]) -> *mut format_tree {
        unsafe {
            let item = self.item;
            let ft = match scope {
                FormatScope::Entities(e) => {
                    let ft = format_create(cmdq_get_client(item), item, FORMAT_NONE, format_flags::empty());
                    let c = e.client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
                    let s = e.session.and_then(|id| session_from_id(id)).and_then(NonNull::new);
                    let wp = e.pane.and_then(|id| pane_from_id(id)).and_then(NonNull::new);
                    format_defaults(ft, c, s, e.winlink, wp);
                    ft
                }
                FormatScope::Target => format_create_from_target(item),
                FormatScope::PasteBuffer(pb) => {
                    let ft = format_create(cmdq_get_client(item), item, FORMAT_NONE, format_flags::empty());
                    format_defaults_paste_buffer(ft, pb.clone());
                    ft
                }
            };
            for (name, value) in values {
                match value {
                    FormatValue::Bytes(bytes) => format_add_bytes(ft, name.as_bytes(), bytes),
                    FormatValue::Time(secs) => {
                        let tv = timeval {
                            tv_sec: *secs,
                            tv_usec: 0,
                        };
                        let name = CString::new(*name).unwrap_or_default();
                        format_add_tv(ft, name.as_ptr().cast(), &raw const tv);
                    }
                }
            }
            ft
        }
    }
}

/// The name in a passwd or group entry, if there is one.
///
/// # Safety
/// `name` must be null or a C string.
#[expect(dead_code, reason = "used by the listing commands, converted next")]
unsafe fn entry_name(name: *const u8) -> Option<Vec<u8>> {
    // SAFETY: the caller passes null or a C string.
    (!name.is_null()).then(|| unsafe { CStr::from_ptr(name.cast()) }.to_bytes().to_vec())
}

impl CmdHost for ItemHost {
    fn expand(
        &mut self,
        scope: &FormatScope,
        values: &[(&str, FormatValue)],
        filter: Option<&[u8]>,
        template: &[u8],
    ) -> Option<Vec<u8>> {
        // SAFETY: the item is valid while the command runs (see ItemHost),
        // and format_expand returns a C string that is freed here.
        unsafe {
            let ft = self.tree(scope, values);
            let expand = |text: &[u8]| {
                let text = CString::new(text).unwrap_or_default();
                let expanded = format_expand(ft, text.as_ptr().cast());
                let bytes = CStr::from_ptr(expanded.cast()).to_bytes().to_vec();
                free_(expanded);
                bytes
            };
            let show = filter.is_none_or(|filter| {
                let expanded = expand(filter);
                !expanded.is_empty() && expanded != b"0"
            });
            let line = show.then(|| expand(template));
            format_free(ft);
            line
        }
    }

    fn sessions(&mut self, criteria: &SortCriteria) -> Vec<SessionId> {
        // SAFETY: the registry holds valid sessions while a command runs.
        unsafe { sort_get_sessions(criteria).into_iter().map(|s| SessionId((*s).id)).collect() }
    }

    fn winlinks(&mut self, session: Option<SessionId>, criteria: &SortCriteria) -> Vec<Winlink> {
        // SAFETY: the registry holds valid sessions while a command runs.
        unsafe {
            match session {
                None => sort_get_winlinks(criteria),
                Some(id) => match session_from_id(id) {
                    Some(s) => sort_get_winlinks_session(s, criteria),
                    None => Vec::new(),
                },
            }
        }
    }

    fn panes(&mut self, winlink: WinlinkId, criteria: &SortCriteria) -> Vec<PaneId> {
        // SAFETY: a winlink's window and its panes are valid while a
        // command runs.
        unsafe {
            let w = winlink_window(Some(winlink));
            if w.is_null() {
                return Vec::new();
            }
            sort_get_panes_window(w, criteria)
                .into_iter()
                .map(|wp| PaneId((*wp).id))
                .collect()
        }
    }

    fn clients(&mut self, criteria: &SortCriteria) -> Vec<(ClientId, Option<SessionId>)> {
        // SAFETY: the registry holds valid clients while a command runs.
        unsafe {
            sort_get_clients(criteria)
                .into_iter()
                .map(|c| {
                    let s = client_get_session(c);
                    ((*c).id, (!s.is_null()).then(|| SessionId((*s).id)))
                })
                .collect()
        }
    }

    fn key_bindings(&mut self, table: Option<&[u8]>, criteria: &SortCriteria) -> Vec<ListedBinding> {
        let bindings = match table {
            Some(table) => sort_get_key_bindings_table(table, criteria),
            None => sort_get_key_bindings(criteria),
        };
        bindings
            .into_iter()
            .map(|tb| {
                // SAFETY: the binding's command list is held by its
                // CmdList, and cmd_list_print returns a C string that is
                // freed here.
                let command = unsafe {
                    let printed = cmd_list_print(
                        &*tb.bd.cmds.as_ptr(),
                        CMD_LIST_PRINT_ESCAPED | CMD_LIST_PRINT_NO_GROUPS,
                    );
                    let bytes = CStr::from_ptr(printed.cast()).to_bytes().to_vec();
                    free_(printed);
                    bytes
                };
                ListedBinding {
                    table: tb.table,
                    key: tb.bd.key,
                    note: tb.bd.note,
                    repeat: tb.bd.repeat,
                    command,
                }
            })
            .collect()
    }

    fn prefix_key(&mut self) -> key_code {
        // SAFETY: the global session options exist while a command runs.
        unsafe { options_get_number_id(GLOBAL_S_OPTIONS, option_id!("prefix")) as key_code }
    }

    fn user_by_name(&mut self, name: &[u8]) -> Option<(u32, Vec<u8>)> {
        let name = CString::new(name).ok()?;
        // SAFETY: getpwnam's result is read before anything else calls
        // it.
        unsafe {
            let pw = getpwnam(name.as_ptr());
            if pw.is_null() {
                return None;
            }
            Some(((*pw).pw_uid, entry_name((*pw).pw_name.cast())?))
        }
    }

    fn group_by_name(&mut self, name: &[u8]) -> Option<(u32, Vec<u8>)> {
        let name = CString::new(name).ok()?;
        // SAFETY: getgrnam's result is read before anything else calls
        // it.
        unsafe {
            let gr = getgrnam(name.as_ptr());
            if gr.is_null() {
                return None;
            }
            Some(((*gr).gr_gid, entry_name((*gr).gr_name.cast())?))
        }
    }

    fn user_name(&mut self, uid: u32) -> Option<Vec<u8>> {
        // SAFETY: getpwuid's result is read before anything else calls
        // it.
        unsafe {
            let pw = getpwuid(uid);
            if pw.is_null() { None } else { entry_name((*pw).pw_name.cast()) }
        }
    }

    fn group_name(&mut self, gid: u32) -> Option<Vec<u8>> {
        // SAFETY: getgrgid's result is read before anything else calls
        // it.
        unsafe {
            let gr = getgrgid(gid);
            if gr.is_null() { None } else { entry_name((*gr).gr_name.cast()) }
        }
    }

    fn uid(&mut self) -> u32 {
        // SAFETY: getuid has no preconditions and cannot fail.
        unsafe { getuid() }
    }
}

/// Carries out the effects a command recorded, in order.
///
/// # Safety
/// `item` must be a valid queue item.
unsafe fn cmd_apply_effects(item: *mut cmdq_item, effects: Vec<CmdEffect>) {
    unsafe {
        for effect in effects {
            match effect {
                CmdEffect::Paste(event) => paste_notify([event]),
                CmdEffect::Print(data) => cmdq_print_bytes(item, &data),
                CmdEffect::StatusMessage { client, text } => {
                    if let Some(c) = client_from_id(client) {
                        status_message_set!(c, -1, 1, false, "{}", String::from_utf8_lossy(&text));
                    }
                }
                CmdEffect::Acl(change) => match change {
                    AclChange::Allow(id) => server_acl_allow(id),
                    AclChange::Deny(id) => server_acl_deny(id),
                    AclChange::AllowWrite(id) => server_acl_allow_write(id),
                    AclChange::DenyWrite(id) => server_acl_deny_write(id),
                },
                CmdEffect::SetSelection { client, data } => {
                    if let Some(c) = client_from_id(client)
                        && !(*c).flags.intersects(client_flag::DEAD)
                        && !client_get_session(c).is_null()
                    {
                        tty_set_selection(&raw mut (*c).tty, c!(""), data.as_ptr(), data.len());
                    }
                }
                CmdEffect::WritePane { pane, data } => {
                    if let Some(wp) = pane_from_id(pane) {
                        window_pane_write_to_pty(wp, data.as_ptr().cast(), data.len());
                    }
                }
                CmdEffect::Environ { session, change } => cmd_change_environ(item, session, change),
                CmdEffect::RemoveKeyTable { name } => key_bindings_remove_table(&name),
                CmdEffect::PrintSummaries {
                    terminals,
                    terminal_client,
                    jobs,
                } => {
                    let blank = terminals && tty_term_print_summary(item, terminal_client);
                    if jobs {
                        job_print_summary(item, i32::from(blank));
                    }
                }
            }
        }
    }
}

/// Changes the global environment (`session` None) or a session's,
/// expanding a -F value for the item's target first.
///
/// # Safety
/// `item` must be a valid queue item.
unsafe fn cmd_change_environ(item: *mut cmdq_item, session: Option<SessionId>, change: EnvironChange) {
    unsafe {
        let change = match change {
            EnvironChange::Set {
                name,
                value,
                format: true,
                hidden,
            } => {
                let template = CString::new(value).unwrap_or_default();
                let expanded = format_single_from_target(item, template.as_ptr().cast());
                let value = CStr::from_ptr(expanded.cast()).to_bytes().to_vec();
                free_(expanded);
                EnvironChange::Set {
                    name,
                    value,
                    format: false,
                    hidden,
                }
            }
            other => other,
        };
        let apply = |env: &mut Environ| match change {
            EnvironChange::Set {
                name, value, hidden, ..
            } => {
                let flags = if hidden {
                    EnvironFlags::HIDDEN
                } else {
                    EnvironFlags::empty()
                };
                env.set(&name, value, flags);
            }
            EnvironChange::Clear { name } => env.clear(&name),
            EnvironChange::Unset { name } => env.unset(&name),
        };
        match session {
            None => global_environ_change(apply),
            Some(id) => {
                if let Some(s) = session_from_id(id) {
                    apply(Rc::make_mut(&mut (*s).environ));
                }
            }
        }
    }
}

/// A command waiting for a client file.
struct FileWait {
    item: ItemId,
    then: FileThen,
}

/// Acts on a command's result: prints the error, or starts the file the
/// command waits for.
///
/// # Safety
/// `item` must be a valid queue item.
unsafe fn cmd_finish(item: *mut cmdq_item, result: CmdResult) -> cmd_retval {
    unsafe {
        let file_path = |path| match path {
            FilePath::Literal(path) => CString::new(path).unwrap_or_default(),
            FilePath::Format(format) => {
                let format = CString::new(format).unwrap_or_default();
                let expanded = format_single_from_target(item, format.as_ptr().cast());
                let path = CStr::from_ptr(expanded.cast()).to_owned();
                free_(expanded);
                path
            }
        };
        match result {
            Err(error) if error.is::<QuietError>() => cmd_retval::CMD_RETURN_ERROR,
            Err(error) => {
                cmdq_error!(item, "{error}");
                cmd_retval::CMD_RETURN_ERROR
            }
            Ok(CmdFlow::Done) => cmd_retval::CMD_RETURN_NORMAL,
            Ok(CmdFlow::ReadFile { path, then }) => {
                let path = file_path(path);
                let wait = Box::into_raw(Box::new(FileWait { item: (*item).id, then }));
                file_read(
                    cmdq_get_client(item),
                    path.as_ptr().cast(),
                    Some(cmd_file_done),
                    wait.cast(),
                );
                cmd_retval::CMD_RETURN_WAIT
            }
            Ok(CmdFlow::WriteFile {
                path,
                append,
                data,
                then,
            }) => {
                let path = file_path(path);
                let wait = Box::into_raw(Box::new(FileWait { item: (*item).id, then }));
                let flags = if append { O_APPEND } else { O_TRUNC };
                file_write(
                    cmdq_get_client(item),
                    path.as_ptr().cast(),
                    flags,
                    data.as_ptr().cast(),
                    data.len(),
                    Some(cmd_file_done),
                    wait.cast(),
                );
                cmd_retval::CMD_RETURN_WAIT
            }
        }
    }
}

/// The file callback: runs the continuation once the file is closed,
/// then lets the queue go on unless it waits again.
///
/// # Safety
/// `data` is the [`FileWait`] given to `file_read` or `file_write`, and is
/// freed here once the file is closed.
unsafe fn cmd_file_done(
    _c: *mut client,
    path: *mut u8,
    error: i32,
    closed: i32,
    buffer: *mut evbuffer,
    data: *mut c_void,
) {
    if closed == 0 {
        return;
    }
    unsafe {
        let FileWait { item: id, then } = *Box::from_raw(data.cast::<FileWait>());
        let item = waiter_item(Some(id));
        if item.is_null() {
            return;
        }
        let done = if error != 0 {
            let path = if path.is_null() {
                String::new()
            } else {
                String::from_utf8_lossy(CStr::from_ptr(path.cast()).to_bytes()).into_owned()
            };
            Err(FileError {
                message: strerror(error).to_string(),
                path,
            })
        } else if buffer.is_null() || EVBUFFER_LENGTH(buffer) == 0 {
            Ok(Vec::new())
        } else {
            let size = EVBUFFER_LENGTH(buffer);
            Ok(std::slice::from_raw_parts(EVBUFFER_DATA(buffer).cast::<u8>(), size).to_vec())
        };
        let retval = cmd_run_converted(item, |ctx| then(ctx, done));
        if retval != cmd_retval::CMD_RETURN_WAIT {
            cmdq_continue(id);
        }
    }
}
