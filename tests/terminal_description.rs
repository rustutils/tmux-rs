//! What a terminal is taken for, against tmux 3.8.
//!
//! A client is attached on a plain PTY (which answers no queries) with
//! a given TERM, options and environment. `show-messages -T` then
//! lists every capability the server holds for the terminal, and
//! `client_termfeatures` its features. `described_like_3_8` wants the
//! same from the reference tmux 3.8 and from this build, with the server and
//! the client from the same binary, because the client reads terminfo
//! and the server makes the description from what it sends.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use super::harness::{self, PtyClient, TmuxTestHarness};

const T: Duration = Duration::from_secs(5);

/// How a client is attached.
#[derive(Clone, Copy, Default)]
struct Setup<'a> {
    /// TERM of the client.
    term: &'a str,
    /// More environment for the client.
    env: &'a [(&'a str, &'a str)],
    /// Options of the client before its command (`-2`, `-T`).
    client_args: &'a [&'a str],
    /// Commands run on the server before the client attaches.
    commands: &'a [&'a [&'a str]],
}

/// What a server holds for a terminal.
#[derive(Debug, PartialEq, Eq)]
struct Described {
    /// The terminal's name and flags, from the first line of the list.
    terminal: String,
    /// `client_termname`, `client_termfeatures` and `client_utf8`.
    features: String,
    /// Every capability by name with its value as the list prints it.
    codes: BTreeMap<String, String>,
}

/// Attaches a client of `bin` to a server of `bin` and asks the server
/// what it holds. An error is what the client printed when it could
/// not attach.
fn described(bin: &Path, setup: Setup<'_>) -> Result<Described, String> {
    let mut h = TmuxTestHarness::with_bin(bin);
    h.new_session()
        .args(["-x", "80", "-y", "24", "sleep 1000"])
        .run()
        .assert_success();
    h.wait_ready(T);
    for args in setup.commands {
        h.cmd().args(*args).run().assert_success();
    }
    let mut env = vec![("TERM", setup.term)];
    env.extend_from_slice(setup.env);
    let mut args = setup.client_args.to_vec();
    args.push("attach");
    let (mut client, first) = PtyClient::spawn_bin(&h, bin, &args, 80, 24, &env);

    let start = std::time::Instant::now();
    while h.query("#{session_attached}") != "1" {
        if !client.is_alive() || start.elapsed() > T {
            let mut text = first;
            text.extend(client.read_raw());
            h.kill_server();
            return Err(String::from_utf8_lossy(&text).trim().to_string());
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    let features = h
        .cmd()
        .args([
            "list-clients",
            "-F",
            "#{client_termname} #{client_termfeatures} utf8=#{client_utf8}",
        ])
        .run()
        .stdout_trimmed();
    let list = h.cmd().args(["show-messages", "-T"]).run().stdout_str();
    h.kill_server();

    let mut lines = list.lines();
    // "Terminal 0: screen for /dev/pts/3, flags=0x0:"
    let first = lines.next().unwrap_or_default();
    let name = first
        .split(": ")
        .nth(1)
        .and_then(|rest| rest.split(" for ").next())
        .unwrap_or_default();
    let flags = first.rsplit("flags=").next().unwrap_or_default();
    let mut codes = BTreeMap::new();
    for line in lines {
        // " 12: bel: (string) \a"
        let mut parts = line.trim_start().splitn(3, ": ");
        let (_number, name, value) = (parts.next(), parts.next(), parts.next());
        if let (Some(name), Some(value)) = (name, value) {
            codes.insert(name.to_string(), value.to_string());
        }
    }
    Ok(Described {
        terminal: format!("{name} flags={flags}"),
        features,
        codes,
    })
}

/// Capabilities that are left out of the comparison, with the reason.
/// An entry goes when its difference does.
const NOT_COMPARED: &[&str] = &[
    // The hyperlinks feature has its capability only in a build with
    // the hyperlinks cargo feature, which is off by default.
    "Hls",
];

/// Wants the same description from tmux 3.8 and from this build.
fn described_like_3_8(setup: Setup<'_>) {
    let want = described(&harness::reference_bin(), setup);
    let got = described(&harness::server_bin(), setup);
    let (want, got) = match (want, got) {
        (Ok(want), Ok(got)) => (want, got),
        (want, got) => {
            assert!(want == got, "differs\n3.8:  {want:?}\nthis: {got:?}");
            return;
        }
    };
    let mut differences = Vec::new();
    if want.terminal != got.terminal {
        differences.push(format!(
            "terminal: 3.8 {:?}, this {:?}",
            want.terminal, got.terminal
        ));
    }
    if want.features != got.features {
        differences.push(format!(
            "features: 3.8 {:?}, this {:?}",
            want.features, got.features
        ));
    }
    let names: std::collections::BTreeSet<&String> =
        want.codes.keys().chain(got.codes.keys()).collect();
    for name in names {
        let (a, b) = (want.codes.get(name), got.codes.get(name));
        if a != b && !NOT_COMPARED.contains(&name.as_str()) {
            differences.push(format!("{name}: 3.8 {a:?}, this {b:?}"));
        }
    }
    assert!(
        differences.is_empty(),
        "differs:\n{}",
        differences.join("\n")
    );
}

macro_rules! described_like_3_8 {
    ($($(#[$attr:meta])* $test:ident => $setup:expr,)*) => {
        $(
            #[test]
            $(#[$attr])*
            fn $test() {
                described_like_3_8($setup);
            }
        )*
    };
}

const DEFAULT: Setup<'static> = Setup {
    term: "screen",
    env: &[],
    client_args: &[],
    commands: &[],
};

described_like_3_8! {
    screen_like_3_8 => DEFAULT,
    xterm_256color_like_3_8 => Setup { term: "xterm-256color", ..DEFAULT },
    tmux_256color_like_3_8 => Setup { term: "tmux-256color", ..DEFAULT },
    linux_like_3_8 => Setup { term: "linux", ..DEFAULT },
    a_terminal_without_clear_like_3_8 => Setup { term: "dumb", ..DEFAULT },
    a_terminal_that_is_not_known_like_3_8 => Setup { term: "no-such-terminal", ..DEFAULT },
    features_from_the_option_like_3_8 => Setup {
        commands: &[&["set", "-as", "terminal-features", ",screen*:RGB:usstyle:sync"]],
        ..DEFAULT
    },
    features_for_another_terminal_like_3_8 => Setup {
        commands: &[&["set", "-as", "terminal-features", ",xterm*:RGB:usstyle"]],
        ..DEFAULT
    },
    every_feature_like_3_8 => Setup {
        commands: &[&[
            "set", "-as", "terminal-features",
            ",screen:256:bpaste:ccolour:clipboard:cstyle:extkeys:focus:hyperlinks:ignorefkeys:margins:mouse:osc7:overline:rectfill:RGB:sixel:strikethrough:sync:title:usstyle:appesc:progressbar",
        ]],
        ..DEFAULT
    },
    the_utf8_feature_like_3_8 => Setup {
        env: &[("LANG", "C"), ("LC_ALL", "C")],
        commands: &[&["set", "-as", "terminal-features", ",screen:utf8"]],
        ..DEFAULT
    },
    no_utf8_without_the_feature_like_3_8 => Setup {
        env: &[("LANG", "C"), ("LC_ALL", "C")],
        ..DEFAULT
    },
    // A name with an at sign takes a feature out, also one that the
    // terminal would get by itself (title, from being like a VT100),
    // and it stays out when a later entry names it again.
    features_taken_out_like_3_8 => Setup {
        commands: &[
            &["set", "-as", "terminal-features", ",screen:RGB:title@:sync"],
            &["set", "-as", "terminal-features", ",scr*:title:sync@:usstyle"],
        ],
        ..DEFAULT
    },
    a_feature_taken_out_of_the_command_line_like_3_8 => Setup {
        client_args: &["-T", "RGB,sync,RGB@,256"],
        commands: &[&["set", "-as", "terminal-features", ",screen:256@"]],
        ..DEFAULT
    },
    // The cursor style feature does not replace Ss and Se that the
    // terminal has, from terminfo or from an override.
    cstyle_on_a_terminal_with_a_cursor_style_like_3_8 => Setup {
        term: "tmux-256color",
        commands: &[&["set", "-as", "terminal-features", ",tmux*:cstyle"]],
        ..DEFAULT
    },
    cstyle_after_an_override_like_3_8 => Setup {
        commands: &[
            &["set", "-as", "terminal-features", ",screen:cstyle"],
            &["set", "-as", "terminal-overrides", ",screen:Ss=mine"],
        ],
        ..DEFAULT
    },
    // An Ms that writes nothing is removed and the terminal flagged.
    an_ms_that_writes_nothing_like_3_8 => Setup {
        term: "xterm-256color",
        commands: &[&["set", "-as", "terminal-overrides", ",xterm*:Ms"]],
        ..DEFAULT
    },
    an_ms_of_our_own_like_3_8 => Setup {
        commands: &[&["set", "-as", "terminal-overrides", ",screen:Ms=\\E]52;%p1%s;%p2%s\\a"]],
        ..DEFAULT
    },
    features_that_do_not_exist_like_3_8 => Setup {
        commands: &[&["set", "-as", "terminal-features", ",screen:nothing:RGB::256"]],
        ..DEFAULT
    },
    an_override_of_a_string_like_3_8 => Setup {
        commands: &[&["set", "-as", "terminal-overrides", ",screen:Ss=\\E[%p1%d q:Se=\\E[2 q:bel=X::Y"]],
        ..DEFAULT
    },
    // The list shows at most 127 bytes of a string, with control
    // characters in their escaped form.
    an_override_of_a_long_string_like_3_8 => Setup {
        commands: &[&[
            "set", "-as", "terminal-overrides",
            ",screen:bel=\\E[1m\\E[2m\\E[3m\\E[4m\\E[5m\\E[6m\\E[7m\\E[8m\\E[9m\\E[10m\\E[11m\\E[12m\\E[13m\\E[14m\\E[15m\\E[16m\\E[17m\\E[18m\\E[19m\\E[20m\\E[21m\\E[22m\\E[23m\\E[24m\\E[25m\\E[26m\\E[27m\\E[28m\\E[29m\\E[30m",
        ]],
        ..DEFAULT
    },
    an_override_of_a_number_like_3_8 => Setup {
        commands: &[&["set", "-as", "terminal-overrides", ",screen:colors=88:U8=0:it=x"]],
        ..DEFAULT
    },
    an_override_that_removes_like_3_8 => Setup {
        commands: &[&["set", "-as", "terminal-overrides", ",*:am@:smcup@:rmcup@:colors@:nothing@"]],
        ..DEFAULT
    },
    an_override_of_a_flag_like_3_8 => Setup {
        commands: &[&["set", "-as", "terminal-overrides", ",screen*:Tc:XT:am=0:bce"]],
        ..DEFAULT
    },
    overrides_for_another_terminal_like_3_8 => Setup {
        commands: &[&["set", "-as", "terminal-overrides", ",xterm*:Tc:colors=3"]],
        ..DEFAULT
    },
    an_override_of_the_line_drawing_set_like_3_8 => Setup {
        commands: &[&["set", "-as", "terminal-overrides", ",screen:acsc=qXxY:setrgbf=F%p1%d:setrgbb=B%p1%d"]],
        ..DEFAULT
    },
    several_overrides_in_order_like_3_8 => Setup {
        commands: &[
            &["set", "-as", "terminal-overrides", ",screen:colors=16:Tc"],
            &["set", "-as", "terminal-overrides", ",scr*:colors=32:Tc@"],
        ],
        ..DEFAULT
    },
    colorterm_truecolor_like_3_8 => Setup { env: &[("COLORTERM", "truecolor")], ..DEFAULT },
    colorterm_24bit_like_3_8 => Setup { env: &[("COLORTERM", "24BIT")], ..DEFAULT },
    colorterm_with_256_like_3_8 => Setup { env: &[("COLORTERM", "xterm-256color")], ..DEFAULT },
    colorterm_of_something_else_like_3_8 => Setup { env: &[("COLORTERM", "yes")], ..DEFAULT },
    the_256_colour_flag_like_3_8 => Setup { client_args: &["-2"], ..DEFAULT },
    features_on_the_command_line_like_3_8 => Setup { client_args: &["-T", "RGB,usstyle:sync"], ..DEFAULT },
    features_everywhere_like_3_8 => Setup {
        term: "xterm-256color",
        env: &[("COLORTERM", "truecolor")],
        client_args: &["-T", "margins"],
        commands: &[
            &["set", "-as", "terminal-features", ",xterm*:rectfill"],
            &["set", "-as", "terminal-overrides", ",xterm*:Rect@:Smulx=\\E[4::%p1%dm"],
        ],
    },
}

/// Compiles terminfo entries of our own with tic and returns the
/// directory, to be passed as TERMINFO. None without tic.
fn compiled(source: &str) -> Option<tempfile::TempDir> {
    let dir = tempfile::tempdir().expect("temp dir");
    let file = dir.path().join("entries.ti");
    std::fs::write(&file, source).expect("write entries");
    let status = std::process::Command::new("tic")
        .arg("-x")
        .arg("-o")
        .arg(dir.path())
        .arg(&file)
        .stderr(std::process::Stdio::null())
        .status()
        .ok()?;
    status.success().then_some(dir)
}

/// A hardcopy and a generic terminal are refused with setupterm's
/// messages. No such entry is installed everywhere, so the test
/// compiles its own.
#[test]
fn hardcopy_and_generic_terminals_like_3_8() {
    let Some(dir) = compiled(concat!(
        "tmuxtest-hc|a hardcopy terminal,\n\thc, cols#80, clear=\\E[H\\E[J, cup=\\E[%i%p1%d;%p2%dH,\n",
        "tmuxtest-gn|a generic terminal,\n\tgn, cols#80, clear=\\E[H\\E[J, cup=\\E[%i%p1%d;%p2%dH,\n",
        "tmuxtest-ok|a terminal of our own,\n\tam, cols#80, clear=\\E[H\\E[J, cup=\\E[%i%p1%d;%p2%dH,\n",
    )) else {
        eprintln!("no tic, nothing compared");
        return;
    };
    let path = dir.path().to_str().expect("a path that is text");
    for term in ["tmuxtest-hc", "tmuxtest-gn", "tmuxtest-ok"] {
        described_like_3_8(Setup {
            term,
            env: &[("TERMINFO", path)],
            ..DEFAULT
        });
    }
}

/// The features a client names on its command line reach the server as
/// bits, one for each place in the table of features. Both binaries
/// must mean the same feature by a bit, in both directions.
#[test]
fn features_cross_between_3_8_and_this_build() {
    let reference = harness::reference_bin();
    let reference = reference.as_path();
    let ours = harness::server_bin();
    let want = described(
        reference,
        Setup {
            client_args: &["-T", "RGB,usstyle,sync,title"],
            ..DEFAULT
        },
    )
    .expect("3.8 attaches")
    .features;
    for (server, client) in [(reference, ours.as_path()), (ours.as_path(), reference)] {
        let mut h = TmuxTestHarness::with_bin(server);
        h.new_session()
            .args(["-x", "80", "-y", "24", "sleep 1000"])
            .run()
            .assert_success();
        h.wait_ready(T);
        let (_client, _) = PtyClient::spawn_bin(
            &h,
            client,
            &["-T", "RGB,usstyle,sync,title", "attach"],
            80,
            24,
            &[],
        );
        h.wait_for("#{session_attached}", |v| v == "1", T);
        let got = h
            .cmd()
            .args([
                "list-clients",
                "-F",
                "#{client_termname} #{client_termfeatures} utf8=#{client_utf8}",
            ])
            .run()
            .stdout_trimmed();
        h.kill_server();
        assert_eq!(got, want, "server {server:?}, client {client:?}");
    }
}

/// The cursor style feature leaves the Ss that terminfo has and adds
/// the Se that it lacks. The entry is compiled here, because the
/// installed ones have the same Ss as the feature.
#[test]
fn cstyle_keeps_what_terminfo_has_like_3_8() {
    let Some(dir) = compiled(
        "tmuxtest-ss|a terminal with a cursor style of its own,\n\tam, cols#80, clear=\\E[H\\E[J, cup=\\E[%i%p1%d;%p2%dH, Ss=\\E[%p1%d;9 q,\n",
    ) else {
        eprintln!("no tic, nothing compared");
        return;
    };
    let path = dir.path().to_str().expect("a path that is text");
    described_like_3_8(Setup {
        term: "tmuxtest-ss",
        env: &[("TERMINFO", path)],
        commands: &[&["set", "-as", "terminal-features", ",tmuxtest*:cstyle"]],
        ..DEFAULT
    });
}

/// What a client attached in a pane of a tmux 3.8 server gets as
/// features: the outer tmux answers the queries, the inner server
/// takes it for tmux and adds the features tmux is known to have.
fn features_inside_tmux(bin: &Path) -> String {
    let mut inner = TmuxTestHarness::with_bin(bin);
    inner
        .new_session()
        .args(["-x", "80", "-y", "24", "sleep 1000"])
        .run()
        .assert_success();
    inner.wait_ready(T);
    let mut outer = TmuxTestHarness::with_bin(harness::reference_bin());
    let attach = format!(
        "env TERM=tmux-256color {} -S {} attach",
        bin.display(),
        inner.socket_path()
    );
    outer
        .new_session()
        .args(["-x", "80", "-y", "24", &attach])
        .run()
        .assert_success();
    inner.wait_for("#{session_attached}", |v| v == "1", T);
    // The answers come after the client attached.
    let ask = || {
        inner
            .cmd()
            .args([
                "list-clients",
                "-F",
                "#{client_termtype}: #{client_termfeatures}",
            ])
            .run()
            .stdout_trimmed()
    };
    let start = std::time::Instant::now();
    let mut last = ask();
    let mut same = 0;
    while same < 10 && start.elapsed() < T {
        std::thread::sleep(Duration::from_millis(50));
        let now = ask();
        if now == last && now.starts_with("tmux") {
            same += 1;
        } else {
            same = 0;
            last = now;
        }
    }
    inner.kill_server();
    outer.kill_server();
    last
}

#[test]
fn the_features_of_a_client_inside_tmux_like_3_8() {
    // tmux asks the terminal whether it has synchronized output and
    // adds sync from the answer.
    let want = features_inside_tmux(&harness::reference_bin());
    let got = features_inside_tmux(&harness::server_bin());
    assert_eq!(got, want);
    assert!(
        want.contains("extkeys"),
        "3.8 knows tmux has extended keys: {want}"
    );
}

/// What a client's terminal receives while it attaches and after it
/// answered the server's first query, and then while it detaches, with
/// `commands` run on the server first.
fn attach_and_detach_bytes(
    bin: &Path,
    term: &str,
    client_args: &[&str],
    commands: &[&[&str]],
) -> (String, String) {
    let mut h = TmuxTestHarness::with_bin(bin);
    h.new_session()
        .args(["-x", "80", "-y", "24", "sleep 1000"])
        .run()
        .assert_success();
    h.wait_ready(T);
    for args in commands {
        h.cmd().args(*args).run().assert_success();
    }
    let mut args = client_args.to_vec();
    args.push("attach");
    let (mut client, mut start) = PtyClient::spawn_bin(&h, bin, &args, 80, 24, &[("TERM", term)]);
    let begin = std::time::Instant::now();
    while h.query("#{session_attached}") != "1" {
        assert!(begin.elapsed() < T, "the client does not attach");
        std::thread::sleep(Duration::from_millis(20));
    }
    let quiet = |client: &mut PtyClient| {
        let mut out = Vec::new();
        let mut last = std::time::Instant::now();
        while last.elapsed() < Duration::from_millis(400) {
            let chunk = client.read_raw();
            if !chunk.is_empty() {
                out.extend_from_slice(&chunk);
                last = std::time::Instant::now();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        out
    };
    start.extend(quiet(&mut client));
    // The terminal answers the device attributes query, as a VT220.
    // After that the server turns on what the features ask for.
    client.write(b"\x1b[?62;1;2c");
    start.extend(quiet(&mut client));
    h.cmd().args(["detach-client"]).run().assert_success();
    let stop = quiet(&mut client);
    h.kill_server();
    (
        String::from_utf8_lossy(&start).into_owned(),
        String::from_utf8_lossy(&stop).into_owned(),
    )
}

/// The application escape mode (mintty's DECSET 7727) is turned on and
/// off only for a terminal with the appesc feature, with the Enesc and
/// Dsesc capabilities. Before 3.8 every VT100 like terminal got it.
#[test]
fn application_escape_mode_needs_its_feature_like_3_8() {
    for (args, wanted) in [(&[][..], false), (&["-T", "appesc"][..], true)] {
        let mut seen = Vec::new();
        for bin in [&harness::reference_bin(), &harness::server_bin()] {
            let (start, stop) = attach_and_detach_bytes(bin, "xterm-256color", args, &[]);
            seen.push((start.contains("\x1b[?7727h"), stop.contains("\x1b[?7727l")));
        }
        assert_eq!(seen[0], (wanted, wanted), "3.8 with {args:?}");
        assert_eq!(seen[1], seen[0], "this build with {args:?}");
    }
}

/// With clear-on-attach off (3.8) tmux stays on the terminal's own
/// screen and scrolls what it shows away. With it on, the alternate
/// screen is entered, cleared, and left again at the end.
#[test]
fn clear_on_attach_like_3_8() {
    let off: &[&[&str]] = &[&["set", "-s", "clear-on-attach", "off"]];
    for (commands, wanted) in [(&[][..], (true, false, true)), (off, (false, true, false))] {
        let mut seen = Vec::new();
        for bin in [&harness::reference_bin(), &harness::server_bin()] {
            let (start, stop) = attach_and_detach_bytes(bin, "xterm-256color", &[], commands);
            seen.push((
                start.contains("\x1b[?1049h"),
                // The region, the cursor and a scroll of one more row
                // than the terminal has. 3.8 gives cup the row and the
                // column the wrong way round, so the cursor goes to
                // column 24 of the first row. The scroll does not
                // depend on it.
                start.starts_with("\x1b[1;24r\x1b[1;24H\x1b[25S"),
                stop.contains("\x1b[?1049l"),
            ));
            // The alternate screen is cleared before the keypad mode.
            if wanted.0 {
                let at = |what: &str| {
                    start
                        .find(what)
                        .unwrap_or_else(|| panic!("no {what:?} in {start:?}"))
                };
                assert!(
                    at("\x1b[H\x1b[2J") < at("\x1b[?1h\x1b="),
                    "{}: {start:?}",
                    bin.display()
                );
            }
        }
        assert_eq!(seen[0], wanted, "3.8 with {commands:?}");
        assert_eq!(seen[1], seen[0], "this build with {commands:?}");
    }
}

/// With the mouse on, tmux asks the terminal for button events, or for
/// all motion when focus-follows-mouse is on (3.8), to see the mouse
/// move into a pane.
#[test]
fn focus_follows_mouse_mode_like_3_8() {
    let mouse: &[&[&str]] = &[&["set", "-g", "mouse", "on"]];
    let follows: &[&[&str]] = &[
        &["set", "-g", "mouse", "on"],
        &["set", "-g", "focus-follows-mouse", "on"],
    ];
    for (commands, all) in [(mouse, false), (follows, true)] {
        for bin in [&harness::reference_bin(), &harness::server_bin()] {
            let (start, _) = attach_and_detach_bytes(bin, "xterm-256color", &[], commands);
            // All motion is asked as 1000, 1002 and 1003 together.
            assert!(
                start.contains("\x1b[?1002h"),
                "{}: {start:?}",
                bin.display()
            );
            assert_eq!(
                start.contains("\x1b[?1003h"),
                all,
                "{}: {start:?}",
                bin.display()
            );
        }
    }
}
