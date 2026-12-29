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
//! callback. Keys come from `server/client.rs`, which offers them to the
//! active pane's prompt, or the first visible pane with one, after the
//! status line prompt. Opening and closing fire pane-prompt-opened and
//! pane-prompt-closed, except when the pane is destroyed.

use std::ptr::{null_mut};

use crate::cmd::cmd_mouse_at;
use crate::cmd::find::CmdFindState;
use crate::events::{events_fire, payload_for_pane};
use crate::keys::codes::{KEYC_IS_MOUSE, KeyCode};
use crate::keys::mouse::{MOUSE_BUTTON_1, MOUSE_BUTTONS, MOUSE_DRAG, MOUSE_RELEASE, MouseEvent};
use crate::prompt;
use crate::prompt::draw::{
    OwnedPrompt, answer_text, prompt_paint, prompt_plan, prompt_env, prompt_layout, prompt_setup,
};
use crate::prompt::history::{PromptType, prompt_history_add};
use crate::prompt::{CallbackResult, KeyResult, PromptFlags};
use crate::screen::write::{ScreenPen, WriteTarget};
use crate::screen::{Screen, redraw};
use crate::server::client::{Client, ClientId, client_session};
use crate::server::state::{pane_exists, with_client, with_client_opt, with_pane, with_pane_mut};
use crate::status::{status_at_line, status_line_size};
use crate::tty::ClientView;
use crate::tty::draw::{TtyLine, tty_draw_line_visible, tty_style_plain};
use crate::window::{PaneId, WindowPaneFlags, pane_geometry, pane_set_flags, pane_size};
use std::cell::RefCell;
use std::rc::Rc;

/// The callback of a pane's prompt: gets the ID of the client that
/// answered (none after the key), the answer (`None` when the prompt was
/// cancelled) and the kind of key, and says whether the prompt stays.
/// What it keeps is dropped with the prompt.
pub type PanePromptCallback = dyn FnMut(Option<ClientId>, Option<&[u8]>, KeyResult) -> CallbackResult;

/// A prompt held by a pane.
pub type PanePrompt = OwnedPrompt<PanePromptCallback>;

/// A handle on the prompt of pane `wp`, none without one. The prompt
/// has a cell of its own: its keys and its drawing reach the pane.
fn pane_prompt(wp: PaneId) -> Option<Rc<RefCell<PanePrompt>>> {
    with_pane(wp, |wp| wp.prompt.clone()).flatten()
}

/// Fires pane-prompt-opened or pane-prompt-closed for `wp`.
///
/// # Safety
/// `wp` must be a valid pane in a valid window.
unsafe fn window_fire_pane_prompt(name: &str, wp: PaneId, ty: PromptType) {
    unsafe {
        let mut payload = payload_for_pane(wp);
        payload.set_string("prompt_type", ty.name());
        events_fire(name, payload, null_mut());
    }
}

/// Opens a prompt on `wp` for client `c` (or none), replacing any
/// prompt it has, which calls `callback` for each answer.
///
/// # Safety
/// `wp` must be a valid pane in a valid window, `fs` null or a find
/// state.
#[expect(clippy::too_many_arguments, reason = "3.8's window_pane_set_prompt")]
pub unsafe fn window_pane_set_prompt(
    wp: PaneId,
    c: Option<ClientId>,
    fs: *mut CmdFindState,
    msg: &[u8],
    input: &[u8],
    callback: Box<PanePromptCallback>,
    flags: PromptFlags,
    ty: PromptType,
) {
    unsafe {
        let s = c.and_then(|id| with_client(id, client_session)).flatten();
        window_pane_clear_prompt(wp);

        let setup = prompt_setup(s, fs, msg, input, ty, flags);
        let pp = OwnedPrompt::new(setup, c, fs, callback);
        let start = pp.prompt.incremental_start();
        with_pane_mut(wp, |wp| {
            wp.prompt = Some(Rc::new(RefCell::new(pp)));
            wp.flags |= WindowPaneFlags::PANE_REDRAW;
        });

        if let Some(fire) = start {
            window_pane_prompt_fire(wp, fire, KeyResult::Handled);
        }
        if pane_exists(wp) {
            window_fire_pane_prompt("pane-prompt-opened", wp, ty);
        }
    }
}

/// Closes the prompt of `wp`, if it has one, and fires
/// pane-prompt-closed.
///
/// # Safety
/// `wp` must be a valid pane in a valid window.
pub unsafe fn window_pane_clear_prompt(wp: PaneId) {
    unsafe { window_pane_remove_prompt(wp, true) }
}

/// Removes the prompt of `wp`, dropping its callback, and fires
/// pane-prompt-closed if `fire` (not when the pane is being destroyed).
///
/// # Safety
/// `wp` must be a valid pane, in a valid window if `fire`.
pub unsafe fn window_pane_remove_prompt(wp: PaneId, fire: bool) {
    unsafe {
        let Some(pp) = with_pane_mut(wp, |wp| wp.prompt.take()).flatten() else {
            return;
        };
        pane_set_flags(wp, WindowPaneFlags::PANE_REDRAW);
        let ty = pp.borrow().ty;
        drop(pp);
        if fire && pane_exists(wp) {
            window_fire_pane_prompt("pane-prompt-closed", wp, ty);
        }
    }
}

/// Whether `wp` has an open prompt.
pub fn window_pane_has_prompt(wp: PaneId) -> bool {
    with_pane(wp, |wp| wp.prompt.is_some()) == Some(true)
}

/// Replaces the message and input of the open prompt of `wp` (the next
/// of several prompts).
///
/// # Safety
/// `wp` must be a valid pane.
pub unsafe fn window_pane_update_prompt(wp: PaneId, msg: &[u8], input: &[u8]) {
    unsafe {
        let Some(pp) = pane_prompt(wp) else {
            return;
        };
        let mut pp = pp.borrow_mut();
        let setup = prompt_setup(None, &raw mut pp.state, msg, input, PromptType::Command, PromptFlags::empty());
        pp.prompt.update(setup.message, &setup.input);
        pane_set_flags(wp, WindowPaneFlags::PANE_REDRAW);
    }
}

/// Fires the callback of the prompt of pane `pane` for `fire` and
/// returns the key's result. The callback may update, replace or close
/// the prompt, or destroy the pane.
///
/// The callback is taken out while it runs and put back if the prompt is
/// still the same one, otherwise it is dropped (3.8 frees the data with
/// the prompt).
fn window_pane_prompt_fire(pane: PaneId, fire: prompt::Fire, result: KeyResult) -> KeyResult {
    let Some(pp) = pane_prompt(pane) else {
        return result;
    };
    let (serial, client) = (pp.borrow().serial(), pp.borrow().client);
    // Out only while it runs, and nothing in it fires this prompt.
    let Some(mut callback) = pp.borrow_mut().take_callback() else {
        return result;
    };
    let said = callback(client, answer_text(&fire), fire.kind);

    // The prompt may have been replaced or closed, or its pane gone.
    match pane_prompt(pane) {
        Some(now) if now.borrow().serial() == serial => {
            let mut now = now.borrow_mut();
            now.restore_callback(callback);
            let result = now.prompt.fired(&fire, said, result);
            pane_set_flags(pane, WindowPaneFlags::PANE_REDRAW);
            result
        }
        _ => result,
    }
}

/// The line of `wp` the prompt is on: the last, or the first when the
/// status line of `c` is at the top.
///
/// # Safety
/// `c` must be null or a valid client with a session.
unsafe fn window_pane_prompt_line(wp: PaneId, c: Option<&Client>) -> u32 {
    unsafe {
        if c.is_some_and(|c| status_at_line(c) == 0) {
            0
        } else {
            pane_size(wp).map_or(0, |(_, sy)| sy.saturating_sub(1))
        }
    }
}

/// Passes a key from client `c` to the prompt of `wp` (3.8's
/// `window_pane_prompt_key`). A mouse key is a left click on the prompt
/// line. The client is given to the callback for the key only.
///
/// # Safety
/// `wp` must be a valid pane in a valid window, `m` null or the key's
/// mouse event.
pub unsafe fn window_pane_prompt_key(
    wp: PaneId,
    c: ClientId,
    key: KeyCode,
    m: Option<&MouseEvent>,
) -> KeyResult {
    unsafe {
        let Some(pp) = pane_prompt(wp) else {
            return KeyResult::NotHandled;
        };
        pp.borrow_mut().client = Some(c);
        let serial = pp.borrow().serial();

        let out = if KEYC_IS_MOUSE(key) {
            let at = m
                .filter(|m| {
                    MOUSE_BUTTONS(m.report.b) == MOUSE_BUTTON_1
                        && !MOUSE_DRAG(m.report.b)
                        && !MOUSE_RELEASE(m.report.b)
                })
                .and_then(|m| cmd_mouse_at(wp, m, false));
            match at {
                Some((x, y)) if y == with_client_opt(Some(c), |c| window_pane_prompt_line(wp, c)) => {
                    let sx = pane_size(wp).map_or(0, |(sx, _)| sx);
                    // The prompt is not changed while it is laid out.
                    let mut held = pp.borrow_mut();
                    let p = &mut *held;
                    let pl = prompt_layout(&raw const p.prompt, &raw mut p.state, 0, sx);
                    Some(p.prompt.mouse(x, &pl))
                }
                _ => None,
            }
        } else {
            let mut env = prompt_env(key);
            Some(pp.borrow_mut().prompt.key(key, &mut env))
        };
        let Some(out) = out else {
            pp.borrow_mut().client = None;
            return KeyResult::NotHandled;
        };

        if let Some((ty, line)) = &out.history {
            prompt_history_add(*ty, line);
        }
        let mut result = out.result;
        for fire in out.fires {
            result = window_pane_prompt_fire(wp, fire, result);
        }

        if !pane_exists(wp) {
            return result;
        }
        let now = pane_prompt(wp).filter(|now| now.borrow().serial() == serial);
        let same = now.is_some();
        if let Some(now) = &now {
            now.borrow_mut().client = None;
        }
        // Only an explicit close or the prompt marking itself closed ends
        // it, cursor movement and editing keep it open.
        if now.is_some_and(|now| result == KeyResult::Close || now.borrow().prompt.closed()) {
            window_pane_clear_prompt(wp);
        }
        if out.redraw || !same {
            pane_set_flags(wp, WindowPaneFlags::PANE_REDRAW);
        }
        result
    }
}

/// Draws the prompt of `wp` over its line for client `c`, which shows
/// `view` of the window (3.8's `redraw_draw_pane_prompt`), and remembers
/// its cursor column.
///
/// # Safety
/// `c` must be a valid client and `wp` a visible pane of its window.
pub unsafe fn redraw_draw_pane_prompt(c: &Client, view: &redraw::RedrawView, wp: PaneId) {
    unsafe {
        let Some(pp) = pane_prompt(wp) else {
            return;
        };
        let Some((pxoff, pyoff, pane_sx, pane_sy)) = pane_geometry(wp) else {
            return;
        };
        if pane_sx == 0 || pane_sy == 0 {
            return;
        }
        // Signed as in C: a floating pane may start outside the window.
        let (ox, oy, sx, sy) = (view.ox as i32, view.oy as i32, view.sx as i32, view.sy as i32);
        let (xoff, psx) = (pxoff, pane_sx as i32);

        let wy = pyoff + window_pane_prompt_line(wp, Some(c)) as i32;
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

        let mut screen = Screen::new(pane_sx, 1, 0);
        let mut pen = ScreenPen::new(WriteTarget::None);
        let mut w = pen.writer(&mut screen);
        // The prompt is not changed while it is drawn.
        let cx = {
            let mut held = pp.borrow_mut();
            let p = &mut *held;
            prompt_paint(prompt_plan(&raw const p.prompt, &raw mut p.state, 0, pane_sx), &mut w, 0)
        };
        with_pane_mut(wp, |wp| wp.prompt_cx = cx);
        w.finish();

        let line = TtyLine { px: offset, py: 0, nx: width, atx: px, aty: cy };
        tty_draw_line_visible(c, &screen, line, &tty_style_plain(&screen));
    }
}

/// Where the terminal cursor goes for the prompt of `wp` (3.8's
/// `server_client_prompt_cursor`): Some with the position and whether it
/// is shown if `wp` has a prompt, None otherwise.
///
/// # Safety
/// `c` must be a valid client with a session and `wp` a valid pane of
/// its window.
pub unsafe fn server_client_prompt_cursor(c: &Client, wp: PaneId) -> Option<(u32, u32, bool)> {
    unsafe {
        if !window_pane_has_prompt(wp) {
            return None;
        }
        let ClientView { ox, oy, sx, sy, .. } = c.view;
        // Signed as in C, the ends of the view as unsigned sums.
        let (xoff, yoff, cx) = with_pane(wp, |wp| (wp.xoff, wp.yoff, wp.prompt_cx))?;
        let py = yoff + window_pane_prompt_line(wp, Some(c)) as i32;
        let px = xoff + cx as i32;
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
