use std::time::Duration;

use harness::{PtyClient, TmuxTestHarness};

use super::harness;

#[test]
fn send_keys_and_capture_pane() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24", "--", "cat"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Send some text to cat
    tmux.send_keys(&["hello"]).assert_success();
    tmux.send_keys(&["Enter"]).assert_success();

    // Give cat time to echo back
    std::thread::sleep(Duration::from_millis(200));

    let content = tmux.capture_pane();
    assert!(
        content.contains("hello"),
        "pane should contain 'hello', got:\n{content}"
    );
}

#[test]
fn pane_ids_are_unique() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    tmux.cmd().args(["split-window"]).run().assert_success();
    tmux.cmd().args(["split-window"]).run().assert_success();

    let panes = tmux.cmd().args(["list-panes", "-F", "#{pane_id}"]).run();
    let output = panes.stdout_trimmed();
    let ids: Vec<&str> = output.lines().collect();
    assert_eq!(ids.len(), 3);

    // All IDs should be unique
    let mut unique = ids.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 3, "pane IDs should be unique: {ids:?}");
}

#[test]
fn kill_pane() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    tmux.cmd().args(["split-window"]).run().assert_success();

    let before = tmux
        .cmd()
        .args(["list-panes"])
        .run()
        .stdout_trimmed()
        .lines()
        .count();
    assert_eq!(before, 2);

    tmux.cmd().args(["kill-pane"]).run().assert_success();

    let after = tmux
        .cmd()
        .args(["list-panes"])
        .run()
        .stdout_trimmed()
        .lines()
        .count();
    assert_eq!(after, 1);
}

#[test]
fn select_pane() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    tmux.cmd().args(["split-window"]).run().assert_success();

    // Get pane IDs
    let panes = tmux.cmd().args(["list-panes", "-F", "#{pane_id}"]).run();
    let output = panes.stdout_trimmed();
    let ids: Vec<&str> = output.lines().collect();

    // Select the first pane
    tmux.cmd()
        .args(["select-pane", "-t", ids[0]])
        .run()
        .assert_success();

    let active = tmux.query("#{pane_id}");
    assert_eq!(active, ids[0]);
}

#[test]
fn resize_pane() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    tmux.cmd().args(["split-window"]).run().assert_success();

    // Resize the active pane
    tmux.cmd()
        .args(["resize-pane", "-y", "5"])
        .run()
        .assert_success();

    let height = tmux.query("#{pane_height}");
    assert_eq!(height, "5");
}

#[test]
fn split_window_vertical_twice() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Split vertically (side-by-side panes)
    tmux.cmd()
        .args(["split-window", "-h"])
        .run()
        .assert_success();

    let panes = tmux
        .cmd()
        .args(["list-panes"])
        .run()
        .stdout_trimmed()
        .lines()
        .count();
    assert_eq!(panes, 2, "should have 2 panes after first vertical split");

    // Split the same pane vertically again
    tmux.cmd()
        .args(["split-window", "-h"])
        .run()
        .assert_success();

    let panes = tmux
        .cmd()
        .args(["list-panes"])
        .run()
        .stdout_trimmed()
        .lines()
        .count();
    assert_eq!(panes, 3, "should have 3 panes after second vertical split");
}

#[test]
fn split_window_vertical_twice_layout() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // First vertical split
    tmux.cmd()
        .args(["split-window", "-h"])
        .run()
        .assert_success();

    // After first split, active pane should be the new (right) one
    let active_after_first = tmux.query("#{pane_index}");
    let widths_first = tmux
        .cmd()
        .args([
            "list-panes",
            "-F",
            "#{pane_index}:#{pane_width}:#{pane_active}",
        ])
        .run()
        .stdout_trimmed();
    eprintln!("After first split (active={active_after_first}): {widths_first}");

    // Second vertical split on the active (right) pane
    tmux.cmd()
        .args(["split-window", "-h"])
        .run()
        .assert_success();

    let active_after_second = tmux.query("#{pane_index}");
    let widths_second = tmux
        .cmd()
        .args([
            "list-panes",
            "-F",
            "#{pane_index}:#{pane_width}:#{pane_active}",
        ])
        .run()
        .stdout_trimmed();
    eprintln!("After second split (active={active_after_second}): {widths_second}");

    // Parse pane widths
    let panes: Vec<(u32, u32, bool)> = widths_second
        .lines()
        .map(|line| {
            let parts: Vec<&str> = line.split(':').collect();
            let idx: u32 = parts[0].parse().unwrap();
            let width: u32 = parts[1].parse().unwrap();
            let active = parts[2] == "1";
            (idx, width, active)
        })
        .collect();

    assert_eq!(panes.len(), 3, "should have 3 panes");

    // The first pane (left, original) should be the widest or same width
    // The active pane should NOT be the widest (it was just split)
    let active_pane = panes.iter().find(|p| p.2).unwrap();
    let first_pane = &panes[0];

    eprintln!("First pane: idx={} width={}", first_pane.0, first_pane.1);
    eprintln!("Active pane: idx={} width={}", active_pane.0, active_pane.1);

    // The original left pane should still be ~39-40 wide
    // The split panes should each be ~19-20 wide
    assert!(
        first_pane.1 > active_pane.1,
        "first pane (width {}) should be wider than active split pane (width {})",
        first_pane.1,
        active_pane.1
    );
}

#[test]
fn split_window_fullsize_vertical_twice() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // First full-size vertical split (matches: split-window -fh)
    tmux.cmd()
        .args(["split-window", "-fh"])
        .run()
        .assert_success();

    let widths_first = tmux
        .cmd()
        .args([
            "list-panes",
            "-F",
            "#{pane_index}:#{pane_width}:#{pane_active}",
        ])
        .run()
        .stdout_trimmed();
    eprintln!("After first -fh split: {widths_first}");

    // Second full-size vertical split
    tmux.cmd()
        .args(["split-window", "-fh"])
        .run()
        .assert_success();

    let widths_second = tmux
        .cmd()
        .args([
            "list-panes",
            "-F",
            "#{pane_index}:#{pane_width}:#{pane_active}",
        ])
        .run()
        .stdout_trimmed();
    eprintln!("After second -fh split: {widths_second}");

    let panes: Vec<(u32, u32, bool)> = widths_second
        .lines()
        .map(|line| {
            let parts: Vec<&str> = line.split(':').collect();
            (
                parts[0].parse().unwrap(),
                parts[1].parse().unwrap(),
                parts[2] == "1",
            )
        })
        .collect();

    assert_eq!(panes.len(), 3, "should have 3 panes");

    // With -f (full-size), each split takes half the WHOLE window.
    // First split: [40, 39]. Second: existing panes squeezed to 40 → [20, 19],
    // new pane 39. The active pane should be the newly created one (rightmost).
    let active = panes.iter().find(|p| p.2).unwrap();
    let widths: Vec<u32> = panes.iter().map(|p| p.1).collect();
    eprintln!("Active pane: idx={} width={}", active.0, active.1);

    // New pane (rightmost) gets ~half the window, existing panes share the
    // other half
    assert_eq!(
        widths,
        vec![20, 19, 39],
        "full-size split layout should match C tmux"
    );
}

#[test]
fn split_window_vertical_twice_attached() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Attach a PTY client to simulate interactive use
    let _client = PtyClient::attach(&tmux, 80, 24);
    std::thread::sleep(Duration::from_millis(200));

    // Split vertically (side-by-side panes)
    tmux.cmd()
        .args(["split-window", "-h"])
        .run()
        .assert_success();
    std::thread::sleep(Duration::from_millis(200));

    let panes = tmux
        .cmd()
        .args(["list-panes"])
        .run()
        .stdout_trimmed()
        .lines()
        .count();
    assert_eq!(panes, 2, "should have 2 panes after first vertical split");

    // Split the same pane vertically again
    tmux.cmd()
        .args(["split-window", "-h"])
        .run()
        .assert_success();
    std::thread::sleep(Duration::from_millis(200));

    let panes = tmux
        .cmd()
        .args(["list-panes"])
        .run()
        .stdout_trimmed()
        .lines()
        .count();
    assert_eq!(panes, 3, "should have 3 panes after second vertical split");
}

// Ported from regress/copy-mode-test-vi.sh (basic operations only)
#[test]
fn copy_mode_vi_basic() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "40", "-y", "10"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    tmux.cmd()
        .args(["set-window-option", "-g", "mode-keys", "vi"])
        .run()
        .assert_success();

    // Enter copy mode
    tmux.cmd().args(["copy-mode"]).run().assert_success();

    // Verify we're in copy mode
    let in_mode = tmux.query("#{pane_in_mode}");
    assert_eq!(in_mode, "1");

    // Exit copy mode
    tmux.send_keys(&["-X", "cancel"]).assert_success();

    let in_mode = tmux.query("#{pane_in_mode}");
    assert_eq!(in_mode, "0");
}

/// Joining the active pane to another place in the same window keeps it
/// active (upstream 80836f5f). tmux-rs used to treat it as lost and
/// activate another pane.
#[test]
fn join_pane_in_same_window_keeps_active_pane() {
    let t = Duration::from_secs(5);
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24", "sleep 1000"])
        .run()
        .assert_success();
    tmux.wait_ready(t);
    for _ in 0..2 {
        tmux.cmd()
            .args(["split-window", "sleep 1000"])
            .run()
            .assert_success();
    }
    tmux.wait_for("#{window_panes}", |v| v == "3", t);
    tmux.cmd()
        .args(["select-pane", "-t", ".0"])
        .run()
        .assert_success();
    let active = tmux.query("#{pane_id}");
    tmux.cmd()
        .args(["join-pane", "-d", "-s", ".0", "-t", ".2"])
        .run()
        .assert_success();
    assert_eq!(tmux.query("#{pane_id}"), active);
}

/// A pane whose process writes a lot and exits at once keeps all of its
/// output (upstream 9e3653a6). tmux-rs stopped reading when the process
/// exited and lost the end of the output.
#[test]
fn output_of_exited_pane_is_read_to_the_end() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24", "sleep 1000"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    tmux.cmd()
        .args(["set", "-g", "remain-on-exit", "on"])
        .run()
        .assert_success();
    tmux.cmd()
        .args([
            "new-window",
            "-d",
            "-t",
            ":1",
            "seq 1 1500 | sed 's/$/ some padding to make the output longer/'",
        ])
        .run()
        .assert_success();
    let start = std::time::Instant::now();
    while tmux
        .cmd()
        .args(["display", "-p", "-t", ":1", "#{pane_dead}"])
        .run()
        .stdout_trimmed()
        != "1"
    {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "pane did not exit"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // tmux 3.8 loses the end of the output now and then under load: it
    // checks for unread data with FIONREAD on the pty, which does not
    // count what the kernel has not delivered to the pty's other end
    // yet. tmux-rs polls first, which delivers it, so only check it.
    // (Without the poll this failed 6 times in 600 runs, 48 at once.)
    if !harness::server_is_tmux_rs() {
        return;
    }
    let start = std::time::Instant::now();
    loop {
        let out = tmux
            .cmd()
            .args(["capture-pane", "-p", "-t", ":1", "-S", "-"])
            .run()
            .stdout_str();
        if out.contains("1500 some padding") {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "last line missing, capture ends with:\n{}",
            out.lines().rev().find(|l| !l.is_empty()).unwrap_or("")
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// kill-pane -a kills every pane but the target, however many there are.
/// It used to remove panes from the list it was iterating, which skipped
/// panes and used freed ones once a window had four or more.
#[test]
fn kill_pane_all_but_target() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-s", "test", "-x", "120", "-y", "60", "sleep 1000"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    for _ in 0..5 {
        tmux.cmd()
            .args(["split-window", "-t", "test", "sleep 1000"])
            .run()
            .assert_success();
        tmux.cmd()
            .args(["select-layout", "-t", "test", "tiled"])
            .run()
            .assert_success();
    }
    let panes = tmux
        .cmd()
        .args(["list-panes", "-t", "test", "-F", "#{pane_id}"])
        .run()
        .stdout_trimmed();
    let panes: Vec<&str> = panes.lines().collect();
    assert_eq!(panes.len(), 6);
    let keep = panes[2];

    tmux.cmd()
        .args(["kill-pane", "-a", "-t", keep])
        .run()
        .assert_success();

    let left = tmux
        .cmd()
        .args(["list-panes", "-t", "test", "-F", "#{pane_id}"])
        .run()
        .stdout_trimmed();
    assert_eq!(left, keep);
}

/// A new pane's terminal settings (`stty -g`) match 3.8's, which turns on
/// IUTF8 so line editing erases whole UTF-8 characters.
#[test]
fn new_pane_terminal_settings_like_3_8() {
    let settings = |bin: std::path::PathBuf| {
        let dir = tempfile::tempdir().expect("temp dir");
        let out = dir.path().join("out");
        let command = format!(
            "stty -g > {0}.tmp; stty -a >> {0}.tmp; mv {0}.tmp {0}; exec sleep 1000",
            out.display()
        );
        let mut h = TmuxTestHarness::with_bin(bin);
        h.new_session()
            .args(["-x", "80", "-y", "24", &command])
            .run()
            .assert_success();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !out.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "pane never wrote its settings"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        h.kill_server();
        std::fs::read_to_string(&out).expect("read settings")
    };
    let ours = settings(harness::server_bin());
    let theirs = settings(harness::reference_bin());
    assert_eq!(ours, theirs);
    if cfg!(any(target_os = "linux", target_vendor = "apple")) {
        assert!(
            ours.split_whitespace().any(|word| word == "iutf8"),
            "IUTF8 is off:\n{ours}"
        );
    }
}
