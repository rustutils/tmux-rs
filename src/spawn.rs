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

use std::ffi::{CStr, CString};
use std::mem::{MaybeUninit, size_of, zeroed};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr::{NonNull, null, null_mut};

use tmux_grid::GRID_DEFAULT_CELL;
use tmux_log::log_close;

use crate::cmd::cmd_find::cmd_find_from_winlink_pane;
use crate::cmd::cmd_queue::{cmdq_get_client, cmdq_get_name, cmdq_get_target};
use crate::cmd::{cmd_log_argv, cmd_stringify_argv};
use crate::compat::closefrom;
use crate::compat::fdforkpty::fdforkpty;
use crate::environ::{Environ, EnvironFlags, environ_for_session, environ_log, environ_push};
use crate::events::{events_fire_window, events_fire_winlink};
use crate::format::format_single_bytes;
use crate::input::input_free_pane;
use crate::layout::{layout_assign_pane, layout_free, layout_init};
use crate::libc::{
    _exit, SIG_BLOCK, SIG_SETMASK, SIGHUP, STDERR_FILENO, STDIN_FILENO, TCSANOW, VDISCARD, VEOF,
    VEOL, VEOL2, VERASE, VINTR, VKILL, VLNEXT, VMIN, VQUIT, VREPRINT, VSTART, VSTOP, VSUSP, VSWTC,
    VTIME, VWERASE, WEXITSTATUS, WIFEXITED, WIFSIGNALED, WTERMSIG, close, errno, execl, execvp,
    memset0, pid_t, sigfillset, sigprocmask, strerror, tcgetattr, tcsetattr, termios,
};
use crate::links::WinlinkId;
use crate::names::default_window_name;
use crate::options::{options_get_number_, options_get_string_, options_set_number};
use crate::proc::{proc_clear_signals, proc_unblock_signals};
use crate::resize::default_window_size;
use crate::screen_write::{
    screen_write_box, screen_write_clearcharacter, screen_write_cursormove, screen_write_nputs,
    screen_write_start, screen_write_stop,
};
use crate::server::SERVER_PROC;
use crate::server_client::{client_from_id, client_get_session, server_client_get_cwd};
use crate::session::{
    session_from_id, session_group_synchronize_from, session_select, session_set_curw_only,
};
use crate::tmux::{GLOBAL_OPTIONS, checkshell_, find_home, ptm_fd, shell_argv0};
#[cfg(feature = "utempter")]
use crate::utempter::utempter_add_record;
use crate::window::{
    pane_id_from_ptr, pane_ptr_from_id, window_add_pane, window_create, window_destroy_panes,
    window_from_id, window_pane_clear_modes, window_pane_index, window_pane_ptr,
    window_pane_resize, window_pane_set_event, window_panes, window_pop_zoom, window_push_zoom,
    window_redraw_active_switch, window_remove_pane, window_set_active_pane, winlink_add,
    winlink_find_by_index, winlink_free_index, winlink_get, winlink_of, winlink_remove,
    winlink_remove_flags, winlink_window,
};
use crate::window_border::window_set_fill_cells;
use crate::xmalloc::xsnprintf_;
use crate::{
    _PATH_BSHELL, _PATH_DEFPATH, _s, BoxLines, Client, CmdFindFlags, CmdFindState, KeyCode,
    ModeFlag, PaneId, SPAWN_DETACHED, SPAWN_EMPTY, SPAWN_FLOATING, SPAWN_FLOATOVERZOOM, SPAWN_KILL,
    SPAWN_NONOTIFY, SPAWN_RESPAWN, SPAWN_ZOOM, Screen, ScreenWriteCtx, SpawnContext, SpawnFlags,
    WINLINK_ALERTFLAGS, Window, WindowPane, WindowPaneFlags, c, cstr_to_string_lossy, layout, libc,
    path_from_bytes, screen_size_x, screen_size_y,
};

pub unsafe fn spawn_log(from: &str, sc: *mut SpawnContext) {
    unsafe {
        let s = (*sc).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let wl = (*sc).wl.and_then(winlink_get);
        let wp0 = pane_ptr_from_id((*sc).wp0);
        let name = if (*sc).item.is_null() { "none".to_string() } else { cmdq_get_name((*sc).item) };
        type TmpType = [u8; 128];
        let mut tmp = MaybeUninit::<TmpType>::uninit();

        log_debug!("{}: {}, flags={:#x}", from, name, (*sc).flags);

        if let (Some(wl), false) = (wl, wp0.is_null()) {
            _ = xsnprintf_!(
                tmp.as_mut_ptr().cast(),
                size_of::<TmpType>(),
                "wl={} wp0=%{}",
                wl.idx,
                (*wp0).id,
            );
        } else if let Some(wl) = wl {
            _ = xsnprintf_!(
                tmp.as_mut_ptr().cast(),
                size_of::<TmpType>(),
                "wl={} wp0=none",
                wl.idx,
            );
        } else if !wp0.is_null() {
            _ = xsnprintf_!(
                tmp.as_mut_ptr().cast(),
                size_of::<TmpType>(),
                "wl=none wp0=%{}",
                (*wp0).id,
            );
        } else {
            _ = xsnprintf_!(
                tmp.as_mut_ptr().cast(),
                size_of::<TmpType>(),
                "wl=none wp0=none",
            );
        }
        log_debug!(
            "{}: s=${} {} idx={}",
            from,
            (*s).id,
            _s(tmp.as_ptr().cast::<i8>()),
            (*sc).idx
        );
        log_debug!(
            "{}: name={}",
            from,
            _s(if (*sc).name.is_null() {
                c!("none")
            } else {
                (*sc).name
            }),
        );
    }
}

pub unsafe fn spawn_window(sc: *mut SpawnContext) -> Result<WinlinkId, String> {
    unsafe {
        let s = (*sc).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        let mut idx = (*sc).idx;
        let mut w: *mut Window;
        spawn_log("spawn_window", sc);

        // If the window already exists, we are respawning, so destroy all the
        // panes except one.
        if (*sc).flags.intersects(SpawnFlags::SPAWN_RESPAWN) {
            w = winlink_window(winlink_of((*sc).wl));
            if !(*sc).flags.intersects(SPAWN_KILL) {
                // Check if any pane is still alive (fd != -1).
                // In the C code, TAILQ_FOREACH left wp as NULL if no
                // match was found. Replicate that with find().
                let alive = window_panes(w).any(|p| (*p).fd != -1);
                if alive {
                    return Err(format!("window {}:{} still active", (*s).name, winlink_of((*sc).wl).idx));
                }
            }

            let wp0_new = window_pane_ptr((*w).state.panes.first());
            (*sc).wp0 = pane_id_from_ptr(wp0_new);
            (*w).state.panes.remove(PaneId((*wp0_new).id));

            layout_free(&mut *w);
            window_destroy_panes(w);

            // 3.8 takes the first pane out of the order only, so it is
            // the one pane left in the stacking order.
            (*w).state.panes.push_front(PaneId((*wp0_new).id));
            (*w).state.panes.z_push_back(PaneId((*wp0_new).id));
            window_pane_resize(wp0_new, (*w).state.sx, (*w).state.sy);

            layout_init(w, wp0_new);
            (*w).state.active = None;
            window_set_active_pane(w, wp0_new, 0);
        }

        // Otherwise we have no window so we will need to create one. First
        // check if the given index already exists and destroy it if so.
        if !(*sc).flags.intersects(SPAWN_RESPAWN) && idx != -1 {
            let wl = winlink_find_by_index((*s).sid(), idx);
            if wl.is_some() && !(*sc).flags.intersects(SPAWN_KILL) {
                return Err(format!("index {idx} in use"));
            }
            if let Some(wl) = wl {
                // Can't use session_detach as it will destroy session
                // if this makes it empty.
                winlink_remove_flags(wl.id, WINLINK_ALERTFLAGS);
                events_fire_winlink("window-unlinked", winlink_of(Some(wl.id)));
                let was_current = (*s).curw_id() == Some(wl.id);
                // This also takes it off the stack and leaves the session
                // without a current window if it was that one.
                winlink_remove(wl.id);

                if was_current {
                    (*sc).flags &= !SPAWN_DETACHED;
                }
            }
        }

        // Then create a window if needed.
        if !(*sc).flags.intersects(SPAWN_RESPAWN) {
            if idx == -1 {
                idx = -1 - options_get_number_((*s).options, "base-index") as i32;
            }
            // The index is taken when the window exists (C adds the
            // winlink first and sets its window after).
            let Some(idx) = winlink_free_index((*s).sid(), idx) else {
                return Err(format!("couldn't add window {idx}"));
            };
            let size = default_window_size(
                (*sc).tc.and_then(|id| client_from_id(id)).unwrap_or(null_mut()),
                s,
                null_mut(),
                None,
            );
            w = window_create(size.sx, size.sy, size.xpixel, size.ypixel);
            if w.is_null() {
                return Err(format!("couldn't create window {idx}"));
            }
            (*w).latest = (*sc).tc;
            let wl = winlink_add((*s).sid(), idx, w).expect("free index");
            (*sc).wl = Some(wl.id);
            if (*s).curw().is_none() {
                session_set_curw_only((*s).sid(), Some(wl.id));
            }
        } else {
            w = null_mut();
        }
        (*sc).flags |= SPAWN_NONOTIFY;

        // Spawn the pane.
        if let Err(e) = spawn_pane(sc) {
            if !(*sc).flags.intersects(SPAWN_RESPAWN)
                && let Some(wl) = (*sc).wl
            {
                winlink_remove(wl);
            }
            return Err(e);
        }

        // Set the name of the new window.
        if !(*sc).flags.intersects(SPAWN_RESPAWN) {
            if !(*sc).name.is_null() {
                // The command expanded and cleaned the name (3.8).
                (*w).name = Some(cstr_to_string_lossy((*sc).name));
                options_set_number((*w).options, "automatic-rename", 0);
            } else {
                (*w).name = Some(default_window_name(w));
            }
            window_set_fill_cells(w);
        }

        // Switch to the new window if required.
        if !(*sc).flags.intersects(SPAWN_DETACHED) {
            session_select(s, winlink_of((*sc).wl).idx);
        }

        // Fire notification if new window.
        if !(*sc).flags.intersects(SPAWN_RESPAWN) {
            events_fire_window("window-created", w);
            events_fire_winlink("window-linked", winlink_of((*sc).wl));
        }

        session_group_synchronize_from(s);
        Ok((*sc).wl.expect("winlink"))
    }
}

/// Fires pane-created, with the pane's command and directory and whether it
/// was created empty or respawned.
///
/// # Safety
/// `sc` must be a valid spawn context with a valid winlink, `wp` a valid
/// pane in a valid window.
unsafe fn spawn_fire_pane_created(sc: *mut SpawnContext, wp: *mut WindowPane) {
    unsafe {
        let wl = winlink_of((*sc).wl);
        let mut fs: CmdFindState = zeroed();
        cmd_find_from_winlink_pane(&raw mut fs, wl, wp, CmdFindFlags::empty());
        let mut payload = crate::events::Payload::new();
        payload.set_target(crate::events::payload_target(&raw const fs));
        if let Some(s) = (*sc).s.and_then(|id| session_from_id(id)) {
            payload.set("session", crate::events::payload_session(s));
        }
        if let Some(w) = (*wp).window.and_then(|id| window_from_id(id)) {
            payload.set("window", crate::events::payload_window(w));
        }
        payload.set_int("window_index", wl.idx);
        payload.set("pane", crate::events::payload_pane(wp));

        let cmd = cmd_stringify_argv(&(*wp).argv);
        if !cmd.is_empty() {
            payload.set_string("pane_command", cmd);
        } else if let Some(shell) = &(*wp).shell {
            payload.set_string("pane_command", shell.to_string_lossy());
        }
        if let Some(cwd) = &(*wp).cwd {
            payload.set_string("pane_current_path", cwd.to_string_lossy());
        }
        payload.set_int("created_empty", (*sc).flags.intersects(SPAWN_EMPTY) as i32);
        payload.set_int("created_respawn", (*sc).flags.intersects(SPAWN_RESPAWN) as i32);
        crate::events::events_fire("pane-created", payload, null_mut());
    }
}

pub unsafe fn spawn_pane(sc: *mut SpawnContext) -> Result<NonNull<WindowPane>, String> {
    unsafe {
        let item = (*sc).item;
        let s = (*sc).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut());
        // Without an item (the editor) the target session is the spawn's
        // and the client its own.
        let (target_s, c) = if item.is_null() {
            (s, (*sc).tc.and_then(|id| client_from_id(id)).unwrap_or(null_mut()))
        } else {
            let target = cmdq_get_target(item);
            ((*target).s.and_then(|id| session_from_id(id)).unwrap_or(null_mut()), cmdq_get_client(item))
        };
        let w = winlink_window(winlink_of((*sc).wl));
        let new_wp: *mut WindowPane;
        let mut child: Environ;
        let cwd: Option<Vec<u8>>;
        let mut idx: u32 = 0;
        let mut now: libc::termios = zeroed();
        let hlimit: u32;
        let mut ws: libc::winsize = zeroed();
        let mut set: libc::sigset_t = zeroed();
        let mut oldset: libc::sigset_t = zeroed();
        let key: KeyCode;

        let wp0 = pane_ptr_from_id((*sc).wp0);
        'complete: {
            spawn_log("spawn_pane", sc);

            if (*sc).flags.intersects(SpawnFlags::SPAWN_MODAL) {
                if !(*sc).flags.intersects(SPAWN_FLOATING) {
                    return Err("modal pane must be floating".into());
                }
                if (*w).state.modal.is_some() {
                    return Err("window already has a modal pane".into());
                }
            }

            if !(*sc).cwd.is_null() {
                // The directory may have bytes that are not UTF-8.
                let dir = if item.is_null() {
                    CStr::from_ptr((*sc).cwd.cast()).to_bytes().to_vec()
                } else {
                    format_single_bytes(item, (*sc).cwd, c, target_s, None, null_mut()).into_bytes()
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
            } else if !(*sc).flags.intersects(SPAWN_RESPAWN) {
                use std::os::unix::ffi::OsStringExt;
                cwd = Some(server_client_get_cwd(c, target_s).into_os_string().into_vec());
            } else {
                cwd = None;
            }

            // If we are respawning then get rid of the old process. Otherwise
            // either create a new cell or assign to the one we are given.
            hlimit = options_get_number_((*s).options, "history-limit") as u32;
            if (*sc).flags.intersects(SPAWN_RESPAWN) {
                if (*wp0).fd != -1 && !(*sc).flags.intersects(SPAWN_KILL) {
                    window_pane_index(wp0, &raw mut idx);
                    let msg = format!(
                        "pane {}:{}.{} still active",
                        (*s).name,
                        winlink_of((*sc).wl).idx,
                        idx
                    );
                    return Err(msg);
                }
                if (*wp0).fd != -1 {
                    (*wp0).event_read = None;
                    (*wp0).event_write = None;
                    close((*wp0).fd);
                }
                window_pane_clear_modes(wp0);
                (*wp0).term.base.reinit();
                input_free_pane(wp0);
                new_wp = wp0;
                (*new_wp).flags &=
                    !(WindowPaneFlags::PANE_STATUSREADY | WindowPaneFlags::PANE_STATUSDRAWN);
            } else if let Some(lc) = (*sc).lc {
                new_wp = window_add_pane(w, wp0, hlimit, (*sc).flags);
                layout_assign_pane(lc, new_wp, (*sc).flags.intersects(SPAWN_ZOOM));
            } else {
                new_wp = window_add_pane(w, null_mut(), hlimit, (*sc).flags);
                layout_init(w, new_wp);
            }
            if (*sc).flags.intersects(SPAWN_FLOATING)
                && let Some(lc) = (*w).state.layout.pane_cell(PaneId((*new_wp).id))
            {
                (*w).state.layout.set_floating(lc, true);
            }
            if (*sc).flags.intersects(SPAWN_FLOATOVERZOOM) {
                (*new_wp).flags |= WindowPaneFlags::PANE_FLOATOVERZOOM;
            }

            // Now we have a pane with nothing running in it ready for the new
            // process. Work out the command and arguments and store the working
            // directory.
            let argv: Vec<CString> = if (*sc).argv.is_empty() && !(*sc).flags.intersects(SPAWN_RESPAWN) {
                let cmd = options_get_string_((*s).options, "default-command");
                if !cmd.is_null() && *cmd != b'\0' {
                    vec![CStr::from_ptr(cmd.cast()).to_owned()]
                } else {
                    Vec::new()
                }
            } else {
                (*sc).argv.clone()
            };
            if let Some(cwd) = cwd {
                (*new_wp).cwd = Some(path_from_bytes(&cwd));
            }

            // Replace the stored arguments if there are new ones. If not, the
            // existing ones will be used (they will only exist for respawn).
            if !argv.is_empty() {
                (*new_wp).argv = argv;
            }

            // Create an environment for this pane.
            child = environ_for_session(s, false);
            if let Some(extra) = &(*sc).environ {
                child.copy_from(extra);
            }
            child.set(
                b"TMUX_PANE",
                format!("%{}", (*new_wp).id),
                EnvironFlags::empty(),
            );

            // Then the PATH environment variable. The session one is replaced from
            // the client if there is one because otherwise running "tmux new
            // myprogram" wouldn't work if myprogram isn't in the session's path.
            if !c.is_null() && client_get_session(c).is_null() {
                // only unattached clients
                if let Some(value) = (*c).environ.value(b"PATH") {
                    child.set(b"PATH", value, EnvironFlags::empty());
                }
            }
            if child.find(b"PATH").is_none() {
                child.set(
                    b"PATH",
                    std::ffi::CStr::from_ptr(_PATH_DEFPATH.cast()).to_bytes(),
                    EnvironFlags::empty(),
                );
            }

            // Then the shell. If respawning, use the old one.
            if !(*sc).flags.intersects(SPAWN_RESPAWN) {
                let mut tmp = options_get_string_((*s).options, "default-shell");
                if !checkshell_(tmp) {
                    tmp = _PATH_BSHELL;
                }
                (*new_wp).shell = Some(PathBuf::from(
                    std::ffi::CStr::from_ptr(tmp.cast())
                        .to_string_lossy()
                        .into_owned(),
                ));
            }
            let shell_display = (*new_wp).shell.as_deref().map(|p| p.display().to_string()).unwrap_or_default();
            let shell_bytes = (*new_wp)
                .shell
                .as_deref()
                .map(|p| p.as_os_str().as_bytes())
                .unwrap_or_default();
            child.set(b"SHELL", shell_bytes, EnvironFlags::empty());

            // Log the arguments we are going to use.
            log_debug!("spawn_pane: shell={}", shell_display);
            if !(*new_wp).argv.is_empty() {
                let cp = cmd_stringify_argv(&(*new_wp).argv);
                log_debug!("spawn_pane: cmd={}", cp);
            }
            log_debug!("spawn_pane: cwd={}", (*new_wp).cwd.as_deref().map(|p| p.display().to_string()).unwrap_or_default());
            cmd_log_argv!(&(*new_wp).argv, "spawn_pan");
            environ_log!(&child, "spawn_pan: environment ");

            // Initialize the window size.
            memset0(&raw mut ws);
            ws.ws_col = screen_size_x(&raw mut (*new_wp).term.base) as u16;
            ws.ws_row = screen_size_y(&raw mut (*new_wp).term.base) as u16;
            ws.ws_xpixel = ((*w).state.xpixel * ws.ws_col as u32) as u16;
            ws.ws_ypixel = ((*w).state.ypixel * ws.ws_row as u32) as u16;

            // Block signals until fork has completed.
            sigfillset(&raw mut set);
            sigprocmask(SIG_BLOCK, &raw mut set, &raw mut oldset);

            // If the command is empty, don't fork a child process.
            if (*sc).flags.intersects(SPAWN_EMPTY) {
                (*new_wp).flags |= WindowPaneFlags::PANE_EMPTY;
                (*new_wp).term.base.mode &= !ModeFlag::MODE_CURSOR;
                (*new_wp).term.base.mode |= ModeFlag::MODE_CRLF;
                break 'complete;
            }
            // A pane respawned with a program is not empty any more.
            (*new_wp).flags &= !WindowPaneFlags::PANE_EMPTY;

            // Change to the new working directory before forking and back
            // in the parent afterwards. Changing it in the child would race
            // with pane_current_path reading the child's directory. Like
            // C, do not move if the current directory cannot be found,
            // since there would be nothing to go back to.
            let home = find_home().and_then(|h| h.to_str().ok());
            let old_cwd = std::env::current_dir().ok();
            let actual_cwd: Option<PathBuf> = old_cwd.as_ref().and_then(|_| {
                [(*new_wp).cwd.clone(), home.map(PathBuf::from), Some(PathBuf::from("/"))]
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
                (*new_wp).argv.iter().map(|arg| arg.as_ptr().cast()).chain(std::iter::once(null())).collect();

            // Fork the new process.
            (*new_wp).pid = fdforkpty(
                ptm_fd(),
                &raw mut (*new_wp).fd,
                (*new_wp).tty.as_mut_ptr(),
                null_mut(),
                &raw mut ws,
            );
            if (*new_wp).pid == -1 {
                let msg = format!("fork failed: {}", strerror(errno!()));
                restore_cwd();
                (*new_wp).fd = -1;
                if !(*sc).flags.intersects(SPAWN_RESPAWN) {
                    window_remove_pane(w, new_wp);
                }
                sigprocmask(SIG_SETMASK, &raw mut oldset, null_mut());
                return Err(msg);
            }

            // In the parent process, everything is done now. Change the
            // working directory back.
            if (*new_wp).pid != 0 {
                restore_cwd();
                #[cfg(all(feature = "systemd", feature = "cgroups"))]
                {
                    // Move the child process into a new cgroup for systemd-oomd
                    // isolation.
                    let mut cg_cause: *mut u8 = null_mut();
                    if (systemd_move_pid_to_new_cgroup((*new_wp).pid, &raw mut cg_cause) < 0) {
                        log_debug!(
                            "{}: moving pane to new cgroup failed: {}",
                            _s(__func__),
                            _s(cg_cause)
                        );
                        ::libc::free(cg_cause.cast());
                    }
                }
                break 'complete;
            }

            // Child process. Set PWD to the working directory.
            if let Some(dir) = &actual_cwd {
                child.set(b"PWD", dir.as_os_str().as_bytes(), EnvironFlags::empty());
            }

            // Update terminal escape characters from the session if available and
            // force VERASE to tmux's backspace.
            if tcgetattr(STDIN_FILENO, &raw mut now) != 0 {
                _exit(1);
            }
            if let Some(ref tio) = (*s).tio {
                copy_control_chars(&mut now, tio);
            }
            key = options_get_number_(GLOBAL_OPTIONS, "backspace") as u64;
            if key >= 0x7f {
                now.c_cc[VERASE] = b'\x7f';
            } else {
                now.c_cc[VERASE] = key as u8;
            }
            // Set IUTF8 where the system has it, as tmux's #ifdef IUTF8 does.
            #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
            {
                now.c_iflag |= crate::libc::IUTF8;
            }
            if tcsetattr(STDIN_FILENO, TCSANOW, &now) != 0 {
                _exit(1);
            }

            // Clean up file descriptors and signals and update the environment.
            proc_clear_signals(SERVER_PROC, 1);
            closefrom(STDERR_FILENO + 1);
            sigprocmask(SIG_SETMASK, &raw mut oldset, null_mut());
            proc_unblock_signals();
            log_close();
            environ_push(&child);

            // If given multiple arguments, use execvp(), with the
            // pointers made before the fork.
            if (*new_wp).argv.len() > 1 {
                execvp(argvp[0].cast(), argvp.as_ptr().cast());
                _exit(1);
            }

            // If one argument, pass it to $SHELL -c. Otherwise create a login
            // shell.
            let shell = {
                use std::os::unix::ffi::OsStrExt;
                (*new_wp).shell.as_deref().unwrap().as_os_str().as_bytes()
            };
            let shell_c = CString::new(shell).unwrap();
            if let [tmp] = (*new_wp).argv.as_slice() {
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

        // complete:
        #[cfg(feature = "utempter")]
        {
            if !(*new_wp).flags.intersects(window_pane_flags::PANE_EMPTY) {
                let cp = CString::new(format!("tmux({}).%{}", std::process::id(), (*new_wp).id)).unwrap();
                utempter_add_record((*new_wp).fd, cp.as_ptr());
                kill(std::process::id() as i32, SIGCHLD);
            }
        }

        (*new_wp).flags &= !WindowPaneFlags::PANE_EXITED;

        sigprocmask(SIG_SETMASK, &raw mut oldset, null_mut());
        window_pane_set_event(new_wp);

        drop(child);
        spawn_fire_pane_created(sc, new_wp);

        if (*sc).flags.intersects(SPAWN_RESPAWN) {
            return Ok(NonNull::new(new_wp).unwrap());
        }
        let notify = i32::from(!(*sc).flags.intersects(SPAWN_NONOTIFY));
        if (*sc).flags.intersects(SpawnFlags::SPAWN_MODAL) {
            // The pane active now is active again when the modal one goes.
            (*w).state.modal_last = (*w).state.active;
            (*w).state.modal = Some(PaneId((*new_wp).id));
            window_redraw_active_switch(w, new_wp);
            window_set_active_pane(w, new_wp, notify);
        } else if (!(*sc).flags.intersects(SPAWN_DETACHED) || (*w).state.active.is_none())
            && (*w).state.modal.is_none()
        {
            window_set_active_pane(w, new_wp, notify);
        }
        if !(*sc).flags.intersects(SPAWN_NONOTIFY) {
            events_fire_window("window-layout-changed", w);
        }

        Ok(NonNull::new(new_wp).unwrap())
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
    path: std::path::PathBuf,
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
/// # Safety
/// `s` must be a valid screen.
pub unsafe fn spawn_draw_editor_waiting(s: *mut Screen, editor: Option<Editor>) {
    unsafe {
        let Some(editor) = editor else {
            return;
        };
        let (sx, sy) = ((*s).grid.sx, (*s).grid.sy);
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
        let mut ctx = ScreenWriteCtx::new();
        screen_write_start(&raw mut ctx, s);
        screen_write_cursormove(&raw mut ctx, x as i32, y as i32, 0);
        screen_write_box(&raw mut ctx, box_w, box_h, BoxLines::Default, &raw const gc, None);
        screen_write_cursormove(&raw mut ctx, x as i32 + 1, y as i32 + 1, 0);
        screen_write_clearcharacter(&raw mut ctx, box_w - 2, gc.bg.raw() as u32);
        screen_write_cursormove(&raw mut ctx, text_x as i32, y as i32 + 1, 0);
        screen_write_nputs!(&raw mut ctx, (box_w - 2) as isize, &raw const gc, "{}", text);
        screen_write_stop(&raw mut ctx);
    }
}

/// The editor in pane `wp`, the pane of an [`Editor`] if it is still
/// there, is done without telling anyone (`spawn_cancel_editor`): its
/// file still goes when it does.
pub fn spawn_cancel_editor(wp: Option<&mut WindowPane>) {
    if let Some(es) = wp.and_then(|wp| wp.editor.as_mut()) {
        es.done = None;
    }
}

/// The editor of pane `wp` is done, because its process exited or the
/// pane goes (`spawn_editor_finish`). With exit status 0 its text is
/// passed on, else None. The file is removed.
pub fn spawn_editor_finish(wp: &mut WindowPane) {
    let Some(es) = wp.editor.take() else {
        return;
    };
    let mut status = 128 + SIGHUP;
    if wp.flags.intersects(WindowPaneFlags::PANE_STATUSREADY) {
        if WIFEXITED(wp.status) {
            status = WEXITSTATUS(wp.status);
        } else if WIFSIGNALED(wp.status) {
            status = WTERMSIG(wp.status) + 128;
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
pub unsafe fn spawn_editor(c: *mut Client, buf: &[u8], done: EditorDone) -> Option<Editor> {
    unsafe {
        // A key with no client (send-keys from a file) opens nothing.
        if c.is_null() {
            return None;
        }
        let s = client_get_session(c);
        if s.is_null() {
            return None;
        }
        let wl = (*s).curw_id();
        let w = winlink_window(wl);
        if (*w).state.modal.is_some() {
            return None;
        }

        let editor = options_get_string_(GLOBAL_OPTIONS, "editor");
        let mut template = *b"/tmp/tmux.XXXXXXXX\0";
        let fd = crate::libc::mkstemp(template.as_mut_ptr().cast());
        if fd == -1 {
            return None;
        }
        let path = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&template[..template.len() - 1]));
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

        let (wsx, wsy) = ((*w).state.sx, (*w).state.sy);
        let (sx, sy) = (wsx * 9 / 10, wsy * 9 / 10);
        let g = layout::tree::Geometry { sx, sy, xoff: (wsx / 2 - sx / 2) as i32, yoff: (wsy / 2 - sy / 2) as i32 };
        window_push_zoom(w, false, true);
        let lc = (*w).state.layout.floating_pane(None, g);

        let cmd = CString::new(format!("{} {}", _s(editor), es.path.display())).unwrap_or_default();
        let mut sc = SpawnContext::new();
        sc.s = Some((*s).sid());
        sc.wl = wl;
        sc.tc = Some((*c).id);
        sc.wp0 = (*w).state.active;
        sc.lc = Some(lc);
        sc.argv = vec![cmd];
        sc.environ = Some(Box::new(Environ::new()));
        sc.idx = -1;
        sc.cwd = c!("/tmp/");
        sc.flags = SPAWN_FLOATING | SpawnFlags::SPAWN_MODAL | SPAWN_FLOATOVERZOOM;

        let spawned = spawn_pane(&raw mut sc);
        window_pop_zoom(w);
        let Ok(wp) = spawned else {
            let _ = std::fs::remove_file(&es.path);
            return None;
        };
        let wp = wp.as_ptr();
        options_set_number((*wp).options, "remain-on-exit", 0);
        (*wp).editor = Some(es);
        Some(Editor { pane: PaneId((*wp).id), pid: (*wp).pid })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KEYC_META;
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
