use std::env;
use std::io::{BufReader, Read as _, Write as _};
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use nix::sys::termios::{SetArg, SpecialCharacterIndices, tcgetattr, tcsetattr};

static SOCKET_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Returns the path to the tmux server binary.
///
/// Priority: `TMUX_SERVER_BIN` env var, then the cargo-built binary.
pub fn server_bin() -> PathBuf {
    pin_terminfo();
    if let Ok(bin) = env::var("TMUX_SERVER_BIN") {
        return PathBuf::from(bin);
    }
    cargo_bin()
}

/// Returns the path to the tmux client binary.
///
/// Priority: `TMUX_CLIENT_BIN` env var, then the cargo-built binary.
pub fn client_bin() -> PathBuf {
    pin_terminfo();
    if let Ok(bin) = env::var("TMUX_CLIENT_BIN") {
        return PathBuf::from(bin);
    }
    cargo_bin()
}

/// Whether new servers are tmux-rs, not C tmux (`TMUX_SERVER_BIN`). For
/// the few tests of tmux-rs behaviour that C tmux 3.8 does not have
/// reliably.
pub fn server_is_tmux_rs() -> bool {
    server_bin() == cargo_bin()
}

/// The C tmux 3.8 binary that parity tests compare with and that nested
/// tests use as their terminal: `TMUX_REFERENCE_BIN`, or `tmux` on PATH.
///
/// Panics when it is missing or not tmux 3.8. The tests that use it are
/// part of the suite, so a machine without 3.8 must fail them rather than
/// leave them unchecked.
pub fn reference_bin() -> PathBuf {
    pin_terminfo();
    let bin = env::var_os("TMUX_REFERENCE_BIN")
        .map(PathBuf::from)
        .or_else(|| {
            env::split_paths(&env::var_os("PATH")?)
                .map(|dir| dir.join("tmux"))
                .find(|path| path.is_file())
        })
        .expect("no tmux on PATH, the tests need tmux 3.8 (or set TMUX_REFERENCE_BIN)");
    let version = Command::new(&bin)
        .arg("-V")
        .output()
        .unwrap_or_else(|e| panic!("cannot run reference tmux {}: {e}", bin.display()));
    let version = String::from_utf8_lossy(&version.stdout);
    assert_eq!(
        version.trim(),
        "tmux 3.8",
        "the tests need tmux 3.8 as the reference, {} is not (set TMUX_REFERENCE_BIN)",
        bin.display()
    );
    bin
}

/// Makes every tmux the tests start, tmux-rs or the reference, its
/// clients included, read the same terminfo entry for a TERM, by setting
/// `TERMINFO_DIRS` in the environment of the test process, which each
/// child inherits. Every function that names a binary calls this first,
/// so it is set before any tmux starts, whoever spawns it.
///
/// Each one's own default differs on macOS: a Homebrew tmux reads the
/// database of Homebrew's ncurses, whose tmux-256color has invis, E3, Ms
/// and more, while tmux-rs reads the old one in /usr/share/terminfo,
/// which lacks them. Listing Homebrew's databases first makes both find
/// the newer entries; the empty element at the end leaves each one's own
/// default after them. `TERMINFO`, which some tests set, still comes before
/// all of these. Nothing changes when the developer set `TERMINFO_DIRS`
/// (both inherit it) or when no such database exists, as on Linux.
fn pin_terminfo() {
    static PIN: std::sync::Once = std::sync::Once::new();
    PIN.call_once(|| {
        if env::var_os("TERMINFO_DIRS").is_some() {
            return;
        }
        let dirs: Vec<&str> = [
            "/opt/homebrew/opt/ncurses/share/terminfo",
            "/usr/local/opt/ncurses/share/terminfo",
        ]
        .into_iter()
        .filter(|dir| Path::new(dir).is_dir())
        .collect();
        if !dirs.is_empty() {
            // SAFETY: the test process reads its environment only through
            // std, which locks it against this write, and no tmux has been
            // started yet: each is started with a path from a function
            // that comes here first.
            unsafe { env::set_var("TERMINFO_DIRS", dirs.join(":") + ":") };
        }
    });
}

/// Returns the path to the cargo-built tmux-rs binary.
pub fn cargo_bin() -> PathBuf {
    pin_terminfo();
    // cargo sets this for integration tests
    env!("CARGO_BIN_EXE_tmux-rs").into()
}

/// Runs `f` with tmux 3.8 and with this build at the same time, and
/// returns what each gave as (3.8, this build).
///
/// Each run must start its own servers and use its own files.
pub fn on_both<T: Send>(f: impl Fn(&Path) -> T + Sync) -> (T, T) {
    // Both paths are looked up first, so that the terminfo setup they
    // share is done before either thread starts a tmux.
    let (reference, ours) = (reference_bin(), cargo_bin());
    std::thread::scope(|scope| {
        let want = scope.spawn(|| f(&reference));
        let got = f(&ours);
        (want.join().expect("the run with 3.8 panicked"), got)
    })
}

/// A PTY pair whose descriptors are close-on-exec.
///
/// `cargo test` runs tests as threads of one process, so a descriptor
/// without close-on-exec is inherited by every child any test spawns.
/// `openpty` makes such descriptors: other tests' tmux processes then held
/// this test's terminal open, so it never hung up, and tests lost keys.
/// nextest runs each test in its own process and never saw it. On Linux
/// the master is opened close-on-exec at once, so no other thread can
/// fork in between. The slave is opened by std, which always sets it.
fn open_pty(winsize: &nix::pty::Winsize) -> nix::pty::OpenptyResult {
    use std::os::fd::{FromRawFd, IntoRawFd};
    use std::os::unix::fs::OpenOptionsExt;

    use nix::fcntl::OFlag;

    #[cfg(target_os = "linux")]
    let flags = OFlag::O_RDWR | OFlag::O_NOCTTY | OFlag::O_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let flags = OFlag::O_RDWR | OFlag::O_NOCTTY;
    let master = nix::pty::posix_openpt(flags).expect("posix_openpt failed");
    nix::pty::grantpt(&master).expect("grantpt failed");
    nix::pty::unlockpt(&master).expect("unlockpt failed");
    // ptsname uses a static buffer that other test threads share.
    #[cfg(target_os = "linux")]
    let name = nix::pty::ptsname_r(&master).expect("ptsname_r failed");
    // SAFETY: called once here, see above for the buffer.
    #[cfg(not(target_os = "linux"))]
    let name = unsafe { nix::pty::ptsname(&master) }.expect("ptsname failed");
    // SAFETY: the fd is valid and owned by `master`, which is consumed.
    let master = unsafe { OwnedFd::from_raw_fd(master.into_raw_fd()) };
    #[cfg(not(target_os = "linux"))]
    // SAFETY: `master` is a valid fd.
    unsafe {
        libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
    }
    let slave = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open(&name)
        .expect("open PTY slave");
    // SAFETY: `slave` is a valid terminal fd and `winsize` a valid struct.
    unsafe {
        libc::ioctl(
            slave.as_raw_fd(),
            libc::TIOCSWINSZ,
            std::ptr::from_ref(winsize),
        );
    }
    nix::pty::OpenptyResult {
        master,
        slave: slave.into(),
    }
}

/// Polls `check` until it gives `Ok`, and returns what it holds.
///
/// Panics after `timeout` with `what` and the last `Err` `check` gave.
/// For a test that waits on something other than one format of the
/// current pane: a pane's screen, a file, a process.
pub fn wait_until<T, L: std::fmt::Debug>(
    what: &str,
    timeout: Duration,
    mut check: impl FnMut() -> Result<T, L>,
) -> T {
    let start = Instant::now();
    loop {
        match check() {
            Ok(value) => return value,
            Err(last) if start.elapsed() >= timeout => {
                panic!("timed out after {timeout:?} waiting for {what}, last: {last:?}")
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// A test harness that manages a tmux server with an isolated socket.
///
/// Each instance gets a unique socket path so tests can run in parallel
/// without interfering with each other or any running tmux session.
///
/// Uses `-S <absolute_path>` instead of `-L <name>` so that mixed
/// binary testing (tmux-rs client ↔ C tmux server) works regardless
/// of each binary's default socket directory.
pub struct TmuxTestHarness {
    socket_path: String,
    server_started: bool,
    /// The binary for every command, set by `with_bin`. Otherwise the
    /// server and client binaries are used.
    bin: Option<PathBuf>,
}

impl Default for TmuxTestHarness {
    fn default() -> Self {
        Self::new()
    }
}

impl TmuxTestHarness {
    /// Create a new harness with a unique socket path. Does not start a server
    /// yet.
    pub fn new() -> Self {
        let id = SOCKET_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let socket_path = format!("/tmp/tmux-test-{pid}-{id}");
        Self {
            socket_path,
            server_started: false,
            bin: None,
        }
    }

    /// A harness whose commands all use `bin`, whatever `TMUX_SERVER_BIN`
    /// and `TMUX_CLIENT_BIN` say. Tests use it for an outer server running
    /// C tmux 3.8 as a reference terminal: a client of the server
    /// under test is attached in its pane, and capture-pane and the
    /// cursor formats of the outer pane show what that client drew.
    pub fn with_bin(bin: impl Into<PathBuf>) -> Self {
        let mut h = Self::new();
        h.bin = Some(bin.into());
        h
    }

    /// Start a detached session with the given arguments.
    /// This is typically the first call. It starts the server implicitly.
    ///
    /// Extra args are appended to `new-session -d`.
    pub fn new_session(&mut self) -> TmuxCommandBuilder<'_> {
        self.server_started = true;
        self.server_cmd().args(["-f/dev/null", "new-session", "-d"])
    }

    /// Run a tmux command using the *client* binary against this harness's
    /// server.
    ///
    /// A command that starts the server, because nothing listens on the
    /// socket yet, uses the server binary instead, so `TMUX_SERVER_BIN` also
    /// applies to tests that start their server this way.
    pub fn cmd(&self) -> TmuxCommandBuilder<'_> {
        if Path::new(&self.socket_path).exists() {
            self.client_cmd()
        } else {
            self.server_cmd()
        }
    }

    /// Run `display-message -p` with the given format string and return the
    /// output.
    pub fn query(&self, format: &str) -> String {
        self.cmd()
            .args(["display-message", "-p", format])
            .run()
            .stdout_trimmed()
    }

    /// Run `capture-pane -p` and return the pane contents.
    pub fn capture_pane(&self) -> String {
        self.cmd()
            .args(["capture-pane", "-p"])
            .run()
            .stdout_trimmed()
    }

    /// Run `capture-pane -pt<target>` and return the pane contents.
    pub fn capture_pane_target(&self, target: &str) -> String {
        self.cmd()
            .args(["capture-pane", "-p", "-t", target])
            .run()
            .stdout_trimmed()
    }

    /// Send keys to the current pane.
    /// `args` can include flags like `-t <target>` or `-X <command>`.
    pub fn send_keys(&self, args: &[&str]) -> TmuxResult {
        let mut all_args = vec!["send-keys".to_string()];
        all_args.extend(args.iter().map(ToString::to_string));
        self.cmd().args(all_args).run()
    }

    /// Run a tmux command that chains multiple commands with `\;`.
    /// Each element of `commands` is a separate tmux command.
    pub fn run_shell_cmd(&self, shell_args: &str) -> TmuxResult {
        let bin = client_bin();
        let full_cmd = format!("{} -L{} {}", bin.display(), self.socket_path, shell_args,);
        let output = Command::new("sh")
            .args(["-c", &full_cmd])
            .stdin(Stdio::null())
            .output()
            .expect("failed to run sh");
        TmuxResult { output }
    }

    /// Pipe input to `tmux -C` (control mode) and return all output lines.
    pub fn control_mode(&self, input: &str) -> TmuxResult {
        let bin = client_bin();
        let mut child = Command::new(bin)
            .args(["-S", &self.socket_path, "-C", "attach"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("failed to spawn control mode client");

        use std::io::Write;
        let mut stdin = child.stdin.take().unwrap();
        // A write error means the client already exited. Its output is
        // still collected below.
        let _ = stdin.write_all(input.as_bytes());
        drop(stdin);

        let output = Command::new("true") // dummy because we just need the Output struct
            .output()
            .unwrap();

        // Read with timeout
        let stdout_handle = child.stdout.take().unwrap();
        let stderr_handle = child.stderr.take().unwrap();

        let stdout_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = std::io::Read::read_to_end(&mut BufReader::new(stdout_handle), &mut buf);
            buf
        });
        let stderr_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = std::io::Read::read_to_end(&mut BufReader::new(stderr_handle), &mut buf);
            buf
        });

        let stdout = stdout_reader.join().unwrap_or_default();
        let stderr = stderr_reader.join().unwrap_or_default();
        // Both pipes are closed, so the client has exited. Reap it.
        let _ = child.wait();

        TmuxResult {
            output: Output {
                status: output.status,
                stdout,
                stderr,
            },
        }
    }

    /// Build a command using the server binary with `-L <socket>`.
    fn server_cmd(&self) -> TmuxCommandBuilder<'_> {
        TmuxCommandBuilder {
            harness: self,
            bin: self.bin.clone().unwrap_or_else(server_bin),
            extra_args: Vec::new(),
            env_vars: Vec::new(),
            env_removed: Vec::new(),
            stdin_data: None,
            current_dir: None,
        }
    }

    /// Build a command using the client binary with `-L <socket>`.
    fn client_cmd(&self) -> TmuxCommandBuilder<'_> {
        TmuxCommandBuilder {
            harness: self,
            bin: self.bin.clone().unwrap_or_else(client_bin),
            extra_args: Vec::new(),
            env_vars: Vec::new(),
            env_removed: Vec::new(),
            stdin_data: None,
            current_dir: None,
        }
    }

    /// Wait until the server is responding (has-session succeeds or timeout).
    pub fn wait_ready(&self, timeout: Duration) {
        let start = Instant::now();
        while start.elapsed() < timeout {
            let result = self.cmd().args(["has-session"]).run();
            if result.output.status.success() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!(
            "tmux server on socket '{}' did not become ready within {:?}",
            self.socket_path, timeout
        );
    }

    /// Poll a tmux format query until the returned value satisfies `pred`,
    /// or panic after `timeout`. Useful when a command's side effect
    /// (new-window, split-window, etc.) takes time to become visible.
    pub fn wait_for(&self, format: &str, pred: impl Fn(&str) -> bool, timeout: Duration) -> String {
        let start = Instant::now();
        loop {
            let val = self.query(format);
            if pred(&val) {
                return val;
            }
            if start.elapsed() >= timeout {
                panic!("wait_for({format:?}) timed out after {timeout:?}, last value: {val:?}");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Like [`TmuxTestHarness::wait_for`], with `format` expanded for
    /// `target` (display-message -t) and not the current pane.
    pub fn wait_for_in(
        &self,
        target: &str,
        format: &str,
        pred: impl Fn(&str) -> bool,
        timeout: Duration,
    ) -> String {
        wait_until(&format!("{format:?} of {target} to match"), timeout, || {
            let val = self
                .cmd()
                .args(["display-message", "-p", "-t", target, format])
                .run()
                .stdout_trimmed();
            if pred(&val) { Ok(val) } else { Err(val) }
        })
    }

    /// Kill the server.
    pub fn kill_server(&self) {
        // Never panic here. This runs from Drop, often while a failed test
        // is already unwinding, and a second panic aborts the test binary.
        let _ = self.cmd().args(["kill-server"]).try_run();
    }

    pub fn socket_path(&self) -> &str {
        &self.socket_path
    }
}

impl Drop for TmuxTestHarness {
    fn drop(&mut self) {
        // A test may start its server with `cmd()` and not `new_session()`,
        // so the socket decides. Without one there is nothing to kill, and
        // kill-server would only start a server.
        if self.server_started || Path::new(&self.socket_path).exists() {
            self.kill_server();
        }
        // Clean up the socket file
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

/// A client of the server under test attached in a pane of an outer
/// server.
///
/// The outer server is always 3.8 (`reference_bin`) and serves as the
/// client's terminal: capture-pane of the outer pane is what the client
/// drew, and the outer pane's size is the client's size.
pub struct Attached {
    pub inner: TmuxTestHarness,
    pub outer: TmuxTestHarness,
    /// The client's name on the inner server.
    pub client: String,
}

impl Attached {
    /// How long a wait of these methods may take.
    const T: Duration = Duration::from_secs(5);

    /// Attaches a client to `inner`, which has a session, from an outer
    /// pane of `width` by `height` without a status line.
    pub fn new(inner: TmuxTestHarness, width: u16, height: u16) -> Self {
        let mut outer = TmuxTestHarness::with_bin(reference_bin());
        let attach = format!(
            "env TERM=tmux-256color {} -S {} attach",
            client_bin().display(),
            inner.socket_path()
        );
        let (x, y) = (width.to_string(), height.to_string());
        outer
            .new_session()
            .args([
                "-x", &x, "-y", &y, &attach, ";", "set", "-g", "status", "off",
            ])
            .run()
            .assert_success();
        inner.wait_for("#{session_attached}", |v| v == "1", Self::T);
        let client = inner
            .cmd()
            .args(["list-clients", "-F", "#{client_name}"])
            .run()
            .stdout_trimmed();
        Self {
            inner,
            outer,
            client,
        }
    }

    /// Runs a command on the inner server.
    pub fn run(&self, args: &[&str]) {
        self.inner.cmd().args(args).run().assert_success();
    }

    /// What the client shows: capture-pane of the outer pane, with
    /// `flags` (such as -e or -N).
    pub fn screen_with(&self, flags: &[&str]) -> String {
        self.outer
            .cmd()
            .args(["capture-pane", "-p"])
            .args(flags)
            .run()
            .stdout_str()
    }

    /// What the client shows, as text.
    pub fn screen(&self) -> String {
        self.screen_with(&[])
    }

    /// Waits until what the client shows passes `check`, and returns it.
    pub fn wait(&self, what: &str, check: impl Fn(&str) -> bool) -> String {
        self.wait_with(&[], what, check)
    }

    /// Waits until capture-pane with `flags` passes `check`, and returns
    /// it.
    pub fn wait_with(&self, flags: &[&str], what: &str, check: impl Fn(&str) -> bool) -> String {
        wait_until(what, Self::T, || {
            let screen = self.screen_with(flags);
            if check(&screen) {
                Ok(screen)
            } else {
                Err(screen)
            }
        })
    }

    /// Waits until the client's row `y` (from 0) is `want`.
    pub fn wait_row(&self, y: usize, want: &str) {
        self.wait(want, |s| s.lines().nth(y) == Some(want));
    }

    /// Resizes the client and waits for the inner server to have the new
    /// size.
    pub fn resize(&self, width: u16, height: u16) {
        let (x, y) = (width.to_string(), height.to_string());
        self.outer
            .cmd()
            .args(["resize-window", "-x", &x, "-y", &y])
            .run()
            .assert_success();
        let want = format!("{width}x{height}");
        wait_until("the client's new size", Self::T, || {
            let size = self
                .inner
                .cmd()
                .args(["list-clients", "-F", "#{client_width}x#{client_height}"])
                .run()
                .stdout_trimmed();
            if size == want { Ok(()) } else { Err(size) }
        });
    }
}

/// Builder for a tmux command invocation.
pub struct TmuxCommandBuilder<'a> {
    harness: &'a TmuxTestHarness,
    bin: PathBuf,
    extra_args: Vec<std::ffi::OsString>,
    env_vars: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    env_removed: Vec<std::ffi::OsString>,
    stdin_data: Option<String>,
    current_dir: Option<PathBuf>,
}

impl<'a> TmuxCommandBuilder<'a> {
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<std::ffi::OsString>,
    {
        self.extra_args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Sets a variable in the environment of this command. Names and
    /// values are OS strings, so a test can pass bytes that are not UTF-8.
    pub fn env(
        mut self,
        key: impl Into<std::ffi::OsString>,
        val: impl Into<std::ffi::OsString>,
    ) -> Self {
        self.env_vars.push((key.into(), val.into()));
        self
    }

    /// Removes a variable from the environment of this command.
    pub fn env_remove(mut self, key: impl Into<std::ffi::OsString>) -> Self {
        self.env_removed.push(key.into());
        self
    }

    /// Runs this command in `dir`, the client's working directory.
    pub fn current_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.current_dir = Some(dir.into());
        self
    }

    pub fn stdin(mut self, data: &str) -> Self {
        self.stdin_data = Some(data.to_string());
        self
    }

    pub fn run(self) -> TmuxResult {
        self.try_run().expect("failed to run tmux")
    }

    /// Like `run`, but returns an error if tmux cannot be started.
    pub fn try_run(self) -> std::io::Result<TmuxResult> {
        let mut cmd = Command::new(&self.bin);
        cmd.args(["-S", &self.harness.socket_path]);
        // TMUX_TEST_VERBOSE=1 makes every tmux write its -vv logs
        // (tmux-server-PID.log and so on) in the current directory.
        if env::var_os("TMUX_TEST_VERBOSE").is_some() {
            cmd.arg("-vv");
        }
        // Never load the user's own config when this command starts a
        // server. Each -f adds a file, so a test can still pass its own.
        cmd.arg("-f/dev/null");
        cmd.args(&self.extra_args);
        cmd.env("TERM", "screen");
        // Panes run a plain POSIX shell with no history and no startup
        // file, never the user's own shell with their real history: keys
        // sent to a pane (Up, Enter) must not rerun real commands.
        cmd.env("SHELL", "/bin/sh");
        cmd.env("HISTFILE", "/dev/null");
        cmd.env_remove("ENV");
        // Pin a short prompt. The system profile's prompt includes the
        // user, host and working directory, so its length depends on where
        // the repository is checked out; one that fills a narrow pane wraps
        // the cursor to column 0, and tests waiting for the prompt hang.
        cmd.env("PS1", "$ ");
        // Keep nesting detection, custom socket paths and the pane a
        // developer runs the tests in (TMUX_PANE, which makes commands
        // from outside pick that pane) from leaking in.
        cmd.env_remove("TMUX");
        cmd.env_remove("TMUX_PANE");
        // tmux defaults status-keys and mode-keys to vi when VISUAL or
        // EDITOR mentions vi, so a developer's vim would change key tests.
        cmd.env_remove("VISUAL");
        cmd.env_remove("EDITOR");
        // Pin a UTF-8 locale, so tests that type or draw UTF-8 do not
        // depend on the developer's LANG. A test can still set its own.
        cmd.env("LANG", "C.UTF-8");
        cmd.env_remove("LC_ALL");
        cmd.env_remove("LC_CTYPE");
        cmd.env_remove("TMUX_CONF");
        cmd.env_remove("TMUX_TMPDIR");

        for (k, v) in &self.env_vars {
            cmd.env(k, v);
        }
        for k in &self.env_removed {
            cmd.env_remove(k);
        }
        if let Some(dir) = &self.current_dir {
            cmd.current_dir(dir);
        }

        if let Some(ref data) = self.stdin_data {
            cmd.stdin(Stdio::piped());
            let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
            use std::io::Write;
            // A write error means tmux exited early, which the output shows.
            let _ = child.stdin.as_mut().unwrap().write_all(data.as_bytes());
            let output = child.wait_with_output()?;
            Ok(TmuxResult { output })
        } else {
            cmd.stdin(Stdio::null());
            let output = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).output()?;
            Ok(TmuxResult { output })
        }
    }
}

/// Result of a tmux command invocation.
pub struct TmuxResult {
    pub output: Output,
}

impl TmuxResult {
    pub fn success(&self) -> bool {
        self.output.status.success()
    }

    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.output.stdout).into_owned()
    }

    pub fn stderr_str(&self) -> String {
        String::from_utf8_lossy(&self.output.stderr).into_owned()
    }

    pub fn stdout_trimmed(&self) -> String {
        self.stdout_str().trim_end().to_string()
    }

    pub fn stdout_lines(&self) -> Vec<String> {
        self.stdout_str().lines().map(String::from).collect()
    }

    pub fn assert_success(&self) {
        assert!(
            self.success(),
            "tmux command failed with status {:?}\nstderr: {}",
            self.output.status,
            self.stderr_str()
        );
    }

    pub fn assert_failure(&self) {
        assert!(
            !self.success(),
            "tmux command succeeded but expected failure"
        );
    }
}

/// An attached tmux client backed by a real PTY.
///
/// Spawns `tmux attach` (or `new-session`) with its stdio connected to a
/// pseudo-terminal we control. The test harness reads and writes the master
/// side to interact with the full terminal output (status bar, pane contents,
/// etc.).
///
/// ```text
/// ┌─────────────┐     ┌──────────┐     ┌──────────────┐
/// │ Test harness │────▸│ PTY pair │────▸│ tmux client  │
/// │ (master fd)  │◂────│ m ←→ s   │◂────│ (slave=stdio)│
/// └─────────────┘     └──────────┘     └──────────────┘
///                                             │ unix socket
///                                      ┌──────────────┐
///                                      │ tmux server   │
///                                      └──────────────┘
/// ```
pub struct PtyClient {
    master: OwnedFd,
    child: std::process::Child,
    /// How many times [`PtyClient::settle`] has waited.
    settled: u64,
}

impl PtyClient {
    /// Attach to an existing session on the given harness.
    ///
    /// The client is spawned as `tmux -L<socket> attach`, connected to a PTY
    /// with the given dimensions.
    pub fn attach(harness: &TmuxTestHarness, cols: u16, rows: u16) -> Self {
        Self::spawn_with_args(harness, &["attach"], cols, rows, &[])
    }

    /// Attach to the session given by `target`.
    pub fn attach_to(harness: &TmuxTestHarness, target: &str, cols: u16, rows: u16) -> Self {
        Self::spawn_with_args(harness, &["attach", "-t", target], cols, rows, &[])
    }

    /// Like [`PtyClient::attach_to`], with extra environment variables for
    /// the client (COLORTERM, for example, which is otherwise removed).
    pub fn attach_to_with_env(
        harness: &TmuxTestHarness,
        target: &str,
        cols: u16,
        rows: u16,
        env: &[(&str, &str)],
    ) -> Self {
        Self::spawn_with_args(harness, &["attach", "-t", target], cols, rows, env)
    }

    /// Create a new session and attach to it.
    pub fn new_session(harness: &TmuxTestHarness, cols: u16, rows: u16) -> Self {
        Self::spawn_with_args(harness, &["-f/dev/null", "new-session"], cols, rows, &[])
    }

    fn spawn_with_args(
        harness: &TmuxTestHarness,
        args: &[&str],
        cols: u16,
        rows: u16,
        extra_env: &[(&str, &str)],
    ) -> Self {
        Self::spawn_bin(harness, &client_bin(), args, cols, rows, extra_env).0
    }

    /// A client run from `bin`, whatever `TMUX_CLIENT_BIN` says, with
    /// `args` after the socket (options of the client such as `-2`,
    /// then the command). `extra_env` is set after the fixed
    /// environment, so it can replace TERM. Returns the client and the
    /// first output it wrote, which is an error message when the
    /// server refuses the terminal.
    pub fn spawn_bin(
        harness: &TmuxTestHarness,
        bin: &Path,
        args: &[&str],
        cols: u16,
        rows: u16,
        extra_env: &[(&str, &str)],
    ) -> (Self, Vec<u8>) {
        Self::spawn_bin_erase(harness, bin, args, cols, rows, extra_env, None)
    }

    /// As [`PtyClient::spawn_bin`], on a terminal whose erase character
    /// (termios VERASE) is `erase` when one is given.
    pub fn spawn_bin_erase(
        harness: &TmuxTestHarness,
        bin: &Path,
        args: &[&str],
        cols: u16,
        rows: u16,
        extra_env: &[(&str, &str)],
        erase: Option<u8>,
    ) -> (Self, Vec<u8>) {
        let winsize = nix::pty::Winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };

        let pty = open_pty(&winsize);

        let slave_fd = pty.slave;
        if let Some(erase) = erase {
            let mut tio = tcgetattr(&slave_fd).expect("tcgetattr");
            tio.control_chars[SpecialCharacterIndices::VERASE as usize] = erase;
            tcsetattr(&slave_fd, SetArg::TCSANOW, &tio).expect("tcsetattr");
        }

        // Make the master non-blocking so reads don't hang
        let master_raw = pty.master.as_raw_fd();
        unsafe {
            let flags = libc::fcntl(master_raw, libc::F_GETFL);
            libc::fcntl(master_raw, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }

        // Dup the slave fd for each stdio stream because from_raw_fd takes
        // ownership
        let slave_stdin = slave_fd.try_clone().expect("dup slave for stdin");
        let slave_stdout = slave_fd.try_clone().expect("dup slave for stdout");
        let slave_stderr = slave_fd.try_clone().expect("dup slave for stderr");
        drop(slave_fd); // close original in parent

        let child = Command::new(bin)
            .args(["-S", harness.socket_path(), "-f/dev/null"])
            .args(env::var_os("TMUX_TEST_VERBOSE").map(|_| "-vv"))
            .args(args)
            .env("TERM", "screen")
            .env("SHELL", "/bin/sh")
            .env("HISTFILE", "/dev/null")
            .env("PS1", "$ ")
            .env_remove("ENV")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("VISUAL")
            .env_remove("EDITOR")
            .env("LANG", "C.UTF-8")
            .env_remove("LC_ALL")
            .env_remove("LC_CTYPE")
            .env_remove("TMUX_CONF")
            .env_remove("TMUX_TMPDIR")
            // COLORTERM adds terminal features (3.8), so the developer's
            // would make results differ from CI. Tests that want it pass it.
            .env_remove("COLORTERM")
            .envs(extra_env.iter().copied())
            .stdin(Stdio::from(slave_stdin))
            .stdout(Stdio::from(slave_stdout))
            .stderr(Stdio::from(slave_stderr))
            .spawn()
            .expect("failed to spawn tmux client");

        let mut client = PtyClient {
            master: pty.master,
            child,
            settled: 0,
        };

        // Wait for the client to connect and render initial output
        let first = client.wait_for_content(Duration::from_secs(5));

        (client, first)
    }

    /// Write raw bytes to the client's terminal input.
    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "writing to the terminal changes the client, so callers hold it exclusively"
    )]
    pub fn write(&mut self, data: &[u8]) {
        let mut f = std::fs::File::from(self.master.try_clone().unwrap());
        f.write_all(data).expect("failed to write to PTY master");
    }

    /// Write a string to the client's terminal input.
    pub fn write_str(&mut self, s: &str) {
        self.write(s.as_bytes());
    }

    /// Send a key by name (translates common names to escape sequences).
    pub fn send_key(&mut self, key: &str) {
        let bytes: &[u8] = match key {
            "Enter" => b"\r",
            "Escape" | "Esc" => b"\x1b",
            "Tab" => b"\t",
            "Up" => b"\x1b[A",
            "Down" => b"\x1b[B",
            "Right" => b"\x1b[C",
            "Left" => b"\x1b[D",
            "C-b" => b"\x02", // tmux prefix key
            "C-c" => b"\x03",
            "C-d" => b"\x04",
            "C-l" => b"\x0c",
            _ => {
                // Single character
                if key.len() == 1 {
                    self.write(key.as_bytes());
                    return;
                }
                panic!("unknown key name: {key}");
            }
        };
        self.write(bytes);
    }

    /// Send an SGR mouse event at column `x` and row `y` (both from 0).
    /// `button` is the SGR button code (0 left, 2 right, 64 wheel up),
    /// `press` chooses press or release.
    pub fn mouse(&mut self, button: u32, x: u16, y: u16, press: bool) {
        let end = if press { 'M' } else { 'm' };
        self.write_str(&format!("\x1b[<{button};{};{}{end}", x + 1, y + 1));
    }

    /// Click the left button at column `x` and row `y` (both from 0).
    pub fn click(&mut self, x: u16, y: u16) {
        self.mouse(0, x, y, true);
        self.mouse(0, x, y, false);
    }

    /// Waits until the server has handled everything written to this
    /// client's terminal so far: its keys and mouse events, and the
    /// commands their bindings run. For a test that wants to see that
    /// input did *not* change something, where there is nothing to wait
    /// for.
    ///
    /// The terminal sends a user key bound in the root table to count in
    /// `@settled`. Keys are queued on the client in the order they
    /// arrive, so the count goes up once the input before it is done. A
    /// pane that captures keys (`new-pane -K`) or a mode that takes the
    /// key itself never sees it run. Input that ends in a lone Escape
    /// would make the user key a meta key: send that Escape with
    /// `send-keys -K` instead.
    pub fn settle(&mut self, harness: &TmuxTestHarness) {
        if self.settled == 0 {
            harness
                .cmd()
                .args(["set", "-s", "user-keys[999]", SETTLE_KEY])
                .args([";", "bind", "-n", "User999"])
                .args(["set", "-gF", "@settled", "#{e|+:#{@settled},1}"])
                .run()
                .assert_success();
        }
        self.settled += 1;
        self.write_str(SETTLE_KEY);
        let want = self.settled.to_string();
        harness.wait_for("#{@settled}", |v| v == want, Duration::from_secs(10));
    }

    /// Read everything the client writes until its terminal stays quiet
    /// for `quiet`. A PTY holds little (about 1 KiB on macOS), so a client
    /// drawing a whole screen waits for us to read before it writes the
    /// rest, and one `read_raw` gets only the start of it.
    pub fn read_until_quiet(&mut self, quiet: Duration) -> Vec<u8> {
        let mut output = self.read_raw();
        loop {
            let mut pfd = libc::pollfd {
                fd: self.master.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ms = i32::try_from(quiet.as_millis()).unwrap_or(i32::MAX);
            // SAFETY: pfd is a valid pollfd for an open descriptor.
            if unsafe { libc::poll(&raw mut pfd, 1, ms) } <= 0 {
                return output;
            }
            let more = self.read_raw();
            if more.is_empty() {
                return output;
            }
            output.extend(more);
        }
    }

    /// Read all currently available output from the terminal.
    /// Returns the raw bytes (including escape sequences).
    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "reading consumes terminal output, so callers hold the client exclusively"
    )]
    pub fn read_raw(&mut self) -> Vec<u8> {
        let mut buf = vec![0u8; 65536];
        let mut output = Vec::new();
        let mut f = std::fs::File::from(self.master.try_clone().unwrap());
        loop {
            match f.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => output.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                // The client is gone and its side of the PTY closed. What
                // it wrote before has been read.
                Err(e) if e.raw_os_error() == Some(libc::EIO) => break,
                Err(e) => panic!("read from PTY master failed: {e}"),
            }
        }
        output
    }

    /// Read output and strip ANSI escape sequences, returning plain text.
    pub fn read_screen(&mut self) -> String {
        let raw = self.read_raw();
        strip_ansi_escapes(&raw)
    }

    /// Wait until some output is available, then read and return it.
    /// Useful after sending a command to wait for the response.
    pub fn wait_and_read(&mut self, timeout: Duration) -> String {
        let start = Instant::now();
        loop {
            let output = self.read_screen();
            if !output.is_empty() {
                return output;
            }
            if start.elapsed() > timeout {
                return String::new();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait until the screen contains a specific string.
    pub fn wait_for_text(&mut self, needle: &str, timeout: Duration) -> String {
        let start = Instant::now();
        let mut accumulated = String::new();
        loop {
            let chunk = self.read_screen();
            accumulated.push_str(&chunk);
            if accumulated.contains(needle) {
                return accumulated;
            }
            if start.elapsed() > timeout {
                panic!(
                    "timed out waiting for '{needle}' in PTY output.\nGot so far:\n{accumulated}"
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait until any content appears on the PTY.
    fn wait_for_content(&mut self, timeout: Duration) -> Vec<u8> {
        let start = Instant::now();
        loop {
            let raw = self.read_raw();
            if !raw.is_empty() {
                return raw;
            }
            if start.elapsed() > timeout {
                panic!("timed out waiting for initial PTY output");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Resize the terminal to `cols` by `rows` and tell the client, as
    /// a terminal emulator whose window changes size does. The client
    /// has no controlling terminal, so it gets its SIGWINCH from here.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.resize_pixels(cols, rows, 0, 0);
    }

    /// Resize the terminal as [`PtyClient::resize`] does, to `xpixel` by
    /// `ypixel` pixels as well (0 for a terminal that does not say).
    pub fn resize_pixels(&mut self, cols: u16, rows: u16, xpixel: u16, ypixel: u16) {
        let winsize = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: xpixel,
            ws_ypixel: ypixel,
        };
        // SAFETY: the master is an open terminal fd and `winsize` a valid
        // struct. The child is ours and not yet waited for.
        unsafe {
            libc::ioctl(
                self.master.as_raw_fd(),
                libc::TIOCSWINSZ,
                &raw const winsize,
            );
            libc::kill(self.child.id() as libc::pid_t, libc::SIGWINCH);
        }
    }

    /// Check if the child process is still running.
    pub fn is_alive(&mut self) -> bool {
        self.child
            .try_wait()
            .expect("failed to check child status")
            .is_none()
    }

    /// Kill the client's process (SIGKILL), so the server loses it
    /// without a word from the client. The terminal stays open.
    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Close the terminal under the client, as a terminal emulator
    /// that quits does: the master side is replaced by /dev/null, so
    /// the client reads end of file and gets a hangup.
    pub fn close_terminal(&mut self) {
        let null = std::fs::File::open("/dev/null").expect("open /dev/null");
        // SAFETY: both descriptors are open and owned by this process.
        // dup2 closes the master and puts /dev/null in its place, so the
        // OwnedFd stays valid until Drop.
        unsafe {
            libc::dup2(null.as_raw_fd(), self.master.as_raw_fd());
        }
    }
}

impl Drop for PtyClient {
    fn drop(&mut self) {
        // Detach with C-b d. The client may have exited already, and then
        // macOS fails the write with EIO where Linux buffers it, so the
        // result is ignored.
        if let Ok(master) = self.master.try_clone() {
            let _ = std::fs::File::from(master).write_all(b"\x02d");
        }
        // Give it as long as it used to have to detach, but no longer
        // than it takes.
        let start = Instant::now();
        while matches!(self.child.try_wait(), Ok(None))
            && start.elapsed() < Duration::from_millis(100)
        {
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// What the terminal sends for the key [`PtyClient::settle`] binds.
const SETTLE_KEY: &str = "\x1b[999~";

/// Strip ANSI escape sequences from raw terminal output.
pub fn strip_ansi_escapes(input: &[u8]) -> String {
    let mut output = Vec::new();
    let mut i = 0;
    while i < input.len() {
        if input[i] == 0x1b {
            i += 1;
            if i >= input.len() {
                break;
            }
            match input[i] {
                b'[' => {
                    // CSI sequence: ESC [ ... final_byte
                    i += 1;
                    while i < input.len() && !(0x40..=0x7e).contains(&input[i]) {
                        i += 1;
                    }
                    if i < input.len() {
                        i += 1; // skip final byte
                    }
                }
                b']' => {
                    // OSC sequence: ESC ] ... ST (or BEL)
                    i += 1;
                    while i < input.len() && input[i] != 0x07 {
                        if input[i] == 0x1b && i + 1 < input.len() && input[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                    if i < input.len() && input[i] == 0x07 {
                        i += 1;
                    }
                }
                b'(' | b')' => {
                    // Character set designation: ESC ( X or ESC ) X
                    i += 1;
                    if i < input.len() {
                        i += 1;
                    }
                }
                _ => {
                    // Other ESC sequences: ESC followed by one byte
                    i += 1;
                }
            }
        } else if input[i] == b'\r' {
            // Skip carriage returns (keep newlines)
            i += 1;
        } else if input[i] >= 0x20 || input[i] == b'\n' || input[i] == b'\t' {
            output.push(input[i]);
            i += 1;
        } else {
            // Skip other control characters
            i += 1;
        }
    }
    String::from_utf8_lossy(&output).into_owned()
}
