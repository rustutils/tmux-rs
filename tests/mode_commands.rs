//! The net for the mode and capture commands (run 50, F8 part 8):
//! capture-pane, clear-history, find-window, choose-tree,
//! choose-client, choose-buffer, customize-mode, copy-mode and
//! clock-mode.
//!
//! A case starts a server with session `main`, whose first pane prints
//! the numbers 1 to 60 (36 lines go to the history of a 24 line pane)
//! and then sleeps, and a second window `styled` whose pane prints a
//! line with styles, a tab and a line longer than the pane. It sets a
//! hook on every event these commands fire that appends the hook's
//! name to `@log`, runs its steps one by one from outside, and then
//! lists the panes (mode, history, scroll position, zoom), the paste
//! buffers and the log. `like_3_8` runs the case on 3.8 and this build
//! and wants the same.

use std::path::Path;
use std::time::Duration;

use super::harness::{TmuxTestHarness, cargo_bin, reference_bin};

/// The events whose hooks record themselves. 3.8 has no after hook
/// for clear-history, clock-mode or the choose commands.
const HOOKS: &[&str] = &[
    "after-capture-pane",
    "after-copy-mode",
    "pane-mode-changed",
    "pane-mode-entered",
    "pane-mode-exited",
    "window-layout-changed",
];

const PANES: &str = "#{session_name}:#{window_index}.#{pane_index} \
     mode=#{pane_mode} in_mode=#{pane_in_mode} \
     history=#{history_size} scroll=#{scroll_position} \
     zoomed=#{window_zoomed_flag} dead=#{pane_dead}";

const BUFFERS: &str = "#{buffer_name} #{buffer_size} #{buffer_sample}";

/// What the first pane prints.
const NUMBERS: &str = "seq 1 60; exec sleep 1000";

/// What the pane of window `styled` prints: bold and red text, a tab,
/// a line of 100 characters that wraps in the 80 column pane, a line
/// with two hyperlinks (one twice) and a last line.
const STYLED: &str = "printf '\\033[1mbold\\033[0m \\033[31mred\\033[0m\\ttab\\n'; \
     printf '%0100d\\n' 0; \
     printf '\\033]8;;http://a/\\033\\\\A\\033]8;;\\033\\\\ \\033]8;id=b;http://b/\\033\\\\B\\033]8;;\\033\\\\ \\033]8;;http://a/\\033\\\\A\\033]8;;\\033\\\\\\n'; \
     printf 'last  \\n'; exec sleep 1000";

/// Runs `steps` on a server of `bin`: each step's status, output and
/// error, then the panes, buffers and hooks that fired. A step
/// `["PAUSE", ms]` waits instead.
#[expect(clippy::literal_string_with_formatting_args)]
fn outcome(bin: &Path, steps: &[&[&str]]) -> Vec<String> {
    let mut h = TmuxTestHarness::with_bin(bin);
    h.new_session()
        .args(["-s", "main", "-x", "80", "-y", "24", NUMBERS])
        .run()
        .assert_success();
    let set = |h: &TmuxTestHarness, args: &[&str]| {
        h.cmd().args(args.iter().copied()).run().assert_success();
    };
    set(&h, &["set", "-gw", "automatic-rename", "off"]);
    set(&h, &["neww", "-d", "-n", "styled", STYLED]);
    set(&h, &["set", "-g", "@log", ""]);
    for hook in HOOKS {
        set(&h, &["set-hook", "-g", hook, "set -gaF @log '#{hook} '"]);
    }
    // Let both panes print.
    std::thread::sleep(Duration::from_millis(300));
    let socket = h.socket_path().to_string();
    let mut seen = Vec::new();
    for step in steps {
        if let ["PAUSE", ms] = step {
            std::thread::sleep(Duration::from_millis(ms.parse().expect("ms")));
            continue;
        }
        let r = h.cmd().args(step.iter().copied()).run();
        seen.push(format!(
            "{} {} [{}] [{}]",
            step.join(" "),
            if r.success() { "ok" } else { "failed" },
            times(&String::from_utf8_lossy(&r.output.stdout)).trim_end(),
            String::from_utf8_lossy(&r.output.stderr)
                .replace(&socket, "SOCKET")
                .trim_end()
        ));
        // Hooks are queued: let them run before the next step.
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(200));
    let ask = |args: &[&str]| {
        String::from_utf8_lossy(&h.cmd().args(args.iter().copied()).run().output.stdout)
            .into_owned()
    };
    seen.push(ask(&["list-panes", "-a", "-F", PANES]));
    seen.push(ask(&["list-buffers", "-F", BUFFERS]));
    seen.push(ask(&["show", "-gv", "@log"]));
    let alive = h.cmd().args(["list-sessions"]).run();
    assert!(alive.success(), "the server of {} is gone", bin.display());
    seen
}

/// `text` with every number of ten digits (a time) as T.
fn times(text: &str) -> String {
    let mut out = String::new();
    let mut digits = String::new();
    for ch in text.chars().chain(std::iter::once('\n')) {
        if ch.is_ascii_digit() {
            digits.push(ch);
            continue;
        }
        if digits.len() == 10 {
            out.push('T');
        } else {
            out.push_str(&digits);
        }
        digits.clear();
        out.push(ch);
    }
    out.pop();
    out
}

/// Runs `steps` on 3.8 and this build, wants the same outcome and
/// returns it.
fn like_3_8(steps: &[&[&str]]) -> Vec<String> {
    let want = outcome(&reference_bin(), steps);
    let got = outcome(&cargo_bin(), steps);
    if std::env::var_os("TMUX_NET_SHOW").is_some() {
        eprintln!("{}", got.join("\n"));
    }
    let mut diff = String::new();
    for (i, (g, w)) in got.iter().zip(&want).enumerate() {
        if g != w {
            diff.push_str(&format!(
                "[{i}]\n  3.8:  {}\n  this: {}\n",
                w.trim_end().replace('\n', "\n        "),
                g.trim_end().replace('\n', "\n        ")
            ));
        }
    }
    assert!(diff.is_empty(), "differs from 3.8:\n{diff}");
    got
}

/// Whether the outcome's pane list shows `pane` in `mode`.
fn in_mode(seen: &[String], pane: &str, mode: &str) -> bool {
    let panes = &seen[seen.len() - 3];
    panes
        .lines()
        .any(|l| l.starts_with(&format!("{pane} mode={mode} ")))
}

#[test]
fn capture_pane_ranges_like_3_8() {
    let seen = like_3_8(&[
        &["capturep", "-p", "-t", "main:0"],
        &["capturep", "-p", "-t", "main:0", "-S", "0", "-E", "3"],
        &["capturep", "-p", "-t", "main:0", "-S", "-", "-E", "2"],
        &["capturep", "-p", "-t", "main:0", "-S", "-5", "-E", "-1"],
        &[
            "capturep", "-p", "-t", "main:0", "-S", "-1000", "-E", "1000",
        ],
        &["capturep", "-p", "-t", "main:0", "-S", "10", "-E", "5"],
        &["capturep", "-p", "-t", "main:0", "-S", "20", "-E", "-"],
        &["capturep", "-p", "-t", "main:0", "-S", "x"],
        &["capturep", "-p", "-t", "main:0", "-E", "y"],
    ]);
    assert!(seen[0].contains("\n60]"), "{}", seen[0]);
}

#[test]
fn capture_pane_flags_like_3_8() {
    let seen = like_3_8(&[
        &["capturep", "-p", "-t", "main:1"],
        &["capturep", "-p", "-e", "-t", "main:1"],
        &["capturep", "-p", "-J", "-t", "main:1"],
        &["capturep", "-p", "-N", "-t", "main:1"],
        &["capturep", "-p", "-T", "-t", "main:1"],
        &["capturep", "-p", "-C", "-t", "main:1"],
        &["capturep", "-p", "-e", "-C", "-J", "-t", "main:1"],
        &["capturep", "-p", "-e", "-T", "-t", "main:1"],
        &["capturep", "-p", "-e", "-N", "-t", "main:1"],
        &["capturep", "-p", "-P", "-t", "main:1"],
        &["capturep", "-p", "-a", "-t", "main:1"],
        &["capturep", "-p", "-a", "-q", "-t", "main:1"],
        &["capturep", "-p", "-t", "nosuch"],
    ]);
    assert!(seen[0].contains("last"), "{}", seen[0]);
}

#[test]
fn capture_pane_line_numbers_times_and_flags_like_3_8() {
    let seen = like_3_8(&[
        &[
            "capturep", "-p", "-L", "-t", "main:0", "-S", "-3", "-E", "2",
        ],
        &[
            "capturep", "-p", "-I", "-t", "main:0", "-S", "-3", "-E", "2",
        ],
        &["capturep", "-p", "-F", "-t", "main:1"],
        &["capturep", "-p", "-L", "-I", "-F", "-J", "-t", "main:1"],
        &["capturep", "-p", "-L", "-a", "-q", "-t", "main:1"],
    ]);
    assert!(seen[0].contains("[-3 35\n-2 36"), "{}", seen[0]);
    assert!(seen[1].contains("[T 35\nT 36\nT 37\n0 38"), "{}", seen[1]);
    assert!(seen[2].contains("W 0000"), "{}", seen[2]);
}

#[test]
fn capture_pane_hyperlinks_like_3_8() {
    let seen = like_3_8(&[
        &["capturep", "-p", "-H", "-t", "main:1"],
        &["capturep", "-p", "-H", "-L", "-F", "-t", "main:1"],
        &["capturep", "-p", "-H", "-P", "-t", "main:1"],
        &["capturep", "-p", "-H", "-t", "main:0"],
        &["clear-history", "-H", "-t", "main:1"],
        &["capturep", "-p", "-H", "-t", "main:1"],
    ]);
    // Each link without an id is a link of its own, also to the same
    // place.
    assert!(
        seen[0].contains("[http://a/ http://b/ http://a/]"),
        "{}",
        seen[0]
    );
}

/// -R dumps every line and cell of the pane's screen: line flags and
/// OSC 133 marks with their columns and exit status, and each cell's
/// text, flags, attributes, colours and hyperlink. It ignores -S, -E
/// and modes.
#[test]
fn capture_pane_grid_dump_like_3_8() {
    const OSC133: &str = "printf '\\033]133;A\\007$ \\033]133;B\\007ls\\n\\033]133;C\\007out\\n\\033]133;D;7\\007\\n\\033]133;A\\007> \\033]133;P;k=s\\007x\\n'; sleep 1000";
    let seen = like_3_8(&[
        &["capturep", "-p", "-R", "-t", "main:1"],
        &["neww", "-d", "-n", "osc", OSC133],
        &["PAUSE", "300"],
        &["capturep", "-p", "-R", "-S", "1", "-E", "2", "-t", "main:2"],
        &["copy-mode", "-t", "main:2"],
        &["capturep", "-R", "-b", "dump", "-t", "main:2"],
    ]);
    assert!(
        seen[2].contains("flags=START_PROMPT,START_COMMAND[28] 4/20 osc133=0,2,0,0,0"),
        "{}",
        seen[2]
    );
    assert!(
        seen[2].contains("flags=END_OUTPUT[80] 0/0 osc133=0,0,0,0,7"),
        "{}",
        seen[2]
    );
}

/// -M takes the screen copy mode shows, the copy it made when it
/// started (of the -s pane), and the pane's own in other modes.
#[test]
fn capture_pane_of_a_mode_like_3_8() {
    let seen = like_3_8(&[
        &["capturep", "-p", "-M", "-t", "main:1"],
        &["copy-mode", "-t", "main:1", "-s", "main:0"],
        &[
            "capturep", "-p", "-M", "-t", "main:1", "-S", "-2", "-E", "1",
        ],
        &["capturep", "-p", "-t", "main:1", "-E", "1"],
        &["capturep", "-p", "-M", "-e", "-t", "main:1", "-E", "3"],
        &["choose-tree", "-t", "main:0"],
        &["capturep", "-p", "-M", "-t", "main:0", "-E", "1"],
        &["copy-mode", "-t", "main:0"],
        &["capturep", "-p", "-M", "-H", "-t", "main:0"],
    ]);
    assert!(seen[2].contains("[35\n36\n37\n38]"), "{}", seen[2]);
}

#[test]
fn capture_pane_to_buffers_like_3_8() {
    let seen = like_3_8(&[
        &["capturep", "-t", "main:0", "-S", "0", "-E", "1"],
        &["capturep", "-t", "main:1", "-b", "named"],
        &["capturep", "-t", "main:0", "-b", "named", "-E", "0"],
        &["capturep", "-t", "main:0", "-b", "bad\x01name"],
        &["capturep", "-t", "main:0", "-b", ""],
    ]);
    assert!(seen[seen.len() - 2].contains("named"), "{seen:?}");
}

#[test]
fn clear_history_like_3_8() {
    let seen = like_3_8(&[
        &["clearhist", "-t", "main:1"],
        &["clear-history", "-t", "main:0"],
        &["capturep", "-p", "-t", "main:0", "-S", "-", "-E", "0"],
        &["clear-history", "-H", "-t", "main:0"],
        &["clear-history", "-t", "nosuch"],
    ]);
    assert!(seen[seen.len() - 3].contains("main:0.0 mode= in_mode=0 history=0"));
}

#[test]
fn copy_mode_like_3_8() {
    let seen = like_3_8(&[
        &["copy-mode", "-t", "main:0"],
        &[
            "display",
            "-p",
            "-t",
            "main:0",
            "#{pane_mode} #{scroll_position}",
        ],
        &["copy-mode", "-u", "-t", "main:0"],
        &["display", "-p", "-t", "main:0", "#{scroll_position}"],
        &["copy-mode", "-u", "-t", "main:0"],
        &["display", "-p", "-t", "main:0", "#{scroll_position}"],
        &["copy-mode", "-d", "-t", "main:0"],
        &["display", "-p", "-t", "main:0", "#{scroll_position}"],
        &["copy-mode", "-t", "main:1", "-e"],
        &["copy-mode", "-t", "main:1", "-H"],
    ]);
    assert!(in_mode(&seen, "main:0.0", "copy-mode"));
    assert!(in_mode(&seen, "main:1.0", "copy-mode"));
}

#[test]
fn copy_mode_leaves_like_3_8() {
    let seen = like_3_8(&[
        &["copy-mode", "-t", "main:0"],
        &["copy-mode", "-q", "-t", "main:0"],
        &["copy-mode", "-u", "-e", "-t", "main:1"],
        &["copy-mode", "-d", "-e", "-t", "main:1"],
        &["clock-mode", "-t", "main:1"],
        &["copy-mode", "-q", "-t", "main:1"],
        &["copy-mode", "-t", "nosuch"],
    ]);
    assert!(in_mode(&seen, "main:0.0", ""));
}

#[test]
fn copy_mode_source_pane_like_3_8() {
    let seen = like_3_8(&[
        &["copy-mode", "-t", "main:1", "-s", "main:0"],
        &["copy-mode", "-t", "main:0", "-s", "nosuch"],
    ]);
    assert!(in_mode(&seen, "main:1.0", "copy-mode"));
}

/// A source pane whose lines are empty below its text, or all empty: 3.8
/// leaves out the empty lines but keeps one (this build's server
/// panicked on an empty pane).
#[test]
fn copy_mode_from_a_pane_with_empty_lines_like_3_8() {
    const ASK: &str =
        "#{copy_cursor_x},#{copy_cursor_y} #{copy_position_limit} [#{copy_cursor_line}]";
    let seen = like_3_8(&[
        &["split-window", "-d", "-t", "main:0", "exec sleep 1000"],
        &[
            "split-window",
            "-d",
            "-t",
            "main:0",
            "printf 'one\\ntwo\\n'; exec sleep 1000",
        ],
        &["PAUSE", "300"],
        &["copy-mode", "-t", "main:1", "-s", "main:0.2"],
        &["display", "-p", "-t", "main:1", ASK],
        &["send", "-t", "main:1", "-X", "history-bottom"],
        &["display", "-p", "-t", "main:1", ASK],
        &["send", "-t", "main:1", "-X", "cancel"],
        &["copy-mode", "-t", "main:1", "-s", "main:0.1"],
        &["display", "-p", "-t", "main:1", ASK],
        &["send", "-t", "main:1", "-X", "cursor-down"],
        &["display", "-p", "-t", "main:1", ASK],
    ]);
    assert!(in_mode(&seen, "main:1.0", "copy-mode"));
}

/// Output a pane prints while it is in copy mode shows after refresh-now
/// (3.8): the view stays on its line from the top, or follows the output
/// when the cursor was on the last row. A view of another pane is not
/// refreshed.
#[test]
fn copy_mode_refresh_now_like_3_8() {
    // The later output is written to the panes' ttys by steps rather
    // than printed after a sleep, so it comes after every copy mode has
    // started however slow the clients are (on a loaded machine the
    // view of the bottom pane started after the sleep on one build and
    // before it on the other).
    const LATE: &str = "seq 1 30; exec sleep 1000";
    const ASK: &str = "#{scroll_position} #{copy_cursor_x},#{copy_cursor_y} \
                       [#{copy_cursor_line}] #{copy_position_limit} #{pane_unseen_changes}";
    let seen = like_3_8(&[
        &["neww", "-d", "-n", "top", LATE],
        &["neww", "-d", "-n", "bottom", LATE],
        &["neww", "-d", "-n", "other", "exec sleep 1000"],
        &["PAUSE", "400"],
        &["copy-mode", "-t", "main:top"],
        &["send", "-t", "main:top", "-X", "history-top"],
        &["copy-mode", "-t", "main:bottom"],
        &["copy-mode", "-t", "main:other", "-s", "main:bottom"],
        &["run", "-t", "main:top", "seq 31 40 >#{pane_tty}"],
        &["run", "-t", "main:bottom", "seq 31 40 >#{pane_tty}"],
        &["PAUSE", "600"],
        &["display", "-p", "-t", "main:top", ASK],
        &["display", "-p", "-t", "main:bottom", ASK],
        &["send", "-t", "main:top", "-X", "refresh-now"],
        &["send", "-t", "main:bottom", "-X", "refresh-now"],
        &["send", "-t", "main:other", "-X", "refresh-now"],
        &["display", "-p", "-t", "main:top", ASK],
        &["display", "-p", "-t", "main:bottom", ASK],
        &["display", "-p", "-t", "main:other", ASK],
        &["send", "-t", "main:top", "-X", "refresh-from-pane"],
        &["display", "-p", "-t", "main:top", ASK],
    ]);
    // The history grew from 7 to 17 lines in the refreshed modes.
    assert!(seen[14].ends_with("ok [17 0,0 [1] 17 0] []"), "{seen:#?}");
}

/// refresh-on brings late output in by itself, but not while a
/// selection is made (3.8).
#[test]
fn copy_mode_refresh_on_like_3_8() {
    // The later output is written to the pane's tty by a step rather
    // than printed after a sleep, so it comes in the order of the steps
    // however slow the clients are (under ASan they were slow enough
    // for the last lines to come before the selection was made).
    const LATE: &str = "seq 1 30; exec sleep 1000";
    const ASK: &str = "#{refresh_active} #{scroll_position} #{copy_cursor_y} #{copy_position_limit} \
                       #{selection_present} #{pane_unseen_changes}";
    let seen = like_3_8(&[
        &["neww", "-d", "-n", "late", LATE],
        &["PAUSE", "400"],
        &["copy-mode", "-t", "main:late"],
        &["send", "-t", "main:late", "-X", "refresh-on"],
        &["display", "-p", "-t", "main:late", ASK],
        &["run", "-t", "main:late", "seq 31 40 >#{pane_tty}"],
        &["PAUSE", "600"],
        &["display", "-p", "-t", "main:late", ASK],
        &["send", "-t", "main:late", "-X", "begin-selection"],
        &["run", "-t", "main:late", "seq 41 45 >#{pane_tty}"],
        &["PAUSE", "600"],
        &["display", "-p", "-t", "main:late", ASK],
        &["send", "-t", "main:late", "-X", "clear-selection"],
        &["PAUSE", "300"],
        &["display", "-p", "-t", "main:late", ASK],
        &["send", "-t", "main:late", "-X", "refresh-off"],
        &["display", "-p", "-t", "main:late", ASK],
    ]);
    // The timer followed the output to 17 lines of history, then waited
    // while the selection was made (the pane has unseen changes) and
    // took the last 5 after it went. A pause records nothing.
    assert!(seen[5].ends_with("ok [1 0 23 17 0 0] []"), "{seen:#?}");
    assert!(seen[8].ends_with("ok [1 0 23 17 0 1] []"), "{seen:#?}");
    assert!(seen[10].ends_with("ok [1 0 23 22 0 0] []"), "{seen:#?}");
}

#[test]
fn clock_mode_like_3_8() {
    let seen = like_3_8(&[
        &["clock-mode", "-t", "main:0"],
        &["clock-mode", "-t", "main:0"],
        &["copy-mode", "-t", "main:0"],
        &["clock-mode", "-t", "nosuch"],
    ]);
    assert!(in_mode(&seen, "main:0.0", "copy-mode"));
}

#[test]
fn choose_tree_like_3_8() {
    let seen = like_3_8(&[
        &["choose-tree", "-t", "main:0"],
        &["choose-tree", "-Z", "-t", "main:1"],
        &["choose-tree", "-t", "main:0", "-O", "bogus"],
    ]);
    assert!(in_mode(&seen, "main:0.0", "tree-mode"));
    assert!(in_mode(&seen, "main:1.0", "tree-mode"));
}

#[test]
fn choose_tree_flags_like_3_8() {
    let seen = like_3_8(&[
        &["choose-tree", "-s", "-t", "main:0"],
        &["send", "-t", "main:0", "q"],
        &["choose-tree", "-w", "-N", "-r", "-G", "-t", "main:0"],
        &["send", "-t", "main:0", "q"],
        &[
            "choose-tree",
            "-O",
            "name",
            "-F",
            "#{window_name}",
            "-f",
            "#{==:#{window_name},styled}",
            "-K",
            "#{line}",
            "-t",
            "main:0",
            "display -p '%%'",
        ],
    ]);
    assert!(in_mode(&seen, "main:0.0", "tree-mode"));
}

#[test]
fn choose_client_and_buffer_like_3_8() {
    let seen = like_3_8(&[
        &["choose-client", "-t", "main:0"],
        &["choose-buffer", "-t", "main:1"],
        &["setb", "-b", "one", "first"],
        &["choose-buffer", "-Z", "-t", "main:1"],
        &["choose-client", "-O", "bogus", "-t", "main:0"],
        &["choose-buffer", "-O", "nope", "-t", "main:0"],
        &["choose-tree", "-O", "Z", "-t", "main:0"],
    ]);
    assert!(in_mode(&seen, "main:1.0", "buffer-mode"));
}

#[test]
fn customize_mode_like_3_8() {
    let seen = like_3_8(&[
        &["customize-mode", "-t", "main:0"],
        &[
            "customize-mode",
            "-Z",
            "-N",
            "-F",
            "#{option_name}",
            "-t",
            "main:1",
        ],
        &[
            "customize-mode",
            "-f",
            "#{m:*status*,#{option_name}}",
            "-t",
            "main:1",
        ],
        &["customize-mode", "-t", "nosuch"],
    ]);
    assert!(in_mode(&seen, "main:0.0", "options-mode"));
}

#[test]
fn find_window_like_3_8() {
    let seen = like_3_8(&[
        &["find-window", "-t", "main:0", "styled"],
        &["send", "-t", "main:0", "q"],
        &["find-window", "-N", "-t", "main:0", "sty"],
        &["send", "-t", "main:0", "q"],
        &[
            "find-window",
            "-C",
            "-i",
            "-r",
            "-Z",
            "-t",
            "main:1",
            "B.LD",
        ],
        &["find-window", "-T", "-t", "main:0", "x"],
        &["find-window", "-t", "main:0"],
        &["find-window", "-t", "nosuch", "x"],
    ]);
    assert!(in_mode(&seen, "main:1.0", "tree-mode"));
}

/// -k: the pane is killed when its mode exits, however it exits.
#[test]
fn modes_with_k_kill_the_pane_like_3_8() {
    let seen = like_3_8(&[
        &["splitw", "-d", "-t", "main:0", "exec sleep 1000"],
        &["splitw", "-d", "-t", "main:1", "exec sleep 1000"],
        &["copy-mode", "-k", "-t", "main:0.0"],
        &["copy-mode", "-t", "main:0.0"],
        &["copy-mode", "-q", "-t", "main:0.0"],
        &["choose-tree", "-k", "-t", "main:1.0"],
        &["customize-mode", "-t", "main:1.0"],
        &["copy-mode", "-q", "-t", "main:1.0"],
    ]);
    let panes = &seen[seen.len() - 3];
    assert_eq!(panes.lines().count(), 2, "{panes}");
}

/// copy-mode -k, then the mode left by a page down past the bottom
/// with -e, and by send-keys -X cancel.
#[test]
fn copy_mode_k_left_in_other_ways_like_3_8() {
    let seen = like_3_8(&[
        &["splitw", "-d", "-t", "main:0", "exec sleep 1000"],
        &["splitw", "-d", "-t", "main:0", "exec sleep 1000"],
        &["copy-mode", "-k", "-t", "main:0.0"],
        &["copy-mode", "-d", "-e", "-t", "main:0.0"],
        &["copy-mode", "-k", "-t", "main:1.0"],
        &["send", "-X", "-t", "main:1.0", "cancel"],
    ]);
    // One of main:0's three panes and window 1 are gone.
    let panes = &seen[seen.len() - 3];
    assert_eq!(panes.lines().count(), 2, "{panes}");
}

/// clear-history leaves the modes first, so a mode started with -k
/// kills the pane and there is no history left to clear (3.8 crashes
/// there).
#[test]
fn clear_history_of_a_pane_in_a_mode_with_k() {
    let seen = outcome(
        &cargo_bin(),
        &[
            &["splitw", "-d", "-t", "main:0", "exec sleep 1000"],
            &["copy-mode", "-k", "-t", "main:0.0"],
            &["clear-history", "-t", "main:0.0"],
        ],
    );
    assert!(seen[2].contains(" ok "), "{seen:?}");
    let panes = &seen[seen.len() - 3];
    assert_eq!(
        panes.lines().filter(|l| l.starts_with("main:0.")).count(),
        1,
        "{panes}"
    );
}

/// A respawned pane in a mode started with -k is not killed when its
/// modes are left for the respawn (3.8 crashes there, ENG issue
/// "respawn-pane -k of a pane in copy-mode -k").
#[test]
fn respawn_of_a_pane_in_a_mode_with_k() {
    let seen = outcome(
        &cargo_bin(),
        &[
            &["copy-mode", "-k", "-t", "main:1"],
            &["respawn-pane", "-k", "-t", "main:1", "exec sleep 1000"],
        ],
    );
    assert!(seen[1].contains(" ok "), "{seen:?}");
    assert!(in_mode(&seen, "main:1.0", ""), "{seen:?}");
}

/// A server that exits with panes in two modes, a tree mode under
/// another one: leaving the top mode rebuilds the tree mode when no
/// session (or buffer) is left.
#[test]
#[expect(clippy::literal_string_with_formatting_args)]
fn server_exit_with_panes_in_two_modes() {
    let mut h = TmuxTestHarness::with_bin(cargo_bin());
    h.new_session()
        .args(["-s", "main", "-x", "80", "-y", "24", "exec sleep 1000"])
        .run()
        .assert_success();
    let ask = |args: &[&str]| h.cmd().args(args.iter().copied()).run();
    ask(&["splitw", "-d", "exec sleep 1000"]).assert_success();
    ask(&["choose-tree", "-t", "main:0.0"]).assert_success();
    ask(&["customize-mode", "-t", "main:0.0"]).assert_success();
    ask(&["setb", "-b", "one", "text"]).assert_success();
    ask(&["choose-buffer", "-t", "main:0.1"]).assert_success();
    ask(&["deleteb", "-b", "one"]).assert_success();
    ask(&["customize-mode", "-t", "main:0.1"]).assert_success();
    let pid = ask(&["display", "-p", "#{pid}"]).stdout_trimmed();
    ask(&["kill-server"]);
    std::thread::sleep(Duration::from_millis(300));
    let panic = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("server-panic-{pid}.txt"));
    assert!(!panic.exists(), "the server panicked: {}", panic.display());
}
