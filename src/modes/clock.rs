// Copyright (c) 2009 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use std::ptr::null_mut;
use std::time::Duration;

use tmux_event::{TimerHandle, timer_add};
use tmux_grid::{GRID_DEFAULT_CELL, GridFlag};

use crate::window::mode::{ScreenMut, ScreenRef};
use crate::ffi::c;
use crate::format::format_create_defaults;
use crate::keys::codes::KeyCode;
use crate::keys::mouse::MouseEvent;
use crate::libc;
use crate::libc::time_t;
use crate::links::WinlinkId;
use crate::options::options_get_number;
use crate::screen::write::{ScreenPen, WriteTarget};
use crate::screen::{ModeFlag, Screen};
use crate::server::client::ClientId;
use crate::style::style_apply;
use crate::window::mode::{ModeCtx, ModeId, ModeStart, WindowModeImpl, window_mode_as};
use crate::window::{PaneId, WindowMode, WindowModeFlags, WindowPaneFlags, pane_screen, pane_set_flags, pane_window_id, window_options, window_pane_reset_mode};
use crate::session::SessionId;
use crate::server::state::{pane_exists, with_pane};

pub static WINDOW_CLOCK_MODE: WindowMode = WindowMode {
    name: "clock-mode",
    flags: WindowModeFlags::empty(),
    default_format: None,
    commands: false,
    init: window_clock_init,
};

/// Clock mode: the time in large digits, drawn again each second.
pub struct ClockMode {
    /// The timer that draws the clock again; it goes before the screen.
    timer: Option<TimerHandle>,
    screen: Screen,
    /// The time last drawn.
    tim: time_t,
}

#[rustfmt::skip]
pub static WINDOW_CLOCK_TABLE: [[[u8; 5]; 5]; 14] = [
    [
        [1, 1, 1, 1, 1], /* 0 */
        [1, 0, 0, 0, 1],
        [1, 0, 0, 0, 1],
        [1, 0, 0, 0, 1],
        [1, 1, 1, 1, 1],
    ],
    [
        [0, 0, 0, 0, 1], /* 1 */
        [0, 0, 0, 0, 1],
        [0, 0, 0, 0, 1],
        [0, 0, 0, 0, 1],
        [0, 0, 0, 0, 1],
    ],
    [
        [1, 1, 1, 1, 1], /* 2 */
        [0, 0, 0, 0, 1],
        [1, 1, 1, 1, 1],
        [1, 0, 0, 0, 0],
        [1, 1, 1, 1, 1],
    ],
    [
        [1, 1, 1, 1, 1], /* 3 */
        [0, 0, 0, 0, 1],
        [1, 1, 1, 1, 1],
        [0, 0, 0, 0, 1],
        [1, 1, 1, 1, 1],
    ],
    [
        [1, 0, 0, 0, 1], /* 4 */
        [1, 0, 0, 0, 1],
        [1, 1, 1, 1, 1],
        [0, 0, 0, 0, 1],
        [0, 0, 0, 0, 1],
    ],
    [
        [1, 1, 1, 1, 1], /* 5 */
        [1, 0, 0, 0, 0],
        [1, 1, 1, 1, 1],
        [0, 0, 0, 0, 1],
        [1, 1, 1, 1, 1],
    ],
    [
        [1, 1, 1, 1, 1], /* 6 */
        [1, 0, 0, 0, 0],
        [1, 1, 1, 1, 1],
        [1, 0, 0, 0, 1],
        [1, 1, 1, 1, 1],
    ],
    [
        [1, 1, 1, 1, 1], /* 7 */
        [0, 0, 0, 0, 1],
        [0, 0, 0, 0, 1],
        [0, 0, 0, 0, 1],
        [0, 0, 0, 0, 1],
    ],
    [
        [1, 1, 1, 1, 1], /* 8 */
        [1, 0, 0, 0, 1],
        [1, 1, 1, 1, 1],
        [1, 0, 0, 0, 1],
        [1, 1, 1, 1, 1],
    ],
    [
        [1, 1, 1, 1, 1], /* 9 */
        [1, 0, 0, 0, 1],
        [1, 1, 1, 1, 1],
        [0, 0, 0, 0, 1],
        [1, 1, 1, 1, 1],
    ],
    [
        [0, 0, 0, 0, 0], /* : */
        [0, 0, 1, 0, 0],
        [0, 0, 0, 0, 0],
        [0, 0, 1, 0, 0],
        [0, 0, 0, 0, 0],
    ],
    [
        [1, 1, 1, 1, 1], /* A */
        [1, 0, 0, 0, 1],
        [1, 1, 1, 1, 1],
        [1, 0, 0, 0, 1],
        [1, 0, 0, 0, 1],
    ],
    [
        [1, 1, 1, 1, 1], /* P */
        [1, 0, 0, 0, 1],
        [1, 1, 1, 1, 1],
        [1, 0, 0, 0, 0],
        [1, 0, 0, 0, 0],
    ],
    [
        [1, 0, 0, 0, 1], /* M */
        [1, 1, 0, 1, 1],
        [1, 0, 1, 0, 1],
        [1, 0, 0, 0, 1],
        [1, 0, 0, 0, 1],
    ],
];

/// Arms the clock's timer for the start of the next second
/// (`window_clock_start_timer`). The timer goes with the mode, so it
/// never fires for a mode that is gone.
fn window_clock_arm_timer(clock: &mut ClockMode, ctx: &ModeCtx) {
    let into = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_micros());
    let delay = match 1_000_000 - into {
        0 => Duration::from_secs(1),
        us => Duration::from_micros(u64::from(us)),
    };
    let (pane, id) = (ctx.wp, ctx.id);
    // SAFETY: the timer runs from the event loop, outside any mode.
    clock.timer = timer_add(delay, Box::new(move || unsafe { window_clock_timer_fire(pane, id) }));
}

/// The clock's timer (`window_clock_timer_callback`): arms it again, and
/// draws the clock when the second changed (it may show seconds).
/// Another mode may be over the clock (copy mode entered from it): then
/// only the timer is armed again, as in 3.8.
unsafe fn window_clock_timer_fire(pane: PaneId, id: ModeId) {
    unsafe {
        let Some(wp) = Some(pane).filter(|&id| pane_exists(id)) else { return };
        let shown = with_pane(wp, |wp| wp.mode().is_some_and(|wme| wme.id == id)) == Some(true);
        window_mode_as(wp, id, |clock: &mut ClockMode, ctx| {
            window_clock_arm_timer(clock, ctx);
            if !shown {
                return;
            }

            // Draw only when the second changed. time_t counts no leap
            // seconds, so its seconds are those gmtime gives.
            let t: time_t = libc::time(null_mut());
            if t.rem_euclid(60) == clock.tim.rem_euclid(60) {
                return;
            }
            clock.tim = t;

            clock.draw(ctx);
            pane_set_flags(wp, WindowPaneFlags::PANE_REDRAW);
        });
    }
}

/// Starts clock mode in the pane (`window_clock_init`).
unsafe fn window_clock_init(ctx: &ModeCtx, _start: ModeStart<'_>) -> Option<Box<dyn WindowModeImpl>> {
    unsafe {
        let wp = ctx.wp;
        let (sx, sy) = {
            let base = pane_screen(wp)?;
            let base = base.borrow();
            (base.size_x(), base.size_y())
        };
        let mut screen = Screen::new(sx, sy, 0);
        screen.mode &= !ModeFlag::MODE_CURSOR;
        let mut clock = Box::new(ClockMode { timer: None, screen, tim: libc::time(null_mut()) });
        window_clock_arm_timer(&mut clock, ctx);
        clock.draw(ctx);
        Some(clock)
    }
}

impl WindowModeImpl for ClockMode {
    fn screen(&self) -> Option<ScreenRef<'_>> {
        Some(ScreenRef::Plain(&self.screen))
    }

    fn screen_mut(&mut self) -> Option<ScreenMut<'_>> {
        Some(ScreenMut::Plain(&mut self.screen))
    }

    unsafe fn resize(&mut self, ctx: &ModeCtx, sx: u32, sy: u32) {
        self.screen.resize(sx, sy, false);
        unsafe { self.draw(ctx) };
    }

    /// Any key leaves the mode.
    unsafe fn key(
        &mut self,
        ctx: &ModeCtx,
        _c: Option<ClientId>,
        _s: Option<SessionId>,
        _wl: Option<WinlinkId>,
        _key: KeyCode,
        _m: Option<&MouseEvent>,
    ) -> bool {
        unsafe {
            if let Some(wp) = Some(ctx.wp).filter(|&id| pane_exists(id)) {
                window_pane_reset_mode(wp);
            }
        }
        true
    }
}

impl ClockMode {
    /// Draws the clock on the mode's screen (`window_clock_draw_screen`).
    ///
    /// # Safety
    /// The mode's pane must be valid.
    unsafe fn draw(&mut self, ctx: &ModeCtx) {
        unsafe {
            let wp = ctx.wp;

            // A format for the pane, expanded to a colour.
            let ft = format_create_defaults(null_mut(), None, None, None, Some(wp));
            let mut gc = GRID_DEFAULT_CELL;
            style_apply(&mut gc, window_options(pane_window_id(wp)), "clock-mode-colour", Some(&ft));
            let colour = gc.fg;
            let style: i32 =
                options_get_number(window_options(pane_window_id(wp)), "clock-mode-style") as i32;

            let mut pen = ScreenPen::new(WriteTarget::None);
            let mut w = pen.writer(&mut self.screen);
            let (sx, sy) = (w.screen().grid.sx, w.screen().grid.sy);

            let mut t = libc::time(null_mut());
            let tm = libc::localtime(&raw mut t);
            // 12 or 24 hours, with seconds as 12-with-seconds (2) and
            // 24-with-seconds (3).
            let twelve = style == 0 || style == 2;
            let format = match style {
                // %l as %I with its leading zero a space: musl has no %l.
                2 => c!("%I:%M:%S "),
                0 => c!("%I:%M "),
                3 => c!("%H:%M:%S"),
                _ => c!("%H:%M"),
            };
            let mut buf = [0u8; 64];
            let len = libc::strftime(buf.as_mut_ptr().cast(), buf.len(), format, tm);
            let mut tim = buf[..len].to_vec();
            if twelve {
                if tim.first() == Some(&b'0') {
                    tim[0] = b' ';
                }
                tim.extend_from_slice(if (*tm).tm_hour >= 12 { b"PM" } else { b"AM" });
            }

            w.clear_screen(8);

            let mut gc = GRID_DEFAULT_CELL;
            gc.flags |= GridFlag::NOPALETTE;
            let tim_len = tim.len() as u32;
            if sx < 6 * tim_len || sy < 6 {
                if sx >= tim_len && sy != 0 {
                    w.cursor_to((sx / 2) - (tim_len / 2), sy / 2);
                    gc.fg = colour;
                    w.nputs(-1, &gc, &tim);
                }

                w.finish();
                return;
            }

            let mut x = (sx / 2) - 3 * tim_len;
            let y = (sy / 2) - 3;

            gc.bg = colour;
            gc.fg = colour;
            for &ch in &tim {
                let glyph = match ch {
                    b'0'..=b'9' => Some(usize::from(ch - b'0')),
                    b':' => Some(10),
                    b'A' => Some(11),
                    b'P' => Some(12),
                    b'M' => Some(13),
                    _ => None,
                };
                if let Some(glyph) = glyph {
                    for (j, row) in (0..).zip(&WINDOW_CLOCK_TABLE[glyph]) {
                        for (i, &cell) in (0..).zip(row) {
                            w.cursor_to(x + i, y + j);
                            if cell != 0 {
                                w.putc(&gc, b'#');
                            }
                        }
                    }
                }
                x += 6;
            }

            w.finish();
        }
    }
}
