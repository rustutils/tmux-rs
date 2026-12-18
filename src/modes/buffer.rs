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
use std::ffi::CStr;
use std::ptr::{NonNull, null_mut};

use tmux_grid::GRID_DEFAULT_CELL;

use crate::arguments::Args;
use crate::cmd::find::{CmdFindState, cmd_find_copy_state, cmd_find_valid_state};
use crate::compat::VisFlags;
use crate::format::{
    FORMAT_NONE, FormatFlags, format_add, format_create, format_defaults,
    format_defaults_paste_buffer, format_expand, format_true,
};
use crate::keys::codes::{KEYC_NONE, KeyCode};
use crate::keys::mouse::MouseEvent;
use crate::keys::string::key_string_lookup_name;
use crate::links::WinlinkId;
use crate::modes::mode_tree::help::BUFFER;
use crate::modes::mode_tree::{
    ChooseMode, ModeMenuItem, ModeTree, ModeTreeCallbacks, SearchFn, mode_tree_add, mode_tree_arg,
    mode_tree_build, mode_tree_down, mode_tree_draw, mode_tree_each_tagged, mode_tree_enter,
    mode_tree_free, mode_tree_get_current, mode_tree_is_current, mode_tree_key, mode_tree_leave,
    mode_tree_of, mode_tree_resize, mode_tree_run_command, mode_tree_start, mode_tree_template,
    mode_tree_up, mode_tree_zoom, search_contains,
};
use crate::paste::{paste_free, paste_get_name, paste_is_empty, paste_list, paste_replace};
use crate::screen::Screen;
use crate::screen::write::PenWriter;
use crate::server::client::Client;
use crate::session::{Session, session_from_id};
use crate::sort::get::sort_buffers;
use crate::sort::{SortCriteria, SortOrder};
use crate::spawn;
use crate::utf8::utf8_stravis;
use crate::window::mode::{LegacyMode, ModeInit};
use crate::window::{
    WindowMode, WindowModeEntry, WindowModeFlags, WindowPane, WindowPaneFlags, pane_from_id,
    pane_ptr_from_id, window_pane_find_by_id, window_pane_reset_mode,
};

mod state;
use self::state::{Buffers, Edit, KeyAction, Line};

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

static WINDOW_BUFFER_MENU_ITEMS: [ModeMenuItem; 11] = [
    ModeMenuItem::new("Paste", 'p' as u64),
    ModeMenuItem::new("Paste Tagged", 'P' as u64),
    ModeMenuItem::new("", KEYC_NONE),
    ModeMenuItem::new("Tag", 't' as u64),
    ModeMenuItem::new("Tag All", '\x14' as u64),
    ModeMenuItem::new("Tag None", 'T' as u64),
    ModeMenuItem::new("", KEYC_NONE),
    ModeMenuItem::new("Delete", 'd' as u64),
    ModeMenuItem::new("Delete Tagged", 'D' as u64),
    ModeMenuItem::new("", KEYC_NONE),
    ModeMenuItem::new("Cancel", 'q' as u64),
];

pub static WINDOW_BUFFER_MODE: WindowMode = WindowMode {
    name: "buffer-mode",
    flags: WindowModeFlags::empty(),
    default_format: Some(WINDOW_BUFFER_DEFAULT_FORMAT),
    commands: false,
    init: ModeInit::Legacy(&LegacyMode {
        init: window_buffer_init,
        free: window_buffer_free,
        resize: window_buffer_resize,
        update: Some(window_buffer_update),
        style_changed: None,
        key: Some(window_buffer_key),
        key_table: None,
        command: None,
        formats: None,
    }),
};

/// The orders the O key cycles through, as 3.8's
/// `window_buffer_order_seq`.
static WINDOW_BUFFER_ORDER_SEQ: [SortOrder; 3] =
    [SortOrder::Creation, SortOrder::Name, SortOrder::Size];

/// The buffer mode.
type BufferMode = ChooseMode<Buffers, Line>;

/// The buffer mode's build callback: the paste buffers in the order of
/// `sort_crit` (`sort_buffers`), filtered by `filter`.
///
/// # Safety
/// `filter` must be null or NUL terminated.
unsafe fn window_buffer_build(
    mode: &BufferMode,
    tree: &mut ModeTree<Line>,
    sort_crit: &SortCriteria,
    _tag: &mut u64,
    filter: Option<&[u8]>,
) {
    unsafe {
        let data = mode.data();
        let (mut s, mut wl, mut wp) = (None, None, None);
        let fs = data.target;
        if cmd_find_valid_state(&fs) {
            s = NonNull::new(fs.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()));
            wl = fs.wl;
            wp = NonNull::new(fs.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut()));
        }

        for pb in sort_buffers(paste_list(), sort_crit) {
            let item = Line {
                name: pb.name().to_string(),
                order: pb.order(),
            };
            let mut ft = format_create(null_mut(), null_mut(), FORMAT_NONE, FormatFlags::empty());
            format_defaults(&mut ft, null_mut(), s, wl, wp);
            format_defaults_paste_buffer(&mut ft, pb);

            if let Some(filter) = filter {
                let cp = format_expand(&ft, filter);
                if !format_true(cp.to_bytes()) {
                    continue;
                }
            }

            let text = format_expand(&ft, data.format.to_bytes());
            let tag = u64::from(item.order);
            let name = item.name.clone();
            mode_tree_add(tree, None, item, tag, &name, text.as_ptr().cast(), None);
        }
    }
}

fn window_buffer_draw(_mode: &BufferMode, item: &Line, w: &mut PenWriter<'_>, sx: u32, sy: u32) {
    let (cx, cy) = (w.screen().cx, w.screen().cy);

    let Some(pb) = paste_get_name(&item.name) else {
        return;
    };

    // One line of the buffer per screen line, escaped.
    let mut rest: &[u8] = pb.data();
    for i in 0..sy {
        let end = memchr::memchr(b'\n', rest).unwrap_or(rest.len());
        let vis = utf8_stravis(
            &rest[..end],
            VisFlags::VIS_OCTAL | VisFlags::VIS_CSTYLE | VisFlags::VIS_TAB,
        );
        if !vis.is_empty() {
            w.cursor_to(cx, cy + i);
            w.nputs(sx as isize, &GRID_DEFAULT_CELL, &vis);
        }

        if end == rest.len() {
            break;
        }
        rest = &rest[end + 1..];
    }
}

/// Whether the search is in a buffer's name or contents.
fn window_buffer_search(
    _mode: &BufferMode,
    item: &Line,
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

unsafe fn window_buffer_menu(mode: &BufferMode, c: *mut Client, key: KeyCode) {
    unsafe {
        let wp: *mut WindowPane = pane_ptr_from_id(mode.pane());

        if let Some(wme) = NonNull::new((*wp).mode_ptr())
            && mode.is((*wme.as_ptr()).data)
        {
            window_buffer_key(wme, c, null_mut(), None, key, None);
        }
    }
}

unsafe fn window_buffer_get_key(
    mode: &BufferMode,
    item: &Line,
    line: u32,
) -> KeyCode {
    unsafe {
        let data = mode.data();
        let (mut s, mut wl, mut wp) = (None, None, None);
        let fs = data.target;
        if cmd_find_valid_state(&fs) {
            s = NonNull::new(fs.s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()));
            wl = fs.wl;
            wp = NonNull::new(fs.wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut()));
        }
        let Some(pb) = paste_get_name(&item.name) else {
            return KEYC_NONE;
        };

        let mut ft = format_create(null_mut(), null_mut(), FORMAT_NONE, FormatFlags::empty());
        format_defaults(&mut ft, null_mut(), None, None, None);
        format_defaults(&mut ft, null_mut(), s, wl, wp);
        format_defaults_paste_buffer(&mut ft, pb);
        format_add!(&mut ft, "line", "{line}");

        let expanded = format_expand(&ft, data.key_format.to_bytes());
        key_string_lookup_name(expanded.to_bytes())
    }
}

pub unsafe fn window_buffer_init(
    wme: NonNull<WindowModeEntry>,
    fs: *mut CmdFindState,
    args: Option<&Args>,
) -> *mut Screen {
    unsafe {
        let wp = pane_ptr_from_id((*wme.as_ptr()).wp);
        let mut target = CmdFindState::default();
        cmd_find_copy_state(&mut target, &*fs);
        let data = Buffers {
            target,
            format: mode_tree_arg(args, 'F', WINDOW_BUFFER_DEFAULT_FORMAT),
            key_format: mode_tree_arg(args, 'K', WINDOW_BUFFER_DEFAULT_KEY_FORMAT),
            command: mode_tree_template(args, WINDOW_BUFFER_DEFAULT_COMMAND),
            editor: None,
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
                help: Some(&BUFFER),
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

pub unsafe fn window_buffer_free(wme: NonNull<WindowModeEntry>) {
    unsafe {
        if let Some(mode) = mode_tree_leave::<Buffers, Line>(wme) {
            // An editor still running no longer tells the mode.
            if let Some(editor) = mode.data_mut().editor.take() {
                spawn::spawn_cancel_editor(window_pane_find_by_id(editor.pane.0).as_mut());
            }
            mode_tree_free(&mode);
        }
    }
}

pub unsafe fn window_buffer_resize(wme: NonNull<WindowModeEntry>, sx: u32, sy: u32) {
    unsafe {
        if let Some(mode) = mode_tree_of::<Buffers, Line>(wme) {
            mode_tree_resize(&mode, sx, sy);
        }
    }
}

pub unsafe fn window_buffer_update(wme: NonNull<WindowModeEntry>) {
    unsafe {
        let Some(mode) = mode_tree_of::<Buffers, Line>(wme) else {
            return;
        };

        mode_tree_build(&mode);
        mode_tree_draw(&mode);
        window_buffer_draw_waiting(&mode);
        (*pane_ptr_from_id(mode.pane())).flags |= WindowPaneFlags::PANE_REDRAW;
    }
}

/// The editor's waiting box over the mode (`window_buffer_draw_waiting`).
unsafe fn window_buffer_draw_waiting(mode: &BufferMode) {
    unsafe { spawn::spawn_draw_editor_waiting(&mut *mode.screen(), mode.data().editor) }
}

unsafe fn window_buffer_do_delete(
    mode: &BufferMode,
    item: &Line,
    _c: *mut Client,
    _key: KeyCode,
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
    item: &Line,
    c: *mut Client,
    _key: KeyCode,
) {
    unsafe {
        if paste_get_name(&item.name).is_some() {
            let command = mode.data().command.clone();
            mode_tree_run_command(c, null_mut(), command.to_bytes(), Some(&item.name));
        }
    }
}

/// The editor of `ed` is done: the mode no longer waits for it. Stores
/// the text it left (`new`, None when there is none) in the buffer of
/// `ed`, if it is still the same one, and draws the mode again.
///
/// # Safety
/// The panes in the registry must be valid.
unsafe fn window_buffer_edited(ed: Edit, new: Option<Vec<u8>>) {
    unsafe {
        // The buffer mode in the pane, if it is in it. A mode that was
        // left cancelled its editor, so this is the mode's own.
        let wp = window_pane_find_by_id(ed.pane.0);
        let mode = wp
            .as_mut()
            .and_then(|wp| NonNull::new(wp.mode_ptr()))
            .filter(|wme| (*wme.as_ptr()).mode == &raw const WINDOW_BUFFER_MODE)
            .and_then(|wme| mode_tree_of::<Buffers, Line>(wme));
        if let Some(mode) = &mode {
            mode.data_mut().editor = None;
        }
        let Some(new) = new else {
            return;
        };
        let Some(pb) = paste_get_name(&ed.name).filter(|pb| pb.order() == ed.order) else {
            return;
        };
        if let Some(new) = state::edited(pb.data(), &new) {
            paste_replace(&ed.name, new);
        }
        if !wp.is_null() {
            if let Some(mode) = &mode {
                mode_tree_build(mode);
                mode_tree_draw(mode);
                window_buffer_draw_waiting(mode);
            }
            (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
        }
    }
}

unsafe fn window_buffer_start_edit(
    mode: &BufferMode,
    item: &Line,
    c: *mut Client,
) {
    unsafe {
        if mode.data().editor.is_some() {
            return;
        }
        let Some(pb) = paste_get_name(&item.name) else {
            return;
        };

        let Some(pane) = mode.pane() else {
            return;
        };
        let ed = Edit {
            pane,
            name: pb.name().to_string(),
            order: pb.order(),
        };
        // The editor's pane runs this when it is done.
        let edited = Box::new(move |new| window_buffer_edited(ed, new));
        // Without an editor the edit is dropped.
        mode.data_mut().editor = spawn::spawn_editor(c, pb.data(), edited);
    }
}

pub unsafe fn window_buffer_key(
    wme: NonNull<WindowModeEntry>,
    c: *mut Client,
    _s: *mut Session,
    _wl: Option<WinlinkId>,
    mut key: KeyCode,
    m: Option<&MouseEvent>,
) {
    unsafe {
        let wp = pane_ptr_from_id((*wme.as_ptr()).wp);
        let Some(mode) = mode_tree_of::<Buffers, Line>(wme) else {
            return;
        };
        let finished = if paste_is_empty() {
            true
        } else if mode.data().editor.is_some() {
            spawn::spawn_editor_leaves_mode(key)
        } else {
            let (mut finished, _) = mode_tree_key(&mode, c, &mut key, m);
            match state::key(key) {
                KeyAction::None => (),
                KeyAction::Edit => {
                    let item = mode_tree_get_current(&mode);
                    window_buffer_start_edit(&mode, &item, c);
                }
                KeyAction::Delete { tagged: false } => {
                    let item = mode_tree_get_current(&mode);
                    window_buffer_do_delete(&mode, &item, c, key);
                    mode_tree_build(&mode);
                }
                KeyAction::Delete { tagged: true } => {
                    mode_tree_each_tagged(&mode, window_buffer_do_delete, c, key, 0);
                    mode_tree_build(&mode);
                }
                KeyAction::Paste { tagged: true } => {
                    mode_tree_each_tagged(&mode, window_buffer_do_paste, c, key, 0);
                    finished = true;
                }
                KeyAction::Paste { tagged: false } => {
                    let item = mode_tree_get_current(&mode);
                    window_buffer_do_paste(&mode, &item, c, key);
                    finished = true;
                }
            }
            finished
        };
        if finished || paste_is_empty() {
            window_pane_reset_mode(wp);
        } else {
            mode_tree_draw(&mode);
            window_buffer_draw_waiting(&mode);
            (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
        }
    }
}
