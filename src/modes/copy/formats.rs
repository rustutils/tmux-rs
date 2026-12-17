#![forbid(unsafe_code)]
//! The variables copy mode adds to a format tree for its pane
//! (`window_copy_formats`): the word, line, hyperlink and search match
//! under the cursor. They are worked out only when a format asks for
//! them, as 3.8's callbacks are.

use tmux_grid::GridFlag;

use super::CopyMode;
use crate::format::vars::{VarValue, Vars};

/// A value of the copy mode the lookup's pane is in.
fn of_mode(v: &Vars<'_>, f: impl FnOnce(&CopyMode) -> VarValue) -> VarValue {
    v.pane.and_then(|wp| v.host.copy_mode(wp)).map_or(VarValue::None, f)
}

/// `search_match`: the search match the cursor is on.
pub fn search_match(v: &Vars<'_>) -> VarValue {
    of_mode(v, |m| m.match_at_cursor().map_or(VarValue::None, Into::into))
}

/// `copy_cursor_word`: the word under the cursor.
pub fn cursor_word(v: &Vars<'_>) -> VarValue {
    of_mode(v, |m| m.word_at(m.cx, m.cy, &v.host.word_separators()).into())
}

/// `copy_cursor_line`: the line the cursor is on.
pub fn cursor_line(v: &Vars<'_>) -> VarValue {
    of_mode(v, |m| m.line_at(m.cy).into())
}

/// `copy_cursor_hyperlink`: the URI of the link under the cursor.
pub fn cursor_hyperlink(v: &Vars<'_>) -> VarValue {
    of_mode(v, |m| {
        let gd = &m.screen.grid;
        let gc = gd.get_cell(m.cx, gd.hsize + m.cy);
        if gc.flags.intersects(GridFlag::PADDING) || gc.link == 0 {
            return VarValue::None;
        }
        v.host.hyperlink(&m.screen, gc.link).map_or(VarValue::None, Into::into)
    })
}
