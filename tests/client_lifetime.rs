//! Clients that go away while something waits on them, checked against
//! tmux 3.8.
//!
//! In C a client that something waits on (a queue item, a file, a job,
//! a popup) holds a reference that keeps its memory, and the code that
//! runs later checks whether the client is dead. tmux-rs is replacing
//! those references with client IDs. Every case here runs the same steps
//! on a server of 3.8 and on one of this build: start something that
//! waits on a client, take the client away (detach, kill its process,
//! close its terminal), wait, and then look at the server. What it
//! answers must be the same, and the server must still be there.
//!
//! The second part is about commands that wait on their queue item
//! (run-shell, if-shell, source-file, display-popup -E, the prompts,
//! display-panes, wait-for): run to their end, and with what they wait
//! on taken away.
//!
//! Panes run `sleep`, never a shell.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use super::harness::{self, PtyClient, TmuxTestHarness};

const T: Duration = Duration::from_secs(5);

fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// A server of one binary, with a session `main` whose pane sleeps.
struct Server {
    h: TmuxTestHarness,
    bin: PathBuf,
}

impl Server {
    fn start(bin: &Path) -> Self {
        let mut h = TmuxTestHarness::with_bin(bin);
        h.new_session()
            .args(["-s", "main", "-x", "80", "-y", "24", "exec sleep 1000"])
            .run()
            .assert_success();
        h.wait_ready(T);
        Self {
            h,
            bin: bin.to_path_buf(),
        }
    }

    /// Runs a command and returns its exit status, output and errors
    /// as one line.
    fn run(&self, args: &[&str]) -> String {
        let r = self.h.cmd().args(args).run();
        format!(
            "{} [{}] [{}]",
            if r.success() { "ok" } else { "failed" },
            r.stdout_trimmed(),
            r.stderr_str().trim()
        )
    }

    /// A command that may wait, run on with the given stdin and
    /// stdout.
    fn spawn(&self, args: &[&str], stdin: Stdio, stdout: Stdio) -> Child {
        Command::new(&self.bin)
            .args(["-S", self.h.socket_path(), "-f/dev/null"])
            .args(args)
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .stdin(stdin)
            .stdout(stdout)
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn a client")
    }

    fn names(&self) -> Vec<String> {
        let r = self
            .h
            .cmd()
            .args(["list-clients", "-F", "#{client_name}"])
            .run();
        r.stdout_lines()
    }

    /// Attaches a client on a terminal to `target` and returns it with
    /// its name.
    fn attach(&self, target: &str) -> (PtyClient, String) {
        let before = self.names();
        let (client, _) =
            PtyClient::spawn_bin(&self.h, &self.bin, &["attach", "-t", target], 80, 24, &[]);
        let mut name = None;
        for _ in 0..50 {
            name = self.names().into_iter().find(|n| !before.contains(n));
            if name.is_some() {
                break;
            }
            pause(50);
        }
        (client, name.expect("the client attached"))
    }

    /// What every case looks at in the end: whether the server answers,
    /// the sessions of the clients left and the control clients among
    /// them.
    fn state(&self) -> Vec<String> {
        let mut clients = self
            .h
            .cmd()
            .args([
                "list-clients",
                "-F",
                "#{client_session} control=#{client_control_mode}",
            ])
            .run()
            .stdout_lines();
        clients.sort();
        let mut out = vec![self.run(&["list-sessions", "-F", "#{session_name}"])];
        out.extend(clients.into_iter().map(|c| format!("client {c}")));
        out
    }

    /// A global user option, or "unset".
    fn option(&self, name: &str) -> String {
        let r = self.h.cmd().args(["show", "-gv", name]).run();
        if r.success() {
            r.stdout_trimmed()
        } else {
            "unset".into()
        }
    }
}

/// Kills a waiting command's process and says how it had ended, if it
/// had.
fn finish(mut child: Child) -> String {
    match child.try_wait().expect("try_wait") {
        Some(status) => format!("exited {:?}", status.code()),
        None => {
            let _ = child.kill();
            let _ = child.wait();
            "still waiting".into()
        }
    }
}

/// Runs `case` on 3.8 and on the server under test, wants the same
/// answers from both, and returns them.
fn like_3_8(case: fn(&Server) -> Vec<String>) -> Vec<String> {
    let want = case(&Server::start(&harness::reference_bin()));
    let got = case(&Server::start(&harness::server_bin()));
    eprintln!("outcome: {want:?}");
    assert_eq!(got, want, "this build (left) and 3.8 (right) differ");
    assert!(
        got.iter().any(|l| l.starts_with("ok [main")),
        "the server is gone: {got:?}"
    );
    got
}

/// source-file - waits for the client's stdin. The client is killed
/// with half a command list sent: nothing of it runs.
#[test]
fn source_file_from_stdin_client_killed() {
    let got = like_3_8(|s| {
        let mut c = s.spawn(&["source-file", "-"], Stdio::piped(), Stdio::null());
        c.stdin
            .as_mut()
            .unwrap()
            .write_all(b"set -g @a 1\n")
            .unwrap();
        pause(300);
        let ended = finish(c);
        pause(300);
        let mut out = s.state();
        out.push(ended);
        out.push(s.option("@a"));
        out
    });
    assert!(got.contains(&"still waiting".to_string()), "{got:?}");
}

/// load-buffer - waits for stdin, the client is killed first.
#[test]
fn load_buffer_from_stdin_client_killed() {
    let got = like_3_8(|s| {
        let mut c = s.spawn(
            &["load-buffer", "-b", "lost", "-"],
            Stdio::piped(),
            Stdio::null(),
        );
        c.stdin.as_mut().unwrap().write_all(b"partial").unwrap();
        pause(300);
        let ended = finish(c);
        pause(300);
        let mut out = s.state();
        out.push(ended);
        out.push(s.run(&["list-buffers", "-F", "#{buffer_name}"]));
        out
    });
    assert!(got.contains(&"still waiting".to_string()), "{got:?}");
}

/// save-buffer - writes more than a pipe holds to a client that never
/// reads, and the client is killed during the write.
#[test]
fn save_buffer_to_stdout_client_killed() {
    let got = like_3_8(|s| {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("big");
        std::fs::write(&file, vec![b'x'; 2 << 20]).unwrap();
        s.run(&["load-buffer", "-b", "big", file.to_str().unwrap()]);
        let c = s.spawn(
            &["save-buffer", "-b", "big", "-"],
            Stdio::null(),
            Stdio::piped(),
        );
        pause(500);
        let ended = finish(c);
        pause(300);
        let mut out = s.state();
        out.push(ended);
        out.push(s.run(&["list-buffers", "-F", "#{buffer_name} #{buffer_size}"]));
        out
    });
    assert!(got.contains(&"still waiting".to_string()), "{got:?}");
}

/// run-shell without -b waits for its job. The client is killed while
/// it runs: does the rest of its command list run?
#[test]
fn run_shell_client_killed() {
    like_3_8(|s| {
        let c = s.spawn(
            &["run-shell", "sleep 1", ";", "set", "-g", "@after", "yes"],
            Stdio::null(),
            Stdio::null(),
        );
        pause(300);
        let ended = finish(c);
        pause(1500);
        let mut out = s.state();
        out.push(ended);
        out.push(s.option("@after"));
        out
    });
}

/// if-shell without -b, the client killed before the condition ends.
#[test]
fn if_shell_client_killed() {
    like_3_8(|s| {
        let c = s.spawn(
            &["if-shell", "sleep 1", "set -g @if yes", "set -g @if no"],
            Stdio::null(),
            Stdio::null(),
        );
        pause(300);
        let ended = finish(c);
        pause(1500);
        let mut out = s.state();
        out.push(ended);
        out.push(s.option("@if"));
        out
    });
}

/// A command bound to a key waits on run-shell, and the client that
/// pressed the key is killed.
#[test]
fn key_command_client_killed() {
    like_3_8(|s| {
        s.run(&[
            "bind",
            "x",
            "run-shell",
            "sleep 1",
            ";",
            "set",
            "-g",
            "@key",
            "yes",
        ]);
        let (mut c, _) = s.attach("main");
        c.write(b"\x02x");
        pause(300);
        c.kill();
        pause(1500);
        let mut out = s.state();
        out.push(s.option("@key"));
        out
    });
}

/// display-popup -E waits while its popup is open, and the popup's
/// client is detached.
#[test]
fn popup_client_detached() {
    let got = like_3_8(|s| {
        let (_c, name) = s.attach("main");
        let p = s.spawn(
            &["display-popup", "-E", "-c", &name, "sleep 1000"],
            Stdio::null(),
            Stdio::null(),
        );
        pause(500);
        let mut out = vec![s.run(&["detach-client", "-t", &name])];
        pause(500);
        out.extend(s.state());
        out.push(finish(p));
        out
    });
    assert!(got[0].starts_with("ok"), "{got:?}");
}

/// The same with the popup's client killed.
#[test]
fn popup_client_killed() {
    like_3_8(|s| {
        let (mut c, name) = s.attach("main");
        let p = s.spawn(
            &["display-popup", "-E", "-c", &name, "sleep 1000"],
            Stdio::null(),
            Stdio::null(),
        );
        pause(500);
        c.kill();
        pause(500);
        let mut out = s.state();
        out.push(finish(p));
        out
    });
}

/// The same with the popup's client's terminal closed.
#[test]
fn popup_client_terminal_closed() {
    like_3_8(|s| {
        let (mut c, name) = s.attach("main");
        let p = s.spawn(
            &["display-popup", "-E", "-c", &name, "sleep 1000"],
            Stdio::null(),
            Stdio::null(),
        );
        pause(500);
        c.close_terminal();
        pause(800);
        let mut out = s.state();
        out.push(finish(p));
        out
    });
}

/// A menu opened by a client that then detaches. In 3.8 the menu
/// belongs to the window: a client that attaches later still has it,
/// and its key runs the item's command.
#[test]
fn menu_client_detached() {
    like_3_8(|s| {
        let (_a, name) = s.attach("main");
        let m = s.spawn(
            &[
                "display-menu",
                "-c",
                &name,
                "-x",
                "0",
                "-y",
                "0",
                "item",
                "a",
                "set -g @menu a",
            ],
            Stdio::null(),
            Stdio::null(),
        );
        pause(500);
        let mut out = vec![s.run(&["detach-client", "-t", &name])];
        pause(300);
        let (mut b, _) = s.attach("main");
        pause(300);
        b.write(b"a");
        pause(500);
        out.extend(s.state());
        out.push(finish(m));
        out.push(s.option("@menu"));
        out
    });
}

/// command-prompt -b on a client that is killed while the prompt is
/// open.
#[test]
fn prompt_client_killed() {
    like_3_8(|s| {
        let (mut c, name) = s.attach("main");
        let mut out = vec![s.run(&["command-prompt", "-b", "-t", &name, "set -g @prompt '%%'"])];
        pause(300);
        c.write(b"typed");
        pause(200);
        c.kill();
        pause(500);
        out.extend(s.state());
        out.push(s.option("@prompt"));
        out
    });
}

/// choose-client showing only the second client (a filter, because
/// the choose modes do not sort as 3.8 yet, F1b), then the second
/// client is killed. The tree is rebuilt when the status line is drawn
/// (forced here with refresh-client -S, otherwise it depends on what
/// else redraws): the filter matches nothing, so the tree shows every
/// client again, and Enter detaches the first one.
#[test]
fn choose_client_chosen_client_killed() {
    let got = like_3_8(|s| {
        let (mut a, first) = s.attach("main");
        let (mut b, name) = s.attach("main");
        pause(300);
        let filter = format!("#{{==:#{{client_name}},{name}}}");
        s.run(&["choose-client", "-t", "main", "-f", &filter]);
        pause(500);
        b.kill();
        s.h.wait_for("#{session_attached}", |n| n == "1", T);
        s.run(&["refresh-client", "-S", "-t", &first]);
        pause(500);
        a.write(b"\r");
        pause(500);
        let mut out = s.state();
        out.push(format!("first alive {}", a.is_alive()));
        out
    });
    assert!(got.contains(&"first alive false".to_string()), "{got:?}");
}

/// The same with the second client detached by detach-client -a from
/// the first one, and Enter before anything rebuilds the tree: the line
/// names a client that is gone, so Enter finds none and the first one
/// stays. The status line is off, so nothing redraws it.
#[test]
fn choose_client_after_detach_all() {
    let got = like_3_8(|s| {
        s.run(&["set", "-g", "status", "off"]);
        let (mut a, first) = s.attach("main");
        let (_b, name) = s.attach("main");
        pause(300);
        let filter = format!("#{{==:#{{client_name}},{name}}}");
        s.run(&["choose-client", "-t", "main", "-f", &filter]);
        pause(500);
        let mut out = vec![s.run(&["detach-client", "-a", "-t", &first])];
        pause(500);
        a.write(b"\r");
        pause(500);
        out.extend(s.state());
        out.push(format!("first alive {}", a.is_alive()));
        out
    });
    assert!(got.contains(&"first alive true".to_string()), "{got:?}");
}

/// choose-client from the first client showing only the second (a
/// filter, as the clients' names differ between runs), then `keys`
/// typed at the first: the state, and whether the second is alive. x
/// and z are not tested: they hang up the client's parent (this test)
/// and stop the client.
fn choose_client_keys(s: &Server, keys: &[u8]) -> Vec<String> {
    let (mut a, _) = s.attach("main");
    let (mut b, name) = s.attach("main");
    pause(300);
    let filter = format!("#{{==:#{{client_name}},{name}}}");
    s.run(&["choose-client", "-t", "main", "-f", &filter]);
    pause(500);
    a.write(keys);
    pause(500);
    let mut out = s.state();
    out.push(format!("second alive {}", b.is_alive()));
    out
}

/// d detaches the current client.
#[test]
fn choose_client_detaches_like_3_8() {
    let got = like_3_8(|s| choose_client_keys(s, b"d"));
    assert!(got.contains(&"second alive false".to_string()), "{got:?}");
}

/// D detaches the tagged clients.
#[test]
fn choose_client_detaches_the_tagged_like_3_8() {
    let got = like_3_8(|s| choose_client_keys(s, b"tD"));
    assert!(got.contains(&"second alive false".to_string()), "{got:?}");
}

/// D with nothing tagged detaches nothing.
#[test]
fn choose_client_detaches_nothing_untagged_like_3_8() {
    let got = like_3_8(|s| choose_client_keys(s, b"D"));
    assert!(got.contains(&"second alive true".to_string()), "{got:?}");
}

/// A #() job started for a client's status line, the client killed
/// before the job ends.
#[test]
fn format_job_client_killed() {
    like_3_8(|s| {
        s.run(&["set", "-g", "status-right", "#(sleep 1; echo job)"]);
        s.run(&["set", "-g", "status-interval", "1"]);
        let (mut c, _) = s.attach("main");
        pause(200);
        c.kill();
        pause(1500);
        s.state()
    });
}

/// wait-for from a client that is killed while it waits, then the
/// channel is signalled.
#[test]
fn wait_for_client_killed() {
    like_3_8(|s| {
        let c = s.spawn(&["wait-for", "chan"], Stdio::null(), Stdio::null());
        pause(300);
        let ended = finish(c);
        pause(300);
        let mut out = s.state();
        out.push(ended);
        out.push(s.run(&["wait-for", "-S", "chan"]));
        out.push(s.run(&["wait-for", "-L", "chan"]));
        out.push(s.run(&["wait-for", "-U", "chan"]));
        out
    });
}

/// A control client whose input ends with a command still running:
/// the queued command after it.
#[test]
fn control_client_input_ends_with_queue() {
    like_3_8(|s| {
        let mut c = s.spawn(
            &["-C", "attach", "-t", "main"],
            Stdio::piped(),
            Stdio::null(),
        );
        c.stdin
            .take()
            .unwrap()
            .write_all(b"run-shell 'sleep 1'\nset -g @control yes\n")
            .unwrap();
        pause(1800);
        let ended = finish(c);
        let mut out = s.state();
        out.push(ended);
        out.push(s.option("@control"));
        out
    });
}

/// A control client killed inside a %begin block.
#[test]
fn control_client_killed_in_block() {
    like_3_8(|s| {
        let mut c = s.spawn(
            &["-C", "attach", "-t", "main"],
            Stdio::piped(),
            Stdio::null(),
        );
        c.stdin
            .as_mut()
            .unwrap()
            .write_all(b"run-shell 'sleep 1'\nset -g @block yes\n")
            .unwrap();
        pause(300);
        let ended = finish(c);
        pause(1500);
        let mut out = s.state();
        out.push(ended);
        out.push(s.option("@block"));
        out
    });
}

/// One command list detaches a client and then switches another.
#[test]
fn switch_client_after_detach_in_one_list() {
    like_3_8(|s| {
        s.run(&["new-session", "-d", "-s", "other", "exec sleep 1000"]);
        let (_a, a) = s.attach("main");
        let (_b, b) = s.attach("main");
        let mut out = vec![s.run(&[
            "detach-client",
            "-t",
            &a,
            ";",
            "switch-client",
            "-c",
            &b,
            "-t",
            "other",
        ])];
        pause(300);
        out.extend(s.state());
        out
    });
}

/// One command list detaches a client and then switches the same one.
#[test]
fn switch_client_detached_in_the_same_list() {
    like_3_8(|s| {
        s.run(&["new-session", "-d", "-s", "other", "exec sleep 1000"]);
        let (_a, a) = s.attach("main");
        let mut out = vec![s.run(&[
            "detach-client",
            "-t",
            &a,
            ";",
            "switch-client",
            "-c",
            &a,
            "-t",
            "other",
        ])];
        pause(300);
        out.extend(s.state());
        out
    });
}

/// A tree mode's menu (a right click on a line) outlives the client that
/// opened it, because a menu belongs to its window. The client is
/// killed, another attaches and chooses an item: the item's command runs
/// for a client that is gone.
#[test]
fn tree_menu_client_killed() {
    let got = like_3_8(|s| {
        s.run(&["set", "-g", "mouse", "on"]);
        let (mut a, _) = s.attach("main");
        pause(300);
        s.run(&["choose-tree", "-t", "main"]);
        pause(500);
        let _ = a.read_until_quiet(Duration::from_millis(200));
        a.mouse(2, 4, 0, true);
        a.mouse(2, 4, 0, false);
        pause(700);
        let shown = String::from_utf8_lossy(&a.read_until_quiet(Duration::from_millis(200)))
            .contains("Cancel");
        a.kill();
        pause(500);
        let (mut b, _) = s.attach("main");
        pause(500);
        b.write(b"t");
        pause(500);
        let mut out = s.state();
        out.push(format!("second alive {}", b.is_alive()));
        out.push(format!("menu shown {shown}"));
        out
    });
    assert!(got.contains(&"menu shown true".to_string()), "{got:?}");
}

/// run-shell -b from a key, without -t: the output goes to the active
/// pane of the client's session, even when a client of another session
/// typed after it (so that session would be chosen without a client).
#[test]
fn run_shell_background_output_goes_to_the_clients_pane() {
    let got = like_3_8(|s| {
        s.run(&["new-session", "-d", "-s", "other", "exec sleep 1000"]);
        s.run(&["bind", "x", "run-shell", "-b", "sleep 1; echo out"]);
        let (mut a, _) = s.attach("main");
        let (mut b, _) = s.attach("other");
        pause(300);
        a.write(b"\x02x");
        pause(500);
        b.write(b"z");
        pause(1200);
        let mut out = s.state();
        for target in ["main", "other"] {
            out.push(s.run(&[
                "display",
                "-p",
                "-t",
                target,
                "#{session_name} #{pane_mode}",
            ]));
        }
        out
    });
    assert!(got.iter().any(|l| l.contains("main view-mode")), "{got:?}");
}

/// While the configuration loads, new sessions take the directory of
/// the client that started the server. When that client is killed, the
/// next client's command waits until the configuration is done and the
/// session takes that client's own directory.
#[test]
fn config_client_killed_while_loading() {
    let outcome = |bin: &Path, kill: bool| {
        let dir = tempfile::tempdir().expect("temp dir");
        let (first, second) = (dir.path().join("first"), dir.path().join("second"));
        std::fs::create_dir(&first).expect("mkdir");
        std::fs::create_dir(&second).expect("mkdir");
        let conf = dir.path().join("conf");
        // The configuration loads until the test creates `go`.
        let (started, go) = (dir.path().join("started"), dir.path().join("go"));
        std::fs::write(
            &conf,
            format!(
                "run-shell 'touch {}; while [ ! -e {} ]; do sleep 0.02; done'\nset -g @loaded yes\n",
                started.display(),
                go.display()
            ),
        )
        .expect("write config");
        let socket = dir.path().join("socket");
        let client = |cwd: &Path, args: &[&str]| {
            let mut c = Command::new(bin);
            c.arg("-S")
                .arg(&socket)
                .args(args)
                .current_dir(cwd)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", dir.path())
                .env("SHELL", "/bin/sh")
                .env("TERM", "screen")
                .stdin(Stdio::null());
            c
        };
        let mut a = client(&first, &["-f"])
            .arg(&conf)
            .args(["new-session", "-d", "-s", "a", "exec sleep 1000"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the first client");
        // The first client starts the server, which is its client before
        // the configuration starts to load. Without waiting, the second
        // client could start a server of its own (ENG-359).
        harness::wait_until("the configuration to load", Duration::from_secs(10), || {
            if started.exists() { Ok(()) } else { Err(()) }
        });
        if kill {
            a.kill().expect("kill the first client");
            let _ = a.wait();
        }
        let mut b = client(&second, &["-f/dev/null"])
            .args([
                "new-session",
                "-d",
                "-s",
                "b",
                "-P",
                "-F",
                "#{session_path} loaded=#{@loaded}",
                "exec sleep 1000",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn the second client");
        // Without the kill the second client's command does not wait for
        // the configuration. With it, the command waits, and is given a
        // second to show that before the configuration ends (it ends the
        // same way if the command comes later).
        let start = std::time::Instant::now();
        while b.try_wait().expect("poll the second client").is_none()
            && (!kill || start.elapsed() < Duration::from_secs(1))
        {
            pause(10);
        }
        std::fs::write(&go, "").expect("write go");
        let b = b.wait_with_output().expect("run the second client");
        let _ = a.wait();
        // The temporary directory may be under a symbolic link (/var is
        // /private/var on macOS) and the session path is the resolved one.
        let real = dir.path().canonicalize().expect("canonicalize temp dir");
        let out = String::from_utf8_lossy(&b.stdout).replace(&*real.to_string_lossy(), "DIR");
        let _ = client(&second, &["-f/dev/null", "kill-server"]).output();
        out.trim().to_string()
    };
    let mut seen = Vec::new();
    for kill in [false, true] {
        let want = outcome(&harness::reference_bin(), kill);
        let got = outcome(&harness::server_bin(), kill);
        assert_eq!(got, want, "kill {kill}");
        seen.push(want);
    }
    assert_eq!(seen, ["DIR/first loaded=", "DIR/second loaded=yes"]);
}

// Waiting commands. A command that waits (run-shell, if-shell,
// source-file, display-popup -E, the prompts, display-panes, wait-for)
// keeps its queue item and continues it later. These cases run each
// kind of waiter to its end, and take away what it waits on: the
// client that sent it, the pane it runs in, the popup.

/// run-shell, if-shell and run-shell -d in one list from a plain
/// client, each waiting in turn: the list runs to its end.
#[test]
fn waiting_commands_continue() {
    let got = like_3_8(|s| {
        let mut out = vec![s.run(&[
            "run-shell",
            "sleep 0.3",
            ";",
            "if-shell",
            "sleep 0.3",
            "set -g @if yes",
            ";",
            "run-shell",
            "-d",
            "0.3",
            "true",
            ";",
            "set",
            "-g",
            "@all",
            "yes",
        ])];
        out.extend(s.state());
        out.push(s.option("@if"));
        out.push(s.option("@all"));
        out
    });
    assert!(got.contains(&"yes".to_string()), "{got:?}");
}

/// run-shell -t runs in a pane that is killed while it waits.
#[test]
fn run_shell_pane_killed() {
    like_3_8(|s| {
        s.run(&["new-window", "-d", "-t", "main:5", "exec sleep 1000"]);
        let c = s.spawn(
            &[
                "run-shell",
                "-t",
                "main:5",
                "sleep 1; echo out",
                ";",
                "set",
                "-g",
                "@after",
                "yes",
            ],
            Stdio::null(),
            Stdio::null(),
        );
        pause(300);
        let mut out = vec![s.run(&["kill-window", "-t", "main:5"])];
        pause(1500);
        out.extend(s.state());
        out.push(finish(c));
        out.push(s.option("@after"));
        out
    });
}

/// display-popup -E whose command ends by itself: the list goes on.
#[test]
fn popup_command_ends() {
    let got = like_3_8(|s| {
        let (_c, name) = s.attach("main");
        let p = s.spawn(
            &[
                "display-popup",
                "-E",
                "-c",
                &name,
                "sleep 0.5",
                ";",
                "set",
                "-g",
                "@after",
                "yes",
            ],
            Stdio::null(),
            Stdio::null(),
        );
        pause(1500);
        let mut out = s.state();
        out.push(finish(p));
        out.push(s.option("@after"));
        out
    });
    assert!(got.contains(&"yes".to_string()), "{got:?}");
}

/// display-popup -E closed by display-popup -C while it waits.
#[test]
fn popup_closed_while_waiting() {
    like_3_8(|s| {
        let (_c, name) = s.attach("main");
        let p = s.spawn(
            &[
                "display-popup",
                "-E",
                "-c",
                &name,
                "sleep 1000",
                ";",
                "set",
                "-g",
                "@after",
                "yes",
            ],
            Stdio::null(),
            Stdio::null(),
        );
        pause(500);
        let mut out = vec![s.run(&["display-popup", "-C", "-c", &name])];
        pause(500);
        out.extend(s.state());
        out.push(finish(p));
        out.push(s.option("@after"));
        out
    });
}

/// confirm-before without -b waits for the answer. `kill` says
/// whether the client that sent it is killed before the answer.
fn confirm_before(kill: bool) -> Vec<String> {
    let case = if kill {
        |s: &Server| confirm_case(s, true)
    } else {
        |s: &Server| confirm_case(s, false)
    };
    like_3_8(case)
}

fn confirm_case(s: &Server, kill: bool) -> Vec<String> {
    let (mut c, name) = s.attach("main");
    let p = s.spawn(
        &[
            "confirm-before",
            "-t",
            &name,
            "set -g @confirmed yes",
            ";",
            "set",
            "-g",
            "@after",
            "yes",
        ],
        Stdio::null(),
        Stdio::null(),
    );
    pause(500);
    let mut waiting = Some(p);
    let ended = if kill {
        finish(waiting.take().unwrap())
    } else {
        String::new()
    };
    pause(200);
    c.write(b"y");
    pause(500);
    let mut out = s.state();
    out.push(waiting.map_or(ended, finish));
    out.push(s.option("@confirmed"));
    out.push(s.option("@after"));
    out
}

#[test]
fn confirm_before_answered() {
    let got = confirm_before(false);
    assert!(got.contains(&"yes".to_string()), "{got:?}");
}

/// The answer's commands go after the sender's waiting item, in a
/// queue that never runs again, so neither option is set.
#[test]
fn confirm_before_sender_killed() {
    let got = confirm_before(true);
    assert!(got.contains(&"still waiting".to_string()), "{got:?}");
}

/// command-prompt without -b waits for the prompt to close, and the
/// client that sent it is killed first. As with confirm-before, the
/// commands go to the dead client's queue and never run.
#[test]
fn command_prompt_sender_killed() {
    let got = like_3_8(|s| {
        let (mut c, name) = s.attach("main");
        let p = s.spawn(
            &[
                "command-prompt",
                "-t",
                &name,
                "set -g @prompt '%%'",
                ";",
                "set",
                "-g",
                "@after",
                "yes",
            ],
            Stdio::null(),
            Stdio::null(),
        );
        pause(500);
        let ended = finish(p);
        pause(200);
        c.write(b"typed\r");
        pause(500);
        let mut out = s.state();
        out.push(ended);
        out.push(s.option("@prompt"));
        out.push(s.option("@after"));
        out
    });
    assert!(got.contains(&"still waiting".to_string()), "{got:?}");
}

/// display-panes from a client that is gone before a pane is chosen.
/// It is a pane mode in 3.8 and does not keep its sender waiting, and
/// the choice runs from the attached client that typed it.
#[test]
fn display_panes_sender_killed() {
    let got = like_3_8(|s| {
        s.run(&["set", "-g", "display-panes-time", "5000"]);
        let (mut c, _name) = s.attach("main");
        let p = s.spawn(
            &[
                "display-panes",
                "-t",
                "main",
                "set -g @chosen '%%'",
                ";",
                "set",
                "-g",
                "@after",
                "yes",
            ],
            Stdio::null(),
            Stdio::null(),
        );
        pause(500);
        let ended = finish(p);
        pause(200);
        c.write(b"0");
        pause(500);
        let mut out = s.state();
        out.push(ended);
        out.push(s.option("@chosen"));
        out.push(s.option("@after"));
        out
    });
    assert!(got.iter().any(|l| l.starts_with('%')), "{got:?}");
}

/// wait-for -L waits for a locked channel, and is killed while it
/// waits. The lock then passes on as if it had never asked.
#[test]
fn wait_for_locker_killed() {
    let got = like_3_8(|s| {
        let mut out = vec![s.run(&["wait-for", "-L", "chan"])];
        let b = s.spawn(&["wait-for", "-L", "chan"], Stdio::null(), Stdio::null());
        pause(300);
        out.push(finish(b));
        pause(300);
        out.push(s.run(&["wait-for", "-U", "chan"]));
        let c = s.spawn(&["wait-for", "-L", "chan"], Stdio::null(), Stdio::null());
        pause(500);
        out.push(finish(c));
        out.extend(s.state());
        out
    });
    assert!(got.iter().any(|l| l.starts_with("exited")), "{got:?}");
}

/// wait-for -E waits for an event and is killed. The event fires
/// after it, and a second waiter still gets the next one.
#[test]
fn wait_for_event_waiter_killed() {
    let got = like_3_8(|s| {
        let a = s.spawn(
            &["wait-for", "-E", "session-renamed"],
            Stdio::null(),
            Stdio::null(),
        );
        pause(300);
        let mut out = vec![finish(a)];
        pause(200);
        out.push(s.run(&["rename-session", "-t", "main", "second"]));
        let b = s.spawn(
            &["wait-for", "-E", "session-renamed"],
            Stdio::null(),
            Stdio::null(),
        );
        pause(300);
        out.push(s.run(&["rename-session", "-t", "second", "main"]));
        pause(300);
        out.push(finish(b));
        out.extend(s.state());
        out
    });
    assert!(got.iter().any(|l| l.starts_with("exited")), "{got:?}");
}

/// source-file of a file whose first command waits. `kill` says
/// whether the client that sent it is killed while it waits.
fn source_file_waiting(kill: bool) -> Vec<String> {
    let case = if kill {
        |s: &Server| source_case(s, true)
    } else {
        |s: &Server| source_case(s, false)
    };
    like_3_8(case)
}

fn source_case(s: &Server, kill: bool) -> Vec<String> {
    let dir = tempfile::tempdir().expect("temp dir");
    let file = dir.path().join("conf");
    std::fs::write(&file, "run-shell 'sleep 1'\nset -g @sourced yes\n").expect("write file");
    let c = s.spawn(
        &[
            "source-file",
            &file.to_string_lossy(),
            ";",
            "set",
            "-g",
            "@after",
            "yes",
        ],
        Stdio::null(),
        Stdio::null(),
    );
    pause(300);
    let mut waiting = Some(c);
    let ended = if kill {
        finish(waiting.take().unwrap())
    } else {
        String::new()
    };
    pause(1500);
    let mut out = s.state();
    out.push(waiting.map_or(ended, finish));
    out.push(s.option("@sourced"));
    out.push(s.option("@after"));
    out
}

#[test]
fn source_file_with_waiting_command() {
    let got = source_file_waiting(false);
    assert!(got.contains(&"yes".to_string()), "{got:?}");
}

#[test]
fn source_file_with_waiting_command_sender_killed() {
    source_file_waiting(true);
}

/// A hook of the client's command waits, and the client is killed:
/// the hook's commands run in the client's queue.
#[test]
fn hook_waits_client_killed() {
    like_3_8(|s| {
        s.run(&[
            "set-hook",
            "-g",
            "after-new-window",
            "run-shell 'sleep 1' ; set -g @hook yes",
        ]);
        let c = s.spawn(
            &["new-window", "-d", "exec sleep 1000"],
            Stdio::null(),
            Stdio::null(),
        );
        pause(300);
        let ended = finish(c);
        pause(1500);
        let mut out = s.state();
        out.push(ended);
        out.push(s.option("@hook"));
        out
    });
}

/// A hook with no client waits in the global queue: the pane-exited
/// hook of a pane whose program ends by itself.
#[test]
fn global_queue_waits() {
    let got = like_3_8(|s| {
        s.run(&[
            "set-hook",
            "-g",
            "pane-exited",
            "run-shell 'sleep 0.5' ; set -g @global yes",
        ]);
        s.run(&["new-window", "-d", "sleep 0.3"]);
        pause(1800);
        let mut out = s.state();
        out.push(s.option("@global"));
        out
    });
    assert!(got.contains(&"yes".to_string()), "{got:?}");
}
