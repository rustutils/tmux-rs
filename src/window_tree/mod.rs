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
use std::ffi::{CStr, CString};
use std::mem::zeroed;
use std::ptr::{NonNull, null_mut};
use std::rc::Rc;

use tmux_grid::{GRID_DEFAULT_CELL, GridAttr, GridCell};

use crate::arguments::{Args, args_has};
use crate::cmd::cmd_find::cmd_find_from_winlink_pane;
use crate::cmd::cmd_queue::{CmdqItem, NewItems, cmdq_append, cmdq_get_client, cmdq_get_closure};
use crate::format::{
    FORMAT_NONE, FORMAT_PANE, FORMAT_WINDOW, FormatFlags, FormatTree, format_add, format_create,
    format_defaults, format_expand, format_free, format_single, format_true,
};
use crate::format_draw::format_draw;
use crate::key_string::key_string_lookup_string;
use crate::links::{Winlink, WinlinkId};
use crate::mode_tree::{
    ChooseMode, ModePromptCallback, ModeTree, ModeTreeCallbacks, TreeItemId, mode_tree_add,
    mode_tree_arg, mode_tree_build, mode_tree_count_tagged, mode_tree_draw, mode_tree_each_tagged,
    mode_tree_enter, mode_tree_expand, mode_tree_expand_current, mode_tree_free,
    mode_tree_get_current, mode_tree_key, mode_tree_leave, mode_tree_of, mode_tree_resize,
    mode_tree_run_command, mode_tree_set_current, mode_tree_set_prompt, mode_tree_start,
    mode_tree_template, mode_tree_view_name, mode_tree_zoom, search_contains,
};
use crate::options::Options;
use crate::osdep::osdep_get_name;
use crate::prompt::{CallbackResult, answered_yes};
use crate::prompt_history::PromptType;
use crate::resize::recalculate_sizes;
use crate::screen_write::{
    screen_write_box, screen_write_clearcharacter, screen_write_cursormove, screen_write_hline,
    screen_write_preview, screen_write_putc, screen_write_puts, screen_write_vline,
};
use crate::server::{server_clear_marked, server_set_marked};
use crate::server_fn::{
    server_destroy_session, server_kill_pane, server_kill_window, server_redraw_session_group,
    server_renumber_all,
};
use crate::session::{
    session_destroy, session_find_by_id, session_from_id, session_group_contains,
    session_group_sessions, session_group_synchronize_from, session_set_current,
};
use crate::sort::{SortCriteria, SortOrder};
use crate::sort_get::{
    sort_get_panes_window, sort_get_sessions, sort_get_winlinks_session,
    sort_would_window_tree_swap,
};
use crate::style::style_apply;
use crate::window::{
    pane_id_from_ptr, pane_ptr_from_id, window_active_pane, window_count_panes, window_has_pane,
    window_pane_find_by_id, window_pane_index, window_pane_ptr, window_pane_reset_mode,
    window_pane_window, window_panes, winlink_find_by_index, winlink_of, winlink_swap_windows,
    winlink_window,
};
use crate::{
    BoxLines, Client, CmdFindFlags, CmdFindState, CmdRetval, KEYC_IS_MOUSE, KEYC_NONE, KeyCode,
    Keyc, ModeMenuItem, MouseEvent, PaneId, PromptFlags, Screen, ScreenWriteCtx, Session,
    SessionId, Window, WindowMode, WindowModeEntry, WindowModeFlags, WindowPane, WindowPaneFlags,
    c, const_unwrap_result, cstr_to_str_, cstring_concat, transmute_ptr, tree_preview,
};

mod state;
use self::state::{
    Click, Found, KeyAction, Kind, Line, Target, Tree, pane_tag, session_tag, winlink_tag,
};
use crate::options::options_get_string_;

const WINDOW_TREE_DEFAULT_COMMAND: &str = "switch-client -Zt '%%'";
const WINDOW_TREE_DEFAULT_FORMAT: &str = concat!(
    "#{?pane_format,",
    "#{?pane_marked,#[fg=thememagenta],}#{?pane_floating_flag,#[underscore],}",
    "#{pane_current_command}#[fg=themelightgrey]#{pane_flags}",
    "#{?#{&&:#{pane_title},#{!=:#{pane_title},#{host_short}}},: \"#{pane_title}\",}",
    ",window_format,",
    "#{?window_marked_flag,#[fg=thememagenta],}",
    "#{window_name}#[fg=themelightgrey]#{window_flags}",
    "#{?#{&&:#{==:#{window_panes},1},#{&&:#{pane_title},#{!=:#{pane_title},#{host_short}}}},: \"#{pane_title}\",}",
    ",",
    "#[fg=themelightgrey]#{session_windows} windows",
    "#{?session_grouped, ",
    "(group #{session_group}: ",
    "#{session_group_list}),",
    "}",
    "#{?session_attached, (attached),}",
    "}"
);

const WINDOW_TREE_DEFAULT_KEY_FORMAT: &CStr = cstring_concat!(
    "#{?#{e|<:#{line},10},",
    "#{line}",
    ",#{e|<:#{line},36},",
    "M-#{a:#{e|+:97,#{e|-:#{line},10}}}",
    "}"
);

static WINDOW_TREE_MENU_ITEMS: [ModeMenuItem; 12] = [
    ModeMenuItem::new("Select", b'\r' as KeyCode),
    ModeMenuItem::new("Expand", Keyc::Right as KeyCode),
    ModeMenuItem::new("Mark", 'm' as KeyCode),
    ModeMenuItem::new("", KEYC_NONE),
    ModeMenuItem::new("Tag", b't' as KeyCode),
    ModeMenuItem::new("Tag All", b'\x14' as KeyCode),
    ModeMenuItem::new("Tag None", b'T' as KeyCode),
    ModeMenuItem::new("", KEYC_NONE),
    ModeMenuItem::new("Kill", b'x' as KeyCode),
    ModeMenuItem::new("Kill Tagged", b'X' as KeyCode),
    ModeMenuItem::new("", KEYC_NONE),
    ModeMenuItem::new("Cancel", b'q' as KeyCode),
];

pub static WINDOW_TREE_MODE: WindowMode = WindowMode {
    name: "tree-mode",
    flags: WindowModeFlags::empty(),
    default_format: Some(WINDOW_TREE_DEFAULT_FORMAT),

    init: window_tree_init,
    free: window_tree_free,
    resize: window_tree_resize,
    update: Some(window_tree_update),
    style_changed: None,
    key: Some(window_tree_key),
    key_table: None,
    command: None,
    formats: None,
};

/// The orders the O key cycles through, as 3.8's `window_tree_order_seq`.
static WINDOW_TREE_ORDER_SEQ: [SortOrder; 4] = [
    SortOrder::Index,
    SortOrder::Name,
    SortOrder::Activity,
    SortOrder::Z,
];

/// The tree mode.
type TreeMode = ChooseMode<Tree, Line>;

unsafe fn window_tree_pull_item(
    item: Line,
    sp: *mut Option<NonNull<Session>>,
    wlp: *mut Option<Winlink>,
    wp: *mut Option<NonNull<WindowPane>>,
) {
    unsafe {
        *wp = None;
        *wlp = None;
        *sp = session_find_by_id(item.session as u32);
        if (*sp).is_none() {
            return;
        }

        if item.kind == Kind::Session {
            *wlp = (*(*sp).unwrap().as_ptr()).curw();
            *wp = std::mem::transmute::<*mut WindowPane, Option<NonNull<WindowPane>>>(
                window_active_pane(winlink_window((*wlp).unwrap())),
            );
            return;
        }

        *wlp = winlink_find_by_index(
            (*(*sp).unwrap().as_ptr()).sid(),
            item.winlink,
        );
        if (*wlp).is_none() {
            *sp = None;
            return;
        }

        if item.kind == Kind::Window {
            *wp = std::mem::transmute::<*mut WindowPane, Option<NonNull<WindowPane>>>(
                window_active_pane(winlink_window((*wlp).unwrap())),
            );
            return;
        }

        *wp = std::mem::transmute::<*mut WindowPane, Option<NonNull<WindowPane>>>(
            window_pane_find_by_id(item.pane as u32),
        );
        if !window_has_pane(&*winlink_window((*wlp).unwrap()), (*wp).map(|p| PaneId((*p.as_ptr()).id))) {
            *wp = None;
        }
        if (*wp).is_none() {
            *sp = None;
            *wlp = None;
        }
    }
}

/// Expands the mode's line format for an item in a format tree with
/// `tag`, so a `#()` job in it belongs to the item's pane (3.8). The
/// result is freed by the caller.
///
/// # Safety
/// `format` must be a valid string, `s` a live session, `wl` one of its
/// winlinks or None and `wp` a live pane of it or null.
unsafe fn window_tree_expand(
    format: *const u8,
    tag: i32,
    s: *mut Session,
    wl: Option<WinlinkId>,
    wp: *mut WindowPane,
) -> CString {
    unsafe {
        let ft = format_create(null_mut(), null_mut(), tag, FormatFlags::empty());
        format_defaults(ft, null_mut(), NonNull::new(s), wl, NonNull::new(wp));
        let text = format_expand(ft, format);
        format_free(ft);
        text
    }
}

/// The format tag of window `w`'s active pane, the tag of a window's or
/// session's line (`FORMAT_NONE` without one).
fn window_tree_active_tag(w: &Window) -> i32 {
    w.state.active.map_or(FORMAT_NONE, |id| (FORMAT_PANE | id.0) as i32)
}

unsafe fn window_tree_build_pane(
    s: *mut Session,
    wl: Winlink,
    wp: *mut WindowPane,
    data: &Tree,
    tree: &mut ModeTree<Line>,
    parent: TreeItemId,
) {
    unsafe {
        let mut idx: u32 = 0;

        window_pane_index(wp, &raw mut idx);

        let item = Line {
            kind: Kind::Pane,
            session: (*s).id as i32,
            winlink: wl.idx,
            pane: (*wp).id as i32,
        };

        let tag = (FORMAT_PANE | (*wp).id) as i32;
        let text = window_tree_expand(data.format.as_ptr().cast(), tag, s, Some(wl.id), wp);
        let name = idx.to_string();

        let mti = mode_tree_add(
            tree,
            Some(parent),
            item,
            pane_tag(PaneId((*wp).id)),
            &name,
            text.as_ptr().cast(),
            None,
        );
        tree.item_mut(mti).align = 1;
    }
}

unsafe fn window_tree_filter_pane(
    s: *mut Session,
    wl: Winlink,
    wp: *mut WindowPane,
    filter: Option<&str>,
) -> bool {
    unsafe {
        let Some(filter) = filter else {
            return true;
        };

        let cp = format_single(null_mut(), filter, null_mut(), s, Some(wl.id), wp);
        format_true(cp.as_ptr().cast())
    }
}

/// Adds a window of session `s` under `parent`, with its panes in the
/// order of `sort_crit` (`sort_get_panes_window`), also the pane of a
/// window with one (3.8). Returns 0 when the filter leaves no pane, and
/// the window is taken out again.
///
/// # Safety
/// `s` must be a live session, `wl` one of its winlinks, `parent` its
/// item for the session in `tree` and `filter` null or NUL terminated.
unsafe fn window_tree_build_window(
    s: *mut Session,
    wl: Winlink,
    data: &Tree,
    tree: &mut ModeTree<Line>,
    sort_crit: &SortCriteria,
    parent: TreeItemId,
    filter: *const u8,
) -> i32 {
    unsafe {
        let mti: TreeItemId;

        'empty: {
            let item = Line {
                kind: Kind::Window,
                session: (*s).id as i32,
                winlink: wl.idx,
                pane: -1,
            };

            let text = window_tree_expand(
                data.format.as_ptr().cast(),
                window_tree_active_tag(&*winlink_window(wl)),
                s,
                Some(wl.id),
                null_mut(),
            );
            let name = wl.idx.to_string();

            let expanded = data.expanded(Kind::Window);

            mti = mode_tree_add(
                tree,
                Some(parent),
                item,
                winlink_tag(wl.id),
                &name,
                text.as_ptr().cast(),
                Some(expanded),
            );
            tree.item_mut(mti).align = 1;

            let mut found = false;
            for wp in sort_get_panes_window(winlink_window(wl), sort_crit) {
                if !window_tree_filter_pane(s, wl, wp, cstr_to_str_(filter)) {
                    continue;
                }
                found = true;
                if data.hides(PaneId((*wp).id)) {
                    continue;
                }
                window_tree_build_pane(s, wl, wp, data, tree, mti);
            }
            if !found {
                break 'empty;
            }
            return 1;
        }
        // empty:
        tree.remove(mti);
        0
    }
}

/// Adds session `s` with its windows in the order of `sort_crit`
/// (`sort_get_winlinks_session`). A session whose windows the filter all
/// leaves out is taken out again.
///
/// # Safety
/// `s` must be a live session and `filter` null or NUL terminated.
unsafe fn window_tree_build_session(
    s: *mut Session,
    data: &Tree,
    tree: &mut ModeTree<Line>,
    sort_crit: &SortCriteria,
    filter: *const u8,
) {
    unsafe {
        let item = Line {
            kind: Kind::Session,
            session: (*s).id as i32,
            winlink: -1,
            pane: -1,
        };

        let tag = (*s).curw_id().map_or(FORMAT_NONE, |wl| window_tree_active_tag(&*winlink_window(winlink_of(Some(wl)))));
        let text = window_tree_expand(data.format.as_ptr().cast(), tag, s, None, null_mut());

        let expanded = data.expanded(Kind::Session);
        let mti = mode_tree_add(
            tree,
            None,
            item,
            session_tag(SessionId((*s).id)),
            &(*s).name,
            text.as_ptr().cast(),
            Some(expanded),
        );

        let winlink_list = sort_get_winlinks_session(s, sort_crit);
        let n = winlink_list.len();

        let mut empty = 0;
        for &wl in &winlink_list {
            if window_tree_build_window(s, wl, data, tree, sort_crit, mti, filter) == 0 {
                empty += 1;
            }
        }
        if empty == n {
            tree.remove(mti);
        }
    }
}

/// The tree mode's build callback: the sessions in the order of
/// `sort_crit` (`sort_get_sessions`), all but one session of each group
/// left out unless -G, and the item to select in `tag`.
///
/// # Safety
/// `filter` must be null or NUL terminated.
unsafe fn window_tree_build(
    mode: &TreeMode,
    tree: &mut ModeTree<Line>,
    sort_crit: &SortCriteria,
    tag: &mut u64,
    filter: *const u8,
) {
    unsafe {
        let data = &*mode.data();

        // u_int n, i;
        let current = session_group_contains(data.target.session.and_then(|id| session_from_id(id)).unwrap_or(null_mut()));

        for s in sort_get_sessions(sort_crit) {
            if data.squash_groups
                && let Some(sg) = session_group_contains(s)
                && ((Some(&sg) == current.as_ref()
                    && s != data.target.session.and_then(|id| session_from_id(id)).unwrap_or(null_mut()))
                    || (Some(&sg) != current.as_ref()
                        && s != session_group_sessions(&sg).first().copied().unwrap_or(null_mut())))
            {
                continue;
            }
            window_tree_build_session(s, data, tree, sort_crit, filter);
        }

        let one_pane = || window_count_panes(&*winlink_window(winlink_of(data.target.winlink))) == 1;
        if let Some(start) = data.start_tag(one_pane) {
            *tag = start;
        }
    }
}

/// Draws `label` (an expanded format) centred in a box in the picture at
/// `px`, `py` of `sx` by `sy` (`window_tree_draw_label`): the box in
/// `border_gc`, the label in `label_gc`, trimmed to fit.
///
/// # Safety
/// `ctx` must be a started context.
unsafe fn window_tree_draw_label(
    ctx: *mut ScreenWriteCtx,
    px: u32,
    py: u32,
    sx: u32,
    sy: u32,
    border_gc: &GridCell,
    label_gc: &GridCell,
    label: &[u8],
) {
    unsafe {
        if sx < 5 || sy < 3 {
            return;
        }
        let mut label = std::borrow::Cow::Borrowed(label);
        let mut width = tmux_format::format_width(&label);
        if width > sx - 4 {
            label = tmux_format::trim_left(&label, sx - 4).into();
            width = tmux_format::format_width(&label);
        }
        let Some((ox, oy)) = tree_preview::label_at(sx, sy, width) else {
            return;
        };

        screen_write_cursormove(ctx, (px + ox - 2) as i32, (py + oy - 1) as i32, 0);
        screen_write_box(ctx, width + 4, 3, BoxLines::Default, border_gc, None);
        screen_write_cursormove(ctx, (px + ox - 1) as i32, (py + oy) as i32, 0);
        screen_write_clearcharacter(ctx, width + 2, border_gc.bg.raw() as u32);
        screen_write_cursormove(ctx, (px + ox) as i32, (py + oy) as i32, 0);
        format_draw(ctx, label_gc, width, &label, null_mut(), 0);
    }
}

/// tree-mode-border-style from `oo` on the default cell, expanded in
/// `ft` (null for none) (`window_tree_border_cell`).
///
/// # Safety
/// `oo` must be a valid option tree and `ft` null or a valid format
/// tree.
unsafe fn window_tree_border_cell(oo: *mut Options, ft: *mut FormatTree) -> GridCell {
    unsafe {
        let mut gc = GRID_DEFAULT_CELL;
        style_apply(&mut gc, oo, "tree-mode-border-style", ft);
        gc
    }
}

/// Draws the arrows of a strip that does not show every item, in the
/// mode pane's border style, and keeps the strip in the mode's data for
/// the mouse and the < and > keys.
///
/// # Safety
/// `data` must be the tree mode's data on a live pane, `ctx` a started
/// context with the cursor at the strip's top left.
unsafe fn window_tree_draw_arrows(
    data: &mut Tree,
    ctx: *mut ScreenWriteCtx,
    strip: &tree_preview::Strip,
    sx: u32,
    sy: u32,
) -> GridCell {
    unsafe {
        let (cx, cy) = ((*(*ctx).s).cx, (*(*ctx).s).cy);
        let mode_window = window_pane_window(window_pane_ptr(data.pane));
        let gc = window_tree_border_cell((*mode_window).options, null_mut());
        data.place(strip, cx, sx);
        if strip.left {
            screen_write_cursormove(ctx, (cx + 2) as i32, cy as i32, 0);
            screen_write_vline(ctx, sy, 0, 0, &gc);
            screen_write_cursormove(ctx, cx as i32, (cy + sy / 2) as i32, 0);
            screen_write_puts!(ctx, &gc, "<");
        }
        if strip.right {
            screen_write_cursormove(ctx, (cx + sx - 3) as i32, cy as i32, 0);
            screen_write_vline(ctx, sy, 0, 0, &gc);
            screen_write_cursormove(ctx, (cx + sx - 1) as i32, (cy + sy / 2) as i32, 0);
            screen_write_puts!(ctx, &gc, ">");
        }
        gc
    }
}

/// Draws one picture of a strip: the preview of `src` in its slot, the
/// label from tree-mode-preview-format in tree-mode-preview-style, both
/// read from `oo` and expanded in `ft`, and the line after it unless it
/// is the last.
///
/// # Safety
/// `ctx` must be a started context, `oo` a valid option tree, `ft` a
/// valid format tree and `src` a valid screen other than the context's.
#[expect(clippy::too_many_arguments)]
unsafe fn window_tree_draw_picture(
    ctx: *mut ScreenWriteCtx,
    strip: &tree_preview::Strip,
    at: u32,
    (cx, cy): (u32, u32),
    sy: u32,
    oo: *mut Options,
    ft: *mut FormatTree,
    src: *mut Screen,
) {
    unsafe {
        let gc = window_tree_border_cell(oo, ft);
        let mut label_gc = GRID_DEFAULT_CELL;
        style_apply(&mut label_gc, oo, "tree-mode-preview-style", ft);
        label_gc.bg = gc.bg;

        let (offset, width) = strip.slot(at);
        screen_write_cursormove(ctx, (cx + offset) as i32, cy as i32, 0);
        screen_write_preview(ctx, src, width, sy);

        let format = options_get_string_(oo, "tree-mode-preview-format");
        if *format != b'\0' {
            let label = format_expand(ft, format);
            if !label.is_empty() {
                let bytes = label.to_bytes();
                window_tree_draw_label(ctx, cx + offset, cy, width, sy, &gc, &label_gc, bytes);
            }
        }

        if at != strip.end - 1 {
            screen_write_cursormove(ctx, (cx + offset + width) as i32, cy as i32, 0);
            screen_write_vline(ctx, sy, 0, 0, &gc);
        }
    }
}

/// The preview of a session: its windows side by side
/// (`window_tree_draw_session`).
///
/// # Safety
/// `data` must be the tree mode's data on a live pane, `s` a live
/// session and `ctx` a started context with the cursor at the preview.
unsafe fn window_tree_draw_session(
    data: &mut Tree,
    s: *mut Session,
    ctx: *mut ScreenWriteCtx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let (cx, cy) = ((*(*ctx).s).cx, (*(*ctx).s).cy);
        let windows = (*s).windows();
        let curw = (*s).curw_id();
        let current = windows.iter().position(|wl| Some(wl.id) == curw).unwrap_or(windows.len()) as u32;
        let Some(strip) = tree_preview::Strip::new(windows.len() as u32, current, sx, &mut data.offset)
        else {
            return;
        };
        window_tree_draw_arrows(data, ctx, &strip, sx, sy);

        for (at, &wl) in windows.iter().enumerate() {
            let at = at as u32;
            if at == strip.end {
                break;
            }
            if at < strip.start {
                continue;
            }
            let w = winlink_window(wl);
            let ft = format_create(null_mut(), null_mut(), (FORMAT_WINDOW | (*w).id) as i32, FormatFlags::empty());
            format_defaults(ft, null_mut(), NonNull::new(s), Some(wl.id), None);
            let src = &raw mut (*window_active_pane(w)).term.base;
            window_tree_draw_picture(ctx, &strip, at, (cx, cy), sy, (*w).options, ft, src);
            format_free(ft);
        }
    }
}

/// The preview of a window: its panes side by side
/// (`window_tree_draw_window`).
///
/// # Safety
/// `data` must be the tree mode's data on a live pane, `s` a live
/// session, `wl` one of its winlinks and `ctx` a started context with
/// the cursor at the preview.
unsafe fn window_tree_draw_window(
    data: &mut Tree,
    s: *mut Session,
    wl: Winlink,
    ctx: *mut ScreenWriteCtx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let w = winlink_window(wl);
        let (cx, cy) = ((*(*ctx).s).cx, (*(*ctx).s).cy);
        let panes: Vec<*mut WindowPane> = window_panes(w)
            .filter(|&wp| !(data.hides(PaneId((*wp).id))))
            .collect();
        let active = window_active_pane(w);
        let current = panes.iter().position(|&wp| wp == active).unwrap_or(panes.len()) as u32;
        let Some(strip) = tree_preview::Strip::new(panes.len() as u32, current, sx, &mut data.offset) else {
            return;
        };
        window_tree_draw_arrows(data, ctx, &strip, sx, sy);

        for (at, &wp) in panes.iter().enumerate() {
            let at = at as u32;
            if at == strip.end {
                break;
            }
            if at < strip.start {
                continue;
            }
            let ft = format_create(null_mut(), null_mut(), (FORMAT_PANE | (*wp).id) as i32, FormatFlags::empty());
            format_defaults(ft, null_mut(), NonNull::new(s), Some(wl.id), NonNull::new(wp));
            window_tree_draw_picture(ctx, &strip, at, (cx, cy), sy, (*wp).options, ft, &raw mut (*wp).term.base);
            format_free(ft);
        }
    }
}


/// The info view of an item: lines about the pane, its window and its
/// session, with a rule between kinds (`window_tree_draw_info`).
///
/// # Safety
/// `data` must be the tree mode's data on a live pane and `ctx` a
/// started context with the cursor at the preview.
unsafe fn window_tree_draw_info(
    data: &Tree,
    item: Line,
    ctx: *mut ScreenWriteCtx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let mut sp: Option<NonNull<Session>> = None;
        let mut wl: Option<Winlink> = None;
        let mut wp: Option<NonNull<WindowPane>> = None;
        window_tree_pull_item(item, &raw mut sp, &raw mut wl, &raw mut wp);
        if sp.is_none() || wp.is_none() {
            return;
        }
        let kind = match item.kind {
            Kind::Pane => tree_preview::InfoKind::Pane,
            Kind::Window => tree_preview::InfoKind::Window,
            _ => tree_preview::InfoKind::Session,
        };
        let (cx, cy) = ((*(*ctx).s).cx, (*(*ctx).s).cy);
        let mode_options = (*window_pane_window(window_pane_ptr(data.pane))).options;

        let ft = format_create(null_mut(), null_mut(), FORMAT_NONE, FormatFlags::empty());
        format_defaults(ft, null_mut(), sp, wl.map(|wl| wl.id), wp);
        let rows = tree_preview::info_rows(kind, sy);
        for (i, row) in rows.iter().enumerate() {
            let y = (cy + i as u32) as i32;
            match *row {
                tree_preview::InfoRow::Rule => {
                    let mut gc = window_tree_border_cell(mode_options, null_mut());
                    screen_write_cursormove(ctx, cx as i32, y, 0);
                    screen_write_hline(ctx, sx, 0, 0, BoxLines::Default, &gc);
                    if sx > 14 {
                        gc.attr |= GridAttr::GRID_ATTR_CHARSET;
                        screen_write_cursormove(ctx, (cx + 14) as i32, y, 0);
                        screen_write_putc(ctx, &gc, b'n');
                    }
                }
                tree_preview::InfoRow::Line(line) => {
                    let expanded = crate::format_env::format_engine_expand(ft, line.as_bytes(), false);
                    screen_write_cursormove(ctx, cx as i32, y, 0);
                    format_draw(ctx, &GRID_DEFAULT_CELL, sx, &expanded, null_mut(), 0);
                }
            }
        }
        let i = rows.len() as u32;
        if sx > 14 && i < sy {
            let gc = window_tree_border_cell(mode_options, null_mut());
            screen_write_cursormove(ctx, (cx + 14) as i32, (cy + i) as i32, 0);
            screen_write_vline(ctx, sy - i, 0, 0, &gc);
        }
        format_free(ft);
    }
}

unsafe fn window_tree_draw(
    mode: &TreeMode,
    &item: &Line,
    ctx: *mut ScreenWriteCtx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let mut sp: Option<NonNull<Session>> = None;
        let mut wlp: Option<Winlink> = None;
        let mut wp: Option<NonNull<WindowPane>> = None;

        window_tree_pull_item(item, &raw mut sp, &raw mut wlp, &raw mut wp);
        let Some(wp) = wp else {
            return;
        };

        let data = &mut *mode.data_mut();
        if data.preview_is_info {
            window_tree_draw_info(data, item, ctx, sx, sy);
            return;
        }

        match item.kind {
            Kind::None => (),
            Kind::Session => {
                window_tree_draw_session(data, transmute_ptr(sp), ctx, sx, sy);
            }
            Kind::Window => window_tree_draw_window(
                data,
                transmute_ptr(sp),
                wlp.unwrap(),
                ctx,
                sx,
                sy,
            ),
            Kind::Pane => {
                if !data.hides(PaneId((*wp.as_ptr()).id)) {
                    screen_write_preview(ctx, &raw mut (*wp.as_ptr()).term.base, sx, sy);
                }
            }
        }
    }
}

unsafe fn window_tree_search(
    _mode: &TreeMode,
    &item: &Line,
    ss: &CStr,
    icase: bool,
) -> bool {
    unsafe {
        let search = ss.to_bytes();
        let mut s: Option<NonNull<Session>> = None;
        let mut wl: Option<Winlink> = None;
        let mut wp: Option<NonNull<WindowPane>> = None;
        window_tree_pull_item(item, &raw mut s, &raw mut wl, &raw mut wp);

        match item.kind {
            Kind::None => return false,
            Kind::Session => {
                if let Some(s) = s {
                    return search_contains((*s.as_ptr()).name.as_bytes(), search, icase);
                }
            }
            Kind::Window => {
                if let (Some(_s), Some(wl)) = (s, wl) {
                    return (*winlink_window(wl)).name.as_deref()
                        .is_some_and(|n| search_contains(n.as_bytes(), search, icase));
                }
            }
            Kind::Pane => {
                if let (Some(_s), Some(_wl), Some(wp)) = (s, wl, wp) {
                    let cmd = osdep_get_name((*wp.as_ptr()).fd, (&raw const (*wp.as_ptr()).tty).cast());
                    return cmd.is_some_and(|cmd| !cmd.is_empty() && search_contains(&cmd, search, icase));
                }
            }
        }

        false
    }
}

unsafe fn window_tree_menu(mode: &TreeMode, c: *mut Client, key: KeyCode) {
    unsafe {
        let wp: NonNull<WindowPane> = NonNull::new_unchecked(pane_ptr_from_id(mode.pane()));
        if let Some(wme) = (*wp.as_ptr()).modes.first().copied().and_then(NonNull::new)
            && mode.is((*wme.as_ptr()).data)
        {
            window_tree_key(wme, c, null_mut(), None, key, null_mut());
        }
    }
}

/// The tree mode's swap callback (3.8's K, J, S-Up and S-Down): swaps
/// the windows of two winlinks of the same session, so each window takes
/// the other's index. The current window stays current. Refused for
/// lines that are not windows, windows of different sessions, and when
/// the order would put the windows back where they were
/// (`sort_would_window_tree_swap`).
///
/// # Safety
/// Both must be the tree mode's item data.
unsafe fn window_tree_swap(
    _mode: &TreeMode,
    &cur: &Line,
    &other: &Line,
    sort_crit: &SortCriteria,
) -> bool {
    unsafe {
                if cur.kind != other.kind
            || cur.kind != Kind::Window
        {
            return false;
        }

        let mut cur_session = None;
        let mut cur_winlink = None;
        let mut cur_pane = None;
        window_tree_pull_item(cur, &raw mut cur_session, &raw mut cur_winlink, &raw mut cur_pane);
        let mut other_session = None;
        let mut other_winlink = None;
        let mut other_pane = None;
        window_tree_pull_item(
            other,
            &raw mut other_session,
            &raw mut other_winlink,
            &raw mut other_pane,
        );
        let (Some(cur_session), Some(cur_winlink)) = (cur_session, cur_winlink) else {
            return false;
        };
        let (Some(other_session), Some(other_winlink)) = (other_session, other_winlink) else {
            return false;
        };
        if cur_session != other_session {
            return false;
        }

        // Swapping indexes would not swap positions in the tree, so
        // prevent it to avoid confusing the user.
        if sort_would_window_tree_swap(sort_crit, cur_winlink, other_winlink) {
            return false;
        }

        winlink_swap_windows(cur_winlink.id, other_winlink.id);

        let s = cur_session.as_ptr();
        let curw = (*s).curw_id();
        if curw == Some(cur_winlink.id) {
            session_set_current(s, Some(other_winlink.id));
        } else if curw == Some(other_winlink.id) {
            session_set_current(s, Some(cur_winlink.id));
        }
        session_group_synchronize_from(s);
        server_redraw_session_group(s);
        recalculate_sizes();
        true
    }
}

unsafe fn window_tree_get_key(
    mode: &TreeMode,
    &item: &Line,
    line: u32,
) -> KeyCode {
    unsafe {
        // struct format_tree *ft;

        let mut s = None;
        let mut wl = None;
        let mut wp = None;

        let ft = format_create(null_mut(), null_mut(), FORMAT_NONE, FormatFlags::empty());
        window_tree_pull_item(item, &raw mut s, &raw mut wl, &raw mut wp);
        if item.kind == Kind::Session {
            format_defaults(ft, null_mut(), s, None, None);
        } else if item.kind == Kind::Window {
            format_defaults(ft, null_mut(), s, wl.map(|wl| wl.id), None);
        } else {
            format_defaults(ft, null_mut(), s, wl.map(|wl| wl.id), wp);
        }
        format_add!(ft, "line", "{line}");

        let expanded = format_expand(ft, mode.data().key_format.as_ptr().cast());
        let key = key_string_lookup_string(expanded.as_ptr().cast());
        format_free(ft);
        key
    }
}

unsafe fn window_tree_init(
    wme: NonNull<WindowModeEntry>,
    fs: *mut CmdFindState,
    args: *mut Args,
) -> *mut Screen {
    unsafe {
        let wp: *mut WindowPane = pane_ptr_from_id((*wme.as_ptr()).wp);

        let start = if args_has(args, 's') {
            Kind::Session
        } else if args_has(args, 'w') {
            Kind::Window
        } else {
            Kind::Pane
        };
        let target = Target {
            session: (*fs).s,
            winlink: (*fs).wl,
            pane: (*fs).wp,
        };
        let data = Tree {
            format: mode_tree_arg(args, 'F', WINDOW_TREE_DEFAULT_FORMAT),
            key_format: mode_tree_arg(args, 'K', WINDOW_TREE_DEFAULT_KEY_FORMAT.to_str().unwrap_or_default()),
            command: mode_tree_template(args, WINDOW_TREE_DEFAULT_COMMAND),
            squash_groups: !args_has(args, 'G'),
            hide_this_pane: args_has(args, 'h'),
            accept: args_has(args, 'y'),
            ..Tree::new(pane_id_from_ptr(wp), target, start)
        };

        let mode = mode_tree_start(
            wp,
            args,
            ModeTreeCallbacks {
                build: window_tree_build,
                draw: window_tree_draw,
                search: Some(window_tree_search),
                menu: Some(window_tree_menu),
                height: None,
                key: Some(window_tree_get_key),
                swap: Some(window_tree_swap),
                help: Some(&crate::mode_tree::help::TREE),
            },
            data,
            WINDOW_TREE_MENU_ITEMS.as_slice(),
            &WINDOW_TREE_ORDER_SEQ,
        );
        let s = mode_tree_enter(wme, &mode);
        mode_tree_zoom(&mode, args);
        mode_tree_view_name(&mode, "preview");

        mode_tree_build(&mode);
        mode_tree_draw(&mode);

        mode.data_mut().start = Kind::None;

        s
    }
}

unsafe fn window_tree_free(wme: NonNull<WindowModeEntry>) {
    unsafe {
        if let Some(mode) = mode_tree_leave::<Tree, Line>(wme) {
            mode_tree_free(&mode);
        }
    }
}

unsafe fn window_tree_resize(wme: NonNull<WindowModeEntry>, sx: u32, sy: u32) {
    unsafe {
        if let Some(mode) = mode_tree_of::<Tree, Line>(wme) {
            mode_tree_resize(&mode, sx, sy);
        }
    }
}

unsafe fn window_tree_update(wme: NonNull<WindowModeEntry>) {
    unsafe {
        let Some(mode) = mode_tree_of::<Tree, Line>(wme) else {
            return;
        };

        mode_tree_build(&mode);
        mode_tree_draw(&mode);
        (*pane_ptr_from_id(mode.pane())).flags |= WindowPaneFlags::PANE_REDRAW;
    }
}

/// The entities of `item` as the state wants them (None when its
/// session is gone), with its winlink and pane as pulled.
///
/// # Safety
/// The entities in the item are looked up, so any may be gone.
unsafe fn window_tree_found(item: Line) -> (Option<Found>, Option<Winlink>, Option<NonNull<WindowPane>>) {
    unsafe {
        let (mut s, mut wl, mut wp) = (None, None, None);
        window_tree_pull_item(item, &raw mut s, &raw mut wl, &raw mut wp);
        let found = s.map(|s| Found {
            session: (*s.as_ptr()).name.to_string(),
            winlink: wl.map(|wl| wl.idx),
            pane: wp.map(|wp| {
                let mut idx = 0;
                let indexed = window_pane_index(wp.as_ptr(), &raw mut idx) == 0;
                ((*wp.as_ptr()).id, indexed.then_some(idx))
            }),
        });
        (found, wl, wp)
    }
}

unsafe fn window_tree_command_each(
    mode: &TreeMode,
    &item: &Line,
    c: *mut Client,
    _key: KeyCode,
) {
    unsafe {
        let mut fs: CmdFindState = zeroed();

        let Some(entered) = mode.data().entered.clone() else {
            return;
        };
        let (found, wl, wp) = window_tree_found(item);
        if let (Some(name), Some(wl)) = (item.target(found.as_ref()), wl) {
            cmd_find_from_winlink_pane(&raw mut fs, wl, transmute_ptr(wp), CmdFindFlags::empty());
            mode_tree_run_command(c, &raw mut fs, entered.as_ptr().cast(), Some(&name));
        }
    }
}

/// The end of a command or a kill from a prompt, queued after it: builds
/// and draws the tree again, unless the mode went away meanwhile.
///
/// # Safety
/// The mode's pane must be live while the mode is.
unsafe fn window_tree_command_done(mode: &TreeMode) -> CmdRetval {
    unsafe {
        if !mode.is_dead() {
            mode_tree_build(mode);
            mode_tree_draw(mode);
            (*pane_ptr_from_id(mode.pane())).flags |= WindowPaneFlags::PANE_REDRAW;
        }

        CmdRetval::Normal
    }
}

/// Kills the current item after its prompt said yes, then finishes like
/// [`window_tree_command_done`]. 3.8 kills from the prompt callback,
/// which runs inside the mode's key handling now that the prompt is in
/// the mode, and its server crashes when the pane killed is the one the
/// mode is in. Queued, the key handling is over before the pane goes.
///
/// # Safety
/// `item` must be the running item.
unsafe fn window_tree_kill_current_done(mode: &TreeMode, item: *mut CmdqItem) -> CmdRetval {
    unsafe {
        if !mode.is_dead() {
            let current = mode_tree_get_current(mode);
            window_tree_kill_each(mode, &current, cmdq_get_client(item), KEYC_NONE);
            server_renumber_all();
        }
        window_tree_command_done(mode)
    }
}

/// Kills the tagged items after their prompt said yes, see
/// [`window_tree_kill_current_done`].
///
/// # Safety
/// `item` must be the running item.
unsafe fn window_tree_kill_tagged_done(mode: &TreeMode, item: *mut CmdqItem) -> CmdRetval {
    unsafe {
        if !mode.is_dead() {
            mode_tree_each_tagged(mode, window_tree_kill_each, cmdq_get_client(item), KEYC_NONE, 1);
            server_renumber_all();
        }
        window_tree_command_done(mode)
    }
}

/// An item that runs `done` with a handle on the mode, to queue after
/// what is queued already: it runs the mode alive or not.
fn window_tree_queued(
    mode: &Rc<TreeMode>,
    name: &'static str,
    done: unsafe fn(&TreeMode, *mut CmdqItem) -> CmdRetval,
) -> NewItems {
    let mode = Rc::clone(mode);
    // SAFETY: the item runs from the queue, with the mode held.
    cmdq_get_closure(name, move |item| unsafe { done(&mode, item) })
}

/// The answer to the command prompt (:): runs the command for each tagged
/// item, then queues the end of the command.
///
/// # Safety
/// `c` must be null or a live client.
unsafe fn window_tree_command_answer(
    mode: &Rc<TreeMode>,
    c: *mut Client,
    text: Option<&[u8]>,
) -> CallbackResult {
    unsafe {
        let Some(text) = text.filter(|t| !t.is_empty()) else {
            return CallbackResult::Close;
        };
        if mode.is_dead() {
            return CallbackResult::Close;
        }

        // The answer has no NUL (answer_text), so it is a C string.
        mode.data_mut().entered = Some(CString::new(text).unwrap_or_default());
        mode_tree_each_tagged(mode, window_tree_command_each, c, KEYC_NONE, 1);
        mode.data_mut().entered = None;

        cmdq_append(
            c,
            window_tree_queued(mode, "window_tree_command_done", |mode, _| window_tree_command_done(mode)),
        );

        CallbackResult::Close
    }
}

unsafe fn window_tree_kill_each(
    _: &TreeMode,
    &item: &Line,
    _: *mut Client,
    _: KeyCode,
) {
    unsafe {

        let mut s = None;
        let mut wl = None;
        let mut wp = None;
        window_tree_pull_item(item, &raw mut s, &raw mut wl, &raw mut wp);

        match item.kind {
            Kind::None => (),
            Kind::Session => {
                if let Some(s) = s {
                    server_destroy_session(s.as_ptr());
                    session_destroy(s.as_ptr(), 1, c!("window_tree_kill_each"));
                }
            }
            Kind::Window => {
                if let Some(wl) = wl {
                    server_kill_window(winlink_window(wl), 0);
                }
            }
            Kind::Pane => {
                if let Some(wp) = wp {
                    server_kill_pane(wp.as_ptr());
                }
            }
        }
    }
}

/// The answer to the kill prompt (x): y queues the kill.
///
/// # Safety
/// `c` must be null or a live client.
unsafe fn window_tree_kill_current_answer(
    mode: &Rc<TreeMode>,
    c: *mut Client,
    text: Option<&[u8]>,
) -> CallbackResult {
    if mode.is_dead() || !answered_yes(text) {
        return CallbackResult::Close;
    }

    // The kill is queued, see window_tree_kill_current_done.
    let item = window_tree_queued(mode, "window_tree_kill_current_done", window_tree_kill_current_done);
    unsafe { cmdq_append(c, item) };

    CallbackResult::Close
}

/// The answer to the kill prompt (X): y queues the kill.
///
/// # Safety
/// `c` must be null or a live client.
unsafe fn window_tree_kill_tagged_answer(
    mode: &Rc<TreeMode>,
    c: *mut Client,
    text: Option<&[u8]>,
) -> CallbackResult {
    if mode.is_dead() || !answered_yes(text) {
        return CallbackResult::Close;
    }

    // The kill is queued, see window_tree_kill_current_done.
    let item = window_tree_queued(mode, "window_tree_kill_tagged_done", window_tree_kill_tagged_done);
    unsafe { cmdq_append(c, item) };

    CallbackResult::Close
}

unsafe fn window_tree_key(
    wme: NonNull<WindowModeEntry>,
    c: *mut Client,
    _: *mut Session,
    _: Option<WinlinkId>,
    mut key: KeyCode,
    m: *mut MouseEvent,
) {
    unsafe {
        let wp = pane_ptr_from_id((*wme.as_ptr()).wp);
        let Some(mode) = mode_tree_of::<Tree, Line>(wme) else {
            return;
        };

        let (mut x, mut y) = (0, 0);
        let mut item = mode_tree_get_current(&mode);
        let finished = mode_tree_key(&mode, c, &mut key, m, Some(&mut x), Some(&mut y));

        // The mode may have gone with its pane while its prompt answered.
        if mode.is_dead() {
            return;
        }
        let mut current = mode_tree_get_current(&mode);
        if item != current {
            item = current;
            mode.data_mut().moved();
        }
        if KEYC_IS_MOUSE(key) && !m.is_null() {
            key = match mode.data().click(key == crate::key_codes::KEYC_MOUSEDOWN1_PANE, x) {
                Click::None => KEYC_NONE,
                Click::Left => '<' as KeyCode,
                Click::Right => '>' as KeyCode,
                Click::Pick(at) => {
                    let at = at as usize;
                    let (mut s, mut wl, mut wp) = (None, None, None);
                    window_tree_pull_item(item, &raw mut s, &raw mut wl, &raw mut wp);
                    let picked = match (item.kind, s, wl) {
                        (Kind::Session, Some(s), _) => {
                            Some((*s.as_ptr()).windows().get(at).map(|wl| winlink_tag(wl.id)))
                        }
                        (Kind::Window, _, Some(wl)) => {
                            Some((*winlink_window(wl)).state.panes.ids().get(at).map(|&wp| pane_tag(wp)))
                        }
                        _ => None,
                    };
                    match picked {
                        // The line went: the click does nothing.
                        None => KEYC_NONE,
                        Some(picked) => {
                            mode_tree_expand_current(&mode);
                            // Nothing is selected when the click is past
                            // the last one.
                            if let Some(tag) = picked {
                                mode_tree_set_current(&mode, tag);
                            }
                            '\r' as KeyCode
                        }
                    }
                }
            };
            current = mode_tree_get_current(&mode);
            if item != current {
                item = current;
                mode.data_mut().moved();
            }
        }

        let (found, _, _) = window_tree_found(item);
        let tagged = mode_tree_count_tagged(&mode);
        let action = mode.data_mut().key(key, &item, found.as_ref(), tagged);
        let mut finished = finished != 0;
        match action {
            KeyAction::None => (),
            KeyAction::Home => {
                let [session, winlink, pane, otherwise] = mode.data().home();
                mode_tree_expand(&mode, session);
                mode_tree_expand(&mode, winlink);
                if !mode_tree_set_current(&mode, pane) {
                    mode_tree_set_current(&mode, otherwise);
                }
            }
            KeyAction::Mark => {
                let (mut ns, mut nwl, mut nwp) = (None, None, None);
                window_tree_pull_item(item, &raw mut ns, &raw mut nwl, &raw mut nwp);
                server_set_marked(transmute_ptr(ns), nwl.map(|wl: Winlink| wl.id), transmute_ptr(nwp));
                mode_tree_build(&mode);
            }
            KeyAction::ClearMarked => {
                server_clear_marked();
                mode_tree_build(&mode);
            }
            KeyAction::View(view) => mode_tree_view_name(&mode, view),
            KeyAction::Kill { prompt, tagged } => {
                let flags = mode.data().kill_flags();
                let answer: Box<ModePromptCallback<Tree, Line>> = if tagged {
                    Box::new(|mode, c, text| window_tree_kill_tagged_answer(mode, c, text))
                } else {
                    Box::new(|mode, c, text| window_tree_kill_current_answer(mode, c, text))
                };
                let prompt = CString::new(prompt).unwrap_or_default();
                mode_tree_set_prompt(&mode, c, prompt.as_ptr().cast(), c!(""), PromptType::Command, flags, answer);
            }
            KeyAction::Command { prompt } => {
                let answer = Box::new(|mode: &Rc<TreeMode>, c, text: Option<&[u8]>| {
                    window_tree_command_answer(mode, c, text)
                });
                let prompt = CString::new(prompt).unwrap_or_default();
                let flags = PromptFlags::PROMPT_NOFORMAT;
                mode_tree_set_prompt(&mode, c, prompt.as_ptr().cast(), c!(""), PromptType::Command, flags, answer);
            }
            KeyAction::Choose(target) => {
                if let Some(name) = target {
                    let command = mode.data().command.clone();
                    mode_tree_run_command(c, null_mut(), command.as_ptr().cast(), Some(&name));
                }
                finished = true;
            }
        }

        if finished {
            window_pane_reset_mode(wp);
        } else {
            mode_tree_draw(&mode);
            (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
        }
    }
}
