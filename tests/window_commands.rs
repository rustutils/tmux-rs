//! The net for the window commands (run 48, F8 part 6): new-window,
//! kill-window, unlink-window, rename-window, select-window,
//! next-window, previous-window, last-window, swap-window, move-window,
//! link-window, respawn-window, resize-window, select-layout,
//! next-layout and previous-layout.
//!
//! A case starts a server with session `main` (one window running
//! sleep, as every new pane does, named first, automatic-rename
//! off), sets a hook on every event these
//! commands fire that appends the hook's name to `@log`, runs its steps
//! one by one from outside, and then lists the sessions, the windows,
//! the panes and the log. Control mode notifications come from the
//! same events as the hooks. `like_3_8` runs the case on 3.8 and this
//! build and wants the same.

use std::path::Path;
use std::time::Duration;

use super::harness::{TmuxTestHarness, cargo_bin, reference_bin};

/// The events whose hooks record themselves. 3.8 has no after hook for
/// the other window commands.
const HOOKS: &[&str] = &[
    "after-new-window",
    "after-rename-window",
    "after-resize-window",
    "after-select-layout",
    "after-select-window",
    "after-swap-window",
    "window-created",
    "window-closed",
    "window-linked",
    "window-unlinked",
    "window-renamed",
    "window-resized",
    "window-layout-changed",
    "session-window-changed",
];

const SESSIONS: &str = "#{session_name} current=#{window_index} \
     windows=#{session_windows} group=#{session_group} \
     alerts=#{session_alerts}";

const WINDOWS: &str = "#{session_name}:#{window_index} #{window_id} \
     name=#{window_name} active=#{window_active} last=#{window_last_flag} \
     flags=#{window_flags} linked=#{window_linked} \
     auto=#{automatic-rename} panes=#{window_panes} \
     #{window_width}x#{window_height}";

const PANES: &str = "#{window_id}.#{pane_index} #{pane_id} \
     active=#{pane_active} dead=#{pane_dead} \
     start=#{pane_start_command} path=#{pane_start_path} \
     #{pane_left},#{pane_top} #{pane_width}x#{pane_height}";

/// Runs `steps` on a server of `bin`: each step's status, output and
/// error, then the sessions, windows, panes and hooks that fired. A
/// step `["PAUSE", ms]` waits instead.
#[expect(clippy::literal_string_with_formatting_args)]
fn outcome(bin: &Path, steps: &[&[&str]]) -> Vec<String> {
    let mut h = TmuxTestHarness::with_bin(bin);
    h.new_session()
        .args(["-s", "main", "-x", "80", "-y", "24", "sleep 1000"])
        .run()
        .assert_success();
    let set = |h: &TmuxTestHarness, args: &[&str]| {
        h.cmd().args(args.iter().copied()).run().assert_success();
    };
    set(&h, &["set", "-g", "default-command", "sleep 1000"]);
    // Names from automatic-rename depend on when the server looks.
    set(&h, &["set", "-gw", "automatic-rename", "off"]);
    set(&h, &["rename-window", "-t", "main:0", "first"]);
    set(&h, &["set", "-g", "@log", ""]);
    for hook in HOOKS {
        set(&h, &["set-hook", "-g", hook, "set -gaF @log '#{hook} '"]);
    }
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
            String::from_utf8_lossy(&r.output.stdout).trim_end(),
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
    seen.push(ask(&["list-sessions", "-F", SESSIONS]));
    seen.push(ask(&["list-windows", "-a", "-F", WINDOWS]));
    seen.push(ask(&["list-panes", "-a", "-F", PANES]));
    seen.push(ask(&["show", "-gv", "@log"]));
    let alive = h.cmd().args(["list-sessions"]).run();
    assert!(alive.success(), "the server of {} is gone", bin.display());
    seen
}

/// Runs `steps` on 3.8 and this build, wants the same outcome and
/// returns it.
fn like_3_8(steps: &[&[&str]]) -> Vec<String> {
    let want = outcome(&reference_bin(), steps);
    let got = outcome(&cargo_bin(), steps);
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

/// Three more windows in `main` (1, 2 and 3, named one, two, three),
/// with window 0 current again.
const THREE: &[&[&str]] = &[
    &["neww", "-d", "-n", "one"],
    &["neww", "-d", "-n", "two"],
    &["neww", "-d", "-n", "three"],
];

/// `THREE` followed by `rest`.
fn with_three<'a>(rest: &[&'a [&'a str]]) -> Vec<&'a [&'a str]> {
    let mut steps: Vec<&[&str]> = THREE.to_vec();
    steps.extend_from_slice(rest);
    steps
}

// new-window

#[test]
fn new_window_prints_like_3_8() {
    let out = like_3_8(&[
        &["neww", "-P"],
        &[
            "neww",
            "-P",
            "-F",
            "#{window_index} #{window_name} #{pane_id}",
        ],
        &["neww", "-d", "-P", "-n", "quiet"],
    ]);
    assert!(out[0].contains("ok [main:1.0]"), "{}", out[0]);
}

#[test]
fn new_window_places_like_3_8() {
    like_3_8(&with_three(&[
        &["neww", "-d", "-a", "-t", ":1", "-n", "after"],
        &["neww", "-d", "-b", "-t", ":0", "-n", "before"],
        &["neww", "-d", "-t", ":7", "-n", "seven"],
        &["neww", "-d", "-t", ":7"],
        &["neww", "-d", "-k", "-t", ":7", "-n", "killed"],
        &["neww", "-a", "-t", ":7", "-n", "last"],
    ]));
}

#[test]
fn new_window_with_a_command_and_environment_like_3_8() {
    like_3_8(&[
        &["neww", "-d", "-c", "/tmp", "-e", "FOO=bar", "sleep 999"],
        &["neww", "-d", "-n", "#{session_name}x", "sleep", "998"],
        &["neww", "-d", "-c", "/nonexistent"],
        &["neww", "-d", "-e", "NOEQUALS"],
    ]);
}

#[test]
fn new_window_names_like_3_8() {
    like_3_8(&[
        &["neww", "-d", "-n", ""],
        &["neww", "-d", "-n", "a\u{1}b"],
        &["neww", "-d", "-n", "tab\there"],
        &["neww", "-d", "-n", "#{=3:session_name}"],
    ]);
}

#[test]
fn new_window_selects_with_s_like_3_8() {
    like_3_8(&with_three(&[
        &["neww", "-S", "-n", "two"],
        &["neww", "-S", "-t", ":1"],
        &["neww", "-S", "-d", "-n", "three"],
        &["neww", "-S", "-n", "four"],
        &["neww", "-d", "-n", "two"],
        &["neww", "-S", "-n", "two"],
        &["neww", "-S", "-t", ":9", "-n", "one"],
    ]));
}

#[test]
fn new_window_empty_like_3_8() {
    like_3_8(&[
        &["neww", "-E", "sleep", "5"],
        &["neww", "-E", "sleep 5"],
        &["neww", "-E", "", ""],
        &["neww", "-d", "-E", "-n", "empty"],
        &["neww", "-d", "-E", ""],
        &["neww", "-d", "-n", "blank", ""],
        &["capturep", "-p", "-t", ":1"],
        &[
            "display",
            "-p",
            "-t",
            ":1",
            "#{pane_dead} #{pane_current_command}",
        ],
        &[
            "display",
            "-p",
            "-t",
            ":3",
            "#{pane_dead} #{pane_current_command}",
        ],
    ]);
}

#[test]
fn new_window_errors_like_3_8() {
    like_3_8(&[
        &["neww", "-t", "nosuch:"],
        &["neww", "-t", ":0"],
        &["neww", "-a", "-t", ":5"],
        &["neww", "-F"],
    ]);
}

// kill-window and unlink-window

#[test]
fn kill_window_like_3_8() {
    like_3_8(&with_three(&[
        &["killw", "-t", ":2"],
        &["killw"],
        &["killw", "-a", "-t", ":3"],
        &["killw", "-t", ":9"],
    ]));
}

#[test]
fn kill_window_with_a_filter_like_3_8() {
    like_3_8(&with_three(&[
        &["killw", "-f", "1"],
        &["killw", "-a", "-t", ":0", "-f", "#{==:#{window_name},two}"],
        &["killw", "-a", "-t", ":0", "-f", "#{window_active}"],
        &["linkw", "-s", ":0", "-t", ":5"],
        &["killw", "-a", "-t", ":0", "-f", "#{==:#{window_index},9}"],
        &["killw", "-a", "-t", ":0", "-f", "#{==:#{window_index},5}"],
    ]));
}

#[test]
fn kill_window_with_a_filter_keeps_a_linked_target_like_3_8() {
    like_3_8(&with_three(&[
        &["linkw", "-s", ":0", "-t", ":5"],
        &["killw", "-a", "-t", ":0", "-f", "#{==:#{window_name},one}"],
    ]));
}

#[test]
fn kill_the_last_window_like_3_8() {
    like_3_8(&[
        &["new", "-d", "-s", "other"],
        &["killw", "-t", "main:0"],
        &["killw", "-a", "-t", "other:0"],
    ]);
}

#[test]
fn kill_window_in_a_group_like_3_8() {
    like_3_8(&with_three(&[
        &["new", "-d", "-s", "grp", "-t", "main"],
        &["selectw", "-t", "grp:2"],
        &["killw", "-t", "grp:2"],
        &["killw", "-a", "-t", "main:1"],
    ]));
}

#[test]
fn kill_a_linked_window_like_3_8() {
    like_3_8(&with_three(&[
        &["new", "-d", "-s", "other"],
        &["linkw", "-s", "main:1", "-t", "other:5"],
        &["linkw", "-s", "main:0", "-t", "other:6"],
        &["killw", "-a", "-t", "other:5"],
        &["killw", "-t", "main:1"],
    ]));
}

#[test]
fn unlink_window_like_3_8() {
    like_3_8(&with_three(&[
        &["new", "-d", "-s", "other"],
        &["linkw", "-s", "main:1", "-t", "other:5"],
        &["unlinkw", "-t", "main:2"],
        &["unlinkw", "-t", "other:5"],
        &["unlinkw", "-t", "main:1"],
        &["unlinkw", "-k", "-t", "main:2"],
        &["new", "-d", "-s", "grp", "-t", "main"],
        &["unlinkw", "-t", "grp:3"],
        &["unlinkw", "-k", "-t", "grp:3"],
    ]));
}

// rename-window

#[test]
fn rename_window_like_3_8() {
    like_3_8(&with_three(&[
        &["renamew", "first"],
        &["renamew", "-t", ":2", "#{session_name}-x"],
        &["renamew", "-t", ":3", ""],
        &["renamew", "-t", ":1", "a\u{1}b"],
        &["renamew", "-t", ":9", "nine"],
        &["renamew"],
    ]));
}

// select-window, next-window, previous-window, last-window

#[test]
fn select_window_like_3_8() {
    like_3_8(&with_three(&[
        &["selectw", "-t", ":2"],
        &["selectw", "-l"],
        &["selectw", "-n"],
        &["selectw", "-p"],
        &["selectw", "-t", ":3"],
        &["selectw", "-T", "-t", ":3"],
        &["selectw", "-T", "-t", ":1"],
        &["selectw", "-t", ":9"],
    ]));
}

#[test]
fn next_previous_and_last_window_like_3_8() {
    like_3_8(&with_three(&[
        &["next"],
        &["next"],
        &["prev"],
        &["last"],
        &["last"],
        &["selectw", "-t", ":3"],
        &["next"],
        &["prev"],
        &["prev", "-a"],
        &["next", "-a"],
    ]));
}

#[test]
fn last_window_errors_like_3_8() {
    like_3_8(&[&["last"], &["selectw", "-l"], &["next"], &["prev"]]);
}

#[test]
fn next_window_with_alerts_like_3_8() {
    like_3_8(&with_three(&[
        &["set", "-g", "bell-action", "any"],
        &["neww", "-d", "-n", "bell", "printf '\\a'; sleep 1000"],
        &["PAUSE", "500"],
        &["next", "-a"],
        &["next", "-a"],
        &["selectw", "-t", ":0"],
        &["prev", "-a"],
    ]));
}

#[test]
fn select_window_in_a_group_like_3_8() {
    like_3_8(&with_three(&[
        &["new", "-d", "-s", "grp", "-t", "main"],
        &["selectw", "-t", "grp:2"],
        &["next", "-t", "grp"],
        &["last", "-t", "grp"],
        &["selectw", "-t", "main:1"],
    ]));
}

// swap-window

#[test]
fn swap_window_like_3_8() {
    like_3_8(&with_three(&[
        &["swapw", "-s", ":1", "-t", ":2"],
        &["swapw", "-d", "-s", ":0", "-t", ":3"],
        &["swapw", "-s", ":1", "-t", ":1"],
        &["swapw", "-s", ":9", "-t", ":1"],
        &["new", "-d", "-s", "other"],
        &["swapw", "-s", "main:2", "-t", "other:0"],
    ]));
}

#[test]
fn swap_window_in_a_group_like_3_8() {
    like_3_8(&with_three(&[
        &["new", "-d", "-s", "grp", "-t", "main"],
        &["new", "-d", "-s", "other"],
        &["swapw", "-s", "grp:1", "-t", "main:2"],
        &["swapw", "-s", "grp:1", "-t", "other:0"],
    ]));
}

// move-window and link-window

#[test]
fn move_window_like_3_8() {
    like_3_8(&with_three(&[
        &["movew", "-s", ":1", "-t", ":7"],
        &["movew", "-d", "-s", ":2", "-t", ":8"],
        &["movew", "-s", ":3", "-t", ":7"],
        &["movew", "-k", "-s", ":3", "-t", ":7"],
        &["movew", "-a", "-s", ":0", "-t", ":7"],
        &["movew", "-b", "-s", ":8", "-t", ":0"],
        &["movew", "-r"],
        &["movew", "-s", ":9", "-t", ":1"],
    ]));
}

#[test]
fn move_window_renumbers_like_3_8() {
    like_3_8(&with_three(&[
        &["killw", "-t", ":1"],
        &["movew", "-r", "-t", "main"],
        &["set", "base-index", "5"],
        &["movew", "-r"],
        &["movew", "-r", "-t", "nosuch"],
    ]));
}

#[test]
fn link_window_like_3_8() {
    like_3_8(&with_three(&[
        &["new", "-d", "-s", "other"],
        &["linkw", "-s", "main:1", "-t", "other:"],
        &["linkw", "-d", "-s", "main:2", "-t", "other:4"],
        &["linkw", "-s", "main:2", "-t", "other:4"],
        &["linkw", "-k", "-s", "main:3", "-t", "other:4"],
        &["linkw", "-a", "-s", "main:0", "-t", "other:0"],
        &["linkw", "-b", "-s", "main:0", "-t", "other:0"],
        &["linkw", "-s", "main:1", "-t", "main:1"],
        &["linkw", "-s", "main:1", "-t", "other:1"],
        &["movew", "-s", "main:1", "-t", "other:9"],
    ]));
}

#[test]
fn link_window_into_a_group_like_3_8() {
    like_3_8(&with_three(&[
        &["new", "-d", "-s", "grp", "-t", "main"],
        &["linkw", "-s", "main:1", "-t", "grp:5"],
        &["new", "-d", "-s", "other"],
        &["linkw", "-s", "other:0", "-t", "grp:5"],
        &["movew", "-s", "other:0", "-t", "grp:6"],
    ]));
}

// respawn-window

#[test]
fn respawn_window_like_3_8() {
    like_3_8(&[
        &["respawnw"],
        &["respawnw", "-k"],
        &["respawnw", "-k", "-c", "/tmp", "-e", "FOO=bar", "sleep 997"],
        &["splitw", "-d"],
        &["respawnw", "-k", "sleep 996"],
        &["respawnw", "-t", ":9"],
    ]);
}

#[test]
fn respawn_a_dead_window_like_3_8() {
    like_3_8(&[
        &["set", "-g", "remain-on-exit", "on"],
        &["neww", "-d", "true"],
        &["PAUSE", "500"],
        &["respawnw", "-t", ":1", "sleep 995"],
        &["respawnw", "-t", ":1"],
    ]);
}

#[test]
fn respawn_window_empty_like_3_8() {
    // -k over a running program would close the emptied pane, as
    // respawn-pane -k -E does, so the window is dead first.
    like_3_8(&[
        &["respawnw", "-E"],
        &["set", "-g", "remain-on-exit", "on"],
        &["neww", "-d", "printf before"],
        &["PAUSE", "500"],
        &["respawnw", "-E", "-t", ":1", "sleep", "995"],
        &["capturep", "-p", "-t", ":1"],
        &[
            "display",
            "-p",
            "-t",
            ":1",
            "#{pane_dead} #{pane_current_command}",
        ],
        &["respawnw", "-k", "-t", ":1", "printf respawned; sleep 993"],
        &["PAUSE", "300"],
        &["capturep", "-p", "-t", ":1"],
    ]);
}

// resize-window

#[test]
fn resize_window_like_3_8() {
    like_3_8(&[
        &["resizew", "-x", "60", "-y", "20"],
        &["resizew", "-L", "5"],
        &["resizew", "-R"],
        &["resizew", "-U", "3"],
        &["resizew", "-D"],
        &["resizew", "-A"],
        &["resizew", "-a"],
        &["resizew", "-x", "50"],
    ]);
}

#[test]
fn resize_window_errors_like_3_8() {
    like_3_8(&[
        &["resizew", "-x", "0"],
        &["resizew", "-x", "x"],
        &["resizew", "-y", "100000"],
        &["resizew", "-L", "x"],
        &["resizew", "-L", "0"],
        &["resizew", "-t", ":9", "-x", "10"],
    ]);
}

// select-layout, next-layout, previous-layout

/// Four panes in window 0.
const FOUR: &[&[&str]] = &[
    &["splitw", "-d"],
    &["splitw", "-d", "-h"],
    &["splitw", "-d"],
];

/// `FOUR` followed by `rest`.
fn with_four<'a>(rest: &[&'a [&'a str]]) -> Vec<&'a [&'a str]> {
    let mut steps: Vec<&[&str]> = FOUR.to_vec();
    steps.extend_from_slice(rest);
    steps
}

#[test]
fn select_layout_by_name_like_3_8() {
    like_3_8(&with_four(&[
        &["selectl", "even-horizontal"],
        &["selectl", "even-vertical"],
        &["selectl", "main-horizontal"],
        &["selectl", "main-vertical"],
        &["selectl", "tiled"],
        &["selectl", "main-h"],
        &["selectl", "nosuch"],
    ]));
}

#[test]
fn select_layout_shares_what_is_left_like_3_8() {
    like_3_8(&with_four(&[
        &["splitw", "-d", "-t", ":0.3"],
        &["selectl", "even-horizontal"],
        &["selectl", "even-vertical"],
        &["selectl", "main-horizontal"],
        &["selectl", "main-vertical"],
        &["selectl", "main-horizontal-mirrored"],
        &["selectl", "main-vertical-mirrored"],
        &["resizep", "-t", ":0.2", "-x", "10"],
        &["selectl", "-E", "-t", ":0.2"],
    ]));
}

#[test]
fn select_layout_steps_like_3_8() {
    like_3_8(&with_four(&[
        &["selectl", "-n"],
        &["selectl", "-n"],
        &["selectl", "-p"],
        &["nextl"],
        &["prevl"],
        &["prevl"],
    ]));
}

#[test]
fn select_layout_undo_like_3_8() {
    like_3_8(&with_four(&[
        &["selectl", "tiled"],
        &["selectl", "-o"],
        &["selectl", "-o"],
        &["selectl", "-o", "-t", ":0.1"],
    ]));
}

#[test]
fn select_layout_spread_out_like_3_8() {
    like_3_8(&with_four(&[
        &["resizep", "-t", ":0.0", "-y", "3"],
        &["selectl", "-E", "-t", ":0.0"],
        &["selectl", "-E", "-t", ":0.1"],
    ]));
}

/// `body` with the checksum in front, as a layout string.
fn with_checksum(body: &str) -> String {
    let csum = body
        .bytes()
        .fold(0u16, |c, b| c.rotate_right(1).wrapping_add(u16::from(b)));
    format!("{csum:04x},{body}")
}

/// The limits on the fields of an old style layout string: five digits
/// (more for the last), sizes from 1 to 10000, offsets up to 10000,
/// 1000 cells deep, and the white space before it.
#[test]
fn select_layout_string_limits_like_3_8() {
    let deep = |n: usize| format!("{}80x24,0,0,0{}", "80x24,0,0[".repeat(n), "]".repeat(n));
    let layouts = [
        with_checksum("000080x24,0,0{40x24,0,0,0,39x24,41,0,1}"),
        with_checksum("80x00024,0,0{40x24,0,0,0,39x24,41,0,1}"),
        with_checksum("80x24,0,0{40x24,0,0,0,39x24,0000041,0,1}"),
        with_checksum("80x24,0,0{40x24,0,0,0,39x24,41,0000000,1}"),
        with_checksum("80x24,0,0{40x24,0,0,0,39x24,41,000000000,1}"),
        with_checksum("80x10001,0,0{40x24,0,0,0,39x24,41,0,1}"),
        with_checksum("80x24,0,0{40x24,0,0,0,39x0,41,0,1}"),
        with_checksum("80x24,0,0{40x24,0,0,0,39x24,10001,0,1}"),
        with_checksum("80x24,0,0{40x24,0,0,0,39x24,10000,0,1}"),
        with_checksum("80x24,0,10001{40x24,0,0,0,39x24,41,0,1}"),
        format!(
            "\x0b{}",
            with_checksum("80x24,0,0{40x24,0,0,0,39x24,41,0,1}")
        ),
        format!(
            "\x0c {}",
            with_checksum("80x24,0,0{40x24,0,0,0,39x24,41,0,1}")
        ),
        with_checksum(&deep(1000)),
        with_checksum(&deep(1001)),
    ];
    let mut steps: Vec<Vec<&str>> = vec![vec!["killp", "-a", "-t", ":0.0"]];
    for layout in &layouts {
        steps.push(vec!["selectl", layout]);
    }
    steps.push(vec!["splitw", "-d", "-h"]);
    for layout in &layouts {
        steps.push(vec!["selectl", layout]);
    }
    let steps: Vec<&[&str]> = steps.iter().map(Vec::as_slice).collect();
    like_3_8(&steps);
}

#[test]
fn select_layout_strings_like_3_8() {
    like_3_8(&[
        &["splitw", "-d", "-h"],
        &["selectl", "9a8d,80x24,0,0{40x24,0,0,0,39x24,41,0,1}"],
        &["selectl", "bad"],
        &["selectl", "0000,80x24,0,0{40x24,0,0,0,39x24,41,0,1}"],
        &["selectl", "abcd,80x24,0,0,0"],
        &["selectl", "d9ab,80x24,0,0,0}"],
        &["selectl", "  8205,80x24,0,0{40x24,0,0,0,39x24,41,0,1}"],
        &["selectl", "8205x80x24,0,0{40x24,0,0,0,39x24,41,0,1}"],
        &["selectl", "820,80x24,0,0{40x24,0,0,0,39x24,41,0,1}"],
        &["killp", "-t", ":0.1"],
        &["selectl", "2232,80x24,0,0[80x24,0,0,0]"],
        &["splitw", "-d"],
        &["splitw", "-d", "-h"],
        &["killp", "-t", ":0.1"],
        &["selectl"],
        &["selectl", "-t", ":9", "tiled"],
    ]);
}

#[test]
fn select_layout_json_like_3_8() {
    const P: &str = "#{pane_index} #{pane_id} #{pane_left},#{pane_top} #{pane_width}x#{pane_height} f=#{pane_floating_flag} z=#{pane_z} a=#{pane_active} l=#{pane_last}";
    // Panes are given to cells by index, the active and last panes and
    // the floating order come back with them.
    let two = r#"{"V":2,"L":{"t":"v","w":80,"h":24,"x":0,"y":0,"c":[{"t":"p","w":80,"h":11,"x":0,"y":0,"i":1,"l":0},{"t":"p","w":80,"h":12,"x":0,"y":12,"i":0,"a":true}]}}"#;
    let floating = r#"{"V":2,"L":{"t":"v","w":80,"h":24,"x":0,"y":0,"c":[{"t":"p","w":80,"h":11,"x":0,"y":0,"i":0},{"t":"p","w":80,"h":12,"x":0,"y":12,"i":1},{"t":"p","w":20,"h":5,"x":3,"y":4,"i":2,"z":1,"a":true},{"t":"p","w":10,"h":4,"x":30,"y":2,"i":3,"z":0}]}}"#;
    like_3_8(&[
        &["splitw", "-d"],
        &["display", "-p", "#{window_layout}"],
        &["selectl", two],
        &["lsp", "-F", P],
        &["new-pane", "-d", "-x", "20", "-y", "5"],
        &["new-pane", "-x", "10", "-y", "4"],
        &["display", "-p", "#{window_layout} #{window_visible_layout}"],
        &["selectl", floating],
        &["lsp", "-F", P],
        &["display", "-p", "#{window_layout}"],
        &["selectl", "tiled"],
        &["selectl", "-o"],
        &["display", "-p", "#{window_layout}"],
        &["resizep", "-Z", "-t", ":0.0"],
        &["display", "-p", "#{window_layout} #{window_visible_layout}"],
        &["resizep", "-Z", "-t", ":0.0"],
        &["selectl", "bb62,80x24,0,0{40x24,0,0,1,39x24,41,0,2}"],
        &["lsp", "-F", P],
        &["selectl", r#"{"V":2}"#],
        &[
            "selectl",
            r#"{"V":3,"L":{"t":"p","w":80,"h":24,"x":0,"y":0,"i":0}}"#,
        ],
        &[
            "selectl",
            r#"{"V":2,"L":{"t":"q","w":80,"h":24,"x":0,"y":0,"i":0}}"#,
        ],
        &[
            "selectl",
            r#"{"V":2,"L":{"t":"p","w":80,"h":24,"x":0,"y":0,"i":0,"a":1}}"#,
        ],
        &[
            "selectl",
            r#"{"V":2,"L":{"t":"v","w":80,"h":24,"x":0,"y":0}}"#,
        ],
        &[
            "selectl",
            r#"{"V":2,"L":{"t":"p","w":80,"h":24,"x":0,"y":0,"i":0}}"#,
        ],
        &[
            "selectl",
            r#"{"V":2,"L":{"t":"v","w":80,"h":24,"x":0,"y":0,"c":[{"t":"p","w":80,"h":11,"x":0,"y":0,"i":0},{"t":"p","w":80,"h":11,"x":0,"y":12,"i":1}]}}"#,
        ],
        &["selectl", r#"{"V":2,"L":[1,"#],
        &[
            "selectl",
            r#"{"V":2,"L":{"t":"p","w":80,"h":24,"x":0,"y":0,"i":0}} x"#,
        ],
    ]);
}
