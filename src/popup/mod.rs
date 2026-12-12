// Copyright (c) 2020 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! Popups (popup.c): the adapter. geometry.rs has the popup's place and
//! size and what the mouse does to them. This file runs the program,
//! keeps its screen, draws it and passes keys on.

use crate::*;
use crate::options_::*;

pub mod geometry;
use geometry::{Border, DragOutcome, Dragging, PopupGeometry};

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
    pub struct popup_flag : i32 {
        const POPUP_CLOSEEXIT = 0x1;
        const POPUP_CLOSEEXITZERO = 0x2;
        /// Any key closes the popup once its program has exited
        /// (display-popup -k, 3.8).
        const POPUP_CLOSEANYKEY = 0x4;
    }
}

/// What runs when a popup closes, with its program's status: the
/// continuation of the display-popup that waits for it, or the end of
/// an edit.
pub type PopupDone = Box<dyn FnOnce(i32)>;

/// What runs when the editor's popup closes: the text the editor left,
/// None when it failed or left nothing.
pub type PopupEdited = Box<dyn FnOnce(Option<Vec<u8>>)>;

pub struct popup_data {
    pub c: ClientId,
    /// What runs when the popup closes.
    pub done: Option<PopupDone>,
    pub flags: popup_flag,
    pub title: Option<CString>,

    /// The styles given to display-popup, applied over popup-style and
    /// popup-border-style at every draw (3.8).
    pub style: Option<CString>,
    pub border_style: Option<CString>,

    pub border_cell: GridCell,
    pub border_lines: box_lines,

    pub s: screen,
    pub defaults: GridCell,
    pub palette: colour_palette,

    pub job: Option<JobId>,
    /// The parser of the program's output, once the program runs.
    pub ictx: Option<Box<input_ctx>>,
    pub status: i32,

    /// The place and size, wanted and now, and the drag.
    pub geo: PopupGeometry,

    /// The last mouse event, for a drag that starts with the next.
    pub lx: u32,
    pub ly: u32,
    pub lb: u32,
}

/// Asks for the popup to be drawn again.
///
/// # Safety
/// `pd` must be a valid popup.
pub unsafe fn popup_redraw(pd: *mut popup_data) {
    unsafe {
        (*popup_client(pd)).flags |= client_flag::REDRAWOVERLAY;
    }
}

/// The popup's client. A popup is its client's overlay and is freed
/// when the overlay is taken off, which `server_client_lost` does, so the
/// client is always there while the popup is.
///
/// # Safety
/// `pd` must be a valid popup.
pub unsafe fn popup_client(pd: *const popup_data) -> *mut client {
    unsafe { client_from_id((*pd).c).expect("a popup's client outlives the popup") }
}

/// Where the popup's screen is on the terminal of client `c`: None
/// when the popup is not on that client or waits for a redraw.
///
/// # Safety
/// `pd` must be a valid popup and `c` a valid client.
pub unsafe fn popup_place(pd: *mut popup_data, c: *mut client) -> Option<(u32, u32)> {
    unsafe {
        if (*c).id != (*pd).c {
            return None;
        }
        if (*c).flags.intersects(client_flag::REDRAWOVERLAY) {
            return None;
        }

        Some((*pd).geo.origin())
    }
}

/// The screen whose mode the terminal takes while the popup is open,
/// with the cursor's place on the terminal (`popup_mode_cb`).
///
/// # Safety
/// `pd` must be a valid popup.
pub unsafe fn popup_mode_cb(pd: *mut popup_data, cx: *mut u32, cy: *mut u32) -> *mut screen {
    unsafe {

        let (x, y) = (*pd).geo.origin();
        *cx = x + (*pd).s.cx;
        *cy = y + (*pd).s.cy;
        &raw mut (*pd).s
    }
}

/// The parts of `nx` cells from `px` on row `py` that the popup leaves
/// visible (`popup_check_cb`).
///
/// # Safety
/// `pd` must be a valid popup.
pub unsafe fn popup_check_cb(pd: *mut popup_data, px: u32, py: u32, nx: u32, r: &mut VisibleRanges) {
    unsafe {
        (*pd).geo.visible(px, py, nx, r);
    }
}

/// Applies `option` of `o` expanded with `ft` to `gc` and the colours of
/// `style` over it, without attributes.
///
/// # Safety
/// `gc` must be valid, `o` and `ft` valid options and format tree.
unsafe fn popup_apply_style(
    gc: &mut GridCell,
    o: *mut options,
    option: &str,
    ft: *mut format_tree,
    style: Option<&CStr>,
) {
    unsafe {
        style_apply(gc, o, option, ft);
        if let Some(style) = style {
            style_take_colours(gc, &GRID_DEFAULT_CELL, style.to_bytes());
        }
        gc.attr = GridAttr::empty();
    }
}

/// Looks at the popup's styles again, from the options of the client's
/// current window expanded for the client (`popup_reapply_styles`).
///
/// # Safety
/// `pd` must be a valid popup.
unsafe fn popup_reapply_styles(pd: *mut popup_data) {
    unsafe {
        let c = popup_client(pd);
        let s = client_get_session(c);
        if s.is_null() {
            return;
        }
        let o = (*winlink_window((*s).curw_id())).options;
        let ft = format_create_defaults(null_mut(), c, s, (*s).curw_id(), null_mut());

        popup_apply_style(&mut (*pd).defaults, o, "popup-style", ft, (*pd).style.as_deref());
        popup_apply_style(&mut (*pd).border_cell,
            o,
            "popup-border-style",
            ft,
            (*pd).border_style.as_deref(),
        );

        format_free(ft);
    }
}

/// Draws the popup on client `c` (`popup_draw_cb`). Nothing lies over
/// it, so it is drawn whole.
///
/// # Safety
/// `c` must be a valid client and `pd` a valid popup on it.
pub unsafe fn popup_draw_cb(c: *mut client, pd: *mut popup_data) {
    unsafe {
        let mut ctx = screen_write_ctx::new();
        let (px, py, sx, sy) = (*pd).geo.rect();
        let palette = &raw mut (*pd).palette;
        let mut defaults = MaybeUninit::<GridCell>::uninit();
        let defaults = defaults.as_mut_ptr();

        popup_reapply_styles(pd);
        let mut drawn = screen::new(sx, sy, 0);
        let s: *mut screen = &raw mut drawn;
        // The links the program printed, so the cells drawn keep them.
        if let Some(hl) = &(*pd).s.hyperlinks {
            (*s).hyperlinks = Some(hl.clone());
        }
        screen_write_start(&raw mut ctx, s);
        screen_write_clearscreen(&raw mut ctx, 8);

        if (*pd).border_lines == box_lines::BOX_LINES_NONE {
            screen_write_cursormove(&raw mut ctx, 0, 0, 0);
            screen_write_fast_copy(&raw mut ctx, &raw mut (*pd).s, 0, 0, sx, sy);
        } else if sx > 2 && sy > 2 {
            screen_write_box(
                &raw mut ctx,
                sx,
                sy,
                (*pd).border_lines,
                &(*pd).border_cell,
                (*pd).title.as_deref().and_then(|t| t.to_str().ok()),
            );
            screen_write_cursormove(&raw mut ctx, 1, 1, 0);
            screen_write_fast_copy(
                &raw mut ctx,
                &raw mut (*pd).s,
                0,
                0,
                sx - 2,
                sy - 2,
            );
        }
        screen_write_stop(&raw mut ctx);

        memcpy__(defaults, &raw const (*pd).defaults);
        if (*defaults).fg == 8 {
            (*defaults).fg = (*palette).fg;
        }
        if (*defaults).bg == 8 {
            (*defaults).bg = (*palette).bg;
        }

        for i in 0..sy {
            tty_draw_line_cut(
                c,
                None,
                s,
                0,
                i,
                sx,
                px,
                py + i,
                &tty_style_of(s, defaults, palette),
            );
        }


    }
}

/// Closes the popup: its owner is told the status and a waiting command
/// continued (`popup_free_cb`).
///
/// # Safety
/// `pd` must be a valid popup, which is gone afterwards.
pub unsafe fn popup_free_cb(mut pd: Box<popup_data>) {
    unsafe {
        if let Some(done) = pd.done.take() {
            done(pd.status);
        }
        popup_free(pd);
    }
}

/// Frees a popup: its program is stopped. Also used when creating the
/// popup fails, before its program runs.
unsafe fn popup_free(pd: Box<popup_data>) {
    unsafe {
        if let Some(job) = pd.job {
            job_free(job);
        }
    }
}

/// Fits the popup to its client's new size (`popup_resize_cb`): it
/// keeps its size and place where it can.
///
/// # Safety
/// `pd` must be a valid popup.
pub unsafe fn popup_resize_cb(pd: *mut popup_data) {
    unsafe {
        let tty = &raw mut (*popup_client(pd)).tty;

        (*pd).geo.fit((*tty).state.sx, (*tty).state.sy);
        popup_resize_screen(pd);
    }
}

/// Gives the popup's screen and program the size inside the border,
/// unless the border leaves no room.
///
/// # Safety
/// `pd` must be a valid popup.
unsafe fn popup_resize_screen(pd: *mut popup_data) {
    unsafe {
        if let Some((sx, sy)) = (*pd).geo.inside() {
            screen_resize(&mut (*pd).s, sx, sy, 0);
            if let Some(job) = (*pd).job {
                job_resize(job, sx, sy);
            }
        }
    }
}

/// Moves or sizes the popup while a drag is on, or ends the drag when
/// the button is up.
///
/// # Safety
/// `c` must be a valid client, `pd` a valid popup on it and `m` a valid
/// mouse event.
pub unsafe fn popup_handle_drag(c: *mut client, pd: *mut popup_data, m: *mut mouse_event) {
    unsafe {
        let (tsx, tsy) = ((*c).tty.state.sx, (*c).tty.state.sy);
        match (*pd).geo.drag((*m).report.x, (*m).report.y, MOUSE_DRAG((*m).report.b), tsx, tsy) {
            DragOutcome::Nothing | DragOutcome::Stopped => (),
            DragOutcome::Moved => server_redraw_client(c),
            DragOutcome::Resized => {
                popup_resize_screen(pd);
                server_redraw_client(c);
            }
        }
    }
}

/// Handles a key or a mouse event in the popup (`popup_key_cb`): 0 when
/// the popup stays, 1 when it is to close.
///
/// # Safety
/// `c` must be a valid client, `pd` a valid popup on it and `event` a
/// valid event.
pub unsafe fn popup_key_cb(c: *mut client, pd: *mut popup_data, event: *mut key_event) -> i32 {
    unsafe {
        let m = &raw mut (*event).m;

        'out: {
            if KEYC_IS_MOUSE((*event).key) {
                if (*pd).geo.dragging != Dragging::Off {
                    popup_handle_drag(c, pd, m);
                    break 'out;
                }
                if !(*pd).geo.contains((*m).report.x, (*m).report.y) {
                    return 0;
                }
                let border = (*pd).geo.border_at((*m).report.x, (*m).report.y);
                if ((*m).report.b & MOUSE_MASK_MODIFIERS) == 0
                    && MOUSE_BUTTONS((*m).report.b) == MOUSE_BUTTON_3
                    && (border == Border::Left || border == Border::Top)
                {
                    break 'out;
                }
                // A drag on the border starts only with a button pressed
                // there, not one held since before (3.8).
                if (((*m).report.b & MOUSE_MASK_MODIFIERS) == MOUSE_MASK_META)
                    || (border != Border::None && !MOUSE_DRAG((*m).report.lb))
                {
                    if !MOUSE_DRAG((*m).report.b) {
                        break 'out;
                    }
                    let kind = match MOUSE_BUTTONS((*m).report.lb) {
                        MOUSE_BUTTON_1 => Dragging::Move,
                        MOUSE_BUTTON_3 => Dragging::Size,
                        _ => (*pd).geo.dragging,
                    };
                    (*pd).geo.start_drag(kind, (*m).report.lx, (*m).report.ly);
                    break 'out;
                }
            }
            if ((!(*pd)
                .flags
                .intersects(popup_flag::POPUP_CLOSEEXIT | popup_flag::POPUP_CLOSEEXITZERO))
                || (*pd).job.is_none())
                && ((*event).key == b'\x1b' as u64 || (*event).key == (b'c' as u64 | KEYC_CTRL))
            {
                return 1;
            }
            if (*pd).job.is_none()
                && (*pd).flags.intersects(popup_flag::POPUP_CLOSEANYKEY)
                && !KEYC_IS_MOUSE((*event).key)
                && !KEYC_IS_PASTE((*event).key)
            {
                return 1;
            }
            if let Some(job) = (*pd).job {
                if KEYC_IS_MOUSE((*event).key) {
                    // On the popup, checked already, but it may be on the
                    // border: C subtracts unsigned and the place wraps,
                    // which input_key_get_mouse then reports or drops as
                    // it does any place off the screen.
                    let (ox, oy) = (*pd).geo.origin();
                    let (px, py) = ((*m).report.x.wrapping_sub(ox), (*m).report.y.wrapping_sub(oy));
                    let Some(buf) = input_key_get_mouse(&raw mut (*pd).s, m, px, py) else {
                        return 0;
                    };
                    job_write(job, buf.as_ptr().cast(), buf.len());
                    return 0;
                }
                input_key(&raw mut (*pd).s, job_get_output(job), (*event).key);
                job_arm_write(job);
            }
            return 0;
        }
        // out:
        (*pd).lx = (*m).report.x;
        (*pd).ly = (*m).report.y;
        (*pd).lb = (*m).report.b;
        0
    }
}

pub unsafe fn popup_job_update_cb(job: JobId) {
    unsafe {
        let pd = job_get_data(job) as *mut popup_data;
        let evb = job_get_input(job);
        let s = &raw mut (*pd).s;
        let data = EVBUFFER_DATA(evb);
        let size = EVBUFFER_LENGTH(evb);

        if size == 0 {
            return;
        }

        let Some(ictx) = (*pd).ictx.as_deref_mut() else {
            return;
        };
        input_parse_screen(
            ictx,
            s,
            WriteTarget::Popup((*pd).c),
            data,
            size,
        );

        evbuffer_drain(evb, size);
        // The program's queries are answered into the job's output.
        job_arm_write(job);
    }
}

pub unsafe fn popup_job_complete_cb(job: JobId) {
    unsafe {
        let pd = job_get_data(job) as *mut popup_data;
        let status = job_get_status(job);

        if WIFEXITED(status) {
            (*pd).status = WEXITSTATUS(status);
        } else if WIFSIGNALED(status) {
            (*pd).status = WTERMSIG(status);
        } else {
            (*pd).status = 0;
        }
        (*pd).job = None;

        if (*pd).flags.intersects(popup_flag::POPUP_CLOSEEXIT)
            || ((*pd).flags.intersects(popup_flag::POPUP_CLOSEEXITZERO) && (*pd).status == 0)
        {
            server_client_clear_overlay(popup_client(pd));
        }
    }
}

/// Changes the popup open on client `c` (`popup_modify`, display-popup
/// on an open popup in 3.8): the title, the styles and the border lines
/// where given, and the flags if Some. A border that comes or goes
/// changes the size of the screen and the program inside.
///
/// # Safety
/// `c` must be a valid client with a popup open, the strings valid or
/// null.
pub unsafe fn popup_modify(
    c: *mut client,
    title: *const u8,
    style: *const u8,
    border_style: *const u8,
    lines: box_lines,
    flags: Option<popup_flag>,
) {
    unsafe {
        let Some(ClientOverlay::Popup(popup)) = (*c).overlay.as_mut() else {
            debug_assert!(false, "popup_modify without a popup");
            return;
        };
        let pd: *mut popup_data = &raw mut **popup;

        if !title.is_null() {
            (*pd).title = Some(CStr::from_ptr(title.cast()).to_owned());
        }
        // Applied now as C does, and again at the next draw.
        let apply = |gc: &mut GridCell, style: &CStr| {
            let start = *gc;
            style_take_colours(gc, &start, style.to_bytes());
        };
        if !border_style.is_null() {
            let border_style = CStr::from_ptr(border_style.cast());
            (*pd).border_style = Some(border_style.to_owned());
            apply(&mut (*pd).border_cell, border_style);
        }
        if !style.is_null() {
            let style = CStr::from_ptr(style.cast());
            (*pd).style = Some(style.to_owned());
            apply(&mut (*pd).defaults, style);
        }
        if lines != box_lines::BOX_LINES_DEFAULT {
            let (sx, sy) = ((*pd).geo.sx, (*pd).geo.sy);
            let inside = if lines == box_lines::BOX_LINES_NONE && (*pd).border_lines != lines {
                Some((sx, sy))
            } else if (*pd).border_lines == box_lines::BOX_LINES_NONE && (*pd).border_lines != lines {
                // C subtracts without a check, a popup this small cannot
                // have a border.
                (sx > 2 && sy > 2).then(|| (sx - 2, sy - 2))
            } else {
                None
            };
            if let Some((jx, jy)) = inside {
                screen_resize(&raw mut (*pd).s, jx, jy, 1);
                if let Some(job) = (*pd).job {
                    job_resize(job, jx, jy);
                }
            }
            (*pd).border_lines = lines;
            (*pd).geo.border = lines != box_lines::BOX_LINES_NONE;
            tty_resize(&raw mut (*c).tty);
        }
        if let Some(flags) = flags {
            (*pd).flags = flags;
        }

        server_redraw_client(c);
    }
}

pub unsafe fn popup_display(
    flags: popup_flag,
    mut lines: box_lines,
    done: Option<PopupDone>,
    px: c_uint,
    py: c_uint,
    sx: c_uint,
    sy: c_uint,
    env: Option<&Environ>,
    shellcmd: *const u8,
    argc: c_int,
    argv: *mut *mut u8,
    cwd: *const u8,
    title: *const u8,
    c: *mut client,
    s: *mut session,
    style: *const u8,
    border_style: *const u8,
) -> c_int {
    unsafe {
        let o = if !s.is_null() {
            (*winlink_window((*s).curw_id())).options
        } else {
            (*winlink_window((*client_get_session(c)).curw_id())).options
        };

        lines = if lines == box_lines::BOX_LINES_DEFAULT {
            (options_get_number_(o, "popup-border-lines") as i32)
                .try_into()
                .unwrap_or(box_lines::BOX_LINES_ROUNDED) // TODO
        } else {
            lines
        };

        let (jx, jy) = if lines == box_lines::BOX_LINES_NONE {
            if sx < 1 || sy < 1 {
                return -1;
            }
            (sx, sy)
        } else {
            if sx < 3 || sy < 3 {
                return -1;
            }
            (sx - 2, sy - 2)
        };

        if (*c).tty.state.sx < sx || (*c).tty.state.sy < sy {
            return -1;
        }

        let copy = |s: *const u8| (!s.is_null()).then(|| CStr::from_ptr(s.cast()).to_owned());

        let mut border_cell = GRID_DEFAULT_CELL;
        style_apply(&mut border_cell, o, "popup-border-style", null_mut());
        if !border_style.is_null() {
            let text = CStr::from_ptr(border_style.cast()).to_bytes();
            style_take_colours(&mut border_cell, &GRID_DEFAULT_CELL, text);
        }
        border_cell.attr = GridAttr::empty();

        let mut defaults = GRID_DEFAULT_CELL;
        style_apply(&mut defaults, o, "popup-style", null_mut());
        if !style.is_null() {
            let text = CStr::from_ptr(style.cast()).to_bytes();
            style_take_colours(&mut defaults, &GRID_DEFAULT_CELL, text);
        }
        defaults.attr = GridAttr::empty();

        let mut palette = colour_palette_init();
        colour_palette_from_option(Some(&mut palette), GLOBAL_W_OPTIONS);

        let mut pd = Box::new(popup_data {
            c: (*c).id,
            done,
            flags,
            title: copy(title),
            style: copy(style),
            border_style: copy(border_style),
            border_cell,
            border_lines: lines,
            s: screen::new(jx, jy, 0),
            defaults,
            palette,
            job: None,
            ictx: None,
            status: 128 + SIGHUP,
            geo: PopupGeometry::new(px, py, sx, sy, lines != box_lines::BOX_LINES_NONE),
            lx: 0,
            ly: 0,
            lb: 0,
        });
        screen_set_default_cursor(&raw mut pd.s, GLOBAL_W_OPTIONS);
        // The job's callbacks find the popup by its address, which the
        // box keeps while the client holds it.
        let pd_ptr: *mut popup_data = &raw mut *pd;

        pd.job = job_run(
            shellcmd,
            argc,
            argv,
            env,
            s,
            cwd,
            Some(popup_job_update_cb),
            Some(popup_job_complete_cb),
            None,
            pd_ptr.cast(),
            job_flag::JOB_NOWAIT
                | job_flag::JOB_PTY
                | job_flag::JOB_KEEPWRITE
                | job_flag::JOB_DEFAULTSHELL,
            jx as i32,
            jy as i32,
        );
        // job_run fails if fork, forkpty or socketpair do (upstream
        // 67e6f824 and 65e81157).
        let Some(job) = pd.job else {
            popup_free(pd);
            return -1;
        };
        pd.ictx = Some(Box::from_raw(input_init(job_get_output(job), &raw mut pd.palette, c)));

        server_client_set_overlay(c, 0, ClientOverlay::Popup(pd));
        0
    }
}

// https://blog.orhun.dev/zero-deps-random-in-rust/
pub fn random_seed() -> u64 {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    RandomState::new().build_hasher().finish()
}

fn create_temp_file() -> std::path::PathBuf {
    let mut seed = random_seed();
    let mut filename = String::from("tmux.");
    for _ in 0..8 {
        let ch = (b'a' + (seed % 26) as u8) as char;
        filename.push(ch);
        seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
    }
    std::env::temp_dir().join(filename)
}

/// Opens `buf` in the editor in a popup on client `c`
/// (`popup_editor`). `edited` is given the text left when the editor
/// exits with status 0, None when it fails or leaves nothing. Returns
/// -1 when no popup opens, and `edited` is dropped without a call.
///
/// # Safety
/// `c` must be a valid client with a session.
pub unsafe fn popup_editor(c: *mut client, buf: &[u8], edited: PopupEdited) -> c_int {
    unsafe {
        let editor = options_get_string_(GLOBAL_OPTIONS, "editor");
        if *editor == b'\0' {
            return -1;
        }

        let path = create_temp_file();
        if std::fs::write(&path, buf).is_err() {
            return -1;
        }

        let sx = (*c).tty.state.sx * 9 / 10;
        let sy = (*c).tty.state.sy * 9 / 10;
        let px = ((*c).tty.state.sx / 2).wrapping_sub(sx / 2);
        let py = ((*c).tty.state.sy / 2).wrapping_sub(sy / 2);

        let cmd = CString::new(format!("{} {}", _s(editor), path.display())).unwrap_or_default();
        let read = path.clone();
        let done: PopupDone = Box::new(move |status| {
            let text = (status == 0).then(|| std::fs::read(&read).ok()).flatten();
            let _ = std::fs::remove_file(&read);
            edited(text.filter(|text| !text.is_empty()));
        });
        if popup_display(
            popup_flag::POPUP_CLOSEEXIT,
            box_lines::BOX_LINES_DEFAULT,
            Some(done),
            px,
            py,
            sx,
            sy,
            None,
            cmd.as_ptr().cast(),
            0,
            null_mut(),
            c!("/tmp/"),
            null(),
            c,
            null_mut(),
            null(),
            null(),
        ) != 0
        {
            let _ = std::fs::remove_file(&path);
            return -1;
        }
        0
    }
}
