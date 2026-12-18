//! The option, hook and binding commands against tmux 3.8: set-option,
//! set-window-option, set-hook, show-options, show-window-options,
//! show-hooks and bind-key.
//!
//! Each test runs a list of commands in order on a server of 3.8 and one
//! of this build, set up as for the listing commands, and wants the same
//! exit status, output (byte for byte) and error from each. Later cases
//! see what earlier ones changed. Only options named by the cases are
//! shown: the full lists differ where this build has not ported an
//! option yet (tests/parity.rs tracks those).

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

use super::harness;
use super::list_commands::like_3_8;

#[test]
fn set_and_show_user_options() {
    like_3_8(&[
        &[b"set", b"-g", b"@u", b"hello"],
        &[b"show", b"-g", b"@u"],
        &[b"show", b"-gv", b"@u"],
        &[b"set", b"-ga", b"@u", b" world"],
        &[b"show", b"-g", b"@u"],
        &[b"show", b"-g", b"@nope"],
        &[b"show", b"-gq", b"@nope"],
        &[b"set", b"-go", b"@u", b"again"],
        &[b"set", b"-goq", b"@u", b"again"],
        &[b"set", b"-go", b"@fresh", b"once"],
        &[b"show", b"-gv", b"@fresh"],
        &[b"set", b"-g", b"@novalue"],
        &[b"set", b"-gu", b"@u"],
        &[b"show", b"-g", b"@u"],
        &[b"set", b"-u", b"-t", b"a", b"@never"],
        &[b"set", b"-g", b"@bin", b"\xff\xfe x"],
        &[b"show", b"-g", b"@bin"],
        &[b"show", b"-gv", b"@bin"],
        &[b"set", b"-gF", b"-t", b"a", b"@f", b"#{session_name}"],
        &[b"show", b"-gv", b"@f"],
        &[b"set", b"-t", b"a", b"@s", b"in a"],
        &[b"show", b"-t", b"a", b"@s"],
        &[b"show", b"-t", b"b", b"@s"],
        &[b"show", b"-t", b"a"],
        &[
            b"show",
            b"-t",
            b"a",
            b"-F",
            b"#{option_name}=#{option_value}:#{option_is_user}",
        ],
        &[b"set", b"-w", b"-t", b"b:3", b"@w", b"win"],
        &[b"show", b"-w", b"-t", b"b:3"],
        &[b"set", b"-p", b"-t", b"b:3.1", b"@p", b"pane"],
        &[b"show", b"-p", b"-t", b"b:3.1"],
        &[b"set", b"-s", b"@srv", b"server"],
        &[b"show", b"-s", b"@srv"],
        &[b"set", b"-g", b"@#{session_name}", b"expanded name"],
        &[b"show", b"-g", b"@b"],
    ]);
}

#[test]
fn set_and_show_table_options() {
    like_3_8(&[
        &[b"set", b"-g", b"status-left", b"abc"],
        &[b"show", b"-g", b"status-left"],
        &[b"set", b"-ga", b"status-left", b"def"],
        &[b"show", b"-gv", b"status-left"],
        &[b"set", b"-g", b"bogus-option", b"x"],
        &[b"set", b"-gq", b"bogus-option", b"x"],
        &[b"show", b"-g", b"bogus-option"],
        &[b"set", b"-g", b"status-l", b"x"],
        &[b"set", b"-g", b"status", b"x"],
        &[b"set", b"-g", b"history-limit", b"abc"],
        &[b"set", b"-g", b"history-limit", b"-5"],
        &[b"set", b"-g", b"history-limit", b"500"],
        &[b"show", b"-g", b"history-limit"],
        &[b"set", b"-ga", b"history-limit", b"5"],
        &[b"show", b"-gv", b"history-limit"],
        &[b"set", b"-g", b"status-style", b"fg=nope"],
        &[b"set", b"-g", b"status-style", b"bg=red,bold"],
        &[b"show", b"-g", b"status-style"],
        &[b"set", b"-ga", b"status-style", b"bg=blue"],
        &[b"show", b"-g", b"status-style"],
        &[b"set", b"-go", b"status-left", b"x"],
        &[b"set", b"-g", b"status-position", b"middle"],
        &[b"set", b"-g", b"status-position", b"top"],
        &[b"show", b"-g", b"status-position"],
        &[b"set", b"-g", b"mouse"],
        &[b"show", b"-g", b"mouse"],
        &[b"set", b"-g", b"mouse"],
        &[b"show", b"-g", b"mouse"],
        &[b"set", b"-t", b"a", b"status-left", b"for a"],
        &[b"show", b"-t", b"a", b"status-left"],
        &[b"show", b"-t", b"b", b"status-left"],
        &[b"show", b"-A", b"-t", b"b", b"status-left"],
        &[b"show", b"-t", b"nosuch", b"status-left"],
        &[b"show", b"-qt", b"nosuch", b"status-left"],
        &[b"set", b"-t", b"nosuch", b"status-left", b"x"],
        &[b"set", b"-u", b"-t", b"a", b"status-left"],
        &[b"show", b"-t", b"a", b"status-left"],
        &[b"set", b"-g", b"-u", b"status-left"],
        &[b"show", b"-g", b"status-left"],
        &[b"set", b"-s", b"escape-time", b"20"],
        &[b"show", b"-s", b"escape-time"],
        &[b"set", b"escape-time", b"30"],
        &[b"show", b"-sv", b"escape-time"],
        &[b"set", b"-g", b"buffer-limit", b"0"],
    ]);
}

#[test]
fn window_and_pane_options() {
    like_3_8(&[
        &[b"setw", b"-g", b"mode-keys", b"vi"],
        &[b"showw", b"-g", b"mode-keys"],
        &[b"setw", b"-t", b"b:3", b"mode-keys", b"emacs"],
        &[b"showw", b"-t", b"b:3", b"mode-keys"],
        &[b"showw", b"-t", b"b:3"],
        &[b"showw", b"-A", b"-t", b"b:0", b"mode-keys"],
        &[b"showw", b"-t", b"b:9", b"mode-keys"],
        &[b"setw", b"-t", b"b:9", b"mode-keys", b"vi"],
        &[b"set", b"-w", b"-t", b"b:3", b"window-style", b"bg=red"],
        &[b"set", b"-p", b"-t", b"b:3.0", b"window-style", b"bg=blue"],
        &[b"set", b"-p", b"-t", b"b:3.2", b"window-style", b"bg=green"],
        &[b"show", b"-p", b"-t", b"b:3.0"],
        &[b"show", b"-pA", b"-t", b"b:3.1", b"window-style"],
        &[b"set", b"-U", b"-w", b"-t", b"b:3", b"window-style"],
        &[b"show", b"-p", b"-t", b"b:3.0", b"window-style"],
        &[b"show", b"-p", b"-t", b"b:3.2", b"window-style"],
        &[b"show", b"-w", b"-t", b"b:3", b"window-style"],
        &[b"set", b"-p", b"-t", b"b:3.0", b"@pu", b"x"],
        &[b"set", b"-U", b"-w", b"-t", b"b:3", b"@pu"],
        &[b"show", b"-p", b"-t", b"b:3.0", b"@pu"],
        &[b"set", b"-p", b"-t", b"b:3.0", b"status-left", b"x"],
        &[b"set", b"-p", b"-t", b"b:3.9", b"remain-on-exit", b"on"],
        &[b"set", b"-p", b"-t", b"b:3.1", b"remain-on-exit", b"on"],
        &[b"show", b"-p", b"-t", b"b:3.1", b"remain-on-exit"],
        &[b"show", b"-w", b"-t", b"b:3", b"remain-on-exit"],
    ]);
}

#[test]
fn array_options() {
    like_3_8(&[
        &[b"set", b"-g", b"command-alias[100]", b"foo=list-keys"],
        &[b"show", b"-g", b"command-alias[100]"],
        &[b"show", b"-gv", b"command-alias[100]"],
        &[b"set", b"-ga", b"command-alias[100]", b" -T root"],
        &[b"show", b"-g", b"command-alias[100]"],
        &[b"set", b"-gu", b"command-alias[100]"],
        &[b"show", b"-g", b"command-alias[100]"],
        &[b"set", b"-go", b"command-alias[100]", b"x=y"],
        &[b"set", b"-go", b"command-alias[100]", b"x=z"],
        &[b"set", b"-g", b"status-left[1]", b"x"],
        &[b"set", b"-g", b"@user[1]", b"x"],
        &[b"set", b"-g", b"update-environment", b"ONE"],
        &[b"show", b"-g", b"update-environment"],
        &[b"set", b"-ga", b"update-environment", b"TWO"],
        &[b"show", b"-g", b"update-environment"],
        &[b"set", b"-ga", b"update-environment", b"THREE FOUR"],
        &[b"show", b"-g", b"update-environment"],
        &[b"set", b"-g", b"update-environment[7]", b"SEVEN"],
        &[b"show", b"-g", b"update-environment"],
        &[b"set", b"-gu", b"update-environment[1]"],
        &[b"show", b"-g", b"update-environment"],
        &[b"show", b"-gv", b"update-environment"],
        &[
            b"show",
            b"-g",
            b"-F",
            b"#{option_array_key}=#{option_value}",
            b"update-environment",
        ],
        &[b"set", b"-gu", b"update-environment"],
        &[b"show", b"-g", b"update-environment"],
        &[b"set", b"-g", b"update-environment[x]", b"named"],
        &[b"set", b"-g", b"user-keys[0]", b"\\e[x"],
        &[b"show", b"-g", b"user-keys"],
        &[b"set", b"-g", b"user-keys", b""],
        &[b"set", b"-g", b"user-keys"],
        &[b"set", b"-s", b"terminal-features[90]", b"xterm*:RGB"],
        &[b"show", b"-s", b"terminal-features[90]"],
        &[b"set", b"-s", b"command-alias[101]", b"bad"],
    ]);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "predates the lint; splitting it up is separate work"
)]
fn set_hook_appends_unsets_and_shows_hooks() {
    like_3_8(&[
        &[b"set-hook", b"-g", b"after-new-window", b"display hi"],
        &[b"show-hooks", b"-g", b"after-new-window"],
        &[b"set-hook", b"-ga", b"after-new-window", b"display ho"],
        &[b"show-hooks", b"-g", b"after-new-window"],
        &[b"set-hook", b"-gu", b"after-new-window[0]"],
        &[b"show-hooks", b"-g", b"after-new-window"],
        &[b"set-hook", b"-g", b"after-new-window[3]", b"bad-command"],
        &[b"set-hook", b"-g", b"no-such-hook", b"display x"],
        &[b"set-hook", b"-t", b"a", b"session-renamed", b"display r"],
        &[b"show-hooks", b"-t", b"a"],
        &[b"set-hook", b"-g", b"@myhook", b"set -ga @order h"],
        &[b"show-hooks", b"-g", b"@myhook"],
        &[b"show", b"-g", b"@myhook"],
        &[b"show", b"-gH", b"@myhook"],
        &[b"set-hook", b"-E", b"nope"],
        &[b"set-hook", b"-E"],
        &[b"set-hook", b"-E", b"a", b"b"],
        &[b"set-hook", b"-R", b"@myhook"],
        &[b"show", b"-gv", b"@order"],
        &[
            b"set",
            b"-g",
            b"@order",
            b"start",
            b";",
            b"set-hook",
            b"-R",
            b"@myhook",
            b";",
            b"set",
            b"-ga",
            b"@order",
            b" after",
        ],
        &[b"show", b"-gv", b"@order"],
        &[
            b"set",
            b"-g",
            b"@order",
            b"ev",
            b";",
            b"set-hook",
            b"-E",
            b"@myhook",
            b";",
            b"set",
            b"-ga",
            b"@order",
            b" after",
        ],
        &[b"show", b"-gv", b"@order"],
        &[b"set-hook", b"-B", b"bad"],
        &[b"set-hook", b"-B", b"nope:session:#{session_name}"],
        &[
            b"set-hook",
            b"-g",
            b"-B",
            b"@mon::#{session_name}",
            b"display m",
        ],
        &[b"set-hook", b"-t", b"a", b"-B", b"@mona:%*:#{pane_title}"],
        &[
            b"set-hook",
            b"-w",
            b"-t",
            b"b:3",
            b"-B",
            b"@monw:@*:#{window_name}",
        ],
        &[b"set-hook", b"-g", b"-B", b"mon::#{session_name}"],
        &[b"show-hooks", b"-t", b"a", b"-B"],
        &[b"show-hooks", b"-w", b"-t", b"b:3", b"-B"],
        &[b"show-hooks", b"-gB"],
        &[
            b"show-hooks",
            b"-gB",
            b"-F",
            b"#{option_name} #{hook_monitor_target}",
        ],
        &[b"show-hooks", b"-g", b"@mon"],
        &[
            b"set-hook",
            b"-g",
            b"-B",
            b"@mon::#{session_name}",
            b"a",
            b"b",
        ],
        &[
            b"set-hook",
            b"-g",
            b"-aB",
            b"@mon::#{session_name}",
            b" more",
        ],
        &[
            b"set-hook",
            b"-g",
            b"-oB",
            b"@mon::#{session_name}",
            b"other",
        ],
        &[b"show-hooks", b"-g", b"@mon"],
        &[b"set-hook", b"-gu", b"-B", b"@mon"],
        &[b"show-hooks", b"-gB"],
        &[b"set-hook", b"-gu", b"-B", b"@mon"],
    ]);
}

#[test]
fn bind_key_with_tables_and_notes() {
    like_3_8(&[
        &[
            b"bind-key",
            b"-T",
            b"t1",
            b"-N",
            b"a note",
            b"-r",
            b"a",
            b"display",
            b"x",
        ],
        &[
            b"bind-key",
            b"-T",
            b"t1",
            b"b",
            b"display -p 'x y'; display z",
        ],
        &[
            b"if-shell",
            b"true",
            b"bind-key -T t1 c { display one; display two }",
        ],
        &[b"bind-key", b"-T", b"t1", b"d"],
        &[b"bind-key", b"-T", b"t1", b"e", b"no-such-command"],
        &[b"bind-key", b"-T", b"t1", b"Bogus", b"display x"],
        &[b"bind-key", b"-T", b"t1", b"\xff", b"display x"],
        &[
            b"bind-key",
            b"-T",
            b"t1",
            b"C-M-x",
            b"send-keys",
            b"-l",
            b"a;b",
        ],
        &[b"bind-key", b"-n", b"F5", b"display", b"root"],
        &[b"bind-key", b"F6", b"display", b"prefix"],
        &[b"bind-key", b"-T", b"t1", b"a", b"display", b"replaced"],
        &[b"list-keys", b"-T", b"t1"],
        &[b"list-keys", b"-N", b"-T", b"t1"],
        &[b"list-keys", b"-T", b"root"],
        &[b"list-keys", b"-T", b"prefix"],
        &[b"bind-key"],
        &[b"list-commands", b"bind-key"],
        &[
            b"bind-key",
            b"-T",
            b"t1",
            b"f",
            b"display",
            b"#{session_name}",
            b"{",
        ],
    ]);
}

/// A command given as one string is parsed as bytes. bind-key, if-shell
/// and the other commands that parse a string crashed the server on one
/// that was not UTF-8. 3.8's lexer reads such bytes differently (an
/// issue at hand-off of run 40), so this checks this build only.
#[test]
fn commands_that_are_not_utf8_do_not_crash() {
    let mut tmux = harness::TmuxTestHarness::new();
    tmux.new_session()
        .args(["-d", "sleep 1000"])
        .run()
        .assert_success();
    tmux.wait_ready(std::time::Duration::from_secs(5));
    let run = |args: &[&[u8]]| {
        let args: Vec<&OsStr> = args.iter().map(|a| OsStr::from_bytes(a)).collect();
        tmux.cmd().args(args).run()
    };
    run(&[b"bind-key", b"-T", b"t1", b"g", b"display \xff"]).assert_success();
    run(&[b"if-shell", b"true", b"set -g @x '\xffa'"]);
    run(&[b"if-shell", b"true", b"display \xff"]);
    run(&[b"list-sessions"]).assert_success();
}
