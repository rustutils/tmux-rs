//! The session variables, and the two window indexes that describe a
//! session (`active_window_index`, `last_window_index`).

use super::{VarValue, Vars};
use crate::winlink_flags;

/// The alert flags of a winlink, in the order C prints them.
const ALERTS: [(winlink_flags, char); 3] = [
    (winlink_flags::WINLINK_ACTIVITY, '#'),
    (winlink_flags::WINLINK_BELL, '!'),
    (winlink_flags::WINLINK_SILENCE, '~'),
];

/// Items joined with commas, or nothing when there are none (C's
/// callbacks give NULL for an empty buffer).
fn list(items: Vec<Vec<u8>>) -> VarValue {
    if items.is_empty() {
        return VarValue::None;
    }
    items.join(&b',').into()
}

/// `session_name`.
pub fn name(v: &Vars<'_>) -> VarValue {
    v.session.map_or(VarValue::None, |s| s.name.to_string().into())
}

/// `session_id`: `$` and the number.
pub fn id(v: &Vars<'_>) -> VarValue {
    v.session.map_or(VarValue::None, |s| format!("${}", s.id).into())
}

/// `session_path`: the working directory, as bytes.
pub fn path(v: &Vars<'_>) -> VarValue {
    use std::os::unix::ffi::OsStrExt as _;
    v.session.map_or(VarValue::None, |s| {
        s.cwd.as_deref().map(|p| p.as_os_str().as_bytes().to_vec()).unwrap_or_default().into()
    })
}

/// `session_format`: whether the tree was made for a session.
pub fn format(v: &Vars<'_>) -> VarValue {
    VarValue::flag(v.kind == crate::format_type::FORMAT_TYPE_SESSION)
}

/// `session_activity`.
pub fn activity(v: &Vars<'_>) -> VarValue {
    v.session.map_or(VarValue::None, |s| VarValue::Time(s.activity_time))
}

/// `session_created`.
pub fn created(v: &Vars<'_>) -> VarValue {
    v.session.map_or(VarValue::None, |s| VarValue::Time(s.creation_time))
}

/// `session_last_attached`.
pub fn last_attached(v: &Vars<'_>) -> VarValue {
    v.session.map_or(VarValue::None, |s| VarValue::Time(s.last_attached_time))
}

/// `session_attached`: how many clients are attached.
pub fn attached(v: &Vars<'_>) -> VarValue {
    v.session.map_or(VarValue::None, |s| VarValue::number(s.attached))
}

/// `session_many_attached`: whether more than one client is.
pub fn many_attached(v: &Vars<'_>) -> VarValue {
    v.session.map_or(VarValue::None, |s| VarValue::flag(s.attached > 1))
}

/// `session_attached_list`: the names of the clients attached to it.
pub fn attached_list(v: &Vars<'_>) -> VarValue {
    let Some(s) = v.session else {
        return VarValue::None;
    };
    let sid = s.sid();
    list(
        v.host
            .clients()
            .into_iter()
            .filter(|c| c.session == Some(sid))
            .map(|c| c.name)
            .collect(),
    )
}

/// `session_active`: whether it is the client's session.
pub fn active(v: &Vars<'_>) -> VarValue {
    let (Some(s), Some(c)) = (v.session, v.client) else {
        return VarValue::None;
    };
    VarValue::flag(v.host.client_session(c) == Some(s.sid()))
}

/// `session_marked`: whether the marked pane is in it.
pub fn marked(v: &Vars<'_>) -> VarValue {
    v.session.map_or(VarValue::None, |s| VarValue::flag(v.host.marked_session() == Some(s.sid())))
}

/// `session_windows`: how many windows it has.
pub fn windows(v: &Vars<'_>) -> VarValue {
    v.session.map_or(VarValue::None, |s| VarValue::number(v.host.session_windows(s.sid()).len()))
}

/// `session_stack`: the index of the current window, then those of the
/// windows used before it, most recent first.
pub fn stack(v: &Vars<'_>) -> VarValue {
    let Some(s) = v.session else {
        return VarValue::None;
    };
    let sid = s.sid();
    let current = v.host.session_current(sid);
    let indexes: Vec<String> = current
        .into_iter()
        .chain(v.host.session_last_windows(sid))
        .map(|wl| wl.idx.to_string())
        .collect();
    indexes.join(",").into()
}

/// `active_window_index`: the index of the current window.
pub fn active_window_index(v: &Vars<'_>) -> VarValue {
    let Some(s) = v.session else {
        return VarValue::None;
    };
    v.host.session_current(s.sid()).map_or(VarValue::None, |wl| VarValue::number(wl.idx))
}

/// `last_window_index`: the highest window index.
pub fn last_window_index(v: &Vars<'_>) -> VarValue {
    let Some(s) = v.session else {
        return VarValue::None;
    };
    v.host.session_windows(s.sid()).last().map_or(VarValue::None, |wl| VarValue::number(wl.idx))
}

/// `session_alerts`: each window with an alert, its index followed by
/// `#`, `!` or `~` for activity, bell and silence.
pub fn alerts(v: &Vars<'_>) -> VarValue {
    let Some(s) = v.session else {
        return VarValue::None;
    };
    let mut out = String::new();
    for wl in v.host.session_windows(s.sid()) {
        if !wl.flags.intersects(crate::WINLINK_ALERTFLAGS) {
            continue;
        }
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(&wl.idx.to_string());
        for (flag, c) in ALERTS {
            if wl.flags.intersects(flag) {
                out.push(c);
            }
        }
    }
    out.into()
}

/// `session_alert`: `#`, `!` and `~` for the kinds of alert in any
/// window of the session, each once, in the order the windows first
/// show them.
pub fn alert(v: &Vars<'_>) -> VarValue {
    let Some(s) = v.session else {
        return VarValue::None;
    };
    let mut out = String::new();
    let mut seen = winlink_flags::empty();
    for wl in v.host.session_windows(s.sid()) {
        for (flag, c) in ALERTS {
            if wl.flags.intersects(flag) && !seen.intersects(flag) {
                out.push(c);
                seen |= flag;
            }
        }
    }
    out.into()
}

/// "1" if a window of the session has `flag`, "0" if none has.
fn any_window(v: &Vars<'_>, flag: winlink_flags) -> VarValue {
    let Some(s) = v.session else {
        return VarValue::None;
    };
    VarValue::flag(v.host.session_windows(s.sid()).iter().any(|wl| wl.flags.intersects(flag)))
}

/// `session_activity_flag`.
pub fn activity_flag(v: &Vars<'_>) -> VarValue {
    any_window(v, winlink_flags::WINLINK_ACTIVITY)
}

/// `session_bell_flag`.
pub fn bell_flag(v: &Vars<'_>) -> VarValue {
    any_window(v, winlink_flags::WINLINK_BELL)
}

/// `session_silence_flag`.
pub fn silence_flag(v: &Vars<'_>) -> VarValue {
    any_window(v, winlink_flags::WINLINK_SILENCE)
}

/// `session_grouped`: whether it is in a group.
pub fn grouped(v: &Vars<'_>) -> VarValue {
    v.session.map_or(VarValue::None, |s| VarValue::flag(v.host.session_group(s.sid()).is_some()))
}

/// The session's group, when it has one.
fn group(v: &Vars<'_>) -> Option<super::SessionGroup> {
    v.host.session_group(v.session?.sid())
}

/// `session_group`: the group's name.
pub fn group_name(v: &Vars<'_>) -> VarValue {
    group(v).map_or(VarValue::None, |g| g.name.into())
}

/// `session_group_size`: how many sessions the group has.
pub fn group_size(v: &Vars<'_>) -> VarValue {
    group(v).map_or(VarValue::None, |g| VarValue::number(g.size))
}

/// `session_group_attached`: how many clients the group's sessions
/// have together.
pub fn group_attached(v: &Vars<'_>) -> VarValue {
    group(v).map_or(VarValue::None, |g| VarValue::number(g.attached()))
}

/// `session_group_many_attached`: whether that is more than one.
pub fn group_many_attached(v: &Vars<'_>) -> VarValue {
    group(v).map_or(VarValue::None, |g| VarValue::flag(g.attached() > 1))
}

/// `session_group_list`: the names of the group's sessions.
pub fn group_list(v: &Vars<'_>) -> VarValue {
    group(v).map_or(VarValue::None, |g| {
        list(g.sessions.into_iter().map(|m| m.name.into_bytes()).collect())
    })
}

/// `session_group_attached_list`: the names of the clients attached
/// to any session of the group, in client order.
pub fn group_attached_list(v: &Vars<'_>) -> VarValue {
    let Some(g) = group(v) else {
        return VarValue::None;
    };
    list(
        v.host
            .clients()
            .into_iter()
            .filter(|c| c.session.is_some_and(|sid| g.sessions.iter().any(|m| m.id == sid)))
            .map(|c| c.name)
            .collect(),
    )
}
