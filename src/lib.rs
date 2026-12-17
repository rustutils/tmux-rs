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
    mod colour;
    mod compat;
    mod control;
    mod environ;
    mod events;
    mod ffi;
    mod file;
    mod format;
    mod fuzzy;
    mod global;
    mod hooks;
    mod hyperlinks;
    mod input;
    mod job;
    mod json;
    mod keys;
    mod layout;
    mod links;
    mod menu;
    mod message_log;
    mod modes;
    mod monitor;
    mod names;
    mod options;
    mod osdep;
    mod overlay;
    mod pane;
    mod paste;
    mod placement;
    mod popup;
    mod proc;
    mod prompt;
    mod redraw_scene;
    mod resize;
    mod screen;
    mod server;
    mod session;
    mod sort;
    mod spawn;
    mod status;
    mod style;
    mod text_bytes;
    mod timestamp;
    mod tmux;
    mod tty;
    mod utf8;
    mod wait_channel;
    mod window;
}
