//! How prompts are drawn, where their cursor is, and prompts in panes and
//! modes, checked against tmux 3.8.
//!
//! The client of the server under test runs in a pane of an outer server,
//! which is always C tmux 3.8 (see `harness::reference_bin`) and serves as
//! the terminal: capture-pane
//! and the cursor formats of the outer pane show what the client drew.
//! Keys are sent to the outer pane, so they reach the client as typed
//! keys. The outer pane runs the tmux client, never a shell.

use std::time::{Duration, Instant};

use harness::TmuxTestHarness;

use super::harness;

const T: Duration = Duration::from_secs(5);
pub(crate) const WIDTH: u16 = 40;
const HEIGHT: u16 = 12;

/// The server under test with a client attached in an outer server's pane.
pub(crate) struct Nested {
    pub(crate) inner: TmuxTestHarness,
    pub(crate) outer: TmuxTestHarness,
    name: String,
}

impl Nested {
    /// Starts the inner server with a pane running sleep, runs `setup`
    /// on it and attaches a client from a 40x12 outer pane.
    pub(crate) fn new(setup: &[&[&str]]) -> Self {
        let mut inner = TmuxTestHarness::new();
        inner
            .new_session()
            .args(["-x", "40", "-y", "12", "sleep 1000"])
            .run()
            .assert_success();
        inner.wait_ready(T);
        inner
            .cmd()
            .args(["set", "-s", "escape-time", "10"])
            .run()
            .assert_success();
        for args in setup {
            inner.cmd().args(*args).run().assert_success();
        }

        let mut outer = TmuxTestHarness::with_bin(harness::reference_bin());
        let attach = format!(
            "env TERM=tmux-256color {} -S {} attach",
            harness::client_bin().display(),
            inner.socket_path()
        );
        outer
            .new_session()
            .args([
                "-x",
                &WIDTH.to_string(),
                "-y",
                &HEIGHT.to_string(),
                &attach,
                ";",
                "set",
                "-g",
                "status",
                "off",
            ])
            .run()
            .assert_success();
        inner.wait_for("#{session_attached}", |v| v == "1", T);
        let name = inner
            .cmd()
            .args(["list-clients", "-F", "#{client_name}"])
            .run()
            .stdout_trimmed();
        let n = Self { inner, outer, name };
        // Wait until the client has drawn its status line at full size.
        n.wait_line(HEIGHT - 1, |l| l.starts_with("[0]"));
        n
    }

    /// The name of the client under test.
    pub(crate) fn client_name(&self) -> &str {
        &self.name
    }

    /// Runs a command on the inner server.
    pub(crate) fn run(&self, args: &[&str]) {
        self.inner.cmd().args(args).run().assert_success();
    }

    /// Opens a command-prompt with `args` on the client.
    pub(crate) fn prompt(&self, args: &[&str]) {
        self.inner
            .cmd()
            .args(["command-prompt", "-b", "-t", &self.name])
            .args(args)
            .run()
            .assert_success();
    }

    /// Sends keys (tmux key names) to the outer pane, so they reach the
    /// client.
    pub(crate) fn keys(&self, keys: &[&str]) {
        for key in keys {
            self.outer
                .cmd()
                .args(["send-keys", key])
                .run()
                .assert_success();
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// Clicks the left mouse button at column `x` and row `y` of the
    /// client (both from 0).
    pub(crate) fn click(&self, x: u16, y: u16) {
        let seq = format!("\x1b[<0;{};{}M\x1b[<0;{};{}m", x + 1, y + 1, x + 1, y + 1);
        self.outer
            .cmd()
            .args(["send-keys", "-l", &seq])
            .run()
            .assert_success();
        std::thread::sleep(Duration::from_millis(30));
    }

    /// The client's screen as text.
    pub(crate) fn screen(&self) -> Vec<String> {
        let out = self
            .outer
            .cmd()
            .args(["capture-pane", "-p"])
            .run()
            .stdout_str();
        out.lines().map(str::to_string).collect()
    }

    /// Row `y` of the client's screen with its escape sequences.
    pub(crate) fn styled(&self, y: u16) -> String {
        let out = self
            .outer
            .cmd()
            .args([
                "capture-pane",
                "-pe",
                "-S",
                &y.to_string(),
                "-E",
                &y.to_string(),
            ])
            .run()
            .stdout_str();
        out.trim_end_matches('\n').to_string()
    }

    /// Waits until row `y` matches `pred` and returns it.
    pub(crate) fn wait_line(&self, y: u16, pred: impl Fn(&str) -> bool) -> String {
        let start = Instant::now();
        loop {
            let screen = self.screen();
            let line = screen.get(usize::from(y)).cloned().unwrap_or_default();
            if pred(&line) {
                return line;
            }
            assert!(
                start.elapsed() < T,
                "row {y} is {line:?}, screen:\n{}\n{}",
                screen.join("\n"),
                self.inner_state()
            );
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// What the inner server holds, for a failure: the active pane's
    /// text and how many bytes the client was sent and was not.
    fn inner_state(&self) -> String {
        let pane = self
            .inner
            .cmd()
            .args(["capture-pane", "-p"])
            .run()
            .stdout_str();
        let client = self
            .inner
            .cmd()
            .args([
                "list-clients",
                "-F",
                "written #{client_written}, discarded #{client_discarded}",
            ])
            .run()
            .stdout_str();
        format!("inner pane:\n{pane}inner client: {client}")
    }

    /// Waits until the outer pane's `format` (cursor formats) is `want`.
    pub(crate) fn wait_outer(&self, format: &str, want: &str) {
        self.outer.wait_for(format, |v| v == want, T);
    }

    /// Waits for the cursor to be visible at column `x` and row `y`.
    pub(crate) fn wait_cursor(&self, x: u16, y: u16) {
        self.wait_outer(
            "#{cursor_x},#{cursor_y},#{cursor_flag}",
            &format!("{x},{y},1"),
        );
    }

    /// Waits until the inner option `option` is `want`.
    pub(crate) fn wait_option(&self, option: &str, want: &str) {
        self.inner
            .wait_for(&format!("#{{{option}}}"), |v| v == want, T);
    }

    /// Clears the inner option `option`.
    pub(crate) fn unset(&self, option: &str) {
        self.run(&["set", "-gu", option]);
    }
}

/// The status line row.
pub(crate) const STATUS: u16 = HEIGHT - 1;
/// The pane's last row, above the status line.
const PANE_LAST: u16 = HEIGHT - 2;

#[test]
fn message_format_wraps_the_prompt() {
    let n = Nested::new(&[
        &["set", "-g", "message-style", "bg=red,fill=red"],
        &[
            "set",
            "-g",
            "message-format",
            "[#{prompt_type}|#{prompt_flags}|#{command_prompt}]#{message}",
        ],
    ]);
    n.prompt(&["-1", "-p", "P>", "-I", "hi", "set -g @r '%%'"]);
    n.wait_line(STATUS, |l| l.starts_with("[command|SINGLE|0]P> hi"));
    n.keys(&["C-c"]);

    n.prompt(&["-T", "search", "-p", "S>", "set -g @r '%%'"]);
    n.wait_line(STATUS, |l| l == "[search||0]S>");
    n.keys(&["C-c"]);

    // In vi command mode #{command_prompt} is 1.
    n.run(&["set", "-g", "status-keys", "vi"]);
    n.prompt(&["-p", "V>", "set -g @r '%%'"]);
    n.wait_line(STATUS, |l| l == "[command||0]V>");
    n.keys(&["Escape"]);
    n.wait_line(STATUS, |l| l == "[command|COMMANDMODE|1]V>");
}

#[test]
fn message_format_wraps_messages() {
    let n = Nested::new(&[&["set", "-g", "message-format", "<#{message}>"]]);
    n.run(&["display-message", "-t", &n.name, "some message"]);
    n.wait_line(STATUS, |l| l.starts_with("<some message>"));
}

#[test]
fn message_style_fills_the_line() {
    let n = Nested::new(&[
        &["set", "-g", "message-style", "bg=red"],
        &["set", "-g", "status-right", "RIGHT"],
    ]);
    // Without fill the status line shows through after the prompt.
    n.prompt(&["-p", "P>", "set -g @r '%%'"]);
    n.wait_line(STATUS, |l| l.starts_with("P>  ") && l.ends_with("RIGHT"));
    n.keys(&["C-c"]);
    n.run(&["set", "-g", "message-style", "bg=red,fill=red"]);
    n.prompt(&["-p", "P>", "set -g @r '%%'"]);
    n.wait_line(STATUS, |l| l == "P>");
    let styled = n.styled(STATUS);
    assert!(styled.contains("\x1b[41m"), "{styled:?}");
}

#[test]
fn prompt_shows_the_terminal_cursor() {
    let n = Nested::new(&[]);
    n.prompt(&["-p", "P>", "-I", "hello", "set -g @r '%%'"]);
    n.wait_line(STATUS, |l| l.starts_with("P> hello"));
    n.wait_cursor(8, STATUS);
    n.keys(&["Left", "Left"]);
    n.wait_cursor(6, STATUS);
    n.keys(&["C-c"]);
    // Back on the pane, whose program has not shown a cursor.
    n.wait_line(STATUS, |l| l.starts_with("[0]"));
}

/// Without -p, the prompt names the first command of the template, up
/// to its first space or comma, as 3.8 does.
#[test]
fn prompt_names_the_first_command() {
    let n = Nested::new(&[]);
    n.prompt(&["kill-window -a, set -g @r 1"]);
    let line = n.wait_line(STATUS, |l| l.starts_with('('));
    assert_eq!(line.trim_end(), "(kill-window)");
    n.keys(&["C-c"]);
}

#[test]
fn prompt_cursor_style_and_colour() {
    let n = Nested::new(&[
        &["set", "-g", "prompt-cursor-style", "blinking-bar"],
        &["set", "-g", "prompt-cursor-colour", "green"],
        &["set", "-g", "prompt-command-cursor-style", "block"],
        &["set", "-g", "prompt-command-cursor-colour", "blue"],
        &["set", "-g", "status-keys", "vi"],
    ]);
    n.prompt(&["-p", "P>", "-I", "ab", "set -g @r '%%'"]);
    n.wait_cursor(5, STATUS);
    n.wait_outer(
        "#{cursor_shape},#{cursor_colour},#{cursor_blinking}",
        "bar,#008000,1",
    );
    n.keys(&["Escape"]);
    n.wait_outer(
        "#{cursor_shape},#{cursor_colour},#{cursor_blinking}",
        "block,#000080,0",
    );
}

#[test]
fn long_input_scrolls() {
    let n = Nested::new(&[&["set", "-g", "message-style", "fill=red"]]);
    n.prompt(&[
        "-p",
        "P>",
        "-I",
        "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJ",
        "set -g @r '%%'",
    ]);
    n.wait_line(STATUS, |l| l == "P> abcdefghijklmnopqrstuvwxyzABCDEFGHIJ");
    n.wait_cursor(39, STATUS);
    for _ in 0..30 {
        n.keys(&["Left"]);
    }
    n.wait_line(STATUS, |l| l == "P> 0123456789abcdefghijklmnopqrstuvwxyzA");
    n.wait_cursor(19, STATUS);
    // What does not fit is kept.
    n.keys(&["Enter"]);
    n.wait_option("@r", "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJ");
}

#[test]
fn mouse_click_moves_the_cursor() {
    let n = Nested::new(&[&["set", "-g", "mouse", "on"]]);
    n.prompt(&["-p", "P>", "-I", "abcdef", "set -g @r '[%%]'"]);
    n.wait_cursor(9, STATUS);
    n.click(5, STATUS);
    n.wait_cursor(5, STATUS);
    n.keys(&["X", "Enter"]);
    n.wait_option("@r", "[abXcdef]");

    // A click on the message goes to the start of the input.
    n.prompt(&["-p", "P>", "-I", "abcdef", "set -g @r '[%%]'"]);
    n.wait_cursor(9, STATUS);
    n.click(0, STATUS);
    n.wait_cursor(3, STATUS);
    n.keys(&["X", "Enter"]);
    n.wait_option("@r", "[Xabcdef]");
}

#[test]
fn mouse_click_picks_a_completion() {
    let n = Nested::new(&[&["set", "-g", "mouse", "on"]]);
    n.prompt(&["-p", "P>", "set -g @r '[%%]'"]);
    n.wait_cursor(3, STATUS);
    n.keys(&["l", "i", "Tab"]);
    n.wait_line(STATUS, |l| l.starts_with("P> li link-window list-buffers"));
    n.click(19, STATUS);
    n.wait_line(STATUS, |l| l.starts_with("P> list-buffers"));
    n.keys(&["Enter"]);
    n.wait_option("@r", "[list-buffers ]");
}

#[test]
fn prompt_freezes_the_pane_unless_dash_c() {
    let n = Nested::new(&[&[
        "respawn-pane",
        "-k",
        "sh -c 'i=0; while :; do i=$((i+1)); echo $i; sleep .1; done'",
    ]]);
    let last = |n: &Nested| -> String {
        n.screen()
            .iter()
            .take(usize::from(PANE_LAST) + 1)
            .rfind(|l| !l.is_empty())
            .cloned()
            .unwrap_or_default()
    };
    n.wait_line(0, |l| !l.is_empty());

    n.prompt(&["-p", "P>", "set -g @r '%%'"]);
    n.wait_line(STATUS, |l| l.starts_with("P>"));
    std::thread::sleep(Duration::from_millis(200));
    let before = last(&n);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(last(&n), before, "the pane is frozen under the prompt");
    n.keys(&["C-c"]);

    n.prompt(&["-C", "-p", "P>", "set -g @r '%%'"]);
    n.wait_line(STATUS, |l| l.starts_with("P>"));
    let before = last(&n);
    std::thread::sleep(Duration::from_millis(500));
    assert_ne!(last(&n), before, "with -C the pane keeps updating");
}

#[test]
fn pane_prompt_is_drawn_over_the_pane() {
    let n = Nested::new(&[]);
    n.prompt(&["-P", "-p", "PANE>", "-I", "z", "set -g @r '[%%]'"]);
    n.wait_line(PANE_LAST, |l| l.starts_with("PANE> z"));
    n.wait_cursor(7, PANE_LAST);
    // The status line stays.
    n.wait_line(STATUS, |l| l.starts_with("[0]"));
    n.keys(&["q", "Enter"]);
    n.wait_option("@r", "[zq]");
    n.wait_line(PANE_LAST, str::is_empty);
}

#[test]
fn pane_prompt_hooks() {
    let n = Nested::new(&[
        &[
            "set-hook",
            "-g",
            "pane-prompt-opened",
            "set -gF @o '#{hook_pane}:#{hook_prompt_type}'",
        ],
        &[
            "set-hook",
            "-g",
            "pane-prompt-closed",
            "set -gF @c '#{hook_pane}:#{hook_prompt_type}:#{hook_window}'",
        ],
        &["split-window", "-h", "sleep 1000"],
    ]);
    let pane = n.inner.query("#{pane_id}");
    let window = n.inner.query("#{window_id}");
    n.prompt(&["-P", "-T", "search", "-p", "P>", "set -g @r '%%'"]);
    n.wait_option("@o", &format!("{pane}:search"));
    n.keys(&["C-c"]);
    n.wait_option("@c", &format!("{pane}:search:{window}"));

    // Killing the pane closes its prompt without the hook.
    n.unset("@c");
    n.prompt(&["-P", "-p", "P>", "set -g @r '%%'"]);
    n.wait_option("@o", &format!("{pane}:command"));
    n.run(&["kill-pane", "-t", &pane]);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(n.inner.query("#{@c}"), "");
}

#[test]
fn pane_prompt_gets_keys_when_another_pane_is_active() {
    let n = Nested::new(&[&["split-window", "-h", "sleep 1000"]]);
    n.run(&["select-pane", "-t", "0"]);
    n.prompt(&["-P", "-p", "PP>", "set -g @r '[%%]'"]);
    n.run(&["select-pane", "-t", "1"]);
    n.wait_line(PANE_LAST, |l| l.starts_with("PP>"));
    n.keys(&["a", "b", "Enter"]);
    n.wait_option("@r", "[ab]");
    assert_eq!(n.inner.query("#{pane_index}"), "1");
}

#[test]
fn pane_prompt_mouse_click() {
    let n = Nested::new(&[&["set", "-g", "mouse", "on"]]);
    n.prompt(&["-P", "-p", "P>", "-I", "abcdef", "set -g @r '[%%]'"]);
    n.wait_cursor(9, PANE_LAST);
    n.click(5, PANE_LAST);
    n.wait_cursor(5, PANE_LAST);
    n.keys(&["Y", "Enter"]);
    n.wait_option("@r", "[abYcdef]");
}

#[test]
fn copy_mode_search_prompt_is_in_the_pane() {
    let n = Nested::new(&[
        &["set", "-g", "mode-keys", "emacs"],
        &[
            "respawn-pane",
            "-k",
            "printf 'one\\ntwo\\nthree\\n'; sleep 1000",
        ],
    ]);
    n.wait_line(2, |l| l == "three");
    n.run(&["copy-mode"]);
    n.keys(&["C-s"]);
    n.wait_line(PANE_LAST, |l| l.starts_with("(search down)"));
    n.wait_line(STATUS, |l| l.starts_with("[0]"));
    n.keys(&["C-c"]);
    n.wait_line(PANE_LAST, |l| !l.starts_with("(search down)"));

    n.keys(&["g"]);
    n.wait_line(PANE_LAST, |l| l.starts_with("(goto line)"));
}

#[test]
fn mode_tree_prompts_are_in_the_mode() {
    let n = Nested::new(&[]);
    n.run(&["choose-tree", "-t", "0"]);
    n.wait_line(0, |l| l.contains("1 windows"));
    n.keys(&["C-s"]);
    n.wait_line(PANE_LAST, |l| l.starts_with("(search)"));
    n.wait_cursor(9, PANE_LAST);
    n.wait_line(STATUS, |l| l.starts_with("[0]"));
    n.keys(&["C-c"]);
    n.wait_line(PANE_LAST, |l| !l.starts_with("(search)"));

    n.keys(&["f"]);
    n.wait_line(PANE_LAST, |l| l.starts_with("(filter)"));
    n.keys(&["C-c"]);

    // The kill prompt of tree mode too.
    n.keys(&["x"]);
    n.wait_line(PANE_LAST, |l| l.starts_with("Kill"));
    n.wait_line(STATUS, |l| l.starts_with("[0]"));
}

/// 3.8 kills from the prompt callback inside the mode's key handling and
/// its server crashes here, so this checks tmux-rs only (a deliberate
/// difference: the kill is queued).
#[test]
fn tree_mode_kill_prompt_can_kill_its_own_pane() {
    if !harness::server_is_tmux_rs() {
        return;
    }
    let n = Nested::new(&[&["split-window", "-h", "sleep 1000"]]);
    let pane = n.inner.query("#{pane_id}");
    // Tree mode on the active pane, with the cursor on that pane.
    n.run(&["choose-tree", "-t", &pane]);
    n.wait_line(0, |l| l.contains("1 windows"));
    // Expand to the panes, the cursor stays on the active one.
    n.keys(&["Right", "Right"]);
    n.keys(&["x"]);
    // The mode is in the right pane, after the border.
    n.wait_line(PANE_LAST, |l| l.contains("\u{2502}Kill pane 1?"));
    n.keys(&["y"]);
    n.inner.wait_for("#{window_panes}", |v| v == "1", T);
    // The server is still there and the other pane is left.
    assert_ne!(n.inner.query("#{pane_id}"), pane);
}

/// What regress/prompt-mechanics.sh checks that the tests above do not:
/// the flags of a prompt over a pane, the filter prompt of a tree mode,
/// Tab in a search prompt and a second prompt while one is open. Each
/// prompt stores what it accepts in @r, which starts as `SENTINEL`, so a
/// cancelled prompt leaves it.
///
/// The rest of the script is checked by `pane_prompt_is_drawn_over_the_pane`,
/// `pane_prompt_hooks` and `mode_tree_prompts_are_in_the_mode` above, the
/// `choose_modes` filter cases, and in prompt.rs `history_up_and_down`,
/// `initial_text_and_several_prompts`, `single_key_and_numeric_prompts`,
/// `tab_completes_commands` and `backspace_on_empty_prompt_closes_with_dash_e`.
mod mechanics {
    use super::{Nested, PANE_LAST, STATUS};

    /// The prompt's accept action.
    const STORE: &str = "set -g @r '%%'";

    /// A client with @r at `SENTINEL`.
    fn nested() -> Nested {
        let n = Nested::new(&[]);
        reset(&n);
        n
    }

    fn reset(n: &Nested) {
        n.run(&["set", "-g", "@r", "SENTINEL"]);
    }

    /// Waits until the pane's last row, where a pane prompt is, no longer
    /// shows `prompt`. A closed prompt has run its action by then: the
    /// client is drawn after the key's commands.
    fn wait_closed(n: &Nested, prompt: &str) {
        n.wait_line(PANE_LAST, |l| !l.contains(prompt));
    }

    #[test]
    fn a_single_key_pane_prompt_takes_one_key() {
        let n = nested();
        n.prompt(&["-P", "-1", "-p", "(one)", STORE]);
        n.wait_line(PANE_LAST, |l| l.starts_with("(one)"));
        n.keys(&["q"]);
        n.wait_option("@r", "q");
        wait_closed(&n, "(one)");
    }

    #[test]
    fn a_numeric_pane_prompt_closes_on_a_key_that_is_not_a_digit() {
        let n = nested();
        n.prompt(&["-P", "-N", "-I", "5", "-p", "(num)", STORE]);
        n.wait_line(PANE_LAST, |l| l.starts_with("(num) 5"));
        n.keys(&["7", "Enter"]);
        n.wait_option("@r", "57");

        // Another key accepts what is there and is dropped.
        reset(&n);
        wait_closed(&n, "(num)");
        n.prompt(&["-P", "-N", "-I", "5", "-p", "(num)", STORE]);
        n.wait_line(PANE_LAST, |l| l.starts_with("(num) 5"));
        n.keys(&["x"]);
        n.wait_option("@r", "5");
        wait_closed(&n, "(num)");
    }

    #[test]
    fn an_incremental_pane_prompt_runs_its_action_on_every_edit() {
        let n = nested();
        n.prompt(&["-P", "-i", "-p", "(inc)", STORE]);
        // The value starts with = when the action runs for an edit.
        n.wait_option("@r", "=");
        n.keys(&["a"]);
        n.wait_option("@r", "=a");
        n.keys(&["b"]);
        n.wait_option("@r", "=ab");
        n.wait_line(PANE_LAST, |l| l.starts_with("(inc) ab"));
        n.keys(&["Escape"]);
        wait_closed(&n, "(inc)");
    }

    #[test]
    fn a_key_pane_prompt_gives_the_next_key() {
        let n = nested();
        n.prompt(&["-P", "-k", "-p", "(key)", STORE]);
        n.wait_line(PANE_LAST, |l| l.starts_with("(key)"));
        n.keys(&["z"]);
        n.wait_option("@r", "z");
        wait_closed(&n, "(key)");
    }

    #[test]
    fn backspace_on_an_empty_pane_prompt_cancels_it_with_dash_e() {
        let n = nested();
        n.prompt(&["-P", "-e", "-p", "(bs)", STORE]);
        n.wait_line(PANE_LAST, |l| l.starts_with("(bs)"));
        n.keys(&["BSpace"]);
        wait_closed(&n, "(bs)");
        assert_eq!(n.inner.query("#{@r}"), "SENTINEL");
    }

    #[test]
    fn a_tree_filter_prompt_starts_with_the_filter() {
        let n = Nested::new(&[&["new-window", "-d", "-n", "ZEBRA", "sleep 1000"]]);
        n.run(&["choose-tree", "-t", "0"]);
        n.wait_line(0, |l| l.contains("2 windows"));
        n.keys(&["f", "Z", "E", "B", "R", "A", "Enter"]);
        wait_closed(&n, "(filter)");
        n.keys(&["f"]);
        n.wait_line(PANE_LAST, |l| l == "(filter) ZEBRA");
        n.keys(&["Escape"]);
        wait_closed(&n, "(filter)");
        // c clears it.
        n.keys(&["c", "f"]);
        n.wait_line(PANE_LAST, |l| l == "(filter)");
    }

    #[test]
    fn a_search_prompt_does_not_complete_commands() {
        let n = nested();
        n.prompt(&["-T", "search", "-p", "(srch)", STORE]);
        n.wait_line(STATUS, |l| l.starts_with("(srch)"));
        n.keys(&["n", "e", "w", "-", "w", "Tab", "x", "Enter"]);
        let got = n.inner.wait_for("#{@r}", |v| v != "SENTINEL", super::T);
        assert!(!got.contains("new-window"), "{got:?}");
    }

    #[test]
    fn a_second_prompt_is_refused_while_one_is_open() {
        let n = nested();
        for (flags, prompt, row) in [
            (&[][..], "(stat)", STATUS),
            (&["-P"][..], "(pane)", PANE_LAST),
        ] {
            n.prompt(&[flags, &["-p", prompt, STORE]].concat());
            n.wait_line(row, |l| l.starts_with(prompt));
            n.keys(&["A", "A"]);
            n.run(
                &[
                    &["command-prompt", "-b", "-t", n.client_name()][..],
                    flags,
                    &["-p", "(re)", "set -g @r REENTERED"],
                ]
                .concat(),
            );
            // A key typed after it shows the first prompt still open.
            n.keys(&["A"]);
            let line = n.wait_line(row, |l| l.starts_with(&format!("{prompt} AAA")));
            assert!(!line.contains("(re)"), "{line:?}");
            assert!(!n.screen().concat().contains("(re)"));
            n.keys(&["Escape"]);
            n.wait_line(row, |l| !l.starts_with(prompt));
            assert_eq!(n.inner.query("#{@r}"), "SENTINEL");
        }
    }
}

/// What regress/prompt-keys.sh checks that the tests above and prompt.rs
/// do not: editing in the search prompt of a tree mode, with keys sent to
/// the mode, invalid UTF-8 and wide characters typed into the command
/// prompt, and a mode prompt shown on two clients.
///
/// The rest is checked by `long_input_scrolls` and
/// `mode_tree_prompts_are_in_the_mode` above, and in prompt.rs by
/// `emacs_cursor_movement_and_deletion`, `emacs_kill_and_yank`,
/// `history_up_and_down` and `escape_and_ctrl_c_cancel`.
mod keys {
    use super::{Nested, PANE_LAST, STATUS};

    /// A client in choose-tree with its search prompt open.
    fn searching() -> Nested {
        let n = Nested::new(&[]);
        n.run(&["choose-tree", "-t", "0"]);
        n.wait_line(0, |l| l.contains("1 windows"));
        n.run(&["send-keys", "C-s"]);
        search_is(&n, "");
        n
    }

    /// Sends keys to the pane, which is in the mode.
    fn send(n: &Nested, keys: &[&str]) {
        n.run(&[&["send-keys"][..], keys].concat());
    }

    /// Sends `text` to the pane as it is.
    fn send_text(n: &Nested, text: &str) {
        n.run(&["send-keys", "-l", text]);
    }

    /// Waits until the search prompt shows exactly `want`.
    fn search_is(n: &Nested, want: &str) {
        let line = format!("(search) {want}");
        n.wait_line(PANE_LAST, |l| l == line.trim_end());
    }

    #[test]
    fn a_tree_search_prompt_edits_with_emacs_keys() {
        let n = searching();
        send_text(&n, "abcd");
        search_is(&n, "abcd");
        send(&n, &["Left", "Left"]);
        send_text(&n, "X");
        search_is(&n, "abXcd");
        send(&n, &["BSpace", "DC"]);
        search_is(&n, "abd");
        send(&n, &["C-u"]);
        send_text(&n, "mno");
        send(&n, &["C-a"]);
        send_text(&n, "S");
        send(&n, &["C-e"]);
        send_text(&n, "E");
        search_is(&n, "SmnoE");
        // C-w leaves the space before the word.
        send(&n, &["C-u"]);
        send_text(&n, "hello world");
        send(&n, &["C-w"]);
        send_text(&n, "Z");
        search_is(&n, "hello Z");
        send(&n, &["C-a", "C-k"]);
        send_text(&n, "X");
        search_is(&n, "X");
        assert_eq!(n.inner.query("#{pane_mode}"), "tree-mode");
    }

    #[test]
    fn a_tree_search_prompt_deletes_wide_and_control_characters_whole() {
        let n = searching();
        send_text(&n, "a\u{4e2d}b");
        search_is(&n, "a\u{4e2d}b");
        send(&n, &["Left", "BSpace"]);
        search_is(&n, "ab");
        // C-v inserts C-g, which shows as ^G.
        send(&n, &["C-u"]);
        send_text(&n, "a");
        send(&n, &["C-v", "C-g"]);
        send_text(&n, "b");
        search_is(&n, "a^Gb");
        send(&n, &["Left", "BSpace"]);
        search_is(&n, "ab");
    }

    #[test]
    fn a_tree_search_prompt_yanks_and_recalls_history() {
        let n = searching();
        send_text(&n, "one two");
        send(&n, &["C-w", "C-y"]);
        search_is(&n, "one two");
        send(&n, &["C-y"]);
        search_is(&n, "one twotwo");
        send(&n, &["C-u"]);
        send_text(&n, "alpha");
        send(&n, &["Enter"]);
        n.wait_line(PANE_LAST, |l| !l.starts_with("(search)"));
        send(&n, &["C-s", "Up"]);
        search_is(&n, "alpha");
        // Escape closes the prompt and not the mode.
        send(&n, &["Escape"]);
        n.wait_line(PANE_LAST, |l| !l.starts_with("(search)"));
        assert_eq!(n.inner.query("#{pane_mode}"), "tree-mode");
    }

    /// Types `hex` bytes into the client.
    fn type_bytes(n: &Nested, hex: &[&str]) {
        n.outer
            .cmd()
            .args([&["send-keys", "-H"][..], hex].concat())
            .run()
            .assert_success();
    }

    #[test]
    fn invalid_utf8_typed_into_a_prompt_is_dropped() {
        let n = Nested::new(&[]);
        n.prompt(&["-p", ">", "set -g @r '%%'"]);
        n.wait_line(STATUS, |l| l.starts_with('>'));
        type_bytes(&n, &["e6", "85", "5f"]);
        n.wait_line(STATUS, |l| l.starts_with("> _"));
        n.keys(&["Enter"]);
        n.wait_option("@r", "_");

        // C-d after it deletes nothing and the prompt stays open.
        n.run(&["set", "-g", "@r", "SENTINEL"]);
        n.wait_line(STATUS, |l| !l.starts_with('>'));
        n.prompt(&["-p", ">", "set -g @r '%%'"]);
        n.wait_line(STATUS, |l| l.starts_with('>'));
        type_bytes(&n, &["e6", "85", "04"]);
        n.keys(&["q"]);
        n.wait_line(STATUS, |l| l.starts_with("> q"));
        n.keys(&["Escape"]);
        n.wait_line(STATUS, |l| !l.starts_with('>'));
        assert_eq!(n.inner.query("#{@r}"), "SENTINEL");
    }

    #[test]
    fn a_wide_character_in_the_command_prompt_is_deleted_whole() {
        let n = Nested::new(&[]);
        n.prompt(&["-p", ">", "set -g @r '%%'"]);
        n.wait_line(STATUS, |l| l.starts_with('>'));
        n.outer
            .cmd()
            .args(["send-keys", "-l", "a\u{32e1}b"])
            .run()
            .assert_success();
        n.wait_line(STATUS, |l| l.starts_with("> a\u{32e1}b"));
        n.keys(&["Home", "Z", "End", "BSpace", "BSpace", "Enter"]);
        n.wait_option("@r", "Za");
    }

    #[test]
    fn a_tree_search_prompt_shows_on_every_client() {
        let n = Nested::new(&[]);
        let attach = format!(
            "env TERM=tmux-256color {} -S {} attach",
            super::harness::client_bin().display(),
            n.inner.socket_path()
        );
        n.outer
            .cmd()
            .args(["new-window", &attach])
            .run()
            .assert_success();
        n.inner
            .wait_for("#{session_attached}", |v| v == "2", super::T);
        n.run(&["choose-tree", "-t", "0"]);
        n.run(&["send-keys", "C-s"]);
        send_text(&n, "dual");
        for window in [":0", ":1"] {
            super::harness::wait_until(&format!("the prompt in {window}"), super::T, || {
                let screen = n.outer.capture_pane_target(window);
                if screen.contains("(search) dual") {
                    Ok(())
                } else {
                    Err(screen)
                }
            });
        }
    }
}
