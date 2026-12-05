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

use std::time::Duration;

use crate::libc::{strchr, strcspn, strlen, strncmp};
use crate::*;
use crate::options_::*;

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
pub unsafe fn check_window_name(w: *mut window) {
    unsafe {
        let active = window_active_pane(w);
        if active.is_null() {
            return;
        }

        if options_get_number_((*w).options, "automatic-rename") == 0 {
            return;
        }

        if !(*active)
            .flags
            .intersects(window_pane_flags::PANE_CHANGED)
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

        (*active).flags &= !window_pane_flags::PANE_CHANGED;

        let name = format_window_name(w);
        let name_str = std::ffi::CStr::from_ptr(name.cast()).to_string_lossy();
        let cur = (*w).name.as_deref().unwrap_or("");
        if name_str != cur {
            log_debug!("@{} name {} (was {})", (*w).id, name_str, cur);
            window_set_name(w, name, true);
            server_redraw_window_borders(w);
            server_status_window(w);
        } else {
            log_debug!("@{} not changed (still {})", (*w).id, cur);
        }

        free(name as _);
    }
}

/// Returns the default name for a window based on the active pane's command.
pub unsafe fn default_window_name(w: *mut window) -> String {
    unsafe {
        let active = window_active_pane(w);
        if active.is_null() {
            return String::new();
        }

        let cmd =
            CString::new(cmd_stringify_argv((*active).argc, (*active).argv)).unwrap();
        if !cmd.is_empty() {
            parse_window_name(cmd.as_ptr().cast())
        } else {
            let shell_c = (*active).shell.as_deref()
                .and_then(|p| std::ffi::CString::new(p.to_string_lossy().as_bytes()).ok());
            match shell_c {
                Some(c) => parse_window_name(c.as_ptr().cast()),
                None => String::new(),
            }
        }
    }
}

unsafe fn format_window_name(w: *mut window) -> *const u8 {
    unsafe {
        let ft = format_create(
            null_mut(),
            null_mut(),
            (FORMAT_WINDOW | (*w).id) as i32,
            format_flags::empty(),
        );
        format_defaults_window(ft, w);
        format_defaults_pane(ft, window_active_pane(w));

        let fmt = options_get_string_((*w).options, "automatic-rename-format");
        let name = format_expand(ft, fmt);

        format_free(ft);
        name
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
pub unsafe fn parse_window_name(in_: *const u8) -> String {
    unsafe {
        let sizeof_exec: usize = 6; // sizeof "exec "
        let copy: *mut u8 = xstrdup(in_).cast().as_ptr();
        let mut name = copy;
        if *name == b'"' {
            name = name.wrapping_add(1);
        }
        *name.add(strcspn(name, c!("\""))) = b'\0';

        if strncmp(name, c!("exec "), sizeof_exec - 1) == 0 {
            name = name.wrapping_add(sizeof_exec - 1);
        }

        while *name == b' ' || *name == b'-' {
            name = name.wrapping_add(1);
        }

        let mut ptr = strchr(name, b' ' as _);
        if !ptr.is_null() {
            *ptr = b'\0' as _;
        }

        if *name != b'\0' {
            ptr = name.add(strlen(name) - 1);
            while ptr > name
                && !(*ptr).is_ascii_alphanumeric()
                && !(*ptr).is_ascii_punctuation()
            {
                *ptr = b'\0';
                ptr = ptr.wrapping_sub(1);
            }
        }

        let tmp = if *name == b'/' {
            basename(cstr_to_str(name)).to_string()
        } else {
            cstr_to_str(name).to_string()
        };
        free(copy as _);
        tmp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper: call `parse_window_name` with a Rust string.
    fn parse(input: &str) -> String {
        let c = CString::new(input).unwrap();
        unsafe { parse_window_name(c.as_ptr().cast()) }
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
