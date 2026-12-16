// Copyright (c) 2026 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! switch-mode, 3.8's window-switch.c: the sessions (or with -w the
//! windows of every session) as a list filtered by a search prompt on
//! the last line. Typing narrows the list with fuzzy matching, the best
//! match first; Up and Down (C-p, C-k, C-n, C-j) move, Enter runs the
//! command for the current item and leaves, Escape, C-c and C-g leave.
//!
//! state.rs (safe) keeps the list and moves in it. This file collects
//! the items, draws them and the prompt, and runs the command.

pub mod state;

use std::ffi::{CStr, CString};
use std::ptr::{NonNull, null_mut};

use tmux_grid::GRID_DEFAULT_CELL;
use tmux_style::Style;

use self::state::{Action, Kind, Switch, action, filter_from_answer};
use crate::arguments::{Args, args_has};
use crate::cmd::cmd_find::{cmd_find_clear_state, cmd_find_from_session, cmd_find_from_winlink};
use crate::cmd::cmd_mouse_at;
use crate::format::{
    FORMAT_NONE, FormatFlags, format_create, format_defaults, format_expand, format_free,
};
use crate::format_draw::format_draw;
use crate::fuzzy::FuzzyMatch;
use crate::key_codes::{
    KEYC_DOUBLECLICK1_PANE, KEYC_MOUSEDOWN1_PANE, KEYC_WHEELDOWN_PANE, KEYC_WHEELUP_PANE,
};
use crate::links::WinlinkId;
use crate::mode_tree::{mode_tree_arg, mode_tree_run_command, mode_tree_template};
use crate::prompt::{CallbackResult, Fire, KeyOutcome, KeyResult, Prompt};
use crate::prompt_draw::{answer_text, prompt_draw, prompt_env, prompt_layout, prompt_setup};
use crate::prompt_history::{PromptType, prompt_history_add};
use crate::screen::screen_resize;
use crate::screen_write::{
    screen_write_cell, screen_write_clearendofline, screen_write_clearscreen,
    screen_write_cursormove, screen_write_start, screen_write_stop,
};
use crate::server_fn::{server_redraw_window, server_unzoom_window};
use crate::session::session_from_id;
use crate::sort::{SortCriteria, SortOrder};
use crate::sort_get::{sort_get_sessions, sort_get_winlinks};
use crate::style::{style_apply, style_parse};
use crate::window::{
    pane_ptr_from_id, window_pane_reset_mode, window_pane_window, window_zoom,
    winlink_find_by_index,
};
use crate::{
    Client, CmdFindFlags, CmdFindState, KEYC_IS_MOUSE, KeyCode, MOUSE_BUTTON_1, MOUSE_BUTTONS,
    MOUSE_DRAG, MOUSE_RELEASE, ModeFlag, MouseEvent, PaneId, PromptFlags, Screen, ScreenWriteCtx,
    Session, SessionId, WindowMode, WindowModeEntry, WindowModeFlags, WindowPaneFlags, c,
    screen_size_x, screen_size_y,
};

const WINDOW_SWITCH_DEFAULT_COMMAND: &str = "switch-client -Zt '%%'";

const WINDOW_SWITCH_DEFAULT_FORMAT: &str = concat!(
    "#{?window_format,",
    "#{window_name} ",
    "#[dim]#{session_name}:#{window_index}#{window_flags}#[default] ",
    "#[dim]#{pane_current_command}#[default] ",
    "#[dim]#{?#{!=:#{pane_title},#{host_short}},#{pane_title},}#[default]",
    ",",
    "#{session_name} ",
    "#[dim]#{session_windows} windows#[default] ",
    "#{?session_attached,attached,#[dim]detached#[default]} ",
    "#[dim]#{window_name}#[default]",
    "}"
);

pub static WINDOW_SWITCH_MODE: WindowMode = WindowMode {
    name: "switch-mode",
    flags: WindowModeFlags::empty(),
    default_format: Some(WINDOW_SWITCH_DEFAULT_FORMAT),

    init: window_switch_init,
    free: window_switch_free,
    resize: window_switch_resize,
    key: Some(window_switch_key),
    update: None,
    style_changed: None,
    key_table: None,
    command: None,
    formats: None,
};

/// The mode's data (`window_switch_modedata`).
struct SwitchData {
    wp: PaneId,
    screen: Screen,
    /// -1 without -Z, otherwise whether the window was zoomed already.
    zoomed: i32,
    format: CString,
    command: CString,
    list: Switch,
    prompt: Prompt,
    /// The target, for expanding the prompt.
    state: CmdFindState,
}

/// The mode's data.
///
/// # Safety
/// `wme` must be a switch-mode entry whose init has run.
unsafe fn switch_data<'a>(wme: NonNull<WindowModeEntry>) -> &'a mut SwitchData {
    unsafe { &mut *(*wme.as_ptr()).data.cast::<SwitchData>() }
}

/// Matches `filter` against `text` drawn `sx` wide, parsing its styles
/// one on top of the last.
fn switch_match(filter: &[u8], text: &[u8], sx: u32) -> Option<FuzzyMatch> {
    let mut sy = Style::new(&GRID_DEFAULT_CELL);
    let parse_style = |inner: &[u8]| {
        if inner.contains(&0) {
            return None;
        }
        style_parse(&mut sy, &GRID_DEFAULT_CELL, inner).ok()?;
        Some(sy.align)
    };
    crate::fuzzy::fuzzy_match(filter, text, sx, parse_style)
}

/// The format expanded for session `s` and winlink `wl`, with no client
/// (`window_switch_add_session` and `window_switch_add_window`).
///
/// # Safety
/// `s` must be a valid session and `format` hold no NUL.
unsafe fn switch_expand(format: &CStr, s: *mut Session, wl: Option<WinlinkId>) -> Vec<u8> {
    unsafe {
        let ft = format_create(null_mut(), null_mut(), FORMAT_NONE, FormatFlags::empty());
        format_defaults(ft, null_mut(), NonNull::new(s), wl, None);
        let expanded = format_expand(ft, format.as_ptr().cast());
        format_free(ft);
        expanded.to_bytes().to_vec()
    }
}

/// Collects the items again and keeps those that match the filter
/// (`window_switch_build`).
///
/// # Safety
/// The session registry must hold valid sessions.
unsafe fn switch_build(data: &mut SwitchData) {
    unsafe {
        let sort_crit = SortCriteria {
            order: Some(SortOrder::Name),
            reversed: false,
            order_seq: &[],
        };
        let items: Vec<_> = match data.list.kind {
            Kind::Session => sort_get_sessions(&sort_crit)
                .into_iter()
                .map(|s| (SessionId((*s).id), None, switch_expand(&data.format, s, None)))
                .collect(),
            Kind::Window => sort_get_winlinks(&sort_crit)
                .into_iter()
                .filter_map(|wl| {
                    let s = session_from_id(wl.session)?;
                    Some((wl.session, Some(wl.idx), switch_expand(&data.format, s, Some(wl.id))))
                })
                .collect(),
        };
        let sx = screen_size_x(&data.screen);
        data.list.build(items, |filter, text| switch_match(filter, text, sx));
    }
}

/// Fires the prompt's callback for each of `fires`: an update of the
/// input sets the filter and builds the list from the top
/// (`window_switch_prompt_callback`), which always keeps the prompt.
///
/// # Safety
/// As [`switch_build`].
unsafe fn switch_fire(data: &mut SwitchData, fires: Vec<Fire>, mut result: KeyResult) -> KeyResult {
    unsafe {
        for fire in fires {
            if fire.kind == KeyResult::Handled {
                data.list.filter = filter_from_answer(answer_text(&fire));
                switch_build(data);
                data.list.current = 0;
                data.list.offset = 0;
            }
            result = data.prompt.fired(&fire, CallbackResult::Continue, result);
        }
        result
    }
}

/// Gives what a prompt key did to the callbacks and the history and
/// returns its result.
///
/// # Safety
/// As [`switch_build`].
unsafe fn switch_prompt_outcome(data: &mut SwitchData, out: KeyOutcome) -> (KeyResult, bool) {
    unsafe {
        if let Some((ty, line)) = &out.history {
            prompt_history_add(*ty, line);
        }
        (switch_fire(data, out.fires, out.result), out.redraw)
    }
}

/// Draws the matches, the current one in mode-style and the matched
/// characters in switch-mode-match-style, and the prompt on the last
/// line (`window_switch_draw_screen`).
///
/// # Safety
/// The mode's pane must be live.
unsafe fn switch_draw(data: &mut SwitchData) {
    unsafe {
        let wp = pane_ptr_from_id(Some(data.wp));
        let oo = (*wp).options;
        let s = &raw mut data.screen;
        let (sx, sy) = (screen_size_x(s), screen_size_y(s));

        let mut ctx = ScreenWriteCtx::new();
        screen_write_start(&raw mut ctx, s);
        screen_write_clearscreen(&raw mut ctx, 8);
        if sy <= 1 {
            screen_write_stop(&raw mut ctx);
            return;
        }

        let mut mgc = GRID_DEFAULT_CELL;
        style_apply(&mut mgc, oo, "switch-mode-match-style", null_mut());
        let mut sgc = GRID_DEFAULT_CELL;
        style_apply(&mut sgc, oo, "mode-style", null_mut());

        for i in 0..self::state::visible(sy) {
            let idx = data.list.offset + i;
            let Some(item) = data.list.get(idx) else { break };

            screen_write_cursormove(&raw mut ctx, 0, i as i32, 0);
            if idx != data.list.current {
                format_draw(&raw mut ctx, &GRID_DEFAULT_CELL, sx, &item.text, null_mut(), 0);
            } else {
                screen_write_clearendofline(&raw mut ctx, sgc.bg.raw() as u32);
                format_draw(&raw mut ctx, &sgc, sx, &item.text, null_mut(), 0);
            }

            let Some(columns) = &item.columns else { continue };
            for j in 0..sx {
                if !columns.bit_test(j) {
                    continue;
                }
                let mut gc = (*s).grid.get_cell(j, i);
                gc.attr = mgc.attr;
                gc.fg = mgc.fg;
                gc.bg = mgc.bg;
                screen_write_cursormove(&raw mut ctx, j as i32, i as i32, 0);
                screen_write_cell(&raw mut ctx, &gc);
            }
        }

        (*s).mode |= ModeFlag::MODE_CURSOR;
        let cx = prompt_draw(&raw const data.prompt, &raw mut data.state, &raw mut ctx, 0, sx, sy - 1);
        screen_write_cursormove(&raw mut ctx, cx as i32, (sy - 1) as i32, 0);
        screen_write_stop(&raw mut ctx);
    }
}

/// Draws the mode and has the pane drawn.
///
/// # Safety
/// The mode's pane must be live.
unsafe fn switch_redraw(data: &mut SwitchData) {
    unsafe {
        switch_draw(data);
        (*pane_ptr_from_id(Some(data.wp))).flags |= WindowPaneFlags::PANE_REDRAW;
    }
}

/// Starts the mode on the pane (`window_switch_init`).
unsafe fn window_switch_init(wme: NonNull<WindowModeEntry>, fs: *mut CmdFindState, args: Option<&Args>) -> *mut Screen {
    unsafe {
        let wp = pane_ptr_from_id((*wme.as_ptr()).wp);
        let has = |flag| args.is_some_and(|a| args_has(a, flag));
        let kind = if has('w') { Kind::Window } else { Kind::Session };

        let s = if fs.is_null() {
            null_mut()
        } else {
            (*fs).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut())
        };
        let flags = PromptFlags::PROMPT_INCREMENTAL
            | PromptFlags::PROMPT_NOFORMAT
            | PromptFlags::PROMPT_ISMODE
            | PromptFlags::PROMPT_EDITARROWS;
        let setup = prompt_setup(s, fs, c!("(search) "), c!(""), PromptType::Search, flags);
        let mut prompt = Prompt::new(setup);
        prompt.update(b"(search) ".to_vec(), b"");

        let base = &raw const (*wp).term.base;
        let data = Box::new(SwitchData {
            wp: PaneId((*wp).id),
            screen: Screen::new(screen_size_x(base), screen_size_y(base), 0),
            zoomed: -1,
            format: mode_tree_arg(args, 'F', WINDOW_SWITCH_DEFAULT_FORMAT),
            command: mode_tree_template(args, WINDOW_SWITCH_DEFAULT_COMMAND),
            list: Switch::new(kind),
            prompt,
            state: if fs.is_null() { CmdFindState::default() } else { *fs },
        });

        // The data is the entry's before the zoom, which may resize the
        // mode. From here on it is reached through the pointer only.
        let data = Box::into_raw(data);
        (*wme.as_ptr()).data = data.cast();

        if has('Z') {
            let w = window_pane_window(wp);
            (*data).zoomed = i32::from((*w).state.zoomed);
            if (*data).zoomed == 0 && window_zoom(wp) == 0 {
                server_redraw_window(w);
            }
        }

        switch_build(&mut *data);
        if let Some(fire) = (*data).prompt.incremental_start() {
            switch_fire(&mut *data, vec![fire], KeyResult::Handled);
        }
        switch_draw(&mut *data);
        &raw mut (*data).screen
    }
}

/// Ends the mode, unzooming the window if the mode zoomed it
/// (`window_switch_free`).
unsafe fn window_switch_free(wme: NonNull<WindowModeEntry>) {
    unsafe {
        let data = Box::from_raw((*wme.as_ptr()).data.cast::<SwitchData>());
        (*wme.as_ptr()).data = null_mut();
        if data.zoomed == 0 {
            server_unzoom_window(window_pane_window(pane_ptr_from_id((*wme.as_ptr()).wp)));
        }
        drop(data);
    }
}

/// The pane's size changed: the list is built and drawn again
/// (`window_switch_resize`).
unsafe fn window_switch_resize(wme: NonNull<WindowModeEntry>, sx: u32, sy: u32) {
    unsafe {
        let data = switch_data(wme);
        screen_resize(&mut data.screen, sx, sy, 0);
        switch_build(data);
        data.list.set_current(data.list.current, sy);
        switch_draw(data);
    }
}

/// Runs the command for the current item in client `c`'s queue, its
/// %% the session (`=name:`) or window (`=name:index.`). False when
/// nothing matches or the item has gone (`window_switch_run_command`).
///
/// # Safety
/// `c` must be null or a valid client.
unsafe fn switch_run_command(data: &SwitchData, c: *mut Client) -> bool {
    unsafe {
        let Some(item) = data.list.selected() else {
            return false;
        };
        let Some(s) = session_from_id(item.session) else {
            return false;
        };
        let mut fs = CmdFindState::default();
        cmd_find_clear_state(&raw mut fs, CmdFindFlags::empty());
        let target = match item.winlink {
            None => {
                cmd_find_from_session(&raw mut fs, s, CmdFindFlags::empty());
                format!("={}:", (*s).name)
            }
            Some(idx) => {
                let Some(wl) = winlink_find_by_index(item.session, idx) else {
                    return false;
                };
                cmd_find_from_winlink(&raw mut fs, wl, CmdFindFlags::empty());
                format!("={}:{}.", (*s).name, wl.idx)
            }
        };
        mode_tree_run_command(c, &raw mut fs, data.command.as_ptr().cast(), Some(&target));
        true
    }
}

/// A key or the mouse (`window_switch_key`).
unsafe fn window_switch_key(
    wme: NonNull<WindowModeEntry>,
    c: *mut Client,
    _s: *mut Session,
    _wl: Option<WinlinkId>,
    key: KeyCode,
    m: Option<&MouseEvent>,
) {
    unsafe {
        let wp = pane_ptr_from_id((*wme.as_ptr()).wp);
        let data = switch_data(wme);
        let (sx, sy) = (screen_size_x(&data.screen), screen_size_y(&data.screen));

        if KEYC_IS_MOUSE(key) {
            let (mut x, mut y) = (0, 0);
            let Some(m) = m else { return };
            if cmd_mouse_at(wp, m, &raw mut x, &raw mut y, 0) != 0 {
                return;
            }
            let b = m.report.b;
            if sy != 0 && y == sy - 1 && MOUSE_BUTTONS(b) == MOUSE_BUTTON_1 && !MOUSE_DRAG(b) && !MOUSE_RELEASE(b) {
                let pl = prompt_layout(&raw const data.prompt, &raw mut data.state, 0, sx);
                let out = data.prompt.mouse(x, &pl);
                let (result, redraw) = switch_prompt_outcome(data, out);
                if redraw || result == KeyResult::Handled {
                    switch_redraw(data);
                }
                return;
            }
            match key {
                KEYC_WHEELUP_PANE => data.list.wheel(true, sy),
                KEYC_WHEELDOWN_PANE => data.list.wheel(false, sy),
                KEYC_MOUSEDOWN1_PANE | KEYC_DOUBLECLICK1_PANE => {
                    if !data.list.click(y, sy) {
                        return;
                    }
                    if key == KEYC_DOUBLECLICK1_PANE {
                        if switch_run_command(data, c) {
                            window_pane_reset_mode(wp);
                        }
                        return;
                    }
                }
                _ => return,
            }
            switch_redraw(data);
            return;
        }

        let key = match action(key) {
            Action::Run => {
                if switch_run_command(data, c) {
                    window_pane_reset_mode(wp);
                }
                return;
            }
            Action::Leave => {
                window_pane_reset_mode(wp);
                return;
            }
            Action::Key(key) => key,
        };

        let mut env = prompt_env(key);
        let out = data.prompt.key(key, &mut env);
        let (result, redraw) = switch_prompt_outcome(data, out);
        if redraw {
            switch_redraw(data);
        }
        if matches!(result, KeyResult::Handled | KeyResult::NotHandled) {
            return;
        }

        data.list.navigate(key, sy);
        switch_redraw(data);
    }
}
