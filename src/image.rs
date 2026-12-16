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
use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};

use crate::image_sixel::SixelImage;
use crate::screen::Screen;

#[cfg(feature = "sixel")]
pub struct Image {
    /// Which image it is, in the list of all images.
    pub id: u64,
    pub data: Box<SixelImage>,
    /// The text drawn where a terminal cannot show the image.
    pub fallback: Vec<u8>,
    pub px: u32,
    pub py: u32,
    pub sx: u32,
    pub sy: u32,
}

#[cfg(feature = "sixel")]
pub type Images = Vec<Image>;

/// The images kept, on all screens: past it the oldest goes.
const MAX_IMAGE_COUNT: usize = 20;

/// The images on all screens, oldest first, by id (`all_images`). When
/// the oldest is on another screen than the one storing, it is marked
/// gone here and its screen drops it before it next looks at its
/// images, so it is never drawn again, as if it were freed at once.
#[derive(Default)]
struct AllImages {
    next_id: u64,
    live: VecDeque<u64>,
    gone: HashSet<u64>,
}

thread_local! {
    static ALL_IMAGES: RefCell<AllImages> = RefCell::default();
}

fn with_all_images<R>(f: impl FnOnce(&mut AllImages) -> R) -> R {
    ALL_IMAGES.with_borrow_mut(f)
}

/// Takes the image out of the global list, as it is dropped.
fn forget(im: &Image) {
    with_all_images(|all| all.live.retain(|&id| id != im.id));
}

/// Drops the screen's images that went for being the oldest.
fn drop_gone(s: &mut Screen) {
    with_all_images(|all| {
        if !all.gone.is_empty() {
            s.images.retain(|im| !all.gone.remove(&im.id));
        }
    });
}

/// The screen's images, to draw.
pub fn image_list(s: &mut Screen) -> &[Image] {
    drop_gone(s);
    &s.images
}

/// Drops all the screen's images, true when it had any.
pub fn image_free_all(s: &mut Screen) -> bool {
    drop_gone(s);
    let redraw = !s.images.is_empty();
    if redraw {
        log_debug!("image_free_all");
    }
    for im in s.images.drain(..) {
        forget(&im);
    }
    redraw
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

/// Stores image `si` in screen `s` at the cursor, dropping the oldest
/// image of all when there are too many, and gives the new one.
pub fn image_store(s: &mut Screen, si: Box<SixelImage>) -> &Image {
    drop_gone(s);
    let (sx, sy) = si.size_in_cells();
    let id = with_all_images(|all| {
        all.next_id += 1;
        all.next_id
    });
    s.images.push(Image {
        id,
        data: si,
        px: s.cx,
        py: s.cy,
        sx,
        sy,
        fallback: image_fallback(sx, sy),
    });

    let oldest = with_all_images(|all| {
        all.live.push_back(id);
        if all.live.len() == MAX_IMAGE_COUNT {
            all.live.pop_front()
        } else {
            None
        }
    });
    if let Some(oldest) = oldest {
        let before = s.images.len();
        s.images.retain(|im| im.id != oldest);
        if s.images.len() == before {
            with_all_images(|all| all.gone.insert(oldest));
        }
    }
    s.images
        .last()
        .expect("the image just stored is the newest")
}

/// Drops the images over rows `py` to `py + ny`, true when any were.
pub fn image_check_line(s: &mut Screen, py: u32, ny: u32) -> bool {
    drop_gone(s);
    let mut redraw = false;
    s.images.retain(|im| {
        // Unsigned as in C: a count of u32::MAX wraps.
        let inside = py.wrapping_add(ny) > im.py && py < im.py + im.sy;
        if inside {
            forget(im);
            redraw = true;
        }
        !inside
    });
    redraw
}

/// Drops the images over the area `nx` by `ny` at `px`,`py`, true when
/// any were.
pub fn image_check_area(s: &mut Screen, px: u32, py: u32, nx: u32, ny: u32) -> bool {
    drop_gone(s);
    let mut redraw = false;
    s.images.retain(|im| {
        let inside = py < im.py + im.sy && py + ny > im.py && px < im.px + im.sx && px + nx > im.px;
        if inside {
            forget(im);
            redraw = true;
        }
        !inside
    });
    redraw
}

/// Moves the images up `lines` rows as the screen scrolls: one that
/// goes off the top is dropped, one partly off is cut to what is left.
/// True when any image changed.
pub fn image_scroll_up(s: &mut Screen, lines: u32) -> bool {
    drop_gone(s);
    let mut redraw = false;
    s.images.retain_mut(|im| {
        redraw = true;
        if im.py >= lines {
            im.py -= lines;
            return true;
        }
        let sy = (im.py + im.sy).saturating_sub(lines);
        // The rows left are inside the image, so the part is there.
        let new = (sy != 0)
            .then(|| im.data.scale(0, 0, 0, im.sy - sy, im.sx, sy, true))
            .flatten();
        let Some(new) = new else {
            forget(im);
            return false;
        };
        *im.data = new;
        im.py = 0;
        (im.sx, im.sy) = im.data.size_in_cells();
        im.fallback = image_fallback(im.sx, im.sy);
        true
    });
    redraw
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(s: &mut Screen) -> u64 {
        let si = SixelImage::parse(b"q#0~", 0, 10, 20).unwrap();
        image_store(s, Box::new(si)).id
    }

    #[test]
    fn the_oldest_image_goes_from_its_own_screen() {
        let mut s = Screen::new(80, 24, 0);
        let first = store(&mut s);
        for _ in 1..MAX_IMAGE_COUNT {
            store(&mut s);
        }
        assert_eq!(s.images.len(), MAX_IMAGE_COUNT - 1);
        assert!(image_list(&mut s).iter().all(|im| im.id != first));
    }

    #[test]
    fn the_oldest_image_on_another_screen_is_no_longer_drawn() {
        let mut a = Screen::new(80, 24, 0);
        let mut b = Screen::new(80, 24, 0);
        let first = store(&mut a);
        let second = store(&mut a);
        for _ in 2..MAX_IMAGE_COUNT {
            store(&mut b);
        }
        let ids: Vec<u64> = image_list(&mut a).iter().map(|im| im.id).collect();
        assert_eq!(ids, [second]);
        assert!(with_all_images(
            |all| all.gone.is_empty() && !all.live.contains(&first)
        ));

        // Dropping a screen takes its images out of the list.
        drop(b);
        assert!(with_all_images(|all| all.live == [second]));
    }

    #[test]
    fn an_image_scrolled_partly_off_is_cut_and_one_scrolled_off_goes() {
        let mut s = Screen::new(80, 24, 0);
        let si = SixelImage::parse(b"q\"1;1;10;40#0~", 0, 10, 20).unwrap();
        image_store(&mut s, Box::new(si));
        assert_eq!((s.images[0].sy, s.images[0].py), (2, 0));
        assert!(image_scroll_up(&mut s, 1));
        assert_eq!((s.images[0].sy, s.images[0].py), (1, 0));
        assert!(image_scroll_up(&mut s, 1));
        assert!(s.images.is_empty());
        assert!(!image_scroll_up(&mut s, 1));
    }

    #[test]
    fn a_fallback_is_a_label_and_a_row_of_plus_a_cell() {
        assert_eq!(image_fallback(3, 2), b"SIXEL IMAGE (3x2)\r\n+++\r\n");
        assert_eq!(image_fallback(20, 1), b"SIXEL IMAGE (20x1)++\r\n");
        assert_eq!(image_fallback(5, 0), b"");
    }
}
