//! Known differences between tmux-rs and tmux 3.8, used by parity.rs.
//!
//! Each entry is a difference key and the roadmap item (see PLAN.md) that
//! will remove it. "missing:" means only tmux 3.8 has it, "extra:" only
//! tmux-rs, "differs:" both have it with different values. Remove entries
//! as they get fixed, parity.rs fails until you do.

pub const OPTIONS: &[(&str, &str)] = &[
    ("differs:-g message-command-style", "Track 3: themes"),
    ("differs:-g message-style", "Track 3: themes"),
    (
        "differs:-g status-format[0]",
        "Track 3: switch-mode and status lines",
    ),
    (
        "differs:-g status-format[1]",
        "Track 3: switch-mode and status lines",
    ),
    ("differs:-g status-style", "Track 3: themes"),
    ("differs:-gw clock-mode-colour", "Track 3: themes"),
    (
        "differs:-gw copy-mode-current-match-style",
        "Track 3: themes",
    ),
    ("differs:-gw copy-mode-mark-style", "Track 3: themes"),
    ("differs:-gw copy-mode-match-style", "Track 3: themes"),
    (
        "differs:-gw cursor-colour",
        "Track 3: themes (cursor-colour became a string)",
    ),
    ("differs:-gw fill-character", "Track 3: themes"),
    ("differs:-gw menu-border-style", "Track 3: themes"),
    ("differs:-gw menu-selected-style", "Track 3: themes"),
    ("differs:-gw menu-style", "Track 3: themes"),
    ("differs:-gw mode-style", "Track 3: themes"),
    ("differs:-gw pane-active-border-style", "Track 3: themes"),
    ("differs:-gw pane-border-style", "Track 3: themes"),
    ("differs:-gw popup-border-style", "Track 3: themes"),
    ("differs:-gw popup-style", "Track 3: themes"),
    (
        "extra:-g display-panes-active-colour",
        "Track 3: display-panes as a mode",
    ),
    (
        "extra:-g display-panes-colour",
        "Track 3: display-panes as a mode",
    ),
    (
        "extra:-g display-panes-time",
        "Track 3: display-panes as a mode",
    ),
    (
        "missing:-g status-format[2]",
        "Track 3: switch-mode and status lines",
    ),
    (
        "missing:-gw copy-mode-current-line-number-style",
        "Track 3: themes",
    ),
    (
        "missing:-gw copy-mode-current-line-style",
        "Track 3: copy mode additions",
    ),
    ("missing:-gw copy-mode-line-number-style", "Track 3: themes"),
    (
        "missing:-gw copy-mode-line-numbers",
        "Track 3: copy mode additions",
    ),
    (
        "missing:-gw copy-mode-position-format",
        "Track 3: copy mode additions",
    ),
    (
        "missing:-gw copy-mode-position-style",
        "Track 3: copy mode additions",
    ),
    (
        "missing:-gw copy-mode-selection-style",
        "Track 3: copy mode additions",
    ),
    ("missing:-gw display-panes-active-colour", "Track 3: themes"),
    ("missing:-gw display-panes-border-style", "Track 3: themes"),
    ("missing:-gw display-panes-colour", "Track 3: themes"),
    (
        "missing:-gw display-panes-format",
        "Track 3: display-panes as a mode",
    ),
    (
        "missing:-gw display-panes-time",
        "Track 3: display-panes as a mode",
    ),
    ("missing:-gw pane-scrollbars", "Track 3: pane scrollbars"),
    (
        "missing:-gw pane-scrollbars-position",
        "Track 3: pane scrollbars",
    ),
    ("missing:-gw pane-scrollbars-style", "Track 3: themes"),
    (
        "missing:-gw pane-scrollbars-timeout",
        "Track 3: pane scrollbars",
    ),
    (
        "missing:-gw pane-status-current-style",
        "Track 3: switch-mode and status lines",
    ),
    (
        "missing:-gw pane-status-style",
        "Track 3: switch-mode and status lines",
    ),
    (
        "missing:-gw session-status-current-style",
        "Track 3: switch-mode and status lines",
    ),
    (
        "missing:-gw session-status-style",
        "Track 3: switch-mode and status lines",
    ),
    (
        "missing:-gw switch-mode-match-style",
        "Track 3: switch-mode and status lines",
    ),
    (
        "missing:-gw tiled-layout-max-columns",
        "Track 3: floating panes",
    ),
    ("missing:-gw tree-mode-border-style", "Track 3: themes"),
    (
        "missing:-gw tree-mode-preview-format",
        "Track 3: tree mode changes",
    ),
    ("missing:-gw tree-mode-preview-style", "Track 3: themes"),
    (
        "missing:-gw tree-mode-selection-style",
        "Track 3: tree mode changes",
    ),
    (
        "missing:-gw window-pane-current-status-format",
        "Track 3: switch-mode and status lines",
    ),
    (
        "missing:-gw window-pane-status-format",
        "Track 3: switch-mode and status lines",
    ),
    ("missing:-s codepoint-widths", "Track 3: new options"),
    ("missing:-s dark-theme-black", "Track 3: themes"),
    ("missing:-s dark-theme-blue", "Track 3: themes"),
    ("missing:-s dark-theme-cyan", "Track 3: themes"),
    ("missing:-s dark-theme-dark-grey", "Track 3: themes"),
    ("missing:-s dark-theme-green", "Track 3: themes"),
    ("missing:-s dark-theme-light-grey", "Track 3: themes"),
    ("missing:-s dark-theme-magenta", "Track 3: themes"),
    ("missing:-s dark-theme-red", "Track 3: themes"),
    ("missing:-s dark-theme-white", "Track 3: themes"),
    ("missing:-s dark-theme-yellow", "Track 3: themes"),
    ("missing:-s light-theme-black", "Track 3: themes"),
    ("missing:-s light-theme-blue", "Track 3: themes"),
    ("missing:-s light-theme-cyan", "Track 3: themes"),
    ("missing:-s light-theme-dark-grey", "Track 3: themes"),
    ("missing:-s light-theme-green", "Track 3: themes"),
    ("missing:-s light-theme-light-grey", "Track 3: themes"),
    ("missing:-s light-theme-magenta", "Track 3: themes"),
    ("missing:-s light-theme-red", "Track 3: themes"),
    ("missing:-s light-theme-white", "Track 3: themes"),
    ("missing:-s light-theme-yellow", "Track 3: themes"),
    ("missing:-s theme", "Track 3: themes"),
];

pub const COMMANDS: &[(&str, &str)] = &[
    ("differs:break-pane", "Track 3: new command flags"),
    ("differs:capture-pane", "Track 3: new command flags"),
    ("differs:choose-buffer", "Track 3: new command flags"),
    ("differs:choose-client", "Track 3: new command flags"),
    ("differs:choose-tree", "Track 3: new command flags"),
    ("differs:copy-mode", "Track 3: new command flags"),
    ("differs:customize-mode", "Track 3: new command flags"),
    ("differs:display-message", "Track 3: new command flags"),
    ("differs:display-panes", "Track 3: new command flags"),
    ("differs:kill-pane", "Track 3: new command flags"),
    ("differs:kill-session", "Track 3: new command flags"),
    ("differs:kill-window", "Track 3: new command flags"),
    ("differs:move-pane", "Track 3: new command flags"),
    ("differs:new-session", "Track 3: new command flags"),
    ("differs:new-window", "Track 3: new command flags"),
    ("differs:respawn-pane", "Track 3: new command flags"),
    ("differs:respawn-window", "Track 3: new command flags"),
    ("differs:split-window", "Track 3: new command flags"),
    ("differs:swap-pane", "Track 3: new command flags"),
    ("missing:new-pane", "Track 3: floating panes"),
    ("missing:switch-mode", "Track 3: switch-mode"),
];

pub const KEY_BINDINGS: &[(&str, &str)] = &[
    (
        "differs:copy-mode C-r",
        "Track 3: copy mode commands parsed as arguments (send -X name -- arg)",
    ),
    (
        "differs:copy-mode C-s",
        "Track 3: copy mode commands parsed as arguments (send -X name -- arg)",
    ),
    (
        "differs:copy-mode F",
        "Track 3: copy mode commands parsed as arguments (send -X name -- arg)",
    ),
    (
        "differs:copy-mode T",
        "Track 3: copy mode commands parsed as arguments (send -X name -- arg)",
    ),
    (
        "differs:copy-mode f",
        "Track 3: copy mode commands parsed as arguments (send -X name -- arg)",
    ),
    (
        "differs:copy-mode g",
        "Track 3: copy mode commands parsed as arguments (send -X name -- arg)",
    ),
    ("differs:copy-mode r", "Track 3: copy mode additions"),
    (
        "differs:copy-mode t",
        "Track 3: copy mode commands parsed as arguments (send -X name -- arg)",
    ),
    (
        "differs:copy-mode-vi *",
        "Track 3: copy mode argument parsing",
    ),
    (
        "differs:copy-mode-vi /",
        "Track 3: copy mode commands parsed as arguments (send -X name -- arg)",
    ),
    (
        "differs:copy-mode-vi :",
        "Track 3: copy mode commands parsed as arguments (send -X name -- arg)",
    ),
    (
        "differs:copy-mode-vi ?",
        "Track 3: copy mode commands parsed as arguments (send -X name -- arg)",
    ),
    (
        "differs:copy-mode-vi F",
        "Track 3: copy mode commands parsed as arguments (send -X name -- arg)",
    ),
    (
        "differs:copy-mode-vi T",
        "Track 3: copy mode commands parsed as arguments (send -X name -- arg)",
    ),
    (
        "differs:copy-mode-vi \\#",
        "Track 3: copy mode argument parsing",
    ),
    (
        "differs:copy-mode-vi f",
        "Track 3: copy mode commands parsed as arguments (send -X name -- arg)",
    ),
    ("differs:copy-mode-vi r", "Track 3: copy mode additions"),
    (
        "differs:copy-mode-vi t",
        "Track 3: copy mode commands parsed as arguments (send -X name -- arg)",
    ),
    ("differs:prefix >", "Track 3: floating panes"),
    ("differs:prefix C-Left", "Track 3: floating panes"),
    ("differs:prefix C-Up", "Track 3: floating panes"),
    ("differs:prefix M-Left", "Track 3: floating panes"),
    ("differs:prefix M-Up", "Track 3: floating panes"),
    ("differs:root M-MouseDown3Pane", "Track 3: floating panes"),
    (
        "differs:root M-MouseDown3StatusLeft",
        "Track 3: new format modifiers (! and loop_index in the menu)",
    ),
    ("differs:root MouseDown3Pane", "Track 3: floating panes"),
    (
        "differs:root MouseDown3StatusLeft",
        "Track 3: new format modifiers (! and loop_index in the menu)",
    ),
    ("missing:copy-mode C-M-Down", "Track 3: copy mode additions"),
    ("missing:copy-mode C-M-Up", "Track 3: copy mode additions"),
    ("missing:copy-mode C-[", "Track 3: copy mode additions"),
    ("missing:copy-mode C-l", "Track 3: copy mode additions"),
    ("missing:copy-mode L", "Track 3: copy mode additions"),
    ("missing:copy-mode M-l", "Track 3: copy mode additions"),
    ("missing:copy-mode-vi C-[", "Track 3: copy mode additions"),
    ("missing:move ,", "Track 3: floating panes"),
    ("missing:move .", "Track 3: floating panes"),
    ("missing:move 0", "Track 3: floating panes"),
    ("missing:move 1", "Track 3: floating panes"),
    ("missing:move 2", "Track 3: floating panes"),
    ("missing:move 3", "Track 3: floating panes"),
    ("missing:move 4", "Track 3: floating panes"),
    ("missing:move Down", "Track 3: floating panes"),
    ("missing:move Left", "Track 3: floating panes"),
    ("missing:move M-1", "Track 3: floating panes"),
    ("missing:move M-2", "Track 3: floating panes"),
    ("missing:move M-3", "Track 3: floating panes"),
    ("missing:move M-4", "Track 3: floating panes"),
    ("missing:move M-Down", "Track 3: floating panes"),
    ("missing:move M-Left", "Track 3: floating panes"),
    ("missing:move M-Right", "Track 3: floating panes"),
    ("missing:move M-Up", "Track 3: floating panes"),
    ("missing:move Right", "Track 3: floating panes"),
    ("missing:move Up", "Track 3: floating panes"),
    ("missing:prefix *", "Track 3: floating panes"),
    ("missing:prefix @", "Track 3: floating panes"),
    ("missing:prefix BTab", "Track 3: floating panes"),
    ("missing:prefix Tab", "Track 3: floating panes"),
    ("missing:prefix g", "Track 3: floating panes"),
    ("missing:root C-MouseDrag1Empty", "Track 3: floating panes"),
    ("missing:root C-MouseDrag1Pane", "Track 3: floating panes"),
    ("missing:root M-MouseDown3Empty", "Track 3: floating panes"),
    ("missing:root M-MouseDrag1Border", "Track 3: floating panes"),
    ("missing:root M-MouseDrag1Pane", "Track 3: floating panes"),
    (
        "missing:root MouseDown1Control7",
        "Track 3: floating panes (ENG-152)",
    ),
    (
        "missing:root MouseDown1ScrollbarDown",
        "Track 3: pane scrollbars",
    ),
    (
        "missing:root MouseDown1ScrollbarUp",
        "Track 3: pane scrollbars",
    ),
    ("missing:root MouseDown3Empty", "Track 3: floating panes"),
    (
        "missing:root MouseDrag1ScrollbarSlider",
        "Track 3: pane scrollbars",
    ),
];
