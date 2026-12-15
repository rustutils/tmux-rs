//! Known differences between tmux-rs and tmux 3.8, used by parity.rs.
//!
//! Each entry is a difference key and the roadmap item (see PLAN.md) that
//! will remove it. "missing:" means only tmux 3.8 has it, "extra:" only
//! tmux-rs, "differs:" both have it with different values. Remove entries
//! as they get fixed, parity.rs fails until you do.

pub const OPTIONS: &[(&str, &str)] = &[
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
    ("missing:-s codepoint-widths", "Track 3: new options"),
];

pub const COMMANDS: &[(&str, &str)] = &[("differs:copy-mode", "Track 3: new command flags")];

pub const KEY_BINDINGS: &[(&str, &str)] = &[
    (
        "differs:root M-MouseDown3StatusLeft",
        "Track 3: new format modifiers (! and loop_index in the menu)",
    ),
    (
        "differs:root MouseDown3StatusLeft",
        "Track 3: new format modifiers (! and loop_index in the menu)",
    ),
    (
        "missing:root MouseDown1ScrollbarDown",
        "Track 3: pane scrollbars",
    ),
    (
        "missing:root MouseDown1ScrollbarUp",
        "Track 3: pane scrollbars",
    ),
    (
        "missing:root MouseDrag1ScrollbarSlider",
        "Track 3: pane scrollbars",
    ),
];
