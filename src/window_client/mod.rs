// Copyright (c) 2017 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use std::ptr::{NonNull, null_mut};

use tmux_grid::GRID_DEFAULT_CELL;
use tmux_protocol::MsgType;

use crate::arguments::{Args, args_has};
use crate::format::{
    FORMAT_NONE, FormatFlags, format_add, format_create, format_create_defaults, format_defaults,
    format_expand, format_free, format_single_bytes, format_true,
};
use crate::format_draw::format_draw;
use crate::key_string::key_string_lookup_string;
use crate::links::WinlinkId;
use crate::mode_tree::{
    ChooseMode, ModeTree, ModeTreeCallbacks, mode_tree_add, mode_tree_arg, mode_tree_build,
    mode_tree_current_line, mode_tree_down, mode_tree_draw, mode_tree_each_tagged, mode_tree_enter,
    mode_tree_free, mode_tree_is_current, mode_tree_key, mode_tree_leave, mode_tree_of,
    mode_tree_resize, mode_tree_run_command, mode_tree_start, mode_tree_template,
    mode_tree_view_name, mode_tree_zoom,
};
use crate::screen_write::{
    screen_write_cursormove, screen_write_fast_copy, screen_write_hline, screen_write_preview,
    screen_write_vline,
};
use crate::server_client::{
    client_from_id, client_get_session, server_client_detach, server_client_how_many,
    server_client_suspend,
};
use crate::sort::{SortCriteria, SortOrder};
use crate::sort_get::sort_get_clients;
use crate::status::{status_at_line, status_line_size};
use crate::style::style_apply;
use crate::window::{
    pane_id_from_ptr, pane_ptr_from_id, window_active_pane, window_pane_ptr,
    window_pane_reset_mode, winlink_window,
};
use crate::{
    BoxLines, CLIENT_UNATTACHEDFLAGS, Client, CmdFindState, KEYC_NONE, KeyCode, ModeMenuItem,
    MouseEvent, PaneId, Screen, ScreenWriteCtx, Session, TermFlags, WindowMode, WindowModeEntry,
    WindowModeFlags, WindowPane, WindowPaneFlags, tree_preview,
};

mod state;
use self::state::{Away, Clients, KeyAction, Layout, Line};

static WINDOW_CLIENT_DEFAULT_COMMAND: &str = "detach-client -t '%%'";
static WINDOW_CLIENT_DEFAULT_FORMAT: &str =
    "#[fg=themelightgrey]#{t/p:client_activity}: session #[default]#{session_name}";
static WINDOW_CLIENT_DEFAULT_KEY_FORMAT: &str =
    "#{?#{e|<:#{line},10},#{line},#{e|<:#{line},36},M-#{a:#{e|+:97,#{e|-:#{line},10}}}}";

static WINDOW_CLIENT_MENU_ITEMS: [ModeMenuItem; 8] = [
    ModeMenuItem::new("Detach", b'd' as _),
    ModeMenuItem::new("Detach Tagged", b'D' as _),
    ModeMenuItem::new("", KEYC_NONE),
    ModeMenuItem::new("Tag", b't' as _),
    ModeMenuItem::new("Tag All", b'\x14' as _),
    ModeMenuItem::new("Tag None", b'T' as _),
    ModeMenuItem::new("", KEYC_NONE),
    ModeMenuItem::new("Cancel", b'q' as _),
];

pub static WINDOW_CLIENT_MODE: WindowMode = WindowMode {
    name: "client-mode",
    flags: WindowModeFlags::empty(),
    default_format: Some(WINDOW_CLIENT_DEFAULT_FORMAT),

    init: window_client_init,
    free: window_client_free,
    resize: window_client_resize,
    update: Some(window_client_update),
    style_changed: None,
    key: Some(window_client_key),
    key_table: None,
    command: None,
    formats: None,
};

/// The orders the O key cycles through, as 3.8's
/// `window_client_order_seq`.
static WINDOW_CLIENT_ORDER_SEQ: [SortOrder; 4] = [
    SortOrder::Name,
    SortOrder::Size,
    SortOrder::Creation,
    SortOrder::Activity,
];

/// The client of a line, or null when it is gone.
///
/// # Safety
/// As `client_from_id`.
unsafe fn window_client_item_client(item: &Line) -> *mut Client {
    unsafe { client_from_id(item.client).unwrap_or(null_mut()) }
}

/// The client mode.
type ClientMode = ChooseMode<Clients, Line>;

/// The client mode's build callback: the attached clients with a session
/// in the order of `sort_crit` (`sort_get_clients`), filtered by `filter`.
///
/// # Safety
/// `filter` must be null or NUL terminated.
pub unsafe fn window_client_build(
    mode: &ClientMode,
    tree: &mut ModeTree<Line>,
    sort_crit: &SortCriteria,
    _tag: &mut u64,
    filter: *const u8,
) {
    unsafe {
        let data = mode.data();

        for c in sort_get_clients(sort_crit) {
            if client_get_session(c).is_null() || (*c).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
                continue;
            }
            let item = Line {
                client: (*c).id,
                ttyname: (*c).ttyname.clone(),
            };

            if !filter.is_null() {
                let cp = format_single_bytes(null_mut(), filter, c, null_mut(), None, null_mut());
                if !format_true(cp.as_ptr().cast()) {
                    continue;
                }
            }

            let text = format_single_bytes(
                null_mut(),
                data.format.as_ptr().cast(),
                c,
                null_mut(),
                None,
                null_mut(),
            );
            // The client's ID is its tag, which keeps its tagged state
            // (3.8 uses its address).
            mode_tree_add(tree, None, item, (*c).id.0, (*c).name.as_str(), text.as_ptr().cast(), None);
        }
    }
}

/// The info view of a client (`window_client_draw_info`): its
/// terminal, its features and the options that need them, then the line
/// after the keys down to the bottom.
///
/// # Safety
/// `c` must be a live client with a session and `ctx` a started context
/// with the cursor at the preview.
unsafe fn window_client_draw_info(c: *mut Client, ctx: *mut ScreenWriteCtx, sx: u32, sy: u32) {
    unsafe {
        let (cx, cy) = ((*(*ctx).s).cx, (*(*ctx).s).cy);
        let w = winlink_window((*client_get_session(c)).curw_id());

        let ft = format_create_defaults(null_mut(), c, null_mut(), None, null_mut());
        let invalid = (*c).with_tty_term(|t| t.flags.contains(TermFlags::TERM_INVALIDMS));
        format_add!(ft, "clipboard_invalid", "{}", invalid as i32);

        let mut i = 0;
        for line in tree_preview::info::CLIENT.iter().take(sy as usize) {
            let expanded = crate::format_env::format_engine_expand(ft, line.as_bytes(), false);
            screen_write_cursormove(ctx, cx as i32, (cy + i) as i32, 0);
            format_draw(ctx, &GRID_DEFAULT_CELL, sx, &expanded, null_mut(), 0);
            i += 1;
        }
        if sx > 14 && i < sy {
            let mut gc = GRID_DEFAULT_CELL;
            style_apply(&mut gc, (*w).options, "tree-mode-border-style", null_mut());
            screen_write_cursormove(ctx, (cx + 14) as i32, (cy + i) as i32, 0);
            screen_write_vline(ctx, sy - i, 0, 0, &gc);
        }
        format_free(ft);
    }
}

/// Draws a client's preview: its active pane (with -h not the mode's
/// own, its last pane then), the line under it and its status line, or
/// its info view.
///
/// # Safety
/// `ctx` must be a started context with the cursor at the preview.
pub unsafe fn window_client_draw(
    mode: &ClientMode,
    item: &Line,
    ctx: *mut ScreenWriteCtx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let c = window_client_item_client(item);
        if c.is_null() {
            return;
        }
        let s = (*ctx).s;

        let cx = (*s).cx;
        let cy = (*s).cy;

        if client_get_session(c).is_null() || (*c).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
            return;
        }
        if mode.data().preview_is_info {
            window_client_draw_info(c, ctx, sx, sy);
            return;
        }
        let w = winlink_window((*client_get_session(c)).curw_id());
        let mut wp = window_active_pane(w);
        if mode.data().hides(PaneId((*wp).id)) {
            wp = window_pane_ptr((*w).state.panes.last_active());
        }

        let layout = Layout::new(sy, status_line_size(c), status_at_line(c) == 0);

        screen_write_cursormove(ctx, cx as i32, (cy + layout.pane_at) as i32, 0);
        if !wp.is_null() {
            screen_write_preview(ctx, &raw mut (*wp).term.base, sx, layout.pane_rows);
        }

        screen_write_cursormove(ctx, cx as i32, (cy + layout.rule_at) as i32, 0);
        let mut gc = GRID_DEFAULT_CELL;
        style_apply(&mut gc, (*w).options, "tree-mode-border-style", null_mut());
        screen_write_hline(ctx, sx, 0, 0, BoxLines::Default, &gc);

        screen_write_cursormove(ctx, cx as i32, (cy + layout.status_at) as i32, 0);
        screen_write_fast_copy(ctx, (*c).status.base_mut(), 0, 0, sx, layout.status_rows);
    }
}

pub unsafe fn window_client_menu(mode: &ClientMode, c: *mut Client, key: KeyCode) {
    unsafe {
        let wp: *mut WindowPane = pane_ptr_from_id(mode.pane());

        if let Some(wme) = (*wp).modes.first().copied().and_then(NonNull::new)
            && mode.is((*wme.as_ptr()).data)
        {
            window_client_key(wme, c, null_mut(), None, key, null_mut());
        }
    }
}

pub unsafe fn window_client_get_key(
    mode: &ClientMode,
    item: &Line,
    line: u32,
) -> KeyCode {
    unsafe {
        let ft = format_create(null_mut(), null_mut(), FORMAT_NONE, FormatFlags::empty());
        format_defaults(ft, window_client_item_client(item), None, None, None);
        format_add!(ft, "line", "{line}");

        let expanded = format_expand(ft, mode.data().key_format.as_ptr().cast());
        let key = key_string_lookup_string(expanded.as_ptr().cast());
        format_free(ft);
        key
    }
}

pub unsafe fn window_client_init(
    wme: NonNull<WindowModeEntry>,
    _fs: *mut CmdFindState,
    args: Option<&Args>,
) -> *mut Screen {
    unsafe {
        let wp: *mut WindowPane = pane_ptr_from_id((*wme.as_ptr()).wp);

        let preview_is_info = args.is_some_and(|a| args_has(a, 'i'));
        let data = Clients {
            pane: pane_id_from_ptr(wp),
            format: mode_tree_arg(args, 'F', WINDOW_CLIENT_DEFAULT_FORMAT),
            key_format: mode_tree_arg(args, 'K', WINDOW_CLIENT_DEFAULT_KEY_FORMAT),
            command: mode_tree_template(args, WINDOW_CLIENT_DEFAULT_COMMAND),
            hide_this_pane: args.is_some_and(|a| args_has(a, 'h')),
            preview_is_info,
        };

        let mode = mode_tree_start(
            wp,
            args,
            ModeTreeCallbacks {
                build: window_client_build,
                draw: window_client_draw,
                search: None,
                menu: Some(window_client_menu),
                height: None,
                key: Some(window_client_get_key),
                swap: None,
                help: Some(&crate::mode_tree::help::CLIENT),
            },
            data,
            WINDOW_CLIENT_MENU_ITEMS.as_slice(),
            &WINDOW_CLIENT_ORDER_SEQ,
        );
        let s = mode_tree_enter(wme, &mode);
        mode_tree_zoom(&mode, args);
        mode_tree_view_name(&mode, mode.data().view());

        mode_tree_build(&mode);
        mode_tree_draw(&mode);

        s
    }
}

pub unsafe fn window_client_free(wme: NonNull<WindowModeEntry>) {
    unsafe {
        if let Some(mode) = mode_tree_leave::<Clients, Line>(wme) {
            mode_tree_free(&mode);
        }
    }
}

pub unsafe fn window_client_resize(wme: NonNull<WindowModeEntry>, sx: u32, sy: u32) {
    unsafe {
        if let Some(mode) = mode_tree_of::<Clients, Line>(wme) {
            mode_tree_resize(&mode, sx, sy);
        }
    }
}

pub unsafe fn window_client_update(wme: NonNull<WindowModeEntry>) {
    unsafe {
        let Some(mode) = mode_tree_of::<Clients, Line>(wme) else {
            return;
        };

        mode_tree_build(&mode);
        mode_tree_draw(&mode);
        (*pane_ptr_from_id(mode.pane())).flags |= WindowPaneFlags::PANE_REDRAW;
    }
}

pub unsafe fn window_client_do_detach(
    mode: &ClientMode,
    item: &Line,
    _c: *mut Client,
    key: KeyCode,
) {
    unsafe {
        if mode_tree_is_current(mode, item) {
            mode_tree_down(mode, 0);
        }
        let c = window_client_item_client(item);
        if c.is_null() {
            return;
        }
        match Away::of(key) {
            Some(Away::Detach) => server_client_detach(c, MsgType::Detach),
            Some(Away::Kill) => server_client_detach(c, MsgType::DetachKill),
            Some(Away::Suspend) => server_client_suspend(c),
            None => (),
        }
    }
}

pub unsafe fn window_client_key(
    wme: NonNull<WindowModeEntry>,
    c: *mut Client,
    _: *mut Session,
    _wl: Option<WinlinkId>,
    mut key: KeyCode,
    m: *mut MouseEvent,
) {
    unsafe {
        let wp = pane_ptr_from_id((*wme.as_ptr()).wp);
        let Some(mode) = mode_tree_of::<Clients, Line>(wme) else {
            return;
        };

        let mut finished = mode_tree_key(&mode, c, &mut key, m, None, None) != 0;
        let current = mode_tree_current_line(&mode).map(|(line, _)| line);
        let action = mode.data_mut().key(key, current.as_ref());
        match action {
            KeyAction::None => (),
            KeyAction::Detach { tagged: false, .. } => {
                if let Some(current) = &current {
                    window_client_do_detach(&mode, current, c, key);
                }
                mode_tree_build(&mode);
            }
            KeyAction::Detach { tagged: true, .. } => {
                mode_tree_each_tagged(&mode, window_client_do_detach, c, key, 0);
                mode_tree_build(&mode);
            }
            KeyAction::View(view) => {
                mode_tree_view_name(&mode, view);
                mode_tree_build(&mode);
            }
            KeyAction::Choose(ttyname) => {
                let command = mode.data().command.clone();
                mode_tree_run_command(c, null_mut(), command.as_ptr().cast(), ttyname.as_deref());
                finished = true;
            }
        }

        if finished || server_client_how_many() == 0 {
            window_pane_reset_mode(wp);
        } else {
            mode_tree_draw(&mode);
            (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
        }
    }
}
