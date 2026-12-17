//! Which size a window takes from the clients that show it (run 56,
//! ENG-441): resize.c's decisions over plain values.
//!
//! The adapter (`src/window/resize.rs`) describes every client as a
//! [`SizeClient`], in the order of the client list, and these functions
//! work out the size: [`ignores_size`] (a client that does not count),
//! [`calculate_size`] (`clients_calculate_size`, for window-size largest,
//! smallest, latest and manual) and [`default_size`] (the size of a new
//! window, `default_window_size`). Whether a window's size changes now or
//! later is `WindowState::size_change`.

#![forbid(unsafe_code)]

use crate::server::client::{CLIENT_NOSIZEFLAGS, ClientFlag};
use crate::window::{WINDOW_MAXIMUM, WINDOW_MINIMUM};

/// Window size option.
#[repr(i32)]
#[derive(Copy, Clone, Eq, PartialEq, num_enum::TryFromPrimitive)]
pub enum WindowSizeOption {
    Largest,
    Smallest,
    Manual,
    Latest,
}

/// What sizing needs to know of one client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SizeClient {
    /// The client has a session.
    pub attached: bool,
    pub flags: ClientFlag,
    /// This is the client the caller asks for (the one making a new
    /// window): it counts even when ignored or skipped.
    pub given: bool,
    /// The caller's own reason not to count this client (C's
    /// `skip_client`: not in the session, or aggressive-resize and the
    /// window is not its current one).
    pub skipped: bool,
    /// The client's session has the window (for window-size latest).
    pub has_window: bool,
    /// The client is the window's latest client.
    pub latest: bool,
    /// The terminal's size without the status lines.
    pub size: (u32, u32),
    /// The client's own size for this window (refresh-client -C
    /// @id:WxH), when it set one.
    pub window_size: Option<(u32, u32)>,
    /// The size of a cell in pixels.
    pub pixels: (u32, u32),
}

/// A window size in cells and the size of a cell in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub sx: u32,
    pub sy: u32,
    pub xpixel: u32,
    pub ypixel: u32,
}

/// Whether `c` does not count for sizes (resize.c's
/// `ignore_client_size)`: it has no session, is dead, suspended or
/// exiting, it has ignore-size while another attached client does not,
/// or it is a control client that never said its size.
pub fn ignores_size(c: &SizeClient, all: &[SizeClient]) -> bool {
    if !c.attached || c.flags.intersects(CLIENT_NOSIZEFLAGS) {
        return true;
    }
    if c.flags.intersects(ClientFlag::IGNORESIZE)
        && all.iter().any(|o| {
            o.attached
                && !o.flags.intersects(CLIENT_NOSIZEFLAGS)
                && !o.flags.intersects(ClientFlag::IGNORESIZE)
        })
    {
        return true;
    }
    c.flags.intersects(ClientFlag::CONTROL)
        && !c.flags.intersects(ClientFlag::SIZECHANGED)
        && !c.flags.intersects(ClientFlag::WINDOWSIZECHANGED)
}

/// Whether `c` takes part: the given client always, the others unless
/// ignored or skipped.
fn counts(c: &SizeClient, all: &[SizeClient]) -> bool {
    c.given || (!ignores_size(c, all) && !c.skipped)
}

/// The size the clients give a window for window-size `kind`
/// (`clients_calculate_size`). `manual` is the window's manual size, None
/// when there is no window yet. None when no client gives a size: the
/// caller keeps the size it has, or a new window takes default-size.
pub fn calculate_size(
    kind: WindowSizeOption,
    manual: Option<(u32, u32)>,
    clients: &[SizeClient],
) -> Option<Size> {
    let has_window = manual.is_some();
    // Start with 0 for largest and the largest number for smallest or
    // latest.
    let (mut sx, mut sy) = match (kind, manual) {
        (WindowSizeOption::Largest, _) => (0, 0),
        (WindowSizeOption::Manual, Some(manual)) => manual,
        _ => (u32::MAX, u32::MAX),
    };
    let (mut xpixel, mut ypixel) = (0, 0);

    if kind != WindowSizeOption::Manual {
        // For latest only the latest client counts when more than one
        // client has the window.
        let with_window = if kind == WindowSizeOption::Latest && has_window {
            clients
                .iter()
                .filter(|c| !ignores_size(c, clients) && c.has_window)
                .count()
        } else {
            0
        };
        for c in clients.iter().filter(|c| counts(c, clients)) {
            if kind == WindowSizeOption::Latest && with_window > 1 && !c.latest {
                continue;
            }
            // The client's own size for the window when it has one.
            let (cx, cy) = match c.window_size {
                Some((wx, wy)) if has_window && wx != 0 && wy != 0 => (wx, wy),
                _ => c.size,
            };
            if kind == WindowSizeOption::Largest {
                sx = sx.max(cx);
                sy = sy.max(cy);
            } else {
                sx = sx.min(cx);
                sy = sy.min(cy);
            }
            if c.pixels.0 > xpixel && c.pixels.1 > ypixel {
                (xpixel, ypixel) = c.pixels;
            }
        }
    }

    // No size may be larger than a client's own size for the window.
    if has_window {
        for c in clients.iter().filter(|c| counts(c, clients)) {
            if !c.flags.intersects(ClientFlag::WINDOWSIZECHANGED) {
                continue;
            }
            let Some((wx, wy)) = c.window_size else { continue };
            if wx != 0 && sx > wx {
                sx = wx;
            }
            if wy != 0 && sy > wy {
                sy = wy;
            }
        }
    }

    let found = match kind {
        WindowSizeOption::Manual => has_window,
        WindowSizeOption::Largest => sx != 0 && sy != 0,
        _ => sx != u32::MAX && sy != u32::MAX,
    };
    found.then_some(Size { sx, sy, xpixel, ypixel })
}

/// The size of a new window, or of an existing one for resize-window -A
/// and -a (`default_window_size)`: for latest the given client's own
/// size, otherwise what the clients give, otherwise `default_size` (the
/// session's default-size, "`WxH`", 80x24 when it does not read), within
/// the window limits. A control client never counts as the given one.
pub fn default_size(
    kind: WindowSizeOption,
    manual: Option<(u32, u32)>,
    clients: &[SizeClient],
    default_size: &[u8],
) -> Size {
    let given = clients.iter().find(|c| c.given);
    let mut size = match given {
        Some(c) if kind == WindowSizeOption::Latest && !ignores_size(c, clients) => Size {
            sx: c.size.0,
            sy: c.size.1,
            xpixel: c.pixels.0,
            ypixel: c.pixels.1,
        },
        _ => {
            let control_given = given.is_some_and(|c| c.flags.intersects(ClientFlag::CONTROL));
            let clients: Vec<SizeClient> = clients
                .iter()
                .map(|c| SizeClient {
                    given: c.given && !control_given,
                    ..*c
                })
                .collect();
            calculate_size(kind, manual, &clients).unwrap_or_else(|| {
                let (sx, sy) = parse_size(default_size).unwrap_or((80, 24));
                Size {
                    sx,
                    sy,
                    xpixel: 0,
                    ypixel: 0,
                }
            })
        }
    };
    size.sx = size.sx.clamp(WINDOW_MINIMUM, WINDOW_MAXIMUM);
    size.sy = size.sy.clamp(WINDOW_MINIMUM, WINDOW_MAXIMUM);
    size
}

/// Reads "`WxH`" as C's sscanf("%ux%u") does for the values default-size
/// allows (digits): None unless both numbers are there. A number too
/// large for 32 bits is the largest one.
pub fn parse_size(text: &[u8]) -> Option<(u32, u32)> {
    fn number(text: &[u8]) -> Option<(u32, &[u8])> {
        let digits = text.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        let value = text[..digits]
            .iter()
            .fold(0u64, |n, &d| n.saturating_mul(10).saturating_add(u64::from(d - b'0')));
        Some((u32::try_from(value).unwrap_or(u32::MAX), &text[digits..]))
    }
    let (sx, rest) = number(text)?;
    let rest = rest.strip_prefix(b"x")?;
    let (sy, _) = number(rest)?;
    Some((sx, sy))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An attached client of `sx` by `sy` that has the window.
    fn client(sx: u32, sy: u32) -> SizeClient {
        SizeClient {
            attached: true,
            flags: ClientFlag::empty(),
            given: false,
            skipped: false,
            has_window: true,
            latest: false,
            size: (sx, sy),
            window_size: None,
            pixels: (0, 0),
        }
    }

    fn cells(size: Option<Size>) -> Option<(u32, u32)> {
        size.map(|s| (s.sx, s.sy))
    }

    #[test]
    fn largest_and_smallest_take_each_dimension_apart() {
        let clients = [client(100, 20), client(70, 30)];
        assert_eq!(cells(calculate_size(WindowSizeOption::Largest, Some((80, 24)), &clients)), Some((100, 30)));
        assert_eq!(cells(calculate_size(WindowSizeOption::Smallest, Some((80, 24)), &clients)), Some((70, 20)));
        assert_eq!(calculate_size(WindowSizeOption::Smallest, Some((80, 24)), &[]), None);
        assert_eq!(calculate_size(WindowSizeOption::Largest, Some((80, 24)), &[]), None);
    }

    #[test]
    fn latest_takes_the_latest_client_when_there_are_several() {
        let mut clients = [client(100, 30), client(70, 20)];
        clients[0].latest = true;
        assert_eq!(cells(calculate_size(WindowSizeOption::Latest, Some((80, 24)), &clients)), Some((100, 30)));
        // With one client that has the window it is that one.
        clients[1].has_window = false;
        clients[1].skipped = true;
        clients[0].latest = false;
        assert_eq!(cells(calculate_size(WindowSizeOption::Latest, Some((80, 24)), &clients)), Some((100, 30)));
    }

    #[test]
    fn manual_keeps_the_manual_size_unless_a_client_wants_less() {
        let mut clients = [client(100, 30)];
        assert_eq!(cells(calculate_size(WindowSizeOption::Manual, Some((60, 15)), &clients)), Some((60, 15)));
        assert_eq!(calculate_size(WindowSizeOption::Manual, None, &clients), None);
        clients[0].flags = ClientFlag::WINDOWSIZECHANGED;
        clients[0].window_size = Some((50, 0));
        assert_eq!(cells(calculate_size(WindowSizeOption::Manual, Some((60, 15)), &clients)), Some((50, 15)));
    }

    #[test]
    fn a_window_size_of_a_client_replaces_and_clamps() {
        let mut big = client(100, 30);
        big.flags = ClientFlag::CONTROL | ClientFlag::WINDOWSIZECHANGED;
        big.window_size = Some((60, 15));
        let clients = [big, client(120, 40)];
        // Its own size for the window replaces its terminal's, and no
        // client gets more.
        assert_eq!(cells(calculate_size(WindowSizeOption::Largest, Some((80, 24)), &clients)), Some((60, 15)));
        // Without a window there is no window size.
        assert_eq!(cells(calculate_size(WindowSizeOption::Largest, None, &clients)), Some((120, 40)));
    }

    #[test]
    fn clients_that_do_not_count() {
        let mut gone = client(200, 60);
        gone.flags = ClientFlag::SUSPENDED;
        let mut detached = client(200, 60);
        detached.attached = false;
        let mut control = client(200, 60);
        control.flags = ClientFlag::CONTROL;
        let mut skipped = client(200, 60);
        skipped.skipped = true;
        let mut clients = [gone, detached, control, skipped, client(90, 25)];
        assert_eq!(cells(calculate_size(WindowSizeOption::Largest, Some((80, 24)), &clients)), Some((90, 25)));
        // The given client counts all the same.
        clients[3].given = true;
        assert_eq!(cells(calculate_size(WindowSizeOption::Largest, Some((80, 24)), &clients)), Some((200, 60)));
    }

    #[test]
    fn ignore_size_counts_only_when_every_client_has_it() {
        let mut ignoring = client(200, 60);
        ignoring.flags = ClientFlag::IGNORESIZE;
        let both = [ignoring, client(90, 25)];
        assert!(ignores_size(&both[0], &both));
        assert_eq!(cells(calculate_size(WindowSizeOption::Largest, Some((80, 24)), &both)), Some((90, 25)));
        let alone = [ignoring];
        assert!(!ignores_size(&alone[0], &alone));
    }

    #[test]
    fn pixels_come_from_a_client_with_larger_cells() {
        let mut a = client(80, 24);
        a.pixels = (8, 16);
        let mut b = client(80, 24);
        b.pixels = (10, 12);
        let size = calculate_size(WindowSizeOption::Smallest, Some((80, 24)), &[a, b]).unwrap();
        assert_eq!((size.xpixel, size.ypixel), (8, 16));
    }

    #[test]
    fn a_new_window_takes_the_given_client_for_latest_or_default_size() {
        let mut given = client(100, 30);
        given.given = true;
        given.pixels = (9, 18);
        let size = default_size(WindowSizeOption::Latest, None, &[given, client(70, 20)], b"50x12");
        assert_eq!(size, Size { sx: 100, sy: 30, xpixel: 9, ypixel: 18 });
        let size = default_size(WindowSizeOption::Manual, None, &[given], b"50x12");
        assert_eq!((size.sx, size.sy), (50, 12));
        let size = default_size(WindowSizeOption::Smallest, None, &[], b"bad");
        assert_eq!((size.sx, size.sy), (80, 24));
        // A control client is never the given one.
        let mut control = given;
        control.flags = ClientFlag::CONTROL;
        let size = default_size(WindowSizeOption::Smallest, None, &[control], b"50x12");
        assert_eq!((size.sx, size.sy), (50, 12));
        // The limits hold.
        let size = default_size(WindowSizeOption::Manual, None, &[], b"0x99999999999");
        assert_eq!((size.sx, size.sy), (WINDOW_MINIMUM, WINDOW_MAXIMUM));
    }

    #[test]
    fn sizes_read_as_sscanf_reads_them() {
        assert_eq!(parse_size(b"80x24"), Some((80, 24)));
        assert_eq!(parse_size(b"80x"), None);
        assert_eq!(parse_size(b"x24"), None);
        assert_eq!(parse_size(b""), None);
        assert_eq!(parse_size(b"5x7junk"), Some((5, 7)));
    }
}
