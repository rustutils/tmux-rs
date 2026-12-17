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
use std::os::fd::AsRawFd;
use std::rc::Rc;
use std::time::Duration;

use rustix::termios::{InputModes, LocalModes, OutputModes, SpecialCodeIndex};
use tmux_event::{EV_READ, EV_WRITE, Evbuffer, IoHandle, TimerHandle, io_register, timer_add};
use tmux_grid::{GRID_DEFAULT_CELL, GridCell};
use tmux_types::{Colour, ThemeColours};

use crate::colour::ColourPalette;
use crate::ffi::ptr_to_ref;
use crate::global::{with_links, with_ttys};
use crate::hyperlinks::HyperlinksRef;
#[cfg(feature = "sixel")]
use crate::image::Image;
use crate::layout::pane_layout_cell;
use crate::libc;
use crate::libc::time_t;
use crate::options::{global_option_number, options_get_string};
use crate::overlay::overlay_cut;
use crate::pane::terminal::PaneGeometry;
use crate::screen::write::WriteTarget;
use crate::screen::writer::{TtyCmd, TtyPos};
use crate::screen::{ModeFlag, ProgressBar, Screen, ScreenCursorStyle};
use crate::server::client::{
    CLIENT_ALLREDRAWFLAGS, Client, ClientFlag, ClientId, client_from_id, client_get_session,
    clients_generation, server_client_get_pane, server_client_lost,
};
use crate::server::clients_iter;
use crate::server::fns::server_redraw_client;
use crate::session::session_has;
use crate::status::{status_at_line, status_line_size};
use crate::tmux::GLOBAL_OPTIONS;
use crate::tty::cmd::{Draw, Outcome, Overlay};
use crate::tty::fd::TtyFd;
use crate::tty::keys::{tty_keys_build, tty_keys_free, tty_keys_next};
use crate::tty::out::{CursorLook, DrawPlace, OutStyle, TtyCtx, TtyEnv, TtyOut, TtySink};
use crate::tty::shown::{ShownClients, ShownKey};
use crate::tty::term::{
    TermFlags, TtyCodeCode, tty_term_apply_client_features, tty_term_has, tty_term_string,
    tty_term_string_i, tty_term_string_ii,
};
use crate::window::visible::VisibleRanges;
use crate::window::{
    Window, WindowId, WindowPane, WindowPaneFlags, pane_ptr_from_id, window_active_pane,
    window_pane_window, winlink_window,
};

pub mod acs;
pub mod cmd;
pub mod draw;
pub mod fd;
pub mod features;
pub mod keys;
pub mod out;
pub mod shown;
pub mod store;
pub mod term;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone)]
    pub struct TtyFlags: i32 {
        const TTY_NOCURSOR = 0x1;
        const TTY_FREEZE = 0x2;
        const TTY_TIMER = 0x4;
        const TTY_NOBLOCK = 0x8;
        const TTY_STARTED = 0x10;
        const TTY_OPENED = 0x20;
        const TTY_BLOCK = 0x80;
        const TTY_SYNCING = 0x400;
    }
}
/// The part of its current window a client shows: the offset and size,
/// and whether the window is bigger than the client (`tty_window_offset`
/// in C, which kept these in the tty).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClientView {
    /// Whether the window is bigger than the client, so the view is a
    /// part of it.
    pub bigger: bool,
    pub ox: u32,
    pub oy: u32,
    pub sx: u32,
    pub sy: u32,
}

/// The size of a client's terminal, in cells and in pixels per cell,
/// copied out of its tty.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TtySize {
    pub sx: u32,
    pub sy: u32,
    pub xpixel: u32,
    pub ypixel: u32,
}

/// Client terminal.
pub struct Tty {
    /// The client this tty is a field of.
    pub client: ClientId,
    /// The terminal, which the tty owns from `tty_init` until the
    /// client is lost. None before and after.
    pub fd: Option<crate::tty::fd::TtyFd>,
    /// Whether the client has UTF-8 (`ClientFlag::UTF8`), copied when
    /// the tty opens and set with the flag when the utf8 feature comes
    /// on later (`tty_term_apply_client_features`).
    pub utf8: bool,
    /// How many bytes have been written to the terminal.
    pub written: usize,
    pub start_timer: Option<TimerHandle>,
    /// Runs while the terminal is asked for its size, and gives the
    /// question up.
    pub size_timer: Option<TimerHandle>,
    pub clipboard_timer: Option<TimerHandle>,
    pub last_requests: time_t,

    /// What tmux believes about the terminal: its size, where the
    /// cursor is, the style and modes that are on, the scroll region.
    pub state: crate::tty::out::TtyState,
    /// The colours theme colours are drawn in on this terminal
    /// (`client.theme_colours` in 3.8), worked out by
    /// `server_client_update_theme_colours`. The tty keeps them because
    /// it never looks up its client.
    pub theme_colours: ThemeColours,
    /// The theme the terminal reported (`client.theme` in 3.8), kept
    /// here for the same reason.
    pub theme: crate::colour::ClientTheme,

    pub xpixel: u32,
    pub ypixel: u32,

    /// Bytes of a redraw still to be written before the terminal may be
    /// blocked again.
    pub redraw: usize,

    pub event_in: Option<IoHandle>,
    pub in_: Evbuffer,
    pub event_out: Option<IoHandle>,
    pub out: Evbuffer,
    pub timer: Option<TimerHandle>,
    /// Bytes thrown away since the terminal was blocked.
    pub discarded: usize,
    /// Bytes thrown away because the terminal could not keep up, for
    /// `#{client_discarded}`.
    pub discarded_total: usize,

    /// The terminal's modes as tmux found them, put back when it stops.
    /// None until `tty_init` reads them.
    pub tio: Option<rustix::termios::Termios>,

    pub flags: TtyFlags,

    /// The terminal's description, while the tty is open.
    pub term: Option<Box<crate::tty::term::Term>>,

    pub key_timer: Option<TimerHandle>,
    /// The parser of what the terminal sends. It has the keys the
    /// terminal can send while the tty is open.
    pub key_parser: crate::tty::keys::parser::KeyParser,
    /// Which answers of the terminal have arrived and which are waited
    /// for. These were bits of the flags.
    pub queries: crate::tty::keys::parser::Queries,
}

thread_local! {
    /// The file all terminal output is copied to, with -vv.
    static TTY_LOG: std::cell::RefCell<Option<std::fs::File>> = const { std::cell::RefCell::new(None) };
}

/// Whether the terminal has left and right margins.
fn tty_use_margin(tty: &Tty) -> bool {
    tty.term().flags.intersects(TermFlags::TERM_DECSLRM)
}

/// How long output to a blocked terminal waits before it is tried again.
const TTY_BLOCK_INTERVAL: Duration = Duration::from_millis(100);
const TTY_QUERY_TIMEOUT: i32 = 5;
const TTY_REQUEST_LIMIT: i32 = 30;

/// How many bytes may wait for the terminal before it is blocked.
fn tty_block_start(tty: &Tty) -> usize {
    1 + (tty.state.sx * tty.state.sy) as usize * 8
}

/// How few bytes must wait for a blocked terminal before it is not.
fn tty_block_stop(tty: &Tty) -> usize {
    1 + (tty.state.sx * tty.state.sy) as usize / 8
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

impl Tty {
    /// The terminal's fd for the event loop and the buffers, -1 when it
    /// has none.
    pub(crate) fn raw_fd(&self) -> i32 {
        self.fd.as_ref().map_or(-1, AsRawFd::as_raw_fd)
    }

    /// The tty of client `id` before it has a terminal: no fd, an 80 by
    /// 24 state that is otherwise zero, nothing to read or write.
    pub fn new(id: ClientId) -> Self {
        Tty {
            client: id,
            fd: None,
            utf8: false,
            written: 0,
            start_timer: None,
            size_timer: None,
            clipboard_timer: None,
            last_requests: 0,
            state: out::TtyState { sx: 80, sy: 24, ..Default::default() },
            // The default colour, not black, until they are worked out.
            theme_colours: ThemeColours::default(),
            theme: crate::colour::ClientTheme::Unknown,
            xpixel: 0,
            ypixel: 0,
            redraw: 0,
            event_in: None,
            in_: Evbuffer::new(),
            event_out: None,
            out: Evbuffer::new(),
            timer: None,
            discarded: 0,
            discarded_total: 0,
            tio: None,
            flags: TtyFlags::empty(),
            term: None,
            key_timer: None,
            key_parser: keys::parser::KeyParser::default(),
            queries: keys::parser::Queries::default(),
        }
    }
}

/// Sets up `tty` over the terminal `fd`, which the tty owns from now
/// on, and saves the terminal's modes to put back when it stops. Fails
/// when the fd is not a terminal or its modes cannot be read; the fd is
/// closed then.
pub fn tty_init(tty: &mut Tty, fd: std::os::fd::OwnedFd) -> std::io::Result<()> {
    let fd = TtyFd::new(fd)?;
    let tio = fd.termios();

    // 3.8 starts from a zeroed tty, so the size is 0 by 0 until it is
    // read.
    *tty = Tty {
        state: out::TtyState {
            cstyle: ScreenCursorStyle::Default,
            ccolour: -1,
            fg: -1,
            bg: -1,
            ..Default::default()
        },
        ..Tty::new(tty.client)
    };
    tty.tio = Some(tio?);
    tty.fd = Some(fd);
    Ok(())
}

/// Reads the terminal's size and sets it. A terminal that reports no
/// pixel size is asked for it once.
pub fn tty_resize(tty: &mut Tty) {
    let (sx, sy, xpixel, ypixel);
    if let Some(ws) = tty.fd.as_ref().and_then(|fd| fd.window_size().ok()) {
        // A zero size means the terminal did not report one. Use 80x24
        // and no pixel size then.
        let cols = u32::from(ws.ws_col);
        xpixel = u32::from(ws.ws_xpixel).checked_div(cols).unwrap_or(0);
        sx = if cols == 0 { 80 } else { cols };
        let rows = u32::from(ws.ws_row);
        ypixel = u32::from(ws.ws_ypixel).checked_div(rows).unwrap_or(0);
        sy = if rows == 0 { 24 } else { rows };
        // A terminal that gives no size in pixels (some on Windows)
        // is asked for its size in cells and in pixels, once.
        if (xpixel == 0 || ypixel == 0)
            && tty.flags.intersects(TtyFlags::TTY_OPENED)
            && !tty.queries.window_size
            && tty
                .term
                .as_deref()
                .is_some_and(|term| term.flags.intersects(TermFlags::TERM_VT100LIKE))
        {
            tty_puts(tty, b"\x1b[18t\x1b[14t");
            tty.queries.window_size = true;
            // 3.8 waits for this answer as long as the client
            // lives, and waits 500 ms on every escape meanwhile.
            // Here the question is given up like the others.
            let cid = tty.client;
            tty.size_timer = timer_add(
                Duration::from_secs(TTY_QUERY_TIMEOUT as u64),
                Box::new(move || tty_size_timer_fire(cid)),
            );
        }
    } else {
        (sx, sy, xpixel, ypixel) = (80, 24, 0, 0);
    }
    tty_set_size(tty, sx, sy, xpixel, ypixel);
    tty_invalidate(tty);
}

/// Sets the terminal's size in cells and in pixels.
pub fn tty_set_size(tty: &mut Tty, sx: u32, sy: u32, xpixel: u32, ypixel: u32) {
    tty.state.sx = sx;
    tty.state.sy = sy;
    tty.xpixel = xpixel;
    tty.ypixel = ypixel;
}

/// `f` of the tty of client `id`, None once the client is freed. As
/// with `Client::with_tty`, `f` works on the tty only.
pub(crate) fn try_with_tty<R>(id: ClientId, f: impl FnOnce(&mut Tty) -> R) -> Option<R> {
    with_ttys(|ttys| ttys.get_mut(id).map(f))
}

/// Reads what the terminal of client `cid` sent into its input buffer.
/// False when the terminal is closed or the read failed: the client is
/// lost then.
fn tty_read(cid: ClientId) -> Option<bool> {
    try_with_tty(cid, |tty| {
        let size = tty.in_.len();
        let nread = tty.in_.read_from_fd(tty.raw_fd(), -1);
        if nread == 0 || nread == -1 {
            if nread == 0 {
                log_debug!("{cid:?}: read closed");
            } else {
                log_debug!("{cid:?}: read error: {}", std::io::Error::last_os_error());
            }
            tty.event_in = None;
            return false;
        }
        log_debug!("{cid:?}: read {nread} bytes (already {size})");
        true
    })
}

/// TTY read callback, invoked when the client fd has data to read.
fn tty_read_callback_fire(cid: ClientId) {
    let Some(read) = tty_read(cid) else { return };
    // SAFETY: the callback runs from the event loop, outside any other
    // use of the client, which is looked up by its ID in this turn.
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        if !read {
            server_client_lost(c);
            return;
        }
        while tty_keys_next(c) != 0 {}
    }
}

/// Block-timer callback: checks discard level and re-arms if still above threshold.
fn tty_timer_fire(cid: ClientId) {
    // The client is redrawn whatever the tty decides.
    // SAFETY: the timer fires from the event loop, outside any other use
    // of the client, which is looked up by its ID in this turn, and only
    // its flags are written.
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        (*c).flags |= CLIENT_ALLREDRAWFLAGS;
    }
    try_with_tty(cid, |tty| {
        log_debug!("{cid:?}: {} discarded", tty.discarded);
        tty.discarded_total += tty.discarded;

        if tty.discarded < tty_block_stop(tty) {
            tty.flags &= !TtyFlags::TTY_BLOCK;
            tty_invalidate(tty);
            return;
        }
        tty.discarded = 0;
        tty.timer = timer_add(TTY_BLOCK_INTERVAL, Box::new(move || tty_timer_fire(cid)));
    });
}

/// Blocks the terminal when too much waits for it: what waits is thrown
/// away and the terminal is redrawn when it catches up. True when it is
/// blocked.
pub fn tty_block_maybe(tty: &mut Tty) -> bool {
    let size = tty.out.len();

    if size == 0 {
        tty.flags &= !TtyFlags::TTY_NOBLOCK;
    } else if tty.flags.intersects(TtyFlags::TTY_NOBLOCK) {
        return false;
    }

    if size < tty_block_start(tty) {
        return false;
    }

    if tty.flags.intersects(TtyFlags::TTY_BLOCK) {
        return true;
    }
    tty.flags |= TtyFlags::TTY_BLOCK;

    tty.out.drain(size);
    tty.discarded_total += size;

    let cid = tty.client;
    tty.discarded = 0;
    tty.timer = timer_add(
        TTY_BLOCK_INTERVAL,
        Box::new(move || tty_timer_fire(cid)),
    );
    true
}

/// TTY write callback, invoked when the client fd is writable.
fn tty_write_callback_fire(cid: ClientId) {
    try_with_tty(cid, |tty| {
        // Drop the one-shot write handle so we stop getting write-ready events.
        tty.event_out = None;

        let size = tty.out.len();
        let nwrite = tty.out.write_to_fd(tty.raw_fd());
        if nwrite == -1 {
            return;
        }
        log_debug!("{cid:?}: wrote {nwrite} bytes (of {size})");

        if tty.redraw > 0 {
            tty.redraw = tty.redraw.saturating_sub(nwrite as usize);
            log_debug!("{cid:?}: waiting for redraw, {} bytes left", tty.redraw);
        } else if tty_block_maybe(tty) {
            return;
        }

        if !tty.out.is_empty() {
            let fd = tty.raw_fd();
            tty_arm_write(&mut tty.event_out, fd, cid);
        }
    });
}

/// Arms the one-shot write event of the tty of client `cid`, on `fd`,
/// unless `event_out` holds it already.
fn tty_arm_write(event_out: &mut Option<IoHandle>, fd: i32, cid: ClientId) {
    if event_out.is_none() {
        *event_out = io_register(
            fd,
            EV_WRITE,
            Box::new(move |_fd, _events| tty_write_callback_fire(cid)),
        );
    }
}

/// Opens `tty` over its description `term`: registers its input,
/// starts it and builds its key table. `utf8` is whether the client
/// has UTF-8.
pub fn tty_open(tty: &mut Tty, term: Box<term::Term>, utf8: bool) {
    tty.utf8 = utf8;
    tty.term = Some(term);
    tty.flags |= TtyFlags::TTY_OPENED;

    tty.flags &= !(TtyFlags::TTY_NOCURSOR
        | TtyFlags::TTY_FREEZE
        | TtyFlags::TTY_BLOCK
        | TtyFlags::TTY_TIMER);

    let cid = tty.client;
    tty.event_in = io_register(
        tty.raw_fd(),
        EV_READ,
        Box::new(move |_fd, _events| tty_read_callback_fire(cid)),
    );
    // Reset the buffers in case the tty is opened after a close.
    tty.in_ = Evbuffer::new();
    tty.out = Evbuffer::new();

    // Timer is armed on demand (tty_block_maybe), not at open time.

    tty_start_tty(tty);
    tty_keys_build(tty);
}

/// The terminal did not say its size in time: an escape is no longer
/// waited on for the answer. A late answer is still taken.
fn tty_size_timer_fire(cid: ClientId) {
    try_with_tty(cid, |tty| {
        tty.queries.window_size_given_up = true;
        tty.size_timer = None;
    });
}

/// Start-timer callback: fires once after terminal setup to finalize feature detection.
fn tty_start_timer_fire(cid: ClientId) {
    let Some(none_answered) = try_with_tty(cid, |tty| tty.queries.none_answered()) else {
        return;
    };
    log_debug!("{cid:?}: start timer fired");
    // Answers update the features when they arrive. Without any the
    // features are settled now.
    if none_answered {
        // SAFETY: the timer fires from the event loop, outside any other
        // use of the client, which is looked up by its ID in this turn.
        unsafe {
            if let Some(c) = client_from_id(cid) {
                tty_update_features(c);
            }
        }
    }
    try_with_tty(cid, |tty| {
        tty.queries.answer_all();
        tty.queries.wait_fg = false;
        tty.queries.wait_bg = false;
    });
}

/// Whether line drawing on `tty` goes through the terminal's alternate
/// character set, from its description and whether it has UTF-8.
///
/// # Safety
/// `tty` must be a valid tty.
/// Whether line drawing needs the terminal's ACS characters.
fn tty_acs_needed(tty: &Tty) -> bool {
    tty.term
        .as_deref()
        .is_some_and(|term| crate::tty::acs::acs_needed(term, tty.utf8))
}

/// Puts `tty` into the mode tmux draws in and asks it its questions.
/// Its client also ends a mouse drag that was in progress.
pub fn tty_start_tty(tty: &mut Tty) {
    if let Some(fd) = &tty.fd {
        fd.set_blocking(false);
    }
    // event_in is already registered (io_register in tty_open).

    if let Some(mut tio) = tty.tio.clone() {
        tio.input_modes -= InputModes::IXON
            | InputModes::IXOFF
            | InputModes::ICRNL
            | InputModes::INLCR
            | InputModes::IGNCR
            | InputModes::IMAXBEL
            | InputModes::ISTRIP;
        tio.input_modes |= InputModes::IGNBRK;
        tio.output_modes -=
            OutputModes::OPOST | OutputModes::ONLCR | OutputModes::OCRNL | OutputModes::ONLRET;
        tio.local_modes -= LocalModes::IEXTEN
            | LocalModes::ICANON
            | LocalModes::ECHO
            | LocalModes::ECHOE
            | LocalModes::ECHONL
            | LocalModes::ECHOCTL
            | LocalModes::ECHOPRT
            | LocalModes::ECHOKE
            | LocalModes::ISIG;
        tio.special_codes[SpecialCodeIndex::VMIN] = 1;
        tio.special_codes[SpecialCodeIndex::VTIME] = 0;
        if let Some(fd) = &tty.fd
            && fd.set_termios(&tio).is_ok()
        {
            let _ = fd.flush_output();
        }
    }

    if global_option_number("clear-on-attach") != 0 {
        tty_putcode(tty, TtyCodeCode::Smcup);
        tty_putcode(tty, TtyCodeCode::Clear);
    } else {
        // Stay on the terminal's own screen and scroll what it shows
        // away, so that it is kept in the terminal's scrollback.
        let sy = tty.state.sy as i32;
        tty_out(tty, |o| {
            o.putcode_ii(TtyCodeCode::Csr, 0, sy - 1);
            o.putcode_ii(TtyCodeCode::Cup, 0, sy - 1);
            if o.term.has(TtyCodeCode::Indn) {
                o.putcode_i(TtyCodeCode::Indn, sy + 1);
            } else if o.term.has(TtyCodeCode::Ind) {
                for _ in 0..sy + 1 {
                    o.putcode(TtyCodeCode::Ind);
                }
            } else {
                o.putcode(TtyCodeCode::Clear);
            }
        });
    }
    tty_putcode(tty, TtyCodeCode::Smkx);

    if tty_acs_needed(tty) {
        tty_putcode(tty, TtyCodeCode::Enacs);
    }

    tty_putcode(tty, TtyCodeCode::Cnorm);
    if tty_term_has(tty.term(), TtyCodeCode::Kmous) {
        tty_puts(tty, b"\x1b[?1000l\x1b[?1002l\x1b[?1003l");
        tty_puts(tty, b"\x1b[?1006l\x1b[?1005l");
    }
    if tty_term_has(tty.term(), TtyCodeCode::Enbp) {
        tty_putcode(tty, TtyCodeCode::Enbp);
    }

    if tty.term().flags.intersects(TermFlags::TERM_VT100LIKE) {
        // Subscribe to theme changes and ask for the theme now.
        tty_puts(tty, b"\x1b[?2031h\x1b[?996n");
    }

    tty_start_start_timer(tty);

    tty.flags |= TtyFlags::TTY_STARTED;
    tty_invalidate(tty);

    if tty.state.ccolour != -1 {
        tty_out(tty, |o| o.force_cursor_colour(-1));
    }
}

/// Asks a started terminal what it is and its colours.
pub fn tty_send_requests(tty: &mut Tty) {
    if !tty.flags.intersects(TtyFlags::TTY_STARTED) {
        return;
    }

    if tty.term().flags.intersects(TermFlags::TERM_VT100LIKE) {
        if !tty.queries.have_da {
            tty_puts(tty, b"\x1b[c");
        }
        if !tty.queries.have_da2 {
            tty_puts(tty, b"\x1b[>c");
        }
        if !tty.queries.have_xda {
            tty_puts(tty, b"\x1b[>q");
        }
        if !tty.queries.have_sync {
            tty_puts(tty, b"\x1b[?2026$p");
        }
        tty_puts(tty, b"\x1b]10;?\x1b\\");
        tty_puts(tty, b"\x1b]11;?\x1b\\");
        tty.queries.wait_fg = true;
        tty.queries.wait_bg = true;
    } else {
        tty.queries.answer_all();
    }
    tty.last_requests = now_secs();
}

/// (Re)starts the timer after which a terminal that has not answered
/// its questions is taken as it is (`tty_start_start_timer`).
fn tty_start_start_timer(tty: &mut Tty) {
    let cid = tty.client;
    log_debug!("{cid:?}: start timer started");
    tty.start_timer = timer_add(
        Duration::from_secs(TTY_QUERY_TIMEOUT as u64),
        Box::new(move || tty_start_timer_fire(cid)),
    );
}

/// Asks a started terminal for its colours again, at most once in
/// `TTY_REQUEST_LIMIT` seconds unless `force`.
pub fn tty_repeat_requests(tty: &mut Tty, force: bool) {
    let t = now_secs();

    if !tty.flags.intersects(TtyFlags::TTY_STARTED) {
        return;
    }

    if !force && t - tty.last_requests <= TTY_REQUEST_LIMIT as time_t {
        return;
    }
    tty.last_requests = t;

    if tty.term().flags.intersects(TermFlags::TERM_VT100LIKE) {
        tty_puts(tty, b"\x1b]10;?\x1b\\");
        tty_puts(tty, b"\x1b]11;?\x1b\\");
        tty.queries.wait_fg = true;
        tty.queries.wait_bg = true;
    }
    tty_start_start_timer(tty);
}

/// The time in seconds since the epoch, as `time(NULL)`.
fn now_secs() -> time_t {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as time_t)
}

/// Puts a started terminal back as tmux found it: its modes off, its
/// scroll region whole, the alternate screen left or the screen
/// cleared, and its fd blocking again. Writes straight to the terminal,
/// past the output buffer.
pub fn tty_stop_tty(tty: &mut Tty) {
    if !tty.flags.intersects(TtyFlags::TTY_STARTED) {
        return;
    }
    tty.flags &= !TtyFlags::TTY_STARTED;

    tty.start_timer = None;
    tty.size_timer = None;

    tty.timer = None;
    tty.flags &= !TtyFlags::TTY_BLOCK;

    tty.event_in = None;
    tty.event_out = None;

    // Be flexible about error handling and try not kill the server just
    // because the fd is invalid. Things like ssh -t can easily leave us
    // with a dead tty.
    let Some(fd) = &tty.fd else { return };
    let Ok(ws) = fd.window_size() else { return };
    if let Some(tio) = &tty.tio
        && fd.set_termios(tio).is_err()
    {
        return;
    }

    let term = tty.term();
    let raw = |code| tty_raw(tty, tty_term_string(term, code));
    tty_raw(tty, &tty_term_string_ii(term, TtyCodeCode::Csr, 0, ws.ws_row as i32 - 1));
    if tty_acs_needed(tty) {
        raw(TtyCodeCode::Rmacs);
    }
    raw(TtyCodeCode::Sgr0);
    raw(TtyCodeCode::Rmkx);
    let clear_on_attach = global_option_number("clear-on-attach") != 0;
    if clear_on_attach {
        raw(TtyCodeCode::Clear);
    }
    if tty.state.cstyle != ScreenCursorStyle::Default {
        if tty_term_has(term, TtyCodeCode::Se) {
            raw(TtyCodeCode::Se);
        } else if tty_term_has(term, TtyCodeCode::Ss) {
            tty_raw(tty, &tty_term_string_i(term, TtyCodeCode::Ss, 0));
        }
    }
    if tty.state.ccolour != -1 {
        raw(TtyCodeCode::Cr);
    }

    raw(TtyCodeCode::Cnorm);
    if tty_term_has(term, TtyCodeCode::Kmous) {
        tty_raw(tty, b"\x1b[?1000l\x1b[?1002l\x1b[?1003l");
        tty_raw(tty, b"\x1b[?1006l\x1b[?1005l");
    }
    if tty_term_has(term, TtyCodeCode::Dsbp) {
        raw(TtyCodeCode::Dsbp);
    }

    raw(TtyCodeCode::Dsesc);
    raw(TtyCodeCode::Dsfcs);
    raw(TtyCodeCode::Dseks);

    if tty_use_margin(tty) {
        raw(TtyCodeCode::Dsmg);
    }
    if clear_on_attach {
        raw(TtyCodeCode::Rmcup);
    } else {
        raw(TtyCodeCode::Clear);
    }

    if term.flags.intersects(TermFlags::TERM_VT100LIKE) {
        tty_raw(tty, b"\x1b[?2031l");
    }

    fd.set_blocking(true);
}

/// Stops the terminal and, when it is open, drops its input, output and
/// description.
pub fn tty_close(tty: &mut Tty) {
    tty.key_timer = None;
    tty_stop_tty(tty);

    if tty.flags.intersects(TtyFlags::TTY_OPENED) {
        tty.in_ = Evbuffer::new(); // drop and reset
        tty.event_in = None;
        tty.out = Evbuffer::new(); // drop and reset
        tty.event_out = None;

        log_debug!("removing term {}", String::from_utf8_lossy(tty.term().name()));
        tty.term = None;
        tty_keys_free(tty);

        tty.flags &= !TtyFlags::TTY_OPENED;
    }
}

/// Closes the terminal for good.
pub fn tty_free(tty: &mut Tty) {
    tty_close(tty);
}

/// Turns on what the client's terminal features allow, after they
/// changed (an answer arrived), and redraws the client.
///
/// # Safety
/// `c` must be a valid client with an open tty.
pub unsafe fn tty_update_features(c: *mut Client) {
    unsafe {
        tty_term_apply_client_features(&mut *c);

        let extended_keys = global_option_number("extended-keys") != 0;
        let focus_events = global_option_number("focus-events") != 0;
        (*c).with_tty(|tty| {
            if tty_use_margin(tty) {
                tty_putcode(tty, TtyCodeCode::Enmg);
            }
            if extended_keys {
                tty_puts_string(tty, TtyCodeCode::Eneks);
            }
            if focus_events {
                tty_puts_string(tty, TtyCodeCode::Enfcs);
            }
            tty_puts_string(tty, TtyCodeCode::Enesc);
        });

        // Features might have changed since the first draw during attach. For
        // example, this happens when DA responses are received.
        server_redraw_client(c);

        (*c).with_tty(tty_invalidate);
    }
}

/// Writes `s` to the terminal straight away, past the output buffer,
/// trying a few times while it would block.
pub fn tty_raw(tty: &Tty, mut s: &[u8]) {
    let Some(fd) = &tty.fd else { return };
    for _ in 0..5 {
        match fd.write(s) {
            Ok(n) => {
                s = &s[n..];
                if s.is_empty() {
                    break;
                }
            }
            Err(e) if e.raw_os_error() == Some(libc::EAGAIN) => (),
            Err(_) => break,
        }
        std::thread::sleep(Duration::from_micros(100));
    }
}

/// The sink of a tty's writer: the output buffer and what goes with it,
/// borrowed apart from the state the writer holds.
pub(crate) struct TtyBuffer<'a> {
    client: ClientId,
    fd: i32,
    utf8: bool,
    flags: &'a mut TtyFlags,
    out: &'a mut Evbuffer,
    written: &'a mut usize,
    discarded: &'a mut usize,
    event_out: &'a mut Option<IoHandle>,
}

/// The sink of `$tty`, a `&mut Tty`, borrowing only the fields it needs
/// so that the state and the description can be borrowed beside it.
macro_rules! tty_buffer {
    ($tty:expr) => {
        TtyBuffer {
            client: $tty.client,
            fd: $tty.raw_fd(),
            utf8: $tty.utf8,
            flags: &mut $tty.flags,
            out: &mut $tty.out,
            written: &mut $tty.written,
            discarded: &mut $tty.discarded,
            event_out: &mut $tty.event_out,
        }
    };
}

impl TtyBuffer<'_> {
    /// Queues `bytes` for the terminal (`tty_add`). While the terminal
    /// is blocked they are only counted.
    fn add(&mut self, bytes: &[u8]) {
        if self.flags.intersects(TtyFlags::TTY_BLOCK) {
            *self.discarded += bytes.len();
            return;
        }

        self.out.add(bytes);
        *self.written += bytes.len();

        TTY_LOG.with_borrow_mut(|log| {
            if let Some(log) = log {
                _ = std::io::Write::write(log, bytes);
            }
        });
        if self.flags.intersects(TtyFlags::TTY_STARTED) {
            tty_arm_write(self.event_out, self.fd, self.client);
        }
    }
}

impl TtySink for TtyBuffer<'_> {
    fn write(&mut self, bytes: &[u8]) {
        self.add(bytes);
    }

    fn utf8(&self) -> bool {
        self.utf8
    }

    fn must_arrive(&mut self) {
        *self.flags |= TtyFlags::TTY_NOBLOCK;
    }

    fn italics_as_standout(&self) -> bool {
        // SAFETY: the global options live as long as the server.
        unsafe {
            let s = options_get_string(GLOBAL_OPTIONS, "default-terminal").to_bytes();
            s == b"screen" || s.starts_with(b"screen-")
        }
    }
}

/// Runs `f` with a writer over `tty`: its state, its description and
/// what the client is like.
///
/// # Panics
/// When the tty is not open.
#[inline]
pub(crate) fn tty_out<R>(tty: &mut Tty, f: impl FnOnce(&mut TtyOut<'_, TtyBuffer<'_>>) -> R) -> R {
    let env = TtyEnv {
        blocked: tty.flags.intersects(TtyFlags::TTY_BLOCK),
        nocursor: tty.flags.intersects(TtyFlags::TTY_NOCURSOR),
        started: tty.flags.intersects(TtyFlags::TTY_STARTED),
        theme_colours: tty.theme_colours,
        theme: tty.theme,
    };
    let mut sink = tty_buffer!(tty);
    let mut out = TtyOut {
        st: &mut tty.state,
        term: tty.term.as_deref().expect("the tty is open"),
        env,
        sink: &mut sink,
    };
    f(&mut out)
}

/// Writes a capability (`tty_putcode`).
pub fn tty_putcode(tty: &mut Tty, code: TtyCodeCode) {
    tty_out(tty, |o| o.putcode(code));
}

/// Writes a capability with one number.
pub fn tty_putcode_i(tty: &mut Tty, code: TtyCodeCode, a: i32) {
    tty_out(tty, |o| o.putcode_i(code, a));
}

/// Writes a capability with two strings.
pub fn tty_putcode_ss(tty: &mut Tty, code: TtyCodeCode, a: &[u8], b: &[u8]) {
    tty_out(tty, |o| o.putcode_ss(code, a, b));
    if tty.flags.intersects(TtyFlags::TTY_STARTED) {
        let fd = tty.raw_fd();
        tty_arm_write(&mut tty.event_out, fd, tty.client);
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

/// The defaults, the palette and the dim that a target's cells are drawn
/// with, None for a target that no terminal shows.
///
/// # Safety
/// The panes and clients in the registries must be valid.
unsafe fn tty_target_style(target: WriteTarget) -> Option<(GridCell, *const ColourPalette, u32)> {
    unsafe {
        match target {
            WriteTarget::None => None,
            WriteTarget::Pane(id) => {
                let wp = pane_ptr_from_id(Some(id));
                if wp.is_null() {
                    return None;
                }
                let (defaults, dim) = tty_default_colours(wp);
                Some((defaults, &raw const (*wp).term.palette, dim))
            }
            WriteTarget::Popup(cid) => {
                let pd = crate::overlay::client_popup(cid)?;
                let mut defaults = pd.defaults;
                if defaults.fg == Colour::DEFAULT {
                    defaults.fg = pd.palette.fg;
                }
                if defaults.bg == Colour::DEFAULT {
                    defaults.bg = pd.palette.bg;
                }
                Some((defaults, &raw const pd.palette, 0))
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
                    (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
                }
            }
            WriteTarget::Popup(cid) => {
                if let Some(pd) = crate::overlay::client_popup(cid) {
                    pd.redraw();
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
    c: *mut Client,
    invisible: bool,
) -> Shown {
    unsafe {
        let mut ctx = TtyCtx { pos: *pos, ..TtyCtx::default() };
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
                (ctx.place.rxoff, ctx.place.ryoff) = (rxoff, ryoff);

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
                    .intersects(WindowPaneFlags::PANE_REDRAW | WindowPaneFlags::PANE_DROP)
                {
                    return Shown::Stop;
                }
                if (*c).flags.intersects(ClientFlag::REDRAWWINDOW) {
                    // Redraw is already deferred to redraw the window,
                    // which will redraw this pane too.
                    (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
                    return Shown::Stop;
                }

                ctx.view = (*c).view;
                ctx.place.xoff = rxoff;
                ctx.place.yoff = ryoff;
                if status_at_line(c) == 0 {
                    ctx.place.yoff += status_line_size(c) as i32;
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
                let Some((x, y)) = pd.place(c) else {
                    return Shown::Skip;
                };
                let size = (*c).tty_size();
                ctx.view = ClientView { sx: size.sx, sy: size.sy, ..ClientView::default() };
                let (x, y) = (x as i32, y as i32);
                ctx.place = DrawPlace { xoff: x, yoff: y, rxoff: x, ryoff: y };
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
pub unsafe fn tty_client_ready(c: *mut Client, invisible: bool) -> bool {
    unsafe {
        if client_get_session(c).is_null() || !(*c).has_tty_term() {
            return false;
        }
        if (*c).flags.intersects(ClientFlag::SUSPENDED) {
            return false;
        }

        // If invisible panes are allowed (used for passthrough), don't
        // care if redrawing or frozen.
        if invisible {
            return true;
        }

        if (*c).flags.intersects(ClientFlag::REDRAWWINDOW) {
            return false;
        }
        if (*c).tty_flags().intersects(TtyFlags::TTY_FREEZE) {
            return false;
        }
        true
    }
}

thread_local! {
    /// The clients that show each window, see `src/tty/shown.rs`.
    static SHOWN: std::cell::RefCell<ShownClients> = std::cell::RefCell::new(ShownClients::default());
}

/// The window client `c`'s session shows, None without a session.
///
/// # Safety
/// `c` must be a valid client.
unsafe fn tty_client_window(c: *mut Client) -> Option<WindowId> {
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
                .filter(|&id| client_from_id(id).is_some_and(|c| !(*c).flags.intersects(ClientFlag::DEAD)))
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
    mut f: impl FnMut(*mut Client, TtyCtx),
) {
    unsafe {
        let mut each = |c: *mut Client| -> bool {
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
                    if (*c).flags.intersects(ClientFlag::DEAD) {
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
    s: &Screen,
) {
    unsafe {
        let Some((defaults, palette, dim)) = tty_target_style(target) else {
            return;
        };
        let invisible = matches!(
            cmd,
            TtyCmd::RawString {
                allow_invisible_panes: true,
                ..
            }
        );
        let style = OutStyle {
            dim,
            ..tty_out_style(&raw const defaults, palette, s.hyperlinks())
        };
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
            if (*c).with_tty_out(|o| o.command(cmd, &draw)) == Outcome::Redraw {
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
                (*c).with_tty(tty_sync_start);
            }
        });
    }
}

/// Draws image `im`, just stored in the target's screen, on the
/// clients that show `target`.
///
/// # Safety
/// The panes and clients in the registries must be valid.
#[cfg(feature = "sixel")]
pub(crate) unsafe fn tty_write_image(target: WriteTarget, geo: Option<PaneGeometry>, pos: &TtyPos, im: &Image) {
    unsafe {
        tty_each_shown(target, geo, pos, false, |c, ctx| {
            (*c).with_tty(|tty| tty_sixelimage(tty, &ctx, im));
        });
    }
}

/// Draws the images of screen `s` of pane `wp` on client `c`, after a
/// redraw of the pane.
///
/// # Safety
/// `c`, `wp` and `s` must be valid.
#[cfg(feature = "sixel")]
pub unsafe fn tty_draw_images(c: *mut Client, wp: *mut WindowPane, s: &mut Screen) {
    unsafe {
        if winlink_window((*client_get_session(c)).curw_id()) != window_pane_window(wp) {
            return;
        }
        if pane_layout_cell(wp).is_none() {
            return;
        }
        let (rlower, rupper) = (s.rlower, s.rupper);
        for im in crate::image::image_list(s) {
            let (xoff, yoff) = ((*wp).xoff, (*wp).yoff);
            let mut ctx = TtyCtx {
                pos: TtyPos { ocx: im.px, ocy: im.py, orupper: rupper, orlower: rlower, sx: (*wp).sx, sy: (*wp).sy },
                place: DrawPlace { xoff, yoff, rxoff: xoff, ryoff: yoff },
                view: (*c).view,
            };
            if status_at_line(c) == 0 {
                ctx.place.yoff += status_line_size(c) as i32;
            }
            (*c).with_tty(|tty| tty_sixelimage(tty, &ctx, im));
        }
    }
}

/// Draws image `im` at the place `ctx` gives on a terminal: as sixel
/// where the terminal has it and its cell size is known, otherwise
/// the image's text (`tty_cmd_sixelimage`).
#[cfg(feature = "sixel")]
fn tty_sixelimage(tty: &mut Tty, ctx: &TtyCtx, im: &Image) {
    let si = &im.data;
    let fallback = (!tty.term().flags.intersects(TermFlags::TERM_SIXEL)
        && !tty_term_has(tty.term(), TtyCodeCode::Sxl))
        || tty.xpixel == 0
        || tty.ypixel == 0;

    let (sx, sy) = si.size_in_cells();
    log_debug!("tty_cmd_sixelimage: image is {sx}x{sy}");
    let Some(at) = ctx.clamp_area(ctx.pos.ocx, ctx.pos.ocy, sx, sy) else {
        return;
    };
    log_debug!("tty_cmd_sixelimage: clamping to {},{}-{},{}", at.i, at.j, at.rx, at.ry);

    let data = if fallback {
        Some(im.fallback.clone())
    } else {
        let Some(new) = si.scale(tty.xpixel, tty.ypixel, at.i, at.j, at.rx, at.ry, false) else {
            return;
        };
        new.print(Some(si))
    };
    if let Some(data) = data {
        log_debug!("tty_cmd_sixelimage: {} bytes: {}", data.len(), String::from_utf8_lossy(&data));
        tty_region_off(tty);
        tty_margin_off(tty);
        tty_cursor(tty, at.x, at.y);

        tty.flags |= TtyFlags::TTY_NOBLOCK;
        tty_add(tty, &data);
        tty_invalidate(tty);
    }
}

/// Sets the clipboards that `flags` names to the `len` bytes at `buf`
/// (`tty_set_selection`).
///
/// # Safety
/// `tty` must be a valid tty, `flags` a C string and `buf` valid for
/// `len` bytes.
/// Writes the string of capability `code` as it is, nothing when the
/// terminal does not have it.
fn tty_puts_string(tty: &mut Tty, code: TtyCodeCode) {
    let s = tty_term_string(tty.term(), code).to_vec();
    tty_puts(tty, &s);
}

/// Sets the terminal's clipboard `flags` to `data`, when it is started.
pub fn tty_set_selection(tty: &mut Tty, flags: &[u8], data: &[u8]) {
    if tty.flags.intersects(TtyFlags::TTY_STARTED) {
        tty_out(tty, |o| o.set_selection(flags, data));
    }
}

/// Queues `bytes` for the terminal, or counts them while it is blocked.
pub fn tty_add(tty: &mut Tty, bytes: &[u8]) {
    tty_buffer!(tty).add(bytes);
}

/// Writes `s` as it is.
pub fn tty_puts(tty: &mut Tty, s: &[u8]) {
    if !s.is_empty() {
        tty_add(tty, s);
    }
}

/// Sets the terminal's title, when it can.
pub fn tty_set_title(tty: &mut Tty, title: &[u8]) {
    tty_set_string(tty, TtyCodeCode::Tsl, title);
}

/// Writes `string` between capability `code` and Fsl, when the terminal
/// has both.
fn tty_set_string(tty: &mut Tty, code: TtyCodeCode, string: &[u8]) {
    if !tty_term_has(tty.term(), code) || !tty_term_has(tty.term(), TtyCodeCode::Fsl) {
        return;
    }
    tty_putcode(tty, code);
    tty_puts(tty, string);
    tty_putcode(tty, TtyCodeCode::Fsl);
}

/// Tells the terminal a progress bar's state and progress, when it has
/// the Spb capability (`tty_set_progress_bar`).
pub fn tty_set_progress_bar(tty: &mut Tty, bar: ProgressBar) {
    tty_out(tty, |o| {
        if o.term.has(TtyCodeCode::Spb) {
            o.putcode_ii(TtyCodeCode::Spb, bar.state as i32, bar.progress);
        }
    });
}

/// Sets the terminal's working directory, when it can.
pub fn tty_set_path(tty: &mut Tty, path: &[u8]) {
    tty_set_string(tty, TtyCodeCode::Swd, path);
}

/// Sets the terminal's modes to `mode`, with the cursor as screen `s`
/// asks when there is one (`tty_update_mode`).
pub fn tty_update_mode(tty: &mut Tty, mode: ModeFlag, s: Option<&Screen>) {
    let look = s.map(|s| CursorLook {
        ccolour: s.ccolour,
        default_ccolour: s.default_ccolour,
        cstyle: s.cstyle,
        default_cstyle: s.default_cstyle,
        default_mode: s.default_mode,
    });
    tty_out(tty, |o| o.update_mode(mode, look.as_ref()));
}

/// Is this window bigger than the terminal?
pub unsafe fn tty_window_bigger(c: *mut Client) -> bool {
    unsafe {
        let size = (*c).tty_size();
        let w = winlink_window((*client_get_session(c)).curw_id());

        size.sx < (*w).state.sx || size.sy - status_line_size(c) < (*w).state.sy
    }
}

/// The part of its current window client `c` should show: all of it
/// when it fits, else the part panned to or the part around the active
/// pane's cursor (`tty_window_offset1`).
///
/// # Safety
/// `c` must be a valid client with a current window.
pub unsafe fn tty_window_offset1(c: *mut Client) -> ClientView {
    unsafe {
        let w = winlink_window((*client_get_session(c)).curw_id());
        let wp = server_client_get_pane(c);
        let (tsx, tsy) = ((*c).tty_size().sx, (*c).tty_size().sy);
        let lines: u32 = status_line_size(c);

        if tsx >= (*w).state.sx && tsy - lines >= (*w).state.sy {
            (*c).pan_window = None;
            return ClientView { bigger: false, ox: 0, oy: 0, sx: (*w).state.sx, sy: (*w).state.sy };
        }

        let sx = tsx;
        let sy = tsy - lines;

        if (*c).pan_window == Some(WindowId((*w).id)) {
            if sx >= (*w).state.sx {
                (*c).pan_ox = 0;
            } else if (*c).pan_ox + sx > (*w).state.sx {
                (*c).pan_ox = (*w).state.sx - sx;
            }
            if sy >= (*w).state.sy {
                (*c).pan_oy = 0;
            } else if (*c).pan_oy + sy > (*w).state.sy {
                (*c).pan_oy = (*w).state.sy - sy;
            }
            return ClientView { bigger: true, ox: (*c).pan_ox, oy: (*c).pan_oy, sx, sy };
        }

        let (mut ox, mut oy) = (0, 0);
        if (*(*wp).screen).mode.intersects(ModeFlag::MODE_CURSOR) {
            // Unsigned as in C.
            let cx = ((*wp).xoff as u32).wrapping_add((*(*wp).screen).cx);
            let cy = ((*wp).yoff as u32).wrapping_add((*(*wp).screen).cy);

            if cx < sx {
                ox = 0;
            } else if cx > (*w).state.sx - sx {
                ox = (*w).state.sx - sx;
            } else {
                ox = cx - sx / 2;
            }

            if cy < sy {
                oy = 0;
            } else if cy > (*w).state.sy - sy {
                oy = (*w).state.sy - sy;
            } else {
                // The cursor's row is the last one shown (3.8).
                oy = cy - sy + 1;
            }
        }

        (*c).pan_window = None;
        ClientView { bigger: true, ox, oy, sx, sy }
    }
}

/// Update stored offsets for a window and redraw if necessary.
pub unsafe fn tty_update_window_offset(w: *mut Window) {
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
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn tty_update_client_offset(c: *mut Client) {
    unsafe {
        if !(*c).flags.intersects(ClientFlag::TERMINAL) {
            return;
        }

        let old = (*c).view;
        let new = tty_window_offset1(c);
        (*c).view = new;
        if (new.ox, new.oy, new.sx, new.sy) == (old.ox, old.oy, old.sx, old.sy) {
            return;
        }

        log_debug!(
            "tty_update_client_offset: {} offset has changed ({},{} {}x{} -> {},{} {}x{})",
            (*c).name,
            old.ox,
            old.oy,
            old.sx,
            old.sy,
            new.ox,
            new.oy,
            new.sx,
            new.sy,
        );

        (*c).flags |= ClientFlag::REDRAWWINDOW | ClientFlag::REDRAWSTATUS;
    }
}

/// The parts of `nx` cells from `px` on row `py` of client `c` that its
/// overlay leaves visible.
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn tty_check_overlay_range(c: *mut Client, px: u32, py: u32, nx: u32, r: &mut VisibleRanges) {
    unsafe { crate::overlay::overlay_visible(c, px, py, nx, r) }
}

/// Starts synchronized output, when the terminal has it and it has not
/// started yet.
pub fn tty_sync_start(tty: &mut Tty) {
    if tty.flags.intersects(TtyFlags::TTY_BLOCK | TtyFlags::TTY_SYNCING) {
        return;
    }
    tty.flags |= TtyFlags::TTY_SYNCING;
    if tty_term_has(tty.term(), TtyCodeCode::Sync) {
        tty_putcode_i(tty, TtyCodeCode::Sync, 1);
    }
}

/// Ends synchronized output, when it was started.
pub fn tty_sync_end(tty: &mut Tty) {
    if tty.flags.intersects(TtyFlags::TTY_BLOCK) || !tty.flags.intersects(TtyFlags::TTY_SYNCING) {
        return;
    }
    tty.flags &= !TtyFlags::TTY_SYNCING;
    if tty_term_has(tty.term(), TtyCodeCode::Sync) {
        tty_putcode_i(tty, TtyCodeCode::Sync, 2);
    }
}

/// Turns every style off (`tty_reset`).
pub fn tty_reset(tty: &mut Tty) {
    tty_out(tty, |o| {
        o.reset();
    });
}

/// Forgets what tmux believes about the terminal and puts a started
/// terminal into a known state (`tty_invalidate`).
pub fn tty_invalidate(tty: &mut Tty) {
    if tty.flags.intersects(TtyFlags::TTY_STARTED) {
        tty_out(tty, |o| o.invalidate(true));
    } else {
        // A tty that is not started may have no description.
        tty.state.forget();
        tty.state.mode = ModeFlag::MODE_CURSOR;
    }
}

/// Turns the scroll region off.
pub fn tty_region_off(tty: &mut Tty) {
    tty_out(tty, |o| {
        o.region_off();
    });
}

/// Turns the margins off.
pub fn tty_margin_off(tty: &mut Tty) {
    tty_out(tty, |o| {
        o.margin_off();
    });
}

/// Moves the cursor to column `cx` of row `cy` (`tty_cursor`).
pub fn tty_cursor(tty: &mut Tty, cx: u32, cy: u32) {
    tty_out(tty, |o| o.cursor(cx, cy));
}

/// The style context as the writer takes it.
///
/// # Safety
/// `defaults` must be a valid cell and `palette` NULL or valid, both for
/// the lifetime of the result.
pub(crate) unsafe fn tty_out_style<'a>(
    defaults: *const GridCell,
    palette: *const ColourPalette,
    hl: Option<&'a HyperlinksRef>,
) -> OutStyle<'a> {
    unsafe {
        OutStyle {
            defaults: &*defaults,
            palette: ptr_to_ref(palette),
            links: hl.map(|hl| hl as &dyn out::TtyLinks),
            dim: 0,
        }
    }
}

/// The default cell with the colours of pane `wp`'s palette
/// (`tty_window_default_style`).
pub unsafe fn tty_window_default_style(wp: *mut WindowPane) -> GridCell {
    unsafe {
        let mut gc = GRID_DEFAULT_CELL;
        gc.fg = (*wp).term.palette.fg;
        gc.bg = (*wp).term.palette.bg;
        gc
    }
}

/// The default colours of pane `wp` (`tty_default_colours`): its active
/// or other window style over its palette, and the style's `dim=`.
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn tty_default_colours(wp: *mut WindowPane) -> (GridCell, u32) {
    unsafe {
        let mut gc = GRID_DEFAULT_CELL;

        if (*wp).flags.intersects(WindowPaneFlags::PANE_STYLECHANGED) {
            // log_debug("%%%u: style changed", (*wp).id);
            (*wp).flags &= !WindowPaneFlags::PANE_STYLECHANGED;
            let ((active, active_dim), (normal, dim)) = crate::format::format_pane_styles(wp);
            (*wp).cached_active_gc = active;
            (*wp).cached_active_dim = active_dim;
            (*wp).cached_gc = normal;
            (*wp).cached_dim = dim;
        }

        if gc.fg == Colour::DEFAULT {
            if wp == window_active_pane(window_pane_window(wp)) && (*wp).cached_active_gc.fg != Colour::DEFAULT {
                gc.fg = (*wp).cached_active_gc.fg;
            } else {
                gc.fg = (*wp).cached_gc.fg;
            }
        }

        if gc.bg == Colour::DEFAULT {
            if wp == window_active_pane(window_pane_window(wp)) && (*wp).cached_active_gc.bg != Colour::DEFAULT {
                gc.bg = (*wp).cached_active_gc.bg;
            } else {
                gc.bg = (*wp).cached_gc.bg;
            }
        }

        let dim = if wp == window_active_pane(window_pane_window(wp)) {
            (*wp).cached_active_dim
        } else {
            (*wp).cached_dim
        };
        (gc, dim)
    }
}

/// Clipboard query timeout callback: clears OSC 52 query state.
fn tty_clipboard_query_fire(cid: ClientId) {
    try_with_tty(cid, |tty| tty.queries.clipboard = false);
}

/// Asks a started terminal for its clipboard, once until it answers or
/// the query times out.
pub fn tty_clipboard_query(tty: &mut Tty) {
    if !tty.flags.intersects(TtyFlags::TTY_STARTED) || tty.queries.clipboard {
        return;
    }
    tty_putcode_ss(tty, TtyCodeCode::Ms, b"", b"?");

    let cid = tty.client;
    tty.queries.clipboard = true;
    tty.clipboard_timer = timer_add(
        Duration::from_secs(TTY_QUERY_TIMEOUT as u64),
        Box::new(move || tty_clipboard_query_fire(cid)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tty of 80 by 24 with `n` bytes waiting for the terminal.
    fn behind_by(n: usize) -> Tty {
        let mut tty = Tty::new(ClientId(1));
        tty.out.add(&vec![b'x'; n]);
        tty
    }

    #[test]
    fn a_terminal_that_falls_behind_is_blocked_and_its_output_thrown_away() {
        let start = tty_block_start(&behind_by(0));
        let mut tty = behind_by(start);
        assert!(tty_block_maybe(&mut tty));
        assert!(tty.flags.intersects(TtyFlags::TTY_BLOCK));
        assert!(tty.out.is_empty());
        assert_eq!(tty.discarded_total, start);

        // While it is blocked, what is written is only counted.
        tty_buffer!(tty).add(b"more");
        assert!(tty.out.is_empty());
        assert_eq!(tty.discarded, 4);
        // Nothing waits, so there is nothing to block; the terminal stays
        // blocked until the block timer finds it caught up.
        assert!(!tty_block_maybe(&mut tty));
        assert!(tty.flags.intersects(TtyFlags::TTY_BLOCK));
    }

    #[test]
    fn a_terminal_a_little_behind_is_not_blocked() {
        let start = tty_block_start(&behind_by(0));
        let mut tty = behind_by(start - 1);
        assert!(!tty_block_maybe(&mut tty));
        assert!(!tty.flags.intersects(TtyFlags::TTY_BLOCK));
        assert_eq!(tty.out.len(), start - 1);
        assert_eq!(tty.discarded_total, 0);
    }

    #[test]
    fn output_that_must_arrive_is_never_blocked() {
        let start = tty_block_start(&behind_by(0));
        let mut tty = behind_by(start);
        tty.flags |= TtyFlags::TTY_NOBLOCK;
        assert!(!tty_block_maybe(&mut tty));
        assert_eq!(tty.out.len(), start);
    }
}
