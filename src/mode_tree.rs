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

/// Builds a mode's items, sorted by the criteria given (a copy of the
/// mode tree's, so the callback may change the tree).
pub type mode_tree_build_cb =
    Option<unsafe fn(_: NonNull<c_void>, _: &SortCriteria, _: *mut u64, _: *const u8)>;
pub type mode_tree_draw_cb = Option<
    unsafe fn(
        _: *mut c_void,
        _: Option<NonNull<c_void>>,
        _: *mut screen_write_ctx,
        _: c_uint,
        _: c_uint,
    ),
>;
pub type mode_tree_search_cb =
    Option<unsafe fn(_: *mut c_void, _: NonNull<c_void>, _: *const u8) -> bool>;
pub type mode_tree_menu_cb = Option<unsafe fn(_: NonNull<c_void>, _: *mut client, _: key_code)>;
pub type mode_tree_height_cb = Option<unsafe fn(_: *mut c_void, _: c_uint) -> c_uint>;
pub type mode_tree_key_cb =
    Option<unsafe fn(_: NonNull<c_void>, _: NonNull<c_void>, _: c_uint) -> key_code>;
/// Swaps the items of two lines (the current one first) and says
/// whether it did. The mode tree then follows the item it moved.
pub type mode_tree_swap_cb =
    Option<unsafe fn(_: NonNull<c_void>, _: NonNull<c_void>, _: &SortCriteria) -> bool>;
pub type mode_tree_each_cb =
    Option<unsafe fn(_: NonNull<c_void>, _: NonNull<c_void>, _: *mut client, _: key_code)>;

#[derive(Copy, Clone, Eq, PartialEq)]
enum mode_tree_search_dir {
    MODE_TREE_SEARCH_FORWARD,
    MODE_TREE_SEARCH_BACKWARD,
}

pub struct mode_tree_data {
    dead: i32,
    references: u32,
    zoomed: i32,

    wp: Option<PaneId>,
    modedata: *mut c_void,
    menu: &'static [menu_item],

    /// How the items are sorted. Its `order_seq` is the mode's orders,
    /// which the O key cycles through. A mode without orders (customize
    /// mode) shows no sort in its title.
    sort_crit: SortCriteria,

    buildcb: mode_tree_build_cb,
    drawcb: mode_tree_draw_cb,
    searchcb: mode_tree_search_cb,
    menucb: mode_tree_menu_cb,
    heightcb: mode_tree_height_cb,
    keycb: mode_tree_key_cb,
    swapcb: mode_tree_swap_cb,

    /// Root-level tree items. Rebuilt on each `mode_tree_build` call.
    children: Vec<*mut mode_tree_item>,
    /// Previous tree items, kept during rebuild to preserve expanded and tagged state.
    saved: Vec<*mut mode_tree_item>,

    line_list: Vec<mode_tree_line>,

    depth: u32,

    width: u32,
    height: u32,

    offset: u32,
    current: u32,

    screen: screen,

    preview: bool,
    search: *mut u8,
    filter: *mut u8,
    no_matches: i32,
    search_dir: mode_tree_search_dir,

    /// A prompt open inside the mode, drawn on its last line, or its
    /// first with the status line at the top.
    prompt: Option<Box<OwnedPrompt>>,
    /// The column of the prompt's cursor, set when it is drawn.
    prompt_cx: u32,
    /// Whether the prompt is on the first line.
    prompt_top: bool,
}

/// A node in the mode tree. Each item can have child items, forming a
/// recursive tree (e.g. sessions → windows → panes). Allocated with xcalloc,
/// so Vec fields must be initialized with `ptr::write`.
pub struct mode_tree_item {
    parent: *mut mode_tree_item,
    itemdata: *mut c_void,
    line: u32,

    key: key_code,
    keystr: *mut u8,
    keylen: usize,

    tag: u64,
    name: *mut u8,
    text: *mut u8,

    expanded: bool,
    tagged: i32,

    draw_as_parent: i32,
    no_tag: i32,

    children: Vec<*mut mode_tree_item>,
}

struct mode_tree_line {
    item: *mut mode_tree_item,
    depth: u32,
    last: i32,
    flat: i32,
}

/// The owner of a tree mode's open menu: the tree, the client that
/// opened it (by ID: a menu belongs to its window and can outlive the
/// client) and the line it was opened on. It holds a reference on the
/// tree, given back by [`mode_tree_menu_done`].
pub struct TreeMenu {
    data: *mut mode_tree_data,
    c: Option<ClientId>,
    line: u32,
}

#[cfg(test)]
impl TreeMenu {
    /// An owner with no tree, for tests that never tell it.
    pub fn detached() -> Self {
        TreeMenu { data: null_mut(), c: None, line: 0 }
    }
}

static MODE_TREE_MENU_ITEMS: [menu_item; 4] = [
    menu_item::new("Scroll Left", '<' as u64, null_mut()),
    menu_item::new("Scroll Right", '>' as u64, null_mut()),
    menu_item::new("", KEYC_NONE, null_mut()),
    menu_item::new("Cancel", 'q' as u64, null_mut()),
];

/// Return the sibling list that contains `mti`, either its parent's children
/// or the root children list in `mtd`.
unsafe fn mode_tree_siblings<'a>(
    mtd: *mut mode_tree_data,
    mti: *mut mode_tree_item,
) -> &'a Vec<*mut mode_tree_item> {
    unsafe {
        if (*mti).parent.is_null() {
            &(*mtd).children
        } else {
            &(*(*mti).parent).children
        }
    }
}

/// Get the next sibling of `mti`, or null if it's the last in its list.
unsafe fn mode_tree_next_sibling(
    mtd: *mut mode_tree_data,
    mti: *mut mode_tree_item,
) -> *mut mode_tree_item {
    unsafe {
        let siblings = mode_tree_siblings(mtd, mti);
        let pos = siblings.iter().position(|&p| p == mti);
        match pos {
            Some(i) if i + 1 < siblings.len() => siblings[i + 1],
            _ => null_mut(),
        }
    }
}

/// Get the previous sibling of `mti`, or null if it's the first in its list.
unsafe fn mode_tree_prev_sibling(
    mtd: *mut mode_tree_data,
    mti: *mut mode_tree_item,
) -> *mut mode_tree_item {
    unsafe {
        let siblings = mode_tree_siblings(mtd, mti);
        let pos = siblings.iter().position(|&p| p == mti);
        match pos {
            Some(i) if i > 0 => siblings[i - 1],
            _ => null_mut(),
        }
    }
}

/// Recursively search for an item with the given tag in a list and its children.
unsafe fn mode_tree_find_item(mtl: &Vec<*mut mode_tree_item>, tag: u64) -> *mut mode_tree_item {
    unsafe {
        for &mti in mtl {
            if (*mti).tag == tag {
                return mti;
            }
            let child = mode_tree_find_item(&(*mti).children, tag);
            if !child.is_null() {
                return child;
            }
        }
        null_mut()
    }
}

unsafe fn mode_tree_free_item(mti: *mut mode_tree_item) {
    unsafe {
        mode_tree_free_items(&mut (*mti).children);

        free_((*mti).name);
        free_((*mti).text);
        free_((*mti).keystr);

        std::ptr::drop_in_place(&raw mut (*mti).children);
        free_(mti);
    }
}

/// Free all items in a list and their children recursively, then clear the list.
unsafe fn mode_tree_free_items(mtl: &mut Vec<*mut mode_tree_item>) {
    unsafe {
        for &mti in mtl.iter() {
            mode_tree_free_item(mti);
        }
        mtl.clear();
    }
}

unsafe fn mode_tree_check_selected(mtd: *mut mode_tree_data) {
    unsafe {
        // If the current line would now be off screen reset the offset to the
        // last visible line.
        if (*mtd).current > (*mtd).height - 1 {
            (*mtd).offset = (*mtd).current - (*mtd).height + 1;
        }
    }
}

unsafe fn mode_tree_clear_lines(mtd: *mut mode_tree_data) {
    unsafe {
        (*mtd).line_list = Vec::new();
    }
}

/// Recursively flatten the tree into `line_list` for rendering. Each item
/// becomes a `mode_tree_line` entry, and expanded items have their children
/// appended immediately after.
unsafe fn mode_tree_build_lines(mtd: *mut mode_tree_data, mtl: &Vec<*mut mode_tree_item>, depth: u32) {
    unsafe {
        let mut flat = 1;
        let last_item = mtl.last().copied().unwrap_or(null_mut());

        (*mtd).depth = depth;
        for &mti in mtl {
            (*mtd).line_list.push(mode_tree_line {
                item: mti,
                depth,
                last: (mti == last_item) as i32,
                flat: 0,
            });

            (*mti).line = (*mtd).line_list.len() as u32 - 1;
            if !(*mti).children.is_empty() {
                flat = 0;
            }
            if (*mti).expanded {
                mode_tree_build_lines(mtd, &(*mti).children, depth + 1);
            }

            if let Some(keycb) = (*mtd).keycb {
                (*mti).key = keycb(
                    NonNull::new((*mtd).modedata).unwrap(),
                    NonNull::new((*mti).itemdata).unwrap(),
                    (*mti).line,
                );
                if (*mti).key == KEYC_UNKNOWN {
                    (*mti).key = KEYC_NONE;
                }
            } else if (*mti).line < 10 {
                (*mti).key = (b'0' as u32 + (*mti).line) as u64;
            } else if (*mti).line < 36 {
                (*mti).key = KEYC_META | (b'a' as u32 + (*mti).line - 10) as u64;
            } else {
                (*mti).key = KEYC_NONE;
            }
            if (*mti).key != KEYC_NONE {
                (*mti).keystr = xstrdup__(&key_string_lookup_key((*mti).key, 0));
                (*mti).keylen = strlen((*mti).keystr);
            } else {
                (*mti).keystr = null_mut();
                (*mti).keylen = 0;
            }
        }
        for &mti in mtl {
            for line in &mut (*mtd).line_list {
                if line.item == mti {
                    line.flat = flat;
                }
            }
        }
    }
}

unsafe fn mode_tree_clear_tagged(mtl: &Vec<*mut mode_tree_item>) {
    unsafe {
        for &mti in mtl {
            (*mti).tagged = 0;
            mode_tree_clear_tagged(&(*mti).children);
        }
    }
}

/// The line `current` swaps with, given every line's depth: the next
/// line at the same depth under the same parent, `direction` lines at a
/// time, up when it is below 0. Deeper lines in between (children of a
/// line passed) are stepped over. None when the walk leaves the list or
/// reaches a line nearer the root first.
fn swap_partner(depths: &[u32], current: usize, direction: i32) -> Option<usize> {
    let current_depth = *depths.get(current)?;
    let step = direction.unsigned_abs() as usize;
    let mut i = current;
    loop {
        i = if direction < 0 {
            i.checked_sub(step)?
        } else {
            Some(i + step).filter(|&i| i < depths.len())?
        };
        if depths[i] <= current_depth {
            return (depths[i] == current_depth).then_some(i);
        }
    }
}

/// Swaps the current line's item with the next one at the same depth
/// under the same parent, up (`direction` below 0) or down, when the
/// mode has a swap callback and it agrees (3.8's K, J, S-Up and S-Down).
/// The current line moves with the item and the tree is built again.
///
/// # Safety
/// `mtd` must be a live mode tree with its lines built.
unsafe fn mode_tree_swap(mtd: *mut mode_tree_data, direction: i32) {
    unsafe {
        let Some(swapcb) = (*mtd).swapcb else {
            return;
        };
        let lines = &(*mtd).line_list;
        let current = (*mtd).current as usize;
        let depths: Vec<u32> = lines.iter().map(|l| l.depth).collect();
        let Some(swap_with) = swap_partner(&depths, current, direction) else {
            return;
        };

        let crit = (*mtd).sort_crit.clone();
        let cur = NonNull::new((*lines[current].item).itemdata).unwrap();
        let other = NonNull::new((*lines[swap_with].item).itemdata).unwrap();
        if swapcb(cur, other, &crit) {
            (*mtd).current = swap_with as u32;
            mode_tree_build(mtd);
        }
    }
}

pub unsafe fn mode_tree_up(mtd: *mut mode_tree_data, wrap: i32) {
    unsafe {
        // An empty list has nothing to move to (upstream 2e9c6c25).
        if (*mtd).line_list.is_empty() {
            return;
        }
        if (*mtd).current == 0 {
            if wrap != 0 {
                (*mtd).current = (*mtd).line_list.len() as u32 - 1;
                if (*mtd).line_list.len() as u32 >= (*mtd).height {
                    (*mtd).offset = (*mtd).line_list.len() as u32 - (*mtd).height;
                }
            }
        } else {
            (*mtd).current -= 1;
            if (*mtd).current < (*mtd).offset {
                (*mtd).offset -= 1;
            }
        }
    }
}

pub unsafe fn mode_tree_down(mtd: *mut mode_tree_data, wrap: i32) -> bool {
    unsafe {
        if (*mtd).line_list.is_empty() {
            return false;
        }
        if (*mtd).current == (*mtd).line_list.len() as u32 - 1 {
            if wrap != 0 {
                (*mtd).current = 0;
                (*mtd).offset = 0;
            } else {
                return false;
            }
        } else {
            (*mtd).current += 1;
            if (*mtd).current > (*mtd).offset + (*mtd).height - 1 {
                (*mtd).offset += 1;
            }
        }

        true
    }
}

pub unsafe fn mode_tree_get_current(mtd: *mut mode_tree_data) -> NonNull<c_void> {
    NonNull::new(unsafe { mode_tree_get_current_ptr(mtd) }).unwrap()
}

/// The data of the current line's item, null for an item without data
/// (customize mode's categories), as 3.8's `mode_tree_get_current`.
///
/// # Safety
/// `mtd` must be a valid mode tree with a line.
pub unsafe fn mode_tree_get_current_ptr(mtd: *mut mode_tree_data) -> *mut c_void {
    unsafe { (*(&(*mtd).line_list)[(*mtd).current as usize].item).itemdata }
}

pub unsafe fn mode_tree_get_current_name(mtd: *mut mode_tree_data) -> *const u8 {
    unsafe { (*(&(*mtd).line_list)[(*mtd).current as usize].item).name }
}

pub unsafe fn mode_tree_expand_current(mtd: *mut mode_tree_data) {
    unsafe {
        if !(*(&(*mtd).line_list)[(*mtd).current as usize].item).expanded {
            (*(&mut (*mtd).line_list)[(*mtd).current as usize].item).expanded = true;
            mode_tree_build(mtd);
        }
    }
}

pub unsafe fn mode_tree_collapse_current(mtd: *mut mode_tree_data) {
    unsafe {
        if (*(&(*mtd).line_list)[(*mtd).current as usize].item).expanded {
            (*(&mut (*mtd).line_list)[(*mtd).current as usize].item).expanded = false;
            mode_tree_build(mtd);
        }
    }
}

pub unsafe fn mode_tree_get_tag(mtd: &mode_tree_data, tag: u64) -> Option<usize> {
    unsafe {
        mtd.line_list
            .iter()
            .position(|line| (*line.item).tag == tag)
    }
}

pub unsafe fn mode_tree_expand(mtd: *mut mode_tree_data, tag: u64) {
    unsafe {
        let Some(found) = mode_tree_get_tag(&*mtd, tag) else {
            return;
        };
        if !(*(&(*mtd).line_list)[found].item).expanded {
            (*(&mut (*mtd).line_list)[found].item).expanded = true;
            mode_tree_build(mtd);
        }
    }
}

pub unsafe fn mode_tree_set_current(mtd: *mut mode_tree_data, tag: u64) -> bool {
    unsafe {
        if let Some(found) = mode_tree_get_tag(&*mtd, tag) {
            (*mtd).current = found as u32;
            // TODO does this same problem exist in upstream?
            if (*mtd).line_list.is_empty() {
                return false;
            }
            if (*mtd).current > (*mtd).height.saturating_sub(1) {
                (*mtd).offset = (*mtd).current - (*mtd).height + 1;
            } else {
                (*mtd).offset = 0;
            }
            return true;
        }
        (*mtd).current = 0;
        (*mtd).offset = 0;
        false
    }
}

pub unsafe fn mode_tree_count_tagged(mtd: *mut mode_tree_data) -> u32 {
    unsafe {
        (*mtd)
            .line_list
            .iter()
            .filter(|line| (*line.item).tagged != 0)
            .count() as u32
    }
}

pub unsafe fn mode_tree_each_tagged(
    mtd: *mut mode_tree_data,
    cb: mode_tree_each_cb,
    c: *mut client,
    key: key_code,
    current: i32,
) {
    unsafe {
        let mut fired = false;
        for line in &mut (*mtd).line_list {
            let mti = line.item;
            if (*mti).tagged != 0 {
                fired = true;
                cb.unwrap()(
                    NonNull::new((*mtd).modedata).unwrap(),
                    NonNull::new((*mti).itemdata).unwrap(),
                    c,
                    key,
                );
            }
        }
        if !fired && current != 0 {
            let mti = (&(*mtd).line_list)[(*mtd).current as usize].item;
            cb.unwrap()(
                NonNull::new((*mtd).modedata).unwrap(),
                NonNull::new((*mti).itemdata).unwrap(),
                c,
                key,
            );
        }
    }
}

pub unsafe fn mode_tree_start(
    wp: *mut window_pane,
    args: *mut args,
    buildcb: mode_tree_build_cb,
    drawcb: mode_tree_draw_cb,
    searchcb: mode_tree_search_cb,
    menucb: mode_tree_menu_cb,
    heightcb: mode_tree_height_cb,
    keycb: mode_tree_key_cb,
    swapcb: mode_tree_swap_cb,
    modedata: *mut c_void,
    menu: &'static [menu_item],
    order_seq: &'static [SortOrder],
    s: *mut *mut screen,
) -> *mut mode_tree_data {
    unsafe {
        let mut mtd = Box::new(mode_tree_data {
            references: 1,
            wp: pane_id_from_ptr(wp),
            modedata,
            menu,
            preview: !args_has(args, 'N'),

            buildcb,
            drawcb,
            searchcb,
            menucb,
            heightcb,
            keycb,
            swapcb,
            dead: 0,
            zoomed: 0,
            // An unknown -O was refused by the command, as 3.8's
            // sort_order_from_string gives SORT_END for it.
            sort_crit: SortCriteria {
                order: cstr_to_str_(args_get_(args, 'O')).and_then(SortOrder::from_name),
                reversed: args_has(args, 'r'),
                order_seq,
            },
            children: Vec::new(),
            saved: Vec::new(),
            line_list: Vec::default(),
            depth: Default::default(),
            width: Default::default(),
            height: Default::default(),
            offset: Default::default(),
            current: Default::default(),
            screen: screen_placeholder(),
            search: Default::default(),
            filter: if args_has(args, 'f') {
                xstrdup(args_get_(args, 'f')).as_ptr()
            } else {
                null_mut()
            },
            no_matches: Default::default(),
            search_dir: zeroed(),
            prompt: None,
            prompt_cx: 0,
            prompt_top: false,
        });

        // The placeholder the data was made with is dropped here.
        mtd.screen = screen::new(
            screen_size_x(&raw mut (*wp).term.base),
            screen_size_y(&raw mut (*wp).term.base),
            0,
        );
        mtd.screen.mode &= !mode_flag::MODE_CURSOR;
        *s = &raw mut mtd.screen;

        Box::leak(mtd)
    }
}

pub unsafe fn mode_tree_zoom(mtd: *mut mode_tree_data, args: *mut args) {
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

pub unsafe fn mode_tree_set_height(mtd: *mut mode_tree_data) {
    unsafe {
        let s: *mut screen = &raw mut (*mtd).screen;

        if let Some(heightcb) = (*mtd).heightcb {
            let height = heightcb(mtd.cast(), screen_size_y(s));
            if height < screen_size_y(s) {
                (*mtd).height = screen_size_y(s) - height;
            }
        } else {
            (*mtd).height = (screen_size_y(s) / 3) * 2;
            if (*mtd).height > (*mtd).line_list.len() as u32 {
                (*mtd).height = screen_size_y(s) / 2;
            }
        }
        if (*mtd).height < 10 {
            (*mtd).height = screen_size_y(s);
        }
        if screen_size_y(s) - (*mtd).height < 2 {
            (*mtd).height = screen_size_y(s);
        }
    }
}

pub unsafe fn mode_tree_build(mtd: *mut mode_tree_data) {
    unsafe {
        let s = &raw mut (*mtd).screen;

        let mut tag = if !(*mtd).line_list.is_empty() {
            (*(&(*mtd).line_list)[(*mtd).current as usize].item).tag
        } else {
            u64::MAX
        };

        debug_assert!((*mtd).saved.is_empty());
        (*mtd).saved = std::mem::take(&mut (*mtd).children);

        // 3.8's sort callback: a mode with orders starts at its first.
        if (*mtd).sort_crit.order.is_none() {
            (*mtd).sort_crit.order = (*mtd).sort_crit.order_seq.first().copied();
        }
        let crit = (*mtd).sort_crit.clone();
        (*mtd).buildcb.unwrap()(
            NonNull::new((*mtd).modedata).unwrap(),
            &crit,
            &raw mut tag,
            (*mtd).filter,
        );
        (*mtd).no_matches = (*mtd).children.is_empty() as i32;
        if (*mtd).no_matches != 0 {
            (*mtd).buildcb.unwrap()(
                NonNull::new((*mtd).modedata).unwrap(),
                &crit,
                &raw mut tag,
                null_mut(),
            );
        }

        mode_tree_free_items(&mut (*mtd).saved);

        mode_tree_clear_lines(mtd);
        mode_tree_build_lines(mtd, &(*mtd).children, 0);

        if !(*mtd).line_list.is_empty() && tag == u64::MAX {
            tag = (*(&(*mtd).line_list)[(*mtd).current as usize].item).tag;
        }
        mode_tree_set_current(mtd, tag);

        (*mtd).width = screen_size_x(s);
        if (*mtd).preview {
            mode_tree_set_height(mtd);
        } else {
            (*mtd).height = screen_size_y(s);
        }
        mode_tree_check_selected(mtd);
    }
}

pub unsafe fn mode_tree_remove_ref(mtd: *mut mode_tree_data) {
    unsafe {
        (*mtd).references -= 1;
        if (*mtd).references == 0 {
            std::ptr::drop_in_place(&raw mut (*mtd).children);
            std::ptr::drop_in_place(&raw mut (*mtd).saved);
            std::ptr::drop_in_place(&raw mut (*mtd).line_list);
            std::ptr::drop_in_place(&raw mut (*mtd).screen);
            free_(mtd);
        }
    }
}

pub unsafe fn mode_tree_free(mtd: *mut mode_tree_data) {
    unsafe {
        let wp = pane_ptr_from_id((*mtd).wp);

        if (*mtd).zoomed == 0 {
            server_unzoom_window(window_pane_window(wp));
        }

        mode_tree_clear_prompt(mtd);
        mode_tree_free_items(&mut (*mtd).children);
        mode_tree_clear_lines(mtd);
        // The screen is dropped with the last reference, in
        // mode_tree_remove_ref.

        free_((*mtd).search);
        free_((*mtd).filter);

        (*mtd).dead = 1;
        mode_tree_remove_ref(mtd);
    }
}

pub unsafe fn mode_tree_resize(mtd: *mut mode_tree_data, sx: u32, sy: u32) {
    unsafe {
        let s: *mut screen = &raw mut (*mtd).screen;

        screen_resize(s, sx, sy, 0);

        mode_tree_build(mtd);
        mode_tree_draw(&mut *mtd);

        (*pane_ptr_from_id((*mtd).wp)).flags |= window_pane_flags::PANE_REDRAW;
    }
}

pub unsafe fn mode_tree_add(
    mtd: *mut mode_tree_data,
    parent: *mut mode_tree_item,
    itemdata: *mut c_void,
    tag: u64,
    name: &str,
    text: *const u8,
    expanded: Option<bool>,
) -> *mut mode_tree_item {
    unsafe {
        // log_debug("%s: %llu, %s %s", __func__, (unsigned long long)tag, name, (text == NULL ? "" : text));

        let mti: *mut mode_tree_item = xcalloc1::<mode_tree_item>() as *mut mode_tree_item;
        (*mti).parent = parent;
        (*mti).itemdata = itemdata;

        (*mti).tag = tag;
        (*mti).name = xstrdup__(name);
        if !text.is_null() {
            (*mti).text = xstrdup(text).as_ptr();
        }

        let saved = mode_tree_find_item(&(*mtd).saved, tag);
        if !saved.is_null() {
            if parent.is_null() || (*parent).expanded {
                (*mti).tagged = (*saved).tagged;
            }
            (*mti).expanded = (*saved).expanded;
        } else {
            (*mti).expanded = expanded.unwrap_or(true);
        }

        std::ptr::write(&raw mut (*mti).children, Vec::new());

        if !parent.is_null() {
            (*parent).children.push(mti);
        } else {
            (*mtd).children.push(mti);
        }

        mti
    }
}

pub unsafe fn mode_tree_draw_as_parent(mti: *mut mode_tree_item) {
    unsafe {
        (*mti).draw_as_parent = 1;
    }
}

pub unsafe fn mode_tree_no_tag(mti: *mut mode_tree_item) {
    unsafe {
        (*mti).no_tag = 1;
    }
}

pub unsafe fn mode_tree_remove(mtd: *mut mode_tree_data, mti: *mut mode_tree_item) {
    unsafe {
        let parent: *mut mode_tree_item = (*mti).parent;

        if !parent.is_null() {
            (*parent).children.retain(|&p| p != mti);
        } else {
            (*mtd).children.retain(|&p| p != mti);
        }
        mode_tree_free_item(mti);
    }
}

pub unsafe fn mode_tree_draw(mtd: &mut mode_tree_data) {
    unsafe {
        let wp = pane_ptr_from_id(mtd.wp);
        let s = &raw mut mtd.screen;
        let oo = (*window_pane_window(wp)).options;
        let mut ctx = screen_write_ctx::new();

        let mut gc0: GridCell = zeroed();
        let mut gc: GridCell = zeroed();

        'done: {
            if mtd.line_list.is_empty() {
                return;
            }

            memcpy__(&raw mut gc0, &raw const GRID_DEFAULT_CELL);
            memcpy__(&raw mut gc, &raw const GRID_DEFAULT_CELL);
            style_apply(&mut gc, oo, "mode-style", null_mut());

            let w = mtd.width;
            let h = mtd.height;

            screen_write_start(&raw mut ctx, s);
            screen_write_clearscreen(&raw mut ctx, 8);

            let mut keylen: i32 = 0;
            for line in &mtd.line_list {
                let mti = line.item;
                if (*mti).key == KEYC_NONE {
                    continue;
                }
                if (*mti).keylen as i32 + 3 > keylen {
                    keylen = (*mti).keylen as i32 + 3;
                }
            }

            for i in 0..mtd.line_list.len() {
                // line = &mtd.line_list[i] // but we don't want to borrow
                if (i as u32) < mtd.offset {
                    continue;
                }
                if i as u32 > mtd.offset + h - 1 {
                    break;
                }
                let mti = mtd.line_list[i].item;

                screen_write_cursormove(&raw mut ctx, 0, i as i32 - mtd.offset as i32, 0);

                let pad = keylen - 2 - (*mti).keylen as i32;
                let key = if (*mti).key != KEYC_NONE {
                    format_nul!("({0}){2:>1$}", _s((*mti).keystr), pad as usize, "")
                } else {
                    xstrdup_(c"").as_ptr()
                };

                let symbol = if mtd.line_list[i].flat != 0 {
                    c!("")
                } else if (*mti).children.is_empty() {
                    c!("  ")
                } else if (*mti).expanded {
                    c!("- ")
                } else {
                    c!("+ ")
                };

                let start: *mut u8;
                if mtd.line_list[i].depth == 0 {
                    start = xstrdup(symbol).as_ptr();
                } else {
                    let size = (4 * mtd.line_list[i].depth as usize) + 32;

                    start = xcalloc(1, size).as_ptr().cast();
                    for _ in 1..mtd.line_list[i].depth {
                        if !(*mti).parent.is_null()
                            && mtd.line_list[(*(*mti).parent).line as usize].last != 0
                        {
                            strlcat(start, c!("    "), size);
                        } else {
                            strlcat(start, c!("\x01x\x01   "), size);
                        }
                    }
                    if mtd.line_list[i].last != 0 {
                        strlcat(start, c!("\x01mq\x01> "), size);
                    } else {
                        strlcat(start, c!("\x01tq\x01> "), size);
                    }
                    strlcat(start, symbol, size);
                }

                let tag = if (*mti).tagged != 0 { c!("*") } else { c!("") };
                let text = format_nul!(
                    "{1:<0$}{2}{3}{4}{5}",
                    keylen as usize,
                    _s(key),
                    _s(start),
                    _s((*mti).name),
                    _s(tag),
                    if !(*mti).text.is_null() { ": " } else { "" },
                );
                let mut width = utf8_cstrwidth(text);
                if width > w {
                    width = w;
                }
                free_(start);

                if (*mti).tagged != 0 {
                    gc.attr ^= GridAttr::GRID_ATTR_BRIGHT;
                    gc0.attr ^= GridAttr::GRID_ATTR_BRIGHT;
                }

                if i as u32 != mtd.current {
                    screen_write_clearendofline(&raw mut ctx, 8);
                    screen_write_nputs!(&raw mut ctx, w as isize, &raw mut gc0, "{}", _s(text),);
                    // The text may hold bytes that are not UTF-8, drawn as
                    // 3.8 draws them.
                    if !(*mti).text.is_null() {
                        format_draw(
                            &raw mut ctx,
                            &raw mut gc0,
                            w - width,
                            CStr::from_ptr((*mti).text.cast()).to_bytes(),
                            null_mut(),
                            0,
                        );
                    }
                } else {
                    screen_write_clearendofline(&raw mut ctx, gc.bg as u32);
                    screen_write_nputs!(&raw mut ctx, w as isize, &raw mut gc, "{}", _s(text));
                    if !(*mti).text.is_null() {
                        format_draw(
                            &raw mut ctx,
                            &raw mut gc,
                            w - width,
                            CStr::from_ptr((*mti).text.cast()).to_bytes(),
                            null_mut(),
                            0,
                        );
                    }
                }
                free_(text);
                free_(key);

                if (*mti).tagged != 0 {
                    gc.attr ^= GridAttr::GRID_ATTR_BRIGHT;
                    gc0.attr ^= GridAttr::GRID_ATTR_BRIGHT;
                }
            }

            let sy = screen_size_y(s);
            if !mtd.preview || sy <= 4 || h <= 4 || sy - h <= 4 || w <= 4 {
                break 'done;
            }

            let line = &mtd.line_list[mtd.current as usize];
            let mut mti = line.item;
            if (*mti).draw_as_parent != 0 {
                mti = (*mti).parent;
            }

            screen_write_cursormove(&raw mut ctx, 0, h as i32, 0);
            screen_write_box(
                &raw mut ctx,
                w,
                sy - h,
                box_lines::BOX_LINES_DEFAULT,
                null(),
                None,
            );

            let text = if !mtd.sort_crit.order_seq.is_empty() {
                format_nul!(
                    " {} (sort: {}{})",
                    _s((*mti).name),
                    mtd.sort_crit.order.map_or("", SortOrder::name),
                    if mtd.sort_crit.reversed {
                        ", reversed"
                    } else {
                        ""
                    },
                )
            } else {
                format_nul!(" {}", _s((*mti).name))
            };
            if w - 2 >= strlen(text) as u32 {
                screen_write_cursormove(&raw mut ctx, 1, h as i32, 0);
                screen_write_puts!(&raw mut ctx, &raw mut gc0, "{}", _s(text));

                let n = if mtd.no_matches != 0 {
                    "no matches".len()
                } else {
                    "active".len()
                };

                if !mtd.filter.is_null() && w as usize - 2 >= strlen(text) + 10 + n + 2 {
                    screen_write_puts!(&raw mut ctx, &raw mut gc0, " (filter: ");
                    if mtd.no_matches != 0 {
                        screen_write_puts!(&raw mut ctx, &raw mut gc, "no matches");
                    } else {
                        screen_write_puts!(&raw mut ctx, &raw mut gc0, "active");
                    }
                    screen_write_puts!(&raw mut ctx, &raw mut gc0, ") ");
                } else {
                    screen_write_puts!(&raw mut ctx, &raw mut gc0, " ");
                }
            }
            free_(text);

            let box_x = w - 4;
            let box_y = sy - h - 2;

            if box_x != 0 && box_y != 0 {
                screen_write_cursormove(&raw mut ctx, 2, h as i32 + 1, 0);
                mtd.drawcb.unwrap()(
                    mtd.modedata,
                    NonNull::new((*mti).itemdata),
                    &raw mut ctx,
                    box_x,
                    box_y,
                );
            }
        }
        // done:
        if mtd.prompt.is_some() {
            mode_tree_draw_prompt(mtd, &raw mut ctx);
        } else {
            (*s).mode &= !mode_flag::MODE_CURSOR;
            screen_write_cursormove(&raw mut ctx, 0, mtd.current as i32 - mtd.offset as i32, 0);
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
unsafe fn mode_tree_draw_prompt(mtd: &mut mode_tree_data, ctx: *mut screen_write_ctx) {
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
pub unsafe fn mode_tree_clear_prompt(mtd: *mut mode_tree_data) {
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
pub unsafe fn mode_tree_set_prompt<T>(
    mtd: *mut mode_tree_data,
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
unsafe fn mode_tree_prompt_fire(mtd: *mut mode_tree_data, fire: Fire, result: KeyResult) -> KeyResult {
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
unsafe fn mode_tree_prompt_key(
    mtd: *mut mode_tree_data,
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

pub unsafe fn mode_tree_search_backward(mtd: *mut mode_tree_data) -> *mut mode_tree_item {
    unsafe {
        if (*mtd).search.is_null() {
            return null_mut();
        }

        let last = (&(*mtd).line_list)[(*mtd).current as usize].item;
        let mut mti = last;

        loop {
            let mut prev = mode_tree_prev_sibling(mtd, mti);
            if !prev.is_null() {
                // Point to the last child in the previous subtree.
                while !(*prev).children.is_empty() {
                    prev = *(*prev).children.last().unwrap();
                }
                mti = prev;
            } else {
                // If prev is NULL, jump to the parent.
                mti = (*mti).parent;
            }

            if mti.is_null() {
                // Wrap: point to the last child in the last root subtree.
                prev = (*mtd).children.last().copied().unwrap_or(null_mut());
                while !prev.is_null() && !(*prev).children.is_empty() {
                    prev = *(*prev).children.last().unwrap();
                }
                mti = prev;
            }
            if mti == last {
                break;
            }

            let Some(searchcb) = (*mtd).searchcb else {
                if cstr_to_str((*mti).name).contains(cstr_to_str((*mtd).search)) {
                    return mti;
                }
                continue;
            };
            if searchcb(
                (*mtd).modedata,
                NonNull::new((*mti).itemdata).unwrap(),
                (*mtd).search,
            ) {
                return mti;
            }
        }
        null_mut()
    }
}

pub unsafe fn mode_tree_search_forward(mtd: *mut mode_tree_data) -> *mut mode_tree_item {
    unsafe {
        if (*mtd).search.is_null() {
            return null_mut();
        }

        let last = (&(*mtd).line_list)[(*mtd).current as usize].item;
        let mut mti = last;
        loop {
            if !(*mti).children.is_empty() {
                // Descend into first child.
                mti = (&(*mti).children)[0];
            } else if let Some(next) = NonNull::new(mode_tree_next_sibling(mtd, mti)) {
                // Move to next sibling.
                mti = next.as_ptr();
            } else {
                // Walk up the tree looking for a parent with a next sibling.
                loop {
                    mti = (*mti).parent;
                    if mti.is_null() {
                        break;
                    }

                    if let Some(next) = NonNull::new(mode_tree_next_sibling(mtd, mti)) {
                        mti = next.as_ptr();
                        break;
                    }
                }
            }
            if mti.is_null() {
                // Wrap: go to first root item.
                mti = (*mtd).children.first().copied().unwrap_or(null_mut());
            }
            if mti == last {
                break;
            }

            let Some(searchcb) = (*mtd).searchcb else {
                if cstr_to_str((*mti).name).contains(cstr_to_str((*mtd).search)) {
                    return mti;
                }
                continue;
            };
            if searchcb(
                (*mtd).modedata,
                NonNull::new((*mti).itemdata).unwrap(),
                (*mtd).search,
            ) {
                return mti;
            }
        }
        null_mut()
    }
}

pub unsafe fn mode_tree_search_set(mtd: *mut mode_tree_data) {
    unsafe {
        let mti = match (*mtd).search_dir {
            mode_tree_search_dir::MODE_TREE_SEARCH_FORWARD => mode_tree_search_forward(mtd),
            mode_tree_search_dir::MODE_TREE_SEARCH_BACKWARD => mode_tree_search_backward(mtd),
        };
        if mti.is_null() {
            return;
        }
        let tag = (*mti).tag;

        let mut loop_ = (*mti).parent;
        while !loop_.is_null() {
            (*loop_).expanded = true;
            loop_ = (*loop_).parent;
        }

        mode_tree_build(mtd);
        mode_tree_set_current(mtd, tag);
        mode_tree_draw(&mut *mtd);
        (*pane_ptr_from_id((*mtd).wp)).flags |= window_pane_flags::PANE_REDRAW;
    }
}

pub unsafe fn mode_tree_search_callback(
    _c: *mut client,
    mtd: NonNull<mode_tree_data>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let mtd: *mut mode_tree_data = mtd.as_ptr();

        if (*mtd).dead != 0 {
            return 0;
        }

        free_((*mtd).search);
        if s.is_null() || *s == b'\0' {
            (*mtd).search = null_mut();
            return 0;
        }
        (*mtd).search = xstrdup(s).as_ptr();
        mode_tree_search_set(mtd);

        0
    }
}

pub unsafe fn mode_tree_search_free(data: NonNull<mode_tree_data>) {
    unsafe {
        mode_tree_remove_ref(data.cast().as_ptr());
    }
}

pub unsafe fn mode_tree_filter_callback(
    _c: *mut client,
    data: NonNull<mode_tree_data>,
    s: *const u8,
    _kind: crate::prompt::KeyResult,
) -> i32 {
    unsafe {
        let mtd: *mut mode_tree_data = data.as_ptr();

        if (*mtd).dead != 0 {
            return 0;
        }

        if !(*mtd).filter.is_null() {
            free_((*mtd).filter);
        }
        if s.is_null() || *s == b'\0' {
            (*mtd).filter = null_mut();
        } else {
            (*mtd).filter = xstrdup(s).as_ptr();
        }

        mode_tree_build(mtd);
        mode_tree_draw(&mut *mtd);
        (*pane_ptr_from_id((*mtd).wp)).flags |= window_pane_flags::PANE_REDRAW;

        0
    }
}

pub unsafe fn mode_tree_filter_free(data: NonNull<mode_tree_data>) {
    unsafe {
        mode_tree_remove_ref(data.cast().as_ptr());
    }
}

/// Acts on what came of a tree mode's menu (`mode_tree_menu_callback`):
/// a choice runs the mode's menu callback with the item's key on the
/// line the menu was opened on, unless the mode has died or the line is
/// gone. Gives back the menu's reference on the tree either way.
///
/// # Safety
/// `menu` must hold its reference on a tree that is still allocated.
pub unsafe fn mode_tree_menu_done(menu: TreeMenu, outcome: MenuOutcome) {
    unsafe {
        let mtd = menu.data;
        if let MenuOutcome::Chosen { key, .. } = outcome
            && key != KEYC_NONE
            && (*mtd).dead == 0
            && menu.line < (*mtd).line_list.len() as u32
        {
            (*mtd).current = menu.line;
            // A client that is gone is no client, where 3.8 passes its
            // freed pointer.
            let c = menu.c.and_then(|id| client_from_id(id)).unwrap_or(null_mut());
            (*mtd).menucb.unwrap()(NonNull::new((*mtd).modedata).unwrap(), c, key);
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
pub unsafe fn mode_tree_display_menu(
    mtd: *mut mode_tree_data,
    c: *mut client,
    mut x: u32,
    y: u32,
    outside: i32,
) {
    unsafe {
        let line = if (*mtd).offset + y > (*mtd).line_list.len() as u32 - 1 {
            (*mtd).current
        } else {
            (*mtd).offset + y
        };
        let mti = (&(*mtd).line_list)[line as usize].item;

        let (items, title) = if outside == 0 {
            (
                (*mtd).menu,
                format!("#[align=centre]{}", _s((*mti).name)),
            )
        } else {
            (MODE_TREE_MENU_ITEMS.as_slice(), String::new())
        };
        let mut menu = menu_create(&title);
        menu_add_items(&mut menu, items, null_mut(), c, null_mut());

        let owner = TreeMenu {
            data: mtd,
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
            mode_tree_remove_ref(owner.data);
        }
    }
}

pub unsafe fn mode_tree_key(
    mtd: *mut mode_tree_data,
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
        if (*mtd).line_list.is_empty() {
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
            if x > (*mtd).width || y > (*mtd).height {
                // Read before the menu, which may drop the last
                // reference on the mode (upstream b88c08f8).
                let preview = (*mtd).preview;
                if *key == crate::key_codes::KEYC_MOUSEDOWN3_PANE {
                    mode_tree_display_menu(mtd, c, x, y, 1);
                }
                if !preview {
                    *key = KEYC_NONE;
                }
                return 0;
            }
            if (*mtd).offset + y < (*mtd).line_list.len() as u32 {
                if *key == crate::key_codes::KEYC_MOUSEDOWN1_PANE
                    || *key == crate::key_codes::KEYC_MOUSEDOWN3_PANE
                    || *key == crate::key_codes::KEYC_DOUBLECLICK1_PANE
                {
                    (*mtd).current = (*mtd).offset + y;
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

        let line = &((&(*mtd).line_list)[(*mtd).current as usize]);
        let mut current = line.item;

        if let Some(choice) = (*mtd)
            .line_list
            .iter()
            .position(|line| *key == (*line.item).key)
        {
            if (choice as u32) > (*mtd).line_list.len() as u32 - 1 {
                *key = KEYC_NONE;
                return 0;
            }
            (*mtd).current = choice as u32;
            *key = b'\r' as u64;
            return 0;
        }

        mod code {
            use super::*;

            pub const Q: u64 = 'q' as u64;
            pub const ESC: u64 = '\x1b' as u64;
            pub const G_CTRL: u64 = 'g' as u64 | KEYC_CTRL;

            pub const K: u64 = 'k' as u64;
            pub const P_CTRL: u64 = 'p' as u64 | KEYC_CTRL;

            pub const J: u64 = 'j' as u64;

            pub const F: u64 = 'f' as u64;
            pub const V: u64 = 'v' as u64;

            pub const N: u64 = 'n' as u64;
            pub const N_UPPER: u64 = 'N' as u64;
            pub const N_CTRL: u64 = 'n' as u64 | KEYC_CTRL;

            pub const B_CTRL: u64 = 'b' as u64 | KEYC_CTRL;

            pub const F_CTRL: u64 = 'f' as u64 | KEYC_CTRL;

            pub const G: u64 = 'g' as u64;
            pub const G_UPPER: u64 = 'G' as u64;

            pub const T: u64 = 't' as u64;
            pub const T_CTRL: u64 = 't' as u64 | KEYC_CTRL;
            pub const T_UPPER: u64 = 'T' as u64;

            pub const O_UPPER: u64 = 'O' as u64;
            pub const R: u64 = 'r' as u64;

            pub const L: u64 = 'l' as u64;
            pub const H: u64 = 'h' as u64;
            pub const MINUS: u64 = '-' as u64;
            pub const PLUS: u64 = '+' as u64;

            pub const MINUS_META: u64 = '-' as u64 | KEYC_META;
            pub const PLUS_META: u64 = '+' as u64 | KEYC_META;

            pub const QUESTION_MARK: u64 = '?' as u64;
            pub const SLASH: u64 = '/' as u64;
            pub const S_CTRL: u64 = 's' as u64 | KEYC_CTRL;

            pub const KEYC_UP: u64 = keyc::KEYC_UP as u64;
            pub const KEYC_DOWN: u64 = keyc::KEYC_DOWN as u64;
            pub const KEYC_UP_SHIFT: u64 = keyc::KEYC_UP as u64 | KEYC_SHIFT;
            pub const KEYC_DOWN_SHIFT: u64 = keyc::KEYC_DOWN as u64 | KEYC_SHIFT;
            pub const K_UPPER: u64 = 'K' as u64;
            pub const J_UPPER: u64 = 'J' as u64;

            pub const KEYC_WHEELUP_PANE: u64 = crate::key_codes::KEYC_WHEELUP_PANE;
            pub const KEYC_WHEELDOWN_PANE: u64 = crate::key_codes::KEYC_WHEELDOWN_PANE;

            pub const KEYC_PPAGE: u64 = keyc::KEYC_PPAGE as u64;
            pub const KEYC_NPAGE: u64 = keyc::KEYC_NPAGE as u64;

            pub const KEYC_HOME: u64 = keyc::KEYC_HOME as u64;
            pub const KEYC_END: u64 = keyc::KEYC_END as u64;
            pub const KEYC_LEFT: u64 = keyc::KEYC_LEFT as u64;
            pub const KEYC_RIGHT: u64 = keyc::KEYC_RIGHT as u64;
        }

        match *key {
            code::Q | code::ESC | code::G_CTRL => return 1,

            code::KEYC_UP | code::K | code::KEYC_WHEELUP_PANE | code::P_CTRL => {
                mode_tree_up(mtd, 1);
            }

            code::KEYC_DOWN | code::J | code::KEYC_WHEELDOWN_PANE | code::N_CTRL => {
                mode_tree_down(mtd, 1);
            }

            code::KEYC_UP_SHIFT | code::K_UPPER => mode_tree_swap(mtd, -1),
            code::KEYC_DOWN_SHIFT | code::J_UPPER => mode_tree_swap(mtd, 1),

            code::KEYC_PPAGE | code::B_CTRL => {
                for _ in 0..(*mtd).height {
                    if (*mtd).current == 0 {
                        break;
                    }
                    mode_tree_up(mtd, 1);
                }
            }
            code::KEYC_NPAGE | code::F_CTRL => {
                for _ in 0..(*mtd).height {
                    if (*mtd).current == (*mtd).line_list.len() as u32 - 1 {
                        break;
                    }
                    mode_tree_down(mtd, 1);
                }
            }
            code::G | code::KEYC_HOME => {
                (*mtd).current = 0;
                (*mtd).offset = 0;
            }
            code::G_UPPER | code::KEYC_END => {
                (*mtd).current = (*mtd).line_list.len() as u32 - 1;
                if (*mtd).current > (*mtd).height - 1 {
                    (*mtd).offset = (*mtd).current - (*mtd).height + 1;
                } else {
                    (*mtd).offset = 0;
                }
            }
            code::T => {
                // Do not allow parents and children to both be tagged: untag
                // all parents and children of current.
                if (*current).no_tag == 0 {
                    if (*current).tagged == 0 {
                        let mut parent = (*current).parent;
                        while !parent.is_null() {
                            (*parent).tagged = 0;
                            parent = (*parent).parent;
                        }
                        mode_tree_clear_tagged(&(*current).children);
                        (*current).tagged = 1;
                    } else {
                        (*current).tagged = 0;
                    }
                    if !m.is_null() {
                        mode_tree_down(mtd, 0);
                    }
                }
            }
            code::T_UPPER => {
                for line in &mut (*mtd).line_list {
                    (*line.item).tagged = 0;
                }
            }
            code::T_CTRL => {
                for line in &mut (*mtd).line_list {
                    if ((*line.item).parent.is_null() && (*line.item).no_tag == 0)
                        || (!(*line.item).parent.is_null() && (*(*line.item).parent).no_tag != 0)
                    {
                        (*line.item).tagged = 1;
                    } else {
                        (*line.item).tagged = 0;
                    }
                }
            }
            code::O_UPPER => {
                (*mtd).sort_crit.next_order();
                mode_tree_build(mtd);
            }
            code::R => {
                (*mtd).sort_crit.reversed = !(*mtd).sort_crit.reversed;
                mode_tree_build(mtd);
            }
            code::KEYC_LEFT | code::H | code::MINUS => {
                if line.flat != 0 || !(*current).expanded {
                    current = (*current).parent;
                }
                if current.is_null() {
                    mode_tree_up(mtd, 0);
                } else {
                    (*current).expanded = false;
                    (*mtd).current = (*current).line;
                    mode_tree_build(mtd);
                }
            }
            code::KEYC_RIGHT | code::L | code::PLUS => {
                if line.flat != 0 || (*current).expanded {
                    mode_tree_down(mtd, 0);
                } else if line.flat == 0 {
                    (*current).expanded = true;
                    mode_tree_build(mtd);
                }
            }
            code::MINUS_META => {
                for &mti in &(*mtd).children {
                    (*mti).expanded = false;
                }
                mode_tree_build(mtd);
            }
            code::PLUS_META => {
                for &mti in &(*mtd).children {
                    (*mti).expanded = true;
                }
                mode_tree_build(mtd);
            }
            code::QUESTION_MARK | code::SLASH | code::S_CTRL => {
                (*mtd).search_dir = mode_tree_search_dir::MODE_TREE_SEARCH_FORWARD;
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
            code::N => {
                (*mtd).search_dir = mode_tree_search_dir::MODE_TREE_SEARCH_FORWARD;
                mode_tree_search_set(mtd);
            }
            code::N_UPPER => {
                (*mtd).search_dir = mode_tree_search_dir::MODE_TREE_SEARCH_BACKWARD;
                mode_tree_search_set(mtd);
            }
            code::F => {
                (*mtd).references += 1;
                mode_tree_set_prompt(
                    mtd,
                    c,
                    c!("(filter) "),
                    (*mtd).filter,
                    PromptType::Search,
                    prompt_flags::PROMPT_NOFORMAT,
                    mode_tree_filter_callback,
                    mode_tree_filter_free,
                    mtd,
                );
            }
            code::V => {
                (*mtd).preview = !(*mtd).preview;
                mode_tree_build(mtd);
                if (*mtd).preview {
                    mode_tree_check_selected(mtd);
                }
            }
            _ => (),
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

#[cfg(test)]
mod swap_tests {
    use super::swap_partner;

    /// Two sessions (depth 0), the first with three windows (depth 1),
    /// its second window with two panes (depth 2).
    const TREE: [u32; 8] = [0, 1, 1, 2, 2, 1, 0, 1];

    #[test]
    fn swaps_with_the_next_sibling() {
        assert_eq!(swap_partner(&TREE, 1, 1), Some(2));
        assert_eq!(swap_partner(&TREE, 2, -1), Some(1));
        assert_eq!(swap_partner(&TREE, 3, 1), Some(4));
        assert_eq!(swap_partner(&TREE, 0, 1), Some(6));
        assert_eq!(swap_partner(&TREE, 6, -1), Some(0));
    }

    #[test]
    fn steps_over_children() {
        assert_eq!(swap_partner(&TREE, 2, 1), Some(5));
        assert_eq!(swap_partner(&TREE, 5, -1), Some(2));
    }

    #[test]
    fn stops_at_a_parent_or_the_end() {
        assert_eq!(swap_partner(&TREE, 1, -1), None);
        assert_eq!(swap_partner(&TREE, 5, 1), None);
        assert_eq!(swap_partner(&TREE, 4, 1), None);
        assert_eq!(swap_partner(&TREE, 7, 1), None);
        assert_eq!(swap_partner(&TREE, 0, -1), None);
        assert_eq!(swap_partner(&TREE, 9, 1), None);
        assert_eq!(swap_partner(&[], 0, 1), None);
    }
}
