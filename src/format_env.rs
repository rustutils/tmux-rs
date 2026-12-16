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

//! The adapter between format trees and the format engine (tmux-format).
//!
//! [`ServerHost`] gives the engine the clock, strftime, regular
//! expressions and colours through libc and the other crates.
//! [`TreeEnv`] is a `format_tree` seen through the engine's `FormatEnv` trait:
//! lookups in `format_find`'s order (options, the callback table, the
//! `format_add` entries, the environment), the children of the loops built
//! as format.c's loop functions build them, `#()` jobs kept in
//! [`FormatJobs`] stores, and the attached client's terminal.

use core::ffi::CStr;
use std::cell::OnceCell;
use std::ffi::CString;
use std::ptr::{NonNull, null_mut};

use tmux_event::{EVBUFFER_DATA, EVBUFFER_LENGTH, evbuffer_readline, timer_add};
use tmux_format::{
    ClientQuery, ExpandFlags, FormatEnv, Host, LoopChild, LoopKind, LoopSort, NameKind, Tm, Value,
};
use tmux_grid::GRID_DEFAULT_CELL;
use tmux_style::Style;
use tmux_types::{Colour, ThemeColours};

use crate::cmd::cmd_queue::{CmdqItem, ItemId, cmdq_print, item_from_id};
use crate::colour::colour_toescape;
use crate::environ::{Environ, EnvironEntry, global_environ_change, global_environ_value};
use crate::format::{
    FORMAT_NONE, FORMAT_PANE, FORMAT_WINDOW, FormatEntry, FormatFlags, FormatTree, format_add,
    format_add_bytes, format_create, format_defaults, format_free, format_logging,
    format_table_type, format_var_value,
};
use crate::format_jobs::FormatJobs;
use crate::global::{with_format_engine, with_format_jobs, with_loop_lists};
use crate::job::{JobId, job_free, job_get_input, job_run};
use crate::links::{Winlink, WinlinkId};
use crate::options::store::OPTIONS_TABLE_IS_HOOK;
use crate::options::{
    ArrayKey, Options, options_array_keys, options_entries, options_is_array, options_name,
    options_parse_get, options_table_entry, options_to_string,
};
use crate::server::clients_iter;
use crate::server_client::{client_from_id, client_get_session, server_client_get_cwd};
use crate::server_fn::server_status_client;
use crate::session::{session_from_id, sessions_iter};
use crate::sort::{SortCriteria, SortOrder, loop_list_store};
use crate::sort_get::{
    sort_get_clients, sort_get_panes_window, sort_get_sessions, sort_get_winlinks_session,
};
use crate::style::style_parse;
use crate::tmux::{GLOBAL_OPTIONS, GLOBAL_S_OPTIONS, GLOBAL_W_OPTIONS, get_timer};
use crate::tty_term::{tty_feature_present, tty_term_has_name};
use crate::window::{
    pane_from_id, window_active_pane, window_from_id, window_pane_search, winlink_get,
    winlink_window,
};
use crate::{
    CLIENT_UNATTACHEDFLAGS, Client, ClientFlag, ClientId, JobFlag, PaneId, Session, SessionId,
    TermFlags, TtyFlags,
};

/// The client with ID `id`, null for none or a client that is gone.
/// For one call only.
fn client_of(id: Option<ClientId>) -> *mut Client {
    // SAFETY: looking a client up by ID reads the registry only.
    id.and_then(|id| unsafe { client_from_id(id) }).unwrap_or(null_mut())
}

/// The queue item with ID `id`, null for none or an item that is gone.
/// For one call only.
fn item_of(id: Option<ItemId>) -> *mut CmdqItem {
    id.and_then(item_from_id).unwrap_or(null_mut())
}

/// Expands `fmt` with the tree `ft`: `format_expand`, or `format_expand_time`
/// when `time` is set.
///
/// # Safety
/// `ft` must be a valid format tree whose client, item and entities are
/// valid for the expansion.
pub unsafe fn format_engine_expand(ft: *mut FormatTree, fmt: &[u8], time: bool) -> Vec<u8> {
    // SAFETY: the caller passes a valid tree, the env does not outlive it.
    let env = unsafe { TreeEnv::borrowed(ft) };
    with_format_engine(|engine| engine.expand(&ServerHost, &env, fmt, ExpandFlags { time }))
}

/// The conversions glibc's and musl's strftime both have, with the same
/// meaning.
const STRFTIME_COMMON: &[u8] = b"aAbBcCdDeFgGhHIjmMnprRsStTuUVwWxXyYzZ%";

/// Rewrites a strftime format so that musl's strftime gives what glibc's
/// does, as tmux 3.8 on glibc shows it. musl fails the whole call on a
/// conversion it does not know (a lone `%`, or `%|` from the `%%`
/// operator of `#{e|...}` once a level of time expansion has turned it
/// into `%`), where glibc copies the conversion as it is, padded to its
/// width. Those are escaped here. musl also lacks `%k`, `%l` and `%P`,
/// which become `%_H`, `%_I` and the lowercase of `%p` (from
/// `lower_ampm`). glibc gives the same for the rewritten format. Not
/// rewritten: glibc's `^` and `#` flags and widths on the conversions
/// both have, which musl rejects or ignores.
fn portable_strftime_format(fmt: &[u8], mut lower_ampm: impl FnMut() -> Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(fmt.len() + 4);
    let mut i = 0;
    while i < fmt.len() {
        if fmt[i] != b'%' {
            out.push(fmt[i]);
            i += 1;
            continue;
        }
        // %, flags, width, an E or O modifier, the conversion.
        let mut j = i + 1;
        let flags_start = j;
        while j < fmt.len() && b"_-0^#".contains(&fmt[j]) {
            j += 1;
        }
        let flags = &fmt[flags_start..j];
        let width_start = j;
        while j < fmt.len() && fmt[j].is_ascii_digit() {
            j += 1;
        }
        let width: usize = std::str::from_utf8(&fmt[width_start..j])
            .ok()
            .and_then(|w| w.parse().ok())
            .unwrap_or(0);
        let modifier = fmt.get(j).copied().filter(|&m| m == b'E' || m == b'O');
        if modifier.is_some() {
            j += 1;
        }
        // glibc pads to the width with zeros under the 0 flag, otherwise
        // with spaces.
        let pad = |out: &mut Vec<u8>, len: usize| {
            let fill = if flags.contains(&b'0') { b'0' } else { b' ' };
            out.extend(std::iter::repeat_n(fill, width.saturating_sub(len)));
        };
        let Some(&c) = fmt.get(j) else {
            // The format ends inside the conversion: glibc copies it.
            out.extend_from_slice(b"%%");
            out.extend_from_slice(&fmt[i + 1..]);
            break;
        };
        let spec = &fmt[i..=j];
        match c {
            // A conversion both have, with no modifier or one POSIX gives
            // it, which both take.
            _ if STRFTIME_COMMON.contains(&c)
                && match modifier {
                    Some(b'E') => b"cCxXyY".contains(&c),
                    Some(_) => b"deHImMSuUVwWy".contains(&c),
                    None => true,
                } =>
            {
                out.extend_from_slice(spec);
            }
            // A modifier glibc takes but musl does not: the conversion
            // without it. (Only %OB and the like differ, in locales with
            // other month name forms.)
            _ if STRFTIME_COMMON.contains(&c)
                && match modifier {
                    Some(b'E') => b"%CRTXYZcnprstuxyz".contains(&c),
                    Some(_) => b"%BCGHIMRSTUVWZbdeghjmnprstuwyz".contains(&c),
                    None => false,
                } =>
            {
                out.extend_from_slice(&fmt[i..j - 1]);
                out.push(c);
            }
            b'k' | b'l' if modifier != Some(b'E') => {
                // The hour, padded with spaces unless a flag says otherwise.
                out.push(b'%');
                if flags.is_empty() {
                    out.push(b'_');
                }
                out.extend_from_slice(&fmt[i + 1..j]);
                out.push(if c == b'k' { b'H' } else { b'I' });
            }
            b'P' => {
                let ampm = lower_ampm();
                pad(&mut out, ampm.len());
                for b in ampm {
                    if b == b'%' {
                        out.push(b'%');
                    }
                    out.push(b);
                }
            }
            _ => {
                // Unknown: glibc copies it, padded to its width, in
                // uppercase under the ^ flag.
                pad(&mut out, spec.len());
                out.extend_from_slice(b"%%");
                if flags.contains(&b'^') {
                    out.extend(spec[1..].iter().map(u8::to_ascii_uppercase));
                } else {
                    out.extend_from_slice(&spec[1..]);
                }
            }
        }
        i = j + 1;
    }
    out
}

/// The engine's view of the server: libc's clock and strftime, tmux-regsub
/// for regular expressions, colour.rs and fuzzy.rs.
pub struct ServerHost;

impl Host for ServerHost {
    fn now(&self) -> i64 {
        // SAFETY: time(3) accepts a null pointer and only returns the time.
        unsafe { ::libc::time(null_mut()) }
    }

    fn timer_ms(&self) -> u64 {
        get_timer()
    }

    fn local_time(&self, t: i64) -> Option<Tm> {
        let mut tm = std::mem::MaybeUninit::<::libc::tm>::zeroed();
        // SAFETY: localtime_r reads `t` and writes the broken down time into
        // `tm`, a struct of plain fields that all zeroes is valid for.
        let tm = unsafe {
            if ::libc::localtime_r(&t, tm.as_mut_ptr()).is_null() {
                return None;
            }
            tm.assume_init()
        };
        Some(Tm {
            sec: tm.tm_sec,
            min: tm.tm_min,
            hour: tm.tm_hour,
            mday: tm.tm_mday,
            mon: tm.tm_mon,
            year: tm.tm_year,
            wday: tm.tm_wday,
            yday: tm.tm_yday,
            isdst: tm.tm_isdst,
        })
    }

    fn strftime(&self, fmt: &[u8], tm: &Tm, max: usize) -> Option<Vec<u8>> {
        let mut ampm = None;
        let fmt = portable_strftime_format(fmt, || {
            ampm.get_or_insert_with(|| self.strftime(b"%p", tm, 64).unwrap_or_default())
                .to_ascii_lowercase()
        });
        let fmt = CString::new(fmt).ok()?;
        // SAFETY: all zeroes is a valid struct tm.
        let mut ctm: ::libc::tm = unsafe { std::mem::zeroed() };
        ctm.tm_sec = tm.sec;
        ctm.tm_min = tm.min;
        ctm.tm_hour = tm.hour;
        ctm.tm_mday = tm.mday;
        ctm.tm_mon = tm.mon;
        ctm.tm_year = tm.year;
        ctm.tm_isdst = tm.isdst;
        // mktime fills in the time zone (%Z, %z) and the days for the
        // local time localtime_r gave, without changing it.
        // SAFETY: mktime only reads and normalises the struct.
        unsafe { ::libc::mktime(&raw mut ctm) };
        let mut buf = vec![0u8; max.max(1)];
        // SAFETY: `buf` has `max` bytes, `fmt` is a C string and `ctm` a
        // valid struct tm. strftime writes at most `max` bytes.
        let n = unsafe { ::libc::strftime(buf.as_mut_ptr().cast(), buf.len(), fmt.as_ptr(), &raw const ctm) };
        if n == 0 {
            return None;
        }
        buf.truncate(n);
        Some(buf)
    }

    fn fnmatch(&self, pattern: &[u8], text: &[u8], casefold: bool) -> bool {
        let (Ok(pattern), Ok(text)) = (CString::new(pattern), CString::new(text)) else {
            return false;
        };
        let flags = if casefold { ::libc::FNM_CASEFOLD } else { 0 };
        // SAFETY: both are C strings that fnmatch only reads.
        unsafe { ::libc::fnmatch(pattern.as_ptr(), text.as_ptr(), flags) == 0 }
    }

    fn regex_match(&self, pattern: &[u8], text: &[u8], icase: bool) -> bool {
        let (Ok(pattern), Ok(text)) = (CString::new(pattern), CString::new(text)) else {
            return false;
        };
        let flags = ::libc::REG_EXTENDED | if icase { ::libc::REG_ICASE } else { 0 };
        tmux_regsub::regmatch(&pattern, &text, flags)
    }

    fn regex_sub(&self, pattern: &[u8], with: &[u8], text: &[u8], icase: bool) -> Option<Vec<u8>> {
        let pattern = CString::new(pattern).ok()?;
        let with = CString::new(with).ok()?;
        let text = CString::new(text).ok()?;
        let flags = ::libc::REG_EXTENDED | if icase { ::libc::REG_ICASE } else { 0 };
        tmux_regsub::regsub(&pattern, &with, &text, flags)
    }

    fn colour(&self, name: &[u8]) -> Option<i32> {
        Colour::parse(std::str::from_utf8(name).ok()?).map(Colour::raw)
    }

    fn colour_rgb(&self, colour: i32) -> Option<u32> {
        let c = Colour::from_raw(colour).force_rgb();
        (!c.is_none()).then_some(c.raw() as u32)
    }

    fn fuzzy_match(&self, pattern: &[u8], text: &[u8], width: u32) -> Option<Vec<bool>> {
        // Each style directive is parsed on top of the last, as C does.
        // A directive with a NUL in it does not parse, as C's text
        // cannot hold one.
        let mut sy = Style::new(&GRID_DEFAULT_CELL);
        let parse_style = |inner: &[u8]| {
            if inner.contains(&0) {
                return None;
            }
            style_parse(&mut sy, &GRID_DEFAULT_CELL, inner).ok()?;
            Some(sy.align)
        };
        let m = crate::fuzzy::fuzzy_match(pattern, text, width, parse_style)?;
        Some((0..width).map(|i| m.columns.bit_test(i)).collect())
    }
}

/// A format tree seen by the engine. It either borrows a tree the caller
/// owns or owns one built for a loop item and frees it when dropped.
pub struct TreeEnv {
    ft: *mut FormatTree,
    owned: bool,
    /// For a loop item, the line C logs before expanding it.
    loop_message: Option<Vec<u8>>,
}

impl Drop for TreeEnv {
    fn drop(&mut self) {
        if self.owned {
            // SAFETY: an owned tree came from format_create in this module
            // and nothing else holds it.
            unsafe { format_free(self.ft) };
        }
    }
}

impl TreeEnv {
    /// Wraps a tree the caller keeps.
    ///
    /// # Safety
    /// `ft` must be a valid format tree, with a valid client, item and
    /// entities, for as long as the env lives. Every method below relies
    /// on this.
    pub unsafe fn borrowed(ft: *mut FormatTree) -> Self {
        Self { ft, owned: false, loop_message: None }
    }

    /// Takes over a tree from `format_create`.
    ///
    /// # Safety
    /// As for [`TreeEnv::borrowed`], and the tree is freed on drop.
    unsafe fn owned(ft: *mut FormatTree) -> Self {
        Self { ft, owned: true, loop_message: None }
    }

    /// A loop item.
    fn child<'a>(ft: *mut FormatTree, active: bool, message: String) -> LoopChild<'a> {
        // SAFETY: `ft` was just made by format_create from the parent's
        // valid client and item, and format_defaults filled it.
        let mut env = unsafe { Self::owned(ft) };
        env.loop_message = Some(message.into_bytes());
        LoopChild { env: Box::new(env), active }
    }
}

/// The sort criteria for a loop's sort.
fn criteria(sort: LoopSort) -> SortCriteria {
    let order = match sort.order {
        tmux_format::SortOrder::Order => SortOrder::Order,
        tmux_format::SortOrder::Index => SortOrder::Index,
        tmux_format::SortOrder::Name => SortOrder::Name,
        tmux_format::SortOrder::Activity => SortOrder::Activity,
        tmux_format::SortOrder::Creation => SortOrder::Creation,
        tmux_format::SortOrder::Z => SortOrder::Z,
    };
    SortCriteria::new(Some(order), sort.reversed)
}

/// `format_find`'s lookup, before the modifiers.
///
/// # Safety
/// `ft` must be a valid tree with valid entities.
unsafe fn format_lookup(ft: &FormatTree, key: &[u8], for_time: bool) -> Option<Value> {
    unsafe {
        if let Ok(name) = std::str::from_utf8(key) {
            let mut idx: Option<ArrayKey> = None;
            let wp = ft.wp.and_then(|id| pane_from_id(id));
            let w = ft.w.and_then(|id| window_from_id(id));
            let s = ft.s.and_then(|id| session_from_id(id));
            let mut o = options_parse_get(GLOBAL_OPTIONS, name, &mut idx, false);
            if o.is_null()
                && let Some(wp) = wp
            {
                o = options_parse_get((*wp).options, name, &mut idx, false);
            }
            if o.is_null()
                && let Some(w) = w
            {
                o = options_parse_get((*w).options, name, &mut idx, false);
            }
            if o.is_null() {
                o = options_parse_get(GLOBAL_W_OPTIONS, name, &mut idx, false);
            }
            if o.is_null()
                && let Some(s) = s
            {
                o = options_parse_get((*s).options, name, &mut idx, false);
            }
            if o.is_null() {
                o = options_parse_get(GLOBAL_S_OPTIONS, name, &mut idx, false);
            }
            if !o.is_null() {
                return Some(Value::Bytes(options_to_string(o, idx.as_ref(), true)));
            }
        }

        if let Some(var) = crate::format_vars::find(key) {
            return match format_var_value(ft, var.get) {
                format_table_type::Time(tv) => Some(Value::Time(tv.sec)),
                format_table_type::Bytes(s) => Some(Value::Bytes(s.into_owned())),
                format_table_type::None => None,
            };
        }

        if let Some(fe) = ft.tree.get(key) {
            return Some(match fe {
                FormatEntry::Time(t) => Value::Time(*t),
                FormatEntry::Value(v) => Value::Bytes(v.clone()),
                FormatEntry::Callback(cb, cached) => Value::Bytes(
                    cached.get_or_init(|| format_var_value(ft, *cb).into_bytes()).clone(),
                ),
            });
        }

        if !for_time {
            // A session entry, even a removed one, hides the global one.
            let s = ft.s.and_then(|id| session_from_id(id));
            let value = match s.and_then(|s| (*s).environ.find(key)) {
                Some(entry) => entry.value().map(<[u8]>::to_vec),
                None => global_environ_value(key),
            };
            if let Some(value) = value {
                return Some(Value::Bytes(value));
            }
        }
        None
    }
}

/// `format_add_window_neighbour`: the index, active flag and user options
/// of the window before or after a window in a `W:` loop.
///
/// # Safety
/// `nft` must be a valid tree, `s` a valid session.
unsafe fn add_window_neighbour(nft: *mut FormatTree, wl: Winlink, s: *mut Session, prefix: &str) {
    unsafe {
        format_add!(nft, &format!("{prefix}_window_index"), "{}", wl.idx);
        format_add!(
            nft,
            &format!("{prefix}_window_active"),
            "{}",
            i32::from(Some(wl.id) == (*s).curw_id())
        );
        let w = winlink_window(wl);
        if w.is_null() {
            return;
        }
        for o in options_entries((*w).options) {
            let name = options_name(o);
            if name.starts_with('@') {
                let value = options_to_string(o, None, true);
                format_add_bytes(nft, format!("{prefix}_{name}").as_bytes(), &value);
            }
        }
    }
}

impl TreeEnv {
    /// The tree.
    fn ft(&self) -> &FormatTree {
        // SAFETY: valid for the env's life, see TreeEnv::borrowed.
        unsafe { &*self.ft }
    }

    /// The sorted loops (`S:`, `W:`, `P:`, `L:`): sorts the items, stores
    /// the list where 3.8's `sort_get` keeps it, and returns items that are
    /// built from that list only when the engine reaches them. None for
    /// `W:` without a session and `P:` without a window.
    fn loop_sorted(&self, kind: SortedLoop, sort: LoopSort) -> Option<Vec<LoopChild<'_>>> {
        let crit = criteria(sort);
        // SAFETY: the tree is valid (TreeEnv's invariant), and the
        // registries and sort_get only hand out live entities.
        let count = unsafe {
            let ft = self.ft;
            match kind {
                SortedLoop::Sessions => {
                    let l: Vec<SessionId> = sort_get_sessions(&crit).into_iter().map(|s| SessionId((*s).id)).collect();
                    with_loop_lists(|lists| loop_list_store(&mut lists.sessions, &l));
                    l.len()
                }
                SortedLoop::Windows => {
                    let s = (*ft).s.and_then(|id| session_from_id(id))?;
                    let l: Vec<WinlinkId> = sort_get_winlinks_session(s, &crit).into_iter().map(|wl| wl.id).collect();
                    with_loop_lists(|lists| loop_list_store(&mut lists.winlinks, &l));
                    l.len()
                }
                SortedLoop::Panes => {
                    let w = (*ft).w.and_then(|id| window_from_id(id))?;
                    let l: Vec<PaneId> = sort_get_panes_window(w, &crit).into_iter().map(|wp| PaneId((*wp).id)).collect();
                    with_loop_lists(|lists| loop_list_store(&mut lists.panes, &l));
                    l.len()
                }
                SortedLoop::Clients => {
                    let l: Vec<ClientId> = sort_get_clients(&crit).into_iter().map(|c| (*c).id).collect();
                    with_loop_lists(|lists| loop_list_store(&mut lists.clients, &l));
                    l.len()
                }
            }
        };
        Some(
            (0..count)
                .map(|index| LoopChild {
                    env: Box::new(LoopItem {
                        parent: self.ft,
                        kind,
                        index,
                        count,
                        built: OnceCell::new(),
                    }),
                    active: false,
                })
                .collect(),
        )
    }

    /// A new child tree for the `O:` and `V:` loops, with the parent's
    /// client, session, winlink and pane.
    fn scoped_child(&self) -> *mut FormatTree {
        // SAFETY: the tree is valid (TreeEnv's invariant), and the
        // registries and sort_get only hand out live entities.
        unsafe {
            let ft = self.ft;
            format_create(client_of((*ft).client), item_of((*ft).item), FORMAT_NONE, (*ft).flags)
        }
    }

    /// Fills in a child of the `O:` and `V:` loops after its own entries.
    fn scoped_defaults(&self, nft: *mut FormatTree) {
        // SAFETY: the tree is valid (TreeEnv's invariant), and the
        // registries and sort_get only hand out live entities.
        unsafe {
            let ft = self.ft;
            let s = (*ft).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
            let wp = (*ft).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
            format_defaults(nft, client_of((*ft).c), NonNull::new(s), (*ft).wl.map(|wl| wl.id), NonNull::new(wp));
        }
    }

    /// `format_loop_options`: the options of the scope the flags pick, one
    /// item per option or per array item.
    fn loop_options(&self, flags: &[u8]) -> Vec<LoopChild<'_>> {
        // SAFETY: the tree is valid (TreeEnv's invariant), and the
        // registries and sort_get only hand out live entities.
        unsafe {
            let ft = self.ft;
            let flags: &[u8] = if flags.is_empty() { b"s" } else { flags };
            let has = |c: u8| flags.contains(&c);
            let oo: *mut Options = if has(b'v') {
                GLOBAL_OPTIONS
            } else {
                let global = has(b'g');
                if has(b'w') {
                    if global {
                        GLOBAL_W_OPTIONS
                    } else {
                        (*ft).w.and_then(|id| window_from_id(id)).map_or(null_mut(), |w| (*w).options)
                    }
                } else if has(b's') {
                    if global {
                        GLOBAL_S_OPTIONS
                    } else {
                        (*ft).s.and_then(|id| session_from_id(id)).map_or(null_mut(), |s| (*s).options)
                    }
                } else if has(b'p') {
                    if global {
                        null_mut()
                    } else {
                        (*ft).wp.and_then(|id| pane_from_id(id)).map_or(null_mut(), |wp| (*wp).options)
                    }
                } else if global {
                    GLOBAL_S_OPTIONS
                } else {
                    null_mut()
                }
            };
            if oo.is_null() {
                return Vec::new();
            }

            let entries = options_entries(oo);
            let mut out = Vec::new();
            let mut i = 0u32;
            for (at, &o) in entries.iter().enumerate() {
                let last_option = at + 1 == entries.len();
                let name = options_name(o);
                let oe = options_table_entry(o);
                let is_hook = !oe.is_null() && (*oe).flags & OPTIONS_TABLE_IS_HOOK != 0;
                let is_array = options_is_array(o);
                let keys = if is_array { options_array_keys(o) } else { Vec::new() };
                let n = keys.len();
                let common = |nft: *mut FormatTree| {
                    format_add!(nft, "option_name", "{name}");
                    format_add!(nft, "option_array_count", "{n}");
                    format_add!(nft, "option_is_hook", "{}", i32::from(is_hook));
                    format_add!(nft, "option_is_user", "{}", i32::from(oe.is_null()));
                };
                if keys.is_empty() {
                    let nft = self.scoped_child();
                    common(nft);
                    format_add_bytes(nft, b"option_value", &options_to_string(o, None, false));
                    format_add!(nft, "option_is_array", "{}", i32::from(is_array));
                    format_add!(nft, "option_array_key", "");
                    format_add!(nft, "option_array_index", "");
                    format_add!(nft, "option_array_first", "{}", i32::from(is_array));
                    format_add!(nft, "option_array_last", "{}", i32::from(is_array));
                    format_add!(nft, "loop_last_flag", "{}", i32::from(last_option));
                    format_add!(nft, "loop_index", "{i}");
                    self.scoped_defaults(nft);
                    out.push(Self::child(nft, false, format!("option loop: {name}")));
                    i += 1;
                    continue;
                }
                for (k, key) in keys.iter().enumerate() {
                    let nft = self.scoped_child();
                    common(nft);
                    format_add_bytes(nft, b"option_value", &options_to_string(o, Some(key), false));
                    format_add!(nft, "option_is_array", "1");
                    format_add!(nft, "option_array_key", "{key}");
                    format_add!(nft, "option_array_index", "{key}");
                    format_add!(nft, "option_array_first", "{}", i32::from(k == 0));
                    format_add!(nft, "option_array_last", "{}", i32::from(k + 1 == n));
                    format_add!(nft, "loop_last_flag", "{}", i32::from(k + 1 == n && last_option));
                    format_add!(nft, "loop_index", "{i}");
                    self.scoped_defaults(nft);
                    out.push(Self::child(nft, false, format!("option loop: {name}[{key}]")));
                    i += 1;
                }
            }
            out
        }
    }

    /// `format_loop_environ`: the variables of the session (`s` or no
    /// flags), global (`g`) or client (`c`) environment.
    fn loop_environ(&self, flags: &[u8]) -> Vec<LoopChild<'_>> {
        // SAFETY: the tree is valid (TreeEnv's invariant), and the
        // registries and sort_get only hand out live entities.
        unsafe {
            let ft = self.ft;
            let env: Option<Environ> = match flags {
                b"" | b"s" => (*ft).s.and_then(|id| session_from_id(id)).map(|s| (*(*s).environ).clone()),
                b"g" => {
                    let mut copy = None;
                    global_environ_change(|env| copy = Some(env.clone()));
                    copy
                }
                b"c" => (!client_of((*ft).client).is_null()).then(|| (*(*client_of((*ft).client)).environ).clone()),
                _ => None,
            };
            let Some(env) = env else {
                return Vec::new();
            };
            let entries: Vec<&EnvironEntry> = env.iter().collect();
            let n = entries.len();
            let mut out = Vec::with_capacity(n);
            for (i, entry) in entries.into_iter().enumerate() {
                let nft = self.scoped_child();
                format_add_bytes(nft, b"environ_name", entry.name());
                format_add_bytes(nft, b"environ_value", entry.value().unwrap_or(b""));
                format_add!(nft, "environ_hidden", "{}", i32::from(entry.is_hidden()));
                format_add!(nft, "environ_removed", "{}", i32::from(entry.value().is_none()));
                format_add!(nft, "loop_last_flag", "{}", i32::from(i + 1 == n));
                format_add!(nft, "loop_index", "{i}");
                self.scoped_defaults(nft);
                let message = format!("environment loop: {}", String::from_utf8_lossy(entry.name()));
                out.push(Self::child(nft, false, message));
            }
            out
        }
    }
}

impl FormatEnv for TreeEnv {
    fn lookup(&self, name: &[u8], for_time: bool) -> Option<Value> {
        // SAFETY: the tree is valid (TreeEnv's invariant).
        unsafe { format_lookup(self.ft(), name, for_time) }
    }

    fn children(&self, kind: LoopKind, sort: LoopSort, flags: &[u8]) -> Option<Vec<LoopChild<'_>>> {
        match kind {
            LoopKind::Sessions => self.loop_sorted(SortedLoop::Sessions, sort),
            LoopKind::Windows => self.loop_sorted(SortedLoop::Windows, sort),
            LoopKind::Panes => self.loop_sorted(SortedLoop::Panes, sort),
            LoopKind::Clients => self.loop_sorted(SortedLoop::Clients, sort),
            LoopKind::Options => Some(self.loop_options(flags)),
            LoopKind::Environ => Some(self.loop_environ(flags)),
        }
    }

    fn jobs_disabled(&self) -> bool {
        self.ft().flags.intersects(FormatFlags::FORMAT_NOJOBS)
    }

    fn job(&self, cmd: &[u8], expanded: &[u8]) -> Option<Vec<u8>> {
        // SAFETY: the tree and its client are valid (TreeEnv's invariant).
        unsafe { format_job_get(self.ft, cmd, expanded) }
    }

    fn name_exists(&self, kind: NameKind, name: &[u8]) -> Option<bool> {
        // SAFETY: the tree is valid (TreeEnv's invariant), and the
        // registries only hand out live sessions and windows.
        unsafe {
            match kind {
                NameKind::Session => Some(sessions_iter().any(|s| (*s).name.as_bytes() == name)),
                NameKind::Window => {
                    let s = self.ft().s.and_then(|id| session_from_id(id))?;
                    Some((*s).windows().into_iter().any(|wl| {
                        let w = winlink_window(wl);
                        !w.is_null() && (*w).name.as_deref().unwrap_or("").as_bytes() == name
                    }))
                }
            }
        }
    }

    fn search_pane(&self, text: &[u8], regex: bool, icase: bool) -> Option<u32> {
        let term = CString::new(text).ok()?;
        // SAFETY: the registry hands out live panes and `term` is a C string.
        unsafe {
            let wp = self.ft().wp.and_then(|id| pane_from_id(id))?;
            Some(window_pane_search(wp, term.as_ptr().cast(), i32::from(regex), i32::from(icase)))
        }
    }

    fn client_query(&self, query: ClientQuery, name: &[u8]) -> Option<Vec<u8>> {
        let c = client_of(self.ft().c);
        // SAFETY: the tree's client is valid (TreeEnv's invariant), and an
        // attached client's terminal and environment are valid.
        unsafe {
            if c.is_null() || !(*c).has_tty_term() || (*c).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
                return None;
            }
            let flag = |b: bool| if b { b"1".to_vec() } else { b"0".to_vec() };
            Some(match query {
                ClientQuery::Capability => flag((*c).with_tty_term(|t| tty_term_has_name(t, name))),
                ClientQuery::Feature => flag(tty_feature_present(&*c, name)),
                ClientQuery::Environ => (*c).environ.value(name).map(<[u8]>::to_vec).unwrap_or_default(),
            })
        }
    }

    fn colour_escape(&self, colour: i32, background: bool) -> Option<Vec<u8>> {
        let c = client_of(self.ft().c);
        let mut flags = TermFlags::TERM_256COLOURS | TermFlags::TERM_RGBCOLOURS;
        let mut theme = ThemeColours::terminal();
        // SAFETY: the tree's client is valid (TreeEnv's invariant), and an
        // opened tty has a valid terminal.
        unsafe {
            if !c.is_null() {
                theme = (*c).theme_colours();
                if (*c).tty_flags().intersects(TtyFlags::TTY_OPENED) && (*c).has_tty_term() {
                    flags = (*c).with_tty_term(|t| t.flags);
                }
            }
        }
        colour_toescape(Colour::from_raw(colour), background, flags, &theme).map(String::into_bytes)
    }

    fn logging(&self) -> bool {
        format_logging(self.ft())
    }

    fn log(&self, depth: u32, message: &[u8]) {
        let ft = self.ft();
        let message = String::from_utf8_lossy(message);
        log_debug!("format: {}", message);
        if ft.flags.intersects(FormatFlags::FORMAT_VERBOSE)
            && let Some(item) = ft.item.and_then(item_from_id)
        {
            let spaces = &"          "[..(depth as usize).min(10)];
            // SAFETY: the registry hands out live items.
            unsafe { cmdq_print!(item, "#{spaces}{message}") };
        }
    }

    fn loop_message(&self) -> Option<Vec<u8>> {
        self.loop_message.clone()
    }

    fn pane_id(&self) -> Option<u32> {
        self.ft().wp.map(|id| id.0)
    }

    fn is_status(&self) -> bool {
        self.ft().flags.intersects(FormatFlags::FORMAT_STATUS)
    }

    fn start_cycle_timer(&self) {
        // SAFETY: the tree's client is found by ID, or null when it is
        // gone, and is used within this call only.
        unsafe {
            let c = client_of(self.ft().client);
            if !c.is_null() {
                format_cycle_start_timer(c);
            }
        }
    }
}

/// The kinds of loop 3.8 sorts with `sort_get`.
#[derive(Clone, Copy)]
enum SortedLoop {
    Sessions,
    Windows,
    Panes,
    Clients,
}

/// An item of a sorted loop. C builds each item's tree only when its loop
/// reaches it, from the loop's static list as it is then, and a nested
/// loop of the same kind may have written over that list. So the item is
/// built the first time the engine asks it anything, and reads the list
/// in the bridge (`LoopLists`) then.
struct LoopItem {
    /// The tree of the loop, which outlives its items.
    parent: *mut FormatTree,
    kind: SortedLoop,
    index: usize,
    /// How many items the loop has (C's n, which does not change).
    count: usize,
    /// The item's tree and whether it is the current one.
    built: OnceCell<(TreeEnv, bool)>,
}

impl LoopItem {
    fn env(&self) -> &TreeEnv {
        &self.get().0
    }

    fn get(&self) -> &(TreeEnv, bool) {
        // SAFETY: the parent tree is valid while its loop runs (the items
        // are dropped before the loop returns), and the registries only
        // hand out live entities.
        self.built.get_or_init(|| unsafe { self.build() })
    }

    /// Builds the item from the list as it is now, as format.c's loop
    /// functions build each item.
    ///
    /// # Safety
    /// The parent tree must be valid.
    unsafe fn build(&self) -> (TreeEnv, bool) {
        unsafe {
            let ft = self.parent;
            let (i, n) = (self.index, self.count);
            let s_parent = (*ft).s.and_then(|id| session_from_id(id));
            let (nft, active, message) = match self.kind {
                SortedLoop::Sessions => {
                    let s = with_loop_lists(|l| l.sessions.get(i).copied()).and_then(|id| session_from_id(id));
                    let current = if client_of((*ft).c).is_null() { null_mut() } else { client_get_session(client_of((*ft).c)) };
                    let nft = format_create(client_of((*ft).client), item_of((*ft).item), FORMAT_NONE, (*ft).flags);
                    format_add!(nft, "loop_index", "{i}");
                    format_add!(nft, "loop_last_flag", "{}", i32::from(i + 1 == n));
                    format_defaults(nft, client_of((*ft).c), s.and_then(NonNull::new), None, None);
                    let active = s.is_some_and(|s| !current.is_null() && (*s).id == (*current).id);
                    let message = s.map_or(String::new(), |s| format!("session loop: ${}", (*s).id));
                    (nft, active, message)
                }
                SortedLoop::Windows => {
                    let (wl, prev, next) = with_loop_lists(|l| {
                        let at = |j: usize| l.winlinks.get(j).copied();
                        (at(i), if i > 0 { at(i - 1) } else { None }, if i + 1 < n { at(i + 1) } else { None })
                    });
                    let wl = wl.and_then(winlink_get);
                    let prev = prev.and_then(winlink_get);
                    let next = next.and_then(winlink_get);
                    let s = s_parent.unwrap_or(null_mut());
                    let curw = if s.is_null() { None } else { (*s).curw_id() };
                    let w = wl.map_or(null_mut(), |wl| winlink_window(wl));
                    let tag = if w.is_null() { FORMAT_NONE } else { FORMAT_WINDOW as i32 | (*w).id as i32 };
                    let nft = format_create(client_of((*ft).client), item_of((*ft).item), tag, (*ft).flags);
                    format_add!(nft, "loop_index", "{i}");
                    format_add!(nft, "loop_last_flag", "{}", i32::from(i + 1 == n));
                    let after = prev.is_some_and(|p| Some(p.id) == curw);
                    let before = next.is_some_and(|p| Some(p.id) == curw);
                    format_add!(nft, "window_after_active", "{}", i32::from(after));
                    format_add!(nft, "window_before_active", "{}", i32::from(before));
                    if !s.is_null() {
                        if let Some(next) = next {
                            add_window_neighbour(nft, next, s, "next");
                        }
                        if let Some(prev) = prev {
                            add_window_neighbour(nft, prev, s, "prev");
                        }
                    }
                    format_defaults(nft, client_of((*ft).c), NonNull::new(s), wl.map(|wl| wl.id), None);
                    let active = wl.is_some_and(|wl| Some(wl.id) == curw);
                    let message = match wl {
                        Some(wl) if !w.is_null() => format!("window loop: {} @{}", wl.idx, (*w).id),
                        _ => String::new(),
                    };
                    (nft, active, message)
                }
                SortedLoop::Panes => {
                    let wp = with_loop_lists(|l| l.panes.get(i).copied()).and_then(|id| pane_from_id(id));
                    let w = (*ft).w.and_then(|id| window_from_id(id));
                    let tag = wp.map_or(FORMAT_NONE, |wp| FORMAT_PANE as i32 | (*wp).id as i32);
                    let nft = format_create(client_of((*ft).client), item_of((*ft).item), tag, (*ft).flags);
                    format_add!(nft, "loop_index", "{i}");
                    format_add!(nft, "loop_last_flag", "{}", i32::from(i + 1 == n));
                    format_defaults(
                        nft,
                        client_of((*ft).c),
                        s_parent.and_then(NonNull::new),
                        (*ft).wl.map(|wl| wl.id),
                        wp.and_then(NonNull::new),
                    );
                    let active = matches!((wp, w), (Some(wp), Some(w)) if wp == window_active_pane(w));
                    let message = wp.map_or(String::new(), |wp| format!("pane loop: %{}", (*wp).id));
                    (nft, active, message)
                }
                SortedLoop::Clients => {
                    let c = with_loop_lists(|l| l.clients.get(i).copied())
                        .and_then(|id| client_from_id(id))
                        .unwrap_or(null_mut());
                    let wp = (*ft).wp.and_then(|id| pane_from_id(id));
                    let nft = format_create(c, item_of((*ft).item), 0, (*ft).flags);
                    format_add!(nft, "loop_index", "{i}");
                    format_add!(nft, "loop_last_flag", "{}", i32::from(i + 1 == n));
                    format_defaults(
                        nft,
                        c,
                        s_parent.and_then(NonNull::new),
                        (*ft).wl.map(|wl| wl.id),
                        wp.and_then(NonNull::new),
                    );
                    let message = if c.is_null() { String::new() } else { format!("client loop: {}", (*c).name) };
                    (nft, false, message)
                }
            };
            let mut env = TreeEnv::owned(nft);
            env.loop_message = (!message.is_empty()).then(|| message.into_bytes());
            (env, active)
        }
    }
}

impl FormatEnv for LoopItem {
    fn lookup(&self, name: &[u8], for_time: bool) -> Option<Value> {
        self.env().lookup(name, for_time)
    }

    fn children(&self, kind: LoopKind, sort: LoopSort, flags: &[u8]) -> Option<Vec<LoopChild<'_>>> {
        self.env().children(kind, sort, flags)
    }

    fn jobs_disabled(&self) -> bool {
        self.env().jobs_disabled()
    }

    fn job(&self, cmd: &[u8], expanded: &[u8]) -> Option<Vec<u8>> {
        self.env().job(cmd, expanded)
    }

    fn name_exists(&self, kind: NameKind, name: &[u8]) -> Option<bool> {
        self.env().name_exists(kind, name)
    }

    fn search_pane(&self, text: &[u8], regex: bool, icase: bool) -> Option<u32> {
        self.env().search_pane(text, regex, icase)
    }

    fn client_query(&self, query: ClientQuery, name: &[u8]) -> Option<Vec<u8>> {
        self.env().client_query(query, name)
    }

    fn colour_escape(&self, colour: i32, background: bool) -> Option<Vec<u8>> {
        self.env().colour_escape(colour, background)
    }

    fn is_status(&self) -> bool {
        self.env().is_status()
    }

    fn start_cycle_timer(&self) {
        self.env().start_cycle_timer();
    }

    fn logging(&self) -> bool {
        self.env().logging()
    }

    fn log(&self, depth: u32, message: &[u8]) {
        self.env().log(depth, message);
    }

    fn loop_message(&self) -> Option<Vec<u8>> {
        self.env().loop_message()
    }

    fn loop_active(&self) -> Option<bool> {
        Some(self.get().1)
    }

    fn pane_id(&self) -> Option<u32> {
        self.env().pane_id()
    }
}

/// How often an animation of the `A` modifier redraws, in milliseconds
/// (`FORMAT_CYCLE_PERIOD`).
const FORMAT_CYCLE_PERIOD: u64 = 100;

/// `format_cycle_start_timer`: redraws the status line of `c` after one
/// animation period, unless a timer is already waiting.
///
/// # Safety
/// `c` must be a valid client.
unsafe fn format_cycle_start_timer(c: *mut Client) {
    unsafe {
        if (*c).cycle_timer.is_some() {
            return;
        }
        let id = (*c).id;
        (*c).cycle_timer = timer_add(
            std::time::Duration::from_millis(FORMAT_CYCLE_PERIOD),
            Box::new(move || {
                let Some(c) = client_from_id(id) else {
                    return;
                };
                (*c).cycle_timer = None;
                if (*c).status.message().is_none() && (*c).prompt.is_none() {
                    (*c).flags |= ClientFlag::REDRAWSTATUS;
                }
            }),
        );
    }
}

/// The `#()` jobs of `ft`'s client, or the bridge store without one.
enum JobOwner {
    Client(ClientId),
    Global,
}

impl JobOwner {
    /// Runs `f` with the store. A client that is gone has no jobs: `f`
    /// gets an empty store that is dropped after.
    ///
    /// # Safety
    /// Nothing may hold a reference into the client's jobs.
    unsafe fn with<R>(&self, f: impl FnOnce(&mut FormatJobs<JobId>) -> R) -> R {
        match *self {
            // SAFETY: client_from_id gives a live client, and no one else
            // borrows its jobs (the caller's promise).
            JobOwner::Client(id) => unsafe {
                match client_from_id(id) {
                    Some(c) => f((*c).jobs.get_or_insert_with(Default::default)),
                    None => f(&mut FormatJobs::default()),
                }
            },
            JobOwner::Global => with_format_jobs(f),
        }
    }
}

/// `format_job_get` without its expansion: starts or restarts the job for
/// `cmd` (now expanding to `expanded`) and returns its last output.
///
/// # Safety
/// `ft` must be a valid tree with a valid client.
unsafe fn format_job_get(ft: *mut FormatTree, cmd: &[u8], expanded: &[u8]) -> Option<Vec<u8>> {
    unsafe {
        let owner = match (*ft).client {
            Some(id) if client_from_id(id).is_some() => JobOwner::Client(id),
            _ => JobOwner::Global,
        };
        let tag = (*ft).tag;
        let now = ::libc::time(null_mut());
        let force = (*ft).flags.intersects(FormatFlags::FORMAT_FORCE);
        let decision = owner.with(|jobs| jobs.get(tag, cmd, expanded, now, force));
        if let Some(job) = decision.stop {
            job_free(job);
        }
        if decision.start {
            let cwd = server_client_get_cwd(client_of((*ft).client), null_mut());
            let cwd = CString::new(cwd.as_os_str().as_encoded_bytes()).unwrap_or_default();
            let command = CString::new(expanded).unwrap_or_default();
            let job = job_run(
                command.as_ptr().cast(),
                &[],
                None,
                null_mut(),
                cwd.as_ptr().cast(),
                Some(format_job_update),
                Some(format_job_complete),
                None,
                null_mut(),
                JobFlag::JOB_NOWAIT,
                -1,
                -1,
            );
            owner.with(|jobs| jobs.started(tag, cmd, job, now));
        }
        let status = (*ft).flags.intersects(FormatFlags::FORMAT_STATUS);
        owner.with(|jobs| jobs.output(tag, cmd, status))
    }
}

/// Finds the store that holds `job`: the bridge, or a client's.
///
/// # Safety
/// The clients must be valid.
unsafe fn job_owner(job: JobId) -> Option<JobOwner> {
    if with_format_jobs(|jobs| jobs.has_job(job)) {
        return Some(JobOwner::Global);
    }
    // SAFETY: clients_iter hands out live clients.
    unsafe {
        clients_iter()
            .find(|&c| (*c).jobs.as_ref().is_some_and(|jobs| jobs.has_job(job)))
            .map(|c| JobOwner::Client((*c).id))
    }
}

/// Redraws the status line of the client that owns a job's store.
///
/// # Safety
/// A client owner must be valid.
unsafe fn job_redraw(owner: &JobOwner) {
    if let JobOwner::Client(id) = *owner {
        // SAFETY: client_from_id gives a live client.
        unsafe {
            if let Some(c) = client_from_id(id) {
                server_status_client(c);
            }
        }
    }
}

/// `format_job_update`: keeps the last complete line of output.
///
/// # Safety
/// `job` must be a running job.
pub unsafe fn format_job_update(job: JobId) {
    unsafe {
        let evb = job_get_input(job);
        let mut line = None;
        while let Some(next) = evbuffer_readline(evb) {
            line = Some(next);
        }
        let Some(line) = line else {
            return;
        };
        let Some(owner) = job_owner(job) else {
            return;
        };
        let now = ::libc::time(null_mut());
        if owner.with(|jobs| jobs.update(job, line, now)) {
            job_redraw(&owner);
        }
    }
}

/// `format_job_complete`: keeps the last line, or all the output without a
/// newline.
///
/// # Safety
/// `job` must be a job that just finished.
pub unsafe fn format_job_complete(job: JobId) {
    unsafe {
        let evb = job_get_input(job);
        let out = evbuffer_readline(evb).unwrap_or_else(|| {
            let len = EVBUFFER_LENGTH(evb);
            if len == 0 { Vec::new() } else { std::slice::from_raw_parts(EVBUFFER_DATA(evb), len).to_vec() }
        });
        let Some(owner) = job_owner(job) else {
            return;
        };
        if owner.with(|jobs| jobs.complete(job, out)) {
            job_redraw(&owner);
        }
    }
}

/// `format_tidy_jobs`: forgets the jobs that did not run for an hour.
///
/// # Safety
/// The clients must be valid.
pub unsafe fn format_tidy_jobs() {
    unsafe {
        let now = ::libc::time(null_mut());
        for job in with_format_jobs(|jobs| jobs.tidy(now, false)) {
            job_free(job);
        }
        for c in clients_iter() {
            let stop = match (*c).jobs.as_mut() {
                Some(jobs) => jobs.tidy(now, false),
                None => continue,
            };
            for job in stop {
                job_free(job);
            }
        }
    }
}

/// `format_lost_client`: stops and forgets the jobs of a client.
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn format_lost_client(c: *mut Client) {
    unsafe {
        if let Some(mut jobs) = (*c).jobs.take() {
            for job in jobs.tidy(::libc::time(null_mut()), true) {
                job_free(job);
            }
        }
    }
}

/// `CStr` of a format, for the C-shaped callers.
///
/// # Safety
/// `fmt` must be null or a C string.
pub unsafe fn format_bytes<'a>(fmt: *const u8) -> &'a [u8] {
    if fmt.is_null() {
        return b"";
    }
    // SAFETY: the caller passes a C string.
    unsafe { CStr::from_ptr(fmt.cast()).to_bytes() }
}

/// `v` as a C string, cut at its first NUL if it has one, as the C
/// string `format_expand` returned in C would be.
pub fn format_to_cstring(mut v: Vec<u8>) -> CString {
    if let Some(nul) = v.iter().position(|&b| b == 0) {
        v.truncate(nul);
    }
    CString::new(v).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::portable_strftime_format;

    fn rewrite(fmt: &str) -> String {
        String::from_utf8(portable_strftime_format(fmt.as_bytes(), || b"pm".to_vec())).unwrap()
    }

    #[test]
    fn known_conversions_stay() {
        assert_eq!(rewrite("%H:%M %d-%b-%y %%"), "%H:%M %d-%b-%y %%");
        assert_eq!(rewrite("%-d %_H %0e %EY %Od"), "%-d %_H %0e %EY %Od");
        // An unknown modifier makes the conversion unknown, one only
        // glibc takes is dropped.
        assert_eq!(rewrite("%EA %Ob"), "%%EA %b");
    }

    #[test]
    fn unknown_conversions_are_copied() {
        // What glibc gives for these: the text as it is.
        assert_eq!(rewrite("e|%|:7,3"), "e|%%|:7,3");
        assert_eq!(rewrite("50%"), "50%%");
        assert_eq!(rewrite("%J %_!"), "%%J %%_!");
        // glibc pads an unknown conversion to its width, and uppercases
        // it under ^.
        assert_eq!(rewrite("%5!"), "  %%5!");
        assert_eq!(rewrite("%05!"), "0%%05!");
        assert_eq!(rewrite("%^f"), "%%^F");
    }

    #[test]
    fn glibc_only_conversions() {
        assert_eq!(rewrite("%k %l %-k"), "%_H %_I %-H");
        assert_eq!(rewrite("%I %P"), "%I pm");
    }
}
