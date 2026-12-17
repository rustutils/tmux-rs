// Copyright (c) 2016 Nicholas Marriott <nicholas.marriott@gmail.com>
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

// a custom version of setproctitle which just supports our usage:
// setproctitle( c!("%s (%s)"), name, socket_path);
#[cfg(target_os = "linux")]
pub unsafe fn setproctitle_(_fmt: *const u8, name: *const u8, socket_path: *const u8) {
    unsafe {
        let title = linux_title(
            std::ffi::CStr::from_ptr(name.cast()).to_bytes(),
            std::ffi::CStr::from_ptr(socket_path.cast()).to_bytes(),
        );
        libc::prctl(libc::PR_SET_NAME, title.as_ptr());
    }
}

/// The NUL terminated "tmux: name (socket)" title Linux keeps in 16
/// bytes. One too long is cut back to before its last space.
#[cfg(target_os = "linux")]
fn linux_title(name: &[u8], socket_path: &[u8]) -> [u8; 16] {
    let full = [b"tmux: ", name, b" (", socket_path, b")"].concat();
    let mut shown = &full[..full.len().min(15)];
    if full.len() > 15
        && let Some(space) = shown.iter().rposition(|&b| b == b' ')
    {
        shown = &shown[..space];
    }
    let mut title = [0; 16];
    title[..shown.len()].copy_from_slice(shown);
    title
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::linux_title;

    #[test]
    fn linux_title_is_cut_at_a_space() {
        assert_eq!(&linux_title(b"srv", b"/x"), b"tmux: srv (/x)\0\0");
        assert_eq!(&linux_title(b"server", b"/tmp/s"), b"tmux: server\0\0\0\0");
        assert_eq!(
            &linux_title(b"serverserver", b"/s"),
            b"tmux:\0\0\0\0\0\0\0\0\0\0\0"
        );
    }
}

#[cfg(target_os = "macos")]
pub unsafe fn setproctitle_(_: *const u8, _: *const u8, _: *const u8) {}

/// FreeBSD has setproctitle, which puts the program name in front.
#[cfg(target_os = "freebsd")]
pub unsafe fn setproctitle_(_fmt: *const u8, name: *const u8, socket_path: *const u8) {
    unsafe { libc::setproctitle(c"%s (%s)".as_ptr(), name, socket_path) }
}
