// Copyright (c) 2009 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! Window name management.
//!
//! Handles automatic window renaming based on the running command.
//! When `automatic-rename` is enabled, tmux periodically checks if the
//! active pane's command has changed and updates the window title.
//!
//! Key functions:
//! - [`parse_window_name`]: Extracts a clean program name from a command string.
//!   Strips quotes, `"exec "` prefix, leading whitespace and dashes (login shells),
//!   trailing non-printable characters, and takes the basename for absolute paths.
//! - [`check_window_name`]: Timer-driven check that reformats the window name
//!   using `automatic-rename-format` when the active pane changes.
//! - [`default_window_name`]: Returns the default name for a window based on
//!   the active pane's command or shell.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt as _;
use std::ptr::null_mut;
use std::time::Duration;

use tmux_event::timer_add;

use crate::cmd::cmd_stringify_argv;
use crate::format::{
    FORMAT_WINDOW, FormatFlags, format_create, format_defaults_pane, format_defaults_window,
    format_expand,
};
use crate::libc::basename_bytes;
use crate::options::{options_get_number, options_get_string};
use crate::server::fns::{server_redraw_window_borders, server_status_window};
use crate::timestamp::Timestamp;
use crate::window::{
    Window, WindowId, WindowPaneFlags, window_active_pane, window_from_id, window_set_name,
};

/// Automatic name refresh interval. Must be less than a second.
pub const NAME_INTERVAL: std::time::Duration = std::time::Duration::from_micros(500000);

/// How long until a window may be renamed again: zero once
/// `NAME_INTERVAL` has passed since `name_time`, its last rename, else
/// the rest of the interval (C's `name_time_expired`, in microseconds
/// there). A rename in another second, also a later one when the clock
/// went back, counts as expired, as in C.
fn name_time_left(name_time: Timestamp, now: Timestamp) -> Duration {
    let offset = now.minus(name_time);
    // After minus the microseconds are between 0 and 999999.
    let elapsed = Duration::from_micros(offset.usec as u64);
    if offset.sec != 0 || elapsed > NAME_INTERVAL {
        Duration::ZERO
    } else {
        NAME_INTERVAL - elapsed
    }
}

/// Check if the active pane's command has changed and update the window name.
/// Rate-limited by `NAME_INTERVAL` to avoid excessive renames.
pub unsafe fn check_window_name(w: *mut Window) {
    unsafe {
        let active = window_active_pane(w);
        if active.is_null() {
            return;
        }

        if options_get_number((*w).options, "automatic-rename") == 0 {
            return;
        }

        if !(*active)
            .flags
            .intersects(WindowPaneFlags::PANE_CHANGED)
        {
            // log_debug!("@{} pane not changed", (*w).id);
            return;
        }
        log_debug!("@{} pane changed", (*w).id);

        let now = Timestamp::now();
        let left = name_time_left((*w).name_time, now);
        if !left.is_zero() {
            if (*w).name_event.is_none() {
                log_debug!("@{} timer queued ({})", (*w).id, left.as_micros());
                let wid = WindowId((*w).id);
                (*w).name_event = timer_add(
                    left,
                    Box::new(move || {
                        let Some(w) = window_from_id(wid) else { return };
                        log_debug!("@{} timer expired", (*w).id);
                    }),
                );
            } else {
                log_debug!("@{} timer already queued ({})", (*w).id, left.as_micros());
            }
            return;
        }
        (*w).name_time = now;
        (*w).name_event = None;

        (*active).flags &= !WindowPaneFlags::PANE_CHANGED;

        let name = format_window_name(w);
        let name_str = name.to_string_lossy();
        let cur = (*w).name.as_deref().unwrap_or("");
        if name_str != cur {
            log_debug!("@{} name {} (was {})", (*w).id, name_str, cur);
            window_set_name(w, name.to_bytes(), true);
            server_redraw_window_borders(w);
            server_status_window(w);
        } else {
            log_debug!("@{} not changed (still {})", (*w).id, cur);
        }

    }
}

/// Returns the default name for a window based on the active pane's command.
pub unsafe fn default_window_name(w: *mut Window) -> String {
    unsafe {
        let active = window_active_pane(w);
        if active.is_null() {
            return String::new();
        }

        let cmd = cmd_stringify_argv(&(*active).argv);
        if !cmd.is_empty() {
            parse_window_name(cmd.as_bytes())
        } else {
            match (*active).shell.as_deref() {
                Some(shell) => parse_window_name(shell.as_os_str().as_bytes()),
                None => String::new(),
            }
        }
    }
}

unsafe fn format_window_name(w: *mut Window) -> CString {
    unsafe {
        let mut ft = format_create(
            null_mut(),
            null_mut(),
            (FORMAT_WINDOW | (*w).id) as i32,
            FormatFlags::empty(),
        );
        format_defaults_window(&mut ft, w);
        format_defaults_pane(&mut ft, window_active_pane(w));

        let fmt = options_get_string((*w).options, "automatic-rename-format");
        format_expand(&ft, fmt.to_bytes())
    }
}

/// Extracts a clean program name from a command string.
///
/// Processing steps:
/// 1. Strip leading and trailing double quotes
/// 2. Strip `"exec "` prefix
/// 3. Skip leading spaces and dashes (login shell convention: `-bash`)
/// 4. Take only the first word (up to first space)
/// 5. Strip trailing non-alphanumeric, non-punctuation bytes
/// 6. If the result starts with `/`, take the basename
pub fn parse_window_name(input: &[u8]) -> String {
    let end = input.iter().position(|&b| b == 0).unwrap_or(input.len());
    let mut name = &input[..end];

    if let Some(rest) = name.strip_prefix(b"\"") {
        name = rest;
    }
    if let Some(quote) = name.iter().position(|&b| b == b'"') {
        name = &name[..quote];
    }
    if let Some(rest) = name.strip_prefix(b"exec ") {
        name = rest;
    }
    while let [b' ' | b'-', rest @ ..] = name {
        name = rest;
    }
    if let Some(space) = name.iter().position(|&b| b == b' ') {
        name = &name[..space];
    }
    // The first byte stays even if it would be stripped.
    while let [rest @ .., last] = name
        && !rest.is_empty()
        && !last.is_ascii_alphanumeric()
        && !last.is_ascii_punctuation()
    {
        name = rest;
    }

    if name.starts_with(b"/") {
        name = basename_bytes(name);
    }
    String::from_utf8_lossy(name).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper: call `parse_window_name` with a Rust string.
    fn parse(input: &str) -> String {
        parse_window_name(input.as_bytes())
    }

    // ---------------------------------------------------------------
    // Basic command names
    // ---------------------------------------------------------------

    #[test]
    fn simple_command() {
        assert_eq!(parse("vim"), "vim");
    }

    #[test]
    fn command_with_args() {
        assert_eq!(parse("vim foo.txt"), "vim");
    }

    #[test]
    fn empty_input() {
        assert_eq!(parse(""), "");
    }

    // ---------------------------------------------------------------
    // Quote stripping
    // ---------------------------------------------------------------

    #[test]
    fn strips_leading_quote() {
        assert_eq!(parse("\"bash\""), "bash");
    }

    #[test]
    fn strips_quotes_with_args() {
        assert_eq!(parse("\"vim\" foo.txt"), "vim");
    }

    // ---------------------------------------------------------------
    // "exec " prefix
    // ---------------------------------------------------------------

    #[test]
    fn strips_exec_prefix() {
        assert_eq!(parse("exec bash"), "bash");
    }

    #[test]
    fn exec_with_quoted() {
        assert_eq!(parse("\"exec zsh\""), "zsh");
    }

    // ---------------------------------------------------------------
    // Login shell dashes
    // ---------------------------------------------------------------

    #[test]
    fn strips_leading_dash() {
        assert_eq!(parse("-bash"), "bash");
    }

    #[test]
    fn strips_multiple_dashes() {
        assert_eq!(parse("--zsh"), "zsh");
    }

    #[test]
    fn strips_leading_spaces() {
        assert_eq!(parse("  vim"), "vim");
    }

    #[test]
    fn strips_mixed_space_dash() {
        assert_eq!(parse(" -bash"), "bash");
    }

    // ---------------------------------------------------------------
    // Basename for absolute paths
    // ---------------------------------------------------------------

    #[test]
    fn basename_of_absolute_path() {
        assert_eq!(parse("/usr/bin/vim"), "vim");
    }

    #[test]
    fn basename_with_args() {
        assert_eq!(parse("/bin/bash --login"), "bash");
    }

    #[test]
    fn relative_path_not_basenamed() {
        // Relative paths are not stripped, only absolute paths starting with /
        assert_eq!(parse("./foo"), "./foo");
    }

    #[test]
    fn bytes_that_are_not_utf8() {
        // The trailing bytes of a character are not alphanumeric, so they
        // go as C strips them, and other bytes show as U+FFFD.
        assert_eq!(parse_window_name(b"/usr/bin/caf\xc3\xa9"), "caf");
        assert_eq!(parse_window_name(b"x\xffy"), "x\u{fffd}y");
    }

    // ---------------------------------------------------------------
    // Combined transformations
    // ---------------------------------------------------------------

    #[test]
    fn exec_with_path() {
        assert_eq!(parse("exec /usr/bin/python3"), "python3");
    }

    #[test]
    fn quoted_exec_path_with_args() {
        assert_eq!(parse("\"exec /usr/local/bin/node\" server.js"), "node");
    }

    #[test]
    fn login_shell_path() {
        assert_eq!(parse("-/bin/zsh"), "zsh");
    }

    #[test]
    fn rename_interval() {
        let t = |sec, usec| Timestamp { sec, usec };
        assert_eq!(name_time_left(t(10, 0), t(10, 100_000)), Duration::from_micros(400_000));
        assert_eq!(name_time_left(t(10, 0), t(10, 600_000)), Duration::ZERO);
        // Another second counts as expired, also a clock that went back.
        assert_eq!(name_time_left(t(10, 900_000), t(11, 100_000)), Duration::from_micros(300_000));
        assert_eq!(name_time_left(t(10, 0), t(11, 0)), Duration::ZERO);
        assert_eq!(name_time_left(t(10, 0), t(9, 0)), Duration::ZERO);
    }
}
