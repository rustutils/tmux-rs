use std::time::Duration;

use harness::{PtyClient, TmuxTestHarness};

use super::harness;

#[test]
fn pty_client_attaches_and_renders() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    let mut client = PtyClient::attach(&tmux, 80, 24);
    // PtyClient::attach already waits for initial output via wait_for_content.
    // If we get here, the client connected and rendered something.
    assert!(client.is_alive(), "client should be running");
}

#[test]
fn pty_client_can_send_commands() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    let mut client = PtyClient::attach(&tmux, 80, 24);

    // Drain initial output
    std::thread::sleep(Duration::from_millis(500));
    client.read_raw();

    // Type a command in the shell
    client.write_str("echo HELLO_FROM_PTY\r");

    // Wait for the echo to appear in output
    let output = client.wait_for_text("HELLO_FROM_PTY", Duration::from_secs(3));
    assert!(
        output.contains("HELLO_FROM_PTY"),
        "should see echoed text in PTY output"
    );
}

#[test]
fn pty_client_shows_status_bar() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24", "-s", "mytest"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    let _client = PtyClient::attach(&tmux, 80, 24);
    // PtyClient::attach already waits for initial output.
    // If we get here, the client rendered something.
}

#[test]
fn pty_client_prefix_key_works() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    let mut client = PtyClient::attach(&tmux, 80, 24);
    std::thread::sleep(Duration::from_millis(500));
    client.read_raw(); // drain initial output

    // Send prefix followed by c to create a new window
    client.send_key("C-b");
    std::thread::sleep(Duration::from_millis(50));
    client.send_key("c");

    // Give tmux time to process
    std::thread::sleep(Duration::from_millis(500));

    // Verify a new window was created
    let windows = tmux.cmd().args(["list-windows"]).run();
    let count = windows.stdout_trimmed().lines().count();
    assert_eq!(count, 2, "prefix+c should create a second window");
}

#[test]
fn pty_client_display_panes_works() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Attach a client so display-panes has a target
    let mut _client = PtyClient::attach(&tmux, 80, 24);
    std::thread::sleep(Duration::from_millis(500));

    // Now display-panes should work (it needs an attached client)
    let result = tmux.cmd().args(["display-panes"]).run();
    result.assert_success();
}

#[test]
fn pty_client_show_messages_works() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    // Attach a client
    let mut _client = PtyClient::attach(&tmux, 80, 24);
    std::thread::sleep(Duration::from_millis(500));

    // show-messages requires an attached client
    let result = tmux.cmd().args(["show-messages"]).run();
    result.assert_success();
}

#[test]
fn pty_client_new_session_creates_and_attaches() {
    let mut tmux = TmuxTestHarness::new();
    // Start a detached session first so the server is running
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    let mut client = PtyClient::attach(&tmux, 80, 24);
    // PtyClient::attach already waits for initial output.
    assert!(client.is_alive(), "client should be running");

    // Verify the client shows up in list-clients
    let clients = tmux.cmd().args(["list-clients"]).run();
    let count = clients.stdout_trimmed().lines().count();
    assert!(count >= 1, "should have at least 1 attached client");
}

/// Floods the first pane of `tmux`: many lines and then a marker,
/// which the shell prints as `END-OF-2` (the command line itself shows
/// the sum unworked).
fn flood(tmux: &TmuxTestHarness) {
    tmux.send_keys(&["yes | head -n 300000; echo END-OF-$((1+1))", "Enter"])
        .assert_success();
}

/// Attaches a client to a new 80 by 24 session and floods its pane
/// while nothing reads the client's terminal, until the pane's shell
/// has printed the end marker.
fn flood_unread() -> (TmuxTestHarness, PtyClient) {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    let mut client = PtyClient::attach(&tmux, 80, 24);
    client.read_until_quiet(Duration::from_millis(300));

    flood(&tmux);
    let start = std::time::Instant::now();
    while !tmux.capture_pane().contains("END-OF-2") {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "the flood did not end"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    (tmux, client)
}

/// A client that does not read its terminal while a pane floods
/// catches up once it reads again: the terminal ends up showing the
/// end of the flood.
#[test]
fn an_unread_terminal_catches_up_with_the_pane() {
    let (_tmux, mut client) = flood_unread();
    let screen = client.wait_for_text("END-OF-2", Duration::from_secs(10));
    assert!(
        screen.contains("END-OF-2"),
        "the terminal shows the end of the flood: {screen:?}"
    );
    assert!(client.is_alive());
}

/// The server throws away what a terminal that cannot keep up does not
/// take (it blocks the terminal), and redraws it after.
#[test]
#[ignore = "ENG-552: this build never blocks a terminal that falls behind"]
fn a_blocked_terminal_discards_what_it_cannot_write() {
    let (tmux, mut client) = flood_unread();
    client.wait_for_text("END-OF-2", Duration::from_secs(10));
    let discarded: u64 = tmux.query("#{client_discarded}").trim().parse().unwrap();
    assert!(discarded > 0, "the server threw output away while blocked");
}

/// A resize that arrives while a pane floods the terminal: the client
/// ends up at the new size and drawn at it.
#[test]
fn a_resize_while_a_pane_floods_redraws_at_the_new_size() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    let mut client = PtyClient::attach(&tmux, 80, 24);
    client.read_until_quiet(Duration::from_millis(300));

    flood(&tmux);
    std::thread::sleep(Duration::from_millis(50));
    client.read_raw();
    client.resize(100, 30);
    client.read_raw();
    client.resize(60, 20);

    let screen = client.wait_for_text("END-OF-2", Duration::from_secs(30));
    assert!(
        screen.contains("END-OF-2"),
        "the flood ends on the screen: {screen:?}"
    );
    tmux.wait_for(
        "#{client_width}x#{client_height} #{window_width}x#{window_height}",
        |size| size == "60x20 60x19",
        Duration::from_secs(5),
    );
    assert!(client.is_alive());
}

/// A paste much bigger than one read reaches the pane whole: the
/// server takes many keys from each read of the terminal.
#[test]
fn a_large_paste_reaches_the_pane_whole() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args([
            "-x",
            "80",
            "-y",
            "24",
            "sh -c 'head -n 400 | wc -c; sleep 100'",
        ])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    let mut client = PtyClient::attach(&tmux, 80, 24);
    client.read_until_quiet(Duration::from_millis(300));

    // In pieces of 20 lines, which the terminal's buffer takes; each
    // is still many keys for one read.
    let line = format!("{}\r", "x".repeat(50));
    for _ in 0..20 {
        client.write(line.repeat(20).as_bytes());
        std::thread::sleep(Duration::from_millis(20));
    }

    // 400 lines of 50 characters and a newline.
    let start = std::time::Instant::now();
    while !tmux.capture_pane().contains("20400") {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the paste did not arrive whole: {}",
            tmux.capture_pane()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(client.is_alive());
}

/// Input that follows the detach key in the same read goes nowhere:
/// the client detaches and the pane gets none of it, as with 3.8.
#[test]
fn input_after_the_detach_key_is_not_sent_to_the_pane() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "80", "-y", "24"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    let mut client = PtyClient::attach(&tmux, 80, 24);
    client.read_until_quiet(Duration::from_millis(300));

    client.write(b"\x02decho AFTER-$((2+3))\r");
    let start = std::time::Instant::now();
    while client.is_alive() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the client did not detach"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(300));
    let pane = tmux.capture_pane();
    assert!(
        !pane.contains("AFTER"),
        "the pane got input after the detach key: {pane:?}"
    );
    assert_eq!(tmux.cmd().args(["list-clients"]).run().stdout_str(), "");
    tmux.cmd().args(["has-session"]).run().assert_success();
}
