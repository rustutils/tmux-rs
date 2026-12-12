//! Menus and popups, checked against tmux 3.8. The cases of
//! display-panes (`tests/display_panes.rs`) run on this net too.
//!
//! Every case starts a server of 3.8 and one of this build with the same
//! setup, attaches a client of the same binary from a pane of an outer
//! 3.8 server (the terminal), and then runs the same steps on both:
//! commands, commands that wait while their menu or popup is open, keys
//! and mouse reports typed at the client, pauses and a resize of the
//! terminal. The screen of the outer pane with its styles, its cursor and
//! a format of the inner server are what must be the same.
//!
//! Every style an overlay draws with is set here, because 3.8's defaults
//! are theme colours. Panes and popups run explicit commands, never a
//! shell.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::harness::{self, TmuxTestHarness};

const T: Duration = Duration::from_secs(5);

/// One thing done to the client under test.
#[derive(Clone, Copy)]
pub(crate) enum Step<'a> {
    /// A command on the inner server, `CLIENT` replaced by the client's
    /// name. The step waits for it to finish.
    Run(&'a [&'a str]),
    /// A command like Run that may fail: its exit status and error are
    /// part of the outcome.
    Try(&'a [&'a str]),
    /// A command that may wait while its menu or popup is open (as
    /// display-menu and display-popup do). It runs on, and is killed at
    /// the end.
    Open(&'a [&'a str]),
    /// Keys typed at the client, as tmux key names.
    Keys(&'a [&'a str]),
    /// Bytes typed at the client as they are (mouse reports).
    Type(&'a str),
    /// A pause in milliseconds.
    Pause(u64),
    /// The terminal changes its size to columns and rows.
    Resize(u16, u16),
    /// A second client attaches to the session, in an outer session of
    /// its own. Its screen is part of the outcome.
    Second,
}

pub(crate) use Step::{Keys, Open, Pause, Resize, Run, Second, Try, Type};

/// A setup, the steps on an attached client, and what to ask at the end.
#[derive(Clone, Copy)]
pub(crate) struct Case<'a> {
    /// Commands run before the client attaches.
    pub(crate) setup: &'a [&'a [&'a str]],
    /// What the window's first pane runs.
    pub(crate) pane: &'a str,
    /// Steps on the attached client.
    pub(crate) steps: &'a [Step<'a>],
    /// A format expanded on the inner server at the end, empty for none.
    pub(crate) ask: &'a str,
    /// Whether the commands started with Open have finished by the end.
    pub(crate) finished: bool,
}

pub(crate) const PLAIN: Case<'static> = Case {
    setup: &[],
    pane: "printf 'the pane'; exec sleep 1000",
    steps: &[],
    ask: "",
    finished: false,
};

/// What a case left behind.
#[derive(PartialEq, Debug)]
pub(crate) struct Outcome {
    pub(crate) screen: Vec<String>,
    /// The second client's screen, if one attached.
    second: Vec<String>,
    cursor: String,
    pub(crate) answer: String,
    finished: Vec<bool>,
    /// The exit status of each command started with Open that finished
    /// (with `finished` set), None for one still running.
    pub(crate) exits: Vec<Option<i32>>,
    /// The exit status and error of each Try step.
    pub(crate) tried: Vec<String>,
}

/// Styles of our own for everything that is drawn.
const STYLES: &[&[&str]] = &[
    &["set", "-g", "status", "off"],
    &["set", "-g", "automatic-rename", "off"],
    &["set", "-s", "escape-time", "10"],
    &["set", "-g", "pane-border-style", "fg=blue"],
    &["set", "-g", "pane-active-border-style", "fg=green"],
    &["set", "-g", "menu-style", "fg=white,bg=blue"],
    &["set", "-g", "menu-selected-style", "fg=black,bg=yellow"],
    &["set", "-g", "menu-border-style", "fg=cyan,bg=blue"],
    &["set", "-g", "popup-style", "fg=white,bg=black"],
    &["set", "-g", "popup-border-style", "fg=magenta"],
    &["set", "-g", "display-panes-colour", "red"],
    &["set", "-g", "display-panes-active-colour", "yellow"],
];

/// Replaces CLIENT in `args` with the client's name.
fn with_client(args: &[&str], client: &str) -> Vec<String> {
    args.iter().map(|a| a.replace("CLIENT", client)).collect()
}

/// The CPU time process `pid` has used, in clock ticks, None when it
/// cannot be read (no /proc, or the process is gone).
fn cpu_ticks(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The fields after the name, which is in parentheses and may hold
    // spaces: the state, then utime and stime as the 12th and 13th.
    let fields: Vec<&str> = stat[stat.rfind(')')? + 2..].split(' ').collect();
    Some(fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?)
}

/// The inner server's process and its clients', which `settle` waits on.
fn inner_pids(inner: &TmuxTestHarness) -> Vec<u32> {
    let pids = inner
        .cmd()
        .args(["list-clients", "-F", "#{pid} #{client_pid}"])
        .run()
        .stdout_str();
    let mut pids: Vec<u32> = pids
        .split_whitespace()
        .filter_map(|p| p.parse().ok())
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// Waits until the outer pane's screen stays the same while the
/// processes `busy` (the inner server and clients) use no CPU, and
/// returns it. A server still working on a key leaves the screen as it
/// was, and under load (the address sanitizer in CI) a key can take
/// longer than the screen is watched.
fn settle(outer: &TmuxTestHarness, target: &str, busy: &[u32]) -> String {
    let capture = || {
        outer
            .cmd()
            .args(["capture-pane", "-pe", "-t", target])
            .run()
            .stdout_str()
    };
    let ticks = || busy.iter().map(|&pid| cpu_ticks(pid)).collect::<Vec<_>>();
    let start = Instant::now();
    let mut last = capture();
    let mut last_ticks = ticks();
    let mut same = 0;
    while same < 5 {
        std::thread::sleep(Duration::from_millis(40));
        let now = capture();
        let now_ticks = ticks();
        if now == last && now_ticks == last_ticks && !now.trim().is_empty() {
            same += 1;
        } else {
            same = 0;
            last = now;
            last_ticks = now_ticks;
        }
        assert!(start.elapsed() < T, "the screen does not settle:\n{last}");
    }
    last
}

/// Runs `case` with a server and client of `bin`.
pub(crate) fn outcome(bin: &Path, case: &Case<'_>) -> Outcome {
    let mut inner = TmuxTestHarness::with_bin(bin);
    inner
        .new_session()
        .args(["-n", "main", "-x", "40", "-y", "12", case.pane])
        .run()
        .assert_success();
    inner.wait_ready(T);
    for args in STYLES.iter().chain(case.setup) {
        inner.cmd().args(*args).run().assert_success();
    }
    let mut outer = TmuxTestHarness::with_bin(harness::reference_bin());
    let attach = format!(
        "env TERM=tmux-256color {} -S {} attach",
        bin.display(),
        inner.socket_path()
    );
    outer
        .new_session()
        .args([
            "-s", "one", "-x", "40", "-y", "12", &attach, ";", "set", "-g", "status", "off",
        ])
        .run()
        .assert_success();
    inner.wait_for("#{session_attached}", |v| v == "1", T);
    let client = inner
        .cmd()
        .args(["list-clients", "-F", "#{client_name}"])
        .run()
        .stdout_trimmed();
    settle(&outer, "one", &inner_pids(&inner));

    let mut opened: Vec<Child> = Vec::new();
    let mut second = false;
    let mut tried = Vec::new();
    for step in case.steps {
        match *step {
            Run(args) => {
                inner
                    .cmd()
                    .args(with_client(args, &client))
                    .run()
                    .assert_success();
            }
            Try(args) => {
                let r = inner.cmd().args(with_client(args, &client)).run();
                tried.push(format!(
                    "{} {:?}",
                    r.output.status.code().unwrap_or(-1),
                    r.stderr_str().trim_end()
                ));
            }
            Open(args) => {
                let child = Command::new(bin)
                    .args(["-S", inner.socket_path(), "-f/dev/null"])
                    .args(with_client(args, &client))
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("spawn");
                opened.push(child);
                // Let it open before the next step.
                std::thread::sleep(Duration::from_millis(300));
            }
            Keys(keys) => {
                for key in keys {
                    outer
                        .cmd()
                        // A key may start with - ("-NAME" typed in a prompt).
                        .args(["send-keys", "-t", "one", "--", key])
                        .run()
                        .assert_success();
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            Type(text) => {
                outer
                    .cmd()
                    .args(["send-keys", "-t", "one", "-l", text])
                    .run()
                    .assert_success();
                std::thread::sleep(Duration::from_millis(50));
            }
            Pause(ms) => std::thread::sleep(Duration::from_millis(ms)),
            Resize(x, y) => {
                outer
                    .cmd()
                    .args([
                        "resize-window",
                        "-t",
                        "one",
                        "-x",
                        &x.to_string(),
                        "-y",
                        &y.to_string(),
                    ])
                    .run()
                    .assert_success();
                std::thread::sleep(Duration::from_millis(200));
            }
            Second => {
                outer
                    .cmd()
                    .args([
                        "new-session",
                        "-d",
                        "-s",
                        "two",
                        "-x",
                        "40",
                        "-y",
                        "12",
                        &attach,
                    ])
                    .run()
                    .assert_success();
                inner.wait_for("#{session_attached}", |v| v == "2", T);
                second = true;
            }
        }
    }
    std::thread::sleep(Duration::from_millis(200));
    let busy = inner_pids(&inner);
    let screen = settle(&outer, "one", &busy);
    let second = if second {
        settle(&outer, "two", &busy)
            .lines()
            .map(str::to_string)
            .collect()
    } else {
        Vec::new()
    };
    let cursor = outer
        .cmd()
        .args([
            "display",
            "-p",
            "-t",
            "one",
            "#{cursor_x},#{cursor_y},#{cursor_flag},#{cursor_shape}",
        ])
        .run()
        .stdout_trimmed();
    let answer = if case.ask.is_empty() {
        String::new()
    } else {
        inner
            .cmd()
            .args(["display", "-p", case.ask])
            .run()
            .stdout_trimmed()
    };
    let status: Vec<Option<std::process::ExitStatus>> = opened
        .iter_mut()
        .map(|child| child.try_wait().ok().flatten())
        .collect();
    let finished = status.iter().map(Option::is_some).collect();
    let exits = status.iter().map(|s| s.and_then(|s| s.code())).collect();
    for mut child in opened {
        let _ = child.kill();
        let _ = child.wait();
    }
    inner.kill_server();
    outer.kill_server();
    Outcome {
        screen: screen.lines().map(str::to_string).collect(),
        second,
        cursor,
        answer,
        finished: if case.finished { finished } else { Vec::new() },
        exits: if case.finished { exits } else { Vec::new() },
        tried,
    }
}

/// Wants the same outcome from 3.8 and from this build, and returns it.
///
/// `TMUX_NET_SHOW=1` prints 3.8's screen and answer first.
pub(crate) fn like_3_8(case: Case<'_>) -> Outcome {
    let want = outcome(&harness::reference_bin(), &case);
    if std::env::var_os("TMUX_NET_SHOW").is_some() {
        eprintln!(
            "3.8:\n{}\nanswer {:?} tried {:?}",
            want.screen.join("\n"),
            want.answer,
            want.tried
        );
    }
    let got = outcome(&harness::server_bin(), &case);
    if want != got {
        let row = want
            .screen
            .iter()
            .zip(&got.screen)
            .position(|(a, b)| a != b);
        panic!(
            "differs{}\n3.8:\n{}\ncursor {} answer {:?} finished {:?} exits {:?} tried {:?}\nthis:\n{}\ncursor {} answer {:?} finished {:?} exits {:?} tried {:?}",
            row.map_or(String::new(), |r| format!(" in row {r}")),
            want.screen
                .join("\n")
                .escape_debug()
                .to_string()
                .replace("\\n", "\n"),
            want.cursor,
            want.answer,
            want.finished,
            want.exits,
            want.tried,
            got.screen
                .join("\n")
                .escape_debug()
                .to_string()
                .replace("\\n", "\n"),
            got.cursor,
            got.answer,
            got.finished,
            got.exits,
            got.tried,
        );
    }
    want
}

/// Steps followed by `more`.
pub(crate) fn steps<'a>(first: &[Step<'a>], more: &[Step<'a>]) -> Vec<Step<'a>> {
    first.iter().chain(more).copied().collect()
}

// Menus.

/// A menu with a title, keys, a separator and a disabled item, whose
/// items set @chosen.
const MENU: &[&str] = &[
    "display-menu",
    "-c",
    "CLIENT",
    "-x",
    "3",
    "-y",
    "9",
    "-T",
    "title",
    "first",
    "a",
    "set -g @chosen first",
    "second item",
    "b",
    "set -g @chosen second",
    "",
    "-disabled",
    "d",
    "set -g @chosen disabled",
    "#[fg=red]fourth",
    "f",
    "set -g @chosen fourth",
];

/// The same menu with the mouse (-M).
const MENU_MOUSE: &[&str] = &[
    "display-menu",
    "-M",
    "-c",
    "CLIENT",
    "-x",
    "3",
    "-y",
    "9",
    "-T",
    "title",
    "first",
    "a",
    "set -g @chosen first",
    "second item",
    "b",
    "set -g @chosen second",
    "",
    "-disabled",
    "d",
    "set -g @chosen disabled",
    "#[fg=red]fourth",
    "f",
    "set -g @chosen fourth",
];

/// A menu case: `more` steps after the menu opened, @chosen asked.
fn menu_like_3_8(more: &[Step<'_>]) -> Outcome {
    let all = steps(&[Open(MENU)], more);
    like_3_8(Case {
        steps: &all,
        ask: "#{@chosen}",
        ..PLAIN
    })
}

#[test]
fn a_menu_like_3_8() {
    menu_like_3_8(&[]);
}

#[test]
fn moving_in_a_menu_like_3_8() {
    menu_like_3_8(&[Keys(&["Down"])]);
    menu_like_3_8(&[Keys(&["Down", "Down", "Down"])]);
    menu_like_3_8(&[Keys(&["Up"])]);
    menu_like_3_8(&[Keys(&["j", "j", "k"])]);
    menu_like_3_8(&[Keys(&["End"])]);
    menu_like_3_8(&[Keys(&["G", "g"])]);
    menu_like_3_8(&[Keys(&["BTab"])]);
}

#[test]
fn choosing_in_a_menu_like_3_8() {
    let got = menu_like_3_8(&[Keys(&["Down", "Enter"])]);
    assert_eq!(got.answer, "second", "{got:?}");
    // The separator and the disabled item are stepped over.
    let got = menu_like_3_8(&[Keys(&["Down", "Down", "Enter"])]);
    assert_eq!(got.answer, "fourth", "{got:?}");
    menu_like_3_8(&[Keys(&["f"])]);
    menu_like_3_8(&[Keys(&["d"])]);
    menu_like_3_8(&[Keys(&["Enter"])]);
}

#[test]
fn closing_a_menu_like_3_8() {
    for key in ["q", "C-c", "C-g", "Escape"] {
        let got = menu_like_3_8(&[Keys(&[key]), Pause(700)]);
        assert!(!got.screen.join("\n").contains("title"), "{key}: {got:?}");
    }
}

#[test]
fn a_menu_with_the_mouse_like_3_8() {
    let mouse = |more: &[Step<'_>]| {
        let all = steps(&[Open(MENU_MOUSE)], more);
        like_3_8(Case {
            steps: &all,
            ask: "#{@chosen}",
            ..PLAIN
        })
    };
    // The title is on row 2 (from 0) and the items below it, from
    // column 3. SGR reports count from 1. A move with no button held
    // over the second item highlights it.
    mouse(&[Type("\x1b[<35;6;5M")]);
    // A press and release on the second item.
    let got = mouse(&[Type("\x1b[<0;6;5M"), Type("\x1b[<0;6;5m"), Pause(700)]);
    assert_eq!(got.answer, "second", "{got:?}");
    // A press on the separator and a release on it.
    mouse(&[Type("\x1b[<0;6;6M"), Type("\x1b[<0;6;6m"), Pause(700)]);
    // A release outside closes it.
    mouse(&[Type("\x1b[<0;30;2M"), Type("\x1b[<0;30;2m"), Pause(700)]);
}

/// A press on an item, a drag onto the separator and a release there:
/// the separator is chosen, which closes the menu and runs nothing. The
/// server read a command that a separator does not have here.
#[test]
fn releasing_on_a_separator_like_3_8() {
    let all = steps(
        &[Open(MENU_MOUSE)],
        &[
            Type("\x1b[<0;6;5M"),
            Type("\x1b[<32;6;6M"),
            Type("\x1b[<0;6;6m"),
            Pause(700),
        ],
    );
    let got = like_3_8(Case {
        steps: &all,
        ask: "#{@chosen}",
        ..PLAIN
    });
    assert_eq!(got.answer, "", "{got:?}");
    assert!(
        got.screen.iter().all(|l| !l.contains("title")),
        "the menu closed: {got:?}"
    );
}

/// -O: the menu stays open when the mouse is released outside it or on
/// a separator, and a press outside closes it.
#[test]
fn a_menu_that_stays_open_like_3_8() {
    let stay = |more: &[Step<'_>]| {
        let menu: Vec<&str> = ["display-menu", "-O"]
            .into_iter()
            .chain(MENU_MOUSE[1..].iter().copied())
            .collect();
        let all = steps(&[Open(&menu)], more);
        like_3_8(Case {
            steps: &all,
            ask: "#{@chosen}",
            ..PLAIN
        })
    };
    stay(&[Type("\x1b[<0;6;6M"), Type("\x1b[<0;6;6m"), Pause(700)]);
    stay(&[Type("\x1b[<32;30;2M"), Type("\x1b[<0;30;2m"), Pause(700)]);
    stay(&[Type("\x1b[<0;30;2M"), Pause(700)]);
    // A press with nothing highlighted closes it, after a move over an
    // item it chooses that item.
    stay(&[Type("\x1b[<0;6;5M"), Pause(700)]);
    let got = stay(&[Type("\x1b[<35;6;5M"), Type("\x1b[<0;6;5M"), Pause(700)]);
    assert_eq!(got.answer, "second", "{got:?}");
}

/// The pane's menu opened with the mouse nearer the top than half the
/// menu's height. The server panicked on a subtraction there.
#[test]
fn the_menu_of_a_pane_near_the_top() {
    let got = outcome(
        &harness::server_bin(),
        &Case {
            setup: &[&["set", "-g", "mouse", "on"]],
            steps: &[
                Resize(80, 24),
                Type("\x1b[<2;10;2M"),
                Type("\x1b[<2;10;2m"),
                Pause(300),
            ],
            ask: "#{session_name}",
            ..PLAIN
        },
    );
    assert_eq!(got.answer, "0", "{got:?}");
}

/// The default binding of the third button in a pane opens the pane's
/// menu where the mouse is.
#[test]
fn the_menu_of_a_pane_like_3_8() {
    like_3_8(Case {
        setup: &[&["set", "-g", "mouse", "on"]],
        steps: &[
            Resize(80, 24),
            Type("\x1b[<2;10;5M"),
            Type("\x1b[<2;10;5m"),
            Pause(700),
        ],
        ..PLAIN
    });
}

#[test]
fn border_lines_of_a_menu_like_3_8() {
    for lines in [
        "single", "double", "heavy", "simple", "rounded", "padded", "none",
    ] {
        let menu = [
            "display-menu",
            "-b",
            lines,
            "-c",
            "CLIENT",
            "-x",
            "3",
            "-y",
            "9",
            "-T",
            "title",
            "first",
            "a",
            "",
            "",
            "second",
            "b",
            "",
        ];
        like_3_8(Case {
            steps: &[Open(&menu), Keys(&["Down"])],
            ..PLAIN
        });
    }
}

#[test]
fn styles_of_a_menu_like_3_8() {
    let menu = [
        "display-menu",
        "-s",
        "fg=red,bg=white",
        "-S",
        "fg=green,bg=white",
        "-H",
        "fg=white,bg=red",
        "-c",
        "CLIENT",
        "-x",
        "3",
        "-y",
        "9",
        "-T",
        "#[fg=yellow]title",
        "first",
        "a",
        "",
        "second",
        "b",
        "",
    ];
    like_3_8(Case {
        steps: &[Open(&menu), Keys(&["Down"])],
        ..PLAIN
    });
}

/// The menu options keep their attributes in 3.8, where 3.5a dropped
/// them.
#[test]
fn attributes_in_the_menu_styles_like_3_8() {
    let o = like_3_8(Case {
        setup: &[
            &["set", "-g", "menu-style", "fg=red,bg=white,bold"],
            &[
                "set",
                "-g",
                "menu-selected-style",
                "fg=white,bg=red,underscore",
            ],
            &[
                "set",
                "-g",
                "menu-border-style",
                "fg=green,bg=white,italics",
            ],
        ],
        steps: &[Open(MENU), Keys(&["Down"])],
        ..PLAIN
    });
    // The setup took: something is bold.
    assert!(o.screen.iter().any(|l| l.contains(";1m")), "{:?}", o.screen);
}

#[test]
fn a_menu_at_the_edges_like_3_8() {
    for (x, y) in [("35", "12"), ("0", "0"), ("100", "100")] {
        let menu = [
            "display-menu",
            "-c",
            "CLIENT",
            "-x",
            x,
            "-y",
            y,
            "-T",
            "title",
            "first",
            "a",
            "",
            "second",
            "b",
            "",
        ];
        like_3_8(Case {
            steps: &[Open(&menu)],
            ..PLAIN
        });
    }
}

/// Separators next to each other are one (3.8).
#[test]
fn repeated_separators_in_a_menu_like_3_8() {
    let menu = [
        "display-menu",
        "-c",
        "CLIENT",
        "-x",
        "3",
        "-y",
        "9",
        "",
        "first",
        "a",
        "",
        "",
        "",
        "",
        "second",
        "b",
        "",
        "",
    ];
    like_3_8(Case {
        steps: &[Open(&menu)],
        ..PLAIN
    });
}

#[test]
fn a_long_item_in_a_menu_like_3_8() {
    let menu = [
        "display-menu",
        "-c",
        "CLIENT",
        "-x",
        "0",
        "-y",
        "9",
        "an item with a name much too long for the forty columns",
        "a",
        "",
        "short",
        "b",
        "",
    ];
    like_3_8(Case {
        steps: &[Open(&menu)],
        ..PLAIN
    });
}

/// -C picks the item the menu starts at. It applies only without the
/// mouse.
#[test]
fn a_starting_choice_like_3_8() {
    for choice in ["0", "1", "3", "9"] {
        let menu: Vec<&str> = ["display-menu", "-C", choice]
            .into_iter()
            .chain(MENU[1..].iter().copied())
            .collect();
        like_3_8(Case {
            steps: &[Open(&menu)],
            ..PLAIN
        });
    }
}

/// Twelve items, for the page keys.
const LONG_MENU: &[&str] = &[
    "display-menu",
    "-c",
    "CLIENT",
    "-x",
    "3",
    "-y",
    "0",
    "one",
    "",
    "",
    "two",
    "",
    "",
    "three",
    "",
    "",
    "-four",
    "",
    "",
    "five",
    "",
    "",
    "",
    "six",
    "",
    "",
    "seven",
    "",
    "",
    "eight",
    "",
    "",
    "nine",
    "",
    "",
    "-ten",
    "",
    "",
    "",
];

#[test]
fn pages_of_a_menu_like_3_8() {
    let long = |keys: &[&str]| {
        like_3_8(Case {
            steps: &[Resize(40, 20), Open(LONG_MENU), Keys(keys)],
            ..PLAIN
        })
    };
    long(&["NPage"]);
    long(&["NPage", "NPage"]);
    long(&["End", "PPage"]);
    long(&["End", "C-b"]);
    long(&["Down", "PPage"]);
}

/// A menu with every item disabled: moving must find nothing and stop.
/// Home, End and the page down key walked off the list here and the
/// server panicked.
#[test]
fn a_menu_without_an_item_to_choose_like_3_8() {
    let menu = [
        "display-menu",
        "-c",
        "CLIENT",
        "-x",
        "3",
        "-y",
        "9",
        // The first item starts with a minus, so the flags end first.
        "--",
        "-one",
        "",
        "",
        "",
        "-two",
        "",
        "",
    ];
    for key in ["Down", "Up", "Home", "End", "NPage", "PPage", "Enter"] {
        like_3_8(Case {
            steps: &[Open(&menu), Keys(&[key])],
            ..PLAIN
        });
    }
}

#[test]
fn a_menu_larger_than_the_client_like_3_8() {
    like_3_8(Case {
        steps: &[Open(LONG_MENU)],
        ..PLAIN
    });
}

#[test]
fn a_menu_while_the_client_shrinks_like_3_8() {
    like_3_8(Case {
        steps: &[Open(MENU), Resize(20, 8)],
        ..PLAIN
    });
}

/// display-menu returns at once in 3.8, the menu stays with the window.
#[test]
fn display_menu_returns_at_once_like_3_8() {
    like_3_8(Case {
        steps: &[Open(MENU)],
        finished: true,
        ..PLAIN
    });
}

/// Two clients on one window: both show the window's menu (3.8), and a
/// key typed at one moves the choice on both.
#[test]
fn a_menu_on_two_clients_like_3_8() {
    let o = like_3_8(Case {
        steps: &[Open(MENU), Second, Keys(&["Down"])],
        ..PLAIN
    });
    assert!(
        o.second.iter().any(|l| l.contains("title")),
        "{:?}",
        o.second
    );
    assert_eq!(o.screen, o.second);
}

/// -x L and -y L (3.8) place a menu where the window's last menu was,
/// with the bottom given as for any -y.
#[test]
fn a_menu_at_the_last_place_like_3_8() {
    const AGAIN: &[&str] = &[
        "display-menu",
        "-c",
        "CLIENT",
        "-x",
        "L",
        "-y",
        "L",
        "again",
        "a",
        "",
    ];
    let o = like_3_8(Case {
        steps: &[
            Open(MENU),
            Pause(200),
            Keys(&["Escape"]),
            Pause(700),
            Open(AGAIN),
        ],
        ..PLAIN
    });
    // The first menu is gone and the second starts at its column.
    assert!(
        !o.screen.iter().any(|l| l.contains("first")),
        "{:?}",
        o.screen
    );
    let row = o
        .screen
        .iter()
        .find(|l| l.contains("again"))
        .expect("the second menu");
    let mut plain = String::new();
    let mut chars = row.chars();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            chars.by_ref().find(|&c| c == 'm');
        } else {
            plain.push(ch);
        }
    }
    assert_eq!(plain.find('│'), Some(3), "{plain:?}");
}

/// A menu belongs to its window in 3.8: the client does not show it
/// on another window. The other window prints something, or the screen
/// is empty and never counts as settled.
#[test]
fn a_menu_in_a_second_window_like_3_8() {
    like_3_8(Case {
        steps: &[
            Open(MENU),
            Run(&[
                "new-window",
                "-d",
                "printf 'second window'; exec sleep 1000",
            ]),
            Run(&["select-window", "-t", ":1"]),
        ],
        ..PLAIN
    });
}

// Popups.

const POPUP: &[&str] = &[
    "display-popup",
    "-c",
    "CLIENT",
    "-x",
    "4",
    "-y",
    "9",
    "-w",
    "24",
    "-h",
    "6",
    "printf 'in the popup'; exec sleep 1000",
];

#[test]
fn a_popup_like_3_8() {
    like_3_8(Case {
        steps: &[Open(POPUP)],
        ..PLAIN
    });
}

#[test]
fn border_lines_of_a_popup_like_3_8() {
    for lines in [
        "single", "double", "heavy", "simple", "rounded", "padded", "none",
    ] {
        let popup = [
            "display-popup",
            "-b",
            lines,
            "-T",
            "title",
            "-c",
            "CLIENT",
            "-x",
            "4",
            "-y",
            "9",
            "-w",
            "24",
            "-h",
            "6",
            "printf 'in the popup'; exec sleep 1000",
        ];
        like_3_8(Case {
            steps: &[Open(&popup)],
            ..PLAIN
        });
    }
}

#[test]
fn a_popup_without_a_border_like_3_8() {
    let popup = [
        "display-popup",
        "-B",
        "-c",
        "CLIENT",
        "-x",
        "4",
        "-y",
        "9",
        "-w",
        "24",
        "-h",
        "6",
        "printf 'in the popup'; exec sleep 1000",
    ];
    like_3_8(Case {
        steps: &[Open(&popup)],
        ..PLAIN
    });
}

#[test]
fn styles_of_a_popup_like_3_8() {
    let popup = [
        "display-popup",
        "-s",
        "fg=red,bg=white",
        "-S",
        "fg=green,bg=yellow",
        "-c",
        "CLIENT",
        "-x",
        "4",
        "-y",
        "9",
        "-w",
        "24",
        "-h",
        "6",
        "printf 'in the popup'; exec sleep 1000",
    ];
    like_3_8(Case {
        steps: &[Open(&popup)],
        ..PLAIN
    });
}

#[test]
fn a_popup_in_the_middle_and_at_the_edges_like_3_8() {
    for (x, y, w, h) in [
        ("C", "C", "20", "5"),
        ("30", "12", "20", "5"),
        ("0", "0", "100%", "50%"),
        ("C", "C", "50%", "50%"),
    ] {
        let popup = [
            "display-popup",
            "-c",
            "CLIENT",
            "-x",
            x,
            "-y",
            y,
            "-w",
            w,
            "-h",
            h,
            "printf 'in the popup'; exec sleep 1000",
        ];
        like_3_8(Case {
            steps: &[Open(&popup)],
            ..PLAIN
        });
    }
}

/// A popup's program gets the keys typed at the client.
#[test]
fn keys_into_a_popup_like_3_8() {
    let popup = [
        "display-popup",
        "-c",
        "CLIENT",
        "-x",
        "4",
        "-y",
        "9",
        "-w",
        "24",
        "-h",
        "6",
        "exec cat",
    ];
    like_3_8(Case {
        steps: &[Open(&popup), Keys(&["a", "b", "Enter", "c"])],
        ..PLAIN
    });
}

#[test]
fn closing_a_popup_like_3_8() {
    for key in ["Escape", "C-c"] {
        let got = like_3_8(Case {
            steps: &[Open(POPUP), Keys(&[key]), Pause(700)],
            finished: true,
            ..PLAIN
        });
        assert!(!got.screen.join("\n").contains("in the popup"), "{got:?}");
    }
    like_3_8(Case {
        steps: &[Open(POPUP), Run(&["display-popup", "-C", "-c", "CLIENT"])],
        finished: true,
        ..PLAIN
    });
}

/// -E closes a popup when its program exits, -EE only when it exits
/// with 0.
#[test]
fn a_popup_that_closes_when_its_program_exits_like_3_8() {
    for (flag, code) in [("-E", "0"), ("-E", "1"), ("-EE", "0"), ("-EE", "1")] {
        let command = format!("printf done; sleep 0.3; exit {code}");
        let popup = [
            "display-popup",
            flag,
            "-c",
            "CLIENT",
            "-w",
            "20",
            "-h",
            "5",
            &command,
        ];
        let o = like_3_8(Case {
            steps: &[Open(&popup), Pause(600)],
            finished: true,
            ..PLAIN
        });
        // The command waits for the popup and exits with its status.
        let want = match (flag, code) {
            ("-EE", "1") => None,
            (_, code) => Some(code.parse().unwrap()),
        };
        assert_eq!(o.exits, [want], "{flag} {code}");
    }
}

/// A popup's program that has exited: a key closes the popup with -k
/// (3.8), Escape always.
#[test]
fn a_finished_popup_and_a_key_like_3_8() {
    let popup = [
        "display-popup",
        "-c",
        "CLIENT",
        "-w",
        "20",
        "-h",
        "5",
        "printf done",
    ];
    like_3_8(Case {
        steps: &[Open(&popup), Pause(300), Keys(&["a"])],
        finished: true,
        ..PLAIN
    });
}

/// -k: any key closes the popup once its program has exited. Without
/// -k a key other than Escape and C-c leaves it open.
#[test]
fn display_popup_k_like_3_8() {
    let popup = [
        "display-popup",
        "-k",
        "-c",
        "CLIENT",
        "-w",
        "20",
        "-h",
        "5",
        "printf done",
    ];
    let o = like_3_8(Case {
        steps: &[Open(&popup), Pause(300), Keys(&["a"])],
        finished: true,
        ..PLAIN
    });
    assert_eq!(o.finished, [true]);
    let without: Vec<&str> = popup.iter().copied().filter(|&a| a != "-k").collect();
    let o = like_3_8(Case {
        steps: &[Open(&without), Pause(300), Keys(&["a"])],
        finished: true,
        ..PLAIN
    });
    assert_eq!(o.finished, [false]);
}

/// display-popup while a popup is open changes that popup (3.8): the
/// title (cleared without -T), the border lines, the styles and the
/// flags. It returns at once.
#[test]
fn display_popup_on_an_open_popup_like_3_8() {
    let change = |args: &'static [&'static str]| {
        like_3_8(Case {
            steps: &[Open(POPUP), Run(args)],
            ..PLAIN
        })
    };
    let o = change(&[
        "display-popup",
        "-c",
        "CLIENT",
        "-T",
        "changed",
        "-b",
        "double",
    ]);
    assert!(
        o.screen
            .iter()
            .any(|l| l.contains("changed") && l.contains('═')),
        "{:?}",
        o.screen
    );
    // The border goes, the program gets the whole popup.
    let o = change(&["display-popup", "-c", "CLIENT", "-B"]);
    assert!(!o.screen.iter().any(|l| l.contains('│')), "{:?}", o.screen);
    change(&[
        "display-popup",
        "-c",
        "CLIENT",
        "-s",
        "bg=green",
        "-S",
        "fg=red",
    ]);
    // -E on an open popup whose program then exits closes it.
    let popup: Vec<&str> = POPUP[..POPUP.len() - 1]
        .iter()
        .copied()
        .chain(["sleep 1"])
        .collect();
    let o = like_3_8(Case {
        steps: &[
            Open(&popup),
            Run(&["display-popup", "-c", "CLIENT", "-E"]),
            Pause(1500),
        ],
        finished: true,
        ..PLAIN
    });
    assert_eq!(o.finished, [true]);
}

#[test]
fn a_popup_while_the_client_shrinks_like_3_8() {
    like_3_8(Case {
        steps: &[Open(POPUP), Resize(20, 8)],
        ..PLAIN
    });
    like_3_8(Case {
        steps: &[Open(POPUP), Resize(20, 8), Resize(40, 12)],
        ..PLAIN
    });
}

/// The third button on a popup's top or left border, and outside it:
/// 3.8 has no popup menu any more, so nothing opens.
#[test]
fn the_third_button_on_a_popup_like_3_8() {
    let mouse = &[&["set", "-g", "mouse", "on"][..]];
    // Only the press: a menu that opened would close again on the
    // release, which is on its border.
    for at in ["\x1b[<2;10;4M", "\x1b[<2;5;6M", "\x1b[<2;40;2M"] {
        let got = like_3_8(Case {
            setup: mouse,
            steps: &[Open(POPUP), Type(at), Pause(700)],
            ..PLAIN
        });
        assert!(got.screen.iter().all(|l| !l.contains("Close")), "{got:?}");
    }
}

/// A popup is moved by its border with the first button, and made
/// larger by its corner with the third.
#[test]
fn dragging_a_popup_like_3_8() {
    let mouse = &[&["set", "-g", "mouse", "on"][..]];
    // The popup's top border is row 3 (from 0), its left border column
    // 4, SGR reports count from 1. A drag starts when the first motion
    // with the button held is on the border.
    like_3_8(Case {
        setup: mouse,
        steps: &[
            Open(POPUP),
            Type("\x1b[<0;10;4M"),
            Type("\x1b[<32;10;4M"),
            Type("\x1b[<32;14;6M"),
            Type("\x1b[<32;16;7M"),
            Type("\x1b[<0;16;7m"),
            Pause(700),
        ],
        ..PLAIN
    });
    like_3_8(Case {
        setup: mouse,
        steps: &[
            Open(POPUP),
            Type("\x1b[<2;28;9M"),
            Type("\x1b[<34;28;9M"),
            Type("\x1b[<34;32;10M"),
            Type("\x1b[<34;34;11M"),
            Type("\x1b[<2;34;11m"),
            Pause(700),
        ],
        ..PLAIN
    });
}

/// A drag that started inside the popup does not move it when it
/// reaches the border (3.8): only a button pressed on the border or
/// with the meta key starts one.
#[test]
fn a_drag_from_inside_onto_the_border_like_3_8() {
    let o = like_3_8(Case {
        setup: &[&["set", "-g", "mouse", "on"]],
        steps: &[
            Open(POPUP),
            Type("\x1b[<0;11;6M"),
            Type("\x1b[<32;11;5M"),
            Type("\x1b[<32;11;4M"),
            Type("\x1b[<32;16;8M"),
            Type("\x1b[<0;16;8m"),
            Pause(700),
        ],
        ..PLAIN
    });
    // The popup's top border is still on row 3.
    assert!(
        o.screen[3].contains('╭') || o.screen[3].contains('┌'),
        "{:?}",
        o.screen
    );
}

/// The drag above, with a program in the popup that asks for the
/// mouse: the motion that reaches the border goes to the program, with
/// a place before its screen that wraps in C (SGR reports it as 0, the
/// old form as a space). The server crashed on it.
#[test]
fn a_drag_onto_the_border_to_a_program_like_3_8() {
    for modes in ["\\033[?1002h\\033[?1006h", "\\033[?1002h"] {
        let program = format!("printf '{modes}'; stty -icanon -echo; exec cat -v");
        let popup: Vec<&str> = POPUP[..POPUP.len() - 1]
            .iter()
            .copied()
            .chain([program.as_str()])
            .collect();
        let o = like_3_8(Case {
            setup: &[&["set", "-g", "mouse", "on"]],
            steps: &[
                Open(&popup),
                Pause(300),
                Type("\x1b[<0;11;6M"),
                Type("\x1b[<32;8;6M"),
                Type("\x1b[<32;5;6M"),
                Type("\x1b[<0;5;6m"),
                Pause(700),
            ],
            ..PLAIN
        });
        // The program got the motions: cat -v shows their escapes, and
        // in SGR the one on the border at column 0.
        assert!(o.screen.iter().any(|l| l.contains("^[[")), "{:?}", o.screen);
        if modes.contains("1006") {
            assert!(
                o.screen.iter().any(|l| l.contains("<32;0;2M")),
                "{:?}",
                o.screen
            );
        }
    }
}

/// The popup's styles are looked at again at every draw (3.8): an
/// option changed while it is open shows at the next redraw.
#[test]
fn a_popup_style_changed_while_open_like_3_8() {
    let o = like_3_8(Case {
        steps: &[
            Open(POPUP),
            Run(&["set", "-g", "popup-style", "fg=red,bg=green"]),
            Run(&["set", "-g", "popup-border-style", "fg=yellow"]),
            Run(&["refresh-client", "-t", "CLIENT"]),
        ],
        ..PLAIN
    });
    assert!(o.screen.iter().any(|l| l.contains("42m")), "{:?}", o.screen);
}

/// The program in a popup starts with the cursor style of the global
/// window options (3.8).
#[test]
fn the_cursor_style_in_a_popup_like_3_8() {
    let o = like_3_8(Case {
        setup: &[&["set", "-g", "cursor-style", "bar"]],
        steps: &[Open(POPUP)],
        ..PLAIN
    });
    assert!(o.cursor.ends_with("bar"), "{}", o.cursor);
}

/// The active pane loses focus while a popup is open and gets it back
/// when it closes (3.8).
#[test]
fn focus_while_a_popup_is_open_like_3_8() {
    let setup: &[&[&str]] = &[
        &["set", "-g", "focus-events", "on"],
        &["set-hook", "-g", "pane-focus-out", "set -ga @focus out"],
        &["set-hook", "-g", "pane-focus-in", "set -ga @focus in"],
    ];
    let o = like_3_8(Case {
        setup,
        steps: &[Open(POPUP), Pause(300)],
        ask: "#{@focus}",
        ..PLAIN
    });
    assert!(o.answer.ends_with("out"), "{:?}", o.answer);
    let o = like_3_8(Case {
        setup,
        steps: &[Open(POPUP), Pause(300), Keys(&["Escape"]), Pause(700)],
        ask: "#{@focus}",
        ..PLAIN
    });
    assert!(o.answer.ends_with("outin"), "{:?}", o.answer);
}

/// OSC 52 from a popup's program sets the clipboard of the popup's
/// client and adds a paste buffer (3.8). The buffer is pasted into the
/// pane, whose terminal echoes it.
#[test]
fn the_clipboard_from_a_popup_like_3_8() {
    let popup: Vec<&str> = POPUP[..POPUP.len() - 1]
        .iter()
        .copied()
        .chain(["printf '\\033]52;c;aGVsbG8=\\007'; exec sleep 1000"])
        .collect();
    let o = like_3_8(Case {
        setup: &[&["set", "-s", "set-clipboard", "on"]],
        steps: &[
            Open(&popup),
            Pause(300),
            Keys(&["Escape"]),
            Pause(700),
            Run(&["paste-buffer"]),
            Pause(300),
        ],
        ..PLAIN
    });
    assert!(o.screen[0].contains("hello"), "{:?}", o.screen);
}

/// A hyperlink printed in a popup reaches the terminal (3.8 draws the
/// popup with its screen's links).
#[test]
fn a_hyperlink_in_a_popup_like_3_8() {
    let popup: Vec<&str> = POPUP[..POPUP.len() - 1]
        .iter()
        .copied()
        .chain([
            "printf '\\033]8;;http://example.com/\\033\\\\link\\033]8;;\\033\\\\'; exec sleep 1000",
        ])
        .collect();
    let o = like_3_8(Case {
        // The redraw draws the popup from the copy.
        steps: &[
            Open(&popup),
            Pause(300),
            Run(&["refresh-client", "-t", "CLIENT"]),
            Pause(300),
        ],
        ..PLAIN
    });
    assert!(
        o.screen.iter().any(|l| l.contains("example.com")),
        "{:?}",
        o.screen
    );
}

/// A pane that prints under a popup is drawn around it.
#[test]
fn a_pane_under_a_popup_like_3_8() {
    like_3_8(Case {
        pane: "printf 'the pane'; sleep 1; printf '\\033[H\\033[2Jline one\\nline two\\nline three'; exec sleep 1000",
        steps: &[Open(POPUP), Pause(1500)],
        ..PLAIN
    });
}

// display-panes is a mode in 3.8 (window-panes.c), not an overlay. Its
// cases are in tests/display_panes.rs, on this net's Case.

// display-menu and display-popup as commands (run 51): placement in
// every form, errors, formats in the arguments, hooks.

/// Two panes side by side and a status line at the bottom, drawn the
/// same on both servers.
const SPLIT_WITH_STATUS: &[&[&str]] = &[
    &[
        "split-window",
        "-h",
        "-t",
        "main",
        "printf 'right'; exec sleep 1000",
    ],
    &["set", "-g", "status", "on"],
    &["set", "-g", "status-style", "fg=black,bg=green"],
    &["set", "-g", "status-left", "[s]"],
    &["set", "-g", "status-right", ""],
];

/// The -x and -y forms of display-popup and display-menu, letters,
/// numbers and the popup_* formats, on a pane with a neighbour.
const PLACES: &[(&str, &str)] = &[
    ("C", "C"),
    ("R", "P"),
    ("P", "S"),
    ("W", "W"),
    ("M", "M"),
    ("0", "0"),
    ("15", "3"),
    ("#{popup_pane_right}", "#{popup_pane_top}"),
    ("#{popup_pane_left}", "#{popup_pane_bottom}"),
    ("#{popup_centre_x}", "#{popup_centre_y}"),
    ("#{popup_window_status_line_x}", "#{popup_status_line_y}"),
    ("#{e|-:#{popup_width},3}", "#{popup_window_status_line_y}"),
    ("#{popup_mouse_x}", "#{popup_mouse_y}"),
    ("#{popup_last_x}", "#{popup_last_y}"),
    ("99", "99"),
    ("-5", "-5"),
];

fn popup_at(target: &str, places: &[(&str, &str)]) {
    for &(x, y) in places {
        let popup = [
            "display-popup",
            "-c",
            "CLIENT",
            "-t",
            target,
            "-x",
            x,
            "-y",
            y,
            "-w",
            "12",
            "-h",
            "4",
            "printf in; exec sleep 1000",
        ];
        like_3_8(Case {
            setup: SPLIT_WITH_STATUS,
            steps: &[Open(&popup)],
            ..PLAIN
        });
    }
}

fn menu_at(target: &str, places: &[(&str, &str)]) {
    for &(x, y) in places {
        let menu = [
            "display-menu",
            "-c",
            "CLIENT",
            "-t",
            target,
            "-x",
            x,
            "-y",
            y,
            "one",
            "a",
            "set -g @chosen one",
            "two",
            "b",
            "set -g @chosen two",
        ];
        like_3_8(Case {
            setup: SPLIT_WITH_STATUS,
            steps: &[Run(&menu)],
            ..PLAIN
        });
    }
}

#[test]
fn places_of_a_popup_like_3_8() {
    popup_at("main.0", &PLACES[..8]);
}

#[test]
fn more_places_of_a_popup_like_3_8() {
    popup_at("main.1", &PLACES[8..]);
}

#[test]
fn places_of_a_menu_like_3_8() {
    menu_at("main.1", &PLACES[..8]);
}

#[test]
fn more_places_of_a_menu_like_3_8() {
    menu_at("main.0", &PLACES[8..]);
}

/// The errors of both commands, and what fails quietly: a menu of
/// separators only, a bad -b of a menu that does not open.
#[test]
fn errors_of_display_menu_and_display_popup_like_3_8() {
    let o = like_3_8(Case {
        steps: &[
            Try(&[
                "display-menu",
                "-c",
                "CLIENT",
                "-C",
                "x",
                "one",
                "a",
                "set -g @x 1",
            ]),
            Try(&[
                "display-menu",
                "-c",
                "CLIENT",
                "-C",
                "99999999999",
                "one",
                "a",
                "set -g @x 1",
            ]),
            Try(&["display-menu", "-c", "CLIENT", "one", "a"]),
            Try(&["display-menu", "-c", "CLIENT", "one"]),
            Try(&[
                "display-menu",
                "-c",
                "CLIENT",
                "-b",
                "bogus",
                "one",
                "a",
                "set -g @x 1",
            ]),
            Try(&["display-menu", "-c", "CLIENT", "-b", "bogus", ""]),
            Try(&[
                "display-menu",
                "-c",
                "CLIENT",
                "-t",
                "%99",
                "one",
                "a",
                "set -g @x 1",
            ]),
            Try(&[
                "display-menu",
                "-c",
                "nosuchclient",
                "one",
                "a",
                "set -g @x 1",
            ]),
            Try(&["display-popup", "-c", "CLIENT", "-w", "0", "printf x"]),
            Try(&["display-popup", "-c", "CLIENT", "-w", "abc", "printf x"]),
            Try(&["display-popup", "-c", "CLIENT", "-w", "41", "printf x"]),
            Try(&["display-popup", "-c", "CLIENT", "-h", "0", "printf x"]),
            Try(&["display-popup", "-c", "CLIENT", "-h", "200%", "printf x"]),
            Try(&["display-popup", "-c", "CLIENT", "-b", "bogus", "printf x"]),
            Try(&["display-popup", "-c", "CLIENT", "-C"]),
            Try(&["display-popup", "-c", "nosuchclient", "printf x"]),
        ],
        ..PLAIN
    });
    assert!(
        o.tried[0].starts_with("1 \"starting choice"),
        "{:?}",
        o.tried
    );
}

/// A menu whose -C is "-" opens without a choice, and one whose -C is
/// past its items.
#[test]
fn starting_choices_out_of_range_like_3_8() {
    for choice in ["-", "5"] {
        like_3_8(Case {
            steps: &[Run(&[
                "display-menu",
                "-c",
                "CLIENT",
                "-C",
                choice,
                "-x",
                "3",
                "-y",
                "8",
                "one",
                "a",
                "set -g @x 1",
                "two",
                "b",
                "set -g @x 2",
            ])],
            ..PLAIN
        });
    }
}

/// -d and -e of a popup, and -T and -d expanded as formats.
#[test]
fn popup_directory_environment_and_title_like_3_8() {
    let o = like_3_8(Case {
        steps: &[Open(&[
            "display-popup",
            "-c",
            "CLIENT",
            "-d",
            "#{?#{==:#{window_name},main},/tmp,/x}",
            "-e",
            "X=one",
            "-e",
            "Y=two",
            "-T",
            "#{session_name}:#{window_index}",
            "-w",
            "30",
            "-h",
            "5",
            "printf '%s %s %s' \"$PWD\" \"$X\" \"$Y\"; exec sleep 1000",
        ])],
        ..PLAIN
    });
    assert!(
        o.screen.iter().any(|l| l.contains("/tmp one two")),
        "{:?}",
        o.screen
    );
}

/// Without a command a popup runs default-command, and a popup changed
/// by a second display-popup with -N does not change, -N opens none.
#[test]
fn popup_default_command_and_n_like_3_8() {
    like_3_8(Case {
        setup: &[&[
            "set",
            "-g",
            "default-command",
            "printf dflt; exec sleep 1000",
        ]],
        steps: &[
            Open(&["display-popup", "-c", "CLIENT", "-w", "20", "-h", "5"]),
            Open(&[
                "display-popup",
                "-N",
                "-T",
                "new",
                "-c",
                "CLIENT",
                "printf second",
            ]),
        ],
        ..PLAIN
    });
}

/// A failed display-menu, and the exit status of the command that
/// opened a popup with -E (3.8 has no after hooks for either command).
#[test]
fn exit_status_of_menus_and_popups_like_3_8() {
    let o = like_3_8(Case {
        steps: &[
            Try(&["display-menu", "-c", "CLIENT", "one", "a", "set -g @x 1"]),
            Keys(&["Escape"]),
            Pause(700),
            Try(&["display-menu", "-c", "CLIENT", "one", "a"]),
            Open(&[
                "display-popup",
                "-E",
                "-c",
                "CLIENT",
                "-w",
                "20",
                "-h",
                "5",
                "exit 3",
            ]),
            Pause(500),
        ],
        finished: true,
        ..PLAIN
    });
    assert_eq!(o.exits, [Some(3)]);
    assert_eq!(o.tried[0], "0 \"\"");
}
