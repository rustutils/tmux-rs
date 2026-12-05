//! Values with bytes that are not UTF-8 against 3.8.
//!
//! Commands get such a byte only from the command parser (`"\377"` in a
//! configuration file), so each case is a configuration sourced into a
//! server, then commands asked afterwards. 3.8 and this build must
//! print and fail the same way, and both servers must still run. Before
//! run 42 many of these crashed the server (ENG-396).

use std::path::PathBuf;

use super::harness::{TmuxTestHarness, cargo_bin, reference_bin};

/// What a configuration did on one binary.
#[derive(Debug, PartialEq)]
struct Outcome {
    /// Output and errors of source-file, as bytes.
    sourced: (Vec<u8>, Vec<u8>),
    /// Output of each command asked afterwards, as bytes.
    asked: Vec<Vec<u8>>,
}

/// Runs `config` on a fresh server of `bin`, then `ask`.
fn outcome(bin: PathBuf, name: &str, config: &str, ask: &[&[&str]]) -> Outcome {
    let h_bin = bin.clone();
    let mut h = TmuxTestHarness::with_bin(bin);
    h.new_session()
        .args(["-x", "80", "-y", "24", "sleep 1000"])
        .run()
        .assert_success();
    let path = std::env::temp_dir().join(format!(
        "tmux-rs-not-utf8-{name}-{}.conf",
        std::process::id()
    ));
    std::fs::write(&path, config).expect("write");
    let r = h
        .cmd()
        .args(["source-file", path.to_str().expect("path")])
        .run();
    let _ = std::fs::remove_file(&path);
    let sourced = (
        r.output.stdout.clone(),
        strip_socket(&r.output.stderr, h.socket_path()),
    );
    let asked = ask
        .iter()
        .map(|args| h.cmd().args(args.iter().copied()).run().output.stdout)
        .collect();
    let alive = h.cmd().args(["list-sessions"]).run();
    assert!(
        alive.success(),
        "{name}: the server of {} is gone: {}",
        h_bin.display(),
        alive.stderr_str()
    );
    Outcome { sourced, asked }
}

/// Errors may name the socket, which differs between the two servers.
fn strip_socket(bytes: &[u8], socket: &str) -> Vec<u8> {
    String::from_utf8_lossy(bytes)
        .replace(socket, "SOCKET")
        .into_bytes()
}

/// Runs `config` on 3.8 and this build and wants the same outcome.
fn like_3_8(name: &str, config: &str, ask: &[&[&str]]) -> Outcome {
    let want = outcome(reference_bin(), name, config, ask);
    let got = outcome(cargo_bin(), name, config, ask);
    assert_eq!(got, want, "{name}");
    got
}

// Formats given with -F.

#[test]
fn new_window_format_like_3_8() {
    let out = like_3_8("nw-F", "new-window -d -P -F \"x\\377y\"\n", &[]);
    assert_eq!(out.sourced.0, b"x\xffy\n");
}

#[test]
fn split_window_format_like_3_8() {
    let out = like_3_8("sw-F", "split-window -d -P -F \"x\\377y\"\n", &[]);
    assert_eq!(out.sourced.0, b"x\xffy\n");
}

#[test]
fn break_pane_format_like_3_8() {
    let out = like_3_8(
        "bp-F",
        "split-window -d\nbreak-pane -d -s :0.1 -P -F \"x\\377y\"\n",
        &[],
    );
    assert_eq!(out.sourced.0, b"x\xffy\n");
}

#[test]
fn new_session_format_like_3_8() {
    let out = like_3_8("ns-F", "new-session -d -P -F \"x\\377y\"\n", &[]);
    assert_eq!(out.sourced.0, b"x\xffy\n");
}
