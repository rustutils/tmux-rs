//! switch-mode against tmux 3.8: the sessions or windows listed, the
//! search narrowing and ranking them with the matched characters shown,
//! moving, choosing with Enter or a double click, leaving, -Z, -F, a
//! command of our own, and the prefix `Tab` and `BTab` bindings that open it
//! in a floating pane.
//!
//! The cases run with the runner of `overlays.rs`: the same setup and
//! steps on 3.8 and on this build, each client attached in a pane of an
//! outer 3.8 server, and the same screen (styles included), cursor and
//! answer wanted. The styles the mode draws with are set, because 3.8's
//! defaults are theme colours.

use crate::choose_modes::LOOK;
use crate::overlays::{Case, Keys, PLAIN, Pause, Resize, Run, Step, Type, like_3_8};

/// Session 0 with windows main and edit, sessions beta and gamma, styles
/// for the prompt and the matches, the mouse on.
const SETUP: &[&[&str]] = &[
    &["set", "-g", "message-style", "fg=white,bg=blue"],
    &["set", "-g", "switch-mode-match-style", "fg=black,bg=cyan"],
    &["set", "-g", "mouse", "on"],
    &["set", "-g", "display-time", "0"],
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
        "beta",
        "-n",
        "bwin",
        "printf 'beta pane'; exec sleep 1000",
    ],
    &[
        "new-session",
        "-d",
        "-s",
        "gamma",
        "-n",
        "gwin",
        "printf 'gamma pane'; exec sleep 1000",
    ],
    &[
        "new-window",
        "-d",
        "-t",
        "gamma",
        "-n",
        "glog",
        "printf 'log pane'; exec sleep 1000",
    ],
];

/// What every case asks at the end: the client's place, each pane's mode
/// in the client's window and what a command of our own was given.
const ASK: &str = "#{client_session}:#{window_index} #{window_zoomed_flag} #{P:#{pane_index}=#{pane_mode},#{pane_floating_flag} }#{@chosen}";

/// The command of our own: keeps what it was given.
const CHOSEN: &str = "set -g @chosen '%%'";

/// Runs `steps` after the setup and wants what 3.8 shows.
fn switch_like_3_8(steps: &[Step<'_>]) {
    let setup: Vec<&[&str]> = LOOK.iter().chain(SETUP).copied().collect();
    let mut all = vec![Resize(80, 24)];
    all.extend_from_slice(steps);
    all.push(Pause(300));
    like_3_8(Case {
        setup: &setup,
        steps: &all,
        ask: ASK,
        ..PLAIN
    });
}

const SESSIONS: &[&str] = &["switch-mode", "-t", "0:0.0"];
const WINDOWS: &[&str] = &["switch-mode", "-w", "-t", "0:0.0"];

#[test]
fn sessions_listed_like_3_8() {
    switch_like_3_8(&[Run(SESSIONS)]);
}

#[test]
fn windows_listed_like_3_8() {
    switch_like_3_8(&[Run(WINDOWS)]);
}

#[test]
fn a_search_ranks_and_marks_matches_like_3_8() {
    switch_like_3_8(&[Run(WINDOWS), Pause(200), Keys(&["g", "w"])]);
}

#[test]
fn a_search_edited_like_3_8() {
    switch_like_3_8(&[
        Run(WINDOWS),
        Pause(200),
        Keys(&["e", "x", "BSpace", "Left", "m", "Right", "Home", "End"]),
    ]);
}

#[test]
fn nothing_matches_and_enter_stays_like_3_8() {
    switch_like_3_8(&[
        Run(WINDOWS),
        Pause(200),
        Keys(&["z", "z", "z", "Up", "Enter"]),
    ]);
}

#[test]
fn moving_wraps_round_like_3_8() {
    switch_like_3_8(&[
        Run(WINDOWS),
        Pause(200),
        Keys(&["Up", "Up", "Down", "C-p", "C-k", "C-n", "C-j", "C-j"]),
    ]);
}

#[test]
fn pages_in_a_small_pane_like_3_8() {
    let split: &[&str] = &[
        "split-window",
        "-d",
        "-l",
        "3",
        "-t",
        "0:0.0",
        "exec sleep 1000",
    ];
    let small: &[&str] = &["switch-mode", "-w", "-t", "0:0.1"];
    switch_like_3_8(&[
        Run(split),
        Run(small),
        Pause(200),
        Run(&[
            "send-keys",
            "-t",
            "0:0.1",
            "NPage",
            "NPage",
            "PPage",
            "Down",
        ]),
    ]);
}

#[test]
fn enter_switches_to_a_session_like_3_8() {
    switch_like_3_8(&[Run(SESSIONS), Pause(200), Keys(&["g", "a", "m", "Enter"])]);
}

#[test]
fn enter_switches_to_a_window_like_3_8() {
    switch_like_3_8(&[
        Run(WINDOWS),
        Pause(200),
        Keys(&["e", "d", "i", "t", "Enter"]),
    ]);
}

#[test]
fn a_format_and_command_of_our_own_like_3_8() {
    let own: &[&str] = &[
        "switch-mode",
        "-w",
        "-F",
        "#{window_name}!",
        "-t",
        "0:0.0",
        CHOSEN,
    ];
    switch_like_3_8(&[Run(own), Pause(200), Keys(&["l", "o", "g", "Enter"])]);
}

#[test]
fn a_command_that_does_not_parse_like_3_8() {
    let own: &[&str] = &["switch-mode", "-t", "0:0.0", "set -g @chosen '"];
    switch_like_3_8(&[Run(own), Pause(200), Keys(&["Enter"])]);
}

#[test]
fn leaving_keys_like_3_8() {
    for key in ["Escape", "C-c", "C-g", "q"] {
        switch_like_3_8(&[Run(SESSIONS), Pause(200), Keys(&[key])]);
    }
}

#[test]
fn zoomed_while_open_like_3_8() {
    let split: &[&str] = &["split-window", "-d", "-t", "0:0.0", "exec sleep 1000"];
    let zoomed: &[&str] = &["switch-mode", "-Z", "-t", "0:0.0"];
    switch_like_3_8(&[Run(split), Run(zoomed), Pause(200)]);
}

#[test]
fn unzoomed_after_like_3_8() {
    let split: &[&str] = &["split-window", "-d", "-t", "0:0.0", "exec sleep 1000"];
    let zoomed: &[&str] = &["switch-mode", "-Z", "-t", "0:0.0"];
    switch_like_3_8(&[Run(split), Run(zoomed), Pause(200), Keys(&["Escape"])]);
}

#[test]
fn resized_like_3_8() {
    switch_like_3_8(&[Run(WINDOWS), Pause(200), Keys(&["Up"]), Resize(60, 6)]);
}

#[test]
fn the_wheel_and_a_click_like_3_8() {
    switch_like_3_8(&[
        Run(WINDOWS),
        Pause(200),
        Type("\x1b[<65;5;3M"),
        Type("\x1b[<65;5;3M"),
        Type("\x1b[<64;5;3M"),
        Pause(100),
        Type("\x1b[<0;5;4M"),
        Type("\x1b[<0;5;4m"),
    ]);
}

#[test]
fn a_double_click_chooses_like_3_8() {
    switch_like_3_8(&[
        Run(WINDOWS),
        Pause(200),
        Type("\x1b[<0;5;3M"),
        Type("\x1b[<0;5;3m"),
        Type("\x1b[<0;5;3M"),
        Type("\x1b[<0;5;3m"),
    ]);
}

#[test]
fn a_click_on_the_prompt_like_3_8() {
    switch_like_3_8(&[
        Run(WINDOWS),
        Pause(200),
        Keys(&["g", "w", "i", "n"]),
        Pause(100),
        Type("\x1b[<0;11;24M"),
        Type("\x1b[<0;11;24m"),
        Keys(&["X"]),
    ]);
}

#[test]
fn prefix_tab_opens_the_windows_like_3_8() {
    switch_like_3_8(&[Keys(&["C-b", "Tab"]), Pause(300)]);
}

#[test]
fn prefix_btab_opens_the_sessions_and_goes_away_like_3_8() {
    switch_like_3_8(&[
        Keys(&["C-b", "BTab"]),
        Pause(300),
        Keys(&["b", "e", "Enter"]),
    ]);
}

#[test]
fn prefix_tab_left_with_escape_like_3_8() {
    switch_like_3_8(&[Keys(&["C-b", "Tab"]), Pause(300), Keys(&["Escape"])]);
}
