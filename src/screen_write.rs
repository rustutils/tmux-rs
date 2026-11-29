// Copyright (c) 2007 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use std::time::Duration;

use crate::options_::options_get_number_;
use crate::pane_terminal::PaneGeometry;
use crate::format_draw_::format_drawer;
use crate::screen_writer::{
    ImageOp, ScreenWriter, TtyCmd, TtyPos, WriterSink, WriterState, make_collect_list, text_width,
};
use crate::*;


/// Offset timer callback: updates window scroll offset for all TTYs.
unsafe fn screen_write_offset_timer_fire(wid: WindowId) {
    unsafe {
        let Some(w) = window_from_id(wid) else { return };
        tty_update_window_offset(w);
    }
}

/// The sink of a `screen_write_ctx`: what `screen_write_initctx` and
/// `tty_write` did, for a pane, a callback (popups, copy mode) or neither.
/// It holds IDs and the callback, never the screen, which it gets
/// read-only with each command.
#[derive(Copy, Clone)]
pub(crate) struct CtxSink {
    wp: Option<PaneId>,
    geo: Option<PaneGeometry>,
    init_ctx_cb: screen_write_init_ctx_cb,
    arg: *mut c_void,
    /// The image `screen_write_sixelimage` is writing, which the sink
    /// owns until it is stored in the screen. Null otherwise.
    #[cfg(feature = "sixel")]
    image: *mut sixel_image,
}

impl CtxSink {
    /// The sink for `ctx`.
    ///
    /// # Safety
    ///
    /// `ctx` must be valid. Its callback and argument must be valid while
    /// the sink is used.
    unsafe fn of(ctx: *const screen_write_ctx) -> Self {
        unsafe {
            Self {
                wp: (*ctx).wp,
                geo: (*ctx).geo,
                init_ctx_cb: (*ctx).init_ctx_cb,
                arg: (*ctx).arg,
                #[cfg(feature = "sixel")]
                image: null_mut(),
            }
        }
    }

    /// The pane, or null.
    fn pane(&self) -> *mut window_pane {
        // SAFETY: a lookup in the pane registry, null when gone.
        unsafe { pane_ptr_from_id(self.wp) }
    }

    /// A number option of the pane, None without a pane.
    fn pane_option(&self, name: &str) -> Option<i64> {
        let wp = self.pane();
        // SAFETY: the pane is registered, so its options are valid.
        (!wp.is_null()).then(|| unsafe { options_get_number_((*wp).options, name) })
    }

    /// Fills `ttyctx` for a command at `pos` on `s`, as
    /// `screen_write_initctx` did, without the synchronized update.
    ///
    /// # Safety
    ///
    /// `ttyctx` must be valid for writes. `s` must stay valid and
    /// unchanged while `ttyctx` is used (the tty side reads it).
    unsafe fn fill(&self, pos: &TtyPos, ttyctx: *mut tty_ctx, s: *const screen) {
        unsafe {
            memset0(ttyctx);

            (*ttyctx).s = s.cast_mut();
            (*ttyctx).sx = pos.sx;
            (*ttyctx).sy = pos.sy;

            (*ttyctx).ocx = pos.ocx;
            (*ttyctx).ocy = pos.ocy;
            (*ttyctx).orlower = pos.orlower;
            (*ttyctx).orupper = pos.orupper;

            memcpy__(&raw mut (*ttyctx).defaults, &raw const GRID_DEFAULT_CELL);
            if let Some(init_ctx_cb) = self.init_ctx_cb {
                init_ctx_cb(self.arg, ttyctx);
                if !(*ttyctx).palette.is_null() {
                    if (*ttyctx).defaults.fg == 8 {
                        (*ttyctx).defaults.fg = (*(*ttyctx).palette).fg;
                    }
                    if (*ttyctx).defaults.bg == 8 {
                        (*ttyctx).defaults.bg = (*(*ttyctx).palette).bg;
                    }
                }
            } else {
                (*ttyctx).redraw_cb = Some(screen_write_redraw_cb);
                let wp = self.pane();
                if !wp.is_null() {
                    tty_default_colours(&raw mut (*ttyctx).defaults, wp);
                    (*ttyctx).palette = &raw mut (*wp).term.palette;
                    (*ttyctx).set_client_cb = Some(screen_write_set_client_cb);
                    (*ttyctx).arg = wp.cast();
                    // The pane's offset, which screen_write_set_client_cb
                    // uses for every client: from the view the writer
                    // was started with, or from the pane.
                    let geo = self.geo.unwrap_or_else(|| PaneGeometry {
                        xoff: (*wp).xoff,
                        yoff: (*wp).yoff,
                        sx: (*wp).sx,
                        sy: (*wp).sy,
                    });
                    debug_assert_eq!((geo.xoff, geo.yoff), ((*wp).xoff, (*wp).yoff));
                    (*ttyctx).rxoff = geo.xoff;
                    (*ttyctx).ryoff = geo.yoff;
                }
            }
        }
    }

    /// Starts the synchronized update in a filled `ttyctx`.
    ///
    /// # Safety
    ///
    /// As for [`CtxSink::fill`], and `ttyctx` must have been filled.
    unsafe fn sync(&self, ttyctx: *mut tty_ctx, sync: bool) {
        unsafe {
            // For the active pane or for an overlay (no pane), we want to
            // only use synchronized updates if requested (commands that
            // move the cursor); for other panes, always use it, since the
            // cursor will have to move.
            let wp = self.pane();
            let flags = if wp.is_null() {
                let mut flags = tty_ctx_flags::OVERLAY_SYNC;
                flags.set(tty_ctx_flags::SYNC, sync);
                flags
            } else if sync
                || wp != window_active_pane(window_pane_window(wp))
                || !std::ptr::eq((*wp).screen, &raw const (*wp).term.base)
            {
                tty_ctx_flags::SYNC
            } else {
                tty_ctx_flags::empty()
            };
            (*ttyctx).flags |= flags;
            tty_write(tty_cmd_syncstart, ttyctx);
        }
    }
}

impl WriterSink for CtxSink {
    fn sync_start(&mut self, pos: &TtyPos, sync: bool, s: &screen) {
        // SAFETY: tty_ctx is plain data that C memsets. The context is local, the screen borrowed for the call,
        // and the pane and callback argument valid as `CtxSink::of` asks.
        unsafe {
            let mut ttyctx: tty_ctx = zeroed();
            self.fill(pos, &raw mut ttyctx, s);
            self.sync(&raw mut ttyctx, sync);
        }
    }

    fn write(&mut self, pos: &TtyPos, cmd: TtyCmd<'_>, s: &screen) {
        // SAFETY: as in sync_start. The cell and data pointers point into
        // `cmd`, which outlives the call. The tty side only reads the
        // screen, and only through ttyctx.s.
        unsafe {
            let mut ttyctx: tty_ctx = zeroed();
            let t = &raw mut ttyctx;
            self.fill(pos, t, s);
            let cmdfn: unsafe fn(*mut tty, *const tty_ctx) = match cmd {
                TtyCmd::Cell { cell, invalidate } => {
                    (*t).cell = cell;
                    (*t)
                        .flags
                        .set(tty_ctx_flags::CELL_INVALIDATE, invalidate);
                    tty_cmd_cell
                }
                TtyCmd::Cells {
                    cell,
                    wrapped,
                    data,
                } => {
                    (*t).cell = cell;
                    (*t).flags.set(tty_ctx_flags::WRAPPED, wrapped);
                    (*t).ptr = data.as_ptr().cast_mut().cast();
                    (*t).num = data.len() as u32;
                    tty_cmd_cells
                }
                TtyCmd::ClearCharacter { bg, n } => {
                    (*t).bg = bg;
                    (*t).num = n;
                    tty_cmd_clearcharacter
                }
                TtyCmd::ScrollUp { bg, n } => {
                    (*t).bg = bg;
                    (*t).num = n;
                    tty_cmd_scrollup
                }
                TtyCmd::ClearEndOfScreen { bg } => {
                    (*t).bg = bg;
                    tty_cmd_clearendofscreen
                }
                TtyCmd::ClearStartOfScreen { bg } => {
                    (*t).bg = bg;
                    tty_cmd_clearstartofscreen
                }
                TtyCmd::ClearScreen { bg } => {
                    (*t).bg = bg;
                    tty_cmd_clearscreen
                }
                TtyCmd::InsertCharacter { bg, n } => {
                    (*t).bg = bg;
                    (*t).num = n;
                    tty_cmd_insertcharacter
                }
                TtyCmd::DeleteCharacter { bg, n } => {
                    (*t).bg = bg;
                    (*t).num = n;
                    tty_cmd_deletecharacter
                }
                TtyCmd::InsertLine { bg, n } => {
                    (*t).bg = bg;
                    (*t).num = n;
                    tty_cmd_insertline
                }
                TtyCmd::DeleteLine { bg, n } => {
                    (*t).bg = bg;
                    (*t).num = n;
                    tty_cmd_deleteline
                }
                TtyCmd::ReverseIndex { bg } => {
                    (*t).bg = bg;
                    tty_cmd_reverseindex
                }
                TtyCmd::ScrollDown { bg, n } => {
                    (*t).bg = bg;
                    (*t).num = n;
                    tty_cmd_scrolldown
                }
                TtyCmd::AlignmentTest => tty_cmd_alignmenttest,
                TtyCmd::SetSelection { flags, data } => {
                    (*t).ptr = data.as_ptr().cast_mut().cast();
                    (*t).ptr2 = flags.as_ptr().cast_mut().cast();
                    (*t).num = data.len() as u32;
                    tty_cmd_setselection
                }
                TtyCmd::RedrawLine { n } => {
                    (*t).num = n;
                    tty_cmd_redrawline
                }
                TtyCmd::RawString {
                    data,
                    allow_invisible_panes,
                } => {
                    (*t).ptr = data.as_ptr().cast_mut().cast();
                    (*t).num = data.len() as u32;
                    (*t)
                        .flags
                        .set(tty_ctx_flags::INVISIBLE_PANES, allow_invisible_panes);
                    tty_cmd_rawstring
                }
            };
            tty_write(cmdfn, t);
        }
    }

    fn cursor_moved(&mut self) {
        let wp = self.pane();
        if wp.is_null() {
            return;
        }
        // SAFETY: the pane is registered, so its window is valid.
        unsafe {
            let w = window_pane_window(wp);
            if (*w).offset_timer.is_none() {
                let wid = WindowId((*w).id);
                (*w).offset_timer = timer_add(
                    Duration::from_micros(10000),
                    Box::new(move || screen_write_offset_timer_fire(wid)),
                );
            }
        }
    }

    fn redraw(&mut self) {
        let wp = self.pane();
        if !wp.is_null() {
            // SAFETY: the pane is registered. Its flags are not part of
            // the screen the writer holds.
            unsafe { (*wp).flags |= window_pane_flags::PANE_REDRAW };
        }
    }

    fn has_pane(&self) -> bool {
        !self.pane().is_null()
    }

    fn draw_stopped(&mut self) -> bool {
        let wp = self.pane();
        if wp.is_null() {
            return false;
        }
        // SAFETY: the pane is registered. Its flags are not part of the
        // screen the writer holds.
        let flags = unsafe { (*wp).flags };
        flags.intersects(window_pane_flags::PANE_REDRAW | window_pane_flags::PANE_DROP)
    }

    fn mark_dirty(&mut self, y: u32, ny: u32, sy: u32) {
        let wp = self.pane();
        if !wp.is_null() {
            // SAFETY: the pane is registered. Its dirty lines are next
            // to the screen the writer holds, not part of it.
            unsafe { (*wp).term.sync_dirty.mark(y, ny, sy) };
        }
    }

    fn full_redraw(&mut self, pos: &TtyPos, s: &screen) {
        // SAFETY: as in sync_start. The callback is the pane's or the one
        // the popup or mode set with its argument.
        unsafe {
            let mut ttyctx: tty_ctx = zeroed();
            self.fill(pos, &raw mut ttyctx, s);
            if let Some(redraw_cb) = ttyctx.redraw_cb {
                redraw_cb(&raw const ttyctx);
            }
        }
    }

    fn alternate_screen(&mut self) -> bool {
        self.pane_option("alternate-screen").is_none_or(|v| v != 0)
    }

    fn alternate(
        &mut self,
        s: &mut screen,
        on: bool,
        gc: Option<&mut GridCell>,
        cursor: bool,
    ) -> bool {
        let gc: *mut GridCell = gc.map_or(null_mut(), std::ptr::from_mut);
        // SAFETY: the screen is borrowed mutably for the call and the
        // cell is null or valid.
        unsafe {
            if on {
                screen_alternate_on(s, gc, i32::from(cursor))
            } else {
                screen_alternate_off(s, gc, i32::from(cursor))
            }
        }
    }

    #[cfg_attr(not(feature = "sixel"), expect(unused_variables))]
    fn image(&mut self, s: &mut screen, op: ImageOp) -> bool {
        #[cfg(feature = "sixel")]
        // SAFETY: the screen is borrowed mutably for the call, and its
        // images are owned by it and the global image list.
        unsafe {
            use crate::image_::{image_check_area, image_check_line, image_free_all, image_scroll_up};
            let sp: *mut screen = s;
            match op {
                ImageOp::CheckLine { py, ny } => image_check_line(sp, py, ny),
                ImageOp::CheckArea { px, py, nx, ny } => image_check_area(sp, px, py, nx, ny),
                ImageOp::ScrollUp { lines } => image_scroll_up(sp, lines),
                ImageOp::FreeAll => image_free_all(sp),
            }
        }
        #[cfg(not(feature = "sixel"))]
        false
    }

    #[cfg(feature = "sixel")]
    fn image_size(&mut self) -> Option<(u32, u32)> {
        // SAFETY: the image is null or the valid one the sink owns.
        unsafe { self.image.as_ref() }.map(crate::image_sixel::sixel_size_in_cells)
    }

    #[cfg(feature = "sixel")]
    fn image_crop(&mut self, oy: u32, sx: u32, sy: u32) -> Option<(u32, u32)> {
        use crate::image_sixel::{sixel_free, sixel_scale};
        if self.image.is_null() {
            return None;
        }
        // SAFETY: the sink owns the image. The scaled copy replaces it,
        // and may be null when the image cannot be scaled.
        unsafe {
            let new = sixel_scale(self.image, 0, 0, 0, oy, sx, sy, 1);
            sixel_free(self.image);
            self.image = new;
        }
        self.image_size()
    }

    #[cfg(feature = "sixel")]
    fn write_image(&mut self, pos: &TtyPos, s: &mut screen) {
        if self.image.is_null() {
            return;
        }
        // SAFETY: as in write. The screen takes the image over, and the
        // tty side reads the stored image during the call.
        unsafe {
            let mut ttyctx: tty_ctx = zeroed();
            self.fill(pos, &raw mut ttyctx, s);
            ttyctx.ptr = crate::image_::image_store(s, self.image).cast();
            self.image = null_mut();
            tty_write(crate::tty_::tty_cmd_sixelimage, &raw mut ttyctx);
        }
    }

    fn vs_always_wide(&mut self) -> bool {
        crate::format_draw_::variation_selector_always_wide()
    }

    fn scroll_on_clear(&mut self) -> bool {
        self.pane_option("scroll-on-clear").is_some_and(|v| v != 0)
    }

    fn now(&self) -> i64 {
        // SAFETY: the server's clock, set by the event loop, which does
        // not run while a writer does.
        unsafe { CURRENT_TIME }
    }
}

/// Puts the test process in a UTF-8 locale, which decoding characters
/// (mbtowc) needs. The server does this when it starts.
#[cfg(test)]
pub(crate) fn test_utf8_locale() {
    use crate::libc::{LC_CTYPE, setlocale};
    // SAFETY: setlocale is called with valid C strings. Each test runs
    // in its own process under nextest, and setting the same locale
    // again from another thread changes nothing.
    unsafe {
        if setlocale(LC_CTYPE, c!("C.UTF-8")).is_null() {
            setlocale(LC_CTYPE, c!("en_US.UTF-8"));
        }
    }
}

/// Runs `f` with a writer for `ctx`, for one call from C-shaped code.
///
/// # Safety
///
/// `ctx` must be set up by a `screen_write_start` function, and its screen
/// valid and not used through another pointer while `f` runs.
#[inline]
pub(crate) unsafe fn with_writer<R>(
    ctx: *mut screen_write_ctx,
    f: impl FnOnce(&mut ScreenWriter<'_, CtxSink>) -> R,
) -> R {
    unsafe {
        let mut sink = CtxSink::of(ctx);
        let mut w = ScreenWriter::new(&mut *(*ctx).s, &mut (*ctx).state, &mut sink);
        f(&mut w)
    }
}


/// Do a full redraw.
unsafe fn screen_write_redraw_cb(ttyctx: *const tty_ctx) {
    unsafe {
        let wp: *mut window_pane = (*ttyctx).arg.cast();

        if !wp.is_null() {
            (*wp).flags |= window_pane_flags::PANE_REDRAW;
        }
    }
}

/// Update context for client.
unsafe fn screen_write_set_client_cb(ttyctx: *mut tty_ctx, c: *mut client) -> i32 {
    unsafe {
        let wp: *mut window_pane = (*ttyctx).arg.cast();

        if (*ttyctx).flags.contains(tty_ctx_flags::INVISIBLE_PANES) {
            if session_has(client_get_session(c), &*window_pane_window(wp)) {
                return 1;
            }
            return 0;
        }

        if winlink_window((*client_get_session(c)).curw_id()) != window_pane_window(wp) {
            return 0;
        }
        if pane_layout_cell(wp).is_null() {
            return 0;
        }

        if (*wp)
            .flags
            .intersects(window_pane_flags::PANE_REDRAW | window_pane_flags::PANE_DROP)
        {
            return -1;
        }
        if (*c).flags.intersects(client_flag::REDRAWWINDOW) {
            // Redraw is already deferred to redraw the window, which will
            // redraw this pane too.
            // log_debug("%s: adding %%%u to deferred redraw", __func__, (*wp).id);
            (*wp).flags |= window_pane_flags::PANE_REDRAW;
            return -1;
        }

        let bigger = tty_window_offset(
            &raw mut (*c).tty,
            &raw mut (*ttyctx).wox,
            &raw mut (*ttyctx).woy,
            &raw mut (*ttyctx).wsx,
            &raw mut (*ttyctx).wsy,
        );
        (*ttyctx)
            .flags
            .set(tty_ctx_flags::WINDOW_BIGGER, bigger != 0);

        // The pane's offset was filled in with the context.
        (*ttyctx).xoff = (*ttyctx).rxoff;
        (*ttyctx).yoff = (*ttyctx).ryoff;

        if status_at_line(c) == 0 {
            (*ttyctx).yoff += status_line_size(c);
        }

        1
    }
}


/// Make write list.
pub unsafe fn screen_write_make_list(s: *mut screen) {
    unsafe {
        (*s).write_list = Some(make_collect_list(screen_size_y(s)));
    }
}

/// Free write list.
pub unsafe fn screen_write_free_list(s: *mut screen) {
    unsafe {
        (*s).write_list = None;
    }
}

/// Set up for writing.
unsafe fn screen_write_init(ctx: *mut screen_write_ctx, s: *mut screen) {
    unsafe {
        memset0(ctx);

        (*ctx).s = s;

        if (*(*ctx).s).write_list.is_none() {
            screen_write_make_list((*ctx).s);
        }
        (*ctx).state = WriterState::new();
        (*ctx).geo = None;
    }
}

/// Initialize writing with a pane.
pub unsafe fn screen_write_start_pane(
    ctx: *mut screen_write_ctx,
    wp: *mut window_pane,
    mut s: *mut screen,
) {
    unsafe {
        if s.is_null() {
            s = (*wp).screen;
        }
        screen_write_init(ctx, s);
        (*ctx).wp = pane_id_from_ptr(wp);
    }
}

/// Initialize writing with a callback.
pub unsafe fn screen_write_start_callback(
    ctx: *mut screen_write_ctx,
    s: *mut screen,
    cb: screen_write_init_ctx_cb,
    arg: *mut c_void,
) {
    unsafe {
        screen_write_init(ctx, s);

        (*ctx).init_ctx_cb = cb;
        (*ctx).arg = arg;
    }
}

/// Initialize writing.
pub unsafe fn screen_write_start(ctx: *mut screen_write_ctx, s: *mut screen) {
    unsafe {
        screen_write_init(ctx, s);
    }
}

/// Finish writing.
pub unsafe fn screen_write_stop(ctx: *mut screen_write_ctx) {
    unsafe {
        with_writer(ctx, |w| {
            w.collect_end();
            w.collect_flush(false, "screen_write_stop");
        });
    }
}



macro_rules! screen_write_strlen {
   ($fmt:literal $(, $args:expr)* $(,)?) => {
        crate::screen_write::screen_write_strlen_(format_args!($fmt $(, $args)*))
    };
}
pub(crate) use screen_write_strlen;

macro_rules! screen_write_text {
   ($ctx:expr, $cx:expr, $width: expr, $lines: expr, $more: expr, $gcp: expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::screen_write::screen_write_text_($ctx, $cx, $width, $lines, $more, $gcp, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use screen_write_text;


/// Write simple string (no maximum length).
macro_rules! screen_write_puts {
   ($ctx:expr, $gcp:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::screen_write::screen_write_vnputs!($ctx, -1, $gcp, $fmt $(, $args)*);
   }
}
pub(crate) use screen_write_puts;

/// Write string with length limit (-1 for unlimited).
macro_rules! screen_write_nputs {
   ($ctx:expr, $maxlen:expr, $gcp:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::screen_write::screen_write_vnputs!($ctx, $maxlen, $gcp, $fmt $(, $args)*);
   }
}
pub(crate) use screen_write_nputs;

macro_rules! screen_write_vnputs {
   ($ctx:expr, $maxlen:expr, $gcp:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::screen_write::screen_write_vnputs_($ctx, $maxlen, $gcp, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use screen_write_vnputs;


















































// The operations of the safe writer (screen_writer.rs), under their C
// names for the C-shaped callers. Each builds a writer for the call.

/// Clear to end of line from cursor.
pub unsafe fn screen_write_clearendofline(ctx: *mut screen_write_ctx, bg: u32) {
    unsafe { with_writer(ctx, |w| w.clear_end_of_line(bg)) }
}

/// Move cursor to px,py. -1 keeps a coordinate.
pub unsafe fn screen_write_cursormove(ctx: *mut screen_write_ctx, px: i32, py: i32, origin: i32) {
    let opt = |v: i32| (v != -1).then_some(v as u32);
    unsafe { with_writer(ctx, |w| w.cursor_move(opt(px), opt(py), origin != 0)) }
}

/// Line feed.
pub unsafe fn screen_write_linefeed(ctx: *mut screen_write_ctx, wrapped: bool, bg: u32) {
    unsafe { with_writer(ctx, |w| w.linefeed(wrapped, bg)) }
}

/// Scroll up.
pub unsafe fn screen_write_scrollup(ctx: *mut screen_write_ctx, lines: u32, bg: u32) {
    unsafe { with_writer(ctx, |w| w.scroll_up(lines, bg)) }
}

/// Carriage return (cursor to start of line).
#[expect(
    clippy::redundant_closure_for_method_calls,
    reason = "the method needs one writer lifetime, the closure takes any"
)]
pub unsafe fn screen_write_carriagereturn(ctx: *mut screen_write_ctx) {
    unsafe { with_writer(ctx, |w| w.carriage_return()) }
}

/// Clear entire screen.
pub unsafe fn screen_write_clearscreen(ctx: *mut screen_write_ctx, bg: u32) {
    unsafe { with_writer(ctx, |w| w.clear_screen(bg)) }
}




/// Finish and store collected cells.
#[expect(
    clippy::redundant_closure_for_method_calls,
    reason = "the method needs one writer lifetime, the closure takes any"
)]
pub unsafe fn screen_write_collect_end(ctx: *mut screen_write_ctx) {
    unsafe { with_writer(ctx, |w| w.collect_end()) }
}

/// Write cell data, collecting if necessary.
pub unsafe fn screen_write_collect_add(ctx: *mut screen_write_ctx, gc: *const GridCell) {
    unsafe { with_writer(ctx, |w| w.collect_add(&*gc)) }
}

/// Write cell data.
pub unsafe fn screen_write_cell(ctx: *mut screen_write_ctx, gc: *const GridCell) {
    unsafe { with_writer(ctx, |w| w.cell(&*gc)) }
}

/// VT100 alignment test.
#[expect(
    clippy::redundant_closure_for_method_calls,
    reason = "the method needs one writer lifetime, the closure takes any"
)]
pub unsafe fn screen_write_alignmenttest(ctx: *mut screen_write_ctx) {
    unsafe { with_writer(ctx, |w| w.alignment_test()) }
}

/// Insert nx characters.
pub unsafe fn screen_write_insertcharacter(ctx: *mut screen_write_ctx, nx: u32, bg: u32) {
    unsafe { with_writer(ctx, |w| w.insert_character(nx, bg)) }
}

/// Delete nx characters.
pub unsafe fn screen_write_deletecharacter(ctx: *mut screen_write_ctx, nx: u32, bg: u32) {
    unsafe { with_writer(ctx, |w| w.delete_character(nx, bg)) }
}

/// Clear nx characters.
pub unsafe fn screen_write_clearcharacter(ctx: *mut screen_write_ctx, nx: u32, bg: u32) {
    unsafe { with_writer(ctx, |w| w.clear_character(nx, bg)) }
}

/// Insert ny lines.
pub unsafe fn screen_write_insertline(ctx: *mut screen_write_ctx, ny: u32, bg: u32) {
    unsafe { with_writer(ctx, |w| w.insert_line(ny, bg)) }
}

/// Delete ny lines.
pub unsafe fn screen_write_deleteline(ctx: *mut screen_write_ctx, ny: u32, bg: u32) {
    unsafe { with_writer(ctx, |w| w.delete_line(ny, bg)) }
}

/// Reverse index (up with scroll).
pub unsafe fn screen_write_reverseindex(ctx: *mut screen_write_ctx, bg: u32) {
    unsafe { with_writer(ctx, |w| w.reverse_index(bg)) }
}

/// Set scroll region.
pub unsafe fn screen_write_scrollregion(ctx: *mut screen_write_ctx, rupper: u32, rlower: u32) {
    unsafe { with_writer(ctx, |w| w.scroll_region(rupper, rlower)) }
}

/// Scroll down.
pub unsafe fn screen_write_scrolldown(ctx: *mut screen_write_ctx, lines: u32, bg: u32) {
    unsafe { with_writer(ctx, |w| w.scroll_down(lines, bg)) }
}

/// Force a full redraw.
#[expect(
    clippy::redundant_closure_for_method_calls,
    reason = "the method needs one writer lifetime, the closure takes any"
)]
pub unsafe fn screen_write_fullredraw(ctx: *mut screen_write_ctx) {
    unsafe { with_writer(ctx, |w| w.full_redraw()) }
}

/// Set a mode.
pub unsafe fn screen_write_mode_set(ctx: *mut screen_write_ctx, mode: mode_flag) {
    unsafe { with_writer(ctx, |w| w.mode_set(mode)) }
}

/// Clear a mode.
pub unsafe fn screen_write_mode_clear(ctx: *mut screen_write_ctx, mode: mode_flag) {
    unsafe { with_writer(ctx, |w| w.mode_clear(mode)) }
}

/// Turn alternate screen on. `gc` may be null.
pub unsafe fn screen_write_alternateon(ctx: *mut screen_write_ctx, gc: *mut GridCell, cursor: i32) {
    unsafe { with_writer(ctx, |w| w.alternate(true, gc.as_mut(), cursor != 0)) }
}

/// Turn alternate screen off. `gc` may be null.
pub unsafe fn screen_write_alternateoff(ctx: *mut screen_write_ctx, gc: *mut GridCell, cursor: i32) {
    unsafe { with_writer(ctx, |w| w.alternate(false, gc.as_mut(), cursor != 0)) }
}

/// Reset screen state.
pub unsafe fn screen_write_reset(ctx: *mut screen_write_ctx) {
    unsafe {
        let extended_keys = options_get_number_(GLOBAL_OPTIONS, "extended-keys") == 2;
        with_writer(ctx, |w| w.reset(extended_keys));
    }
}

/// Set external clipboard. `flags` is a C string naming the clipboard.
pub unsafe fn screen_write_setselection(
    ctx: *mut screen_write_ctx,
    flags: *const u8,
    str: *mut u8,
    len: u32,
) {
    unsafe {
        let flags = CStr::from_ptr(flags.cast());
        let data = std::slice::from_raw_parts(str, len as usize);
        with_writer(ctx, |w| w.set_selection(flags, data));
    }
}

/// Write unmodified string.
pub unsafe fn screen_write_rawstring(
    ctx: *mut screen_write_ctx,
    str: *mut u8,
    len: u32,
    allow_invisible_panes: i32,
) {
    unsafe {
        let data = std::slice::from_raw_parts(str, len as usize);
        with_writer(ctx, |w| w.raw_string(data, allow_invisible_panes != 0));
    }
}

/// A reference to an optional cell from C-shaped code.
///
/// # Safety
///
/// `gc` must be null or valid for `'a`.
unsafe fn cell_ref<'a>(gc: *const GridCell) -> Option<&'a GridCell> {
    unsafe { gc.as_ref() }
}

/// Write character.
pub unsafe fn screen_write_putc(ctx: *mut screen_write_ctx, gcp: *const GridCell, ch: u8) {
    unsafe { with_writer(ctx, |w| w.putc(&*gcp, ch)) }
}

/// Calculate string length.
pub fn screen_write_strlen_(args: std::fmt::Arguments) -> usize {
    text_width(args.to_string().as_bytes())
}

/// Write string wrapped over lines.
pub unsafe fn screen_write_text_(
    ctx: *mut screen_write_ctx,
    cx: u32,
    width: u32,
    lines: u32,
    more: i32,
    gcp: *const GridCell,
    args: std::fmt::Arguments,
) -> bool {
    let text = args.to_string();
    unsafe {
        with_writer(ctx, |w| {
            w.text(cx, width, lines, more != 0, &*gcp, text.as_bytes())
        })
    }
}

/// Write string with length limit (-1 for unlimited).
pub(crate) unsafe fn screen_write_vnputs_(
    ctx: *mut screen_write_ctx,
    maxlen: isize,
    gcp: *const GridCell,
    args: std::fmt::Arguments,
) {
    let text = args.to_string();
    unsafe { with_writer(ctx, |w| w.nputs(maxlen, &*gcp, text.as_bytes())) }
}

/// Copy from another screen but without the selection stuff. Assumes the
/// target region is already big enough. `src` must not be the screen
/// written to.
pub unsafe fn screen_write_fast_copy(
    ctx: *mut screen_write_ctx,
    src: *mut screen,
    px: u32,
    py: u32,
    nx: u32,
    ny: u32,
) {
    unsafe {
        debug_assert!(!std::ptr::eq(src, (*ctx).s));
        with_writer(ctx, |w| w.fast_copy(&*src, px, py, nx, ny));
    }
}

/// Write a preview version of a window. Assumes target area is big enough
/// and already cleared. `src` must not be the screen written to.
pub unsafe fn screen_write_preview(ctx: *mut screen_write_ctx, src: *mut screen, nx: u32, ny: u32) {
    unsafe {
        debug_assert!(!std::ptr::eq(src, (*ctx).s));
        with_writer(ctx, |w| w.preview(&*src, nx, ny));
    }
}

/// Draw a horizontal line on screen. `border_gc` may be null.
pub unsafe fn screen_write_hline(
    ctx: *mut screen_write_ctx,
    nx: u32,
    left: i32,
    right: i32,
    lines: box_lines,
    border_gc: *const GridCell,
) {
    unsafe {
        let border_gc = cell_ref(border_gc);
        with_writer(ctx, |w| w.hline(nx, left != 0, right != 0, lines, border_gc));
    }
}

/// Draw a vertical line on screen.
pub unsafe fn screen_write_vline(ctx: *mut screen_write_ctx, ny: u32, top: i32, bottom: i32) {
    unsafe { with_writer(ctx, |w| w.vline(ny, top != 0, bottom != 0)) }
}

/// Draw a menu on screen. `border_gc` may be null.
pub unsafe fn screen_write_menu(
    ctx: *mut screen_write_ctx,
    menu: *mut menu,
    choice: i32,
    lines: box_lines,
    menu_gc: *const GridCell,
    border_gc: *const GridCell,
    choice_gc: *const GridCell,
) {
    unsafe {
        let mut draw = format_drawer((*(*ctx).s).hyperlinks);
        let border_gc = cell_ref(border_gc);
        with_writer(ctx, |w| {
            w.menu(
                &*menu, choice, lines, &*menu_gc, border_gc, &*choice_gc, &mut draw,
            );
        });
    }
}

/// Draw a box on screen. `gcp` may be null.
pub unsafe fn screen_write_box(
    ctx: *mut screen_write_ctx,
    nx: u32,
    ny: u32,
    lines: box_lines,
    gcp: *const GridCell,
    title: Option<&str>,
) {
    unsafe {
        let mut draw = format_drawer((*(*ctx).s).hyperlinks);
        let gcp = cell_ref(gcp);
        with_writer(ctx, |w| w.draw_box(nx, ny, lines, gcp, title, &mut draw));
    }
}

/// Write a SIXEL image. The image is consumed.
#[cfg(feature = "sixel")]
pub(crate) unsafe fn screen_write_sixelimage(
    ctx: *mut screen_write_ctx,
    si: *mut sixel_image,
    bg: u32,
) {
    unsafe {
        let mut sink = CtxSink::of(ctx);
        sink.image = si;
        ScreenWriter::new(&mut *(*ctx).s, &mut (*ctx).state, &mut sink).sixel_image(bg);
        // Not written (a screen of one row): the image is still ours.
        if !sink.image.is_null() {
            crate::image_sixel::sixel_free(sink.image);
        }
    }
}

/// Starts synchronized output for a pane (DECSET 2026): its changes are
/// not drawn until the program ends the mode or a second has passed.
/// `wp` may be null.
pub unsafe fn screen_write_start_sync(wp: *mut window_pane) {
    unsafe {
        let Some(id) = pane_id_from_ptr(wp) else {
            return;
        };
        (*wp).term.start_sync();
        (*wp).sync_timer = timer_add(
            Duration::from_secs(1),
            // The pane is looked up by its ID when the timer fires, and
            // nothing is done when it is gone.
            Box::new(move || screen_write_stop_sync(pane_ptr_from_id(Some(id)))),
        );
        log_debug!("screen_write_start_sync: %{} started sync mode", (*wp).id);
    }
}

/// Ends synchronized output for a pane, if it is on, and draws the lines
/// that changed. Also what the timer does after a second. `wp` may be
/// null.
pub unsafe fn screen_write_stop_sync(wp: *mut window_pane) {
    unsafe {
        if wp.is_null() {
            return;
        }
        (*wp).sync_timer = None;
        let Some(lines) = (*wp).term.stop_sync() else {
            return;
        };
        log_debug!(
            "screen_write_stop_sync: %{} stopped sync mode, {} dirty lines",
            (*wp).id,
            lines.len()
        );

        let mut ctx: screen_write_ctx = zeroed();
        screen_write_start_pane(&raw mut ctx, wp, &raw mut (*wp).term.base);
        with_writer(&raw mut ctx, |w| w.redraw_lines(&lines));
        screen_write_stop(&raw mut ctx);
    }
}

/// Ends synchronized output from the pane's own writer (DECRST 2026):
/// what is collected is marked dirty first.
pub unsafe fn screen_write_end_sync(ctx: *mut screen_write_ctx) {
    unsafe {
        let wp = pane_ptr_from_id((*ctx).wp);
        if wp.is_null() {
            return;
        }
        if (*wp).term.base.mode.intersects(mode_flag::MODE_SYNC) {
            with_writer(ctx, |w| w.collect_flush(false, "screen_write_end_sync"));
        }
        screen_write_stop_sync(wp);
    }
}
