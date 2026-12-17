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
//! refresh-client, converted to run in a [`CmdCtx`].

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::context::{
    ClientRefresh, CmdCtx, CmdFlow, CmdResult, PanDirection, PaneOutputState,
};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};
use crate::compat::strtonum_;
use crate::monitor::monitor_parse;
use crate::tty::keys::tty_keys_colours;
use crate::window::{PaneId, WINDOW_MAXIMUM, WINDOW_MINIMUM};

pub static CMD_REFRESH_CLIENT_ENTRY: CmdEntry = CmdEntry {
    name: "refresh-client",
    alias: Some("refresh"),

    args: ArgsParse::new("A:B:cC:Df:r:F:lLRSt:U", 0, 1, None),
    usage: "[-cDlLRSU] [-A pane:state] [-B name:what:format] [-C XxY] [-f flags] [-r pane:report] [-t target-client] [adjustment]",

    flags: CmdFlag::CMD_AFTERHOOK.union(CmdFlag::CMD_CLIENT_TFLAG),
    exec: cmd_refresh_client_exec,
    source: CmdEntryFlag::NONE,
    target: CmdEntryFlag::NONE,
};

/// What refresh-client refuses, with C's messages.
#[derive(Debug, thiserror::Error)]
pub enum RefreshError {
    #[error("adjustment {0}")]
    Adjustment(&'static str),
    #[error("not a control client")]
    NotControl,
    #[error("size too small or too big")]
    SizeRange,
    #[error("bad size argument")]
    BadSize,
}

/// Reads an unsigned number as sscanf's %u does: blanks, then an
/// optional sign, then digits. A value too large becomes `UINT_MAX` here
/// as strtoul's `ULONG_MAX` does in an unsigned int, a minus sign
/// negates it in unsigned arithmetic. Returns the value and the rest.
fn scan_u32(text: &[u8]) -> Option<(u32, &[u8])> {
    let start = text.iter().position(|b| !b" \t\n\x0b\x0c\r".contains(b)).unwrap_or(text.len());
    let mut rest = &text[start..];
    let negative = match rest.first() {
        Some(b'-') => {
            rest = &rest[1..];
            true
        }
        Some(b'+') => {
            rest = &rest[1..];
            false
        }
        _ => false,
    };
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let value = rest[..digits]
        .iter()
        .try_fold(0u64, |n, &d| n.checked_mul(10)?.checked_add(u64::from(d - b'0')))
        .unwrap_or(u64::MAX);
    let value = if negative { value.wrapping_neg() } else { value };
    // C stores strtoul's unsigned long in an unsigned int.
    Some((value as u32, &rest[digits..]))
}

/// Two numbers with `separator` between them (sscanf's "%u,%u" and
/// "%ux%u"), anything after them ignored.
fn scan_pair(text: &[u8], separator: u8) -> Option<(u32, u32)> {
    let (x, rest) = scan_u32(text)?;
    let rest = rest.strip_prefix(&[separator])?;
    let (y, _) = scan_u32(rest)?;
    Some((x, y))
}

/// A pane and what follows the colon in `%pane:rest` (-A and -r), as C
/// splits it: anything between the number and the colon is ignored.
fn pane_value(value: &[u8]) -> Option<(PaneId, &[u8])> {
    let colon = value.iter().position(|&b| b == b':')?;
    let (id, _) = scan_u32(value[..colon].strip_prefix(b"%")?)?;
    Some((PaneId(id), &value[colon + 1..]))
}

/// The state named by -A's value after the pane.
fn output_state(name: &[u8]) -> Option<PaneOutputState> {
    match name {
        b"on" => Some(PaneOutputState::On),
        b"off" => Some(PaneOutputState::Off),
        b"continue" => Some(PaneOutputState::Continue),
        b"pause" => Some(PaneOutputState::Pause),
        _ => None,
    }
}

/// A size refresh-client -C takes.
fn check_size(x: u32, y: u32) -> Result<(u32, u32), RefreshError> {
    let fits = |n| (WINDOW_MINIMUM..=WINDOW_MAXIMUM).contains(&n);
    if fits(x) && fits(y) {
        Ok((x, y))
    } else {
        Err(RefreshError::SizeRange)
    }
}

/// -C's value: `@window:XxY` sets a window's size, `@window:` (or
/// anything else after `@window`) takes it away, `X,Y` or `XxY` is the
/// client's size.
fn control_size(value: &[u8]) -> Result<ClientRefresh, RefreshError> {
    if let Some(rest) = value.strip_prefix(b"@")
        && let Some((window, rest)) = scan_u32(rest)
    {
        if let Some(size) = rest.strip_prefix(b":")
            && let Some((x, y)) = scan_pair(size, b'x')
        {
            let size = check_size(x, y)?;
            return Ok(ClientRefresh::WindowSize { window, size: Some(size) });
        }
        return Ok(ClientRefresh::WindowSize { window, size: None });
    }
    let (x, y) = scan_pair(value, b',')
        .or_else(|| scan_pair(value, b'x'))
        .ok_or(RefreshError::BadSize)?;
    let (x, y) = check_size(x, y)?;
    Ok(ClientRefresh::Size(x, y))
}

/// Where a client's view of a window is after a pan, from `offset`, in a
/// window of `window` cells on a terminal of `terminal` cells. Left and
/// up stop at 0. Right and down stop where the window ends, except that
/// C's unsigned difference wraps when the window is smaller than the
/// terminal, which leaves no limit (kept, a debug build panicked there).
pub fn pan_offset(
    direction: PanDirection,
    adjust: u32,
    offset: (u32, u32),
    window: (u32, u32),
    terminal: (u32, u32),
) -> (u32, u32) {
    let (ox, oy) = offset;
    match direction {
        PanDirection::Left => (ox.saturating_sub(adjust), oy),
        PanDirection::Up => (ox, oy.saturating_sub(adjust)),
        PanDirection::Right => (ox.wrapping_add(adjust).min(window.0.wrapping_sub(terminal.0)), oy),
        PanDirection::Down => (ox, oy.wrapping_add(adjust).min(window.1.wrapping_sub(terminal.1))),
    }
}

/// refresh-client: redraws the target client (-S only its status
/// line), or pans its view of the window (-L, -R, -U, -D by the
/// adjustment, -c back), asks its terminal for the clipboard (-l), sets
/// its flags (-f, -F) or passes on a colour of its terminal (-r). For a
/// control client it also turns pane output on and off (-A), changes
/// subscriptions (-B) and sets sizes (-C).
fn cmd_refresh_client_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    // CMD_CLIENT_TFLAG without CANFAIL: the queue found one.
    let Some(tc) = ctx.target_client() else {
        debug_assert!(false, "refresh-client without a target client");
        return Ok(CmdFlow::Done);
    };
    let client = tc.id;

    let pan = [
        ('L', PanDirection::Left),
        ('R', PanDirection::Right),
        ('U', PanDirection::Up),
        ('D', PanDirection::Down),
    ]
    .into_iter()
    .find(|(flag, _)| args.has(*flag));
    if args.has('c') || pan.is_some() {
        let adjust = match args.string(0) {
            None => 1,
            Some(text) => {
                let text = std::str::from_utf8(text).map_err(|_| RefreshError::Adjustment("invalid"))?;
                strtonum_(text, 1u32, i32::MAX as u32)
                    .map_err(|e| RefreshError::Adjustment(e.to_str().unwrap_or("invalid")))?
            }
        };
        let change = match pan {
            Some((_, direction)) if !args.has('c') => ClientRefresh::Pan(direction, adjust),
            _ => ClientRefresh::PanClear,
        };
        ctx.refresh(client, change);
        return Ok(CmdFlow::Done);
    }

    if args.has('l') {
        ctx.refresh(client, ClientRefresh::QueryClipboard);
        return Ok(CmdFlow::Done);
    }

    // -F is an alias for -f.
    for flag in ['F', 'f'] {
        if let Some(flags) = args.get(flag) {
            ctx.refresh(client, ClientRefresh::SetFlags(flags.to_vec()));
        }
    }
    if let Some(value) = args.get('r')
        && let Some((pane, answer)) = pane_value(value)
        && let Some((fg, colour)) = tty_keys_colours(answer)
    {
        ctx.refresh(client, ClientRefresh::PaneColour { pane, fg, colour });
    }

    if args.has('A') {
        if !tc.control {
            return Err(RefreshError::NotControl.into());
        }
        for value in args.values('A') {
            if let Some((pane, state)) = pane_value(value)
                && let Some(state) = output_state(state)
            {
                ctx.refresh(client, ClientRefresh::PaneOutput { pane, state });
            }
        }
        return Ok(CmdFlow::Done);
    }
    if args.has('B') {
        if !tc.control {
            return Err(RefreshError::NotControl.into());
        }
        for value in args.values('B') {
            let value = String::from_utf8_lossy(value);
            let change = match monitor_parse(&value) {
                Some((name, target, format)) => ClientRefresh::Subscribe { name, target, format },
                // A plain name removes that subscription. So does anything
                // else that does not parse, as in tmux 3.8: the whole value
                // is taken as the name, so `foo:bogus:x` removes nothing and
                // leaves `foo` alone. Copied on purpose, see "3.8 oddities
                // copied on purpose" in the project notes.
                None => ClientRefresh::Unsubscribe(value.into_owned()),
            };
            ctx.refresh(client, change);
        }
        return Ok(CmdFlow::Done);
    }
    if let Some(value) = args.get('C') {
        if !tc.control {
            return Err(RefreshError::NotControl.into());
        }
        let change = control_size(value)?;
        ctx.refresh(client, change);
        return Ok(CmdFlow::Done);
    }

    ctx.refresh(client, ClientRefresh::Redraw { status_only: args.has('S') });
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::client::ClientId;
    use crate::cmd::context::testing::{args, ctx, parts};
    use crate::cmd::context::{ClientInfo, CmdEffect};
    use crate::monitor::MonitorTarget;

    /// Runs refresh-client on client 4, a control client with `control`,
    /// and returns the changes or the error.
    fn run(flags: &[(char, Option<&str>)], values: &[&str], control: bool) -> Result<Vec<ClientRefresh>, String> {
        let a = args(flags, values);
        let mut p = parts();
        p.target_client = Some(ClientInfo {
            id: ClientId(4),
            attached: true,
            control,
            read_only: false,
        });
        let mut c = ctx(&a, p);
        let result = cmd_refresh_client_exec(&mut c);
        let changes = c
            .take_effects()
            .into_iter()
            .map(|e| match e {
                CmdEffect::Refresh { client: ClientId(4), change } => change,
                _ => panic!("not a refresh of client 4"),
            })
            .collect();
        match result {
            Ok(_) => Ok(changes),
            Err(e) => Err(e.to_string()),
        }
    }

    fn error(flags: &[(char, Option<&str>)], values: &[&str], control: bool) -> String {
        match run(flags, values, control) {
            Ok(_) => panic!("{flags:?} {values:?} passed"),
            Err(e) => e,
        }
    }

    #[test]
    fn scans_numbers_as_sscanf() {
        assert_eq!(scan_u32(b" 12x"), Some((12, &b"x"[..])));
        assert_eq!(scan_u32(b"+3"), Some((3, &b""[..])));
        assert_eq!(scan_u32(b"-1"), Some((u32::MAX, &b""[..])));
        assert_eq!(scan_u32(b"99999999999999999999999"), Some((u32::MAX, &b""[..])));
        assert_eq!(scan_u32(b"x"), None);
        assert_eq!(scan_pair(b"80x24junk", b'x'), Some((80, 24)));
        assert_eq!(scan_pair(b"80,24", b'x'), None);
        assert_eq!(pane_value(b"%12:on"), Some((PaneId(12), &b"on"[..])));
        assert_eq!(pane_value(b"%12junk:on"), Some((PaneId(12), &b"on"[..])));
        assert_eq!(pane_value(b"12:on"), None);
        assert_eq!(pane_value(b"%12"), None);
    }

    #[test]
    fn pans_within_the_window() {
        use PanDirection::*;
        let at = |d, n, offset| pan_offset(d, n, offset, (100, 50), (80, 24));
        assert_eq!(at(Left, 5, (3, 3)), (0, 3));
        assert_eq!(at(Up, 2, (3, 3)), (3, 1));
        assert_eq!(at(Right, 5, (10, 0)), (15, 0));
        assert_eq!(at(Right, 50, (10, 0)), (20, 0));
        assert_eq!(at(Down, 50, (0, 10)), (0, 26));
        // A window smaller than the terminal leaves no limit, as in C.
        assert_eq!(pan_offset(Right, 5, (0, 0), (10, 10), (80, 24)), (5, 0));
    }

    #[test]
    fn pan_flags_and_adjustment() {
        assert_eq!(run(&[('L', None)], &[], false), Ok(vec![ClientRefresh::Pan(PanDirection::Left, 1)]));
        assert_eq!(run(&[('D', None)], &["7"], false), Ok(vec![ClientRefresh::Pan(PanDirection::Down, 7)]));
        assert_eq!(run(&[('c', None), ('R', None)], &[], false), Ok(vec![ClientRefresh::PanClear]));
        assert_eq!(error(&[('U', None)], &["0"], false), "adjustment too small");
        assert_eq!(error(&[('U', None)], &["x"], false), "adjustment invalid");
    }

    #[test]
    fn redraws_and_client_changes() {
        assert_eq!(run(&[], &[], false), Ok(vec![ClientRefresh::Redraw { status_only: false }]));
        assert_eq!(run(&[('S', None)], &[], false), Ok(vec![ClientRefresh::Redraw { status_only: true }]));
        assert_eq!(run(&[('l', None)], &[], false), Ok(vec![ClientRefresh::QueryClipboard]));
        assert_eq!(
            run(&[('F', Some("a")), ('f', Some("b")), ('r', Some("%1:rgb:ff/00/00"))], &[], false),
            Ok(vec![
                ClientRefresh::SetFlags(b"a".to_vec()),
                ClientRefresh::SetFlags(b"b".to_vec()),
                ClientRefresh::Redraw { status_only: false },
            ])
        );
        // A complete background answer.
        let changes = run(&[('r', Some("%1:\x1b]11;rgb:ffff/0000/0000\x1b\\"))], &[], false).unwrap();
        assert!(
            matches!(changes[0], ClientRefresh::PaneColour { pane: PaneId(1), fg: false, .. }),
            "{changes:?}"
        );
    }

    #[test]
    fn control_only_changes() {
        for flag in ['A', 'B', 'C'] {
            assert_eq!(error(&[(flag, Some("x"))], &[], false), "not a control client");
        }
        assert_eq!(
            run(&[('A', Some("%1:on")), ('A', Some("%2:pause")), ('A', Some("%3:bad"))], &[], true),
            Ok(vec![
                ClientRefresh::PaneOutput { pane: PaneId(1), state: PaneOutputState::On },
                ClientRefresh::PaneOutput { pane: PaneId(2), state: PaneOutputState::Pause },
            ])
        );
        assert_eq!(
            run(&[('B', Some("n:%*:#{pane_id}")), ('B', Some("n"))], &[], true),
            Ok(vec![
                ClientRefresh::Subscribe {
                    name: "n".into(),
                    target: MonitorTarget::AllPanes,
                    format: "#{pane_id}".into()
                },
                ClientRefresh::Unsubscribe("n".into()),
            ])
        );
    }

    #[test]
    fn control_sizes() {
        let size = |value: &str| run(&[('C', Some(value))], &[], true);
        assert_eq!(size("80x24"), Ok(vec![ClientRefresh::Size(80, 24)]));
        assert_eq!(size("80,24"), Ok(vec![ClientRefresh::Size(80, 24)]));
        assert_eq!(
            size("@2:100x30"),
            Ok(vec![ClientRefresh::WindowSize { window: 2, size: Some((100, 30)) }])
        );
        assert_eq!(size("@2:"), Ok(vec![ClientRefresh::WindowSize { window: 2, size: None }]));
        assert_eq!(size("@2"), Ok(vec![ClientRefresh::WindowSize { window: 2, size: None }]));
        assert_eq!(size("x").unwrap_err(), "bad size argument");
        assert_eq!(size("0x24").unwrap_err(), "size too small or too big");
        assert_eq!(size("@2:10x99999").unwrap_err(), "size too small or too big");
    }
}
