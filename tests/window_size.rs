//! The net for window sizes (run 56, ENG-441): which size a window
//! takes from the clients that show it, for each window-size value,
//! aggressive-resize, default-size, ignore-size and the per-window
//! sizes of control clients (refresh-client -C @id:WxH).
//!
//! A case starts a server with a session `main` whose pane runs `cat`,
//! runs its steps (commands from outside, PTY clients of a given size,
//! keys typed in a client, control clients), and then lists every
//! window's size and every client's size and session. `like_3_8` runs
//! the case on 3.8 and on this build and wants the same outcome.
//! Clients are listed by size, not by name, since names differ.

use std::io::Write as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use super::harness::{self, PtyClient, TmuxTestHarness};

const T: Duration = Duration::from_secs(5);

fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// One step of a case.
#[derive(Clone, Copy)]
enum Step<'a> {
    /// A command from outside, its status, output and error kept.
    Run(&'a [&'a str]),
    /// A PTY client of `cols` by `rows` running this command.
    Client(u16, u16, &'a [&'a str]),
    /// Bytes typed in a PTY client (it becomes the latest client).
    Keys(usize, &'a [u8]),
    /// A control client attached to `main` that sends these lines and
    /// stays.
    Control(&'a str),
    Pause(u64),
}

use Step::{Client, Control, Keys, Pause, Run};

const WINDOWS: &str = "#{session_name}:#{window_index} #{window_width}x#{window_height}";

#[expect(
    clippy::too_many_lines,
    reason = "predates the lint; splitting it up is separate work"
)]
fn outcome(bin: &Path, setup: &[&str], steps: &[Step<'_>]) -> Vec<String> {
    let mut h = TmuxTestHarness::with_bin(bin);
    h.new_session()
        .args(["-s", "main", "-x", "80", "-y", "24", "exec cat"])
        .run()
        .assert_success();
    h.wait_ready(T);
    h.cmd()
        .args(["set", "-g", "default-command", "exec cat"])
        .run()
        .assert_success();
    for line in setup {
        let args: Vec<&str> = line.split(' ').collect();
        h.cmd().args(&args).run().assert_success();
    }
    let socket = h.socket_path().to_string();
    let mut clients: Vec<PtyClient> = Vec::new();
    let mut controls: Vec<Child> = Vec::new();
    let mut seen = Vec::new();
    for step in steps {
        match *step {
            Run(args) => {
                let r = h.cmd().args(args.iter().copied()).run();
                seen.push(format!(
                    "{} {} [{}] [{}]",
                    args.join(" "),
                    if r.success() { "ok" } else { "failed" },
                    r.stdout_trimmed(),
                    r.stderr_str().replace(&socket, "SOCKET").trim()
                ));
                pause(100);
            }
            Client(cols, rows, args) => {
                let before = h.cmd().args(["list-clients"]).run().stdout_lines().len();
                let (client, _) = PtyClient::spawn_bin(&h, bin, args, cols, rows, &[]);
                clients.push(client);
                let deadline = std::time::Instant::now() + T;
                while h.cmd().args(["list-clients"]).run().stdout_lines().len() <= before {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "client did not attach"
                    );
                    pause(50);
                }
                pause(300);
            }
            Keys(i, keys) => {
                clients[i].write(keys);
                pause(300);
            }
            Control(input) => {
                let mut child = Command::new(bin)
                    .args([
                        "-S",
                        h.socket_path(),
                        "-f/dev/null",
                        "-C",
                        "attach",
                        "-t",
                        "main",
                    ])
                    .env_remove("TMUX")
                    .env_remove("TMUX_PANE")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("spawn a control client");
                let mut stdin = child.stdin.take().expect("stdin");
                stdin.write_all(input.as_bytes()).expect("write");
                // Keep stdin open so the client stays.
                std::mem::forget(stdin);
                controls.push(child);
                pause(500);
            }
            Pause(ms) => pause(ms),
        }
    }
    pause(300);
    let alive = h
        .cmd()
        .args(["list-sessions", "-F", "#{session_name}"])
        .run();
    if !alive.success() {
        seen.push("server gone".to_string());
    } else {
        let windows = h.cmd().args(["list-windows", "-a", "-F", WINDOWS]).run();
        seen.push(format!("windows: {}", windows.stdout_trimmed()));
        let mut listed = h
            .cmd()
            .args([
                "list-clients",
                "-F",
                "#{client_width}x#{client_height} #{session_name}:#{window_index} \
                 control=#{client_control_mode}",
            ])
            .run()
            .stdout_lines();
        listed.sort();
        seen.push(format!("clients: {}", listed.join(", ")));
    }
    for mut child in controls {
        let _ = child.kill();
        let _ = child.wait();
    }
    seen
}

/// Runs the case on 3.8 and on this build, wants the same outcome and
/// returns it.
fn like_3_8(setup: &[&str], steps: &[Step<'_>]) -> Vec<String> {
    let want = outcome(&harness::reference_bin(), setup, steps);
    let got = outcome(&harness::cargo_bin(), setup, steps);
    assert_eq!(got, want);
    got
}

const BIG: (u16, u16) = (100, 30);
const SMALL: (u16, u16) = (70, 20);

/// Two clients of different sizes on `main`, the big one first.
fn two_clients(size: &str) -> Vec<String> {
    like_3_8(
        &[&format!("set -g window-size {size}")],
        &[
            Client(BIG.0, BIG.1, &["attach", "-t", "main"]),
            Client(SMALL.0, SMALL.1, &["attach", "-t", "main"]),
            Run(&[
                "display",
                "-p",
                "-t",
                "main",
                "#{window_width}x#{window_height}",
            ]),
            // The big client types, so it is the latest.
            Keys(0, b"x"),
            Run(&[
                "display",
                "-p",
                "-t",
                "main",
                "#{window_width}x#{window_height}",
            ]),
            Keys(1, b"y"),
        ],
    )
}

#[test]
fn largest_follows_the_bigger_client() {
    let out = two_clients("largest");
    assert!(out[0].contains("[100x29]"), "{out:?}");
}

#[test]
fn smallest_follows_the_smaller_client() {
    let out = two_clients("smallest");
    assert!(out[0].contains("[70x19]"), "{out:?}");
}

#[test]
fn latest_follows_the_last_active_client() {
    let out = two_clients("latest");
    assert!(out[1].contains("[100x29]"), "{out:?}");
}

#[test]
fn manual_keeps_its_size() {
    let out = two_clients("manual");
    assert!(out[0].contains("[80x24]"), "{out:?}");
}

#[test]
fn manual_after_resize_window() {
    like_3_8(
        &["set -g window-size manual"],
        &[
            Client(BIG.0, BIG.1, &["attach", "-t", "main"]),
            Run(&["resize-window", "-t", "main", "-x", "60", "-y", "15"]),
            Client(SMALL.0, SMALL.1, &["attach", "-t", "main"]),
            Run(&["resize-window", "-t", "main", "-A"]),
        ],
    );
}

/// With aggressive-resize only the clients that show the window count.
#[test]
fn aggressive_resize() {
    for size in ["largest", "smallest"] {
        for aggressive in ["on", "off"] {
            like_3_8(
                &[
                    &format!("set -g window-size {size}"),
                    &format!("set -g aggressive-resize {aggressive}"),
                    "neww -d -t main:1",
                ],
                &[
                    Client(BIG.0, BIG.1, &["attach", "-t", "main:0"]),
                    Run(&["new", "-d", "-s", "other", "-t", "main"]),
                    Client(SMALL.0, SMALL.1, &["attach", "-t", "other"]),
                    Run(&["select-window", "-t", "other:1"]),
                ],
            );
        }
    }
}

/// A new session and window take their size from the clients, or
/// default-size when none counts.
#[test]
fn new_sessions_and_windows() {
    for size in ["largest", "smallest", "latest", "manual"] {
        like_3_8(
            &[
                &format!("set -g window-size {size}"),
                "set -g default-size 50x12",
            ],
            &[
                Run(&["new", "-d", "-s", "alone"]),
                Client(BIG.0, BIG.1, &["attach", "-t", "main"]),
                Client(SMALL.0, SMALL.1, &["attach", "-t", "main"]),
                Run(&["neww", "-d", "-t", "main:5"]),
                Run(&["new", "-d", "-s", "later"]),
                Run(&["neww", "-d", "-t", "alone:5"]),
            ],
        );
    }
}

/// A client with ignore-size counts only when every client has it.
#[test]
fn ignore_size() {
    like_3_8(
        &["set -g window-size smallest"],
        &[
            Client(BIG.0, BIG.1, &["attach", "-t", "main"]),
            Client(
                SMALL.0,
                SMALL.1,
                &["attach", "-t", "main", "-f", "ignore-size"],
            ),
            Run(&[
                "display",
                "-p",
                "-t",
                "main",
                "#{window_width}x#{window_height}",
            ]),
            Run(&["refresh-client", "-f", "ignore-size"]),
        ],
    );
}

/// A control client's size, and its size for one window.
#[test]
fn control_client_sizes() {
    for size in ["largest", "smallest"] {
        like_3_8(
            &[&format!("set -g window-size {size}"), "neww -d -t main:1"],
            &[
                Client(BIG.0, BIG.1, &["attach", "-t", "main"]),
                Control("refresh-client -C 90x25\n"),
                Pause(300),
                Control("refresh-client -C @1:60x15\n"),
                Run(&["select-window", "-t", "main:1"]),
                // A new session has no window yet when its size is
                // worked out.
                Run(&["new", "-d", "-s", "fresh"]),
            ],
        );
    }
}
