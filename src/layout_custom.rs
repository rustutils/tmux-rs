// Copyright (c) 2010 Nicholas Marriott <nicholas.marriott@gmail.com>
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
use crate::libc::sscanf;
use crate::*;

pub unsafe fn layout_find_bottomright(w: *mut window, mut lc: *mut layout_cell) -> *mut layout_cell {
    unsafe {
        if (*lc).type_ == layout_type::LAYOUT_WINDOWPANE {
            return lc;
        }
        lc = (*lc).cells.last().copied().map_or(null_mut(), |id| lc_ptr(w, id));
        layout_find_bottomright(w, lc)
    }
}

/// The checksum at the start of a layout string: each byte added to the
/// sum rotated right by one bit, wrapping as C's unsigned short does.
pub fn layout_checksum(layout: &[u8]) -> u16 {
    layout
        .iter()
        .fold(0u16, |csum, &b| csum.rotate_right(1).wrapping_add(u16::from(b)))
}

/// Dump layout as a string.
pub unsafe fn layout_dump(w: *mut window, root: *mut layout_cell) -> Option<String> {
    unsafe {
        let mut layout: MaybeUninit<[u8; 8192]> = MaybeUninit::<[u8; 8192]>::uninit();
        let layout = layout.as_mut_ptr() as *mut u8;

        *layout = b'\0' as _;
        if layout_append(w, root, layout, 8192) != 0 {
            return None;
        }

        let text = CStr::from_ptr(layout.cast()).to_bytes();
        Some(format!("{:04x},{}", layout_checksum(text), _s(layout)))
    }
}

pub unsafe fn layout_append(w: *mut window, lc: *mut layout_cell, buf: *mut u8, len: usize) -> i32 {
    unsafe {
        let sizeof_tmp = 64;
        let mut tmp = MaybeUninit::<[u8; 64]>::uninit();
        let tmp = tmp.as_mut_ptr() as *mut u8;

        let mut brackets = c!("][");

        if len == 0 {
            return -1;
        }

        let __wp_lc = pane_ptr_from_id((*lc).wp);
        let tmplen = if !__wp_lc.is_null() {
            xsnprintf_!(
                tmp,
                sizeof_tmp,
                "{}x{},{},{},{}",
                (*lc).sx,
                (*lc).sy,
                (*lc).xoff,
                (*lc).yoff,
                (*__wp_lc).id,
            )
            .unwrap()
        } else {
            xsnprintf_!(
                tmp,
                sizeof_tmp,
                "{}x{},{},{}",
                (*lc).sx,
                (*lc).sy,
                (*lc).xoff,
                (*lc).yoff,
            )
            .unwrap()
        };

        if tmplen > sizeof_tmp - 1 {
            return -1;
        }
        if strlcat(buf, tmp, len) >= len {
            return -1;
        }

        if ((*lc).type_) == layout_type::LAYOUT_LEFTRIGHT {
            brackets = c!("}{");
        }

        match (*lc).type_ {
            layout_type::LAYOUT_LEFTRIGHT | layout_type::LAYOUT_TOPBOTTOM => {
                if strlcat(buf, brackets.add(1), len) >= len {
                    return -1;
                }
                for &lcchild in &lc_children(w, lc) {
                    if layout_append(w, lcchild, buf, len) != 0 {
                        return -1;
                    }
                    if strlcat(buf, c!(","), len) >= len {
                        return -1;
                    }
                }
                *buf.add(strlen(buf) - 1) = *brackets;
            }
            layout_type::LAYOUT_WINDOWPANE => (),
        }
    }
    0
}

/// Check layout sizes fit.
pub unsafe fn layout_check(w: *mut window, lc: *mut layout_cell) -> bool {
    unsafe {
        let mut n = 0u32;

        match (*lc).type_ {
            layout_type::LAYOUT_WINDOWPANE => (),
            layout_type::LAYOUT_LEFTRIGHT => {
                for &lcchild in &lc_children(w, lc) {
                    if (*lcchild).sy != (*lc).sy {
                        return false;
                    }
                    if !layout_check(w, lcchild) {
                        return false;
                    }
                    n += (*lcchild).sx + 1;
                }
                if n - 1 != (*lc).sx {
                    return false;
                }
            }
            layout_type::LAYOUT_TOPBOTTOM => {
                for &lcchild in &lc_children(w, lc) {
                    if (*lcchild).sx != (*lc).sx {
                        return false;
                    }
                    if !layout_check(w, lcchild) {
                        return false;
                    }
                    n += (*lcchild).sy + 1;
                }
                if n - 1 != (*lc).sy {
                    return false;
                }
            }
        }
    }
    true
}

pub unsafe fn layout_parse(w: *mut window, mut layout: *const u8) -> Result<(), String> {
    let __func__ = c!("layout_parse");
    unsafe {
        let mut lc: *mut layout_cell;
        let mut csum: u16 = 0;
        #[expect(unused_assignments)]
        let mut err_msg: Option<String> = None;

        'fail: {
            // Check validity: a header of four hex digits and a comma, then
            // a layout with that checksum. 3.8 also reads JSON layouts
            // (ENG-157).
            while (*layout).is_ascii_whitespace() {
                layout = layout.add(1);
            }
            let mut n: c_int = 0;
            if sscanf(layout.cast(), c"%hx,%n".as_ptr(), &raw mut csum, &raw mut n) != 1 || n != 5 {
                return Err("malformed layout header".to_string());
            }
            layout = layout.add(5);
            if csum != layout_checksum(CStr::from_ptr(layout.cast()).to_bytes()) {
                return Err("invalid layout checksum".to_string());
            }

            // Build the layout.
            lc = layout_construct(w, null_mut(), &raw mut layout);
            if lc.is_null() {
                return Err("invalid layout".to_string());
            }
            if *layout != b'\0' {
                err_msg = Some("trailing data".to_string());
                break 'fail;
            }

            // Check this window will fit into the layout.
            loop {
                let npanes = window_count_panes(&*w);
                let ncells = layout_count_cells(w, lc);
                if npanes > ncells {
                    err_msg = Some(format!("have {npanes} panes but need {ncells}"));
                    break 'fail;
                }
                if npanes == ncells {
                    break;
                }

                // Fewer panes than cells - close the bottom right.
                let lcchild = layout_find_bottomright(w, lc);
                layout_destroy_cell(w, lcchild, &raw mut lc);
            }

            // It appears older versions of tmux were able to generate layouts with
            // an incorrect top cell size - if it is larger than the top child then
            // correct that (if this is still wrong the check code will catch it).
            let mut sy = 0;
            let mut sx = 0;
            match (*lc).type_ {
                layout_type::LAYOUT_WINDOWPANE => (),
                layout_type::LAYOUT_LEFTRIGHT => {
                    for &lcchild in &lc_children(w, lc) {
                        sy = (*lcchild).sy + 1;
                        sx += (*lcchild).sx + 1;
                        continue;
                    }
                }
                layout_type::LAYOUT_TOPBOTTOM => {
                    for &lcchild in &lc_children(w, lc) {
                        sx = (*lcchild).sx + 1;
                        sy += (*lcchild).sy + 1;
                        continue;
                    }
                }
            }
            if (*lc).type_ != layout_type::LAYOUT_WINDOWPANE && ((*lc).sx != sx || (*lc).sy != sy) {
                log_debug!("fix layout {},{} to {},{}", (*lc).sx, (*lc).sy, sx, sy);
                layout_print_cell(w, lc, __func__, 0);
                (*lc).sx = sx - 1;
                (*lc).sy = sy - 1;
            }

            // Check the new layout.
            if !layout_check(w, lc) {
                err_msg = Some("size mismatch after applying layout".to_string());
                break 'fail;
            }

            // Resize to the layout size.
            window_resize(w, (*lc).sx, (*lc).sy, -1, -1);

            // Destroy the old layout and swap to the new.
            layout_free_cell(w, window_layout_root(w));
            window_set_layout_root(w, lc);

            // Assign the panes into the cells.
            let mut wp = window_pane_ptr((*w).panes.first());
            layout_assign(w, &raw mut wp, lc);

            // Update pane offsets and sizes.
            layout_fix_offsets(&*w);
            layout_fix_panes(&*w, null_mut());
            recalculate_sizes();

            layout_print_cell(w, lc, __func__, 0);

            events_fire_window("window-layout-changed", w);

            return Ok(());
        }
        // fail:
        layout_free_cell(w, lc);
        Err(err_msg.unwrap_or_else(|| "invalid layout".to_string()))
    }
}

/// Assign panes into cells.
unsafe fn layout_assign(w: *mut window, wp: *mut *mut window_pane, lc: *mut layout_cell) {
    unsafe {
        match (*lc).type_ {
            layout_type::LAYOUT_WINDOWPANE => {
                layout_make_leaf(lc, *wp);
                *wp = window_pane_next_in_list(*wp);
            }
            layout_type::LAYOUT_LEFTRIGHT | layout_type::LAYOUT_TOPBOTTOM => {
                for &lcchild in &lc_children(w, lc) {
                    layout_assign(w, wp, lcchild);
                }
            }
        }
    }
}

/// Construct a cell from all or part of a layout tree.
unsafe fn layout_construct(
    w: *mut window,
    lcparent: *mut layout_cell,
    layout: *mut *const u8,
) -> *mut layout_cell {
    unsafe {
        let lc;
        let mut sx = 0u32;
        let mut sy = 0u32;
        let mut xoff = 0u32;
        let mut yoff = 0u32;

        'fail: {
            if !(**layout).is_ascii_digit() {
                return null_mut();
            }
            if sscanf(
                (*layout).cast(),
                c"%ux%u,%u,%u".as_ptr(),
                &raw mut sx,
                &raw mut sy,
                &raw mut xoff,
                &raw mut yoff,
            ) != 4
            {
                return null_mut();
            }

            while isdigit(**layout as i32) != 0 {
                (*layout) = (*layout).add(1);
            }
            if **layout != b'x' {
                return null_mut();
            }
            (*layout) = (*layout).add(1);
            while isdigit(**layout as i32) != 0 {
                (*layout) = (*layout).add(1);
            }
            if **layout != b',' {
                return null_mut();
            }
            (*layout) = (*layout).add(1);
            while isdigit(**layout as i32) != 0 {
                (*layout) = (*layout).add(1);
            }
            if **layout != b',' {
                return null_mut();
            }
            (*layout) = (*layout).add(1);
            while isdigit(**layout as i32) != 0 {
                (*layout) = (*layout).add(1);
            }
            if **layout == b',' {
                let saved = *layout;
                (*layout) = (*layout).add(1);
                while isdigit(**layout as i32) != 0 {
                    (*layout) = (*layout).add(1);
                }
                if **layout == b'x' {
                    *layout = saved;
                }
            }

            lc = layout_create_cell_in(w, lcparent).1;
            (*lc).sx = sx;
            (*lc).sy = sy;
            (*lc).xoff = xoff;
            (*lc).yoff = yoff;

            match **layout {
                b',' | b'}' | b']' | b'\0' => return lc,
                b'{' => (*lc).type_ = layout_type::LAYOUT_LEFTRIGHT,
                b'[' => (*lc).type_ = layout_type::LAYOUT_TOPBOTTOM,
                _ => break 'fail,
            }

            loop {
                (*layout) = (*layout).add(1);
                let lcchild = layout_construct(w, lc, layout);
                if lcchild.is_null() {
                    break 'fail;
                }
                (*lc).cells.push(lc_id(w, lcchild));
                if **layout != b',' {
                    break;
                }
            }

            match (*lc).type_ {
                layout_type::LAYOUT_LEFTRIGHT => {
                    if **layout != b'}' {
                        break 'fail;
                    }
                }
                layout_type::LAYOUT_TOPBOTTOM => {
                    if **layout != b']' {
                        break 'fail;
                    }
                }
                _ => break 'fail,
            }
            (*layout) = (*layout).add(1);

            return lc;
        }
        // fail:
        layout_free_cell(w, lc);
        null_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::layout_checksum;

    #[test]
    fn checksum_is_3_8s() {
        // 3.8 takes this layout with this checksum.
        let layout = c"80x24,0,0{40x24,0,0,0,39x24,41,0,1}";
        assert_eq!(layout_checksum(layout.to_bytes()), 0x8205);
    }

    #[test]
    fn checksum_wraps_as_an_unsigned_short() {
        assert_eq!(layout_checksum(&[0xff; 64]), 0xfbfb);
    }
}
