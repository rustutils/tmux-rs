// Copyright (c) 2017 Nicholas Marriott <nicholas.marriott@gmail.com>
//
// Permission to use, copy, modify, and distribute this software for any
// purpose with or without fee is hereby granted, provided that the above
// copyright notice and this permission notice appear in all copies.
//
// THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
// WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
// MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
// ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
// WHATSOEVER RESULTING FROM LOSS OF MIND, USE, DATA OR PROFITS, WHETHER
// IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING
// OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

//! Where tree mode's preview puts its pictures, written from 3.8's
//! `window_tree_draw_session` and `window_tree_draw_window`.
//!
//! The preview of a session shows its windows side by side, the preview
//! of a window its panes. Each picture is at least 24 columns wide, so
//! when not all fit the strip shows as many as fit around the current
//! one, moved by the mode's scroll offset (< and >), with an arrow at
//! each side that has more. [`Strip`] is that arithmetic, [`label_at`]
//! the place of a picture's label (`window_tree_draw_label`).
//!
//! The info view (i) shows lines about the item in place of the
//! pictures: [`info_rows`] with the lines of [`info`].

#![forbid(unsafe_code)]

/// The pictures a preview strip shows and their columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Strip {
    /// The first item shown.
    pub start: u32,
    /// One past the last item shown.
    pub end: u32,
    /// The width of each picture with the line after it.
    pub each: u32,
    /// The columns left over, given to the last picture.
    pub remaining: u32,
    /// There are items before the first shown: an arrow on the left.
    pub left: bool,
    /// There are items after the last shown: an arrow on the right.
    pub right: bool,
}

impl Strip {
    /// The strip of `total` items with `current` the current one's
    /// position, in `sx` columns. `offset` is the mode's scroll, which
    /// is first kept between the ends. None when there is nothing to
    /// draw or no column for a picture.
    pub fn new(total: u32, current: u32, sx: u32, offset: &mut i32) -> Option<Self> {
        if total == 0 {
            return None;
        }
        let visible = if sx / total < 24 { (sx / 24).max(1) } else { total };
        debug_assert!(visible <= total);

        let (start, end) = if current < visible {
            (0, visible)
        } else if current >= total - visible {
            (total - visible, total)
        } else {
            let start = current - visible / 2;
            (start, start + visible)
        };

        if *offset < -(start as i32) {
            *offset = -(start as i32);
        }
        if *offset > (total - end) as i32 {
            *offset = (total - end) as i32;
        }
        let start = start.wrapping_add_signed(*offset);
        let end = end.wrapping_add_signed(*offset);

        let mut left = start != 0;
        let mut right = end != total;
        if (left && right && sx <= 6) || ((left || right) && sx <= 3) {
            left = false;
            right = false;
        }
        let room = match (left, right) {
            (true, true) => sx - 6,
            (true, false) | (false, true) => sx - 3,
            (false, false) => sx,
        };
        let each = room / visible;
        if each == 0 {
            return None;
        }
        Some(Self {
            start,
            end,
            each,
            remaining: room - visible * each,
            left,
            right,
        })
    }

    /// The column from the strip's left and the width of the picture of
    /// item `at` (from `start` to `end`). Pictures but the last leave a
    /// column for the line after them.
    pub fn slot(&self, at: u32) -> (u32, u32) {
        debug_assert!((self.start..self.end).contains(&at));
        let i = at - self.start;
        let offset = if self.left { 3 + i * self.each } else { i * self.each };
        let width = if at == self.end - 1 { self.each + self.remaining } else { self.each - 1 };
        (offset, width)
    }
}

/// Where a label `width` columns wide goes in a picture of `sx` by `sy`:
/// the column and row of its text, centred, with its box one row above
/// and two columns to the left. None when the picture is too small for
/// a box. The caller trims a label wider than `sx - 4` first.
pub fn label_at(sx: u32, sy: u32, width: u32) -> Option<(u32, u32)> {
    if sx < 5 || sy < 3 || width == 0 {
        return None;
    }
    debug_assert!(width <= sx - 4);
    Some((sx.saturating_sub(width).div_ceil(2), sy.div_ceil(2)))
}


/// The start of an info line: its key in themelightgrey, padded to 14
/// columns, and a line in tree-mode-border-style.
macro_rules! info_key {
    ($key:literal) => {
        concat!("#[fg=themelightgrey]", $key, "#[#{E:tree-mode-border-style},acs]x#[default] ")
    };
}

/// A flag of an info line, theme green when `cond` is true
/// (`WINDOW_TREE_FLAG`).
macro_rules! info_flag {
    ($label:literal, $cond:literal) => {
        concat!("#{?", $cond, ",#[fg=themegreen],#[fg=themelightgrey]}", $label, "#[default]")
    };
}

/// A terminal feature of a client's info line, theme green when the
/// terminal has it, padded to 15 columns (`WINDOW_CLIENT_FEATURE`).
macro_rules! feature {
    ($f:literal) => {
        concat!("#{?#{I/f:", $f, "},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:", $f, "}}#[default]")
    };
}

/// The info view's lines, formats expanded for the item
/// (`window_tree_*_info_lines`).
pub mod info {
    /// A pane.
    pub const PANE: &[&str] = &[
            concat!(info_key!("Pane          "), "#{pane_index} #[fg=themelightgrey](#{pane_id})#[default]"),
            concat!(info_key!("Title         "), "#{pane_title}"),
            concat!(info_key!("Command       "), "#{pane_current_command} #[fg=themelightgrey](PID #{pane_pid})#[default]"),
            concat!(info_key!("Path          "), "#{pane_current_path}"),
            concat!(info_key!("TTY           "), "#{pane_tty}"),
            concat!(info_key!("Position      "), "#{pane_x},#{pane_y} #{pane_width}x#{pane_height}"),
            concat!(info_key!("Mode          "), "#{?pane_in_mode,#{pane_mode},none}"),
            concat!(
                info_key!("Flags         "),
                info_flag!("active", "pane_active"),
                " ",
                info_flag!("zoomed", "window_zoomed_flag"),
                " ",
                info_flag!("marked", "pane_marked"),
                " ",
                info_flag!("sync", "pane_synchronized"),
                " ",
                info_flag!("dead", "pane_dead"),
                " ",
                info_flag!("piped", "pane_pipe")
            ),
    ];

    /// A window.
    pub const WINDOW: &[&str] = &[
            concat!(info_key!("Window        "), "#{window_index}: #{window_name} #[fg=themelightgrey](#{window_id})#[default]"),
            concat!(info_key!("Size          "), "#{window_width}x#{window_height}"),
            concat!(info_key!("Panes         "), "#{window_panes}"),
            concat!(info_key!("Activity Time "), "#{t:window_activity} #[fg=themelightgrey](#{t/r:window_activity})#[default]"),
            concat!(info_key!("Sessions      "), "#{s/,/ /:window_linked_sessions_list}"),
            concat!(
                info_key!("Flags         "),
                info_flag!("active", "window_active"),
                " ",
                info_flag!("last", "window_last_flag"),
                " ",
                info_flag!("bell", "window_bell_flag"),
                " ",
                info_flag!("activity", "window_activity_flag"),
                " ",
                info_flag!("silence", "window_silence_flag"),
                " ",
                info_flag!("zoomed", "window_zoomed_flag"),
                " ",
                info_flag!("marked", "window_marked_flag")
            ),
    ];

    /// A session.
    pub const SESSION: &[&str] = &[
            concat!(info_key!("Session       "), "#{session_name} #[fg=themelightgrey](#{session_id})#[default]"),
            concat!(info_key!("Created Time  "), "#{t:session_created} #[fg=themelightgrey](#{t/r:session_created})#[default]"),
            concat!(info_key!("Activity Time "), "#{t:session_activity} #[fg=themelightgrey](#{t/r:session_activity})#[default]"),
            concat!(info_key!("Attached Time "), "#{?#{t:session_last_attached},#{t:session_last_attached} #[fg=themelightgrey](#{t/r:session_last_attached})#[default],never}"),
            concat!(info_key!("Clients       "), "#{s/,/ /:session_attached_list}"),
            concat!(info_key!("Windows       "), "#{session_windows}"),
            concat!(info_key!("Path          "), "#{session_path}"),
            concat!(info_key!("Group         "), "#{?session_grouped,#{session_group} (#{session_group_size}),none}"),
            concat!(
                info_key!("Flags         "),
                info_flag!("attached", "session_attached"),
                " ",
                info_flag!("grouped", "session_grouped"),
                " ",
                info_flag!("marked", "session_marked"),
                " ",
                info_flag!("bell", "session_bell_flag"),
                " ",
                info_flag!("activity", "session_activity_flag"),
                " ",
                info_flag!("silence", "session_silence_flag")
            ),
    ];

    /// A client (`window_client_info_lines`): its terminal and the
    /// options that need something of the terminal, red when they are on
    /// but the terminal lacks it.
    pub const CLIENT: &[&str] = &[
            concat!(info_key!("Client Name   "), "#{client_name} #[fg=themelightgrey]#[fg=themelightgrey](PID #{client_pid})#[default]"),
            concat!(info_key!("Session       "), "#{session_name}"),
            concat!(info_key!("Attach Time   "), "#{t:client_created} #[fg=themelightgrey](#{t/r:client_created})#[default]"),
            concat!(info_key!("Activity Time "), "#{t:client_activity} #[fg=themelightgrey](#{t/r:client_activity})#[default]"),
            concat!(info_key!("Terminal Type "), "#{?client_termtype,#{client_termtype},Unknown}"),
            concat!(info_key!("TERM          "), "#{client_termname}"),
            concat!(info_key!("Size          "), "#{client_width}x#{client_height} #[fg=themelightgrey](cell #{client_cell_width}x#{client_cell_height})#[default]"),
            concat!(info_key!("Bytes Written "), "#{client_written} #[fg=themelightgrey](#{client_discarded} discarded)#[default]"),
            concat!(info_key!("Features      "), feature!("256"), " ", feature!("RGB"), " ", feature!("bpaste"), " ", feature!("ccolour")),
            concat!("              #[#{E:tree-mode-border-style},acs]x#[default] ", feature!("clipboard"), " ", feature!("cstyle"), " ", feature!("extkeys"), " ", feature!("focus")),
            concat!("              #[#{E:tree-mode-border-style},acs]x#[default] ", feature!("hyperlinks"), " ", feature!("ignorefkeys"), " ", feature!("margins"), " ", feature!("mouse")),
            concat!("              #[#{E:tree-mode-border-style},acs]x#[default] ", feature!("osc7"), " ", feature!("overline"), " ", feature!("progressbar"), " ", feature!("rectfill")),
            concat!("              #[#{E:tree-mode-border-style},acs]x#[default] ", feature!("sixel"), " ", feature!("strikethrough"), " ", feature!("sync"), " ", feature!("title")),
            concat!("              #[#{E:tree-mode-border-style},acs]x#[default] ", feature!("usstyle"), " ", feature!("utf8")),
            "#[#{E:tree-mode-border-style},acs]qqqqqqqqqqqqqqn#{R:q,#{window_width}}#[default]",
            concat!(info_key!("prefix        "), "#{prefix}"),
            concat!(
                info_key!("mouse         "),
                "#{?mouse,#{?#{I/c:kmous},,#[fg=themered]}on,#[fg=themelightgrey]off} ",
                "#{?#{I/c:kmous},,#[align=right]unavailable: [kmous] missing}"
            ),
            concat!(
                info_key!("set-clipboard "),
                "#{?#{!=:#{set-clipboard},off},#{?#{I/c:Ms},,#[fg=themered]}#{set-clipboard},#[fg=themelightgrey]off} ",
                "#{?#{I/c:Ms},,#[align=right]unavailable: [Ms] #{?clipboard_invalid,invalid,missing}}"
            ),
            concat!(
                info_key!("get-clipboard "),
                "#{?#{!=:#{get-clipboard},off},#{?#{I/c:Ms},,#[fg=themered]}#{get-clipboard},#[fg=themelightgrey]off} ",
                "#{?#{I/c:Ms},,#[align=right]unavailable: [Ms] #{?clipboard_invalid,invalid,missing}}"
            ),
            concat!(
                info_key!("focus-events  "),
                "#{?focus-events,#{?#{I/f:focus},,#[fg=themered]}on,#[fg=themelightgrey]off} ",
                "#{?#{I/f:focus},,#[align=right]unavailable: [Enfcs] or [Dcfcs] missing}"
            ),
            concat!(
                info_key!("extended-keys "),
                "#{?#{!=:#{extended-keys},off},#{?#{I/f:extkeys},,#[fg=themered]}#{extended-keys},#[fg=themelightgrey]off} ",
                "#{?#{I/f:extkeys},,#[align=right]unavailable: [Eneks] or [Dseks] missing}"
            ),
            concat!(info_key!("set-titles    "), "#{?set-titles,on,#[fg=themelightgrey]off}"),
            concat!(info_key!("escape-time   "), "#{escape-time} ms"),
    ];
}

/// What the info view describes: a pane shows its own lines, its
/// window's and its session's, a window its own and its session's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InfoKind {
    Pane,
    Window,
    Session,
}

/// A row of the info view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InfoRow {
    /// A line to expand and draw.
    Line(&'static str),
    /// The rule between two kinds of line, joined to the line after the
    /// keys at column 14.
    Rule,
}

/// The rows of the info view of `kind` in `sy` rows
/// (`window_tree_draw_info`): the sections with a rule between them, cut
/// at `sy`. Below the rows the line after the keys goes on to the
/// bottom.
pub fn info_rows(kind: InfoKind, sy: u32) -> Vec<InfoRow> {
    let sections: &[&[&str]] = match kind {
        InfoKind::Pane => &[info::PANE, info::WINDOW, info::SESSION],
        InfoKind::Window => &[info::WINDOW, info::SESSION],
        InfoKind::Session => &[info::SESSION],
    };
    let mut rows = Vec::new();
    for (j, lines) in sections.iter().enumerate() {
        if j != 0 {
            rows.push(InfoRow::Rule);
        }
        rows.extend(lines.iter().map(|&l| InfoRow::Line(l)));
    }
    rows.truncate(sy as usize);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(total: u32, current: u32, sx: u32, mut offset: i32) -> (Option<Strip>, i32) {
        (Strip::new(total, current, sx, &mut offset), offset)
    }

    #[test]
    fn all_fit_side_by_side() {
        let (s, _) = strip(3, 1, 80, 0);
        let s = s.unwrap();
        assert_eq!((s.start, s.end, s.left, s.right), (0, 3, false, false));
        assert_eq!((s.each, s.remaining), (26, 2));
        assert_eq!(s.slot(0), (0, 25));
        assert_eq!(s.slot(1), (26, 25));
        assert_eq!(s.slot(2), (52, 28));
    }

    #[test]
    fn too_many_show_around_the_current_one_with_arrows() {
        // 80 columns hold three pictures of 24.
        let (s, _) = strip(10, 5, 80, 0);
        let s = s.unwrap();
        assert_eq!((s.start, s.end, s.left, s.right), (4, 7, true, true));
        assert_eq!((s.each, s.remaining), (24, 2));
        assert_eq!(s.slot(4), (3, 23));
        assert_eq!(s.slot(6), (51, 26));
        // At the start and the end there is one arrow.
        let (s, _) = strip(10, 0, 80, 0);
        assert_eq!(s.map(|s| (s.start, s.end, s.left, s.right)), Some((0, 3, false, true)));
        let (s, _) = strip(10, 9, 80, 0);
        assert_eq!(s.map(|s| (s.start, s.end, s.left, s.right)), Some((7, 10, true, false)));
    }

    #[test]
    fn the_offset_moves_the_strip_and_stops_at_the_ends() {
        let (s, offset) = strip(10, 5, 80, 2);
        assert_eq!((s.map(|s| (s.start, s.end)), offset), (Some((6, 9)), 2));
        let (s, offset) = strip(10, 5, 80, 100);
        assert_eq!((s.map(|s| (s.start, s.end)), offset), (Some((7, 10)), 3));
        let (s, offset) = strip(10, 5, 80, -100);
        assert_eq!((s.map(|s| (s.start, s.end)), offset), (Some((0, 3)), -4));
    }

    #[test]
    fn narrow_strips_drop_the_arrows_or_draw_nothing() {
        // One picture with both arrows needs more than 6 columns.
        let (s, _) = strip(3, 1, 6, 0);
        assert_eq!(s.map(|s| (s.left, s.right, s.each)), Some((false, false, 6)));
        let (s, _) = strip(3, 1, 7, 0);
        assert_eq!(s.map(|s| (s.left, s.right, s.each)), Some((true, true, 1)));
        assert_eq!(strip(3, 0, 0, 0).0, None);
        assert_eq!(strip(0, 0, 80, 0).0, None);
    }

    #[test]
    fn labels_are_centred_with_room_for_their_box() {
        assert_eq!(label_at(25, 10, 8), Some((9, 5)));
        assert_eq!(label_at(5, 3, 1), Some((2, 2)));
        assert_eq!(label_at(4, 10, 1), None);
        assert_eq!(label_at(25, 2, 1), None);
        assert_eq!(label_at(25, 10, 0), None);
    }

    #[test]
    fn the_info_lines_of_sessions_windows_and_panes() {
        // Printed from 3.8's window-tree.c.
        let want: &[(&[&str], &[&str])] = &[
        (info::PANE, &[
            "#[fg=themelightgrey]Pane          #[#{E:tree-mode-border-style},acs]x#[default] #{pane_index} #[fg=themelightgrey](#{pane_id})#[default]",
            "#[fg=themelightgrey]Title         #[#{E:tree-mode-border-style},acs]x#[default] #{pane_title}",
            "#[fg=themelightgrey]Command       #[#{E:tree-mode-border-style},acs]x#[default] #{pane_current_command} #[fg=themelightgrey](PID #{pane_pid})#[default]",
            "#[fg=themelightgrey]Path          #[#{E:tree-mode-border-style},acs]x#[default] #{pane_current_path}",
            "#[fg=themelightgrey]TTY           #[#{E:tree-mode-border-style},acs]x#[default] #{pane_tty}",
            "#[fg=themelightgrey]Position      #[#{E:tree-mode-border-style},acs]x#[default] #{pane_x},#{pane_y} #{pane_width}x#{pane_height}",
            "#[fg=themelightgrey]Mode          #[#{E:tree-mode-border-style},acs]x#[default] #{?pane_in_mode,#{pane_mode},none}",
            "#[fg=themelightgrey]Flags         #[#{E:tree-mode-border-style},acs]x#[default] #{?pane_active,#[fg=themegreen],#[fg=themelightgrey]}active#[default] #{?window_zoomed_flag,#[fg=themegreen],#[fg=themelightgrey]}zoomed#[default] #{?pane_marked,#[fg=themegreen],#[fg=themelightgrey]}marked#[default] #{?pane_synchronized,#[fg=themegreen],#[fg=themelightgrey]}sync#[default] #{?pane_dead,#[fg=themegreen],#[fg=themelightgrey]}dead#[default] #{?pane_pipe,#[fg=themegreen],#[fg=themelightgrey]}piped#[default]",
        ]),
        (info::WINDOW, &[
            "#[fg=themelightgrey]Window        #[#{E:tree-mode-border-style},acs]x#[default] #{window_index}: #{window_name} #[fg=themelightgrey](#{window_id})#[default]",
            "#[fg=themelightgrey]Size          #[#{E:tree-mode-border-style},acs]x#[default] #{window_width}x#{window_height}",
            "#[fg=themelightgrey]Panes         #[#{E:tree-mode-border-style},acs]x#[default] #{window_panes}",
            "#[fg=themelightgrey]Activity Time #[#{E:tree-mode-border-style},acs]x#[default] #{t:window_activity} #[fg=themelightgrey](#{t/r:window_activity})#[default]",
            "#[fg=themelightgrey]Sessions      #[#{E:tree-mode-border-style},acs]x#[default] #{s/,/ /:window_linked_sessions_list}",
            "#[fg=themelightgrey]Flags         #[#{E:tree-mode-border-style},acs]x#[default] #{?window_active,#[fg=themegreen],#[fg=themelightgrey]}active#[default] #{?window_last_flag,#[fg=themegreen],#[fg=themelightgrey]}last#[default] #{?window_bell_flag,#[fg=themegreen],#[fg=themelightgrey]}bell#[default] #{?window_activity_flag,#[fg=themegreen],#[fg=themelightgrey]}activity#[default] #{?window_silence_flag,#[fg=themegreen],#[fg=themelightgrey]}silence#[default] #{?window_zoomed_flag,#[fg=themegreen],#[fg=themelightgrey]}zoomed#[default] #{?window_marked_flag,#[fg=themegreen],#[fg=themelightgrey]}marked#[default]",
        ]),
        (info::SESSION, &[
            "#[fg=themelightgrey]Session       #[#{E:tree-mode-border-style},acs]x#[default] #{session_name} #[fg=themelightgrey](#{session_id})#[default]",
            "#[fg=themelightgrey]Created Time  #[#{E:tree-mode-border-style},acs]x#[default] #{t:session_created} #[fg=themelightgrey](#{t/r:session_created})#[default]",
            "#[fg=themelightgrey]Activity Time #[#{E:tree-mode-border-style},acs]x#[default] #{t:session_activity} #[fg=themelightgrey](#{t/r:session_activity})#[default]",
            "#[fg=themelightgrey]Attached Time #[#{E:tree-mode-border-style},acs]x#[default] #{?#{t:session_last_attached},#{t:session_last_attached} #[fg=themelightgrey](#{t/r:session_last_attached})#[default],never}",
            "#[fg=themelightgrey]Clients       #[#{E:tree-mode-border-style},acs]x#[default] #{s/,/ /:session_attached_list}",
            "#[fg=themelightgrey]Windows       #[#{E:tree-mode-border-style},acs]x#[default] #{session_windows}",
            "#[fg=themelightgrey]Path          #[#{E:tree-mode-border-style},acs]x#[default] #{session_path}",
            "#[fg=themelightgrey]Group         #[#{E:tree-mode-border-style},acs]x#[default] #{?session_grouped,#{session_group} (#{session_group_size}),none}",
            "#[fg=themelightgrey]Flags         #[#{E:tree-mode-border-style},acs]x#[default] #{?session_attached,#[fg=themegreen],#[fg=themelightgrey]}attached#[default] #{?session_grouped,#[fg=themegreen],#[fg=themelightgrey]}grouped#[default] #{?session_marked,#[fg=themegreen],#[fg=themelightgrey]}marked#[default] #{?session_bell_flag,#[fg=themegreen],#[fg=themelightgrey]}bell#[default] #{?session_activity_flag,#[fg=themegreen],#[fg=themelightgrey]}activity#[default] #{?session_silence_flag,#[fg=themegreen],#[fg=themelightgrey]}silence#[default]",
        ]),
        ];
        for (got, want) in want {
            assert_eq!(got, want);
        }
    }

    #[test]
    fn the_info_lines_of_clients() {
        // Printed from 3.8's window-client.c.
        let want: &[&str] = &[
            "#[fg=themelightgrey]Client Name   #[#{E:tree-mode-border-style},acs]x#[default] #{client_name} #[fg=themelightgrey]#[fg=themelightgrey](PID #{client_pid})#[default]",
            "#[fg=themelightgrey]Session       #[#{E:tree-mode-border-style},acs]x#[default] #{session_name}",
            "#[fg=themelightgrey]Attach Time   #[#{E:tree-mode-border-style},acs]x#[default] #{t:client_created} #[fg=themelightgrey](#{t/r:client_created})#[default]",
            "#[fg=themelightgrey]Activity Time #[#{E:tree-mode-border-style},acs]x#[default] #{t:client_activity} #[fg=themelightgrey](#{t/r:client_activity})#[default]",
            "#[fg=themelightgrey]Terminal Type #[#{E:tree-mode-border-style},acs]x#[default] #{?client_termtype,#{client_termtype},Unknown}",
            "#[fg=themelightgrey]TERM          #[#{E:tree-mode-border-style},acs]x#[default] #{client_termname}",
            "#[fg=themelightgrey]Size          #[#{E:tree-mode-border-style},acs]x#[default] #{client_width}x#{client_height} #[fg=themelightgrey](cell #{client_cell_width}x#{client_cell_height})#[default]",
            "#[fg=themelightgrey]Bytes Written #[#{E:tree-mode-border-style},acs]x#[default] #{client_written} #[fg=themelightgrey](#{client_discarded} discarded)#[default]",
            "#[fg=themelightgrey]Features      #[#{E:tree-mode-border-style},acs]x#[default] #{?#{I/f:256},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:256}}#[default] #{?#{I/f:RGB},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:RGB}}#[default] #{?#{I/f:bpaste},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:bpaste}}#[default] #{?#{I/f:ccolour},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:ccolour}}#[default]",
            "              #[#{E:tree-mode-border-style},acs]x#[default] #{?#{I/f:clipboard},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:clipboard}}#[default] #{?#{I/f:cstyle},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:cstyle}}#[default] #{?#{I/f:extkeys},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:extkeys}}#[default] #{?#{I/f:focus},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:focus}}#[default]",
            "              #[#{E:tree-mode-border-style},acs]x#[default] #{?#{I/f:hyperlinks},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:hyperlinks}}#[default] #{?#{I/f:ignorefkeys},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:ignorefkeys}}#[default] #{?#{I/f:margins},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:margins}}#[default] #{?#{I/f:mouse},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:mouse}}#[default]",
            "              #[#{E:tree-mode-border-style},acs]x#[default] #{?#{I/f:osc7},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:osc7}}#[default] #{?#{I/f:overline},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:overline}}#[default] #{?#{I/f:progressbar},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:progressbar}}#[default] #{?#{I/f:rectfill},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:rectfill}}#[default]",
            "              #[#{E:tree-mode-border-style},acs]x#[default] #{?#{I/f:sixel},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:sixel}}#[default] #{?#{I/f:strikethrough},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:strikethrough}}#[default] #{?#{I/f:sync},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:sync}}#[default] #{?#{I/f:title},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:title}}#[default]",
            "              #[#{E:tree-mode-border-style},acs]x#[default] #{?#{I/f:usstyle},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:usstyle}}#[default] #{?#{I/f:utf8},#[fg=themegreen],#[fg=themelightgrey]}#{p/15:#{l:utf8}}#[default]",
            "#[#{E:tree-mode-border-style},acs]qqqqqqqqqqqqqqn#{R:q,#{window_width}}#[default]",
            "#[fg=themelightgrey]prefix        #[#{E:tree-mode-border-style},acs]x#[default] #{prefix}",
            "#[fg=themelightgrey]mouse         #[#{E:tree-mode-border-style},acs]x#[default] #{?mouse,#{?#{I/c:kmous},,#[fg=themered]}on,#[fg=themelightgrey]off} #{?#{I/c:kmous},,#[align=right]unavailable: [kmous] missing}",
            "#[fg=themelightgrey]set-clipboard #[#{E:tree-mode-border-style},acs]x#[default] #{?#{!=:#{set-clipboard},off},#{?#{I/c:Ms},,#[fg=themered]}#{set-clipboard},#[fg=themelightgrey]off} #{?#{I/c:Ms},,#[align=right]unavailable: [Ms] #{?clipboard_invalid,invalid,missing}}",
            "#[fg=themelightgrey]get-clipboard #[#{E:tree-mode-border-style},acs]x#[default] #{?#{!=:#{get-clipboard},off},#{?#{I/c:Ms},,#[fg=themered]}#{get-clipboard},#[fg=themelightgrey]off} #{?#{I/c:Ms},,#[align=right]unavailable: [Ms] #{?clipboard_invalid,invalid,missing}}",
            "#[fg=themelightgrey]focus-events  #[#{E:tree-mode-border-style},acs]x#[default] #{?focus-events,#{?#{I/f:focus},,#[fg=themered]}on,#[fg=themelightgrey]off} #{?#{I/f:focus},,#[align=right]unavailable: [Enfcs] or [Dcfcs] missing}",
            "#[fg=themelightgrey]extended-keys #[#{E:tree-mode-border-style},acs]x#[default] #{?#{!=:#{extended-keys},off},#{?#{I/f:extkeys},,#[fg=themered]}#{extended-keys},#[fg=themelightgrey]off} #{?#{I/f:extkeys},,#[align=right]unavailable: [Eneks] or [Dseks] missing}",
            "#[fg=themelightgrey]set-titles    #[#{E:tree-mode-border-style},acs]x#[default] #{?set-titles,on,#[fg=themelightgrey]off}",
            "#[fg=themelightgrey]escape-time   #[#{E:tree-mode-border-style},acs]x#[default] #{escape-time} ms",
        ];
        assert_eq!(info::CLIENT, want);
    }

    #[test]
    fn info_rows_have_rules_between_kinds_and_stop_at_the_bottom() {
        use InfoRow::{Line, Rule};
        let session = info_rows(InfoKind::Session, 100);
        assert_eq!(session.len(), info::SESSION.len());
        assert!(!session.contains(&Rule));
        let window = info_rows(InfoKind::Window, 100);
        assert_eq!(window.len(), info::WINDOW.len() + 1 + info::SESSION.len());
        assert_eq!(window[info::WINDOW.len()], Rule);
        let pane = info_rows(InfoKind::Pane, 100);
        assert_eq!(pane.len(), info::PANE.len() + info::WINDOW.len() + info::SESSION.len() + 2);
        assert_eq!(pane[0], Line(info::PANE[0]));
        assert_eq!(pane[info::PANE.len()], Rule);
        // Cut at the bottom, also right before or on a rule.
        assert_eq!(info_rows(InfoKind::Pane, 3).len(), 3);
        let cut = info_rows(InfoKind::Pane, info::PANE.len() as u32 + 1);
        assert_eq!(cut.last(), Some(&Rule));
        assert!(info_rows(InfoKind::Window, 0).is_empty());
    }
}
