//! The output side of a terminal (tty.c): what tmux believes about
//! the terminal and the code that changes it by writing.
//!
//! [`TtyState`] is the terminal as tmux believes it to be: its size,
//! where the cursor is, which style and modes are on, the scroll
//! region and the margins. Everything written to the terminal keeps it
//! up to date, so that the next write can send only what differs.

#![forbid(unsafe_code)]

use std::rc::Rc;

use tmux_grid::{
    GRID_ATTR_ALL_UNDERSCORE, GRID_DEFAULT_CELL, GridAttr, GridCell, GridFlag, grid_cells_equal,
};
use tmux_log::log_get_level;
use tmux_types::{
    COLOUR_DEFAULT, COLOUR_FLAG_256, COLOUR_FLAG_RGB, ThemeColours, colour_dim, colour_split_rgb,
};

use crate::colour::{ClientTheme, colour_256to16, colour_find_rgb, colour_force_rgb, colour_palette_get};
use crate::screen_::screen_mode_to_string;
use crate::tty_acs::{acs_get, acs_needed};
use crate::tty_term_::desc::Term;
use crate::screen_writer::TtyPos;
use crate::window_visible::VisibleRanges;
use crate::{
    ALL_MOUSE_MODES, CURSOR_MODES, ClientView, colour_palette, mode_flag, screen, screen_cursor_style,
    term_flags, tty_code_code,
};

/// What tmux believes about a terminal. A value of `u32::MAX` for a
/// position means that tmux does not know it and will set it outright.
///
/// The default has every field zero, as C's memset leaves a tty.
#[derive(Clone, Copy)]
pub struct TtyState {
    /// The width in columns.
    pub sx: u32,
    /// The height in rows.
    pub sy: u32,

    /// The cursor's column. Equal to `sx` after a character was written
    /// in the last column and the terminal waits to wrap.
    pub cx: u32,
    /// The cursor's row.
    pub cy: u32,
    /// The cursor's style.
    pub cstyle: screen_cursor_style,
    /// The cursor's colour, -1 for the terminal's own.
    pub ccolour: i32,

    /// The modes that are on (cursor, mouse, bracketed paste and so on).
    pub mode: mode_flag,
    /// The terminal's default foreground colour as it reported it, -1
    /// when not known.
    pub fg: i32,
    /// The terminal's default background colour, -1 when not known.
    pub bg: i32,

    /// The last row of the scroll region.
    pub rlower: u32,
    /// The first row of the scroll region.
    pub rupper: u32,

    /// The left margin.
    pub rleft: u32,
    /// The right margin.
    pub rright: u32,

    /// The style that is on at the terminal.
    pub cell: GridCell,
    /// The cell that attributes were last set for, before defaults and
    /// the palette changed its colours. Setting the same again is
    /// skipped.
    pub last_cell: GridCell,
}

impl Default for TtyState {
    fn default() -> Self {
        TtyState {
            sx: 0,
            sy: 0,
            cx: 0,
            cy: 0,
            cstyle: screen_cursor_style::SCREEN_CURSOR_DEFAULT,
            ccolour: 0,
            mode: mode_flag::empty(),
            fg: 0,
            bg: 0,
            rlower: 0,
            rupper: 0,
            rleft: 0,
            rright: 0,
            cell: GridCell::ZERO,
            last_cell: GridCell::ZERO,
        }
    }
}

/// Where a writer's bytes go, and the one thing it asks that is no
/// plain value.
pub trait TtySink {
    /// Takes bytes for the terminal (`tty_add`).
    fn write(&mut self, bytes: &[u8]);

    /// Whether the client has UTF-8, so that line drawing can be
    /// written as UTF-8. Asked only when line drawing is written or
    /// turned on or off.
    fn utf8(&self) -> bool;

    /// Whether italics are written as standout although the terminal
    /// has italics: when default-terminal is screen, whose programs
    /// expect standout there. Asked only when italics turn on.
    fn italics_as_standout(&self) -> bool;

    /// What is written from now on must reach the terminal also when
    /// it is slow and output is being dropped (`TTY_NOBLOCK`): bytes
    /// that a redraw cannot bring back, as the clipboard or a string
    /// passed through.
    fn must_arrive(&mut self);
}

/// What a terminal is told for a link.
pub struct TtyLink {
    /// The id to send, unique among tmux's links.
    pub id: Rc<[u8]>,
    /// The address.
    pub uri: Rc<[u8]>,
}

/// Resolves the link number of a cell to what a terminal is told.
pub trait TtyLinks {
    /// Link `id`, None when there is no such link.
    fn link(&self, id: u32) -> Option<TtyLink>;
}

/// What a writer knows about its client, read once before it starts.
#[derive(Clone, Copy, Debug, Default)]
pub struct TtyEnv {
    /// Output to the terminal is held back (the terminal is too slow),
    /// so the cursor is not moved.
    pub blocked: bool,
    /// The cursor must stay hidden (`TTY_NOCURSOR`).
    pub nocursor: bool,
    /// The terminal is in use (`TTY_STARTED`): tmux has set it up and
    /// not handed it back.
    pub started: bool,
    /// The colours theme colours are drawn in (3.8).
    pub theme_colours: ThemeColours,
    /// The theme the terminal reported (`client.theme`), for dimming
    /// default colours.
    pub theme: ClientTheme,
}

/// What a cell's colours and link mean where it is drawn.
#[derive(Clone, Copy)]
pub struct OutStyle<'a> {
    /// The cell whose colours stand for "default".
    pub defaults: &'a GridCell,
    /// The palette that maps colours, if there is one.
    pub palette: Option<&'a colour_palette>,
    /// The links that cells refer to, if there are any.
    pub links: Option<&'a dyn TtyLinks>,
    /// How much the colours are darkened, in percent (a pane style's
    /// `dim=`), 0 for not at all.
    pub dim: u32,
}

/// Where a client draws a terminal command (`struct tty_ctx`, less the
/// command's arguments and callbacks): the cursor, scroll region and
/// size of the screen before the change, the place of what is drawn (a
/// pane, a popup), and the part of the window that the client shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TtyCtx {
    /// The cursor, region and size before the change.
    pub pos: TtyPos,
    /// Where what is drawn is.
    pub place: DrawPlace,
    /// The part of the window the client shows. For a popup, all of
    /// the terminal.
    pub view: ClientView,
}

/// Where what a command draws is, in the window and on the client.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrawPlace {
    /// The column of what is drawn, as the client counts: in the
    /// window, or on the terminal for a popup.
    pub xoff: i32,
    /// Its row as the client counts: the row in the window plus the
    /// status lines above the window.
    pub yoff: i32,
    /// Its column in the window.
    pub rxoff: i32,
    /// Its row in the window.
    pub ryoff: i32,
}

/// The part of a stretch of a row that a client shows
/// ([`TtyCtx::clamp_line`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineClamp {
    /// How many columns are cut off at the start.
    pub i: u32,
    /// The terminal column of the first one that shows.
    pub x: u32,
    /// How many columns show.
    pub rx: u32,
    /// The terminal row.
    pub ry: u32,
}

/// The part of an area that a client shows ([`TtyCtx::clamp_area`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AreaClamp {
    /// How many columns are cut off at the start.
    pub i: u32,
    /// How many rows are cut off at the top.
    pub j: u32,
    /// The terminal column of the first one that shows.
    pub x: u32,
    /// The terminal row of the first one that shows.
    pub y: u32,
    /// How many columns show.
    pub rx: u32,
    /// How many rows show.
    pub ry: u32,
}

impl TtyCtx {
    /// Where column `px` of what is drawn is in the window, and on the
    /// client, as C's unsigned sums of a signed offset (a floating pane
    /// may start left of the window).
    fn columns(&self, px: u32) -> (u32, u32) {
        ((self.place.rxoff as u32).wrapping_add(px), (self.place.xoff as u32).wrapping_add(px))
    }

    /// Where column `px` of row `py` of what is drawn is on the client's
    /// terminal, as C's unsigned sums: wrapped when it is outside.
    pub fn on_client(&self, px: u32, py: u32) -> (u32, u32) {
        let x = (self.place.xoff as u32).wrapping_add(px).wrapping_sub(self.view.ox);
        let y = (self.place.yoff as u32).wrapping_add(py).wrapping_sub(self.view.oy);
        (x, y)
    }

    /// Whether any of the `nx` columns and `ny` rows from `px`, `py`
    /// of what is drawn is in the part of the window that the client
    /// shows (`tty_is_visible`).
    pub fn is_visible(&self, px: u32, py: u32, nx: u32, ny: u32) -> bool {
        let v = &self.view;
        let (xoff, _) = self.columns(px);
        let yoff = (self.place.ryoff as u32).wrapping_add(py);

        if !v.bigger {
            return true;
        }
        !(xoff.wrapping_add(nx) <= v.ox
            || xoff >= v.ox.wrapping_add(v.sx)
            || yoff.wrapping_add(ny) <= v.oy
            || yoff >= v.oy.wrapping_add(v.sy))
    }

    /// The columns of a stretch that show: how many are cut off at
    /// the start, the terminal column of the first that shows and how
    /// many show (the x half of `tty_clamp_line` and `tty_clamp_area`).
    /// `signed` is for `tty_clamp_line`, which compares the start with the
    /// view's as signed numbers, where `tty_clamp_area` does not.
    fn clamp_columns(&self, px: u32, nx: u32, signed: bool) -> (u32, u32, u32) {
        let v = &self.view;
        let (xoff, start) = self.columns(px);
        let left_shows = if signed { xoff as i32 >= v.ox as i32 } else { xoff >= v.ox };
        let end = xoff.wrapping_add(nx);
        let view_end = v.ox.wrapping_add(v.sx);

        let (i, x, rx) = if left_shows && end <= view_end {
            // All visible.
            (0, start.wrapping_sub(v.ox), nx)
        } else if !left_shows && end > view_end {
            // Both left and right not visible.
            (v.ox, 0, v.sx)
        } else if !left_shows {
            // Left not visible.
            let i = v.ox.wrapping_sub(start);
            (i, 0, nx.wrapping_sub(i))
        } else {
            // Right not visible.
            let x = start.wrapping_sub(v.ox);
            (0, x, v.sx.wrapping_sub(x))
        };
        assert!(rx <= nx, "tty_clamp_line: x too big, {rx} > {nx}");
        (i, x, rx)
    }

    /// The part of the `nx` columns from `px` of row `py` that the
    /// client shows, None when it shows none of them
    /// (`tty_clamp_line`).
    pub fn clamp_line(&self, px: u32, py: u32, nx: u32) -> Option<LineClamp> {
        if !self.is_visible(px, py, nx, 1) {
            return None;
        }
        let ry = (self.place.yoff as u32).wrapping_add(py).wrapping_sub(self.view.oy);
        let (i, x, rx) = self.clamp_columns(px, nx, true);
        Some(LineClamp { i, x, rx, ry })
    }

    /// The part of the area of `nx` columns and `ny` rows from `px`,
    /// `py` that the client shows, None when it shows nothing of it
    /// (`tty_clamp_area`).
    pub fn clamp_area(&self, px: u32, py: u32, nx: u32, ny: u32) -> Option<AreaClamp> {
        let v = &self.view;
        let yoff = (self.place.ryoff as u32).wrapping_add(py);

        if !self.is_visible(px, py, nx, ny) {
            return None;
        }
        let (i, x, rx) = self.clamp_columns(px, nx, false);

        // yoff is in window coordinates. place.yoff - place.ryoff is the
        // number of status lines above the window on the terminal.
        let start = (self.place.yoff as u32).wrapping_add(py);
        let status = (self.place.yoff as u32).wrapping_sub(self.place.ryoff as u32);
        let end = yoff.wrapping_add(ny);
        let view_end = v.oy.wrapping_add(v.sy);
        let (j, y, ry) = if yoff >= v.oy && end <= view_end {
            // All visible.
            (0, start.wrapping_sub(v.oy), ny)
        } else if yoff < v.oy && end > view_end {
            // Both top and bottom not visible.
            (v.oy.wrapping_sub(yoff), status, v.sy)
        } else if yoff < v.oy {
            // Top not visible.
            let j = v.oy.wrapping_sub(yoff);
            (j, status, ny.wrapping_sub(j))
        } else {
            // Bottom not visible.
            (0, start.wrapping_sub(v.oy), view_end.wrapping_sub(yoff))
        };
        assert!(ry <= ny, "tty_clamp_area: y too big, {ry} > {ny}");
        Some(AreaClamp { i, j, x, y, rx, ry })
    }

    /// Whether the scroll region is at least half of the screen, so
    /// that redrawing it line by line is not worth it
    /// (`tty_large_region`).
    pub fn large_region(&self) -> bool {
        self.pos.orlower - self.pos.orupper >= self.pos.sy / 2
    }
}

/// How a screen wants the cursor to look, for [`TtyOut::update_mode`].
#[derive(Clone, Copy)]
pub struct CursorLook {
    /// The cursor colour the program set, -1 for none.
    pub ccolour: i32,
    /// The colour from the cursor-colour option.
    pub default_ccolour: i32,
    /// The style the program set.
    pub cstyle: screen_cursor_style,
    /// The style from the cursor-style option.
    pub default_cstyle: screen_cursor_style,
    /// The modes from the cursor-style option (blinking).
    pub default_mode: mode_flag,
}

impl CursorLook {
    /// How screen `s` wants the cursor to look.
    pub fn of(s: &screen) -> Self {
        Self {
            ccolour: s.ccolour,
            default_ccolour: s.default_ccolour,
            cstyle: s.cstyle,
            default_cstyle: s.default_cstyle,
            default_mode: s.default_mode,
        }
    }
}

/// Whether clearing with background `bg` has to be done with spaces:
/// the terminal does not clear with the background colour (no bce) and
/// the background, or the default one of what is drawn, is not the
/// terminal's default (`tty_fake_bce`).
pub fn fake_bce(term: &Term, defaults: &GridCell, bg: u32) -> bool {
    if term.flag(tty_code_code::TTYC_BCE) {
        false
    } else {
        !COLOUR_DEFAULT(bg as i32) || !COLOUR_DEFAULT(defaults.bg)
    }
}

/// A writer to one terminal, made for one call: the terminal's state,
/// its description, what is known about the client and where the bytes
/// go. Every method writes what the terminal needs and keeps the state
/// in step. The methods are tty.c's functions of the same names.
pub struct TtyOut<'a, S: TtySink> {
    /// What tmux believes about the terminal.
    pub st: &'a mut TtyState,
    /// The terminal's description.
    pub term: &'a Term,
    /// What is known about the client.
    pub env: TtyEnv,
    /// Where bytes go.
    pub sink: &'a mut S,
}

impl<S: TtySink> TtyOut<'_, S> {
    /// Whether the terminal has left and right margins
    /// (`tty_use_margin`).
    pub fn use_margin(&self) -> bool {
        self.term.flags.intersects(term_flags::TERM_DECSLRM)
    }

    /// Whether line drawing goes through the terminal's alternate
    /// character set (`tty_acs_needed`).
    pub fn acs_needed(&self) -> bool {
        acs_needed(self.term, self.sink.utf8())
    }

    /// Writes bytes that do not move the cursor (`tty_puts`).
    pub fn puts(&mut self, s: &[u8]) {
        if !s.is_empty() {
            self.sink.write(s);
        }
    }

    /// Writes a capability (`tty_putcode`).
    pub fn putcode(&mut self, code: tty_code_code) {
        let s = self.term.string(code);
        if !s.is_empty() {
            self.sink.write(s);
        }
    }

    /// Writes a capability with one number, nothing for a negative one
    /// (`tty_putcode_i`).
    pub fn putcode_i(&mut self, code: tty_code_code, a: i32) {
        if a < 0 {
            return;
        }
        let s = self.term.string_i(code, a);
        self.puts(&s);
    }

    /// Writes a capability with two numbers (`tty_putcode_ii`).
    pub fn putcode_ii(&mut self, code: tty_code_code, a: i32, b: i32) {
        if a < 0 || b < 0 {
            return;
        }
        let s = self.term.string_ii(code, a, b);
        self.puts(&s);
    }

    /// Writes a capability with three numbers (`tty_putcode_iii`).
    pub fn putcode_iii(&mut self, code: tty_code_code, a: i32, b: i32, c: i32) {
        if a < 0 || b < 0 || c < 0 {
            return;
        }
        let s = self.term.string_iii(code, a, b, c);
        self.puts(&s);
    }

    /// Writes a capability with a string (`tty_putcode_s`).
    pub fn putcode_s(&mut self, code: tty_code_code, a: &[u8]) {
        let s = self.term.string_s(code, a);
        self.puts(&s);
    }

    /// Writes a capability with two strings (`tty_putcode_ss`).
    pub fn putcode_ss(&mut self, code: tty_code_code, a: &[u8], b: &[u8]) {
        let s = self.term.string_ss(code, a, b);
        self.puts(&s);
    }

    /// Writes one character at the cursor and moves the cursor with it
    /// (`tty_putc`). In the alternate character set the character is
    /// written as the terminal needs it. Nothing is written into the
    /// last cell of a terminal without auto margins, which would
    /// scroll.
    pub fn putc(&mut self, ch: u8) {
        if self.term.flags.intersects(term_flags::TERM_NOAM)
            && ch >= 0x20
            && ch != 0x7f
            && self.st.cy == self.st.sy.wrapping_sub(1)
            && self.st.cx + 1 >= self.st.sx
        {
            return;
        }

        if self.st.cell.attr.intersects(GridAttr::GRID_ATTR_CHARSET) {
            let term = self.acs_needed().then_some(self.term);
            if let Some(acs) = acs_get(term, ch) {
                self.sink.write(acs.as_bytes());
            } else {
                self.sink.write(&[ch]);
            }
        } else {
            self.sink.write(&[ch]);
        }

        if ch >= 0x20 && ch != 0x7f {
            if self.st.cx >= self.st.sx {
                self.st.cx = 1;
                if self.st.cy != self.st.rlower {
                    self.st.cy += 1;
                }

                // On !am terminals, force the cursor position to where
                // we think it should be after a line wrap - this means
                // it works on sensible terminals as well.
                if self.term.flags.intersects(term_flags::TERM_NOAM) {
                    self.putcode_ii(tty_code_code::TTYC_CUP, self.st.cy as i32, self.st.cx as i32);
                }
            } else {
                self.st.cx += 1;
            }
        }
    }

    /// Writes text that takes `width` columns and moves the cursor
    /// with it (`tty_putn`). On the last row of a terminal without auto
    /// margins the text is cut before the last cell.
    pub fn putn(&mut self, buf: &[u8], width: u32) {
        let mut len = buf.len();
        if self.term.flags.intersects(term_flags::TERM_NOAM)
            && self.st.cy == self.st.sy.wrapping_sub(1)
            && self.st.cx as usize + len >= self.st.sx as usize
        {
            // C's unsigned arithmetic, and a length that C would read
            // past the text with is the text's.
            len = (self.st.sx.wrapping_sub(self.st.cx).wrapping_sub(1) as usize).min(len);
        }

        self.sink.write(&buf[..len]);
        if self.st.cx.wrapping_add(width) > self.st.sx {
            self.st.cx = self.st.cx.wrapping_add(width).wrapping_sub(self.st.sx);
            if self.st.cx <= self.st.sx {
                self.st.cy = self.st.cy.wrapping_add(1);
            } else {
                self.st.cx = u32::MAX;
                self.st.cy = u32::MAX;
            }
        } else {
            self.st.cx += width;
        }
    }

    /// Turns italics on (`tty_set_italics`).
    fn set_italics(&mut self) {
        if self.term.has(tty_code_code::TTYC_SITM) && !self.sink.italics_as_standout() {
            self.putcode(tty_code_code::TTYC_SITM);
            return;
        }
        self.putcode(tty_code_code::TTYC_SMSO);
    }

    /// Sets the cursor's colour, -1 for the terminal's own
    /// (`tty_force_cursor_colour`).
    pub fn force_cursor_colour(&mut self, mut c: i32) {
        if c != -1 {
            c = self.env.theme_colours.map(c);
            c = colour_force_rgb(c);
        }
        if c == self.st.ccolour {
            return;
        }
        if c == -1 {
            self.putcode(tty_code_code::TTYC_CR);
        } else {
            let (r, g, b) = colour_split_rgb(c);
            let s = format!("rgb:{r:02x}/{g:02x}/{b:02x}");
            self.putcode_s(tty_code_code::TTYC_CS, s.as_bytes());
        }
        self.st.ccolour = c;
    }

    /// Makes the cursor look as `mode` and the screen ask
    /// (`tty_update_cursor`): its colour, whether it shows, its style
    /// and whether it blinks. Returns the mode with blinking as it was
    /// worked out.
    fn update_cursor(&mut self, mode: mode_flag, look: Option<&CursorLook>) -> mode_flag {
        let mut cmode = mode;

        // Set cursor colour if changed.
        if let Some(look) = look {
            let mut ccolour = look.ccolour;
            if look.ccolour == -1 {
                ccolour = look.default_ccolour;
            }
            self.force_cursor_colour(ccolour);
        }

        // If cursor is off, set as invisible.
        if !cmode.intersects(mode_flag::MODE_CURSOR) {
            if self.st.mode.intersects(mode_flag::MODE_CURSOR) {
                self.putcode(tty_code_code::TTYC_CIVIS);
            }
            return cmode;
        }

        // Check if blinking or very visible flag changed or style changed.
        let cstyle = match look {
            None => self.st.cstyle,
            Some(look) => {
                let mut cstyle = look.cstyle;
                if cstyle == screen_cursor_style::SCREEN_CURSOR_DEFAULT {
                    if !cmode.intersects(mode_flag::MODE_CURSOR_BLINKING_SET) {
                        if look.default_mode.intersects(mode_flag::MODE_CURSOR_BLINKING) {
                            cmode |= mode_flag::MODE_CURSOR_BLINKING;
                        } else {
                            cmode &= !mode_flag::MODE_CURSOR_BLINKING;
                        }
                    }
                    cstyle = look.default_cstyle;
                }
                cstyle
            }
        };

        // If nothing changed, do nothing.
        let changed = cmode ^ self.st.mode;
        if !changed.intersects(CURSOR_MODES) && cstyle == self.st.cstyle {
            return cmode;
        }

        // Set cursor style. If an explicit style has been set with DECSCUSR,
        // set it if supported, otherwise send cvvis for blinking styles.
        //
        // If no style, has been set (SCREEN_CURSOR_DEFAULT), then send cvvis
        // if either the blinking or very visible flags are set.
        self.putcode(tty_code_code::TTYC_CNORM);
        let blinking = cmode.intersects(mode_flag::MODE_CURSOR_BLINKING);
        match cstyle {
            screen_cursor_style::SCREEN_CURSOR_DEFAULT => {
                if self.st.cstyle != screen_cursor_style::SCREEN_CURSOR_DEFAULT {
                    if self.term.has(tty_code_code::TTYC_SE) {
                        self.putcode(tty_code_code::TTYC_SE);
                    } else {
                        self.putcode_i(tty_code_code::TTYC_SS, 0);
                    }
                }
                if cmode
                    .intersects(mode_flag::MODE_CURSOR_BLINKING | mode_flag::MODE_CURSOR_VERY_VISIBLE)
                {
                    self.putcode(tty_code_code::TTYC_CVVIS);
                }
            }
            screen_cursor_style::SCREEN_CURSOR_BLOCK
            | screen_cursor_style::SCREEN_CURSOR_UNDERLINE
            | screen_cursor_style::SCREEN_CURSOR_BAR => {
                // The number DECSCUSR takes for the blinking form. The
                // steady form is one more.
                let n = match cstyle {
                    screen_cursor_style::SCREEN_CURSOR_BLOCK => 1,
                    screen_cursor_style::SCREEN_CURSOR_UNDERLINE => 3,
                    _ => 5,
                };
                if self.term.has(tty_code_code::TTYC_SS) {
                    self.putcode_i(tty_code_code::TTYC_SS, if blinking { n } else { n + 1 });
                } else if blinking {
                    self.putcode(tty_code_code::TTYC_CVVIS);
                }
            }
        }
        self.st.cstyle = cstyle;
        cmode
    }

    /// Sets the terminal's modes to `mode` (`tty_update_mode`): the
    /// cursor with its look, and the mouse.
    pub fn update_mode(&mut self, mut mode: mode_flag, look: Option<&CursorLook>) {
        if self.env.nocursor {
            mode &= !mode_flag::MODE_CURSOR;
        }

        if self
            .update_cursor(mode, look)
            .intersects(mode_flag::MODE_CURSOR_BLINKING)
        {
            mode |= mode_flag::MODE_CURSOR_BLINKING;
        } else {
            mode &= !mode_flag::MODE_CURSOR_BLINKING;
        }

        let changed = mode ^ self.st.mode;
        if log_get_level() != 0 && changed.bits() != 0 {
            log_debug!("current mode {}", screen_mode_to_string(self.st.mode));
            log_debug!("setting mode {}", screen_mode_to_string(mode));
        }

        if changed.intersects(ALL_MOUSE_MODES) && self.term.has(tty_code_code::TTYC_KMOUS) {
            // If the mouse modes have changed, clear then all and apply
            // again. There are differences in how terminals track the
            // various bits.
            self.puts(b"\x1b[?1006l\x1b[?1000l\x1b[?1002l\x1b[?1003l");
            if mode.intersects(ALL_MOUSE_MODES) {
                self.puts(b"\x1b[?1006h");
            }
            if mode.intersects(mode_flag::MODE_MOUSE_ALL) {
                self.puts(b"\x1b[?1000h\x1b[?1002h\x1b[?1003h");
            } else if mode.intersects(mode_flag::MODE_MOUSE_BUTTON) {
                self.puts(b"\x1b[?1000h\x1b[?1002h");
            } else if mode.intersects(mode_flag::MODE_MOUSE_STANDARD) {
                self.puts(b"\x1b[?1000h");
            }
        }
        self.st.mode = mode;
    }

    /// Writes capability `code` with the count `n`, or `code1` (the
    /// form for one) `n` times when the terminal lacks `code`
    /// (`tty_emulate_repeat`).
    pub fn emulate_repeat(&mut self, code: tty_code_code, code1: tty_code_code, n: u32) {
        if self.term.has(code) {
            self.putcode_i(code, n as i32);
        } else {
            for _ in 0..n {
                self.putcode(code1);
            }
        }
    }

    /// Writes `n` spaces (`tty_repeat_space`).
    pub fn repeat_space(&mut self, mut n: u32) {
        const SPACES: [u8; 500] = [b' '; 500];

        while n > SPACES.len() as u32 {
            self.putn(&SPACES, SPACES.len() as u32);
            n -= SPACES.len() as u32;
        }
        if n != 0 {
            self.putn(&SPACES[..n as usize], n);
        }
    }

    /// See [`fake_bce`].
    pub fn fake_bce(&self, defaults: &GridCell, bg: u32) -> bool {
        fake_bce(self.term, defaults, bg)
    }

    /// Clears `nx` columns from `px` of row `py` (`tty_clear_line`).
    /// The style for clearing must be set. `visible` is None when
    /// nothing lies over the terminal: then an escape sequence is
    /// used where the terminal has one that clears with the
    /// background. With an overlay it has the parts of the columns
    /// that show, and only those are written, as spaces.
    pub fn clear_line(
        &mut self,
        defaults: &GridCell,
        py: u32,
        px: u32,
        nx: u32,
        bg: u32,
        visible: Option<&VisibleRanges>,
    ) {
        // Nothing to clear.
        if nx == 0 {
            return;
        }

        let Some(visible) = visible else {
            // If genuine BCE is available, can try escape sequences.
            if !self.fake_bce(defaults, bg) {
                // Off the end of the line, use EL if available.
                if px + nx >= self.st.sx && self.term.has(tty_code_code::TTYC_EL) {
                    self.cursor(px, py);
                    self.putcode(tty_code_code::TTYC_EL);
                    return;
                }

                // At the start of the line. Use EL1.
                if px == 0 && self.term.has(tty_code_code::TTYC_EL1) {
                    self.cursor(px + nx - 1, py);
                    self.putcode(tty_code_code::TTYC_EL1);
                    return;
                }

                // Section of line. Use ECH if possible.
                if self.term.has(tty_code_code::TTYC_ECH) {
                    self.cursor(px, py);
                    self.putcode_i(tty_code_code::TTYC_ECH, nx as i32);
                    return;
                }
            }

            // Couldn't use an escape sequence, use spaces.
            self.cursor(px, py);
            self.repeat_space(nx);
            return;
        };

        // Clear only the visible bit if there is an overlay.
        for ri in visible.iter() {
            self.cursor(ri.px, py);
            self.repeat_space(ri.nx);
        }
    }

    /// Clears `nx` columns at `px`, `py` while a line is drawn
    /// (`tty_draw_line_clear` of tty-draw.c): with an escape sequence
    /// where the terminal clears with the background colour, nothing
    /// lies over it (`overlay`) and the stretch is ten columns or
    /// more, otherwise with spaces. With `wrapped` the cursor already
    /// waits at the start of the line. The style must be set.
    #[expect(clippy::too_many_arguments, reason = "the arguments of the C function")]
    pub fn line_clear(
        &mut self,
        px: u32,
        py: u32,
        nx: u32,
        defaults: &GridCell,
        bg: u32,
        wrapped: bool,
        overlay: bool,
    ) {
        // Nothing to clear.
        if nx == 0 {
            return;
        }

        // If genuine BCE is available, can try escape sequences.
        if !overlay && !wrapped && nx >= 10 && !self.fake_bce(defaults, bg) {
            // Off the end of the line, use EL if available.
            if px + nx >= self.st.sx && self.term.has(tty_code_code::TTYC_EL) {
                self.cursor(px, py);
                self.putcode(tty_code_code::TTYC_EL);
                return;
            }

            // At the start of the line. Use EL1.
            if px == 0 && self.term.has(tty_code_code::TTYC_EL1) {
                self.cursor(px + nx - 1, py);
                self.putcode(tty_code_code::TTYC_EL1);
                return;
            }

            // Section of line. Use ECH if possible.
            if self.term.has(tty_code_code::TTYC_ECH) {
                self.cursor(px, py);
                self.putcode_i(tty_code_code::TTYC_ECH, nx as i32);
                return;
            }
        }

        // Couldn't use an escape sequence, use spaces.
        if px != 0 || !wrapped {
            self.cursor(px, py);
        }
        match nx {
            1 => self.putc(b' '),
            2 => self.putn(b"  ", 2),
            _ => self.repeat_space(nx),
        }
    }

    /// Clears `nx` columns from `px` in `ny` rows from `py`, with
    /// nothing lying over the terminal (`tty_clear_area` without an
    /// overlay). The style for clearing must be set.
    pub fn clear_area(&mut self, defaults: &GridCell, py: u32, ny: u32, px: u32, nx: u32, bg: u32) {
        // Nothing to clear.
        if nx == 0 || ny == 0 {
            return;
        }

        // If genuine BCE is available, can try escape sequences.
        if !self.fake_bce(defaults, bg) {
            // Use ED if clearing off the bottom of the terminal.
            if px == 0
                && px + nx >= self.st.sx
                && py + ny >= self.st.sy
                && self.term.has(tty_code_code::TTYC_ED)
            {
                self.cursor(0, py);
                self.putcode(tty_code_code::TTYC_ED);
                return;
            }

            // On VT420 compatible terminals we can use DECFRA if the
            // background colour isn't default (because it doesn't work
            // after SGR 0).
            if self.term.flags.intersects(term_flags::TERM_DECFRA) && !COLOUR_DEFAULT(bg as i32) {
                let s = format!("\x1b[32;{};{};{};{}$x", py + 1, px + 1, py + ny, px + nx);
                self.puts(s.as_bytes());
                return;
            }

            // Full lines can be scrolled away to clear them.
            if px == 0
                && px + nx >= self.st.sx
                && ny > 2
                && self.term.has(tty_code_code::TTYC_CSR)
                && self.term.has(tty_code_code::TTYC_INDN)
            {
                self.region(py, py + ny - 1);
                self.margin_off();
                self.putcode_i(tty_code_code::TTYC_INDN, ny as i32);
                return;
            }

            // If margins are supported, can just scroll the area off to
            // clear it.
            if nx > 2
                && ny > 2
                && self.term.has(tty_code_code::TTYC_CSR)
                && self.use_margin()
                && self.term.has(tty_code_code::TTYC_INDN)
            {
                self.region(py, py + ny - 1);
                self.margin(px, px + nx - 1);
                self.putcode_i(tty_code_code::TTYC_INDN, ny as i32);
                return;
            }
        }

        // Couldn't use an escape sequence, loop over the lines.
        for yy in py..(py + ny) {
            self.clear_line(defaults, yy, px, nx, bg, None);
        }
    }

    /// Turns every style off (`tty_reset`).
    pub fn reset(&mut self) {
        if !grid_cells_equal(&self.st.cell, &GRID_DEFAULT_CELL) {
            if self.st.cell.link != 0 {
                self.putcode_ss(tty_code_code::TTYC_HLS, b"", b"");
            }
            if self.st.cell.attr.intersects(GridAttr::GRID_ATTR_CHARSET) && self.acs_needed() {
                self.putcode(tty_code_code::TTYC_RMACS);
            }
            self.putcode(tty_code_code::TTYC_SGR0);
            self.st.cell = GRID_DEFAULT_CELL;
        }
        self.st.last_cell = GRID_DEFAULT_CELL;
    }

    /// Forgets what tmux believes about the terminal and, when the
    /// terminal is in use (`started`), puts it into a known state
    /// (`tty_invalidate`).
    pub fn invalidate(&mut self, started: bool) {
        self.st.forget();

        if started {
            if self.use_margin() {
                self.putcode(tty_code_code::TTYC_ENMG);
            }
            self.putcode(tty_code_code::TTYC_SGR0);

            self.st.mode = mode_flag::all();
            self.update_mode(mode_flag::MODE_CURSOR, None);

            self.cursor(0, 0);
            self.region_off();
            self.margin_off();
        } else {
            self.st.mode = mode_flag::MODE_CURSOR;
        }
    }

    /// Makes the whole terminal the scroll region (`tty_region_off`).
    pub fn region_off(&mut self) {
        self.region(0, self.st.sy.wrapping_sub(1));
    }

    /// Sets the scroll region to rows `rupper` to `rlower`
    /// (`tty_region`). Nothing on a terminal without csr.
    pub fn region(&mut self, rupper: u32, rlower: u32) {
        if self.st.rlower == rlower && self.st.rupper == rupper {
            return;
        }
        if !self.term.has(tty_code_code::TTYC_CSR) {
            return;
        }

        self.st.rupper = rupper;
        self.st.rlower = rlower;

        // Some terminals (such as PuTTY) do not correctly reset the cursor to
        // 0,0 if it is beyond the last column (they do not reset their wrap
        // flag so further output causes a line feed). As a workaround, do an
        // explicit move to 0 first.
        if self.st.cx >= self.st.sx {
            if self.st.cy == u32::MAX {
                self.cursor(0, 0);
            } else {
                self.cursor(0, self.st.cy);
            }
        }

        self.putcode_ii(tty_code_code::TTYC_CSR, self.st.rupper as i32, self.st.rlower as i32);
        self.st.cx = u32::MAX;
        self.st.cy = u32::MAX;
    }

    /// Takes the margins away (`tty_margin_off`).
    pub fn margin_off(&mut self) {
        self.margin(0, self.st.sx.wrapping_sub(1));
    }

    /// Sets the left and right margins (`tty_margin`). Nothing on a
    /// terminal without margins.
    pub fn margin(&mut self, rleft: u32, rright: u32) {
        if !self.use_margin() {
            return;
        }
        if self.st.rleft == rleft && self.st.rright == rright {
            return;
        }

        self.putcode_ii(tty_code_code::TTYC_CSR, self.st.rupper as i32, self.st.rlower as i32);

        self.st.rleft = rleft;
        self.st.rright = rright;

        if rleft == 0 && rright == self.st.sx.wrapping_sub(1) {
            self.putcode(tty_code_code::TTYC_CLMG);
        } else {
            self.putcode_ii(tty_code_code::TTYC_CMG, rleft as i32, rright as i32);
        }
        self.st.cx = u32::MAX;
        self.st.cy = u32::MAX;
    }

    /// Moves the cursor to column `cx` of row `cy` with the shortest
    /// sequence the terminal has for the move (`tty_cursor`). The ways
    /// are tried in a fixed order, which is part of what a terminal
    /// gets.
    pub fn cursor(&mut self, mut cx: u32, cy: u32) {
        if self.env.blocked {
            return;
        }

        let thisx = self.st.cx;
        let thisy = self.st.cy;
        let last = self.st.sx.wrapping_sub(1);

        // If in the automargin space, and want to be there, do not move.
        // Otherwise, force the cursor to be in range (and complain).
        if cx == thisx && cy == thisy && cx == self.st.sx {
            return;
        }
        if cx > last {
            cx = last;
        }

        // No change.
        if cx == thisx && cy == thisy {
            return;
        }

        if !self.cursor_relative(cx, cy, thisx, thisy) {
            // Absolute movement.
            self.putcode_ii(tty_code_code::TTYC_CUP, cy as i32, cx as i32);
        }
        self.st.cx = cx;
        self.st.cy = cy;
    }

    /// Tries the ways to move the cursor from `thisx`, `thisy` to
    /// `cx`, `cy` that are shorter than an absolute move, and says
    /// whether one was written.
    fn cursor_relative(&mut self, cx: u32, cy: u32, thisx: u32, thisy: u32) -> bool {
        let term = self.term;

        // Currently at the very end of the line - use absolute movement.
        if thisx > self.st.sx.wrapping_sub(1) {
            return false;
        }

        // Move to home position (0, 0).
        if cx == 0 && cy == 0 && term.has(tty_code_code::TTYC_HOME) {
            self.putcode(tty_code_code::TTYC_HOME);
            return true;
        }

        // Zero on the next line.
        if cx == 0
            && cy == thisy.wrapping_add(1)
            && thisy != self.st.rlower
            && (!self.use_margin() || self.st.rleft == 0)
        {
            self.putc(b'\r');
            self.putc(b'\n');
            return true;
        }

        // Moving column or row.
        if cy == thisy {
            // Moving column only, row staying the same.

            // To left edge.
            if cx == 0 && (!self.use_margin() || self.st.rleft == 0) {
                self.putc(b'\r');
                return true;
            }

            // One to the left.
            if cx == thisx.wrapping_sub(1) && term.has(tty_code_code::TTYC_CUB1) {
                self.putcode(tty_code_code::TTYC_CUB1);
                return true;
            }

            // One to the right.
            if cx == thisx + 1 && term.has(tty_code_code::TTYC_CUF1) {
                self.putcode(tty_code_code::TTYC_CUF1);
                return true;
            }

            // Calculate difference.
            let change: i32 = thisx as i32 - cx as i32; /* +ve left, -ve right */

            // Use HPA if change is larger than absolute, otherwise move
            // the cursor with CUB/CUF.
            if change.unsigned_abs() > cx && term.has(tty_code_code::TTYC_HPA) {
                self.putcode_i(tty_code_code::TTYC_HPA, cx as i32);
                return true;
            } else if change > 0 && term.has(tty_code_code::TTYC_CUB) && !self.use_margin() {
                if change == 2 && term.has(tty_code_code::TTYC_CUB1) {
                    self.putcode(tty_code_code::TTYC_CUB1);
                    self.putcode(tty_code_code::TTYC_CUB1);
                    return true;
                }
                self.putcode_i(tty_code_code::TTYC_CUB, change);
                return true;
            } else if change < 0 && term.has(tty_code_code::TTYC_CUF) && !self.use_margin() {
                self.putcode_i(tty_code_code::TTYC_CUF, -change);
                return true;
            }
        } else if cx == thisx {
            // Moving row only, column staying the same.

            // One above.
            if thisy != self.st.rupper
                && cy.wrapping_add(1) == thisy
                && term.has(tty_code_code::TTYC_CUU1)
            {
                self.putcode(tty_code_code::TTYC_CUU1);
                return true;
            }

            // One below.
            if thisy != self.st.rlower
                && cy == thisy.wrapping_add(1)
                && term.has(tty_code_code::TTYC_CUD1)
            {
                self.putcode(tty_code_code::TTYC_CUD1);
                return true;
            }

            // Calculate difference.
            let change: i32 = (thisy as i32).wrapping_sub(cy as i32); /* +ve up, -ve down */

            // Try to use VPA if change is larger than absolute or if this
            // change would cross the scroll region, otherwise use CUU/CUD.
            if change.unsigned_abs() > cy
                || (change < 0 && (cy as i32).wrapping_sub(change) > self.st.rlower as i32)
                || (change > 0 && (cy as i32).wrapping_sub(change) < self.st.rupper as i32)
            {
                if term.has(tty_code_code::TTYC_VPA) {
                    self.putcode_i(tty_code_code::TTYC_VPA, cy as i32);
                    return true;
                }
            } else if change > 0 && term.has(tty_code_code::TTYC_CUU) {
                self.putcode_i(tty_code_code::TTYC_CUU, change);
                return true;
            } else if change < 0 && term.has(tty_code_code::TTYC_CUD) {
                self.putcode_i(tty_code_code::TTYC_CUD, -change);
                return true;
            }
        }
        false
    }

    /// Whether the pane is as wide as the terminal and starts at its
    /// left edge (`tty_full_width`).
    pub fn full_width(&self, at: &TtyCtx) -> bool {
        at.place.xoff == 0 && at.pos.sx >= self.st.sx
    }

    /// Moves the cursor to column `cx` of row `cy` of a pane
    /// (`tty_cursor_pane`).
    pub fn cursor_pane(&mut self, at: &TtyCtx, cx: u32, cy: u32) {
        let (x, y) = at.on_client(cx, cy);
        self.cursor(x, y);
    }

    /// Moves the cursor to a place in a pane, unless the text to come
    /// continues a wrapped line (`wrapped`) and the terminal will wrap there by
    /// itself (`tty_cursor_pane_unless_wrap`): the cursor waits past
    /// the last column of the row above, in a pane as wide as the
    /// terminal, and the terminal has auto margins.
    pub fn cursor_pane_unless_wrap(&mut self, at: &TtyCtx, cx: u32, cy: u32, wrapped: bool) {
        if !wrapped
            || !self.full_width(at)
            || self.term.flags.intersects(term_flags::TERM_NOAM)
            || (at.place.xoff as u32).wrapping_add(cx) != 0
            || (at.place.yoff as u32).wrapping_add(cy) != self.st.cy.wrapping_add(1)
            || self.st.cx < self.st.sx
            || self.st.cy == self.st.rlower
        {
            self.cursor_pane(at, cx, cy);
        }
    }

    /// Sets the scroll region to rows of a pane (`tty_region_pane`).
    pub fn region_pane(&mut self, at: &TtyCtx, rupper: u32, rlower: u32) {
        let top = (at.place.yoff as u32).wrapping_sub(at.view.oy);
        self.region(top.wrapping_add(rupper), top.wrapping_add(rlower));
    }

    /// Sets the margins to a pane's columns, kept inside the part of the
    /// window the client shows (`tty_margin_pane`).
    pub fn margin_pane(&mut self, at: &TtyCtx) {
        let left = at.place.xoff.wrapping_sub(at.view.ox as i32);
        let right = left.wrapping_add(at.pos.sx as i32).wrapping_sub(1);
        let inside = |v: i32| v.clamp(0, at.view.sx as i32) as u32;
        self.margin(inside(left), inside(right));
    }

    /// Tells the terminal the link of cell `gc` when it differs from
    /// the one that is on (`tty_hyperlink`).
    fn hyperlink(&mut self, gc: &GridCell, links: Option<&dyn TtyLinks>) {
        if gc.link == self.st.cell.link {
            return;
        }
        self.st.cell.link = gc.link;

        let Some(links) = links else {
            return;
        };

        match (gc.link != 0).then(|| links.link(gc.link)).flatten() {
            Some(link) => self.putcode_ss(tty_code_code::TTYC_HLS, &link.id, &link.uri),
            None => self.putcode_ss(tty_code_code::TTYC_HLS, b"", b""),
        }
    }

    /// The colour a default colour `c` is dimmed from
    /// (`tty_dim_default_colour`): the terminal's own colour if it said,
    /// or white on black (black on white for a light theme) if it
    /// reported its theme. Any other colour is `c`.
    fn dim_default_colour(&self, c: i32, foreground: bool) -> i32 {
        if !COLOUR_DEFAULT(c) {
            return c;
        }
        if foreground && self.st.fg != -1 {
            return self.st.fg;
        }
        if !foreground && self.st.bg != -1 {
            return self.st.bg;
        }
        match (self.env.theme, foreground) {
            (ClientTheme::Dark, true) | (ClientTheme::Light, false) => 7,
            (ClientTheme::Dark, false) | (ClientTheme::Light, true) => 0,
            (ClientTheme::Unknown, _) => c,
        }
    }

    /// Sets the style of cell `gc` (`tty_attributes`): its colours as
    /// the terminal can show them, its attributes and its link. Only
    /// what differs from the style that is on is written, with a reset
    /// first when something has to go off.
    pub fn attributes(&mut self, gc: &GridCell, style: &OutStyle<'_>) {
        // Copy cell and update default colours.
        let mut gc2 = *gc;
        if !gc.flags.intersects(GridFlag::NOPALETTE) {
            if gc2.fg == 8 {
                gc2.fg = style.defaults.fg;
            }
            if gc2.bg == 8 {
                gc2.bg = style.defaults.bg;
            }
        }
        gc2.fg = self.env.theme_colours.map(gc2.fg);
        gc2.bg = self.env.theme_colours.map(gc2.bg);
        gc2.us = self.env.theme_colours.map(gc2.us);
        if style.dim != 0 {
            gc2.fg = self.dim_default_colour(gc2.fg, true);
            gc2.bg = self.dim_default_colour(gc2.bg, false);
            let changed = colour_dim(gc2.fg, style.dim);
            if changed != -1 {
                gc2.fg = changed;
            }
            let changed = colour_dim(gc2.bg, style.dim);
            if changed != -1 {
                gc2.bg = changed;
            }
        }

        // Ignore cell if it is the same as the last one.
        let last = &self.st.last_cell;
        if gc2.attr == last.attr
            && gc2.fg == last.fg
            && gc2.bg == last.bg
            && gc2.us == last.us
            && gc2.link == last.link
        {
            return;
        }

        // If no setab, try to use the reverse attribute as a best-effort for a
        // non-default background. This is a bit of a hack but it doesn't do
        // any serious harm and makes a couple of applications happier.
        if !self.term.has(tty_code_code::TTYC_SETAB) {
            if gc2.attr.intersects(GridAttr::GRID_ATTR_REVERSE) {
                if gc2.fg != 7 && !COLOUR_DEFAULT(gc2.fg) {
                    gc2.attr &= !GridAttr::GRID_ATTR_REVERSE;
                }
            } else if gc2.bg != 0 && !COLOUR_DEFAULT(gc2.bg) {
                gc2.attr |= GridAttr::GRID_ATTR_REVERSE;
            }
        }

        // Fix up the colours if necessary.
        self.check_fg(style.palette, &mut gc2);
        self.check_bg(style.palette, &mut gc2);
        self.check_us(style.palette, &mut gc2);

        // If any bits are being cleared or the underline colour is now default,
        // reset everything.
        if self.st.cell.attr.intersects(!gc2.attr) || self.st.cell.us != gc2.us && gc2.us == 0 {
            self.reset();
        }

        // Set the colours. This may call tty_reset() (so it comes next) and
        // may add to (NOT remove) the desired attributes.
        self.colours(&gc2);

        // Filter out attribute bits already set.
        let changed = gc2.attr & !self.st.cell.attr;
        self.st.cell.attr = gc2.attr;

        // Set the attributes.
        if changed.intersects(GridAttr::GRID_ATTR_BRIGHT) {
            self.putcode(tty_code_code::TTYC_BOLD);
        }
        if changed.intersects(GridAttr::GRID_ATTR_DIM) {
            self.putcode(tty_code_code::TTYC_DIM);
        }
        if changed.intersects(GridAttr::GRID_ATTR_ITALICS) {
            self.set_italics();
        }
        if changed.intersects(GRID_ATTR_ALL_UNDERSCORE) {
            // A styled underline is not turned into a plain one on a
            // terminal without Smulx: nothing is written, which is what
            // the program would get from that terminal itself (3.8).
            if changed.intersects(GridAttr::GRID_ATTR_UNDERSCORE) {
                self.putcode(tty_code_code::TTYC_SMUL);
            } else if changed.intersects(GridAttr::GRID_ATTR_UNDERSCORE_2) {
                self.putcode_i(tty_code_code::TTYC_SMULX, 2);
            } else if changed.intersects(GridAttr::GRID_ATTR_UNDERSCORE_3) {
                self.putcode_i(tty_code_code::TTYC_SMULX, 3);
            } else if changed.intersects(GridAttr::GRID_ATTR_UNDERSCORE_4) {
                self.putcode_i(tty_code_code::TTYC_SMULX, 4);
            } else if changed.intersects(GridAttr::GRID_ATTR_UNDERSCORE_5) {
                self.putcode_i(tty_code_code::TTYC_SMULX, 5);
            }
        }
        if changed.intersects(GridAttr::GRID_ATTR_BLINK) {
            self.putcode(tty_code_code::TTYC_BLINK);
        }
        if changed.intersects(GridAttr::GRID_ATTR_REVERSE) {
            if self.term.has(tty_code_code::TTYC_REV) {
                self.putcode(tty_code_code::TTYC_REV);
            } else if self.term.has(tty_code_code::TTYC_SMSO) {
                self.putcode(tty_code_code::TTYC_SMSO);
            }
        }
        if changed.intersects(GridAttr::GRID_ATTR_HIDDEN) {
            self.putcode(tty_code_code::TTYC_INVIS);
        }
        if changed.intersects(GridAttr::GRID_ATTR_STRIKETHROUGH) {
            self.putcode(tty_code_code::TTYC_SMXX);
        }
        if changed.intersects(GridAttr::GRID_ATTR_OVERLINE) {
            self.putcode(tty_code_code::TTYC_SMOL);
        }
        if changed.intersects(GridAttr::GRID_ATTR_CHARSET) && self.acs_needed() {
            self.putcode(tty_code_code::TTYC_SMACS);
        }

        // Set hyperlink if any.
        self.hyperlink(gc, style.links);

        self.st.last_cell = gc2;
    }

    /// Sets the style for clearing with background `bg`
    /// (`tty_default_attributes`).
    pub fn default_attributes(&mut self, style: &OutStyle<'_>, bg: u32) {
        let mut gc = GRID_DEFAULT_CELL;
        gc.bg = bg as i32;
        self.attributes(&gc, style);
    }

    /// Sets the colours of `gc`, which the checks have made ones the
    /// terminal has (`tty_colours`).
    fn colours(&mut self, gc: &GridCell) {
        // No changes? Nothing is necessary.
        if gc.fg == self.st.cell.fg && gc.bg == self.st.cell.bg && gc.us == self.st.cell.us {
            return;
        }

        // Is either the default colour? This is handled specially because the
        // best solution might be to reset both colours to default, in which
        // case if only one is default need to fall onward to set the other
        // colour.
        if COLOUR_DEFAULT(gc.fg) || COLOUR_DEFAULT(gc.bg) {
            // If don't have AX, send sgr0. This resets both colours to default.
            // Otherwise, try to set the default colour only as needed.
            if !self.term.flag(tty_code_code::TTYC_AX) {
                self.reset();
            } else {
                if COLOUR_DEFAULT(gc.fg) && !COLOUR_DEFAULT(self.st.cell.fg) {
                    self.puts(b"\x1b[39m");
                    self.st.cell.fg = gc.fg;
                }
                if COLOUR_DEFAULT(gc.bg) && !COLOUR_DEFAULT(self.st.cell.bg) {
                    self.puts(b"\x1b[49m");
                    self.st.cell.bg = gc.bg;
                }
            }
        }

        // Set the foreground colour.
        if !COLOUR_DEFAULT(gc.fg) && gc.fg != self.st.cell.fg {
            self.colours_fg(gc);
        }

        // Set the background colour. This must come after the foreground as
        // tty_colours_fg() can call tty_reset().
        if !COLOUR_DEFAULT(gc.bg) && gc.bg != self.st.cell.bg {
            self.colours_bg(gc);
        }

        // Set the underscore colour.
        if gc.us != self.st.cell.us {
            self.colours_us(gc);
        }
    }

    /// How many colours the terminal has.
    fn colour_count(&self) -> u32 {
        if self.term.flags.intersects(term_flags::TERM_256COLOURS) {
            256
        } else {
            self.term.number(tty_code_code::TTYC_COLORS) as u32
        }
    }

    /// Makes the foreground of `gc` one the terminal can show
    /// (`tty_check_fg`): through the palette, from RGB to 256 colours,
    /// from 256 to 16 or 8, and a bright colour as the bold attribute
    /// where the terminal has no bright colours.
    pub fn check_fg(&self, palette: Option<&colour_palette>, gc: &mut GridCell) {
        // Perform substitution if this pane has a palette. If the bright
        // attribute is set and Nobr is not present, use the bright entry in
        // the palette by changing to the aixterm colour
        if !gc.flags.intersects(GridFlag::NOPALETTE) {
            let mut c = gc.fg;
            if c < 8
                && gc.attr.intersects(GridAttr::GRID_ATTR_BRIGHT)
                && !self.term.has(tty_code_code::TTYC_NOBR)
            {
                c += 90;
            }
            c = colour_palette_get(palette, c);
            if c != -1 {
                gc.fg = c;
            }
        }
        gc.fg = self.env.theme_colours.map(gc.fg);

        // Is this a 24-bit colour?
        if gc.fg & COLOUR_FLAG_RGB != 0 {
            // Not a 24-bit terminal? Translate to 256-colour palette.
            if self.term.flags.intersects(term_flags::TERM_RGBCOLOURS) {
                return;
            }
            let (r, g, b) = colour_split_rgb(gc.fg);
            gc.fg = colour_find_rgb(r, g, b);
        }

        // How many colours does this terminal have?
        let colours = self.colour_count();

        // Is this a 256-colour colour?
        if gc.fg & COLOUR_FLAG_256 != 0 {
            // And not a 256 colour mode?
            if colours < 256 {
                gc.fg = colour_256to16(gc.fg);
                if (gc.fg & 8) != 0 {
                    gc.fg &= 7;
                    if colours >= 16 {
                        gc.fg += 90;
                    }
                }
            }
            return;
        }

        // Is this an aixterm colour?
        if gc.fg >= 90 && gc.fg <= 97 && colours < 16 {
            gc.fg -= 90;
            gc.attr |= GridAttr::GRID_ATTR_BRIGHT;
        }
    }

    /// Makes the background of `gc` one the terminal can show
    /// (`tty_check_bg`).
    pub fn check_bg(&self, palette: Option<&colour_palette>, gc: &mut GridCell) {
        // Perform substitution if this pane has a palette.
        if !gc.flags.intersects(GridFlag::NOPALETTE) {
            let c = colour_palette_get(palette, gc.bg);
            if c != -1 {
                gc.bg = c;
            }
        }
        gc.bg = self.env.theme_colours.map(gc.bg);

        // Is this a 24-bit colour?
        if gc.bg & COLOUR_FLAG_RGB != 0 {
            // Not a 24-bit terminal? Translate to 256-colour palette.
            if self.term.flags.intersects(term_flags::TERM_RGBCOLOURS) {
                return;
            }
            let (r, g, b) = colour_split_rgb(gc.bg);
            gc.bg = colour_find_rgb(r, g, b);
        }

        // How many colours does this terminal have?
        let colours = self.colour_count();

        // Is this a 256-colour colour?
        if gc.bg & COLOUR_FLAG_256 != 0 {
            // And not a 256 colour mode? Translate to 16-colour
            // palette. Bold background doesn't exist portably, so just
            // discard the bold bit if set.
            if colours < 256 {
                gc.bg = colour_256to16(gc.bg);
                if gc.bg & 8 != 0 {
                    gc.bg &= 7;
                    if colours >= 16 {
                        gc.bg += 90;
                    }
                }
            }
            return;
        }

        // Is this an aixterm colour?
        if gc.bg >= 90 && gc.bg <= 97 && colours < 16 {
            gc.bg -= 90;
        }
    }

    /// Makes the underline colour of `gc` one the terminal can show
    /// (`tty_check_us`).
    pub fn check_us(&self, palette: Option<&colour_palette>, gc: &mut GridCell) {
        // Perform substitution if this pane has a palette.
        if !gc.flags.intersects(GridFlag::NOPALETTE) {
            let c = colour_palette_get(palette, gc.us);
            if c != -1 {
                gc.us = c;
            }
        }
        gc.us = self.env.theme_colours.map(gc.us);

        // Convert underscore colour if only RGB can be supported.
        if !self.term.has(tty_code_code::TTYC_SETULC1) {
            let c = colour_force_rgb(gc.us);
            if c == -1 {
                gc.us = 8;
            } else {
                gc.us = c;
            }
        }
    }

    /// Writes the foreground colour of `gc` (`tty_colours_fg`).
    fn colours_fg(&mut self, gc: &GridCell) {
        // If the current colour is an aixterm bright colour and the new is not,
        // reset because some terminals do not clear bright correctly. (The
        // second test reads the background, as tmux's does.)
        if self.st.cell.fg >= 90 && self.st.cell.bg <= 97 && (gc.fg < 90 || gc.fg > 97) {
            self.reset();
        }

        // Is this a 24-bit or 256-colour colour?
        if gc.fg & COLOUR_FLAG_RGB != 0 || gc.fg & COLOUR_FLAG_256 != 0 {
            if !self.try_colour(gc.fg, true) {
                // Should not get here, already converted in tty_check_fg.
                return;
            }
        } else if gc.fg >= 90 && gc.fg <= 97 {
            // Is this an aixterm bright colour?
            if self.term.flags.intersects(term_flags::TERM_256COLOURS) {
                let s = format!("\x1b[{}m", gc.fg);
                self.puts(s.as_bytes());
            } else {
                self.putcode_i(tty_code_code::TTYC_SETAF, gc.fg - 90 + 8);
            }
        } else {
            // Otherwise set the foreground colour.
            self.putcode_i(tty_code_code::TTYC_SETAF, gc.fg);
        }

        // Save the new values in the terminal current cell.
        self.st.cell.fg = gc.fg;
    }

    /// Writes the background colour of `gc` (`tty_colours_bg`).
    fn colours_bg(&mut self, gc: &GridCell) {
        // Is this a 24-bit or 256-colour colour?
        if gc.bg & COLOUR_FLAG_RGB != 0 || gc.bg & COLOUR_FLAG_256 != 0 {
            if !self.try_colour(gc.bg, false) {
                // Should not get here, already converted in tty_check_bg.
                return;
            }
        } else if gc.bg >= 90 && gc.bg <= 97 {
            // Is this an aixterm bright colour?
            if self.term.flags.intersects(term_flags::TERM_256COLOURS) {
                let s = format!("\x1b[{}m", gc.bg + 10);
                self.puts(s.as_bytes());
            } else {
                self.putcode_i(tty_code_code::TTYC_SETAB, gc.bg - 90 + 8);
            }
        } else {
            // Otherwise set the background colour.
            self.putcode_i(tty_code_code::TTYC_SETAB, gc.bg);
        }

        // Save the new values in the terminal current cell.
        self.st.cell.bg = gc.bg;
    }

    /// Writes the underline colour of `gc` (`tty_colours_us`).
    fn colours_us(&mut self, gc: &GridCell) {
        if COLOUR_DEFAULT(gc.us) {
            // Clear underline colour.
            self.putcode(tty_code_code::TTYC_OL);
        } else if gc.us & COLOUR_FLAG_RGB == 0 {
            // If this is not an RGB colour, use Setulc1 if it exists, otherwise
            // convert.
            let mut c = gc.us as u32;
            if c & COLOUR_FLAG_256 as u32 == 0 && (90..=97).contains(&c) {
                c -= 82;
            }
            self.putcode_i(tty_code_code::TTYC_SETULC1, c as i32 & !COLOUR_FLAG_256);
            // The colour is not saved here, as in tmux.
            return;
        } else {
            // Setulc and setal follows the ncurses(3) one argument "direct colour"
            // capability format. Calculate the colour value.
            let (r, g, b) = colour_split_rgb(gc.us);
            let c = (65536 * u32::from(r)) + (256 * u32::from(g)) + u32::from(b);

            // Write the colour. Only use setal if the RGB flag is set because the
            // non-RGB version may be wrong.
            if self.term.has(tty_code_code::TTYC_SETULC) {
                self.putcode_i(tty_code_code::TTYC_SETULC, c as i32);
            } else if self.term.has(tty_code_code::TTYC_SETAL) && self.term.has(tty_code_code::TTYC_RGB)
            {
                self.putcode_i(tty_code_code::TTYC_SETAL, c as i32);
            }
        }

        // Save the new values in the terminal current cell.
        self.st.cell.us = gc.us;
    }

    /// Writes a 256 colour or RGB colour as foreground or background
    /// (`tty_try_colour`), and says whether `colour` was one of the
    /// two kinds.
    fn try_colour(&mut self, colour: i32, foreground: bool) -> bool {
        if colour & COLOUR_FLAG_256 != 0 {
            if foreground && self.term.has(tty_code_code::TTYC_SETAF) {
                self.putcode_i(tty_code_code::TTYC_SETAF, colour & 0xff);
            } else if self.term.has(tty_code_code::TTYC_SETAB) {
                self.putcode_i(tty_code_code::TTYC_SETAB, colour & 0xff);
            }
            return true;
        }

        if colour & COLOUR_FLAG_RGB != 0 {
            let (r, g, b) = colour_split_rgb(colour & 0xffffff);
            let (r, g, b) = (i32::from(r), i32::from(g), i32::from(b));
            if foreground && self.term.has(tty_code_code::TTYC_SETRGBF) {
                self.putcode_iii(tty_code_code::TTYC_SETRGBF, r, g, b);
            } else if self.term.has(tty_code_code::TTYC_SETRGBB) {
                self.putcode_iii(tty_code_code::TTYC_SETRGBB, r, g, b);
            }
            return true;
        }

        false
    }
}

impl TtyState {
    /// Forgets the style, the cursor's place, the region and the
    /// margins, so that the next write sets them outright.
    pub fn forget(&mut self) {
        self.cell = GRID_DEFAULT_CELL;
        self.last_cell = GRID_DEFAULT_CELL;

        self.cx = u32::MAX;
        self.cy = u32::MAX;
        self.rupper = u32::MAX;
        self.rlower = u32::MAX;
        self.rright = u32::MAX;
        self.rleft = u32::MAX;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::tty_code_code::*;
    use tmux_types::colour_join_rgb;

    /// A sink that keeps what was written.
    #[derive(Default)]
    pub(crate) struct Bytes {
        pub(crate) out: Vec<u8>,
        pub(crate) standout: bool,
        pub(crate) no_utf8: bool,
        pub(crate) must_arrive: bool,
    }

    impl TtySink for Bytes {
        fn write(&mut self, bytes: &[u8]) {
            self.out.extend_from_slice(bytes);
        }

        fn italics_as_standout(&self) -> bool {
            self.standout
        }

        fn utf8(&self) -> bool {
            !self.no_utf8
        }

        fn must_arrive(&mut self) {
            self.must_arrive = true;
        }
    }

    /// The capabilities of a terminal like xterm, as far as the writer
    /// asks for them. A test takes some away with `without`.
    const XTERM: &[&[u8]] = &[
        b"am=1",
        b"bce=1",
        b"AX=1",
        b"colors=8",
        b"clear=\x1b[H\x1b[J",
        b"cup=\x1b[%i%p1%d;%p2%dH",
        b"home=\x1b[H",
        b"cub1=\x08",
        b"cuf1=\x1b[C",
        b"cuu1=\x1b[A",
        b"cud1=\n",
        b"cub=\x1b[%p1%dD",
        b"cuf=\x1b[%p1%dC",
        b"cuu=\x1b[%p1%dA",
        b"cud=\x1b[%p1%dB",
        b"hpa=\x1b[%i%p1%dG",
        b"vpa=\x1b[%i%p1%dd",
        b"csr=\x1b[%i%p1%d;%p2%dr",
        b"el=\x1b[K",
        b"el1=\x1b[1K",
        b"ech=\x1b[%p1%dX",
        b"ed=\x1b[J",
        b"indn=\x1b[%p1%dS",
        b"sgr0=\x1b[m",
        b"bold=\x1b[1m",
        b"dim=\x1b[2m",
        b"sitm=\x1b[3m",
        b"smul=\x1b[4m",
        b"blink=\x1b[5m",
        b"rev=\x1b[7m",
        b"invis=\x1b[8m",
        b"smso=\x1b[7m",
        b"smxx=\x1b[9m",
        b"Smol=\x1b[53m",
        b"Smulx=\x1b[4:%p1%dm",
        b"smacs=\x1b(0",
        b"rmacs=\x1b(B",
        b"acsc=qqxx",
        b"setaf=\x1b[3%p1%dm",
        b"setab=\x1b[4%p1%dm",
        b"civis=\x1b[?25l",
        b"cnorm=\x1b[?25h",
        b"cvvis=\x1b[?12;25h",
        b"Ss=\x1b[%p1%d q",
        b"Se=\x1b[2 q",
        b"Cs=\x1b]12;%p1%s\x07",
        b"Cr=\x1b]112\x07",
        b"kmous=\x1b[M",
        b"dch=\x1b[%p1%dP",
        b"dch1=\x1b[P",
        b"ol=\x1b[59m",
        b"Hls=\x1b]8;%?%p1%l%tid=%p1%s%;;%p2%s\x1b\\",
    ];

    /// A description from `XTERM` without the capabilities named in
    /// `without`, then with `overrides` applied.
    pub(crate) fn term(without: &[&str], overrides: &str) -> Term {
        let caps: Vec<&[u8]> = XTERM
            .iter()
            .copied()
            .filter(|cap| {
                let name = cap.split(|&b| b == b'=').next().unwrap_or(&[]);
                !without.iter().any(|w| w.as_bytes() == name)
            })
            .collect();
        let mut term = Term::from_caps(b"test", &caps);
        term.apply_overrides(&[overrides]);
        term
    }

    /// A terminal of 80 by 24 in a known state: the cursor at the top
    /// left, no style, the whole terminal as region.
    pub(crate) fn state() -> TtyState {
        TtyState {
            sx: 80,
            sy: 24,
            cx: 0,
            cy: 0,
            cstyle: screen_cursor_style::SCREEN_CURSOR_DEFAULT,
            ccolour: -1,
            mode: mode_flag::MODE_CURSOR,
            fg: -1,
            bg: -1,
            rlower: 23,
            rupper: 0,
            rleft: 0,
            rright: 79,
            cell: GRID_DEFAULT_CELL,
            last_cell: GRID_DEFAULT_CELL,
        }
    }

    /// Runs `f` on a writer over `st` and `term` and gives what it
    /// wrote, with escapes shown as `^[`.
    pub(crate) fn written<F>(st: &mut TtyState, term: &Term, f: F) -> String
    where
        F: FnOnce(&mut TtyOut<'_, Bytes>),
    {
        written_with(st, term, TtyEnv::default(), true, f)
    }

    /// As `written`, for a client without UTF-8.
    pub(crate) fn written_ascii<F>(st: &mut TtyState, term: &Term, f: F) -> String
    where
        F: FnOnce(&mut TtyOut<'_, Bytes>),
    {
        written_with(st, term, TtyEnv::default(), false, f)
    }

    /// As `written`, with what the writer knows about its client.
    pub(crate) fn written_env<F>(st: &mut TtyState, term: &Term, env: TtyEnv, f: F) -> String
    where
        F: FnOnce(&mut TtyOut<'_, Bytes>),
    {
        written_with(st, term, env, true, f)
    }

    pub(crate) fn written_with<F>(st: &mut TtyState, term: &Term, env: TtyEnv, utf8: bool, f: F) -> String
    where
        F: FnOnce(&mut TtyOut<'_, Bytes>),
    {
        let mut sink = Bytes {
            no_utf8: !utf8,
            ..Bytes::default()
        };
        let mut out = TtyOut {
            st,
            term,
            env,
            sink: &mut sink,
        };
        f(&mut out);
        String::from_utf8_lossy(&sink.out)
            .replace('\x1b', "^[")
            .replace('\r', "\\r")
            .replace('\n', "\\n")
            .replace('\x08', "\\b")
            .replace('\x07', "\\a")
    }

    #[test]
    fn a_character_moves_the_cursor() {
        let term = term(&[], "");
        let mut st = state();
        assert_eq!(written(&mut st, &term, |o| o.putc(b'a')), "a");
        assert_eq!((st.cx, st.cy), (1, 0));
        // A control character does not.
        assert_eq!(written(&mut st, &term, |o| o.putc(b'\r')), "\\r");
        assert_eq!((st.cx, st.cy), (1, 0));
        // In the last column the cursor waits past it, and the next
        // character wraps.
        st.cx = 79;
        written(&mut st, &term, |o| o.putc(b'b'));
        assert_eq!((st.cx, st.cy), (80, 0));
        written(&mut st, &term, |o| o.putc(b'c'));
        assert_eq!((st.cx, st.cy), (1, 1));
        // On the last row of the region the row stays.
        st.cx = 80;
        st.cy = 23;
        written(&mut st, &term, |o| o.putc(b'd'));
        assert_eq!((st.cx, st.cy), (1, 23));
    }

    #[test]
    fn a_terminal_without_auto_margins_keeps_its_last_cell_free() {
        let term = term(&["am"], "");
        assert!(term.flags.contains(term_flags::TERM_NOAM));
        let mut st = state();
        st.cx = 79;
        st.cy = 23;
        assert_eq!(written(&mut st, &term, |o| o.putc(b'x')), "");
        assert_eq!((st.cx, st.cy), (79, 23));
        // A control character still goes out.
        assert_eq!(written(&mut st, &term, |o| o.putc(b'\r')), "\\r");
        // Text is cut before the last cell.
        st.cx = 76;
        assert_eq!(written(&mut st, &term, |o| o.putn(b"abcdef", 6)), "abc");
        // After a wrap the cursor is put where tmux thinks it is.
        st.cx = 80;
        st.cy = 3;
        assert_eq!(written(&mut st, &term, |o| o.putc(b'y')), "y^[[5;2H");
        assert_eq!((st.cx, st.cy), (1, 4));
    }

    #[test]
    fn text_moves_the_cursor_by_its_width() {
        let term = term(&[], "");
        let mut st = state();
        // Two wide characters: six bytes, four columns.
        let text = "\u{4e2d}\u{6587}".as_bytes();
        assert_eq!(written(&mut st, &term, |o| o.putn(text, 4)), "\u{4e2d}\u{6587}");
        assert_eq!((st.cx, st.cy), (4, 0));
        // Up to the edge the cursor waits there.
        st.cx = 70;
        written(&mut st, &term, |o| o.putn(b"0123456789", 10));
        assert_eq!((st.cx, st.cy), (80, 0));
        // Past the edge it is on the next row.
        st.cx = 78;
        written(&mut st, &term, |o| o.putn(b"abcd", 4));
        assert_eq!((st.cx, st.cy), (2, 1));
    }

    #[test]
    fn line_drawing_goes_out_as_the_terminal_needs_it() {
        let term = term(&[], "");
        let mut st = state();
        st.cell.attr = GridAttr::GRID_ATTR_CHARSET;
        // With UTF-8, the character itself.
        assert_eq!(written(&mut st, &term, |o| o.putc(b'q')), "\u{2500}");
        // What is no line drawing character goes out as it is.
        assert_eq!(written(&mut st, &term, |o| o.putc(b'A')), "A");
        // Without UTF-8, the terminal's own set.
        let term = self::term(&[], "acsc=qQ");
        assert_eq!(written_ascii(&mut st, &term, |o| o.putc(b'q')), "Q");
        assert_eq!(written_ascii(&mut st, &term, |o| o.putc(b'x')), "x");
        // And with UTF-8 when the terminal says U8=0.
        let term = self::term(&[], "U8=0:acsc=qQ");
        assert_eq!(written(&mut st, &term, |o| o.putc(b'q')), "Q");
    }

    #[test]
    fn capabilities_are_written_with_their_parameters() {
        let term = term(&[], "");
        let mut st = state();
        assert_eq!(written(&mut st, &term, |o| o.putcode(TTYC_EL)), "^[[K");
        assert_eq!(written(&mut st, &term, |o| o.putcode_i(TTYC_ECH, 5)), "^[[5X");
        assert_eq!(written(&mut st, &term, |o| o.putcode_ii(TTYC_CUP, 2, 9)), "^[[3;10H");
        assert_eq!(written(&mut st, &term, |o| o.putcode_s(TTYC_CS, b"red")), "^[]12;red\\a");
        // A negative number writes nothing, nor does a capability the
        // terminal lacks.
        assert_eq!(written(&mut st, &term, |o| o.putcode_i(TTYC_ECH, -1)), "");
        assert_eq!(written(&mut st, &term, |o| o.putcode_ii(TTYC_CUP, -1, 0)), "");
        assert_eq!(written(&mut st, &term, |o| o.putcode(TTYC_KMOUS)), "^[[M");
        assert_eq!(written(&mut st, &term, |o| o.putcode(TTYC_SETRGBF)), "");
        assert_eq!((st.cx, st.cy), (0, 0));
    }

    #[test]
    fn a_count_is_written_or_the_single_form_repeated() {
        let mut st = state();
        let with = term(&[], "");
        assert_eq!(
            written(&mut st, &with, |o| o.emulate_repeat(TTYC_DCH, TTYC_DCH1, 3)),
            "^[[3P"
        );
        let without = term(&["dch"], "");
        assert_eq!(
            written(&mut st, &without, |o| o.emulate_repeat(TTYC_DCH, TTYC_DCH1, 3)),
            "^[[P^[[P^[[P"
        );
        assert_eq!(
            written(&mut st, &without, |o| o.emulate_repeat(TTYC_DCH, TTYC_DCH1, 1)),
            "^[[P"
        );
        assert_eq!(
            written(&mut st, &without, |o| o.emulate_repeat(TTYC_DCH, TTYC_DCH1, 0)),
            ""
        );
    }

    #[test]
    fn spaces_are_written_in_pieces() {
        let term = term(&[], "");
        let mut st = state();
        st.sx = 2000;
        assert_eq!(written(&mut st, &term, |o| o.repeat_space(3)), "   ");
        assert_eq!(st.cx, 3);
        let long = written(&mut st, &term, |o| o.repeat_space(1203));
        assert_eq!(long.len(), 1203);
        assert_eq!(st.cx, 1206);
        assert_eq!(written(&mut st, &term, |o| o.repeat_space(0)), "");
    }

    // ---- moving ----

    /// What a move from `from` to `to` writes on `term`.
    fn moved(term: &Term, from: (u32, u32), to: (u32, u32)) -> String {
        let mut st = state();
        (st.cx, st.cy) = from;
        let s = written(&mut st, term, |o| o.cursor(to.0, to.1));
        assert_eq!((st.cx, st.cy), (to.0.min(79), to.1), "state after {from:?} to {to:?}");
        s
    }

    #[test]
    fn a_move_takes_the_shortest_way() {
        let term = term(&[], "");
        // Nowhere.
        assert_eq!(moved(&term, (5, 5), (5, 5)), "");
        // Home.
        assert_eq!(moved(&term, (5, 5), (0, 0)), "^[[H");
        // The start of the next line, and of this one.
        assert_eq!(moved(&term, (5, 5), (0, 6)), "\\r\\n");
        assert_eq!(moved(&term, (5, 5), (0, 5)), "\\r");
        // One step.
        assert_eq!(moved(&term, (5, 5), (4, 5)), "\\b");
        assert_eq!(moved(&term, (5, 5), (6, 5)), "^[[C");
        assert_eq!(moved(&term, (5, 5), (5, 4)), "^[[A");
        assert_eq!(moved(&term, (5, 5), (5, 6)), "\\n");
        // Two to the left are two single steps, three a count.
        assert_eq!(moved(&term, (5, 5), (3, 5)), "\\b\\b");
        assert_eq!(moved(&term, (9, 5), (6, 5)), "^[[3D");
        assert_eq!(moved(&term, (5, 5), (9, 5)), "^[[4C");
        // A column that is nearer to the edge than to the cursor is
        // given outright.
        assert_eq!(moved(&term, (70, 5), (2, 5)), "^[[3G");
        // Rows alike.
        assert_eq!(moved(&term, (5, 9), (5, 6)), "^[[3A");
        assert_eq!(moved(&term, (5, 5), (5, 9)), "^[[4B");
        assert_eq!(moved(&term, (5, 20), (5, 2)), "^[[3d");
        // Both change: an absolute move.
        assert_eq!(moved(&term, (5, 5), (7, 9)), "^[[10;8H");
    }

    #[test]
    fn a_move_from_an_unknown_place_is_absolute() {
        let term = term(&[], "");
        assert_eq!(moved(&term, (u32::MAX, u32::MAX), (0, 0)), "^[[1;1H");
        assert_eq!(moved(&term, (u32::MAX, u32::MAX), (3, 4)), "^[[5;4H");
        // From past the last column too, where a terminal may or may
        // not have wrapped.
        assert_eq!(moved(&term, (80, 5), (0, 6)), "^[[7;1H");
        assert_eq!(moved(&term, (80, 5), (0, 5)), "^[[6;1H");
        // Staying past the last column is no move.
        let mut st = state();
        (st.cx, st.cy) = (80, 5);
        assert_eq!(written(&mut st, &term, |o| o.cursor(80, 5)), "");
        assert_eq!((st.cx, st.cy), (80, 5));
        // A column too far right is the last one.
        assert_eq!(moved(&term, (5, 5), (200, 5)), "^[[74C");
    }

    #[test]
    fn a_move_uses_what_the_terminal_has() {
        // Without home.
        assert_eq!(moved(&term(&["home"], ""), (5, 5), (0, 0)), "^[[1;1H");
        // Without the single steps, the counted ones.
        let term1 = term(&["cub1", "cuf1", "cuu1", "cud1"], "");
        assert_eq!(moved(&term1, (5, 5), (4, 5)), "^[[1D");
        assert_eq!(moved(&term1, (5, 5), (6, 5)), "^[[1C");
        assert_eq!(moved(&term1, (5, 5), (5, 4)), "^[[1A");
        assert_eq!(moved(&term1, (5, 5), (5, 6)), "^[[1B");
        assert_eq!(moved(&term1, (5, 5), (3, 5)), "^[[2D");
        // Without the counted ones, absolute.
        let term2 = term(&["cub", "cuf", "cuu", "cud", "hpa", "vpa"], "");
        assert_eq!(moved(&term2, (9, 5), (6, 5)), "^[[6;7H");
        assert_eq!(moved(&term2, (5, 9), (5, 6)), "^[[7;6H");
        assert_eq!(moved(&term2, (5, 5), (4, 5)), "\\b");
        // Without a column move a far column is counted.
        let term3 = term(&["hpa"], "");
        assert_eq!(moved(&term3, (70, 5), (2, 5)), "^[[68D");
        // Only cup.
        let bare = Term::from_caps(b"test", &[b"clear=x", b"cup=\x1b[%i%p1%d;%p2%dH", b"am=1"]);
        assert_eq!(moved(&bare, (5, 5), (6, 5)), "^[[6;7H");
        assert_eq!(moved(&bare, (5, 5), (0, 6)), "\\r\\n");
    }

    #[test]
    fn a_move_respects_the_scroll_region() {
        let term = term(&[], "");
        let mut st = state();
        (st.rupper, st.rlower) = (5, 10);
        // A line feed on the last row of the region would scroll.
        (st.cx, st.cy) = (3, 10);
        assert_eq!(written(&mut st, &term, |o| o.cursor(0, 11)), "^[[12;1H");
        (st.cx, st.cy) = (3, 10);
        assert_eq!(written(&mut st, &term, |o| o.cursor(3, 11)), "^[[12d");
        // A step up from its first row too.
        (st.cx, st.cy) = (3, 5);
        assert_eq!(written(&mut st, &term, |o| o.cursor(3, 4)), "^[[5d");
        // A counted move that would end past the region's edge, counted
        // from where it is going (as tmux does), is a row.
        (st.cx, st.cy) = (3, 8);
        assert_eq!(written(&mut st, &term, |o| o.cursor(3, 12)), "^[[13d");
        (st.cx, st.cy) = (3, 8);
        assert_eq!(written(&mut st, &term, |o| o.cursor(3, 10)), "^[[11d");
        (st.cx, st.cy) = (3, 6);
        assert_eq!(written(&mut st, &term, |o| o.cursor(3, 8)), "^[[2B");
    }

    #[test]
    fn nothing_moves_while_output_is_held_back() {
        let term = term(&[], "");
        let mut st = state();
        let env = TtyEnv {
            blocked: true,
            ..TtyEnv::default()
        };
        assert_eq!(written_env(&mut st, &term, env, |o| o.cursor(5, 5)), "");
        assert_eq!((st.cx, st.cy), (0, 0));
    }

    #[test]
    fn with_margins_a_carriage_return_is_not_trusted() {
        let term = term(&[], "Cmg=\\E[%i%p1%d;%p2%ds:Clmg=\\E[s:Enmg=\\E[?69h");
        assert!(term.flags.contains(term_flags::TERM_DECSLRM));
        let mut st = state();
        (st.rleft, st.rright) = (10, 40);
        (st.cx, st.cy) = (15, 5);
        // The left edge is the margin's, so column 0 is given outright.
        assert_eq!(written(&mut st, &term, |o| o.cursor(0, 5)), "^[[1G");
        (st.cx, st.cy) = (15, 5);
        assert_eq!(written(&mut st, &term, |o| o.cursor(0, 6)), "^[[7;1H");
        // Counted steps stop at a margin, so the column is given.
        (st.cx, st.cy) = (15, 5);
        assert_eq!(written(&mut st, &term, |o| o.cursor(12, 5)), "^[[6;13H");
        // With the margin at the edge a carriage return is fine.
        st.rleft = 0;
        (st.cx, st.cy) = (15, 5);
        assert_eq!(written(&mut st, &term, |o| o.cursor(0, 5)), "\\r");
    }

    #[test]
    fn places_in_a_pane_are_places_on_the_terminal() {
        let term = term(&[], "Cmg=\\E[%i%p1%d;%p2%ds:Clmg=\\E[s");
        // A pane at 20,3 of a window whose column 10 and row 1 are the
        // client's top left.
        let at = TtyCtx {
            pos: TtyPos { sx: 30, ..TtyPos::default() },
            place: DrawPlace { xoff: 20, yoff: 3, ..DrawPlace::default() },
            view: ClientView { ox: 10, oy: 1, sx: 80, sy: 24, bigger: false },
        };
        let mut st = state();
        assert_eq!(written(&mut st, &term, |o| o.cursor_pane(&at, 5, 4)), "^[[7;16H");
        assert_eq!((st.cx, st.cy), (15, 6));
        assert_eq!(written(&mut st, &term, |o| o.region_pane(&at, 0, 9)), "^[[3;12r");
        assert_eq!(written(&mut st, &term, |o| o.margin_pane(&at)), "^[[3;12r^[[11;40s");
        // Margins are kept in the part of the window the client shows.
        let narrow = TtyCtx { view: ClientView { sx: 30, ..at.view }, ..at };
        assert_eq!(written(&mut st, &term, |o| o.margin_pane(&narrow)), "^[[3;12r^[[11;31s");
        assert!(!TtyOut { st: &mut st, term: &term, env: TtyEnv::default(), sink: &mut Bytes::default() }
            .full_width(&at));
    }

    /// A pane of 40 by 10 at 30,5 of a window, seen by a client that
    /// shows 50 columns and 8 rows of the window from 20,2, under one
    /// status line.
    fn shifted() -> TtyCtx {
        TtyCtx {
            pos: TtyPos { sx: 40, sy: 10, ..TtyPos::default() },
            place: DrawPlace { xoff: 30, yoff: 6, rxoff: 30, ryoff: 5 },
            view: ClientView { ox: 20, oy: 2, sx: 50, sy: 8, bigger: true },
        }
    }

    #[test]
    fn all_of_a_window_that_fits_is_visible() {
        let ctx = TtyCtx {
            pos: TtyPos { sx: 80, sy: 24, ..TtyPos::default() },
            place: DrawPlace { yoff: 1, ..DrawPlace::default() },
            view: ClientView { sx: 80, sy: 24, ..ClientView::default() },
        };
        assert!(ctx.is_visible(0, 0, 80, 24));
        // Also what lies outside, which the caller never asks for.
        assert!(ctx.is_visible(200, 200, 1, 1));
        assert_eq!(ctx.clamp_line(3, 4, 10), Some(LineClamp { i: 0, x: 3, rx: 10, ry: 5 }));
        assert_eq!(
            ctx.clamp_area(3, 4, 10, 2),
            Some(AreaClamp {
                i: 0,
                j: 0,
                x: 3,
                y: 5,
                rx: 10,
                ry: 2
            })
        );
    }

    #[test]
    fn what_a_client_shows_of_a_bigger_window() {
        let ctx = shifted();
        // The client shows window columns 20 to 69 and rows 2 to 9:
        // pane columns 0 to 39 and pane rows 0 to 4.
        assert!(ctx.is_visible(0, 0, 1, 1));
        assert!(ctx.is_visible(39, 4, 1, 1));
        assert!(!ctx.is_visible(0, 5, 40, 1));
        assert!(!ctx.is_visible(40, 0, 1, 1));
        // A stretch that starts in the view keeps its start.
        assert_eq!(ctx.clamp_line(0, 1, 40), Some(LineClamp { i: 0, x: 10, rx: 40, ry: 5 }));
        assert_eq!(ctx.clamp_line(0, 5, 40), None);

        // The view moved right: the pane's first 15 columns are cut.
        let right = TtyCtx { view: ClientView { ox: 45, ..ctx.view }, ..ctx };
        assert_eq!(right.clamp_line(0, 1, 40), Some(LineClamp { i: 15, x: 0, rx: 25, ry: 5 }));
        // A narrow view in the middle of the pane cuts both ends.
        let narrow = TtyCtx { view: ClientView { ox: 35, sx: 10, ..ctx.view }, ..ctx };
        assert_eq!(narrow.clamp_line(0, 1, 40), Some(LineClamp { i: 35, x: 0, rx: 10, ry: 5 }));
        // The view ends inside the pane: the right end is cut.
        let left = TtyCtx { view: ClientView { ox: 0, sx: 50, ..ctx.view }, ..ctx };
        assert_eq!(left.clamp_line(0, 1, 40), Some(LineClamp { i: 0, x: 30, rx: 20, ry: 5 }));
    }

    #[test]
    fn an_area_is_cut_at_every_edge() {
        let ctx = shifted();
        // Rows 0 to 4 of the pane show, at terminal rows 4 to 8: the
        // status line is row 0 and window row 2 is row 1.
        assert_eq!(
            ctx.clamp_area(0, 0, 40, 10),
            Some(AreaClamp {
                i: 0,
                j: 0,
                x: 10,
                y: 4,
                rx: 40,
                ry: 5
            })
        );
        // The view moved down: the pane's first three rows are cut, and
        // the rest starts under the status line.
        let down = TtyCtx { view: ClientView { oy: 8, ..ctx.view }, ..ctx };
        assert_eq!(
            down.clamp_area(0, 0, 40, 10),
            Some(AreaClamp {
                i: 0,
                j: 3,
                x: 10,
                y: 1,
                rx: 40,
                ry: 7
            })
        );
        // A short view in the middle of the pane cuts top and bottom.
        let short = TtyCtx { view: ClientView { oy: 7, sy: 3, ..ctx.view }, ..ctx };
        assert_eq!(
            short.clamp_area(0, 0, 40, 10),
            Some(AreaClamp {
                i: 0,
                j: 2,
                x: 10,
                y: 1,
                rx: 40,
                ry: 3
            })
        );
        assert_eq!(ctx.clamp_area(0, 5, 40, 5), None);
    }

    #[test]
    fn a_line_of_a_pane_left_of_the_window_is_cut() {
        // A pane of 10 columns two columns left of the window.
        let ctx = TtyCtx {
            pos: TtyPos { sx: 10, sy: 3, ..TtyPos::default() },
            place: DrawPlace { xoff: -2, yoff: 1, rxoff: -2, ryoff: 1 },
            view: ClientView { ox: 0, oy: 0, sx: 80, sy: 24, bigger: false },
        };
        assert_eq!(ctx.clamp_line(0, 0, 10), Some(LineClamp { i: 2, x: 0, rx: 8, ry: 1 }));
        // Columns that start in the window are not cut.
        assert_eq!(ctx.clamp_line(4, 0, 6), Some(LineClamp { i: 0, x: 2, rx: 6, ry: 1 }));
        assert_eq!(ctx.on_client(2, 1), (0, 2));
        // In a window bigger than the client, 3.8's unsigned test takes
        // the pane to be far right of the view: such a pane is redrawn
        // as an obscured one instead.
        let bigger = TtyCtx { view: ClientView { bigger: true, ..ctx.view }, ..ctx };
        assert!(!bigger.is_visible(0, 0, 10, 1));
    }

    #[test]
    fn a_region_of_half_the_screen_is_large() {
        let ctx = TtyCtx { pos: TtyPos { sy: 24, orupper: 0, orlower: 11, ..TtyPos::default() }, ..TtyCtx::default() };
        assert!(!ctx.large_region());
        assert!(TtyCtx { pos: TtyPos { orlower: 12, ..ctx.pos }, ..ctx }.large_region());
    }

    #[test]
    fn a_wrapped_line_is_left_to_the_terminal() {
        let term = term(&[], "");
        let at = TtyCtx { pos: TtyPos { sx: 80, ..TtyPos::default() }, ..TtyCtx::default() };
        // The cursor waits past the last column of the row above.
        let mut st = state();
        (st.cx, st.cy) = (80, 4);
        assert_eq!(written(&mut st, &term, |o| o.cursor_pane_unless_wrap(&at, 0, 5, true)), "");
        assert_eq!((st.cx, st.cy), (80, 4));
        // Not when the text does not continue a wrapped line.
        assert_eq!(
            written(&mut st, &term, |o| o.cursor_pane_unless_wrap(&at, 0, 5, false)),
            "^[[6;1H"
        );
        // Not in a pane narrower than the terminal, at another column,
        // from another row, or on the last row of the region.
        let narrow = TtyCtx { pos: TtyPos { sx: 40, ..at.pos }, ..at };
        (st.cx, st.cy) = (80, 4);
        assert_eq!(
            written(&mut st, &term, |o| o.cursor_pane_unless_wrap(&narrow, 0, 5, true)),
            "^[[6;1H"
        );
        (st.cx, st.cy) = (80, 4);
        assert_eq!(written(&mut st, &term, |o| o.cursor_pane_unless_wrap(&at, 3, 5, true)), "^[[6;4H");
        (st.cx, st.cy) = (80, 4);
        assert_eq!(written(&mut st, &term, |o| o.cursor_pane_unless_wrap(&at, 0, 7, true)), "^[[8;1H");
        (st.cx, st.cy, st.rlower) = (80, 4, 4);
        assert_eq!(written(&mut st, &term, |o| o.cursor_pane_unless_wrap(&at, 0, 5, true)), "^[[6;1H");
        // Not on a terminal without auto margins.
        let noam = self::term(&["am"], "");
        let mut st = state();
        (st.cx, st.cy) = (80, 4);
        assert_eq!(
            written(&mut st, &noam, |o| o.cursor_pane_unless_wrap(&at, 0, 5, true)),
            "^[[6;1H"
        );
    }

    #[test]
    fn the_region_is_set_once_and_loses_the_cursor() {
        let term = term(&[], "");
        let mut st = state();
        (st.cx, st.cy) = (3, 3);
        assert_eq!(written(&mut st, &term, |o| o.region(0, 23)), "");
        assert_eq!(written(&mut st, &term, |o| o.region(2, 10)), "^[[3;11r");
        assert_eq!((st.rupper, st.rlower), (2, 10));
        assert_eq!((st.cx, st.cy), (u32::MAX, u32::MAX));
        // The cursor's place is not known now, so it goes home first.
        assert_eq!(written(&mut st, &term, |o| {
        o.region_off();
    }), "^[[1;1H^[[1;24r");
        // With the cursor past the last column it is moved first.
        (st.cx, st.cy) = (80, 4);
        assert_eq!(written(&mut st, &term, |o| o.region(1, 5)), "^[[5;1H^[[2;6r");
        // A terminal without a region keeps what tmux believed.
        let none = self::term(&["csr"], "");
        let mut st = state();
        assert_eq!(written(&mut st, &none, |o| o.region(2, 10)), "");
        assert_eq!((st.rupper, st.rlower), (0, 23));
    }

    #[test]
    fn margins_are_set_with_the_region() {
        let term = term(&[], "Cmg=\\E[%i%p1%d;%p2%ds:Clmg=\\E[s");
        let mut st = state();
        assert_eq!(written(&mut st, &term, |o| o.margin(0, 79)), "");
        assert_eq!(written(&mut st, &term, |o| o.margin(10, 40)), "^[[1;24r^[[11;41s");
        assert_eq!((st.rleft, st.rright), (10, 40));
        assert_eq!((st.cx, st.cy), (u32::MAX, u32::MAX));
        assert_eq!(written(&mut st, &term, |o| {
        o.margin_off();
    }), "^[[1;24r^[[s");
        // Nothing on a terminal without margins.
        let none = self::term(&[], "");
        let mut st = state();
        assert_eq!(written(&mut st, &none, |o| o.margin(10, 40)), "");
        assert_eq!((st.rleft, st.rright), (0, 79));
    }

    // ---- styling ----

    pub(crate) fn plain() -> OutStyle<'static> {
        OutStyle {
            defaults: &GRID_DEFAULT_CELL,
            palette: None,
            links: None,
            dim: 0,
        }
    }

    /// A cell with the given attributes and colours.
    pub(crate) fn styled(attr: GridAttr, fg: i32, bg: i32) -> GridCell {
        let mut gc = GRID_DEFAULT_CELL;
        gc.attr = attr;
        gc.fg = fg;
        gc.bg = bg;
        gc
    }

    /// What setting the style of `gc` writes on `term` from state `st`.
    fn style_of(st: &mut TtyState, term: &Term, gc: &GridCell) -> String {
        written(st, term, |o| o.attributes(gc, &plain()))
    }

    #[test]
    fn only_what_differs_is_written() {
        let term = term(&[], "");
        let mut st = state();
        let bold_red = styled(GridAttr::GRID_ATTR_BRIGHT, 1, 8);
        assert_eq!(style_of(&mut st, &term, &bold_red), "^[[31m^[[1m");
        // The same again is nothing.
        assert_eq!(style_of(&mut st, &term, &bold_red), "");
        // One attribute more is that attribute.
        let more = styled(GridAttr::GRID_ATTR_BRIGHT | GridAttr::GRID_ATTR_UNDERSCORE, 1, 8);
        assert_eq!(style_of(&mut st, &term, &more), "^[[4m");
        // One less needs a reset and everything again.
        assert_eq!(style_of(&mut st, &term, &bold_red), "^[[m^[[31m^[[1m");
        // Another colour with the same attributes is the colour.
        let bold_green = styled(GridAttr::GRID_ATTR_BRIGHT, 2, 8);
        assert_eq!(style_of(&mut st, &term, &bold_green), "^[[32m");
        // Back to nothing.
        assert_eq!(style_of(&mut st, &term, &GRID_DEFAULT_CELL), "^[[m");
        assert_eq!(st.cell.attr, GridAttr::empty());
    }

    #[test]
    fn default_colours_are_set_alone_with_ax() {
        let with = term(&[], "");
        let mut st = state();
        style_of(&mut st, &with, &styled(GridAttr::empty(), 1, 2));
        assert_eq!(style_of(&mut st, &with, &styled(GridAttr::empty(), 8, 2)), "^[[39m");
        assert_eq!(style_of(&mut st, &with, &styled(GridAttr::empty(), 8, 8)), "^[[49m");
        // Without AX everything is reset and the other colour set again.
        let without = term(&["AX"], "");
        let mut st = state();
        style_of(&mut st, &without, &styled(GridAttr::empty(), 1, 2));
        assert_eq!(style_of(&mut st, &without, &styled(GridAttr::empty(), 8, 2)), "^[[m^[[42m");
    }

    #[test]
    fn the_defaults_of_what_is_drawn_replace_default_colours() {
        let term = term(&[], "");
        let mut st = state();
        let defaults = styled(GridAttr::empty(), 3, 4);
        let style = OutStyle {
            defaults: &defaults,
            palette: None,
            links: None,
            dim: 0,
        };
        assert_eq!(
            written(&mut st, &term, |o| o.attributes(&GRID_DEFAULT_CELL, &style)),
            "^[[33m^[[44m"
        );
        // Not for a cell that says its colours are final.
        let mut st = state();
        let mut gc = GRID_DEFAULT_CELL;
        gc.flags |= GridFlag::NOPALETTE;
        assert_eq!(written(&mut st, &term, |o| o.attributes(&gc, &style)), "");
        // The style for clearing is the default cell with a background.
        let mut st = state();
        assert_eq!(
            written(&mut st, &term, |o| o.default_attributes(&plain(), 5)),
            "^[[45m"
        );
    }

    /// The foreground and background that `fg` and `bg` become on
    /// `term`, with the attributes they add.
    fn checked(term: &Term, attr: GridAttr, fg: i32, bg: i32) -> (i32, i32, GridAttr) {
        let mut st = state();
        let mut sink = Bytes::default();
        let out = TtyOut {
            st: &mut st,
            term,
            env: TtyEnv::default(),
            sink: &mut sink,
        };
        let mut gc = styled(attr, fg, bg);
        out.check_fg(None, &mut gc);
        out.check_bg(None, &mut gc);
        (gc.fg, gc.bg, gc.attr)
    }

    #[test]
    fn colours_become_what_the_terminal_has() {
        let rgb = colour_join_rgb(255, 0, 0);
        let c256 = 196 | COLOUR_FLAG_256;
        let none = GridAttr::empty();

        // Eight colours: RGB and 256 colours become one of eight, a
        // bright foreground the bold attribute, a bright background
        // its plain colour.
        let eight = term(&[], "");
        assert_eq!(checked(&eight, none, rgb, rgb), (1, 1, none));
        assert_eq!(checked(&eight, none, c256, c256), (1, 1, none));
        assert_eq!(
            checked(&eight, none, 91, 91),
            (1, 1, GridAttr::GRID_ATTR_BRIGHT)
        );

        // Sixteen: the bright ones stay.
        let sixteen = term(&[], "colors=16");
        assert_eq!(checked(&sixteen, none, 91, 91), (91, 91, none));
        assert_eq!(checked(&sixteen, none, c256, c256), (91, 91, none));

        // 256: RGB becomes the nearest of 256.
        let many = term(&[], "colors=256");
        assert_eq!(checked(&many, none, c256, c256), (c256, c256, none));
        assert_eq!(checked(&many, none, rgb, rgb), (c256, c256, none));

        // RGB stays on a terminal that has it.
        let direct = term(&[], "setrgbf=F:setrgbb=B");
        assert_eq!(checked(&direct, none, rgb, rgb), (rgb, rgb, none));
    }

    #[test]
    fn colours_are_written_in_the_terminals_form() {
        let rgb = colour_join_rgb(1, 2, 3);
        let c256 = 196 | COLOUR_FLAG_256;
        let none = GridAttr::empty();

        let many = term(&[], "colors=256:setaf=\\E[38;5;%p1%dm:setab=\\E[48;5;%p1%dm");
        let mut st = state();
        assert_eq!(
            style_of(&mut st, &many, &styled(none, c256, c256)),
            "^[[38;5;196m^[[48;5;196m"
        );
        let mut st = state();
        assert_eq!(style_of(&mut st, &many, &styled(none, 91, 92)), "^[[38;5;9m^[[48;5;10m");

        // With the 256 colour feature the bright colours are written as
        // SGR 90 to 107.
        let mut feature = term(&[], "");
        let mut feat = crate::tty_features::Features::empty();
        feat.add("256", b",");
        crate::tty_features::apply(&mut feature, feat);
        let mut st = state();
        assert_eq!(style_of(&mut st, &feature, &styled(none, 91, 92)), "^[[91m^[[102m");

        let direct = term(
            &[],
            "setrgbf=\\E[38;2;%p1%d;%p2%d;%p3%dm:setrgbb=\\E[48;2;%p1%d;%p2%d;%p3%dm",
        );
        let mut st = state();
        assert_eq!(
            style_of(&mut st, &direct, &styled(none, rgb, rgb)),
            "^[[38;2;1;2;3m^[[48;2;1;2;3m"
        );
    }

    #[test]
    fn theme_colours_are_drawn_in_the_clients_colours() {
        let none = GridAttr::empty();
        let many = term(&[], "colors=256:setaf=\\E[38;5;%p1%dm:setab=\\E[48;5;%p1%dm");
        let cyan = tmux_types::colour_theme(8);
        let grey = tmux_types::colour_theme(2);
        let mut env = TtyEnv::default();
        // Not worked out: the default colours.
        let mut st = state();
        assert_eq!(written_env(&mut st, &many, env, |o| o.attributes(&styled(none, cyan, grey), &plain())), "");
        env.theme_colours = ThemeColours::terminal();
        let mut st = state();
        assert_eq!(
            written_env(&mut st, &many, env, |o| o.attributes(&styled(none, cyan, grey), &plain())),
            "^[[38;5;6m^[[48;5;7m"
        );
        // A colour of a slot goes through the terminal's checks.
        env.theme_colours.0[8] = tmux_types::colour_join_rgb(0x5f, 0x9e, 0xa0);
        let mut st = state();
        assert_eq!(
            written_env(&mut st, &many, env, |o| o.attributes(&styled(none, cyan, 8), &plain())),
            "^[[38;5;73m"
        );
    }

    #[test]
    fn a_terminal_without_background_colours_uses_reverse() {
        let term = term(&["setab"], "");
        let mut st = state();
        assert_eq!(style_of(&mut st, &term, &styled(GridAttr::empty(), 8, 4)), "^[[7m");
        // And reverse on a coloured foreground is dropped.
        let mut st = state();
        assert_eq!(
            style_of(&mut st, &term, &styled(GridAttr::GRID_ATTR_REVERSE, 2, 8)),
            "^[[32m"
        );
    }

    #[test]
    fn attributes_have_their_capabilities() {
        let term = term(&[], "");
        let one = |attr: GridAttr| {
            let mut st = state();
            style_of(&mut st, &term, &styled(attr, 8, 8))
        };
        assert_eq!(one(GridAttr::GRID_ATTR_DIM), "^[[2m");
        assert_eq!(one(GridAttr::GRID_ATTR_ITALICS), "^[[3m");
        assert_eq!(one(GridAttr::GRID_ATTR_UNDERSCORE), "^[[4m");
        assert_eq!(one(GridAttr::GRID_ATTR_UNDERSCORE_3), "^[[4:3m");
        assert_eq!(one(GridAttr::GRID_ATTR_BLINK), "^[[5m");
        assert_eq!(one(GridAttr::GRID_ATTR_REVERSE), "^[[7m");
        assert_eq!(one(GridAttr::GRID_ATTR_HIDDEN), "^[[8m");
        assert_eq!(one(GridAttr::GRID_ATTR_STRIKETHROUGH), "^[[9m");
        assert_eq!(one(GridAttr::GRID_ATTR_OVERLINE), "^[[53m");
        // The alternate character set only where the terminal needs it.
        assert_eq!(one(GridAttr::GRID_ATTR_CHARSET), "");
        let mut st = state();
        let gc = styled(GridAttr::GRID_ATTR_CHARSET, 8, 8);
        assert_eq!(
            written_ascii(&mut st, &term, |o| o.attributes(&gc, &plain())),
            "^[(0"
        );
        // A reset leaves it too.
        assert_eq!(written_ascii(&mut st, &term, |o| {
                o.reset();
            }), "^[(B^[[m");

        // A styled underline without Smulx writes nothing, and reverse
        // without rev is standout.
        let less = self::term(&["Smulx", "rev"], "");
        let mut st = state();
        assert_eq!(
            style_of(&mut st, &less, &styled(GridAttr::GRID_ATTR_UNDERSCORE_3, 8, 8)),
            ""
        );
        assert_eq!(
            style_of(&mut st, &less, &styled(GridAttr::GRID_ATTR_REVERSE, 8, 8)),
            "^[[m^[[7m"
        );
    }

    #[test]
    fn italics_are_standout_where_asked_or_missing() {
        let gc = styled(GridAttr::GRID_ATTR_ITALICS, 8, 8);
        let with = term(&[], "sitm=I:smso=S");
        let italics = |term: &Term, standout: bool| {
            let mut st = state();
            let mut sink = Bytes {
                standout,
                ..Bytes::default()
            };
            let mut out = TtyOut {
                st: &mut st,
                term,
                env: TtyEnv::default(),
                sink: &mut sink,
            };
            out.attributes(&gc, &plain());
            String::from_utf8_lossy(&sink.out).into_owned()
        };
        assert_eq!(italics(&with, false), "I");
        assert_eq!(italics(&with, true), "S");
        let without = term(&["sitm"], "smso=S");
        assert_eq!(italics(&without, false), "S");
    }

    /// Links by number, for the tests.
    struct Links;

    impl TtyLinks for Links {
        fn link(&self, id: u32) -> Option<TtyLink> {
            (id == 7).then(|| TtyLink {
                id: b"tmux1"[..].into(),
                uri: b"https://example.org"[..].into(),
            })
        }
    }

    #[test]
    fn a_link_is_told_when_it_changes() {
        let term = term(&[], "");
        let mut st = state();
        let style = OutStyle {
            links: Some(&Links),
            ..plain()
        };
        let mut gc = GRID_DEFAULT_CELL;
        gc.link = 7;
        assert_eq!(
            written(&mut st, &term, |o| o.attributes(&gc, &style)),
            "^[]8;id=tmux1;https://example.org^[\\"
        );
        assert_eq!(written(&mut st, &term, |o| o.attributes(&gc, &style)), "");
        // A link that is not known ends the one that is on, as no link
        // does.
        gc.link = 9;
        assert_eq!(written(&mut st, &term, |o| o.attributes(&gc, &style)), "^[]8;;^[\\");
        gc.link = 7;
        written(&mut st, &term, |o| o.attributes(&gc, &style));
        assert_eq!(
            written(&mut st, &term, |o| o.attributes(&GRID_DEFAULT_CELL, &style)),
            "^[]8;;^[\\"
        );
        // Without links nothing is written, and the link counts as set.
        let mut st = state();
        assert_eq!(written(&mut st, &term, |o| o.attributes(&gc, &plain())), "");
        assert_eq!(st.cell.link, 7);
        // A reset ends a link.
        assert_eq!(written(&mut st, &term, |o| {
        o.reset();
    }), "^[]8;;^[\\^[[m");
    }

    #[test]
    fn the_underline_colour_is_set_and_cleared() {
        // A doubled colon in an override is one colon.
        let term = term(&[], "Setulc=\\E[58::2::%p1%{65536}%/%d::%p1%{256}%/%{255}%&%d::%p1%{255}%&%dm");
        let mut st = state();
        let mut gc = styled(GridAttr::GRID_ATTR_UNDERSCORE, 8, 8);
        gc.us = colour_join_rgb(1, 2, 3);
        assert_eq!(style_of(&mut st, &term, &gc), "^[[58:2:1:2:3m^[[4m");
        assert_eq!(st.cell.us, gc.us);
        // Back to none: a reset, because the default colour is asked for
        // with 0 there.
        gc.us = 8;
        assert_eq!(style_of(&mut st, &term, &gc), "^[[59m");
    }

    #[test]
    fn modes_turn_the_cursor_and_the_mouse_on_and_off() {
        let term = term(&[], "");
        let mut st = state();
        // The cursor off and on again.
        assert_eq!(written(&mut st, &term, |o| o.update_mode(mode_flag::empty(), None)), "^[[?25l");
        assert!(st.mode == mode_flag::empty());
        assert_eq!(
            written(&mut st, &term, |o| o.update_mode(mode_flag::MODE_CURSOR, None)),
            "^[[?25h"
        );
        // The mouse: everything off first, then what is asked.
        let mouse = mode_flag::MODE_CURSOR | mode_flag::MODE_MOUSE_BUTTON;
        assert_eq!(
            written(&mut st, &term, |o| o.update_mode(mouse, None)),
            "^[[?1006l^[[?1000l^[[?1002l^[[?1003l^[[?1006h^[[?1000h^[[?1002h"
        );
        assert_eq!(written(&mut st, &term, |o| o.update_mode(mouse, None)), "");
        assert_eq!(
            written(&mut st, &term, |o| o.update_mode(mode_flag::MODE_CURSOR, None)),
            "^[[?1006l^[[?1000l^[[?1002l^[[?1003l"
        );
        // A cursor that must stay hidden.
        let env = TtyEnv {
            nocursor: true,
            ..TtyEnv::default()
        };
        assert_eq!(
            written_env(&mut st, &term, env, |o| o.update_mode(mode_flag::MODE_CURSOR, None)),
            "^[[?25l"
        );
        // No mouse sequences for a terminal without a mouse.
        let none = self::term(&["kmous"], "");
        let mut st = state();
        assert_eq!(written(&mut st, &none, |o| o.update_mode(mouse, None)), "");
        assert!(st.mode == mouse);
    }

    #[test]
    fn the_cursor_looks_as_the_screen_asks() {
        let term = term(&[], "");
        let mut st = state();
        let mut look = CursorLook {
            ccolour: -1,
            default_ccolour: -1,
            cstyle: screen_cursor_style::SCREEN_CURSOR_BAR,
            default_cstyle: screen_cursor_style::SCREEN_CURSOR_DEFAULT,
            default_mode: mode_flag::empty(),
        };
        let cursor = mode_flag::MODE_CURSOR;
        // A steady bar, then a blinking one.
        assert_eq!(
            written(&mut st, &term, |o| o.update_mode(cursor, Some(&look))),
            "^[[?25h^[[6 q"
        );
        assert_eq!(st.cstyle, screen_cursor_style::SCREEN_CURSOR_BAR);
        assert_eq!(
            written(&mut st, &term, |o| o
                .update_mode(cursor | mode_flag::MODE_CURSOR_BLINKING, Some(&look))),
            "^[[?25h^[[5 q"
        );
        // Back to the default style, which the option makes a block.
        look.cstyle = screen_cursor_style::SCREEN_CURSOR_DEFAULT;
        look.default_cstyle = screen_cursor_style::SCREEN_CURSOR_BLOCK;
        assert_eq!(
            written(&mut st, &term, |o| o.update_mode(cursor, Some(&look))),
            "^[[?25h^[[2 q"
        );
        // A colour, once, and back to the terminal's own.
        look.ccolour = colour_join_rgb(255, 0, 128);
        assert_eq!(
            written(&mut st, &term, |o| o.update_mode(cursor, Some(&look))),
            "^[]12;rgb:ff/00/80\\a"
        );
        assert_eq!(written(&mut st, &term, |o| o.update_mode(cursor, Some(&look))), "");
        look.ccolour = -1;
        assert_eq!(
            written(&mut st, &term, |o| o.update_mode(cursor, Some(&look))),
            "^[]112\\a"
        );
        // Without Ss a blinking cursor is the very visible one.
        let none = self::term(&["Ss", "Se"], "");
        let mut st = state();
        look.default_cstyle = screen_cursor_style::SCREEN_CURSOR_UNDERLINE;
        look.default_mode = mode_flag::MODE_CURSOR_BLINKING;
        assert_eq!(
            written(&mut st, &none, |o| o
                .update_mode(cursor | mode_flag::MODE_CURSOR_BLINKING, Some(&look))),
            "^[[?25h^[[?12;25h"
        );
    }

    #[test]
    fn invalidating_puts_a_started_terminal_into_a_known_state() {
        let term = term(&[], "");
        let mut st = state();
        st.cell.attr = GridAttr::GRID_ATTR_BRIGHT;
        (st.cx, st.cy) = (5, 5);
        // Not started: only what tmux believes is forgotten.
        assert_eq!(written(&mut st, &term, |o| o.invalidate(false)), "");
        assert_eq!((st.cx, st.rupper, st.rleft), (u32::MAX, u32::MAX, u32::MAX));
        assert_eq!(st.cell.attr, GridAttr::empty());
        assert!(st.mode == mode_flag::MODE_CURSOR);
        // Started: styles off, modes set, cursor home, region whole.
        let s = written(&mut st, &term, |o| o.invalidate(true));
        assert_eq!(
            s,
            "^[[m^[[?25h^[[?1006l^[[?1000l^[[?1002l^[[?1003l^[[1;1H^[[1;24r"
        );
        assert!(st.mode == mode_flag::MODE_CURSOR);
        assert_eq!((st.rupper, st.rlower), (0, 23));
    }

    // ---- clearing ----

    #[test]
    fn a_line_is_cleared_with_the_shortest_sequence() {
        let term = term(&[], "");
        let d = &GRID_DEFAULT_CELL;
        let mut st = state();
        (st.cx, st.cy) = (5, 5);
        // To the end of the line.
        assert_eq!(written(&mut st, &term, |o| o.clear_line(d, 5, 10, 70, 8, None)), "^[[5C^[[K");
        // From the start.
        (st.cx, st.cy) = (5, 5);
        assert_eq!(written(&mut st, &term, |o| o.clear_line(d, 5, 0, 10, 8, None)), "^[[4C^[[1K");
        // A part.
        (st.cx, st.cy) = (5, 5);
        assert_eq!(written(&mut st, &term, |o| o.clear_line(d, 5, 5, 10, 8, None)), "^[[10X");
        // Nothing.
        assert_eq!(written(&mut st, &term, |o| o.clear_line(d, 5, 5, 0, 8, None)), "");
        // Without the sequences, spaces.
        let none = self::term(&["el", "el1", "ech"], "");
        (st.cx, st.cy) = (5, 5);
        assert_eq!(written(&mut st, &none, |o| o.clear_line(d, 5, 5, 3, 8, None)), "   ");
        assert_eq!(st.cx, 8);
    }

    #[test]
    fn without_background_colour_erase_a_coloured_clear_is_spaces() {
        let term = term(&["bce"], "");
        let d = &GRID_DEFAULT_CELL;
        let mut st = state();
        (st.cx, st.cy) = (5, 5);
        // The default background can still use the sequence.
        assert_eq!(written(&mut st, &term, |o| o.clear_line(d, 5, 5, 4, 8, None)), "^[[4X");
        (st.cx, st.cy) = (5, 5);
        assert_eq!(written(&mut st, &term, |o| o.clear_line(d, 5, 5, 4, 1, None)), "    ");
        // Also when what is drawn has a background of its own.
        let red = styled(GridAttr::empty(), 8, 1);
        (st.cx, st.cy) = (5, 5);
        assert_eq!(written(&mut st, &term, |o| o.clear_line(&red, 5, 5, 4, 8, None)), "    ");
        assert!(fake_bce(&term, &red, 8));
        assert!(!fake_bce(&term, d, 8));
        assert!(!fake_bce(&self::term(&[], ""), &red, 1));
    }

    #[test]
    fn under_an_overlay_only_what_shows_is_cleared_with_spaces() {
        let term = term(&[], "");
        let d = &GRID_DEFAULT_CELL;
        let mut st = state();
        (st.cx, st.cy) = (0, 5);
        // Columns 0 to 9 without 3 to 5.
        let mut visible = VisibleRanges::new();
        visible.set_around_overlay((3, 5, 3, 1), 0, 5, 10);
        assert_eq!(
            written(&mut st, &term, |o| o.clear_line(d, 5, 0, 10, 8, Some(&visible))),
            "   ^[[3C    "
        );
    }

    #[test]
    fn a_stretch_of_a_drawn_line_is_cleared_with_a_sequence_from_ten_columns() {
        let term = term(&[], "");
        let d = &GRID_DEFAULT_CELL;
        let clear = |px: u32, nx: u32, wrapped: bool, overlay: bool| {
            let mut st = state();
            (st.cx, st.cy) = (px, 5);
            written(&mut st, &term, |o| o.line_clear(px, 5, nx, d, 8, wrapped, overlay))
        };
        assert_eq!(clear(20, 60, false, false), "^[[K");
        assert_eq!(clear(0, 20, false, false), "^[[19C^[[1K");
        assert_eq!(clear(20, 10, false, false), "^[[10X");
        // Short stretches are spaces.
        assert_eq!(clear(20, 9, false, false), "         ");
        assert_eq!(clear(20, 1, false, false), " ");
        assert_eq!(clear(20, 2, false, false), "  ");
        assert_eq!(clear(20, 0, false, false), "");
        // Under an overlay and after a wrap too.
        assert_eq!(clear(20, 12, false, true), " ".repeat(12));
        assert_eq!(clear(0, 12, true, false), " ".repeat(12));
    }

    #[test]
    fn an_area_is_cleared_with_the_shortest_sequence() {
        let term = term(&[], "");
        let d = &GRID_DEFAULT_CELL;
        let mut st = state();
        (st.cx, st.cy) = (0, 0);
        // To the bottom of the terminal.
        assert_eq!(written(&mut st, &term, |o| o.clear_area(d, 10, 14, 0, 80, 8)), "^[[10B^[[J");
        // Whole lines in the middle are scrolled away.
        let mut st = state();
        assert_eq!(
            written(&mut st, &term, |o| o.clear_area(d, 2, 5, 0, 80, 8)),
            "^[[3;7r^[[5S"
        );
        // Two lines are cleared one by one.
        let mut st = state();
        assert_eq!(
            written(&mut st, &term, |o| o.clear_area(d, 2, 2, 0, 80, 8)),
            "^[[2B^[[K\\r\\n^[[K"
        );
        // A part of some lines too.
        let mut st = state();
        assert_eq!(
            written(&mut st, &term, |o| o.clear_area(d, 1, 3, 5, 10, 8)),
            "^[[2;6H^[[10X\\n^[[10X\\n^[[10X"
        );
        // Nothing.
        assert_eq!(written(&mut st, &term, |o| o.clear_area(d, 1, 0, 5, 10, 8)), "");
        // With rectangles and a background colour the area is filled.
        let rect = self::term(&[], "Rect=x");
        let mut st = state();
        assert_eq!(
            written(&mut st, &rect, |o| o.clear_area(d, 1, 3, 5, 10, 2)),
            "^[[32;2;6;4;15$x"
        );
        // With margins a part is scrolled away inside them.
        let margins = self::term(&[], "Cmg=\\E[%i%p1%d;%p2%ds:Clmg=\\E[s");
        let mut st = state();
        assert_eq!(
            written(&mut st, &margins, |o| o.clear_area(d, 1, 3, 5, 10, 8)),
            "^[[2;4r^[[2;4r^[[6;15s^[[3S"
        );
    }
}
