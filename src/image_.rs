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
use crate::*;

static mut ALL_IMAGES: Vec<*mut image> = Vec::new();

static mut ALL_IMAGES_COUNT: u32 = 0;

/// The images kept, on all screens: past it the oldest goes.
const MAX_IMAGE_COUNT: u32 = 20;

unsafe fn image_free_one(im: *mut image) {
    unsafe {
        (*(&raw mut ALL_IMAGES)).retain(|&p| p != im);
        ALL_IMAGES_COUNT -= 1;

        drop(Box::from_raw(im));
    }
}

pub unsafe fn image_free_all(s: *mut screen) -> bool {
    unsafe {
        let redraw = !(*s).images.is_empty();

        for &im in &(*s).images {
            (*(&raw mut ALL_IMAGES)).retain(|&p| p != im);
            ALL_IMAGES_COUNT -= 1;

            drop(Box::from_raw(im));
        }
        (*s).images.clear();
        redraw
    }
}

/// The text drawn for an image `sx` by `sy` cells where a terminal
/// cannot show it: a label, then a row of `+` a cell, each line ending
/// with CR LF (`image_fallback`).
pub fn image_fallback(sx: u32, sy: u32) -> Vec<u8> {
    if sy == 0 {
        return Vec::new();
    }
    let sx = sx as usize;
    let label = format!("SIXEL IMAGE ({sx}x{sy})\r\n");

    let mut buf = Vec::with_capacity(label.len().max(sx + 2) + (sx + 2) * (sy as usize - 1));
    // The label, cut or filled out with + to the width when it is
    // narrower.
    let text = label.len() - 2;
    if sx < text {
        buf.extend_from_slice(label.as_bytes());
    } else {
        buf.extend_from_slice(&label.as_bytes()[..text]);
        buf.extend(std::iter::repeat_n(b'+', sx - text));
        buf.extend_from_slice(b"\r\n");
    }
    for _ in 1..sy {
        buf.extend(std::iter::repeat_n(b'+', sx));
        buf.extend_from_slice(b"\r\n");
    }
    buf
}

pub unsafe fn image_store(s: *mut screen, si: Box<SixelImage>) -> *mut image {
    unsafe {
        let (sx, sy) = si.size_in_cells();
        let im = Box::new(image {
            s,
            data: si,
            px: (*s).cx,
            py: (*s).cy,
            sx,
            sy,
            fallback: image_fallback(sx, sy),
        });

        let im = Box::leak(im);
        (*s).images.push(im);
        (*(&raw mut ALL_IMAGES)).push(im);
        ALL_IMAGES_COUNT += 1;
        if ALL_IMAGES_COUNT == MAX_IMAGE_COUNT {
            let oldest = *(*(&raw mut ALL_IMAGES)).first().unwrap();
            let oldest_screen = (*oldest).s;
            (*oldest_screen).images.retain(|&p| p != oldest);
            image_free_one(oldest);
        }

        im
    }
}

pub unsafe fn image_check_line(s: *mut screen, py: u32, ny: u32) -> bool {
    unsafe {
        let mut redraw = false;
        (*s).images.retain(|&im| {
            // Unsigned as in C: a count of u32::MAX wraps.
            if py.wrapping_add(ny) > (*im).py && py < (*im).py + (*im).sy {
                image_free_one(im);
                redraw = true;
                false
            } else {
                true
            }
        });
        redraw
    }
}

pub unsafe fn image_check_area(s: *mut screen, px: u32, py: u32, nx: u32, ny: u32) -> bool {
    unsafe {
        let mut redraw = false;
        (*s).images.retain(|&im| {
            if py + ny <= (*im).py || py >= (*im).py + (*im).sy {
                return true;
            }
            if px + nx <= (*im).px || px >= (*im).px + (*im).sx {
                return true;
            }
            image_free_one(im);
            redraw = true;
            false
        });
        redraw
    }
}

pub unsafe fn image_scroll_up(s: *mut screen, lines: u32) -> bool {
    unsafe {
        let mut redraw = false;
        (*s).images.retain(|&im| {
            if (*im).py >= lines {
                (*im).py -= lines;
                redraw = true;
                return true;
            }
            if (*im).py + (*im).sy <= lines {
                image_free_one(im);
                redraw = true;
                return false;
            }
            let sx = (*im).sx;
            let sy = ((*im).py + (*im).sy) - lines;

            redraw = true;
            // The rows left are inside the image, so the part is there.
            let Some(new) = (*im).data.scale(0, 0, 0, (*im).sy - sy, sx, sy, true) else {
                image_free_one(im);
                return false;
            };
            *(*im).data = new;

            (*im).py = 0;
            ((*im).sx, (*im).sy) = (*im).data.size_in_cells();
            (*im).fallback = image_fallback((*im).sx, (*im).sy);
            true
        });
        redraw
    }
}
