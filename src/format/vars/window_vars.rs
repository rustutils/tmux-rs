//! The window and winlink variables. A window variable reads the
//! window of the lookup, a winlink variable its place in a session
//! (`window_index`, the flags, the session's stack).

use super::{VarValue, Vars};
use crate::layout::{layout_dump, layout_old_format};
use crate::links::{Winlink, WinlinkFlags};
use crate::window::size::WindowSizeOption;
use crate::window::{Window, WindowId, window_count_panes};

/// A value of the lookup's window.
fn of_window(v: &Vars<'_>, f: impl FnOnce(&Window) -> VarValue) -> VarValue {
    v.window.map_or(VarValue::None, f)
}

/// A value of the lookup's winlink.
fn of_winlink(v: &Vars<'_>, f: impl FnOnce(Winlink) -> VarValue) -> VarValue {
    v.winlink.map_or(VarValue::None, f)
}

/// `window_id`: `@` and the number.
pub fn id(v: &Vars<'_>) -> VarValue {
    of_window(v, |w| format!("@{}", w.id).into())
}

/// `window_name`.
pub fn name(v: &Vars<'_>) -> VarValue {
    of_window(v, |w| w.name.clone().unwrap_or_default().into())
}

/// `window_width`.
pub fn width(v: &Vars<'_>) -> VarValue {
    of_window(v, |w| VarValue::number(w.state.sx))
}

/// `window_height`.
pub fn height(v: &Vars<'_>) -> VarValue {
    of_window(v, |w| VarValue::number(w.state.sy))
}

/// `window_cell_width`: the width of a cell in pixels.
pub fn cell_width(v: &Vars<'_>) -> VarValue {
    of_window(v, |w| VarValue::number(w.state.xpixel))
}

/// `window_cell_height`: the height of a cell in pixels.
pub fn cell_height(v: &Vars<'_>) -> VarValue {
    of_window(v, |w| VarValue::number(w.state.ypixel))
}

/// `window_activity`: when the window last had activity.
pub fn activity(v: &Vars<'_>) -> VarValue {
    of_window(v, |w| VarValue::Time(w.activity_time))
}

/// `window_panes`: how many panes it has.
pub fn panes(v: &Vars<'_>) -> VarValue {
    of_window(v, |w| VarValue::number(window_count_panes(w)))
}

/// `window_modal_pane`: the window's modal pane, as `%id`.
pub fn modal_pane(v: &Vars<'_>) -> VarValue {
    of_window(v, |w| w.state.modal.map_or(VarValue::None, |m| format!("%{}", m.0).into()))
}

/// `window_zoomed_flag`.
pub fn zoomed_flag(v: &Vars<'_>) -> VarValue {
    of_window(v, |w| VarValue::flag(w.state.zoomed))
}

/// `window_format`: whether the tree was made for a window.
pub fn format(v: &Vars<'_>) -> VarValue {
    VarValue::flag(v.kind == crate::format::FormatType::Window)
}

/// The layout under `root` of `w`: JSON, or the old format when the
/// tree was created for a control client that has not asked for
/// new-layouts.
fn dump(v: &Vars<'_>, w: &Window, root: Option<crate::layout::LayoutCellId>) -> VarValue {
    let base = u32::try_from(v.host.window_option(w, "pane-base-index")).unwrap_or(0);
    layout_dump(w, root, base, layout_old_format(v.creator)).map_or(VarValue::None, Into::into)
}

/// `window_layout`: the layout, the one a zoom put aside if there is.
pub fn layout(v: &Vars<'_>) -> VarValue {
    of_window(v, |w| dump(v, w, w.state.layout.saved_root().or(w.state.layout.root())))
}

/// `window_visible_layout`: the layout as it shows now.
pub fn visible_layout(v: &Vars<'_>) -> VarValue {
    of_window(v, |w| dump(v, w, w.state.layout.root()))
}

/// The manual size `size` of the window, empty unless window-size is
/// manual.
fn manual(v: &Vars<'_>, size: impl FnOnce(&Window) -> u32) -> VarValue {
    of_window(v, |w| {
        if v.host.window_option(w, "window-size") != WindowSizeOption::Manual as i64 {
            return "".into();
        }
        VarValue::number(size(w))
    })
}

/// `window_manual_width`.
pub fn manual_width(v: &Vars<'_>) -> VarValue {
    manual(v, |w| w.state.manual_sx)
}

/// `window_manual_height`.
pub fn manual_height(v: &Vars<'_>) -> VarValue {
    manual(v, |w| w.state.manual_sy)
}

/// The client's view of its window: whether the window is bigger than
/// the client, and the offset of the part it shows
/// (`tty_window_offset`).
fn view(v: &Vars<'_>) -> Option<(bool, u32, u32)> {
    let view = v.client?.view;
    Some((view.bigger, view.ox, view.oy))
}

/// `window_bigger`: whether the client's window is bigger than it.
pub fn bigger(v: &Vars<'_>) -> VarValue {
    view(v).map_or(VarValue::None, |(bigger, _, _)| VarValue::flag(bigger))
}

/// `window_offset_x`: the first column the client shows, when the
/// window is bigger.
pub fn offset_x(v: &Vars<'_>) -> VarValue {
    match view(v) {
        Some((true, x, _)) => VarValue::number(x),
        _ => VarValue::None,
    }
}

/// `window_offset_y`: the first row the client shows, when the window
/// is bigger.
pub fn offset_y(v: &Vars<'_>) -> VarValue {
    match view(v) {
        Some((true, _, y)) => VarValue::number(y),
        _ => VarValue::None,
    }
}

/// `window_index`.
pub fn index(v: &Vars<'_>) -> VarValue {
    of_winlink(v, |wl| VarValue::number(wl.idx))
}

/// "1" if the winlink has `flag`.
fn has_flag(v: &Vars<'_>, flag: WinlinkFlags) -> VarValue {
    of_winlink(v, |wl| VarValue::flag(wl.flags.intersects(flag)))
}

/// `window_activity_flag`.
pub fn activity_flag(v: &Vars<'_>) -> VarValue {
    has_flag(v, WinlinkFlags::WINLINK_ACTIVITY)
}

/// `window_bell_flag`.
pub fn bell_flag(v: &Vars<'_>) -> VarValue {
    has_flag(v, WinlinkFlags::WINLINK_BELL)
}

/// `window_silence_flag`.
pub fn silence_flag(v: &Vars<'_>) -> VarValue {
    has_flag(v, WinlinkFlags::WINLINK_SILENCE)
}

/// `window_active`: whether it is its session's current window.
pub fn active(v: &Vars<'_>) -> VarValue {
    of_winlink(v, |wl| VarValue::flag(v.host.session_current(wl.session).map(|c| c.id) == Some(wl.id)))
}

/// `window_last_flag`: whether its session used it before the current
/// one.
pub fn last_flag(v: &Vars<'_>) -> VarValue {
    of_winlink(v, |wl| {
        VarValue::flag(v.host.session_last_windows(wl.session).first().map(|l| l.id) == Some(wl.id))
    })
}

/// `window_start_flag`: whether it has the lowest index.
pub fn start_flag(v: &Vars<'_>) -> VarValue {
    of_winlink(v, |wl| VarValue::flag(v.host.session_windows(wl.session).first().map(|l| l.id) == Some(wl.id)))
}

/// `window_end_flag`: whether it has the highest index.
pub fn end_flag(v: &Vars<'_>) -> VarValue {
    of_winlink(v, |wl| VarValue::flag(v.host.session_windows(wl.session).last().map(|l| l.id) == Some(wl.id)))
}

/// `window_marked_flag`: whether the marked pane is in it.
pub fn marked_flag(v: &Vars<'_>) -> VarValue {
    of_winlink(v, |wl| VarValue::flag(v.host.marked_winlink() == Some(wl.id)))
}

/// `window_stack_index`: its place on its session's stack of windows
/// used before, from 1, or 0 when it is not on it.
pub fn stack_index(v: &Vars<'_>) -> VarValue {
    of_winlink(v, |wl| {
        let place = v.host.session_last_windows(wl.session).iter().position(|l| l.id == wl.id);
        VarValue::number(place.map_or(0, |i| i + 1))
    })
}

/// The flags of a winlink as the status line shows them
/// (`window_printable_flags`): `#` (doubled when `escape`), `!`, `~`
/// for the alerts, `*` current, `-` last, `M` marked, `O` with a modal
/// pane, `Z` zoomed.
fn printable_flags(v: &Vars<'_>, wl: Winlink, escape: bool) -> String {
    let mut flags = String::new();
    if wl.flags.intersects(WinlinkFlags::WINLINK_ACTIVITY) {
        flags.push('#');
        if escape {
            flags.push('#');
        }
    }
    if wl.flags.intersects(WinlinkFlags::WINLINK_BELL) {
        flags.push('!');
    }
    if wl.flags.intersects(WinlinkFlags::WINLINK_SILENCE) {
        flags.push('~');
    }
    if v.host.session_current(wl.session).map(|c| c.id) == Some(wl.id) {
        flags.push('*');
    }
    if v.host.session_last_windows(wl.session).first().map(|l| l.id) == Some(wl.id) {
        flags.push('-');
    }
    if v.host.marked_winlink() == Some(wl.id) {
        flags.push('M');
    }
    if v.host.window_modal(wl.window) {
        flags.push('O');
    }
    if v.host.window_zoomed(wl.window) {
        flags.push('Z');
    }
    flags
}

/// `window_flags`: the flags with `#` doubled for a format.
pub fn flags(v: &Vars<'_>) -> VarValue {
    of_winlink(v, |wl| printable_flags(v, wl, true).into())
}

/// `window_raw_flags`: the flags as they are.
pub fn raw_flags(v: &Vars<'_>) -> VarValue {
    of_winlink(v, |wl| printable_flags(v, wl, false).into())
}

/// `window_linked`: whether the window is linked more than once, in
/// any sessions or groups (3.8 no longer uses the reference count).
pub fn linked(v: &Vars<'_>) -> VarValue {
    of_winlink(v, |wl| VarValue::flag(v.host.window_linked_anywhere(wl.window)))
}

/// `window_linked_sessions`: how many sessions it is in, a group
/// counted once.
pub fn linked_sessions(v: &Vars<'_>) -> VarValue {
    of_winlink(v, |wl| VarValue::number(v.host.window_linked_sessions(wl.window)))
}

/// Items joined with commas, or nothing when there are none.
fn list(items: Vec<Vec<u8>>) -> VarValue {
    if items.is_empty() {
        return VarValue::None;
    }
    items.join(&b',').into()
}

/// `window_linked_sessions_list`: the session of each of its
/// winlinks, in the order they were linked.
pub fn linked_sessions_list(v: &Vars<'_>) -> VarValue {
    of_winlink(v, |wl| {
        list(
            v.host
                .window_winlinks(wl.window)
                .into_iter()
                .map(|l| v.host.session_name(l.session).unwrap_or_default().into_bytes())
                .collect(),
        )
    })
}

/// The winlinks of `w` that are their session's current window.
fn active_in(v: &Vars<'_>, w: WindowId) -> Vec<Winlink> {
    v.host
        .window_winlinks(w)
        .into_iter()
        .filter(|l| v.host.session_current(l.session).map(|c| c.id) == Some(l.id))
        .collect()
}

/// `window_active_sessions`: how many sessions have it as their
/// current window.
pub fn active_sessions(v: &Vars<'_>) -> VarValue {
    of_winlink(v, |wl| VarValue::number(active_in(v, wl.window).len()))
}

/// `window_active_sessions_list`: their names.
pub fn active_sessions_list(v: &Vars<'_>) -> VarValue {
    of_winlink(v, |wl| {
        list(
            active_in(v, wl.window)
                .into_iter()
                .filter_map(|l| v.host.session_name(l.session).map(String::into_bytes))
                .collect(),
        )
    })
}

/// The clients whose session's current window is `w`.
fn clients_on(v: &Vars<'_>, w: WindowId) -> Vec<Vec<u8>> {
    v.host
        .clients()
        .into_iter()
        .filter(|c| {
            c.session
                .and_then(|s| v.host.session_current(s))
                .is_some_and(|cur| cur.window == w)
        })
        .map(|c| c.name)
        .collect()
}

/// `window_active_clients`: how many clients show the window.
pub fn active_clients(v: &Vars<'_>) -> VarValue {
    of_winlink(v, |wl| VarValue::number(clients_on(v, wl.window).len()))
}

/// `window_active_clients_list`: their names.
pub fn active_clients_list(v: &Vars<'_>) -> VarValue {
    of_winlink(v, |wl| list(clients_on(v, wl.window)))
}
