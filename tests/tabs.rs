//! Tabs as cells against tmux 3.8.
//!
//! 3.8 keeps a tab that a program writes over empty cells as one cell
//! that knows its width. Captures print it as a tab, copy mode copies
//! and searches it as a tab, and word motions treat it as blank.
//!
//! `steps_like_3_8` runs a pane whose program writes the input (as
//! `tests/input_parser.rs` does, in raw mode and with a query at the end
//! that shows all of it was parsed), then runs commands and wants the
//! same output of every command from the reference tmux 3.8 and from this
//! build.

use std::path::Path;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use super::harness::{self, PtyClient, TmuxTestHarness};

const T: Duration = Duration::from_secs(5);

/// The answer to the device status query that ends every input.
const DONE: &[u8] = b"\x1b[0n";

/// Starts a server from `bin` with one pane of the given size whose
/// program writes `input` once `go` exists, and waits until the server
/// has parsed all of it.
pub(super) fn pane_with(
    bin: &Path,
    size: (u32, u32),
    input: &[u8],
) -> (TmuxTestHarness, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (out, file) = (dir.path().join("out"), dir.path().join("input"));
    let mut data = input.to_vec();
    data.extend_from_slice(b"\x1b[5n");
    std::fs::write(&file, &data).expect("write input");
    let command = format!(
        "sh -c 'stty raw -echo; cat {}; exec dd bs=1 of={} 2>/dev/null'",
        file.display(),
        out.display()
    );

    let mut h = TmuxTestHarness::with_bin(bin);
    h.new_session()
        .args([
            "-n",
            "main",
            "-x",
            &size.0.to_string(),
            "-y",
            &size.1.to_string(),
        ])
        .args([&command])
        .run()
        .assert_success();
    h.wait_ready(T);
    for args in [
        &["set", "-g", "automatic-rename", "off"][..],
        &["set", "-g", "status", "off"],
    ] {
        h.cmd().args(args).run().assert_success();
    }
    let start = Instant::now();
    loop {
        let got = std::fs::read(&out).unwrap_or_default();
        if got.ends_with(DONE) {
            break;
        }
        assert!(start.elapsed() < T, "no answer to the last query");
        std::thread::sleep(Duration::from_millis(10));
    }
    (h, dir)
}

/// What every step printed, on a server started from `bin`.
fn steps(bin: &Path, size: (u32, u32), input: &[u8], steps: &[&[&str]]) -> Vec<String> {
    let (h, _dir) = pane_with(bin, size, input);
    let mut printed = Vec::new();
    for step in steps {
        let result = h.cmd().args(*step).run();
        printed.push(format!(
            "{}: {}{}",
            step.join(" ").escape_debug(),
            result.stdout_str().escape_debug(),
            result.stderr_str().escape_debug()
        ));
    }
    h.kill_server();
    printed
}

/// Wants the same output of every step from tmux 3.8 and this build.
fn steps_like_3_8(size: (u32, u32), input: &[u8], list: &[&[&str]]) {
    let want = steps(&harness::reference_bin(), size, input, list);
    let got = steps(&harness::server_bin(), size, input, list);
    assert!(want == got, "differs\n3.8:  {want:#?}\nthis: {got:#?}");
}

/// Three lines with tabs between words, at the start and at the end.
const TEXT: &[u8] = b"one\ttwo\tthree\r\n\tindented word\r\nlast\t\r\nplain";

/// Copy mode commands as steps.
macro_rules! x {
    ($($arg:expr),*) => {
        &["send-keys", "-X", $($arg),*] as &[&str]
    };
}

const WHERE: &[&str] = &[
    "display-message",
    "-p",
    "#{copy_cursor_x},#{copy_cursor_y} [#{copy_cursor_word}] [#{copy_cursor_line}]",
];
const BUFFER: &[&str] = &["show-buffer"];
const COPY: &[&str] = x!("copy-selection");
const CLEAR: &[&str] = x!("clear-selection");

#[test]
fn captures_print_tabs_like_3_8() {
    steps_like_3_8(
        (40, 10),
        TEXT,
        &[
            &["capture-pane", "-p"],
            &["capture-pane", "-p", "-e"],
            &["capture-pane", "-p", "-J"],
            &["capture-pane", "-p", "-N"],
            &["capture-pane", "-p", "-T"],
            &["capture-pane", "-p", "-C"],
            &["capture-pane", "-p", "-e", "-J", "-N"],
        ],
    );
}

#[test]
fn captures_of_styled_tabs_like_3_8() {
    // A tab over cells with a background, and one after bold text.
    steps_like_3_8(
        (40, 10),
        b"\x1b[41m\x1b[K\ta\x1b[0m\r\n\x1b[1mb\tc\x1b[0m\td",
        &[
            &["capture-pane", "-p", "-e"],
            &["capture-pane", "-p", "-e", "-N"],
        ],
    );
}

#[test]
fn captures_of_the_history_print_tabs_like_3_8() {
    let mut input = Vec::new();
    for i in 0..15 {
        input.extend_from_slice(format!("{i}\tx\ty\r\n").as_bytes());
    }
    steps_like_3_8(
        (40, 10),
        &input,
        &[
            &["capture-pane", "-p", "-S", "-"],
            &["capture-pane", "-p", "-S", "-", "-e", "-N"],
            &["display-message", "-p", "#{history_size}"],
        ],
    );
}

#[test]
fn a_reflow_of_lines_with_tabs_like_3_8() {
    // Narrower and wider again. The second line has a tab where the
    // line is cut at 20 columns.
    steps_like_3_8(
        (40, 10),
        b"a\tb\tc\td\te\r\nx\t\tb\tc\td\r\nend\r\n\r\n",
        &[
            &["resize-window", "-x", "20"],
            &["capture-pane", "-p", "-N", "-S", "-"],
            &["capture-pane", "-p", "-J", "-S", "-"],
            &["resize-window", "-x", "12"],
            &["capture-pane", "-p", "-N", "-S", "-"],
            &["resize-window", "-x", "40"],
            &["capture-pane", "-p", "-N", "-S", "-"],
            &["capture-pane", "-p", "-e", "-S", "-"],
        ],
    );
}

/// Reflow of the grid without tabs: a line wrapped at the pane's width,
/// a line of wide characters in an RGB colour (an extended line, so its
/// width is counted cell by cell), empty lines and enough lines for
/// history, through widths that cut wide characters and back.
#[test]
fn a_reflow_of_wrapped_and_wide_lines_like_3_8() {
    let mut input = Vec::new();
    for i in 0..60u8 {
        input.push(b'a' + i % 26);
    }
    input.extend_from_slice(b"\r\n\x1b[38;2;10;20;30m");
    input.extend_from_slice("漢字".repeat(15).as_bytes());
    input.extend_from_slice(b"\x1b[m\r\n\r\n\r\n");
    for i in 0..15 {
        input.extend_from_slice(format!("line {i}\r\n").as_bytes());
    }
    input.extend_from_slice(b"partial");
    let state: &[&str] = &[
        "display-message",
        "-p",
        "#{cursor_x},#{cursor_y} #{history_size}",
    ];
    let mut list: Vec<&[&str]> = Vec::new();
    for width in ["23", "7", "1", "50", "40"] {
        list.push(Box::leak(Box::new(["resize-window", "-x", width])));
        list.push(&["capture-pane", "-p", "-N", "-S", "-"]);
        list.push(&["capture-pane", "-p", "-J", "-S", "-"]);
        list.push(state);
    }
    list.push(&["capture-pane", "-p", "-e", "-S", "-"]);
    steps_like_3_8((40, 10), &input, &list);
}

#[test]
fn copy_mode_copies_tabs_like_3_8() {
    steps_like_3_8(
        (40, 10),
        TEXT,
        &[
            &["copy-mode"],
            x!("history-top"),
            x!("start-of-line"),
            x!("begin-selection"),
            x!("end-of-line"),
            COPY,
            BUFFER,
            CLEAR,
            // The whole pane.
            x!("history-top"),
            x!("begin-selection"),
            x!("history-bottom"),
            x!("end-of-line"),
            COPY,
            BUFFER,
            CLEAR,
            // A line that starts and one that ends with a tab.
            x!("history-top"),
            x!("cursor-down"),
            x!("select-line"),
            COPY,
            BUFFER,
            CLEAR,
            x!("cursor-down"),
            x!("select-line"),
            COPY,
            BUFFER,
        ],
    );
}

#[test]
fn a_selection_inside_a_tab_like_3_8() {
    steps_like_3_8(
        (40, 10),
        TEXT,
        &[
            &["copy-mode"],
            x!("history-top"),
            x!("start-of-line"),
            // Into the first tab, which covers columns 3 to 7.
            x!("-N", "5", "cursor-right"),
            WHERE,
            x!("begin-selection"),
            // Into the second, columns 11 to 15.
            x!("-N", "8", "cursor-right"),
            WHERE,
            COPY,
            BUFFER,
            CLEAR,
            // A rectangle over tabs.
            x!("history-top"),
            x!("start-of-line"),
            x!("-N", "2", "cursor-right"),
            x!("begin-selection"),
            x!("rectangle-on"),
            x!("-N", "2", "cursor-down"),
            x!("-N", "4", "cursor-right"),
            COPY,
            BUFFER,
        ],
    );
}

#[test]
fn copy_mode_searches_tabs_like_3_8() {
    steps_like_3_8(
        (40, 10),
        TEXT,
        &[
            &["copy-mode"],
            x!("history-top"),
            x!("start-of-line"),
            x!("search-forward-text", "two"),
            WHERE,
            x!("search-forward-text", "\t"),
            WHERE,
            x!("search-again"),
            WHERE,
            x!("search-again"),
            WHERE,
            x!("search-forward-text", "one\ttwo"),
            WHERE,
            x!("search-backward-text", "\tthree"),
            WHERE,
            x!("search-backward-text", "\t"),
            WHERE,
            x!("history-top"),
            x!("start-of-line"),
            x!("search-forward", "two.three"),
            WHERE,
            x!("search-forward", "indented"),
            WHERE,
            x!("search-forward", "last\t"),
            WHERE,
            x!("search-backward", "e\ttwo"),
            WHERE,
            x!("search-backward", "three"),
            WHERE,
            x!("history-top"),
            x!("search-forward-text", "word"),
            WHERE,
            &["display-message", "-p", "#{search_present} #{search_match}"],
        ],
    );
}

#[test]
fn copy_mode_moves_over_tabs_like_3_8() {
    let mut list: Vec<&[&str]> = vec![&["copy-mode"], x!("history-top"), x!("start-of-line")];
    // Past the last word too, where 3.8's cursor limit keeps the cursor
    // on the line.
    for _ in 0..8 {
        list.push(x!("next-word"));
        list.push(WHERE);
    }
    for _ in 0..7 {
        list.push(x!("previous-word"));
        list.push(WHERE);
    }
    for _ in 0..5 {
        list.push(x!("next-word-end"));
        list.push(WHERE);
    }
    list.push(x!("history-top"));
    list.push(x!("start-of-line"));
    for _ in 0..5 {
        list.push(x!("next-space"));
        list.push(WHERE);
    }
    for _ in 0..5 {
        list.push(x!("previous-space"));
        list.push(WHERE);
    }
    for _ in 0..4 {
        list.push(x!("next-space-end"));
        list.push(WHERE);
    }
    list.extend_from_slice(&[
        x!("history-top"),
        x!("cursor-down"),
        x!("end-of-line"),
        WHERE,
        x!("back-to-indentation"),
        WHERE,
        x!("start-of-line"),
        x!("jump-forward", "w"),
        WHERE,
        x!("jump-backward", "i"),
        WHERE,
        x!("jump-to-forward", "d"),
        WHERE,
        x!("cursor-down"),
        x!("end-of-line"),
        WHERE,
        x!("history-top"),
        x!("end-of-line"),
        WHERE,
    ]);
    steps_like_3_8((40, 10), TEXT, &list);
}

#[test]
fn words_next_to_tabs_like_3_8() {
    steps_like_3_8(
        (40, 10),
        TEXT,
        &[
            &["copy-mode"],
            x!("history-top"),
            x!("start-of-line"),
            x!("-N", "9", "cursor-right"),
            WHERE,
            x!("select-word"),
            COPY,
            BUFFER,
            CLEAR,
            // In a tab.
            x!("start-of-line"),
            x!("-N", "5", "cursor-right"),
            WHERE,
            x!("select-word"),
            COPY,
            BUFFER,
            CLEAR,
            x!("cursor-down"),
            x!("start-of-line"),
            WHERE,
            x!("select-word"),
            COPY,
            BUFFER,
        ],
    );
}

#[test]
#[expect(
    clippy::literal_string_with_formatting_args,
    reason = "tmux formats, not Rust format strings"
)]
fn a_pane_search_finds_text_with_tabs_like_3_8() {
    steps_like_3_8(
        (40, 10),
        TEXT,
        &[
            &["display-message", "-p", "#{C:two}"],
            &["display-message", "-p", "#{C:one\ttwo}"],
            &["display-message", "-p", "#{C:one*two}"],
            &["display-message", "-p", "#{C/r:one\ttwo}"],
            &["display-message", "-p", "#{C/r:one +two}"],
            &["display-message", "-p", "#{C/r:^\tindented}"],
            &["display-message", "-p", "#{C:word}"],
        ],
    );
}

/// The word and line under the mouse, on a server started from `bin`.
fn mouse_formats(bin: &Path, at: &[(u16, u16)]) -> Vec<String> {
    let (h, _dir) = pane_with(bin, (40, 10), TEXT);
    for args in [
        &["set", "-g", "mouse", "on"][..],
        &[
            "bind",
            "-n",
            "MouseDown1Pane",
            "set",
            "-gF",
            "@seen",
            "#{mouse_x},#{mouse_y} [#{mouse_word}] [#{mouse_line}]",
        ],
    ] {
        h.cmd().args(args).run().assert_success();
    }
    let mut client = PtyClient::attach(&h, 40, 10);
    h.wait_for("#{session_attached}", |v| v == "1", T);
    std::thread::sleep(Duration::from_millis(300));
    client.read_raw();
    let mut seen = Vec::new();
    for &(x, y) in at {
        h.cmd().args(["set", "-gu", "@seen"]).run().assert_success();
        client.click(x, y);
        // tmux waits half a second after an escape while the terminal
        // has not answered its queries, which a test terminal never
        // does. On 3.8 the click is lost when commands arrive in that
        // time, so wait before asking.
        std::thread::sleep(Duration::from_millis(700));
        seen.push(
            h.wait_for("#{@seen}", |v| !v.is_empty(), T)
                .escape_debug()
                .to_string(),
        );
    }
    h.kill_server();
    seen
}

#[test]
fn the_word_under_the_mouse_next_to_tabs_like_3_8() {
    // On a word before a tab, in a tab, on a word after one, in the
    // tab that starts a line and on a word of that line.
    let at = [(1, 0), (5, 0), (9, 0), (3, 1), (10, 1)];
    let want = mouse_formats(&harness::reference_bin(), &at);
    let got = mouse_formats(&harness::server_bin(), &at);
    assert!(want == got, "differs\n3.8:  {want:#?}\nthis: {got:#?}");
}

/// A search for a tab once never came back: the tab counted as no
/// column, so the search stood still on its first match. The line with
/// a background is what made it match.
#[test]
#[expect(
    clippy::literal_string_with_formatting_args,
    reason = "tmux formats, not Rust format strings"
)]
fn a_search_for_a_tab_in_copy_mode_ends() {
    let (h, _dir) = pane_with(
        &harness::server_bin(),
        (40, 12),
        b"one\ttwo\r\n\x1b[41m\x1b[K\ta\x1b[0m\r\nlast\t\r\n",
    );
    let pid: i32 = h.query("#{pid}").parse().expect("the server's pid");
    let (tx, rx) = channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for step in [
                &["copy-mode"][..],
                x!("history-top"),
                x!("search-forward-text", "\t"),
                x!("search-backward-text", "\t"),
            ] {
                h.cmd().args(step).run().assert_success();
            }
            tx.send(h.query("#{pane_in_mode}")).expect("send");
        });
        let answer = rx.recv_timeout(T);
        // A server that hangs would keep the thread, and with it the
        // test, waiting, and does not hear a kill-server either.
        if answer.is_err() {
            // SAFETY: a signal to the test's own server process.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        assert_eq!(answer.as_deref(), Ok("1"), "the search does not end");
    });
}

/// Word motions take Unicode whitespace as blank: a no-break space and
/// an ideographic space, which is two columns wide.
#[test]
fn copy_mode_moves_over_unicode_whitespace_like_3_8() {
    let mut list: Vec<&[&str]> = vec![&["copy-mode"], x!("history-top"), x!("start-of-line")];
    for _ in 0..3 {
        list.push(x!("next-word"));
        list.push(WHERE);
    }
    for _ in 0..3 {
        list.push(x!("previous-word"));
        list.push(WHERE);
    }
    for _ in 0..3 {
        list.push(x!("next-word-end"));
        list.push(WHERE);
    }
    list.push(x!("start-of-line"));
    for _ in 0..2 {
        list.push(x!("next-space"));
        list.push(WHERE);
    }
    steps_like_3_8(
        (40, 10),
        "one\u{a0}two\u{3000}three four\r\n".as_bytes(),
        &list,
    );
}
