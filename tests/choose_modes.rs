//! The net for the drawn choose modes (choose-tree, choose-buffer and
//! customize-mode) against tmux 3.8, for the choose modes series (the
//! Linear document "Choose modes design").
//!
//! Every case runs through the overlays net: a server of 3.8 and one of
//! this build with the same setup, each with a client attached in a pane
//! of an outer 3.8 server, the same steps on both, and then the outer
//! pane's screen with its styles, the cursor and a format of the inner
//! server. `theme` is terminal and every style the modes draw with is
//! set, so the theme colours of 3.8's modes are fixed ANSI colours.
//! tree-mode-selection-style and tree-mode-border-style are set with -q,
//! as this build does not have them yet.
//!
//! The sessions, windows and panes are named and their panes print a
//! fixed text. Panes run explicit commands, never a shell. The terminal
//! is 80 by 24: in a pane of 12 rows or fewer 3.8's customize mode draws
//! nothing (ENG-459).
//!
//! A case in KNOWN differs from 3.8 for the reason of its issue, and
//! must differ (unless `TMUX_SERVER_BIN` makes both sides 3.8): remove
//! it from the list in the commit that makes it match. choose-client is not here, its lines show terminal names
//! that differ between runs (run D of the series).

use crate::harness;
use crate::overlays::{Case, Keys, Outcome, PLAIN, Pause, Resize, Run, Step, outcome};

/// The cases that differ from 3.8, with the issue that makes them match.
/// Run C of the series draws the mode tree as 3.8 (line prefixes in theme
/// colours, the selection and border styles), run E ports customize mode.
const KNOWN: &[(&str, &str)] = &[
    ("buffers", "ENG-401"),
    ("buffers_by_name", "ENG-401"),
    ("customize_mode", "ENG-174"),
    ("tree_expanded", "ENG-401"),
    ("tree_filtered", "ENG-401"),
    ("tree_moved_down_and_collapsed", "ENG-401"),
    ("tree_of_sessions", "ENG-401"),
    ("tree_of_windows", "ENG-401"),
    ("tree_searched", "ENG-401"),
    ("tree_tagged", "ENG-401"),
    ("tree_with_a_format", "ENG-401"),
    ("tree_without_preview", "ENG-401"),
    ("tree_zoomed", "ENG-401"),
];

/// The theme and the styles the modes draw with.
const LOOK: &[&[&str]] = &[
    &["set", "-s", "theme", "terminal"],
    &["set", "-g", "mode-style", "fg=black,bg=yellow"],
    &[
        "set",
        "-gq",
        "tree-mode-selection-style",
        "fg=black,bg=yellow",
    ],
    &["set", "-gq", "tree-mode-border-style", "fg=blue"],
    &["set", "-gq", "tree-mode-preview-style", "fg=red"],
    &["set", "-g", "status", "off"],
];

/// Session 0 with windows main and edit, session zed with a window of
/// two panes, session alpha, and three paste buffers. Every pane but the
/// first prints its name (the first prints "the pane").
const TREE: &[&[&str]] = &[
    &["rename-window", "-t", "0:0", "main"],
    &[
        "new-window",
        "-d",
        "-n",
        "edit",
        "printf 'edit pane'; exec sleep 1000",
    ],
    &[
        "new-session",
        "-d",
        "-s",
        "zed",
        "-n",
        "logs",
        "-x",
        "40",
        "-y",
        "12",
        "printf 'logs pane'; exec sleep 1000",
    ],
    &[
        "split-window",
        "-d",
        "-t",
        "zed:logs",
        "printf 'second'; exec sleep 1000",
    ],
    &[
        "new-session",
        "-d",
        "-s",
        "alpha",
        "-n",
        "work",
        "-x",
        "40",
        "-y",
        "12",
        "printf 'work pane'; exec sleep 1000",
    ],
    &["set-buffer", "-b", "first", "one line"],
    &["set-buffer", "-b", "second", "two\nlines"],
    &["set-buffer", "-b", "third", "three"],
];

/// The setup of every case: the look, then the tree.
fn setup() -> &'static [&'static [&'static str]] {
    LOOK.iter().chain(TREE).copied().collect::<Vec<_>>().leak()
}

/// The modes' line formats without times, which may change between the
/// runs on 3.8 and this build.
const BUFFER_FORMAT: &str = "#{buffer_size} bytes: #{buffer_sample}";

/// Runs `steps` on 3.8 and this build and wants the same outcome, or a
/// different one for a case in KNOWN. `TMUX_NET_SHOW=1` prints both
/// screens.
fn drawn_like_3_8(name: &str, steps: &[Step<'static>]) -> Outcome {
    let case = Case {
        setup: setup(),
        steps: steps.to_vec().leak(),
        ask: "#{pane_mode}",
        ..PLAIN
    };
    let want = outcome(&harness::reference_bin(), &case);
    let got = outcome(&harness::server_bin(), &case);
    if std::env::var_os("TMUX_NET_SHOW").is_some() {
        eprintln!(
            "3.8:\n{}\nthis:\n{}",
            want.screen.join("\n"),
            got.screen.join("\n")
        );
    }
    // With TMUX_SERVER_BIN set to 3.8 both sides are 3.8.
    let known = KNOWN
        .iter()
        .find(|(n, _)| *n == name)
        .filter(|_| harness::server_is_tmux_rs());
    match known {
        Some((_, issue)) => {
            // Both are in the same mode, only the drawing differs.
            assert_eq!(want.answer, got.answer, "{name}: the mode differs");
            assert_ne!(
                want, got,
                "{name} matches 3.8 now: remove it from KNOWN ({issue})"
            );
        }
        None => assert_eq!(want, got, "{name} differs from 3.8"),
    }
    want
}

/// Opens a mode with `open` on the first pane of an 80 by 24 terminal,
/// then types `keys`. In a pane of 12 rows or fewer 3.8's customize mode
/// draws nothing (ENG-459).
fn mode_like_3_8(
    name: &str,
    open: &'static [&'static str],
    keys: &'static [&'static str],
) -> Outcome {
    drawn_like_3_8(
        name,
        &[
            Resize(80, 24),
            Run(open),
            Pause(300),
            Keys(keys),
            Pause(200),
        ],
    )
}

#[test]
fn tree_of_sessions_like_3_8() {
    let o = mode_like_3_8(
        "tree_of_sessions",
        &["choose-tree", "-s", "-t", "0:0.0"],
        &[],
    );
    assert_eq!(o.answer, "tree-mode");
}

#[test]
fn tree_of_windows_like_3_8() {
    mode_like_3_8(
        "tree_of_windows",
        &["choose-tree", "-w", "-t", "0:0.0"],
        &[],
    );
}

#[test]
fn tree_expanded_like_3_8() {
    mode_like_3_8("tree_expanded", &["choose-tree", "-t", "0:0.0"], &["M-+"]);
}

#[test]
fn tree_moved_down_and_collapsed_like_3_8() {
    mode_like_3_8(
        "tree_moved_down_and_collapsed",
        &["choose-tree", "-t", "0:0.0"],
        &["j", "j", "-", "Down"],
    );
}

#[test]
fn tree_tagged_like_3_8() {
    mode_like_3_8(
        "tree_tagged",
        &["choose-tree", "-s", "-t", "0:0.0"],
        &["t", "j", "t"],
    );
}

#[test]
fn tree_without_preview_like_3_8() {
    mode_like_3_8(
        "tree_without_preview",
        &["choose-tree", "-N", "-t", "0:0.0"],
        &[],
    );
}

#[test]
fn tree_zoomed_like_3_8() {
    mode_like_3_8(
        "tree_zoomed",
        &["choose-tree", "-Z", "-w", "-t", "0:0.0"],
        &[],
    );
}

#[test]
fn tree_filtered_like_3_8() {
    mode_like_3_8(
        "tree_filtered",
        &[
            "choose-tree",
            "-f",
            "#{==:#{session_name},zed}",
            "-t",
            "0:0.0",
        ],
        &[],
    );
}

#[test]
fn tree_searched_like_3_8() {
    mode_like_3_8(
        "tree_searched",
        &["choose-tree", "-w", "-t", "0:0.0"],
        &["C-s", "work", "Enter"],
    );
}

#[test]
fn tree_with_a_format_like_3_8() {
    mode_like_3_8(
        "tree_with_a_format",
        &[
            "choose-tree",
            "-w",
            "-F",
            "#[fg=green]#{window_name}#[default] #{window_panes}",
            "-t",
            "0:0.0",
        ],
        &[],
    );
}

#[test]
fn buffers_like_3_8() {
    let o = mode_like_3_8(
        "buffers",
        &["choose-buffer", "-F", BUFFER_FORMAT, "-t", "0:0.0"],
        &[],
    );
    assert_eq!(o.answer, "buffer-mode");
}

#[test]
fn buffers_by_name_like_3_8() {
    mode_like_3_8(
        "buffers_by_name",
        &[
            "choose-buffer",
            "-O",
            "name",
            "-F",
            BUFFER_FORMAT,
            "-t",
            "0:0.0",
        ],
        &["j"],
    );
}

#[test]
fn customize_mode_like_3_8() {
    let o = mode_like_3_8(
        "customize_mode",
        &[
            "customize-mode",
            "-f",
            "#{m:*-index,#{option_name}}",
            "-t",
            "0:0.0",
        ],
        &[],
    );
    assert_eq!(o.answer, "options-mode");
}
