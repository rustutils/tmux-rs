// Copyright (c) 2009 Tiago Cunha <me@tiagocunha.org>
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

//! display-message, converted to run in a [`CmdCtx`].

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult, FormatEntities, MessageLook};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};
use crate::compat::strtonum_;
use crate::text_bytes::ByteText;

/// The message without -F or an argument.
const DISPLAY_MESSAGE_TEMPLATE: &[u8] =
    b"[#{session_name}] #{window_index}:#{window_name}, current pane #{pane_index} - (%H:%M %d-%b-%y)";

pub static CMD_DISPLAY_MESSAGE_ENTRY: CmdEntry = CmdEntry {
    name: "display-message",
    alias: Some("display"),

    args: ArgsParse::new("aCc:d:jlINpt:F:v", 0, 1, None),
    usage: "[-aCIjlNpv] [-c target-client] [-d delay] [-F format] [-t target-pane] [message]",

    target: CmdEntryFlag::new(
        b't',
        CmdFindType::Pane,
        CmdFindFlags::CMD_FIND_CANFAIL,
    ),

    flags: CmdFlag::CMD_AFTERHOOK
        .union(CmdFlag::CMD_CLIENT_CFLAG)
        .union(CmdFlag::CMD_CLIENT_CANFAIL),
    exec: cmd_display_message_exec,
    source: CmdEntryFlag::NONE,
};

/// Prints one variable for -a as `name=value`, keeping the bytes.
/// What display-message refuses, with C's messages.
#[derive(Debug, thiserror::Error)]
pub enum DisplayError {
    #[error("only one of -F or argument must be given")]
    FormatAndArgument,
    /// -d that is not a number in range.
    #[error("delay {0}")]
    Delay(&'static str),
    /// A message for nobody: without a client the message is the error.
    #[error("{0}")]
    NoClient(ByteText),
    /// -j and a message that is not a JSON object.
    #[error("{0}")]
    Json(String),
}

/// Parses -d as C's strtonum from 0 to `UINT_MAX` does, giving its error
/// text.
fn parse_delay(value: &[u8]) -> Result<u32, &'static str> {
    let text = std::str::from_utf8(value).map_err(|_| "invalid")?;
    strtonum_(text, 0u32, u32::MAX).map_err(|e| e.to_str().unwrap_or("invalid"))
}

/// display-message: expands a message (an argument, -F, or a default
/// with the session, window and pane) for the target and shows it.
///
/// The formats come from a tree of the target with the target client
/// when it is in the target session, else the session's best client.
/// -l takes the message as it is, -v logs the expansion, -a lists every
/// format instead. Then the message is printed (-p), or written to a
/// control client as %message, or shown on the target client's status
/// line (-d delay, -N keys go on to the client, -C output is not
/// frozen). Without a client the message is the command's error.
///
/// -j takes the message as JSON (an object, with no message an empty
/// one, which is an error) and writes it back compact. -I and -a are
/// ignored with -j.
///
/// -I copies the client's standard input into the target pane, which
/// must be empty, and waits until it ends.
fn cmd_display_message_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();

    let json = args.has('j');
    if args.has('I') && !json {
        return Ok(match ctx.target_pane() {
            Some(pane) => CmdFlow::PaneInput(pane.id),
            None => CmdFlow::Done,
        });
    }

    if args.has('F') && args.count() != 0 {
        return Err(DisplayError::FormatAndArgument.into());
    }
    let mut delay = -1;
    if let Some(value) = args.get('d') {
        // C keeps the unsigned value in an int.
        delay = parse_delay(value).map_err(DisplayError::Delay)? as i32;
    }

    let template = args
        .string(0)
        .or_else(|| args.get('F'))
        .unwrap_or(if json { b"" } else { DISPLAY_MESSAGE_TEMPLATE });

    let session = ctx.target_session().map(|s| s.id);
    let tc = ctx.target_client();
    let tc_session = tc.and_then(|tc| {
        ctx.host()
            .all_clients()
            .into_iter()
            .find(|(id, _)| *id == tc.id)
            .and_then(|(_, s)| s)
    });
    let client = match (tc, session) {
        (Some(tc), _) if tc_session == session => Some(tc.id),
        (_, Some(s)) => ctx.host().best_client(s),
        _ => None,
    };
    let entities = FormatEntities {
        client,
        session,
        winlink: ctx.target_winlink(),
        pane: ctx.target_pane().map(|p| p.id),
    };

    if args.has('a') && !json {
        for (key, value) in ctx.host().format_entries(&entities) {
            ctx.print([&key[..], b"=", &value].concat());
        }
        return Ok(CmdFlow::Done);
    }

    let msg = if args.has('l') {
        template.to_vec()
    } else {
        ctx.host().expand_with_time(&entities, args.has('v'), template)
    };
    let msg = if json {
        crate::json::parse(&msg).map_err(DisplayError::Json)?.to_bytes()
    } else {
        msg
    };

    if ctx.client().is_none() {
        return Err(DisplayError::NoClient(ByteText::from(msg)).into());
    }
    if args.has('p') {
        ctx.print(msg);
    } else if let Some(tc) = tc {
        if tc.control {
            ctx.control_message(tc.id, msg);
        } else {
            let look = MessageLook {
                delay,
                ignore_styles: false,
                ignore_keys: args.has('N'),
                no_freeze: args.has('C'),
            };
            ctx.status_message_look(tc.id, msg, look);
        }
    }
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::cmd::context::testing::{TestHost, args, ctx, ctx_with, parts, printed};
    use crate::cmd::context::{ClientInfo, CmdCtxParts, CmdEffect, PaneInfo, SessionInfo};
    use crate::environ::Environ;
    use crate::links::WinlinkId;
    use crate::server_client::ClientId;
    use crate::window::PaneId;
    use crate::session::SessionId;

    fn client(id: u64, control: bool) -> ClientInfo {
        ClientInfo {
            id: ClientId(id),
            attached: true,
            control,
            read_only: false,
        }
    }

    /// Parts for session 1, winlink 2 and pane 3, from client 7 with
    /// `tc` as the target client.
    fn target(tc: Option<ClientInfo>) -> CmdCtxParts {
        let mut p = parts();
        p.client = Some(client(7, false));
        p.target_client = tc;
        p.target_session = Some(SessionInfo {
            id: SessionId(1),
            environ: Rc::new(Environ::default()),
        });
        p.target_winlink = Some(WinlinkId(2));
        p.target_pane = Some(PaneInfo {
            id: PaneId(3),
            exited: false,
            input_off: false,
            bracket_paste: false,
            mode: None,
            piped: false,
        });
        p
    }

    /// A host whose client 5 is in session 1 and client 6 in session 9.
    fn host() -> TestHost {
        TestHost {
            clients: vec![(ClientId(6), Some(SessionId(9))), (ClientId(5), Some(SessionId(1)))],
            ..TestHost::default()
        }
    }

    fn message(effects: &[CmdEffect]) -> Option<(u64, String, MessageLook)> {
        effects.iter().find_map(|e| match e {
            CmdEffect::StatusMessage { client, text, look } => {
                Some((client.0, String::from_utf8_lossy(text).into_owned(), *look))
            }
            _ => None,
        })
    }

    #[test]
    fn prints_the_expansion_for_the_target() {
        let a = args(&[('p', None)], &["#{x}"]);
        let mut c = ctx_with(&a, target(Some(client(5, false))), host());
        cmd_display_message_exec(&mut c).unwrap();
        let out = printed(&c.take_effects());
        assert_eq!(
            out,
            ["#{x} FormatEntities { client: Some(ClientId(5)), session: Some(SessionId(1)), winlink: Some(WinlinkId(2)), pane: Some(PaneId(3)) } verbose=false"]
        );
    }

    #[test]
    fn a_client_of_another_session_gives_way_to_the_best_client() {
        let a = args(&[('p', None), ('v', None)], &["m"]);
        let mut c = ctx_with(&a, target(Some(client(6, false))), host());
        cmd_display_message_exec(&mut c).unwrap();
        let out = printed(&c.take_effects());
        assert!(out[0].contains("client: Some(ClientId(5))"), "{out:?}");
        assert!(out[0].ends_with("verbose=true"), "{out:?}");
    }

    #[test]
    fn literal_and_default_templates() {
        let a = args(&[('p', None), ('l', None)], &["#{x}"]);
        let mut c = ctx_with(&a, target(None), host());
        cmd_display_message_exec(&mut c).unwrap();
        assert_eq!(printed(&c.take_effects()), ["#{x}"]);

        let a = args(&[('p', None)], &[]);
        let mut c = ctx(&a, target(None));
        cmd_display_message_exec(&mut c).unwrap();
        assert_eq!(printed(&c.take_effects()), [String::from_utf8_lossy(DISPLAY_MESSAGE_TEMPLATE)]);
    }

    #[test]
    fn shows_on_the_status_line_or_to_a_control_client() {
        let a = args(&[('d', Some("250")), ('N', None), ('C', None)], &["hi"]);
        let mut c = ctx(&a, target(Some(client(5, false))));
        cmd_display_message_exec(&mut c).unwrap();
        let look = MessageLook {
            delay: 250,
            ignore_styles: false,
            ignore_keys: true,
            no_freeze: true,
        };
        assert_eq!(message(&c.take_effects()), Some((5, "hi".to_string(), look)));

        let a = args(&[], &["hi"]);
        let mut c = ctx(&a, target(Some(client(5, true))));
        cmd_display_message_exec(&mut c).unwrap();
        assert!(matches!(
            c.take_effects().as_slice(),
            [CmdEffect::ControlMessage { client: ClientId(5), text }] if text == b"hi"
        ));
    }

    #[test]
    fn without_a_client_the_message_is_the_error() {
        let a = args(&[], &["hi"]);
        let mut p = target(None);
        p.client = None;
        let mut c = ctx(&a, p);
        let Err(error) = cmd_display_message_exec(&mut c) else {
            panic!("no error");
        };
        assert_eq!(error.to_string(), "hi");
    }

    #[test]
    fn refuses_bad_arguments() {
        for (flags, values, error) in [
            (&[('F', Some("x"))][..], &["y"][..], "only one of -F or argument must be given"),
            (&[('d', Some("x"))], &[], "delay invalid"),
            (&[('d', Some("-1"))], &[], "delay too small"),
            (&[('d', Some("4294967296"))], &[], "delay too large"),
        ] {
            let a = args(flags, values);
            let mut c = ctx(&a, target(None));
            let Err(e) = cmd_display_message_exec(&mut c) else {
                panic!("{flags:?} {values:?} passed");
            };
            assert_eq!(e.to_string(), error);
        }
    }

    #[test]
    fn lists_every_format() {
        let a = args(&[('a', None)], &[]);
        let mut c = ctx_with(&a, target(None), host());
        cmd_display_message_exec(&mut c).unwrap();
        assert_eq!(printed(&c.take_effects()), ["pane=Some(PaneId(3))", "session=Some(SessionId(1))"]);
    }

    #[test]
    fn input_waits_for_the_target_pane() {
        let a = args(&[('I', None)], &[]);
        let mut c = ctx(&a, target(None));
        assert!(matches!(cmd_display_message_exec(&mut c), Ok(CmdFlow::PaneInput(PaneId(3)))));
        let mut p = target(None);
        p.target_pane = None;
        let mut c = ctx(&a, p);
        assert!(matches!(cmd_display_message_exec(&mut c), Ok(CmdFlow::Done)));
    }
}
