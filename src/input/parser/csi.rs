//! Escape sequences and control sequences (CSI): cursor moves, erases,
//! inserts and deletes, modes, colours and attributes (SGR), window
//! operations and the queries a program may send.

use tmux_grid::{GRID_ATTR_ALL_UNDERSCORE, GRID_DEFAULT_CELL, GridAttr};
use tmux_types::Colour;

use super::{InputConfig, InputEffect, InputHost, InputOption, InputParser, Param, ThemeRequest};
use crate::screen::writer::{ScreenWriter, WriterSink};
use crate::screen::{ALL_MOUSE_MODES, EXTENDED_KEY_MODES, ModeFlag};

/// The cursor moves and erases, which need only their parameters.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CsiSlice {
    /// Cursor back (left).
    Cub,
    /// Cursor down.
    Cud,
    /// Cursor forward (right).
    Cuf,
    /// Cursor position.
    Cup,
    /// Cursor up.
    Cuu,
    /// Cursor to the start of a following line.
    Cnl,
    /// Cursor to the start of a previous line.
    Cpl,
    /// Erase in display.
    Ed,
    /// Erase in line.
    El,
    /// Cursor to a column.
    Hpa,
    /// Cursor to a row.
    Vpa,
}

/// An escape sequence, by its last byte and intermediates.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Esc {
    Decaln,
    Deckpam,
    Deckpnm,
    Decrc,
    Decsc,
    Hts,
    Ind,
    Nel,
    Ri,
    Ris,
    Scsg0Off,
    Scsg0On,
    Scsg1Off,
    Scsg1On,
    St,
}

fn esc_kind(ch: u8, interm: &[u8]) -> Option<Esc> {
    Some(match (ch, interm) {
        (b'0', b"(") => Esc::Scsg0On,
        (b'0', b")") => Esc::Scsg1On,
        (b'7', b"") => Esc::Decsc,
        (b'8', b"") => Esc::Decrc,
        (b'8', b"#") => Esc::Decaln,
        (b'=', b"") => Esc::Deckpam,
        (b'>', b"") => Esc::Deckpnm,
        (b'B', b"(") => Esc::Scsg0Off,
        (b'B', b")") => Esc::Scsg1Off,
        (b'D', b"") => Esc::Ind,
        (b'E', b"") => Esc::Nel,
        (b'H', b"") => Esc::Hts,
        (b'M', b"") => Esc::Ri,
        (b'\\', b"") => Esc::St,
        (b'c', b"") => Esc::Ris,
        _ => return None,
    })
}

/// A control sequence, by its last byte and intermediates.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Csi {
    /// A cursor move or erase.
    Slice(CsiSlice),
    Cbt,
    Da,
    DaTwo,
    Dch,
    Decscusr,
    Decstbm,
    Dl,
    Dsr,
    DsrPrivate,
    Ech,
    Ich,
    Il,
    Modoff,
    Modset,
    Query,
    QueryPrivate,
    Rcp,
    Rep,
    Rm,
    RmPrivate,
    Scp,
    Sd,
    Sgr,
    Sm,
    SmPrivate,
    SmGraphics,
    Su,
    Tbc,
    Winops,
    Xda,
}

/// The DECRQM answer for a mode that is known: 1 when set, 2 when reset.
fn set(on: bool) -> i32 {
    if on { 1 } else { 2 }
}

fn csi_kind(ch: u8, interm: &[u8]) -> Option<Csi> {
    Some(match (ch, interm) {
        (b'@', b"") => Csi::Ich,
        (b'A', b"") => Csi::Slice(CsiSlice::Cuu),
        (b'B', b"") => Csi::Slice(CsiSlice::Cud),
        (b'C', b"") => Csi::Slice(CsiSlice::Cuf),
        (b'D', b"") => Csi::Slice(CsiSlice::Cub),
        (b'E', b"") => Csi::Slice(CsiSlice::Cnl),
        (b'F', b"") => Csi::Slice(CsiSlice::Cpl),
        (b'G', b"") => Csi::Slice(CsiSlice::Hpa),
        (b'H', b"") => Csi::Slice(CsiSlice::Cup),
        (b'J', b"") => Csi::Slice(CsiSlice::Ed),
        (b'K', b"") => Csi::Slice(CsiSlice::El),
        (b'L', b"") => Csi::Il,
        (b'M', b"") => Csi::Dl,
        (b'P', b"") => Csi::Dch,
        (b'S', b"") => Csi::Su,
        (b'S', b"?") => Csi::SmGraphics,
        (b'T', b"") => Csi::Sd,
        (b'X', b"") => Csi::Ech,
        (b'Z', b"") => Csi::Cbt,
        (b'`', b"") => Csi::Slice(CsiSlice::Hpa),
        (b'b', b"") => Csi::Rep,
        (b'c', b"") => Csi::Da,
        (b'c', b">") => Csi::DaTwo,
        (b'd', b"") => Csi::Slice(CsiSlice::Vpa),
        (b'f', b"") => Csi::Slice(CsiSlice::Cup),
        (b'g', b"") => Csi::Tbc,
        (b'h', b"") => Csi::Sm,
        (b'h', b"?") => Csi::SmPrivate,
        (b'l', b"") => Csi::Rm,
        (b'l', b"?") => Csi::RmPrivate,
        (b'm', b"") => Csi::Sgr,
        (b'm', b">") => Csi::Modset,
        (b'n', b"") => Csi::Dsr,
        (b'n', b">") => Csi::Modoff,
        (b'n', b"?") => Csi::DsrPrivate,
        (b'p', b"$") => Csi::Query,
        (b'p', b"?$") => Csi::QueryPrivate,
        (b'q', b" ") => Csi::Decscusr,
        (b'q', b">") => Csi::Xda,
        (b'r', b"") => Csi::Decstbm,
        (b's', b"") => Csi::Scp,
        (b't', b"") => Csi::Winops,
        (b'u', b"") => Csi::Rcp,
        _ => return None,
    })
}

impl InputParser {
    /// The last byte of an escape sequence.
    pub(super) fn esc_dispatch<S: WriterSink, H: InputHost>(
        &mut self,
        w: &mut ScreenWriter<'_, S>,
        host: &mut H,
    ) {
        if self.discard {
            return;
        }
        log_debug!(
            "input_esc_dispatch: '{}', {}",
            self.ch as char,
            String::from_utf8_lossy(self.interm())
        );

        let Some(kind) = esc_kind(self.ch, self.interm()) else {
            log_debug!("input_esc_dispatch: unknown '{}'", self.ch as char);
            return;
        };
        let bg = self.cell.cell.bg.raw() as u32;

        match kind {
            Esc::Ris => {
                host.palette_clear();
                self.reset_cell();
                w.reset(host.option(InputOption::ExtendedKeys) == 2);
                w.full_redraw();
            }
            Esc::Ind => w.linefeed(false, bg),
            Esc::Nel => {
                w.carriage_return();
                w.linefeed(false, bg);
            }
            Esc::Hts => {
                let s = w.screen_mut();
                if s.cx < s.grid.sx
                    && let Some(tabs) = &s.tabs
                {
                    tabs.borrow_mut().bit_set(s.cx);
                }
            }
            Esc::Ri => w.reverse_index(bg),
            Esc::Deckpam => w.mode_set(ModeFlag::MODE_KKEYPAD),
            Esc::Deckpnm => w.mode_clear(ModeFlag::MODE_KKEYPAD),
            Esc::Decsc => self.save_state(w),
            Esc::Decrc => self.restore_state(w),
            Esc::Decaln => w.alignment_test(),
            Esc::Scsg0On => self.cell.g0set = 1,
            Esc::Scsg0Off => self.cell.g0set = 0,
            Esc::Scsg1On => self.cell.g1set = 1,
            Esc::Scsg1Off => self.cell.g1set = 0,
            // ST ends a string, which the change of state already did.
            Esc::St => (),
        }

        self.last_valid = false;
    }

    /// The last byte of a control sequence.
    #[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
    pub(super) fn csi_dispatch<S: WriterSink, H: InputHost>(
        &mut self,
        cfg: &InputConfig,
        w: &mut ScreenWriter<'_, S>,
        host: &mut H,
    ) {
        if self.discard {
            return;
        }
        log_debug!(
            "input_csi_dispatch: '{}' \"{}\" \"{}\"",
            self.ch as char,
            String::from_utf8_lossy(self.interm()),
            String::from_utf8_lossy(&self.param[..self.param_len])
        );

        if !self.split() {
            return;
        }
        let Some(kind) = csi_kind(self.ch, self.interm()) else {
            log_debug!("input_csi_dispatch: unknown '{}'", self.ch as char);
            return;
        };
        let bg = self.cell.cell.bg.raw() as u32;
        // The first parameter as a count: at least 1, 1 when missing.
        let count = self.get(0, 1, 1);

        match kind {
            Csi::Slice(slice) => csi(slice, |i, min, def| self.get(i, min, def), bg, w),
            Csi::Cbt => {
                // Find the previous tab point, n times.
                let s = w.screen_mut();
                let mut cx = s.cx.min(s.grid.sx - 1);
                let mut n = count;
                if n != -1
                    && let Some(tabs) = &s.tabs
                {
                    let tabs = tabs.borrow();
                    while cx > 0 && n > 0 {
                        n -= 1;
                        loop {
                            cx -= 1;
                            if cx == 0 || tabs.bit_test(cx) {
                                break;
                            }
                        }
                    }
                    drop(tabs);
                    s.cx = cx;
                }
            }
            Csi::Modset => {
                if self.get(0, 0, 0) == 4 {
                    let m = self.get(1, 0, 0);
                    // Set the extended key reporting mode as per the
                    // client request, unless "extended-keys" is set to
                    // "off".
                    let ek = host.option(InputOption::ExtendedKeys);
                    if ek != 0 {
                        w.mode_clear(EXTENDED_KEY_MODES);
                        if m == 2 {
                            w.mode_set(ModeFlag::MODE_KEYS_EXTENDED_2);
                        } else if m == 1 || ek == 2 {
                            w.mode_set(ModeFlag::MODE_KEYS_EXTENDED);
                        }
                    }
                }
            }
            Csi::Modoff => {
                if self.get(0, 0, 0) == 4 {
                    // Clear the extended key reporting mode as per the
                    // client request, unless "extended-keys always"
                    // forces into mode 1.
                    w.mode_clear(ModeFlag::MODE_KEYS_EXTENDED | ModeFlag::MODE_KEYS_EXTENDED_2);
                    if host.option(InputOption::ExtendedKeys) == 2 {
                        w.mode_set(ModeFlag::MODE_KEYS_EXTENDED);
                    }
                }
            }
            Csi::Winops => self.winops(cfg, w, host),
            Csi::Da => match self.get(0, 0, 0) {
                -1 => (),
                0 => {
                    let reply = if cfg!(feature = "sixel") {
                        "\x1b[?1;2;4c"
                    } else {
                        "\x1b[?1;2c"
                    };
                    self.reply(host, reply.to_string());
                }
                _ => log_debug!("input_csi_dispatch: unknown '{}'", self.ch as char),
            },
            Csi::DaTwo => match self.get(0, 0, 0) {
                -1 => (),
                0 => self.reply(host, "\x1b[>84;0;0c".to_string()),
                _ => log_debug!("input_csi_dispatch: unknown '{}'", self.ch as char),
            },
            Csi::Ech => {
                if count != -1 {
                    w.clear_character(count as u32, bg);
                }
            }
            Csi::Dch => {
                if count != -1 {
                    w.delete_character(count as u32, bg);
                }
            }
            Csi::Decstbm => {
                let m = self.get(1, 1, w.screen().grid.sy as i32);
                if count != -1 && m != -1 {
                    w.scroll_region((count - 1) as u32, (m - 1) as u32);
                }
            }
            Csi::Dl => {
                if count != -1 {
                    w.delete_line(count as u32, bg);
                }
            }
            Csi::Dsr => match self.get(0, 0, 0) {
                -1 => (),
                5 => self.reply(host, "\x1b[0n".to_string()),
                6 => {
                    let s = w.screen();
                    self.reply(host, format!("\x1b[{};{}R", s.cy + 1, s.cx + 1));
                }
                _ => log_debug!("input_csi_dispatch: unknown '{}'", self.ch as char),
            },
            Csi::DsrPrivate => {
                if self.get(0, 0, 0) == 996 && cfg.has_pane {
                    self.effects.push(InputEffect::Theme(ThemeRequest::Report));
                }
            }
            Csi::Query => {
                let m = self.get(0, 0, 0);
                let n = match m {
                    4 => set(w.mode(ModeFlag::MODE_INSERT)), // IRM
                    _ => 0,
                };
                if m > 0 {
                    self.reply(host, format!("\x1b[{m};{n}$y"));
                }
            }
            Csi::QueryPrivate => {
                let m = self.get(0, 0, 0);
                let n = self.private_mode(m, w, host);
                if m > 0 {
                    self.reply(host, format!("\x1b[?{m};{n}$y"));
                }
            }
            Csi::Ich => {
                if count != -1 {
                    w.insert_character(count as u32, bg);
                }
            }
            Csi::Il => {
                if count != -1 {
                    w.insert_line(count as u32, bg);
                }
            }
            Csi::Rep => {
                if count != -1 {
                    // The cursor is at most one past the last column.
                    let s = w.screen();
                    let room = s.grid.sx.wrapping_sub(s.cx);
                    let n = (count as u32).min(room);
                    if self.last_valid {
                        // In the character set that is shifted in.
                        let set = if self.cell.set == 0 {
                            self.cell.g0set
                        } else {
                            self.cell.g1set
                        };
                        if set == 1 {
                            self.cell.cell.attr |= GridAttr::GRID_ATTR_CHARSET;
                        } else {
                            self.cell.cell.attr &= !GridAttr::GRID_ATTR_CHARSET;
                        }
                        self.cell.cell.data = self.last;
                        let gc = self.cell.cell;
                        for _ in 0..n {
                            w.collect_add(&gc);
                        }
                    }
                }
            }
            Csi::Rcp => self.restore_state(w),
            Csi::Rm => self.rm(w),
            Csi::RmPrivate => self.rm_private(cfg, w),
            Csi::Scp => self.save_state(w),
            Csi::Sgr => self.sgr(),
            Csi::Sm => self.sm(w),
            Csi::SmPrivate => self.sm_private(cfg, w),
            Csi::SmGraphics => self.sm_graphics(host),
            Csi::Su => {
                if count != -1 {
                    w.scroll_up(count as u32, bg);
                }
            }
            Csi::Sd => {
                if count != -1 {
                    w.scroll_down(count as u32, bg);
                }
            }
            Csi::Tbc => {
                let s = w.screen_mut();
                let sx = s.grid.sx;
                match self.get(0, 0, 0) {
                    -1 => (),
                    0 => {
                        if s.cx < sx
                            && let Some(tabs) = &s.tabs
                        {
                            tabs.borrow_mut().bit_clear(s.cx);
                        }
                    }
                    3 => {
                        if let Some(tabs) = &s.tabs {
                            tabs.borrow_mut().bit_nclear(0, sx - 1);
                        }
                    }
                    _ => log_debug!("input_csi_dispatch: unknown '{}'", self.ch as char),
                }
            }
            Csi::Decscusr => {
                let n = self.get(0, 0, 0);
                if n != -1 {
                    w.screen_mut().set_cursor_style(n as u32);
                    if n == 0 {
                        // Go back to default blinking state.
                        w.mode_clear(ModeFlag::MODE_CURSOR_BLINKING_SET);
                    }
                }
            }
            Csi::Xda => {
                if self.get(0, 0, 0) == 0 {
                    self.reply(host, format!("\x1bP>|tmux {}\x1b\\", crate::tmux::getversion()));
                }
            }
        }

        self.last_valid = false;
    }

    /// The state of private mode `m` for DECRQM: 1 set, 2 reset, 4
    /// always reset, 0 not known.
    fn private_mode<S: WriterSink, H: InputHost>(
        &self,
        m: i32,
        w: &ScreenWriter<'_, S>,
        host: &mut H,
    ) -> i32 {
        let s = w.screen();
        let mode = |flag: ModeFlag| set(s.mode.intersects(flag));
        match m {
            1 => mode(ModeFlag::MODE_KCURSOR), // DECCKM
            3 => 4,                             // DECCOLM: always reset
            6 => mode(ModeFlag::MODE_ORIGIN),  // DECOM
            7 => mode(ModeFlag::MODE_WRAP),    // DECAWM
            12 => {
                // Cursor blink: what the program set, or else what the
                // cursor-style option says.
                if s.cstyle != crate::screen::ScreenCursorStyle::Default
                    || s.mode.intersects(ModeFlag::MODE_CURSOR_BLINKING_SET)
                {
                    mode(ModeFlag::MODE_CURSOR_BLINKING)
                } else {
                    // Blink for 1, 3 and 5, steady for 0, 2, 4 and 6.
                    set(matches!(host.option(InputOption::CursorStyle), 1 | 3 | 5))
                }
            }
            25 => mode(ModeFlag::MODE_CURSOR), // DECTCEM
            // The alternate screen.
            47 | 1047 | 1049 => set(s.saved_grid.is_some()),
            1000 => mode(ModeFlag::MODE_MOUSE_STANDARD),
            1002 => mode(ModeFlag::MODE_MOUSE_BUTTON),
            1003 => mode(ModeFlag::MODE_MOUSE_ALL),
            1004 => mode(ModeFlag::MODE_FOCUSON),
            1005 => mode(ModeFlag::MODE_MOUSE_UTF8),
            1006 => mode(ModeFlag::MODE_MOUSE_SGR),
            2004 => mode(ModeFlag::MODE_BRACKETPASTE),
            2026 => mode(ModeFlag::MODE_SYNC),
            2031 => mode(ModeFlag::MODE_THEME_UPDATES),
            _ => 0,
        }
    }

    /// Reset mode (RM).
    fn rm<S: WriterSink>(&self, w: &mut ScreenWriter<'_, S>) {
        for i in 0..self.params.len() as u32 {
            match self.get(i, 0, -1) {
                -1 => (),
                4 => w.mode_clear(ModeFlag::MODE_INSERT), // IRM
                34 => w.mode_set(ModeFlag::MODE_CURSOR_VERY_VISIBLE),
                _ => log_debug!("input_csi_dispatch_rm: unknown '{}'", self.ch as char),
            }
        }
    }

    /// Reset a private mode (DECRST).
    fn rm_private<S: WriterSink>(&mut self, cfg: &InputConfig, w: &mut ScreenWriter<'_, S>) {
        for i in 0..self.params.len() as u32 {
            match self.get(i, 0, -1) {
                -1 => (),
                1 => w.mode_clear(ModeFlag::MODE_KCURSOR), // DECCKM
                3 => {
                    // DECCOLM
                    w.cursor_move(Some(0), Some(0), true);
                    w.clear_screen(self.cell.cell.bg.raw() as u32);
                }
                6 => {
                    // DECOM
                    w.mode_clear(ModeFlag::MODE_ORIGIN);
                    w.cursor_move(Some(0), Some(0), true);
                }
                7 => w.mode_clear(ModeFlag::MODE_WRAP), // DECAWM
                12 => {
                    w.mode_clear(ModeFlag::MODE_CURSOR_BLINKING);
                    w.mode_set(ModeFlag::MODE_CURSOR_BLINKING_SET);
                }
                25 => w.mode_clear(ModeFlag::MODE_CURSOR), // TCEM
                1000..=1003 => w.mode_clear(ALL_MOUSE_MODES),
                1004 => w.mode_clear(ModeFlag::MODE_FOCUSON),
                1005 => w.mode_clear(ModeFlag::MODE_MOUSE_UTF8),
                1006 => w.mode_clear(ModeFlag::MODE_MOUSE_SGR),
                47 | 1047 => w.alternate(false, Some(&mut self.cell.cell), false),
                1049 => w.alternate(false, Some(&mut self.cell.cell), true),
                2004 => w.mode_clear(ModeFlag::MODE_BRACKETPASTE),
                2026 => w.end_sync(), // synchronized output
                2031 => {
                    w.mode_clear(ModeFlag::MODE_THEME_UPDATES);
                    if cfg.has_pane {
                        self.effects.push(InputEffect::Theme(ThemeRequest::NoUpdates));
                    }
                }
                _ => log_debug!("input_csi_dispatch_rm_private: unknown '{}'", self.ch as char),
            }
        }
    }

    /// Set mode (SM).
    fn sm<S: WriterSink>(&self, w: &mut ScreenWriter<'_, S>) {
        for i in 0..self.params.len() as u32 {
            match self.get(i, 0, -1) {
                -1 => (),
                4 => w.mode_set(ModeFlag::MODE_INSERT), // IRM
                34 => w.mode_clear(ModeFlag::MODE_CURSOR_VERY_VISIBLE),
                _ => log_debug!("input_csi_dispatch_sm: unknown '{}'", self.ch as char),
            }
        }
    }

    /// Set a private mode (DECSET).
    fn sm_private<S: WriterSink>(&mut self, cfg: &InputConfig, w: &mut ScreenWriter<'_, S>) {
        for i in 0..self.params.len() as u32 {
            match self.get(i, 0, -1) {
                -1 => (),
                1 => w.mode_set(ModeFlag::MODE_KCURSOR), // DECCKM
                3 => {
                    // DECCOLM
                    w.cursor_move(Some(0), Some(0), true);
                    w.clear_screen(self.cell.cell.bg.raw() as u32);
                }
                6 => {
                    // DECOM
                    w.mode_set(ModeFlag::MODE_ORIGIN);
                    w.cursor_move(Some(0), Some(0), true);
                }
                7 => w.mode_set(ModeFlag::MODE_WRAP), // DECAWM
                12 => {
                    w.mode_set(ModeFlag::MODE_CURSOR_BLINKING);
                    w.mode_set(ModeFlag::MODE_CURSOR_BLINKING_SET);
                }
                25 => w.mode_set(ModeFlag::MODE_CURSOR), // TCEM
                1000 => {
                    w.mode_clear(ALL_MOUSE_MODES);
                    w.mode_set(ModeFlag::MODE_MOUSE_STANDARD);
                }
                1002 => {
                    w.mode_clear(ALL_MOUSE_MODES);
                    w.mode_set(ModeFlag::MODE_MOUSE_BUTTON);
                }
                1003 => {
                    w.mode_clear(ALL_MOUSE_MODES);
                    w.mode_set(ModeFlag::MODE_MOUSE_ALL);
                }
                1004 => w.mode_set(ModeFlag::MODE_FOCUSON),
                1005 => w.mode_set(ModeFlag::MODE_MOUSE_UTF8),
                1006 => w.mode_set(ModeFlag::MODE_MOUSE_SGR),
                47 | 1047 => w.alternate(true, Some(&mut self.cell.cell), false),
                1049 => w.alternate(true, Some(&mut self.cell.cell), true),
                2004 => w.mode_set(ModeFlag::MODE_BRACKETPASTE),
                2031 => {
                    w.mode_set(ModeFlag::MODE_THEME_UPDATES);
                    if cfg.has_pane {
                        self.effects.push(InputEffect::Theme(ThemeRequest::Updates));
                    }
                }
                2026 => {
                    // Synchronized output, only for a pane. The mode is
                    // set at once, because the modes after it in the
                    // same sequence are already held back.
                    if cfg.has_pane {
                        w.mode_set(ModeFlag::MODE_SYNC);
                        self.effects.push(InputEffect::SyncStart);
                    }
                }
                _ => log_debug!("input_csi_dispatch_sm_private: unknown '{}'", self.ch as char),
            }
        }
    }

    /// The graphics queries of XTSMGRAPHICS.
    fn sm_graphics<H: InputHost>(&mut self, host: &mut H) {
        let _ = &host;
        #[cfg(feature = "sixel")]
        {
            use crate::image::sixel::SIXEL_COLOUR_REGISTERS;

            if self.params.len() > 3 {
                return;
            }
            let n = self.get(0, 0, 0);
            let m = self.get(1, 0, 0);
            let o = self.get(2, 0, 0);

            if n == 1 && (m == 1 || m == 2 || m == 4) {
                self.reply(host, format!("\x1b[?{n};0;{SIXEL_COLOUR_REGISTERS}S"));
            } else {
                self.reply(host, format!("\x1b[?{n};3;{o}S"));
            }
        }
    }

    /// Window operations (XTWINOPS): the size reports and the title
    /// stack. The others are skipped with their arguments.
    fn winops<S: WriterSink, H: InputHost>(
        &mut self,
        cfg: &InputConfig,
        w: &mut ScreenWriter<'_, S>,
        host: &mut H,
    ) {
        let (x, y) = (w.screen().grid.sx, w.screen().grid.sy);

        let mut m: u32 = 0;
        loop {
            let n = self.get(m, 0, -1);
            if n == -1 {
                break;
            }
            match n {
                1 | 2 | 5 | 6 | 7 | 11 | 13 | 20 | 21 | 24 => (),
                3 | 4 | 8 => {
                    // Two arguments.
                    m += 1;
                    if self.get(m, 0, -1) == -1 {
                        return;
                    }
                    m += 1;
                    if self.get(m, 0, -1) == -1 {
                        return;
                    }
                }
                9 | 10 => {
                    m += 1;
                    if self.get(m, 0, -1) == -1 {
                        return;
                    }
                }
                14 => {
                    if let Some((xpixel, ypixel)) = cfg.pixels {
                        self.reply(host, format!(
                            "\x1b[4;{};{}t",
                            y.wrapping_mul(ypixel),
                            x.wrapping_mul(xpixel)
                        ));
                    }
                }
                15 => {
                    if let Some((xpixel, ypixel)) = cfg.pixels {
                        self.reply(host, format!(
                            "\x1b[5;{};{}t",
                            y.wrapping_mul(ypixel),
                            x.wrapping_mul(xpixel)
                        ));
                    }
                }
                16 => {
                    if let Some((xpixel, ypixel)) = cfg.pixels {
                        self.reply(host, format!("\x1b[6;{ypixel};{xpixel}t"));
                    }
                }
                18 => self.reply(host, format!("\x1b[8;{y};{x}t")),
                19 => self.reply(host, format!("\x1b[9;{y};{x}t")),
                22 => {
                    m += 1;
                    match self.get(m, 0, -1) {
                        -1 => return,
                        0 | 2 => w.screen_mut().push_title(),
                        _ => (),
                    }
                }
                23 => {
                    m += 1;
                    match self.get(m, 0, -1) {
                        -1 => return,
                        0 | 2 => {
                            w.screen_mut().pop_title();
                            if cfg.has_pane {
                                let title = w.screen().title.as_bytes().to_vec();
                                self.effects.push(InputEffect::TitleChanged(title));
                            }
                        }
                        _ => (),
                    }
                }
                _ => log_debug!("input_csi_dispatch_winops: unknown '{}'", self.ch as char),
            }
            m += 1;
        }
    }

    /// Sets a colour of the 256 colour palette, or the default when `c`
    /// is no colour (which the underline colour ignores).
    fn sgr_256(&mut self, fgbg: i32, c: i32) {
        let gc = &mut self.cell.cell;
        if c == -1 || c > 255 {
            match fgbg {
                38 => gc.fg = Colour::DEFAULT,
                48 => gc.bg = Colour::DEFAULT,
                _ => (),
            }
        } else {
            match fgbg {
                38 => gc.fg = Colour::palette(c as u8),
                48 => gc.bg = Colour::palette(c as u8),
                58 => gc.us = Colour::palette(c as u8),
                _ => (),
            }
        }
    }

    /// Sets an RGB colour. Returns false, changing nothing, when a part
    /// is missing or above 255.
    fn sgr_rgb(&mut self, fgbg: i32, r: i32, g: i32, b: i32) -> bool {
        let part = |n: i32| (0..=255).contains(&n);
        if !part(r) || !part(g) || !part(b) {
            return false;
        }
        let gc = &mut self.cell.cell;
        let c = Colour::rgb(r as u8, g as u8, b as u8);
        match fgbg {
            38 => gc.fg = c,
            48 => gc.bg = c,
            58 => gc.us = c,
            _ => (),
        }
        true
    }

    /// One SGR parameter with colons (the ISO 8613-6 form): an
    /// underline style or a colour.
    fn sgr_colon(&mut self, index: usize) {
        let Param::String(text) = &self.params[index] else {
            return;
        };

        // The parts between the colons. An empty one stays -1, one that
        // is not a number ends the whole parameter, and so does an
        // eighth part.
        let mut p = [-1i32; 8];
        let mut n = 0;
        for part in text.split(|&b| b == b':') {
            if !part.is_empty() {
                match super::number(part) {
                    Some(x) => p[n] = x,
                    None => return,
                }
            }
            n += 1;
            log_debug!("input_csi_dispatch_sgr_colon: {} = {}", n - 1, p[n - 1]);
            if n == p.len() {
                return;
            }
        }

        if n == 0 {
            return;
        }
        if p[0] == 4 {
            if n != 2 {
                return;
            }
            let gc = &mut self.cell.cell;
            let style = match p[1] {
                0 => GridAttr::empty(),
                1 => GridAttr::GRID_ATTR_UNDERSCORE,
                2 => GridAttr::GRID_ATTR_UNDERSCORE_2,
                3 => GridAttr::GRID_ATTR_UNDERSCORE_3,
                4 => GridAttr::GRID_ATTR_UNDERSCORE_4,
                5 => GridAttr::GRID_ATTR_UNDERSCORE_5,
                _ => return,
            };
            gc.attr &= !GRID_ATTR_ALL_UNDERSCORE;
            gc.attr |= style;
            return;
        }
        if n < 2 || (p[0] != 38 && p[0] != 48 && p[0] != 58) {
            return;
        }
        match p[1] {
            2 => {
                if n < 3 {
                    return;
                }
                // With five parts there is no colour space part.
                let off = if n == 5 { 2 } else { 3 };
                if n < off + 3 {
                    return;
                }
                self.sgr_rgb(p[0], p[off], p[off + 1], p[off + 2]);
            }
            5 => {
                if n < 3 {
                    return;
                }
                self.sgr_256(p[0], p[2]);
            }
            _ => (),
        }
    }

    /// Select graphic rendition (SGR): the attributes and colours of
    /// the cells that follow.
    fn sgr(&mut self) {
        if self.params.is_empty() {
            self.cell.cell = GRID_DEFAULT_CELL;
            return;
        }

        let mut i = 0;
        while i < self.params.len() {
            if matches!(self.params[i], Param::String(_)) {
                self.sgr_colon(i);
                i += 1;
                continue;
            }
            let n = self.get(i as u32, 0, 0);
            if n == -1 {
                i += 1;
                continue;
            }

            if n == 38 || n == 48 || n == 58 {
                i += 1;
                match self.get(i as u32, 0, -1) {
                    2 => {
                        let r = self.get(i as u32 + 1, 0, -1);
                        let g = self.get(i as u32 + 2, 0, -1);
                        let b = self.get(i as u32 + 3, 0, -1);
                        if self.sgr_rgb(n, r, g, b) {
                            i += 3;
                        }
                    }
                    5 => {
                        let c = self.get(i as u32 + 1, 0, -1);
                        self.sgr_256(n, c);
                        i += 1;
                    }
                    _ => (),
                }
                i += 1;
                continue;
            }

            let gc = &mut self.cell.cell;
            match n {
                0 => {
                    let link = gc.link;
                    *gc = GRID_DEFAULT_CELL;
                    gc.link = link;
                }
                1 => gc.attr |= GridAttr::GRID_ATTR_BRIGHT,
                2 => gc.attr |= GridAttr::GRID_ATTR_DIM,
                3 => gc.attr |= GridAttr::GRID_ATTR_ITALICS,
                4 => {
                    gc.attr &= !GRID_ATTR_ALL_UNDERSCORE;
                    gc.attr |= GridAttr::GRID_ATTR_UNDERSCORE;
                }
                5 | 6 => gc.attr |= GridAttr::GRID_ATTR_BLINK,
                7 => gc.attr |= GridAttr::GRID_ATTR_REVERSE,
                8 => gc.attr |= GridAttr::GRID_ATTR_HIDDEN,
                9 => gc.attr |= GridAttr::GRID_ATTR_STRIKETHROUGH,
                21 => {
                    gc.attr &= !GRID_ATTR_ALL_UNDERSCORE;
                    gc.attr |= GridAttr::GRID_ATTR_UNDERSCORE_2;
                }
                22 => gc.attr &= !(GridAttr::GRID_ATTR_BRIGHT | GridAttr::GRID_ATTR_DIM),
                23 => gc.attr &= !GridAttr::GRID_ATTR_ITALICS,
                24 => gc.attr &= !GRID_ATTR_ALL_UNDERSCORE,
                25 => gc.attr &= !GridAttr::GRID_ATTR_BLINK,
                27 => gc.attr &= !GridAttr::GRID_ATTR_REVERSE,
                28 => gc.attr &= !GridAttr::GRID_ATTR_HIDDEN,
                29 => gc.attr &= !GridAttr::GRID_ATTR_STRIKETHROUGH,
                30..=37 => gc.fg = Colour::from_raw(n - 30),
                39 => gc.fg = Colour::DEFAULT,
                40..=47 => gc.bg = Colour::from_raw(n - 40),
                49 => gc.bg = Colour::DEFAULT,
                53 => gc.attr |= GridAttr::GRID_ATTR_OVERLINE,
                55 => gc.attr &= !GridAttr::GRID_ATTR_OVERLINE,
                59 => gc.us = Colour::DEFAULT,
                90..=97 => gc.fg = Colour::from_raw(n),
                100..=107 => gc.bg = Colour::from_raw(n - 10),
                _ => (),
            }
            i += 1;
        }
    }
}

/// A CSI sequence of the slice. `param(index, min, default)` is
/// `input_get`: the parameter clamped to `min`, the default when missing,
/// -1 when it is not a number.
pub fn csi<S: WriterSink>(
    kind: CsiSlice,
    param: impl Fn(u32, i32, i32) -> i32,
    bg: u32,
    w: &mut ScreenWriter<'_, S>,
) {
    let n = |default| param(0, 1, default);
    match kind {
        CsiSlice::Cub | CsiSlice::Cud | CsiSlice::Cuf | CsiSlice::Cuu => {
            let n = n(1);
            if n == -1 {
                return;
            }
            let n = n as u32;
            match kind {
                CsiSlice::Cub => w.cursor_left(n),
                CsiSlice::Cud => w.cursor_down(n),
                CsiSlice::Cuf => w.cursor_right(n),
                _ => w.cursor_up(n),
            }
        }
        CsiSlice::Cnl | CsiSlice::Cpl => {
            let n = n(1);
            if n != -1 {
                w.carriage_return();
                if kind == CsiSlice::Cnl {
                    w.cursor_down(n as u32);
                } else {
                    w.cursor_up(n as u32);
                }
            }
        }
        CsiSlice::Cup => {
            let (n, m) = (param(0, 1, 1), param(1, 1, 1));
            if n != -1 && m != -1 {
                w.cursor_move(Some((m - 1) as u32), Some((n - 1) as u32), true);
            }
        }
        CsiSlice::Hpa => {
            let n = n(1);
            if n != -1 {
                w.cursor_move(Some((n - 1) as u32), None, true);
            }
        }
        CsiSlice::Vpa => {
            let n = n(1);
            if n != -1 {
                w.cursor_move(None, Some((n - 1) as u32), true);
            }
        }
        CsiSlice::Ed => match param(0, 0, 0) {
            -1 => (),
            0 => w.clear_end_of_screen(bg),
            1 => w.clear_start_of_screen(bg),
            2 => w.clear_screen(bg),
            3 => {
                if param(1, 0, 0) == 0 {
                    // Linux console extension to clear history (for
                    // example before locking the screen).
                    w.clear_history();
                }
            }
            n => log_debug!("input_csi_dispatch: unknown ED {n}"),
        },
        CsiSlice::El => match param(0, 0, 0) {
            -1 => (),
            0 => w.clear_end_of_line(bg),
            1 => w.clear_start_of_line(bg),
            2 => w.clear_line(bg),
            n => log_debug!("input_csi_dispatch: unknown EL {n}"),
        },
    }
}

