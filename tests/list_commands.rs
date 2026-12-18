//! The listing commands against tmux 3.8: list-sessions, list-windows,
//! list-panes, list-clients, list-keys, list-commands and server-access.
//!
//! Each test starts the same server on 3.8 and on this build (sessions
//! with windows and panes, a session group, key bindings in a table of
//! its own, an attached client), runs a list of commands on both and
//! wants the same exit status, output and error from each. Times and
//! terminal names differ between two servers, so `normalise` takes them
//! out first.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

use harness::{PtyClient, TmuxTestHarness};

use super::harness;

/// A server set up for the listing commands, with an attached client.
struct Server {
    tmux: TmuxTestHarness,
    _client: PtyClient,
}

impl Server {
    /// Starts the server on `bin` and sets it up.
    fn start(bin: &Path) -> Self {
        let mut tmux = TmuxTestHarness::with_bin(bin);
        tmux.new_session()
            .args([
                "-s",
                "b",
                "-n",
                "first",
                "-x",
                "80",
                "-y",
                "24",
                "sleep 1000",
            ])
            .run()
            .assert_success();
        tmux.wait_ready(Duration::from_secs(5));
        for args in [
            &["set-option", "-g", "automatic-rename", "off"][..],
            &["set-option", "-w", "-t", "b:0", "automatic-rename", "off"],
            &[
                "new-window",
                "-d",
                "-t",
                "b:3",
                "-n",
                "second",
                "sleep 1000",
            ],
            &["split-window", "-d", "-t", "b:3", "sleep 1000"],
            &["split-window", "-d", "-h", "-t", "b:3.0", "sleep 1000"],
            &[
                "new-session",
                "-d",
                "-s",
                "a",
                "-n",
                "one",
                "-x",
                "100",
                "-y",
                "30",
                "sleep 1000",
            ],
            &["new-window", "-d", "-t", "a", "-n", "zz", "sleep 1000"],
            &["new-session", "-d", "-s", "c", "-t", "b"],
            &[
                "bind-key",
                "-T",
                "mytable",
                "-N",
                "a note",
                "a",
                "display-message",
                "hi",
            ],
            &["bind-key", "-T", "mytable", "-r", "b", "list-keys"],
            &["bind-key", "-T", "mytable", "C-x", "send-keys", "x;y"],
            &[
                "bind-key",
                "-T",
                "mytable",
                "M-Left",
                "display-message one; display-message 'two words'",
            ],
            // The default bindings of 3.8 and this build differ (floating
            // panes), so the root and prefix tables hold only these.
            &["unbind-key", "-a", "-T", "prefix"],
            &["unbind-key", "-a", "-T", "root"],
            &[
                "bind-key",
                "-n",
                "-N",
                "root note",
                "M-F12",
                "display-message",
                "root",
            ],
            &["bind-key", "-n", "F11", "display-message", "no note"],
            &["bind-key", "-N", "prefix note", "x", "kill-pane"],
            &["bind-key", "-r", "Up", "select-pane", "-U"],
        ] {
            tmux.cmd().args(args).run().assert_success();
        }
        let client = PtyClient::spawn_bin(&tmux, bin, &["attach", "-t", "a"], 90, 20, &[]).0;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let out = tmux
                .cmd()
                .args(["list-clients", "-F", "#{client_session}"])
                .run();
            if out.stdout_str().trim() == "a" {
                break;
            }
            assert!(Instant::now() < deadline, "the client did not attach");
            std::thread::sleep(Duration::from_millis(50));
        }
        Self {
            tmux,
            _client: client,
        }
    }

    /// Runs one command and returns its exit status, output and error.
    fn outcome(&self, args: &[&[u8]]) -> String {
        let first = args[0];
        let args: Vec<&OsStr> = args.iter().map(|a| OsStr::from_bytes(a)).collect();
        let result = self.tmux.cmd().args(args).run();
        let out = &result.output;
        // Output, errors and the message log are compared byte for byte.
        let stdout = if first == b"show-messages" {
            // Each message starts with its time.
            out.stdout
                .split(|&b| b == b'\n')
                .filter(|l| !l.is_empty())
                .map(|l| {
                    let text = l
                        .windows(2)
                        .position(|w| w == b": ")
                        .map_or(l, |at| &l[at + 2..]);
                    text.escape_ascii().to_string()
                })
                .collect::<Vec<_>>()
                .join("\\n")
        } else {
            out.stdout.escape_ascii().to_string()
        };
        normalise(&format!(
            "status {}\nout {}\nerr {}",
            out.status.code().unwrap_or(-1),
            stdout,
            out.stderr.escape_ascii(),
        ))
    }
}

/// Takes out what differs between any two servers: creation times
/// printed by list-sessions, the numbers of terminals (on any
/// system) and the
/// process IDs in client names.
fn normalise(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("(created ") {
        out.push_str(&rest[..at]);
        let after = &rest[at..];
        let end = after.find(')').map_or(after.len(), |e| e + 1);
        out.push_str("(created T)");
        rest = &after[end..];
    }
    out.push_str(rest);
    // Terminals are /dev/pts/N on Linux and FreeBSD, /dev/ttysN on
    // macOS.
    let mut text = out;
    for prefix in ["/dev/pts/", "/dev/ttys"] {
        let mut numbered = String::new();
        let mut rest = text.as_str();
        while let Some(at) = rest.find(prefix) {
            numbered.push_str(&rest[..at + prefix.len()]);
            numbered.push('N');
            rest = rest[at + prefix.len()..].trim_start_matches(|c: char| c.is_ascii_digit());
        }
        numbered.push_str(rest);
        text = numbered;
    }
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(at) = rest.find("client-") {
        out.push_str(&rest[..at]);
        out.push_str("client-PID");
        rest = rest[at + 7..].trim_start_matches(|c: char| c.is_ascii_digit());
    }
    out.push_str(rest);
    out
}

/// Runs `cases` on 3.8 and on this build, in order on one server each,
/// and wants the same outcome of each.
pub(super) fn like_3_8(cases: &[&[&[u8]]]) {
    let run = |bin: &Path| {
        let server = Server::start(bin);
        cases
            .iter()
            .map(|args| server.outcome(args))
            .collect::<Vec<_>>()
    };
    let want = run(&harness::reference_bin());
    let got = run(&harness::server_bin());
    let mut differ = Vec::new();
    for ((args, want), got) in cases.iter().zip(&want).zip(&got) {
        let args: Vec<_> = args.iter().map(|a| String::from_utf8_lossy(a)).collect();
        if want == got {
            eprintln!("{args:?}\n{got}\n");
        } else {
            differ.push(format!("{args:?}\n3.8:\n{want}\nthis build:\n{got}\n"));
        }
    }
    assert!(differ.is_empty(), "differ from 3.8:\n{}", differ.join("\n"));
}

#[test]
fn list_sessions_with_formats_sorts_and_filters() {
    let f: &[u8] = b"#{session_name}:#{line}:#{session_windows}:#{session_grouped}:#{session_group}:#{session_attached}";
    like_3_8(&[
        &[b"list-sessions"],
        &[b"ls", b"-F", f],
        &[b"ls", b"-F", f, b"-r"],
        &[b"ls", b"-F", f, b"-O", b"name", b"-r"],
        &[b"ls", b"-F", f, b"-O", b"index"],
        &[b"ls", b"-F", f, b"-f", b"#{session_attached}"],
        &[b"ls", b"-F", f, b"-f", b"#{==:#{session_name},b}"],
        &[b"ls", b"-F", f, b"-f", b"0"],
        &[b"ls", b"-F", f, b"-f", b"nope"],
        &[b"ls", b"-F", f, b"-f", b""],
        &[b"ls", b"-F", b"\xff#{session_name}\xfe"],
        &[b"ls", b"-F", b""],
        &[b"ls", b"-O", b"bogus"],
        &[b"ls", b"-O", b"\xff"],
    ]);
}

/// A command from outside without -t picks the session the client is
/// attached to, the one used most recently (ENG-380).
#[test]
fn list_windows_without_a_target() {
    like_3_8(&[&[b"list-windows"], &[b"lsw", b"-F", b"#{session_name}"]]);
}

#[test]
fn list_windows_of_a_session_or_all() {
    let f: &[u8] = b"#{session_name}:#{window_index}:#{line}:#{window_name}:#{window_active}";
    like_3_8(&[
        &[b"list-windows", b"-t", b"b"],
        &[b"lsw", b"-a"],
        &[b"lsw", b"-t", b"a"],
        &[b"lsw", b"-t", b"c"],
        &[b"lsw", b"-t", b"b", b"-F", f],
        &[b"lsw", b"-a", b"-F", f],
        &[b"lsw", b"-a", b"-F", f, b"-O", b"name"],
        &[b"lsw", b"-a", b"-F", f, b"-O", b"name", b"-r"],
        &[b"lsw", b"-a", b"-F", f, b"-O", b"size"],
        &[b"lsw", b"-a", b"-F", f, b"-O", b"index", b"-r"],
        &[b"lsw", b"-a", b"-F", f, b"-r"],
        &[b"lsw", b"-a", b"-F", f, b"-f", b"#{window_active}"],
        &[
            b"lsw",
            b"-t",
            b"b",
            b"-F",
            f,
            b"-f",
            b"#{!=:#{window_index},0}",
        ],
        &[b"lsw", b"-t", b"b", b"-F", f, b"-f", b"0"],
        &[b"lsw", b"-t", b"nosuch"],
        &[b"lsw", b"-O", b"bogus"],
    ]);
}

#[test]
fn list_panes_of_a_window_session_or_all() {
    let f: &[u8] = b"#{session_name}:#{window_index}.#{pane_index}:#{line}:#{pane_id}:#{pane_active}:#{pane_width}";
    like_3_8(&[
        &[b"list-panes", b"-t", b"b:0"],
        &[b"lsp", b"-t", b"b:3"],
        &[b"lsp", b"-s", b"-t", b"b"],
        &[b"lsp", b"-a"],
        &[b"lsp", b"-s", b"-t", b"a"],
        &[b"lsp", b"-t", b"b:3", b"-F", f],
        &[b"lsp", b"-a", b"-F", f],
        &[b"lsp", b"-a", b"-F", f, b"-O", b"size", b"-r"],
        &[b"lsp", b"-a", b"-F", f, b"-O", b"index", b"-r"],
        &[b"lsp", b"-a", b"-F", f, b"-r"],
        &[b"lsp", b"-s", b"-t", b"b", b"-F", f, b"-O", b"creation"],
        &[b"lsp", b"-a", b"-F", f, b"-f", b"#{pane_active}"],
        &[b"lsp", b"-t", b"b:3", b"-F", f, b"-f", b"0"],
        &[b"lsp", b"-t", b"b:9"],
        &[b"lsp", b"-t", b"nosuch"],
        &[b"lsp", b"-O", b"bogus"],
        &[b"lsp", b"-a", b"-O", b"bogus"],
    ]);
}

#[test]
fn list_clients_with_formats_and_filters() {
    let f: &[u8] = b"#{session_name}:#{line}:#{client_width}x#{client_height}:#{client_termname}:#{client_flags}";
    like_3_8(&[
        &[b"list-clients"],
        &[b"lsc", b"-F", f],
        &[b"lsc", b"-F", f, b"-t", b"a"],
        &[b"lsc", b"-F", f, b"-t", b"b"],
        &[b"lsc", b"-F", f, b"-f", b"0"],
        &[b"lsc", b"-F", f, b"-f", b"#{client_utf8}"],
        &[b"lsc", b"-F", f, b"-O", b"name", b"-r"],
        &[b"lsc", b"-t", b"nosuch"],
        &[b"lsc", b"-O", b"bogus"],
    ]);
}

#[test]
fn list_keys_of_a_table_and_their_notes() {
    let f: &[u8] = b"#{key_table}|#{key_string}|#{key_repeat}|#{key_has_repeat}|#{key_note}|#{key_command}|#{key_prefix}|#{key_string_width}|#{key_table_width}|#{notes_only}";
    like_3_8(&[
        &[b"list-keys", b"-T", b"mytable"],
        &[b"lsk", b"-T", b"mytable", b"-F", f],
        &[b"lsk", b"-T", b"mytable", b"-F", f, b"-N"],
        &[b"lsk", b"-T", b"mytable", b"-N"],
        &[b"lsk", b"-T", b"mytable", b"-N", b"-a"],
        &[b"lsk", b"-T", b"mytable", b"-N", b"-P", b"PFX "],
        &[b"lsk", b"-N"],
        &[b"lsk", b"-N", b"-a"],
        &[b"lsk", b"-N", b"-P", b"\xff> "],
        &[
            b"lsk",
            b"-T",
            b"mytable",
            b"-F",
            b"#{key_prefix}|",
            b"-P",
            b"\xfe",
        ],
        &[b"lsk", b"-T", b"prefix"],
        &[b"lsk", b"-T", b"mytable", b"a"],
        &[b"lsk", b"-T", b"mytable", b"C-x"],
        &[b"lsk", b"-T", b"mytable", b"M-Left"],
        &[b"lsk", b"-T", b"mytable", b"-O", b"index", b"-r"],
        &[b"lsk", b"-T", b"mytable", b"-O", b"modifier", b"-F", f],
        &[b"lsk", b"-T", b"mytable", b"z"],
        &[b"lsk", b"-T", b"mytable", b"Bogus-Key"],
        &[b"lsk", b"-T", b"mytable", b"None"],
        &[b"lsk", b"-T", b"nosuch"],
        &[b"lsk", b"-T", b"\xffbad"],
        &[b"lsk", b"\xff"],
        &[
            b"bind-key",
            b"-T",
            b"bytes",
            b"F1",
            b"send-keys",
            b"\xff\xfe",
        ],
        &[b"lsk", b"-T", b"bytes"],
        &[b"lsk", b"-T", b"bytes", b"-F", b"#{key_command}"],
        &[
            b"bind-key",
            b"-T",
            b"bytes",
            b"-N",
            b"\xfe note",
            b"F2",
            b"list-keys",
        ],
        &[b"lsk", b"-T", b"bytes", b"-N"],
        &[b"lsk", b"-T", b"bytes", b"-F", b"#{key_note}|"],
        &[b"lsk", b"-T", b"mytable", b"\xc3\xa9"],
        &[b"lsc", b"-t", b"\xff"],
        &[b"lsw", b"-t", b"\xff"],
        &[b"lsk", b"-O", b"bogus"],
        &[b"lsk", b"M-F12"],
        &[b"lsk", b"-T", b"mytable", b"-F", b""],
        &[
            b"lsk",
            b"-T",
            b"mytable",
            b"-F",
            b"#{?key_repeat,,#{key_string}}",
        ],
        &[
            b"lsk",
            b"-1",
            b"-T",
            b"mytable",
            b"-F",
            b"#{key_string} first",
        ],
        &[b"show-messages"],
        &[b"display-message", b"-p", b"#{client_message}"],
        &[b"lsk", b"-1", b"-N"],
        &[b"list-commands", b"list-keys"],
        &[b"lscm", b"lsk"],
        &[b"lscm", b"list-k"],
        &[b"lscm", b"-F", b"#{command_list_name}", b"list"],
        &[b"lscm", b"-F", b"#{command_list_name}", b"nosuch"],
        &[b"lscm", b"\xff"],
        &[
            b"lscm",
            b"-F",
            b"#{command_list_name}|#{command_list_alias}",
            b"server-access",
        ],
    ]);
}

#[test]
fn server_access_lists_adds_and_refuses_users() {
    let user = std::process::Command::new("id")
        .arg("-un")
        .output()
        .unwrap();
    let user = String::from_utf8(user.stdout).unwrap();
    let user = user.trim().as_bytes().to_vec();
    like_3_8(&[
        &[b"server-access", b"-l"],
        &[b"server-access"],
        &[b"server-access", b"-a"],
        &[b"server-access", b"nosuchuser_xyz"],
        &[b"server-access", b"-g", b"nosuchgroup_xyz"],
        &[b"server-access", b"\xffx"],
        &[b"server-access", b"-g", b"\xffx"],
        &[b"server-access", b""],
        &[b"server-access", b"-a", &user],
        &[b"server-access", b"-a", b"root"],
        &[b"server-access", b"-a", b"-d", b"nobody"],
        &[b"server-access", b"-r", b"-w", b"nobody"],
        &[b"server-access", b"-d", b"nobody"],
        &[b"server-access", b"-a", b"#{l:nob}ody"],
        &[b"server-access", b"-l"],
        &[b"server-access", b"-d", b"nobody"],
        &[b"server-access", b"-l"],
        &[b"server-access", b"-a", b"nobody"],
        &[b"server-access", b"-r", b"nobody"],
        &[b"server-access", b"-l"],
        &[b"server-access", b"-w", b"nobody"],
        &[b"server-access", b"-l"],
        &[b"server-access", b"nobody"],
        &[b"server-access", b"-d", b"nobody"],
        &[b"server-access", b"-l"],
        &[b"server-access", b"-w", b"nobody"],
        &[b"server-access", b"-l"],
        &[b"server-access", b"-d", b"nobody"],
        &[b"server-access", b"-l"],
    ]);
}

/// Errors print the bytes they were given, as 3.8 does, both on the
/// command line and in the message log.
#[test]
fn errors_keep_their_bytes() {
    like_3_8(&[
        &[b"show-options", b"-g", b"nosuch\xff"],
        &[b"set-option", b"-g", b"nosuch\xff", b"1"],
        &[b"bind-key", b"\xff\xfe", b"list-keys"],
        &[b"rename-session", b"a\x01\xff"],
        &[b"zz\xff"],
        &[b"refresh-client", b"-t", b"cl\xff"],
        &[b"source-file", b"/nonexistent\xff"],
        &[b"run-shell", b"-d", b"x\xff", b"true"],
        &[b"has-session", b"-t", b"x\xfe"],
        &[b"kill-window", b"-t", b":\xff"],
        &[b"kill-pane", b"-t", b"a\xff:b\xfe.c"],
        &[b"show-messages"],
    ]);
}
