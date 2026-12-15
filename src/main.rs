/// The address sanitizer's defaults for this binary. The client and
/// server do not free everything when they exit, so leaks are not
/// reported. This holds where a program clears the environment and
/// `ASAN_OPTIONS` with it (`env -i` in the regress scripts);
/// `ASAN_OPTIONS` still overrides it.
#[cfg(asan)]
#[unsafe(no_mangle)]
extern "C" fn __asan_default_options() -> *const std::ffi::c_char {
    c"detect_leaks=0".as_ptr()
}

fn main() {
    // Arguments are bytes, as in C. They need not be UTF-8 (a buffer or
    // session name can be anything).
    // SAFETY: tmux_main is called once, from the binary, as it requires.
    unsafe { tmux_rs::tmux_main(std::env::args_os().collect()) }
}
