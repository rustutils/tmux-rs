//! The modes of a pane: copy mode, the choose modes, clock mode and the
//! others that a pane shows instead of its program.
//!
//! A pane owns its mode entries, and each entry owns its mode as a
//! [`WindowModeImpl`]. A call into a mode takes the mode out of its
//! entry while it runs, so the mode may end itself, or have its pane
//! killed, from inside the call: its entry goes at once, and the mode is
//! dropped once the call has returned. While a mode runs, anything that
//! reaches for that same mode finds it busy and skips it.

use std::any::Any;
use std::cell::{Ref, RefCell, RefMut};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::arguments::Args;
use crate::cmd::find::CmdFindState;
use crate::format::FormatTree;
use crate::keys::codes::KeyCode;
use crate::keys::mouse::MouseEvent;
use crate::links::WinlinkId;
use crate::screen::Screen;
use crate::server::client::ClientId;
use crate::server::fns::server_kill_pane;
use crate::window::PaneId;
use crate::session::SessionId;
use crate::server::state::{pane_exists, with_pane, with_pane_mut};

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

/// How a kind of mode starts: with what the command worked out, it gives
/// the mode, or None when it does not start.
pub type ModeInit = unsafe fn(&ModeCtx, ModeStart<'_>) -> Option<Box<dyn WindowModeImpl>>;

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
    pub swp: Option<PaneId>,
}

/// A mode as [`Any`], to reach the mode's own type.
pub trait AsAny: Any {
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

impl<T: Any> AsAny for T {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// A screen lent to read: one its owner holds directly, or one borrowed
/// from a cell for as long as this lives.
pub enum ScreenRef<'a> {
    Plain(&'a Screen),
    Cell(Ref<'a, Screen>),
}

impl Deref for ScreenRef<'_> {
    type Target = Screen;

    fn deref(&self) -> &Screen {
        match self {
            Self::Plain(s) => s,
            Self::Cell(s) => s,
        }
    }
}

/// A screen lent to change, as [`ScreenRef`] is to read.
pub enum ScreenMut<'a> {
    Plain(&'a mut Screen),
    Cell(RefMut<'a, Screen>),
}

impl Deref for ScreenMut<'_> {
    type Target = Screen;

    fn deref(&self) -> &Screen {
        match self {
            Self::Plain(s) => s,
            Self::Cell(s) => s,
        }
    }
}

impl DerefMut for ScreenMut<'_> {
    fn deref_mut(&mut self) -> &mut Screen {
        match self {
            Self::Plain(s) => s,
            Self::Cell(s) => s,
        }
    }
}

/// A mode a pane is in. Each method is called with the mode taken out
/// of its entry (see the module), and the mode is dropped when it ends.
pub trait WindowModeImpl: AsAny {
    /// The screen the pane shows while it is in the mode. None while
    /// the mode holds it to change it.
    fn screen(&self) -> Option<ScreenRef<'_>>;

    /// The mode's screen, to change it. None while the mode holds it.
    fn screen_mut(&mut self) -> Option<ScreenMut<'_>>;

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

    /// A key for the pane from client `c`, without its flags. Returns
    /// false when the mode takes no keys: the key goes to the pane's
    /// program. No client is borrowed during the call, so the mode may
    /// read or change any.
    ///
    /// # Safety
    /// As [`WindowModeImpl::resize`]; `s` must be a valid session or
    /// null.
    unsafe fn key(
        &mut self,
        _ctx: &ModeCtx,
        _c: Option<ClientId>,
        _s: Option<SessionId>,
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
    /// As [`WindowModeImpl::key`].
    unsafe fn command(
        &mut self,
        _ctx: &ModeCtx,
        _c: Option<ClientId>,
        _s: Option<SessionId>,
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
}

/// A mode a pane is in. The pane owns its entries, the one it shows
/// first.
pub struct WindowModeEntry {
    /// Names the entry: timers and callbacks find it again by it.
    pub id: ModeId,
    pub wp: Option<PaneId>,
    pub swp: Option<PaneId>,

    pub mode: &'static WindowMode,
    /// The mode, None while one of its methods runs or before it
    /// started.
    pub imp: Option<Box<dyn WindowModeImpl>>,

    /// Whether the mode has started: the pane shows the screen of its
    /// first mode that has (`WindowPane::active_screen`). The screen is
    /// the mode's, so it cannot be read while the mode is out of the
    /// entry running one of its methods.
    pub started: bool,
    pub prefix: u32,
    /// -k: the pane is killed when the mode exits (3.8).
    pub kill: bool,
    /// What the command worked out for the mode's start, taken by its
    /// init (panes-mode's PanesStart): 3.8's inits read the queue item,
    /// which a mode here never sees.
    pub start: Option<Box<dyn Any>>,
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

/// Puts a mode back in its entry after it ran, and marks the entry as
/// `started` when it has just started. Gives the mode back when its entry is gone
/// or holds a mode again, so the caller drops it with nothing borrowed.
fn window_mode_put_back(
    ctx: &ModeCtx,
    imp: Box<dyn WindowModeImpl>,
    started: bool,
) -> Option<Box<dyn WindowModeImpl>> {
    let mut imp = Some(imp);
    with_pane_mut(ctx.wp, |wp| {
        if let Some(wme) = wp.mode_by_id(ctx.id)
            && wme.imp.is_none()
        {
            wme.started |= started;
            wme.imp = imp.take();
        }
    });
    imp
}

/// Starts the mode of entry `id` of pane `wp`, which the pane has
/// first: makes it and sets the entry's screen. False when the mode did
/// not start.
///
/// # Safety
/// `fs` must be valid or null.
pub unsafe fn window_mode_start(
    wp: PaneId,
    id: ModeId,
    fs: *mut CmdFindState,
    args: Option<&Args>,
) -> bool {
    unsafe {
        let entry = with_pane_mut(wp, |wp| wp.mode_by_id(id).map(|wme| (wme.ctx(), wme.mode, wme.start.take())));
        let Some((ctx, mode, start)) = entry.flatten() else { return false };
        let Some(imp) = (mode.init)(&ctx, ModeStart { fs, args, start }) else { return false };
        // Starting may have changed the pane's modes.
        if window_mode_put_back(&ctx, imp, true).is_some() {
            return false;
        }
        // A zoom in the init resized the pane before the mode was in its
        // entry.
        window_mode_resize_pending(ctx);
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
unsafe fn window_mode_resize_pending(ctx: ModeCtx) {
    unsafe {
        let size = with_pane_mut(ctx.wp, |wp| {
            let size = (wp.sx, wp.sy);
            let wme = wp.mode_by_id(ctx.id)?;
            std::mem::take(&mut wme.resize_pending).then_some(size)
        });
        if let Some((sx, sy)) = size.flatten() {
            window_mode_run(ctx.wp, ctx.id, |mode, ctx| mode.resize(ctx, sx, sy));
        }
    }
}

/// Resizes the mode the pane shows to `sx` by `sy`, or when it is busy
/// or starting, once it is back in its entry.
pub unsafe fn window_pane_mode_resize(wp: PaneId, sx: u32, sy: u32) {
    unsafe {
        if with_pane(wp, |wp| wp.mode().is_some()) == Some(true)
            && window_pane_mode_run(wp, |mode, ctx| mode.resize(ctx, sx, sy)).is_none()
        {
            with_pane_mut(wp, |wp| {
                if let Some(wme) = wp.modes.first_mut() {
                    wme.resize_pending = true;
                }
            });
        }
    }
}

/// Runs `f` on the mode of the pane's entry `id`, taken out of its
/// entry; see the module. None when there is no such entry or its mode
/// is busy.
pub unsafe fn window_mode_run<R>(
    wp: PaneId,
    id: ModeId,
    f: impl FnOnce(&mut dyn WindowModeImpl, &ModeCtx) -> R,
) -> Option<R> {
    unsafe {
        let taken = with_pane_mut(wp, |wp| {
            let wme = wp.mode_by_id(id)?;
            let imp = wme.imp.take()?;
            Some((wme.ctx(), imp))
        });
        let (ctx, mut imp) = taken.flatten()?;
        let result = f(&mut *imp, &ctx);
        // The mode may have ended, and its pane gone, while it ran: then
        // the mode is dropped here.
        match window_mode_put_back(&ctx, imp, false) {
            None => window_mode_resize_pending(ctx),
            Some(imp) => {
                drop(imp);
                let kill = KILL_AFTER.with_borrow_mut(|ids| {
                    let at = ids.iter().position(|&id| id == ctx.id);
                    at.map(|at| ids.swap_remove(at)).is_some()
                });
                if kill && pane_exists(ctx.wp) {
                    server_kill_pane(ctx.wp);
                }
            }
        }
        Some(result)
    }
}

/// Runs `f` on the mode the pane shows; as [`window_mode_run`].
pub unsafe fn window_pane_mode_run<R>(
    wp: PaneId,
    f: impl FnOnce(&mut dyn WindowModeImpl, &ModeCtx) -> R,
) -> Option<R> {
    unsafe {
        let id = with_pane(wp, |wp| wp.mode().map(|wme| wme.id)).flatten()?;
        window_mode_run(wp, id, f)
    }
}

/// Runs `f` on the mode of the pane's entry `id` when it is a `T`; as
/// [`window_mode_run`].
pub unsafe fn window_mode_as<T: WindowModeImpl, R>(
    wp: PaneId,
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
pub unsafe fn window_pane_mode_as<T: WindowModeImpl, R>(
    wp: PaneId,
    f: impl FnOnce(&mut T, &ModeCtx) -> R,
) -> Option<R> {
    unsafe {
        let id = with_pane(wp, |wp| wp.mode().map(|wme| wme.id)).flatten()?;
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
