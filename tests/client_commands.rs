//! The net for the commands that reach clients, messages and keys
//! (run 43, F8 part 4): detach-client, suspend-client, kill-server,
//! start-server, the lock commands, display-message, send-keys,
//! send-prefix and refresh-client.
//!
//! A case starts a server with a session `main` whose pane runs `cat`
//! (so keys show up as text, never a shell), attaches PTY clients, runs
//! its steps, and then looks at the server: each step's result, the
//! clients, the pane's text, the formats the case asks and the status
//! messages in the message log. `like_3_8` runs the case on 3.8 and on
//! this build and wants the same outcome. Client names differ between
//! the two runs, so `{c0}` in a step stands for the first PTY client's
//! name and names in the outcome become `c0`, `c1` and so on.

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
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
    /// As Run, with this on the command's stdin.
    Stdin(&'a [&'a str], &'a str),
    /// Lines sent by a control client attached to `main` (with
    /// `attach -r` when the flag is set), the replies it printed kept
    /// without numbers.
    Control(&'a str, bool),
    /// Bytes typed in a PTY client.
    Keys(usize, &'a [u8]),
    Pause(u64),
}

/// A case: how the PTY clients attach, the steps, and the formats to
/// ask of the pane at the end.
struct Case<'a> {
    clients: &'a [&'a [&'a str]],
    steps: &'a [Step<'a>],
    ask: &'a [&'a str],
}

/// Replaces client names with c0, c1 and so on, and control clients'
/// names (client-PID) with `client`. Longer names go first, because one
/// name can start another (/dev/pts/10 and /dev/pts/102).
fn normalise(text: &str, names: &[String]) -> String {
    let mut out = text.to_string();
    let mut order: Vec<usize> = (0..names.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(names[i].len()));
    for i in order {
        out = out.replace(names[i].as_str(), &format!("c{i}"));
    }
    let mut result = String::new();
    let mut rest = out.as_str();
    while let Some(at) = rest.find("client-") {
        result.push_str(&rest[..at]);
        result.push_str("client");
        rest = rest[at + 7..].trim_start_matches(|c: char| c.is_ascii_digit());
    }
    result.push_str(rest);
    result
}

/// What a control client printed: plain lines, %message and %error,
/// the numbers of %error taken out.
fn control_replies(out: &str) -> String {
    out.lines()
        .filter_map(|l| {
            if l.starts_with("%error") {
                Some("%error".to_string())
            } else if !l.starts_with('%') || l.starts_with("%message") {
                Some(l.to_string())
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
        .join("\\n")
}

/// Runs `case` on a server and client of `bin`.
#[expect(
    clippy::too_many_lines,
    reason = "predates the lint; splitting it up is separate work"
)]
fn outcome(bin: &Path, case: &Case<'_>) -> Vec<String> {
    let mut h = TmuxTestHarness::with_bin(bin);
    h.new_session()
        .args(["-s", "main", "-x", "80", "-y", "24", "exec cat"])
        .run()
        .assert_success();
    h.wait_ready(T);
    let mut clients = Vec::new();
    for (i, args) in case.clients.iter().enumerate() {
        let (client, _) = PtyClient::spawn_bin(&h, bin, args, 80, 24, &[]);
        clients.push(client);
        let deadline = std::time::Instant::now() + T;
        while h
            .cmd()
            .args(["list-clients", "-F", "x"])
            .run()
            .stdout_lines()
            .len()
            <= i
        {
            assert!(
                std::time::Instant::now() < deadline,
                "client {i} did not attach"
            );
            pause(50);
        }
    }
    let names: Vec<String> = h
        .cmd()
        .args(["list-clients", "-F", "#{client_name}"])
        .run()
        .stdout_lines();
    let fill = |arg: &str| {
        let mut arg = arg.to_string();
        for (i, name) in names.iter().enumerate() {
            arg = arg.replace(&format!("{{c{i}}}"), name);
        }
        arg
    };
    let mut seen = Vec::new();
    for step in case.steps {
        match *step {
            Step::Run(args) | Step::Stdin(args, _) => {
                let args: Vec<String> = args.iter().map(|a| fill(a)).collect();
                let mut b = h.cmd().args(&args);
                if let Step::Stdin(_, input) = *step {
                    b = b.stdin(input);
                }
                let r = b.run();
                seen.push(normalise(
                    &format!(
                        "{} [{}] [{}]",
                        if r.success() { "ok" } else { "failed" },
                        r.stdout_trimmed(),
                        r.stderr_str().trim()
                    ),
                    &names,
                ));
                pause(100);
            }
            Step::Control(input, read_only) => {
                let mut args = vec![
                    "-S",
                    h.socket_path(),
                    "-f/dev/null",
                    "-C",
                    "attach",
                    "-t",
                    "main",
                ];
                if read_only {
                    args.push("-r");
                }
                let mut child = Command::new(bin)
                    .args(&args)
                    .env_remove("TMUX")
                    .env_remove("TMUX_PANE")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("spawn a control client");
                let mut stdin = child.stdin.take().expect("stdin");
                stdin.write_all(fill(input).as_bytes()).expect("write");
                pause(500);
                drop(stdin);
                let out = child.wait_with_output().expect("wait");
                seen.push(normalise(
                    &control_replies(&String::from_utf8_lossy(&out.stdout)),
                    &names,
                ));
            }
            Step::Keys(i, keys) => {
                clients[i].write(keys);
                pause(300);
            }
            Step::Pause(ms) => pause(ms),
        }
    }
    pause(200);
    let alive = h
        .cmd()
        .args(["list-sessions", "-F", "#{session_name}"])
        .run();
    if !alive.success() {
        seen.push("server gone".to_string());
        return seen;
    }
    let listed = h
        .cmd()
        .args([
            "list-clients",
            "-F",
            "#{client_name} #{session_name} ro=#{client_readonly} #{client_flags}",
        ])
        .run();
    seen.push(format!(
        "clients: {}",
        normalise(&listed.stdout_trimmed(), &names)
    ));
    seen.push(format!(
        "pane: {}",
        h.cmd()
            .args(["capture-pane", "-p", "-t", "main:0.0"])
            .run()
            .stdout_trimmed()
    ));
    for format in case.ask {
        seen.push(format!(
            "{format} = {}",
            normalise(
                &h.cmd()
                    .args(["display-message", "-p", "-t", "main:0.0", format])
                    .run()
                    .stdout_trimmed(),
                &names
            )
        ));
    }
    let messages = h.cmd().args(["show-messages"]).run().stdout_str();
    for line in messages.lines().filter(|l| l.contains("message: ")) {
        let text = line.split_once(": ").map_or(line, |(_, t)| t);
        seen.push(format!("log: {}", normalise(text, &names)));
    }
    seen
}

/// Runs `case` on 3.8 and on this build, wants the same outcome and
/// returns it.
fn like_3_8(case: &Case<'_>) -> Vec<String> {
    let want = outcome(&harness::reference_bin(), case);
    let got = outcome(&harness::cargo_bin(), case);
    assert_eq!(got, want);
    got
}

const ONE: &[&[&str]] = &[&["attach", "-t", "main"]];
const TWO: &[&[&str]] = &[&["attach", "-t", "main"], &["attach", "-t", "main"]];

// detach-client and suspend-client.

#[test]
fn detach_client_like_3_8() {
    let out = like_3_8(&Case {
        clients: ONE,
        steps: &[Step::Run(&["detach-client", "-t", "{c0}"])],
        ask: &[],
    });
    assert_eq!(out[1], "clients: ", "{out:?}");
}

#[test]
fn detach_client_all_but_one_like_3_8() {
    let out = like_3_8(&Case {
        clients: TWO,
        steps: &[Step::Run(&["detach-client", "-a", "-t", "{c1}"])],
        ask: &[],
    });
    assert!(out[1].starts_with("clients: c1 main"), "{out:?}");
}

#[test]
fn detach_client_session_like_3_8() {
    let out = like_3_8(&Case {
        clients: TWO,
        steps: &[Step::Run(&["detach-client", "-s", "main"])],
        ask: &[],
    });
    assert_eq!(out[1], "clients: ", "{out:?}");
}

// detach-client -P is left out: the client sends SIGHUP to its parent,
// which is the test runner.

#[test]
fn detach_client_exec_like_3_8() {
    like_3_8(&Case {
        clients: ONE,
        steps: &[Step::Run(&["detach-client", "-E", "true", "-t", "{c0}"])],
        ask: &[],
    });
}

#[test]
fn detach_client_from_a_control_client_like_3_8() {
    like_3_8(&Case {
        clients: ONE,
        steps: &[Step::Control("detach-client -t {c0}\n", false)],
        ask: &[],
    });
}

#[test]
fn suspend_client_like_3_8() {
    like_3_8(&Case {
        clients: ONE,
        steps: &[Step::Run(&["suspend-client", "-t", "{c0}"])],
        ask: &[],
    });
}

// kill-server, start-server and the lock commands.

#[test]
fn kill_server_like_3_8() {
    let out = like_3_8(&Case {
        clients: ONE,
        steps: &[Step::Run(&["kill-server"]), Step::Pause(300)],
        ask: &[],
    });
    assert_eq!(out.last().map(String::as_str), Some("server gone"));
}

#[test]
fn start_server_like_3_8() {
    like_3_8(&Case {
        clients: &[],
        steps: &[Step::Run(&["start-server"])],
        ask: &[],
    });
}

#[test]
fn lock_commands_like_3_8() {
    for lock in [
        &["lock-client", "-t", "{c0}"][..],
        &["lock-session", "-t", "main"],
        &["lock-server"],
    ] {
        like_3_8(&Case {
            clients: ONE,
            steps: &[
                Step::Run(&["set", "-g", "lock-command", "sleep 1"]),
                Step::Run(lock),
                Step::Pause(200),
                Step::Run(&["list-clients", "-F", "#{client_name} #{client_flags}"]),
                Step::Pause(1200),
            ],
            ask: &[],
        });
    }
}

// display-message.

#[test]
fn display_message_to_a_client_like_3_8() {
    let out = like_3_8(&Case {
        clients: ONE,
        steps: &[
            Step::Run(&["display-message", "-c", "{c0}", "hello #{session_name}"]),
            Step::Run(&[
                "display-message",
                "-c",
                "{c0}",
                "-l",
                "literal #{session_name}",
            ]),
            Step::Run(&["display-message", "-c", "{c0}", "-d", "100", "-N", "short"]),
            Step::Run(&["display-message", "-c", "{c0}", "-C", "no freeze"]),
        ],
        ask: &[],
    });
    assert!(
        out.iter().any(|l| l == "log: c0 message: hello main"),
        "{out:?}"
    );
}

#[test]
fn display_message_prints_like_3_8() {
    like_3_8(&Case {
        clients: ONE,
        steps: &[
            Step::Run(&[
                "display-message",
                "-p",
                "-t",
                "main",
                "#{session_name} #{window_index}",
            ]),
            Step::Run(&[
                "display-message",
                "-p",
                "-F",
                "#{session_name}",
                "-t",
                "main",
            ]),
            Step::Run(&["display-message", "-p", "-F", "x", "-t", "main", "y"]),
            Step::Run(&[
                "display-message",
                "-p",
                "-l",
                "-t",
                "main",
                "#{session_name}",
            ]),
            Step::Run(&["display-message", "-p", "-t", "main", "%Y"]),
            Step::Run(&["display-message", "-p", "-d", "x", "-t", "main", "a"]),
            Step::Run(&["display-message", "-p", "-c", "{c0}", "#{client_name}"]),
            Step::Run(&["display-message", "-t", "main", "no client"]),
        ],
        ask: &[],
    });
}

/// display-message -j: the message is a JSON object, written back
/// compact with its fields in order. Anything else is an error, and -a
/// and -I are ignored.
#[test]
fn display_message_json_like_3_8() {
    like_3_8(&Case {
        clients: ONE,
        steps: &[
            Step::Run(&["display-message", "-pj", "-t", "main"]),
            Step::Run(&[
                "display-message",
                "-pj",
                "-t",
                "main",
                r##"{ "z": ["a", "b\"c"], "s" : "#{session_name}", "o": {"t": true, "n": 12} }"##,
            ]),
            Step::Run(&[
                "display-message",
                "-pjl",
                "-t",
                "main",
                r##"{"s":"#{session_name}"}"##,
            ]),
            Step::Run(&["display-message", "-pj", "-F", "[]", "-t", "main"]),
            Step::Run(&["display-message", "-pj", "-t", "main", "not json"]),
            Step::Run(&["display-message", "-pj", "-t", "main", r##"{"a":1,"a":2}"##]),
            Step::Run(&["display-message", "-pja", "-t", "main", r##"{"a":1}"##]),
            Step::Run(&["display-message", "-pjI", "-t", "main", r##"{"a":1}"##]),
            Step::Run(&["display-message", "-j", "-t", "main", r##"{"a":"x"}"##]),
        ],
        ask: &[],
    });
}

#[test]
fn display_message_all_formats_like_3_8() {
    // The values differ between runs (times, PIDs, ttys), the names
    // must not.
    let names = |bin: &Path| {
        let mut h = TmuxTestHarness::with_bin(bin);
        h.new_session()
            .args(["-s", "main", "exec cat"])
            .run()
            .assert_success();
        h.wait_ready(T);
        let out = h.cmd().args(["display-message", "-a", "-t", "main"]).run();
        out.stdout_lines()
            .iter()
            .map(|l| l.split_once('=').map_or(l.as_str(), |(n, _)| n).to_string())
            .collect::<Vec<_>>()
    };
    let want = names(&harness::reference_bin());
    let got = names(&harness::cargo_bin());
    assert!(want.len() > 50, "{want:?}");
    assert_eq!(got, want);
}

#[test]
fn display_message_verbose_like_3_8() {
    like_3_8(&Case {
        clients: &[],
        steps: &[Step::Run(&[
            "display-message",
            "-p",
            "-v",
            "-t",
            "main",
            "#{session_name}",
        ])],
        ask: &[],
    });
}

#[test]
fn display_message_to_a_control_client_like_3_8() {
    let out = like_3_8(&Case {
        clients: &[],
        steps: &[Step::Control(
            "display-message hello\ndisplay-message -p printed\n",
            false,
        )],
        ask: &[],
    });
    assert!(out[0].contains("%message hello"), "{out:?}");
}

#[test]
fn display_message_input_like_3_8() {
    let out = like_3_8(&Case {
        clients: &[],
        steps: &[
            Step::Run(&["split-window", "-d", "-t", "main", ""]),
            Step::Stdin(&["display-message", "-I", "-t", "main:0.1"], "piped in\n"),
            Step::Run(&["capture-pane", "-p", "-t", "main:0.1"]),
            Step::Stdin(&["display-message", "-I", "-t", "main:0.0"], "x"),
        ],
        ask: &[],
    });
    assert!(out[2].contains("piped in"), "{out:?}");
}

// send-keys and send-prefix.

#[test]
fn send_keys_like_3_8() {
    let out = like_3_8(&Case {
        clients: &[],
        steps: &[
            Step::Run(&["send-keys", "-t", "main", "abc", "Space", "def", "Enter"]),
            Step::Run(&["send-keys", "-t", "main", "-l", "Enter", "Enter"]),
            Step::Run(&["send-keys", "-t", "main", "-H", "41", "42", "zz", "0a"]),
            Step::Run(&["send-keys", "-t", "main", "-N", "3", "x", "Enter"]),
            Step::Run(&["send-keys", "-t", "main", "-N", "0", "x"]),
            Step::Run(&["send-keys", "-t", "main", "C-a", "M-b", "Up", "Enter"]),
            Step::Run(&["send-keys", "-t", "main", "é", "notakey", "Enter"]),
        ],
        ask: &[],
    });
    assert!(out.iter().any(|l| l.contains("abc def")), "{out:?}");
}

#[test]
fn send_keys_reset_like_3_8() {
    like_3_8(&Case {
        clients: &[],
        steps: &[
            Step::Run(&["send-keys", "-t", "main", "-R"]),
            Step::Run(&["send-keys", "-t", "main", "-R", "after", "Enter"]),
        ],
        ask: &[],
    });
}

#[test]
fn send_keys_copy_mode_like_3_8() {
    like_3_8(&Case {
        clients: ONE,
        steps: &[
            Step::Run(&["send-keys", "-t", "main", "one", "Enter", "two", "Enter"]),
            Step::Run(&["copy-mode", "-t", "main"]),
            Step::Run(&["send-keys", "-t", "main", "-X", "cursor-up"]),
            Step::Run(&["send-keys", "-t", "main", "-X", "-N", "2", "cursor-right"]),
            Step::Run(&["send-keys", "-t", "main", "-X", "no-such-command"]),
            Step::Run(&["send-keys", "-t", "main", "k"]),
        ],
        ask: &["#{pane_in_mode} #{copy_cursor_x} #{copy_cursor_y}"],
    });
}

#[test]
fn send_keys_not_in_a_mode_like_3_8() {
    like_3_8(&Case {
        clients: &[],
        steps: &[
            Step::Run(&["send-keys", "-t", "main", "-X", "cursor-up"]),
            Step::Run(&["send-keys", "-t", "main", "-N", "2"]),
            Step::Run(&["send-keys", "-t", "main", "-M"]),
        ],
        ask: &[],
    });
}

#[test]
fn send_keys_through_the_client_like_3_8() {
    like_3_8(&Case {
        clients: ONE,
        steps: &[
            Step::Run(&["bind", "-n", "F5", "set", "-g", "@seen", "yes"]),
            Step::Run(&["send-keys", "-K", "-c", "{c0}", "F5"]),
            Step::Run(&["send-keys", "-K", "-c", "{c0}", "a", "b"]),
            Step::Run(&["send-keys", "-K", "F5"]),
        ],
        ask: &["#{@seen}"],
    });
}

#[test]
fn send_prefix_like_3_8() {
    like_3_8(&Case {
        clients: &[],
        steps: &[
            Step::Run(&["send-prefix", "-t", "main"]),
            Step::Run(&["set", "-g", "prefix2", "C-x"]),
            Step::Run(&["send-prefix", "-2", "-t", "main"]),
            Step::Run(&["send-keys", "-t", "main", "Enter"]),
        ],
        ask: &[],
    });
}

#[test]
fn send_keys_from_a_binding_like_3_8() {
    // Without keys, send-keys sends the key that ran its binding.
    like_3_8(&Case {
        clients: ONE,
        steps: &[
            Step::Run(&["bind", "-n", "F6", "send-keys"]),
            Step::Keys(0, b"\x1b[17~"),
            Step::Run(&["bind", "-n", "F7", "send-keys", "-N", "2"]),
            Step::Keys(0, b"\x1b[18~"),
            Step::Run(&["send-keys", "-t", "main", "Enter"]),
        ],
        ask: &[],
    });
}

// refresh-client.

#[test]
fn refresh_client_like_3_8() {
    like_3_8(&Case {
        clients: ONE,
        steps: &[
            Step::Run(&["refresh-client", "-t", "{c0}"]),
            Step::Run(&["refresh-client", "-S", "-t", "{c0}"]),
            Step::Run(&[
                "refresh-client",
                "-f",
                "no-output,ignore-size",
                "-t",
                "{c0}",
            ]),
            Step::Run(&["refresh-client", "-F", "!ignore-size", "-t", "{c0}"]),
            Step::Run(&["refresh-client", "-A", "%0:on", "-t", "{c0}"]),
            Step::Run(&["refresh-client", "-B", "x:%0:y", "-t", "{c0}"]),
            Step::Run(&["refresh-client", "-C", "100x50", "-t", "{c0}"]),
            Step::Run(&["refresh-client", "-l", "-t", "{c0}"]),
        ],
        ask: &[],
    });
}

#[test]
fn refresh_client_control_like_3_8() {
    like_3_8(&Case {
        clients: &[],
        steps: &[Step::Control(
            "refresh-client -C 100x40\nrefresh-client -C @0:90x30\nrefresh-client -C bad\n\
             refresh-client -A %0:off\nrefresh-client -A %0:continue\nrefresh-client -A %0:pause\n\
             refresh-client -A %9:on\nrefresh-client -A bad\n\
             refresh-client -B n:%0:#{pane_id}\nrefresh-client -B n\nrefresh-client -B bad:x\n\
             refresh-client -r %0:rgb:ff/00/00\nrefresh-client -r x\n\
             display-message -p '#{client_width}x#{client_height} #{window_width}'\n",
            false,
        )],
        ask: &["#{window_width}x#{window_height}"],
    });
}
#[test]
fn read_only_client_detaches_only_itself_like_3_8() {
    let out = like_3_8(&Case {
        clients: ONE,
        steps: &[Step::Control(
            "detach-client -t {c0}\ndetach-client -a\ndetach-client -s main\n",
            true,
        )],
        ask: &[],
    });
    assert!(out[1].starts_with("clients: c0 main"), "{out:?}");
}
#[test]
fn refresh_client_pan_like_3_8() {
    for size in ["120", "40"] {
        like_3_8(&Case {
            clients: ONE,
            steps: &[
                Step::Run(&["set", "-g", "window-size", "manual"]),
                Step::Run(&["resize-window", "-t", "main", "-x", size, "-y", size]),
                Step::Run(&["refresh-client", "-R", "-t", "{c0}", "10"]),
                Step::Run(&["refresh-client", "-D", "-t", "{c0}", "10"]),
                Step::Run(&["refresh-client", "-L", "-t", "{c0}", "3"]),
                Step::Run(&["refresh-client", "-U", "-t", "{c0}"]),
                Step::Run(&["refresh-client", "-R", "-t", "{c0}", "0"]),
                Step::Run(&["refresh-client", "-c", "-t", "{c0}"]),
            ],
            ask: &[],
        });
    }
}
