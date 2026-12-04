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
use crate::window_::{window_pane_next_in_list, window_pane_prev_in_list};
use crate::*;
use crate::options_::*;

pub static CMD_SWAP_PANE_ENTRY: cmd_entry = cmd_entry {
    name: "swap-pane",
    alias: Some("swapp"),

    args: args_parse::new("dDs:t:UZ", 0, 0, None),
    usage: "[-dDUZ] [-s src-window] [-t dst-window]",

    source: cmd_entry_flag::new(
        b's',
        cmd_find_type::CMD_FIND_PANE,
        cmd_find_flags::CMD_FIND_DEFAULT_MARKED,
    ),
    target: cmd_entry_flag::new(b't', cmd_find_type::CMD_FIND_PANE, cmd_find_flags::empty()),

    flags: cmd_flag::empty(),
    exec: CmdExec::Old(cmd_swap_pane_exec),
};

unsafe fn cmd_swap_pane_exec(self_: *mut cmd, item: *mut cmdq_item) -> cmd_retval {
    unsafe {
        let args = cmd_get_args(self_);
        let source = cmdq_get_source(item);
        let target = cmdq_get_target(item);

        let dst_w = winlink_window((*target).wl);
        let dst_wp = (*target).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        let mut src_w = winlink_window((*source).wl);
        let mut src_wp = (*source).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());
        let dst_idx = winlink_of((*target).wl).idx;
        let src_idx = winlink_of((*source).wl).idx;

        if window_push_zoom(dst_w, false, args_has(args, 'Z')) {
            server_redraw_window(dst_w);
        }

        'out: {
            if args_has(args, 'D') {
                src_w = dst_w;
                src_wp = window_pane_next_in_list(dst_wp);
                if src_wp.is_null() {
                    src_wp = (*dst_w).panes.first().copied().unwrap_or(null_mut());
                }
            } else if args_has(args, 'U') {
                src_w = dst_w;
                src_wp = window_pane_prev_in_list(dst_wp);
                if src_wp.is_null() {
                    src_wp = (*dst_w).panes.last().copied().unwrap_or(null_mut());
                }
            }

            if src_w != dst_w && window_push_zoom(src_w, false, args_has(args, 'Z')) {
                server_redraw_window(src_w);
            }

            if src_wp == dst_wp {
                break 'out;
            }

            crate::server_client::server_client_remove_pane((*src_wp).id);
            crate::server_client::server_client_remove_pane((*dst_wp).id);

            let mut tmp_wp = window_pane_prev_in_list(dst_wp);
            (*dst_w).panes.retain(|&p| p != dst_wp);
            let src_pos = (*src_w).panes.iter().position(|&p| p == src_wp).unwrap();
            (&mut (*src_w).panes)[src_pos] = dst_wp;
            if tmp_wp == src_wp {
                tmp_wp = dst_wp;
            }
            if tmp_wp.is_null() {
                (*dst_w).panes.insert(0, src_wp);
            } else {
                let pos = (*dst_w).panes.iter().position(|&p| p == tmp_wp).unwrap();
                (*dst_w).panes.insert(pos + 1, src_wp);
            }

            // Capture each pane's layout_cell pointer before any field
            // changes. src_lc lives in src_w.layout, dst_lc in dst_w.layout.
            let src_lc = pane_layout_cell(src_wp);
            let dst_lc = pane_layout_cell(dst_wp);
            // Re-aim the cells' back-pointers at their new panes.
            (*src_lc).wp = pane_id_from_ptr(dst_wp);
            (*dst_lc).wp = pane_id_from_ptr(src_wp);

            // Move panes to their new windows BEFORE writing the swapped
            // layout_cell fields. This keeps the per-window-arena invariant
            // intact at every point: after this pair of calls, src_wp lives
            // in dst_w (whose arena owns dst_lc) and dst_wp lives in src_w
            // (whose arena owns src_lc), so the layout_cell writes below
            // immediately satisfy "pane.layout_cell lives in pane's window
            // arena". Both setters touch only `wp.window`, never layout_cell,
            // so the temporarily-stale layout_cell field is unobserved.
            window_pane_set_window(src_wp, dst_w);
            options_set_parent(&mut *(*src_wp).options, (*dst_w).options);
            (*src_wp).flags |=
                window_pane_flags::PANE_STYLECHANGED | window_pane_flags::PANE_THEMECHANGED;
            window_pane_set_window(dst_wp, src_w);
            options_set_parent(&mut *(*dst_wp).options, (*src_w).options);
            (*dst_wp).flags |=
                window_pane_flags::PANE_STYLECHANGED | window_pane_flags::PANE_THEMECHANGED;

            // Now both panes are in their new windows, so write the swapped
            // layout_cell fields. Each pane gets the layout_cell that lives
            // in its current window's arena.
            pane_set_layout_cell(src_wp, dst_lc);
            pane_set_layout_cell(dst_wp, src_lc);

            let sx = (*src_wp).sx;
            let sy = (*src_wp).sy;
            let xoff = (*src_wp).xoff;
            let yoff = (*src_wp).yoff;
            (*src_wp).xoff = (*dst_wp).xoff;
            (*src_wp).yoff = (*dst_wp).yoff;
            window_pane_resize(src_wp, (*dst_wp).sx, (*dst_wp).sy);
            (*dst_wp).xoff = xoff;
            (*dst_wp).yoff = yoff;
            window_pane_resize(dst_wp, sx, sy);

            if !args_has(args, 'd') {
                if src_w != dst_w {
                    window_set_active_pane(src_w, dst_wp, 1);
                    window_set_active_pane(dst_w, src_wp, 1);
                } else {
                    tmp_wp = dst_wp;
                    window_set_active_pane(src_w, tmp_wp, 1);
                }
            } else {
                if window_active_pane(src_w) == src_wp {
                    window_set_active_pane(src_w, dst_wp, 1);
                }
                if window_active_pane(dst_w) == dst_wp {
                    window_set_active_pane(dst_w, src_wp, 1);
                }
            }
            if src_w != dst_w {
                window_pane_stack_remove(&raw mut (*src_w).last_panes, src_wp);
                window_pane_stack_remove(&raw mut (*dst_w).last_panes, dst_wp);
                colour_palette_from_option(Some(&mut (*src_wp).term.palette), (*src_wp).options);
                colour_palette_from_option(Some(&mut (*dst_wp).term.palette), (*dst_wp).options);
            }
            redraw_invalidate_scene(&*src_w);
            redraw_invalidate_scene(&*dst_w);
            server_redraw_window(src_w);
            server_redraw_window(dst_w);
            if src_w != dst_w {
                window_fire_pane_moved(src_wp, src_w, src_idx, dst_w, dst_idx);
                window_fire_pane_moved(dst_wp, dst_w, dst_idx, src_w, src_idx);
            }
            events_fire_window("window-layout-changed", src_w);
            if src_w != dst_w {
                events_fire_window("window-layout-changed", dst_w);
            }
        }

        if window_pop_zoom(src_w) {
            server_redraw_window(src_w);
        }
        if src_w != dst_w && window_pop_zoom(dst_w) {
            server_redraw_window(dst_w);
        }

        cmd_retval::CMD_RETURN_NORMAL
    }
}
