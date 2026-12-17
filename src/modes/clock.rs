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
use std::mem::zeroed;
use std::ptr::{NonNull, null_mut};
use std::time::Duration;

use tmux_event::{TimerHandle, timer_add};
use tmux_grid::{GRID_DEFAULT_CELL, GridFlag};

use crate::arguments::Args;
use crate::cmd::find::CmdFindState;
use crate::ffi::c;
use crate::format::format_create_defaults;
use crate::keys::codes::KeyCode;
use crate::keys::mouse::MouseEvent;
use crate::libc;
use crate::libc::time_t;
use crate::links::WinlinkId;
use crate::options::options_get_number;
use crate::screen::write::{ScreenPen, WriteTarget};
use crate::screen::{ModeFlag, Screen, screen_placeholder};
use crate::server::client::Client;
use crate::session::Session;
use crate::style::style_apply;
use crate::window::{
    PaneId, WindowMode, WindowModeEntry, WindowModeFlags, WindowPane, WindowPaneFlags,
    pane_ptr_from_id, window_pane_reset_mode, window_pane_window,
};

pub static WINDOW_CLOCK_MODE: WindowMode = WindowMode {
    name: "clock-mode",
    flags: WindowModeFlags::empty(),

    init: window_clock_init,
    free: window_clock_free,
    resize: window_clock_resize,
    key: Some(window_clock_key),
    default_format: None,
    update: None,
    style_changed: None,
    key_table: None,
    command: None,
    formats: None,
};

pub struct WindowClockModeData {
    pub screen: Screen,
    pub tim: time_t,
    pub timer: Option<TimerHandle>,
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

/// Arm the clock-mode refresh timer for the start of the next second
/// (`window_clock_start_timer`). The closure keeps the mode entry's
/// address to find the entry among the pane's modes: the timer goes with
/// the mode's data, so it never fires for a mode that is gone.
unsafe fn window_clock_arm_timer(data: *mut WindowClockModeData, pane_id: PaneId, entry: usize) {
    let into = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_micros());
    let delay = match 1_000_000 - into {
        0 => Duration::from_secs(1),
        us => Duration::from_micros(u64::from(us)),
    };
    unsafe {
        (*data).timer = timer_add(delay, Box::new(move || window_clock_timer_fire(pane_id, entry)));
    }
}

/// Clock-mode timer callback (`window_clock_timer_callback`): re-arm, and
/// redraw if the second changed (the clock may show seconds). Another
/// mode may be over the clock (copy mode entered from it): then only the
/// timer is armed again, as in 3.8, and that mode's data is not touched.
unsafe fn window_clock_timer_fire(pane_id: PaneId, entry: usize) {
    unsafe {
        let wp = pane_ptr_from_id(Some(pane_id));
        if wp.is_null() {
            return;
        }
        let Some(&wme) = (*wp).modes.iter().find(|&&m| m as usize == entry) else {
            return;
        };
        let data = (*wme).data as *mut WindowClockModeData;

        // Cancel old and re-arm.
        (*data).timer = None;
        window_clock_arm_timer(data, pane_id, entry);

        if (*wp).modes.first().copied() != Some(wme) {
            return;
        }

        let mut now: libc::tm = zeroed();
        let mut then: libc::tm = zeroed();
        let mut t: time_t = libc::time(null_mut());
        libc::gmtime_r(&raw mut t, &raw mut now);
        libc::gmtime_r(&raw mut (*data).tim, &raw mut then);
        if now.tm_sec == then.tm_sec {
            return;
        }
        (*data).tim = t;

        window_clock_draw_screen(NonNull::new_unchecked(wme));
        (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
    }
}

pub unsafe fn window_clock_init(
    wme: NonNull<WindowModeEntry>,
    _fs: *mut CmdFindState,
    _args: Option<&Args>,
) -> *mut Screen {
    unsafe {
        let wp: *mut WindowPane = pane_ptr_from_id((*wme.as_ptr()).wp);

        let data = Box::leak(Box::new(WindowClockModeData {
            screen: screen_placeholder(),
            tim: libc::time(null_mut()),
            timer: None,
        })) as *mut WindowClockModeData;
        (*wme.as_ptr()).data = data.cast();

        let pane_id = (*wme.as_ptr()).wp.unwrap();
        window_clock_arm_timer(data, pane_id, wme.as_ptr() as usize);

        let s = &raw mut (*data).screen;
        // The placeholder the data was made with is dropped here.
        *s = Screen::new(
            (*wp).term.base.size_x(),
            (*wp).term.base.size_y(),
            0,
        );
        (*s).mode &= !ModeFlag::MODE_CURSOR;

        window_clock_draw_screen(wme);

        s
    }
}

pub unsafe fn window_clock_free(wme: NonNull<WindowModeEntry>) {
    unsafe {
        let data = (*wme.as_ptr()).data as *mut WindowClockModeData;

        // Stop the timer before the screen goes, as before. The data was
        // made with Box::leak in window_clock_init.
        (*data).timer = None;
        drop(Box::from_raw(data));
    }
}

pub unsafe fn window_clock_resize(wme: NonNull<WindowModeEntry>, sx: u32, sy: u32) {
    unsafe {
        let data = (*wme.as_ptr()).data as *mut WindowClockModeData;
        let s = &raw mut (*data).screen;

        (*s).resize(sx, sy, false);
        window_clock_draw_screen(wme);
    }
}

pub unsafe fn window_clock_key(
    wme: NonNull<WindowModeEntry>,
    _c: *mut Client,
    _s: *mut Session,
    _wl: Option<WinlinkId>,
    _key: KeyCode,
    _m: Option<&MouseEvent>,
) {
    unsafe {
        window_pane_reset_mode(pane_ptr_from_id((*wme.as_ptr()).wp));
    }
}

pub unsafe fn window_clock_draw_screen(wme: NonNull<WindowModeEntry>) {
    unsafe {
        let wp = pane_ptr_from_id((*wme.as_ptr()).wp);
        let data = (*wme.as_ptr()).data as *mut WindowClockModeData;

        // A format for the pane, expanded to a colour.
        let ft = format_create_defaults(null_mut(), null_mut(), null_mut(), None, wp);
        let mut gc = GRID_DEFAULT_CELL;
        style_apply(&mut gc, (*window_pane_window(wp)).options, "clock-mode-colour", Some(&ft));
        let colour = gc.fg;
        let style: i32 =
            options_get_number((*window_pane_window(wp)).options, "clock-mode-style") as i32;

        let mut pen = ScreenPen::new(WriteTarget::None);
        let mut w = pen.writer(&mut (*data).screen);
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
