//! The client variables: `#{client_name}`, `#{client_width}` and the
//! rest of 3.8's `client_*` names. They describe the client the format
//! tree was given (`format_defaults`), and are not set without one.

use super::{VarValue, Vars};
use crate::server_client::server_client_get_flags;
use crate::tty::TtyFlags;
use crate::tty_term::{TermFlags, TtyCodeCode, tty_term_number};
use crate::{Client, ClientFlag};

/// A value of the lookup's client.
fn of_client(v: &Vars<'_>, f: impl FnOnce(&Client) -> VarValue) -> VarValue {
    v.client.map_or(VarValue::None, f)
}

/// A value of the lookup's client while its terminal is started.
fn of_started(v: &Vars<'_>, f: impl FnOnce(&Client) -> VarValue) -> VarValue {
    of_client(v, |c| {
        if c.tty_flags().intersects(TtyFlags::TTY_STARTED) {
            f(c)
        } else {
            VarValue::None
        }
    })
}

/// `client_activity`: when the client last pressed a key.
pub fn client_activity(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| VarValue::Time(c.activity_time))
}

/// `client_cell_height`: the height of a character cell in pixels.
pub fn client_cell_height(v: &Vars<'_>) -> VarValue {
    of_started(v, |c| VarValue::number(c.tty_size().ypixel))
}

/// `client_cell_width`: the width of a character cell in pixels.
pub fn client_cell_width(v: &Vars<'_>) -> VarValue {
    of_started(v, |c| VarValue::number(c.tty_size().xpixel))
}

/// `client_colours`: how many colours the terminal has, 16777216 for
/// RGB, 256, or 16, 8 or 2 from its colors capability.
pub fn client_colours(v: &Vars<'_>) -> VarValue {
    of_started(v, |c| {
        let colours = c.with_tty_term(|term| {
            if term.flags.intersects(TermFlags::TERM_RGBCOLOURS) {
                16_777_216
            } else if term.flags.intersects(TermFlags::TERM_256COLOURS) {
                256
            } else {
                match tty_term_number(term, TtyCodeCode::Colors) {
                    ..8 => 2,
                    8..16 => 8,
                    _ => 16,
                }
            }
        });
        VarValue::number(colours)
    })
}

/// `client_control_mode`.
pub fn client_control_mode(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| VarValue::flag(c.flags.intersects(ClientFlag::CONTROL)))
}

/// `client_created`.
pub fn client_created(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| VarValue::Time(c.creation_time))
}

/// `client_discarded`: bytes thrown away because the terminal was too
/// slow.
pub fn client_discarded(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| VarValue::number(c.tty_discarded()))
}

/// `client_flags`: the client's flags by name, as list-clients shows
/// them.
pub fn client_flags(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| server_client_get_flags(c.flags, c.pause_age).into())
}

/// `client_height`.
pub fn client_height(v: &Vars<'_>) -> VarValue {
    of_started(v, |c| VarValue::number(c.tty_size().sy))
}

/// `client_width`. Set also before the terminal starts, as in 3.8.
pub fn client_width(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| VarValue::number(c.tty_size().sx))
}

/// `client_key_table`: the table the next key is looked up in.
pub fn client_key_table(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| c.keys.table.name.clone().into())
}

/// `client_prefix`: whether the client is in another table than its
/// session's key-table.
pub fn client_prefix(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| VarValue::flag(!v.host.client_in_default_table(c)))
}

/// `client_last_session`: the session the client was in before, while
/// it exists.
pub fn client_last_session(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| v.host.client_last_session(c).map_or(VarValue::None, Into::into))
}

/// `client_session`.
pub fn client_session(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| {
        v.host
            .client_session(c)
            .and_then(|s| v.host.session_name(s))
            .map_or(VarValue::None, Into::into)
    })
}

/// `client_name`.
pub fn client_name(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| c.name.clone().into())
}

/// `client_pid`.
pub fn client_pid(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| VarValue::number(c.pid))
}

/// `client_readonly`.
pub fn client_readonly(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| VarValue::flag(c.flags.intersects(ClientFlag::READONLY)))
}

/// `client_utf8`.
pub fn client_utf8(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| VarValue::flag(c.flags.intersects(ClientFlag::UTF8)))
}

/// `client_termfeatures`: the terminal's features by name.
pub fn client_termfeatures(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| c.term_features.names().into())
}

/// `client_termname`: the TERM the client gave.
pub fn client_termname(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| c.term_name.clone().unwrap_or_default().into())
}

/// `client_termtype`: the terminal's own name from its answers.
pub fn client_termtype(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| c.term_type.clone().unwrap_or_default().into())
}

/// `client_theme`: dark or light as the client's terminal reported it,
/// not set before it reports.
pub fn client_theme(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| match c.theme {
        crate::colour::ClientTheme::Dark => "dark".into(),
        crate::colour::ClientTheme::Light => "light".into(),
        crate::colour::ClientTheme::Unknown => VarValue::None,
    })
}

/// `client_tty`.
pub fn client_tty(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| c.ttyname.clone().unwrap_or_default().into())
}

/// `client_uid`: the user ID of the client's process.
pub fn client_uid(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| v.host.client_uid(c).map_or(VarValue::None, VarValue::number))
}

/// `client_user`: the name of that user.
pub fn client_user(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| v.host.client_user(c).map_or(VarValue::None, Into::into))
}

/// `client_written`: bytes written to the terminal.
pub fn client_written(v: &Vars<'_>) -> VarValue {
    of_client(v, |c| VarValue::number(c.tty_written()))
}
