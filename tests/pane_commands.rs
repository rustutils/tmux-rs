//! The net for the pane commands (run 47, F8 part 5): split-window,
//! kill-pane, swap-pane, rotate-window, join-pane, move-pane,
//! break-pane, select-pane, last-pane, resize-pane and respawn-pane.
//! `tests/pane_order.rs` covers the order of panes. This covers the
//! rest: errors, printed output, sizes, titles, marks, input, zoom,
//! respawning, and the hooks and events each command fires.
//!
//! A case starts a server with session `main` (one pane running sleep,
//! as every new pane does), sets a hook on every event these commands
//! fire that appends the hook's name to `@log`, runs its steps one by
//! one from outside, and then lists the panes, the windows and the log.
//! Control mode notifications come from the same events as the hooks.
//! `like_3_8` runs the case on 3.8 and this build and wants the same.

use std::path::Path;
use std::time::Duration;

use super::harness::{TmuxTestHarness, cargo_bin, reference_bin};

/// The events whose hooks record themselves. 3.8 has no after hook
/// for the other pane commands.
const HOOKS: &[&str] = &[
    "after-split-window",
    "after-kill-pane",
    "after-select-pane",
    "after-resize-pane",
    "window-layout-changed",
    "window-pane-changed",
    "pane-exited",
];

const PANES: &str = "#{session_name}:#{window_index}.#{pane_index} #{pane_id} \
     active=#{pane_active} last=#{pane_last} marked=#{pane_marked} \
     input_off=#{pane_input_off} dead=#{pane_dead} title=#{pane_title} \
     start=#{pane_start_command} path=#{pane_start_path} \
     #{pane_left},#{pane_top} #{pane_width}x#{pane_height}";

const WINDOWS: &str = "#{session_name}:#{window_index} #{window_id} \
     active=#{pane_id} zoomed=#{window_zoomed_flag} panes=#{window_panes} \
     #{window_width}x#{window_height}";

/// Runs `steps` on a server of `bin`: each step's status, output and
/// error, then the panes, windows and hooks that fired. A step
/// `["PAUSE", ms]` waits instead.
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
        // ["STDIN", text, command...] runs the command with text on its
        // standard input.
        let r = match step {
            ["STDIN", input, rest @ ..] => h.cmd().args(rest.iter().copied()).stdin(input).run(),
            _ => h.cmd().args(step.iter().copied()).run(),
        };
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
    seen.push(ask(&["list-panes", "-a", "-F", PANES]));
    seen.push(ask(&["list-windows", "-a", "-F", WINDOWS]));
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

// split-window

#[test]
fn split_window_prints_like_3_8() {
    let out = like_3_8(&[
        &["splitw", "-P"],
        &["splitw", "-h", "-P", "-F", "#{pane_id} #{pane_width}"],
        &["splitw", "-d", "-v", "-l", "3"],
        &["splitw", "-d", "-h", "-l", "25%"],
    ]);
    assert!(out[0].contains("ok [main:0.1]"), "{}", out[0]);
}

#[test]
fn split_window_errors_like_3_8() {
    like_3_8(&[
        &["splitw", "-l", "x"],
        &["splitw", "-l", "1000"],
        &["splitw", "-p", "200"],
        &["splitw", "-l", "-5"],
        &["splitw", "-t", "%99"],
        &["splitw", "-d", "-l", "150%"],
        &["splitw", "-d", "-l", "1001%"],
        &["splitw", "-d", "-h", "-l", "120%"],
        &["splitw", "-d", "-l", ""],
        &["splitw", "-d", "-p", ""],
    ]);
}

#[test]
fn split_window_until_there_is_no_space_like_3_8() {
    let mut steps: Vec<&[&str]> = Vec::new();
    for _ in 0..14 {
        steps.push(&["splitw", "-d", "-t", ":0.0"]);
    }
    like_3_8(&steps);
}

#[test]
fn split_window_with_a_command_and_environment_like_3_8() {
    like_3_8(&[
        &["splitw", "-d", "-e", "A=1", "-c", "/tmp", "sleep", "999"],
        &["splitw", "-d", "-I"],
        &["splitw", "-Z", "-d"],
        &["splitw", "-f", "-b", "-d"],
    ]);
}

#[test]
fn split_window_zoomed_like_3_8() {
    like_3_8(&[
        &["splitw"],
        &["resizep", "-Z"],
        &["splitw", "-Z"],
        &["splitw"],
    ]);
}

/// split-window works out the new pane's size before it unzooms, so a
/// percentage is of the zoomed pane, the whole window (3.8).
#[test]
fn split_window_percentage_when_zoomed_like_3_8() {
    like_3_8(&[
        &["splitw"],
        &["resizep", "-Z", "-t", ":0.0"],
        &["splitw", "-t", ":0.0", "-l", "50%"],
        &["resizep", "-Z", "-t", ":0.0"],
        &["splitw", "-t", ":0.0", "-p", "50"],
    ]);
}

/// -l and -p are formats, expanded before the unzoom, so the
/// `pane_height` variable is the zoomed pane's. A trailing % is looked for
/// before the expansion: a format that makes one is invalid (3.8).
#[test]
fn split_window_sizes_as_formats_like_3_8() {
    let out = like_3_8(&[
        &["splitw"],
        &["resizep", "-Z", "-t", ":0.0"],
        &[
            "splitw",
            "-d",
            "-t",
            ":0.0",
            "-l",
            "#{e|/:#{pane_height},3}",
        ],
        &["resizep", "-Z", "-t", ":0.0"],
        &["splitw", "-d", "-t", ":0.0", "-p", "#{e|-:60,30}"],
        &["splitw", "-d", "-h", "-t", ":0.0", "-l", "#{e|+:10,15}%"],
        &["splitw", "-d", "-t", ":0.0", "-l", "10#{l:%}"],
        &["splitw", "-d", "-t", ":0.0", "-l", "#{e|*:3,1000000000}"],
        &[
            "joinp",
            "-d",
            "-h",
            "-s",
            ":0.1",
            "-t",
            ":0.0",
            "-l",
            "#{e|/:#{pane_width},4}",
        ],
    ]);
    let errors = out
        .iter()
        .filter(|l| l.contains("invalid tiled geometry"))
        .count();
    assert_eq!(errors, 2, "{out:#?}");
}

/// A split that fails after the unzoom leaves the window unzoomed, and
/// -I refuses a command (3.8).
#[test]
fn split_window_failures_unzoom_like_3_8() {
    let out = like_3_8(&[
        &["splitw"],
        &["resizep", "-Z"],
        &["splitw", "-l", "bogus"],
        &["resizep", "-Z"],
        &["splitw", "-I", "echo x"],
    ]);
    assert!(
        out.iter()
            .any(|l| l.contains("command cannot be given for empty pane")),
        "{out:?}"
    );
}

// kill-pane

/// split-window and new-pane -s, -S and -R set the new pane's own
/// style and border styles, and -T its title (a format, expanded for
/// the target), firing pane-title-changed. 3.8 takes a style that does
/// not parse as it is.
#[test]
fn split_window_styles_and_title_like_3_8() {
    let out = like_3_8(&[
        &[
            "set-hook",
            "-g",
            "pane-title-changed",
            "set -gaF @log 'title:#{hook_pane} '",
        ],
        &[
            "splitw",
            "-d",
            "-s",
            "bg=red",
            "-S",
            "fg=blue",
            "-R",
            "fg=green",
            "-T",
            "t#{pane_index}",
        ],
        &["show", "-p", "-t", ":0.1"],
        &["splitw", "-dh", "-s", "nonsense", "-T", ""],
        &["show", "-p", "-t", ":0.1"],
        &[
            "newp",
            "-d",
            "-x",
            "20",
            "-y",
            "5",
            "-R",
            "fg=red",
            "-T",
            "float #{session_name}",
        ],
        &["show", "-p", "-t", ":0.3"],
    ]);
    assert!(out[2].contains("window-active-style bg=red"), "{out:?}");
    assert!(
        out.iter().any(|l| l.contains("title=float main")),
        "{out:?}"
    );
}

#[test]
fn kill_pane_like_3_8() {
    like_3_8(&[
        &["splitw"],
        &["splitw"],
        &["killp", "-t", ":0.1"],
        &["killp", "-a", "-t", ":0.0"],
        &["killp", "-t", "%99"],
    ]);
}

#[test]
fn kill_pane_with_a_filter_like_3_8() {
    // The filter is expanded for each pane as the kills before left the
    // window: after pane 2 goes, pane 3 is pane 2 and goes too.
    like_3_8(&[
        &["splitw", "-d"],
        &["splitw", "-d"],
        &["splitw", "-d"],
        &["splitw", "-d"],
        &["killp", "-f", "1"],
        &["killp", "-a", "-t", ":0.0", "-f", "#{==:#{pane_index},2}"],
        &["killp", "-a", "-t", ":0.0", "-f", "#{pane_active}"],
        &["killp", "-a", "-t", ":0.0", "-f", "#{session_name}"],
    ]);
}

#[test]
fn kill_the_last_pane_of_a_window_like_3_8() {
    like_3_8(&[&["neww", "-d"], &["killp", "-t", ":1.0"], &["killp", "-a"]]);
}

#[test]
fn kill_pane_when_zoomed_like_3_8() {
    like_3_8(&[
        &["splitw"],
        &["splitw"],
        &["resizep", "-Z"],
        &["killp", "-a", "-t", ":0.0"],
    ]);
}

// swap-pane and rotate-window

#[test]
fn swap_pane_with_zoom_like_3_8() {
    like_3_8(&[
        &["splitw"],
        &["resizep", "-Z"],
        &["swapp", "-U"],
        &["resizep", "-Z"],
        &["swapp", "-Z", "-D"],
        &["swapp", "-s", ":0.0", "-t", ":0.0"],
    ]);
}

#[test]
fn rotate_window_with_zoom_like_3_8() {
    like_3_8(&[
        &["splitw"],
        &["splitw", "-h"],
        &["resizep", "-Z"],
        &["rotatew"],
        &["rotatew", "-Z", "-D"],
        &["rotatew", "-t", ":9"],
    ]);
}

// join-pane, move-pane and break-pane

#[test]
fn join_pane_errors_like_3_8() {
    like_3_8(&[
        &["splitw"],
        &["joinp", "-s", ":0.0", "-t", ":0.0"],
        &["neww", "-d"],
        &["joinp", "-s", ":1.0", "-t", ":0.0", "-l", "x"],
        &["joinp", "-s", ":1.0", "-t", ":0.0", "-l", ""],
        &["joinp", "-s", ":1.0", "-t", ":0.0", "-l", "500"],
        &["joinp", "-s", ":1.0", "-t", ":0.0", "-p", "50"],
    ]);
}

#[test]
fn join_pane_sizes_like_3_8() {
    like_3_8(&[
        &["neww", "-d"],
        &["neww", "-d"],
        &["joinp", "-h", "-s", ":1.0", "-t", ":0.0", "-l", "30"],
        &["joinp", "-d", "-v", "-s", ":2.0", "-t", ":0.1", "-l", "40%"],
    ]);
}

#[test]
fn join_pane_by_percentage_like_3_8() {
    like_3_8(&[
        &["neww", "-d"],
        &["neww", "-d"],
        &["joinp", "-s", ":1.0", "-t", ":0.0", "-p", "30"],
        &["joinp", "-h", "-s", ":2.0", "-t", ":0.0", "-p", "x"],
        &["joinp", "-h", "-s", ":2.0", "-t", ":0.0", "-p", "101"],
    ]);
}

#[test]
fn join_pane_into_a_zoomed_window_like_3_8() {
    like_3_8(&[
        &["splitw"],
        &["resizep", "-Z"],
        &["neww", "-d"],
        &["joinp", "-s", ":1.0", "-t", ":0.0"],
    ]);
}

#[test]
fn join_pane_until_too_small_like_3_8() {
    let mut steps: Vec<&[&str]> = Vec::new();
    for _ in 0..12 {
        steps.push(&["neww", "-d"]);
        steps.push(&["joinp", "-d", "-s", ":1.0", "-t", ":0.0"]);
    }
    like_3_8(&steps);
}

#[test]
fn move_pane_like_3_8() {
    like_3_8(&[
        &["splitw"],
        &["neww", "-d"],
        &["movep", "-s", ":0.1", "-t", ":1.0"],
        &["movep", "-s", ":1.1", "-t", ":1.0"],
    ]);
}

#[test]
fn break_pane_prints_and_names_like_3_8() {
    let out = like_3_8(&[
        &["splitw"],
        &["splitw"],
        &["breakp", "-P", "-n", "first"],
        &[
            "breakp",
            "-d",
            "-P",
            "-F",
            "#{window_index} #{window_name} #{pane_id}",
            "-s",
            ":0.1",
        ],
        &["breakp", "-s", ":0.0"],
        &["breakp", "-s", ":1.0", "-t", ":2"],
    ]);
    assert!(out[2].contains("ok [main:1.0]"), "{}", out[2]);
}

/// A pane alone in its window moves with the window, and -P prints it
/// (3.8).
#[test]
fn break_pane_alone_prints_like_3_8() {
    let out = like_3_8(&[
        &["neww", "-d"],
        &["breakp", "-P", "-s", ":1.0", "-t", ":4"],
        &[
            "breakp",
            "-d",
            "-P",
            "-F",
            "#{window_index} #{pane_id}",
            "-s",
            ":4.0",
        ],
    ]);
    assert!(out[1].contains("ok [main:4.0]"), "{}", out[1]);
}

#[test]
fn break_pane_to_an_index_like_3_8() {
    like_3_8(&[
        &["splitw"],
        &["splitw"],
        &["breakp", "-d", "-s", ":0.1", "-t", ":5"],
        &["breakp", "-d", "-s", ":0.1", "-t", ":5"],
        &["breakp", "-a", "-d", "-s", ":0.0", "-t", ":0"],
        &["breakp", "-b", "-d", "-s", ":5.0", "-t", ":0"],
    ]);
}

// select-pane and last-pane

#[test]
fn select_pane_titles_marks_and_input_like_3_8() {
    like_3_8(&[
        &["splitw"],
        &["selectp", "-T", "top", "-t", ":0.0"],
        &["selectp", "-m", "-t", ":0.0"],
        &["selectp", "-m", "-t", ":0.1"],
        &["selectp", "-d", "-t", ":0.1"],
        &["selectp", "-e", "-t", ":0.0"],
        &["selectp", "-M"],
        &["selectp", "-d"],
    ]);
}

#[test]
fn select_pane_directions_like_3_8() {
    like_3_8(&[
        &["splitw", "-h"],
        &["splitw", "-v"],
        &["selectp", "-L"],
        &["selectp", "-R"],
        &["selectp", "-U"],
        &["selectp", "-D"],
        &["selectp", "-L"],
        &["selectp", "-L"],
    ]);
}

#[test]
fn select_pane_with_zoom_like_3_8() {
    like_3_8(&[
        &["splitw"],
        &["resizep", "-Z"],
        &["selectp", "-t", ":0.0"],
        &["resizep", "-Z"],
        &["selectp", "-Z", "-t", ":0.1"],
        &["selectp", "-Z", "-L"],
    ]);
}

#[test]
fn select_pane_styles_like_3_8() {
    like_3_8(&[
        &["selectp", "-P", "bg=red"],
        &["selectp", "-P", "nonsense"],
        &["selectp", "-g"],
    ]);
}

#[test]
fn last_pane_like_3_8() {
    like_3_8(&[
        &["lastp"],
        &["splitw"],
        &["lastp"],
        &["lastp", "-d"],
        &["lastp", "-e"],
        &["resizep", "-Z"],
        &["lastp", "-Z"],
        &["neww", "-d"],
        &["lastp", "-t", ":1"],
    ]);
}

// resize-pane

#[test]
fn resize_pane_like_3_8() {
    like_3_8(&[
        &["splitw"],
        &["splitw", "-h"],
        &["resizep", "-x", "30"],
        &["resizep", "-y", "8"],
        &["resizep", "-L", "3"],
        &["resizep", "-R"],
        &["resizep", "-U", "2"],
        &["resizep", "-D", "4"],
        &["resizep", "-x", "50%"],
        &["resizep", "-y", "25%"],
    ]);
}

#[test]
fn resize_pane_errors_like_3_8() {
    like_3_8(&[
        &["splitw"],
        &["resizep", "-x", "x"],
        &["resizep", "-y", "-3"],
        &["resizep", "-L", "x"],
        &["resizep", "-x", "200%"],
        &["resizep", "-D", "0"],
    ]);
}

#[test]
fn resize_pane_zoom_and_trim_like_3_8() {
    like_3_8(&[
        &["splitw"],
        &["resizep", "-Z"],
        &["resizep", "-Z"],
        &["resizep", "-T"],
        &["resizep", "-Z", "-t", ":0.0"],
    ]);
}

/// Cells of one line under a pane status line keep their line (3.8),
/// and resizing past what the panes can give stops.
/// Steps that walk from pane to pane in every direction with
/// pane-border-status `status`, printing the active pane after each
/// move and the panes {up-of} and the rest name.
fn walk_steps(status: &'static str) -> Vec<Vec<&'static str>> {
    let mut steps: Vec<Vec<&str>> = vec![
        vec!["set", "-g", "pane-border-status", status],
        // A tall pane on the left, three on the right, the middle one
        // split again, so neighbours differ in size and wrap around.
        // Panes made with -d were never active, so they tie.
        vec!["splitw", "-h", "-t", ":0.0"],
        vec!["splitw", "-v", "-t", ":0.1"],
        vec!["splitw", "-d", "-v", "-t", ":0.1"],
        vec!["splitw", "-d", "-h", "-t", ":0.2"],
        vec!["selectp", "-t", ":0.0"],
    ];
    for d in [
        "-R", "-D", "-D", "-L", "-R", "-D", "-U", "-U", "-L", "-L", "-U", "-R", "-R", "-D",
    ] {
        steps.push(vec!["selectp", d]);
        steps.push(vec!["display", "-p", "#{pane_id}"]);
    }
    for t in ["{up-of}", "{down-of}", "{left-of}", "{right-of}"] {
        steps.push(vec!["display", "-p", "-t", t, "#{pane_id}"]);
    }
    // The same while zoomed: select-pane unzooms for the move.
    steps.push(vec!["resizep", "-Z"]);
    steps.push(vec!["selectp", "-L"]);
    steps.push(vec!["selectp", "-U"]);
    steps
}

#[test]
fn select_pane_in_each_direction_like_3_8() {
    for status in ["off", "top", "bottom"] {
        let steps = walk_steps(status);
        let steps: Vec<&[&str]> = steps.iter().map(Vec::as_slice).collect();
        like_3_8(&steps);
    }
}

#[test]
fn resize_pane_with_a_status_line_in_a_small_window_like_3_8() {
    like_3_8(&[
        &["set", "-g", "window-size", "manual"],
        &["set", "-g", "pane-border-status", "top"],
        &["splitw"],
        &["splitw", "-h"],
        &["resizep", "-U", "100"],
        &["resizep", "-D", "100"],
        &["resizew", "-y", "3"],
        &["selectl", "tiled"],
        &["resizep", "-t", ":0.0", "-U", "5"],
    ]);
}

// respawn-pane

#[test]
fn respawn_pane_like_3_8() {
    like_3_8(&[
        &["respawnp"],
        &["respawnp", "-k", "-c", "/tmp", "-e", "B=2", "sleep", "998"],
        &["set", "-g", "remain-on-exit", "on"],
        &["splitw", "-d", "true"],
        &["PAUSE", "500"],
        &["respawnp", "-t", ":0.1", "sleep", "997"],
        &["respawnp", "-t", "%99"],
    ]);
}

#[test]
fn respawn_pane_empty_like_3_8() {
    // respawn-pane -k -E over a running program closes the pane (see
    // below), so the pane is dead first.
    like_3_8(&[
        &["respawnp", "-E"],
        &["set", "-g", "remain-on-exit", "on"],
        &["splitw", "-d", "printf before"],
        &["PAUSE", "500"],
        &["respawnp", "-E", "-t", ":0.1", "sleep", "995"],
        &["capturep", "-p", "-t", ":0.1"],
        &[
            "display",
            "-p",
            "-t",
            ":0.1",
            "#{pane_dead} #{pane_current_command}",
        ],
        &["respawnp", "-t", ":0.1", "sleep", "994"],
        &[
            "respawnp",
            "-k",
            "-t",
            ":0.1",
            "printf respawned; sleep 993",
        ],
        &["PAUSE", "300"],
        &["capturep", "-p", "-t", ":0.1"],
    ]);
}

#[test]
fn respawn_pane_empty_over_a_running_program_like_3_8() {
    // The killed program's exit closes the pane that was made empty,
    // in 3.8 too (upstream report). Another session keeps the server.
    like_3_8(&[
        &["new", "-d", "-s", "keep"],
        &["splitw", "-d", "-t", "main"],
        &["respawnp", "-k", "-E", "-t", "main:0.0"],
        &["PAUSE", "500"],
    ]);
}

#[test]
fn respawn_a_dead_pane_like_3_8() {
    like_3_8(&[
        &["set", "-g", "remain-on-exit", "on"],
        &["splitw", "-d", "sh", "-c", "exit 3"],
        &["PAUSE", "500"],
        &["respawnp", "-t", ":0.1"],
        &["PAUSE", "500"],
    ]);
}

#[test]
fn resize_pane_directions_with_values_like_3_8() {
    like_3_8(&[
        &["splitw"],
        &["splitw", "-h"],
        &["resizep"],
        &["resizep", "-D3", "-R2"],
        &["resizep", "-U", "-L", "4"],
        &["resizep", "-L-2"],
        &["resizep", "-U-2147483648"],
        &["resizep", "-R", "--", "-1"],
        &["resizep", "-D99999999999"],
        &["resizep", "-x", "10001"],
    ]);
}

#[test]
fn split_window_reads_input_into_the_pane_like_3_8() {
    let out = like_3_8(&[
        &[
            "STDIN",
            "one\ntwo\n",
            "splitw",
            "-I",
            "-P",
            "-F",
            "#{pane_id}",
        ],
        &["PAUSE", "300"],
        &["capturep", "-p", "-t", ":0.1"],
        &["STDIN", "three\n", "splitw", "-d", "-I"],
        &["PAUSE", "300"],
        &["capturep", "-p", "-t", ":0.2"],
    ]);
    // PAUSE steps leave no entry.
    assert!(out[1].contains("one\ntwo"), "{}", out[1]);
}
