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
//! The parser itself is `input_parser.rs`, safe code that never sees a
//! pane. This file is its adapter with input.c's names: it starts the
//! writer, reads the options the handlers want into an `InputConfig`,
//! runs the parser, and carries out what the parser leaves as
//! `InputEffect` values (answers to the program, events, redraws, the
//! clipboard). The parser stops after each handler that left effects, so
//! they happen where C does them and never while the writer holds the
//! screen. A pane's parser lives in its `PaneTerminal`. A popup or copy
//! mode has an `input_ctx` of its own.
use std::time::Duration;

use crate::compat::b64::b64_ntop;
use crate::input_parser::{InputConfig, InputEffect, InputHost, InputParser, osc_colour_reply};
use crate::options_::{
    options_get_number_, options_get_only, options_remove_or_default, options_set_number,
};
use crate::pane_terminal::PaneView;
use crate::*;

/// The parser of a screen that is not a pane's: a popup's, or the one
/// copy mode keeps a pane's output in. Made by [`input_init`].
pub struct input_ctx {
    parser: InputParser,
    /// Where answers to the program go (a popup job's output), or null.
    /// Borrowed, not owned.
    event: *mut evbuffer,
    /// The colours the program sets, or null.
    palette: *mut colour_palette,
}

/// What the parser's effects act on: the pane, or for a screen without
/// one only where answers go.
#[derive(Copy, Clone)]
struct Target {
    /// The pane, or null.
    wp: *mut window_pane,
    /// Where answers go, or null.
    event: *mut evbuffer,
    /// The palette, or null.
    palette: *mut colour_palette,
}

/// The parser's view of the palette and of the colour parser.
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
    fn palette_get(&mut self, n: i32) -> i32 {
        // SAFETY: the palette is valid or null, as `new` asks.
        colour_palette_get(unsafe { self.target.palette.as_ref() }, n)
    }

    fn palette_set(&mut self, n: i32, c: i32) -> bool {
        // SAFETY: the palette is valid or null, as `new` asks.
        colour_palette_set(unsafe { self.target.palette.as_mut() }, n, c) != 0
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
                palette.fg = c;
            } else {
                palette.bg = c;
            }
            if !self.target.wp.is_null() {
                (*self.target.wp).flags |= window_pane_flags::PANE_STYLECHANGED;
            }
            true
        }
    }

    fn parse_colour(&mut self, s: &[u8]) -> i32 {
        let Ok(s) = CString::new(s) else {
            return -1;
        };
        // SAFETY: a NUL terminated string that lives through the call.
        unsafe { colour_parse_x11(s.as_ptr().cast()) }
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
unsafe fn input_apply_timer(wp: *mut window_pane) {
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

/// Makes a parser for a screen without a pane (a popup, copy mode).
/// Answers go to `evb` and colours to `palette`, either may be null.
pub unsafe fn input_init(evb: *mut evbuffer, palette: *mut colour_palette) -> *mut input_ctx {
    Box::into_raw(Box::new(input_ctx {
        parser: InputParser::new(),
        event: evb,
        palette,
    }))
}

/// Destroys a parser made by [`input_init`].
pub unsafe fn input_free(ictx: *mut input_ctx) {
    unsafe {
        drop(Box::from_raw(ictx));
    }
}

/// Gives a pane a new parser, when its program starts.
pub unsafe fn input_init_pane(wp: *mut window_pane) {
    unsafe {
        (*wp).term.parser = InputParser::new();
        (*wp).input_timer = None;
    }
}

/// Ends a pane's parsing, when its program is replaced or the pane
/// goes: synchronized output ends and the timer stops.
pub unsafe fn input_free_pane(wp: *mut window_pane) {
    unsafe {
        screen_write_stop_sync(wp);
        (*wp).input_timer = None;
    }
}

/// Resets a pane's parser, and with `clear` its screen too.
pub unsafe fn input_reset_pane(wp: *mut window_pane, clear: bool) {
    unsafe {
        (*wp).term.parser.reset();
        input_apply_timer(wp);

        if clear {
            let mut ctx: screen_write_ctx = zeroed();
            if (*wp).modes.is_empty() {
                screen_write_start_pane(&raw mut ctx, wp, &raw mut (*wp).term.base);
            } else {
                screen_write_start(&raw mut ctx, &raw mut (*wp).term.base);
            }
            screen_write_reset(&raw mut ctx);
            screen_write_stop(&raw mut ctx);
        }
    }
}

/// The bytes a pane received since its parser was last in the ground
/// state: the start of a sequence that has not ended.
pub unsafe fn input_pending(wp: *const window_pane) -> Vec<u8> {
    unsafe { (*wp).term.parser.pending().to_vec() }
}

/// What the handlers read from the options, for a pane or (null) for a
/// screen without one.
unsafe fn input_config(wp: *mut window_pane) -> InputConfig {
    unsafe {
        let mut cfg = InputConfig {
            extended_keys: options_get_number_(GLOBAL_OPTIONS, "extended-keys") as i32,
            set_clipboard: options_get_number_(GLOBAL_OPTIONS, "set-clipboard") as i32,
            ..InputConfig::default()
        };
        let oo = if wp.is_null() {
            GLOBAL_W_OPTIONS
        } else {
            (*wp).options
        };
        cfg.cursor_style = options_get_number_(oo, "cursor-style") as i32;
        if !wp.is_null() {
            let w = window_pane_window(wp);
            cfg.has_pane = true;
            cfg.allow_passthrough = options_get_number_((*wp).options, "allow-passthrough") as i32;
            cfg.allow_set_title = options_get_number_((*wp).options, "allow-set-title") != 0;
            cfg.allow_rename = options_get_number_((*wp).options, "allow-rename") != 0;
            cfg.pixels = Some(((*w).xpixel, (*w).ypixel));
        }
        cfg
    }
}

/// Parses `bytes` with `parser` onto the screen `sctx` was started for,
/// carrying out the parser's effects as they come.
///
/// # Safety
///
/// `parser` must be valid and not otherwise used during the call, `sctx`
/// started, and the target's pointers valid or null.
unsafe fn input_run(
    parser: *mut InputParser,
    sctx: *mut screen_write_ctx,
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
            off += with_writer(sctx, |w| {
                (*parser).parse(&cfg, &bytes[off..], w, &mut host)
            });
            for effect in (*parser).take_effects() {
                input_effect(parser, sctx, target, effect);
            }
        }
    }
}

/// Carries out one effect of the parser.
unsafe fn input_effect(
    parser: *mut InputParser,
    sctx: *mut screen_write_ctx,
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
                        window_flag::BELL,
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
                if wp.is_null() {
                    return;
                }
                let clip = CString::new(clip).unwrap_or_default();
                let mut ctx: screen_write_ctx = zeroed();
                screen_write_start_pane(&raw mut ctx, wp, null_mut());
                screen_write_setselection(
                    &raw mut ctx,
                    clip.as_ptr().cast(),
                    data.as_ptr().cast_mut(),
                    data.len() as u32,
                );
                screen_write_stop(&raw mut ctx);
                events_fire_pane("pane-set-clipboard", wp);

                paste_add(None, data);
            }
            InputEffect::ClipboardQuery { end } => {
                if target.event.is_null() {
                    return;
                }
                let pb = paste_get_top();
                let data = pb.as_ref().map_or(&[][..], |pb| pb.data());
                input_reply_clipboard(target.event, data.as_ptr(), data.len(), end.bytes());
            }
            InputEffect::DefaultColourQuery { fg, end } => {
                if wp.is_null() || target.event.is_null() {
                    return;
                }
                let c = if fg {
                    input_default_fg(wp)
                } else {
                    input_default_bg(wp)
                };
                if let Some(reply) = osc_colour_reply(if fg { 10 } else { 11 }, c, end) {
                    log_debug!("input_reply: {}", String::from_utf8_lossy(&reply));
                    (*target.event).add(&reply);
                }
            }
            InputEffect::Hyperlink { uri, id } => {
                let hl: *mut hyperlinks = (*(*sctx).s).hyperlinks.unwrap_or(null_mut());
                let uri = CString::new(uri).unwrap_or_default();
                let id = id.map(|id| CString::new(id).unwrap_or_default());
                let link = hyperlinks_put(
                    hl,
                    uri.as_ptr().cast(),
                    id.as_ref().map_or(null(), |id| id.as_ptr().cast()),
                );
                match &id {
                    None => log_debug!("hyperlink (anonymous) {} = {}", uri.to_string_lossy(), link),
                    Some(id) => log_debug!(
                        "hyperlink (id={}) {} = {}",
                        id.to_string_lossy(),
                        uri.to_string_lossy(),
                        link
                    ),
                }
                (*parser).set_link(link);
            }
            InputEffect::Sixel { data, bg } => {
                #[cfg(feature = "sixel")]
                if !wp.is_null() {
                    use crate::image_sixel::sixel_parse;
                    use crate::screen_write::screen_write_sixelimage;

                    let w = window_pane_window(wp);
                    let si = sixel_parse(data.as_ptr(), data.len(), (*w).xpixel, (*w).ypixel);
                    if !si.is_null() {
                        screen_write_sixelimage(sctx, si, bg);
                    }
                }
                #[cfg(not(feature = "sixel"))]
                let _ = (data, bg);
            }
            InputEffect::SyncStart => screen_write_start_sync(wp),
        }
    }
}

/// The rename sequence: names the pane's window and turns its automatic
/// name off, or with an empty name gives it back to automatic-rename.
unsafe fn input_rename(wp: *mut window_pane, name: &[u8]) {
    unsafe {
        let w = window_pane_window(wp);

        if name.is_empty() {
            if let Some(o) = NonNull::new(options_get_only((*w).options, "automatic-rename")) {
                _ = options_remove_or_default(o.as_ptr(), None);
            }
            if options_get_number_((*w).options, "automatic-rename") == 0 {
                window_set_name(w, c!(""));
            }
        } else {
            options_set_number((*w).options, "automatic-rename", 0);
            let name = CString::new(name).unwrap_or_default();
            window_set_name(w, name.as_ptr().cast());
        }
        server_redraw_window_borders(w);
        server_status_window(w);
    }
}

/// Parse input from pane.
pub unsafe fn input_parse_pane(wp: *mut window_pane) {
    unsafe {
        let mut new_size: usize = 0;
        let new_data = window_pane_get_new_data(wp, &raw mut (*wp).offset, &raw mut new_size);
        if new_size != 0 {
            (*wp).last_output_time = libc::time(null_mut());
        }
        input_parse_buffer(wp, new_data.cast(), new_size);
        window_pane_update_used_data(wp, &raw mut (*wp).offset, new_size);
    }
}

/// Parse given input.
pub unsafe fn input_parse_buffer(wp: *mut window_pane, buf: *mut u8, len: usize) {
    unsafe {
        if len == 0 {
            return;
        }
        let mut ctx: screen_write_ctx = zeroed();
        let sctx: *mut screen_write_ctx = &raw mut ctx;

        (*wp).output_generation = (*wp).output_generation.wrapping_add(1);
        window_update_activity(NonNull::new(window_pane_window(wp)).unwrap());
        let in_mode = !(*wp).modes.is_empty();

        // The pane is reached through views (pane_terminal.rs), each used
        // only until the next call into code that may reach the pane.
        let first_activity = {
            let view = PaneView::of(&mut *wp);
            let first = !view.flags.intersects(window_pane_flags::PANE_ACTIVITY);
            *view.flags |= window_pane_flags::PANE_ACTIVITY;
            first
        };
        if first_activity {
            events_fire_pane("pane-activity", wp);
        }
        let (s, geo) = {
            let view = PaneView::of(&mut *wp);
            *view.flags |= window_pane_flags::PANE_CHANGED;
            // Flag new input while in a mode.
            if in_mode {
                *view.flags |= window_pane_flags::PANE_UNSEENCHANGES;
            }
            (&raw mut view.term.base, view.geo)
        };

        // No pane if there is a mode set as don't want to update the tty.
        if in_mode {
            screen_write_start(sctx, s);
        } else {
            screen_write_start_pane(sctx, wp, s);
            (*sctx).geo = Some(geo);
        }

        let target = Target {
            wp,
            event: &raw mut (*wp).event_output,
            palette: &raw mut (*wp).term.palette,
        };
        input_run(
            &raw mut (*wp).term.parser,
            sctx,
            target,
            std::slice::from_raw_parts(buf, len),
        );
        screen_write_stop(sctx);
        input_apply_timer(wp);
    }
}

/// Parse given input for screen.
pub unsafe fn input_parse_screen(
    ictx: *mut input_ctx,
    s: *mut screen,
    cb: screen_write_init_ctx_cb,
    arg: *mut c_void,
    buf: *mut u8,
    len: usize,
) {
    if len == 0 {
        return;
    }
    unsafe {
        let mut ctx: screen_write_ctx = zeroed();
        let sctx: *mut screen_write_ctx = &raw mut ctx;

        screen_write_start_callback(sctx, s, cb, arg);
        let target = Target {
            wp: null_mut(),
            event: (*ictx).event,
            palette: (*ictx).palette,
        };
        input_run(
            &raw mut (*ictx).parser,
            sctx,
            target,
            std::slice::from_raw_parts(buf, len),
        );
        screen_write_stop(sctx);
        // A screen without a pane has no timer: a string that never
        // ends is only left by the next ESC, CAN or SUB.
        (*ictx).parser.take_timer();
    }
}

/// Fires pane-title-changed with the new title.
///
/// # Safety
/// `wp` must be a valid pane in a valid window.
pub unsafe fn input_fire_pane_title_changed(wp: *mut window_pane, title: &str) {
    unsafe {
        let mut payload = crate::events::payload_for_pane(wp);
        payload.set_string("new_title", title);
        crate::events::events_fire("pane-title-changed", payload, null_mut());
    }
}

/// Get a client with a foreground for the pane.
/// There isn't much to choose between them so just use the first.
unsafe fn input_get_fg_client(wp: *mut window_pane) -> i32 {
    unsafe {
        let w = window_pane_window(wp);
        for loop_ in clients_iter() {
            if (*loop_).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
                continue;
            }
            if client_get_session(loop_).is_null() || !session_has(client_get_session(loop_), &*w) {
                continue;
            }
            if (*loop_).tty.fg == -1 {
                continue;
            }
            return (*loop_).tty.fg;
        }

        -1
    }
}

/// Get a client with a background for the pane.
unsafe fn input_get_bg_client(wp: *mut window_pane) -> i32 {
    unsafe {
        let w = window_pane_window(wp);

        for loop_ in clients_iter() {
            if (*loop_).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
                continue;
            }
            if client_get_session(loop_).is_null() || !session_has(client_get_session(loop_), &*w) {
                continue;
            }
            if (*loop_).tty.bg == -1 {
                continue;
            }
            return (*loop_).tty.bg;
        }
        -1
    }
}

/// If any control mode client exists that has provided a bg color, return it.
/// Otherwise, return -1.
unsafe fn input_get_bg_control_client(wp: *mut window_pane) -> i32 {
    unsafe {
        if (*wp).control_bg == -1 {
            return -1;
        }

        if clients_iter().any(|c| (*c).flags.intersects(client_flag::CONTROL)) {
            return (*wp).control_bg;
        }
    }

    -1
}

/// If any control mode client exists that has provided a fg color, return it.
/// Otherwise, return -1.
unsafe fn input_get_fg_control_client(wp: *mut window_pane) -> i32 {
    unsafe {
        if (*wp).control_fg == -1 {
            return -1;
        }

        if clients_iter().any(|c| (*c).flags.intersects(client_flag::CONTROL)) {
            return (*wp).control_fg;
        }
    }
    -1
}

/// The foreground colour a pane's program is told when it asks (OSC
/// 10): what a control client gave, the pane's style, or the terminal's
/// own colour of an attached client. -1 when none is known.
unsafe fn input_default_fg(wp: *mut window_pane) -> i32 {
    unsafe {
        let mut c = input_get_fg_control_client(wp);
        if c == -1 {
            let mut defaults: GridCell = zeroed();
            tty_default_colours(&raw mut defaults, wp);
            if COLOUR_DEFAULT(defaults.fg) {
                c = input_get_fg_client(wp);
            } else {
                c = defaults.fg;
            }
        }
        c
    }
}

/// The background colour a pane's program is told when it asks (OSC
/// 11), found as the foreground is.
unsafe fn input_default_bg(wp: *mut window_pane) -> i32 {
    unsafe {
        let mut c = input_get_bg_control_client(wp);
        if c == -1 {
            let mut defaults: GridCell = zeroed();
            tty_default_colours(&raw mut defaults, wp);
            if COLOUR_DEFAULT(defaults.bg) {
                c = input_get_bg_client(wp);
            } else {
                c = defaults.bg;
            }
        }
        c
    }
}

/// Writes the answer to a clipboard query (OSC 52) to `evb`: the data in
/// base64, ended with `end`.
pub unsafe fn input_reply_clipboard(evb: *mut evbuffer, buf: *const u8, len: usize, end: &[u8]) {
    unsafe {
        let mut out: *mut u8 = null_mut();
        let mut outlen: i32 = 0;

        if !buf.is_null() && len != 0 {
            if len >= (i32::MAX as usize * 3 / 4) - 1 {
                return;
            }
            outlen = 4 * ((len as i32 + 2) / 3) + 1;
            out = xmalloc(outlen as usize).as_ptr().cast();

            outlen = b64_ntop(buf.cast(), len, out, outlen as usize);
            if outlen == -1 {
                free_(out);
                return;
            }
        }

        (*evb).add(b"\x1b]52;;");
        if outlen != 0 {
            let data = std::slice::from_raw_parts(out, outlen as usize);
            (*evb).add(data);
        }
        (*evb).add(end);
        free_(out);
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
    static mut ICTX: *mut input_ctx = std::ptr::null_mut();
    static mut SCREEN: *mut screen = std::ptr::null_mut();

    INIT.call_once(|| unsafe {
        // Input parser needs global options for some escape sequence handling.
        use crate::options_::*;
        use crate::options_table::OPTIONS_TABLE;
        use crate::tmux::{GLOBAL_OPTIONS, GLOBAL_S_OPTIONS, GLOBAL_W_OPTIONS};

        GLOBAL_OPTIONS = options_create(null_mut());
        GLOBAL_S_OPTIONS = options_create(null_mut());
        GLOBAL_W_OPTIONS = options_create(null_mut());
        for oe in &OPTIONS_TABLE {
            if oe.scope & OPTIONS_TABLE_SERVER != 0 {
                options_default(GLOBAL_OPTIONS, oe);
            }
            if oe.scope & OPTIONS_TABLE_SESSION != 0 {
                options_default(GLOBAL_S_OPTIONS, oe);
            }
            if oe.scope & OPTIONS_TABLE_WINDOW != 0 {
                options_default(GLOBAL_W_OPTIONS, oe);
            }
        }

        let palette = Box::leak(Box::new(crate::colour::colour_palette_init()));
        ICTX = input_init(null_mut(), &raw mut *palette);

        SCREEN = xcalloc1::<screen>() as *mut screen;
        crate::screen_::screen_init(SCREEN, 80, 24, 1000);
    });

    if data.is_empty() {
        return;
    }

    unsafe {
        // Reset the input parser to ground state between iterations.
        (*ICTX).parser.reset();

        input_parse_screen(
            ICTX,
            SCREEN,
            None,
            null_mut(),
            data.as_ptr() as *mut u8,
            data.len(),
        );
    }
}

#[cfg(test)]
mod tests {
    //! The adapter with a screen that has no pane: answers reach the
    //! buffer, colours the palette, links the screen's hyperlinks. The
    //! parser itself is tested in `input_parser`.

    use super::*;
    use crate::screen_::{screen_free, screen_init, screen_placeholder};

    /// The option globals and the writer's free list are not thread
    /// safe, so these tests run one at a time.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    unsafe fn init_globals() {
        use std::sync::Once;
        static INIT: Once = Once::new();
        INIT.call_once(|| unsafe {
            use crate::options_::*;
            use crate::tmux::{GLOBAL_OPTIONS, GLOBAL_S_OPTIONS, GLOBAL_W_OPTIONS};

            crate::screen_write::test_utf8_locale();
            GLOBAL_OPTIONS = options_create(null_mut());
            GLOBAL_S_OPTIONS = options_create(null_mut());
            GLOBAL_W_OPTIONS = options_create(null_mut());
            for oe in &OPTIONS_TABLE {
                if oe.scope & OPTIONS_TABLE_SERVER != 0 {
                    options_default(GLOBAL_OPTIONS, oe);
                }
                if oe.scope & OPTIONS_TABLE_SESSION != 0 {
                    options_default(GLOBAL_S_OPTIONS, oe);
                }
                if oe.scope & OPTIONS_TABLE_WINDOW != 0 {
                    options_default(GLOBAL_W_OPTIONS, oe);
                }
            }
        });
    }

    /// A parser for a screen without a pane, with a buffer for answers
    /// and a palette, as a popup has.
    struct Popup {
        ictx: *mut input_ctx,
        screen: *mut screen,
        palette: *mut colour_palette,
        answers: *mut evbuffer,
        _guard: std::sync::MutexGuard<'static, ()>,
    }

    impl Popup {
        fn new(cols: u32, rows: u32) -> Self {
            let guard = LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            unsafe {
                init_globals();
                let palette = Box::into_raw(Box::new(colour_palette_init()));
                let answers = Box::into_raw(Box::new(Evbuffer::new()));
                let screen = Box::into_raw(Box::new(screen_placeholder()));
                screen_init(screen, cols, rows, 0);
                Popup {
                    ictx: input_init(answers, palette),
                    screen,
                    palette,
                    answers,
                    _guard: guard,
                }
            }
        }

        fn feed(&mut self, bytes: &[u8]) {
            unsafe {
                input_parse_screen(
                    self.ictx,
                    self.screen,
                    None,
                    null_mut(),
                    bytes.as_ptr().cast_mut(),
                    bytes.len(),
                );
            }
        }

        fn answers(&self) -> Vec<u8> {
            unsafe { (*self.answers).as_slice().to_vec() }
        }
    }

    impl Drop for Popup {
        fn drop(&mut self) {
            unsafe {
                input_free(self.ictx);
                screen_free(self.screen);
                drop(Box::from_raw(self.screen));
                drop(Box::from_raw(self.palette));
                drop(Box::from_raw(self.answers));
            }
        }
    }

    #[test]
    fn answers_reach_the_buffer_in_order() {
        let mut p = Popup::new(20, 5);
        p.feed(b"ab\x1b[6ncd\x1b[5n\x1b[18t");
        assert_eq!(p.answers(), b"\x1b[1;3R\x1b[0n\x1b[8;5;20t");
        unsafe {
            assert_eq!((*p.screen).cx, 4);
        }
    }

    #[test]
    fn colours_reach_the_palette() {
        let mut p = Popup::new(20, 5);
        p.feed(b"\x1b]10;rgb:ff/00/00\x07\x1b]11;rgb:00/00/ff\x07\x1b]4;1;#102030\x07");
        p.feed(b"\x1b]4;1;?\x07");
        unsafe {
            assert_eq!((*p.palette).fg, colour_join_rgb(0xff, 0, 0));
            assert_eq!((*p.palette).bg, colour_join_rgb(0, 0, 0xff));
        }
        assert_eq!(p.answers(), b"\x1b]4;rgb:1010/2020/3030\x07");
        // A full reset forgets them.
        p.feed(b"\x1bc\x1b]4;1;?\x07");
        assert_eq!(p.answers(), b"\x1b]4;rgb:1010/2020/3030\x07");
    }

    #[test]
    fn a_hyperlink_is_stored_in_the_screen() {
        let mut p = Popup::new(20, 5);
        p.feed(b"\x1b]8;id=a;http://example.org\x1b\\AB\x1b]8;;\x1b\\C");
        unsafe {
            let link = (*p.screen).grid.get_cell(0, 0).link;
            assert_ne!(link, 0);
            assert_eq!((*p.screen).grid.get_cell(1, 0).link, link);
            assert_eq!((*p.screen).grid.get_cell(2, 0).link, 0);

            let mut uri: *const u8 = null();
            assert!(hyperlinks_get(
                (*p.screen).hyperlinks.unwrap(),
                link,
                &raw mut uri,
                null_mut(),
                null_mut(),
            ));
            assert_eq!(cstr_to_str(uri), "http://example.org");
        }
    }

    #[test]
    fn a_string_that_does_not_end_is_left_by_the_next_sequence() {
        let mut p = Popup::new(20, 5);
        p.feed(b"\x1b]2;never ends");
        p.feed(b"\x1b[3;3Hx");
        unsafe {
            assert_eq!(((*p.screen).cx, (*p.screen).cy), (3, 2));
        }
    }
}
