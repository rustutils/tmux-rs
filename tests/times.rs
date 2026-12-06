//! The net for the times tmux keeps (run 45, ENG-397): creation,
//! activity, last attached and dead times of clients, sessions, windows
//! and panes. Absolute times differ between two servers, so the cases
//! compare what the times decide and how they print: formats are whole
//! seconds near now, the most recently active session is the one a
//! command without a target picks, and keys that come within
//! assume-paste-time of the one before are taken as a paste. Each case
//! runs on 3.8 and on this build and wants the same outcome.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::harness::{self, PtyClient, TmuxTestHarness};

const T: Duration = Duration::from_secs(5);

fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// A server of `bin` with session `main` running `cat`.
fn server(bin: &Path) -> TmuxTestHarness {
    let mut h = TmuxTestHarness::with_bin(bin);
    h.new_session()
        .args(["-s", "main", "-x", "80", "-y", "24", "-d", "exec cat"])
        .run()
        .assert_success();
    h.wait_ready(T);
    h
}

fn ask(h: &TmuxTestHarness, target: &str, format: &str) -> String {
    h.cmd()
        .args(["display-message", "-p", "-t", target, format])
        .run()
        .stdout_trimmed()
}

/// A time format's value as the test sees it: `now` for whole seconds
/// within a minute of now, `empty`, or the value itself.
fn seconds(value: &str) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("after the epoch")
        .as_secs() as i64;
    match value.parse::<i64>() {
        Ok(n) if (n - now).abs() < 60 => "now".to_string(),
        _ if value.is_empty() => "empty".to_string(),
        _ => value.to_string(),
    }
}

/// Every time format of a client, session, window and pane.
fn formats_outcome(bin: &Path) -> Vec<String> {
    let h = server(bin);
    h.cmd()
        .args(["set", "-g", "remain-on-exit", "on"])
        .run()
        .assert_success();
    h.cmd()
        .args(["new-window", "-d", "-t", "main:9", "true"])
        .run()
        .assert_success();
    let (mut client, _) = PtyClient::spawn_bin(&h, bin, &["attach", "-t", "main"], 80, 24, &[]);
    client.wait_for_text("main", T);
    pause(300);
    let mut seen = Vec::new();
    for format in [
        "session_created",
        "session_activity",
        "session_last_attached",
        "window_activity",
        "client_created",
        "client_activity",
    ] {
        let value = h
            .cmd()
            .args(["list-clients", "-F", &format!("#{{{format}}}")])
            .run()
            .stdout_trimmed();
        seen.push(format!("{format} = {}", seconds(&value)));
    }
    seen.push(format!(
        "pane_dead_time = {}",
        seconds(&ask(&h, "main:9", "#{pane_dead_time}"))
    ));
    seen.push(format!(
        "created before activity = {}",
        ask(&h, "main", "#{e|<=:#{session_created},#{session_activity}}")
    ));
    // The t: modifier turns a time into a date, the same on both.
    // display-message passes the template through strftime with the
    // current time, and the argument of f once more, so %%%%s reaches
    // the time of the session as %s. With fewer, the date is of now and
    // matches session_created only in the second the session was made.
    // The two are compared here, not with #{==:}, which expands its
    // operands again.
    let both = ask(
        &h,
        "main",
        "#{t/f/%%%%s:session_created} #{session_created}",
    );
    let (date, created) = both.split_once(' ').unwrap_or_default();
    seen.push(format!(
        "t:session_created = {}",
        u8::from(!created.is_empty() && date == created)
    ));
    seen
}

#[test]
fn time_formats_like_3_8() {
    let want = formats_outcome(&harness::reference_bin());
    let got = formats_outcome(&harness::cargo_bin());
    assert_eq!(got, want);
    assert!(
        got.iter().filter(|l| l.ends_with("= now")).count() >= 7,
        "{got:?}"
    );
}

/// Which session commands from outside and an attach without a target
/// pick: the one active last.
fn recent_outcome(bin: &Path) -> Vec<String> {
    let h = server(bin);
    let mut seen = Vec::new();
    for name in ["a", "b", "c"] {
        pause(50);
        h.cmd()
            .args(["new-session", "-d", "-s", name, "exec cat"])
            .run()
            .assert_success();
    }
    let current = |h: &TmuxTestHarness| {
        h.cmd()
            .args(["display-message", "-p", "#{session_name}"])
            .run()
            .stdout_trimmed()
    };
    seen.push(format!("after creating: {}", current(&h)));

    // Attaching to b makes it the most recent.
    let (mut client, _) = PtyClient::spawn_bin(&h, bin, &["attach", "-t", "b"], 80, 24, &[]);
    client.wait_for_text("b", T);
    pause(300);
    h.cmd().args(["detach-client", "-a"]).run();
    h.cmd().args(["detach-client", "-s", "b"]).run();
    pause(300);
    seen.push(format!("after attaching b: {}", current(&h)));

    // An attach without a target goes to the most recent session.
    let (mut client, _) = PtyClient::spawn_bin(&h, bin, &["attach"], 80, 24, &[]);
    client.wait_for_text("[", T);
    pause(300);
    seen.push(format!(
        "attached to: {}",
        h.cmd()
            .args(["list-clients", "-F", "#{session_name}"])
            .run()
            .stdout_trimmed()
    ));
    seen
}

#[test]
fn most_recent_session_like_3_8() {
    let want = recent_outcome(&harness::reference_bin());
    let got = recent_outcome(&harness::cargo_bin());
    assert_eq!(got, want);
    assert_eq!(got[1], "after attaching b: b", "{got:?}");
}

/// Keys typed within assume-paste-time of the one before go to the pane
/// as they are, keys typed apart run their bindings.
fn paste_outcome(bin: &Path) -> Vec<String> {
    let h = server(bin);
    h.cmd()
        .args(["set", "-g", "assume-paste-time", "200"])
        .run()
        .assert_success();
    h.cmd()
        .args(["bind", "-n", "x", "send-keys", "Y"])
        .run()
        .assert_success();
    // A terminal that has bracketed paste turns assume-paste-time off,
    // and every terminal gets it as a feature, so take it away.
    h.cmd()
        .args(["set", "-as", "terminal-overrides", ",*:Enbp@:Dsbp@"])
        .run()
        .assert_success();
    let (mut client, _) = PtyClient::spawn_bin(&h, bin, &["attach", "-t", "main"], 80, 24, &[]);
    client.wait_for_text("main", T);
    pause(500);
    // Apart: each runs the binding.
    client.write(b"x");
    pause(500);
    client.write(b"x");
    pause(500);
    // Together: after the first, the rest are a paste.
    client.write(b"xxxx");
    pause(500);
    client.write(b"\r");
    pause(500);
    vec![
        h.cmd()
            .args(["capture-pane", "-p", "-t", "main"])
            .run()
            .stdout_trimmed(),
        h.cmd()
            .args([
                "list-clients",
                "-F",
                "#{client_termname} #{client_termfeatures}",
            ])
            .run()
            .stdout_trimmed(),
    ]
}

#[test]
fn assume_paste_time_like_3_8() {
    let want = paste_outcome(&harness::reference_bin());
    let got = paste_outcome(&harness::cargo_bin());
    assert_eq!(got, want);
    assert!(got[0].contains('x'), "no key was taken as a paste: {got:?}");
}
