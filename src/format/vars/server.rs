//! The variables of the server itself: its host, process, user, socket,
//! configuration files and the default formats of the modes.

use super::{VarValue, Vars};
use crate::modes::buffer::WINDOW_BUFFER_MODE;
use crate::modes::client::WINDOW_CLIENT_MODE;
use crate::modes::tree::WINDOW_TREE_MODE;

/// `host`: the host name, empty when it cannot be read.
pub fn host(v: &Vars<'_>) -> VarValue {
    v.host.host_name().unwrap_or_default().into()
}

/// `host_short`: the host name up to its first dot.
pub fn host_short(v: &Vars<'_>) -> VarValue {
    let mut name = v.host.host_name().unwrap_or_default();
    if let Some(dot) = name.iter().position(|&b| b == b'.') {
        name.truncate(dot);
    }
    name.into()
}

/// `pid`: the server's process.
pub fn pid(v: &Vars<'_>) -> VarValue {
    VarValue::number(v.host.pid())
}

/// `uid`: the server's user ID.
pub fn uid(v: &Vars<'_>) -> VarValue {
    VarValue::number(v.host.uid())
}

/// `user`: the server's user name, nothing when it cannot be looked up.
pub fn user(v: &Vars<'_>) -> VarValue {
    v.host.user().map_or(VarValue::None, Into::into)
}

/// `socket_path`.
pub fn socket_path(v: &Vars<'_>) -> VarValue {
    v.host.socket_path().into()
}

/// `version`.
pub fn version(v: &Vars<'_>) -> VarValue {
    v.host.version().into()
}

/// `start_time`: when the server started.
pub fn start_time(v: &Vars<'_>) -> VarValue {
    VarValue::Time(v.host.start_time())
}

/// `config_files`: the files loaded at start, separated by commas.
pub fn config_files(v: &Vars<'_>) -> VarValue {
    v.host.config_files().join(&b',').into()
}

/// `next_session_id`: the ID the next session gets.
pub fn next_session_id(v: &Vars<'_>) -> VarValue {
    format!("${}", v.host.next_session_id()).into()
}

/// `server_sessions`: how many sessions there are.
pub fn server_sessions(v: &Vars<'_>) -> VarValue {
    VarValue::number(v.host.session_count())
}

/// `sixel_support`: whether this build draws sixel images.
pub fn sixel_support(_v: &Vars<'_>) -> VarValue {
    VarValue::flag(cfg!(feature = "sixel"))
}

/// `buffer_mode_format`: the buffer mode's default line format.
pub fn buffer_mode_format(_v: &Vars<'_>) -> VarValue {
    WINDOW_BUFFER_MODE.default_format.unwrap_or_default().into()
}

/// `client_mode_format`: the client mode's default line format.
pub fn client_mode_format(_v: &Vars<'_>) -> VarValue {
    WINDOW_CLIENT_MODE.default_format.unwrap_or_default().into()
}

/// `tree_mode_format`: the tree mode's default line format.
pub fn tree_mode_format(_v: &Vars<'_>) -> VarValue {
    WINDOW_TREE_MODE.default_format.unwrap_or_default().into()
}
