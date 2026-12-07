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
//! Runs commands: the adapter between the command queue and
//! [`CmdCtx`].
//!
//! [`cmd_run`] collects what the command may see from the queue
//! item into plain values, runs the command, then carries out the effects
//! it recorded and acts on the flow it returned. Client files are read
//! and written here, delays, jobs and prompts started, and the
//! continuation runs from their callbacks with a new context: for the
//! item while it waits, or detached (no item, only a client) when the
//! command ran in the background.

use std::cell::RefCell;
use std::collections::HashMap;
use std::os::unix::ffi::OsStrExt;

use crate::arguments::CommandsState;
use crate::format_env::format_engine_expand;
use crate::key_bytes::KeyBytes;
use crate::cmd_::context::{ClientRefresh, FormatEntities, LockTarget, PaneOutputState, PaneMode, SentKey, 
    AclChange, ClientInfo, CmdArgs, CmdCtx, CmdCtxParts, CmdEffect, CmdFlow, CmdHost,
    CmdResult, EnvironChange, FileError, FileThen, FormatScope, FormatValue,
    FoundTarget, GlobFailed, ListedBinding, PaneInfo, QuietError, SessionInfo,
};
use crate::cmd_::options_access::{MonitorView, OptionAccess, OptionTree, OptionView};
use crate::cmd_::wait::{
    DelayThen, JobDone, JobSpec, JobThen, ParsedCommands, PreparedCommands, PromptAnswer, PromptReply,
    PromptSpec, PromptThen, WaitOn,
};
use crate::libc::{
    EINVAL, ENOENT, ENOMEM, GLOB_NOMATCH, GLOB_NOSPACE, O_APPEND, O_TRUNC, glob_paths, getgrgid, getgrnam, getpwnam, getpwuid, getuid, strerror};
use crate::links::Winlink;
use crate::hook_monitor::{hooks_monitor_add, hooks_monitor_remove, hooks_monitor_fired, hooks_monitor_get, hooks_monitor_to_string, monitor_target_string, option_tree_ptr};
use crate::hooks::{hooks_add_event, hooks_is_event, hooks_run};
use crate::options_::store::ArrayKey;
use crate::options_::*;
use crate::server_acl::{
    server_acl_allow, server_acl_allow_write, server_acl_deny, server_acl_deny_write,
};
use crate::sort::SortCriteria;
use crate::paste::{buffer_limit, now, paste_notify};
use crate::prompt::{CallbackResult, KeyResult};
use crate::events::events_remove_sink;
use crate::events::Payload;
use crate::wait_channel::{EventWaiter, WaitOutcome, Waiter, wait_channel_start, wait_event_start};
use crate::window_copy::window_copy_add;
use crate::*;

/// Where a command or its continuation runs: for a queue item, or
/// detached for a client (a command run in the background).
#[derive(Clone, Copy, Debug)]
struct Place {
    /// The item, while it runs or waits.
    item: Option<ItemId>,
    /// What the next queued commands go after: the item, then the last
    /// of the commands queued before (C's after pointer).
    after: Option<ItemId>,
    /// The client of a detached context.
    client: Option<ClientId>,
    /// An effect started something the item waits for, which continues
    /// it (split-window -I reading the client's input into the new pane).
    waits: bool,
}

impl Place {
    /// The place of a running item.
    ///
    /// # Safety
    /// `item` must be a valid queue item.
    unsafe fn item(item: *mut cmdq_item) -> Self {
        // SAFETY: the caller passes a valid item.
        let id = unsafe { (*item).id };
        Self {
            item: Some(id),
            after: Some(id),
            client: None,
            waits: false,
        }
    }

    /// A detached place for `client`.
    fn detached(client: Option<ClientId>) -> Self {
        Self {
            item: None,
            after: None,
            client,
            waits: false,
        }
    }
}

/// Runs the command of `item`: builds a context, calls `f` in
/// it, carries out the effects and starts any wait the result asks for.
///
/// # Safety
/// `item` must be a valid queue item whose command is being fired.
pub unsafe fn cmd_run(
    item: *mut cmdq_item,
    f: impl FnOnce(&mut CmdCtx<'_>) -> CmdResult,
) -> cmd_retval {
    unsafe {
        let mut place = Place::item(item);
        let result = cmd_with_ctx_result(&mut place, f);
        cmd_finish(place, result)
    }
}

/// Runs a command (or a continuation) that returns a [`CmdResult`] in
/// [`cmd_with_ctx`]. An effect that failed is the command's error,
/// unless the command failed itself.
///
/// # Safety
/// As [`cmd_with_ctx`].
unsafe fn cmd_with_ctx_result(place: &mut Place, f: impl FnOnce(&mut CmdCtx<'_>) -> CmdResult) -> CmdResult {
    unsafe {
        match cmd_with_ctx(place, f) {
            (Ok(_), Err(error)) => Err(error),
            (result, _) => result,
        }
    }
}

/// Builds a context for `place`, runs `f` in it and carries out the
/// effects it recorded. Returns what `f` returned and the error of an
/// effect that failed (see [`cmd_apply_effects`]). A stale item cannot
/// happen (see `waiter_item`), and the effects are dropped when it does.
///
/// # Safety
/// The item of `place`, if any, must be valid or gone.
unsafe fn cmd_with_ctx<R>(
    place: &mut Place,
    f: impl FnOnce(&mut CmdCtx<'_>) -> R,
) -> (R, Result<(), Box<dyn std::error::Error>>) {
    unsafe {
        let item = if place.item.is_some() { waiter_item(place.item) } else { null_mut() };
        let empty = args {
            tree: std::collections::BTreeMap::default(),
            values: Vec::new(),
        };
        let args: *const args = if item.is_null() {
            &raw const empty
        } else {
            let args = cmd_get_args((*item).cmd);
            // Command blocks among the arguments are printed into their
            // cache, so CmdArgs::string can return them.
            for value in &(*args).values {
                if matches!(value, args_value::Commands { .. }) {
                    args_value_as_string(value);
                }
            }
            args
        };
        let parts = if item.is_null() {
            cmd_detached_parts(place.client)
        } else {
            cmd_ctx_parts(item)
        };
        let client = if item.is_null() {
            place.client.and_then(|id| client_from_id(id)).unwrap_or(null_mut())
        } else {
            cmdq_get_client(item)
        };
        // The arguments are borrowed only while the command runs. It is
        // safe code that reaches nothing but the context, and what its
        // host runs (format expansion, sorting) does not touch the
        // command being fired, so nothing changes them meanwhile.
        let (result, effects) = {
            let mut ctx = CmdCtx::new(CmdArgs::new(&*args), parts, Box::new(ItemHost {
                item,
                client,
                after: place.after,
            }));
            let result = f(&mut ctx);
            (result, ctx.take_effects())
        };
        let failed = cmd_apply_effects(item, place, effects);
        (result, failed)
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
                read_only: (*c).flags.intersects(client_flag::READONLY),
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
                mode: (*wp).modes.first().map(|&wme| PaneMode {
                    name: (*(*wme).mode).name,
                    has_command: (*(*wme).mode).command.is_some(),
                }),
                piped: (*wp).pipe_fd != -1,
            })
        };
        let target = cmdq_get_target(item);
        let source = cmdq_get_source(item);
        CmdCtxParts {
            client: client_info(cmdq_get_client(item)),
            target_client: client_info(cmdq_get_target_client(item)),
            target_pane: (*target).wp.and_then(pane_info),
            target_winlink: (*target).wl,
            // The winlink may have gone while the item waited.
            target_window: (*target).wl.and_then(winlink_get).map(|wl| wl.window),
            target_index: ((*target).idx != -1).then_some((*target).idx),
            target_session: (*target).s.and_then(|id| {
                let s = session_from_id(id)?;
                Some(SessionInfo {
                    id,
                    environ: Rc::clone(&(*s).environ),
                })
            }),
            // The session may have gone while the item waited.
            source_session: (*source).s.filter(|&id| session_from_id(id).is_some()),
            source_pane: (*source).wp.and_then(pane_info),
            source_winlink: (*source).wl,
            // The window may have gone while the item waited.
            source_window: (*source).w.filter(|&id| window_from_id(id).is_some()),
            now: now(),
            buffer_limit: buffer_limit(),
            parse_flags: (*(*item).cmd).parse_flags,
            event_key: (*cmdq_get_event(item)).key,
            in_global_queue: cmdq_running(null_mut()) == item,
        }
    }
}

/// The values of a detached context: the client and nothing else.
///
/// # Safety
/// The global options must exist.
unsafe fn cmd_detached_parts(client: Option<ClientId>) -> CmdCtxParts {
    unsafe {
        let info = client.and_then(|id| client_from_id(id)).map(|c| ClientInfo {
            id: (*c).id,
            attached: !client_get_session(c).is_null(),
            control: (*c).flags.intersects(client_flag::CONTROL),
            read_only: (*c).flags.intersects(client_flag::READONLY),
        });
        CmdCtxParts {
            client: info,
            target_client: info,
            target_pane: None,
            target_winlink: None,
            target_window: None,
            target_index: None,
            target_session: None,
            source_session: None,
            source_pane: None,
            source_winlink: None,
            source_window: None,
            now: now(),
            buffer_limit: buffer_limit(),
            parse_flags: cmd_parse_input_flags::empty(),
            event_key: KEYC_NONE,
            in_global_queue: false,
        }
    }
}

/// The host of a command: answers for the queue item being
/// fired, or for the client of a detached context (item null). Only
/// [`cmd_with_ctx`] makes one, from a valid item or client (or null),
/// and it is dropped before that returns.
struct ItemHost {
    item: *mut cmdq_item,
    client: *mut client,
    /// The queue cursor (`Place::after`): where a configuration file's
    /// commands go, and the item they are parsed for, as C's after
    /// pointer.
    after: Option<ItemId>,
}

impl ItemHost {
    /// A tree of the command's client with `flags` and the values of
    /// `e` (`format_defaults`).
    ///
    /// # Safety
    /// `self.item` must be valid or null, the entities valid or gone.
    unsafe fn entities_tree(&self, e: &FormatEntities, flags: format_flags) -> *mut format_tree {
        unsafe {
            let ft = format_create(self.client, self.item, FORMAT_NONE, flags);
            let c = e.client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
            let s = e.session.and_then(|id| session_from_id(id)).and_then(NonNull::new);
            let wp = e.pane.and_then(|id| pane_from_id(id)).and_then(NonNull::new);
            format_defaults(ft, c, s, e.winlink, wp);
            ft
        }
    }

    /// Builds the tree for `scope` with `values` added.
    ///
    /// # Safety
    /// `self.item` must be valid, and the entities in `scope` valid or
    /// gone.
    unsafe fn tree(&self, scope: &FormatScope, values: &[(&str, FormatValue)]) -> *mut format_tree {
        unsafe {
            let item = self.item;
            let client = self.client;
            let ft = match scope {
                FormatScope::Entities(e) => self.entities_tree(e, format_flags::empty()),
                FormatScope::Target if !item.is_null() => format_create_from_target(item),
                FormatScope::Target => {
                    let ft = format_create(client, item, FORMAT_NONE, format_flags::empty());
                    format_defaults(ft, client, None, None, None);
                    ft
                }
                FormatScope::Plain => format_create(client, item, FORMAT_NONE, format_flags::FORMAT_NOJOBS),
                FormatScope::PasteBuffer(pb) => {
                    let ft = format_create(client, item, FORMAT_NONE, format_flags::empty());
                    format_defaults_paste_buffer(ft, pb.clone());
                    ft
                }
            };
            for (name, value) in values {
                match value {
                    FormatValue::Bytes(bytes) => format_add_bytes(ft, name.as_bytes(), bytes),
                    FormatValue::Time(secs) => format_add_time(ft, name.as_bytes(), *secs),
                }
            }
            ft
        }
    }
}

/// A snapshot of an option entry.
///
/// # Safety
/// `o` must be a valid option entry.
unsafe fn option_view(o: *mut options_entry) -> OptionView {
    unsafe {
        let name = options_name(o).to_string();
        let oe = options_table_entry(o);
        let array = options_is_array(o);
        let monitor = hooks_monitor_to_string(o).and_then(|text| {
            let (target, format) = hooks_monitor_get(o)?;
            let (fire_count, fire_time) = hooks_monitor_fired(o);
            Some(MonitorView {
                text,
                target: monitor_target_string(target),
                format,
                fire_count,
                fire_time,
            })
        });
        OptionView {
            event: oe.is_null() && hooks_is_event(&name),
            user: oe.is_null(),
            hook: !oe.is_null() && (*oe).flags & OPTIONS_TABLE_IS_HOOK != 0,
            array,
            string: options_is_string(o),
            value: if array { Vec::new() } else { options_to_string(o, None, false) },
            items: if array {
                options_array_keys(o)
                    .into_iter()
                    .map(|key| {
                        let value = options_to_string(o, Some(&key), false);
                        (key, value)
                    })
                    .collect()
            } else {
                Vec::new()
            },
            fire_count: (*o).fire_count(),
            fire_time: (*o).fire_time(),
            monitor,
            name,
        }
    }
}

/// The tree's pointer, or an error if its entity has gone (it cannot
/// while a command runs, the target holds it).
///
/// # Safety
/// The registries must hold valid entities.
unsafe fn option_tree(tree: OptionTree) -> Result<*mut options, String> {
    // SAFETY: the caller's promise.
    let oo = unsafe { option_tree_ptr(tree) };
    debug_assert!(!oo.is_null(), "option tree {tree:?} has gone");
    if oo.is_null() { Err(format!("no such tree: {tree:?}")) } else { Ok(oo) }
}

/// The option called `name` in `oo`, made empty from the table if it is
/// not set there.
///
/// # Safety
/// `oo` must be a valid tree.
unsafe fn option_or_empty(oo: *mut options, name: &str) -> Result<*mut options_entry, String> {
    unsafe {
        let o = options_get_only(oo, name);
        if !o.is_null() {
            return Ok(o);
        }
        let parent = options_get(&mut *oo, name);
        let oe = if parent.is_null() { null() } else { options_table_entry(parent) };
        if oe.is_null() {
            return Err(format!("not an array: {name}"));
        }
        Ok(options_empty(oo, oe))
    }
}

// SAFETY (for every method): the host lives while a command runs, when
// the registries hold valid entities and the trees are not borrowed.
impl OptionAccess for ItemHost {
    fn get_only(&self, tree: OptionTree, name: &str) -> Option<OptionView> {
        // SAFETY: see above.
        unsafe {
            let oo = option_tree(tree).ok()?;
            let o = options_get_only(oo, name);
            (!o.is_null()).then(|| option_view(o))
        }
    }

    fn get(&self, tree: OptionTree, name: &str) -> Option<OptionView> {
        // SAFETY: see above.
        unsafe {
            let oo = option_tree(tree).ok()?;
            let o = options_get(&mut *oo, name);
            (!o.is_null()).then(|| option_view(o))
        }
    }

    fn entries(&self, tree: OptionTree) -> Vec<OptionView> {
        // SAFETY: see above.
        unsafe {
            let Ok(oo) = option_tree(tree) else {
                return Vec::new();
            };
            options_entries(oo).into_iter().map(|o| option_view(o)).collect()
        }
    }

    fn set_user(&mut self, tree: OptionTree, name: &str, value: &[u8], append: bool) {
        // SAFETY: see above.
        unsafe {
            if let Ok(oo) = option_tree(tree) {
                options_set_string_bytes(oo, name, value, append);
            }
        }
    }

    fn set_from_string(
        &mut self,
        tree: OptionTree,
        name: &str,
        value: Option<&[u8]>,
        append: bool,
    ) -> Result<(), String> {
        // SAFETY: see above.
        unsafe {
            let oo = option_tree(tree)?;
            let oe = options_search(name).map_or(null(), |oe| oe as *const options_table_entry);
            options_from_string(oo, oe, name, value, append).map_err(|e| e.to_string())
        }
    }

    fn remove_or_default(&mut self, tree: OptionTree, name: &str, key: Option<&ArrayKey>) -> Result<(), String> {
        // SAFETY: see above.
        unsafe {
            let oo = option_tree(tree)?;
            let o = options_get_only(oo, name);
            if o.is_null() {
                return Ok(());
            }
            options_remove_or_default(o, key).map_err(|e| e.to_string())
        }
    }

    fn array_assign(&mut self, tree: OptionTree, name: &str, value: &[u8], clear: bool) -> Result<(), String> {
        // SAFETY: see above.
        unsafe {
            let o = option_or_empty(option_tree(tree)?, name)?;
            if clear {
                options_array_clear(o);
            }
            options_array_assign(o, value).map_err(|e| e.to_string())
        }
    }

    fn array_set(
        &mut self,
        tree: OptionTree,
        name: &str,
        key: &ArrayKey,
        value: &[u8],
        append: bool,
    ) -> Result<(), String> {
        // SAFETY: see above.
        unsafe {
            let o = option_or_empty(option_tree(tree)?, name)?;
            options_array_set(o, key, Some(value), append).map_err(|e| e.to_string())
        }
    }
}

/// The name in a passwd or group entry, if there is one.
///
/// # Safety
/// `name` must be null or a C string.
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

    fn all_clients(&mut self) -> Vec<(ClientId, Option<SessionId>)> {
        // SAFETY: clients_iter gives the live clients of the registry,
        // valid while a command runs.
        unsafe {
            clients_iter()
                .map(|c| {
                    let s = client_get_session(c);
                    ((*c).id, (!s.is_null()).then(|| SessionId((*s).id)))
                })
                .collect()
        }
    }

    fn mouse_pane(&mut self) -> Option<PaneId> {
        if self.item.is_null() {
            return None;
        }
        // SAFETY: the item is valid while the command runs (see ItemHost),
        // and cmd_mouse_pane returns a pane of the registry or null.
        unsafe {
            let m = &(*cmdq_get_event(self.item)).m;
            let wp = cmd_mouse_pane(m, null_mut(), null_mut())?;
            Some(PaneId((*wp.as_ptr()).id))
        }
    }

    fn mouse_session(&mut self) -> Option<SessionId> {
        if self.item.is_null() {
            return None;
        }
        let mut s = null_mut();
        // SAFETY: as in mouse_pane. cmd_mouse_pane sets s to a session of
        // the registry when it finds a pane.
        unsafe {
            let m = &(*cmdq_get_event(self.item)).m;
            cmd_mouse_pane(m, &raw mut s, null_mut())?;
            (!s.is_null()).then(|| (*s).sid())
        }
    }

    fn client_overlay(&mut self, client: ClientId) -> crate::cmd_::overlay_op::OverlayState {
        use crate::cmd_::overlay_op::OverlayState;
        // SAFETY: the registry holds valid clients while a command runs.
        unsafe {
            match client_from_id(client).and_then(|c| (*c).overlay.as_ref()) {
                None => OverlayState::None,
                Some(ClientOverlay::Popup(_)) => OverlayState::Popup,
            }
        }
    }

    fn place_view(&mut self) -> Option<crate::placement::PlaceView> {
        if self.item.is_null() {
            return None;
        }
        // SAFETY: the item is valid while the command runs (see
        // ItemHost), its target client is a client of the registry, and
        // its target pane exists (the commands that ask have a pane
        // target that cannot fail).
        unsafe {
            let tc = cmdq_get_target_client(self.item);
            if tc.is_null() || client_get_session(tc).is_null() {
                return None;
            }
            Some(crate::overlay_ops::place_view(tc, self.item))
        }
    }

    fn capture(&mut self, pane: PaneId, request: &crate::capture::CaptureRequest) -> Option<Vec<u8>> {
        use crate::capture::CaptureScreen;
        // SAFETY: the registry holds valid panes while a command runs,
        // and a copy mode's screen lives as long as the mode. The grid
        // and the hyperlinks of a screen are separate allocations, and
        // nothing else runs while they are borrowed.
        unsafe {
            let wp = pane_from_id(pane)?;
            let base = &raw mut (*wp).term.base;
            let sx = screen_size_x(base);
            let s = match request.screen {
                CaptureScreen::Mode => (*wp)
                    .modes
                    .first()
                    .and_then(|&wme| crate::window_copy::window_copy_get_screen(wme))
                    .unwrap_or(base),
                CaptureScreen::Base | CaptureScreen::Alternate => base,
            };
            let links = (*s).hyperlinks_ptr().map(|p| &*p as &dyn HyperlinkLookup);
            let grid: &mut Grid = if request.screen == CaptureScreen::Alternate {
                (*s).saved_grid.as_deref_mut()?
            } else {
                &mut (*s).grid
            };
            Some(crate::capture::capture(grid, sx, request, links))
        }
    }

    fn pending_input(&mut self, pane: PaneId) -> Vec<u8> {
        // SAFETY: the registry holds valid panes while a command runs.
        unsafe { pane_from_id(pane).map(|wp| input_pending(wp)).unwrap_or_default() }
    }

    fn can_print(&mut self, client: ClientId) -> bool {
        // SAFETY: the registry holds valid clients while a command runs.
        unsafe { client_from_id(client).is_some_and(|c| file_can_print(c)) }
    }

    fn find_target(&mut self, target: Option<&[u8]>, kind: cmd_find_type, flags: cmd_find_flags) -> Option<FoundTarget> {
        if self.item.is_null() {
            return None;
        }
        let target = target.map(String::from_utf8_lossy);
        // SAFETY: the item is valid while the command runs (see ItemHost),
        // and cmd_find_target fills a state of its own.
        unsafe {
            let mut fs: cmd_find_state = zeroed();
            if cmd_find_target(&raw mut fs, self.item, target.as_deref(), kind, flags) != 0 {
                return None;
            }
            Some(FoundTarget {
                session: fs.s,
                winlink: fs.wl,
                pane: fs.wp,
                index: fs.idx,
            })
        }
    }

    fn best_client(&mut self, session: SessionId) -> Option<ClientId> {
        // SAFETY: the session is looked up in the registry, and
        // cmd_find_best_client returns a client of the registry or null.
        unsafe {
            let s = session_from_id(session)?;
            let c = cmd_find_best_client(s);
            (!c.is_null()).then(|| (*c).id)
        }
    }

    fn expand_with_time(&mut self, entities: &FormatEntities, verbose: bool, template: &[u8]) -> Vec<u8> {
        let flags = if verbose { format_flags::FORMAT_VERBOSE } else { format_flags::empty() };
        // SAFETY: the item is valid while the command runs (see
        // ItemHost), the tree is freed here.
        unsafe {
            let ft = self.entities_tree(entities, flags);
            let expanded = format_engine_expand(ft, template, true);
            format_free(ft);
            expanded
        }
    }

    fn format_entries(&mut self, entities: &FormatEntities) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut out = Vec::new();
        // SAFETY: as expand_with_time.
        unsafe {
            let ft = self.entities_tree(entities, format_flags::empty());
            format_each(ft, |key, value| out.push((key.to_vec(), value.to_vec())));
            format_free(ft);
        }
        out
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

    fn prepare_commands(&mut self, idx: usize, default: Option<&[u8]>, wait: bool, expand: bool) -> PreparedCommands {
        assert!(!self.item.is_null(), "commands are prepared while the command runs");
        let default = default.map(|d| CString::new(d).unwrap_or_default());
        // SAFETY: the item is valid while the command runs (see
        // ItemHost), and the state it returns is owned by the
        // CommandsState.
        unsafe {
            let state = args_make_commands_prepare(
                (*self.item).cmd,
                self.item,
                idx as u32,
                default.as_ref().map_or(null(), |d| d.as_ptr().cast()),
                wait,
                expand,
            );
            PreparedCommands::new(CommandsState::from_raw(state))
        }
    }

    fn make_commands(&mut self, commands: &PreparedCommands, argv: &[Vec<u8>]) -> Result<ParsedCommands, String> {
        let Some(state) = commands.state() else {
            return commands.make(argv);
        };
        // SAFETY: the item is null or valid while the command or its
        // continuation runs (see ItemHost).
        unsafe { state.make_for(self.item, argv).map(ParsedCommands::from_list) }
    }

    fn client_name(&mut self, client: ClientId) -> Option<Vec<u8>> {
        // SAFETY: the registry holds valid clients while a command runs.
        unsafe { client_from_id(client).map(|c| (*c).name.as_bytes().to_vec()) }
    }

    fn client_by_name(&mut self, name: &[u8]) -> Option<ClientId> {
        // SAFETY: the registry holds valid clients while a command runs.
        unsafe { clients_iter().find(|&c| (*c).name.as_bytes() == name).map(|c| (*c).id) }
    }

    fn has_prompt(&mut self, client: ClientId, pane: Option<PaneId>) -> bool {
        // SAFETY: the registries hold valid clients and panes while a
        // command runs.
        unsafe {
            match pane {
                Some(id) => pane_from_id(id).is_some_and(|wp| pane_prompt::window_pane_has_prompt(wp)),
                None => client_from_id(client).is_some_and(|c| (*c).prompt.is_some()),
            }
        }
    }

    fn session_by_name(&mut self, name: &[u8]) -> Option<SessionId> {
        // Session names are checked names, so one that is not UTF-8
        // names no session.
        let name = std::str::from_utf8(name).ok()?;
        // SAFETY: the name index holds live sessions while a command runs.
        unsafe {
            let s = session_find(name);
            (!s.is_null()).then(|| (*s).sid())
        }
    }

    fn session_name(&mut self, session: SessionId) -> Option<Vec<u8>> {
        // SAFETY: the registry holds valid sessions while a command runs.
        unsafe {
            session_from_id(session)
                .filter(|&s| session_alive(s))
                .map(|s| (*s).name.as_bytes().to_vec())
        }
    }

    fn nested(&mut self, client: ClientId) -> bool {
        // SAFETY: the registry holds valid clients while a command runs.
        unsafe { client_from_id(client).is_some_and(|c| server_client_check_nested(c)) }
    }

    fn glob(&mut self, pattern: &[u8]) -> Result<Vec<Vec<u8>>, GlobFailed> {
        glob_paths(pattern).map_err(|result| {
            let errno = match result {
                GLOB_NOMATCH => ENOENT,
                GLOB_NOSPACE => ENOMEM,
                _ => EINVAL,
            };
            GlobFailed {
                no_match: result == GLOB_NOMATCH,
                // SAFETY: strerror of a known errno is a static string.
                message: unsafe { strerror(errno) }.to_string(),
            }
        })
    }

    fn source_depth(&mut self, client: Option<ClientId>) -> u32 {
        // SAFETY: the registry holds valid clients while a command runs.
        unsafe { source_file_depth(client) }
    }

    fn config_loaded(&mut self) -> bool {
        CFG_FINISHED.load(std::sync::atomic::Ordering::Acquire)
    }

    fn parse_arguments(&mut self, from: usize) -> Result<ParsedCommands, String> {
        if self.item.is_null() {
            return Err("no arguments".into());
        }
        // SAFETY: the item is valid while the command runs (see
        // ItemHost). A command block's list gets a reference of its own,
        // a parsed list comes with one.
        unsafe {
            let args = cmd_get_args((*self.item).cmd);
            let count = args_count(args) as usize;
            if count == from + 1
                && let Some(args_value::Commands { cmdlist, .. }) = args_value(args, from as u32)
            {
                (**cmdlist).references += 1;
                let list = CmdList::from_raw(NonNull::new(*cmdlist).expect("parsed commands"));
                return Ok(ParsedCommands::from_list(list));
            }
            let pr = if count == from + 1 {
                cmd_parse_from_string(CStr::from_ptr(args_string(args, from as u32).cast()).to_bytes(), None)
            } else {
                cmd_parse_from_arguments(args_values(args).get(from..).unwrap_or_default(), None)
            };
            match pr {
                Ok(list) => Ok(ParsedCommands::from_list(CmdList::from_raw(
                    NonNull::new(list).expect("parsed commands"),
                ))),
                Err(error) => Err(error.to_string_lossy().into_owned()),
            }
        }
    }

    fn window_panes(&mut self, window: WindowId) -> Vec<PaneId> {
        // SAFETY: the registry holds valid windows, the list is copied.
        unsafe {
            window_from_id(window).map_or_else(Vec::new, |w| {
                window_panes(w).map(|wp| PaneId((*wp).id)).collect()
            })
        }
    }

    fn options(&mut self) -> &mut dyn OptionAccess {
        self
    }

    fn parse_config(
        &mut self,
        data: &[u8],
        path: &str,
        flags: cmd_parse_input_flags,
    ) -> Result<Option<ParsedCommands>, String> {
        // SAFETY: the item and client are valid while the command runs,
        // and the cursor is a live item or gone.
        unsafe {
            let after = if self.item.is_null() { null_mut() } else { waiter_item(self.after) };
            let list = cfg_parse_buffer(data, path, self.client, after, flags)?;
            Ok(list.map(ParsedCommands::from_list))
        }
    }

    fn cwd(&mut self, client: Option<ClientId>, session: Option<SessionId>) -> Vec<u8> {
        // SAFETY: the registries hold valid clients and sessions while a
        // command runs.
        unsafe {
            let c = client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
            let s = session.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
            server_client_get_cwd(c, s).as_os_str().as_bytes().to_vec()
        }
    }
}

/// Carries out the effects a command recorded, in order, for `item` (null
/// in a detached context) at `place`.
///
/// An effect may fail where C fails the command after it changed
/// something (pipe-pane's fork). The error is returned, the caller makes
/// it the command's error (printed as `cmdq_error` does) unless the
/// command already failed, and the effects after it still run, as they
/// do after a command's own error. A [`QuietError`] fails the command
/// without a message.
///
/// # Safety
/// `item` must be null or a valid queue item.
unsafe fn cmd_apply_effects(
    item: *mut cmdq_item,
    place: &mut Place,
    effects: Vec<CmdEffect>,
) -> Result<(), Box<dyn std::error::Error>> {
    unsafe {
        let mut failed = Ok(());
        for effect in effects {
            match effect {
                CmdEffect::Paste(event) => paste_notify([event]),
                CmdEffect::Print(data) => {
                    debug_assert!(!item.is_null(), "a detached context prints nothing");
                    if !item.is_null() {
                        cmdq_print_bytes(item, &data);
                    }
                }
                CmdEffect::StatusMessage { client, text, look } => {
                    if let Some(c) = client_from_id(client) {
                        status_message_set!(
                            c,
                            look.delay,
                            i32::from(look.ignore_styles),
                            look.ignore_keys,
                            look.no_freeze,
                            "{}",
                            String::from_utf8_lossy(&text)
                        );
                    }
                }
                CmdEffect::ControlMessage { client, text } => {
                    if let Some(c) = client_from_id(client) {
                        // parse 0: server_client_print escapes the text.
                        let evb = evbuffer_new();
                        evbuffer_add(evb, b"%message ".as_ptr().cast(), 9);
                        evbuffer_add(evb, text.as_ptr().cast(), text.len());
                        server_client_print(c, 0, evb);
                        evbuffer_free(evb);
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
                CmdEffect::Environ { session, change } => cmd_change_environ(session, change),
                CmdEffect::RemoveKeyTable { name } => key_bindings_remove_table(&name),
                CmdEffect::BindKey {
                    table,
                    key,
                    note,
                    repeat,
                    commands,
                } => {
                    let commands = commands.as_ref().and_then(ParsedCommands::list).cloned();
                    key_bindings_add(&table, key, note.as_deref(), repeat, commands);
                }
                CmdEffect::PushOptionChanges(name) => options_push_changes(&name),
                CmdEffect::AddHookEvent(name) => hooks_add_event(&name),
                CmdEffect::RunHook(name) => {
                    debug_assert!(!item.is_null(), "a detached context runs no hook");
                    if !item.is_null() {
                        hooks_run(item, &name);
                    }
                }
                CmdEffect::FireEvent(name) => {
                    debug_assert!(!item.is_null(), "a detached context fires no event");
                    if !item.is_null() {
                        let target = cmdq_get_target(item);
                        let mut payload = crate::events::Payload::new();
                        payload.set_target(crate::events::payload_target(target));
                        crate::events::payload_add_find_state(&mut payload, cmdq_get_client(item), target);
                        crate::events::events_fire(&name, payload, null_mut());
                    }
                }
                CmdEffect::AddHookMonitor {
                    tree,
                    name,
                    target,
                    format,
                    flags,
                    session,
                } => {
                    let oo = option_tree_ptr(tree);
                    if !oo.is_null() {
                        hooks_monitor_add(oo, tree, &name, target, &format, flags, session);
                    }
                }
                CmdEffect::RemoveHookMonitor { tree, name } => {
                    let oo = option_tree_ptr(tree);
                    if !oo.is_null() {
                        hooks_monitor_remove(oo, &name);
                    }
                }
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
                CmdEffect::Queue(commands) => {
                    let Some(list) = commands.list() else {
                        continue;
                    };
                    let after = waiter_item(place.after);
                    if item.is_null() || after.is_null() {
                        let c = place.client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
                        cmdq_append(c, cmdq_get_command(list.as_ptr(), None));
                    } else {
                        let new = cmdq_get_command(list.as_ptr(), Some(&cmdq_get_state(item)));
                        let last = cmdq_insert_after(after, new);
                        place.after = Some((*last).id);
                    }
                }
                CmdEffect::QueueError { client, text } => {
                    let c = client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
                    let text = CString::new(text).unwrap_or_default();
                    cmdq_append(c, cmdq_get_error(text.as_ptr().cast()));
                }
                CmdEffect::ClientRetval(retval) => {
                    if !item.is_null() {
                        let c = cmdq_get_client(item);
                        if !c.is_null() && client_get_session(c).is_null() {
                            (*c).retval = retval;
                        }
                    }
                }
                CmdEffect::ShowInPane { pane, text } => cmd_show_in_pane(item, place.client, pane, &text),
                CmdEffect::Continue(id) => cmdq_continue(id),
                CmdEffect::Error(text) => {
                    if !item.is_null() {
                        cmdq_error!(item, "{text}");
                    }
                }
                CmdEffect::ConfigCause(text) => cfg_add_cause!("{text}"),
                CmdEffect::QueueConfig { commands, path } => {
                    let Some(list) = commands.list() else {
                        continue;
                    };
                    let after = waiter_item(place.after);
                    if item.is_null() || after.is_null() {
                        continue;
                    }
                    let last = cfg_queue(list, &path, after, cmdq_get_target(item));
                    if !last.is_null() {
                        place.after = Some((*last).id);
                    }
                }
                CmdEffect::EnterSource(client) => source_file_enter(client),
                CmdEffect::SourceFileDone(client) => {
                    let after = waiter_item(place.after);
                    if !after.is_null() {
                        cmdq_insert_after(after, source_file_done_item(client));
                    }
                }
                CmdEffect::RemoveSink(sink) => events_remove_sink(sink),
                CmdEffect::DetachClient { client, kill } => {
                    if let Some(c) = client_from_id(client) {
                        let msgtype = if kill { msgtype::MSG_DETACHKILL } else { msgtype::MSG_DETACH };
                        server_client_detach(c, msgtype);
                    }
                }
                CmdEffect::ExecClient { client, command } => {
                    if let Some(c) = client_from_id(client) {
                        // The command is bytes from the client, cut at a NUL.
                        let command = CString::new(command).unwrap_or_default();
                        server_client_exec(c, command.as_ptr().cast());
                    }
                }
                CmdEffect::Lock(target) => {
                    match target {
                        LockTarget::Server => server_lock(),
                        LockTarget::Session(id) => {
                            if let Some(s) = session_from_id(id) {
                                server_lock_session(s);
                            }
                        }
                        LockTarget::Client(id) => {
                            if let Some(c) = client_from_id(id) {
                                server_lock_client(c);
                            }
                        }
                    }
                    recalculate_sizes();
                }
                CmdEffect::SendKeys {
                    pane,
                    client,
                    through_client,
                    keys,
                    repeat,
                    after_item,
                } => {
                    let tc = client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
                    cmd_send_keys(item, pane, tc, through_client, &keys, repeat, after_item);
                }
                CmdEffect::SetModePrefix { pane, prefix } => {
                    if let Some(wp) = pane_from_id(pane)
                        && let Some(&wme) = (*wp).modes.first()
                    {
                        (*wme).prefix = prefix;
                    }
                }
                CmdEffect::ModeCommand { pane, client } => {
                    let tc = client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
                    if let Some(wp) = pane_from_id(pane)
                        && let Some(&wme) = (*wp).modes.first()
                        && let Some(command) = (*(*wme).mode).command
                    {
                        let target = cmdq_get_target(item);
                        let s = (*target).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
                        let event = cmdq_get_event(item);
                        let m = if (*event).m.valid { &raw mut (*event).m } else { null_mut() };
                        command(NonNull::new_unchecked(wme), tc, s, (*target).wl, cmd_get_args((*item).cmd), m);
                    }
                }
                CmdEffect::MouseKey { client } => {
                    let tc = client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
                    let m = &raw mut (*cmdq_get_event(item)).m;
                    let mut s = null_mut();
                    if let Some(wp) = cmd_mouse_pane(&*m, &raw mut s, null_mut()) {
                        window_pane_key(wp.as_ptr(), tc, s, (*cmdq_get_target(item)).wl, (*m).key, m);
                    }
                }
                CmdEffect::ResetPane(pane) => {
                    if let Some(wp) = pane_from_id(pane) {
                        colour_palette_clear(Some(&mut (*wp).term.palette));
                        input_reset_pane(wp, true);
                        (*wp).flags |= window_pane_flags::PANE_STYLECHANGED
                            | window_pane_flags::PANE_THEMECHANGED
                            | window_pane_flags::PANE_REDRAW;
                    }
                }
                CmdEffect::PipePane { pane, start } => {
                    if let Some(wp) = pane_from_id(pane)
                        && let Err(error) = crate::pane_pipe::pane_pipe_open(wp, start)
                    {
                        debug_assert!(failed.is_ok(), "two effects failed");
                        failed = Err(error.into());
                    }
                }
                CmdEffect::Pane(op) => match crate::pane_ops::pane_op_apply(item, op) {
                    Ok(crate::pane_ops::Applied::Done) => (),
                    Ok(crate::pane_ops::Applied::Wait) => place.waits = true,
                    Err(error) => {
                        debug_assert!(failed.is_ok(), "two effects failed");
                        failed = Err(error);
                    }
                },
                CmdEffect::Window(op) => {
                    if let Err(error) = crate::window_ops::window_op_apply(item, op) {
                        debug_assert!(failed.is_ok(), "two effects failed");
                        failed = Err(error);
                    }
                }
                CmdEffect::Mode(op) => crate::mode_ops::mode_op_apply(item, op),
                CmdEffect::Overlay(op) => crate::overlay_ops::overlay_op_apply(item, op),
                CmdEffect::ClientOutput { client, data } => {
                    if let Some(c) = client_from_id(client) {
                        if (*c).flags.intersects(client_flag::CONTROL) {
                            control_write!(c, "{}", String::from_utf8_lossy(&data));
                        } else {
                            file_print_buffer(c, data.as_ptr().cast_mut().cast(), data.len());
                            file_print!(c, "\n");
                        }
                    }
                }
                CmdEffect::Session(op) => {
                    if let Err(error) = crate::session_ops::session_op_apply(item, op) {
                        debug_assert!(failed.is_ok(), "two effects failed");
                        failed = Err(error);
                    }
                }
                CmdEffect::Refresh { client, change } => {
                    if let Some(tc) = client_from_id(client) {
                        cmd_refresh_client_apply(tc, change);
                    }
                }
                CmdEffect::KillServer => {
                    // As C: the server's own SIGTERM handler shuts it down.
                    libc::kill(std::process::id() as libc::pid_t, libc::SIGTERM);
                }
                CmdEffect::SuspendClient(client) => {
                    if let Some(c) = client_from_id(client) {
                        server_client_suspend(c);
                    }
                }
            }
        }
        failed
    }
}

/// Shows a line of run-shell's output: in view mode in `pane` if it is
/// there, else printed for `item` if there is one, else in view mode in
/// the active pane of `client`'s session or the best pane.
///
/// # Safety
/// `item` must be null or a valid queue item.
unsafe fn cmd_show_in_pane(item: *mut cmdq_item, client: Option<ClientId>, pane: Option<PaneId>, text: &[u8]) {
    unsafe {
        let mut wp = pane.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        if wp.is_null() {
            if !item.is_null() {
                cmdq_print_bytes(item, text);
                return;
            }
            let c = client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
            if !c.is_null() && !client_get_session(c).is_null() {
                wp = window_active_pane(winlink_window((*client_get_session(c)).curw_id()));
            }
            let mut fs: cmd_find_state = zeroed();
            if wp.is_null() && cmd_find_from_nothing(&raw mut fs, cmd_find_flags::empty()) == 0 {
                wp = fs.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
            }
            if wp.is_null() {
                return;
            }
        }
        let wme = (*wp).modes.first().copied().unwrap_or(null_mut());
        if wme.is_null() || (*wme).mode != &raw const WINDOW_VIEW_MODE {
            window_pane_set_mode(wp, null_mut(), &raw const WINDOW_VIEW_MODE, null_mut(), null_mut());
        }
        window_copy_add!(wp, 1, "{}", String::from_utf8_lossy(text));
    }
}

/// Changes the global environment (`session` None) or a session's.
///
/// # Safety
/// The session registry must hold valid sessions.
unsafe fn cmd_change_environ(session: Option<SessionId>, change: EnvironChange) {
    unsafe {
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
    place: Place,
    then: FileThen,
}

/// Prints a command's error: with `cmdq_error` for an item, as a status
/// message on the client of a detached context, the first letter upper
/// case (as if-shell and run-shell do without an item).
///
/// # Safety
/// The item of `place` must be valid or gone.
unsafe fn cmd_report_error(place: Place, error: &str) {
    unsafe {
        let item = waiter_item(place.item);
        if !item.is_null() {
            cmdq_error!(item, "{error}");
            return;
        }
        let c = place.client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
        let mut chars = error.chars();
        let text: String = match chars.next() {
            Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
            None => String::new(),
        };
        status_message_set!(c, -1, 1, false, false, "{}", text);
    }
}

/// Acts on a command's result at `place`: prints the error, or starts
/// what the command waits for. Returns what the queue does with the
/// item (nothing in a detached context).
///
/// # Safety
/// The item of `place` must be valid or gone.
unsafe fn cmd_finish(place: Place, result: CmdResult) -> cmd_retval {
    unsafe {
        let item = waiter_item(place.item);
        let file_path = |path: Vec<u8>| CString::new(path).unwrap_or_default();
        match result {
            Err(error) if error.is::<QuietError>() => cmd_retval::CMD_RETURN_ERROR,
            Err(error) => {
                cmd_report_error(place, &error.to_string());
                cmd_retval::CMD_RETURN_ERROR
            }
            Ok(CmdFlow::Done) if place.waits => cmd_retval::CMD_RETURN_WAIT,
            Ok(CmdFlow::Done) => cmd_retval::CMD_RETURN_NORMAL,
            Ok(CmdFlow::Stop) => cmd_retval::CMD_RETURN_STOP,
            Ok(CmdFlow::PaneInput(pane)) => {
                debug_assert!(!item.is_null(), "a detached context reads no input");
                let Some(wp) = pane_from_id(pane) else {
                    return cmd_retval::CMD_RETURN_NORMAL;
                };
                match window_pane_start_input(wp, item) {
                    Err(cause) => {
                        cmdq_error!(item, "{}", cause);
                        cmd_retval::CMD_RETURN_ERROR
                    }
                    Ok(0) => cmd_retval::CMD_RETURN_WAIT,
                    Ok(_) => cmd_retval::CMD_RETURN_NORMAL,
                }
            }
            Ok(CmdFlow::ReadFile { path, then }) => {
                debug_assert!(!item.is_null(), "a detached context reads no file");
                let path = file_path(path);
                let wait = Box::into_raw(Box::new(FileWait { place, then }));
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
                debug_assert!(!item.is_null(), "a detached context writes no file");
                let path = file_path(path);
                let wait = Box::into_raw(Box::new(FileWait { place, then }));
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
            Ok(CmdFlow::Wait { on, background }) => {
                // In the background the continuation runs detached, for
                // the target client (a prompt's for the client that
                // answers).
                let waits = !item.is_null() && !background;
                let at = if waits {
                    place
                } else if !item.is_null() {
                    let tc = cmdq_get_target_client(item);
                    Place::detached((!tc.is_null()).then(|| (*tc).id))
                } else {
                    place
                };
                let target = if item.is_null() { null_mut() } else { cmdq_get_target(item) };
                match cmd_start_wait(at, target, on) {
                    Err(error) => {
                        if item.is_null() {
                            // As run-shell's timer: the message as it is.
                            let c = place.client.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
                            status_message_set!(c, -1, 1, false, false, "{}", error);
                        } else {
                            cmdq_error!(item, "{error}");
                        }
                        cmd_retval::CMD_RETURN_ERROR
                    }
                    Ok(true) if waits => cmd_retval::CMD_RETURN_WAIT,
                    Ok(_) => cmd_retval::CMD_RETURN_NORMAL,
                }
            }
            Ok(CmdFlow::Channel { name, lock }) => {
                let c = if item.is_null() { null_mut() } else { cmdq_get_client(item) };
                debug_assert!(!c.is_null(), "wait-for checks for a client");
                if c.is_null() {
                    return cmd_retval::CMD_RETURN_ERROR;
                }
                let waiter = Waiter {
                    item: (*item).id,
                    client: (*c).id,
                };
                match wait_channel_start(waiter, &name, lock) {
                    WaitOutcome::Done => cmd_retval::CMD_RETURN_NORMAL,
                    WaitOutcome::Wait => cmd_retval::CMD_RETURN_WAIT,
                }
            }
            Ok(CmdFlow::Event {
                name,
                filter,
                verbose,
            }) => {
                let c = if item.is_null() { null_mut() } else { cmdq_get_client(item) };
                debug_assert!(!c.is_null(), "wait-for checks for a client");
                if c.is_null() {
                    return cmd_retval::CMD_RETURN_ERROR;
                }
                wait_event_start((*item).id, (*c).id, &name, filter, verbose);
                cmd_retval::CMD_RETURN_WAIT
            }
        }
    }
}

/// An event that wait-for -E waits for has fired: runs wait-for's
/// [`event_fired`](super::cmd_wait_for::event_fired) in the waiting
/// item's context, which prints the payload for -v and checks the -F
/// filter. Returns whether the item may go on. A waiter whose item has
/// gone (which cannot happen, see `waiter_item`) does not.
///
/// # Safety
/// The waiter's item must be valid or gone.
pub unsafe fn cmd_event_fired(waiter: &EventWaiter, payload: &Payload) -> bool {
    unsafe {
        let mut place = Place {
            item: Some(waiter.item),
            after: Some(waiter.item),
            client: None,
            waits: false,
        };
        if waiter_item(place.item).is_null() {
            return false;
        }
        let filter = waiter.filter.as_deref();
        let (go_on, failed) = cmd_with_ctx(&mut place, |ctx| {
            super::cmd_wait_for::event_fired(ctx, filter, waiter.verbose, payload)
        });
        debug_assert!(failed.is_ok(), "printing and expanding cannot fail");
        go_on
    }
}

/// Runs a continuation at `place`, then lets a waiting item go on unless
/// it waits again. Does nothing when the item has gone.
///
/// # Safety
/// The item of `place` must be valid or gone.
unsafe fn cmd_resume(mut place: Place, f: impl FnOnce(&mut CmdCtx<'_>) -> CmdResult) {
    unsafe {
        if place.item.is_some() && waiter_item(place.item).is_null() {
            return;
        }
        let result = cmd_with_ctx_result(&mut place, f);
        let retval = cmd_finish(place, result);
        if let Some(id) = place.item
            && retval != cmd_retval::CMD_RETURN_WAIT
        {
            cmdq_continue(id);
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
        let FileWait { place, then } = *Box::from_raw(data.cast::<FileWait>());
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
        cmd_resume(place, |ctx| then(ctx, done));
    }
}

thread_local! {
    /// The timers of commands waiting for a delay, by number, and the
    /// last number used. A timer takes its own entry out when it fires.
    static DELAYS: RefCell<(HashMap<u64, TimerHandle>, u64)> = RefCell::new((HashMap::new(), 0));
}

/// Starts what a command waits for, with the continuation to run at
/// `place`. `target` is the item's target (null in a detached context),
/// for a prompt's formats. Returns whether there is something to wait
/// for (a popup that does not open is not), or the error to print when
/// a job cannot start.
///
/// # Safety
/// `target` must be null or valid.
unsafe fn cmd_start_wait(place: Place, target: *mut cmd_find_state, on: WaitOn) -> Result<bool, String> {
    unsafe {
        match on {
            WaitOn::Delay { delay, then } => {
                cmd_start_delay(place, delay, then);
                Ok(true)
            }
            WaitOn::Job { job, then } => cmd_start_job(place, job, then).map(|()| true),
            WaitOn::Prompt { prompt, then } => {
                cmd_start_prompt(place, target, prompt, then);
                Ok(true)
            }
            WaitOn::Popup { popup, then } => {
                // The popup runs this when it closes, when the item of a
                // waiting place is valid or gone, as cmd_resume wants.
                let done = Box::new(move |status: i32| cmd_resume(place, |ctx| then(ctx, status)));
                Ok(crate::overlay_ops::popup_open(popup, done))
            }
        }
    }
}

/// Runs `then` at `place` after `delay`.
fn cmd_start_delay(place: Place, delay: std::time::Duration, then: DelayThen) {
    let key = DELAYS.with_borrow_mut(|(_, last)| {
        *last += 1;
        *last
    });
    // The timer fires once, the cell gives the continuation to it.
    let then = std::cell::Cell::new(Some(then));
    let handle = timer_add(
        delay,
        Box::new(move || {
            let handle = DELAYS.with_borrow_mut(|(timers, _)| timers.remove(&key));
            if let Some(then) = then.take() {
                // SAFETY: the item of a waiting place is valid or gone.
                unsafe { cmd_resume(place, then) };
            }
            drop(handle);
        }),
    );
    if let Some(handle) = handle {
        DELAYS.with_borrow_mut(|(timers, _)| timers.insert(key, handle));
    }
}

/// A command waiting for a job: given to `job_run` as its data.
struct JobWait {
    place: Place,
    then: Option<JobThen>,
}

/// Starts `job`, whose continuation runs at `place` when it is done.
///
/// # Safety
/// The registries must hold valid sessions.
unsafe fn cmd_start_job(place: Place, job: JobSpec, then: JobThen) -> Result<(), String> {
    unsafe {
        let command = CString::new(job.command.clone()).unwrap_or_default();
        let cwd = CString::new(job.cwd).unwrap_or_default();
        let s = job.session.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let mut flags = job_flag::empty();
        if job.show_stderr {
            flags |= job_flag::JOB_SHOWSTDERR;
        }
        if job.no_wait {
            flags |= job_flag::JOB_NOWAIT;
        }
        let wait = Box::into_raw(Box::new(JobWait {
            place,
            then: Some(then),
        }));
        let started = job_run(
            command.as_ptr().cast(),
            0,
            null_mut(),
            None,
            s,
            cwd.as_ptr().cast(),
            None,
            Some(cmd_job_done),
            Some(cmd_job_free),
            wait.cast(),
            flags,
            -1,
            -1,
        );
        if started.is_none() {
            drop(Box::from_raw(wait));
            return Err(format!("failed to run command: {}", String::from_utf8_lossy(&job.command)));
        }
        Ok(())
    }
}

/// The job callback: runs the continuation with how the job ended.
///
/// # Safety
/// The job's data must be a [`JobWait`].
unsafe fn cmd_job_done(job: JobId) {
    unsafe {
        let wait = job_get_data(job).cast::<JobWait>();
        let Some(then) = (*wait).then.take() else {
            return;
        };
        let place = (*wait).place;
        let evb = job_get_input(job);
        let output = if evb.is_null() || EVBUFFER_LENGTH(evb) == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(EVBUFFER_DATA(evb).cast::<u8>(), EVBUFFER_LENGTH(evb)).to_vec()
        };
        let done = JobDone {
            status: job_get_status(job),
            output,
        };
        cmd_resume(place, |ctx| then(ctx, done));
    }
}

/// Frees a job's [`JobWait`].
///
/// # Safety
/// `data` must be the `JobWait` given to `job_run`.
unsafe fn cmd_job_free(data: *mut c_void) {
    unsafe { drop(Box::from_raw(data.cast::<JobWait>())) }
}

/// A command waiting for a prompt: what a pane prompt holds as its
/// data, and the client as `prompt_wait` for a status line prompt.
pub struct PromptWait {
    place: Place,
    /// The pane of a pane prompt.
    pane: Option<PaneId>,
    then: PromptThen,
}

/// Opens `prompt`, whose continuation runs for each answer.
///
/// # Safety
/// `target` must be null or valid.
unsafe fn cmd_start_prompt(place: Place, target: *mut cmd_find_state, prompt: PromptSpec, then: PromptThen) {
    unsafe {
        let Some(c) = client_from_id(prompt.client) else {
            return;
        };
        let message = CString::new(prompt.message).unwrap_or_default();
        let input = CString::new(prompt.input).unwrap_or_default();
        let wait = Box::new(PromptWait {
            place,
            pane: prompt.pane,
            then,
        });
        match prompt.pane.and_then(|id| pane_from_id(id)) {
            Some(wp) => pane_prompt::window_pane_set_prompt(
                wp,
                c,
                target,
                message.as_ptr().cast(),
                input.as_ptr().cast(),
                cmd_prompt_input,
                cmd_prompt_free,
                Box::into_raw(wait),
                prompt.flags,
                prompt.ty,
            ),
            None => status_prompt_set(
                c,
                target,
                message.as_ptr().cast(),
                input.as_ptr().cast(),
                wait,
                prompt.flags,
                prompt.ty,
            ),
        }
    }
}

/// The callback of a pane prompt: [`cmd_prompt_answer`] for the C
/// string `s`. Returns 0 to close the prompt.
///
/// # Safety
/// `c` must be null or a valid client, `s` null or a C string.
unsafe fn cmd_prompt_input(c: *mut client, wait: NonNull<PromptWait>, s: *const u8, kind: KeyResult) -> i32 {
    unsafe {
        let text = (!s.is_null()).then(|| CStr::from_ptr(s.cast()).to_bytes().to_vec());
        match cmd_prompt_answer(c, wait.as_ptr(), text, kind) {
            CallbackResult::Close => 0,
            CallbackResult::Continue => 1,
        }
    }
}

/// The answer to a prompt: runs the continuation with it, at the
/// waiting item or detached for the client that answered, and does
/// what it replies.
///
/// # Safety
/// `c` must be null or a valid client and `wait` valid for the call.
pub unsafe fn cmd_prompt_answer(
    c: *mut client,
    wait: *mut PromptWait,
    text: Option<Vec<u8>>,
    kind: KeyResult,
) -> CallbackResult {
    unsafe {
        let client = (!c.is_null()).then(|| (*c).id);
        let mut place = (*wait).place;
        if place.item.is_none() {
            place.client = client;
        }
        let answer = PromptAnswer {
            text,
            kind,
            client,
            client_dead: !c.is_null() && (*c).flags.intersects(client_flag::DEAD),
        };
        let then = &mut (*wait).then;
        let (reply, failed) = cmd_with_ctx(&mut place, |ctx| then(ctx, answer));
        if let Err(error) = failed
            && !error.is::<QuietError>()
        {
            cmd_report_error(place, &error.to_string());
        }
        (*wait).place.after = place.after;
        match reply {
            PromptReply::Close => {
                if let Some(id) = (*wait).place.item.take() {
                    cmdq_continue(id);
                }
                CallbackResult::Close
            }
            PromptReply::Stay => CallbackResult::Continue,
            PromptReply::Next { message, input } => {
                let message = CString::new(message).unwrap_or_default();
                let input = CString::new(input).unwrap_or_default();
                match (*wait).pane {
                    Some(id) => {
                        if let Some(wp) = pane_from_id(id) {
                            pane_prompt::window_pane_update_prompt(wp, message.as_ptr().cast(), input.as_ptr().cast());
                        }
                    }
                    None => status_prompt_update(c, message.as_ptr().cast(), input.as_ptr().cast()),
                }
                CallbackResult::Continue
            }
        }
    }
}

/// Frees a prompt's [`PromptWait`]. A waiting item is not continued, as
/// in 3.8 (a prompt cleared without an answer leaves it waiting).
///
/// # Safety
/// `wait` must be the `PromptWait` given to the prompt.
unsafe fn cmd_prompt_free(wait: NonNull<PromptWait>) {
    unsafe { drop(Box::from_raw(wait.as_ptr())) }
}

/// send-keys' effect: sends `keys` `repeat` times, as C's
/// `cmd_send_keys_inject_string` does with the keys the command worked
/// out. The queue place for bindings starts at the item with
/// `after_item`, else at the end of the queue.
///
/// # Safety
/// `item` must be a valid queue item, `tc` null or a valid client.
unsafe fn cmd_send_keys(
    item: *mut cmdq_item,
    pane: PaneId,
    tc: *mut client,
    through_client: bool,
    keys: &[SentKey],
    repeat: u32,
    after_item: bool,
) {
    unsafe {
        let mut after = if after_item { item } else { null_mut() };
        for _ in 0..repeat {
            for sent in keys {
                // The pane may go while keys run (a binding killed it).
                if pane_from_id(pane).is_none() && !through_client {
                    return;
                }
                match sent {
                    SentKey::Key(key) => {
                        after = cmd_send_keys_inject_key(item, after, pane, tc, through_client, *key);
                    }
                    SentKey::Named { key, fallback } => {
                        after = cmd_send_keys_inject_key(item, after, pane, tc, through_client, *key);
                        if after.is_null() {
                            for &each in fallback {
                                after = cmd_send_keys_inject_key(item, after, pane, tc, through_client, each);
                            }
                        }
                    }
                    SentKey::Skip => after = item,
                }
            }
        }
    }
}

/// Sends one key (C's `cmd_send_keys_inject_key`): to `tc` as if typed
/// with `through_client`, through the key table of the pane's mode if
/// it has one, or else to the pane. Returns the new queue place: null
/// when the pane refused the key.
///
/// # Safety
/// `item` must be a valid queue item, `after` null or valid, `tc` null
/// or a valid client.
unsafe fn cmd_send_keys_inject_key(
    item: *mut cmdq_item,
    mut after: *mut cmdq_item,
    pane: PaneId,
    tc: *mut client,
    through_client: bool,
    key: key_code,
) -> *mut cmdq_item {
    unsafe {
        let target = cmdq_get_target(item);
        if through_client {
            if tc.is_null() {
                return item;
            }
            let event = key_event::new(key | KEYC_SENT);
            if after.is_null() {
                server_client_handle_key(tc, event, KeyBytes::default());
            } else if let Some(new_after) = server_client_handle_key_after(tc, event, after) {
                return new_after;
            }
            return item;
        }
        let Some(wp) = pane_from_id(pane) else {
            return null_mut();
        };
        let s = (*target).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl = (*target).wl;
        let wme = (*wp).modes.first().copied().unwrap_or(null_mut());
        if wme.is_null() || (*(*wme).mode).key_table.is_none() {
            if window_pane_key(wp, tc, s, wl, key, null_mut()) != 0 {
                return null_mut();
            }
            return item;
        }
        let name = ((*(*wme).mode).key_table.unwrap())(wme);
        let table = KeyTableRef::get_or_create(CStr::from_ptr(name.cast()).to_bytes());
        if let Some(bd) = key_bindings_get(&table, key) {
            after = key_bindings_dispatch(&bd, after, tc, null_mut(), target);
        }
        after
    }
}

/// refresh-client's effect: makes `change` to `tc`.
///
/// # Safety
/// `tc` must be a valid client.
unsafe fn cmd_refresh_client_apply(tc: *mut client, change: ClientRefresh) {
    unsafe {
        let pane = |id: PaneId| window_pane_find_by_id(id.0);
        match change {
            ClientRefresh::PanClear => {
                (*tc).pan_window = None;
                tty_update_client_offset(tc);
                server_redraw_client(tc);
            }
            ClientRefresh::Pan(direction, adjust) => {
                let s = client_get_session(tc);
                if !s.is_null() {
                    let tty = &raw mut (*tc).tty;
                    let w = winlink_window((*s).curw_id());
                    if (*tc).pan_window != Some(WindowId((*w).id)) {
                        (*tc).pan_window = Some(WindowId((*w).id));
                        (*tc).pan_ox = (*tty).oox;
                        (*tc).pan_oy = (*tty).ooy;
                    }
                    ((*tc).pan_ox, (*tc).pan_oy) = crate::cmd_::cmd_refresh_client::pan_offset(
                        direction,
                        adjust,
                        ((*tc).pan_ox, (*tc).pan_oy),
                        ((*w).state.sx, (*w).state.sy),
                        ((*tty).osx, (*tty).osy),
                    );
                }
                tty_update_client_offset(tc);
                server_redraw_client(tc);
            }
            ClientRefresh::QueryClipboard => tty_clipboard_query(&raw mut (*tc).tty),
            ClientRefresh::SetFlags(flags) => {
                if let Ok(flags) = CString::new(flags) {
                    server_client_set_flags(tc, flags.as_ptr().cast());
                }
            }
            ClientRefresh::PaneColour { pane: id, fg, colour } => {
                let wp = pane(id);
                if wp.is_null() {
                    return;
                }
                if fg {
                    (*wp).control_fg = colour;
                } else {
                    // A new background may be a new theme for the pane.
                    if colour != (*wp).control_bg {
                        (*wp).flags |= window_pane_flags::PANE_THEMECHANGED;
                    }
                    (*wp).control_bg = colour;
                }
            }
            ClientRefresh::PaneOutput { pane: id, state } => {
                let wp = pane(id);
                if wp.is_null() {
                    return;
                }
                match state {
                    PaneOutputState::On => control_set_pane_on(tc, wp),
                    PaneOutputState::Off => control_set_pane_off(tc, wp),
                    PaneOutputState::Continue => control_continue_pane(tc, wp),
                    PaneOutputState::Pause => control_pause_pane(tc, wp),
                }
            }
            ClientRefresh::Subscribe { name, target, format } => control_add_sub(tc, &name, target, &format),
            ClientRefresh::Unsubscribe(name) => control_remove_sub(tc, &name),
            ClientRefresh::WindowSize { window, size: Some((x, y)) } => {
                log_debug!("refresh-client: client {} window @{}: size {}x{}", (*tc).name, window, x, y);
                let cw = server_client_add_client_window(tc, window).as_ptr();
                (*cw).sx = x;
                (*cw).sy = y;
                (*tc).flags |= client_flag::WINDOWSIZECHANGED;
                recalculate_sizes_now(1);
            }
            ClientRefresh::WindowSize { window, size: None } => {
                let cw = server_client_get_client_window(tc, window);
                if !cw.is_null() {
                    log_debug!("refresh-client: client {} window @{}: no size", (*tc).name, window);
                    (*cw).sx = 0;
                    (*cw).sy = 0;
                    recalculate_sizes_now(1);
                }
            }
            ClientRefresh::Size(x, y) => {
                tty_set_size(&raw mut (*tc).tty, x, y, 0, 0);
                (*tc).flags |= client_flag::SIZECHANGED;
                recalculate_sizes_now(1);
            }
            ClientRefresh::Redraw { status_only } => {
                (*tc).flags |= client_flag::STATUSFORCE;
                if status_only {
                    server_status_client(tc);
                } else {
                    server_redraw_client(tc);
                }
            }
        }
    }
}
