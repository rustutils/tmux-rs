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
//! The adapter between the prompt object ([`crate::prompt`]) and the rest
//! of tmux, shared by every owner of a prompt (the client's status line,
//! a pane, a mode): reading the options a prompt draws with, expanding
//! its message through message-format and its style, drawing it with
//! `screen_write`, and what it reads while it handles a key. This is the part of 3.8's prompt.c that uses formats,
//! styles and screens.

use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use tmux_grid::{GRID_DEFAULT_CELL, GridAttr, GridCell};
use tmux_style::Style;
use tmux_types::Colour;

use crate::cmd::CMD_TABLE;
use crate::cmd::find::{CmdFindState, cmd_find_valid_state};
use crate::format::draw::format_draw;
use crate::format::{
    FormatTree, format_add, format_add_bytes, format_create_defaults, format_create_from_state,
    format_expand_time,
};
use crate::keys::bindings::ModeKey;
use crate::keys::codes::{KEYC_MASK_KEY, KeyCode};
use crate::options::{options_get_number, options_get_string};
use crate::paste::paste_get_top;
use crate::prompt::history::{
    HistoryPositions, PromptType, prompt_history_down, prompt_history_up,
};
use crate::prompt::{Align, Fire, Layout, Prompt, PromptEnv, PromptFlags, PromptLook, PromptSetup};
use crate::screen::writer::{ScreenWriter, WriterSink};
use crate::screen::{ModeFlag, ScreenCursorStyle};
use crate::server::client::ClientId;
use crate::style::{style_apply, style_parse};
use crate::tmux::{GLOBAL_OPTIONS, GLOBAL_S_OPTIONS};
use crate::session::{SessionId, session_options};

/// What a prompt reads from the rest of tmux while it handles a key, see
/// [`PromptEnv`]: the history and paste buffer through their bridges,
/// the command names from the table and the aliases read before the key.
pub struct PromptEnvAdapter {
    /// The command-alias names, read before the key when it is Tab.
    aliases: Vec<String>,
}

impl PromptEnv for PromptEnvAdapter {
    fn history_up(&mut self, ty: PromptType, positions: &mut HistoryPositions) -> Option<Vec<u8>> {
        prompt_history_up(ty, positions)
    }

    fn history_down(&mut self, ty: PromptType, positions: &mut HistoryPositions) -> Vec<u8> {
        prompt_history_down(ty, positions)
    }

    fn paste_top(&mut self) -> Option<Rc<[u8]>> {
        paste_get_top().map(|pb| pb.data().clone())
    }

    fn complete_commands(&mut self, prefix: &[u8]) -> Vec<String> {
        let mut list: Vec<String> = Vec::new();
        let names = CMD_TABLE.iter().map(|e| e.name).chain(self.aliases.iter().map(String::as_str));
        for name in names {
            if name.as_bytes().starts_with(prefix) && !list.iter().any(|l| l == name) {
                list.push(name.to_string());
            }
        }
        list
    }
}

/// The names of the command-alias option (the part before "=").
///
/// # Safety
/// The global options must exist.
unsafe fn prompt_aliases() -> Vec<String> {
    unsafe {
        let Some(o) = (*GLOBAL_OPTIONS).get_only("command-alias") else {
            return Vec::new();
        };
        o.array_items()
            .filter_map(|(_, value)| {
                let value = value.as_string()?.to_string_lossy();
                value.split_once('=').map(|(name, _)| name.to_string())
            })
            .collect()
    }
}

/// The env for handling `key`: the aliases are read only for Tab.
///
/// # Safety
/// The global options must exist.
pub unsafe fn prompt_env(key: KeyCode) -> PromptEnvAdapter {
    unsafe {
        let aliases = if key & KEYC_MASK_KEY == b'\t' as KeyCode {
            prompt_aliases()
        } else {
            Vec::new()
        };
        PromptEnvAdapter { aliases }
    }
}

/// Reads the options a prompt draws with from `s`, or the global session
/// options without a session (3.8's `prompt_set_options`).
///
/// # Safety
/// `s` must be null or a valid session, and the global options must
/// exist.
pub unsafe fn prompt_look(s: Option<SessionId>) -> PromptLook {
    unsafe {
        let oo = session_options(s).unwrap_or(GLOBAL_S_OPTIONS);
        let bytes = |name: &str| options_get_string(oo, name).to_bytes().to_vec();
        let mut style: GridCell = GRID_DEFAULT_CELL;
        style_apply(&mut style, oo, "message-style", None);
        let mut command_style: GridCell = GRID_DEFAULT_CELL;
        style_apply(&mut command_style, oo, "message-command-style", None);
        // The foreground of the colour applied as a style.
        let colour = |name: &str| {
            let mut gc = GRID_DEFAULT_CELL;
            style_apply(&mut gc, oo, name, None);
            gc.fg.raw()
        };
        let cursor_colour = colour("prompt-cursor-colour");
        let command_cursor_colour = colour("prompt-command-cursor-colour");
        PromptLook {
            message_format: bytes("message-format"),
            style,
            style_str: bytes("message-style"),
            command_style,
            command_style_str: bytes("message-command-style"),
            cursor_style: options_get_number(oo, "prompt-cursor-style") as u32,
            command_cursor_style: options_get_number(oo, "prompt-command-cursor-style") as u32,
            cursor_colour,
            command_cursor_colour,
        }
    }
}

/// How a prompt opened by `s` (or with the global options) starts: the
/// input expanded with `fs` unless `PROMPT_NOFORMAT`, the message kept to
/// be expanded when drawn, and the options read (3.8's `prompt_create`).
///
/// # Safety
/// `s` must be null or a valid session, `fs` null or a valid find state.
pub unsafe fn prompt_setup(
    s: Option<SessionId>,
    fs: *mut CmdFindState,
    msg: &[u8],
    input: &[u8],
    ty: PromptType,
    flags: PromptFlags,
) -> PromptSetup {
    unsafe {
        let oo = session_options(s).unwrap_or(GLOBAL_S_OPTIONS);
        let message = msg.to_vec();
        let input = if input.is_empty() || flags.intersects(PromptFlags::PROMPT_NOFORMAT) {
            input.to_vec()
        } else {
            let ft = prompt_state_format_tree(fs);
            format_expand_time(&ft, input)
        };
        let keys = if options_get_number(oo, "status-keys") == ModeKey::Vi as i64 {
            ModeKey::Vi
        } else {
            ModeKey::Emacs
        };
        let separators = options_get_string(oo, "word-separators");
        PromptSetup {
            message,
            input,
            ty,
            flags,
            keys,
            word_separators: separators.to_bytes().to_vec(),
            look: prompt_look(s),
        }
    }
}

/// A format tree for the prompt's target: from `fs` if it is still valid,
/// otherwise the defaults. No client, as in 3.8.
///
/// # Safety
/// `fs` must be null or point to a find state.
unsafe fn prompt_state_format_tree(fs: *mut CmdFindState) -> FormatTree {
    unsafe {
        if !fs.is_null() && cmd_find_valid_state(&*fs) {
            format_create_from_state(null_mut(), None, fs)
        } else {
            format_create_defaults(null_mut(), None, null_mut(), None, null_mut())
        }
    }
}

/// Expands `s` with `ft` into bytes.
///
/// # Safety
/// The tree's entities must be valid.
unsafe fn prompt_expand_bytes(ft: &FormatTree, s: &[u8]) -> Vec<u8> {
    unsafe {
        // As the C string it was, one with a NUL expands to nothing.
        if s.contains(&0) {
            return Vec::new();
        }
        format_expand_time(ft, s)
    }
}

/// The expanded message-format of a prompt and its style (3.8's
/// `prompt_format_tree`, `prompt_expand1` and `prompt_effective_style`).
struct Expanded {
    /// The expanded message-format, as bytes: they need not be UTF-8.
    label: Vec<u8>,
    style: Style,
}

/// Expands the prompt's message and message-format, and its style, with
/// the prompt formats (`prompt_input`, `prompt_flags`, `prompt_type`,
/// `command_prompt` and message).
///
/// # Safety
/// `pr` must be valid for the call and not change during it, `fs` null or
/// a find state.
unsafe fn prompt_expand(pr: *const Prompt, fs: *mut CmdFindState) -> Expanded {
    unsafe {
        let input = (*pr).input();
        let flags = (*pr).flags_string();
        let ty = (*pr).prompt_type().name();
        let command_mode = (*pr).command_mode();
        let (gc, style_str) = {
            let (gc, s) = (*pr).style();
            (*gc, s.to_vec())
        };
        let message = (*pr).message().to_vec();
        let message_format = (*pr).look().message_format.clone();

        let mut ft = prompt_state_format_tree(fs);
        format_add_bytes(&mut ft, b"prompt_input", &input);
        format_add!(&mut ft, "prompt_flags", "{flags}");
        format_add!(&mut ft, "prompt_type", "{ty}");
        format_add!(&mut ft, "command_prompt", "{}", if command_mode { "1" } else { "0" });

        let mut sy = Style::new(&gc);
        if !style_str.is_empty() {
            let expanded = prompt_expand_bytes(&ft, &style_str);
            if style_parse(&mut sy, &GRID_DEFAULT_CELL, &expanded).is_err() {
                sy = Style::new(&gc);
            }
        }

        let message = prompt_expand_bytes(&ft, &message);
        format_add_bytes(&mut ft, b"message", &message);
        let label = prompt_expand_bytes(&ft, &message_format);

        Expanded { label, style: sy }
    }
}

/// How the message style aligns the prompt.
fn prompt_align(sy: &Style) -> Align {
    match sy.align {
        tmux_style::Align::Centre | tmux_style::Align::AbsoluteCentre => Align::Centre,
        tmux_style::Align::Right => Align::Right,
        _ => Align::Left,
    }
}

/// Where the parts of the prompt go in an area of `aw` columns from `ax`
/// (3.8's `prompt_layout`). Mouse handling uses it, drawing uses
/// [`prompt_plan`] and [`prompt_paint`].
///
/// # Safety
/// As [`prompt_expand`].
pub unsafe fn prompt_layout(pr: *const Prompt, fs: *mut CmdFindState, ax: u32, aw: u32) -> Layout {
    unsafe {
        let e = prompt_expand(pr, fs);
        let label_width = if aw == 0 { 0 } else { tmux_format::format_width(&e.label) };
        (*pr).layout(ax, aw, label_width, prompt_align(&e.style))
    }
}

/// A prompt ready to draw: its formats are expanded and its cells laid
/// out, so drawing it reads nothing but this.
pub struct PromptPlan {
    expanded: Expanded,
    layout: Layout,
    input: Vec<tmux_utf8::Utf8Data>,
    completions: Option<Vec<tmux_utf8::Utf8Data>>,
    /// The cursor style and colour, as [`Prompt::cursor`] gives them.
    cursor: (u32, i32),
    ax: u32,
    aw: u32,
}

/// Expands and lays out the prompt for an area of `aw` columns from
/// `ax`, for [`prompt_paint`] to draw.
///
/// # Safety
/// `pr` must be valid for the call and not change during it, `fs` null or
/// a find state.
pub unsafe fn prompt_plan(pr: *const Prompt, fs: *mut CmdFindState, ax: u32, aw: u32) -> PromptPlan {
    // SAFETY: the caller passes a valid prompt and a null or valid find
    // state.
    unsafe {
        let expanded = prompt_expand(pr, fs);
        let label_width = if aw == 0 { 0 } else { tmux_format::format_width(&expanded.label) };
        let layout = (*pr).layout(ax, aw, label_width, prompt_align(&expanded.style));
        let input = (*pr).input_cells(&layout);
        let completions = (*pr).completion_cells(&layout);
        PromptPlan { expanded, layout, input, completions, cursor: (*pr).cursor(), ax, aw }
    }
}

/// Draws a planned prompt on line `py` of the screen of `w` and returns
/// the cursor column. It also sets the screen's default cursor style and
/// colour from the prompt cursor options, so the terminal cursor shows
/// them while the prompt has it.
pub fn prompt_paint<S: WriterSink>(plan: PromptPlan, w: &mut ScreenWriter<'_, S>, py: u32) -> u32 {
    let PromptPlan { expanded: e, layout: pl, input, completions, cursor: (cursor_style, cursor_colour), ax, aw } = plan;
    let s = w.screen_mut();
    s.default_cstyle = ScreenCursorStyle::Default;
    s.default_mode = ModeFlag::empty();
    crate::screen::cursor_style(cursor_style, &mut s.default_cstyle, &mut s.default_mode);
    s.default_ccolour = cursor_colour;
    let mut gc = e.style.cell;

    w.cursor_to(ax, py);
    if e.style.fill != Colour::DEFAULT {
        w.clear_character(aw, e.style.fill.raw() as u32);
    }

    if pl.content_width != 0 {
        w.cursor_to(pl.content_x, py);
        if pl.label_width != 0 {
            format_draw(w, &gc, pl.label_width, &e.label, None, false);
        }
        w.cursor_to(pl.input_x, py);
        for ud in input {
            gc.data = ud;
            w.cell(&gc);
        }
        if let Some(cells) = completions {
            let mut cgc = e.style.cell;
            cgc.attr |= GridAttr::GRID_ATTR_UNDERSCORE;
            w.cursor_to(pl.cursor_x, py);
            for ud in cells {
                cgc.data = ud;
                w.cell(&cgc);
            }
        }
    }
    pl.cursor_x
}

/// The answer a prompt's callback is given: the text as C code reads it
/// (`None` when the prompt was cancelled) and the kind of key.
///
/// The text went through a C string before callbacks were closures, so
/// text with a NUL in it still reads as empty.
pub fn answer_text(fire: &Fire) -> Option<&[u8]> {
    fire.text.as_deref().map(|t| if t.contains(&0) { &[][..] } else { t })
}

/// A prompt held by a pane or a mode, with its owner's callback (3.8's
/// `window_pane_prompt` and `mode_tree_prompt` wrappers). The status line
/// prompt keeps the same in client fields.
///
/// `F` is the owner's callback type: a closure that keeps what it needs
/// (IDs, values) and drops it with the prompt, which is 3.8's free
/// callback.
pub struct OwnedPrompt<F: ?Sized> {
    pub prompt: Prompt,
    /// The target, for expanding the message.
    pub state: CmdFindState,
    /// The client passed to the callback: the one that opened the
    /// prompt, then the one typing during a key and none after it.
    pub client: Option<ClientId>,
    pub ty: PromptType,
    /// Tells two prompts apart, as 3.8 compares their data.
    serial: u64,
    /// The callback, taken out while it runs.
    callback: Option<Box<F>>,
}

/// The serial of the next prompt.
static NEXT_SERIAL: AtomicU64 = AtomicU64::new(1);

impl<F: ?Sized> OwnedPrompt<F> {
    /// A prompt for the client with ID `client` and target `fs` (null for
    /// none) that calls `callback` for each answer.
    ///
    /// # Safety
    /// `fs` must be null or a find state.
    pub unsafe fn new(setup: PromptSetup, client: Option<ClientId>, fs: *mut CmdFindState, callback: Box<F>) -> Self {
        let ty = setup.ty;
        Self {
            prompt: Prompt::new(setup),
            // SAFETY: the caller passes null or a find state.
            state: if fs.is_null() { CmdFindState::default() } else { unsafe { *fs } },
            client,
            ty,
            serial: NEXT_SERIAL.fetch_add(1, Ordering::Relaxed),
            callback: Some(callback),
        }
    }

    /// The prompt's serial, which tells it from a prompt that replaced it.
    pub fn serial(&self) -> u64 {
        self.serial
    }

    /// Takes the callback out to call it, after the reference to the
    /// prompt is gone (the callback may close or replace the prompt).
    /// None while it is already out.
    pub fn take_callback(&mut self) -> Option<Box<F>> {
        self.callback.take()
    }

    /// Puts back the callback [`Self::take_callback`] took out.
    pub fn restore_callback(&mut self, callback: Box<F>) {
        debug_assert!(self.callback.is_none(), "a prompt's callback was put back twice");
        self.callback = Some(callback);
    }
}
