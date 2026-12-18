//! Pane output on its way to an attached client: the text, wide and
//! combined characters, cursor moves, erases, line feeds and scrolling
//! that the screen writer handles.
//!
//! The tests named `*_like_3_8` check what a client shows, against tmux
//! 3.8, with the nested harness of `prompt/draw.rs`: the client under test
//! runs in a pane of an outer 3.8 server, and capture-pane of the outer
//! pane is the client's screen. The pane under test prints a first part,
//! waits, then prints a second part, so the second part reaches an
//! attached client through the writer and not a full redraw.
//!
//! `bytes_match_base_build` compares the bytes a client receives with
//! those of another build of tmux-rs (`TMUX_OUTPUT_BASE_BIN`), for
//! changes to the output path that must not change a byte.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use harness::{PtyClient, TmuxTestHarness};

use super::harness;
use super::prompt_draw::Nested;

const T: Duration = Duration::from_secs(5);

/// A file that a pane can cat, removed with the test.
struct Payload {
    dir: tempfile::TempDir,
    paths: Vec<PathBuf>,
}

impl Payload {
    fn new(parts: &[&[u8]]) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let paths = parts
            .iter()
            .enumerate()
            .map(|(i, data)| {
                let path = dir.path().join(format!("part{i}"));
                std::fs::write(&path, data).expect("write payload");
                path
            })
            .collect();
        Self { dir, paths }
    }

    /// A pane command that cats each part, pausing between them, then
    /// sleeps.
    fn command(&self) -> String {
        let cats: Vec<String> = self
            .paths
            .iter()
            .map(|p| format!("cat {}", p.display()))
            .collect();
        format!("sh -c '{}; exec sleep 1000'", cats.join("; sleep 0.3; "))
    }
}

/// Runs `parts` in the inner pane of a nested client (40x12 with a
/// status line) and waits until row `y` of the client is `last`.
fn nested_output(setup: &[&[&str]], parts: &[&[u8]], y: u16, last: &str) -> (Nested, Payload) {
    let n = Nested::new(setup);
    let payload = Payload::new(parts);
    n.run(&["respawn-pane", "-k", "-t", "0.0", &payload.command()]);
    n.wait_line(y, |l| l == last);
    (n, payload)
}

/// The client's rows `0..rows`, trailing spaces trimmed by capture-pane.
fn rows(n: &Nested, rows: usize) -> Vec<String> {
    let mut screen = n.screen();
    screen.resize(rows, String::new());
    screen
}

/// A rectangle of the client as (left, top, right, bottom).
type Rect = (usize, usize, usize, usize);

/// What the client shows after the pane printed `input`, with a popup
/// in the middle of the client or without. With the popup also the
/// rectangle it covers, as (left, top, right, bottom).
fn screen_after(input: &[u8], popup: bool) -> (Vec<String>, Option<Rect>) {
    screen_after_parts(&[input], popup)
}

/// As `screen_after`, with the pane printing `parts` one after another,
/// pausing between them.
fn screen_after_parts(parts: &[&[u8]], popup: bool) -> (Vec<String>, Option<Rect>) {
    let n = Nested::new(&[]);
    let mut child = None;
    let mut rect = None;
    if popup {
        child = Some(
            std::process::Command::new(harness::client_bin())
                .args(["-S", n.inner.socket_path(), "-f/dev/null", "display-popup"])
                .args(["-c", n.client_name(), "-w", "16", "-h", "5", "sleep 1000"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("display-popup"),
        );
        // The pane is empty, so what shows above the status line is
        // the popup.
        let start = Instant::now();
        loop {
            let screen = rows(&n, 11);
            let cells: Vec<(usize, usize)> = screen
                .iter()
                .enumerate()
                .flat_map(|(y, row)| {
                    row.chars()
                        .enumerate()
                        .filter(|(_, c)| *c != ' ')
                        .map(move |(x, _)| (x, y))
                })
                .collect();
            if cells.len() >= 2 * 16 + 2 * 3 {
                let xs = cells.iter().map(|c| c.0);
                let ys = cells.iter().map(|c| c.1);
                rect = Some((
                    xs.clone().min().unwrap(),
                    ys.clone().min().unwrap(),
                    xs.max().unwrap(),
                    ys.max().unwrap(),
                ));
                break;
            }
            assert!(start.elapsed() < T, "no popup: {screen:#?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    let payload = Payload::new(parts);
    n.run(&["respawn-pane", "-k", "-t", "0.0", &payload.command()]);
    n.wait_line(10, |l| l.starts_with("last"));
    // Let what follows the last text arrive too.
    std::thread::sleep(Duration::from_millis(200));
    let screen = rows(&n, 11);
    if let Some(mut child) = child {
        let _ = child.kill();
        let _ = child.wait();
    }
    (screen, rect)
}

/// A pane that prints under a popup is drawn around it: outside the
/// popup the client shows what it shows without one, and the popup stays
/// whole. Text, erases, inserts and deletes of characters and lines, and
/// scrolling in a region.
#[test]
fn output_under_a_popup_is_drawn_around_it() {
    let mut input = b"\x1b[2J\x1b[H".to_vec();
    for i in 0..11 {
        input.extend(format!("row {i:2} abcdefghijklmnopqrstuvwxyz012345\r\n").into_bytes());
    }
    input.extend_from_slice(
        b"\x1b[3;1H\x1b[2L\x1b[44mnew\x1b[m\x1b[5;5H\x1b[3P\x1b[6;10H\x1b[4@\x1b[7;20H\x1b[K\x1b[8;12H\x1b[1K          \x1b[2;9r\x1b[9;1H\n\n\x1b[2;1H\x1bM\x1b[r\x1b[10;3H\x1b[2X\x1b[4;1H\x1b[M\x1b[11;1Hlast",
    );

    let (plain, _) = screen_after(&input, false);
    let (covered, rect) = screen_after(&input, true);
    let (left, top, right, bottom) = rect.unwrap();
    assert!(right - left == 15 && bottom - top == 4, "{rect:?}");

    let cell = |screen: &[String], x: usize, y: usize| screen[y].chars().nth(x).unwrap_or(' ');
    for y in 0..11 {
        for x in 0..40 {
            let inside = (left..=right).contains(&x) && (top..=bottom).contains(&y);
            if inside {
                // The popup's border and its empty inside.
                let border = x == left || x == right || y == top || y == bottom;
                assert_eq!(
                    cell(&covered, x, y) != ' ',
                    border,
                    "popup at {x},{y}:\n{covered:#?}"
                );
            } else {
                assert_eq!(
                    cell(&covered, x, y),
                    cell(&plain, x, y),
                    "at {x},{y}\nwith popup: {covered:#?}\nwithout: {plain:#?}"
                );
            }
        }
    }
}

/// A redraw of the client draws every line from the screen. The outer
/// terminal is cleared first, so what it shows afterwards is what the
/// redraw drew: a wide character in the last columns, a line that wraps,
/// combining characters, cleared cells with a background, line drawing
/// characters, styles, wide characters in the middle of a line and
/// empty lines.
#[test]
fn a_redraw_draws_each_line_like_3_8() {
    let input = format!(
        concat!(
            "\x1b[2J\x1b[H{}\u{4e2d}\r\n{}\r\n",
            "e\u{301}\u{301}x\r\n",
            "\x1b[44m\x1b[K\x1b[0mdef  \x1b[41m  \x1b[0m  \x1b[42m\x1b[3X\x1b[0m|\r\n",
            "\x1b(0lqk\x1b(B p \x1b[1mb\x1b[0;4mu\x1b[0;7mr\x1b[0;31;46mc\x1b[0m e\r\n",
            "\r\n\x1b[7;11H\u{4e2d}\u{6587}\x1b[8;5H\x1b[46m\x1b[1K\x1b[0mmid\x1b[9;1Hdone",
        ),
        "x".repeat(38),
        "wrapped ".repeat(6),
    );
    let (n, _p) = nested_output(&[], &[input.as_bytes()], 8, "done");
    let want = [
        format!("{}\u{4e2d}", "x".repeat(38)),
        "wrapped wrapped wrapped wrapped wrapped".to_string(),
        "wrapped".to_string(),
        "e\u{301}\u{301}x".to_string(),
        "def      |".to_string(),
        "\u{250c}\u{2500}\u{2510} p burc e".to_string(),
        "          \u{4e2d}\u{6587}".to_string(),
        "    mid".to_string(),
        "done".to_string(),
    ];
    let before = rows(&n, 10);
    n.outer
        .cmd()
        .args(["send-keys", "-R"])
        .run()
        .assert_success();
    n.outer.cmd().args(["clear-history"]).run().assert_success();
    n.wait_line(0, str::is_empty);
    n.run(&["refresh-client"]);
    n.wait_line(0, |l| l.starts_with("xxx"));
    std::thread::sleep(Duration::from_millis(200));
    let after = rows(&n, 10);
    assert_eq!(after, before);
    assert_eq!(&after[..9], &want[..]);
}

/// fill-character is a format in 3.8: it is expanded with `is_outside`
/// set for what a client shows outside the window, and its first cell
/// fills that space when it is one column wide. An empty value and a
/// wide character give a space. pane-border-lines has the value spaces.
#[test]
fn the_space_outside_a_window_is_filled_like_3_8() {
    let n = Nested::new(&[]);
    n.run(&["set", "-g", "status", "off"]);
    n.run(&["set", "-g", "window-size", "manual"]);
    n.run(&["resize-window", "-x", "10", "-y", "3"]);
    // Row 0 has the pane, its right border and the fill. Row 5 is
    // below the window.
    let dots = "\u{b7}".repeat(40);
    n.wait_line(5, |l| l == dots);
    for (value, fill) in [
        ("x", "x"),
        ("", ""),
        ("#[fg=red]#{?is_outside,o,i}", "o"),
        ("ab", "a"),
        ("\u{4e2d}", ""),
        ("#[acs]a", "\u{2592}"),
        ("#{?is_inside,i,#[acs]~}", "\u{b7}"),
    ] {
        n.run(&["set", "-gw", "fill-character", value]);
        let want = fill.repeat(40);
        n.wait_line(5, |l| l == want);
        let top = n.wait_line(0, |l| {
            l.chars().count() == if fill.is_empty() { 11 } else { 40 }
        });
        assert_eq!(
            top,
            format!("{}\u{2502}{}", " ".repeat(10), fill.repeat(29)),
            "{value:?}"
        );
    }
    n.run(&["set", "-gw", "pane-border-lines", "spaces"]);
    n.wait_line(0, |l| {
        l == format!("{}{}", " ".repeat(11), "\u{b7}".repeat(29))
    });
}

/// What a 40x12 client of `bin` shows, with styles, after `setup` ran
/// on its server: the screen of the pane of a tmux 3.8 server that the
/// client is attached in. The status line is off and the borders have
/// 3.8's default styles. The pane's program runs `print` first.
pub(crate) fn nested_screen_of(bin: &Path, print: &str, setup: &[&[&str]]) -> Vec<String> {
    let mut inner = TmuxTestHarness::with_bin(bin);
    inner
        .new_session()
        .args(["-n", "main", "-x", "40", "-y", "12"])
        .args([format!("sh -c '{print}; exec sleep 1000'")])
        .run()
        .assert_success();
    inner.wait_ready(T);
    // The setup may enter a mode, which shows the pane as it is then.
    inner.wait_for("#{cursor_x},#{cursor_y}", |v| v != "0,0", T);
    let base: [&[&str]; 2] = [
        &["set", "-g", "status", "off"],
        &["set", "-g", "automatic-rename", "off"],
    ];
    for args in base.iter().chain(setup) {
        inner.cmd().args(*args).run().assert_success();
    }
    let mut outer = TmuxTestHarness::with_bin(harness::reference_bin());
    let attach = format!(
        "env TERM=tmux-256color {} -S {} attach",
        bin.display(),
        inner.socket_path()
    );
    outer
        .new_session()
        .args([
            "-x", "40", "-y", "12", &attach, ";", "set", "-g", "status", "off",
        ])
        .run()
        .assert_success();
    inner.wait_for("#{session_attached}", |v| v == "1", T);
    // Wait until the screen stays the same.
    let capture = || outer.cmd().args(["capture-pane", "-pe"]).run().stdout_str();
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
    inner.kill_server();
    outer.kill_server();
    last.lines().map(str::to_string).collect()
}

/// What a client shows after a pane printed the parts of `later`, with
/// half a second between them, while the client was attached and had
/// drawn everything: the screen of the pane of a
/// tmux 3.8 server that the client is attached in. `setup` runs before
/// the client attaches, on a window of 40 by 12.
fn nested_screen_after(bin: &Path, setup: &[&[&str]], later: &[&[u8]], ask: &str) -> Vec<String> {
    let dir = tempfile::tempdir().expect("temp dir");
    let go = dir.path().join("go");
    let mut print = String::new();
    for (i, part) in later.iter().enumerate() {
        let data = dir.path().join(format!("data{i}"));
        std::fs::write(&data, part).expect("write");
        if i > 0 {
            print.push_str("sleep 0.5; ");
        }
        print.push_str(&format!("cat {}; ", data.display()));
    }
    let mut inner = TmuxTestHarness::with_bin(bin);
    inner
        .new_session()
        .args(["-n", "main", "-x", "40", "-y", "12"])
        .args([format!(
            "sh -c 'printf zero; while [ ! -e {} ]; do sleep 0.05; done; {print}exec sleep 1000'",
            go.display(),
        )])
        .run()
        .assert_success();
    inner.wait_ready(T);
    inner.wait_for("#{cursor_x},#{cursor_y}", |v| v != "0,0", T);
    let base: [&[&str]; 2] = [
        &["set", "-g", "status", "off"],
        &["set", "-g", "automatic-rename", "off"],
    ];
    for args in base.iter().chain(setup) {
        inner.cmd().args(*args).run().assert_success();
    }
    let mut outer = TmuxTestHarness::with_bin(harness::reference_bin());
    let attach = format!(
        "env TERM=tmux-256color {} -S {} attach",
        bin.display(),
        inner.socket_path()
    );
    outer
        .new_session()
        .args([
            "-x", "40", "-y", "12", &attach, ";", "set", "-g", "status", "off",
        ])
        .run()
        .assert_success();
    inner.wait_for("#{session_attached}", |v| v == "1", T);
    let capture = || outer.cmd().args(["capture-pane", "-pe"]).run().stdout_str();
    let settle = |what: &str| {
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
            assert!(
                start.elapsed() < T,
                "the screen does not settle {what}:\n{last}"
            );
        }
        last
    };
    settle("before");
    let before = inner
        .cmd()
        .args(["display", "-p", "#{cursor_x},#{cursor_y}"])
        .run()
        .stdout_trimmed();
    std::fs::write(&go, b"").expect("write");
    inner.wait_for("#{cursor_x},#{cursor_y}", |v| v != before, T);
    std::thread::sleep(Duration::from_millis(500 * later.len() as u64));
    let last = settle("after");
    let mut lines: Vec<String> = last.lines().map(str::to_string).collect();
    if !ask.is_empty() {
        lines.push(
            outer
                .cmd()
                .args(["display", "-p", ask])
                .run()
                .stdout_trimmed(),
        );
    }
    inner.kill_server();
    outer.kill_server();
    lines
}

/// Checks that this build shows what tmux 3.8 shows when a pane prints
/// the parts of `later` on an attached client, after `setup`.
fn screen_after_like_3_8(name: &str, setup: &[&[&str]], later: &[&[u8]]) {
    terminal_after_like_3_8(name, setup, later, "");
}

/// As `screen_after_like_3_8`, and the terminal's answer to the format
/// `ask` must be the same too, as the last line of what is returned.
/// The terminal is a pane of a 3.8 server, so its formats tell what it
/// was sent besides text.
fn terminal_after_like_3_8(
    name: &str,
    setup: &[&[&str]],
    later: &[&[u8]],
    ask: &str,
) -> Vec<String> {
    let want = nested_screen_after(&harness::reference_bin(), setup, later, ask);
    let got = nested_screen_after(&harness::server_bin(), setup, later, ask);
    assert!(
        want == got,
        "{name} differs\n3.8:\n{}\nthis:\n{}",
        want.join("\n")
            .escape_debug()
            .to_string()
            .replace("\\n", "\n"),
        got.join("\n")
            .escape_debug()
            .to_string()
            .replace("\\n", "\n"),
    );
    want
}

/// A pane's progress bar (OSC 9;4) is passed on to the terminal of a
/// client that shows the pane as its active one (3.8), when the
/// terminal has the progressbar feature.
#[test]
fn a_progress_bar_reaches_the_terminal_like_3_8() {
    let seen = terminal_after_like_3_8(
        "progress",
        &[],
        &[b"\x1b]9;4;1;42\x1b\\working"],
        "#{pane_pb_state} #{pane_pb_progress}",
    );
    assert_eq!(seen.last().map(String::as_str), Some("normal 42"));
}

/// A window of 60 by 30 on a client of 40 by 12: the client shows a
/// part of it.
const BIGGER: [&[&str]; 2] = [
    &["set", "-g", "window-size", "manual"],
    &["resize-window", "-x", "60", "-y", "30"],
];

/// The lines of a window of 30 rows, numbered, without scrolling.
fn numbered_rows() -> String {
    (1..=30)
        .map(|i| format!("\x1b[{i};1Hrow {i} of the window"))
        .collect()
}

/// A client that shows part of a bigger window follows the cursor so
/// that the cursor's row is the last one it shows (3.8). Before, the
/// cursor's row was in the middle.
#[test]
fn a_bigger_window_scrolls_with_the_cursor_at_the_edge_like_3_8() {
    let later = numbered_rows() + "\x1b[16;1H";
    screen_after_like_3_8("offset", &BIGGER, &[later.as_bytes()]);
}

/// Clearing in a window bigger than the client, under a status line at
/// the top, clears the rows the client shows and leaves the status
/// line alone.
#[test]
fn clearing_a_bigger_window_under_a_status_line_like_3_8() {
    let setup: [&[&str]; 6] = [
        BIGGER[0],
        BIGGER[1],
        &["set", "-g", "status", "on"],
        &["set", "-g", "status-position", "top"],
        &["set", "-g", "status-style", "bg=green,fg=black"],
        &["set", "-g", "status-right", ""],
    ];
    // Fill the rows the client shows. Then clear from the middle of
    // them to the end of the screen. The cursor stays in the view, so
    // nothing but the clear draws.
    let rows: String = (1..=11)
        .map(|i| format!("\x1b[{i};1Hrow {i} of the window"))
        .collect();
    screen_after_like_3_8("clear", &setup, &[rows.as_bytes(), b"\x1b[6;5H\x1b[J"]);
}

/// Checks that this build shows what tmux 3.8 shows after `setup`.
pub(crate) fn screen_like_3_8(name: &str, setup: &[&[&str]]) {
    screen_of_like_3_8(name, "printf zero", setup);
}

/// As `screen_like_3_8`, for a pane whose program runs `print` first.
pub(crate) fn screen_of_like_3_8(name: &str, print: &str, setup: &[&[&str]]) {
    let want = nested_screen_of(&harness::reference_bin(), print, setup);
    let got = nested_screen_of(&harness::server_bin(), print, setup);
    let row = want
        .iter()
        .zip(&got)
        .position(|(a, b)| a != b)
        .unwrap_or(want.len().min(got.len()));
    assert!(
        want == got,
        "{name} differs in row {row}\n3.8:  {}\nthis: {}",
        want.get(row)
            .map_or(String::new(), |r| r.escape_debug().to_string()),
        got.get(row)
            .map_or(String::new(), |r| r.escape_debug().to_string()),
    );
}

const SPLIT_H: &[&str] = &["split-window", "-h", "-d", "-l", "15", "sleep 1000"];
const SPLIT_V: &[&str] = &["split-window", "-v", "-d", "-l", "4", "sleep 1000"];
const SPLIT_V2: &[&str] = &[
    "split-window",
    "-v",
    "-d",
    "-t",
    ":.2",
    "-l",
    "3",
    "sleep 1000",
];

macro_rules! screens_like_3_8 {
    ($($test:ident => $setup:expr,)*) => {
        $(
            #[test]
            fn $test() {
                screen_like_3_8(stringify!($test), $setup);
            }
        )*
    };
}

/// Borders and a status line in theme colours (3.8), for the theme
/// cases.
const THEMED_BORDER: &[&str] = &[
    "set",
    "-g",
    "pane-border-style",
    "fg=themecyan,bg=themeblack",
];
const THEMED_ACTIVE: &[&str] = &[
    "set",
    "-g",
    "pane-active-border-style",
    "fg=themegreen,bg=themedarkgrey",
];
const THEMED_STATUS: &[&str] = &[
    "set",
    "-g",
    "status-style",
    "fg=themewhite,bg=themelightgrey,us=thememagenta",
];

screens_like_3_8! {
    borders_of_two_panes_side_by_side_like_3_8 => &[SPLIT_H],
    borders_of_two_panes_side_by_side_other_active_like_3_8 =>
        &[SPLIT_H, &["select-pane", "-t", ":.1"]],
    borders_of_two_panes_above_each_other_like_3_8 => &[SPLIT_V],
    borders_of_two_panes_above_each_other_other_active_like_3_8 =>
        &[SPLIT_V, &["select-pane", "-t", ":.1"]],
    borders_of_three_panes_like_3_8 => &[SPLIT_H, SPLIT_V],
    borders_of_three_panes_second_active_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["select-pane", "-t", ":.1"]],
    borders_of_three_panes_third_active_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["select-pane", "-t", ":.2"]],
    borders_of_four_panes_like_3_8 => &[SPLIT_H, SPLIT_V, SPLIT_V2, &["select-pane", "-t", ":.3"]],
    borders_with_double_lines_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["set", "-g", "pane-border-lines", "double"]],
    borders_with_heavy_lines_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["set", "-g", "pane-border-lines", "heavy"]],
    borders_with_simple_lines_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["set", "-g", "pane-border-lines", "simple"]],
    borders_with_numbers_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["set", "-g", "pane-border-lines", "number"]],
    borders_of_spaces_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["set", "-g", "pane-border-lines", "spaces"],
          &["set", "-g", "pane-border-style", "bg=blue"],
          &["set", "-g", "pane-active-border-style", "bg=green"]],
    pane_status_at_the_top_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["set", "-g", "pane-border-status", "top"],
          &["set", "-g", "pane-border-format", "#[fg=red]#{pane_index}#[default] #{?pane_active,#[bold]act,oth} "]],
    pane_status_at_the_bottom_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["set", "-g", "pane-border-status", "bottom"],
          &["set", "-g", "pane-border-format", "#[fg=red]#{pane_index}#[default] #{?pane_active,#[bold]act,oth} "],
          &["select-pane", "-t", ":.2"]],
    pane_status_with_the_default_format_and_the_mouse_like_3_8 =>
        &[SPLIT_H, &["set", "-g", "pane-border-status", "bottom"], &["set", "-g", "mouse", "on"]],
    pane_status_of_one_pane_like_3_8 =>
        &[&["set", "-g", "pane-border-status", "top"],
          &["set", "-g", "pane-border-format", " #{pane_index} #[fg=red]one "]],
    theme_colours_of_a_terminal_like_3_8 =>
        &[SPLIT_H, &["set", "-s", "theme", "terminal"], THEMED_BORDER, THEMED_ACTIVE, THEMED_STATUS],
    theme_colours_of_a_dark_theme_like_3_8 =>
        &[SPLIT_H, &["set", "-s", "theme", "dark"], THEMED_BORDER, THEMED_ACTIVE, THEMED_STATUS],
    theme_colours_of_a_light_theme_like_3_8 =>
        &[SPLIT_H, &["set", "-s", "theme", "light"], THEMED_BORDER, THEMED_ACTIVE, THEMED_STATUS],
    theme_colours_detected_like_3_8 =>
        &[SPLIT_H, THEMED_BORDER, THEMED_ACTIVE, THEMED_STATUS],
    theme_colours_set_after_drawing_like_3_8 =>
        &[SPLIT_H, &["set", "-s", "theme", "dark"], THEMED_BORDER, THEMED_ACTIVE, THEMED_STATUS,
          &["set", "-s", "dark-theme-cyan", "#{?client_utf8,colour100,blue}"],
          &["set", "-s", "dark-theme-green", "#102030"],
          &["set", "-s", "dark-theme-dark-grey", "themered"],
          &["set", "-s", "dark-theme-light-grey", "nonsense#{e|+:1,1}"]],
    border_indicators_off_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["set", "-g", "pane-border-indicators", "off"]],
    border_indicators_arrows_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["set", "-g", "pane-border-indicators", "arrows"]],
    border_indicators_both_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["set", "-g", "pane-border-indicators", "both"], &["select-pane", "-t", ":.1"]],
    the_marked_pane_has_reversed_borders_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["select-pane", "-m", "-t", ":.1"]],
    a_zoomed_pane_has_no_borders_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["resize-pane", "-Z", "-t", ":.0"]],
    a_window_smaller_than_the_client_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["set", "-g", "fill-character", "x"], &["set", "-g", "window-size", "manual"],
          &["resize-window", "-x", "30", "-y", "8"]],
    a_window_larger_than_the_client_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["set", "-g", "window-size", "manual"],
          &["resize-window", "-x", "60", "-y", "20"]],
    a_window_larger_than_the_client_with_pane_status_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["set", "-g", "pane-border-status", "top"],
            &["set", "-g", "pane-border-format", " #{pane_index} #[fg=red]p "], &["set", "-g", "window-size", "manual"],
          &["resize-window", "-x", "60", "-y", "20"], &["select-pane", "-t", ":.2"]],
    floating_panes_like_3_8 =>
        &[SPLIT_H, FLOAT, &["new-pane", "-d", "-x", "12", "-y", "4", "-X", "20", "-Y", "6", "sleep 1000"]],
    a_raised_floating_pane_like_3_8 =>
        &[FLOAT, &["new-pane", "-x", "12", "-y", "4", "-X", "6", "-Y", "4", "sleep 1000"],
          &["select-pane", "-t", ":.1"]],
    a_pane_floating_over_a_zoom_like_3_8 =>
        &[SPLIT_H, &["resize-pane", "-Z"],
          &["new-pane", "-A", "-x", "16", "-y", "5", "-X", "2", "-Y", "1", "sleep 1000"]],
    only_floating_panes_left_like_3_8 =>
        &[FLOAT, &["set", "-g", "fill-character", "#{?is_inside,i,o}"], &["kill-pane", "-t", ":.0"]],
    a_floating_pane_without_a_border_like_3_8 =>
        &[SPLIT_H, FLOAT_NONE, &["select-pane", "-t", ":.0"]],
    a_floating_pane_without_a_border_on_top_like_3_8 =>
        &[SPLIT_H, FLOAT, FLOAT_NONE],
    tiled_panes_with_no_border_lines_like_3_8 =>
        &[SPLIT_H, SPLIT_V, &["set", "-g", "pane-border-lines", "none"]],
    floating_status_lines_at_the_top_like_3_8 =>
        &[SPLIT_H, FLOAT, FLOAT_NONE, &["set", "-g", "pane-border-status", "top-floating"]],
    floating_status_lines_at_the_bottom_like_3_8 =>
        &[SPLIT_H, FLOAT, &["set", "-g", "pane-border-status", "bottom-floating"]],
    status_lines_of_floating_and_tiled_panes_like_3_8 =>
        &[SPLIT_H, FLOAT, &["set", "-g", "pane-border-status", "top"]],
    arrows_on_a_floating_pane_like_3_8 =>
        &[SPLIT_H, FLOAT, &["set", "-g", "pane-border-indicators", "arrows"]],
    a_floating_pane_with_its_own_border_lines_like_3_8 =>
        &[SPLIT_H, &["new-pane", "-B", "double", "-x", "16", "-y", "5", "-X", "2", "-Y", "1", "sleep 1000"]],
}

/// A floating pane of 16 by 5 at 6,3 without a border (ENG-156).
const FLOAT_NONE: &[&str] = &[
    "new-pane",
    "-B",
    "none",
    "-x",
    "16",
    "-y",
    "5",
    "-X",
    "6",
    "-Y",
    "3",
    "sleep 1000",
];

/// A floating pane of 16 by 5 at 2,1 (ENG-152).
const FLOAT: &[&str] = &[
    "new-pane",
    "-x",
    "16",
    "-y",
    "5",
    "-X",
    "2",
    "-Y",
    "1",
    "sleep 1000",
];

/// Lines with tabs: between words, first in a line, over cells with a
/// background and after a cell with one.
const TABS: &str = r#"printf "one\ttwo\tthree\n\tindented word\n\033[41m\033[K\ta\tb\033[0m\nx\033[44m \033[0m\ty\tz\nlast\t\n""#;

macro_rules! tab_screens_like_3_8 {
    ($($(#[$attr:meta])* $test:ident => $setup:expr,)*) => {
        $(
            #[test]
            $(#[$attr])*
            fn $test() {
                screen_of_like_3_8(stringify!($test), TABS, $setup);
            }
        )*
    };
}

tab_screens_like_3_8! {
    tabs_after_a_redraw_like_3_8 => &[],
    tabs_in_a_split_like_3_8 => &[SPLIT_H],
    tabs_under_a_selection_like_3_8 => &[
        &["set", "-g", "mode-style", "bg=yellow,fg=black"],
        &["copy-mode"],
        &["send-keys", "-X", "history-top"],
        &["send-keys", "-X", "-N", "5", "cursor-right"],
        &["send-keys", "-X", "begin-selection"],
        &["send-keys", "-X", "-N", "2", "cursor-down"],
        &["send-keys", "-X", "-N", "6", "cursor-right"],
    ],
}

/// With arrows as indicators and the third pane active, 3.8 draws an
/// arrow on the border below the first pane too.
#[test]
fn border_indicators_arrows_third_active_like_3_8() {
    screen_like_3_8(
        "arrows",
        &[
            SPLIT_H,
            SPLIT_V,
            &["set", "-g", "pane-border-indicators", "arrows"],
            &["select-pane", "-t", ":.2"],
        ],
    );
}

/// With numbered border lines, the border of a single pane in a window
/// smaller than the client shows the pane's number in 3.8.
#[test]
fn numbered_border_of_a_single_pane_like_3_8() {
    screen_like_3_8(
        "numbers",
        &[
            &["set", "-g", "pane-border-lines", "number"],
            &["set", "-g", "fill-character", "x"],
            &["set", "-g", "window-size", "manual"],
            &["resize-window", "-x", "20", "-y", "6"],
        ],
    );
}

/// Synchronized output (DECSET 2026) holds a pane's changes back until
/// the program ends the mode, then draws the lines that changed.
#[test]
fn synchronized_output_is_drawn_when_it_ends_like_3_8() {
    let first = "top\r\nsecond\r\nthird\x1b[?2026h";
    let second = concat!(
        "\x1b[1;1HTOP\x1b[2;3H\x1b[K\x1b[5;4Hfar",
        "\x1b[3;1H\x1b[L\x1b[?2026l\x1b[8;1Hdone",
    );
    let (n, _p) = nested_output(&[], &[first.as_bytes(), second.as_bytes()], 7, "done");
    assert_eq!(
        rows(&n, 8),
        ["TOP", "se", "", "third", "", "   far", "", "done"]
    );
    assert_eq!(n.inner.query("#{synchronized_output_flag}").trim(), "0");
}

/// A program that leaves synchronized output on gets it ended after a
/// second, so the pane does not stay frozen.
#[test]
fn synchronized_output_ends_after_a_second_like_3_8() {
    // The mode starts in a second part, when the pane's first redraw is
    // done: a redraw of the pane ends the mode.
    let (n, _p) = nested_output(&[], &[b"shown\r\n", b"\x1b[?2026hheld"], 0, "shown");
    n.inner
        .wait_for("#{synchronized_output_flag}", |v| v.trim() == "1", T);
    let start = Instant::now();
    // The text after the mode started is on the pane's screen and not on
    // the client's.
    let pane = n.inner.cmd().args(["capture-pane", "-p"]).run();
    assert!(pane.stdout_str().contains("held"));
    let shown = rows(&n, 2);
    if start.elapsed() < Duration::from_millis(500) {
        assert_eq!(shown, ["shown", ""]);
    }
    n.wait_line(1, |l| l == "held");
    assert!(start.elapsed() >= Duration::from_millis(500));
    assert_eq!(n.inner.query("#{synchronized_output_flag}").trim(), "0");
}

#[test]
fn text_wraps_with_wide_and_combined_like_3_8() {
    // 38 columns of text, then a wide character that does not fit in the
    // two columns left before the edge after one more, so it wraps.
    // Then combining marks, an emoji with VS16 and a regional indicator
    // pair, written after a pause.
    let first = "a".repeat(39) + "\u{4e2d}\u{6587}x";
    let second = "\r\ne\u{301}e\u{301}\u{2764}\u{fe0f}|\u{1f1e9}\u{1f1ea}|end";
    let last = "e\u{301}e\u{301}\u{2764}\u{fe0f}|\u{1f1e9}\u{1f1ea}|end";
    let (n, _p) = nested_output(&[], &[first.as_bytes(), second.as_bytes()], 2, last);
    assert_eq!(
        rows(&n, 3),
        [
            "a".repeat(39),
            "\u{4e2d}\u{6587}x".to_string(),
            last.to_string(),
        ]
    );
}

#[test]
fn overwriting_wide_characters_like_3_8() {
    // A narrow character over the second half of a wide one, and a wide
    // one over two narrow ones.
    let first = "\u{4e2d}\u{6587}\u{5b57}abcd";
    let second = "\x1b[1;4Hx\x1b[1;8H\u{97f3}";
    let (n, _p) = nested_output(&[], &[first.as_bytes(), second.as_bytes()], 0, "中 x字a音d");
    assert_eq!(rows(&n, 1), ["中 x字a音d"]);
}

#[test]
fn cursor_moves_and_erases_like_3_8() {
    // Ten rows of 30 digits, then: EL 0, 1 and 2, cursor moves relative
    // and absolute, a tab, backspace, and ED 1 and 0 with a background.
    let mut first = Vec::new();
    for y in 0..10 {
        let digit = char::from(b'0' + y as u8);
        first.extend(std::iter::repeat_n(digit as u8, 30));
        if y != 9 {
            first.extend_from_slice(b"\r\n");
        }
    }
    let second = concat!(
        "\x1b[41m\x1b[2;3H\x1b[1J\x1b[0m", // ED 1 with a red background
        "\x1b[3;5H\x1b[K",                 // row 2 from column 4
        "\x1b[4;5H\x1b[1K",                // row 3 up to column 4
        "\x1b[5;5H\x1b[2K",                // all of row 4
        "\x1b[6;1HA\x1b[2CB",              // A, two right, B
        "\x1b[3BC\x1b[2AD",                // three down, C, two up, D
        "\x1b[7;10H\x1b[3DE",              // three left, E
        "\x1b[8;1H\tF\x08G",               // tab, F, backspace over it with G
        "\x1b[10;20H\x1b[J",               // ED 0
        "\x1b[10;1Hend",
    );
    let (n, _p) = nested_output(&[], &[&first, second.as_bytes()], 9, "end9999999999999999");
    let digits = |d: &str, n: usize| d.repeat(n);
    assert_eq!(
        rows(&n, 10),
        [
            String::new(),
            format!("   {}", digits("1", 27)),
            digits("2", 4),
            format!("     {}", digits("3", 25)),
            String::new(),
            format!("A55B{}", digits("5", 26)),
            format!("66666DE{}", digits("6", 23)),
            format!("77777777G{}", digits("7", 21)),
            format!("8888C{}", digits("8", 25)),
            format!("end{}", digits("9", 16)),
        ]
    );
}

#[test]
fn line_feeds_scroll_like_3_8() {
    // Thirty numbered lines in an eleven row pane, then a scroll region
    // of rows 3 to 6 with line feeds at its bottom.
    let first: Vec<u8> = (0..30)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\r\n")
        .into_bytes();
    let second = "\x1b[3;6r\x1b[6;1H\nA\nB\x1b[r\x1b[11;1Hend";
    let (n, _p) = nested_output(&[], &[&first, second.as_bytes()], 10, "ende 29");
    assert_eq!(
        rows(&n, 11),
        [
            "line 19", "line 20", "line 23", "line 24", "A", "B", "line 25", "line 26", "line 27",
            "line 28", "ende 29",
        ]
        .map(str::to_string)
    );
}

#[test]
fn scrolling_a_narrow_pane_like_3_8() {
    // Two panes side by side: scrolling the left one cannot use the
    // terminal's scroll region, so its lines are redrawn.
    let first: Vec<u8> = (0..15)
        .map(|i| format!("row {i}"))
        .collect::<Vec<_>>()
        .join("\r\n")
        .into_bytes();
    let second = "\r\nmore\r\nlast";
    let (n, _p) = nested_output(
        &[&["split-window", "-h", "-d", "-l", "19", "sleep 1000"]],
        &[&first, second.as_bytes()],
        10,
        "last                │",
    );
    let left: Vec<String> = rows(&n, 11)
        .iter()
        .map(|l| l.split('│').next().unwrap_or("").trim_end().to_string())
        .collect();
    assert_eq!(
        left,
        [
            "row 6", "row 7", "row 8", "row 9", "row 10", "row 11", "row 12", "row 13", "row 14",
            "more", "last",
        ]
        .map(str::to_string)
    );
}

/// What a client attached to a server running `bin` receives while a
/// pane prints `input`, after the first full draw. `setup` runs before
/// the client attaches.
#[expect(
    clippy::too_many_lines,
    reason = "predates the lint; splitting it up is separate work"
)]
fn client_bytes(bin: &Path, case: &ByteCase) -> Vec<u8> {
    let dir = tempfile::tempdir().expect("temp dir");
    let go = dir.path().join("go");
    let file = dir.path().join("input");
    std::fs::write(&file, &case.input).expect("write input");
    let command = format!(
        "sh -c 'while [ ! -e {} ]; do sleep 0.01; done; cat {}; exec sleep 1000'",
        go.display(),
        file.display()
    );

    let mut h = TmuxTestHarness::with_bin(bin);
    let pane = if case.popup { "sleep 1000" } else { &command };
    // A fixed window name: the automatic one depends on timing and
    // shows in the tree mode case.
    h.new_session()
        .args(["-n", "main", "-x", "80", "-y", "24", pane])
        .run()
        .assert_success();
    h.wait_ready(T);
    h.cmd()
        .args(["set", "-g", "status", "off"])
        .run()
        .assert_success();
    // The window's name follows the pane's command, and a new name
    // redraws the borders up to half a second after the output. On a
    // slow build that redraw lands in the bytes compared.
    h.cmd()
        .args(["set", "-g", "automatic-rename", "off"])
        .run()
        .assert_success();
    for args in &case.setup {
        h.cmd().args(args).run().assert_success();
    }
    let mut client = PtyClient::attach(&h, case.size.0, case.size.1);
    read_until_quiet(&mut client, Duration::from_millis(300));
    if let Some((xpixel, ypixel)) = case.pixels {
        client.resize_pixels(case.size.0, case.size.1, xpixel, ypixel);
        h.wait_for("#{client_cell_width}", |w| w != "0" && !w.is_empty(), T);
        read_until_quiet(&mut client, Duration::from_millis(300));
    }
    let mut popup = None;
    if case.popup {
        let name = h
            .cmd()
            .args(["list-clients", "-F", "#{client_name}"])
            .run()
            .stdout_trimmed();
        // display-popup waits until the popup closes, so it runs on.
        popup = Some(
            std::process::Command::new(bin)
                .args(["-S", h.socket_path(), "display-popup", "-c", &name])
                .args(["-w", "50", "-h", "16", &command])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("display-popup"),
        );
        read_until_quiet(&mut client, Duration::from_millis(300));
    }

    let mut overlay = None;
    if !case.overlay.is_empty() {
        let name = h
            .cmd()
            .args(["list-clients", "-F", "#{client_name}"])
            .run()
            .stdout_trimmed();
        let args: Vec<String> = case
            .overlay
            .iter()
            .map(|a| a.replace("{client}", &name))
            .collect();
        overlay = Some(
            std::process::Command::new(bin)
                .args(["-S", h.socket_path(), "-f/dev/null"])
                .args(&args)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("overlay command"),
        );
        read_until_quiet(&mut client, Duration::from_millis(300));
    }

    std::fs::write(&go, b"").expect("write go");
    // The pane's loop can take a while to see the file on a busy
    // machine, so wait for the first bytes before waiting for quiet.
    let start = Instant::now();
    let mut out = Vec::new();
    while out.is_empty() {
        assert!(start.elapsed() < T, "no output for the input");
        out = client.read_raw();
        std::thread::sleep(Duration::from_millis(10));
    }
    out.extend(read_until_quiet(&mut client, Duration::from_millis(500)));
    let mut waiting = Vec::new();
    if !case.after.is_empty() {
        let name = h
            .cmd()
            .args(["list-clients", "-F", "#{client_name}"])
            .run()
            .stdout_trimmed();
        for args in &case.after {
            let args: Vec<String> = args.iter().map(|a| a.replace("{client}", &name)).collect();
            // Some commands (display-menu) wait until what they show
            // closes, so do not wait for those.
            let mut child = std::process::Command::new(bin)
                .args(["-S", h.socket_path(), "-f/dev/null"])
                .args(&args)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("after command");
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(1) {
                if let Some(status) = child.try_wait().expect("wait") {
                    assert!(status.success(), "{args:?} failed");
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            waiting.push(child);
            out.extend_from_slice(b"\n--\n");
            out.extend(read_until_quiet(&mut client, Duration::from_millis(300)));
        }
    }
    h.kill_server();
    for mut child in waiting {
        let _ = child.kill();
        let _ = child.wait();
    }
    for mut child in popup.into_iter().chain(overlay) {
        let _ = child.kill();
        let _ = child.wait();
    }
    out
}

/// Reads the client's output until none arrives for `quiet`.
fn read_until_quiet(client: &mut PtyClient, quiet: Duration) -> Vec<u8> {
    let start = Instant::now();
    let mut last = Instant::now();
    let mut out = Vec::new();
    while last.elapsed() < quiet {
        let chunk = client.read_raw();
        if !chunk.is_empty() {
            out.extend_from_slice(&chunk);
            last = Instant::now();
        }
        assert!(start.elapsed() < T * 2, "output does not stop");
        std::thread::sleep(Duration::from_millis(10));
    }
    out
}

/// One case of the byte comparison.
struct ByteCase {
    name: &'static str,
    /// Commands run before the client attaches.
    setup: Vec<Vec<&'static str>>,
    /// What the pane prints.
    input: Vec<u8>,
    /// The client's size.
    size: (u16, u16),
    /// Print in a popup instead of the pane.
    popup: bool,
    /// Commands run one by one after the pane has printed, with what
    /// each makes the client receive. `{client}` is the client's name.
    after: Vec<Vec<&'static str>>,
    /// A command that puts an overlay (a popup, a menu) on the client
    /// before the pane prints, so the pane draws under it. It may run
    /// until the overlay closes.
    overlay: Vec<&'static str>,
    /// The size of the client's terminal in pixels, set after it
    /// attaches; none when not given, as most terminals.
    pixels: Option<(u16, u16)>,
}

#[expect(
    clippy::too_many_lines,
    reason = "predates the lint; splitting it up is separate work"
)]
fn byte_cases() -> Vec<ByteCase> {
    let numbered: Vec<u8> = (0..60)
        .map(|i| format!("line {i} {}", "x".repeat(i % 70)))
        .collect::<Vec<_>>()
        .join("\r\n")
        .into_bytes();
    // Small enough to arrive in one read: a popup that scrolls is
    // redrawn whole, so a split read would show a different state.
    let short: Vec<u8> = (0..20)
        .map(|i| format!("short {i}"))
        .collect::<Vec<_>>()
        .join("\r\n")
        .into_bytes();
    // Enough for some history, and still one read.
    let rows: Vec<u8> = (0..45)
        .map(|i| format!("row {i}"))
        .collect::<Vec<_>>()
        .join("\r\n")
        .into_bytes();
    let wide = "\u{4e2d}\u{6587}".repeat(50)
        + "e\u{301}x\u{2764}\u{fe0f}y\u{1f1e9}\u{1f1ea}z\u{1f468}\u{200d}\u{1f469}";
    let moves = concat!(
        "\x1b[2J\x1b[H0123456789\r\n0123456789\r\n0123456789",
        "\x1b[1;5H\x1b[K\x1b[2;5H\x1b[1K\x1b[3;5H\x1b[2K",
        "\x1b[10;10Habc\x1b[3Aup\x1b[2Bdn\x1b[5Crt\x1b[4Dlf\x08\x08bs\tTAB",
        "\x1b[44m\x1b[12;40H\x1b[J\x1b[0m\x1b[42m\x1b[5;5H\x1b[1J\x1b[0mtext",
        "\x1b[43m\x1b[20;1H\x1b[K\r\n\r\n\x1b[0mafter",
    )
    .as_bytes()
    .to_vec();
    let region = concat!(
        "\x1b[2J\x1b[Htop\x1b[5;10r\x1b[10;1H",
        "a\nb\nc\nd\ne\nf\ng\x1b[41m\nh\ni\x1b[0m\x1b[r\x1b[24;1Hbottom\n\n\nend",
    )
    .as_bytes()
    .to_vec();
    let split = || vec![vec!["split-window", "-h", "-d", "-l", "30", "sleep 1000"]];
    // What the parser's own handlers draw: repeats, character sets,
    // tabs, the saved cursor, colon forms of SGR, a title, a bell,
    // origin, column, insert and wrap modes, the alignment test and
    // bytes that are not UTF-8.
    let parser = concat!(
        "\x1b[2J\x1b[Hab\x1b[5b\x1b(0lqk\x1b(B\x0e\x1b)0x\x0f\tT\x1b[ZZ\x1bH\x1b[3g\r\n",
        "\x1b[4:3;38:2::10:20:30mcurly\x1b[58;5;3mline\x1b[m \x1b[1;31;44;53mstyle\x1b[0m\r\n",
        "\x1b7\x1b[10;10H\x1b[32msaved\x1b8back\x1b[s\x1b[12;1Hx\x1b[uy\r\n",
        "\x1b]2;a title\x07\x07title\r\n",
        "\x1b[?6h\x1b[2;5r\x1b[1;1Horigin\x1b[?6l\x1b[r\x1b[8;1H\x1b[?3lcolumns",
        "\x1b[4hins\x1b[4l\x1b[?7l\x1b[1;78Hnowrap\x1b[?7h\x1b[9;1Hmid\x1b#8\x1b[5;5Hend",
    )
    .as_bytes()
    .iter()
    .copied()
    .chain(*b"\xff\xe2\x82!")
    .collect::<Vec<u8>>();
    // What makes the parser ask for a redraw: the palette, the default
    // colours and a full reset.
    let parser_redraw = concat!(
        "\x1b[2J\x1b[Hone\x1b]4;1;#102030\x07\x1b[31mred\x1b[m\x1b]104\x07\r\n",
        "\x1b]10;#aabbcc\x07fg\x1b]11;#001122\x1b\\bg\x1b]110\x07\x1b]111\x07\r\n",
        "\x1b[2;5r\x1b[4hmid\x1bcreset",
    )
    .as_bytes()
    .to_vec();
    let case = |name, setup, input: &Vec<u8>, size, popup| ByteCase {
        name,
        setup,
        input: input.clone(),
        size,
        popup,
        after: vec![],
        overlay: vec![],
        pixels: None,
    };
    let after = |name, setup, input: &Vec<u8>, after| ByteCase {
        name,
        setup,
        input: input.clone(),
        size: (80, 24),
        popup: false,
        after,
        overlay: vec![],
        pixels: None,
    };
    // The pane prints under a popup in the middle of the client, which
    // covers parts of lines. (Under a menu nothing is drawn until the
    // menu closes, so there is nothing to compare.)
    let under = |name, setup, input: &Vec<u8>, overlay| ByteCase {
        name,
        setup,
        input: input.clone(),
        size: (80, 24),
        popup: false,
        after: vec![],
        overlay,
        pixels: None,
    };
    let over_popup = || {
        vec![
            "display-popup",
            "-c",
            "{client}",
            "-x",
            "20",
            "-y",
            "14",
            "-w",
            "30",
            "-h",
            "8",
            "sleep 1000",
        ]
    };
    // Insert and delete of characters and lines, with colours and over
    // wide characters.
    let edit = concat!(
        "\x1b[2J\x1b[H0123456789abcdefghij\r\n\u{4e2d}\u{6587}\u{4e2d}\u{6587}xyz\r\nthird\r\nfourth\r\nfifth",
        "\x1b[1;5H\x1b[3@\x1b[1;12H\x1b[41m\x1b[2P\x1b[0m\x1b[1;16H\x1b[42m\x1b[3X\x1b[0m",
        "\x1b[2;2H\x1b[@\x1b[2;6H\x1b[P\x1b[2;4H\x1b[2X",
        "\x1b[3;1H\x1b[2L\x1b[44mnew\x1b[0m\x1b[6;1H\x1b[M\x1b[43m\x1b[L\x1b[0m",
        "\x1b[10;1Hx\x1b[5;12r\x1b[7;1H\x1b[3L\x1b[2M\x1b[r\x1b[20;1Hdone\x1b[100@\x1b[100P",
    )
    .as_bytes()
    .to_vec();
    // Reverse index, scroll up and down, with and without a region.
    let scroll = concat!(
        "\x1b[2J\x1b[Hone\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\nseven\r\neight",
        "\x1b[H\x1bM\x1bMtop\x1b[45m\x1bM\x1b[0m\x1b[2T\x1b[S\x1b[46m\x1b[3T\x1b[0m",
        "\x1b[4;9r\x1b[4;1H\x1bM\x1bMin\x1b[2S\x1b[T\x1b[41m\x1b[2T\x1b[S\x1b[0m",
        "\x1b[9;1H\x1bD\x1bDdown\x1bE\x1bMup\x1b[r\x1b[24;1Hend\x1bD\x1b[100T\x1b[Hlast",
    )
    .as_bytes()
    .to_vec();
    // The alternate screen and the alignment test.
    let alternate = concat!(
        "main one\r\nmain two\x1b[31m\x1b[?1049h\x1b[2J\x1b[Halt one\r\nalt two",
        "\x1b#8\x1b[5;5Hmid\x1b[?1049l back\x1b[?47hold alt\x1b[?47l\x1b[0m end",
        "\x1b[?1047h\x1b[2Jx\x1b[?1047l\x1b#8\x1b[2;2Hy",
    )
    .as_bytes()
    .to_vec();
    // Modes the writer sets and clears, and what they do to text.
    let modes = concat!(
        "\x1b[2J\x1b[H\x1b[?25l0123456789\x1b[1;3H\x1b[4hins\u{4e2d}\x1b[4l",
        "\x1b[?7l\x1b[2;70Hno wrapping at the margin here\x1b[?7h\x1b[3;70Hwrapping at the margin here",
        "\x1b[5;10r\x1b[?6h\x1b[Horigin\x1b[20;1Hlow\x1b[?6l\x1b[r",
        "\x1b[?1h\x1b=\x1b[?1000h\x1b[?1006h\x1b[?2004h\x1b[?1004h\x1b[3 q\x1b[12;1Hmodes on",
        "\x1b[?1l\x1b>\x1b[?1000l\x1b[?1006l\x1b[?2004l\x1b[?1004l\x1b[0 q\x1b[?25h\x1b[13;1Hmodes off",
        "\x1b[?12h\x1b[?12l\x1bc\x1b[5;5Hreset",
    )
    .as_bytes()
    .to_vec();
    // A title for the status line, which is drawn with text and putc.
    let title = b"\x1b]2;a new title\x07with a title\r\n".to_vec();
    let status = || {
        vec![
            vec!["set", "-g", "status", "on"],
            // A fixed name, the automatic one depends on timing.
            vec!["rename-window", "w"],
            vec![
                "set",
                "-g",
                "status-left",
                "#[fg=red]left #[bg=blue]\u{4e2d}\u{6587} ",
            ],
            vec![
                "set",
                "-g",
                "status-right",
                "#[align=right]#{pane_title} #[reverse]r",
            ],
        ]
    };
    let sixel = concat!(
        "before\r\n\x1bPq\"1;1;12;12#0;2;0;0;0#1;2;100;100;0",
        "#1~~@@vv@@~~@@~~$-#1??}}GG}}??}}??-\x1b\\after\r\n\x1b[2J\x1b[Hgone",
    )
    .as_bytes()
    .to_vec();
    // Sixel images on a terminal that has sixel and says its cell size
    // (10 by 20 pixels): drawn as images, scaled and cut, not as the
    // text that stands for them. The image is 12 by 12 pixels, two
    // columns and one row.
    let image =
        "\x1bPq\"1;1;12;12#0;2;0;0;0#1;2;100;100;0#1~~@@vv@@~~@@~~$-#1??}}GG}}??}}??-\x1b\\";
    let sixel_drawn = format!("before\r\n{image}after\r\n").into_bytes();
    // Scrolled until only part of the image is left at the top.
    let sixel_scrolled = format!("{image}\r\n{}", "\r\n".repeat(23)).into_bytes();
    // At the last column, so only half of it fits.
    let sixel_clipped = format!("\x1b[1;80H{image}after").into_bytes();
    let sixel_case = |name, input: &Vec<u8>| ByteCase {
        name,
        setup: vec![vec!["set", "-as", "terminal-features", ",*:sixel"]],
        input: input.clone(),
        size: (80, 24),
        popup: false,
        after: vec![],
        overlay: vec![],
        pixels: Some((800, 480)),
    };
    let panes = || vec![vec!["display-panes", "-d", "0"]];
    let clipboard = b"copy\x1b]52;c;aGVsbG8gd29ybGQ=\x07done".to_vec();
    let raw = b"raw\x1bPtmux;\x1b\x1b[31m\x1b\\red\x1b[0m".to_vec();
    let menu = vec![vec![
        "display-menu",
        "-c",
        "{client}",
        "-x",
        "5",
        "-y",
        "3",
        "-T",
        "#[fg=green]title",
        "first",
        "a",
        "",
        "",
        "#[fg=red]second",
        "b",
        "",
        "-disabled",
        "",
        "",
    ]];
    let tree = vec![
        vec!["choose-tree", "-Z"],
        vec!["send-keys", "Down"],
        vec!["send-keys", "q"],
        vec!["choose-buffer"],
        vec!["send-keys", "q"],
    ];
    let copy = vec![
        vec!["copy-mode"],
        vec!["send-keys", "-X", "history-top"],
        vec!["send-keys", "-X", "begin-selection"],
        vec!["send-keys", "-X", "-N", "3", "cursor-down"],
        vec!["send-keys", "-X", "end-of-line"],
        vec!["send-keys", "-X", "search-forward", "row 4"],
        vec!["send-keys", "-X", "-N", "30", "scroll-down"],
        vec!["send-keys", "-X", "history-bottom"],
        vec!["send-keys", "-X", "page-up"],
        vec!["send-keys", "-X", "cancel"],
    ];
    // As copy, without the scroll of more lines than the screen, which
    // 3.8 draws wrong (ENG-452).
    let copy_draw = vec![
        vec!["copy-mode"],
        vec!["send-keys", "-X", "history-top"],
        vec!["send-keys", "-X", "begin-selection"],
        vec!["send-keys", "-X", "-N", "3", "cursor-down"],
        vec!["send-keys", "-X", "end-of-line"],
        vec!["send-keys", "-X", "search-forward", "row 4"],
        vec!["send-keys", "-X", "-N", "3", "scroll-down"],
        vec!["send-keys", "-X", "clear-selection"],
        vec!["send-keys", "-X", "-N", "2", "scroll-up"],
        vec!["send-keys", "-X", "history-bottom"],
        vec!["send-keys", "-X", "page-up"],
        vec!["send-keys", "-X", "cancel"],
    ];
    let message = vec![
        vec!["display-message", "-c", "{client}", "a #[fg=red]message"],
        vec![
            "command-prompt",
            "-b",
            "-t",
            "{client}",
            "-p",
            "ask",
            "-I",
            "typed",
        ],
    ];
    // The printing pane is not the active one.
    let inactive = || vec![vec!["split-window", "-h", "-l", "30", "sleep 1000"]];
    let wide_short = "a\u{4e2d}b\u{6587}c e\u{301}x\u{1f1e9}\u{1f1ea}z\r\nnext"
        .as_bytes()
        .to_vec();
    // Synchronized output: what changes between DECSET and DECRST 2026
    // is drawn when the mode ends, as whole lines.
    let sync = concat!(
        "\x1b[2J\x1b[Hone\r\ntwo\r\nthree\r\nfour\x1b[?2026h",
        "\x1b[1;1HONE\x1b[3;2H\x1b[K\x1b[41mred\x1b[0m\x1b[10;5Hfar\x1b[2;1H\x1b[L\x1b[?2026l",
        "\x1b[12;1Hafter\x1b[?2026h\r\nheld \u{4e2d}\u{6587}\x1b[5;9r\x1b[9;1H\n\n\x1b[r\x1b[?2026l\x1b[20;1Hend",
    )
    .as_bytes()
    .to_vec();
    // Wide characters with a background, broken up by text written
    // over part of them: a run that starts inside one, a run that ends
    // inside one, single cells and a wide character over two halves.
    let overwrite = concat!(
        "\x1b[2J\x1b[H\x1b[44m\u{4e2d}\u{6587}\u{4e2d}\u{6587}\x1b[0m abc\x1b[1;2Hxy\x1b[1;6H\x1b[41mZ\x1b[0m",
        "\r\n\x1b[42m\u{4e2d}\u{6587}\u{5b57}\x1b[0m\x1b[2;2H\x1b[45m\u{97f3}\x1b[0m",
        "\r\n\x1b[43m\u{4e2d}\u{6587}\x1b[0m\x1b[3;1Habc",
        "\r\n\x1b[46m\u{4e2d}\u{6587}\u{5b57}\x1b[0m\x1b[4;4He\u{301}\x1b[4;2H \r\nend",
    )
    .as_bytes()
    .to_vec();
    // Only runs of text over wide characters, which are not followed by
    // a redraw of the line (3.8 draws a line differently).
    let overwrite_runs = concat!(
        "\x1b[2J\x1b[H\x1b[44m\u{4e2d}\u{6587}\u{4e2d}\u{6587}\x1b[0m abc\x1b[1;2Hxy\x1b[1;6H\x1b[41mZZ\x1b[0m",
        "\r\n\x1b[43m\u{4e2d}\u{6587}\x1b[42m\u{5b57}\x1b[0m\x1b[2;1Habc\x1b[2;6H!",
        "\r\n\x1b[45m\u{4e2d}\x1b[46m\u{6587}\x1b[0m\x1b[3;2Hmid\r\nend",
    )
    .as_bytes()
    .to_vec();
    // Leaving the alternate screen without being on it, and entering
    // it twice, draws nothing again.
    let alternate_twice =
        b"one\x1b[?1049ltwo\x1b[?1049h\x1b[Halt\x1b[?1049hmore\x1b[?1049l\x1b[?47lend".to_vec();
    // Lines for a redraw of the whole pane, which draws each line from
    // the screen: a wide character in the last two columns, a line that
    // wraps, a run of combining characters, cleared cells with a
    // background next to default ones and to spaces with a background,
    // line drawing characters, styles that change in a run, a wide
    // character where a popup's edge falls, and empty lines between.
    let lines = format!(
        concat!(
            "\x1b[2J\x1b[H{}中\r\n{}\r\n",
            "e{}x\r\n",
            "\x1b[44m\x1b[K\x1b[0mdefault   \x1b[41m   \x1b[0m   \x1b[42m\x1b[5X\x1b[0m\x1b[4;40H\x1b[43m\x1b[K\x1b[0m\r\n",
            "\x1b(0lqqk\x1b(B plain \x1b[1mbold\x1b[0;4munder\x1b[0;7mrev\x1b[0;31;46mcol\x1b[0m end\r\n",
            "\r\n",
            "\x1b[15;17H中文中\x1b[15;47H中文中",
            "\x1b[16;1H\x1b[45m{}\x1b[0m\x1b[17;10H\x1b[46m\x1b[1K\x1b[0mmid",
            "\x1b[24;1H\x1b[41mlast\x1b[K\x1b[0m\x1b[20;5H",
        ),
        "x".repeat(78),
        "wrapped ".repeat(14),
        // Six, because a cell holds 32 bytes in 3.8 and 21 here.
        "\u{301}".repeat(6),
        " ".repeat(60),
    )
    .into_bytes();
    let refresh = || vec![vec!["refresh-client", "-t", "{client}"]];
    let redraw = |name, setup, size, overlay| ByteCase {
        name,
        setup,
        input: lines.clone(),
        size,
        popup: false,
        after: refresh(),
        overlay,
        pixels: None,
    };
    // Borders. A pane prints a little, then the client is redrawn and
    // the commands of the case run, each of which redraws borders.
    let small = b"\x1b[2J\x1b[Hpane \x1b[31mzero\x1b[0m\r\nsecond".to_vec();
    let hsplit = || vec!["split-window", "-h", "-d", "-l", "30", "sleep 1000"];
    let vsplit = || vec!["split-window", "-v", "-d", "-l", "8", "sleep 1000"];
    let three = || vec![hsplit(), vsplit()];
    let four = || {
        vec![
            hsplit(),
            vsplit(),
            vec![
                "split-window",
                "-v",
                "-d",
                "-t",
                ":.2",
                "-l",
                "5",
                "sleep 1000",
            ],
        ]
    };
    let with = |mut setup: Vec<Vec<&'static str>>, more: Vec<Vec<&'static str>>| {
        setup.extend(more);
        setup
    };
    let border = |name, setup, size, mut after: Vec<Vec<&'static str>>| {
        after.insert(0, vec!["refresh-client", "-t", "{client}"]);
        ByteCase {
            name,
            setup,
            input: small.clone(),
            size,
            popup: false,
            after,
            overlay: vec![],
            pixels: None,
        }
    };
    let lines = |name, value: &'static str| {
        border(
            name,
            with(three(), vec![vec!["set", "-g", "pane-border-lines", value]]),
            (80, 24),
            vec![vec!["select-pane", "-t", ":.2"]],
        )
    };
    let indicators = |name, value: &'static str| {
        border(
            name,
            with(
                three(),
                vec![vec!["set", "-g", "pane-border-indicators", value]],
            ),
            (80, 24),
            vec![
                vec!["select-pane", "-t", ":.1"],
                vec!["select-pane", "-t", ":.2"],
            ],
        )
    };
    let pane_status = |name, value: &'static str| {
        border(
            name,
            with(
                three(),
                vec![
                    vec!["set", "-g", "pane-border-status", value],
                    vec![
                        "set",
                        "-g",
                        "pane-border-format",
                        "#[fg=red]#{pane_index}#[default] #{?pane_active,#[bold]active,other} ",
                    ],
                ],
            ),
            (80, 24),
            vec![vec!["select-pane", "-t", ":.1"]],
        )
    };
    let borders = vec![
        border("border-h", vec![hsplit()], (80, 24), vec![]),
        border("border-v", vec![vsplit()], (80, 24), vec![]),
        border("border-three", three(), (80, 24), vec![]),
        border("border-four", four(), (80, 24), vec![]),
        lines("border-lines-double", "double"),
        lines("border-lines-heavy", "heavy"),
        lines("border-lines-simple", "simple"),
        lines("border-lines-number", "number"),
        lines("border-lines-spaces", "spaces"),
        pane_status("border-status-top", "top"),
        pane_status("border-status-bottom", "bottom"),
        indicators("border-indicators-off", "off"),
        indicators("border-indicators-colour", "colour"),
        indicators("border-indicators-arrows", "arrows"),
        indicators("border-indicators-both", "both"),
        border(
            "border-marked",
            three(),
            (80, 24),
            vec![
                vec!["select-pane", "-m", "-t", ":.1"],
                vec!["select-pane", "-M"],
            ],
        ),
        border(
            "border-zoom",
            three(),
            (80, 24),
            vec![
                vec!["resize-pane", "-Z", "-t", ":.0"],
                vec!["resize-pane", "-Z", "-t", ":.0"],
            ],
        ),
        border(
            "border-active",
            four(),
            (80, 24),
            vec![
                vec!["select-pane", "-t", ":.1"],
                vec!["select-pane", "-t", ":.3"],
                vec!["select-pane", "-t", ":.0"],
            ],
        ),
        border(
            "border-resize",
            three(),
            (80, 24),
            vec![
                vec!["resize-pane", "-t", ":.0", "-x", "30"],
                vec!["resize-pane", "-t", ":.2", "-y", "3"],
            ],
        ),
        border(
            "border-smaller",
            with(
                three(),
                vec![
                    vec!["set", "-g", "window-size", "manual"],
                    vec!["resize-window", "-x", "60", "-y", "16"],
                ],
            ),
            (80, 24),
            vec![vec!["select-pane", "-t", ":.1"]],
        ),
        border(
            "border-bigger",
            three(),
            (60, 15),
            vec![vec!["select-pane", "-t", ":.2"]],
        ),
        border(
            "border-offset",
            three(),
            (60, 15),
            vec![
                vec!["refresh-client", "-t", "{client}", "-R", "10"],
                vec!["refresh-client", "-t", "{client}", "-D", "5"],
            ],
        ),
        border(
            "border-two-colours",
            vec![hsplit()],
            (80, 24),
            vec![vec!["select-pane", "-t", ":.1"]],
        ),
    ];
    let mut cases = vec![
        redraw("redraw", vec![], (80, 24), vec![]),
        redraw("split-redraw", split(), (80, 24), vec![]),
        redraw("inactive-redraw", inactive(), (80, 24), vec![]),
        redraw("bigger-redraw", vec![], (60, 15), vec![]),
        redraw("under-popup-redraw", vec![], (80, 24), over_popup()),
        redraw("split-under-popup-redraw", split(), (80, 24), over_popup()),
        case("alternate-twice", vec![], &alternate_twice, (80, 24), false),
        case("overwrite-runs", vec![], &overwrite_runs, (80, 24), false),
        case(
            "inactive-overwrite-runs",
            inactive(),
            &overwrite_runs,
            (80, 24),
            false,
        ),
        case("overwrite", vec![], &overwrite, (80, 24), false),
        case("split-overwrite", split(), &overwrite, (80, 24), false),
        case(
            "inactive-overwrite",
            inactive(),
            &overwrite,
            (80, 24),
            false,
        ),
        case("sync", vec![], &sync, (80, 24), false),
        case("split-sync", split(), &sync, (80, 24), false),
        case("inactive-sync", inactive(), &sync, (80, 24), false),
        case("inactive-wide", inactive(), &wide_short, (80, 24), false),
        case("inactive-moves", inactive(), &moves, (80, 24), false),
        case("edit", vec![], &edit, (80, 24), false),
        case("split-edit", split(), &edit, (80, 24), false),
        case("bigger-edit", vec![], &edit, (60, 15), false),
        case("scroll", vec![], &scroll, (80, 24), false),
        case("split-scroll", split(), &scroll, (80, 24), false),
        case("alternate", vec![], &alternate, (80, 24), false),
        case("split-alternate", split(), &alternate, (80, 24), false),
        case("modes", vec![], &modes, (80, 24), false),
        case("split-modes", split(), &modes, (80, 24), false),
        case("popup-edit", vec![], &edit, (80, 24), true),
        case("status", status(), &title, (80, 24), false),
        case("sixel", vec![], &sixel, (80, 24), false),
        sixel_case("sixel-drawn", &sixel_drawn),
        sixel_case("sixel-scrolled", &sixel_scrolled),
        sixel_case("sixel-clipped", &sixel_clipped),
        case(
            "clipboard",
            vec![vec!["set", "-g", "set-clipboard", "on"]],
            &clipboard,
            (80, 24),
            false,
        ),
        case(
            "passthrough",
            vec![vec!["set", "-g", "allow-passthrough", "on"]],
            &raw,
            (80, 24),
            false,
        ),
        under("under-popup-moves", vec![], &moves, over_popup()),
        under("under-popup-edit", vec![], &edit, over_popup()),
        under("under-popup-scroll", vec![], &scroll, over_popup()),
        under("under-popup-region", vec![], &region, over_popup()),
        under("under-popup-wide", vec![], &wide_short, over_popup()),
        under("split-under-popup-moves", split(), &moves, over_popup()),
        under("split-under-popup-edit", split(), &edit, over_popup()),
        under("split-under-popup-scroll", split(), &scroll, over_popup()),
        case("parser", vec![], &parser, (80, 24), false),
        case("split-parser", split(), &parser, (80, 24), false),
        case("popup-parser", vec![], &parser, (80, 24), true),
        case("parser-redraw", vec![], &parser_redraw, (80, 24), false),
        case(
            "popup-parser-redraw",
            vec![],
            &parser_redraw,
            (80, 24),
            true,
        ),
        after("menu", vec![], &short, menu),
        // display-panes draws big digits, and plain ones in a pane too
        // small for them.
        after("panes", split(), &short, panes()),
        after(
            "panes-small",
            vec![vec!["split-window", "-d", "-l", "3", "sleep 1000"]],
            &short,
            panes(),
        ),
        after("tree", split(), &short, tree),
        after("copy", vec![], &rows, copy.clone()),
        after("split-copy", split(), &rows, copy),
        after("copy-draw", vec![], &rows, copy_draw.clone()),
        after("split-copy-draw", split(), &rows, copy_draw),
        after("message", vec![], &short, message),
        case("text", vec![], &numbered, (80, 24), false),
        case("wide", vec![], &wide.into_bytes(), (80, 24), false),
        case("moves", vec![], &moves, (80, 24), false),
        case("region", vec![], &region, (80, 24), false),
        case("split", split(), &numbered, (80, 24), false),
        case("split-moves", split(), &moves, (80, 24), false),
        case("split-region", split(), &region, (80, 24), false),
        case("bigger", vec![], &numbered, (60, 15), false),
        case("bigger-moves", vec![], &moves, (60, 15), false),
        case("popup", vec![], &moves, (80, 24), true),
        case("popup-text", vec![], &short, (80, 24), true),
    ];
    cases.extend(borders);
    // Tabs: between words, first in a line, over cells with a
    // background, after one, at the edge, over text and text over one.
    let tabs = concat!(
        "\x1b[2J\x1b[Hone\ttwo\tthree\r\n\tindented word\r\n",
        "\x1b[41m\x1b[K\ta\tb\x1b[0m\r\nx\x1b[44m \x1b[0m\ty\tz\r\n",
        "\x1b[1mbold\ttab\x1b[0m\tplain\x1b[5;70H\tedge\r\n",
        "text here\r\tover\r\n\t\tZ\x1b[7;4HA\x1b[7;12H\x1b[2P\r\nlast\t",
    )
    .as_bytes()
    .to_vec();
    let tabs_sync = concat!(
        "\x1b[2J\x1b[Hone\r\ntwo\x1b[?2026h\x1b[1;1Ha\tb\tc\r\n\tx\x1b[41m\ty\x1b[0m",
        "\x1b[?2026l\r\nend\t",
    )
    .as_bytes()
    .to_vec();
    // Underlines with a style on a terminal that has none (the test
    // terminal is "screen"): only the plain one is drawn.
    let underlines =
        b"\x1b[2J\x1b[H\x1b[4:3mcurly\x1b[4:2mdouble\x1b[4:4mdotted\x1b[4mplain\x1b[0m end\r\n\x1b[4:5;58:5:1mdashed\x1b[0m"
            .to_vec();
    // A terminal without the forms of delete and insert that take a
    // count: the single forms are written as often as asked.
    let repeats =
        b"\x1b[2J\x1b[Habcdefgh\r\x1b[3P\r\n1\r\n2\r\n3\r\n4\r\n5\x1b[3;1H\x1b[2M\x1b[3L\x1b[1;1H\x1b[P"
            .to_vec();
    // Links with and without an ID, one across a wrapped line, one
    // left open, on a terminal that has the hyperlinks feature.
    let links = concat!(
        "\x1b]8;;http://a/\x1b\\anon\x1b]8;;\x1b\\ ",
        "\x1b]8;id=one;http://b/\x1b\\named\x1b]8;;\x1b\\ ",
        "\x1b]8;id=one;http://b/\x1b\\same\x1b]8;;\x1b\\\r\n",
        "\x1b]8;id=w;http://wrap/\x1b\\",
        "wwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwww",
        "\x1b]8;;\x1b\\\r\n\x1b]8;;http://open/\x1b\\left open\r\nnext",
    )
    .as_bytes()
    .to_vec();
    let hyperlinks = || {
        vec![vec![
            "set",
            "-as",
            "terminal-features",
            ",tmux-256color:hyperlinks",
        ]]
    };
    cases.extend([
        case("links", hyperlinks(), &links, (80, 24), false),
        case(
            "split-links",
            [hyperlinks(), split()].concat(),
            &links,
            (80, 24),
            false,
        ),
        ByteCase {
            name: "links-redraw",
            setup: hyperlinks(),
            input: links.clone(),
            size: (80, 24),
            popup: false,
            after: refresh(),
            overlay: vec![],
            pixels: None,
        },
        case(
            "repeats",
            vec![vec!["set", "-as", "terminal-overrides", ",*:dch@:dl@:il@"]],
            &repeats,
            (80, 24),
            false,
        ),
        case("underlines", vec![], &underlines, (80, 24), false),
        case("tabs", vec![], &tabs, (80, 24), false),
        case("split-tabs", split(), &tabs, (80, 24), false),
        case("inactive-tabs", inactive(), &tabs, (80, 24), false),
        case("bigger-tabs", vec![], &tabs, (60, 15), false),
        case("tabs-sync", vec![], &tabs_sync, (80, 24), false),
        ByteCase {
            name: "tabs-redraw",
            setup: vec![],
            input: tabs.clone(),
            size: (80, 24),
            popup: false,
            after: refresh(),
            overlay: vec![],
            pixels: None,
        },
        ByteCase {
            name: "split-tabs-redraw",
            setup: split(),
            input: tabs,
            size: (80, 24),
            popup: false,
            after: refresh(),
            overlay: vec![],
            pixels: None,
        },
    ]);
    cases
}

/// Replaces times of day (`12:34:56`) with a fixed text. Copy mode
/// shows the time its top line was written.
fn without_times(mut bytes: Vec<u8>) -> Vec<u8> {
    let digit = |b: u8| b.is_ascii_digit();
    let mut i = 0;
    while i + 8 <= bytes.len() {
        let w = &bytes[i..i + 8];
        if digit(w[0])
            && digit(w[1])
            && w[2] == b':'
            && digit(w[3])
            && digit(w[4])
            && w[5] == b':'
            && digit(w[6])
            && digit(w[7])
        {
            bytes[i..i + 8].copy_from_slice(b"HH:MM:SS");
        }
        i += 1;
    }
    bytes
}

#[test]
#[ignore = "compares with another build, set TMUX_OUTPUT_BASE_BIN"]
fn bytes_match_base_build() {
    let base = PathBuf::from(
        std::env::var_os("TMUX_OUTPUT_BASE_BIN").expect("TMUX_OUTPUT_BASE_BIN is not set"),
    );
    let bin = harness::server_bin();
    // TMUX_OUTPUT_CASES picks cases by a part of their name (several
    // with commas between).
    let only = std::env::var("TMUX_OUTPUT_CASES").unwrap_or_default();
    let mut failed = Vec::new();
    for case in byte_cases() {
        let name = case.name;
        if !only.is_empty() && !only.split(',').any(|part| name.contains(part)) {
            continue;
        }
        let want = without_times(client_bytes(&base, &case));
        let got = without_times(client_bytes(&bin, &case));
        if want != got {
            eprintln!(
                "{name}: differs\nbase: {}\nthis: {}",
                want.escape_ascii(),
                got.escape_ascii()
            );
            failed.push(name);
        } else {
            eprintln!("{name}: {} bytes match", got.len());
        }
    }
    assert!(failed.is_empty(), "differ: {failed:?}");
}

/// Runs one case of the byte comparison on tmux 3.8 and on this build
/// and wants the same bytes at the client. Only cases where tmux-rs
/// writes exactly what 3.8 writes can be listed below, and only cases
/// whose input usually arrives in one read (the long text case does
/// not, and 3.8 does not even agree with itself there). The others
/// differ: a region scrolled under a popup, where 3.8 clears a line
/// only left of the popup because its loop over the visible ranges
/// overwrites them (ENG-139; tmux-rs clears the part right of it as
/// well), copy mode's drawing, and what follows from 3.8's theme
/// colours (the cases set the menu and popup styles themselves).
fn bytes_like_3_8(name: &str) {
    let case = byte_cases()
        .into_iter()
        .find(|case| case.name == name)
        .expect("a case of this name");
    // A server may read a pane's output in two parts, on a busy machine
    // about once in some hundred runs. It then puts the cursor where
    // the first part left it, which the other server does not write.
    // Both servers do this, so a difference is tried again: a real one
    // shows every time.
    const TRIES: usize = 3;
    let mut differences = Vec::new();
    for _ in 0..TRIES {
        let want = without_times(client_bytes(&harness::reference_bin(), &case));
        let got = without_times(client_bytes(&harness::server_bin(), &case));
        if want == got {
            return;
        }
        differences.push(format!(
            "3.8:  {}\nthis: {}",
            want.escape_ascii(),
            got.escape_ascii()
        ));
    }
    panic!(
        "{name} differs in each of {TRIES} runs\n{}",
        differences.join("\n\n")
    );
}

macro_rules! like_3_8 {
    ($($test:ident => $case:literal,)*) => {
        $(
            #[test]
            fn $test() {
                bytes_like_3_8($case);
            }
        )*
    };
}

like_3_8! {
    bytes_of_a_sixel_image_as_text_like_3_8 => "sixel",
    bytes_of_a_sixel_image_like_3_8 => "sixel-drawn",
    bytes_of_a_scrolled_sixel_image_like_3_8 => "sixel-scrolled",
    bytes_of_a_clipped_sixel_image_like_3_8 => "sixel-clipped",
    bytes_of_a_menu_like_3_8 => "menu",
    bytes_of_a_popup_like_3_8 => "popup",
    bytes_of_text_in_a_popup_like_3_8 => "popup-text",
    bytes_of_edits_in_a_popup_like_3_8 => "popup-edit",
    bytes_of_the_parser_in_a_popup_like_3_8 => "popup-parser",
    bytes_of_a_popup_redrawn_like_3_8 => "popup-parser-redraw",
    bytes_of_a_redraw_under_a_popup_like_3_8 => "under-popup-redraw",
    bytes_of_a_split_redraw_under_a_popup_like_3_8 => "split-under-popup-redraw",
    bytes_of_wide_characters_like_3_8 => "wide",
    bytes_of_the_parser_like_3_8 => "parser",
    bytes_of_the_parser_in_a_split_like_3_8 => "split-parser",
    bytes_of_moves_like_3_8 => "moves",
    bytes_of_a_region_like_3_8 => "region",
    bytes_of_scrolling_like_3_8 => "scroll",
    bytes_of_the_alternate_screen_like_3_8 => "alternate",
    bytes_of_the_alternate_screen_twice_like_3_8 => "alternate-twice",
    bytes_of_the_status_line_like_3_8 => "status",
    bytes_of_moves_in_a_split_like_3_8 => "split-moves",
    bytes_of_moves_in_a_bigger_window_like_3_8 => "bigger-moves",
    bytes_of_wide_characters_in_an_inactive_pane_like_3_8 => "inactive-wide",
    bytes_of_moves_in_an_inactive_pane_like_3_8 => "inactive-moves",
    bytes_of_text_over_wide_characters_like_3_8 => "overwrite-runs",
    bytes_of_text_over_wide_characters_in_an_inactive_pane_like_3_8 => "inactive-overwrite-runs",
    bytes_of_moves_under_a_popup_like_3_8 => "under-popup-moves",
    bytes_of_wide_characters_under_a_popup_like_3_8 => "under-popup-wide",
    bytes_of_moves_in_a_split_under_a_popup_like_3_8 => "split-under-popup-moves",
    bytes_of_emulated_repeats_like_3_8 => "repeats",
    bytes_of_styled_underlines_like_3_8 => "underlines",
    bytes_of_tabs_like_3_8 => "tabs",
    bytes_of_tabs_in_a_split_like_3_8 => "split-tabs",
    bytes_of_tabs_in_an_inactive_pane_like_3_8 => "inactive-tabs",
    bytes_of_tabs_in_a_bigger_window_like_3_8 => "bigger-tabs",
    bytes_of_tabs_under_synchronized_output_like_3_8 => "tabs-sync",
    bytes_of_a_redraw_with_tabs_like_3_8 => "tabs-redraw",
    bytes_of_a_redraw_with_tabs_in_a_split_like_3_8 => "split-tabs-redraw",
    bytes_of_a_redraw_like_3_8 => "redraw",
    bytes_of_links_like_3_8 => "links",
    bytes_of_links_in_a_split_like_3_8 => "split-links",
    bytes_of_a_redraw_with_links_like_3_8 => "links-redraw",
    bytes_of_a_redraw_in_a_bigger_window_like_3_8 => "bigger-redraw",
    bytes_of_broken_wide_characters_like_3_8 => "overwrite",
    bytes_of_broken_wide_characters_in_a_split_like_3_8 => "split-overwrite",
    bytes_of_broken_wide_characters_in_an_inactive_pane_like_3_8 => "inactive-overwrite",
    bytes_of_synchronized_output_like_3_8 => "sync",
    bytes_of_synchronized_output_in_a_split_like_3_8 => "split-sync",
    bytes_of_synchronized_output_in_an_inactive_pane_like_3_8 => "inactive-sync",
    bytes_of_inserts_and_deletes_like_3_8 => "edit",
    bytes_of_inserts_and_deletes_in_a_bigger_window_like_3_8 => "bigger-edit",
    bytes_of_modes_like_3_8 => "modes",
    bytes_of_the_tree_mode_like_3_8 => "tree",
    bytes_of_a_redraw_in_a_split_like_3_8 => "split-redraw",
    bytes_of_a_redraw_in_an_inactive_pane_like_3_8 => "inactive-redraw",
    bytes_of_inserts_and_deletes_in_a_split_like_3_8 => "split-edit",
    bytes_of_scrolling_in_a_split_like_3_8 => "split-scroll",
    bytes_of_the_alternate_screen_in_a_split_like_3_8 => "split-alternate",
    bytes_of_modes_in_a_split_like_3_8 => "split-modes",
    bytes_of_a_region_in_a_split_like_3_8 => "split-region",
    bytes_of_inserts_and_deletes_under_a_popup_like_3_8 => "under-popup-edit",
    bytes_of_scrolling_under_a_popup_like_3_8 => "under-popup-scroll",
    bytes_of_inserts_and_deletes_in_a_split_under_a_popup_like_3_8 => "split-under-popup-edit",
    bytes_of_scrolling_in_a_split_under_a_popup_like_3_8 => "split-under-popup-scroll",
    bytes_of_borders_side_by_side_like_3_8 => "border-h",
    bytes_of_borders_above_each_other_like_3_8 => "border-v",
    bytes_of_borders_of_three_panes_like_3_8 => "border-three",
    bytes_of_borders_of_four_panes_like_3_8 => "border-four",
    bytes_of_borders_with_a_marked_pane_like_3_8 => "border-marked",
    bytes_of_borders_with_zoom_like_3_8 => "border-zoom",
    bytes_of_borders_after_a_resize_like_3_8 => "border-resize",
    bytes_of_borders_in_an_offset_view_like_3_8 => "border-offset",
    bytes_of_double_borders_like_3_8 => "border-lines-double",
    bytes_of_heavy_borders_like_3_8 => "border-lines-heavy",
    bytes_of_simple_borders_like_3_8 => "border-lines-simple",
    bytes_of_numbered_borders_like_3_8 => "border-lines-number",
    bytes_of_borders_of_spaces_like_3_8 => "border-lines-spaces",
    bytes_of_pane_status_at_the_top_like_3_8 => "border-status-top",
    bytes_of_pane_status_at_the_bottom_like_3_8 => "border-status-bottom",
    bytes_of_borders_without_indicators_like_3_8 => "border-indicators-off",
    bytes_of_borders_with_colour_indicators_like_3_8 => "border-indicators-colour",
    bytes_of_borders_with_arrows_like_3_8 => "border-indicators-arrows",
    bytes_of_borders_with_both_indicators_like_3_8 => "border-indicators-both",
    bytes_of_borders_when_the_active_pane_changes_like_3_8 => "border-active",
    bytes_of_borders_of_a_smaller_window_like_3_8 => "border-smaller",
    bytes_of_borders_of_a_bigger_window_like_3_8 => "border-bigger",
    bytes_of_borders_of_two_panes_with_colours_like_3_8 => "border-two-colours",
}

/// Starts a server whose pane cats `first`, waits for the returned file
/// to exist, then cats `second`.
fn pane_with_go(first: &[u8], second: &[u8]) -> (TmuxTestHarness, Payload, PathBuf) {
    let payload = Payload::new(&[first, second]);
    let go = payload.dir.path().join("go");
    let command = format!(
        "sh -c 'cat {}; while [ ! -e {} ]; do sleep 0.02; done; cat {}; exec sleep 1000'",
        payload.paths[0].display(),
        go.display(),
        payload.paths[1].display()
    );
    let mut h = TmuxTestHarness::new();
    h.new_session()
        .args(["-x", "40", "-y", "12", &command])
        .run()
        .assert_success();
    h.wait_ready(T);
    (h, payload, go)
}

#[test]
fn erase_above_on_the_top_row() {
    // ED 1 with the cursor on the first row clears it up to the cursor.
    let (h, _p, go) = pane_with_go(b"abcdef\x1b[1;3H", b"\x1b[1J");
    h.wait_for("#{cursor_x}", |v| v == "2", T);
    std::fs::write(&go, b"").expect("write go");
    let start = Instant::now();
    loop {
        let captured = h.capture_pane();
        if captured.lines().next() == Some("   def") {
            break;
        }
        assert!(start.elapsed() < T, "pane is {captured:?}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn erase_above_in_copy_mode_with_a_sixel_image() {
    // A pane in copy mode is written without the pane (nothing is drawn),
    // and erasing an image above the cursor must not need it.
    let (h, _p, go) = pane_with_go(b"\x1bPq#0;2;100;0;0#0~~~~\x1b\\\r\n\r\n\r\nx", b"\x1b[1J");
    h.wait_for("#{cursor_y}", |v| v != "0", T);
    std::thread::sleep(Duration::from_millis(100));
    h.cmd().args(["copy-mode"]).run().assert_success();
    h.wait_for("#{pane_in_mode}", |v| v == "1", T);
    std::fs::write(&go, b"").expect("write go");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(h.query("#{pane_in_mode}"), "1", "the server is gone");
}

/// The server's CPU time so far (user and system), from /proc.
fn cpu_time(pid: &str) -> Duration {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("read stat");
    // The fields after the command name, which is in parentheses.
    let rest = &stat[stat.rfind(')').expect("stat format") + 2..];
    let fields: Vec<&str> = rest.split(' ').collect();
    let ticks: u64 = fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap();
    // SAFETY: sysconf has no preconditions.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as u64;
    Duration::from_millis(ticks * 1000 / hz)
}

/// About 20 MB of text: plain lines of varying length, some coloured,
/// some with wide characters.
fn bench_input() -> Vec<u8> {
    let mut out = Vec::new();
    for i in 0..250_000u32 {
        let fill = "lorem ipsum dolor ".repeat((i % 7) as usize);
        match i % 10 {
            3 => out.extend_from_slice(format!("\x1b[3{}m{i} {fill}\x1b[0m\r\n", i % 8).as_bytes()),
            7 => out.extend_from_slice(format!("{i} \u{4e2d}\u{6587} {fill}\r\n").as_bytes()),
            _ => out.extend_from_slice(format!("{i} {fill}\r\n").as_bytes()),
        }
    }
    out
}

/// About 16 MB of lines with tabs, as a listing or source code has
/// them: fields of varying length with a tab between, and some lines
/// indented with tabs.
fn bench_input_tabs() -> Vec<u8> {
    let mut out = Vec::new();
    for i in 0..400_000u32 {
        let word = &"lorem ipsum dolor sit amet"[..(i % 23) as usize + 3];
        match i % 5 {
            0 => out.extend_from_slice(format!("\t\t{word} = {i};\r\n").as_bytes()),
            1 => out.extend_from_slice(format!("\t{word}\t{i}\t{word}\r\n").as_bytes()),
            _ => out
                .extend_from_slice(format!("{i}\t{word}\t{}\t{word}\tend\r\n", i % 97).as_bytes()),
        }
    }
    out
}

/// A client that switches to a pane's session gets what the pane writes
/// after it (ENG-129: a write goes to the clients a cache says show the
/// window, which must notice the switch).
#[test]
fn output_reaches_a_client_that_switched_to_it() {
    let dir = tempfile::tempdir().expect("temp dir");
    let go = dir.path().join("go");
    let mut h = TmuxTestHarness::new();
    let command = format!(
        "sh -c 'echo before; while [ ! -e {} ]; do sleep 0.01; done; printf \"SHOWN%s\\n\" -AFTER; exec sleep 1000'",
        go.display()
    );
    h.new_session()
        .args(["-s", "main", "-x", "80", "-y", "24", &command])
        .run()
        .assert_success();
    h.wait_ready(T);
    for args in [
        &["set", "-g", "status", "off"][..],
        &["new-session", "-d", "-s", "other", "sleep 1000"],
    ] {
        h.cmd().args(args).run().assert_success();
    }
    let (mut client, _) = PtyClient::spawn_bin(
        &h,
        &harness::cargo_bin(),
        &["attach", "-t", "other"],
        80,
        24,
        &[],
    );
    read_until_quiet(&mut client, Duration::from_millis(300));
    // A write while the client shows the other session, so the list of
    // clients that show the pane's window is made without it.
    h.cmd()
        .args(["send-keys", "-t", "main", "-l", "x"])
        .run()
        .assert_success();
    read_until_quiet(&mut client, Duration::from_millis(300));
    let name = h
        .cmd()
        .args(["list-clients", "-F", "#{client_name}"])
        .run()
        .stdout_trimmed();
    h.cmd()
        .args(["switch-client", "-c", &name, "-t", "main"])
        .run()
        .assert_success();
    read_until_quiet(&mut client, Duration::from_millis(300));
    std::fs::write(&go, b"").expect("write go");
    // At once: a later redraw of the whole client would show it anyway.
    client.wait_for_text("SHOWN-AFTER", Duration::from_secs(1));
}

#[test]
#[ignore = "benchmark: run with --no-capture and release binaries in TMUX_SERVER_BIN and TMUX_CLIENT_BIN"]
#[expect(
    clippy::too_many_lines,
    reason = "predates the lint; splitting it up is separate work"
)]
fn bench_large_file() {
    // TMUX_BENCH_INPUT=tabs picks the input with tabs.
    // TMUX_BENCH_CLIENTS=n attaches n more clients to another session,
    // which each pane write walks past (ENG-129).
    // TMUX_BENCH_PERF=1 counts the server's instructions in user space
    // with perf stat, which the load of the machine does not change.
    // TMUX_BENCH_PERF=record records a profile of each run in
    // target/bench-NAME.perf instead (perf report -i).
    let clients: usize = std::env::var("TMUX_BENCH_CLIENTS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    let perf = std::env::var_os("TMUX_BENCH_PERF").is_some();
    let record = std::env::var("TMUX_BENCH_PERF").as_deref() == Ok("record");
    let input = if std::env::var("TMUX_BENCH_INPUT").as_deref() == Ok("tabs") {
        bench_input_tabs()
    } else {
        bench_input()
    };
    let dir = tempfile::tempdir().expect("temp dir");
    let file = dir.path().join("input");
    let go = dir.path().join("go");
    std::fs::write(&file, &input).expect("write input");
    let marker = "BENCH-END";
    for (name, split) in [("full", false), ("split", true)] {
        let mut runs = Vec::new();
        for _ in 0..5 {
            let mut h = TmuxTestHarness::new();
            let command = format!(
                "sh -c 'while [ ! -e {} ]; do sleep 0.01; done; cat {}; echo {marker}; exec sleep 1000'",
                go.display(),
                file.display()
            );
            h.new_session()
                .args(["-x", "120", "-y", "40", &command])
                .run()
                .assert_success();
            h.wait_ready(T);
            h.cmd()
                .args(["set", "-g", "status", "off"])
                .run()
                .assert_success();
            if split {
                h.cmd()
                    .args(["split-window", "-h", "-d", "-t", "0.0", "sleep 1000"])
                    .run()
                    .assert_success();
            }
            let server = h.query("#{pid}");
            let mut others = Vec::new();
            if clients > 0 {
                h.cmd()
                    .args(["new-session", "-d", "-s", "other", "sleep 1000"])
                    .run()
                    .assert_success();
                for _ in 0..clients {
                    let (mut other, _) = PtyClient::spawn_bin(
                        &h,
                        &harness::cargo_bin(),
                        &["attach", "-t", "other"],
                        120,
                        40,
                        &[],
                    );
                    read_until_quiet(&mut other, Duration::from_millis(100));
                    others.push(other);
                }
            }
            let mut client = PtyClient::attach(&h, 120, 40);
            read_until_quiet(&mut client, Duration::from_millis(200));

            let counter = perf.then(|| {
                let output = format!("{}/target/bench-{name}.perf", env!("CARGO_MANIFEST_DIR"));
                let args: Vec<&str> = if record {
                    vec![
                        "record",
                        "-q",
                        "-e",
                        "cpu-clock:u",
                        "--call-graph",
                        "dwarf",
                        "-o",
                        &output,
                        "-p",
                        &server,
                    ]
                } else {
                    vec!["stat", "-x,", "-e", "instructions:u", "-p", &server]
                };
                std::process::Command::new("perf")
                    .args(args)
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .expect("start perf")
            });
            // perf needs a moment to attach.
            if perf {
                std::thread::sleep(Duration::from_millis(300));
            }
            let cpu = cpu_time(&server);
            let start = Instant::now();
            std::fs::write(&go, b"").expect("write go");
            let mut tail = Vec::new();
            let mut bytes = 0;
            loop {
                let chunk = client.read_raw();
                bytes += chunk.len();
                tail.extend_from_slice(&chunk);
                if tail.windows(marker.len()).any(|w| w == marker.as_bytes()) {
                    break;
                }
                let keep = tail.len().saturating_sub(marker.len());
                tail.drain(..keep);
                assert!(start.elapsed() < Duration::from_secs(120), "no end marker");
                if chunk.is_empty() {
                    std::thread::sleep(Duration::from_micros(200));
                }
            }
            let wall = start.elapsed();
            let cpu = cpu_time(&server) - cpu;
            if let Some(counter) = counter {
                // SAFETY: kill has no preconditions, the pid is perf's.
                unsafe { libc::kill(counter.id() as i32, libc::SIGINT) };
                let out = counter.wait_with_output().expect("wait for perf");
                let text = String::from_utf8_lossy(&out.stderr);
                let count = text
                    .lines()
                    .find(|l| l.contains("instructions"))
                    .and_then(|l| l.split(',').next());
                if let Some(count) = count {
                    eprintln!("{name}: {count} server instructions with {clients} more clients");
                }
            }
            drop(others);
            h.kill_server();
            std::fs::remove_file(&go).expect("remove go");
            runs.push((wall, cpu, bytes));
        }
        runs.sort();
        let (wall, cpu, bytes) = runs[runs.len() / 2];
        eprintln!(
            "{name}: {} MB in, median of {}: wall {:.2?} server cpu {:.2?}, {} KB to the client; all walls {:?}",
            input.len() / 1_000_000,
            runs.len(),
            wall,
            cpu,
            bytes / 1000,
            runs.iter().map(|r| r.0).collect::<Vec<_>>()
        );
    }
}

/// Where the cursor of a pane is after it printed `text`, with the
/// variation-selector-always-wide option as given.
fn cursor_after(vs_wide: &str, text: &str) -> String {
    let payload = Payload::new(&[text.as_bytes()]);
    let mut h = TmuxTestHarness::new();
    h.new_session()
        .args(["-x", "40", "-y", "10", "sleep 1000"])
        .run()
        .assert_success();
    h.wait_ready(T);
    h.cmd()
        .args(["set", "-s", "variation-selector-always-wide", vs_wide])
        .run()
        .assert_success();
    h.cmd()
        .args(["respawn-pane", "-k", &payload.command()])
        .run()
        .assert_success();
    h.wait_for("#{cursor_x}", |v| v.trim() != "0", T)
        .trim()
        .to_string()
}

/// Variation selector 16 makes the character before it two columns wide
/// only with the variation-selector-always-wide option, which is on by
/// default.
#[test]
fn variation_selector_widens_with_the_option_like_3_8() {
    // A heart is one column wide on its own.
    assert_eq!(cursor_after("on", "\u{2764}\u{fe0f}|"), "3");
    assert_eq!(cursor_after("off", "\u{2764}\u{fe0f}|"), "2");
}

/// A pane status line that starts further right in the client's view
/// than it is long. The width to draw is worked out with a subtraction
/// that wraps in C, which crashed the server in debug builds.
#[test]
fn a_pane_status_line_cut_at_the_right_does_not_crash() {
    let mut h = TmuxTestHarness::new();
    h.new_session()
        .args(["-x", "40", "-y", "12", "sleep 1000"])
        .run()
        .assert_success();
    h.wait_ready(T);
    for args in [
        &["split-window", "-h", "-d", "-l", "15", "sleep 1000"][..],
        &["set", "-g", "pane-border-status", "top"],
        &["set", "-g", "window-size", "manual"],
        &["resize-window", "-x", "60", "-y", "20"],
        &["select-pane", "-t", ":.1"],
    ] {
        h.cmd().args(args).run().assert_success();
    }
    let mut client = PtyClient::attach(&h, 40, 12);
    read_until_quiet(&mut client, Duration::from_millis(300));
    // The view follows the active pane to the right, where the status
    // line of the left pane is cut.
    h.cmd().args(["refresh-client", "-R", "5"]).run();
    read_until_quiet(&mut client, Duration::from_millis(300));
    assert_eq!(h.query("#{window_width}").trim(), "60");
}

/// A line erased under a popup is erased beside it too, on both sides.
/// 3.8 erases only the part left of the popup: its loop over the visible
/// ranges asks for the ranges of each part again, which overwrites the
/// ranges it loops over, so text right of the popup stays (ENG-139). So
/// this runs on this build's server only.
#[test]
fn a_line_erased_under_a_popup_is_erased_beside_it() {
    if !harness::server_is_tmux_rs() {
        return;
    }
    let mut full = b"\x1b[2J\x1b[H".to_vec();
    for _ in 0..10 {
        full.extend_from_slice(&[b'X'; 40]);
        full.extend_from_slice(b"\r\n");
    }
    // A part of its own, so no redraw of the whole client follows the
    // erases and draws over what they left.
    let mut erase = Vec::new();
    for y in 1..=10 {
        erase.extend(format!("\x1b[{y};1Hy\x1b[K").into_bytes());
    }
    erase.extend_from_slice(b"\x1b[11;1Hlast");
    let (covered, rect) = screen_after_parts(&[&full, &erase], true);
    let (left, top, right, bottom) = rect.unwrap();
    for (y, row) in covered.iter().enumerate().take(10) {
        let beside: String = row.chars().skip(right + 1).collect();
        assert!(beside.is_empty(), "row {y} beside the popup:\n{covered:#?}");
        if !(top..=bottom).contains(&y) {
            assert_eq!(row, "y", "row {y}:\n{covered:#?}");
        }
    }
    assert!(left > 1, "{rect:?}");
}

/// What regress/tty-draw-line.sh checks: lines redrawn whole through a
/// client (`tty_draw_line`), with styles, tabs, wide and combined
/// characters, clipped at the client's edge or by its viewport.
///
/// The inner window 0 shows a line that fills the 20 columns and window 1
/// is the case. Selecting window 1 redraws the client over the long
/// line, so what is left of it shows.
mod tty_draw_line {
    use super::T;
    use super::harness::{Attached, TmuxTestHarness};

    /// What window 0 shows.
    const LONG: &str = "abcdefghijklmnopqrst";

    /// The script's servers: the client is `width` by 6 and shows window 1,
    /// which runs `print` in a 20x6 window, after window 0. Without
    /// `print` window 1 is empty, for a case that respawns it.
    fn drawn(width: u16, print: Option<&str>) -> Attached {
        let mut inner = TmuxTestHarness::new();
        inner
            .new_session()
            .args([
                "-x",
                "20",
                "-y",
                "6",
                &format!("printf {LONG}; exec sleep 1000"),
            ])
            .run()
            .assert_success();
        inner.wait_ready(T);
        for args in [
            &["set", "-g", "status", "off"][..],
            &["set", "-g", "mode-style", "fg=white,bg=red"],
            &["setw", "-g", "mode-keys", "vi"],
            &[
                "new-window",
                "-d",
                &format!("{}; exec sleep 1000", print.unwrap_or("true")),
            ],
        ] {
            inner.cmd().args(args).run().assert_success();
        }
        // Window 1's text is in its pane before it is drawn.
        if print.is_some() {
            harness_wait(&inner);
        }
        let a = Attached::new(inner, width, 6);
        // A narrower client reflows window 0, so its end is what shows.
        a.wait("window 0", |s| s.contains('t'));
        a.run(&["select-window", "-t", ":1"]);
        a
    }

    /// Waits until window 1's pane has text.
    fn harness_wait(inner: &TmuxTestHarness) {
        super::harness::wait_until("window 1's text", T, || {
            let text = inner.capture_pane_target(":1");
            if text.trim().is_empty() {
                Err(text)
            } else {
                Ok(())
            }
        });
    }

    /// Replaces the program of the shown pane with `print`.
    fn respawn(a: &Attached, print: &str) {
        a.run(&["respawn-pane", "-k", &format!("{print}; exec sleep 1000")]);
    }

    /// Moves the client's viewport (refresh-client -L, -R, -c).
    fn pan(a: &Attached, flags: &[&str]) {
        a.run(&[&["refresh-client", "-t", &a.client][..], flags].concat());
    }

    #[test]
    fn a_variation_selector_widens_in_a_pane_off_the_left_edge() {
        let a = drawn(20, None);
        a.run(&["set", "-s", "variation-selector-always-wide", "on"]);
        a.run(&["split-window", "-dh", "-t", ":1", "sleep 1000"]);
        a.run(&[
            "respawn-pane",
            "-k",
            "-t",
            ":1.1",
            "printf '\\nA\\342\\234\\217\\357\\270\\217B'; exec sleep 1000",
        ]);
        super::harness::wait_until("the widened character", T, || {
            let text = a.inner.capture_pane_target(":1.1");
            if text.lines().nth(1) == Some("A\u{270f}\u{fe0f}B") {
                Ok(())
            } else {
                Err(text)
            }
        });
    }

    #[test]
    fn a_shorter_line_clears_the_longer_one() {
        let a = drawn(20, Some("printf XYZ"));
        a.wait_row(0, "XYZ");
    }

    #[test]
    fn styles_tabs_and_combined_characters_are_redrawn() {
        let a = drawn(
            20,
            Some(
                "printf '\\033[31;44;1mRED\\033[0m\\tTAIL\\nu:e\\314\\201:\\347\\225\\214:\\360\\237\\207\\272\\360\\237\\207\\270:Z\\nAAA      BBB'",
            ),
        );
        a.wait("the three lines", |s| {
            let rows: Vec<&str> = s.lines().collect();
            rows.len() >= 3
                && rows[0] == "RED     TAIL"
                && rows[1] == "u:e\u{301}:\u{754c}:\u{1f1fa}\u{1f1f8}:Z"
                && rows[2] == "AAA      BBB"
        });
        let styled = a.screen_with(&["-e"]);
        assert!(styled.contains('\x1b'), "no styles: {styled:?}");
    }

    #[test]
    fn a_wide_character_is_clipped_at_the_right_edge() {
        let a = drawn(10, None);
        respawn(&a, "printf '12345678\\347\\225\\214Z'");
        a.wait_row(0, "12345678\u{754c}");
        a.resize(9, 6);
        a.wait_row(0, "12345678");
    }

    #[test]
    fn wide_characters_at_the_right_edge_leave_no_padding() {
        let a = drawn(9, None);
        respawn(
            &a,
            "printf '\\347\\225\\214\\347\\225\\214\\347\\225\\214\\347\\225\\214\\347\\225\\214'",
        );
        a.wait_row(0, "\u{754c}\u{754c}\u{754c}\u{754c}");
    }

    #[test]
    fn a_tab_clipped_at_the_right_edge_clears_what_was_there() {
        let a = drawn(10, Some("printf 123456789Z"));
        a.wait_row(0, "123456789Z");
        respawn(&a, "printf '123456789\\t'");
        a.wait_row(0, "123456789");
    }

    #[test]
    fn a_tab_is_clipped_by_the_viewport() {
        let a = drawn(4, None);
        a.run(&["resize-window", "-t", ":1", "-x", "26", "-y", "6"]);
        respawn(&a, "printf 'ab\\tcdefghijklmnopqrstuvwxyz\\033[H'");
        pan(&a, &["-c"]);
        // -N keeps the trailing spaces, which are the tab.
        let first = |want: &'static str| {
            a.wait_with(&["-N"], want, |s| s.lines().next() == Some(want));
        };
        first("ab  ");
        pan(&a, &["-R", "2"]);
        first("    ");
        pan(&a, &["-R", "4"]);
        first("  cd");
        pan(&a, &["-R", "2"]);
        first("cdef");
    }

    #[test]
    fn a_viewport_starting_at_a_wide_character() {
        let a = drawn(20, None);
        a.run(&["resize-window", "-t", ":1", "-x", "26", "-y", "6"]);
        respawn(
            &a,
            "printf 'abcdef\\347\\225\\214GHIJKLMNOPQRSTUVWXYZ\\033[H'",
        );
        pan(&a, &["-c"]);
        a.wait_row(0, "abcdef\u{754c}GHIJKLMNOPQR");
        pan(&a, &["-R", "4"]);
        a.wait_row(0, "ef\u{754c}GHIJKLMNOPQRSTUV");
        pan(&a, &["-R", "1"]);
        a.wait_row(0, "f\u{754c}GHIJKLMNOPQRSTUVW");
    }

    #[test]
    fn a_wrapped_line_is_redrawn() {
        let a = drawn(20, Some("printf wrap-ABCDEFGHIJKLMNOZ"));
        a.wait("both rows", |s| {
            s.lines().take(2).eq(["wrap-ABCDEFGHIJKLMNO", "Z"])
        });
    }

    /// Whether the first row of `screen` has a style.
    fn first_row_styled(screen: &str) -> bool {
        screen.lines().next().is_some_and(|l| l.contains('\x1b'))
    }

    #[test]
    fn selected_spaces_are_drawn_in_the_selection_style() {
        let a = drawn(20, Some("printf 'AA    BB'"));
        a.wait_row(0, "AA    BB");
        a.run(&["copy-mode", "-H"]);
        a.run(&["send", "-X", "start-of-line"]);
        a.run(&["send", "-X", "-N", "2", "cursor-right"]);
        a.run(&["send", "-X", "begin-selection"]);
        a.run(&["send", "-X", "-N", "3", "cursor-right"]);
        a.wait_with(&["-e"], "the selected spaces", first_row_styled);
        a.wait_row(0, "AA    BB");
    }

    #[test]
    fn a_selection_on_a_line_written_shorter_is_drawn() {
        let a = drawn(
            20,
            Some("printf 'abcdefghijklmnopqrst\\r\\033[KXYZ\\nnext'"),
        );
        a.wait("both rows", |s| s.lines().take(2).eq(["XYZ", "next"]));
        a.run(&["copy-mode", "-H"]);
        a.run(&["send", "-X", "history-top"]);
        a.run(&["send", "-X", "start-of-line"]);
        a.run(&["send", "-X", "begin-selection"]);
        a.run(&["send", "-X", "cursor-down"]);
        a.wait_with(&["-e", "-N"], "the selected line", first_row_styled);
        a.wait("both rows", |s| s.lines().take(2).eq(["XYZ", "next"]));
    }

    #[test]
    fn line_drawing_characters_are_redrawn() {
        let a = drawn(20, Some("printf '\\033(0x\\033(B'"));
        a.wait_row(0, "\u{2502}");
    }

    #[test]
    fn a_long_run_of_one_style_is_drawn_whole() {
        let a = drawn(20, None);
        a.resize(1100, 6);
        a.run(&["resize-window", "-t", ":1", "-x", "1100", "-y", "6"]);
        respawn(
            &a,
            "awk 'BEGIN { for (i = 0; i < 1100; i++) printf \"a\" }'",
        );
        a.wait("1100 columns", |s| {
            s.lines()
                .next()
                .is_some_and(|l| l.len() == 1100 && l.bytes().all(|b| b == b'a'))
        });
    }

    #[test]
    fn too_many_combining_marks_do_not_stop_a_redraw() {
        let marks = "\\314\\245".repeat(16);
        let a = drawn(20, Some(&format!("printf 'u{marks}'")));
        a.wait("the base character", |s| s.starts_with('u'));
        // The server still answers.
        a.run(&["select-window", "-t", ":0"]);
        a.wait("window 0", |s| s.starts_with(LONG));
    }
}
