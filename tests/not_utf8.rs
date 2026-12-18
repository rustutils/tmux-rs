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
pub(crate) fn outcome(bin: PathBuf, name: &str, config: &str, ask: &[&[&str]]) -> Outcome {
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
    programs_started(&h);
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

/// Waits until the program of every pane has started: its process has
/// the pane's terminal, so formats such as `pane_current_path` read it,
/// and runs the program, no longer tmux. A pane whose program has
/// exited never gets there, so this waits at most 300 ms, the fixed
/// pause it replaces.
fn programs_started(h: &TmuxTestHarness) {
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_millis(300) {
        let names = h
            .cmd()
            .args(["list-panes", "-a", "-F", "#{pane_current_command}"])
            .run()
            .stdout_str();
        if names
            .lines()
            .all(|n| !n.is_empty() && !n.starts_with("tmux"))
        {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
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
/// None when the file system takes only UTF-8 names (APFS on macOS
/// fails with EILSEQ), and the test is skipped.
fn byte_dir(name: &str) -> Option<(PathBuf, String)> {
    use std::os::unix::ffi::OsStrExt;
    let base = format!(
        "{}/tmux-rs-dir-{}-{name}",
        std::env::temp_dir().display(),
        std::process::id()
    );
    let mut bytes = base.clone().into_bytes();
    bytes.push(0xff);
    let dir = PathBuf::from(std::ffi::OsStr::from_bytes(&bytes));
    match std::fs::create_dir_all(&dir) {
        Ok(()) => Some((dir, format!("{base}\\377"))),
        Err(err) if err.raw_os_error() == Some(libc::EILSEQ) => {
            eprintln!("skipped: the file system refuses names that are not UTF-8");
            None
        }
        Err(err) => panic!("mkdir: {err:?}"),
    }
}

#[test]
fn new_window_directory_like_3_8() {
    let Some((dir, written)) = byte_dir("nw") else {
        return;
    };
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
    let Some((dir, written)) = byte_dir("sw") else {
        return;
    };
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
    let Some((dir, written)) = byte_dir("ns") else {
        return;
    };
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

/// A client started in a directory whose name is not UTF-8 gives the
/// server that directory, so a new session and a new window start there,
/// not in the home directory (ENG-1035).
#[test]
fn client_directory_like_3_8() {
    let Some((dir, _)) = byte_dir("cwd") else {
        return;
    };
    let ask = |bin: PathBuf| {
        let mut h = TmuxTestHarness::with_bin(bin);
        h.new_session()
            .args(["-x", "80", "-y", "24", "sleep 1000"])
            .current_dir(&dir)
            .run()
            .assert_success();
        h.cmd()
            .args(["new-window", "-d", "sleep 1000"])
            .current_dir(&dir)
            .run()
            .assert_success();
        [":0", ":1"].map(|t| {
            h.cmd()
                .args(["display-message", "-p", "-t", t, "#{pane_current_path}"])
                .run()
                .output
                .stdout
        })
    };
    let (want, got) = (ask(reference_bin()), ask(cargo_bin()));
    let _ = std::fs::remove_dir(&dir);
    assert!(want[0].ends_with(b"\xff\n"), "{want:?}");
    assert_eq!(got, want);
}

/// A history-file in a directory whose name is not UTF-8 is loaded, as
/// 3.8 loads it.
#[test]
fn history_file_like_3_8() {
    let Some((dir, written)) = byte_dir("history") else {
        return;
    };
    std::fs::write(dir.join("history"), "command:from-the-file\n").expect("write");
    let config = std::env::temp_dir().join(format!("tmux-rs-history-{}.conf", std::process::id()));
    std::fs::write(
        &config,
        format!("set -g history-file \"{written}/history\"\n"),
    )
    .expect("write");
    let ask = |bin: PathBuf| {
        let h = TmuxTestHarness::with_bin(bin);
        h.cmd()
            .args([std::ffi::OsStr::new("-f"), config.as_os_str()])
            .args(["new-session", "-d", "-x", "80", "-y", "24", "sleep 1000"])
            .run()
            .assert_success();
        h.cmd()
            .args(["show-prompt-history", "-T", "command"])
            .run()
            .output
            .stdout
    };
    let (want, got) = (ask(reference_bin()), ask(cargo_bin()));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_file(&config);
    assert!(
        String::from_utf8_lossy(&want).contains("from-the-file"),
        "{want:?}"
    );
    assert_eq!(got, want);
}

/// A configuration file given with -f in a directory whose name is not
/// UTF-8 is loaded, as 3.8 loads it.
#[test]
fn config_file_like_3_8() {
    let Some((dir, _)) = byte_dir("config") else {
        return;
    };
    let config = dir.join("tmux.conf");
    std::fs::write(&config, "set -g @loaded yes\n").expect("write");
    let ask = |bin: PathBuf| {
        let h = TmuxTestHarness::with_bin(bin);
        h.cmd()
            .args([std::ffi::OsStr::new("-f"), config.as_os_str()])
            .args(["new-session", "-d", "-x", "80", "-y", "24", "sleep 1000"])
            .run()
            .assert_success();
        h.cmd()
            .args(["show-options", "-gv", "@loaded"])
            .run()
            .output
            .stdout
    };
    let (want, got) = (ask(reference_bin()), ask(cargo_bin()));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(want, b"yes\n");
    assert_eq!(got, want);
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
    let Some((dir, written)) = byte_dir("sp") else {
        return;
    };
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

// Modes, drawn on an attached client.

use super::overlays::{Case, PLAIN, Pause, Run};

/// A configuration file for a step of an overlays case.
fn step_config(name: &str, text: &str) -> String {
    let path = std::env::temp_dir().join(format!(
        "tmux-rs-not-utf8-step-{name}-{}.conf",
        std::process::id()
    ));
    std::fs::write(&path, text).expect("write");
    path.to_str().expect("path").to_string()
}

/// The text of a screen row without its styles.
fn plain(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Opens a mode from a configuration on an attached client, on 3.8 and
/// this build. Both servers must still answer, and the texts the rows
/// show from `marker` on (the expanded format) must be the same. The rest
/// of a mode's screen differs from 3.8 today (the tree's layout), so it
/// is not compared.
fn mode_like_3_8(name: &str, config: &str, marker: &str) -> std::collections::BTreeSet<String> {
    let path = step_config(name, config);
    let source = ["source-file", path.as_str()];
    let steps = [Run(&source), Pause(500)];
    let case = Case {
        steps: &steps,
        ask: "alive",
        ..PLAIN
    };
    let rows = |bin: PathBuf| {
        let out = super::overlays::outcome(&bin, &case);
        assert_eq!(
            out.answer.trim(),
            "alive",
            "{name}: the server of {} is gone",
            bin.display()
        );
        out.screen
            .iter()
            .map(|l| plain(l))
            .filter_map(|l| l.find(marker).map(|at| l[at..].trim_end().to_string()))
            .collect::<std::collections::BTreeSet<_>>()
    };
    let want = rows(reference_bin());
    let got = rows(cargo_bin());
    let _ = std::fs::remove_file(&path);
    assert_eq!(got, want, "{name}");
    got
}

/// A message drawn with a message-format that expands to bytes that are
/// not UTF-8.
#[test]
fn message_format_like_3_8() {
    let rows = mode_like_3_8(
        "message-format",
        "set -g message-format \"x\\377y #{message}\"\ndisplay-message -d 0 hello\n",
        "xy",
    );
    assert!(!rows.is_empty());
}

/// The prompt drawn with a message-format that expands to bytes that are
/// not UTF-8.
#[test]
fn prompt_message_format_like_3_8() {
    let path = step_config(
        "prompt-message-format",
        "set -g message-format \"x\\377y #{message}\"\n",
    );
    let source = ["source-file", path.as_str()];
    let prompt = ["command-prompt", "-b", "-t", "CLIENT", "-p", "hello"];
    let steps = [Run(&source), Run(&prompt), Pause(500)];
    let case = Case {
        steps: &steps,
        ..PLAIN
    };
    let rows = |bin: PathBuf| {
        super::overlays::outcome(&bin, &case)
            .screen
            .iter()
            .map(|l| plain(l))
            .filter_map(|l| l.find("xy").map(|at| l[at..].trim_end().to_string()))
            .collect::<std::collections::BTreeSet<_>>()
    };
    let (want, got) = (rows(reference_bin()), rows(cargo_bin()));
    let _ = std::fs::remove_file(&path);
    assert!(!want.is_empty(), "{want:?}");
    assert_eq!(got, want);
}

#[test]
fn tree_mode_format_like_3_8() {
    let rows = mode_like_3_8(
        "tree-F",
        "choose-tree -F \"x\\377y #{session_name}\"\n",
        "xy",
    );
    assert!(!rows.is_empty());
}

#[test]
fn tree_mode_format_of_windows_like_3_8() {
    let rows = mode_like_3_8(
        "tree-F-w",
        "new-window -d 'sleep 1000'\nchoose-tree -w -F \"x\\377y #{window_index}\"\n",
        "xy",
    );
    assert!(!rows.is_empty());
}

#[test]
fn client_mode_format_like_3_8() {
    let rows = mode_like_3_8(
        "client-F",
        "choose-client -F \"x\\377y #{client_width}\"\n",
        "xy",
    );
    assert!(!rows.is_empty());
}

#[test]
fn client_mode_filter_like_3_8() {
    // A filter is not shown. What counts is that both servers live.
    let rows = mode_like_3_8("client-f", "choose-client -f \"x\\377y\"\n", "xy");
    assert!(rows.is_empty(), "{rows:?}");
}

#[test]
fn customize_mode_format_like_3_8() {
    // The crash was in building the items, which needs no client. The
    // overlays runner sees an empty screen from 3.8 for this mode, while
    // a real terminal shows it, so the screen is not compared.
    like_3_8(
        "customize-F",
        "customize-mode -F \"x\\377y #{option_name}\"\n",
        &[],
    );
}

// Copy mode and menus.

/// The sizes of the paste buffers. Their names are not compared: a
/// prefix with a byte that is not UTF-8 keeps it in 3.8 and becomes
/// U+FFFD here, where buffer names are text.
const BUFFERS: &[&str] = &["list-buffers", "-F", "#{buffer_size}"];

/// Enters copy mode on the pane and selects its first word.
const SELECT: &str = "copy-mode\nsend-keys -X history-top\nsend-keys -X begin-selection\nsend-keys -X next-word-end\n";

#[test]
fn copy_selection_prefix_like_3_8() {
    let out = like_3_8(
        "copy-prefix",
        &format!("{SELECT}send-keys -X copy-selection-and-cancel \"pre\\377\"\n"),
        &[BUFFERS],
    );
    assert!(!out.asked[0].is_empty(), "{:?}", out.asked);
}

#[test]
fn copy_pipe_command_and_prefix_like_3_8() {
    like_3_8(
        "copy-pipe",
        &format!(
            "{SELECT}send-keys -X copy-pipe-and-cancel \"cat >/dev/null #x\\377y\" \"pre\\377\"\n"
        ),
        &[BUFFERS],
    );
}

#[test]
fn search_with_a_format_like_3_8() {
    like_3_8(
        "search-F",
        "copy-mode\nsend-keys -X -F search-forward \"x\\377y\"\n",
        &[&["display-message", "-p", "#{pane_in_mode}"]],
    );
}

#[test]
fn menu_command_like_3_8() {
    use super::overlays::Keys;
    // The command string holds the byte itself.
    let path = step_config(
        "menu",
        "display-menu -x 0 -y 0 \"item\" a \"set -g @chosen x\\377y\"\n",
    );
    let source = ["source-file", path.as_str()];
    let steps = [Run(&source), Pause(300), Keys(&["a"]), Pause(300)];
    // What the command sets differs from 3.8 while the parser reads such
    // a byte differently (ENG-390): 3.8 shows an error this build has
    // not, so messages go at once. What counts here is that both
    // servers live.
    let out = super::overlays::like_3_8(Case {
        setup: &[&["set", "-g", "display-time", "1"]],
        steps: &steps,
        ask: "alive",
        ..PLAIN
    });
    let _ = std::fs::remove_file(&path);
    assert_eq!(out.answer.trim(), "alive");
}

// A hyperlink a pane's program wrote.

#[test]
fn copy_cursor_hyperlink_like_3_8() {
    // The program chooses the URI, so it may hold any byte.
    let out = like_3_8(
        "hyperlink",
        "split-window -d \"printf '\\\\033]8;;http://x\\377y\\\\033\\\\\\\\link\\\\033]8;;\\\\033\\\\\\\\'; exec sleep 1000\"\n\
         run-shell 'sleep 0.3'\n\
         copy-mode -t :0.1\n\
         send-keys -t :0.1 -X history-top\n",
        &[&[
            "display-message",
            "-p",
            "-t",
            ":0.1",
            "#{copy_cursor_hyperlink}",
        ]],
    );
    // The parser keeps a URI escaped, on 3.8 too, so the byte comes back
    // as text and format_grid_hyperlink never sees it.
    assert_eq!(out.asked[0], b"http://x\\377y\n");
}

// Commands.

#[test]
fn command_name_like_3_8() {
    // 3.8 prints the name with its byte, this build with U+FFFD
    // (ENG-379), so the outcomes are compared as text.
    let config = "\"x\\377y\"\ndisplay\\377\n";
    let text =
        |o: Outcome| String::from_utf8_lossy(&[o.sourced.0, o.sourced.1].concat()).into_owned();
    let want = text(outcome(reference_bin(), "cmd-name", config, &[]));
    let got = text(outcome(cargo_bin(), "cmd-name", config, &[]));
    assert_eq!(got, want);
    assert!(got.contains("unknown command: x\u{fffd}y"), "{got}");
}

/// What a control client that sends `input` prints, and whether its
/// server still runs after.
fn control_outcome(bin: PathBuf, input: &[u8]) -> Vec<u8> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut h = TmuxTestHarness::with_bin(&bin);
    h.new_session().args(["sleep 1000"]).run().assert_success();
    let mut child = Command::new(&bin)
        .args(["-S", h.socket_path(), "-f/dev/null", "-C", "attach"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn");
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(input).expect("write");
    std::thread::sleep(std::time::Duration::from_millis(500));
    drop(stdin);
    let out = child.wait_with_output().expect("wait");
    let alive = h.cmd().args(["list-sessions"]).run();
    assert!(alive.success(), "the server of {} is gone", bin.display());
    // Only the replies, without times and numbers.
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.starts_with('%') || l.starts_with("%error"))
        .collect::<Vec<_>>()
        .join("\n")
        .into_bytes()
}

#[test]
fn control_command_like_3_8() {
    let input = b"display -p \"a\xffb\"\ndisplay -p after\n";
    // 3.8's parser splits the line at the byte and the command fails,
    // this build runs it (ENG-390). What counts here is that the server
    // lives and the next command runs.
    for bin in [reference_bin(), cargo_bin()] {
        let out = control_outcome(bin, input);
        assert!(
            String::from_utf8_lossy(&out).ends_with("after"),
            "{}",
            String::from_utf8_lossy(&out)
        );
    }
}
