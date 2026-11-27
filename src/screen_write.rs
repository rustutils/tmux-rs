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
use crate::screen_writer::{
    ImageOp, ScreenWriter, TtyCmd, TtyPos, WriterSink, WriterState, make_collect_list,
};
use crate::*;

/// Resolve a `screen_write_ctx`'s pane field through the pane registry.
#[inline]
unsafe fn ctx_wp(ctx: *mut screen_write_ctx) -> *mut window_pane {
    unsafe { pane_ptr_from_id((*ctx).wp) }
}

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
struct CtxSink {
    wp: Option<PaneId>,
    init_ctx_cb: screen_write_init_ctx_cb,
    arg: *mut c_void,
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
                init_ctx_cb: (*ctx).init_ctx_cb,
                arg: (*ctx).arg,
            }
        }
    }

    /// The pane, or null.
    fn pane(&self) -> *mut window_pane {
        // SAFETY: a lookup in the pane registry, null when gone.
        unsafe { pane_ptr_from_id(self.wp) }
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
                    (*ttyctx).palette = &raw mut (*wp).palette;
                    (*ttyctx).set_client_cb = Some(screen_write_set_client_cb);
                    (*ttyctx).arg = wp.cast();
                }
            }
        }
    }

    /// Starts the synchronized update in a filled `ttyctx` and returns the
    /// number it left in ttyctx.num.
    ///
    /// # Safety
    ///
    /// As for [`CtxSink::fill`], and `ttyctx` must have been filled.
    unsafe fn sync(&self, ttyctx: *mut tty_ctx, sync: bool) -> u32 {
        unsafe {
            // For the active pane or for an overlay (no pane), we want to
            // only use synchronized updates if requested (commands that
            // move the cursor); for other panes, always use it, since the
            // cursor will have to move.
            let wp = self.pane();
            if !wp.is_null() {
                if wp != window_active_pane(window_pane_window(wp)) {
                    (*ttyctx).num = 1;
                } else {
                    (*ttyctx).num = u32::from(sync);
                }
            } else {
                (*ttyctx).num = 0x10 | u32::from(sync);
            }
            tty_write(tty_cmd_syncstart, ttyctx);
            (*ttyctx).num
        }
    }
}

impl WriterSink for CtxSink {
    fn sync_start(&mut self, pos: &TtyPos, sync: bool, s: &screen) -> u32 {
        // SAFETY: tty_ctx is plain data that C memsets. The context is local, the screen borrowed for the call,
        // and the pane and callback argument valid as `CtxSink::of` asks.
        unsafe {
            let mut ttyctx: tty_ctx = zeroed();
            self.fill(pos, &raw mut ttyctx, s);
            self.sync(&raw mut ttyctx, sync)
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
                TtyCmd::Cell { cell, num } => {
                    (*t).cell = cell;
                    (*t).num = num;
                    tty_cmd_cell
                }
                TtyCmd::Cells {
                    cell,
                    wrapped,
                    data,
                } => {
                    (*t).cell = cell;
                    (*t).wrapped = wrapped;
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
                TtyCmd::InsertCharacter { n } => {
                    (*t).num = n;
                    tty_cmd_insertcharacter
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

    fn scroll_on_clear(&mut self) -> bool {
        let wp = self.pane();
        // SAFETY: the pane is registered, so its options are valid.
        !wp.is_null() && unsafe { options_get_number_((*wp).options, "scroll-on-clear") != 0 }
    }

    fn now(&self) -> i64 {
        // SAFETY: the server's clock, set by the event loop, which does
        // not run while a writer does.
        unsafe { CURRENT_TIME }
    }
}

/// Runs `f` with a writer for `ctx`, for one call from C-shaped code.
///
/// # Safety
///
/// `ctx` must be set up by a `screen_write_start` function, and its screen
/// valid and not used through another pointer while `f` runs.
unsafe fn with_writer<R>(
    ctx: *mut screen_write_ctx,
    f: impl FnOnce(&mut ScreenWriter<'_, CtxSink>) -> R,
) -> R {
    unsafe {
        let mut sink = CtxSink::of(ctx);
        let mut w = ScreenWriter::new(&mut *(*ctx).s, &mut (*ctx).state, &mut sink);
        f(&mut w)
    }
}

/// Set cursor position. -1 keeps a coordinate.
unsafe fn screen_write_set_cursor(ctx: *mut screen_write_ctx, cx: i32, cy: i32) {
    let opt = |v: i32| (v != -1).then_some(v as u32);
    unsafe { with_writer(ctx, |w| w.set_cursor(opt(cx), opt(cy))) }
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

        if (*ttyctx).allow_invisible_panes != 0 {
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

        (*ttyctx).bigger = tty_window_offset(
            &raw mut (*c).tty,
            &raw mut (*ttyctx).wox,
            &raw mut (*ttyctx).woy,
            &raw mut (*ttyctx).wsx,
            &raw mut (*ttyctx).wsy,
        );

        (*ttyctx).rxoff = (*wp).xoff;
        (*ttyctx).xoff = (*wp).xoff;

        (*ttyctx).ryoff = (*wp).yoff;
        (*ttyctx).yoff = (*wp).yoff;

        if status_at_line(c) == 0 {
            (*ttyctx).yoff += status_line_size(c);
        }

        1
    }
}

/// Set up context for TTY command: the position from the screen as it
/// is now, the pane or callback, and the synchronized update on the
/// first call of a writer.
unsafe fn screen_write_initctx(ctx: *mut screen_write_ctx, ttyctx: *mut tty_ctx, sync: i32) {
    unsafe {
        let sink = CtxSink::of(ctx);
        let synced = (*ctx).state.synced;
        let pos = with_writer(ctx, |w| w.position());
        sink.fill(&pos, ttyctx, (*ctx).s);
        if !synced {
            sink.sync(ttyctx, sync != 0);
            (*ctx).state.synced = true;
        }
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

/// Reset screen state.
pub unsafe fn screen_write_reset(ctx: *mut screen_write_ctx) {
    unsafe {
        let s = (*ctx).s;

        screen_reset_tabs(s);
        screen_write_scrollregion(ctx, 0, screen_size_y(s) - 1);

        (*s).mode = mode_flag::MODE_CURSOR | mode_flag::MODE_WRAP;

        if options_get_number_(GLOBAL_OPTIONS, "extended-keys") == 2 {
            (*s).mode = ((*s).mode & !EXTENDED_KEY_MODES) | mode_flag::MODE_KEYS_EXTENDED;
        }

        screen_write_clearscreen(ctx, 8);
        screen_write_set_cursor(ctx, 0, 0);
    }
}

/// Write character.
pub unsafe fn screen_write_putc(ctx: *mut screen_write_ctx, gcp: *const GridCell, ch: u8) {
    unsafe {
        let mut gc: GridCell = zeroed();
        memcpy__(&raw mut gc, gcp);

        gc.data = Utf8Data::single(ch);
        screen_write_cell(ctx, &raw mut gc);
    }
}

macro_rules! screen_write_strlen {
   ($fmt:literal $(, $args:expr)* $(,)?) => {
        crate::screen_write::screen_write_strlen_(format_args!($fmt $(, $args)*))
    };
}
pub(crate) use screen_write_strlen;
/// Calculate string length.
pub unsafe fn screen_write_strlen_(args: std::fmt::Arguments) -> usize {
    unsafe {
        let mut ud: Utf8Data = zeroed();

        let mut size = 0;

        let mut msg = args.to_string();
        msg.push('\0');
        let mut ptr: *mut u8 = msg.as_mut_ptr();

        while *ptr != b'\0' {
            if *ptr > 0x7f && ud.open(*ptr) == Utf8State::More {
                ptr = ptr.add(1);

                let left = strlen(ptr.cast());
                if left < ud.size as usize - 1 {
                    break;
                }
                let mut more: Utf8State;
                while {
                    more = ud.append(*ptr);
                    more == Utf8State::More
                } {
                    ptr = ptr.add(1);
                }
                ptr = ptr.add(1);

                if more == Utf8State::Done {
                    size += ud.width;
                }
            } else {
                if *ptr > 0x1f && *ptr < 0x7f {
                    size += 1;
                }
                ptr = ptr.add(1);
            }
        }

        size as usize
    }
}

macro_rules! screen_write_text {
   ($ctx:expr, $cx:expr, $width: expr, $lines: expr, $more: expr, $gcp: expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::screen_write::screen_write_text_($ctx, $cx, $width, $lines, $more, $gcp, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use screen_write_text;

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
    unsafe {
        let more = more != 0;
        let s = (*ctx).s;
        let cy = (*s).cy;
        let mut idx = 0;

        let mut gc: GridCell = zeroed();
        memcpy__(&raw mut gc, gcp);

        let mut tmp = args.to_string();
        tmp.push('\0');
        let tmp = tmp.as_mut_ptr().cast();
        let text = utf8_fromcstr(tmp);

        let mut left = (cx + width) - (*s).cx;
        loop {
            // Find the end of what can fit on the line.
            let mut at = 0;
            let mut end = idx;
            while (*text.add(end)).size != 0 {
                if (*text.add(end)).size == 1 && (*text.add(end)).data[0] == b'\n' {
                    break;
                }
                if at + (*text.add(end)).width as u32 > left {
                    break;
                }
                at += (*text.add(end)).width as u32;
                end += 1;
            }

            // If we're on a space, that's the end. If not, walk back to
            // try and find one.
            let next = if (*text.add(end)).size == 0 {
                end
            } else if ((*text.add(end)).size == 1 && (*text.add(end)).data[0] == b'\n')
                || ((*text.add(end)).size == 1 && (*text.add(end)).data[0] == b' ')
            {
                end + 1
            } else {
                let mut i = end;
                while i > idx {
                    if (*text.add(i)).size == 1 && (*text.add(i)).data[0] == b' ' {
                        break;
                    }
                    i -= 1;
                }
                if i != idx {
                    end = i;
                    i + 1
                } else {
                    end
                }
            };

            // Print the line.
            for i in idx..end {
                gc.data = *text.add(i);
                screen_write_cell(ctx, &gc);
            }

            // If at the bottom, stop.
            idx = next;
            if (*s).cy == cy + lines - 1 || (*text.add(idx)).size == 0 {
                break;
            }

            screen_write_cursormove(ctx, cx as i32, (*s).cy as i32 + 1, 0);
            left = width;
        }

        // Fail if on the last line and there is more to come or at the end, or
        // if the text was not entirely consumed.
        if ((*s).cy == cy + lines - 1 && (!more || (*s).cx == cx + width))
            || (*text.add(idx)).size != 0
        {
            free_(text);
            return false;
        }
        free_(text);

        // If no more to come, move to the next line. Otherwise, leave on
        // the same line (except if at the end).
        if !more || (*s).cx == cx + width {
            screen_write_cursormove(ctx, cx as i32, (*s).cy as i32 + 1, 0);
        }
        true
    }
}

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

pub(crate) unsafe fn screen_write_vnputs_(
    ctx: *mut screen_write_ctx,
    maxlen: isize,
    gcp: *const GridCell,
    args: std::fmt::Arguments,
) {
    unsafe {
        let mut gc: GridCell = zeroed();
        let mut size: usize = 0;

        memcpy__(&raw mut gc, gcp);
        let mut msg = args.to_string();
        msg.push('\0');

        let mut ptr: *mut u8 = msg.as_mut_ptr();
        while *ptr != b'\0' {
            if *ptr > 0x7f && gc.data.open(*ptr) == Utf8State::More {
                ptr = ptr.add(1);

                let left = strlen(ptr.cast());
                if left < gc.data.size as usize - 1 {
                    break;
                }
                let mut more: Utf8State;
                while {
                    more = gc.data.append(*ptr);
                    more == Utf8State::More
                } {
                    ptr = ptr.add(1);
                }
                ptr = ptr.add(1);

                if more != Utf8State::Done {
                    continue;
                }
                if maxlen > 0 && size + gc.data.width as usize > maxlen as usize {
                    while size < maxlen as usize {
                        screen_write_putc(ctx, &raw const gc, b' ');
                        size += 1;
                    }
                    break;
                }
                size += gc.data.width as usize;
                screen_write_cell(ctx, &raw const gc);
            } else {
                if maxlen > 0 && size + 1 > maxlen as usize {
                    break;
                }

                if *ptr == b'\x01' {
                    gc.attr ^= GridAttr::GRID_ATTR_CHARSET;
                } else if *ptr == b'\n' {
                    screen_write_linefeed(ctx, false, 8);
                    screen_write_carriagereturn(ctx);
                } else if *ptr > 0x1f && *ptr < 0x7f {
                    size += 1;
                    screen_write_putc(ctx, &gc, *ptr);
                }
                ptr = ptr.add(1);
            }
        }
    }
}

/// Copy from another screen but without the selection stuff. Assumes the target
/// region is already big enough.
pub unsafe fn screen_write_fast_copy(
    ctx: *mut screen_write_ctx,
    src: *mut screen,
    px: u32,
    py: u32,
    nx: u32,
    ny: u32,
) {
    unsafe {
        let s = (*ctx).s;
        let gd: *mut Grid = &raw mut *(*src).grid;
        let mut gc: GridCell;

        if nx == 0 || ny == 0 {
            return;
        }

        for (cy, yy) in ((*s).cy..).zip(py..(py + ny)) {
            if yy >= (*gd).hsize + (*gd).sy {
                break;
            }
            for (cx, xx) in ((*s).cx..).zip(px..(px + nx)) {
                if xx as usize >= (*gd).get_line(yy).celldata.len() {
                    break;
                }
                gc = (*gd).get_cell(xx, yy);
                if xx + gc.data.width as u32 > px + nx {
                    break;
                }
                (*(*ctx).s).grid.view_set_cell(cx, cy, &gc);
            }
        }
    }
}

/// Select character set for drawing border lines.
unsafe fn screen_write_box_border_set(lines: box_lines, cell_type: cell_type, gc: *mut GridCell) {
    unsafe {
        match lines {
            box_lines::BOX_LINES_NONE => (),
            box_lines::BOX_LINES_DOUBLE => {
                (*gc).attr &= !GridAttr::GRID_ATTR_CHARSET;
                (*gc).data = *tty_acs_double_borders(cell_type);
            }
            box_lines::BOX_LINES_HEAVY => {
                (*gc).attr &= !GridAttr::GRID_ATTR_CHARSET;
                (*gc).data = *tty_acs_heavy_borders(cell_type);
            }
            box_lines::BOX_LINES_ROUNDED => {
                (*gc).attr &= !GridAttr::GRID_ATTR_CHARSET;
                (*gc).data = *tty_acs_rounded_borders(cell_type);
            }
            box_lines::BOX_LINES_SIMPLE => {
                (*gc).attr &= !GridAttr::GRID_ATTR_CHARSET;
                (*gc).data = Utf8Data::single(SIMPLE_BORDERS[cell_type as usize]);
            }
            box_lines::BOX_LINES_PADDED => {
                (*gc).attr &= !GridAttr::GRID_ATTR_CHARSET;
                (*gc).data = Utf8Data::single(PADDED_BORDERS[cell_type as usize]);
            }
            box_lines::BOX_LINES_SINGLE | box_lines::BOX_LINES_DEFAULT => {
                (*gc).attr |= GridAttr::GRID_ATTR_CHARSET;
                (*gc).data = Utf8Data::single(CELL_BORDERS[cell_type as usize]);
            }
        }
    }
}

/// Draw a horizontal line on screen.
pub unsafe fn screen_write_hline(
    ctx: *mut screen_write_ctx,
    nx: u32,
    left: i32,
    right: i32,
    lines: box_lines,
    border_gc: *const GridCell,
) {
    unsafe {
        let s: *mut screen = (*ctx).s;
        let mut gc: GridCell = zeroed();
        // u_int cx, cy, i;

        let cx = (*s).cx;
        let cy = (*s).cy;

        if !border_gc.is_null() {
            memcpy__(&raw mut gc, border_gc);
        } else {
            memcpy__(&raw mut gc, &raw const GRID_DEFAULT_CELL);
        }
        gc.attr |= GridAttr::GRID_ATTR_CHARSET;

        if left != 0 {
            screen_write_box_border_set(lines, cell_type::CELL_LEFTJOIN, &raw mut gc);
        } else {
            screen_write_box_border_set(lines, cell_type::CELL_LEFTRIGHT, &raw mut gc);
        }
        screen_write_cell(ctx, &gc);

        screen_write_box_border_set(lines, cell_type::CELL_LEFTRIGHT, &raw mut gc);
        for _ in 1..(nx - 1) {
            screen_write_cell(ctx, &raw mut gc);
        }

        if right != 0 {
            screen_write_box_border_set(lines, cell_type::CELL_RIGHTJOIN, &raw mut gc);
        } else {
            screen_write_box_border_set(lines, cell_type::CELL_LEFTRIGHT, &raw mut gc);
        }
        screen_write_cell(ctx, &raw const gc);

        screen_write_set_cursor(ctx, cx as i32, cy as i32);
    }
}

/// Draw a vertical line on screen.
pub unsafe fn screen_write_vline(ctx: *mut screen_write_ctx, ny: u32, top: i32, bottom: i32) {
    unsafe {
        let s = (*ctx).s;
        let mut gc: GridCell = zeroed();

        let cx = (*s).cx;
        let cy = (*s).cy;

        memcpy__(&raw mut gc, &raw const GRID_DEFAULT_CELL);
        gc.attr |= GridAttr::GRID_ATTR_CHARSET;

        screen_write_putc(ctx, &raw const gc, if top != 0 { b'w' } else { b'x' });

        for i in 1..(ny - 1) {
            screen_write_set_cursor(ctx, cx as i32, (cy + i) as i32);
            screen_write_putc(ctx, &raw const gc, b'x');
        }
        screen_write_set_cursor(ctx, cx as i32, (cy + ny - 1) as i32);
        screen_write_putc(ctx, &raw const gc, if bottom != 0 { b'v' } else { b'x' });

        screen_write_set_cursor(ctx, cx as i32, cy as i32);
    }
}

/// Draw a menu on screen.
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
        let s = (*ctx).s;
        let mut default_gc: GridCell = zeroed();
        let mut gc = &raw const default_gc;

        // u_int cx, cy, i, j;
        let width = (*menu).width;

        let cx = (*s).cx;
        let cy = (*s).cy;

        memcpy__(&raw mut default_gc, menu_gc);

        screen_write_box(
            ctx,
            (*menu).width + 4,
            (*menu).items.len() as u32 + 2,
            lines,
            border_gc,
            Some(&(*menu).title),
        );

        for (i, item) in (*menu).items.iter_mut().enumerate() {
            let name: &str = &item.name;
            // TODO double check this name.is_empty() was previously name.is_null()
            if name.is_empty() {
                screen_write_cursormove(ctx, cx as i32, (cy + 1 + i as u32) as i32, 0);
                screen_write_hline(ctx, width + 4, 1, 1, lines, border_gc);
                continue;
            }

            if choice >= 0 && i as u32 == choice as u32 && !name.starts_with('-') {
                gc = choice_gc;
            }

            screen_write_cursormove(ctx, cx as i32 + 1, (cy + 1 + i as u32) as i32, 0);
            for _ in 0..(width + 2) {
                screen_write_putc(ctx, gc, b' ');
            }

            screen_write_cursormove(ctx, cx as i32 + 2, (cy + 1 + i as u32) as i32, 0);
            if let Some(stripped) = name.strip_prefix('-') {
                default_gc.attr |= GridAttr::GRID_ATTR_DIM;
                format_draw(ctx, gc, width, stripped, null_mut(), 0);
                default_gc.attr &= !GridAttr::GRID_ATTR_DIM;
                continue;
            }

            format_draw(ctx, gc, width, name, null_mut(), 0);
            gc = &raw mut default_gc;
        }

        screen_write_set_cursor(ctx, cx as i32, cy as i32);
    }
}

/// Draw a box on screen.
pub unsafe fn screen_write_box(
    ctx: *mut screen_write_ctx,
    nx: u32,
    ny: u32,
    lines: box_lines,
    gcp: *const GridCell,
    title: Option<&str>,
) {
    unsafe {
        let s = (*ctx).s;
        let mut gc: GridCell = zeroed();

        let cx = (*s).cx;
        let cy = (*s).cy;

        if !gcp.is_null() {
            memcpy__(&raw mut gc, gcp);
        } else {
            memcpy__(&raw mut gc, &raw const GRID_DEFAULT_CELL);
        }

        gc.attr |= GridAttr::GRID_ATTR_CHARSET;
        gc.flags |= GridFlag::NOPALETTE;

        // Draw top border
        screen_write_box_border_set(lines, cell_type::CELL_TOPLEFT, &raw mut gc);
        screen_write_cell(ctx, &raw const gc);
        screen_write_box_border_set(lines, cell_type::CELL_LEFTRIGHT, &raw mut gc);
        for _ in 1..(nx - 1) {
            screen_write_cell(ctx, &raw const gc);
        }
        screen_write_box_border_set(lines, cell_type::CELL_TOPRIGHT, &raw mut gc);
        screen_write_cell(ctx, &raw const gc);

        // Draw bottom border
        screen_write_set_cursor(ctx, cx as i32, (cy + ny - 1) as i32);
        screen_write_box_border_set(lines, cell_type::CELL_BOTTOMLEFT, &raw mut gc);
        screen_write_cell(ctx, &gc);
        screen_write_box_border_set(lines, cell_type::CELL_LEFTRIGHT, &raw mut gc);
        for _ in 1..(nx - 1) {
            screen_write_cell(ctx, &raw const gc);
        }
        screen_write_box_border_set(lines, cell_type::CELL_BOTTOMRIGHT, &raw mut gc);
        screen_write_cell(ctx, &raw const gc);

        // Draw sides
        screen_write_box_border_set(lines, cell_type::CELL_TOPBOTTOM, &raw mut gc);
        for i in 1..(ny - 1) {
            // left side
            screen_write_set_cursor(ctx, cx as i32, (cy + i) as i32);
            screen_write_cell(ctx, &raw const gc);
            // right side
            screen_write_set_cursor(ctx, (cx + nx - 1) as i32, (cy + i) as i32);
            screen_write_cell(ctx, &raw const gc);
        }

        if let Some(title) = title {
            gc.attr &= !GridAttr::GRID_ATTR_CHARSET;
            screen_write_cursormove(ctx, (cx + 2) as i32, cy as i32, 0);
            format_draw(ctx, &raw const gc, nx - 4, title, null_mut(), 0);
        }

        screen_write_set_cursor(ctx, cx as i32, cy as i32);
    }
}

/// Write a preview version of a window. Assumes target area is big enough and already cleared.
pub unsafe fn screen_write_preview(ctx: *mut screen_write_ctx, src: *mut screen, nx: u32, ny: u32) {
    unsafe {
        let s = (*ctx).s;
        let mut gc: GridCell;

        let cx = (*s).cx;
        let cy = (*s).cy;

        // If the cursor is on, pick the area around the cursor, otherwise use
        // the top left.
        let mut px: u32;
        let mut py: u32;
        if (*src).mode.intersects(mode_flag::MODE_CURSOR) {
            px = (*src).cx;
            if px < nx / 3 {
                px = 0;
            } else {
                px -= nx / 3;
            }
            if px + nx > screen_size_x(src) {
                if nx > screen_size_x(src) {
                    px = 0;
                } else {
                    px = screen_size_x(src) - nx;
                }
            }
            py = (*src).cy;
            if py < ny / 3 {
                py = 0;
            } else {
                py -= ny / 3;
            }
            if py + ny > screen_size_y(src) {
                if ny > screen_size_y(src) {
                    py = 0;
                } else {
                    py = screen_size_y(src) - ny;
                }
            }
        } else {
            px = 0;
            py = 0;
        }

        screen_write_fast_copy(ctx, src, px, (*src).grid.hsize + py, nx, ny);

        if (*src).mode.intersects(mode_flag::MODE_CURSOR) {
            gc = (*src).grid.view_get_cell((*src).cx, (*src).cy);
            gc.attr |= GridAttr::GRID_ATTR_REVERSE;
            screen_write_set_cursor(
                ctx,
                cx as i32 + ((*src).cx - px) as i32,
                cy as i32 + ((*src).cy - py) as i32,
            );
            screen_write_cell(ctx, &raw const gc);
        }
    }
}

/// Set a mode.
pub unsafe fn screen_write_mode_set(ctx: *mut screen_write_ctx, mode: mode_flag) {
    unsafe {
        let s = (*ctx).s;

        (*s).mode |= mode;

        if log_get_level() != 0 {
            // log_debug("%s: %s", __func__, screen_mode_to_string(mode));
        }
    }
}

/// Clear a mode.
pub unsafe fn screen_write_mode_clear(ctx: *mut screen_write_ctx, mode: mode_flag) {
    unsafe {
        let s = (*ctx).s;

        (*s).mode &= !mode;

        if log_get_level() != 0 {
            // log_debug("%s: %s", __func__, screen_mode_to_string(mode));
        }
    }
}






/// VT100 alignment test.
pub unsafe fn screen_write_alignmenttest(ctx: *mut screen_write_ctx) {
    unsafe {
        let s = (*ctx).s;
        let mut ttyctx: tty_ctx = zeroed();
        let mut gc: GridCell = zeroed();

        memcpy__(&raw mut gc, &raw const GRID_DEFAULT_CELL);
        gc.data = Utf8Data::single(b'E');

        #[cfg(feature = "sixel")]
        {
            if crate::image_::image_free_all(s) && !ctx_wp(ctx).is_null() {
                (*ctx_wp(ctx)).flags |= window_pane_flags::PANE_REDRAW;
            }
        }

        for yy in 0..screen_size_y(s) {
            for xx in 0..screen_size_x(s) {
                (*s).grid.view_set_cell(xx, yy, &gc);
            }
        }

        screen_write_set_cursor(ctx, 0, 0);

        (*s).rupper = 0;
        (*s).rlower = screen_size_y(s) - 1;

        screen_write_initctx(ctx, &raw mut ttyctx, 1);

        screen_write_collect_clear(ctx, 0, screen_size_y(s) - 1);
        tty_write(tty_cmd_alignmenttest, &raw mut ttyctx);
    }
}

/// Insert nx characters.
pub unsafe fn screen_write_insertcharacter(ctx: *mut screen_write_ctx, mut nx: u32, bg: u32) {
    unsafe {
        let s = (*ctx).s;
        let mut ttyctx: tty_ctx = zeroed();

        if nx == 0 {
            nx = 1;
        }

        if nx > screen_size_x(s) - (*s).cx {
            nx = screen_size_x(s) - (*s).cx;
        }
        if nx == 0 {
            return;
        }

        if (*s).cx > screen_size_x(s) - 1 {
            return;
        }

        #[cfg(feature = "sixel")]
        {
            if crate::image_::image_check_line(s, (*s).cy, 1) && !ctx_wp(ctx).is_null() {
                (*ctx_wp(ctx)).flags |= window_pane_flags::PANE_REDRAW;
            }
        }

        screen_write_initctx(ctx, &raw mut ttyctx, 0);
        ttyctx.bg = bg;

        (*s).grid.view_insert_cells((*s).cx, (*s).cy, nx, bg);

        screen_write_collect_flush(ctx, 0, "screen_write_insertcharacter");
        ttyctx.num = nx;
        tty_write(tty_cmd_insertcharacter, &raw mut ttyctx);
    }
}

/// Delete nx characters.
pub unsafe fn screen_write_deletecharacter(ctx: *mut screen_write_ctx, mut nx: u32, bg: u32) {
    unsafe {
        let s = (*ctx).s;
        let mut ttyctx: tty_ctx = zeroed();

        if nx == 0 {
            nx = 1;
        }

        if nx > screen_size_x(s) - (*s).cx {
            nx = screen_size_x(s) - (*s).cx;
        }
        if nx == 0 {
            return;
        }

        if (*s).cx > screen_size_x(s) - 1 {
            return;
        }

        #[cfg(feature = "sixel")]
        {
            if crate::image_::image_check_line(s, (*s).cy, 1) && !ctx_wp(ctx).is_null() {
                (*ctx_wp(ctx)).flags |= window_pane_flags::PANE_REDRAW;
            }
        }

        screen_write_initctx(ctx, &raw mut ttyctx, 0);
        ttyctx.bg = bg;

        (*s).grid.view_delete_cells((*s).cx, (*s).cy, nx, bg);

        screen_write_collect_flush(ctx, 0, "screen_write_deletecharacter");
        ttyctx.num = nx;
        tty_write(tty_cmd_deletecharacter, &raw mut ttyctx);
    }
}

/// Clear nx characters.
pub unsafe fn screen_write_clearcharacter(ctx: *mut screen_write_ctx, mut nx: u32, bg: u32) {
    unsafe {
        let s = (*ctx).s;
        let mut ttyctx: tty_ctx = zeroed();

        if nx == 0 {
            nx = 1;
        }

        if nx > screen_size_x(s) - (*s).cx {
            nx = screen_size_x(s) - (*s).cx;
        }
        if nx == 0 {
            return;
        }

        if (*s).cx > screen_size_x(s) - 1 {
            return;
        }

        #[cfg(feature = "sixel")]
        {
            if crate::image_::image_check_line(s, (*s).cy, 1) && !ctx_wp(ctx).is_null() {
                (*ctx_wp(ctx)).flags |= window_pane_flags::PANE_REDRAW;
            }
        }

        screen_write_initctx(ctx, &raw mut ttyctx, 0);
        ttyctx.bg = bg;

        (*s).grid.view_clear((*s).cx, (*s).cy, nx, 1, bg);

        screen_write_collect_flush(ctx, 0, "screen_write_clearcharacter");
        ttyctx.num = nx;
        tty_write(tty_cmd_clearcharacter, &raw mut ttyctx);
    }
}

/// Insert ny lines.
pub unsafe fn screen_write_insertline(ctx: *mut screen_write_ctx, mut ny: u32, bg: u32) {
    unsafe {
        let s = (*ctx).s;
        let gd: *mut Grid = &raw mut *(*s).grid;
        let mut ttyctx: tty_ctx = zeroed();

        if ny == 0 {
            ny = 1;
        }

        #[cfg(feature = "sixel")]
        {
            let sy = screen_size_y(s);
            if crate::image_::image_check_line(s, (*s).cy, sy - (*s).cy) && !ctx_wp(ctx).is_null() {
                (*ctx_wp(ctx)).flags |= window_pane_flags::PANE_REDRAW;
            }
        }

        if (*s).cy < (*s).rupper || (*s).cy > (*s).rlower {
            if ny > screen_size_y(s) - (*s).cy {
                ny = screen_size_y(s) - (*s).cy;
            }
            if ny == 0 {
                return;
            }

            screen_write_initctx(ctx, &raw mut ttyctx, 1);
            ttyctx.bg = bg;

            (*gd).view_insert_lines((*s).cy, ny, bg);

            screen_write_collect_flush(ctx, 0, "screen_write_insertline");
            ttyctx.num = ny;
            tty_write(tty_cmd_insertline, &raw mut ttyctx);
            return;
        }

        if ny > (*s).rlower + 1 - (*s).cy {
            ny = (*s).rlower + 1 - (*s).cy;
        }
        if ny == 0 {
            return;
        }

        screen_write_initctx(ctx, &raw mut ttyctx, 1);
        ttyctx.bg = bg;

        if (*s).cy < (*s).rupper || (*s).cy > (*s).rlower {
            (*gd).view_insert_lines((*s).cy, ny, bg);
        } else {
            (*gd).view_insert_lines_region((*s).rlower, (*s).cy, ny, bg);
        }

        screen_write_collect_flush(ctx, 0, "screen_write_insertline");

        ttyctx.num = ny;
        tty_write(tty_cmd_insertline, &raw mut ttyctx);
    }
}

/// Delete ny lines.
pub unsafe fn screen_write_deleteline(ctx: *mut screen_write_ctx, mut ny: u32, bg: u32) {
    unsafe {
        let s = (*ctx).s;
        let gd: *mut Grid = &raw mut *(*s).grid;
        let mut ttyctx: tty_ctx = zeroed();
        let sy = screen_size_y(s);

        if ny == 0 {
            ny = 1;
        }

        #[cfg(feature = "sixel")]
        {
            if crate::image_::image_check_line(s, (*s).cy, sy - (*s).cy) && !ctx_wp(ctx).is_null() {
                (*ctx_wp(ctx)).flags |= window_pane_flags::PANE_REDRAW;
            }
        }

        if (*s).cy < (*s).rupper || (*s).cy > (*s).rlower {
            if ny > sy - (*s).cy {
                ny = sy - (*s).cy;
            }
            if ny == 0 {
                return;
            }

            screen_write_initctx(ctx, &raw mut ttyctx, 1);
            ttyctx.bg = bg;

            (*gd).view_delete_lines((*s).cy, ny, bg);

            screen_write_collect_flush(ctx, 0, "screen_write_deleteline");
            ttyctx.num = ny;
            tty_write(tty_cmd_deleteline, &raw mut ttyctx);
            return;
        }

        if ny > (*s).rlower + 1 - (*s).cy {
            ny = (*s).rlower + 1 - (*s).cy;
        }
        if ny == 0 {
            return;
        }

        screen_write_initctx(ctx, &raw mut ttyctx, 1);
        ttyctx.bg = bg;

        if (*s).cy < (*s).rupper || (*s).cy > (*s).rlower {
            (*gd).view_delete_lines((*s).cy, ny, bg);
        } else {
            (*gd).view_delete_lines_region((*s).rlower, (*s).cy, ny, bg);
        }

        screen_write_collect_flush(ctx, 0, "screen_write_deleteline");
        ttyctx.num = ny;
        tty_write(tty_cmd_deleteline, &raw mut ttyctx);
    }
}





/// Reverse index (up with scroll).
pub unsafe fn screen_write_reverseindex(ctx: *mut screen_write_ctx, bg: u32) {
    unsafe {
        let s = (*ctx).s;
        let mut ttyctx: tty_ctx = zeroed();

        if (*s).cy == (*s).rupper {
            #[cfg(feature = "sixel")]
            {
                if crate::image_::image_free_all(s) && !ctx_wp(ctx).is_null() {
                    (*ctx_wp(ctx)).flags |= window_pane_flags::PANE_REDRAW;
                }
            }

            (*s).grid.view_scroll_region_down((*s).rupper, (*s).rlower, bg);
            screen_write_collect_flush(ctx, 0, "screen_write_reverseindex");

            screen_write_initctx(ctx, &raw mut ttyctx, 1);
            ttyctx.bg = bg;

            tty_write(tty_cmd_reverseindex, &raw mut ttyctx);
        } else if (*s).cy > 0 {
            screen_write_set_cursor(ctx, -1, (*s).cy as i32 - 1);
        }
    }
}

/// Set scroll region.
pub unsafe fn screen_write_scrollregion(
    ctx: *mut screen_write_ctx,
    mut rupper: u32,
    mut rlower: u32,
) {
    unsafe {
        let s = (*ctx).s;

        if rupper > screen_size_y(s) - 1 {
            rupper = screen_size_y(s) - 1;
        }
        if rlower > screen_size_y(s) - 1 {
            rlower = screen_size_y(s) - 1;
        }
        if rupper >= rlower {
            return;
        } // cannot be one line

        screen_write_collect_flush(ctx, 0, "screen_write_scrollregion");

        // Cursor moves to top-left.
        screen_write_set_cursor(ctx, 0, 0);

        (*s).rupper = rupper;
        (*s).rlower = rlower;
    }
}



/// Scroll down.
pub unsafe fn screen_write_scrolldown(ctx: *mut screen_write_ctx, mut lines: u32, bg: u32) {
    unsafe {
        let s = (*ctx).s;
        let gd: *mut Grid = &raw mut *(*s).grid;
        let mut ttyctx: tty_ctx = zeroed();

        screen_write_initctx(ctx, &raw mut ttyctx, 1);
        ttyctx.bg = bg;

        if lines == 0 {
            lines = 1;
        } else if lines > (*s).rlower - (*s).rupper + 1 {
            lines = (*s).rlower - (*s).rupper + 1;
        }

        #[cfg(feature = "sixel")]
        {
            if crate::image_::image_free_all(s) && !ctx_wp(ctx).is_null() {
                (*ctx_wp(ctx)).flags |= window_pane_flags::PANE_REDRAW;
            }
        }

        for _ in 0..lines {
            (*gd).view_scroll_region_down((*s).rupper, (*s).rlower, bg);
        }

        screen_write_collect_flush(ctx, 0, "screen_write_scrolldown");
        ttyctx.num = lines;
        tty_write(tty_cmd_scrolldown, &raw mut ttyctx);
    }
}





/// Clear entire history.
pub unsafe fn screen_write_clearhistory(ctx: *mut screen_write_ctx) {
    unsafe {
        (*(*ctx).s).grid.clear_history();
    }
}

/// Force a full redraw.
pub unsafe fn screen_write_fullredraw(ctx: *mut screen_write_ctx) {
    unsafe {
        let mut ttyctx: tty_ctx = zeroed();

        screen_write_collect_flush(ctx, 0, "screen_write_fullredraw");

        screen_write_initctx(ctx, &raw mut ttyctx, 1);
        if let Some(redraw_cb) = ttyctx.redraw_cb {
            redraw_cb(&raw const ttyctx);
        }
    }
}










/// Set external clipboard.
pub unsafe fn screen_write_setselection(
    ctx: *mut screen_write_ctx,
    flags: *const u8,
    str: *mut u8,
    len: u32,
) {
    unsafe {
        let mut ttyctx: tty_ctx = zeroed();

        screen_write_initctx(ctx, &raw mut ttyctx, 0);
        ttyctx.ptr = str.cast();
        ttyctx.ptr2 = flags as *mut c_void; // TODO casting away const
        ttyctx.num = len;

        tty_write(tty_cmd_setselection, &raw mut ttyctx);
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
        let mut ttyctx: tty_ctx = zeroed();

        screen_write_initctx(ctx, &raw mut ttyctx, 0);
        ttyctx.ptr = str.cast();
        ttyctx.num = len;
        ttyctx.allow_invisible_panes = allow_invisible_panes;

        tty_write(tty_cmd_rawstring, &raw mut ttyctx);
    }
}

/// Write a SIXEL image.
#[cfg(feature = "sixel")]
pub(crate) unsafe fn screen_write_sixelimage(
    ctx: *mut screen_write_ctx,
    mut si: *mut sixel_image,
    bg: u32,
) {
    use crate::image_::{image_scroll_up, image_store};
    use crate::image_sixel::{sixel_free, sixel_scale, sixel_size_in_cells};

    unsafe {
        let s = (*ctx).s;
        let gd: *mut Grid = &raw mut *(*s).grid;
        let mut ttyctx: tty_ctx = zeroed();

        let sx: u32;
        let mut sy: u32;
        let cx: u32 = (*s).cx;
        let cy: u32 = (*s).cy;
        let new: *mut sixel_image;

        let (mut x, mut y) = sixel_size_in_cells(&*si);
        if x > screen_size_x(s) || y > screen_size_y(s) {
            if x > screen_size_x(s) - cx {
                sx = screen_size_x(s) - cx;
            } else {
                sx = x;
            }
            if y > screen_size_y(s) - 1 {
                sy = screen_size_y(s) - 1;
            } else {
                sy = y;
            }
            new = sixel_scale(si, 0, 0, 0, y - sy, sx, sy, 1);
            sixel_free(si);
            si = new;

            // Bail out if the image cannot be scaled.
            if si.is_null() {
                return;
            }
            #[expect(unused_assignments)]
            {
                (x, y) = sixel_size_in_cells(&*si);
            }
        }

        sy = screen_size_y(s) - cy;
        if sy < y {
            let lines = y - sy + 1;
            if image_scroll_up(s, lines) && !ctx_wp(ctx).is_null() {
                (*ctx_wp(ctx)).flags |= window_pane_flags::PANE_REDRAW;
            }
            for _ in 0..lines {
                (*gd).view_scroll_region_up(0, screen_size_y(s) - 1, bg, CURRENT_TIME);
                screen_write_collect_scroll(ctx, bg);
            }
            (*ctx).state.scrolled += lines;
            if lines > cy {
                screen_write_cursormove(ctx, -1, 0, 0);
            } else {
                screen_write_cursormove(ctx, -1, cy as i32 - lines as i32, 0);
            }
        }
        screen_write_collect_flush(ctx, 0, "screen_write_sixelimage");

        log_debug!("before screen_write_initctx");
        screen_write_initctx(ctx, &raw mut ttyctx, 0);
        log_debug!("before image_store");
        ttyctx.ptr = image_store(s, si).cast();

        log_debug!("before tty_write");
        tty_write(crate::tty_::tty_cmd_sixelimage, &raw mut ttyctx);

        log_debug!("before screen_write_cursormove");
        screen_write_cursormove(ctx, 0, (cy + y) as i32, 0);
    }
}

/// Turn alternate screen on.
pub unsafe fn screen_write_alternateon(
    ctx: *mut screen_write_ctx,
    gc: *mut GridCell,
    cursor: i32,
) {
    unsafe {
        let mut ttyctx: tty_ctx = zeroed();
        let wp = ctx_wp(ctx);

        if !wp.is_null() && options_get_number_((*wp).options, "alternate-screen") == 0 {
            return;
        }

        screen_write_collect_flush(ctx, 0, "screen_write_alternateon");
        screen_alternate_on((*ctx).s, gc, cursor);

        screen_write_initctx(ctx, &raw mut ttyctx, 1);
        if let Some(redraw_cb) = ttyctx.redraw_cb {
            redraw_cb(&raw const ttyctx);
        }
    }
}

/// Turn alternate screen off.
pub unsafe fn screen_write_alternateoff(
    ctx: *mut screen_write_ctx,
    gc: *mut GridCell,
    cursor: i32,
) {
    unsafe {
        let mut ttyctx: tty_ctx = zeroed();
        let wp = ctx_wp(ctx);
        if !wp.is_null() && options_get_number_((*wp).options, "alternate-screen") == 0 {
            return;
        }

        screen_write_collect_flush(ctx, 0, "screen_write_alternateoff");
        screen_alternate_off((*ctx).s, gc, cursor);

        screen_write_initctx(ctx, &raw mut ttyctx, 1);
        if let Some(redraw_cb) = ttyctx.redraw_cb {
            redraw_cb(&raw mut ttyctx);
        }
    }
}

// The operations of the safe writer (screen_writer.rs), under their C
// names for the C-shaped callers. Each builds a writer for the call.

/// Cursor up by ny.
pub unsafe fn screen_write_cursorup(ctx: *mut screen_write_ctx, ny: u32) {
    unsafe { with_writer(ctx, |w| w.cursor_up(ny)) }
}

/// Cursor down by ny.
pub unsafe fn screen_write_cursordown(ctx: *mut screen_write_ctx, ny: u32) {
    unsafe { with_writer(ctx, |w| w.cursor_down(ny)) }
}

/// Cursor right by nx.
pub unsafe fn screen_write_cursorright(ctx: *mut screen_write_ctx, nx: u32) {
    unsafe { with_writer(ctx, |w| w.cursor_right(nx)) }
}

/// Cursor left by nx.
pub unsafe fn screen_write_cursorleft(ctx: *mut screen_write_ctx, nx: u32) {
    unsafe { with_writer(ctx, |w| w.cursor_left(nx)) }
}

/// Backspace; cursor left unless at start of wrapped line when can move up.
#[expect(
    clippy::redundant_closure_for_method_calls,
    reason = "the method needs one writer lifetime, the closure takes any"
)]
pub unsafe fn screen_write_backspace(ctx: *mut screen_write_ctx) {
    unsafe { with_writer(ctx, |w| w.backspace()) }
}

/// Clear line at cursor.
pub unsafe fn screen_write_clearline(ctx: *mut screen_write_ctx, bg: u32) {
    unsafe { with_writer(ctx, |w| w.clear_line(bg)) }
}

/// Clear to end of line from cursor.
pub unsafe fn screen_write_clearendofline(ctx: *mut screen_write_ctx, bg: u32) {
    unsafe { with_writer(ctx, |w| w.clear_end_of_line(bg)) }
}

/// Clear to start of line from cursor.
pub unsafe fn screen_write_clearstartofline(ctx: *mut screen_write_ctx, bg: u32) {
    unsafe { with_writer(ctx, |w| w.clear_start_of_line(bg)) }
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

/// Clear to end of screen from cursor.
pub unsafe fn screen_write_clearendofscreen(ctx: *mut screen_write_ctx, bg: u32) {
    unsafe { with_writer(ctx, |w| w.clear_end_of_screen(bg)) }
}

/// Clear to start of screen.
pub unsafe fn screen_write_clearstartofscreen(ctx: *mut screen_write_ctx, bg: u32) {
    unsafe { with_writer(ctx, |w| w.clear_start_of_screen(bg)) }
}

/// Clear entire screen.
pub unsafe fn screen_write_clearscreen(ctx: *mut screen_write_ctx, bg: u32) {
    unsafe { with_writer(ctx, |w| w.clear_screen(bg)) }
}

/// Clear collected lines.
pub unsafe fn screen_write_collect_clear(ctx: *mut screen_write_ctx, y: u32, n: u32) {
    unsafe { with_writer(ctx, |w| w.collect_clear(y, n)) }
}

/// Scroll collected lines up.
pub unsafe fn screen_write_collect_scroll(ctx: *mut screen_write_ctx, bg: u32) {
    unsafe { with_writer(ctx, |w| w.collect_scroll(bg)) }
}

/// Flush collected lines.
pub unsafe fn screen_write_collect_flush(ctx: *mut screen_write_ctx, scroll_only: u32, from: &str) {
    unsafe { with_writer(ctx, |w| w.collect_flush(scroll_only != 0, from)) }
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
