//! The variables of a mouse event: where it was (`mouse_x`, `mouse_y`,
//! `mouse_pane`), what was under it (`mouse_word`, `mouse_line`,
//! `mouse_hyperlink`) and which status line and range it hit.

use tmux_grid::GridFlag;
use tmux_style::RangeType;

use super::{VarValue, Vars};
use crate::client_mouse::MouseEvent;
use crate::server::client::Client;
use crate::tty::TtyFlags;
use crate::window::WindowPane;

/// The pane the event is in and the position in it, as C's
/// `cmd_mouse_at` (without `last`).
fn position(m: &MouseEvent, wp: &WindowPane) -> Option<(u32, u32)> {
    let x = m.report.x + m.ox;
    let mut y = m.report.y + m.oy;
    if m.statusat == 0 && y >= m.statuslines {
        y -= m.statuslines;
    }
    if !inside(x, wp.xoff, wp.sx) || !inside(y, wp.yoff, wp.sy) {
        return None;
    }
    Some((x.wrapping_sub(wp.xoff as u32), y.wrapping_sub(wp.yoff as u32)))
}

/// The pane under a valid event and the position in it.
fn in_pane<'a>(v: &'a Vars<'_>) -> Option<(&'a WindowPane, u32, u32)> {
    if !v.mouse.valid {
        return None;
    }
    let wp = v.host.mouse_pane(v.mouse)?;
    let (x, y) = position(v.mouse, wp)?;
    Some((wp, x, y))
}

/// The row of the status line the event is on, when it is on one and
/// the client's terminal is running.
fn status_row(m: &MouseEvent, c: Option<&Client>) -> Option<u32> {
    if !c?.tty_flags().intersects(TtyFlags::TTY_STARTED) {
        return None;
    }
    if m.statusat == 0 && m.report.y < m.statuslines {
        Some(m.report.y)
    } else if m.statusat > 0 && m.report.y >= m.statusat as u32 {
        Some(m.report.y - m.statusat as u32)
    } else {
        None
    }
}

/// `mouse_pane`: the pane the event is for.
pub fn pane(v: &Vars<'_>) -> VarValue {
    if !v.mouse.valid {
        return VarValue::None;
    }
    v.host.mouse_pane(v.mouse).map_or(VarValue::None, |wp| format!("%{}", wp.id).into())
}

/// `mouse_x`: the column in the pane, or on the status line.
pub fn x(v: &Vars<'_>) -> VarValue {
    if let Some((_, x, _)) = in_pane(v) {
        return VarValue::number(x);
    }
    if v.mouse.valid && status_row(v.mouse, v.client).is_some() {
        return VarValue::number(v.mouse.report.x);
    }
    VarValue::None
}

/// `mouse_y`: the row in the pane, or of the status line.
pub fn y(v: &Vars<'_>) -> VarValue {
    if let Some((_, _, y)) = in_pane(v) {
        return VarValue::number(y);
    }
    if !v.mouse.valid {
        return VarValue::None;
    }
    status_row(v.mouse, v.client).map_or(VarValue::None, VarValue::number)
}

/// `mouse_word`: the word under the mouse, from copy mode's screen
/// while the pane is in a copy mode.
pub fn word(v: &Vars<'_>) -> VarValue {
    let Some((wp, x, y)) = in_pane(v) else {
        return VarValue::None;
    };
    if !wp.modes.is_empty() {
        return v
            .host
            .copy_mode(wp)
            .map_or(VarValue::None, |m| m.word_at(x, y, &v.host.word_separators()).into());
    }
    let gd = &wp.term.base.grid;
    gd.word_at(x, gd.hsize + y, &v.host.word_separators()).into()
}

/// `mouse_line`: the line under the mouse.
pub fn line(v: &Vars<'_>) -> VarValue {
    let Some((wp, _, y)) = in_pane(v) else {
        return VarValue::None;
    };
    if !wp.modes.is_empty() {
        return v.host.copy_mode(wp).map_or(VarValue::None, |m| m.line_at(y).into());
    }
    let gd = &wp.term.base.grid;
    gd.line_text(gd.hsize + y).into()
}

/// `mouse_hyperlink`: the link of the cell under the mouse.
pub fn hyperlink(v: &Vars<'_>) -> VarValue {
    let Some((wp, x, y)) = in_pane(v) else {
        return VarValue::None;
    };
    let gd = &wp.term.base.grid;
    let gc = gd.get_cell(x, gd.hsize + y);
    if gc.flags.intersects(GridFlag::PADDING) || gc.link == 0 {
        return VarValue::None;
    }
    v.host
        .pane_screen(wp)
        .and_then(|s| v.host.hyperlink(s, gc.link))
        .map_or(VarValue::None, Into::into)
}

/// `mouse_status_line`: the row of the status line the event is on.
pub fn status_line(v: &Vars<'_>) -> VarValue {
    if !v.mouse.valid {
        return VarValue::None;
    }
    status_row(v.mouse, v.client).map_or(VarValue::None, VarValue::number)
}

/// `mouse_status_range`: the kind of range of the status line under
/// the mouse, a user range's text.
pub fn status_range(v: &Vars<'_>) -> VarValue {
    if !v.mouse.valid {
        return VarValue::None;
    }
    let (Some(c), Some(y)) = (v.client, status_row(v.mouse, v.client)) else {
        return VarValue::None;
    };
    let Some(sr) = v.host.status_range(c, v.mouse.report.x, y) else {
        return VarValue::None;
    };
    match sr.kind {
        RangeType::None => VarValue::None,
        RangeType::Left => "left".into(),
        RangeType::Right => "right".into(),
        RangeType::Pane => "pane".into(),
        RangeType::Window => "window".into(),
        RangeType::Session => "session".into(),
        RangeType::User => sr.text().to_vec().into(),
        RangeType::Control => "control".into(),
    }
}

/// Whether `x` is in the `size` columns or rows from `off`, compared as
/// signed numbers as `cmd_mouse_at` does: a floating pane may start left
/// of or above its window.
pub(crate) fn inside(x: u32, off: i32, size: u32) -> bool {
    let x = x as i32;
    x >= off && x < off.wrapping_add(size as i32)
}
