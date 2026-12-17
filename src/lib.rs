// Copyright (c) 2007 Nicholas Marriott <nicholas.marriott@gmail.com>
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
#![cfg_attr(doc, doc = include_str!("../README.md"))]
#![cfg_attr(
    fuzzing,
    allow(
        private_interfaces,
        reason = "we use the fuzzing config flag to mark modules public which otherwise wouldn't be in order to fuzz internal implementations"
    )
)]

#[macro_use] // log_debug!, fatalx_!
extern crate tmux_log;

pub use crate::tmux::tmux_main;

mod libc;

#[cfg(feature = "sixel")]
mod image;
#[cfg(feature = "sixel")]
mod image_sixel;

#[cfg(feature = "utempter")]
mod utempter;

macro_rules! cfg_pub_mods {
    ($( mod $mod_name:ident; )*) => {
        $(
            #[cfg(fuzzing)]
            pub mod $mod_name;

            #[cfg(not(fuzzing))]
            mod $mod_name;
        )*
    };
}

cfg_pub_mods! {
    mod alerts;
    mod arguments;
    mod bitstr;
    mod capture;
    mod cfg;
    mod clean_name;
    mod cli;
    mod client;
    mod client_keys;
    mod client_mouse;
    mod cmd;
    mod cmd_parse;
    mod colour;
    mod compat;
    mod control;
    mod control_notify;
    mod customize_input;
    mod customize_preview;
    mod environ;
    mod events;
    mod ffi;
    mod file;
    mod format;
    mod format_draw;
    mod format_env;
    mod format_jobs;
    mod format_vars;
    mod fuzzy;
    mod global;
    mod hook_monitor;
    mod hooks;
    mod hyperlinks;
    mod input;
    mod input_keys;
    mod input_parser;
    mod job;
    mod json;
    mod key_bindings;
    mod key_bytes;
    mod key_codes;
    mod key_string;
    mod layout;
    mod links;
    mod menu;
    mod message_log;
    mod mode_ops;
    mod mode_tree;
    mod monitor;
    mod names;
    mod options;
    mod options_table;
    mod osdep;
    mod overlay;
    mod overlay_ops;
    mod pane_list;
    mod pane_ops;
    mod pane_pipe;
    mod pane_prompt;
    mod pane_terminal;
    mod paste;
    mod placement;
    mod popup;
    mod proc;
    mod prompt;
    mod prompt_draw;
    mod prompt_history;
    mod redraw_scene;
    mod resize;
    mod screen;
    mod screen_redraw;
    mod screen_write;
    mod screen_writer;
    mod server;
    mod server_acl;
    mod server_client;
    mod server_fn;
    mod session;
    mod session_ops;
    mod sort;
    mod sort_get;
    mod spawn;
    mod status;
    mod status_line;
    mod style;
    mod text_bytes;
    mod timestamp;
    mod tmux;
    mod tree_preview;
    mod tty;
    mod tty_acs;
    mod tty_cmd;
    mod tty_draw;
    mod tty_fd;
    mod tty_features;
    mod tty_keys;
    mod tty_out;
    mod tty_shown;
    mod tty_store;
    mod tty_term;
    mod utf8;
    mod wait_channel;
    mod window;
    mod window_border;
    mod window_buffer;
    mod window_client;
    mod window_clock;
    mod window_copy;
    mod window_customize;
    mod window_ops;
    mod window_panes;
    mod window_size;
    mod window_state;
    mod window_switch;
    mod window_tree;
    mod window_visible;
}
