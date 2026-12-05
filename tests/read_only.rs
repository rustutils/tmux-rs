//! Read-only clients, as upstream master after 3.8 checks them (ports of
//! 610bf013 and 90ac7184, ENG-388).
//!
//! 3.8 lacks these checks, so the tests run this build only, as
//! `read_only_client_keeps_dead_pane` in `tests/key_bindings.rs` does.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

use super::harness::{self, TmuxTestHarness};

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
