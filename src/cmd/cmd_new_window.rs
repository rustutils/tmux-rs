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
//! new-window, converted to run in a [`CmdCtx`]. The window is made (or
//! with -S selected) by `src/window_ops.rs`.

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::clean_name;
use crate::cmd::cmd_find::{CmdFindFlags, CmdFindType};
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult, FormatEntities, FormatScope};
use crate::cmd::pane_op::SpawnRequest;
use crate::cmd::window_op::{NewWindow, WindowOp};
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};
use crate::text_bytes::ByteText;

pub static CMD_NEW_WINDOW_ENTRY: CmdEntry = CmdEntry {
    name: "new-window",
    alias: Some("neww"),

    args: ArgsParse::new("abc:de:EF:kn:PSt:", 0, -1, None),
    usage: "[-abdEkPS] [-c start-directory] [-e environment] [-F format] [-n window-name] [-t target-window] [shell-command [argument ...]]",

    target: CmdEntryFlag::new(b't', CmdFindType::Window, CmdFindFlags::CMD_FIND_WINDOW_INDEX),

    flags: CmdFlag::empty(),
    exec: cmd_new_window_exec,
    source: CmdEntryFlag::NONE,
};

/// new-window's errors, with C's messages.
#[derive(Debug, thiserror::Error)]
enum NewWindowError {
    #[error("command cannot be given for empty pane")]
    CommandForEmptyPane,
    #[error("invalid window name: {0}")]
    InvalidName(ByteText),
}

/// new-window: makes a window in the target session at the target index
/// (or after or before it with -a or -b, or the next free one), named
/// -n, running the command or the default command, or nothing with -E
/// or an empty command. With -S an existing window at the index or with
/// that name is selected instead.
fn cmd_new_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    // A window target without CANFAIL: the queue found a session.
    let Some(session) = ctx.target_session().map(|s| s.id) else {
        debug_assert!(false, "new-window without a target session");
        return Ok(CmdFlow::Done);
    };
    let args = ctx.args();
    let client = ctx.client().map(|c| c.id);

    // -E allows no command but one that is empty.
    let empty_command = args.count() == 1 && args.string(0).is_some_and(<[u8]>::is_empty);
    if args.has('E') && args.count() != 0 && !empty_command {
        return Err(NewWindowError::CommandForEmptyPane.into());
    }

    // The name is expanded for the client and session, checked and
    // cleaned here, as in 3.8, and spawn takes it as it is. The
    // expansion may hold bytes that are not UTF-8, which the check
    // refuses.
    let name = match args.get('n') {
        None => None,
        Some(template) => {
            let scope = FormatScope::Entities(FormatEntities {
                client,
                session: Some(session),
                winlink: None,
                pane: None,
            });
            let expanded = ctx.host().expand(&scope, &[], None, template).unwrap_or_default();
            if !clean_name::check_name(&expanded) {
                return Err(NewWindowError::InvalidName(expanded.into()).into());
            }
            let Some(cleaned) = clean_name::clean_name(&expanded, false) else {
                return Err(NewWindowError::InvalidName(expanded.into()).into());
            };
            Some(cleaned.into_bytes())
        }
    };

    ctx.window_op(WindowOp::New(NewWindow {
        session,
        target: ctx.target_winlink(),
        index: ctx.target_index().unwrap_or(-1),
        client,
        target_client: ctx.target_client().map(|c| c.id),
        name,
        select_existing: args.has('S'),
        after: args.has('a'),
        before: args.has('b'),
        spawn: SpawnRequest::from_args(args),
        empty: args.has('E') || empty_command,
        detached: args.has('d'),
        kill: args.has('k'),
        print: args.has('P').then(|| args.get('F').map(<[u8]>::to_vec)),
    }));
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionId;
    use crate::cmd::context::SessionInfo;
    use crate::cmd::context::testing::{TestHost, args, ctx_with, parts};
    use crate::cmd::window_op::testing::window_ops;
    use crate::environ::Environ;
    use crate::links::WinlinkId;

    /// Runs new-window in session $1 with -t at winlink 4, index 2.
    fn run(flags: &[(char, Option<&str>)], values: &[&str]) -> Result<NewWindow, String> {
        let a = args(flags, values);
        let mut p = parts();
        p.target_session = Some(SessionInfo {
            id: SessionId(1),
            environ: std::rc::Rc::new(Environ::new()),
        });
        p.target_winlink = Some(WinlinkId(4));
        p.target_index = Some(2);
        let host = TestHost {
            plain: true,
            plain_entities: true,
            ..TestHost::default()
        };
        let mut c = ctx_with(&a, p, host);
        cmd_new_window_exec(&mut c).map_err(|e| e.to_string())?;
        match window_ops(&mut c).as_slice() {
            [WindowOp::New(new)] => Ok(new.clone()),
            ops => panic!("unexpected {ops:?}"),
        }
    }

    #[test]
    fn records_the_window_to_make() {
        let new = run(
            &[('a', None), ('d', None), ('P', None), ('F', Some("#{window_id}")), ('n', Some("x"))],
            &["sleep", "1"],
        )
        .unwrap();
        assert_eq!(new.target, Some(WinlinkId(4)));
        assert_eq!(new.index, 2);
        assert_eq!(new.name.as_deref(), Some(&b"x"[..]));
        assert!(new.after && new.detached && !new.before && !new.kill && !new.select_existing);
        assert_eq!(new.print, Some(Some(b"#{window_id}".to_vec())));
        assert_eq!(new.spawn.argv, [b"sleep".to_vec(), b"1".to_vec()]);
        assert_eq!(run(&[('P', None)], &[]).unwrap().print, Some(None));
        assert_eq!(run(&[], &[]).unwrap().print, None);
    }

    #[test]
    fn e_wants_no_command_or_an_empty_one() {
        let refused = Err("command cannot be given for empty pane".to_string());
        assert_eq!(run(&[('E', None)], &["sleep", "1"]), refused);
        assert_eq!(run(&[('E', None)], &["", ""]), refused);
        assert!(run(&[('E', None)], &[]).unwrap().empty);
        assert!(run(&[('E', None)], &[""]).unwrap().empty);
        assert!(run(&[], &[""]).unwrap().empty);
        assert!(!run(&[], &["sleep 1"]).unwrap().empty);
    }

    #[test]
    fn checks_and_cleans_the_name() {
        assert_eq!(
            run(&[('n', Some("a\u{1}b"))], &[]),
            Err("invalid window name: a\u{1}b".to_string())
        );
        assert_eq!(run(&[('n', Some(""))], &[]).unwrap().name.as_deref(), Some(&b""[..]));
    }
}
