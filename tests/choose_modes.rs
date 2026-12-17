//! The net for the drawn choose modes (choose-tree, choose-client,
//! choose-buffer and customize-mode) against tmux 3.8, for the choose modes
//! series (the Linear document "Choose modes design").
//!
//! Every case runs through the overlays net: a server of 3.8 and one of
//! this build with the same setup, each with a client attached in a pane
//! of an outer 3.8 server, the same steps on both, and then the outer
//! pane's screen with its styles, the cursor and a format of the inner
//! server. `theme` is terminal and every style the modes draw with is
//! set, so the theme colours of 3.8's modes are fixed ANSI colours.
//!
//! The sessions, windows and panes are named and their panes print a
//! fixed text. Panes run explicit commands, never a shell. The terminal
//! is 80 by 24: in a pane of 12 rows or fewer 3.8's customize mode draws
//! nothing (ENG-459, this build draws there, which
//! `customize_mode_draws_in_a_small_pane` checks). The help cases have 40
//! rows, as the help needs up to 36.
//!
//! The ignored `cases_match_base_build` runs every case on this build and
//! on `TMUX_CHOOSE_BASE_BIN`, for commits that only move choose mode
//! code.
//!
//! A case in KNOWN differs from 3.8 for the reason of its issue, and
//! must differ (unless `TMUX_SERVER_BIN` makes both sides 3.8): remove
//! it from the list in the commit that makes it match. The choose-client
//! cases are masked, as they show terminal names, times and byte counts
//! that differ between runs.

use crate::harness;
use crate::overlays::{Case, Keys, PLAIN, Pause, Resize, Run, Step, Type, outcome};

/// The theme and the styles the modes draw with.
pub(crate) const LOOK: &[&[&str]] = &[
    &["set", "-s", "theme", "terminal"],
    &["set", "-g", "mode-style", "fg=black,bg=yellow"],
    &[
        "set",
        "-g",
        "tree-mode-selection-style",
        "fg=black,bg=yellow",
    ],
    &["set", "-g", "tree-mode-border-style", "fg=blue"],
    &["set", "-g", "tree-mode-preview-style", "fg=red"],
    &["set", "-g", "status", "off"],
];

/// Session 0 with windows main and edit, session zed with a window of
/// two panes, session alpha, and three paste buffers. Every pane but the
/// first prints its name (the first prints "the pane").
const TREE: &[&[&str]] = &[
    &["rename-window", "-t", "0:0", "main"],
    &[
        "new-window",
        "-d",
        "-n",
        "edit",
        "printf 'edit pane'; exec sleep 1000",
    ],
    &[
        "new-session",
        "-d",
        "-s",
        "zed",
        "-n",
        "logs",
        "-x",
        "40",
        "-y",
        "12",
        "printf 'logs pane'; exec sleep 1000",
    ],
    &[
        "split-window",
        "-d",
        "-t",
        "zed:logs",
        "printf 'second'; exec sleep 1000",
    ],
    &[
        "new-session",
        "-d",
        "-s",
        "alpha",
        "-n",
        "work",
        "-x",
        "40",
        "-y",
        "12",
        "printf 'work pane'; exec sleep 1000",
    ],
    &["set-buffer", "-b", "first", "one line"],
    &["set-buffer", "-b", "second", "two\nlines"],
    &["set-buffer", "-b", "third", "three"],
];

/// 3.8's move key table holds the bindings of floating panes (ENG-116),
/// which this build lacks. It goes on both servers, so customize mode
/// lists the same tables.
pub(crate) const NO_MOVE_TABLE: &[&str] = &["unbind", "-q", "-a", "-T", "move"];

/// The setup of a case: the look, the tree, the move table removed,
/// messages that stay, then the case's own commands.
fn setup(own: &'static [&'static [&'static str]]) -> &'static [&'static [&'static str]] {
    LOOK.iter()
        .chain(TREE)
        .chain([NO_MOVE_TABLE, MESSAGES_STAY].iter())
        .chain(own)
        .copied()
        .collect::<Vec<_>>()
        .leak()
}

/// Messages stay until a key is pressed, so a case that ends on an
/// error shows it on both builds however long the capture takes (with
/// the default 750 ms a loaded machine captured one build's screen with
/// the message and the other's after it had gone).
const MESSAGES_STAY: &[&str] = &["set", "-g", "display-time", "0"];

/// The modes' line formats without times, which may change between the
/// runs on 3.8 and this build.
const BUFFER_FORMAT: &str = "#{buffer_size} bytes: #{buffer_sample}";

/// A case: its name, the command that opens the mode on the first pane,
/// the keys typed after, the format asked at the end and what 3.8
/// answers (the mode it is in, or the target a chosen case chose).
struct ModeCase {
    name: &'static str,
    open: &'static [&'static str],
    keys: &'static [&'static str],
    ask: &'static str,
    answer: &'static str,
    /// The terminal's rows (80 columns).
    rows: u16,
    /// Runs of digits on the screen are compared as N and runs of
    /// spaces and of ─ as one, for views that show times, process IDs
    /// and terminal names.
    mask_numbers: bool,
    /// Commands run before the client attaches, for options read only
    /// then (terminal-overrides).
    before_attach: &'static [&'static [&'static str]],
}

const fn case(
    name: &'static str,
    open: &'static [&'static str],
    keys: &'static [&'static str],
    mode: &'static str,
) -> ModeCase {
    ModeCase {
        name,
        open,
        keys,
        ask: "#{pane_mode}",
        answer: mode,
        rows: 24,
        mask_numbers: false,
        before_attach: &[],
    }
}

/// A case whose screen shows times, process IDs and terminal names,
/// which differ between the two servers: digits are compared as N and
/// runs of spaces and of ─ as one.
const fn masked(
    name: &'static str,
    open: &'static [&'static str],
    keys: &'static [&'static str],
    mode: &'static str,
) -> ModeCase {
    ModeCase {
        mask_numbers: true,
        ..case(name, open, keys, mode)
    }
}

/// A case that asks `ask` at the end and wants `answer` from 3.8, for
/// what a key changed (an option, a binding).
const fn asking(
    name: &'static str,
    open: &'static [&'static str],
    keys: &'static [&'static str],
    ask: &'static str,
    answer: &'static str,
) -> ModeCase {
    ModeCase {
        ask,
        answer,
        ..case(name, open, keys, OPTIONS_MODE)
    }
}

/// A case on a terminal of 40 rows, room for the help (36 rows in tree
/// mode, nothing is drawn in fewer).
const fn tall(
    name: &'static str,
    open: &'static [&'static str],
    keys: &'static [&'static str],
    mode: &'static str,
) -> ModeCase {
    ModeCase {
        rows: 40,
        ..case(name, open, keys, mode)
    }
}

/// The template of a chosen case, which keeps the target of the line
/// chosen, so the line the mode was on is clear from the answer as well
/// as from the screen.
const CHOSEN: &str = "set -g @chosen '%%'";

/// A case whose keys end with choosing a line of a mode opened with the
/// CHOSEN template, and the target 3.8 chooses.
const fn chosen(
    name: &'static str,
    open: &'static [&'static str],
    keys: &'static [&'static str],
    target: &'static str,
) -> ModeCase {
    ModeCase {
        name,
        open,
        keys,
        ask: "#{pane_mode}#{@chosen}",
        answer: target,
        rows: 24,
        mask_numbers: false,
        before_attach: &[],
    }
}

/// Opens the sessions tree with session 0 at six windows, more than its
/// preview shows at 80 columns (three), the fourth current, so the strip
/// starts at the end with an arrow on the left.
const MANY_WINDOWS: &[&str] = &[
    "new-window",
    "-d",
    "-t",
    "0:2",
    "-n",
    "two",
    "sleep 1000",
    ";",
    "new-window",
    "-d",
    "-t",
    "0:3",
    "-n",
    "three",
    "sleep 1000",
    ";",
    "new-window",
    "-d",
    "-t",
    "0:4",
    "-n",
    "four",
    "sleep 1000",
    ";",
    "new-window",
    "-d",
    "-t",
    "0:5",
    "-n",
    "five",
    "sleep 1000",
    ";",
    "select-window",
    "-t",
    "0:3",
    ";",
    "choose-tree",
    "-s",
    "-t",
    "0:3",
];

/// A hook set and fired once, and customize mode showing only it.
const HOOK_SET: &[&str] = &[
    "set-hook",
    "-g",
    "after-new-window",
    "display hi",
    ";",
    "new-window",
    "-d",
    "-t",
    "0:",
    ";",
    "customize-mode",
    "-f",
    "#{==:#{option_name},after-new-window}",
    "-t",
    "0:0.0",
];

/// A hook monitor and a user hook, and customize mode showing only
/// them.
const MONITOR_SET: &[&str] = &[
    "set-hook",
    "-g",
    "-B",
    "@mon::#{session_name}",
    "display x",
    ";",
    "set-hook",
    "-g",
    "@usr",
    "display y",
    ";",
    "customize-mode",
    "-f",
    "#{m:@*,#{option_name}}",
    "-t",
    "0:0.0",
];

/// Customize mode showing only user options (none are set).
const USER_OPTIONS: &[&str] = &[
    "customize-mode",
    "-f",
    "#{m:@*,#{option_name}}",
    "-t",
    "0:0.0",
];

/// Customize mode with -y showing only renumber-windows, set globally and
/// in session 0.
const RENUMBER_SET: &[&str] = &[
    "set",
    "-g",
    "renumber-windows",
    "on",
    ";",
    "set",
    "-t",
    "0",
    "renumber-windows",
    "on",
    ";",
    "customize-mode",
    "-y",
    "-f",
    "#{==:#{option_name},renumber-windows}",
    "-t",
    "0:0.0",
];

/// Customize mode showing user-keys, an array option, with two items.
const ARRAY_SHOWN: &[&str] = &[
    "set",
    "-s",
    "user-keys[0]",
    "aa",
    ";",
    "set",
    "-s",
    "user-keys[1]",
    "bb",
    ";",
    "customize-mode",
    "-f",
    "#{==:#{option_name},user-keys}",
    "-t",
    "0:0.0",
];

/// base-index changed and F12 bound in the root table, and customize mode
/// showing the index options and F12.
const CHANGED_SHOWN: &[&str] = &[
    "set",
    "-g",
    "base-index",
    "1",
    ";",
    "bind",
    "-n",
    "F12",
    "display",
    "x",
    ";",
    "customize-mode",
    "-f",
    "#{||:#{m:*-index,#{option_name}},#{==:#{key},F12}}",
    "-t",
    "0:0.0",
];

/// Customize mode showing only F11 in the key tables.
const F11_SHOWN: &[&str] = &["customize-mode", "-f", "#{==:#{key},F11}", "-t", "0:0.0"];

/// Variables set, hidden and removed in the global environment, one set
/// in session 0 too, and customize mode showing only them.
const ENVIRONMENT_SET: &[&str] = &[
    "set-environment",
    "-g",
    "TESTA",
    "one",
    ";",
    "set-environment",
    "-gh",
    "TESTB",
    "two",
    ";",
    "set-environment",
    "-gr",
    "TESTC",
    ";",
    "set-environment",
    "-t",
    "0",
    "TESTA",
    "local",
    ";",
    "set-environment",
    "-t",
    "0",
    "-r",
    "TESTD",
    ";",
    "customize-mode",
    "-f",
    "#{m:TEST*,#{environment_name}}",
    "-t",
    "0:0.0",
];

const TREE_MODE: &str = "tree-mode";
const BUFFER_MODE: &str = "buffer-mode";
const OPTIONS_MODE: &str = "options-mode";
const CLIENT_MODE: &str = "client-mode";

/// Every case. The terminal is 80 by 24: in a pane of 12 rows or fewer
/// 3.8's customize mode draws nothing (ENG-459).
const CASES: &[ModeCase] = &[
    case(
        "tree_of_sessions",
        &["choose-tree", "-s", "-t", "0:0.0"],
        &[],
        TREE_MODE,
    ),
    case(
        "tree_of_windows",
        &["choose-tree", "-w", "-t", "0:0.0"],
        &[],
        TREE_MODE,
    ),
    case(
        "tree_expanded",
        &["choose-tree", "-t", "0:0.0"],
        &["M-+"],
        TREE_MODE,
    ),
    case(
        "tree_collapsed",
        &["choose-tree", "-t", "0:0.0"],
        &["M-+", "M--"],
        TREE_MODE,
    ),
    case(
        "tree_moved_down_and_collapsed",
        &["choose-tree", "-t", "0:0.0"],
        &["j", "j", "-", "Down"],
        TREE_MODE,
    ),
    case(
        "tree_expanded_with_right",
        &["choose-tree", "-s", "-t", "0:0.0"],
        &["j", "Right", "l", "l"],
        TREE_MODE,
    ),
    case(
        "tree_left_to_the_parent",
        &["choose-tree", "-t", "0:0.0"],
        &["M-+", "j", "j", "h", "h"],
        TREE_MODE,
    ),
    case(
        "tree_wrapped_up",
        &["choose-tree", "-s", "-t", "0:0.0"],
        &["k", "Up"],
        TREE_MODE,
    ),
    case(
        "tree_end_and_home",
        &["choose-tree", "-t", "0:0.0"],
        &["M-+", "G", "k", "g", "j"],
        TREE_MODE,
    ),
    case(
        "tree_pages",
        &["choose-tree", "-t", "0:0.0"],
        &["M-+", "C-f", "PageDown", "C-b"],
        TREE_MODE,
    ),
    case(
        "tree_tagged",
        &["choose-tree", "-s", "-t", "0:0.0"],
        &["t", "j", "t"],
        TREE_MODE,
    ),
    case(
        "tree_tagged_child_untags_parent",
        &["choose-tree", "-t", "0:0.0"],
        &["t", "j", "t", "j", "t"],
        TREE_MODE,
    ),
    case(
        "tree_all_tagged",
        &["choose-tree", "-t", "0:0.0"],
        &["C-t"],
        TREE_MODE,
    ),
    case(
        "tree_all_untagged",
        &["choose-tree", "-t", "0:0.0"],
        &["C-t", "T"],
        TREE_MODE,
    ),
    case(
        "tree_without_preview",
        &["choose-tree", "-N", "-t", "0:0.0"],
        &[],
        TREE_MODE,
    ),
    case(
        "tree_preview_toggled",
        &["choose-tree", "-t", "0:0.0"],
        &["v"],
        TREE_MODE,
    ),
    case(
        "tree_zoomed",
        &["choose-tree", "-Z", "-w", "-t", "0:0.0"],
        &[],
        TREE_MODE,
    ),
    case(
        "tree_filtered",
        &[
            "choose-tree",
            "-f",
            "#{==:#{session_name},zed}",
            "-t",
            "0:0.0",
        ],
        &[],
        TREE_MODE,
    ),
    case(
        "tree_filtered_to_nothing",
        &["choose-tree", "-f", "#{==:1,0}", "-t", "0:0.0"],
        &[],
        TREE_MODE,
    ),
    case(
        "tree_filter_typed",
        &["choose-tree", "-t", "0:0.0"],
        &["f", "#{m:*l*,#{session_name}}", "Enter"],
        TREE_MODE,
    ),
    case(
        "tree_searched",
        &["choose-tree", "-w", "-t", "0:0.0"],
        &["C-s", "work", "Enter"],
        TREE_MODE,
    ),
    case(
        "tree_searched_again",
        &["choose-tree", "-t", "0:0.0"],
        &["/", "pane", "Enter", "n", "n"],
        TREE_MODE,
    ),
    case(
        "tree_searched_back",
        &["choose-tree", "-t", "0:0.0"],
        &["/", "e", "Enter", "N", "N"],
        TREE_MODE,
    ),
    case(
        "tree_searched_in_a_collapsed_tree",
        &["choose-tree", "-s", "-t", "0:0.0"],
        &["/", "logs", "Enter"],
        TREE_MODE,
    ),
    case(
        "tree_sorted_by_name",
        &["choose-tree", "-t", "0:0.0"],
        &["O"],
        TREE_MODE,
    ),
    case(
        "tree_reversed",
        &["choose-tree", "-t", "0:0.0"],
        &["r"],
        TREE_MODE,
    ),
    case(
        "tree_window_swapped",
        &["choose-tree", "-t", "0:0.0"],
        &["j", "J"],
        TREE_MODE,
    ),
    case(
        "tree_chosen_by_key",
        &["choose-tree", "-s", "-t", "0:0.0"],
        &["2"],
        "",
    ),
    case(
        "tree_with_a_format",
        &[
            "choose-tree",
            "-w",
            "-F",
            "#[fg=green]#{window_name}#[default] #{window_panes}",
            "-t",
            "0:0.0",
        ],
        &[],
        TREE_MODE,
    ),
    case(
        "tree_preview_in_default_style",
        &[
            "set",
            "-gu",
            "tree-mode-preview-style",
            ";",
            "choose-tree",
            "-s",
            "-t",
            "0:0.0",
        ],
        &[],
        TREE_MODE,
    ),
    case(
        "tree_preview_of_panes_in_default_style",
        &[
            "set",
            "-gu",
            "tree-mode-preview-style",
            ";",
            "choose-tree",
            "-w",
            "-t",
            "0:0.0",
        ],
        &["j", "j", "j"],
        TREE_MODE,
    ),
    case(
        "tree_preview_format_set",
        &[
            "set",
            "-g",
            "tree-mode-preview-format",
            "#[bold]#{window_name}/#{window_panes}",
            ";",
            "choose-tree",
            "-s",
            "-t",
            "0:0.0",
        ],
        &[],
        TREE_MODE,
    ),
    case(
        "tree_preview_format_empty",
        &[
            "set",
            "-g",
            "tree-mode-preview-format",
            "",
            ";",
            "choose-tree",
            "-s",
            "-t",
            "0:0.0",
        ],
        &[],
        TREE_MODE,
    ),
    case(
        "tree_preview_label_trimmed",
        &[
            "set",
            "-g",
            "tree-mode-preview-format",
            "a label much wider than the picture of a window",
            ";",
            "choose-tree",
            "-s",
            "-t",
            "0:0.0",
        ],
        &[],
        TREE_MODE,
    ),
    case("tree_preview_of_many_windows", MANY_WINDOWS, &[], TREE_MODE),
    case(
        "tree_preview_scrolled_both_ways",
        MANY_WINDOWS,
        &["<", "<", ">"],
        TREE_MODE,
    ),
    case(
        "tree_preview_scrolled_past_the_left",
        MANY_WINDOWS,
        &["<", "<", "<", "<", "<", "<", "<"],
        TREE_MODE,
    ),
    case(
        "tree_with_a_job_in_the_format",
        &[
            "choose-tree",
            "-t",
            "0:0.0",
            "-F",
            "#{?pane_format,[#(echo #{pane_id})],#{?window_format,[#(echo #{window_id})],}}",
        ],
        &["M-+", "j", "k"],
        TREE_MODE,
    ),
    masked(
        "tree_info_of_a_session",
        &["choose-tree", "-s", "-t", "0:0.0"],
        &["i"],
        TREE_MODE,
    ),
    masked(
        "tree_info_of_a_window",
        &["choose-tree", "-w", "-t", "0:0.0"],
        &["M-+", "j", "i"],
        TREE_MODE,
    ),
    // 40 rows show every line of a pane's info.
    ModeCase {
        rows: 40,
        ..masked(
            "tree_info_of_a_pane",
            &["choose-tree", "-t", "0:0.0"],
            &["j", "i"],
            TREE_MODE,
        )
    },
    masked(
        "tree_info_cut_at_the_bottom",
        &["choose-tree", "-t", "0:0.0"],
        &["i"],
        TREE_MODE,
    ),
    masked(
        "tree_info_toggled_back",
        &["choose-tree", "-t", "0:0.0"],
        &["i", "i"],
        TREE_MODE,
    ),
    case("tree_quit", &["choose-tree", "-t", "0:0.0"], &["q"], ""),
    case(
        "buffers",
        &["choose-buffer", "-F", BUFFER_FORMAT, "-t", "0:0.0"],
        &[],
        BUFFER_MODE,
    ),
    case(
        "buffers_by_name",
        &[
            "choose-buffer",
            "-O",
            "name",
            "-F",
            BUFFER_FORMAT,
            "-t",
            "0:0.0",
        ],
        &["j"],
        BUFFER_MODE,
    ),
    case(
        "buffers_deleted",
        &["choose-buffer", "-F", BUFFER_FORMAT, "-t", "0:0.0"],
        &["j", "d"],
        BUFFER_MODE,
    ),
    case(
        "buffers_tagged_and_deleted",
        &["choose-buffer", "-F", BUFFER_FORMAT, "-t", "0:0.0"],
        &["t", "t", "D"],
        BUFFER_MODE,
    ),
    case(
        "buffers_big_preview",
        &[
            "choose-buffer",
            "-N",
            "-N",
            "-F",
            BUFFER_FORMAT,
            "-t",
            "0:0.0",
        ],
        &[],
        BUFFER_MODE,
    ),
    case(
        "buffers_preview_to_big",
        &["choose-buffer", "-N", "-F", BUFFER_FORMAT, "-t", "0:0.0"],
        &["v"],
        BUFFER_MODE,
    ),
    case(
        "buffers_preview_big_to_normal",
        &["choose-buffer", "-N", "-F", BUFFER_FORMAT, "-t", "0:0.0"],
        &["v", "v"],
        BUFFER_MODE,
    ),
    case(
        "buffers_preview_normal_to_off",
        &["choose-buffer", "-F", BUFFER_FORMAT, "-t", "0:0.0"],
        &["v"],
        BUFFER_MODE,
    ),
    tall(
        "buffers_help",
        &["choose-buffer", "-F", BUFFER_FORMAT, "-t", "0:0.0"],
        &["F1"],
        BUFFER_MODE,
    ),
    tall(
        "buffers_help_with_c_h",
        &["choose-buffer", "-N", "-F", BUFFER_FORMAT, "-t", "0:0.0"],
        &["C-h"],
        BUFFER_MODE,
    ),
    tall(
        "buffers_help_closed_by_a_key",
        &["choose-buffer", "-F", BUFFER_FORMAT, "-t", "0:0.0"],
        &["F1", "j"],
        BUFFER_MODE,
    ),
    tall(
        "buffers_help_closed_by_q",
        &["choose-buffer", "-F", BUFFER_FORMAT, "-t", "0:0.0"],
        &["F1", "q"],
        BUFFER_MODE,
    ),
    // The help needs 30 rows here, so nothing shows in 24.
    case(
        "buffers_help_too_big",
        &["choose-buffer", "-F", BUFFER_FORMAT, "-t", "0:0.0"],
        &["F1"],
        BUFFER_MODE,
    ),
    tall(
        "tree_help",
        &["choose-tree", "-t", "0:0.0"],
        &["F1"],
        TREE_MODE,
    ),
    tall(
        "customize_help",
        &["customize-mode", "-t", "0:0.0"],
        &["F1"],
        OPTIONS_MODE,
    ),
    case(
        "customize_mode",
        &[
            "customize-mode",
            "-f",
            "#{m:*-index,#{option_name}}",
            "-t",
            "0:0.0",
        ],
        &[],
        OPTIONS_MODE,
    ),
    case(
        "customize_mode_moved",
        &[
            "customize-mode",
            "-f",
            "#{m:*-index,#{option_name}}",
            "-t",
            "0:0.0",
        ],
        &["j", "j", "j", "-"],
        OPTIONS_MODE,
    ),
    case(
        "customize_flag_toggled",
        &[
            "customize-mode",
            "-f",
            "#{==:#{option_name},renumber-windows}",
            "-t",
            "0:0.0",
        ],
        &["j", "l", "j", "Enter"],
        OPTIONS_MODE,
    ),
    case(
        "customize_option_reset",
        &[
            "customize-mode",
            "-f",
            "#{==:#{option_name},renumber-windows}",
            "-t",
            "0:0.0",
        ],
        &["j", "l", "j", "Enter", "d", "y"],
        OPTIONS_MODE,
    ),
    case(
        "customize_option_set",
        &[
            "customize-mode",
            "-f",
            "#{==:#{option_name},status-left-length}",
            "-t",
            "0:0.0",
        ],
        &["j", "l", "j", "Enter", "C-u", "42", "Enter"],
        OPTIONS_MODE,
    ),
    // A filter that matches nothing walks every key binding (3.8
    // looped for ever there before de086f98).
    case(
        "customize_filtered_to_nothing",
        &["customize-mode", "-f", "#{==:1,0}", "-t", "0:0.0"],
        &[],
        OPTIONS_MODE,
    ),
    // Enter on a choice option moves it to the next choice, after the
    // last back to the first, and w does it for the window.
    case(
        "customize_choice_toggled",
        &[
            "customize-mode",
            "-f",
            "#{m:status-*,#{option_name}}",
            "-t",
            "0:0.0",
        ],
        &["M-+", "C-s", "status-position", "Enter", "Enter"],
        OPTIONS_MODE,
    ),
    case(
        "customize_choice_wraps",
        &[
            "set",
            "-g",
            "mode-keys",
            "vi",
            ";",
            "customize-mode",
            "-f",
            "#{==:#{option_name},mode-keys}",
            "-t",
            "0:0.0",
        ],
        &["M-+", "C-s", "mode-keys", "Enter", "Enter"],
        OPTIONS_MODE,
    ),
    case(
        "customize_choice_toggled_for_the_window",
        &[
            "customize-mode",
            "-f",
            "#{==:#{option_name},mode-keys}",
            "-t",
            "0:0.0",
        ],
        &["M-+", "C-s", "mode-keys", "Enter", "w"],
        OPTIONS_MODE,
    ),
    // Every variable an option's line has, for options set in each
    // tree, an array and options with a unit. The filter keeps some of
    // them.
    case(
        "customize_option_variables",
        &[
            "set",
            "-t",
            "0",
            "display-time",
            "900",
            ";",
            "set",
            "-w",
            "-t",
            "0:0",
            "mode-keys",
            "vi",
            ";",
            "set",
            "-p",
            "-t",
            "0:0.0",
            "remain-on-exit",
            "on",
            ";",
            "customize-mode",
            "-F",
            "#{option_scope}|#{option_is_global}|#{option_is_array}|#{option_unit}|#{option_is_hook}|#{option_value}",
            "-f",
            "#{||:#{m:*-time,#{option_name}},#{||:#{==:#{option_name},mode-keys},#{||:#{==:#{option_name},remain-on-exit},#{==:#{option_name},command-alias}}}}",
            "-t",
            "0:0.0",
        ],
        &["M-+"],
        OPTIONS_MODE,
    ),
    // A key's line: the note of the binding before stays for one
    // without a note, as 3.8 adds key_note only when there is one.
    case(
        "customize_key_variables",
        &[
            "bind",
            "-T",
            "mytable",
            "a",
            "display a",
            ";",
            "bind",
            "-N",
            "has a note",
            "-T",
            "mytable",
            "b",
            "display b",
            ";",
            "bind",
            "-T",
            "mytable",
            "c",
            "display c",
            ";",
            "customize-mode",
            "-F",
            "#{is_option}#{is_key}#{is_environment}:#{key}:#{key_note}",
            "-f",
            "#{||:#{==:#{is_key},0},#{m:*note*,#{key_note}}}",
            "-t",
            "0:0.0",
        ],
        &["C-s", "mytable", "Enter", "Right"],
        OPTIONS_MODE,
    ),
    // A command that is not UTF-8 in a key's Command line and preview.
    case(
        "customize_key_command_not_utf8",
        &[
            "bind",
            "-T",
            "mytable",
            "a",
            "display \"x\\377y\"",
            ";",
            "customize-mode",
            "-t",
            "0:0.0",
        ],
        &["C-s", "mytable", "Enter", "Right", "Down", "Right", "Down"],
        OPTIONS_MODE,
    ),
    // Every variable an environment's line has.
    case(
        "customize_environment_variables",
        &[
            "set-environment",
            "-g",
            "TESTA",
            "one",
            ";",
            "set-environment",
            "-gh",
            "TESTB",
            "two",
            ";",
            "set-environment",
            "-gr",
            "TESTC",
            ";",
            "set-environment",
            "-t",
            "0",
            "TESTA",
            "local",
            ";",
            "customize-mode",
            "-F",
            "#{environment_scope}|#{environment_is_global}|#{environment_hidden}|#{environment_removed}|#{environment_value}",
            "-f",
            "#{m:TEST*,#{environment_name}}",
            "-t",
            "0:0.0",
        ],
        &["M-+"],
        OPTIONS_MODE,
    ),
    // A hook that fired once: its category, the hook and its command
    // with the fire count (the time masked).
    masked(
        "customize_hook",
        HOOK_SET,
        &["M-+", "C-s", "after-new-window", "Enter"],
        OPTIONS_MODE,
    ),
    masked(
        "customize_hook_command",
        HOOK_SET,
        &["M-+", "C-s", "after-new-window", "Enter", "j"],
        OPTIONS_MODE,
    ),
    // The keys on variables: set where it is, set globally, unset, and
    // a new one in each environment.
    case(
        "customize_environment_set",
        ENVIRONMENT_SET,
        &["M-+", "C-s", "TESTB", "Enter", "s", "C-u", "new", "Enter"],
        OPTIONS_MODE,
    ),
    case(
        "customize_environment_removed_set",
        ENVIRONMENT_SET,
        &["M-+", "C-s", "TESTD", "Enter", "s", "back", "Enter"],
        OPTIONS_MODE,
    ),
    case(
        "customize_environment_set_globally",
        ENVIRONMENT_SET,
        &["M-+", "C-s", "TESTD", "Enter", "S", "glob", "Enter"],
        OPTIONS_MODE,
    ),
    case(
        "customize_environment_prompt",
        ENVIRONMENT_SET,
        &["M-+", "C-s", "TESTD", "Enter", "S"],
        OPTIONS_MODE,
    ),
    case(
        "customize_environment_unset",
        ENVIRONMENT_SET,
        &["M-+", "C-s", "TESTB", "Enter", "u", "y"],
        OPTIONS_MODE,
    ),
    case(
        "customize_environment_added",
        ENVIRONMENT_SET,
        &[
            "M-+",
            "C-s",
            "Global Env",
            "Enter",
            "s",
            "TESTE=five",
            "Enter",
        ],
        OPTIONS_MODE,
    ),
    case(
        "customize_environment_cleared",
        ENVIRONMENT_SET,
        &["M-+", "C-s", "Session Env", "Enter", "s", "-TESTA", "Enter"],
        OPTIONS_MODE,
    ),
    case(
        "customize_environment_not_added",
        ENVIRONMENT_SET,
        &["M-+", "C-s", "Global Env", "Enter", "s", "TESTE", "Enter"],
        OPTIONS_MODE,
    ),
    case(
        "customize_environment_reset_refused",
        ENVIRONMENT_SET,
        &["M-+", "C-s", "TESTB", "Enter", "d"],
        OPTIONS_MODE,
    ),
    // New user options and hooks, and the errors.
    asking(
        "customize_user_option_added",
        USER_OPTIONS,
        &["s", "new one", "Enter", "M-+"],
        "#{pane_mode}#{@new}",
        "options-modeone",
    ),
    asking(
        "customize_user_option_without_value",
        USER_OPTIONS,
        &["s", "new", "Enter"],
        "#{pane_mode}#{@new}",
        "options-mode",
    ),
    asking(
        "customize_user_option_without_at",
        USER_OPTIONS,
        &["s", "BSpace", "new one", "Enter"],
        "#{pane_mode}#{@new}",
        "options-mode",
    ),
    case(
        "customize_user_option_prompt",
        USER_OPTIONS,
        &["j", "s"],
        OPTIONS_MODE,
    ),
    asking(
        "customize_user_hook_added",
        USER_OPTIONS,
        &[
            "C-s",
            "Session Hooks",
            "Enter",
            "s",
            "ev display z",
            "Enter",
            "M-+",
        ],
        "#{pane_mode}#{@ev}",
        "options-modedisplay z",
    ),
    case(
        "customize_user_hook_unset",
        MONITOR_SET,
        &["M-+", "C-s", "@usr", "Enter", "u", "y"],
        OPTIONS_MODE,
    ),
    // a moves an array item to another key.
    case(
        "customize_array_key_moved",
        ARRAY_SHOWN,
        &["M-+", "j", "Right", "j", "j", "a", "C-u", "9", "Enter"],
        OPTIONS_MODE,
    ),
    case(
        "customize_array_key_taken",
        ARRAY_SHOWN,
        &["M-+", "j", "Right", "j", "j", "a", "C-u", "0", "Enter"],
        OPTIONS_MODE,
    ),
    case(
        "customize_array_item_added",
        ARRAY_SHOWN,
        &["M-+", "j", "s", "cc", "Enter", "Right"],
        OPTIONS_MODE,
    ),
    // C hides what is at its default, H what is global.
    case(
        "customize_defaults_hidden",
        CHANGED_SHOWN,
        &["C", "M-+"],
        OPTIONS_MODE,
    ),
    case(
        "customize_defaults_shown_again",
        CHANGED_SHOWN,
        &["C", "C", "M-+"],
        OPTIONS_MODE,
    ),
    case(
        "customize_defaults_and_globals_hidden",
        CHANGED_SHOWN,
        &["C", "H", "M-+"],
        OPTIONS_MODE,
    ),
    case(
        "customize_defaults_hidden_with_nothing_left",
        F11_SHOWN,
        &["C"],
        OPTIONS_MODE,
    ),
    // A new key binding, and the errors.
    asking(
        "customize_key_added",
        F11_SHOWN,
        &[
            "C-s",
            "root",
            "Enter",
            "s",
            "F11 set -g @k yes",
            "Enter",
            "M-+",
        ],
        "#{pane_mode}#{@k}",
        "options-mode",
    ),
    case(
        "customize_key_unknown",
        F11_SHOWN,
        &["C-s", "root", "Enter", "s", "Fx1 display", "Enter"],
        OPTIONS_MODE,
    ),
    case(
        "customize_key_without_command",
        F11_SHOWN,
        &["C-s", "root", "Enter", "s", "F11 ", "Enter"],
        OPTIONS_MODE,
    ),
    // Values that the option refuses, s, S and w on options and keys,
    // and the tagged forms of d and u.
    case(
        "customize_option_refused",
        &[
            "customize-mode",
            "-f",
            "#{==:#{option_name},status-left-length}",
            "-t",
            "0:0.0",
        ],
        &["j", "l", "j", "Enter", "C-u", "abc", "Enter"],
        OPTIONS_MODE,
    ),
    case(
        "customize_option_set_globally",
        CHANGED_SHOWN,
        &[
            "M-+",
            "C-s",
            "base-index",
            "Enter",
            "S",
            "C-u",
            "5",
            "Enter",
        ],
        OPTIONS_MODE,
    ),
    case(
        "customize_option_set_for_the_window",
        CHANGED_SHOWN,
        &[
            "M-+",
            "C-s",
            "pane-base-index",
            "Enter",
            "w",
            "C-u",
            "2",
            "Enter",
        ],
        OPTIONS_MODE,
    ),
    case(
        "customize_key_command_set",
        CHANGED_SHOWN,
        &[
            "M-+",
            "C-s",
            "Command",
            "Enter",
            "s",
            "C-u",
            "display y",
            "Enter",
        ],
        OPTIONS_MODE,
    ),
    case(
        "customize_key_note_set",
        CHANGED_SHOWN,
        &["M-+", "C-s", "Note", "Enter", "s", "a note", "Enter"],
        OPTIONS_MODE,
    ),
    // e edits the line's value in an editor in a modal pane: an option,
    // a key's command or note, a variable. The editor's newline is
    // dropped, a value that does not take is dropped without a word.
    case(
        "customize_option_edited",
        &[
            "set",
            "-g",
            "editor",
            "printf '42\\n' >",
            ";",
            "customize-mode",
            "-f",
            "#{==:#{option_name},status-left-length}",
            "-t",
            "0:0.0",
        ],
        &["j", "l", "j", "e"],
        OPTIONS_MODE,
    ),
    masked(
        "customize_option_edit_refused",
        &[
            "set",
            "-g",
            "editor",
            "printf 'many\\n' >",
            ";",
            "customize-mode",
            "-f",
            "#{==:#{option_name},status-left-length}",
            "-t",
            "0:0.0",
        ],
        &["j", "l", "j", "e"],
        OPTIONS_MODE,
    ),
    // A flag is not edited.
    case(
        "customize_flag_not_edited",
        &[
            "set",
            "-g",
            "editor",
            "printf 'off\\n' >",
            ";",
            "customize-mode",
            "-f",
            "#{==:#{option_name},renumber-windows}",
            "-t",
            "0:0.0",
        ],
        &["j", "l", "j", "e"],
        OPTIONS_MODE,
    ),
    case(
        "customize_key_command_edited",
        &[
            "set",
            "-g",
            "editor",
            "printf 'display y\\n' >",
            ";",
            "bind",
            "-n",
            "F12",
            "display",
            "x",
            ";",
            "customize-mode",
            "-f",
            "#{==:#{key},F12}",
            "-t",
            "0:0.0",
        ],
        &["M-+", "C-s", "Command", "Enter", "e"],
        OPTIONS_MODE,
    ),
    case(
        "customize_key_note_edited",
        &[
            "set",
            "-g",
            "editor",
            "printf 'a note\\n' >",
            ";",
            "bind",
            "-n",
            "F12",
            "display",
            "x",
            ";",
            "customize-mode",
            "-f",
            "#{==:#{key},F12}",
            "-t",
            "0:0.0",
        ],
        &["M-+", "C-s", "Note", "Enter", "e"],
        OPTIONS_MODE,
    ),
    // A lone newline takes the note away.
    case(
        "customize_key_note_cleared",
        &[
            "set",
            "-g",
            "editor",
            "printf '\\n' >",
            ";",
            "bind",
            "-n",
            "-N",
            "old note",
            "F12",
            "display",
            "x",
            ";",
            "customize-mode",
            "-f",
            "#{==:#{key},F12}",
            "-t",
            "0:0.0",
        ],
        &["M-+", "C-s", "Note", "Enter", "e"],
        OPTIONS_MODE,
    ),
    case(
        "customize_environment_edited",
        &[
            "set",
            "-g",
            "editor",
            "printf 'new\\n' >",
            ";",
            "set-environment",
            "-gh",
            "TESTB",
            "two",
            ";",
            "customize-mode",
            "-f",
            "#{m:TEST*,#{environment_name}}",
            "-t",
            "0:0.0",
        ],
        &["M-+", "C-s", "TESTB", "Enter", "e"],
        OPTIONS_MODE,
    ),
    // The editor is a modal pane: the keys after e go to it, and the
    // mode waits under it with a box that says so.
    masked(
        "customize_waiting_for_editor",
        &[
            "set",
            "-g",
            "editor",
            "sh -c 'exec sleep 1000' sh",
            ";",
            "customize-mode",
            "-f",
            "#{==:#{option_name},status-left-length}",
            "-t",
            "0:0.0",
        ],
        &["j", "l", "j", "e", "j", "e"],
        "",
    ),
    case(
        "customize_key_repeat_toggled",
        CHANGED_SHOWN,
        &["M-+", "C-s", "Repeat", "Enter", "s"],
        OPTIONS_MODE,
    ),
    case(
        "customize_key_reset",
        CHANGED_SHOWN,
        &["M-+", "C-s", "12", "Enter", "d", "y"],
        OPTIONS_MODE,
    ),
    case(
        "customize_key_unset",
        CHANGED_SHOWN,
        &["M-+", "C-s", "12", "Enter", "u", "y"],
        OPTIONS_MODE,
    ),
    case(
        "customize_tagged_reset",
        CHANGED_SHOWN,
        &[
            "M-+",
            "C-s",
            "base-index",
            "Enter",
            "t",
            "C-s",
            "12",
            "Enter",
            "t",
            "D",
            "y",
        ],
        OPTIONS_MODE,
    ),
    case(
        "customize_tagged_unset",
        CHANGED_SHOWN,
        &[
            "M-+",
            "C-s",
            "base-index",
            "Enter",
            "t",
            "C-s",
            "12",
            "Enter",
            "t",
            "U",
            "y",
        ],
        OPTIONS_MODE,
    ),
    // -y answers the confirm prompts, d resets every tree.
    asking(
        "customize_unset_without_asking",
        RENUMBER_SET,
        &["M-+", "j", "j", "u"],
        "#{pane_mode}#{renumber-windows}",
        "options-mode1",
    ),
    asking(
        "customize_reset_in_every_tree",
        RENUMBER_SET,
        &["M-+", "j", "j", "d"],
        "#{pane_mode}#{renumber-windows}",
        "options-mode0",
    ),
    // A monitor and a user hook in the hook categories.
    masked("customize_monitor", MONITOR_SET, &["M-+"], OPTIONS_MODE),
    masked(
        "customize_monitor_shown",
        MONITOR_SET,
        &["M-+", "C-s", "@mon", "Enter"],
        OPTIONS_MODE,
    ),
    masked(
        "customize_user_hook_shown",
        MONITOR_SET,
        &["M-+", "C-s", "@usr", "Enter"],
        OPTIONS_MODE,
    ),
    // Variables set, hidden and removed, globally and in the session.
    case(
        "customize_environment",
        ENVIRONMENT_SET,
        &["M-+"],
        OPTIONS_MODE,
    ),
    case(
        "customize_environment_hidden",
        ENVIRONMENT_SET,
        &["M-+", "C-s", "TESTB", "Enter"],
        OPTIONS_MODE,
    ),
    case(
        "customize_environment_removed",
        ENVIRONMENT_SET,
        &["M-+", "C-s", "TESTC", "Enter"],
        OPTIONS_MODE,
    ),
    case(
        "customize_environment_of_the_session",
        ENVIRONMENT_SET,
        &["M-+", "G", "k"],
        OPTIONS_MODE,
    ),
    chosen(
        "tree_search_in_lower_case",
        &[
            "rename-window",
            "-t",
            "zed:0",
            "Logs",
            ";",
            "choose-tree",
            "-w",
            "-t",
            "0:0.0",
            CHOSEN,
        ],
        &["/", "logs", "Enter", "Enter"],
        "=zed:0.",
    ),
    chosen(
        "tree_search_with_upper_case",
        &[
            "rename-window",
            "-t",
            "zed:0",
            "Logs",
            ";",
            "choose-tree",
            "-w",
            "-t",
            "0:0.0",
            CHOSEN,
        ],
        &["/", "lOGS", "Enter", "Enter"],
        "=0:0.",
    ),
    chosen(
        "tree_filter_cleared",
        &[
            "choose-tree",
            "-s",
            "-f",
            "#{==:#{session_name},zed}",
            "-t",
            "0:0.0",
            CHOSEN,
        ],
        &["c", "g", "Enter"],
        "=0:",
    ),
    case(
        "buffers_gone_closed_by_a_key",
        &[
            "choose-buffer",
            "-t",
            "0:0.0",
            ";",
            "delete-buffer",
            "-b",
            "first",
            ";",
            "delete-buffer",
            "-b",
            "second",
            ";",
            "delete-buffer",
            "-b",
            "third",
        ],
        &["j"],
        "",
    ),
    case(
        "tree_killed_without_asking",
        &["choose-tree", "-y", "-w", "-t", "0:0.0"],
        &["j", "x"],
        TREE_MODE,
    ),
    case(
        "tree_tagged_killed_without_asking",
        &["choose-tree", "-y", "-w", "-t", "0:0.0"],
        &["j", "t", "j", "j", "t", "X"],
        TREE_MODE,
    ),
    // -h leaves the mode's own pane out of the tree and the previews.
    case(
        "tree_without_its_own_pane",
        &["choose-tree", "-h", "-t", "0:0.0"],
        &["j"],
        TREE_MODE,
    ),
    case(
        "tree_without_its_own_pane_in_a_window_preview",
        &["choose-tree", "-h", "-w", "-t", "0:0.0"],
        &[],
        TREE_MODE,
    ),
    case(
        "tree_without_its_own_pane_in_a_session_preview",
        &["choose-tree", "-h", "-s", "-t", "0:0.0"],
        &[],
        TREE_MODE,
    ),
    // Client mode lists the client attached in the outer pane. Its
    // terminal name, times and byte counts differ between runs.
    masked(
        "client_in_default_style",
        &["choose-client", "-t", "0:0.0"],
        &[],
        CLIENT_MODE,
    ),
    masked(
        "client_info",
        &["choose-client", "-i", "-t", "0:0.0"],
        &[],
        CLIENT_MODE,
    ),
    // The preview copies the client's status line where it has it.
    masked(
        "client_status_line_at_the_bottom",
        &[
            "set",
            "-g",
            "status",
            "on",
            ";",
            "choose-client",
            "-t",
            "0:0.0",
        ],
        &[],
        CLIENT_MODE,
    ),
    masked(
        "client_status_line_at_the_top",
        &[
            "set",
            "-g",
            "status",
            "on",
            ";",
            "set",
            "-g",
            "status-position",
            "top",
            ";",
            "choose-client",
            "-t",
            "0:0.0",
        ],
        &[],
        CLIENT_MODE,
    ),
    // D with nothing tagged and d with a modifier do nothing.
    ModeCase {
        ask: "#{pane_mode}#{session_attached}",
        answer: "client-mode1",
        ..masked(
            "client_nothing_detached",
            &["choose-client", "-t", "0:0.0"],
            &["D", "M-d"],
            CLIENT_MODE,
        )
    },
    // 52 rows show every line of a client's info.
    ModeCase {
        rows: 52,
        ..masked(
            "client_info_in_full",
            &["choose-client", "-i", "-t", "0:0.0"],
            &[],
            CLIENT_MODE,
        )
    },
    // An Ms that writes nothing is taken out (ENG-178): both clipboard
    // lines say it is invalid.
    ModeCase {
        rows: 52,
        before_attach: &[&["set", "-as", "terminal-overrides", ",*:Ms"]],
        ..masked(
            "client_info_with_an_invalid_ms",
            &["choose-client", "-i", "-t", "0:0.0"],
            &[],
            CLIENT_MODE,
        )
    },
    // Without Ms they say it is missing.
    ModeCase {
        rows: 52,
        before_attach: &[&["set", "-as", "terminal-overrides", ",*:Ms@"]],
        ..masked(
            "client_info_without_ms",
            &["choose-client", "-i", "-t", "0:0.0"],
            &[],
            CLIENT_MODE,
        )
    },
    masked(
        "client_info_toggled",
        &["choose-client", "-t", "0:0.0"],
        &["i"],
        CLIENT_MODE,
    ),
    masked(
        "client_info_toggled_back",
        &["choose-client", "-i", "-t", "0:0.0"],
        &["i"],
        CLIENT_MODE,
    ),
    // The client shows the mode's pane, which -h leaves out: its last
    // pane instead, or nothing.
    masked(
        "client_without_its_own_pane",
        &["choose-client", "-h", "-t", "0:0.0"],
        &[],
        CLIENT_MODE,
    ),
    masked(
        "client_without_its_own_pane_shows_the_last",
        &[
            "split-window",
            "-h",
            "-d",
            "-t",
            "0:0",
            "printf 'second pane'; exec sleep 1000",
            ";",
            "select-pane",
            "-t",
            "0:0.1",
            ";",
            "select-pane",
            "-t",
            "0:0.0",
            ";",
            "choose-client",
            "-h",
            "-t",
            "0:0.0",
        ],
        // Drawn again once the new pane has printed.
        &["j"],
        CLIENT_MODE,
    ),
    chosen(
        "tree_after_the_killed_window",
        &["choose-tree", "-w", "-t", "0:0.0", CHOSEN],
        &["j", "x", "y", "Enter"],
        "=zed:",
    ),
    chosen(
        "tree_last_window_killed",
        &["choose-tree", "-w", "-t", "0:0.0", CHOSEN],
        &["G", "x", "y", "Enter"],
        "=zed:0.",
    ),
    // Enter and p paste the current buffer into the pane, P the tagged
    // ones, and the mode goes.
    case(
        "buffer_pasted",
        &["choose-buffer", "-F", BUFFER_FORMAT, "-t", "0:0.0"],
        &["Enter"],
        "",
    ),
    case(
        "buffer_pasted_with_p",
        &["choose-buffer", "-F", BUFFER_FORMAT, "-t", "0:0.0"],
        &["j", "p"],
        "",
    ),
    case(
        "buffer_tagged_pasted",
        &["choose-buffer", "-F", BUFFER_FORMAT, "-t", "0:0.0"],
        &["t", "j", "t", "P"],
        "",
    ),
    // e edits the buffer in a popup: the editor's newline is dropped,
    // as the buffer had none.
    case(
        "buffer_edited",
        &[
            "set",
            "-g",
            "editor",
            "printf 'new\\n' >",
            ";",
            "choose-buffer",
            "-F",
            BUFFER_FORMAT,
            "-t",
            "0:0.0",
        ],
        &["e"],
        BUFFER_MODE,
    ),
    // An editor that fails or leaves nothing changes nothing.
    case(
        "buffer_edit_failed",
        &[
            "set",
            "-g",
            "editor",
            "printf 'new' > /dev/null; false",
            ";",
            "choose-buffer",
            "-F",
            BUFFER_FORMAT,
            "-t",
            "0:0.0",
        ],
        &["e"],
        BUFFER_MODE,
    ),
    case(
        "buffer_edit_emptied",
        &[
            "set",
            "-g",
            "editor",
            ": >",
            ";",
            "choose-buffer",
            "-F",
            BUFFER_FORMAT,
            "-t",
            "0:0.0",
        ],
        &["e"],
        BUFFER_MODE,
    ),
    // x asks with what it kills: the session's name, the window's index
    // or the pane's index in its window.
    case(
        "tree_kill_of_a_pane_asked",
        &["choose-tree", "-t", "0:0.0"],
        &["M-+", "G", "x"],
        TREE_MODE,
    ),
    case(
        "tree_kill_of_a_session_asked",
        &["choose-tree", "-s", "-t", "0:0.0"],
        &["j", "x"],
        TREE_MODE,
    ),
    case(
        "tree_kill_of_the_tagged_asked",
        &["choose-tree", "-t", "0:0.0"],
        &["t", "j", "t", "X"],
        TREE_MODE,
    ),
    // X with nothing tagged asks nothing.
    case(
        "tree_kill_of_nothing_tagged",
        &["choose-tree", "-t", "0:0.0"],
        &["X"],
        TREE_MODE,
    ),
    case(
        "tree_command_asked_for_the_tagged",
        &["choose-tree", "-t", "0:0.0"],
        &["t", "j", "t", ":"],
        TREE_MODE,
    ),
    case(
        "tree_command_asked_for_the_current",
        &["choose-tree", "-t", "0:0.0"],
        &[":"],
        TREE_MODE,
    ),
    // The command typed at : runs with the current line's target, the
    // mode's own pane after j.
    ModeCase {
        ask: "#{pane_mode}#{@chosen}",
        answer: "tree-mode=0:0.%0",
        ..case(
            "tree_command_run",
            &["choose-tree", "-t", "0:0.0"],
            &["j", ":", "set -g @chosen '%%'", "Enter"],
            TREE_MODE,
        )
    },
    // m marks the current line's pane, the mode's own here, and M
    // clears it.
    ModeCase {
        ask: "#{pane_mode}#{pane_marked_set}",
        answer: "tree-mode1",
        ..case(
            "tree_marked",
            &["choose-tree", "-t", "0:0.0"],
            &["m"],
            TREE_MODE,
        )
    },
    ModeCase {
        ask: "#{pane_mode}#{pane_marked_set}",
        answer: "tree-mode0",
        ..case(
            "tree_mark_cleared",
            &["choose-tree", "-t", "0:0.0"],
            &["m", "M"],
            TREE_MODE,
        )
    },
    // H goes back to the mode's own pane.
    case(
        "tree_home",
        &["choose-tree", "-s", "-t", "0:0.0"],
        &["G", "H"],
        TREE_MODE,
    ),
];

/// The cases that differ from 3.8, with the issue that makes them match.
/// The mode tree is drawn as 3.8 since run C and tree mode since run D.
/// Customize mode differs by its own changes, run E.
const KNOWN: &[(&str, &str)] = &[];

/// The overlays net's case for `c`: an 80 column terminal, the mode
/// opened, the keys typed, the pane's mode and the buffers asked.
fn net_case(c: &ModeCase) -> Case<'static> {
    let steps = vec![
        Resize(80, c.rows),
        Run(c.open),
        Pause(300),
        Keys(c.keys),
        Pause(200),
    ];
    Case {
        setup: setup(c.before_attach),
        steps: steps.leak(),
        ask: c.ask,
        ..PLAIN
    }
}

/// `line` with each run of digits as N and each run of spaces or of a
/// border's ─ as one (a number's width moves what comes after it and
/// changes how far a title's rule goes), and the escape sequences of its
/// styles kept.
pub(crate) fn mask_numbers(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            // A style: keep it up to its final letter.
            out.push(ch);
            for c in chars.by_ref() {
                out.push(c);
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else if ch.is_ascii_digit() {
            while chars.next_if(char::is_ascii_digit).is_some() {}
            out.push('N');
        } else if ch == ' ' || ch == '─' {
            while chars.next_if(|&c| c == ch).is_some() {}
            out.push(ch);
        } else {
            out.push(ch);
        }
    }
    out
}

fn find(name: &str) -> &'static ModeCase {
    CASES.iter().find(|c| c.name == name).expect("no such case")
}

/// Runs case `name` on 3.8 and this build and wants the same outcome,
/// or a different one for a case in KNOWN. `TMUX_NET_SHOW=1` prints both
/// screens.
fn drawn_like_3_8(name: &str) {
    let c = find(name);
    let case = net_case(c);
    let mut want = outcome(&harness::reference_bin(), &case);
    let mut got = outcome(&harness::server_bin(), &case);
    if c.mask_numbers {
        for o in [&mut want, &mut got] {
            o.screen = o.screen.iter().map(|l| mask_numbers(l)).collect();
        }
    }
    if std::env::var_os("TMUX_NET_SHOW").is_some() {
        eprintln!(
            "3.8:\n{}\nthis:\n{}",
            want.screen.join("\n"),
            got.screen.join("\n")
        );
    }
    assert_eq!(
        want.answer, c.answer,
        "{name}: 3.8 does not answer what the case wants"
    );
    // With TMUX_SERVER_BIN set to 3.8 both sides are 3.8.
    let known = KNOWN
        .iter()
        .find(|(n, _)| *n == name)
        .filter(|_| harness::server_is_tmux_rs());
    match known {
        Some((_, issue)) => {
            // Both are in the same mode, only the drawing differs.
            assert_eq!(want.answer, got.answer, "{name}: the answer differs");
            assert_ne!(
                want, got,
                "{name} matches 3.8 now: remove it from KNOWN ({issue})"
            );
        }
        None => assert_eq!(want, got, "{name} differs from 3.8"),
    }
}

macro_rules! like_3_8 {
    ($($test:ident => $name:literal,)*) => {
        $(
            #[test]
            fn $test() {
                drawn_like_3_8($name);
            }
        )*

        #[test]
        fn every_case_has_a_test() {
            let tested = [$($name),*];
            for c in CASES {
                assert!(tested.contains(&c.name), "{} has no test", c.name);
            }
            for (name, _) in KNOWN {
                assert!(CASES.iter().any(|c| c.name == *name), "{name} in KNOWN is no case");
            }
        }
    };
}

like_3_8! {
    tree_of_sessions_like_3_8 => "tree_of_sessions",
    tree_of_windows_like_3_8 => "tree_of_windows",
    tree_expanded_like_3_8 => "tree_expanded",
    tree_collapsed_like_3_8 => "tree_collapsed",
    tree_moved_down_and_collapsed_like_3_8 => "tree_moved_down_and_collapsed",
    tree_expanded_with_right_like_3_8 => "tree_expanded_with_right",
    tree_left_to_the_parent_like_3_8 => "tree_left_to_the_parent",
    tree_wrapped_up_like_3_8 => "tree_wrapped_up",
    tree_end_and_home_like_3_8 => "tree_end_and_home",
    tree_pages_like_3_8 => "tree_pages",
    tree_tagged_like_3_8 => "tree_tagged",
    tree_tagged_child_untags_parent_like_3_8 => "tree_tagged_child_untags_parent",
    tree_all_tagged_like_3_8 => "tree_all_tagged",
    tree_all_untagged_like_3_8 => "tree_all_untagged",
    tree_without_preview_like_3_8 => "tree_without_preview",
    tree_preview_toggled_like_3_8 => "tree_preview_toggled",
    tree_zoomed_like_3_8 => "tree_zoomed",
    tree_filtered_like_3_8 => "tree_filtered",
    tree_filtered_to_nothing_like_3_8 => "tree_filtered_to_nothing",
    tree_filter_typed_like_3_8 => "tree_filter_typed",
    tree_searched_like_3_8 => "tree_searched",
    tree_searched_again_like_3_8 => "tree_searched_again",
    tree_searched_back_like_3_8 => "tree_searched_back",
    tree_searched_in_a_collapsed_tree_like_3_8 => "tree_searched_in_a_collapsed_tree",
    tree_sorted_by_name_like_3_8 => "tree_sorted_by_name",
    tree_reversed_like_3_8 => "tree_reversed",
    tree_window_swapped_like_3_8 => "tree_window_swapped",
    tree_chosen_by_key_like_3_8 => "tree_chosen_by_key",
    tree_with_a_format_like_3_8 => "tree_with_a_format",
    tree_quit_like_3_8 => "tree_quit",
    tree_info_of_a_session_like_3_8 => "tree_info_of_a_session",
    tree_info_of_a_window_like_3_8 => "tree_info_of_a_window",
    tree_info_of_a_pane_like_3_8 => "tree_info_of_a_pane",
    tree_info_cut_at_the_bottom_like_3_8 => "tree_info_cut_at_the_bottom",
    tree_info_toggled_back_like_3_8 => "tree_info_toggled_back",
    tree_with_a_job_in_the_format_like_3_8 => "tree_with_a_job_in_the_format",
    tree_preview_in_default_style_like_3_8 => "tree_preview_in_default_style",
    tree_preview_of_panes_in_default_style_like_3_8 => "tree_preview_of_panes_in_default_style",
    tree_preview_format_set_like_3_8 => "tree_preview_format_set",
    tree_preview_format_empty_like_3_8 => "tree_preview_format_empty",
    tree_preview_label_trimmed_like_3_8 => "tree_preview_label_trimmed",
    tree_preview_of_many_windows_like_3_8 => "tree_preview_of_many_windows",
    tree_preview_scrolled_both_ways_like_3_8 => "tree_preview_scrolled_both_ways",
    tree_preview_scrolled_past_the_left_like_3_8 => "tree_preview_scrolled_past_the_left",
    buffers_like_3_8 => "buffers",
    buffers_by_name_like_3_8 => "buffers_by_name",
    buffers_deleted_like_3_8 => "buffers_deleted",
    buffers_tagged_and_deleted_like_3_8 => "buffers_tagged_and_deleted",
    buffers_big_preview_like_3_8 => "buffers_big_preview",
    buffers_preview_to_big_like_3_8 => "buffers_preview_to_big",
    buffers_preview_big_to_normal_like_3_8 => "buffers_preview_big_to_normal",
    buffers_preview_normal_to_off_like_3_8 => "buffers_preview_normal_to_off",
    buffers_help_like_3_8 => "buffers_help",
    buffers_help_with_c_h_like_3_8 => "buffers_help_with_c_h",
    buffers_help_closed_by_a_key_like_3_8 => "buffers_help_closed_by_a_key",
    buffers_help_closed_by_q_like_3_8 => "buffers_help_closed_by_q",
    buffers_help_too_big_like_3_8 => "buffers_help_too_big",
    tree_help_like_3_8 => "tree_help",
    customize_help_like_3_8 => "customize_help",
    customize_mode_like_3_8 => "customize_mode",
    customize_mode_moved_like_3_8 => "customize_mode_moved",
    customize_flag_toggled_like_3_8 => "customize_flag_toggled",
    customize_option_reset_like_3_8 => "customize_option_reset",
    customize_option_set_like_3_8 => "customize_option_set",
    customize_filtered_to_nothing_like_3_8 => "customize_filtered_to_nothing",
    customize_key_command_not_utf8_like_3_8 => "customize_key_command_not_utf8",
    customize_choice_toggled_like_3_8 => "customize_choice_toggled",
    customize_choice_wraps_like_3_8 => "customize_choice_wraps",
    customize_choice_toggled_for_the_window_like_3_8 => "customize_choice_toggled_for_the_window",
    customize_option_variables_like_3_8 => "customize_option_variables",
    customize_key_variables_like_3_8 => "customize_key_variables",
    customize_environment_variables_like_3_8 => "customize_environment_variables",
    customize_hook_like_3_8 => "customize_hook",
    customize_hook_command_like_3_8 => "customize_hook_command",
    customize_environment_set_like_3_8 => "customize_environment_set",
    customize_environment_removed_set_like_3_8 => "customize_environment_removed_set",
    customize_environment_set_globally_like_3_8 => "customize_environment_set_globally",
    customize_environment_prompt_like_3_8 => "customize_environment_prompt",
    customize_environment_unset_like_3_8 => "customize_environment_unset",
    customize_environment_added_like_3_8 => "customize_environment_added",
    customize_environment_cleared_like_3_8 => "customize_environment_cleared",
    customize_environment_not_added_like_3_8 => "customize_environment_not_added",
    customize_environment_reset_refused_like_3_8 => "customize_environment_reset_refused",
    customize_user_option_added_like_3_8 => "customize_user_option_added",
    customize_user_option_without_value_like_3_8 => "customize_user_option_without_value",
    customize_user_option_without_at_like_3_8 => "customize_user_option_without_at",
    customize_user_option_prompt_like_3_8 => "customize_user_option_prompt",
    customize_user_hook_added_like_3_8 => "customize_user_hook_added",
    customize_user_hook_unset_like_3_8 => "customize_user_hook_unset",
    customize_array_key_moved_like_3_8 => "customize_array_key_moved",
    customize_array_key_taken_like_3_8 => "customize_array_key_taken",
    customize_array_item_added_like_3_8 => "customize_array_item_added",
    customize_defaults_hidden_like_3_8 => "customize_defaults_hidden",
    customize_defaults_shown_again_like_3_8 => "customize_defaults_shown_again",
    customize_defaults_and_globals_hidden_like_3_8 => "customize_defaults_and_globals_hidden",
    customize_defaults_hidden_with_nothing_left_like_3_8 => "customize_defaults_hidden_with_nothing_left",
    customize_key_added_like_3_8 => "customize_key_added",
    customize_key_unknown_like_3_8 => "customize_key_unknown",
    customize_key_without_command_like_3_8 => "customize_key_without_command",
    customize_option_refused_like_3_8 => "customize_option_refused",
    customize_option_set_globally_like_3_8 => "customize_option_set_globally",
    customize_option_set_for_the_window_like_3_8 => "customize_option_set_for_the_window",
    customize_key_command_set_like_3_8 => "customize_key_command_set",
    customize_key_note_set_like_3_8 => "customize_key_note_set",
    customize_option_edited_like_3_8 => "customize_option_edited",
    customize_option_edit_refused_like_3_8 => "customize_option_edit_refused",
    customize_flag_not_edited_like_3_8 => "customize_flag_not_edited",
    customize_key_command_edited_like_3_8 => "customize_key_command_edited",
    customize_key_note_edited_like_3_8 => "customize_key_note_edited",
    customize_key_note_cleared_like_3_8 => "customize_key_note_cleared",
    customize_environment_edited_like_3_8 => "customize_environment_edited",
    customize_waiting_for_editor_like_3_8 => "customize_waiting_for_editor",
    customize_key_repeat_toggled_like_3_8 => "customize_key_repeat_toggled",
    customize_key_reset_like_3_8 => "customize_key_reset",
    customize_key_unset_like_3_8 => "customize_key_unset",
    customize_tagged_reset_like_3_8 => "customize_tagged_reset",
    customize_tagged_unset_like_3_8 => "customize_tagged_unset",
    customize_unset_without_asking_like_3_8 => "customize_unset_without_asking",
    customize_reset_in_every_tree_like_3_8 => "customize_reset_in_every_tree",
    customize_monitor_like_3_8 => "customize_monitor",
    customize_monitor_shown_like_3_8 => "customize_monitor_shown",
    customize_user_hook_shown_like_3_8 => "customize_user_hook_shown",
    customize_environment_like_3_8 => "customize_environment",
    customize_environment_hidden_like_3_8 => "customize_environment_hidden",
    customize_environment_removed_like_3_8 => "customize_environment_removed",
    customize_environment_of_the_session_like_3_8 => "customize_environment_of_the_session",
    tree_search_in_lower_case_like_3_8 => "tree_search_in_lower_case",
    tree_search_with_upper_case_like_3_8 => "tree_search_with_upper_case",
    tree_filter_cleared_like_3_8 => "tree_filter_cleared",
    buffers_gone_closed_by_a_key_like_3_8 => "buffers_gone_closed_by_a_key",
    tree_after_the_killed_window_like_3_8 => "tree_after_the_killed_window",
    tree_killed_without_asking_like_3_8 => "tree_killed_without_asking",
    tree_kill_of_a_pane_asked_like_3_8 => "tree_kill_of_a_pane_asked",
    buffer_pasted_like_3_8 => "buffer_pasted",
    buffer_pasted_with_p_like_3_8 => "buffer_pasted_with_p",
    buffer_tagged_pasted_like_3_8 => "buffer_tagged_pasted",
    buffer_edited_like_3_8 => "buffer_edited",
    buffer_edit_failed_like_3_8 => "buffer_edit_failed",
    buffer_edit_emptied_like_3_8 => "buffer_edit_emptied",
    tree_kill_of_a_session_asked_like_3_8 => "tree_kill_of_a_session_asked",
    tree_kill_of_the_tagged_asked_like_3_8 => "tree_kill_of_the_tagged_asked",
    tree_kill_of_nothing_tagged_like_3_8 => "tree_kill_of_nothing_tagged",
    tree_command_asked_for_the_tagged_like_3_8 => "tree_command_asked_for_the_tagged",
    tree_command_asked_for_the_current_like_3_8 => "tree_command_asked_for_the_current",
    tree_command_run_like_3_8 => "tree_command_run",
    tree_marked_like_3_8 => "tree_marked",
    tree_mark_cleared_like_3_8 => "tree_mark_cleared",
    tree_home_like_3_8 => "tree_home",
    tree_tagged_killed_without_asking_like_3_8 => "tree_tagged_killed_without_asking",
    tree_without_its_own_pane_like_3_8 => "tree_without_its_own_pane",
    client_in_default_style_like_3_8 => "client_in_default_style",
    client_info_like_3_8 => "client_info",
    client_status_line_at_the_bottom_like_3_8 => "client_status_line_at_the_bottom",
    client_status_line_at_the_top_like_3_8 => "client_status_line_at_the_top",
    client_nothing_detached_like_3_8 => "client_nothing_detached",
    client_info_in_full_like_3_8 => "client_info_in_full",
    client_info_with_an_invalid_ms_like_3_8 => "client_info_with_an_invalid_ms",
    client_info_without_ms_like_3_8 => "client_info_without_ms",
    client_info_toggled_like_3_8 => "client_info_toggled",
    client_info_toggled_back_like_3_8 => "client_info_toggled_back",
    client_without_its_own_pane_like_3_8 => "client_without_its_own_pane",
    client_without_its_own_pane_shows_the_last_like_3_8 => "client_without_its_own_pane_shows_the_last",
    tree_without_its_own_pane_in_a_window_preview_like_3_8 => "tree_without_its_own_pane_in_a_window_preview",
    tree_without_its_own_pane_in_a_session_preview_like_3_8 => "tree_without_its_own_pane_in_a_session_preview",
    tree_last_window_killed_like_3_8 => "tree_last_window_killed",
}

/// While its editor runs, customize mode takes no keys sent to its pane
/// but q and Escape, which leave the mode with the editor running. C-c
/// would too, but send-keys sends it as c with Ctrl, not as the byte 3.8
/// compares.
#[test]
fn customize_keys_while_editing_like_3_8() {
    const OPEN: &[&str] = &[
        "set",
        "-g",
        "editor",
        "sh -c 'exec sleep 1000' sh",
        ";",
        "customize-mode",
        "-f",
        "#{==:#{option_name},status-left-length}",
        "-t",
        "0:0.0",
    ];
    for key in ["j", "e", "q", "Escape", "C-c"] {
        let sent: &'static [&'static str] = vec!["send-keys", "-t", "0:0.0", key].leak();
        let steps = vec![
            Resize(80, 24),
            Run(OPEN),
            Pause(300),
            Keys(&["j", "l", "j", "e"]),
            Pause(300),
            Run(sent),
            Pause(300),
        ];
        let case = Case {
            setup: setup(&[]),
            steps: steps.leak(),
            ask: "#{P:#{pane_index}=#{pane_mode}/#{pane_modal_flag} }",
            ..PLAIN
        };
        let mut want = outcome(&harness::reference_bin(), &case);
        let mut got = outcome(&harness::server_bin(), &case);
        for o in [&mut want, &mut got] {
            o.screen = o.screen.iter().map(|l| mask_numbers(l)).collect();
        }
        assert_eq!(want, got, "{key} differs from 3.8");
        let leaves = key == "q" || key == "Escape";
        assert_eq!(
            want.answer.contains("options-mode"),
            !leaves,
            "{key}: {}",
            want.answer
        );
    }
}

/// Customize mode in a pane of 12 rows takes the whole pane for its
/// tree. 3.8 leaves the tree no rows there and draws nothing (ENG-459),
/// so this runs this build only.
#[test]
fn customize_mode_draws_in_a_small_pane() {
    if !harness::server_is_tmux_rs() {
        return;
    }
    let case = Case {
        setup: setup(&[]),
        steps: &[
            Resize(40, 12),
            Run(&["customize-mode", "-t", "0:0.0"]),
            Pause(300),
        ],
        ask: "#{pane_mode}",
        ..PLAIN
    };
    let got = outcome(&harness::server_bin(), &case);
    assert_eq!(got.answer, OPTIONS_MODE);
    assert!(
        got.screen.iter().any(|l| l.contains("Server Options")),
        "nothing drawn:\n{}",
        got.screen.join("\n")
    );
}

/// A respawn of the first pane, which takes its mode away and leaves
/// the pane.
const RESPAWN: &[&str] = &[
    "respawn-pane",
    "-k",
    "-t",
    "0:0.0",
    "printf respawned; exec sleep 1000",
];

/// A case where something still holds a mode when the mode goes away:
/// its steps on an 80 by 24 terminal with the mouse on, the format asked
/// at the end and what 3.8 answers.
struct HeldCase {
    steps: &'static [Step<'static>],
    ask: &'static str,
    answer: &'static str,
}

/// Runs `held` on 3.8 and this build and wants the same outcome.
/// `TMUX_NET_SHOW=1` prints both screens.
fn held_like_3_8(name: &str, held: &HeldCase) {
    let case = Case {
        setup: setup(&[&["set", "-g", "mouse", "on"]]),
        steps: held.steps,
        ask: held.ask,
        ..PLAIN
    };
    let want = outcome(&harness::reference_bin(), &case);
    let got = outcome(&harness::server_bin(), &case);
    if std::env::var_os("TMUX_NET_SHOW").is_some() {
        eprintln!(
            "3.8:\n{}\nthis:\n{}",
            want.screen.join("\n"),
            got.screen.join("\n")
        );
    }
    assert_eq!(
        want.answer, held.answer,
        "{name}: 3.8 does not answer what the case wants"
    );
    assert_eq!(want, got, "{name} differs from 3.8");
}

/// A line's menu is open when the mode goes away, and an item is chosen
/// after: the menu does nothing to the pane that had the mode.
#[test]
fn menu_chosen_after_the_mode_went_away_like_3_8() {
    held_like_3_8(
        "menu_chosen_after_the_mode_went_away",
        &HeldCase {
            steps: &[
                Resize(80, 24),
                Run(&["choose-tree", "-t", "0:0.0"]),
                Pause(300),
                // A right click on the third line opens its menu.
                Type("\x1b[<2;5;3M"),
                Pause(300),
                Run(RESPAWN),
                Pause(300),
                Keys(&["t"]),
                Pause(300),
            ],
            ask: "#{pane_mode}",
            answer: "",
        },
    );
}

/// A line's menu is open when the mode goes away, and it is closed
/// after.
#[test]
fn menu_closed_after_the_mode_went_away_like_3_8() {
    held_like_3_8(
        "menu_closed_after_the_mode_went_away",
        &HeldCase {
            steps: &[
                Resize(80, 24),
                Run(&["choose-buffer", "-t", "0:0.0"]),
                Pause(300),
                Type("\x1b[<2;5;2M"),
                Pause(300),
                Run(RESPAWN),
                Pause(300),
                Keys(&["q"]),
                Pause(300),
            ],
            ask: "#{pane_mode}",
            answer: "",
        },
    );
}

/// The y that -y queues for a kill prompt runs after the mode went
/// away, in the same command list: nothing is killed.
#[test]
fn accepted_kill_after_the_mode_went_away_like_3_8() {
    held_like_3_8(
        "accepted_kill_after_the_mode_went_away",
        &HeldCase {
            steps: &[
                Resize(80, 24),
                Run(&[
                    "choose-tree",
                    "-y",
                    "-w",
                    "-t",
                    "0:0.0",
                    ";",
                    "send-keys",
                    "-t",
                    "0:0.0",
                    "j",
                    "x",
                    ";",
                    "respawn-pane",
                    "-k",
                    "-t",
                    "0:0.0",
                    "printf respawned; exec sleep 1000",
                ]),
                Pause(500),
            ],
            ask: "#{pane_mode}#{session_windows}",
            answer: "2",
        },
    );
}

/// A command typed at tree mode's : prompt kills the mode's own pane,
/// so the mode is gone when the end of the command runs.
#[test]
fn command_killed_its_own_mode_like_3_8() {
    held_like_3_8(
        "command_killed_its_own_mode",
        &HeldCase {
            steps: &[
                Resize(80, 24),
                Run(&["choose-tree", "-t", "0:0.0"]),
                Pause(300),
                Keys(&[":", "kill-pane", "Enter"]),
                Pause(500),
            ],
            ask: "#{pane_mode}#{window_name}#{session_windows}",
            answer: "edit1",
        },
    );
}

/// A prompt of customize mode is open when the mode goes away.
#[test]
fn prompt_open_when_the_mode_went_away_like_3_8() {
    held_like_3_8(
        "prompt_open_when_the_mode_went_away",
        &HeldCase {
            steps: &[
                Resize(80, 24),
                Run(&["customize-mode", "-t", "0:0.0"]),
                Pause(300),
                Keys(&["/", "x"]),
                Pause(300),
                Run(RESPAWN),
                Pause(300),
                Keys(&["Enter"]),
                Pause(300),
            ],
            ask: "#{pane_mode}",
            answer: "",
        },
    );
}

/// A tagged kill whose first item is the mode's own window: the mode
/// goes away in the middle of the walk, and the other tagged window
/// (alpha's only one) is killed too. 3.8 reads the freed tree there and
/// crashes, so this runs this build only.
#[test]
fn tagged_kill_of_its_own_window() {
    if !harness::server_is_tmux_rs() {
        return;
    }
    let case = Case {
        setup: setup(&[]),
        steps: &[
            Resize(80, 24),
            Run(&["choose-tree", "-y", "-w", "-t", "0:0.0"]),
            Pause(300),
            // The own window, then alpha's work, the last line.
            Keys(&["t", "G", "t", "X"]),
            Pause(500),
        ],
        ask: "#{pane_mode}#{window_name}:#{S:#{session_name} }",
        ..PLAIN
    };
    let got = outcome(&harness::server_bin(), &case);
    assert_eq!(got.answer, "edit:0 zed");
}

/// Every case on this build and on `TMUX_CHOOSE_BASE_BIN`, for commits
/// that only move choose mode code: build the commit before in a
/// worktree with its own target directory and copy its binary away.
/// `TMUX_CHOOSE_CASES=a,b` limits it to cases whose name contains a or
/// b.
#[test]
#[ignore = "needs TMUX_CHOOSE_BASE_BIN, the binary of the commit before a refactor"]
fn cases_match_base_build() {
    let base = std::env::var_os("TMUX_CHOOSE_BASE_BIN").expect("TMUX_CHOOSE_BASE_BIN");
    let only = std::env::var("TMUX_CHOOSE_CASES").unwrap_or_default();
    let mut differ = Vec::new();
    for c in CASES {
        if !only.is_empty() && !only.split(',').any(|o| c.name.contains(o)) {
            continue;
        }
        let case = net_case(c);
        let want = outcome(std::path::Path::new(&base), &case);
        let got = outcome(&harness::server_bin(), &case);
        if want != got {
            eprintln!(
                "{}:\nbase:\n{}\nthis:\n{}",
                c.name,
                want.screen.join("\n"),
                got.screen.join("\n")
            );
            differ.push(c.name);
        }
    }
    assert!(differ.is_empty(), "differ from the base build: {differ:?}");
}

/// A click on a picture in a session's preview makes its window current
/// and chooses it.
#[test]
fn tree_preview_picture_clicked_like_3_8() {
    held_like_3_8(
        "tree_preview_picture_clicked",
        &HeldCase {
            steps: &[
                Resize(80, 24),
                Run(&["choose-tree", "-s", "-t", "0:0.0", CHOSEN]),
                Pause(300),
                // In the second picture, window edit's.
                Type("\x1b[<0;60;18M"),
                Type("\x1b[<0;60;18m"),
                Pause(500),
            ],
            ask: "#{pane_mode}#{@chosen}",
            answer: "=0:1.",
        },
    );
}

/// A click on the left arrow of a preview with more windows than fit
/// scrolls it as <.
#[test]
fn tree_preview_arrow_clicked_like_3_8() {
    held_like_3_8(
        "tree_preview_arrow_clicked",
        &HeldCase {
            steps: &[
                Resize(80, 24),
                Run(MANY_WINDOWS),
                Pause(300),
                Type("\x1b[<0;2;18M"),
                Type("\x1b[<0;2;18m"),
                Pause(500),
            ],
            ask: "#{pane_mode}",
            answer: TREE_MODE,
        },
    );
}

/// A click on a picture in a window's preview makes its pane current and
/// chooses it.
#[test]
fn tree_window_preview_picture_clicked_like_3_8() {
    held_like_3_8(
        "tree_window_preview_picture_clicked",
        &HeldCase {
            steps: &[
                Resize(80, 24),
                Run(&["choose-tree", "-w", "-t", "0:0.0", CHOSEN]),
                Pause(300),
                Keys(&["/", "logs", "Enter"]),
                Pause(300),
                // In the second picture, pane second's.
                Type("\x1b[<0;60;18M"),
                Type("\x1b[<0;60;18m"),
                Pause(500),
            ],
            ask: "#{pane_mode}#{@chosen}",
            answer: "=zed:0.%3",
        },
    );
}
