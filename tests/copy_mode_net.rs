//! The net for copy mode against tmux 3.8.
//!
//! A case is a list of steps for a pane in copy mode. A step is a copy
//! mode command with its arguments (`"jump-forward a"`, sent with
//! `send-keys -X`), a command repeated (`"3*cursor-up"`, sent with -N),
//! any tmux command (`":resize-window -x 20"`) or a shell command whose
//! output goes to view mode in the pane (`"$seq 1 30"`, run-shell -t
//! %0). An argument of a copy mode command written as `<space>` is a
//! space. A case whose first step starts with `:copy-mode` or `$`
//! enters a mode itself. After every
//! step the net asks the mode's formats, and at the end the buffers and
//! the mode's screen, plain and with styles. `like_3_8` runs a case on
//! the reference tmux 3.8 and on this build and wants the same.
//!
//! Every case runs once with vi and once with emacs keys, as `name/vi`
//! and `name/emacs`. Cases that differ today are in
//! `KNOWN` with the issue that removes them: such a case must differ,
//! so the entry goes in the commit that fixes it. `Part::Styled` says
//! that only the styled screen differs.
//!
//! "This build" is always the binary cargo built, whatever
//! `TMUX_SERVER_BIN` says: with a 3.8 server the known cases would not
//! differ.
//!
//! The ignored `cases_match_base_build` runs every case on this build
//! and on `TMUX_COPY_BASE_BIN` and wants the same of both. Build the
//! commit before a change that only moves copy mode code, copy its
//! binary away, and run it with `--run-ignored only`.
//! `TMUX_COPY_CASES=a,b` limits it to cases whose name contains a or b.

use std::path::Path;

use super::harness;
use super::tabs::pane_with;

/// A case: its name and its steps.
type Case = (&'static str, &'static [&'static str]);

/// The part of an outcome a known difference is in.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    /// The formats, the buffers or the plain screen.
    State,
    /// Only the screen with styles.
    Styled,
}

/// What a case gave: the answers after each step with the buffers and
/// the plain screen, and the styled screen.
#[derive(PartialEq, Debug)]
struct Outcome {
    state: Vec<String>,
    styled: String,
}

/// The pane's size.
pub(super) const SIZE: (u32, u32) = (40, 12);

/// What is asked after every step.
const STATE: &str = "#{pane_in_mode}#{?pane_in_mode, #{pane_mode},} c=#{copy_cursor_x},#{copy_cursor_y} \
     o=#{scroll_position}/#{history_size} sel=#{selection_present}#{selection_active} \
     #{selection_start_x},#{selection_start_y}-#{selection_end_x},#{selection_end_y} \
     r=#{rectangle_toggle} s=#{search_present}#{search_match} \
     w=[#{copy_cursor_word}] l=[#{copy_cursor_line}] \
     p=#{copy_position}/#{copy_position_limit} m=#{selection_mode} \
     t=#{search_timed_out}#{copy_line_numbers}#{refresh_active}";

/// The text in the pane: words, punctuation and brackets, an indented
/// line, empty lines, a line that wraps, tabs, wide and accented
/// characters, two prompts and numbered lines, 36 lines in all, with
/// the cursor left at the start of the last.
pub(super) fn text() -> Vec<u8> {
    let mut t: Vec<u8> = Vec::new();
    t.extend_from_slice(b"alpha beta gamma delta\r\n");
    t.extend_from_slice(b"  indented (one [two] {three}) end\r\n");
    t.extend_from_slice(b"\r\n");
    t.extend_from_slice(b"foo.bar baz-qux foo_bar x\r\n");
    t.extend_from_slice(b"the quick brown fox jumps over the lazy dog and keeps running\r\n");
    t.extend_from_slice(b"\ttab\tseparated\twords\r\n");
    t.extend_from_slice("日本語 wide été\r\n".as_bytes());
    t.extend_from_slice(b"\r\n\r\n");
    t.extend_from_slice(b"\x1b]133;A\x1b\\$ first command\r\nout 1\r\nout 2\r\n");
    t.extend_from_slice(b"\x1b]133;A\x1b\\$ second command\r\nOut 3\r\n");
    for i in 1..=20 {
        let extra = if i % 5 == 0 { " needle" } else { "" };
        t.extend_from_slice(format!("line {i:02} of twenty{extra}\r\n").as_bytes());
    }
    // The cursor goes back to the start of the line, so every case
    // starts in column 0.
    t.extend_from_slice(b"last line here\r");
    t
}

/// Whether a case's first step enters a mode itself, so copy-mode is
/// not run before it.
pub(super) fn enters_mode(steps: &[&str]) -> bool {
    steps
        .first()
        .is_some_and(|s| s.starts_with(":copy-mode") || s.starts_with('$'))
}

/// The arguments of tmux for a step: a tmux command after `:`,
/// run-shell -t %0 with a shell command after `$`, or send-keys -X with
/// the copy mode command, its count and arguments.
pub(super) fn step_args(step: &str) -> Vec<&str> {
    let mut args: Vec<&str> = Vec::new();
    if let Some(shell) = step.strip_prefix('$') {
        args.extend(["run-shell", "-t", "%0", shell]);
    } else if let Some(command) = step.strip_prefix(':') {
        args.extend(command.split(' '));
    } else {
        args.extend(["send-keys", "-X"]);
        let rest = match step.split_once('*') {
            Some((n, rest)) if n.parse::<u32>().is_ok() => {
                args.extend(["-N", n]);
                rest
            }
            _ => step,
        };
        args.extend(
            rest.split(' ')
                .map(|a| if a == "<space>" { " " } else { a }),
        );
    }
    args
}

/// Runs a case on a server started from `bin`.
fn outcome(bin: &Path, keys: &str, steps: &[&str]) -> Outcome {
    let (h, _dir) = pane_with(bin, SIZE, &text());
    let run = |args: &[&str]| {
        let r = h.cmd().args(args).run();
        format!("{}{}", r.stdout_str(), r.stderr_str())
    };
    // 3.8's default styles are theme colours, and it has styles this
    // build lacks (-q), so every style is set.
    for (name, value) in [
        ("mode-keys", keys),
        ("mode-style", "bg=yellow,fg=black"),
        ("copy-mode-selection-style", "bg=yellow,fg=black"),
        ("copy-mode-position-style", "bg=yellow,fg=black"),
        ("copy-mode-match-style", "bg=cyan,fg=black"),
        ("copy-mode-current-match-style", "bg=magenta,fg=black"),
        ("copy-mode-mark-style", "bg=red,fg=black"),
    ] {
        run(&["set", "-gq", name, value]);
    }
    let mut state = Vec::new();
    if !enters_mode(steps) {
        run(&["copy-mode"]);
    }
    for step in steps {
        let printed = run(&step_args(step));
        let answer = run(&["display-message", "-p", STATE]);
        state.push(format!(
            "{step}: {}{}",
            printed.escape_debug(),
            answer.trim_end()
        ));
    }
    state.push(format!(
        "buffers: {}",
        run(&["list-buffers", "-F", "#{buffer_size} #{buffer_sample}"]).escape_debug()
    ));
    state.push(format!("top: {}", run(&["show-buffer"]).escape_debug()));
    for line in run(&["capture-pane", "-pM"]).lines() {
        state.push(format!("|{line}"));
    }
    let styled = run(&["capture-pane", "-peM"]);
    h.kill_server();
    Outcome { state, styled }
}

/// The names a case runs under with the value of mode-keys for each.
fn runs(case: &Case) -> [(String, &'static str); 2] {
    [
        (format!("{}/vi", case.0), "vi"),
        (format!("{}/emacs", case.0), "emacs"),
    ]
}

/// The lines of two outcomes that differ, for a failure's message.
fn differences(a: &Outcome, b: &Outcome, names: (&str, &str)) -> String {
    let mut text = String::new();
    for i in 0..a.state.len().max(b.state.len()) {
        let (x, y) = (a.state.get(i), b.state.get(i));
        if x != y {
            text += &format!("  {}: {x:?}\n  {}: {y:?}\n", names.0, names.1);
        }
    }
    if a.styled != b.styled {
        text += &format!(
            "  styled {}:\n{}\n  styled {}:\n{}\n",
            names.0,
            a.styled.escape_debug(),
            names.1,
            b.styled.escape_debug()
        );
    }
    text
}

/// Wants every case the same on 3.8 and this build, apart from the
/// known ones, which must differ in the part their entry names.
fn like_3_8(cases: &[Case]) {
    let mut failures = String::new();
    for case in cases {
        for (name, keys) in runs(case) {
            let want = outcome(&harness::reference_bin(), keys, case.1);
            let got = outcome(&harness::cargo_bin(), keys, case.1);
            let differs = if want.state != got.state {
                Some(Part::State)
            } else if want.styled != got.styled {
                Some(Part::Styled)
            } else {
                None
            };
            let known = KNOWN.iter().find(|k| k.0 == name).map(|k| k.1);
            if differs != known {
                failures += &format!(
                    "{name}: differs in {differs:?}, known as {known:?}\n{}",
                    differences(&want, &got, ("3.8 ", "this"))
                );
            }
        }
    }
    assert!(failures.is_empty(), "{failures}");
}

/// Moving the cursor.
const MOTIONS: &[Case] = &[
    (
        // Up and down keep the column the cursor had, until a shorter
        // line takes it back. With vi keys 3.8 then keeps the new column.
        "wanted-column",
        &[
            "history-top",
            "cursor-down",
            "end-of-line",
            "cursor-up",
            "cursor-down",
            "8*cursor-left",
            "cursor-down",
            "cursor-up",
            "cursor-up",
        ],
    ),
    (
        "left-right",
        &[
            "3*cursor-left",
            "cursor-right",
            "start-of-line",
            "cursor-left",
            "end-of-line",
            "cursor-right",
            "cursor-right",
        ],
    ),
    (
        "up-down",
        &[
            "cursor-up",
            "5*cursor-up",
            "cursor-down",
            "30*cursor-up",
            "3*cursor-up",
            "40*cursor-down",
        ],
    ),
    (
        "line-ends",
        &[
            "history-top",
            "end-of-line",
            "cursor-down",
            "back-to-indentation",
            "start-of-line",
            "end-of-line",
            "cursor-down",
            "cursor-down",
            "end-of-line",
        ],
    ),
    (
        "words",
        &[
            "history-top",
            "next-word",
            "next-word",
            "next-word-end",
            "previous-word",
            "next-space",
            "next-space-end",
            "previous-space",
            "3*cursor-down",
            "start-of-line",
            "next-word",
            "next-word",
            "next-word-end",
            "next-word-end",
            "next-space",
            "next-space-end",
            "previous-space",
            "previous-word",
        ],
    ),
    (
        "words-forward",
        &[
            "history-top",
            "9*next-word",
            "9*next-word-end",
            "12*next-space",
        ],
    ),
    (
        "words-backward",
        &["9*previous-word", "9*previous-space", "30*previous-word"],
    ),
    (
        "paragraphs",
        &[
            "previous-paragraph",
            "history-top",
            "next-paragraph",
            "next-paragraph",
            "next-paragraph",
            "previous-paragraph",
        ],
    ),
    (
        "brackets",
        &[
            "history-top",
            "cursor-down",
            "jump-forward (",
            "next-matching-bracket",
            "previous-matching-bracket",
            "jump-forward [",
            "next-matching-bracket",
            "jump-forward }",
            "previous-matching-bracket",
            "start-of-line",
            "next-matching-bracket",
        ],
    ),
    (
        "jumps",
        &[
            "history-top",
            "jump-forward a",
            "jump-again",
            "jump-reverse",
            "jump-to-forward d",
            "jump-again",
            "end-of-line",
            "jump-backward a",
            "jump-again",
            "jump-to-backward l",
            "jump-again",
            "jump-reverse",
            "jump-forward z",
        ],
    ),
];

/// Moving by screens, lines and marks, and over wide characters, tabs
/// and wrapped lines.
const MOVES: &[Case] = &[
    (
        "screen-lines",
        &[
            "top-line",
            "middle-line",
            "bottom-line",
            "page-up",
            "middle-line",
        ],
    ),
    (
        "paging",
        &[
            "page-up",
            "page-up",
            "page-down",
            "halfpage-up",
            "halfpage-down",
            "history-top",
            "history-bottom",
            "5*page-up",
            "5*page-down",
        ],
    ),
    (
        "scrolling",
        &[
            "scroll-up",
            "3*scroll-up",
            "scroll-down",
            "5*cursor-up",
            "scroll-top",
            "scroll-middle",
            "5*scroll-up",
            "40*scroll-up",
            "40*scroll-down",
        ],
    ),
    (
        "goto-line",
        &["goto-line 5", "goto-line 0", "goto-line 999", "goto-line x"],
    ),
    (
        "marks",
        &[
            "3*cursor-up",
            "set-mark",
            "history-top",
            "jump-to-mark",
            "jump-to-mark",
            "page-down",
        ],
    ),
    (
        "prompts",
        &[
            "previous-prompt",
            "previous-prompt",
            "previous-prompt",
            "next-prompt",
            "next-prompt",
        ],
    ),
    (
        "prompt-output",
        &["previous-prompt -o", "previous-prompt -o", "next-prompt -o"],
    ),
    (
        "toggle-position",
        &["toggle-position", "page-up", "toggle-position"],
    ),
    (
        "wide-and-tabs",
        &[
            "history-top",
            "5*cursor-down",
            "start-of-line",
            "cursor-right",
            "cursor-right",
            "next-word",
            "end-of-line",
            "cursor-down",
            "start-of-line",
            "cursor-right",
            "3*cursor-right",
            "next-word",
            "end-of-line",
            "cursor-left",
        ],
    ),
    (
        "wrapped",
        &[
            "history-top",
            "4*cursor-down",
            "end-of-line",
            "start-of-line",
            "cursor-down",
            "end-of-line",
            "next-word",
            "cursor-up",
            "start-of-line",
        ],
    ),
];

/// Selecting and copying.
const SELECTIONS: &[Case] = &[
    (
        "select-characters",
        &[
            "begin-selection",
            "3*cursor-left",
            "cursor-up",
            "other-end",
            "cursor-up",
            "copy-selection",
        ],
    ),
    (
        "select-line",
        &[
            "select-line",
            "cursor-up",
            "cursor-up",
            "copy-selection-and-cancel",
        ],
    ),
    (
        "select-word",
        &[
            "cursor-up",
            "3*cursor-left",
            "select-word",
            "next-word",
            "previous-word",
            "copy-selection",
        ],
    ),
    (
        "rectangle",
        &[
            "begin-selection",
            "rectangle-toggle",
            "2*cursor-up",
            "4*cursor-left",
            "copy-selection-no-clear",
            "rectangle-off",
            "rectangle-on",
            "copy-selection",
        ],
    ),
    (
        "stop-selection",
        &[
            "begin-selection",
            "2*cursor-up",
            "stop-selection",
            "2*cursor-up",
            "copy-selection-no-clear",
            "clear-selection",
            "copy-selection",
        ],
    ),
    (
        "append-selection",
        &[
            "begin-selection",
            "4*cursor-left",
            "copy-selection",
            "cursor-up",
            "begin-selection",
            "start-of-line",
            "append-selection",
            "begin-selection",
            "cursor-up",
            "append-selection-and-cancel",
        ],
    ),
    (
        "copy-line",
        &[
            "3*cursor-up",
            "copy-line",
            "history-top",
            "4*cursor-down",
            "copy-line-and-cancel",
        ],
    ),
    (
        "copy-end-of-line",
        &[
            "3*cursor-up",
            "start-of-line",
            "next-word",
            "copy-end-of-line",
            "cursor-up",
            "copy-end-of-line-and-cancel",
        ],
    ),
    (
        "copy-with-prefix",
        &[
            "select-line",
            "copy-selection pre",
            "select-line",
            "copy-line pre",
            "copy-end-of-line pre",
        ],
    ),
    (
        "copy-pipe",
        &[
            "select-line",
            "copy-pipe-no-clear true",
            "pipe-no-clear true",
            "copy-pipe true pre",
            "select-line",
            "pipe true",
            "select-line",
            "copy-pipe-and-cancel",
        ],
    ),
    (
        "copy-pipe-lines",
        &[
            "cursor-up",
            "copy-pipe-line true",
            "copy-pipe-end-of-line true",
            "copy-pipe-line-and-cancel true pre",
        ],
    ),
    (
        "select-and-scroll",
        &[
            "begin-selection",
            "page-up",
            "scroll-up",
            "page-up",
            "other-end",
            "copy-selection",
        ],
    ),
    (
        "select-over-tabs-and-wide",
        &[
            "history-top",
            "5*cursor-down",
            "start-of-line",
            "begin-selection",
            "cursor-down",
            "end-of-line",
            "copy-selection",
            "start-of-line",
            "select-word",
            "copy-selection",
        ],
    ),
    (
        "select-wrapped",
        &[
            "history-top",
            "4*cursor-down",
            "select-line",
            "copy-selection",
            "copy-line",
            "cursor-down",
            "copy-line",
        ],
    ),
    (
        "nothing-selected",
        &[
            "copy-selection",
            "append-selection",
            "copy-pipe true",
            "other-end",
        ],
    ),
];

/// Searching.
const SEARCHES: &[Case] = &[
    (
        "search-forward",
        &[
            "history-top",
            "search-forward needle",
            "search-again",
            "search-reverse",
            "5*search-again",
        ],
    ),
    (
        "search-backward",
        &[
            "search-backward needle",
            "search-again",
            "search-reverse",
            "5*search-again",
        ],
    ),
    (
        "search-text",
        &[
            "history-top",
            "search-forward-text o.",
            "search-again",
            "search-backward-text [t",
            "search-again",
        ],
    ),
    (
        "search-regex",
        &[
            "history-top",
            "search-forward line.[0-9]5",
            "search-again",
            "search-backward ^out",
            "search-again",
            "search-forward [",
        ],
    ),
    (
        "search-case",
        &[
            "history-top",
            "search-forward out",
            "search-again",
            "search-forward Out",
            "search-again",
        ],
    ),
    (
        "search-missing",
        &[
            "search-forward nosuchthing",
            "search-backward nosuchthing",
            "search-again",
        ],
    ),
    (
        "search-no-wrap",
        &[
            ":set -g wrap-search off",
            "search-forward needle",
            "history-top",
            "search-backward needle",
        ],
    ),
    (
        "search-incremental",
        &[
            "history-top",
            "search-forward-incremental +ne",
            "search-forward-incremental +nee",
            "search-forward-incremental =needle",
            "search-backward-incremental -li",
            "search-backward-incremental -- -li",
            "search-backward-incremental =line",
            "search-forward-incremental =",
        ],
    ),
    (
        // 3.8 parses a command's arguments: -P leaves out the paste
        // buffer, -C the clipboard, an unknown flag or one argument too
        // many makes the command do nothing, and -- ends the flags.
        "arguments",
        &[
            "select-line",
            "copy-selection-no-clear -P one",
            "copy-selection-no-clear -C two",
            "copy-pipe-no-clear -P true three",
            "copy-line -CP four",
            "history-top",
            "cursor-down extra",
            "next-prompt -x",
            "goto-line -- 3",
            "jump-forward -- -",
            "jump-forward -x",
            "copy-end-of-line -C five",
        ],
    ),
    (
        "search-marks-clear",
        &[
            "search-backward needle",
            "cursor-left",
            "search-again",
            "cursor-up",
            "begin-selection",
            "cancel",
        ],
    ),
    (
        "search-then-select",
        &[
            "search-backward twenty",
            "begin-selection",
            "search-again",
            "copy-selection",
        ],
    ),
    (
        "search-wide",
        &[
            "search-backward 本",
            "search-backward été",
            "search-backward tab",
        ],
    ),
];

/// Entering and leaving.
const OTHER: &[Case] = &[
    // Three cases that stopped this build's server (ENG-448). 3.8 has
    // the faults too, where they show nothing: these leave the cursor
    // on the screen.
    (
        "jump-to-a-space-from-an-empty-line",
        &["history-top", "2*cursor-down", "jump-to-backward <space>"],
    ),
    (
        "indentation-below-the-cursor",
        &[
            ":resize-window -x 2 -y 12",
            "history-top",
            "12*cursor-down",
            "cursor-up",
            "back-to-indentation",
        ],
    ),
    (
        "marks-with-the-cursor-after-the-last-cell",
        &[
            ":resize-window -x 14 -y 12",
            "search-backward here",
            "end-of-line",
        ],
    ),
    ("cancel", &["cancel", "cursor-up"]),
    (
        "exit-at-bottom",
        &[":copy-mode -e", "page-up", "page-down", "page-down"],
    ),
    (
        "scroll-exit",
        &[
            ":copy-mode -e",
            "3*scroll-up",
            "3*scroll-down",
            "scroll-down",
        ],
    ),
    (
        // With a selection the view moves and the mode stays at the
        // bottom (3.8).
        "scroll-exit-with-a-selection",
        &[
            ":copy-mode -e",
            "3*scroll-up",
            "begin-selection",
            "2*scroll-down",
            "scroll-down",
            "scroll-down",
            "clear-selection",
            "scroll-down",
        ],
    ),
    (
        // Scrolling at the ends changes nothing, with or without a
        // selection, and scroll-down-and-cancel with a selection moves
        // only the view.
        "scroll-at-the-ends",
        &[
            "history-top",
            "scroll-up",
            "begin-selection",
            "3*cursor-down",
            "scroll-up",
            "2*scroll-down-and-cancel",
            "history-bottom",
            "scroll-down",
            "scroll-down-and-cancel",
        ],
    ),
    (
        // More lines than the screen has, with a selection.
        "scroll-a-screen-with-a-selection",
        &[
            "history-top",
            "begin-selection",
            "30*scroll-down",
            "13*scroll-up",
            "5*scroll-up",
            "15*scroll-down-and-cancel",
        ],
    ),
    (
        "down-and-cancel",
        &[
            "2*cursor-up",
            "cursor-down-and-cancel",
            "cursor-down-and-cancel",
            "cursor-down-and-cancel",
        ],
    ),
    (
        "page-down-and-cancel",
        &["page-up", "page-down-and-cancel", "page-down-and-cancel"],
    ),
    (
        "halfpage-down-and-cancel",
        &[
            "page-up",
            "halfpage-down-and-cancel",
            "halfpage-down-and-cancel",
            "halfpage-down-and-cancel",
        ],
    ),
    (
        "scroll-down-and-cancel",
        &[
            "2*scroll-up",
            "scroll-down-and-cancel",
            "scroll-down-and-cancel",
            "scroll-down-and-cancel",
        ],
    ),
    ("hidden-position", &[":copy-mode -H", "page-up"]),
];

/// Entering scrolled, unknown commands and resizing.
const RESIZES: &[Case] = &[
    (
        "scrolled-in",
        &[
            ":copy-mode -u",
            "cursor-up",
            ":copy-mode -u",
            ":copy-mode -d",
        ],
    ),
    (
        "unknown-command",
        &["no-such-command", "cursor-up extra", "jump-forward"],
    ),
    (
        "narrower",
        &[
            "5*cursor-up",
            ":resize-window -x 20 -y 8",
            "cursor-up",
            "history-top",
            "4*cursor-down",
            "end-of-line",
        ],
    ),
    (
        "wider",
        &[
            "history-top",
            "4*cursor-down",
            "end-of-line",
            ":resize-window -x 70 -y 20",
            "end-of-line",
            "cursor-down",
        ],
    ),
    (
        "resized-with-a-selection",
        &[
            "page-up",
            "select-line",
            "cursor-up",
            ":resize-window -x 25 -y 6",
            "copy-selection",
        ],
    ),
    (
        "resized-with-a-search",
        &[
            "search-backward needle",
            ":resize-window -x 25 -y 6",
            "search-again",
            ":resize-window -x 40 -y 12",
        ],
    ),
];

/// View mode: output of run-shell -t in the pane.
const VIEWS: &[Case] = &[
    (
        "view-lines",
        &[
            r"$printf 'one\ntwo words\nthree\n'",
            "cursor-down",
            "end-of-line",
            "previous-word",
        ],
    ),
    (
        "view-wrapped",
        &[
            "$printf '%s\\n' 0123456789012345678901234567890123456789abcdefghij",
            "$printf 'after\\n'",
            "2*cursor-down",
            "end-of-line",
        ],
    ),
    (
        "view-styles",
        &[r"$printf 'a\033[1mbold\033[0m\ttab \303\251t\303\251\n'"],
    ),
    (
        "view-history",
        &[
            "$seq 1 30",
            "$seq 31 35",
            "history-top",
            "search-forward 3",
            "search-again",
            "begin-selection",
            "cursor-down",
            "copy-selection",
        ],
    ),
    (
        "view-over-copy-mode",
        &[
            ":copy-mode",
            "3*cursor-up",
            "$printf 'over\\n'",
            "cursor-up",
            "cancel",
            "cursor-up",
        ],
    ),
    (
        // A regex match that runs to the end of the grid: the last line
        // fills its last column.
        "view-match-at-the-end",
        &[
            "$printf 'start\\n%s' 012345678901234567890123456789012345678z",
            "history-top",
            "search-forward z$",
            "search-backward [0-9]z",
            "search-forward-text 8z",
        ],
    ),
];

/// The commands 3.8 added after 3.5a (run 63).
const ADDED: &[Case] = &[
    (
        "centre",
        &[
            "history-top",
            "cursor-centre-vertical",
            "cursor-centre-horizontal",
            "begin-selection",
            "3*cursor-up",
            "cursor-centre-vertical",
            "end-of-line",
            "cursor-centre-horizontal",
        ],
    ),
    (
        "centre-a-short-line",
        &[
            "history-top",
            "2*cursor-down",
            "cursor-centre-horizontal",
            "cursor-down",
        ],
    ),
    (
        "recentre-in-turn",
        &[
            "history-top",
            "14*cursor-down",
            "recentre-top-bottom",
            "recentre-top-bottom",
            "recentre-top-bottom",
            "recentre-top-bottom",
        ],
    ),
    (
        "recentre-at-the-ends",
        &[
            "recentre-top-bottom",
            "recentre-top-bottom",
            "recentre-top-bottom",
            "history-top",
            "recentre-top-bottom",
            "recentre-top-bottom",
            "recentre-top-bottom",
        ],
    ),
    (
        "recentre-on-another-line-starts-again",
        &[
            "history-top",
            "14*cursor-down",
            "recentre-top-bottom",
            "recentre-top-bottom",
            "cursor-down",
            "recentre-top-bottom",
        ],
    ),
    (
        "recentre-with-a-selection",
        &[
            "history-top",
            "14*cursor-down",
            "begin-selection",
            "2*cursor-down",
            "recentre-top-bottom",
            "recentre-top-bottom",
            "stop-selection",
            "recentre-top-bottom",
        ],
    ),
    (
        "scroll-exit-commands",
        &[
            "scroll-exit-on",
            "page-up",
            "page-down",
            ":copy-mode",
            "scroll-exit-toggle",
            "scroll-exit-toggle",
            "page-up",
            "page-down",
            "scroll-exit-on",
            "scroll-exit-off",
            "page-up",
            "page-down",
        ],
    ),
    (
        "refresh-on-off-and-toggle",
        &[
            "refresh-on",
            "refresh-on",
            "refresh-toggle",
            "refresh-toggle",
            "refresh-off",
            "refresh-now",
            "refresh-toggle",
            "cancel",
        ],
    ),
    (
        "refresh-in-view-mode",
        &["$echo out", "refresh-on", "refresh-toggle", "refresh-now"],
    ),
    (
        "selection-mode-word-and-char",
        &[
            "history-top",
            "selection-mode word",
            "begin-selection",
            "3*cursor-right",
            "selection-mode c",
            "cursor-right",
            "selection-mode W",
            "cursor-down",
            "selection-mode",
            "cursor-right",
        ],
    ),
    (
        "selection-mode-line-forward",
        &[
            "history-top",
            "3*cursor-right",
            "begin-selection",
            "cursor-down",
            "2*cursor-right",
            "selection-mode line",
            "cursor-down",
            "cursor-up",
            "cursor-up",
        ],
    ),
    (
        "selection-mode-line-backward",
        &[
            "history-top",
            "4*cursor-down",
            "6*cursor-right",
            "begin-selection",
            "2*cursor-up",
            "selection-mode LINE",
            "cursor-up",
            "cursor-down",
        ],
    ),
    (
        "selection-mode-line-without-a-selection",
        &[
            "history-top",
            "selection-mode l",
            "2*cursor-right",
            "begin-selection",
            "cursor-down",
            "selection-mode bogus",
            "cursor-down",
        ],
    ),
    (
        "selection-mode-line-after-stop",
        &[
            "history-top",
            "2*cursor-right",
            "begin-selection",
            "cursor-down",
            "stop-selection",
            "cursor-down",
            "selection-mode line",
            "cursor-down",
        ],
    ),
    (
        "selection-mode-line-on-a-wrapped-line",
        &[
            ":resize-window -x 20 -y 12",
            "history-top",
            "4*cursor-down",
            "5*cursor-right",
            "begin-selection",
            "cursor-down",
            "selection-mode line",
            "copy-selection",
        ],
    ),
];

/// Cases that differ from 3.8 today, with the part and the issue. The
/// issue is the first difference of the case: another may show once it
/// is fixed.
const KNOWN: &[(&str, Part, &str)] = &[];

#[test]
fn motions_like_3_8() {
    like_3_8(MOTIONS);
}

#[test]
fn moves_like_3_8() {
    like_3_8(MOVES);
}

#[test]
fn selections_like_3_8() {
    like_3_8(SELECTIONS);
}

#[test]
fn searches_like_3_8() {
    like_3_8(SEARCHES);
}

#[test]
fn other_cases_like_3_8() {
    like_3_8(OTHER);
}

#[test]
fn resizes_like_3_8() {
    like_3_8(RESIZES);
}

#[test]
fn added_commands_like_3_8() {
    like_3_8(ADDED);
}

#[test]
fn views_like_3_8() {
    like_3_8(VIEWS);
}

/// Every known entry names a case that exists.
#[test]
fn known_cases_exist() {
    let names: Vec<String> = [
        MOTIONS, MOVES, SELECTIONS, SEARCHES, OTHER, RESIZES, VIEWS, ADDED,
    ]
    .concat()
    .iter()
    .flat_map(runs)
    .map(|r| r.0)
    .collect();
    for (name, _, issue) in KNOWN {
        assert!(
            names.iter().any(|n| n == name),
            "{name} ({issue}) is no case"
        );
    }
}

/// Every case on this build and on `TMUX_COPY_BASE_BIN`.
#[test]
#[ignore = "needs TMUX_COPY_BASE_BIN, the binary of the commit before a refactor"]
fn cases_match_base_build() {
    let base = std::env::var_os("TMUX_COPY_BASE_BIN").expect("TMUX_COPY_BASE_BIN");
    let only = std::env::var("TMUX_COPY_CASES").unwrap_or_default();
    let mut failures = String::new();
    for case in [
        MOTIONS, MOVES, SELECTIONS, SEARCHES, OTHER, RESIZES, VIEWS, ADDED,
    ]
    .concat()
    {
        for (name, keys) in runs(&case) {
            if !only.is_empty() && !only.split(',').any(|o| name.contains(o)) {
                continue;
            }
            let want = outcome(Path::new(&base), keys, case.1);
            let got = outcome(&harness::cargo_bin(), keys, case.1);
            if want != got {
                failures += &format!("{name}:\n{}", differences(&want, &got, ("base", "this")));
            }
        }
    }
    assert!(failures.is_empty(), "{failures}");
}
