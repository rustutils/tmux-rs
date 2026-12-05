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
pub(crate) struct Outcome {
    /// Output and errors of source-file, as bytes.
    pub(crate) sourced: (Vec<u8>, Vec<u8>),
    /// Output of each command asked afterwards, as bytes.
    pub(crate) asked: Vec<Vec<u8>>,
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
    // New panes start their programs.
    std::thread::sleep(std::time::Duration::from_millis(300));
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
/// Other nets use it for commands that are easiest to give in a
/// configuration.
pub(crate) fn like_3_8(name: &str, config: &str, ask: &[&[&str]]) -> Outcome {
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

// Working directories given with -c.

/// A directory `<temp>/tmux-rs-dir-<pid>-<name>` followed by the byte
/// 0xff, which exists, and its path as the configuration writes it.
fn byte_dir(name: &str) -> (PathBuf, String) {
    use std::os::unix::ffi::OsStrExt;
    let base = format!(
        "{}/tmux-rs-dir-{}-{name}",
        std::env::temp_dir().display(),
        std::process::id()
    );
    let mut bytes = base.clone().into_bytes();
    bytes.push(0xff);
    let dir = PathBuf::from(std::ffi::OsStr::from_bytes(&bytes));
    std::fs::create_dir_all(&dir).expect("mkdir");
    (dir, format!("{base}\\377"))
}

#[test]
fn new_window_directory_like_3_8() {
    let (dir, written) = byte_dir("nw");
    let out = like_3_8(
        "nw-c",
        &format!("new-window -d -c \"{written}\" 'sleep 1000'\n"),
        &[&["display-message", "-p", "-t", ":1", "#{pane_current_path}"]],
    );
    let _ = std::fs::remove_dir(&dir);
    assert!(out.asked[0].ends_with(b"\xff\n"), "{:?}", out.asked);
}

#[test]
fn split_window_directory_like_3_8() {
    let (dir, written) = byte_dir("sw");
    let out = like_3_8(
        "sw-c",
        &format!("split-window -d -c \"{written}\" 'sleep 1000'\n"),
        &[&[
            "display-message",
            "-p",
            "-t",
            ":0.1",
            "#{pane_current_path}",
        ]],
    );
    let _ = std::fs::remove_dir(&dir);
    assert!(out.asked[0].ends_with(b"\xff\n"), "{:?}", out.asked);
}

#[test]
fn new_session_directory_like_3_8() {
    let (dir, written) = byte_dir("ns");
    let out = like_3_8(
        "ns-c",
        &format!("new-session -d -s other -c \"{written}\" 'sleep 1000'\n"),
        &[
            &["display-message", "-p", "-t", "other", "#{session_path}"],
            &[
                "display-message",
                "-p",
                "-t",
                "other",
                "#{pane_current_path}",
            ],
        ],
    );
    let _ = std::fs::remove_dir(&dir);
    assert!(out.asked[0].ends_with(b"\xff\n"), "{:?}", out.asked);
}

#[test]
fn a_relative_directory_like_3_8() {
    // A relative directory is joined to the directory of the client that
    // ran the command, so this one does not exist there and the pane
    // starts in the home directory, on 3.8 too. The join with the byte
    // is what crashed.
    let out = like_3_8(
        "rel-c",
        "new-window -d -c \"nowhere\\377\" 'sleep 1000'\n",
        &[&["display-message", "-p", "-t", ":1", "#{pane_start_path}"]],
    );
    assert!(out.asked[0].ends_with(b"nowhere\xff\n"), "{:?}", out.asked);
}

#[test]
fn pane_start_path_like_3_8() {
    let (dir, written) = byte_dir("sp");
    let out = like_3_8(
        "sp-c",
        &format!("split-window -d -c \"{written}\" 'sleep 1000'\n"),
        &[&["display-message", "-p", "-t", ":0.1", "#{pane_start_path}"]],
    );
    let _ = std::fs::remove_dir(&dir);
    assert!(out.asked[0].ends_with(b"\xff\n"), "{:?}", out.asked);
}

// Window names.

#[test]
fn new_window_name_like_3_8() {
    let out = like_3_8(
        "nw-n",
        "new-window -d -n \"a\\377b\"\n",
        &[&[
            "list-windows",
            "-f",
            "#{window_index}",
            "-F",
            "#{window_index} #{window_name}",
        ]],
    );
    assert_eq!(
        out.sourced.1,
        "invalid window name: a\u{fffd}b\n".as_bytes()
    );
}

#[test]
fn new_window_name_with_a_format_like_3_8() {
    like_3_8(
        "nw-n-format",
        "new-window -d -n \"#{session_name}-x\"\nnew-window -d -S -n \"#{session_name}-x\"\n",
        &[&[
            "list-windows",
            "-f",
            "#{window_index}",
            "-F",
            "#{window_index} #{window_name}",
        ]],
    );
}

#[test]
fn new_session_window_name_like_3_8() {
    let out = like_3_8(
        "ns-n",
        "new-session -d -s other -n \"w\\377w\"\n",
        &[&["list-sessions", "-F", "#{session_name}"]],
    );
    assert_eq!(
        out.sourced.1,
        "invalid window name: w\u{fffd}w\n".as_bytes()
    );
}

#[test]
fn rename_window_like_3_8() {
    let out = like_3_8("rw", "rename-window \"a\\377b\"\n", &[]);
    assert_eq!(
        out.sourced.1,
        "invalid window name: a\u{fffd}b\n".as_bytes()
    );
}
