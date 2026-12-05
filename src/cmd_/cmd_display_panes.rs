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
use crate::cmd_::context::CmdArgs;
use crate::*;
use crate::options_::options_get_number___;
use crate::tty_::tty_out;
use crate::tty_out::OutStyle;

pub static CMD_DISPLAY_PANES_ENTRY: cmd_entry = cmd_entry {
    name: "display-panes",
    alias: Some("displayp"),

    args: args_parse::new("bd:Nt:", 0, 1, Some(cmd_display_panes_args_parse)),
    usage: "[-bN] [-d duration] [-t target-client] [template]",

    flags: cmd_flag::CMD_AFTERHOOK.union(cmd_flag::CMD_CLIENT_TFLAG),
    exec: CmdExec::Old(cmd_display_panes_exec),
    source: cmd_entry_flag::zeroed(),
    target: cmd_entry_flag::zeroed(),
};

pub struct cmd_display_panes_data<'a> {
    /// The waiting item, continued when the overlay closes.
    pub item: Option<ItemId>,
    pub state: *mut args_command_state<'a>,
}

fn cmd_display_panes_args_parse(_: CmdArgs<'_>, _: u32) -> args_parse_type {
    args_parse_type::ARGS_PARSE_COMMANDS_OR_STRING
}

unsafe fn cmd_display_panes_draw_pane(c: *mut client, ctx: &screen_redraw::RedrawView, wp: *mut window_pane) {
    unsafe {
        let tty = &raw mut (*c).tty;
        let s = client_get_session(c);
        let oo = &*(*s).options;
        let w = window_pane_window(wp);

        {
            if (*wp).xoff + (*wp).sx <= ctx.ox
                || (*wp).xoff >= ctx.ox + ctx.sx
                || (*wp).yoff + (*wp).sy <= ctx.oy
                || (*wp).yoff >= ctx.oy + ctx.sy
            {
                return;
            }

            let mut yoff: u32;
            let sy: u32;

            let xoff: u32;
            let sx: u32;
            if (*wp).xoff >= ctx.ox && (*wp).xoff + (*wp).sx <= ctx.ox + ctx.sx {
                // All visible.
                xoff = (*wp).xoff - ctx.ox;
                sx = (*wp).sx;
            } else if (*wp).xoff < ctx.ox && (*wp).xoff + (*wp).sx > ctx.ox + ctx.sx {
                // Both left and right not visible.
                xoff = 0;
                sx = ctx.sx;
            } else if (*wp).xoff < ctx.ox {
                // Left not visible.
                xoff = 0;
                sx = (*wp).sx - (ctx.ox - (*wp).xoff);
            } else {
                // Right not visible.
                xoff = (*wp).xoff - ctx.ox;
                sx = (*wp).sx - xoff;
            }
            if (*wp).yoff >= ctx.oy && (*wp).yoff + (*wp).sy <= ctx.oy + ctx.sy {
                // All visible.
                yoff = (*wp).yoff - ctx.oy;
                sy = (*wp).sy;
            } else if (*wp).yoff < ctx.oy && (*wp).yoff + (*wp).sy > ctx.oy + ctx.sy {
                // Both top and bottom not visible.
                yoff = 0;
                sy = ctx.sy;
            } else if (*wp).yoff < ctx.oy {
                // Top not visible.
                yoff = 0;
                sy = (*wp).sy - (ctx.oy - (*wp).yoff);
            } else {
                // Bottom not visible.
                yoff = (*wp).yoff - ctx.oy;
                sy = (*wp).sy - yoff;
            }

            if ctx.status_top {
                yoff += ctx.status_lines;
            }
            let mut px = sx / 2;
            let mut py = sy / 2;

            let mut pane = 0;
            if window_pane_index(wp, &raw mut pane) != 0 {
                fatalx("index not found");
            }
            // The number in a buffer of 16 bytes, as in C, which writes
            // more of the buffer than the number in one case below.
            let number = pane.to_string();
            let mut buf = [0u8; 16];
            buf[..number.len()].copy_from_slice(number.as_bytes());
            let mut len = number.len();

            if (sx as usize) < len {
                return;
            }

            let colour: i32 = options_get_number___(oo, "display-panes-colour");
            let active_colour: i32 = options_get_number___(oo, "display-panes-active-colour");

            let mut fgc = GRID_DEFAULT_CELL;
            let mut bgc = GRID_DEFAULT_CELL;
            if window_active_pane(w) == wp {
                fgc.fg = active_colour;
                bgc.bg = active_colour;
            } else {
                fgc.fg = colour;
                bgc.bg = colour;
            }

            // The pane's size for the top right corner, and the letter
            // that also selects panes 10 to 34.
            let rbuf = format!("{}x{}", (*wp).sx, (*wp).sy);
            let lbuf = if pane > 9 && pane < 35 {
                ((b'a' as u32 + (pane - 10)) as u8 as char).to_string()
            } else {
                String::new()
            };
            let (rlen, llen) = (rbuf.len(), lbuf.len());
            let plain = OutStyle {
                defaults: &GRID_DEFAULT_CELL,
                palette: None,
                links: None,
            };

            // One writer draws all of it.
            tty_out(tty, |o| {
                if (sx as usize) < len * 6 || sy < 5 {
                    // Too small for big digits: the number as text.
                    o.attributes(&fgc, &plain);
                    #[expect(clippy::int_plus_one)]
                    if (sx as usize) >= len + llen + 1 {
                        len += llen + 1;
                        o.cursor(xoff + px - (len / 2) as u32, yoff + py);
                        o.putn(&buf[..len], len as u32);
                        o.putn(b" ", 1);
                        o.putn(lbuf.as_bytes(), llen as u32);
                    } else {
                        o.cursor(xoff + px - (len / 2) as u32, yoff + py);
                        o.putn(&buf[..len], len as u32);
                    }
                    return;
                }

                px -= (len * 3) as u32;
                py -= 2;

                o.attributes(&bgc, &plain);
                for &digit in number.as_bytes() {
                    if !digit.is_ascii_digit() {
                        continue;
                    }
                    let idx = digit - b'0';

                    for j in 0..5 {
                        for i in px..px + 5 {
                            o.cursor(xoff + i, yoff + py + j);
                            if WINDOW_CLOCK_TABLE[idx as usize][j as usize][(i - px) as usize] != 0 {
                                o.putc(b' ');
                            }
                        }
                    }
                    px += 6;
                }

                if sy <= 6 {
                    return;
                }
                o.attributes(&fgc, &plain);
                if rlen != 0 && sx as usize >= rlen {
                    o.cursor(xoff + sx - rlen as u32, yoff);
                    o.putn(rbuf.as_bytes(), rlen as u32);
                }
                if llen != 0 {
                    o.cursor(xoff + sx / 2 + len as u32 * 3 - llen as u32 - 1, yoff + py + 5);
                    o.putn(lbuf.as_bytes(), llen as u32);
                }
            });
        }

        tty_cursor(tty, 0, 0);
    }
}

/// Draws the number of every visible pane of the client's window.
///
/// # Safety
/// `c` must be a valid client with a session.
pub(crate) unsafe fn cmd_display_panes_draw(c: *mut client) {
    unsafe {
        let w: *mut window = winlink_window((*client_get_session(c)).curw_id());

        log_debug!(
            "{}: {} @{}",
            "cmd_display_panes_draw",
            (*c).name,
            (*w).id
        );

        let ctx = screen_redraw::redraw_view(c);
        for wp in window_panes(w) {
            if window_pane_visible(wp) {
                cmd_display_panes_draw_pane(c, &ctx, wp);
            }
        }
    }
}

/// Frees the data of display-panes and continues the command that
/// waited for it.
///
/// # Safety
/// `cdata` must have come from `Box::into_raw`, and is gone afterwards.
pub(crate) unsafe fn cmd_display_panes_free(cdata: *mut cmd_display_panes_data) {
    unsafe {

        if let Some(id) = (*cdata).item {
            cmdq_continue(id);
        }
        args_make_commands_free((*cdata).state);
        drop(Box::from_raw(cdata));
    }
}

/// Handles a key while the pane numbers are shown: a number runs the
/// command on that pane. Returns 1 to close, -1 for a key that is not a
/// number (which closes and goes on).
///
/// # Safety
/// `c` must be a valid client with a session, `cdata` its display-panes
/// data and `event` a valid event.
pub(crate) unsafe fn cmd_display_panes_key(
    c: *mut client,
    cdata: *mut cmd_display_panes_data,
    event: *mut key_event,
) -> i32 {
    unsafe {
        let item = waiter_item((*cdata).item);
        let w = winlink_window((*client_get_session(c)).curw_id());

        let index: u32;
        let key: key_code;

        if (*event).key >= b'0' as _ && (*event).key <= b'9' as _ {
            index = ((*event).key - b'0' as u64) as u32;
        } else if ((*event).key & KEYC_MASK_MODIFIERS) == 0 {
            key = (*event).key & KEYC_MASK_KEY;
            if key >= b'a' as _ && key <= b'z' as _ {
                index = 10 + (key as u32 - b'a' as u32);
            } else {
                return -1;
            }
        } else {
            return -1;
        }

        let wp = window_pane_at_index(&*w, index);
        if wp.is_null() {
            return 1;
        }
        window_unzoom(w, 1);

        let mut expanded = format_nul!("%{}", (*wp).id);
        let mut error = null_mut();
        let cmdlist = args_make_commands((*cdata).state, 1, &raw mut expanded, &raw mut error);
        if cmdlist.is_null() {
            cmdq_append(c, cmdq_get_error(error));
            free_(error);
        } else if item.is_null() {
            let new_item = cmdq_get_command(cmdlist, None);
            cmdq_append(c, new_item);
            cmd_list_free(cmdlist);
        } else {
            let new_item = cmdq_get_command(cmdlist, Some(&cmdq_get_state(item)));
            cmdq_insert_after(item, new_item);
            cmd_list_free(cmdlist);
        }

        free_(expanded);
        1
    }
}

unsafe fn cmd_display_panes_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    unsafe {
        let args = cmd_get_args(self_);
        let tc = cmdq_get_target_client(item);
        let s = client_get_session(tc);
        
        let wait = !args_has(args, 'b');

        if (*tc).overlay.is_some() {
            return cmd_retval::CMD_RETURN_NORMAL;
        }

        let delay: u32 = if args_has(args, 'd') {
            match args_strtonum(args, b'd', 0, u32::MAX as i64) {
                Ok(v) => v as u32,
                Err(cause) => {
                    cmdq_error!(item, "delay {}", cause);
                    return cmd_retval::CMD_RETURN_ERROR;
                }
            }
        } else {
            options_get_number___(&*(*s).options, "display-panes-time")
        };

        let cdata = Box::into_raw(Box::new(cmd_display_panes_data {
            item: if wait { Some((*item).id) } else { None },
            state: args_make_commands_prepare(self_, item, 0, c!("select-pane -t \"%%%\""), wait, false),
        }));

        let data = NonNull::new_unchecked(cdata);
        let keys = !args_has(args, 'N');
        server_client_set_overlay(tc, delay, ClientOverlay::DisplayPanes { data, keys });

        if !wait {
            return cmd_retval::CMD_RETURN_NORMAL;
        }
        cmd_retval::CMD_RETURN_WAIT
    }
}
