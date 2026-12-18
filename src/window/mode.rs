//! The modes of a pane: copy mode, the choose modes, clock mode and the
//! others that a pane shows instead of its program.
//!
//! A pane owns its mode entries, and each entry owns its mode as a
//! [`WindowModeImpl`]. A call into a mode takes the mode out of its
//! entry while it runs, so the mode may end itself, or have its pane
//! killed, from inside the call: its entry goes at once, and the mode is
//! dropped once the call has returned. While a mode runs, anything that
//! reaches for that same mode finds it busy and skips it.
//!
//! Modes that are not converted yet are reached through their table of
//! functions ([`LegacyMode`]), which gets the entry's address.

use std::any::Any;
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{NonNull, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::arguments::Args;
use crate::cmd::find::CmdFindState;
use crate::format::FormatTree;
use crate::keys::codes::KeyCode;
use crate::keys::mouse::MouseEvent;
use crate::links::WinlinkId;
use crate::screen::Screen;
use crate::server::client::Client;
use crate::server::fns::server_kill_pane;
use crate::session::Session;
use crate::window::{PaneId, WindowPane, pane_from_id};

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

/// Names a mode entry for as long as the server runs. A timer or a
/// callback keeps it to find its mode again, which may be gone by then.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ModeId(u64);

impl ModeId {
    /// An id no other mode entry had.
    pub fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// A kind of mode: what is known about it before it starts, and how it
/// starts.
pub struct WindowMode {
    pub name: &'static str,
    pub flags: WindowModeFlags,
    pub default_format: Option<&'static str>,
    /// Whether the mode has commands (`send-keys -X`).
    pub commands: bool,
    pub init: ModeInit,
}

/// How a kind of mode starts.
pub enum ModeInit {
    /// A mode reached through its table of functions.
    Legacy(&'static LegacyMode),
    /// A mode that owns its data: started with what the command worked
    /// out, it gives the mode, or None when it does not start.
    Owned(unsafe fn(&ModeCtx, ModeStart<'_>) -> Option<Box<dyn WindowModeImpl>>),
}

/// What a mode starts with besides its pane.
pub struct ModeStart<'a> {
    /// The command's target.
    pub fs: *mut CmdFindState,
    /// The command's arguments.
    pub args: Option<&'a Args>,
    /// What the command worked out for the mode (panes-mode's start).
    pub start: Option<Box<dyn Any>>,
}

/// Where a mode is: its entry and its pane. A mode gets it with each
/// call, so it need not keep it.
#[derive(Copy, Clone, Debug)]
pub struct ModeCtx {
    /// The mode's entry.
    pub id: ModeId,
    /// The pane the mode is in.
    pub wp: PaneId,
    /// The pane the mode shows, for copy mode started with -s.
    #[expect(dead_code, reason = "read by copy mode once it is converted")]
    pub swp: Option<PaneId>,
}

impl ModeCtx {
    /// The mode's pane, null when it is gone.
    ///
    /// # Safety
    /// Raw pane pointers follow the registry's rules.
    pub unsafe fn pane(&self) -> *mut WindowPane {
        unsafe { pane_from_id(self.wp).unwrap_or(null_mut()) }
    }

    /// The mode's entry, null when it or its pane is gone.
    ///
    /// # Safety
    /// As [`ModeCtx::pane`].
    pub unsafe fn entry(&self) -> *mut WindowModeEntry {
        unsafe {
            let wp = self.pane();
            if wp.is_null() { null_mut() } else { (*wp).mode_ptr_by_id(self.id) }
        }
    }
}

/// A mode a pane is in. Each method is called with the mode taken out
/// of its entry (see the module), and the mode is dropped when it ends.
pub trait WindowModeImpl: Any {
    /// The screen the pane shows while it is in the mode. It must stay
    /// where it is for as long as the mode lives.
    fn screen(&mut self) -> *mut Screen;

    /// The pane changed size.
    ///
    /// # Safety
    /// The mode's pane must be valid.
    unsafe fn resize(&mut self, ctx: &ModeCtx, sx: u32, sy: u32);

    /// Something the mode shows may have changed (a client's status
    /// line was drawn).
    ///
    /// # Safety
    /// As [`WindowModeImpl::resize`].
    unsafe fn update(&mut self, _ctx: &ModeCtx) {}

    /// The pane's styles may have changed.
    ///
    /// # Safety
    /// As [`WindowModeImpl::resize`].
    unsafe fn style_changed(&mut self, _ctx: &ModeCtx) {}

    /// A key for the pane, without its flags. Returns false when the
    /// mode takes no keys: the key goes to the pane's program.
    ///
    /// # Safety
    /// As [`WindowModeImpl::resize`]; `c` must be a valid client, `s`
    /// a valid session or null.
    unsafe fn key(
        &mut self,
        _ctx: &ModeCtx,
        _c: *mut Client,
        _s: *mut Session,
        _wl: Option<WinlinkId>,
        _key: KeyCode,
        _m: Option<&MouseEvent>,
    ) -> bool {
        false
    }

    /// The key table the mode's keys are looked up in, if it has one.
    ///
    /// # Safety
    /// As [`WindowModeImpl::resize`].
    unsafe fn key_table(&self, _ctx: &ModeCtx) -> Option<&'static str> {
        None
    }

    /// A command of the mode (`send-keys -X`). Only called for a mode
    /// whose kind has [`WindowMode::commands`].
    ///
    /// # Safety
    /// As [`WindowModeImpl::key`], with `c` valid or null.
    unsafe fn command(
        &mut self,
        _ctx: &ModeCtx,
        _c: *mut Client,
        _s: *mut Session,
        _wl: Option<WinlinkId>,
        _args: Option<&Args>,
        _m: Option<&MouseEvent>,
    ) {
    }

    /// Adds the mode's formats to `ft`.
    ///
    /// # Safety
    /// As [`WindowModeImpl::resize`].
    unsafe fn formats(&self, _ctx: &ModeCtx, _ft: &mut FormatTree) {}

    /// The mode as [`Any`], to reach the mode's own type.
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

/// The functions of a mode that is not converted yet. Each gets the
/// mode's entry, which keeps the mode's data.
#[expect(clippy::type_complexity)]
pub struct LegacyMode {
    pub init: unsafe fn(NonNull<WindowModeEntry>, *mut CmdFindState, Option<&Args>) -> *mut Screen,
    pub free: unsafe fn(NonNull<WindowModeEntry>),
    pub resize: unsafe fn(NonNull<WindowModeEntry>, u32, u32),
    pub update: Option<unsafe fn(NonNull<WindowModeEntry>)>,
    /// Called when the pane's styles may have changed, so the mode can
    /// redraw what it drew with them.
    pub style_changed: Option<unsafe fn(NonNull<WindowModeEntry>)>,
    pub key: Option<
        unsafe fn(
            NonNull<WindowModeEntry>,
            *mut Client,
            *mut Session,
            Option<WinlinkId>,
            KeyCode,
            Option<&MouseEvent>,
        ),
    >,
    pub key_table: Option<unsafe fn(*mut WindowModeEntry) -> &'static str>,
    pub command: Option<
        unsafe fn(
            NonNull<WindowModeEntry>,
            *mut Client,
            *mut Session,
            Option<WinlinkId>,
            Option<&Args>,
            Option<&MouseEvent>,
        ),
    >,
    pub formats: Option<unsafe fn(*mut WindowModeEntry, &mut FormatTree)>,
}

/// A mode that is not converted yet, as a [`WindowModeImpl`]: it calls
/// the mode's functions with its entry. The entry keeps the data and
/// frees it when it goes.
struct Legacy {
    table: &'static LegacyMode,
    wme: NonNull<WindowModeEntry>,
}

impl WindowModeImpl for Legacy {
    fn screen(&mut self) -> *mut Screen {
        // SAFETY: the entry lives while its mode does.
        unsafe { (*self.wme.as_ptr()).screen }
    }

    unsafe fn resize(&mut self, _ctx: &ModeCtx, sx: u32, sy: u32) {
        unsafe { (self.table.resize)(self.wme, sx, sy) }
    }

    unsafe fn update(&mut self, _ctx: &ModeCtx) {
        if let Some(update) = self.table.update {
            unsafe { update(self.wme) }
        }
    }

    unsafe fn style_changed(&mut self, _ctx: &ModeCtx) {
        if let Some(style_changed) = self.table.style_changed {
            unsafe { style_changed(self.wme) }
        }
    }

    unsafe fn key(
        &mut self,
        _ctx: &ModeCtx,
        c: *mut Client,
        s: *mut Session,
        wl: Option<WinlinkId>,
        key: KeyCode,
        m: Option<&MouseEvent>,
    ) -> bool {
        let Some(key_fn) = self.table.key else { return false };
        unsafe { key_fn(self.wme, c, s, wl, key, m) };
        true
    }

    unsafe fn key_table(&self, _ctx: &ModeCtx) -> Option<&'static str> {
        self.table.key_table.map(|key_table| unsafe { key_table(self.wme.as_ptr()) })
    }

    unsafe fn command(
        &mut self,
        _ctx: &ModeCtx,
        c: *mut Client,
        s: *mut Session,
        wl: Option<WinlinkId>,
        args: Option<&Args>,
        m: Option<&MouseEvent>,
    ) {
        if let Some(command) = self.table.command {
            unsafe { command(self.wme, c, s, wl, args, m) }
        }
    }

    unsafe fn formats(&self, _ctx: &ModeCtx, ft: &mut FormatTree) {
        if let Some(formats) = self.table.formats {
            unsafe { formats(self.wme.as_ptr(), ft) }
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// A mode a pane is in. The pane owns its entries, the one it shows
/// first.
pub struct WindowModeEntry {
    /// Names the entry: timers and callbacks find it again by it.
    pub id: ModeId,
    pub wp: Option<PaneId>,
    pub swp: Option<PaneId>,

    pub mode: *const WindowMode,
    /// The data of a mode reached through its table of functions.
    pub data: *mut c_void,
    /// The mode, None while one of its methods runs or before it
    /// started.
    pub imp: Option<Box<dyn WindowModeImpl>>,

    pub screen: *mut Screen,
    pub prefix: u32,
    /// -k: the pane is killed when the mode exits (3.8).
    pub kill: bool,
    /// What the command worked out for the mode's start, taken by its
    /// init (panes-mode's PanesStart): 3.8's inits read the queue item,
    /// which a mode here never sees.
    pub start: Option<Box<dyn Any>>,
    /// Whether a mode reached through its table of functions started,
    /// so its data is freed with the entry.
    pub legacy_started: bool,
    /// Whether the pane changed size while the mode was busy or
    /// starting: it is resized when it is back in its entry.
    pub resize_pending: bool,
}

impl WindowModeEntry {
    /// Where the entry's mode is.
    pub fn ctx(&self) -> ModeCtx {
        ModeCtx { id: self.id, wp: self.wp.expect("a mode entry has a pane"), swp: self.swp }
    }
}

impl Drop for WindowModeEntry {
    fn drop(&mut self) {
        // SAFETY: the kinds of mode are statics.
        let kind = unsafe { &*self.mode };
        if self.legacy_started
            && let ModeInit::Legacy(table) = kind.init
        {
            // SAFETY: the mode's data was made by its init, and the entry
            // is still whole.
            unsafe { (table.free)(NonNull::from(&mut *self)) }
        }
    }
}

/// Starts the mode of entry `wme`, which the pane has first: makes it
/// and sets the entry's screen. False when the mode did not start.
///
/// # Safety
/// `wme` must be an entry of a valid pane, without a mode.
pub unsafe fn window_mode_start(
    wme: *mut WindowModeEntry,
    fs: *mut CmdFindState,
    args: Option<&Args>,
) -> bool {
    unsafe {
        let ctx = (*wme).ctx();
        match (*(*wme).mode).init {
            ModeInit::Legacy(table) => {
                // The mode's functions are reached while it starts (a zoom
                // resizes it), as in 3.8.
                (*wme).imp = Some(Box::new(Legacy { table, wme: NonNull::new_unchecked(wme) }));
                let screen = (table.init)(NonNull::new_unchecked(wme), fs, args);
                if screen.is_null() {
                    return false;
                }
                (*wme).screen = screen;
                (*wme).legacy_started = true;
            }
            ModeInit::Owned(init) => {
                let start = ModeStart { fs, args, start: (*wme).start.take() };
                let Some(mut imp) = init(&ctx, start) else { return false };
                // Starting may have changed the pane's modes.
                let wme = ctx.entry();
                if wme.is_null() {
                    return false;
                }
                (*wme).screen = imp.screen();
                (*wme).imp = Some(imp);
                window_mode_resize_pending(ctx);
            }
        }
        true
    }
}

thread_local! {
    /// Modes started with -k that ended while they were busy: their pane
    /// is killed once the mode has returned and been dropped, so a mode
    /// is freed before its pane goes, as in 3.8.
    static KILL_AFTER: RefCell<Vec<ModeId>> = const { RefCell::new(Vec::new()) };
}

/// Kills the pane of mode `id`, which ended while it was busy, once the
/// mode has returned.
pub fn window_mode_kill_after(id: ModeId) {
    KILL_AFTER.with_borrow_mut(|ids| ids.push(id));
}

/// Resizes the mode of `ctx` to its pane when the pane changed size
/// while the mode was busy or starting (a zoom in its init).
///
/// # Safety
/// The mode's pane must be valid or gone.
unsafe fn window_mode_resize_pending(ctx: ModeCtx) {
    unsafe {
        let wme = ctx.entry();
        if wme.is_null() || !(*wme).resize_pending {
            return;
        }
        (*wme).resize_pending = false;
        let wp = ctx.pane();
        let (sx, sy) = ((*wp).sx, (*wp).sy);
        window_mode_run(wp, ctx.id, |mode, ctx| mode.resize(ctx, sx, sy));
    }
}

/// Resizes the mode the pane shows to `sx` by `sy`, or when it is busy
/// or starting, once it is back in its entry.
///
/// # Safety
/// `wp` must be a valid pane.
pub unsafe fn window_pane_mode_resize(wp: *mut WindowPane, sx: u32, sy: u32) {
    unsafe {
        if (*wp).mode().is_some()
            && window_pane_mode_run(wp, |mode, ctx| mode.resize(ctx, sx, sy)).is_none()
            && let Some(wme) = (*wp).modes.first_mut()
        {
            wme.resize_pending = true;
        }
    }
}

/// Runs `f` on the mode of the pane's entry `id`, taken out of its
/// entry; see the module. None when there is no such entry or its mode
/// is busy.
///
/// # Safety
/// `wp` must be a valid pane.
pub unsafe fn window_mode_run<R>(
    wp: *mut WindowPane,
    id: ModeId,
    f: impl FnOnce(&mut dyn WindowModeImpl, &ModeCtx) -> R,
) -> Option<R> {
    unsafe {
        let wme = (*wp).mode_ptr_by_id(id);
        if wme.is_null() {
            return None;
        }
        let ctx = (*wme).ctx();
        let mut imp = (*wme).imp.take()?;
        let result = f(&mut *imp, &ctx);
        // The mode may have ended, and its pane gone, while it ran: then
        // the mode is dropped here.
        let wme = ctx.entry();
        if !wme.is_null() && (*wme).imp.is_none() {
            (*wme).imp = Some(imp);
            window_mode_resize_pending(ctx);
        } else {
            drop(imp);
            let kill = KILL_AFTER.with_borrow_mut(|ids| {
                let at = ids.iter().position(|&id| id == ctx.id);
                at.map(|at| ids.swap_remove(at)).is_some()
            });
            if kill && let Some(wp) = pane_from_id(ctx.wp) {
                server_kill_pane(wp);
            }
        }
        Some(result)
    }
}

/// Runs `f` on the mode the pane shows; as [`window_mode_run`].
///
/// # Safety
/// As [`window_mode_run`].
pub unsafe fn window_pane_mode_run<R>(
    wp: *mut WindowPane,
    f: impl FnOnce(&mut dyn WindowModeImpl, &ModeCtx) -> R,
) -> Option<R> {
    unsafe {
        let id = (*wp).mode()?.id;
        window_mode_run(wp, id, f)
    }
}

/// Runs `f` on the mode of the pane's entry `id` when it is a `T`; as
/// [`window_mode_run`].
///
/// # Safety
/// As [`window_mode_run`].
pub unsafe fn window_mode_as<T: WindowModeImpl, R>(
    wp: *mut WindowPane,
    id: ModeId,
    f: impl FnOnce(&mut T, &ModeCtx) -> R,
) -> Option<R> {
    unsafe {
        window_mode_run(wp, id, |imp, ctx| imp.as_any_mut().downcast_mut::<T>().map(|t| f(t, ctx)))
            .flatten()
    }
}

/// Runs `f` on the mode the pane shows when it is a `T`; as
/// [`window_mode_run`].
///
/// # Safety
/// As [`window_mode_run`].
pub unsafe fn window_pane_mode_as<T: WindowModeImpl, R>(
    wp: *mut WindowPane,
    f: impl FnOnce(&mut T, &ModeCtx) -> R,
) -> Option<R> {
    unsafe {
        let id = (*wp).mode()?.id;
        window_mode_as(wp, id, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_mode_id_is_new() {
        let a = ModeId::next();
        let b = ModeId::next();
        assert_ne!(a, b);
    }
}
