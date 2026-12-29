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
use std::rc::Rc;
use std::ptr::null_mut;

use tmux_grid::GRID_DEFAULT_CELL;
use tmux_protocol::MsgType;

use crate::arguments::args_has;
use crate::format::draw::format_draw;
use crate::format::env::format_engine_expand;
use crate::format::{
    FORMAT_NONE, FormatFlags, format_add, format_create, format_create_defaults, format_defaults,
    format_expand, format_single, format_true,
};
use crate::keys::codes::{KEYC_NONE, KeyCode};
use crate::keys::mouse::MouseEvent;
use crate::keys::string::key_string_lookup_name;
use crate::modes::mode_tree::help::CLIENT;
use crate::modes::mode_tree::{ChooseMode, ModeMenuItem, ModeTree, ModeTreeCallbacks, mode_tree_add, mode_tree_arg, mode_tree_build, mode_tree_current_line, mode_tree_down, mode_tree_draw, mode_tree_each_tagged, mode_tree_is_current, mode_tree_key, mode_tree_run_command, mode_tree_start, mode_tree_template, mode_tree_view_name, mode_tree_zoom, ChooseKind, mode_tree_entry, mode_tree_key_if_shown};
use crate::modes::tree::preview;
use crate::screen::write::{BoxLines, PenWriter};
use crate::server::client::{CLIENT_UNATTACHEDFLAGS, Client, ClientId, client_session, server_client_detach, server_client_how_many, server_client_suspend};
use crate::server::state::{with_client, with_client_mut, with_client_opt, with_window};
use crate::sort::get::sort_get_clients;
use crate::sort::{SortCriteria, SortOrder};
use crate::status::{status_at_line, status_line_size};
use crate::style::style_apply;
use crate::tty::term::TermFlags;
use crate::window::mode::{ModeCtx, ModeStart, WindowModeImpl};
use crate::window::{WindowMode, WindowModeFlags, WindowPaneFlags, pane_screen, pane_set_flags, window_active, window_options, window_pane_reset_mode, winlink_window_id};
use crate::session::session_curw_id;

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
    init: window_client_init,
};

/// What client mode does besides its tree.
static WINDOW_CLIENT_KIND: ChooseKind<Clients, Line> = ChooseKind {
    key: window_client_key,
    update: window_client_update,
    leave: None,
};

/// The orders the O key cycles through, as 3.8's
/// `window_client_order_seq`.
static WINDOW_CLIENT_ORDER_SEQ: [SortOrder; 4] = [
    SortOrder::Name,
    SortOrder::Size,
    SortOrder::Creation,
    SortOrder::Activity,
];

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

        for id in sort_get_clients(sort_crit) {
            // The line is made with the client lent, and added after.
            let line = with_client(id, |c| {
                if client_session(c).is_none() || c.flags.intersects(CLIENT_UNATTACHEDFLAGS) {
                    return None;
                }
                let item = Line {
                    client: c.id,
                    ttyname: c.ttyname.clone(),
                };

                if let Some(filter) = filter {
                    let cp = format_single(null_mut(), filter, Some(c), None, None, None);
                    if !format_true(cp.as_slice()) {
                        return None;
                    }
                }

                let text =
                    format_single(null_mut(), data.format.to_bytes(), Some(c), None, None, None);
                Some((item, c.name.clone(), text))
            });
            let Some(Some((item, name, text))) = line else {
                continue;
            };
            // The client's ID is its tag, which keeps its tagged state
            // (3.8 uses its address).
            mode_tree_add(tree, None, item, id.0, name.as_str(), text.as_slice(), None);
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
unsafe fn window_client_draw_info(c: &Client, w: &mut PenWriter<'_>, sx: u32, sy: u32) {
    unsafe {
        let (cx, cy) = (w.screen().cx, w.screen().cy);
        let win = winlink_window_id(session_curw_id(client_session(c)));

        let mut ft = format_create_defaults(null_mut(), Some(c), None, None, None);
        let invalid = c.with_tty_term(|t| t.flags.contains(TermFlags::TERM_INVALIDMS));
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
            style_apply(&mut gc, window_options(win), "tree-mode-border-style", None);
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
    // The client of the line is only read, and nothing is drawn when it
    // is gone.
    with_client(item.client, |c| unsafe {
        let (cx, cy) = (w.screen().cx, w.screen().cy);

        if client_session(c).is_none() || c.flags.intersects(CLIENT_UNATTACHEDFLAGS) {
            return;
        }
        if mode.data().preview_is_info {
            window_client_draw_info(c, w, sx, sy);
            return;
        }
        let win = winlink_window_id(session_curw_id(client_session(c)));
        let mut wp = window_active(win);
        if wp.is_some_and(|wp| mode.data().hides(wp)) {
            wp = with_window(win, |w| w.state.panes.last_active()).flatten();
        }

        let layout = Layout::new(sy, status_line_size(c), status_at_line(c) == 0);

        w.cursor_to(cx, cy + layout.pane_at);
        if let Some(base) = wp.and_then(pane_screen) {
            w.preview(&base.borrow(), sx, layout.pane_rows);
        }

        w.cursor_to(cx, cy + layout.rule_at);
        let mut gc = GRID_DEFAULT_CELL;
        style_apply(&mut gc, window_options(win), "tree-mode-border-style", None);
        w.hline(sx, false, false, BoxLines::Default, Some(&gc));

        w.cursor_to(cx, cy + layout.status_at);
        w.fast_copy(c.status.base(), 0, 0, sx, layout.status_rows);
    });
}

pub unsafe fn window_client_menu(mode: &ClientMode, c: Option<ClientId>, key: KeyCode) {
    unsafe {
        mode_tree_key_if_shown(mode, c, key);
    }
}

pub unsafe fn window_client_get_key(
    mode: &ClientMode,
    item: &Line,
    line: u32,
) -> KeyCode {
    unsafe {
        let mut ft = format_create(None, null_mut(), FORMAT_NONE, FormatFlags::empty());
        with_client_opt(Some(item.client), |c| format_defaults(&mut ft, c, None, None, None));
        format_add!(&mut ft, "line", "{line}");

        let expanded = format_expand(&ft, mode.data().key_format.to_bytes());
        key_string_lookup_name(expanded.as_slice())
    }
}

unsafe fn window_client_init(ctx: &ModeCtx, start: ModeStart<'_>) -> Option<Box<dyn WindowModeImpl>> {
    unsafe {
        let args = start.args;
        let wp = ctx.wp;

        let preview_is_info = args.is_some_and(|a| args_has(a, 'i'));
        let data = Clients {
            pane: Some(wp),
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
        mode_tree_zoom(&mode, args);
        mode_tree_view_name(&mode, mode.data().view());

        mode_tree_build(&mode);
        mode_tree_draw(&mode);

        mode_tree_entry(mode, &WINDOW_CLIENT_KIND)
    }
}

unsafe fn window_client_update(mode: &ChooseMode<Clients, Line>) {
    unsafe {

        mode_tree_build(mode);
        mode_tree_draw(mode);
        if let Some(wp) = mode.pane() {
            pane_set_flags(wp, WindowPaneFlags::PANE_REDRAW);
        }
    }
}

pub unsafe fn window_client_do_detach(
    mode: &ClientMode,
    item: &Line,
    _c: Option<ClientId>,
    key: KeyCode,
) {
    unsafe {
        if mode_tree_is_current(mode, item) {
            mode_tree_down(mode, 0);
        }
        // Nothing happens to a client that is gone.
        with_client_mut(item.client, |c| match Away::of(key) {
            Some(Away::Detach) => server_client_detach(c, MsgType::Detach),
            Some(Away::Kill) => server_client_detach(c, MsgType::DetachKill),
            Some(Away::Suspend) => server_client_suspend(c),
            None => (),
        });
    }
}

unsafe fn window_client_key(
    mode: Rc<ChooseMode<Clients, Line>>,
    c: Option<ClientId>,
    mut key: KeyCode,
    m: Option<&MouseEvent>,
) {
    unsafe {
        let wp = mode.pane();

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
            if let Some(wp) = wp {
                window_pane_reset_mode(wp);
            }
        } else {
            mode_tree_draw(&mode);
            if let Some(wp) = wp {
                pane_set_flags(wp, WindowPaneFlags::PANE_REDRAW);
            }
        }
    }
}
