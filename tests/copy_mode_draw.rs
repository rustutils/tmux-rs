//! The drawing net for copy mode against tmux 3.8.
//!
//! The copy mode net (`copy_mode_net.rs`) asks formats and capture-pane
//! -M, which for copy mode is the backing screen, so it cannot see what
//! the mode draws. Here a client of the server under test is attached
//! in a pane of an outer 3.8 server, and the outer pane is what is
//! compared: its text with styles and where its cursor is, with its
//! shape.
//!
//! A case is a name, the value of mode-keys and steps in the copy mode
//! net's syntax (see `step_args`). The pane holds the net's text. Every
//! style copy mode draws with is set first, because 3.8's defaults are
//! theme colours. Times on the position line become HH:MM:SS.
//!
//! Cases that differ today are in `KNOWN` with the issue that removes
//! them, and such a case must differ. `TMUX_NET_SHOW=1` prints what this
//! build draws for each case.

use std::path::Path;
use std::time::{Duration, Instant};

use super::copy_mode_net::{SIZE, enters_mode, step_args, text};
use super::harness::{self, TmuxTestHarness};
use super::tabs::pane_with;

const T: Duration = Duration::from_secs(5);

/// A case: its name, mode-keys and its steps.
type Case = (&'static str, &'static str, &'static [&'static str]);

/// The styles set before a case. Options a server does not know are
/// skipped (-q).
const STYLES: &[(&str, &str)] = &[
    ("mode-style", "bg=yellow,fg=black"),
    ("copy-mode-selection-style", "bg=blue,fg=white"),
    ("copy-mode-position-style", "bg=green,fg=black"),
    ("copy-mode-match-style", "bg=cyan,fg=black"),
    ("copy-mode-current-match-style", "bg=magenta,fg=black"),
    ("copy-mode-mark-style", "bg=red,fg=black"),
    ("copy-mode-line-number-style", "fg=green"),
    ("copy-mode-current-line-number-style", "fg=red,bold"),
];

/// Replaces times of the form 12:34 or 12:34:56 with HH:MM:SS.
fn without_times(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    let digits =
        |at: usize| at + 1 < b.len() && b[at].is_ascii_digit() && b[at + 1].is_ascii_digit();
    while i < b.len() {
        if digits(i) && b.get(i + 2) == Some(&b':') && digits(i + 3) {
            let mut end = i + 5;
            if b.get(end) == Some(&b':') && digits(end + 1) {
                end += 3;
            }
            out.push_str("HH:MM:SS");
            i = end;
        } else {
            let c = text[i..].chars().next().expect("char");
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

/// What a client of a server started from `bin` shows after a case:
/// the outer pane's lines with styles, then its cursor.
fn drawn(bin: &Path, keys: &str, steps: &[&str]) -> Vec<String> {
    let (inner, _dir) = pane_with(bin, SIZE, &text());
    let run = |args: &[&str]| {
        let r = inner.cmd().args(args).run();
        format!("{}{}", r.stdout_str(), r.stderr_str())
    };
    run(&["set", "-g", "mode-keys", keys]);
    for (name, value) in STYLES {
        run(&["set", "-gq", name, value]);
    }

    let mut outer = TmuxTestHarness::with_bin(harness::reference_bin());
    let attach = format!(
        "env TERM=tmux-256color {} -S {} attach",
        bin.display(),
        inner.socket_path()
    );
    let (x, y) = (SIZE.0.to_string(), SIZE.1.to_string());
    outer
        .new_session()
        .args([
            "-x", &x, "-y", &y, &attach, ";", "set", "-g", "status", "off",
        ])
        .run()
        .assert_success();
    inner.wait_for("#{session_attached}", |v| v == "1", T);
    let capture = || outer.cmd().args(["capture-pane", "-pe"]).run().stdout_str();
    let settle = || {
        let start = Instant::now();
        let mut last = capture();
        let mut same = 0;
        while same < 5 {
            std::thread::sleep(Duration::from_millis(40));
            let now = capture();
            if now == last && !now.trim().is_empty() {
                same += 1;
            } else {
                same = 0;
                last = now;
            }
            assert!(start.elapsed() < T, "the screen does not settle:\n{last}");
        }
        last
    };
    settle();

    let mut printed = Vec::new();
    if !enters_mode(steps) {
        run(&["copy-mode"]);
    }
    for step in steps {
        let out = run(&step_args(step));
        if !out.is_empty() {
            printed.push(format!("{step}: {}", out.escape_debug()));
        }
    }
    let screen = settle();
    let mut lines: Vec<String> = screen.lines().map(without_times).collect();
    lines.extend(printed);
    lines.push(
        outer
            .cmd()
            .args([
                "display",
                "-p",
                "cursor #{cursor_x},#{cursor_y} #{cursor_flag} #{cursor_shape}",
            ])
            .run()
            .stdout_trimmed(),
    );
    inner.kill_server();
    outer.kill_server();
    lines
}

/// Wants every case drawn the same on 3.8 and this build, apart from
/// the known ones, which must differ.
fn like_3_8(cases: &[Case]) {
    let mut failures = String::new();
    for (name, keys, steps) in cases {
        let want = drawn(&harness::reference_bin(), keys, steps);
        let got = drawn(&harness::cargo_bin(), keys, steps);
        if std::env::var_os("TMUX_NET_SHOW").is_some() {
            println!("{name}:\n{}", got.join("\n"));
        }
        let known = KNOWN.iter().find(|k| k.0 == *name);
        if (want != got) != known.is_some() {
            let mut text = format!(
                "{name}: differs {}, known {}\n",
                want != got,
                known.map_or("no", |k| k.1)
            );
            for i in 0..want.len().max(got.len()) {
                let (a, b) = (want.get(i), got.get(i));
                if a != b {
                    text += &format!("  3.8 : {a:?}\n  this: {b:?}\n");
                }
            }
            failures += &text;
        }
    }
    assert!(failures.is_empty(), "{failures}");
}

/// The position line and the cursor.
const POSITION: &[Case] = &[
    ("enter", "vi", &[]),
    ("enter-emacs", "emacs", &[]),
    ("page-up", "vi", &["page-up", "cursor-up"]),
    ("hidden", "vi", &[":copy-mode -H", "page-up"]),
    ("toggle-position", "vi", &["page-up", "toggle-position"]),
    (
        "own-format",
        "vi",
        &[
            ":set -g copy-mode-position-format #[align=left]<#{copy_position}/#{copy_position_limit}>",
            "page-up",
        ],
    ),
    ("search-count", "vi", &["search-backward needle"]),
    (
        // The word, line and match under the cursor (3.8's values that
        // are worked out only when asked for).
        "cursor-values",
        "vi",
        &[
            ":set -g copy-mode-position-format #[align=left]<#{copy_cursor_word}|#{search_match}|#{copy_cursor_line}>",
            "search-backward needle",
        ],
    ),
    (
        "cursor-values-on-tabs",
        "emacs",
        &[
            ":set -g copy-mode-position-format #[align=left]<#{copy_cursor_word}|#{search_match}|#{copy_cursor_line}>",
            "search-backward separated",
            "cursor-right",
        ],
    ),
    ("past-the-end", "emacs", &["3*cursor-up", "end-of-line"]),
    (
        "wide-format",
        "vi",
        &[
            ":set -g copy-mode-position-format #[align=right]0123456789012345678901234567890123456789012345",
            "page-up",
        ],
    ),
    (
        "scroll",
        "vi",
        &["3*scroll-up", "scroll-down", "2*scroll-up"],
    ),
    (
        "cursor-style",
        "vi",
        &[":set -g cursor-style blinking-bar", ":copy-mode"],
    ),
    (
        // The pane's own style shows in the mode, as in 3.8.
        "cursor-style-global",
        "vi",
        &[
            ":set -g cursor-style bar",
            ":set -p cursor-style underline",
            ":copy-mode",
        ],
    ),
];

/// The selection, the mark and the current line.
const STYLED: &[Case] = &[
    (
        "selection",
        "vi",
        &[
            "5*cursor-up",
            "begin-selection",
            "2*cursor-up",
            "4*cursor-right",
        ],
    ),
    (
        "selection-emacs",
        "emacs",
        &[
            "5*cursor-up",
            "begin-selection",
            "2*cursor-up",
            "4*cursor-right",
        ],
    ),
    (
        "rectangle",
        "vi",
        &[
            "5*cursor-up",
            "begin-selection",
            "rectangle-on",
            "2*cursor-up",
            "4*cursor-right",
        ],
    ),
    (
        "select-line",
        "vi",
        &["4*cursor-up", "select-line", "cursor-up"],
    ),
    (
        "mark",
        "vi",
        &["3*cursor-up", "2*cursor-right", "set-mark", "cursor-up"],
    ),
    (
        "current-line",
        "vi",
        &[
            ":set -g copy-mode-current-line-style bg=blue",
            ":copy-mode",
            "3*cursor-up",
            "cursor-down",
            "scroll-up",
        ],
    ),
];

/// The line number gutter.
const NUMBERS: &[Case] = &[
    (
        "numbers-default",
        "vi",
        &[
            ":set -g copy-mode-line-numbers default",
            ":copy-mode",
            "3*cursor-up",
            "page-up",
        ],
    ),
    (
        "numbers-absolute",
        "vi",
        &[
            ":set -g copy-mode-line-numbers absolute",
            ":copy-mode",
            "3*cursor-up",
            "scroll-up",
            "2*scroll-down",
        ],
    ),
    (
        "numbers-relative",
        "vi",
        &[
            ":set -g copy-mode-line-numbers relative",
            ":copy-mode",
            "3*cursor-up",
            "cursor-right",
        ],
    ),
    (
        "numbers-hybrid",
        "vi",
        &[
            ":set -g copy-mode-line-numbers hybrid",
            ":copy-mode",
            "3*cursor-up",
            "page-up",
        ],
    ),
    (
        "numbers-selection",
        "vi",
        &[
            ":set -g copy-mode-line-numbers absolute",
            ":copy-mode",
            "5*cursor-up",
            "begin-selection",
            "2*cursor-up",
            "4*cursor-right",
        ],
    ),
    (
        "numbers-scroll-relative",
        "vi",
        &[
            ":set -g copy-mode-line-numbers relative",
            ":copy-mode",
            "2*cursor-up",
            "3*scroll-up",
            "scroll-down",
        ],
    ),
    (
        "numbers-goto-line",
        "vi",
        &[
            ":set -g copy-mode-line-numbers absolute",
            ":copy-mode",
            "goto-line 7",
        ],
    ),
    (
        "numbers-on-command",
        "vi",
        &["line-numbers-on", "3*cursor-up", "cursor-right"],
    ),
    (
        "numbers-off-command",
        "vi",
        &[
            ":set -g copy-mode-line-numbers hybrid",
            ":copy-mode",
            "2*cursor-up",
            "line-numbers-off",
        ],
    ),
    (
        "numbers-toggle",
        "emacs",
        &[
            "line-numbers-toggle",
            "page-up",
            "line-numbers-toggle",
            "line-numbers-toggle",
        ],
    ),
    (
        "numbers-rectangle",
        "vi",
        &[
            ":set -g copy-mode-line-numbers default",
            ":copy-mode",
            "4*cursor-up",
            "begin-selection",
            "rectangle-on",
            "cursor-up",
            "60*cursor-right",
        ],
    ),
    (
        "numbers-current-line",
        "vi",
        &[
            ":set -g copy-mode-line-numbers absolute",
            ":set -g copy-mode-current-line-style bg=blue",
            ":copy-mode",
            "3*cursor-up",
            "scroll-up",
        ],
    ),
    (
        "numbers-past-the-end",
        "emacs",
        &[
            ":set -g copy-mode-line-numbers default",
            ":copy-mode",
            "3*cursor-up",
            "end-of-line",
        ],
    ),
];

/// View mode: output of run-shell -t in the pane.
const VIEWS: &[Case] = &[
    (
        "view-wrapped",
        "vi",
        &[
            "$printf '%s\\n' 0123456789012345678901234567890123456789abcdefghij",
            "$printf 'after\\n'",
            "cursor-down",
        ],
    ),
    (
        "view-styles",
        "vi",
        &[r"$printf 'a\033[1mbold\033[0m\ttab \303\251t\303\251\n'"],
    ),
    (
        "view-history",
        "emacs",
        &["$seq 1 30", "$seq 31 35", "page-up", "search-backward 2"],
    ),
];

/// Cases that differ from 3.8 today, with the issue.
const KNOWN: &[(&str, &str)] = &[];

#[test]
fn position_drawn_like_3_8() {
    like_3_8(POSITION);
}

#[test]
fn styles_drawn_like_3_8() {
    like_3_8(STYLED);
}

#[test]
fn line_numbers_drawn_like_3_8() {
    like_3_8(NUMBERS);
}

#[test]
fn views_drawn_like_3_8() {
    like_3_8(VIEWS);
}

/// Every known entry names a case that exists.
#[test]
fn known_drawn_cases_exist() {
    for (name, _) in KNOWN {
        assert!(
            [POSITION, STYLED, NUMBERS, VIEWS]
                .concat()
                .iter()
                .any(|c| c.0 == *name),
            "{name} is not a case"
        );
    }
}
