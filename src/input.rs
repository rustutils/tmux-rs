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

//! Based on the description by Paul Williams at:
//!
//! <https://vt100.net/emu/dec_ansi_parser>
//!
//! With the following changes:
//!
//! - 7-bit only.
//!
//! - Support for UTF-8.
//!
//! - OSC (but not APC) may be terminated by \007 as well as ST.
//!
//! - A state for APC similar to OSC. Some terminals appear to use this to set
//!   the title.
//!
//! - A state for the screen \033k...\033\\ sequence to rename a window. This is
//!   pretty stupid but not supporting it is more trouble than it is worth.
//!
//! - Special handling for ESC inside a DCS to allow arbitrary byte sequences to
//!   be passed to the underlying terminals.
//!
//! The parser itself is `input/parser.rs`, safe code that never sees a
//! pane. This file is its adapter with input.c's names: it starts the
//! writer, answers the parser's questions (options, the time, the
//! palette) as its `InputHost`, runs the parser, and carries out what
//! the parser leaves as
//! `InputEffect` values (answers to the program, events, redraws, the
//! clipboard). The parser stops after each handler that left effects, so
//! they happen where C does them and never while the writer holds the
//! screen. A pane's parser lives in its `PaneTerminal`. A popup or copy
//! mode has an `InputCtx` of its own.
use std::ffi::CString;
use std::ptr::{null, null_mut};
use std::time::Duration;

use tmux_event::{Evbuffer, timer_add};
use tmux_types::Colour;

use crate::window::mode::window_mode_run;
use crate::alerts::alerts_queue;
use crate::cmd::find::{CmdFindFlags, CmdFindState};
use crate::colour::{
    ColourPalette, colour_palette_clear, colour_palette_get, colour_palette_set, colour_parse_x11,
};
use crate::compat::b64::b64_encode;
use crate::events::events_fire_pane;
#[cfg(feature = "sixel")]
use crate::image::sixel::SixelImage;
use crate::input::parser::{
    InputConfig, InputEffect, InputEnd, InputHost, InputOption, InputParser, Released, RequestKind,
    ShellMark, ThemeRequest, osc_colour_reply,
};
use crate::options::{options_get_number, options_remove_or_default};
use crate::pane::terminal::PaneGeometry;
use crate::paste::{paste_add, paste_get_top};
use crate::screen::Screen;
use crate::screen::write::{
    ScreenPen, WriteTarget, screen_write_start_sync, screen_write_stop_sync,
};
use crate::server::client::{CLIENT_UNATTACHEDFLAGS, Client, ClientId, ClientInputRequest, client_session};
use crate::server::fns::{server_redraw_window_borders, server_status_window};
use crate::server::state::{each_client, each_client_mut, session_exists, with_client, with_client_mut, with_pane, with_pane_mut, with_pane_opt, with_window};
use crate::session::{session_has};
use crate::tmux::{GLOBAL_OPTIONS, GLOBAL_W_OPTIONS, get_timer};
use crate::tty::term::TtyCodeCode;
use crate::tty::{TtyFlags, tty_default_colours, tty_putcode_ss, tty_puts, tty_set_selection};
use crate::window::{PaneId, WindowFlag, WindowPane, WindowPaneFlags, pane_options, pane_set_flags, pane_window, pane_window_id, window_options, window_pane_arm_write, window_pane_get_bg, window_pane_get_fg, window_pane_get_fg_control_client, window_pane_get_theme, window_pane_write_to_pty, window_set_name, window_update_activity, winlink_get};
use crate::{colour, libc};
use std::rc::Rc;
use std::cell::RefCell;

pub mod keys;
pub mod parser;

/// The parser of a screen that is not a pane's: a popup's, or the one
/// copy mode keeps a pane's output in.
pub struct InputCtx {
    parser: InputParser,
    /// The client a popup is shown on, whose terminal gets the
    /// clipboard the popup's program sets.
    client: Option<ClientId>,
}

/// What the parser's effects act on: the pane, or for a screen without
/// one only where answers go.
#[derive(Copy, Clone)]
struct Target {
    /// The pane, if the screen is one's.
    wp: Option<PaneId>,
    /// Where answers go without a pane, or null.
    event: *mut Evbuffer,
    /// The palette without a pane, or null. It is borrowed for each
    /// read and change, so what draws in between may read it.
    palette: *const RefCell<ColourPalette>,
    /// The client of a popup.
    client: Option<ClientId>,
}

impl Target {
    /// Lends where answers to the program go: the pane's output, or
    /// the answers of a screen without a pane. None when there is
    /// nowhere.
    ///
    /// # Safety
    /// `event` must be valid or null, and not borrowed elsewhere.
    unsafe fn with_event<R>(&self, f: impl FnOnce(&mut Evbuffer) -> R) -> Option<R> {
        match self.wp {
            Some(wp) => with_pane_mut(wp, |wp| f(&mut wp.event_output)),
            // SAFETY: as the caller promises.
            None => unsafe { self.event.as_mut() }.map(f),
        }
    }

    /// Lends the palette to read it, none when there is none.
    ///
    /// # Safety
    /// `palette` must be valid or null.
    unsafe fn with_palette<R>(&self, f: impl FnOnce(Option<&ColourPalette>) -> R) -> R {
        match self.wp {
            Some(wp) => with_pane_opt(Some(wp), |wp| f(wp.map(|wp| &*wp.term.palette))),
            // SAFETY: as the caller promises.
            None => f(unsafe { self.palette.as_ref() }.map(RefCell::borrow).as_deref()),
        }
    }

    /// Lends the palette to change it, none when there is none.
    ///
    /// # Safety
    /// As [`Target::with_palette`].
    unsafe fn with_palette_mut<R>(&self, f: impl FnOnce(Option<&mut ColourPalette>) -> R) -> R {
        match self.wp {
            Some(wp) => {
                // The palette is copied first if a command that is
                // being drawn shares it.
                let mut f = Some(f);
                let done = with_pane_mut(wp, |wp| (f.take().expect("first call"))(Some(Rc::make_mut(&mut wp.term.palette))));
                done.unwrap_or_else(|| (f.take().expect("the pane is gone"))(None))
            }
            // SAFETY: as the caller promises.
            None => f(unsafe { self.palette.as_ref() }.map(RefCell::borrow_mut).as_deref_mut()),
        }
    }
}

/// Something that lends a value for the length of a call: an exclusive
/// borrow (a popup's screen and parser), or a pane's cell, which is
/// borrowed only inside the call. So a pane's screen and parser are
/// free while the parser's effects run.
trait Lend<T> {
    /// Lends the value to `f`.
    fn lend<R>(&mut self, f: impl FnOnce(&mut T) -> R) -> R;
}

impl<T> Lend<T> for &mut T {
    fn lend<R>(&mut self, f: impl FnOnce(&mut T) -> R) -> R {
        f(self)
    }
}

impl<T> Lend<T> for Rc<RefCell<T>> {
    fn lend<R>(&mut self, f: impl FnOnce(&mut T) -> R) -> R {
        f(&mut self.borrow_mut())
    }
}

/// What the parser asks while it parses: options, the time, the palette
/// and the colour parser.
struct PaletteHost {
    target: Target,
}

impl PaletteHost {
    /// The host for `target`.
    ///
    /// # Safety
    ///
    /// The target's answers and palette must be valid or null while
    /// the host is used, and not borrowed elsewhere during its calls.
    unsafe fn new(target: Target) -> Self {
        Self { target }
    }
}

impl InputHost for PaletteHost {
    fn option(&mut self, option: InputOption) -> i64 {
        // SAFETY: the option trees exist while the server runs, and a
        // pane's while the pane does.
        unsafe {
            // A pane's options, or those of new windows without a pane.
            let pane = self.target.wp.map(pane_options).filter(|oo| !oo.is_null()).unwrap_or(GLOBAL_W_OPTIONS);
            match option {
                InputOption::ExtendedKeys => options_get_number(GLOBAL_OPTIONS, "extended-keys"),
                InputOption::SetClipboard => options_get_number(GLOBAL_OPTIONS, "set-clipboard"),
                InputOption::GetClipboard => options_get_number(GLOBAL_OPTIONS, "get-clipboard"),
                InputOption::BufferSize => {
                    options_get_number(GLOBAL_OPTIONS, "input-buffer-size")
                }
                InputOption::AllowPassthrough => options_get_number(pane, "allow-passthrough"),
                InputOption::CursorStyle => options_get_number(pane, "cursor-style"),
                InputOption::AllowSetTitle => options_get_number(pane, "allow-set-title"),
                InputOption::AllowRename => options_get_number(pane, "allow-rename"),
            }
        }
    }

    fn now(&mut self) -> u64 {
        get_timer()
    }

    fn palette_get(&mut self, n: i32) -> i32 {
        // SAFETY: the palette is valid or null, as `new` asks.
        unsafe { self.target.with_palette(|p| colour_palette_get(p, Colour::from_raw(n))) }.map_or(-1, Colour::raw)
    }

    fn palette_set(&mut self, n: i32, c: i32) -> bool {
        // SAFETY: the palette is valid or null, as `new` asks.
        unsafe { self.target.with_palette_mut(|p| colour_palette_set(p, n, Colour::from_raw(c))) != 0 }
    }

    fn palette_clear(&mut self) {
        // SAFETY: the palette is valid or null, as `new` asks.
        unsafe { self.target.with_palette_mut(colour_palette_clear) };
    }

    fn set_default_colour(&mut self, fg: bool, c: i32) -> bool {
        // SAFETY: the palette is valid or null, as `new` asks.
        let set = unsafe {
            self.target.with_palette_mut(|palette| {
                let Some(palette) = palette else {
                    return false;
                };
                if fg {
                    palette.fg = Colour::from_raw(c);
                } else {
                    palette.bg = Colour::from_raw(c);
                }
                true
            })
        };
        if set && let Some(wp) = self.target.wp {
            // A new background may be a new theme.
            let theme = if fg { WindowPaneFlags::empty() } else { WindowPaneFlags::PANE_THEMECHANGED };
            pane_set_flags(wp, WindowPaneFlags::PANE_STYLECHANGED | theme);
        }
        set
    }

    fn parse_colour(&mut self, s: &[u8]) -> i32 {
        let Ok(s) = CString::new(s) else {
            return -1;
        };
        colour_parse_x11(&s).raw()
    }
}

/// A handle on the parser of pane `wp`, none for a pane that is gone.
fn pane_parser(wp: PaneId) -> Option<Rc<RefCell<InputParser>>> {
    with_pane(wp, |wp| Rc::clone(&wp.term.parser))
}

/// Input timer callback: waited too long for a terminator, reset to
/// ground.
fn input_timer_fire(wp: PaneId) {
    let Some(parser) = pane_parser(wp) else {
        return;
    };
    log_debug!("input_timer_callback: {} expired", parser.borrow().state_name());
    parser.borrow_mut().reset();
    input_apply_timer(wp);
}

/// Starts or stops the pane's timer as its parser asked. The timer gives
/// up on a string (OSC, DCS, APC, rename) that has not ended after five
/// seconds.
fn input_apply_timer(wp: PaneId) {
    let Some(timer) = pane_parser(wp).and_then(|parser| parser.borrow_mut().take_timer()) else {
        return;
    };
    with_pane_mut(wp, |pane| {
        pane.input_timer = None;
        if timer {
            pane.input_timer = timer_add(Duration::from_secs(5), Box::new(move || input_timer_fire(wp)));
        }
    });
}

impl InputCtx {
    /// Makes a parser for a screen without a pane (a popup, copy mode).
    /// `client` is the client a popup is shown on. Where answers and
    /// colours go is given to each [`InputCtx::parse_screen`].
    pub fn new(client: Option<ClientId>) -> Self {
        Self {
            parser: InputParser::new(),
            client,
        }
    }

    /// Parses `buf` into `s`. Answers to the program go to `answers` (a
    /// popup job's output) and the colours it sets to `palette`, both
    /// borrowed for this call only.
    pub fn parse_screen(
        &mut self,
        s: &mut Screen,
        write_target: WriteTarget,
        answers: Option<&mut Evbuffer>,
        palette: Option<&RefCell<ColourPalette>>,
        buf: &[u8],
    ) {
        if buf.is_empty() {
            return;
        }
        let mut pen = ScreenPen::new(write_target);
        let target = Target {
            wp: None,
            event: answers.map_or(null_mut(), std::ptr::from_mut),
            palette: palette.map_or(null(), std::ptr::from_ref),
            client: self.client,
        };
        // SAFETY: the pen writes to `s`, and the target's answers and
        // palette are borrowed for this call.
        unsafe {
            input_run(&mut &mut self.parser, &mut pen, &mut &mut *s, target, buf);
        }
        pen.writer(s).finish();
        // A screen without a pane has no timer: a string that never
        // ends is only left by the next ESC, CAN or SUB.
        self.parser.take_timer();
    }
}

/// Gives a pane a new parser, when its program starts.
pub fn input_init_pane(wp: PaneId) {
    input_forget_requests(wp);
    with_pane_mut(wp, |wp| {
        wp.term.parser = Rc::new(RefCell::new(InputParser::new()));
        wp.input_timer = None;
    });
}

/// Ends a pane's parsing, when its program is replaced or the pane
/// goes: its requests are forgotten, synchronized output ends and the
/// timers stop.
pub fn input_free_pane(wp: PaneId) {
    input_forget_requests(wp);
    screen_write_stop_sync(wp);
    with_pane_mut(wp, |wp| wp.input_timer = None);
}

/// Forgets every request of a pane's parser, also at the clients whose
/// terminals were asked.
fn input_forget_requests(wp: PaneId) {
    let Some(parser) = pane_parser(wp) else {
        return;
    };
    parser.borrow_mut().clear_requests();
    with_pane_mut(wp, |wp| wp.request_timer = None);
    each_client_mut(|c| c.input_requests.retain(|r| r.pane != wp));
}

/// Resets a pane's parser, and with `clear` its screen too.
pub unsafe fn input_reset_pane(wp: PaneId, clear: bool) {
    unsafe {
        let Some((parser, base, in_mode)) =
            with_pane(wp, |wp| (Rc::clone(&wp.term.parser), Rc::clone(&wp.term.base), !wp.modes.is_empty()))
        else {
            return;
        };
        parser.borrow_mut().reset();
        input_apply_timer(wp);

        if clear {
            let mut pen = if in_mode { ScreenPen::new(WriteTarget::None) } else { ScreenPen::pane(wp) };
            let extended_keys = options_get_number(GLOBAL_OPTIONS, "extended-keys") == 2;
            let mut base = base.borrow_mut();
            let mut w = pen.writer(&mut base);
            w.reset(extended_keys);
            w.finish();
        }
    }
}

/// The bytes a pane received since its parser was last in the ground
/// state: the start of a sequence that has not ended. Nothing while
/// the parser is parsing.
pub fn input_pending(wp: &WindowPane) -> Vec<u8> {
    wp.term.parser.try_borrow().map(|parser| parser.pending().to_vec()).unwrap_or_default()
}

/// What the parser knows without asking, for a pane or for a screen
/// without one.
fn input_config(wp: Option<PaneId>) -> InputConfig {
    let Some(wp) = wp else {
        return InputConfig::default();
    };
    InputConfig {
        has_pane: true,
        pixels: pane_window(wp).and_then(|w| with_window(w, |w| (w.state.xpixel, w.state.ypixel))),
    }
}

/// Parses `bytes` with `parser` onto the screen `s` with `pen`, carrying
/// out the parser's effects as they come. The caller ends the pen's run.
///
/// # Safety
///
/// The target's pointers must be valid or null.
unsafe fn input_run(
    parser: &mut impl Lend<InputParser>,
    pen: &mut ScreenPen,
    s: &mut impl Lend<Screen>,
    target: Target,
    bytes: &[u8],
) {
    unsafe {
        let cfg = input_config(target.wp);
        let mut host = PaletteHost::new(target);

        let mut off = 0;
        while off < bytes.len() {
            // The parser and the screen are borrowed only inside this
            // call. It returns early when a handler left effects, which
            // run with nothing borrowed.
            off += parser.lend(|parser| s.lend(|s| parser.parse(&cfg, &bytes[off..], &mut pen.writer(s), &mut host)));
            for effect in parser.lend(InputParser::take_effects) {
                input_effect(parser, pen, s, target, effect);
            }
        }
    }
}

/// Carries out one effect of the parser.
#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
unsafe fn input_effect(
    parser: &mut impl Lend<InputParser>,
    #[cfg_attr(not(feature = "sixel"), expect(unused_variables))] pen: &mut ScreenPen,
    s: &mut impl Lend<Screen>,
    target: Target,
    effect: InputEffect,
) {
    unsafe {
        let wp = target.wp;
        match effect {
            InputEffect::Reply(reply) => {
                target.with_event(|event| event.add(&reply));
            }
            InputEffect::Bell => {
                if let Some(wp) = wp {
                    events_fire_pane("pane-bell", wp);
                    alerts_queue(
                        pane_window_id(wp),
                        WindowFlag::BELL,
                    );
                }
            }
            InputEffect::TitleChanged(title) => {
                if let Some(wp) = wp {
                    input_fire_pane_title_changed(wp, &String::from_utf8_lossy(&title));
                    server_redraw_window_borders(pane_window_id(wp));
                    server_status_window(pane_window_id(wp));
                }
            }
            InputEffect::Redraw => {
                if let Some(wp) = wp {
                    server_redraw_window_borders(pane_window_id(wp));
                    server_status_window(pane_window_id(wp));
                }
            }
            InputEffect::Rename(name) => {
                if let Some(wp) = wp {
                    input_rename(wp, &name);
                }
            }
            InputEffect::SetClipboard { clip, data } => {
                let clip = CString::new(clip).unwrap_or_default();
                let Some(wp) = wp else {
                    // A popup: the clipboard of the client that shows it.
                    let set = target.client.and_then(|id| {
                        with_client(id, |c| c.with_tty(|tty| tty_set_selection(tty, clip.as_bytes(), &data)))
                    });
                    if set.is_none() {
                        return;
                    }
                    paste_add(None, data);
                    return;
                };
                // On the screen the pane shows: its own, which `s` lends,
                // or its mode's.
                let Some(shown) = with_pane(wp, |wp| wp.shown_mode().map(|wme| wme.id)) else {
                    return;
                };
                let mut pen = ScreenPen::pane(wp);
                match shown {
                    None => s.lend(|s| {
                        let mut w = pen.writer(s);
                        w.set_selection(&clip, &data);
                        w.finish();
                    }),
                    // The mode is out of its entry while its screen is
                    // written, as drawing reads the pane.
                    Some(id) => {
                        window_mode_run(wp, id, |mode, _| {
                            if let Some(mut shown) = mode.screen_mut() {
                                let mut w = pen.writer(&mut shown);
                                w.set_selection(&clip, &data);
                                w.finish();
                            }
                        });
                    }
                }
                events_fire_pane("pane-set-clipboard", wp);

                paste_add(None, data);
            }
            InputEffect::ClipboardQuery { end, clip } => {
                // The newest paste buffer, nothing without one.
                let Some(pb) = paste_get_top() else {
                    return;
                };
                target.with_event(|event| input_reply_clipboard(event, pb.data(), end, clip));
            }
            InputEffect::Request { id, kind, idx } => {
                input_add_request(wp, parser, id, kind, idx);
            }
            InputEffect::DefaultColourQuery { fg, end } => {
                let Some(wp) = wp else {
                    return;
                };
                let c = if fg {
                    input_default_fg(wp)
                } else {
                    window_pane_get_bg(wp)
                };
                // Behind the requests that are waiting, as every answer.
                if let Some(reply) = osc_colour_reply(if fg { 10 } else { 11 }, 0, c, end)
                    && let Some(reply) = parser.lend(|parser| parser.hold_reply(reply, get_timer()))
                {
                    log_debug!("input_reply: {}", String::from_utf8_lossy(&reply));
                    target.with_event(|event| event.add(&reply));
                }
            }
            InputEffect::Hyperlink { uri, id } => {
                let link = s.lend(|s| s.hyperlinks().map_or(0, |hl| hl.put(&uri, id.as_deref())));
                let text = String::from_utf8_lossy(&uri);
                match &id {
                    None => log_debug!("hyperlink (anonymous) {text} = {link}"),
                    Some(id) => log_debug!("hyperlink (id={}) {text} = {link}", String::from_utf8_lossy(id)),
                }
                parser.lend(|parser| parser.set_link(link));
            }
            InputEffect::Sixel { data, p2, bg } => {
                #[cfg(feature = "sixel")]
                if let Some(wp) = wp {
                    let (xpixel, ypixel) =
                        with_window(pane_window_id(wp), |w| (w.state.xpixel, w.state.ypixel)).expect("window is gone");
                    if let Some(si) = SixelImage::parse(&data, p2, xpixel, ypixel) {
                        s.lend(|s| pen.sixel_image(s, si, bg));
                    }
                }
                #[cfg(not(feature = "sixel"))]
                let _ = (data, p2, bg);
            }
            InputEffect::SyncStart => {
                if let Some(wp) = wp {
                    screen_write_start_sync(wp);
                }
            }
            InputEffect::Shell(mark) => {
                let Some(wp) = wp else {
                    return;
                };
                let now = libc::time(null_mut());
                match mark {
                    ShellMark::Prompt => {
                        with_pane_mut(wp, |wp| wp.last_prompt_time = now);
                        events_fire_pane("pane-shell-prompt", wp);
                    }
                    ShellMark::CommandStarted => {
                        with_pane_mut(wp, |wp| {
                            wp.cmd_start_time = now;
                            wp.cmd_end_time = 0;
                            wp.flags |= WindowPaneFlags::PANE_CMDRUNNING;
                            wp.cmd_status = -1;
                        });
                        input_fire_command_event(wp, "pane-command-started");
                    }
                    ShellMark::CommandFinished(status) => {
                        with_pane_mut(wp, |wp| {
                            wp.cmd_end_time = now;
                            wp.flags &= !WindowPaneFlags::PANE_CMDRUNNING;
                            wp.cmd_status = status;
                        });
                        input_fire_command_event(wp, "pane-command-finished");
                    }
                }
            }
            InputEffect::Theme(request) => {
                let Some(wp) = wp else {
                    return;
                };
                let theme = (request != ThemeRequest::NoUpdates).then(|| window_pane_get_theme(wp));
                with_pane_mut(wp, |wp| {
                    if let Some(theme) = theme {
                        wp.last_theme = theme;
                    }
                    wp.flags &= !WindowPaneFlags::PANE_THEMECHANGED;
                    if request == ThemeRequest::Report {
                        match wp.last_theme {
                            colour::ClientTheme::Dark => wp.event_output.add(b"\x1b[?997;1n"),
                            colour::ClientTheme::Light => wp.event_output.add(b"\x1b[?997;2n"),
                            colour::ClientTheme::Unknown => (),
                        }
                    }
                });
            }
        }
    }
}

/// Fires an event for a command of the pane's shell (OSC 133), with the
/// command's status, times and duration as far as they are known.
unsafe fn input_fire_command_event(wp: PaneId, name: &str) {
    unsafe {
        let Some((tstart, tend, status, running)) = with_pane(wp, |wp| {
            (wp.cmd_start_time, wp.cmd_end_time, wp.cmd_status, wp.flags.intersects(WindowPaneFlags::PANE_CMDRUNNING))
        }) else {
            return;
        };

        let fs = CmdFindState::from_pane(wp, CmdFindFlags::empty())
            .unwrap_or_else(|| CmdFindState::cleared(CmdFindFlags::empty()));
        let mut payload = crate::events::payload_for_pane(wp);
        if let Some(s) = fs.s.filter(|&id| session_exists(id)) {
            payload.set("session", crate::events::payload_session(s));
        }
        if let Some(wl) = fs.wl.and_then(winlink_get) {
            payload.set_int("window_index", wl.idx);
        }

        if status != -1 {
            payload.set_int("command_status", status);
        }
        if tstart != 0 {
            payload.set_time("command_start_time", tstart);
        }
        if tend != 0 {
            payload.set_time("command_end_time", tend);
        }
        if tstart != 0 {
            let end = if running { libc::time(null_mut()) } else { tend };
            payload.set_uint("command_duration", (end.max(tstart) - tstart) as u32);
        }

        crate::events::events_fire(name, payload, null_mut());
    }
}

/// The rename sequence: names the pane's window and turns its automatic
/// name off, or with an empty name gives it back to automatic-rename.
unsafe fn input_rename(wp: PaneId, name: &[u8]) {
    unsafe {
        let w = pane_window_id(wp);

        if name.is_empty() {
            let oo = &mut *window_options(w);
            if oo.get_only("automatic-rename").is_some() {
                _ = options_remove_or_default(oo, "automatic-rename", None);
            }
            if options_get_number(window_options(w), "automatic-rename") == 0 {
                window_set_name(w, b"", true);
            }
        } else {
            (*window_options(w)).set_number("automatic-rename", 0);
            window_set_name(w, name, true);
        }
        server_redraw_window_borders(w);
        server_status_window(w);
    }
}

/// Parse input from pane.
pub unsafe fn input_parse_pane(wp: PaneId) {
    unsafe {
        // The new output is copied: parsing it reaches the pane.
        let Some(data) = with_pane_mut(wp, |wp| {
            let data = wp.new_data(wp.offset).to_vec();
            if !data.is_empty() {
                wp.last_output_time = libc::time(null_mut());
            }
            data
        }) else {
            return;
        };
        input_parse_buffer(wp, &data);
        with_pane_mut(wp, |wp| wp.offset = wp.used_data(wp.offset, data.len()));
    }
}

/// Parse given input.
pub unsafe fn input_parse_buffer(wp: PaneId, buf: &[u8]) {
    unsafe {
        if buf.is_empty() {
            return;
        }
        let Some((first_activity, in_mode, geo, mut parser, mut base)) = with_pane_mut(wp, |wp| {
            wp.output_generation = wp.output_generation.wrapping_add(1);
            let first_activity = !wp.flags.intersects(WindowPaneFlags::PANE_ACTIVITY);
            let in_mode = !wp.modes.is_empty();
            wp.flags |= WindowPaneFlags::PANE_ACTIVITY | WindowPaneFlags::PANE_CHANGED;
            // Flag new input while in a mode.
            if in_mode {
                wp.flags |= WindowPaneFlags::PANE_UNSEENCHANGES;
            }
            let geo = PaneGeometry { xoff: wp.xoff, yoff: wp.yoff, sx: wp.sx, sy: wp.sy };
            (first_activity, in_mode, geo, Rc::clone(&wp.term.parser), Rc::clone(&wp.term.base))
        }) else {
            return;
        };
        window_update_activity(pane_window_id(wp));
        if first_activity {
            events_fire_pane("pane-activity", wp);
        }

        // No pane if there is a mode set as don't want to update the tty.
        let mut pen = if in_mode {
            ScreenPen::new(WriteTarget::None)
        } else {
            ScreenPen::with_geometry(WriteTarget::Pane(wp), Some(geo))
        };

        let target = Target { wp: Some(wp), event: null_mut(), palette: null(), client: None };
        input_run(&mut parser, &mut pen, &mut base, target, buf);
        pen.writer(&mut base.borrow_mut()).finish();
        input_apply_timer(wp);
        input_start_request_timer(wp);
    }
}

/// Fires pane-title-changed with the new title.
///
/// # Safety
/// `wp` must be a valid pane in a valid window.
pub unsafe fn input_fire_pane_title_changed(wp: PaneId, title: &str) {
    unsafe {
        let mut payload = crate::events::payload_for_pane(wp);
        payload.set_string("new_title", title);
        crate::events::events_fire("pane-title-changed", payload, null_mut());
    }
}

/// The foreground colour a pane's program is told when it asks (OSC
/// 10): what a control client gave, the pane's style, or the terminal's
/// own colour of an attached client. -1 when none is known.
unsafe fn input_default_fg(wp: PaneId) -> i32 {
    unsafe {
        let mut c = window_pane_get_fg_control_client(wp);
        if c == -1 {
            let (defaults, _) = tty_default_colours(wp);
            if defaults.fg.is_default() {
                c = window_pane_get_fg(wp);
            } else {
                c = defaults.fg.raw();
            }
        }
        c
    }
}

/// Writes the answer to a clipboard query (OSC 52) to `evb`: the
/// clipboard's letter when one is known (`clip`, 0 for none), the data in
/// base64, and the terminator the query had.
pub fn input_reply_clipboard(evb: &mut Evbuffer, data: &[u8], end: InputEnd, clip: u8) {
    if data.len() >= (i32::MAX as usize * 3 / 4) - 1 {
        return;
    }
    let out = b64_encode(data);

    evb.add(b"\x1b]52;");
    if clip != 0 {
        evb.add(&[clip]);
    }
    evb.add(b";");
    evb.add(&out);
    evb.add(end.bytes());
}

/// What an outside terminal answered to a request.
pub enum InputRequestData<'a> {
    /// The colour `c` of palette entry `idx`.
    Palette {
        /// The entry.
        idx: i32,
        /// Its colour.
        c: i32,
    },
    /// The clipboard's data, and the clipboard's letter or 0.
    Clipboard {
        /// The data.
        buf: &'a [u8],
        /// Which clipboard.
        clip: u8,
    },
}

/// Sends a request of a pane's parser to the terminal of the client
/// that showed the pane's window and was used last. When there is no
/// such client the request is taken back.
fn input_add_request(
    wp: Option<PaneId>,
    parser: &mut impl Lend<InputParser>,
    id: u64,
    kind: RequestKind,
    idx: i32,
) {
    // The client used last, with when: the first of them on a tie.
    let mut best: Option<(ClientId, crate::timestamp::Timestamp)> = None;
    if let Some(wp) = wp {
        let w = pane_window_id(wp);
        each_client(|c| {
            if c.flags.intersects(CLIENT_UNATTACHEDFLAGS) {
                return;
            }
            let s = client_session(c);
            if s.is_none() || !session_has(s, w) {
                return;
            }
            if !c.tty_flags().intersects(TtyFlags::TTY_STARTED) {
                return;
            }
            if best.is_none_or(|(_, latest)| c.activity_time > latest) {
                best = Some((c.id, c.activity_time));
            }
        });
    }
    let Some((pane, (c, _))) = wp.zip(best) else {
        // Nobody to ask. What waited only for this is sent.
        for reply in parser.lend(|parser| parser.cancel_request(id)) {
            if let Some(wp) = wp {
                input_write_reply(wp, &reply);
            }
        }
        return;
    };

    with_client_mut(c, |c| {
        c.input_requests.push(ClientInputRequest {
            pane,
            id,
            kind,
            idx,
        });
        match kind {
            RequestKind::Palette => {
                let query = format!("\x1b]4;{idx};?\x1b\\");
                c.with_tty(|tty| tty_puts(tty, query.as_bytes()));
            }
            RequestKind::Clipboard => {
                c.with_tty(|tty| tty_putcode_ss(tty, TtyCodeCode::Ms, b"", b"?"));
            }
        }
    });
}

/// Writes an answer to a pane's program, outside a parse.
fn input_write_reply(wp: PaneId, reply: &[u8]) {
    log_debug!("input_send_reply: {}", String::from_utf8_lossy(reply));
    window_pane_write_to_pty(wp, reply);
}

/// Carries out what left a pane's request queue: held answers are
/// written, and requests that were given up are forgotten at their
/// clients. `answer` is what the terminal said to the request that was
/// answered.
unsafe fn input_release(
    wp: PaneId,
    released: Vec<Released>,
    answer: Option<&InputRequestData>,
) {
    unsafe {
        let pane = wp;
        for item in released {
            match item {
                Released::Reply(reply) => input_write_reply(wp, &reply),
                Released::Dropped { id } => {
                    each_client_mut(|c| c.input_requests.retain(|r| r.pane != pane || r.id != id));
                }
                Released::Answered { idx, end, .. } => match answer {
                    Some(InputRequestData::Palette { c, .. }) => {
                        if let Some(reply) = osc_colour_reply(4, idx, *c, end) {
                            input_write_reply(wp, &reply);
                        }
                    }
                    Some(InputRequestData::Clipboard { buf, clip }) => {
                        let state = options_get_number(GLOBAL_OPTIONS, "get-clipboard");
                        if state == 0 || state == 1 {
                            continue;
                        }
                        if state == 3 {
                            paste_add(None, buf.to_vec());
                        }
                        with_pane_mut(wp, |wp| input_reply_clipboard(&mut wp.event_output, buf, end, *clip));
                        window_pane_arm_write(wp);
                    }
                    None => (),
                },
            }
        }
    }
}

/// A client's terminal answered a request: the oldest request of this
/// kind (and for a palette entry of this index) is the one. Requests
/// before it at this client get no answer any more.
///
/// The client is borrowed only while its requests are taken: the answer
/// goes to the pane after.
pub fn input_request_reply(c: ClientId, data: &InputRequestData) {
    // SAFETY: the panes are found by their IDs, so they are alive, and no
    // other reference to them is held here.
    unsafe {
        let taken = with_client_mut(c, |c| {
            let mut over: Vec<ClientInputRequest> = Vec::new();
            while !c.input_requests.is_empty() {
                let r = c.input_requests.remove(0);
                let matches = match data {
                    InputRequestData::Palette { idx, .. } => r.kind == RequestKind::Palette && r.idx == *idx,
                    InputRequestData::Clipboard { .. } => r.kind == RequestKind::Clipboard,
                };
                if matches {
                    return (over, Some(r));
                }
                over.push(r);
            }
            (over, None)
        });
        let Some((over, found)) = taken else {
            return;
        };
        // Not what was asked first: those requests are over.
        for r in over {
            if let Some(parser) = pane_parser(r.pane) {
                parser.borrow_mut().remove_request(r.id);
            }
        }
        let Some(found) = found else {
            return;
        };

        let Some(parser) = pane_parser(found.pane) else {
            return;
        };
        let released = parser.borrow_mut().answer_request(found.id);
        input_release(found.pane, released, Some(data));
    }
}

/// Forgets the requests a client's terminal has not answered, when the
/// client goes.
pub fn input_cancel_requests(c: &mut Client) {
    for r in std::mem::take(&mut c.input_requests) {
        if let Some(parser) = pane_parser(r.pane) {
            parser.borrow_mut().remove_request(r.id);
        }
    }
}

/// Starts the pane's request timer when its parser has requests and the
/// timer is not running.
fn input_start_request_timer(wp: PaneId) {
    if pane_parser(wp).is_none_or(|parser| !parser.borrow().has_requests()) {
        return;
    }
    with_pane_mut(wp, |pane| {
        if pane.request_timer.is_none() {
            pane.request_timer = timer_add(
                Duration::from_millis(100),
                // SAFETY: the timer runs from the event loop, with
                // nothing borrowed.
                Box::new(move || unsafe { input_request_timer_fire(wp) }),
            );
        }
    });
}

/// Request timer: gives up the requests that are too old and sends what
/// waited behind them.
unsafe fn input_request_timer_fire(wp: PaneId) {
    unsafe {
        let Some(parser) = pane_parser(wp) else {
            return;
        };
        with_pane_mut(wp, |wp| wp.request_timer = None);
        let released = parser.borrow_mut().expire_requests(get_timer());
        input_release(wp, released, None);
        input_start_request_timer(wp);
    }
}

/// Fuzz-friendly wrapper: feeds arbitrary bytes through the input parser state
/// machine. Creates a parser without a pane (no TTY output), a real
/// screen to write to, and processes the input. No shell commands are executed.
#[cfg(fuzzing)]
pub fn fuzz_input_parse(data: &[u8]) {
    use std::sync::Once;
    static INIT: Once = Once::new();

    // Leaked resources. These are created once and reused across fuzz iterations.
    // This is intentional: the fuzzer runs millions of iterations and we don't want
    // allocation overhead per call. The parser is reset between calls.
    static mut ICTX: Option<InputCtx> = None;
    static mut SCREEN: *mut Screen = null_mut();
    static mut PALETTE: *const RefCell<ColourPalette> = null();

    INIT.call_once(|| unsafe {
        // Input parser needs global options for some escape sequence handling.
        use crate::options::store::{
            OPTIONS_TABLE_SERVER, OPTIONS_TABLE_SESSION, OPTIONS_TABLE_WINDOW,
        };
        use crate::options::options_create;
        use crate::options::table::OPTIONS_TABLE;
        use crate::tmux::{GLOBAL_OPTIONS, GLOBAL_S_OPTIONS, GLOBAL_W_OPTIONS};

        GLOBAL_OPTIONS = options_create(null_mut());
        GLOBAL_S_OPTIONS = options_create(null_mut());
        GLOBAL_W_OPTIONS = options_create(null_mut());
        for oe in &OPTIONS_TABLE {
            if oe.scope & OPTIONS_TABLE_SERVER != 0 {
                (*GLOBAL_OPTIONS).set_default(oe);
            }
            if oe.scope & OPTIONS_TABLE_SESSION != 0 {
                (*GLOBAL_S_OPTIONS).set_default(oe);
            }
            if oe.scope & OPTIONS_TABLE_WINDOW != 0 {
                (*GLOBAL_W_OPTIONS).set_default(oe);
            }
        }

        PALETTE = Box::into_raw(Box::new(RefCell::new(colour::colour_palette_init())));
        ICTX = Some(InputCtx::new(None));

        SCREEN = Box::into_raw(Box::new(Screen::new(80, 24, 1000)));
    });

    if data.is_empty() {
        return;
    }

    unsafe {
        // Reset the input parser to ground state between iterations.
        let ictx = (*(&raw mut ICTX)).as_mut().unwrap();
        ictx.parser.reset();

        ictx.parse_screen(&mut *SCREEN, WriteTarget::None, None, PALETTE.as_ref(), data);
    }
}

#[cfg(test)]
mod tests {
    //! The adapter with a screen that has no pane: answers reach the
    //! buffer, colours the palette, links the screen's hyperlinks. The
    //! parser itself is tested in `input_parser`.

    use tmux_event::Evbuffer;

    use super::*;
    use crate::colour::colour_palette_init;
    use crate::options::store::{
        OPTIONS_TABLE_SERVER, OPTIONS_TABLE_SESSION, OPTIONS_TABLE_WINDOW,
    };
    use crate::options::table::OPTIONS_TABLE;
    use crate::screen::write::test_utf8_locale;

    /// The option globals and the writer's free list are not thread
    /// safe, so these tests run one at a time.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    unsafe fn init_globals() {
        use std::sync::Once;
        static INIT: Once = Once::new();
        INIT.call_once(|| unsafe {
            use crate::options::options_create;
            use crate::tmux::{GLOBAL_OPTIONS, GLOBAL_S_OPTIONS, GLOBAL_W_OPTIONS};

            test_utf8_locale();
            GLOBAL_OPTIONS = options_create(null_mut());
            GLOBAL_S_OPTIONS = options_create(null_mut());
            GLOBAL_W_OPTIONS = options_create(null_mut());
            for oe in &OPTIONS_TABLE {
                if oe.scope & OPTIONS_TABLE_SERVER != 0 {
                    (*GLOBAL_OPTIONS).set_default(oe);
                }
                if oe.scope & OPTIONS_TABLE_SESSION != 0 {
                    (*GLOBAL_S_OPTIONS).set_default(oe);
                }
                if oe.scope & OPTIONS_TABLE_WINDOW != 0 {
                    (*GLOBAL_W_OPTIONS).set_default(oe);
                }
            }
        });
    }

    /// A parser for a screen without a pane, with a buffer for answers
    /// and a palette, as a popup has.
    struct Popup {
        ictx: InputCtx,
        screen: Screen,
        palette: RefCell<ColourPalette>,
        answers: Evbuffer,
        _guard: std::sync::MutexGuard<'static, ()>,
    }

    impl Popup {
        fn new(cols: u32, rows: u32) -> Self {
            let guard = LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            unsafe { init_globals() };
            Popup {
                ictx: InputCtx::new(None),
                screen: Screen::new(cols, rows, 0),
                palette: RefCell::new(colour_palette_init()),
                answers: Evbuffer::new(),
                _guard: guard,
            }
        }

        fn feed(&mut self, bytes: &[u8]) {
            self.ictx.parse_screen(
                &mut self.screen,
                WriteTarget::None,
                Some(&mut self.answers),
                Some(&self.palette),
                bytes,
            );
        }

        fn answers(&self) -> Vec<u8> {
            self.answers.as_slice().to_vec()
        }
    }

    #[test]
    fn colours_reach_the_palette() {
        let mut p = Popup::new(20, 5);
        p.feed(b"\x1b]10;rgb:ff/00/00\x07\x1b]11;rgb:00/00/ff\x07\x1b]4;1;#102030\x07");
        p.feed(b"\x1b]4;1;?\x07");
        assert_eq!(p.palette.borrow().fg, Colour::rgb(0xff, 0, 0));
        assert_eq!(p.palette.borrow().bg, Colour::rgb(0, 0, 0xff));
        assert_eq!(p.answers(), b"\x1b]4;1;rgb:1010/2020/3030\x07");
        // A full reset forgets them.
        p.feed(b"\x1bc\x1b]4;1;?\x07");
        assert_eq!(p.answers(), b"\x1b]4;1;rgb:1010/2020/3030\x07");
    }

    #[test]
    fn a_hyperlink_is_stored_in_the_screen() {
        let mut p = Popup::new(20, 5);
        p.feed(b"\x1b]8;id=a;http://example.org\x1b\\AB\x1b]8;;\x1b\\C");
        let link = p.screen.grid.get_cell(0, 0).link;
        assert_ne!(link, 0);
        assert_eq!(p.screen.grid.get_cell(1, 0).link, link);
        assert_eq!(p.screen.grid.get_cell(2, 0).link, 0);

        let stored = p.screen.hyperlinks().unwrap().get(link).unwrap();
        assert_eq!(&*stored.uri, b"http://example.org");
        assert_eq!(&*stored.internal_id, b"a");
    }

    #[test]
    fn a_string_that_does_not_end_is_left_by_the_next_sequence() {
        let mut p = Popup::new(20, 5);
        p.feed(b"\x1b]2;never ends");
        p.feed(b"\x1b[3;3Hx");
        assert_eq!((p.screen.cx, p.screen.cy), (3, 2));
    }
}
