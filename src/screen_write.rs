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
use std::ffi::CStr;
use std::time::Duration;

use tmux_event::timer_add;
use tmux_grid::{GRID_DEFAULT_CELL, GridCell};

use crate::format_draw::format_drawer;
use crate::image_sixel::SixelImage;
use crate::menu::Menu;
use crate::options::options_get_number_;
use crate::pane_terminal::PaneGeometry;
use crate::screen_writer::{ImageOp, ScreenWriter, TtyCmd, TtyPos, WriterSink, make_collect_list};
use crate::server::CURRENT_TIME;
use crate::tmux::GLOBAL_OPTIONS;
use crate::tty::{tty_target_redraw, tty_update_window_offset, tty_write, tty_write_sync};
use crate::window::{
    pane_id_from_ptr, pane_ptr_from_id, window_active_pane, window_from_id, window_geometry,
    window_pane_window,
};
use crate::window_visible::{PaneFrame, VisibleRanges, WindowGeometry};
use crate::{
    BoxLines, PaneId, Screen, ScreenWriteCtx, WindowId, WindowPane, WindowPaneFlags, WriteTarget,
    screen_size_y,
};

/// Offset timer callback: updates window scroll offset for all TTYs.
unsafe fn screen_write_offset_timer_fire(wid: WindowId) {
    unsafe {
        let Some(w) = window_from_id(wid) else { return };
        tty_update_window_offset(w);
    }
}

/// The sink of a `screen_write_ctx`: what `screen_write_initctx` and
/// `tty_write` did, for a pane, a popup or a screen that no terminal
/// shows. It holds the target, never the screen, which it gets
/// read-only with each command.
pub(crate) struct CtxSink {
    /// What the screen is drawn on.
    target: WriteTarget,
    /// The target's pane, if it is one.
    wp: Option<PaneId>,
    geo: Option<PaneGeometry>,
    /// The geometry of the pane's window, read when the writer first
    /// asks what the pane may draw on.
    window: Option<WindowGeometry>,
    /// The image `screen_write_sixelimage` is writing, until it is
    /// stored in the screen.
    #[cfg(feature = "sixel")]
    image: Option<Box<SixelImage>>,
}

impl CtxSink {
    /// The sink for `ctx`.
    ///
    /// # Safety
    ///
    /// `ctx` must be valid.
    unsafe fn of(ctx: *const ScreenWriteCtx) -> Self {
        unsafe { Self::new((*ctx).target, (*ctx).geo) }
    }

    /// The sink for a screen drawn on `target`, for a safe core that
    /// makes its own writer (copy mode). `WriteTarget::None` is a screen
    /// that no terminal shows: only the screen changes. `geo` is the
    /// pane's geometry when the caller has it, as in `screen_write_ctx`.
    pub(crate) fn new(target: WriteTarget, geo: Option<PaneGeometry>) -> Self {
        Self {
            target,
            wp: target.pane(),
            geo,
            window: None,
            #[cfg(feature = "sixel")]
            image: None,
        }
    }

    /// The pane, or null.
    fn pane(&self) -> *mut WindowPane {
        // SAFETY: a lookup in the pane registry, null when gone.
        unsafe { pane_ptr_from_id(self.wp) }
    }

    /// The geometry of the pane's window, None without a pane.
    fn window(&mut self) -> Option<&WindowGeometry> {
        if self.window.is_none() {
            let wp = self.pane();
            if wp.is_null() {
                return None;
            }
            // SAFETY: the pane is registered and so is its window. Their
            // geometry is not part of the screen the writer holds.
            self.window = Some(unsafe { window_geometry(window_pane_window(wp)) });
        }
        self.window.as_ref()
    }

    /// A number option of the pane, None without a pane.
    fn pane_option(&self, name: &str) -> Option<i64> {
        let wp = self.pane();
        // SAFETY: the pane is registered, so its options are valid.
        (!wp.is_null()).then(|| unsafe { options_get_number_((*wp).options, name) })
    }

    /// Starts a synchronized update on the clients that show the
    /// target, where 3.8 does.
    ///
    /// # Safety
    ///
    /// The target must be valid, as [`CtxSink::of`] asks.
    unsafe fn sync(&self, pos: &TtyPos, sync: bool) {
        unsafe {
            // For the active pane or for an overlay (no pane), we want to
            // only use synchronized updates if requested (commands that
            // move the cursor); for other panes, always use it, since the
            // cursor will have to move.
            let wp = self.pane();
            let (overlay, sync) = if wp.is_null() {
                (true, sync)
            } else {
                (
                    false,
                    sync
                        || wp != window_active_pane(window_pane_window(wp))
                        || !std::ptr::eq((*wp).screen, &raw const (*wp).term.base),
                )
            };
            tty_write_sync(self.target, self.geo, pos, overlay, sync);
        }
    }
}

impl WriterSink for CtxSink {
    fn sync_start(&mut self, pos: &TtyPos, sync: bool, _s: &Screen) {
        // SAFETY: the target is valid as `CtxSink::of` asks.
        unsafe { self.sync(pos, sync) }
    }

    fn write(&mut self, pos: &TtyPos, cmd: TtyCmd<'_>, s: &Screen) {
        // SAFETY: the target is valid as `CtxSink::of` asks. The tty
        // side only reads the screen.
        unsafe { tty_write(self.target, self.geo, pos, &cmd, s) }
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
            unsafe { (*wp).flags |= WindowPaneFlags::PANE_REDRAW };
        }
    }

    fn has_pane(&self) -> bool {
        !self.pane().is_null()
    }

    fn frame(&mut self) -> Option<PaneFrame> {
        let id = self.wp?;
        self.window()?.frame(id.0)
    }

    fn visible_ranges(&mut self, px: i32, py: i32, width: u32, r: &mut VisibleRanges) {
        let id = self.wp.map(|id| id.0);
        match self.window() {
            Some(window) => window.visible_ranges(id, px, py, width, r),
            None => WindowGeometry::default().visible_ranges(None, px, py, width, r),
        }
    }

    fn obscured(&mut self) -> bool {
        let Some(id) = self.wp else {
            return false;
        };
        self.window().is_some_and(|w| w.pane_is_obscured(id.0))
    }

    fn draw_stopped(&mut self) -> bool {
        let wp = self.pane();
        if wp.is_null() {
            return false;
        }
        // SAFETY: the pane is registered. Its flags are not part of the
        // screen the writer holds.
        let flags = unsafe { (*wp).flags };
        flags.intersects(WindowPaneFlags::PANE_REDRAW | WindowPaneFlags::PANE_DROP)
    }

    fn mark_dirty(&mut self, y: u32, ny: u32, sy: u32) {
        let wp = self.pane();
        if !wp.is_null() {
            // SAFETY: the pane is registered. Its dirty lines are next
            // to the screen the writer holds, not part of it.
            unsafe { (*wp).term.sync_dirty.mark(y, ny, sy) };
        }
    }

    fn sync_end(&mut self, on: bool, sy: u32) -> Option<Vec<u32>> {
        let wp = self.pane();
        if wp.is_null() {
            return None;
        }
        // SAFETY: the pane is registered. Its timer and dirty lines are
        // next to the screen the writer holds, not part of it.
        unsafe {
            (*wp).sync_timer = None;
            if !on {
                return None;
            }
            let lines = (*wp).term.sync_dirty.take(sy);
            log_debug!(
                "screen_write_stop_sync: %{} stopped sync mode, {} dirty lines",
                (*wp).id,
                lines.as_ref().map_or(0, Vec::len)
            );
            lines
        }
    }

    fn full_redraw(&mut self, _pos: &TtyPos, _s: &Screen) {
        // SAFETY: the target is valid as `CtxSink::of` asks.
        unsafe { tty_target_redraw(self.target) }
    }

    fn alternate_screen(&mut self) -> bool {
        self.pane_option("alternate-screen").is_none_or(|v| v != 0)
    }

    fn alternate(
        &mut self,
        s: &mut Screen,
        on: bool,
        gc: Option<&mut GridCell>,
        cursor: bool,
    ) -> bool {
        if on {
            // The parser always passes its cell. Without one the default
            // cell is saved.
            let default = GRID_DEFAULT_CELL;
            s.alternate_on(gc.as_deref().unwrap_or(&default), cursor)
        } else {
            s.alternate_off(gc, cursor)
        }
    }

    #[cfg_attr(not(feature = "sixel"), expect(unused_variables))]
    fn image(&mut self, s: &mut Screen, op: ImageOp) -> bool {
        #[cfg(feature = "sixel")]
        {
            use crate::image::{image_check_area, image_check_line, image_free_all, image_scroll_up};
            match op {
                ImageOp::CheckLine { py, ny } => image_check_line(s, py, ny),
                ImageOp::CheckArea { px, py, nx, ny } => image_check_area(s, px, py, nx, ny),
                ImageOp::ScrollUp { lines } => image_scroll_up(s, lines),
                ImageOp::FreeAll => image_free_all(s),
            }
        }
        #[cfg(not(feature = "sixel"))]
        false
    }

    #[cfg(feature = "sixel")]
    fn image_size(&mut self) -> Option<(u32, u32)> {
        self.image.as_ref().map(|si| si.size_in_cells())
    }

    #[cfg(feature = "sixel")]
    fn image_crop(&mut self, oy: u32, sx: u32, sy: u32) -> Option<(u32, u32)> {
        self.image = self.image.take()?.scale(0, 0, 0, oy, sx, sy, true).map(Box::new);
        self.image_size()
    }

    #[cfg(feature = "sixel")]
    fn write_image(&mut self, pos: &TtyPos, s: &mut Screen) {
        let Some(si) = self.image.take() else {
            return;
        };
        let im = crate::image::image_store(s, si);
        // SAFETY: as in write.
        unsafe { crate::tty::tty_write_image(self.target, self.geo, pos, im) };
    }

    fn vs_always_wide(&mut self) -> bool {
        crate::format_draw::variation_selector_always_wide()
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
    use crate::c;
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
    ctx: *mut ScreenWriteCtx,
    f: impl FnOnce(&mut ScreenWriter<'_, CtxSink>) -> R,
) -> R {
    unsafe {
        let mut sink = CtxSink::of(ctx);
        let mut w = ScreenWriter::new(&mut *(*ctx).s, &mut (*ctx).state, &mut sink);
        f(&mut w)
    }
}

/// Make write list.
pub unsafe fn screen_write_make_list(s: *mut Screen) {
    unsafe {
        (*s).write_list = Some(make_collect_list(screen_size_y(s)));
    }
}

/// Set up for writing.
unsafe fn screen_write_init(ctx: *mut ScreenWriteCtx, s: *mut Screen) {
    unsafe {
        // The target is set by the caller after this, if there is one.
        ctx.write(ScreenWriteCtx {
            s,
            ..ScreenWriteCtx::new()
        });
        if (*s).write_list.is_none() {
            screen_write_make_list(s);
        }
    }
}

/// Initialize writing with a pane.
pub unsafe fn screen_write_start_pane(
    ctx: *mut ScreenWriteCtx,
    wp: *mut WindowPane,
    mut s: *mut Screen,
) {
    unsafe {
        if s.is_null() {
            s = (*wp).screen;
        }
        screen_write_init(ctx, s);
        (*ctx).target = pane_id_from_ptr(wp).map_or(WriteTarget::None, WriteTarget::Pane);
    }
}

/// Initialize writing on a target that is not a pane.
pub unsafe fn screen_write_start_target(ctx: *mut ScreenWriteCtx, s: *mut Screen, target: WriteTarget) {
    unsafe {
        screen_write_init(ctx, s);
        (*ctx).target = target;
    }
}

/// Initialize writing.
pub unsafe fn screen_write_start(ctx: *mut ScreenWriteCtx, s: *mut Screen) {
    unsafe {
        screen_write_init(ctx, s);
    }
}

/// Finish writing.
pub unsafe fn screen_write_stop(ctx: *mut ScreenWriteCtx) {
    unsafe {
        with_writer(ctx, |w| {
            w.collect_end();
            w.collect_flush(false, "screen_write_stop");
        });
    }
}


macro_rules! screen_write_text {
   ($ctx:expr, $cx:expr, $width: expr, $lines: expr, $more: expr, $gcp: expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::screen_write::screen_write_text_fmt($ctx, $cx, $width, $lines, $more, $gcp, format_args!($fmt $(, $args)*))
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
        crate::screen_write::screen_write_vnputs_fmt($ctx, $maxlen, $gcp, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use screen_write_vnputs;

// The operations of the safe writer (screen_writer.rs), under their C
// names for the C-shaped callers. Each builds a writer for the call.

/// Move cursor to px,py. -1 keeps a coordinate.
pub unsafe fn screen_write_cursormove(ctx: *mut ScreenWriteCtx, px: i32, py: i32, origin: i32) {
    let opt = |v: i32| (v != -1).then_some(v as u32);
    unsafe { with_writer(ctx, |w| w.cursor_move(opt(px), opt(py), origin != 0)) }
}

/// Line feed.
pub unsafe fn screen_write_linefeed(ctx: *mut ScreenWriteCtx, wrapped: bool, bg: u32) {
    unsafe { with_writer(ctx, |w| w.linefeed(wrapped, bg)) }
}

/// Clear entire screen.
pub unsafe fn screen_write_clearscreen(ctx: *mut ScreenWriteCtx, bg: u32) {
    unsafe { with_writer(ctx, |w| w.clear_screen(bg)) }
}

/// Clear to end of line from cursor.
pub unsafe fn screen_write_clearendofline(ctx: *mut ScreenWriteCtx, bg: u32) {
    unsafe { with_writer(ctx, |w| w.clear_end_of_line(bg)) }
}

/// Write cell data.
pub unsafe fn screen_write_cell(ctx: *mut ScreenWriteCtx, gc: *const GridCell) {
    unsafe { with_writer(ctx, |w| w.cell(&*gc)) }
}

/// Clear nx characters.
pub unsafe fn screen_write_clearcharacter(ctx: *mut ScreenWriteCtx, nx: u32, bg: u32) {
    unsafe { with_writer(ctx, |w| w.clear_character(nx, bg)) }
}

/// Set scroll region.
pub unsafe fn screen_write_scrollregion(ctx: *mut ScreenWriteCtx, rupper: u32, rlower: u32) {
    unsafe { with_writer(ctx, |w| w.scroll_region(rupper, rlower)) }
}

/// Reset screen state.
pub unsafe fn screen_write_reset(ctx: *mut ScreenWriteCtx) {
    unsafe {
        let extended_keys = options_get_number_(GLOBAL_OPTIONS, "extended-keys") == 2;
        with_writer(ctx, |w| w.reset(extended_keys));
    }
}

/// Set external clipboard. `flags` is a C string naming the clipboard.
pub unsafe fn screen_write_setselection(
    ctx: *mut ScreenWriteCtx,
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

/// A reference to an optional cell from C-shaped code.
///
/// # Safety
///
/// `gc` must be null or valid for `'a`.
unsafe fn cell_ref<'a>(gc: *const GridCell) -> Option<&'a GridCell> {
    unsafe { gc.as_ref() }
}

/// Write character.
pub unsafe fn screen_write_putc(ctx: *mut ScreenWriteCtx, gcp: *const GridCell, ch: u8) {
    unsafe { with_writer(ctx, |w| w.putc(&*gcp, ch)) }
}

/// Write string wrapped over lines.
pub unsafe fn screen_write_text_fmt(
    ctx: *mut ScreenWriteCtx,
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
pub(crate) unsafe fn screen_write_vnputs_fmt(
    ctx: *mut ScreenWriteCtx,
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
    ctx: *mut ScreenWriteCtx,
    src: *mut Screen,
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
pub unsafe fn screen_write_preview(ctx: *mut ScreenWriteCtx, src: *mut Screen, nx: u32, ny: u32) {
    unsafe {
        debug_assert!(!std::ptr::eq(src, (*ctx).s));
        with_writer(ctx, |w| w.preview(&*src, nx, ny));
    }
}

/// Draw a horizontal line on screen. `border_gc` may be null.
pub unsafe fn screen_write_hline(
    ctx: *mut ScreenWriteCtx,
    nx: u32,
    left: i32,
    right: i32,
    lines: BoxLines,
    border_gc: *const GridCell,
) {
    unsafe {
        let border_gc = cell_ref(border_gc);
        with_writer(ctx, |w| w.hline(nx, left != 0, right != 0, lines, border_gc));
    }
}

/// Draw a vertical line on screen in `border_gc`, which may be null for
/// the default cell.
pub unsafe fn screen_write_vline(ctx: *mut ScreenWriteCtx, ny: u32, top: i32, bottom: i32, border_gc: *const GridCell) {
    unsafe {
        let border_gc = cell_ref(border_gc);
        with_writer(ctx, |w| w.vline(ny, top != 0, bottom != 0, border_gc));
    }
}

/// Draw a menu on screen. `border_gc` may be null.
pub unsafe fn screen_write_menu(
    ctx: *mut ScreenWriteCtx,
    menu: &Menu,
    choice: i32,
    lines: BoxLines,
    menu_gc: *const GridCell,
    border_gc: *const GridCell,
    choice_gc: *const GridCell,
) {
    unsafe {
        let mut draw = format_drawer((*(*ctx).s).hyperlinks().cloned());
        let border_gc = cell_ref(border_gc);
        with_writer(ctx, |w| {
            w.menu(
                menu, choice, lines, &*menu_gc, border_gc, &*choice_gc, &mut draw,
            );
        });
    }
}

/// Draw a box on screen. `gcp` may be null.
pub unsafe fn screen_write_box(
    ctx: *mut ScreenWriteCtx,
    nx: u32,
    ny: u32,
    lines: BoxLines,
    gcp: *const GridCell,
    title: Option<&str>,
) {
    unsafe {
        let mut draw = format_drawer((*(*ctx).s).hyperlinks().cloned());
        let gcp = cell_ref(gcp);
        with_writer(ctx, |w| w.draw_box(nx, ny, lines, gcp, title, &mut draw));
    }
}

/// Write a SIXEL image. The image is consumed.
#[cfg(feature = "sixel")]
pub(crate) unsafe fn screen_write_sixelimage(
    ctx: *mut ScreenWriteCtx,
    si: SixelImage,
    bg: u32,
) {
    unsafe {
        let mut sink = CtxSink::of(ctx);
        sink.image = Some(Box::new(si));
        // Not written (a screen of one row), the image goes with the sink.
        ScreenWriter::new(&mut *(*ctx).s, &mut (*ctx).state, &mut sink).sixel_image(bg);
    }
}

/// Starts synchronized output for a pane (DECSET 2026): its changes are
/// not drawn until the program ends the mode or a second has passed.
/// `wp` may be null.
pub unsafe fn screen_write_start_sync(wp: *mut WindowPane) {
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
pub unsafe fn screen_write_stop_sync(wp: *mut WindowPane) {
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

        let mut ctx = ScreenWriteCtx::new();
        screen_write_start_pane(&raw mut ctx, wp, &raw mut (*wp).term.base);
        with_writer(&raw mut ctx, |w| w.redraw_lines(&lines));
        screen_write_stop(&raw mut ctx);
    }
}

