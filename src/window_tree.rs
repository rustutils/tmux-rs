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
use crate::prompt::{CallbackResult, answered_yes};
use crate::sort::{SortCriteria, SortOrder};
use crate::sort_get::{
    sort_get_panes_window, sort_get_sessions, sort_get_winlinks_session, sort_would_window_tree_swap,
};
use crate::*;
use crate::options_::options_get_string_;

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

static WINDOW_TREE_MENU_ITEMS: [menu_item; 12] = [
    menu_item::new("Select", b'\r' as key_code, null()),
    menu_item::new("Expand", keyc::KEYC_RIGHT as key_code, null()),
    menu_item::new("Mark", 'm' as key_code, null()),
    menu_item::new("", KEYC_NONE, null()),
    menu_item::new("Tag", b't' as key_code, null()),
    menu_item::new("Tag All", b'\x14' as key_code, null()),
    menu_item::new("Tag None", b'T' as key_code, null()),
    menu_item::new("", KEYC_NONE, null()),
    menu_item::new("Kill", b'x' as key_code, null()),
    menu_item::new("Kill Tagged", b'X' as key_code, null()),
    menu_item::new("", KEYC_NONE, null()),
    menu_item::new("Cancel", b'q' as key_code, null()),
];

pub static WINDOW_TREE_MODE: window_mode = window_mode {
    name: "tree-mode",
    flags: window_mode_flags::empty(),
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

#[repr(i32)]
#[derive(Clone, Copy, Eq, PartialEq)]
enum window_tree_type {
    WINDOW_TREE_NONE,
    WINDOW_TREE_SESSION,
    WINDOW_TREE_WINDOW,
    WINDOW_TREE_PANE,
}

/// A line of the tree mode: what it is, its session's ID, its winlink's
/// index (-1 for a session) and its pane's ID (-1 for a session or
/// window). The entities are looked up again when the line is used.
#[derive(Clone, Copy, PartialEq, Eq)]
struct window_tree_itemdata {
    type_: window_tree_type,
    session: i32,
    winlink: i32,
    pane: i32,
}

/// The tree mode's tree.
type WindowTree = mode_tree_data<window_tree_modedata, window_tree_itemdata>;

struct window_tree_modedata {
    wp: Option<PaneId>,
    dead: i32,
    references: i32,

    data: *mut WindowTree,
    format: *mut u8,
    key_format: *mut u8,
    command: *mut u8,
    squash_groups: bool,
    /// Leave the mode's own pane out of the tree and the previews (-h).
    hide_this_pane: bool,
    /// The preview shows the info view (i).
    preview_is_info: bool,
    /// Added to the flags of the kill prompts: `PROMPT_ACCEPT` with -y.
    prompt_flags: prompt_flags,

    entered: *const u8,

    fs: cmd_find_state,
    type_: window_tree_type,

    offset: i32,

    left: i32,
    right: i32,
    start: u32,
    end: u32,
    each: u32,
}

/// The mode tree tag of a session. C uses the addresses of sessions,
/// winlinks and panes, the IDs with the kind above them are as stable,
/// and an entity made at a freed one's address does not take its state.
fn window_tree_session_tag(s: SessionId) -> u64 {
    (1 << 32) | u64::from(s.0)
}

/// The mode tree tag of a winlink, see [`window_tree_session_tag`].
fn window_tree_winlink_tag(wl: WinlinkId) -> u64 {
    (2 << 32) | u64::from(wl.0)
}

/// The mode tree tag of a pane, see [`window_tree_session_tag`].
fn window_tree_pane_tag(wp: PaneId) -> u64 {
    (3 << 32) | u64::from(wp.0)
}

unsafe fn window_tree_pull_item(
    item: window_tree_itemdata,
    sp: *mut Option<NonNull<session>>,
    wlp: *mut Option<Winlink>,
    wp: *mut Option<NonNull<window_pane>>,
) {
    unsafe {
        *wp = None;
        *wlp = None;
        *sp = session_find_by_id(item.session as u32);
        if (*sp).is_none() {
            return;
        }

        if item.type_ == window_tree_type::WINDOW_TREE_SESSION {
            *wlp = (*(*sp).unwrap().as_ptr()).curw();
            *wp = std::mem::transmute::<*mut window_pane, Option<NonNull<window_pane>>>(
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

        if item.type_ == window_tree_type::WINDOW_TREE_WINDOW {
            *wp = std::mem::transmute::<*mut window_pane, Option<NonNull<window_pane>>>(
                window_active_pane(winlink_window((*wlp).unwrap())),
            );
            return;
        }

        *wp = std::mem::transmute::<*mut window_pane, Option<NonNull<window_pane>>>(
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
    s: *mut session,
    wl: Option<WinlinkId>,
    wp: *mut window_pane,
) -> *mut u8 {
    unsafe {
        let ft = format_create(null_mut(), null_mut(), tag, format_flags::empty());
        format_defaults(ft, null_mut(), NonNull::new(s), wl, NonNull::new(wp));
        let text = format_expand(ft, format);
        format_free(ft);
        text
    }
}

/// The format tag of window `w`'s active pane, the tag of a window's or
/// session's line (`FORMAT_NONE` without one).
fn window_tree_active_tag(w: &window) -> i32 {
    w.state.active.map_or(FORMAT_NONE, |id| (FORMAT_PANE | id.0) as i32)
}

unsafe fn window_tree_build_pane(
    s: *mut session,
    wl: Winlink,
    wp: *mut window_pane,
    modedata: NonNull<window_tree_modedata>,
    parent: TreeItemId,
) {
    unsafe {
        let data: NonNull<window_tree_modedata> = modedata.cast();
        let mut idx: u32 = 0;

        window_pane_index(wp, &raw mut idx);

        let item = window_tree_itemdata {
            type_: window_tree_type::WINDOW_TREE_PANE,
            session: (*s).id as i32,
            winlink: wl.idx,
            pane: (*wp).id as i32,
        };

        let tag = (FORMAT_PANE | (*wp).id) as i32;
        let text = window_tree_expand((*data.as_ptr()).format, tag, s, Some(wl.id), wp);
        let name = format_nul!("{idx}");

        let mti = mode_tree_add(
            (*data.as_ptr()).data,
            Some(parent),
            item,
            window_tree_pane_tag(PaneId((*wp).id)),
            cstr_to_str(name),
            text,
            None,
        );
        free_(text);
        free_(name);
        mode_tree_align(&mut *(*data.as_ptr()).data, mti, 1);
    }
}

unsafe fn window_tree_filter_pane(
    s: *mut session,
    wl: Winlink,
    wp: *mut window_pane,
    filter: Option<&str>,
) -> bool {
    unsafe {
        let Some(filter) = filter else {
            return true;
        };

        let cp: *mut u8 = format_single(null_mut(), filter, null_mut(), s, Some(wl.id), wp);
        let result = format_true(cp);
        free_(cp);

        result
    }
}

/// Adds a window of session `s` under `parent`, with its panes in the
/// order of `sort_crit` (`sort_get_panes_window`), also the pane of a
/// window with one (3.8). Returns 0 when the filter leaves no pane, and
/// the window is taken out again.
///
/// # Safety
/// `s` must be a live session, `wl` one of its winlinks, `modedata` the
/// tree mode's data and `parent` its item for the session.
unsafe fn window_tree_build_window(
    s: *mut session,
    wl: Winlink,
    modedata: NonNull<window_tree_modedata>,
    sort_crit: &SortCriteria,
    parent: TreeItemId,
    filter: *const u8,
) -> i32 {
    unsafe {
        let data: NonNull<window_tree_modedata> = modedata.cast();

        let mti: TreeItemId;
        let name: *mut u8;
        let text: *mut u8;

        'empty: {
            let item = window_tree_itemdata {
                type_: window_tree_type::WINDOW_TREE_WINDOW,
                session: (*s).id as i32,
                winlink: wl.idx,
                pane: -1,
            };

            text = window_tree_expand(
                (*data.as_ptr()).format,
                window_tree_active_tag(&*winlink_window(wl)),
                s,
                Some(wl.id),
                null_mut(),
            );
            name = format_nul!("{}", wl.idx);

            let expanded = !matches!(
                (*data.as_ptr()).type_,
                window_tree_type::WINDOW_TREE_SESSION | window_tree_type::WINDOW_TREE_WINDOW
            );

            mti = mode_tree_add(
                (*data.as_ptr()).data,
                Some(parent),
                item,
                window_tree_winlink_tag(wl.id),
                cstr_to_str(name),
                text,
                Some(expanded),
            );
            free_(text);
            free_(name);
            mode_tree_align(&mut *(*data.as_ptr()).data, mti, 1);

            let mut found = false;
            for wp in sort_get_panes_window(winlink_window(wl), sort_crit) {
                if !window_tree_filter_pane(s, wl, wp, cstr_to_str_(filter)) {
                    continue;
                }
                found = true;
                if (*data.as_ptr()).hide_this_pane && (*data.as_ptr()).wp == Some(PaneId((*wp).id)) {
                    continue;
                }
                window_tree_build_pane(s, wl, wp, modedata, mti);
            }
            if !found {
                break 'empty;
            }
            return 1;
        }
        // empty:
        mode_tree_remove((*data.as_ptr()).data, mti);
        0
    }
}

/// Adds session `s` with its windows in the order of `sort_crit`
/// (`sort_get_winlinks_session`). A session whose windows the filter all
/// leaves out is taken out again.
///
/// # Safety
/// `s` must be a live session and `modedata` the tree mode's data.
unsafe fn window_tree_build_session(
    s: *mut session,
    modedata: NonNull<window_tree_modedata>,
    sort_crit: &SortCriteria,
    filter: *const u8,
) {
    unsafe {
        let data: NonNull<window_tree_modedata> = modedata.cast();

        let data = data.as_ptr();
        let item = window_tree_itemdata {
            type_: window_tree_type::WINDOW_TREE_SESSION,
            session: (*s).id as i32,
            winlink: -1,
            pane: -1,
        };

        let tag = (*s).curw_id().map_or(FORMAT_NONE, |wl| window_tree_active_tag(&*winlink_window(winlink_of(Some(wl)))));
        let text = window_tree_expand((*data).format, tag, s, None, null_mut());

        let expanded = (*data).type_ != window_tree_type::WINDOW_TREE_SESSION;
        let mti = mode_tree_add(
            (*data).data,
            None,
            item,
            window_tree_session_tag(SessionId((*s).id)),
            &(*s).name,
            text,
            Some(expanded),
        );
        free_(text);

        let winlink_list = sort_get_winlinks_session(s, sort_crit);
        let n = winlink_list.len();

        let mut empty = 0;
        for &wl in &winlink_list {
            if window_tree_build_window(s, wl, modedata, sort_crit, mti, filter) == 0 {
                empty += 1;
            }
        }
        if empty == n {
            mode_tree_remove((*data).data, mti);
        }
    }
}

/// The tree mode's build callback: the sessions in the order of
/// `sort_crit` (`sort_get_sessions`), all but one session of each group
/// left out unless -G, and the item to select in `tag`.
///
/// # Safety
/// `modedata` must be the tree mode's data and `tag` valid to write.
unsafe fn window_tree_build(
    modedata: NonNull<window_tree_modedata>,
    sort_crit: &SortCriteria,
    tag: *mut u64,
    filter: *const u8,
) {
    unsafe {
        let data: NonNull<window_tree_modedata> = modedata.cast();
        let data = data.as_ptr();

        // u_int n, i;
        let current = session_group_contains((*data).fs.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()));

        for s in sort_get_sessions(sort_crit) {
            if (*data).squash_groups
                && let Some(sg) = session_group_contains(s)
                && ((Some(&sg) == current.as_ref()
                    && s != (*data).fs.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()))
                    || (Some(&sg) != current.as_ref()
                        && s != session_group_sessions(&sg).first().copied().unwrap_or(null_mut())))
            {
                continue;
            }
            window_tree_build_session(s, modedata, sort_crit, filter);
        }

        match (*data).type_ {
            window_tree_type::WINDOW_TREE_NONE => (),
            window_tree_type::WINDOW_TREE_SESSION => *tag = (*data).fs.s.map_or(0, window_tree_session_tag),
            window_tree_type::WINDOW_TREE_WINDOW => {
                *tag = (*data).fs.wl.map_or(0, window_tree_winlink_tag);
            }
            window_tree_type::WINDOW_TREE_PANE => {
                if window_count_panes(&*winlink_window(winlink_of((*data).fs.wl))) == 1 {
                    *tag = (*data).fs.wl.map_or(0, window_tree_winlink_tag);
                } else {
                    *tag = (*data).fs.wp.map_or(0, window_tree_pane_tag);
                }
            }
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
    ctx: *mut screen_write_ctx,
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
        screen_write_box(ctx, width + 4, 3, box_lines::BOX_LINES_DEFAULT, border_gc, None);
        screen_write_cursormove(ctx, (px + ox - 1) as i32, (py + oy) as i32, 0);
        screen_write_clearcharacter(ctx, width + 2, border_gc.bg as u32);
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
unsafe fn window_tree_border_cell(oo: *mut options, ft: *mut format_tree) -> GridCell {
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
    data: *mut window_tree_modedata,
    ctx: *mut screen_write_ctx,
    strip: &tree_preview::Strip,
    sx: u32,
    sy: u32,
) -> GridCell {
    unsafe {
        let (cx, cy) = ((*(*ctx).s).cx, (*(*ctx).s).cy);
        let mode_window = window_pane_window(window_pane_ptr((*data).wp));
        let gc = window_tree_border_cell((*mode_window).options, null_mut());
        if strip.left {
            (*data).left = (cx + 2) as i32;
            screen_write_cursormove(ctx, (cx + 2) as i32, cy as i32, 0);
            screen_write_vline(ctx, sy, 0, 0, &gc);
            screen_write_cursormove(ctx, cx as i32, (cy + sy / 2) as i32, 0);
            screen_write_puts!(ctx, &gc, "<");
        } else {
            (*data).left = -1;
        }
        if strip.right {
            (*data).right = (cx + sx - 3) as i32;
            screen_write_cursormove(ctx, (cx + sx - 3) as i32, cy as i32, 0);
            screen_write_vline(ctx, sy, 0, 0, &gc);
            screen_write_cursormove(ctx, (cx + sx - 1) as i32, (cy + sy / 2) as i32, 0);
            screen_write_puts!(ctx, &gc, ">");
        } else {
            (*data).right = -1;
        }
        (*data).start = strip.start;
        (*data).end = strip.end;
        (*data).each = strip.each;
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
    ctx: *mut screen_write_ctx,
    strip: &tree_preview::Strip,
    at: u32,
    (cx, cy): (u32, u32),
    sy: u32,
    oo: *mut options,
    ft: *mut format_tree,
    src: *mut screen,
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
            if *label != b'\0' {
                let bytes = CStr::from_ptr(label.cast()).to_bytes();
                window_tree_draw_label(ctx, cx + offset, cy, width, sy, &gc, &label_gc, bytes);
            }
            free_(label);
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
    data: *mut window_tree_modedata,
    s: *mut session,
    ctx: *mut screen_write_ctx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let (cx, cy) = ((*(*ctx).s).cx, (*(*ctx).s).cy);
        let windows = (*s).windows();
        let curw = (*s).curw_id();
        let current = windows.iter().position(|wl| Some(wl.id) == curw).unwrap_or(windows.len()) as u32;
        let Some(strip) = tree_preview::Strip::new(windows.len() as u32, current, sx, &mut (*data).offset)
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
            let ft = format_create(null_mut(), null_mut(), (FORMAT_WINDOW | (*w).id) as i32, format_flags::empty());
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
    data: *mut window_tree_modedata,
    s: *mut session,
    wl: Winlink,
    ctx: *mut screen_write_ctx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let w = winlink_window(wl);
        let (cx, cy) = ((*(*ctx).s).cx, (*(*ctx).s).cy);
        let panes: Vec<*mut window_pane> = window_panes(w)
            .filter(|&wp| !((*data).hide_this_pane && (*data).wp == Some(PaneId((*wp).id))))
            .collect();
        let active = window_active_pane(w);
        let current = panes.iter().position(|&wp| wp == active).unwrap_or(panes.len()) as u32;
        let Some(strip) = tree_preview::Strip::new(panes.len() as u32, current, sx, &mut (*data).offset) else {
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
            let ft = format_create(null_mut(), null_mut(), (FORMAT_PANE | (*wp).id) as i32, format_flags::empty());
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
    data: *mut window_tree_modedata,
    item: window_tree_itemdata,
    ctx: *mut screen_write_ctx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let mut sp: Option<NonNull<session>> = None;
        let mut wl: Option<Winlink> = None;
        let mut wp: Option<NonNull<window_pane>> = None;
        window_tree_pull_item(item, &raw mut sp, &raw mut wl, &raw mut wp);
        if sp.is_none() || wp.is_none() {
            return;
        }
        let kind = match item.type_ {
            window_tree_type::WINDOW_TREE_PANE => tree_preview::InfoKind::Pane,
            window_tree_type::WINDOW_TREE_WINDOW => tree_preview::InfoKind::Window,
            _ => tree_preview::InfoKind::Session,
        };
        let (cx, cy) = ((*(*ctx).s).cx, (*(*ctx).s).cy);
        let mode_options = (*window_pane_window(window_pane_ptr((*data).wp))).options;

        let ft = format_create(null_mut(), null_mut(), FORMAT_NONE, format_flags::empty());
        format_defaults(ft, null_mut(), sp, wl.map(|wl| wl.id), wp);
        let rows = tree_preview::info_rows(kind, sy);
        for (i, row) in rows.iter().enumerate() {
            let y = (cy + i as u32) as i32;
            match *row {
                tree_preview::InfoRow::Rule => {
                    let mut gc = window_tree_border_cell(mode_options, null_mut());
                    screen_write_cursormove(ctx, cx as i32, y, 0);
                    screen_write_hline(ctx, sx, 0, 0, box_lines::BOX_LINES_DEFAULT, &gc);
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
    modedata: NonNull<window_tree_modedata>,
    &item: &window_tree_itemdata,
    ctx: *mut screen_write_ctx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let mut sp: Option<NonNull<session>> = None;
        let mut wlp: Option<Winlink> = None;
        let mut wp: Option<NonNull<window_pane>> = None;

        window_tree_pull_item(item, &raw mut sp, &raw mut wlp, &raw mut wp);
        let Some(wp) = wp else {
            return;
        };

        if (*modedata.as_ptr()).preview_is_info {
            window_tree_draw_info(modedata.as_ptr(), item, ctx, sx, sy);
            return;
        }

        match item.type_ {
            window_tree_type::WINDOW_TREE_NONE => (),
            window_tree_type::WINDOW_TREE_SESSION => {
                window_tree_draw_session(modedata.as_ptr(), transmute_ptr(sp), ctx, sx, sy);
            }
            window_tree_type::WINDOW_TREE_WINDOW => window_tree_draw_window(
                modedata.as_ptr(),
                transmute_ptr(sp),
                wlp.unwrap(),
                ctx,
                sx,
                sy,
            ),
            window_tree_type::WINDOW_TREE_PANE => {
                if !(*modedata.as_ptr()).hide_this_pane || (*modedata.as_ptr()).wp != Some(PaneId((*wp.as_ptr()).id)) {
                    screen_write_preview(ctx, &raw mut (*wp.as_ptr()).term.base, sx, sy);
                }
            }
        }
    }
}

unsafe fn window_tree_search(
    _data: NonNull<window_tree_modedata>,
    &item: &window_tree_itemdata,
    ss: &CStr,
    icase: bool,
) -> bool {
    unsafe {
        let search = ss.to_bytes();
        let mut s: Option<NonNull<session>> = None;
        let mut wl: Option<Winlink> = None;
        let mut wp: Option<NonNull<window_pane>> = None;
        window_tree_pull_item(item, &raw mut s, &raw mut wl, &raw mut wp);

        match item.type_ {
            window_tree_type::WINDOW_TREE_NONE => return false,
            window_tree_type::WINDOW_TREE_SESSION => {
                if let Some(s) = s {
                    return search_contains((*s.as_ptr()).name.as_bytes(), search, icase);
                }
            }
            window_tree_type::WINDOW_TREE_WINDOW => {
                if let (Some(_s), Some(wl)) = (s, wl) {
                    return (*winlink_window(wl)).name.as_deref()
                        .is_some_and(|n| search_contains(n.as_bytes(), search, icase));
                }
            }
            window_tree_type::WINDOW_TREE_PANE => {
                if let (Some(_s), Some(_wl), Some(wp)) = (s, wl, wp) {
                    let cmd: *mut u8 =
                        osdep_get_name((*wp.as_ptr()).fd, (&raw const (*wp.as_ptr()).tty).cast());
                    if cmd.is_null() || *cmd == b'\0' {
                        return false;
                    } else {
                        let retval = search_contains(CStr::from_ptr(cmd.cast()).to_bytes(), search, icase);
                        free_(cmd);
                        return retval;
                    }
                }
            }
        }

        false
    }
}

unsafe fn window_tree_menu(data: NonNull<window_tree_modedata>, c: *mut client, key: key_code) {
    unsafe {
        let wp: NonNull<window_pane> = NonNull::new_unchecked(pane_ptr_from_id((*data.as_ptr()).wp));
        if let Some(wme) = (*wp.as_ptr()).modes.first().copied().and_then(NonNull::new)
            && (*wme.as_ptr()).data == data.as_ptr().cast()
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
    _data: NonNull<window_tree_modedata>,
    &cur: &window_tree_itemdata,
    &other: &window_tree_itemdata,
    sort_crit: &SortCriteria,
) -> bool {
    unsafe {
                if cur.type_ != other.type_
            || cur.type_ != window_tree_type::WINDOW_TREE_WINDOW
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
    data: NonNull<window_tree_modedata>,
    &item: &window_tree_itemdata,
    line: u32,
) -> key_code {
    unsafe {
        // struct format_tree *ft;

        let mut s = None;
        let mut wl = None;
        let mut wp = None;

        let ft = format_create(null_mut(), null_mut(), FORMAT_NONE, format_flags::empty());
        window_tree_pull_item(item, &raw mut s, &raw mut wl, &raw mut wp);
        if item.type_ == window_tree_type::WINDOW_TREE_SESSION {
            format_defaults(ft, null_mut(), s, None, None);
        } else if item.type_ == window_tree_type::WINDOW_TREE_WINDOW {
            format_defaults(ft, null_mut(), s, wl.map(|wl| wl.id), None);
        } else {
            format_defaults(ft, null_mut(), s, wl.map(|wl| wl.id), wp);
        }
        format_add!(ft, "line", "{line}");

        let expanded = format_expand(ft, (*data.as_ptr()).key_format);
        let key = key_string_lookup_string(expanded);
        free_(expanded);
        format_free(ft);
        key
    }
}

unsafe fn window_tree_init(
    wme: NonNull<window_mode_entry>,
    fs: *mut cmd_find_state,
    args: *mut args,
) -> *mut screen {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*wme.as_ptr()).wp);
        // window_tree_modedata *data;
        // screen *s;
        let mut s = null_mut();

        let data: *mut window_tree_modedata = xcalloc1::<'static, window_tree_modedata>();
        (*wme.as_ptr()).data = data.cast();
        (*data).wp = pane_id_from_ptr(wp);
        (*data).references = 1;

        if args_has(args, 's') {
            (*data).type_ = window_tree_type::WINDOW_TREE_SESSION;
        } else if args_has(args, 'w') {
            (*data).type_ = window_tree_type::WINDOW_TREE_WINDOW;
        } else {
            (*data).type_ = window_tree_type::WINDOW_TREE_PANE;
        }
        memcpy__(&raw mut (*data).fs, fs);

        if args.is_null() || !args_has(args, 'F') {
            (*data).format = xstrdup__(WINDOW_TREE_DEFAULT_FORMAT);
        } else {
            (*data).format = xstrdup(args_get_(args, 'F')).as_ptr();
        }
        if args.is_null() || !args_has(args, 'K') {
            (*data).key_format = xstrdup_(WINDOW_TREE_DEFAULT_KEY_FORMAT).as_ptr();
        } else {
            (*data).key_format = xstrdup(args_get_(args, 'K')).as_ptr();
        }
        if args.is_null() || args_count(args) == 0 {
            (*data).command = xstrdup__(WINDOW_TREE_DEFAULT_COMMAND);
        } else {
            (*data).command = xstrdup(args_string(args, 0)).as_ptr();
        }
        (*data).squash_groups = !args_has(args, 'G');
        (*data).hide_this_pane = args_has(args, 'h');
        if args_has(args, 'y') {
            (*data).prompt_flags = prompt_flags::PROMPT_ACCEPT;
        }

        (*data).data = mode_tree_start(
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
            NonNull::new(data).unwrap(),
            WINDOW_TREE_MENU_ITEMS.as_slice(),
            &WINDOW_TREE_ORDER_SEQ,
            &raw mut s,
        );
        mode_tree_zoom((*data).data, args);
        mode_tree_view_name(&mut *(*data).data, "preview");

        mode_tree_build((*data).data);
        mode_tree_draw(&mut *(*data).data);

        (*data).type_ = window_tree_type::WINDOW_TREE_NONE;

        s
    }
}

unsafe fn window_tree_destroy(data: NonNull<window_tree_modedata>) {
    unsafe {
        let data = data.as_ptr();
        (*data).references -= 1;
        if (*data).references != 0 {
            return;
        }

        free_((*data).format);
        free_((*data).key_format);
        free_((*data).command);

        free_(data);
    }
}

unsafe fn window_tree_free(wme: NonNull<window_mode_entry>) {
    unsafe {
        if let Some(data) = NonNull::new((*wme.as_ptr()).data.cast::<window_tree_modedata>()) {
            (*data.as_ptr()).dead = 1;
            mode_tree_free((*data.as_ptr()).data);
            window_tree_destroy(data);
        }
    }
}

unsafe fn window_tree_resize(wme: NonNull<window_mode_entry>, sx: u32, sy: u32) {
    unsafe {
        let data: *mut window_tree_modedata = (*wme.as_ptr()).data.cast();
        mode_tree_resize((*data).data, sx, sy);
    }
}

unsafe fn window_tree_update(wme: NonNull<window_mode_entry>) {
    unsafe {
        let data: *mut window_tree_modedata = (*wme.as_ptr()).data.cast();

        mode_tree_build((*data).data);
        mode_tree_draw(&mut *(*data).data);
        (*pane_ptr_from_id((*data).wp)).flags |= window_pane_flags::PANE_REDRAW;
    }
}

unsafe fn window_tree_get_target(
    item: window_tree_itemdata,
    fs: *mut cmd_find_state,
) -> Option<String> {
    unsafe {
        let mut s = None;
        let mut wl = None;
        let mut wp = None;

        window_tree_pull_item(item, &raw mut s, &raw mut wl, &raw mut wp);

        let mut target = None;
        match item.type_ {
            window_tree_type::WINDOW_TREE_NONE => (),
            window_tree_type::WINDOW_TREE_SESSION => {
                if let Some(s) = s {
                    target = Some(format!("={}:", (*s.as_ptr()).name));
                }
            }
            window_tree_type::WINDOW_TREE_WINDOW => {
                if let (Some(s), Some(wl)) = (s, wl) {
                    target = Some(format!("={}:{}.", (*s.as_ptr()).name, wl.idx));
                }
            }
            window_tree_type::WINDOW_TREE_PANE => {
                if let (Some(s), Some(wl), Some(wp)) = (s, wl, wp) {
                    target = Some(format!(
                        "={}:{}.%{}",
                        (*s.as_ptr()).name,
                        wl.idx,
                        (*wp.as_ptr()).id
                    ));
                }
            }
        }

        if target.is_none() {
            cmd_find_clear_state(fs, cmd_find_flags::empty());
        } else {
            cmd_find_from_winlink_pane(
                fs,
                wl.unwrap(),
                transmute_ptr(wp),
                cmd_find_flags::empty(),
            );
        }

        target
    }
}

unsafe fn window_tree_command_each(
    data: NonNull<window_tree_modedata>,
    &item: &window_tree_itemdata,
    c: *mut client,
    _key: key_code,
) {
    unsafe {
        let mut fs: cmd_find_state = zeroed();

        if let Some(name) = window_tree_get_target(item, &raw mut fs) {
            mode_tree_run_command(c, &raw mut fs, (*data.as_ptr()).entered, Some(&name));
        }
    }
}

unsafe fn window_tree_command_done(_: *mut cmdq_item, modedata: *mut c_void) -> cmd_retval {
    unsafe {
        let data: NonNull<window_tree_modedata> = NonNull::new(modedata.cast()).unwrap();

        if (*data.as_ptr()).dead == 0 {
            mode_tree_build((*data.as_ptr()).data);
            mode_tree_draw(&mut *(*data.as_ptr()).data);
            (*pane_ptr_from_id((*data.as_ptr()).wp)).flags |= window_pane_flags::PANE_REDRAW;
        }
        window_tree_destroy(data);

        cmd_retval::CMD_RETURN_NORMAL
    }
}

/// Kills the current item after its prompt said yes, then finishes like
/// [`window_tree_command_done`]. 3.8 kills from the prompt callback,
/// which runs inside the mode's key handling now that the prompt is in
/// the mode, and its server crashes when the pane killed is the one the
/// mode is in. Queued, the key handling is over before the pane goes.
unsafe fn window_tree_kill_current_done(item: *mut cmdq_item, modedata: *mut c_void) -> cmd_retval {
    unsafe {
        let data: *mut window_tree_modedata = modedata.cast();
        if (*data).dead == 0 {
            let current = mode_tree_get_current((*data).data);
            window_tree_kill_each(NonNull::new_unchecked(data), &current, cmdq_get_client(item), KEYC_NONE);
            server_renumber_all();
        }
        window_tree_command_done(item, modedata)
    }
}

/// Kills the tagged items after their prompt said yes, see
/// [`window_tree_kill_current_done`].
unsafe fn window_tree_kill_tagged_done(item: *mut cmdq_item, modedata: *mut c_void) -> cmd_retval {
    unsafe {
        let data: *mut window_tree_modedata = modedata.cast();
        if (*data).dead == 0 {
            mode_tree_each_tagged((*data).data, window_tree_kill_each, cmdq_get_client(item), KEYC_NONE, 1);
            server_renumber_all();
        }
        window_tree_command_done(item, modedata)
    }
}

/// The answer to the command prompt (:): runs the command for each tagged
/// item, then queues the end of the command.
///
/// # Safety
/// `data` must be the mode's live data, `c` null or a live client.
unsafe fn window_tree_command_answer(
    c: *mut client,
    data: NonNull<window_tree_modedata>,
    text: Option<&[u8]>,
) -> CallbackResult {
    unsafe {
        let Some(text) = text.filter(|t| !t.is_empty()) else {
            return CallbackResult::Close;
        };
        if (*data.as_ptr()).dead != 0 {
            return CallbackResult::Close;
        }

        // The answer has no NUL (answer_text), so it is a C string.
        let entered = CString::new(text).unwrap_or_default();
        (*data.as_ptr()).entered = entered.as_ptr().cast();
        mode_tree_each_tagged(
            (*data.as_ptr()).data,
            window_tree_command_each,
            c,
            KEYC_NONE,
            1,
        );
        (*data.as_ptr()).entered = null_mut();

        (*data.as_ptr()).references += 1;
        let data = data.as_ptr();
        cmdq_append(
            c,
            cmdq_get_callback!(window_tree_command_done, data.cast()),
        );

        CallbackResult::Close
    }
}

unsafe fn window_tree_kill_each(
    _: NonNull<window_tree_modedata>,
    &item: &window_tree_itemdata,
    _: *mut client,
    _: key_code,
) {
    unsafe {

        let mut s = None;
        let mut wl = None;
        let mut wp = None;
        window_tree_pull_item(item, &raw mut s, &raw mut wl, &raw mut wp);

        match item.type_ {
            window_tree_type::WINDOW_TREE_NONE => (),
            window_tree_type::WINDOW_TREE_SESSION => {
                if let Some(s) = s {
                    server_destroy_session(s.as_ptr());
                    session_destroy(s.as_ptr(), 1, c!("window_tree_kill_each"));
                }
            }
            window_tree_type::WINDOW_TREE_WINDOW => {
                if let Some(wl) = wl {
                    server_kill_window(winlink_window(wl), 0);
                }
            }
            window_tree_type::WINDOW_TREE_PANE => {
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
/// `data` must be the mode's live data, `c` null or a live client.
unsafe fn window_tree_kill_current_answer(
    c: *mut client,
    data: NonNull<window_tree_modedata>,
    text: Option<&[u8]>,
) -> CallbackResult {
    unsafe {
        if (*data.as_ptr()).dead != 0 || !answered_yes(text) {
            return CallbackResult::Close;
        }

        // The kill is queued, see window_tree_kill_current_done.
        (*data.as_ptr()).references += 1;
        cmdq_append(
            c,
            cmdq_get_callback!(window_tree_kill_current_done, data.as_ptr().cast()),
        );

        CallbackResult::Close
    }
}

/// The answer to the kill prompt (X): y queues the kill.
///
/// # Safety
/// `data` must be the mode's live data, `c` null or a live client.
unsafe fn window_tree_kill_tagged_answer(
    c: *mut client,
    data: NonNull<window_tree_modedata>,
    text: Option<&[u8]>,
) -> CallbackResult {
    unsafe {
        if (*data.as_ptr()).dead != 0 || !answered_yes(text) {
            return CallbackResult::Close;
        }

        // The kill is queued, see window_tree_kill_current_done.
        (*data.as_ptr()).references += 1;
        cmdq_append(
            c,
            cmdq_get_callback!(window_tree_kill_tagged_done, data.as_ptr().cast()),
        );

        CallbackResult::Close
    }
}

unsafe fn window_tree_mouse(
    data: *mut window_tree_modedata,
    key: key_code,
    mut x: u32,
    item: window_tree_itemdata,
) -> key_code {
    unsafe {
        let mut s = None;
        let mut wl = None;
        let mut wp = None;

        if key != crate::key_codes::KEYC_MOUSEDOWN1_PANE {
            return KEYC_NONE;
        }

        if (*data).left != -1 && x <= (*data).left as u32 {
            return '<' as key_code;
        }
        if (*data).right != -1 && x >= (*data).right as u32 {
            return '>' as key_code;
        }

        if (*data).left != -1 {
            x -= (*data).left as u32;
        } else {
            x = x.saturating_sub(1);
        }
        if x == 0 || (*data).end == 0 {
            x = 0;
        } else {
            x /= (*data).each;
            if (*data).start + x >= (*data).end {
                x = (*data).end - 1;
            }
        }

        window_tree_pull_item(item, &raw mut s, &raw mut wl, &raw mut wp);
        if item.type_ == window_tree_type::WINDOW_TREE_SESSION {
            let Some(s) = s else {
                return KEYC_NONE;
            };
            mode_tree_expand_current((*data).data);

            // Nothing is selected when the click is past the last one.
            let clicked = (*s.as_ptr()).windows().get(((*data).start + x) as usize).copied();
            if let Some(wl) = clicked {
                mode_tree_set_current((*data).data, window_tree_winlink_tag(wl.id));
            }
            return '\r' as key_code;
        }
        if item.type_ == window_tree_type::WINDOW_TREE_WINDOW {
            let Some(wl) = wl else {
                return KEYC_NONE;
            };
            mode_tree_expand_current((*data).data);
            let w = winlink_window(wl);
            let clicked = (*w).state.panes.ids().get(((*data).start + x) as usize).copied();
            if let Some(wp) = NonNull::new(window_pane_ptr(clicked)) {
                mode_tree_set_current((*data).data, window_tree_pane_tag(PaneId((*wp.as_ptr()).id)));
            }
            return '\r' as key_code;
        }
        KEYC_NONE
    }
}

unsafe fn window_tree_key(
    wme: NonNull<window_mode_entry>,
    c: *mut client,
    _: *mut session,
    _: Option<WinlinkId>,
    mut key: key_code,
    m: *mut mouse_event,
) {
    unsafe {
        let wp = pane_ptr_from_id((*wme.as_ptr()).wp);
        let data = (*wme.as_ptr()).data as *mut window_tree_modedata;

        let mut prompt: *mut u8 = null_mut();

        let mut fs: cmd_find_state = zeroed();
        let fsp = &raw mut (*data).fs;

        let tagged: u32;
        let mut x: u32 = 0;
        let mut y: u32 = 0;
        let mut idx: u32 = 0;

        let mut ns = None;
        let mut nwl = None;
        let mut nwp = None;

        let mut item = mode_tree_get_current((*data).data);

        let mut finished = mode_tree_key((*data).data, c, &raw mut key, m, &raw mut x, &raw mut y);

        'again: loop {
            let new_item = mode_tree_get_current((*data).data);
            if item != new_item {
                item = new_item;
                (*data).offset = 0;
            }
            if KEYC_IS_MOUSE(key) && !m.is_null() {
                key = window_tree_mouse(data, key, x, item);
                continue 'again;
            }

            // Keys that do not fit in a byte (with modifiers or special keys) must
            // not match by their low byte, C compares the whole key code.
            match u8::try_from(key).unwrap_or(0) {
                b'<' => (*data).offset -= 1,
                b'>' => (*data).offset += 1,
                b'H' => {
                    mode_tree_expand((*data).data, (*fsp).s.map_or(0, window_tree_session_tag));
                    mode_tree_expand((*data).data, (*fsp).wl.map_or(0, window_tree_winlink_tag));
                    if !mode_tree_set_current((*data).data, (*wme.as_ptr()).wp.map_or(0, window_tree_pane_tag)) {
                        mode_tree_set_current((*data).data, (*fsp).wl.map_or(0, window_tree_winlink_tag));
                    }
                }
                b'm' => {
                    window_tree_pull_item(item, &raw mut ns, &raw mut nwl, &raw mut nwp);
                    server_set_marked(transmute_ptr(ns), nwl.map(|wl: Winlink| wl.id), transmute_ptr(nwp));
                    mode_tree_build((*data).data);
                }
                b'M' => {
                    server_clear_marked();
                    mode_tree_build((*data).data);
                }
                b'i' => {
                    (*data).preview_is_info = !(*data).preview_is_info;
                    let view = if (*data).preview_is_info { "info" } else { "preview" };
                    mode_tree_view_name(&mut *(*data).data, view);
                }
                b'x' => {
                    window_tree_pull_item(item, &raw mut ns, &raw mut nwl, &raw mut nwp);
                    // TODO there were breaks here which would have broken out
                    match item.type_ {
                        window_tree_type::WINDOW_TREE_NONE => (),
                        window_tree_type::WINDOW_TREE_SESSION => {
                            if let Some(ns) = ns {
                                prompt = format_nul!("Kill session {}? ", (*ns.as_ptr()).name);
                            }
                        }
                        window_tree_type::WINDOW_TREE_WINDOW => {
                            if let Some(nwl) = nwl {
                                prompt = format_nul!("Kill window {}? ", nwl.idx);
                            }
                        }
                        window_tree_type::WINDOW_TREE_PANE => {
                            if nwp.is_some_and(|nwp| {
                                window_pane_index(nwp.as_ptr(), &raw mut idx) == 0
                            }) {
                                prompt = format_nul!("Kill pane {}? ", idx);
                            }
                        }
                    }
                    if prompt.is_null() {
                        break;
                    }
                    mode_tree_set_prompt(
                        (*data).data,
                        c,
                        prompt,
                        c!(""),
                        PromptType::Command,
                        prompt_flags::PROMPT_SINGLE | prompt_flags::PROMPT_NOFORMAT | (*data).prompt_flags,
                        Box::new(|_, data, c, text| window_tree_kill_current_answer(c, data, text)),
                    );
                    free_(prompt);
                }
                b'X' => {
                    tagged = mode_tree_count_tagged((*data).data);
                    if tagged == 0 {
                        break;
                    }
                    prompt = format_nul!("Kill {} tagged? ", tagged);
                    mode_tree_set_prompt(
                        (*data).data,
                        c,
                        prompt,
                        c!(""),
                        PromptType::Command,
                        prompt_flags::PROMPT_SINGLE | prompt_flags::PROMPT_NOFORMAT | (*data).prompt_flags,
                        Box::new(|_, data, c, text| window_tree_kill_tagged_answer(c, data, text)),
                    );
                    free_(prompt);
                }
                b':' => {
                    tagged = mode_tree_count_tagged((*data).data);
                    prompt = if tagged != 0 {
                        format_nul!("({} tagged) ", tagged)
                    } else {
                        format_nul!("(current) ")
                    };
                    mode_tree_set_prompt(
                        (*data).data,
                        c,
                        prompt,
                        c!(""),
                        PromptType::Command,
                        prompt_flags::PROMPT_NOFORMAT,
                        Box::new(|_, data, c, text| window_tree_command_answer(c, data, text)),
                    );
                    free_(prompt);
                }
                b'\r' => {
                    if let Some(name) = window_tree_get_target(item, &raw mut fs) {
                        mode_tree_run_command(c, null_mut(), (*data).command, Some(&name));
                    }
                    finished = 1;
                }
                _ => (),
            }

            if finished != 0 {
                window_pane_reset_mode(wp);
            } else {
                mode_tree_draw(&mut *(*data).data);
                (*wp).flags |= window_pane_flags::PANE_REDRAW;
            }
            break 'again;
        }
    }
}
