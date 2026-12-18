//! The net for mouse keys, against tmux 3.8: which key a mouse report
//! becomes (type, button, location and modifiers), the click sequence
//! and where it resets, drags, the wheel, motion, the status line and
//! its ranges, and what the default bindings do with a drag or a
//! double click.
//!
//! The cases run on `outcome` in `tests/terminal_keys.rs`. A setup file
//! binds every mouse key the cases can produce to a send-keys that
//! writes the key's name and the mouse formats into pane %0, whose
//! program stores what it receives. So the outcome lists the keys that
//! fired, in order, with the pane and the position each one saw.
//!
//! The window is split in two with a border at column 41 (one based)
//! and has a status line of two rows (23 and 24) whose second row is a
//! fixed format with a session, a user and a window range.

use std::fmt::Write as _;

use super::terminal_keys::{
    ANSWERED, ANSWERS, Case, Outcome, PLAIN, Pause, Run, Send, Step, like_3_8, outcome,
};

/// The kinds of mouse key with a button.
const BUTTON_TYPES: &[&str] = &[
    "MouseDown",
    "MouseUp",
    "MouseDrag",
    "MouseDragEnd",
    "SecondClick",
    "DoubleClick",
    "TripleClick",
];

/// The kinds of mouse key without a button. 3.8 prints `MouseMove` keys
/// but cannot bind them (their names are not in its table), so motion
/// shows only as the keys it is not.
const PLAIN_TYPES: &[&str] = &["WheelUp", "WheelDown"];

/// The locations every build knows.
const LOCATIONS: &[&str] = &[
    "Pane",
    "Status",
    "StatusLeft",
    "StatusRight",
    "StatusDefault",
    "Border",
    "Control3",
    "Control5",
    "Control8",
];

/// The second status line: a session, a user and a window range, then
/// text without a range.
const STATUS_LINE_2: &str = "#[range=session|$0]SESS#[norange] #[range=user|hello]USER#[norange] #[range=window|0]WIN#[norange] plain";

/// The names of the keys the net binds.
fn key_names() -> Vec<String> {
    let mut names = Vec::new();
    for location in LOCATIONS {
        for kind in BUTTON_TYPES {
            for button in 1..=3 {
                names.push(format!("{kind}{button}{location}"));
            }
        }
        for kind in PLAIN_TYPES {
            names.push(format!("{kind}{location}"));
        }
    }
    for modifier in ["M-", "C-", "S-"] {
        names.push(format!("{modifier}MouseDown1Pane"));
        names.push(format!("{modifier}MouseUp1Pane"));
        names.push(format!("{modifier}WheelUpPane"));
    }
    names
}

/// The setup file: the split, the status line and a binding for every
/// key in `key_names` (when `bind` is set) that writes what it saw into
/// pane %0. send-keys does not expand formats, run -C does.
fn setup_file(dir: &std::path::Path, bind: bool, right: &str, extra: &[&str]) -> String {
    let mut text = String::new();
    writeln!(text, "set -g status 2").unwrap();
    writeln!(text, "set -g status-format[1] '{STATUS_LINE_2}'").unwrap();
    for line in extra {
        writeln!(text, "{line}").unwrap();
    }
    writeln!(text, "split-window -h -t main {right}").unwrap();
    if bind {
        for name in key_names() {
            writeln!(
                text,
                "bind -n {name} run -C \"send-keys -t %0 -l '<{name} #{{mouse_pane}} #{{mouse_x}},#{{mouse_y}} #{{mouse_status_range}}>'\""
            )
            .unwrap();
        }
    }
    let path = dir.join("setup.conf");
    std::fs::write(&path, text).expect("write setup");
    path.to_str().expect("utf-8 path").to_string()
}

/// Runs `steps` after the answers on a client set up by `setup_file`
/// with the mouse on, on 3.8 and on this build, and wants the same.
fn mouse_like_3_8(bind: bool, right: &str, steps: &[Step<'_>]) -> Outcome {
    mouse_with_like_3_8(bind, right, &[], steps)
}

/// `mouse_like_3_8` with `extra` lines in the setup file before the
/// split.
fn mouse_with_like_3_8(bind: bool, right: &str, extra: &[&str], steps: &[Step<'_>]) -> Outcome {
    mouse_case(bind, right, extra, steps, like_3_8)
}

/// Builds the case of `mouse_with_like_3_8` and hands it to `run`.
fn mouse_case(
    bind: bool,
    right: &str,
    extra: &[&str],
    steps: &[Step<'_>],
    run: impl FnOnce(&Case<'_>) -> Outcome,
) -> Outcome {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = setup_file(dir.path(), bind, right, extra);
    let source = ["source-file", path.as_str()];
    let mouse = ["set", "-g", "mouse", "on"];
    let setup: [&[&str]; 2] = [&mouse, &source];
    let mut all = vec![Send(ANSWERS), ANSWERED];
    all.extend_from_slice(steps);
    run(&Case {
        setup: &setup,
        steps: &all,
        ..PLAIN
    })
}

/// A pane on the right that sleeps.
const SLEEP: &str = "'exec sleep 1000'";

/// A pane on the right with text to copy.
const TEXT: &str = "'printf \"hello world\\nsecond line\\n\"; exec sleep 1000'";

/// Clicks in a pane, on the other pane and on the border: down and up,
/// second, double and triple clicks, and the sequence reset by another
/// button, pane or location.
#[test]
fn clicks_like_3_8() {
    let got = mouse_like_3_8(
        true,
        SLEEP,
        &[
            Send(b"\x1b[<0;5;3M\x1b[<0;5;3m"),
            Pause(500),
            Send(b"\x1b[<0;5;3M\x1b[<0;5;3m\x1b[<0;5;3M\x1b[<0;5;3m"),
            Pause(500),
            Send(b"\x1b[<0;5;3M\x1b[<0;5;3m\x1b[<0;5;3M\x1b[<0;5;3m\x1b[<0;5;3M\x1b[<0;5;3m"),
            Pause(500),
            // Another button.
            Send(b"\x1b[<0;5;3M\x1b[<0;5;3m\x1b[<2;5;3M\x1b[<2;5;3m"),
            Pause(500),
            // Another pane.
            Send(b"\x1b[<0;5;3M\x1b[<0;5;3m\x1b[<0;50;3M\x1b[<0;50;3m"),
            Pause(500),
            // Another location in the same pane's reach (the border).
            Send(b"\x1b[<0;5;3M\x1b[<0;5;3m\x1b[<0;41;3M\x1b[<0;41;3m"),
            Pause(500),
            // The middle button, and the old form of report.
            Send(b"\x1b[<1;5;3M\x1b[<1;5;3m"),
            Pause(500),
            Send(b"\x1b[M %#\x1b[M#%#"),
            Pause(500),
        ],
    );
    assert!(got.pane.contains("<MouseDown1Pane %0 4,2"), "{got:?}");
    assert!(got.pane.contains("<TripleClick1Pane"), "{got:?}");
    assert!(got.pane.contains("<MouseDown1Border"), "{got:?}");
}

/// The wheel, motion, modifiers and drags on a pane and on the border.
#[test]
fn wheel_motion_modifiers_and_drags_like_3_8() {
    let got = mouse_like_3_8(
        true,
        SLEEP,
        &[
            Send(b"\x1b[<64;5;3M\x1b[<65;50;3M\x1b[<64;41;3M\x1b[<72;5;3M"),
            Pause(100),
            Send(b"\x1b[<35;10;5M\x1b[<35;11;5M\x1b[<35;41;5M\x1b[<35;50;5M\x1b[<35;10;23M"),
            Pause(100),
            Send(b"\x1b[<4;5;3M\x1b[<4;5;3m"),
            Pause(500),
            Send(b"\x1b[<8;5;3M\x1b[<8;5;3m"),
            Pause(500),
            Send(b"\x1b[<16;5;3M\x1b[<16;5;3m"),
            Pause(500),
            // A drag in a pane.
            Send(b"\x1b[<0;5;3M\x1b[<32;6;4M\x1b[<32;7;5M\x1b[<0;7;5m"),
            Pause(500),
            // A drag on the border.
            Send(b"\x1b[<0;41;3M\x1b[<32;41;4M\x1b[<32;38;4M\x1b[<0;38;4m"),
            Pause(500),
            // A drag with the right button, and one that does not move.
            Send(b"\x1b[<2;5;3M\x1b[<34;6;3M\x1b[<2;6;3m"),
            Pause(500),
            Send(b"\x1b[<0;5;3M\x1b[<32;5;3M\x1b[<0;5;3m"),
            Pause(500),
        ],
    );
    assert!(got.pane.contains("<WheelUpPane"), "{got:?}");
    assert!(got.pane.contains("<M-MouseDown1Pane"), "{got:?}");
    assert!(got.pane.contains("<MouseDrag1Border"), "{got:?}");
    assert!(got.pane.contains("<MouseDragEnd1Pane"), "{got:?}");
}

/// Clicks, a double click and a drag on both status lines: the left
/// and right parts, the window list, the session, user and window
/// ranges and the text without a range.
#[test]
fn status_line_like_3_8() {
    let got = mouse_like_3_8(
        true,
        SLEEP,
        &[
            Send(b"\x1b[<0;2;23M\x1b[<0;2;23m"),
            Pause(500),
            Send(b"\x1b[<0;12;23M\x1b[<0;12;23m"),
            Pause(500),
            Send(b"\x1b[<0;40;23M\x1b[<0;40;23m"),
            Pause(500),
            Send(b"\x1b[<0;78;23M\x1b[<0;78;23m"),
            Pause(500),
            Send(b"\x1b[<0;2;24M\x1b[<0;2;24m\x1b[<0;2;24M\x1b[<0;2;24m"),
            Pause(500),
            Send(b"\x1b[<0;7;24M\x1b[<0;7;24m"),
            Pause(500),
            Send(b"\x1b[<0;12;24M\x1b[<0;12;24m"),
            Pause(500),
            Send(b"\x1b[<0;17;24M\x1b[<0;17;24m"),
            Pause(500),
            Send(b"\x1b[<0;60;24M\x1b[<0;60;24m"),
            Pause(500),
            Send(b"\x1b[<64;12;23M\x1b[<2;12;23M\x1b[<2;12;23m"),
            Pause(500),
            Send(b"\x1b[<0;12;23M\x1b[<32;14;23M\x1b[<32;14;24M\x1b[<0;14;24m"),
            Pause(500),
        ],
    );
    assert!(got.pane.contains("<MouseDown1StatusLeft"), "{got:?}");
    assert!(got.pane.contains("<MouseDown1Status "), "{got:?}");
    assert!(got.pane.contains("<MouseDown1StatusDefault"), "{got:?}");
}

/// The default bindings: a drag in a pane copies the selection, a
/// double click a word, a triple click a line, and a drag on the border
/// resizes the panes.
#[test]
fn default_bindings_like_3_8() {
    let show = ["run", "-C", "send-keys -t %0 -l '[#{buffer_sample}]'"];
    let width = ["run", "-C", "send-keys -t %0 -l '[#{pane_width}]'"];
    let got = mouse_like_3_8(
        false,
        TEXT,
        &[
            Pause(300),
            Send(b"\x1b[<0;42;1M\x1b[<32;44;1M\x1b[<32;47;1M\x1b[<0;47;1m"),
            Pause(800),
            Run(&show),
            Send(b"\x1b[<0;50;1M\x1b[<0;50;1m\x1b[<0;50;1M\x1b[<0;50;1m"),
            Pause(1500),
            Run(&show),
            Send(b"\x1b[<0;45;2M\x1b[<0;45;2m\x1b[<0;45;2M\x1b[<0;45;2m\x1b[<0;45;2M\x1b[<0;45;2m"),
            Pause(1500),
            Run(&show),
            Send(b"\x1b[<0;41;5M\x1b[<32;41;6M\x1b[<32;31;6M\x1b[<0;31;6m"),
            Pause(800),
            Run(&width),
        ],
    );
    assert!(got.pane.contains("[hello"), "{got:?}");
    assert!(got.pane.contains("[world]"), "{got:?}");
    assert!(got.pane.contains("[second line"), "{got:?}");
    assert!(!got.pane.ends_with("[39]"), "{got:?}");
}

/// A drag that moves from one pane into the other stays with the pane
/// it started in (3.8 keeps `mouse_last_pane`).
#[test]
fn a_drag_into_another_pane_like_3_8() {
    let got = mouse_like_3_8(
        true,
        SLEEP,
        &[
            Send(b"\x1b[<0;5;3M\x1b[<32;6;4M\x1b[<32;50;5M\x1b[<32;60;6M\x1b[<32;7;5M\x1b[<0;7;5m"),
            Pause(500),
        ],
    );
    assert!(got.pane.contains("<MouseDragEnd1Pane"), "{got:?}");
}

/// Control ranges: on a pane status line at the bottom (the format
/// starts two cells in) in both panes, and on the status line. A click
/// beside the ranges is on the border.
#[test]
fn control_ranges_like_3_8() {
    let got = mouse_with_like_3_8(
        true,
        SLEEP,
        &[
            "set -g pane-border-status bottom",
            "set -g pane-border-format '#[range=control|3]AAA#[norange]#[range=control|8]BBB#[norange]'",
            "set -g status-format[1] '#[range=control|5]CTL#[norange] rest'",
        ],
        &[
            Pause(300),
            Send(b"\x1b[<0;4;22M\x1b[<0;4;22m"),
            Pause(500),
            Send(b"\x1b[<0;7;22M\x1b[<0;7;22m"),
            Pause(500),
            Send(b"\x1b[<0;20;22M\x1b[<0;20;22m"),
            Pause(500),
            Send(b"\x1b[<0;45;22M\x1b[<0;45;22m"),
            Pause(500),
            Send(b"\x1b[<0;2;24M\x1b[<0;2;24m"),
            Pause(500),
        ],
    );
    assert!(got.pane.contains("<MouseDown1Control3 %0"), "{got:?}");
    assert!(got.pane.contains("<MouseDown1Control8 %0"), "{got:?}");
    assert!(got.pane.contains("<MouseDown1Control3 %1"), "{got:?}");
    assert!(got.pane.contains("<MouseDown1Control5"), "{got:?}");
    assert!(got.pane.contains("<MouseDown1Border"), "{got:?}");
}

/// 3.8's default pane-border-format with the mouse on ends in three
/// buttons with control ranges: [f] (Control7, floating panes, not
/// bound yet), [z] zooms the pane and [x] asks whether to kill it.
#[test]
fn default_pane_status_buttons_like_3_8() {
    let zoomed = ["run", "-C", "send-keys -t %0 -l '[#{window_zoomed_flag}]'"];
    let got = mouse_with_like_3_8(
        false,
        SLEEP,
        &["set -g pane-border-status bottom"],
        &[
            // A pane's title is the host name at first. A long one (a CI
            // runner's) pushes the buttons off the status line.
            Run(&["select-pane", "-t", "%0", "-T", "t"]),
            Run(&["select-pane", "-t", "%1", "-T", "t"]),
            Pause(300),
            // [z] of %0 (its status line is cells 2 to 39, [z] 35 to 37).
            Send(b"\x1b[<0;36;22M\x1b[<0;36;22m"),
            Pause(500),
            Run(&zoomed),
            // Zoomed, %0's line is 78 wide and [z] at 74 to 76.
            Send(b"\x1b[<0;76;22M\x1b[<0;76;22m"),
            Pause(500),
            Run(&zoomed),
            // [x] opens the menu, n closes it.
            Send(b"\x1b[<0;39;22M\x1b[<0;39;22m"),
            Pause(500),
            Send(b"n"),
            Pause(300),
            Run(&zoomed),
        ],
    );
    assert_eq!(got.pane, "[1][0][0]", "{got:?}");
}

/// 3.8 takes the argument of any range on a pane status line as a
/// control number: a window range for index 3 is Control3. tmux-rs
/// copies it (an upstream-report issue).
#[test]
fn other_ranges_on_a_pane_status_line_like_3_8() {
    let got = mouse_with_like_3_8(
        true,
        SLEEP,
        &[
            "set -g pane-border-status bottom",
            "set -g pane-border-format '#[range=window|3]WWW#[norange]#[range=user|u]UUU#[norange]'",
        ],
        &[
            Pause(300),
            Send(b"\x1b[<0;4;22M\x1b[<0;4;22m"),
            Pause(500),
            Send(b"\x1b[<0;7;22M\x1b[<0;7;22m"),
            Pause(500),
        ],
    );
    assert!(got.pane.contains("<MouseDown1Control3 %0"), "{got:?}");
}

/// C-click on a window in the window list swaps it with the current
/// window (3.8's C-MouseDown1Status, swap-window -t@).
#[test]
fn a_control_click_on_the_window_list_like_3_8() {
    let windows = [
        "run",
        "-C",
        "send-keys -t %0 -l '[#{W:#{window_index}#{window_name},}]'",
    ];
    let got = mouse_with_like_3_8(
        false,
        SLEEP,
        &[
            "set -g status-left ''",
            "new-window -d -n second 'exec sleep 1000'",
            "new-window -n third 'exec sleep 1000'",
        ],
        &[
            Pause(300),
            Run(&windows),
            // The window list starts with window 0 at the left.
            Send(b"\x1b[<16;2;23M\x1b[<16;2;23m"),
            Pause(500),
            Run(&windows),
        ],
    );
    // The current window is printed by the second, empty, format.
    assert!(
        got.pane.ends_with("[0main1second][0third1second]"),
        "{got:?}"
    );
}

/// select-window -t@ from a binding selects the client's current
/// window. 3.8 leaves the target's session unset and crashes the server
/// (an upstream-report issue), so this runs on this build only.
#[test]
fn select_window_at_from_a_binding() {
    let got = mouse_case(
        false,
        SLEEP,
        &[
            "bind -n F5 select-window -t@",
            "bind -n F6 run -C \"send-keys -t %0 -l '[#{window_index}#{session_attached}]'\"",
        ],
        &[
            Pause(300),
            Send(b"\x1b[15~"),
            Pause(500),
            Send(b"\x1b[17~"),
            Pause(300),
        ],
        |case| outcome(&super::harness::cargo_bin(), case),
    );
    assert_eq!(got.pane, "[01]", "{got:?}");
}

/// With the status line at the top, clicks, drags and the wheel are
/// placed below it, and a click on it is on the status line.
#[test]
fn status_line_at_the_top_like_3_8() {
    let got = mouse_with_like_3_8(
        true,
        SLEEP,
        &[
            "set -g status-position top",
            "set -g pane-border-status top",
        ],
        &[
            Pause(300),
            Send(b"\x1b[<0;5;4M\x1b[<0;5;4m"),
            Pause(500),
            Send(b"\x1b[<0;5;3M\x1b[<0;5;3m"),
            Pause(500),
            Send(b"\x1b[<0;41;5M\x1b[<0;41;5m"),
            Pause(500),
            Send(b"\x1b[<0;2;1M\x1b[<0;2;1m"),
            Pause(500),
            Send(b"\x1b[<0;2;2M\x1b[<0;2;2m"),
            Pause(500),
            Send(b"\x1b[<0;5;5M\x1b[<32;6;6M\x1b[<32;7;7M\x1b[<0;7;7m"),
            Pause(500),
            Send(b"\x1b[<64;50;10M"),
            Pause(300),
        ],
    );
    assert!(got.pane.contains("<MouseDown1Pane %0"), "{got:?}");
    assert!(got.pane.contains("<MouseDown1StatusLeft"), "{got:?}");
}

/// copy-mode -M puts the pane under the mouse in copy mode, also when
/// the binding names another target.
#[test]
fn copy_mode_takes_the_mouse_pane_like_3_8() {
    let modes = [
        "run",
        "-C",
        "send-keys -t %0 -l '[#{P:#{pane_id}=#{pane_mode} }]'",
    ];
    let got = mouse_with_like_3_8(
        false,
        TEXT,
        &["bind -n MouseDown1Pane copy-mode -M -t %0"],
        &[
            Pause(300),
            Send(b"\x1b[<0;50;3M\x1b[<0;50;3m"),
            Pause(500),
            Run(&modes),
        ],
    );
    assert!(got.pane.contains("%1=copy-mode"), "{got:?}");
}
