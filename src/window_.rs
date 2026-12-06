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
use crate::options_::option_id;
use crate::compat::HOST_NAME_MAX;
use crate::libc::{
    FIONREAD, FNM_CASEFOLD, TIOCSWINSZ, close, fnmatch, free, gethostname, ioctl,
    isspace, memset, regcomp, regex_t, regexec, regfree, winsize,
};
#[cfg(feature = "utempter")]
use crate::utempter::utempter_remove_record;
use crate::*;
use crate::global::with_links;
use crate::options_::{options_create, options_free, options_get_number___, options_get_number_id};

/// Default pixel cell sizes.
pub const DEFAULT_XPIXEL: u32 = 16;
pub const DEFAULT_YPIXEL: u32 = 32;

pub static mut WINDOWS: windows = BTreeMap::new();

/// Central registry owning all window allocations. `Box<window>` provides a
/// stable heap address, so `*mut window` pointers derived from it remain valid
/// for the lifetime of the registry entry.
pub static mut WINDOW_REGISTRY: BTreeMap<WindowId, Box<window>> = BTreeMap::new();

pub static NEXT_WINDOW_ID: AtomicU32 = AtomicU32::new(0);

pub static mut ALL_WINDOW_PANES: window_pane_tree = BTreeMap::new();

/// Central registry owning all `window_pane` allocations. `Box<window_pane>`
/// provides a stable heap address, so `*mut window_pane` pointers derived
/// from it remain valid for the lifetime of the registry entry.
pub static mut PANE_REGISTRY: BTreeMap<PaneId, Box<window_pane>> = BTreeMap::new();

pub static NEXT_WINDOW_PANE_ID: AtomicU32 = AtomicU32::new(0);

/// Iterate over all **alive** panes as `*mut window_pane` pointers.
///
/// Uses `ALL_WINDOW_PANES` (alive set), not `PANE_REGISTRY`, because
/// destroyed panes remain in the registry until reclaimed.
#[expect(dead_code, reason = "not used yet")]
#[inline]
pub unsafe fn panes_iter() -> impl Iterator<Item = *mut window_pane> {
    unsafe {
        (*(&raw mut ALL_WINDOW_PANES))
            .values()
            .copied()
            .collect::<Vec<_>>()
            .into_iter()
    }
}

/// Look up a `window_pane` by ID in the global registry.
///
/// Returns the registry-stable raw pointer, or `None` if no allocation exists
/// for that ID. Note: the returned pointer may refer to a destroyed pane that
/// hasn't yet been reclaimed. Use `ALL_WINDOW_PANES` lookup if you need an
/// *alive* pane.
pub unsafe fn pane_from_id(id: PaneId) -> Option<*mut window_pane> {
    unsafe {
        (*(&raw mut PANE_REGISTRY))
            .get_mut(&id)
            .map(|b| &mut **b as *mut window_pane)
    }
}

/// Look up a pane by ID and return a shared reference, suitable for
/// read-only access. See `client_ref` for the rationale and aliasing
/// caveats. The same convention applies.
#[expect(dead_code, reason = "Phase 2.4 hook; used opportunistically going forward")]
pub unsafe fn pane_ref(id: PaneId) -> Option<&'static window_pane> {
    unsafe {
        (*(&raw const PANE_REGISTRY))
            .get(&id)
            .map(|b| &**b as &window_pane)
    }
}

/// Iterate over all **alive** windows as `*mut window` pointers.
///
/// Uses the `WINDOWS` id index (not `WINDOW_REGISTRY`), because destroyed
/// windows remain in the registry until their reference count drains.
/// Callers expect to only see live, usable windows.
#[inline]
pub unsafe fn windows_iter() -> impl Iterator<Item = *mut window> {
    unsafe {
        (*(&raw mut WINDOWS))
            .values()
            .copied()
            .collect::<Vec<_>>()
            .into_iter()
    }
}

/// Look up a window by ID in the global registry.
///
/// Returns the registry-stable raw pointer, or `None` if no allocation exists
/// for that ID. Note: the returned pointer may refer to a destroyed window
/// whose reference count has not yet drained. Use `WINDOWS` lookup if you
/// need an *alive* window.
pub unsafe fn window_from_id(id: WindowId) -> Option<*mut window> {
    unsafe {
        (*(&raw mut WINDOW_REGISTRY))
            .get_mut(&id)
            .map(|b| &mut **b as *mut window)
    }
}

/// Look up a window by ID and return a shared reference, suitable for
/// read-only access. See `client_ref` for the rationale and aliasing
/// caveats. The same convention applies.
#[expect(dead_code, reason = "Phase 2.4 hook; used opportunistically going forward")]
pub unsafe fn window_ref(id: WindowId) -> Option<&'static window> {
    unsafe {
        (*(&raw const WINDOW_REGISTRY))
            .get(&id)
            .map(|b| &**b as &window)
    }
}

#[derive(Copy, Clone)]
pub struct window_pane_input_data {
    /// The waiting item, continued when the input ends.
    item: ItemId,
    wp: u32,
    file: *mut client_file,
}

impl window {
    /// The window's winlinks, in the order they were linked.
    pub fn winlinks(&self) -> Vec<Winlink> {
        let wid = WindowId(self.id);
        with_links(|l| l.window_links(wid))
    }
}

/// Whether a window is linked more than once, in any sessions or groups
/// (#{`window_linked`}).
pub fn window_linked_anywhere(w: WindowId) -> bool {
    with_links(|l| l.is_linked_anywhere(w))
}

/// The number of sessions a window is in, counting a group once
/// (#{`window_linked_sessions`}).
pub fn window_linked_sessions(w: WindowId) -> u32 {
    with_links(|l| l.linked_sessions(w))
}

/// The winlink with this ID, which must exist (where C would follow its
/// pointer).
///
/// # Panics
/// If the ID is None or its winlink is gone.
#[track_caller]
pub fn winlink_of(id: Option<WinlinkId>) -> Winlink {
    winlink_get(id.expect("no winlink")).expect("winlink is gone")
}

/// The winlink with this ID, if it still exists.
pub fn winlink_get(id: WinlinkId) -> Option<Winlink> {
    with_links(|l| l.get(id))
}

/// The first winlink of a window in a session, by index.
pub fn winlink_find_by_window(s: SessionId, w: WindowId) -> Option<Winlink> {
    with_links(|l| l.find_by_window(s, w))
}

/// The winlink at an index in a session.
pub fn winlink_find_by_index(s: SessionId, idx: i32) -> Option<Winlink> {
    if idx < 0 {
        fatalx("bad index");
    }
    with_links(|l| l.find_by_index(s, idx))
}

/// The first winlink of the window with this ID in a session.
pub fn winlink_find_by_window_id(s: SessionId, id: u32) -> Option<Winlink> {
    winlink_find_by_window(s, WindowId(id))
}

/// The number of winlinks in a session.
pub fn winlink_count(s: SessionId) -> u32 {
    with_links(|l| l.count(s))
}

/// Something that names a winlink: a copy, or an ID of one that must
/// exist (as C follows its pointer).
pub trait WinlinkRef {
    /// The winlink.
    ///
    /// # Panics
    /// For an ID whose winlink is gone.
    fn winlink(self) -> Winlink;
}

impl WinlinkRef for Winlink {
    fn winlink(self) -> Winlink {
        self
    }
}

impl WinlinkRef for WinlinkId {
    #[track_caller]
    fn winlink(self) -> Winlink {
        winlink_of(Some(self))
    }
}

impl WinlinkRef for Option<WinlinkId> {
    #[track_caller]
    fn winlink(self) -> Winlink {
        winlink_of(self)
    }
}

/// The window of a winlink, or null if the window is gone.
#[inline]
#[track_caller]
pub unsafe fn winlink_window(wl: impl WinlinkRef) -> *mut window {
    unsafe { window_from_id(wl.winlink().window).unwrap_or(null_mut()) }
}

/// Resolve a `window_pane`'s owner window through the registry.
///
/// Returns null if the pane has no owner (None) or the owner's allocation
/// has been reclaimed. Most callers can assume non-null since panes are
/// always created against a window.
#[inline]
pub unsafe fn window_pane_window(wp: *mut window_pane) -> *mut window {
    unsafe {
        (*wp).window
            .and_then(|id| window_from_id(id))
            .unwrap_or(null_mut())
    }
}

/// Set a `window_pane`'s owner window field from a `*mut window` (possibly null).
#[inline]
pub unsafe fn window_pane_set_window(wp: *mut window_pane, w: *mut window) {
    unsafe {
        (*wp).window = if w.is_null() { None } else { Some(WindowId((*w).id)) };
    }
}

/// Resolve a window's active pane through the registry.
///
/// Returns null if the window has no active pane (None) or the pane's
/// allocation has been reclaimed.
#[inline]
pub unsafe fn window_active_pane(w: *mut window) -> *mut window_pane {
    unsafe {
        (*w).active
            .and_then(|id| pane_from_id(id))
            .unwrap_or(null_mut())
    }
}

/// Set a window's active pane field from a `*mut window_pane` (possibly null).
#[inline]
pub unsafe fn window_set_active_pane_field(w: *mut window, wp: *mut window_pane) {
    unsafe {
        (*w).active = if wp.is_null() { None } else { Some(PaneId((*wp).id)) };
    }
}

/// Convert a `*mut window_pane` (possibly null) to `Option<PaneId>`.
#[inline]
pub unsafe fn pane_id_from_ptr(wp: *mut window_pane) -> Option<PaneId> {
    unsafe {
        if wp.is_null() { None } else { Some(PaneId((*wp).id)) }
    }
}

/// Resolve `Option<PaneId>` to a `*mut window_pane`, returning null if None or
/// the allocation has been reclaimed.
#[inline]
pub unsafe fn pane_ptr_from_id(id: Option<PaneId>) -> *mut window_pane {
    unsafe { id.and_then(|i| pane_from_id(i)).unwrap_or(null_mut()) }
}

/// Read the pane's `layout_cell` field as a raw pointer.
///
/// Resolves the pane's stored `LayoutCellId` through its current
/// window's [`LayoutArena`]. Returns null if the pane has no layout
/// cell, the pane's window has been reclaimed, or the id no longer
/// resolves to a live arena slot.
pub unsafe fn pane_layout_cell(wp: *mut window_pane) -> *mut layout_cell {
    unsafe {
        let Some(id) = (*wp).layout_cell else {
            return null_mut();
        };
        let w = window_pane_window(wp);
        if w.is_null() {
            return null_mut();
        }
        (*w).layout.get_ptr(id)
    }
}

/// Write the pane's `layout_cell` field from a raw pointer.
///
/// Stores `lc`'s arena-issued id. The cell **must** live in the pane's
/// current window's arena. `cmd_swap_pane` reorders its assignments
/// to satisfy this invariant for cross-window swaps. If `lc` is null,
/// the field is cleared.
pub unsafe fn pane_set_layout_cell(wp: *mut window_pane, lc: *mut layout_cell) {
    unsafe {
        if lc.is_null() {
            (*wp).layout_cell = None;
            return;
        }
        let w = window_pane_window(wp);
        if w.is_null() {
            (*wp).layout_cell = None;
            return;
        }
        (*wp).layout_cell = (*w).layout.id_of_ptr(lc);
        debug_assert!(
            (*wp).layout_cell.is_some(),
            "pane_set_layout_cell: pointer not found in pane's window arena",
        );
    }
}

/// Read a window's layout root as a raw pointer.
///
/// Resolves the arena's `root: Option<LayoutCellId>` slot through
/// `LayoutArena::get_ptr`. Returns null if there is no root or the
/// id no longer resolves to a live arena slot.
pub unsafe fn window_layout_root(w: *mut window) -> *mut layout_cell {
    unsafe {
        match (*w).layout.root() {
            Some(id) => (*w).layout.get_ptr(id),
            None => null_mut(),
        }
    }
}

/// Write a window's layout root from a raw pointer.
///
/// Stores the arena id of `lc` in the window's `LayoutArena::root`
/// slot. The cell **must** live in this window's arena. If `lc` is
/// null, the slot is cleared.
pub unsafe fn window_set_layout_root(w: *mut window, lc: *mut layout_cell) {
    unsafe {
        if lc.is_null() {
            (*w).layout.set_root(None);
            return;
        }
        let id = (*w).layout.id_of_ptr(lc);
        debug_assert!(
            id.is_some(),
            "window_set_layout_root: pointer not found in this window's arena",
        );
        (*w).layout.set_root(id);
    }
}

/// Read a window's saved layout root (zoom-save slot) as a raw pointer.
pub unsafe fn window_saved_layout_root(w: *mut window) -> *mut layout_cell {
    unsafe {
        match (*w).layout.saved_root() {
            Some(id) => (*w).layout.get_ptr(id),
            None => null_mut(),
        }
    }
}

/// Write a window's saved layout root from a raw pointer.
pub unsafe fn window_set_saved_layout_root(w: *mut window, lc: *mut layout_cell) {
    unsafe {
        if lc.is_null() {
            (*w).layout.set_saved_root(None);
            return;
        }
        let id = (*w).layout.id_of_ptr(lc);
        debug_assert!(
            id.is_some(),
            "window_set_saved_layout_root: pointer not found in this window's arena",
        );
        (*w).layout.set_saved_root(id);
    }
}

/// Where pane `wp`'s status line is (`window_pane_get_pane_status`):
/// its window's, or none for a zoomed pane whose mode hides it
/// (panes-mode, `HIDE_PANE_STATUS`). Floating panes are not ported.
///
/// # Safety
/// `wp` must be a valid pane of a valid window.
pub unsafe fn window_pane_get_pane_status(wp: *mut window_pane) -> pane_status {
    unsafe {
        if let Some(&wme) = (*wp).modes.first()
            && (*(*wme).mode).flags.intersects(window_mode_flags::HIDE_PANE_STATUS)
            && (*wp).flags.intersects(window_pane_flags::PANE_ZOOMED)
        {
            return pane_status::PANE_STATUS_OFF;
        }
        window_get_pane_status(&*window_pane_window(wp))
    }
}

/// Where the status lines of the panes window `w` shows are, for code
/// that asks once for the window: as [`window_pane_get_pane_status`],
/// because a zoomed window shows only its active pane, which is the
/// only pane that can have `PANE_ZOOMED`.
///
/// # Safety
/// `w` must be a valid window.
pub unsafe fn window_shown_pane_status(w: *mut window) -> pane_status {
    unsafe {
        if (*w).flags.intersects(window_flag::ZOOMED)
            && let Some(wp) = (*w).active.and_then(|id| pane_from_id(id))
        {
            return window_pane_get_pane_status(wp);
        }
        window_get_pane_status(&*w)
    }
}

/// Where window `w`'s pane status lines are (`window_get_pane_status`):
/// its pane-border-status. 3.8's floating variants count as off there,
/// floating panes are not ported.
pub fn window_get_pane_status(w: &window) -> pane_status {
    // SAFETY: a window's options are allocated with it.
    let status: i32 = unsafe { options_get_number___(&*w.options, "pane-border-status") };
    pane_status::try_from(status).unwrap_or(pane_status::PANE_STATUS_OFF)
}

/// Read the pane's `saved_layout_cell` field as a raw pointer.
///
/// Mirrors [`pane_layout_cell`] for the zoom-save slot. Resolves the
/// stored id through the pane's current window's arena.
pub unsafe fn pane_saved_layout_cell(wp: *mut window_pane) -> *mut layout_cell {
    unsafe {
        let Some(id) = (*wp).saved_layout_cell else {
            return null_mut();
        };
        let w = window_pane_window(wp);
        if w.is_null() {
            return null_mut();
        }
        (*w).layout.get_ptr(id)
    }
}

/// Write the pane's `saved_layout_cell` field from a raw pointer.
///
/// Mirrors [`pane_set_layout_cell`]. The cell must live in the pane's
/// current window's arena. (For the zoom-save slot this is trivially
/// true since both saved and live cells inhabit the same per-window
/// arena.)
pub unsafe fn pane_set_saved_layout_cell(wp: *mut window_pane, lc: *mut layout_cell) {
    unsafe {
        if lc.is_null() {
            (*wp).saved_layout_cell = None;
            return;
        }
        let w = window_pane_window(wp);
        if w.is_null() {
            (*wp).saved_layout_cell = None;
            return;
        }
        (*wp).saved_layout_cell = (*w).layout.id_of_ptr(lc);
        debug_assert!(
            (*wp).saved_layout_cell.is_some(),
            "pane_set_saved_layout_cell: pointer not found in pane's window arena",
        );
    }
}

/// The index `winlink_add` would use for `idx` in a session (a negative one
/// asks for the first free one from -idx - 1 on), None if it is taken.
pub fn winlink_free_index(s: SessionId, idx: i32) -> Option<i32> {
    with_links(|l| l.free_index(s, idx))
}

/// Links a window into a session (`winlink_add` and `winlink_set_window`),
/// taking a window reference. None if the index is taken. The caller fires
/// window-linked.
pub unsafe fn winlink_add(s: SessionId, idx: i32, w: *mut window) -> Option<Winlink> {
    unsafe {
        let wid = WindowId((*w).id);
        let wl = with_links(|l| l.add(s, idx, wid))?;
        window_add_ref(w, c!("winlink_set_window"));
        Some(wl)
    }
}

/// Removes a winlink and drops its window reference (`winlink_remove`).
/// The caller fires window-unlinked first if it should.
pub unsafe fn winlink_remove(wl: WinlinkId) {
    unsafe {
        let Some(wl) = with_links(|l| l.remove(wl)) else {
            return;
        };
        let w = winlink_window(wl);
        if !w.is_null() {
            window_remove_ref(w, c!("winlink_remove"));
        }
    }
}

/// n winlinks on, wrapping round.
pub fn winlink_next_by_number(wl: WinlinkId, n: i32) -> Option<Winlink> {
    with_links(|l| l.next_by_number(wl, n.max(0) as u32))
}

/// n winlinks back, wrapping round.
pub fn winlink_previous_by_number(wl: WinlinkId, n: i32) -> Option<Winlink> {
    with_links(|l| l.previous_by_number(wl, n.max(0) as u32))
}

/// Swaps the windows of two winlinks (swap-window).
pub fn winlink_swap_windows(a: WinlinkId, b: WinlinkId) {
    with_links(|l| l.swap_windows(a, b));
}

/// Sets flags on a winlink.
pub fn winlink_add_flags(wl: WinlinkId, flags: winlink_flags) {
    with_links(|l| l.add_flags(wl, flags));
}

/// Clears flags on a winlink.
pub fn winlink_remove_flags(wl: WinlinkId, flags: winlink_flags) {
    with_links(|l| l.clear_flags(wl, flags));
}

pub unsafe fn window_find_by_id_str(s: &str) -> *mut window {
    unsafe {
        if !s.starts_with('@') {
            return null_mut();
        }

        let Ok(id) = strtonum_(&s[1..], 0, u32::MAX) else {
            return null_mut();
        };

        window_find_by_id(id)
    }
}

pub unsafe fn window_find_by_id(id: u32) -> *mut window {
    unsafe {
        (*(&raw mut WINDOWS))
            .get(&id)
            .copied()
            .unwrap_or(null_mut())
    }
}

pub unsafe fn window_update_activity(w: NonNull<window>) {
    unsafe {
        (*w.as_ptr()).activity_time = Timestamp::now();
        alerts_queue(w, window_flag::ACTIVITY);
    }
}

/// The pane `id` of a window's pane list, null for None. A window holds
/// only panes that exist, so a missing one is a bug and panics.
pub unsafe fn window_pane_ptr(id: Option<PaneId>) -> *mut window_pane {
    let Some(id) = id else { return null_mut() };
    match unsafe { pane_from_id(id) } {
        Some(wp) => wp,
        None => panic!("%{} is in a window but gone", id.0),
    }
}

/// The panes of `w` in order. The IDs are copied first, so the caller
/// may change the list while it walks it (C's `TAILQ_FOREACH_SAFE`). A
/// pane taken out of the window before the walk reaches it is still
/// yielded, so a caller that removes other panes than the current one
/// must check each pane again.
pub unsafe fn window_panes(w: *const window) -> impl Iterator<Item = *mut window_pane> {
    unsafe { (*w).panes.ids().to_vec().into_iter().map(|id| window_pane_ptr(Some(id))) }
}

/// Get the next pane in the window's pane list, or null if this is the last.
pub unsafe fn window_pane_next_in_list(wp: *mut window_pane) -> *mut window_pane {
    unsafe {
        let w = window_pane_window(wp);
        window_pane_ptr((*w).panes.next(PaneId((*wp).id)))
    }
}

/// Get the previous pane in the window's pane list, or null if this is the first.
pub unsafe fn window_pane_prev_in_list(wp: *mut window_pane) -> *mut window_pane {
    unsafe {
        let w = window_pane_window(wp);
        window_pane_ptr((*w).panes.prev(PaneId((*wp).id)))
    }
}

/// Create a new window.
///
/// Allocates the window in `WINDOW_REGISTRY`. The `Box` in the registry
/// provides a stable heap address, so the returned `*mut window` is valid
/// for the lifetime of the registry entry.
pub unsafe fn window_create(sx: u32, sy: u32, mut xpixel: u32, mut ypixel: u32) -> *mut window {
    if xpixel == 0 {
        xpixel = DEFAULT_XPIXEL;
    }
    if ypixel == 0 {
        ypixel = DEFAULT_YPIXEL;
    }
    unsafe {
        let mut boxed: Box<window> = Box::new(MaybeUninit::<window>::zeroed().assume_init_read());
        let w: *mut window = &mut *boxed;

        // xcalloc'd zero bytes are NOT a guaranteed-valid `Option<String>::None`.
        // Write None explicitly so reads of `name` don't observe a "zeroed Some".
        std::ptr::write(&raw mut (*w).name, Some(String::new()));
        std::ptr::write(&raw mut (*w).name_event, None);
        std::ptr::write(&raw mut (*w).alerts_timer, None);
        std::ptr::write(&raw mut (*w).offset_timer, None);
        std::ptr::write(&raw mut (*w).menu, None);
        (*w).flags = window_flag::empty();

        std::ptr::write(&raw mut (*w).panes, PaneList::default());
        (*w).active = None;

        (*w).lastlayout = -1;
        // xcalloc'd zero bytes are not a valid LayoutArena (the inner Vec
        // would be UB on first use). Initialize explicitly. The Box drop
        // in `window_destroy` will run LayoutArena's Drop, so no manual
        // teardown is needed. The arena's `root` and `saved_root` slots
        // start as None, which is the new home of the former `layout_root`
        // / `saved_layout_root` raw-pointer fields.
        std::ptr::write(&raw mut (*w).layout, LayoutArena::new());

        (*w).sx = sx;
        (*w).sy = sy;
        (*w).manual_sx = sx;
        (*w).manual_sy = sy;
        (*w).xpixel = xpixel;
        (*w).ypixel = ypixel;

        (*w).options = options_create(GLOBAL_W_OPTIONS);

        (*w).references = 0;

        (*w).id = NEXT_WINDOW_ID.fetch_add(1, atomic::Ordering::Relaxed);
        let id = WindowId((*w).id);

        // Insert into the registry (owns the Box) and the alive set.
        let entry = (*(&raw mut WINDOW_REGISTRY)).entry(id).or_insert(boxed);
        let w_stable: *mut window = &mut **entry;
        (*(&raw mut WINDOWS)).insert((*w_stable).id, w_stable);

        window_set_fill_cells(w_stable);
        (*w_stable).creation_time = Timestamp::now();
        window_update_activity(NonNull::new_unchecked(w_stable));

        log_debug!(
            "{}: @{} create {}x{} ({}x{})",
            "window_create",
            (*w_stable).id,
            sx,
            sy,
            (*w_stable).xpixel,
            (*w_stable).ypixel,
        );
        w_stable
    }
}

/// Free a window after its reference count drains.
///
/// Removes the window from `WINDOW_REGISTRY`, which drops the `Box<window>`
/// and reclaims the allocation. Field cleanup that the old `free()` path did
/// (panes, layout, options, events) is performed first while the box is still
/// in the registry.
unsafe fn window_destroy(w: *mut window) {
    unsafe {
        log_debug!(
            "window @{} destroyed ({} references)",
            (*w).id,
            (*w).references
        );

        window_unzoom(w, 0);
        (*(&raw mut WINDOWS)).remove(&(*w).id);

        if !window_layout_root(w).is_null() {
            layout_free_cell(w, window_layout_root(w));
        }
        if !window_saved_layout_root(w).is_null() {
            layout_free_cell(w, window_saved_layout_root(w));
        }
        (*w).old_layout = None;

        menu_destroy(w);
        window_destroy_panes(w);

        // Drop timer handles to deregister from event loop.
        // (Also dropped automatically by Box drop below, but explicit is clearer.)
        (*w).name_event = None;
        (*w).alerts_timer = None;
        (*w).offset_timer = None;

        options_free((*w).options);

        // `name` is `Option<String>` and is dropped automatically by `Box`'s drop
        // when we remove the entry from `WINDOW_REGISTRY` below. Don't manually
        // drop it here because that would double-free.

        // Drop the Box from the registry. This deallocates the window.
        let _ = (*(&raw mut WINDOW_REGISTRY)).remove(&WindowId((*w).id));
    }
}

/// Whether an exited pane can be cleaned up: its process has exited and
/// everything it wrote has been read and piped. Output still waiting on
/// the pty must be read first, or the end of it is lost (upstream
/// 9e3653a6, which checks every pane, not only piped ones).
pub unsafe fn window_pane_destroy_ready(wp: &window_pane) -> bool {
    let mut n = 0;
    unsafe {
        if wp.pipe_fd != -1 && !wp.pipe_output.is_empty() {
            return false;
        }
        // What the program wrote last may still be on its way through
        // the kernel to our end of the pty, and FIONREAD does not count
        // it then. A poll makes the kernel deliver it first (as a read
        // does), so ask that way before trusting the count. On macOS a
        // pty whose other end has closed stays readable for good (the
        // read gives EOF), so with POLLHUP only the count says whether
        // data is left.
        let mut pfd = libc::pollfd {
            fd: wp.fd,
            events: libc::POLLIN,
            revents: 0,
        };
        if libc::poll(&raw mut pfd, 1, 0) > 0
            && (pfd.revents & libc::POLLIN) != 0
            && (pfd.revents & libc::POLLHUP) == 0
        {
            return false;
        }
        if ioctl(wp.fd, FIONREAD, &raw mut n) != -1 && n > 0 {
            return false;
        }

        if !wp.flags.intersects(window_pane_flags::PANE_EXITED) {
            return false;
        }
    }

    true
}

pub unsafe fn window_add_ref(w: *mut window, from: *const u8) {
    unsafe {
        (*w).references += 1;
        log_debug!(
            "{}: @{} {}, now {}",
            "window_add_ref",
            (*w).id,
            _s(from),
            (*w).references,
        );
    }
}

pub unsafe fn window_remove_ref(w: *mut window, from: *const u8) {
    unsafe {
        if (*w).references == 1 {
            events_fire_window("window-closed", w);
        }
        (*w).references -= 1;
        log_debug!(
            "{}: @{} {}, now {}",
            "window_remove_ref",
            (*w).id,
            _s(from),
            (*w).references,
        );

        if (*w).references == 0 {
            window_destroy(w);
        }
    }
}

/// Fires window-pane-changed, with the new and old active pane.
///
/// # Safety
/// `w` and `wp` must be valid, `lastwp` null or a valid pane.
unsafe fn window_fire_pane_changed(w: *mut window, wp: *mut window_pane, lastwp: *mut window_pane) {
    unsafe {
        let mut payload = crate::events::payload_for_pane(wp);
        payload.set("window", crate::events::payload_window(w));
        payload.set("new_pane", crate::events::payload_pane(wp));
        if !lastwp.is_null() {
            payload.set("old_pane", crate::events::payload_pane(lastwp));
        }
        crate::events::events_fire("window-pane-changed", payload, null_mut());
    }
}

/// Fires pane-moved for a pane that moved to another window, with the old
/// and new window and their indexes (-1 when not known).
///
/// # Safety
/// `wp`, `old_w` and `new_w` must be valid.
pub unsafe fn window_fire_pane_moved(
    wp: *mut window_pane,
    old_w: *mut window,
    old_idx: i32,
    new_w: *mut window,
    new_idx: i32,
) {
    unsafe {
        let mut payload = crate::events::payload_for_pane(wp);
        payload.set("window", crate::events::payload_window(new_w));
        payload.set("old_window", crate::events::payload_window(old_w));
        payload.set("new_window", crate::events::payload_window(new_w));
        if old_idx != -1 {
            payload.set_int("old_window_index", old_idx);
        }
        if new_idx != -1 {
            payload.set_int("window_index", new_idx);
            payload.set_int("new_window_index", new_idx);
        }
        crate::events::events_fire("pane-moved", payload, null_mut());
    }
}

/// Names a window and fires window-renamed. The name is cleaned as
/// names are (`clean_name`), and one that is not printable UTF-8 is not
/// taken. `untrusted` is for a name that comes from a program in a
/// pane.
pub unsafe fn window_set_name(w: *mut window, new_name: *const u8, untrusted: bool) {
    unsafe {
        let Some(name) =
            clean_name::clean_name(CStr::from_ptr(new_name.cast()).to_bytes(), untrusted)
        else {
            return;
        };
        let last = (*w).name.replace(name);
        let mut payload = crate::events::payload_for_window(w);
        payload.set_string("old_name", last.unwrap_or_default());
        payload.set_string("new_name", (*w).name.as_deref().unwrap_or(""));
        crate::events::events_fire("window-renamed", payload, null_mut());
    }
}

pub unsafe fn window_resize(w: *mut window, sx: u32, sy: u32, mut xpixel: i32, mut ypixel: i32) {
    if xpixel == 0 {
        xpixel = DEFAULT_XPIXEL as i32;
    }
    if ypixel == 0 {
        ypixel = DEFAULT_YPIXEL as i32;
    }

    unsafe {
        log_debug!(
            "{}: @{} resize {}x{} ({}x{})",
            "window_resize",
            (*w).id,
            sx,
            sy,
            if xpixel == -1 {
                (*w).xpixel
            } else {
                xpixel as u32
            },
            if ypixel == -1 {
                (*w).ypixel
            } else {
                ypixel as u32
            },
        );

        (*w).sx = sx;
        (*w).sy = sy;
        if (*w).menu.is_some() {
            menu_resize(&mut *w);
            server_redraw_window(w);
        }
        if xpixel != -1 {
            (*w).xpixel = xpixel as u32;
        }
        if ypixel != -1 {
            (*w).ypixel = ypixel as u32;
        }
        redraw_invalidate_scene(&*w);
    }
}

pub unsafe fn window_pane_send_resize(wp: *mut window_pane, sx: u32, sy: u32) {
    unsafe {
        let w = window_pane_window(wp);
        let mut ws: winsize = core::mem::zeroed();

        if (*wp).fd == -1 {
            return;
        }

        log_debug!(
            "{}: %%{} resize to {},{}",
            "window_pane_send_resize",
            (*wp).id,
            sx,
            sy,
        );

        memset(&raw mut ws as _, 0, size_of::<winsize>());

        ws.ws_col = sx as u16;
        ws.ws_row = sy as u16;
        ws.ws_xpixel = (*w).xpixel as u16 * ws.ws_col;
        ws.ws_ypixel = (*w).ypixel as u16 * ws.ws_row;

        // TODO sun ifdef

        if ioctl((*wp).fd, TIOCSWINSZ, &ws) == -1 {
            fatal("ioctl failed");
        }
    }
}

/// Whether `wp` is one of the panes of `w` (false for None).
pub fn window_has_pane(w: &window, wp: Option<PaneId>) -> bool {
    wp.is_some_and(|id| w.panes.contains(id))
}

pub unsafe fn window_update_focus(w: *mut window) {
    unsafe {
        if !w.is_null() {
            log_debug!("{}: @{}", "window_update_focus", (*w).id);
            window_pane_update_focus(window_active_pane(w));
        }
    }
}

pub unsafe fn window_pane_update_focus(wp: *mut window_pane) {
    unsafe {
        let mut focused = false;

        if !wp.is_null() && !(*wp).flags.intersects(window_pane_flags::PANE_EXITED) {
            if wp != window_active_pane(window_pane_window(wp)) {
                focused = false;
            } else {
                for c in clients_iter() {
                    if !client_get_session(c).is_null()
                        && (*client_get_session(c)).attached != 0
                        && (*c).flags.intersects(client_flag::FOCUSED)
                        && winlink_window((*client_get_session(c)).curw_id()) == window_pane_window(wp)
                        && (*window_pane_window(wp)).menu.is_none()
                        // A popup takes the focus (3.8). display-panes
                        // is a mode there, not an overlay, and does not.
                        && !matches!((*c).overlay, Some(ClientOverlay::Popup(_)))
                    {
                        focused = true;
                        break;
                    }
                }
            }
            if !focused && (*wp).flags.intersects(window_pane_flags::PANE_FOCUSED) {
                log_debug!("{}: %%{} focus out", "window_pane_update_focus", (*wp).id);
                if (*wp).term.base.mode.intersects(mode_flag::MODE_FOCUSON) {
                    (*wp).event_output.add(b"\x1b[O");
                    window_pane_arm_write(wp);
                }
                events_fire_pane("pane-focus-out", wp);
                (*wp).flags &= !window_pane_flags::PANE_FOCUSED;
            } else if focused && !(*wp).flags.intersects(window_pane_flags::PANE_FOCUSED) {
                log_debug!("{}: %%{} focus in", "window_pane_update_focus", (*wp).id);
                if (*wp).term.base.mode.intersects(mode_flag::MODE_FOCUSON) {
                    (*wp).event_output.add(b"\x1b[I");
                    window_pane_arm_write(wp);
                }
                events_fire_pane("pane-focus-in", wp);
                (*wp).flags |= window_pane_flags::PANE_FOCUSED;
            } else {
                log_debug!(
                    "{}: %%{} focus unchanged",
                    "window_pane_update_focus",
                    (*wp).id,
                );
            }
        }
    }
}

pub unsafe fn window_set_active_pane(w: *mut window, wp: *mut window_pane, notify: i32) -> i32 {
    static NEXT_ACTIVE_POINT: AtomicU32 = AtomicU32::new(0);

    let lastwp: *mut window_pane;
    unsafe {
        log_debug!("{}: pane %%{}", "window_set_active_pane", (*wp).id);

        if wp == window_active_pane(w) {
            return 0;
        }
        lastwp = window_active_pane(w);

        window_pane_stack_remove(w, wp);
        window_pane_stack_push(w, lastwp);

        window_set_active_pane_field(w, wp);
        (*wp).active_point = NEXT_ACTIVE_POINT.fetch_add(1, atomic::Ordering::Relaxed);
        (*wp).flags |= window_pane_flags::PANE_CHANGED;

        if options_get_number___::<i64>(&*GLOBAL_OPTIONS, "focus-events") != 0 {
            window_pane_update_focus(lastwp);
            window_pane_update_focus(wp);
        }

        tty_update_window_offset(w);
        // As 3.8: the whole window is drawn again, not only its borders.
        server_redraw_window(w);

        if notify != 0 {
            window_fire_pane_changed(w, wp, lastwp);
        }
    }
    1
}

fn window_pane_get_palette(wp: Option<&window_pane>, c: i32) -> i32 {
    if let Some(wp) = wp {
        colour_palette_get(Some(&wp.term.palette), c)
    } else {
        -1
    }
}

pub unsafe fn window_redraw_active_switch(w: *mut window, mut wp: *mut window_pane) {
    unsafe {
        if wp == window_active_pane(w) {
            return;
        }

        loop {
            // If the active and inactive styles or palettes are different,
            // need to redraw the panes.
            let gc1 = &raw mut (*wp).cached_gc;
            let gc2 = &raw mut (*wp).cached_active_gc;
            if !grid_cells_look_equal(&*gc1, &*gc2) {
                (*wp).flags |= window_pane_flags::PANE_REDRAW;
            } else {
                let mut c1 = window_pane_get_palette(ptr_to_ref(wp), (*gc1).fg);
                let mut c2 = window_pane_get_palette(ptr_to_ref(wp), (*gc2).fg);
                if c1 != c2 {
                    (*wp).flags |= window_pane_flags::PANE_REDRAW;
                } else {
                    c1 = window_pane_get_palette(ptr_to_ref(wp), (*gc1).bg);
                    c2 = window_pane_get_palette(ptr_to_ref(wp), (*gc2).bg);
                    if c1 != c2 {
                        (*wp).flags |= window_pane_flags::PANE_REDRAW;
                    }
                }
            }
            if wp == window_active_pane(w) {
                break;
            }
            // 3.8 moves a floating pane to the front here and marks the
            // window's redraw scenes out of date.
            wp = window_active_pane(w);
        }
    }
}

pub unsafe fn window_get_active_at(w: &window, x: u32, y: u32) -> *mut window_pane {
    unsafe {
        for wp in window_panes(w) {
            if !window_pane_visible(wp) {
                continue;
            }
            if x < (*wp).xoff || x > (*wp).xoff + (*wp).sx {
                continue;
            }
            if y < (*wp).yoff || y > (*wp).yoff + (*wp).sy {
                continue;
            }
            return wp;
        }
        null_mut()
    }
}

pub unsafe fn window_find_string(w: &window, s: &str) -> *mut window_pane {
    unsafe {
        let mut top: u32 = 0;
        let mut bottom: u32 = w.sy - 1;

        let mut x = w.sx / 2;
        let mut y = w.sy / 2;

        let status: Result<pane_status, _> =
            options_get_number___::<i32>(&*w.options, "pane-border-status").try_into();
        match status {
            Ok(pane_status::PANE_STATUS_TOP) => top += 1,
            Ok(pane_status::PANE_STATUS_BOTTOM) => bottom -= 1,
            _ => (),
        }

        if s.eq_ignore_ascii_case("top") {
            y = top;
        } else if s.eq_ignore_ascii_case("bottom") {
            y = bottom;
        } else if s.eq_ignore_ascii_case("left") {
            x = 0;
        } else if s.eq_ignore_ascii_case("right") {
            x = w.sx - 1;
        } else if s.eq_ignore_ascii_case("top-left") {
            x = 0;
            y = top;
        } else if s.eq_ignore_ascii_case("top-right") {
            x = w.sx - 1;
            y = top;
        } else if s.eq_ignore_ascii_case("bottom-left") {
            x = 0;
            y = bottom;
        } else if s.eq_ignore_ascii_case("bottom-right") {
            x = w.sx - 1;
            y = bottom;
        } else {
            return null_mut();
        }

        window_get_active_at(w, x, y)
    }
}

pub unsafe fn window_zoom(wp: *mut window_pane) -> i32 {
    unsafe {
        let w = window_pane_window(wp);

        if (*w).flags.intersects(window_flag::ZOOMED) {
            return -1;
        }

        if window_count_panes(&*w) == 1 {
            return -1;
        }

        if window_active_pane(w) != wp {
            window_set_active_pane(w, wp, 1);
        }
        (*wp).flags |= window_pane_flags::PANE_ZOOMED;

        for wp1 in window_panes(w) {
            pane_set_saved_layout_cell(wp1, pane_layout_cell(wp1));
            pane_set_layout_cell(wp1, null_mut());
        }

        window_set_saved_layout_root(w, window_layout_root(w));
        layout_init(w, wp);
        (*w).flags |= window_flag::ZOOMED;
        events_fire_window("window-zoomed", w);
        events_fire_window("window-layout-changed", w);
        redraw_invalidate_scene(&*w);

        0
    }
}

pub unsafe fn window_unzoom(w: *mut window, notify: i32) -> i32 {
    unsafe {
        if !(*w).flags.intersects(window_flag::ZOOMED) {
            return -1;
        }

        (*w).flags &= !window_flag::ZOOMED;
        layout_free(w);
        window_set_layout_root(w, window_saved_layout_root(w));
        window_set_saved_layout_root(w, null_mut());

        for wp in window_panes(w) {
            pane_set_layout_cell(wp, pane_saved_layout_cell(wp));
            pane_set_saved_layout_cell(wp, null_mut());
            (*wp).flags &= !window_pane_flags::PANE_ZOOMED;
        }
        layout_fix_panes(&*w, null_mut());

        if notify != 0 {
            events_fire_window("window-unzoomed", w);
            events_fire_window("window-layout-changed", w);
        }
        redraw_invalidate_scene(&*w);

        0
    }
}

pub unsafe fn window_push_zoom(w: *mut window, always: bool, flag: bool) -> bool {
    unsafe {
        log_debug!(
            "{}: @{} {}",
            "window_push_zoom",
            (*w).id,
            (flag && (*w).flags.intersects(window_flag::ZOOMED)) as i32,
        );
        if flag && (always || (*w).flags.intersects(window_flag::ZOOMED)) {
            (*w).flags |= window_flag::WASZOOMED;
        } else {
            (*w).flags &= !window_flag::WASZOOMED;
        }

        window_unzoom(w, 1) == 0
    }
}

pub unsafe fn window_pop_zoom(w: *mut window) -> bool {
    unsafe {
        log_debug!(
            "{}: @{} {}",
            "window_pop_zoom",
            (*w).id,
            (*w).flags.intersects(window_flag::WASZOOMED) as i32,
        );
        if (*w).flags.intersects(window_flag::WASZOOMED) {
            return window_zoom(window_active_pane(w)) == 0;
        }
    }

    false
}

pub unsafe fn window_add_pane(
    w: *mut window,
    mut other: *mut window_pane,
    hlimit: u32,
    flags: spawn_flags,
) -> *mut window_pane {
    let func = "window_add_pane";
    unsafe {
        if other.is_null() {
            other = window_active_pane(w);
        }

        let wp = window_pane_create(w, (*w).sx, (*w).sy, hlimit);
        let id = PaneId((*wp).id);
        if (*w).panes.is_empty() {
            log_debug!("{}: @{} at start", func, (*w).id);
            (*w).panes.push_front(id);
        } else if flags.intersects(SPAWN_BEFORE) {
            log_debug!("{}: @{} before %%{}", func, (*w).id, (*wp).id);
            if flags.intersects(SPAWN_FULLSIZE) {
                (*w).panes.push_front(id);
            } else {
                (*w).panes.insert_before(PaneId((*other).id), id);
            }
        } else {
            log_debug!("{}: @{} after %%{}", func, (*w).id, (*wp).id);
            if flags.intersects(SPAWN_FULLSIZE) {
                (*w).panes.push_back(id);
            } else {
                (*w).panes.insert_after(PaneId((*other).id), id);
            }
        }
        redraw_invalidate_scene(&*w);

        wp
    }
}

pub unsafe fn window_lost_pane(w: *mut window, wp: *mut window_pane) {
    unsafe {
        log_debug!("{}: @{} pane %%{}", "window_lost_pane", (*w).id, (*wp).id);

        if MARKED_PANE.wp == Some(PaneId((*wp).id)) {
            server_clear_marked();
        }

        window_pane_stack_remove(w, wp);
        if wp == window_active_pane(w) {
            let mut new_active = window_pane_ptr((*w).panes.last_active());
            if new_active.is_null() {
                new_active = window_pane_prev_in_list(wp);
                if new_active.is_null() {
                    new_active = window_pane_next_in_list(wp);
                }
            }
            window_set_active_pane_field(w, new_active);
            if !new_active.is_null() {
                window_pane_stack_remove(w, new_active);
                (*new_active).flags |= window_pane_flags::PANE_CHANGED;
                window_fire_pane_changed(w, new_active, wp);
                window_update_focus(w);
            }
        }
        redraw_invalidate_scene(&*w);
    }
}

pub unsafe fn window_remove_pane(w: *mut window, wp: *mut window_pane) {
    unsafe {
        window_lost_pane(w, wp);

        (*w).panes.remove(PaneId((*wp).id));
        redraw_invalidate_scene(&*w);
        window_pane_destroy(wp);
    }
}

pub unsafe fn window_pane_at_index(w: &window, idx: u32) -> *mut window_pane {
    unsafe {
        let base: u32 = options_get_number___::<u32>(&*w.options, "pane-base-index");
        window_pane_ptr(w.panes.at_index(idx, base))
    }
}

pub unsafe fn window_pane_next_by_number(
    w: *mut window,
    wp: *mut window_pane,
    n: u32,
) -> *mut window_pane {
    unsafe { window_pane_ptr(Some((*w).panes.next_by(PaneId((*wp).id), n))) }
}

pub unsafe fn window_pane_previous_by_number(
    w: *mut window,
    wp: *mut window_pane,
    n: u32,
) -> *mut window_pane {
    unsafe { window_pane_ptr(Some((*w).panes.prev_by(PaneId((*wp).id), n))) }
}

pub unsafe fn window_pane_index(wp: *mut window_pane, i: *mut u32) -> i32 {
    unsafe {
        let w = window_pane_window(wp);

        let base = options_get_number___::<u32>(&*(*w).options, "pane-base-index");
        match (*w).panes.index(PaneId((*wp).id), base) {
            Some(n) => {
                *i = n;
                0
            }
            None => -1,
        }
    }
}

pub fn window_count_panes(w: &window) -> u32 {
    w.panes.len() as u32
}

pub unsafe fn window_destroy_panes(w: *mut window) {
    unsafe {
        // From the first, as 3.8. Destroying a pane does not look at the
        // others, so the order is not seen.
        for id in (*w).panes.take_all() {
            window_pane_destroy(window_pane_ptr(Some(id)));
        }
    }
}

/// The window flags shown in the status line (`#!~*-MZ`). With `escape`,
/// the activity flag is doubled so it survives format expansion.
///
/// # Safety
/// The winlink's session and window must be valid or gone.
pub unsafe fn window_printable_flags(wl: Winlink, escape: i32) -> String {
    unsafe {
        let s = session_from_id(wl.session).unwrap_or(null_mut());

        let mut flags = String::new();
        if wl.flags.intersects(winlink_flags::WINLINK_ACTIVITY) {
            flags.push('#');
            if escape != 0 {
                flags.push('#');
            }
        }
        if wl.flags.intersects(winlink_flags::WINLINK_BELL) {
            flags.push('!');
        }
        if wl.flags.intersects(winlink_flags::WINLINK_SILENCE) {
            flags.push('~');
        }
        if !s.is_null() && Some(wl.id) == (*s).curw_id() {
            flags.push('*');
        }
        if !s.is_null() && Some(wl.id) == (*s).lastw().first().map(|l| l.id) {
            flags.push('-');
        }
        if server_check_marked() && Some(wl.id) == MARKED_PANE.wl {
            flags.push('M');
        }
        let w_zoom = winlink_window(wl);
        if !w_zoom.is_null() && (*w_zoom).flags.intersects(window_flag::ZOOMED) {
            flags.push('Z');
        }
        flags
    }
}

pub unsafe fn window_pane_find_by_id_str(s: &str) -> *mut window_pane {
    unsafe {
        if !s.starts_with('%') {
            return null_mut();
        }

        match strtonum_(&s[1..], 0, u32::MAX) {
            Ok(id) => window_pane_find_by_id(id),
            Err(_errstr) => null_mut(),
        }
    }
}

pub unsafe fn window_pane_find_by_id(id: u32) -> *mut window_pane {
    unsafe {
        (*(&raw mut ALL_WINDOW_PANES))
            .get(&id)
            .copied()
            .unwrap_or(null_mut())
    }
}

/// Create a new `window_pane`.
///
/// Allocates the pane in `PANE_REGISTRY`. The `Box` in the registry
/// provides a stable heap address, so the returned `*mut window_pane`
/// is valid for the lifetime of the registry entry.
pub unsafe fn window_pane_create(
    w: *mut window,
    sx: u32,
    sy: u32,
    hlimit: u32,
) -> *mut window_pane {
    unsafe {
        let mut host: [u8; HOST_NAME_MAX + 1] = zeroed();
        let mut boxed: Box<window_pane> =
            Box::new(MaybeUninit::<window_pane>::zeroed().assume_init_read());
        let wp: *mut window_pane = &mut *boxed;

        window_pane_set_window(wp, w);
        (*wp).options = options_create((*w).options);
        (*wp).flags = window_pane_flags::PANE_STYLECHANGED;

        (*wp).id = NEXT_WINDOW_PANE_ID.fetch_add(1, atomic::Ordering::Relaxed);
        let pid = PaneId((*wp).id);

        // Insert into the registry (owns the Box) and the alive set.
        let entry = (*(&raw mut PANE_REGISTRY)).entry(pid).or_insert(boxed);
        let wp: *mut window_pane = &mut **entry;
        (*(&raw mut ALL_WINDOW_PANES)).insert((*wp).id, wp);

        (*wp).fd = -1;

        // xcalloc'd zero bytes are NOT a guaranteed-valid `Option<PathBuf>::None`.
        // Write None explicitly so reads of cwd and shell don't observe a "zeroed Some".
        std::ptr::write(&raw mut (*wp).cwd, None);
        std::ptr::write(&raw mut (*wp).shell, None);
        std::ptr::write(&raw mut (*wp).searchstr, None);
        // Same rule for `layout_cell` (Option<LayoutCellId>): zero-initialize
        // explicitly. The pane's layout cell is set later by layout_make_leaf.
        std::ptr::write(&raw mut (*wp).layout_cell, None);
        std::ptr::write(&raw mut (*wp).saved_layout_cell, None);

        std::ptr::write(&raw mut (*wp).modes, Vec::new());
        std::ptr::write(&raw mut (*wp).status_ranges, Vec::new());

        (*wp).resize_queue = Vec::new();
        std::ptr::write(&raw mut (*wp).resize_timer, None);
        std::ptr::write(&raw mut (*wp).sync_timer, None);
        std::ptr::write(&raw mut (*wp).input_timer, None);
        std::ptr::write(&raw mut (*wp).request_timer, None);
        (*wp).cmd_status = -1;
        std::ptr::write(
            &raw mut (*wp).term.parser,
            crate::input_parser::InputParser::new(),
        );
        std::ptr::write(
            &raw mut (*wp).term.sync_dirty,
            crate::pane_terminal::SyncDirty::default(),
        );

        (*wp).sx = sx;
        (*wp).sy = sy;

        (*wp).pipe_fd = -1;

        (*wp).control_bg = -1;
        (*wp).control_fg = -1;

        (*wp).term.palette = colour_palette_init();
        colour_palette_from_option(Some(&mut (*wp).term.palette), (*wp).options);

        screen_init(&raw mut (*wp).term.base, sx, sy, hlimit);
        (*wp).screen = &raw mut (*wp).term.base;
        window_pane_default_cursor(wp);

        screen_init(&raw mut (*wp).status_screen, 1, 1, 0);

        if gethostname(host.as_mut_ptr(), size_of_val(&host)) == 0 {
            screen_set_title(&raw mut (*wp).term.base, host.as_ptr());
        }

        wp
    }
}

unsafe fn window_pane_destroy(wp: *mut window_pane) {
    unsafe {
        // Closed without pane-prompt-closed, the pane is going.
        pane_prompt::window_pane_remove_prompt(wp, false);
        window_pane_clear_modes(wp);
        (*wp).term.sync_dirty.clear();
        // `searchstr` is `Option<String>`, dropped automatically by Box drop.

        if (*wp).fd != -1 {
            #[cfg(feature = "utempter")]
            {
                utempter_remove_record((*wp).fd);
            }
            (*wp).event_read = None;
            (*wp).event_write = None;
            close((*wp).fd);
        }
        input_free_pane(wp);

        screen_free(&raw mut (*wp).status_screen);

        screen_free(&raw mut (*wp).term.base);

        if (*wp).pipe_fd != -1 {
            (*wp).pipe_read = None;
            (*wp).pipe_write = None;
            close((*wp).pipe_fd);
        }

        (*wp).resize_timer = None;
        (*wp).sync_timer = None;
        (*wp).input_timer = None;
        (*wp).resize_queue.clear();

        (*(&raw mut ALL_WINDOW_PANES)).remove(&(*wp).id);

        options_free((*wp).options);
        // `cwd` and `shell` are `Option<PathBuf>` and are dropped automatically
        // by Box drop when we remove from PANE_REGISTRY below.
        cmd_free_argv((*wp).argc, (*wp).argv);
        colour_palette_free(Some(&mut (*wp).term.palette));

        // Drop the Box from the registry. This deallocates the pane.
        let _ = (*(&raw mut PANE_REGISTRY)).remove(&PaneId((*wp).id));
    }
}

/// Read callback: reads PTY data into `event_input`, forwards to pipe and
/// control clients, then parses via the input state machine.
/// The read `IoHandle` stays registered. `server_client_check_pane_buffer`
/// drops it when no client can take more data and arms it again later.
unsafe fn window_pane_read_fire(pid: PaneId) {
    unsafe {
        let Some(wp) = pane_from_id(pid) else { return };
        let n = (*wp).event_input.read_from_fd((*wp).fd, 4096);
        if n <= 0 {
            if n < 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock
            {
                return;
            }
            // EOF or error on the PTY.
            log_debug!("%%{} error", (*wp).id);
            (*wp).flags |= window_pane_flags::PANE_EXITED;
            if window_pane_destroy_ready(&*wp) {
                server_destroy_pane(wp, 1);
            }
            return;
        }

        let wpo: *mut window_pane_offset = &raw mut (*wp).pipe_offset;
        let size = (*wp).event_input.len();
        let mut new_size: usize = 0;

        if (*wp).pipe_fd != -1 {
            let new_data = window_pane_get_new_data(wp, wpo, &raw mut new_size);
            if new_size > 0 {
                let slice = std::slice::from_raw_parts(new_data as *const u8, new_size);
                (*wp).pipe_output.add(slice);
                // Arm the pipe write IoHandle if not already registered.
                if (*wp).pipe_write.is_none() {
                    let pipe_pid = pid;
                    (*wp).pipe_write = io_register(
                        (*wp).pipe_fd,
                        EV_WRITE,
                        Box::new(move |_fd, _events| {
                            crate::pane_pipe::pane_pipe_write_fire(pipe_pid);
                        }),
                    );
                }
                window_pane_update_used_data(wp, wpo, new_size);
            }
        }

        log_debug!("%%{} has {} bytes", (*wp).id, size);
        for c in clients_iter() {
            if !client_get_session(c).is_null() && (*c).flags.intersects(client_flag::CONTROL) {
                control_write_output(c, wp);
            }
        }
        input_parse_pane(wp);
        // Arm write if input_parse generated any reply data (e.g. terminal queries).
        if !(*wp).event_output.is_empty() {
            window_pane_arm_write(wp);
        }
        // The read event stays registered, as C's bufferevent stays
        // enabled. server_client_check_pane_buffer runs before the next
        // turn of the event loop and drops it when no client can take
        // more data. Dropping it here cost five system calls per read.
    }
}

/// Arm the read `IoHandle` for a pane's PTY fd.
pub unsafe fn window_pane_arm_read(wp: *mut window_pane) {
    unsafe {
        if (*wp).event_read.is_none() && (*wp).fd >= 0 {
            let pid = PaneId((*wp).id);
            (*wp).event_read = io_register(
                (*wp).fd,
                EV_READ,
                Box::new(move |_fd, _events| window_pane_read_fire(pid)),
            );
        }
    }
}

/// Write data to a pane's PTY output buffer and arm the write `IoHandle`.
/// Drop-in replacement for `bufferevent_write((*wp).event, data, size)`.
pub unsafe fn window_pane_write_to_pty(wp: *mut window_pane, data: *const c_void, size: usize) {
    unsafe {
        let slice = std::slice::from_raw_parts(data.cast::<u8>(), size);
        (*wp).event_output.add(slice);
        window_pane_arm_write(wp);
    }
}

/// Arm the write `IoHandle` for a pane's PTY fd.
pub unsafe fn window_pane_arm_write(wp: *mut window_pane) {
    unsafe {
        if (*wp).event_write.is_none() && (*wp).fd >= 0 {
            let pid = PaneId((*wp).id);
            (*wp).event_write = io_register(
                (*wp).fd,
                EV_WRITE,
                Box::new(move |_fd, _events| window_pane_write_fire(pid)),
            );
        }
    }
}

/// Write callback: drains `event_output` to the PTY fd.
unsafe fn window_pane_write_fire(pid: PaneId) {
    unsafe {
        let Some(wp) = pane_from_id(pid) else { return };

        if !(*wp).event_output.is_empty() {
            let n = (*wp).event_output.write_to_fd((*wp).fd);
            if n < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock {
                    return;
                }
                // Write error, so treat it as pane exit.
                (*wp).flags |= window_pane_flags::PANE_EXITED;
                if window_pane_destroy_ready(&*wp) {
                    server_destroy_pane(wp, 1);
                }
                return;
            }
        }

        if (*wp).event_output.is_empty() {
            (*wp).event_write = None;
        }
    }
}

pub unsafe fn window_pane_set_event(wp: *mut window_pane) {
    unsafe {
        setblocking((*wp).fd, 0);

        input_init_pane(wp);

        // Arm read. Write is armed on demand.
        window_pane_arm_read(wp);
    }
}

pub unsafe fn window_pane_resize(wp: *mut window_pane, sx: u32, sy: u32) {
    unsafe {
        if sx == (*wp).sx && sy == (*wp).sy {
            return;
        }

        screen_write_stop_sync(wp);

        (*wp).resize_queue.push(window_pane_resize {
            sx,
            sy,
            osx: (*wp).sx,
            osy: (*wp).sy,
        });

        (*wp).sx = sx;
        (*wp).sy = sy;

        log_debug!(
            "{}: %%{} resize {}x{}",
            "window_pane_resize",
            (*wp).id,
            sx,
            sy,
        );
        screen_resize(
            &raw mut (*wp).term.base,
            sx,
            sy,
            (*wp).term.base.saved_grid.is_none() as i32,
        );

        if let Some(&wme) = (*wp).modes.first()
            && let Some(wme) = NonNull::new(wme) {
                ((*(*wme.as_ptr()).mode).resize)(wme, sx, sy);
            }

        let (osx, osy) = (*wp).resize_queue.last().map_or((sx, sy), |r| (r.osx, r.osy));
        let mut payload = crate::events::payload_for_pane(wp);
        payload.set_uint("width", sx);
        payload.set_uint("height", sy);
        payload.set_uint("old_width", osx);
        payload.set_uint("old_height", osy);
        crate::events::events_fire("pane-resized", payload, null_mut());
    }
}

/// Fires a pane mode event, with the mode before and after and whether a
/// mode was entered or left.
///
/// # Safety
/// `wp` must be a valid pane in a valid window.
unsafe fn window_fire_pane_mode_changed(
    name: &str,
    wp: *mut window_pane,
    previous: Option<&str>,
    current: Option<&str>,
    entered: bool,
) {
    unsafe {
        let mut payload = crate::events::payload_for_pane(wp);
        if let Some(current) = current {
            payload.set_string("current_mode", current);
        }
        if let Some(previous) = previous {
            payload.set_string("previous_mode", previous);
        }
        payload.set_int("mode_entered", entered as i32);
        crate::events::events_fire(name, payload, null_mut());
    }
}

pub unsafe fn window_pane_set_mode(
    wp: *mut window_pane,
    swp: *mut window_pane,
    mode: *const window_mode,
    fs: *mut cmd_find_state,
    args: *mut args,
) -> i32 {
    unsafe { window_pane_set_mode_with(wp, swp, mode, fs, args, None) }
}

/// Starts `mode` in pane `wp` (`window_pane_set_mode`), with `start` for
/// the mode's init to take: what the command worked out for it. Returns
/// 0 when the mode started, 1 when it was on already or did not start.
///
/// # Safety
/// `wp` must be a valid pane, `swp`, `fs` and `args` valid or null.
pub unsafe fn window_pane_set_mode_with(
    wp: *mut window_pane,
    swp: *mut window_pane,
    mode: *const window_mode,
    fs: *mut cmd_find_state,
    args: *mut args,
    start: Option<Box<dyn std::any::Any>>,
) -> i32 {
    unsafe {
        if !(*wp).modes.is_empty() && (*(&(*wp).modes)[0]).mode == mode {
            return 1;
        }
        // A mode that does not stack (panes-mode) is left first. When it
        // was started with -k that kills the pane, and 3.8 goes on with
        // the freed pane: here nothing starts.
        if let Some(&first) = (*wp).modes.first()
            && (*(*first).mode).flags.intersects(window_mode_flags::NO_STACK)
            && window_pane_reset_mode(wp)
        {
            return 1;
        }
        let oname = (*wp).modes.first().map(|&wme| (*(*wme).mode).name);

        let mut found_idx: Option<usize> = None;
        for (i, &wme) in (*wp).modes.iter().enumerate() {
            if (*wme).mode == mode {
                found_idx = Some(i);
                break;
            }
        }

        let wme;
        if let Some(idx) = found_idx {
            wme = (*wp).modes.remove(idx);
            (*wp).modes.insert(0, wme);
        } else {
            wme = Box::into_raw(Box::new(window_mode_entry {
                wp: pane_id_from_ptr(wp),
                swp: pane_id_from_ptr(swp),
                mode,
                data: null_mut(),
                screen: null_mut(),
                prefix: 1,
                kill: false,
                start,
            }));
            (*wp).modes.insert(0, wme);
            (*wme).screen = ((*(*wme).mode).init)(NonNull::new_unchecked(wme), fs, args);
            if (*wme).screen.is_null() {
                // The mode did not start (3.8): nothing was set up to free.
                (*wp).modes.retain(|&m| m != wme);
                drop(Box::from_raw(wme));
                return 1;
            }
        }

        (*wme).kill = !args.is_null() && args_has(args, 'k');
        (*wp).screen = (*wme).screen;
        (*wp).flags |= window_pane_flags::PANE_REDRAW | window_pane_flags::PANE_CHANGED;

        server_redraw_window_borders(window_pane_window(wp));
        server_status_window(window_pane_window(wp));
        let name = (*mode).name;
        window_fire_pane_mode_changed("pane-mode-entered", wp, oname, Some(name), true);
        window_fire_pane_mode_changed("pane-mode-changed", wp, oname, Some(name), true);

        0
    }
}

/// Leaves the pane's first mode and shows the next one, if any. When
/// the mode was started with -k the pane is killed after it and true
/// returned: the caller must not use `wp` again.
pub unsafe fn window_pane_reset_mode(wp: *mut window_pane) -> bool {
    let func = "window_pane_reset_mode";
    unsafe {
        if (*wp).modes.is_empty() {
            return false;
        }

        let wme = (*wp).modes.remove(0);
        let previous = (*(*wme).mode).name;
        let kill = (*wme).kill;
        ((*(*wme).mode).free)(NonNull::new(wme).unwrap());
        drop(Box::from_raw(wme));

        if let Some(&next) = (*wp).modes.first() {
            let next = NonNull::new(next).unwrap();
            log_debug!("{}: next mode is {}", func, (*(*next.as_ptr()).mode).name);
            (*wp).screen = (*next.as_ptr()).screen;
            ((*(*next.as_ptr()).mode).resize)(next, (*wp).sx, (*wp).sy);
        } else {
            (*wp).flags &= !window_pane_flags::PANE_UNSEENCHANGES;
            log_debug!("{}: no next mode", func);
            (*wp).screen = &raw mut (*wp).term.base;
        }
        (*wp).flags |= window_pane_flags::PANE_REDRAW | window_pane_flags::PANE_CHANGED;

        server_redraw_window_borders(window_pane_window(wp));
        server_status_window(window_pane_window(wp));
        let current = (*wp).modes.first().map(|&wme| (*(*wme).mode).name);
        window_fire_pane_mode_changed("pane-mode-exited", wp, Some(previous), current, false);
        window_fire_pane_mode_changed("pane-mode-changed", wp, Some(previous), current, false);

        if kill {
            server_kill_pane(wp);
        }
        kill
    }
}

/// Leaves every mode of the pane, and stops when one started with -k
/// killed it (3.8 goes on with the freed pane).
pub unsafe fn window_pane_reset_mode_all(wp: *mut window_pane) {
    unsafe {
        while !(*wp).modes.is_empty() {
            if window_pane_reset_mode(wp) {
                return;
            }
        }
    }
}

/// Leaves every mode of a pane that is going away or starts again,
/// without killing it for a mode started with -k. 3.8 kills it there
/// and crashes on a respawn.
pub unsafe fn window_pane_clear_modes(wp: *mut window_pane) {
    unsafe {
        for &wme in &(*wp).modes {
            (*wme).kill = false;
        }
        window_pane_reset_mode_all(wp);
    }
}

unsafe fn window_pane_copy_key(wp: *mut window_pane, key: key_code) {
    unsafe {
        for loop_ in window_panes(window_pane_window(wp)) {
            if loop_ != wp
                && (*loop_).modes.is_empty()
                && (*loop_).fd != -1
                && !(*loop_).flags.intersects(window_pane_flags::PANE_INPUTOFF)
                && window_pane_visible(loop_)
                && options_get_number_id((*loop_).options, option_id!("synchronize-panes")) != 0
            {
                input_key_pane(loop_, key, null_mut());
            }
        }
    }
}

/// Write pasted bytes to the other synchronized panes of the window.
unsafe fn window_pane_copy_paste(wp: *mut window_pane, buf: &[u8]) {
    unsafe {
        for loop_ in window_panes(window_pane_window(wp)) {
            if loop_ != wp
                && (*loop_).modes.is_empty()
                && (*loop_).fd != -1
                && !(*loop_).flags.intersects(window_pane_flags::PANE_INPUTOFF)
                && window_pane_visible(loop_)
                && options_get_number_id((*loop_).options, option_id!("synchronize-panes")) != 0
            {
                (*loop_).event_output.add(buf);
            }
        }
    }
}

/// Write pasted bytes to the pane exactly as the terminal sent them,
/// without key processing. The bracketed paste start and end sequences
/// only go to a pane that turned bracketed paste on. Panes in a mode get
/// nothing, like C tmux.
pub unsafe fn window_pane_paste(wp: *mut window_pane, key: key_code, buf: &[u8]) {
    unsafe {
        if !(*wp).modes.is_empty() {
            return;
        }
        if (*wp).fd == -1 || (*wp).flags.intersects(window_pane_flags::PANE_INPUTOFF) {
            return;
        }
        let k = key & KEYC_MASK_KEY;
        if (k == keyc::KEYC_PASTE_START as u64 || k == keyc::KEYC_PASTE_END as u64)
            && !(*(*wp).screen).mode.intersects(mode_flag::MODE_BRACKETPASTE)
        {
            return;
        }
        (*wp).event_output.add(buf);
        if options_get_number_id((*wp).options, option_id!("synchronize-panes")) != 0 {
            window_pane_copy_paste(wp, buf);
        }
    }
}

pub unsafe fn window_pane_key(
    wp: *mut window_pane,
    c: *mut client,
    s: *mut session,
    wl: Option<WinlinkId>,
    mut key: key_code,
    m: *mut mouse_event,
) -> i32 {
    if KEYC_IS_MOUSE(key) && m.is_null() {
        return -1;
    }
    unsafe {
        if let Some(&wme) = (*wp).modes.first()
            && let Some(wme) = NonNull::new(wme)
            && let Some(key_fn) = (*(*wme.as_ptr()).mode).key
            && !c.is_null()
        {
            key &= !KEYC_MASK_FLAGS;
            key_fn(wme, c, s, wl, key, m);
            return 0;
        }

        if (*wp).fd == -1 || (*wp).flags.intersects(window_pane_flags::PANE_INPUTOFF) {
            return 0;
        }

        if input_key_pane(wp, key, m) != 0 {
            return -1;
        }

        if KEYC_IS_MOUSE(key) {
            return 0;
        }
        if options_get_number_id((*wp).options, option_id!("synchronize-panes")) != 0 {
            window_pane_copy_key(wp, key);
        }
    }

    0
}

pub unsafe fn window_pane_visible(wp: *const window_pane) -> bool {
    unsafe {
        if !(*window_pane_window(wp as *mut window_pane)).flags.intersects(window_flag::ZOOMED) {
            return true;
        }
        std::ptr::eq(wp, window_active_pane(window_pane_window(wp as *mut window_pane)))
    }
}

/// The background colour behind a pane: what a control client gave, the
/// pane's style, or the terminal's own colour of an attached client. -1
/// when none is known.
pub unsafe fn window_pane_get_bg(wp: *mut window_pane) -> i32 {
    unsafe {
        let mut c = window_pane_get_bg_control_client(wp);
        if c == -1 {
            let mut defaults: GridCell = zeroed();
            tty_default_colours(&raw mut defaults, wp);
            if COLOUR_DEFAULT(defaults.bg) {
                c = window_get_bg_client(wp);
            } else {
                c = defaults.bg;
            }
        }
        c
    }
}

/// Get a client with a background for the pane.
pub unsafe fn window_get_bg_client(wp: *mut window_pane) -> i32 {
    unsafe {
        let w = window_pane_window(wp);

        for loop_ in clients_iter() {
            if (*loop_).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
                continue;
            }
            if client_get_session(loop_).is_null() || !session_has(client_get_session(loop_), &*w) {
                continue;
            }
            if (*loop_).tty.state.bg == -1 {
                continue;
            }
            return (*loop_).tty.state.bg;
        }
        -1
    }
}

/// If any control mode client exists that has provided a bg color, return it.
/// Otherwise, return -1.
pub unsafe fn window_pane_get_bg_control_client(wp: *mut window_pane) -> i32 {
    unsafe {
        if (*wp).control_bg == -1 {
            return -1;
        }

        if clients_iter().any(|c| (*c).flags.intersects(client_flag::CONTROL)) {
            return (*wp).control_bg;
        }
    }

    -1
}

/// Get a client with a foreground for the pane. There isn't much to choose
/// between them so just use the first.
pub unsafe fn window_pane_get_fg(wp: *mut window_pane) -> i32 {
    unsafe {
        let w = window_pane_window(wp);
        for loop_ in clients_iter() {
            if (*loop_).flags.intersects(CLIENT_UNATTACHEDFLAGS) {
                continue;
            }
            if client_get_session(loop_).is_null() || !session_has(client_get_session(loop_), &*w) {
                continue;
            }
            if (*loop_).tty.state.fg == -1 {
                continue;
            }
            return (*loop_).tty.state.fg;
        }

        -1
    }
}

/// If any control mode client exists that has provided a fg color, return it.
/// Otherwise, return -1.
pub unsafe fn window_pane_get_fg_control_client(wp: *mut window_pane) -> i32 {
    unsafe {
        if (*wp).control_fg == -1 {
            return -1;
        }

        if clients_iter().any(|c| (*c).flags.intersects(client_flag::CONTROL)) {
            return (*wp).control_fg;
        }
    }
    -1
}

/// Whether the colours behind a pane are dark or light, guessed from
/// its background colour. tmux 3.8 asks the attached terminals first,
/// which report their own theme. tmux-rs does not read those reports
/// yet (Track 3, themes).
pub unsafe fn window_pane_get_theme(wp: *mut window_pane) -> colour::ClientTheme {
    unsafe {
        if wp.is_null() {
            return colour::ClientTheme::Unknown;
        }
        colour::colour_totheme(window_pane_get_bg(wp))
    }
}

/// Tells a pane's program the theme when it asked for updates (mode
/// 2031) and the theme is not the one it was told last.
pub unsafe fn window_pane_send_theme_update(wp: *mut window_pane) {
    unsafe {
        if wp.is_null() || window_pane_exited(wp) {
            return;
        }
        if !(*wp).flags.intersects(window_pane_flags::PANE_THEMECHANGED) {
            return;
        }
        if !(*(*wp).screen).mode.intersects(mode_flag::MODE_THEME_UPDATES) {
            return;
        }

        let theme = window_pane_get_theme(wp);
        if theme == (*wp).last_theme {
            return;
        }
        (*wp).last_theme = theme;
        (*wp).flags &= !window_pane_flags::PANE_THEMECHANGED;

        match theme {
            colour::ClientTheme::Light => {
                log_debug!("window_pane_send_theme_update: %{} light theme", (*wp).id);
                (*wp).event_output.add(b"\x1b[?997;2n");
                window_pane_arm_write(wp);
            }
            colour::ClientTheme::Dark => {
                log_debug!("window_pane_send_theme_update: %{} dark theme", (*wp).id);
                (*wp).event_output.add(b"\x1b[?997;1n");
                window_pane_arm_write(wp);
            }
            colour::ClientTheme::Unknown => {
                log_debug!("window_pane_send_theme_update: %{} unknown theme", (*wp).id);
            }
        }
    }
}

/// A window's size and the rectangle of each of its panes, for the
/// visible ranges (`window_visible.rs`). tmux-rs has no floating panes
/// and no scrollbars yet, so every pane is tiled and their order does
/// not matter.
pub unsafe fn window_geometry(w: *mut window) -> window_visible::WindowGeometry {
    unsafe {
        let panes = window_panes(w)
            .map(|wp| window_visible::PaneRect {
                visible: window_pane_visible(wp),
                ..window_visible::PaneRect::tiled(
                    (*wp).id,
                    (*wp).xoff,
                    (*wp).yoff,
                    (*wp).sx,
                    (*wp).sy,
                )
            })
            .collect();
        window_visible::WindowGeometry {
            sx: (*w).sx,
            sy: (*w).sy,
            scrollbars_left: false,
            panes,
        }
    }
}

pub unsafe fn window_pane_exited(wp: *mut window_pane) -> bool {
    unsafe { (*wp).fd == -1 || (*wp).flags.intersects(window_pane_flags::PANE_EXITED) }
}

pub unsafe fn window_pane_search(
    wp: *mut window_pane,
    term: *const u8,
    regex: i32,
    ignore: i32,
) -> u32 {
    unsafe {
        let s: *mut screen = &raw mut (*wp).term.base;
        let mut r: regex_t = zeroed();
        let mut new: *mut u8 = null_mut();
        let mut flags = 0;

        if regex == 0 {
            if ignore != 0 {
                flags |= FNM_CASEFOLD;
            }
            new = format_nul!("*{}*", _s(term));
        } else {
            if ignore != 0 {
                flags |= REG_ICASE;
            }
            if regcomp(&raw mut r, term, flags | REG_EXTENDED) != 0 {
                return 0;
            }
        }

        // C's loop leaves i at screen_size_y when nothing matched.
        let mut i = 0;
        while i < screen_size_y(s) {

            // Strip trailing whitespace from the row's text, then NUL-terminate
            // via CString for the C match functions. view_string_cells returns
            // an owned Vec<u8>. The CString takes ownership and drops at end
            // of scope (no manual free).
            let mut line = (*s).grid.view_string_cells(0, i, screen_size_x(s));
            while let Some(&b) = line.last() {
                if isspace(b as c_int) == 0 {
                    break;
                }
                line.pop();
            }

            let cline = CString::new(line).unwrap_or_default();
            log_debug!("{}: {}", "window_pane_search", _s(cline.as_ptr().cast::<u8>()));
            let found = if regex == 0 {
                fnmatch(new, cline.as_ptr().cast(), flags) == 0
            } else {
                regexec(&r, cline.as_ptr().cast(), 0, null_mut(), 0) == 0
            };

            if found {
                break;
            }
            i += 1;
        }

        if regex == 0 {
            free(new as _);
        } else {
            regfree(&raw mut r);
        }

        if i == screen_size_y(s) {
            return 0;
        }

        i + 1
    }
}

/// Get MRU pane from a list.
unsafe fn window_pane_choose_best(list: *mut *mut window_pane, size: u32) -> *mut window_pane {
    if size == 0 {
        return null_mut();
    }

    unsafe {
        let mut best = *list;
        for i in 1..size {
            let next = *list.add(i as usize);
            if (*next).active_point > (*best).active_point {
                best = next;
            }
        }
        best
    }
}

/// Find the pane directly above another. We build a list of those adjacent to top edge and then choose the best.
pub unsafe fn window_pane_find_up(wp: *mut window_pane) -> *mut window_pane {
    unsafe {
        if wp.is_null() {
            return null_mut();
        }
        let w = window_pane_window(wp);
        let status: pane_status = options_get_number___::<i32>(&*(*w).options, "pane-border-status")
            .try_into()
            .unwrap();

        let mut list: *mut *mut window_pane = null_mut();
        let mut size = 0;

        let mut edge = (*wp).yoff;
        match status {
            pane_status::PANE_STATUS_TOP => {
                if edge == 1 {
                    edge = (*w).sy + 1;
                }
            }
            pane_status::PANE_STATUS_BOTTOM => {
                if edge == 0 {
                    edge = (*w).sy;
                }
            }
            _ => {
                if edge == 0 {
                    edge = (*w).sy + 1;
                }
            }
        }

        let left = (*wp).xoff;
        let right = (*wp).xoff + (*wp).sx;

        for next in window_panes(w) {
            if next == wp {
                continue;
            }
            if (*next).yoff + (*next).sy + 1 != edge {
                continue;
            }
            let end = (*next).xoff + (*next).sx - 1;

            let mut found = 0;
            #[expect(clippy::if_same_then_else)]
            if (*next).xoff < left && end > right {
                found = 1;
            } else if (*next).xoff >= left && (*next).xoff <= right {
                found = 1;
            } else if end >= left && end <= right {
                found = 1;
            }
            if found == 0 {
                continue;
            }
            list = xreallocarray_::<*mut window_pane>(list, size + 1).as_ptr();
            *list.add(size) = next;
            size += 1;
        }

        let best = window_pane_choose_best(list, size as u32);
        free(list as _);
        best
    }
}

/// Find the pane directly below another.
pub unsafe fn window_pane_find_down(wp: *mut window_pane) -> *mut window_pane {
    unsafe {
        if wp.is_null() {
            return null_mut();
        }
        let w = window_pane_window(wp);
        let status: pane_status = options_get_number___::<i32>(&*(*w).options, "pane-border-status")
            .try_into()
            .unwrap();

        let mut list: *mut *mut window_pane = null_mut();
        let mut size = 0;

        let mut edge = (*wp).yoff + (*wp).sy + 1;
        match status {
            pane_status::PANE_STATUS_TOP => {
                if edge >= (*w).sy {
                    edge = 1;
                }
            }
            pane_status::PANE_STATUS_BOTTOM => {
                if edge >= (*w).sy - 1 {
                    edge = 0;
                }
            }
            _ => {
                if edge >= (*w).sy {
                    edge = 0;
                }
            }
        }

        let left = (*wp).xoff;
        let right = (*wp).xoff + (*wp).sx;

        for next in window_panes(w) {
            if next == wp {
                continue;
            }
            if (*next).yoff != edge {
                continue;
            }
            let end = (*next).xoff + (*next).sx - 1;

            let mut found = 0;
            #[expect(clippy::if_same_then_else)]
            if (*next).xoff < left && end > right {
                found = 1;
            } else if (*next).xoff >= left && (*next).xoff <= right {
                found = 1;
            } else if end >= left && end <= right {
                found = 1;
            }
            if found == 0 {
                continue;
            }
            list = xreallocarray_::<*mut window_pane>(list, size + 1).as_ptr();
            *list.add(size) = next;
            size += 1;
        }

        let best = window_pane_choose_best(list, size as u32);
        free(list as _);
        best
    }
}

/// Find the pane directly to the left of another.
pub unsafe fn window_pane_find_left(wp: *mut window_pane) -> *mut window_pane {
    if wp.is_null() {
        return null_mut();
    }
    unsafe {
        let w = window_pane_window(wp);

        let mut list: *mut *mut window_pane = null_mut();
        let mut size = 0;

        let mut edge = (*wp).xoff;
        if edge == 0 {
            edge = (*w).sx + 1;
        }

        let top = (*wp).yoff;
        let bottom = (*wp).yoff + (*wp).sy;

        for next in window_panes(w) {
            if next == wp {
                continue;
            }
            if (*next).xoff + (*next).sx + 1 != edge {
                continue;
            }
            let end = (*next).yoff + (*next).sy - 1;

            let mut found = false;
            #[expect(clippy::if_same_then_else)]
            if (*next).yoff < top && end > bottom {
                found = true;
            } else if (*next).yoff >= top && (*next).yoff <= bottom {
                found = true;
            } else if end >= top && end <= bottom {
                found = true;
            }
            if !found {
                continue;
            }
            list = xreallocarray_::<*mut window_pane>(list, size + 1).as_ptr();
            *list.add(size) = next;
            size += 1;
        }

        let best = window_pane_choose_best(list, size as u32);
        free(list as _);
        best
    }
}

/// Find the pane directly to the right of another.
pub unsafe fn window_pane_find_right(wp: *mut window_pane) -> *mut window_pane {
    if wp.is_null() {
        return null_mut();
    }
    unsafe {
        let w = window_pane_window(wp);

        let mut list: *mut *mut window_pane = null_mut();
        let mut size = 0;

        let mut edge = (*wp).xoff + (*wp).sx + 1;
        if edge >= (*w).sx {
            edge = 0;
        }

        let top = (*wp).yoff;
        let bottom = (*wp).yoff + (*wp).sy;

        for next in window_panes(w) {
            if next == wp {
                continue;
            }
            if (*next).xoff != edge {
                continue;
            }
            let end = (*next).yoff + (*next).sy - 1;

            let mut found = false;
            #[expect(clippy::if_same_then_else)]
            if (*next).yoff < top && end > bottom {
                found = true;
            } else if (*next).yoff >= top && (*next).yoff <= bottom {
                found = true;
            } else if end >= top && end <= bottom {
                found = true;
            }
            if !found {
                continue;
            }
            list = xreallocarray_::<*mut window_pane>(list, size + 1).as_ptr();
            *list.add(size) = next;
            size += 1;
        }

        let best = window_pane_choose_best(list, size as _);
        free(list as _);
        best
    }
}

/// Puts `wp` on top of the last pane stack of `w`, taking it out of
/// the stack it was in (`window_pane_stack_push`). Null does nothing.
pub unsafe fn window_pane_stack_push(w: *mut window, wp: *mut window_pane) {
    unsafe {
        if !wp.is_null() {
            window_pane_stack_remove(w, wp);
            (*w).panes.stack_push(PaneId((*wp).id));
        }
    }
}

/// Takes `wp` out of the last pane stack it is in. That is the stack of
/// `w`, or the stack of the window `wp` was in before swap-pane moved
/// it: 3.8's `TAILQ_REMOVE` unlinks a pane from whichever list holds it
/// (its `PANE_VISITED` flag says it is in one), so a pane that moved away
/// leaves its old window's stack. Null does nothing.
pub unsafe fn window_pane_stack_remove(w: *mut window, wp: *mut window_pane) {
    unsafe {
        if wp.is_null() {
            return;
        }
        let id = PaneId((*wp).id);
        if !(*w).panes.stack_remove(id) {
            for other in windows_iter() {
                if (*other).panes.stack_remove(id) {
                    break;
                }
            }
        }
    }
}

/// Shuffle window indexes up. Returns the free index, or -1.
pub unsafe fn winlink_shuffle_up(s: *mut session, wl: Option<WinlinkId>, before: bool) -> i32 {
    let Some(wl) = wl else {
        return -1;
    };
    let sid = unsafe { (*s).sid() };
    with_links(|l| l.shuffle_up(sid, wl, before)).unwrap_or(-1)
}

unsafe fn window_pane_input_callback(
    c: *mut client,
    _path: *mut u8,
    error: i32,
    closed: i32,
    buffer: *mut evbuffer,
    data: *mut c_void,
) {
    unsafe {
        let cdata: *mut window_pane_input_data = data as *mut window_pane_input_data;
        let buf: *mut c_uchar = EVBUFFER_DATA(buffer);
        let len: usize = EVBUFFER_LENGTH(buffer);

        let wp = window_pane_find_by_id((*cdata).wp);
        // A client that is gone (null) counts as dead.
        let dead = c.is_null() || (*c).flags.intersects(client_flag::DEAD);
        if !(*cdata).file.is_null() && (wp.is_null() || dead) {
            if wp.is_null() && !c.is_null() {
                (*c).retval = 1;
                (*c).flags |= client_flag::EXIT;
            }
            file_cancel((*cdata).file);
        } else if (*cdata).file.is_null() || closed != 0 || error != 0 {
            // The item is in the client's queue, which goes with the
            // client.
            if !c.is_null() {
                cmdq_continue((*cdata).item);
            }
            free(cdata as _);
        } else {
            input_parse_buffer(wp, buf, len);
            evbuffer_drain(buffer, len);
        }
    }
}

pub unsafe fn window_pane_start_input(
    wp: *mut window_pane,
    item: *mut cmdq_item,
) -> Result<i32, String> {
    unsafe {
        let c: *mut client = cmdq_get_client(item);

        if !(*wp).flags.intersects(window_pane_flags::PANE_EMPTY) {
            return Err("pane is not empty".to_string());
        }
        if (*c)
            .flags
            .intersects(client_flag::DEAD | client_flag::EXITED)
        {
            return Ok(1);
        }
        if !client_get_session(c).is_null() {
            return Ok(1);
        }

        let cdata = Box::leak(Box::new(window_pane_input_data {
            item: (*item).id,
            wp: (*wp).id,
            file: null_mut(),
        })) as *mut window_pane_input_data;
        (*cdata).file = file_read(c, c!("-"), Some(window_pane_input_callback), cdata as _);

        Ok(0)
    }
}

pub unsafe fn window_pane_get_new_data(
    wp: *mut window_pane,
    wpo: *mut window_pane_offset,
    size: *mut usize,
) -> *mut c_void {
    unsafe {
        let used = (*wpo).used - (*wp).base_offset;

        *size = (*wp).event_input.len() - used;
        (*wp).event_input.as_mut_ptr().add(used) as _
    }
}

pub unsafe fn window_pane_update_used_data(
    wp: *mut window_pane,
    wpo: *mut window_pane_offset,
    mut size: usize,
) {
    unsafe {
        let used = (*wpo).used - (*wp).base_offset;

        if size > (*wp).event_input.len() - used {
            size = (*wp).event_input.len() - used;
        }
        (*wpo).used += size;
    }
}

/// Sets the pane screen's cursor colour and style from the pane's
/// options.
pub unsafe fn window_pane_default_cursor(wp: *mut window_pane) {
    unsafe {
        screen_set_default_cursor((*wp).screen, (*wp).options);
    }
}

/// Sets the cursor colour and style that screen `s` starts with and goes
/// back to, from cursor-colour and cursor-style in `oo`
/// (`screen_set_default_cursor`).
///
/// # Safety
/// `s` must be a valid screen and `oo` valid options.
pub unsafe fn screen_set_default_cursor(s: *mut screen, oo: *mut options) {
    unsafe {
        (*s).default_ccolour = options_get_number___::<i32>(&*oo, "cursor-colour");

        let c: i32 = options_get_number___::<i32>(&*oo, "cursor-style");
        (*s).default_mode = mode_flag::empty();
        screen_set_cursor_style(
            c as u32,
            &raw mut (*s).default_cstyle,
            &raw mut (*s).default_mode,
        );
    }
}

pub unsafe fn window_pane_mode(wp: *mut window_pane) -> i32 {
    unsafe {
        if let Some(&wme) = (*wp).modes.first() {
            if (*wme).mode.addr() == (&raw const WINDOW_COPY_MODE).addr() {
                return WINDOW_PANE_COPY_MODE;
            }
            if (*wme).mode.addr() == (&raw const WINDOW_VIEW_MODE).addr() {
                return WINDOW_PANE_VIEW_MODE;
            }
        }
        WINDOW_PANE_NO_MODE
    }
}
