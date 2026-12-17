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
//! Sixel images (`image-sixel.c`): read from what a pane writes, cut
//! and scaled to what a terminal shows, and written out again.

/// The colour registers a pane may use, as tmux answers when asked.
pub const SIXEL_COLOUR_REGISTERS: u32 = 1024;
const SIXEL_WIDTH_LIMIT: u32 = 10000;
const SIXEL_HEIGHT_LIMIT: u32 = 10000;

/// A sixel image: rows of pixels, each a colour register plus one, or 0
/// where nothing was drawn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SixelImage {
    /// The width in pixels: the longest a row has been.
    x: u32,
    /// The height in pixels.
    y: u32,
    /// The size of a cell, in pixels, where the image was made.
    xpixel: u32,
    ypixel: u32,

    /// Whether the image gave its size (the raster attributes), and the
    /// size it gave.
    set_ra: bool,
    ra_x: u32,
    ra_y: u32,

    /// The colours set, by register: the type in the top bits, then the
    /// three values.
    colours: Vec<u32>,
    /// One more than the highest register selected.
    used_colours: u32,
    /// The background parameter of the DCS.
    p2: u32,

    /// Where the next sixel is drawn, and its colour.
    dx: u32,
    dy: u32,
    dc: u32,

    /// The rows. A row is at most `x` long, and shorter rows are blank
    /// past their end.
    lines: Vec<Vec<u16>>,
}

/// A colour's sixels in one band of six rows, while they are written
/// (`struct sixel_chunk`).
#[derive(Default)]
struct Chunk {
    next_x: u32,
    next_y: u32,

    count: u32,
    pattern: u8,
    next_pattern: u8,

    data: Vec<u8>,
}

/// The number at the start of `s` as strtoul reads it, and the rest: 0
/// and all of `s` when it has no digits. Too big is `u32::MAX`, as
/// strtoul's `ULONG_MAX` turned into an unsigned int.
fn strtoul(s: &[u8]) -> (u32, &[u8]) {
    let n = s.iter().take_while(|c| c.is_ascii_digit()).count();
    let value = s[..n].iter().try_fold(0u64, |v, &c| {
        v.checked_mul(10)?.checked_add(u64::from(c - b'0'))
    });
    (value.map_or(u32::MAX, |v| v as u32), &s[n..])
}

/// The length of the run at the start of `s` that is digits and, when
/// `semicolons`, semicolons: what an attribute or colour may be.
fn span(s: &[u8], semicolons: bool) -> usize {
    s.iter()
        .take_while(|&&c| c.is_ascii_digit() || (semicolons && c == b';'))
        .count()
}

/// Adds sixel `ch` `count` times: written out up to three, else with a
/// count (`sixel_print_repeat`).
fn print_repeat(buf: &mut Vec<u8>, count: u32, ch: u8) {
    match count {
        0 => {}
        1..=3 => buf.extend(std::iter::repeat_n(ch, count as usize)),
        _ => buf.extend_from_slice(format!("!{count}{}", ch as char).as_bytes()),
    }
}

impl SixelImage {
    /// Makes room for `y` rows, or false past the limit.
    fn expand_lines(&mut self, y: u32) -> bool {
        if y <= self.y {
            return true;
        }
        if y > SIXEL_HEIGHT_LIMIT {
            return false;
        }
        self.lines.resize_with(y as usize, Vec::new);
        self.y = y;
        true
    }

    /// Makes row `line` at least `x` long, or false past the limit. A
    /// row that grows grows to the width of the image.
    fn expand_line(&mut self, line: usize, x: u32) -> bool {
        if x as usize <= self.lines[line].len() {
            return true;
        }
        if x > SIXEL_WIDTH_LIMIT {
            return false;
        }
        if x > self.x {
            self.x = x;
        }
        self.lines[line].resize(self.x as usize, 0);
        true
    }

    fn get_pixel(&self, x: u32, y: u32) -> u16 {
        self.lines
            .get(y as usize)
            .and_then(|l| l.get(x as usize))
            .copied()
            .unwrap_or(0)
    }

    /// Sets a pixel, growing the image to hold it, or false past the
    /// limits.
    fn set_pixel(&mut self, x: u32, y: u32, c: u16) -> bool {
        if !self.expand_lines(y + 1) || !self.expand_line(y as usize, x + 1) {
            return false;
        }
        self.lines[y as usize][x as usize] = c;
        true
    }

    /// Draws sixel `ch` at the position, in the colour.
    fn parse_write(&mut self, ch: u8) -> bool {
        (0..6).all(|i| ch & (1 << i) == 0 || self.set_pixel(self.dx, self.dy + i, self.dc as u16))
    }

    /// Reads the raster attributes after a `"`: the image's size, after
    /// the aspect ratio. None when they are bad.
    fn parse_attributes<'a>(&mut self, cp: &'a [u8]) -> Option<&'a [u8]> {
        let n = span(cp, true);
        let (field, last) = cp.split_at(n);

        let (_, rest) = strtoul(field);
        if rest.first() != Some(&b';') {
            return Some(last);
        }
        let (_, rest) = strtoul(&rest[1..]);
        if rest.is_empty() {
            return Some(last);
        }
        if rest[0] != b';' {
            log_debug!("sixel_parse_attributes: missing ;");
            return None;
        }

        let (x, rest) = strtoul(&rest[1..]);
        if rest.first() != Some(&b';') {
            log_debug!("sixel_parse_attributes: missing ;");
            return None;
        }
        if x > SIXEL_WIDTH_LIMIT {
            log_debug!("sixel_parse_attributes: image is too wide");
            return None;
        }
        let (y, rest) = strtoul(&rest[1..]);
        if !rest.is_empty() {
            log_debug!("sixel_parse_attributes: extra ;");
            return None;
        }
        if y > SIXEL_HEIGHT_LIMIT {
            log_debug!("sixel_parse_attributes: image is too tall");
            return None;
        }

        self.x = x;
        self.expand_lines(y);

        self.set_ra = true;
        self.ra_x = x;
        self.ra_y = y;

        Some(last)
    }

    /// Reads a colour after a `#`: a register to draw in, and maybe the
    /// colour to set it to. None when it is bad.
    fn parse_colour<'a>(&mut self, cp: &'a [u8]) -> Option<&'a [u8]> {
        let n = span(cp, true);
        let (field, last) = cp.split_at(n);

        let (c, mut rest) = strtoul(field);
        if c > SIXEL_COLOUR_REGISTERS {
            log_debug!("sixel_parse_colour: too many colours");
            return None;
        }
        if self.used_colours <= c {
            self.used_colours = c + 1;
        }
        self.dc = c + 1;
        if rest.first() != Some(&b';') {
            return Some(last);
        }

        let mut values = [0u32; 4];
        for (i, value) in values.iter_mut().enumerate() {
            let (v, r) = strtoul(&rest[1..]);
            *value = v;
            rest = r;
            let more = i != 3;
            if (more && rest.first() != Some(&b';')) || (!more && !rest.is_empty()) {
                log_debug!("sixel_parse_colour: missing ;");
                return None;
            }
        }
        let [type_, c1, c2, c3] = values;

        if (type_ != 1 && type_ != 2)
            || (type_ == 1 && (c1 > 360 || c2 > 100 || c3 > 100))
            || (type_ == 2 && (c1 > 100 || c2 > 100 || c3 > 100))
        {
            log_debug!("sixel_parse_colour: invalid color {type_};{c1};{c2};{c3}");
            return None;
        }

        if c as usize + 1 > self.colours.len() {
            self.colours.resize(c as usize + 1, 0);
        }
        self.colours[c as usize] = (type_ << 25) | (c1 << 16) | (c2 << 8) | c3;
        Some(last)
    }

    /// Reads a repeat after a `!`: a count and the sixel to draw that
    /// many times. None when it is bad.
    fn parse_repeat<'a>(&mut self, cp: &'a [u8]) -> Option<&'a [u8]> {
        let n = span(cp, false);
        if n >= 31 {
            log_debug!("sixel_parse_repeat: repeat not terminated");
            return None;
        }
        if n == 0 || n == cp.len() {
            log_debug!("sixel_parse_repeat: repeat not terminated");
            return None;
        }
        let count @ 1..=SIXEL_WIDTH_LIMIT = strtoul(&cp[..n]).0 else {
            log_debug!("sixel_parse_repeat: repeat too wide");
            return None;
        };

        // Not checked, as in tmux: only the low six bits are drawn.
        let ch = cp[n].wrapping_sub(0x3f);
        for _ in 0..count {
            if !self.parse_write(ch) {
                log_debug!("sixel_parse_repeat: width limit reached");
                return None;
            }
            self.dx += 1;
        }
        Some(&cp[n + 1..])
    }

    /// Reads an image from a DCS string that starts with q, with
    /// background parameter `p2`, made where a cell is `xpixel` by
    /// `ypixel` (`sixel_parse`). None when it is not an image.
    pub fn parse(buf: &[u8], p2: u32, xpixel: u32, ypixel: u32) -> Option<Self> {
        let Some((b'q', mut cp)) = buf.split_first().filter(|_| buf.len() > 1) else {
            log_debug!("sixel_parse: empty image");
            return None;
        };

        let mut si = Self {
            xpixel,
            ypixel,
            p2,
            ..Self::default()
        };

        while let Some((&ch, rest)) = cp.split_first() {
            cp = match ch {
                b'"' => si.parse_attributes(rest)?,
                b'#' => si.parse_colour(rest)?,
                b'!' => si.parse_repeat(rest)?,
                b'-' => {
                    si.dx = 0;
                    si.dy += 6;
                    rest
                }
                b'$' => {
                    si.dx = 0;
                    rest
                }
                // Controls, and bytes past ASCII as a signed char has
                // them, are skipped.
                0..=0x1f | 0x80.. => rest,
                0x3f..=0x7e => {
                    if !si.parse_write(ch - 0x3f) {
                        log_debug!("sixel_parse: width limit reached");
                        return None;
                    }
                    si.dx += 1;
                    rest
                }
                _ => return None,
            };
        }

        if si.x == 0 || si.y == 0 {
            return None;
        }
        Some(si)
    }

    /// Logs the image, a character a pixel (`sixel_log`).
    #[cfg_attr(not(fuzzing), expect(dead_code))]
    pub fn log(&self) {
        let (cx, cy) = self.size_in_cells();
        log_debug!("sixel_log: image {}x{} ({cx}x{cy})", self.x, self.y);
        for (i, c) in self.colours.iter().enumerate() {
            log_debug!("sixel_log: colour {i} is {c:07x}");
        }
        for (y, line) in self.lines.iter().enumerate() {
            let s: String = (0..self.x as usize)
                .map(|x| match line.get(x) {
                    None => '_',
                    Some(0) => '.',
                    Some(&c) => char::from(b'0' + ((c - 1) % 10) as u8),
                })
                .collect();
            log_debug!("sixel_log: {y:4}: {s}");
        }
    }

    /// The size in cells where the image was made, rounded up.
    pub fn size_in_cells(&self) -> (u32, u32) {
        (self.x.div_ceil(self.xpixel), self.y.div_ceil(self.ypixel))
    }

    /// The part `sx` by `sy` cells at `ox`,`oy`, as a new image for cells
    /// of `xpixel` by `ypixel` (0 is the image's own), with the colours
    /// when `colours` (`sixel_scale`). None when the part is outside.
    #[expect(clippy::too_many_arguments)]
    pub fn scale(
        &self,
        mut xpixel: u32,
        mut ypixel: u32,
        ox: u32,
        oy: u32,
        mut sx: u32,
        mut sy: u32,
        colours: bool,
    ) -> Option<Self> {
        // We want to get the section of the image at ox,oy in image cells
        // and map it onto the same size in terminal cells.
        let (cx, cy) = self.size_in_cells();
        if ox >= cx || oy >= cy {
            return None;
        }
        if ox + sx >= cx {
            sx = cx - ox;
        }
        if oy + sy >= cy {
            sy = cy - oy;
        }

        if xpixel == 0 {
            xpixel = self.xpixel;
        }
        if ypixel == 0 {
            ypixel = self.ypixel;
        }

        let pox = ox * self.xpixel;
        let poy = oy * self.ypixel;
        let psx = sx * self.xpixel;
        let psy = sy * self.ypixel;

        let tsx = sx * xpixel;
        let tsy = sy * ypixel;

        let mut new = Self {
            xpixel,
            ypixel,
            p2: self.p2,
            set_ra: self.set_ra,
            ..Self::default()
        };
        // Less the offset, no bigger than the part, then resized.
        new.ra_x = self.ra_x.saturating_sub(pox).min(psx).wrapping_mul(xpixel) / self.xpixel;
        new.ra_y = self.ra_y.saturating_sub(poy).min(psy).wrapping_mul(ypixel) / self.ypixel;

        new.used_colours = self.used_colours;
        for y in 0..tsy {
            let py = poy + (f64::from(y) * f64::from(psy) / f64::from(tsy)) as u32;
            for x in 0..tsx {
                let px = pox + (f64::from(x) * f64::from(psx) / f64::from(tsx)) as u32;
                // Past the limits is left out, as in tmux.
                new.set_pixel(x, y, self.get_pixel(px, py));
            }
        }

        if colours {
            new.colours.clone_from(&self.colours);
        }
        Some(new)
    }

    /// Builds the sixels of each colour in the band of six rows at `y`
    /// into its chunk, and lists the colours the band has in `active`
    /// (`sixel_print_compress_colors`).
    fn compress_colours(&self, chunks: &mut [Chunk], y: u32, active: &mut Vec<usize>) {
        for x in 0..self.x {
            let mut colors = [0u16; 6];
            for (i, colour) in colors.iter_mut().enumerate() {
                let c = self
                    .lines
                    .get(y as usize + i)
                    .and_then(|l| l.get(x as usize))
                    .copied()
                    .unwrap_or(0);
                if c != 0 {
                    *colour = c;
                    chunks[c as usize - 1].next_pattern |= 1 << i;
                }
            }

            for c in colors {
                if c == 0 {
                    continue;
                }
                let c = c as usize - 1;
                let chunk = &mut chunks[c];
                if chunk.next_x == x + 1 {
                    continue;
                }

                if chunk.next_y < y + 1 {
                    chunk.next_y = y + 1;
                    active.push(c);
                }

                let dx = x.wrapping_sub(chunk.next_x);
                if chunk.pattern != chunk.next_pattern || dx != 0 {
                    print_repeat(&mut chunk.data, chunk.count, chunk.pattern + 0x3f);
                    print_repeat(&mut chunk.data, dx, b'?');
                    chunk.pattern = chunk.next_pattern;
                    chunk.count = 0;
                }
                chunk.count += 1;
                chunk.next_pattern = 0;
                chunk.next_x = x + 1;
            }
        }
    }

    /// The image as a sixel string for a terminal, with the colours of
    /// `map` when there is one (`sixel_print`). None when it has no
    /// colours.
    pub fn print(&self, map: Option<&Self>) -> Option<Vec<u8>> {
        let colours = &map.unwrap_or(self).colours;

        let used_colours = self.used_colours as usize;
        if used_colours == 0 {
            return None;
        }

        let mut buf = Vec::with_capacity(8192);
        buf.extend_from_slice(format!("\x1bP9;{}q", self.p2).as_bytes());
        if self.set_ra {
            buf.extend_from_slice(format!("\"1;1;{};{}", self.ra_x, self.ra_y).as_bytes());
        }

        let mut chunks: Vec<Chunk> = std::iter::repeat_with(Chunk::default)
            .take(used_colours)
            .collect();
        let mut active = Vec::with_capacity(used_colours);

        for (i, c) in colours.iter().enumerate() {
            let s = format!(
                "#{i};{};{};{};{}",
                c >> 25,
                (c >> 16) & 0x1ff,
                (c >> 8) & 0xff,
                c & 0xff
            );
            buf.extend_from_slice(s.as_bytes());
        }

        for y in (0..self.y).step_by(6) {
            active.clear();
            self.compress_colours(&mut chunks, y, &mut active);

            for &c in &active {
                let chunk = &mut chunks[c];
                buf.extend_from_slice(format!("#{c}").as_bytes());
                buf.append(&mut chunk.data);
                print_repeat(&mut buf, chunk.count, chunk.pattern + 0x3f);
                buf.push(b'$');
                chunk.next_x = 0;
                chunk.count = 0;
            }

            if buf.last() == Some(&b'$') {
                buf.pop();
            }
            buf.push(b'-');
        }
        if buf.last() == Some(&b'-') {
            buf.pop();
        }

        buf.extend_from_slice(b"\x1b\\");
        Some(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(s: &[u8]) -> SixelImage {
        SixelImage::parse(s, 0, 10, 20).unwrap()
    }

    #[test]
    fn a_sixel_sets_only_the_pixels_it_has() {
        // @ is the top pixel alone: one row, not six.
        let si = image(b"q#1@");
        assert_eq!((si.x, si.y), (1, 1));
        assert_eq!(si.lines, [vec![2]]);
        assert_eq!(si.used_colours, 2);
    }

    #[test]
    fn the_raster_attributes_give_the_size() {
        let si = image(b"q\"1;1;7;7#0;2;100;0;0#0~");
        assert!(si.set_ra);
        assert_eq!((si.ra_x, si.ra_y, si.x, si.y), (7, 7, 7, 7));
        assert_eq!(si.size_in_cells(), (1, 1));
    }

    #[test]
    fn bad_strings_are_not_images() {
        for s in [
            &b"q"[..],
            b"x~",
            b"q#0;3;0;0;0~",
            b"q#0;1;361;0;0~",
            b"q#1025~",
            b"q!0~",
            b"q!5",
            b"q\x7f",
            // Nothing drawn.
            b"q\x1f",
            b"q#0;2;0;0;0",
        ] {
            assert_eq!(SixelImage::parse(s, 0, 10, 20), None, "{s:?}");
        }
    }

    #[test]
    fn bytes_past_ascii_are_skipped() {
        assert_eq!(image(b"q#0\xff~").x, 1);
    }

    #[test]
    fn a_repeat_draws_its_sixel_that_many_times() {
        let si = image(b"q#0!5~");
        assert_eq!((si.x, si.y), (5, 6));
    }

    #[test]
    fn an_image_prints_by_colour_and_band() {
        let si = image(b"q\"1;1;4;7#0;2;100;0;0#1;2;0;100;0#0~~#1??~~-#0@");
        assert_eq!(
            si.print(None).unwrap(),
            b"\x1bP9;0q\"1;1;4;7#0;2;100;0;0#1;2;0;100;0#0~~$#1!4?~~-#0@\x1b\\"
        );
    }

    #[test]
    fn repeats_print_with_a_count_past_three() {
        let si = image(b"q#0!3~?!4~");
        assert_eq!(si.print(None).unwrap(), b"\x1bP9;0q#0~~~?!4~\x1b\\");
    }

    #[test]
    fn an_image_without_a_colour_does_not_print() {
        let si = SixelImage::parse(b"q~", 0, 10, 20).unwrap();
        assert_eq!(si.print(None), None);
    }

    #[test]
    fn a_scaled_part_keeps_its_raster_size_in_proportion() {
        // Two cells of 10x20 tall; the bottom one, at cells of 5x10.
        let si = image(b"q\"1;1;10;40#0;2;0;0;0#0!10~");
        let part = si.scale(5, 10, 0, 1, 1, 1, false).unwrap();
        assert_eq!((part.ra_x, part.ra_y), (5, 10));
        assert_eq!((part.x, part.y), (5, 10));
        assert!(part.colours.is_empty());
        assert_eq!(part.used_colours, 1);
        assert!(si.scale(0, 0, 0, 2, 1, 1, true).is_none());
        assert_eq!(
            si.scale(0, 0, 0, 0, 1, 2, true).unwrap().colours,
            si.colours
        );
    }
}
