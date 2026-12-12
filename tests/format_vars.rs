//! The format variables against tmux 3.8, every one of them.
//!
//! The same server is started on 3.8 and on this build: a session
//! alpha with a client attached (a window of two panes, one marked and
//! in copy mode, bigger than the client with its view moved, a zoomed
//! window used last, and a window linked from gamma), beta in a group
//! with alpha, and gamma with a dead pane, a pane that rang the bell, a
//! window with activity, a pipe, a pane that printed, a pane whose
//! program set modes, and a window of a pane with history over one
//! with its input off under a pane status line. A second client is
//! read-only on beta, in the prefix table, after a visit to alpha.
//! Every name of 3.8's table is expanded with display-message -p in
//! several places, the buffer variables with
//! list-buffers -F, and the mouse variables by bindings that store them
//! when the client clicks. Each value is compared, apart from the
//! values that differ between any two servers (PIDs, times, terminals),
//! which are compared only by whether they are empty.
//!
//! `table_names_are_all_in_the_net` reads the variable table from the
//! source, so a new variable fails until it is listed in NAMES.
#![expect(
    clippy::literal_string_with_formatting_args,
    reason = "tmux format strings, not Rust ones"
)]

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use super::harness::{self, PtyClient, TmuxTestHarness};

/// Every variable of 3.8's format table (format.c), in its order.
const NAMES: &[&str] = &[
    "active_window_index",
    "alternate_on",
    "alternate_saved_x",
    "alternate_saved_y",
    "bracket_paste_flag",
    "buffer_created",
    "buffer_full",
    "buffer_mode_format",
    "buffer_name",
    "buffer_sample",
    "buffer_size",
    "client_activity",
    "client_cell_height",
    "client_cell_width",
    "client_colours",
    "client_control_mode",
    "client_created",
    "client_discarded",
    "client_flags",
    "client_height",
    "client_key_table",
    "client_last_session",
    "client_mode_format",
    "client_name",
    "client_pid",
    "client_prefix",
    "client_readonly",
    "client_session",
    "client_termfeatures",
    "client_termname",
    "client_termtype",
    "client_theme",
    "client_tty",
    "client_uid",
    "client_user",
    "client_utf8",
    "client_width",
    "client_written",
    "config_files",
    "cursor_blinking",
    "cursor_character",
    "cursor_colour",
    "cursor_flag",
    "cursor_shape",
    "cursor_very_visible",
    "cursor_x",
    "cursor_y",
    "history_added",
    "history_all_bytes",
    "history_bytes",
    "history_collected",
    "history_generation",
    "history_limit",
    "history_size",
    "host",
    "host_short",
    "insert_flag",
    "keypad_cursor_flag",
    "keypad_flag",
    "last_window_index",
    "mouse_all_flag",
    "mouse_any_flag",
    "mouse_button_flag",
    "mouse_hyperlink",
    "mouse_line",
    "mouse_pane",
    "mouse_sgr_flag",
    "mouse_standard_flag",
    "mouse_status_line",
    "mouse_status_range",
    "mouse_utf8_flag",
    "mouse_word",
    "mouse_x",
    "mouse_y",
    "next_session_id",
    "origin_flag",
    "pane_active",
    "pane_at_bottom",
    "pane_at_left",
    "pane_at_right",
    "pane_at_top",
    "pane_bg",
    "pane_bottom",
    "pane_command_duration",
    "pane_command_end_time",
    "pane_command_running",
    "pane_command_start_time",
    "pane_command_status",
    "pane_current_command",
    "pane_current_path",
    "pane_dead",
    "pane_dead_signal",
    "pane_dead_status",
    "pane_dead_time",
    "pane_fg",
    "pane_flags",
    "pane_floating_flag",
    "pane_format",
    "pane_height",
    "pane_id",
    "pane_in_mode",
    "pane_index",
    "pane_input_off",
    "pane_key_mode",
    "pane_last",
    "pane_last_output_time",
    "pane_last_prompt_time",
    "pane_left",
    "pane_marked",
    "pane_marked_set",
    "pane_modal_flag",
    "pane_mode",
    "pane_output_generation",
    "pane_path",
    "pane_pb_progress",
    "pane_pb_state",
    "pane_pid",
    "pane_pipe",
    "pane_pipe_pid",
    "pane_private_modes",
    "pane_right",
    "pane_search_string",
    "pane_start_command",
    "pane_start_command_list",
    "pane_start_path",
    "pane_synchronized",
    "pane_tabs",
    "pane_title",
    "pane_top",
    "pane_tty",
    "pane_unseen_changes",
    "pane_unzoomed_height",
    "pane_unzoomed_width",
    "pane_width",
    "pane_x",
    "pane_y",
    "pane_z",
    "pane_zoomed_flag",
    "pid",
    "scroll_region_lower",
    "scroll_region_upper",
    "server_sessions",
    "session_active",
    "session_activity",
    "session_activity_flag",
    "session_alert",
    "session_alerts",
    "session_attached",
    "session_attached_list",
    "session_bell_flag",
    "session_created",
    "session_format",
    "session_group",
    "session_group_attached",
    "session_group_attached_list",
    "session_group_list",
    "session_group_many_attached",
    "session_group_size",
    "session_grouped",
    "session_id",
    "session_last_attached",
    "session_many_attached",
    "session_marked",
    "session_name",
    "session_path",
    "session_silence_flag",
    "session_stack",
    "session_windows",
    "sixel_support",
    "socket_path",
    "start_time",
    "synchronized_output_flag",
    "tree_mode_format",
    "uid",
    "user",
    "version",
    "window_active",
    "window_active_clients",
    "window_active_clients_list",
    "window_active_sessions",
    "window_active_sessions_list",
    "window_activity",
    "window_activity_flag",
    "window_bell_flag",
    "window_bigger",
    "window_cell_height",
    "window_cell_width",
    "window_end_flag",
    "window_flags",
    "window_format",
    "window_height",
    "window_id",
    "window_index",
    "window_last_flag",
    "window_layout",
    "window_linked",
    "window_linked_sessions",
    "window_linked_sessions_list",
    "window_manual_height",
    "window_manual_width",
    "window_marked_flag",
    "window_modal_pane",
    "window_name",
    "window_offset_x",
    "window_offset_y",
    "window_panes",
    "window_raw_flags",
    "window_silence_flag",
    "window_stack_index",
    "window_start_flag",
    "window_visible_layout",
    "window_width",
    "window_zoomed_flag",
    "wrap_flag",
];

/// Values that differ between any two servers: process IDs, times,
/// terminals, the socket, the version and how many reads a pane's
/// output took. They are compared only by
/// whether they are empty.
const SHAPE_ONLY: &[&str] = &[
    "buffer_created",
    "client_activity",
    "client_created",
    "client_discarded",
    "client_name",
    "client_pid",
    "client_tty",
    "client_written",
    "pane_command_duration",
    "pane_command_end_time",
    "pane_command_start_time",
    "pane_dead_time",
    "pane_last_output_time",
    "pane_last_prompt_time",
    "pane_output_generation",
    "pane_pid",
    "pane_pipe_pid",
    "pane_tty",
    "pid",
    "session_activity",
    "session_attached_list",
    "session_created",
    "session_group_attached_list",
    "session_last_attached",
    "socket_path",
    "start_time",
    "version",
    "window_active_clients_list",
    "window_activity",
];

/// Variables that cannot match 3.8 yet, with the issue that brings them.
/// Each must differ somewhere: remove it in the commit that makes it
/// match. `client_theme` (ENG-115) and `window_modal_pane` (ENG-116) are
/// not in this build's table either, but both are empty on 3.8 here.
const KNOWN: &[(&str, &str)] = &[
    ("pane_floating_flag", "ENG-116, floating panes"),
    ("pane_modal_flag", "ENG-116, floating panes"),
    ("pane_z", "ENG-116, floating panes"),
    ("window_layout", "ENG-157, JSON layouts"),
    ("window_visible_layout", "ENG-157, JSON layouts"),
];

/// What the modes pane runs: a line, then the alternate screen with
/// insert, keypad, no wrap, mouse modes, bracketed paste, a hidden and
/// blinking bar cursor in red, a scroll region, a path, two tab stops,
/// focus events, a progress bar, shell marks, extended keys, origin
/// mode, a wide character under the cursor and a title.
const MODES_PROGRAM: &str = "printf 'before\\n\\033[?1049h\\033[4h\\033[?1h\\033=\\033[?7l\\033[?1002h\\033[?1006h\\033[?1005h\\033[?2004h\\033[?25l\\033[?12h\\033[5 q\\033]12;#ff0000\\007\\033[3;20r\\033]7;file://host/some/path\\007\\033[3g\\033[1;10H\\033H\\033[1;20H\\033H\\033[?1004h\\033]9;4;1;42\\007\\033]133;A\\007\\033]133;C\\007\\033]133;D;3\\007\\033[>4;1m\\033[?6h\\033[5;5H\\346\\274\\242ab\\033[5;5H\\033]2;the title\\007'; exec sleep 1000";

/// The separator between the values of one expansion.
const SEP: &str = "\u{1f}";

/// A server set up for the net, with its attached client.
struct Server {
    tmux: TmuxTestHarness,
    client: PtyClient,
    client_name: String,
    /// The read-only client on beta, in the prefix table.
    second: PtyClient,
    second_name: String,
}

impl Server {
    /// Starts the server on `bin` and sets it up.
    fn start(bin: &Path) -> Self {
        let mut tmux = TmuxTestHarness::with_bin(bin);
        tmux.new_session()
            .args([
                "-s",
                "alpha",
                "-n",
                "one",
                "-x",
                "80",
                "-y",
                "24",
                "-c",
                "/tmp",
                "printf 'hello world\\n'; exec sleep 1000",
            ])
            .env("TZ", "UTC")
            .run()
            .assert_success();
        tmux.wait_ready(Duration::from_secs(5));
        let steps: &[&[&str]] = &[
            &["set", "-g", "automatic-rename", "off"],
            &["set", "-g", "mouse", "on"],
            &["set", "-g", "remain-on-exit", "on"],
            &[
                "set",
                "-g",
                "status-right",
                "#[range=user|right]R#[norange]",
            ],
            &[
                "split-window",
                "-d",
                "-h",
                "-t",
                "alpha:one",
                "-c",
                "/",
                "sleep 1000",
            ],
            &["select-pane", "-m", "-t", "alpha:one.1"],
            &["copy-mode", "-t", "alpha:one.1"],
            &[
                "new-window",
                "-d",
                "-t",
                "alpha:",
                "-n",
                "two",
                "sleep 1000",
            ],
            &["split-window", "-d", "-t", "alpha:two", "sleep 1000"],
            &["resize-pane", "-Z", "-t", "alpha:two.0"],
            &["new-session", "-d", "-s", "beta", "-t", "alpha"],
            &[
                "new-session",
                "-d",
                "-s",
                "gamma",
                "-n",
                "plain",
                "-x",
                "100",
                "-y",
                "30",
                "-c",
                "/tmp",
                "sleep 1000",
            ],
            &["pipe-pane", "-t", "gamma:plain", "cat >/dev/null"],
            &["new-window", "-d", "-t", "gamma:", "-n", "dead", "exit 3"],
            &[
                "new-window",
                "-d",
                "-t",
                "gamma:",
                "-n",
                "bell",
                "printf '\\a'; exec sleep 1000",
            ],
            &["set", "-w", "-t", "gamma:plain", "monitor-activity", "on"],
            &[
                "new-window",
                "-d",
                "-t",
                "gamma:",
                "-n",
                "busy",
                "sleep 0.3; printf x; exec sleep 1000",
            ],
            &["set", "-w", "-t", "gamma:busy", "monitor-activity", "on"],
            // A program that sets modes, an alternate screen, a scroll
            // region, tab stops, the cursor, a path, shell marks, a
            // progress bar and last a title, which the setup waits for.
            &["set", "-s", "extended-keys", "on"],
            &[
                "new-window",
                "-d",
                "-t",
                "gamma:",
                "-n",
                "modes",
                MODES_PROGRAM,
            ],
            // A pane with history above one under a top status line,
            // with its input off.
            &[
                "new-window",
                "-d",
                "-t",
                "gamma:",
                "-n",
                "history",
                "sleep 1000",
            ],
            &["split-window", "-d", "-t", "gamma:history", "sleep 1000"],
            &[
                "set",
                "-w",
                "-t",
                "gamma:history",
                "pane-border-status",
                "top",
            ],
            &[
                "respawn-pane",
                "-k",
                "-t",
                "gamma:history.0",
                "seq 100; exec sleep 1000",
            ],
            &["select-pane", "-d", "-t", "gamma:history.1"],
            &["select-pane", "-T", "named", "-t", "gamma:history.0"],
            &[
                "set",
                "-p",
                "-t",
                "gamma:history.0",
                "synchronize-panes",
                "on",
            ],
            &[
                "set",
                "-p",
                "-t",
                "gamma:history.0",
                "window-style",
                "fg=red,bg=blue",
            ],
            &[
                "send",
                "-t",
                "alpha:one.1",
                "-X",
                "search-backward",
                "hello",
            ],
            // A window bigger than the client, with its view moved.
            &["set", "-w", "-t", "alpha:one", "window-size", "manual"],
            &["resize-window", "-t", "alpha:one", "-x", "100", "-y", "30"],
            // Window two was used last, then one again.
            &["select-window", "-t", "alpha:two"],
            &["select-window", "-t", "alpha:one"],
            // Linked into a session of its own as well.
            &["link-window", "-d", "-s", "gamma:plain", "-t", "alpha:7"],
            &["set-buffer", "-b", "first", "one line"],
            &[
                "set-buffer",
                "-b",
                "second",
                "two\nlines and a longer text after them",
            ],
            &[
                "bind",
                "-n",
                "MouseDown1Pane",
                "set -gF @mouse_pane '#{mouse_x}\u{1f}#{mouse_y}\u{1f}#{mouse_word}\u{1f}#{mouse_line}\u{1f}#{mouse_hyperlink}\u{1f}#{mouse_pane}\u{1f}#{mouse_status_line}\u{1f}#{mouse_status_range}'",
            ],
            &[
                "bind",
                "-n",
                "MouseDown1Status",
                "set -gF @mouse_status '#{mouse_x}\u{1f}#{mouse_y}\u{1f}#{mouse_word}\u{1f}#{mouse_line}\u{1f}#{mouse_hyperlink}\u{1f}#{mouse_pane}\u{1f}#{mouse_status_line}\u{1f}#{mouse_status_range}'",
            ],
            &[
                "bind",
                "-n",
                "MouseDown1StatusRight",
                "set -gF @mouse_status '#{mouse_x}\u{1f}#{mouse_y}\u{1f}#{mouse_word}\u{1f}#{mouse_line}\u{1f}#{mouse_hyperlink}\u{1f}#{mouse_pane}\u{1f}#{mouse_status_line}\u{1f}#{mouse_status_range}'",
            ],
        ];
        for args in steps {
            tmux.cmd().args(*args).run().assert_success();
        }
        let (mut client, _) =
            PtyClient::spawn_bin(&tmux, bin, &["attach", "-t", "alpha:one.0"], 80, 24, &[]);
        let deadline = Instant::now() + Duration::from_secs(5);
        let client_name = loop {
            let out = tmux
                .cmd()
                .args(["list-clients", "-F", "#{client_session} #{client_name}"])
                .run()
                .stdout_str();
            if let Some(name) = out.trim().strip_prefix("alpha ") {
                break name.to_string();
            }
            assert!(Instant::now() < deadline, "the client did not attach");
            std::thread::sleep(Duration::from_millis(50));
        };
        // A read-only client on beta that came back from alpha, with
        // flags and the prefix table on. Its size is ignored, so the
        // windows keep the first client's.
        let (second, _) = PtyClient::spawn_bin(
            &tmux,
            bin,
            &[
                "attach",
                "-r",
                "-f",
                "ignore-size,active-pane",
                "-t",
                "beta",
            ],
            100,
            30,
            &[],
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let second_name = loop {
            let out = tmux
                .cmd()
                .args(["list-clients", "-F", "#{client_session} #{client_name}"])
                .run()
                .stdout_str();
            if let Some(name) = out.lines().find_map(|l| l.strip_prefix("beta ")) {
                break name.to_string();
            }
            assert!(
                Instant::now() < deadline,
                "the second client did not attach"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        for args in [
            ["-c", second_name.as_str(), "-t", "alpha"],
            ["-c", second_name.as_str(), "-t", "beta"],
            ["-c", second_name.as_str(), "-T", "prefix"],
        ] {
            tmux.cmd()
                .args(["switch-client"])
                .args(args)
                .run()
                .assert_success();
        }
        // Move the client's view of the big window.
        for args in [
            ["refresh-client", "-t", client_name.as_str(), "-R", "7"],
            ["refresh-client", "-t", client_name.as_str(), "-D", "3"],
        ] {
            tmux.cmd().args(args).run().assert_success();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while tmux
            .cmd()
            .args([
                "display",
                "-p",
                "-t",
                "gamma:busy",
                "#{window_activity_flag}",
            ])
            .run()
            .stdout_trimmed()
            != "1"
        {
            assert!(Instant::now() < deadline, "the activity was not seen");
            std::thread::sleep(Duration::from_millis(50));
        }
        // Let the pane print and the bell and activity be seen.
        let deadline = Instant::now() + Duration::from_secs(5);
        while tmux
            .cmd()
            .args(["display", "-p", "-t", "gamma:bell", "#{window_bell_flag}"])
            .run()
            .stdout_trimmed()
            != "1"
        {
            assert!(Instant::now() < deadline, "the bell was not seen");
            std::thread::sleep(Duration::from_millis(50));
        }
        for (target, format, want) in [
            ("gamma:modes", "#{pane_title}", "the title"),
            ("gamma:history.0", "#{C:100}", "*"),
        ] {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let value = tmux
                    .cmd()
                    .args(["display", "-p", "-t", target, format])
                    .run()
                    .stdout_trimmed();
                if value == want || (want == "*" && !value.is_empty() && value != "0") {
                    break;
                }
                assert!(Instant::now() < deadline, "{target} did not print");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        std::thread::sleep(Duration::from_millis(700));
        // A click on "hello" in the first pane, then one on the status
        // line's right range. A 3.8 server loses a click that comes
        // sooner than 700 ms after the one before.
        client.click(1, 0);
        std::thread::sleep(Duration::from_millis(700));
        client.click(79, 23);
        std::thread::sleep(Duration::from_millis(700));
        Self {
            tmux,
            client,
            client_name,
            second,
            second_name,
        }
    }

    /// Expands every name with `args` followed by the format and returns
    /// the values in NAMES order, one list for each line of output.
    fn expand(&self, args: &[&str]) -> Vec<Vec<String>> {
        let format: Vec<String> = NAMES.iter().map(|n| format!("#{{{n}}}")).collect();
        let format = format!("{}{SEP}\u{1e}", format.join(SEP));
        let mut all: Vec<&str> = args.to_vec();
        all.push(&format);
        let out = self.tmux.cmd().args(all).run();
        out.assert_success();
        let text = String::from_utf8_lossy(&out.output.stdout).into_owned();
        text.split("\u{1e}")
            .map(|record| record.trim_start_matches('\n'))
            .filter(|record| !record.is_empty())
            .map(|record| {
                let values: Vec<String> = record
                    .split(SEP)
                    .take(NAMES.len())
                    .map(str::to_string)
                    .collect();
                assert_eq!(values.len(), NAMES.len(), "a record was cut: {record:?}");
                values
            })
            .collect()
    }

    /// What one option the mouse bindings set holds, by mouse variable.
    fn mouse(&self, option: &str) -> Vec<(String, String)> {
        let value = self
            .tmux
            .cmd()
            .args(["show", "-gv", option])
            .run()
            .stdout_str();
        let value = value.strip_suffix('\n').unwrap_or(&value);
        let names = [
            "mouse_x",
            "mouse_y",
            "mouse_word",
            "mouse_line",
            "mouse_hyperlink",
            "mouse_pane",
            "mouse_status_line",
            "mouse_status_range",
        ];
        let values: Vec<&str> = value.split(SEP).collect();
        names
            .iter()
            .enumerate()
            .map(|(i, n)| {
                (
                    format!("{option} {n}"),
                    values.get(i).copied().unwrap_or("<unset>").to_string(),
                )
            })
            .collect()
    }

    /// Every value the net compares, keyed by place and name.
    fn outcome(&self) -> BTreeMap<String, String> {
        let c = self.client_name.as_str();
        let second = self.second_name.as_str();
        let places: &[(&str, &[&str])] = &[
            (
                "attached pane",
                &["display", "-p", "-c", c, "-t", "alpha:one.0"],
            ),
            (
                "marked copy mode pane",
                &["display", "-p", "-c", c, "-t", "alpha:one.1"],
            ),
            (
                "zoomed window",
                &["display", "-p", "-c", c, "-t", "alpha:two.0"],
            ),
            (
                "hidden by the zoom",
                &["display", "-p", "-c", c, "-t", "alpha:two.1"],
            ),
            ("grouped session", &["display", "-p", "-t", "beta:two"]),
            ("piped pane", &["display", "-p", "-t", "gamma:plain"]),
            ("dead pane", &["display", "-p", "-t", "gamma:dead"]),
            ("bell", &["display", "-p", "-t", "gamma:bell"]),
            ("activity", &["display", "-p", "-t", "gamma:busy"]),
            (
                "linked window",
                &["display", "-p", "-c", c, "-t", "alpha:7"],
            ),
            ("modes pane", &["display", "-p", "-t", "gamma:modes"]),
            ("history pane", &["display", "-p", "-t", "gamma:history.0"]),
            (
                "input off under a status line",
                &["display", "-p", "-t", "gamma:history.1"],
            ),
            ("buffers", &["list-buffers", "-F"]),
            (
                "read-only client in the prefix table",
                &["display", "-p", "-c", second],
            ),
        ];
        let mut out = BTreeMap::new();
        for (place, args) in places {
            for (line, values) in self.expand(args).into_iter().enumerate() {
                for (name, value) in NAMES.iter().zip(values) {
                    out.insert(format!("{place} {line} {name}"), mask(name, &value));
                }
            }
        }
        for option in ["@mouse_pane", "@mouse_status"] {
            out.extend(self.mouse(option));
        }
        out
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.client.kill();
        self.second.kill();
    }
}

/// A value as it is compared: the shape alone for `SHAPE_ONLY` names.
fn mask(name: &str, value: &str) -> String {
    if SHAPE_ONLY.contains(&name) {
        if value.is_empty() { "" } else { "<set>" }.to_string()
    } else {
        value.to_string()
    }
}

/// Every name of the table must be in NAMES. The table is read from
/// the source, it is the one list of variables this build has.
#[test]
fn table_names_are_all_in_the_net() {
    let source = include_str!("../src/format_vars/table.rs");
    let mut missing = Vec::new();
    let mut count = 0;
    for line in source.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("Var::vars(\"") else {
            continue;
        };
        let name = rest.split('"').next().unwrap();
        count += 1;
        if !NAMES.contains(&name) {
            missing.push(name);
        }
    }
    assert!(count > 200, "the table was not found ({count} names)");
    assert!(missing.is_empty(), "not in the net: {missing:?}");
}

/// Every variable in every place, on 3.8 and on this build.
#[test]
fn variables_like_3_8() {
    let want = Server::start(&harness::reference_bin()).outcome();
    let got = Server::start(&harness::server_bin()).outcome();
    let show = std::env::var_os("TMUX_NET_SHOW").is_some();
    let mut differ = Vec::new();
    let mut known_differ = Vec::new();
    for (key, want_value) in &want {
        let got_value = got.get(key).map_or("<missing>", String::as_str);
        let name = key.rsplit(' ').next().unwrap();
        if show {
            eprintln!("{key}: {want_value:?}");
        }
        if want_value == got_value {
            continue;
        }
        if KNOWN.iter().any(|(n, _)| *n == name) {
            known_differ.push(name);
            continue;
        }
        differ.push(format!(
            "{key}:\n  3.8:        {want_value:?}\n  this build: {got_value:?}"
        ));
    }
    // With TMUX_SERVER_BIN set to 3.8 both sides are 3.8, and the known
    // differences cannot show.
    let fixed: Vec<_> = KNOWN
        .iter()
        .filter(|(n, _)| !known_differ.contains(n))
        .filter(|_| harness::server_is_tmux_rs())
        .collect();
    assert!(
        differ.is_empty() && fixed.is_empty(),
        "{} values differ from 3.8:\n{}\nKNOWN entries that match now: {fixed:?}",
        differ.len(),
        differ.join("\n")
    );
}
