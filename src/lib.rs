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
#![allow(
    non_camel_case_types,
    reason = "this lint is here instead of in Cargo.toml because of a bug in rust analyzer"
)]

use std::collections::BTreeMap;

mod libc;
pub(crate) use crate::libc::errno;
pub(crate) use crate::libc::*;
pub(crate) use crate::libc::{free_, memcpy_, memcpy__, streq_};
pub(crate) use crate::prompt_history::PromptType;
pub(crate) use crate::window_visible::VisibleRanges;

#[macro_use] // evbuffer_add_printf!
extern crate tmux_event;
use tmux_event::*;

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
    mod cfg_;
    mod capture;
    mod placement;
    mod clean_name;
    mod cli;
    mod client_;
    mod cmd_;
    mod cmd_parse;
    mod colour;
    mod compat;
    mod control;
    mod control_notify;
    mod environ;
    mod events;
    mod file;
    mod format;
    mod format_draw_;
    mod format_env;
    mod format_jobs;
    mod fuzzy;
    mod hook_monitor;
    mod hooks;
    mod global;
    mod hyperlinks_;
    mod input;
    mod input_parser;
    mod input_keys;
    mod job_;
    mod key_bindings;
    mod key_string;
    mod layout;
    mod layout_custom;
    mod layout_set;
    mod message_log;
    mod monitor;
    mod menu_;
    mod mode_tree;
    mod names;
    mod options_;
    mod options_table;
    mod osdep;
    mod pane_ops;
    mod pane_pipe;
    mod pane_prompt;
    mod pane_terminal;
    mod paste;
    mod prompt;
    mod prompt_draw;
    mod prompt_history;
    mod overlay;
    mod popup;
    mod proc;
    mod resize;
    mod screen_;
    mod screen_redraw;
    mod screen_write;
    mod screen_writer;
    mod server;
    mod server_acl;
    mod server_client;
    mod server_fn;
    mod session_;
    mod mode_ops;
    mod overlay_ops;
    mod session_ops;
    mod links;
    mod sort;
    mod timestamp;
    mod pane_list;
    mod wait_channel;
    mod sort_get;
    mod spawn;
    mod status;
    mod style_;
    mod tmux;
    mod tmux_protocol;
    mod tty_;
    mod tty_acs;
    mod tty_cmd;
    mod tty_out;
    mod tty_shown;
    mod redraw_scene;
    mod tty_draw;
    mod window_border;
    mod tty_features;
    mod client_keys;
    mod key_bytes;
    mod client_mouse;
    mod status_line;
mod key_codes;
    mod tty_keys;
    mod tty_term_;
    mod utf8;
    mod window_;
    mod window_buffer;
    mod window_client;
    mod window_clock;
    mod window_copy;
    mod window_customize;
    mod window_ops;
    mod window_panes;
    mod window_tree;
    mod window_visible;
    mod xmalloc;
}

#[macro_use] // log_debug!, fatalx_!
extern crate tmux_log;
use std::{
    borrow::Cow,
    cell::RefCell,
    cmp,
    collections::LinkedList,
    ffi::{CStr, CString, c_int, c_long, c_uchar, c_uint, c_ulonglong, c_void},
    mem::{MaybeUninit, size_of, zeroed},
    path::PathBuf,
    ptr::{NonNull, null, null_mut},
    rc::Rc,
    sync::{
        Mutex,
        atomic::{self, AtomicBool, AtomicU32, AtomicU64},
    },
};

use tmux_log::*;

pub use crate::pane_list::PaneList;
pub use crate::timestamp::Timestamp;
pub use crate::tmux::tmux_main;
use crate::{
    alerts::*,
    arguments::*,
    bitstr::*,
    cfg_::*,
    client_::*,
    cmd_::{cmd_find::*, cmd_log_argv, cmd_queue::*, *},
    cmd_parse::*,
    colour::*,
    compat::{imsg::imsg, strtonum, *}, // strtonum need to disambiguate from libc on macos
    control::{control_write, *},
    control_notify::*,
    environ::*,
    events::{
        events_fire_client, events_fire_pane, events_fire_session, events_fire_window,
        events_fire_winlink,
    },
    file::*,
    format::*,
    format_draw_::*,
    format_env::{format_lost_client, format_tidy_jobs},
    hooks::*,
    hyperlinks_::*,
    input::*,
    input_keys::*,
    job_::*,
    key_bindings::*,
    key_string::*,
    layout::*,
    layout_custom::*,
    layout_set::*,
    links::{LinkEvent, Winlink, WinlinkId},
    menu_::*,
    message_log::*,
    mode_tree::*,
    names::*,
    options_::{
        options, options_entry,
        store::{
            OPTIONS_TABLE_IS_ARRAY, OPTIONS_TABLE_IS_HOOK, OPTIONS_TABLE_IS_STYLE,
            OPTIONS_TABLE_PANE, OPTIONS_TABLE_SERVER, OPTIONS_TABLE_SESSION, OPTIONS_TABLE_WINDOW,
            OptionType,
        },
    },
    options_table::*,
    osdep::*,
    overlay::{ClientOverlay, overlay_cut},
    paste::*,
    popup::*,
    proc::*,
    resize::*,
    screen_::*,
    screen_redraw::*,
    screen_write::*,
    server::*,
    server_acl::*,
    server_client::*,
    server_fn::*,
    session_::*,
    sort_get::*,
    spawn::*,
    status::*,
    style_::*,
    tmux::*,
    tmux_protocol::*,
    tty_::*,
    tty_draw::*,
    tty_keys::*,
    tty_term_::*,
    utf8::*,

    window_::*,
    window_border::*,
    window_buffer::WINDOW_BUFFER_MODE,
    window_client::WINDOW_CLIENT_MODE,
    window_clock::{WINDOW_CLOCK_MODE, WINDOW_CLOCK_TABLE},
    window_copy::{window_copy_add, *},
    window_customize::WINDOW_CUSTOMIZE_MODE,
    window_tree::WINDOW_TREE_MODE,
    xmalloc::*,
};

#[cfg(feature = "sixel")]
mod image_;
#[cfg(feature = "sixel")]
mod image_sixel;
#[cfg(feature = "sixel")]
use image_sixel::sixel_image;

#[cfg(feature = "utempter")]
mod utempter;

macro_rules! env_or {
    ($key:literal, $default:expr) => {
        match std::option_env!($key) {
            Some(value) => value,
            None => $default,
        }
    };
}
const TMUX_VERSION: &str = env_or!("TMUX_VERSION", env!("CARGO_PKG_VERSION"));
const TMUX_CONF: &str = env_or!(
    "TMUX_CONF",
    "/etc/tmux.conf:~/.tmux.conf:$XDG_CONFIG_HOME/tmux/tmux.conf:~/.config/tmux/tmux.conf"
);
const TMUX_SOCK: &str = env_or!("TMUX_SOCK", "$TMUX_TMPDIR:/tmp/");
const TMUX_TERM: &str = env_or!("TMUX_TERM", "screen");
const TMUX_LOCK_CMD: &str = env_or!("TMUX_LOCK_CMD", "lock -np");

// /usr/include/paths.h
const _PATH_TTY: *const u8 = c!("/dev/tty");
const _PATH_BSHELL: *const u8 = c!("/bin/sh");
const _PATH_BSHELL_STR: &str = "/bin/sh";
const _PATH_DEFPATH: *const u8 = c!("/usr/bin:/bin");
const _PATH_DEVNULL: *const u8 = c!("/dev/null");
const _PATH_VI: &str = "/usr/bin/vi";
const TTY_NAME_MAX: usize = 32;

#[inline]
const fn transmute_ptr<T>(value: Option<NonNull<T>>) -> *mut T {
    match value {
        Some(ptr) => ptr.as_ptr(),
        None => null_mut(),
    }
}

#[inline]
const unsafe fn ptr_to_ref<'a, T>(value: *const T) -> Option<&'a T> {
    unsafe { if value.is_null() { None } else { Some(&*value) } }
}

// discriminant structs

/// Minimum layout cell size, NOT including border lines.
const PANE_MINIMUM: u32 = 1;
/// The largest size of a pane a command takes (3.8).
const PANE_MAXIMUM: u32 = 10000;

/// Automatic name refresh interval. Must be less than a second.
const NAME_INTERVAL: std::time::Duration = std::time::Duration::from_micros(500000);

/// Visual option values
#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq, num_enum::TryFromPrimitive)]
enum visual_option {
    VISUAL_OFF,
    VISUAL_ON,
    VISUAL_BOTH,
}

// No key or unknown key: the first two keys of the function type.
const KEYC_NONE: c_ulonglong = key_codes::KeyType::Function.base();
const KEYC_UNKNOWN: c_ulonglong = KEYC_NONE + 1;

/// The first user key (User0). Its number is the rest of the key.
const KEYC_USER: c_ulonglong = key_codes::KeyType::User.base();
/// One past the last user key. 3.8 takes User0 to User1000 (one more
/// than `KEYC_NUSER`, its check is `<=`), so this does too.
const KEYC_USER_END: c_ulonglong = KEYC_USER + KEYC_NUSER + 1;

// Key modifier bits
const KEYC_META: c_ulonglong = 0x00100000000000;
const KEYC_CTRL: c_ulonglong = 0x00200000000000;
const KEYC_SHIFT: c_ulonglong = 0x00400000000000;

// Key flag bits.
const KEYC_LITERAL: c_ulonglong = 0x01000000000000;
const KEYC_KEYPAD: c_ulonglong = 0x02000000000000;
const KEYC_CURSOR: c_ulonglong = 0x04000000000000;
const KEYC_IMPLIED_META: c_ulonglong = 0x08000000000000;
const KEYC_BUILD_MODIFIERS: c_ulonglong = 0x10000000000000;
const KEYC_VI: c_ulonglong = 0x20000000000000;
const KEYC_SENT: c_ulonglong = 0x40000000000000;

// Masks for key bits (3.8's layout, see key_codes.rs).
const KEYC_MASK_TYPE: c_ulonglong = 0x0000ff00000000;
const KEYC_MASK_MODIFIERS: c_ulonglong = 0x00ff0000000000;
const KEYC_MASK_FLAGS: c_ulonglong = 0xff000000000000;
const KEYC_MASK_KEY: c_ulonglong = 0x0000ffffffffff;

const KEYC_NUSER: c_ulonglong = 1000;

/// Whether `key` is the start or the end of a bracketed paste.
#[expect(non_snake_case)]
#[inline]
fn KEYC_IS_PASTE(key: key_code) -> bool {
    let key = key & KEYC_MASK_KEY;
    key == keyc::KEYC_PASTE_START as key_code || key == keyc::KEYC_PASTE_END as key_code
}

/// Whether `key` is a mouse key: the unclassified mouse event, or a key
/// of one of the mouse types.
#[expect(non_snake_case)]
#[inline]
fn KEYC_IS_MOUSE(key: key_code) -> bool {
    (key & KEYC_MASK_KEY) == keyc::KEYC_MOUSE as key_code
        || key_codes::KeyType::of(key).is_some_and(key_codes::KeyType::is_mouse)
}

/// Whether `key` is a character outside ASCII (a packed `utf8_char`).
#[expect(non_snake_case)]
#[inline]
fn KEYC_IS_UNICODE(key: key_code) -> bool {
    (key & KEYC_MASK_TYPE) == key_codes::KeyType::Unicode.base() && (key & KEYC_MASK_KEY) > 0x7f
}

/// Whether `key` is a user key (User0 to User1000).
#[expect(non_snake_case)]
#[inline]
fn KEYC_IS_USER(key: key_code) -> bool {
    (key & KEYC_MASK_TYPE) == KEYC_USER
}

/// Whether `key` is a special key (the function type: the keyc enum).
#[expect(non_snake_case)]
#[inline]
fn KEYC_IS_SPECIAL(key: key_code) -> bool {
    (key & KEYC_MASK_TYPE) == key_codes::KeyType::Function.base()
}

const KEYC_CLICK_TIMEOUT: i32 = 300;

/// A single key: a type, the key, modifiers and flags (the layout is in
/// `key_codes.rs`).
type key_code = core::ffi::c_ulonglong;

// skipped C0 control characters

// C0 control characters
#[repr(u64)]
#[derive(Copy, Clone)]
enum c0 {
    C0_NUL,
    C0_SOH,
    C0_STX,
    C0_ETX,
    C0_EOT,
    C0_ENQ,
    C0_ASC,
    C0_BEL,
    C0_BS,
    C0_HT,
    C0_LF,
    C0_VT,
    C0_FF,
    C0_CR,
    C0_SO,
    C0_SI,
    C0_DLE,
    C0_DC1,
    C0_DC2,
    C0_DC3,
    C0_DC4,
    C0_NAK,
    C0_SYN,
    C0_ETB,
    C0_CAN,
    C0_EM,
    C0_SUB,
    C0_ESC,
    C0_FS,
    C0_GS,
    C0_RS,
    C0_US,
}

include!("keyc.rs");

/// Termcap codes.
#[repr(u32)]
#[derive(Copy, Clone, num_enum::TryFromPrimitive)]
enum tty_code_code {
    TTYC_ACSC,
    TTYC_AM,
    TTYC_AX,
    TTYC_BCE,
    TTYC_BEL,
    TTYC_BIDI,
    TTYC_BLINK,
    TTYC_BOLD,
    TTYC_CIVIS,
    TTYC_CLEAR,
    TTYC_CLMG,
    TTYC_CMG,
    TTYC_CNORM,
    TTYC_COLORS,
    TTYC_CR,
    TTYC_CS,
    TTYC_CSR,
    TTYC_CUB,
    TTYC_CUB1,
    TTYC_CUD,
    TTYC_CUD1,
    TTYC_CUF,
    TTYC_CUF1,
    TTYC_CUP,
    TTYC_CUU,
    TTYC_CUU1,
    TTYC_CVVIS,
    TTYC_DCH,
    TTYC_DCH1,
    TTYC_DIM,
    TTYC_DL,
    TTYC_DL1,
    TTYC_DSBP,
    TTYC_DSEKS,
    /// Leave the application escape key mode (3.8).
    TTYC_DSESC,
    TTYC_DSFCS,
    TTYC_DSMG,
    TTYC_E3,
    TTYC_ECH,
    TTYC_ED,
    TTYC_EL,
    TTYC_EL1,
    TTYC_ENACS,
    TTYC_ENBP,
    TTYC_ENEKS,
    /// Enter the application escape key mode (3.8).
    TTYC_ENESC,
    TTYC_ENFCS,
    TTYC_ENMG,
    TTYC_FSL,
    TTYC_HLS,
    TTYC_HOME,
    TTYC_HPA,
    TTYC_ICH,
    TTYC_ICH1,
    TTYC_IL,
    TTYC_IL1,
    /// Scroll up one line (3.8, for clear-on-attach).
    TTYC_IND,
    TTYC_INDN,
    TTYC_INVIS,
    TTYC_KCBT,
    TTYC_KCUB1,
    TTYC_KCUD1,
    TTYC_KCUF1,
    TTYC_KCUU1,
    TTYC_KDC2,
    TTYC_KDC3,
    TTYC_KDC4,
    TTYC_KDC5,
    TTYC_KDC6,
    TTYC_KDC7,
    TTYC_KDCH1,
    TTYC_KDN2,
    TTYC_KDN3,
    TTYC_KDN4,
    TTYC_KDN5,
    TTYC_KDN6,
    TTYC_KDN7,
    TTYC_KEND,
    TTYC_KEND2,
    TTYC_KEND3,
    TTYC_KEND4,
    TTYC_KEND5,
    TTYC_KEND6,
    TTYC_KEND7,
    TTYC_KF1,
    TTYC_KF10,
    TTYC_KF11,
    TTYC_KF12,
    TTYC_KF13,
    TTYC_KF14,
    TTYC_KF15,
    TTYC_KF16,
    TTYC_KF17,
    TTYC_KF18,
    TTYC_KF19,
    TTYC_KF2,
    TTYC_KF20,
    TTYC_KF21,
    TTYC_KF22,
    TTYC_KF23,
    TTYC_KF24,
    TTYC_KF25,
    TTYC_KF26,
    TTYC_KF27,
    TTYC_KF28,
    TTYC_KF29,
    TTYC_KF3,
    TTYC_KF30,
    TTYC_KF31,
    TTYC_KF32,
    TTYC_KF33,
    TTYC_KF34,
    TTYC_KF35,
    TTYC_KF36,
    TTYC_KF37,
    TTYC_KF38,
    TTYC_KF39,
    TTYC_KF4,
    TTYC_KF40,
    TTYC_KF41,
    TTYC_KF42,
    TTYC_KF43,
    TTYC_KF44,
    TTYC_KF45,
    TTYC_KF46,
    TTYC_KF47,
    TTYC_KF48,
    TTYC_KF49,
    TTYC_KF5,
    TTYC_KF50,
    TTYC_KF51,
    TTYC_KF52,
    TTYC_KF53,
    TTYC_KF54,
    TTYC_KF55,
    TTYC_KF56,
    TTYC_KF57,
    TTYC_KF58,
    TTYC_KF59,
    TTYC_KF6,
    TTYC_KF60,
    TTYC_KF61,
    TTYC_KF62,
    TTYC_KF63,
    TTYC_KF7,
    TTYC_KF8,
    TTYC_KF9,
    TTYC_KHOM2,
    TTYC_KHOM3,
    TTYC_KHOM4,
    TTYC_KHOM5,
    TTYC_KHOM6,
    TTYC_KHOM7,
    TTYC_KHOME,
    TTYC_KIC2,
    TTYC_KIC3,
    TTYC_KIC4,
    TTYC_KIC5,
    TTYC_KIC6,
    TTYC_KIC7,
    TTYC_KICH1,
    TTYC_KIND,
    TTYC_KLFT2,
    TTYC_KLFT3,
    TTYC_KLFT4,
    TTYC_KLFT5,
    TTYC_KLFT6,
    TTYC_KLFT7,
    TTYC_KMOUS,
    TTYC_KNP,
    TTYC_KNXT2,
    TTYC_KNXT3,
    TTYC_KNXT4,
    TTYC_KNXT5,
    TTYC_KNXT6,
    TTYC_KNXT7,
    TTYC_KPP,
    TTYC_KPRV2,
    TTYC_KPRV3,
    TTYC_KPRV4,
    TTYC_KPRV5,
    TTYC_KPRV6,
    TTYC_KPRV7,
    TTYC_KRI,
    TTYC_KRIT2,
    TTYC_KRIT3,
    TTYC_KRIT4,
    TTYC_KRIT5,
    TTYC_KRIT6,
    TTYC_KRIT7,
    TTYC_KUP2,
    TTYC_KUP3,
    TTYC_KUP4,
    TTYC_KUP5,
    TTYC_KUP6,
    TTYC_KUP7,
    TTYC_MS,
    TTYC_NOBR,
    TTYC_OL,
    TTYC_OP,
    TTYC_RECT,
    TTYC_REV,
    TTYC_RGB,
    TTYC_RI,
    TTYC_RIN,
    TTYC_RMACS,
    TTYC_RMCUP,
    TTYC_RMKX,
    TTYC_SE,
    TTYC_SETAB,
    TTYC_SETAF,
    TTYC_SETAL,
    TTYC_SETRGBB,
    TTYC_SETRGBF,
    TTYC_SETULC,
    TTYC_SETULC1,
    TTYC_SGR0,
    TTYC_SITM,
    TTYC_SMACS,
    TTYC_SMCUP,
    TTYC_SMKX,
    TTYC_SMOL,
    TTYC_SMSO,
    TTYC_SMUL,
    TTYC_SMULX,
    TTYC_SMXX,
    /// Set the progress bar (3.8).
    TTYC_SPB,
    TTYC_SXL,
    TTYC_SS,
    TTYC_SWD,
    TTYC_SYNC,
    TTYC_TC,
    TTYC_TSL,
    TTYC_U8,
    TTYC_VPA,
    TTYC_XT,
}

// WHITESPACE moved to tmux_grid (it's specifically a reader input for
// word-boundary classification). Re-exported via the Grid pub use below.

#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq, num_enum::TryFromPrimitive)]
enum modekey {
    MODEKEY_EMACS = 0,
    MODEKEY_VI = 1,
}

bitflags::bitflags! {
    /// Grid flags.
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct mode_flag : i32 {
        const MODE_CURSOR = 0x1;
        const MODE_INSERT = 0x2;
        const MODE_KCURSOR = 0x4;
        const MODE_KKEYPAD = 0x8;
        const MODE_WRAP = 0x10;
        const MODE_MOUSE_STANDARD = 0x20;
        const MODE_MOUSE_BUTTON = 0x40;
        const MODE_CURSOR_BLINKING = 0x80;
        const MODE_MOUSE_UTF8 = 0x100;
        const MODE_MOUSE_SGR = 0x200;
        const MODE_BRACKETPASTE = 0x400;
        const MODE_FOCUSON = 0x800;
        const MODE_MOUSE_ALL = 0x1000;
        const MODE_ORIGIN = 0x2000;
        const MODE_CRLF = 0x4000;
        const MODE_KEYS_EXTENDED = 0x8000;
        const MODE_CURSOR_VERY_VISIBLE = 0x10000;
        const MODE_CURSOR_BLINKING_SET = 0x20000;
        const MODE_KEYS_EXTENDED_2 = 0x40000;
        /// The program asked to be told when the theme changes between
        /// dark and light (DECSET 2031).
        const MODE_THEME_UPDATES = 0x80000;
        /// Synchronized output (DECSET 2026): the pane's changes are
        /// held back until the mode ends.
        const MODE_SYNC = 0x100000;
    }
}

#[expect(dead_code)]
const ALL_MODES: i32 = 0xffffff;
const ALL_MOUSE_MODES: mode_flag = mode_flag::MODE_MOUSE_STANDARD
    .union(mode_flag::MODE_MOUSE_BUTTON)
    .union(mode_flag::MODE_MOUSE_ALL);
const MOTION_MOUSE_MODES: mode_flag = mode_flag::MODE_MOUSE_BUTTON.union(mode_flag::MODE_MOUSE_ALL);
const CURSOR_MODES: mode_flag = mode_flag::MODE_CURSOR
    .union(mode_flag::MODE_CURSOR_BLINKING)
    .union(mode_flag::MODE_CURSOR_VERY_VISIBLE);
const EXTENDED_KEY_MODES: mode_flag =
    mode_flag::MODE_KEYS_EXTENDED.union(mode_flag::MODE_KEYS_EXTENDED_2);

// Mouse protocol constants.
const MOUSE_PARAM_MAX: u32 = 0xff;
const MOUSE_PARAM_UTF8_MAX: u32 = 0x7ff;
const MOUSE_PARAM_BTN_OFF: u32 = 0x20;
const MOUSE_PARAM_POS_OFF: u32 = 0x21;

// Re-export shared types from `tmux-types`. These items were previously
// defined here. The `pub use` keeps every call site in the tmux-rs tree
// working unchanged (`use crate::{GridAttr, ...}`), while future
// extracted crates can import them directly from tmux-types without a
// tmux-rs dependency.
pub use tmux_types::{
    COLOUR_DEFAULT, COLOUR_FLAG_256, COLOUR_FLAG_RGB, colour_join_rgb, colour_split_rgb,
};

/// Cell positions.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum cell_type {
    /// Inside a pane. Nothing asks for this one since the redraw scene
    /// knows what is a pane, it keeps the numbers of the others.
    #[expect(dead_code, reason = "keeps the numbers of the other variants")]
    CELL_INSIDE = 0,
    CELL_TOPBOTTOM = 1,
    CELL_LEFTRIGHT = 2,
    CELL_TOPLEFT = 3,
    CELL_TOPRIGHT = 4,
    CELL_BOTTOMLEFT = 5,
    CELL_BOTTOMRIGHT = 6,
    CELL_TOPJOIN = 7,
    CELL_BOTTOMJOIN = 8,
    CELL_LEFTJOIN = 9,
    CELL_RIGHTJOIN = 10,
    CELL_JOIN = 11,
    CELL_OUTSIDE = 12,
}

/// Cell borders.
const CELL_BORDERS: [u8; 13] = *b" xqlkmjwvtun~";
const SIMPLE_BORDERS: [u8; 13] = *b" |-+++++++++.";
const PADDED_BORDERS: [u8; 13] = [b' '; 13];

// All Grid* types (the Grid struct, GridReader, the per-cell and
// per-line data types, and the bitflag families) live in the
// `tmux-grid` crate. Re-exported here so existing `use crate::{Grid,
// GridCell, ...}` call sites throughout tmux-rs keep resolving.
pub use tmux_grid::{
    GRID_ATTR_ALL_UNDERSCORE, GRID_CLEARED_CELL, GRID_CLEARED_ENTRY, GRID_DEFAULT_CELL,
    GRID_PADDING_CELL, Grid, GridAttr, GridCell, GridCellEntry, GridCellEntryData,
    GridCellEntryUnion, GridExtdEntry, GridFlag, GridFlags, GridLine, GridLineFlag, GridReader,
    GridStringFlags, Hyperlink, HyperlinkLookup, WHITESPACE, grid_cells_equal,
    grid_cells_look_equal,
};
pub use tmux_style::{Align, DefaultType, List, RangeType, Style, StyleError, StyleRange};

#[cfg(feature = "sixel")]
struct image {
    s: *mut screen,
    data: *mut sixel_image,
    fallback: *mut u8,
    px: u32,
    py: u32,
    sx: u32,
    sy: u32,
}

#[cfg(feature = "sixel")]
type images = Vec<*mut image>;

/// Cursor style.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum screen_cursor_style {
    SCREEN_CURSOR_DEFAULT,
    SCREEN_CURSOR_BLOCK,
    SCREEN_CURSOR_UNDERLINE,
    SCREEN_CURSOR_BAR,
}

/// Virtual screen.
struct screen {
    title: CString,
    path: Option<CString>,
    titles: Vec<CString>,

    /// Grid data
    grid: Box<Grid>,

    /// cursor x
    cx: u32,
    /// cursor y
    cy: u32,

    /// cursor style
    cstyle: screen_cursor_style,
    default_cstyle: screen_cursor_style,
    /// cursor colour
    ccolour: i32,
    /// default cursor colour
    default_ccolour: i32,

    /// scroll region top
    rupper: u32,
    /// scroll region bottom
    rlower: u32,

    mode: mode_flag,
    default_mode: mode_flag,

    saved_cx: u32,
    saved_cy: u32,
    saved_grid: Option<Box<Grid>>,
    saved_cell: GridCell,
    saved_flags: GridFlags,

    tabs: Option<Rc<RefCell<BitStr>>>,
    sel: Option<Box<screen_sel>>,

    #[cfg(feature = "sixel")]
    images: images,

    /// What the writer collected and has not written yet, one line per
    /// row (`screen_writer.rs`).
    write_list: Option<Vec<screen_writer::CollectLine>>,

    hyperlinks: Option<*mut hyperlinks>,

    /// The progress a program reports with OSC 9;4.
    progress_bar: progress_bar,
}

/// What a progress bar shows (OSC 9;4).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
enum progress_bar_state {
    /// No progress bar.
    #[default]
    Hidden,
    /// Progress.
    Normal,
    /// An error.
    Error,
    /// Busy, without a known amount.
    Indeterminate,
    /// Paused.
    Paused,
}

impl progress_bar_state {
    /// The state of an OSC 9;4 state number, from 0 to 4.
    fn from_number(n: u8) -> Option<Self> {
        Some(match n {
            0 => Self::Hidden,
            1 => Self::Normal,
            2 => Self::Error,
            3 => Self::Indeterminate,
            4 => Self::Paused,
            _ => return None,
        })
    }
}

/// A progress bar: its state and the progress in percent.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
struct progress_bar {
    state: progress_bar_state,
    progress: i32,
}

/// What a screen writer draws on: whose terminals show the screen as
/// it is written, and where. This is what tmux's `tty_ctx` had as two
/// callbacks and a pointer.
#[derive(Clone, Copy)]
enum WriteTarget {
    /// No terminal shows the screen as it is written: a status line, a
    /// mode's screen, copy mode's backing screen. Whoever owns it
    /// draws it afterwards.
    None,
    /// A pane, shown by every client whose current window has it.
    Pane(PaneId),
    /// The popup of a client, which is its overlay. When the client has
    /// gone or holds no popup any more, no terminal shows the target.
    Popup(ClientId),
}

impl WriteTarget {
    /// The pane, if the target is one.
    fn pane(self) -> Option<PaneId> {
        match self {
            WriteTarget::Pane(id) => Some(id),
            _ => None,
        }
    }
}

/// Screen write context: what the C-shaped callers keep for a
/// [`screen_writer::ScreenWriter`] between calls. It starts as
/// `screen_write_ctx::new()`, and `screen_write_start` (or one of its
/// forms) sets it up for a screen.
struct screen_write_ctx {
    /// What the screen is drawn on.
    target: WriteTarget,
    s: *mut screen,

    /// The writer's state between operations.
    state: screen_writer::WriterState,

    /// The pane's geometry when the writer was started from a
    /// `pane_terminal::PaneView`, so drawing does not read it from the pane.
    /// Only a writer started for the pane's own output sets it.
    geo: Option<pane_terminal::PaneGeometry>,
}

impl screen_write_ctx {
    /// A context that is not started: no screen and no target.
    fn new() -> Self {
        Self {
            target: WriteTarget::None,
            s: null_mut(),
            state: screen_writer::WriterState::new(),
            geo: None,
        }
    }
}

/// Box border lines option.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, num_enum::TryFromPrimitive)]
enum box_lines {
    #[default]
    BOX_LINES_DEFAULT = -1,
    BOX_LINES_SINGLE,
    BOX_LINES_DOUBLE,
    BOX_LINES_HEAVY,
    BOX_LINES_SIMPLE,
    BOX_LINES_ROUNDED,
    BOX_LINES_PADDED,
    BOX_LINES_NONE,
}

/// Pane border lines option.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, num_enum::TryFromPrimitive)]
enum pane_lines {
    #[default]
    PANE_LINES_SINGLE,
    PANE_LINES_DOUBLE,
    PANE_LINES_HEAVY,
    PANE_LINES_SIMPLE,
    PANE_LINES_NUMBER,
    PANE_LINES_SPACES,
}

#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, num_enum::TryFromPrimitive)]
enum pane_border_indicator {
    PANE_BORDER_OFF,
    PANE_BORDER_COLOUR,
    PANE_BORDER_ARROWS,
    PANE_BORDER_BOTH,
}

// Mode returned by window_pane_mode function.
const WINDOW_PANE_NO_MODE: i32 = 0;
const WINDOW_PANE_COPY_MODE: i32 = 1;
const WINDOW_PANE_VIEW_MODE: i32 = 2;

// Screen redraw context.

unsafe fn screen_size_x(s: *const screen) -> u32 {
    unsafe { (*s).grid.sx }
}
unsafe fn screen_size_y(s: *const screen) -> u32 {
    unsafe { (*s).grid.sy }
}
unsafe fn screen_hsize(s: *const screen) -> u32 {
    unsafe { (*s).grid.hsize }
}
unsafe fn screen_hlimit(s: *const screen) -> u32 {
    unsafe { (*s).grid.hlimit }
}

/// Menu.

#[derive(Default)]
struct menu_item {
    name: Cow<'static, str>,
    key: key_code,
    command: SyncCharPtr,
}
impl menu_item {
    const fn new(name: &'static str, key: key_code, command: *const u8) -> Self {
        Self {
            name: Cow::Borrowed(name),
            key,
            command: SyncCharPtr(command),
        }
    }
}

bitflags::bitflags! {
    /// What a mode asks of the pane and window it is in (3.8's
    /// WINDOW_MODE_* flags).
    #[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
    pub struct window_mode_flags: u32 {
        /// A zoomed pane in the mode shows no pane status line.
        const HIDE_PANE_STATUS = 0x1;
        /// Another mode replaces the mode instead of stacking on it.
        const NO_STACK = 0x2;
        /// Never read in 3.8.
        const FILL_WINDOW = 0x4;
        /// A zoomed active pane in the mode hides the window's
        /// scrollbars. Scrollbars are not ported.
        const HIDE_SCROLLBARS = 0x8;
    }
}

#[expect(clippy::type_complexity)]
/// Window mode. Windows can be in several modes and this is used to call the
/// right function to handle input and output.
struct window_mode {
    name: &'static str,
    flags: window_mode_flags,
    default_format: Option<&'static str>,

    init: unsafe fn(NonNull<window_mode_entry>, *mut cmd_find_state, *mut args) -> *mut screen,
    free: unsafe fn(NonNull<window_mode_entry>),
    resize: unsafe fn(NonNull<window_mode_entry>, u32, u32),
    update: Option<unsafe fn(NonNull<window_mode_entry>)>,
    /// Called when the pane's styles may have changed, so the mode can
    /// redraw what it drew with them.
    style_changed: Option<unsafe fn(NonNull<window_mode_entry>)>,
    key: Option<
        unsafe fn(
            NonNull<window_mode_entry>,
            *mut client,
            *mut session,
            Option<WinlinkId>,
            key_code,
            *mut mouse_event,
        ),
    >,

    key_table: Option<unsafe fn(*mut window_mode_entry) -> *const u8>,
    command: Option<
        unsafe fn(
            NonNull<window_mode_entry>,
            *mut client,
            *mut session,
            Option<WinlinkId>,
            *mut args,
            *mut mouse_event,
        ),
    >,
    formats: Option<unsafe fn(*mut window_mode_entry, *mut format_tree)>,
}

// Active window mode.
struct window_mode_entry {
    wp: Option<PaneId>,
    swp: Option<PaneId>,

    mode: *const window_mode,
    data: *mut c_void,

    screen: *mut screen,
    prefix: u32,
    /// -k: the pane is killed when the mode exits (3.8).
    kill: bool,
    /// What the command worked out for the mode's start, taken by its
    /// init (panes-mode's PanesStart): 3.8's inits read the queue item,
    /// which a mode here never sees.
    start: Option<Box<dyn std::any::Any>>,
}

/// Offsets into pane buffer.

#[derive(Copy, Clone)]
struct window_pane_offset {
    used: usize,
}

/// Queued pane resize.
#[derive(Copy, Clone)]
struct window_pane_resize {
    sx: u32,
    sy: u32,
    osx: u32,
    osy: u32,
}
type window_pane_resizes = Vec<window_pane_resize>;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct window_pane_flags : i32 {
        const PANE_REDRAW = 0x1;
        const PANE_DROP = 0x2;
        const PANE_FOCUSED = 0x4;
        /// The pane its window is zoomed on (`pane_zoomed_flag`).
        const PANE_ZOOMED = 0x10;
        /// The pane's status line changed and has to be drawn.
        const PANE_NEWSTATUS = 0x20;
        const PANE_INPUTOFF = 0x40;
        const PANE_CHANGED = 0x80;
        const PANE_EXITED = 0x100;
        const PANE_STATUSREADY = 0x200;
        const PANE_STATUSDRAWN = 0x400;
        const PANE_EMPTY = 0x800;
        const PANE_STYLECHANGED = 0x1000;
        const PANE_UNSEENCHANGES = 0x2000;
        /// The colours behind the pane may have changed, so a program
        /// that asked for theme updates (mode 2031) may need one.
        const PANE_THEMECHANGED = 0x80000;
        /// A command runs in the pane's shell: OSC 133 C came and D has
        /// not yet.
        const PANE_CMDRUNNING = 0x100000;
        /// pane-activity fired since the last redraw loop.
        const PANE_ACTIVITY = 0x40000;
    }
}

/// Child window structure.
struct window_pane {
    id: u32,
    active_point: u32,

    window: Option<WindowId>,
    options: *mut options,

    /// The pane's leaf cell in its window's layout arena. Resolved
    /// through `pane_layout_cell` and `pane_set_layout_cell`. Phase 2.5
    /// step 4 migrated this from `*mut layout_cell` to a stable
    /// arena-issued id.
    layout_cell: Option<LayoutCellId>,
    /// Pre-zoom snapshot of `layout_cell`. Resolved through
    /// `pane_saved_layout_cell` and `pane_set_saved_layout_cell`. Lives
    /// in the same per-window arena as `layout_cell`.
    saved_layout_cell: Option<LayoutCellId>,

    sx: u32,
    sy: u32,

    xoff: u32,
    yoff: u32,

    flags: window_pane_flags,

    argc: i32,
    argv: *mut *mut u8,
    shell: Option<PathBuf>,
    cwd: Option<PathBuf>,

    pid: pid_t,
    tty: [u8; TTY_NAME_MAX],
    status: i32,
    dead_time: Timestamp,

    fd: i32,
    /// Buffered data read from the PTY fd.
    event_input: tmux_event::Evbuffer,
    /// Buffered data to write to the PTY fd.
    event_output: tmux_event::Evbuffer,
    /// Calloop read registration for the PTY fd.
    event_read: Option<IoHandle>,
    /// Calloop write registration for the PTY fd.
    event_write: Option<IoHandle>,

    offset: window_pane_offset,
    base_offset: usize,

    resize_queue: window_pane_resizes,
    resize_timer: Option<TimerHandle>,
    /// Ends synchronized output (`MODE_SYNC`) a second after the
    /// program turned it on.
    sync_timer: Option<TimerHandle>,
    /// The theme the pane's program was last told (mode 2031, DSR 996).
    last_theme: colour::ClientTheme,
    /// When the shell last showed a prompt (OSC 133 A), 0 before.
    last_prompt_time: time_t,
    /// When the last command started (OSC 133 C) and ended (D), 0 when
    /// it has not.
    cmd_start_time: time_t,
    cmd_end_time: time_t,
    /// The exit status of the last command (OSC 133 D), -1 when none
    /// is known.
    cmd_status: i32,
    /// Gives up on a string (OSC, DCS, APC) the program has not ended
    /// after five seconds, and resets the parser.
    input_timer: Option<TimerHandle>,
    /// Runs ten times a second while the parser has requests to an
    /// outside terminal, and gives up those that are too old.
    request_timer: Option<TimerHandle>,

    /// Counts the reads of the pane's output that reached the parser
    /// (`pane_output_generation`).
    output_generation: u64,
    /// When the pane's program last wrote, 0 before it has
    /// (`pane_last_output_time`).
    last_output_time: time_t,

    cached_gc: GridCell,
    cached_active_gc: GridCell,

    pipe_fd: i32,
    /// The process pipe-pane started, valid while `pipe_fd` is not -1
    /// (`pane_pipe_pid`).
    pipe_pid: pid_t,
    /// Buffered data to write to the pipe fd (pane output → pipe process).
    pipe_output: tmux_event::Evbuffer,
    /// Buffered data read from the pipe fd (pipe process → pane input).
    pipe_input: tmux_event::Evbuffer,
    /// Calloop read registration for the pipe fd.
    pipe_read: Option<IoHandle>,
    /// Calloop write registration for the pipe fd.
    pipe_write: Option<IoHandle>,
    pipe_offset: window_pane_offset,

    screen: *mut screen,
    /// What the pane's program changes: its screen and palette
    /// (`pane_terminal.rs`).
    term: pane_terminal::PaneTerminal,

    status_screen: screen,
    status_size: usize,
    /// The ranges of the pane's status line, from the start of its
    /// format (two cells in). The mouse finds control ranges with them.
    status_ranges: Vec<StyleRange>,

    modes: Vec<*mut window_mode_entry>,

    searchstr: Option<String>,
    searchregex: i32,

    border_gc_set: i32,
    /// The border style of the pane while it is the active one, kept
    /// for one redraw (`active_border_gc_set` says whether it is set).
    active_border_gc: GridCell,
    active_border_gc_set: i32,
    border_gc: GridCell,

    control_bg: i32,
    control_fg: i32,

    /// The pane's prompt (command-prompt -P), drawn over its last line.
    prompt: Option<Box<prompt_draw::OwnedPrompt>>,
    /// The column of the pane prompt's cursor, set when it is drawn.
    prompt_cx: u32,
}
type window_pane_tree = BTreeMap<u32, *mut window_pane>;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct window_flag: i32 {
        const BELL = 0x1;
        const ACTIVITY = 0x2;
        const SILENCE = 0x4;
        const ZOOMED = 0x8;
        const WASZOOMED = 0x10;
        const RESIZE = 0x20;
    }
}
const WINDOW_ALERTFLAGS: window_flag = window_flag::BELL
    .union(window_flag::ACTIVITY)
    .union(window_flag::SILENCE);

/// Window structure.
struct window {
    id: u32,
    /// The client that used the window last, for window-size latest.
    latest: Option<ClientId>,

    name: Option<String>,
    name_event: Option<TimerHandle>,
    name_time: Timestamp,

    alerts_timer: Option<TimerHandle>,
    offset_timer: Option<TimerHandle>,

    activity_time: Timestamp,
    creation_time: Timestamp,

    active: Option<PaneId>,
    /// The panes in order and the stack of panes active before
    /// (`src/pane_list.rs`). Read them through `window_panes`.
    panes: PaneList,

    lastlayout: i32,
    old_layout: Option<CString>,
    /// Owns every `layout_cell` for this window, plus the live root and
    /// the zoom-saved root as `Option<LayoutCellId>` slots. Reads and
    /// writes go through `window_layout_root` and `window_set_layout_root`
    /// (and the `saved_*` variants). Those resolve through the arena's
    /// `root` and `saved_root` fields.
    layout: LayoutArena,

    sx: u32,
    sy: u32,
    manual_sx: u32,
    manual_sy: u32,
    xpixel: u32,
    ypixel: u32,

    new_sx: u32,
    new_sy: u32,
    new_xpixel: u32,
    new_ypixel: u32,

    /// Raised when the layout changes in a way a client's redraw scene
    /// depends on. A scene built for another number is out of date.
    redraw_scene_generation: std::cell::Cell<u64>,
    /// The window's open menu (3.8): every client that shows the window
    /// sees it.
    menu: Option<Box<menu_data>>,
    /// Where the last menu was placed, for display-menu -x L and -y L.
    menu_last_px: u32,
    menu_last_py: u32,
    /// The cell that fills unused space inside the window, from
    /// fill-character.
    inside_cell: GridCell,
    /// The cell that fills what a client shows outside the window.
    outside_cell: GridCell,
    flags: window_flag,

    alerts_queued: i32,

    options: *mut options,

    references: u32,
}
type windows = BTreeMap<u32, *mut window>;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    struct winlink_flags: i32 {
        const WINLINK_BELL = 0x1;
        const WINLINK_ACTIVITY = 0x2;
        const WINLINK_SILENCE = 0x4;
        const WINLINK_VISITED = 0x8;
    }
}
const WINLINK_ALERTFLAGS: winlink_flags = winlink_flags::WINLINK_BELL
    .union(winlink_flags::WINLINK_ACTIVITY)
    .union(winlink_flags::WINLINK_SILENCE);

// A winlink (a window in a session at an index) is links::Winlink, kept in
// the Links store and named by WinlinkId.

/// Window size option.
#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq, num_enum::TryFromPrimitive)]
enum window_size_option {
    WINDOW_SIZE_LARGEST,
    WINDOW_SIZE_SMALLEST,
    WINDOW_SIZE_MANUAL,
    WINDOW_SIZE_LATEST,
}

/// Pane border status option.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, num_enum::TryFromPrimitive)]
enum pane_status {
    PANE_STATUS_OFF,
    PANE_STATUS_TOP,
    PANE_STATUS_BOTTOM,
}

/// Layout direction.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, num_enum::TryFromPrimitive)]
enum layout_type {
    LAYOUT_LEFTRIGHT,
    LAYOUT_TOPBOTTOM,
    LAYOUT_WINDOWPANE,
}

/// A node in the layout tree. Each window has a root `layout_cell` that
/// recursively subdivides into LEFTRIGHT or TOPBOTTOM splits. Leaf cells
/// (`LAYOUT_WINDOWPANE`) point to a `window_pane`, and interior nodes hold child
/// cells in a Vec.
struct layout_cell {
    type_: layout_type,

    parent: Option<LayoutCellId>,

    sx: u32,
    sy: u32,

    xoff: u32,
    yoff: u32,

    wp: Option<PaneId>,
    /// Child cell ids. Empty for `LAYOUT_WINDOWPANE` leaves. Resolved
    /// through the window's `LayoutArena` via `get_ptr`.
    cells: Vec<LayoutCellId>,
}

/// Stable handle to a `layout_cell` stored in a [`LayoutArena`].
///
/// Indices are scoped to the arena that issued them. Passing a `LayoutCellId`
/// from one window's arena to another is a bug. Slots are recycled via the
/// arena's free-list, so the same `LayoutCellId` may eventually refer to a
/// different cell after a `remove` and `alloc` round-trip. We accept this for now
/// because layout cells are always rebuilt en masse on resize and split, so stale
/// IDs don't survive across operations in practice. If that ever stops being
/// true, upgrade to a generational scheme (e.g. the `slotmap` crate).
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub struct LayoutCellId(u32);

/// Per-window arena that owns every `layout_cell` for that window.
///
/// The arena is the *only* owner of layout cells. The tree shape lives inside
/// the cells themselves (each cell stores its parent and children as
/// `LayoutCellId`s). Dropping the arena drops every cell in one shot, which
/// replaces the recursive `layout_free_cell` walk currently in `layout.rs`.
///
/// Slots are stored as `Option<Box<layout_cell>>` so that:
/// 1. `remove` can leave a hole without shifting other indices, and
/// 2. each cell has a stable heap address. Vec growth never moves the
///    cell itself, only the slot pointer in the Vec. This is load-bearing
///    during the migration: code that still holds `*mut layout_cell` and
///    code that holds `LayoutCellId` can refer to the same live cell at
///    the same time without UB. Once Step 6 completes and nothing outside
///    the arena holds raw pointers, we could collapse to inline storage,
///    but the Box overhead is negligible (handful of cells per window).
///
/// Removed slot indices land on `free_list` and are reused by the next
/// `alloc`. This keeps the arena dense without invalidating live IDs.
#[derive(Default)]
pub struct LayoutArena {
    cells: Vec<Option<Box<layout_cell>>>,
    free_list: Vec<u32>,
    /// The current root of the layout tree, if any.
    root: Option<LayoutCellId>,
    /// A previously-saved layout root (used by zoom and restore). Replaces the
    /// `window.saved_layout_root` raw-pointer field.
    saved_root: Option<LayoutCellId>,
}

#[expect(dead_code, reason = "some methods are not used yet")]
impl LayoutArena {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Insert `cell` into the arena and return its stable id.
    pub(crate) fn alloc(&mut self, cell: layout_cell) -> LayoutCellId {
        let boxed = Box::new(cell);
        if let Some(idx) = self.free_list.pop() {
            self.cells[idx as usize] = Some(boxed);
            LayoutCellId(idx)
        } else {
            let idx = self.cells.len() as u32;
            self.cells.push(Some(boxed));
            LayoutCellId(idx)
        }
    }

    /// Allocate `cell` and return both the id and a raw pointer to the
    /// stable heap location. Used during the Phase 2.5 migration so that
    /// code still holding `*mut layout_cell` keeps working while the
    /// arena owns the box. The pointer is valid until the slot is
    /// `remove`d or the arena is dropped.
    pub(crate) fn alloc_with_ptr(&mut self, cell: layout_cell) -> (LayoutCellId, *mut layout_cell) {
        let id = self.alloc(cell);
        let ptr: *mut layout_cell = self.cells[id.0 as usize]
            .as_mut()
            .map(|b| &mut **b as *mut layout_cell)
            .expect("just-allocated slot must be Some");
        (id, ptr)
    }

    /// Linear scan to find the id of the cell at heap address `ptr`,
    /// or `None` if no slot in this arena owns that pointer. Used by
    /// the Phase 2.5 step 4 migration to bridge raw `*mut layout_cell`
    /// reads and writes through the arena. With at most a few dozen cells
    /// per window, the linear scan is faster than maintaining a
    /// separate ptr→id index.
    pub(crate) fn id_of_ptr(&self, ptr: *const layout_cell) -> Option<LayoutCellId> {
        if ptr.is_null() {
            return None;
        }
        for (idx, slot) in self.cells.iter().enumerate() {
            if let Some(boxed) = slot
                && std::ptr::eq(&**boxed, ptr)
            {
                return Some(LayoutCellId(idx as u32));
            }
        }
        None
    }

    /// Borrow a cell by id, or `None` if the slot is empty or out of range.
    pub(crate) fn get(&self, id: LayoutCellId) -> Option<&layout_cell> {
        self.cells
            .get(id.0 as usize)
            .and_then(|slot| slot.as_deref())
    }

    /// Mutably borrow a cell by id.
    pub(crate) fn get_mut(&mut self, id: LayoutCellId) -> Option<&mut layout_cell> {
        self.cells
            .get_mut(id.0 as usize)
            .and_then(|slot| slot.as_deref_mut())
    }

    /// Get a raw pointer to a cell by id, or null. The pointer is stable
    /// across other arena operations as long as the slot is not removed.
    ///
    /// Takes `&self` because the returned pointer is the *mut to the
    /// box's heap location. We don't need a mutable borrow on the arena
    /// to read that address. Callers that mutate through the returned
    /// pointer are observing the same aliasing model the rest of the
    /// codebase already operates under (raw pointers all the way down).
    pub(crate) fn get_ptr(&self, id: LayoutCellId) -> *mut layout_cell {
        match self.cells.get(id.0 as usize).and_then(|s| s.as_ref()) {
            // The Box owns the cell. Cast through *const to *mut to get
            // the stable heap pointer without going through &mut.
            Some(b) => &**b as *const layout_cell as *mut layout_cell,
            None => std::ptr::null_mut(),
        }
    }

    /// Remove a cell, dropping it and recycling the slot.
    /// Does **not** recursively remove children. Callers that want a full
    /// subtree teardown should walk children first or just `clear()` the
    /// whole arena (which is what window destruction does).
    pub(crate) fn remove(&mut self, id: LayoutCellId) -> bool {
        let Some(slot) = self.cells.get_mut(id.0 as usize) else {
            return false;
        };
        if slot.take().is_none() {
            return false;
        }
        self.free_list.push(id.0);
        true
    }

    /// Drop every cell and reset the arena to empty.
    pub(crate) fn clear(&mut self) {
        self.cells.clear();
        self.free_list.clear();
        self.root = None;
        self.saved_root = None;
    }

    pub(crate) fn root(&self) -> Option<LayoutCellId> {
        self.root
    }

    pub(crate) fn set_root(&mut self, root: Option<LayoutCellId>) {
        self.root = root;
    }

    pub(crate) fn saved_root(&self) -> Option<LayoutCellId> {
        self.saved_root
    }

    pub(crate) fn set_saved_root(&mut self, root: Option<LayoutCellId>) {
        self.saved_root = root;
    }
}

#[cfg(test)]
mod layout_arena_tests {
    use super::*;

    fn dummy() -> layout_cell {
        layout_cell {
            type_: layout_type::LAYOUT_WINDOWPANE,
            parent: None,
            sx: 0,
            sy: 0,
            xoff: 0,
            yoff: 0,
            wp: None,
            cells: Vec::new(),
        }
    }

    #[test]
    fn alloc_get() {
        let mut a = LayoutArena::new();
        let id = a.alloc(dummy());
        assert!(a.get(id).is_some());
    }

    #[test]
    fn remove_recycles_slot() {
        let mut a = LayoutArena::new();
        let id1 = a.alloc(dummy());
        assert!(a.remove(id1));
        let id2 = a.alloc(dummy());
        assert_eq!(id1, id2, "freed slot should be reused");
        assert!(a.get(id1).is_some());
    }

    #[test]
    fn remove_twice_is_false() {
        let mut a = LayoutArena::new();
        let id = a.alloc(dummy());
        assert!(a.remove(id));
        assert!(!a.remove(id));
        assert!(a.get(id).is_none());
    }

    #[test]
    fn id_of_ptr_finds_allocated_cells() {
        let mut a = LayoutArena::new();
        let (id1, ptr1) = a.alloc_with_ptr(dummy());
        let (id2, ptr2) = a.alloc_with_ptr(dummy());
        assert_eq!(a.id_of_ptr(ptr1), Some(id1));
        assert_eq!(a.id_of_ptr(ptr2), Some(id2));
        assert_eq!(a.id_of_ptr(std::ptr::null()), None);
        // After remove, lookup returns None.
        a.remove(id1);
        assert_eq!(a.id_of_ptr(ptr1), None);
        assert_eq!(a.id_of_ptr(ptr2), Some(id2));
    }

    #[test]
    fn alloc_with_ptr_round_trip() {
        let mut a = LayoutArena::new();
        let (id, ptr) = a.alloc_with_ptr(dummy());
        assert!(!ptr.is_null());
        assert_eq!(a.get_ptr(id), ptr, "ptr stable across get_ptr");
        // Allocate more to force a Vec realloc. ptr must remain valid.
        for _ in 0..64 {
            a.alloc(dummy());
        }
        assert_eq!(a.get_ptr(id), ptr, "ptr stable across Vec growth");
    }

    #[test]
    fn clear_drops_everything() {
        let mut a = LayoutArena::new();
        let id = a.alloc(dummy());
        a.set_root(Some(id));
        a.clear();
        assert!(a.get(id).is_none());
        assert_eq!(a.root(), None);
    }

    #[test]
    fn root_and_saved_root_independent() {
        let mut a = LayoutArena::new();
        let id1 = a.alloc(dummy());
        let id2 = a.alloc(dummy());
        a.set_root(Some(id1));
        a.set_saved_root(Some(id2));
        assert_eq!(a.root(), Some(id1));
        assert_eq!(a.saved_root(), Some(id2));
    }
}

const SESSION_ALERTED: i32 = 0x2;

/// Unique session identifier, wrapping the existing tmux session `id` field.
///
/// Monotonically increasing via `NEXT_SESSION_ID`, never reused.
/// Used as the key into `SESSION_REGISTRY` for ID-based ownership.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionId(pub u32);

/// Stable identifier for a window allocation.
///
/// Monotonically increasing via `NEXT_WINDOW_ID`, never reused.
/// Used as the key into `WINDOW_REGISTRY` for ID-based ownership.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WindowId(pub u32);

/// Stable identifier for a `window_pane` allocation.
///
/// Monotonically increasing via `NEXT_WINDOW_PANE_ID`, never reused.
/// Used as the key into `PANE_REGISTRY` for ID-based ownership.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PaneId(pub u32);

struct session {
    id: u32,
    name: Cow<'static, str>,
    cwd: Option<PathBuf>,

    creation_time: Timestamp,
    last_attached_time: Timestamp,
    activity_time: Timestamp,

    lock_timer: Option<TimerHandle>,

    statusat: i32,
    statuslines: u32,

    options: *mut options,

    flags: i32,

    attached: u32,

    tio: Option<Box<termios>>,

    /// Shared, so a command can take a snapshot cheaply. Changed with
    /// `Rc::make_mut`.
    environ: Rc<Environ>,
}
type sessions = BTreeMap<String, *mut session>;

const MOUSE_MASK_BUTTONS: u32 = 195;
const MOUSE_MASK_SHIFT: u32 = 4;
const MOUSE_MASK_META: u32 = 8;
const MOUSE_MASK_CTRL: u32 = 16;
const MOUSE_MASK_DRAG: u32 = 32;
const MOUSE_MASK_MODIFIERS: u32 = MOUSE_MASK_SHIFT | MOUSE_MASK_META | MOUSE_MASK_CTRL;

// Mouse wheel type.
const MOUSE_WHEEL_UP: u32 = 64;
const MOUSE_WHEEL_DOWN: u32 = 65;

// Mouse button type.
const MOUSE_BUTTON_1: u32 = 0;
const MOUSE_BUTTON_2: u32 = 1;
const MOUSE_BUTTON_3: u32 = 2;
const MOUSE_BUTTON_6: u32 = 66;
const MOUSE_BUTTON_7: u32 = 67;
const MOUSE_BUTTON_8: u32 = 128;
const MOUSE_BUTTON_9: u32 = 129;
const MOUSE_BUTTON_10: u32 = 130;
const MOUSE_BUTTON_11: u32 = 131;

// Mouse helpers.
#[expect(non_snake_case)]
#[inline]
fn MOUSE_BUTTONS(b: u32) -> u32 {
    b & MOUSE_MASK_BUTTONS
}
#[expect(non_snake_case)]
#[inline]
fn MOUSE_WHEEL(b: u32) -> bool {
    ((b) & MOUSE_MASK_BUTTONS) == MOUSE_WHEEL_UP || ((b) & MOUSE_MASK_BUTTONS) == MOUSE_WHEEL_DOWN
}
#[expect(non_snake_case)]
#[inline]
fn MOUSE_DRAG(b: u32) -> bool {
    b & MOUSE_MASK_DRAG != 0
}
#[expect(non_snake_case)]
#[inline]
fn MOUSE_RELEASE(b: u32) -> bool {
    b & MOUSE_MASK_BUTTONS == 3
}

/// A mouse event: the report as the terminal sent it, and what the
/// classification (`server_client_check_mouse`) worked out from it.
#[derive(Copy, Clone, Default)]
struct mouse_event {
    /// Whether this event came from the mouse (a key event without one
    /// has a default, invalid event).
    valid: bool,
    /// A double click from the click timer, which a pane must not get
    /// as a report.
    ignore: i32,

    /// The key the event became.
    key: key_code,

    /// The report: where and which buttons, and the report before it.
    report: tty_keys::parser::MouseReport,

    /// Where the status line was: its first row (-1 for none) and how
    /// many rows it has.
    statusat: i32,
    statuslines: u32,

    /// The client's view of the window: its offset.
    ox: u32,
    oy: u32,

    /// The session, window and pane the event is for (-1 for none).
    s: i32,
    w: i32,
    wp: i32,
}

/// What a mouse drag does once a command took it over (C's
/// `mouse_drag_update` and `mouse_drag_release` callbacks).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MouseDrag {
    /// resize-pane -M: moves the border under the mouse.
    ResizePane,
    /// Copy mode's selection follows the mouse and ends at the release.
    CopySelection,
}

/// A key event: the key, its mouse event and, for a key queued after
/// another item, its client. A plain value: the key's queue item holds
/// it with the bytes it was read from (`key_bytes::KeyBytes`), and command
/// lists run by a binding keep a copy in their state.
#[derive(Copy, Clone)]
struct key_event {
    /// The client to handle the key for, when the key was queued after
    /// another item instead of on the client's own queue (send-keys -K).
    /// None otherwise.
    client: Option<ClientId>,
    key: key_code,
    m: mouse_event,
}

impl key_event {
    /// A key with no mouse event, for no client in particular.
    fn new(key: key_code) -> Self {
        Self {
            client: None,
            key,
            m: mouse_event::default(),
        }
    }
}

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    struct term_flags: i32 {
        const TERM_256COLOURS = 0x1;
        const TERM_NOAM = 0x2;
        const TERM_DECSLRM = 0x4;
        const TERM_DECFRA = 0x8;
        const TERM_RGBCOLOURS = 0x10;
        const TERM_VT100LIKE = 0x20;
        const TERM_SIXEL = 0x40;
        /// The terminal's Ms capability was no use and was removed (3.8).
        const TERM_INVALIDMS = 0x80;
        /// Only on a feature, never on a terminal: its capabilities
        /// do not replace ones the terminal already has (3.8).
        const TERM_NOREPLACE = 0x100;
    }
}

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone)]
    struct tty_flags: i32 {
        const TTY_NOCURSOR = 0x1;
        const TTY_FREEZE = 0x2;
        const TTY_TIMER = 0x4;
        const TTY_NOBLOCK = 0x8;
        const TTY_STARTED = 0x10;
        const TTY_OPENED = 0x20;
        const TTY_BLOCK = 0x80;
        const TTY_SYNCING = 0x400;
    }
}
/// Client terminal.
struct tty {
    /// The client this tty is a field of.
    client: ClientId,
    /// The terminal: a copy of the client's fd (`client.fd`), which the
    /// client received and closes. -1 when there is none.
    fd: c_int,
    /// Whether the client has UTF-8 (`client_flag::UTF8`), copied when
    /// the tty opens and set with the flag when the utf8 feature comes
    /// on later (`tty_term_apply_client_features`).
    utf8: bool,
    /// How many bytes have been written to the terminal.
    written: usize,
    start_timer: Option<TimerHandle>,
    /// Runs while the terminal is asked for its size, and gives the
    /// question up.
    size_timer: Option<TimerHandle>,
    clipboard_timer: Option<TimerHandle>,
    last_requests: time_t,

    /// What tmux believes about the terminal: its size, where the
    /// cursor is, the style and modes that are on, the scroll region.
    state: tty_out::TtyState,

    xpixel: u32,
    ypixel: u32,

    oflag: i32,
    oox: u32,
    ooy: u32,
    osx: u32,
    osy: u32,

    event_in: Option<IoHandle>,
    in_: evbuffer,
    event_out: Option<IoHandle>,
    out: evbuffer,
    timer: Option<TimerHandle>,
    /// Bytes thrown away since the terminal was blocked.
    discarded: usize,
    /// Bytes thrown away because the terminal could not keep up, for
    /// `#{client_discarded}`.
    discarded_total: usize,

    tio: termios,

    flags: tty_flags,

    /// The terminal's description, while the tty is open.
    term: Option<Box<tty_term_::Term>>,

    key_timer: Option<TimerHandle>,
    /// The parser of what the terminal sends. It has the keys the
    /// terminal can send while the tty is open.
    key_parser: tty_keys::parser::KeyParser,
    /// Which answers of the terminal have arrived and which are waited
    /// for. These were bits of the flags.
    queries: tty_keys::parser::Queries,
}

/// Argument value (tagged union as Rust enum).
///
/// Replaces the C-style `args_type` and `args_value_union` pair. The string variant
/// owns its allocation via `CString`. The commands variant carries a refcounted
/// `*mut cmd_list` and a lazily-populated cached printable form.
enum args_value {
    #[cfg_attr(not(test), expect(dead_code, reason = "only the tests construct it"))]
    None,
    String {
        string: std::ffi::CString,
    },
    Commands {
        cmdlist: *mut cmd_list,
        cached: std::cell::OnceCell<std::ffi::CString>,
    },
}

impl args_value {
    /// Create a `String` variant by taking ownership of a raw `*mut u8` produced
    /// by `xstrdup` or `xmalloc`. The pointer must be NUL-terminated. The returned
    /// `args_value`'s `Drop` will `free()` the underlying allocation via the
    /// `CString` destructor (the global allocator wraps libc malloc and free).
    ///
    /// # Safety
    /// `ptr` must be a valid, NUL-terminated, malloc-allocated C string with
    /// no other owner.
    unsafe fn new_string(ptr: *mut u8) -> Self {
        args_value::String {
            string: unsafe { std::ffi::CString::from_raw(ptr.cast()) },
        }
    }

    /// Create a `Commands` variant. Does NOT bump the refcount. The caller is
    /// responsible for ensuring the cmdlist refcount accounts for this owner.
    fn new_commands(cmdlist: *mut cmd_list) -> Self {
        args_value::Commands {
            cmdlist,
            cached: std::cell::OnceCell::new(),
        }
    }
}

impl Clone for args_value {
    fn clone(&self) -> Self {
        unsafe {
            match self {
                args_value::None => args_value::None,
                args_value::String { string } => args_value::String {
                    string: string.clone(),
                },
                args_value::Commands { cmdlist, .. } => {
                    (**cmdlist).references += 1;
                    args_value::Commands {
                        cmdlist: *cmdlist,
                        cached: std::cell::OnceCell::new(),
                    }
                }
            }
        }
    }
}

impl Drop for args_value {
    fn drop(&mut self) {
        // CString and OnceCell<CString> handle their own deallocation.
        // Only the cmdlist needs manual cleanup.
        if let args_value::Commands { cmdlist, .. } = self {
            unsafe {
                cmd_list_free(*cmdlist);
            }
        }
    }
}

/// Arguments parsing type.

#[derive(Eq, PartialEq)]
enum args_parse_type {
    ARGS_PARSE_INVALID,
    ARGS_PARSE_STRING,
    ARGS_PARSE_COMMANDS_OR_STRING,
    #[expect(dead_code)]
    ARGS_PARSE_COMMANDS,
}

/// A command's argument parse callback: given the arguments parsed so far
/// (the flags and the values before this one) and the index of the value,
/// says what kind of value it may be.
type args_parse_cb = Option<fn(crate::cmd_::context::CmdArgs<'_>, u32) -> args_parse_type>;

struct args_parse {
    template: &'static str,
    lower: i32,
    upper: i32,
    cb: args_parse_cb,
}

impl args_parse {
    const fn new(template: &'static str, lower: i32, upper: i32, cb: args_parse_cb) -> Self {
        Self {
            template,
            lower,
            upper,
            cb,
        }
    }
}

/// Command find structures.

#[derive(Copy, Clone, Default)]
enum cmd_find_type {
    #[default]
    CMD_FIND_PANE,
    CMD_FIND_WINDOW,
    CMD_FIND_SESSION,
}

#[derive(Copy, Clone, Default)]
struct cmd_find_state {
    flags: cmd_find_flags,
    current: *mut cmd_find_state,

    s: Option<SessionId>,
    wl: Option<WinlinkId>,
    w: Option<WindowId>,
    wp: Option<PaneId>,
    idx: i32,
}

bitflags::bitflags! {
    // Command find flags.
    #[repr(transparent)]
    #[derive(Copy, Clone, Default, Eq, PartialEq)]
    struct cmd_find_flags: i32 {
        const CMD_FIND_PREFER_UNATTACHED = 0x1;
        const CMD_FIND_QUIET = 0x2;
        const CMD_FIND_WINDOW_INDEX = 0x4;
        const CMD_FIND_DEFAULT_MARKED = 0x8;
        const CMD_FIND_EXACT_SESSION = 0x10;
        const CMD_FIND_EXACT_WINDOW = 0x20;
        const CMD_FIND_CANFAIL = 0x40;
    }
}

/// List of commands.
struct cmd_list {
    references: i32,
    group: u32,
    list: Vec<*mut cmd>,
}

// Command return values.
#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
enum cmd_retval {
    CMD_RETURN_ERROR = -1,
    CMD_RETURN_NORMAL = 0,
    CMD_RETURN_WAIT,
    CMD_RETURN_STOP,
}

// Command parse result.
#[repr(i32)]
#[derive(Copy, Clone, Default, Eq, PartialEq)]
enum cmd_parse_status {
    #[default]
    CMD_PARSE_ERROR,
    CMD_PARSE_SUCCESS,
}

type cmd_parse_result = Result<*mut cmd_list, CString>;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct cmd_parse_input_flags: i32 {
        const CMD_PARSE_QUIET = 0x1;
        const CMD_PARSE_PARSEONLY = 0x2;
        const CMD_PARSE_NOALIAS = 0x4;
        const CMD_PARSE_VERBOSE = 0x8;
        const CMD_PARSE_ONEGROUP = 0x10;
    }
}

#[repr(transparent)]
#[derive(Default)]
struct AtomicCmdParseInputFlags(std::sync::atomic::AtomicI32);
impl From<cmd_parse_input_flags> for AtomicCmdParseInputFlags {
    fn from(value: cmd_parse_input_flags) -> Self {
        Self(std::sync::atomic::AtomicI32::new(value.bits()))
    }
}
impl AtomicCmdParseInputFlags {
    /// The flags as they are now.
    fn get(&self) -> cmd_parse_input_flags {
        cmd_parse_input_flags::from_bits_retain(self.0.load(std::sync::atomic::Ordering::SeqCst))
    }

    fn intersects(&self, rhs: cmd_parse_input_flags) -> bool {
        cmd_parse_input_flags::from_bits(self.0.load(std::sync::atomic::Ordering::SeqCst))
            .unwrap()
            .intersects(rhs)
    }
}
impl std::ops::BitOrAssign<cmd_parse_input_flags> for &AtomicCmdParseInputFlags {
    fn bitor_assign(&mut self, rhs: cmd_parse_input_flags) {
        self.0
            .fetch_or(rhs.bits(), std::sync::atomic::Ordering::SeqCst);
    }
}
impl std::ops::BitAndAssign<cmd_parse_input_flags> for &AtomicCmdParseInputFlags {
    fn bitand_assign(&mut self, rhs: cmd_parse_input_flags) {
        self.0
            .fetch_and(rhs.bits(), std::sync::atomic::Ordering::SeqCst);
    }
}

#[derive(Default)]
struct cmd_parse_input<'a> {
    flags: AtomicCmdParseInputFlags,

    file: Option<&'a str>,
    line: AtomicU32, // work around borrow checker

    /// The item the commands are parsed for, kept by a waiting command
    /// (run-shell, if-shell, display-panes, command-prompt) until it
    /// parses them, so an ID.
    item: Option<ItemId>,
    /// The client the commands come from, by ID.
    c: Option<ClientId>,
    fs: cmd_find_state,
}

bitflags::bitflags! {
    /// Command queue flags.
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct cmdq_state_flags: i32 {
        const CMDQ_STATE_REPEAT = 0x1;
        const CMDQ_STATE_CONTROL = 0x2;
        const CMDQ_STATE_NOHOOKS = 0x4;
    }
}

// Command queue callback.
type cmdq_cb = Option<unsafe fn(*mut cmdq_item, *mut c_void) -> cmd_retval>;

// Command definition flag.

#[derive(Copy, Clone, Default)]
struct cmd_entry_flag {
    flag: u8,
    type_: cmd_find_type,
    flags: cmd_find_flags,
}

impl cmd_entry_flag {
    const fn new(flag: u8, type_: cmd_find_type, flags: cmd_find_flags) -> Self {
        Self { flag, type_, flags }
    }

    const fn zeroed() -> Self {
        Self {
            flag: b'\0',
            type_: cmd_find_type::CMD_FIND_PANE,
            flags: cmd_find_flags::empty(),
        }
    }
}

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct cmd_flag: i32 {
        const CMD_STARTSERVER = 0x1;
        const CMD_READONLY = 0x2;
        const CMD_AFTERHOOK = 0x4;
        const CMD_CLIENT_CFLAG = 0x8;
        const CMD_CLIENT_TFLAG = 0x10;
        const CMD_CLIENT_CANFAIL = 0x20;
    }
}

// Command definition.

struct cmd_entry {
    name: &'static str,
    alias: Option<&'static str>,

    args: args_parse,
    usage: &'static str,

    source: cmd_entry_flag,
    target: cmd_entry_flag,

    flags: cmd_flag,

    exec: CmdExec,
}

/// A command's exec function: either still C-shaped, or converted to run
/// in a [`cmd_::context::CmdCtx`]. Commands convert one at a time.
#[derive(Clone, Copy)]
pub(crate) enum CmdExec {
    Old(unsafe fn(*mut cmd, *mut cmdq_item) -> cmd_retval),
    Ctx(cmd_::context::CmdExecFn),
}

// File in client.
type client_file_cb = Option<unsafe fn(*mut client, *mut u8, i32, i32, *mut evbuffer, *mut c_void)>;
struct client_file {
    /// The server's client the file belongs to, by ID. None in the client
    /// process and for a file without a client.
    c: Option<ClientId>,
    peer: PeerId,
    tree: *mut client_files,

    references: i32,
    stream: i32,

    path: *mut u8,
    buffer: *mut evbuffer,

    /// I/O buffer for local file operations (output in write mode, input in read mode).
    event_buf: tmux_event::Evbuffer,
    /// Calloop I/O registration for the local file fd.
    event_io: Option<IoHandle>,

    fd: i32,
    error: i32,
    closed: i32,

    cb: client_file_cb,
    data: *mut c_void,
}
type client_files = BTreeMap<i32, Box<client_file>>;

// Client window.
struct client_window {
    sx: u32,
    sy: u32,
}
type client_windows = BTreeMap<u32, client_window>;

type prompt_input_cb =
    Option<unsafe fn(*mut client, NonNull<c_void>, *const u8, prompt::KeyResult) -> i32>;
type prompt_free_cb = Option<unsafe fn(NonNull<c_void>)>;

bitflags::bitflags! {
    /// Client state flags. The whole word is exchanged with the peer in
    /// MSG_IDENTIFY_FLAGS, MSG_IDENTIFY_LONGFLAGS and MSG_FLAGS, so the
    /// values must match C tmux 3.8. Bits we do not know are kept as they
    /// are, like C does.
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct client_flag: u64 {
        const TERMINAL           = 0x0000000001u64;
        const LOGIN              = 0x0000000002u64;
        const EXIT               = 0x0000000004u64;
        const REDRAWWINDOW       = 0x0000000008u64;
        const REDRAWSTATUS       = 0x0000000010u64;
        /// C's CLIENT_REPEAT. Kept for the bit, the repeat is
        /// ClientKeys::repeating now.
        const REPEAT             = 0x0000000020u64;
        const SUSPENDED          = 0x0000000040u64;
        const ATTACHED           = 0x0000000080u64;
        const EXITED             = 0x0000000100u64;
        const DEAD               = 0x0000000200u64;
        const REDRAWBORDERS      = 0x0000000400u64;
        const READONLY           = 0x0000000800u64;
        const NOSTARTSERVER      = 0x0000001000u64;
        const CONTROL            = 0x0000002000u64;
        const CONTROLCONTROL     = 0x0000004000u64;
        const FOCUSED            = 0x0000008000u64;
        const UTF8               = 0x0000010000u64;
        const IGNORESIZE         = 0x0000020000u64;
        const IDENTIFIED         = 0x0000040000u64;
        const STATUSFORCE        = 0x0000080000u64;
        const DOUBLECLICK        = 0x0000100000u64;
        const TRIPLECLICK        = 0x0000200000u64;
        const SIZECHANGED        = 0x0000400000u64;
        const STATUSOFF          = 0x0000800000u64;
        const REDRAWSTATUSALWAYS = 0x0001000000u64;
        const REDRAWOVERLAY      = 0x0002000000u64;
        const CONTROL_NOOUTPUT   = 0x0004000000u64;
        const DEFAULTSOCKET      = 0x0008000000u64;
        const STARTSERVER        = 0x0010000000u64;
        const REDRAWMENU         = 0x0020000000u64;
        const NOFORK             = 0x0040000000u64;
        const REDRAWSCROLLBARS   = 0x0080000000u64;
        const CONTROL_PAUSEAFTER = 0x0100000000u64;
        const CONTROL_WAITEXIT   = 0x0200000000u64;
        const WINDOWSIZECHANGED  = 0x0400000000u64;
        const CONTROL_NEWLAYOUTS = 0x0800000000u64;
        const BRACKETPASTING     = 0x1000000000u64;
        const ASSUMEPASTING      = 0x2000000000u64;
        const WRITE_ACK          = 0x4000000000u64;
        const NO_DETACH_ON_DESTROY = 0x8000000000u64;
        const CONTROL_DISCARD    = 0x10000000000u64;
    }
}

const CLIENT_ALLREDRAWFLAGS: client_flag = client_flag::REDRAWWINDOW
    .union(client_flag::REDRAWSTATUS)
    .union(client_flag::REDRAWSTATUSALWAYS)
    .union(client_flag::REDRAWBORDERS)
    .union(client_flag::REDRAWOVERLAY)
    .union(client_flag::REDRAWMENU);
const CLIENT_UNATTACHEDFLAGS: client_flag = client_flag::DEAD
    .union(client_flag::SUSPENDED)
    .union(client_flag::EXIT);
const CLIENT_NODETACHFLAGS: client_flag = client_flag::DEAD.union(client_flag::EXIT);
const CLIENT_NOSIZEFLAGS: client_flag = client_flag::DEAD
    .union(client_flag::SUSPENDED)
    .union(client_flag::EXIT);

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Default, Eq, PartialEq)]
    struct prompt_flags: u32 {
        const PROMPT_SINGLE = 0x1;
        const PROMPT_NUMERIC = 0x2;
        const PROMPT_INCREMENTAL = 0x4;
        const PROMPT_NOFORMAT = 0x8;
        const PROMPT_KEY = 0x10;
        const PROMPT_ACCEPT = 0x20;
        const PROMPT_BSPACE_EXIT = 0x80;
        const PROMPT_NOFREEZE = 0x100;
        const PROMPT_ISPANE = 0x400;
        const PROMPT_ISMODE = 0x800;
        const PROMPT_EDITARROWS = 0x1000;
    }
}

/// Unique, monotonically increasing client identifier.
///
/// IDs are never reused (monotonic `u64`), eliminating ABA problems.
/// Used as the key into `CLIENT_REGISTRY` for ID-based ownership.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClientId(pub u64);

/// A request a pane's parser sent to a client's terminal (input.rs):
/// a palette entry or the clipboard. The terminal's answer finds the
/// pane and the request in its parser through this.
#[derive(Copy, Clone)]
struct client_input_request {
    /// The pane whose program asked.
    pane: PaneId,
    /// The request's number in the pane's parser.
    id: u64,
    /// What was asked for.
    kind: input_parser::RequestKind,
    /// The palette entry.
    idx: i32,
}

struct client {
    /// Unique identifier for this client in the global registry.
    id: ClientId,
    /// The requests of panes this client's terminal has not answered,
    /// oldest first.
    input_requests: Vec<client_input_request>,
    /// How deep the client's source-file commands are nested.
    source_file_depth: u32,
    /// The redraw scene of what this client shows, kept until the
    /// window, its layout or the visible part changes.
    redraw_scene: Option<std::rc::Rc<screen_redraw::ClientScene>>,
    /// The client's name: its terminal's path, or client-PID when it has
    /// none (control clients and clients without a terminal). Empty until
    /// the client is identified.
    name: String,
    peer: PeerId,
    /// The client's command queue.
    queue: cmdq_list,

    windows: client_windows,

    control_state: Option<Box<control_state>>,
    pause_age: c_uint,

    pid: pid_t,
    fd: c_int,
    out_fd: c_int,
    retval: c_int,

    creation_time: Timestamp,
    activity_time: Timestamp,
    /// The activity time before the latest key, to guess at pastes from
    /// how quickly keys arrive.
    last_activity_time: Timestamp,

    environ: Box<Environ>,
    jobs: Option<Box<format_jobs::FormatJobs<JobId>>>,
    /// Redraws the status line while an animation of the A format modifier
    /// runs.
    cycle_timer: Option<TimerHandle>,

    title: Option<String>,
    path: Option<String>,
    /// The progress bar the client's terminal was sent last (3.8).
    progress_bar: progress_bar,
    cwd: Option<PathBuf>,

    term_name: Option<String>,
    term_features: tty_features::Features,
    /// The features that a name with `@` in terminal-features took out
    /// for this client (3.8).
    term_nofeatures: tty_features::Features,
    term_type: Option<String>,
    /// The terminfo capabilities the client sent, one
    /// `MSG_IDENTIFY_TERMINFO` each, as name=value bytes without the NUL.
    term_caps: Vec<Vec<u8>>,

    ttyname: Option<String>,
    /// The name of the client's user, looked up once (getpwuid can be
    /// slow), for `#{client_user}`.
    user: Option<Vec<u8>>,
    tty: tty,

    redraw: usize,

    repeat_timer: Option<TimerHandle>,

    /// Runs while a click waits for the next one (300 ms), see
    /// `client_mouse.rs`.
    click_timer: Option<TimerHandle>,
    /// The click sequence and the drag in progress.
    mouse: client_mouse::ClientMouse,
    /// Gives up on a client that does not finish exiting, see
    /// `server_client_check_exit`.
    exit_timer: Option<TimerHandle>,

    /// The status line: its screens, lines, ranges and message.
    status: status_line::StatusLine<screen>,
    /// Redraws the status line every status-interval seconds.
    status_timer: Option<TimerHandle>,

    flags: client_flag,

    exit_type: exit_type,
    exit_msgtype: msgtype,
    exit_session: Option<String>,
    exit_message: Option<String>,

    /// The key table the next key is looked up in, and the repeat.
    keys: client_keys::ClientKeys,

    /// Clears the message on the status line after its delay.
    message_timer: Option<TimerHandle>,

    /// The status line prompt, if one is open. The command waiting for
    /// its answers is `prompt_wait`.
    prompt: Option<Box<prompt::Prompt>>,
    /// The target the prompt was opened with, for expanding its message.
    prompt_state: cmd_find_state,
    /// The command waiting for the answers of the status line prompt.
    prompt_wait: Option<Box<cmd_::run::PromptWait>>,

    session: Option<SessionId>,
    last_session: Option<SessionId>,

    /// The window refresh-client -L, -R, -U and -D panned, with the
    /// offset into it. Panning ends when another window is shown or the
    /// window fits the client again.
    pan_window: Option<WindowId>,
    pan_ox: c_uint,
    pan_oy: c_uint,

    /// What lies over the client's windows (a popup, a menu, the pane
    /// numbers), set with `server_client_set_overlay`.
    overlay: Option<ClientOverlay>,
    overlay_timer: Option<TimerHandle>,

    files: client_files,
}

// Option table entries, defined in options/store.rs.
type options_table_entry = options_::OptionTableEntry;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct spawn_flags: i32 {
        const SPAWN_KILL = 0x1;
        const SPAWN_DETACHED = 0x2;
        const SPAWN_RESPAWN = 0x4;
        const SPAWN_BEFORE = 0x8;
        const SPAWN_NONOTIFY = 0x10;
        const SPAWN_FULLSIZE = 0x20;
        const SPAWN_EMPTY = 0x40;
        const SPAWN_ZOOM = 0x80;
    }
}

// TODO inline these and remove the definitions
const SPAWN_KILL: spawn_flags = spawn_flags::SPAWN_KILL;
const SPAWN_DETACHED: spawn_flags = spawn_flags::SPAWN_DETACHED;
const SPAWN_RESPAWN: spawn_flags = spawn_flags::SPAWN_RESPAWN;
const SPAWN_BEFORE: spawn_flags = spawn_flags::SPAWN_BEFORE;
const SPAWN_NONOTIFY: spawn_flags = spawn_flags::SPAWN_NONOTIFY;
const SPAWN_FULLSIZE: spawn_flags = spawn_flags::SPAWN_FULLSIZE;
const SPAWN_EMPTY: spawn_flags = spawn_flags::SPAWN_EMPTY;
const SPAWN_ZOOM: spawn_flags = spawn_flags::SPAWN_ZOOM;

/// Spawn common context.
struct spawn_context {
    item: *mut cmdq_item,

    s: Option<SessionId>,
    wl: Option<WinlinkId>,
    /// The client the command came from, by ID.
    tc: Option<ClientId>,

    wp0: Option<PaneId>,
    lc: *mut layout_cell,

    name: *const u8,
    argv: *mut *mut u8,
    argc: i32,
    /// The -e variables, None when there are none.
    environ: Option<Box<Environ>>,

    idx: i32,
    cwd: *const u8,

    flags: spawn_flags,
}

/// Mode tree sort order.

#[derive(Default)]
struct mode_tree_sort_criteria {
    field: u32,
    reversed: bool,
}

const WINDOW_MINIMUM: u32 = PANE_MINIMUM;
const WINDOW_MAXIMUM: u32 = 10_000;

#[repr(i32)]
enum exit_type {
    #[expect(dead_code)]
    CLIENT_EXIT_RETURN,
    CLIENT_EXIT_SHUTDOWN,
    CLIENT_EXIT_DETACH,
}

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Default, Eq, PartialEq)]
    struct job_flag: i32 {
        const JOB_NOWAIT = 1;
        const JOB_KEEPWRITE = 2;
        const JOB_PTY = 4;
        const JOB_DEFAULTSHELL = 8;
        /// The command's standard error goes to the job too (run-shell -E).
        const JOB_SHOWSTDERR = 0x10;
    }
}

// unsafe fn args_get(_: *mut args, _: c_uchar) -> *const c_char;
unsafe fn args_get_(args: *mut args, flag: char) -> *const u8 {
    debug_assert!(flag.is_ascii());
    unsafe { args_get(args, flag as u8) }
}

unsafe impl Sync for SyncCharPtr {}
#[repr(transparent)]
#[derive(Copy, Clone, Debug, Default)]
struct SyncCharPtr(*const u8);
impl SyncCharPtr {
    const fn new(value: &'static CStr) -> Self {
        Self(value.as_ptr().cast())
    }
    const fn from_ptr(value: *const u8) -> Self {
        Self(value)
    }
    const fn as_ptr(&self) -> *const u8 {
        self.0
    }
}

/// Displays a C string.
///
/// # Safety
///
/// `ptr` must be null or a NUL terminated string that outlives the result.
unsafe fn _s(ptr: impl ToU8Ptr) -> DisplayCStrPtr {
    DisplayCStrPtr(ptr.to_u8_ptr())
}
trait ToU8Ptr {
    fn to_u8_ptr(self) -> *const u8;
}
impl ToU8Ptr for *mut u8 {
    fn to_u8_ptr(self) -> *const u8 {
        self.cast()
    }
}
impl ToU8Ptr for *const u8 {
    fn to_u8_ptr(self) -> *const u8 {
        self
    }
}
impl ToU8Ptr for *mut i8 {
    fn to_u8_ptr(self) -> *const u8 {
        self.cast()
    }
}
impl ToU8Ptr for *const i8 {
    fn to_u8_ptr(self) -> *const u8 {
        self.cast()
    }
}
impl ToU8Ptr for SyncCharPtr {
    fn to_u8_ptr(self) -> *const u8 {
        self.as_ptr()
    }
}
// TODO struct should have some sort of lifetime
/// Display wrapper for a *`c_char` pointer
#[repr(transparent)]
struct DisplayCStrPtr(*const u8);
impl std::fmt::Display for DisplayCStrPtr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_null() {
            return f.write_str("(null)");
        }

        // TODO alignment

        let limit = f.precision().or(f.width());
        // SAFETY: DisplayCStrPtr is only built by _s, whose caller
        // guarantees a NUL terminated string. strnlen and strlen stop at
        // the NUL, so the slice stays inside the string.
        let s: &[u8] = unsafe {
            let len = match limit {
                Some(width) => libc::strnlen(self.0, width),
                None => libc::strlen(self.0),
            };
            std::slice::from_raw_parts(self.0, len)
        };
        let s = std::str::from_utf8(s).unwrap_or("%s-invalid-utf8");
        f.write_str(s)
    }
}

// TOOD make usable in const context
// https://stackoverflow.com/a/63904992
macro_rules! function_name {
    () => {{
        fn f() {}
        fn type_name_of<T>(_: T) -> &'static str {
            std::any::type_name::<T>()
        }
        let name = type_name_of(f);

        // Find and cut the rest of the path
        match &name[..name.len() - 3].rfind(':') {
            Some(pos) => &name[pos + 1..name.len() - 3],
            None => &name[..name.len() - 3],
        }
    }};
}
pub(crate) use function_name;

pub(crate) fn i32_to_ordering(value: i32) -> std::cmp::Ordering {
    match value {
        ..0 => std::cmp::Ordering::Less,
        0 => std::cmp::Ordering::Equal,
        1.. => std::cmp::Ordering::Greater,
    }
}

/// A C string as a String, with invalid UTF-8 replaced by U+FFFD and an
/// empty string for a null pointer.
///
/// # Safety
/// `ptr` must be null or a NUL terminated string.
pub(crate) unsafe fn cstr_to_string_lossy(ptr: *const u8) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: the caller guarantees a NUL terminated string.
    unsafe { CStr::from_ptr(ptr.cast()) }
        .to_string_lossy()
        .into_owned()
}

/// Bytes as a path, keeping bytes that are not UTF-8 (a directory may
/// have any name).
pub(crate) fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

pub(crate) unsafe fn cstr_to_str<'a>(ptr: *const u8) -> &'a str {
    unsafe { cstr_to_str_(ptr).expect("cstr_to_str: null or non-UTF-8 pointer") }
}

/// The bytes of a NUL-terminated string, without the NUL, or `None` for a
/// null pointer.
///
/// # Safety
/// `ptr` must be null or point to a NUL-terminated string that lives and
/// does not change for `'a`.
pub(crate) unsafe fn cstr_to_bytes<'a>(ptr: *const u8) -> Option<&'a [u8]> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the caller guarantees a valid NUL-terminated string.
    Some(unsafe { std::ffi::CStr::from_ptr(ptr.cast()) }.to_bytes())
}

/// A target argument (`-t` or `-s`) as a string for `cmd_find`. Bytes that
/// are not UTF-8 are replaced, so the target names nothing and the lookup
/// fails as it does in C. Treating it as missing would pick the current
/// session instead.
///
/// # Safety
/// `ptr` must be null or a valid C string.
pub(crate) unsafe fn cstr_to_target(ptr: *const u8) -> Option<String> {
    unsafe {
        if ptr.is_null() {
            return None;
        }
        Some(CStr::from_ptr(ptr.cast()).to_string_lossy().into_owned())
    }
}

pub(crate) unsafe fn cstr_to_str_<'a>(ptr: *const u8) -> Option<&'a str> {
    unsafe {
        if ptr.is_null() {
            return None;
        }
        let len = libc::strlen(ptr);

        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), len);

        std::str::from_utf8(bytes).ok()
    }
}

// ideally we could just use c string literal until we transition to &str everywhere
// unfortunately, some platforms people use have
macro_rules! c {
    ($s:literal) => {{
        const S: &str = concat!($s, "\0");
        #[allow(clippy::allow_attributes)]
        #[allow(
            unused_unsafe,
            reason = "this macro should work in safe and unsafe blocks"
        )]
        unsafe { std::ffi::CStr::from_bytes_with_nul_unchecked(S.as_bytes()) }
            .as_ptr()
            .cast::<u8>()
    }};
}
pub(crate) use c;

macro_rules! const_unwrap_result {
    ($e:expr) => {
        match $e {
            Ok(value) => value,
            _ => panic!("const_unwrap_result"),
        }
    };
}
pub(crate) use const_unwrap_result;

macro_rules! cstring_concat {
    ($($e:expr),* $(,)?) => {
        const_unwrap_result!(::core::ffi::CStr::from_bytes_with_nul(concat!($($e),*, "\0").as_bytes()))
    };
}
pub(crate) use cstring_concat;

trait Reverseable {
    fn maybe_reverse(self, reversed: bool) -> Self;
}
impl Reverseable for cmp::Ordering {
    fn maybe_reverse(self, reversed: bool) -> Self {
        if reversed { self.reverse() } else { self }
    }
}
