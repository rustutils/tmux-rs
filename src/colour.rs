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
use tmux_types::{Colour, ThemeColours};

use std::ffi::CStr;
use crate::libc::sscanf;
use crate::options::{ArrayKey, Options, options_get};
use crate::tty::term::TermFlags;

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
pub fn colour_totheme(c: Colour) -> ClientTheme {
    if c.is_none() {
        return ClientTheme::Unknown;
    }

    if c.is_rgb() {
        let (r, g, b) = c.split_rgb();
        let brightness = i32::from(r) + i32::from(g) + i32::from(b);
        return if brightness > 382 {
            ClientTheme::Light
        } else {
            ClientTheme::Dark
        };
    }

    if c.is_256() {
        return colour_totheme(c.palette_rgb());
    }

    match c.raw() {
        0 | 90 => ClientTheme::Dark,
        7 | 97 => ClientTheme::Light,
        1..=6 | 91..=96 => colour_totheme(c.force_rgb()),
        _ => ClientTheme::Unknown,
    }
}

// Replacement palette.
#[derive(Clone)]
pub(crate) struct ColourPalette {
    pub(crate) fg: Colour,
    pub(crate) bg: Colour,

    pub(crate) palette: Option<Box<[Colour]>>,
    pub(crate) default_palette: Option<Box<[Colour]>>,
}

pub fn colour_palette_init() -> ColourPalette {
    ColourPalette {
        fg: Colour::DEFAULT,
        bg: Colour::DEFAULT,
        palette: None,
        default_palette: None,
    }
}

/// Clear palette.
pub fn colour_palette_clear(p: Option<&mut ColourPalette>) {
    if let Some(p) = p {
        p.fg = Colour::DEFAULT;
        p.bg = Colour::DEFAULT;
        p.palette.take();
    }
}

/// Free a palette
pub fn colour_palette_free(p: Option<&mut ColourPalette>) {
    if let Some(p) = p {
        p.palette.take();
        p.default_palette.take();
    }
}

/// The colour the palette `p` has for `c` (`colour_palette_get`): for
/// an ANSI, bright or 256 colour, the pane's entry or else the
/// pane-colours option's. None when neither has one.
pub fn colour_palette_get(p: Option<&ColourPalette>, c: Colour) -> Option<Colour> {
    let p = p?;
    let n = if c.is_bright() {
        usize::try_from(8 + c.raw() - 90).ok()?
    } else if c.is_256() {
        usize::from(c.index())
    } else if (0..8).contains(&c.raw()) {
        c.raw() as usize
    } else {
        return None;
    };

    [p.palette.as_ref(), p.default_palette.as_ref()]
        .into_iter()
        .flatten()
        .map(|palette| palette[n])
        .find(|c| !c.is_none())
}

pub fn colour_palette_set(p: Option<&mut ColourPalette>, n: i32, c: Colour) -> i32 {
    let Some(p) = p else {
        return 0;
    };
    if n > 255 {
        return 0;
    }

    if c.is_none() && p.palette.is_none() {
        return 0;
    }

    if p.palette.is_none() {
        p.palette = Some(vec![Colour::NONE; 256].into_boxed_slice());
    }
    (p.palette.as_mut().unwrap())[n as usize] = c;

    1
}

pub unsafe fn colour_palette_from_option(p: Option<&mut ColourPalette>, oo: *mut Options) {
    unsafe {
        let Some(p) = p else {
            return;
        };

        let items: Vec<(ArrayKey, i64)> = match options_get(&*oo, "pane-colours") {
            Some(o) => o
                .array_items()
                .filter_map(|(k, v)| Some((k.clone(), v.as_number()?)))
                .collect(),
            None => Vec::new(),
        };
        if items.is_empty() {
            p.default_palette.take();
            return;
        }

        match &mut p.default_palette {
            None => p.default_palette = Some(vec![Colour::NONE; 256].into_boxed_slice()),
            Some(palette) => palette.fill(Colour::NONE),
        }

        for (key, c) in items {
            if let ArrayKey::Number(n) = key
                && n < 256
            {
                (p.default_palette.as_mut().unwrap())[n as usize] = Colour::from_raw(c as i32);
            }
        }
    }
}

/// The colour an X11 colour specification names (`colour_parseX11`):
/// rgb:, #, cmyk: and cmy: forms, r,g,b, or a colour name. NONE when it
/// names none. The forms are read with sscanf, as 3.8 reads them.
pub fn colour_parse_x11(text: &CStr) -> Colour {
    let p = text.as_ptr();
    // SAFETY: `p` is NUL terminated, and every out-pointer is to a local
    // of the type its conversion writes.
    unsafe {
        let mut c: f64 = 0.0;
        let mut m: f64 = 0.0;
        let mut y: f64 = 0.0;
        let mut k: f64 = 0.0;

        let mut r: u32 = 0;
        let mut g: u32 = 0;
        let mut b: u32 = 0;

        let len = text.to_bytes().len();
        let colour: Colour = if len == 12
            && sscanf(
                p,
                c"rgb:%02x/%02x/%02x".as_ptr(),
                &raw mut r,
                &raw mut g,
                &raw mut b,
            ) == 3
            || len == 7
                && sscanf(
                    p,
                    c"#%02x%02x%02x".as_ptr(),
                    &raw mut r,
                    &raw mut g,
                    &raw mut b,
                ) == 3
            || sscanf(
                p,
                c"%d,%d,%d".as_ptr(),
                &raw mut r,
                &raw mut g,
                &raw mut b,
            ) == 3
        {
            Colour::rgb(r as u8, g as u8, b as u8)
        } else if len == 18
            && sscanf(
                p,
                c"rgb:%04x/%04x/%04x".as_ptr(),
                &raw mut r,
                &raw mut g,
                &raw mut b,
            ) == 3
            || len == 13
                && sscanf(
                    p,
                    c"#%04x%04x%04x".as_ptr(),
                    &raw mut r,
                    &raw mut g,
                    &raw mut b,
                ) == 3
        {
            Colour::rgb((r >> 8) as u8, (g >> 8) as u8, (b >> 8) as u8)
        } else if (sscanf(
            p,
            c"cmyk:%lf/%lf/%lf/%lf".as_ptr(),
            &raw mut c,
            &raw mut m,
            &raw mut y,
            &raw mut k,
        ) == 4
            || sscanf(
                p,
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
            Colour::rgb(
                ((1f64 - c) * (1f64 - k) * 255f64) as u8,
                ((1f64 - m) * (1f64 - k) * 255f64) as u8,
                ((1f64 - y) * (1f64 - k) * 255f64) as u8,
            )
        } else {
            // The name without the spaces around it. A name that is not
            // UTF-8 is no colour.
            let name = text.to_bytes();
            let start = name.iter().position(|&b| b != b' ').unwrap_or(name.len());
            let end = name.iter().rposition(|&b| b != b' ').map_or(start, |i| i + 1);
            std::str::from_utf8(&name[start..end])
                .ok()
                .and_then(Colour::by_name)
                .unwrap_or(Colour::NONE)
        };
        log_debug!(
            "{}: {} = {}",
            "colour_parseX11",
            text.to_string_lossy(),
            colour
        );
        colour
    }
}

#[cfg(test)]
mod tests {
    use tmux_types::{COLOUR_FLAG_256, COLOUR_FLAG_RGB};

    use super::*;

    /// Each form of an X11 colour gives the colour it names.
    #[test]
    fn x11_colour_forms_parse() {
        let orange = Colour::rgb(255, 128, 0);
        for text in [c"rgb:ff/80/00", c"#ff8000", c"255,128,0", c"rgb:ffff/8000/0000", c"#ffff80000000"] {
            assert_eq!(colour_parse_x11(text), orange, "{text:?}");
        }
        assert_eq!(colour_parse_x11(c"cmyk:0/0/0/1"), Colour::rgb(0, 0, 0));
        assert_eq!(colour_parse_x11(c"cmy:0/1/1"), Colour::rgb(255, 0, 0));
        assert_eq!(colour_parse_x11(c"  red  "), Colour::by_name("red").unwrap());
        assert_eq!(colour_parse_x11(c"cmyk:2/0/0/0"), Colour::NONE);
        assert_eq!(colour_parse_x11(c"not a colour"), Colour::NONE);
        assert_eq!(colour_parse_x11(c""), Colour::NONE);
    }

    #[test]
    fn test_colour_tostring_256_palette() {
        let c = 100 | COLOUR_FLAG_256;
        assert_eq!(Colour::from_raw(c).to_string(), "colour100");

        let c = COLOUR_FLAG_256;
        assert_eq!(Colour::from_raw(c).to_string(), "colour0");

        let c = 255 | COLOUR_FLAG_256;
        assert_eq!(Colour::from_raw(c).to_string(), "colour255");
    }

    #[test]
    fn test_colour_byname_grey_without_number() {
        // "grey" alone is X11's grey, as in 3.8.
        assert_eq!(Colour::by_name("grey"), Some(Colour::from_raw(0xbebebe | COLOUR_FLAG_RGB)));
        assert_eq!(Colour::by_name("Gray"), Some(Colour::from_raw(0xbebebe | COLOUR_FLAG_RGB)));
    }

    #[test]
    fn grey_percentages_round_as_in_c() {
        // 2.55 * 90 is a little under 229.5 in double.
        assert_eq!(Colour::by_name("gray90"), Some(Colour::rgb(229, 229, 229)));
        assert_eq!(Colour::by_name("GREY50"), Some(Colour::rgb(127, 127, 127)));
        assert_eq!(Colour::by_name("grey100"), Some(Colour::rgb(255, 255, 255)));
        assert_eq!(Colour::by_name("grey101"), None);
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
        let ret = colour_palette_set(Some(&mut p), 5, Colour::from_raw(0x123456));
        assert_eq!(ret, 1);

        // Get it back
        let c = colour_palette_get(Some(&p), Colour::from_raw(5));
        assert_eq!(c, Some(Colour::from_raw(0x123456)));
    }

    #[test]
    fn test_colour_palette_get_unset_returns_minus_one() {
        let mut p = colour_palette_init();
        // Set one entry to force palette allocation
        colour_palette_set(Some(&mut p), 0, Colour::from_raw(42));

        // Index 100 was never set, should return -1
        let c = colour_palette_get(Some(&p), Colour::from_raw(100 | COLOUR_FLAG_256));
        assert_eq!(c, None);
    }

    #[test]
    fn test_colour_palette_get_none_returns_minus_one() {
        assert_eq!(colour_palette_get(None, Colour::from_raw(5)), None);
    }

    #[test]
    fn test_colour_palette_set_none_returns_zero() {
        assert_eq!(colour_palette_set(None, 5, Colour::from_raw(42)), 0);
    }

    #[test]
    fn test_colour_palette_set_out_of_range() {
        let mut p = colour_palette_init();
        // n > 255 should return 0 and do nothing
        assert_eq!(colour_palette_set(Some(&mut p), 256, Colour::from_raw(42)), 0);
    }

    #[test]
    fn test_colour_palette_clear() {
        let mut p = colour_palette_init();
        colour_palette_set(Some(&mut p), 5, Colour::from_raw(42));
        assert!(p.palette.is_some());

        colour_palette_clear(Some(&mut p));
        assert_eq!(p.fg, Colour::DEFAULT);
        assert_eq!(p.bg, Colour::DEFAULT);
        assert!(p.palette.is_none());
    }

    #[test]
    fn test_colour_palette_free() {
        let mut p = colour_palette_init();
        colour_palette_set(Some(&mut p), 5, Colour::from_raw(42));
        p.default_palette = Some(vec![Colour::NONE; 256].into_boxed_slice());

        colour_palette_free(Some(&mut p));
        assert!(p.palette.is_none());
        assert!(p.default_palette.is_none());
    }

    #[test]
    fn test_colour_palette_get_with_256_flag() {
        let mut p = colour_palette_init();
        colour_palette_set(Some(&mut p), 100, Colour::from_raw(0xabcdef));

        // Access via the COLOUR_FLAG_256 stripped index
        let c = colour_palette_get(Some(&p), Colour::from_raw(100 | COLOUR_FLAG_256));
        assert_eq!(c, Some(Colour::from_raw(0xabcdef)));
    }

    #[test]
    fn test_colour_palette_get_bright_colour_mapping() {
        let mut p = colour_palette_init();
        // Bright colours 90..=97 get remapped: c = 8 + c - 90
        // So 90 => 8, 91 => 9, etc.
        colour_palette_set(Some(&mut p), 8, Colour::from_raw(0x111111));

        let c = colour_palette_get(Some(&p), Colour::from_raw(90));
        assert_eq!(c, Some(Colour::from_raw(0x111111)));
    }

    #[test]
    fn test_colour_palette_get_out_of_range() {
        let p = colour_palette_init();
        // c >= 8 and not in 90..97 and no 256 flag => -1
        assert_eq!(colour_palette_get(Some(&p), Colour::from_raw(50)), None);
    }

    #[test]
    fn test_colour_palette_default_palette_fallback() {
        let mut p = colour_palette_init();
        p.default_palette = Some(vec![Colour::NONE; 256].into_boxed_slice());
        (p.default_palette.as_mut().unwrap())[3] = Colour::from_raw(0xfedcba);

        // No primary palette set, should fall back to default_palette
        let c = colour_palette_get(Some(&p), Colour::from_raw(3));
        assert_eq!(c, Some(Colour::from_raw(0xfedcba)));
    }

}

/// `colour_toescape`: the escape sequence that sets `colour` as the
/// foreground (or with `bg` the background) on a terminal with `flags`,
/// for the `c/f` and `c/b` format modifiers. RGB colours fall back to the
/// 256 colour palette and those to the 16 colours when the terminal lacks
/// them. None for a colour without an escape (none, terminal). A theme
/// colour is first mapped with `theme`, the colours of the client the
/// format is for or a plain terminal's without one.
pub fn colour_toescape(colour: Colour, bg: bool, flags: TermFlags, theme: &ThemeColours) -> Option<String> {
    let o = if bg { 40 } else { 30 };
    let mut colour = theme.map(colour);
    if colour.is_default() {
        return Some(format!("\x1b[{}m", o + 9));
    }
    if !flags.intersects(TermFlags::TERM_RGBCOLOURS) && colour.is_rgb() {
        let (r, g, b) = colour.split_rgb();
        colour = Colour::nearest_256(r, g, b);
    }
    if !flags.intersects(TermFlags::TERM_256COLOURS) && colour.is_256() {
        colour = Colour::from_raw(i32::from(colour.to_16()));
    }
    if colour.is_rgb() {
        let (r, g, b) = colour.split_rgb();
        return Some(format!("\x1b[{};2;{r};{g};{b}m", o + 8));
    }
    if colour.is_256() {
        return Some(format!("\x1b[{};5;{}m", o + 8, colour.index()));
    }
    match colour.raw() {
        c @ 0..=7 => Some(format!("\x1b[{}m", c + o)),
        c @ 90..=97 => Some(format!("\x1b[{}m", c + o - 30)),
        _ => None,
    }
}

#[cfg(test)]
mod toescape_tests {
    use tmux_types::COLOUR_FLAG_256;

    use super::*;
    #[test]
    fn a_background_colour_is_a_theme() {
        use ClientTheme::{Dark, Light, Unknown};
        assert_eq!(colour_totheme(Colour::from_raw(-1)), Unknown);
        assert_eq!(colour_totheme(Colour::from_raw(8)), Unknown, "the terminal's default");
        assert_eq!(colour_totheme(Colour::rgb(0, 0, 0)), Dark);
        assert_eq!(colour_totheme(Colour::rgb(127, 127, 128)), Dark);
        assert_eq!(colour_totheme(Colour::rgb(127, 128, 128)), Light);
        assert_eq!(colour_totheme(Colour::from_raw(17 | COLOUR_FLAG_256)), Dark);
        assert_eq!(colour_totheme(Colour::from_raw(231 | COLOUR_FLAG_256)), Light);
        assert_eq!((colour_totheme(Colour::from_raw(0)), colour_totheme(Colour::from_raw(90))), (Dark, Dark));
        assert_eq!((colour_totheme(Colour::from_raw(7)), colour_totheme(Colour::from_raw(97))), (Light, Light));
        assert_eq!(colour_totheme(Colour::from_raw(4)), Dark, "blue");
        assert_eq!(colour_totheme(Colour::from_raw(93)), Light, "bright yellow");
    }

    #[test]
    fn escapes() {
        let all = TermFlags::TERM_256COLOURS | TermFlags::TERM_RGBCOLOURS;
        let t = ThemeColours::terminal();
        assert_eq!(colour_toescape(Colour::from_raw(1), false, all, &t).as_deref(), Some("\x1b[31m"));
        assert_eq!(colour_toescape(Colour::from_raw(8), true, all, &t).as_deref(), Some("\x1b[49m"));
        assert_eq!(colour_toescape(Colour::from_raw(91), false, all, &t).as_deref(), Some("\x1b[91m"));
        assert_eq!(colour_toescape(Colour::from_raw(200 | COLOUR_FLAG_256), false, all, &t).as_deref(), Some("\x1b[38;5;200m"));
        let rgb = Colour::rgb(0x12, 0x34, 0x56);
        assert_eq!(colour_toescape(rgb, true, all, &t).as_deref(), Some("\x1b[48;2;18;52;86m"));
        assert!(colour_toescape(rgb, true, TermFlags::empty(), &t).is_some_and(|s| !s.contains(";2;")));
        // A theme colour is the client's colour for its slot.
        assert_eq!(colour_toescape(Colour::theme(8), false, all, &t).as_deref(), Some("\x1b[36m"));
        let mut mine = ThemeColours::default();
        mine.0[8] = 100 | COLOUR_FLAG_256;
        assert_eq!(colour_toescape(Colour::theme(8), true, all, &mine).as_deref(), Some("\x1b[48;5;100m"));
    }
}
