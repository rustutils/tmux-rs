//! The status line and messages on it, checked against tmux 3.8: one
//! and several lines, the line at the top, messages with their timeout,
//! message-line, a message over an open prompt, keys during a message,
//! clicks on the ranges of the line and changes while a message shows.
//!
//! The cases run with the runner of `overlays.rs`: the same setup and
//! steps on 3.8 and on this build, each client attached in a pane of an
//! outer 3.8 server, and the same screen (styles included), cursor and
//! answer wanted. How a line is laid out (`format_draw`) is in
//! `status_draw.rs`.
//!
//! Every style used is set here, because 3.8's defaults are theme
//! colours. The window's pane runs sleep, never a shell.

use super::overlays::{Case, Keys, Outcome, PLAIN, Pause, Resize, Run, Step, Type, like_3_8};

/// A status line with styles of our own and fixed text left and right.
const STATUS: &[&[&str]] = &[
    &["set", "-g", "status", "on"],
    &["set", "-g", "status-style", "bg=green,fg=black"],
    &["set", "-g", "status-left", "[left]"],
    &["set", "-g", "status-right", "[right]"],
    &["set", "-g", "message-style", "bg=yellow,fg=black"],
    &["set", "-g", "message-command-style", "bg=cyan,fg=black"],
];

/// `STATUS` followed by `more`.
fn setup<'a>(more: &[&'a [&'a str]]) -> Vec<&'a [&'a str]> {
    STATUS.iter().chain(more).copied().collect()
}

/// Runs `steps` after `more` setup, wants what 3.8 shows and returns it.
fn status_like_3_8(more: &[&[&str]], steps: &[Step<'_>], ask: &str) -> Outcome {
    let setup = setup(more);
    like_3_8(Case {
        setup: &setup,
        steps,
        ask,
        ..PLAIN
    })
}

/// The screen of `out` as text without styles.
fn text(out: &Outcome) -> String {
    let mut plain = String::new();
    for line in &out.screen {
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                // Skip to the end of the sequence.
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else {
                plain.push(c);
            }
        }
        plain.push('\n');
    }
    plain
}

/// Wants `want` on the screen of `out`.
fn shows(out: &Outcome, want: &str) {
    let text = text(out);
    assert!(text.contains(want), "{want:?} is not shown:\n{text}");
}

/// Wants `want` not on the screen of `out`.
fn lacks(out: &Outcome, want: &str) {
    let text = text(out);
    assert!(!text.contains(want), "{want:?} is shown:\n{text}");
}

/// Three status lines, the two below the first from status-format.
const THREE_LINES: &[&[&str]] = &[
    &["set", "-g", "status", "3"],
    &[
        "set",
        "-g",
        "status-format[1]",
        "#[fg=red]second #{session_name}",
    ],
    &["set", "-g", "status-format[2]", "#[align=right]third"],
];

// Lines.

#[test]
fn one_status_line_like_3_8() {
    let out = status_like_3_8(&[], &[], "");
    shows(&out, "[left]");
    shows(&out, "[right]");
}

#[test]
fn three_status_lines_like_3_8() {
    let out = status_like_3_8(THREE_LINES, &[], "");
    shows(&out, "second 0");
    shows(&out, "third");
}

#[test]
fn five_status_lines_with_one_missing_format_like_3_8() {
    let out = status_like_3_8(
        &[
            &["set", "-g", "status", "5"],
            &["set", "-g", "status-format[1]", "one"],
            &["set", "-g", "status-format[3]", "three"],
            &["set", "-gu", "status-format[2]"],
            &["set", "-g", "status-format[4]", "#[bg=blue]four"],
        ],
        &[],
        "",
    );
    shows(&out, "three");
    shows(&out, "four");
}

#[test]
fn status_at_the_top_like_3_8() {
    let out = status_like_3_8(&[&["set", "-g", "status-position", "top"]], &[], "");
    assert!(text(&out).starts_with("[left]"), "{}", text(&out));
}

#[test]
fn three_status_lines_at_the_top_like_3_8() {
    let more: Vec<&[&str]> = THREE_LINES
        .iter()
        .copied()
        .chain([&["set", "-g", "status-position", "top"][..]])
        .collect();
    let out = status_like_3_8(&more, &[], "");
    assert!(text(&out).starts_with("[left]"), "{}", text(&out));
}

#[test]
fn status_turned_off_and_on_like_3_8() {
    let out = status_like_3_8(
        &[],
        &[
            Run(&["set", "-g", "status", "off"]),
            Pause(200),
            // 3.8's default second line is its pane list (ENG-158).
            Run(&["set", "-g", "status-format[1]", "second"]),
            Run(&["set", "-g", "status", "2"]),
        ],
        "",
    );
    shows(&out, "second");
}

#[test]
fn status_lines_after_a_resize_like_3_8() {
    let out = status_like_3_8(THREE_LINES, &[Resize(30, 9)], "");
    shows(&out, "third");
}

// Messages.

#[test]
fn message_over_the_status_line_like_3_8() {
    let out = status_like_3_8(
        &[],
        &[Run(&[
            "display-message",
            "-c",
            "CLIENT",
            "-d",
            "0",
            "a #[fg=red]message",
        ])],
        "",
    );
    shows(&out, "a message");
    lacks(&out, "[left]");
}

#[test]
fn message_goes_after_its_delay_like_3_8() {
    let out = status_like_3_8(
        &[],
        &[
            Run(&["display-message", "-c", "CLIENT", "-d", "300", "short"]),
            Pause(800),
        ],
        "#{client_flags}",
    );
    lacks(&out, "short");
    shows(&out, "[left]");
}

#[test]
fn message_with_the_status_line_at_the_top_like_3_8() {
    let out = status_like_3_8(
        &[&["set", "-g", "status-position", "top"]],
        &[Run(&[
            "display-message",
            "-c",
            "CLIENT",
            "-d",
            "0",
            "at the top",
        ])],
        "",
    );
    assert!(text(&out).starts_with("at the top"), "{}", text(&out));
}

#[test]
fn message_on_message_line_one_of_three_like_3_8() {
    let more: Vec<&[&str]> = THREE_LINES
        .iter()
        .copied()
        .chain([&["set", "-g", "message-line", "1"][..]])
        .collect();
    let out = status_like_3_8(
        &more,
        &[Run(&[
            "display-message",
            "-c",
            "CLIENT",
            "-d",
            "0",
            "on line one",
        ])],
        "",
    );
    shows(&out, "on line one");
    shows(&out, "third");
    lacks(&out, "second 0");
}

#[test]
fn message_line_past_the_last_line_like_3_8() {
    let more: Vec<&[&str]> = THREE_LINES
        .iter()
        .copied()
        .chain([
            &["set", "-g", "message-line", "4"][..],
            &["set", "-g", "status-position", "top"][..],
        ])
        .collect();
    let out = status_like_3_8(
        &more,
        &[Run(&[
            "display-message",
            "-c",
            "CLIENT",
            "-d",
            "0",
            "on the last line",
        ])],
        "",
    );
    shows(&out, "on the last line");
    shows(&out, "second 0");
}

#[test]
fn message_with_the_status_line_off_like_3_8() {
    let out = status_like_3_8(
        &[&["set", "-g", "status", "off"]],
        &[Run(&[
            "display-message",
            "-c",
            "CLIENT",
            "-d",
            "0",
            "no status line",
        ])],
        "",
    );
    shows(&out, "no status line");
}

#[test]
fn message_over_an_open_prompt_like_3_8() {
    let out = status_like_3_8(
        &[],
        &[
            Run(&[
                "command-prompt",
                "-b",
                "-t",
                "CLIENT",
                "-p",
                "cmd",
                "-I",
                "typed",
            ]),
            Pause(200),
            Run(&[
                "display-message",
                "-c",
                "CLIENT",
                "-d",
                "0",
                "over the prompt",
            ]),
        ],
        "",
    );
    shows(&out, "over the prompt");
}

#[test]
fn prompt_comes_back_after_a_message_like_3_8() {
    let out = status_like_3_8(
        &[],
        &[
            Run(&[
                "command-prompt",
                "-b",
                "-t",
                "CLIENT",
                "-p",
                "cmd",
                "-I",
                "typed",
            ]),
            Pause(200),
            Run(&[
                "display-message",
                "-c",
                "CLIENT",
                "-d",
                "300",
                "over the prompt",
            ]),
            Pause(800),
        ],
        "",
    );
    shows(&out, "typed");
    lacks(&out, "over the prompt");
}

#[test]
fn a_key_clears_a_message_like_3_8() {
    let out = status_like_3_8(
        &[],
        &[
            Run(&[
                "display-message",
                "-c",
                "CLIENT",
                "-d",
                "5000",
                "cleared by a key",
            ]),
            Pause(200),
            Keys(&["x"]),
        ],
        "",
    );
    lacks(&out, "cleared by a key");
}

#[test]
fn dash_n_keeps_a_message_over_a_key_like_3_8() {
    let out = status_like_3_8(
        &[],
        &[
            Run(&[
                "display-message",
                "-N",
                "-c",
                "CLIENT",
                "-d",
                "5000",
                "kept",
            ]),
            Pause(200),
            Keys(&["x"]),
        ],
        "",
    );
    shows(&out, "kept");
}

#[test]
fn dash_n_without_a_delay_like_3_8() {
    // -d 0 waits for a key, and -N is not kept then.
    let out = status_like_3_8(
        &[],
        &[
            Run(&[
                "display-message",
                "-N",
                "-c",
                "CLIENT",
                "-d",
                "0",
                "until a key",
            ]),
            Pause(200),
            Keys(&["x"]),
        ],
        "",
    );
    lacks(&out, "until a key");
}

#[test]
fn error_of_a_binding_shows_its_hashes_like_3_8() {
    // An error is a message with its styles ignored, so the # shows. It
    // stays until a key (display-time 0): with the default of 750ms it
    // could go while a busy machine waited for the screen to settle.
    let out = status_like_3_8(
        &[
            &["set", "-g", "display-time", "0"],
            &[
                "bind",
                "-n",
                "F5",
                "select-window",
                "-t",
                "#{nosuch}#[fg=red]x",
            ],
        ],
        &[Keys(&["F5"])],
        "",
    );
    shows(&out, "#[fg=red]x");
}

#[test]
fn status_position_changed_during_a_message_like_3_8() {
    let out = status_like_3_8(
        &[],
        &[
            Run(&["display-message", "-c", "CLIENT", "-d", "0", "moved"]),
            Pause(200),
            Run(&["set", "-g", "status-position", "top"]),
        ],
        "",
    );
    shows(&out, "moved");
}

#[test]
fn status_lines_changed_during_a_message_like_3_8() {
    let more: Vec<&[&str]> = THREE_LINES
        .iter()
        .copied()
        .chain([&["set", "-g", "message-line", "2"][..]])
        .collect();
    let out = status_like_3_8(
        &more,
        &[
            Run(&["display-message", "-c", "CLIENT", "-d", "0", "fewer lines"]),
            Pause(200),
            Run(&["set", "-g", "status", "2"]),
        ],
        "",
    );
    shows(&out, "fewer lines");
}

#[test]
fn resize_during_a_message_like_3_8() {
    let out = status_like_3_8(
        &[],
        &[
            Run(&[
                "display-message",
                "-c",
                "CLIENT",
                "-d",
                "0",
                "a message that is long enough to be cut",
            ]),
            Pause(200),
            Resize(20, 8),
        ],
        "",
    );
    shows(&out, "a message");
}

#[test]
fn message_style_aligned_right_like_3_8() {
    let out = status_like_3_8(
        &[&[
            "set",
            "-g",
            "message-style",
            "bg=yellow,fg=black,align=right",
        ]],
        &[Run(&[
            "display-message",
            "-c",
            "CLIENT",
            "-d",
            "0",
            "right",
        ])],
        "",
    );
    shows(&out, "right");
}

// Clicks on the ranges of the line.

/// Mouse on, a status line with left, right, window and user ranges,
/// and bindings that store which range a click hit.
const RANGES: &[&[&str]] = &[
    &["set", "-g", "mouse", "on"],
    &["new-window", "-d", "-n", "two", "sleep 1000"],
    &[
        "set",
        "-g",
        "status-format[1]",
        "#[range=user|alpha]alpha#[norange] #[range=user|beta]beta#[norange]",
    ],
    &["set", "-g", "status", "2"],
    &[
        "bind",
        "-n",
        "MouseDown1Status",
        "set",
        "-gF",
        "@clicked",
        "status #{mouse_status_range} #{mouse_status_line} #{window_index}",
    ],
    &[
        "bind",
        "-n",
        "MouseDown1StatusLeft",
        "set",
        "-gF",
        "@clicked",
        "left #{mouse_status_range} #{mouse_status_line}",
    ],
    &[
        "bind",
        "-n",
        "MouseDown1StatusRight",
        "set",
        "-gF",
        "@clicked",
        "right #{mouse_status_range} #{mouse_status_line}",
    ],
];

/// A left click at column `x` and row `y` (from 1) of the terminal.
macro_rules! click {
    ($x:literal, $y:literal) => {
        Type(concat!(
            "\x1b[<0;",
            $x,
            ";",
            $y,
            "M\x1b[<0;",
            $x,
            ";",
            $y,
            "m"
        ))
    };
}

#[test]
fn click_on_the_left_range_like_3_8() {
    let out = like_3_8(Case {
        setup: &setup(RANGES),
        steps: &[click!(2, 11), Pause(300)],
        ask: "#{@clicked}",
        ..PLAIN
    });
    assert!(out.answer.starts_with("left"), "{}", out.answer);
}

#[test]
fn click_on_the_right_range_like_3_8() {
    let out = like_3_8(Case {
        setup: &setup(RANGES),
        steps: &[click!(38, 11), Pause(300)],
        ask: "#{@clicked}",
        ..PLAIN
    });
    assert!(out.answer.starts_with("right"), "{}", out.answer);
}

#[test]
fn click_on_a_window_range_like_3_8() {
    // "[left]0:main* 1:two": window 1 starts at column 14.
    let out = like_3_8(Case {
        setup: &setup(RANGES),
        steps: &[click!(16, 11), Pause(300)],
        ask: "#{@clicked}",
        ..PLAIN
    });
    assert!(out.answer.starts_with("status"), "{}", out.answer);
}

#[test]
fn click_on_user_ranges_like_3_8() {
    for (steps, want) in [
        (&[click!(2, 12), Pause(300)], "alpha"),
        (&[click!(8, 12), Pause(300)], "beta"),
    ] {
        let out = like_3_8(Case {
            setup: &setup(RANGES),
            steps,
            ask: "#{@clicked}",
            ..PLAIN
        });
        assert!(out.answer.contains(want), "{}", out.answer);
    }
}

#[test]
fn click_on_a_range_at_the_top_like_3_8() {
    let more: Vec<&[&str]> = RANGES
        .iter()
        .copied()
        .chain([&["set", "-g", "status-position", "top"][..]])
        .collect();
    let out = like_3_8(Case {
        setup: &setup(&more),
        steps: &[click!(8, 2), Pause(300)],
        ask: "#{@clicked}",
        ..PLAIN
    });
    assert!(out.answer.contains("beta"), "{}", out.answer);
}

// Bytes that are not UTF-8.

/// A configuration file named after `name` holding `text`, for values
/// with the byte 0xff (written \377 there), which only the parser can
/// give (arguments are strings).
fn config(name: &str, text: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("tmux-rs-{name}-{}.conf", std::process::id()));
    std::fs::write(&path, text).expect("write");
    path
}

#[test]
fn status_line_with_a_byte_that_is_not_utf8_like_3_8() {
    // The server used to panic drawing it.
    let path = config(
        "status-ff",
        "set -g status-format[0] \"one\\377two #[fg=red]three\"\n",
    );
    let file = path.to_str().expect("path");
    let out = status_like_3_8(&[&["source-file", file]], &[], "");
    let _ = std::fs::remove_file(&path);
    shows(&out, "one");
    shows(&out, "three");
}

#[test]
fn remain_on_exit_format_with_a_byte_that_is_not_utf8_like_3_8() {
    // The server used to panic drawing it in the dead pane.
    let path = config(
        "remain-ff",
        "set -g remain-on-exit on\nset -g remain-on-exit-format \"dead\\377pane\"\n",
    );
    let file = path.to_str().expect("path");
    let out = status_like_3_8(
        &[&["source-file", file]],
        &[Run(&["split-window", "-d", "-l", "4", "true"]), Pause(500)],
        "",
    );
    let _ = std::fs::remove_file(&path);
    shows(&out, "dead");
    shows(&out, "pane");
}

// A message freezes the client's terminal unless display-message has -C
// (3.8).

/// A pane that prints " later" once a file named after the server's
/// socket exists. `NOW` creates it.
const LATER: &str = "printf 'the pane'; while [ ! -e \"${TMUX%%,*}.go\" ]; do sleep 0.1; done; printf ' later'; exec sleep 1000";
const NOW: Step<'static> = Run(&["run-shell", "touch '#{socket_path}.go'"]);

#[test]
fn message_freezes_pane_output_like_3_8() {
    let out = like_3_8(Case {
        setup: &setup(&[]),
        pane: LATER,
        steps: &[
            Run(&["display-message", "-c", "CLIENT", "-d", "0", "frozen"]),
            NOW,
            Pause(800),
        ],
        ..PLAIN
    });
    shows(&out, "frozen");
    lacks(&out, "later");
}

#[test]
fn message_with_c_lets_pane_output_through_like_3_8() {
    let out = like_3_8(Case {
        setup: &setup(&[]),
        pane: LATER,
        steps: &[
            Run(&[
                "display-message",
                "-C",
                "-c",
                "CLIENT",
                "-d",
                "0",
                "not frozen",
            ]),
            NOW,
            Pause(800),
        ],
        ..PLAIN
    });
    shows(&out, "not frozen");
    shows(&out, "later");
}

// The width of message-style places the message and prompt area (3.8).
// The format applies the style's align inside the area too, so what
// shows the area is where a long message is cut.

#[test]
fn message_cut_to_an_area_of_fixed_width_like_3_8() {
    let out = status_like_3_8(
        &[&["set", "-g", "message-style", "fg=black,bg=yellow,width=10"]],
        &[Run(&[
            "display-message",
            "-c",
            "CLIENT",
            "-d",
            "0",
            "0123456789abcdef",
        ])],
        "",
    );
    shows(&out, "0123456789");
    lacks(&out, "abc");
}

#[test]
fn message_cut_to_a_centred_area_of_a_percentage_like_3_8() {
    let out = status_like_3_8(
        &[&[
            "set",
            "-g",
            "message-style",
            "fg=black,bg=yellow,width=10%,align=centre",
        ]],
        &[Run(&[
            "display-message",
            "-c",
            "CLIENT",
            "-d",
            "0",
            "0123456789abcdef",
        ])],
        "",
    );
    lacks(&out, "0123456789abcdef");
}

#[test]
fn prompt_cut_to_a_right_area_like_3_8() {
    let out = status_like_3_8(
        &[&[
            "set",
            "-g",
            "message-style",
            "fg=black,bg=yellow,width=12,align=right",
        ]],
        &[
            Run(&["command-prompt", "-b", "-p", "a-long-prompt-text"]),
            Pause(300),
        ],
        "",
    );
    lacks(&out, "a-long-prompt-text");
}

#[test]
fn default_three_status_lines_like_3_8() {
    // The windows, the panes of the window and the sessions, each in the
    // list of its line, the current one underlined.
    let out = status_like_3_8(
        &[
            &["set", "-g", "status", "3"],
            &["set", "-g", "status-left-length", "20"],
            &["set", "-g", "pane-status-current-style", "bold"],
            &["set", "-g", "session-status-style", "fg=red"],
            &["neww", "-d"],
            &["splitw", "-d"],
            &["new", "-d", "-s", "other"],
        ],
        &[],
        "",
    );
    shows(&out, "P: ");
    shows(&out, "S: ");
}
