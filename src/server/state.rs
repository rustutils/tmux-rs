// Copyright (c) 2024 Patrick Elsen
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

//! The one value that owns the server's clients, sessions, windows and
//! panes.
//!
//! Each thread has one [`Server`], and the server process only uses its
//! main thread. Nothing passes the server around: event callbacks, timers
//! and commands keep ids and reach it through [`server_state`] when they
//! run. A callback can run a command, which runs a hook, which expands a
//! format that looks up a pane, so no caller could keep a `&mut Server`
//! across the calls it makes.
//!
//! A client is in a `RefCell` behind an `Rc`. [`with_client`] borrows one
//! by id to read it for as long as a closure runs, and readers may nest.
//! [`with_client_mut`] borrows one to change it. Any other borrow of the
//! same client inside that closure panics, so the closure works on the
//! client it was given and calls nothing that could look the client up
//! again. Code that calls out keeps the `ClientId` and borrows for each
//! change.
//!
//! A session is kept the same way, with [`with_session`] and
//! [`with_session_mut`], and the same rules. Nothing holds a pointer to
//! a session: the code keeps a `SessionId`, and an id of a session that
//! has been freed finds nothing.
//!
//! A window is kept the same way too, with [`with_window`] and
//! [`with_window_mut`]: the code keeps a `WindowId`. What decides about
//! a window (`window/state.rs` and the layout tree) reaches nothing
//! else, so it runs under [`with_window_mut`] and gives back what is
//! left to do, which is done once the borrow has ended. A window's menu
//! is the one thing still reached round the borrow (`window_menu`).
//!
//! The panes are boxed. A pointer to a pane stays valid until it is
//! removed, and `pane_from_id` still returns such a pointer for the code
//! that is not converted yet.

use std::cell::{RefCell, UnsafeCell};
use std::collections::{BTreeMap, BTreeSet};
use std::mem::ManuallyDrop;
use std::rc::Rc;

use crate::server::client::{Client, ClientFlag, ClientId};
use crate::session::{Session, SessionId, Sessions};
use crate::window::{PaneId, Window, WindowId, WindowPane};

/// The clients, sessions, windows and panes of a server.
///
/// A session, window or pane that has been destroyed stays in its owning
/// map until the last reference to it is dropped. The `live_*` and
/// `sessions_by_name` indexes hold only the ones still in use, as C's
/// trees did.
pub struct Server {
    /// Every client, owned.
    ///
    /// The lifecycle: `server_client_create` adds a client.
    /// `server_client_lost` marks it dead (`live_client_ids` skips it from
    /// then on), ends its files, runs its queue a last time and calls
    /// `server_client_free_when_done`, which removes it in the event
    /// loop's deferred work once its queue and its files are empty. A
    /// command left waiting in a dead client's queue keeps it for good,
    /// as in 3.8. Nothing else holds a client: whatever remembers one
    /// keeps its `ClientId` and finds nothing after the free, so never
    /// keep a `*mut Client` across a turn of the event loop.
    pub clients: BTreeMap<ClientId, Rc<RefCell<Client>>>,
    /// The id the next client gets.
    pub next_client_id: u64,

    /// Every session, owned.
    pub sessions: BTreeMap<SessionId, Rc<RefCell<Session>>>,
    /// The sessions that have not been destroyed, by name.
    pub sessions_by_name: Sessions,
    /// The id the next session gets.
    pub next_session_id: u32,

    /// Every window, owned.
    pub windows: BTreeMap<WindowId, Rc<RefCell<Window>>>,
    /// The windows that have not been destroyed.
    pub live_windows: BTreeSet<WindowId>,
    /// The id the next window gets.
    pub next_window_id: u32,

    /// Every pane, owned.
    pub panes: BTreeMap<PaneId, Rc<RefCell<WindowPane>>>,
    /// The id the next pane gets.
    pub next_pane_id: u32,
}

impl Server {
    const fn new() -> Self {
        Self {
            clients: BTreeMap::new(),
            next_client_id: 1,
            sessions: BTreeMap::new(),
            sessions_by_name: BTreeMap::new(),
            next_session_id: 0,
            windows: BTreeMap::new(),
            live_windows: BTreeSet::new(),
            next_window_id: 0,
            panes: BTreeMap::new(),
            next_pane_id: 0,
        }
    }

    /// Takes the id for a new client.
    pub fn new_client_id(&mut self) -> ClientId {
        let id = self.next_client_id;
        self.next_client_id += 1;
        ClientId(id)
    }

    /// Takes the id for a new session.
    pub fn new_session_id(&mut self) -> u32 {
        let id = self.next_session_id;
        self.next_session_id += 1;
        id
    }

    /// Takes the id for a new window.
    pub fn new_window_id(&mut self) -> u32 {
        let id = self.next_window_id;
        self.next_window_id += 1;
        id
    }

    /// Takes the id for a new pane.
    pub fn new_pane_id(&mut self) -> u32 {
        let id = self.next_pane_id;
        self.next_pane_id += 1;
        id
    }
}

thread_local! {
    /// This thread's server. It is never dropped: dropping the entities
    /// as the thread ends would reach thread locals that are already
    /// gone, and the statics this replaced were never dropped either.
    static SERVER: UnsafeCell<ManuallyDrop<Server>> = const { UnsafeCell::new(ManuallyDrop::new(Server::new())) };
}

/// This thread's server.
///
/// The pointer is valid for as long as the thread runs. Dereferencing it
/// is up to the caller: hold a reference to a field only for a lookup,
/// an insert or a removal, never across a call that could reach the
/// server again.
pub fn server_state() -> *mut Server {
    SERVER.with(|s| s.get().cast())
}

/// Lends this thread's server to `f`, which must reach nothing but the
/// server's maps and counters: no entity in them, and no call that
/// could come back to the server.
fn with_server<R>(f: impl FnOnce(&mut Server) -> R) -> R {
    // SAFETY: the pointer is valid for as long as the thread runs. The
    // reference ends with this call, and the callers, all in this
    // module, pass closures that reach nothing else, so it is the only
    // one.
    f(unsafe { &mut *server_state() })
}

/// The id the next session of this thread's server gets.
pub fn next_session_id() -> u32 {
    with_server(|server| server.next_session_id)
}

/// How many sessions of this thread's server have not been destroyed.
pub fn live_session_count() -> usize {
    live_session_ids().len()
}

/// A handle on the client `id` of this thread's server, if there is one.
fn client_handle(id: ClientId) -> Option<Rc<RefCell<Client>>> {
    with_server(|server| server.clients.get(&id).cloned())
}

/// Runs `f` on the client `id` of this thread's server to read it, or
/// returns `None` if there is no such client. A lost client is still
/// there until nothing waits on it.
///
/// # Panics
/// If the client is being changed: `f` must not be reached from inside
/// [`with_client_mut`] for the same client (see the module rules).
pub fn with_client<R>(id: ClientId, f: impl FnOnce(&Client) -> R) -> Option<R> {
    let client = client_handle(id)?;
    let client = client.borrow();
    Some(f(&client))
}

/// Runs `f` on the client `id` of this thread's server to change it, or
/// returns `None` if there is no such client.
///
/// # Panics
/// If the client is already borrowed: `f` must not reach the same client
/// again (see the module rules).
pub fn with_client_mut<R>(id: ClientId, f: impl FnOnce(&mut Client) -> R) -> Option<R> {
    let client = client_handle(id)?;
    let mut client = client.borrow_mut();
    Some(f(&mut client))
}

/// Runs `f` with the client `id` to read, or with none when `id` is
/// none or the client is gone: for functions that take an optional
/// client.
///
/// # Panics
/// As [`with_client`].
pub fn with_client_opt<R>(id: Option<ClientId>, f: impl FnOnce(Option<&Client>) -> R) -> R {
    match id.and_then(client_handle) {
        Some(client) => f(Some(&client.borrow())),
        None => f(None),
    }
}

/// The first `Some` that `f` gives for a client that is not lost, in
/// the order of [`live_client_ids`]. Each client is borrowed to read
/// while `f` looks at it.
///
/// # Panics
/// If a client is being changed (see the module rules).
pub fn find_client<R>(mut f: impl FnMut(&Client) -> Option<R>) -> Option<R> {
    live_client_ids().into_iter().find_map(|id| with_client(id, &mut f).flatten())
}

/// Whether `f` holds for a client that is not lost.
///
/// # Panics
/// As [`find_client`].
pub fn any_client(mut f: impl FnMut(&Client) -> bool) -> bool {
    find_client(|c| f(c).then_some(())).is_some()
}

/// Runs `f` on every client that is not lost, to read it.
///
/// # Panics
/// As [`find_client`].
pub fn each_client(mut f: impl FnMut(&Client)) {
    for id in live_client_ids() {
        with_client(id, &mut f);
    }
}

/// Runs `f` on every client that is not lost, to change it. `f` must
/// not reach a client again.
///
/// # Panics
/// If a client is borrowed (see the module rules).
pub fn each_client_mut(mut f: impl FnMut(&mut Client)) {
    for id in live_client_ids() {
        with_client_mut(id, &mut f);
    }
}

/// The overlay of client `id`, for the popup code alone.
///
/// A popup lives in its client and is reached while the client is
/// borrowed: drawing it borrows the client to write to its terminal. So
/// this goes round the client's borrow, until the overlays are kept
/// outside the clients as the terminals are.
///
/// # Safety
/// The overlay must not be kept across a call that may close it or
/// free its client, and no other reference to it may be alive.
pub(crate) unsafe fn client_overlay_ptr(id: ClientId) -> Option<*mut Option<crate::overlay::ClientOverlay>> {
    let client = client_handle(id)?;
    // SAFETY: the registry keeps the client alive past this call, and
    // only the field's address is taken.
    Some(unsafe { &raw mut (*client.as_ptr()).overlay })
}

/// A handle on the session `id` of this thread's server, if there is
/// one. A destroyed session is still there until the event loop frees
/// it.
fn session_handle(id: SessionId) -> Option<Rc<RefCell<Session>>> {
    with_server(|server| server.sessions.get(&id).cloned())
}

/// Runs `f` on the session `id` of this thread's server to read it, or
/// returns `None` if there is no such session.
///
/// # Panics
/// If the session is being changed: `f` must not be reached from inside
/// [`with_session_mut`] for the same session (see the module rules).
pub fn with_session<R>(id: SessionId, f: impl FnOnce(&Session) -> R) -> Option<R> {
    let session = session_handle(id)?;
    let session = session.borrow();
    Some(f(&session))
}

/// Runs `f` on the session `id` of this thread's server to change it,
/// or returns `None` if there is no such session.
///
/// # Panics
/// If the session is already borrowed: `f` must not reach the same
/// session again (see the module rules).
pub fn with_session_mut<R>(id: SessionId, f: impl FnOnce(&mut Session) -> R) -> Option<R> {
    let session = session_handle(id)?;
    let mut session = session.borrow_mut();
    Some(f(&mut session))
}

/// Runs `f` on the session `id`, or on none when `id` is none or the
/// session is gone, to read it.
///
/// # Panics
/// As [`with_session`].
pub fn with_session_opt<R>(id: Option<SessionId>, f: impl FnOnce(Option<&Session>) -> R) -> R {
    match id.and_then(session_handle) {
        Some(session) => f(Some(&session.borrow())),
        None => f(None),
    }
}

/// Whether the session `id` is still there (a destroyed session is,
/// until the event loop frees it).
pub fn session_exists(id: SessionId) -> bool {
    session_handle(id).is_some()
}

/// Whether the session `id` has not been destroyed.
pub fn session_is_alive(id: SessionId) -> bool {
    live_session_ids().contains(&id)
}

/// The ids of the sessions that have not been destroyed, in the order
/// of their names. They are collected first, so the caller may make or
/// destroy sessions while it goes over them.
pub fn live_session_ids() -> Vec<SessionId> {
    with_session_names(|names| names.values().copied().collect())
}

/// Lends the index of the sessions that have not been destroyed, by
/// name. `f` must reach nothing but the index.
fn with_session_names<R>(f: impl FnOnce(&mut Sessions) -> R) -> R {
    with_server(|server| f(&mut server.sessions_by_name))
}

/// The session called `name` that has not been destroyed.
pub fn session_by_name(name: &str) -> Option<SessionId> {
    with_session_names(|names| names.get(name).copied())
}

/// Puts session `id` in the index of the live sessions as `name`.
pub(crate) fn session_name_insert(name: String, id: SessionId) {
    with_session_names(|names| names.insert(name, id));
}

/// Takes the session called `name` out of the index of the live
/// sessions, which is what destroys it for every lookup.
pub(crate) fn session_name_remove(name: &str) {
    with_session_names(|names| names.remove(name));
}

/// A handle on the window `id` of this thread's server, if there is one.
/// A destroyed window is still there until its last reference is
/// dropped.
pub(crate) fn window_handle(id: WindowId) -> Option<Rc<RefCell<Window>>> {
    with_server(|server| server.windows.get(&id).cloned())
}

/// Runs `f` on the window `id` of this thread's server to read it, or
/// returns `None` if there is no such window.
///
/// # Panics
/// If the window is being changed: `f` must not be reached from inside
/// [`with_window_mut`] for the same window (see the module rules).
pub fn with_window<R>(id: WindowId, f: impl FnOnce(&Window) -> R) -> Option<R> {
    let window = window_handle(id)?;
    let window = window.borrow();
    Some(f(&window))
}

/// Runs `f` on the window `id` of this thread's server to change it, or
/// returns `None` if there is no such window.
///
/// # Panics
/// If the window is already borrowed: `f` must not reach the same
/// window again (see the module rules).
pub fn with_window_mut<R>(id: WindowId, f: impl FnOnce(&mut Window) -> R) -> Option<R> {
    let window = window_handle(id)?;
    let mut window = window.borrow_mut();
    Some(f(&mut window))
}

/// Runs `f` on the window `id`, or on none when `id` is none or the
/// window is gone, to read it.
///
/// # Panics
/// As [`with_window`].
pub fn with_window_opt<R>(id: Option<WindowId>, f: impl FnOnce(Option<&Window>) -> R) -> R {
    match id.and_then(window_handle) {
        Some(window) => f(Some(&window.borrow())),
        None => f(None),
    }
}

/// Whether the window `id` is still there (a destroyed window is, until
/// its last reference is dropped).
pub fn window_exists(id: WindowId) -> bool {
    window_handle(id).is_some()
}

/// A handle on the pane `id` of this thread's server, if there is one.
/// A pane leaves the server when it is destroyed.
pub(crate) fn pane_handle(id: PaneId) -> Option<Rc<RefCell<WindowPane>>> {
    with_server(|server| server.panes.get(&id).cloned())
}

/// Runs `f` on the pane `id` of this thread's server to read it, or
/// returns `None` if there is no such pane.
///
/// # Panics
/// If the pane is being changed: `f` must not be reached from inside
/// [`with_pane_mut`] for the same pane (see the module rules).
pub fn with_pane<R>(id: PaneId, f: impl FnOnce(&WindowPane) -> R) -> Option<R> {
    let pane = pane_handle(id)?;
    let pane = pane.borrow();
    Some(f(&pane))
}

/// Runs `f` on the pane `id` of this thread's server to change it, or
/// returns `None` if there is no such pane.
///
/// # Panics
/// If the pane is already borrowed: `f` must not reach the same pane
/// again (see the module rules).
pub fn with_pane_mut<R>(id: PaneId, f: impl FnOnce(&mut WindowPane) -> R) -> Option<R> {
    let pane = pane_handle(id)?;
    let mut pane = pane.borrow_mut();
    Some(f(&mut pane))
}

/// Runs `f` on the pane `id`, or on none when `id` is none or the pane
/// is gone, to read it.
///
/// # Panics
/// As [`with_pane`].
pub fn with_pane_opt<R>(id: Option<PaneId>, f: impl FnOnce(Option<&WindowPane>) -> R) -> R {
    match id.and_then(pane_handle) {
        Some(pane) => f(Some(&pane.borrow())),
        None => f(None),
    }
}

/// Whether the pane `id` is there: it has been made and not destroyed.
pub fn pane_exists(id: PaneId) -> bool {
    with_server(|server| server.panes.contains_key(&id))
}

/// The ids of the panes, in order. They are collected first, so the
/// caller may make or destroy panes while it goes over them.
pub fn live_pane_ids() -> Vec<PaneId> {
    with_server(|server| server.panes.keys().copied().collect())
}

/// Puts a new pane in the server and returns its handle.
pub(crate) fn pane_insert(id: PaneId, pane: WindowPane) -> Rc<RefCell<WindowPane>> {
    let pane = Rc::new(RefCell::new(pane));
    with_server(|server| server.panes.insert(id, Rc::clone(&pane)));
    pane
}

/// Takes the pane `id` out of the server, which is what destroys it for
/// every lookup. The pane itself is dropped with its last handle.
pub(crate) fn pane_remove(id: PaneId) -> Option<Rc<RefCell<WindowPane>>> {
    with_server(|server| server.panes.remove(&id))
}

/// Lends the index of the windows that have not been destroyed. `f`
/// must reach nothing but the index.
fn with_live_windows<R>(f: impl FnOnce(&mut BTreeSet<WindowId>) -> R) -> R {
    with_server(|server| f(&mut server.live_windows))
}

/// Whether the window `id` has not been destroyed.
pub fn window_is_alive(id: WindowId) -> bool {
    with_live_windows(|live| live.contains(&id))
}

/// The ids of the windows that have not been destroyed, in order. They
/// are collected first, so the caller may make or destroy windows while
/// it goes over them.
pub fn live_window_ids() -> Vec<WindowId> {
    with_live_windows(|live| live.iter().copied().collect())
}

/// Puts window `id` in the index of the live windows.
pub(crate) fn live_window_insert(id: WindowId) {
    with_live_windows(|live| live.insert(id));
}

/// Takes window `id` out of the index of the live windows, which is
/// what destroys it for every lookup.
pub(crate) fn live_window_remove(id: WindowId) {
    with_live_windows(|live| live.remove(&id));
}

/// The flags of client `id`, none for a client that is gone.
pub fn client_flags(id: ClientId) -> ClientFlag {
    with_client(id, |c| c.flags).unwrap_or(ClientFlag::empty())
}

/// Whether the client `id` is still there (a lost client is, until
/// nothing waits on it).
pub fn client_exists(id: ClientId) -> bool {
    client_handle(id).is_some()
}

/// A name for client `id` in the log: its name, or its id when it has
/// none yet, is gone or is being changed. It never panics, so it may be
/// called while the client is borrowed.
pub fn client_log_name(id: ClientId) -> String {
    let client = client_handle(id);
    match client.as_ref().map(|c| c.try_borrow()) {
        Some(Ok(c)) if !c.name.is_empty() => c.name.clone(),
        _ => format!("client {}", id.0),
    }
}

/// The ids of the clients of this thread's server that are not lost, as
/// C's client list would hold them. They are collected first, so the
/// caller may add or free clients while it goes over them.
///
/// # Panics
/// If a client is being changed (see the module rules).
pub fn live_client_ids() -> Vec<ClientId> {
    // SAFETY: the pointer is valid, and the reference to the map ends
    // with this call, which reaches nothing but the clients' flags.
    let clients = unsafe { &(*server_state()).clients };
    clients
        .iter()
        .filter(|(_, c)| !c.borrow().flags.intersects(ClientFlag::DEAD))
        .map(|(&id, _)| id)
        .collect()
}
