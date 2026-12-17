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
use std::borrow::Cow;
use std::ffi::{CStr, CString};
use std::mem::zeroed;
use std::os::unix::ffi::{OsStrExt, OsStringExt as _};
use std::path::PathBuf;
use std::ptr::{NonNull, null_mut};
use std::sync::{OnceLock, atomic};

use tmux_log::log_add_level;

use crate::cfg::{CFG_FILES, CFG_QUIET};
use crate::client::client_main;
use crate::compat::S_ISDIR;
use crate::compat::fdforkpty::getptmfd;
use crate::compat::getprogname::getprogname;
use crate::environ::{EnvironFlags, global_environ_put, global_environ_set, global_environ_value};
use crate::ffi::c;
use crate::keys::bindings::ModeKey;
use crate::libc::{
    CLOCK_MONOTONIC, CLOCK_REALTIME, CODESET, EEXIST, F_GETFL, F_SETFL, LC_CTYPE,
    LC_TIME, O_NONBLOCK, S_IRWXO, S_IRWXU, X_OK, access, clock_gettime, environ, errno, fcntl,
    getpwuid, getuid, lstat, mkdir, nl_langinfo, setlocale, stat, strerror, timespec, uid_t,
    tzset,
};
use crate::options::store::{OPTIONS_TABLE_SERVER, OPTIONS_TABLE_SESSION, OPTIONS_TABLE_WINDOW};
use crate::options::table::OPTIONS_TABLE;
use crate::options::{Options, options_create, options_set_string};
use crate::server::client::ClientFlag;
use crate::timestamp::Timestamp;
use crate::tty::features;

macro_rules! env_or {
    ($key:literal, $default:expr) => {
        match std::option_env!($key) {
            Some(value) => value,
            None => $default,
        }
    };
}
pub const TMUX_VERSION: &str = env_or!("TMUX_VERSION", env!("CARGO_PKG_VERSION"));
pub const TMUX_CONF: &str = env_or!(
    "TMUX_CONF",
    "/etc/tmux.conf:~/.tmux.conf:$XDG_CONFIG_HOME/tmux/tmux.conf:~/.config/tmux/tmux.conf"
);
pub const TMUX_SOCK: &str = env_or!("TMUX_SOCK", "$TMUX_TMPDIR:/tmp/");
pub const TMUX_TERM: &str = env_or!("TMUX_TERM", "screen");
pub const TMUX_LOCK_CMD: &str = env_or!("TMUX_LOCK_CMD", "lock -np");

pub static mut GLOBAL_OPTIONS: *mut Options = null_mut();
pub static mut GLOBAL_S_OPTIONS: *mut Options = null_mut();
pub static mut GLOBAL_W_OPTIONS: *mut Options = null_mut();

/// When the server started, set once by [`server_start`].
pub static START_TIME: OnceLock<Timestamp> = OnceLock::new();

/// The server socket path, set once by [`tmux_main`].
static SOCKET_PATH: OnceLock<CString> = OnceLock::new();

/// The pty master device opened at startup, set once by [`tmux_main`].
static PTM_FD: OnceLock<i32> = OnceLock::new();

/// The command given with -c, set once by [`tmux_main`].
static SHELL_COMMAND: OnceLock<CString> = OnceLock::new();

/// The server socket path, empty before [`tmux_main`] has set it.
pub fn socket_path() -> &'static CStr {
    SOCKET_PATH.get().map_or(c"", CString::as_c_str)
}

/// The address of the Unix socket at `path`. A path that does not fit in
/// `sun_path` with its NUL is ENAMETOOLONG, as 3.8 checks it after
/// `strlcpy`.
pub fn socket_addr(path: &CStr) -> rustix::io::Result<rustix::net::SocketAddrUnix> {
    let sun_path = size_of::<::libc::sockaddr_un>() - std::mem::offset_of!(::libc::sockaddr_un, sun_path);
    if path.to_bytes().len() >= sun_path {
        return Err(rustix::io::Errno::NAMETOOLONG);
    }
    rustix::net::SocketAddrUnix::new(path)
}

/// The pty master device for forkpty, or -1 before [`tmux_main`] opened it.
pub fn ptm_fd() -> i32 {
    PTM_FD.get().copied().unwrap_or(-1)
}

/// The shell command given with -c, if any.
pub fn shell_command() -> Option<&'static CStr> {
    SHELL_COMMAND.get().map(CString::as_c_str)
}

pub fn usage() -> ! {
    eprintln!(
        "usage: tmux-rs [-2CDlNuVv] [-c shell-command] [-f file] [-L socket-name]\n               [-S socket-path] [-T features] [command [flags]]\n"
    );
    std::process::exit(1)
}

unsafe fn getshell() -> Cow<'static, CStr> {
    unsafe {
        if let Ok(shell) = std::env::var("SHELL")
            && let shell = CString::new(shell).unwrap()
            && checkshell(Some(&shell))
        {
            return Cow::Owned(shell);
        }

        if let Some(pw) = NonNull::new(getpwuid(getuid()))
            && !(*pw.as_ptr()).pw_shell.is_null()
            && checkshell(Some(CStr::from_ptr((*pw.as_ptr()).pw_shell)))
        {
            return Cow::Owned(CStr::from_ptr((*pw.as_ptr()).pw_shell).to_owned());
        }

        Cow::Borrowed(c"/bin/sh")
    }
}

/// Whether `shell` is a shell tmux can run: an absolute path to an
/// executable that is not tmux itself.
pub fn checkshell(shell: Option<&CStr>) -> bool {
    let Some(shell) = shell else {
        return false;
    };
    if shell.to_bytes().first() != Some(&b'/') {
        return false;
    }
    // SAFETY: `shell` is a C string.
    !areshell(shell) && unsafe { access(shell.as_ptr().cast(), X_OK) == 0 }
}

/// `shell` if [`checkshell`] accepts it, else /bin/sh.
pub fn shell_or_default(shell: &CStr) -> &CStr {
    if checkshell(Some(shell)) { shell } else { c"/bin/sh" }
}

/// Whether `shell`, after its last `/`, is this program's name (without a
/// login shell's `-`): tmux as the shell would start tmux again.
fn areshell(shell: &CStr) -> bool {
    let name = shell.to_bytes().rsplit(|&b| b == b'/').next().unwrap_or_default();
    // SAFETY: getprogname gives the program's name as a C string that
    // lives as long as the process.
    let progname = unsafe { CStr::from_ptr(getprogname().cast()) }.to_bytes();
    name == progname.strip_prefix(b"-").unwrap_or(progname)
}

/// `path` with a leading `~/` made the home directory and a leading
/// `$NAME` made the value of NAME in the global environment. None when
/// the home directory or the variable is not known.
fn expand_path(path: &[u8], home: Option<&CStr>) -> Option<CString> {
    if path.starts_with(b"~/") {
        let mut out = home?.to_bytes().to_vec();
        out.extend_from_slice(&path[1..]);
        return CString::new(out).ok();
    }

    if let Some(rest) = path.strip_prefix(b"$") {
        let (name, end) = match rest.iter().position(|&b| b == b'/') {
            Some(slash) => rest.split_at(slash),
            None => (rest, &b""[..]),
        };
        let mut out = global_environ_value(name)?;
        out.extend_from_slice(end);
        return CString::new(out).ok();
    }

    CString::new(path).ok()
}

/// Fills `paths` with the paths of the colon separated list `s`,
/// expanded and resolved, without duplicates. A path that cannot be
/// resolved is left out if `ignore_errors` is set and kept as it is
/// otherwise.
fn expand_paths(s: &str, paths: &mut Vec<CString>, ignore_errors: i32) {
    let home = find_home();
    let func = "expand_paths";

    paths.clear();

    for next in s.split(':') {
        let Some(expanded) = expand_path(next.as_bytes(), home) else {
            log_debug!("{func}: invalid path: {next}");
            continue;
        };

        let path = match std::path::Path::new(std::ffi::OsStr::from_bytes(expanded.to_bytes())).canonicalize() {
            Ok(resolved) => CString::new(resolved.into_os_string().into_vec()).unwrap(),
            Err(e) => {
                log_debug!("{func}: realpath(\"{}\") failed: {e}", expanded.to_string_lossy());
                if ignore_errors != 0 {
                    continue;
                }
                expanded
            }
        };

        if paths.contains(&path) {
            log_debug!("{func}: duplicate path: {}", path.to_string_lossy());
            continue;
        }

        paths.push(path);
    }
}

/// The path of the socket for `label` ("default" if none) in this
/// user's directory under the first usable socket directory, making
/// that directory if it is missing and checking its permissions.
fn make_label(label: Option<&CStr>) -> Result<CString, String> {
    let label = label.unwrap_or(c"default");
    // SAFETY: getuid cannot fail.
    let uid = unsafe { getuid() };

    let mut paths: Vec<CString> = Vec::new();
    expand_paths(TMUX_SOCK, &mut paths, 1);
    let Some(path) = paths.into_iter().next() else {
        return Err("no suitable socket path".to_string());
    };

    let mut base = path.into_bytes();
    base.extend_from_slice(format!("/tmux-rs-{uid}").as_bytes());
    let base = CString::new(base).unwrap();
    let shown = base.to_string_lossy();
    // SAFETY: base is a C string, and an all zero stat is valid.
    unsafe {
        let mut sb: stat = zeroed();
        if mkdir(base.as_ptr().cast(), S_IRWXU) != 0 && errno!() != EEXIST {
            return Err(format!("couldn't create directory {shown} ({})", strerror(errno!())));
        }
        if lstat(base.as_ptr().cast(), &raw mut sb) != 0 {
            return Err(format!("couldn't read directory {shown} ({})", strerror(errno!())));
        }
        if !S_ISDIR(sb.st_mode) {
            return Err(format!("{shown} is not a directory"));
        }
        if sb.st_uid != uid || (sb.st_mode & S_IRWXO) != 0 {
            return Err(format!("directory {shown} has unsafe permissions"));
        }
    }

    let mut out = base.into_bytes();
    out.push(b'/');
    out.extend_from_slice(label.to_bytes());
    Ok(CString::new(out).unwrap())
}

/// The argv[0] to run `shell` with: its last path component, after a
/// `-` for a login shell.
pub fn shell_argv0(shell: &[u8], is_login: bool) -> CString {
    let name = match shell.iter().rposition(|&b| b == b'/') {
        Some(slash) if slash + 1 < shell.len() => &shell[slash + 1..],
        _ => shell,
    };
    let mut argv0 = Vec::with_capacity(name.len() + 1);
    if is_login {
        argv0.push(b'-');
    }
    argv0.extend_from_slice(name);
    CString::new(argv0).unwrap_or_default()
}

pub unsafe fn setblocking(fd: i32, state: i32) {
    unsafe {
        let mut mode = fcntl(fd, F_GETFL);

        if mode != -1 {
            if state == 0 {
                mode |= O_NONBLOCK;
            } else {
                mode &= !O_NONBLOCK;
            }
            fcntl(fd, F_SETFL, mode);
        }
    }
}

/// The time in milliseconds for measuring intervals, from the monotonic
/// clock.
pub fn get_timer() -> u64 {
    // SAFETY: clock_gettime writes a timespec that lives on the stack
    // here, and a zeroed timespec is valid.
    unsafe {
        let mut ts: timespec = zeroed();
        // We want a timestamp in milliseconds suitable for time measurement,
        // so prefer the monotonic clock.
        if clock_gettime(CLOCK_MONOTONIC, &raw mut ts) != 0 {
            clock_gettime(CLOCK_REALTIME, &raw mut ts);
        }
        (ts.tv_sec as u64 * 1000) + (ts.tv_nsec as u64 / 1000000)
    }
}

pub fn find_cwd() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let pwd = std::env::var("PWD").ok().map(PathBuf::from);
    Some(choose_cwd(cwd, pwd))
}

/// Chooses between the working directory and `PWD`, as `find_cwd` in C
/// tmux does: `PWD` keeps the symbolic links of the path the user typed,
/// so it wins, but only when it leads to the working directory. A `PWD`
/// that is empty, missing or stale gives the working directory.
fn choose_cwd(cwd: PathBuf, pwd: Option<PathBuf>) -> PathBuf {
    let Some(pwd) = pwd.filter(|pwd| !pwd.as_os_str().is_empty()) else {
        return cwd;
    };
    match (pwd.canonicalize(), cwd.canonicalize()) {
        (Ok(resolved1), Ok(resolved2)) if resolved1 == resolved2 => pwd,
        _ => cwd,
    }
}

pub fn find_home() -> Option<&'static CStr> {
    // SAFETY: getpwuid returns null or a valid entry whose strings stay
    // valid until the next getpwuid call, and pw_dir is copied at once.
    // OnceLock runs the lookup only once.
    unsafe {
        static HOME: OnceLock<Option<CString>> = OnceLock::new();
        HOME.get_or_init(|| match std::env::var_os("HOME") {
            Some(home) if !home.is_empty() => CString::new(home.into_vec()).ok(),
            _ => NonNull::new(getpwuid(getuid()))
                .map(|pw| (*pw.as_ptr()).pw_dir)
                .filter(|dir| !dir.is_null())
                .map(|dir| CStr::from_ptr(dir).to_owned()),
        })
        .as_deref()
    }
}

/// The login name of `uid` from the password database, or `None` when
/// it has no entry.
pub fn user_name(uid: uid_t) -> Option<Vec<u8>> {
    // SAFETY: getpwuid returns null or an entry whose name stays valid
    // until the next getpwuid call, and the name is copied at once.
    unsafe {
        let name = (*NonNull::new(getpwuid(uid))?.as_ptr()).pw_name;
        (!name.is_null()).then(|| CStr::from_ptr(name).to_bytes().to_vec())
    }
}

pub fn getversion() -> &'static str {
    TMUX_VERSION
}

/// Entrypoint for tmux binary
///
/// # Safety
///
/// This code is work in progress. There is no guarantee that the code is safe.
/// This function should only be called by the tmux binary crate to start tmux.
/// `args` are the program's arguments, starting with its name.
#[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
pub unsafe fn tmux_main(args: Vec<std::ffi::OsString>) {
    std::panic::set_hook(Box::new(|_panic_info| {
        let backtrace = std::backtrace::Backtrace::capture();
        let err_str = format!("{backtrace:#?}");
        _ = std::fs::write("client-panic.txt", err_str);
    }));

    // Install the `log` crate adapter so that library code (including
    // extracted crates like `tmux-grid` and `tmux-utf8`) can use
    // `log::debug!` and `log::info!` and have it flow through our existing
    // log pipeline.
    tmux_log::log_install_logger();

    unsafe {
        let mut path: Option<CString> = None;
        let mut label: Option<CString> = None;
        let mut feat = features::Features::empty();
        let mut flags: ClientFlag = ClientFlag::empty();

        if setlocale(LC_CTYPE, c!("en_US.UTF-8")).is_null()
            && setlocale(LC_CTYPE, c!("C.UTF-8")).is_null()
        {
            if setlocale(LC_CTYPE, c!("")).is_null() {
                eprintln!("invalid LC_ALL, LC_CTYPE or LANG");
                std::process::exit(1);
            }
            let codeset = CStr::from_ptr(nl_langinfo(CODESET)).to_bytes();
            if !codeset.eq_ignore_ascii_case(b"UTF-8") && !codeset.eq_ignore_ascii_case(b"UTF8") {
                eprintln!("need UTF-8 locale (LC_CTYPE) but have {}", String::from_utf8_lossy(codeset));
                std::process::exit(1);
            }
        }

        setlocale(LC_TIME, c!(""));
        tzset();

        // A login shell is started with a name that begins with '-'.
        if args.first().is_some_and(|name| name.as_bytes().starts_with(b"-")) {
            flags = ClientFlag::LOGIN;
        }


        let mut var = environ;
        while !(*var).is_null() {
            global_environ_put(CStr::from_ptr((*var).cast()).to_bytes(), EnvironFlags::empty());
            var = var.add(1);
        }

        if let Some(cwd) = find_cwd() {
            global_environ_set(
                b"PWD",
                OsStrExt::as_bytes(cwd.as_os_str()),
                EnvironFlags::empty(),
            );
        }
        expand_paths(TMUX_CONF, &mut CFG_FILES.lock().unwrap(), 1);

        let cli = crate::cli::Cli::parse_args_or_exit(args);
        if cli.version {
            println!("tmux-rs {}", getversion());
            std::process::exit(0);
        }
        let bytes = |s: &std::ffi::OsString| OsStrExt::as_bytes(s.as_os_str()).to_vec();
        // The arguments come from C strings, so they hold no NUL.
        let cstring = |s: &std::ffi::OsString| CString::new(bytes(s)).expect("argument contains NUL");
        if cli.colours_256 {
            feat.add("256", b":,");
        }
        for features in &cli.features {
            feat.add(&features.to_string_lossy(), b":,");
        }
        let shell_command = cli.shell_command.as_ref().map(cstring);
        if cli.no_fork {
            flags |= ClientFlag::NOFORK;
        }
        match cli.control {
            0 => (),
            1 => flags |= ClientFlag::CONTROL,
            _ => flags |= ClientFlag::CONTROL | ClientFlag::CONTROLCONTROL,
        }
        if !cli.files.is_empty() {
            let mut files = CFG_FILES.lock().unwrap();
            files.clear();
            files.extend(cli.files.iter().map(cstring));
            CFG_QUIET.store(false, atomic::Ordering::Relaxed);
        }
        if cli.login {
            flags |= ClientFlag::LOGIN;
        }
        if let Some(name) = &cli.label {
            label = Some(cstring(name));
        }
        if cli.no_start_server {
            flags |= ClientFlag::NOSTARTSERVER;
        }
        if let Some(socket) = &cli.path {
            path = Some(cstring(socket));
        }
        if cli.utf8 {
            flags |= ClientFlag::UTF8;
        }
        for _ in 0..cli.verbose {
            log_add_level();
        }
        // The command is what is left of argv after the flags.
        let command: Vec<CString> = cli.command.iter().map(cstring).collect();

        if let Some(command) = shell_command {
            _ = SHELL_COMMAND.set(command);
        }
        if flags.intersects(ClientFlag::NOFORK) && !command.is_empty() {
            usage();
        }

        let fd = getptmfd();
        if fd == -1 {
            eprintln!("getptmfd failed!");
            std::process::exit(1);
        }
        _ = PTM_FD.set(fd);

        /*
        // TODO no pledge on linux
            if pledge("stdio rpath wpath cpath flock fattr unix getpw sendfd recvfd proc exec tty ps", null_mut()) != 0 {
                err(1, "pledge");
        }
        */

        // tmux is a UTF-8 terminal, so if TMUX is set, assume UTF-8.
        // Otherwise, if the user has set LC_ALL, LC_CTYPE or LANG to contain
        // UTF-8, it is a safe assumption that either they are using a UTF-8
        // terminal, or if not they know that output from UTF-8-capable
        // programs may be wrong.
        if std::env::var("TMUX").is_ok() {
            flags |= ClientFlag::UTF8;
        } else {
            let s = std::env::var("LC_ALL")
                .or_else(|_| std::env::var("LC_CTYPE"))
                .or_else(|_| std::env::var("LANG"))
                .unwrap_or_default()
                .to_ascii_lowercase();

            if s.contains("utf-8") || s.contains("utf8") {
                flags |= ClientFlag::UTF8;
            }
        }

        GLOBAL_OPTIONS = options_create(null_mut());
        GLOBAL_S_OPTIONS = options_create(null_mut());
        GLOBAL_W_OPTIONS = options_create(null_mut());

        for oe in &OPTIONS_TABLE {
            if oe.scope & OPTIONS_TABLE_SERVER != 0 {
                (*GLOBAL_OPTIONS).set_default(oe);
            }
            if oe.scope & OPTIONS_TABLE_SESSION != 0 {
                (*GLOBAL_S_OPTIONS).set_default(oe);
            }
            if oe.scope & OPTIONS_TABLE_WINDOW != 0 {
                (*GLOBAL_W_OPTIONS).set_default(oe);
            }
        }

        // The default shell comes from SHELL or from the user's passwd entry if available.
        options_set_string!(
            GLOBAL_S_OPTIONS,
            "default-shell",
            false,
            "{}",
            getshell().to_string_lossy(),
        );

        // Override keys to vi if VISUAL or EDITOR are set.
        if let Ok(s) = std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR")) {
            options_set_string!(GLOBAL_OPTIONS, "editor", false, "{s}");

            let s = if let Some(slash_end) = s.rfind('/') {
                &s[slash_end + 1..]
            } else {
                &s
            };

            let keys = if s.contains("vi") {
                ModeKey::Vi
            } else {
                ModeKey::Emacs
            };
            (*GLOBAL_S_OPTIONS).set_number("status-keys", keys as _);
            (*GLOBAL_W_OPTIONS).set_number("mode-keys", keys as _);
        }

        // If socket is specified on the command-line with -S or -L, it is
        // used. Otherwise, $TMUX is checked and if that fails "default" is
        // used.
        if path.is_none()
            && label.is_none()
            && let Some(s) = std::env::var_os("TMUX")
            && !s.is_empty()
            && s.as_bytes()[0] != b','
        {
            let s = s.as_bytes();
            let end = s.iter().position(|&b| b == b',').unwrap_or(s.len());
            path = CString::new(&s[..end]).ok();
        }
        let path = match path {
            Some(path) => path,
            None => {
                flags |= ClientFlag::DEFAULTSOCKET;
                make_label(label.as_deref()).unwrap_or_else(|cause| {
                    eprintln!("{cause}");
                    std::process::exit(1);
                })
            }
        };
        _ = SOCKET_PATH.set(path);

        if let Err(e) = tmux_event::event_init() {
            eprintln!("can't create event loop: {e}");
            std::process::exit(1);
        }

        // Pass control to the client.
        std::process::exit(client_main(&command, flags, feat.bits()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_shell_named_as_this_program_is_refused() {
        let argv0 = std::env::args().next().unwrap();
        let me = argv0.rsplit('/').next().unwrap();
        assert!(areshell(&CString::new(format!("/usr/bin/{me}")).unwrap()));
        assert!(areshell(&CString::new(me).unwrap()));
        assert!(!areshell(c"/bin/sh"));
        assert!(!areshell(&CString::new(format!("/usr/bin/{me}/")).unwrap()));
    }

    #[test]
    fn expand_path_replaces_a_leading_home() {
        let home = Some(c"/home/u");
        assert_eq!(expand_path(b"~/.tmux.conf", home).unwrap().as_bytes(), b"/home/u/.tmux.conf");
        assert_eq!(expand_path(b"~/x", None), None);
        // Only "~/" is the home directory.
        assert_eq!(expand_path(b"~x/y", home).unwrap().as_bytes(), b"~x/y");
        assert_eq!(expand_path(b"/etc/tmux.conf", None).unwrap().as_bytes(), b"/etc/tmux.conf");
    }

    #[test]
    fn shell_argv0_is_the_last_component() {
        assert_eq!(shell_argv0(b"/bin/sh", false).as_bytes(), b"sh");
        assert_eq!(shell_argv0(b"/usr/bin/zsh", true).as_bytes(), b"-zsh");
        assert_eq!(shell_argv0(b"bash", true).as_bytes(), b"-bash");
        // A trailing slash keeps the whole path, as 3.8 does.
        assert_eq!(shell_argv0(b"/odd/", false).as_bytes(), b"/odd/");
    }

    /// A directory `real` and a symbolic link `link` to it.
    fn real_and_link() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        // The temporary directory may itself be under a link (/var on
        // macOS), so start from its resolved path.
        let base = dir.path().canonicalize().unwrap();
        let real = base.join("real");
        let link = base.join("link");
        std::fs::create_dir(&real).unwrap();
        symlink(&real, &link).unwrap();
        (dir, real, link)
    }

    #[test]
    fn pwd_through_a_link_is_kept() {
        let (_dir, real, link) = real_and_link();
        assert_eq!(choose_cwd(real, Some(link.clone())), link);
    }

    #[test]
    fn pwd_that_is_the_cwd_is_kept() {
        let (_dir, real, _link) = real_and_link();
        assert_eq!(choose_cwd(real.clone(), Some(real.clone())), real);
    }

    #[test]
    fn stale_pwd_gives_the_cwd() {
        let (dir, real, _link) = real_and_link();
        let other = dir.path().canonicalize().unwrap().join("other");
        std::fs::create_dir(&other).unwrap();
        assert_eq!(choose_cwd(real.clone(), Some(other)), real);
    }

    #[test]
    fn missing_pwd_gives_the_cwd() {
        let (dir, real, _link) = real_and_link();
        let gone = dir.path().join("gone");
        assert_eq!(choose_cwd(real.clone(), Some(gone)), real);
    }

    #[test]
    fn no_or_empty_pwd_gives_the_cwd() {
        let (_dir, real, _link) = real_and_link();
        assert_eq!(choose_cwd(real.clone(), None), real);
        assert_eq!(choose_cwd(real.clone(), Some(PathBuf::new())), real);
    }
}
