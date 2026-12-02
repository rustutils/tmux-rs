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

use crate::tty_out::{CursorLook, OutStyle, TtyEnv, TtyOut, TtySink};
use crate::*;
use crate::compat::b64::b64_ntop;
use crate::options_::*;

thread_local! {
    /// The file all terminal output is copied to, with -vv.
    static TTY_LOG: std::cell::RefCell<Option<std::fs::File>> = const { std::cell::RefCell::new(None) };
}

#[inline]
unsafe fn tty_use_margin(tty: *const tty) -> bool {
    unsafe { (*tty).term().flags.intersects(term_flags::TERM_DECSLRM) }
}

#[inline]
unsafe fn tty_full_width(tty: *const tty, ctx: *const tty_ctx) -> bool {
    unsafe { (*ctx).xoff == 0 && (*ctx).sx >= (*tty).state.sx }
}

const TTY_BLOCK_INTERVAL: libc::suseconds_t = 100_000; // 100 millis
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

pub unsafe fn tty_init(tty: *mut tty, c: *mut client) -> i32 {
    unsafe {
        if libc::isatty((*c).fd) == 0 {
            return -1;
        }

        memset0(tty);
        (*tty).client = c;

        std::ptr::write(&raw mut (*tty).event_in, None);
        std::ptr::write(&raw mut (*tty).in_, evbuffer::new());
        std::ptr::write(&raw mut (*tty).event_out, None);
        std::ptr::write(&raw mut (*tty).out, evbuffer::new());
        std::ptr::write(&raw mut (*tty).start_timer, None);
        std::ptr::write(&raw mut (*tty).clipboard_timer, None);
        std::ptr::write(&raw mut (*tty).timer, None);
        std::ptr::write(&raw mut (*tty).key_timer, None);

        (*tty).state.cstyle = screen_cursor_style::SCREEN_CURSOR_DEFAULT;
        (*tty).state.ccolour = -1;
        (*tty).state.fg = -1;
        (*tty).state.bg = -1;

        if libc::tcgetattr((*c).fd, &raw mut (*tty).tio) != 0 {
            return -1;
        }

        0
    }
}

pub unsafe fn tty_resize(tty: *mut tty) {
    unsafe {
        let c = (*tty).client;
        let mut ws: libc::winsize = zeroed();
        let mut sx: u32;
        let mut sy: u32;
        let xpixel: u32;
        let ypixel: u32;

        if libc::ioctl((*c).fd, libc::TIOCGWINSZ, &raw mut ws) != -1 {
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
        let name = (*c).name;
        let size = (*tty).in_.len();

        let nread = (*tty).in_.read_from_fd((*c).fd, -1);
        if nread == 0 || nread == -1 {
            if nread == 0 {
                log_debug!("{}: read closed", _s(name));
            } else {
                log_debug!("{}: read error: {}", _s(name), strerror(errno!()));
            }
            (*tty).event_in = None;
            server_client_lost(c);
            return;
        }
        log_debug!("{}: read {} bytes (already {})", _s(name), nread, size);

        while tty_keys_next(tty) != 0 {}
    }
}

/// Block-timer callback: checks discard level and re-arms if still above threshold.
unsafe fn tty_timer_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        let tty = &raw mut (*c).tty;

        // log_debug("%s: %zu discarded", (*c).name, (*tty).discarded);

        (*c).flags |= CLIENT_ALLREDRAWFLAGS;
        (*c).discarded += (*tty).discarded;

        if (*tty).discarded < TTY_BLOCK_STOP(tty) as usize {
            (*tty).flags &= !tty_flags::TTY_BLOCK;
            tty_invalidate(tty);
            return;
        }
        (*tty).discarded = 0;
        // Cancel existing handle before re-arming.
        (*tty).timer = None;
        (*tty).timer = timer_add(
            Duration::from_micros(TTY_BLOCK_INTERVAL as u64),
            Box::new(move || tty_timer_fire(cid)),
        );
    }
}

pub unsafe fn tty_block_maybe(tty: *mut tty) -> i32 {
    unsafe {
        let c = (*tty).client;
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

        // log_debug("%s: can't keep up, %zu discarded", (*c).name, size);

        (*tty).out.drain(size);
        (*c).discarded += size;

        let cid = (*c).id;
        (*tty).discarded = 0;
        (*tty).timer = timer_add(
            Duration::from_micros(TTY_BLOCK_INTERVAL as u64),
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

        let nwrite: i32 = (*tty).out.write_to_fd((*c).fd);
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
                _s((*c).name),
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
        let c = (*tty).client;
        if (*tty).event_out.is_none() {
            (*tty).event_out = io_register(
                (*c).fd,
                EV_WRITE,
                Box::new(move |_fd, _events| tty_write_callback_fire(cid)),
            );
        }
    }
}

pub unsafe fn tty_open(tty: *mut tty) -> Result<(), String> {
    unsafe {
        let c = (*tty).client;

        match tty_term_create(c) {
            Ok(term) => {
                // The utf8 feature makes the client one with UTF-8.
                if term.features().has_utf8() {
                    (*c).flags |= client_flag::UTF8;
                }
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
            (*c).fd,
            EV_READ,
            Box::new(move |_fd, _events| tty_read_callback_fire(cid)),
        );
        // in_ and out are owned Evbuffer fields, initialized by struct default.
        // Reset them in case tty_open is called after a previous close.
        (*tty).in_ = evbuffer::new();
        (*tty).out = evbuffer::new();

        // Timer is armed on demand (tty_block_maybe), not at open time.

        tty_start_tty(tty);
        tty_keys_build(tty);

        Ok(())
    }
}

/// Start-timer callback: fires once after terminal setup to finalize feature detection.
unsafe fn tty_start_timer_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        let tty = &raw mut (*c).tty;

        log_debug!("{}: start timer fired", _s((*c).name));
        if (*tty)
            .flags
            .intersects(tty_flags::TTY_HAVEDA | tty_flags::TTY_HAVEDA2 | tty_flags::TTY_HAVEXDA)
        {
            tty_update_features(tty);
        }
        (*tty).flags |= TTY_ALL_REQUEST_FLAGS;
    }
}

pub unsafe fn tty_start_tty(tty: *mut tty) {
    unsafe {
        let c = (*tty).client;
        let mut tio: libc::termios = zeroed();

        setblocking((*c).fd, 0);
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
        if libc::tcsetattr((*c).fd, libc::TCSANOW, &raw mut tio) == 0 {
            libc::tcflush((*c).fd, libc::TCOFLUSH);
        }

        tty_putcode(tty, tty_code_code::TTYC_SMCUP);

        tty_putcode(tty, tty_code_code::TTYC_SMKX);
        tty_putcode(tty, tty_code_code::TTYC_CLEAR);

        if tty_acs_needed(tty) {
            // log_debug("%s: using capabilities for ACS", (*c).name);
            tty_putcode(tty, tty_code_code::TTYC_ENACS);
        } else {
            // log_debug("%s: using UTF-8 for ACS", (*c).name);
        }

        tty_putcode(tty, tty_code_code::TTYC_CNORM);
        if tty_term_has((*tty).term(), tty_code_code::TTYC_KMOUS) {
            tty_puts(tty, c!("\x1b[?1000l\x1b[?1002l\x1b[?1003l"));
            tty_puts(tty, c!("\x1b[?1006l\x1b[?1005l"));
        }
        if tty_term_has((*tty).term(), tty_code_code::TTYC_ENBP) {
            tty_putcode(tty, tty_code_code::TTYC_ENBP);
        }

        let cid = (*c).id;
        (*tty).start_timer = timer_add(
            Duration::from_secs(TTY_QUERY_TIMEOUT as u64),
            Box::new(move || tty_start_timer_fire(cid)),
        );

        (*tty).flags |= tty_flags::TTY_STARTED;
        tty_invalidate(tty);

        if (*tty).state.ccolour != -1 {
            tty_out(tty, |o| o.force_cursor_colour(-1));
        }

        (*tty).mouse_drag_flag = 0;
        (*tty).mouse_drag_update = None;
        (*tty).mouse_drag_release = None;
    }
}

pub unsafe fn tty_send_requests(tty: *mut tty) {
    unsafe {
        if !(*tty).flags.intersects(tty_flags::TTY_STARTED) {
            return;
        }

        if (*tty).term().flags.intersects(term_flags::TERM_VT100LIKE) {
            // TODO I think the original C code has a bug and it should be as follows, double check
            if !(*tty).flags.intersects(tty_flags::TTY_HAVEDA) {
                tty_puts(tty, c!("\x1b[c"));
            }
            if !(*tty).flags.intersects(tty_flags::TTY_HAVEDA2) {
                tty_puts(tty, c!("\x1b[>c"));
            }
            if !(*tty).flags.intersects(tty_flags::TTY_HAVEXDA) {
                tty_puts(tty, c!("\x1b[>q"));
            }
            tty_puts(tty, c!("\x1b]10;?\x1b\\"));
            tty_puts(tty, c!("\x1b]11;?\x1b\\"));
        } else {
            (*tty).flags |= TTY_ALL_REQUEST_FLAGS;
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
        }
    }
}

pub unsafe fn tty_stop_tty(tty: *mut tty) {
    unsafe {
        let c = (*tty).client;
        let ws: libc::winsize = zeroed();

        if !(*tty).flags.intersects(tty_flags::TTY_STARTED) {
            return;
        }
        (*tty).flags &= !tty_flags::TTY_STARTED;

        (*tty).start_timer = None;

        (*tty).timer = None;
        (*tty).flags &= !tty_flags::TTY_BLOCK;

        (*tty).event_in = None;
        (*tty).event_out = None;

        // Be flexible about error handling and try not kill the server just
        // because the fd is invalid. Things like ssh -t can easily leave us
        // with a dead tty.
        if libc::ioctl((*c).fd, libc::TIOCGWINSZ, &ws) == -1 {
            return;
        }
        if libc::tcsetattr((*c).fd, libc::TCSANOW, &(*tty).tio) == -1 {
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
        tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_CLEAR));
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

        if (*tty).term().flags.intersects(term_flags::TERM_VT100LIKE) {
            tty_raw(tty, b"\x1b[?7727l");
        }
        tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_DSFCS));
        tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_DSEKS));

        if tty_use_margin(tty) {
            tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_DSMG));
        }
        tty_raw(tty, tty_term_string((*tty).term(), tty_code_code::TTYC_RMCUP));

        setblocking((*c).fd, 1);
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

pub unsafe fn tty_update_features(tty: *mut tty) {
    unsafe {
        let c = (*tty).client;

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
        if (*tty).term().flags.intersects(term_flags::TERM_VT100LIKE) {
            tty_puts(tty, c!("\x1b[?7727h"));
        }

        // Features might have changed since the first draw during attach. For
        // example, this happens when DA responses are received.
        server_redraw_client(c);

        tty_invalidate(tty);
    }
}

pub unsafe fn tty_raw(tty: *mut tty, mut s: &[u8]) {
    unsafe {
        let c = (*tty).client;

        for _ in 0..5 {
            let n = libc::write((*c).fd, s.as_ptr().cast(), s.len());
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

#[cfg(debug_assertions)]
thread_local! {
    /// While set, bytes for a terminal are kept here and not written.
    static TTY_CAPTURE: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
}

/// The sink of a tty's writer: what `tty_add` does with bytes, and the
/// option the writer asks for.
struct TtyBuffer {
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
unsafe fn tty_out<R>(tty: *mut tty, f: impl FnOnce(&mut TtyOut<'_, TtyBuffer>) -> R) -> R {
    unsafe {
        let env = TtyEnv {
            utf8: (*(*tty).client).flags.intersects(client_flag::UTF8),
            blocked: (*tty).flags.intersects(tty_flags::TTY_BLOCK),
            nocursor: (*tty).flags.intersects(tty_flags::TTY_NOCURSOR),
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

/// Writes a capability with two numbers.
///
/// # Safety
/// `tty` must be a valid, open tty.
pub unsafe fn tty_putcode_ii(tty: *mut tty, code: tty_code_code, a: i32, b: i32) {
    unsafe { tty_out(tty, |o| o.putcode_ii(code, a, b)) }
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

pub unsafe fn tty_add(tty: *mut tty, buf: *const u8, len: usize) {
    unsafe {
        let c = (*tty).client;

        // The comparison of the old cursor move with the new one (debug
        // builds) takes the bytes of both here.
        #[cfg(debug_assertions)]
        if TTY_CAPTURE.with_borrow_mut(|capture| match capture {
            Some(bytes) => {
                bytes.extend_from_slice(std::slice::from_raw_parts(buf, len));
                true
            }
            None => false,
        }) {
            return;
        }

        if (*tty).flags.intersects(tty_flags::TTY_BLOCK) {
            (*tty).discarded += len;
            return;
        }

        (*tty).out.add(std::slice::from_raw_parts(buf, len));
        // log_debug("%s: %.*s", (*c).name, (int)len, buf);
        (*c).written += len;

        TTY_LOG.with_borrow_mut(|log| {
            if let Some(log) = log {
                _ = std::io::Write::write(log, std::slice::from_raw_parts(buf, len));
            }
        });
        if (*tty).flags.intersects(tty_flags::TTY_STARTED) {
            tty_arm_write(tty, (*c).id);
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

/// Writes one character at the cursor (`tty_putc`).
///
/// # Safety
/// `tty` must be a valid, open tty.
pub unsafe fn tty_putc(tty: *mut tty, ch: u8) {
    unsafe { tty_out(tty, |o| o.putc(ch)) }
}

/// Writes `len` bytes of text that take `width` columns (`tty_putn`).
///
/// # Safety
/// `tty` must be a valid, open tty and `buf` readable for `len` bytes.
pub unsafe fn tty_putn(tty: *mut tty, buf: *const c_void, len: usize, width: u32) {
    unsafe {
        let buf = std::slice::from_raw_parts(buf.cast::<u8>(), len);
        tty_out(tty, |o| o.putn(buf, width));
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


/// Writes `code` with the count `n`, or `code1` that often
/// (`tty_emulate_repeat`).
///
/// # Safety
/// `tty` must be a valid, open tty.
pub unsafe fn tty_emulate_repeat(tty: *mut tty, code: tty_code_code, code1: tty_code_code, n: u32) {
    unsafe { tty_out(tty, |o| o.emulate_repeat(code, code1, n)) }
}

/// Write `n` spaces.
///
/// # Safety
/// `tty` must be a valid, open tty.
pub unsafe fn tty_repeat_space(tty: *mut tty, n: u32) {
    unsafe { tty_out(tty, |o| o.repeat_space(n)) }
}

/// Is this window bigger than the terminal?
pub unsafe fn tty_window_bigger(tty: *mut tty) -> bool {
    unsafe {
        let c = (*tty).client;
        let w = winlink_window((*client_get_session(c)).curw_id());

        (*tty).state.sx < (*w).sx || (*tty).state.sy - status_line_size(c) < (*w).sy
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
    tty: *mut tty,
    ox: *mut u32,
    oy: *mut u32,
    sx: *mut u32,
    sy: *mut u32,
) -> i32 {
    unsafe {
        let c = (*tty).client;
        let w = winlink_window((*client_get_session(c)).curw_id());
        let wp = server_client_get_pane(c);
        let cx: u32;
        let cy: u32;

        let lines: u32 = status_line_size(c);

        if (*tty).state.sx >= (*w).sx && (*tty).state.sy - lines >= (*w).sy {
            *ox = 0;
            *oy = 0;
            *sx = (*w).sx;
            *sy = (*w).sy;

            (*c).pan_window = null_mut();
            return 0;
        }

        *sx = (*tty).state.sx;
        *sy = (*tty).state.sy - lines;

        if (*c).pan_window.cast() == w {
            if *sx >= (*w).sx {
                (*c).pan_ox = 0;
            } else if (*c).pan_ox + *sx > (*w).sx {
                (*c).pan_ox = (*w).sx - *sx;
            }
            *ox = (*c).pan_ox;
            if *sy >= (*w).sy {
                (*c).pan_oy = 0;
            } else if (*c).pan_oy + *sy > (*w).sy {
                (*c).pan_oy = (*w).sy - *sy;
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
            } else if cx > (*w).sx - *sx {
                *ox = (*w).sx - *sx;
            } else {
                *ox = cx - *sx / 2;
            }

            if cy < *sy {
                *oy = 0;
            } else if cy > (*w).sy - *sy {
                *oy = (*w).sy - *sy;
            } else {
                *oy = cy - *sy / 2;
            }
        }

        (*c).pan_window = null_mut();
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
            &raw mut (*c).tty,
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
            _s((*c).name),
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

/// Is the region large enough to be worth redrawing once later rather than
/// probably several times now? Currently yes if it is more than 50% of the
/// pane.
pub unsafe fn tty_large_region(_tty: *mut tty, ctx: *const tty_ctx) -> bool {
    unsafe { (*ctx).orlower - (*ctx).orupper >= (*ctx).sy / 2 }
}

/// Return if BCE is needed but the terminal doesn't have it - it'll need to be emulated.
///
/// # Safety
/// `tty` must be a valid, open tty and `gc` a valid cell.
pub unsafe fn tty_fake_bce(tty: *const tty, gc: *const GridCell, bg: u32) -> bool {
    unsafe { tty_out::fake_bce((*tty).term(), &*gc, bg) }
}


/// Redraw scroll region using data from screen (already updated).
///
/// Used when CSR not supported, or window is a pane that doesn't
/// take up the full width of the terminal.
pub unsafe fn tty_redraw_region(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        let c = (*tty).client;

        // If region is large, schedule a redraw.
        // In most cases this is likely to be followed by some more scrolling.
        if tty_large_region(tty, ctx) {
            log_debug!("tty_redraw_region: {} large redraw", _s((*c).name));
            (*ctx).redraw_cb.unwrap()(ctx);
            return;
        }

        for i in (*ctx).orupper..=(*ctx).orlower {
            tty_draw_pane(tty, ctx, i);
        }
    }
}

/// Is this position visible in the pane?
#[expect(clippy::needless_bool)]
pub unsafe fn tty_is_visible(
    _tty: *mut tty,
    ctx: *const tty_ctx,
    px: u32,
    py: u32,
    nx: u32,
    ny: u32,
) -> bool {
    unsafe {
        let xoff = (*ctx).rxoff + px;
        let yoff = (*ctx).ryoff + py;

        if !(*ctx).flags.contains(tty_ctx_flags::WINDOW_BIGGER) {
            true
        } else if xoff + nx <= (*ctx).wox
            || xoff >= (*ctx).wox + (*ctx).wsx
            || yoff + ny <= (*ctx).woy
            || yoff >= (*ctx).woy + (*ctx).wsy
        {
            false
        } else {
            true
        }
    }
}

/// Clamp line position to visible part of pane.
pub unsafe fn tty_clamp_line(
    tty: *mut tty,
    ctx: *const tty_ctx,
    px: u32,
    py: u32,
    nx: u32,
    i: *mut u32,
    x: *mut u32,
    rx: *mut u32,
    ry: *mut u32,
) -> bool {
    unsafe {
        let xoff = (*ctx).rxoff + px;

        if !tty_is_visible(tty, ctx, px, py, nx, 1) {
            return false;
        }
        *ry = (*ctx).yoff + py - (*ctx).woy;

        if xoff >= (*ctx).wox && xoff + nx <= (*ctx).wox + (*ctx).wsx {
            // All visible.
            *i = 0;
            *x = (*ctx).xoff + px - (*ctx).wox;
            *rx = nx;
        } else if xoff < (*ctx).wox && xoff + nx > (*ctx).wox + (*ctx).wsx {
            // Both left and right not visible.
            *i = (*ctx).wox;
            *x = 0;
            *rx = (*ctx).wsx;
        } else if xoff < (*ctx).wox {
            // Left not visible.
            *i = (*ctx).wox - ((*ctx).xoff + px);
            *x = 0;
            *rx = nx - *i;
        } else {
            // Right not visible.
            *i = 0;
            *x = ((*ctx).xoff + px) - (*ctx).wox;
            *rx = (*ctx).wsx - *x;
        }
        if *rx > nx {
            panic!("tty_clamp_line: x too big, {} > {}", *rx, nx);
        }

        true
    }
}

/// Clear a line: `nx` columns from `px` of row `py`, where no overlay
/// covers them (`tty_clear_line`).
///
/// # Safety
/// `tty` must be a valid, open tty and `defaults` a valid cell.
pub unsafe fn tty_clear_line(
    tty: *mut tty,
    defaults: *const GridCell,
    py: u32,
    px: u32,
    nx: u32,
    bg: u32,
) {
    unsafe {
        // Nothing to clear.
        if nx == 0 {
            return;
        }

        // What an overlay leaves of the columns is asked before the
        // writer borrows the tty's state.
        let visible = (*(*tty).client).overlay_check.is_some().then(|| {
            let mut r = VisibleRanges::new();
            tty_check_overlay_range(tty, px, py, nx, &mut r);
            r
        });
        tty_out(tty, |o| o.clear_line(&*defaults, py, px, nx, bg, visible.as_ref()));
    }
}


/// Clears `nx` columns from `px` of row `py` of a pane, in the part
/// that is in the client's view and that no overlay covers.
pub unsafe fn tty_clear_pane_line(
    tty: *mut tty,
    ctx: *const tty_ctx,
    py: u32,
    px: u32,
    nx: u32,
    bg: u32,
) {
    unsafe {
        let c = (*tty).client;

        let mut i = 0;
        let mut x = 0;
        let mut rx = 0;
        let mut ry = 0;

        log_debug!(
            "tty_clear_pane_line: {}, {} at {},{}",
            _s((*c).name),
            nx,
            px,
            py
        );

        if tty_clamp_line(
            tty,
            ctx,
            px,
            py,
            nx,
            &raw mut i,
            &raw mut x,
            &raw mut rx,
            &raw mut ry,
        ) {
            // Without an overlay all of it is visible.
            if (*c).overlay_check.is_none() {
                tty_clear_line(tty, &raw const (*ctx).defaults, ry, x, rx, bg);
                return;
            }
            let mut r = VisibleRanges::new();
            tty_check_overlay_range(tty, x, ry, rx, &mut r);
            for ri in r.iter() {
                tty_clear_line(tty, &raw const (*ctx).defaults, ry, ri.px, ri.nx, bg);
            }
        }
    }
}

/// Clamp area position to visible part of pane.
pub unsafe fn tty_clamp_area(
    tty: *mut tty,
    ctx: *const tty_ctx,
    px: u32,
    py: u32,
    nx: u32,
    ny: u32,
    i: *mut u32,
    j: *mut u32,
    x: *mut u32,
    y: *mut u32,
    rx: *mut u32,
    ry: *mut u32,
) -> bool {
    unsafe {
        let xoff = (*ctx).rxoff + px;
        let yoff = (*ctx).ryoff + py;

        if !tty_is_visible(tty, ctx, px, py, nx, ny) {
            return false;
        }

        if xoff >= (*ctx).wox && xoff + nx <= (*ctx).wox + (*ctx).wsx {
            // All visible.
            *i = 0;
            *x = (*ctx).xoff + px - (*ctx).wox;
            *rx = nx;
        } else if xoff < (*ctx).wox && xoff + nx > (*ctx).wox + (*ctx).wsx {
            // Both left and right not visible.
            *i = (*ctx).wox;
            *x = 0;
            *rx = (*ctx).wsx;
        } else if xoff < (*ctx).wox {
            // Left not visible.
            *i = (*ctx).wox - ((*ctx).xoff + px);
            *x = 0;
            *rx = nx - *i;
        } else {
            // Right not visible.
            *i = 0;
            *x = ((*ctx).xoff + px) - (*ctx).wox;
            *rx = (*ctx).wsx - *x;
        }
        if *rx > nx {
            panic!("tty_clamp_area: x too big, {} > {}", *rx, nx);
        }

        if yoff >= (*ctx).woy && yoff + ny <= (*ctx).woy + (*ctx).wsy {
            // All visible.
            *j = 0;
            *y = (*ctx).yoff + py - (*ctx).woy;
            *ry = ny;
        } else if yoff < (*ctx).woy && yoff + ny > (*ctx).woy + (*ctx).wsy {
            // Both top and bottom not visible.
            *j = (*ctx).woy;
            *y = 0;
            *ry = (*ctx).wsy;
        } else if yoff < (*ctx).woy {
            // Top not visible.
            *j = (*ctx).woy - ((*ctx).yoff + py);
            *y = 0;
            *ry = ny - *j;
        } else {
            // Bottom not visible.
            *j = 0;
            *y = ((*ctx).yoff + py) - (*ctx).woy;
            *ry = (*ctx).wsy - *y;
        }
        if *ry > ny {
            panic!("tty_clamp_area: y too big, {} > {}", *ry, ny);
        }

        true
    }
}

/// Clear an area: `nx` columns from `px` in `ny` rows from `py`
/// (`tty_clear_area`).
///
/// # Safety
/// `tty` must be a valid, open tty and `defaults` a valid cell.
pub unsafe fn tty_clear_area(
    tty: *mut tty,
    defaults: *const GridCell,
    py: u32,
    ny: u32,
    px: u32,
    nx: u32,
    bg: u32,
) {
    unsafe {
        // Nothing to clear.
        if nx == 0 || ny == 0 {
            return;
        }

        // Under an overlay no escape sequence is used, and every line
        // has its own visible parts.
        if (*(*tty).client).overlay_check.is_some() {
            for yy in py..(py + ny) {
                tty_clear_line(tty, defaults, yy, px, nx, bg);
            }
            return;
        }
        tty_out(tty, |o| o.clear_area(&*defaults, py, ny, px, nx, bg));
    }
}


/// Clear an area in a pane.
pub unsafe fn tty_clear_pane_area(
    tty: *mut tty,
    ctx: *const tty_ctx,
    py: u32,
    ny: u32,
    px: u32,
    nx: u32,
    bg: u32,
) {
    unsafe {
        let mut i: u32 = 0;
        let mut j: u32 = 0;
        let mut x: u32 = 0;
        let mut y: u32 = 0;
        let mut rx: u32 = 0;
        let mut ry: u32 = 0;

        if tty_clamp_area(
            tty,
            ctx,
            px,
            py,
            nx,
            ny,
            &raw mut i,
            &raw mut j,
            &raw mut x,
            &raw mut y,
            &raw mut rx,
            &raw mut ry,
        ) {
            tty_clear_area(tty, &raw const (*ctx).defaults, y, ry, x, rx, bg);
        }
    }
}

/// The style context of a tty command: the defaults and palette of what
/// it draws and the hyperlinks of its screen.
///
/// # Safety
/// `ctx` and its screen must be valid.
pub unsafe fn tty_ctx_style(ctx: *const tty_ctx) -> tty_style_ctx {
    unsafe { tty_style_ctx::of((*ctx).s, &raw const (*ctx).defaults, (*ctx).palette) }
}

/// Redraws row `py` of the command's screen, in the parts that are in
/// the client's view and that no overlay covers.
pub unsafe fn tty_draw_pane(tty: *mut tty, ctx: *const tty_ctx, py: u32) {
    unsafe {
        let s = (*ctx).s;
        let nx = (*ctx).sx;
        let mut i: u32 = 0;
        let mut x: u32 = 0;
        let mut rx: u32 = 0;
        let mut ry: u32 = 0;

        // log_debug("%s: %s %u %d", __func__, (*(*tty).client).name, py, (*ctx).bigger);

        if !(*ctx).flags.contains(tty_ctx_flags::WINDOW_BIGGER) {
            tty_draw_line_visible(tty, s, 0, py, nx, (*ctx).xoff, (*ctx).yoff + py, &tty_ctx_style(ctx));
            return;
        }
        if tty_clamp_line(
            tty,
            ctx,
            0,
            py,
            nx,
            &raw mut i,
            &raw mut x,
            &raw mut rx,
            &raw mut ry,
        ) {
            tty_draw_line_visible(tty, s, i, py, rx, x, ry, &tty_ctx_style(ctx));
        }
    }
}

/// Draws part of a line of the screen again: `num` cells from the
/// command's position.
pub unsafe fn tty_cmd_redrawline(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        let mut i: u32 = 0;
        let mut x: u32 = 0;
        let mut rx: u32 = 0;
        let mut ry: u32 = 0;

        if tty_clamp_line(
            tty,
            ctx,
            (*ctx).ocx,
            (*ctx).ocy,
            (*ctx).num,
            &raw mut i,
            &raw mut x,
            &raw mut rx,
            &raw mut ry,
        ) {
            tty_draw_line_visible(
                tty,
                (*ctx).s,
                (*ctx).ocx + i,
                (*ctx).ocy,
                rx,
                x,
                ry,
                &tty_ctx_style(ctx),
            );
        }
    }
}

/// The cell to draw for `gc` on this terminal: the cell itself if the
/// terminal can show it, otherwise an ACS character or underscores.
///
/// # Safety
/// `tty` (with its client) and `gc` must be valid.
pub unsafe fn tty_check_codeset(tty: *mut tty, gc: *const GridCell) -> GridCell {
    unsafe {
        // Characters less than 0x7f are always fine, no matter what.
        if (*gc).data.size == 1 && (*gc).data.data[0] < 0x7f {
            return *gc;
        }
        // A tab is spaces.
        if (*gc).flags.intersects(GridFlag::TAB) {
            return *gc;
        }

        // UTF-8 terminal and a UTF-8 character - fine.
        if (*(*tty).client).flags.intersects(client_flag::UTF8) {
            return *gc;
        }
        let mut new = *gc;

        // See if this can be mapped to an ACS character.
        let size = ((*gc).data.size as usize).min((*gc).data.data.len());
        if let Some(c) = tty_acs::acs_reverse_get(&(&(*gc).data.data)[..size]) {
            new.data = Utf8Data::single(c);
            new.attr |= GridAttr::GRID_ATTR_CHARSET;
            return new;
        }

        // Replace by the right number of underscores.
        new.data.size = (*gc).data.width.min(UTF8_SIZE as u8);
        new.data.data[..new.data.size as usize].fill(b'_');
        new
    }
}

/// How many of the `nx` columns from `px` on row `py` an overlay leaves
/// visible.
#[inline(never)]
pub unsafe fn tty_overlay_columns(tty: *mut tty, px: u32, py: u32, nx: u32) -> u32 {
    unsafe {
        let mut r = VisibleRanges::new();
        tty_check_overlay_range(tty, px, py, nx, &mut r);
        r.columns()
    }
}

/// Check if a single character is obstructed by the overlay and return a boolean.
///
/// This is asked for every cell that is drawn, so the common case of no
/// overlay is decided here and inlined, and the ranges are left to
/// `tty_overlay_columns`.
#[inline]
pub unsafe fn tty_check_overlay(tty: *mut tty, px: u32, py: u32) -> bool {
    unsafe {
        if (*(*tty).client).overlay_check.is_none() {
            return true;
        }
        // With a single character, if there is anything visible (that is,
        // the range is not empty), it must be that character.
        tty_overlay_columns(tty, px, py, 1) != 0
    }
}

/// Return parts of the input range which are visible.
pub unsafe fn tty_check_overlay_range(
    tty: *mut tty,
    px: u32,
    py: u32,
    nx: u32,
    r: &mut VisibleRanges,
) {
    unsafe {
        let c = (*tty).client;

        if let Some(overlay_check) = (*c).overlay_check {
            overlay_check(c, (*c).overlay_data, px, py, nx, r);
        } else {
            r.set_whole(px, nx);
        }
    }
}

/// Update context for client.
#[cfg(feature = "sixel")]
pub unsafe fn tty_set_client_cb(ttyctx: *mut tty_ctx, c: *mut client) -> i32 {
    unsafe {
        let wp: *mut window_pane = (*ttyctx).arg.cast();

        if winlink_window((*client_get_session(c)).curw_id()) != window_pane_window(wp) {
            return 0;
        }
        if pane_layout_cell(wp).is_null() {
            return 0;
        }

        // Set the properties relevant to the current client.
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

        (*ttyctx).yoff = (*wp).yoff;
        (*ttyctx).ryoff = (*wp).yoff;
        if status_at_line(c) == 0 {
            (*ttyctx).yoff += status_line_size(c);
        }

        1
    }
}

#[cfg(feature = "sixel")]
pub unsafe fn tty_draw_images(c: *mut client, wp: *mut window_pane, s: *mut screen) {
    unsafe {
        for &im in &(*s).images {
            let mut ttyctx: tty_ctx = zeroed();
            memset0(&raw mut ttyctx);

            // Set the client independent properties.
            ttyctx.ocx = (*im).px;
            ttyctx.ocy = (*im).py;

            ttyctx.orlower = (*s).rlower;
            ttyctx.orupper = (*s).rupper;

            ttyctx.xoff = (*wp).xoff;
            ttyctx.rxoff = (*wp).xoff;
            ttyctx.sx = (*wp).sx;
            ttyctx.sy = (*wp).sy;

            ttyctx.ptr = im.cast();
            ttyctx.arg = wp.cast();
            ttyctx.set_client_cb = Some(tty_set_client_cb);
            ttyctx.flags |= tty_ctx_flags::INVISIBLE_PANES;
            tty_write_one(tty_cmd_sixelimage, c, &raw mut ttyctx);
        }
    }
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
            // log_debug("%s sync start", (*(*tty).client).name);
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
            // log_debug("%s sync end", (*(*tty).client).name);
            tty_putcode_i(tty, tty_code_code::TTYC_SYNC, 2);
        }
    }
}

pub unsafe fn tty_client_ready(ctx: *const tty_ctx, c: *mut client) -> bool {
    unsafe {
        if client_get_session(c).is_null() || (*c).tty.term.is_none() {
            return false;
        }
        if (*c).flags.intersects(client_flag::SUSPENDED) {
            return false;
        }

        // If invisible panes are allowed (used for passthrough), don't care if
        // redrawing or frozen.
        if (*ctx).flags.contains(tty_ctx_flags::INVISIBLE_PANES) {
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

pub unsafe fn tty_write(cmdfn: unsafe fn(*mut tty, *const tty_ctx), ctx: *mut tty_ctx) {
    unsafe {
        let Some(set_client_cb) = (*ctx).set_client_cb else {
            return;
        };

        for c in clients_iter() {
            if tty_client_ready(ctx, c) {
                let state = set_client_cb(ctx, c);
                if state == -1 {
                    break;
                }
                if state == 0 {
                    continue;
                }
                cmdfn(&raw mut (*c).tty, ctx);
            }
        }
    }
}

/// Only write to the incoming tty instead of every client.
#[cfg(feature = "sixel")]
pub unsafe fn tty_write_one(
    cmdfn: unsafe fn(*mut tty, *const tty_ctx),
    c: *mut client,
    ctx: *mut tty_ctx,
) {
    unsafe {
        let Some(set_client_cb) = (*ctx).set_client_cb else {
            return;
        };
        if set_client_cb(ctx, c) == 1 {
            cmdfn(&raw mut (*c).tty, ctx);
        }
    }
}

pub unsafe fn tty_cmd_insertcharacter(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        let c = (*tty).client;

        if (*ctx).flags.contains(tty_ctx_flags::WINDOW_BIGGER)
            || !tty_full_width(tty, ctx)
            || tty_fake_bce(tty, &(*ctx).defaults, (*ctx).bg)
            || (!tty_term_has((*tty).term(), tty_code_code::TTYC_ICH)
                && !tty_term_has((*tty).term(), tty_code_code::TTYC_ICH1))
            || (*c).overlay_check.is_some()
        {
            tty_draw_pane(tty, ctx, (*ctx).ocy);
            return;
        }

        tty_default_attributes(
            tty,
            &raw const (*ctx).defaults,
            (*ctx).palette,
            (*ctx).bg,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        tty_cursor_pane(tty, ctx, (*ctx).ocx, (*ctx).ocy);

        tty_emulate_repeat(
            tty,
            tty_code_code::TTYC_ICH,
            tty_code_code::TTYC_ICH1,
            (*ctx).num,
        );
    }
}

pub unsafe fn tty_cmd_deletecharacter(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        let c = (*tty).client;

        if (*ctx).flags.contains(tty_ctx_flags::WINDOW_BIGGER)
            || !tty_full_width(tty, ctx)
            || tty_fake_bce(tty, &raw const (*ctx).defaults, (*ctx).bg)
            || (!tty_term_has((*tty).term(), tty_code_code::TTYC_DCH)
                && !tty_term_has((*tty).term(), tty_code_code::TTYC_DCH1))
            || (*c).overlay_check.is_some()
        {
            tty_draw_pane(tty, ctx, (*ctx).ocy);
            return;
        }

        tty_default_attributes(
            tty,
            &raw const (*ctx).defaults,
            (*ctx).palette,
            (*ctx).bg,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        tty_cursor_pane(tty, ctx, (*ctx).ocx, (*ctx).ocy);

        tty_emulate_repeat(
            tty,
            tty_code_code::TTYC_DCH,
            tty_code_code::TTYC_DCH1,
            (*ctx).num,
        );
    }
}

pub unsafe fn tty_cmd_clearcharacter(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        tty_default_attributes(
            tty,
            &raw const (*ctx).defaults,
            (*ctx).palette,
            (*ctx).bg,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        tty_clear_pane_line(tty, ctx, (*ctx).ocy, (*ctx).ocx, (*ctx).num, (*ctx).bg);
    }
}

pub unsafe fn tty_cmd_insertline(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        let c = (*tty).client;

        if (*ctx).flags.contains(tty_ctx_flags::WINDOW_BIGGER)
            || !tty_full_width(tty, ctx)
            || tty_fake_bce(tty, &raw const (*ctx).defaults, (*ctx).bg)
            || !tty_term_has((*tty).term(), tty_code_code::TTYC_CSR)
            || !tty_term_has((*tty).term(), tty_code_code::TTYC_IL1)
            || (*ctx).sx == 1
            || (*ctx).sy == 1
            || (*c).overlay_check.is_some()
        {
            tty_redraw_region(tty, ctx);
            return;
        }

        tty_default_attributes(
            tty,
            &(*ctx).defaults,
            (*ctx).palette,
            (*ctx).bg,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        tty_region_pane(tty, ctx, (*ctx).orupper, (*ctx).orlower);
        tty_margin_off(tty);
        tty_cursor_pane(tty, ctx, (*ctx).ocx, (*ctx).ocy);

        tty_emulate_repeat(
            tty,
            tty_code_code::TTYC_IL,
            tty_code_code::TTYC_IL1,
            (*ctx).num,
        );
        (*tty).state.cx = u32::MAX;
        (*tty).state.cy = u32::MAX;
    }
}

pub unsafe fn tty_cmd_deleteline(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        let c = (*tty).client;

        if (*ctx).flags.contains(tty_ctx_flags::WINDOW_BIGGER)
            || !tty_full_width(tty, ctx)
            || tty_fake_bce(tty, &raw const (*ctx).defaults, (*ctx).bg)
            || !tty_term_has((*tty).term(), tty_code_code::TTYC_CSR)
            || !tty_term_has((*tty).term(), tty_code_code::TTYC_DL1)
            || (*ctx).sx == 1
            || (*ctx).sy == 1
            || (*c).overlay_check.is_some()
        {
            tty_redraw_region(tty, ctx);
            return;
        }

        tty_default_attributes(
            tty,
            &(*ctx).defaults,
            (*ctx).palette,
            (*ctx).bg,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        tty_region_pane(tty, ctx, (*ctx).orupper, (*ctx).orlower);
        tty_margin_off(tty);
        tty_cursor_pane(tty, ctx, (*ctx).ocx, (*ctx).ocy);

        tty_emulate_repeat(
            tty,
            tty_code_code::TTYC_DL,
            tty_code_code::TTYC_DL1,
            (*ctx).num,
        );
        (*tty).state.cx = u32::MAX;
        (*tty).state.cy = u32::MAX;
    }
}

#[expect(dead_code)]
unsafe fn tty_cmd_clearline(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        tty_default_attributes(
            tty,
            &raw const (*ctx).defaults,
            (*ctx).palette,
            (*ctx).bg,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        tty_clear_pane_line(tty, ctx, (*ctx).ocy, 0, (*ctx).sx, (*ctx).bg);
    }
}

#[expect(dead_code)]
unsafe fn tty_cmd_clearendofline(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        let nx = (*ctx).sx - (*ctx).ocx;

        tty_default_attributes(
            tty,
            &raw const (*ctx).defaults,
            (*ctx).palette,
            (*ctx).bg,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        tty_clear_pane_line(tty, ctx, (*ctx).ocy, (*ctx).ocx, nx, (*ctx).bg);
    }
}

#[expect(dead_code)]
unsafe fn tty_cmd_clearstartofline(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        tty_default_attributes(
            tty,
            &raw const (*ctx).defaults,
            (*ctx).palette,
            (*ctx).bg,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        tty_clear_pane_line(tty, ctx, (*ctx).ocy, 0, (*ctx).ocx + 1, (*ctx).bg);
    }
}

pub unsafe fn tty_cmd_reverseindex(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        let c = (*tty).client;

        if (*ctx).ocy != (*ctx).orupper {
            return;
        }

        if (*ctx).flags.contains(tty_ctx_flags::WINDOW_BIGGER)
            || (!tty_full_width(tty, ctx) && !tty_use_margin(tty))
            || tty_fake_bce(tty, &raw const (*ctx).defaults, 8)
            || !tty_term_has((*tty).term(), tty_code_code::TTYC_CSR)
            || (!tty_term_has((*tty).term(), tty_code_code::TTYC_RI)
                && !tty_term_has((*tty).term(), tty_code_code::TTYC_RIN))
            || (*ctx).sx == 1
            || (*ctx).sy == 1
            || (*c).overlay_check.is_some()
        {
            tty_redraw_region(tty, ctx);
            return;
        }

        tty_default_attributes(
            tty,
            &raw const (*ctx).defaults,
            (*ctx).palette,
            (*ctx).bg,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        tty_region_pane(tty, ctx, (*ctx).orupper, (*ctx).orlower);
        tty_margin_pane(tty, ctx);
        tty_cursor_pane(tty, ctx, (*ctx).ocx, (*ctx).orupper);

        if tty_term_has((*tty).term(), tty_code_code::TTYC_RI) {
            tty_putcode(tty, tty_code_code::TTYC_RI);
        } else {
            tty_putcode_i(tty, tty_code_code::TTYC_RIN, 1);
        }
    }
}

#[expect(dead_code)]
unsafe fn tty_cmd_linefeed(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        let c = (*tty).client;

        if (*ctx).ocy != (*ctx).orlower {
            return;
        }

        if (*ctx).flags.contains(tty_ctx_flags::WINDOW_BIGGER)
            || (!tty_full_width(tty, ctx) && !tty_use_margin(tty))
            || tty_fake_bce(tty, &raw const (*ctx).defaults, 8)
            || !tty_term_has((*tty).term(), tty_code_code::TTYC_CSR)
            || (*ctx).sx == 1
            || (*ctx).sy == 1
            || (*c).overlay_check.is_some()
        {
            tty_redraw_region(tty, ctx);
            return;
        }

        tty_default_attributes(
            tty,
            &(*ctx).defaults,
            (*ctx).palette,
            (*ctx).bg,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        tty_region_pane(tty, ctx, (*ctx).orupper, (*ctx).orlower);
        tty_margin_pane(tty, ctx);

        // If we want to wrap a pane while using margins, the cursor needs to
        // be exactly on the right of the region. If the cursor is entirely off
        // the edge - move it back to the right. Some terminals are funny about
        // this and insert extra spaces, so only use the right if margins are
        // enabled.
        if (*ctx).xoff + (*ctx).ocx > (*tty).state.rright {
            if !tty_use_margin(tty) {
                tty_cursor(tty, 0, (*ctx).yoff + (*ctx).ocy);
            } else {
                tty_cursor(tty, (*tty).state.rright, (*ctx).yoff + (*ctx).ocy);
            }
        } else {
            tty_cursor_pane(tty, ctx, (*ctx).ocx, (*ctx).ocy);
        }

        tty_putc(tty, b'\n');
    }
}

pub unsafe fn tty_cmd_scrollup(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        let c = (*tty).client;

        if (*ctx).flags.contains(tty_ctx_flags::WINDOW_BIGGER)
            || (!tty_full_width(tty, ctx) && !tty_use_margin(tty))
            || tty_fake_bce(tty, &raw const (*ctx).defaults, 8)
            || !tty_term_has((*tty).term(), tty_code_code::TTYC_CSR)
            || (*ctx).sx == 1
            || (*ctx).sy == 1
            || (*c).overlay_check.is_some()
        {
            tty_redraw_region(tty, ctx);
            return;
        }

        tty_default_attributes(
            tty,
            &(*ctx).defaults,
            (*ctx).palette,
            (*ctx).bg,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        tty_region_pane(tty, ctx, (*ctx).orupper, (*ctx).orlower);
        tty_margin_pane(tty, ctx);

        if (*ctx).num == 1 || !tty_term_has((*tty).term(), tty_code_code::TTYC_INDN) {
            if !tty_use_margin(tty) {
                tty_cursor(tty, 0, (*tty).state.rlower);
            } else {
                tty_cursor(tty, (*tty).state.rright, (*tty).state.rlower);
            }
            for _ in 0..(*ctx).num {
                tty_putc(tty, b'\n');
            }
        } else {
            if (*tty).state.cy == u32::MAX {
                tty_cursor(tty, 0, 0);
            } else {
                tty_cursor(tty, 0, (*tty).state.cy);
            }
            tty_putcode_i(tty, tty_code_code::TTYC_INDN, (*ctx).num as i32);
        }
    }
}

pub unsafe fn tty_cmd_scrolldown(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        let c = (*tty).client;

        if (*ctx).flags.contains(tty_ctx_flags::WINDOW_BIGGER)
            || (!tty_full_width(tty, ctx) && !tty_use_margin(tty))
            || tty_fake_bce(tty, &raw const (*ctx).defaults, 8)
            || !tty_term_has((*tty).term(), tty_code_code::TTYC_CSR)
            || (!tty_term_has((*tty).term(), tty_code_code::TTYC_RI)
                && !tty_term_has((*tty).term(), tty_code_code::TTYC_RIN))
            || (*ctx).sx == 1
            || (*ctx).sy == 1
            || (*c).overlay_check.is_some()
        {
            tty_redraw_region(tty, ctx);
            return;
        }

        tty_default_attributes(
            tty,
            &(*ctx).defaults,
            (*ctx).palette,
            (*ctx).bg,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        tty_region_pane(tty, ctx, (*ctx).orupper, (*ctx).orlower);
        tty_margin_pane(tty, ctx);
        tty_cursor_pane(tty, ctx, (*ctx).ocx, (*ctx).orupper);

        if tty_term_has((*tty).term(), tty_code_code::TTYC_RIN) {
            tty_putcode_i(tty, tty_code_code::TTYC_RIN, (*ctx).num as i32);
        } else {
            for _ in 0..(*ctx).num {
                tty_putcode(tty, tty_code_code::TTYC_RI);
            }
        }
    }
}

pub unsafe fn tty_cmd_clearendofscreen(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        tty_default_attributes(
            tty,
            &raw const (*ctx).defaults,
            (*ctx).palette,
            (*ctx).bg,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        tty_region_pane(tty, ctx, 0, (*ctx).sy - 1);
        tty_margin_off(tty);

        let mut px = 0;
        let mut nx = (*ctx).sx;
        let mut py = (*ctx).ocy + 1;
        let ny = (*ctx).sy - (*ctx).ocy - 1;

        tty_clear_pane_area(tty, ctx, py, ny, px, nx, (*ctx).bg);

        px = (*ctx).ocx;
        nx = (*ctx).sx - (*ctx).ocx;
        py = (*ctx).ocy;

        tty_clear_pane_line(tty, ctx, py, px, nx, (*ctx).bg);
    }
}

pub unsafe fn tty_cmd_clearstartofscreen(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        tty_default_attributes(
            tty,
            &raw const (*ctx).defaults,
            (*ctx).palette,
            (*ctx).bg,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        tty_region_pane(tty, ctx, 0, (*ctx).sy - 1);
        tty_margin_off(tty);

        let mut px = 0;
        let mut nx = (*ctx).sx;
        let mut py = 0;
        let ny = (*ctx).ocy;

        tty_clear_pane_area(tty, ctx, py, ny, px, nx, (*ctx).bg);

        px = 0;
        nx = (*ctx).ocx + 1;
        py = (*ctx).ocy;

        tty_clear_pane_line(tty, ctx, py, px, nx, (*ctx).bg);
    }
}

pub unsafe fn tty_cmd_clearscreen(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        tty_default_attributes(
            tty,
            &raw const (*ctx).defaults,
            (*ctx).palette,
            (*ctx).bg,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        tty_region_pane(tty, ctx, 0, (*ctx).sy - 1);
        tty_margin_off(tty);

        let px = 0;
        let nx = (*ctx).sx;
        let py = 0;
        let ny = (*ctx).sy;

        tty_clear_pane_area(tty, ctx, py, ny, px, nx, (*ctx).bg);
    }
}

pub unsafe fn tty_cmd_alignmenttest(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        if (*ctx).flags.contains(tty_ctx_flags::WINDOW_BIGGER) {
            (*ctx).redraw_cb.unwrap()(ctx);
            return;
        }

        tty_attributes(
            tty,
            &raw const GRID_DEFAULT_CELL,
            &raw const (*ctx).defaults,
            (*ctx).palette,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        tty_region_pane(tty, ctx, 0, (*ctx).sy - 1);
        tty_margin_off(tty);

        for j in 0..(*ctx).sy {
            tty_cursor_pane(tty, ctx, 0, j);
            for _ in 0..(*ctx).sx {
                tty_putc(tty, b'E');
            }
        }
    }
}

pub unsafe fn tty_cmd_cell(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        let gcp = (*ctx).cell;
        let s = (*ctx).s;

        let px = (*ctx).xoff + (*ctx).ocx - (*ctx).wox;
        let py = (*ctx).yoff + (*ctx).ocy - (*ctx).woy;
        if !tty_is_visible(tty, ctx, (*ctx).ocx, (*ctx).ocy, 1, 1)
            || ((*gcp).data.width == 1 && !tty_check_overlay(tty, px, py))
        {
            return;
        }

        // Handle partially obstructed wide characters.
        if (*gcp).data.width > 1
            && tty_overlay_columns(tty, px, py, (*gcp).data.width as u32)
                < (*gcp).data.width as u32
        {
            // As tmux 3.8: the cells at the screen's cursor, drawn whole.
            tty_draw_line(
                tty,
                s,
                (*s).cx,
                (*s).cy,
                (*gcp).data.width as u32,
                px,
                py,
                &tty_ctx_style(ctx),
            );
            return;
        }

        if (*ctx).xoff + (*ctx).ocx - (*ctx).wox > (*tty).state.sx - 1
            && (*ctx).ocy == (*ctx).orlower
            && tty_full_width(tty, ctx)
        {
            tty_region_pane(tty, ctx, (*ctx).orupper, (*ctx).orlower);
        }

        tty_margin_off(tty);
        if (*ctx).flags.contains(tty_ctx_flags::CELL_INVALIDATE) {
            tty_invalidate(tty);
        }
        tty_cursor_pane_unless_wrap(tty, ctx, (*ctx).ocx, (*ctx).ocy);

        tty_cell(
            tty,
            (*ctx).cell,
            &raw const (*ctx).defaults,
            (*ctx).palette,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        if (*ctx).flags.contains(tty_ctx_flags::CELL_INVALIDATE) {
            tty_invalidate(tty);
        }
    }
}

pub unsafe fn tty_cmd_cells(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        let cp: *mut u8 = (*ctx).ptr.cast();

        if !tty_is_visible(tty, ctx, (*ctx).ocx, (*ctx).ocy, (*ctx).num, 1) {
            return;
        }

        if (*ctx).flags.contains(tty_ctx_flags::WINDOW_BIGGER)
            && ((*ctx).xoff + (*ctx).ocx < (*ctx).wox
                || (*ctx).xoff + (*ctx).ocx + (*ctx).num > (*ctx).wox + (*ctx).wsx)
        {
            if !(*ctx).flags.contains(tty_ctx_flags::WRAPPED)
                || !tty_full_width(tty, ctx)
                || ((*tty).term().flags.intersects(term_flags::TERM_NOAM))
                || (*ctx).xoff + (*ctx).ocx != 0
                || (*ctx).yoff + (*ctx).ocy != (*tty).state.cy + 1
                || (*tty).state.cx < (*tty).state.sx
                || (*tty).state.cy == (*tty).state.rlower
            {
                tty_draw_pane(tty, ctx, (*ctx).ocy);
            } else {
                (*ctx).redraw_cb.unwrap()(ctx);
            }
            return;
        }

        tty_margin_off(tty);
        tty_cursor_pane_unless_wrap(tty, ctx, (*ctx).ocx, (*ctx).ocy);
        tty_attributes(
            tty,
            (*ctx).cell,
            &raw const (*ctx).defaults,
            (*ctx).palette,
            (*(*ctx).s).hyperlinks.unwrap_or(null_mut()),
        );

        // Get tty position from pane position for overlay check.
        let px = (*ctx).xoff + (*ctx).ocx - (*ctx).wox;
        let py = (*ctx).yoff + (*ctx).ocy - (*ctx).woy;

        // This runs for every run of text. Without an overlay the run
        // is written whole.
        if (*(*tty).client).overlay_check.is_none() {
            tty_cursor_pane_unless_wrap(tty, ctx, (*ctx).ocx, (*ctx).ocy);
            tty_putn(tty, cp.cast(), (*ctx).num as usize, (*ctx).num);
            return;
        }

        let mut r = VisibleRanges::new();
        tty_check_overlay_range(tty, px, py, (*ctx).num, &mut r);
        for ri in r.iter() {
            // Convert back to pane position for printing.
            let cx = ri.px - (*ctx).xoff + (*ctx).wox;
            tty_cursor_pane_unless_wrap(tty, ctx, cx, (*ctx).ocy);
            tty_putn(
                tty,
                cp.add(ri.px as usize - px as usize).cast(),
                ri.nx as usize,
                ri.nx,
            );
        }
    }
}

pub unsafe fn tty_cmd_setselection(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        tty_set_selection(
            tty,
            (*ctx).ptr2.cast(),
            (*ctx).ptr.cast(),
            (*ctx).num as usize,
        );
    }
}

pub unsafe fn tty_set_selection(tty: *mut tty, flags: *const u8, buf: *const u8, len: usize) {
    unsafe {
        if !(*tty).flags.intersects(tty_flags::TTY_STARTED) {
            return;
        }
        if !tty_term_has((*tty).term(), tty_code_code::TTYC_MS) {
            return;
        }

        let size = 4 * len.div_ceil(3) + 1; /* storage for base64 */
        let encoded: *mut u8 = xmalloc(size).as_ptr().cast();

        b64_ntop(buf.cast(), len, encoded, size);
        (*tty).flags |= tty_flags::TTY_NOBLOCK;
        tty_putcode_ss(tty, tty_code_code::TTYC_MS, flags, encoded);

        free_(encoded);
    }
}

pub unsafe fn tty_cmd_rawstring(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        (*tty).flags |= tty_flags::TTY_NOBLOCK;
        tty_add(tty, (*ctx).ptr.cast(), (*ctx).num as usize);
        tty_invalidate(tty);
    }
}

#[cfg(feature = "sixel")]
pub unsafe fn tty_cmd_sixelimage(tty: *mut tty, ctx: *const tty_ctx) {
    use crate::image_sixel::{sixel_free, sixel_print, sixel_scale, sixel_size_in_cells};

    unsafe {
        let im: *mut image = (*ctx).ptr.cast();
        let si: *mut sixel_image = (*im).data;
        let mut new: *mut sixel_image = null_mut();
        let data: *mut u8;
        let mut size = 0;
        let cx = (*ctx).ocx;
        let cy = (*ctx).ocy;

        let mut i: u32 = 0;
        let mut j: u32 = 0;
        let mut x: u32 = 0;
        let mut y: u32 = 0;
        let mut rx: u32 = 0;
        let mut ry: u32 = 0;
        let mut fallback = 0;

        if !(*tty).term().flags.intersects(term_flags::TERM_SIXEL)
            && !tty_term_has((*tty).term(), tty_code_code::TTYC_SXL)
        {
            fallback = 1;
        }
        if (*tty).xpixel == 0 || (*tty).ypixel == 0 {
            fallback = 1;
        }

        let (sx, sy) = sixel_size_in_cells(&*si);
        log_debug!("tty_cmd_sixelimage: image is {sx}x{sy}");
        if !tty_clamp_area(
            tty,
            ctx,
            cx,
            cy,
            sx,
            sy,
            &raw mut i,
            &raw mut j,
            &raw mut x,
            &raw mut y,
            &raw mut rx,
            &raw mut ry,
        ) {
            return;
        }
        log_debug!("tty_cmd_sixelimage: clamping to {i},{j}-{rx},{ry} fallback={fallback}");

        if fallback == 1 {
            data = xstrdup((*im).fallback).as_ptr();
            size = strlen(data);
        } else {
            new = sixel_scale(si, (*tty).xpixel, (*tty).ypixel, i, j, rx, ry, 0);
            if new.is_null() {
                return;
            }

            data = sixel_print(new, si, &raw mut size);
        }
        if !data.is_null() {
            log_debug!("tty_cmd_sixelimage: {} bytes: {}", size, _s(data));
            tty_region_off(tty);
            tty_margin_off(tty);
            tty_cursor(tty, x, y);

            (*tty).flags |= tty_flags::TTY_NOBLOCK;
            tty_add(tty, data, size);
            tty_invalidate(tty);
            free_(data);
        }

        if fallback == 0 {
            sixel_free(new);
        }
    }
}

pub unsafe fn tty_cmd_syncstart(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        let flags = (*ctx).flags;
        if flags.contains(tty_ctx_flags::OVERLAY_SYNC) {
            // This is an overlay: start synchronized updates for a
            // command that moves the cursor.
            if flags.contains(tty_ctx_flags::SYNC) {
                tty_sync_start(tty);
            }
        } else if flags.contains(tty_ctx_flags::SYNC) || (*(*tty).client).overlay_draw.is_some() {
            // This is a pane. If there is an overlay, always start,
            // otherwise only if requested.
            tty_sync_start(tty);
        }
    }
}

pub unsafe fn tty_cell(
    tty: *mut tty,
    gc: *const GridCell,
    defaults: *const GridCell,
    palette: *const colour_palette,
    hl: *mut hyperlinks,
) {
    unsafe {
        // Skip last character if terminal is stupid.
        if ((*tty).term().flags.intersects(term_flags::TERM_NOAM))
            && (*tty).state.cy == (*tty).state.sy - 1
            && (*tty).state.cx == (*tty).state.sx - 1
        {
            return;
        }

        // If this is a padding character, do nothing.
        if (*gc).flags.intersects(GridFlag::PADDING) {
            return;
        }

        // Check the output codeset and apply attributes.
        let cell = tty_check_codeset(tty, gc);
        let gcp: *const GridCell = &raw const cell;
        tty_attributes(tty, gcp, defaults, palette, hl);

        // If it is a single character, write with putc to handle ACS.
        if (*gcp).data.size == 1 {
            tty_attributes(tty, gcp, defaults, palette, hl);
            if (*gcp).data.data[0] < 0x20 || (*gcp).data.data[0] == 0x7f {
                return;
            }
            tty_putc(tty, (*gcp).data.data[0]);
            return;
        }

        // Write the data.
        tty_putn(
            tty,
            (&raw const (*gcp).data.data).cast(),
            (*gcp).data.size as usize,
            (*gcp).data.width as u32,
        );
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


/// Set region inside pane.
pub unsafe fn tty_region_pane(tty: *mut tty, ctx: *const tty_ctx, rupper: u32, rlower: u32) {
    unsafe {
        tty_region(
            tty,
            (*ctx).yoff + rupper - (*ctx).woy,
            (*ctx).yoff + rlower - (*ctx).woy,
        );
    }
}

/// Set region at absolute position.
///
/// # Safety
/// `tty` must be a valid, open tty.
pub unsafe fn tty_region(tty: *mut tty, rupper: u32, rlower: u32) {
    unsafe { tty_out(tty, |o| o.region(rupper, rlower)) }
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


/// Set margin inside pane.
pub unsafe fn tty_margin_pane(tty: *mut tty, ctx: *const tty_ctx) {
    unsafe {
        tty_margin(
            tty,
            (*ctx).xoff - (*ctx).wox,
            (*ctx).xoff + (*ctx).sx - 1 - (*ctx).wox,
        );
    }
}

// Set margin at absolute position.

/// Set margin at absolute position.
///
/// # Safety
/// `tty` must be a valid, open tty.
pub unsafe fn tty_margin(tty: *mut tty, rleft: u32, rright: u32) {
    unsafe { tty_out(tty, |o| o.margin(rleft, rright)) }
}


// Move the cursor, unless it would wrap itself when the next character is
// printed.

pub unsafe fn tty_cursor_pane_unless_wrap(tty: *mut tty, ctx: *const tty_ctx, cx: u32, cy: u32) {
    unsafe {
        if !(*ctx).flags.contains(tty_ctx_flags::WRAPPED)
            || !tty_full_width(tty, ctx)
            || (*tty).term().flags.intersects(term_flags::TERM_NOAM)
            || (*ctx).xoff + cx != 0
            || (*ctx).yoff + cy != (*tty).state.cy + 1
            || (*tty).state.cx < (*tty).state.sx
            || (*tty).state.cy == (*tty).state.rlower
        {
            tty_cursor_pane(tty, ctx, cx, cy);
        } else {
            // log_debug("%s: will wrap at %u,%u", __func__, (*tty).state.cx, (*tty).state.cy);
        }
    }
}

// Move cursor inside pane.

pub unsafe fn tty_cursor_pane(tty: *mut tty, ctx: *const tty_ctx, cx: u32, cy: u32) {
    unsafe {
        tty_cursor(
            tty,
            (*ctx).xoff + cx - (*ctx).wox,
            (*ctx).yoff + cy - (*ctx).woy,
        );
    }
}

// Move cursor to absolute position.

/// Moves the cursor to column `cx` of row `cy` (`tty_cursor`).
///
/// # Safety
/// `tty` must be a valid, open tty.
pub unsafe fn tty_cursor(tty: *mut tty, cx: u32, cy: u32) {
    unsafe {
        #[cfg(debug_assertions)]
        let expected = {
            let before = (*tty).state;
            TTY_CAPTURE.with_borrow_mut(|capture| *capture = Some(Vec::new()));
            tty_cursor_old(tty, cx, cy);
            let bytes = TTY_CAPTURE.with_borrow_mut(Option::take).unwrap_or_default();
            let after = (*tty).state;
            (*tty).state = before;
            (bytes, after.cx, after.cy)
        };
        #[cfg(debug_assertions)]
        TTY_CAPTURE.with_borrow_mut(|capture| *capture = Some(Vec::new()));

        tty_out(tty, |o| o.cursor(cx, cy));

        #[cfg(debug_assertions)]
        {
            let bytes = TTY_CAPTURE.with_borrow_mut(Option::take).unwrap_or_default();
            assert!(
                expected == (bytes.clone(), (*tty).state.cx, (*tty).state.cy),
                "cursor to {cx},{cy}: old {:?} to {},{}, new {:?} to {},{}",
                expected.0.escape_ascii().to_string(),
                expected.1,
                expected.2,
                bytes.escape_ascii().to_string(),
                (*tty).state.cx,
                (*tty).state.cy,
            );
            // Captured, not written yet.
            if !bytes.is_empty() {
                tty_add(tty, bytes.as_ptr(), bytes.len());
            }
        }
    }
}

/// The cursor move as it was before the writer, kept for one commit:
/// debug builds run it on a copy of the state with its bytes captured
/// and compare both with what the writer does.
#[cfg(debug_assertions)]
unsafe fn tty_cursor_old(tty: *mut tty, mut cx: u32, cy: u32) {
    unsafe {
        let term = (*tty).term();

        if (*tty).flags.intersects(tty_flags::TTY_BLOCK) {
            return;
        }

        let thisx = (*tty).state.cx;
        let thisy = (*tty).state.cy;

        'out: {
            'absolute: {
                // If in the automargin space, and want to be there, do not move.
                // Otherwise, force the cursor to be in range (and complain).
                if cx == thisx && cy == thisy && cx == (*tty).state.sx {
                    return;
                }
                if cx > (*tty).state.sx - 1 {
                    cx = (*tty).state.sx - 1;
                } // log_debug("%s: x too big %u > %u", __func__, cx, (*tty).state.sx - 1);

                // No change.
                if cx == thisx && cy == thisy {
                    return;
                }

                // Currently at the very end of the line - use absolute movement.
                if thisx > (*tty).state.sx - 1 {
                    break 'absolute;
                }

                // Move to home position (0, 0).
                if cx == 0 && cy == 0 && tty_term_has(term, tty_code_code::TTYC_HOME) {
                    tty_putcode(tty, tty_code_code::TTYC_HOME);
                    break 'out;
                }

                // Zero on the next line.
                if cx == 0
                    && cy == thisy + 1
                    && thisy != (*tty).state.rlower
                    && (!tty_use_margin(tty) || (*tty).state.rleft == 0)
                {
                    tty_putc(tty, b'\r');
                    tty_putc(tty, b'\n');
                    break 'out;
                }

                // Moving column or row.
                if cy == thisy {
                    // Moving column only, row staying the same.

                    // To left edge.
                    if cx == 0 && (!tty_use_margin(tty) || (*tty).state.rleft == 0) {
                        tty_putc(tty, b'\r');
                        break 'out;
                    }

                    // One to the left.
                    // TODO underflows on debug rust
                    if cx == thisx.wrapping_sub(1) && tty_term_has(term, tty_code_code::TTYC_CUB1) {
                        tty_putcode(tty, tty_code_code::TTYC_CUB1);
                        break 'out;
                    }

                    // One to the right.
                    if cx == thisx + 1 && tty_term_has(term, tty_code_code::TTYC_CUF1) {
                        tty_putcode(tty, tty_code_code::TTYC_CUF1);
                        break 'out;
                    }

                    // Calculate difference.
                    let change: i32 = thisx as i32 - cx as i32; /* +ve left, -ve right */

                    // Use HPA if change is larger than absolute, otherwise move
                    // the cursor with CUB/CUF.
                    if change.unsigned_abs() > cx && tty_term_has(term, tty_code_code::TTYC_HPA) {
                        tty_putcode_i(tty, tty_code_code::TTYC_HPA, cx as i32);
                        break 'out;
                    } else if change > 0
                        && tty_term_has(term, tty_code_code::TTYC_CUB)
                        && !tty_use_margin(tty)
                    {
                        if change == 2 && tty_term_has(term, tty_code_code::TTYC_CUB1) {
                            tty_putcode(tty, tty_code_code::TTYC_CUB1);
                            tty_putcode(tty, tty_code_code::TTYC_CUB1);
                            break 'out;
                        }
                        tty_putcode_i(tty, tty_code_code::TTYC_CUB, change);
                        break 'out;
                    } else if change < 0
                        && tty_term_has(term, tty_code_code::TTYC_CUF)
                        && !tty_use_margin(tty)
                    {
                        tty_putcode_i(tty, tty_code_code::TTYC_CUF, -change);
                        break 'out;
                    }
                } else if cx == thisx {
                    // Moving row only, column staying the same.

                    // One above.
                    if thisy != (*tty).state.rupper
                        && cy + 1 == thisy // note avoids underflow in dev
                        && tty_term_has(term, tty_code_code::TTYC_CUU1)
                    {
                        tty_putcode(tty, tty_code_code::TTYC_CUU1);
                        break 'out;
                    }

                    // One below.
                    if thisy != (*tty).state.rlower
                        && cy == thisy + 1
                        && tty_term_has(term, tty_code_code::TTYC_CUD1)
                    {
                        tty_putcode(tty, tty_code_code::TTYC_CUD1);
                        break 'out;
                    }

                    // Calculate difference.
                    let change: i32 = thisy as i32 - cy as i32; /* +ve up, -ve down */

                    // Try to use VPA if change is larger than absolute or if this
                    // change would cross the scroll region, otherwise use CUU/CUD.
                    if change.unsigned_abs() > cy
                        || (change < 0 && cy as i32 - change > (*tty).state.rlower as i32)
                        || (change > 0 && cy as i32 - change < (*tty).state.rupper as i32)
                    {
                        if tty_term_has(term, tty_code_code::TTYC_VPA) {
                            tty_putcode_i(tty, tty_code_code::TTYC_VPA, cy as i32);
                            break 'out;
                        }
                    } else if change > 0 && tty_term_has(term, tty_code_code::TTYC_CUU) {
                        tty_putcode_i(tty, tty_code_code::TTYC_CUU, change);
                        break 'out;
                    } else if change < 0 && tty_term_has(term, tty_code_code::TTYC_CUD) {
                        tty_putcode_i(tty, tty_code_code::TTYC_CUD, -change);
                        break 'out;
                    }
                }
            } // absolute:

            // Absolute movement.
            tty_putcode_ii(tty, tty_code_code::TTYC_CUP, cy as i32, cx as i32);
        } // out:
        (*tty).state.cx = cx;
        (*tty).state.cy = cy;
    }
}


/// The style context as the writer takes it.
///
/// # Safety
/// `defaults` must be a valid cell, and `palette` and `hl` NULL or
/// valid, all for the lifetime of the result.
unsafe fn tty_out_style<'a>(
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

/// Sets the style of cell `gc` (`tty_attributes`).
///
/// # Safety
/// `tty` must be a valid, open tty, `gc` and `defaults` valid cells, and
/// `palette` and `hl` NULL or valid.
pub unsafe fn tty_attributes(
    tty: *mut tty,
    gc: *const GridCell,
    defaults: *const GridCell,
    palette: *const colour_palette,
    hl: *mut hyperlinks,
) {
    unsafe {
        let style = tty_out_style(defaults, palette, hl);
        tty_out(tty, |o| o.attributes(&*gc, &style));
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
            style_add(
                &raw mut (*wp).cached_active_gc,
                oo,
                c!("window-active-style"),
                ft,
            );
            tty_window_default_style(&raw mut (*wp).cached_gc, wp);
            style_add(&raw mut (*wp).cached_gc, oo, c!("window-style"), ft);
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

/// Sets the style for clearing with background `bg`
/// (`tty_default_attributes`).
///
/// # Safety
/// As [`tty_attributes`].
pub unsafe fn tty_default_attributes(
    tty: *mut tty,
    defaults: *const GridCell,
    palette: *const colour_palette,
    bg: u32,
    hl: *mut hyperlinks,
) {
    unsafe {
        let style = tty_out_style(defaults, palette, hl);
        tty_out(tty, |o| o.default_attributes(&style, bg));
    }
}


/// Clipboard query timeout callback: clears OSC 52 query state.
unsafe fn tty_clipboard_query_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };

        (*c).tty.flags &= !tty_flags::TTY_OSC52QUERY;
    }
}

pub unsafe fn tty_clipboard_query(tty: *mut tty) {
    unsafe {
        if (!(*tty).flags.intersects(tty_flags::TTY_STARTED))
            || ((*tty).flags.intersects(tty_flags::TTY_OSC52QUERY))
        {
            return;
        }
        tty_putcode_ss(tty, tty_code_code::TTYC_MS, c!(""), c!("?"));

        let cid = (*(*tty).client).id;
        (*tty).flags |= tty_flags::TTY_OSC52QUERY;
        (*tty).clipboard_timer = timer_add(
            Duration::from_secs(TTY_QUERY_TIMEOUT as u64),
            Box::new(move || tty_clipboard_query_fire(cid)),
        );
    }
}
