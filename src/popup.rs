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

use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::ptr::null_mut;
use std::rc::Rc;

use tmux_event::Evbuffer;
use tmux_grid::{GRID_DEFAULT_CELL, GridAttr, GridCell};
use tmux_types::Colour;

use crate::colour::{ColourPalette, colour_palette_from_option, colour_palette_init};
use crate::environ::Environ;
use crate::format::{FormatTree, format_create_defaults};
use crate::input::InputCtx;
use crate::input::keys::{input_key, input_key_get_mouse};
use crate::job::{
    JobFlag, JobId, job_arm_write, job_free, job_get_status, job_resize, job_run, job_with_input,
    job_with_output, job_write,
};
use crate::keys::codes::{KEYC_CTRL, KEYC_IS_MOUSE, KEYC_IS_PASTE, KeyEvent};
use crate::keys::mouse::{
    MOUSE_BUTTON_1, MOUSE_BUTTON_3, MOUSE_BUTTONS, MOUSE_DRAG, MOUSE_MASK_META,
    MOUSE_MASK_MODIFIERS, MouseEvent,
};
use crate::libc::{SIGHUP, WEXITSTATUS, WIFEXITED, WIFSIGNALED, WTERMSIG};
use crate::options::{Options, options_get_number};
use crate::overlay::ClientOverlay;
use crate::screen::Screen;
use crate::screen::write::{BoxLines, ScreenPen, WriteTarget};
use crate::server::state::{with_client, with_client_mut};
use crate::server::client::{Client, ClientFlag, ClientId, client_session, server_client_clear_overlay, server_client_set_overlay};
use crate::server::fns::server_redraw_client;
use crate::style::{style_apply, style_take_colours};
use crate::tmux::GLOBAL_W_OPTIONS;
use crate::tty::draw::{TtyLine, tty_draw_line_cut, tty_style_of};
use crate::tty::tty_resize;
use crate::window::{screen_set_default_cursor, window_options, winlink_window_id};
use crate::session::{SessionId, session_curw_id};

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

    /// The program's screen, in a cell of its own: the parser holds it
    /// while what it draws reads the popup.
    pub s: Rc<RefCell<Screen>>,
    pub defaults: GridCell,
    /// The colours the program set, in a cell of their own as the
    /// screen is.
    pub palette: Rc<RefCell<ColourPalette>>,

    pub job: Option<JobId>,
    /// The parser of the program's output, once the program runs. It is
    /// taken out while it parses.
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
    /// Asks for the popup to be drawn again. The popup's client is
    /// borrowed to change its flags, so no borrow of it may be held.
    pub fn redraw(&self) {
        with_client_mut(self.c, |c| c.flags |= ClientFlag::REDRAWOVERLAY);
    }

    /// Where the popup's screen is on the terminal of client `c`: None
    /// when the popup is not on that client or waits for a redraw.
    pub fn place(&self, c: &Client) -> Option<(u32, u32)> {
        if c.id != self.c || c.flags.intersects(ClientFlag::REDRAWOVERLAY) {
            return None;
        }
        Some(self.geo.origin())
    }

    /// The screen whose mode the terminal takes while the popup is open,
    /// with the cursor's place on the terminal (`popup_mode_cb`). The
    /// screen is valid while the popup is open.
    pub fn mode_screen(&self) -> (*const Screen, u32, u32) {
        let (x, y) = self.geo.origin();
        let s = self.s.borrow();
        (self.s.as_ptr().cast_const(), x + s.cx, y + s.cy)
    }

    /// Looks at the popup's styles again, from the options of the client's
    /// current window expanded for the client (`popup_reapply_styles`).
    ///
    /// The popup's client is lent to expand the styles, so it must not
    /// be borrowed to change.
    ///
    /// # Safety
    /// The client's session and its window must be valid.
    unsafe fn reapply_styles(&mut self) {
        unsafe {
            with_client(self.c, |c| {
                let s = client_session(c);
                if s.is_none() {
                    return;
                }
                let o = window_options(winlink_window_id(session_curw_id(s)));
                let ft = format_create_defaults(null_mut(), Some(c), s, session_curw_id(s), None);

                popup_apply_style(&mut self.defaults, o, "popup-style", &ft, self.style.as_deref());
                popup_apply_style(
                    &mut self.border_cell,
                    o,
                    "popup-border-style",
                    &ft,
                    self.border_style.as_deref(),
                );
            });
        }
    }

    /// Makes what is drawn of the popup (`popup_draw_cb`): a screen with
    /// the border and the program's screen in it, where it goes on the
    /// terminal, and the defaults and the palette it is drawn with.
    ///
    /// # Safety
    /// The client's session and its window must be valid.
    unsafe fn render(&mut self) -> (Screen, (u32, u32), GridCell, Rc<RefCell<ColourPalette>>) {
        unsafe {
            let (px, py, sx, sy) = self.geo.rect();

            self.reapply_styles();
            let s = self.s.borrow();
            let mut drawn = Screen::new(sx, sy, 0);
            // The links the program printed, so the cells drawn keep them.
            if let Some(hl) = &s.hyperlinks {
                drawn.hyperlinks = Some(hl.clone());
            }
            let mut pen = ScreenPen::new(WriteTarget::None);
            let mut w = pen.writer(&mut drawn);
            w.clear_screen(8);

            if self.border_lines == BoxLines::None {
                w.cursor_to(0, 0);
                w.fast_copy(&s, 0, 0, sx, sy);
            } else if sx > 2 && sy > 2 {
                w.format_box(
                    sx,
                    sy,
                    self.border_lines,
                    Some(&self.border_cell),
                    self.title.as_deref().and_then(|t| t.to_str().ok()),
                );
                w.cursor_to(1, 1);
                w.fast_copy(&s, 0, 0, sx - 2, sy - 2);
            }
            w.finish();

            (drawn, (px, py), self.shown_defaults(), Rc::clone(&self.palette))
        }
    }

    /// The popup's defaults, with the colours the program set where
    /// the style leaves the default.
    pub fn shown_defaults(&self) -> GridCell {
        let palette = self.palette.borrow();
        let mut defaults = self.defaults;
        if defaults.fg == Colour::DEFAULT {
            defaults.fg = palette.fg;
        }
        if defaults.bg == Colour::DEFAULT {
            defaults.bg = palette.bg;
        }
        defaults
    }

    /// Fits the popup to its client's new size (`popup_resize_cb`): it
    /// keeps its size and place where it can.
    ///
    /// Nothing changes when the client has gone.
    pub fn resize(&mut self) {
        if let Some(size) = with_client(self.c, Client::tty_size) {
            self.geo.fit(size.sx, size.sy);
            self.resize_screen();
        }
    }

    /// Gives the popup's screen and program the size inside the border,
    /// unless the border leaves no room.
    fn resize_screen(&self) {
        if let Some((sx, sy)) = self.geo.inside() {
            self.s.borrow_mut().resize(sx, sy, false);
            if let Some(job) = self.job {
                // SAFETY: the popup's job runs until the popup frees it.
                unsafe { job_resize(job, sx, sy) };
            }
        }
    }

    /// Moves or sizes the popup while a drag is on, or ends the drag when
    /// the button is up.
    ///
    fn handle_drag(&mut self, m: &MouseEvent) {
        let Some(size) = with_client(self.c, Client::tty_size) else {
            return;
        };
        match self.geo.drag(m.report.x, m.report.y, MOUSE_DRAG(m.report.b), size.sx, size.sy) {
            DragOutcome::Nothing | DragOutcome::Stopped => return,
            DragOutcome::Moved => (),
            DragOutcome::Resized => self.resize_screen(),
        }
        with_client_mut(self.c, server_redraw_client);
    }

    /// Keeps where and with which buttons `m` was, for the next mouse event.
    fn remember_mouse(&mut self, m: &MouseEvent) {
        self.lx = m.report.x;
        self.ly = m.report.y;
        self.lb = m.report.b;
    }

    /// Handles a key or a mouse event in the popup (`popup_key_cb`): 0
    /// when the popup stays, 1 when it is to close.
    ///
    /// # Safety
    /// The popup's program must be valid.
    pub unsafe fn key(&mut self, event: &KeyEvent) -> i32 {
        unsafe {
            let m = &event.m;

            if KEYC_IS_MOUSE(event.key) {
                if self.geo.dragging != Dragging::Off {
                    self.handle_drag(m);
                    self.remember_mouse(m);
                    return 0;
                }
                if !self.geo.contains(m.report.x, m.report.y) {
                    return 0;
                }
                let border = self.geo.border_at(m.report.x, m.report.y);
                if (m.report.b & MOUSE_MASK_MODIFIERS) == 0
                    && MOUSE_BUTTONS(m.report.b) == MOUSE_BUTTON_3
                    && (border == Border::Left || border == Border::Top)
                {
                    self.remember_mouse(m);
                    return 0;
                }
                // A drag on the border starts only with a button pressed
                // there, not one held since before (3.8).
                if ((m.report.b & MOUSE_MASK_MODIFIERS) == MOUSE_MASK_META)
                    || (border != Border::None && !MOUSE_DRAG(m.report.lb))
                {
                    if !MOUSE_DRAG(m.report.b) {
                        self.remember_mouse(m);
                        return 0;
                    }
                    let kind = match MOUSE_BUTTONS(m.report.lb) {
                        MOUSE_BUTTON_1 => Dragging::Move,
                        MOUSE_BUTTON_3 => Dragging::Size,
                        _ => self.geo.dragging,
                    };
                    self.geo.start_drag(kind, m.report.lx, m.report.ly);
                    self.remember_mouse(m);
                    return 0;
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
                    let Some(buf) = input_key_get_mouse(&self.s.borrow(), m, px, py) else {
                        return 0;
                    };
                    job_write(job, &buf);
                    return 0;
                }
                let s = self.s.borrow();
                job_with_output(job, |out| input_key(&s, out, event.key));
                job_arm_write(job);
            }
            0
        }
    }
}

/// Applies `option` of `o` expanded with `ft` to `gc` and the colours of
/// `style` over it, without attributes.
///
/// # Safety
/// `gc` must be valid, `o` valid options.
unsafe fn popup_apply_style(
    gc: &mut GridCell,
    o: *mut Options,
    option: &str,
    ft: &FormatTree,
    style: Option<&CStr>,
) {
    unsafe {
        style_apply(gc, o, option, Some(ft));
        if let Some(style) = style {
            style_take_colours(gc, &GRID_DEFAULT_CELL, style.to_bytes());
        }
        gc.attr = GridAttr::empty();
    }
}


/// Draws the popup `pd` on client `c` (`popup_draw_cb`). Nothing lies
/// over it, so it is drawn whole. The popup is borrowed only to make
/// what is drawn, not while the terminal is written.
///
/// # Safety
/// `c` must be a valid client with the popup on it.
pub unsafe fn popup_draw(pd: &RefCell<PopupData>, c: ClientId) {
    unsafe {
        let (drawn, (px, py), defaults, palette) = pd.borrow_mut().render();
        let palette = palette.borrow();
        let (sx, sy) = (drawn.size_x(), drawn.size_y());
        for i in 0..sy {
            let line = TtyLine { px: 0, py: i, nx: sx, atx: px, aty: py + i };
            tty_draw_line_cut(c, None, &drawn, line, &tty_style_of(&drawn, &defaults, Some(&palette)));
        }
    }
}

/// Closes the popup, which its client no longer has: its owner is told
/// the status and a waiting command continued, and its program is
/// stopped (`popup_free_cb`). The popup is not borrowed while the owner
/// is told.
///
/// # Safety
/// The popup's program must be valid.
pub unsafe fn popup_free_cb(pd: &RefCell<PopupData>) {
    unsafe {
        let (done, status) = {
            let mut pd = pd.borrow_mut();
            (pd.done.take(), pd.status)
        };
        if let Some(done) = done {
            done(status);
        }
        if let Some(job) = pd.borrow_mut().job.take() {
            job_free(job);
        }
    }
}

/// The popup that runs `job`, found again from the overlay of its client
/// `cid`. None once the client or its popup has gone, or when the
/// client's popup runs another job.
fn popup_of_job(cid: ClientId, job: JobId) -> Option<Rc<RefCell<PopupData>>> {
    crate::overlay::client_popup(cid).filter(|pd| pd.borrow().job == Some(job))
}

pub unsafe fn popup_job_update_cb(cid: ClientId, job: JobId) {
    let Some(pd) = popup_of_job(cid, job) else {
        return;
    };
    if job_with_input(job, |evb| evb.is_empty()).unwrap_or(true) {
        return;
    }

    // The screen and the palette are held, the popup is not: what
    // the parser draws reads the popup. The parser is out of the
    // popup while it runs.
    let (s, palette, ictx) = {
        let mut pd = pd.borrow_mut();
        (Rc::clone(&pd.s), Rc::clone(&pd.palette), pd.ictx.take())
    };
    let Some(mut ictx) = ictx else {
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
    ictx.parse_screen(&mut s.borrow_mut(), WriteTarget::Popup(cid), Some(&mut answers), Some(&palette), &data);
    pd.borrow_mut().ictx = Some(ictx);
    job_with_output(job, |out| out.add(answers.as_slice()));
    // The program's queries are answered into the job's output.
    job_arm_write(job);
}

pub unsafe fn popup_job_complete_cb(cid: ClientId, job: JobId) {
    unsafe {
        let Some(pd) = popup_of_job(cid, job) else {
            return;
        };
        let status = job_get_status(job);

        let close = {
            let mut pd = pd.borrow_mut();
            pd.status = if WIFEXITED(status) {
                WEXITSTATUS(status)
            } else if WIFSIGNALED(status) {
                WTERMSIG(status)
            } else {
                0
            };
            pd.job = None;

            pd.flags.intersects(PopupFlag::POPUP_CLOSEEXIT)
                || (pd.flags.intersects(PopupFlag::POPUP_CLOSEEXITZERO) && pd.status == 0)
        };
        // Closed with the popup let go: its owner is told then.
        if close {
            server_client_clear_overlay(cid);
        }
    }
}

/// Changes the popup open on client `c` (`popup_modify`, display-popup
/// on an open popup in 3.8): the title, the styles and the border lines
/// where given, and the flags if Some. A border that comes or goes
/// changes the size of the screen and the program inside.
///
/// # Safety
/// The popup's program must be valid.
pub unsafe fn popup_modify(
    c: &mut Client,
    title: Option<&CStr>,
    style: Option<&CStr>,
    border_style: Option<&CStr>,
    lines: BoxLines,
    flags: Option<PopupFlag>,
) {
    unsafe {
        let Some(ClientOverlay::Popup(pd)) = c.overlay.as_ref() else {
            debug_assert!(false, "popup_modify without a popup");
            return;
        };
        let pd = Rc::clone(pd);
        let mut pd = pd.borrow_mut();

        if let Some(title) = title {
            pd.title = Some(title.to_owned());
        }
        // Applied now as C does, and again at the next draw.
        let apply = |gc: &mut GridCell, style: &CStr| {
            let start = *gc;
            style_take_colours(gc, &start, style.to_bytes());
        };
        if let Some(border_style) = border_style {
            pd.border_style = Some(border_style.to_owned());
            apply(&mut pd.border_cell, border_style);
        }
        if let Some(style) = style {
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
                pd.s.borrow_mut().resize(jx, jy, true);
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
        drop(pd);
        // The terminal is resized once the popup is done with, as the
        // resize may reach it again.
        if lines != BoxLines::Default {
            c.with_tty(tty_resize);
        }

        server_redraw_client(c);
    }
}

/// A popup to open with [`popup_display`]: where and how big, how it
/// looks and the program it runs.
pub struct PopupDisplay<'a> {
    pub flags: PopupFlag,
    pub lines: BoxLines,
    /// The top-left corner on the client's terminal.
    pub at: (u32, u32),
    /// The size with its border.
    pub size: (u32, u32),
    pub title: Option<&'a CStr>,
    pub style: Option<&'a CStr>,
    pub border_style: Option<&'a CStr>,
    /// A command for the shell, else `argv` is run.
    pub shellcmd: Option<&'a CStr>,
    pub argv: &'a [CString],
    pub env: Option<&'a Environ>,
    pub cwd: Option<&'a CStr>,
}

/// Opens `popup` on client `cid` for session `s`, with `done` to run when
/// it closes. Returns 0, or -1 when the client has gone, the popup does
/// not fit or its program does not start.
pub unsafe fn popup_display(cid: ClientId, s: Option<SessionId>, popup: PopupDisplay<'_>, done: Option<PopupDone>) -> i32 {
    unsafe {
        let Some((client_session, size)) = with_client(cid, |c| (client_session(c), c.tty_size())) else {
            return -1;
        };
        let PopupDisplay {
            flags,
            mut lines,
            at: (px, py),
            size: (sx, sy),
            title,
            style,
            border_style,
            shellcmd,
            argv,
            env,
            cwd,
        } = popup;
        let style_session = s.or(client_session);
        let o = window_options(winlink_window_id(session_curw_id(style_session)));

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

        if size.sx < sx || size.sy < sy {
            return -1;
        }

        let mut border_cell = GRID_DEFAULT_CELL;
        style_apply(&mut border_cell, o, "popup-border-style", None);
        if let Some(text) = border_style {
            style_take_colours(&mut border_cell, &GRID_DEFAULT_CELL, text.to_bytes());
        }
        border_cell.attr = GridAttr::empty();

        let mut defaults = GRID_DEFAULT_CELL;
        style_apply(&mut defaults, o, "popup-style", None);
        if let Some(text) = style {
            style_take_colours(&mut defaults, &GRID_DEFAULT_CELL, text.to_bytes());
        }
        defaults.attr = GridAttr::empty();

        let mut palette = colour_palette_init();
        colour_palette_from_option(Some(&mut palette), GLOBAL_W_OPTIONS);

        let mut screen = Screen::new(jx, jy, 0);
        screen_set_default_cursor(&mut screen, GLOBAL_W_OPTIONS);
        let mut pd = PopupData {
            c: cid,
            done,
            flags,
            title: title.map(CStr::to_owned),
            style: style.map(CStr::to_owned),
            border_style: border_style.map(CStr::to_owned),
            border_cell,
            border_lines: lines,
            s: Rc::new(RefCell::new(screen)),
            defaults,
            palette: Rc::new(RefCell::new(palette)),
            job: None,
            ictx: None,
            status: 128 + SIGHUP,
            geo: PopupGeometry::new(px, py, sx, sy, lines != BoxLines::None),
            lx: 0,
            ly: 0,
            lb: 0,
        };
        // The job's callbacks find the popup again from its client's
        // overlay, by the client's ID.

        pd.job = job_run(
            shellcmd,
            argv,
            env,
            s,
            cwd,
            Some(Box::new(move |job| popup_job_update_cb(cid, job))),
            Some(Box::new(move |job| popup_job_complete_cb(cid, job))),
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
            return -1;
        }
        pd.ictx = Some(InputCtx::new(Some(cid)));

        server_client_set_overlay(cid, 0, ClientOverlay::Popup(Rc::new(RefCell::new(pd))));
        0
    }
}
