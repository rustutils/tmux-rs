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

//! list-buffers, converted to run in a [`CmdCtx`].

#![forbid(unsafe_code)]

use crate::cmd_::context::{CmdCtx, CmdFlow, CmdResult, FormatScope};
use crate::{CmdExec, args_parse, cmd_entry, cmd_entry_flag, cmd_flag};

pub static CMD_LIST_BUFFERS_ENTRY: cmd_entry = cmd_entry {
    name: "list-buffers",
    alias: Some("lsb"),

    args: args_parse::new("F:f:O:r", 0, 0, None),
    usage: "[-F format] [-f filter] [-O order]",

    flags: cmd_flag::CMD_AFTERHOOK,
    exec: CmdExec::Ctx(cmd_list_buffers_exec),
    source: cmd_entry_flag::zeroed(),
    target: cmd_entry_flag::zeroed(),
};

/// The line printed for each buffer without -F.
const LIST_BUFFERS_TEMPLATE: &[u8] = b"#{buffer_name}: #{buffer_size} bytes: \"#{buffer_sample}\"";

/// list-buffers: print a line for each buffer that passes the -f filter,
/// newest first or in the -O order (-r reverses it).
fn cmd_list_buffers_exec(ctx: &mut CmdCtx<'_>) -> CmdResult {
    let args = ctx.args();
    let template = args.get('F').unwrap_or(LIST_BUFFERS_TEMPLATE);
    let filter = args.get('f');
    let criteria = args.sort_criteria()?;

    for pb in ctx.paste().sorted(&criteria) {
        let scope = FormatScope::PasteBuffer(pb);
        if let Some(line) = ctx.host().expand(&scope, &[], filter, template) {
            ctx.print(line);
        }
    }
    Ok(CmdFlow::Done)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::cmd_::context::testing::{TestHost, args, ctx, ctx_with, parts, printed};

    #[test]
    fn lists_in_order_with_the_template() {
        let a = args(&[], &[]);
        let mut c = ctx(&a, parts());
        c.paste().set(Some(b"b"), Rc::from(&b"long"[..])).unwrap();
        c.paste().set(Some(b"a"), Rc::from(&b"x"[..])).unwrap();
        c.take_effects();

        let a = args(&[], &[]);
        let mut c = ctx_with(&a, parts(), TestHost::default());
        cmd_list_buffers_exec(&mut c).unwrap();
        let template = String::from_utf8_lossy(LIST_BUFFERS_TEMPLATE);
        assert_eq!(
            printed(&c.take_effects()),
            [format!("{template} buffer a"), format!("{template} buffer b")],
            "newest first"
        );

        let a = args(
            &[('O', Some("name")), ('r', None), ('F', Some("#{buffer_size}"))],
            &[],
        );
        let mut c = ctx_with(&a, parts(), TestHost::default());
        cmd_list_buffers_exec(&mut c).unwrap();
        assert_eq!(
            printed(&c.take_effects()),
            ["#{buffer_size} buffer b", "#{buffer_size} buffer a"]
        );
    }

    #[test]
    fn a_false_filter_prints_nothing() {
        let a = args(&[], &[]);
        let mut c = ctx(&a, parts());
        c.paste().set(Some(b"a"), Rc::from(&b"x"[..])).unwrap();
        c.take_effects();
        let a = args(&[('f', Some("0"))], &[]);
        let mut c = ctx(&a, parts());
        cmd_list_buffers_exec(&mut c).unwrap();
        assert!(printed(&c.take_effects()).is_empty());
    }

    #[test]
    fn invalid_order() {
        let a = args(&[('O', Some("bogus"))], &[]);
        let result = cmd_list_buffers_exec(&mut ctx(&a, parts()));
        assert_eq!(result.err().map(|e| e.to_string()).as_deref(), Some("invalid sort order"));
    }
}
