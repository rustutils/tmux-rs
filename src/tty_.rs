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

use crate::pane_terminal::PaneGeometry;
use crate::screen_writer::{TtyCmd, TtyPos};
use crate::tty_cmd::{Draw, Outcome, Overlay};
use crate::tty_out::{CursorLook, OutStyle, TtyCtx, TtyEnv, TtyOut, TtySink};
use crate::global::with_links;
use crate::tty_shown::{ShownClients, ShownKey};
use crate::*;
use crate::options_::*;

thread_local! {
    /// The file all terminal output is copied to, with -vv.
    static TTY_LOG: std::cell::RefCell<Option<std::fs::File>> = const { std::cell::RefCell::new(None) };
}

#[inline]
unsafe fn tty_use_margin(tty: *const tty) -> bool {
    unsafe { (*tty).term().flags.intersects(term_flags::TERM_DECSLRM) }
}


/// How long output to a blocked terminal waits before it is tried again.
const TTY_BLOCK_INTERVAL: Duration = Duration::from_millis(100);
const TTY_QUERY_TIMEOUT: i32 = 5;
const TTY_REQUEST_LIMIT: i32 = 30;

#[expect(non_snake_case)]
#[inline]
unsafe fn TTY_BLOCK_START(tty: *const tty) -> u32 {
    unsafe { 1 + ((*tty).state.sx * (*tty).state.sy) * 8 }
}

#[expect(non_snake_case)]
#[inline]
unsafe fn TTY_BLOCK_STOP(tty: *const tty) -> u32 {
    unsafe { 1 + ((*tty).state.sx * (*tty).state.sy) / 8 }
}

/// Open tmux-out-PID.log and copy all terminal output to it from now on.
/// The file is closed on exec, as in C.
pub fn tty_create_log() {
    use std::os::unix::fs::OpenOptionsExt;

    let file = std::fs::File::options()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(format!("tmux-out-{}.log", std::process::id()))
        .ok();
    TTY_LOG.set(file);
}

/// Sets up the tty of client `c` over the client's terminal fd, which
/// the tty keeps a copy of. Returns -1 when the fd is not a terminal or
/// its modes cannot be read.
///
/// # Safety
/// `tty` must be `c`'s tty and `c` a valid client with its fd received.
pub unsafe fn tty_init(tty: *mut tty, c: *mut client) -> i32 {
    unsafe {
        if libc::isatty((*c).fd) == 0 {
            return -1;
        }

        memset0(tty);
        (*tty).client = (*c).id;
        (*tty).fd = (*c).fd;

        std::ptr::write(&raw mut (*tty).event_in, None);
        std::ptr::write(&raw mut (*tty).in_, evbuffer::new());
        std::ptr::write(&raw mut (*tty).event_out, None);
        std::ptr::write(&raw mut (*tty).out, evbuffer::new());
        std::ptr::write(&raw mut (*tty).start_timer, None);
        std::ptr::write(&raw mut (*tty).size_timer, None);
        std::ptr::write(&raw mut (*tty).clipboard_timer, None);
        std::ptr::write(&raw mut (*tty).timer, None);
        std::ptr::write(&raw mut (*tty).key_timer, None);
        std::ptr::write(&raw mut (*tty).key_parser, tty_keys::parser::KeyParser::new());

        (*tty).state.cstyle = screen_cursor_style::SCREEN_CURSOR_DEFAULT;
        (*tty).state.ccolour = -1;
        (*tty).state.fg = -1;
        (*tty).state.bg = -1;
        (*tty).theme_colours = ThemeColours::default();

        if libc::tcgetattr((*tty).fd, &raw mut (*tty).tio) != 0 {
            return -1;
        }

        0
    }
}

pub unsafe fn tty_resize(tty: *mut tty) {
    unsafe {
        let mut ws: libc::winsize = zeroed();
        let mut sx: u32;
        let mut sy: u32;
        let xpixel: u32;
        let ypixel: u32;

        if libc::ioctl((*tty).fd, libc::TIOCGWINSZ, &raw mut ws) != -1 {
            // A zero size means the terminal did not report one. Use 80x24
            // and no pixel size then.
            sx = ws.ws_col as u32;
            xpixel = (ws.ws_xpixel as u32).checked_div(sx).unwrap_or(0);
            if sx == 0 {
                sx = 80;
            }
            sy = ws.ws_row as u32;
            ypixel = (ws.ws_ypixel as u32).checked_div(sy).unwrap_or(0);
            if sy == 0 {
                sy = 24;
            }
            // A terminal that gives no size in pixels (some on Windows)
            // is asked for its size in cells and in pixels, once.
            if (xpixel == 0 || ypixel == 0)
                && (*tty).flags.intersects(tty_flags::TTY_OPENED)
                && !(*tty).queries.window_size
                && (*tty)
                    .term
                    .as_deref()
                    .is_some_and(|term| term.flags.intersects(term_flags::TERM_VT100LIKE))
            {
                tty_puts(tty, c!("\x1b[18t\x1b[14t"));
                (*tty).queries.window_size = true;
                // 3.8 waits for this answer as long as the client
                // lives, and waits 500 ms on every escape meanwhile.
                // Here the question is given up like the others.
                let cid = (*tty).client;
                (*tty).size_timer = timer_add(
                    Duration::from_secs(TTY_QUERY_TIMEOUT as u64),
                    Box::new(move || tty_size_timer_fire(cid)),
                );
            }
        } else {
            sx = 80;
            sy = 24;
            xpixel = 0;
            ypixel = 0;
        }
        // log_debug("%s: %s now %ux%u (%ux%u)", __func__, (*c).name, sx, sy, xpixel, ypixel);
        tty_set_size(tty, sx, sy, xpixel, ypixel);
        tty_invalidate(tty);
    }
}

pub unsafe fn tty_set_size(tty: *mut tty, sx: u32, sy: u32, xpixel: u32, ypixel: u32) {
    unsafe {
        (*tty).state.sx = sx;
        (*tty).state.sy = sy;
        (*tty).xpixel = xpixel;
        (*tty).ypixel = ypixel;
    }
}

/// TTY read callback, invoked when the client fd has data to read.
unsafe fn tty_read_callback_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        let tty = &raw mut (*c).tty;
        let size = (*tty).in_.len();

        let nread = (*tty).in_.read_from_fd((*tty).fd, -1);
        if nread == 0 || nread == -1 {
            if nread == 0 {
                log_debug!("{}: read closed", (*c).name);
            } else {
                log_debug!("{}: read error: {}", (*c).name, strerror(errno!()));
            }
            (*tty).event_in = None;
            server_client_lost(c);
            return;
        }
        log_debug!("{}: read {} bytes (already {})", (*c).name, nread, size);

        while tty_keys_next(c) != 0 {}
    }
}

/// Block-timer callback: checks discard level and re-arms if still above threshold.
unsafe fn tty_timer_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        let tty = &raw mut (*c).tty;

        // log_debug("%s: %zu discarded", (*c).name, (*tty).discarded);

        (*c).flags |= CLIENT_ALLREDRAWFLAGS;
        (*tty).discarded_total += (*tty).discarded;

        if (*tty).discarded < TTY_BLOCK_STOP(tty) as usize {
            (*tty).flags &= !tty_flags::TTY_BLOCK;
            tty_invalidate(tty);
            return;
        }
        (*tty).discarded = 0;
        // Cancel existing handle before re-arming.
        (*tty).timer = None;
        (*tty).timer = timer_add(
            TTY_BLOCK_INTERVAL,
            Box::new(move || tty_timer_fire(cid)),
        );
    }
}

pub unsafe fn tty_block_maybe(tty: *mut tty) -> i32 {
    unsafe {
        let size = (*tty).out.len();

        if size == 0 {
            (*tty).flags &= !tty_flags::TTY_NOBLOCK;
        } else if (*tty).flags.intersects(tty_flags::TTY_NOBLOCK) {
            return 0;
        }

        if size < TTY_BLOCK_START(tty) as usize {
            return 0;
        }

        if (*tty).flags.intersects(tty_flags::TTY_BLOCK) {
            return 1;
        }
        (*tty).flags |= tty_flags::TTY_BLOCK;

        (*tty).out.drain(size);
        (*tty).discarded_total += size;

        let cid = (*tty).client;
        (*tty).discarded = 0;
        (*tty).timer = timer_add(
            TTY_BLOCK_INTERVAL,
            Box::new(move || tty_timer_fire(cid)),
        );
        1
    }
}

/// TTY write callback, invoked when the client fd is writable.
unsafe fn tty_write_callback_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        let tty = &raw mut (*c).tty;

        // Drop the one-shot write handle so we stop getting write-ready events.
        (*tty).event_out = None;

        let nwrite: i32 = (*tty).out.write_to_fd((*tty).fd);
        if nwrite == -1 {
            return;
        }

        if (*c).redraw > 0 {
            if nwrite as usize >= (*c).redraw {
                (*c).redraw = 0;
            } else {
                (*c).redraw -= nwrite as usize;
            }
            log_debug!(
                "{}: waiting for redraw, {} bytes left",
                (*c).name,
                (*c).redraw
            );
        } else if tty_block_maybe(tty) != 0 {
            return;
        }

        if !(*tty).out.is_empty() {
            tty_arm_write(tty, cid);
        }
    }
}

/// Arm the one-shot write event for the tty.
unsafe fn tty_arm_write(tty: *mut tty, cid: ClientId) {
    unsafe {
        if (*tty).event_out.is_none() {
            (*tty).event_out = io_register(
                (*tty).fd,
                EV_WRITE,
                Box::new(move |_fd, _events| tty_write_callback_fire(cid)),
            );
        }
    }
}

/// Opens the terminal of client `c`: its description, input and output.
///
/// # Safety
/// `c` must be a valid client whose tty was set up with `tty_init`.
pub unsafe fn tty_open(c: *mut client) -> Result<(), String> {
    unsafe {
        let tty = &raw mut (*c).tty;

        match tty_term_create(c) {
            Ok(term) => {
                // The utf8 feature makes the client one with UTF-8.
                if term.features().has_utf8() {
                    (*c).flags |= client_flag::UTF8;
                }
                (*tty).utf8 = (*c).flags.intersects(client_flag::UTF8);
                (*tty).term = Some(term);
            }
            Err(cause) => {
                (*tty).term = None;
                tty_close(tty);
                return Err(cause);
            }
        }
        (*tty).flags |= tty_flags::TTY_OPENED;

        (*tty).flags &= !(tty_flags::TTY_NOCURSOR
            | tty_flags::TTY_FREEZE
            | tty_flags::TTY_BLOCK
            | tty_flags::TTY_TIMER);

        let cid = (*c).id;
        (*tty).event_in = io_register(
            (*tty).fd,
            EV_READ,
            Box::new(move |_fd, _events| tty_read_callback_fire(cid)),
        );
        // in_ and out are owned Evbuffer fields, initialized by struct default.
        // Reset them in case tty_open is called after a previous close.
        (*tty).in_ = evbuffer::new();
        (*tty).out = evbuffer::new();

        // Timer is armed on demand (tty_block_maybe), not at open time.

        tty_start_tty(c);
        tty_keys_build(tty);

        Ok(())
    }
}

/// The terminal did not say its size in time: an escape is no longer
/// waited on for the answer. A late answer is still taken.
fn tty_size_timer_fire(cid: ClientId) {
    // SAFETY: the client is looked up by ID in this turn of the loop,
    // and only plain fields of its tty are written.
    unsafe {
        if let Some(c) = client_from_id(cid) {
            (*c).tty.queries.window_size_given_up = true;
            (*c).tty.size_timer = None;
        }
    }
}

/// Start-timer callback: fires once after terminal setup to finalize feature detection.
unsafe fn tty_start_timer_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        let tty = &raw mut (*c).tty;

        log_debug!("{}: start timer fired", (*c).name);
        // Answers update the features when they arrive. Without any
        // the features are settled now.
        if (*tty).queries.none_answered() {
            tty_update_features(c);
        }
        (*tty).queries.answer_all();
        (*tty).queries.wait_fg = false;
        (*tty).queries.wait_bg = false;
    }
}

/// Whether line drawing on `tty` goes through the terminal's alternate
/// character set, from its description and whether it has UTF-8.
///
/// # Safety
/// `tty` must be a valid tty.
unsafe fn tty_acs_needed(tty: *const tty) -> bool {
    // SAFETY: the caller passes a valid tty.
    unsafe {
        (*tty)
            .term
            .as_deref()
            .is_some_and(|term| crate::tty_acs::acs_needed(term, (*tty).utf8))
    }
}

/// Puts client `c`'s terminal into the mode tmux draws in, asks it its
/// questions and ends a mouse drag that was in progress.
///
/// # Safety
/// `c` must be a valid client with an open tty.
pub unsafe fn tty_start_tty(c: *mut client) {
    unsafe {
        let tty = &raw mut (*c).tty;
        let mut tio: libc::termios = zeroed();

        setblocking((*tty).fd, 0);
        // event_in is already registered (io_register in tty_open).

        memcpy__(&raw mut tio, &raw const (*tty).tio);
        tio.c_iflag &= !(libc::IXON
            | libc::IXOFF
            | libc::ICRNL
            | libc::INLCR
            | libc::IGNCR
            | libc::IMAXBEL
            | libc::ISTRIP);
        tio.c_iflag |= libc::IGNBRK;
        tio.c_oflag &= !(libc::OPOST | libc::ONLCR | libc::OCRNL | libc::ONLRET);
        tio.c_lflag &= !(libc::IEXTEN
            | libc::ICANON
            | libc::ECHO
            | libc::ECHOE
            | libc::ECHONL
            | libc::ECHOCTL
            | libc::ECHOPRT
            | libc::ECHOKE
            | libc::ISIG);
        tio.c_cc[libc::VMIN] = 1;
        tio.c_cc[libc::VTIME] = 0;
        if libc::tcsetattr((*tty).fd, libc::TCSANOW, &raw mut tio) == 0 {
            libc::tcflush((*tty).fd, libc::TCOFLUSH);
        }

        if options_get_number_(GLOBAL_OPTIONS, "clear-on-attach") != 0 {
            tty_putcode(tty, tty_code_code::TTYC_SMCUP);
            tty_putcode(tty, tty_code_code::TTYC_CLEAR);
        } else {
            // Stay on the terminal's own screen and scroll what it shows
            // away, so that it is kept in the terminal's scrollback.
            let sy = (*tty).state.sy as i32;
            tty_out(tty, |o| {
                o.putcode_ii(tty_code_code::TTYC_CSR, 0, sy - 1);
                o.putcode_ii(tty_code_code::TTYC_CUP, 0, sy - 1);
                if o.term.has(tty_code_code::TTYC_INDN) {
                    o.putcode_i(tty_code_code::TTYC_INDN, sy + 1);
                } else if o.term.has(tty_code_code::TTYC_IND) {
                    for _ in 0..sy + 1 {
                        o.putcode(tty_code_code::TTYC_IND);
                    }
                } else {
                    o.putcode(tty_code_code::TTYC_CLEAR);
                }
            });
        }
        tty_putcode(tty, tty_code_code::TTYC_SMKX);

        if tty_acs_needed(tty) {
            tty_putcode(tty, tty_code_code::TTYC_ENACS);
        }

        tty_putcode(tty, tty_code_code::TTYC_CNORM);
        if tty_term_has((*tty).term(), tty_code_code::TTYC_KMOUS) {
            tty_puts(tty, c!("\x1b[?1000l\x1b[?1002l\x1b[?1003l"));
            tty_puts(tty, c!("\x1b[?1006l\x1b[?1005l"));
        }
        if tty_term_has((*tty).term(), tty_code_code::TTYC_ENBP) {
            tty_putcode(tty, tty_code_code::TTYC_ENBP);
        }

        let cid = (*tty).client;
        (*tty).start_timer = timer_add(
            Duration::from_secs(TTY_QUERY_TIMEOUT as u64),
            Box::new(move || tty_start_timer_fire(cid)),
        );

        (*tty).flags |= tty_flags::TTY_STARTED;
        tty_invalidate(tty);

        if (*tty).state.ccolour != -1 {
            tty_out(tty, |o| o.force_cursor_colour(-1));
        }

        (*c).mouse.reset_drag();
    }
}

pub unsafe fn tty_send_requests(tty: *mut tty) {
    unsafe {
        if !(*tty).flags.intersects(tty_flags::TTY_STARTED) {
            return;
        }

        if (*tty).term().flags.intersects(term_flags::TERM_VT100LIKE) {
            if !(*tty).queries.have_da {
                tty_puts(tty, c!("\x1b[c"));
            }
            if !(*tty).queries.have_da2 {
                tty_puts(tty, c!("\x1b[>c"));
            }
            if !(*tty).queries.have_xda {
                tty_puts(tty, c!("\x1b[>q"));
            }
            if !(*tty).queries.have_sync {
                tty_puts(tty, c!("\x1b[?2026$p"));
            }
            tty_puts(tty, c!("\x1b]10;?\x1b\\"));
            tty_puts(tty, c!("\x1b]11;?\x1b\\"));
            (*tty).queries.wait_fg = true;
            (*tty).queries.wait_bg = true;
        } else {
            (*tty).queries.answer_all();
        }
        (*tty).last_requests = libc::time(null_mut());
    }
}

pub unsafe fn tty_repeat_requests(tty: *mut tty) {
    unsafe {
        let t = libc::time(null_mut());

        if !(*tty).flags.intersects(tty_flags::TTY_STARTED) {
            return;
        }

        if t - (*tty).last_requests <= TTY_REQUEST_LIMIT as i64 {
            return;
        }
        (*tty).last_requests = t;

        if (*tty).term().flags.intersects(term_flags::TERM_VT100LIKE) {
            tty_puts(tty, c!("\x1b]10;?\x1b\\"));
            tty_puts(tty, c!("\x1b]11;?\x1b\\"));
            (*tty).queries.wait_fg = true;
            (*tty).queries.wait_bg = true;
        }
    }
}

pub unsafe fn tty_stop_tty(tty: *mut tty) {
    unsafe {
        let ws: libc::winsize = zeroed();

        if !(*tty).flags.intersects(tty_flags::TTY_STARTED) {
            return;
        }
        (*tty).flags &= !tty_flags::TTY_STARTED;

        (*tty).start_timer = None;
        (*tty).size_timer = None;

        (*tty).timer = None;
        (*tty).flags &= !tty_flags::TTY_BLOCK;

        (*tty).event_in = None;
        (*tty).event_out = None;

        // Be flexible about error handling and try not kill the server just
        // because the fd is invalid. Things like ssh -t can easily leave us
        // with a dead tty.
        if libc::ioctl((*tty).fd, libc::TIOCGWINSZ, &ws) == -1 {
            return;
        }
        if libc::tcsetattr((*tty).fd, libc::TCSANOW, &(*tty).tio) == -1 {
            return;
        }

        tty_raw(
            tty,
            &tty_term_string_ii(
                (*tty).term(),
                tty_code_code::TTYC_CSR,
                0,
                ws.ws_row as i32 - 1,
            ),
        );
        if tty_acs_needed(tty) {
            tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_RMACS));
        }
        tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_SGR0));
        tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_RMKX));
        let clear_on_attach = options_get_number_(GLOBAL_OPTIONS, "clear-on-attach") != 0;
        if clear_on_attach {
            tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_CLEAR));
        }
        if (*tty).state.cstyle != screen_cursor_style::SCREEN_CURSOR_DEFAULT {
            if tty_term_has((*tty).term(), tty_code_code::TTYC_SE) {
                tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_SE));
            } else if tty_term_has((*tty).term(), tty_code_code::TTYC_SS) {
                tty_raw(
                    tty,
                    &tty_term_string_i((*tty).term(), tty_code_code::TTYC_SS, 0),
                );
            }
        }
        if (*tty).state.ccolour != -1 {
            tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_CR));
        }

        tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_CNORM));
        if tty_term_has((*tty).term(), tty_code_code::TTYC_KMOUS) {
            tty_raw(tty, b"\x1b[?1000l\x1b[?1002l\x1b[?1003l");
            tty_raw(tty, b"\x1b[?1006l\x1b[?1005l");
        }
        if tty_term_has((*tty).term(), tty_code_code::TTYC_DSBP) {
            tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_DSBP));
        }

        tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_DSESC));
        tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_DSFCS));
        tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_DSEKS));

        if tty_use_margin(tty) {
            tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_DSMG));
        }
        if clear_on_attach {
            tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_RMCUP));
        } else {
            tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_CLEAR));
        }

        setblocking((*tty).fd, 1);
    }
}

pub unsafe fn tty_close(tty: *mut tty) {
    unsafe {
        (*tty).key_timer = None;
        tty_stop_tty(tty);

        if (*tty).flags.intersects(tty_flags::TTY_OPENED) {
            (*tty).in_ = evbuffer::new(); // drop and reset
            (*tty).event_in = None;
            (*tty).out = evbuffer::new(); // drop and reset
            (*tty).event_out = None;

            log_debug!(
                "removing term {}",
                String::from_utf8_lossy((*tty).term().name())
            );
            (*tty).term = None;
            tty_keys_free(tty);

            (*tty).flags &= !tty_flags::TTY_OPENED;
        }
    }
}

pub unsafe fn tty_free(tty: *mut tty) {
    unsafe {
        tty_close(tty);
    }
}

/// Turns on what the client's terminal features allow, after they
/// changed (an answer arrived), and redraws the client.
///
/// # Safety
/// `c` must be a valid client with an open tty.
pub unsafe fn tty_update_features(c: *mut client) {
    unsafe {
        let tty = &raw mut (*c).tty;

        tty_term_apply_client_features(c);

        if tty_use_margin(tty) {
            tty_putcode(tty, tty_code_code::TTYC_ENMG);
        }
        if options_get_number_(GLOBAL_OPTIONS, "extended-keys") != 0 {
            tty_puts_(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_ENEKS));
        }
        if options_get_number_(GLOBAL_OPTIONS, "focus-events") != 0 {
            tty_puts_(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_ENFCS));
        }
        tty_puts_(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_ENESC));

        // Features might have changed since the first draw during attach. For
        // example, this happens when DA responses are received.
        server_redraw_client(c);

        tty_invalidate(tty);
    }
}

pub unsafe fn tty_raw(tty: *mut tty, mut s: &[u8]) {
    unsafe {
        for _ in 0..5 {
            let n = libc::write((*tty).fd, s.as_ptr().cast(), s.len());
            if n >= 0 {
                s = &s[n as usize..];
                if s.is_empty() {
                    break;
                }
            } else if n == -1 && errno!() != libc::EAGAIN {
                break;
            }
            libc::usleep(100);
        }
    }
}

/// The sink of a tty's writer: what `tty_add` does with bytes, and the
/// option the writer asks for.
pub(crate) struct TtyBuffer {
    tty: *mut tty,
}

impl TtyBuffer {
    /// A sink that writes to `tty`.
    ///
    /// # Safety
    /// `tty` must be a valid tty with its client for as long as the sink
    /// is used.
    unsafe fn new(tty: *mut tty) -> Self {
        Self { tty }
    }
}

impl TtySink for TtyBuffer {
    fn write(&mut self, bytes: &[u8]) {
        // SAFETY: the tty is valid, as `new` asks. tty_add touches the
        // output buffer, the counters and the write event, and never the
        // state that the writer holds.
        unsafe { tty_add(self.tty, bytes.as_ptr(), bytes.len()) }
    }

    fn utf8(&self) -> bool {
        // SAFETY: the tty is valid, as `new` asks. Its utf8 flag is not
        // part of the state that the writer holds.
        unsafe { (*self.tty).utf8 }
    }

    fn must_arrive(&mut self) {
        // SAFETY: the tty is valid, as `new` asks. Its flags are not
        // part of the state that the writer holds.
        unsafe { (*self.tty).flags |= tty_flags::TTY_NOBLOCK };
    }

    fn italics_as_standout(&self) -> bool {
        // SAFETY: the global options live as long as the server.
        unsafe {
            let s = options_get_string_(GLOBAL_OPTIONS, "default-terminal");
            streq_(s, "screen") || libc::strncmp(s, c!("screen-"), 7) == 0
        }
    }
}

/// Runs `f` with a writer over `tty`: its state, its description and
/// what the client is like.
///
/// # Safety
/// `tty` must be a valid, open tty with its client. `f` must not reach
/// the tty's state by another way.
#[inline]
pub(crate) unsafe fn tty_out<R>(tty: *mut tty, f: impl FnOnce(&mut TtyOut<'_, TtyBuffer>) -> R) -> R {
    unsafe {
        let env = TtyEnv {
            blocked: (*tty).flags.intersects(tty_flags::TTY_BLOCK),
            nocursor: (*tty).flags.intersects(tty_flags::TTY_NOCURSOR),
            started: (*tty).flags.intersects(tty_flags::TTY_STARTED),
            theme_colours: (*tty).theme_colours,
        };
        let mut sink = TtyBuffer::new(tty);
        let mut out = TtyOut {
            st: &mut (*tty).state,
            term: (*tty).term(),
            env,
            sink: &mut sink,
        };
        f(&mut out)
    }
}

/// Writes a capability (`tty_putcode`).
///
/// # Safety
/// `tty` must be a valid, open tty.
pub unsafe fn tty_putcode(tty: *mut tty, code: tty_code_code) {
    unsafe { tty_out(tty, |o| o.putcode(code)) }
}

/// Writes a capability with one number.
///
/// # Safety
/// `tty` must be a valid, open tty.
pub unsafe fn tty_putcode_i(tty: *mut tty, code: tty_code_code, a: i32) {
    unsafe { tty_out(tty, |o| o.putcode_i(code, a)) }
}

/// Writes a capability with two strings, nothing when one is NULL.
///
/// # Safety
/// `tty` must be a valid, open tty and `a` and `b` NULL or C strings.
pub unsafe fn tty_putcode_ss(tty: *mut tty, code: tty_code_code, a: *const u8, b: *const u8) {
    unsafe {
        if !a.is_null() && !b.is_null() {
            let (a, b) = (CStr::from_ptr(a.cast()).to_bytes(), CStr::from_ptr(b.cast()).to_bytes());
            tty_out(tty, |o| o.putcode_ss(code, a, b));
        }
    }
}

/// What a client shows of a writer's target.
enum Shown {
    /// The client shows it, at this place.
    Draw(TtyCtx),
    /// This client does not show it.
    Skip,
    /// Nothing is drawn on any client: the target waits for a redraw.
    Stop,
}

/// The defaults and the palette that a target's cells are drawn with,
/// None for a target that no terminal shows.
///
/// # Safety
/// The panes and clients in the registries must be valid.
unsafe fn tty_target_style(target: WriteTarget) -> Option<(GridCell, *const colour_palette)> {
    unsafe {
        match target {
            WriteTarget::None => None,
            WriteTarget::Pane(id) => {
                let wp = pane_ptr_from_id(Some(id));
                if wp.is_null() {
                    return None;
                }
                let mut defaults = GRID_DEFAULT_CELL;
                tty_default_colours(&raw mut defaults, wp);
                Some((defaults, &raw const (*wp).term.palette))
            }
            WriteTarget::Popup(cid) => {
                let pd = crate::overlay::client_popup(cid)?;
                let mut defaults = (*pd).defaults;
                let palette = &raw const (*pd).palette;
                if defaults.fg == 8 {
                    defaults.fg = (*palette).fg;
                }
                if defaults.bg == 8 {
                    defaults.bg = (*palette).bg;
                }
                Some((defaults, palette))
            }
        }
    }
}

/// Asks for the target to be drawn again in full: a pane is marked for
/// a redraw, a popup's client redraws its overlay.
///
/// # Safety
/// The panes and clients in the registries must be valid.
pub(crate) unsafe fn tty_target_redraw(target: WriteTarget) {
    unsafe {
        match target {
            WriteTarget::None => {}
            WriteTarget::Pane(id) => {
                let wp = pane_ptr_from_id(Some(id));
                if !wp.is_null() {
                    (*wp).flags |= window_pane_flags::PANE_REDRAW;
                }
            }
            WriteTarget::Popup(cid) => {
                if let Some(pd) = crate::overlay::client_popup(cid) {
                    popup_redraw(pd);
                }
            }
        }
    }
}

/// Whether and where client `c` shows `target`, for a command at `pos`
/// (the `set_client_cb` of tmux's `tty_ctx`). `geo` is the pane's
/// geometry when the writer was started with it. With `invisible` a
/// pane counts on every client whose session has its window. A pane
/// on a client that is about to redraw its window is marked for a
/// redraw.
///
/// # Safety
/// `c` must be a valid client with a session, and the panes and
/// clients in the registries valid.
unsafe fn tty_target_shown(
    target: WriteTarget,
    geo: Option<PaneGeometry>,
    pos: &TtyPos,
    c: *mut client,
    invisible: bool,
) -> Shown {
    unsafe {
        let mut ctx = TtyCtx {
            ocx: pos.ocx,
            ocy: pos.ocy,
            orupper: pos.orupper,
            orlower: pos.orlower,
            sx: pos.sx,
            sy: pos.sy,
            ..TtyCtx::default()
        };
        match target {
            WriteTarget::None => Shown::Stop,
            WriteTarget::Pane(id) => {
                let wp = pane_ptr_from_id(Some(id));
                if wp.is_null() {
                    return Shown::Stop;
                }
                // The pane's offset: from the view the writer was
                // started with, or from the pane.
                let (rxoff, ryoff) = geo.map_or(((*wp).xoff, (*wp).yoff), |geo| (geo.xoff, geo.yoff));
                debug_assert_eq!((rxoff, ryoff), ((*wp).xoff, (*wp).yoff));
                (ctx.rxoff, ctx.ryoff) = (rxoff, ryoff);

                if invisible {
                    return if session_has(client_get_session(c), &*window_pane_window(wp)) {
                        Shown::Draw(ctx)
                    } else {
                        Shown::Skip
                    };
                }

                if winlink_window((*client_get_session(c)).curw_id()) != window_pane_window(wp) {
                    return Shown::Skip;
                }
                if pane_layout_cell(wp).is_none() {
                    return Shown::Skip;
                }

                if (*wp)
                    .flags
                    .intersects(window_pane_flags::PANE_REDRAW | window_pane_flags::PANE_DROP)
                {
                    return Shown::Stop;
                }
                if (*c).flags.intersects(client_flag::REDRAWWINDOW) {
                    // Redraw is already deferred to redraw the window,
                    // which will redraw this pane too.
                    (*wp).flags |= window_pane_flags::PANE_REDRAW;
                    return Shown::Stop;
                }

                ctx.bigger = tty_window_offset(
                    &raw mut (*c).tty,
                    &raw mut ctx.wox,
                    &raw mut ctx.woy,
                    &raw mut ctx.wsx,
                    &raw mut ctx.wsy,
                ) != 0;

                ctx.xoff = rxoff;
                ctx.yoff = ryoff;
                if status_at_line(c) == 0 {
                    ctx.yoff += status_line_size(c);
                }
                Shown::Draw(ctx)
            }
            WriteTarget::Popup(cid) => {
                if (*c).id != cid {
                    return Shown::Skip;
                }
                let Some(pd) = crate::overlay::client_popup(cid) else {
                    return Shown::Stop;
                };
                let Some((x, y)) = popup_place(pd, c) else {
                    return Shown::Skip;
                };
                ctx.wsx = (*c).tty.state.sx;
                ctx.wsy = (*c).tty.state.sy;
                (ctx.xoff, ctx.rxoff) = (x, x);
                (ctx.yoff, ctx.ryoff) = (y, y);
                Shown::Draw(ctx)
            }
        }
    }
}

/// Whether anything may be written to client `c` now
/// (`tty_client_ready`). With `invisible` (a string passed through) a
/// client that redraws or is frozen takes it too.
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn tty_client_ready(c: *mut client, invisible: bool) -> bool {
    unsafe {
        if client_get_session(c).is_null() || (*c).tty.term.is_none() {
            return false;
        }
        if (*c).flags.intersects(client_flag::SUSPENDED) {
            return false;
        }

        // If invisible panes are allowed (used for passthrough), don't
        // care if redrawing or frozen.
        if invisible {
            return true;
        }

        if (*c).flags.intersects(client_flag::REDRAWWINDOW) {
            return false;
        }
        if (*c).tty.flags.intersects(tty_flags::TTY_FREEZE) {
            return false;
        }
        true
    }
}

thread_local! {
    /// The clients that show each window, see `src/tty_shown.rs`.
    static SHOWN: std::cell::RefCell<ShownClients> = std::cell::RefCell::new(ShownClients::default());
}

/// The window client `c`'s session shows, None without a session.
///
/// # Safety
/// `c` must be a valid client.
unsafe fn tty_client_window(c: *mut client) -> Option<WindowId> {
    unsafe {
        let s = client_get_session(c);
        if s.is_null() {
            return None;
        }
        let w = winlink_window((*s).curw_id());
        (!w.is_null()).then(|| WindowId((*w).id))
    }
}

/// The live clients that show window `w`, in registry order: those
/// whose session's current window it is. Worked out again only after
/// the links or a client's session changed. Debug builds check the
/// answer against a walk of every client.
///
/// # Safety
/// The clients in the registry must be valid.
unsafe fn tty_shown_clients(w: WindowId) -> Rc<[ClientId]> {
    unsafe {
        let key = ShownKey {
            links: with_links(|l| l.generation()),
            clients: clients_generation(),
        };
        if SHOWN.with_borrow(|shown| shown.stale(key)) {
            let clients: Vec<(ClientId, Option<WindowId>)> =
                clients_iter().map(|c| ((*c).id, tty_client_window(c))).collect();
            SHOWN.with_borrow_mut(|shown| shown.rebuild(key, clients));
        }
        let shown = SHOWN.with_borrow(|shown| shown.clients(w));
        if cfg!(debug_assertions) {
            let walked: Vec<ClientId> = clients_iter()
                .filter(|&c| tty_client_window(c) == Some(w))
                .map(|c| (*c).id)
                .collect();
            let kept: Vec<ClientId> = shown
                .iter()
                .copied()
                .filter(|&id| client_from_id(id).is_some_and(|c| !(*c).flags.intersects(client_flag::DEAD)))
                .collect();
            debug_assert_eq!(kept, walked, "the clients showing @{} are out of date", w.0);
        }
        shown
    }
}

/// Calls `f` for every client that shows `target`, with the place it
/// shows it at (the loop of `tty_write`). A pane's write goes only to
/// the clients that show its window (`tty_shown_clients`), others walk
/// every client.
///
/// # Safety
/// The panes and clients in the registries must be valid. `f` gets
/// valid clients.
unsafe fn tty_each_shown(
    target: WriteTarget,
    geo: Option<PaneGeometry>,
    pos: &TtyPos,
    invisible: bool,
    mut f: impl FnMut(*mut client, TtyCtx),
) {
    unsafe {
        let mut each = |c: *mut client| -> bool {
            if !tty_client_ready(c, invisible) {
                return true;
            }
            match tty_target_shown(target, geo, pos, c, invisible) {
                Shown::Stop => false,
                Shown::Skip => true,
                Shown::Draw(ctx) => {
                    f(c, ctx);
                    true
                }
            }
        };
        match target {
            WriteTarget::None => {}
            // A string passed through goes to every client whose
            // session has the window, shown or not.
            WriteTarget::Pane(id) if !invisible => {
                let wp = pane_ptr_from_id(Some(id));
                if wp.is_null() {
                    return;
                }
                let w = WindowId((*window_pane_window(wp)).id);
                for &cid in tty_shown_clients(w).iter() {
                    let Some(c) = client_from_id(cid) else { continue };
                    if (*c).flags.intersects(client_flag::DEAD) {
                        continue;
                    }
                    if !each(c) {
                        break;
                    }
                }
            }
            _ => {
                for c in clients_iter() {
                    if !each(c) {
                        break;
                    }
                }
            }
        }
    }
}

/// Runs command `cmd` on the terminals of the clients that show
/// `target` (`tty_write`). `s` is the target's screen after the change
/// and `pos` its cursor and region before it.
///
/// # Safety
/// The panes and clients in the registries must be valid.
pub(crate) unsafe fn tty_write(
    target: WriteTarget,
    geo: Option<PaneGeometry>,
    pos: &TtyPos,
    cmd: &TtyCmd<'_>,
    s: &screen,
) {
    unsafe {
        let Some((defaults, palette)) = tty_target_style(target) else {
            return;
        };
        let invisible = matches!(
            cmd,
            TtyCmd::RawString {
                allow_invisible_panes: true,
                ..
            }
        );
        let style = tty_out_style(&raw const defaults, palette, s.hyperlinks_ptr().unwrap_or(null_mut()));
        tty_each_shown(target, geo, pos, invisible, |c, ctx| {
            // Nothing lies over a popup, anything else is drawn under
            // what lies over the client.
            let overlay = match target {
                WriteTarget::Popup(_) => None,
                _ => overlay_cut(c),
            };
            let draw = Draw {
                ctx,
                style,
                screen: s,
                overlay: overlay.as_ref().map(|o| o as &dyn Overlay),
            };
            if tty_out(&raw mut (*c).tty, |o| o.command(cmd, &draw)) == Outcome::Redraw {
                tty_target_redraw(target);
            }
        });
    }
}

/// Starts a synchronized update on the clients that show `target`
/// (`tty_cmd_syncstart`). `overlay` says the target is not a pane, and
/// `sync` that the update is asked for (a command that moves the
/// cursor, or a pane that is not the active one).
///
/// # Safety
/// The panes and clients in the registries must be valid.
pub(crate) unsafe fn tty_write_sync(
    target: WriteTarget,
    geo: Option<PaneGeometry>,
    pos: &TtyPos,
    overlay: bool,
    sync: bool,
) {
    unsafe {
        tty_each_shown(target, geo, pos, false, |c, _| {
            // An overlay starts only if requested. A pane always starts
            // when an overlay lies over it.
            if sync || (!overlay && (*c).overlay.is_some()) {
                tty_sync_start(&raw mut (*c).tty);
            }
        });
    }
}

/// Draws image `im`, just stored in the target's screen, on the
/// clients that show `target`.
///
/// # Safety
/// `im` must be a valid image, and the panes and clients in the
/// registries valid.
#[cfg(feature = "sixel")]
pub(crate) unsafe fn tty_write_image(
    target: WriteTarget,
    geo: Option<PaneGeometry>,
    pos: &TtyPos,
    im: *mut image,
) {
    unsafe {
        tty_each_shown(target, geo, pos, false, |c, ctx| {
            tty_sixelimage(&raw mut (*c).tty, &ctx, im);
        });
    }
}

/// Draws the images of screen `s` of pane `wp` on client `c`, after a
/// redraw of the pane.
///
/// # Safety
/// `c`, `wp` and `s` must be valid.
#[cfg(feature = "sixel")]
pub unsafe fn tty_draw_images(c: *mut client, wp: *mut window_pane, s: *mut screen) {
    unsafe {
        if winlink_window((*client_get_session(c)).curw_id()) != window_pane_window(wp) {
            return;
        }
        if pane_layout_cell(wp).is_none() {
            return;
        }
        for &im in &(*s).images {
            let mut ctx = TtyCtx {
                ocx: (*im).px,
                ocy: (*im).py,
                orlower: (*s).rlower,
                orupper: (*s).rupper,
                xoff: (*wp).xoff,
                rxoff: (*wp).xoff,
                yoff: (*wp).yoff,
                ryoff: (*wp).yoff,
                sx: (*wp).sx,
                sy: (*wp).sy,
                ..TtyCtx::default()
            };
            ctx.bigger = tty_window_offset(
                &raw mut (*c).tty,
                &raw mut ctx.wox,
                &raw mut ctx.woy,
                &raw mut ctx.wsx,
                &raw mut ctx.wsy,
            ) != 0;
            if status_at_line(c) == 0 {
                ctx.yoff += status_line_size(c);
            }
            tty_sixelimage(&raw mut (*c).tty, &ctx, im);
        }
    }
}

/// Draws image `im` at the place `ctx` gives on a terminal: as sixel
/// where the terminal has it and its cell size is known, otherwise
/// the image's text (`tty_cmd_sixelimage`).
///
/// # Safety
/// `tty` must be a valid, open tty and `im` a valid image.
#[cfg(feature = "sixel")]
unsafe fn tty_sixelimage(tty: *mut tty, ctx: &TtyCtx, im: *mut image) {
    use crate::image_sixel::{sixel_free, sixel_print, sixel_scale, sixel_size_in_cells};

    unsafe {
        let si: *mut sixel_image = (*im).data;
        let mut new: *mut sixel_image = null_mut();
        let data: *mut u8;
        let mut size = 0;

        let fallback = (!(*tty).term().flags.intersects(term_flags::TERM_SIXEL)
            && !tty_term_has((*tty).term(), tty_code_code::TTYC_SXL))
            || (*tty).xpixel == 0
            || (*tty).ypixel == 0;

        let (sx, sy) = sixel_size_in_cells(&*si);
        log_debug!("tty_cmd_sixelimage: image is {sx}x{sy}");
        let Some(at) = ctx.clamp_area(ctx.ocx, ctx.ocy, sx, sy) else {
            return;
        };
        log_debug!(
            "tty_cmd_sixelimage: clamping to {},{}-{},{} fallback={fallback}",
            at.i,
            at.j,
            at.rx,
            at.ry
        );

        if fallback {
            data = xstrdup((*im).fallback).as_ptr();
            size = strlen(data);
        } else {
            new = sixel_scale(si, (*tty).xpixel, (*tty).ypixel, at.i, at.j, at.rx, at.ry, 0);
            if new.is_null() {
                return;
            }

            data = sixel_print(new, si, &raw mut size);
        }
        if !data.is_null() {
            log_debug!("tty_cmd_sixelimage: {} bytes: {}", size, _s(data));
            tty_region_off(tty);
            tty_margin_off(tty);
            tty_cursor(tty, at.x, at.y);

            (*tty).flags |= tty_flags::TTY_NOBLOCK;
            tty_add(tty, data, size);
            tty_invalidate(tty);
            free_(data);
        }

        if !fallback {
            sixel_free(new);
        }
    }
}

/// Sets the clipboards that `flags` names to the `len` bytes at `buf`
/// (`tty_set_selection`).
///
/// # Safety
/// `tty` must be a valid tty, `flags` a C string and `buf` valid for
/// `len` bytes.
pub unsafe fn tty_set_selection(tty: *mut tty, flags: *const u8, buf: *const u8, len: usize) {
    unsafe {
        if !(*tty).flags.intersects(tty_flags::TTY_STARTED) {
            return;
        }
        let flags = CStr::from_ptr(flags.cast()).to_bytes();
        let data = std::slice::from_raw_parts(buf, len);
        tty_out(tty, |o| o.set_selection(flags, data));
    }
}


pub unsafe fn tty_add(tty: *mut tty, buf: *const u8, len: usize) {
    unsafe {
        if (*tty).flags.intersects(tty_flags::TTY_BLOCK) {
            (*tty).discarded += len;
            return;
        }

        (*tty).out.add(std::slice::from_raw_parts(buf, len));
        (*tty).written += len;

        TTY_LOG.with_borrow_mut(|log| {
            if let Some(log) = log {
                _ = std::io::Write::write(log, std::slice::from_raw_parts(buf, len));
            }
        });
        if (*tty).flags.intersects(tty_flags::TTY_STARTED) {
            tty_arm_write(tty, (*tty).client);
        }
    }
}

pub unsafe fn tty_puts(tty: *mut tty, s: *const u8) {
    unsafe {
        if *s != b'\0' {
            tty_add(tty, s, strlen(s));
        }
    }
}

pub unsafe fn tty_puts_(tty: *mut tty, s: &[u8]) {
    unsafe {
        if !s.is_empty() {
            tty_add(tty, s.as_ptr(), s.len());
        }
    }
}


pub unsafe fn tty_set_title(tty: *mut tty, title: *const u8) {
    unsafe {
        if !tty_term_has((*tty).term(), tty_code_code::TTYC_TSL)
            || !tty_term_has((*tty).term(), tty_code_code::TTYC_FSL)
        {
            return;
        }

        tty_putcode(tty, tty_code_code::TTYC_TSL);
        tty_puts(tty, title);
        tty_putcode(tty, tty_code_code::TTYC_FSL);
    }
}

/// Tells the terminal a progress bar's state and progress, when it has
/// the Spb capability (`tty_set_progress_bar`).
///
/// # Safety
/// `tty` must be a valid, open tty.
pub unsafe fn tty_set_progress_bar(tty: *mut tty, bar: progress_bar) {
    unsafe {
        tty_out(tty, |o| {
            if o.term.has(tty_code_code::TTYC_SPB) {
                o.putcode_ii(tty_code_code::TTYC_SPB, bar.state as i32, bar.progress);
            }
        });
    }
}

pub unsafe fn tty_set_path(tty: *mut tty, title: *const u8) {
    unsafe {
        if !tty_term_has((*tty).term(), tty_code_code::TTYC_SWD)
            || !tty_term_has((*tty).term(), tty_code_code::TTYC_FSL)
        {
            return;
        }

        tty_putcode(tty, tty_code_code::TTYC_SWD);
        tty_puts(tty, title);
        tty_putcode(tty, tty_code_code::TTYC_FSL);
    }
}


/// Sets the terminal's modes to `mode`, with the cursor as screen `s`
/// asks when it is not NULL (`tty_update_mode`).
///
/// # Safety
/// `tty` must be a valid, open tty and `s` NULL or a valid screen.
pub unsafe fn tty_update_mode(tty: *mut tty, mode: mode_flag, s: *mut screen) {
    unsafe {
        let look = (!s.is_null()).then(|| CursorLook {
            ccolour: (*s).ccolour,
            default_ccolour: (*s).default_ccolour,
            cstyle: (*s).cstyle,
            default_cstyle: (*s).default_cstyle,
            default_mode: (*s).default_mode,
        });
        tty_out(tty, |o| o.update_mode(mode, look.as_ref()));
    }
}


/// Is this window bigger than the terminal?
pub unsafe fn tty_window_bigger(c: *mut client) -> bool {
    unsafe {
        let tty = &raw mut (*c).tty;
        let w = winlink_window((*client_get_session(c)).curw_id());

        (*tty).state.sx < (*w).state.sx || (*tty).state.sy - status_line_size(c) < (*w).state.sy
    }
}

/// What offset should this window be drawn at?
pub unsafe fn tty_window_offset(
    tty: *mut tty,
    ox: *mut u32,
    oy: *mut u32,
    sx: *mut u32,
    sy: *mut u32,
) -> i32 {
    unsafe {
        *ox = (*tty).oox;
        *oy = (*tty).ooy;
        *sx = (*tty).osx;
        *sy = (*tty).osy;

        (*tty).oflag
    }
}

/// What offset should this window be drawn at?
pub unsafe fn tty_window_offset1(
    c: *mut client,
    ox: *mut u32,
    oy: *mut u32,
    sx: *mut u32,
    sy: *mut u32,
) -> i32 {
    unsafe {
        let tty = &raw mut (*c).tty;
        let w = winlink_window((*client_get_session(c)).curw_id());
        let wp = server_client_get_pane(c);
        let cx: u32;
        let cy: u32;

        let lines: u32 = status_line_size(c);

        if (*tty).state.sx >= (*w).state.sx && (*tty).state.sy - lines >= (*w).state.sy {
            *ox = 0;
            *oy = 0;
            *sx = (*w).state.sx;
            *sy = (*w).state.sy;

            (*c).pan_window = None;
            return 0;
        }

        *sx = (*tty).state.sx;
        *sy = (*tty).state.sy - lines;

        if (*c).pan_window == Some(WindowId((*w).id)) {
            if *sx >= (*w).state.sx {
                (*c).pan_ox = 0;
            } else if (*c).pan_ox + *sx > (*w).state.sx {
                (*c).pan_ox = (*w).state.sx - *sx;
            }
            *ox = (*c).pan_ox;
            if *sy >= (*w).state.sy {
                (*c).pan_oy = 0;
            } else if (*c).pan_oy + *sy > (*w).state.sy {
                (*c).pan_oy = (*w).state.sy - *sy;
            }
            *oy = (*c).pan_oy;
            return 1;
        }

        if !(*(*wp).screen).mode.intersects(mode_flag::MODE_CURSOR) {
            *ox = 0;
            *oy = 0;
        } else {
            cx = (*wp).xoff + (*(*wp).screen).cx;
            cy = (*wp).yoff + (*(*wp).screen).cy;

            if cx < *sx {
                *ox = 0;
            } else if cx > (*w).state.sx - *sx {
                *ox = (*w).state.sx - *sx;
            } else {
                *ox = cx - *sx / 2;
            }

            if cy < *sy {
                *oy = 0;
            } else if cy > (*w).state.sy - *sy {
                *oy = (*w).state.sy - *sy;
            } else {
                // The cursor's row is the last one shown (3.8).
                *oy = cy - *sy + 1;
            }
        }

        (*c).pan_window = None;
        1
    }
}

/// Update stored offsets for a window and redraw if necessary.
pub unsafe fn tty_update_window_offset(w: *mut window) {
    unsafe {
        for c in clients_iter() {
            if !client_get_session(c).is_null()
                && (*client_get_session(c)).curw().is_some()
                && winlink_window((*client_get_session(c)).curw_id()) == w
            {
                tty_update_client_offset(c);
            }
        }
    }
}

/// Update stored offsets for a client and redraw if necessary.
pub unsafe fn tty_update_client_offset(c: *mut client) {
    unsafe {
        let mut ox: u32 = 0;
        let mut oy: u32 = 0;
        let mut sx: u32 = 0;
        let mut sy: u32 = 0;

        if !(*c).flags.intersects(client_flag::TERMINAL) {
            return;
        }

        (*c).tty.oflag = tty_window_offset1(
            c,
            &raw mut ox,
            &raw mut oy,
            &raw mut sx,
            &raw mut sy,
        );
        if ox == (*c).tty.oox && oy == (*c).tty.ooy && sx == (*c).tty.osx && sy == (*c).tty.osy {
            return;
        }

        log_debug!(
            "{}: {} offset has changed ({},{} {}x{} -> {},{} {}x{})",
            "tty_update_client_offset",
            (*c).name,
            (*c).tty.oox,
            (*c).tty.ooy,
            (*c).tty.osx,
            (*c).tty.osy,
            ox,
            oy,
            sx,
            sy,
        );

        (*c).tty.oox = ox;
        (*c).tty.ooy = oy;
        (*c).tty.osx = sx;
        (*c).tty.osy = sy;

        (*c).flags |= client_flag::REDRAWWINDOW | client_flag::REDRAWSTATUS;
    }
}


/// The parts of `nx` cells from `px` on row `py` of client `c` that its
/// overlay leaves visible.
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn tty_check_overlay_range(c: *mut client, px: u32, py: u32, nx: u32, r: &mut VisibleRanges) {
    unsafe { crate::overlay::overlay_visible(c, px, py, nx, r) }
}


pub unsafe fn tty_sync_start(tty: *mut tty) {
    unsafe {
        if (*tty).flags.intersects(tty_flags::TTY_BLOCK) {
            return;
        }
        if (*tty).flags.intersects(tty_flags::TTY_SYNCING) {
            return;
        }
        (*tty).flags |= tty_flags::TTY_SYNCING;

        if tty_term_has((*tty).term(), tty_code_code::TTYC_SYNC) {
            
            tty_putcode_i(tty, tty_code_code::TTYC_SYNC, 1);
        }
    }
}

pub unsafe fn tty_sync_end(tty: *mut tty) {
    unsafe {
        if (*tty).flags.intersects(tty_flags::TTY_BLOCK) {
            return;
        }
        if !(*tty).flags.intersects(tty_flags::TTY_SYNCING) {
            return;
        }
        (*tty).flags &= !tty_flags::TTY_SYNCING;

        if tty_term_has((*tty).term(), tty_code_code::TTYC_SYNC) {
            
            tty_putcode_i(tty, tty_code_code::TTYC_SYNC, 2);
        }
    }
}


/// Turns every style off (`tty_reset`).
///
/// # Safety
/// `tty` must be a valid, open tty.
pub unsafe fn tty_reset(tty: *mut tty) {
    unsafe {
        tty_out(tty, |o| {
            o.reset();
        });
    }
}


/// Forgets what tmux believes about the terminal and puts a started
/// terminal into a known state (`tty_invalidate`).
///
/// # Safety
/// `tty` must be a valid tty, open when it is started.
pub unsafe fn tty_invalidate(tty: *mut tty) {
    unsafe {
        if (*tty).flags.intersects(tty_flags::TTY_STARTED) {
            tty_out(tty, |o| o.invalidate(true));
        } else {
            // A tty that is not started may have no description.
            (*tty).state.forget();
            (*tty).state.mode = mode_flag::MODE_CURSOR;
        }
    }
}


/// Turn off the scroll region.
///
/// # Safety
/// `tty` must be a valid, open tty.
pub unsafe fn tty_region_off(tty: *mut tty) {
    unsafe {
        tty_out(tty, |o| {
            o.region_off();
        });
    }
}


/// Turn off margin.
///
/// # Safety
/// `tty` must be a valid, open tty.
pub unsafe fn tty_margin_off(tty: *mut tty) {
    unsafe {
        tty_out(tty, |o| {
            o.margin_off();
        });
    }
}


// Set margin at absolute position.


// Move the cursor, unless it would wrap itself when the next character is
// printed.


// Move cursor inside pane.


// Move cursor to absolute position.

/// Moves the cursor to column `cx` of row `cy` (`tty_cursor`).
///
/// # Safety
/// `tty` must be a valid, open tty.
pub unsafe fn tty_cursor(tty: *mut tty, cx: u32, cy: u32) {
    unsafe { tty_out(tty, |o| o.cursor(cx, cy)) }
}


/// The style context as the writer takes it.
///
/// # Safety
/// `defaults` must be a valid cell, and `palette` and `hl` NULL or
/// valid, all for the lifetime of the result.
pub(crate) unsafe fn tty_out_style<'a>(
    defaults: *const GridCell,
    palette: *const colour_palette,
    hl: *mut hyperlinks,
) -> OutStyle<'a> {
    unsafe {
        OutStyle {
            defaults: &*defaults,
            palette: ptr_to_ref(palette),
            links: ptr_to_ref(hl.cast_const()).map(|hl| hl as &dyn tty_out::TtyLinks),
        }
    }
}


pub unsafe fn tty_window_default_style(gc: *mut GridCell, wp: *mut window_pane) {
    unsafe {
        memcpy__(gc, &raw const GRID_DEFAULT_CELL);
        (*gc).fg = (*wp).term.palette.fg;
        (*gc).bg = (*wp).term.palette.bg;
    }
}

pub unsafe fn tty_default_colours(gc: *mut GridCell, wp: *mut window_pane) {
    unsafe {
        let oo = (*wp).options;

        memcpy__(gc, &raw const GRID_DEFAULT_CELL);

        if (*wp).flags.intersects(window_pane_flags::PANE_STYLECHANGED) {
            // log_debug("%%%u: style changed", (*wp).id);
            (*wp).flags &= !window_pane_flags::PANE_STYLECHANGED;

            let ft = format_create(
                null_mut(),
                null_mut(),
                (FORMAT_PANE | (*wp).id) as i32,
                format_flags::FORMAT_NOJOBS,
            );
            format_defaults(ft, null_mut(), None, None, NonNull::new(wp));
            tty_window_default_style(&raw mut (*wp).cached_active_gc, wp);
            style_add(&mut (*wp).cached_active_gc,
                oo,
                "window-active-style",
                ft,
            );
            tty_window_default_style(&raw mut (*wp).cached_gc, wp);
            style_add(&mut (*wp).cached_gc, oo, "window-style", ft);
            format_free(ft);
        }

        if (*gc).fg == 8 {
            if wp == window_active_pane(window_pane_window(wp)) && (*wp).cached_active_gc.fg != 8 {
                (*gc).fg = (*wp).cached_active_gc.fg;
            } else {
                (*gc).fg = (*wp).cached_gc.fg;
            }
        }

        if (*gc).bg == 8 {
            if wp == window_active_pane(window_pane_window(wp)) && (*wp).cached_active_gc.bg != 8 {
                (*gc).bg = (*wp).cached_active_gc.bg;
            } else {
                (*gc).bg = (*wp).cached_gc.bg;
            }
        }
    }
}


/// Clipboard query timeout callback: clears OSC 52 query state.
unsafe fn tty_clipboard_query_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };

        (*c).tty.queries.clipboard = false;
    }
}

pub unsafe fn tty_clipboard_query(tty: *mut tty) {
    unsafe {
        if (!(*tty).flags.intersects(tty_flags::TTY_STARTED))
            || (*tty).queries.clipboard
        {
            return;
        }
        tty_putcode_ss(tty, tty_code_code::TTYC_MS, c!(""), c!("?"));

        let cid = (*tty).client;
        (*tty).queries.clipboard = true;
        (*tty).clipboard_timer = timer_add(
            Duration::from_secs(TTY_QUERY_TIMEOUT as u64),
            Box::new(move || tty_clipboard_query_fire(cid)),
        );
    }
}
