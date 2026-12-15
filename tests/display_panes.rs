//! display-panes as 3.8 has it: a pane mode (panes-mode, window-panes.c)
//! that zooms the pane and draws a map of the window in it, with each
//! pane's contents, its number and display-panes-format. A key, a letter
//! or a click runs the template for that pane. Every case runs on 3.8
//! and this build through the overlays net (each attached in a pane of
//! an outer 3.8 server) and wants the same screen and answer.
//!
//! The panes run printf then sleep, never a shell: keys that the mode
//! does not take reach them.

use crate::overlays::{Case, Keys, Outcome, PLAIN, Pause, Run, Step, Try, Type, like_3_8};

/// Panes of their own text (the window is named main, the session is
/// the server's only one): the first pane prints "zero", the setup
/// splits off "one" to the right and "two" below it.
const THREE: &[&[&str]] = &[
    &[
        "split-window",
        "-h",
        "-t",
        "main",
        "printf one; exec sleep 1000",
    ],
    &[
        "split-window",
        "-v",
        "-t",
        "main",
        "printf two; exec sleep 1000",
    ],
    &["select-pane", "-t", "main.0"],
];

/// What every case asks: the active pane, its mode, whether the window
/// is zoomed, how many panes and @x (set by templates and hooks).
const ASK: &str = "#{pane_index} #{pane_mode} #{window_zoomed_flag} #{window_panes} #{@x}";

/// The first pane prints "zero" and the setup's panes are made, after
/// the map's border style is set.
fn case<'a>(setup: &'a [&'a [&'a str]], steps: &'a [Step<'a>]) -> Case<'a> {
    Case {
        setup,
        pane: "printf zero; exec sleep 1000",
        steps,
        ask: ASK,
        ..PLAIN
    }
}

/// Runs `steps` after THREE and `more` setup, like 3.8.
fn three_like_3_8(more: &[&[&str]], steps: &[Step<'_>]) -> Outcome {
    let setup: Vec<&[&str]> = THREE.iter().chain(more).copied().collect();
    like_3_8(case(&setup, steps))
}

const SHOW: Step<'static> = Run(&["display-panes", "-d", "0", "-t", "main"]);

// What the mode draws.

#[test]
fn the_map_of_three_panes_like_3_8() {
    let o = three_like_3_8(&[], &[SHOW, Pause(300)]);
    assert!(o.answer.starts_with("0 panes-mode 1 3"), "{}", o.answer);
}

/// The number colours are formats: 3.8's theme colours by default
/// (themeblue and themered), or a format expanded for each pane.
#[test]
fn number_colours_are_formats_like_3_8() {
    three_like_3_8(
        &[
            &["set", "-gu", "display-panes-colour"],
            &["set", "-gu", "display-panes-active-colour"],
        ],
        &[SHOW, Pause(300)],
    );
    three_like_3_8(
        &[&[
            "set",
            "-g",
            "display-panes-colour",
            "#{?#{==:#{pane_index},2},green,magenta}",
        ]],
        &[SHOW, Pause(300)],
    );
}

/// The clock's colour is a format for its pane too. The time may move
/// on between the two runs, so what is compared is the set of styles
/// the screen draws with, and that the big digits are there.
#[test]
fn the_clock_colour_is_a_format_like_3_8() {
    use std::collections::BTreeSet;

    use crate::harness;
    use crate::overlays::outcome;
    let styles = |bin: &std::path::Path, case: &Case<'_>| {
        let screen = outcome(bin, case).screen.join("\n");
        assert!(screen.contains('#'), "{screen:?}");
        screen
            .split('\x1b')
            .skip(1)
            .filter_map(|e| e.find('m').map(|end| e[..=end].to_string()))
            .collect::<BTreeSet<_>>()
    };
    let colours: [&[&str]; 2] = [
        &[
            "set",
            "-g",
            "clock-mode-colour",
            "#{?pane_active,red,green}",
        ],
        &["set", "-gu", "clock-mode-colour"],
    ];
    for colour in colours {
        let setup = [colour];
        let steps = [Run(&["clock-mode", "-t", "main"]), Pause(300)];
        let case = case(&setup, &steps);
        let want = styles(&harness::reference_bin(), &case);
        assert_eq!(styles(&harness::server_bin(), &case), want);
    }
}

/// 3.8's clock styles with seconds, in a pane too narrow for the big
/// clock, so the time is text with seconds (and AM or PM). The seconds
/// change while the screens are taken, so each digit is masked.
#[test]
fn clock_styles_with_seconds_like_3_8() {
    use crate::harness;
    use crate::overlays::outcome;
    for style in ["12-with-seconds", "24-with-seconds"] {
        let setup: [&[&str]; 3] = [
            &["set", "-g", "clock-mode-style", style],
            &["set", "-g", "clock-mode-colour", "yellow"],
            &[
                "split-window",
                "-h",
                "-l",
                "20",
                "-t",
                "main",
                "exec sleep 1000",
            ],
        ];
        let steps = [Run(&["clock-mode", "-t", "main.1"]), Pause(300)];
        let case = case(&setup, &steps);
        let masked = |bin: &std::path::Path| {
            outcome(bin, &case)
                .screen
                .join("\n")
                .chars()
                .map(|c| if c.is_ascii_digit() { '9' } else { c })
                .collect::<String>()
        };
        let want = masked(&harness::reference_bin());
        let got = masked(&harness::server_bin());
        assert_eq!(got, want, "{style}");
        assert!(want.contains(":99:99"), "{want:?}");
    }
}

#[test]
fn two_panes_side_by_side_like_3_8() {
    let o = like_3_8(case(
        &[&[
            "split-window",
            "-h",
            "-t",
            "main",
            "printf one; exec sleep 1000",
        ]],
        &[SHOW, Pause(300)],
    ));
    assert!(o.answer.contains("panes-mode"), "{}", o.answer);
}

#[test]
fn twelve_panes_with_letters_like_3_8() {
    let mut setup: Vec<&[&str]> = Vec::new();
    for _ in 0..11 {
        setup.push(&["split-window", "-t", "main", "exec sleep 1000"]);
        setup.push(&["select-layout", "-t", "main", "tiled"]);
    }
    let o = like_3_8(case(&setup, &[SHOW, Pause(300)]));
    assert!(o.answer.ends_with("1 12"), "{}", o.answer);
}

#[test]
fn a_pane_status_line_like_3_8() {
    three_like_3_8(
        &[&["set", "-g", "pane-border-status", "top"]],
        &[SHOW, Pause(300)],
    );
}

#[test]
fn a_pane_status_line_at_the_bottom_like_3_8() {
    three_like_3_8(
        &[&["set", "-g", "pane-border-status", "bottom"]],
        &[SHOW, Pause(300)],
    );
}

#[test]
fn without_zoom_the_map_is_scaled_into_the_pane_like_3_8() {
    let o = three_like_3_8(
        &[],
        &[
            Run(&["display-panes", "-Z", "-d", "0", "-t", "main"]),
            Pause(300),
        ],
    );
    assert!(o.answer.starts_with("0 panes-mode 0 3"), "{}", o.answer);
}

#[test]
fn a_zoomed_window_stays_zoomed_like_3_8() {
    let o = three_like_3_8(
        &[&["resize-pane", "-Z", "-t", "main.0"]],
        &[SHOW, Pause(300), Keys(&["q"]), Pause(300)],
    );
    assert!(o.answer.starts_with("0  1 3"), "{}", o.answer);
}

#[test]
fn the_format_and_border_style_like_3_8() {
    three_like_3_8(
        &[
            &[
                "set",
                "-g",
                "display-panes-format",
                "#[align=centre]<#{pane_index}:#{pane_width}>",
            ],
            &[
                "set",
                "-g",
                "display-panes-border-style",
                "fg=magenta,bg=black",
            ],
        ],
        &[SHOW, Pause(300)],
    );
}

#[test]
fn an_empty_format_like_3_8() {
    three_like_3_8(
        &[&["set", "-g", "display-panes-format", ""]],
        &[SHOW, Pause(300)],
    );
}

#[test]
fn another_window_with_s_like_3_8() {
    let o = three_like_3_8(
        &[
            &[
                "new-window",
                "-d",
                "-t",
                ":1",
                "printf other; exec sleep 1000",
            ],
            &[
                "split-window",
                "-d",
                "-h",
                "-t",
                ":1",
                "printf right; exec sleep 1000",
            ],
        ],
        &[
            Run(&["display-panes", "-d", "0", "-s", ":1", "-t", "main"]),
            Pause(300),
        ],
    );
    assert!(o.answer.contains("panes-mode"), "{}", o.answer);
}

#[test]
fn a_resize_draws_the_map_again_like_3_8() {
    three_like_3_8(
        &[],
        &[
            SHOW,
            Pause(300),
            crate::overlays::Resize(60, 16),
            Pause(500),
        ],
    );
}

// Keys and clicks.

#[test]
fn a_number_selects_its_pane_like_3_8() {
    let o = three_like_3_8(&[], &[SHOW, Pause(300), Keys(&["2"]), Pause(300)]);
    assert!(o.answer.starts_with("2  0 3"), "{}", o.answer);
}

#[test]
fn a_letter_selects_pane_ten_like_3_8() {
    let mut setup: Vec<&[&str]> = Vec::new();
    for _ in 0..11 {
        setup.push(&["split-window", "-t", "main", "exec sleep 1000"]);
        setup.push(&["select-layout", "-t", "main", "tiled"]);
    }
    setup.push(&["select-pane", "-t", "main.0"]);
    let o = like_3_8(case(&setup, &[SHOW, Pause(300), Keys(&["a"]), Pause(300)]));
    assert!(o.answer.starts_with("10  0 12"), "{}", o.answer);
}

#[test]
fn a_number_without_a_pane_leaves_like_3_8() {
    let o = three_like_3_8(&[], &[SHOW, Pause(300), Keys(&["7"]), Pause(300)]);
    assert!(o.answer.starts_with("0  0 3"), "{}", o.answer);
}

#[test]
fn escape_and_q_leave_like_3_8() {
    let o = three_like_3_8(&[], &[SHOW, Pause(300), Keys(&["Escape"]), Pause(700)]);
    assert!(o.answer.starts_with("0  0 3"), "{}", o.answer);
    let o = three_like_3_8(&[], &[SHOW, Pause(300), Keys(&["q"]), Pause(300)]);
    assert!(o.answer.starts_with("0  0 3"), "{}", o.answer);
}

#[test]
fn another_key_leaves_like_3_8() {
    let o = three_like_3_8(&[], &[SHOW, Pause(300), Keys(&["x"]), Pause(300)]);
    assert!(o.answer.starts_with("0  0 3"), "{}", o.answer);
}

#[test]
fn n_ignores_keys_like_3_8() {
    let o = three_like_3_8(
        &[],
        &[
            Run(&["display-panes", "-N", "-d", "0", "-t", "main"]),
            Pause(300),
            Keys(&["2", "x"]),
            Pause(300),
        ],
    );
    assert!(o.answer.starts_with("0 panes-mode 1 3"), "{}", o.answer);
    let o = three_like_3_8(
        &[],
        &[
            Run(&["display-panes", "-N", "-d", "0", "-t", "main"]),
            Pause(300),
            Keys(&["q"]),
            Pause(300),
        ],
    );
    assert!(o.answer.starts_with("0  0 3"), "{}", o.answer);
}

#[test]
fn a_click_selects_the_pane_under_it_like_3_8() {
    // Column 30, row 10 (one based) is in pane 2, bottom right.
    let o = three_like_3_8(
        &[&["set", "-g", "mouse", "on"]],
        &[
            SHOW,
            Pause(300),
            Type("\x1b[<0;30;10M\x1b[<0;30;10m"),
            Pause(700),
        ],
    );
    assert!(o.answer.starts_with("2  0 3"), "{}", o.answer);
}

#[test]
fn a_template_runs_for_the_chosen_pane_like_3_8() {
    let o = three_like_3_8(
        &[],
        &[
            Run(&["display-panes", "-d", "0", "-t", "main", "set -g @x '%%'"]),
            Pause(300),
            Keys(&["1"]),
            Pause(300),
        ],
    );
    assert!(o.answer.starts_with("0  0 3 %1"), "{}", o.answer);
}

#[test]
fn k_kills_the_pane_when_the_mode_ends_like_3_8() {
    let o = three_like_3_8(
        &[],
        &[
            Run(&["display-panes", "-k", "-d", "0", "-t", "main"]),
            Pause(300),
            Keys(&["q"]),
            Pause(300),
        ],
    );
    assert!(o.answer.contains(" 2"), "{}", o.answer);
}

// The timer and other modes.

#[test]
fn the_mode_ends_after_its_time_like_3_8() {
    let o = three_like_3_8(
        &[],
        &[
            Run(&["display-panes", "-d", "300", "-t", "main"]),
            Pause(1000),
        ],
    );
    assert!(o.answer.starts_with("0  0 3"), "{}", o.answer);
}

#[test]
fn display_panes_time_like_3_8() {
    let o = three_like_3_8(
        &[&["set", "-g", "display-panes-time", "300"]],
        &[Run(&["display-panes", "-t", "main"]), Pause(1000)],
    );
    assert!(o.answer.starts_with("0  0 3"), "{}", o.answer);
}

#[test]
fn another_mode_replaces_it_like_3_8() {
    // NO_STACK: copy mode takes its place (and the panes mode's end
    // unzooms the window), and leaving copy mode leaves no mode behind.
    let o = three_like_3_8(
        &[],
        &[
            SHOW,
            Pause(300),
            Run(&["copy-mode", "-t", "main"]),
            Pause(300),
        ],
    );
    assert!(o.answer.starts_with("0 copy-mode 0 3"), "{}", o.answer);
    let o = three_like_3_8(
        &[],
        &[
            SHOW,
            Pause(300),
            Run(&["copy-mode", "-t", "main"]),
            Run(&["send", "-X", "-t", "main", "cancel"]),
            Pause(300),
        ],
    );
    assert!(o.answer.starts_with("0  "), "{}", o.answer);
}

#[test]
fn display_panes_over_copy_mode_like_3_8() {
    three_like_3_8(&[], &[Run(&["copy-mode", "-t", "main"]), SHOW, Pause(300)]);
}

#[test]
fn errors_and_hooks_like_3_8() {
    let o = three_like_3_8(
        &[&["set-hook", "-g", "after-display-panes", "set -g @x hook"]],
        &[
            Try(&["display-panes", "-d", "x", "-t", "main"]),
            Try(&["display-panes", "-b", "-t", "main"]),
            Try(&["display-panes", "-d", "0", "-t", "main"]),
            Pause(300),
            // Nothing, not even the error, while the pane shows the mode.
            Try(&["display-panes", "-d", "x", "-t", "main"]),
        ],
    );
    assert_eq!(o.tried.len(), 4);
    assert!(o.answer.ends_with("hook"), "{}", o.answer);
}

/// Another mode over panes-mode started with -k: the mode's end kills
/// the pane, and nothing starts in it. 3.8 goes on with the freed pane
/// and its server crashes, so this runs on this build only.
#[test]
fn another_mode_after_k_kills_the_pane() {
    use crate::harness::{self, TmuxTestHarness};
    let mut h = TmuxTestHarness::with_bin(harness::cargo_bin());
    h.new_session()
        .args(["-s", "main", "-x", "80", "-y", "24", "exec sleep 1000"])
        .run()
        .assert_success();
    let run = |args: &[&str]| h.cmd().args(args.iter().copied()).run();
    run(&["split-window", "-d", "-t", "main", "exec sleep 1000"]).assert_success();
    run(&["display-panes", "-k", "-d", "0", "-t", "main.0"]).assert_success();
    run(&["copy-mode", "-t", "main.0"]).assert_success();
    let panes = run(&[
        "list-panes",
        "-t",
        "main",
        "-F",
        "#{pane_index}:#{pane_mode}:",
    ]);
    panes.assert_success();
    assert_eq!(panes.stdout_trimmed(), "0::");
}

/// run-shell's output starts view mode, which leaves a display-panes
/// -k and so kills the pane: the output goes nowhere. 3.8 writes it
/// into the freed pane.
#[test]
fn view_mode_after_k_kills_the_pane() {
    use crate::harness::{self, TmuxTestHarness};
    let mut h = TmuxTestHarness::with_bin(harness::cargo_bin());
    h.new_session()
        .args(["-s", "main", "-x", "80", "-y", "24", "exec sleep 1000"])
        .run()
        .assert_success();
    let run = |args: &[&str]| h.cmd().args(args.iter().copied()).run();
    run(&["split-window", "-d", "-t", "main", "exec sleep 1000"]).assert_success();
    run(&["display-panes", "-k", "-d", "0", "-t", "main.0"]).assert_success();
    run(&["run-shell", "-t", "main.0", "echo out"]).assert_success();
    let panes = run(&[
        "list-panes",
        "-t",
        "main",
        "-F",
        "#{pane_index}:#{pane_mode}:",
    ]);
    panes.assert_success();
    assert_eq!(panes.stdout_trimmed(), "0::");
}
