use std::time::Duration;

use harness::TmuxTestHarness;

use super::harness;

// Ported from regress/new-window-command.sh
#[test]
fn new_window_with_command() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session().run().assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // exec, so the pane runs cat itself. Some /bin/sh (dash on Ubuntu)
    // run a lone command as a child, and the pane would show sh.
    tmux.cmd()
        .args(["new-window", "--", "exec cat"])
        .run()
        .assert_success();

    // The new window's pane needs time to exec into `cat`. Poll until the
    // process name changes from the default shell.
    let cmd = tmux.wait_for(
        "#{pane_current_command}",
        |v| v == "cat",
        Duration::from_secs(5),
    );
    assert_eq!(cmd, "cat");
}

// Ported from regress/command-order.sh
#[test]
fn command_chaining_order() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-s", "main"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Create a second session and verify we can list both
    tmux.cmd()
        .args(["new-session", "-d", "-s", "other"])
        .run()
        .assert_success();

    let sessions = tmux
        .cmd()
        .args(["list-sessions", "-F", "#{session_name}"])
        .run();
    let output = sessions.stdout_trimmed();
    let names: Vec<&str> = output.lines().collect();
    assert!(
        names.contains(&"main"),
        "should contain 'main', got: {names:?}"
    );
    assert!(
        names.contains(&"other"),
        "should contain 'other', got: {names:?}"
    );
}

// Ported from regress/control-client-sanity.sh
#[test]
fn control_client_basic_operations() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "200", "-y", "200"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    tmux.cmd().args(["split-window"]).run().assert_success();

    // Verify we have 2 panes
    let panes = tmux.cmd().args(["list-panes", "-F", "#{pane_id}"]).run();
    let output = panes.stdout_trimmed();
    let pane_count = output.lines().count();
    assert_eq!(pane_count, 2, "expected 2 panes, got {pane_count}");

    // Create a new window
    tmux.cmd().args(["new-window"]).run().assert_success();

    // Verify we have 2 windows
    let windows = tmux
        .cmd()
        .args(["list-windows", "-F", "#{window_id}"])
        .run();
    let output = windows.stdout_trimmed();
    let window_count = output.lines().count();
    assert_eq!(window_count, 2, "expected 2 windows, got {window_count}");
}

// Ported from regress/control-client-size.sh
#[test]
fn control_client_pane_layout() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "200", "-y", "200"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Split and verify layout includes both panes
    tmux.cmd().args(["split-window"]).run().assert_success();

    let layout = tmux
        .cmd()
        .args([
            "list-panes",
            "-F",
            "#{pane_id} #{pane_width}x#{pane_height}",
        ])
        .run();
    let output = layout.stdout_trimmed();
    let panes: Vec<&str> = output.lines().collect();
    assert_eq!(
        panes.len(),
        2,
        "expected 2 panes after split, got: {panes:?}"
    );

    // Both panes should be 200 wide
    for pane in &panes {
        assert!(pane.contains("200x"), "pane should be 200 wide: {pane}");
    }
}

#[test]
fn select_layout_tiled() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "200", "-y", "200"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Create 4 panes
    tmux.cmd().args(["split-window"]).run().assert_success();
    tmux.cmd().args(["split-window"]).run().assert_success();
    tmux.cmd().args(["split-window"]).run().assert_success();

    // Apply tiled layout
    tmux.cmd()
        .args(["select-layout", "tiled"])
        .run()
        .assert_success();

    // All 4 panes should exist
    let panes = tmux.cmd().args(["list-panes", "-F", "#{pane_id}"]).run();
    let output = panes.stdout_trimmed();
    assert_eq!(
        output.lines().count(),
        4,
        "expected 4 panes after tiled layout"
    );
}

#[test]
fn kill_window() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session().run().assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Create a second window, then kill it
    tmux.cmd().args(["new-window"]).run().assert_success();
    let count_before = tmux
        .cmd()
        .args(["list-windows"])
        .run()
        .stdout_trimmed()
        .lines()
        .count();
    assert_eq!(count_before, 2);

    tmux.cmd().args(["kill-window"]).run().assert_success();
    let count_after = tmux
        .cmd()
        .args(["list-windows"])
        .run()
        .stdout_trimmed()
        .lines()
        .count();
    assert_eq!(count_after, 1);
}

#[test]
fn swap_pane() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    tmux.cmd().args(["split-window"]).run().assert_success();

    // Get pane IDs before swap
    let before = tmux.cmd().args(["list-panes", "-F", "#{pane_id}"]).run();
    let before_output = before.stdout_trimmed();
    let before_ids: Vec<&str> = before_output.lines().collect();
    assert_eq!(before_ids.len(), 2);

    // Swap panes
    tmux.cmd()
        .args(["swap-pane", "-s", before_ids[0], "-t", before_ids[1]])
        .run()
        .assert_success();

    // Panes should still exist (same IDs, different order)
    let after = tmux.cmd().args(["list-panes", "-F", "#{pane_id}"]).run();
    let after_output = after.stdout_trimmed();
    let after_ids: Vec<&str> = after_output.lines().collect();
    assert_eq!(after_ids.len(), 2);
    assert_eq!(after_ids[0], before_ids[1]);
    assert_eq!(after_ids[1], before_ids[0]);
}

/// With window-size manual a new window has no manual size yet. Reading it
/// dereferenced a null window and killed the server (upstream 6234d798
/// and 7d41761e). The window gets default-size instead.
#[test]
fn new_window_with_manual_window_size() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["sleep 1000"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    tmux.cmd()
        .args(["set", "-g", "window-size", "manual"])
        .run()
        .assert_success();
    tmux.cmd()
        .args(["set", "-g", "default-size", "100x30"])
        .run()
        .assert_success();
    tmux.cmd()
        .args(["new-window", "sleep 1000"])
        .run()
        .assert_success();
    assert_eq!(tmux.query("#{window_width}x#{window_height}"), "100x30");
}

/// Window indexes at `INT_MAX`: new-window -a after the last possible index
/// and renumbering up to it used to overflow (upstream c3bcda3f).
#[test]
fn window_index_at_int_max() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["sleep 1000"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    tmux.cmd()
        .args(["new-window", "-t", ":2147483647", "sleep 1000"])
        .run()
        .assert_success();
    // There is no index after INT_MAX, so this fails cleanly.
    tmux.cmd()
        .args(["new-window", "-a", "-t", ":2147483647", "sleep 1000"])
        .run();
    tmux.cmd().args(["has-session"]).run().assert_success();

    // Renumbering two windows from base-index INT_MAX does not fit and
    // leaves the indexes alone. From INT_MAX - 1 it fits exactly.
    tmux.cmd()
        .args(["set", "base-index", "2147483647"])
        .run()
        .assert_success();
    tmux.cmd().args(["move-window", "-r"]).run();
    tmux.cmd().args(["has-session"]).run().assert_success();
    tmux.cmd()
        .args(["set", "base-index", "2147483646"])
        .run()
        .assert_success();
    tmux.cmd()
        .args(["move-window", "-r"])
        .run()
        .assert_success();
    let out = tmux
        .cmd()
        .args(["list-windows", "-F", "#{window_index}"])
        .run();
    assert_eq!(out.stdout_trimmed(), "2147483646\n2147483647");
}

/// `pane_current_path` is never the server's directory straight after
/// new-window -c. The child used to change directory after fork, so a
/// format expanded at once could see the old one (upstream f58b8d0d). It
/// can be empty, in C tmux too, until the child owns the terminal.
#[test]
fn new_window_current_path_is_set_at_once() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["sleep 1000"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    let dir = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    let dir = dir.to_str().unwrap();
    for _ in 0..20 {
        let out = tmux
            .cmd()
            .args([
                "new-window",
                "-d",
                "-c",
                dir,
                "-P",
                "-F",
                "#{pane_current_path}",
                "sleep 1000",
            ])
            .run();
        out.assert_success();
        let path = out.stdout_trimmed();
        assert!(
            path.is_empty() || path == dir,
            "pane_current_path is {path:?}"
        );
    }
}

/// window-size latest: a client that switches to another session of
/// the same group becomes the window's latest client before the sizes
/// are worked out again (3.8), so the window takes its size.
#[test]
fn window_size_latest_in_a_session_group_like_3_8() {
    use harness::PtyClient;
    let t = Duration::from_secs(5);
    let pause = |ms| std::thread::sleep(Duration::from_millis(ms));
    let outcome = |bin: &std::path::Path| {
        let mut h = TmuxTestHarness::with_bin(bin);
        h.new_session()
            .args(["-d", "-s", "a", "-x", "80", "-y", "24", "sleep 1000"])
            .run()
            .assert_success();
        h.wait_ready(t);
        for args in [
            &["new-session", "-d", "-s", "b", "-t", "a"][..],
            &["set", "-g", "window-size", "latest"],
        ] {
            h.cmd().args(args).run().assert_success();
        }
        let size = |h: &TmuxTestHarness| h.query("#{window_width}x#{window_height}");
        let (_big, _) = PtyClient::spawn_bin(
            &h,
            bin,
            &["attach", "-t", "a"],
            100,
            30,
            &[("TERM", "screen")],
        );
        pause(500);
        let (_small, _) = PtyClient::spawn_bin(
            &h,
            bin,
            &["attach", "-t", "b"],
            60,
            20,
            &[("TERM", "screen")],
        );
        pause(500);
        let mut seen = vec![size(&h)];
        let names = h
            .cmd()
            .args(["list-clients", "-F", "#{client_width} #{client_name}"])
            .run()
            .stdout_lines();
        let big = names
            .iter()
            .find_map(|l| l.strip_prefix("100 "))
            .expect("the big client")
            .to_string();
        let small = names
            .iter()
            .find_map(|l| l.strip_prefix("60 "))
            .expect("the small client")
            .to_string();
        for (client, target) in [(&big, "b"), (&small, "a"), (&big, "a")] {
            h.cmd()
                .args(["switch-client", "-c", client, "-t", target])
                .run()
                .assert_success();
            seen.push(size(&h));
            pause(300);
        }
        h.kill_server();
        seen
    };
    let want = outcome(std::path::Path::new("/usr/bin/tmux"));
    assert_eq!(outcome(&harness::server_bin()), want);
    assert_eq!(want, ["60x19", "100x29", "60x19", "100x29"]);
}

/// new-session -d -x -y with another client attached (window-size
/// latest, the default): the new session's window takes the given size
/// (3.8, where a client attached elsewhere no longer counts).
#[test]
fn new_session_size_with_another_client_like_3_8() {
    use harness::PtyClient;
    let outcome = |bin: &std::path::Path| {
        let mut h = TmuxTestHarness::with_bin(bin);
        h.new_session()
            .args(["-d", "-s", "a", "-x", "80", "-y", "24", "sleep 1000"])
            .run()
            .assert_success();
        h.wait_ready(Duration::from_secs(5));
        let (_client, _) = PtyClient::spawn_bin(
            &h,
            bin,
            &["attach", "-t", "a"],
            100,
            30,
            &[("TERM", "screen")],
        );
        std::thread::sleep(Duration::from_millis(500));
        let mut seen = Vec::new();
        for args in [
            &[
                "new-session",
                "-d",
                "-s",
                "n",
                "-x",
                "120",
                "-y",
                "40",
                "sleep 1000",
            ][..],
            &["new-session", "-d", "-s", "m", "sleep 1000"],
        ] {
            h.cmd().args(args).run().assert_success();
            let name = args[3];
            seen.push(
                h.cmd()
                    .args([
                        "display",
                        "-p",
                        "-t",
                        name,
                        "#{session_name} #{window_width}x#{window_height}",
                    ])
                    .run()
                    .stdout_trimmed(),
            );
        }
        h.kill_server();
        seen
    };
    let want = outcome(std::path::Path::new("/usr/bin/tmux"));
    assert_eq!(outcome(&harness::server_bin()), want);
}
