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
//! Prompts owned by a pane (command-prompt -P), drawn over the pane's
//! last line, or its first with the status line at the top (3.8's
//! `window_pane_set_prompt` and friends in window.c, and
//! `redraw_draw_pane_prompt` in screen-redraw.c).
//!
//! The pane holds an [`OwnedPrompt`]: the prompt object and its owner's
//! callback. Keys come from `server_client.rs`, which offers them to the
//! active pane's prompt, or the first visible pane with one, after the
//! status line prompt. Opening and closing fire pane-prompt-opened and
//! pane-prompt-closed, except when the pane is destroyed.

use std::ptr::{null, null_mut};

use crate::cmd::cmd_mouse_at;
use crate::events::{events_fire, payload_for_pane};
use crate::prompt::{CallbackResult, KeyResult};
use crate::prompt_draw::{
    OwnedPrompt, answer_text, prompt_draw, prompt_env, prompt_layout, prompt_setup,
};
use crate::prompt_history::{PromptType, prompt_history_add};
use crate::screen_write::{screen_write_start, screen_write_stop};
use crate::server_client::client_get_session;
use crate::status::{status_at_line, status_line_size};
use crate::tty_draw::{tty_draw_line_visible, tty_style_plain};
use crate::window::pane_from_id;
use crate::{
    Client, ClientId, ClientView, CmdFindState, KEYC_IS_MOUSE, KeyCode, MOUSE_BUTTON_1,
    MOUSE_BUTTONS, MOUSE_DRAG, MOUSE_RELEASE, MouseEvent, PaneId, PromptFlags, Screen,
    ScreenWriteCtx, WindowPane, WindowPaneFlags, prompt, screen_redraw,
};

/// The callback of a pane's prompt: gets the ID of the client that
/// answered (none after the key), the answer (`None` when the prompt was
/// cancelled) and the kind of key, and says whether the prompt stays.
/// What it keeps is dropped with the prompt.
pub type PanePromptCallback = dyn FnMut(Option<ClientId>, Option<&[u8]>, KeyResult) -> CallbackResult;

/// A prompt held by a pane.
pub type PanePrompt = OwnedPrompt<PanePromptCallback>;

/// Fires pane-prompt-opened or pane-prompt-closed for `wp`.
///
/// # Safety
/// `wp` must be a valid pane in a valid window.
unsafe fn window_fire_pane_prompt(name: &str, wp: *mut WindowPane, ty: PromptType) {
    unsafe {
        let mut payload = payload_for_pane(wp);
        payload.set_string("prompt_type", ty.name());
        events_fire(name, payload, null_mut());
    }
}

/// Opens a prompt on `wp` for client `c` (null for none), replacing any
/// prompt it has, which calls `callback` for each answer.
///
/// # Safety
/// `wp` must be a valid pane in a valid window, `c` null or a valid
/// client, `fs` null or a find state, `msg` and `input` null or NUL
/// terminated.
#[expect(clippy::too_many_arguments, reason = "3.8's window_pane_set_prompt")]
pub unsafe fn window_pane_set_prompt(
    wp: *mut WindowPane,
    c: *mut Client,
    fs: *mut CmdFindState,
    msg: *const u8,
    input: *const u8,
    callback: Box<PanePromptCallback>,
    flags: PromptFlags,
    ty: PromptType,
) {
    unsafe {
        let s = if c.is_null() { null_mut() } else { client_get_session(c) };
        window_pane_clear_prompt(wp);

        let setup = prompt_setup(s, fs, msg, input, ty, flags);
        let client = if c.is_null() { None } else { Some((*c).id) };
        (*wp).prompt = Some(Box::new(OwnedPrompt::new(setup, client, fs, callback)));
        (*wp).flags |= WindowPaneFlags::PANE_REDRAW;

        let pane = PaneId((*wp).id);
        let start = (*wp).prompt.as_ref().and_then(|pp| pp.prompt.incremental_start());
        if let Some(fire) = start {
            window_pane_prompt_fire(pane, fire, KeyResult::Handled);
        }
        if let Some(wp) = pane_from_id(pane) {
            window_fire_pane_prompt("pane-prompt-opened", wp, ty);
        }
    }
}

/// Closes the prompt of `wp`, if it has one, and fires
/// pane-prompt-closed.
///
/// # Safety
/// `wp` must be a valid pane in a valid window.
pub unsafe fn window_pane_clear_prompt(wp: *mut WindowPane) {
    unsafe { window_pane_remove_prompt(wp, true) }
}

/// Removes the prompt of `wp`, dropping its callback, and fires
/// pane-prompt-closed if `fire` (not when the pane is being destroyed).
///
/// # Safety
/// `wp` must be a valid pane, in a valid window if `fire`.
pub unsafe fn window_pane_remove_prompt(wp: *mut WindowPane, fire: bool) {
    unsafe {
        let Some(pp) = (*wp).prompt.take() else {
            return;
        };
        (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
        let ty = pp.ty;
        drop(pp);
        if fire && pane_from_id(PaneId((*wp).id)).is_some() {
            window_fire_pane_prompt("pane-prompt-closed", wp, ty);
        }
    }
}

/// Whether `wp` has an open prompt.
///
/// # Safety
/// `wp` must be a valid pane.
pub unsafe fn window_pane_has_prompt(wp: *const WindowPane) -> bool {
    unsafe { (*wp).prompt.is_some() }
}

/// Replaces the message and input of the open prompt of `wp` (the next
/// of several prompts).
///
/// # Safety
/// `wp` must be a valid pane, `msg` and `input` null or NUL terminated.
pub unsafe fn window_pane_update_prompt(wp: *mut WindowPane, msg: *const u8, input: *const u8) {
    unsafe {
        let Some(pp) = (*wp).prompt.as_mut() else {
            return;
        };
        let state = &raw mut pp.state;
        let setup = prompt_setup(null_mut(), state, msg, input, PromptType::Command, PromptFlags::empty());
        if let Some(pp) = (*wp).prompt.as_mut() {
            pp.prompt.update(setup.message, &setup.input);
        }
        (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
    }
}

/// Fires the callback of the prompt of pane `pane` for `fire` and
/// returns the key's result. The callback may update, replace or close
/// the prompt, or destroy the pane.
///
/// The callback is taken out while it runs and put back if the prompt is
/// still the same one, otherwise it is dropped (3.8 frees the data with
/// the prompt).
///
/// # Safety
/// The pane registry must be usable.
unsafe fn window_pane_prompt_fire(pane: PaneId, fire: prompt::Fire, result: KeyResult) -> KeyResult {
    unsafe {
        let Some(wp) = pane_from_id(pane) else {
            return result;
        };
        let Some(pp) = (*wp).prompt.as_mut() else {
            return result;
        };
        let (serial, client) = (pp.serial(), pp.client);
        // Out only while it runs, and nothing in it fires this prompt.
        let Some(mut callback) = pp.take_callback() else {
            return result;
        };
        let said = callback(client, answer_text(&fire), fire.kind);

        let Some(wp) = pane_from_id(pane) else {
            return result;
        };
        match (*wp).prompt.as_mut() {
            Some(pp) if pp.serial() == serial => {
                pp.restore_callback(callback);
                let result = pp.prompt.fired(&fire, said, result);
                (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
                result
            }
            _ => result,
        }
    }
}

/// The line of `wp` the prompt is on: the last, or the first when the
/// status line of `c` is at the top.
///
/// # Safety
/// `c` must be null or a valid client with a session.
unsafe fn window_pane_prompt_line(wp: *const WindowPane, c: *mut Client) -> u32 {
    unsafe {
        if !c.is_null() && status_at_line(c) == 0 {
            0
        } else {
            (*wp).sy.saturating_sub(1)
        }
    }
}

/// Passes a key from client `c` to the prompt of `wp` (3.8's
/// `window_pane_prompt_key`). A mouse key is a left click on the prompt
/// line. The client is given to the callback for the key only.
///
/// # Safety
/// `wp` must be a valid pane in a valid window, `c` a valid client with
/// a session, `m` null or the key's mouse event.
pub unsafe fn window_pane_prompt_key(
    wp: *mut WindowPane,
    c: *mut Client,
    key: KeyCode,
    m: Option<&MouseEvent>,
) -> KeyResult {
    unsafe {
        let pane = PaneId((*wp).id);
        let Some(pp) = (*wp).prompt.as_deref_mut() else {
            return KeyResult::NotHandled;
        };
        pp.client = Some((*c).id);
        let serial = pp.serial();

        let out = if KEYC_IS_MOUSE(key) {
            let mut x = 0;
            let mut y = 0;
            if m.is_none_or(|m| {
                MOUSE_BUTTONS(m.report.b) != MOUSE_BUTTON_1
                    || MOUSE_DRAG(m.report.b)
                    || MOUSE_RELEASE(m.report.b)
                    || cmd_mouse_at(wp, m, &raw mut x, &raw mut y, 0) != 0
            }) || y != window_pane_prompt_line(wp, c)
            {
                None
            } else {
                // The prompt is not changed while it is laid out.
                let pr = (*wp).prompt.as_ref().map_or(null(), |pp| &raw const pp.prompt);
                let pl = prompt_layout(pr, window_pane_prompt_state(wp), 0, (*wp).sx);
                (*wp).prompt.as_mut().map(|pp| pp.prompt.mouse(x, &pl))
            }
        } else {
            let mut env = prompt_env(key);
            (*wp).prompt.as_mut().map(|pp| pp.prompt.key(key, &mut env))
        };
        let Some(out) = out else {
            if let Some(pp) = (*wp).prompt.as_mut() {
                pp.client = None;
            }
            return KeyResult::NotHandled;
        };

        if let Some((ty, line)) = &out.history {
            prompt_history_add(*ty, line);
        }
        let mut result = out.result;
        for fire in out.fires {
            result = window_pane_prompt_fire(pane, fire, result);
        }

        let Some(wp) = pane_from_id(pane) else {
            return result;
        };
        let same = (*wp).prompt.as_ref().is_some_and(|pp| pp.serial() == serial);
        if same && let Some(pp) = (*wp).prompt.as_mut() {
            pp.client = None;
        }
        // Only an explicit close or the prompt marking itself closed ends
        // it, cursor movement and editing keep it open.
        if same
            && (result == KeyResult::Close
                || (*wp).prompt.as_ref().is_some_and(|pp| pp.prompt.closed()))
        {
            window_pane_clear_prompt(wp);
        }
        if out.redraw || !same {
            (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
        }
        result
    }
}

/// The find state of the prompt of `wp`, null without a prompt.
///
/// # Safety
/// `wp` must be a valid pane. The pointer is valid while the prompt is.
unsafe fn window_pane_prompt_state(wp: *mut WindowPane) -> *mut CmdFindState {
    unsafe {
        match (*wp).prompt.as_mut() {
            Some(pp) => &raw mut pp.state,
            None => null_mut(),
        }
    }
}

/// Draws the prompt of `wp` over its line for client `c`, which shows
/// `view` of the window (3.8's `redraw_draw_pane_prompt`), and remembers
/// its cursor column.
///
/// # Safety
/// `c` must be a valid client and `wp` a visible pane of its window.
pub unsafe fn redraw_draw_pane_prompt(c: *mut Client, view: &screen_redraw::RedrawView, wp: *mut WindowPane) {
    unsafe {
        let Some(pr) = (*wp).prompt.as_ref().map(|pp| &raw const pp.prompt) else {
            return;
        };
        if (*wp).sx == 0 || (*wp).sy == 0 {
            return;
        }
        // Signed as in C: a floating pane may start outside the window.
        let (ox, oy, sx, sy) = (view.ox as i32, view.oy as i32, view.sx as i32, view.sy as i32);
        let (xoff, psx) = ((*wp).xoff, (*wp).sx as i32);

        let wy = (*wp).yoff + window_pane_prompt_line(wp, c) as i32;
        if wy < oy || wy >= oy + sy {
            return;
        }
        let line = (wy - oy) as u32;
        let cy = if view.status_top { view.status_lines + line } else { line };
        if xoff + psx <= ox || xoff >= ox + sx {
            return;
        }
        let (offset, px) = if xoff < ox { (ox - xoff, 0) } else { (0, xoff - ox) };
        let width = (psx - offset).min(sx - px);
        let (offset, px, width) = (offset as u32, px as u32, width as u32);

        let mut screen = Screen::new((*wp).sx, 1, 0);
        let mut sctx = ScreenWriteCtx::new();
        screen_write_start(&raw mut sctx, &raw mut screen);
        // The prompt is not changed while it is drawn.
        (*wp).prompt_cx = prompt_draw(pr, window_pane_prompt_state(wp), &raw mut sctx, 0, (*wp).sx, 0);
        screen_write_stop(&raw mut sctx);

        tty_draw_line_visible(
            c,
            &screen,
            offset,
            0,
            width,
            px,
            cy,
            &tty_style_plain(&screen),
        );
    }
}

/// Where the terminal cursor goes for the prompt of `wp` (3.8's
/// `server_client_prompt_cursor`): Some with the position and whether it
/// is shown if `wp` has a prompt, None otherwise.
///
/// # Safety
/// `c` must be a valid client with a session and `wp` a valid pane of
/// its window.
pub unsafe fn server_client_prompt_cursor(c: *mut Client, wp: *mut WindowPane) -> Option<(u32, u32, bool)> {
    unsafe {
        if !window_pane_has_prompt(wp) {
            return None;
        }
        let ClientView { ox, oy, sx, sy, .. } = (*c).view;
        // Signed as in C, the ends of the view as unsigned sums.
        let py = (*wp).yoff + window_pane_prompt_line(wp, c) as i32;
        let px = (*wp).xoff + (*wp).prompt_cx as i32;
        if px < ox as i32 || px > ox.wrapping_add(sx) as i32 || py < oy as i32 || py > oy.wrapping_add(sy) as i32 {
            return Some((0, 0, false));
        }
        let mut cy = (py as u32).wrapping_sub(oy);
        if status_at_line(c) == 0 {
            cy += status_line_size(c);
        }
        Some(((px as u32).wrapping_sub(ox), cy, true))
    }
}
