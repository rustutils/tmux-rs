//! The pane variables (`pane_*`): a pane's place in its window, its
//! process, its state and what its program set. The variables of the
//! screen a pane shows (cursor, history, modes) are in
//! [`super::screen_vars`].

use std::os::unix::ffi::OsStrExt as _;

use tmux_types::Colour;

use super::{VarValue, Vars};
use crate::format::FormatType;
use crate::layout::LayoutCellId;
use crate::screen::{EXTENDED_KEY_MODES, ModeFlag, ProgressBarState};
use crate::timestamp::Timestamp;
use crate::window::border::{PaneLines, PaneStatus};
use crate::window::{
    PaneId, Window, WindowModeFlags, WindowPane, WindowPaneFlags, floating_pane_status,
    window_pane_is_floating,
};

/// A value of the lookup's pane.
pub(super) fn of_pane(v: &Vars<'_>, f: impl FnOnce(&WindowPane) -> VarValue) -> VarValue {
    v.pane.map_or(VarValue::None, f)
}

/// A value of the lookup's pane and the window it is in.
fn of_pane_window(v: &Vars<'_>, f: impl FnOnce(&WindowPane, &Window) -> VarValue) -> VarValue {
    match v.pane {
        Some(wp) => {
            let mut f = Some(f);
            let mut value = VarValue::None;
            v.host.with_pane_window(wp, &mut |w| {
                if let Some(f) = f.take() {
                    value = f(wp, w);
                }
            });
            value
        }
        None => VarValue::None,
    }
}

/// Where the pane status lines of window `w` are (pane-border-status).
fn window_status(v: &Vars<'_>, w: &Window) -> PaneStatus {
    let n = v.host.window_option(w, "pane-border-status");
    i32::try_from(n)
        .ok()
        .and_then(|n| PaneStatus::try_from(n).ok())
        .unwrap_or(PaneStatus::Off)
}

/// Where pane `wp`'s status line is: none for a zoomed pane whose mode
/// hides it, its window's for a tiled pane, and a floating pane's own
/// (`window_pane_get_pane_status`).
fn pane_status_of(v: &Vars<'_>, wp: &WindowPane, w: &Window) -> PaneStatus {
    let hides = v
        .host
        .pane_mode(wp)
        .is_some_and(|mode| mode.flags.intersects(WindowModeFlags::HIDE_PANE_STATUS));
    if hides && wp.flags.intersects(WindowPaneFlags::PANE_ZOOMED) {
        return PaneStatus::Off;
    }
    if !window_pane_is_floating(w, PaneId(wp.id)) {
        return window_status(v, w);
    }
    let lines = i32::try_from(v.host.pane_option(wp, "pane-border-lines"))
        .ok()
        .and_then(|n| PaneLines::try_from(n).ok())
        .unwrap_or_default();
    floating_pane_status(lines, v.host.pane_option(wp, "pane-border-status"))
}

/// Whether `wp` is the active pane of `w`.
fn is_active(wp: &WindowPane, w: &Window) -> bool {
    w.state.active == Some(PaneId(wp.id))
}

/// Whether `wp` is the pane of `w` that was active last.
fn is_last(wp: &WindowPane, w: &Window) -> bool {
    w.state.panes.last_active() == Some(PaneId(wp.id))
}

/// `pane_id`: `%` and the number.
pub fn id(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| format!("%{}", wp.id).into())
}

/// `pane_index`: the pane's place in its window, from pane-base-index.
pub fn index(v: &Vars<'_>) -> VarValue {
    of_pane_window(v, |wp, w| {
        let base = u32::try_from(v.host.window_option(w, "pane-base-index")).unwrap_or(0);
        w.state
            .panes
            .index(PaneId(wp.id), base)
            .map_or(VarValue::None, VarValue::number)
    })
}

/// `pane_format`: whether the tree was made for a pane.
pub fn format(v: &Vars<'_>) -> VarValue {
    VarValue::flag(v.kind == FormatType::Pane)
}

/// `pane_width`.
pub fn width(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::number(wp.sx))
}

/// `pane_height`.
pub fn height(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::number(wp.sy))
}

/// `pane_left` and `pane_x`: the pane's first column in the window.
pub fn left(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::number(wp.xoff))
}

/// `pane_top` and `pane_y`: the pane's first line in the window.
pub fn top(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::number(wp.yoff))
}

/// `pane_right`: the pane's last column.
pub fn right(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::number(wp.xoff.wrapping_add(wp.sx as i32).wrapping_sub(1)))
}

/// `pane_bottom`: the pane's last line.
pub fn bottom(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::number(wp.yoff.wrapping_add(wp.sy as i32).wrapping_sub(1)))
}

/// `pane_at_left`.
pub fn at_left(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::flag(wp.xoff == 0))
}

/// `pane_at_right`.
pub fn at_right(v: &Vars<'_>) -> VarValue {
    of_pane_window(v, |wp, w| VarValue::flag(wp.xoff.wrapping_add(wp.sx as i32) == w.state.sx as i32))
}

/// `pane_at_top`: under a pane status line at the top, the first line
/// is the status line's.
pub fn at_top(v: &Vars<'_>) -> VarValue {
    of_pane_window(v, |wp, w| {
        let top = i32::from(pane_status_of(v, wp, w) == PaneStatus::Top);
        VarValue::flag(wp.yoff == top)
    })
}

/// `pane_at_bottom`: over a pane status line at the bottom, the last
/// line is the status line's.
pub fn at_bottom(v: &Vars<'_>) -> VarValue {
    of_pane_window(v, |wp, w| {
        // Signed as in C.
        let sy = w.state.sy as i32;
        let bottom = if pane_status_of(v, wp, w) == PaneStatus::Bottom { sy.wrapping_sub(1) } else { sy };
        VarValue::flag(wp.yoff.wrapping_add(wp.sy as i32) == bottom)
    })
}

/// The layout cell of pane `wp` before a zoom, the saved one when the
/// window is zoomed, and whether it was the saved one.
fn unzoomed_cell(wp: &WindowPane, w: &Window) -> Option<(LayoutCellId, bool)> {
    let layout = &w.state.layout;
    if let Some(saved) = layout.saved_pane_cell(PaneId(wp.id)) {
        return Some((saved, true));
    }
    layout.pane_cell(PaneId(wp.id)).map(|lc| (lc, false))
}

/// `pane_unzoomed_width`: the pane's width as it is without a zoom.
/// Scrollbars are not ported.
pub fn unzoomed_width(v: &Vars<'_>) -> VarValue {
    of_pane_window(v, |wp, w| match unzoomed_cell(wp, w) {
        Some((lc, _)) => w.state.layout.cell(lc).map_or(VarValue::None, |cell| VarValue::number(cell.sx)),
        None => VarValue::None,
    })
}

/// `pane_unzoomed_height`: the pane's height as it is without a zoom,
/// less the line of a pane status line on its edge (the window's for a
/// saved cell, the pane's own otherwise). Floating panes are not ported.
pub fn unzoomed_height(v: &Vars<'_>) -> VarValue {
    of_pane_window(v, |wp, w| {
        let Some((lc, saved)) = unzoomed_cell(wp, w) else {
            return VarValue::None;
        };
        let layout = &w.state.layout;
        let Some(cell) = layout.cell(lc) else {
            return VarValue::None;
        };
        let mut sy = cell.sy;
        let root = layout.saved_root().or(layout.root());
        let status = if saved { window_status(v, w) } else { pane_status_of(v, wp, w) };
        if root.is_some_and(|root| layout.add_horizontal_border(root, lc, status)) && sy > 1 {
            sy -= 1;
        }
        VarValue::number(sy)
    })
}

/// `pane_active`.
pub fn active(v: &Vars<'_>) -> VarValue {
    of_pane_window(v, |wp, w| VarValue::flag(is_active(wp, w)))
}

/// `pane_last`: whether the pane was active before the active one.
pub fn last(v: &Vars<'_>) -> VarValue {
    of_pane_window(v, |wp, w| VarValue::flag(is_last(wp, w)))
}

/// `pane_flags`: `*` for the active pane, `-` for the last one, `Z`
/// when zoomed, `F` when floating, `A` over a zoom, `O` when modal
/// (`window_pane_printable_flags`).
pub fn flags(v: &Vars<'_>) -> VarValue {
    of_pane_window(v, |wp, w| {
        let mut flags = String::new();
        if is_active(wp, w) {
            flags.push('*');
        }
        if is_last(wp, w) {
            flags.push('-');
        }
        if wp.flags.intersects(WindowPaneFlags::PANE_ZOOMED) {
            flags.push('Z');
        }
        if w.state.is_floating(PaneId(wp.id)) {
            flags.push('F');
        }
        if wp.flags.intersects(WindowPaneFlags::PANE_FLOATOVERZOOM) {
            flags.push('A');
        }
        if w.state.modal == Some(PaneId(wp.id)) {
            flags.push('O');
        }
        flags.into()
    })
}

/// `pane_floating_flag`: whether the pane floats.
pub fn floating_flag(v: &Vars<'_>) -> VarValue {
    of_pane_window(v, |wp, w| VarValue::flag(w.state.is_floating(PaneId(wp.id))))
}

/// `pane_modal_flag`: whether the pane is its window's modal pane.
pub fn modal_flag(v: &Vars<'_>) -> VarValue {
    of_pane_window(v, |wp, w| VarValue::flag(w.state.modal == Some(PaneId(wp.id))))
}

/// `pane_z`: where the pane is in its window's stacking order, the
/// floating panes from 0 at the top and the tiled ones under them.
pub fn z(v: &Vars<'_>) -> VarValue {
    of_pane_window(v, |wp, w| w.state.zindex(PaneId(wp.id)).map_or(VarValue::None, |i| i.to_string().into()))
}

/// `pane_zoomed_flag`.
pub fn zoomed_flag(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::flag(wp.flags.intersects(WindowPaneFlags::PANE_ZOOMED)))
}

/// `pane_marked`: whether this is the marked pane.
pub fn marked(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::flag(v.host.marked_pane() == Some(PaneId(wp.id))))
}

/// `pane_marked_set`: whether any pane is marked.
pub fn marked_set(v: &Vars<'_>) -> VarValue {
    of_pane(v, |_| VarValue::flag(v.host.marked_pane().is_some()))
}

/// `pane_input_off`: whether input to the pane is off (select-pane -d).
pub fn input_off(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::flag(wp.flags.intersects(WindowPaneFlags::PANE_INPUTOFF)))
}

/// `pane_unseen_changes`: whether the pane changed while a mode hid it.
pub fn unseen_changes(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::flag(wp.flags.intersects(WindowPaneFlags::PANE_UNSEENCHANGES)))
}

/// `pane_synchronized`: the pane's synchronize-panes.
pub fn synchronized(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::flag(v.host.pane_option(wp, "synchronize-panes") != 0))
}

/// `pane_in_mode`: how many modes the pane is in.
pub fn in_mode(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::number(wp.modes.len()))
}

/// `pane_mode`: the name of the mode the pane is in.
pub fn mode(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| v.host.pane_mode(wp).map_or(VarValue::None, |mode| mode.name.into()))
}

/// `pane_key_mode`: the extended keys mode of the screen the pane shows.
pub fn key_mode(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| {
        let Some(s) = v.host.pane_screen(wp) else {
            return VarValue::None;
        };
        let mode = s.mode & EXTENDED_KEY_MODES;
        if mode == ModeFlag::MODE_KEYS_EXTENDED {
            "Ext 1".into()
        } else if mode == ModeFlag::MODE_KEYS_EXTENDED_2 {
            "Ext 2".into()
        } else {
            "VT10x".into()
        }
    })
}

/// The colours of the pane's default cell: window-active-style's for
/// the active pane where it sets them, window-style's otherwise
/// (`tty_default_colours`).
fn default_colours(v: &Vars<'_>, wp: &WindowPane) -> (Colour, Colour) {
    let (active_style, style) = v.host.pane_styles(wp);
    let mut active = false;
    v.host.with_pane_window(wp, &mut |w| active = is_active(wp, w));
    let pick = |a: Colour, n: Colour| if active && a != Colour::DEFAULT { a } else { n };
    (pick(active_style.fg, style.fg), pick(active_style.bg, style.bg))
}

/// `pane_fg`: the pane's default foreground colour.
pub fn fg(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| default_colours(v, wp).0.name().into_owned().into())
}

/// `pane_bg`: the pane's default background colour.
pub fn bg(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| default_colours(v, wp).1.name().into_owned().into())
}

/// `pane_title`: the title the pane's program set, or the host name.
pub fn title(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| wp.base_screen().title.to_bytes().to_vec().into())
}

/// `pane_path`: the path the pane's program set (OSC 7), empty when it
/// set none.
pub fn path(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| wp.base_screen().path.as_ref().map(|p| p.to_bytes().to_vec()).unwrap_or_default().into())
}

/// `pane_tabs`: the tab stops, joined with commas, nothing when there
/// are none.
pub fn tabs(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| {
        let Some(tabs) = wp.base_screen().tabs.as_ref() else {
            return VarValue::None;
        };
        let tabs = tabs.borrow();
        let stops: Vec<String> = (0..wp.base_screen().grid.sx).filter(|&i| tabs.bit_test(i)).map(|i| i.to_string()).collect();
        if stops.is_empty() {
            return VarValue::None;
        }
        stops.join(",").into()
    })
}

/// `pane_search_string`: the pane's last copy mode search.
pub fn search_string(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| wp.searchstr.clone().unwrap_or_default().into())
}

/// `pane_pb_progress`: the progress a program reported with OSC 9;4,
/// in percent.
pub fn pb_progress(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::number(wp.base_screen().progress_bar.progress))
}

/// `pane_pb_state`: the state of the progress bar a program set with
/// OSC 9;4.
pub fn pb_state(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| {
        match wp.base_screen().progress_bar.state {
            ProgressBarState::Hidden => "hidden",
            ProgressBarState::Normal => "normal",
            ProgressBarState::Error => "error",
            ProgressBarState::Indeterminate => "indeterminate",
            ProgressBarState::Paused => "paused",
        }
        .into()
    })
}

/// `pane_private_modes`: the private modes of the pane's own screen.
pub fn private_modes(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| private_modes_of(wp.base_screen().mode).into())
}

/// The private modes `pane_private_modes` reports, with their DECSET
/// numbers.
const PRIVATE_MODES: &[(ModeFlag, u32)] = &[
    (ModeFlag::MODE_KCURSOR, 1),
    (ModeFlag::MODE_ORIGIN, 6),
    (ModeFlag::MODE_WRAP, 7),
    (ModeFlag::MODE_CURSOR_BLINKING, 12),
    (ModeFlag::MODE_CURSOR, 25),
    (ModeFlag::MODE_MOUSE_STANDARD, 1000),
    (ModeFlag::MODE_MOUSE_BUTTON, 1002),
    (ModeFlag::MODE_MOUSE_ALL, 1003),
    (ModeFlag::MODE_FOCUSON, 1004),
    (ModeFlag::MODE_MOUSE_UTF8, 1005),
    (ModeFlag::MODE_MOUSE_SGR, 1006),
    (ModeFlag::MODE_BRACKETPASTE, 2004),
    (ModeFlag::MODE_SYNC, 2026),
    (ModeFlag::MODE_THEME_UPDATES, 2031),
];

/// The DECSET numbers of the private modes set in `mode`, joined with
/// commas. Cursor blinking counts only when the application set it, not
/// when it comes from the cursor-style option.
pub(super) fn private_modes_of(mode: ModeFlag) -> String {
    PRIVATE_MODES
        .iter()
        .filter(|(flag, _)| mode.contains(*flag))
        .filter(|(flag, _)| *flag != ModeFlag::MODE_CURSOR_BLINKING || mode.contains(ModeFlag::MODE_CURSOR_BLINKING_SET))
        .map(|(_, n)| n.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// `pane_pid`: the pane's process while its terminal is open, nothing
/// once it has exited (3.8).
pub fn pid(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| if wp.fd != -1 { VarValue::number(i64::from(wp.pid)) } else { VarValue::None })
}

/// `pane_tty`: the pane's terminal device.
pub fn tty(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| {
        let end = wp.tty.iter().position(|&b| b == 0).unwrap_or(wp.tty.len());
        wp.tty[..end].to_vec().into()
    })
}

/// `pane_dead`: whether the pane's program is gone and its exit status
/// is in (3.8). A pane made with split-window -I has no program and is
/// not dead.
pub fn dead(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::flag(wp.fd == -1 && wp.flags.intersects(WindowPaneFlags::PANE_STATUSREADY)))
}

/// `pane_dead_signal`: the signal that ended the pane's program.
pub fn dead_signal(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| {
        if wp.flags.intersects(WindowPaneFlags::PANE_STATUSREADY) && libc::WIFSIGNALED(wp.status) {
            VarValue::number(libc::WTERMSIG(wp.status))
        } else {
            VarValue::None
        }
    })
}

/// `pane_dead_status`: the exit status of the pane's program.
pub fn dead_status(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| {
        if wp.flags.intersects(WindowPaneFlags::PANE_STATUSREADY) && libc::WIFEXITED(wp.status) {
            VarValue::number(libc::WEXITSTATUS(wp.status))
        } else {
            VarValue::None
        }
    })
}

/// `pane_dead_time`: when the pane's program ended, set once its status
/// line was drawn.
pub fn dead_time(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| {
        if wp.flags.intersects(WindowPaneFlags::PANE_STATUSDRAWN) {
            VarValue::Time(wp.dead_time)
        } else {
            VarValue::None
        }
    })
}

/// `pane_pipe`: whether pipe-pane runs a command for the pane.
pub fn pipe(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::flag(wp.pipe_fd != -1))
}

/// `pane_pipe_pid`: the pipe-pane process, while there is one.
pub fn pipe_pid(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| if wp.pipe_fd != -1 { VarValue::number(wp.pipe_pid) } else { VarValue::None })
}

/// `pane_start_command`: the pane's command as one line.
pub fn start_command(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| v.host.pane_start_command(wp).into())
}

/// `pane_start_command_list`: the pane's command, each argument quoted
/// for the shell.
pub fn start_command_list(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| {
        let args: Vec<Vec<u8>> = v.host.pane_argv(wp).iter().map(|arg| quote_shell_single(arg)).collect();
        args.join(&b' ').into()
    })
}

/// Quotes `s` for the shell in single quotes, a single quote as `'\''`.
fn quote_shell_single(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() + 2);
    out.push(b'\'');
    for &b in s {
        if b == b'\'' {
            out.extend_from_slice(b"'\\''");
        } else {
            out.push(b);
        }
    }
    out.push(b'\'');
    out
}

/// `pane_start_path`: the directory the pane's program started in.
pub fn start_path(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| wp.cwd.as_deref().map(|p| p.as_os_str().as_bytes().to_vec()).unwrap_or_default().into())
}

/// `pane_current_command`: the program in the foreground of the pane's
/// terminal.
pub fn current_command(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| v.host.pane_current_command(wp).map_or(VarValue::None, Into::into))
}

/// `pane_current_path`: the working directory of the program in the
/// foreground of the pane's terminal.
pub fn current_path(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| v.host.pane_current_path(wp).map_or(VarValue::None, Into::into))
}

/// `pane_output_generation`: changes each time the pane's output is
/// read.
pub fn output_generation(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::number(wp.output_generation))
}

/// A time in seconds as a value, nothing when it is 0 (not set).
fn seconds(t: i64) -> VarValue {
    if t == 0 {
        return VarValue::None;
    }
    VarValue::Time(Timestamp { sec: t, usec: 0 })
}

/// `pane_last_output_time`: when the pane's program last wrote.
pub fn last_output_time(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| seconds(wp.last_output_time))
}

/// `pane_last_prompt_time`: when the pane's shell last showed a prompt
/// (OSC 133 A).
pub fn last_prompt_time(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| seconds(wp.last_prompt_time))
}

/// `pane_command_start_time`: when the last command of the pane's shell
/// started (OSC 133 C).
pub fn command_start_time(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| seconds(wp.cmd_start_time))
}

/// `pane_command_end_time`: when the last command of the pane's shell
/// ended (OSC 133 D).
pub fn command_end_time(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| seconds(wp.cmd_end_time))
}

/// `pane_command_running`: whether a command of the pane's shell runs
/// (between OSC 133 C and D).
pub fn command_running(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| VarValue::flag(wp.flags.intersects(WindowPaneFlags::PANE_CMDRUNNING)))
}

/// `pane_command_duration`: the seconds the last command of the pane's
/// shell took, or has taken so far.
pub fn command_duration(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| {
        if wp.cmd_start_time == 0 {
            return VarValue::None;
        }
        let end = if wp.flags.intersects(WindowPaneFlags::PANE_CMDRUNNING) {
            v.host.now().sec
        } else {
            wp.cmd_end_time
        };
        VarValue::number(end.max(wp.cmd_start_time) - wp.cmd_start_time)
    })
}

/// `pane_command_status`: the exit status of the last command of the
/// pane's shell (OSC 133 D).
pub fn command_status(v: &Vars<'_>) -> VarValue {
    of_pane(v, |wp| if wp.cmd_status != -1 { VarValue::number(wp.cmd_status) } else { VarValue::None })
}
