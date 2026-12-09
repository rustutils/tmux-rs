//! The variables of a pane's screens: the cursor, the history, the
//! alternate screen, the scroll region and the modes the pane's program
//! set. Most read the pane's own screen (C's `wp->base`). The cursor's
//! look, bracketed paste and the extended keys read the screen the
//! pane shows now, a mode's while it is in one (C's `wp->screen`).

use super::pane_vars::of_pane;
use super::{VarValue, Vars};
use crate::{ALL_MOUSE_MODES, GridFlag, colour_tostring, mode_flag, screen, screen_cursor_style, window_pane};

/// A value of the screen the lookup's pane shows now.
fn of_shown(v: &Vars<'_>, f: impl FnOnce(&screen) -> VarValue) -> VarValue {
    match v.pane {
        Some(wp) => v.host.pane_screen(wp).map_or(VarValue::None, f),
        None => VarValue::None,
    }
}

/// A value of the lookup's pane's own screen.
fn of_base(v: &Vars<'_>, f: impl FnOnce(&screen) -> VarValue) -> VarValue {
    of_pane(v, |wp: &window_pane| f(&wp.term.base))
}

/// Whether a mode of the pane's own screen is on.
fn base_mode(v: &Vars<'_>, mode: mode_flag) -> VarValue {
    of_base(v, |s| VarValue::flag(s.mode.intersects(mode)))
}

/// Whether a mode of the screen the pane shows is on.
fn shown_mode(v: &Vars<'_>, mode: mode_flag) -> VarValue {
    of_shown(v, |s| VarValue::flag(s.mode.intersects(mode)))
}

/// `cursor_x`.
pub fn cursor_x(v: &Vars<'_>) -> VarValue {
    of_base(v, |s| VarValue::number(s.cx))
}

/// `cursor_y`.
pub fn cursor_y(v: &Vars<'_>) -> VarValue {
    of_base(v, |s| VarValue::number(s.cy))
}

/// `cursor_flag`: whether the cursor is visible.
pub fn cursor_flag(v: &Vars<'_>) -> VarValue {
    base_mode(v, mode_flag::MODE_CURSOR)
}

/// `cursor_character`: the character under the cursor, nothing on the
/// padding after a wide character.
pub fn cursor_character(v: &Vars<'_>) -> VarValue {
    of_base(v, |s| {
        let gc = s.grid.view_get_cell(s.cx, s.cy);
        if gc.flags.intersects(GridFlag::PADDING) {
            return VarValue::None;
        }
        // C prints it with "%.*s", which stops at a zero byte.
        let data = gc.data.initialized_slice();
        let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
        data[..end].to_vec().into()
    })
}

/// `cursor_blinking`.
pub fn cursor_blinking(v: &Vars<'_>) -> VarValue {
    shown_mode(v, mode_flag::MODE_CURSOR_BLINKING)
}

/// `cursor_very_visible`.
pub fn cursor_very_visible(v: &Vars<'_>) -> VarValue {
    shown_mode(v, mode_flag::MODE_CURSOR_VERY_VISIBLE)
}

/// `cursor_colour`: the colour the application set, or the default from
/// the cursor-colour option.
pub fn cursor_colour(v: &Vars<'_>) -> VarValue {
    of_shown(v, |s| {
        let colour = if s.ccolour != -1 { s.ccolour } else { s.default_ccolour };
        colour_tostring(colour).into_owned().into()
    })
}

/// `cursor_shape`.
pub fn cursor_shape(v: &Vars<'_>) -> VarValue {
    of_shown(v, |s| {
        match s.cstyle {
            screen_cursor_style::SCREEN_CURSOR_BLOCK => "block",
            screen_cursor_style::SCREEN_CURSOR_UNDERLINE => "underline",
            screen_cursor_style::SCREEN_CURSOR_BAR => "bar",
            screen_cursor_style::SCREEN_CURSOR_DEFAULT => "default",
        }
        .into()
    })
}

/// `bracket_paste_flag`.
pub fn bracket_paste_flag(v: &Vars<'_>) -> VarValue {
    shown_mode(v, mode_flag::MODE_BRACKETPASTE)
}

/// `synchronized_output_flag`: whether the pane's program has
/// synchronized output on (DECSET 2026).
pub fn synchronized_output_flag(v: &Vars<'_>) -> VarValue {
    base_mode(v, mode_flag::MODE_SYNC)
}

/// `insert_flag`.
pub fn insert_flag(v: &Vars<'_>) -> VarValue {
    base_mode(v, mode_flag::MODE_INSERT)
}

/// `keypad_cursor_flag`.
pub fn keypad_cursor_flag(v: &Vars<'_>) -> VarValue {
    base_mode(v, mode_flag::MODE_KCURSOR)
}

/// `keypad_flag`.
pub fn keypad_flag(v: &Vars<'_>) -> VarValue {
    base_mode(v, mode_flag::MODE_KKEYPAD)
}

/// `origin_flag`.
pub fn origin_flag(v: &Vars<'_>) -> VarValue {
    base_mode(v, mode_flag::MODE_ORIGIN)
}

/// `wrap_flag`.
pub fn wrap_flag(v: &Vars<'_>) -> VarValue {
    base_mode(v, mode_flag::MODE_WRAP)
}

/// `mouse_any_flag`: whether any mouse mode is on.
pub fn mouse_any_flag(v: &Vars<'_>) -> VarValue {
    base_mode(v, ALL_MOUSE_MODES)
}

/// `mouse_all_flag`.
pub fn mouse_all_flag(v: &Vars<'_>) -> VarValue {
    base_mode(v, mode_flag::MODE_MOUSE_ALL)
}

/// `mouse_button_flag`.
pub fn mouse_button_flag(v: &Vars<'_>) -> VarValue {
    base_mode(v, mode_flag::MODE_MOUSE_BUTTON)
}

/// `mouse_sgr_flag`.
pub fn mouse_sgr_flag(v: &Vars<'_>) -> VarValue {
    base_mode(v, mode_flag::MODE_MOUSE_SGR)
}

/// `mouse_standard_flag`.
pub fn mouse_standard_flag(v: &Vars<'_>) -> VarValue {
    base_mode(v, mode_flag::MODE_MOUSE_STANDARD)
}

/// `mouse_utf8_flag`.
pub fn mouse_utf8_flag(v: &Vars<'_>) -> VarValue {
    base_mode(v, mode_flag::MODE_MOUSE_UTF8)
}

/// `scroll_region_upper`.
pub fn scroll_region_upper(v: &Vars<'_>) -> VarValue {
    of_base(v, |s| VarValue::number(s.rupper))
}

/// `scroll_region_lower`.
pub fn scroll_region_lower(v: &Vars<'_>) -> VarValue {
    of_base(v, |s| VarValue::number(s.rlower))
}

/// `alternate_on`: whether the alternate screen is on.
pub fn alternate_on(v: &Vars<'_>) -> VarValue {
    of_base(v, |s| VarValue::flag(s.saved_grid.is_some()))
}

/// `alternate_saved_x`: the cursor column saved for the alternate
/// screen.
pub fn alternate_saved_x(v: &Vars<'_>) -> VarValue {
    of_base(v, |s| VarValue::number(s.saved_cx))
}

/// `alternate_saved_y`: the cursor line saved for the alternate screen.
pub fn alternate_saved_y(v: &Vars<'_>) -> VarValue {
    of_base(v, |s| VarValue::number(s.saved_cy))
}

/// `history_size`: the lines in the history.
pub fn history_size(v: &Vars<'_>) -> VarValue {
    of_base(v, |s| VarValue::number(s.grid.hsize))
}

/// `history_limit`.
pub fn history_limit(v: &Vars<'_>) -> VarValue {
    of_base(v, |s| VarValue::number(s.grid.hlimit))
}

/// `history_added`: lines moved into the history.
pub fn history_added(v: &Vars<'_>) -> VarValue {
    of_base(v, |s| VarValue::number(s.grid.scroll_added))
}

/// `history_collected`: lines dropped from the history at its limit.
pub fn history_collected(v: &Vars<'_>) -> VarValue {
    of_base(v, |s| VarValue::number(s.grid.scroll_collected))
}

/// `history_generation`: changes when the history is cleared or
/// reflowed.
pub fn history_generation(v: &Vars<'_>) -> VarValue {
    of_base(v, |s| VarValue::number(s.grid.scroll_generation))
}

/// Size of C's packed `struct grid_cell_entry`. The history sizes are
/// C's on LP64, so they print what 3.8 prints, not this port's layout.
const C_GRID_CELL_ENTRY_SIZE: usize = 5;
/// Size of C's packed `struct grid_extd_entry`.
const C_GRID_EXTD_ENTRY_SIZE: usize = 23;
/// Size of C's `struct grid_line` on LP64.
const C_GRID_LINE_SIZE: usize = 40;

/// The lines, cells and extended cells of a screen's grid, history
/// included.
fn grid_counts(s: &screen) -> (usize, usize, usize) {
    let lines = s.grid.hsize + s.grid.sy;
    let mut cells = 0;
    let mut extended = 0;
    for i in 0..lines {
        let gl = s.grid.line(i);
        cells += gl.celldata.len();
        extended += gl.extddata.len();
    }
    (lines as usize, cells, extended)
}

/// `history_bytes`: the memory C would use for the grid.
pub fn history_bytes(v: &Vars<'_>) -> VarValue {
    of_base(v, |s| {
        let (lines, cells, extended) = grid_counts(s);
        VarValue::number(lines * C_GRID_LINE_SIZE + cells * C_GRID_CELL_ENTRY_SIZE + extended * C_GRID_EXTD_ENTRY_SIZE)
    })
}

/// `history_all_bytes`: lines, cells and extended cells of the grid,
/// each with the memory C would use for them.
pub fn history_all_bytes(v: &Vars<'_>) -> VarValue {
    of_base(v, |s| {
        let (lines, cells, extended) = grid_counts(s);
        format!(
            "{lines},{},{cells},{},{extended},{}",
            lines * C_GRID_LINE_SIZE,
            cells * C_GRID_CELL_ENTRY_SIZE,
            extended * C_GRID_EXTD_ENTRY_SIZE,
        )
        .into()
    })
}
