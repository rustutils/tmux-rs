use std::time::Duration;

use harness::{PtyClient, TmuxTestHarness};

use super::harness;

/// Helper: create a harness, session and attached client, drain initial output.
fn setup(cols: u16, rows: u16) -> (TmuxTestHarness, PtyClient) {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", &cols.to_string(), "-y", &rows.to_string()])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    let mut client = PtyClient::attach(&tmux, cols, rows);
    // Wait for the shell's prompt. Typed text arriving before the shell
    // runs is echoed by the terminal and then redrawn by the shell, so
    // the screen would not match what the tests expect.
    tmux.wait_for("#{cursor_x}", |x| x != "0", Duration::from_secs(10));
    client.read_raw(); // drain initial output
    (tmux, client)
}

/// Helper: set mode-keys option.
fn set_mode_keys(tmux: &TmuxTestHarness, mode: &str) {
    tmux.cmd()
        .args(["set-window-option", "-g", "mode-keys", mode])
        .run()
        .assert_success();
}

/// Helper: enter copy mode via send-keys command (more reliable than prefix+[).
fn enter_copy_mode(tmux: &TmuxTestHarness) {
    tmux.cmd().args(["copy-mode"]).run().assert_success();
    std::thread::sleep(Duration::from_millis(300));
}

/// Helper: query whether the pane is in copy mode.
fn pane_in_mode(tmux: &TmuxTestHarness) -> String {
    tmux.query("#{pane_in_mode}")
}

/// Helper: send a copy-mode command via send-keys -X.
fn send_copy_cmd(tmux: &TmuxTestHarness, cmd: &str) {
    tmux.send_keys(&["-X", cmd]).assert_success();
    std::thread::sleep(Duration::from_millis(100));
}

/// Helper: get the contents of the paste buffer.
fn show_buffer(tmux: &TmuxTestHarness) -> String {
    tmux.cmd().args(["show-buffer"]).run().stdout_trimmed()
}

/// Helper: type `command` into the pane's shell and wait until it has
/// run: the line above the cursor is `last_line`, the last line it
/// prints, and the cursor sits on the next prompt. A fixed sleep is not
/// enough on a slow machine, such as a cold CI runner.
fn run_in_pane(tmux: &TmuxTestHarness, client: &mut PtyClient, command: &str, last_line: &str) {
    client.write_str(&format!("{command}\r"));
    let start = std::time::Instant::now();
    loop {
        let y: usize = tmux.query("#{cursor_y}").parse().unwrap_or(0);
        let screen = tmux.cmd().args(["capture-pane", "-p"]).run().stdout_str();
        let above = y.checked_sub(1).and_then(|i| screen.lines().nth(i));
        if above.map(str::trim_end) == Some(last_line) && tmux.query("#{cursor_x}") != "0" {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{command:?} did not print {last_line:?} above the prompt:\n{screen}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    client.read_raw(); // drain
}

/// Helper: fill the pane with some known text by echoing lines.
fn fill_pane(tmux: &TmuxTestHarness, client: &mut PtyClient, lines: &[&str]) {
    for line in lines {
        run_in_pane(tmux, client, &format!("echo '{line}'"), line);
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn enter_copy_mode_vi() {
    let (tmux, mut _client) = setup(80, 24);
    set_mode_keys(&tmux, "vi");

    enter_copy_mode(&tmux);
    assert_eq!(pane_in_mode(&tmux), "1", "pane should be in copy mode");
}

#[test]
fn enter_copy_mode_emacs() {
    let (tmux, mut _client) = setup(80, 24);
    set_mode_keys(&tmux, "emacs");

    enter_copy_mode(&tmux);
    assert_eq!(
        pane_in_mode(&tmux),
        "1",
        "pane should be in copy mode (emacs)"
    );
}

#[test]
fn exit_copy_mode_vi() {
    let (tmux, mut _client) = setup(80, 24);
    set_mode_keys(&tmux, "vi");

    enter_copy_mode(&tmux);
    assert_eq!(pane_in_mode(&tmux), "1");

    // Exit copy mode with cancel
    send_copy_cmd(&tmux, "cancel");
    assert_eq!(
        pane_in_mode(&tmux),
        "0",
        "pane should have exited copy mode"
    );
}

#[test]
fn exit_copy_mode_emacs() {
    let (tmux, mut _client) = setup(80, 24);
    set_mode_keys(&tmux, "emacs");

    enter_copy_mode(&tmux);
    assert_eq!(pane_in_mode(&tmux), "1");

    send_copy_cmd(&tmux, "cancel");
    assert_eq!(
        pane_in_mode(&tmux),
        "0",
        "pane should have exited copy mode (emacs)"
    );
}

#[test]
fn exit_copy_mode_vi_q_key() {
    let (tmux, mut client) = setup(80, 24);
    set_mode_keys(&tmux, "vi");

    enter_copy_mode(&tmux);
    assert_eq!(pane_in_mode(&tmux), "1");

    // In vi mode, pressing 'q' should exit copy mode
    client.send_key("q");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(pane_in_mode(&tmux), "0", "q should exit vi copy mode");
}

#[test]
fn cursor_movement_vi() {
    let (tmux, mut client) = setup(80, 24);
    set_mode_keys(&tmux, "vi");

    // Put some text in the pane
    fill_pane(&tmux, &mut client, &["AAAA", "BBBB", "CCCC"]);

    enter_copy_mode(&tmux);

    // Move cursor down with j, check cursor_y changes
    let y_before = tmux.query("#{copy_cursor_y}");
    send_copy_cmd(&tmux, "cursor-down");
    // Note: cursor-down might not change y if already at bottom,
    // but we can also verify cursor-up goes back
    send_copy_cmd(&tmux, "cursor-up");
    send_copy_cmd(&tmux, "cursor-up");
    let y_after = tmux.query("#{copy_cursor_y}");

    // Cursor should have moved up from initial position
    let y_before_num: i32 = y_before.parse().unwrap_or(0);
    let y_after_num: i32 = y_after.parse().unwrap_or(0);
    assert!(
        y_after_num <= y_before_num,
        "cursor should have moved up: before={y_before}, after={y_after}"
    );

    // Test horizontal movement
    send_copy_cmd(&tmux, "start-of-line");
    let x_start = tmux.query("#{copy_cursor_x}");
    assert_eq!(x_start, "0", "start-of-line should put cursor at column 0");

    send_copy_cmd(&tmux, "cursor-right");
    let x_after = tmux.query("#{copy_cursor_x}");
    assert_eq!(x_after, "1", "cursor-right should move to column 1");

    send_copy_cmd(&tmux, "end-of-line");
    let x_end: i32 = tmux.query("#{copy_cursor_x}").parse().unwrap_or(0);
    assert!(x_end > 0, "end-of-line should move cursor past column 0");

    send_copy_cmd(&tmux, "cancel");
}

#[test]
fn copy_selection_vi() {
    // Originally written using `send-keys -X search-backward` (no arg)
    // followed by typing the search term as keys, the same broken pattern as
    // the original search_vi_forward (search-backward with no arg is a
    // no-op, the prompt is opened by the `?` vi binding via command-prompt).
    // Rewritten to pass the search term as an argument.
    let (tmux, mut client) = setup(80, 24);
    set_mode_keys(&tmux, "vi");

    fill_pane(&tmux, &mut client, &["SELECTME hello world"]);

    enter_copy_mode(&tmux);
    send_copy_cmd_with_args(&tmux, &["search-backward", "SELECTME"]);
    std::thread::sleep(Duration::from_millis(200));

    // Cursor should now be at the start of SELECTME. Select the word.
    send_copy_cmd(&tmux, "begin-selection");
    send_copy_cmd(&tmux, "next-word-end");
    send_copy_cmd(&tmux, "copy-selection");
    std::thread::sleep(Duration::from_millis(200));

    let buf = show_buffer(&tmux);
    assert!(
        buf.contains("SELECTME"),
        "buffer should contain SELECTME, got: {buf:?}"
    );
}

#[test]
fn copy_selection_with_send_keys() {
    let (tmux, mut client) = setup(40, 10);
    set_mode_keys(&tmux, "vi");

    // Load the copy-mode test data
    client.write_str("echo 'A line of words'\r");
    std::thread::sleep(Duration::from_millis(300));
    client.read_raw();

    enter_copy_mode(&tmux);
    // Go to top of history
    send_copy_cmd(&tmux, "history-top");
    send_copy_cmd(&tmux, "start-of-line");

    // Select first word: begin-selection then next-word-end
    send_copy_cmd(&tmux, "begin-selection");
    send_copy_cmd(&tmux, "next-word-end");
    send_copy_cmd(&tmux, "copy-selection");

    std::thread::sleep(Duration::from_millis(200));
    let buf = show_buffer(&tmux);
    // Should have captured at least the first word-like content from the top of
    // scrollback
    assert!(
        !buf.is_empty(),
        "buffer should not be empty after copy-selection"
    );
}

#[test]
fn search_vi_forward() {
    // Originally written as `send-keys -X search-backward` with no arg, which
    // is a no-op in both C tmux and tmux-rs (the prompt is opened by the `?`
    // vi binding via `command-prompt`, not by the X command itself). The test
    // would hang because the follow-up FINDME_MARKER keys got interpreted as
    // random vi-copy commands. Rewritten to use search-forward with the term
    // as an argument, the same path that `search_backward_vi` exercises.
    let (tmux, mut client) = setup(80, 24);
    set_mode_keys(&tmux, "vi");

    // Put some known text. "echo 'FINDME...'" appears once on the input line
    // and once on the output line. The cursor starts on the prompt below both.
    fill_pane(&tmux, &mut client, &["FINDME_MARKER somewhere in output"]);

    enter_copy_mode(&tmux);

    // Move cursor to top of pane so that search-forward has content below.
    send_copy_cmd(&tmux, "history-top");

    send_copy_cmd_with_args(&tmux, &["search-forward", "FINDME_MARKER"]);
    std::thread::sleep(Duration::from_millis(200));

    // After a successful search-forward, the cursor sits on the match.
    // Select the next 13 chars (length of "FINDME_MARKER") and copy them.
    // The buffer should contain the marker.
    send_copy_cmd(&tmux, "begin-selection");
    for _ in 0..12 {
        send_copy_cmd(&tmux, "cursor-right");
    }
    send_copy_cmd(&tmux, "copy-selection");
    std::thread::sleep(Duration::from_millis(200));

    let buf = show_buffer(&tmux);
    assert!(
        buf.contains("FINDME_MARKER"),
        "search-forward then copy-selection should yield FINDME_MARKER, got: {buf:?}"
    );
}

#[test]
fn page_up_down() {
    let (tmux, mut client) = setup(80, 24);
    set_mode_keys(&tmux, "vi");

    // Generate enough output to have scrollback
    for i in 0..50 {
        client.write_str(&format!("echo 'LINE_{i}'\r"));
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(500));
    client.read_raw();

    enter_copy_mode(&tmux);

    let _y_initial = tmux.query("#{copy_cursor_y}");

    // Page up
    send_copy_cmd(&tmux, "page-up");
    std::thread::sleep(Duration::from_millis(200));
    let _y_after_pgup = tmux.query("#{copy_cursor_y}");

    // After page-up, the cursor_y in the scrollback coordinate system should
    // change (the cursor y stays in the viewport but the scroll offset changes)
    // We can also check scroll_position
    let scroll_pos = tmux.query("#{scroll_position}");
    let scroll_num: i32 = scroll_pos.parse().unwrap_or(0);
    assert!(
        scroll_num > 0,
        "page-up should scroll back, scroll_position={scroll_pos}"
    );

    // Page down should reduce scroll position
    send_copy_cmd(&tmux, "page-down");
    std::thread::sleep(Duration::from_millis(200));
    let scroll_after_down = tmux.query("#{scroll_position}");
    let scroll_down_num: i32 = scroll_after_down.parse().unwrap_or(-1);
    assert!(
        scroll_down_num < scroll_num,
        "page-down should reduce scroll position: before={scroll_num}, after={scroll_down_num}"
    );

    send_copy_cmd(&tmux, "cancel");
}

#[test]
fn history_navigation_scroll_back() {
    let (tmux, mut client) = setup(80, 24);
    set_mode_keys(&tmux, "vi");

    // Generate output so we have history
    client.write_str("echo 'EARLY_OUTPUT_MARKER'\r");
    std::thread::sleep(Duration::from_millis(200));
    for i in 0..40 {
        client.write_str(&format!("echo 'filler line {i}'\r"));
        std::thread::sleep(Duration::from_millis(30));
    }
    std::thread::sleep(Duration::from_millis(500));
    client.read_raw();

    enter_copy_mode(&tmux);

    // Go to history top
    send_copy_cmd(&tmux, "history-top");
    std::thread::sleep(Duration::from_millis(200));

    // Capture the pane to see if we scrolled back
    let _captured = tmux.capture_pane();
    // The early marker should be visible after scrolling to top
    // (or at least we should be scrolled back significantly)
    let scroll_pos = tmux.query("#{scroll_position}");
    let scroll_num: i32 = scroll_pos.parse().unwrap_or(0);
    assert!(
        scroll_num > 0,
        "history-top should scroll to top of history, scroll_position={scroll_pos}"
    );

    // Go to history bottom
    send_copy_cmd(&tmux, "history-bottom");
    std::thread::sleep(Duration::from_millis(200));
    let scroll_pos_bottom = tmux.query("#{scroll_position}");
    let scroll_bottom_num: i32 = scroll_pos_bottom.parse().unwrap_or(-1);
    assert_eq!(
        scroll_bottom_num, 0,
        "history-bottom should return to scroll_position=0, got {scroll_bottom_num}"
    );

    send_copy_cmd(&tmux, "cancel");
}

#[test]
fn enter_copy_mode_via_prefix_key() {
    let (tmux, mut client) = setup(80, 24);
    set_mode_keys(&tmux, "vi");

    // Enter copy mode using the actual key sequence, prefix followed by [
    client.send_key("C-b");
    std::thread::sleep(Duration::from_millis(50));
    client.send_key("[");
    std::thread::sleep(Duration::from_millis(500));

    assert_eq!(pane_in_mode(&tmux), "1", "prefix+[ should enter copy mode");

    // Exit with q
    client.send_key("q");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(pane_in_mode(&tmux), "0", "q should exit copy mode");
}

#[test]
fn copy_mode_word_navigation_vi() {
    let (tmux, mut client) = setup(80, 10);
    set_mode_keys(&tmux, "vi");

    // printf produces output lines without interleaved prompts.
    // Use 80-col terminal so the printf command doesn't wrap.
    client.write_str("printf 'A line of words\\n\\tIndented line\\nAnother line...\\n'\r");
    std::thread::sleep(Duration::from_millis(500));
    client.read_raw();

    enter_copy_mode(&tmux);
    // Go up 3 output lines to land on "A line of words"
    for _ in 0..3 {
        send_copy_cmd(&tmux, "cursor-up");
    }
    send_copy_cmd(&tmux, "start-of-line");

    // Select from start using next-word-end. "A" is a single-char word, and
    // since the cursor is already at the end of "A", next-word-end advances
    // to the end of the next word "line", selecting "A line".
    send_copy_cmd(&tmux, "begin-selection");
    send_copy_cmd(&tmux, "next-word-end");
    send_copy_cmd(&tmux, "copy-selection");

    std::thread::sleep(Duration::from_millis(200));
    let buf = show_buffer(&tmux);
    assert_eq!(
        buf, "A line",
        "next-word-end from 'A' should select through end of 'line'"
    );
}

#[test]
fn half_page_up_down() {
    let (tmux, mut client) = setup(80, 24);
    set_mode_keys(&tmux, "vi");

    // Generate scrollback
    for i in 0..50 {
        client.write_str(&format!("echo 'HALF_PAGE_LINE_{i}'\r"));
        std::thread::sleep(Duration::from_millis(30));
    }
    std::thread::sleep(Duration::from_millis(500));
    client.read_raw();

    enter_copy_mode(&tmux);

    // Half page up
    send_copy_cmd(&tmux, "halfpage-up");
    std::thread::sleep(Duration::from_millis(200));
    let scroll_pos = tmux.query("#{scroll_position}");
    let scroll_num: i32 = scroll_pos.parse().unwrap_or(0);
    assert!(
        scroll_num > 0,
        "halfpage-up should scroll back, scroll_position={scroll_pos}"
    );

    // Half page down
    send_copy_cmd(&tmux, "halfpage-down");
    std::thread::sleep(Duration::from_millis(200));
    let scroll_after = tmux.query("#{scroll_position}");
    let scroll_after_num: i32 = scroll_after.parse().unwrap_or(-1);
    assert!(
        scroll_after_num < scroll_num,
        "halfpage-down should reduce scroll, before={scroll_num} after={scroll_after_num}"
    );

    send_copy_cmd(&tmux, "cancel");
}

// Ported from regress/copy-mode-test-emacs.sh.
// Exercises word and space navigation and selection in emacs copy mode against
// a fixed input file. The shape mirrors the upstream regress script:
// each block sends a sequence of motion, select and copy commands and
// asserts the resulting paste-buffer contents.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "predates the lint; splitting it up is separate work"
)]
fn copy_mode_emacs_word_navigation() {
    let mut tmux = TmuxTestHarness::new();
    // The pane runs `cat copy-mode-test.txt` to render the file, then
    // moves the cursor to (15,9) and runs `cat` again so the pane stays
    // alive. window-size manual locks the pane to 40x10.
    let test_file = std::fs::canonicalize("regress/copy-mode-test.txt")
        .expect("regress/copy-mode-test.txt missing");
    let cmd = format!("cat {}; printf '\\e[9;15H'; cat", test_file.display());
    tmux.new_session()
        .args(["-x", "40", "-y", "10", &cmd])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));

    tmux.cmd()
        .args(["set", "-g", "window-size", "manual"])
        .run()
        .assert_success();
    tmux.cmd()
        .args(["set-window-option", "-g", "mode-keys", "emacs"])
        .run()
        .assert_success();
    tmux.cmd()
        .args(["set-window-option", "-g", "word-separators", ""])
        .run()
        .assert_success();
    // Wait for the cat output to fully populate the pane before entering
    // copy mode: the printf after it moves the cursor to (14,8).
    tmux.wait_for(
        "#{cursor_x},#{cursor_y}",
        |v| v == "14,8",
        Duration::from_secs(10),
    );
    tmux.cmd().args(["copy-mode"]).run().assert_success();
    tmux.send_keys(&["-X", "history-top"]).assert_success();
    tmux.send_keys(&["-X", "start-of-line"]).assert_success();

    // Helper: run -X cmd then sleep briefly to let the pane catch up.
    let x = |cmd: &str| {
        tmux.send_keys(&["-X", cmd]).assert_success();
    };
    let buf = || tmux.cmd().args(["show-buffer"]).run().stdout_str();

    // previous-word and previous-space at start-of-text yield empty selection.
    x("begin-selection");
    x("previous-word");
    x("previous-space");
    x("previous-word");
    x("copy-selection");
    assert_eq!(buf(), "", "previous-word at start should yield empty");

    // next-word-end does not skip single-letter words.
    x("next-word-end");
    x("begin-selection");
    x("previous-word");
    x("copy-selection");
    assert_eq!(
        buf(),
        "A",
        "next-word-end should land on single-letter word A"
    );

    // next-word-end wraps around indented line breaks. The line is
    // indented with a tab, which is copied as a tab.
    x("next-word");
    x("next-word");
    x("next-word");
    x("begin-selection");
    x("next-word-end");
    x("next-word-end");
    x("copy-selection");
    assert_eq!(buf(), "words\n\tIndented");

    // next-word wraps around un-indented line breaks.
    x("next-word");
    x("begin-selection");
    x("next-word");
    x("copy-selection");
    assert_eq!(buf(), "line\n");

    // next-word-end treats periods as letters.
    x("next-word");
    x("begin-selection");
    x("next-word-end");
    x("copy-selection");
    assert_eq!(buf(), "line...");

    // previous-word and next-word treat periods as letters.
    x("previous-word");
    x("begin-selection");
    x("next-word");
    x("copy-selection");
    assert_eq!(buf(), "line...\n");

    // previous-space and next-space treat periods as letters.
    x("previous-space");
    x("begin-selection");
    x("next-space");
    x("copy-selection");
    assert_eq!(buf(), "line...\n");

    // next-word and next-word-end treat other symbols as letters.
    x("begin-selection");
    x("next-word");
    x("next-word");
    x("next-word-end");
    x("next-word-end");
    x("copy-selection");
    assert_eq!(buf(), "... @nd then $ym_bols[]{}");

    // previous-word treats other symbols as letters and next-word wraps
    // around for indented symbols.
    x("previous-word");
    x("begin-selection");
    x("next-word");
    x("copy-selection");
    assert_eq!(buf(), "$ym_bols[]{}\n ");

    // next-word-end treats digits as letters.
    x("next-word-end");
    x("begin-selection");
    x("next-word-end");
    x("copy-selection");
    assert_eq!(buf(), " 500xyz");

    // previous-word treats digits as letters.
    x("begin-selection");
    x("previous-word");
    x("copy-selection");
    assert_eq!(buf(), "500xyz");

    // next-word, next-word-end, next-space, next-space-end stop at end of text.
    // The upstream regress assertion is "500xyz", but the cursor actually
    // walks into the trailing empty pane lines on both C tmux 3.5a and
    // tmux-rs, so the captured selection contains trailing newlines. Both
    // implementations agree, so we test the bug-compatible behavior.
    x("begin-selection");
    x("next-word");
    x("next-word-end");
    x("next-word");
    x("next-space");
    x("next-space-end");
    x("copy-selection");
    assert_eq!(buf(), "500xyz\n\n\n\n\n");
}

// ---------------------------------------------------------------------------
// New tests: broader copy-mode coverage
// ---------------------------------------------------------------------------

/// Helper: send a copy-mode command with arguments via send-keys -X.
fn send_copy_cmd_with_args(tmux: &TmuxTestHarness, args: &[&str]) {
    let mut all = vec!["-X"];
    all.extend(args);
    tmux.send_keys(&all).assert_success();
    std::thread::sleep(Duration::from_millis(100));
}

// 1. Rectangle selection
#[test]
fn rectangle_selection_vi() {
    let (tmux, mut client) = setup(40, 10);
    set_mode_keys(&tmux, "vi");

    // printf produces 3 output lines without interleaved prompts.
    run_in_pane(
        &tmux,
        &mut client,
        "printf 'AAAA BBBB\\nCCCC DDDD\\nEEEE FFFF\\n'",
        "EEEE FFFF",
    );

    enter_copy_mode(&tmux);
    // Go up 3 output lines to land on "AAAA BBBB"
    for _ in 0..3 {
        send_copy_cmd(&tmux, "cursor-up");
    }
    send_copy_cmd(&tmux, "start-of-line");

    // Begin selection, toggle rectangle mode, move right and down, copy
    send_copy_cmd(&tmux, "begin-selection");
    send_copy_cmd(&tmux, "rectangle-toggle");
    // Move right 3 chars and down 1 line to select a 4x2 rectangle
    send_copy_cmd(&tmux, "cursor-right");
    send_copy_cmd(&tmux, "cursor-right");
    send_copy_cmd(&tmux, "cursor-right");
    send_copy_cmd(&tmux, "cursor-down");
    send_copy_cmd(&tmux, "copy-selection");

    std::thread::sleep(Duration::from_millis(200));
    let buf = show_buffer(&tmux);
    // Rectangle selection of first 4 cols over 2 rows should give "AAAA\nCCCC"
    assert!(
        buf.contains("AAAA") && buf.contains("CCCC"),
        "rectangle selection should capture AAAA and CCCC, got: {buf:?}"
    );
}

// 1b. Rectangle toggle enters and exits rectangle mode (no buffer needed)
#[test]
fn rectangle_toggle_vi() {
    let (tmux, mut client) = setup(40, 10);
    set_mode_keys(&tmux, "vi");

    fill_pane(&tmux, &mut client, &["hello world"]);

    enter_copy_mode(&tmux);
    send_copy_cmd(&tmux, "begin-selection");
    send_copy_cmd(&tmux, "rectangle-toggle");

    // Check selection_active is still 1 (selection is on)
    let sel = tmux.query("#{selection_active}");
    assert_eq!(
        sel, "1",
        "selection should be active after rectangle-toggle"
    );

    // Toggle off
    send_copy_cmd(&tmux, "rectangle-toggle");
    let sel2 = tmux.query("#{selection_active}");
    assert_eq!(
        sel2, "1",
        "selection should still be active after second rectangle-toggle"
    );

    send_copy_cmd(&tmux, "cancel");
}

// 2. Jump to character
#[test]
fn jump_forward_vi() {
    let (tmux, mut client) = setup(40, 10);
    set_mode_keys(&tmux, "vi");

    fill_pane(&tmux, &mut client, &["abcdefghij"]);

    enter_copy_mode(&tmux);
    // Go up 1 line from the prompt to land on the echoed output line.
    send_copy_cmd(&tmux, "cursor-up");
    send_copy_cmd(&tmux, "start-of-line");

    let x_before = tmux.query("#{copy_cursor_x}");
    assert_eq!(x_before, "0");

    // jump-forward to 'e'
    send_copy_cmd_with_args(&tmux, &["jump-forward", "e"]);
    let x_after = tmux.query("#{copy_cursor_x}");
    assert_eq!(
        x_after, "4",
        "jump-forward 'e' should move cursor to column 4"
    );

    send_copy_cmd(&tmux, "cancel");
}

#[test]
fn jump_backward_vi() {
    let (tmux, mut client) = setup(40, 10);
    set_mode_keys(&tmux, "vi");

    fill_pane(&tmux, &mut client, &["abcdefghij"]);

    enter_copy_mode(&tmux);
    // Go up 1 line from the prompt to land on the echoed output line.
    send_copy_cmd(&tmux, "cursor-up");
    send_copy_cmd(&tmux, "start-of-line");

    // Move to end first
    send_copy_cmd(&tmux, "end-of-line");

    // jump-backward to 'c'
    send_copy_cmd_with_args(&tmux, &["jump-backward", "c"]);
    let x_after = tmux.query("#{copy_cursor_x}");
    assert_eq!(
        x_after, "2",
        "jump-backward 'c' should move cursor to column 2"
    );

    send_copy_cmd(&tmux, "cancel");
}

#[test]
fn jump_again_vi() {
    let (tmux, mut client) = setup(40, 10);
    set_mode_keys(&tmux, "vi");

    fill_pane(&tmux, &mut client, &["abcaefaghi"]);

    enter_copy_mode(&tmux);
    // Go up 1 line from the prompt to land on the echoed output line.
    send_copy_cmd(&tmux, "cursor-up");
    send_copy_cmd(&tmux, "start-of-line");

    // jump-forward to 'a' -- from col 0 which is 'a', should find next 'a' at
    // col 3
    send_copy_cmd_with_args(&tmux, &["jump-forward", "a"]);
    let x1 = tmux.query("#{copy_cursor_x}");
    assert_eq!(x1, "3", "first jump-forward 'a' should land at col 3");

    // jump-again should find the next 'a' at col 6
    send_copy_cmd(&tmux, "jump-again");
    let x2 = tmux.query("#{copy_cursor_x}");
    assert_eq!(x2, "6", "jump-again should land at col 6 (third 'a')");

    send_copy_cmd(&tmux, "cancel");
}

// 3. Search backward
#[test]
fn search_backward_vi() {
    let (tmux, mut client) = setup(40, 10);
    set_mode_keys(&tmux, "vi");

    fill_pane(
        &tmux,
        &mut client,
        &["alpha beta gamma", "delta epsilon zeta"],
    );

    enter_copy_mode(&tmux);

    // search-backward with an argument (the search term)
    send_copy_cmd_with_args(&tmux, &["search-backward", "alpha"]);
    std::thread::sleep(Duration::from_millis(300));

    // After finding "alpha", cursor should be on column 0 of that line
    let x = tmux.query("#{copy_cursor_x}");
    assert_eq!(
        x, "0",
        "search-backward 'alpha' should place cursor at col 0"
    );

    // Capture the pane to verify we scrolled to the right place
    let captured = tmux.capture_pane();
    assert!(
        captured.contains("alpha"),
        "pane should show the line with 'alpha' after search"
    );

    send_copy_cmd(&tmux, "cancel");
}

// 4. Append to buffer
#[test]
fn append_selection_vi() {
    let (tmux, mut client) = setup(80, 10);
    set_mode_keys(&tmux, "vi");

    // Verify append-selection doesn't crash the server (was a use-after-free
    // in paste_set when the borrowed buffer name was freed during replacement).
    fill_pane(&tmux, &mut client, &["ALPHA BETA"]);

    enter_copy_mode(&tmux);
    send_copy_cmd(&tmux, "cursor-up");
    send_copy_cmd(&tmux, "start-of-line");

    // Select and copy to create a buffer
    send_copy_cmd(&tmux, "begin-selection");
    send_copy_cmd(&tmux, "cursor-right");
    send_copy_cmd(&tmux, "cursor-right");
    send_copy_cmd(&tmux, "cursor-right");
    send_copy_cmd(&tmux, "cursor-right");
    send_copy_cmd(&tmux, "copy-selection");
    std::thread::sleep(Duration::from_millis(300));

    // Re-enter copy mode and append-selection (this used to crash the server)
    enter_copy_mode(&tmux);
    send_copy_cmd(&tmux, "cursor-up");
    send_copy_cmd(&tmux, "start-of-line");
    send_copy_cmd(&tmux, "begin-selection");
    send_copy_cmd(&tmux, "cursor-right");
    send_copy_cmd(&tmux, "cursor-right");
    send_copy_cmd(&tmux, "cursor-right");
    send_copy_cmd(&tmux, "cursor-right");
    send_copy_cmd(&tmux, "append-selection");
    std::thread::sleep(Duration::from_millis(300));

    // Server should still be alive
    let result = tmux.cmd().args(["list-sessions"]).run();
    assert!(
        result.success(),
        "server should still be alive after append-selection"
    );
}

// 5. Word movement: w/b/e (next-word, previous-word, next-word-end)
#[test]
fn word_movement_vi() {
    let (tmux, mut client) = setup(40, 10);
    set_mode_keys(&tmux, "vi");

    fill_pane(&tmux, &mut client, &["one two three four"]);

    enter_copy_mode(&tmux);
    // Go up 1 line from the prompt to land on the echoed output line.
    send_copy_cmd(&tmux, "cursor-up");
    send_copy_cmd(&tmux, "start-of-line");

    // Cursor at col 0 ("one")
    let x0 = tmux.query("#{copy_cursor_x}");
    assert_eq!(x0, "0", "should start at col 0");

    // next-word should move to "two" (col 4)
    send_copy_cmd(&tmux, "next-word");
    let x1 = tmux.query("#{copy_cursor_x}");
    assert_eq!(x1, "4", "next-word from 'one' should move to col 4 ('two')");

    // next-word again should move to "three" (col 8)
    send_copy_cmd(&tmux, "next-word");
    let x2 = tmux.query("#{copy_cursor_x}");
    assert_eq!(
        x2, "8",
        "next-word from 'two' should move to col 8 ('three')"
    );

    // previous-word should go back to "two" (col 4)
    send_copy_cmd(&tmux, "previous-word");
    let x3 = tmux.query("#{copy_cursor_x}");
    assert_eq!(
        x3, "4",
        "previous-word from 'three' should move back to col 4 ('two')"
    );

    // next-word-end from "two" should land on 'o' of "two" (col 6)
    send_copy_cmd(&tmux, "next-word-end");
    let x4 = tmux.query("#{copy_cursor_x}");
    assert_eq!(
        x4, "6",
        "next-word-end from start of 'two' should land at col 6 (end of 'two')"
    );

    send_copy_cmd(&tmux, "cancel");
}

// 6. Top, middle and bottom of visible screen
#[test]
fn top_middle_bottom_line_vi() {
    let (tmux, mut client) = setup(40, 10);
    set_mode_keys(&tmux, "vi");

    // Fill enough content to have a full screen
    for i in 0..15 {
        client.write_str(&format!("echo 'line_{i}'\r"));
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(500));
    client.read_raw();

    enter_copy_mode(&tmux);

    // top-line: cursor goes to top visible row
    send_copy_cmd(&tmux, "top-line");
    let y_top: i32 = tmux.query("#{copy_cursor_y}").parse().unwrap_or(-1);
    assert_eq!(y_top, 0, "top-line should put cursor at row 0");

    // bottom-line: cursor goes to bottom visible row
    send_copy_cmd(&tmux, "bottom-line");
    let y_bottom: i32 = tmux.query("#{copy_cursor_y}").parse().unwrap_or(-1);
    // The visible area is 10 rows minus 1 for status bar = 9 data rows (0-8)
    assert!(
        y_bottom >= 7,
        "bottom-line should put cursor near bottom of visible area, got y={y_bottom}"
    );

    // middle-line: cursor goes to middle visible row
    send_copy_cmd(&tmux, "middle-line");
    let y_mid: i32 = tmux.query("#{copy_cursor_y}").parse().unwrap_or(-1);
    assert!(
        y_mid > y_top && y_mid < y_bottom,
        "middle-line y={y_mid} should be between top={y_top} and bottom={y_bottom}"
    );

    send_copy_cmd(&tmux, "cancel");
}

// 7. Beginning and end of line, back-to-indentation
#[test]
fn start_end_of_line_vi() {
    let (tmux, mut client) = setup(40, 10);
    set_mode_keys(&tmux, "vi");

    fill_pane(&tmux, &mut client, &["hello world test"]);

    enter_copy_mode(&tmux);
    send_copy_cmd(&tmux, "history-top");

    // end-of-line
    send_copy_cmd(&tmux, "end-of-line");
    let x_end: i32 = tmux.query("#{copy_cursor_x}").parse().unwrap_or(-1);
    assert!(
        x_end > 0,
        "end-of-line should move cursor past col 0, got {x_end}"
    );

    // start-of-line
    send_copy_cmd(&tmux, "start-of-line");
    let x_start = tmux.query("#{copy_cursor_x}");
    assert_eq!(x_start, "0", "start-of-line should move cursor to col 0");

    send_copy_cmd(&tmux, "cancel");
}

#[test]
fn back_to_indentation_vi() {
    let (tmux, mut client) = setup(40, 10);
    set_mode_keys(&tmux, "vi");

    // Use printf to get a line with leading whitespace
    run_in_pane(
        &tmux,
        &mut client,
        "printf '    indented\\n'",
        "    indented",
    );

    enter_copy_mode(&tmux);
    // Go up 1 line from the prompt to land on the indented output line.
    send_copy_cmd(&tmux, "cursor-up");
    send_copy_cmd(&tmux, "start-of-line");
    let x_start = tmux.query("#{copy_cursor_x}");
    assert_eq!(x_start, "0", "start-of-line should be at col 0");

    // back-to-indentation should skip whitespace
    send_copy_cmd(&tmux, "back-to-indentation");
    let x_indent: i32 = tmux.query("#{copy_cursor_x}").parse().unwrap_or(0);
    assert!(
        x_indent >= 4,
        "back-to-indentation should skip leading spaces, got col {x_indent}"
    );

    send_copy_cmd(&tmux, "cancel");
}

// 8. Copy pipe
#[test]
fn copy_pipe_vi() {
    let (tmux, mut client) = setup(40, 10);
    set_mode_keys(&tmux, "vi");

    // Single output line, 1 line above the prompt.
    run_in_pane(
        &tmux,
        &mut client,
        "printf 'PIPE_TEST_DATA here\\n'",
        "PIPE_TEST_DATA here",
    );

    enter_copy_mode(&tmux);
    // Go up 1 output line to land on "PIPE_TEST_DATA here"
    send_copy_cmd(&tmux, "cursor-up");
    send_copy_cmd(&tmux, "start-of-line");

    send_copy_cmd(&tmux, "begin-selection");
    send_copy_cmd(&tmux, "next-word-end");

    // copy-pipe to cat (stores to buffer and pipes to command)
    send_copy_cmd_with_args(&tmux, &["copy-pipe", "cat > /tmp/tmux-copy-pipe-test"]);
    std::thread::sleep(Duration::from_millis(300));

    let buf = show_buffer(&tmux);
    assert!(
        buf.contains("PIPE_TEST"),
        "copy-pipe should store to buffer, got: {buf:?}"
    );
}

// 9. Emacs mode basics
#[test]
fn emacs_enter_exit_copy_mode() {
    let (tmux, mut _client) = setup(40, 10);
    set_mode_keys(&tmux, "emacs");

    enter_copy_mode(&tmux);
    assert_eq!(pane_in_mode(&tmux), "1", "should be in copy mode (emacs)");

    // Cancel exits copy mode in emacs
    send_copy_cmd(&tmux, "cancel");
    assert_eq!(
        pane_in_mode(&tmux),
        "0",
        "cancel should exit emacs copy mode"
    );
}

#[test]
fn emacs_cursor_movement() {
    let (tmux, mut client) = setup(40, 10);
    set_mode_keys(&tmux, "emacs");

    fill_pane(&tmux, &mut client, &["emacs cursor test line"]);

    enter_copy_mode(&tmux);
    send_copy_cmd(&tmux, "history-top");
    send_copy_cmd(&tmux, "start-of-line");

    let x0 = tmux.query("#{copy_cursor_x}");
    assert_eq!(x0, "0", "should start at col 0 (emacs)");

    // cursor-right
    send_copy_cmd(&tmux, "cursor-right");
    let x1 = tmux.query("#{copy_cursor_x}");
    assert_eq!(x1, "1", "cursor-right should move to col 1 (emacs)");

    // cursor-left
    send_copy_cmd(&tmux, "cursor-left");
    let x2 = tmux.query("#{copy_cursor_x}");
    assert_eq!(x2, "0", "cursor-left should move back to col 0 (emacs)");

    // end-of-line
    send_copy_cmd(&tmux, "end-of-line");
    let x_end: i32 = tmux.query("#{copy_cursor_x}").parse().unwrap_or(-1);
    assert!(
        x_end > 0,
        "end-of-line should move past col 0 (emacs), got {x_end}"
    );

    // start-of-line
    send_copy_cmd(&tmux, "start-of-line");
    let x_home = tmux.query("#{copy_cursor_x}");
    assert_eq!(x_home, "0", "start-of-line should return to col 0 (emacs)");

    send_copy_cmd(&tmux, "cancel");
}

#[test]
fn emacs_selection_with_begin_selection() {
    let (tmux, mut client) = setup(40, 10);
    set_mode_keys(&tmux, "emacs");

    fill_pane(&tmux, &mut client, &["emacs select test"]);

    enter_copy_mode(&tmux);
    send_copy_cmd(&tmux, "history-top");
    send_copy_cmd(&tmux, "start-of-line");

    // begin-selection (C-Space in emacs)
    send_copy_cmd(&tmux, "begin-selection");
    let sel = tmux.query("#{selection_active}");
    assert_eq!(
        sel, "1",
        "begin-selection should activate selection in emacs"
    );

    // Move right to extend selection
    send_copy_cmd(&tmux, "cursor-right");
    send_copy_cmd(&tmux, "cursor-right");
    send_copy_cmd(&tmux, "cursor-right");

    // Selection should still be active
    let sel2 = tmux.query("#{selection_active}");
    assert_eq!(
        sel2, "1",
        "selection should remain active after cursor movement (emacs)"
    );

    // clear-selection
    send_copy_cmd(&tmux, "clear-selection");
    let sel3 = tmux.query("#{selection_active}");
    assert_eq!(
        sel3, "0",
        "clear-selection should deactivate selection (emacs)"
    );

    send_copy_cmd(&tmux, "cancel");
}

#[test]
fn emacs_next_previous_word() {
    let (tmux, mut client) = setup(40, 10);
    set_mode_keys(&tmux, "emacs");

    fill_pane(&tmux, &mut client, &["alpha beta gamma"]);

    enter_copy_mode(&tmux);
    send_copy_cmd(&tmux, "history-top");
    send_copy_cmd(&tmux, "start-of-line");

    // next-word
    send_copy_cmd(&tmux, "next-word");
    let x1: i32 = tmux.query("#{copy_cursor_x}").parse().unwrap_or(-1);
    assert!(x1 > 0, "next-word should move past col 0 (emacs), got {x1}");

    // previous-word
    send_copy_cmd(&tmux, "previous-word");
    let x2 = tmux.query("#{copy_cursor_x}");
    assert_eq!(
        x2, "0",
        "previous-word should return to start of first word (emacs)"
    );

    send_copy_cmd(&tmux, "cancel");
}

// Additional cursor movement tests

#[test]
fn cursor_down_up_multiple_vi() {
    let (tmux, mut client) = setup(40, 10);
    set_mode_keys(&tmux, "vi");

    for i in 0..8 {
        client.write_str(&format!("echo 'row_{i}'\r"));
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(300));
    client.read_raw();

    enter_copy_mode(&tmux);
    send_copy_cmd(&tmux, "history-top");

    let y0: i32 = tmux.query("#{copy_cursor_y}").parse().unwrap_or(-1);

    // Move down 3 times
    send_copy_cmd(&tmux, "cursor-down");
    send_copy_cmd(&tmux, "cursor-down");
    send_copy_cmd(&tmux, "cursor-down");
    let y3: i32 = tmux.query("#{copy_cursor_y}").parse().unwrap_or(-1);
    assert_eq!(
        y3,
        y0 + 3,
        "three cursor-down should move 3 rows from {y0}, got {y3}"
    );

    // Move up 2 times
    send_copy_cmd(&tmux, "cursor-up");
    send_copy_cmd(&tmux, "cursor-up");
    let y1: i32 = tmux.query("#{copy_cursor_y}").parse().unwrap_or(-1);
    assert_eq!(
        y1,
        y0 + 1,
        "two cursor-up from row {y3} should give {}, got {y1}",
        y0 + 1
    );

    send_copy_cmd(&tmux, "cancel");
}

#[test]
fn search_backward_positions_cursor_vi() {
    let (tmux, mut client) = setup(60, 10);
    set_mode_keys(&tmux, "vi");

    client.write_str("echo 'the quick brown fox jumps'\r");
    std::thread::sleep(Duration::from_millis(300));
    client.read_raw();

    enter_copy_mode(&tmux);

    // search-backward for "brown"
    send_copy_cmd_with_args(&tmux, &["search-backward", "brown"]);
    std::thread::sleep(Duration::from_millis(300));

    let y: i32 = tmux.query("#{copy_cursor_y}").parse().unwrap_or(-1);
    assert!(y >= 0, "search-backward should position cursor, got y={y}");

    // Verify still in copy mode after search
    assert_eq!(
        pane_in_mode(&tmux),
        "1",
        "should remain in copy mode after search"
    );

    send_copy_cmd(&tmux, "cancel");
}

/// tmux 3.8 keeps tabs in the grid, so copying a line with a tab gives the
/// tab back instead of spaces.
#[test]
fn copy_mode_keeps_tabs() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "40", "-y", "10", "printf 'a\\tb\\n'; cat"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    tmux.wait_for("#{cursor_y}", |y| y == "1", Duration::from_secs(5));

    tmux.cmd().args(["copy-mode"]).run().assert_success();
    for cmd in [
        "history-top",
        "start-of-line",
        "begin-selection",
        "end-of-line",
        "copy-selection",
    ] {
        send_copy_cmd(&tmux, cmd);
    }
    assert_eq!(show_buffer(&tmux), "a\tb");
}

/// copy-pipe runs its command in the server's directory, not the home
/// directory (upstream b21b1ee9).
#[test]
fn copy_pipe_runs_in_server_directory() {
    let t = Duration::from_secs(5);
    let out = std::env::temp_dir().join(format!("tmux-copy-pipe-{}", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "40", "-y", "10", "printf 'x\\n'; exec sleep 1000"])
        .run()
        .assert_success();
    tmux.wait_ready(t);
    tmux.wait_for("#{cursor_y}", |y| y == "1", t);
    tmux.cmd().args(["copy-mode"]).run().assert_success();
    send_copy_cmd(&tmux, "begin-selection");
    let cmd = format!("pwd > {}", out.display());
    tmux.cmd()
        .args(["send-keys", "-X", "copy-pipe", &cmd])
        .run()
        .assert_success();
    let start = std::time::Instant::now();
    let pwd = loop {
        if let Ok(s) = std::fs::read_to_string(&out)
            && s.ends_with('\n')
        {
            break s;
        }
        assert!(start.elapsed() < t, "copy-pipe command did not run");
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = std::fs::remove_file(&out);
    let here = std::env::current_dir().unwrap();
    assert_eq!(pwd.trim_end(), here.to_str().unwrap());
}

/// A copy command's arguments are expanded with the formats of the copy
/// mode that runs it: the buffer prefix of copy-selection reads the
/// selection, the cursor and the line under it.
#[test]
fn a_copy_command_expands_the_formats_of_its_mode() {
    let t = Duration::from_secs(5);
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args([
            "-x",
            "40",
            "-y",
            "10",
            "printf 'hello world\\n'; exec sleep 1000",
        ])
        .run()
        .assert_success();
    tmux.wait_ready(t);
    tmux.wait_for("#{cursor_y}", |y| y == "1", t);
    tmux.cmd().args(["copy-mode"]).run().assert_success();
    for cmd in [
        "history-top",
        "start-of-line",
        "begin-selection",
        "end-of-line",
    ] {
        send_copy_cmd(&tmux, cmd);
    }
    tmux.send_keys(&[
        "-X",
        "copy-selection",
        "p#{selection_present}#{copy_cursor_y}#{copy_cursor_line}-",
    ])
    .assert_success();
    let names = tmux
        .cmd()
        .args(["list-buffers", "-F", "#{buffer_name}"])
        .run()
        .stdout_trimmed();
    assert_eq!(names, "p10hello world-0");
}

/// Copy mode redraws its selection when mode-style changes through a user
/// option (upstream 588013bb).
#[test]
fn selection_follows_mode_style() {
    let t = Duration::from_secs(5);
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args([
            "-x",
            "40",
            "-y",
            "10",
            "printf 'hello world\\n'; exec sleep 1000",
        ])
        .run()
        .assert_success();
    tmux.wait_ready(t);
    tmux.wait_for("#{cursor_y}", |y| y == "1", t);
    tmux.cmd()
        .args(["set", "-g", "@c", "blue"])
        .run()
        .assert_success();
    tmux.cmd()
        .args(["set", "-g", "mode-style", "bg=#{@c}"])
        .run()
        .assert_success();
    let mut pty = PtyClient::attach(&tmux, 40, 10);
    tmux.wait_for("#{session_attached}", |v| v == "1", t);
    tmux.cmd().args(["copy-mode"]).run().assert_success();
    for cmd in [
        "history-top",
        "start-of-line",
        "begin-selection",
        "end-of-line",
    ] {
        send_copy_cmd(&tmux, cmd);
    }
    std::thread::sleep(Duration::from_millis(200));
    pty.read_raw();
    tmux.cmd()
        .args(["set", "-g", "@c", "red"])
        .run()
        .assert_success();
    // Red background is SGR 41.
    let start = std::time::Instant::now();
    let mut out = Vec::new();
    while !out.windows(3).any(|w| w == b"41m") {
        assert!(
            start.elapsed() < t,
            "selection was not redrawn with the new style"
        );
        out.extend(pty.read_raw());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A forward search with emacs keys puts the cursor after the match.
/// With history above the screen the row is worked out from the
/// absolute line, which wrapped below zero on the way (C's unsigned
/// arithmetic) and stopped debug builds.
#[test]
fn search_forward_emacs_with_history() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args([
            "-x",
            "80",
            "-y",
            "24",
            "sh -c 'i=0; while [ $i -lt 60 ]; do echo line $i; i=$((i+1)); done; exec sleep 1000'",
        ])
        .run()
        .assert_success();
    tmux.wait_for(
        "#{history_size}",
        |v| v.trim() == "37",
        Duration::from_secs(5),
    );
    tmux.cmd()
        .args(["set", "-g", "mode-keys", "emacs"])
        .run()
        .assert_success();
    for args in [
        &["copy-mode"][..],
        &["send-keys", "-X", "history-top"],
        &["send-keys", "-X", "search-forward", "line 4"],
    ] {
        tmux.cmd().args(args).run().assert_success();
    }
    assert_eq!(
        tmux.query("#{copy_cursor_x} #{copy_cursor_y} #{scroll_position}")
            .trim(),
        "6 4 37"
    );
}

/// A pane that printed `text` (for printf) in copy mode after
/// `previous-prompt`: the line the cursor is on.
fn line_after_previous_prompt(text: &str) -> String {
    let mut tmux = TmuxTestHarness::new();
    let command = format!("sh -c 'printf \"{text}\"; exec sleep 1000'");
    tmux.new_session()
        .args(["-x", "40", "-y", "10", &command])
        .run()
        .assert_success();
    tmux.wait_for("#{cursor_y}", |v| v.trim() == "4", Duration::from_secs(5));
    for args in [&["copy-mode"][..], &["send-keys", "-X", "previous-prompt"]] {
        tmux.cmd().args(args).run().assert_success();
    }
    tmux.query("#{copy_cursor_y} #{copy_cursor_line}")
        .trim()
        .to_string()
}

/// previous-prompt moves to the line a shell marked as a prompt (OSC
/// 133 A). Going up was an addition that wraps in C and stopped debug
/// builds.
#[test]
fn previous_prompt_finds_the_marked_line() {
    assert_eq!(
        line_after_previous_prompt(r"one\ntwo\n\033]133;A\007prompt\nthree\n"),
        "2 prompt"
    );
}

/// A shell that clears its prompt line and draws it again (EL 2) does
/// not lose the prompt mark, as in tmux 3.8.
#[test]
fn a_cleared_line_stays_a_prompt() {
    assert_eq!(
        line_after_previous_prompt(r"one\ntwo\n\033]133;A\007prompt\033[2K\rredrawn\nthree\n"),
        "2 redrawn"
    );
}

/// select-line selects the line the cursor is on, and with a prefix of
/// two that line and the next. The loop over the prefix once ran one
/// time too many, so a plain select-line took two lines.
#[test]
fn select_line_selects_one_line() {
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args([
            "-x",
            "40",
            "-y",
            "10",
            "printf 'one\\ntwo\\nthree\\nfour\\n'; exec sleep 1000",
        ])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    tmux.wait_for("#{cursor_y}", |y| y == "4", Duration::from_secs(5));

    tmux.cmd().args(["copy-mode"]).run().assert_success();
    for cmd in [
        "history-top",
        "cursor-down",
        "select-line",
        "copy-selection",
    ] {
        send_copy_cmd(&tmux, cmd);
    }
    assert_eq!(show_buffer(&tmux), "two");

    send_copy_cmd(&tmux, "clear-selection");
    send_copy_cmd(&tmux, "history-top");
    tmux.send_keys(&["-X", "-N", "2", "select-line"])
        .assert_success();
    send_copy_cmd(&tmux, "copy-selection");
    assert_eq!(show_buffer(&tmux), "one\ntwo");
}
