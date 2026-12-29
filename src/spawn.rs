// Copyright (c) 2019 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use std::mem::zeroed;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr::{null, null_mut};

use tmux_grid::GRID_DEFAULT_CELL;
use tmux_log::log_close;

use crate::cmd::find::{CmdFindFlags, CmdFindState};
use crate::cmd::queue::{CmdqItem, cmdq_client_id, cmdq_get_name, cmdq_get_target};
use crate::cmd::{cmd_log_argv, cmd_stringify_argv};
use crate::compat::closefrom;
use crate::compat::fdforkpty::fdforkpty;
use crate::environ::{Environ, EnvironFlags, environ_for_session, environ_log, environ_push};
use crate::events::{events_fire_window, events_fire_winlink};
use crate::ffi::{c, path_from_bytes};
use crate::format::format_single;
use crate::input::input_free_pane;
use crate::keys::codes::KeyCode;
use crate::layout::{LayoutCellId, layout_assign_pane, layout_free, layout_init};
#[cfg(any(target_os = "freebsd", target_os = "dragonfly"))]
use crate::libc::VERASE2;
#[cfg(target_os = "linux")]
use crate::libc::VSWTC;
use crate::libc::{
    _PATH_DEFPATH, _exit, SIG_BLOCK, SIG_SETMASK, SIGHUP, STDERR_FILENO, STDIN_FILENO, TCSANOW,
    VDISCARD, VEOF, VEOL, VEOL2, VERASE, VINTR, VKILL, VLNEXT, VMIN, VQUIT, VREPRINT, VSTART,
    VSTOP, VSUSP, VTIME, VWERASE, WEXITSTATUS, WIFEXITED, WIFSIGNALED, WTERMSIG, close, errno,
    execl, execvp, pid_t, sigfillset, sigprocmask, strerror, tcgetattr, tcsetattr,
    termios,
};
#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
use crate::libc::{VDSUSP, VSTATUS};
use crate::links::{WINLINK_ALERTFLAGS, WinlinkId};
use crate::options::{options_get_number, options_get_string};
use crate::proc::{proc_clear_signals, proc_unblock_signals};
use crate::screen::write::{BoxLines, ScreenPen, WriteTarget};
use crate::screen::{ModeFlag, Screen};
use crate::server::client::{ClientId, client_session, server_client_get_cwd};
use crate::server::state::{client_exists, pane_exists, pane_handle, session_exists, window_exists, with_client, with_client_opt, with_pane, with_pane_mut, with_session, with_window, with_window_mut};
use crate::session::{SessionId, session_curw_id, session_group_synchronize_from, session_name, session_options, session_select, session_set_curw_only};
use crate::tmux::{GLOBAL_OPTIONS, GLOBAL_S_OPTIONS, find_home, ptm_fd, shell_argv0, shell_or_default};
#[cfg(feature = "utempter")]
use crate::utempter::utempter_add_record;
use crate::window::border::window_set_fill_cells;
use crate::window::names::default_window_name;
use crate::window::resize::default_window_size;
use crate::window::{PaneId, WindowId, WindowPaneFlags, pane_clear_flags, pane_fd, pane_options, pane_screen, pane_set_flags, pane_window, window_active, window_add_pane, window_create, window_destroy_panes, window_options, window_pane_clear_modes, window_pane_index, window_pane_resize, window_pane_set_event, window_panes, window_pop_zoom, window_push_zoom, window_redraw_active_switch, window_remove_pane, window_set_active_pane, window_size, winlink_add, winlink_find_by_index, winlink_free_index, winlink_get, winlink_of, winlink_remove, winlink_remove_flags, winlink_window_id};
use crate::{layout, libc};

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Eq, PartialEq)]
    pub struct SpawnFlags: i32 {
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
pub const SPAWN_KILL: SpawnFlags = SpawnFlags::SPAWN_KILL;
pub const SPAWN_DETACHED: SpawnFlags = SpawnFlags::SPAWN_DETACHED;
pub const SPAWN_RESPAWN: SpawnFlags = SpawnFlags::SPAWN_RESPAWN;
pub const SPAWN_BEFORE: SpawnFlags = SpawnFlags::SPAWN_BEFORE;
pub const SPAWN_NONOTIFY: SpawnFlags = SpawnFlags::SPAWN_NONOTIFY;
pub const SPAWN_FULLSIZE: SpawnFlags = SpawnFlags::SPAWN_FULLSIZE;
pub const SPAWN_EMPTY: SpawnFlags = SpawnFlags::SPAWN_EMPTY;
pub const SPAWN_ZOOM: SpawnFlags = SpawnFlags::SPAWN_ZOOM;
pub const SPAWN_FLOATING: SpawnFlags = SpawnFlags::SPAWN_FLOATING;
pub const SPAWN_HORIZONTAL: SpawnFlags = SpawnFlags::SPAWN_HORIZONTAL;
pub const SPAWN_SPLIT: SpawnFlags = SpawnFlags::SPAWN_SPLIT;
pub const SPAWN_FLOATOVERZOOM: SpawnFlags = SpawnFlags::SPAWN_FLOATOVERZOOM;

/// Spawn common context.
pub struct SpawnContext {
    pub item: *mut CmdqItem,

    pub s: Option<SessionId>,
    pub wl: Option<WinlinkId>,
    /// The client the command came from, by ID.
    pub tc: Option<ClientId>,

    pub wp0: Option<PaneId>,
    /// The cell a new pane goes in, made by `layout_get_tiled_cell`.
    pub lc: Option<LayoutCellId>,

    /// The name of a new window, None for the default.
    pub name: Option<String>,
    pub argv: Vec<CString>,
    /// The -e variables, None when there are none.
    pub environ: Option<Environ>,

    pub idx: i32,
    /// The directory, a format when there is an item. None for the
    /// default.
    pub cwd: Option<CString>,

    pub flags: SpawnFlags,
}

impl SpawnContext {
    /// A context with nothing set.
    pub fn new() -> Self {
        Self {
            item: null_mut(),
            s: None,
            wl: None,
            tc: None,
            wp0: None,
            lc: None,
            name: None,
            argv: Vec::new(),
            environ: None,
            idx: 0,
            cwd: None,
            flags: SpawnFlags::empty(),
        }
    }
}

pub unsafe fn spawn_log(from: &str, sc: &SpawnContext) {
    unsafe {
        let s = sc.s.filter(|&id| session_exists(id));
        let wl = sc.wl.and_then(winlink_get);
        let name = if sc.item.is_null() { "none".to_string() } else { cmdq_get_name(sc.item) };

        log_debug!("{}: {}, flags={:#x}", from, name, sc.flags);

        let wl = wl.map_or_else(|| "none".to_string(), |wl| wl.idx.to_string());
        let wp0 = sc.wp0.map_or_else(|| "none".to_string(), |wp0| format!("%{}", wp0.0));
        log_debug!("{}: s=${} wl={} wp0={} idx={}", from, s.map_or(0, |s| s.0), wl, wp0, sc.idx
        );
        log_debug!("{}: name={}", from, sc.name.as_deref().unwrap_or("none"));
    }
}

pub unsafe fn spawn_window(sc: &mut SpawnContext) -> Result<WinlinkId, String> {
    unsafe {
        let Some(sid) = sc.s.filter(|&id| session_exists(id)) else {
            return Err("session is gone".to_string());
        };
        let s = Some(sid);
        let mut idx = sc.idx;
        let w: WindowId;
        spawn_log("spawn_window", sc);

        // If the window already exists, we are respawning, so destroy all the
        // panes except one.
        let respawned = if sc.flags.intersects(SpawnFlags::SPAWN_RESPAWN) {
            let w = winlink_of(sc.wl).window;
            // A pane that still runs keeps the window, without -k.
            if !sc.flags.intersects(SPAWN_KILL) && window_panes(w).any(|p| pane_fd(p) != -1) {
                return Err(format!("window {}:{} still active", session_name(sid), winlink_of(sc.wl).idx));
            }

            let first = with_window_mut(w, |w| {
                let first = w.state.panes.first()?;
                w.state.panes.remove(first);
                layout_free(w);
                Some(first)
            });
            let Some(first) = first.flatten() else { return Err("window has no pane".to_string()) };
            let wp0_new = first;
            sc.wp0 = Some(first);
            window_destroy_panes(w);

            // 3.8 takes the first pane out of the order only, so it is
            // the one pane left in the stacking order.
            let size = with_window_mut(w, |w| {
                w.state.panes.push_front(first);
                w.state.panes.z_push_back(first);
                (w.state.sx, w.state.sy)
            });
            let (sx, sy) = size.expect("window is gone");
            window_pane_resize(wp0_new, sx, sy);

            layout_init(w, wp0_new);
            with_window_mut(w, |w| w.state.active = None);
            window_set_active_pane(w, wp0_new, 0);
            Some(w)
        } else {
            None
        };

        // Otherwise we have no window so we will need to create one. First
        // check if the given index already exists and destroy it if so.
        if !sc.flags.intersects(SPAWN_RESPAWN) && idx != -1 {
            let wl = winlink_find_by_index(sid, idx);
            if wl.is_some() && !sc.flags.intersects(SPAWN_KILL) {
                return Err(format!("index {idx} in use"));
            }
            if let Some(wl) = wl {
                // Can't use session_detach as it will destroy session
                // if this makes it empty.
                winlink_remove_flags(wl.id, WINLINK_ALERTFLAGS);
                events_fire_winlink("window-unlinked", winlink_of(Some(wl.id)));
                let was_current = session_curw_id(s) == Some(wl.id);
                // This also takes it off the stack and leaves the session
                // without a current window if it was that one.
                winlink_remove(wl.id);

                if was_current {
                    sc.flags &= !SPAWN_DETACHED;
                }
            }
        }

        // Then create a window if needed.
        if let Some(respawned) = respawned {
            w = respawned;
        } else {
            if idx == -1 {
                idx = -1 - options_get_number(session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "base-index") as i32;
            }
            // The index is taken when the window exists (C adds the
            // winlink first and sets its window after).
            let Some(idx) = winlink_free_index(sid, idx) else {
                return Err(format!("couldn't add window {idx}"));
            };
            let size = with_client_opt(sc.tc, |c| default_window_size(c, s, None, None));
            w = window_create(size.sx, size.sy, size.xpixel, size.ypixel);
            with_window_mut(w, |w| w.latest = sc.tc);
            let wl = winlink_add(sid, idx, w).expect("free index");
            sc.wl = Some(wl.id);
            if session_curw_id(s).is_none() {
                session_set_curw_only(sid, Some(wl.id));
            }
        }
        sc.flags |= SPAWN_NONOTIFY;

        // Spawn the pane.
        if let Err(e) = spawn_pane(sc) {
            if !sc.flags.intersects(SPAWN_RESPAWN)
                && let Some(wl) = sc.wl
            {
                winlink_remove(wl);
            }
            return Err(e);
        }

        // Set the name of the new window.
        if !sc.flags.intersects(SPAWN_RESPAWN) {
            if let Some(name) = &sc.name {
                // The command expanded and cleaned the name (3.8).
                with_window_mut(w, |w| w.name = Some(name.clone()));
                (*window_options(w)).set_number("automatic-rename", 0);
            } else {
                let name = default_window_name(w);
                with_window_mut(w, |w| w.name = Some(name));
            }
            window_set_fill_cells(w);
        }

        // Switch to the new window if required.
        if !sc.flags.intersects(SPAWN_DETACHED) {
            session_select(sid, winlink_of(sc.wl).idx);
        }

        // Fire notification if new window.
        if !sc.flags.intersects(SPAWN_RESPAWN) {
            events_fire_window("window-created", w);
            events_fire_winlink("window-linked", winlink_of(sc.wl));
        }

        session_group_synchronize_from(sid);
        Ok(sc.wl.expect("winlink"))
    }
}

/// Fires pane-created, with the pane's command and directory and whether it
/// was created empty or respawned.
///
/// # Safety
/// `sc` must be a valid spawn context with a valid winlink, `wp` a valid
/// pane in a valid window.
unsafe fn spawn_fire_pane_created(sc: &SpawnContext, wp: PaneId) {
    unsafe {
        let wl = winlink_of(sc.wl);
        let fs = CmdFindState::from_winlink_pane(wl, wp, CmdFindFlags::empty());
        let mut payload = crate::events::Payload::new();
        payload.set_target(crate::events::payload_target(&raw const fs));
        if let Some(s) = sc.s.filter(|&id| session_exists(id)) {
            payload.set("session", crate::events::payload_session(s));
        }
        if let Some(w) = pane_window(wp).filter(|&w| window_exists(w)) {
            payload.set("window", crate::events::payload_window(w));
        }
        payload.set_int("window_index", wl.idx);
        payload.set("pane", crate::events::payload_pane(wp));

        with_pane(wp, |wp| {
            let cmd = cmd_stringify_argv(&wp.argv);
            if !cmd.is_empty() {
                payload.set_string("pane_command", cmd);
            } else if let Some(shell) = &wp.shell {
                payload.set_string("pane_command", shell.to_string_lossy());
            }
            if let Some(cwd) = &wp.cwd {
                payload.set_string("pane_current_path", cwd.to_string_lossy());
            }
        });
        payload.set_int("created_empty", sc.flags.intersects(SPAWN_EMPTY) as i32);
        payload.set_int("created_respawn", sc.flags.intersects(SPAWN_RESPAWN) as i32);
        crate::events::events_fire("pane-created", payload, null_mut());
    }
}

#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
pub unsafe fn spawn_pane(sc: &mut SpawnContext) -> Result<PaneId, String> {
    unsafe {
        let item = sc.item;
        let s = sc.s.filter(|&id| session_exists(id));
        // The terminal settings of the session, copied before the fork.
        let session_tio = s.and_then(|s| with_session(s, |s| s.tio.clone())).flatten();
        // Without an item (the editor) the target session is the spawn's
        // and the client its own.
        let (target_s, c) = if item.is_null() {
            (s, sc.tc.filter(|&id| client_exists(id)))
        } else {
            let target = cmdq_get_target(item);
            ((*target).s.filter(|&id| session_exists(id)), cmdq_client_id(item))
        };
        let w = winlink_window_id(winlink_of(sc.wl));
        let new_wp: PaneId;
        let mut child: Environ;
        let cwd: Option<Vec<u8>>;
        let mut set: libc::sigset_t = zeroed();
        let mut oldset: libc::sigset_t = zeroed();

        spawn_log("spawn_pane", sc);

        if sc.flags.intersects(SpawnFlags::SPAWN_MODAL) {
            if !sc.flags.intersects(SPAWN_FLOATING) {
                return Err("modal pane must be floating".into());
            }
            if with_window(w, |w| w.state.modal).flatten().is_some() {
                return Err("window already has a modal pane".into());
            }
        }

        if let Some(sc_cwd) = &sc.cwd {
            // The directory may have bytes that are not UTF-8.
            let dir = if item.is_null() {
                sc_cwd.to_bytes().to_vec()
            } else {
                with_client_opt(c, |c| format_single(item, sc_cwd.to_bytes(), c, target_s, None, None))
            };
            cwd = Some(if dir.starts_with(b"/") {
                dir
            } else {
                use std::os::unix::ffi::OsStrExt;
                let base = server_client_get_cwd(c, target_s);
                let mut joined = base.as_os_str().as_bytes().to_vec();
                joined.push(b'/');
                joined.extend_from_slice(&dir);
                joined
            });
        } else if !sc.flags.intersects(SPAWN_RESPAWN) {
            use std::os::unix::ffi::OsStringExt;
            cwd = Some(server_client_get_cwd(c, target_s).into_os_string().into_vec());
        } else {
            cwd = None;
        }

        // If we are respawning then get rid of the old process. Otherwise
        // either create a new cell or assign to the one we are given.
        let hlimit = options_get_number(session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "history-limit") as u32;
        if sc.flags.intersects(SPAWN_RESPAWN) {
            let wp0 = sc.wp0.filter(|&id| pane_exists(id)).ok_or("no pane to respawn")?;
            let fd = pane_fd(wp0);
            if fd != -1 && !sc.flags.intersects(SPAWN_KILL) {
                let idx = window_pane_index(wp0).unwrap_or(0);
                let msg = format!(
                    "pane {}:{}.{} still active",
                    s.map(session_name).unwrap_or_default(),
                    winlink_of(sc.wl).idx,
                    idx
                );
                return Err(msg);
            }
            if fd != -1 {
                with_pane_mut(wp0, |wp| {
                    wp.event_read = None;
                    wp.event_write = None;
                });
                close(fd);
            }
            window_pane_clear_modes(wp0);
            if let Some(base) = pane_screen(wp0) {
                base.borrow_mut().reinit();
            }
            input_free_pane(wp0);
            new_wp = wp0;
            pane_clear_flags(new_wp, WindowPaneFlags::PANE_STATUSREADY | WindowPaneFlags::PANE_STATUSDRAWN);
        } else if let Some(lc) = sc.lc {
            new_wp = window_add_pane(w, sc.wp0, hlimit, sc.flags);
            layout_assign_pane(lc, new_wp, sc.flags.intersects(SPAWN_ZOOM));
        } else {
            new_wp = window_add_pane(w, None, hlimit, sc.flags);
            layout_init(w, new_wp);
        }
        if sc.flags.intersects(SPAWN_FLOATING) {
            let pane = new_wp;
            with_window_mut(w, |w| {
                if let Some(lc) = w.state.layout.pane_cell(pane) {
                    w.state.layout.set_floating(lc, true);
                }
            });
        }
        if sc.flags.intersects(SPAWN_FLOATOVERZOOM) {
            pane_set_flags(new_wp, WindowPaneFlags::PANE_FLOATOVERZOOM);
        }

        // The pane is held from here until its program runs: nothing
        // below looks it up.
        let handle = pane_handle(new_wp).expect("the pane was just made or found");
        let mut pane = handle.borrow_mut();

        // Now we have a pane with nothing running in it ready for the new
        // process. Work out the command and arguments and store the working
        // directory.
        let argv: Vec<CString> = if sc.argv.is_empty() && !sc.flags.intersects(SPAWN_RESPAWN) {
            let cmd = options_get_string(session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "default-command");
            if !cmd.is_empty() {
                vec![cmd.to_owned()]
            } else {
                Vec::new()
            }
        } else {
            sc.argv.clone()
        };
        if let Some(cwd) = cwd {
            pane.cwd = Some(path_from_bytes(&cwd));
        }

        // Replace the stored arguments if there are new ones. If not, the
        // existing ones will be used (they will only exist for respawn).
        if !argv.is_empty() {
            pane.argv = argv;
        }

        // Create an environment for this pane.
        child = environ_for_session(s, false);
        if let Some(extra) = &sc.environ {
            child.copy_from(extra);
        }
        child.set(
            b"TMUX_PANE",
            format!("%{}", pane.id),
            EnvironFlags::empty(),
        );

        // Then the PATH environment variable. The session one is replaced from
        // the client if there is one because otherwise running "tmux new
        // myprogram" wouldn't work if myprogram isn't in the session's path.
        with_client_opt(c, |c| {
            // only unattached clients
            if let Some(c) = c
                && client_session(c).is_none()
                && let Some(value) = c.environ.value(b"PATH")
            {
                child.set(b"PATH", value, EnvironFlags::empty());
            }
        });
        if child.find(b"PATH").is_none() {
            child.set(
                b"PATH",
                std::ffi::CStr::from_ptr(_PATH_DEFPATH.cast()).to_bytes(),
                EnvironFlags::empty(),
            );
        }

        // Then the shell. If respawning, use the old one.
        if !sc.flags.intersects(SPAWN_RESPAWN) {
            let shell = shell_or_default(options_get_string(session_options(s).unwrap_or(GLOBAL_S_OPTIONS), "default-shell"));
            pane.shell = Some(PathBuf::from(shell.to_string_lossy().into_owned()));
        }
        let shell_display = pane.shell.as_deref().map(|p| p.display().to_string()).unwrap_or_default();
        let shell_bytes = pane
            .shell
            .as_deref()
            .map(|p| p.as_os_str().as_bytes())
            .unwrap_or_default();
        child.set(b"SHELL", shell_bytes, EnvironFlags::empty());

        // Log the arguments we are going to use.
        log_debug!("spawn_pane: shell={}", shell_display);
        if !pane.argv.is_empty() {
            let cp = cmd_stringify_argv(&pane.argv);
            log_debug!("spawn_pane: cmd={}", cp);
        }
        log_debug!("spawn_pane: cwd={}", pane.cwd.as_deref().map(|p| p.display().to_string()).unwrap_or_default());
        cmd_log_argv!(&pane.argv, "spawn_pan");
        environ_log!(&child, "spawn_pan: environment ");

        // Initialize the window size.
        let (xpixel, ypixel) = with_window(w, |w| (w.state.xpixel, w.state.ypixel)).expect("window is gone");
        let ws_col = pane.term.base.borrow().size_x() as u16;
        let ws_row = pane.term.base.borrow().size_y() as u16;
        let mut ws = libc::winsize {
            ws_col,
            ws_row,
            ws_xpixel: (xpixel * u32::from(ws_col)) as u16,
            ws_ypixel: (ypixel * u32::from(ws_row)) as u16,
        };

        // Block signals until fork has completed.
        sigfillset(&raw mut set);
        sigprocmask(SIG_BLOCK, &raw mut set, &raw mut oldset);

        // If the command is empty, don't fork a child process.
        if sc.flags.intersects(SPAWN_EMPTY) {
            pane.flags |= WindowPaneFlags::PANE_EMPTY;
            let mut base = pane.term.base.borrow_mut();
            base.mode &= !ModeFlag::MODE_CURSOR;
            base.mode |= ModeFlag::MODE_CRLF;
        } else {
            // A pane respawned with a program is not empty any more.
            pane.flags &= !WindowPaneFlags::PANE_EMPTY;

            // Change to the new working directory before forking and back
            // in the parent afterwards. Changing it in the child would race
            // with pane_current_path reading the child's directory. Like
            // C, do not move if the current directory cannot be found,
            // since there would be nothing to go back to.
            let home = find_home().and_then(|h| h.to_str().ok());
            let old_cwd = std::env::current_dir().ok();
            let actual_cwd: Option<PathBuf> = old_cwd.as_ref().and_then(|_| {
                [pane.cwd.clone(), home.map(PathBuf::from), Some(PathBuf::from("/"))]
                    .into_iter()
                    .flatten()
                    .find(|dir| std::env::set_current_dir(dir).is_ok())
            });
            let restore_cwd = || {
                if let (Some(_), Some(old)) = (&actual_cwd, &old_cwd)
                    && std::env::set_current_dir(old).is_err()
                    && home.is_none_or(|h| std::env::set_current_dir(h).is_err())
                {
                    let _ = std::env::set_current_dir("/");
                }
            };

            // The execvp() arguments, made before the fork as the child
            // must not allocate.
            let argvp: Vec<*const u8> =
                pane.argv.iter().map(|arg| arg.as_ptr().cast()).chain(std::iter::once(null())).collect();

            // Fork the new process.
            pane.pid = fdforkpty(
                ptm_fd(),
                &raw mut pane.fd,
                pane.tty.as_mut_ptr(),
                null_mut(),
                &raw mut ws,
            );
            if pane.pid == -1 {
                let msg = format!("fork failed: {}", strerror(errno!()));
                restore_cwd();
                pane.fd = -1;
                drop(pane);
                if !sc.flags.intersects(SPAWN_RESPAWN) {
                    window_remove_pane(w, new_wp);
                }
                sigprocmask(SIG_SETMASK, &raw mut oldset, null_mut());
                return Err(msg);
            }

            if pane.pid == 0 {
                let mut now: termios = zeroed();

                // Child process. Set PWD to the working directory.
                if let Some(dir) = &actual_cwd {
                    child.set(b"PWD", dir.as_os_str().as_bytes(), EnvironFlags::empty());
                }

                // Update terminal escape characters from the session if available and
                // force VERASE to tmux's backspace.
                if tcgetattr(STDIN_FILENO, &raw mut now) != 0 {
                    _exit(1);
                }
                if let Some(ref tio) = session_tio {
                    copy_control_chars(&mut now, tio);
                }
                let key: KeyCode = options_get_number(GLOBAL_OPTIONS, "backspace") as u64;
                if key >= 0x7f {
                    now.c_cc[VERASE] = b'\x7f';
                } else {
                    now.c_cc[VERASE] = key as u8;
                }
                // Set IUTF8 where the system has it, as tmux's #ifdef IUTF8 does.
                #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
                {
                    now.c_iflag |= libc::IUTF8;
                }
                if tcsetattr(STDIN_FILENO, TCSANOW, &now) != 0 {
                    _exit(1);
                }

                // Clean up file descriptors and signals and update the environment.
                proc_clear_signals(true);
                closefrom(STDERR_FILENO + 1);
                sigprocmask(SIG_SETMASK, &raw mut oldset, null_mut());
                proc_unblock_signals();
                log_close();
                environ_push(&child);

                // If given multiple arguments, use execvp(), with the
                // pointers made before the fork.
                if pane.argv.len() > 1 {
                    execvp(argvp[0].cast(), argvp.as_ptr().cast());
                    _exit(1);
                }

                // If one argument, pass it to $SHELL -c. Otherwise create a login
                // shell.
                let shell = {
                    use std::os::unix::ffi::OsStrExt;
                    pane.shell.as_deref().unwrap().as_os_str().as_bytes()
                };
                let shell_c = CString::new(shell).unwrap();
                if let [tmp] = pane.argv.as_slice() {
                    let tmp = tmp.as_ptr();
                    let argv0 = shell_argv0(shell, false);
                    execl(
                        shell_c.as_ptr().cast(),
                        argv0.as_ptr().cast(),
                        c!("-c"),
                        tmp,
                        null_mut::<u8>(),
                    );
                    _exit(1);
                }
                let argv0 = shell_argv0(shell, true);
                execl(shell_c.as_ptr().cast(), argv0.as_ptr().cast(), null_mut::<u8>());
                _exit(1);
            }

            // In the parent process, everything is done now. Change the
            // working directory back.
            restore_cwd();
            #[cfg(all(feature = "systemd", feature = "cgroups"))]
            {
                // Move the child process into a new cgroup for systemd-oomd
                // isolation.
                let mut cg_cause: *mut u8 = null_mut();
                if (systemd_move_pid_to_new_cgroup(pane.pid, &raw mut cg_cause) < 0) {
                    log_debug!(
                        "{}: moving pane to new cgroup failed: {}",
                        function_name!(),
                        crate::ffi::cstr_to_string_lossy(cg_cause)
                    );
                    ::libc::free(cg_cause.cast());
                }
            }
        }

        #[cfg(feature = "utempter")]
        {
            if !pane.flags.intersects(window_pane_flags::PANE_EMPTY) {
                let cp = CString::new(format!("tmux({}).%{}", std::process::id(), pane.id)).unwrap();
                utempter_add_record(pane.fd, cp.as_ptr());
                kill(std::process::id() as i32, SIGCHLD);
            }
        }

        pane.flags &= !WindowPaneFlags::PANE_EXITED;

        drop(pane);

        sigprocmask(SIG_SETMASK, &raw mut oldset, null_mut());
        window_pane_set_event(new_wp);

        drop(child);
        spawn_fire_pane_created(sc, new_wp);

        if sc.flags.intersects(SPAWN_RESPAWN) {
            return Ok(new_wp);
        }
        let notify = i32::from(!sc.flags.intersects(SPAWN_NONOTIFY));
        if sc.flags.intersects(SpawnFlags::SPAWN_MODAL) {
            // The pane active now is active again when the modal one goes.
            let pane = new_wp;
            with_window_mut(w, |w| {
                w.state.modal_last = w.state.active;
                w.state.modal = Some(pane);
            });
            window_redraw_active_switch(w, new_wp);
            window_set_active_pane(w, new_wp, notify);
        } else if with_window(w, |w| {
            (!sc.flags.intersects(SPAWN_DETACHED) || w.state.active.is_none()) && w.state.modal.is_none()
        }) == Some(true)
        {
            window_set_active_pane(w, new_wp, notify);
        }
        if !sc.flags.intersects(SPAWN_NONOTIFY) {
            events_fire_window("window-layout-changed", w);
        }

        Ok(new_wp)
    }
}

/// What an editor started by [`spawn_editor`] is given when it is done:
/// the text it left, None when it failed or left nothing.
/// Copies the control characters of `from` into `to`, as 3.8 copies
/// `c_cc` from the session's terminal into a new pane's.
fn copy_control_chars(to: &mut termios, from: &rustix::termios::Termios) {
    use rustix::termios::SpecialCodeIndex as Code;
    let codes = [
        (VINTR, Code::VINTR),
        (VQUIT, Code::VQUIT),
        (VERASE, Code::VERASE),
        (VKILL, Code::VKILL),
        (VEOF, Code::VEOF),
        (VTIME, Code::VTIME),
        (VMIN, Code::VMIN),
        (VSTART, Code::VSTART),
        (VSTOP, Code::VSTOP),
        (VSUSP, Code::VSUSP),
        (VEOL, Code::VEOL),
        (VREPRINT, Code::VREPRINT),
        (VDISCARD, Code::VDISCARD),
        (VWERASE, Code::VWERASE),
        (VLNEXT, Code::VLNEXT),
        (VEOL2, Code::VEOL2),
        #[cfg(target_os = "linux")]
        (VSWTC, Code::VSWTC),
        #[cfg(any(
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        ))]
        (VDSUSP, Code::VDSUSP),
        #[cfg(any(
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        ))]
        (VSTATUS, Code::VSTATUS),
        #[cfg(any(target_os = "freebsd", target_os = "dragonfly"))]
        (VERASE2, Code::VERASE2),
    ];
    for (at, code) in codes {
        to.c_cc[at] = from.special_codes[code];
    }
}

pub type EditorDone = Box<dyn FnOnce(Option<Vec<u8>>)>;

/// An editor running in a modal pane (3.8's `spawn_editor_state`): the
/// file it edits, its process, and what to do when it is done. The pane
/// holds it.
pub struct EditorState {
    path: PathBuf,
    done: Option<EditorDone>,
}

/// An editor [`spawn_editor`] started: its pane and its process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Editor {
    pub pane: PaneId,
    pub pid: pid_t,
}

/// Whether `key` leaves a mode while its editor runs: q, Escape and C-c
/// do, any other key does nothing.
pub fn spawn_editor_leaves_mode(key: KeyCode) -> bool {
    matches!(key, 0x71 | 0x1b | 0x03)
}

/// While an editor runs, a box in the middle of a mode's screen `s` says
/// so, with its process (3.8's `window_buffer_draw_waiting` and
/// `window_customize_draw_waiting`).
///
pub fn spawn_draw_editor_waiting(s: &mut Screen, editor: Option<Editor>) {
    let Some(editor) = editor else {
        return;
    };
    let (sx, sy) = (s.grid.sx, s.grid.sy);
    if sx == 0 || sy == 0 {
        return;
    }
    let text = if editor.pid == -1 {
        "WAITING FOR EDITOR".to_string()
    } else {
        format!("WAITING FOR EDITOR (PID {})", editor.pid)
    };
    let len = text.len() as u32;
    let (box_w, box_h) = (len + 4, 3);
    if sx < box_w || sy < box_h {
        return;
    }
    let (x, y) = ((sx - box_w) / 2, (sy - box_h) / 2);
    let text_x = x + (box_w - len) / 2;

    let gc = GRID_DEFAULT_CELL;
    let mut pen = ScreenPen::new(WriteTarget::None);
    let mut w = pen.writer(&mut *s);
    w.cursor_to(x, y);
    w.format_box(box_w, box_h, BoxLines::Default, Some(&gc), None);
    w.cursor_to(x + 1, y + 1);
    w.clear_character(box_w - 2, gc.bg.raw() as u32);
    w.cursor_to(text_x, y + 1);
    w.nputs((box_w - 2) as isize, &gc, text.as_bytes());
    w.finish();
}

/// The editor in pane `wp`, the pane of an [`Editor`] if it is still
/// there, is done without telling anyone (`spawn_cancel_editor`): its
/// file still goes when it does.
pub fn spawn_cancel_editor(wp: PaneId) {
    with_pane_mut(wp, |wp| {
        if let Some(es) = wp.editor.as_mut() {
            es.done = None;
        }
    });
}

/// The editor of pane `wp` is done, because its process exited or the
/// pane goes (`spawn_editor_finish`). With exit status 0 its text is
/// passed on, else None. The file is removed.
pub fn spawn_editor_finish(wp: PaneId) {
    let taken = with_pane_mut(wp, |wp| wp.editor.take().map(|es| (es, wp.flags, wp.status))).flatten();
    let Some((es, flags, pane_status)) = taken else {
        return;
    };
    let mut status = 128 + SIGHUP;
    if flags.intersects(WindowPaneFlags::PANE_STATUSREADY) {
        if WIFEXITED(pane_status) {
            status = WEXITSTATUS(pane_status);
        } else if WIFSIGNALED(pane_status) {
            status = WTERMSIG(pane_status) + 128;
        }
    }
    if let Some(done) = es.done {
        let text = (status == 0).then(|| std::fs::read(&es.path).ok()).flatten();
        done(text.filter(|text| !text.is_empty()));
    }
    let _ = std::fs::remove_file(&es.path);
}

/// Opens `buf` in the editor option's program in a modal pane over the
/// current window of client `c`, nine tenths of its size and in its
/// middle (`spawn_editor`). `done` is called when the editor is done.
/// None when there is no client, the window has a modal pane already or
/// nothing could be started, and `done` is dropped without a call.
pub unsafe fn spawn_editor(c: Option<ClientId>, buf: &[u8], done: EditorDone) -> Option<Editor> {
    unsafe {
        // A key with no client (send-keys from a file) opens nothing.
        let c = c?;
        let s = with_client(c, client_session)?;
        s?;
        let wl = session_curw_id(s);
        let w = winlink_get(wl?)?.window;
        if with_window(w, |w| w.state.modal)?.is_some() {
            return None;
        }

        let editor = options_get_string(GLOBAL_OPTIONS, "editor");
        let mut template = *b"/tmp/tmux.XXXXXXXX\0";
        let fd = libc::mkstemp(template.as_mut_ptr().cast());
        if fd == -1 {
            return None;
        }
        let path = PathBuf::from(std::ffi::OsStr::from_bytes(&template[..template.len() - 1]));
        let written = {
            use std::io::Write as _;
            use std::os::fd::FromRawFd as _;
            std::fs::File::from_raw_fd(fd).write_all(buf)
        };
        if written.is_err() {
            let _ = std::fs::remove_file(&path);
            return None;
        }
        let es = Box::new(EditorState { path, done: Some(done) });

        let (wsx, wsy) = window_size(w)?;
        let (sx, sy) = (wsx * 9 / 10, wsy * 9 / 10);
        let g = layout::tree::Geometry { sx, sy, xoff: (wsx / 2 - sx / 2) as i32, yoff: (wsy / 2 - sy / 2) as i32 };
        window_push_zoom(w, false, true);
        let lc = with_window_mut(w, |w| w.state.layout.floating_pane(None, g))?;

        let mut cmd = editor.to_bytes().to_vec();
        cmd.push(b' ');
        cmd.extend_from_slice(es.path.as_os_str().as_bytes());
        let cmd = CString::new(cmd).unwrap_or_default();
        let mut sc = SpawnContext::new();
        sc.s = s;
        sc.wl = wl;
        sc.tc = Some(c);
        sc.wp0 = window_active(w);
        sc.lc = Some(lc);
        sc.argv = vec![cmd];
        sc.environ = Some(Environ::new());
        sc.idx = -1;
        sc.cwd = Some(c"/tmp/".to_owned());
        sc.flags = SPAWN_FLOATING | SpawnFlags::SPAWN_MODAL | SPAWN_FLOATOVERZOOM;

        let spawned = spawn_pane(&mut sc);
        window_pop_zoom(w);
        let Ok(wp) = spawned else {
            let _ = std::fs::remove_file(&es.path);
            return None;
        };
        (*pane_options(wp)).set_number("remain-on-exit", 0);
        with_pane_mut(wp, |p| {
            p.editor = Some(es);
            Editor { pane: wp, pid: p.pid }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::codes::KEYC_META;
    #[test]
    fn while_editing_only_q_escape_and_c_c_do_something() {
        for key in ['q', '\x1b', '\x03'] {
            assert!(spawn_editor_leaves_mode(key as KeyCode), "{key:?}");
        }
        for key in ['e', 'p', '\r'] {
            assert!(!spawn_editor_leaves_mode(key as KeyCode), "{key:?}");
        }
        assert!(!spawn_editor_leaves_mode('q' as KeyCode | KEYC_META));
    }
}
