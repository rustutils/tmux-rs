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
use std::collections::BTreeMap;

mod libc;
pub(crate) use crate::libc::errno;
pub(crate) use crate::libc::*;
pub(crate) use crate::libc::{memcpy_, memcpy__, streq_};
pub(crate) use crate::prompt_history::PromptType;
pub(crate) use crate::text_bytes::ByteText;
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
    mod cfg;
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
    mod format_draw;
    mod format_env;
    mod format_jobs;
    mod format_vars;
    mod fuzzy;
    mod hook_monitor;
    mod hooks;
    mod global;
    mod hyperlinks;
    mod input;
    mod input_parser;
    mod input_keys;
    mod job_;
    mod json;
    mod key_bindings;
    mod key_string;
    mod layout;
    mod message_log;
    mod monitor;
    mod menu;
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
    mod customize_input;
    mod customize_preview;
    mod tree_preview;
    mod pane_list;
    mod window_state;
    mod window_size;
    mod wait_channel;
    mod sort_get;
    mod spawn;
    mod status;
    mod style_;
    mod tmux;
    mod tmux_protocol;
    mod text_bytes;
    mod tty_;
    mod tty_acs;
    mod tty_cmd;
    mod tty_out;
    mod tty_shown;
    mod tty_store;
    mod tty_fd;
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
    mod tty_term;
    mod utf8;
    mod window_;
    mod window_buffer;
    mod window_client;
    mod window_clock;
    mod window_copy;
    mod window_customize;
    mod window_ops;
    mod window_panes;
    mod window_switch;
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
        atomic::{self, AtomicBool, AtomicU32},
    },
};

use tmux_log::*;

pub use crate::pane_list::PaneList;
pub use crate::timestamp::Timestamp;
pub use crate::tmux::tmux_main;
use crate::window_state::{Direction, PaneSpot, WindowEvent, WindowState};
use crate::{
    alerts::*,
    arguments::*,
    bitstr::*,
    cfg::*,
    client_::*,
    cmd_::{cmd_find::*, cmd_log_argv, cmd_queue::*, *},
    cmd_parse::*,
    colour::*,
    compat::{imsg::Imsg, *},
    control::{control_write, *},
    control_notify::*,
    environ::*,
    events::{
        events_fire_client, events_fire_pane, events_fire_session, events_fire_window,
        events_fire_winlink,
    },
    file::*,
    format::*,
    format_draw::*,
    format_env::{format_lost_client, format_tidy_jobs},
    hooks::*,
    hyperlinks::*,
    input::*,
    input_keys::*,
    job_::*,
    key_bindings::*,
    key_string::*,
    layout::*,
    links::{LinkEvent, Winlink, WinlinkId},
    menu::*,
    message_log::*,
    mode_tree::*,
    names::*,
    options_::{
        Options, OptionsEntry,
        store::{
            OPTIONS_TABLE_IS_ARRAY, OPTIONS_TABLE_IS_COLOUR, OPTIONS_TABLE_IS_HOOK,
            OPTIONS_TABLE_IS_STYLE, OPTIONS_TABLE_PANE, OPTIONS_TABLE_SERVER,
            OPTIONS_TABLE_SESSION, OPTIONS_TABLE_WINDOW, OptionType,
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
    tty_term::*,
    utf8::*,
    window_::*,
    window_border::*,
    window_buffer::WINDOW_BUFFER_MODE,
    window_client::WINDOW_CLIENT_MODE,
    window_clock::{WINDOW_CLOCK_MODE, WINDOW_CLOCK_TABLE},
    window_copy::{window_copy_add, *},
    window_customize::WINDOW_CUSTOMIZE_MODE,
    window_switch::WINDOW_SWITCH_MODE,
    window_tree::WINDOW_TREE_MODE,
    xmalloc::*,
};

#[cfg(feature = "sixel")]
mod image_;
#[cfg(feature = "sixel")]
mod image_sixel;
#[cfg(feature = "sixel")]
use image_sixel::SixelImage;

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
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
enum VisualOption {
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
fn KEYC_IS_PASTE(key: KeyCode) -> bool {
    let key = key & KEYC_MASK_KEY;
    key == Keyc::KEYC_PASTE_START as KeyCode || key == Keyc::KEYC_PASTE_END as KeyCode
}

/// Whether `key` is a mouse key: the unclassified mouse event, or a key
/// of one of the mouse types.
#[expect(non_snake_case)]
#[inline]
fn KEYC_IS_MOUSE(key: KeyCode) -> bool {
    (key & KEYC_MASK_KEY) == Keyc::KEYC_MOUSE as KeyCode
        || key_codes::KeyType::of(key).is_some_and(key_codes::KeyType::is_mouse)
}

/// Whether `key` is a character outside ASCII (a packed `utf8_char`).
#[expect(non_snake_case)]
#[inline]
fn KEYC_IS_UNICODE(key: KeyCode) -> bool {
    (key & KEYC_MASK_TYPE) == key_codes::KeyType::Unicode.base() && (key & KEYC_MASK_KEY) > 0x7f
}

/// Whether `key` is a user key (User0 to User1000).
#[expect(non_snake_case)]
#[inline]
fn KEYC_IS_USER(key: KeyCode) -> bool {
    (key & KEYC_MASK_TYPE) == KEYC_USER
}

/// Whether `key` is a special key (the function type: the keyc enum).
#[expect(non_snake_case)]
#[inline]
fn KEYC_IS_SPECIAL(key: KeyCode) -> bool {
    (key & KEYC_MASK_TYPE) == key_codes::KeyType::Function.base()
}

const KEYC_CLICK_TIMEOUT: i32 = 300;

/// A single key: a type, the key, modifiers and flags (the layout is in
/// `key_codes.rs`).
type KeyCode = u64;

// skipped C0 control characters

// C0 control characters
#[repr(u64)]
#[derive(Copy, Clone)]
#[expect(
    clippy::enum_variant_names,
    reason = "the variants keep their C names until ENG-837"
)]
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
enum C0 {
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
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
enum TtyCodeCode {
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
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
enum ModeKey {
    MODEKEY_EMACS = 0,
    MODEKEY_VI = 1,
}

bitflags::bitflags! {
    /// Grid flags.
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct ModeFlag : i32 {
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
const ALL_MOUSE_MODES: ModeFlag = ModeFlag::MODE_MOUSE_STANDARD
    .union(ModeFlag::MODE_MOUSE_BUTTON)
    .union(ModeFlag::MODE_MOUSE_ALL);
const MOTION_MOUSE_MODES: ModeFlag = ModeFlag::MODE_MOUSE_BUTTON.union(ModeFlag::MODE_MOUSE_ALL);
const CURSOR_MODES: ModeFlag = ModeFlag::MODE_CURSOR
    .union(ModeFlag::MODE_CURSOR_BLINKING)
    .union(ModeFlag::MODE_CURSOR_VERY_VISIBLE);
const EXTENDED_KEY_MODES: ModeFlag =
    ModeFlag::MODE_KEYS_EXTENDED.union(ModeFlag::MODE_KEYS_EXTENDED_2);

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
    COLOUR_FLAG_256, COLOUR_FLAG_RGB, COLOUR_FLAG_THEME, COLOUR_THEME_COUNT, COLOUR_THEME_TABLE,
    Colour, ThemeColours,
};

/// Cell positions.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
enum CellType {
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
struct Image {
    /// Which image it is, in the list of all images.
    id: u64,
    data: Box<SixelImage>,
    /// The text drawn where a terminal cannot show the image.
    fallback: Vec<u8>,
    px: u32,
    py: u32,
    sx: u32,
    sy: u32,
}

#[cfg(feature = "sixel")]
type Images = Vec<Image>;

/// Cursor style.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
enum ScreenCursorStyle {
    SCREEN_CURSOR_DEFAULT,
    SCREEN_CURSOR_BLOCK,
    SCREEN_CURSOR_UNDERLINE,
    SCREEN_CURSOR_BAR,
}

/// Virtual screen.
struct Screen {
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
    cstyle: ScreenCursorStyle,
    default_cstyle: ScreenCursorStyle,
    /// cursor colour
    ccolour: i32,
    /// default cursor colour
    default_ccolour: i32,

    /// scroll region top
    rupper: u32,
    /// scroll region bottom
    rlower: u32,

    mode: ModeFlag,
    default_mode: ModeFlag,

    saved_cx: u32,
    saved_cy: u32,
    saved_grid: Option<Box<Grid>>,
    saved_cell: GridCell,
    saved_flags: GridFlags,

    tabs: Option<Rc<RefCell<BitStr>>>,
    sel: Option<Box<ScreenSel>>,

    #[cfg(feature = "sixel")]
    images: Images,

    /// What the writer collected and has not written yet, one line per
    /// row (`screen_writer.rs`).
    write_list: Option<Vec<screen_writer::CollectLine>>,

    hyperlinks: Option<HyperlinksRef>,

    /// The progress a program reports with OSC 9;4.
    progress_bar: ProgressBar,
}

/// What a progress bar shows (OSC 9;4).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
enum ProgressBarState {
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

impl ProgressBarState {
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
struct ProgressBar {
    state: ProgressBarState,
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
/// `ScreenWriteCtx::new()`, and `screen_write_start` (or one of its
/// forms) sets it up for a screen.
struct ScreenWriteCtx {
    /// What the screen is drawn on.
    target: WriteTarget,
    s: *mut Screen,

    /// The writer's state between operations.
    state: screen_writer::WriterState,

    /// The pane's geometry when the writer was started from a
    /// `pane_terminal::PaneView`, so drawing does not read it from the pane.
    /// Only a writer started for the pane's own output sets it.
    geo: Option<pane_terminal::PaneGeometry>,
}

impl ScreenWriteCtx {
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
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
enum BoxLines {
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
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
enum PaneLines {
    #[default]
    PANE_LINES_SINGLE,
    PANE_LINES_DOUBLE,
    PANE_LINES_HEAVY,
    PANE_LINES_SIMPLE,
    PANE_LINES_NUMBER,
    PANE_LINES_SPACES,
    /// Spaces for a tiled pane, no border for a floating one.
    PANE_LINES_NONE,
}

#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, num_enum::TryFromPrimitive)]
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
enum PaneBorderIndicator {
    PANE_BORDER_OFF,
    PANE_BORDER_COLOUR,
    PANE_BORDER_ARROWS,
    PANE_BORDER_BOTH,
}

// Screen redraw context.

unsafe fn screen_size_x(s: *const Screen) -> u32 {
    unsafe { (*s).grid.sx }
}
unsafe fn screen_size_y(s: *const Screen) -> u32 {
    unsafe { (*s).grid.sy }
}

/// An item of a choose mode's menu: a name, or empty for a separator,
/// and the key it sends to the mode.
struct ModeMenuItem {
    name: &'static str,
    key: KeyCode,
}
impl ModeMenuItem {
    const fn new(name: &'static str, key: KeyCode) -> Self {
        Self { name, key }
    }
}

bitflags::bitflags! {
    /// What a mode asks of the pane and window it is in (3.8's
    /// WINDOW_MODE_* flags).
    #[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
    pub struct WindowModeFlags: u32 {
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
struct WindowMode {
    name: &'static str,
    flags: WindowModeFlags,
    default_format: Option<&'static str>,

    init: unsafe fn(NonNull<WindowModeEntry>, *mut CmdFindState, *mut Args) -> *mut Screen,
    free: unsafe fn(NonNull<WindowModeEntry>),
    resize: unsafe fn(NonNull<WindowModeEntry>, u32, u32),
    update: Option<unsafe fn(NonNull<WindowModeEntry>)>,
    /// Called when the pane's styles may have changed, so the mode can
    /// redraw what it drew with them.
    style_changed: Option<unsafe fn(NonNull<WindowModeEntry>)>,
    key: Option<
        unsafe fn(
            NonNull<WindowModeEntry>,
            *mut Client,
            *mut Session,
            Option<WinlinkId>,
            KeyCode,
            *mut MouseEvent,
        ),
    >,

    key_table: Option<unsafe fn(*mut WindowModeEntry) -> *const u8>,
    command: Option<
        unsafe fn(
            NonNull<WindowModeEntry>,
            *mut Client,
            *mut Session,
            Option<WinlinkId>,
            *mut Args,
            *mut MouseEvent,
        ),
    >,
    formats: Option<unsafe fn(*mut WindowModeEntry, *mut FormatTree)>,
}

// Active window mode.
struct WindowModeEntry {
    wp: Option<PaneId>,
    swp: Option<PaneId>,

    mode: *const WindowMode,
    data: *mut c_void,

    screen: *mut Screen,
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
struct WindowPaneOffset {
    used: usize,
}

/// Queued pane resize.
#[derive(Copy, Clone)]
struct WindowPaneResize {
    sx: u32,
    sy: u32,
    osx: u32,
    osy: u32,
}
type WindowPaneResizes = Vec<WindowPaneResize>;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct WindowPaneFlags : i32 {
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
        /// The pane floats over a zoom of its window (new-pane -A).
        const PANE_FLOATOVERZOOM = 0x200000;
        /// A modal pane a click outside closes (new-pane -O -C).
        const PANE_CLOSEONCLICK = 0x4000;
        /// The pane gets every key, the key tables are not looked at
        /// (new-pane -O -K).
        const PANE_CAPTUREALLKEYS = 0x8000;
        /// A modal pane Escape or C-c closes (new-pane -O -D).
        const PANE_CLOSEONCANCEL = 0x400000;
    }
}

/// Child window structure.
struct WindowPane {
    id: u32,
    active_point: u32,

    window: Option<WindowId>,
    options: *mut Options,

    sx: u32,
    sy: u32,

    xoff: i32,
    yoff: i32,

    flags: WindowPaneFlags,

    /// The command the pane runs, empty for the default shell.
    argv: Vec<CString>,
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

    offset: WindowPaneOffset,
    base_offset: usize,

    resize_queue: WindowPaneResizes,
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
    /// The `dim=` of window-style and window-active-style, cached with
    /// their cells.
    cached_dim: u32,
    cached_active_dim: u32,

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
    pipe_offset: WindowPaneOffset,

    screen: *mut Screen,
    /// What the pane's program changes: its screen and palette
    /// (`pane_terminal.rs`).
    term: pane_terminal::PaneTerminal,

    status_screen: Screen,
    status_size: usize,
    /// The ranges of the pane's status line, from the start of its
    /// format (two cells in). The mouse finds control ranges with them.
    status_ranges: Vec<StyleRange>,

    modes: Vec<*mut WindowModeEntry>,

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
    prompt: Option<Box<pane_prompt::PanePrompt>>,
    /// The column of the pane prompt's cursor, set when it is drawn.
    prompt_cx: u32,
    /// The editor running in the pane (3.8's `wp->editor`).
    editor: Option<Box<spawn::EditorState>>,
    /// The item that split-window -W blocked until the pane's command
    /// exits, and its client (3.8's `wp->wait_item`).
    wait_item: Option<(ItemId, Option<ClientId>)>,
}
type WindowPaneTree = BTreeMap<u32, *mut WindowPane>;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct WindowFlag: i32 {
        const BELL = 0x1;
        const ACTIVITY = 0x2;
        const SILENCE = 0x4;
    }
}
const WINDOW_ALERTFLAGS: WindowFlag = WindowFlag::BELL
    .union(WindowFlag::ACTIVITY)
    .union(WindowFlag::SILENCE);

/// Window structure.
struct Window {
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

    /// What decides: sizes, panes, active pane, layout, zoom
    /// (`src/window_state.rs`).
    state: WindowState,

    /// Raised when the layout changes in a way a client's redraw scene
    /// depends on. A scene built for another number is out of date.
    redraw_scene_generation: std::cell::Cell<u64>,
    /// The window's open menu (3.8): every client that shows the window
    /// sees it.
    menu: Option<Box<MenuData>>,
    /// Where the last menu was placed, for display-menu -x L and -y L.
    menu_last_px: u32,
    menu_last_py: u32,
    /// The cell that fills unused space inside the window, from
    /// fill-character.
    inside_cell: GridCell,
    /// The cell that fills what a client shows outside the window.
    outside_cell: GridCell,
    flags: WindowFlag,

    alerts_queued: i32,

    options: *mut Options,

    references: u32,
}
type Windows = BTreeMap<u32, *mut Window>;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    struct WinlinkFlags: i32 {
        const WINLINK_BELL = 0x1;
        const WINLINK_ACTIVITY = 0x2;
        const WINLINK_SILENCE = 0x4;
        const WINLINK_VISITED = 0x8;
    }
}
const WINLINK_ALERTFLAGS: WinlinkFlags = WinlinkFlags::WINLINK_BELL
    .union(WinlinkFlags::WINLINK_ACTIVITY)
    .union(WinlinkFlags::WINLINK_SILENCE);

// A winlink (a window in a session at an index) is links::Winlink, kept in
// the Links store and named by WinlinkId.

/// Window size option.
#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq, num_enum::TryFromPrimitive)]
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
enum WindowSizeOption {
    WINDOW_SIZE_LARGEST,
    WINDOW_SIZE_SMALLEST,
    WINDOW_SIZE_MANUAL,
    WINDOW_SIZE_LATEST,
}

/// Pane border status option.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, num_enum::TryFromPrimitive)]
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
enum PaneStatus {
    PANE_STATUS_OFF,
    PANE_STATUS_TOP,
    PANE_STATUS_BOTTOM,
}

/// pane-border-status values past [`PaneStatus`]: a status line at the
/// top or bottom of floating panes only, off for tiled ones (3.8 has
/// them as plain numbers too).
const PANE_STATUS_TOP_FLOATING: i64 = 3;
const PANE_STATUS_BOTTOM_FLOATING: i64 = 4;

/// Layout direction.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, num_enum::TryFromPrimitive)]
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
enum LayoutType {
    LAYOUT_LEFTRIGHT,
    LAYOUT_TOPBOTTOM,
    LAYOUT_WINDOWPANE,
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

struct Session {
    id: u32,
    name: Cow<'static, str>,
    cwd: Option<PathBuf>,

    creation_time: Timestamp,
    last_attached_time: Timestamp,
    activity_time: Timestamp,

    lock_timer: Option<TimerHandle>,

    statusat: i32,
    statuslines: u32,

    options: *mut Options,

    flags: i32,

    attached: u32,

    /// The modes of the terminal that made the session, whose control
    /// characters its panes start with.
    tio: Option<Box<rustix::termios::Termios>>,

    /// Shared, so a command can take a snapshot cheaply. Changed with
    /// `Rc::make_mut`.
    environ: Rc<Environ>,
}
type Sessions = BTreeMap<String, *mut Session>;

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
struct MouseEvent {
    /// Whether this event came from the mouse (a key event without one
    /// has a default, invalid event).
    valid: bool,
    /// A double click from the click timer, which a pane must not get
    /// as a report.
    ignore: i32,

    /// The key the event became.
    key: KeyCode,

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
    /// resize-pane -M on a floating pane: a border or corner resizes
    /// it, its top border moves it.
    ResizeFloating,
    /// move-pane -M: the floating pane follows the mouse.
    MoveFloating,
    /// new-pane -M: the new floating pane spans from where the drag
    /// started to the mouse.
    NewPane,
}

/// A key event: the key, its mouse event and, for a key queued after
/// another item, its client. A plain value: the key's queue item holds
/// it with the bytes it was read from (`key_bytes::KeyBytes`), and command
/// lists run by a binding keep a copy in their state.
#[derive(Copy, Clone)]
struct KeyEvent {
    /// The client to handle the key for, when the key was queued after
    /// another item instead of on the client's own queue (send-keys -K).
    /// None otherwise.
    client: Option<ClientId>,
    key: KeyCode,
    m: MouseEvent,
}

impl KeyEvent {
    /// A key with no mouse event, for no client in particular.
    fn new(key: KeyCode) -> Self {
        Self {
            client: None,
            key,
            m: MouseEvent::default(),
        }
    }
}

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    struct TermFlags: i32 {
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
    struct TtyFlags: i32 {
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
/// The part of its current window a client shows: the offset and size,
/// and whether the window is bigger than the client (`tty_window_offset`
/// in C, which kept these in the tty).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClientView {
    /// Whether the window is bigger than the client, so the view is a
    /// part of it.
    pub bigger: bool,
    pub ox: u32,
    pub oy: u32,
    pub sx: u32,
    pub sy: u32,
}

/// The size of a client's terminal, in cells and in pixels per cell,
/// copied out of its tty.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TtySize {
    pub sx: u32,
    pub sy: u32,
    pub xpixel: u32,
    pub ypixel: u32,
}

/// Client terminal.
struct Tty {
    /// The client this tty is a field of.
    client: ClientId,
    /// The terminal, which the tty owns from `tty_init` until the
    /// client is lost. None before and after.
    fd: Option<tty_fd::TtyFd>,
    /// Whether the client has UTF-8 (`ClientFlag::UTF8`), copied when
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
    /// The colours theme colours are drawn in on this terminal
    /// (`client.theme_colours` in 3.8), worked out by
    /// `server_client_update_theme_colours`. The tty keeps them because
    /// it never looks up its client.
    theme_colours: ThemeColours,
    /// The theme the terminal reported (`client.theme` in 3.8), kept
    /// here for the same reason.
    theme: colour::ClientTheme,

    xpixel: u32,
    ypixel: u32,

    /// Bytes of a redraw still to be written before the terminal may be
    /// blocked again.
    redraw: usize,

    event_in: Option<IoHandle>,
    in_: Evbuffer,
    event_out: Option<IoHandle>,
    out: Evbuffer,
    timer: Option<TimerHandle>,
    /// Bytes thrown away since the terminal was blocked.
    discarded: usize,
    /// Bytes thrown away because the terminal could not keep up, for
    /// `#{client_discarded}`.
    discarded_total: usize,

    /// The terminal's modes as tmux found them, put back when it stops.
    /// None until `tty_init` reads them.
    tio: Option<rustix::termios::Termios>,

    flags: TtyFlags,

    /// The terminal's description, while the tty is open.
    term: Option<Box<tty_term::Term>>,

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
/// `*mut CmdListInner` and a lazily-populated cached printable form.
enum ArgsValue {
    #[cfg_attr(not(test), expect(dead_code, reason = "only the tests construct it"))]
    None,
    String {
        string: std::ffi::CString,
    },
    Commands {
        cmdlist: *mut CmdListInner,
        cached: std::cell::OnceCell<std::ffi::CString>,
    },
}

impl ArgsValue {
    /// Create a `String` variant holding `string`.
    fn new_string(string: std::ffi::CString) -> Self {
        ArgsValue::String { string }
    }

    /// Create a `Commands` variant. Does NOT bump the refcount. The caller is
    /// responsible for ensuring the cmdlist refcount accounts for this owner.
    fn new_commands(cmdlist: *mut CmdListInner) -> Self {
        ArgsValue::Commands {
            cmdlist,
            cached: std::cell::OnceCell::new(),
        }
    }
}

impl Clone for ArgsValue {
    fn clone(&self) -> Self {
        unsafe {
            match self {
                ArgsValue::None => ArgsValue::None,
                ArgsValue::String { string } => ArgsValue::String {
                    string: string.clone(),
                },
                ArgsValue::Commands { cmdlist, .. } => {
                    (**cmdlist).references += 1;
                    ArgsValue::Commands {
                        cmdlist: *cmdlist,
                        cached: std::cell::OnceCell::new(),
                    }
                }
            }
        }
    }
}

impl Drop for ArgsValue {
    fn drop(&mut self) {
        // CString and OnceCell<CString> handle their own deallocation.
        // Only the cmdlist needs manual cleanup.
        if let ArgsValue::Commands { cmdlist, .. } = self {
            unsafe {
                cmd_list_free(*cmdlist);
            }
        }
    }
}

/// Arguments parsing type.

#[derive(Eq, PartialEq)]
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
enum ArgsParseType {
    ARGS_PARSE_INVALID,
    ARGS_PARSE_STRING,
    ARGS_PARSE_COMMANDS_OR_STRING,
    #[expect(dead_code)]
    ARGS_PARSE_COMMANDS,
}

/// A command's argument parse callback: given the arguments parsed so far
/// (the flags and the values before this one) and the index of the value,
/// says what kind of value it may be.
type ArgsParseCb = Option<fn(crate::cmd_::context::CmdArgs<'_>, u32) -> ArgsParseType>;

struct ArgsParse {
    template: &'static str,
    lower: i32,
    upper: i32,
    cb: ArgsParseCb,
}

impl ArgsParse {
    const fn new(template: &'static str, lower: i32, upper: i32, cb: ArgsParseCb) -> Self {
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
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
enum CmdFindType {
    #[default]
    CMD_FIND_PANE,
    CMD_FIND_WINDOW,
    CMD_FIND_SESSION,
}

#[derive(Copy, Clone, Default)]
struct CmdFindState {
    flags: CmdFindFlags,
    current: *mut CmdFindState,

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
    struct CmdFindFlags: i32 {
        const CMD_FIND_PREFER_UNATTACHED = 0x1;
        const CMD_FIND_QUIET = 0x2;
        const CMD_FIND_WINDOW_INDEX = 0x4;
        const CMD_FIND_DEFAULT_MARKED = 0x8;
        const CMD_FIND_EXACT_SESSION = 0x10;
        const CMD_FIND_EXACT_WINDOW = 0x20;
        const CMD_FIND_CANFAIL = 0x40;
    }
}

/// A list of commands, shared through counted references. Callers hold
/// it as a [`CmdList`](crate::cmd_::CmdList).
struct CmdListInner {
    references: i32,
    group: u32,
    list: Vec<*mut Cmd>,
}

// Command return values.
#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
enum CmdRetval {
    CMD_RETURN_ERROR = -1,
    CMD_RETURN_NORMAL = 0,
    CMD_RETURN_WAIT,
    CMD_RETURN_STOP,
}

type CmdParseResult = Result<*mut CmdListInner, CString>;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct CmdParseInputFlags: i32 {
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
impl From<CmdParseInputFlags> for AtomicCmdParseInputFlags {
    fn from(value: CmdParseInputFlags) -> Self {
        Self(std::sync::atomic::AtomicI32::new(value.bits()))
    }
}
impl AtomicCmdParseInputFlags {
    /// The flags as they are now.
    fn get(&self) -> CmdParseInputFlags {
        CmdParseInputFlags::from_bits_retain(self.0.load(std::sync::atomic::Ordering::SeqCst))
    }

    fn intersects(&self, rhs: CmdParseInputFlags) -> bool {
        CmdParseInputFlags::from_bits(self.0.load(std::sync::atomic::Ordering::SeqCst))
            .unwrap()
            .intersects(rhs)
    }
}
impl std::ops::BitOrAssign<CmdParseInputFlags> for &AtomicCmdParseInputFlags {
    fn bitor_assign(&mut self, rhs: CmdParseInputFlags) {
        self.0
            .fetch_or(rhs.bits(), std::sync::atomic::Ordering::SeqCst);
    }
}
impl std::ops::BitAndAssign<CmdParseInputFlags> for &AtomicCmdParseInputFlags {
    fn bitand_assign(&mut self, rhs: CmdParseInputFlags) {
        self.0
            .fetch_and(rhs.bits(), std::sync::atomic::Ordering::SeqCst);
    }
}

#[derive(Default)]
struct CmdParseInput<'a> {
    flags: AtomicCmdParseInputFlags,

    file: Option<&'a str>,
    line: AtomicU32, // work around borrow checker

    /// The item the commands are parsed for: %if expands its formats in
    /// a tree with it and source-file -v prints to it. Set only for the
    /// call that parses, null otherwise (a prepared command keeps only
    /// whether it parses for its item, `args_command_state.wait`).
    item: *mut CmdqItem,
    /// The client the commands come from, by ID.
    c: Option<ClientId>,
    fs: CmdFindState,
}

bitflags::bitflags! {
    /// Command queue flags.
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct CmdqStateFlags: i32 {
        const CMDQ_STATE_REPEAT = 0x1;
        const CMDQ_STATE_CONTROL = 0x2;
        const CMDQ_STATE_NOHOOKS = 0x4;
    }
}

// Command queue callback.
type CmdqCb = Option<unsafe fn(*mut CmdqItem, *mut c_void) -> CmdRetval>;

// Command definition flag.

#[derive(Copy, Clone, Default)]
struct CmdEntryFlag {
    flag: u8,
    type_: CmdFindType,
    flags: CmdFindFlags,
}

impl CmdEntryFlag {
    const fn new(flag: u8, type_: CmdFindType, flags: CmdFindFlags) -> Self {
        Self { flag, type_, flags }
    }

    const fn zeroed() -> Self {
        Self {
            flag: b'\0',
            type_: CmdFindType::CMD_FIND_PANE,
            flags: CmdFindFlags::empty(),
        }
    }
}

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct CmdFlag: i32 {
        const CMD_STARTSERVER = 0x1;
        const CMD_READONLY = 0x2;
        const CMD_AFTERHOOK = 0x4;
        const CMD_CLIENT_CFLAG = 0x8;
        const CMD_CLIENT_TFLAG = 0x10;
        const CMD_CLIENT_CANFAIL = 0x20;
    }
}

// Command definition.

struct CmdEntry {
    name: &'static str,
    alias: Option<&'static str>,

    args: ArgsParse,
    usage: &'static str,

    source: CmdEntryFlag,
    target: CmdEntryFlag,

    flags: CmdFlag,

    /// What the command does, run in a [`cmd_::context::CmdCtx`].
    exec: cmd_::context::CmdExecFn,
}

// File in client.
type ClientFileCb = Option<unsafe fn(*mut Client, *mut u8, i32, i32, *mut Evbuffer, *mut c_void)>;
struct ClientFile {
    /// The server's client the file belongs to, by ID. None in the client
    /// process and for a file without a client.
    c: Option<ClientId>,
    peer: PeerId,
    tree: *mut ClientFiles,

    references: i32,
    stream: i32,

    path: CString,
    buffer: *mut Evbuffer,

    /// I/O buffer for local file operations (output in write mode, input in read mode).
    event_buf: tmux_event::Evbuffer,
    /// Calloop I/O registration for the local file fd.
    event_io: Option<IoHandle>,

    fd: i32,
    error: i32,
    closed: i32,

    cb: ClientFileCb,
    data: *mut c_void,
}
type ClientFiles = BTreeMap<i32, Box<ClientFile>>;

// Client window.
struct ClientWindow {
    sx: u32,
    sy: u32,
}
type ClientWindows = BTreeMap<u32, ClientWindow>;

bitflags::bitflags! {
    /// Client state flags. The whole word is exchanged with the peer in
    /// MSG_IDENTIFY_FLAGS, MSG_IDENTIFY_LONGFLAGS and MSG_FLAGS, so the
    /// values must match C tmux 3.8. Bits we do not know are kept as they
    /// are, like C does.
    #[repr(transparent)]
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    struct ClientFlag: u64 {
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

const CLIENT_ALLREDRAWFLAGS: ClientFlag = ClientFlag::REDRAWWINDOW
    .union(ClientFlag::REDRAWSTATUS)
    .union(ClientFlag::REDRAWSTATUSALWAYS)
    .union(ClientFlag::REDRAWBORDERS)
    .union(ClientFlag::REDRAWOVERLAY)
    .union(ClientFlag::REDRAWMENU);
const CLIENT_UNATTACHEDFLAGS: ClientFlag = ClientFlag::DEAD
    .union(ClientFlag::SUSPENDED)
    .union(ClientFlag::EXIT);
const CLIENT_NODETACHFLAGS: ClientFlag = ClientFlag::DEAD.union(ClientFlag::EXIT);
const CLIENT_NOSIZEFLAGS: ClientFlag = ClientFlag::DEAD
    .union(ClientFlag::SUSPENDED)
    .union(ClientFlag::EXIT);

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Default, Eq, PartialEq)]
    struct PromptFlags: u32 {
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
struct ClientInputRequest {
    /// The pane whose program asked.
    pane: PaneId,
    /// The request's number in the pane's parser.
    id: u64,
    /// What was asked for.
    kind: input_parser::RequestKind,
    /// The palette entry.
    idx: i32,
}

struct Client {
    /// Unique identifier for this client in the global registry.
    id: ClientId,
    /// The requests of panes this client's terminal has not answered,
    /// oldest first.
    input_requests: Vec<ClientInputRequest>,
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
    queue: CmdqList,

    windows: ClientWindows,

    control_state: Option<Box<ControlState>>,
    pause_age: c_uint,

    pid: pid_t,
    fd: c_int,
    out_fd: c_int,
    retval: c_int,
    /// The theme the client's terminal reported (DSR 997), Unknown
    /// until it reports one.
    theme: colour::ClientTheme,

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
    progress_bar: ProgressBar,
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
    /// slow), for `#{client_user}`. A cell, so the format variable can
    /// fill it through a shared reference.
    user: std::cell::OnceCell<Vec<u8>>,
    /// The part of the current window the client shows
    /// (`tty_update_client_offset`).
    view: ClientView,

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
    status: status_line::StatusLine<Screen>,
    /// Redraws the status line every status-interval seconds.
    status_timer: Option<TimerHandle>,

    flags: ClientFlag,

    exit_type: ExitType,
    exit_msgtype: MsgType,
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
    prompt_state: CmdFindState,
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

    files: ClientFiles,
}

// Option table entries, defined in options/store.rs.
type OptionsTableEntry = options_::OptionTableEntry;

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    struct SpawnFlags: i32 {
        const SPAWN_KILL = 0x1;
        const SPAWN_DETACHED = 0x2;
        const SPAWN_RESPAWN = 0x4;
        const SPAWN_BEFORE = 0x8;
        const SPAWN_NONOTIFY = 0x10;
        const SPAWN_FULLSIZE = 0x20;
        const SPAWN_EMPTY = 0x40;
        const SPAWN_ZOOM = 0x80;
        const SPAWN_FLOATING = 0x100;
        const SPAWN_HORIZONTAL = 0x200;
        const SPAWN_SPLIT = 0x400;
        /// The new pane floats over a zoom (new-pane -A).
        const SPAWN_FLOATOVERZOOM = 0x1000;
        /// The new pane is its window's modal pane (new-pane -O).
        const SPAWN_MODAL = 0x800;
    }
}

// TODO inline these and remove the definitions
const SPAWN_KILL: SpawnFlags = SpawnFlags::SPAWN_KILL;
const SPAWN_DETACHED: SpawnFlags = SpawnFlags::SPAWN_DETACHED;
const SPAWN_RESPAWN: SpawnFlags = SpawnFlags::SPAWN_RESPAWN;
const SPAWN_BEFORE: SpawnFlags = SpawnFlags::SPAWN_BEFORE;
const SPAWN_NONOTIFY: SpawnFlags = SpawnFlags::SPAWN_NONOTIFY;
const SPAWN_FULLSIZE: SpawnFlags = SpawnFlags::SPAWN_FULLSIZE;
const SPAWN_EMPTY: SpawnFlags = SpawnFlags::SPAWN_EMPTY;
const SPAWN_ZOOM: SpawnFlags = SpawnFlags::SPAWN_ZOOM;
const SPAWN_FLOATING: SpawnFlags = SpawnFlags::SPAWN_FLOATING;
const SPAWN_HORIZONTAL: SpawnFlags = SpawnFlags::SPAWN_HORIZONTAL;
const SPAWN_SPLIT: SpawnFlags = SpawnFlags::SPAWN_SPLIT;
const SPAWN_FLOATOVERZOOM: SpawnFlags = SpawnFlags::SPAWN_FLOATOVERZOOM;

/// Spawn common context.
struct SpawnContext {
    item: *mut CmdqItem,

    s: Option<SessionId>,
    wl: Option<WinlinkId>,
    /// The client the command came from, by ID.
    tc: Option<ClientId>,

    wp0: Option<PaneId>,
    /// The cell a new pane goes in, made by `layout_get_tiled_cell`.
    lc: Option<LayoutCellId>,

    name: *const u8,
    argv: Vec<CString>,
    /// The -e variables, None when there are none.
    environ: Option<Box<Environ>>,

    idx: i32,
    cwd: *const u8,

    flags: SpawnFlags,
}

impl SpawnContext {
    /// A context with nothing set.
    fn new() -> Self {
        Self {
            item: null_mut(),
            s: None,
            wl: None,
            tc: None,
            wp0: None,
            lc: None,
            name: null(),
            argv: Vec::new(),
            environ: None,
            idx: 0,
            cwd: null(),
            flags: SpawnFlags::empty(),
        }
    }
}

const WINDOW_MINIMUM: u32 = PANE_MINIMUM;
const WINDOW_MAXIMUM: u32 = 10_000;

#[repr(i32)]
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
enum ExitType {
    CLIENT_EXIT_RETURN,
    CLIENT_EXIT_SHUTDOWN,
    CLIENT_EXIT_DETACH,
}

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Default, Eq, PartialEq)]
    struct JobFlag: i32 {
        const JOB_NOWAIT = 1;
        const JOB_KEEPWRITE = 2;
        const JOB_PTY = 4;
        const JOB_DEFAULTSHELL = 8;
        /// The command's standard error goes to the job too (run-shell -E).
        const JOB_SHOWSTDERR = 0x10;
    }
}

// unsafe fn args_get(_: *mut Args, _: c_uchar) -> *const c_char;
unsafe fn args_get_(args: *mut Args, flag: char) -> *const u8 {
    debug_assert!(flag.is_ascii());
    unsafe { args_get(args, flag as u8) }
}

unsafe impl Sync for SyncCharPtr {}
#[repr(transparent)]
#[derive(Copy, Clone, Debug, Default)]
struct SyncCharPtr(*const u8);
impl SyncCharPtr {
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
        // Rendered into bytes (an error or message), the string goes as
        // it is, as C prints it.
        if crate::text_bytes::write_raw(s) {
            return Ok(());
        }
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
