//! The net for the session commands (run 49, F8 part 7): new-session,
//! has-session, kill-session, rename-session, attach-session and
//! switch-client.
//!
//! A case starts a server with session `main` (one window named first,
//! running sleep as every new pane does, automatic-rename off), sets a
//! hook on every event these commands fire that appends the hook's
//! name to `@log`, and runs its steps: commands from outside, clients
//! attached on PTYs with a command of their own (attach or
//! new-session), and keys typed in them. Then it lists the sessions,
//! windows, panes, clients and the log. `like_3_8` runs the case on 3.8
//! and on this build and wants the same.
//!
//! Client names differ between the runs, so `{c0}` in a step stands
//! for the first PTY client's name and names in the outcome become
//! `c0`, `c1` and so on. Nothing here uses -X of attach-session or
//! new-session, or -P of detach-client: those make the client kill its
//! parent, which is the test runner.

use std::path::Path;
use std::time::{Duration, Instant};

use super::harness::{PtyClient, TmuxTestHarness, cargo_bin, reference_bin, strip_ansi_escapes};

/// The events whose hooks record themselves. 3.8 has after hooks only
/// for new-session and rename-session among these commands.
const HOOKS: &[&str] = &[
    "after-new-session",
    "after-rename-session",
    "session-created",
    "session-closed",
    "session-renamed",
    "session-window-changed",
    "session-added-to-group",
    "session-removed-from-group",
    "client-attached",
    "client-detached",
    "client-session-changed",
];

const SESSIONS: &str = "#{session_name} #{session_id} current=#{window_index} \
     windows=#{session_windows} group=#{session_group} \
     attached=#{session_attached} path=#{session_path} \
     size=#{default-size}";

const WINDOWS: &str = "#{session_name}:#{window_index} #{window_id} \
     name=#{window_name} active=#{window_active} last=#{window_last_flag} \
     panes=#{window_panes} zoomed=#{window_zoomed_flag} \
     #{window_width}x#{window_height}";

const PANES: &str = "#{session_name}:#{window_index}.#{pane_index} #{pane_id} \
     active=#{pane_active} start=#{pane_start_command} \
     path=#{pane_start_path}";

const CLIENTS: &str = "#{client_name} session=#{client_session} \
     last=#{client_last_session} table=#{client_key_table} \
     ro=#{client_readonly} flags=#{client_flags}";

/// One step of a case.
#[derive(Clone, Copy)]
enum Step<'a> {
    /// A command from outside, its status, output and error kept.
    Run(&'a [&'a str]),
    /// A client on a PTY running this command. Kept is whether it
    /// attached or what it printed when it exited.
    Client(&'a [&'a str]),
    /// Bytes typed in a PTY client.
    Keys(usize, &'a [u8]),
    Pause(u64),
}

use Step::{Client, Keys, Pause, Run};

/// Replaces client names with c0, c1 and so on.
fn normalise(text: &str, names: &[String]) -> String {
    let mut out = text.to_string();
    // Longer names first, so /dev/pts/1 does not eat /dev/pts/10.
    let mut order: Vec<usize> = (0..names.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(names[i].len()));
    for i in order {
        out = out.replace(names[i].as_str(), &format!("c{i}"));
    }
    out
}

fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// The names of the clients the server lists.
fn client_names(h: &TmuxTestHarness) -> Vec<String> {
    h.cmd()
        .args(["list-clients", "-F", "#{client_name}"])
        .run()
        .stdout_lines()
}

/// Runs `steps` on a server and clients of `bin`.
#[expect(clippy::literal_string_with_formatting_args)]
#[expect(
    clippy::too_many_lines,
    reason = "predates the lint; splitting it up is separate work"
)]
fn outcome(bin: &Path, steps: &[Step<'_>]) -> Vec<String> {
    let mut h = TmuxTestHarness::with_bin(bin);
    h.new_session()
        .args(["-s", "main", "-x", "80", "-y", "24", "sleep 1000"])
        .run()
        .assert_success();
    h.wait_ready(Duration::from_secs(5));
    let set = |h: &TmuxTestHarness, args: &[&str]| {
        h.cmd().args(args.iter().copied()).run().assert_success();
    };
    set(&h, &["set", "-g", "default-command", "sleep 1000"]);
    set(&h, &["set", "-gw", "automatic-rename", "off"]);
    set(&h, &["rename-window", "-t", "main:0", "first"]);
    set(&h, &["set", "-g", "@log", ""]);
    for hook in HOOKS {
        set(&h, &["set-hook", "-g", hook, "set -gaF @log '#{hook} '"]);
    }
    let socket = h.socket_path().to_string();
    let mut names: Vec<String> = Vec::new();
    let mut clients: Vec<PtyClient> = Vec::new();
    let mut seen = Vec::new();
    for step in steps {
        match *step {
            Run(args) => {
                let args: Vec<String> = args
                    .iter()
                    .map(|a| {
                        let mut a = (*a).to_string();
                        for (i, name) in names.iter().enumerate() {
                            a = a.replace(&format!("{{c{i}}}"), name);
                        }
                        a
                    })
                    .collect();
                let r = h.cmd().args(&args).run();
                seen.push(normalise(
                    &format!(
                        "{} {} [{}] [{}]",
                        args.join(" "),
                        if r.success() { "ok" } else { "failed" },
                        String::from_utf8_lossy(&r.output.stdout).trim_end(),
                        String::from_utf8_lossy(&r.output.stderr)
                            .replace(&socket, "SOCKET")
                            .trim_end()
                    ),
                    &names,
                ));
                // Hooks are queued: let them run before the next step.
                pause(100);
            }
            Client(args) => {
                let before = client_names(&h);
                let (mut client, first) = PtyClient::spawn_bin(&h, bin, args, 80, 24, &[]);
                let deadline = Instant::now() + Duration::from_secs(3);
                let mut what = String::new();
                loop {
                    if !client.is_alive() {
                        let mut out = first.clone();
                        out.extend(client.read_raw());
                        what = format!(
                            "exited [{}]",
                            strip_ansi_escapes(&out).trim().replace(&socket, "SOCKET")
                        );
                        break;
                    }
                    if client_names(&h).iter().any(|n| !before.contains(n)) {
                        what = "attached".to_string();
                        break;
                    }
                    if Instant::now() >= deadline {
                        break;
                    }
                    pause(50);
                }
                if what.is_empty() {
                    what = "neither attached nor exited".to_string();
                }
                for name in client_names(&h) {
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
                seen.push(format!("{} {what}", args.join(" ")));
                clients.push(client);
                pause(200);
            }
            Keys(i, keys) => {
                clients[i].write(keys);
                pause(300);
            }
            Pause(ms) => pause(ms),
        }
    }
    pause(300);
    let alive = h.cmd().args(["list-sessions", "-F", "x"]).run();
    if !alive.success() {
        seen.push(format!(
            "no sessions [{}]",
            alive.stderr_str().replace(&socket, "SOCKET").trim()
        ));
        return seen;
    }
    let ask = |args: &[&str]| {
        normalise(
            &String::from_utf8_lossy(&h.cmd().args(args.iter().copied()).run().output.stdout),
            &names,
        )
    };
    seen.push(ask(&["list-sessions", "-F", SESSIONS]));
    seen.push(ask(&["list-windows", "-a", "-F", WINDOWS]));
    seen.push(ask(&["list-panes", "-a", "-F", PANES]));
    seen.push(ask(&["list-clients", "-F", CLIENTS]));
    seen.push(ask(&["show", "-gv", "@log"]));
    seen
}

/// Runs `steps` on 3.8 and this build, wants the same outcome and
/// returns it.
fn like_3_8(steps: &[Step<'_>]) -> Vec<String> {
    let want = outcome(&reference_bin(), steps);
    let got = outcome(&cargo_bin(), steps);
    let mut diff = String::new();
    for i in 0..got.len().max(want.len()) {
        let g = got.get(i).map_or("(nothing)", String::as_str);
        let w = want.get(i).map_or("(nothing)", String::as_str);
        if g != w {
            diff.push_str(&format!(
                "[{i}]\n  3.8:  {}\n  this: {}\n",
                w.trim_end().replace('\n', "\n        "),
                g.trim_end().replace('\n', "\n        ")
            ));
        }
    }
    if std::env::var_os("TMUX_NET_SHOW").is_some() {
        eprintln!("{}", got.join("\n"));
    }
    assert!(diff.is_empty(), "differs from 3.8:\n{diff}");
    got
}

/// F1 as a terminal with TERM=screen sends it.
const F1: &[u8] = b"\x1bOP";
/// F2 as a terminal with TERM=screen sends it.
const F2: &[u8] = b"\x1bOQ";

// new-session and has-session

#[test]
fn new_session_names_like_3_8() {
    let out = like_3_8(&[
        Run(&["new", "-d", "-s", "two"]),
        Run(&["new", "-d"]),
        Run(&["new", "-d", "-s", "two"]),
        Run(&["new", "-d", "-s", ""]),
        Run(&["new", "-d", "-s", "a:b.c"]),
        Run(&["new", "-d", "-s", "a\u{1}b"]),
        Run(&["new", "-d", "-s", "tab\there"]),
        Run(&["new", "-d", "-s", "#{=2:host}x"]),
        Run(&["new", "-d", "-s", "win", "-n", "w#{session_name}"]),
        Run(&["new", "-d", "-s", "badwin", "-n", "a\u{1}b"]),
        Run(&["new", "-d", "-s", "a\u{1}b", "-n", "a\u{1}b"]),
        Run(&["new", "-d", "-s", "emptywin", "-n", ""]),
    ]);
    assert!(out[0].contains("ok"), "{}", out[0]);
}

#[test]
fn new_session_command_and_environment_like_3_8() {
    like_3_8(&[
        Run(&["new", "-d", "-s", "cwd", "-c", "/tmp"]),
        Run(&["new", "-d", "-s", "env", "-e", "FOO=bar", "-e", "BAZ=1"]),
        Run(&["show-environment", "-t", "env", "FOO"]),
        Run(&["new", "-d", "-s", "args", "sleep", "999"]),
        Run(&["new", "-d", "-s", "one", "sleep 998"]),
        Run(&["new", "-d", "-s", "empty", ""]),
        // The empty command exits at once and its session closes. Wait
        // for that, so session-closed comes before the next session in
        // the log rather than whenever the pane's process happens to end.
        Pause(300),
        Run(&["new", "-d", "-s", "nodir", "-c", "/nonexistent"]),
        Run(&["new", "-d", "-s", "fmt", "-c", "#{session_path}"]),
    ]);
}

#[test]
fn new_session_sizes_like_3_8() {
    like_3_8(&[
        Run(&["new", "-d", "-s", "big", "-x", "100", "-y", "30"]),
        Run(&["new", "-d", "-s", "wide", "-x", "120"]),
        Run(&["new", "-d", "-s", "dash", "-x", "-", "-y", "-"]),
        Run(&["set", "-g", "default-size", "90x40"]),
        Run(&["new", "-d", "-s", "dflt"]),
        Run(&["new", "-d", "-s", "dfltx", "-x", "50"]),
        Run(&["set", "-g", "default-size", "bad"]),
        Run(&["new", "-d", "-s", "baddflt"]),
    ]);
}

#[test]
fn new_session_size_errors_like_3_8() {
    like_3_8(&[
        Run(&["new", "-d", "-s", "zero", "-x", "0"]),
        Run(&["new", "-d", "-s", "word", "-x", "abc"]),
        Run(&["new", "-d", "-s", "huge", "-y", "70000"]),
        Run(&["new", "-d", "-s", "neg", "-y", "-1"]),
    ]);
}

#[test]
fn new_session_prints_like_3_8() {
    let out = like_3_8(&[
        Run(&["new", "-d", "-P", "-s", "p"]),
        Run(&[
            "new",
            "-d",
            "-P",
            "-F",
            "#{session_name} #{window_name} #{pane_index}",
            "-s",
            "q",
        ]),
        Run(&["new", "-d", "-P"]),
    ]);
    assert!(out[0].contains("ok [p:]"), "{}", out[0]);
}

#[test]
fn new_session_groups_like_3_8() {
    like_3_8(&[
        Run(&["neww", "-d", "-t", "main:3", "-n", "three"]),
        Run(&["new", "-d", "-s", "g1", "-t", "main"]),
        Run(&["new", "-d", "-s", "g2", "-t", "g1"]),
        Run(&["new", "-d", "-t", "main"]),
        Run(&["new", "-d", "-s", "n1", "-t", "grp"]),
        Run(&["new", "-d", "-s", "n2", "-t", "grp"]),
        Run(&["new", "-d", "-s", "n3", "-t", "a\u{1}b"]),
        Run(&["new", "-d", "-s", "n4", "-t", "x.y"]),
        Run(&["new", "-d", "-t", "main", "-n", "w"]),
        Run(&["new", "-d", "-t", "main", "sleep 1"]),
        Run(&["new", "-d", "-s", "g1", "-t", "main"]),
    ]);
}

#[test]
fn new_session_attach_or_create_like_3_8() {
    like_3_8(&[
        Run(&["new", "-d", "-A", "-s", "main"]),
        Run(&["new", "-d", "-A", "-s", "fresh"]),
        Run(&["new", "-d", "-A"]),
        Run(&["new", "-A", "-s", "main"]),
        Run(&["new", "-s", "outside"]),
    ]);
}

#[test]
fn new_session_attach_with_a_directory_like_3_8() {
    like_3_8(&[
        Client(&["new", "-A", "-s", "main", "-c", "/tmp"]),
        Run(&["display", "-p", "-t", "main", "#{session_path}"]),
        Client(&["new", "-A", "-s", "main", "-c", "#{session_name}-dir"]),
        Client(&["new", "-A", "-s", "fresh", "-c", "/tmp"]),
    ]);
}

#[test]
fn has_session_like_3_8() {
    like_3_8(&[
        Run(&["has", "-t", "main"]),
        Run(&["has", "-t", "nosuch"]),
        Run(&["has", "-t", "ma"]),
        Run(&["has", "-t", "=ma"]),
        Run(&["has"]),
        Run(&["has-session", "-t", "main:0"]),
    ]);
}

#[test]
fn new_session_from_a_client_like_3_8() {
    like_3_8(&[
        Client(&["new", "-s", "x"]),
        Client(&["new", "-A", "-s", "x"]),
        Client(&["new", "-A", "-s", "y", "-n", "why"]),
        Run(&["bind", "-n", "F1", "new", "-s", "inner"]),
        Run(&["bind", "-n", "F2", "new", "-d", "-s", "quiet"]),
        Keys(0, F1),
        Keys(1, F2),
        Pause(300),
    ]);
}

#[test]
fn new_session_detaches_others_like_3_8() {
    like_3_8(&[
        Client(&["attach", "-t", "main"]),
        Client(&["new", "-s", "x"]),
        Client(&["new", "-A", "-D", "-s", "main"]),
        Client(&["new", "-A", "-s", "x", "-f", "read-only,ignore-size"]),
        Client(&["new", "-s", "z", "-f", "no-output"]),
    ]);
}

// kill-session

#[test]
fn kill_session_like_3_8() {
    like_3_8(&[
        Run(&["new", "-d", "-s", "a"]),
        Run(&["new", "-d", "-s", "b"]),
        Run(&["new", "-d", "-s", "c"]),
        Run(&["kill-session", "-t", "b"]),
        Run(&["kill-session", "-t", "nosuch"]),
        Run(&["kill-session", "-C", "-t", "a"]),
        Run(&["kill-session", "-a", "-t", "a"]),
        Run(&["kill-session", "-a", "-t", "a"]),
    ]);
}

#[test]
fn kill_session_with_clients_like_3_8() {
    like_3_8(&[
        Run(&["new", "-d", "-s", "other"]),
        Client(&["attach", "-t", "main"]),
        Client(&["attach", "-t", "other"]),
        Run(&["kill-session", "-t", "main"]),
        Pause(300),
    ]);
}

#[test]
fn kill_session_in_a_group_like_3_8() {
    like_3_8(&[
        Run(&["neww", "-d", "-n", "one"]),
        Run(&["new", "-d", "-s", "g1", "-t", "main"]),
        Run(&["new", "-d", "-s", "g2", "-t", "main"]),
        Run(&["new", "-d", "-s", "alone"]),
        Run(&["kill-session", "-t", "g1"]),
        Run(&["kill-session", "-a", "-t", "g2"]),
    ]);
}

#[test]
fn kill_session_group_like_3_8() {
    like_3_8(&[
        Run(&["neww", "-d", "-n", "one"]),
        Run(&["new", "-d", "-s", "g1", "-t", "main"]),
        Run(&["new", "-d", "-s", "g2", "-t", "main"]),
        Run(&["new", "-d", "-s", "alone"]),
        Run(&["new", "-d", "-s", "other"]),
        Run(&["kill-session", "-g", "-t", "alone"]),
        Run(&["kill-session", "-g", "-C", "-t", "g1"]),
        Run(&["kill-session", "-g", "-t", "g1"]),
        Run(&["list-sessions", "-F", "#{session_name}"]),
    ]);
}

#[test]
fn kill_session_group_with_a_like_3_8() {
    like_3_8(&[
        Run(&["new", "-d", "-s", "g1", "-t", "main"]),
        Run(&["new", "-d", "-s", "other"]),
        Run(&["kill-session", "-a", "-g", "-t", "g1"]),
    ]);
}

#[test]
fn kill_session_filter_like_3_8() {
    like_3_8(&[
        Run(&["new", "-d", "-s", "a"]),
        Run(&["new", "-d", "-s", "b"]),
        Run(&["new", "-d", "-s", "c", "-t", "a"]),
        Run(&["new", "-d", "-s", "keep"]),
        Run(&["kill-session", "-f", "1", "-t", "keep"]),
        Run(&["kill-session", "-a", "-C", "-f", "1", "-t", "keep"]),
        Run(&["kill-session", "-g", "-f", "1", "-t", "a"]),
        Run(&["kill-session", "-a", "-f", "0", "-t", "keep"]),
        Run(&[
            "kill-session",
            "-a",
            "-f",
            "#{m:[ab],#{session_name}}",
            "-t",
            "keep",
        ]),
        Run(&["kill-session", "-a", "-f", "#{session_group}", "-t", "keep"]),
    ]);
}

#[test]
fn kill_session_clears_alerts_like_3_8() {
    like_3_8(&[
        Run(&[
            "neww",
            "-d",
            "-n",
            "loud",
            "sh -c 'sleep 0.3; printf \"\\a\"; exec sleep 1000'",
        ]),
        Pause(800),
        Run(&[
            "list-windows",
            "-F",
            "#{window_index} #{window_flags} #{window_bell_flag}",
        ]),
        Run(&["kill-session", "-C", "-t", "main"]),
        Run(&[
            "list-windows",
            "-F",
            "#{window_index} #{window_flags} #{window_bell_flag}",
        ]),
    ]);
}

// rename-session

#[test]
fn rename_session_like_3_8() {
    like_3_8(&[
        Run(&["new", "-d", "-s", "other"]),
        Run(&["rename", "-t", "main", "renamed"]),
        Run(&["rename", "-t", "renamed", "renamed"]),
        Run(&["rename", "-t", "renamed", "other"]),
        Run(&["rename", "-t", "renamed", "a\u{1}b"]),
        Run(&["rename", "-t", "renamed", "a:b"]),
        Run(&["rename", "-t", "a_b", "#{session_name}2"]),
        Run(&["rename", "-t", "nosuch", "x"]),
        Run(&["rename", "-t", "a_b2", ""]),
    ]);
}

#[test]
fn rename_session_in_a_group_like_3_8() {
    like_3_8(&[
        Run(&["new", "-d", "-s", "g1", "-t", "main"]),
        Run(&["rename", "-t", "main", "lead"]),
        Run(&["rename", "-t", "g1", "follow"]),
        Run(&["new", "-d", "-s", "g2", "-t", "follow"]),
    ]);
}

// attach-session

#[test]
fn attach_session_like_3_8() {
    like_3_8(&[
        Run(&["new", "-d", "-s", "other"]),
        Client(&["attach", "-t", "main"]),
        Client(&["attach"]),
        Client(&["attach"]),
        Run(&["attach", "-t", "main"]),
    ]);
}

#[test]
fn attach_session_to_a_missing_session_like_3_8() {
    like_3_8(&[
        Client(&["attach", "-t", "nosuch"]),
        Client(&["attach", "-t", "mai"]),
        Run(&["new", "-d", "-s", "other"]),
        Client(&["attach", "-t", "oth"]),
    ]);
}

#[test]
fn attach_session_to_a_window_or_pane_like_3_8() {
    like_3_8(&[
        Run(&["neww", "-d", "-n", "one"]),
        Run(&["splitw", "-d", "-t", "main:1"]),
        Run(&["neww", "-d", "-n", "two"]),
        Client(&["attach", "-t", "main:1.1"]),
        Client(&["attach", "-t", "main:2"]),
        Client(&["attach", "-t", "main"]),
        Client(&["attach", "-t", "main:9"]),
    ]);
}

/// Attaching to a pane that a zoom hides: 3.8 unzooms the window when
/// it makes the pane active.
#[test]
fn attach_session_to_a_hidden_pane_like_3_8() {
    like_3_8(&[
        Run(&["splitw", "-d", "-t", "main:0"]),
        Run(&["splitw", "-d", "-t", "main:0"]),
        Run(&["resizep", "-Z", "-t", "main:0.0"]),
        Client(&["attach", "-t", "main:0.2"]),
        Run(&["resizep", "-Z", "-t", "main:0.2"]),
        Client(&["attach", "-t", "main:0.2"]),
    ]);
}

#[test]
fn attach_session_flags_like_3_8() {
    like_3_8(&[
        Client(&["attach", "-t", "main"]),
        Client(&["attach", "-d", "-t", "main"]),
        Client(&["attach", "-c", "/tmp", "-t", "main"]),
        Client(&["attach", "-c", "#{session_name}-dir", "-t", "main"]),
        Client(&["attach", "-r", "-t", "main"]),
        Client(&["attach", "-f", "ignore-size,active-pane", "-t", "main"]),
        Client(&["attach", "-E", "-t", "main"]),
    ]);
}

#[test]
fn attach_session_from_a_client_like_3_8() {
    like_3_8(&[
        Run(&["new", "-d", "-s", "other"]),
        Client(&["attach", "-t", "main"]),
        Client(&["attach", "-t", "other"]),
        Run(&["bind", "-n", "F1", "attach", "-t", "other"]),
        Run(&["bind", "-n", "F2", "attach", "-d", "-t", "main"]),
        Keys(0, F1),
        Keys(1, F2),
    ]);
}

#[test]
fn attach_session_with_no_sessions_like_3_8() {
    like_3_8(&[
        Run(&["set", "-s", "exit-empty", "off"]),
        Run(&["kill-session", "-t", "main"]),
        Client(&["attach"]),
        Run(&["attach"]),
    ]);
}

// switch-client

#[test]
fn switch_client_like_3_8() {
    like_3_8(&[
        Run(&["new", "-d", "-s", "b"]),
        Run(&["new", "-d", "-s", "a"]),
        Client(&["attach", "-t", "main"]),
        Run(&["switchc", "-c", "{c0}", "-t", "a"]),
        Run(&["switchc", "-c", "{c0}", "-t", "nosuch"]),
        Run(&["switchc", "-c", "{c0}", "-l"]),
        Run(&["switchc", "-c", "{c0}", "-n"]),
        Run(&["switchc", "-c", "{c0}", "-n"]),
        Run(&["switchc", "-c", "{c0}", "-p"]),
        Run(&["switchc", "-c", "{c0}", "-n", "-O", "name", "-r"]),
        Run(&["switchc", "-c", "{c0}", "-n", "-O", "bad"]),
        Run(&["switchc", "-t", "b"]),
        Run(&["switchc", "-c", "nosuch", "-t", "b"]),
    ]);
}

#[test]
fn switch_client_last_session_like_3_8() {
    like_3_8(&[
        Client(&["attach", "-t", "main"]),
        Run(&["switchc", "-c", "{c0}", "-l"]),
        Run(&["new", "-d", "-s", "b"]),
        Run(&["switchc", "-c", "{c0}", "-t", "b"]),
        Run(&["kill-session", "-t", "main"]),
        Run(&["switchc", "-c", "{c0}", "-l"]),
    ]);
}

#[test]
fn switch_client_to_a_window_or_pane_like_3_8() {
    like_3_8(&[
        Run(&["neww", "-d", "-n", "one"]),
        Run(&["splitw", "-d", "-t", "main:1"]),
        Run(&["splitw", "-d", "-t", "main:1"]),
        Run(&["new", "-d", "-s", "b"]),
        Client(&["attach", "-t", "b"]),
        Run(&["switchc", "-c", "{c0}", "-t", "main:1.2"]),
        Run(&["switchc", "-c", "{c0}", "-t", "main:0"]),
        Run(&["resize-pane", "-Z", "-t", "main:1.0"]),
        Run(&["switchc", "-c", "{c0}", "-t", "main:1.1"]),
        Run(&["resize-pane", "-Z", "-t", "main:1.1"]),
        Run(&["switchc", "-Z", "-c", "{c0}", "-t", "main:1.2"]),
        Run(&["switchc", "-c", "{c0}", "-t", "%0"]),
        Run(&["switchc", "-c", "{c0}", "-t", "main:9"]),
    ]);
}

#[test]
fn switch_client_flags_like_3_8() {
    like_3_8(&[
        Run(&["bind", "-T", "mytable", "x", "display", "hi"]),
        Client(&["attach", "-t", "main"]),
        Run(&["switchc", "-c", "{c0}", "-T", "mytable"]),
        Run(&["switchc", "-c", "{c0}", "-T", "nosuch"]),
        Run(&["switchc", "-c", "{c0}", "-r"]),
        Run(&["switchc", "-c", "{c0}", "-r"]),
        Run(&["new", "-d", "-s", "b"]),
        Run(&["switchc", "-c", "{c0}", "-E", "-t", "b"]),
    ]);
}

#[test]
fn switch_client_from_a_client_like_3_8() {
    like_3_8(&[
        Run(&["new", "-d", "-s", "b"]),
        Client(&["attach", "-t", "main"]),
        Run(&["bind", "-n", "F1", "switchc", "-t", "b"]),
        Run(&["bind", "-n", "F2", "switchc", "-l"]),
        Keys(0, F1),
        Keys(0, F2),
        Keys(0, F1),
    ]);
}

// Which session a command from outside picks (ENG-380).

#[test]
fn a_command_from_outside_picks_a_session_like_3_8() {
    like_3_8(&[
        Run(&["new", "-d", "-s", "b"]),
        Run(&["new", "-d", "-s", "a"]),
        Run(&["new", "-d", "-s", "c", "-t", "b"]),
        Client(&["attach", "-t", "a"]),
        Run(&["display", "-p", "#{session_name}"]),
        Run(&["list-windows", "-F", "#{session_name}:#{window_index}"]),
        Run(&["rename", "renamed"]),
        Run(&["kill-session"]),
        Run(&["display", "-p", "#{session_name}"]),
    ]);
}
