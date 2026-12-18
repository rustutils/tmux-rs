//! The upstream regress scripts (regress/, from tmux 3.8), one test per
//! script.
//!
//! Each script runs with `sh -x` in regress/, as upstream's Makefile runs
//! it, with `TEST_TMUX` naming this build. A script runs that one binary
//! as client and server, so when `TMUX_SERVER_BIN` or `TMUX_CLIENT_BIN`
//! puts 3.8 on a side, the scripts are skipped: they could only repeat
//! the run of this build or run 3.8 alone. The scripts name their sockets
//! after their process, and each also gets a `TMUX_TMPDIR` of its own, so
//! they run side by side and a script that fails cannot leave a server
//! behind: the guard kills every server in it. The directory is under
//! /tmp because a socket's path must fit in 104 bytes.
//!
//! A script that fails on this build is ignored with the reason, so that
//! `cargo nextest run --run-ignored only -E 'test(/^regress::/)'` lists
//! what is left. A script transcribed into Rust tests, which check the
//! same and run faster, is ignored too, with a reason that starts with
//! "replaced by" and names them.

use std::fs;
use std::io::Read;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::harness::{cargo_bin, client_bin, server_bin};

/// How long a script may run. The slowest take about two minutes. Less
/// than nextest's limit for these tests (.config/nextest.toml), so the
/// script's group is always killed here: nextest does not reach it.
const TIMEOUT: Duration = Duration::from_secs(300);

/// How many lines of a failed script's trace the failure shows.
const TAIL: usize = 60;

/// The directory of the scripts.
fn regress_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("regress")
}

/// A `TMUX_TMPDIR` for one script. Dropping it kills the servers whose
/// sockets are in it and removes it.
struct TmpDir {
    path: PathBuf,
    bin: PathBuf,
}

impl TmpDir {
    fn new(bin: &Path) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = PathBuf::from(format!("/tmp/rg-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).expect("create TMUX_TMPDIR");
        Self {
            path,
            bin: bin.to_path_buf(),
        }
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        // The sockets are in a directory per user (tmux-UID or
        // tmux-rs-UID).
        for dir in fs::read_dir(&self.path).into_iter().flatten().flatten() {
            for socket in fs::read_dir(dir.path()).into_iter().flatten().flatten() {
                let _ = Command::new(&self.bin)
                    .arg("-S")
                    .arg(socket.path())
                    .arg("kill-server")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Moves the panic files of servers the scripts started, which write them
/// to their working directory, to the package's directory, where CI looks
/// for them.
fn collect_panics() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for entry in fs::read_dir(regress_dir()).into_iter().flatten().flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with("server-panic-") {
            let _ = fs::rename(entry.path(), root.join(&name));
        }
    }
}

/// Runs regress/`script`.sh and panics with the end of its trace when it
/// fails or runs out of time.
fn run(script: &str) {
    let bin = cargo_bin();
    if server_bin() != bin || client_bin() != bin {
        return;
    }
    let tmpdir = TmpDir::new(&bin);
    let mut child = Command::new("sh")
        .arg("-x")
        .arg(format!("{script}.sh"))
        .current_dir(regress_dir())
        // A TMUX_PANE left from the developer's pane would give that
        // pane's ID to every command in the script.
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env_remove("LC_ALL")
        .env_remove("LANG")
        .env("LC_CTYPE", "C.UTF-8")
        .env("TMUX_TMPDIR", &tmpdir.path)
        .env("TEST_TMUX", &bin)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // A group of its own, so a timeout kills the script's children too.
        .process_group(0)
        .spawn()
        .expect("spawn sh");

    // Read both pipes while the script runs, so it cannot block on them.
    let (tx, rx) = mpsc::channel();
    for mut pipe in [
        Box::new(child.stdout.take().expect("stdout")) as Box<dyn Read + Send>,
        Box::new(child.stderr.take().expect("stderr")),
    ] {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
    }

    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait for sh") {
            break Some(status);
        }
        if start.elapsed() > TIMEOUT {
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // Kill what the script left running in its group (format-variables
    // leaves a loop that holds a FIFO open when it fails), then its
    // servers, so nothing holds the pipes any more.
    // SAFETY: killpg only sends a signal to the script's own group.
    unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
    let _ = child.wait();
    drop(tmpdir);
    collect_panics();

    if status.is_some_and(|s| s.success()) {
        return;
    }
    // Take what the pipes gave, but do not wait long for a process outside
    // the group that may still hold one.
    let mut trace = String::new();
    for _ in 0..2 {
        if let Ok(buf) = rx.recv_timeout(Duration::from_secs(5)) {
            trace.push_str(&String::from_utf8_lossy(&buf));
        }
    }
    let lines: Vec<&str> = trace.lines().collect();
    let tail = lines[lines.len().saturating_sub(TAIL)..].join("\n");
    match status {
        Some(status) => panic!("regress/{script}.sh failed ({status}):\n{tail}"),
        None => panic!("regress/{script}.sh ran past {TIMEOUT:?}:\n{tail}"),
    }
}

/// One test per script, and `SCRIPTS`, the scripts they run.
macro_rules! regress {
    ($( $(#[$attr:meta])* $name:ident = $script:literal; )*) => {
        $(
            $(#[$attr])*
            #[test]
            fn $name() {
                run($script);
            }
        )*

        const SCRIPTS: &[&str] = &[$($script),*];
    };
}

regress! {
    #[ignore = "an activity alert fires where 3.8 has none"]
    alerts = "alerts";
    alternate_screen_resize = "alternate-screen-resize";
    am_terminal = "am-terminal";
    border_arrows = "border-arrows";
    buffers = "buffers";
    capture_pane_hyperlink = "capture-pane-hyperlink";
    capture_pane_sgr0 = "capture-pane-sgr0";
    capture_pane_time = "capture-pane-time";
    cfg_client_lost = "cfg-client-lost";
    check_names = "check-names";
    choose_buffer = "choose-buffer";
    choose_client = "choose-client";
    choose_tree = "choose-tree";
    clear_on_attach = "clear-on-attach";
    client_key_order_focus = "client-key-order-focus";
    #[ignore = "the large clock is not drawn"]
    clock_mode = "clock-mode";
    cmd_template_replace = "cmd-template-replace";
    #[ignore = "needs the codepoint-widths option"]
    codepoint_widths = "codepoint-widths";
    combine_test = "combine-test";
    command_alias = "command-alias";
    command_order = "command-order";
    conf_syntax = "conf-syntax";
    confirm_before_lock = "confirm-before-lock";
    control_client_exit = "control-client-exit";
    control_client_exit_stalled = "control-client-exit-stalled";
    #[ignore = "no DISPLAY-ON notification"]
    control_client_new_layouts = "control-client-new-layouts";
    control_client_popup = "control-client-popup";
    control_client_run_shell_exit = "control-client-run-shell-exit";
    control_client_sanity = "control-client-sanity";
    control_client_size = "control-client-size";
    control_client_wait_exit = "control-client-wait-exit";
    control_notify_events = "control-notify-events";
    control_notify_guard = "control-notify-guard";
    control_subscriptions = "control-subscriptions";
    copy_mode_commands = "copy-mode-commands";
    #[ignore = "needs copy-mode -S"]
    copy_mode_no_client_scroll = "copy-mode-no-client-scroll";
    #[ignore = "replaced by copy_mode_draw::redraw"]
    copy_mode_redraw = "copy-mode-redraw";
    copy_mode_scroll_exit = "copy-mode-scroll-exit";
    #[ignore = "fails on 3.8 as well"]
    copy_mode_selection_mode = "copy-mode-selection-mode";
    #[ignore = "fails on 3.8 as well"]
    copy_mode_selection_scroll = "copy-mode-selection-scroll";
    copy_mode_test_emacs = "copy-mode-test-emacs";
    copy_mode_test_vi = "copy-mode-test-vi";
    copy_mode_unicode_whitespace = "copy-mode-unicode-whitespace";
    cursor_test1 = "cursor-test1";
    cursor_test2 = "cursor-test2";
    cursor_test3 = "cursor-test3";
    cursor_test4 = "cursor-test4";
    #[ignore = "adding a server user option in customize mode does nothing"]
    customize_mode = "customize-mode";
    decrqm_sync = "decrqm-sync";
    #[ignore = "needs the pane-scrollbars option"]
    display_panes = "display-panes";
    environ = "environ";
    environ_update = "environ-update";
    find_window = "find-window";
    floating_pane_covers_tiled_pane = "floating-pane-covers-tiled-pane";
    floating_pane_geometry = "floating-pane-geometry";
    #[ignore = "needs the pane-scrollbars option"]
    floating_pane_scroll_behind_margins = "floating-pane-scroll-behind-margins";
    floating_pane_top_border_drag = "floating-pane-top-border-drag";
    floating_pane_zoom = "floating-pane-zoom";
    format_animation = "format-animation";
    format_fuzzy = "format-fuzzy";
    #[ignore = "needs the z order sort of #{P/z:}"]
    format_modifiers = "format-modifiers";
    #[ignore = "fails on 3.8 as well"]
    format_mouse = "format-mouse";
    format_no_current_window = "format-no-current-window";
    format_render_contexts = "format-render-contexts";
    format_strings = "format-strings";
    format_time_range = "format-time-range";
    #[ignore = "#{version} differs"]
    format_variables = "format-variables";
    has_session_return = "has-session-return";
    hooks = "hooks";
    hooks_after = "hooks-after";
    #[ignore = "pane-exited is not queued as in 3.8"]
    hooks_lifecycle = "hooks-lifecycle";
    #[ignore = "pane-exited has another status and signal"]
    hooks_notify = "hooks-notify";
    if_shell_term = "if-shell-TERM";
    if_shell_error = "if-shell-error";
    if_shell_nested = "if-shell-nested";
    input_cursor = "input-cursor";
    input_edit = "input-edit";
    #[ignore = "replaced by input_keys::keys_are_written_to_a_pane_as_their_bytes"]
    input_keys = "input-keys";
    #[ignore = "needs capture-pane -R"]
    input_malformed = "input-malformed";
    #[ignore = "needs capture-pane -R"]
    input_modes = "input-modes";
    input_osc = "input-osc";
    #[ignore = "needs capture-pane -R"]
    input_raw_controls = "input-raw-controls";
    #[ignore = "needs capture-pane -R"]
    input_raw_cursor = "input-raw-cursor";
    #[ignore = "needs capture-pane -R"]
    input_raw_edit = "input-raw-edit";
    #[ignore = "needs capture-pane -R"]
    input_raw_history = "input-raw-history";
    #[ignore = "needs capture-pane -R"]
    input_raw_reflow = "input-raw-reflow";
    #[ignore = "needs capture-pane -R"]
    input_raw_scroll = "input-raw-scroll";
    #[ignore = "needs capture-pane -R"]
    input_raw_sgr = "input-raw-sgr";
    #[ignore = "needs capture-pane -R"]
    input_raw_unicode = "input-raw-unicode";
    #[ignore = "needs capture-pane -R"]
    input_raw_wrap = "input-raw-wrap";
    #[ignore = "needs capture-pane -R"]
    input_reflow_stress = "input-reflow-stress";
    #[ignore = "fails on 3.8 as well"]
    input_replies = "input-replies";
    input_requests = "input-requests";
    input_scroll = "input-scroll";
    input_sgr = "input-sgr";
    #[ignore = "needs capture-pane -R"]
    input_unicode = "input-unicode";
    join_pane_modal = "join-pane-modal";
    #[ignore = "needs display-message -j"]
    json = "json";
    kill_session_process_exit = "kill-session-process-exit";
    kill_session_zoomed = "kill-session-zoomed";
    layout_custom = "layout-custom";
    layout_nesting_limit = "layout-nesting-limit";
    layout_set = "layout-set";
    lifecycle_deferred = "lifecycle-deferred";
    list_commands = "list-commands";
    list_keys_sort_name = "list-keys-sort-name";
    menu_mouse = "menu-mouse";
    #[ignore = "replaced by floating_panes::modal_script and the modal pane comparisons in floating_panes"]
    modal_pane = "modal-pane";
    mode_kill = "mode-kill";
    #[ignore = "the server panics on break-pane in customize mode"]
    mode_mutation = "mode-mutation";
    mode_tree_scroll = "mode-tree-scroll";
    #[ignore = "needs the MouseDown3Empty key"]
    new_pane_mouse = "new-pane-mouse";
    #[ignore = "dragging a pane does not create one"]
    new_pane_mouse_status = "new-pane-mouse-status";
    new_session_base_index = "new-session-base-index";
    new_session_command = "new-session-command";
    new_session_environment = "new-session-environment";
    new_session_no_client = "new-session-no-client";
    new_session_size = "new-session-size";
    new_window_command = "new-window-command";
    options_array = "options-array";
    options_scope = "options-scope";
    options_values = "options-values";
    #[ignore = "OSC 11 grey and gray names differ from X11's"]
    osc_11colours = "osc-11colours";
    #[ignore = "break-pane accepts a name with invalid UTF-8"]
    pane_ops = "pane-ops";
    pipe_pane = "pipe-pane";
    #[ignore = "replaced by prompt_draw::keys and the tests its doc names"]
    prompt_keys = "prompt-keys";
    #[ignore = "replaced by prompt_draw::mechanics and the tests its doc names"]
    prompt_mechanics = "prompt-mechanics";
    prompt_words_history = "prompt-words-history";
    renumber_window_limit = "renumber-window-limit";
    respawn_pane_control_lag = "respawn-pane-control-lag";
    run_shell_cwd = "run-shell-cwd";
    run_shell_output = "run-shell-output";
    screen_redraw_bidi = "screen-redraw-bidi";
    screen_redraw_cache = "screen-redraw-cache";
    screen_redraw_fill_character = "screen-redraw-fill-character";
    #[ignore = "needs new-pane -T (ENG-170)"]
    screen_redraw_floating = "screen-redraw-floating";
    #[ignore = "the marked pane's border differs from 3.8"]
    screen_redraw_indicators = "screen-redraw-indicators";
    #[ignore = "fails on 3.8 as well"]
    screen_redraw_menus = "screen-redraw-menus";
    screen_redraw_outside = "screen-redraw-outside";
    screen_redraw_popups = "screen-redraw-popups";
    #[ignore = "fails on 3.8 as well"]
    screen_redraw_scrollbars = "screen-redraw-scrollbars";
    #[ignore = "needs the pane-scrollbars option"]
    screen_redraw_scrollbars_auto_hide = "screen-redraw-scrollbars-auto-hide";
    screen_redraw_status = "screen-redraw-status";
    #[ignore = "the cross-number scene differs"]
    screen_redraw_tiled = "screen-redraw-tiled";
    #[ignore = "the window-style-active scene differs"]
    screen_redraw_window_style = "screen-redraw-window-style";
    server_access = "server-access";
    #[ignore = "start-server succeeds when the socket cannot be made"]
    server_socket_error = "server-socket-error";
    session_group_resize = "session-group-resize";
    #[ignore = "new-session accepts a name with invalid UTF-8"]
    session_ops = "session-ops";
    #[ignore = "replaced by hook_monitors, from a_replaced_monitor_starts_again on"]
    set_hook_b = "set-hook-B";
    set_hook_e = "set-hook-E";
    set_hook_r = "set-hook-R";
    show_options_output = "show-options-output";
    #[ignore = "needs split-window -W"]
    split_window_wait_kill = "split-window-wait-kill";
    #[ignore = "replaced by status_draw::trimming_counts_what_a_value_draws"]
    style_trim = "style-trim";
    swap_pane_zoom_error = "swap-pane-zoom-error";
    #[ignore = "needs switch-mode"]
    switch_mode = "switch-mode";
    sync_output_atomic = "sync-output-atomic";
    sync_output_copy_cursor = "sync-output-copy-cursor";
    sync_output_cursor = "sync-output-cursor";
    sync_output_wrapped = "sync-output-wrapped";
    tab_cell_background = "tab-cell-background";
    #[ignore = "a +0 window offset resolves where 3.8 fails"]
    targets = "targets";
    #[ignore = "a +0 pane offset resolves where 3.8 fails"]
    targets_panes = "targets-panes";
    #[ignore = "fails on 3.8 as well"]
    terminal_feature_utf8 = "terminal-feature-utf8";
    #[ignore = "the theme report ignores the terminal's light background"]
    theme_report = "theme-report";
    tty_clamp_area_status_top = "tty-clamp-area-status-top";
    #[ignore = "replaced by output_path::tty_draw_line"]
    tty_draw_line = "tty-draw-line";
    #[ignore = "replaced by tty::keys::parser::key_names::bytes_from_the_terminal_read_as_named_keys and terminal_keys::a_focus_event_after_the_prefix_like_3_8"]
    tty_keys = "tty-keys";
    utf8_test = "utf8-test";
    wait_for_e = "wait-for-E";
    #[ignore = "a lost client waiting in wait-for is not freed"]
    wait_for_client_lost = "wait-for-client-lost";
    window_index_limit = "window-index-limit";
    #[ignore = "new-window accepts a name with invalid UTF-8"]
    window_ops = "window-ops";
}

/// Every script in regress/ has a test, so a script added there is not
/// left out.
#[test]
fn every_script_has_a_test() {
    let mut missing: Vec<String> = fs::read_dir(regress_dir())
        .expect("read regress/")
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_suffix(".sh")
                .map(str::to_owned)
        })
        .filter(|name| !SCRIPTS.contains(&name.as_str()))
        .collect();
    missing.sort();
    assert!(
        missing.is_empty(),
        "regress scripts without a test: {missing:?}"
    );
}
