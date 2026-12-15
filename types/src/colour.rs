//! Colour constants and tiny pure helpers shared across subsystems.
//!
//! A colour is a [`Colour`], which keeps tmux's encoding in an `i32`
//! and has the flag logic as methods. The `colour_*` functions on a
//! bare `i32` wrap it until the callers move over (ENG-143).
//!
//! Colours in tmux are encoded in a single `i32`: the low 24 bits hold the
//! value, and one of three high flag bits distinguishes a 256-colour palette
//! index (`COLOUR_FLAG_256`) from a full RGB triplet (`COLOUR_FLAG_RGB`)
//! and a theme colour (`COLOUR_FLAG_THEME`, 3.8).
//! The unflagged 0..=7 range holds basic ANSI colours, and 90..=97 the
//! bright-ANSI variants.
//!
//! Here are the encoding, colours by name and number (colour_fromstring,
//! colour_tostring, the X11 names of colour_byname), the theme colours
//! with the options that set them and the colours they stand for on a
//! plain terminal, the colours a client maps them to ([`ThemeColours`])
//! and the conversions between RGB, 256 and 16 colours. Palettes and the
//! escape sequences for a terminal stay in tmux-rs's colour.rs.

use std::borrow::Cow;
use std::fmt;

use tmux_compat::strtonum_;

/// High-bit tag: this colour is an 8-bit 256-palette index (low byte).
pub const COLOUR_FLAG_256: i32 = 0x01000000;

/// High-bit tag: this colour is an RGB triplet packed in the low 24 bits
/// as `(r << 16) | (g << 8) | b`.
pub const COLOUR_FLAG_RGB: i32 = 0x02000000;

/// High-bit tag: this colour is a theme colour, one of
/// [`COLOUR_THEME_COUNT`] slots in the low byte (3.8). A client maps it
/// to a real colour when it is drawn, from the `theme` option and the
/// `dark-theme-*` or `light-theme-*` option of its slot.
pub const COLOUR_FLAG_THEME: i32 = 0x04000000;

/// How many theme colours there are.
pub const COLOUR_THEME_COUNT: usize = 10;

/// A theme colour slot: its name, its options for a dark and a light
/// theme and the ANSI colour it is on a plain terminal
/// (`colour_theme_table`).
pub struct ThemeSlot {
    /// The name in styles and options (themeblack and so on).
    pub name: &'static str,
    /// The server option that sets it in a dark theme.
    pub dark_option: &'static str,
    /// The server option that sets it in a light theme.
    pub light_option: &'static str,
    /// The ANSI colour it stands for with `theme` set to terminal, and
    /// where no client maps it.
    pub terminal_colour: i32,
}

/// The theme colours, by slot (3.8's `colour_theme_table`).
pub const COLOUR_THEME_TABLE: [ThemeSlot; COLOUR_THEME_COUNT] = [
    ThemeSlot {
        name: "themeblack",
        dark_option: "dark-theme-black",
        light_option: "light-theme-black",
        terminal_colour: 0,
    },
    ThemeSlot {
        name: "themewhite",
        dark_option: "dark-theme-white",
        light_option: "light-theme-white",
        terminal_colour: 7,
    },
    ThemeSlot {
        name: "themelightgrey",
        dark_option: "dark-theme-light-grey",
        light_option: "light-theme-light-grey",
        terminal_colour: 7,
    },
    ThemeSlot {
        name: "themedarkgrey",
        dark_option: "dark-theme-dark-grey",
        light_option: "light-theme-dark-grey",
        terminal_colour: 0,
    },
    ThemeSlot {
        name: "themegreen",
        dark_option: "dark-theme-green",
        light_option: "light-theme-green",
        terminal_colour: 2,
    },
    ThemeSlot {
        name: "themeyellow",
        dark_option: "dark-theme-yellow",
        light_option: "light-theme-yellow",
        terminal_colour: 3,
    },
    ThemeSlot {
        name: "themered",
        dark_option: "dark-theme-red",
        light_option: "light-theme-red",
        terminal_colour: 1,
    },
    ThemeSlot {
        name: "themeblue",
        dark_option: "dark-theme-blue",
        light_option: "light-theme-blue",
        terminal_colour: 4,
    },
    ThemeSlot {
        name: "themecyan",
        dark_option: "dark-theme-cyan",
        light_option: "light-theme-cyan",
        terminal_colour: 6,
    },
    ThemeSlot {
        name: "thememagenta",
        dark_option: "dark-theme-magenta",
        light_option: "light-theme-magenta",
        terminal_colour: 5,
    },
];

/// The theme colour of slot `n` (`n | COLOUR_FLAG_THEME`).
pub const fn colour_theme(n: usize) -> i32 {
    Colour::theme(n).raw()
}

/// The ANSI colour slot `n` stands for on a plain terminal, 8 (the
/// default) for a slot that does not exist
/// (`colour_theme_terminal_colour`).
pub fn colour_theme_terminal_colour(n: usize) -> i32 {
    COLOUR_THEME_TABLE
        .get(n)
        .map_or(8, |slot| slot.terminal_colour)
}

/// The colours a client draws the theme colours in, by slot
/// (`client.theme_colours` in 3.8). 8, the default colour, until they
/// are worked out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeColours(pub [i32; COLOUR_THEME_COUNT]);

impl Default for ThemeColours {
    fn default() -> Self {
        Self([8; COLOUR_THEME_COUNT])
    }
}

impl ThemeColours {
    /// The colours of `theme` set to terminal: each slot's ANSI colour.
    pub fn terminal() -> Self {
        Self(std::array::from_fn(colour_theme_terminal_colour))
    }

    /// `colour` as it is drawn (`tty_map_theme_colour`): a theme colour
    /// becomes its slot's colour, or the default when the slot does not
    /// exist or has none. Other colours stay as they are.
    pub fn map(&self, colour: Colour) -> Colour {
        if !colour.is_theme() {
            return colour;
        }
        match self.0.get(usize::from(colour.index())) {
            Some(&m) if m != -1 && m & COLOUR_FLAG_THEME == 0 => Colour(m),
            _ => Colour::DEFAULT,
        }
    }
}

/// A colour as tmux encodes it: 0 to 7 and 90 to 97 the ANSI colours,
/// 8 the default and 9 the terminal's, an index of the 256 colour
/// palette with [`COLOUR_FLAG_256`], an RGB triplet with
/// [`COLOUR_FLAG_RGB`] or a theme slot with [`COLOUR_FLAG_THEME`]. -1,
/// [`Colour::NONE`], is no colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Colour(i32);

impl Colour {
    /// No colour (-1).
    pub const NONE: Self = Self(-1);
    /// The default colour (8).
    pub const DEFAULT: Self = Self(8);
    /// The terminal's own default colour (9).
    pub const TERMINAL: Self = Self(9);

    /// The colour encoded as `c`.
    pub const fn from_raw(c: i32) -> Self {
        Self(c)
    }

    /// The encoding of the colour.
    pub const fn raw(self) -> i32 {
        self.0
    }

    /// Entry `n` of the 256 colour palette.
    pub const fn palette(n: u8) -> Self {
        Self(n as i32 | COLOUR_FLAG_256)
    }

    /// An RGB colour.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self(((r as i32) << 16) | ((g as i32) << 8) | (b as i32) | COLOUR_FLAG_RGB)
    }

    /// The theme colour of slot `n`.
    pub const fn theme(n: usize) -> Self {
        Self(n as i32 | COLOUR_FLAG_THEME)
    }

    /// Whether this is no colour.
    pub const fn is_none(self) -> bool {
        self.0 == -1
    }

    /// Whether this is the default (8) or the terminal's colour (9),
    /// which draw as the terminal's default (`COLOUR_DEFAULT`).
    pub const fn is_default(self) -> bool {
        self.0 == 8 || self.0 == 9
    }

    /// Whether this is an entry of the 256 colour palette.
    pub const fn is_256(self) -> bool {
        self.0 & COLOUR_FLAG_256 != 0
    }

    /// Whether this is an RGB colour.
    pub const fn is_rgb(self) -> bool {
        self.0 & COLOUR_FLAG_RGB != 0
    }

    /// Whether this is a theme colour.
    pub const fn is_theme(self) -> bool {
        self.0 & COLOUR_FLAG_THEME != 0
    }

    /// Whether this is one of the bright ANSI colours, 90 to 97.
    pub const fn is_bright(self) -> bool {
        self.0 >= 90 && self.0 <= 97
    }

    /// The low byte: the palette entry or theme slot.
    pub const fn index(self) -> u8 {
        (self.0 & 0xff) as u8
    }

    /// The red, green and blue of an RGB colour. Does not check that it
    /// is one.
    pub const fn split_rgb(self) -> (u8, u8, u8) {
        (
            ((self.0 >> 16) & 0xff) as u8,
            ((self.0 >> 8) & 0xff) as u8,
            (self.0 & 0xff) as u8,
        )
    }

    /// The entry of the 256 colour palette nearest an RGB colour
    /// (`colour_find_rgb`).
    pub fn nearest_256(r: u8, g: u8, b: u8) -> Self {
        Self(find_rgb(r, g, b))
    }

    /// The RGB of the palette entry in the low byte
    /// (`colour_256toRGB`).
    pub fn palette_rgb(self) -> Self {
        Self(palette_rgb(self.index()) | COLOUR_FLAG_RGB)
    }

    /// The 16 colour (0 to 15) nearest the palette entry in the low
    /// byte (`colour_256to16`).
    pub fn to_16(self) -> u8 {
        palette_to_16(self.index())
    }

    /// The colour as RGB (`colour_force_rgb`): [`Colour::NONE`] for one
    /// that has no RGB, the default and theme colours.
    pub fn force_rgb(self) -> Self {
        if self.is_rgb() {
            self
        } else if self.is_256() || (0..=7).contains(&self.0) {
            self.palette_rgb()
        } else if (90..=97).contains(&self.0) {
            Self(8 + self.0 - 90).palette_rgb()
        } else {
            Self::NONE
        }
    }

    /// The colour darkened by `dim` percent (`colour_dim`): a default or
    /// theme colour stays as it is, and 100 or more is black.
    /// [`Colour::NONE`] for a colour that has no RGB.
    pub fn dim(self, dim: u32) -> Self {
        if dim == 0 || self.is_default() || self.is_theme() {
            return self;
        }
        if dim >= 100 {
            return Self::rgb(0, 0, 0);
        }
        let c = self.force_rgb();
        if c.is_none() {
            return Self::NONE;
        }
        let (r, g, b) = c.split_rgb();
        let scale = |v: u8| (u32::from(v) * (100 - dim) / 100) as u8;
        Self::rgb(scale(r), scale(g), scale(b))
    }

    /// The colour's name in styles and options (`colour_tostring`).
    pub fn name(self) -> Cow<'static, str> {
        let c = self.0;
        if self.is_none() {
            return Cow::Borrowed("none");
        }
        if self.is_theme() {
            return Cow::Borrowed(
                COLOUR_THEME_TABLE
                    .get(usize::from(self.index()))
                    .map_or("invalid", |slot| slot.name),
            );
        }
        if self.is_rgb() {
            let (r, g, b) = self.split_rgb();
            return Cow::Owned(format!("#{r:02x}{g:02x}{b:02x}"));
        }
        if self.is_256() {
            return Cow::Owned(format!("colour{}", self.index()));
        }
        Cow::Borrowed(match c {
            0 => "black",
            1 => "red",
            2 => "green",
            3 => "yellow",
            4 => "blue",
            5 => "magenta",
            6 => "cyan",
            7 => "white",
            8 => "default",
            9 => "terminal",
            90 => "brightblack",
            91 => "brightred",
            92 => "brightgreen",
            93 => "brightyellow",
            94 => "brightblue",
            95 => "brightmagenta",
            96 => "brightcyan",
            97 => "brightwhite",
            _ => "invalid",
        })
    }

    /// The colour named `s` in a style or option (`colour_fromstring`),
    /// or None if it names none.
    pub fn parse(s: &str) -> Option<Self> {
        if s.as_bytes().first() == Some(&b'#') && s.len() == 7 && s.is_ascii() {
            let hex = |at: usize| u8::from_str_radix(&s[at..at + 2], 16).ok();
            return Some(Self::rgb(hex(1)?, hex(3)?, hex(5)?));
        }

        for prefix in ["colour", "color"] {
            if s.len() > prefix.len()
                && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
            {
                let n = strtonum_(s.get(prefix.len()..)?, 0i32, 255).ok()?;
                return Some(Self::palette(n as u8));
            }
        }

        const ANSI: [(&str, i32); 18] = [
            ("default", 8),
            ("terminal", 9),
            ("black", 0),
            ("red", 1),
            ("green", 2),
            ("yellow", 3),
            ("blue", 4),
            ("magenta", 5),
            ("cyan", 6),
            ("white", 7),
            ("brightblack", 90),
            ("brightred", 91),
            ("brightgreen", 92),
            ("brightyellow", 93),
            ("brightblue", 94),
            ("brightmagenta", 95),
            ("brightcyan", 96),
            ("brightwhite", 97),
        ];

        // The numbers of the ANSI colours, as they are written.
        if let Ok(n) = s.parse::<i32>()
            && n.to_string() == s
            && ((0..=7).contains(&n) || (90..=97).contains(&n))
        {
            return Some(Self(n));
        }

        if let Some(&(_, code)) = ANSI.iter().find(|(name, _)| s.eq_ignore_ascii_case(name)) {
            return Some(Self(code));
        }

        // 3.8 looks for the theme names after default and terminal and
        // before black. No name is in both lists, so the order is the same.
        if let Some(n) = COLOUR_THEME_TABLE
            .iter()
            .position(|slot| s.eq_ignore_ascii_case(slot.name))
        {
            return Some(Self::theme(n));
        }

        by_name(s)
    }

    /// An X11 colour name, or greyN or grayN with N a percentage, as RGB
    /// (`colour_byname`).
    pub fn by_name(name: &str) -> Option<Self> {
        by_name(name)
    }
}

impl From<Colour> for i32 {
    fn from(c: Colour) -> i32 {
        c.0
    }
}

impl fmt::Display for Colour {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name())
    }
}

/// Return `true` if `c` represents the terminal's *default* foreground or
/// background colour (ANSI "default-fg" 9 / "default-bg" 9, or the tmux
/// internal sentinel 8 for "no colour change"). Used by renderers to
/// decide whether an SGR reset is needed.
#[expect(non_snake_case)]
#[inline]
pub fn COLOUR_DEFAULT(c: i32) -> bool {
    Colour(c).is_default()
}

/// Extract the (r, g, b) bytes from a packed RGB colour. Does **not**
/// check the `COLOUR_FLAG_RGB` tag. Callers that don't know the colour
/// form must check first.
#[inline]
pub fn colour_split_rgb(c: i32) -> (u8, u8, u8) {
    Colour(c).split_rgb()
}

/// Pack an RGB triplet into the `i32` colour encoding and set the
/// `COLOUR_FLAG_RGB` tag. Inverse of [`colour_split_rgb`].
#[inline]
pub fn colour_join_rgb(r: u8, g: u8, b: u8) -> i32 {
    Colour::rgb(r, g, b).raw()
}

fn colour_dist_sq(r1: i32, g1: i32, b1: i32, r2: i32, g2: i32, b2: i32) -> i32 {
    (r1 - r2) * (r1 - r2) + (g1 - g2) * (g1 - g2) + (b1 - b2) * (b1 - b2)
}

fn colour_to_6cube(v: i32) -> i32 {
    if v < 48 {
        0
    } else if v < 114 {
        1
    } else {
        (v - 35) / 40
    }
}

/// Convert an RGB triplet to the xterm(1) 256 colour palette.
///
/// xterm provides a 6x6x6 colour cube (16 - 231) and 24 greys (232 - 255). We
/// map our RGB colour to the closest in the cube, also work out the closest
/// grey, and use the nearest of the two.
///
/// Note that the xterm has much lower resolution for darker colours (they are
/// not evenly spread out), so our 6 levels are not evenly spread: 0x0, 0x5f
/// (95), 0x87 (135), 0xaf (175), 0xd7 (215) and 0xff (255). Greys are more
/// evenly spread (8, 18, 28 ... 238).
pub fn colour_find_rgb(r: u8, g: u8, b: u8) -> i32 {
    Colour::nearest_256(r, g, b).raw()
}

fn find_rgb(r: u8, g: u8, b: u8) -> i32 {
    // convert to i32 to better match c's integer promotion rules
    let r = r as i32;
    let g = g as i32;
    let b = b as i32;

    const Q2C: [i32; 6] = [0x00, 0x5f, 0x87, 0xaf, 0xd7, 0xff];

    // Map RGB to 6x6x6 cube.
    let qr = colour_to_6cube(r);
    let qg = colour_to_6cube(g);
    let qb = colour_to_6cube(b);
    let cr = Q2C[qr as usize];
    let cg = Q2C[qg as usize];
    let cb = Q2C[qb as usize];

    // If we have hit the colour exactly, return early.
    if cr == r && cg == g && cb == b {
        return (16 + (36 * qr) + (6 * qg) + qb) | COLOUR_FLAG_256;
    }

    // Work out the closest grey (average of RGB).
    let grey_avg = (r + g + b) / 3;
    let grey_idx = if grey_avg > 238 {
        23
    } else {
        (grey_avg - 3) / 10
    };
    let grey = 8 + (10 * grey_idx);

    // Is grey or 6x6x6 colour closest?
    let d = colour_dist_sq(cr, cg, cb, r, g, b);
    let idx = if colour_dist_sq(grey, grey, grey, r, g, b) < d {
        232 + grey_idx
    } else {
        16 + (36 * qr) + (6 * qg) + qb
    };

    idx | COLOUR_FLAG_256
}

/// Colour `c` darkened by `dim` percent (`colour_dim`): a default or
/// theme colour stays as it is, and 100 or more is black. -1 for a
/// colour that has no RGB.
pub fn colour_dim(c: i32, dim: u32) -> i32 {
    Colour(c).dim(dim).raw()
}

/// Force colour to RGB if not already.
pub fn colour_force_rgb(c: i32) -> i32 {
    Colour(c).force_rgb().raw()
}

/// Convert colour to a string.
pub fn colour_tostring(c: i32) -> Cow<'static, str> {
    Colour(c).name()
}

/// Convert colour from string.
pub fn colour_fromstring(s: &str) -> i32 {
    Colour::parse(s).map_or(-1, Colour::raw)
}

/// Convert 256 colour to RGB colour.
pub fn colour_256_to_rgb(c: i32) -> i32 {
    Colour(c).palette_rgb().raw()
}

/// The RGB of entry `n` of the 256 colour palette, without a flag.
fn palette_rgb(n: u8) -> i32 {
    const TABLE: [i32; 256] = [
        0x000000, 0x800000, 0x008000, 0x808000, 0x000080, 0x800080, 0x008080, 0xc0c0c0, 0x808080,
        0xff0000, 0x00ff00, 0xffff00, 0x0000ff, 0xff00ff, 0x00ffff, 0xffffff, 0x000000, 0x00005f,
        0x000087, 0x0000af, 0x0000d7, 0x0000ff, 0x005f00, 0x005f5f, 0x005f87, 0x005faf, 0x005fd7,
        0x005fff, 0x008700, 0x00875f, 0x008787, 0x0087af, 0x0087d7, 0x0087ff, 0x00af00, 0x00af5f,
        0x00af87, 0x00afaf, 0x00afd7, 0x00afff, 0x00d700, 0x00d75f, 0x00d787, 0x00d7af, 0x00d7d7,
        0x00d7ff, 0x00ff00, 0x00ff5f, 0x00ff87, 0x00ffaf, 0x00ffd7, 0x00ffff, 0x5f0000, 0x5f005f,
        0x5f0087, 0x5f00af, 0x5f00d7, 0x5f00ff, 0x5f5f00, 0x5f5f5f, 0x5f5f87, 0x5f5faf, 0x5f5fd7,
        0x5f5fff, 0x5f8700, 0x5f875f, 0x5f8787, 0x5f87af, 0x5f87d7, 0x5f87ff, 0x5faf00, 0x5faf5f,
        0x5faf87, 0x5fafaf, 0x5fafd7, 0x5fafff, 0x5fd700, 0x5fd75f, 0x5fd787, 0x5fd7af, 0x5fd7d7,
        0x5fd7ff, 0x5fff00, 0x5fff5f, 0x5fff87, 0x5fffaf, 0x5fffd7, 0x5fffff, 0x870000, 0x87005f,
        0x870087, 0x8700af, 0x8700d7, 0x8700ff, 0x875f00, 0x875f5f, 0x875f87, 0x875faf, 0x875fd7,
        0x875fff, 0x878700, 0x87875f, 0x878787, 0x8787af, 0x8787d7, 0x8787ff, 0x87af00, 0x87af5f,
        0x87af87, 0x87afaf, 0x87afd7, 0x87afff, 0x87d700, 0x87d75f, 0x87d787, 0x87d7af, 0x87d7d7,
        0x87d7ff, 0x87ff00, 0x87ff5f, 0x87ff87, 0x87ffaf, 0x87ffd7, 0x87ffff, 0xaf0000, 0xaf005f,
        0xaf0087, 0xaf00af, 0xaf00d7, 0xaf00ff, 0xaf5f00, 0xaf5f5f, 0xaf5f87, 0xaf5faf, 0xaf5fd7,
        0xaf5fff, 0xaf8700, 0xaf875f, 0xaf8787, 0xaf87af, 0xaf87d7, 0xaf87ff, 0xafaf00, 0xafaf5f,
        0xafaf87, 0xafafaf, 0xafafd7, 0xafafff, 0xafd700, 0xafd75f, 0xafd787, 0xafd7af, 0xafd7d7,
        0xafd7ff, 0xafff00, 0xafff5f, 0xafff87, 0xafffaf, 0xafffd7, 0xafffff, 0xd70000, 0xd7005f,
        0xd70087, 0xd700af, 0xd700d7, 0xd700ff, 0xd75f00, 0xd75f5f, 0xd75f87, 0xd75faf, 0xd75fd7,
        0xd75fff, 0xd78700, 0xd7875f, 0xd78787, 0xd787af, 0xd787d7, 0xd787ff, 0xd7af00, 0xd7af5f,
        0xd7af87, 0xd7afaf, 0xd7afd7, 0xd7afff, 0xd7d700, 0xd7d75f, 0xd7d787, 0xd7d7af, 0xd7d7d7,
        0xd7d7ff, 0xd7ff00, 0xd7ff5f, 0xd7ff87, 0xd7ffaf, 0xd7ffd7, 0xd7ffff, 0xff0000, 0xff005f,
        0xff0087, 0xff00af, 0xff00d7, 0xff00ff, 0xff5f00, 0xff5f5f, 0xff5f87, 0xff5faf, 0xff5fd7,
        0xff5fff, 0xff8700, 0xff875f, 0xff8787, 0xff87af, 0xff87d7, 0xff87ff, 0xffaf00, 0xffaf5f,
        0xffaf87, 0xffafaf, 0xffafd7, 0xffafff, 0xffd700, 0xffd75f, 0xffd787, 0xffd7af, 0xffd7d7,
        0xffd7ff, 0xffff00, 0xffff5f, 0xffff87, 0xffffaf, 0xffffd7, 0xffffff, 0x080808, 0x121212,
        0x1c1c1c, 0x262626, 0x303030, 0x3a3a3a, 0x444444, 0x4e4e4e, 0x585858, 0x626262, 0x6c6c6c,
        0x767676, 0x808080, 0x8a8a8a, 0x949494, 0x9e9e9e, 0xa8a8a8, 0xb2b2b2, 0xbcbcbc, 0xc6c6c6,
        0xd0d0d0, 0xdadada, 0xe4e4e4, 0xeeeeee,
    ];

    TABLE[usize::from(n)]
}

pub fn colour_256to16(c: i32) -> i32 {
    i32::from(Colour(c).to_16())
}

/// The 16 colour (0 to 15) nearest entry `n` of the 256 colour palette.
fn palette_to_16(n: u8) -> u8 {
    const TABLE: [u8; 256] = [
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 0, 4, 4, 4, 12, 12, 2, 6, 4, 4, 12,
        12, 2, 2, 6, 4, 12, 12, 2, 2, 2, 6, 12, 12, 10, 10, 10, 10, 14, 12, 10, 10, 10, 10, 10, 14,
        1, 5, 4, 4, 12, 12, 3, 8, 4, 4, 12, 12, 2, 2, 6, 4, 12, 12, 2, 2, 2, 6, 12, 12, 10, 10, 10,
        10, 14, 12, 10, 10, 10, 10, 10, 14, 1, 1, 5, 4, 12, 12, 1, 1, 5, 4, 12, 12, 3, 3, 8, 4, 12,
        12, 2, 2, 2, 6, 12, 12, 10, 10, 10, 10, 14, 12, 10, 10, 10, 10, 10, 14, 1, 1, 1, 5, 12, 12,
        1, 1, 1, 5, 12, 12, 1, 1, 1, 5, 12, 12, 3, 3, 3, 7, 12, 12, 10, 10, 10, 10, 14, 12, 10, 10,
        10, 10, 10, 14, 9, 9, 9, 9, 13, 12, 9, 9, 9, 9, 13, 12, 9, 9, 9, 9, 13, 12, 9, 9, 9, 9, 13,
        12, 11, 11, 11, 11, 7, 12, 10, 10, 10, 10, 10, 14, 9, 9, 9, 9, 9, 13, 9, 9, 9, 9, 9, 13, 9,
        9, 9, 9, 9, 13, 9, 9, 9, 9, 9, 13, 9, 9, 9, 9, 9, 13, 11, 11, 11, 11, 11, 15, 0, 0, 0, 0,
        0, 0, 8, 8, 8, 8, 8, 8, 7, 7, 7, 7, 7, 7, 15, 15, 15, 15, 15, 15,
    ];
    TABLE[usize::from(n)]
}

pub fn colour_byname(name: &str) -> i32 {
    Colour::by_name(name).map_or(-1, Colour::raw)
}

/// An X11 colour name, or greyN or grayN with N a percentage, as RGB.
fn by_name(name: &str) -> Option<Colour> {
    const COLOURS: [(&str, i32); 578] = [
        ("AliceBlue", 0xf0f8ff),
        ("AntiqueWhite", 0xfaebd7),
        ("AntiqueWhite1", 0xffefdb),
        ("AntiqueWhite2", 0xeedfcc),
        ("AntiqueWhite3", 0xcdc0b0),
        ("AntiqueWhite4", 0x8b8378),
        ("BlanchedAlmond", 0xffebcd),
        ("BlueViolet", 0x8a2be2),
        ("CadetBlue", 0x5f9ea0),
        ("CadetBlue1", 0x98f5ff),
        ("CadetBlue2", 0x8ee5ee),
        ("CadetBlue3", 0x7ac5cd),
        ("CadetBlue4", 0x53868b),
        ("CornflowerBlue", 0x6495ed),
        ("DarkBlue", 0x00008b),
        ("DarkCyan", 0x008b8b),
        ("DarkGoldenrod", 0xb8860b),
        ("DarkGoldenrod1", 0xffb90f),
        ("DarkGoldenrod2", 0xeead0e),
        ("DarkGoldenrod3", 0xcd950c),
        ("DarkGoldenrod4", 0x8b6508),
        ("DarkGray", 0xa9a9a9),
        ("DarkGreen", 0x006400),
        ("DarkGrey", 0xa9a9a9),
        ("DarkKhaki", 0xbdb76b),
        ("DarkMagenta", 0x8b008b),
        ("DarkOliveGreen", 0x556b2f),
        ("DarkOliveGreen1", 0xcaff70),
        ("DarkOliveGreen2", 0xbcee68),
        ("DarkOliveGreen3", 0xa2cd5a),
        ("DarkOliveGreen4", 0x6e8b3d),
        ("DarkOrange", 0xff8c00),
        ("DarkOrange1", 0xff7f00),
        ("DarkOrange2", 0xee7600),
        ("DarkOrange3", 0xcd6600),
        ("DarkOrange4", 0x8b4500),
        ("DarkOrchid", 0x9932cc),
        ("DarkOrchid1", 0xbf3eff),
        ("DarkOrchid2", 0xb23aee),
        ("DarkOrchid3", 0x9a32cd),
        ("DarkOrchid4", 0x68228b),
        ("DarkRed", 0x8b0000),
        ("DarkSalmon", 0xe9967a),
        ("DarkSeaGreen", 0x8fbc8f),
        ("DarkSeaGreen1", 0xc1ffc1),
        ("DarkSeaGreen2", 0xb4eeb4),
        ("DarkSeaGreen3", 0x9bcd9b),
        ("DarkSeaGreen4", 0x698b69),
        ("DarkSlateBlue", 0x483d8b),
        ("DarkSlateGray", 0x2f4f4f),
        ("DarkSlateGray1", 0x97ffff),
        ("DarkSlateGray2", 0x8deeee),
        ("DarkSlateGray3", 0x79cdcd),
        ("DarkSlateGray4", 0x528b8b),
        ("DarkSlateGrey", 0x2f4f4f),
        ("DarkTurquoise", 0x00ced1),
        ("DarkViolet", 0x9400d3),
        ("DeepPink", 0xff1493),
        ("DeepPink1", 0xff1493),
        ("DeepPink2", 0xee1289),
        ("DeepPink3", 0xcd1076),
        ("DeepPink4", 0x8b0a50),
        ("DeepSkyBlue", 0x00bfff),
        ("DeepSkyBlue1", 0x00bfff),
        ("DeepSkyBlue2", 0x00b2ee),
        ("DeepSkyBlue3", 0x009acd),
        ("DeepSkyBlue4", 0x00688b),
        ("DimGray", 0x696969),
        ("DimGrey", 0x696969),
        ("DodgerBlue", 0x1e90ff),
        ("DodgerBlue1", 0x1e90ff),
        ("DodgerBlue2", 0x1c86ee),
        ("DodgerBlue3", 0x1874cd),
        ("DodgerBlue4", 0x104e8b),
        ("FloralWhite", 0xfffaf0),
        ("ForestGreen", 0x228b22),
        ("GhostWhite", 0xf8f8ff),
        ("GreenYellow", 0xadff2f),
        ("HotPink", 0xff69b4),
        ("HotPink1", 0xff6eb4),
        ("HotPink2", 0xee6aa7),
        ("HotPink3", 0xcd6090),
        ("HotPink4", 0x8b3a62),
        ("IndianRed", 0xcd5c5c),
        ("IndianRed1", 0xff6a6a),
        ("IndianRed2", 0xee6363),
        ("IndianRed3", 0xcd5555),
        ("IndianRed4", 0x8b3a3a),
        ("LavenderBlush", 0xfff0f5),
        ("LavenderBlush1", 0xfff0f5),
        ("LavenderBlush2", 0xeee0e5),
        ("LavenderBlush3", 0xcdc1c5),
        ("LavenderBlush4", 0x8b8386),
        ("LawnGreen", 0x7cfc00),
        ("LemonChiffon", 0xfffacd),
        ("LemonChiffon1", 0xfffacd),
        ("LemonChiffon2", 0xeee9bf),
        ("LemonChiffon3", 0xcdc9a5),
        ("LemonChiffon4", 0x8b8970),
        ("LightBlue", 0xadd8e6),
        ("LightBlue1", 0xbfefff),
        ("LightBlue2", 0xb2dfee),
        ("LightBlue3", 0x9ac0cd),
        ("LightBlue4", 0x68838b),
        ("LightCoral", 0xf08080),
        ("LightCyan", 0xe0ffff),
        ("LightCyan1", 0xe0ffff),
        ("LightCyan2", 0xd1eeee),
        ("LightCyan3", 0xb4cdcd),
        ("LightCyan4", 0x7a8b8b),
        ("LightGoldenrod", 0xeedd82),
        ("LightGoldenrod1", 0xffec8b),
        ("LightGoldenrod2", 0xeedc82),
        ("LightGoldenrod3", 0xcdbe70),
        ("LightGoldenrod4", 0x8b814c),
        ("LightGoldenrodYellow", 0xfafad2),
        ("LightGray", 0xd3d3d3),
        ("LightGreen", 0x90ee90),
        ("LightGrey", 0xd3d3d3),
        ("LightPink", 0xffb6c1),
        ("LightPink1", 0xffaeb9),
        ("LightPink2", 0xeea2ad),
        ("LightPink3", 0xcd8c95),
        ("LightPink4", 0x8b5f65),
        ("LightSalmon", 0xffa07a),
        ("LightSalmon1", 0xffa07a),
        ("LightSalmon2", 0xee9572),
        ("LightSalmon3", 0xcd8162),
        ("LightSalmon4", 0x8b5742),
        ("LightSeaGreen", 0x20b2aa),
        ("LightSkyBlue", 0x87cefa),
        ("LightSkyBlue1", 0xb0e2ff),
        ("LightSkyBlue2", 0xa4d3ee),
        ("LightSkyBlue3", 0x8db6cd),
        ("LightSkyBlue4", 0x607b8b),
        ("LightSlateBlue", 0x8470ff),
        ("LightSlateGray", 0x778899),
        ("LightSlateGrey", 0x778899),
        ("LightSteelBlue", 0xb0c4de),
        ("LightSteelBlue1", 0xcae1ff),
        ("LightSteelBlue2", 0xbcd2ee),
        ("LightSteelBlue3", 0xa2b5cd),
        ("LightSteelBlue4", 0x6e7b8b),
        ("LightYellow", 0xffffe0),
        ("LightYellow1", 0xffffe0),
        ("LightYellow2", 0xeeeed1),
        ("LightYellow3", 0xcdcdb4),
        ("LightYellow4", 0x8b8b7a),
        ("LimeGreen", 0x32cd32),
        ("MediumAquamarine", 0x66cdaa),
        ("MediumBlue", 0x0000cd),
        ("MediumOrchid", 0xba55d3),
        ("MediumOrchid1", 0xe066ff),
        ("MediumOrchid2", 0xd15fee),
        ("MediumOrchid3", 0xb452cd),
        ("MediumOrchid4", 0x7a378b),
        ("MediumPurple", 0x9370db),
        ("MediumPurple1", 0xab82ff),
        ("MediumPurple2", 0x9f79ee),
        ("MediumPurple3", 0x8968cd),
        ("MediumPurple4", 0x5d478b),
        ("MediumSeaGreen", 0x3cb371),
        ("MediumSlateBlue", 0x7b68ee),
        ("MediumSpringGreen", 0x00fa9a),
        ("MediumTurquoise", 0x48d1cc),
        ("MediumVioletRed", 0xc71585),
        ("MidnightBlue", 0x191970),
        ("MintCream", 0xf5fffa),
        ("MistyRose", 0xffe4e1),
        ("MistyRose1", 0xffe4e1),
        ("MistyRose2", 0xeed5d2),
        ("MistyRose3", 0xcdb7b5),
        ("MistyRose4", 0x8b7d7b),
        ("NavajoWhite", 0xffdead),
        ("NavajoWhite1", 0xffdead),
        ("NavajoWhite2", 0xeecfa1),
        ("NavajoWhite3", 0xcdb38b),
        ("NavajoWhite4", 0x8b795e),
        ("NavyBlue", 0x000080),
        ("OldLace", 0xfdf5e6),
        ("OliveDrab", 0x6b8e23),
        ("OliveDrab1", 0xc0ff3e),
        ("OliveDrab2", 0xb3ee3a),
        ("OliveDrab3", 0x9acd32),
        ("OliveDrab4", 0x698b22),
        ("OrangeRed", 0xff4500),
        ("OrangeRed1", 0xff4500),
        ("OrangeRed2", 0xee4000),
        ("OrangeRed3", 0xcd3700),
        ("OrangeRed4", 0x8b2500),
        ("PaleGoldenrod", 0xeee8aa),
        ("PaleGreen", 0x98fb98),
        ("PaleGreen1", 0x9aff9a),
        ("PaleGreen2", 0x90ee90),
        ("PaleGreen3", 0x7ccd7c),
        ("PaleGreen4", 0x548b54),
        ("PaleTurquoise", 0xafeeee),
        ("PaleTurquoise1", 0xbbffff),
        ("PaleTurquoise2", 0xaeeeee),
        ("PaleTurquoise3", 0x96cdcd),
        ("PaleTurquoise4", 0x668b8b),
        ("PaleVioletRed", 0xdb7093),
        ("PaleVioletRed1", 0xff82ab),
        ("PaleVioletRed2", 0xee799f),
        ("PaleVioletRed3", 0xcd6889),
        ("PaleVioletRed4", 0x8b475d),
        ("PapayaWhip", 0xffefd5),
        ("PeachPuff", 0xffdab9),
        ("PeachPuff1", 0xffdab9),
        ("PeachPuff2", 0xeecbad),
        ("PeachPuff3", 0xcdaf95),
        ("PeachPuff4", 0x8b7765),
        ("PowderBlue", 0xb0e0e6),
        ("RebeccaPurple", 0x663399),
        ("RosyBrown", 0xbc8f8f),
        ("RosyBrown1", 0xffc1c1),
        ("RosyBrown2", 0xeeb4b4),
        ("RosyBrown3", 0xcd9b9b),
        ("RosyBrown4", 0x8b6969),
        ("RoyalBlue", 0x4169e1),
        ("RoyalBlue1", 0x4876ff),
        ("RoyalBlue2", 0x436eee),
        ("RoyalBlue3", 0x3a5fcd),
        ("RoyalBlue4", 0x27408b),
        ("SaddleBrown", 0x8b4513),
        ("SandyBrown", 0xf4a460),
        ("SeaGreen", 0x2e8b57),
        ("SeaGreen1", 0x54ff9f),
        ("SeaGreen2", 0x4eee94),
        ("SeaGreen3", 0x43cd80),
        ("SeaGreen4", 0x2e8b57),
        ("SkyBlue", 0x87ceeb),
        ("SkyBlue1", 0x87ceff),
        ("SkyBlue2", 0x7ec0ee),
        ("SkyBlue3", 0x6ca6cd),
        ("SkyBlue4", 0x4a708b),
        ("SlateBlue", 0x6a5acd),
        ("SlateBlue1", 0x836fff),
        ("SlateBlue2", 0x7a67ee),
        ("SlateBlue3", 0x6959cd),
        ("SlateBlue4", 0x473c8b),
        ("SlateGray", 0x708090),
        ("SlateGray1", 0xc6e2ff),
        ("SlateGray2", 0xb9d3ee),
        ("SlateGray3", 0x9fb6cd),
        ("SlateGray4", 0x6c7b8b),
        ("SlateGrey", 0x708090),
        ("SpringGreen", 0x00ff7f),
        ("SpringGreen1", 0x00ff7f),
        ("SpringGreen2", 0x00ee76),
        ("SpringGreen3", 0x00cd66),
        ("SpringGreen4", 0x008b45),
        ("SteelBlue", 0x4682b4),
        ("SteelBlue1", 0x63b8ff),
        ("SteelBlue2", 0x5cacee),
        ("SteelBlue3", 0x4f94cd),
        ("SteelBlue4", 0x36648b),
        ("VioletRed", 0xd02090),
        ("VioletRed1", 0xff3e96),
        ("VioletRed2", 0xee3a8c),
        ("VioletRed3", 0xcd3278),
        ("VioletRed4", 0x8b2252),
        ("WebGray", 0x808080),
        ("WebGreen", 0x008000),
        ("WebGrey", 0x808080),
        ("WebMaroon", 0x800000),
        ("WebPurple", 0x800080),
        ("WhiteSmoke", 0xf5f5f5),
        ("X11Gray", 0xbebebe),
        ("X11Green", 0x00ff00),
        ("X11Grey", 0xbebebe),
        ("X11Maroon", 0xb03060),
        ("X11Purple", 0xa020f0),
        ("YellowGreen", 0x9acd32),
        ("alice blue", 0xf0f8ff),
        ("antique white", 0xfaebd7),
        ("aqua", 0x00ffff),
        ("aquamarine", 0x7fffd4),
        ("aquamarine1", 0x7fffd4),
        ("aquamarine2", 0x76eec6),
        ("aquamarine3", 0x66cdaa),
        ("aquamarine4", 0x458b74),
        ("azure", 0xf0ffff),
        ("azure1", 0xf0ffff),
        ("azure2", 0xe0eeee),
        ("azure3", 0xc1cdcd),
        ("azure4", 0x838b8b),
        ("beige", 0xf5f5dc),
        ("bisque", 0xffe4c4),
        ("bisque1", 0xffe4c4),
        ("bisque2", 0xeed5b7),
        ("bisque3", 0xcdb79e),
        ("bisque4", 0x8b7d6b),
        ("black", 0x000000),
        ("blanched almond", 0xffebcd),
        ("blue violet", 0x8a2be2),
        ("blue", 0x0000ff),
        ("blue1", 0x0000ff),
        ("blue2", 0x0000ee),
        ("blue3", 0x0000cd),
        ("blue4", 0x00008b),
        ("brown", 0xa52a2a),
        ("brown1", 0xff4040),
        ("brown2", 0xee3b3b),
        ("brown3", 0xcd3333),
        ("brown4", 0x8b2323),
        ("burlywood", 0xdeb887),
        ("burlywood1", 0xffd39b),
        ("burlywood2", 0xeec591),
        ("burlywood3", 0xcdaa7d),
        ("burlywood4", 0x8b7355),
        ("cadet blue", 0x5f9ea0),
        ("chartreuse", 0x7fff00),
        ("chartreuse1", 0x7fff00),
        ("chartreuse2", 0x76ee00),
        ("chartreuse3", 0x66cd00),
        ("chartreuse4", 0x458b00),
        ("chocolate", 0xd2691e),
        ("chocolate1", 0xff7f24),
        ("chocolate2", 0xee7621),
        ("chocolate3", 0xcd661d),
        ("chocolate4", 0x8b4513),
        ("coral", 0xff7f50),
        ("coral1", 0xff7256),
        ("coral2", 0xee6a50),
        ("coral3", 0xcd5b45),
        ("coral4", 0x8b3e2f),
        ("cornflower blue", 0x6495ed),
        ("cornsilk", 0xfff8dc),
        ("cornsilk1", 0xfff8dc),
        ("cornsilk2", 0xeee8cd),
        ("cornsilk3", 0xcdc8b1),
        ("cornsilk4", 0x8b8878),
        ("crimson", 0xdc143c),
        ("cyan", 0x00ffff),
        ("cyan1", 0x00ffff),
        ("cyan2", 0x00eeee),
        ("cyan3", 0x00cdcd),
        ("cyan4", 0x008b8b),
        ("dark blue", 0x00008b),
        ("dark cyan", 0x008b8b),
        ("dark goldenrod", 0xb8860b),
        ("dark gray", 0xa9a9a9),
        ("dark green", 0x006400),
        ("dark grey", 0xa9a9a9),
        ("dark khaki", 0xbdb76b),
        ("dark magenta", 0x8b008b),
        ("dark olive green", 0x556b2f),
        ("dark orange", 0xff8c00),
        ("dark orchid", 0x9932cc),
        ("dark red", 0x8b0000),
        ("dark salmon", 0xe9967a),
        ("dark sea green", 0x8fbc8f),
        ("dark slate blue", 0x483d8b),
        ("dark slate gray", 0x2f4f4f),
        ("dark slate grey", 0x2f4f4f),
        ("dark turquoise", 0x00ced1),
        ("dark violet", 0x9400d3),
        ("deep pink", 0xff1493),
        ("deep sky blue", 0x00bfff),
        ("dim gray", 0x696969),
        ("dim grey", 0x696969),
        ("dodger blue", 0x1e90ff),
        ("firebrick", 0xb22222),
        ("firebrick1", 0xff3030),
        ("firebrick2", 0xee2c2c),
        ("firebrick3", 0xcd2626),
        ("firebrick4", 0x8b1a1a),
        ("floral white", 0xfffaf0),
        ("forest green", 0x228b22),
        ("fuchsia", 0xff00ff),
        ("gainsboro", 0xdcdcdc),
        ("ghost white", 0xf8f8ff),
        ("gold", 0xffd700),
        ("gold1", 0xffd700),
        ("gold2", 0xeec900),
        ("gold3", 0xcdad00),
        ("gold4", 0x8b7500),
        ("goldenrod", 0xdaa520),
        ("goldenrod1", 0xffc125),
        ("goldenrod2", 0xeeb422),
        ("goldenrod3", 0xcd9b1d),
        ("goldenrod4", 0x8b6914),
        ("green yellow", 0xadff2f),
        ("green", 0x00ff00),
        ("green1", 0x00ff00),
        ("green2", 0x00ee00),
        ("green3", 0x00cd00),
        ("green4", 0x008b00),
        ("honeydew", 0xf0fff0),
        ("honeydew1", 0xf0fff0),
        ("honeydew2", 0xe0eee0),
        ("honeydew3", 0xc1cdc1),
        ("honeydew4", 0x838b83),
        ("hot pink", 0xff69b4),
        ("indian red", 0xcd5c5c),
        ("indigo", 0x4b0082),
        ("ivory", 0xfffff0),
        ("ivory1", 0xfffff0),
        ("ivory2", 0xeeeee0),
        ("ivory3", 0xcdcdc1),
        ("ivory4", 0x8b8b83),
        ("khaki", 0xf0e68c),
        ("khaki1", 0xfff68f),
        ("khaki2", 0xeee685),
        ("khaki3", 0xcdc673),
        ("khaki4", 0x8b864e),
        ("lavender blush", 0xfff0f5),
        ("lavender", 0xe6e6fa),
        ("lawn green", 0x7cfc00),
        ("lemon chiffon", 0xfffacd),
        ("light blue", 0xadd8e6),
        ("light coral", 0xf08080),
        ("light cyan", 0xe0ffff),
        ("light goldenrod yellow", 0xfafad2),
        ("light goldenrod", 0xeedd82),
        ("light gray", 0xd3d3d3),
        ("light green", 0x90ee90),
        ("light grey", 0xd3d3d3),
        ("light pink", 0xffb6c1),
        ("light salmon", 0xffa07a),
        ("light sea green", 0x20b2aa),
        ("light sky blue", 0x87cefa),
        ("light slate blue", 0x8470ff),
        ("light slate gray", 0x778899),
        ("light slate grey", 0x778899),
        ("light steel blue", 0xb0c4de),
        ("light yellow", 0xffffe0),
        ("lime green", 0x32cd32),
        ("lime", 0x00ff00),
        ("linen", 0xfaf0e6),
        ("magenta", 0xff00ff),
        ("magenta1", 0xff00ff),
        ("magenta2", 0xee00ee),
        ("magenta3", 0xcd00cd),
        ("magenta4", 0x8b008b),
        ("maroon", 0xb03060),
        ("maroon1", 0xff34b3),
        ("maroon2", 0xee30a7),
        ("maroon3", 0xcd2990),
        ("maroon4", 0x8b1c62),
        ("medium aquamarine", 0x66cdaa),
        ("medium blue", 0x0000cd),
        ("medium orchid", 0xba55d3),
        ("medium purple", 0x9370db),
        ("medium sea green", 0x3cb371),
        ("medium slate blue", 0x7b68ee),
        ("medium spring green", 0x00fa9a),
        ("medium turquoise", 0x48d1cc),
        ("medium violet red", 0xc71585),
        ("midnight blue", 0x191970),
        ("mint cream", 0xf5fffa),
        ("misty rose", 0xffe4e1),
        ("moccasin", 0xffe4b5),
        ("navajo white", 0xffdead),
        ("navy blue", 0x000080),
        ("navy", 0x000080),
        ("old lace", 0xfdf5e6),
        ("olive drab", 0x6b8e23),
        ("olive", 0x808000),
        ("orange red", 0xff4500),
        ("orange", 0xffa500),
        ("orange1", 0xffa500),
        ("orange2", 0xee9a00),
        ("orange3", 0xcd8500),
        ("orange4", 0x8b5a00),
        ("orchid", 0xda70d6),
        ("orchid1", 0xff83fa),
        ("orchid2", 0xee7ae9),
        ("orchid3", 0xcd69c9),
        ("orchid4", 0x8b4789),
        ("pale goldenrod", 0xeee8aa),
        ("pale green", 0x98fb98),
        ("pale turquoise", 0xafeeee),
        ("pale violet red", 0xdb7093),
        ("papaya whip", 0xffefd5),
        ("peach puff", 0xffdab9),
        ("peru", 0xcd853f),
        ("pink", 0xffc0cb),
        ("pink1", 0xffb5c5),
        ("pink2", 0xeea9b8),
        ("pink3", 0xcd919e),
        ("pink4", 0x8b636c),
        ("plum", 0xdda0dd),
        ("plum1", 0xffbbff),
        ("plum2", 0xeeaeee),
        ("plum3", 0xcd96cd),
        ("plum4", 0x8b668b),
        ("powder blue", 0xb0e0e6),
        ("purple", 0xa020f0),
        ("purple1", 0x9b30ff),
        ("purple2", 0x912cee),
        ("purple3", 0x7d26cd),
        ("purple4", 0x551a8b),
        ("rebecca purple", 0x663399),
        ("red", 0xff0000),
        ("red1", 0xff0000),
        ("red2", 0xee0000),
        ("red3", 0xcd0000),
        ("red4", 0x8b0000),
        ("rosy brown", 0xbc8f8f),
        ("royal blue", 0x4169e1),
        ("saddle brown", 0x8b4513),
        ("salmon", 0xfa8072),
        ("salmon1", 0xff8c69),
        ("salmon2", 0xee8262),
        ("salmon3", 0xcd7054),
        ("salmon4", 0x8b4c39),
        ("sandy brown", 0xf4a460),
        ("sea green", 0x2e8b57),
        ("seashell", 0xfff5ee),
        ("seashell1", 0xfff5ee),
        ("seashell2", 0xeee5de),
        ("seashell3", 0xcdc5bf),
        ("seashell4", 0x8b8682),
        ("sienna", 0xa0522d),
        ("sienna1", 0xff8247),
        ("sienna2", 0xee7942),
        ("sienna3", 0xcd6839),
        ("sienna4", 0x8b4726),
        ("silver", 0xc0c0c0),
        ("sky blue", 0x87ceeb),
        ("slate blue", 0x6a5acd),
        ("slate gray", 0x708090),
        ("slate grey", 0x708090),
        ("snow", 0xfffafa),
        ("snow1", 0xfffafa),
        ("snow2", 0xeee9e9),
        ("snow3", 0xcdc9c9),
        ("snow4", 0x8b8989),
        ("spring green", 0x00ff7f),
        ("steel blue", 0x4682b4),
        ("tan", 0xd2b48c),
        ("tan1", 0xffa54f),
        ("tan2", 0xee9a49),
        ("tan3", 0xcd853f),
        ("tan4", 0x8b5a2b),
        ("teal", 0x008080),
        ("thistle", 0xd8bfd8),
        ("thistle1", 0xffe1ff),
        ("thistle2", 0xeed2ee),
        ("thistle3", 0xcdb5cd),
        ("thistle4", 0x8b7b8b),
        ("tomato", 0xff6347),
        ("tomato1", 0xff6347),
        ("tomato2", 0xee5c42),
        ("tomato3", 0xcd4f39),
        ("tomato4", 0x8b3626),
        ("turquoise", 0x40e0d0),
        ("turquoise1", 0x00f5ff),
        ("turquoise2", 0x00e5ee),
        ("turquoise3", 0x00c5cd),
        ("turquoise4", 0x00868b),
        ("violet red", 0xd02090),
        ("violet", 0xee82ee),
        ("web gray", 0x808080),
        ("web green", 0x008000),
        ("web grey", 0x808080),
        ("web maroon", 0x800000),
        ("web purple", 0x800080),
        ("wheat", 0xf5deb3),
        ("wheat1", 0xffe7ba),
        ("wheat2", 0xeed8ae),
        ("wheat3", 0xcdba96),
        ("wheat4", 0x8b7e66),
        ("white smoke", 0xf5f5f5),
        ("white", 0xffffff),
        ("x11 gray", 0xbebebe),
        ("x11 green", 0x00ff00),
        ("x11 grey", 0xbebebe),
        ("x11 maroon", 0xb03060),
        ("x11 purple", 0xa020f0),
        ("yellow green", 0x9acd32),
        ("yellow", 0xffff00),
        ("yellow1", 0xffff00),
        ("yellow2", 0xeeee00),
        ("yellow3", 0xcdcd00),
        ("yellow4", 0x8b8b00),
    ];

    // greyN and grayN in any case, N a percentage; computed in double
    // as C does, so gray90 is 229 (2.55 * 90 is a little under 229.5).
    // Without N it is X11's grey.
    let prefix = name.get(..4).unwrap_or("");
    if prefix.eq_ignore_ascii_case("grey") || prefix.eq_ignore_ascii_case("gray") {
        if name.len() == 4 {
            return Some(Colour(0xbebebe | COLOUR_FLAG_RGB));
        }

        let Ok(c) = strtonum_(&name[4..], 0, 100) else {
            return None;
        };
        let c = (2.55f64 * f64::from(c)).round() as i32;

        if !(0..=255).contains(&c) {
            return None;
        }

        let c = c as u8;
        return Some(Colour::rgb(c, c, c));
    }

    for (color_name, color_hex) in &COLOURS {
        if color_name.eq_ignore_ascii_case(name) {
            return Some(Colour(color_hex | COLOUR_FLAG_RGB));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_know_their_kind() {
        assert!(Colour::NONE.is_none());
        assert!(Colour::DEFAULT.is_default() && Colour::TERMINAL.is_default());
        assert!(!Colour::from_raw(7).is_default());
        assert!(Colour::palette(200).is_256() && Colour::palette(200).index() == 200);
        assert!(Colour::rgb(1, 2, 3).is_rgb());
        assert_eq!(Colour::rgb(1, 2, 3).split_rgb(), (1, 2, 3));
        assert!(Colour::theme(4).is_theme() && Colour::theme(4).index() == 4);
        assert_eq!(
            Colour::rgb(0x12, 0x34, 0x56).raw(),
            0x123456 | COLOUR_FLAG_RGB
        );
    }

    #[test]
    fn colours_parse_and_name_each_other() {
        for name in [
            "black",
            "brightwhite",
            "default",
            "terminal",
            "colour0",
            "colour255",
            "#0a0b0c",
            "themered",
            "none",
        ] {
            let c = Colour::parse(name).unwrap_or(Colour::NONE);
            assert_eq!(c.to_string(), name, "{name}");
        }
        assert_eq!(Colour::parse("Color12"), Some(Colour::palette(12)));
        assert_eq!(Colour::parse("97"), Some(Colour::from_raw(97)));
        for bad in [
            "8",
            "07",
            "+1",
            "colour256",
            "colourful",
            "#12345",
            "#12345g",
            "nosuch",
        ] {
            assert_eq!(Colour::parse(bad), None, "{bad}");
        }
        assert_eq!(
            Colour::parse("AliceBlue"),
            Some(Colour::rgb(0xf0, 0xf8, 0xff))
        );
        assert_eq!(Colour::parse("grey"), Some(Colour::rgb(0xbe, 0xbe, 0xbe)));
    }

    #[test]
    fn colours_convert() {
        assert_eq!(Colour::from_raw(1).force_rgb(), Colour::rgb(0x80, 0, 0));
        assert_eq!(Colour::from_raw(91).force_rgb(), Colour::rgb(0xff, 0, 0));
        assert_eq!(Colour::DEFAULT.force_rgb(), Colour::NONE);
        assert_eq!(Colour::palette(196).to_16(), 9);
        assert_eq!(Colour::rgb(200, 100, 50).dim(50), Colour::rgb(100, 50, 25));
        assert_eq!(Colour::theme(1).dim(50), Colour::theme(1));
        assert_eq!(Colour::nearest_256(0xff, 0, 0), Colour::palette(196));
    }

    #[test]
    fn theme_colours_have_names() {
        assert_eq!(colour_fromstring("themecyan"), 8 | COLOUR_FLAG_THEME);
        assert_eq!(colour_fromstring("ThemeBlack"), COLOUR_FLAG_THEME);
        assert_eq!(colour_tostring(colour_theme(2)), "themelightgrey");
        assert_eq!(colour_tostring(10 | COLOUR_FLAG_THEME), "invalid");
        for (n, slot) in COLOUR_THEME_TABLE.iter().enumerate() {
            assert_eq!(colour_fromstring(slot.name), colour_theme(n));
        }
        // Not a colour that has an RGB value.
        assert_eq!(colour_force_rgb(colour_theme(1)), -1);
    }

    #[test]
    fn theme_colours_map_to_their_slot() {
        let mut t = ThemeColours::default();
        let m = |t: &ThemeColours, c: i32| t.map(Colour(c)).raw();
        assert_eq!(m(&t, colour_theme(4)), 8, "not worked out yet");
        assert_eq!(m(&t, 3), 3);
        assert_eq!(
            m(&t, 0x123456 | COLOUR_FLAG_RGB),
            0x123456 | COLOUR_FLAG_RGB
        );
        t.0[4] = 42 | COLOUR_FLAG_256;
        assert_eq!(m(&t, colour_theme(4)), 42 | COLOUR_FLAG_256);
        t.0[4] = -1;
        assert_eq!(m(&t, colour_theme(4)), 8);
        t.0[4] = colour_theme(1);
        assert_eq!(
            m(&t, colour_theme(4)),
            8,
            "a theme colour never maps to another"
        );
        assert_eq!(m(&t, 12 | COLOUR_FLAG_THEME), 8, "no such slot");
        let t = ThemeColours::terminal();
        assert_eq!(t.0, [0, 7, 7, 0, 2, 3, 1, 4, 6, 5]);
        assert_eq!(colour_theme_terminal_colour(10), 8);
    }

    #[test]
    fn test_colour_to_6cube_below_48() {
        // Values below 48 should map to cube index 0
        assert_eq!(colour_to_6cube(0), 0);
        assert_eq!(colour_to_6cube(47), 0);
    }

    #[test]
    fn test_colour_to_6cube_48_to_113() {
        // Values 48..114 should map to cube index 1
        assert_eq!(colour_to_6cube(48), 1);
        assert_eq!(colour_to_6cube(113), 1);
    }

    #[test]
    fn test_colour_to_6cube_114_and_above() {
        // 114 => (114-35)/40 = 79/40 = 1  (integer division)
        assert_eq!(colour_to_6cube(114), 1);
        // 115 => (115-35)/40 = 80/40 = 2
        assert_eq!(colour_to_6cube(115), 2);
        // 155 => (155-35)/40 = 120/40 = 3
        assert_eq!(colour_to_6cube(155), 3);
        // 195 => (195-35)/40 = 160/40 = 4
        assert_eq!(colour_to_6cube(195), 4);
        // 235 => (235-35)/40 = 200/40 = 5
        assert_eq!(colour_to_6cube(235), 5);
        // 255 => (255-35)/40 = 220/40 = 5
        assert_eq!(colour_to_6cube(255), 5);
    }

    #[test]
    fn test_colour_join_rgb_known_values() {
        // Pure black
        let c = colour_join_rgb(0, 0, 0);
        assert_eq!(c & COLOUR_FLAG_RGB, COLOUR_FLAG_RGB);
        assert_eq!(c & 0x00ffffff, 0x000000);

        // Pure white
        let c = colour_join_rgb(255, 255, 255);
        assert_eq!(c & 0x00ffffff, 0xffffff);

        // Pure red
        let c = colour_join_rgb(255, 0, 0);
        assert_eq!(c & 0x00ffffff, 0xff0000);

        // Pure green
        let c = colour_join_rgb(0, 255, 0);
        assert_eq!(c & 0x00ffffff, 0x00ff00);

        // Pure blue
        let c = colour_join_rgb(0, 0, 255);
        assert_eq!(c & 0x00ffffff, 0x0000ff);
    }

    #[test]
    fn test_colour_split_rgb_known_values() {
        let c = colour_join_rgb(0xab, 0xcd, 0xef);
        let (r, g, b) = colour_split_rgb(c);
        assert_eq!(r, 0xab);
        assert_eq!(g, 0xcd);
        assert_eq!(b, 0xef);
    }

    #[test]
    fn test_colour_join_split_roundtrip() {
        for (r, g, b) in [
            (0, 0, 0),
            (255, 255, 255),
            (1, 2, 3),
            (128, 64, 32),
            (0xde, 0xad, 0xbe),
        ] {
            let c = colour_join_rgb(r, g, b);
            let (r2, g2, b2) = colour_split_rgb(c);
            assert_eq!(
                (r, g, b),
                (r2, g2, b2),
                "roundtrip failed for ({r}, {g}, {b})"
            );
        }
    }

    #[test]
    fn test_colour_find_rgb_pure_black() {
        let c = colour_find_rgb(0, 0, 0);
        assert!(c & COLOUR_FLAG_256 != 0);
        // Black is colour index 16 in the 6x6x6 cube (0,0,0)
        assert_eq!(c & 0xff, 16);
    }

    #[test]
    fn test_colour_find_rgb_pure_white() {
        let c = colour_find_rgb(255, 255, 255);
        assert!(c & COLOUR_FLAG_256 != 0);
        // White is colour index 231 in the 6x6x6 cube (5,5,5)
        assert_eq!(c & 0xff, 231);
    }

    #[test]
    fn test_colour_find_rgb_exact_cube_colour() {
        // 0x5f = 95 maps to cube index 1 for each channel
        // Index = 16 + 36*1 + 6*1 + 1 = 59
        let c = colour_find_rgb(0x5f, 0x5f, 0x5f);
        assert!(c & COLOUR_FLAG_256 != 0);
        assert_eq!(c & 0xff, 59);
    }

    #[test]
    fn test_colour_find_rgb_exact_cube_red() {
        // Pure red at 0xff => cube index (5,0,0)
        // Index = 16 + 36*5 + 0 + 0 = 196
        let c = colour_find_rgb(0xff, 0x00, 0x00);
        assert!(c & COLOUR_FLAG_256 != 0);
        assert_eq!(c & 0xff, 196);
    }

    #[test]
    fn test_colour_find_rgb_grey_region() {
        // A grey-ish color that is closer to a greyscale entry than a cube entry
        // 128,128,128 => average=128, grey_idx=(128-3)/10=12, grey=8+120=128
        // Cube: qr=qg=qb=colour_to_6cube(128)=(128-35)/40=2 => cr=cg=cb=0x87=135
        // dist_cube = 3*(135-128)^2 = 3*49 = 147
        // dist_grey = 0 (exact match at grey 128)
        // So should pick grey: 232 + 12 = 244
        let c = colour_find_rgb(128, 128, 128);
        assert!(c & COLOUR_FLAG_256 != 0);
        assert_eq!(c & 0xff, 244);
    }

    #[test]
    fn test_colour_find_rgb_returns_256_flag() {
        // All results should have the 256 flag set
        let c = colour_find_rgb(100, 200, 50);
        assert!(c & COLOUR_FLAG_256 != 0);
    }

    #[test]
    fn test_colour_tostring_none() {
        assert_eq!(colour_tostring(-1), "none");
    }

    #[test]
    fn test_colour_tostring_named_colours() {
        assert_eq!(colour_tostring(0), "black");
        assert_eq!(colour_tostring(1), "red");
        assert_eq!(colour_tostring(2), "green");
        assert_eq!(colour_tostring(3), "yellow");
        assert_eq!(colour_tostring(4), "blue");
        assert_eq!(colour_tostring(5), "magenta");
        assert_eq!(colour_tostring(6), "cyan");
        assert_eq!(colour_tostring(7), "white");
        assert_eq!(colour_tostring(8), "default");
        assert_eq!(colour_tostring(9), "terminal");
    }

    #[test]
    fn test_colour_tostring_bright_colours() {
        assert_eq!(colour_tostring(90), "brightblack");
        assert_eq!(colour_tostring(91), "brightred");
        assert_eq!(colour_tostring(97), "brightwhite");
    }

    #[test]
    fn test_colour_tostring_rgb() {
        let c = colour_join_rgb(0xff, 0x00, 0x00);
        assert_eq!(colour_tostring(c), "#ff0000");

        let c = colour_join_rgb(0x00, 0xff, 0x00);
        assert_eq!(colour_tostring(c), "#00ff00");

        let c = colour_join_rgb(0xab, 0xcd, 0xef);
        assert_eq!(colour_tostring(c), "#abcdef");
    }

    #[test]
    fn test_colour_tostring_invalid() {
        assert_eq!(colour_tostring(42), "invalid");
    }

    #[test]
    fn test_colour_fromstring_named_colours() {
        assert_eq!(colour_fromstring("red"), 1);
        assert_eq!(colour_fromstring("blue"), 4);
        assert_eq!(colour_fromstring("black"), 0);
        assert_eq!(colour_fromstring("white"), 7);
        assert_eq!(colour_fromstring("default"), 8);
        assert_eq!(colour_fromstring("terminal"), 9);
    }

    #[test]
    fn test_colour_fromstring_bright_colours() {
        assert_eq!(colour_fromstring("brightred"), 91);
        assert_eq!(colour_fromstring("brightwhite"), 97);
    }

    #[test]
    fn test_colour_fromstring_case_insensitive() {
        assert_eq!(colour_fromstring("RED"), 1);
        assert_eq!(colour_fromstring("Blue"), 4);
        assert_eq!(colour_fromstring("Default"), 8);
    }

    #[test]
    fn test_colour_fromstring_colour_number() {
        let c = colour_fromstring("colour123");
        assert_eq!(c, 123 | COLOUR_FLAG_256);

        let c = colour_fromstring("colour0");
        assert_eq!(c, COLOUR_FLAG_256);

        let c = colour_fromstring("colour255");
        assert_eq!(c, 255 | COLOUR_FLAG_256);
    }

    #[test]
    fn test_colour_fromstring_color_american_spelling() {
        let c = colour_fromstring("color123");
        assert_eq!(c, 123 | COLOUR_FLAG_256);
    }

    #[test]
    fn test_colour_fromstring_hex_rgb() {
        let c = colour_fromstring("#ff0000");
        assert_eq!(c, colour_join_rgb(0xff, 0x00, 0x00));

        let c = colour_fromstring("#abcdef");
        assert_eq!(c, colour_join_rgb(0xab, 0xcd, 0xef));
    }

    #[test]
    fn test_colour_fromstring_numeric_strings() {
        assert_eq!(colour_fromstring("0"), 0);
        assert_eq!(colour_fromstring("7"), 7);
        assert_eq!(colour_fromstring("90"), 90);
        assert_eq!(colour_fromstring("97"), 97);
    }

    #[test]
    fn test_colour_fromstring_invalid() {
        assert_eq!(colour_fromstring("invalid_color_name_xyz"), -1);
    }

    #[test]
    fn test_colour_fromstring_colour_out_of_range() {
        assert_eq!(colour_fromstring("colour256"), -1);
        assert_eq!(colour_fromstring("colour-1"), -1);
    }

    #[test]
    fn test_colour_256to16_basic_passthrough() {
        // First 16 colours should map to themselves
        for i in 0..16 {
            assert_eq!(colour_256to16(i), i, "colour {i} should map to itself");
        }
    }

    #[test]
    fn test_colour_256to16_cube_colours() {
        // Index 16 is black (0,0,0) in the cube, should map to 0
        assert_eq!(colour_256to16(16), 0);
        // Index 231 is white (5,5,5) in the cube
        // From the table: TABLE[231] = 15
        assert_eq!(colour_256to16(231), 15);
    }

    #[test]
    fn test_colour_256to16_greyscale() {
        // Index 232 (darkest grey, 0x080808) should map to 0 (black)
        assert_eq!(colour_256to16(232), 0);
        // Index 255 (lightest grey, 0xeeeeee) should map to 15 (bright white)
        assert_eq!(colour_256to16(255), 15);
    }

    #[test]
    fn test_colour_256to16_mid_range() {
        // Index 244 (medium grey) maps to 7 (white or light grey)
        assert_eq!(colour_256to16(244), 7);
    }

    #[test]
    fn test_colour_byname_known_names() {
        // Alice Blue = 0xf0f8ff
        let c = colour_byname("alice blue");
        assert_eq!(c, 0xf0f8ff | COLOUR_FLAG_RGB);

        // coral = 0xff7f50
        let c = colour_byname("coral");
        assert_eq!(c, 0xff7f50 | COLOUR_FLAG_RGB);
    }

    #[test]
    fn test_colour_byname_case_insensitive() {
        let c1 = colour_byname("AliceBlue");
        let c2 = colour_byname("aliceblue");
        assert_eq!(c1, c2);
    }

    #[test]
    fn colour_dim_darkens_by_a_percentage() {
        // Default and theme colours stay, 0 changes nothing.
        assert_eq!(colour_dim(8, 50), 8);
        assert_eq!(colour_dim(9, 50), 9);
        assert_eq!(colour_dim(colour_theme(2), 50), colour_theme(2));
        assert_eq!(colour_dim(1, 0), 1);
        // ANSI and 256 colours become RGB, scaled down and truncated.
        assert_eq!(colour_dim(1, 50), colour_join_rgb(64, 0, 0));
        assert_eq!(colour_dim(7, 50), colour_join_rgb(96, 96, 96));
        assert_eq!(
            colour_dim(colour_join_rgb(200, 100, 51), 50),
            colour_join_rgb(100, 50, 25)
        );
        // 100 and more is black.
        assert_eq!(
            colour_dim(colour_join_rgb(255, 255, 255), 100),
            colour_join_rgb(0, 0, 0)
        );
    }

    #[test]
    fn test_colour_byname_grey_scale() {
        // grey0 = 0 => 0,0,0
        let c = colour_byname("grey0");
        assert_eq!(c, colour_join_rgb(0, 0, 0));

        // grey100 = 255 => 255,255,255
        let c = colour_byname("grey100");
        assert_eq!(c, colour_join_rgb(255, 255, 255));

        // grey50 => round(2.55*50) in double, as C computes it: 2.55*50
        // is 127.49999999999999, so 127.
        let c = colour_byname("grey50");
        assert_eq!(c, colour_join_rgb(127, 127, 127));
    }

    #[test]
    fn test_colour_byname_gray_alias() {
        // "gray" should work same as "grey"
        assert_eq!(colour_byname("gray50"), colour_byname("grey50"));
    }

    #[test]
    fn test_colour_byname_unknown() {
        assert_eq!(colour_byname("nonexistent_colour"), -1);
    }

    #[test]
    fn test_colour_force_rgb_already_rgb() {
        let c = colour_join_rgb(0xaa, 0xbb, 0xcc);
        assert_eq!(colour_force_rgb(c), c);
    }

    #[test]
    fn test_colour_force_rgb_from_basic() {
        // Basic colour 1 (red) should convert to RGB
        let c = colour_force_rgb(1);
        assert!(c & COLOUR_FLAG_RGB != 0);
    }

    #[test]
    fn test_colour_force_rgb_from_256() {
        let c = colour_force_rgb(196 | COLOUR_FLAG_256);
        assert!(c & COLOUR_FLAG_RGB != 0);
    }

    #[test]
    fn test_colour_force_rgb_invalid() {
        // A value like 50 (not in 0..=7, not 90..=97, no flags) returns -1
        assert_eq!(colour_force_rgb(50), -1);
    }

    #[test]
    fn test_colour_force_rgb_bright_colours() {
        // 90..=97 should be remapped: 90 => 8, 91 => 9, etc.
        let c = colour_force_rgb(91);
        assert!(c & COLOUR_FLAG_RGB != 0);
    }

    #[test]
    fn test_roundtrip_named_colours() {
        for name in [
            "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white", "default",
        ] {
            let c = colour_fromstring(name);
            assert_eq!(colour_tostring(c), name, "round-trip failed for {name}");
        }
    }

    #[test]
    fn test_roundtrip_256_colours() {
        for i in 0..=255 {
            let s = format!("colour{i}");
            let c = colour_fromstring(&s);
            assert_eq!(colour_tostring(c), s, "round-trip failed for {s}");
        }
    }

    #[test]
    fn test_roundtrip_rgb() {
        let s = "#abcdef";
        let c = colour_fromstring(s);
        assert_eq!(colour_tostring(c), s);
    }

    /// Regression: slicing "color"/"colour" prefix at byte offset 5/6 could
    /// split a multi-byte UTF-8 character, causing a panic.
    #[test]
    fn fromstring_multibyte_no_panic() {
        // 6 bytes: NUL, ͊ (2 bytes), ']', ͊ (2 bytes). Looks like len > 5
        // but byte offset 5 falls inside the final ͊.
        let s = "\x00\u{034a}]\u{034a}";
        assert_eq!(s.len(), 6);
        assert_eq!(colour_fromstring(s), -1);

        // 7 bytes with "colour" prefix but non-ASCII suffix.
        let s = "colour\u{00e9}";
        assert_eq!(colour_fromstring(s), -1);

        let s = "color\u{00e9}";
        assert_eq!(colour_fromstring(s), -1);
    }
}
