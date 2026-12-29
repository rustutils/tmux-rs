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

use tmux_event::timer_add;
use tmux_grid::{GRID_DEFAULT_CELL, GridCell};

use crate::format::draw::{format_drawer, variation_selector_always_wide};
#[cfg(feature = "sixel")]
use crate::image::sixel::SixelImage;
use crate::menu::Menu;
use crate::options::options_get_number;
use crate::pane::terminal::PaneGeometry;
use crate::screen::Screen;
use crate::screen::writer::{
    ImageOp, ScreenWriter, TtyCmd, TtyPos, WriterSink, WriterState, make_collect_list,
};
use crate::server::CURRENT_TIME;
use crate::server::client::ClientId;
use crate::tty::{tty_target_redraw, tty_update_window_offset, tty_write, tty_write_sync};
use crate::window::visible::{PaneFrame, VisibleRanges, WindowGeometry};
use crate::window::{PaneId, WindowId, WindowPane, WindowPaneFlags, pane_id_from_ptr, pane_ptr_from_id, pane_window_id, window_active_pane, window_geometry};
use crate::server::state::{window_exists, with_window, with_window_mut};

/// What a screen writer draws on: whose terminals show the screen as
/// it is written, and where. This is what tmux's `tty_ctx` had as two
/// callbacks and a pointer.
#[derive(Clone, Copy)]
pub enum WriteTarget {
    /// No terminal shows the screen as it is written: a status line, a
    /// mode's screen, copy mode's backing screen. Whoever owns it
    /// draws it afterwards.
    None,
    /// A pane, shown by every client whose current window has it.
    Pane(PaneId),
    /// The popup of a client, which is its overlay. When the client has
    /// gone or holds no popup any more, no terminal shows the target.
    Popup(ClientId),
}

impl WriteTarget {
    /// The pane, if the target is one.
    pub fn pane(self) -> Option<PaneId> {
        match self {
            WriteTarget::Pane(id) => Some(id),
            _ => None,
        }
    }
}

/// Box border lines option.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, num_enum::TryFromPrimitive)]
pub enum BoxLines {
    #[default]
    Default = -1,
    Single,
    Double,
    Heavy,
    Simple,
    Rounded,
    Padded,
    None,
}

/// Offset timer callback: updates window scroll offset for all TTYs.
unsafe fn screen_write_offset_timer_fire(wid: WindowId) {
    unsafe {
        if window_exists(wid) {
            tty_update_window_offset(wid);
        }
    }
}

/// The sink of a writer for a screen on a target (a [`ScreenPen`]'s):
/// what `screen_write_initctx` and `tty_write` did, for a pane, a popup
/// or a screen that no terminal shows. It holds the target, never the
/// screen, which it gets read-only with each command.
pub(crate) struct TargetSink {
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

impl TargetSink {
    /// The sink for a screen drawn on `target`, for a [`ScreenPen`] or a
    /// safe core that makes its own writer (copy mode). `WriteTarget::None`
    /// is a screen that no terminal shows: only the screen changes. `geo`
    /// is the pane's geometry when the caller has it.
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
            self.window = unsafe { with_window((*wp).window?, |w| window_geometry(w)) };
        }
        self.window.as_ref()
    }

    /// A number option of the pane, None without a pane.
    fn pane_option(&self, name: &str) -> Option<i64> {
        let wp = self.pane();
        // SAFETY: the pane is registered, so its options are valid.
        (!wp.is_null()).then(|| unsafe { options_get_number((*wp).options, name) })
    }

    /// Starts a synchronized update on the clients that show the
    /// target, where 3.8 does.
    ///
    /// # Safety
    ///
    /// The panes and clients in the registries must be valid, as the
    /// tty side asks.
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
                        || wp != window_active_pane(pane_window_id(wp))
                        || !std::ptr::eq((*wp).active_screen(), &raw const (*wp).term.base),
                )
            };
            tty_write_sync(self.target, self.geo, pos, overlay, sync);
        }
    }
}

impl WriterSink for TargetSink {
    fn sync_start(&mut self, pos: &TtyPos, sync: bool, _s: &Screen) {
        // SAFETY: the target is looked up in the registries, whose panes
        // and clients are valid while the server runs.
        unsafe { self.sync(pos, sync) }
    }

    fn write(&mut self, pos: &TtyPos, cmd: TtyCmd<'_>, s: &Screen) {
        // SAFETY: the target is looked up in the registries, whose panes
        // and clients are valid while the server runs. The tty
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
            let Some(w) = (*wp).window else { return };
            if with_window(w, |w| w.offset_timer.is_none()) == Some(true) {
                let timer = timer_add(Duration::from_micros(10000), Box::new(move || screen_write_offset_timer_fire(w)));
                with_window_mut(w, |w| w.offset_timer = timer);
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
        // SAFETY: the target is looked up in the registries, whose panes
        // and clients are valid while the server runs.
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
        variation_selector_always_wide()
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
    use crate::ffi::c;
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

/// A writer made by a [`ScreenPen`], for a screen shown on a target.
pub(crate) type PenWriter<'a> = ScreenWriter<'a, TargetSink>;

/// A writer for a screen shown on a target: what one run from
/// `screen_write_start` to `screen_write_stop` owns, the writer's state
/// and the sink for the target. [`ScreenPen::writer`] lends it to a
/// [`ScreenWriter`] over the screen, and [`ScreenWriter::finish`] ends the
/// run.
pub(crate) struct ScreenPen {
    st: WriterState,
    sink: TargetSink,
}

impl ScreenPen {
    /// A pen for a screen drawn on `target` (`screen_write_start`).
    /// `WriteTarget::None` is a screen that no terminal shows.
    pub(crate) fn new(target: WriteTarget) -> Self {
        Self::with_geometry(target, None)
    }

    /// A pen for the screen of a pane (`screen_write_start_pane`), or for
    /// no target when the pane is null.
    ///
    /// # Safety
    ///
    /// `wp` must be null or valid.
    pub(crate) unsafe fn pane(wp: *mut WindowPane) -> Self {
        // SAFETY: the caller passes a null or valid pane.
        let id = unsafe { pane_id_from_ptr(wp) };
        Self::new(id.map_or(WriteTarget::None, WriteTarget::Pane))
    }

    /// A pen for `target` with the pane's geometry, when the caller has
    /// it from a `pane_terminal::PaneView`, so drawing does not read it
    /// from the pane.
    pub(crate) fn with_geometry(target: WriteTarget, geo: Option<PaneGeometry>) -> Self {
        Self {
            st: WriterState::new(),
            sink: TargetSink::new(target, geo),
        }
    }

    /// A writer over `s` with the pen's state. The screen gets its
    /// collect list if it has none. A run may make several writers in
    /// turn, the last one ends it with [`ScreenWriter::finish`].
    pub(crate) fn writer<'a>(&'a mut self, s: &'a mut Screen) -> PenWriter<'a> {
        if s.write_list.is_none() {
            s.write_list = Some(make_collect_list(s.grid.sy));
        }
        ScreenWriter::new(s, &mut self.st, &mut self.sink)
    }

    /// Writes the SIXEL image `si` at the cursor of `s`
    /// (`screen_write_sixelimage`). The image is consumed.
    #[cfg(feature = "sixel")]
    pub(crate) fn sixel_image(&mut self, s: &mut Screen, si: SixelImage, bg: u32) {
        self.sink.image = Some(Box::new(si));
        // Not written (a screen of one row), the image goes with the sink.
        self.writer(s).sixel_image(bg);
    }
}

impl<S: WriterSink> ScreenWriter<'_, S> {
    /// Draws a box of `nx` by `ny` cells from the cursor in `gc` (the
    /// default cell when None), with `title` drawn as a format in its top
    /// border (`screen_write_box`). The cursor stays.
    pub(crate) fn format_box(
        &mut self,
        nx: u32,
        ny: u32,
        lines: BoxLines,
        gc: Option<&GridCell>,
        title: Option<&str>,
    ) {
        let mut draw = format_drawer(self.screen().hyperlinks().cloned());
        self.draw_box(nx, ny, lines, gc, title, &mut draw);
    }

    /// Draws `menu` in a box at the cursor, its title drawn as a format
    /// (`screen_write_menu`). The cursor stays.
    pub(crate) fn format_menu(
        &mut self,
        menu: &Menu,
        choice: i32,
        lines: BoxLines,
        menu_gc: &GridCell,
        border_gc: Option<&GridCell>,
        choice_gc: &GridCell,
    ) {
        let mut draw = format_drawer(self.screen().hyperlinks().cloned());
        self.menu(menu, choice, lines, menu_gc, border_gc, choice_gc, &mut draw);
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

        let mut pen = ScreenPen::pane(wp);
        let mut w = pen.writer(&mut (*wp).term.base);
        w.redraw_lines(&lines);
        w.finish();
    }
}

