//! The order of a window's panes and its last pane, against 3.8.
//!
//! Each case is a configuration that splits, kills, swaps, rotates,
//! joins, breaks and selects panes, sourced into a fresh server of 3.8
//! and of this build. Then every pane is listed with its index, ID,
//! whether it is active and whether it is the last pane, and every
//! window with its layout. Both must be the same. This is the net for
//! the windows' pane lists (run 46, ENG-406).

use super::harness::{cargo_bin, reference_bin};
use super::not_utf8::outcome;

/// Panes start a program that waits, so none exits during a case.
const SETUP: &str = "set -g default-command 'sleep 1000'\n";

/// Every pane of every window with what the case may have changed.
const PANES: &[&str] = &[
    "list-panes",
    "-a",
    "-F",
    "#{window_index}.#{pane_index} #{pane_id} active=#{pane_active} last=#{pane_last} #{pane_left},#{pane_top} #{pane_width}x#{pane_height}",
];

/// Every window with its active pane and layout.
const WINDOWS: &[&str] = &[
    "list-windows",
    "-a",
    "-F",
    "#{window_index} #{window_id} panes=#{window_panes} active=#{pane_id} zoomed=#{window_zoomed_flag}",
];

/// The layout string is left out: 3.8 prints it as JSON (ENG-157).
/// The pane positions and sizes say the same.
///
/// Runs `config` on 3.8 and this build, asks `ask` and wants the same
/// text, which it returns.
fn like_3_8(name: &str, config: &str, ask: &[&[&str]]) -> Vec<String> {
    let text = |bin| {
        let out = outcome(bin, name, config, ask);
        let mut all = vec![format!(
            "sourced: {}{}",
            String::from_utf8_lossy(&out.sourced.0),
            String::from_utf8_lossy(&out.sourced.1)
        )];
        all.extend(
            out.asked
                .iter()
                .map(|a| String::from_utf8_lossy(a).into_owned()),
        );
        all
    };
    let want = text(reference_bin());
    let got = text(cargo_bin());
    assert_eq!(got, want, "{name}");
    got
}

/// Runs `steps` after SETUP on 3.8 and this build, compares the panes
/// and windows, and returns the panes as this build lists them.
fn order_like_3_8(name: &str, steps: &str) -> String {
    let config = format!("{SETUP}{steps}");
    let out = like_3_8(&format!("po-{name}"), &config, &[PANES, WINDOWS]);
    assert_eq!(out[0], "sourced: ", "{name}");
    out[1].clone()
}

/// Pane IDs in list order for window `w`, from the PANES output.
fn ids(panes: &str, w: u32) -> Vec<&str> {
    panes
        .lines()
        .filter(|l| l.starts_with(&format!("{w}.")))
        .map(|l| l.split(' ').nth(1).expect("ID"))
        .collect()
}

/// The ID of the pane marked `mark` (active or last) in window `w`.
fn marked<'a>(panes: &'a str, w: u32, mark: &str) -> Option<&'a str> {
    panes
        .lines()
        .filter(|l| l.starts_with(&format!("{w}.")))
        .find(|l| l.contains(&format!("{mark}=1")))
        .map(|l| l.split(' ').nth(1).expect("ID"))
}

// Splits.

#[test]
fn split_window_places_like_3_8() {
    let p = order_like_3_8(
        "split",
        "splitw\nsplitw -b\nsplitw -f\nsplitw -bf\nsplitw -h -t :0.2\n",
    );
    assert_eq!(ids(&p, 0).len(), 6);
}

#[test]
fn split_window_before_the_first_pane_like_3_8() {
    order_like_3_8("split-b-first", "splitw -t :0.0 -b\nsplitw -t :0.0 -b -h\n");
}

// Kills.

#[test]
fn kill_the_active_pane_makes_the_last_active_like_3_8() {
    let p = order_like_3_8(
        "kill-active",
        "splitw\nsplitw\nsplitw\nselectp -t :0.1\nselectp -t :0.3\nkillp -t :0.3\n",
    );
    assert_eq!(marked(&p, 0, "active"), Some("%1"));
}

#[test]
fn kill_the_last_pane_like_3_8() {
    let p = order_like_3_8(
        "kill-last",
        "splitw\nsplitw\nselectp -t :0.1\nselectp -t :0.2\nkillp -t :0.1\n",
    );
    assert_eq!(marked(&p, 0, "last"), Some("%0"));
}

#[test]
fn kill_pane_with_a_stack_of_last_panes_like_3_8() {
    // The active pane goes, then the next one: the stack decides both.
    order_like_3_8(
        "kill-stack",
        "splitw\nsplitw\nsplitw\nselectp -t :0.0\nselectp -t :0.2\nselectp -t :0.1\nselectp -t :0.3\nkillp\nkillp\n",
    );
}

#[test]
fn kill_all_other_panes_like_3_8() {
    let p = order_like_3_8("kill-a", "splitw\nsplitw\nselectp -t :0.1\nkillp -a\n");
    assert_eq!(ids(&p, 0), ["%1"]);
}

// Swaps.

#[test]
fn swap_pane_up_and_down_like_3_8() {
    order_like_3_8(
        "swap-ud",
        "splitw\nsplitw\nselectp -t :0.1\nswapp -U\nswapp -D\nswapp -D\nswapp -D\n",
    );
}

#[test]
fn swap_pane_up_from_the_first_pane_like_3_8() {
    order_like_3_8(
        "swap-u-first",
        "splitw\nsplitw\nselectp -t :0.0\nswapp -U\n",
    );
}

#[test]
fn swap_pane_with_a_target_like_3_8() {
    order_like_3_8(
        "swap-st",
        "splitw\nsplitw\nswapp -s :0.0 -t :0.2\nswapp -d -s :0.1 -t :0.0\n",
    );
}

#[test]
fn swap_pane_across_windows_like_3_8() {
    // The last pane of each window is the one that moves.
    order_like_3_8(
        "swap-win",
        "splitw\nselectp -t :0.1\nselectp -t :0.0\nneww\nsplitw\nselectp -t :1.0\nselectp -t :1.1\nswapp -s :0.1 -t :1.0\n",
    );
}

#[test]
fn swap_pane_across_windows_then_last_pane_like_3_8() {
    order_like_3_8(
        "swap-win-last",
        "splitw\nselectp -t :0.1\nselectp -t :0.0\nneww\nsplitw\nselectp -t :1.0\nselectp -t :1.1\nswapp -d -s :0.1 -t :1.0\nselectw -t :0\nlastp\nselectw -t :1\nlastp\n",
    );
}

#[test]
fn swap_the_active_pane_across_windows_like_3_8() {
    // %1 moves to window 1 and leaves window 0's stack, so %0 is still
    // window 0's last pane.
    let p = order_like_3_8(
        "swap-win-active",
        "splitw\nneww\nsplitw\nswapp -s :0.1 -t :1.1\n",
    );
    assert_eq!(marked(&p, 0, "last"), Some("%0"));
}

// Rotations.

#[test]
fn rotate_window_like_3_8() {
    order_like_3_8("rotate", "splitw\nsplitw -h\nsplitw\nrotatew\nrotatew\n");
}

#[test]
fn rotate_window_down_like_3_8() {
    order_like_3_8(
        "rotate-d",
        "splitw\nsplitw -h\nsplitw\nselectp -t :0.1\nrotatew -D\n",
    );
}

#[test]
fn rotate_window_up_with_a_last_pane_like_3_8() {
    order_like_3_8(
        "rotate-u",
        "splitw\nsplitw\nselectp -t :0.0\nselectp -t :0.2\nrotatew -U\nlastp\n",
    );
}

// Joins, moves and breaks.

#[test]
fn join_pane_like_3_8() {
    order_like_3_8("join", "splitw\nneww\nsplitw\njoinp -s :1.0 -t :0.0\n");
}

#[test]
fn join_pane_before_and_full_like_3_8() {
    order_like_3_8(
        "join-bf",
        "splitw\nneww\nsplitw\nsplitw\njoinp -b -s :1.0 -t :0.1\njoinp -f -s :1.0 -t :0.0\n",
    );
}

#[test]
fn join_pane_before_full_like_3_8() {
    order_like_3_8(
        "join-b-f",
        "splitw\nneww\nsplitw\njoinp -bf -s :1.1 -t :0.1\n",
    );
}

#[test]
fn join_pane_keeps_the_last_pane_like_3_8() {
    order_like_3_8(
        "join-last",
        "splitw\nselectp -t :0.0\nneww\nsplitw\nselectp -t :1.0\nselectp -t :1.1\njoinp -d -s :1.0 -t :0.1\nselectw -t :0\nlastp\nselectw -t :1\n",
    );
}

#[test]
fn move_pane_like_3_8() {
    order_like_3_8("move", "splitw\nneww\nsplitw\nmovep -s :0.1 -t :1.0\n");
}

#[test]
fn break_pane_like_3_8() {
    order_like_3_8(
        "break",
        "splitw\nsplitw\nselectp -t :0.0\nselectp -t :0.2\nbreakp -s :0.2\n",
    );
}

#[test]
fn break_pane_detached_like_3_8() {
    order_like_3_8(
        "break-d",
        "splitw\nsplitw\nselectp -t :0.1\nbreakp -d -s :0.0\n",
    );
}

// Selecting by position and the last pane.

#[test]
fn select_pane_last_and_last_pane_like_3_8() {
    order_like_3_8(
        "select-last",
        "splitw\nsplitw\nselectp -t :0.0\nselectp -l\nlastp\nlastp\nselectp -t :0.1\nselectp -l\n",
    );
}

#[test]
fn select_next_and_previous_pane_like_3_8() {
    let p = order_like_3_8(
        "select-next",
        "splitw\nsplitw\nselectp -t :0.2\nselectp -t :.+\nselectp -t :.-\nselectp -t :.-\n",
    );
    // 2, then wrapped to 0, back to 2, then 1.
    assert_eq!(marked(&p, 0, "active"), Some("%1"));
}

#[test]
fn pane_base_index_like_3_8() {
    let config = format!(
        "{SETUP}set -g pane-base-index 1\nsplitw\nsplitw\nselectp -t :0.1\nselectp -t :.+\n"
    );
    like_3_8(
        "po-base",
        &config,
        &[
            PANES,
            &["display", "-p", "-t", ":0.3", "#{pane_index} #{pane_id}"],
        ],
    );
}

// Respawning a window keeps its first pane.

#[test]
fn respawn_window_keeps_the_first_pane_like_3_8() {
    let p = order_like_3_8("respawn", "splitw\nsplitw\nselectp -t :0.1\nrespawnw -k\n");
    assert_eq!(ids(&p, 0), ["%0"]);
}

#[test]
fn break_the_active_pane_without_a_last_pane_like_3_8() {
    // split-window -d leaves the stack empty, so the pane after the one
    // that breaks away becomes active. This crashed the server before.
    let p = order_like_3_8("break-no-last", "splitw -d\nbreakp -d -s :0.0\n");
    assert_eq!(marked(&p, 0, "active"), Some("%1"));
}

#[test]
fn break_a_middle_pane_without_a_last_pane_like_3_8() {
    // The active pane %2 is in the middle and the stack is empty: the
    // pane before it becomes active.
    let p = order_like_3_8(
        "break-no-last-mid",
        "splitw -d\nsplitw -d\nselectp -t :0.1\nkillp -t :0.0\nsplitw -d -b -t :0.0\nbreakp -d -s :0.1\n",
    );
    assert_eq!(marked(&p, 0, "active"), Some("%3"));
}
