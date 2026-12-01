//! Drawing a line of a screen on a terminal (tmux's tty-draw.c).

use crate::*;

/// Draws spaces for a character of `width` columns at column `ux` of a
/// line drawn at `atx`, `aty` that cannot be drawn itself (an overlay
/// covers part of it, or it does not fit in the `nx` columns of the
/// line): in the columns that are visible. Returns the column drawn up
/// to.
#[inline(never)]
unsafe fn tty_draw_line_spaces(
    tty: *mut tty,
    atx: u32,
    aty: u32,
    mut ux: u32,
    width: u32,
    nx: u32,
) -> u32 {
    unsafe {
        let mut r = VisibleRanges::new();
        tty_check_overlay_range(tty, atx + ux, aty, width, &mut r);
        for ri in r.iter() {
            // Effective width drawn so far.
            let eux = ri.px - atx;
            if eux < nx {
                tty_cursor(tty, ri.px, aty);
                let n = ri.nx.min(nx - eux);
                tty_repeat_space(tty, n);
                ux = eux + n;
            }
        }
        ux
    }
}

/// Draws `nx` cells of row `py` of screen `s` from column `px` on the
/// terminal at `atx`, `aty`, leaving out what an overlay covers.
pub unsafe fn tty_draw_line(
    tty: *mut tty,
    s: *mut screen,
    px: u32,
    py: u32,
    mut nx: u32,
    atx: u32,
    aty: u32,
    defaults: *const GridCell,
    palette: *const colour_palette,
) {
    unsafe {
        let gd: *mut Grid = &raw mut *(*s).grid;
        let mut gc: GridCell;
        let mut last: GridCell = zeroed();
        let c = (*tty).client;

        let mut cleared = 0;
        let mut wrapped = false;
        const SIZEOF_BUF: usize = 512;
        let mut buf: [u8; SIZEOF_BUF] = [0; SIZEOF_BUF];

        // log_debug("%s: px=%u py=%u nx=%u atx=%u aty=%u", __func__, px, py, nx, atx, aty);
        // log_debug("%s: defaults: fg=%d, bg=%d", __func__, (*defaults).fg, (*defaults).bg);

        // py is the line in the screen to draw.
        // px is the start x and nx is the width to draw.
        // atx,aty is the line on the terminal to draw it.

        let flags = (*tty).flags & tty_flags::TTY_NOCURSOR;
        (*tty).flags |= tty_flags::TTY_NOCURSOR;
        tty_update_mode(tty, (*tty).mode, s);

        tty_region_off(tty);
        tty_margin_off(tty);

        // Clamp the width to cellsize - note this is not cellused, because
        // there may be empty background cells after it (from BCE).
        let mut sx = screen_size_x(s);
        if nx > sx {
            nx = sx;
        }

        let cellsize = (*gd).get_line((*gd).hsize + py).celldata.len() as u32;
        if sx > cellsize {
            sx = cellsize;
        }
        if sx > (*tty).sx {
            sx = (*tty).sx;
        }
        if sx > nx {
            sx = nx;
        }
        let mut ux = 0;

        let gl = if py == 0 {
            null_mut()
        } else {
            (*gd).get_line((*gd).hsize + py - 1)
        };
        if gl.is_null()
            || !(*gl).flags.intersects(GridLineFlag::WRAPPED)
            || atx != 0
            || (*tty).cx < (*tty).sx
            || nx < (*tty).sx
        {
            if nx < (*tty).sx
                && atx == 0
                && px + sx != nx
                && tty_term_has((*tty).term, tty_code_code::TTYC_EL1)
                && !tty_fake_bce(tty, defaults, 8)
                && (*c).overlay_check.is_none()
            {
                tty_default_attributes(tty, defaults, palette, 8, (*s).hyperlinks.unwrap_or(null_mut()));
                tty_cursor(tty, nx - 1, aty);
                tty_putcode(tty, tty_code_code::TTYC_EL1);
                cleared = 1;
            }
        } else {
            // log_debug("%s: wrapped line %u", __func__, aty);
            wrapped = true;
        }

        memcpy__(&raw mut last, &raw const GRID_DEFAULT_CELL);
        let mut len = 0;
        let mut width = 0;

        for i in 0..sx {
            gc = (*gd).view_get_cell(px + i, py);
            let cell = tty_check_codeset(tty, &gc);
            let gcp: *const GridCell = &raw const cell;
            if len != 0
                && (!tty_check_overlay(tty, atx + ux + width, aty)
                    || (*gcp).attr.intersects(GridAttr::GRID_ATTR_CHARSET)
                    || (*gcp).flags != last.flags
                    || (*gcp).attr != last.attr
                    || (*gcp).fg != last.fg
                    || (*gcp).bg != last.bg
                    || (*gcp).us != last.us
                    || (*gcp).link != last.link
                    || ux + width + (*gcp).data.width as u32 > nx
                    || (SIZEOF_BUF) - len < (*gcp).data.size as usize)
            {
                tty_attributes(tty, &last, defaults, palette, (*s).hyperlinks.unwrap_or(null_mut()));
                if last.flags.intersects(GridFlag::CLEARED) {
                    // log_debug("%s: %zu cleared", __func__, len);
                    tty_clear_line(tty, defaults, aty, atx + ux, width, last.bg as u32);
                } else {
                    if !wrapped || atx != 0 || ux != 0 {
                        tty_cursor(tty, atx + ux, aty);
                    }
                    tty_putn(tty, (&raw const buf).cast(), len, width);
                }
                ux += width;

                len = 0;
                width = 0;
                wrapped = false;
            }

            if (*gcp).flags.intersects(GridFlag::SELECTED) {
                screen_select_cell(s, &raw mut last, gcp);
            } else {
                memcpy__(&raw mut last, gcp);
            }

            // Asked for every cell: without an overlay all of it is
            // visible. The ranges stay out of this loop, which is where
            // a pane that is not full width spends its time.
            let visible: u32 = if (*c).overlay_check.is_some() {
                tty_overlay_columns(tty, atx + ux, aty, (*gcp).data.width as u32)
            } else {
                (*gcp).data.width as u32
            };
            let hidden = (*gcp).data.width as u32 - visible;
            if hidden != 0 && hidden == (*gcp).data.width as u32 {
                if !(*gcp).flags.intersects(GridFlag::PADDING) {
                    ux += (*gcp).data.width as u32;
                }
            } else if hidden != 0 || ux + (*gcp).data.width as u32 > nx {
                if !(*gcp).flags.intersects(GridFlag::PADDING) {
                    tty_attributes(tty, &raw mut last, defaults, palette, (*s).hyperlinks.unwrap_or(null_mut()));
                    ux = tty_draw_line_spaces(tty, atx, aty, ux, (*gcp).data.width as u32, nx);
                }
            } else if (*gcp).attr.intersects(GridAttr::GRID_ATTR_CHARSET) {
                tty_attributes(tty, &raw mut last, defaults, palette, (*s).hyperlinks.unwrap_or(null_mut()));
                tty_cursor(tty, atx + ux, aty);
                for j in 0..(*gcp).data.size {
                    tty_putc(tty, (*gcp).data.data[j as usize]);
                }
                ux += (*gcp).data.width as u32;
            } else if !(*gcp).flags.intersects(GridFlag::PADDING) {
                libc::memcpy(
                    (&raw mut buf as *mut i8).add(len).cast(),
                    (&raw const (*gcp).data.data).cast(),
                    (*gcp).data.size as usize,
                );
                len += (*gcp).data.size as usize;
                width += (*gcp).data.width as u32;
            }
        }
        if len != 0 && ((!last.flags.intersects(GridFlag::CLEARED)) || last.bg != 8) {
            tty_attributes(tty, &raw mut last, defaults, palette, (*s).hyperlinks.unwrap_or(null_mut()));
            if last.flags.intersects(GridFlag::CLEARED) {
                // log_debug("%s: %zu cleared (end)", __func__, len);
                tty_clear_line(tty, defaults, aty, atx + ux, width, last.bg as u32);
            } else {
                if !wrapped || atx != 0 || ux != 0 {
                    tty_cursor(tty, atx + ux, aty);
                }
                tty_putn(tty, (&raw const buf).cast(), len, width);
            }
            ux += width;
        }

        if cleared == 0 && ux < nx {
            // log_debug( "%s: %u to end of line (%zu cleared)", __func__, nx - ux, len,);
            tty_default_attributes(tty, defaults, palette, 8, (*s).hyperlinks.unwrap_or(null_mut()));
            tty_clear_line(tty, defaults, aty, atx + ux, nx - ux, 8);
        }

        (*tty).flags = ((*tty).flags & !tty_flags::TTY_NOCURSOR) | flags;
        tty_update_mode(tty, (*tty).mode, s);
    }
}
