//! Client mode without the server: what a line of the mode is, the
//! mode's own flags, what each key does and where the preview puts the
//! client's pane and status line (window-client.c's decisions).
//!
//! The adapter (`mod.rs`) builds the list from the clients, draws the
//! preview, and carries out the [`KeyAction`] that [`Clients::key`]
//! returns for a key.

#![forbid(unsafe_code)]

use std::ffi::CString;

use crate::keys::codes::KeyCode;
use crate::server::client::ClientId;
use crate::window::PaneId;

/// A line of the client list: the client by ID and its terminal's name,
/// copied when the line is built (the Enter command names the client by
/// it, as 3.8's item->ttyname).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub client: ClientId,
    pub ttyname: Option<String>,
}

/// How d, x and z send a client away, and D, X and Z the tagged ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Away {
    /// d: detach it.
    Detach,
    /// x: detach it and kill its parent shell.
    Kill,
    /// z: suspend it.
    Suspend,
}

impl Away {
    /// What `key` does to a client, either case of the letter.
    pub fn of(key: KeyCode) -> Option<Self> {
        match u8::try_from(key).ok()?.to_ascii_lowercase() {
            b'd' => Some(Away::Detach),
            b'x' => Some(Away::Kill),
            b'z' => Some(Away::Suspend),
            _ => None,
        }
    }
}

/// What a key asks the adapter to do, after the mode tree had it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyAction {
    /// Nothing more.
    None,
    /// Do this to the current client, or to every tagged one with
    /// `tagged`, then build the list again.
    Detach { how: Away, tagged: bool },
    /// i: show the preview under this name and build the list again.
    View(&'static str),
    /// Enter: run the mode's command for this terminal (none when the
    /// client had none), then leave the mode.
    Choose(Option<String>),
}

/// Where the preview of a client's screen puts its parts, in rows from
/// the top of the preview (`window_client_draw`): its pane, the line
/// under or over it and the status line's copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The row of the pane's picture, and its rows.
    pub pane_at: u32,
    pub pane_rows: u32,
    /// The row of the line between the pane and the status line.
    pub rule_at: u32,
    /// The row of the status line's copy, and its rows (0 when it does
    /// not fit).
    pub status_at: u32,
    pub status_rows: u32,
}

impl Layout {
    /// The layout in `sy` rows of a client whose status line has
    /// `status_rows` rows, at the top with `status_top`.
    pub fn new(sy: u32, status_rows: u32, status_top: bool) -> Self {
        let lines = if status_rows >= sy { 0 } else { status_rows };
        let at = if status_top { lines } else { 0 };
        Layout {
            pane_at: at,
            pane_rows: sy.saturating_sub(2 + lines),
            rule_at: if at != 0 { 2 } else { sy.saturating_sub(1 + lines) },
            status_at: if at != 0 { 0 } else { sy - lines },
            status_rows: lines,
        }
    }
}

/// Client mode's own state: what it was started with and the flags its
/// keys change. The list is the adapter's.
#[derive(Clone, Debug)]
pub struct Clients {
    /// The pane the mode is in.
    pub pane: Option<PaneId>,
    /// The template of each line (-F).
    pub format: CString,
    /// The template of each line's key (-K).
    pub key_format: CString,
    /// The command template that Enter runs.
    pub command: CString,
    /// The mode's own pane is left out of the preview (-h): the
    /// client's last pane is shown instead, or no pane.
    pub hide_this_pane: bool,
    /// The preview shows the info view (-i, the i key).
    pub preview_is_info: bool,
}

impl Clients {
    /// Whether `pane` is the mode's own pane and left out (-h).
    pub fn hides(&self, pane: PaneId) -> bool {
        self.hide_this_pane && self.pane == Some(pane)
    }

    /// The name of the preview's view.
    pub fn view(&self) -> &'static str {
        if self.preview_is_info { "info" } else { "preview" }
    }

    /// What `key` does on the current line `current`, None when the
    /// list is empty (`window_client_key` after `mode_tree_key`). Keys
    /// with modifiers or outside a byte do nothing, as 3.8 compares the
    /// whole key code.
    pub fn key(&mut self, key: KeyCode, current: Option<&Line>) -> KeyAction {
        let byte = u8::try_from(key).unwrap_or(0);
        if let Some(how) = Away::of(key)
            && (current.is_some() || byte.is_ascii_uppercase())
        {
            return KeyAction::Detach {
                how,
                tagged: byte.is_ascii_uppercase(),
            };
        }
        match byte {
            b'i' => {
                self.preview_is_info = !self.preview_is_info;
                KeyAction::View(self.view())
            }
            b'\r' => KeyAction::Choose(current.and_then(|line| line.ttyname.clone())),
            _ => KeyAction::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::codes::KEYC_META;

    fn clients() -> Clients {
        Clients {
            pane: Some(PaneId(2)),
            format: CString::default(),
            key_format: CString::default(),
            command: CString::default(),
            hide_this_pane: true,
            preview_is_info: false,
        }
    }

    #[test]
    fn keys_detach_kill_and_suspend() {
        let mut m = clients();
        let line = Line {
            client: ClientId(1),
            ttyname: Some("/dev/pts/3".into()),
        };
        let detach = |how, tagged| KeyAction::Detach { how, tagged };
        assert_eq!(m.key('d' as KeyCode, Some(&line)), detach(Away::Detach, false));
        assert_eq!(m.key('X' as KeyCode, Some(&line)), detach(Away::Kill, true));
        assert_eq!(m.key('z' as KeyCode, Some(&line)), detach(Away::Suspend, false));
        assert_eq!(m.key('d' as KeyCode | KEYC_META, Some(&line)), KeyAction::None);
        assert_eq!(m.key('i' as KeyCode, Some(&line)), KeyAction::View("info"));
        assert_eq!(m.key('i' as KeyCode, Some(&line)), KeyAction::View("preview"));
        assert_eq!(m.key('\r' as KeyCode, Some(&line)), KeyAction::Choose(Some("/dev/pts/3".into())));
        assert_eq!(m.key('d' as KeyCode, None), KeyAction::None);
        assert_eq!(m.key('D' as KeyCode, None), detach(Away::Detach, true));
        assert_eq!(m.key('\r' as KeyCode, None), KeyAction::Choose(None));
        assert_eq!(Away::of('Z' as KeyCode), Some(Away::Suspend));
        assert_eq!(Away::of('q' as KeyCode), None);
        assert!(m.hides(PaneId(2)) && !m.hides(PaneId(3)));
    }

    #[test]
    fn the_status_line_goes_where_the_client_has_it() {
        let bottom = Layout::new(10, 1, false);
        assert_eq!(
            bottom,
            Layout {
                pane_at: 0,
                pane_rows: 7,
                rule_at: 8,
                status_at: 9,
                status_rows: 1
            }
        );
        let top = Layout::new(10, 1, true);
        assert_eq!((top.pane_at, top.pane_rows, top.rule_at, top.status_at), (1, 7, 2, 0));
        // A status line as tall as the preview is left out.
        assert_eq!(Layout::new(2, 2, true).status_rows, 0);
    }
}
