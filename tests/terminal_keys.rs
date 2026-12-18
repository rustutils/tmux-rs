//! What a terminal sends, against tmux 3.8: keys, mouse reports, paste
//! markers and the terminal's answers to tmux's questions.
//!
//! `outcome` attaches a client on a PTY, which the test then is the
//! terminal of. The pane's program switches its own terminal to raw
//! mode, turns on the modes a case asks for and stores every byte it
//! receives. The test writes bytes to the client's PTY in steps, with
//! pauses and commands between them. The outcome is what the pane's
//! program received and a list of client formats (features, terminal
//! type, flags, size). `like_3_8` wants the same outcome from
//! the reference tmux 3.8 and from this build.

use std::path::Path;
use std::time::{Duration, Instant};

use super::harness::{self, PtyClient, TmuxTestHarness};

const T: Duration = Duration::from_secs(5);

/// One thing a case does after the client has attached.
#[derive(Clone, Copy, Debug)]
pub(super) enum Step<'a> {
    /// The terminal sends these bytes.
    Send(&'a [u8]),
    /// Nothing happens for so many milliseconds.
    Pause(u64),
    /// A tmux command runs.
    Run(&'a [&'a str]),
    /// Nothing happens until the format expands to the value. Better
    /// than a pause when the server must have handled something first,
    /// since a loaded machine can take longer than any fixed time.
    WaitFor(&'a str, &'a str),
}
pub(super) use Step::{Pause, Run, Send, WaitFor};

/// A case: a server set up with commands, a terminal, a pane whose
/// program first writes `modes`, and the steps.
#[derive(Clone, Copy, Debug)]
pub(super) struct Case<'a> {
    pub(super) term: &'a str,
    pub(super) setup: &'a [&'a [&'a str]],
    pub(super) modes: &'a [u8],
    pub(super) steps: &'a [Step<'a>],
    /// The terminal's erase character, when it is not the default.
    pub(super) erase: Option<u8>,
}

/// A case on xterm-256color with nothing set up.
pub(super) const PLAIN: Case<'static> = Case {
    term: "xterm-256color",
    setup: &[],
    modes: b"",
    steps: &[],
    erase: None,
};

/// The answers of a VT220 without extras to the three questions tmux
/// asks at attach. With them answered tmux has nothing open, and waits
/// only escape-time after an escape.
pub(super) const ANSWERS: &[u8] = b"\x1b[?62;1c\x1b[>1;10;0c\x1bP>|test 1.0\x1b\\";

/// Waits until the server has the answers in `ANSWERS`: the last of
/// them names the terminal.
pub(super) const ANSWERED: Step<'static> = WaitFor("#{client_termtype}", "test 1.0");

/// What the pane's program prints after its modes.
const MODES_SET: &str = "modes-set";

/// The formats of the client an outcome holds.
const FORMATS: &str = "features=#{client_termfeatures} type=#{client_termtype} flags=#{client_flags} \
                       size=#{client_width}x#{client_height} cell=#{client_cell_width}x#{client_cell_height} \
                       theme=#{client_theme} hooks=#{@hooks}";

/// What a case left behind.
#[derive(Debug, Eq, PartialEq)]
pub(super) struct Outcome {
    /// The bytes the pane's program received.
    pub(super) pane: String,
    /// The formats in `FORMATS`.
    pub(super) client: String,
}

/// Waits until the pane's program has written its modes, which it has
/// when it has made the file `out`, and the server has them, which it
/// has when the pane shows what the program wrote after them.
fn wait_for_modes(h: &TmuxTestHarness, client: &mut PtyClient, out: &Path) {
    harness::wait_until("the pane's program", T, || {
        if out.exists() { Ok(()) } else { Err(()) }
    });
    harness::wait_until("the pane's modes", T, || {
        client.read_raw();
        // The program's pane is the first, whatever the setup made.
        let screen = h.capture_pane_target("%0");
        if screen.contains(MODES_SET) {
            Ok(())
        } else {
            Err(screen)
        }
    });
}

/// Runs a case on a server and client started from `bin`.
pub(super) fn outcome(bin: &Path, case: &Case<'_>) -> Outcome {
    let dir = tempfile::tempdir().expect("temp dir");
    let (out, modes, go) = (
        dir.path().join("out"),
        dir.path().join("modes"),
        dir.path().join("go"),
    );
    std::fs::write(&modes, case.modes).expect("write modes");
    // The modes are written after the set up and after the client has
    // attached: options decide what some of them do, and a pane that
    // is focused when it asks for focus reports is not told.
    let command = format!(
        "sh -c 'stty raw -echo; while [ ! -e {} ]; do sleep 0.01; done; cat {}; printf {MODES_SET}; exec dd bs=1 of={} 2>/dev/null'",
        go.display(),
        modes.display(),
        out.display()
    );

    let mut h = TmuxTestHarness::with_bin(bin);
    h.new_session()
        .args(["-n", "main", "-x", "80", "-y", "24", &command])
        .run()
        .assert_success();
    h.wait_ready(T);
    for args in [
        &["set", "-g", "automatic-rename", "off"][..],
        &["set", "-g", "status", "off"],
        // Short, so that a case with an escape does not take long. A
        // case that tests the delay sets its own.
        &["set", "-s", "escape-time", "50"],
    ]
    .iter()
    .chain(case.setup)
    {
        h.cmd().args(*args).run().assert_success();
    }

    let (mut client, mut early) = PtyClient::spawn_bin_erase(
        &h,
        bin,
        &["attach"],
        80,
        24,
        &[("TERM", case.term)],
        case.erase,
    );
    let start = Instant::now();
    while h.query("#{session_attached}") != "1" {
        assert!(
            client.is_alive() && start.elapsed() < T,
            "the client does not attach"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // A VT100-like terminal is asked its size once the client's first
    // resize arrives, and an answer before the question is ignored.
    if !matches!(case.term, "dumb" | "no-such-terminal") {
        while !early.windows(5).any(|w| w == b"\x1b[14t") {
            assert!(
                client.is_alive() && start.elapsed() < T,
                "the terminal is not asked its size: {}",
                early.escape_ascii()
            );
            early.extend(client.read_raw());
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    std::fs::write(&go, b"").expect("write go");
    wait_for_modes(&h, &mut client, &out);

    for step in case.steps {
        match step {
            Send(bytes) => client.write(bytes),
            Pause(ms) => std::thread::sleep(Duration::from_millis(*ms)),
            Run(args) => h.cmd().args(*args).run().assert_success(),
            WaitFor(format, value) => {
                h.wait_for(format, |v| v == *value, T);
            }
        }
        // Keep the terminal's side of the PTY from filling up.
        client.read_raw();
    }

    // Done when nothing more arrives for long enough that every timer
    // has fired (an escape waits up to 500 ms).
    let mut got = std::fs::read(&out).unwrap_or_default();
    let mut last = Instant::now();
    while last.elapsed() < Duration::from_millis(800) {
        std::thread::sleep(Duration::from_millis(20));
        client.read_raw();
        let now = std::fs::read(&out).unwrap_or_default();
        if now != got {
            got = now;
            last = Instant::now();
        }
    }
    let client_formats = h
        .cmd()
        .args(["list-clients", "-F", FORMATS])
        .run()
        .stdout_trimmed();
    h.kill_server();
    Outcome {
        pane: got.escape_ascii().to_string(),
        client: client_formats,
    }
}

/// Wants the same outcome from tmux 3.8 and from this build, and
/// returns it.
pub(super) fn like_3_8(case: &Case<'_>) -> Outcome {
    let want = outcome(&harness::reference_bin(), case);
    let got = outcome(&harness::server_bin(), case);
    assert!(want == got, "differs\n3.8:  {want:?}\nthis: {got:?}");
    want
}

/// The terminal reports its theme (DSR 997): the client keeps it, fires
/// client-light-theme or client-dark-theme, and a pane that asked for
/// theme updates (mode 2031) is told the new theme. A report is not a
/// key, and works while a popup is open.
#[test]
fn theme_reports_like_3_8() {
    const HOOKS: &[&[&str]] = &[
        &["set", "-g", "@hooks", ""],
        &["set-hook", "-g", "client-light-theme", "set -ga @hooks L"],
        &["set-hook", "-g", "client-dark-theme", "set -ga @hooks D"],
    ];
    // The terminal's background, black: a theme it reports wins over
    // the guess from it.
    const BLACK: &[u8] = b"\x1b]11;rgb:0000/0000/0000\x1b\\";
    let got = like_3_8(&Case {
        setup: HOOKS,
        modes: b"\x1b[?2031h",
        steps: &[
            Send(ANSWERS),
            ANSWERED,
            // Not told before the colours come.
            Send(b"\x1b[?997;2n"),
            WaitFor("#{client_theme}", "light"),
            Pause(200),
            Send(b"a"),
            Send(BLACK),
            Pause(200),
            // The same theme again is not told again.
            Send(b"b\x1b[?997;2n"),
            Send(BLACK),
            Pause(200),
            Send(b"c\x1b[?997;1n"),
            WaitFor("#{client_theme}", "dark"),
            Send(BLACK),
            Pause(200),
            Send(b"d"),
            Run(&["display-popup", "-E", "sleep 5"]),
            Pause(200),
            Send(b"\x1b[?997;2n"),
            WaitFor("#{client_theme}", "light"),
            Pause(200),
        ],
        ..PLAIN
    });
    assert!(got.client.contains("theme=light hooks=LLDL"), "{got:?}");
    assert!(
        got.pane.starts_with("a\\x1b[?997;2nbc\\x1b[?997;1nd"),
        "{got:?}"
    );
}

/// Sends `input` in one piece after the terminal's answers.
pub(super) fn keys_like_3_8(case: Case<'_>, input: &[u8]) -> Outcome {
    like_3_8(&Case {
        steps: &[Send(ANSWERS), ANSWERED, Send(input)],
        ..case
    })
}

/// The net itself: the 3.8 server ran and the pane got the keys.
#[test]
fn the_net_sees_keys() {
    let got = keys_like_3_8(PLAIN, b"abc");
    assert_eq!(got.pane, "abc");
    assert!(got.client.contains("type=test 1.0"), "{got:?}");
}

#[test]
fn printable_and_control_bytes_like_3_8() {
    keys_like_3_8(PLAIN, b"a Z~!\x01\x02\x1a\x1c\x1d\x1e\x1f\t\r\n\x00");
}

#[test]
fn backspace_and_delete_like_3_8() {
    keys_like_3_8(PLAIN, b"x\x7fy\x08z");
}

/// A terminal whose erase character is ^H: that byte is the backspace
/// key, with an escape before it too, and DEL is a key like others.
#[test]
fn another_erase_character_like_3_8() {
    for setup in [&[][..], EXTENDED] {
        keys_like_3_8(
            Case {
                erase: Some(0x08),
                setup,
                ..PLAIN
            },
            b"a\x08b\x7fc\x1b\x08d\x1b\x7fe\x1b[8;5uf\x1b[127;5ug",
        );
    }
}

#[test]
fn meta_keys_like_3_8() {
    keys_like_3_8(PLAIN, b"\x1ba\x1bZ\x1b\x01\x1b\x7f\x1b\x1ba\x1b ");
}

#[test]
fn an_escape_alone_like_3_8() {
    like_3_8(&Case {
        steps: &[
            Send(ANSWERS),
            ANSWERED,
            Send(b"\x1b"),
            Pause(300),
            Send(b"a"),
        ],
        ..PLAIN
    });
}

/// While the terminal owes an answer, an escape is waited on for 500
/// ms and not for the escape time: an answer may come in pieces. With
/// a binding for M-a the pane shows which it was.
#[test]
fn an_escape_waits_longer_while_answers_are_open_like_3_8() {
    const BOUND: &[&[&str]] = &[&["bind", "-n", "M-a", "send-keys", "-l", "<M-a>"]];
    // Everything tmux asks at attach, answered.
    let answers: [&[u8]; 7] = [
        b"\x1b[?62;1c",
        b"\x1b[>1;10;0c",
        b"\x1bP>|test 1.0\x1b\\",
        b"\x1b[?2026;0$y",
        b"\x1b]10;rgb:ffff/ffff/ffff\x1b\\",
        b"\x1b]11;rgb:0000/0000/0000\x1b\\",
        b"\x1b[4;480;800t",
    ];
    let run = |answers: &[u8]| {
        like_3_8(&Case {
            setup: BOUND,
            steps: &[
                Send(answers),
                Pause(300),
                Send(b"\x1b"),
                Pause(300),
                Send(b"a"),
            ],
            ..PLAIN
        })
    };
    let got = run(&answers.concat());
    assert!(!got.pane.contains("<M-a>"), "{got:?}");
    let got = run(b"");
    assert!(got.pane.contains("<M-a>"), "{got:?}");
    for missing in 0..answers.len() {
        let mut some = answers.to_vec();
        some.remove(missing);
        let got = run(&some.concat());
        assert!(
            got.pane.contains("<M-a>"),
            "without answer {missing}: {got:?}"
        );
    }
}

/// A terminal that never says its size in pixels: tmux 3.8 waits 500
/// ms on every escape for as long as the client lives. tmux-rs gives
/// the question up after five seconds, as both do for the others.
/// This is a deliberate difference (agreed 2026-12-02).
#[test]
fn the_size_question_is_given_up() {
    let case = Case {
        setup: &[&["bind", "-n", "M-a", "send-keys", "-l", "<M-a>"]],
        steps: &[
            // Everything but the size, answered.
            Send(
                b"\x1b[?62;1c\x1b[>1;10;0c\x1bP>|test 1.0\x1b\\\x1b[?2026;0$y\
                  \x1b]10;rgb:ffff/ffff/ffff\x1b\\\x1b]11;rgb:0000/0000/0000\x1b\\",
            ),
            Pause(5600),
            Send(b"\x1b"),
            Pause(300),
            Send(b"a"),
        ],
        ..PLAIN
    };
    let old = outcome(&harness::reference_bin(), &case);
    assert!(
        old.pane.contains("<M-a>"),
        "3.8 gave the question up: {old:?}"
    );
    if harness::server_is_tmux_rs() {
        let got = outcome(&harness::server_bin(), &case);
        assert!(!got.pane.contains("<M-a>"), "{got:?}");
    }
}

/// Cursor and function keys, to a pane in its normal modes and to one
/// with application cursor keys and keypad.
#[test]
fn cursor_and_function_keys_like_3_8() {
    let input = b"\x1b[A\x1b[B\x1b[C\x1b[D\x1bOA\x1bOD\x1b[H\x1b[F\x1b[1~\x1b[4~\x1b[2~\x1b[3~\x1b[5~\x1b[6~\x1bOP\x1bOS\x1b[15~\x1b[24~\x1b[Z";
    keys_like_3_8(PLAIN, input);
    keys_like_3_8(
        Case {
            modes: b"\x1b[?1h\x1b=",
            ..PLAIN
        },
        input,
    );
}

#[test]
fn keys_with_xterm_modifiers_like_3_8() {
    let input = b"\x1b[1;2A\x1b[1;3B\x1b[1;5C\x1b[1;6D\x1b[1;7H\x1b[1;8F\x1b[3;5~\x1b[5;3~\x1b[15;2~\x1b[1;5P\x1b\x1b[1;3D";
    keys_like_3_8(PLAIN, input);
    keys_like_3_8(
        Case {
            modes: b"\x1b[?1h",
            ..PLAIN
        },
        input,
    );
}

#[test]
fn utf8_keys_like_3_8() {
    keys_like_3_8(
        PLAIN,
        "\u{e9}\u{65e5}\u{1f600}\u{1b}\u{e9}e\u{301}".as_bytes(),
    );
}

#[test]
fn invalid_utf8_like_3_8() {
    keys_like_3_8(PLAIN, b"a\xffb\xc3(c\xe6\x97d\x80e");
}

/// A character whose bytes arrive in two parts, and one that never
/// ends.
#[test]
fn utf8_in_parts_like_3_8() {
    like_3_8(&Case {
        steps: &[
            Send(ANSWERS),
            ANSWERED,
            Send(b"\xe6\x97"),
            Pause(10),
            Send(b"\xa5x"),
            Pause(300),
            Send(b"\xe6\x97"),
            Pause(300),
            Send(b"y"),
        ],
        ..PLAIN
    });
}

/// A key cut at every place, sent within the escape time and after it.
#[test]
fn a_key_in_parts_like_3_8() {
    let key = b"\x1b[1;5D";
    for cut in 1..key.len() {
        for pause in [5, 300] {
            like_3_8(&Case {
                steps: &[
                    Send(ANSWERS),
                    ANSWERED,
                    Send(&key[..cut]),
                    Pause(pause),
                    Send(&key[cut..]),
                ],
                ..PLAIN
            });
        }
    }
}

const EXTENDED: &[&[&str]] = &[&["set", "-s", "extended-keys", "always"]];
const EXTENDED_CSI_U: &[&[&str]] = &[
    &["set", "-s", "extended-keys", "always"],
    &["set", "-s", "extended-keys-format", "csi-u"],
];

/// Extended keys in both forms a terminal sends, passed on to a pane in
/// both forms tmux writes.
#[test]
fn extended_keys_like_3_8() {
    let input = b"\x1b[27;5;97~\x1b[27;2;65~\x1b[27;6;97~\x1b[27;3;120~\x1b[27;5;9~\x1b[27;2;9~\x1b[27;5;13~\x1b[27;5;127~\x1b[27;2;233~\x1b[27;5;233~\
                  \x1b[97;5u\x1b[65;2u\x1b[97;6u\x1b[120;3u\x1b[9;5u\x1b[9;2u\x1b[13;5u\x1b[127;5u\x1b[233;2u\x1b[233;5u\x1b[32;5u\x1b[27;5u\x1b[97;9u\x1b[97;1u";
    for setup in [EXTENDED, EXTENDED_CSI_U] {
        keys_like_3_8(Case { setup, ..PLAIN }, input);
        keys_like_3_8(
            Case {
                setup,
                modes: b"\x1b[>4;2m",
                ..PLAIN
            },
            input,
        );
    }
    keys_like_3_8(PLAIN, input);
}

#[test]
fn malformed_extended_keys_like_3_8() {
    keys_like_3_8(
        Case {
            setup: EXTENDED,
            ..PLAIN
        },
        b"\x1b[27;5~a\x1b[97u b\x1b[27;;97~c\x1b[97;5;3u d\x1b[4294967296;5u e",
    );
}

/// A key number past the last Unicode character. What becomes of it
/// is the C library's choice: glibc's wctomb makes four bytes of it
/// that are no character, musl's refuses and the key goes on as a
/// number. 3.8 here is built with glibc, so only a glibc build is
/// compared.
#[cfg(not(target_env = "musl"))]
#[test]
fn a_key_number_past_unicode_like_3_8() {
    keys_like_3_8(
        Case {
            setup: EXTENDED,
            ..PLAIN
        },
        b"\x1b[1114112;5u f",
    );
}

/// Paste markers, to a pane with bracketed paste and to one without.
#[test]
fn bracketed_paste_like_3_8() {
    let input = b"a\x1b[200~one\x1b[A\x01\xc3\xa9\rtwo\x1b[201~b\x1b[201~c";
    keys_like_3_8(PLAIN, input);
    keys_like_3_8(
        Case {
            modes: b"\x1b[?2004h",
            ..PLAIN
        },
        input,
    );
}

/// An escape before a paste marker is a key of its own, not meta.
#[test]
fn an_escape_before_a_paste_marker_like_3_8() {
    for modes in [&b"\x1b[?2004h"[..], b""] {
        keys_like_3_8(Case { modes, ..PLAIN }, b"a\x1b\x1b[200~text\x1b\x1b[201~b");
    }
}

#[test]
fn paste_end_in_parts_like_3_8() {
    like_3_8(&Case {
        modes: b"\x1b[?2004h",
        steps: &[
            Send(ANSWERS),
            ANSWERED,
            Send(b"\x1b[200~text\x1b[20"),
            Pause(200),
            Send(b"1~after"),
        ],
        ..PLAIN
    });
    // Outside a paste the escape time decides.
    like_3_8(&Case {
        modes: b"\x1b[?2004h",
        steps: &[
            Send(ANSWERS),
            ANSWERED,
            Send(b"text\x1b[20"),
            Pause(200),
            Send(b"1~after"),
        ],
        ..PLAIN
    });
}

const MOUSE: &[&[&str]] = &[&["set", "-g", "mouse", "on"]];

/// Mouse reports in both forms, passed on to a pane that asked for the
/// mouse in the SGR form and in the old one.
#[test]
fn mouse_reports_like_3_8() {
    let input = b"\x1b[<0;5;3M\x1b[<0;5;3m\x1b[<2;80;24M\x1b[<2;80;24m\x1b[<32;6;4M\x1b[<64;1;1M\x1b[<65;1;1M\x1b[<4;2;2M\x1b[<8;2;2M\x1b[<16;2;2M\
                  \x1b[M !!\x1b[M#!!\x1b[M`!!\x1b[Ma!!";
    for modes in [
        &b"\x1b[?1000h\x1b[?1006h"[..],
        b"\x1b[?1003h",
        b"\x1b[?1002h\x1b[?1006h",
    ] {
        keys_like_3_8(
            Case {
                setup: MOUSE,
                modes,
                ..PLAIN
            },
            input,
        );
    }
}

#[test]
fn malformed_mouse_reports_like_3_8() {
    keys_like_3_8(
        Case { setup: MOUSE, modes: b"\x1b[?1000h\x1b[?1006h", ..PLAIN },
        b"\x1b[<0;0;3Ma\x1b[<0;5;0Mb\x1b[<64;1;1mc\x1b[<x;1;1Md\x1b[<0;5Me\x1b[M\x1f!!f\x1b[M !\x1fg\x1b[<99999999999;1;1Mh",
    );
}

#[test]
fn a_mouse_report_in_parts_like_3_8() {
    like_3_8(&Case {
        setup: MOUSE,
        modes: b"\x1b[?1000h\x1b[?1006h",
        steps: &[
            Send(ANSWERS),
            ANSWERED,
            Send(b"\x1b[<0;5"),
            Pause(5),
            Send(b";3M\x1b[M "),
            Pause(300),
            Send(b"!!"),
        ],
        ..PLAIN
    });
}

/// Focus reports change the client's flags and reach a pane that asked.
#[test]
fn focus_reports_like_3_8() {
    let case = Case {
        setup: &[&["set", "-g", "focus-events", "on"]],
        modes: b"\x1b[?1004h",
        ..PLAIN
    };
    keys_like_3_8(case, b"\x1b[Oa");
    keys_like_3_8(case, b"\x1b[O\x1b[Ib");
}

/// A user key, bound to a command that sends other keys.
#[test]
fn user_keys_like_3_8() {
    keys_like_3_8(
        Case {
            setup: &[
                &["set", "-s", "user-keys[0]", "\x1b[5;30012~"],
                &["set", "-s", "user-keys[3]", "\x1bXY"],
                &["bind", "-n", "User0", "send-keys", "-l", "<user0>"],
                &["bind", "-n", "User3", "send-keys", "-l", "<user3>"],
            ],
            ..PLAIN
        },
        b"a\x1b[5;30012~b\x1bXYc\x1bXZd",
    );
}

/// An empty user key is no key. (tmux-rs stopped with a panic.) This
/// is not compared with 3.8: it reads past the empty string when it adds
/// it to its tree, so what the byte after it in memory happens to be
/// decides the outcome. On macOS it makes NUL the key User0 and the NUL
/// is lost, and on Linux it sometimes does too (ENG-468). So this runs
/// this build's server only, also with `TMUX_SERVER_BIN` set to 3.8.
#[test]
fn an_empty_user_key() {
    if !harness::server_is_tmux_rs() {
        return;
    }
    let case = Case {
        setup: &[
            &["set", "-s", "user-keys[0]", ""],
            &["set", "-s", "user-keys[1]", "\x1bXY"],
            &["bind", "-n", "User1", "send-keys", "-l", "<user1>"],
        ],
        steps: &[Send(ANSWERS), ANSWERED, Send(b"a\x1bXYb\x00c")],
        ..PLAIN
    };
    let got = outcome(&harness::server_bin(), &case);
    assert_eq!(got.pane, "a<user1>b\\x00c");
}

/// A user key set while the client is attached is a key at once.
#[test]
fn a_user_key_set_later_like_3_8() {
    like_3_8(&Case {
        setup: &[&["bind", "-n", "User1", "send-keys", "-l", "<user1>"]],
        steps: &[
            Send(ANSWERS),
            ANSWERED,
            Send(b"a\x1bXYb"),
            Pause(300),
            Run(&["set", "-s", "user-keys[1]", "\x1bXY"]),
            Send(b"c\x1bXYd"),
        ],
        ..PLAIN
    });
}

/// Sends `answers` at attach and wants the same client from both.
fn answers_like_3_8(term: &str, answers: &[u8]) -> Outcome {
    like_3_8(&Case {
        term,
        steps: &[Send(answers), Pause(300), Send(b"k")],
        ..PLAIN
    })
}

#[test]
fn device_attributes_add_features_like_3_8() {
    let got = answers_like_3_8("xterm-256color", b"\x1b[?64;4;21;28c");
    assert!(
        got.client.contains("sixel") || !cfg!(feature = "sixel"),
        "{got:?}"
    );
    answers_like_3_8("xterm-256color", b"\x1b[?62;21c");
    answers_like_3_8("xterm-256color", b"\x1b[?1;2c");
    answers_like_3_8("xterm-256color", b"\x1b[?65;x;21;;28c");
    answers_like_3_8("screen", b"\x1b[?63;28c");
    // 52 says the terminal has OSC 52.
    let got = answers_like_3_8("screen", b"\x1b[?62;52c");
    assert!(got.client.contains("clipboard"), "{got:?}");
    answers_like_3_8("screen", b"\x1b[?1;52c");
    // A mode report is no device attributes answer.
    answers_like_3_8("xterm-256color", b"\x1b[?2027;2$y\x1b[?62;21c");
}

/// The answer to the question about synchronized output (DECRQM for
/// mode 2026) adds the sync feature when the terminal has the mode.
#[test]
fn a_mode_report_adds_sync_like_3_8() {
    let got = answers_like_3_8("xterm-256color", b"\x1b[?2026;2$y");
    assert!(got.client.contains("sync"), "{got:?}");
    let got = answers_like_3_8("xterm-256color", b"\x1b[?2026;0$y");
    assert!(!got.client.contains("sync"), "{got:?}");
    for answer in [
        &b"\x1b[?2026;1$y"[..],
        b"\x1b[?2026;3$y",
        b"\x1b[?2026;4$y",
        b"\x1b[?2026;5$y",
        b"\x1b[?2026;$y",
        b"\x1b[?2026;1$z",
        b"\x1b[?2026;1$y\x1b[?2026;2$y",
    ] {
        answers_like_3_8("xterm-256color", answer);
    }
}

#[test]
fn secondary_device_attributes_name_a_terminal_like_3_8() {
    for answer in [
        &b"\x1b[>77;30600;0c"[..],
        b"\x1b[>84;0;0c",
        b"\x1b[>85;95;0c",
        b"\x1b[>1;10;0c",
        b"\x1b[>c",
    ] {
        answers_like_3_8("xterm-256color", answer);
    }
}

#[test]
fn extended_device_attributes_name_a_terminal_like_3_8() {
    for answer in [
        &b"\x1bP>|iTerm2 3.4.19\x1b\\"[..],
        b"\x1bP>|tmux 3.4\x1b\\",
        b"\x1bP>|XTerm(370)\x1b\\",
        b"\x1bP>|mintty 3.6.1\x1b\\",
        b"\x1bP>|unknown 1\x1b\\",
        b"\x1bP>|\x1b\\",
    ] {
        answers_like_3_8("xterm-256color", answer);
    }
}

/// A terminal without a pixel size (the test's) is asked for its size
/// in cells and in pixels. The first answer in pixels ends the wait.
#[test]
fn window_size_answers_like_3_8() {
    let got = answers_like_3_8("xterm-256color", b"\x1b[4;480;800t");
    assert!(got.client.contains("cell=10x20"), "{got:?}");
    let got = answers_like_3_8("xterm-256color", b"\x1b[8;30;100t");
    assert!(got.client.contains("size=100x30"), "{got:?}");
    for answer in [
        &b"\x1b[8;30;100t\x1b[4;600;1000t\x1b[8;40;120t"[..],
        b"\x1b[4;480;800t\x1b[4;960;1600t",
        b"\x1b[4;0;0t",
        b"\x1b[5;1;1t",
        b"\x1b[4;480t",
        b"\x1b[4;480;800;1t",
        b"\x1b[4;480;800x",
    ] {
        answers_like_3_8("xterm-256color", answer);
    }
}

/// Terminals 3.8 knows by the name they give themselves.
#[test]
fn more_terminals_by_name_like_3_8() {
    for answer in [
        &b"\x1bP>|foot(1.16.2)\x1b\\"[..],
        b"\x1bP>|WezTerm 20240203-110809-5046fc22\x1b\\",
        b"\x1bP>|ghostty 1.0.1\x1b\\",
        b"\x1bP>|Rio 0.2.2\x1b\\",
        // 3.8 compares seven bytes of "WezTerm ".
        b"\x1bP>|WezTermX\x1b\\",
        b"\x1bP>|foot 1\x1b\\",
    ] {
        answers_like_3_8("screen", answer);
    }
}

/// Answers nobody asked for twice: the second of each kind is keys.
#[test]
fn a_second_answer_is_keys_like_3_8() {
    like_3_8(&Case {
        steps: &[
            Send(ANSWERS),
            ANSWERED,
            Send(ANSWERS),
            Pause(300),
            Send(b"k"),
        ],
        ..PLAIN
    });
}

#[test]
fn answers_in_parts_like_3_8() {
    like_3_8(&Case {
        steps: &[
            Send(b"\x1b[?64;2"),
            Pause(20),
            Send(b"1c\x1b[>84;"),
            Pause(700),
            Send(b"0;0c\x1bP>|tm"),
            Pause(20),
            Send(b"ux 3.4\x1b"),
            Pause(20),
            Send(b"\\k"),
        ],
        ..PLAIN
    });
}

/// Colour, palette and clipboard answers that no pane asked for are
/// taken and dropped, whole or cut short.
#[test]
fn unasked_colour_answers_like_3_8() {
    keys_like_3_8(
        PLAIN,
        b"a\x1b]10;rgb:ffff/ffff/ffff\x1b\\b\x1b]11;rgb:0000/0000/0000\x07c\x1b]4;1;rgb:8080/0000/0000\x1b\\d\x1b]52;c;aGVsbG8=\x07e\x1b]52;;\x1b\\f\x1b]4;\x07g\x1b]10;bogus\x07h",
    );
}

/// Colour answers with nothing in them. (The one that ends in a BEL
/// stopped tmux-rs with a panic.)
#[test]
fn empty_colour_answers_like_3_8() {
    keys_like_3_8(
        PLAIN,
        b"a\x1b]10;\x07b\x1b]11;\x1b\\c\x1b]4;\x1b\\d\x1b]52;\x07e",
    );
}

#[test]
fn a_colour_answer_that_never_ends_like_3_8() {
    like_3_8(&Case {
        steps: &[
            Send(ANSWERS),
            ANSWERED,
            Send(b"a\x1b]11;rgb:00"),
            Pause(900),
            Send(b"b"),
        ],
        ..PLAIN
    });
}

/// A pane's program asks for a palette colour and the clipboard. The
/// test is the terminal and answers. The answers come first and soon:
/// a request is given up after 500 ms.
#[test]
fn a_pane_gets_the_terminals_answers_like_3_8() {
    like_3_8(&Case {
        setup: &[&["set", "-s", "get-clipboard", "request"]],
        modes: b"\x1b]4;5;?\x1b\\\x1b]52;c;?\x1b\\",
        steps: &[
            Send(b"\x1b]4;5;rgb:1111/2222/3333\x1b\\"),
            Pause(50),
            Send(b"\x1b]52;c;aGVsbG8=\x1b\\"),
            Pause(50),
            Send(ANSWERS),
            ANSWERED,
            Send(b"k"),
        ],
        ..PLAIN
    });
}

/// With escape-time 0 a key still arrives whole, and a lone escape at
/// once.
#[test]
fn escape_time_zero_like_3_8() {
    like_3_8(&Case {
        setup: &[&["set", "-s", "escape-time", "0"]],
        steps: &[
            Send(ANSWERS),
            ANSWERED,
            Send(b"\x1b[A\x1b"),
            Pause(100),
            Send(b"[B"),
        ],
        ..PLAIN
    });
}

/// A terminal without the keys of xterm: only what its terminfo entry
/// has is a key.
#[test]
fn keys_of_other_terminals_like_3_8() {
    let input = b"\x1b[A\x1bOA\x1b[1~\x1b[H\x1b[1;5C\x1b[11~\x1bOP\x1b[[A\x7f\x08";
    for term in ["vt100", "linux", "screen", "rxvt", "ansi"] {
        keys_like_3_8(Case { term, ..PLAIN }, input);
    }
}

/// Keys as bindings see them: each binding sends its own name.
#[test]
fn keys_bound_in_a_table_like_3_8() {
    keys_like_3_8(
        Case {
            setup: &[
                &["bind", "-n", "C-Left", "send-keys", "-l", "<C-Left>"],
                &["bind", "-n", "M-x", "send-keys", "-l", "<M-x>"],
                &["bind", "-n", "S-F5", "send-keys", "-l", "<S-F5>"],
                &["bind", "-n", "BSpace", "send-keys", "-l", "<BSpace>"],
                &["bind", "-n", "M-BSpace", "send-keys", "-l", "<M-BSpace>"],
                &["bind", "-n", "C-Space", "send-keys", "-l", "<C-Space>"],
                &["bind", "-n", "BTab", "send-keys", "-l", "<BTab>"],
                &["bind", "-n", "Escape", "send-keys", "-l", "<Escape>"],
            ],
            ..PLAIN
        },
        b"\x1b[1;5D\x1bx\x1b[15;2~\x7f\x1b\x7f\x00\x1b[Z\x08",
    );
}

/// initial-repeat-time replaces repeat-time for the first press of a
/// repeating key: after the prefix, and when a different repeating key
/// comes while repeating. The next press of the same key uses
/// repeat-time again, so the last y arrives too late and goes to the
/// pane as it is.
#[test]
fn initial_repeat_time_like_3_8() {
    let got = like_3_8(&Case {
        setup: &[
            &["bind", "-r", "x", "send-keys", "-l", "<x>"],
            &["bind", "-r", "y", "send-keys", "-l", "<y>"],
            &["set", "-g", "repeat-time", "300"],
            &["set", "-g", "initial-repeat-time", "1500"],
        ],
        steps: &[
            Send(ANSWERS),
            ANSWERED,
            Send(b"\x02x"),
            Pause(800),
            Send(b"y"),
            Pause(800),
            Send(b"y"),
            Pause(800),
            Send(b"y"),
        ],
        ..PLAIN
    });
    assert!(got.pane.contains("<x><y><y>y"), "{got:?}");
}

/// focus-follows-mouse: moving the mouse into a pane selects it. F5
/// types the active pane's index into the first pane (%0, the one that
/// records), before and after the mouse moves into the second pane on
/// the right. Without the option the move selects nothing.
#[test]
fn focus_follows_mouse_like_3_8() {
    for (follows, want) in [("on", "P0P1"), ("off", "P0P0")] {
        let got = like_3_8(&Case {
            setup: &[
                &["set", "-g", "mouse", "on"],
                &["set", "-g", "focus-follows-mouse", follows],
                &["split-window", "-d", "-h", "exec sleep 1000"],
                &[
                    "bind",
                    "-n",
                    "F5",
                    "run",
                    "-C",
                    "send-keys -t %0 -l P#{pane_index}",
                ],
            ],
            steps: &[
                Send(ANSWERS),
                ANSWERED,
                Send(b"\x1b[15~"),
                Pause(300),
                Send(b"\x1b[<35;10;5M\x1b[<35;60;5M"),
                Pause(300),
                Send(b"\x1b[15~"),
            ],
            ..PLAIN
        });
        assert_eq!(got.pane, want, "{follows}: {got:?}");
    }
}

/// A focus event between the prefix and the key does not end the
/// prefix (3.8): focus events are not keys and skip the key tables.
#[test]
fn a_focus_event_after_the_prefix_like_3_8() {
    for focus in [&b"\x1b[I"[..], b"\x1b[O"] {
        let got = like_3_8(&Case {
            setup: &[
                &["set", "-g", "focus-events", "on"],
                &["bind", "x", "send-keys", "-l", "<x>"],
            ],
            steps: &[
                Send(ANSWERS),
                ANSWERED,
                Send(b"\x02"),
                Pause(100),
                Send(focus),
                Pause(100),
                Send(b"x"),
            ],
            ..PLAIN
        });
        assert!(got.pane.contains("<x>"), "{got:?}");
    }
}

/// A double click does not end a drag (3.8): the bindings type what
/// fires into the first pane, and `MouseDragEnd1Pane` comes only with
/// the release, not when the click timer fires the double click of a
/// second press that went on to drag.
#[test]
fn a_double_click_does_not_end_a_drag_like_3_8() {
    fn send(key: &str) -> [&str; 8] {
        ["bind", "-n", key, "send-keys", "-t", "%0", "-l", key]
    }
    let keys = [
        "MouseDown1Pane",
        "MouseDrag1Pane",
        "MouseDragEnd1Pane",
        "MouseUp1Pane",
        "SecondClick1Pane",
        "DoubleClick1Pane",
        "TripleClick1Pane",
    ];
    let binds: Vec<[&str; 8]> = keys.iter().copied().map(send).collect();
    let mut setup: Vec<&[&str]> = vec![&["set", "-g", "mouse", "on"]];
    setup.extend(binds.iter().map(|b| &b[..]));
    let got = like_3_8(&Case {
        setup: &setup,
        steps: &[
            Send(ANSWERS),
            ANSWERED,
            // A click, then a second press that starts a drag.
            Send(b"\x1b[<0;5;3M"),
            Pause(50),
            Send(b"\x1b[<0;5;3m"),
            Pause(50),
            Send(b"\x1b[<0;5;3M"),
            Pause(50),
            Send(b"\x1b[<32;6;3M"),
            // The click timer fires the double click during the drag.
            Pause(600),
            Send(b"\x1b[<32;7;3M"),
            Pause(50),
            Send(b"\x1b[<0;7;3m"),
        ],
        ..PLAIN
    });
    assert!(
        got.pane
            .ends_with("DoubleClick1PaneMouseDrag1PaneMouseDragEnd1Pane"),
        "{got:?}"
    );
}

/// Dragging the border between a pane and the one below it resizes
/// them, with the pane border status off, at the top and at the
/// bottom. F5 types the first pane's height into it before and after.
#[test]
fn a_horizontal_border_drag_like_3_8() {
    for status in ["off", "top", "bottom"] {
        let got = like_3_8(&Case {
            setup: &[
                &["set", "-g", "mouse", "on"],
                &["set", "-g", "pane-border-status", status],
                &["split-window", "-d", "-v", "-l", "11", "exec sleep 1000"],
                &[
                    "bind",
                    "-n",
                    "F5",
                    "run",
                    "-C",
                    "send-keys -t %0 -l H#{pane_height}",
                ],
            ],
            steps: &[
                Send(ANSWERS),
                ANSWERED,
                Send(b"\x1b[15~"),
                Pause(200),
                Send(b"\x1b[<0;10;13M"),
                Pause(50),
                Send(b"\x1b[<32;10;14M"),
                Pause(50),
                Send(b"\x1b[<32;10;16M"),
                Pause(50),
                Send(b"\x1b[<0;10;16m"),
                Pause(300),
                Send(b"\x1b[15~"),
            ],
            ..PLAIN
        });
        assert_ne!(got.pane, "H11H11", "{status}: nothing was resized");
    }
}

/// The prefix and prefix2 both open the prefix table, the prefix twice
/// sends it to the pane (the default binding of send-prefix), and a
/// key after the prefix that is bound in neither the prefix nor the
/// root table is dropped.
#[test]
fn prefix_and_prefix2_like_3_8() {
    let got = keys_like_3_8(
        Case {
            setup: &[
                &["set", "-g", "prefix2", "C-a"],
                &["bind", "x", "send-keys", "-l", "<x>"],
            ],
            ..PLAIN
        },
        b"\x02x\x01x\x02\x02x\x02z",
    );
    assert_eq!(got.pane, "<x><x>\\x02x", "{got:?}");
}

/// prefix-timeout ends the prefix when no key comes in time. Without
/// it (0) the prefix waits.
#[test]
fn prefix_timeout_like_3_8() {
    for (timeout, want) in [("300", "x"), ("0", "<x>")] {
        let got = like_3_8(&Case {
            setup: &[
                &["set", "-g", "prefix-timeout", timeout],
                &["bind", "x", "send-keys", "-l", "<x>"],
            ],
            steps: &[
                Send(ANSWERS),
                ANSWERED,
                Send(b"\x02"),
                Pause(700),
                Send(b"x"),
            ],
            ..PLAIN
        });
        assert_eq!(got.pane, want, "prefix-timeout {timeout}: {got:?}");
    }
}

/// A repeating binding repeats without the prefix. A key bound without
/// -r ends the repeat and is looked up in the root table, so it goes
/// to the pane. A key after repeat-time has passed goes to the pane.
#[test]
fn repeat_ends_on_another_key_like_3_8() {
    let got = like_3_8(&Case {
        setup: &[
            &["bind", "-r", "x", "send-keys", "-l", "<x>"],
            &["bind", "y", "send-keys", "-l", "<y>"],
            &["set", "-g", "repeat-time", "400"],
        ],
        steps: &[
            Send(ANSWERS),
            ANSWERED,
            Send(b"\x02xxyx"),
            Pause(300),
            Send(b"\x02x"),
            Pause(800),
            Send(b"x"),
        ],
        ..PLAIN
    });
    assert_eq!(got.pane, "<x><x>yx<x>x", "{got:?}");
}

/// switch-client -T: a key bound in the table runs its binding, one
/// that is not falls through to the root table, and after one key the
/// client is back in the root table.
#[test]
fn a_switched_key_table_like_3_8() {
    let got = keys_like_3_8(
        Case {
            setup: &[
                &["bind", "-n", "F5", "switch-client", "-T", "mine"],
                &["bind", "-T", "mine", "x", "send-keys", "-l", "<x>"],
                &["bind", "-n", "y", "send-keys", "-l", "<y>"],
            ],
            ..PLAIN
        },
        b"\x1b[15~x\x1b[15~yx",
    );
    assert_eq!(got.pane, "<x><y>x", "{got:?}");
}

/// With mouse off a click goes to a pane that asked for the mouse,
/// with mouse on it runs the binding, and the release, bound to
/// nothing, goes on to the pane.
#[test]
fn mouse_option_like_3_8() {
    for (mouse, want) in [
        ("off", "\\x1b[<0;5;3M\\x1b[<0;5;3m"),
        ("on", "<m>\\x1b[<0;5;3m"),
    ] {
        let got = like_3_8(&Case {
            setup: &[
                &["set", "-g", "mouse", mouse],
                &["bind", "-n", "MouseDown1Pane", "send-keys", "-l", "<m>"],
                &["unbind", "-n", "MouseDrag1Pane"],
                &["unbind", "-n", "MouseDragEnd1Pane"],
                &["unbind", "-n", "MouseUp1Pane"],
            ],
            modes: b"\x1b[?1000h\x1b[?1006h",
            steps: &[
                Send(ANSWERS),
                ANSWERED,
                Send(b"\x1b[<0;5;3M"),
                Pause(50),
                Send(b"\x1b[<0;5;3m"),
            ],
            ..PLAIN
        });
        assert_eq!(got.pane, want, "mouse {mouse}: {got:?}");
    }
}

/// A binding that changes an option changes it for the keys after it
/// in the same read: the keys of one read are queued before any of
/// them runs, and each reads the options when it runs.
#[test]
fn an_option_set_by_a_binding_holds_for_the_next_key_like_3_8() {
    let got = keys_like_3_8(
        Case {
            setup: &[
                &["bind", "-n", "F5", "set", "-g", "prefix", "C-a"],
                &["bind", "x", "send-keys", "-l", "<x>"],
            ],
            ..PLAIN
        },
        b"\x02x\x1b[15~\x01x\x02x",
    );
    assert_eq!(got.pane, "<x><x>\\x02x", "{got:?}");
}

/// remain-on-exit key and failed-key: a dead pane stays until a key
/// would go to it, which closes it and is used up. The next key goes to
/// the pane of the window left. failed-key closes a pane whose program
/// exited with 0 at once, as failed does, and on keeps a dead pane that
/// keys do not reach.
#[test]
fn remain_on_exit_key_like_3_8() {
    for (remain, exit, want) in [
        ("key", "0", "b"),
        ("failed-key", "3", "b"),
        ("failed-key", "0", "ab"),
        ("on", "3", ""),
    ] {
        let program = format!("exit {exit}");
        // A key sent before the server has handled the exit goes to the
        // program that is gone, or closes the pane that should already
        // have closed, so wait for the pane to close or to be dead.
        let closed = if want == "ab" {
            ("#{session_windows}", "1")
        } else {
            ("#{pane_dead}", "1")
        };
        let got = like_3_8(&Case {
            setup: &[&["set", "-g", "remain-on-exit", remain]],
            steps: &[
                Send(ANSWERS),
                ANSWERED,
                Run(&["new-window", &program]),
                WaitFor(closed.0, closed.1),
                Send(b"a"),
                Pause(300),
                Send(b"b"),
            ],
            ..PLAIN
        });
        assert_eq!(got.pane, want, "{remain} after exit {exit}: {got:?}");
    }
}

/// Keys whose output changed in 3.8: Ctrl with Meta in mode 1 (sent
/// as a C0 byte after an escape where there is one), backtab (S-Tab in
/// mode 2 only) and backspace with modifiers, in the standard mode,
/// mode 1 and mode 2.
#[test]
fn modified_keys_in_each_mode_like_3_8() {
    let input = b"\x1b[97;7u\x1b[120;7u\x1b[50;7u\x1b[65;8u\x1b[Z\x1b[9;2u\x1b[9;6u\x7f\x1b\x7f\x1b[127;5u\x1b[127;3u\x1b[127;2u";
    for setup in [EXTENDED, EXTENDED_CSI_U] {
        for modes in [&b""[..], b"\x1b[>4;2m"] {
            keys_like_3_8(
                Case {
                    setup,
                    modes,
                    ..PLAIN
                },
                input,
            );
        }
    }
    keys_like_3_8(PLAIN, input);
}

/// The backspace option, a byte or a Ctrl key, with and without
/// modifiers on the key. A special key (DC) is left out: without
/// modifiers 3.8 writes the low byte of its key code, which is a
/// different byte here (an upstream-report issue).
#[test]
fn the_backspace_option_like_3_8() {
    let input = b"a\x7fb\x1b\x7fc\x1b[127;5ud";
    for value in ["C-h", "C-?", "^H", "a", "C-u"] {
        for setup in [&[][..], EXTENDED] {
            let set = ["set", "-s", "backspace", value];
            let mut commands = vec![&set[..]];
            commands.extend_from_slice(setup);
            let got = keys_like_3_8(
                Case {
                    setup: &commands,
                    ..PLAIN
                },
                input,
            );
            assert!(got.pane.starts_with('a'), "{value}: {got:?}");
        }
    }
}

/// A backspace option that is not one byte sends that key, so DC sends
/// what the Delete key sends. 3.8 writes the low byte of its key code
/// for these (ENG-353), so this is checked on this build only, also
/// when the other tests run a 3.8 server.
#[test]
fn a_backspace_option_that_is_a_key() {
    for (value, want) in [
        ("DC", "a\\x1b[3~b"),
        ("Left", "a\\x1b[Db"),
        ("\u{e9}", "a\\xc3\\xa9b"),
    ] {
        let set = ["set", "-s", "backspace", value];
        let got = outcome(
            &harness::cargo_bin(),
            &Case {
                setup: &[&set],
                steps: &[Send(ANSWERS), ANSWERED, Send(b"a\x7fb")],
                ..PLAIN
            },
        );
        assert_eq!(got.pane, want, "{value}");
    }
}

/// A drag that starts on the status line stays a status line drag when
/// it moves into a pane, and one that starts in a pane stays a pane
/// drag on the status line.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "predates the lint; splitting it up is separate work"
)]
fn a_drag_keeps_where_it_started_like_3_8() {
    let got = like_3_8(&Case {
        setup: &[
            &["set", "-g", "status", "on"],
            &["set", "-g", "mouse", "on"],
            &[
                "bind",
                "-n",
                "MouseDown1Pane",
                "send-keys",
                "-t",
                "%0",
                "-l",
                "<dp>",
            ],
            &[
                "bind",
                "-n",
                "MouseDown1Status",
                "send-keys",
                "-t",
                "%0",
                "-l",
                "<ds>",
            ],
            &[
                "bind",
                "-n",
                "MouseDrag1Pane",
                "send-keys",
                "-t",
                "%0",
                "-l",
                "<p>",
            ],
            &[
                "bind",
                "-n",
                "MouseDrag1Status",
                "send-keys",
                "-t",
                "%0",
                "-l",
                "<s>",
            ],
            &[
                "bind",
                "-n",
                "MouseDragEnd1Pane",
                "send-keys",
                "-t",
                "%0",
                "-l",
                "<ep>",
            ],
            &[
                "bind",
                "-n",
                "MouseDragEnd1Status",
                "send-keys",
                "-t",
                "%0",
                "-l",
                "<es>",
            ],
            &[
                "bind",
                "-n",
                "MouseDown1StatusDefault",
                "send-keys",
                "-t",
                "%0",
                "-l",
                "<dd>",
            ],
            &[
                "bind",
                "-n",
                "MouseDrag1StatusDefault",
                "send-keys",
                "-t",
                "%0",
                "-l",
                "<sd>",
            ],
            &["unbind", "-n", "MouseUp1Pane"],
            &["unbind", "-n", "MouseUp1Status"],
        ],
        steps: &[
            Send(ANSWERS),
            ANSWERED,
            Send(b"\x1b[<0;30;24M"),
            Pause(50),
            Send(b"\x1b[<32;30;20M"),
            Pause(50),
            Send(b"\x1b[<32;31;10M"),
            Pause(50),
            Send(b"\x1b[<0;31;10m"),
            Pause(300),
            Send(b"\x1b[<0;5;5M"),
            Pause(50),
            Send(b"\x1b[<32;6;24M"),
            Pause(50),
            Send(b"\x1b[<32;7;24M"),
            Pause(50),
            Send(b"\x1b[<0;7;24m"),
        ],
        ..PLAIN
    });
    // The first drag is on the status line's empty part (column 30),
    // its update over the pane stays there, and it ends where it was
    // let go, as 3.8 does.
    assert_eq!(got.pane, "<dd><sd><sd><ep><dp><p><s><es>", "{got:?}");
}
