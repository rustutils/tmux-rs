//! The commands of a terminal (tty.c's `tty_cmd_*` functions): what to
//! write so that a terminal shows a change that a screen writer made.
//!
//! A command arrives as the [`TtyCmd`] it is, with a [`Draw`] that says
//! where and how: the place on this client ([`TtyCtx`]), the style
//! ([`OutStyle`]), the screen after the change lent read-only, and what
//! an overlay leaves visible. [`TtyOut::command`] runs it on one writer.
//!
//! A command prefers the terminal's own operation (insert a line,
//! scroll a region) and falls back to drawing the rows again from the
//! screen where the terminal cannot do it, the pane is not as wide as
//! the terminal, or something lies over it. Drawing a row is
//! [`TtyOut::draw_line`], tmux 3.8's `tty_draw_line`.

#![forbid(unsafe_code)]

use tmux_grid::{Colour, GRID_DEFAULT_CELL, GridAttr, GridCell, GridFlag};
use tmux_utf8::{UTF8_SIZE, Utf8Data};

use crate::compat::b64::b64_encode;
use crate::screen::Screen;
use crate::screen::writer::TtyCmd;
use crate::tty::acs::acs_reverse_get;
use crate::tty::draw::line;
use crate::tty::draw::line::{LineSink, Span};
use crate::tty::out::{CursorLook, OutStyle, TtyCtx, TtyOut, TtySink};
use crate::tty::term::{TermFlags, TtyCodeCode};
use crate::window::visible::VisibleRanges;

/// What lies over a client's terminal (a popup, a menu).
pub trait Overlay {
    /// Fills `r` with the parts of the `nx` columns from `px` of
    /// terminal row `py` that the overlay leaves visible.
    fn visible(&self, px: u32, py: u32, nx: u32, r: &mut VisibleRanges);
}

/// Where and how a command draws, for one client.
#[derive(Clone, Copy)]
pub struct Draw<'a> {
    /// The place of what is drawn and the screen's cursor and region
    /// before the change.
    pub ctx: TtyCtx,
    /// What default colours, palette colours and links mean there.
    pub style: OutStyle<'a>,
    /// The screen, as it is after the change.
    pub screen: &'a Screen,
    /// What lies over the terminal, if anything does.
    pub overlay: Option<&'a dyn Overlay>,
}

impl Draw<'_> {
    /// The parts of `nx` columns from `px` of terminal row `py` that
    /// show (`tty_check_overlay_range`).
    fn ranges(&self, px: u32, py: u32, nx: u32) -> VisibleRanges {
        let mut r = VisibleRanges::new();
        match self.overlay {
            Some(overlay) => overlay.visible(px, py, nx, &mut r),
            None => r.set_whole(px, nx),
        }
        r
    }

    /// Whether the cell at `px`, `py` of the terminal shows
    /// (`tty_check_overlay`).
    fn shows(&self, px: u32, py: u32) -> bool {
        // With a single character, if there is anything visible (that
        // is, the range is not empty), it must be that character.
        self.overlay.is_none() || self.ranges(px, py, 1).columns() != 0
    }
}

/// What is left to do after a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Outcome {
    /// Nothing: the terminal shows the change.
    Done,
    /// Nothing was written, because drawing it all again is cheaper
    /// or the only way. What the command drew on (the pane, the
    /// popup) must be redrawn.
    Redraw,
}

/// The runs of one line written through a writer (the sink of
/// `tty_draw_line`).
struct OutLine<'o, 'a, 's, S: TtySink> {
    o: &'o mut TtyOut<'a, S>,
    /// The terminal row the line is drawn on.
    aty: u32,
    style: OutStyle<'s>,
    /// Something lies over the terminal, so clears are written as
    /// spaces.
    overlay: bool,
}

impl<S: TtySink> LineSink for OutLine<'_, '_, '_, S> {
    fn map(&mut self, gc: &GridCell) -> GridCell {
        self.o.check_codeset(gc)
    }

    fn at_wrap(&self, _atx: u32, nx: u32) -> bool {
        let st = &self.o.st;
        st.cx >= st.sx && st.cy != u32::MAX && st.cy + 1 == self.aty && nx == st.sx
    }

    fn clear(&mut self, style: &GridCell, x: u32, n: u32, bg: Colour, wrapped: bool) {
        self.o.attributes(style, &self.style);
        self.o
            .line_clear(x, self.aty, n, self.style.defaults, bg.raw() as u32, wrapped, self.overlay);
    }

    fn text(&mut self, style: &GridCell, x: u32, cursor: bool, text: &[u8], width: u32) {
        self.o.attributes(style, &self.style);
        if cursor {
            self.o.cursor(x, self.aty);
        }
        if line::is_charset(style) {
            for &b in text {
                self.o.putc(b);
            }
        } else {
            self.o.putn(text, width);
        }
    }
}

impl<S: TtySink> TtyOut<'_, S> {
    /// The cell to draw for `gc` on this terminal: the cell itself if
    /// the terminal can show it, otherwise a line drawing character or
    /// underscores (`tty_check_codeset`).
    pub fn check_codeset(&self, gc: &GridCell) -> GridCell {
        // Characters less than 0x7f are always fine, no matter what.
        if gc.data.size == 1 && gc.data.data[0] < 0x7f {
            return *gc;
        }
        // A tab is spaces.
        if gc.flags.intersects(GridFlag::TAB) {
            return *gc;
        }

        // UTF-8 terminal and a UTF-8 character - fine.
        if self.sink.utf8() {
            return *gc;
        }
        let mut new = *gc;

        // See if this can be mapped to an ACS character.
        let size = (gc.data.size as usize).min(gc.data.data.len());
        if let Some(c) = acs_reverse_get(&gc.data.data[..size]) {
            new.data = Utf8Data::single(c);
            new.attr |= GridAttr::GRID_ATTR_CHARSET;
            return new;
        }

        // Replace by the right number of underscores.
        new.data.size = gc.data.width.min(UTF8_SIZE as u8);
        new.data.data[..new.data.size as usize].fill(b'_');
        new
    }

    /// Writes cell `gc` at the cursor (`tty_cell`).
    pub fn cell(&mut self, gc: &GridCell, style: &OutStyle<'_>) {
        // Skip last character if terminal is stupid.
        if self.term.flags.intersects(TermFlags::TERM_NOAM)
            && self.st.cy == self.st.sy.wrapping_sub(1)
            && self.st.cx == self.st.sx.wrapping_sub(1)
        {
            return;
        }

        // If this is a padding character, do nothing.
        if gc.flags.intersects(GridFlag::PADDING) {
            return;
        }

        // Check the output codeset and apply attributes.
        let gc = self.check_codeset(gc);
        self.attributes(&gc, style);

        // If it is a single character, write with putc to handle ACS.
        if gc.data.size == 1 {
            self.attributes(&gc, style);
            if gc.data.data[0] < 0x20 || gc.data.data[0] == 0x7f {
                return;
            }
            self.putc(gc.data.data[0]);
            return;
        }

        // Write the data.
        self.putn(&gc.data.data[..gc.data.size as usize], u32::from(gc.data.width));
    }

    /// Draws `nx` cells of row `py` of screen `s` from column `px` on
    /// the terminal at `atx`, `aty` (tmux 3.8's `tty_draw_line`). It
    /// draws all of them: a caller that may be under an overlay uses
    /// [`TtyOut::draw_line_visible`]. `overlay` says whether anything
    /// lies over the terminal at all, which keeps clears from using
    /// escape sequences.
    #[expect(clippy::too_many_arguments, reason = "the arguments of the C function")]
    pub fn draw_line(
        &mut self,
        s: &Screen,
        px: u32,
        py: u32,
        mut nx: u32,
        atx: u32,
        aty: u32,
        style: &OutStyle<'_>,
        overlay: bool,
    ) {
        // There is no point in drawing more than the end of the terminal.
        if atx >= self.st.sx {
            return;
        }
        nx = nx.min(self.st.sx - atx);
        if nx == 0 {
            return;
        }

        // Turn off cursor while redrawing and reset region and margins.
        let nocursor = self.env.nocursor;
        self.env.nocursor = true;
        let look = CursorLook::of(s);
        self.update_mode(self.st.mode, Some(&look));
        self.region_off();
        self.margin_off();

        self.default_attributes(style, 8);

        let span = Span {
            px,
            py,
            nx,
            atx,
            default_bg: style.defaults.bg,
            utf8: self.sink.utf8(),
        };
        let mut sink = OutLine {
            o: self,
            aty,
            style: *style,
            overlay,
        };
        line::draw_line(s, span, &mut sink);

        self.env.nocursor = nocursor;
        self.update_mode(self.st.mode, Some(&look));
    }

    /// Draws a line as [`TtyOut::draw_line`] does, in the parts that
    /// `overlay` leaves visible.
    #[expect(clippy::too_many_arguments, reason = "the arguments of the C function")]
    pub fn draw_line_visible(
        &mut self,
        s: &Screen,
        px: u32,
        py: u32,
        nx: u32,
        atx: u32,
        aty: u32,
        style: &OutStyle<'_>,
        overlay: Option<&dyn Overlay>,
    ) {
        let Some(overlay) = overlay else {
            self.draw_line(s, px, py, nx, atx, aty, style, false);
            return;
        };
        let mut r = VisibleRanges::new();
        overlay.visible(atx, aty, nx, &mut r);
        for ri in r.iter() {
            self.draw_line(s, px + (ri.px - atx), py, ri.nx, ri.px, aty, style, true);
        }
    }

    /// Redraws row `py` of the command's screen, in the parts that are
    /// in the client's view and that no overlay covers
    /// (`tty_draw_pane`).
    fn draw_pane(&mut self, d: &Draw<'_>, py: u32) {
        let ctx = &d.ctx;
        if !ctx.view.bigger {
            self.draw_line_visible(
                d.screen,
                0,
                py,
                ctx.pos.sx,
                ctx.place.xoff as u32,
                (ctx.place.yoff as u32).wrapping_add(py),
                &d.style,
                d.overlay,
            );
            return;
        }
        if let Some(c) = ctx.clamp_line(0, py, ctx.pos.sx) {
            self.draw_line_visible(d.screen, c.i, py, c.rx, c.x, c.ry, &d.style, d.overlay);
        }
    }

    /// Redraws the scroll region from the screen, which has the change
    /// already (`tty_redraw_region`). Used when the terminal cannot
    /// scroll a region, or the pane is not as wide as the terminal.
    fn redraw_region(&mut self, d: &Draw<'_>) -> Outcome {
        // If region is large, schedule a redraw. In most cases this is
        // likely to be followed by some more scrolling. tmux 3.8 also
        // redraws an obscured pane here, but none comes here: the screen
        // writer draws such a pane's lines itself (`write_or_redraw`).
        if d.ctx.large_region() {
            return Outcome::Redraw;
        }
        for py in d.ctx.pos.orupper..=d.ctx.pos.orlower {
            self.draw_pane(d, py);
        }
        Outcome::Done
    }

    /// Clears `nx` columns from `px` of terminal row `py`, where no
    /// overlay covers them (`tty_clear_line` with the overlay asked).
    fn clear_line_visible(&mut self, d: &Draw<'_>, py: u32, px: u32, nx: u32, bg: u32) {
        // Nothing to clear.
        if nx == 0 {
            return;
        }
        let visible = d.overlay.is_some().then(|| d.ranges(px, py, nx));
        self.clear_line(d.style.defaults, py, px, nx, bg, visible.as_ref());
    }

    /// Clears `nx` columns from `px` of row `py` of what is drawn, in
    /// the part that is in the client's view and that no overlay
    /// covers (`tty_clear_pane_line`).
    fn clear_pane_line(&mut self, d: &Draw<'_>, py: u32, px: u32, nx: u32, bg: u32) {
        let Some(c) = d.ctx.clamp_line(px, py, nx) else {
            return;
        };
        // Without an overlay all of it is visible.
        if d.overlay.is_none() {
            self.clear_line_visible(d, c.ry, c.x, c.rx, bg);
            return;
        }
        for ri in d.ranges(c.x, c.ry, c.rx).iter() {
            self.clear_line_visible(d, c.ry, ri.px, ri.nx, bg);
        }
    }

    /// Clears `nx` columns from `px` in `ny` rows from `py` of what is
    /// drawn, in the part that is in the client's view and that no
    /// overlay covers (`tty_clear_pane_area`).
    fn clear_pane_area(&mut self, d: &Draw<'_>, py: u32, ny: u32, px: u32, nx: u32, bg: u32) {
        let Some(c) = d.ctx.clamp_area(px, py, nx, ny) else {
            return;
        };
        // Nothing to clear.
        if c.rx == 0 || c.ry == 0 {
            return;
        }
        // Under an overlay no escape sequence is used, and every line
        // has its own visible parts.
        if d.overlay.is_some() {
            for yy in c.y..(c.y + c.ry) {
                self.clear_line_visible(d, yy, c.x, c.rx, bg);
            }
            return;
        }
        self.clear_area(d.style.defaults, c.y, c.ry, c.x, c.rx, bg);
    }

    /// Runs command `cmd` for the client that `d` describes.
    pub fn command(&mut self, cmd: &TtyCmd<'_>, d: &Draw<'_>) -> Outcome {
        match *cmd {
            TtyCmd::Cell { cell, invalidate } => self.cmd_cell(d, cell, invalidate),
            TtyCmd::Cells {
                cell,
                wrapped,
                data,
            } => return self.cmd_cells(d, cell, wrapped, data),
            TtyCmd::ClearCharacter { bg, n } => {
                self.default_attributes(&d.style, bg);
                self.clear_pane_line(d, d.ctx.pos.ocy, d.ctx.pos.ocx, n, bg);
            }
            TtyCmd::ScrollUp { bg, n } => return self.cmd_scrollup(d, bg, n),
            TtyCmd::ClearEndOfScreen { bg } => self.cmd_clearendofscreen(d, bg),
            TtyCmd::ClearStartOfScreen { bg } => self.cmd_clearstartofscreen(d, bg),
            TtyCmd::ClearScreen { bg } => self.cmd_clearscreen(d, bg),
            TtyCmd::InsertCharacter { bg, n } => self.cmd_shift_cells(d, bg, n, TtyCodeCode::Ich, TtyCodeCode::Ich1),
            TtyCmd::DeleteCharacter { bg, n } => self.cmd_shift_cells(d, bg, n, TtyCodeCode::Dch, TtyCodeCode::Dch1),
            TtyCmd::InsertLine { bg, n } => return self.cmd_shift_lines(d, bg, n, TtyCodeCode::Il, TtyCodeCode::Il1),
            TtyCmd::DeleteLine { bg, n } => return self.cmd_shift_lines(d, bg, n, TtyCodeCode::Dl, TtyCodeCode::Dl1),
            TtyCmd::ReverseIndex { bg } => return self.cmd_reverseindex(d, bg),
            TtyCmd::ScrollDown { bg, n } => return self.cmd_scrolldown(d, bg, n),
            TtyCmd::AlignmentTest => return self.cmd_alignmenttest(d),
            TtyCmd::SetSelection { flags, data } => self.set_selection(flags.to_bytes(), data),
            TtyCmd::RedrawLine { n } => self.cmd_redrawline(d, n),
            TtyCmd::RawString { data, .. } => {
                self.sink.must_arrive();
                self.sink.write(data);
                self.invalidate(self.env.started);
            }
        }
        Outcome::Done
    }

    /// Draws `n` cells of the cursor's row again from the screen
    /// (`tty_cmd_redrawline`).
    fn cmd_redrawline(&mut self, d: &Draw<'_>, n: u32) {
        let ctx = &d.ctx;
        if let Some(c) = ctx.clamp_line(ctx.pos.ocx, ctx.pos.ocy, n) {
            self.draw_line_visible(
                d.screen,
                ctx.pos.ocx + c.i,
                ctx.pos.ocy,
                c.rx,
                c.x,
                c.ry,
                &d.style,
                d.overlay,
            );
        }
    }

    /// Inserts or deletes `n` cells at the cursor with the terminal's
    /// capability `code` (or `code1` for one), or draws the row again
    /// (`tty_cmd_insertcharacter`, `tty_cmd_deletecharacter`).
    fn cmd_shift_cells(&mut self, d: &Draw<'_>, bg: u32, n: u32, code: TtyCodeCode, code1: TtyCodeCode) {
        let ctx = &d.ctx;
        if ctx.view.bigger
            || !self.full_width(ctx)
            || self.fake_bce(d.style.defaults, bg)
            || (!self.term.has(code) && !self.term.has(code1))
            || d.overlay.is_some()
        {
            self.draw_pane(d, ctx.pos.ocy);
            return;
        }

        self.default_attributes(&d.style, bg);

        self.cursor_pane(ctx, ctx.pos.ocx, ctx.pos.ocy);

        self.emulate_repeat(code, code1, n);
    }

    /// Inserts or deletes `n` lines at the cursor with the terminal's
    /// capability `code` (or `code1` for one), or draws the region
    /// again (`tty_cmd_insertline`, `tty_cmd_deleteline`).
    fn cmd_shift_lines(
        &mut self,
        d: &Draw<'_>,
        bg: u32,
        n: u32,
        code: TtyCodeCode,
        code1: TtyCodeCode,
    ) -> Outcome {
        let ctx = &d.ctx;
        if ctx.view.bigger
            || !self.full_width(ctx)
            || self.fake_bce(d.style.defaults, bg)
            || !self.term.has(TtyCodeCode::Csr)
            || !self.term.has(code1)
            || ctx.pos.sx == 1
            || ctx.pos.sy == 1
            || d.overlay.is_some()
        {
            return self.redraw_region(d);
        }

        self.default_attributes(&d.style, bg);

        self.region_pane(ctx, ctx.pos.orupper, ctx.pos.orlower);
        self.margin_off();
        self.cursor_pane(ctx, ctx.pos.ocx, ctx.pos.ocy);

        self.emulate_repeat(code, code1, n);
        self.st.cx = u32::MAX;
        self.st.cy = u32::MAX;
        Outcome::Done
    }

    /// Whether a scroll of the region has to be drawn from the screen:
    /// the terminal cannot scroll just these rows and columns, or
    /// something lies over them. `reverse` asks for the capabilities
    /// that scroll down.
    fn cannot_scroll(&self, d: &Draw<'_>, reverse: bool) -> bool {
        let ctx = &d.ctx;
        ctx.view.bigger
            || (!self.full_width(ctx) && !self.use_margin())
            || self.fake_bce(d.style.defaults, 8)
            || !self.term.has(TtyCodeCode::Csr)
            || (reverse && !self.term.has(TtyCodeCode::Ri) && !self.term.has(TtyCodeCode::Rin))
            || ctx.pos.sx == 1
            || ctx.pos.sy == 1
            || d.overlay.is_some()
    }

    /// Scrolls the region down one line when the cursor is at its top
    /// (`tty_cmd_reverseindex`).
    fn cmd_reverseindex(&mut self, d: &Draw<'_>, bg: u32) -> Outcome {
        let ctx = &d.ctx;
        if ctx.pos.ocy != ctx.pos.orupper {
            return Outcome::Done;
        }

        if self.cannot_scroll(d, true) {
            return self.redraw_region(d);
        }

        self.default_attributes(&d.style, bg);

        self.region_pane(ctx, ctx.pos.orupper, ctx.pos.orlower);
        self.margin_pane(ctx);
        self.cursor_pane(ctx, ctx.pos.ocx, ctx.pos.orupper);

        if self.term.has(TtyCodeCode::Ri) {
            self.putcode(TtyCodeCode::Ri);
        } else {
            self.putcode_i(TtyCodeCode::Rin, 1);
        }
        Outcome::Done
    }

    /// Scrolls the region up `n` lines (`tty_cmd_scrollup`).
    fn cmd_scrollup(&mut self, d: &Draw<'_>, bg: u32, n: u32) -> Outcome {
        let ctx = &d.ctx;
        if self.cannot_scroll(d, false) {
            return self.redraw_region(d);
        }

        self.default_attributes(&d.style, bg);

        self.region_pane(ctx, ctx.pos.orupper, ctx.pos.orlower);
        self.margin_pane(ctx);

        if n == 1 || !self.term.has(TtyCodeCode::Indn) {
            if !self.use_margin() {
                self.cursor(0, self.st.rlower);
            } else {
                self.cursor(self.st.rright, self.st.rlower);
            }
            for _ in 0..n {
                self.putc(b'\n');
            }
        } else {
            if self.st.cy == u32::MAX {
                self.cursor(0, 0);
            } else {
                self.cursor(0, self.st.cy);
            }
            self.putcode_i(TtyCodeCode::Indn, n as i32);
        }
        Outcome::Done
    }

    /// Scrolls the region down `n` lines (`tty_cmd_scrolldown`).
    fn cmd_scrolldown(&mut self, d: &Draw<'_>, bg: u32, n: u32) -> Outcome {
        let ctx = &d.ctx;
        if self.cannot_scroll(d, true) {
            return self.redraw_region(d);
        }

        self.default_attributes(&d.style, bg);

        self.region_pane(ctx, ctx.pos.orupper, ctx.pos.orlower);
        self.margin_pane(ctx);
        self.cursor_pane(ctx, ctx.pos.ocx, ctx.pos.orupper);

        if self.term.has(TtyCodeCode::Rin) {
            self.putcode_i(TtyCodeCode::Rin, n as i32);
        } else {
            for _ in 0..n {
                self.putcode(TtyCodeCode::Ri);
            }
        }
        Outcome::Done
    }

    /// Clears from the cursor to the end of the screen
    /// (`tty_cmd_clearendofscreen`).
    fn cmd_clearendofscreen(&mut self, d: &Draw<'_>, bg: u32) {
        let ctx = &d.ctx;
        self.default_attributes(&d.style, bg);

        self.region_pane(ctx, 0, ctx.pos.sy - 1);
        self.margin_off();

        self.clear_pane_area(d, ctx.pos.ocy + 1, ctx.pos.sy - ctx.pos.ocy - 1, 0, ctx.pos.sx, bg);
        self.clear_pane_line(d, ctx.pos.ocy, ctx.pos.ocx, ctx.pos.sx - ctx.pos.ocx, bg);
    }

    /// Clears from the start of the screen to the cursor
    /// (`tty_cmd_clearstartofscreen`).
    fn cmd_clearstartofscreen(&mut self, d: &Draw<'_>, bg: u32) {
        let ctx = &d.ctx;
        self.default_attributes(&d.style, bg);

        self.region_pane(ctx, 0, ctx.pos.sy - 1);
        self.margin_off();

        self.clear_pane_area(d, 0, ctx.pos.ocy, 0, ctx.pos.sx, bg);
        self.clear_pane_line(d, ctx.pos.ocy, 0, ctx.pos.ocx + 1, bg);
    }

    /// Clears the screen (`tty_cmd_clearscreen`).
    fn cmd_clearscreen(&mut self, d: &Draw<'_>, bg: u32) {
        let ctx = &d.ctx;
        self.default_attributes(&d.style, bg);

        self.region_pane(ctx, 0, ctx.pos.sy - 1);
        self.margin_off();

        self.clear_pane_area(d, 0, ctx.pos.sy, 0, ctx.pos.sx, bg);
    }

    /// Fills the screen with E (`tty_cmd_alignmenttest`).
    fn cmd_alignmenttest(&mut self, d: &Draw<'_>) -> Outcome {
        let ctx = &d.ctx;
        if ctx.view.bigger {
            return Outcome::Redraw;
        }

        self.attributes(&GRID_DEFAULT_CELL, &d.style);

        self.region_pane(ctx, 0, ctx.pos.sy - 1);
        self.margin_off();

        for j in 0..ctx.pos.sy {
            self.cursor_pane(ctx, 0, j);
            for _ in 0..ctx.pos.sx {
                self.putc(b'E');
            }
        }
        Outcome::Done
    }

    /// Draws one cell at the cursor (`tty_cmd_cell`). With
    /// `invalidate` the terminal's cursor is not trusted around it.
    fn cmd_cell(&mut self, d: &Draw<'_>, gc: &GridCell, invalidate: bool) {
        let ctx = &d.ctx;
        let s = d.screen;
        let width = u32::from(gc.data.width);

        // The place on the terminal. It is only used when the cell is
        // in the client's view, and wraps as C's does when it is not.
        let (px, py) = ctx.on_client(ctx.pos.ocx, ctx.pos.ocy);
        if !ctx.is_visible(ctx.pos.ocx, ctx.pos.ocy, 1, 1) || (width == 1 && !d.shows(px, py)) {
            return;
        }

        // Handle partially obstructed wide characters.
        if width > 1 && d.ranges(px, py, width).columns() < width {
            // As tmux 3.8: the cells at the screen's cursor, drawn whole.
            self.draw_line(s, s.cx, s.cy, width, px, py, &d.style, d.overlay.is_some());
            return;
        }

        if px > self.st.sx - 1 && ctx.pos.ocy == ctx.pos.orlower && self.full_width(ctx) {
            self.region_pane(ctx, ctx.pos.orupper, ctx.pos.orlower);
        }

        self.margin_off();
        if invalidate {
            self.invalidate(self.env.started);
        }
        self.cursor_pane_unless_wrap(ctx, ctx.pos.ocx, ctx.pos.ocy, false);

        self.cell(gc, &d.style);

        if invalidate {
            self.invalidate(self.env.started);
        }
    }

    /// Draws a run of characters in one style at the cursor
    /// (`tty_cmd_cells`). `wrapped` says the run continues a line that
    /// wrapped.
    fn cmd_cells(&mut self, d: &Draw<'_>, gc: &GridCell, wrapped: bool, data: &[u8]) -> Outcome {
        let ctx = &d.ctx;
        let num = data.len() as u32;

        if !ctx.is_visible(ctx.pos.ocx, ctx.pos.ocy, num, 1) {
            return Outcome::Done;
        }

        let px = (ctx.place.xoff as u32).wrapping_add(ctx.pos.ocx);
        let py = (ctx.place.yoff as u32).wrapping_add(ctx.pos.ocy);
        if ctx.view.bigger && (px < ctx.view.ox || px.wrapping_add(num) > ctx.view.ox.wrapping_add(ctx.view.sx)) {
            if !wrapped
                || !self.full_width(ctx)
                || self.term.flags.intersects(TermFlags::TERM_NOAM)
                || px != 0
                || py != self.st.cy.wrapping_add(1)
                || self.st.cx < self.st.sx
                || self.st.cy == self.st.rlower
            {
                self.draw_pane(d, ctx.pos.ocy);
                return Outcome::Done;
            }
            return Outcome::Redraw;
        }

        self.margin_off();
        self.cursor_pane_unless_wrap(ctx, ctx.pos.ocx, ctx.pos.ocy, wrapped);
        self.attributes(gc, &d.style);

        // This runs for every run of text. Without an overlay the run
        // is written whole.
        if d.overlay.is_none() {
            self.cursor_pane_unless_wrap(ctx, ctx.pos.ocx, ctx.pos.ocy, wrapped);
            self.putn(data, num);
            return Outcome::Done;
        }

        // Get tty position from pane position for overlay check.
        let (px, py) = ctx.on_client(ctx.pos.ocx, ctx.pos.ocy);

        for ri in d.ranges(px, py, num).iter().filter(|ri| ri.nx != 0) {
            // Convert back to pane position for printing.
            let cx = ri.px.wrapping_sub(ctx.place.xoff as u32).wrapping_add(ctx.view.ox);
            self.cursor_pane_unless_wrap(ctx, cx, ctx.pos.ocy, wrapped);
            let from = (ri.px - px) as usize;
            self.putn(&data[from..from + ri.nx as usize], ri.nx);
        }
        Outcome::Done
    }

    /// Sets the clipboards that `flags` names to `data`, on a
    /// terminal that can (`tty_set_selection`).
    pub fn set_selection(&mut self, flags: &[u8], data: &[u8]) {
        if !self.env.started {
            return;
        }
        if !self.term.has(TtyCodeCode::Ms) {
            return;
        }

        let encoded = b64_encode(data);
        self.sink.must_arrive();
        self.putcode_ss(TtyCodeCode::Ms, flags, &encoded);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tty::ClientView;
    use crate::screen::writer::TtyPos;
    use crate::screen::writer::testing::screen;
    use crate::tty::out::tests::{Bytes, plain, state, term};
    use crate::tty::out::{DrawPlace, TtyEnv, TtyState};
    use crate::tty::term::desc::Term;

    /// A terminal with what the commands prefer: the test terminal of
    /// the writer with inserts, deletes and reverse scrolls.
    fn full(without: &[&str]) -> Term {
        let more = [
            "ich=\\E[%p1%d@",
            "ich1=\\E[@",
            "il=\\E[%p1%dL",
            "il1=\\E[L",
            "dl=\\E[%p1%dM",
            "dl1=\\E[M",
            "ri=\\EM",
            "rin=\\E[%p1%dT",
            "Ms=\\E]52;%p1%s;%p2%s\\a",
        ];
        let more: Vec<&str> = more
            .into_iter()
            .filter(|cap| !without.contains(&cap.split('=').next().unwrap_or("")))
            .collect();
        term(without, &more.join(":"))
    }

    /// The same with left and right margins.
    fn margins() -> Term {
        term(
            &[],
            "ri=\\EM:rin=\\E[%p1%dT:Cmg=\\E[%i%p1%d;%p2%ds:Clmg=\\E[s:Enmg=\\E[?69h:Dsmg=\\E[?69l",
        )
    }

    /// An overlay of 10 by 3 cells at column 5, row 1.
    struct Box10;

    impl Overlay for Box10 {
        fn visible(&self, px: u32, py: u32, nx: u32, r: &mut VisibleRanges) {
            r.set_around_overlay((5, 1, 10, 3), px, py, nx);
        }
    }

    /// A screen of 80 by 24 as wide as the terminal, under no status
    /// line, with the cursor at `ocx`, `ocy`.
    fn whole(ocx: u32, ocy: u32) -> TtyCtx {
        TtyCtx {
            pos: TtyPos { ocx, ocy, orupper: 0, orlower: 23, sx: 80, sy: 24 },
            place: DrawPlace::default(),
            view: ClientView { sx: 80, sy: 24, ..ClientView::default() },
        }
    }

    /// The right pane of a split: 39 by 24 at column 41.
    fn right(ocx: u32, ocy: u32) -> TtyCtx {
        let mut ctx = whole(ocx, ocy);
        ctx.pos.sx = 39;
        ctx.place = DrawPlace { xoff: 41, rxoff: 41, ..DrawPlace::default() };
        ctx
    }

    /// A screen with a line of text on every row: row 3 is "row 3...".
    fn rows(sx: u32, sy: u32) -> Screen {
        let mut s = screen(sx, sy);
        (s.ccolour, s.default_ccolour) = (-1, -1);
        for y in 0..sy {
            for (x, &b) in format!("row {y}").as_bytes().iter().enumerate() {
                let mut gc = GRID_DEFAULT_CELL;
                gc.data = Utf8Data::single(b);
                s.grid.view_set_cell(x as u32, y, &gc);
            }
        }
        s
    }

    /// Runs `cmd` and returns what was written, readable, and the
    /// outcome.
    fn run_on(
        st: &mut TtyState,
        term: &Term,
        s: &Screen,
        ctx: TtyCtx,
        overlay: Option<&dyn Overlay>,
        cmd: TtyCmd<'_>,
    ) -> (String, Outcome) {
        let mut sink = Bytes::default();
        let draw = Draw {
            ctx,
            style: plain(),
            screen: s,
            overlay,
        };
        let env = TtyEnv {
            started: true,
            ..TtyEnv::default()
        };
        let outcome = TtyOut {
            st,
            term,
            env,
            sink: &mut sink,
        }
        .command(&cmd, &draw);
        let text = String::from_utf8_lossy(&sink.out)
            .replace('\x1b', "^[")
            .replace('\r', "\\r")
            .replace('\n', "\\n")
            .replace('\x08', "\\b")
            .replace('\x07', "\\a");
        (text, outcome)
    }

    /// Runs `cmd` on a fresh terminal state over a screen of rows.
    fn run(term: &Term, ctx: TtyCtx, overlay: Option<&dyn Overlay>, cmd: TtyCmd<'_>) -> (String, Outcome) {
        run_on(&mut state(), term, &rows(ctx.pos.sx, ctx.pos.sy), ctx, overlay, cmd)
    }

    const SCROLL_UP: TtyCmd<'static> = TtyCmd::ScrollUp { bg: 8, n: 1 };
    /// What redrawing rows 1 to 4 of the right pane writes.
    const RIGHT_ROWS: &str =
        "^[[?25l^[[2;42Hrow 1^[[K^[[3;42Hrow 2^[[K^[[4;42Hrow 3^[[K^[[5;42Hrow 4^[[K";

    /// What puts a terminal into a known state (`TtyOut::invalidate`):
    /// styles and mouse modes off, the cursor shown and at home, no
    /// region.
    const KNOWN: &str = "^[[m^[[?25h^[[?1006l^[[?1000l^[[?1002l^[[?1003l^[[1;1H^[[1;24r";

    /// A region of rows 1 to 4, small enough to be drawn line by line.
    fn small(ctx: TtyCtx) -> TtyCtx {
        TtyCtx { pos: TtyPos { orupper: 1, orlower: 4, ..ctx.pos }, ..ctx }
    }

    #[test]
    fn text_goes_to_its_place_on_the_terminal() {
        let t = full(&[]);
        let gc = GRID_DEFAULT_CELL;
        let cells = TtyCmd::Cells {
            cell: &gc,
            wrapped: false,
            data: b"hello world",
        };
        assert_eq!(run(&t, whole(3, 2), None, cells).0, "^[[3;4Hhello world");
        assert_eq!(run(&t, right(3, 2), None, cells).0, "^[[3;45Hhello world");
        // Under a status line at the top the pane is a row lower.
        let mut under = whole(3, 2);
        under.place.yoff = 1;
        assert_eq!(run(&t, under, None, cells).0, "^[[4;4Hhello world");
        // Only what an overlay leaves is written: columns 0 to 4.
        assert_eq!(run(&t, whole(0, 2), Some(&Box10), cells).0, "^[[2Bhello");
        // And both sides of it.
        let long = TtyCmd::Cells {
            cell: &gc,
            wrapped: false,
            data: b"0123456789abcdefgh",
        };
        assert_eq!(run(&t, whole(0, 2), Some(&Box10), long).0, "^[[2B01234^[[10Cfgh");
    }

    #[test]
    fn text_that_continues_a_wrapped_line_needs_no_move() {
        let t = full(&[]);
        let gc = GRID_DEFAULT_CELL;
        let s = rows(80, 24);
        let mut st = state();
        (st.cx, st.cy) = (80, 1);
        let wrapped = TtyCmd::Cells {
            cell: &gc,
            wrapped: true,
            data: b"more",
        };
        assert_eq!(run_on(&mut st, &t, &s, whole(0, 2), None, wrapped).0, "more");
        (st.cx, st.cy) = (80, 1);
        let plain = TtyCmd::Cells {
            cell: &gc,
            wrapped: false,
            data: b"more",
        };
        assert_eq!(run_on(&mut st, &t, &s, whole(0, 2), None, plain).0, "^[[3;1Hmore");
    }

    #[test]
    fn text_in_a_bigger_window_is_cut_to_the_view() {
        let t = full(&[]);
        let gc = GRID_DEFAULT_CELL;
        let cells = TtyCmd::Cells {
            cell: &gc,
            wrapped: false,
            data: b"hello world",
        };
        // The client shows window columns 5 to 44.
        let mut view = whole(10, 2);
        view.view.bigger = true;
        view.view.ox = 5;
        view.view.sx = 40;
        // All of the run is in the view.
        assert_eq!(run(&t, view, None, cells).0, "^[[3;6Hhello world");
        // None of it is.
        let away = TtyCtx { view: ClientView { ox: 40, ..view.view }, ..view };
        assert_eq!(run(&t, away, None, cells), (String::new(), Outcome::Done));
        // A part of it is: the row is drawn again from the screen.
        let (text, outcome) = run(&t, TtyCtx { pos: TtyPos { ocx: 0, ..view.pos }, ..view }, None, cells);
        assert_eq!(outcome, Outcome::Done);
        assert_eq!(text, "^[[?25l^[[3;40H^[[1K");
        // A wrapped run that the terminal would have wrapped by itself
        // cannot be drawn like that: everything is drawn again.
        let s = rows(80, 24);
        let mut st = state();
        (st.cx, st.cy) = (80, 1);
        let wrapped = TtyCmd::Cells {
            cell: &gc,
            wrapped: true,
            data: b"hello world",
        };
        let mut wide = whole(0, 2);
        wide.view.bigger = true;
        wide.view.sx = 5;
        assert_eq!(
            run_on(&mut st, &t, &s, wide, None, wrapped),
            (String::new(), Outcome::Redraw)
        );
    }

    #[test]
    fn one_cell_is_written_or_hidden() {
        let t = full(&[]);
        let mut gc = GRID_DEFAULT_CELL;
        gc.data = Utf8Data::single(b'x');
        let cell = TtyCmd::Cell {
            cell: &gc,
            invalidate: false,
        };
        assert_eq!(run(&t, whole(3, 2), None, cell).0, "^[[3;4Hx");
        // Under the overlay nothing is written.
        assert_eq!(run(&t, whole(6, 2), Some(&Box10), cell).0, "");
        // Outside the client's view neither.
        let mut view = whole(3, 2);
        view.view.bigger = true;
        view.view.ox = 5;
        view.view.sx = 40;
        assert_eq!(run(&t, view, None, cell).0, "");
        // A wide character that the overlay covers half of is drawn
        // from the screen, as far as it shows.
        let mut wide = GRID_DEFAULT_CELL;
        wide.data = Utf8Data::new(*b"\xe4\xb8\x80\0", 3, 3, 2);
        let cell = TtyCmd::Cell {
            cell: &wide,
            invalidate: false,
        };
        assert_eq!(run(&t, whole(40, 2), None, cell).0, "^[[3;41H\u{4e00}");
        let (text, _) = run(&t, whole(4, 2), Some(&Box10), cell);
        assert!(text.starts_with("^[[?25l"), "{text}");
        assert!(!text.contains('\u{4e00}'), "{text}");
    }

    #[test]
    fn a_cell_that_changed_width_resets_the_terminal_around_it() {
        let t = full(&[]);
        let mut gc = GRID_DEFAULT_CELL;
        gc.data = Utf8Data::single(b'x');
        let cell = TtyCmd::Cell {
            cell: &gc,
            invalidate: true,
        };
        assert_eq!(run(&t, whole(3, 2), None, cell).0, format!("{KNOWN}^[[3;4Hx{KNOWN}"));
    }

    #[test]
    fn clearing_uses_the_shortest_sequence_the_terminal_has() {
        let t = full(&[]);
        let clear = TtyCmd::ClearCharacter { bg: 8, n: 5 };
        assert_eq!(run(&t, whole(3, 2), None, clear).0, "^[[3;4H^[[5X");
        assert_eq!(run(&t, right(3, 2), None, clear).0, "^[[3;45H^[[5X");
        // Without the capability, or under an overlay, spaces. The
        // overlay covers columns 5 to 14.
        assert_eq!(run(&full(&["ech"]), whole(3, 2), None, clear).0, "^[[3;4H     ");
        assert_eq!(run(&t, whole(3, 2), Some(&Box10), clear).0, "^[[3;4H  ");

        let screen = TtyCmd::ClearScreen { bg: 8 };
        assert_eq!(run(&t, whole(3, 2), None, screen).0, "^[[J");
        // A pane's rows are scrolled away where the terminal has
        // margins, and cleared one by one where it has not.
        assert_eq!(run(&margins(), right(3, 2), None, screen).0, "^[[1;24r^[[42;80s^[[24S");
        let (text, _) = run(&t, right(3, 2), None, screen);
        assert_eq!(text, format!("^[[41C^[[K{}", "\\n^[[K".repeat(23)));

        let end = TtyCmd::ClearEndOfScreen { bg: 8 };
        assert_eq!(run(&t, whole(3, 2), None, end).0, "^[[3B^[[J^[[3;4H^[[K");
        let start = TtyCmd::ClearStartOfScreen { bg: 8 };
        assert_eq!(run(&t, whole(3, 2), None, start).0, "^[[K\\r\\n^[[K^[[3;4H^[[1K");
        // On the first row there is nothing above to clear.
        assert_eq!(run(&t, whole(3, 0), None, start).0, "^[[3C^[[1K");
    }

    #[test]
    fn clearing_with_a_colour_needs_bce() {
        let clear = TtyCmd::ClearCharacter { bg: 1, n: 3 };
        assert_eq!(run(&full(&[]), whole(3, 2), None, clear).0, "^[[41m^[[3;4H^[[3X");
        assert_eq!(run(&full(&["bce"]), whole(3, 2), None, clear).0, "^[[41m^[[3;4H   ");
    }

    #[test]
    fn cells_are_inserted_and_deleted_only_in_a_full_width_pane() {
        let t = full(&[]);
        let insert = TtyCmd::InsertCharacter { bg: 8, n: 2 };
        let delete = TtyCmd::DeleteCharacter { bg: 8, n: 1 };
        assert_eq!(run(&t, whole(3, 2), None, insert).0, "^[[3;4H^[[2@");
        assert_eq!(run(&t, whole(3, 2), None, delete).0, "^[[3;4H^[[1P");
        // The single form is repeated where there is no count.
        assert_eq!(run(&full(&["ich"]), whole(3, 2), None, insert).0, "^[[3;4H^[[@^[[@");
        // Otherwise the row is drawn again: in a split, without the
        // capability, under an overlay.
        let row = "^[[?25l^[[3;42Hrow 2^[[K";
        assert_eq!(run(&t, right(3, 2), None, insert).0, row);
        assert_eq!(run(&t, right(3, 2), None, delete).0, row);
        assert_eq!(
            run(&full(&["dch", "dch1"]), whole(3, 2), None, delete).0,
            "^[[?25l^[[2Brow 2^[[K"
        );
        let (text, _) = run(&t, whole(3, 2), Some(&Box10), insert);
        assert!(text.starts_with("^[[?25l^[[2Brow 2^[[10C "), "{text}");
    }

    #[test]
    fn lines_are_inserted_and_deleted_in_the_region() {
        let t = full(&[]);
        let insert = TtyCmd::InsertLine { bg: 8, n: 2 };
        let delete = TtyCmd::DeleteLine { bg: 8, n: 1 };
        let mut st = state();
        let s = rows(80, 24);
        assert_eq!(
            run_on(&mut st, &t, &s, small(whole(3, 2)), None, insert).0,
            "^[[2;5r^[[3;4H^[[2L"
        );
        // Where the cursor is after it is not known.
        assert_eq!((st.cx, st.cy), (u32::MAX, u32::MAX));
        assert_eq!(run(&t, small(whole(3, 2)), None, delete).0, "^[[2;5r^[[3;4H^[[1M");
        // A small region is drawn again where the terminal cannot do
        // it: in a split, without csr or the capability.
        assert_eq!(run(&t, small(right(3, 2)), None, insert), (RIGHT_ROWS.into(), Outcome::Done));
        for without in ["csr", "il1"] {
            let (text, outcome) = run(&full(&[without]), small(whole(3, 2)), None, insert);
            assert!(text.starts_with("^[[?25l\\r\\nrow 1"), "{without}: {text}");
            assert_eq!(outcome, Outcome::Done);
        }
        // A large one is left to a redraw of everything.
        assert_eq!(run(&t, right(3, 2), None, insert), (String::new(), Outcome::Redraw));
        assert_eq!(run(&t, whole(3, 2), Some(&Box10), delete), (String::new(), Outcome::Redraw));
    }

    #[test]
    fn a_region_scrolls_up_with_line_feeds_or_a_count() {
        let t = full(&[]);
        assert_eq!(run(&t, whole(3, 2), None, SCROLL_UP).0, "^[[24d\\n");
        assert_eq!(run(&t, small(whole(3, 2)), None, SCROLL_UP).0, "^[[2;5r^[[5;1H\\n");
        let three = TtyCmd::ScrollUp { bg: 8, n: 3 };
        assert_eq!(run(&t, whole(3, 2), None, three).0, "^[[3S");
        assert_eq!(run(&full(&["indn"]), whole(3, 2), None, three).0, "^[[24d\\n\\n\\n");
    }

    #[test]
    fn a_pane_scrolls_with_margins_or_is_drawn_again() {
        let t = full(&[]);
        // With margins the terminal scrolls just the pane's columns,
        // from the right end of the region's last row.
        assert_eq!(
            run(&margins(), right(3, 2), None, SCROLL_UP).0,
            "^[[1;24r^[[42;80s^[[24;80H\\n"
        );
        // Without them a small region is drawn again line by line, and
        // a large one left to a redraw.
        assert_eq!(run(&t, small(right(3, 2)), None, SCROLL_UP), (RIGHT_ROWS.into(), Outcome::Done));
        assert_eq!(run(&t, right(3, 2), None, SCROLL_UP), (String::new(), Outcome::Redraw));
        // The same without csr, under an overlay, and for a screen of
        // one column or one row.
        assert_eq!(run(&full(&["csr"]), whole(3, 2), None, SCROLL_UP).1, Outcome::Redraw);
        assert_eq!(run(&t, whole(3, 2), Some(&Box10), SCROLL_UP).1, Outcome::Redraw);
        let mut column = whole(0, 2);
        column.pos.sx = 1;
        assert_eq!(run(&t, column, None, SCROLL_UP).1, Outcome::Redraw);
        // In a window bigger than the client too.
        let mut view = whole(3, 2);
        view.view.bigger = true;
        assert_eq!(run(&t, view, None, SCROLL_UP).1, Outcome::Redraw);
    }

    #[test]
    fn a_region_scrolls_down_with_the_cursor_at_its_top() {
        let t = full(&[]);
        let down = TtyCmd::ScrollDown { bg: 8, n: 2 };
        assert_eq!(run(&t, small(whole(3, 2)), None, down).0, "^[[2;5r^[[2;4H^[[2T");
        assert_eq!(run(&full(&["rin"]), small(whole(3, 2)), None, down).0, "^[[2;5r^[[2;4H^[M^[M");
        assert_eq!(
            run(&margins(), right(3, 2), None, down).0,
            "^[[1;24r^[[42;80s^[[1;45H^[[2T"
        );
        assert_eq!(run(&full(&["ri", "rin"]), whole(3, 2), None, down).1, Outcome::Redraw);

        // A reverse index scrolls only on the region's first row.
        let index = TtyCmd::ReverseIndex { bg: 8 };
        assert_eq!(run(&t, whole(3, 2), None, index), (String::new(), Outcome::Done));
        assert_eq!(run(&t, whole(3, 0), None, index).0, "^[[3C^[M");
        assert_eq!(run(&full(&["ri"]), whole(3, 0), None, index).0, "^[[3C^[[1T");
        assert_eq!(run(&t, right(3, 0), None, index).1, Outcome::Redraw);
    }

    #[test]
    fn part_of_a_row_is_drawn_again_from_the_screen() {
        let t = full(&[]);
        let redraw = TtyCmd::RedrawLine { n: 5 };
        // Columns 3 to 7 of "row 2".
        assert_eq!(run(&t, whole(3, 2), None, redraw).0, "^[[?25l^[[3;4H 2   ");
        assert_eq!(run(&t, right(3, 2), None, redraw).0, "^[[?25l^[[3;45H 2   ");
        // The overlay starts at column 5.
        assert_eq!(run(&t, whole(3, 2), Some(&Box10), redraw).0, "^[[?25l^[[3;4H 2");
    }

    #[test]
    fn the_alignment_test_fills_the_screen() {
        let t = full(&[]);
        let ctx = TtyCtx {
            pos: TtyPos { sx: 3, sy: 2, orlower: 1, ..whole(0, 0).pos },
            place: DrawPlace { xoff: 10, rxoff: 10, ..DrawPlace::default() },
            ..whole(0, 0)
        };
        assert_eq!(
            run(&t, ctx, None, TtyCmd::AlignmentTest).0,
            "^[[1;2r^[[1;11HEEE^[[2;11HEEE"
        );
        let view = TtyCtx { view: ClientView { bigger: true, ..ctx.view }, ..ctx };
        assert_eq!(
            run(&t, view, None, TtyCmd::AlignmentTest),
            (String::new(), Outcome::Redraw)
        );
    }

    #[test]
    fn the_clipboard_and_raw_strings_must_arrive() {
        let t = full(&[]);
        let s = rows(80, 24);
        let draw = Draw {
            ctx: whole(0, 0),
            style: plain(),
            screen: &s,
            overlay: None,
        };
        let run = |term: &Term, started: bool, cmd: TtyCmd<'_>| {
            let mut sink = Bytes::default();
            let mut st = state();
            let env = TtyEnv {
                started,
                ..TtyEnv::default()
            };
            let _ = TtyOut {
                st: &mut st,
                term,
                env,
                sink: &mut sink,
            }
            .command(&cmd, &draw);
            (String::from_utf8_lossy(&sink.out).replace('\x1b', "^[").replace('\x07', "\\a"), sink.must_arrive)
        };
        let set = TtyCmd::SetSelection {
            flags: c"c",
            data: b"Ma",
        };
        assert_eq!(run(&t, true, set), ("^[]52;c;TWE=\\a".to_string(), true));
        // Not on a terminal that is not in use or has no clipboard.
        assert_eq!(run(&t, false, set), (String::new(), false));
        assert_eq!(run(&full(&["Ms"]), true, set), (String::new(), false));

        // A raw string goes out as it is, and after it nothing is
        // known about the terminal: it is put into a known state.
        let raw = TtyCmd::RawString {
            data: b"\x1b]0;title\x07",
            allow_invisible_panes: false,
        };
        assert_eq!(run(&t, true, raw), (format!("^[]0;title\\a{KNOWN}"), true));
    }
}
