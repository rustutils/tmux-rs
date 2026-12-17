use std::io::Write;
use std::os::unix::fs::symlink;
use std::time::Duration;

use harness::{PtyClient, TmuxTestHarness};

use super::harness;

// ---------------------------------------------------------------------------
// source-file
// ---------------------------------------------------------------------------

#[test]
fn source_file_sets_option() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session().run().assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Write a config snippet that sets a user option
    let mut tmpfile = tempfile::NamedTempFile::new().expect("failed to create temp file");
    writeln!(tmpfile, "set -g @sourced_var sourced_ok").unwrap();

    tmux.cmd()
        .args(["source-file", &tmpfile.path().display().to_string()])
        .run()
        .assert_success();

    let val = tmux.query("#{@sourced_var}");
    assert_eq!(val, "sourced_ok");
}

#[test]
fn source_file_multiple_commands() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session().run().assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    let mut tmpfile = tempfile::NamedTempFile::new().expect("failed to create temp file");
    writeln!(tmpfile, "set -g @multi_a first").unwrap();
    writeln!(tmpfile, "set -g @multi_b second").unwrap();

    tmux.cmd()
        .args(["source-file", &tmpfile.path().display().to_string()])
        .run()
        .assert_success();

    assert_eq!(tmux.query("#{@multi_a}"), "first");
    assert_eq!(tmux.query("#{@multi_b}"), "second");
}

#[test]
fn source_file_nonexistent_fails() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session().run().assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    let result = tmux
        .cmd()
        .args([
            "source-file",
            "/tmp/tmux_rs_nonexistent_config_file_12345.conf",
        ])
        .run();
    result.assert_failure();
}

/// A directory of configuration files for the nesting tests: inc.conf
/// adds one to @n, seq<N>.conf sources it N times, self.conf sources
/// itself and verbose.conf sources inner.conf.
fn nesting_files() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let path = |name: &str| dir.path().join(name).display().to_string();
    std::fs::write(path("inc.conf"), "set -gF @n '#{e|+:#{@n},1}'\n").unwrap();
    for n in [10, 60] {
        let line = format!("source-file {}\n", path("inc.conf"));
        std::fs::write(path(&format!("seq{n}.conf")), line.repeat(n)).unwrap();
    }
    std::fs::write(
        path("self.conf"),
        format!("source-file {}\n", path("self.conf")),
    )
    .unwrap();
    std::fs::write(path("inner.conf"), "display -p inner\n").unwrap();
    std::fs::write(
        path("verbose.conf"),
        format!("source-file {}\ndisplay -p outer\n", path("inner.conf")),
    )
    .unwrap();
    dir
}

/// source-file nests at most 50 deep (3.8). Files sourced one after
/// another do not count against it.
#[test]
fn source_file_nesting_limit() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["sleep 1000"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    let dir = nesting_files();
    let path = |name: &str| dir.path().join(name).display().to_string();

    let r = tmux.cmd().args(["source-file", &path("self.conf")]).run();
    assert_eq!(r.stderr_str().trim(), "too many nested files");

    tmux.cmd()
        .args(["set", "-g", "@n", "0"])
        .run()
        .assert_success();
    tmux.cmd()
        .args(["source-file", &path("seq60.conf")])
        .run()
        .assert_success();
    assert_eq!(tmux.query("#{@n}"), "60");
}

/// While the configuration loads, 3.8 never lowers source-file's depth,
/// so a configuration that sources 60 files one after another stops at
/// the 50th. This build copies that.
#[test]
fn source_file_depth_during_startup_like_3_8() {
    let tmux = TmuxTestHarness::new();
    let dir = nesting_files();
    let path = |name: &str| dir.path().join(name).display().to_string();
    let start = format!(
        "set -g @n 0\n{}",
        std::fs::read_to_string(path("seq60.conf")).unwrap()
    );
    std::fs::write(path("start.conf"), start).unwrap();
    tmux.cmd()
        .args([
            &format!("-f{}", path("start.conf")),
            "new-session",
            "-d",
            "sleep 1000",
        ])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    assert_eq!(tmux.query("#{@n}"), "50");

    // Later the client's own depth counts, and the startup errors come
    // out with the next source-file.
    tmux.cmd()
        .args(["set", "-g", "@n", "0"])
        .run()
        .assert_success();
    let r = tmux.cmd().args(["source-file", &path("seq10.conf")]).run();
    r.assert_success();
    let printed = r.stdout_trimmed();
    assert!(
        printed.starts_with(&format!("{}:52: too many nested files", path("start.conf"))),
        "{printed}"
    );
    assert_eq!(printed.lines().count(), 10, "{printed}");
    assert_eq!(tmux.query("#{@n}"), "10");
}

/// source-file -v also prints the commands of the files that a verbose
/// file sources (3.8).
#[test]
fn source_file_verbose_reaches_nested_files() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["sleep 1000"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    let dir = nesting_files();
    let path = |name: &str| dir.path().join(name).display().to_string();

    let r = tmux
        .cmd()
        .args(["source-file", "-v", &path("verbose.conf")])
        .run();
    r.assert_success();
    let expected = format!(
        "{0}:1: source-file {1}\n{0}:2: display-message -p outer\n{1}:1: display-message -p inner\ninner\nouter",
        path("verbose.conf"),
        path("inner.conf")
    );
    assert_eq!(r.stdout_trimmed(), expected);
}

// ---------------------------------------------------------------------------
// pipe-pane
// ---------------------------------------------------------------------------

#[test]
fn pipe_pane_captures_output() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    let outfile = tempfile::NamedTempFile::new().expect("failed to create temp file");
    let outpath = outfile.path().display().to_string();

    // Pipe pane output to cat, writing to our temp file
    tmux.cmd()
        .args(["pipe-pane", &format!("cat > {outpath}")])
        .run()
        .assert_success();

    // Generate some output in the pane
    tmux.send_keys(&["echo pipe_test_marker", "Enter"])
        .assert_success();

    // Give pipe time to flush
    std::thread::sleep(Duration::from_millis(1000));

    // Turn off pipe-pane to flush
    tmux.cmd().args(["pipe-pane"]).run().assert_success();

    std::thread::sleep(Duration::from_millis(500));

    let content = std::fs::read_to_string(&outpath).unwrap_or_default();
    assert!(
        content.contains("pipe_test_marker"),
        "pipe output should contain marker, got:\n{content}"
    );
}

// ---------------------------------------------------------------------------
// display-panes
// ---------------------------------------------------------------------------

#[test]
fn display_panes_smoke_test() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Attach a PTY client so display-panes has a client to render on
    let _client = PtyClient::attach(&tmux, 80, 24);

    // display-panes should not error with an attached client
    let result = tmux.cmd().args(["display-panes"]).run();
    result.assert_success();
}

#[test]
fn display_panes_with_duration() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Attach a PTY client so display-panes has a client to render on
    let _client = PtyClient::attach(&tmux, 80, 24);

    // display-panes with a short duration
    let result = tmux.cmd().args(["display-panes", "-d", "100"]).run();
    result.assert_success();
}

// ---------------------------------------------------------------------------
// respawn-pane
// ---------------------------------------------------------------------------

#[test]
fn respawn_pane_after_exit() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Set remain-on-exit so pane stays around after process dies
    tmux.cmd()
        .args(["set-option", "-g", "remain-on-exit", "on"])
        .run()
        .assert_success();

    // Send exit to the shell
    tmux.send_keys(&["exit", "Enter"]).assert_success();

    // Wait for the shell to exit
    let start = std::time::Instant::now();
    loop {
        let dead = tmux.query("#{pane_dead}");
        if dead == "1" {
            break;
        }
        if start.elapsed() > Duration::from_secs(5) {
            panic!("pane did not die within timeout");
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    // Respawn the pane with a new command
    // exec, so the pane runs cat itself. Some /bin/sh (dash on Ubuntu)
    // run a lone command as a child, and the pane would show sh.
    tmux.cmd()
        .args(["respawn-pane", "exec cat"])
        .run()
        .assert_success();
    tmux.wait_for(
        "#{pane_current_command}",
        |c| c == "cat",
        Duration::from_secs(5),
    );

    let dead = tmux.query("#{pane_dead}");
    assert_eq!(dead, "0", "pane should be alive after respawn");

    let cmd = tmux.query("#{pane_current_command}");
    assert_eq!(cmd, "cat");
}

#[test]
fn respawn_pane_kill_flag() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24", "--", "sleep", "300"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Pane is alive (running sleep)
    let dead = tmux.query("#{pane_dead}");
    assert_eq!(dead, "0");

    // respawn-pane -k kills the existing process and starts a new one
    // exec, so the pane runs cat itself. Some /bin/sh (dash on Ubuntu)
    // run a lone command as a child, and the pane would show sh.
    tmux.cmd()
        .args(["respawn-pane", "-k", "exec cat"])
        .run()
        .assert_success();
    tmux.wait_for(
        "#{pane_current_command}",
        |c| c == "cat",
        Duration::from_secs(5),
    );

    let dead = tmux.query("#{pane_dead}");
    assert_eq!(dead, "0", "pane should be alive after respawn -k");

    let cmd = tmux.query("#{pane_current_command}");
    assert_eq!(cmd, "cat");
}

// ---------------------------------------------------------------------------
// attach-session
// ---------------------------------------------------------------------------

#[test]
fn attach_session_nonexistent_session_fails() {
    let tmux = TmuxTestHarness::new();

    // No server running at all -- attach should fail
    let result = tmux
        .cmd()
        .args(["attach-session", "-t", "nonexistent_session_xyz"])
        .run();
    result.assert_failure();
}

#[test]
fn attach_session_no_sessions_fails() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-s", "temp"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Kill all sessions
    tmux.cmd()
        .args(["kill-session", "-t", "temp"])
        .run()
        .assert_success();

    // Now attach should fail -- no sessions remain
    let result = tmux.cmd().args(["attach-session"]).run();
    result.assert_failure();
}

#[test]
fn attach_session_wrong_target_fails() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-s", "real"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Attaching to a nonexistent session should fail
    let result = tmux
        .cmd()
        .args(["attach-session", "-t", "does_not_exist"])
        .run();
    result.assert_failure();
}

// ---------------------------------------------------------------------------
// wait-for
// ---------------------------------------------------------------------------

#[test]
fn wait_for_signal() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Signal a channel (lock it first, then unlock)
    // -L locks, -U unlocks
    tmux.cmd()
        .args(["wait-for", "-L", "test_channel"])
        .run()
        .assert_success();

    tmux.cmd()
        .args(["wait-for", "-U", "test_channel"])
        .run()
        .assert_success();
}

#[test]
fn wait_for_signal_and_wake() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Use -S to signal a named channel.
    // When no one is waiting, this should still succeed without blocking.
    let result = tmux.cmd().args(["wait-for", "-S", "my_signal"]).run();
    result.assert_success();
}

#[test]
fn wait_for_lock_unlock_cycle() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Lock, then unlock -- should not deadlock since we do it sequentially
    // from outside the tmux session
    tmux.cmd()
        .args(["wait-for", "-L", "lock_ch"])
        .run()
        .assert_success();

    // Set a user option while holding the lock to prove we still have control
    tmux.cmd()
        .args(["set", "-g", "@lock_held", "yes"])
        .run()
        .assert_success();

    tmux.cmd()
        .args(["wait-for", "-U", "lock_ch"])
        .run()
        .assert_success();

    let val = tmux.query("#{@lock_held}");
    assert_eq!(val, "yes");
}

/// Jobs get PWD set to the directory they run in, as in C tmux. A
/// symbolic link shows it: the shell keeps a PWD that names its directory,
/// and without one it works out the real path.
#[test]
fn run_shell_sets_pwd() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["sleep 1000"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    let base = std::env::temp_dir().join(format!("tmux-pwd-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("real")).unwrap();
    symlink(base.join("real"), base.join("link")).unwrap();
    let link = base.join("link");
    let out = tmux
        .cmd()
        .args(["run-shell", "-c", link.to_str().unwrap(), "echo $PWD"])
        .run();
    let _ = std::fs::remove_dir_all(&base);
    out.assert_success();
    assert_eq!(out.stdout_trimmed(), link.to_str().unwrap());
}

/// A client killed while it waits in wait-for is released, and the
/// channel keeps working for other clients (upstream ed2b349c).
#[test]
fn wait_for_survives_killed_client() {
    let t = Duration::from_secs(5);
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["sleep 1000"])
        .run()
        .assert_success();
    tmux.wait_ready(t);
    let spawn_wait = || {
        std::process::Command::new(harness::client_bin())
            .args(["-S", tmux.socket_path(), "wait-for", "chan"])
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("VISUAL")
            .env_remove("EDITOR")
            .env("LANG", "C.UTF-8")
            .env_remove("LC_ALL")
            .env_remove("LC_CTYPE")
            .spawn()
            .unwrap()
    };
    let mut first = spawn_wait();
    std::thread::sleep(Duration::from_millis(300));
    first.kill().unwrap();
    first.wait().unwrap();

    tmux.cmd()
        .args(["wait-for", "-S", "chan"])
        .run()
        .assert_success();
    tmux.cmd().args(["has-session"]).run().assert_success();

    let mut second = spawn_wait();
    std::thread::sleep(Duration::from_millis(300));
    tmux.cmd()
        .args(["wait-for", "-S", "chan"])
        .run()
        .assert_success();
    let start = std::time::Instant::now();
    loop {
        if let Some(status) = second.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(start.elapsed() < t, "second waiter was not woken");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `\u` and `\U` escapes in a configuration file become UTF-8, and a
/// surrogate is an error, as in 3.8. One deliberate difference
/// (ENG-1033): 3.8 on glibc also takes values past U+10FFFF up to
/// U+7FFFFFFF and stores the old five and six byte forms, which are not
/// characters. tmux-rs refuses them like surrogates.
#[test]
fn unicode_escapes_like_3_8() {
    let escapes = [
        r"\u0041",
        r"\u00e9",
        r"\U0001F600",
        r"\U0010FFFF",
        r"\uD800",
        r"\uDFFF",
        r"\UFFFFFFFF",
        r"\u0000x",
        r"\u12",
        r"\u12g4",
    ];
    let beyond = [r"\U00110000", r"\U7FFFFFFF"];
    let dir = tempfile::tempdir().unwrap();
    let run = |bin: std::path::PathBuf, escapes: &[&str]| {
        let mut tmux = TmuxTestHarness::with_bin(bin);
        tmux.new_session().run().assert_success();
        escapes
            .iter()
            .enumerate()
            .map(|(i, escape)| {
                let path = dir.path().join(format!("{i}.conf"));
                std::fs::write(&path, format!("set -g @v \"[{escape}]\"\n")).unwrap();
                tmux.cmd().args(["set", "-gu", "@v"]).run();
                let r = tmux
                    .cmd()
                    .args(["source-file", path.to_str().unwrap()])
                    .run();
                let printed = r.stdout_str().replace(dir.path().to_str().unwrap(), "DIR");
                (escape.to_string(), printed, tmux.query("#{@v}"))
            })
            .collect::<Vec<_>>()
    };
    let want = run(harness::reference_bin(), &escapes);
    let got = run(harness::cargo_bin(), &escapes);
    assert_eq!(got, want);

    let got = run(harness::cargo_bin(), &beyond);
    let want: Vec<_> = beyond
        .iter()
        .enumerate()
        .map(|(i, escape)| {
            (
                escape.to_string(),
                format!("DIR/{i}.conf:1: invalid \\U argument\n"),
                String::new(),
            )
        })
        .collect();
    assert_eq!(got, want);
}

/// A NUL inside a `NAME=value` line ends the value there, as C's
/// strings do in 3.8, and the rest of the file still runs.
#[test]
fn assignment_with_a_nul_like_3_8() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nul.conf");
    std::fs::write(&path, b"a=x\0y\n%hidden b=p\0q\nset -g @after ok\n").unwrap();
    let run = |bin: std::path::PathBuf| {
        let mut tmux = TmuxTestHarness::with_bin(bin);
        tmux.new_session().run().assert_success();
        let r = tmux
            .cmd()
            .args(["source-file", path.to_str().unwrap()])
            .run();
        let shown = |args: &[&str]| tmux.cmd().args(args).run().stdout_str();
        (
            r.success(),
            r.stdout_str(),
            shown(&["show-environment", "-g", "a"]),
            shown(&["show-environment", "-gh", "b"]),
            tmux.query("#{@after}"),
        )
    };
    let want = run(harness::reference_bin());
    assert_eq!(want.2, "a=x\n");
    assert_eq!(run(harness::cargo_bin()), want);
}
