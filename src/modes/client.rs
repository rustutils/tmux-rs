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
use crate::cmd::find::CmdFindState;
use crate::format::draw::format_draw;
use crate::format::env::format_engine_expand;
use crate::format::{
    FORMAT_NONE, FormatFlags, format_add, format_create, format_create_defaults, format_defaults,
    format_expand, format_single, format_true,
};
use crate::keys::codes::{KEYC_NONE, KeyCode};
use crate::keys::mouse::MouseEvent;
use crate::keys::string::key_string_lookup_name;
use crate::links::WinlinkId;
use crate::modes::mode_tree::help::CLIENT;
use crate::modes::mode_tree::{
    ChooseMode, ModeMenuItem, ModeTree, ModeTreeCallbacks, mode_tree_add, mode_tree_arg,
    mode_tree_build, mode_tree_current_line, mode_tree_down, mode_tree_draw, mode_tree_each_tagged,
    mode_tree_enter, mode_tree_free, mode_tree_is_current, mode_tree_key, mode_tree_leave,
    mode_tree_of, mode_tree_resize, mode_tree_run_command, mode_tree_start, mode_tree_template,
    mode_tree_view_name, mode_tree_zoom,
};
use crate::modes::tree::preview;
use crate::screen::Screen;
use crate::screen::write::{BoxLines, PenWriter};
use crate::server::client::{
    CLIENT_UNATTACHEDFLAGS, Client, client_from_id, client_get_session, server_client_detach,
    server_client_how_many, server_client_suspend,
};
use crate::session::Session;
use crate::sort::get::sort_get_clients;
use crate::sort::{SortCriteria, SortOrder};
use crate::status::{status_at_line, status_line_size};
use crate::style::style_apply;
use crate::tty::term::TermFlags;
use crate::window::mode::{LegacyMode, ModeInit};
use crate::window::{
    PaneId, WindowMode, WindowModeEntry, WindowModeFlags, WindowPane, WindowPaneFlags,
    pane_id_from_ptr, pane_ptr_from_id, window_active_pane, window_pane_ptr,
    window_pane_reset_mode, winlink_window,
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
    commands: false,
    init: ModeInit::Legacy(&LegacyMode {
        init: window_client_init,
        free: window_client_free,
        resize: window_client_resize,
        update: Some(window_client_update),
        style_changed: None,
        key: Some(window_client_key),
        key_table: None,
        command: None,
        formats: None,
    }),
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
    filter: Option<&[u8]>,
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

            if let Some(filter) = filter {
                let cp = format_single(null_mut(), filter, c, null_mut(), None, null_mut());
                if !format_true(cp.to_bytes()) {
                    continue;
                }
            }

            let text = format_single(
                null_mut(),
                data.format.to_bytes(),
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
/// `c` must be a live client with a session and `w` a writer with the
/// cursor at the preview.
unsafe fn window_client_draw_info(c: *mut Client, w: &mut PenWriter<'_>, sx: u32, sy: u32) {
    unsafe {
        let (cx, cy) = (w.screen().cx, w.screen().cy);
        let win = winlink_window((*client_get_session(c)).curw_id());

        let mut ft = format_create_defaults(null_mut(), c, null_mut(), None, null_mut());
        let invalid = (*c).with_tty_term(|t| t.flags.contains(TermFlags::TERM_INVALIDMS));
        format_add!(&mut ft, "clipboard_invalid", "{}", invalid as i32);

        let mut i = 0;
        for line in preview::info::CLIENT.iter().take(sy as usize) {
            let expanded = format_engine_expand(&ft, line.as_bytes(), false);
            w.cursor_to(cx, cy + i);
            format_draw(w, &GRID_DEFAULT_CELL, sx, &expanded, None, false);
            i += 1;
        }
        if sx > 14 && i < sy {
            let mut gc = GRID_DEFAULT_CELL;
            style_apply(&mut gc, (*win).options, "tree-mode-border-style", None);
            w.cursor_to(cx + 14, cy + i);
            w.vline(sy - i, false, false, Some(&gc));
        }
    }
}

/// Draws a client's preview: its active pane (with -h not the mode's
/// own, its last pane then), the line under it and its status line, or
/// its info view.
///
/// # Safety
/// `w` must have the cursor at the preview.
pub unsafe fn window_client_draw(mode: &ClientMode, item: &Line, w: &mut PenWriter<'_>, sx: u32, sy: u32) {
    unsafe {
        let c = window_client_item_client(item);
        if c.is_null() {
            return;
        }
        let (cx, cy) = (w.screen().cx, w.screen().cy);

        if client_get_session(c).is_null() || (*c).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
            return;
        }
        if mode.data().preview_is_info {
            window_client_draw_info(c, w, sx, sy);
            return;
        }
        let win = winlink_window((*client_get_session(c)).curw_id());
        let mut wp = window_active_pane(win);
        if mode.data().hides(PaneId((*wp).id)) {
            wp = window_pane_ptr((*win).state.panes.last_active());
        }

        let layout = Layout::new(sy, status_line_size(c), status_at_line(c) == 0);

        w.cursor_to(cx, cy + layout.pane_at);
        if !wp.is_null() {
            w.preview(&(*wp).term.base, sx, layout.pane_rows);
        }

        w.cursor_to(cx, cy + layout.rule_at);
        let mut gc = GRID_DEFAULT_CELL;
        style_apply(&mut gc, (*win).options, "tree-mode-border-style", None);
        w.hline(sx, false, false, BoxLines::Default, Some(&gc));

        w.cursor_to(cx, cy + layout.status_at);
        w.fast_copy(&*(*c).status.base_mut(), 0, 0, sx, layout.status_rows);
    }
}

pub unsafe fn window_client_menu(mode: &ClientMode, c: *mut Client, key: KeyCode) {
    unsafe {
        let wp: *mut WindowPane = pane_ptr_from_id(mode.pane());

        if let Some(wme) = NonNull::new((*wp).mode_ptr())
            && mode.is((*wme.as_ptr()).data)
        {
            window_client_key(wme, c, null_mut(), None, key, None);
        }
    }
}

pub unsafe fn window_client_get_key(
    mode: &ClientMode,
    item: &Line,
    line: u32,
) -> KeyCode {
    unsafe {
        let mut ft = format_create(null_mut(), null_mut(), FORMAT_NONE, FormatFlags::empty());
        format_defaults(&mut ft, window_client_item_client(item), None, None, None);
        format_add!(&mut ft, "line", "{line}");

        let expanded = format_expand(&ft, mode.data().key_format.to_bytes());
        key_string_lookup_name(expanded.to_bytes())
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
                help: Some(&CLIENT),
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
    m: Option<&MouseEvent>,
) {
    unsafe {
        let wp = pane_ptr_from_id((*wme.as_ptr()).wp);
        let Some(mode) = mode_tree_of::<Clients, Line>(wme) else {
            return;
        };

        let (mut finished, _) = mode_tree_key(&mode, c, &mut key, m);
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
                mode_tree_run_command(c, null_mut(), command.to_bytes(), ttyname.as_deref());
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
