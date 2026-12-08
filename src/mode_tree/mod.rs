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
use crate::options_::options_get_number_;
use crate::prompt::{Fire, KeyResult};
use crate::prompt_draw::{OwnedPrompt, prompt_call, prompt_draw, prompt_env, prompt_layout, prompt_setup};
use crate::prompt_history::prompt_history_add;
use crate::sort::{SortCriteria, SortOrder};
use crate::*;

mod tree;
#[cfg(test)]
mod tests;

pub use self::tree::{ModeTree, TreeItemId, TreeKey, contains as search_contains};

/// What a mode gives its tree: callbacks that take the mode's data `D`
/// and its item values `I`.
pub struct ModeTreeCallbacks<D, I> {
    /// Builds the mode's items with [`mode_tree_add`], sorted by the
    /// criteria given (a copy of the tree's, so the callback may change
    /// the tree), with the tag of the item to make current and the filter
    /// (null for none).
    pub build: unsafe fn(NonNull<D>, &SortCriteria, *mut u64, *const u8),
    /// Draws the preview of an item in the space given.
    pub draw: unsafe fn(NonNull<D>, &I, *mut screen_write_ctx, u32, u32),
    /// Whether an item matches a search. Without it the name is searched.
    pub search: Option<SearchFn<D, I>>,
    /// Runs a key chosen from the mode's menu.
    pub menu: Option<unsafe fn(NonNull<D>, *mut client, key_code)>,
    /// How many lines the preview wants on a screen of the height given.
    pub height: Option<unsafe fn(NonNull<D>, u32) -> u32>,
    /// The key that chooses an item on a line (`KEYC_UNKNOWN` for none).
    /// Without it lines get 0 to 9 and M-a to M-z.
    pub key: Option<KeyFn<D, I>>,
    /// Swaps the items of two lines (the current one first) and says
    /// whether it did. The mode tree then follows the item it moved.
    pub swap: Option<SwapFn<D, I>>,
}

/// Whether an item matches a search, ignoring the case of ASCII letters
/// when the last argument is set (the search is in lower case).
pub type SearchFn<D, I> = unsafe fn(NonNull<D>, &I, &CStr, bool) -> bool;
/// The key that chooses an item on a line.
pub type KeyFn<D, I> = unsafe fn(NonNull<D>, &I, u32) -> key_code;
/// Swaps the items of two lines.
pub type SwapFn<D, I> = unsafe fn(NonNull<D>, &I, &I, &SortCriteria) -> bool;

/// A function [`mode_tree_each_tagged`] calls for each item.
pub type mode_tree_each_cb<D, I> = unsafe fn(NonNull<D>, &I, *mut client, key_code);

/// A choose mode's tree with what is not safe yet: the mode's callbacks
/// and data (`D`), the screen, the prompt and the references held on it. The
/// items, lines and keys are the safe [`ModeTree`] in `tree`.
pub struct mode_tree_data<D, I> {
    dead: i32,
    references: u32,
    zoomed: i32,

    wp: Option<PaneId>,
    modedata: NonNull<D>,
    menu: &'static [menu_item],
    cbs: ModeTreeCallbacks<D, I>,

    /// The items with the mode's values, the lines and the place in them.
    tree: ModeTree<I>,

    screen: screen,

    /// A prompt open inside the mode, drawn on its last line, or its
    /// first with the status line at the top.
    prompt: Option<Box<OwnedPrompt>>,
    /// The column of the prompt's cursor, set when it is drawn.
    prompt_cx: u32,
    /// Whether the prompt is on the first line.
    prompt_top: bool,
}

/// The owner of a tree mode's open menu: the tree, the client that
/// opened it (by ID: a menu belongs to its window and can outlive the
/// client) and the line it was opened on. It holds a reference on the
/// tree, given back by [`mode_tree_menu_done`].
pub struct TreeMenu {
    /// The tree, a `mode_tree_data` of the mode's types.
    data: *mut c_void,
    /// [`mode_tree_menu_done_for`] for those types.
    done: unsafe fn(*mut c_void, Option<ClientId>, u32, MenuOutcome),
    c: Option<ClientId>,
    line: u32,
}

#[cfg(test)]
impl TreeMenu {
    /// An owner with no tree, for tests that never tell it.
    pub fn detached() -> Self {
        fn nothing(_: *mut c_void, _: Option<ClientId>, _: u32, _: MenuOutcome) {}
        TreeMenu {
            data: null_mut(),
            done: nothing,
            c: None,
            line: 0,
        }
    }
}

static MODE_TREE_MENU_ITEMS: [menu_item; 4] = [
    menu_item::new("Scroll Left", '<' as u64, null_mut()),
    menu_item::new("Scroll Right", '>' as u64, null_mut()),
    menu_item::new("", KEYC_NONE, null_mut()),
    menu_item::new("Cancel", 'q' as u64, null_mut()),
];

/// Swaps the current line's item with the next one at the same depth
/// under the same parent, up (`direction` below 0) or down, when the
/// mode has a swap callback and it agrees (3.8's K, J, S-Up and S-Down).
/// The current line moves with the item and the tree is built again.
///
/// # Safety
/// `mtd` must be a live mode tree with its lines built.
unsafe fn mode_tree_swap<D, I: Clone>(mtd: *mut mode_tree_data<D, I>, direction: i32) {
    unsafe {
        let Some(swapcb) = (*mtd).cbs.swap else {
            return;
        };
        let tree = &(*mtd).tree;
        let Some(swap_with) = tree.swap_target(direction) else {
            return;
        };

        let crit = tree.sort_crit.clone();
        let cur = tree.item(tree.lines[tree.current as usize].item).data.clone();
        let other = tree.item(tree.lines[swap_with].item).data.clone();
        if swapcb((*mtd).modedata, &cur, &other, &crit) {
            (*mtd).tree.current = swap_with as u32;
            mode_tree_build(mtd);
        }
    }
}

/// Moves up a line, to the last from the first when `wrap` is not 0.
///
/// # Safety
/// `mtd` must be a valid mode tree.
pub unsafe fn mode_tree_up<D, I: Clone>(mtd: *mut mode_tree_data<D, I>, wrap: i32) {
    unsafe { (*mtd).tree.up(wrap != 0) }
}

/// Moves down a line, to the first from the last when `wrap` is not 0.
/// Says whether it moved.
///
/// # Safety
/// `mtd` must be a valid mode tree.
pub unsafe fn mode_tree_down<D, I: Clone>(mtd: *mut mode_tree_data<D, I>, wrap: i32) -> bool {
    unsafe { (*mtd).tree.down(wrap != 0) }
}

/// The value of the current line's item.
///
/// # Safety
/// `mtd` must be a valid mode tree with a line.
pub unsafe fn mode_tree_get_current<D, I: Clone>(mtd: *mut mode_tree_data<D, I>) -> I {
    unsafe {
        let tree = &(*mtd).tree;
        tree.item(tree.current_item().unwrap()).data.clone()
    }
}

/// The name of the current line's item.
///
/// # Safety
/// `mtd` must be a valid mode tree with a line.
pub unsafe fn mode_tree_get_current_name<D, I: Clone>(mtd: *mut mode_tree_data<D, I>) -> String {
    unsafe {
        let tree = &(*mtd).tree;
        tree.item(tree.current_item().unwrap()).name.clone()
    }
}

/// Expands the current line's item and builds the tree again if that
/// changed it.
///
/// # Safety
/// `mtd` must be a valid mode tree.
pub unsafe fn mode_tree_expand_current<D, I: Clone>(mtd: *mut mode_tree_data<D, I>) {
    unsafe {
        if (*mtd).tree.expand_current() {
            mode_tree_build(mtd);
        }
    }
}

/// Collapses the current line's item and builds the tree again if that
/// changed it.
///
/// # Safety
/// `mtd` must be a valid mode tree.
pub unsafe fn mode_tree_collapse_current<D, I: Clone>(mtd: *mut mode_tree_data<D, I>) {
    unsafe {
        if (*mtd).tree.collapse_current() {
            mode_tree_build(mtd);
        }
    }
}

/// Expands the item with `tag` if it shows, and builds the tree again if
/// that changed it.
///
/// # Safety
/// `mtd` must be a valid mode tree.
pub unsafe fn mode_tree_expand<D, I: Clone>(mtd: *mut mode_tree_data<D, I>, tag: u64) {
    unsafe {
        if (*mtd).tree.expand_tag(tag) {
            mode_tree_build(mtd);
        }
    }
}

/// Makes the line of the item with `tag` current, or the first. Says
/// whether it was found.
///
/// # Safety
/// `mtd` must be a valid mode tree.
pub unsafe fn mode_tree_set_current<D, I: Clone>(mtd: *mut mode_tree_data<D, I>, tag: u64) -> bool {
    unsafe { (*mtd).tree.set_current(tag) }
}

/// How many lines are tagged.
///
/// # Safety
/// `mtd` must be a valid mode tree.
pub unsafe fn mode_tree_count_tagged<D, I: Clone>(mtd: *mut mode_tree_data<D, I>) -> u32 {
    unsafe { (*mtd).tree.count_tagged() }
}

/// Calls `cb` for every tagged line's item, or the current one when none
/// is tagged and `current` is not 0.
///
/// # Safety
/// `mtd` must be a valid mode tree and `c` null or a valid client. `cb`
/// must not build the tree.
pub unsafe fn mode_tree_each_tagged<D, I: Clone>(mtd: *mut mode_tree_data<D, I>,
    cb: mode_tree_each_cb<D, I>,
    c: *mut client,
    key: key_code,
    current: i32,
) {
    unsafe {
        for id in (*mtd).tree.tagged_or_current(current != 0) {
            let item = (*mtd).tree.item(id).data.clone();
            cb((*mtd).modedata, &item, c, key);
        }
    }
}

/// Starts a mode tree on pane `wp` with the mode's callbacks and data,
/// reading -N, -O, -r and -f from `args`, and points `s` at its screen.
///
/// # Safety
/// `wp` must be a valid pane, `args` valid arguments and `s` writable.
pub unsafe fn mode_tree_start<D, I: Clone>(
    wp: *mut window_pane,
    args: *mut args,
    cbs: ModeTreeCallbacks<D, I>,
    modedata: NonNull<D>,
    menu: &'static [menu_item],
    order_seq: &'static [SortOrder],
    s: *mut *mut screen,
) -> *mut mode_tree_data<D, I> {
    unsafe {
        // An unknown -O was refused by the command, as 3.8's
        // sort_order_from_string gives SORT_END for it.
        let sort_crit = SortCriteria {
            order: cstr_to_str_(args_get_(args, 'O')).and_then(SortOrder::from_name),
            reversed: args_has(args, 'r'),
            order_seq,
        };
        let filter = if args_has(args, 'f') {
            Some(CStr::from_ptr(args_get_(args, 'f').cast()).to_owned())
        } else {
            None
        };
        let mut mtd = Box::new(mode_tree_data {
            references: 1,
            wp: pane_id_from_ptr(wp),
            modedata,
            menu,
            cbs,
            dead: 0,
            zoomed: 0,
            tree: ModeTree::new(!args_has(args, 'N'), filter, sort_crit),
            screen: screen::new(
                screen_size_x(&raw mut (*wp).term.base),
                screen_size_y(&raw mut (*wp).term.base),
                0,
            ),
            prompt: None,
            prompt_cx: 0,
            prompt_top: false,
        });
        mtd.screen.mode &= !mode_flag::MODE_CURSOR;
        *s = &raw mut mtd.screen;

        Box::leak(mtd)
    }
}

/// Zooms the pane for -Z, remembering whether it was zoomed before.
///
/// # Safety
/// `mtd` must be a valid mode tree on a live pane, `args` valid.
pub unsafe fn mode_tree_zoom<D, I: Clone>(mtd: *mut mode_tree_data<D, I>, args: *mut args) {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id((*mtd).wp);

        if args_has(args, 'Z') {
            (*mtd).zoomed = i32::from((*window_pane_window(wp)).state.zoomed);
            if (*mtd).zoomed == 0 && window_zoom(wp) == 0 {
                server_redraw_window(window_pane_window(wp));
            }
        } else {
            (*mtd).zoomed = -1;
        }
    }
}

/// Sets how many lines the tree has, the rest of the screen is the
/// preview.
///
/// # Safety
/// `mtd` must be a valid mode tree.
pub unsafe fn mode_tree_set_height<D, I: Clone>(mtd: *mut mode_tree_data<D, I>) {
    unsafe {
        let sy = screen_size_y(&raw mut (*mtd).screen);
        let asked = (*mtd).cbs.height.map(|height| height((*mtd).modedata, sy));
        (*mtd).tree.set_height(sy, asked);
    }
}

/// Builds the tree again with the mode's build callback, keeping the
/// current item, expanded and tagged state, and lays it out.
///
/// # Safety
/// `mtd` must be a valid mode tree whose mode's callbacks may run.
pub unsafe fn mode_tree_build<D, I: Clone>(mtd: *mut mode_tree_data<D, I>) {
    unsafe {
        let s = &raw mut (*mtd).screen;

        let mut tag = (*mtd).tree.current_tag().unwrap_or(u64::MAX);
        (*mtd).tree.begin_build();

        // 3.8's sort callback: a mode with orders starts at its first.
        let crit = &mut (*mtd).tree.sort_crit;
        if crit.order.is_none() {
            crit.order = crit.order_seq.first().copied();
        }
        let crit = crit.clone();
        let filter = (*mtd).tree.filter.clone();
        ((*mtd).cbs.build)(
            (*mtd).modedata,
            &crit,
            &raw mut tag,
            filter.as_ref().map_or(null(), |f| f.as_ptr().cast()),
        );
        (*mtd).tree.no_matches = (*mtd).tree.is_empty();
        if (*mtd).tree.no_matches {
            ((*mtd).cbs.build)((*mtd).modedata, &crit, &raw mut tag, null_mut());
        }
        (*mtd).tree.end_build();

        let modedata = (*mtd).modedata;
        match (*mtd).cbs.key {
            Some(keycb) => {
                // SAFETY: the mode's key callback takes its data, which
                // lives as long as the tree.
                let mut keys = |item: &I, line: u32| -> key_code { keycb(modedata, item, line) };
                (*mtd).tree.build_lines(Some(&mut keys));
            }
            None => (*mtd).tree.build_lines(None),
        }

        if tag == u64::MAX
            && let Some(current) = (*mtd).tree.current_tag()
        {
            tag = current;
        }
        (*mtd).tree.set_current(tag);

        (*mtd).tree.width = screen_size_x(s);
        if (*mtd).tree.preview {
            mode_tree_set_height(mtd);
        } else {
            (*mtd).tree.height = screen_size_y(s);
        }
        (*mtd).tree.check_selected();
    }
}

/// Gives back a reference, and frees the mode tree with the last.
///
/// # Safety
/// `mtd` must be a mode tree on which the caller holds a reference.
pub unsafe fn mode_tree_remove_ref<D, I: Clone>(mtd: *mut mode_tree_data<D, I>) {
    unsafe {
        (*mtd).references -= 1;
        if (*mtd).references == 0 {
            drop(Box::from_raw(mtd));
        }
    }
}

/// Closes the mode tree: unzooms, closes the prompt, drops the items and
/// marks it dead, then gives back the mode's reference.
///
/// # Safety
/// `mtd` must be a valid mode tree, not used by the mode afterwards.
pub unsafe fn mode_tree_free<D, I: Clone>(mtd: *mut mode_tree_data<D, I>) {
    unsafe {
        let wp = pane_ptr_from_id((*mtd).wp);

        if (*mtd).zoomed == 0 {
            server_unzoom_window(window_pane_window(wp));
        }

        mode_tree_clear_prompt(mtd);
        (*mtd).tree.clear();
        // The screen is dropped with the last reference, in
        // mode_tree_remove_ref.

        (*mtd).tree.search = None;
        (*mtd).tree.filter = None;

        (*mtd).dead = 1;
        mode_tree_remove_ref(mtd);
    }
}

/// Resizes the screen, builds and draws the tree again.
///
/// # Safety
/// `mtd` must be a valid mode tree on a live pane.
pub unsafe fn mode_tree_resize<D, I: Clone>(mtd: *mut mode_tree_data<D, I>, sx: u32, sy: u32) {
    unsafe {
        let s: *mut screen = &raw mut (*mtd).screen;

        screen_resize(s, sx, sy, 0);

        mode_tree_build(mtd);
        mode_tree_draw(&mut *mtd);

        (*pane_ptr_from_id((*mtd).wp)).flags |= window_pane_flags::PANE_REDRAW;
    }
}

/// Adds an item to the tree being built (see [`ModeTree::add`]). `text`
/// is null or a NUL terminated format.
///
/// # Safety
/// `mtd` must be a valid mode tree being built and `text` null or NUL
/// terminated.
pub unsafe fn mode_tree_add<D, I: Clone>(mtd: *mut mode_tree_data<D, I>,
    parent: Option<TreeItemId>,
    itemdata: I,
    tag: u64,
    name: &str,
    text: *const u8,
    expanded: Option<bool>,
) -> TreeItemId {
    unsafe {
        let text = (!text.is_null()).then(|| CStr::from_ptr(text.cast()).to_bytes());
        (*mtd).tree.add(parent, itemdata, tag, name, text, expanded)
    }
}

/// Makes the preview of an item show its parent's.
///
/// # Safety
/// `mtd` must be a valid mode tree being built.
pub unsafe fn mode_tree_draw_as_parent<D, I: Clone>(mtd: *mut mode_tree_data<D, I>, id: TreeItemId) {
    unsafe { (*mtd).tree.item_mut(id).draw_as_parent = true }
}

/// Makes an item one that cannot be tagged.
///
/// # Safety
/// `mtd` must be a valid mode tree being built.
pub unsafe fn mode_tree_no_tag<D, I: Clone>(mtd: *mut mode_tree_data<D, I>, id: TreeItemId) {
    unsafe { (*mtd).tree.item_mut(id).no_tag = true }
}

/// Takes an item out of the tree being built.
///
/// # Safety
/// `mtd` must be a valid mode tree being built.
pub unsafe fn mode_tree_remove<D, I: Clone>(mtd: *mut mode_tree_data<D, I>, id: TreeItemId) {
    unsafe { (*mtd).tree.remove(id) }
}

/// Draws the tree, the preview of the current item and the prompt into
/// the mode's screen.
///
/// # Safety
/// `mtd` must be a valid mode tree on a live pane.
pub unsafe fn mode_tree_draw<D, I: Clone>(mtd: &mut mode_tree_data<D, I>) {
    unsafe {
        let wp = pane_ptr_from_id(mtd.wp);
        let s = &raw mut mtd.screen;
        let oo = (*window_pane_window(wp)).options;
        let mut ctx = screen_write_ctx::new();

        let mut gc0: GridCell = zeroed();
        let mut gc: GridCell = zeroed();

        'done: {
            if mtd.tree.lines.is_empty() {
                return;
            }
            let tree = &mtd.tree;

            memcpy__(&raw mut gc0, &raw const GRID_DEFAULT_CELL);
            memcpy__(&raw mut gc, &raw const GRID_DEFAULT_CELL);
            style_apply(&mut gc, oo, "mode-style", null_mut());

            let w = tree.width;
            let h = tree.height;

            screen_write_start(&raw mut ctx, s);
            screen_write_clearscreen(&raw mut ctx, 8);

            let mut keylen: usize = 0;
            for line in &tree.lines {
                let mti = tree.item(line.item);
                if mti.key == KEYC_NONE {
                    continue;
                }
                if mti.keystr.len() + 3 > keylen {
                    keylen = mti.keystr.len() + 3;
                }
            }

            for (i, line) in tree.lines.iter().enumerate() {
                if (i as u32) < tree.offset {
                    continue;
                }
                if i as u32 > (tree.offset + h).wrapping_sub(1) {
                    break;
                }
                let mti = tree.item(line.item);

                screen_write_cursormove(&raw mut ctx, 0, i as i32 - tree.offset as i32, 0);

                let key = if mti.key != KEYC_NONE {
                    let pad = keylen - 2 - mti.keystr.len();
                    format!("({0}){2:>1$}", mti.keystr, pad, "")
                } else {
                    String::new()
                };

                let symbol = if line.flat {
                    ""
                } else if !mti.has_children() {
                    "  "
                } else if mti.expanded {
                    "- "
                } else {
                    "+ "
                };

                let mut start = String::new();
                if line.depth != 0 {
                    let parent_last = mti.parent().is_some_and(|p| tree.lines[tree.item(p).line as usize].last);
                    for _ in 1..line.depth {
                        if parent_last {
                            start.push_str("    ");
                        } else {
                            start.push_str("\x01x\x01   ");
                        }
                    }
                    if line.last {
                        start.push_str("\x01mq\x01> ");
                    } else {
                        start.push_str("\x01tq\x01> ");
                    }
                }
                start.push_str(symbol);

                let tag = if mti.tagged { "*" } else { "" };
                let text = format!(
                    "{1:<0$}{2}{3}{4}{5}",
                    keylen,
                    key,
                    start,
                    mti.name,
                    tag,
                    if mti.text.is_some() { ": " } else { "" },
                );
                let mut width = utf8_cstrwidth_(text.as_bytes());
                if width > w {
                    width = w;
                }

                if mti.tagged {
                    gc.attr ^= GridAttr::GRID_ATTR_BRIGHT;
                    gc0.attr ^= GridAttr::GRID_ATTR_BRIGHT;
                }

                if i as u32 != tree.current {
                    screen_write_clearendofline(&raw mut ctx, 8);
                    screen_write_nputs!(&raw mut ctx, w as isize, &raw mut gc0, "{}", text);
                    // The text may hold bytes that are not UTF-8, drawn as
                    // 3.8 draws them.
                    if let Some(text) = &mti.text {
                        format_draw(&raw mut ctx, &raw mut gc0, w - width, text, null_mut(), 0);
                    }
                } else {
                    screen_write_clearendofline(&raw mut ctx, gc.bg as u32);
                    screen_write_nputs!(&raw mut ctx, w as isize, &raw mut gc, "{}", text);
                    if let Some(text) = &mti.text {
                        format_draw(&raw mut ctx, &raw mut gc, w - width, text, null_mut(), 0);
                    }
                }

                if mti.tagged {
                    gc.attr ^= GridAttr::GRID_ATTR_BRIGHT;
                    gc0.attr ^= GridAttr::GRID_ATTR_BRIGHT;
                }
            }

            let sy = screen_size_y(s);
            if !tree.preview || sy <= 4 || h <= 4 || sy - h <= 4 || w <= 4 {
                break 'done;
            }

            let mut id = tree.lines[tree.current as usize].item;
            if tree.item(id).draw_as_parent {
                id = tree.item(id).parent().expect("an item drawn as its parent has one");
            }
            let mti = tree.item(id);

            screen_write_cursormove(&raw mut ctx, 0, h as i32, 0);
            screen_write_box(&raw mut ctx, w, sy - h, box_lines::BOX_LINES_DEFAULT, null(), None);

            let text = if !tree.sort_crit.order_seq.is_empty() {
                format!(
                    " {} (sort: {}{})",
                    mti.name,
                    tree.sort_crit.order.map_or("", SortOrder::name),
                    if tree.sort_crit.reversed { ", reversed" } else { "" },
                )
            } else {
                format!(" {}", mti.name)
            };
            if w - 2 >= text.len() as u32 {
                screen_write_cursormove(&raw mut ctx, 1, h as i32, 0);
                screen_write_puts!(&raw mut ctx, &raw mut gc0, "{}", text);

                let n = if tree.no_matches { "no matches".len() } else { "active".len() };

                if tree.filter.is_some() && w as usize - 2 >= text.len() + 10 + n + 2 {
                    screen_write_puts!(&raw mut ctx, &raw mut gc0, " (filter: ");
                    if tree.no_matches {
                        screen_write_puts!(&raw mut ctx, &raw mut gc, "no matches");
                    } else {
                        screen_write_puts!(&raw mut ctx, &raw mut gc0, "active");
                    }
                    screen_write_puts!(&raw mut ctx, &raw mut gc0, ") ");
                } else {
                    screen_write_puts!(&raw mut ctx, &raw mut gc0, " ");
                }
            }

            let box_x = w - 4;
            let box_y = sy - h - 2;

            if box_x != 0 && box_y != 0 {
                screen_write_cursormove(&raw mut ctx, 2, h as i32 + 1, 0);
                let item = mti.data.clone();
                (mtd.cbs.draw)(mtd.modedata, &item, &raw mut ctx, box_x, box_y);
            }
        }
        // done:
        if mtd.prompt.is_some() {
            mode_tree_draw_prompt(mtd, &raw mut ctx);
        } else {
            (*s).mode &= !mode_flag::MODE_CURSOR;
            screen_write_cursormove(&raw mut ctx, 0, mtd.tree.current as i32 - mtd.tree.offset as i32, 0);
        }
        screen_write_stop(&raw mut ctx);
    }
}

/// Draws the prompt on the mode's last line, or its first with the
/// status line at the top, and puts the cursor there (3.8's
/// `mode_tree_draw_prompt`).
///
/// # Safety
/// `ctx` must be a started context on the mode's screen.
unsafe fn mode_tree_draw_prompt<D, I: Clone>(mtd: &mut mode_tree_data<D, I>, ctx: *mut screen_write_ctx) {
    unsafe {
        let s = &raw mut mtd.screen;
        let (sx, sy) = (screen_size_x(s), screen_size_y(s));
        if sx == 0 || sy == 0 {
            return;
        }
        let py = if mtd.prompt_top { 0 } else { sy - 1 };
        let Some((pr, state)) = mtd.prompt.as_mut().map(|op| (&raw const op.prompt, &raw mut op.state)) else {
            return;
        };
        (*s).mode |= mode_flag::MODE_CURSOR;
        // The prompt is not changed while it is drawn.
        mtd.prompt_cx = prompt_draw(pr, state, ctx, 0, sx, py);
        screen_write_cursormove(ctx, mtd.prompt_cx as i32, py as i32, 0);
    }
}

/// Closes the prompt in the mode, if there is one.
///
/// # Safety
/// `mtd` must be a valid mode tree. It may be freed if the prompt held
/// the last reference.
pub unsafe fn mode_tree_clear_prompt<D, I: Clone>(mtd: *mut mode_tree_data<D, I>) {
    unsafe {
        let Some(op) = (*mtd).prompt.take() else {
            return;
        };
        (*mtd).screen.mode &= !mode_flag::MODE_CURSOR;
        op.release();
        mode_tree_remove_ref(mtd);
    }
}

/// Opens a prompt inside the mode for client `c`, replacing any prompt
/// it has (3.8's `mode_tree_set_prompt`). The prompt holds a reference
/// to the mode. The callback gets `data` and returns 0 to close, the free
/// function is called when the prompt goes.
///
/// # Safety
/// `mtd` must be a valid mode tree, `c` null or a valid client, `prompt`
/// and `input` null or NUL terminated, and the callbacks must accept
/// `data`.
#[expect(clippy::too_many_arguments, reason = "3.8's mode_tree_set_prompt")]
pub unsafe fn mode_tree_set_prompt<D, I: Clone, T>(
    mtd: *mut mode_tree_data<D, I>,
    c: *mut client,
    prompt: *const u8,
    input: *const u8,
    ty: PromptType,
    flags: prompt_flags,
    inputcb: unsafe fn(*mut client, NonNull<T>, *const u8, KeyResult) -> i32,
    freecb: unsafe fn(NonNull<T>),
    data: *mut T,
) {
    unsafe {
        let s = if c.is_null() { null_mut() } else { client_get_session(c) };
        let oo = if s.is_null() { GLOBAL_S_OPTIONS } else { (*s).options };

        mode_tree_clear_prompt(mtd);
        (*mtd).references += 1;
        (*mtd).prompt_top = options_get_number_(oo, "status-position") == 0;

        let setup = prompt_setup(s, null_mut(), prompt, input, ty, flags | prompt_flags::PROMPT_ISMODE);
        (*mtd).prompt = Some(Box::new(OwnedPrompt::new(setup, c, null_mut(), inputcb, freecb, data)));

        mode_tree_draw(&mut *mtd);
        (*pane_ptr_from_id((*mtd).wp)).flags |= window_pane_flags::PANE_REDRAW;
    }
}

/// Fires the callback of the mode's prompt for `fire` and returns the
/// key's result.
///
/// # Safety
/// `mtd` must be a valid mode tree with a reference held by the caller.
unsafe fn mode_tree_prompt_fire<D, I: Clone>(mtd: *mut mode_tree_data<D, I>, fire: Fire, result: KeyResult) -> KeyResult {
    unsafe {
        let Some((cb, c, data)) = (*mtd).prompt.as_ref().map(|op| op.callback()) else {
            return result;
        };
        let said = prompt_call(cb, c, data, &fire);
        match (*mtd).prompt.as_mut() {
            Some(op) if op.data() == data => op.prompt.fired(&fire, said, result),
            _ => result,
        }
    }
}

/// Passes a key to the prompt in the mode (the prompt part of 3.8's
/// `mode_tree_key`). A mouse key is a left click on the prompt line.
///
/// # Safety
/// `mtd` must be a valid mode tree with a prompt and a reference held by
/// the caller, `c` null or a valid client, `m` null or the key's mouse
/// event.
unsafe fn mode_tree_prompt_key<D, I: Clone>(mtd: *mut mode_tree_data<D, I>,
    c: *mut client,
    key: key_code,
    m: *const mouse_event,
) -> KeyResult {
    unsafe {
        let Some(op) = (*mtd).prompt.as_deref_mut() else {
            return KeyResult::NotHandled;
        };
        op.client = if c.is_null() { None } else { Some((*c).id) };
        let data = op.data();

        let out = if KEYC_IS_MOUSE(key) {
            let wp = pane_ptr_from_id((*mtd).wp);
            let sx = screen_size_x(&raw mut (*mtd).screen);
            let py = if (*mtd).prompt_top {
                0
            } else {
                screen_size_y(&raw mut (*mtd).screen).saturating_sub(1)
            };
            let mut x = 0;
            let mut y = 0;
            if m.is_null()
                || MOUSE_BUTTONS((*m).report.b) != MOUSE_BUTTON_1
                || MOUSE_DRAG((*m).report.b)
                || MOUSE_RELEASE((*m).report.b)
                || cmd_mouse_at(wp, &*m, &raw mut x, &raw mut y, 0) != 0
                || y != py
            {
                None
            } else {
                // The prompt is not changed while it is laid out.
                let Some((pr, state)) =
                    (*mtd).prompt.as_mut().map(|op| (&raw const op.prompt, &raw mut op.state))
                else {
                    return KeyResult::NotHandled;
                };
                let pl = prompt_layout(pr, state, 0, sx);
                (*mtd).prompt.as_mut().map(|op| op.prompt.mouse(x, &pl))
            }
        } else {
            let mut env = prompt_env(key);
            (*mtd).prompt.as_mut().map(|op| op.prompt.key(key, &mut env))
        };
        let Some(out) = out else {
            if let Some(op) = (*mtd).prompt.as_mut() {
                op.client = None;
            }
            return KeyResult::NotHandled;
        };

        if let Some((ty, line)) = &out.history {
            prompt_history_add(*ty, line);
        }
        let mut result = out.result;
        for fire in out.fires {
            result = mode_tree_prompt_fire(mtd, fire, result);
        }

        let same = (*mtd).prompt.as_ref().is_some_and(|op| op.data() == data);
        if same && let Some(op) = (*mtd).prompt.as_mut() {
            op.client = None;
        }
        // Only an explicit close or the prompt marking itself closed ends
        // it, cursor movement and editing keep it open.
        if same && (result == KeyResult::Close || (*mtd).prompt.as_ref().is_some_and(|op| op.prompt.closed())) {
            mode_tree_clear_prompt(mtd);
        }
        if (*mtd).dead == 0 && (out.redraw || !same || (*mtd).prompt.is_none()) {
            mode_tree_draw(&mut *mtd);
            let wp = pane_ptr_from_id((*mtd).wp);
            if !wp.is_null() {
                (*wp).flags |= window_pane_flags::PANE_REDRAW;
            }
        }
        result
    }
}

/// Finds the next item that matches the search in the direction set,
/// expands what is above it, builds the tree and makes it current.
///
/// # Safety
/// `mtd` must be a valid mode tree with lines, on a live pane.
pub unsafe fn mode_tree_search_set<D, I: Clone>(mtd: *mut mode_tree_data<D, I>) {
    unsafe {
        let searchcb = (*mtd).cbs.search;
        let modedata = (*mtd).modedata;
        let found = (*mtd).tree.search_next(|item, search, icase| match searchcb {
            // SAFETY: the mode's search callback takes its data and items.
            Some(searchcb) => searchcb(modedata, &item.data.clone(), search, icase),
            None => search_contains(item.name.as_bytes(), search.to_bytes(), icase),
        });
        let Some(id) = found else {
            return;
        };
        let tag = (*mtd).tree.item(id).tag;
        (*mtd).tree.expand_parents(id);

        mode_tree_build(mtd);
        mode_tree_set_current(mtd, tag);
        mode_tree_draw(&mut *mtd);
        (*pane_ptr_from_id((*mtd).wp)).flags |= window_pane_flags::PANE_REDRAW;
    }
}

/// The search prompt's callback: sets the search and finds the next
/// match.
///
/// # Safety
/// `mtd` must hold a reference on the mode tree, `s` null or NUL
/// terminated.
pub unsafe fn mode_tree_search_callback<D, I: Clone>(
    _c: *mut client,
    mtd: NonNull<mode_tree_data<D, I>>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let mtd: *mut mode_tree_data<D, I> = mtd.as_ptr();

        if (*mtd).dead != 0 {
            return 0;
        }

        (*mtd).tree.set_search((!s.is_null()).then(|| CStr::from_ptr(s.cast())));
        if (*mtd).tree.search.is_some() {
            mode_tree_search_set(mtd);
        }

        0
    }
}

/// Gives back the search prompt's reference.
///
/// # Safety
/// `data` must hold a reference on the mode tree.
pub unsafe fn mode_tree_search_free<D, I: Clone>(data: NonNull<mode_tree_data<D, I>>) {
    unsafe {
        mode_tree_remove_ref(data.as_ptr());
    }
}

/// The filter prompt's callback: sets or clears the filter and builds the
/// tree again.
///
/// # Safety
/// `data` must hold a reference on the mode tree, `s` null or NUL
/// terminated.
pub unsafe fn mode_tree_filter_callback<D, I: Clone>(
    _c: *mut client,
    data: NonNull<mode_tree_data<D, I>>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let mtd: *mut mode_tree_data<D, I> = data.as_ptr();

        if (*mtd).dead != 0 {
            return 0;
        }

        if s.is_null() || *s == b'\0' {
            (*mtd).tree.filter = None;
        } else {
            (*mtd).tree.filter = Some(CStr::from_ptr(s.cast()).to_owned());
        }

        mode_tree_build(mtd);
        mode_tree_draw(&mut *mtd);
        (*pane_ptr_from_id((*mtd).wp)).flags |= window_pane_flags::PANE_REDRAW;

        0
    }
}

/// Gives back the filter prompt's reference.
///
/// # Safety
/// `data` must hold a reference on the mode tree.
pub unsafe fn mode_tree_filter_free<D, I: Clone>(data: NonNull<mode_tree_data<D, I>>) {
    unsafe {
        mode_tree_remove_ref(data.as_ptr());
    }
}

/// Acts on what came of a tree mode's menu (`mode_tree_menu_callback`).
///
/// # Safety
/// `menu` must hold its reference on a tree that is still allocated.
pub unsafe fn mode_tree_menu_done(menu: TreeMenu, outcome: MenuOutcome) {
    unsafe { (menu.done)(menu.data, menu.c, menu.line, outcome) }
}

/// [`mode_tree_menu_done`] for a tree of the mode's types: a choice runs
/// the mode's menu callback with the item's key on the line the menu was
/// opened on, unless the mode has died or the line is gone. Gives back
/// the menu's reference on the tree either way.
///
/// # Safety
/// `data` must be a `mode_tree_data<D, I>` on which the menu holds a
/// reference.
unsafe fn mode_tree_menu_done_for<D, I: Clone>(data: *mut c_void, c: Option<ClientId>, line: u32, outcome: MenuOutcome) {
    unsafe {
        let mtd: *mut mode_tree_data<D, I> = data.cast();
        if let MenuOutcome::Chosen { key, .. } = outcome
            && key != KEYC_NONE
            && (*mtd).dead == 0
            && line < (*mtd).tree.lines.len() as u32
        {
            (*mtd).tree.current = line;
            // A client that is gone is no client, where 3.8 passes its
            // freed pointer.
            let c = c.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
            (*mtd).cbs.menu.unwrap()((*mtd).modedata, c, key);
        }
        mode_tree_remove_ref(mtd);
    }
}

/// Opens the menu of a tree mode for client `c` at `x`, `y` in the pane:
/// the mode's own menu for the line there, or with `outside` the menu of
/// the space outside the tree. The menu holds a reference on the mode
/// until its callback runs.
///
/// # Safety
/// `mtd` must be a valid mode and `c` a valid client with a session.
pub unsafe fn mode_tree_display_menu<D, I: Clone>(mtd: *mut mode_tree_data<D, I>,
    c: *mut client,
    mut x: u32,
    y: u32,
    outside: i32,
) {
    unsafe {
        let tree = &(*mtd).tree;
        let line = if tree.offset + y > tree.lines.len() as u32 - 1 {
            tree.current
        } else {
            tree.offset + y
        };
        let name = tree.item(tree.lines[line as usize].item).name.clone();

        let (items, title) = if outside == 0 {
            (
                (*mtd).menu,
                format!("#[align=centre]{name}"),
            )
        } else {
            (MODE_TREE_MENU_ITEMS.as_slice(), String::new())
        };
        let mut menu = menu_create(&title);
        menu_add_items(&mut menu, items, null_mut(), c, null_mut());

        let owner = TreeMenu {
            data: mtd.cast(),
            done: mode_tree_menu_done_for::<D, I>,
            c: client_to_id(c),
            line,
        };
        (*mtd).references += 1;

        #[expect(clippy::manual_midpoint, reason = "not really being used as midpoint calculation")]
        if x >= (menu.width + 4) / 2 {
            x -= (menu.width + 4) / 2;
        } else {
            x = 0;
        }
        // The menu is placed in the window, the click was in the pane.
        let (xoff, yoff) = (*mtd).wp.and_then(|id| pane_from_id(id)).map_or((0, 0), |wp| ((*wp).xoff, (*wp).yoff));
        let opened = menu_display(
            menu,
            menu_flags::empty(),
            0,
            null_mut(),
            x + xoff,
            y + yoff,
            c,
            box_lines::BOX_LINES_DEFAULT,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            Some(MenuOwner::Tree(owner)),
        );
        if let Err(Some(MenuOwner::Tree(owner))) = opened {
            // The menu never tells its owner, so the reference on the
            // mode is given back here (upstream bec6ce54).
            mode_tree_remove_ref(owner.data.cast::<mode_tree_data<D, I>>());
        }
    }
}

/// Handles a key in the mode tree: the prompt first, then the mouse, then
/// the tree's own keys. Returns 1 when the mode is to close. A key that
/// chose a line becomes Enter, one used up becomes `KEYC_NONE`, and the
/// rest go on to the mode. `xp` and `yp` are where a mouse key was.
///
/// # Safety
/// `mtd` must be a valid mode tree on a live pane, `c` null or a valid
/// client, `m` null or the key's mouse event, `xp` and `yp` null or
/// writable.
pub unsafe fn mode_tree_key<D, I: Clone>(mtd: *mut mode_tree_data<D, I>,
    c: *mut client,
    key: *mut key_code,
    m: *mut mouse_event,
    xp: *mut u32,
    yp: *mut u32,
) -> i32 {
    unsafe {
        let mut x: u32 = 0;
        let mut y: u32 = 0;

        // Nothing to act on in an empty list (upstream 85d72b99).
        if (*mtd).tree.lines.is_empty() {
            *key = KEYC_NONE;
            return 1;
        }

        // A prompt in the mode gets the key first. The mode stays alive
        // while its callbacks run, they may kill its pane.
        if (*mtd).prompt.is_some() {
            (*mtd).references += 1;
            let result = mode_tree_prompt_key(mtd, c, *key, m);
            let dead = (*mtd).dead != 0;
            mode_tree_remove_ref(mtd);
            if dead || result != KeyResult::NotHandled {
                *key = KEYC_NONE;
                return 0;
            }
        }

        if KEYC_IS_MOUSE(*key) && !m.is_null() {
            if cmd_mouse_at(pane_ptr_from_id((*mtd).wp), &*m, &raw mut x, &raw mut y, 0) != 0 {
                *key = KEYC_NONE;
                return 0;
            }
            if !xp.is_null() {
                *xp = x;
            }
            if !yp.is_null() {
                *yp = y;
            }
            let tree = &mut (*mtd).tree;
            if x > tree.width || y > tree.height {
                // Read before the menu, which may drop the last
                // reference on the mode (upstream b88c08f8).
                let preview = tree.preview;
                if *key == crate::key_codes::KEYC_MOUSEDOWN3_PANE {
                    mode_tree_display_menu(mtd, c, x, y, 1);
                }
                if !preview {
                    *key = KEYC_NONE;
                }
                return 0;
            }
            if tree.offset + y < tree.lines.len() as u32 {
                if *key == crate::key_codes::KEYC_MOUSEDOWN1_PANE
                    || *key == crate::key_codes::KEYC_MOUSEDOWN3_PANE
                    || *key == crate::key_codes::KEYC_DOUBLECLICK1_PANE
                {
                    tree.current = tree.offset + y;
                }
                if *key == crate::key_codes::KEYC_DOUBLECLICK1_PANE {
                    *key = b'\r' as u64;
                } else {
                    if *key == crate::key_codes::KEYC_MOUSEDOWN3_PANE {
                        mode_tree_display_menu(mtd, c, x, y, 0);
                    }
                    *key = KEYC_NONE;
                }
            } else {
                if *key == crate::key_codes::KEYC_MOUSEDOWN3_PANE {
                    mode_tree_display_menu(mtd, c, x, y, 0);
                }
                *key = KEYC_NONE;
            }
            return 0;
        }

        match (*mtd).tree.key(*key, !m.is_null()) {
            TreeKey::Pass => (),
            TreeKey::Close => return 1,
            TreeKey::Choose => *key = b'\r' as u64,
            TreeKey::Rebuild => mode_tree_build(mtd),
            TreeKey::Swap(direction) => mode_tree_swap(mtd, direction),
            TreeKey::SearchPrompt => {
                (*mtd).references += 1;
                mode_tree_set_prompt(
                    mtd,
                    c,
                    c!("(search) "),
                    c!(""),
                    PromptType::Search,
                    prompt_flags::PROMPT_NOFORMAT,
                    mode_tree_search_callback,
                    mode_tree_search_free,
                    mtd,
                );
            }
            TreeKey::Search => mode_tree_search_set(mtd),
            TreeKey::FilterPrompt => {
                (*mtd).references += 1;
                let filter = (*mtd).tree.filter.clone();
                mode_tree_set_prompt(
                    mtd,
                    c,
                    c!("(filter) "),
                    filter.as_ref().map_or(null(), |f| f.as_ptr().cast()),
                    PromptType::Search,
                    prompt_flags::PROMPT_NOFORMAT,
                    mode_tree_filter_callback,
                    mode_tree_filter_free,
                    mtd,
                );
            }
            TreeKey::ClearFilter => {
                mode_tree_clear_prompt(mtd);
                mode_tree_build(mtd);
                mode_tree_draw(&mut *mtd);
                (*pane_ptr_from_id((*mtd).wp)).flags |= window_pane_flags::PANE_REDRAW;
            }
            TreeKey::Preview => {
                mode_tree_build(mtd);
                if (*mtd).tree.preview {
                    (*mtd).tree.check_selected();
                }
            }
        }
        0
    }
}

pub unsafe fn mode_tree_run_command(
    c: *mut client,
    fs: *mut cmd_find_state,
    template: *const u8,
    name: Option<&str>,
) {
    unsafe {
        let mut error: *mut u8 = null_mut();

        let command = cmd_template_replace(template, name, 1);
        if !command.is_null() && *command != b'\0' {
            let state = cmdq_new_state(fs, null_mut(), cmdq_state_flags::empty());
            let status = cmd_parse_and_append(CStr::from_ptr(command.cast()).to_bytes(), None, c, Some(&state), &raw mut error);
            if status == cmd_parse_status::CMD_PARSE_ERROR {
                if !c.is_null() {
                    *error = (*error).to_ascii_uppercase();
                    status_message_set!(c, -1, 1, false, false, "{}", _s(error));
                }
                free_(error);
            }
            drop(state);
        }
        free_(command);
    }
}
