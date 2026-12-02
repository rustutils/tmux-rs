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

use crate::compat::b64::b64_encode;
use tmux_grid::{GRID_DEFAULT_CELL, GridAttr, GridCell, GridFlag};
use tmux_utf8::{UTF8_SIZE, Utf8Data};

use crate::screen_writer::TtyCmd;
use crate::tty_acs::acs_reverse_get;
use crate::tty_draw::line::{self, LineSink, Span};
use crate::tty_out::{CursorLook, OutStyle, TtyCtx, TtyOut, TtySink};
use crate::window_visible::VisibleRanges;
use crate::{screen, term_flags, tty_code_code};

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
    pub screen: &'a screen,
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

    fn clear(&mut self, style: &GridCell, x: u32, n: u32, bg: i32, wrapped: bool) {
        self.o.attributes(style, &self.style);
        self.o
            .line_clear(x, self.aty, n, self.style.defaults, bg as u32, wrapped, self.overlay);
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
        if self.term.flags.intersects(term_flags::TERM_NOAM)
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
        s: &screen,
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
        s: &screen,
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
        if !ctx.bigger {
            self.draw_line_visible(
                d.screen,
                0,
                py,
                ctx.sx,
                ctx.xoff,
                ctx.yoff + py,
                &d.style,
                d.overlay,
            );
            return;
        }
        if let Some(c) = ctx.clamp_line(0, py, ctx.sx) {
            self.draw_line_visible(d.screen, c.i, py, c.rx, c.x, c.ry, &d.style, d.overlay);
        }
    }

    /// Redraws the scroll region from the screen, which has the change
    /// already (`tty_redraw_region`). Used when the terminal cannot
    /// scroll a region, or the pane is not as wide as the terminal.
    fn redraw_region(&mut self, d: &Draw<'_>) -> Outcome {
        // If region is large, schedule a redraw. In most cases this is
        // likely to be followed by some more scrolling.
        if d.ctx.large_region() {
            return Outcome::Redraw;
        }
        for py in d.ctx.orupper..=d.ctx.orlower {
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
        use tty_code_code::*;
        match *cmd {
            TtyCmd::Cell { cell, invalidate } => self.cmd_cell(d, cell, invalidate),
            TtyCmd::Cells {
                cell,
                wrapped,
                data,
            } => return self.cmd_cells(d, cell, wrapped, data),
            TtyCmd::ClearCharacter { bg, n } => {
                self.default_attributes(&d.style, bg);
                self.clear_pane_line(d, d.ctx.ocy, d.ctx.ocx, n, bg);
            }
            TtyCmd::ScrollUp { bg, n } => return self.cmd_scrollup(d, bg, n),
            TtyCmd::ClearEndOfScreen { bg } => self.cmd_clearendofscreen(d, bg),
            TtyCmd::ClearStartOfScreen { bg } => self.cmd_clearstartofscreen(d, bg),
            TtyCmd::ClearScreen { bg } => self.cmd_clearscreen(d, bg),
            TtyCmd::InsertCharacter { bg, n } => self.cmd_shift_cells(d, bg, n, TTYC_ICH, TTYC_ICH1),
            TtyCmd::DeleteCharacter { bg, n } => self.cmd_shift_cells(d, bg, n, TTYC_DCH, TTYC_DCH1),
            TtyCmd::InsertLine { bg, n } => return self.cmd_shift_lines(d, bg, n, TTYC_IL, TTYC_IL1),
            TtyCmd::DeleteLine { bg, n } => return self.cmd_shift_lines(d, bg, n, TTYC_DL, TTYC_DL1),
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
        if let Some(c) = ctx.clamp_line(ctx.ocx, ctx.ocy, n) {
            self.draw_line_visible(
                d.screen,
                ctx.ocx + c.i,
                ctx.ocy,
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
    fn cmd_shift_cells(&mut self, d: &Draw<'_>, bg: u32, n: u32, code: tty_code_code, code1: tty_code_code) {
        let ctx = &d.ctx;
        if ctx.bigger
            || !self.full_width(ctx)
            || self.fake_bce(d.style.defaults, bg)
            || (!self.term.has(code) && !self.term.has(code1))
            || d.overlay.is_some()
        {
            self.draw_pane(d, ctx.ocy);
            return;
        }

        self.default_attributes(&d.style, bg);

        self.cursor_pane(ctx, ctx.ocx, ctx.ocy);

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
        code: tty_code_code,
        code1: tty_code_code,
    ) -> Outcome {
        let ctx = &d.ctx;
        if ctx.bigger
            || !self.full_width(ctx)
            || self.fake_bce(d.style.defaults, bg)
            || !self.term.has(tty_code_code::TTYC_CSR)
            || !self.term.has(code1)
            || ctx.sx == 1
            || ctx.sy == 1
            || d.overlay.is_some()
        {
            return self.redraw_region(d);
        }

        self.default_attributes(&d.style, bg);

        self.region_pane(ctx, ctx.orupper, ctx.orlower);
        self.margin_off();
        self.cursor_pane(ctx, ctx.ocx, ctx.ocy);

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
        use tty_code_code::*;
        let ctx = &d.ctx;
        ctx.bigger
            || (!self.full_width(ctx) && !self.use_margin())
            || self.fake_bce(d.style.defaults, 8)
            || !self.term.has(TTYC_CSR)
            || (reverse && !self.term.has(TTYC_RI) && !self.term.has(TTYC_RIN))
            || ctx.sx == 1
            || ctx.sy == 1
            || d.overlay.is_some()
    }

    /// Scrolls the region down one line when the cursor is at its top
    /// (`tty_cmd_reverseindex`).
    fn cmd_reverseindex(&mut self, d: &Draw<'_>, bg: u32) -> Outcome {
        use tty_code_code::*;
        let ctx = &d.ctx;
        if ctx.ocy != ctx.orupper {
            return Outcome::Done;
        }

        if self.cannot_scroll(d, true) {
            return self.redraw_region(d);
        }

        self.default_attributes(&d.style, bg);

        self.region_pane(ctx, ctx.orupper, ctx.orlower);
        self.margin_pane(ctx);
        self.cursor_pane(ctx, ctx.ocx, ctx.orupper);

        if self.term.has(TTYC_RI) {
            self.putcode(TTYC_RI);
        } else {
            self.putcode_i(TTYC_RIN, 1);
        }
        Outcome::Done
    }

    /// Scrolls the region up `n` lines (`tty_cmd_scrollup`).
    fn cmd_scrollup(&mut self, d: &Draw<'_>, bg: u32, n: u32) -> Outcome {
        use tty_code_code::*;
        let ctx = &d.ctx;
        if self.cannot_scroll(d, false) {
            return self.redraw_region(d);
        }

        self.default_attributes(&d.style, bg);

        self.region_pane(ctx, ctx.orupper, ctx.orlower);
        self.margin_pane(ctx);

        if n == 1 || !self.term.has(TTYC_INDN) {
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
            self.putcode_i(TTYC_INDN, n as i32);
        }
        Outcome::Done
    }

    /// Scrolls the region down `n` lines (`tty_cmd_scrolldown`).
    fn cmd_scrolldown(&mut self, d: &Draw<'_>, bg: u32, n: u32) -> Outcome {
        use tty_code_code::*;
        let ctx = &d.ctx;
        if self.cannot_scroll(d, true) {
            return self.redraw_region(d);
        }

        self.default_attributes(&d.style, bg);

        self.region_pane(ctx, ctx.orupper, ctx.orlower);
        self.margin_pane(ctx);
        self.cursor_pane(ctx, ctx.ocx, ctx.orupper);

        if self.term.has(TTYC_RIN) {
            self.putcode_i(TTYC_RIN, n as i32);
        } else {
            for _ in 0..n {
                self.putcode(TTYC_RI);
            }
        }
        Outcome::Done
    }

    /// Clears from the cursor to the end of the screen
    /// (`tty_cmd_clearendofscreen`).
    fn cmd_clearendofscreen(&mut self, d: &Draw<'_>, bg: u32) {
        let ctx = &d.ctx;
        self.default_attributes(&d.style, bg);

        self.region_pane(ctx, 0, ctx.sy - 1);
        self.margin_off();

        self.clear_pane_area(d, ctx.ocy + 1, ctx.sy - ctx.ocy - 1, 0, ctx.sx, bg);
        self.clear_pane_line(d, ctx.ocy, ctx.ocx, ctx.sx - ctx.ocx, bg);
    }

    /// Clears from the start of the screen to the cursor
    /// (`tty_cmd_clearstartofscreen`).
    fn cmd_clearstartofscreen(&mut self, d: &Draw<'_>, bg: u32) {
        let ctx = &d.ctx;
        self.default_attributes(&d.style, bg);

        self.region_pane(ctx, 0, ctx.sy - 1);
        self.margin_off();

        self.clear_pane_area(d, 0, ctx.ocy, 0, ctx.sx, bg);
        self.clear_pane_line(d, ctx.ocy, 0, ctx.ocx + 1, bg);
    }

    /// Clears the screen (`tty_cmd_clearscreen`).
    fn cmd_clearscreen(&mut self, d: &Draw<'_>, bg: u32) {
        let ctx = &d.ctx;
        self.default_attributes(&d.style, bg);

        self.region_pane(ctx, 0, ctx.sy - 1);
        self.margin_off();

        self.clear_pane_area(d, 0, ctx.sy, 0, ctx.sx, bg);
    }

    /// Fills the screen with E (`tty_cmd_alignmenttest`).
    fn cmd_alignmenttest(&mut self, d: &Draw<'_>) -> Outcome {
        let ctx = &d.ctx;
        if ctx.bigger {
            return Outcome::Redraw;
        }

        self.attributes(&GRID_DEFAULT_CELL, &d.style);

        self.region_pane(ctx, 0, ctx.sy - 1);
        self.margin_off();

        for j in 0..ctx.sy {
            self.cursor_pane(ctx, 0, j);
            for _ in 0..ctx.sx {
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
        let px = (ctx.xoff + ctx.ocx).wrapping_sub(ctx.wox);
        let py = (ctx.yoff + ctx.ocy).wrapping_sub(ctx.woy);
        if !ctx.is_visible(ctx.ocx, ctx.ocy, 1, 1) || (width == 1 && !d.shows(px, py)) {
            return;
        }

        // Handle partially obstructed wide characters.
        if width > 1 && d.ranges(px, py, width).columns() < width {
            // As tmux 3.8: the cells at the screen's cursor, drawn whole.
            self.draw_line(s, s.cx, s.cy, width, px, py, &d.style, d.overlay.is_some());
            return;
        }

        if px > self.st.sx - 1 && ctx.ocy == ctx.orlower && self.full_width(ctx) {
            self.region_pane(ctx, ctx.orupper, ctx.orlower);
        }

        self.margin_off();
        if invalidate {
            self.invalidate(self.env.started);
        }
        self.cursor_pane_unless_wrap(ctx, ctx.ocx, ctx.ocy, false);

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

        if !ctx.is_visible(ctx.ocx, ctx.ocy, num, 1) {
            return Outcome::Done;
        }

        if ctx.bigger && (ctx.xoff + ctx.ocx < ctx.wox || ctx.xoff + ctx.ocx + num > ctx.wox + ctx.wsx) {
            if !wrapped
                || !self.full_width(ctx)
                || self.term.flags.intersects(term_flags::TERM_NOAM)
                || ctx.xoff + ctx.ocx != 0
                || ctx.yoff + ctx.ocy != self.st.cy.wrapping_add(1)
                || self.st.cx < self.st.sx
                || self.st.cy == self.st.rlower
            {
                self.draw_pane(d, ctx.ocy);
                return Outcome::Done;
            }
            return Outcome::Redraw;
        }

        self.margin_off();
        self.cursor_pane_unless_wrap(ctx, ctx.ocx, ctx.ocy, wrapped);
        self.attributes(gc, &d.style);

        // This runs for every run of text. Without an overlay the run
        // is written whole.
        if d.overlay.is_none() {
            self.cursor_pane_unless_wrap(ctx, ctx.ocx, ctx.ocy, wrapped);
            self.putn(data, num);
            return Outcome::Done;
        }

        // Get tty position from pane position for overlay check.
        let px = ctx.xoff + ctx.ocx - ctx.wox;
        let py = ctx.yoff + ctx.ocy - ctx.woy;

        for ri in d.ranges(px, py, num).iter() {
            // Convert back to pane position for printing.
            let cx = ri.px - ctx.xoff + ctx.wox;
            self.cursor_pane_unless_wrap(ctx, cx, ctx.ocy, wrapped);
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
        if !self.term.has(tty_code_code::TTYC_MS) {
            return;
        }

        let encoded = b64_encode(data);
        self.sink.must_arrive();
        self.putcode_ss(tty_code_code::TTYC_MS, flags, &encoded);
    }
}
