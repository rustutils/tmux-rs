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
use std::ptr::{NonNull, null_mut};
use std::time::Duration;

use tmux_event::timer_add;
use tmux_grid::{Grid, GridCell};
use tmux_log::fatalx;
use tmux_style::StyleRange;
use tmux_types::Colour;

use crate::cmd::run::{PromptWait, cmd_prompt_answer};
use crate::format::{
    FORMAT_NONE, FormatFlags, format_add, format_create, format_create_defaults, format_defaults,
    format_expand_time, format_free,
};
use crate::format_draw::format_draw;
use crate::message_log::server_add_message;
use crate::options::{
    ArrayKey, Value, options_get, options_get_number, options_get_string, options_string_to_style,
};
use crate::prompt::{CallbackResult, Fire, KeyResult, Prompt};
use crate::prompt_draw::{prompt_draw, prompt_env, prompt_layout, prompt_setup};
use crate::prompt_history::{PromptType, prompt_history_add};
use crate::screen::screen_resize;
use crate::screen_write::{
    screen_write_cursormove, screen_write_fast_copy, screen_write_putc, screen_write_start,
    screen_write_stop,
};
use crate::server::clients_iter;
use crate::server_client::{client_from_id, client_get_session, server_client_clear_overlay};
use crate::style::style_apply;
use crate::tmux::GLOBAL_S_OPTIONS;
use crate::{
    CLIENT_ALLREDRAWFLAGS, Client, ClientFlag, ClientId, CmdFindState, KEYC_IS_MOUSE, KeyCode,
    MOUSE_BUTTON_1, MOUSE_BUTTONS, MOUSE_DRAG, MOUSE_RELEASE, MouseEvent, PromptFlags, Screen,
    ScreenWriteCtx, Session, TtyFlags, screen_size_x, screen_size_y, status_line,
};


/// Fire the status timer for a client: redraw the status line and re-arm.
unsafe fn status_timer_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        let s: *mut Session = client_get_session(c);

        // Cancel existing timer before potentially re-arming.
        (*c).status_timer = None;

        if s.is_null() {
            return;
        }

        if (*c).status.message().is_none() && (*c).prompt.is_none() {
            (*c).flags |= ClientFlag::REDRAWSTATUS;
        }

        let interval = options_get_number((*s).options, "status-interval");
        if interval != 0 {
            (*c).status_timer = timer_add(
                Duration::from_secs(interval as u64),
                Box::new(move || status_timer_fire(cid)),
            );
        }
        log_debug!("client {:p}, status interval {}", c, interval);
    }
}

/// Start status timer for client.
pub unsafe fn status_timer_start(c: NonNull<Client>) {
    unsafe {
        let c = c.as_ptr();
        let s: *mut Session = client_get_session(c);

        // Cancel any existing timer.
        (*c).status_timer = None;

        if !s.is_null() && options_get_number((*s).options, "status") != 0 {
            status_timer_fire((*c).id);
        }
    }
}

/// Start status timer for all clients.
pub unsafe fn status_timer_start_all() {
    unsafe {
        for c in clients_iter() {
            status_timer_start(NonNull::new_unchecked(c));
        }
    }
}

/// Update status cache.
pub unsafe fn status_update_cache(s: *mut Session) {
    unsafe {
        (*s).statuslines = options_get_number((*s).options, "status") as u32;
        if (*s).statuslines == 0 {
            (*s).statusat = -1;
        } else if options_get_number((*s).options, "status-position") == 0 {
            (*s).statusat = 0;
        } else {
            (*s).statusat = 1;
        }
    }
}

/// Get screen line of status line. -1 means off.
pub unsafe fn status_at_line(c: *mut Client) -> i32 {
    unsafe {
        let s: *mut Session = client_get_session(c);
        let off = (*c).flags.intersects(ClientFlag::STATUSOFF | ClientFlag::CONTROL);
        if off {
            return -1;
        }
        // The session is there for a client with a status line.
        status_line::at_line(off, (*s).statusat, (*c).tty_size().sy, status_line_size(c))
    }
}

/// Get size of status line for client's session. 0 means off.
pub unsafe fn status_line_size(c: *mut Client) -> u32 {
    unsafe {
        let s: *mut Session = client_get_session(c);

        if (*c)
            .flags
            .intersects(ClientFlag::STATUSOFF | ClientFlag::CONTROL)
        {
            return 0;
        }
        if s.is_null() {
            return options_get_number(GLOBAL_S_OPTIONS, "status") as u32;
        }
        (*s).statuslines
    }
}

/// Get the prompt line number for client's session. 1 means at the bottom.
unsafe fn status_prompt_line_at(c: *mut Client) -> u32 {
    unsafe {
        let s = client_get_session(c);
        let lines = status_line_size(c);
        if lines == 0 {
            return 0;
        }
        let line = options_get_number((*s).options, "message-line") as u32;
        status_line::prompt_line(lines, line)
    }
}

/// The terminal line the prompt is drawn on (3.8's
/// `status_prompt_screen_line`).
///
/// # Safety
/// `c` must be a valid client with a session.
pub unsafe fn status_prompt_screen_line(c: *mut Client) -> u32 {
    unsafe {
        let top = options_get_number((*client_get_session(c)).options, "status-position") == 0;
        status_line::prompt_screen_line(top, (*c).tty_size().sy, status_line_size(c), status_prompt_line_at(c))
    }
}

/// The range of the status line at `x` on line `y`, if any.
///
/// # Safety
///
/// `c` must be a valid client.
pub unsafe fn status_get_range(c: *mut Client, x: u32, y: u32) -> Option<StyleRange> {
    unsafe { (*c).status.range_at(x, y) }
}

/// A new screen `sx` by `sy`.
fn status_new_screen(sx: u32, sy: u32) -> Screen {
    Screen::new(sx, sy, 0)
}

/// Save old status line.
unsafe fn status_push_screen(c: *mut Client) {
    unsafe {
        let (sx, lines) = ((*c).tty_size().sx, status_line_size(c));
        (*c).status.push(|| status_new_screen(sx, lines));
    }
}

/// Restore old status line.
unsafe fn status_pop_screen(c: *mut Client) {
    unsafe {
        drop((*c).status.pop());
    }
}

/// Free status line.
pub unsafe fn status_free(c: *mut Client) {
    unsafe {
        (*c).status_timer = None;

        drop((*c).status.take_overlay());
        // The line stays, with its base screen, until the client is
        // dropped.
    }
}

/// Draw status line for client.
pub unsafe fn status_redraw(c: *mut Client) -> i32 {
    unsafe {
        let s = client_get_session(c);
        let mut ctx = ScreenWriteCtx::new();
        let mut gc = GridCell::ZERO;

        // u_int lines, i, n;

        let width = (*c).tty_size().sx;

        let mut force = false;
        let mut changed = false;

        // int flags, force = 0, changed = 0, fg, bg;

        // struct options_entry *o;
        // union options_value *ov;
        // struct format_tree *ft;
        // char *expanded;

        log_debug!("status_redraw enter");

        // Shouldn't get here if not the active screen.
        if (*c).status.overlaid() {
            fatalx("not the active screen");
        }

        // No status line?
        let lines = status_line_size(c);
        if (*c).tty_size().sy == 0 || lines == 0 {
            return 1;
        }

        // Create format tree.
        let mut flags = FormatFlags::FORMAT_STATUS;
        if (*c).flags.intersects(ClientFlag::STATUSFORCE) {
            flags |= FormatFlags::FORMAT_FORCE;
        }
        let ft = format_create(c, null_mut(), FORMAT_NONE, flags);
        format_defaults(ft, c, None, None, None);

        // Set up default colour.
        style_apply(&mut gc, (*s).options, "status-style", ft);
        let fg = Colour::from_raw(options_get_number((*s).options, "status-fg") as i32);
        if !fg.is_default() {
            gc.fg = fg;
        }
        let bg = Colour::from_raw(options_get_number((*s).options, "status-bg") as i32);
        if !bg.is_default() {
            gc.bg = bg;
        }
        if (*c).status.set_style(gc) {
            force = true;
        }

        // Resize the target screen.
        let base: *mut Screen = (*c).status.base_mut();
        if screen_size_x(base) != width || screen_size_y(base) != lines {
            screen_resize(base, width, lines, 0);
            changed = true;
            force = true;
        }
        screen_write_start(&raw mut ctx, base);

        // Write the status lines.
        if options_get(&*(*s).options, "status-format").is_none() {
            for _ in 0..(width * lines) {
                screen_write_putc(&raw mut ctx, &raw mut gc, b' ');
            }
        } else {
            for i in 0..lines {
                screen_write_cursormove(&raw mut ctx, 0, i as i32, 0);

                // Expanding the last line ran other code, look the option
                // up again.
                let value = options_get(&*(*s).options, "status-format")
                    .and_then(|o| o.array_get(&ArrayKey::Number(i)))
                    .and_then(Value::as_string)
                    .map(CStr::to_owned);
                let Some(value) = value else {
                    for _ in 0..width {
                        screen_write_putc(&raw mut ctx, &raw mut gc, b' ');
                    }
                    continue;
                };
                let expanded = format_expand_time(ft, value.as_ptr().cast());
                let text = expanded.to_bytes().to_vec();
                let Some(line_ranges) = (*c).status.update_line(i as usize, text, force) else {
                    continue;
                };
                let ranges: *mut Vec<StyleRange> = line_ranges;
                changed = true;

                for _ in 0..width {
                    screen_write_putc(&raw mut ctx, &raw mut gc, b' ');
                }
                screen_write_cursormove(&raw mut ctx, 0, i as i32, 0);

                // The expansion may hold bytes that are not UTF-8, which
                // the draw shows as 3.8 does.
                let text = (*c).status.entries()[i as usize].expanded().unwrap_or_default().to_vec();
                format_draw(&raw mut ctx, &raw mut gc, width, &text, ranges, 0);
            }
        }
        screen_write_stop(&raw mut ctx);

        // Free the format tree.
        format_free(ft);

        // Return if the status line has changed.
        // log_debug("%s exit: force=%d, changed=%d", function_name!(), force, changed);
        (force || changed) as i32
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

/// Sets a status line message on client `c`, or only logs it without
/// a client. A delay of -1 is display-time, 0 waits for a key. Unless
/// `no_freeze`, pane output is not drawn while the message shows.
///
/// # Safety
/// `c` must be null or a valid client.
pub unsafe fn status_message_set_fmt(
    c: *mut Client,
    mut delay: i32,
    ignore_styles: i32,
    ignore_keys: bool,
    no_freeze: bool,
    args: std::fmt::Arguments,
) {
    unsafe {
        let s = args.to_string();

        // log_debug("%s: %s", function_name!(), s);

        if c.is_null() {
            server_add_message!("message: {}", s);
            return;
        }

        status_message_clear(NonNull::new_unchecked(c));
        status_push_screen(c);
        server_add_message!("{} message: {}", (*c).name, s);

        // With delay -1, the display-time option is used; zero means wait for
        // key press; more than zero is the actual delay time in milliseconds.
        if delay == -1 {
            delay = options_get_number((*client_get_session(c)).options, "display-time") as i32;
        }
        if delay > 0 {
            (*c).message_timer = None;
            let cid = (*c).id;
            (*c).message_timer = timer_add(
                Duration::from_millis(delay as u64),
                Box::new(move || status_message_timer_fire(cid)),
            );
        }

        let message = status_line::StatusMessage {
            text: s,
            ignore_styles: ignore_styles != 0,
        };
        (*c).status.set_message(message, delay != 0, ignore_keys);

        if !no_freeze {
            (*c).set_tty_flags(TtyFlags::TTY_FREEZE);
        }
        (*c).set_tty_flags(TtyFlags::TTY_NOCURSOR);
        (*c).flags |= ClientFlag::REDRAWSTATUS;
    }
}

/// Clear status line message.
pub unsafe fn status_message_clear(c: NonNull<Client>) {
    unsafe {
        let c = c.as_ptr();
        if (*c).status.take_message().is_none() {
            return;
        }

        if (*c).prompt.is_none() {
            (*c).clear_tty_flags(TtyFlags::TTY_NOCURSOR | TtyFlags::TTY_FREEZE);
        }
        (*c).flags |= CLIENT_ALLREDRAWFLAGS; /* was frozen and may have changed */

        status_pop_screen(c);
    }
}

/// Clear status line message after timer expires.
unsafe fn status_message_timer_fire(cid: ClientId) {
    unsafe {
        let Some(c) = client_from_id(cid) else { return };
        status_message_clear(NonNull::new_unchecked(c));
    }
}

/// Draw client message on status line of present else on last line.
pub unsafe fn status_message_redraw(c: *mut Client) -> i32 {
    unsafe {
        let mut ctx = ScreenWriteCtx::new();
        let s = client_get_session(c);
        let mut gc = GridCell::ZERO;

        if (*c).tty_size().sx == 0 || (*c).tty_size().sy == 0 {
            return 0;
        }
        let lines = status_line::overlay_lines(status_line_size(c));
        let messageline = status_line::prompt_line(lines, status_prompt_line_at(c));
        let (base, Some(active)) = (*c).status.base_and_active() else {
            return 0;
        };
        let (base, active): (*mut Screen, *mut Screen) = (base, active);
        // Snapshot the old Grid before reinit overwrites it.
        let old_grid = std::mem::replace(&mut (*active).grid, Box::new(Grid::new(0, 0, 0)));
        // The assignment drops the screen that was there.
        *active = Screen::new((*c).tty_size().sx, lines, 0);

        let (ax, aw) = status_message_area(c);

        let ft = format_create_defaults(null_mut(), c, null_mut(), None, null_mut());
        style_apply(&mut gc, (*s).options, "message-style", ft);

        // With styles ignored, # is doubled so format_draw shows the
        // message as it is.
        let msg = (*c).status.message().map(status_line::StatusMessage::format_text).unwrap_or_default();
        format_add!(ft, "message", "{msg}");
        format_add!(ft, "command_prompt", "0");
        let expanded = format_expand_time(ft, options_get_string((*s).options, "message-format"));
        let expanded_str = expanded.to_string_lossy().into_owned();
        format_free(ft);

        screen_write_start(&raw mut ctx, active);
        screen_write_fast_copy(&raw mut ctx, base, 0, 0, (*c).tty_size().sx, lines);
        screen_write_cursormove(&raw mut ctx, ax as i32, messageline as i32, 0);
        format_draw(&raw mut ctx, &raw const gc, aw, expanded_str.as_bytes(), null_mut(), 0);
        screen_write_stop(&raw mut ctx);

        if (*active).grid.visible_eq(&old_grid) {
            return 0;
        }
        1
    }
}

/// Enable status line prompt.
pub unsafe fn status_prompt_set(
    c: *mut Client,
    fs: *mut CmdFindState,
    msg: *const u8,
    input: *const u8,
    wait: Box<PromptWait>,
    flags: PromptFlags,
    prompt_type: PromptType,
) {
    unsafe {
        server_client_clear_overlay(c);

        status_message_clear(NonNull::new_unchecked(c));
        status_prompt_clear(c);
        status_push_screen(c);

        let setup = prompt_setup(client_get_session(c), fs, msg, input, prompt_type, flags);
        (*c).prompt = Some(Box::new(Prompt::new(setup)));
        (*c).prompt_state = if fs.is_null() { CmdFindState::default() } else { *fs };

        (*c).prompt_wait = Some(wait);

        if !flags.intersects(PromptFlags::PROMPT_INCREMENTAL | PromptFlags::PROMPT_NOFREEZE) {
            (*c).set_tty_flags(TtyFlags::TTY_FREEZE);
        }
        (*c).flags |= ClientFlag::REDRAWSTATUS;

        let start = (*c).prompt.as_ref().and_then(|p| p.incremental_start());
        if let Some(fire) = start {
            status_prompt_fire(c, fire, KeyResult::Handled);
        }
    }
}

/// Remove status line prompt.
pub unsafe fn status_prompt_clear(c: *mut Client) {
    unsafe {
        if (*c).prompt.take().is_none() {
            return;
        }
        // During an answer the wait is with the caller, which drops it.
        (*c).prompt_wait = None;

        (*c).clear_tty_flags(TtyFlags::TTY_NOCURSOR | TtyFlags::TTY_FREEZE);
        (*c).flags |= CLIENT_ALLREDRAWFLAGS; /* was frozen and may have changed */

        status_pop_screen(c);
    }
}

/// Update status line prompt with a new prompt string.
pub unsafe fn status_prompt_update(c: *mut Client, msg: *const u8, input: *const u8) {
    unsafe {
        if (*c).prompt.is_none() {
            return;
        }
        // The new input is expanded with the prompt's target, the
        // message when it is drawn (3.8's prompt_update).
        let setup = prompt_setup(
            client_get_session(c),
            &raw mut (*c).prompt_state,
            msg,
            input,
            PromptType::Command,
            PromptFlags::empty(),
        );
        if let Some(prompt) = (*c).prompt.as_mut() {
            prompt.update(setup.message, &setup.input);
        }
        (*c).flags |= ClientFlag::REDRAWSTATUS;
    }
}

/// Gives the waiting command the answer `fire` and returns the key's
/// result. The command may update, replace or clear the prompt.
///
/// # Safety
/// `c` must be a valid client.
unsafe fn status_prompt_fire(c: *mut Client, fire: Fire, result: KeyResult) -> KeyResult {
    unsafe {
        // The wait is taken out for the answer, so a command that clears
        // the prompt does not drop it while it runs. It goes back if the
        // prompt is still there and nothing else waits on it.
        let said = match (*c).prompt_wait.take() {
            Some(mut wait) => {
                // As 3.8's callbacks get it: a C string, empty if it
                // holds a NUL.
                let text = fire.text.clone().map(|t| CString::new(t).map(CString::into_bytes).unwrap_or_default());
                let said = cmd_prompt_answer(c, &raw mut *wait, text, fire.kind);
                if (*c).prompt.is_some() && (*c).prompt_wait.is_none() {
                    (*c).prompt_wait = Some(wait);
                }
                said
            }
            None => CallbackResult::Close,
        };
        match (*c).prompt.as_mut() {
            Some(prompt) => {
                let result = prompt.fired(&fire, said, result);
                if said == CallbackResult::Continue {
                    (*c).flags |= ClientFlag::REDRAWSTATUS;
                }
                result
            }
            None => result,
        }
    }
}

/// Handle a key in the prompt. A mouse key is a left click on the
/// prompt's line or not handled (3.8's `status_prompt_key`).
///
/// # Safety
/// `c` must be a valid client with a session, `m` null or the key's
/// mouse event.
pub unsafe fn status_prompt_key(c: *mut Client, key: KeyCode, m: Option<&MouseEvent>) -> KeyResult {
    unsafe {
        let Some(pr) = (*c).prompt.as_deref().map(|p| p as *const Prompt) else {
            return KeyResult::NotHandled;
        };
        let out = if KEYC_IS_MOUSE(key) {
            let Some(m) = m.filter(|m| {
                MOUSE_BUTTONS(m.report.b) == MOUSE_BUTTON_1
                    && !MOUSE_DRAG(m.report.b)
                    && !MOUSE_RELEASE(m.report.b)
                    && m.report.y == status_prompt_screen_line(c)
            }) else {
                return KeyResult::NotHandled;
            };
            let (ax, aw) = status_message_area(c);
            // The prompt is not changed while it is laid out.
            let pl = prompt_layout(pr, &raw mut (*c).prompt_state, ax, aw);
            match (*c).prompt.as_mut() {
                Some(p) => p.mouse(m.report.x, &pl),
                None => return KeyResult::NotHandled,
            }
        } else {
            let mut env = prompt_env(key);
            match (*c).prompt.as_mut() {
                Some(p) => p.key(key, &mut env),
                None => return KeyResult::NotHandled,
            }
        };

        if let Some((ty, line)) = &out.history {
            prompt_history_add(*ty, line);
        }
        let mut result = out.result;
        for fire in out.fires {
            result = status_prompt_fire(c, fire, result);
        }
        if out.redraw && (*c).prompt.is_some() {
            (*c).flags |= ClientFlag::REDRAWSTATUS;
        }
        if (*c).prompt.as_ref().is_some_and(|p| p.closed()) {
            status_prompt_clear(c);
        }
        result
    }
}

/// Draw client prompt on status line of present else on last line.
pub unsafe fn status_prompt_redraw(c: *mut Client) -> i32 {
    unsafe {
        let mut ctx = ScreenWriteCtx::new();

        let Some(pr) = (*c).prompt.as_deref().map(|p| p as *const Prompt) else {
            return 0;
        };
        if (*c).tty_size().sx == 0 || (*c).tty_size().sy == 0 {
            return 0;
        }
        let lines = status_line::overlay_lines(status_line_size(c));
        let promptline = status_line::prompt_line(lines, status_prompt_line_at(c));
        let (ax, aw) = status_message_area(c);
        let (base, Some(active)) = (*c).status.base_and_active() else {
            return 0;
        };
        let (base, active): (*mut Screen, *mut Screen) = (base, active);
        // Snapshot the old Grid before reinit overwrites it.
        let old_grid = std::mem::replace(&mut (*active).grid, Box::new(Grid::new(0, 0, 0)));
        // The assignment drops the screen that was there.
        *active = Screen::new((*c).tty_size().sx, lines, 0);

        screen_write_start(&raw mut ctx, active);
        screen_write_fast_copy(&raw mut ctx, base, 0, 0, (*c).tty_size().sx, lines);
        // The prompt is not changed while it is drawn.
        (*c).status.prompt_cx = prompt_draw(pr, &raw mut (*c).prompt_state, &raw mut ctx, ax, aw, promptline);
        screen_write_stop(&raw mut ctx);

        if (*active).grid.visible_eq(&old_grid) {
            return 0;
        }
        1
    }
}

/// The columns of the message and prompt area, from the width and
/// align directives of message-style (3.8's `status_message_area`).
///
/// # Safety
/// `c` must be a valid client with a session.
unsafe fn status_message_area(c: *mut Client) -> (u32, u32) {
    unsafe {
        let s = client_get_session(c);
        let sy = options_string_to_style((*s).options, "message-style", null_mut());
        status_line::message_area((*c).tty_size().sx, sy.as_ref())
    }
}
