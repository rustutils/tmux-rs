// Copyright (c) 2008 Nicholas Marriott <nicholas.marriott@gmail.com>
// Copyright (c) 2016 Avi Halachmi <avihpit@yahoo.com>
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
use crate::options_::{ArrayKey, options, options_array_numbers, options_get};
pub use tmux_types::{
    colour_256_to_rgb, colour_256to16, colour_byname, colour_find_rgb, colour_force_rgb,
    colour_fromstring, colour_tostring,
};

/// Whether colours are dark or light: what a terminal reports about
/// itself, and what tmux tells a pane's program (`client_theme`).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum ClientTheme {
    /// Not known.
    #[default]
    Unknown,
    /// Dark text on a light background.
    Light,
    /// Light text on a dark background.
    Dark,
}

/// The theme a background colour stands for: light when it is bright,
/// dark otherwise, unknown for no colour or the terminal's default.
pub fn colour_totheme(c: i32) -> ClientTheme {
    if c == -1 {
        return ClientTheme::Unknown;
    }

    if c & COLOUR_FLAG_RGB != 0 {
        let (r, g, b) = colour_split_rgb(c);
        let brightness = i32::from(r) + i32::from(g) + i32::from(b);
        return if brightness > 382 {
            ClientTheme::Light
        } else {
            ClientTheme::Dark
        };
    }

    if c & COLOUR_FLAG_256 != 0 {
        return colour_totheme(colour_256_to_rgb(c));
    }

    match c {
        0 | 90 => ClientTheme::Dark,
        7 | 97 => ClientTheme::Light,
        1..=6 => colour_totheme(colour_256_to_rgb(c)),
        91..=96 => colour_totheme(colour_256_to_rgb(8 + c - 90)),
        _ => ClientTheme::Unknown,
    }
}

// Replacement palette.
#[derive(Clone)]
pub(crate) struct colour_palette {
    pub(crate) fg: Colour,
    pub(crate) bg: Colour,

    pub(crate) palette: Option<Box<[i32]>>,
    pub(crate) default_palette: Option<Box<[i32]>>,
}

pub fn colour_palette_init() -> colour_palette {
    colour_palette {
        fg: Colour::DEFAULT,
        bg: Colour::DEFAULT,
        palette: None,
        default_palette: None,
    }
}

/// Clear palette.
pub fn colour_palette_clear(p: Option<&mut colour_palette>) {
    if let Some(p) = p {
        p.fg = Colour::DEFAULT;
        p.bg = Colour::DEFAULT;
        p.palette.take();
    }
}

/// Free a palette
pub fn colour_palette_free(p: Option<&mut colour_palette>) {
    if let Some(p) = p {
        p.palette.take();
        p.default_palette.take();
    }
}

/// Get a colour from a palette.
pub fn colour_palette_get(p: Option<&colour_palette>, mut c: i32) -> i32 {
    let Some(p) = p else {
        return -1;
    };

    if (90..=97).contains(&c) {
        c = 8 + c - 90;
    } else if c & COLOUR_FLAG_256 != 0 {
        c &= !COLOUR_FLAG_256;
    } else if c >= 8 {
        return -1;
    }

    let c = c as usize;

    if let Some(palette) = p.palette.as_ref()
        && palette[c] != -1
    {
        palette[c]
    } else if let Some(default_palette) = p.default_palette.as_ref()
        && default_palette[c] != -1
    {
        default_palette[c]
    } else {
        -1
    }
}

pub fn colour_palette_set(p: Option<&mut colour_palette>, n: i32, c: i32) -> i32 {
    let Some(p) = p else {
        return 0;
    };
    if n > 255 {
        return 0;
    }

    if c == -1 && p.palette.is_none() {
        return 0;
    }

    if p.palette.is_none() {
        p.palette = Some(vec![-1; 256].into_boxed_slice());
    }
    (p.palette.as_mut().unwrap())[n as usize] = c;

    1
}

pub unsafe fn colour_palette_from_option(p: Option<&mut colour_palette>, oo: *mut options) {
    unsafe {
        let Some(p) = p else {
            return;
        };

        let o = options_get(&mut *oo, "pane-colours");

        let items = options_array_numbers(o);
        if items.is_empty() {
            p.default_palette.take();
            return;
        }

        match &mut p.default_palette {
            None => p.default_palette = Some(vec![-1; 256].into_boxed_slice()),
            Some(palette) => palette.fill(-1),
        }

        for (key, c) in items {
            if let ArrayKey::Number(n) = key
                && n < 256
            {
                (p.default_palette.as_mut().unwrap())[n as usize] = c as i32;
            }
        }
    }
}

// below has the auto generated code I haven't bothered to translate yet
pub unsafe fn colour_parse_x11(mut p: *const u8) -> i32 {
    unsafe {
        let mut c: f64 = 0.0;
        let mut m: f64 = 0.0;
        let mut y: f64 = 0.0;
        let mut k: f64 = 0.0;

        let mut r: u32 = 0;
        let mut g: u32 = 0;
        let mut b: u32 = 0;

        let mut len = strlen(p);
        let colour: i32;
        let copy: *mut u8;
        if len == 12
            && sscanf(
                p.cast(),
                c"rgb:%02x/%02x/%02x".as_ptr(),
                &raw mut r,
                &raw mut g,
                &raw mut b,
            ) == 3
            || len == 7
                && sscanf(
                    p.cast(),
                    c"#%02x%02x%02x".as_ptr(),
                    &raw mut r,
                    &raw mut g,
                    &raw mut b,
                ) == 3
            || sscanf(
                p.cast(),
                c"%d,%d,%d".as_ptr(),
                &raw mut r,
                &raw mut g,
                &raw mut b,
            ) == 3
        {
            colour = colour_join_rgb(r as u8, g as u8, b as u8);
        } else if len == 18
            && sscanf(
                p.cast(),
                c"rgb:%04x/%04x/%04x".as_ptr(),
                &raw mut r,
                &raw mut g,
                &raw mut b,
            ) == 3
            || len == 13
                && sscanf(
                    p.cast(),
                    c"#%04x%04x%04x".as_ptr(),
                    &raw mut r,
                    &raw mut g,
                    &raw mut b,
                ) == 3
        {
            colour = colour_join_rgb((r >> 8) as u8, (g >> 8) as u8, (b >> 8) as u8);
        } else if (sscanf(
            p.cast(),
            c"cmyk:%lf/%lf/%lf/%lf".as_ptr(),
            &raw mut c,
            &raw mut m,
            &raw mut y,
            &raw mut k,
        ) == 4
            || sscanf(
                p.cast(),
                c"cmy:%lf/%lf/%lf".as_ptr(),
                &raw mut c,
                &raw mut m,
                &raw mut y,
            ) == 3)
            && (0.0..=1.0).contains(&c)
            && (0.0..=1.0).contains(&m)
            && (0.0..=1.0).contains(&y)
            && (0.0..=1.0).contains(&k)
        {
            colour = colour_join_rgb(
                ((1f64 - c) * (1f64 - k) * 255f64) as u8,
                ((1f64 - m) * (1f64 - k) * 255f64) as u8,
                ((1f64 - y) * (1f64 - k) * 255f64) as u8,
            );
        } else {
            while len != 0 && *p == b' ' {
                p = p.add(1);
                len = len.wrapping_sub(1);
            }
            while len != 0 && *p.add(len - 1) == b' ' {
                len = len.wrapping_sub(1);
            }
            copy = xstrndup(p, len).cast().as_ptr();
            colour = colour_byname(cstr_to_str(copy));
            free(copy as _);
        }
        log_debug!(
            "{}: {} = {}",
            "colour_parseX11",
            _s(p),
            colour_tostring(colour)
        );
        colour
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_colour_tostring_256_palette() {
        let c = 100 | COLOUR_FLAG_256;
        assert_eq!(colour_tostring(c), "colour100");

        let c = COLOUR_FLAG_256;
        assert_eq!(colour_tostring(c), "colour0");

        let c = 255 | COLOUR_FLAG_256;
        assert_eq!(colour_tostring(c), "colour255");
    }

    #[test]
    fn test_colour_byname_grey_without_number() {
        // "grey" alone is X11's grey, as in 3.8.
        assert_eq!(colour_byname("grey"), 0xbebebe | COLOUR_FLAG_RGB);
        assert_eq!(colour_byname("Gray"), 0xbebebe | COLOUR_FLAG_RGB);
    }

    #[test]
    fn grey_percentages_round_as_in_c() {
        // 2.55 * 90 is a little under 229.5 in double.
        assert_eq!(colour_byname("gray90"), colour_join_rgb(229, 229, 229));
        assert_eq!(colour_byname("GREY50"), colour_join_rgb(127, 127, 127));
        assert_eq!(colour_byname("grey100"), colour_join_rgb(255, 255, 255));
        assert_eq!(colour_byname("grey101"), -1);
    }

    #[test]
    fn test_colour_palette_init() {
        let p = colour_palette_init();
        assert_eq!(p.fg, Colour::DEFAULT);
        assert_eq!(p.bg, Colour::DEFAULT);
        assert!(p.palette.is_none());
        assert!(p.default_palette.is_none());
    }

    #[test]
    fn test_colour_palette_set_and_get() {
        let mut p = colour_palette_init();

        // Set colour index 5 to some value
        let ret = colour_palette_set(Some(&mut p), 5, 0x123456);
        assert_eq!(ret, 1);

        // Get it back
        let c = colour_palette_get(Some(&p), 5);
        assert_eq!(c, 0x123456);
    }

    #[test]
    fn test_colour_palette_get_unset_returns_minus_one() {
        let mut p = colour_palette_init();
        // Set one entry to force palette allocation
        colour_palette_set(Some(&mut p), 0, 42);

        // Index 100 was never set, should return -1
        let c = colour_palette_get(Some(&p), 100 | COLOUR_FLAG_256);
        assert_eq!(c, -1);
    }

    #[test]
    fn test_colour_palette_get_none_returns_minus_one() {
        assert_eq!(colour_palette_get(None, 5), -1);
    }

    #[test]
    fn test_colour_palette_set_none_returns_zero() {
        assert_eq!(colour_palette_set(None, 5, 42), 0);
    }

    #[test]
    fn test_colour_palette_set_out_of_range() {
        let mut p = colour_palette_init();
        // n > 255 should return 0 and do nothing
        assert_eq!(colour_palette_set(Some(&mut p), 256, 42), 0);
    }

    #[test]
    fn test_colour_palette_clear() {
        let mut p = colour_palette_init();
        colour_palette_set(Some(&mut p), 5, 42);
        assert!(p.palette.is_some());

        colour_palette_clear(Some(&mut p));
        assert_eq!(p.fg, Colour::DEFAULT);
        assert_eq!(p.bg, Colour::DEFAULT);
        assert!(p.palette.is_none());
    }

    #[test]
    fn test_colour_palette_free() {
        let mut p = colour_palette_init();
        colour_palette_set(Some(&mut p), 5, 42);
        p.default_palette = Some(vec![-1; 256].into_boxed_slice());

        colour_palette_free(Some(&mut p));
        assert!(p.palette.is_none());
        assert!(p.default_palette.is_none());
    }

    #[test]
    fn test_colour_palette_get_with_256_flag() {
        let mut p = colour_palette_init();
        colour_palette_set(Some(&mut p), 100, 0xabcdef);

        // Access via the COLOUR_FLAG_256 stripped index
        let c = colour_palette_get(Some(&p), 100 | COLOUR_FLAG_256);
        assert_eq!(c, 0xabcdef);
    }

    #[test]
    fn test_colour_palette_get_bright_colour_mapping() {
        let mut p = colour_palette_init();
        // Bright colours 90..=97 get remapped: c = 8 + c - 90
        // So 90 => 8, 91 => 9, etc.
        colour_palette_set(Some(&mut p), 8, 0x111111);

        let c = colour_palette_get(Some(&p), 90);
        assert_eq!(c, 0x111111);
    }

    #[test]
    fn test_colour_palette_get_out_of_range() {
        let p = colour_palette_init();
        // c >= 8 and not in 90..97 and no 256 flag => -1
        assert_eq!(colour_palette_get(Some(&p), 50), -1);
    }

    #[test]
    fn test_colour_palette_default_palette_fallback() {
        let mut p = colour_palette_init();
        p.default_palette = Some(vec![-1; 256].into_boxed_slice());
        (p.default_palette.as_mut().unwrap())[3] = 0xfedcba;

        // No primary palette set, should fall back to default_palette
        let c = colour_palette_get(Some(&p), 3);
        assert_eq!(c, 0xfedcba);
    }

}

/// `colour_toescape`: the escape sequence that sets `colour` as the
/// foreground (or with `bg` the background) on a terminal with `flags`,
/// for the `c/f` and `c/b` format modifiers. RGB colours fall back to the
/// 256 colour palette and those to the 16 colours when the terminal lacks
/// them. None for a colour without an escape (none, terminal). A theme
/// colour is first mapped with `theme`, the colours of the client the
/// format is for or a plain terminal's without one.
pub fn colour_toescape(mut colour: i32, bg: bool, flags: term_flags, theme: &ThemeColours) -> Option<String> {
    let o = if bg { 40 } else { 30 };
    colour = theme.map(Colour::from_raw(colour)).raw();
    if colour == 8 || colour == 9 {
        return Some(format!("\x1b[{}m", o + 9));
    }
    if !flags.intersects(term_flags::TERM_RGBCOLOURS) && colour & COLOUR_FLAG_RGB != 0 {
        let (r, g, b) = colour_split_rgb(colour);
        colour = colour_find_rgb(r, g, b);
    }
    if !flags.intersects(term_flags::TERM_256COLOURS) && colour & COLOUR_FLAG_256 != 0 {
        colour = colour_256to16(colour);
    }
    if colour & COLOUR_FLAG_RGB != 0 {
        let (r, g, b) = colour_split_rgb(colour);
        return Some(format!("\x1b[{};2;{r};{g};{b}m", o + 8));
    }
    if colour & COLOUR_FLAG_256 != 0 {
        return Some(format!("\x1b[{};5;{}m", o + 8, colour & 0xff));
    }
    if (0..=7).contains(&colour) {
        return Some(format!("\x1b[{}m", colour + o));
    }
    if (90..=97).contains(&colour) {
        return Some(format!("\x1b[{}m", colour + o - 30));
    }
    None
}

#[cfg(test)]
mod toescape_tests {
    use super::*;

    #[test]
    fn a_background_colour_is_a_theme() {
        use ClientTheme::{Dark, Light, Unknown};
        assert_eq!(colour_totheme(-1), Unknown);
        assert_eq!(colour_totheme(8), Unknown, "the terminal's default");
        assert_eq!(colour_totheme(colour_join_rgb(0, 0, 0)), Dark);
        assert_eq!(colour_totheme(colour_join_rgb(127, 127, 128)), Dark);
        assert_eq!(colour_totheme(colour_join_rgb(127, 128, 128)), Light);
        assert_eq!(colour_totheme(17 | COLOUR_FLAG_256), Dark);
        assert_eq!(colour_totheme(231 | COLOUR_FLAG_256), Light);
        assert_eq!((colour_totheme(0), colour_totheme(90)), (Dark, Dark));
        assert_eq!((colour_totheme(7), colour_totheme(97)), (Light, Light));
        assert_eq!(colour_totheme(4), Dark, "blue");
        assert_eq!(colour_totheme(93), Light, "bright yellow");
    }

    #[test]
    fn escapes() {
        let all = term_flags::TERM_256COLOURS | term_flags::TERM_RGBCOLOURS;
        let t = ThemeColours::terminal();
        assert_eq!(colour_toescape(1, false, all, &t).as_deref(), Some("\x1b[31m"));
        assert_eq!(colour_toescape(8, true, all, &t).as_deref(), Some("\x1b[49m"));
        assert_eq!(colour_toescape(91, false, all, &t).as_deref(), Some("\x1b[91m"));
        assert_eq!(colour_toescape(200 | COLOUR_FLAG_256, false, all, &t).as_deref(), Some("\x1b[38;5;200m"));
        let rgb = colour_join_rgb(0x12, 0x34, 0x56);
        assert_eq!(colour_toescape(rgb, true, all, &t).as_deref(), Some("\x1b[48;2;18;52;86m"));
        assert!(colour_toescape(rgb, true, term_flags::empty(), &t).is_some_and(|s| !s.contains(";2;")));
        // A theme colour is the client's colour for its slot.
        assert_eq!(colour_toescape(colour_theme(8), false, all, &t).as_deref(), Some("\x1b[36m"));
        let mut mine = ThemeColours::default();
        mine.0[8] = 100 | COLOUR_FLAG_256;
        assert_eq!(colour_toescape(colour_theme(8), true, all, &mine).as_deref(), Some("\x1b[48;5;100m"));
    }
}
