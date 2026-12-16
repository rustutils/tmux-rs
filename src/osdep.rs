// Copyright (c) 2009 Nicholas Marriott <nicholas.marriott@gmail.com>
// Copyright (c) 2009 Joshua Elsasser <josh@elsasser.org>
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
use tmux_event::{EventBase, event_init};

use crate::libc;
use crate::libc::pid_t;

/// The name of the foreground process of the terminal `fd`: the first
/// word of its command line. None when there is none.
///
/// # Safety
/// Takes `_tty` as the other platforms do; it is not read here.
#[cfg(target_os = "linux")]
pub unsafe fn osdep_get_name(fd: i32, _tty: *const u8) -> Option<Vec<u8>> {
    // SAFETY: tcgetpgrp only queries the descriptor.
    let pgrp = unsafe { libc::tcgetpgrp(fd) };
    if pgrp == -1 {
        return None;
    }
    let mut cmdline = std::fs::read(format!("/proc/{pgrp}/cmdline")).ok()?;
    let end = cmdline.iter().position(|&b| b == 0).unwrap_or(cmdline.len());
    cmdline.truncate(end);
    Some(cmdline)
}

/// The working directory of the foreground process group of the terminal
/// `fd`, falling back to the session leader.
#[cfg(target_os = "linux")]
pub fn osdep_get_cwd(fd: i32) -> Option<std::path::PathBuf> {
    // SAFETY: tcgetpgrp only queries the descriptor.
    let pgrp = unsafe { libc::tcgetpgrp(fd) };
    if pgrp == -1 {
        return None;
    }
    if let Ok(cwd) = std::fs::read_link(format!("/proc/{pgrp}/cwd")) {
        return Some(cwd);
    }

    let mut sid: pid_t = 0;
    // SAFETY: TIOCGSID writes one pid_t to the pointer, which is valid.
    if unsafe { libc::ioctl(fd, libc::TIOCGSID, &raw mut sid) } != -1 {
        return std::fs::read_link(format!("/proc/{sid}/cwd")).ok();
    }
    None
}

#[cfg(target_os = "linux")]
pub unsafe fn osdep_event_init() -> *mut EventBase {
    unsafe {
        // On Linux, epoll doesn't work on /dev/null (yes, really).
        std::env::set_var("EVENT_NOEPOLL", "1");

        let base = event_init();

        std::env::remove_var("EVENT_NOEPOLL");

        base
    }
}

// osdep darwin

#[cfg(target_os = "macos")]
pub unsafe fn osdep_get_name(fd: i32, _tty: *const u8) -> Option<Vec<u8>> {
    // note only bothering to port the version for > Mac OS X 10.7 SDK or later
    unsafe {
        use libc::proc_pidinfo;

        let mut bsdinfo: proc_bsdshortinfo = std::mem::zeroed();
        let pgrp: pid_t = libc::tcgetpgrp(fd);
        if pgrp == -1 {
            return None;
        }

        const PROC_PIDT_SHORTBSDINFO: i32 = 13;
        // abi compatible version of struct defined in sys/proc_info.h
        #[repr(C)]
        #[expect(non_camel_case_types, reason = "mirrors the struct in sys/proc_info.h")]
        struct proc_bsdshortinfo {
            padding1: [u32; 4],
            pbsi_comm: [u8; 16],
            padding2: [u32; 8],
        }

        let ret = proc_pidinfo(
            pgrp,
            PROC_PIDT_SHORTBSDINFO as _,
            0,
            (&raw mut bsdinfo).cast(),
            size_of::<proc_bsdshortinfo>() as _,
        );
        if ret == size_of::<proc_bsdshortinfo>() as _ && bsdinfo.pbsi_comm[0] != b'\0' {
            let comm = &bsdinfo.pbsi_comm;
            let end = comm.iter().position(|&b| b == 0).unwrap_or(comm.len());
            return Some(comm[..end].to_vec());
        }
        None
    }
}

/// The working directory of the foreground process group of the terminal
/// `fd`.
#[cfg(target_os = "macos")]
pub fn osdep_get_cwd(fd: i32) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStrExt;

    // SAFETY: tcgetpgrp only queries the descriptor.
    let pgrp: pid_t = unsafe { libc::tcgetpgrp(fd) };
    if pgrp == -1 {
        return None;
    }

    // SAFETY: an all zero proc_vnodepathinfo is valid, and proc_pidinfo
    // writes at most the size it is given.
    let (ret, pathinfo) = unsafe {
        let mut pathinfo: libc::proc_vnodepathinfo = std::mem::zeroed();
        let ret = libc::proc_pidinfo(
            pgrp,
            libc::PROC_PIDVNODEPATHINFO as _,
            0,
            (&raw mut pathinfo).cast(),
            size_of::<libc::proc_vnodepathinfo>() as _,
        );
        (ret, pathinfo)
    };
    if ret != size_of::<libc::proc_vnodepathinfo>() as i32 {
        return None;
    }
    let path = &pathinfo.pvi_cdir.vip_path;
    // SAFETY: vip_path is a fixed size array of c_char, viewed as bytes.
    let bytes: &[u8] = unsafe { std::slice::from_raw_parts(path.as_ptr().cast(), size_of_val(path)) };
    let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    Some(std::ffi::OsStr::from_bytes(&bytes[..len]).into())
}

#[cfg(target_os = "macos")]
pub unsafe fn osdep_event_init() -> *mut EventBase {
    unsafe {
        // On OS X, kqueue and poll are both completely broken and don't
        // work on anything except socket file descriptors (yes, really).
        std::env::set_var("EVENT_NOKQUEUE", "1");
        std::env::set_var("EVENT_NOPOLL", "1");

        let base: *mut EventBase = event_init();

        std::env::remove_var("EVENT_NOKQUEUE");
        std::env::remove_var("EVENT_NOPOLL");

        base
    }
}

// osdep freebsd

/// Of two processes on a terminal, the one that is more likely the one
/// the user is looking at: runnable, then stopped, then busier, then
/// asleep for less time, then by name, then the newer.
#[cfg(target_os = "freebsd")]
fn osdep_cmp_procs<'a>(p1: &'a libc::kinfo_proc, p2: &'a libc::kinfo_proc) -> &'a libc::kinfo_proc {
    let runnable = |p: &libc::kinfo_proc| p.ki_stat == libc::SRUN || p.ki_stat == libc::SIDL;
    let stopped = |p: &libc::kinfo_proc| p.ki_stat == libc::SSTOP || p.ki_stat == libc::SZOMB;
    let comm = |p: &libc::kinfo_proc| {
        let bytes: Vec<u8> = p.ki_comm.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
        bytes
    };

    if runnable(p1) != runnable(p2) {
        return if runnable(p1) { p1 } else { p2 };
    }
    if stopped(p1) != stopped(p2) {
        return if stopped(p1) { p1 } else { p2 };
    }
    if p1.ki_estcpu != p2.ki_estcpu {
        return if p1.ki_estcpu > p2.ki_estcpu { p1 } else { p2 };
    }
    if p1.ki_slptime != p2.ki_slptime {
        return if p1.ki_slptime < p2.ki_slptime { p1 } else { p2 };
    }
    match comm(p1).cmp(&comm(p2)) {
        std::cmp::Ordering::Less => return p1,
        std::cmp::Ordering::Greater => return p2,
        std::cmp::Ordering::Equal => (),
    }
    if p1.ki_pid > p2.ki_pid { p1 } else { p2 }
}

/// The name of the process in the foreground on the terminal `fd`, whose
/// device is `tty`: of the processes in its foreground process group on
/// that terminal, the one `osdep_cmp_procs` picks.
#[cfg(target_os = "freebsd")]
pub unsafe fn osdep_get_name(fd: i32, tty: *const u8) -> Option<Vec<u8>> {
    unsafe {
        let mut sb: libc::stat = std::mem::zeroed();
        if libc::stat(tty.cast(), &raw mut sb) == -1 {
            return None;
        }
        let pgrp = libc::tcgetpgrp(fd);
        if pgrp == -1 {
            return None;
        }
        let mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PGRP, pgrp];

        let procs: Vec<libc::kinfo_proc> = loop {
            let mut len: usize = 0;
            if libc::sysctl(mib.as_ptr(), 4, std::ptr::null_mut(), &raw mut len, std::ptr::null(), 0) == -1 {
                return None;
            }
            // Room for processes that start between the two calls.
            let count = (len * 5 / 4).div_ceil(size_of::<libc::kinfo_proc>());
            let mut buf: Vec<libc::kinfo_proc> = Vec::with_capacity(count);
            len = count * size_of::<libc::kinfo_proc>();
            if libc::sysctl(mib.as_ptr(), 4, buf.as_mut_ptr().cast(), &raw mut len, std::ptr::null(), 0) == -1 {
                if errno!() == libc::ENOMEM {
                    continue;
                }
                return None;
            }
            // The kernel filled len bytes of whole entries.
            buf.set_len(len / size_of::<libc::kinfo_proc>());
            break buf;
        };

        let mut best: Option<&libc::kinfo_proc> = None;
        for p in &procs {
            if p.ki_tdev != sb.st_rdev {
                continue;
            }
            best = Some(match best {
                None => p,
                Some(b) => osdep_cmp_procs(p, b),
            });
        }
        match best {
            Some(p) => Some(std::ffi::CStr::from_ptr(p.ki_comm.as_ptr()).to_bytes().to_vec()),
            None => None,
        }
    }
}

/// The working directory of the foreground process group of the terminal
/// `fd`. 3.8 falls back to `kinfo_getfile` on kernels without
/// `KERN_PROC_CWD` (before FreeBSD 9), which this leaves out.
#[cfg(target_os = "freebsd")]
pub fn osdep_get_cwd(fd: i32) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStrExt;

    // SAFETY: tcgetpgrp only queries the descriptor.
    let pgrp = unsafe { libc::tcgetpgrp(fd) };
    if pgrp == -1 {
        return None;
    }
    let mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_CWD, pgrp];
    // SAFETY: an all zero kinfo_file is valid, and sysctl writes at most
    // len bytes into it.
    let info = unsafe {
        let mut info: libc::kinfo_file = std::mem::zeroed();
        let mut len = size_of::<libc::kinfo_file>();
        if libc::sysctl(mib.as_ptr(), 4, (&raw mut info).cast(), &raw mut len, std::ptr::null(), 0) == -1 {
            return None;
        }
        info
    };
    let path: Vec<u8> = info.kf_path.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    Some(std::ffi::OsStr::from_bytes(&path).into())
}

#[cfg(target_os = "freebsd")]
pub unsafe fn osdep_event_init() -> *mut EventBase {
    unsafe {
        // On some versions of FreeBSD, kqueue doesn't work properly on
        // tty file descriptors.
        std::env::set_var("EVENT_NOKQUEUE", "1");

        let base = event_init();

        std::env::remove_var("EVENT_NOKQUEUE");

        base
    }
}
