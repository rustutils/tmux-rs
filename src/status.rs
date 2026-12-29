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
use std::ffi::{CStr, CString};
use std::ptr::null_mut;
use std::time::Duration;

use tmux_event::timer_add;
use tmux_grid::{Grid, GridCell};
use tmux_log::fatalx;
use tmux_style::StyleRange;
use tmux_types::Colour;

use crate::cmd::find::CmdFindState;
use crate::cmd::run::{PromptWait, cmd_prompt_answer};
use crate::format::draw::format_draw;
use crate::format::{
    FORMAT_NONE, FormatFlags, format_add, format_create, format_create_defaults, format_defaults,
    format_expand_time,
};
use crate::keys::codes::{KEYC_IS_MOUSE, KeyCode};
use crate::keys::mouse::{MOUSE_BUTTON_1, MOUSE_BUTTONS, MOUSE_DRAG, MOUSE_RELEASE, MouseEvent};
use crate::message_log::server_add_message;
use crate::options::{
    ArrayKey, Value, options_get, options_get_number, options_get_string, options_string_to_style,
};
use crate::prompt::draw::{prompt_env, prompt_layout, prompt_paint, prompt_plan, prompt_setup};
use crate::prompt::history::{PromptType, prompt_history_add};
use crate::prompt::{CallbackResult, Fire, KeyResult, Prompt, PromptFlags};
use crate::screen::Screen;
use crate::screen::write::{ScreenPen, TargetSink, WriteTarget};
use crate::screen::writer::ScreenWriter;
use crate::server::client::{CLIENT_ALLREDRAWFLAGS, Client, ClientFlag, ClientId, client_session, server_client_clear_overlay};
use crate::server::state::{live_client_ids, with_client, with_client_mut, with_session, with_session_mut};
use crate::session::{SessionId, session_options};
use crate::style::style_apply;
use crate::tmux::GLOBAL_S_OPTIONS;
use crate::tty::TtyFlags;

pub mod line;


/// Fire the status timer for a client: redraw the status line and re-arm.
fn status_timer_fire(cid: ClientId) {
    with_client_mut(cid, |c| {
        // SAFETY: a client's session is valid or null.
        let s = client_session(c);

        // Cancel existing timer before potentially re-arming.
        c.status_timer = None;

        if s.is_none() {
            return;
        }

        if c.status.message().is_none() && c.prompt.is_none() {
            c.flags |= ClientFlag::REDRAWSTATUS;
        }

        // SAFETY: the session is valid, checked above.
        let interval = unsafe { options_get_number(session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "status-interval") };
        if interval != 0 {
            c.status_timer = timer_add(
                Duration::from_secs(interval as u64),
                Box::new(move || status_timer_fire(cid)),
            );
        }
        log_debug!("client {}, status interval {}", c.name, interval);
    });
}

/// Start status timer for client.
pub fn status_timer_start(id: ClientId) {
    let start = with_client_mut(id, |c| {
        // SAFETY: a client's session is valid or null.
        let s = client_session(c);

        // Cancel any existing timer.
        c.status_timer = None;

        // SAFETY: the session is checked first.
        s.is_some() && unsafe { options_get_number(session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "status") } != 0
    });
    if start == Some(true) {
        status_timer_fire(id);
    }
}

/// Start status timer for all clients.
pub fn status_timer_start_all() {
    for id in live_client_ids() {
        status_timer_start(id);
    }
}

/// Update status cache.
///
/// # Safety
/// The session's options must be valid.
pub unsafe fn status_update_cache(s: SessionId) {
    unsafe {
        let Some(options) = with_session(s, |s| s.options) else { return };
        let (statuslines, statusat) =
            status_cache(options_get_number(options, "status"), options_get_number(options, "status-position"));
        with_session_mut(s, |s| {
            s.statuslines = statuslines;
            s.statusat = statusat;
        });
    }
}

/// The lines of the status line and where it is, from the values of
/// the status and status-position options: -1 off, 0 at the top, 1 at
/// the bottom.
pub fn status_cache(status: i64, position: i64) -> (u32, i32) {
    let statuslines = status as u32;
    let statusat = if statuslines == 0 { -1 } else { i32::from(position != 0) };
    (statuslines, statusat)
}

/// Get screen line of status line. -1 means off.
pub unsafe fn status_at_line(c: &Client) -> i32 {
    unsafe {
        let s = client_session(c);
        let off = c.flags.intersects(ClientFlag::STATUSOFF | ClientFlag::CONTROL);
        if off {
            return -1;
        }
        // The session is there for a client with a status line.
        let statusat = s.and_then(|s| with_session(s, |s| s.statusat)).unwrap_or(-1);
        line::at_line(off, statusat, c.tty_size().sy, status_line_size(c))
    }
}

/// Get size of status line for client's session. 0 means off.
pub unsafe fn status_line_size(c: &Client) -> u32 {
    unsafe {
        let s = client_session(c);

        if c
            .flags
            .intersects(ClientFlag::STATUSOFF | ClientFlag::CONTROL)
        {
            return 0;
        }
        match s.and_then(|s| with_session(s, |s| s.statuslines)) {
            Some(lines) => lines,
            None => options_get_number(GLOBAL_S_OPTIONS, "status") as u32,
        }
    }
}

/// Get the prompt line number for client's session. 1 means at the bottom.
unsafe fn status_prompt_line_at(c: &Client) -> u32 {
    unsafe {
        let s = client_session(c);
        let lines = status_line_size(c);
        if lines == 0 {
            return 0;
        }
        let line = options_get_number(session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "message-line") as u32;
        line::prompt_line(lines, line)
    }
}

/// The terminal line the prompt is drawn on (3.8's
/// `status_prompt_screen_line`).
///
/// # Safety
/// `c` must be a valid client with a session.
pub unsafe fn status_prompt_screen_line(c: &Client) -> u32 {
    unsafe {
        let top = options_get_number(session_options(client_session(c)).unwrap_or(GLOBAL_S_OPTIONS), "status-position") == 0;
        line::prompt_screen_line(top, c.tty_size().sy, status_line_size(c), status_prompt_line_at(c))
    }
}

/// The range of the status line at `x` on line `y`, if any.
pub fn status_get_range(c: &Client, x: u32, y: u32) -> Option<StyleRange> {
    c.status.range_at(x, y)
}

/// A new screen `sx` by `sy`.
fn status_new_screen(sx: u32, sy: u32) -> Screen {
    Screen::new(sx, sy, 0)
}

/// Save old status line.
unsafe fn status_push_screen(c: &mut Client) {
    unsafe {
        let (sx, lines) = (c.tty_size().sx, status_line_size(c));
        c.status.push(|| status_new_screen(sx, lines));
    }
}

/// Restore old status line.
fn status_pop_screen(c: &mut Client) {
    drop(c.status.pop());
}

/// Free status line.
pub fn status_free(c: &mut Client) {
    c.status_timer = None;

    drop(c.status.take_overlay());
    // The line stays, with its base screen, until the client is
    // dropped.
}

/// Draws the status line of client `id`. The formats are expanded first,
/// which reads the client, and the status line is changed after.
///
/// # Safety
/// The client must have a session.
pub unsafe fn status_redraw(id: ClientId) -> i32 {
    unsafe {
        log_debug!("status_redraw enter");

        // The default cell, the size, and the text of each line: None
        // for a line without a format, or no lines without status-format.
        let planned = with_client(id, |c| {
            let s = client_session(c);

            // Shouldn't get here if not the active screen.
            if c.status.overlaid() {
                fatalx("not the active screen");
            }

            // No status line?
            let width = c.tty_size().sx;
            let lines = status_line_size(c);
            if c.tty_size().sy == 0 || lines == 0 {
                return None;
            }

            // Create format tree.
            let mut flags = FormatFlags::FORMAT_STATUS;
            if c.flags.intersects(ClientFlag::STATUSFORCE) {
                flags |= FormatFlags::FORMAT_FORCE;
            }
            let mut ft = format_create(Some(c), null_mut(), FORMAT_NONE, flags);
            format_defaults(&mut ft, Some(c), None, None, None);

            // Set up default colour.
            let mut gc = GridCell::ZERO;
            style_apply(&mut gc, session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "status-style", Some(&ft));
            let fg = Colour::from_raw(options_get_number(session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "status-fg") as i32);
            if !fg.is_default() {
                gc.fg = fg;
            }
            let bg = Colour::from_raw(options_get_number(session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "status-bg") as i32);
            if !bg.is_default() {
                gc.bg = bg;
            }

            let texts = options_get(&*session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "status-format").is_some().then(|| {
                (0..lines)
                    .map(|i| {
                        // Expanding the last line ran other code, look the
                        // option up again.
                        let value = options_get(&*session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "status-format")
                            .and_then(|o| o.array_get(&ArrayKey::Number(i)))
                            .and_then(Value::as_string)
                            .map(CStr::to_owned)?;
                        Some(format_expand_time(&ft, value.to_bytes()))
                    })
                    .collect::<Vec<_>>()
            });
            Some((gc, width, lines, texts))
        });
        let Some(Some((gc, width, lines, texts))) = planned else {
            return 1;
        };

        with_client_mut(id, |c| {
            let mut force = c.status.set_style(gc);
            let mut changed = false;

            // Resize the target screen. It is drawn on through a pointer,
            // as the line entries are in the status line too.
            let base: *mut Screen = c.status.base_mut();
            if (*base).size_x() != width || (*base).size_y() != lines {
                (*base).resize(width, lines, false);
                changed = true;
                force = true;
            }
            let mut pen = ScreenPen::new(WriteTarget::None);
            let blank = |w: &mut ScreenWriter<'_, TargetSink>, n: u32| {
                for _ in 0..n {
                    w.putc(&gc, b' ');
                }
            };

            // Write the status lines.
            match texts {
                None => blank(&mut pen.writer(&mut *base), width * lines),
                Some(texts) => {
                    for (i, text) in (0..lines).zip(texts) {
                        pen.writer(&mut *base).cursor_to(0, i);
                        let Some(text) = text else {
                            blank(&mut pen.writer(&mut *base), width);
                            continue;
                        };
                        let Some(line_ranges) = c.status.update_line(i as usize, text, force) else {
                            continue;
                        };
                        let ranges: *mut Vec<StyleRange> = line_ranges;
                        changed = true;

                        // The expansion may hold bytes that are not UTF-8,
                        // which the draw shows as 3.8 does.
                        let text = c.status.entries()[i as usize].expanded().unwrap_or_default().to_vec();

                        let mut w = pen.writer(&mut *base);
                        blank(&mut w, width);
                        w.cursor_to(0, i);
                        format_draw(&mut w, &gc, width, &text, Some(&mut *ranges), false);
                    }
                }
            }
            pen.writer(&mut *base).finish();

            // Return if the status line has changed.
            log_debug!("status_redraw exit: force={}, changed={}", force, changed);
            i32::from(force || changed)
        })
        .unwrap_or(1)
    }
}

/// Sets a status line message, as 3.8's `status_message_set`: client,
/// delay, ignore styles, ignore keys, no freeze, then the format.
macro_rules! status_message_set {
   ($c:expr, $delay:expr, $ignore_styles:expr, $ignore_keys:expr, $no_freeze:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::status::status_message_set_fmt($c, $delay, $ignore_styles, $ignore_keys, $no_freeze, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use status_message_set;

/// As `status_message_set!` for the client with an id, or none: the
/// client is borrowed while the message is set, and a client that is
/// gone gets none.
macro_rules! status_message_set_for {
   ($id:expr, $delay:expr, $ignore_styles:expr, $ignore_keys:expr, $no_freeze:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        match $id {
            Some(id) => {
                crate::server::state::with_client_mut(id, |c| {
                    crate::status::status_message_set_fmt(Some(c), $delay, $ignore_styles, $ignore_keys, $no_freeze, format_args!($fmt $(, $args)*));
                });
            }
            None => crate::status::status_message_set_fmt(None, $delay, $ignore_styles, $ignore_keys, $no_freeze, format_args!($fmt $(, $args)*)),
        }
    };
}
pub(crate) use status_message_set_for;

/// Sets a status line message on client `c`, or only logs it without
/// a client. A delay of -1 is display-time, 0 waits for a key. Unless
/// `no_freeze`, pane output is not drawn while the message shows.
///
/// # Safety
/// The client must have a session when the delay is -1.
pub unsafe fn status_message_set_fmt(
    c: Option<&mut Client>,
    mut delay: i32,
    ignore_styles: i32,
    ignore_keys: bool,
    no_freeze: bool,
    args: std::fmt::Arguments,
) {
    unsafe {
        let s = args.to_string();
        log_debug!("status_message_set: {}", s);

        let Some(c) = c else {
            server_add_message!("message: {}", s);
            return;
        };

        status_message_clear(c);
        status_push_screen(c);
        server_add_message!("{} message: {}", c.name, s);

        // With delay -1, the display-time option is used; zero means wait for
        // key press; more than zero is the actual delay time in milliseconds.
        if delay == -1 {
            delay = options_get_number(session_options(client_session(c)).unwrap_or(GLOBAL_S_OPTIONS), "display-time") as i32;
        }
        if delay > 0 {
            c.message_timer = None;
            let cid = c.id;
            c.message_timer = timer_add(
                Duration::from_millis(delay as u64),
                Box::new(move || {
                    with_client_mut(cid, status_message_clear);
                }),
            );
        }

        let message = line::StatusMessage {
            text: s,
            ignore_styles: ignore_styles != 0,
        };
        c.status.set_message(message, delay != 0, ignore_keys);

        if !no_freeze {
            c.set_tty_flags(TtyFlags::TTY_FREEZE);
        }
        c.set_tty_flags(TtyFlags::TTY_NOCURSOR);
        c.flags |= ClientFlag::REDRAWSTATUS;
    }
}

/// Clear status line message.
pub fn status_message_clear(c: &mut Client) {
    if c.status.take_message().is_none() {
        return;
    }

    if c.prompt.is_none() {
        c.clear_tty_flags(TtyFlags::TTY_NOCURSOR | TtyFlags::TTY_FREEZE);
    }
    c.flags |= CLIENT_ALLREDRAWFLAGS; /* was frozen and may have changed */

    status_pop_screen(c);
}

/// Draws the message of client `id` on its status line if present, else
/// on the last line. The message is expanded first, which reads the
/// client, and the status line is changed after.
///
/// # Safety
/// The client must have a session.
pub unsafe fn status_message_redraw(id: ClientId) -> i32 {
    unsafe {
        let planned = with_client(id, |c| {
            let s = client_session(c);
            let size = c.tty_size();
            if size.sx == 0 || size.sy == 0 || !c.status.overlaid() {
                return None;
            }
            let lines = line::overlay_lines(status_line_size(c));
            let messageline = line::prompt_line(lines, status_prompt_line_at(c));
            let (ax, aw) = status_message_area(c);

            let mut gc = GridCell::ZERO;
            let mut ft = format_create_defaults(null_mut(), Some(c), None, None, null_mut());
            style_apply(&mut gc, session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "message-style", Some(&ft));

            // With styles ignored, # is doubled so format_draw shows the
            // message as it is.
            let msg = c.status.message().map(line::StatusMessage::format_text).unwrap_or_default();
            format_add!(&mut ft, "message", "{msg}");
            format_add!(&mut ft, "command_prompt", "0");
            // The expansion may hold bytes that are not UTF-8, which the
            // draw shows as 3.8 does.
            let expanded = format_expand_time(&ft, options_get_string(session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "message-format").to_bytes());
            Some((size.sx, lines, messageline, ax, aw, gc, expanded))
        });
        let Some(Some((sx, lines, messageline, ax, aw, gc, expanded))) = planned else {
            return 0;
        };

        with_client_mut(id, |c| {
            let (base, Some(active)) = c.status.base_and_active() else {
                return 0;
            };
            // Snapshot the old Grid before reinit overwrites it.
            let old_grid = std::mem::replace(&mut active.grid, Box::new(Grid::new(0, 0, 0)));
            // The assignment drops the screen that was there.
            *active = Screen::new(sx, lines, 0);

            let mut pen = ScreenPen::new(WriteTarget::None);
            let mut w = pen.writer(&mut *active);
            w.fast_copy(&*base, 0, 0, sx, lines);
            w.cursor_to(ax, messageline);
            format_draw(&mut w, &gc, aw, expanded.as_slice(), None, false);
            w.finish();

            i32::from(!active.grid.visible_eq(&old_grid))
        })
        .unwrap_or(0)
    }
}

/// Opens a prompt on the status line of client `id`. The input is
/// expanded before the client is changed.
///
/// # Safety
/// `fs` must be null or a valid find state.
pub unsafe fn status_prompt_set(
    id: ClientId,
    fs: *mut CmdFindState,
    msg: &[u8],
    input: &[u8],
    wait: Box<PromptWait>,
    flags: PromptFlags,
    prompt_type: PromptType,
) {
    unsafe {
        server_client_clear_overlay(id);

        let Some(s) = with_client(id, client_session) else {
            return;
        };
        let setup = prompt_setup(s, fs, msg, input, prompt_type, flags);
        let state = if fs.is_null() { CmdFindState::default() } else { *fs };

        let start = with_client_mut(id, |c| {
            status_message_clear(c);
            status_prompt_clear(c);
            status_push_screen(c);

            let prompt = Box::new(Prompt::new(setup));
            let start = prompt.incremental_start();
            c.prompt = Some(prompt);
            c.prompt_state = state;
            c.prompt_wait = Some(wait);

            if !flags.intersects(PromptFlags::PROMPT_INCREMENTAL | PromptFlags::PROMPT_NOFREEZE) {
                c.set_tty_flags(TtyFlags::TTY_FREEZE);
            }
            c.flags |= ClientFlag::REDRAWSTATUS;
            start
        });
        if let Some(Some(fire)) = start {
            status_prompt_fire(id, fire, KeyResult::Handled);
        }
    }
}

/// Remove status line prompt.
pub fn status_prompt_clear(c: &mut Client) {
    if c.prompt.take().is_none() {
        return;
    }
    // During an answer the wait is with the caller, which drops it.
    c.prompt_wait = None;

    c.clear_tty_flags(TtyFlags::TTY_NOCURSOR | TtyFlags::TTY_FREEZE);
    c.flags |= CLIENT_ALLREDRAWFLAGS; /* was frozen and may have changed */

    status_pop_screen(c);
}

/// Gives the prompt of client `id` a new message and input. The input is
/// expanded with the prompt's target before the client is changed, the
/// message when it is drawn (3.8's `prompt_update`).
///
/// # Safety
/// The client's session must be valid.
pub unsafe fn status_prompt_update(id: ClientId, msg: &[u8], input: &[u8]) {
    unsafe {
        let Some(Some((s, mut state))) =
            with_client(id, |c| c.prompt.is_some().then(|| (client_session(c), c.prompt_state)))
        else {
            return;
        };
        let setup = prompt_setup(s, &raw mut state, msg, input, PromptType::Command, PromptFlags::empty());
        with_client_mut(id, |c| {
            if let Some(prompt) = c.prompt.as_mut() {
                prompt.update(setup.message, &setup.input);
            }
            c.flags |= ClientFlag::REDRAWSTATUS;
        });
    }
}

/// Gives the waiting command the answer `fire` and returns the key's
/// result. The command may update, replace or clear the prompt, so the
/// client is not borrowed while it runs.
///
/// # Safety
/// The command's entities must be valid.
unsafe fn status_prompt_fire(id: ClientId, fire: Fire, result: KeyResult) -> KeyResult {
    unsafe {
        // The wait is taken out for the answer, so a command that clears
        // the prompt does not drop it while it runs. It goes back if the
        // prompt is still there and nothing else waits on it.
        let wait = with_client_mut(id, |c| c.prompt_wait.take()).flatten();
        let said = match wait {
            Some(mut wait) => {
                // As 3.8's callbacks get it: a C string, empty if it
                // holds a NUL.
                let text = fire.text.clone().map(|t| CString::new(t).map(CString::into_bytes).unwrap_or_default());
                let said = cmd_prompt_answer(Some(id), &raw mut *wait, text, fire.kind);
                with_client_mut(id, |c| {
                    if c.prompt.is_some() && c.prompt_wait.is_none() {
                        c.prompt_wait = Some(wait);
                    }
                });
                said
            }
            None => CallbackResult::Close,
        };
        with_client_mut(id, |c| match c.prompt.as_mut() {
            Some(prompt) => {
                let result = prompt.fired(&fire, said, result);
                if said == CallbackResult::Continue {
                    c.flags |= ClientFlag::REDRAWSTATUS;
                }
                result
            }
            None => result,
        })
        .unwrap_or(result)
    }
}

/// Handle a key in the prompt of client `id`. A mouse key is a left
/// click on the prompt's line or not handled (3.8's `status_prompt_key`).
///
/// # Safety
/// The client must have a session.
pub unsafe fn status_prompt_key(id: ClientId, key: KeyCode, m: Option<&MouseEvent>) -> KeyResult {
    unsafe {
        let out = if KEYC_IS_MOUSE(key) {
            // The prompt is laid out first, which expands its message.
            let laid_out = with_client(id, |c| {
                let pr = c.prompt.as_deref()?;
                let m = m.filter(|m| {
                    MOUSE_BUTTONS(m.report.b) == MOUSE_BUTTON_1
                        && !MOUSE_DRAG(m.report.b)
                        && !MOUSE_RELEASE(m.report.b)
                        && m.report.y == status_prompt_screen_line(c)
                })?;
                let (ax, aw) = status_message_area(c);
                let mut state = c.prompt_state;
                Some((m.report.x, prompt_layout(pr, &raw mut state, ax, aw)))
            });
            let Some(Some((x, pl))) = laid_out else {
                return KeyResult::NotHandled;
            };
            with_client_mut(id, |c| c.prompt.as_mut().map(|p| p.mouse(x, &pl)))
        } else {
            let mut env = prompt_env(key);
            with_client_mut(id, |c| c.prompt.as_mut().map(|p| p.key(key, &mut env)))
        };
        let Some(Some(out)) = out else {
            return KeyResult::NotHandled;
        };

        if let Some((ty, line)) = &out.history {
            prompt_history_add(*ty, line);
        }
        let mut result = out.result;
        for fire in out.fires {
            result = status_prompt_fire(id, fire, result);
        }
        with_client_mut(id, |c| {
            if out.redraw && c.prompt.is_some() {
                c.flags |= ClientFlag::REDRAWSTATUS;
            }
            if c.prompt.as_ref().is_some_and(|p| p.closed()) {
                status_prompt_clear(c);
            }
        });
        result
    }
}

/// Redraws the prompt on the status line of client `id` and returns 1
/// if it changed. The prompt is expanded and laid out while the client
/// is only read, then drawn.
///
/// # Safety
/// The client's session and its options must be valid.
pub unsafe fn status_prompt_redraw(id: ClientId) -> i32 {
    // SAFETY: the client's prompt is not changed while it is read, and
    // its find state is valid or unset.
    let planned = with_client(id, |c| unsafe {
        let pr = c.prompt.as_deref()?;
        let size = c.tty_size();
        if size.sx == 0 || size.sy == 0 || !c.status.overlaid() {
            return None;
        }
        let lines = line::overlay_lines(status_line_size(c));
        let promptline = line::prompt_line(lines, status_prompt_line_at(c));
        let (ax, aw) = status_message_area(c);
        let plan = prompt_plan(pr, (&raw const c.prompt_state).cast_mut(), ax, aw);
        Some((size.sx, lines, promptline, plan))
    });
    let Some(Some((sx, lines, promptline, plan))) = planned else {
        return 0;
    };

    with_client_mut(id, |c| {
        let (base, Some(active)) = c.status.base_and_active() else {
            return 0;
        };
        // Snapshot the old Grid before reinit overwrites it.
        let old_grid = std::mem::replace(&mut active.grid, Box::new(Grid::new(0, 0, 0)));
        // The assignment drops the screen that was there.
        *active = Screen::new(sx, lines, 0);

        let mut pen = ScreenPen::new(WriteTarget::None);
        let mut w = pen.writer(&mut *active);
        w.fast_copy(&*base, 0, 0, sx, lines);
        let cx = prompt_paint(plan, &mut w, promptline);
        w.finish();
        let changed = !active.grid.visible_eq(&old_grid);
        c.status.prompt_cx = cx;
        i32::from(changed)
    })
    .unwrap_or(0)
}

/// The columns of the message and prompt area, from the width and
/// align directives of message-style (3.8's `status_message_area`).
///
/// # Safety
/// `c` must be a valid client with a session.
unsafe fn status_message_area(c: &Client) -> (u32, u32) {
    unsafe {
        let s = client_session(c);
        let sy = options_string_to_style(session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "message-style", None);
        line::message_area(c.tty_size().sx, sy.as_ref())
    }
}
