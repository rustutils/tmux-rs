// Copyright (c) 2008 Nicholas Marriott <nicholas.marriott@gmail.com>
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

//! What has to happen after an option changes, as `options_push_changes`
//! in options.c. Callers that set options run it once they are done.
//!
//! This reaches into many subsystems, which is why it is apart from the
//! store. 3.8 has more cases for features tmux-rs does not have yet
//! (pane scrollbars, codepoint-widths and
//! input-buffer-size). They are added with those features.

use std::ptr::null_mut;

use crate::server::state::{each_client, each_client_mut, live_session_ids, live_window_ids, server_state};
use crate::alerts::alerts_reset_all;
use crate::colour::colour_palette_from_option;
use crate::layout::layout_fix_panes;
use crate::options::options_get_number;
use crate::screen::redraw::redraw_invalidate_all_scenes;
use crate::server::client::{client_session, server_client_set_key_table, server_client_update_theme_colours};
use crate::server::fns::server_redraw_client;
use crate::session::{session_update_history};
use crate::status::{status_timer_start_all, status_update_cache};
use crate::tty::keys::tty_keys_build;
use crate::tty::{TtyFlags, tty_invalidate};
use crate::window::border::window_set_fill_cells;
use crate::window::resize::recalculate_sizes;
use crate::window::{WindowPane, WindowPaneFlags, window_active_pane, window_options, window_pane_default_cursor};

/// Applies a change to option `name`: rebuilds what depends on it, then
/// updates the status line caches, recalculates sizes and redraws every
/// attached client.
pub unsafe fn options_push_changes(name: &str) {
    unsafe {
        log_debug!("options_push_changes: {}", name);

        if name == "theme" || name.starts_with("dark-theme-") || name.starts_with("light-theme-") {
            // The theme colours expand formats, which read the client,
            // so it is changed in a borrow of its own.
            each_client(|c| {
                server_client_update_theme_colours(Some(c));
                if c.tty_flags().intersects(TtyFlags::TTY_OPENED) {
                    c.with_tty(tty_invalidate);
                }
            });
            each_client_mut(server_redraw_client);
        }

        if name == "automatic-rename" {
            for w in live_window_ids() {
                let active = window_active_pane(w);
                if active.is_null() {
                    continue;
                }
                if options_get_number(window_options(w), name) != 0 {
                    (*active).flags |= WindowPaneFlags::PANE_CHANGED;
                }
            }
        }

        if name == "cursor-colour" || name == "cursor-style" {
            for wp in all_panes() {
                window_pane_default_cursor(wp);
            }
        }

        if name == "fill-character" {
            for w in live_window_ids() {
                window_set_fill_cells(w);
            }
        }

        if name == "key-table" {
            each_client_mut(|c| server_client_set_key_table(c, None));
        }

        if name == "user-keys" {
            each_client(|c| {
                if c.tty_flags().intersects(TtyFlags::TTY_OPENED) {
                    c.with_tty(tty_keys_build);
                }
            });
        }

        if name == "status" || name == "status-interval" {
            status_timer_start_all();
        }

        // 3.8 lists the scrollbar options here too.
        if matches!(
            name,
            "status" | "status-position" | "pane-border-indicators" | "pane-border-lines" | "pane-border-status"
        ) {
            redraw_invalidate_all_scenes();
        }

        if name == "monitor-silence" {
            alerts_reset_all();
        }

        if name == "window-style" || name == "window-active-style" {
            for wp in all_panes() {
                (*wp).flags |=
                    WindowPaneFlags::PANE_STYLECHANGED | WindowPaneFlags::PANE_THEMECHANGED;
            }
        }

        // A style can refer to a user option, so recheck styles when one
        // changes.
        if name.starts_with('@') {
            for wp in all_panes() {
                (*wp).flags |= WindowPaneFlags::PANE_STYLECHANGED;
            }
        }

        if name == "pane-colours" {
            for wp in all_panes() {
                colour_palette_from_option(Some(&mut (*wp).term.palette), (*wp).options);
            }
        }

        if name == "pane-border-status" {
            for w in live_window_ids() {
                layout_fix_panes(w, null_mut());
            }
        }

        if name == "history-limit" {
            for s in live_session_ids() {
                session_update_history(s);
            }
        }

        for s in live_session_ids() {
            status_update_cache(s);
        }

        recalculate_sizes();

        each_client_mut(|c| {
            if client_session(c).is_some() {
                server_redraw_client(c);
            }
        });
    }
}

/// Every pane, collected first so the loops above can change panes.
unsafe fn all_panes() -> Vec<*mut WindowPane> {
    unsafe { (*server_state()).live_panes.values().copied().collect() }
}
