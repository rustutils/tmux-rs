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
use std::mem::{MaybeUninit, zeroed};
use std::ptr::{NonNull, null_mut};
use std::time::Duration;

use tmux_event::{TimerHandle, timer_add};
use tmux_grid::{GRID_DEFAULT_CELL, GridCell, GridFlag};

use crate::arguments::Args;
use crate::compat::strlcat;
use crate::format::{format_create_defaults, format_free};
use crate::libc::{strlen, time_t};
use crate::links::WinlinkId;
use crate::options::options_get_number;
use crate::screen::{screen_placeholder, screen_resize};
use crate::screen_write::{
    screen_write_clearscreen, screen_write_cursormove, screen_write_putc, screen_write_puts,
    screen_write_start, screen_write_stop,
};
use crate::style::style_apply;
use crate::window::{pane_ptr_from_id, window_pane_reset_mode, window_pane_window};
use crate::{
    _s, Client, CmdFindState, KeyCode, ModeFlag, MouseEvent, PaneId, Screen, ScreenWriteCtx,
    Session, WindowMode, WindowModeEntry, WindowModeFlags, WindowPane, WindowPaneFlags, c, libc,
    screen_size_x, screen_size_y,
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
            screen_size_x(&raw mut (*wp).term.base),
            screen_size_y(&raw mut (*wp).term.base),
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

        screen_resize(s, sx, sy, 0);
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
        let mut ctx = ScreenWriteCtx::new();
        let s = &raw mut (*data).screen;
        const SIZEOF_TIM: usize = 64;
        let mut tim: [u8; 64] = [0; 64];
        let mut x: u32;
        let y: u32;
        let mut idx: u32;

        // A format for the pane, expanded to a colour.
        let ft = format_create_defaults(null_mut(), null_mut(), null_mut(), None, wp);
        let mut gc = GRID_DEFAULT_CELL;
        style_apply(&mut gc, (*window_pane_window(wp)).options, "clock-mode-colour", ft);
        format_free(ft);
        let colour = gc.fg;
        let style: i32 =
            options_get_number((*window_pane_window(wp)).options, "clock-mode-style") as i32;

        screen_write_start(&raw mut ctx, s);

        let mut t = libc::time(null_mut());
        let tm = libc::localtime(&raw mut t);
        // 12 or 24 hours, with seconds as 12-with-seconds (2) and
        // 24-with-seconds (3).
        if style == 0 || style == 2 {
            // %l as %I with its leading zero a space: musl has no %l.
            let format = if style == 2 { c!("%I:%M:%S ") } else { c!("%I:%M ") };
            libc::strftime(&raw mut tim as _, SIZEOF_TIM, format, libc::localtime(&raw mut t));
            if tim[0] == b'0' {
                tim[0] = b' ';
            }
            if (*tm).tm_hour >= 12 {
                strlcat(&raw mut tim as _, c!("PM"), SIZEOF_TIM);
            } else {
                strlcat(&raw mut tim as _, c!("AM"), SIZEOF_TIM);
            }
        } else {
            let format = if style == 3 { c!("%H:%M:%S") } else { c!("%H:%M") };
            libc::strftime(&raw mut tim as _, SIZEOF_TIM, format, tm);
        }

        screen_write_clearscreen(&raw mut ctx, 8);

        let mut gc = MaybeUninit::<GridCell>::uninit();
        let tim_len = strlen(&raw const tim as _) as u32;
        if screen_size_x(s) < 6 * tim_len || screen_size_y(s) < 6 {
            if screen_size_x(s) >= tim_len && screen_size_y(s) != 0 {
                x = (screen_size_x(s) / 2) - (tim_len / 2);
                y = screen_size_y(s) / 2;
                screen_write_cursormove(&raw mut ctx, x as i32, y as i32, 0);

                gc.write(GRID_DEFAULT_CELL);
                (*gc.as_mut_ptr()).flags |= GridFlag::NOPALETTE;
                (*gc.as_mut_ptr()).fg = colour;
                screen_write_puts!(
                    &raw mut ctx,
                    gc.as_mut_ptr(),
                    "{}",
                    _s((&raw const tim).cast::<u8>())
                );
            }

            screen_write_stop(&raw mut ctx);
            return;
        }

        x = (screen_size_x(s) / 2) - 3 * tim_len;
        y = (screen_size_y(s) / 2) - 3;

        gc.write(GRID_DEFAULT_CELL);
        (*gc.as_mut_ptr()).flags |= GridFlag::NOPALETTE;
        (*gc.as_mut_ptr()).bg = colour;
        (*gc.as_mut_ptr()).fg = colour;
        let mut ptr = &raw mut tim as *mut u8;
        while *ptr != b'\0' {
            if *ptr >= b'0' && *ptr <= b'9' {
                idx = (*ptr - b'0') as u32;
            } else if *ptr == b':' {
                idx = 10;
            } else if *ptr == b'A' {
                idx = 11;
            } else if *ptr == b'P' {
                idx = 12;
            } else if *ptr == b'M' {
                idx = 13;
            } else {
                x += 6;
                ptr = ptr.add(1);
                continue;
            }

            for j in 0..5 {
                for i in 0..5 {
                    screen_write_cursormove(&raw mut ctx, (x + i) as i32, (y + j) as i32, 0);
                    if WINDOW_CLOCK_TABLE[idx as usize][j as usize][i as usize] != 0 {
                        screen_write_putc(&raw mut ctx, gc.as_ptr(), b'#');
                    }
                }
            }
            x += 6;
            ptr = ptr.add(1);
        }

        screen_write_stop(&raw mut ctx);
    }
}
