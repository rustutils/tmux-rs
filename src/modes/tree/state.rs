//! Tree mode without the server: what a line of the mode is, the mode's
//! own flags and target, and what each key and click does
//! (window-tree.c's decisions).
//!
//! The adapter (`mod.rs`) builds the tree from the sessions, draws the
//! previews (placed by [`crate::modes::tree::preview`]), finds the entities of
//! a line, and carries out the [`KeyAction`] that [`Tree::key`] returns
//! for a key.

#![forbid(unsafe_code)]

use std::ffi::CString;

use crate::keys::codes::KeyCode;
use crate::links::WinlinkId;
use crate::modes::tree::preview::Strip;
use crate::prompt::PromptFlags;
use crate::session::SessionId;
use crate::window::PaneId;

/// What a line of the tree is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    None,
    Session,
    Window,
    Pane,
}

/// A line of the tree mode: what it is, its session's ID, its winlink's
/// index (-1 for a session) and its pane's ID (-1 for a session or
/// window). The entities are looked up again when the line is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    pub session: i32,
    pub winlink: i32,
    pub pane: i32,
}

/// The mode tree tag of a session. C uses the addresses of sessions,
/// winlinks and panes, the IDs with the kind above them are as stable,
/// and an entity made at a freed one's address does not take its state.
pub fn session_tag(s: SessionId) -> u64 {
    (1 << 32) | u64::from(s.0)
}

/// The mode tree tag of a winlink, see [`session_tag`].
pub fn winlink_tag(wl: WinlinkId) -> u64 {
    (2 << 32) | u64::from(wl.0)
}

/// The mode tree tag of a pane, see [`session_tag`].
pub fn pane_tag(wp: PaneId) -> u64 {
    (3 << 32) | u64::from(wp.0)
}

/// What a line's entities were found as: its session's name, its
/// winlink's index, and its pane's ID and index in its window (None
/// when the index could not be had). A session line has its current
/// winlink and that window's active pane, a window line the active
/// pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub session: String,
    pub winlink: Option<i32>,
    pub pane: Option<(u32, Option<u32>)>,
}

impl Line {
    /// The target of the line for the mode's command, as 3.8's
    /// `window_tree_get_target` writes it: None for a line whose
    /// entities are gone.
    pub fn target(&self, found: Option<&Found>) -> Option<String> {
        let found = found?;
        match (self.kind, found.winlink, found.pane) {
            (Kind::Session, _, _) => Some(format!("={}:", found.session)),
            (Kind::Window, Some(wl), _) => Some(format!("={}:{}.", found.session, wl)),
            (Kind::Pane, Some(wl), Some((id, _))) => Some(format!("={}:{}.%{}", found.session, wl, id)),
            _ => None,
        }
    }

    /// The question before the line is killed (x), None when there is
    /// nothing to kill.
    pub fn kill_prompt(&self, found: Option<&Found>) -> Option<String> {
        let found = found?;
        match (self.kind, found.winlink, found.pane) {
            (Kind::Session, _, _) => Some(format!("Kill session {}? ", found.session)),
            (Kind::Window, Some(wl), _) => Some(format!("Kill window {wl}? ")),
            (Kind::Pane, _, Some((_, Some(idx)))) => Some(format!("Kill pane {idx}? ")),
            _ => None,
        }
    }
}

/// The target the mode was started for: where it starts in the tree,
/// the session whose group is not squashed to its first session, and
/// where H goes back to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub session: Option<SessionId>,
    pub winlink: Option<WinlinkId>,
    pub pane: Option<PaneId>,
}

/// Where the preview drew its arrows and pictures, for a click on it: the
/// columns of the left and right arrows' lines (-1 without the arrow),
/// and the strip's first and one past last item and their width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Arrows {
    pub left: i32,
    pub right: i32,
    pub start: u32,
    pub end: u32,
    pub each: u32,
}

/// What a click in the preview of the current line does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    /// Nothing: not a press of the first button.
    None,
    /// On the left arrow: as <.
    Left,
    /// On the right arrow: as >.
    Right,
    /// On a picture: expand the line, make the item at this position
    /// of the session's windows or the window's panes current (if there
    /// is one), then choose as Enter. Past the strip's last picture
    /// 3.8's arithmetic can give a position past the end.
    Pick(u32),
}

/// What a key asks the adapter to do, after the mode tree had it. Each
/// but [`KeyAction::Choose`] draws the mode again after.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyAction {
    /// Nothing more.
    None,
    /// H: expand the target's session and window and make its pane
    /// current, or its window when the pane is not in the tree.
    Home,
    /// m: mark the current line's session, window and pane, then build.
    Mark,
    /// M: clear the marked pane, then build.
    ClearMarked,
    /// i: show the preview under this name.
    View(&'static str),
    /// x or X: ask this (with [`Tree::kill_flags`]), then kill the
    /// current line, or every tagged line with `tagged`.
    Kill { prompt: String, tagged: bool },
    /// : ask for a command to run for each tagged line (or the current).
    Command { prompt: String },
    /// Enter: run the mode's command for this target (none when the
    /// line is gone), then leave the mode.
    Choose(Option<String>),
}

/// Tree mode's own state: what it was started with, the flags its keys
/// change and where the preview is. The tree is the adapter's.
#[derive(Clone, Debug)]
pub struct Tree {
    /// The pane the mode is in.
    pub pane: Option<PaneId>,
    /// The template of each line (-F).
    pub format: CString,
    /// The template of each line's key (-K).
    pub key_format: CString,
    /// The command template that Enter runs.
    pub command: CString,
    /// All but one session of each group are left out (no -G).
    pub squash_groups: bool,
    /// The mode's own pane is left out of the tree and previews (-h).
    pub hide_this_pane: bool,
    /// The preview shows the info view (i).
    pub preview_is_info: bool,
    /// -y: the kill prompts take y at once.
    pub accept: bool,
    /// The command typed at the : prompt, while it runs for each line.
    pub entered: Option<CString>,
    /// The target the mode was started for.
    pub target: Target,
    /// What the mode starts on (-s, -w or panes), until the first build
    /// is done: then [`Kind::None`].
    pub start: Kind,
    /// The preview's scroll (< and >).
    pub offset: i32,
    /// Where the preview was drawn.
    pub arrows: Arrows,
}

impl Tree {
    /// The state of a mode in `pane` for `target`, starting on `start`.
    pub fn new(pane: Option<PaneId>, target: Target, start: Kind) -> Self {
        Tree {
            pane,
            format: CString::default(),
            key_format: CString::default(),
            command: CString::default(),
            squash_groups: true,
            hide_this_pane: false,
            preview_is_info: false,
            accept: false,
            entered: None,
            target,
            start,
            offset: 0,
            arrows: Arrows::default(),
        }
    }

    /// The flags of the kill prompts: a single key, taken as it is, and
    /// y at once with -y.
    pub fn kill_flags(&self) -> PromptFlags {
        let flags = PromptFlags::PROMPT_SINGLE | PromptFlags::PROMPT_NOFORMAT;
        if self.accept { flags | PromptFlags::PROMPT_ACCEPT } else { flags }
    }

    /// Whether `pane` is the mode's own pane and left out (-h).
    pub fn hides(&self, pane: PaneId) -> bool {
        self.hide_this_pane && self.pane == Some(pane)
    }

    /// Whether a line of `kind` is built expanded: all are but sessions
    /// when the mode starts on sessions, and windows when it starts on
    /// sessions or windows. Only the first build differs.
    pub fn expanded(&self, kind: Kind) -> bool {
        match kind {
            Kind::Session => self.start != Kind::Session,
            Kind::Window => !matches!(self.start, Kind::Session | Kind::Window),
            _ => true,
        }
    }

    /// The tag of the line the first build makes current: the target's
    /// session, window, or pane (its window when the window has
    /// `one_pane`). None after the first build.
    pub fn start_tag(&self, one_pane: impl FnOnce() -> bool) -> Option<u64> {
        let tag = |id: Option<u64>| Some(id.unwrap_or(0));
        match self.start {
            Kind::None => None,
            Kind::Session => tag(self.target.session.map(session_tag)),
            Kind::Window => tag(self.target.winlink.map(winlink_tag)),
            Kind::Pane if one_pane() => tag(self.target.winlink.map(winlink_tag)),
            Kind::Pane => tag(self.target.pane.map(pane_tag)),
        }
    }

    /// The tags H looks for: the target's session and window to expand,
    /// then the mode's pane to make current, else the target's window.
    pub fn home(&self) -> [u64; 4] {
        let session = self.target.session.map_or(0, session_tag);
        let winlink = self.target.winlink.map_or(0, winlink_tag);
        [session, winlink, self.pane.map_or(0, pane_tag), winlink]
    }

    /// Notes the strip the preview drew at column `cx` in `sx` columns.
    pub fn place(&mut self, strip: &Strip, cx: u32, sx: u32) {
        self.arrows = Arrows {
            left: if strip.left { (cx + 2) as i32 } else { -1 },
            right: if strip.right { (cx + sx - 3) as i32 } else { -1 },
            start: strip.start,
            end: strip.end,
            each: strip.each,
        };
    }

    /// What a press of the first button (`press`) at column `x` of the
    /// preview does (`window_tree_mouse`).
    pub fn click(&self, press: bool, x: u32) -> Click {
        let Arrows {
            left,
            right,
            start,
            end,
            each,
        } = self.arrows;
        if !press {
            return Click::None;
        }
        if left != -1 && x <= left as u32 {
            return Click::Left;
        }
        if right != -1 && x >= right as u32 {
            return Click::Right;
        }
        let x = if left != -1 { x - left as u32 } else { x.saturating_sub(1) };
        let at = if x == 0 || end == 0 || each == 0 {
            0
        } else if start + x / each >= end {
            end - 1
        } else {
            x / each
        };
        Click::Pick(start + at)
    }

    /// The current line changed: the preview's scroll starts again.
    pub fn moved(&mut self) {
        self.offset = 0;
    }

    /// What `key` does on the current line (`window_tree_key` after
    /// `mode_tree_key`): `line` is the line with its entities (None when
    /// they are gone) and `tagged` how many lines are tagged. Keys with
    /// modifiers or outside a byte do nothing, as 3.8 compares the whole
    /// key code.
    pub fn key(&mut self, key: KeyCode, line: &Line, found: Option<&Found>, tagged: u32) -> KeyAction {
        match u8::try_from(key).unwrap_or(0) {
            b'<' => {
                self.offset -= 1;
                KeyAction::None
            }
            b'>' => {
                self.offset += 1;
                KeyAction::None
            }
            b'H' => KeyAction::Home,
            b'm' => KeyAction::Mark,
            b'M' => KeyAction::ClearMarked,
            b'i' => {
                self.preview_is_info = !self.preview_is_info;
                KeyAction::View(if self.preview_is_info { "info" } else { "preview" })
            }
            b'x' => match line.kill_prompt(found) {
                Some(prompt) => KeyAction::Kill { prompt, tagged: false },
                None => KeyAction::None,
            },
            b'X' if tagged != 0 => KeyAction::Kill {
                prompt: format!("Kill {tagged} tagged? "),
                tagged: true,
            },
            b':' => KeyAction::Command {
                prompt: if tagged != 0 {
                    format!("({tagged} tagged) ")
                } else {
                    "(current) ".to_string()
                },
            },
            b'\r' => KeyAction::Choose(line.target(found)),
            _ => KeyAction::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::codes::KEYC_META;

    fn line(kind: Kind) -> Line {
        Line {
            kind,
            session: 1,
            winlink: 2,
            pane: 3,
        }
    }

    fn found(pane_index: Option<u32>) -> Found {
        Found {
            session: "zed".to_string(),
            winlink: Some(2),
            pane: Some((7, pane_index)),
        }
    }

    fn tree() -> Tree {
        Tree::new(
            Some(PaneId(5)),
            Target {
                session: Some(SessionId(1)),
                winlink: Some(WinlinkId(4)),
                pane: Some(PaneId(6)),
            },
            Kind::Pane,
        )
    }

    #[test]
    fn targets_name_the_session_window_and_pane() {
        let f = found(Some(0));
        assert_eq!(line(Kind::Session).target(Some(&f)).as_deref(), Some("=zed:"));
        assert_eq!(line(Kind::Window).target(Some(&f)).as_deref(), Some("=zed:2."));
        assert_eq!(line(Kind::Pane).target(Some(&f)).as_deref(), Some("=zed:2.%7"));
        assert_eq!(line(Kind::Pane).target(None), None);
        assert_eq!(line(Kind::None).target(Some(&f)), None);
    }

    #[test]
    fn kill_prompts_name_what_goes() {
        let f = found(Some(1));
        assert_eq!(line(Kind::Session).kill_prompt(Some(&f)).as_deref(), Some("Kill session zed? "));
        assert_eq!(line(Kind::Window).kill_prompt(Some(&f)).as_deref(), Some("Kill window 2? "));
        assert_eq!(line(Kind::Pane).kill_prompt(Some(&f)).as_deref(), Some("Kill pane 1? "));
        assert_eq!(line(Kind::Pane).kill_prompt(Some(&found(None))), None);
        assert_eq!(line(Kind::Window).kill_prompt(None), None);
    }

    #[test]
    fn keys_ask_before_killing() {
        let mut t = tree();
        let f = found(Some(0));
        let flags = PromptFlags::PROMPT_SINGLE | PromptFlags::PROMPT_NOFORMAT;
        assert!(t.kill_flags() == flags);
        assert_eq!(
            t.key('x' as KeyCode, &line(Kind::Window), Some(&f), 0),
            KeyAction::Kill {
                prompt: "Kill window 2? ".into(),
                tagged: false,
            }
        );
        assert_eq!(t.key('X' as KeyCode, &line(Kind::Window), Some(&f), 0), KeyAction::None);
        t.accept = true;
        assert_eq!(
            t.key('X' as KeyCode, &line(Kind::Window), Some(&f), 3),
            KeyAction::Kill {
                prompt: "Kill 3 tagged? ".into(),
                tagged: true,
            }
        );
        assert!(t.kill_flags() == flags | PromptFlags::PROMPT_ACCEPT);
    }

    #[test]
    fn keys_change_the_view_and_scroll() {
        let mut t = tree();
        let l = line(Kind::Pane);
        assert_eq!(t.key('i' as KeyCode, &l, None, 0), KeyAction::View("info"));
        assert_eq!(t.key('i' as KeyCode, &l, None, 0), KeyAction::View("preview"));
        t.key('<' as KeyCode, &l, None, 0);
        t.key('<' as KeyCode, &l, None, 0);
        t.key('>' as KeyCode, &l, None, 0);
        assert_eq!(t.offset, -1);
        t.moved();
        assert_eq!(t.offset, 0);
        assert_eq!(t.key('i' as KeyCode | KEYC_META, &l, None, 0), KeyAction::None);
        assert_eq!(
            t.key(':' as KeyCode, &l, None, 2),
            KeyAction::Command {
                prompt: "(2 tagged) ".into()
            }
        );
        assert_eq!(
            t.key(':' as KeyCode, &l, None, 0),
            KeyAction::Command {
                prompt: "(current) ".into()
            }
        );
        assert_eq!(t.key('\r' as KeyCode, &l, None, 0), KeyAction::Choose(None));
    }

    #[test]
    fn the_first_build_starts_at_the_target() {
        let mut t = tree();
        assert_eq!(t.start_tag(|| false), Some(pane_tag(PaneId(6))));
        assert_eq!(t.start_tag(|| true), Some(winlink_tag(WinlinkId(4))));
        assert!(t.expanded(Kind::Session) && t.expanded(Kind::Window));
        t.start = Kind::Session;
        assert_eq!(t.start_tag(|| unreachable!()), Some(session_tag(SessionId(1))));
        assert!(!t.expanded(Kind::Session) && !t.expanded(Kind::Window));
        t.start = Kind::Window;
        assert!(t.expanded(Kind::Session) && !t.expanded(Kind::Window));
        t.start = Kind::None;
        assert_eq!(t.start_tag(|| unreachable!()), None);
        assert!(t.expanded(Kind::Window));
    }

    #[test]
    fn clicks_pick_a_picture_or_scroll() {
        let mut t = tree();
        let strip = Strip {
            start: 1,
            end: 4,
            each: 25,
            remaining: 0,
            left: true,
            right: true,
        };
        t.place(&strip, 0, 80);
        assert_eq!(t.arrows.left, 2);
        assert_eq!(t.arrows.right, 77);
        assert_eq!(t.click(false, 10), Click::None);
        assert_eq!(t.click(true, 2), Click::Left);
        assert_eq!(t.click(true, 77), Click::Right);
        assert_eq!(t.click(true, 3), Click::Pick(1));
        assert_eq!(t.click(true, 30), Click::Pick(2));
        assert_eq!(t.click(true, 76), Click::Pick(3));

        let strip = Strip {
            start: 0,
            end: 2,
            each: 40,
            remaining: 0,
            left: false,
            right: false,
        };
        t.place(&strip, 0, 80);
        assert_eq!(t.click(true, 0), Click::Pick(0));
        assert_eq!(t.click(true, 41), Click::Pick(1));
        assert_eq!(t.click(true, 79), Click::Pick(1));

        // In the columns left over after the last picture, 3.8 picks
        // past the strip's end when it does not start at the first.
        let strip = Strip {
            start: 1,
            end: 3,
            each: 25,
            remaining: 20,
            left: true,
            right: false,
        };
        t.place(&strip, 0, 80);
        assert_eq!(t.click(true, 77), Click::Pick(3));
    }
}
