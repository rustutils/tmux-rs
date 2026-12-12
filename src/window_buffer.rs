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
use crate::sort::{SortCriteria, SortOrder};
use crate::sort_get::sort_buffers;
use crate::*;

const WINDOW_BUFFER_DEFAULT_COMMAND: &str = "paste-buffer -p -b '%%'";
const WINDOW_BUFFER_DEFAULT_FORMAT: &str = "#{t/p:buffer_created}: #{buffer_sample}";

const WINDOW_BUFFER_DEFAULT_KEY_FORMAT: &str = concat!(
    "#{?#{e|<:#{line},10},", //
    "#{line}",
    ",",
    "#{?#{e|<:#{line},36},",
    "M-#{a:#{e|+:97,#{e|-:#{line},10}}}",
    ",",
    "",
    "}",
    "}"
);

static WINDOW_BUFFER_MENU_ITEMS: [menu_item; 11] = [
    menu_item::new("Paste", 'p' as u64, null_mut()),
    menu_item::new("Paste Tagged", 'P' as u64, null_mut()),
    menu_item::new("", KEYC_NONE, null_mut()),
    menu_item::new("Tag", 't' as u64, null_mut()),
    menu_item::new("Tag All", '\x14' as u64, null_mut()),
    menu_item::new("Tag None", 'T' as u64, null_mut()),
    menu_item::new("", KEYC_NONE, null_mut()),
    menu_item::new("Delete", 'd' as u64, null_mut()),
    menu_item::new("Delete Tagged", 'D' as u64, null_mut()),
    menu_item::new("", KEYC_NONE, null_mut()),
    menu_item::new("Cancel", 'q' as u64, null_mut()),
];

pub static WINDOW_BUFFER_MODE: window_mode = window_mode {
    name: "buffer-mode",
    flags: window_mode_flags::empty(),
    default_format: Some(WINDOW_BUFFER_DEFAULT_FORMAT),

    init: window_buffer_init,
    free: window_buffer_free,
    resize: window_buffer_resize,
    update: Some(window_buffer_update),
    style_changed: None,
    key: Some(window_buffer_key),
    key_table: None,
    command: None,
    formats: None,
};

/// The orders the O key cycles through, as 3.8's
/// `window_buffer_order_seq`.
static WINDOW_BUFFER_ORDER_SEQ: [SortOrder; 3] =
    [SortOrder::Creation, SortOrder::Name, SortOrder::Size];

/// A line of the buffer mode: a paste buffer by its name, and its order
/// number, which tells a buffer from a later one of the same name.
#[derive(Clone, PartialEq, Eq)]
struct window_buffer_itemdata {
    name: String,
    order: u32,
}

/// The buffer mode.
type BufferMode = ChooseMode<window_buffer_modedata, window_buffer_itemdata>;

struct window_buffer_modedata {
    fs: cmd_find_state,

    command: CString,
    format: CString,
    key_format: CString,
}

pub struct window_buffer_editdata {
    pub wp_id: u32,
    pub name: String,
    /// Order number of the buffer being edited, so the result is only
    /// stored if the buffer with that name is still the same one.
    pub order: u32,
}

/// The buffer mode's build callback: the paste buffers in the order of
/// `sort_crit` (`sort_buffers`), filtered by `filter`.
///
/// # Safety
/// `filter` must be null or NUL terminated.
unsafe fn window_buffer_build(
    mode: &BufferMode,
    tree: &mut ModeTree<window_buffer_itemdata>,
    sort_crit: &SortCriteria,
    _tag: &mut u64,
    filter: *const u8,
) {
    unsafe {
        let data = mode.data();
        let (mut s, mut wl, mut wp) = (None, None, None);
        let mut fs = data.fs;
        if cmd_find_valid_state(&raw mut fs) {
            s = NonNull::new(fs.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()));
            wl = fs.wl;
            wp = NonNull::new(fs.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut()));
        }

        for pb in sort_buffers(paste_list(), sort_crit) {
            let item = window_buffer_itemdata {
                name: pb.name().to_string(),
                order: pb.order(),
            };
            let ft = format_create(null_mut(), null_mut(), FORMAT_NONE, format_flags::empty());
            format_defaults(ft, null_mut(), s, wl, wp);
            format_defaults_paste_buffer(ft, pb);

            if !filter.is_null() {
                let cp = format_expand(ft, filter);
                if !format_true(cp) {
                    free_(cp);
                    format_free(ft);
                    continue;
                }
                free_(cp);
            }

            let text = format_expand(ft, data.format.as_ptr().cast());
            let tag = u64::from(item.order);
            let name = item.name.clone();
            mode_tree_add(tree, None, item, tag, &name, text, None);
            free_(text);

            format_free(ft);
        }
    }
}

unsafe fn window_buffer_draw(
    _mode: &BufferMode,
    item: &window_buffer_itemdata,
    ctx: *mut screen_write_ctx,
    sx: u32,
    sy: u32,
) {
    unsafe {
        let cx = (*(*ctx).s).cx;
        let cy = (*(*ctx).s).cy;

        let Some(pb) = paste_get_name(&item.name) else {
            return;
        };

        // One line of the buffer per screen line, escaped.
        let mut rest: &[u8] = pb.data();
        for i in 0..sy {
            let end = memchr::memchr(b'\n', rest).unwrap_or(rest.len());
            let vis = utf8_stravis_(
                &rest[..end],
                vis_flags::VIS_OCTAL | vis_flags::VIS_CSTYLE | vis_flags::VIS_TAB,
            );
            if !vis.is_empty() {
                screen_write_cursormove(ctx, cx as i32, (cy + i) as i32, 0);
                let cs = CString::new(vis).unwrap_or_default();
                screen_write_nputs!(
                    ctx,
                    sx as isize,
                    &raw const GRID_DEFAULT_CELL,
                    "{}",
                    _s(cs.as_ptr().cast::<u8>()),
                );
            }

            if end == rest.len() {
                break;
            }
            rest = &rest[end + 1..];
        }
    }
}

/// Whether the search is in a buffer's name or contents.
fn window_buffer_search(
    _mode: &BufferMode,
    item: &window_buffer_itemdata,
    ss: &CStr,
    icase: bool,
) -> bool {
    let name = &item.name;
    let Some(pb) = paste_get_name(name) else {
        return false;
    };
    let s = ss.to_bytes();
    search_contains(name.as_bytes(), s, icase) || search_contains(pb.data(), s, icase)
}

unsafe fn window_buffer_menu(mode: &BufferMode, c: *mut client, key: key_code) {
    unsafe {
        let wp: *mut window_pane = pane_ptr_from_id(mode.pane());

        if let Some(wme) = (*wp).modes.first().copied().and_then(NonNull::new)
            && mode.is((*wme.as_ptr()).data)
        {
            window_buffer_key(wme, c, null_mut(), None, key, null_mut());
        }
    }
}

unsafe fn window_buffer_get_key(
    mode: &BufferMode,
    item: &window_buffer_itemdata,
    line: u32,
) -> key_code {
    unsafe {
        let data = mode.data();
        let (mut s, mut wl, mut wp) = (None, None, None);
        let mut fs = data.fs;
        if cmd_find_valid_state(&raw mut fs) {
            s = NonNull::new(fs.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()));
            wl = fs.wl;
            wp = NonNull::new(fs.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut()));
        }
        let Some(pb) = paste_get_name(&item.name) else {
            return KEYC_NONE;
        };

        let ft = format_create(null_mut(), null_mut(), FORMAT_NONE, format_flags::empty());
        format_defaults(ft, null_mut(), None, None, None);
        format_defaults(ft, null_mut(), s, wl, wp);
        format_defaults_paste_buffer(ft, pb);
        format_add!(ft, "line", "{line}");

        let expanded = format_expand(ft, data.key_format.as_ptr().cast());
        let key = key_string_lookup_string(expanded);
        free_(expanded);
        format_free(ft);
        key
    }
}

pub unsafe fn window_buffer_init(
    wme: NonNull<window_mode_entry>,
    fs: *mut cmd_find_state,
    args: *mut args,
) -> *mut screen {
    unsafe {
        let wp = pane_ptr_from_id((*wme.as_ptr()).wp);
        let mut target = cmd_find_state::default();
        cmd_find_copy_state(&raw mut target, fs);
        let data = window_buffer_modedata {
            fs: target,
            format: mode_tree_arg(args, 'F', WINDOW_BUFFER_DEFAULT_FORMAT),
            key_format: mode_tree_arg(args, 'K', WINDOW_BUFFER_DEFAULT_KEY_FORMAT),
            command: mode_tree_template(args, WINDOW_BUFFER_DEFAULT_COMMAND),
        };

        let mode = mode_tree_start(
            wp,
            args,
            ModeTreeCallbacks {
                build: window_buffer_build,
                draw: window_buffer_draw,
                search: Some(window_buffer_search as SearchFn<_, _>),
                menu: Some(window_buffer_menu),
                height: None,
                key: Some(window_buffer_get_key),
                swap: None,
                help: Some(&crate::mode_tree::help::BUFFER),
            },
            data,
            WINDOW_BUFFER_MENU_ITEMS.as_slice(),
            &WINDOW_BUFFER_ORDER_SEQ,
        );
        let s = mode_tree_enter(wme, &mode);
        mode_tree_zoom(&mode, args);

        mode_tree_build(&mode);
        mode_tree_draw(&mode);

        s
    }
}

pub unsafe fn window_buffer_free(wme: NonNull<window_mode_entry>) {
    unsafe {
        if let Some(mode) = mode_tree_leave::<window_buffer_modedata, window_buffer_itemdata>(wme) {
            mode_tree_free(&mode);
        }
    }
}

pub unsafe fn window_buffer_resize(wme: NonNull<window_mode_entry>, sx: u32, sy: u32) {
    unsafe {
        if let Some(mode) = mode_tree_of::<window_buffer_modedata, window_buffer_itemdata>(wme) {
            mode_tree_resize(&mode, sx, sy);
        }
    }
}

pub unsafe fn window_buffer_update(wme: NonNull<window_mode_entry>) {
    unsafe {
        let Some(mode) = mode_tree_of::<window_buffer_modedata, window_buffer_itemdata>(wme) else {
            return;
        };

        mode_tree_build(&mode);
        mode_tree_draw(&mode);
        (*pane_ptr_from_id(mode.pane())).flags |= window_pane_flags::PANE_REDRAW;
    }
}

unsafe fn window_buffer_do_delete(
    mode: &BufferMode,
    item: &window_buffer_itemdata,
    _c: *mut client,
    _key: key_code,
) {
    if mode_tree_is_current(mode, item) && !mode_tree_down(mode, 0) {
        // If we were unable to select the item further down we are at
        // the end of the list. Move one element up instead, to make
        // sure that we preserve a valid selection or we risk having
        // the tree build logic reset it to the first item.
        mode_tree_up(mode, 0);
    }

    unsafe { paste_free(&item.name) };
}

unsafe fn window_buffer_do_paste(
    mode: &BufferMode,
    item: &window_buffer_itemdata,
    c: *mut client,
    _key: key_code,
) {
    unsafe {
        if paste_get_name(&item.name).is_some() {
            let command = mode.data().command.clone();
            mode_tree_run_command(c, null_mut(), command.as_ptr().cast(), Some(&item.name));
        }
    }
}

pub unsafe fn window_buffer_finish_edit(ed: *mut window_buffer_editdata) {
    unsafe {
        (*ed).name = String::new();
        free_(ed);
    }
}

/// Store the text from the editor in the buffer being edited. Takes
/// ownership of `buf`.
pub unsafe fn window_buffer_edit_close_cb(buf: *mut u8, len: usize, arg: *mut c_void) {
    unsafe {
        let ed = arg as *mut window_buffer_editdata;

        let new: Vec<u8> = if buf.is_null() {
            Vec::new()
        } else {
            let new = std::slice::from_raw_parts(buf, len).to_vec();
            free_(buf);
            new
        };
        if new.is_empty() {
            window_buffer_finish_edit(ed);
            return;
        }

        let Some(pb) = paste_get_name(&(*ed).name).filter(|pb| pb.order() == (*ed).order) else {
            window_buffer_finish_edit(ed);
            return;
        };

        // Drop the newline an editor adds unless the buffer had one.
        let mut new = new.as_slice();
        if pb.data().last().is_some_and(|&c| c != b'\n') && new.last() == Some(&b'\n') {
            new = &new[..new.len() - 1];
        }
        if !new.is_empty() {
            paste_replace(&(*ed).name, new);
        }

        let wp = window_pane_find_by_id((*ed).wp_id);
        if !wp.is_null() {
            if let Some(wme) = (*wp).modes.first().copied().and_then(NonNull::new)
                && (*wme.as_ptr()).mode == &raw const WINDOW_BUFFER_MODE
                && let Some(mode) = mode_tree_of::<window_buffer_modedata, window_buffer_itemdata>(wme)
            {
                mode_tree_build(&mode);
                mode_tree_draw(&mode);
            }
            (*wp).flags |= window_pane_flags::PANE_REDRAW;
        }
        window_buffer_finish_edit(ed);
    }
}

unsafe fn window_buffer_start_edit(
    mode: &BufferMode,
    item: &window_buffer_itemdata,
    c: *mut client,
) {
    unsafe {
        let Some(pb) = paste_get_name(&item.name) else {
            return;
        };

        let ed = Box::leak(Box::new(window_buffer_editdata {
            wp_id: (*pane_ptr_from_id(mode.pane())).id,
            name: pb.name().to_string(),
            order: pb.order(),
        })) as *mut window_buffer_editdata;

        if popup_editor(c, pb.data(), Some(window_buffer_edit_close_cb), ed.cast()) != 0 {
            window_buffer_finish_edit(ed);
        }
    }
}

pub unsafe fn window_buffer_key(
    wme: NonNull<window_mode_entry>,
    c: *mut client,
    _s: *mut session,
    _wl: Option<WinlinkId>,
    mut key: key_code,
    m: *mut mouse_event,
) {
    unsafe {
        let wp = pane_ptr_from_id((*wme.as_ptr()).wp);
        let Some(mode) = mode_tree_of::<window_buffer_modedata, window_buffer_itemdata>(wme) else {
            return;
        };
        let mut finished;

        'out: {
            if paste_is_empty() {
                finished = true;
                break 'out;
            }

            finished = mode_tree_key(&mode, c, &mut key, m, None, None) != 0;
            // Keys that do not fit in a byte (with modifiers or special keys) must
            // not match by their low byte, C compares the whole key code.
            match u8::try_from(key).unwrap_or(0) {
                b'e' => {
                    let item = mode_tree_get_current(&mode);
                    window_buffer_start_edit(&mode, &item, c);
                }
                b'd' => {
                    let item = mode_tree_get_current(&mode);
                    window_buffer_do_delete(&mode, &item, c, key);
                    mode_tree_build(&mode);
                }
                b'D' => {
                    mode_tree_each_tagged(&mode, window_buffer_do_delete, c, key, 0);
                    mode_tree_build(&mode);
                }
                b'P' => {
                    mode_tree_each_tagged(&mode, window_buffer_do_paste, c, key, 0);
                    finished = true;
                }
                b'p' | b'\r' => {
                    let item = mode_tree_get_current(&mode);
                    window_buffer_do_paste(&mode, &item, c, key);
                    finished = true;
                }
                _ => (),
            }
        }
        // out:
        if finished || paste_is_empty() {
            window_pane_reset_mode(wp);
        } else {
            mode_tree_draw(&mode);
            (*wp).flags |= window_pane_flags::PANE_REDRAW;
        }
    }
}
