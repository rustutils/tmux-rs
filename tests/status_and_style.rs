use std::time::Duration;

use harness::{PtyClient, TmuxTestHarness};

use super::harness;

// ---------------------------------------------------------------------------
// Helper: create a harness with a ready session
// ---------------------------------------------------------------------------

fn setup() -> TmuxTestHarness {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session().run().assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    tmux
}

/// Helper to set a global option and read it back with show-options -gv.
fn set_and_get_global(tmux: &TmuxTestHarness, option: &str, value: &str) -> String {
    tmux.cmd()
        .args(["set-option", "-g", option, value])
        .run()
        .assert_success();
    tmux.cmd()
        .args(["show-options", "-gv", option])
        .run()
        .stdout_trimmed()
}

/// Helper to set a session option and read it back with show-options -v.
fn set_and_get_session(tmux: &TmuxTestHarness, option: &str, value: &str) -> String {
    tmux.cmd()
        .args(["set-option", option, value])
        .run()
        .assert_success();
    tmux.cmd()
        .args(["show-options", "-v", option])
        .run()
        .stdout_trimmed()
}

/// Helper to set a window option and read it back with show-window-options -gv.
fn set_and_get_window(tmux: &TmuxTestHarness, option: &str, value: &str) -> String {
    tmux.cmd()
        .args(["set-window-option", "-g", option, value])
        .run()
        .assert_success();
    tmux.cmd()
        .args(["show-window-options", "-gv", option])
        .run()
        .stdout_trimmed()
}

// ===========================================================================
// Status bar tests
// ===========================================================================

#[test]
fn status_on_off() {
    let tmux = setup();

    // Turn status off
    let val = set_and_get_session(&tmux, "status", "off");
    assert_eq!(val, "off");

    // Turn status back on
    let val = set_and_get_session(&tmux, "status", "on");
    assert_eq!(val, "on");
}

#[test]
fn status_position_top_and_bottom() {
    let tmux = setup();

    let val = set_and_get_session(&tmux, "status-position", "top");
    assert_eq!(val, "top");

    let val = set_and_get_session(&tmux, "status-position", "bottom");
    assert_eq!(val, "bottom");
}

#[test]
fn status_left_custom_format() {
    let tmux = setup();

    let val = set_and_get_session(&tmux, "status-left", "HELLO");
    assert_eq!(val, "HELLO");

    let val = set_and_get_session(&tmux, "status-left", "[#S]");
    assert_eq!(val, "[#S]");
}

#[test]
fn status_right_custom_format() {
    let tmux = setup();

    let val = set_and_get_session(&tmux, "status-right", "world");
    assert_eq!(val, "world");
}

#[test]
fn status_left_length() {
    let tmux = setup();

    let val = set_and_get_session(&tmux, "status-left-length", "50");
    assert_eq!(val, "50");
}

#[test]
fn status_right_length() {
    let tmux = setup();

    let val = set_and_get_session(&tmux, "status-right-length", "80");
    assert_eq!(val, "80");
}

#[test]
fn status_style_bg_fg() {
    let tmux = setup();

    tmux.cmd()
        .args(["set-option", "-g", "status-style", "bg=red,fg=white"])
        .run()
        .assert_success();

    let val = tmux
        .cmd()
        .args(["show-options", "-gv", "status-style"])
        .run()
        .stdout_trimmed();

    // tmux may normalize the order, so just check both attributes are present
    assert!(val.contains("bg=red"), "expected bg=red in '{val}'");
    assert!(val.contains("fg=white"), "expected fg=white in '{val}'");
}

#[test]
fn status_interval() {
    let tmux = setup();

    let val = set_and_get_session(&tmux, "status-interval", "5");
    assert_eq!(val, "5");

    let val = set_and_get_session(&tmux, "status-interval", "30");
    assert_eq!(val, "30");
}

#[test]
fn status_multiple_lines() {
    let tmux = setup();

    // status 2 means two status lines
    let val = set_and_get_session(&tmux, "status", "2");
    assert_eq!(val, "2");
}

#[test]
fn window_status_format() {
    let tmux = setup();

    let val = set_and_get_window(&tmux, "window-status-format", "#I:#W");
    assert_eq!(val, "#I:#W");
}

#[test]
fn window_status_current_format() {
    let tmux = setup();

    let val = set_and_get_window(&tmux, "window-status-current-format", "[#I:#W]");
    assert_eq!(val, "[#I:#W]");
}

#[test]
#[expect(
    clippy::literal_string_with_formatting_args,
    reason = "tmux format string, not a Rust one"
)]
fn status_left_with_session_name_variable() {
    let tmux = setup();

    // Set status-left to include session name format
    tmux.cmd()
        .args(["set-option", "status-left", "#{session_name}"])
        .run()
        .assert_success();

    // Query the format to see the expanded value
    let session_name = tmux.query("#{session_name}");
    assert!(!session_name.is_empty(), "session_name should not be empty");
}

// ===========================================================================
// Style tests
// ===========================================================================

#[test]
fn style_fg_red() {
    let tmux = setup();

    let val = set_and_get_global(&tmux, "status-style", "fg=red");
    assert!(val.contains("fg=red"), "expected fg=red in '{val}'");
}

#[test]
fn style_bg_blue() {
    let tmux = setup();

    let val = set_and_get_global(&tmux, "status-style", "bg=blue");
    assert!(val.contains("bg=blue"), "expected bg=blue in '{val}'");
}

#[test]
fn style_bold() {
    let tmux = setup();

    let val = set_and_get_global(&tmux, "status-style", "bold");
    assert!(val.contains("bold"), "expected bold in '{val}'");
}

#[test]
fn style_underscore() {
    let tmux = setup();

    let val = set_and_get_global(&tmux, "status-style", "underscore");
    assert!(val.contains("underscore"), "expected underscore in '{val}'");
}

#[test]
fn style_colour_number() {
    let tmux = setup();

    let val = set_and_get_global(&tmux, "status-style", "fg=colour123");
    assert!(val.contains("colour123"), "expected colour123 in '{val}'");
}

#[test]
fn style_hex_color() {
    let tmux = setup();

    let val = set_and_get_global(&tmux, "status-style", "fg=#ff0000");
    assert!(val.contains("#ff0000"), "expected #ff0000 in '{val}'");
}

/// 3.8's set-default, link= and nolink are styles that set-option
/// accepts. nolink is compared exactly, so NOLINK is not one.
#[test]
fn style_set_default_and_links() {
    let tmux = setup();

    for value in [
        "set-default",
        "SET-DEFAULT,fg=red",
        "link=https://example.com/a",
        "Link=https://example.com/b",
        "fg=red,link=https://x nolink",
        "link=",
    ] {
        assert_eq!(set_and_get_global(&tmux, "status-style", value), value);
    }
    let out = tmux
        .cmd()
        .args(["set-option", "-g", "status-style", "NOLINK"])
        .run();
    assert!(!out.success());
    assert_eq!(out.stderr_str().trim(), "invalid style: NOLINK");
}

#[test]
fn window_style_and_active_style() {
    let tmux = setup();

    let val = set_and_get_window(&tmux, "window-style", "bg=black");
    assert!(val.contains("bg=black"), "expected bg=black in '{val}'");

    let val = set_and_get_window(&tmux, "window-active-style", "bg=white");
    assert!(val.contains("bg=white"), "expected bg=white in '{val}'");
}

#[test]
fn pane_border_style() {
    let tmux = setup();

    let val = set_and_get_global(&tmux, "pane-border-style", "fg=green");
    assert!(val.contains("fg=green"), "expected fg=green in '{val}'");
}

#[test]
fn pane_active_border_style() {
    let tmux = setup();

    let val = set_and_get_global(&tmux, "pane-active-border-style", "fg=yellow");
    assert!(val.contains("fg=yellow"), "expected fg=yellow in '{val}'");
}

#[test]
fn message_style() {
    let tmux = setup();

    let val = set_and_get_global(&tmux, "message-style", "fg=cyan,bg=black");
    assert!(val.contains("fg=cyan"), "expected fg=cyan in '{val}'");
    assert!(val.contains("bg=black"), "expected bg=black in '{val}'");
}

#[test]
fn mode_style() {
    let tmux = setup();

    let val = set_and_get_global(&tmux, "mode-style", "bg=yellow,fg=black");
    assert!(val.contains("bg=yellow"), "expected bg=yellow in '{val}'");
    assert!(val.contains("fg=black"), "expected fg=black in '{val}'");
}

// ===========================================================================
// Capture-pane tests
// ===========================================================================

/// Captures `target` until its text contains `needle` and returns it.
/// Panics with the last capture after five seconds.
fn wait_capture(tmux: &TmuxTestHarness, target: &str, needle: &str) -> String {
    let start = std::time::Instant::now();
    loop {
        let text = tmux.capture_pane_target(target);
        if text.contains(needle) {
            return text;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{needle:?} never showed in {target}:\n{text}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn capture_pane_with_escapes() {
    let mut tmux = TmuxTestHarness::new();
    // The pane prints the coloured text itself. Typed into a shell, it
    // waited for the shell to start, which on a busy machine took longer
    // than the test waited.
    tmux.new_session()
        .args(["printf '\\033[31mRED\\033[0m'; exec cat"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Attach a PTY client so there is an attached client for rendering
    let mut pty = PtyClient::attach(&tmux, 80, 24);
    wait_capture(&tmux, ":.", "RED");

    // Drain PTY output so the client stays in sync
    let _ = pty.read_raw();

    // Capture with -e (include escape sequences)
    let result = tmux.cmd().args(["capture-pane", "-p", "-e"]).run();
    let output = result.stdout_str();

    // The output should contain ANSI escape sequences (ESC = \x1b = \033)
    assert!(
        output.contains('\x1b'),
        "capture-pane -e should include ANSI escapes, got: {:?}",
        &output[..output.len().min(200)]
    );
}

#[test]
fn capture_pane_target() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session().run().assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Create a second pane (index 1) that prints the text itself
    tmux.cmd()
        .args(["split-window", "-d", "echo PANE_ONE_TEXT; exec cat"])
        .run()
        .assert_success();

    // capture-pane -t must capture pane 1, where the text is
    wait_capture(&tmux, ":.1", "PANE_ONE_TEXT");
    assert!(
        !tmux.capture_pane_target(":.0").contains("PANE_ONE_TEXT"),
        "capture-pane -t :.0 should not show pane 1's text"
    );
}

/// Read PTY output until it contains `needle` or the timeout passes.
fn pty_output_contains(pty: &mut PtyClient, needle: &[u8], timeout: Duration) -> bool {
    let start = std::time::Instant::now();
    let mut out = Vec::new();
    while start.elapsed() < timeout {
        out.extend(pty.read_raw());
        if out.windows(needle.len()).any(|w| w == needle) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// A window-style that uses a user option is redrawn when the user option
/// changes (upstream 818745a6).
#[test]
fn window_style_follows_user_option() {
    let t = Duration::from_secs(5);
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24", "sleep 1000"])
        .run()
        .assert_success();
    tmux.wait_ready(t);
    tmux.cmd()
        .args(["set", "-g", "@c", "default"])
        .run()
        .assert_success();
    tmux.cmd()
        .args(["set", "-g", "window-style", "bg=#{@c}"])
        .run()
        .assert_success();
    let mut pty = PtyClient::attach(&tmux, 80, 24);
    tmux.wait_for("#{session_attached}", |v| v == "1", t);
    std::thread::sleep(Duration::from_millis(200));
    pty.read_raw();
    tmux.cmd()
        .args(["set", "-g", "@c", "red"])
        .run()
        .assert_success();
    // Red background is SGR 41.
    assert!(
        pty_output_contains(&mut pty, b"41m", t),
        "pane was not redrawn with the new style"
    );
}

/// 3.8's `range=control|N` takes N from 0 to 9 and needs it.
#[test]
fn style_control_range() {
    let tmux = setup();
    assert_eq!(
        set_and_get_global(&tmux, "status-left-style", "range=control|3"),
        "range=control|3"
    );
    assert_eq!(
        set_and_get_global(&tmux, "status-left-style", "list=on,range=control|9"),
        "list=on,range=control|9"
    );
    for bad in ["range=control|10", "range=control"] {
        let out = tmux
            .cmd()
            .args(["set", "-g", "status-left-style", bad])
            .run();
        assert!(!out.success(), "{bad} was accepted");
        assert!(
            out.stderr_str().contains(&format!("invalid style: {bad}")),
            "{}",
            out.stderr_str()
        );
    }
}
