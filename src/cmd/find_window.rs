// Copyright (c) 2009 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! find-window, converted to run in a [`CmdCtx`]. It starts the tree
//! mode with a filter made of its arguments (`src/modes/ops.rs`).

#![forbid(unsafe_code)]

use crate::arguments::ArgsParse;
use crate::cmd::context::{CmdCtx, CmdFlow, CmdResult};
use crate::cmd::find::{CmdFindFlags, CmdFindType};
use crate::cmd::mode_op::ModeOp;
use crate::cmd::{CmdEntry, CmdEntryFlag, CmdFlag};

pub static CMD_FIND_WINDOW_ENTRY: CmdEntry = CmdEntry {
    name: "find-window",
    alias: Some("findw"),

    args: ArgsParse::new("CiNrt:TZ", 1, 1, None),
    usage: "[-CiNrTZ] [-t target-pane] match-string",

    target: CmdEntryFlag::new(b't', CmdFindType::Pane, CmdFindFlags::empty()),

    flags: CmdFlag::empty(),
    exec: cmd_find_window_exec,
    source: CmdEntryFlag::NONE,
};

/// Where find-window looks for the match string.
#[derive(Clone, Copy, Debug)]
struct Look {
    /// -C: the visible content of the panes.
    content: bool,
    /// -N: the window names.
    name: bool,
    /// -T: the pane titles.
    title: bool,
    /// -r: the string is a regular expression.
    regex: bool,
    /// -i: case is ignored.
    ignore_case: bool,
}

/// The tree mode filter for `s` (3.8's strings): `#{C:s}` for the
/// content, `#{m:*s*,#{window_name}}` and the same for the title,
/// joined with `||`. A regular expression has no stars, and the suffix
/// /r, /i or /ri says how to match. Without -C, -N or -T all three are
/// looked in.
fn filter(look: Look, s: &[u8]) -> Vec<u8> {
    let star: &[u8] = if look.regex { b"" } else { b"*" };
    let suffix: &[u8] = match (look.regex, look.ignore_case) {
        (true, true) => b"/ri",
        (true, false) => b"/r",
        (false, true) => b"/i",
        (false, false) => b"",
    };
    let (mut c, mut n, mut t) = (look.content, look.name, look.title);
    if !c && !n && !t {
        (c, n, t) = (true, true, true);
    }
    let content = [b"#{C".as_slice(), suffix, b":", s, b"}"].concat();
    let matching = |what: &[u8]| [b"#{m".as_slice(), suffix, b":", star, s, star, b",#{", what, b"}}"].concat();
    let either = |a: Vec<u8>, b: Vec<u8>| [b"#{||:".as_slice(), &a, b",", &b, b"}"].concat();
    match (c, n, t) {
        (true, true, true) => either(content, either(matching(b"window_name"), matching(b"pane_title"))),
        (true, true, false) => either(content, matching(b"window_name")),
        (true, false, true) => either(content, matching(b"pane_title")),
        (false, true, true) => either(matching(b"window_name"), matching(b"pane_title")),
        (true, false, false) => content,
        (false, true, false) => matching(b"window_name"),
        _ => matching(b"pane_title"),
    }
}

/// find-window: starts the tree mode in the target pane, showing the
/// windows whose content, name or pane title match (-Z zooms).
fn cmd_find_window_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    // A pane target without CANFAIL: the queue found one.
    let Some(pane) = ctx.target_pane().map(|p| p.id) else {
        debug_assert!(false, "find-window without a target pane");
        return Ok(CmdFlow::Done);
    };
    let look = Look {
        content: args.has('C'),
        name: args.has('N'),
        title: args.has('T'),
        regex: args.has('r'),
        ignore_case: args.has('i'),
    };
    let s = args.string(0).unwrap_or_default();
    ctx.mode_op(ModeOp::FindWindow {
        pane,
        zoom: args.has('Z'),
        filter: filter(look, s),
    });
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(flags: &str) -> Look {
        Look {
            content: flags.contains('C'),
            name: flags.contains('N'),
            title: flags.contains('T'),
            regex: flags.contains('r'),
            ignore_case: flags.contains('i'),
        }
    }

    fn f(flags: &str) -> String {
        String::from_utf8(filter(look(flags), b"x")).unwrap()
    }

    /// The filters are 3.8's, from cmd-find-window.c.
    #[test]
    #[expect(clippy::literal_string_with_formatting_args, reason = "formats of tmux")]
    fn flags_choose_what_the_filter_matches() {
        let all = "#{||:#{C:x},#{||:#{m:*x*,#{window_name}},#{m:*x*,#{pane_title}}}}";
        assert_eq!(f(""), all);
        assert_eq!(f("CNT"), all);
        assert_eq!(f("CN"), "#{||:#{C:x},#{m:*x*,#{window_name}}}");
        assert_eq!(f("CT"), "#{||:#{C:x},#{m:*x*,#{pane_title}}}");
        assert_eq!(f("NT"), "#{||:#{m:*x*,#{window_name}},#{m:*x*,#{pane_title}}}");
        assert_eq!(f("C"), "#{C:x}");
        assert_eq!(f("N"), "#{m:*x*,#{window_name}}");
        assert_eq!(f("T"), "#{m:*x*,#{pane_title}}");
    }

    #[test]
    fn regex_and_case() {
        assert_eq!(f("Cr"), "#{C/r:x}");
        assert_eq!(f("Ci"), "#{C/i:x}");
        assert_eq!(f("Nri"), "#{m/ri:x,#{window_name}}");
        assert_eq!(f("Ti"), "#{m/i:*x*,#{pane_title}}");
    }
}
