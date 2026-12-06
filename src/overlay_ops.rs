// Copyright (c) 2019 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! Carries out what display-menu and display-popup decided (run 51, F8
//! part 9), and collects what placing a menu or popup reads
//! ([`place_view`]) for the command host.

use crate::cmd_::overlay_op::{MenuOpen, OverlayOp};
use crate::options_::options_get_number___;
use crate::placement::{MousePlace, PlaceView, StatusPlace};
use crate::*;

/// Carries out `op` for the command of `item`, whose target and event
/// a menu keeps.
///
/// # Safety
/// `item` must be a valid queue item.
pub unsafe fn overlay_op_apply(item: *mut cmdq_item, op: OverlayOp) {
    debug_assert!(!item.is_null(), "overlay commands do not run detached");
    unsafe {
        match op {
            OverlayOp::Menu(open) => menu_open(item, open),
        }
    }
}

/// Opens a menu for display-menu. A menu that does not open is not an
/// error (3.8): it belongs to the window, runs its command itself, and
/// nothing waits for it.
unsafe fn menu_open(item: *mut cmdq_item, open: MenuOpen) {
    unsafe {
        let Some(tc) = client_from_id(open.client) else { return };
        let style = |s: &Option<Vec<u8>>| s.as_ref().map(|s| CString::new(s.clone()).unwrap_or_default());
        let (style, selected, border) = (style(&open.style), style(&open.selected_style), style(&open.border_style));
        let ptr = |s: &Option<CString>| s.as_ref().map_or(null(), |s| s.as_ptr().cast());
        let _opened = menu_display(
            open.menu,
            open.flags,
            open.starting_choice,
            item,
            open.at.0,
            open.at.1,
            tc,
            open.lines,
            ptr(&style),
            ptr(&selected),
            ptr(&border),
            cmdq_get_target(item),
            None,
            null_mut(),
        );
    }
}

/// What placing a menu or popup for client `tc` reads, from the item's
/// target and event.
///
/// # Safety
/// `tc` must be a valid client with a session, `item` a valid queue item
/// with a target pane.
pub unsafe fn place_view(tc: *mut client, item: *mut cmdq_item) -> PlaceView {
    unsafe {
        let target = cmdq_get_target(item);
        let event = cmdq_get_event(item);
        let s = client_get_session(tc);
        let window = (*target).w.and_then(|id| window_from_id(id)).unwrap_or(null_mut());
        let wp = (*target).wp.and_then(|id| pane_from_id(id)).unwrap_or(null_mut());

        let at_line = status_at_line(tc);
        let status = (at_line != -1).then(|| {
            let lines = status_line_size(tc);
            let idx = (*target).wl.map(|wl| winlink_of(Some(wl)).idx as u32);
            let window_range = (0..lines).find_map(|line| {
                (*tc).status.entries()[line as usize]
                    .ranges()
                    .iter()
                    .find(|sr| sr.kind == RangeType::Window && Some(sr.argument) == idx)
                    .map(|sr| (line, sr.start))
            });
            StatusPlace {
                at_line,
                lines,
                top: options_get_number___::<i64>(&*(*s).options, "status-position") == 0,
                window_range,
            }
        });

        let (mut ox, mut oy, mut sx, mut sy) = (0, 0, 0, 0);
        tty_window_offset(&raw mut (*tc).tty, &mut ox, &mut oy, &mut sx, &mut sy);
        let m = &(*event).m;
        PlaceView {
            term: ((*tc).tty.state.sx, (*tc).tty.state.sy),
            status,
            view: (ox, oy, sx, sy),
            window: ((*window).sx, (*window).sy),
            pane: ((*wp).xoff, (*wp).yoff, (*wp).sx, (*wp).sy),
            mouse: m.valid.then_some(MousePlace {
                x: m.report.x,
                y: m.report.y,
                statusat: m.statusat,
                statuslines: m.statuslines,
            }),
            last_menu: ((*window).menu_last_px, (*window).menu_last_py),
        }
    }
}
