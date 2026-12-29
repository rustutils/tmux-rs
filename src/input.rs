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
use std::ptr::{NonNull, null_mut};
use std::time::Duration;

use tmux_event::{Evbuffer, timer_add};
use tmux_types::Colour;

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
use crate::pane::terminal::PaneView;
use crate::paste::{paste_add, paste_get_top};
use crate::screen::Screen;
use crate::screen::write::{
    ScreenPen, WriteTarget, screen_write_start_sync, screen_write_stop_sync,
};
use crate::server::client::{
    CLIENT_UNATTACHEDFLAGS, Client, ClientId, ClientInputRequest, 
    client_get_session,
};
use crate::server::fns::{server_redraw_window_borders, server_status_window};
use crate::server::state::{each_client, each_client_mut, with_client, with_client_mut};
use crate::session::{session_from_id, session_has, session_ptr_id};
use crate::tmux::{GLOBAL_OPTIONS, GLOBAL_W_OPTIONS, get_timer};
use crate::tty::term::TtyCodeCode;
use crate::tty::{TtyFlags, tty_default_colours, tty_putcode_ss, tty_puts, tty_set_selection};
use crate::window::{
    PaneId, WindowFlag, WindowPane, WindowPaneFlags, pane_id_from_ptr, pane_ptr_from_id,
    window_pane_arm_write, window_pane_get_bg, window_pane_get_fg,
    window_pane_get_fg_control_client, window_pane_get_theme, window_pane_window, window_set_name,
    window_update_activity, winlink_get,
};
use crate::{colour, libc};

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
    /// The pane, or null.
    wp: *mut WindowPane,
    /// Where answers go, or null.
    event: *mut Evbuffer,
    /// The palette, or null.
    palette: *mut ColourPalette,
    /// The client of a popup.
    client: Option<ClientId>,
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
    /// The target's pane and palette must be valid or null while the
    /// host is used, and the palette not borrowed elsewhere during its
    /// calls.
    unsafe fn new(target: Target) -> Self {
        Self { target }
    }
}

impl InputHost for PaletteHost {
    fn option(&mut self, option: InputOption) -> i64 {
        let wp = self.target.wp;
        // SAFETY: the pane is valid or null, as `new` asks, and the
        // option trees exist while the server runs.
        unsafe {
            // A pane's options, or those of new windows without a pane.
            let pane = if wp.is_null() {
                GLOBAL_W_OPTIONS
            } else {
                (*wp).options
            };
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
        colour_palette_get(unsafe { self.target.palette.as_ref() }, Colour::from_raw(n)).map_or(-1, Colour::raw)
    }

    fn palette_set(&mut self, n: i32, c: i32) -> bool {
        // SAFETY: the palette is valid or null, as `new` asks.
        colour_palette_set(unsafe { self.target.palette.as_mut() }, n, Colour::from_raw(c)) != 0
    }

    fn palette_clear(&mut self) {
        // SAFETY: the palette is valid or null, as `new` asks.
        colour_palette_clear(unsafe { self.target.palette.as_mut() });
    }

    fn set_default_colour(&mut self, fg: bool, c: i32) -> bool {
        // SAFETY: the palette and pane are valid or null, as `new` asks.
        // The pane's flags are not part of the screen the writer holds.
        unsafe {
            let Some(palette) = self.target.palette.as_mut() else {
                return false;
            };
            if fg {
                palette.fg = Colour::from_raw(c);
            } else {
                palette.bg = Colour::from_raw(c);
            }
            if !self.target.wp.is_null() {
                (*self.target.wp).flags |= WindowPaneFlags::PANE_STYLECHANGED;
                // A new background may be a new theme.
                if !fg {
                    (*self.target.wp).flags |= WindowPaneFlags::PANE_THEMECHANGED;
                }
            }
            true
        }
    }

    fn parse_colour(&mut self, s: &[u8]) -> i32 {
        let Ok(s) = CString::new(s) else {
            return -1;
        };
        colour_parse_x11(&s).raw()
    }
}

/// Input timer callback: waited too long for a terminator, reset to
/// ground.
unsafe fn input_timer_fire(pane_id: PaneId) {
    unsafe {
        let wp = pane_ptr_from_id(Some(pane_id));
        if wp.is_null() {
            return;
        }
        log_debug!(
            "input_timer_callback: {} expired",
            (*wp).term.parser.state_name()
        );
        (*wp).term.parser.reset();
        input_apply_timer(wp);
    }
}

/// Starts or stops the pane's timer as its parser asked. The timer gives
/// up on a string (OSC, DCS, APC, rename) that has not ended after five
/// seconds.
unsafe fn input_apply_timer(wp: *mut WindowPane) {
    unsafe {
        match (*wp).term.parser.take_timer() {
            Some(true) => {
                (*wp).input_timer = None;
                if let Some(id) = pane_id_from_ptr(wp) {
                    (*wp).input_timer = timer_add(
                        Duration::from_secs(5),
                        Box::new(move || input_timer_fire(id)),
                    );
                }
            }
            Some(false) => (*wp).input_timer = None,
            None => (),
        }
    }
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
        palette: Option<&mut ColourPalette>,
        buf: &[u8],
    ) {
        if buf.is_empty() {
            return;
        }
        let mut pen = ScreenPen::new(write_target);
        let target = Target {
            wp: null_mut(),
            event: answers.map_or(null_mut(), std::ptr::from_mut),
            palette: palette.map_or(null_mut(), std::ptr::from_mut),
            client: self.client,
        };
        // SAFETY: the pen writes to `s`, and the target's answers and
        // palette are borrowed for this call.
        unsafe {
            input_run(&raw mut self.parser, &mut pen, s, target, buf);
        }
        pen.writer(s).finish();
        // A screen without a pane has no timer: a string that never
        // ends is only left by the next ESC, CAN or SUB.
        self.parser.take_timer();
    }
}

/// Gives a pane a new parser, when its program starts.
pub unsafe fn input_init_pane(wp: *mut WindowPane) {
    unsafe {
        input_forget_requests(wp);
        (*wp).term.parser = InputParser::new();
        (*wp).input_timer = None;
    }
}

/// Ends a pane's parsing, when its program is replaced or the pane
/// goes: its requests are forgotten, synchronized output ends and the
/// timers stop.
pub unsafe fn input_free_pane(wp: *mut WindowPane) {
    unsafe {
        input_forget_requests(wp);
        screen_write_stop_sync(wp);
        (*wp).input_timer = None;
    }
}

/// Forgets every request of a pane's parser, also at the clients whose
/// terminals were asked.
unsafe fn input_forget_requests(wp: *mut WindowPane) {
    unsafe {
        let Some(id) = pane_id_from_ptr(wp) else {
            return;
        };
        (*wp).term.parser.clear_requests();
        (*wp).request_timer = None;
        each_client_mut(|c| c.input_requests.retain(|r| r.pane != id));
    }
}

/// Resets a pane's parser, and with `clear` its screen too.
pub unsafe fn input_reset_pane(wp: *mut WindowPane, clear: bool) {
    unsafe {
        (*wp).term.parser.reset();
        input_apply_timer(wp);

        if clear {
            let mut pen = if (*wp).modes.is_empty() {
                ScreenPen::pane(wp)
            } else {
                ScreenPen::new(WriteTarget::None)
            };
            let extended_keys = options_get_number(GLOBAL_OPTIONS, "extended-keys") == 2;
            let mut w = pen.writer(&mut (*wp).term.base);
            w.reset(extended_keys);
            w.finish();
        }
    }
}

/// The bytes a pane received since its parser was last in the ground
/// state: the start of a sequence that has not ended.
pub unsafe fn input_pending(wp: *const WindowPane) -> Vec<u8> {
    unsafe { (*wp).term.parser.pending().to_vec() }
}

/// What the parser knows without asking, for a pane or (null) for a
/// screen without one.
unsafe fn input_config(wp: *mut WindowPane) -> InputConfig {
    unsafe {
        if wp.is_null() {
            return InputConfig::default();
        }
        let w = window_pane_window(wp);
        InputConfig {
            has_pane: true,
            pixels: Some(((*w).state.xpixel, (*w).state.ypixel)),
        }
    }
}

/// Parses `bytes` with `parser` onto the screen `s` with `pen`, carrying
/// out the parser's effects as they come. The caller ends the pen's run.
///
/// # Safety
///
/// `parser` must be valid and not otherwise used during the call, `s`
/// valid, and the target's pointers valid or null.
unsafe fn input_run(
    parser: *mut InputParser,
    pen: &mut ScreenPen,
    s: *mut Screen,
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
            off += (*parser).parse(&cfg, &bytes[off..], &mut pen.writer(&mut *s), &mut host);
            for effect in (*parser).take_effects() {
                input_effect(parser, pen, s, target, effect);
            }
        }
    }
}

/// Carries out one effect of the parser.
#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
unsafe fn input_effect(
    parser: *mut InputParser,
    #[cfg_attr(not(feature = "sixel"), expect(unused_variables))] pen: &mut ScreenPen,
    s: *mut Screen,
    target: Target,
    effect: InputEffect,
) {
    unsafe {
        let wp = target.wp;
        match effect {
            InputEffect::Reply(reply) => {
                if !target.event.is_null() {
                    (*target.event).add(&reply);
                }
            }
            InputEffect::Bell => {
                if !wp.is_null() {
                    events_fire_pane("pane-bell", wp);
                    alerts_queue(
                        NonNull::new(window_pane_window(wp)).unwrap(),
                        WindowFlag::BELL,
                    );
                }
            }
            InputEffect::TitleChanged(title) => {
                if !wp.is_null() {
                    input_fire_pane_title_changed(wp, &String::from_utf8_lossy(&title));
                    server_redraw_window_borders(window_pane_window(wp));
                    server_status_window(window_pane_window(wp));
                }
            }
            InputEffect::Redraw => {
                if !wp.is_null() {
                    server_redraw_window_borders(window_pane_window(wp));
                    server_status_window(window_pane_window(wp));
                }
            }
            InputEffect::Rename(name) => {
                if !wp.is_null() {
                    input_rename(wp, &name);
                }
            }
            InputEffect::SetClipboard { clip, data } => {
                let clip = CString::new(clip).unwrap_or_default();
                if wp.is_null() {
                    // A popup: the clipboard of the client that shows it.
                    let set = target.client.and_then(|id| {
                        with_client(id, |c| c.with_tty(|tty| tty_set_selection(tty, clip.as_bytes(), &data)))
                    });
                    if set.is_none() {
                        return;
                    }
                    paste_add(None, data);
                    return;
                }
                let mut pen = ScreenPen::pane(wp);
                let mut w = pen.writer(&mut *(*wp).active_screen_mut());
                w.set_selection(&clip, &data);
                w.finish();
                events_fire_pane("pane-set-clipboard", wp);

                paste_add(None, data);
            }
            InputEffect::ClipboardQuery { end, clip } => {
                if target.event.is_null() {
                    return;
                }
                // The newest paste buffer, nothing without one.
                let Some(pb) = paste_get_top() else {
                    return;
                };
                input_reply_clipboard(&mut *target.event, pb.data(), end, clip);
            }
            InputEffect::Request { id, kind, idx } => {
                input_add_request(wp, parser, id, kind, idx);
            }
            InputEffect::DefaultColourQuery { fg, end } => {
                if wp.is_null() || target.event.is_null() {
                    return;
                }
                let c = if fg {
                    input_default_fg(wp)
                } else {
                    window_pane_get_bg(wp)
                };
                // Behind the requests that are waiting, as every answer.
                if let Some(reply) = osc_colour_reply(if fg { 10 } else { 11 }, 0, c, end)
                    && let Some(reply) = (*parser).hold_reply(reply, get_timer())
                {
                    log_debug!("input_reply: {}", String::from_utf8_lossy(&reply));
                    (*target.event).add(&reply);
                }
            }
            InputEffect::Hyperlink { uri, id } => {
                let link = (*s)
                    .hyperlinks()
                    .map_or(0, |hl| hl.put(&uri, id.as_deref()));
                let text = String::from_utf8_lossy(&uri);
                match &id {
                    None => log_debug!("hyperlink (anonymous) {text} = {link}"),
                    Some(id) => log_debug!("hyperlink (id={}) {text} = {link}", String::from_utf8_lossy(id)),
                }
                (*parser).set_link(link);
            }
            InputEffect::Sixel { data, p2, bg } => {
                #[cfg(feature = "sixel")]
                if !wp.is_null() {
                    let w = window_pane_window(wp);
                    let (xpixel, ypixel) = ((*w).state.xpixel, (*w).state.ypixel);
                    if let Some(si) = SixelImage::parse(&data, p2, xpixel, ypixel) {
                        pen.sixel_image(&mut *s, si, bg);
                    }
                }
                #[cfg(not(feature = "sixel"))]
                let _ = (data, p2, bg);
            }
            InputEffect::SyncStart => screen_write_start_sync(wp),
            InputEffect::Shell(mark) => {
                if wp.is_null() {
                    return;
                }
                let now = libc::time(null_mut());
                match mark {
                    ShellMark::Prompt => {
                        (*wp).last_prompt_time = now;
                        events_fire_pane("pane-shell-prompt", wp);
                    }
                    ShellMark::CommandStarted => {
                        (*wp).cmd_start_time = now;
                        (*wp).cmd_end_time = 0;
                        (*wp).flags |= WindowPaneFlags::PANE_CMDRUNNING;
                        (*wp).cmd_status = -1;
                        input_fire_command_event(wp, "pane-command-started");
                    }
                    ShellMark::CommandFinished(status) => {
                        (*wp).cmd_end_time = now;
                        (*wp).flags &= !WindowPaneFlags::PANE_CMDRUNNING;
                        (*wp).cmd_status = status;
                        input_fire_command_event(wp, "pane-command-finished");
                    }
                }
            }
            InputEffect::Theme(request) => {
                if wp.is_null() {
                    return;
                }
                if request != ThemeRequest::NoUpdates {
                    (*wp).last_theme = window_pane_get_theme(wp);
                }
                (*wp).flags &= !WindowPaneFlags::PANE_THEMECHANGED;
                if request == ThemeRequest::Report && !target.event.is_null() {
                    match (*wp).last_theme {
                        colour::ClientTheme::Dark => (*target.event).add(b"\x1b[?997;1n"),
                        colour::ClientTheme::Light => (*target.event).add(b"\x1b[?997;2n"),
                        colour::ClientTheme::Unknown => (),
                    }
                }
            }
        }
    }
}

/// Fires an event for a command of the pane's shell (OSC 133), with the
/// command's status, times and duration as far as they are known.
unsafe fn input_fire_command_event(wp: *mut WindowPane, name: &str) {
    unsafe {
        let (tstart, tend) = ((*wp).cmd_start_time, (*wp).cmd_end_time);

        let fs = CmdFindState::from_pane(wp, CmdFindFlags::empty())
            .unwrap_or_else(|| CmdFindState::cleared(CmdFindFlags::empty()));
        let mut payload = crate::events::payload_for_pane(wp);
        if let Some(s) = fs.s.and_then(|id| session_from_id(id)) {
            payload.set("session", crate::events::payload_session((*s).sid()));
        }
        if let Some(wl) = fs.wl.and_then(winlink_get) {
            payload.set_int("window_index", wl.idx);
        }

        if (*wp).cmd_status != -1 {
            payload.set_int("command_status", (*wp).cmd_status);
        }
        if tstart != 0 {
            payload.set_time("command_start_time", tstart);
        }
        if tend != 0 {
            payload.set_time("command_end_time", tend);
        }
        if tstart != 0 {
            let end = if (*wp).flags.intersects(WindowPaneFlags::PANE_CMDRUNNING) {
                libc::time(null_mut())
            } else {
                tend
            };
            payload.set_uint("command_duration", (end.max(tstart) - tstart) as u32);
        }

        crate::events::events_fire(name, payload, null_mut());
    }
}

/// The rename sequence: names the pane's window and turns its automatic
/// name off, or with an empty name gives it back to automatic-rename.
unsafe fn input_rename(wp: *mut WindowPane, name: &[u8]) {
    unsafe {
        let w = window_pane_window(wp);

        if name.is_empty() {
            let oo = &mut *(*w).options;
            if oo.get_only("automatic-rename").is_some() {
                _ = options_remove_or_default(oo, "automatic-rename", None);
            }
            if options_get_number((*w).options, "automatic-rename") == 0 {
                window_set_name(w, b"", true);
            }
        } else {
            (*(*w).options).set_number("automatic-rename", 0);
            window_set_name(w, name, true);
        }
        server_redraw_window_borders(w);
        server_status_window(w);
    }
}

/// Parse input from pane.
pub unsafe fn input_parse_pane(wp: *mut WindowPane) {
    unsafe {
        let new_data = (*wp).new_data((*wp).offset);
        let (data, new_size) = (new_data.as_ptr().cast_mut(), new_data.len());
        if new_size != 0 {
            (*wp).last_output_time = libc::time(null_mut());
        }
        input_parse_buffer(wp, data, new_size);
        (*wp).offset = (*wp).used_data((*wp).offset, new_size);
    }
}

/// Parse given input.
pub unsafe fn input_parse_buffer(wp: *mut WindowPane, buf: *mut u8, len: usize) {
    unsafe {
        if len == 0 {
            return;
        }
        (*wp).output_generation = (*wp).output_generation.wrapping_add(1);
        window_update_activity(NonNull::new(window_pane_window(wp)).unwrap());
        let in_mode = !(*wp).modes.is_empty();

        // The pane is reached through views (pane/terminal.rs), each used
        // only until the next call into code that may reach the pane.
        let first_activity = {
            let view = PaneView::of(&mut *wp);
            let first = !view.flags.intersects(WindowPaneFlags::PANE_ACTIVITY);
            *view.flags |= WindowPaneFlags::PANE_ACTIVITY;
            first
        };
        if first_activity {
            events_fire_pane("pane-activity", wp);
        }
        let (s, geo) = {
            let view = PaneView::of(&mut *wp);
            *view.flags |= WindowPaneFlags::PANE_CHANGED;
            // Flag new input while in a mode.
            if in_mode {
                *view.flags |= WindowPaneFlags::PANE_UNSEENCHANGES;
            }
            (&raw mut view.term.base, view.geo)
        };

        // No pane if there is a mode set as don't want to update the tty.
        let mut pen = if in_mode {
            ScreenPen::new(WriteTarget::None)
        } else {
            ScreenPen::with_geometry(WriteTarget::Pane(PaneId((*wp).id)), Some(geo))
        };

        let target = Target {
            wp,
            event: &raw mut (*wp).event_output,
            palette: &raw mut (*wp).term.palette,
            client: None,
        };
        input_run(
            &raw mut (*wp).term.parser,
            &mut pen,
            s,
            target,
            std::slice::from_raw_parts(buf, len),
        );
        pen.writer(&mut *s).finish();
        input_apply_timer(wp);
        input_start_request_timer(wp);
    }
}

/// Fires pane-title-changed with the new title.
///
/// # Safety
/// `wp` must be a valid pane in a valid window.
pub unsafe fn input_fire_pane_title_changed(wp: *mut WindowPane, title: &str) {
    unsafe {
        let mut payload = crate::events::payload_for_pane(wp);
        payload.set_string("new_title", title);
        crate::events::events_fire("pane-title-changed", payload, null_mut());
    }
}

/// The foreground colour a pane's program is told when it asks (OSC
/// 10): what a control client gave, the pane's style, or the terminal's
/// own colour of an attached client. -1 when none is known.
unsafe fn input_default_fg(wp: *mut WindowPane) -> i32 {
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
unsafe fn input_add_request(
    wp: *mut WindowPane,
    parser: *mut InputParser,
    id: u64,
    kind: RequestKind,
    idx: i32,
) {
    unsafe {
        // The client used last, with when: the first of them on a tie.
        let mut best: Option<(ClientId, crate::timestamp::Timestamp)> = None;
        if !wp.is_null() {
            let w = window_pane_window(wp);
            each_client(|c| {
                if c.flags.intersects(CLIENT_UNATTACHEDFLAGS) {
                    return;
                }
                let s = client_get_session(c);
                if s.is_null() || !session_has(session_ptr_id(s), &*w) {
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
        let Some((pane, (c, _))) = pane_id_from_ptr(wp).zip(best) else {
            // Nobody to ask. What waited only for this is sent.
            for reply in (*parser).cancel_request(id) {
                input_write_reply(wp, &reply);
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
}

/// Writes an answer to a pane's program, outside a parse.
unsafe fn input_write_reply(wp: *mut WindowPane, reply: &[u8]) {
    unsafe {
        if wp.is_null() {
            return;
        }
        log_debug!("input_send_reply: {}", String::from_utf8_lossy(reply));
        (*wp).event_output.add(reply);
        window_pane_arm_write(wp);
    }
}

/// Carries out what left a pane's request queue: held answers are
/// written, and requests that were given up are forgotten at their
/// clients. `answer` is what the terminal said to the request that was
/// answered.
unsafe fn input_release(
    wp: *mut WindowPane,
    released: Vec<Released>,
    answer: Option<&InputRequestData>,
) {
    unsafe {
        let Some(pane) = pane_id_from_ptr(wp) else {
            return;
        };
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
                        input_reply_clipboard(&mut (*wp).event_output, buf, end, *clip);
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
            let wp = pane_ptr_from_id(Some(r.pane));
            if !wp.is_null() {
                (*wp).term.parser.remove_request(r.id);
            }
        }
        let Some(found) = found else {
            return;
        };

        let wp = pane_ptr_from_id(Some(found.pane));
        if wp.is_null() {
            return;
        }
        let released = (*wp).term.parser.answer_request(found.id);
        input_release(wp, released, Some(data));
    }
}

/// Forgets the requests a client's terminal has not answered, when the
/// client goes.
pub unsafe fn input_cancel_requests(c: &mut Client) {
    unsafe {
        for r in std::mem::take(&mut c.input_requests) {
            let wp = pane_ptr_from_id(Some(r.pane));
            if !wp.is_null() {
                (*wp).term.parser.remove_request(r.id);
            }
        }
    }
}

/// Starts the pane's request timer when its parser has requests and the
/// timer is not running.
unsafe fn input_start_request_timer(wp: *mut WindowPane) {
    unsafe {
        if (*wp).request_timer.is_some() || !(*wp).term.parser.has_requests() {
            return;
        }
        let Some(id) = pane_id_from_ptr(wp) else {
            return;
        };
        (*wp).request_timer = timer_add(
            Duration::from_millis(100),
            Box::new(move || input_request_timer_fire(id)),
        );
    }
}

/// Request timer: gives up the requests that are too old and sends what
/// waited behind them.
unsafe fn input_request_timer_fire(pane_id: PaneId) {
    unsafe {
        let wp = pane_ptr_from_id(Some(pane_id));
        if wp.is_null() {
            return;
        }
        (*wp).request_timer = None;
        let released = (*wp).term.parser.expire_requests(get_timer());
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
    static mut PALETTE: *mut ColourPalette = null_mut();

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

        PALETTE = Box::into_raw(Box::new(colour::colour_palette_init()));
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

        ictx.parse_screen(&mut *SCREEN, WriteTarget::None, None, PALETTE.as_mut(), data);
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
        palette: ColourPalette,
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
                palette: colour_palette_init(),
                answers: Evbuffer::new(),
                _guard: guard,
            }
        }

        fn feed(&mut self, bytes: &[u8]) {
            self.ictx.parse_screen(
                &mut self.screen,
                WriteTarget::None,
                Some(&mut self.answers),
                Some(&mut self.palette),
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
        assert_eq!(p.palette.fg, Colour::rgb(0xff, 0, 0));
        assert_eq!(p.palette.bg, Colour::rgb(0, 0, 0xff));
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
