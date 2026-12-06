// Copyright (c) 2008 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! send-keys and send-prefix, converted to run in a [`CmdCtx`].
//!
//! The command works out which keys an argument stands for (a key
//! name, a byte with -H, or each character with -l or when the name
//! is no key) and records them as a [`SentKey`] list. Sending them is an
//! effect, because where a key goes (the pane, its mode's key table, a
//! client) and whether the pane takes it depend on the pane when the
//! key is sent.

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult, SentKey};
use crate::cmd_::options_access::OptionTree;
use crate::compat::strtonum_;
use crate::key_string::{key_string_lookup_bytes, key_string_lookup_name};
use crate::utf8::{Utf8Data, Utf8State};
use crate::{CmdExec, KEYC_LITERAL, args_parse, cmd_entry, cmd_entry_flag, cmd_find_flags, cmd_find_type, cmd_flag, key_code};

pub static CMD_SEND_KEYS_ENTRY: cmd_entry = cmd_entry {
    name: "send-keys",
    alias: Some("send"),

    args: args_parse::new("c:FHKlMN:Rt:X", 0, -1, None),
    usage: "[-FHKlMRX] [-c target-client] [-N repeat-count] [-t target-pane] [key ...]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),

    flags: cmd_flag::CMD_AFTERHOOK
        .union(cmd_flag::CMD_CLIENT_CFLAG)
        .union(cmd_flag::CMD_CLIENT_CANFAIL)
        .union(cmd_flag::CMD_READONLY),
    exec: CmdExec::Ctx(cmd_send_keys_exec),

    source: cmd_entry_flag::zeroed(),
};

pub static CMD_SEND_PREFIX_ENTRY: cmd_entry = cmd_entry {
    name: "send-prefix",
    alias: None,

    args: args_parse::new("2t:", 0, 0, None),
    usage: "[-2] [-t target-pane]",

    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: CmdExec::Ctx(cmd_send_prefix_exec),
    source: cmd_entry_flag::zeroed(),
};

/// What send-keys refuses, with C's messages.
#[derive(Debug, thiserror::Error)]
pub enum SendKeysError {
    #[error("client is read-only")]
    ReadOnly,
    /// -N that is not a number from 1.
    #[error("repeat count {0}")]
    RepeatCount(&'static str),
    #[error("not in a mode")]
    NotInAMode,
    #[error("no mouse target")]
    NoMouseTarget,
}

/// The checks send-keys and send-prefix share (3.8 and upstream
/// 90ac7184): a read-only client may send only mode commands (-X), only
/// to itself, unless the command runs in the global queue (a hook), and
/// keys sent through a read-only client (-K) are refused.
fn check_read_only(ctx: &CmdCtx<'_>) -> Result<(), SendKeysError> {
    let args = ctx.args();
    let x = args.has('X');
    let tc = ctx.target_client();
    if let Some(c) = ctx.client()
        && c.read_only
        && !ctx.in_global_queue()
        && (Some(c.id) != tc.map(|tc| tc.id) || !x)
    {
        return Err(SendKeysError::ReadOnly);
    }
    if !x && !args.has('M') && args.has('K') && tc.is_some_and(|tc| tc.read_only) {
        return Err(SendKeysError::ReadOnly);
    }
    Ok(())
}

/// A -H value as C reads it with strtol in base 16: blanks, a sign and
/// "0x" may come first, the rest must be hex digits up to the end, and
/// the value a byte. None skips the argument.
fn hex_byte(text: &[u8]) -> Option<u8> {
    if text.is_empty() {
        return None;
    }
    let mut rest = text;
    while let [b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r', tail @ ..] = rest {
        rest = tail;
    }
    let negative = match rest {
        [b'-', tail @ ..] => {
            rest = tail;
            true
        }
        [b'+', tail @ ..] => {
            rest = tail;
            false
        }
        _ => false,
    };
    // strtol takes "0x" only with a hex digit after it, else the 0 alone.
    if let [b'0', b'x' | b'X', d, ..] = rest
        && d.is_ascii_hexdigit()
    {
        rest = &rest[2..];
    }
    if rest.is_empty() || !rest.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    // Leading zeros do not change the value. Anything longer is above a
    // byte (strtol clamps to LONG_MAX).
    let digits = {
        let start = rest.iter().position(|&b| b != b'0').unwrap_or(rest.len());
        &rest[start..]
    };
    if digits.len() > 2 {
        return None;
    }
    let value = digits.iter().fold(0u32, |n, &d| n * 16 + char::from(d).to_digit(16).unwrap_or(0));
    match (negative, value) {
        (_, 0) => Some(0),
        (true, _) => None,
        (false, v) => u8::try_from(v).ok(),
    }
}

/// The characters of `text` as `utf8_fromcstr` splits them: a valid UTF-8
/// sequence is one character, any other byte is one on its own.
fn characters(text: &[u8]) -> Vec<Utf8Data> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let mut ud = Utf8Data::empty();
        let mut more = ud.open(text[i]);
        if more == Utf8State::More {
            loop {
                i += 1;
                if i >= text.len() || more != Utf8State::More {
                    break;
                }
                more = ud.append(text[i]);
            }
            if more == Utf8State::Done {
                out.push(ud);
                continue;
            }
            i -= usize::from(ud.have);
        }
        let mut one = Utf8Data::empty();
        one.data[0] = text[i];
        one.have = 1;
        one.size = 1;
        one.width = 1;
        out.push(one);
        i += 1;
    }
    out
}

/// The keys of each character of `text`, as send-keys -l sends them.
/// A character that is no Unicode character is left out.
fn literal_keys(text: &[u8]) -> Vec<key_code> {
    characters(text)
        .iter()
        .filter_map(|ud| {
            if ud.size == 1 && ud.data[0] <= 0x7f {
                Some(key_code::from(ud.data[0]))
            } else {
                ud.encode().ok().map(key_code::from)
            }
        })
        .collect()
}

/// The keys one argument stands for (C's `cmd_send_keys_inject_string`).
fn argument_keys(text: &[u8], hex: bool, literal: bool) -> Vec<SentKey> {
    if hex {
        return vec![match hex_byte(text) {
            Some(byte) => SentKey::Key(KEYC_LITERAL | key_code::from(byte)),
            None => SentKey::Skip,
        }];
    }
    let characters = literal_keys(text);
    if !literal && let Some(key) = key_string_lookup_bytes(text) {
        return vec![SentKey::Named { key, fallback: characters }];
    }
    characters.into_iter().map(SentKey::Key).collect()
}

/// Parses -N's expanded value as C's strtonum from 1 to `UINT_MAX`.
fn repeat_count(value: &[u8]) -> Result<u32, SendKeysError> {
    let text = std::str::from_utf8(value).map_err(|_| SendKeysError::RepeatCount("invalid"))?;
    strtonum_(text, 1u32, u32::MAX).map_err(|e| SendKeysError::RepeatCount(e.to_str().unwrap_or("invalid")))
}

/// send-keys: sends keys to the target pane, or through the target
/// client's key tables (-K). Arguments are key names, or text with -l,
/// or bytes in hex with -H. -N repeats them, or sets the repeat count of
/// the pane's mode. -X runs the arguments as a command of the pane's
/// mode, -M passes on the mouse event that ran the command, -R resets
/// the pane's terminal first. Without keys it sends the key that ran
/// the command.
fn cmd_send_keys_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    check_read_only(ctx)?;
    // The target is a pane without CANFAIL: the queue found one.
    let Some(pane) = ctx.target_pane() else {
        debug_assert!(false, "send-keys without a target pane");
        return Ok(CmdFlow::Done);
    };
    let tc = ctx.target_client().map(|tc| tc.id);
    let count = args.count();
    let x = args.has('X');

    let mut repeat = 1;
    if let Some(value) = args.get('N') {
        let expanded = ctx.expand_target(value);
        repeat = repeat_count(&expanded)?;
        if let Some(mode) = pane.mode
            && (x || count == 0)
        {
            if !mode.has_command {
                return Err(SendKeysError::NotInAMode.into());
            }
            ctx.set_mode_prefix(pane.id, repeat);
        }
    }

    if x {
        if !pane.mode.is_some_and(|m| m.has_command) {
            return Err(SendKeysError::NotInAMode.into());
        }
        ctx.mode_command(pane.id, tc);
        return Ok(CmdFlow::Done);
    }

    if args.has('M') {
        if ctx.host().mouse_pane().is_none() {
            return Err(SendKeysError::NoMouseTarget.into());
        }
        ctx.mouse_key(tc);
        return Ok(CmdFlow::Done);
    }

    if args.has('R') {
        ctx.reset_pane(pane.id);
    }

    let through_client = args.has('K');
    if count == 0 {
        if args.has('N') || args.has('R') {
            return Ok(CmdFlow::Done);
        }
        let key = ctx.event_key();
        ctx.send_keys(pane.id, tc, through_client, vec![SentKey::Key(key)], repeat, through_client);
        return Ok(CmdFlow::Done);
    }

    let (hex, literal) = (args.has('H'), args.has('l'));
    let keys = (0..count)
        .filter_map(|i| args.string(i))
        .flat_map(|text| argument_keys(text, hex, literal))
        .collect();
    ctx.send_keys(pane.id, tc, through_client, keys, repeat, true);
    Ok(CmdFlow::Done)
}

/// send-prefix: sends the target session's prefix key, or prefix2 with
/// -2, to the target pane.
fn cmd_send_prefix_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    check_read_only(ctx)?;
    let (Some(pane), Some(session)) = (ctx.target_pane(), ctx.target_session().map(|s| s.id)) else {
        debug_assert!(false, "send-prefix without a target pane");
        return Ok(CmdFlow::Done);
    };
    let name = if ctx.args().has('2') { "prefix2" } else { "prefix" };
    let key = ctx
        .options()
        .get(OptionTree::Session(session), name)
        .map_or(crate::KEYC_NONE, |view| key_string_lookup_name(&view.value));
    let tc = ctx.target_client().map(|tc| tc.id);
    ctx.send_keys(pane.id, tc, false, vec![SentKey::Key(key)], 1, true);
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::cmd_::context::testing::{TestHost, args, ctx, ctx_with, parts};
    use crate::cmd_::context::{ClientInfo, CmdCtxParts, CmdEffect, PaneInfo, PaneMode, SessionInfo};
    use crate::cmd_::options_access::{OptionView, TestOptions};
    use crate::environ::Environ;
    use crate::{ClientId, KEYC_CTRL, PaneId, SessionId};

    fn client(id: u64, read_only: bool) -> ClientInfo {
        ClientInfo {
            id: ClientId(id),
            attached: true,
            control: false,
            read_only,
        }
    }

    /// Parts for pane 3 in session 1, from client 7 to client 5.
    fn target(mode: Option<PaneMode>) -> CmdCtxParts {
        let mut p = parts();
        p.client = Some(client(7, false));
        p.target_client = Some(client(5, false));
        p.target_session = Some(SessionInfo {
            id: SessionId(1),
            environ: Rc::new(Environ::default()),
        });
        p.target_pane = Some(PaneInfo {
            id: PaneId(3),
            exited: false,
            input_off: false,
            bracket_paste: false,
            mode,
            piped: false,
        });
        p
    }

    const COPY: Option<PaneMode> = Some(PaneMode { name: "copy-mode", has_command: true });
    const VIEW: Option<PaneMode> = Some(PaneMode { name: "view-mode", has_command: false });

    fn run(flags: &[(char, Option<&str>)], values: &[&str], p: CmdCtxParts) -> Result<Vec<CmdEffect>, String> {
        let a = args(flags, values);
        let mut c = ctx(&a, p);
        cmd_send_keys_exec(&mut c).map_err(|e| e.to_string())?;
        Ok(c.take_effects())
    }

    /// The keys of the one `SendKeys` effect, with its repeat count.
    fn sent(effects: &[CmdEffect]) -> (Vec<SentKey>, u32, bool, bool) {
        match effects {
            [CmdEffect::SendKeys {
                pane: PaneId(3),
                keys,
                repeat,
                through_client,
                after_item,
                ..
            }] => (keys.clone(), *repeat, *through_client, *after_item),
            _ => panic!("not one SendKeys"),
        }
    }

    /// The error of a run that must fail.
    fn error(flags: &[(char, Option<&str>)], values: &[&str], p: CmdCtxParts) -> String {
        match run(flags, values, p) {
            Ok(_) => panic!("{flags:?} {values:?} passed"),
            Err(e) => e,
        }
    }

    #[test]
    fn hex_bytes_as_strtol_reads_them() {
        for (text, want) in [
            ("41", Some(0x41)),
            ("0x41", Some(0x41)),
            ("  ff", Some(0xff)),
            ("+0a", Some(0x0a)),
            ("-0", Some(0)),
            ("000041", Some(0x41)),
            ("", None),
            ("100", None),
            ("-1", None),
            ("zz", None),
            ("4g", None),
            ("0x", None),
            ("41 ", None),
        ] {
            assert_eq!(hex_byte(text.as_bytes()), want, "{text:?}");
        }
    }

    #[test]
    fn characters_as_utf8_fromcstr_splits_them() {
        crate::screen_write::test_utf8_locale();
        let one = |bytes: &[u8]| {
            let ud = characters(bytes);
            assert_eq!(ud.len(), 1, "{bytes:?}");
            key_code::from(ud[0].encode().unwrap())
        };
        assert_eq!(literal_keys(b"ab"), [0x61, 0x62]);
        // é is one key, its packed character.
        assert_eq!(characters("é".as_bytes())[0].size, 2);
        assert_eq!(literal_keys("é".as_bytes()), [one("é".as_bytes())]);
        // A cut sequence: the lead byte is a character on its own and the
        // byte after it is read again.
        let cut = characters(b"\xc3a");
        assert_eq!((cut.len(), cut[0].size, cut[0].data[0]), (2, 1, 0xc3));
        assert_eq!(literal_keys(b"\xc3a")[1], 0x61);
    }

    #[test]
    fn names_fall_back_to_their_characters() {
        let keys = argument_keys(b"C-a", false, false);
        assert_eq!(
            keys,
            [SentKey::Named {
                key: KEYC_CTRL | 0x61,
                fallback: vec![0x43, 0x2d, 0x61]
            }]
        );
        assert_eq!(argument_keys(b"C-a", false, true), [SentKey::Key(0x43), SentKey::Key(0x2d), SentKey::Key(0x61)]);
        assert_eq!(argument_keys(b"notakey", false, false).len(), 7);
        assert_eq!(argument_keys(b"zz", true, false), [SentKey::Skip]);
        assert_eq!(argument_keys(b"41", true, false), [SentKey::Key(KEYC_LITERAL | 0x41)]);
    }

    #[test]
    fn sends_arguments_repeated() {
        let effects = run(&[('N', Some("3")), ('l', None)], &["ab"], target(None)).unwrap();
        let (keys, repeat, through, after_item) = sent(&effects);
        assert_eq!(keys, [SentKey::Key(0x61), SentKey::Key(0x62)]);
        assert_eq!((repeat, through, after_item), (3, false, true));
    }

    #[test]
    fn without_keys_sends_the_event_key() {
        let mut p = target(None);
        p.event_key = 0x71;
        let (keys, _, _, after_item) = sent(&run(&[], &[], p).unwrap());
        assert_eq!((keys, after_item), (vec![SentKey::Key(0x71)], false));
        let mut p = target(None);
        p.event_key = 0x71;
        let (_, _, through, after_item) = sent(&run(&[('K', None)], &[], p).unwrap());
        assert_eq!((through, after_item), (true, true));
        assert!(run(&[('N', Some("2"))], &[], target(None)).unwrap().is_empty());
    }

    #[test]
    fn mode_commands_and_prefixes() {
        let effects = run(&[('X', None), ('N', Some("2"))], &["cursor-up"], target(COPY)).unwrap();
        assert!(matches!(
            effects.as_slice(),
            [
                CmdEffect::SetModePrefix { pane: PaneId(3), prefix: 2 },
                CmdEffect::ModeCommand { pane: PaneId(3), client: Some(ClientId(5)) }
            ]
        ));
        for mode in [None, VIEW] {
            assert_eq!(error(&[('X', None)], &["x"], target(mode)), "not in a mode");
        }
        assert_eq!(error(&[('N', Some("2"))], &[], target(VIEW)), "not in a mode");
        assert_eq!(error(&[('N', Some("0"))], &["a"], target(None)), "repeat count too small");
        assert_eq!(error(&[('N', Some("x"))], &["a"], target(None)), "repeat count invalid");
    }

    #[test]
    fn mouse_and_reset() {
        assert_eq!(error(&[('M', None)], &[], target(None)), "no mouse target");
        let a = args(&[('M', None)], &[]);
        let host = TestHost {
            plain: true,
            mouse_pane: Some(PaneId(9)),
            ..TestHost::default()
        };
        let mut c = ctx_with(&a, target(None), host);
        cmd_send_keys_exec(&mut c).unwrap();
        assert!(matches!(c.take_effects().as_slice(), [CmdEffect::MouseKey { client: Some(ClientId(5)) }]));

        let effects = run(&[('R', None)], &[], target(None)).unwrap();
        assert!(matches!(effects.as_slice(), [CmdEffect::ResetPane(PaneId(3))]));
    }

    #[test]
    fn read_only_clients() {
        // A read-only client may send mode commands to itself only.
        let mut p = target(COPY);
        p.client = Some(client(5, true));
        p.target_client = Some(client(5, true));
        assert!(run(&[('X', None)], &["cursor-up"], p).is_ok());
        let mut p = target(COPY);
        p.client = Some(client(7, true));
        assert_eq!(error(&[('X', None)], &["cursor-up"], p), "client is read-only");
        let mut p = target(None);
        p.client = Some(client(5, true));
        p.target_client = Some(client(5, true));
        assert_eq!(error(&[], &["a"], p), "client is read-only");
        // Unless it runs in the global queue (a hook).
        let mut p = target(None);
        p.client = Some(client(5, true));
        p.in_global_queue = true;
        assert!(run(&[], &["a"], p).is_ok());
        // Keys through a read-only client.
        let mut p = target(None);
        p.target_client = Some(client(5, true));
        assert_eq!(error(&[('K', None)], &["a"], p), "client is read-only");
        let mut p = target(None);
        p.target_client = Some(client(5, true));
        assert!(run(&[], &["a"], p).is_ok());
    }

    #[test]
    fn prefix_of_the_session() {
        let view = |name: &str, value: &str| OptionView {
            name: name.into(),
            value: value.as_bytes().to_vec(),
            ..OptionView::default()
        };
        let host = TestHost {
            plain: true,
            options: TestOptions::default()
                .with(OptionTree::Session(SessionId(1)), view("prefix", "C-a"))
                .with(OptionTree::Session(SessionId(1)), view("prefix2", "C-x")),
            ..TestHost::default()
        };
        let a = args(&[('2', None)], &[]);
        let mut c = ctx_with(&a, target(None), host);
        cmd_send_prefix_exec(&mut c).unwrap();
        let (keys, repeat, _, after_item) = sent(&c.take_effects());
        assert_eq!((keys, repeat, after_item), (vec![SentKey::Key(KEYC_CTRL | 0x78)], 1, true));
    }
}
