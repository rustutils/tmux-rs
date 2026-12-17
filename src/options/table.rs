// Copyright (c) 2011 Nicholas Marriott <nicholas.marriott@gmail.com>
//
// Permission to use, copy, modify, and distribute this software for any
// purpose with or without fee is hereby granted, provided that the above
// copyright notice and this permission notice appear in all copies.
//
// THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
// WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
// MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
// ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
// WHATSOEVER RESULTING FROM LOSS OF MIND, USE, DATA OR PROFITS, WHETHER
// IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING
// OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
use crate::alerts::{AlertOption, VisualOption};
use crate::input::parser::INPUT_BUF_DEFAULT_SIZE;
use crate::keys::bindings::ModeKey;
use crate::keys::codes::{KEYC_CTRL, KEYC_NONE};
use crate::libc::{_PATH_BSHELL_STR, _PATH_VI};
use crate::options::OptionsTableEntry;
use crate::options::store::{
    OPTIONS_TABLE_IS_ARRAY, OPTIONS_TABLE_IS_COLOUR, OPTIONS_TABLE_IS_HOOK, OPTIONS_TABLE_IS_STYLE,
    OPTIONS_TABLE_PANE, OPTIONS_TABLE_SERVER, OPTIONS_TABLE_SESSION, OPTIONS_TABLE_WINDOW,
    OptionType,
};
use crate::screen::write::BoxLines;
use crate::tmux::{TMUX_LOCK_CMD, TMUX_TERM};
use crate::window::border::{PaneBorderIndicator, PaneLines, PaneStatus};
use crate::window::size::WindowSizeOption;

// This file has a tables with all the server, session and window
// options. These tables are the master copy of the options with their real
//(user-visible) types, range limits and default values. At start these are
// copied into the runtime global options trees (which only has number and
// string types). These tables are then used to look up the real type when the
// user sets an option or its value needs to be shown.

// Choice option type lists.
static OPTIONS_TABLE_THEME_LIST: [&str; 4] = ["detect", "terminal", "light", "dark"];
static OPTIONS_TABLE_MODE_KEYS_LIST: [&str; 2] = ["emacs", "vi"];
static OPTIONS_TABLE_COPY_MODE_LINE_NUMBERS_LIST: [&str; 5] =
    ["off", "default", "absolute", "relative", "hybrid"];

/// The default of copy-mode-position-format: the time of the top line
/// when it has one, the position and its limit, then whether a search
/// timed out or how many results it found.
const OPTIONS_TABLE_COPY_MODE_POSITION_FORMAT: &str = concat!(
    "#[align=right]",
    "#{t/p:top_line_time}#{?#{e|>:#{top_line_time},0}, ,}",
    "[#{copy_position}/#{copy_position_limit}]",
    "#{?search_timed_out, (timed out),",
    "#{?search_count, (#{search_count}",
    "#{?search_count_partial,+,} results),}}"
);
static OPTIONS_TABLE_CLOCK_MODE_STYLE_LIST: [&str; 4] = ["12", "24", "12-with-seconds", "24-with-seconds"];
static OPTIONS_TABLE_STATUS_LIST: [&str; 6] = ["off", "on", "2", "3", "4", "5"];
static OPTIONS_TABLE_MESSAGE_LINE_LIST: [&str; 5] = ["0", "1", "2", "3", "4"];
static OPTIONS_TABLE_STATUS_KEYS_LIST: [&str; 2] = ["emacs", "vi"];
static OPTIONS_TABLE_STATUS_JUSTIFY_LIST: [&str; 4] =
    ["left", "centre", "right", "absolute-centre"];
static OPTIONS_TABLE_STATUS_POSITION_LIST: [&str; 2] = ["top", "bottom"];
static OPTIONS_TABLE_BELL_ACTION_LIST: [&str; 4] = ["none", "any", "current", "other"];
static OPTIONS_TABLE_VISUAL_BELL_LIST: [&str; 3] = ["off", "on", "both"];
static OPTIONS_TABLE_CURSOR_STYLE_LIST: [&str; 7] = [
    "default",
    "blinking-block",
    "block",
    "blinking-underline",
    "underline",
    "blinking-bar",
    "bar",
];
static OPTIONS_TABLE_PANE_STATUS_LIST: [&str; 5] = ["off", "top", "bottom", "top-floating", "bottom-floating"];
static OPTIONS_TABLE_PANE_BORDER_INDICATORS_LIST: [&str; 4] = ["off", "colour", "arrows", "both"];
// "none" draws a tiled pane's border as spaces, and gives a floating
// pane no border at all.
static OPTIONS_TABLE_PANE_BORDER_LINES_LIST: [&str; 7] =
    ["single", "double", "heavy", "simple", "number", "spaces", "none"];
static OPTIONS_TABLE_POPUP_BORDER_LINES_LIST: [&str; 7] = [
    "single", "double", "heavy", "simple", "rounded", "padded", "none",
];
static OPTIONS_TABLE_SET_CLIPBOARD_LIST: [&str; 3] = ["off", "external", "on"];
static OPTIONS_TABLE_GET_CLIPBOARD_LIST: [&str; 4] = ["off", "buffer", "request", "both"];
static OPTIONS_TABLE_WINDOW_SIZE_LIST: [&str; 4] = ["largest", "smallest", "manual", "latest"];
static OPTIONS_TABLE_REMAIN_ON_EXIT_LIST: [&str; 5] = ["off", "on", "failed", "key", "failed-key"];
static OPTIONS_TABLE_DESTROY_UNATTACHED_LIST: [&str; 4] = ["off", "on", "keep-last", "keep-group"];
static OPTIONS_TABLE_DETACH_ON_DESTROY_LIST: [&str; 5] =
    ["off", "on", "no-detached", "previous", "next"];
static OPTIONS_TABLE_EXTENDED_KEYS_LIST: [&str; 3] = ["off", "on", "always"];
static OPTIONS_TABLE_EXTENDED_KEYS_FORMAT_LIST: [&str; 2] = ["csi-u", "xterm"];
static OPTIONS_TABLE_ALLOW_PASSTHROUGH_LIST: [&str; 3] = ["off", "on", "all"];

/// Status line format.
pub const OPTIONS_TABLE_STATUS_FORMAT1: &str = concat!(
    "#[align=left range=left #{E:status-left-style}]",
    "#[push-default]",
    "#{T;=/#{status-left-length}:status-left}",
    "#[pop-default]",
    "#[norange default]",
    "#[list=on align=#{status-justify}]",
    "#[list=left-marker]<#[list=right-marker]>#[list=on]",
    "#{W:",
    "#[range=window|#{window_index} ",
    "#{E:window-status-style}",
    "#{?#{&&:#{window_last_flag},",
    "#{!=:#{E:window-status-last-style},default}}, ",
    "#{E:window-status-last-style},",
    "}",
    "#{?#{&&:#{window_bell_flag},",
    "#{!=:#{E:window-status-bell-style},default}}, ",
    "#{E:window-status-bell-style},",
    "#{?#{&&:#{||:#{window_activity_flag},",
    "#{window_silence_flag}},",
    "#{!=:",
    "#{E:window-status-activity-style},",
    "default}}, ",
    "#{E:window-status-activity-style},",
    "}",
    "}",
    "]",
    "#[push-default]",
    "#{T:window-status-format}",
    "#[pop-default]",
    "#[norange default]",
    "#{?loop_last_flag,,#{E:window-status-separator}}",
    ",",
    "#[range=window|#{window_index} list=focus ",
    "#{?#{!=:#{E:window-status-current-style},default},",
    "#{E:window-status-current-style},",
    "#{E:window-status-style}",
    "}",
    "#{?#{&&:#{window_last_flag},",
    "#{!=:#{E:window-status-last-style},default}}, ",
    "#{E:window-status-last-style},",
    "}",
    "#{?#{&&:#{window_bell_flag},",
    "#{!=:#{E:window-status-bell-style},default}}, ",
    "#{E:window-status-bell-style},",
    "#{?#{&&:#{||:#{window_activity_flag},",
    "#{window_silence_flag}},",
    "#{!=:",
    "#{E:window-status-activity-style},",
    "default}}, ",
    "#{E:window-status-activity-style},",
    "}",
    "}",
    "]",
    "#[push-default]",
    "#{T:window-status-current-format}",
    "#[pop-default]",
    "#[norange list=on default]",
    "#{?loop_last_flag,,#{E:window-status-separator}}",
    "}",
    "#[nolist align=right range=right #{E:status-right-style}]",
    "#[push-default]",
    "#{T;=/#{status-right-length}:status-right}",
    "#[pop-default]",
    "#[norange default]"
);

/// Second status line format, the panes of the window.
pub const OPTIONS_TABLE_STATUS_FORMAT2: &str = concat!(
    "#[align=left]",
    "#{R: ,#{e|-:#{w;T;=/#{status-left-length}:status-left},3}}P: ",
    "#[norange default]",
    "#[list=on align=#{status-justify}]",
    "#[list=left-marker]<#[list=right-marker]>#[list=on]",
    "#{P:",
    "#[range=pane|#{pane_id} ",
    "#{E:pane-status-style}",
    "]",
    "#[push-default]",
    "#{T:window-pane-status-format}",
    "#[pop-default]",
    "#[norange list=on default]",
    "#{?loop_last_flag,,#{E:window-status-separator}}",
    ",",
    "#[range=pane|#{pane_id} list=focus ",
    "#{?#{!=:#{E:pane-status-current-style},default},",
    "#{E:pane-status-current-style},",
    "#{E:pane-status-style}",
    "}",
    "]",
    "#[push-default]",
    "#{T:window-pane-current-status-format}",
    "#[pop-default]",
    "#[norange list=on default]",
    "#{?loop_last_flag,,#{E:window-status-separator}}",
    "}"
);

/// Third status line format, the sessions.
pub const OPTIONS_TABLE_STATUS_FORMAT3: &str = concat!(
    "#[align=left]",
    "#{R: ,#{e|-:#{w;T;=/#{status-left-length}:status-left},3}}S: ",
    "#[norange default]",
    "#[list=on align=#{status-justify}]",
    "#[list=left-marker]<#[list=right-marker]>#[list=on]",
    "#{S:",
    "#[range=session|#{session_id} ",
    "#{E:session-status-style}",
    "]",
    "#[push-default]",
    "#S#{q/h:session_alert}",
    "#[pop-default]",
    "#[norange list=on default]  ",
    ",",
    "#[range=session|#{session_id} list=focus ",
    "#{?#{!=:#{E:session-status-current-style},default},",
    "#{E:session-status-current-style},",
    "#{E:session-status-style}",
    "}",
    "]",
    "#[push-default]",
    "#S*#{q/h:session_alert}",
    "#[pop-default]",
    "#[norange list=on default] ",
    "}"
);

/// Default of status-format.
pub const OPTIONS_TABLE_STATUS_FORMAT_DEFAULT: &[&str] =
    &[OPTIONS_TABLE_STATUS_FORMAT1, OPTIONS_TABLE_STATUS_FORMAT2, OPTIONS_TABLE_STATUS_FORMAT3];

// Helpers for hook options.
macro_rules! options_table_hook {
    ($hook_name:expr, $default_value:expr, $text:expr) => {
        OptionsTableEntry {
            name: $hook_name,
            type_: OptionType::Command,
            scope: OPTIONS_TABLE_SESSION,
            flags: OPTIONS_TABLE_IS_ARRAY | OPTIONS_TABLE_IS_HOOK,
            default_str: Some($default_value),
            separator: Some(""),
            text: Some($text),
            ..OptionsTableEntry::const_default()
        }
    };
}

macro_rules! options_table_pane_hook {
    ($hook_name:expr, $default_value:expr, $text:expr) => {
        OptionsTableEntry {
            name: $hook_name,
            type_: OptionType::Command,
            scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
            flags: OPTIONS_TABLE_IS_ARRAY | OPTIONS_TABLE_IS_HOOK,
            default_str: Some($default_value),
            separator: Some(""),
            text: Some($text),
            ..OptionsTableEntry::const_default()
        }
    };
}

macro_rules! options_table_window_hook {
    ($hook_name:expr, $default_value:expr, $text:expr) => {
        OptionsTableEntry {
            name: $hook_name,
            type_: OptionType::Command,
            scope: OPTIONS_TABLE_WINDOW,
            flags: OPTIONS_TABLE_IS_ARRAY | OPTIONS_TABLE_IS_HOOK,
            default_str: Some($default_value),
            separator: Some(""),
            text: Some($text),
            ..OptionsTableEntry::const_default()
        }
    };
}

pub static OPTIONS_TABLE: [OptionsTableEntry; 267] = [
    OptionsTableEntry {
        name: "backspace",
        type_: OptionType::Key,
        scope: OPTIONS_TABLE_SERVER,
        default_num: b'\x7f' as i64,
        text: Some("The key to send for backspace."),
        choices: &[],
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "buffer-limit",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_SERVER,
        minimum: 1,
        maximum: i32::MAX as u32,
        default_num: 50,
        text: Some(
            "The maximum number of automatic buffers. When this is reached, the oldest buffer is deleted."
        ),
        choices: &[],
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "clear-on-attach",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_SERVER,
        default_num: 1,
        text: Some(
            "Whether to use the alternate screen and clear it when \
             a client is attached. When disabled, tmux does not \
             enter the alternate screen on attach so terminal \
             content before tmux remains in scrollback.",
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "command-alias",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_ARRAY,
        default_str: Some(
            "split-pane=split-window,splitp=split-window,server-info=show-messages -JT,info=show-messages -JT,choose-window=choose-tree -w,choose-session=choose-tree -s",
        ),
        separator: Some(","),
        text: Some(
            "Array of command aliases. Each entry is an alias and a command separated by '='."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "copy-command",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        default_str: Some(""),
        text: Some("Shell command run when text is copied. If empty, no command is run."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "cursor-colour",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some(""),
        text: Some("Colour of the cursor."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "cursor-style",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        choices: &OPTIONS_TABLE_CURSOR_STYLE_LIST,
        default_num: 0,
        text: Some("Style of the cursor."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "default-client-command",
        type_: OptionType::Command,
        scope: OPTIONS_TABLE_SERVER,
        default_str: Some("new-session"),
        text: Some("Default command to run when tmux is run without a command."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "default-terminal",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        default_str: Some(TMUX_TERM),
        text: Some("Default for the 'TERM' environment variable."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "editor",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        default_str: Some(_PATH_VI),
        text: Some("Editor run to edit files."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "escape-time",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_SERVER,
        minimum: 0,
        maximum: i32::MAX as u32,
        default_num: 10,
        unit: Some("milliseconds"),
        text: Some("Time to wait before assuming a key is Escape."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "exit-empty",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_SERVER,
        default_num: 1,
        text: Some("Whether the server should exit if there are no sessions."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "exit-unattached",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_SERVER,
        default_num: 0,
        text: Some("Whether the server should exit if there are no attached clients."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "extended-keys",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SERVER,
        choices: &OPTIONS_TABLE_EXTENDED_KEYS_LIST,
        default_num: 0,
        text: Some("Whether to request extended key sequences from terminals that support it."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "extended-keys-format",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SERVER,
        choices: &OPTIONS_TABLE_EXTENDED_KEYS_FORMAT_LIST,
        default_num: 1,
        text: Some("The format of emitted extended key sequences."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "focus-events",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_SERVER,
        default_num: 0,
        text: Some("Whether to send focus events to applications."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "get-clipboard",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SERVER,
        choices: &OPTIONS_TABLE_GET_CLIPBOARD_LIST,
        default_num: 1,
        text: Some(
            "When an application requests the clipboard, whether to ignore the request ('off'); respond with the newest buffer ('buffer'); request the clipboard from the most recently used terminal ('request'); or to request the clipboard, create a buffer, and send it to the application ('both').",
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "history-file",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        default_str: Some(""),
        text: Some(
            "Location of the command prompt history file. Empty does not write a history file."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "input-buffer-size",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_SERVER,
        minimum: INPUT_BUF_DEFAULT_SIZE as u32,
        maximum: u32::MAX,
        default_num: INPUT_BUF_DEFAULT_SIZE as i64,
        text: Some("Number of bytes accepted in a single input before dropping."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "menu-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        flags: OPTIONS_TABLE_IS_STYLE,
        default_str: Some("bg=themedarkgrey,fg=themewhite"),
        separator: Some(","),
        text: Some("Default style of menu."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "menu-selected-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        flags: OPTIONS_TABLE_IS_STYLE,
        default_str: Some("bg=themeyellow,fg=themeblack"),
        separator: Some(","),
        text: Some("Default style of selected menu item."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "menu-border-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("bg=themedarkgrey,fg=themelightgrey"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Default style of menu borders."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "menu-border-lines",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_WINDOW,
        choices: &OPTIONS_TABLE_POPUP_BORDER_LINES_LIST,
        default_num: BoxLines::Single as i64,
        text: Some(
            "Type of characters used to draw menu border lines. Some of these are only supported on terminals with UTF-8 support."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "message-limit",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_SERVER,
        minimum: 0,
        maximum: i32::MAX as u32,
        default_num: 1000,
        text: Some("Maximum number of server messages to keep."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "prefix-timeout",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_SERVER,
        minimum: 0,
        maximum: i32::MAX as u32,
        default_num: 0,
        unit: Some("milliseconds"),
        text: Some(
            "The timeout for the prefix key if no subsequent key is pressed. Zero means disabled."
        ),
        ..OptionsTableEntry::const_default()
    },
    // The two colours are strings with a colour flag, as in 3.8: a value
    // must be a colour, or a format that is expanded to one.
    OptionsTableEntry {
        name: "prompt-cursor-colour",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some(""),
        text: Some("Colour of the cursor when in the command prompt."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "prompt-command-cursor-colour",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some(""),
        text: Some(
            "Colour of the cursor in the command prompt when in command mode, if 'status-keys' is set to 'vi'."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "prompt-cursor-style",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SESSION,
        choices: &OPTIONS_TABLE_CURSOR_STYLE_LIST,
        default_num: 0,
        text: Some("Style of the cursor when in the command prompt."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "prompt-command-cursor-style",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SESSION,
        choices: &OPTIONS_TABLE_CURSOR_STYLE_LIST,
        default_num: 0,
        text: Some(
            "Style of the cursor in the command prompt when in command mode, if 'status-keys' is set to 'vi'."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "prompt-history-limit",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_SERVER,
        minimum: 0,
        maximum: i32::MAX as u32,
        default_num: 100,
        text: Some("Maximum number of commands to keep in history."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "set-clipboard",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SERVER,
        choices: &OPTIONS_TABLE_SET_CLIPBOARD_LIST,
        default_num: 1,
        text: Some(
            "Whether to attempt to set the system clipboard ('on' or 'external') and whether to allow applications to create paste buffers with an escape sequence ('on' only)."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "terminal-overrides",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_ARRAY,
        default_str: Some("linux*:AX@"),
        separator: Some(","),
        text: Some("List of terminal capabilities overrides."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "terminal-features",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_ARRAY,
        default_str: Some(
            "xterm*:clipboard:ccolour:cstyle:focus:title,screen*:title,rxvt*:ignorefkeys",
        ),
        separator: Some(","),
        text: Some("List of terminal features, used if they cannot be automatically detected."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "theme",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SERVER,
        choices: &OPTIONS_TABLE_THEME_LIST,
        default_num: 0,
        text: Some(
            "Whether tmux should detect the terminal theme, use terminal ANSI colours, or force the light or dark theme."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "dark-theme-black",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},gray5,black}"),
        text: Some("Dark theme colour for black."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "dark-theme-white",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},gray90,white}"),
        text: Some("Dark theme colour for white."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "dark-theme-light-grey",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},gray70,white}"),
        text: Some("Dark theme colour for light grey."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "dark-theme-dark-grey",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},gray15,black}"),
        text: Some("Dark theme colour for dark grey."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "dark-theme-green",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},yellowgreen,green}"),
        text: Some("Dark theme colour for green."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "dark-theme-yellow",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},darkgoldenrod,yellow}"),
        text: Some("Dark theme colour for yellow."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "dark-theme-red",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},indianred,red}"),
        text: Some("Dark theme colour for red."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "dark-theme-blue",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},skyblue3,blue}"),
        text: Some("Dark theme colour for blue."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "dark-theme-cyan",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},cadetblue,cyan}"),
        text: Some("Dark theme colour for cyan."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "dark-theme-magenta",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},mediumpurple,magenta}"),
        text: Some("Dark theme colour for magenta."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "light-theme-black",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},gray10,black}"),
        text: Some("Light theme colour for black."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "light-theme-white",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},gray95,white}"),
        text: Some("Light theme colour for white."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "light-theme-light-grey",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},gray80,white}"),
        text: Some("Light theme colour for light grey."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "light-theme-dark-grey",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},gray45,black}"),
        text: Some("Light theme colour for dark grey."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "light-theme-green",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},seagreen,green}"),
        text: Some("Light theme colour for green."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "light-theme-yellow",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},darkgoldenrod,yellow}"),
        text: Some("Light theme colour for yellow."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "light-theme-red",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},indianred4,red}"),
        text: Some("Light theme colour for red."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "light-theme-blue",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},steelblue,blue}"),
        text: Some("Light theme colour for blue."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "light-theme-cyan",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},darkcyan,cyan}"),
        text: Some("Light theme colour for cyan."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "light-theme-magenta",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("#{?#{e|>=:#{client_colours},256},purple4,magenta}"),
        text: Some("Light theme colour for magenta."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "user-keys",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SERVER,
        flags: OPTIONS_TABLE_IS_ARRAY,
        default_str: Some(""),
        separator: Some(","),
        text: Some(
            "User key assignments. Each sequence in the list is translated into a key: 'User0', 'User1' and so on."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "variation-selector-always-wide",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_SERVER,
        default_num: 1,
        text: Some("If the Unicode VS16 codepoint should always be treated as a wide character."),
        ..OptionsTableEntry::const_default()
    },
    // Session options.
    OptionsTableEntry {
        name: "activity-action",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SESSION,
        choices: &OPTIONS_TABLE_BELL_ACTION_LIST,
        default_num: AlertOption::Other as i64,
        text: Some("Action to take on an activity alert."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "assume-paste-time",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_SESSION,
        minimum: 0,
        maximum: i32::MAX as u32,
        default_num: 1,
        unit: Some("milliseconds"),
        text: Some("Maximum time between input to assume it is pasting rather than typing."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "base-index",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_SESSION,
        minimum: 0,
        maximum: i32::MAX as u32,
        default_num: 0,
        text: Some("Default index of the first window in each session."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "bell-action",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SESSION,
        choices: &OPTIONS_TABLE_BELL_ACTION_LIST,
        default_num: AlertOption::Any as i64,
        text: Some("Action to take on a bell alert."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "default-command",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        default_str: Some(""),
        text: Some("Default command to run in new panes. If empty, a shell is started."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "default-shell",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        default_str: Some(_PATH_BSHELL_STR),
        text: Some("Location of default shell."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "default-size",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        pattern: Some("[0-9]*x[0-9]*"),
        default_str: Some("80x24"),
        text: Some("Initial size of new sessions."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "destroy-unattached",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SESSION,
        choices: &OPTIONS_TABLE_DESTROY_UNATTACHED_LIST,
        default_num: 0,
        text: Some(
            "Whether to destroy sessions when they have no attached clients, or keep the last session whether in the group."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "detach-on-destroy",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SESSION,
        choices: &OPTIONS_TABLE_DETACH_ON_DESTROY_LIST,
        default_num: 1,
        text: Some(
            "Whether to detach when a session is destroyed, or switch the client to another session if any exist."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "display-time",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_SESSION,
        minimum: 0,
        maximum: i32::MAX as u32,
        default_num: 750,
        unit: Some("milliseconds"),
        text: Some("Time for which status line messages should appear."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "focus-follows-mouse",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_SESSION,
        default_num: 0,
        text: Some("Whether moving the mouse into a pane selects it."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "history-limit",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_SESSION,
        minimum: 0,
        maximum: i32::MAX as u32,
        default_num: 2000,
        unit: Some("lines"),
        text: Some(
            "Maximum number of lines to keep in the history for each pane. If changed, the new value applies only to new panes."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "initial-repeat-time",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_SESSION,
        minimum: 0,
        maximum: 2000000,
        default_num: 0,
        unit: Some("milliseconds"),
        text: Some(
            "Time to wait for a key binding to repeat the first time the key is pressed, if it is bound with the '-r' flag. Subsequent presses use the 'repeat-time' option."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "key-table",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        default_str: Some("root"),
        text: Some("Default key table. Key presses are first looked up in this table."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "lock-after-time",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_SESSION,
        minimum: 0,
        maximum: i32::MAX as u32,
        default_num: 0,
        unit: Some("seconds"),
        text: Some("Time after which a client is locked if not used."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "lock-command",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        default_str: Some(TMUX_LOCK_CMD),
        text: Some("Shell command to run to lock a client."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "message-command-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        // The line is filled except for prompts in panes and modes.
        default_str: Some("bg=themeblack,fg=themeyellow,#{?#{m/r:(^|#,)IS(PANE|MODE)($|#,),#{prompt_flags}},,fill=themeblack}"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some(
            "Style of the command prompt when in command mode, if 'mode-keys' is set to 'vi'."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "message-format",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        default_str: Some(
            "#[#{?#{command_prompt},#{E:message-command-style},#{E:message-style}}]#{message}"
        ),
        text: Some(
            "Format string for the prompt and message area. The '#{message}' placeholder is replaced with the content."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "message-line",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SESSION,
        choices: &OPTIONS_TABLE_MESSAGE_LINE_LIST,
        default_num: 0,
        text: Some("Position (line) of messages and the command prompt."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "message-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        default_str: Some("bg=themeyellow,fg=themeblack,#{?#{m/r:(^|#,)IS(PANE|MODE)($|#,),#{prompt_flags}},,fill=themeyellow}"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of messages and the command prompt."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "mouse",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_SESSION,
        // On by default since tmux 3.8.
        default_num: 1,
        text: Some(
            "Whether the mouse is recognised and mouse key bindings are executed. Applications inside panes can use the mouse even when 'off'."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "prefix",
        type_: OptionType::Key,
        scope: OPTIONS_TABLE_SESSION,
        default_num: b'b' as i64 | KEYC_CTRL as i64,
        text: Some("The prefix key."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "prefix2",
        type_: OptionType::Key,
        scope: OPTIONS_TABLE_SESSION,
        default_num: KEYC_NONE as i64,
        text: Some("A second prefix key."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "renumber-windows",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_SESSION,
        default_num: 0,
        text: Some("Whether windows are automatically renumbered rather than leaving gaps."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "repeat-time",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_SESSION,
        minimum: 0,
        maximum: i16::MAX as u32,
        default_num: 500,
        unit: Some("milliseconds"),
        text: Some("Time to wait for a key binding to repeat, if it is bound with the '-r' flag."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "set-titles",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_SESSION,
        default_num: 0,
        text: Some("Whether to set the terminal title, if supported."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "set-titles-string",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        default_str: Some("#S:#I:#W - \"#T\" #{session_alerts}"),
        text: Some("Format of the terminal title to set."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "silence-action",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SESSION,
        choices: &OPTIONS_TABLE_BELL_ACTION_LIST,
        default_num: AlertOption::Other as i64,
        text: Some("Action to take on a silence alert."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "status",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SESSION,
        choices: &OPTIONS_TABLE_STATUS_LIST,
        default_num: 1,
        text: Some("Number of lines in the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "status-bg",
        type_: OptionType::Colour,
        scope: OPTIONS_TABLE_SESSION,
        default_num: 8,
        text: Some(
            "Background colour of the status line. This option is deprecated, use 'status-style' instead."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "status-fg",
        type_: OptionType::Colour,
        scope: OPTIONS_TABLE_SESSION,
        default_num: 8,
        text: Some(
            "Foreground colour of the status line. This option is deprecated, use 'status-style' instead."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "status-format",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        flags: OPTIONS_TABLE_IS_ARRAY,
        default_arr: Some(OPTIONS_TABLE_STATUS_FORMAT_DEFAULT),
        text: Some(
            "Formats for the status lines. Each array member is the format for one status line. The default status line is made up of several components which may be configured individually with other options such as 'status-left'."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "status-interval",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_SESSION,
        minimum: 0,
        maximum: i32::MAX as u32,
        default_num: 15,
        unit: Some("seconds"),
        text: Some("Number of seconds between status line updates."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "status-justify",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SESSION,
        choices: &OPTIONS_TABLE_STATUS_JUSTIFY_LIST,
        default_num: 0,
        text: Some("Position of the window list in the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "status-keys",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SESSION,
        choices: &OPTIONS_TABLE_STATUS_KEYS_LIST,
        default_num: ModeKey::Emacs as i64,
        text: Some("Key set to use at the command prompt."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "status-left",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        default_str: Some("[#{session_name}] "),
        text: Some("Contents of the left side of the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "status-left-length",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_SESSION,
        minimum: 0,
        maximum: i16::MAX as u32,
        default_num: 10,
        text: Some("Maximum width of the left side of the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "status-left-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        default_str: Some("default"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of the left side of the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "status-position",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SESSION,
        choices: &OPTIONS_TABLE_STATUS_POSITION_LIST,
        default_num: 1,
        text: Some("Position of the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "status-right",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        default_str: Some(
            "#{?window_bigger,[#{window_offset_x}#,#{window_offset_y}] ,}\"#{=21:pane_title}\" %H:%M %d-%b-%y",
        ),
        text: Some("Contents of the right side of the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "status-right-length",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_SESSION,
        minimum: 0,
        maximum: i16::MAX as u32,
        default_num: 40,
        text: Some("Maximum width of the right side of the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "status-right-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        default_str: Some("default"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of the right side of the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "status-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        default_str: Some("bg=themegreen,fg=themeblack"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "pane-status-current-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("underscore"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of the current pane in the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "pane-status-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("default"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of panes in the status line, except the current pane."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "session-status-current-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("underscore"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of the current session in the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "session-status-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("default"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of sessions in the status line, except the current session."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "update-environment",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        flags: OPTIONS_TABLE_IS_ARRAY,
        default_str: Some(
            "DISPLAY KRB5CCNAME MSYSTEM SSH_ASKPASS SSH_AUTH_SOCK SSH_AGENT_PID SSH_CONNECTION \
             WAYLAND_DISPLAY WINDOWID XAUTHORITY XDG_CURRENT_DESKTOP XDG_SESSION_DESKTOP \
             XDG_SESSION_TYPE",
        ),
        text: Some(
            "List of environment variables to update in the session environment when a client is attached."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "visual-activity",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SESSION,
        choices: &OPTIONS_TABLE_VISUAL_BELL_LIST,
        default_num: VisualOption::Off as i64,
        text: Some(
            "How activity alerts should be shown: a message ('on'), a message and a bell ('both') or nothing ('off')."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "visual-bell",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SESSION,
        choices: &OPTIONS_TABLE_VISUAL_BELL_LIST,
        default_num: VisualOption::Off as i64,
        text: Some(
            "How bell alerts should be shown: a message ('on'), a message and a bell ('both') or nothing ('off')."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "visual-silence",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_SESSION,
        choices: &OPTIONS_TABLE_VISUAL_BELL_LIST,
        default_num: VisualOption::Off as i64,
        text: Some(
            "How silence alerts should be shown: a message ('on'), a message and a bell ('both') or nothing ('off')."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "word-separators",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_SESSION,
        default_str: Some("!\"#$%&'()*+,-./:;<=>?@[\\]^`{|}~"),
        text: Some("Characters considered to separate words."),
        ..OptionsTableEntry::const_default()
    },
    // Window options
    OptionsTableEntry {
        name: "aggressive-resize",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_WINDOW,
        default_num: 0,
        text: Some(
            "When 'window-size' is 'smallest', whether the maximum size of a window is the smallest attached session where it is the current window ('on') or the smallest session it is linked to ('off')."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "allow-passthrough",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        choices: &OPTIONS_TABLE_ALLOW_PASSTHROUGH_LIST,
        default_num: 0,
        text: Some(
            "Whether applications are allowed to use the escape sequence to bypass tmux. Can be 'off' (disallowed), 'on' (allowed if the pane is visible), or 'all' (allowed even if the pane is invisible)."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "allow-rename",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        default_num: 0,
        text: Some("Whether applications are allowed to use the escape sequence to rename windows."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "allow-set-title",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        default_num: 1,
        text: Some(
            "Whether applications are allowed to use the escape sequence to set the pane title."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "alternate-screen",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        default_num: 1,
        text: Some("Whether applications are allowed to use the alternate screen."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "automatic-rename",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_WINDOW,
        default_num: 1,
        text: Some("Whether windows are automatically renamed."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "automatic-rename-format",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("#{?pane_in_mode,[tmux],#{pane_current_command}}#{?pane_dead,[dead],}"),
        text: Some("Format used to automatically rename windows."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "clock-mode-colour",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("themeblue"),
        text: Some("Colour of the clock in clock mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "clock-mode-style",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_WINDOW,
        choices: &OPTIONS_TABLE_CLOCK_MODE_STYLE_LIST,
        default_num: 1,
        text: Some("Time format of the clock in clock mode."),
        ..OptionsTableEntry::const_default()
    },
    // The display-panes options are window options in 3.8 (panes-mode
    // reads them from the pane's window). The colours are strings that
    // may hold formats (OPTIONS_TABLE_IS_COLOUR), with 3.8's theme
    // colours as defaults.
    OptionsTableEntry {
        name: "display-panes-active-colour",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("themered"),
        text: Some("Colour of the active pane for 'display-panes'."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "display-panes-border-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("bg=themedarkgrey,fg=themelightgrey"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of the pane borders in 'display-panes'."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "display-panes-colour",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        flags: OPTIONS_TABLE_IS_COLOUR,
        default_str: Some("themeblue"),
        text: Some("Colour of not active panes for 'display-panes'."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "display-panes-format",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("#[align=right]#{pane_unzoomed_width}x#{pane_unzoomed_height}"),
        text: Some("Format of text shown by 'display-panes', expanded for each pane."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "display-panes-time",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_WINDOW,
        minimum: 1,
        maximum: i32::MAX as u32,
        default_num: 1000,
        unit: Some("milliseconds"),
        text: Some("Time for which 'display-panes' should show pane numbers."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "copy-mode-match-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("bg=themecyan,fg=themeblack"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of search matches in copy mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "copy-mode-current-match-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("bg=thememagenta,fg=themeblack"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of the current search match in copy mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "copy-mode-mark-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("bg=themeyellow,fg=themeblack"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of the marked line in copy mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "copy-mode-position-format",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        default_str: Some(OPTIONS_TABLE_COPY_MODE_POSITION_FORMAT),
        text: Some("Format of the position indicator in copy mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "copy-mode-position-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("#{E:mode-style}"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of position indicator in copy mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "copy-mode-selection-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("#{E:mode-style}"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of selection in copy mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "copy-mode-current-line-number-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        // tmux 3.8 has the theme's yellow.
        default_str: Some("fg=themeyellow"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of current line number in copy mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "copy-mode-current-line-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("default"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of the line containing the cursor in copy mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "copy-mode-line-number-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        // tmux 3.8 has the theme's light grey.
        default_str: Some("fg=themelightgrey,dim"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of line numbers in copy mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "copy-mode-line-numbers",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_WINDOW,
        choices: &OPTIONS_TABLE_COPY_MODE_LINE_NUMBERS_LIST,
        default_num: 0,
        text: Some("Line number mode in copy mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "fill-character",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        // tmux 3.8 adds theme colours: a dark grey background inside
        // and a light grey character outside.
        default_str: Some("#{?is_inside,#[bg=themedarkgrey] ,#[fg=themelightgrey]#[acs]~}"),
        text: Some("Format used to fill unused parts of window."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "main-pane-height",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("24"),
        text: Some(
            "Height of the main pane in the 'main-horizontal' layout. This may be a percentage, for example '10%'."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "main-pane-width",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("80"),
        text: Some(
            "Width of the main pane in the 'main-vertical' layout. This may be a percentage, for example '10%'."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "mode-keys",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_WINDOW,
        choices: &OPTIONS_TABLE_MODE_KEYS_LIST,
        default_num: ModeKey::Emacs as i64,
        text: Some("Key set used in copy mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "mode-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        flags: OPTIONS_TABLE_IS_STYLE,
        default_str: Some("noattr,bg=themeyellow,fg=themeblack"),
        separator: Some(","),
        text: Some("Style of indicators and highlighting in modes."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "monitor-activity",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_WINDOW,
        default_num: 0,
        text: Some("Whether an alert is triggered by activity."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "monitor-bell",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_WINDOW,
        default_num: 1,
        text: Some("Whether an alert is triggered by a bell."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "monitor-silence",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_WINDOW,
        minimum: 0,
        maximum: i32::MAX as u32,
        default_num: 0,
        text: Some("Time after which an alert is triggered by silence. Zero means no alert."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "other-pane-height",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("0"),
        text: Some(
            "Height of the other panes in the 'main-horizontal' layout. This may be a percentage, for example '10%'."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "other-pane-width",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("0"),
        text: Some(
            "Height of the other panes in the 'main-vertical' layout. This may be a percentage, for example '10%'."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "pane-active-border-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        default_str: Some("fg=#{?pane_modal_flag,themeblue,#{?pane_marked,thememagenta,#{?synchronize-panes,themered,#{?pane_in_mode,themeyellow,themegreen}}}}"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of the active pane border."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "pane-base-index",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_WINDOW,
        minimum: 0,
        maximum: u16::MAX as u32,
        default_num: 0,
        text: Some("Index of the first pane in each window."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "pane-border-format",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        default_str: Some(concat!(
            "#{?pane_active,#[reverse],}#{pane_index}#[default] ",
            "\"#{pane_title}\"",
            "#{?#{mouse},",
            "#[align=right]",
            "#[range=control|7][",
            "#{?#{pane_floating_flag},t,f}",
            "]#[norange]",
            "#[range=control|8][",
            "#{?#{window_zoomed_flag},u,z}",
            "]#[norange]",
            "#[range=control|9][x]#[norange]",
            ",}"
        )),
        text: Some("Format of text in the pane status lines."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "pane-border-indicators",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_WINDOW,
        choices: &OPTIONS_TABLE_PANE_BORDER_INDICATORS_LIST,
        default_num: PaneBorderIndicator::Colour as i64,
        text: Some(
            "Whether to indicate the active pane by colouring border or displaying arrow markers."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "pane-border-lines",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        choices: &OPTIONS_TABLE_PANE_BORDER_LINES_LIST,
        default_num: PaneLines::Single as i64,
        text: Some(
            "Type of characters used to draw pane border lines. Some of these are only supported on terminals with UTF-8 support."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "pane-border-status",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        choices: &OPTIONS_TABLE_PANE_STATUS_LIST,
        default_num: PaneStatus::Off as i64,
        text: Some("Position of the pane status lines."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "pane-border-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        default_str: Some("fg=themelightgrey"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of the pane status lines."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "pane-colours",
        type_: OptionType::Colour,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        default_str: Some(""),
        flags: OPTIONS_TABLE_IS_ARRAY,
        text: Some("The default colour palette for colours zero to 255."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "popup-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("bg=themedarkgrey,fg=themewhite"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Default style of popups."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "popup-border-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("bg=themedarkgrey,fg=themelightgrey"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Default style of popup borders."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "popup-border-lines",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_WINDOW,
        choices: &OPTIONS_TABLE_POPUP_BORDER_LINES_LIST,
        default_num: BoxLines::Single as i64,
        text: Some(
            "Type of characters used to draw popup border lines. Some of these are only supported on terminals with UTF-8 support."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "remain-on-exit",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        choices: &OPTIONS_TABLE_REMAIN_ON_EXIT_LIST,
        default_num: 0,
        text: Some(
            "Whether panes should remain ('on'), remain until a key is pressed after any exit ('key') or after a failure ('failed-key'), or be automatically killed ('off' or 'failed') when the program inside exits."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "remain-on-exit-format",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        default_str: Some(
            "Pane is dead (#{?#{!=:#{pane_dead_status},},status #{pane_dead_status},}#{?#{!=:#{pane_dead_signal},},signal #{pane_dead_signal},}, #{t:pane_dead_time})",
        ),
        text: Some(
            "Message shown after the program in a pane has exited, if remain-on-exit is enabled."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "scroll-on-clear",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        default_num: 1,
        text: Some(
            "Whether the contents of the screen should be scrolled into history when clearing the whole screen."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "switch-mode-match-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        default_str: Some("bg=cyan fg=black"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of matched characters in switch mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "synchronize-panes",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        default_num: 0,
        text: Some("Whether typing should be sent to all panes simultaneously."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "tiled-layout-max-columns",
        type_: OptionType::Number,
        scope: OPTIONS_TABLE_WINDOW,
        minimum: 0,
        maximum: u16::MAX as u32,
        default_num: 0,
        text: Some("Maximum number of columns in the 'tiled' layout. A value of 0 means no limit."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "tree-mode-border-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        flags: OPTIONS_TABLE_IS_STYLE,
        default_str: Some("bg=themedarkgrey,fg=themelightgrey"),
        separator: Some(","),
        text: Some("Style of borders in tree mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "tree-mode-preview-format",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        default_str: Some("#{?pane_format,#{pane_index}:#{pane_title},#{window_index}:#{window_name}}"),
        text: Some("Format of the preview indicator in tree mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "tree-mode-preview-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        flags: OPTIONS_TABLE_IS_STYLE,
        default_str: Some(
            "fg=#{?#{||:#{&&:#{pane_format},#{pane_active}},#{&&:#{window_format},#{window_active}}},themered,themeblue}",
        ),
        separator: Some(","),
        text: Some("Style of preview indicator in tree mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "tree-mode-selection-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        flags: OPTIONS_TABLE_IS_STYLE,
        default_str: Some("#{E:mode-style}"),
        separator: Some(","),
        text: Some("Style of the selected line in tree mode."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "window-active-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        default_str: Some("default"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Default style of the active pane."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "window-pane-current-status-format",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("#P:[#T]#{?pane_flags,#{pane_flags}, }"),
        text: Some("Format of the current window pane in the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "window-pane-status-format",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("#P:[#T]#{?pane_flags,#{pane_flags}, }"),
        text: Some("Format of window panes in the status line, except the current pane."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "window-size",
        type_: OptionType::Choice,
        scope: OPTIONS_TABLE_WINDOW,
        choices: &OPTIONS_TABLE_WINDOW_SIZE_LIST,
        default_num: WindowSizeOption::Latest as i64,
        text: Some(
            "How window size is calculated. 'latest' uses the size of the most recently used client, 'largest' the largest client, 'smallest' the smallest client and 'manual' a size set by the 'resize-window' command."
        ),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "window-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW | OPTIONS_TABLE_PANE,
        default_str: Some("default"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Default style of panes that are not the active pane."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "window-status-activity-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("reverse"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of windows in the status line with an activity alert."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "window-status-bell-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("reverse"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of windows in the status line with a bell alert."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "window-status-current-format",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("#I:#W#{?window_flags,#{window_flags}, }"),
        text: Some("Format of the current window in the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "window-status-current-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("underscore"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of the current window in the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "window-status-format",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("#I:#W#{?window_flags,#{window_flags}, }"),
        text: Some("Format of windows in the status line, except the current window."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "window-status-last-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("default"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of the last window in the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "window-status-separator",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some(" "),
        text: Some("Separator between windows in the status line."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "window-status-style",
        type_: OptionType::String,
        scope: OPTIONS_TABLE_WINDOW,
        default_str: Some("default"),
        flags: OPTIONS_TABLE_IS_STYLE,
        separator: Some(","),
        text: Some("Style of windows in the status line, except the current and last windows."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "wrap-search",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_WINDOW,
        default_num: 1,
        text: Some("Whether searching in copy mode should wrap at the top or bottom."),
        ..OptionsTableEntry::const_default()
    },
    OptionsTableEntry {
        name: "xterm-keys",
        type_: OptionType::Flag,
        scope: OPTIONS_TABLE_WINDOW,
        default_num: 1,
        text: Some(
            "Whether xterm-style function key sequences should be sent. This option is no longer used."
        ),
        ..OptionsTableEntry::const_default()
    },
    // Hook options.
    options_table_hook!("after-bind-key", "", "Run after the bind-key command completes."),
    options_table_hook!("after-capture-pane", "", "Run after the capture-pane command completes."),
    options_table_hook!("after-copy-mode", "", "Run after the copy-mode command completes."),
    options_table_hook!("after-display-message", "", "Run after the display-message command completes."),
    options_table_hook!("after-display-panes", "", "Run after the display-panes command completes."),
    options_table_hook!("after-kill-pane", "", "Run after the kill-pane command completes."),
    options_table_hook!("after-list-buffers", "", "Run after the list-buffers command completes."),
    options_table_hook!("after-list-clients", "", "Run after the list-clients command completes."),
    options_table_hook!("after-list-keys", "", "Run after the list-keys command completes."),
    options_table_hook!("after-list-panes", "", "Run after the list-panes command completes."),
    options_table_hook!("after-list-sessions", "", "Run after the list-sessions command completes."),
    options_table_hook!("after-list-windows", "", "Run after the list-windows command completes."),
    options_table_hook!("after-load-buffer", "", "Run after the load-buffer command completes."),
    options_table_hook!("after-lock-server", "", "Run after the lock-server command completes."),
    options_table_hook!("after-new-session", "", "Run after the new-session command completes."),
    options_table_hook!("after-new-window", "", "Run after the new-window command completes."),
    options_table_hook!("after-paste-buffer", "", "Run after the paste-buffer command completes."),
    options_table_hook!("after-pipe-pane", "", "Run after the pipe-pane command completes."),
    options_table_hook!("after-refresh-client", "", "Run after the refresh-client command completes."),
    options_table_hook!("after-rename-session", "", "Run after the rename-session command completes."),
    options_table_hook!("after-rename-window", "", "Run after the rename-window command completes."),
    options_table_hook!("after-resize-pane", "", "Run after the resize-pane command completes."),
    options_table_hook!("after-resize-window", "", "Run after the resize-window command completes."),
    options_table_hook!("after-save-buffer", "", "Run after the save-buffer command completes."),
    options_table_hook!("after-select-layout", "", "Run after the select-layout command completes."),
    options_table_hook!("after-select-pane", "", "Run after the select-pane command completes."),
    options_table_hook!("after-select-window", "", "Run after the select-window command completes."),
    options_table_hook!("after-send-keys", "", "Run after the send-keys command completes."),
    options_table_hook!("after-set-buffer", "", "Run after the set-buffer command completes."),
    options_table_hook!("after-set-environment", "", "Run after the set-environment command completes."),
    options_table_hook!("after-set-hook", "", "Run after the set-hook command completes."),
    options_table_hook!("after-set-option", "", "Run after the set-option command completes."),
    options_table_hook!("after-show-environment", "", "Run after the show-environment command completes."),
    options_table_hook!("after-show-messages", "", "Run after the show-messages command completes."),
    options_table_hook!("after-show-options", "", "Run after the show-options command completes."),
    options_table_hook!("after-split-window", "", "Run after the split-window command completes."),
    options_table_hook!("after-swap-window", "", "Run after the swap-window command completes."),
    options_table_hook!("after-unbind-key", "", "Run after the unbind-key command completes."),
    options_table_hook!("alert-activity", "", "Run when a window has activity."),
    options_table_hook!("alert-bell", "", "Run when a window has received a bell."),
    options_table_hook!("alert-silence", "", "Run when a window has been silent."),
    options_table_hook!("client-active", "", "Run when a client becomes the latest active client of its session."),
    options_table_hook!("client-attached", "", "Run when a client is attached."),
    options_table_hook!("client-created", "", "Run when a client is created."),
    options_table_hook!("client-closed", "", "Run when a client is closed."),
    options_table_hook!("client-detached", "", "Run when a client is detached."),
    options_table_hook!("client-focus-in", "", "Run when focus enters a client."),
    options_table_hook!("client-focus-out", "", "Run when focus exits a client."),
    options_table_hook!("client-resized", "", "Run when a client is resized."),
    options_table_hook!("client-session-changed", "", "Run when a client's attached session is changed."),
    options_table_hook!("client-light-theme", "", "Run when a client switches to a light theme."),
    options_table_hook!("client-dark-theme", "", "Run when a client switches to a dark theme."),
    options_table_hook!("command-error", "", "Run when a command fails."),
    options_table_hook!("marked-pane-changed", "", "Run when the marked pane is set or cleared."),
    options_table_pane_hook!("pane-activity", "", "Run when there is new output in a pane."),
    options_table_pane_hook!("pane-bell", "", "Run when a pane receives a bell."),
    options_table_pane_hook!("pane-command-finished", "", "Run when an OSC 133 command finishes in a pane."),
    options_table_pane_hook!("pane-command-started", "", "Run when an OSC 133 command starts in a pane."),
    options_table_pane_hook!("pane-created", "", "Run when a pane is created or respawned."),
    options_table_pane_hook!("pane-died", "", "Run when the program running in a pane exits, but remain-on-exit is on so the pane has not closed."),
    options_table_pane_hook!("pane-exited", "", "Run when the program running in a pane exits."),
    options_table_pane_hook!("pane-focus-in", "", "Run when the focus enters a pane, if the focus-events option is on."),
    options_table_pane_hook!("pane-focus-out", "", "Run when the focus exits a pane, if the focus-events option is on."),
    options_table_pane_hook!("pane-mode-changed", "", "Run when a pane changes mode."),
    options_table_pane_hook!("pane-mode-entered", "", "Run when a pane enters a mode."),
    options_table_pane_hook!("pane-mode-exited", "", "Run when a pane exits a mode."),
    options_table_pane_hook!("pane-moved", "", "Run when a pane is moved to another window."),
    options_table_pane_hook!("pane-prompt-closed", "", "Run when a prompt in a pane is closed."),
    options_table_pane_hook!("pane-prompt-opened", "", "Run when a prompt is opened in a pane."),
    options_table_pane_hook!("pane-resized", "", "Run when a pane is resized."),
    options_table_pane_hook!("pane-set-clipboard", "", "Run when the terminal clipboard is set using the xterm escape sequence."),
    options_table_pane_hook!("pane-shell-prompt", "", "Run when an OSC 133 shell prompt starts in a pane."),
    options_table_pane_hook!("pane-title-changed", "", "Run when a pane title is changed."),
    options_table_hook!("session-closed", "", "Run when a session is closed."),
    options_table_hook!("session-created", "", "Run when a new session is created."),
    options_table_hook!("session-added-to-group", "", "Run when a session is added to a session group."),
    options_table_hook!("session-renamed", "", "Run when a session is renamed."),
    options_table_hook!("session-removed-from-group", "", "Run when a session is removed from a session group."),
    options_table_hook!("session-window-changed", "", "Run when a session changes its active window."),
    options_table_window_hook!("window-created", "", "Run when a window is created."),
    options_table_window_hook!("window-closed", "", "Run when a window is closed."),
    options_table_window_hook!("window-layout-changed", "", "Run when a window layout is changed."),
    options_table_hook!("window-linked", "", "Run when a window is linked into a session."),
    options_table_window_hook!("window-pane-changed", "", "Run when a window changes its active pane."),
    options_table_window_hook!("window-renamed", "", "Run when a window is renamed."),
    options_table_window_hook!("window-resized", "", "Run when a window is resized. This may be after the client-resized hook is run."),
    options_table_window_hook!("window-unzoomed", "", "Run when a window is unzoomed."),
    options_table_window_hook!("window-zoomed", "", "Run when a window is zoomed."),
    options_table_hook!("window-unlinked", "", "Run when a window is unlinked from a session."),
];
