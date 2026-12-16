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

use std::ffi::{CStr, CString, c_void};
use std::ptr::null_mut;

use tmux_event::Evbuffer;
use tmux_grid::{GRID_DEFAULT_CELL, GridAttr, GridCell};
use tmux_types::Colour;

use crate::colour::{ColourPalette, colour_palette_from_option, colour_palette_init};
use crate::environ::Environ;
use crate::format::{FormatTree, format_create_defaults, format_free};
use crate::input::InputCtx;
use crate::input_keys::{input_key, input_key_get_mouse};
use crate::job::{
    JobId, job_arm_write, job_free, job_get_data, job_get_status, job_resize, job_run,
    job_with_input, job_with_output, job_write,
};
use crate::libc::{SIGHUP, WEXITSTATUS, WIFEXITED, WIFSIGNALED, WTERMSIG};
use crate::options::{Options, options_get_number};
use crate::overlay::ClientOverlay;
use crate::screen_write::{
    screen_write_box, screen_write_clearscreen, screen_write_cursormove, screen_write_fast_copy,
    screen_write_start, screen_write_stop,
};
use crate::server_client::{
    client_from_id, client_get_session, server_client_clear_overlay, server_client_set_overlay,
};
use crate::server_fn::server_redraw_client;
use crate::style::{style_apply, style_take_colours};
use crate::tmux::GLOBAL_W_OPTIONS;
use crate::tty::tty_resize;
use crate::tty_draw::{tty_draw_line_cut, tty_style_of};
use crate::window::{screen_set_default_cursor, winlink_window};
use crate::{
    BoxLines, Client, ClientFlag, ClientId, JobFlag, KEYC_CTRL, KEYC_IS_MOUSE, KEYC_IS_PASTE,
    KeyEvent, MOUSE_BUTTON_1, MOUSE_BUTTON_3, MOUSE_BUTTONS, MOUSE_DRAG, MOUSE_MASK_META,
    MOUSE_MASK_MODIFIERS, MouseEvent, Screen, ScreenWriteCtx, Session, WriteTarget,
};

pub mod geometry;
use geometry::{Border, DragOutcome, Dragging, PopupGeometry};

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
    pub struct PopupFlag : i32 {
        const POPUP_CLOSEEXIT = 0x1;
        const POPUP_CLOSEEXITZERO = 0x2;
        /// Any key closes the popup once its program has exited
        /// (display-popup -k, 3.8).
        const POPUP_CLOSEANYKEY = 0x4;
    }
}

/// What runs when a popup closes, with its program's status: the
/// continuation of the display-popup that waits for it.
pub type PopupDone = Box<dyn FnOnce(i32)>;

pub struct PopupData {
    pub c: ClientId,
    /// What runs when the popup closes.
    pub done: Option<PopupDone>,
    pub flags: PopupFlag,
    pub title: Option<CString>,

    /// The styles given to display-popup, applied over popup-style and
    /// popup-border-style at every draw (3.8).
    pub style: Option<CString>,
    pub border_style: Option<CString>,

    pub border_cell: GridCell,
    pub border_lines: BoxLines,

    pub s: Screen,
    pub defaults: GridCell,
    pub palette: ColourPalette,

    pub job: Option<JobId>,
    /// The parser of the program's output, once the program runs.
    pub ictx: Option<InputCtx>,
    pub status: i32,

    /// The place and size, wanted and now, and the drag.
    pub geo: PopupGeometry,

    /// The last mouse event, for a drag that starts with the next.
    pub lx: u32,
    pub ly: u32,
    pub lb: u32,
}

impl PopupData {
    /// The popup's client. A popup is its client's overlay and is freed
    /// when the overlay is taken off, which `server_client_lost` does, so
    /// the client is always there while the popup is.
    ///
    /// # Safety
    /// The clients in the registry must be valid.
    pub unsafe fn client(&self) -> *mut Client {
        unsafe { client_from_id(self.c).expect("a popup's client outlives the popup") }
    }

    /// Asks for the popup to be drawn again.
    ///
    /// # Safety
    /// The clients in the registry must be valid.
    pub unsafe fn redraw(&self) {
        unsafe {
            (*self.client()).flags |= ClientFlag::REDRAWOVERLAY;
        }
    }

    /// Where the popup's screen is on the terminal of client `c`: None
    /// when the popup is not on that client or waits for a redraw.
    ///
    /// # Safety
    /// `c` must be a valid client.
    pub unsafe fn place(&self, c: *mut Client) -> Option<(u32, u32)> {
        unsafe {
            if (*c).id != self.c {
                return None;
            }
            if (*c).flags.intersects(ClientFlag::REDRAWOVERLAY) {
                return None;
            }
        }

        Some(self.geo.origin())
    }

    /// The screen whose mode the terminal takes while the popup is open,
    /// with the cursor's place on the terminal (`popup_mode_cb`).
    pub fn mode_screen(&self) -> (&Screen, u32, u32) {
        let (x, y) = self.geo.origin();
        (&self.s, x + self.s.cx, y + self.s.cy)
    }

    /// Looks at the popup's styles again, from the options of the client's
    /// current window expanded for the client (`popup_reapply_styles`).
    ///
    /// # Safety
    /// The clients in the registry must be valid.
    unsafe fn reapply_styles(&mut self) {
        unsafe {
            let c = self.client();
            let s = client_get_session(c);
            if s.is_null() {
                return;
            }
            let o = (*winlink_window((*s).curw_id())).options;
            let ft = format_create_defaults(null_mut(), c, s, (*s).curw_id(), null_mut());

            popup_apply_style(&mut self.defaults, o, "popup-style", ft, self.style.as_deref());
            popup_apply_style(
                &mut self.border_cell,
                o,
                "popup-border-style",
                ft,
                self.border_style.as_deref(),
            );

            format_free(ft);
        }
    }

    /// Draws the popup on client `c` (`popup_draw_cb`). Nothing lies over
    /// it, so it is drawn whole.
    ///
    /// # Safety
    /// `c` must be a valid client with the popup on it.
    pub unsafe fn draw(&mut self, c: *mut Client) {
        unsafe {
            let mut ctx = ScreenWriteCtx::new();
            let (px, py, sx, sy) = self.geo.rect();

            self.reapply_styles();
            let mut drawn = Screen::new(sx, sy, 0);
            // The links the program printed, so the cells drawn keep them.
            if let Some(hl) = &self.s.hyperlinks {
                drawn.hyperlinks = Some(hl.clone());
            }
            screen_write_start(&raw mut ctx, &raw mut drawn);
            screen_write_clearscreen(&raw mut ctx, 8);

            if self.border_lines == BoxLines::None {
                screen_write_cursormove(&raw mut ctx, 0, 0, 0);
                screen_write_fast_copy(&raw mut ctx, &raw mut self.s, 0, 0, sx, sy);
            } else if sx > 2 && sy > 2 {
                screen_write_box(
                    &raw mut ctx,
                    sx,
                    sy,
                    self.border_lines,
                    &self.border_cell,
                    self.title.as_deref().and_then(|t| t.to_str().ok()),
                );
                screen_write_cursormove(&raw mut ctx, 1, 1, 0);
                screen_write_fast_copy(&raw mut ctx, &raw mut self.s, 0, 0, sx - 2, sy - 2);
            }
            screen_write_stop(&raw mut ctx);

            let mut defaults = self.defaults;
            if defaults.fg == Colour::DEFAULT {
                defaults.fg = self.palette.fg;
            }
            if defaults.bg == Colour::DEFAULT {
                defaults.bg = self.palette.bg;
            }

            for i in 0..sy {
                tty_draw_line_cut(
                    (*c).id,
                    None,
                    &drawn,
                    0,
                    i,
                    sx,
                    px,
                    py + i,
                    &tty_style_of(&drawn, &defaults, Some(&self.palette)),
                );
            }
        }
    }

    /// Fits the popup to its client's new size (`popup_resize_cb`): it
    /// keeps its size and place where it can.
    ///
    /// # Safety
    /// The clients in the registry must be valid.
    pub unsafe fn resize(&mut self) {
        unsafe {
            let size = (*self.client()).tty_size();
            self.geo.fit(size.sx, size.sy);
            self.resize_screen();
        }
    }

    /// Gives the popup's screen and program the size inside the border,
    /// unless the border leaves no room.
    fn resize_screen(&mut self) {
        if let Some((sx, sy)) = self.geo.inside() {
            self.s.resize(sx, sy, false);
            if let Some(job) = self.job {
                // SAFETY: the popup's job runs until the popup frees it.
                unsafe { job_resize(job, sx, sy) };
            }
        }
    }

    /// Moves or sizes the popup while a drag is on, or ends the drag when
    /// the button is up.
    ///
    /// # Safety
    /// `c` must be a valid client with the popup on it.
    unsafe fn handle_drag(&mut self, c: *mut Client, m: &MouseEvent) {
        unsafe {
            let size = (*c).tty_size();
            match self.geo.drag(m.report.x, m.report.y, MOUSE_DRAG(m.report.b), size.sx, size.sy) {
                DragOutcome::Nothing | DragOutcome::Stopped => (),
                DragOutcome::Moved => server_redraw_client(c),
                DragOutcome::Resized => {
                    self.resize_screen();
                    server_redraw_client(c);
                }
            }
        }
    }

    /// Handles a key or a mouse event in the popup (`popup_key_cb`): 0
    /// when the popup stays, 1 when it is to close.
    ///
    /// # Safety
    /// `c` must be a valid client with the popup on it.
    pub unsafe fn key(&mut self, c: *mut Client, event: &KeyEvent) -> i32 {
        unsafe {
            let m = &event.m;

            'out: {
                if KEYC_IS_MOUSE(event.key) {
                    if self.geo.dragging != Dragging::Off {
                        self.handle_drag(c, m);
                        break 'out;
                    }
                    if !self.geo.contains(m.report.x, m.report.y) {
                        return 0;
                    }
                    let border = self.geo.border_at(m.report.x, m.report.y);
                    if (m.report.b & MOUSE_MASK_MODIFIERS) == 0
                        && MOUSE_BUTTONS(m.report.b) == MOUSE_BUTTON_3
                        && (border == Border::Left || border == Border::Top)
                    {
                        break 'out;
                    }
                    // A drag on the border starts only with a button pressed
                    // there, not one held since before (3.8).
                    if ((m.report.b & MOUSE_MASK_MODIFIERS) == MOUSE_MASK_META)
                        || (border != Border::None && !MOUSE_DRAG(m.report.lb))
                    {
                        if !MOUSE_DRAG(m.report.b) {
                            break 'out;
                        }
                        let kind = match MOUSE_BUTTONS(m.report.lb) {
                            MOUSE_BUTTON_1 => Dragging::Move,
                            MOUSE_BUTTON_3 => Dragging::Size,
                            _ => self.geo.dragging,
                        };
                        self.geo.start_drag(kind, m.report.lx, m.report.ly);
                        break 'out;
                    }
                }
                if ((!self
                    .flags
                    .intersects(PopupFlag::POPUP_CLOSEEXIT | PopupFlag::POPUP_CLOSEEXITZERO))
                    || self.job.is_none())
                    && (event.key == b'\x1b' as u64 || event.key == (b'c' as u64 | KEYC_CTRL))
                {
                    return 1;
                }
                if self.job.is_none()
                    && self.flags.intersects(PopupFlag::POPUP_CLOSEANYKEY)
                    && !KEYC_IS_MOUSE(event.key)
                    && !KEYC_IS_PASTE(event.key)
                {
                    return 1;
                }
                if let Some(job) = self.job {
                    if KEYC_IS_MOUSE(event.key) {
                        // On the popup, checked already, but it may be on the
                        // border: C subtracts unsigned and the place wraps,
                        // which input_key_get_mouse then reports or drops as
                        // it does any place off the screen.
                        let (ox, oy) = self.geo.origin();
                        let (px, py) = (m.report.x.wrapping_sub(ox), m.report.y.wrapping_sub(oy));
                        let Some(buf) = input_key_get_mouse(&raw mut self.s, m, px, py) else {
                            return 0;
                        };
                        job_write(job, buf.as_ptr().cast(), buf.len());
                        return 0;
                    }
                    let s = &raw mut self.s;
                    job_with_output(job, |out| input_key(s, out, event.key));
                    job_arm_write(job);
                }
                return 0;
            }
            // out:
            self.lx = m.report.x;
            self.ly = m.report.y;
            self.lb = m.report.b;
            0
        }
    }
}

/// Applies `option` of `o` expanded with `ft` to `gc` and the colours of
/// `style` over it, without attributes.
///
/// # Safety
/// `gc` must be valid, `o` and `ft` valid options and format tree.
unsafe fn popup_apply_style(
    gc: &mut GridCell,
    o: *mut Options,
    option: &str,
    ft: *mut FormatTree,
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


/// Closes the popup: its owner is told the status and a waiting command
/// continued (`popup_free_cb`).
///
/// # Safety
/// `pd` must be a valid popup, which is gone afterwards.
pub unsafe fn popup_free_cb(mut pd: Box<PopupData>) {
    unsafe {
        if let Some(done) = pd.done.take() {
            done(pd.status);
        }
        popup_free(pd);
    }
}

/// Frees a popup: its program is stopped. Also used when creating the
/// popup fails, before its program runs.
unsafe fn popup_free(pd: Box<PopupData>) {
    unsafe {
        if let Some(job) = pd.job {
            job_free(job);
        }
    }
}

/// The popup that runs `job`, found again from its client's overlay: the
/// job's data is the popup's client. None once the client or its popup
/// has gone, or when the client's popup runs another job.
///
/// # Safety
/// `job` must be a popup's and the clients in the registry valid. The
/// popup is not to be kept across a call that may close it.
unsafe fn popup_of_job<'a>(job: JobId) -> Option<&'a mut PopupData> {
    unsafe {
        let cid = *job_get_data(job).cast::<ClientId>().as_ref()?;
        match (*client_from_id(cid)?).overlay.as_mut()? {
            ClientOverlay::Popup(pd) => (pd.job == Some(job)).then_some(&mut **pd),
        }
    }
}

/// Frees the client ID that a popup's job keeps as its data.
///
/// # Safety
/// `data` must be the job's data from [`popup_display`].
unsafe fn popup_job_free_cb(data: *mut c_void) {
    unsafe {
        drop(Box::from_raw(data.cast::<ClientId>()));
    }
}

pub unsafe fn popup_job_update_cb(job: JobId) {
    unsafe {
        let Some(pd) = popup_of_job(job) else {
            return;
        };
        if job_with_input(job, |evb| evb.is_empty()).unwrap_or(true) {
            return;
        }

        let PopupData { c, s, ictx, palette, .. } = pd;
        let Some(ictx) = ictx.as_mut() else {
            return;
        };
        // Taken out of the job first, as parsing may reach the jobs.
        let data = job_with_input(job, |evb| {
            let data = evb.as_slice().to_vec();
            evb.drain(data.len());
            data
        })
        .unwrap_or_default();
        // The program's answers go to the job's output.
        let mut answers = Evbuffer::new();
        ictx.parse_screen(s, WriteTarget::Popup(*c), Some(&mut answers), Some(palette), &data);
        job_with_output(job, |out| out.add(answers.as_slice()));
        // The program's queries are answered into the job's output.
        job_arm_write(job);
    }
}

pub unsafe fn popup_job_complete_cb(job: JobId) {
    unsafe {
        let Some(pd) = popup_of_job(job) else {
            return;
        };
        let status = job_get_status(job);

        pd.status = if WIFEXITED(status) {
            WEXITSTATUS(status)
        } else if WIFSIGNALED(status) {
            WTERMSIG(status)
        } else {
            0
        };
        pd.job = None;

        if pd.flags.intersects(PopupFlag::POPUP_CLOSEEXIT)
            || (pd.flags.intersects(PopupFlag::POPUP_CLOSEEXITZERO) && pd.status == 0)
        {
            server_client_clear_overlay(pd.client());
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
    c: *mut Client,
    title: *const u8,
    style: *const u8,
    border_style: *const u8,
    lines: BoxLines,
    flags: Option<PopupFlag>,
) {
    unsafe {
        let Some(ClientOverlay::Popup(pd)) = (*c).overlay.as_mut() else {
            debug_assert!(false, "popup_modify without a popup");
            return;
        };

        if !title.is_null() {
            pd.title = Some(CStr::from_ptr(title.cast()).to_owned());
        }
        // Applied now as C does, and again at the next draw.
        let apply = |gc: &mut GridCell, style: &CStr| {
            let start = *gc;
            style_take_colours(gc, &start, style.to_bytes());
        };
        if !border_style.is_null() {
            let border_style = CStr::from_ptr(border_style.cast());
            pd.border_style = Some(border_style.to_owned());
            apply(&mut pd.border_cell, border_style);
        }
        if !style.is_null() {
            let style = CStr::from_ptr(style.cast());
            pd.style = Some(style.to_owned());
            apply(&mut pd.defaults, style);
        }
        if lines != BoxLines::Default {
            let (sx, sy) = (pd.geo.sx, pd.geo.sy);
            let inside = if lines == BoxLines::None && pd.border_lines != lines {
                Some((sx, sy))
            } else if pd.border_lines == BoxLines::None && pd.border_lines != lines {
                // C subtracts without a check, a popup this small cannot
                // have a border.
                (sx > 2 && sy > 2).then(|| (sx - 2, sy - 2))
            } else {
                None
            };
            if let Some((jx, jy)) = inside {
                pd.s.resize(jx, jy, true);
                if let Some(job) = pd.job {
                    job_resize(job, jx, jy);
                }
            }
            pd.border_lines = lines;
            pd.geo.border = lines != BoxLines::None;
        }
        if let Some(flags) = flags {
            pd.flags = flags;
        }
        // The terminal is resized once the popup is done with, as the
        // resize may reach it again.
        if lines != BoxLines::Default {
            (*c).with_tty(tty_resize);
        }

        server_redraw_client(c);
    }
}

pub unsafe fn popup_display(
    flags: PopupFlag,
    mut lines: BoxLines,
    done: Option<PopupDone>,
    px: u32,
    py: u32,
    sx: u32,
    sy: u32,
    env: Option<&Environ>,
    shellcmd: *const u8,
    argv: &[CString],
    cwd: *const u8,
    title: *const u8,
    c: *mut Client,
    s: *mut Session,
    style: *const u8,
    border_style: *const u8,
) -> i32 {
    unsafe {
        let o = if !s.is_null() {
            (*winlink_window((*s).curw_id())).options
        } else {
            (*winlink_window((*client_get_session(c)).curw_id())).options
        };

        lines = if lines == BoxLines::Default {
            (options_get_number(o, "popup-border-lines") as i32)
                .try_into()
                .unwrap_or(BoxLines::Rounded) // TODO
        } else {
            lines
        };

        let (jx, jy) = if lines == BoxLines::None {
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

        if (*c).tty_size().sx < sx || (*c).tty_size().sy < sy {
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

        let mut pd = Box::new(PopupData {
            c: (*c).id,
            done,
            flags,
            title: copy(title),
            style: copy(style),
            border_style: copy(border_style),
            border_cell,
            border_lines: lines,
            s: Screen::new(jx, jy, 0),
            defaults,
            palette,
            job: None,
            ictx: None,
            status: 128 + SIGHUP,
            geo: PopupGeometry::new(px, py, sx, sy, lines != BoxLines::None),
            lx: 0,
            ly: 0,
            lb: 0,
        });
        screen_set_default_cursor(&raw mut pd.s, GLOBAL_W_OPTIONS);
        // The job's callbacks find the popup again from its client's
        // overlay: the job keeps the client's ID, freed with the job.
        let cid: *mut ClientId = Box::into_raw(Box::new((*c).id));

        pd.job = job_run(
            shellcmd,
            argv,
            env,
            s,
            cwd,
            Some(popup_job_update_cb),
            Some(popup_job_complete_cb),
            Some(popup_job_free_cb),
            cid.cast(),
            JobFlag::JOB_NOWAIT
                | JobFlag::JOB_PTY
                | JobFlag::JOB_KEEPWRITE
                | JobFlag::JOB_DEFAULTSHELL,
            jx as i32,
            jy as i32,
        );
        // job_run fails if fork, forkpty or socketpair do (upstream
        // 67e6f824 and 65e81157).
        if pd.job.is_none() {
            drop(Box::from_raw(cid));
            popup_free(pd);
            return -1;
        }
        pd.ictx = Some(InputCtx::new(Some((*c).id)));

        server_client_set_overlay(c, 0, ClientOverlay::Popup(pd));
        0
    }
}
