//! The commands that wait against tmux 3.8: if-shell, run-shell,
//! source-file, wait-for, confirm-before and command-prompt.
//!
//! Each test starts the same server on 3.8 and on this build (a session
//! with an attached client, so the prompts have a client), runs a list
//! of cases on both and wants the same outcome from each. A case is a
//! list of steps: commands run from the command line (in one client, so
//! several commands make one command list), commands run in the
//! background (joined at the end of the case), keys typed into the
//! attached client and pauses. Commands record what they ran into the
//! `@log` option with `set -ga`, so the outcome shows the order in which
//! queued commands ran. The outcome has the exit status, output and
//! error of every command, `@log` and the messages logged during the
//! case.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use harness::{PtyClient, TmuxTestHarness};

use super::harness;

/// A step of a case.
#[derive(Clone, Copy)]
enum Step {
    /// Run these arguments from the command line and wait for it.
    Run(&'static [&'static str]),
    /// Run these arguments from the command line on a thread. The
    /// outcome is taken when the case ends.
    Bg(&'static [&'static str]),
    /// Type into the attached client.
    Type(&'static [u8]),
    /// Wait this many milliseconds.
    Pause(u64),
}

use Step::{Bg, Pause, Run, Type};

/// A server for the cases, with an attached client.
struct Server {
    tmux: TmuxTestHarness,
    client: PtyClient,
    bin: PathBuf,
    /// Where the cases' files are, the same for both servers.
    dir: PathBuf,
}

impl Server {
    /// Starts the server on `bin`. `dir` holds the files the cases
    /// source, and is the place `$D` in arguments stands for.
    fn start(bin: &Path, dir: &Path) -> Self {
        let mut tmux = TmuxTestHarness::with_bin(bin);
        tmux.new_session()
            .args(["-s", "a", "-x", "80", "-y", "24", "cat"])
            .run()
            .assert_success();
        tmux.wait_ready(Duration::from_secs(5));
        for args in [
            &["set-option", "-g", "automatic-rename", "off"][..],
            &["set-option", "-g", "@log", ""],
            &["set-option", "-g", "display-time", "0"],
        ] {
            tmux.cmd().args(args).run().assert_success();
        }
        let client = PtyClient::spawn_bin(&tmux, bin, &["attach", "-t", "a"], 80, 24, &[]).0;
        tmux.wait_for("#{session_attached}", |v| v == "1", Duration::from_secs(5));
        Self {
            tmux,
            client,
            bin: bin.to_path_buf(),
            dir: dir.to_path_buf(),
        }
    }

    /// The arguments with `$D` replaced by the files' directory and
    /// `$T` by the tmux command for this server.
    fn args(&self, args: &[&str]) -> Vec<String> {
        let tmux = format!("{} -S {}", self.bin.display(), self.tmux.socket_path());
        args.iter()
            .map(|a| {
                a.replace("$D", &self.dir.display().to_string())
                    .replace("$T", &tmux)
            })
            .collect()
    }

    /// Runs one command line and returns its status, output and error.
    fn run(&self, args: &[&str]) -> String {
        let result = self.tmux.cmd().args(self.args(args)).run();
        let out = &result.output;
        without_pids(&format!(
            "status {} out {} err {}",
            out.status.code().unwrap_or(-1),
            out.stdout.escape_ascii(),
            String::from_utf8_lossy(&out.stderr).escape_debug(),
        ))
    }

    /// The messages in the log, oldest first and without their times.
    /// The log of the commands clients ran is left out, it holds client
    /// names.
    fn messages(&self) -> Vec<String> {
        let out = self.tmux.cmd().args(["show-messages"]).run();
        let mut messages: Vec<String> = String::from_utf8_lossy(&out.output.stdout)
            .lines()
            .map(|l| l.split_once(": ").map_or(l, |(_, text)| text).to_string())
            .filter(|l| !l.contains(" command: "))
            .map(|l| without_pids(&l))
            .collect();
        messages.reverse();
        messages
    }

    /// Runs a case and returns its outcome, one line for each part.
    fn case(&self, steps: &[Step]) -> Vec<String> {
        self.tmux
            .cmd()
            .args(["set-option", "-g", "@log", ""])
            .run()
            .assert_success();
        let before = self.messages().len();
        let mut seen = Vec::new();
        let this = self;
        std::thread::scope(|scope| {
            let mut background = Vec::new();
            for step in steps {
                match *step {
                    Run(args) => seen.push(this.run(args)),
                    Bg(args) => {
                        background.push(scope.spawn(move || this.run(args)));
                        // Let it reach the server before the next step.
                        std::thread::sleep(Duration::from_millis(300));
                    }
                    Type(_) => panic!("a case with background steps types nothing"),
                    Pause(ms) => std::thread::sleep(Duration::from_millis(ms)),
                }
            }
            // A case that hangs would hang the test: give the background
            // commands a while, then kill the server so they return.
            let deadline = Instant::now() + Duration::from_secs(3);
            while background.iter().any(|b| !b.is_finished()) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
            if background.iter().any(|b| !b.is_finished()) {
                this.tmux.kill_server();
                panic!("a background command still waits");
            }
            for b in background {
                seen.push(format!("bg {}", b.join().unwrap()));
            }
        });
        self.finish(before, seen)
    }

    /// Runs a case whose steps type into the client: no background
    /// steps, so the client can be written between the commands.
    fn typed_case(&mut self, steps: &[Step]) -> Vec<String> {
        self.tmux
            .cmd()
            .args(["set-option", "-g", "@log", ""])
            .run()
            .assert_success();
        let before = self.messages().len();
        let mut seen = Vec::new();
        for step in steps {
            match *step {
                Run(args) => seen.push(self.run(args)),
                Bg(_) => panic!("a typed case has no background steps"),
                Type(keys) => {
                    self.client.write(keys);
                    std::thread::sleep(Duration::from_millis(200));
                }
                Pause(ms) => std::thread::sleep(Duration::from_millis(ms)),
            }
        }
        self.finish(before, seen)
    }

    /// Waits for queued commands to settle, then adds `@log` and the new
    /// messages to the outcome.
    fn finish(&self, before: usize, mut seen: Vec<String>) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut log = self.tmux.query("#{@log}");
        loop {
            std::thread::sleep(Duration::from_millis(150));
            let now = self.tmux.query("#{@log}");
            if now == log || Instant::now() > deadline {
                break;
            }
            log = now;
        }
        seen.push(format!("log {log}"));
        for m in self.messages().into_iter().skip(before) {
            seen.push(format!("message {m}"));
        }
        seen
    }
}

/// `text` with what differs between two servers taken out: the process
/// IDs in client names, the numbers of terminals (/dev/ttysN on macOS)
/// and musl's error texts.
fn without_pids(text: &str) -> String {
    let mut text = text.to_string();
    for prefix in ["client-", "/dev/pts/", "/dev/ttys"] {
        let mut out = String::new();
        let mut rest = text.as_str();
        while let Some(at) = rest.find(prefix) {
            out.push_str(&rest[..at]);
            out.push_str(prefix);
            out.push('N');
            rest = rest[at + prefix.len()..].trim_start_matches(|c: char| c.is_ascii_digit());
        }
        out.push_str(rest);
        text = out;
    }
    // musl's strerror differs from glibc's, where /usr/bin/tmux runs.
    text.replace("I/O error", "Input/output error")
}

/// A directory for the files of one test, the same for both servers,
/// with `files` (name and contents) written into it.
fn files(test: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tmux-waiting-{}-{test}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    dir
}

/// Runs every case on 3.8 and on this build and wants the same
/// outcomes. Returns 3.8's, for asserts that show the case did what it
/// was meant to.
fn like_3_8(dir: &Path, cases: &[&[Step]]) -> Vec<Vec<String>> {
    let outcomes = |bin: &Path| {
        let mut server = Server::start(bin, dir);
        cases
            .iter()
            .map(|steps| {
                if steps.iter().any(|s| matches!(s, Type(_))) {
                    server.typed_case(steps)
                } else {
                    server.case(steps)
                }
            })
            .collect::<Vec<_>>()
    };
    let want = outcomes(&harness::reference_bin());
    let got = outcomes(&harness::server_bin());
    let differ: Vec<String> = got
        .iter()
        .zip(&want)
        .enumerate()
        .filter(|(_, (g, w))| g != w)
        .map(|(i, (g, w))| format!("case {i}\n  got  {g:?}\n  want {w:?}"))
        .collect();
    assert!(differ.is_empty(), "{}", differ.join("\n"));
    want
}

/// if-shell: the branch taken, where its commands run, -F, -b, errors
/// in the commands and in the shell command.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "predates the lint; splitting it up is separate work"
)]
fn if_shell_branches_flags_and_errors() {
    let dir = files("if", &[]);
    let want = like_3_8(
        &dir,
        &[
            &[Run(&[
                "if",
                "true",
                "set -ga @log if",
                ";",
                "set",
                "-ga",
                "@log",
                "+after",
            ])],
            &[Run(&[
                "if",
                "false",
                "set -ga @log if",
                "set -ga @log else",
                ";",
                "set",
                "-ga",
                "@log",
                "+after",
            ])],
            &[Run(&[
                "if",
                "false",
                "set -ga @log if",
                ";",
                "set",
                "-ga",
                "@log",
                "+after",
            ])],
            &[Run(&[
                "if",
                "exit 3",
                "set -ga @log if",
                "set -ga @log else",
            ])],
            &[Run(&[
                "if",
                "-F",
                "1",
                "set -ga @log one",
                "set -ga @log zero",
            ])],
            &[Run(&[
                "if",
                "-F",
                "0",
                "set -ga @log one",
                "set -ga @log zero",
            ])],
            &[Run(&["if", "-F", "", "set -ga @log one"])],
            &[Run(&["if", "-F", "#{session_name}", "set -ga @log name"])],
            &[Run(&[
                "if",
                "-F",
                "#{==:#{session_name},a}",
                "set -ga @log a",
            ])],
            &[Run(&[
                "if",
                "test #{session_name} = a",
                "set -ga @log a",
                "set -ga @log b",
            ])],
            &[Run(&["if", "true", "{ set -ga @log x\nset -ga @log y }"])],
            &[Run(&["if", "true", "bad-command"])],
            &[Run(&["if", "true", "set -ga @log '"])],
            &[Run(&["if", "-F", "1", "bad-command"])],
            &[Run(&["if", "-b", "true", "bad-command"]), Pause(300)],
            &[Run(&[
                "if",
                "true",
                "set -ga @log in; set -ga @log +2",
                ";",
                "set",
                "-ga",
                "@log",
                "+after",
            ])],
            &[Run(&[
                "if",
                "true",
                "if true 'set -ga @log inner' ; set -ga @log +mid",
                ";",
                "set",
                "-ga",
                "@log",
                "+after",
            ])],
            &[
                Run(&[
                    "if",
                    "-b",
                    "true",
                    "set -ga @log b",
                    ";",
                    "set",
                    "-ga",
                    "@log",
                    "+after",
                ]),
                Pause(300),
            ],
            &[Run(&["if", "-t", "%99", "true", "set -ga @log x"])],
            &[Run(&[
                "if",
                "true",
                "display-message -p yes",
                ";",
                "display-message",
                "-p",
                "after",
            ])],
            &[Run(&["if", "true"])],
            &[Run(&["if"])],
        ],
    );
    assert_eq!(
        want[0].last().map(String::as_str),
        Some("log if+after"),
        "{want:?}"
    );
}

/// run-shell: output, exit status and signals, -d, -C, -E, -c, the
/// arguments after the command, and errors.
#[test]
fn run_shell_output_status_and_flags() {
    let dir = files("run", &[]);
    let want = like_3_8(
        &dir,
        &[
            &[Run(&["run", "echo hi; echo there"])],
            &[Run(&["run", "printf 'no newline'"])],
            &[Run(&["run", "printf 'a\\377b\\n'"])],
            &[Run(&["run", "printf 'a\\377b'; exit 2"])],
            &[Run(&["run", "exit 3"])],
            &[Run(&["run", "kill -9 $$"])],
            &[Run(&["run", "echo out; echo err >&2"])],
            &[Run(&["run", "-E", "echo out; echo err >&2"])],
            &[Run(&["run", "-c", "/", "pwd"])],
            &[Run(&["run", "-c", "#{session_name}", "pwd"])],
            &[Run(&["run", "echo #{session_name} #{1} #{2}", "x y", "z"])],
            &[Run(&["run"])],
            &[Run(&["run", "-d", "0.1"])],
            &[Run(&["run", "-d", "0.1", "echo late"])],
            &[Run(&["run", "-d", "bad", "echo x"])],
            &[Run(&["run", "-d", "1x", "echo x"])],
            &[Run(&[
                "run",
                "-C",
                "set -ga @log c",
                ";",
                "set",
                "-ga",
                "@log",
                "+after",
            ])],
            &[Run(&["run", "-C", "bad-command"])],
            &[Run(&["run", "-C", "{ set -ga @log x\nset -ga @log y }"])],
            &[Run(&[
                "run",
                "-C",
                "-d",
                "0.1",
                "set -ga @log late",
                ";",
                "set",
                "-ga",
                "@log",
                "+after",
            ])],
            &[Run(&[
                "run",
                "set -ga @log x",
                ";",
                "set",
                "-ga",
                "@log",
                "+after",
            ])],
            &[Run(&[
                "run",
                "$T set -ga @log in",
                ";",
                "set",
                "-ga",
                "@log",
                "+after",
            ])],
            &[
                Run(&[
                    "run",
                    "-b",
                    "$T set -ga @log in",
                    ";",
                    "set",
                    "-ga",
                    "@log",
                    "+after",
                ]),
                Pause(300),
            ],
            &[Run(&["run", "-b", "-C", "bad-command"]), Pause(300)],
            &[Run(&["run", "-t", "%99", "echo x"])],
            &[Run(&["run", "echo one", ";", "run", "echo two"])],
            &[Run(&["run", "-C", "display-message -p hi"])],
        ],
    );
    assert_eq!(want[0][0], "status 0 out hi\\nthere\\n err ", "{want:?}");
}

/// run-shell -t shows the output in view mode in the pane: bytes that
/// are not UTF-8 reach the parser as they are and it shows U+FFFD
/// (ENG-384), escape sequences are parsed with the state kept from one
/// line to the next, long lines wrap.
#[test]
fn run_shell_in_view_mode() {
    let dir = files("view", &[]);
    const SHOW: Step = Run(&["capture-pane", "-p", "-M", "-e", "-t", "%0"]);
    let want = like_3_8(
        &dir,
        &[
            &[
                Run(&["run", "-t", "%0", "printf 'a\\377b\\n'"]),
                Pause(200),
                SHOW,
            ],
            &[
                Run(&[
                    "run",
                    "-t",
                    "%0",
                    "printf '\\033[1mbold\\nstill bold\\033[m plain\\n'",
                ]),
                Pause(200),
                SHOW,
            ],
            &[
                Run(&["run", "-t", "%0", "printf '%0100d\\n' 7"]),
                Pause(200),
                SHOW,
                Run(&[
                    "display-message",
                    "-p",
                    "-t",
                    "%0",
                    "#{pane_mode} #{history_size}",
                ]),
            ],
        ],
    );
    assert!(want[0][1].contains("a\\xef\\xbf\\xbdb"), "{want:?}");
}

/// source-file: order of the files' commands, globs, missing files, -q,
/// -n, -v, -F, errors in a file and nesting.
#[test]
fn source_file_order_globs_and_errors() {
    let dir = files(
        "source",
        &[
            ("a.conf", "set -ga @log a\n"),
            ("b.conf", "set -ga @log b\nset -ga @log +b2\n"),
            (
                "bad.conf",
                "set -ga @log before\nbad-command\nset -ga @log after\n",
            ),
            ("syntax.conf", "set -ga @log x\nif {\n"),
            (
                "nest.conf",
                "set -ga @log n\nsource-file $D/a.conf\nset -ga @log +n2\n",
            ),
            ("self.conf", "set -ga @log s\nsource-file $D/self.conf\n"),
            ("err.conf", "display-message -t %99 x\n"),
            ("print.conf", "display-message -p printed\n"),
            ("empty.conf", ""),
            ("wait.conf", "run 'sleep 0.1'\nset -ga @log w\n"),
        ],
    );
    // $D in a file is not replaced by the test, write the real path.
    for name in ["nest.conf", "self.conf"] {
        let path = dir.join(name);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("$D", &dir.display().to_string())).unwrap();
    }
    let want = like_3_8(
        &dir,
        &[
            &[Run(&[
                "source",
                "$D/a.conf",
                ";",
                "set",
                "-ga",
                "@log",
                "+after",
            ])],
            &[Run(&[
                "source",
                "$D/a.conf",
                "$D/b.conf",
                ";",
                "set",
                "-ga",
                "@log",
                "+after",
            ])],
            &[Run(&["source", "$D/[ab].conf"])],
            &[Run(&["source", "$D/missing.conf"])],
            &[Run(&["source", "-q", "$D/missing.conf"])],
            &[Run(&["source", "$D/missing.conf", "$D/a.conf"])],
            &[Run(&["source", "$D/bad.conf"])],
            &[Run(&["source", "-q", "$D/bad.conf"])],
            &[Run(&["source", "$D/syntax.conf"])],
            &[Run(&["source", "-n", "$D/syntax.conf"])],
            &[Run(&["source", "-n", "$D/a.conf"])],
            &[Run(&["source", "-v", "$D/b.conf"])],
            &[Run(&["source", "-nv", "$D/b.conf"])],
            &[Run(&["source", "-F", "$D/#{session_name}.conf"])],
            &[Run(&[
                "source",
                "$D/nest.conf",
                ";",
                "set",
                "-ga",
                "@log",
                "+after",
            ])],
            &[Run(&["source", "$D/self.conf"])],
            &[Run(&["source", "$D/err.conf"])],
            &[Run(&["source", "$D/print.conf"])],
            &[Run(&[
                "source",
                "$D/empty.conf",
                ";",
                "set",
                "-ga",
                "@log",
                "after",
            ])],
            &[Run(&[
                "source",
                "$D/wait.conf",
                ";",
                "set",
                "-ga",
                "@log",
                "+after",
            ])],
            &[Run(&["source", "$D"])],
            &[Run(&["source", "$D/a.conf", ";", "source", "$D/b.conf"])],
        ],
    );
    assert_eq!(
        want[0].last().map(String::as_str),
        Some("log a+after"),
        "{want:?}"
    );
}

/// wait-for: channels (signal, lock and unlock, wake), events and the
/// errors.
#[test]
fn wait_for_channels_events_and_errors() {
    let dir = files("wait", &[]);
    let want = like_3_8(
        &dir,
        &[
            &[Run(&["wait-for", "-S", "c1"])],
            &[Run(&["wait-for", "-U", "c2"])],
            &[Run(&[
                "wait-for", "-L", "c3", ";", "wait-for", "-U", "c3", ";", "set", "-ga", "@log",
                "ok",
            ])],
            &[Run(&["wait-for", "-l", "c4"])],
            &[Run(&["wait-for", "-w", "nobody", "c5"])],
            &[Run(&["wait-for", "-E", "bogus-event"])],
            &[Run(&["wait-for", "-E", "-w", "nobody", "pane-exited"])],
            &[Run(&["wait-for", "-E", "-l", "pane-exited"])],
            &[
                Run(&["run", "-b", "sleep 0.3; $T wait-for -S c6"]),
                Run(&["wait-for", "c6", ";", "set", "-ga", "@log", "woke"]),
            ],
            &[
                Bg(&["wait-for", "c7", ";", "set", "-ga", "@log", "+one"]),
                Bg(&["wait-for", "c7", ";", "set", "-ga", "@log", "+two"]),
                Run(&["wait-for", "-S", "c7"]),
            ],
            &[
                Run(&["wait-for", "-L", "c8"]),
                Bg(&["wait-for", "-L", "c8", ";", "set", "-ga", "@log", "+locked"]),
                Run(&["set", "-ga", "@log", "+first"]),
                Run(&["wait-for", "-U", "c8"]),
                Pause(200),
                Run(&["wait-for", "-U", "c8"]),
            ],
            &[
                Bg(&["wait-for", "-E", "@ev", ";", "set", "-ga", "@log", "+event"]),
                Run(&["set-hook", "-E", "@ev"]),
            ],
            &[
                Bg(&["wait-for", "-E", "-v", "@ev2"]),
                Run(&["set-hook", "-E", "@ev2"]),
            ],
            &[
                Bg(&[
                    "wait-for",
                    "-E",
                    "-F",
                    "#{==:#{new_name},go}",
                    "window-renamed",
                ]),
                Run(&["rename-window", "stay"]),
                Run(&["rename-window", "go"]),
            ],
            &[Run(&[
                "source",
                "-q",
                "/dev/null",
                ";",
                "wait-for",
                "-S",
                "c9",
                ";",
                "wait-for",
                "-U",
                "c9",
            ])],
        ],
    );
    assert_eq!(want[2][1], "log ok", "{want:?}");
}

/// split-window and new-pane -W: the command waits until the new
/// pane's command exits and the client exits with its status (128 and
/// the signal for a signal, 129 for a pane killed first), also with -d
/// and with remain-on-exit.
#[test]
fn split_window_wait() {
    let dir = files("splitw-wait", &[]);
    let want = like_3_8(
        &dir,
        &[
            &[Run(&[
                "splitw", "-dW", "exit 7", ";", "set", "-ga", "@log", "after",
            ])],
            &[Run(&["splitw", "-W", "kill -TERM $$"])],
            &[Run(&["splitw", "-dW", "true"])],
            &[Run(&["newp", "-dW", "-x", "20", "-y", "5", "exit 4"])],
            &[
                Bg(&[
                    "splitw", "-dW", "sleep 5", ";", "set", "-ga", "@log", "+late",
                ]),
                Run(&["set", "-ga", "@log", "+first"]),
                Run(&["kill-pane", "-a", "-t", ":.0"]),
            ],
            &[
                Run(&["set", "-g", "remain-on-exit", "on"]),
                Run(&["splitw", "-dW", "exit 5"]),
                Run(&["kill-pane", "-a", "-t", ":.0"]),
                Run(&["set", "-gu", "remain-on-exit"]),
            ],
        ],
    );
    assert!(want[0][0].starts_with("status 7 "), "{want:?}");
    assert!(
        want[4].iter().any(|l| l.starts_with("bg status 129 ")),
        "{want:?}"
    );
}

/// confirm-before and command-prompt on the attached client: answers,
/// templates, several prompts, the prompt types, and errors.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "predates the lint; splitting it up is separate work"
)]
fn prompts_answers_templates_and_types() {
    let dir = files("prompts", &[]);
    let want = like_3_8(
        &dir,
        &[
            &[Run(&["confirm-before", "-b", "set -ga @log y"]), Type(b"y")],
            &[Run(&["confirm-before", "-b", "set -ga @log y"]), Type(b"n")],
            &[
                Run(&["confirm-before", "-b", "-y", "set -ga @log y"]),
                Type(b"\r"),
            ],
            &[
                Run(&["confirm-before", "-b", "set -ga @log y"]),
                Type(b"\r"),
            ],
            &[
                Run(&["confirm-before", "-b", "-c", "x", "set -ga @log x"]),
                Type(b"x"),
            ],
            &[Run(&["confirm-before", "-b", "-c", "xy", "set -ga @log x"])],
            &[Run(&[
                "confirm-before",
                "-b",
                "-c",
                "\x01",
                "set -ga @log x",
            ])],
            &[
                Run(&["confirm-before", "-b", "-p", "sure?", "set -ga @log p"]),
                Type(b"y"),
            ],
            &[Run(&["confirm-before", "-b", "bad-command"])],
            &[Run(&["confirm-before", "-b", "set -ga @log '"])],
            &[
                Run(&["confirm-before", "-b", "set -ga @log 1; set -ga @log +2"]),
                Type(b"y"),
            ],
            &[
                Run(&["command-prompt", "-b", "set -ga @log '%1'"]),
                Type(b"abc\r"),
            ],
            &[
                Run(&[
                    "command-prompt",
                    "-b",
                    "-p",
                    "one,two",
                    "set -ga @log '%1-%2'",
                ]),
                Type(b"x\ry\r"),
            ],
            &[
                Run(&["command-prompt", "-b", "-I", "pre", "set -ga @log '%%'"]),
                Type(b"x\r"),
            ],
            &[
                Run(&["command-prompt", "-b", "-1", "set -ga @log '%1'"]),
                Type(b"q"),
            ],
            &[
                Run(&["command-prompt", "-b", "-N", "set -ga @log '%1'"]),
                Type(b"12a\r"),
            ],
            &[
                Run(&["command-prompt", "-b", "-k", "set -ga @log '%1'"]),
                Type(b"\x1b[A"),
                Pause(600),
            ],
            &[
                Run(&["command-prompt", "-b", "-i", "set -ga @log '[%1]'"]),
                Type(b"ab\r"),
            ],
            &[
                Run(&[
                    "command-prompt",
                    "-b",
                    "-l",
                    "-p",
                    "a,b",
                    "set -ga @log '%1'",
                ]),
                Type(b"z\r"),
            ],
            &[Run(&[
                "command-prompt",
                "-b",
                "-T",
                "bogus",
                "set -ga @log x",
            ])],
            &[
                Run(&["command-prompt", "-b", "-T", "search", "set -ga @log '%1'"]),
                Type(b"s\r"),
            ],
            &[
                Run(&["command-prompt", "-b", "bad-command %1"]),
                Type(b"x\r"),
            ],
            &[
                Run(&[
                    "command-prompt",
                    "-b",
                    "-F",
                    "set -ga @log '#{session_name}%1'",
                ]),
                Type(b"x\r"),
            ],
            &[
                Run(&["command-prompt", "-b", "set -ga @log '%1'"]),
                Type(b"\x1b"),
                Pause(700),
            ],
            &[
                Run(&["command-prompt", "-b", "set -ga @log '%1'"]),
                Run(&["command-prompt", "-b", "set -ga @log 'second %1'"]),
                Type(b"x\r"),
            ],
            &[
                Run(&["command-prompt", "-b"]),
                Type(b"set -ga @log typed\r"),
            ],
        ],
    );
    assert_eq!(
        want[0].last().map(String::as_str),
        Some("log y"),
        "{want:?}"
    );
}
