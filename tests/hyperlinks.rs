//! Hyperlinks (OSC 8) against tmux 3.8.
//!
//! A pane's program prints links (as `tests/tabs.rs` does, in raw mode
//! with a query at the end that shows all of it was parsed), then the
//! steps run and every step's output must be the same from the
//! reference tmux 3.8 and from this build. The steps look at the links
//! the way commands can: captures with -e (each cell's link) and -H (the
//! links of each line), and copy mode's cursor format. What reaches a
//! terminal is in the byte cases of `tests/output_path.rs`.
//!
//! The server keeps at most 5000 links over all screens: the oldest goes
//! when a new one would make 5000. A link that went is left out of a
//! capture, also in a cell that still names it.

use std::time::{Duration, Instant};

use super::harness;
use super::tabs::pane_with;

const T: Duration = Duration::from_secs(10);

/// A step: a command whose output is compared, or a second pane whose
/// program prints the input (split off pane 0, waited for until it
/// printed all of it).
enum Step<'a> {
    Run(&'a [&'a str]),
    Split(Vec<u8>),
}
use Step::{Run, Split};

/// An anonymous link around `text`.
fn anonymous(uri: &str, text: &str) -> String {
    format!("\x1b]8;;{uri}\x1b\\{text}\x1b]8;;\x1b\\")
}

/// A link with an ID around `text`.
fn with_id(id: &str, uri: &str, text: &str) -> String {
    format!("\x1b]8;id={id};{uri}\x1b\\{text}\x1b]8;;\x1b\\")
}

/// `n` anonymous links, numbered from `first`, one cell each, with a
/// line break every 40.
fn many(first: usize, n: usize) -> String {
    let mut s = String::new();
    for i in first..first + n {
        s += &anonymous(&format!("http://x/{i}"), "x");
        if (i + 1 - first).is_multiple_of(40) {
            s += "\r\n";
        }
    }
    s
}

/// What every step printed, on a server started from `bin`.
fn outcome(
    bin: &std::path::Path,
    size: (u32, u32),
    input: &[u8],
    steps: &[Step<'_>],
) -> Vec<String> {
    let (h, dir) = pane_with(bin, size, input);
    let mut printed = Vec::new();
    for (n, step) in steps.iter().enumerate() {
        match step {
            Run(args) => {
                let result = h.cmd().args(*args).run();
                printed.push(format!(
                    "{}: {}{}",
                    args.join(" ").escape_debug(),
                    result.stdout_str().escape_debug(),
                    result.stderr_str().escape_debug()
                ));
            }
            Split(input) => {
                let file = dir.path().join(format!("split{n}"));
                let mut data = input.clone();
                data.extend_from_slice(b"\r\nEND");
                std::fs::write(&file, &data).expect("write input");
                let command = format!(
                    "sh -c 'stty raw -echo; cat {}; exec sleep 1000'",
                    file.display()
                );
                h.cmd()
                    .args(["split-window", "-d", "-l", "5", &command])
                    .run()
                    .assert_success();
                let start = Instant::now();
                loop {
                    let shown = h
                        .cmd()
                        .args(["capture-pane", "-p", "-t", ":.1"])
                        .run()
                        .stdout_str();
                    if shown.lines().any(|l| l == "END") {
                        break;
                    }
                    assert!(start.elapsed() < T, "the second pane did not print");
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }
    h.kill_server();
    printed
}

/// Wants the same output of every step from tmux 3.8 and this build,
/// and returns it. `TMUX_NET_SHOW=1` prints 3.8's.
fn like_3_8(size: (u32, u32), input: &[u8], steps: &[Step<'_>]) -> Vec<String> {
    let want = outcome(&harness::reference_bin(), size, input, steps);
    if std::env::var_os("TMUX_NET_SHOW").is_some() {
        eprintln!("{want:#?}");
    }
    let got = outcome(&harness::server_bin(), size, input, steps);
    if want != got {
        let differences: Vec<String> = want
            .iter()
            .zip(&got)
            .filter(|(w, g)| w != g)
            .map(|(w, g)| format!("3.8:  {w}\nthis: {g}"))
            .collect();
        panic!("differs\n{}", differences.join("\n\n"));
    }
    want
}

const CAPTURE_E: Step<'static> = Run(&["capture-pane", "-p", "-e", "-S", "-"]);
const CAPTURE_H: Step<'static> = Run(&["capture-pane", "-p", "-H", "-S", "-"]);

/// Anonymous links, links with an ID (the same ID and address twice
/// share one link, another address makes another), links across a
/// wrapped line, and addresses and IDs with bytes that are escaped.
#[test]
fn links_in_captures_like_3_8() {
    let input = [
        anonymous("http://a/", "anon"),
        " ".into(),
        anonymous("http://a/", "again"),
        "\r\n".into(),
        with_id("one", "http://b/", "named"),
        " ".into(),
        with_id("one", "http://b/", "same"),
        " ".into(),
        with_id("one", "http://c/", "other"),
        "\r\n".into(),
        with_id("w", "http://wrap/", &"w".repeat(50)),
        "\r\n".into(),
        anonymous("http://e/\u{e9}\x7f", "escaped"),
        with_id("i\u{e9}", "http://f/", "id"),
        "\r\n".into(),
        "\x1b]8;;http://open/\x1b\\left open\r\nnext line".into(),
    ]
    .concat();
    let o = like_3_8(
        (40, 10),
        input.as_bytes(),
        &[
            CAPTURE_E,
            CAPTURE_H,
            Run(&["capture-pane", "-p", "-e", "-J", "-S", "-"]),
            Run(&["capture-pane", "-p", "-e", "-N", "-S", "-"]),
            Run(&["capture-pane", "-p", "-H", "-F", "-S", "-"]),
        ],
    );
    assert!(
        o[1].contains("http://a/ http://a/\\nhttp://b/ http://c/"),
        "{o:?}"
    );
}

/// Copy mode's cursor shows the link under it.
#[test]
fn the_link_under_copy_mode_s_cursor_like_3_8() {
    let input = [
        "plain ".into(),
        anonymous("http://a/", "anon"),
        " ".into(),
        with_id("x", "http://b/", "named"),
    ]
    .concat();
    let at = &[
        "display-message",
        "-p",
        "#{copy_cursor_x}:#{copy_cursor_hyperlink}",
    ][..];
    let o = like_3_8(
        (40, 10),
        input.as_bytes(),
        &[
            Run(&["copy-mode"]),
            Run(&["send-keys", "-X", "history-top"]),
            Run(&["send-keys", "-X", "start-of-line"]),
            Run(at),
            Run(&["send-keys", "-X", "-N", "6", "cursor-right"]),
            Run(at),
            Run(&["send-keys", "-X", "-N", "5", "cursor-right"]),
            Run(at),
            Run(&["send-keys", "-X", "cursor-right"]),
            Run(at),
        ],
    );
    assert!(o[5].ends_with(" 6:http://a/\\n"), "{o:?}");
    assert!(o[7].ends_with(" 11:http://b/\\n"), "{o:?}");
}

/// 5001 links in one pane: the oldest two go (the 5000th link makes the
/// count 5000, so the first goes, and the 5001st takes the second). A
/// named link printed again after its first went is a new link.
#[test]
fn the_oldest_links_go_like_3_8() {
    let input = [
        with_id("first", "http://first/", "f"),
        "\r\n".into(),
        many(0, 5000),
        "\r\n".into(),
        with_id("first", "http://first/", "f"),
    ]
    .concat();
    let o = like_3_8((50, 10), input.as_bytes(), &[CAPTURE_E, CAPTURE_H]);
    assert_eq!(o[0].matches("http://first/").count(), 1, "{o:?}");
    assert!(
        !o[0].contains("x/1\\u{1b}") && o[0].contains("x/2\\u{1b}"),
        "{o:?}"
    );
}

/// The 5000 links are for every screen together: a second pane's links
/// make the first pane's oldest go.
#[test]
fn links_go_across_panes_like_3_8() {
    let input = many(0, 10);
    let o = like_3_8(
        (50, 20),
        input.as_bytes(),
        &[
            Run(&["capture-pane", "-p", "-e", "-t", ":.0"]),
            Split(many(100, 4995).into_bytes()),
            Run(&["capture-pane", "-p", "-e", "-t", ":.0"]),
            Run(&["capture-pane", "-p", "-H", "-t", ":.0"]),
        ],
    );
    assert!(
        o[2].ends_with(": http://x/6 http://x/7 http://x/8 http://x/9\\n"),
        "{o:?}"
    );
}

/// A full reset (RIS) keeps the screen's links, clear-history -H forgets
/// all of them, also those of lines still on the screen.
#[test]
fn a_reset_keeps_the_links_and_clear_history_forgets_them_like_3_8() {
    let input = [
        many(0, 80),
        "\r\n".into(),
        "\x1b[2J\x1b[3J".into(),
        with_id("kept", "http://kept/", "kept"),
        "\r\n".repeat(12),
        "\x1bc".into(),
        anonymous("http://after/", "after"),
    ]
    .concat();
    let o = like_3_8(
        (40, 10),
        input.as_bytes(),
        &[
            CAPTURE_E,
            CAPTURE_H,
            Run(&["clear-history", "-H"]),
            CAPTURE_E,
            CAPTURE_H,
        ],
    );
    assert!(o[1].ends_with(": http://kept/\\nhttp://after/\\n"), "{o:?}");
    assert_eq!(o[4], "capture-pane -p -H -S -: \\n");
}

/// An address longer than 1024 bytes once escaped makes no link.
#[test]
#[ignore = "3.8's limit of 1024 bytes is not ported yet"]
fn a_long_address_makes_no_link_like_3_8() {
    let long = |n: usize| format!("http://x/{}", "a".repeat(n - 9));
    let mut input = [
        anonymous(&long(1024), "fits"),
        "\r\n".into(),
        anonymous(&long(1025), "long"),
        "\r\n".into(),
        with_id("id", &long(1025), "named"),
        "\r\n".into(),
    ]
    .concat()
    .into_bytes();
    // A byte that is not UTF-8 is escaped as four: 9 and 254 times 4 is
    // 1025.
    input.extend_from_slice(b"\x1b]8;;http://x/");
    input.extend_from_slice(&[0xff; 254]);
    input.extend_from_slice(b"\x1b\\escaped\x1b]8;;\x1b\\");
    let o = like_3_8((40, 10), &input, &[CAPTURE_E, CAPTURE_H]);
    // Only the first line has a link.
    assert_eq!(o[1].matches("http://").count(), 1, "{o:?}");
}
