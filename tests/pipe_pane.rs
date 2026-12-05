//! The net for pipe-pane (run 44): a case starts a server with a session
//! `main` whose pane runs a program (cat unless the case says), runs its
//! steps and then looks at the server and at the files the pipes wrote.
//! `like_3_8` runs the case on 3.8 and on this build and wants the same
//! outcome: each step's result, the pane's text, the formats asked and
//! every file in the case's directory with its contents. `@DIR@` in a
//! step is that directory.

use std::path::Path;
use std::time::Duration;

use super::harness::{self, TmuxTestHarness};

const T: Duration = Duration::from_secs(5);

fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

#[derive(Clone, Copy)]
enum Step<'a> {
    /// A command, its status, output and error kept.
    Run(&'a [&'a str]),
    /// A command whose result is not kept (send-keys and the like).
    Quiet(&'a [&'a str]),
    Pause(u64),
}

struct Case<'a> {
    /// The pane's program.
    program: &'a str,
    /// Commands run before the pane's program starts mattering (options).
    setup: &'a [&'a [&'a str]],
    steps: &'a [Step<'a>],
    ask: &'a [&'a str],
}

impl Default for Case<'_> {
    fn default() -> Self {
        Case {
            program: "exec cat",
            setup: &[],
            steps: &[],
            ask: &[],
        }
    }
}

/// Runs `case` on a server of `bin`.
fn outcome(bin: &Path, case: &Case<'_>) -> Vec<String> {
    let dir = tempfile::tempdir().expect("a directory");
    let dir_text = dir.path().display().to_string();
    let fill = |arg: &str| arg.replace("@DIR@", &dir_text);

    let mut h = TmuxTestHarness::with_bin(bin);
    h.new_session()
        .args(["-s", "main", "-x", "80", "-y", "24", "-d", "sleep 1000"])
        .run()
        .assert_success();
    h.wait_ready(T);
    for args in case.setup {
        h.cmd().args(*args).run().assert_success();
    }
    h.cmd()
        .args(["respawn-pane", "-k", "-t", "main:0.0", case.program])
        .run()
        .assert_success();
    pause(300);

    let mut seen = Vec::new();
    for step in case.steps {
        match *step {
            Step::Run(args) | Step::Quiet(args) => {
                let args: Vec<String> = args.iter().map(|a| fill(a)).collect();
                let r = h.cmd().args(&args).run();
                if let Step::Run(_) = step {
                    seen.push(
                        format!(
                            "{} [{}] [{}]",
                            if r.success() { "ok" } else { "failed" },
                            r.stdout_trimmed(),
                            r.stderr_str().trim()
                        )
                        .replace(&dir_text, "@DIR@"),
                    );
                }
                pause(200);
            }
            Step::Pause(ms) => pause(ms),
        }
    }
    pause(300);
    for format in case.ask {
        seen.push(format!(
            "{format} = {}",
            h.cmd()
                .args(["display-message", "-p", "-t", "main:0.0", format])
                .run()
                .stdout_trimmed()
        ));
    }
    // Close the pipe so its program sees the end, then read the files.
    h.cmd().args(["pipe-pane", "-t", "main:0.0"]).run();
    pause(300);
    // A dead pane's line has the time it died, which differs.
    let pane = h
        .cmd()
        .args(["capture-pane", "-p", "-t", "main:0.0"])
        .run()
        .stdout_trimmed();
    let pane = match pane.find("Pane is dead (") {
        Some(at) => format!("{}Pane is dead", &pane[..at]),
        None => pane,
    };
    seen.push(format!("pane: {pane}"));
    let mut files: Vec<_> = std::fs::read_dir(dir.path())
        .expect("read the directory")
        .map(|e| e.expect("an entry").path())
        .collect();
    files.sort();
    for file in files {
        let content = std::fs::read(&file).unwrap_or_default();
        seen.push(format!(
            "file {}: {:?}",
            file.file_name().unwrap().to_string_lossy(),
            String::from_utf8_lossy(&content)
        ));
    }
    seen
}

/// Runs `case` on 3.8 and on this build, wants the same outcome and
/// returns it.
fn like_3_8(case: &Case<'_>) -> Vec<String> {
    let want = outcome(&harness::reference_bin(), case);
    let got = outcome(&harness::cargo_bin(), case);
    assert_eq!(got, want);
    got
}

/// Output goes to the pipe (the default and -O), and `#{pane_pipe}` says
/// there is one.
#[test]
fn output_to_the_pipe_like_3_8() {
    let out = like_3_8(&Case {
        steps: &[
            Step::Run(&["pipe-pane", "-t", "main", "cat > @DIR@/out"]),
            Step::Quiet(&["send-keys", "-t", "main", "hello", "Enter"]),
            Step::Pause(300),
        ],
        ask: &["#{pane_pipe}"],
        ..Case::default()
    });
    assert!(
        out.iter()
            .any(|l| l.starts_with("file out:") && l.contains("hello")),
        "{out:?}"
    );
    assert!(out.contains(&"#{pane_pipe} = 1".to_string()), "{out:?}");

    let out = like_3_8(&Case {
        steps: &[
            Step::Run(&["pipe-pane", "-O", "-t", "main", "cat > @DIR@/out"]),
            Step::Quiet(&["send-keys", "-t", "main", "again", "Enter"]),
            Step::Pause(300),
        ],
        ..Case::default()
    });
    assert!(out.iter().any(|l| l.contains("again")), "{out:?}");
}

/// -I sends the program's output to the pane as input, -I -O does both.
#[test]
fn input_from_the_pipe_like_3_8() {
    let out = like_3_8(&Case {
        steps: &[
            Step::Run(&[
                "pipe-pane",
                "-I",
                "-t",
                "main",
                "printf 'from pipe\\n'; exec sleep 1000",
            ]),
            Step::Pause(500),
        ],
        ..Case::default()
    });
    assert!(
        out.iter()
            .any(|l| l.starts_with("pane:") && l.contains("from pipe")),
        "{out:?}"
    );

    let out = like_3_8(&Case {
        steps: &[
            Step::Run(&[
                "pipe-pane",
                "-I",
                "-O",
                "-t",
                "main",
                "printf 'both\\n'; cat > @DIR@/both",
            ]),
            Step::Pause(500),
            Step::Quiet(&["send-keys", "-t", "main", "typed", "Enter"]),
            Step::Pause(300),
        ],
        ..Case::default()
    });
    assert!(
        out.iter()
            .any(|l| l.starts_with("file both:") && l.contains("typed")),
        "{out:?}"
    );
}

/// A pipe is replaced by a new one, closed by an empty command or none,
/// and -o toggles: it closes a pipe that was open and opens one only if
/// none was.
#[test]
fn closing_and_toggling_like_3_8() {
    like_3_8(&Case {
        steps: &[
            Step::Run(&["pipe-pane", "-t", "main", "cat > @DIR@/one"]),
            Step::Run(&["display-message", "-p", "-t", "main", "#{pane_pipe}"]),
            Step::Run(&["pipe-pane", "-t", "main", "cat > @DIR@/two"]),
            Step::Quiet(&["send-keys", "-t", "main", "second", "Enter"]),
            Step::Pause(300),
            Step::Run(&["pipe-pane", "-t", "main", ""]),
            Step::Run(&["display-message", "-p", "-t", "main", "#{pane_pipe}"]),
            Step::Run(&["pipe-pane", "-o", "-t", "main", "cat > @DIR@/three"]),
            Step::Run(&["display-message", "-p", "-t", "main", "#{pane_pipe}"]),
            Step::Run(&["pipe-pane", "-o", "-t", "main", "cat > @DIR@/four"]),
            Step::Run(&["display-message", "-p", "-t", "main", "#{pane_pipe}"]),
            Step::Run(&["pipe-pane", "-o", "-t", "main", "cat > @DIR@/five"]),
            Step::Quiet(&["send-keys", "-t", "main", "fifth", "Enter"]),
            Step::Pause(300),
        ],
        ask: &["#{pane_pipe}"],
        ..Case::default()
    });
}

/// A pane whose program has exited takes no pipe.
#[test]
fn dead_pane_like_3_8() {
    let out = like_3_8(&Case {
        program: "true",
        setup: &[&["set", "-g", "remain-on-exit", "on"]],
        steps: &[
            Step::Pause(300),
            Step::Run(&["pipe-pane", "-t", "main", "cat > @DIR@/out"]),
        ],
        ask: &["#{pane_dead} #{pane_pipe}"],
    });
    assert!(
        out.iter().any(|l| l.contains("target pane has exited")),
        "{out:?}"
    );
}

/// The command is expanded for the target, with strftime, before it
/// runs.
#[test]
fn expanded_command_like_3_8() {
    let out = like_3_8(&Case {
        steps: &[
            Step::Run(&[
                "pipe-pane",
                "-t",
                "main",
                "echo '#{session_name} #{pane_index} #{pane_id} #{window_index} %Y' > @DIR@/expanded; cat > /dev/null",
            ]),
            Step::Pause(300),
        ],
        ..Case::default()
    });
    assert!(
        out.iter()
            .any(|l| l.starts_with("file expanded:") && l.contains("main 0")),
        "{out:?}"
    );
}
