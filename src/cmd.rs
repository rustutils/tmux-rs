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
use std::ffi::CString;
use std::ptr::NonNull;
use std::rc::Rc;

use crate::arguments::{
    Args, ArgsParse, ArgsValue, args_copy, args_escape, args_parse, args_print,
};
use crate::client_mouse::MouseEvent;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::links::Winlink;
use crate::session::{Session, session_find_by_id};
use crate::text_bytes::ByteText;
use crate::tmux::GLOBAL_OPTIONS;

// Command return values.
#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq)]
pub enum CmdRetval {
    Error = -1,
    Normal = 0,
    Wait,
    Stop,
}

#[derive(Copy, Clone, Default)]
pub struct CmdEntryFlag {
    pub flag: u8,
    pub type_: CmdFindType,
    pub flags: CmdFindFlags,
}

impl CmdEntryFlag {
    pub const fn new(flag: u8, type_: CmdFindType, flags: CmdFindFlags) -> Self {
        Self { flag, type_, flags }
    }

    /// No flag: the command does not look this target up.
    pub const NONE: Self = Self {
        flag: b'\0',
        type_: CmdFindType::Pane,
        flags: CmdFindFlags::empty(),
    };
}

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    pub struct CmdFlag: i32 {
        const CMD_STARTSERVER = 0x1;
        const CMD_READONLY = 0x2;
        const CMD_AFTERHOOK = 0x4;
        const CMD_CLIENT_CFLAG = 0x8;
        const CMD_CLIENT_TFLAG = 0x10;
        const CMD_CLIENT_CANFAIL = 0x20;
    }
}

pub struct CmdEntry {
    pub name: &'static str,
    pub alias: Option<&'static str>,

    pub args: ArgsParse,
    pub usage: &'static str,

    pub source: CmdEntryFlag,
    pub target: CmdEntryFlag,

    pub flags: CmdFlag,

    /// What the command does, run in a [`cmd::context::CmdCtx`].
    pub exec: context::CmdExecFn,
}

use crate::cmd_parse::CmdParseInputFlags;
use crate::window::{
    WindowId, WindowPane, window_active_pane, window_find_by_id, window_has_pane,
    window_pane_find_by_id, winlink_find_by_window, winlink_window,
};

pub mod cmd_attach_session;
pub mod cmd_bind_key;
pub mod cmd_break_pane;
pub mod cmd_capture_pane;
pub mod cmd_choose_tree;
pub mod cmd_command_prompt;
pub mod cmd_confirm_before;
pub mod cmd_copy_mode;
pub mod cmd_detach_client;
pub mod cmd_display_menu;
pub mod cmd_display_message;
pub mod cmd_display_panes;
pub mod cmd_find;
pub mod cmd_find_window;
pub mod cmd_if_shell;
pub mod cmd_join_pane;
pub mod cmd_kill_pane;
pub mod cmd_kill_server;
pub mod cmd_kill_session;
pub mod cmd_kill_window;
pub mod cmd_list_buffers;
pub mod cmd_list_clients;
pub mod cmd_list_keys;
pub mod cmd_list_panes;
pub mod cmd_list_sessions;
pub mod cmd_list_windows;
pub mod cmd_load_buffer;
pub mod cmd_lock_server;
pub mod cmd_move_window;
pub mod cmd_new_session;
pub mod cmd_new_window;
pub mod cmd_paste_buffer;
pub mod cmd_pipe_pane;
pub mod cmd_queue;
pub mod cmd_refresh_client;
pub mod cmd_rename_session;
pub mod cmd_rename_window;
pub mod cmd_resize_pane;
pub mod cmd_resize_window;
pub mod cmd_respawn_pane;
pub mod cmd_respawn_window;
pub mod cmd_rotate_window;
pub mod cmd_run_shell;
pub mod cmd_save_buffer;
pub mod cmd_select_layout;
pub mod cmd_select_pane;
pub mod cmd_select_window;
pub mod cmd_send_keys;
pub mod cmd_server_access;
pub mod cmd_set_buffer;
pub mod cmd_set_environment;
pub mod cmd_set_option;
pub mod cmd_show_environment;
pub mod cmd_show_messages;
pub mod cmd_show_options;
pub mod cmd_show_prompt_history;
pub mod cmd_source_file;
pub mod cmd_split_window;
pub mod cmd_swap_pane;
pub mod cmd_swap_window;
pub mod cmd_switch_client;
pub mod cmd_unbind_key;
pub mod cmd_wait_for;
pub mod context;
pub mod options_access;
pub mod pane_op;
pub mod run;
pub mod wait;
pub mod mode_op;
pub mod overlay_op;
pub mod session_op;
pub mod window_op;

use cmd_attach_session::CMD_ATTACH_SESSION_ENTRY;
use cmd_bind_key::CMD_BIND_KEY_ENTRY;
use cmd_break_pane::CMD_BREAK_PANE_ENTRY;
use cmd_capture_pane::{CMD_CAPTURE_PANE_ENTRY, CMD_CLEAR_HISTORY_ENTRY};
use cmd_choose_tree::{
    CMD_CHOOSE_BUFFER_ENTRY, CMD_CHOOSE_CLIENT_ENTRY, CMD_CHOOSE_TREE_ENTRY,
    CMD_CUSTOMIZE_MODE_ENTRY, CMD_SWITCH_MODE_ENTRY,
};
use cmd_command_prompt::CMD_COMMAND_PROMPT_ENTRY;
use cmd_confirm_before::CMD_CONFIRM_BEFORE_ENTRY;
use cmd_copy_mode::{CMD_CLOCK_MODE_ENTRY, CMD_COPY_MODE_ENTRY};
use cmd_detach_client::{CMD_DETACH_CLIENT_ENTRY, CMD_SUSPEND_CLIENT_ENTRY};
use cmd_display_menu::{CMD_DISPLAY_MENU_ENTRY, CMD_DISPLAY_POPUP_ENTRY};
use cmd_display_message::CMD_DISPLAY_MESSAGE_ENTRY;
use cmd_display_panes::CMD_DISPLAY_PANES_ENTRY;
use cmd_find_window::CMD_FIND_WINDOW_ENTRY;
use cmd_if_shell::CMD_IF_SHELL_ENTRY;
use cmd_join_pane::{CMD_JOIN_PANE_ENTRY, CMD_MOVE_PANE_ENTRY};
use cmd_kill_pane::CMD_KILL_PANE_ENTRY;
use cmd_kill_server::{CMD_KILL_SERVER_ENTRY, CMD_START_SERVER_ENTRY};
use cmd_kill_session::CMD_KILL_SESSION_ENTRY;
use cmd_kill_window::{CMD_KILL_WINDOW_ENTRY, CMD_UNLINK_WINDOW_ENTRY};
use cmd_list_buffers::CMD_LIST_BUFFERS_ENTRY;
use cmd_list_clients::CMD_LIST_CLIENTS_ENTRY;
use cmd_list_keys::{CMD_LIST_COMMANDS_ENTRY, CMD_LIST_KEYS_ENTRY};
use cmd_list_panes::CMD_LIST_PANES_ENTRY;
use cmd_list_sessions::CMD_LIST_SESSIONS_ENTRY;
use cmd_list_windows::CMD_LIST_WINDOWS_ENTRY;
use cmd_load_buffer::CMD_LOAD_BUFFER_ENTRY;
use cmd_lock_server::{CMD_LOCK_CLIENT_ENTRY, CMD_LOCK_SERVER_ENTRY, CMD_LOCK_SESSION_ENTRY};
use cmd_move_window::{CMD_LINK_WINDOW_ENTRY, CMD_MOVE_WINDOW_ENTRY};
use cmd_new_session::{CMD_HAS_SESSION_ENTRY, CMD_NEW_SESSION_ENTRY};
use cmd_new_window::CMD_NEW_WINDOW_ENTRY;
use cmd_paste_buffer::CMD_PASTE_BUFFER_ENTRY;
use cmd_pipe_pane::CMD_PIPE_PANE_ENTRY;
use cmd_refresh_client::CMD_REFRESH_CLIENT_ENTRY;
use cmd_rename_session::CMD_RENAME_SESSION_ENTRY;
use cmd_rename_window::CMD_RENAME_WINDOW_ENTRY;
use cmd_resize_pane::CMD_RESIZE_PANE_ENTRY;
use cmd_resize_window::CMD_RESIZE_WINDOW_ENTRY;
use cmd_respawn_pane::CMD_RESPAWN_PANE_ENTRY;
use cmd_respawn_window::CMD_RESPAWN_WINDOW_ENTRY;
use cmd_rotate_window::CMD_ROTATE_WINDOW_ENTRY;
use cmd_run_shell::CMD_RUN_SHELL_ENTRY;
use cmd_save_buffer::{CMD_SAVE_BUFFER_ENTRY, CMD_SHOW_BUFFER_ENTRY};
use cmd_select_layout::{
    CMD_NEXT_LAYOUT_ENTRY, CMD_PREVIOUS_LAYOUT_ENTRY, CMD_SELECT_LAYOUT_ENTRY,
};
use cmd_select_pane::{CMD_LAST_PANE_ENTRY, CMD_SELECT_PANE_ENTRY};
use cmd_select_window::{
    CMD_LAST_WINDOW_ENTRY, CMD_NEXT_WINDOW_ENTRY, CMD_PREVIOUS_WINDOW_ENTRY,
    CMD_SELECT_WINDOW_ENTRY,
};
use cmd_send_keys::{CMD_SEND_KEYS_ENTRY, CMD_SEND_PREFIX_ENTRY};
use cmd_server_access::CMD_SERVER_ACCESS_ENTRY;
use cmd_set_buffer::{CMD_DELETE_BUFFER_ENTRY, CMD_SET_BUFFER_ENTRY};
use cmd_set_environment::CMD_SET_ENVIRONMENT_ENTRY;
use cmd_set_option::{CMD_SET_HOOK_ENTRY, CMD_SET_OPTION_ENTRY, CMD_SET_WINDOW_OPTION_ENTRY};
use cmd_show_environment::CMD_SHOW_ENVIRONMENT_ENTRY;
use cmd_show_messages::CMD_SHOW_MESSAGES_ENTRY;
use cmd_show_options::{
    CMD_SHOW_HOOKS_ENTRY, CMD_SHOW_OPTIONS_ENTRY, CMD_SHOW_WINDOW_OPTIONS_ENTRY,
};
use cmd_show_prompt_history::{CMD_CLEAR_PROMPT_HISTORY_ENTRY, CMD_SHOW_PROMPT_HISTORY_ENTRY};
use cmd_source_file::CMD_SOURCE_FILE_ENTRY;
use cmd_split_window::{CMD_NEW_PANE_ENTRY, CMD_SPLIT_WINDOW_ENTRY};
use cmd_swap_pane::CMD_SWAP_PANE_ENTRY;
use cmd_swap_window::CMD_SWAP_WINDOW_ENTRY;
use cmd_switch_client::CMD_SWITCH_CLIENT_ENTRY;
use cmd_unbind_key::CMD_UNBIND_KEY_ENTRY;
use cmd_wait_for::CMD_WAIT_FOR_ENTRY;

pub static CMD_TABLE: [&CmdEntry; 92] = [
    &CMD_ATTACH_SESSION_ENTRY,
    &CMD_BIND_KEY_ENTRY,
    &CMD_BREAK_PANE_ENTRY,
    &CMD_CAPTURE_PANE_ENTRY,
    &CMD_CHOOSE_BUFFER_ENTRY,
    &CMD_CHOOSE_CLIENT_ENTRY,
    &CMD_CHOOSE_TREE_ENTRY,
    &CMD_CLEAR_HISTORY_ENTRY,
    &CMD_CLEAR_PROMPT_HISTORY_ENTRY,
    &CMD_CLOCK_MODE_ENTRY,
    &CMD_COMMAND_PROMPT_ENTRY,
    &CMD_CONFIRM_BEFORE_ENTRY,
    &CMD_COPY_MODE_ENTRY,
    &CMD_CUSTOMIZE_MODE_ENTRY,
    &CMD_DELETE_BUFFER_ENTRY,
    &CMD_DETACH_CLIENT_ENTRY,
    &CMD_DISPLAY_MENU_ENTRY,
    &CMD_DISPLAY_MESSAGE_ENTRY,
    &CMD_DISPLAY_POPUP_ENTRY,
    &CMD_DISPLAY_PANES_ENTRY,
    &CMD_FIND_WINDOW_ENTRY,
    &CMD_HAS_SESSION_ENTRY,
    &CMD_IF_SHELL_ENTRY,
    &CMD_JOIN_PANE_ENTRY,
    &CMD_KILL_PANE_ENTRY,
    &CMD_KILL_SERVER_ENTRY,
    &CMD_KILL_SESSION_ENTRY,
    &CMD_KILL_WINDOW_ENTRY,
    &CMD_LAST_PANE_ENTRY,
    &CMD_LAST_WINDOW_ENTRY,
    &CMD_LINK_WINDOW_ENTRY,
    &CMD_LIST_BUFFERS_ENTRY,
    &CMD_LIST_CLIENTS_ENTRY,
    &CMD_LIST_COMMANDS_ENTRY,
    &CMD_LIST_KEYS_ENTRY,
    &CMD_LIST_PANES_ENTRY,
    &CMD_LIST_SESSIONS_ENTRY,
    &CMD_LIST_WINDOWS_ENTRY,
    &CMD_LOAD_BUFFER_ENTRY,
    &CMD_LOCK_CLIENT_ENTRY,
    &CMD_LOCK_SERVER_ENTRY,
    &CMD_LOCK_SESSION_ENTRY,
    &CMD_MOVE_PANE_ENTRY,
    &CMD_MOVE_WINDOW_ENTRY,
    &CMD_NEW_PANE_ENTRY,
    &CMD_NEW_SESSION_ENTRY,
    &CMD_NEW_WINDOW_ENTRY,
    &CMD_NEXT_LAYOUT_ENTRY,
    &CMD_NEXT_WINDOW_ENTRY,
    &CMD_PASTE_BUFFER_ENTRY,
    &CMD_PIPE_PANE_ENTRY,
    &CMD_PREVIOUS_LAYOUT_ENTRY,
    &CMD_PREVIOUS_WINDOW_ENTRY,
    &CMD_REFRESH_CLIENT_ENTRY,
    &CMD_RENAME_SESSION_ENTRY,
    &CMD_RENAME_WINDOW_ENTRY,
    &CMD_RESIZE_PANE_ENTRY,
    &CMD_RESIZE_WINDOW_ENTRY,
    &CMD_RESPAWN_PANE_ENTRY,
    &CMD_RESPAWN_WINDOW_ENTRY,
    &CMD_ROTATE_WINDOW_ENTRY,
    &CMD_RUN_SHELL_ENTRY,
    &CMD_SAVE_BUFFER_ENTRY,
    &CMD_SELECT_LAYOUT_ENTRY,
    &CMD_SELECT_PANE_ENTRY,
    &CMD_SELECT_WINDOW_ENTRY,
    &CMD_SEND_KEYS_ENTRY,
    &CMD_SEND_PREFIX_ENTRY,
    &CMD_SERVER_ACCESS_ENTRY,
    &CMD_SET_BUFFER_ENTRY,
    &CMD_SET_ENVIRONMENT_ENTRY,
    &CMD_SET_HOOK_ENTRY,
    &CMD_SET_OPTION_ENTRY,
    &CMD_SET_WINDOW_OPTION_ENTRY,
    &CMD_SHOW_BUFFER_ENTRY,
    &CMD_SHOW_ENVIRONMENT_ENTRY,
    &CMD_SHOW_HOOKS_ENTRY,
    &CMD_SHOW_MESSAGES_ENTRY,
    &CMD_SHOW_OPTIONS_ENTRY,
    &CMD_SHOW_PROMPT_HISTORY_ENTRY,
    &CMD_SHOW_WINDOW_OPTIONS_ENTRY,
    &CMD_SOURCE_FILE_ENTRY,
    &CMD_SPLIT_WINDOW_ENTRY,
    &CMD_START_SERVER_ENTRY,
    &CMD_SUSPEND_CLIENT_ENTRY,
    &CMD_SWAP_PANE_ENTRY,
    &CMD_SWAP_WINDOW_ENTRY,
    &CMD_SWITCH_CLIENT_ENTRY,
    &CMD_SWITCH_MODE_ENTRY,
    &CMD_UNBIND_KEY_ENTRY,
    &CMD_UNLINK_WINDOW_ENTRY,
    &CMD_WAIT_FOR_ENTRY,
];

// Instance of a command.
pub struct Cmd {
    pub entry: &'static CmdEntry,
    pub args: Args,
    pub group: u32,
    /// The file the command was read from, if any.
    pub file: Option<String>,
    pub line: u32,
    /// The flags of the parse that made the command (empty for a copy),
    /// so source-file -v reaches the files a verbose file sources.
    pub parse_flags: CmdParseInputFlags,
}

/// Next group number for new command list.
static CMD_LIST_NEXT_GROUP: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

macro_rules! cmd_log_argv {
   ($argv:expr, $fmt:literal $(, $args:expr)* $(,)?) => {
        crate::cmd::cmd_log_argv_fmt($argv, format_args!($fmt $(, $args)*))
    };
}
pub(crate) use cmd_log_argv;

/// Logs an argument vector.
pub fn cmd_log_argv_fmt(argv: &[CString], args: std::fmt::Arguments) {
    let prefix = args.to_string();
    for (i, arg) in argv.iter().enumerate() {
        log_debug!("{}: argv[{}]{}", prefix, i, ByteText::from(arg.to_bytes()));
    }
}

/// Packs `argv` for a command message: each argument followed by a NUL.
pub fn cmd_pack_argv(argv: &[CString]) -> Vec<u8> {
    cmd_log_argv!(argv, "cmd_pack_argv");
    argv.iter().flat_map(CString::as_bytes_with_nul).copied().collect()
}

/// Unpacks `argc` arguments from a command message's `buf`, or None if
/// they do not fit or there are too many.
pub fn cmd_unpack_argv(buf: &[u8], argc: i32) -> Option<Vec<CString>> {
    if argc == 0 {
        return Some(Vec::new());
    }
    // The count comes from the client, so limit it like tmux 3.8. An
    // empty buffer cannot hold any arguments (C tmux 3.8 would write
    // before the buffer here).
    if !(0..=1000).contains(&argc) || buf.is_empty() {
        return None;
    }
    let mut rest = buf;
    let mut argv = Vec::with_capacity(argc as usize);
    for _ in 0..argc {
        if rest.is_empty() {
            return None;
        }
        // The last byte counts as a NUL, as tmux 3.8 writes one there.
        let last = rest.len() - 1;
        let n = rest[..last].iter().position(|&b| b == 0).unwrap_or(last);
        argv.push(CString::new(&rest[..n]).expect("cut at the first NUL"));
        rest = &rest[n + 1..];
    }
    cmd_log_argv!(&argv, "cmd_unpack_argv");
    Some(argv)
}

/// The arguments escaped and joined with spaces, as a pane's command
/// shows.
pub fn cmd_stringify_argv(argv: &[CString]) -> String {
    let mut buf = String::new();
    for (i, arg) in argv.iter().enumerate() {
        let s = args_escape(arg.to_bytes());
        log_debug!("{}: {} {} = {}", "cmd_stringify_argv", i, ByteText::from(arg.to_bytes()), s);
        if i != 0 {
            buf.push(' ');
        }
        buf.push_str(&s);
    }
    buf
}

pub unsafe fn cmd_get_entry(cmd: *const Cmd) -> &'static CmdEntry {
    unsafe { (*cmd).entry }
}

/// The arguments of `cmd`.
///
/// # Safety
/// `cmd` must be valid for `'a`.
pub unsafe fn cmd_get_args<'a>(cmd: *const Cmd) -> &'a Args {
    unsafe { &(*cmd).args }
}

/// The file and line the command was read from.
pub unsafe fn cmd_get_source<'a>(cmd: *const Cmd) -> (Option<&'a str>, u32) {
    unsafe { ((*cmd).file.as_deref(), (*cmd).line) }
}

/// The command `name` is an alias for in command-alias, if any.
pub unsafe fn cmd_get_alias(name: &[u8]) -> Option<Vec<u8>> {
    unsafe {
        let o = (*GLOBAL_OPTIONS).get_only("command-alias")?;
        o.array_items().find_map(|(_, value)| {
            let value = value.as_string()?.to_bytes();
            let equals = value.iter().position(|&b| b == b'=')?;
            (value[..equals] == *name).then(|| value[equals + 1..].to_vec())
        })
    }
}

pub fn cmd_find(name: &[u8]) -> Result<&'static CmdEntry, ByteText> {
    let mut found = None;
    let mut ambiguous: bool = false;

    for entry in CMD_TABLE {
        if entry.alias.is_some_and(|alias| alias.as_bytes() == name) {
            ambiguous = false;
            found = Some(entry);
            break;
        }

        if entry.name.as_bytes().starts_with(name) {
            if found.is_some() {
                ambiguous = true;
            }
            found = Some(entry);

            if entry.name.as_bytes() == name {
                break;
            }
        }
    }

    // The name is shown as it was given, bytes that are not UTF-8
    // included, as in 3.8.
    let name = ByteText::from(name);
    if !ambiguous {
        match found {
            Some(value) => {
                log_debug!("cmd_find: {name} found");
                Ok(value)
            }
            None => Err(ByteText::format(format_args!("unknown command: {name}"))),
        }
    } else {
        let could_be: Vec<&str> = CMD_TABLE
            .iter()
            .filter(|entry| entry.name.as_bytes().starts_with(name.0.as_slice()))
            .map(|entry| entry.name)
            .collect();
        Err(ByteText::format(format_args!(
            "ambiguous command: {name}, could be: {}",
            could_be.join(", ")
        )))
    }
}

pub unsafe fn cmd_parse(
    values: &[ArgsValue],
    file: Option<&str>,
    line: u32,
    parse_flags: CmdParseInputFlags,
) -> Result<Cmd, ByteText> {
    unsafe {
        if values.is_empty() || !matches!(&values[0], ArgsValue::String { .. }) {
            return Err("no command".into());
        }
        let ArgsValue::String { string } = &values[0] else { unreachable!() };
        // The name may hold bytes that are not UTF-8: they match no
        // command, and the error shows them as they are, as in 3.8.
        let entry = cmd_find(string.as_bytes())?;

        let args = match args_parse(&entry.args, values) {
            Ok(args) => args,
            Err(None) => {
                return Err(format!("usage: {} {}", entry.name, entry.usage).into());
            }
            Err(Some(error)) => {
                return Err(format!("command {}: {}", entry.name, error).into());
            }
        };

        Ok(Cmd {
            entry,
            args,
            group: 0,
            file: file.map(str::to_string),
            line,
            parse_flags,
        })
    }
}

/// Copies `cmd`, with `argv` put in place of the %N in its arguments.
fn cmd_copy(cmd: &Cmd, argv: &[CString]) -> Cmd {
    Cmd {
        entry: cmd.entry,
        args: args_copy(&cmd.args, argv),
        group: 0,
        file: cmd.file.clone(),
        line: cmd.line,
        parse_flags: CmdParseInputFlags::empty(),
    }
}
/// Prints a command as text: its name, then its arguments.
pub fn cmd_print(cmd: &Cmd) -> String {
    let args = args_print(&cmd.args);
    if args.is_empty() {
        cmd.entry.name.to_string()
    } else {
        format!("{} {args}", cmd.entry.name)
    }
}
/// A list of commands, owned while it is built. Once parsed it is shared
/// as a [`CmdList`].
pub struct CmdListInner {
    group: u32,
    list: Vec<Cmd>,
}

/// A new command group number.
fn cmd_list_next_group() -> u32 {
    CMD_LIST_NEXT_GROUP.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
}

impl CmdListInner {
    /// An empty list with a group of its own.
    pub fn new() -> Self {
        Self { group: cmd_list_next_group(), list: Vec::new() }
    }

    /// Adds `cmd` at the end, in the list's group.
    pub fn append(&mut self, mut cmd: Cmd) {
        cmd.group = self.group;
        self.list.push(cmd);
    }

    /// Adds the commands of `from` at the end, in the list's group.
    pub fn append_all(&mut self, from: CmdListInner) {
        for cmd in from.list {
            self.append(cmd);
        }
    }

    /// Adds the commands of `from` at the end in their own group, and
    /// starts a new group for what is appended next.
    pub fn move_from(&mut self, from: CmdListInner) {
        self.list.extend(from.list);
        self.group = cmd_list_next_group();
    }

    /// The commands in order.
    pub fn commands(&self) -> impl Iterator<Item = &Cmd> {
        self.list.iter()
    }

    /// Whether every command's entry has `flag`.
    pub fn all_have(&self, flag: CmdFlag) -> bool {
        self.commands().all(|cmd| cmd.entry.flags.intersects(flag))
    }

    /// Whether any command's entry has `flag`.
    pub fn any_have(&self, flag: CmdFlag) -> bool {
        self.commands().any(|cmd| cmd.entry.flags.intersects(flag))
    }
}

impl Default for CmdListInner {
    fn default() -> Self {
        Self::new()
    }
}

/// A parsed command list, shared: cloning takes another reference and
/// the list lives while any clone does. It does not change once made,
/// so the commands in it stay where they are.
#[derive(Clone)]
pub struct CmdList(Rc<CmdListInner>);

impl CmdList {
    /// Shares a finished list.
    pub fn new(list: CmdListInner) -> Self {
        Self(Rc::new(list))
    }

    /// Whether `self` and `other` are the same list.
    pub fn ptr_eq(&self, other: &CmdList) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    /// The name of the first command, None for an empty list.
    pub fn first_name(&self) -> Option<&'static str> {
        self.commands().next().map(|cmd| cmd.entry.name)
    }
}

impl From<CmdListInner> for CmdList {
    fn from(list: CmdListInner) -> Self {
        Self::new(list)
    }
}

impl std::ops::Deref for CmdList {
    type Target = CmdListInner;

    fn deref(&self) -> &CmdListInner {
        &self.0
    }
}

/// Copies `cmdlist`, with `argv` put in place of the %N in the
/// arguments of its commands. Commands keep apart the groups they were in.
pub fn cmd_list_copy(cmdlist: &CmdListInner, argv: &[CString]) -> CmdList {
    let mut group = cmdlist.group;
    log_debug!("{}: {}", "cmd_list_copy", cmd_list_print(cmdlist, 0));

    let mut new_cmdlist = CmdListInner::new();
    for cmd in cmdlist.commands() {
        if cmd.group != group {
            new_cmdlist.group = cmd_list_next_group();
            group = cmd.group;
        }
        new_cmdlist.append(cmd_copy(cmd, argv));
    }

    log_debug!("{}: {}", "cmd_list_copy", cmd_list_print(&new_cmdlist, 0));
    CmdList::new(new_cmdlist)
}

/// Flag for [`cmd_list_print`]: escape the separators for use in a shell.
pub const CMD_LIST_PRINT_ESCAPED: i32 = 0x1;
/// Flag for [`cmd_list_print`]: separate every command with a single semicolon,
/// also between groups.
pub const CMD_LIST_PRINT_NO_GROUPS: i32 = 0x2;

/// Prints a command list as text. Groups are separated by a double
/// semicolon unless `flags` has [`CMD_LIST_PRINT_NO_GROUPS`].
pub fn cmd_list_print(cmdlist: &CmdListInner, flags: i32) -> String {
    let escaped = flags & CMD_LIST_PRINT_ESCAPED != 0;
    let no_groups = flags & CMD_LIST_PRINT_NO_GROUPS != 0;
    let single_separator = if escaped { " \\; " } else { " ; " };
    let double_separator = if escaped { " \\;\\; " } else { " ;; " };

    let mut buf = String::new();
    for (idx, cmd) in cmdlist.list.iter().enumerate() {
        buf.push_str(&cmd_print(cmd));

        if let Some(next) = cmdlist.list.get(idx + 1) {
            buf.push_str(if !no_groups && cmd.group != next.group {
                double_separator
            } else {
                single_separator
            });
        }
    }
    buf
}

/// The position of a mouse event inside pane `wp`, relative to the pane, or
/// None if it is outside the pane. With `last`, the position of the event
/// before.
pub unsafe fn cmd_mouse_at(wp: *mut WindowPane, m: &MouseEvent, last: bool) -> Option<(u32, u32)> {
    unsafe {
        let x: u32;
        let mut y: u32;

        if last {
            x = m.report.lx + m.ox;
            y = m.report.ly + m.oy;
        } else {
            x = m.report.x + m.ox;
            y = m.report.y + m.oy;
        }
        log_debug!(
            "{}: x={}, y={}{}",
            "cmd_mouse_at",
            x,
            y,
            if last { " (last)" } else { "" }
        );

        if m.statusat == 0 && y >= m.statuslines {
            y -= m.statuslines;
        }

        use crate::format_vars::mouse::inside;
        if !inside(x, (*wp).xoff, (*wp).sx) || !inside(y, (*wp).yoff, (*wp).sy) {
            return None;
        }

        Some((x.wrapping_sub((*wp).xoff as u32), y.wrapping_sub((*wp).yoff as u32)))
    }
}

/// The session of a mouse event, and the winlink of its window there: the
/// session's current one if the event has no window, None if the window
/// is not in the session. None if the event is not valid or its session
/// or window is gone.
pub unsafe fn cmd_mouse_window(m: &MouseEvent) -> Option<(NonNull<Session>, Option<Winlink>)> {
    unsafe {
        if !m.valid {
            return None;
        }
        let s = session_find_by_id(m.s?.0)?;
        let wl = if let Some(window) = m.w {
            let w = window_find_by_id(window.0);
            if w.is_null() {
                return None;
            }
            winlink_find_by_window((*s.as_ptr()).sid(), WindowId((*w).id))
        } else {
            (*s.as_ptr()).curw()
        };
        Some((s, wl))
    }
}

/// The pane a mouse event is over, with its session and winlink
/// (`cmd_mouse_pane`).
#[derive(Clone, Copy)]
pub struct MousePane {
    pub wp: NonNull<WindowPane>,
    pub s: NonNull<Session>,
    pub wl: Winlink,
}

pub unsafe fn cmd_mouse_pane(m: &MouseEvent) -> Option<MousePane> {
    unsafe {
        let (s, wl) = cmd_mouse_window(m)?;
        let wl = wl?;
        let wp;

        if let Some(pane) = m.wp {
            wp = NonNull::new(window_pane_find_by_id(pane.0))?;
            if !window_has_pane(&*winlink_window(wl), Some(pane)) {
                return None;
            }
        } else {
            wp = NonNull::new(window_active_pane(winlink_window(wl)))?;
        }
        // While there is a modal pane the mouse finds no other.
        let modal = (*winlink_window(wl)).state.modal;
        if let Some(modal) = modal
            && modal.0 != (*wp.as_ptr()).id
        {
            return None;
        }

        Some(MousePane { wp, s, wl })
    }
}

/// Replace the first `%%` and every `%idx` in `template` by `s`. See
/// `template_replace`.
pub fn cmd_template_replace(template: &[u8], s: Option<&str>, idx: i32) -> CString {
    template_replace_cstring(template, s.unwrap_or("").as_bytes(), idx)
}

/// [`template_replace`] as a C string, without any NUL `s` brought in.
pub fn template_replace_cstring(template: &[u8], s: &[u8], idx: i32) -> CString {
    let mut out = template_replace(template, s, idx);
    out.retain(|&b| b != 0);
    CString::new(out).unwrap()
}

/// Replace the first `%%` and every `%idx` (a digit 1 to 9 equal to
/// `idx`) in `template` by `s`. Like tmux 3.8, the form decides the
/// quoting. `%%` is meant for single quotes, so each `'` in `s` becomes
/// `'\''`. `%%%` and `%idx%` are meant for double quotes, so the characters
/// `"\$;~` get a backslash. Plain `%idx` is not escaped. Escaping `'` stops
/// a session or window name from ending a quoted section and injecting
/// commands (upstream a177d0f5).
pub fn template_replace(template: &[u8], s: &[u8], idx: i32) -> Vec<u8> {
    #[derive(PartialEq)]
    enum Quote {
        None,
        Single,
        Double,
    }

    let mut out = Vec::with_capacity(template.len());
    let mut replaced = false;
    let mut i = 0;
    while i < template.len() {
        let ch = template[i];
        i += 1;
        if ch != b'%' {
            out.push(ch);
            continue;
        }
        let mut quote = match template.get(i).copied() {
            Some(d @ b'1'..=b'9') if i32::from(d - b'0') == idx => {
                i += 1;
                Quote::None
            }
            Some(b'%') if !replaced => {
                replaced = true;
                i += 1;
                Quote::Single
            }
            _ => {
                out.push(ch);
                continue;
            }
        };
        if template.get(i) == Some(&b'%') {
            quote = Quote::Double;
            i += 1;
        }
        for &c in s {
            if quote == Quote::Single && c == b'\'' {
                out.extend_from_slice(br"'\''");
                continue;
            }
            if quote == Quote::Double && br#""\$;~"#.contains(&c) {
                out.push(b'\\');
            }
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod test {
    use super::*;

    fn tr(template: &str, s: &str, idx: i32) -> String {
        String::from_utf8(template_replace(template.as_bytes(), s.as_bytes(), idx)).unwrap()
    }

    #[test]
    fn template_single_quote_escapes_quote() {
        assert_eq!(
            tr("switch-client -t '%%'", "a';x;'", 1),
            r"switch-client -t 'a'\'';x;'\'''"
        );
        assert_eq!(tr("'%%'", "plain", 1), "'plain'");
    }

    #[test]
    fn template_double_quote_escapes_specials() {
        assert_eq!(tr(r#""%%%""#, r#"a"b$c;d~e\f'g"#, 1), r#""a\"b\$c\;d\~e\\f'g""#);
        assert_eq!(tr(r#""%1%""#, "$x", 1), r#""\$x""#);
    }

    #[test]
    fn template_index_is_unescaped_and_replaced_everywhere() {
        assert_eq!(tr("%1 %1 %2", "a'b", 1), "a'b a'b %2");
        assert_eq!(tr("%2", "x", 2), "x");
    }

    #[test]
    fn template_only_first_percent_percent() {
        assert_eq!(tr("%% %%", "x", 1), "x %%");
        assert_eq!(tr("100%", "x", 1), "100%");
        assert_eq!(tr("no percent", "x", 1), "no percent");
    }

    #[test]
    fn template_keeps_utf8() {
        assert_eq!(tr("'%%'", "s\u{e9}ance \u{1f600}", 1), "'s\u{e9}ance \u{1f600}'");
    }

    /// Arguments packed by the client unpack the same on the server.
    #[test]
    fn packed_arguments_unpack_the_same() {
        let argv = [c"new-session".to_owned(), c"".to_owned(), c"\xff".to_owned()];
        let packed = cmd_pack_argv(&argv);
        assert_eq!(packed, b"new-session\0\0\xff\0");
        assert_eq!(cmd_unpack_argv(&packed, 3).as_deref(), Some(&argv[..]));
        assert_eq!(cmd_unpack_argv(b"", 0), Some(Vec::new()));
    }

    /// A message that holds fewer arguments than it says, or too many,
    /// is refused. The last byte counts as a NUL, as in tmux 3.8.
    #[test]
    fn unpacking_checks_the_count() {
        assert_eq!(cmd_unpack_argv(b"a\0", 2), None);
        assert_eq!(cmd_unpack_argv(b"", 1), None);
        assert_eq!(cmd_unpack_argv(b"a\0", -1), None);
        assert_eq!(cmd_unpack_argv(&[0; 1001], 1001), None);
        assert_eq!(cmd_unpack_argv(b"ab", 1), Some(vec![c"a".to_owned()]));
    }

    // <https://github.com/richardscollin/tmux-rs/issues/50>
    #[test]
    fn test_template_replace() {
        let out = cmd_template_replace(b"%1", Some("resize-pane -D 3"), 1);
        assert_eq!(out.as_bytes(), b"resize-pane -D 3");
    }
}
