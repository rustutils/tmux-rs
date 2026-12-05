//! Read-only clients, as upstream master after 3.8 checks them (ports of
//! 610bf013 and 90ac7184, ENG-388).
//!
//! 3.8 lacks these checks, so the tests run this build only, as
//! `read_only_client_keeps_dead_pane` in `tests/key_bindings.rs` does.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

use super::harness::{self, PtyClient, TmuxTestHarness};

/// A server of this build with a session of two windows.
fn server() -> TmuxTestHarness {
    let mut h = TmuxTestHarness::with_bin(harness::cargo_bin());
    h.new_session()
        .args(["-x", "80", "-y", "24", "sleep 1000"])
        .run()
        .assert_success();
    h.cmd()
        .args(["new-window", "-d", "sleep 1000"])
        .run()
        .assert_success();
    h
}

/// What a read-only control client prints for `input`.
fn read_only_control(h: &TmuxTestHarness, input: &str) -> String {
    control_of(&harness::cargo_bin(), h, input)
}

/// What a read-only control client of `bin` prints for `input`.
fn control_of(bin: &std::path::Path, h: &TmuxTestHarness, input: &str) -> String {
    let mut child = Command::new(bin)
        .args(["-S", h.socket_path(), "-f/dev/null", "-C", "attach", "-r"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn");
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(input.as_bytes()).expect("write");
    std::thread::sleep(Duration::from_millis(500));
    drop(stdin);
    let out = child.wait_with_output().expect("wait");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn read_only_control_client_runs_only_read_only_commands() {
    let h = server();
    // Only six commands are marked read-only, list-clients is one.
    let out = read_only_control(&h, "kill-window -t :1\nlist-clients -F ok\n");
    assert!(out.contains("client is read-only"), "{out}");
    assert!(out.contains("\nok\n"), "{out}");
    assert_eq!(h.query("#{session_windows}"), "2");
}

#[test]
fn read_only_client_formats_run_no_jobs() {
    let h = server();
    let file = std::env::temp_dir().join(format!("tmux-rs-read-only-job-{}", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let input = format!("list-clients -F 'x#(touch {})y'\n", file.display());
    let out = read_only_control(&h, &input);
    std::thread::sleep(Duration::from_millis(300));
    let ran = file.exists();
    let _ = std::fs::remove_file(&file);
    assert!(out.contains("xy"), "{out}");
    assert!(!ran, "the job ran: {out}");
}

#[test]
fn read_only_client_of_the_server_user_may_drop_read_only_like_3_8() {
    // 3.8 lets only a client of the server's user use -r on a read-only
    // client. Tests run as that user, so this is the case they can see.
    for bin in [harness::reference_bin(), harness::cargo_bin()] {
        let mut h = TmuxTestHarness::with_bin(&bin);
        h.new_session().args(["sleep 1000"]).run().assert_success();
        let out = control_of(
            &bin,
            &h,
            "switch-client -r\nlist-clients -F '#{client_readonly}'\n",
        );
        assert!(
            !out.contains("client is read-only"),
            "{}: {out}",
            bin.display()
        );
        assert!(out.contains("\n0\n"), "{}: {out}", bin.display());
    }
}

#[test]
fn read_only_client_cannot_change_window_or_pane() {
    let h = server();
    h.cmd()
        .args(["split-window", "-d", "sleep 1000"])
        .run()
        .assert_success();
    let out = read_only_control(
        &h,
        "switch-client -t :1\nswitch-client -t :0.1\nattach-session -t :1\nattach-session -d\nswitch-client -t :0.0\n",
    );
    assert_eq!(out.matches("client is read-only").count(), 4, "{out}");
    assert_eq!(h.query("#{window_index}.#{pane_index}"), "0.0");
}

#[test]
fn read_only_attach_leaves_the_session_environment() {
    let h = server();
    h.cmd()
        .args(["set", "-g", "update-environment", "READ_ONLY_TEST"])
        .run()
        .assert_success();
    let mut child = Command::new(harness::cargo_bin())
        .args(["-S", h.socket_path(), "-f/dev/null", "-C", "attach", "-r"])
        .env("READ_ONLY_TEST", "from-client")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn");
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(b"switch-client -t :0\n").expect("write");
    std::thread::sleep(Duration::from_millis(500));
    drop(stdin);
    child.wait().expect("wait");
    let shown = h.cmd().args(["show-environment", "READ_ONLY_TEST"]).run();
    assert!(
        !shown.stdout_str().contains("from-client"),
        "{}",
        shown.stdout_str()
    );
}

#[test]
fn read_only_client_cannot_switch_another_client() {
    let h = server();
    h.cmd()
        .args(["new-session", "-d", "-s", "other", "sleep 1000"])
        .run()
        .assert_success();
    let (_client, _) = PtyClient::spawn_bin(
        &h,
        &harness::cargo_bin(),
        &["attach", "-t", "other"],
        80,
        24,
        &[],
    );
    h.wait_for("#{session_attached}", |v| v == "1", Duration::from_secs(5));
    let name = h
        .cmd()
        .args(["list-clients", "-F", "#{client_name}"])
        .run()
        .stdout_str()
        .trim()
        .to_string();
    let out = read_only_control(&h, &format!("switch-client -c {name} -t \\$0\n"));
    assert!(out.contains("client is read-only"), "{out}");
    let session = h
        .cmd()
        .args(["list-clients", "-F", "#{client_name} #{session_name}"])
        .run();
    assert!(
        session.stdout_str().contains(&format!("{name} other")),
        "{}",
        session.stdout_str()
    );
}

/// A server with a read-only client attached on a PTY and the client's
/// name. The window's pane runs cat.
fn server_with_read_only_client() -> (TmuxTestHarness, PtyClient, String) {
    let mut h = TmuxTestHarness::with_bin(harness::cargo_bin());
    h.new_session()
        .args(["-x", "80", "-y", "24", "cat"])
        .run()
        .assert_success();
    let (client, _) =
        PtyClient::spawn_bin(&h, &harness::cargo_bin(), &["attach", "-r"], 80, 24, &[]);
    h.wait_for("#{session_attached}", |v| v == "1", Duration::from_secs(5));
    let name = h
        .cmd()
        .args(["list-clients", "-F", "#{client_name}"])
        .run()
        .stdout_str()
        .trim()
        .to_string();
    (h, client, name)
}

#[test]
fn send_keys_from_a_writable_client_ignores_a_read_only_default_client() {
    // upstream 90ac7184: the client that ran the command is checked, not
    // the read-only client it would pick as its target.
    let (h, _client, _) = server_with_read_only_client();
    h.cmd()
        .args(["send-keys", "-t", ":0.0", "abc"])
        .run()
        .assert_success();
    h.wait_for("#{cursor_x}", |v| v == "3", Duration::from_secs(5));
}

#[test]
fn send_keys_k_to_a_read_only_client_is_refused() {
    let (h, _client, name) = server_with_read_only_client();
    let out = h.cmd().args(["send-keys", "-K", "-c", &name, "a"]).run();
    assert!(!out.success());
    assert!(
        out.stderr_str().contains("client is read-only"),
        "{}",
        out.stderr_str()
    );
}

#[test]
fn read_only_client_sends_copy_mode_commands_only_to_itself() {
    let (h, _client, name) = server_with_read_only_client();
    h.cmd()
        .args(["copy-mode", "-t", ":0.0"])
        .run()
        .assert_success();
    let out = read_only_control(
        &h,
        &format!(
            "send-keys -X -c {name} -t :0.0 cursor-up\nsend-keys -t :0.0 x\nsend-keys -X -t :0.0 cursor-up\n"
        ),
    );
    assert_eq!(out.matches("client is read-only").count(), 2, "{out}");
    assert_eq!(out.matches("%error").count(), 2, "{out}");
}
