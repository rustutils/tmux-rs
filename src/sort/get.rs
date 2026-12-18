// Copyright (c) 2026 Dane Jensen <dhcjensen@gmail.com>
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
//! Sorted lists of entities (the `sort_get_*` functions of sort.c).
//!
//! Each function collects items from the registries in the order C walks
//! them, builds the [`crate::sort`] key for each, and sorts. The keys are
//! the only place entity fields are read for sorting, so the comparators
//! in sort.rs stay safe and testable.

use crate::keys::bindings::{KeyBinding, key_bindings_list, key_bindings_table_names};
use crate::keys::codes::KEYC_MASK_MODIFIERS;
use crate::links::Winlink;
use crate::paste::PasteBuffer;
use crate::server::client::{CLIENT_UNATTACHEDFLAGS, Client, ClientFlag};
use crate::server::clients_iter;
use crate::session::{Session, sessions_iter};
use crate::sort::{
    BufferKey, ClientKey, KeyBindingKey, PaneKey, SessionKey, SortCriteria, WinlinkKey, sort_by,
    would_window_tree_swap,
};
use crate::window::{PaneId, Window, WindowPane, window_panes, winlink_window};

/// Paste buffers, given newest first, sorted by `criteria`.
pub fn sort_buffers(buffers: Vec<PasteBuffer>, criteria: &SortCriteria) -> Vec<PasteBuffer> {
    let mut l: Vec<(BufferKey, PasteBuffer)> = buffers
        .into_iter()
        .map(|pb| {
            let key = BufferKey {
                name: pb.name().to_string(),
                order: pb.order(),
                size: pb.data().len(),
            };
            (key, pb)
        })
        .collect();
    sort_by(&mut l, criteria, |(key, _)| key);
    l.into_iter().map(|(_, pb)| pb).collect()
}

/// Attached clients, in the order they connected unless sorted otherwise.
/// Clients that are exiting, suspended or not attached are left out.
///
/// # Safety
/// The client registry must hold valid clients.
pub unsafe fn sort_get_clients(criteria: &SortCriteria) -> Vec<*mut Client> {
    unsafe {
        let mut l: Vec<(ClientKey, *mut Client)> = clients_iter()
            .filter(|&c| {
                !(*c).flags.intersects(CLIENT_UNATTACHEDFLAGS)
                    && (*c).flags.contains(ClientFlag::ATTACHED)
            })
            .map(|c| {
                let key = ClientKey {
                    name: (*c).name.clone(),
                    sx: (*c).tty_size().sx,
                    sy: (*c).tty_size().sy,
                    creation: (*c).creation_time,
                    activity: (*c).activity_time,
                };
                (key, c)
            })
            .collect();
        sort_by(&mut l, criteria, |(key, _)| key);
        l.into_iter().map(|(_, c)| c).collect()
    }
}

/// The sort key of a session.
///
/// # Safety
/// `s` must be a valid session.
unsafe fn session_key(s: *mut Session) -> SessionKey {
    unsafe {
        SessionKey {
            id: (*s).id,
            name: (*s).name.to_string(),
            creation: (*s).creation_time,
            activity: (*s).activity_time,
        }
    }
}

/// Sessions, by name unless sorted otherwise.
///
/// # Safety
/// The session registry must hold valid sessions.
pub unsafe fn sort_get_sessions(criteria: &SortCriteria) -> Vec<*mut Session> {
    unsafe {
        let mut l: Vec<(SessionKey, *mut Session)> =
            sessions_iter().map(|s| (session_key(s), s)).collect();
        sort_by(&mut l, criteria, |(key, _)| key);
        l.into_iter().map(|(_, s)| s).collect()
    }
}

/// The panes of a window, in layout order unless sorted otherwise.
///
/// # Safety
/// `w` must be a valid window whose panes are valid.
pub unsafe fn sort_get_panes_window(w: *mut Window, criteria: &SortCriteria) -> Vec<*mut WindowPane> {
    unsafe {
        let mut l: Vec<(PaneKey, *mut WindowPane)> = window_panes(w)
            .zip(0u32..)
            .map(|(wp, index)| {
                let key = PaneKey {
                    id: (*wp).id,
                    active_point: (*wp).active_point,
                    size: u64::from((*wp).sx) * u64::from((*wp).sy),
                    index,
                    // Floating panes by their place in the stack, tiled
                    // ones under all of them (`window_pane_zindex`).
                    z: (*w).state.zindex(PaneId((*wp).id)).unwrap_or(0),
                    title: (*(*wp).active_screen()).title.to_string_lossy().into_owned(),
                };
                (key, wp)
            })
            .collect();
        sort_by(&mut l, criteria, |(key, _)| key);
        l.into_iter().map(|(_, wp)| wp).collect()
    }
}

/// The sort key of a winlink. None if its window is gone.
///
/// # Safety
/// The winlink's window must be valid or gone.
unsafe fn winlink_key(wl: Winlink) -> Option<WinlinkKey> {
    unsafe {
        let w = winlink_window(wl);
        if w.is_null() {
            return None;
        }
        Some(WinlinkKey {
            idx: wl.idx,
            name: (*w).name.clone().unwrap_or_default(),
            creation: (*w).creation_time,
            activity: (*w).activity_time,
            size: u64::from((*w).state.sx) * u64::from((*w).state.sy),
        })
    }
}

/// Whether the tree mode should refuse to swap the windows of two
/// winlinks: when the criteria sort by something other than index and
/// put them in an order, swapping their indexes would not move them in
/// the tree (`sort_would_window_tree_swap`). A winlink whose window is
/// gone refuses too.
///
/// # Safety
/// The winlinks' windows must be valid or gone.
pub unsafe fn sort_would_window_tree_swap(criteria: &SortCriteria, a: Winlink, b: Winlink) -> bool {
    unsafe {
        let (Some(ka), Some(kb)) = (winlink_key(a), winlink_key(b)) else {
            return true;
        };
        would_window_tree_swap(criteria, &ka, &kb)
    }
}

/// Collects the keys of winlinks and sorts them.
///
/// # Safety
/// The windows of the winlinks must be valid or gone.
unsafe fn sort_winlinks(
    winlinks: impl Iterator<Item = Winlink>,
    criteria: &SortCriteria,
) -> Vec<Winlink> {
    unsafe {
        let mut l: Vec<(WinlinkKey, Winlink)> = winlinks
            .filter_map(|wl| Some((winlink_key(wl)?, wl)))
            .collect();
        sort_by(&mut l, criteria, |(key, _)| key);
        l.into_iter().map(|(_, wl)| wl).collect()
    }
}

/// The winlinks of every session, sessions by name and windows by index
/// unless sorted otherwise.
///
/// # Safety
/// The session registry must hold valid sessions.
pub unsafe fn sort_get_winlinks(criteria: &SortCriteria) -> Vec<Winlink> {
    unsafe {
        let all: Vec<Winlink> = sessions_iter().flat_map(|s| (*s).windows()).collect();
        sort_winlinks(all.into_iter(), criteria)
    }
}

/// The winlinks of one session, by index unless sorted otherwise.
///
/// # Safety
/// `s` must be a valid session.
pub unsafe fn sort_get_winlinks_session(s: *mut Session, criteria: &SortCriteria) -> Vec<Winlink> {
    unsafe {
        let all = (*s).windows();
        sort_winlinks(all.into_iter(), criteria)
    }
}

/// A key binding and the name of the table it is in.
#[derive(Clone)]
pub struct TableBinding {
    /// The name of the key table.
    pub table: Vec<u8>,
    /// A copy of the binding.
    pub bd: KeyBinding,
}

/// Collects the bindings of the tables called `tables` and sorts them.
fn sort_bindings(tables: Vec<Vec<u8>>, criteria: &SortCriteria) -> Vec<TableBinding> {
    let mut l: Vec<(KeyBindingKey, TableBinding)> = Vec::new();
    for table in tables {
        for bd in key_bindings_list(&table) {
            let key = KeyBindingKey {
                table: table.clone(),
                key: bd.key,
                modifiers: bd.key & KEYC_MASK_MODIFIERS,
            };
            l.push((
                key,
                TableBinding {
                    table: table.clone(),
                    bd,
                },
            ));
        }
    }
    sort_by(&mut l, criteria, |(key, _)| key);
    l.into_iter().map(|(_, tb)| tb).collect()
}

/// The bindings of every table, tables by name and bindings by key unless
/// sorted otherwise.
pub fn sort_get_key_bindings(criteria: &SortCriteria) -> Vec<TableBinding> {
    sort_bindings(key_bindings_table_names(), criteria)
}

/// The bindings of the table called `table`, by key unless sorted
/// otherwise.
pub fn sort_get_key_bindings_table(table: &[u8], criteria: &SortCriteria) -> Vec<TableBinding> {
    sort_bindings(vec![table.to_vec()], criteria)
}
