//! The string sequences: device control strings (DCS, for sixel images
//! and passthrough), operating system commands (OSC, for titles, colours,
//! hyperlinks and the clipboard), application program commands (APC,
//! which some programs use for the title) and screen's rename sequence.

use tmux_utf8::utf8_is_valid;

use super::{
    InputConfig, InputEffect, InputHost, InputOption, InputParser, RequestKind, ShellMark,
    osc_colour_reply,
};
use crate::GridLineFlag;
use crate::compat::b64::b64_decode;
use crate::screen_writer::{ScreenWriter, WriterSink};

/// C's strtol in base 10 at the start of `s`: spaces, an optional sign,
/// then digits. Returns the number (0 without digits, and then nothing
/// is consumed) and how many bytes it took.
fn strtol(s: &[u8]) -> (i64, usize) {
    let mut i = 0;
    while i < s.len() && matches!(s[i], b' ' | b'\t'..=b'\r') {
        i += 1;
    }
    let negative = match s.get(i) {
        Some(b'-') => {
            i += 1;
            true
        }
        Some(b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    let start = i;
    let mut n: i64 = 0;
    while i < s.len() && s[i].is_ascii_digit() {
        n = n.saturating_mul(10).saturating_add(i64::from(s[i] - b'0'));
        i += 1;
    }
    if i == start {
        return (0, 0);
    }
    (if negative { -n } else { n }, i)
}

/// C's strsep at a semicolon: the text up to the first semicolon, and
/// what follows it (None when there is no semicolon).
fn strsep(s: &[u8]) -> (&[u8], Option<&[u8]>) {
    match s.iter().position(|&b| b == b';') {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    }
}

impl InputParser {
    /// The end of a DCS string: a sixel image, a query for a setting
    /// (DECRQSS), or data for the terminals when passthrough is allowed.
    pub(super) fn dcs_dispatch<S: WriterSink, H: InputHost>(
        &mut self,
        cfg: &InputConfig,
        w: &mut ScreenWriter<'_, S>,
        host: &mut H,
    ) {
        if self.discard {
            log_debug!("input_dcs_dispatch: {} bytes (discard)", self.input.len());
            return;
        }

        // Sixel has no intermediate byte, which tells it from DECRQSS.
        if cfg!(feature = "sixel")
            && cfg.has_pane
            && self.input.first() == Some(&b'q')
            && self.interm_len == 0
        {
            if !self.split() {
                return;
            }
            let p2 = self.get(1, 0, 0).max(0) as u32;
            self.effects.push(InputEffect::Sixel {
                data: self.input.clone(),
                p2,
                bg: self.cell.cell.bg.raw() as u32,
            });
        }

        // DCS with the intermediate byte $ and a string that starts with
        // q is DECRQSS.
        if self.interm() == b"$" && self.input.first() == Some(&b'q') {
            self.decrqss(w, host);
            return;
        }

        let allow_passthrough = host.option(InputOption::AllowPassthrough);
        if allow_passthrough == 0 {
            return;
        }
        log_debug!(
            "input_dcs_dispatch: \"{}\"",
            String::from_utf8_lossy(&self.input)
        );
        if let Some(data) = self.input.strip_prefix(b"tmux;") {
            w.raw_string(data, allow_passthrough == 2);
        }
    }

    /// DECRQSS, a query for a setting. Only the cursor style is known
    /// (`DCS $ q SP q ST`), answered with its DECSCUSR number. Anything
    /// else gets the answer for a query that is not recognised.
    fn decrqss<S: WriterSink, H: InputHost>(&mut self, w: &ScreenWriter<'_, S>, host: &mut H) {
        use crate::screen_cursor_style::{
            SCREEN_CURSOR_BAR, SCREEN_CURSOR_BLOCK, SCREEN_CURSOR_UNDERLINE,
        };

        if self.input.len() < 3 || self.input[1] != b' ' || self.input[2] != b'q' {
            self.reply(host, "\x1bP0$r\x1b\\".to_string());
            return;
        }

        let s = w.screen();
        let blinking = s.mode.intersects(crate::mode_flag::MODE_CURSOR_BLINKING);
        let ps = match s.cstyle {
            SCREEN_CURSOR_BLOCK => {
                if blinking {
                    1
                } else {
                    2
                }
            }
            SCREEN_CURSOR_UNDERLINE => {
                if blinking {
                    3
                } else {
                    4
                }
            }
            SCREEN_CURSOR_BAR => {
                if blinking {
                    5
                } else {
                    6
                }
            }
            // The program set no style: the cursor-style option says.
            _ => match host.option(InputOption::CursorStyle) {
                style @ 0..=6 => style as i32,
                _ => 0,
            },
        };
        log_debug!("input_handle_decrqss: DECRQSS cursor -> Ps={ps}");
        self.reply(host, format!("\x1bP1$r q{ps} q\x1b\\"));
    }

    /// The end of an OSC string: a number, then what it says.
    pub(super) fn exit_osc<S: WriterSink, H: InputHost>(
        &mut self,
        cfg: &InputConfig,
        w: &mut ScreenWriter<'_, S>,
        host: &mut H,
    ) {
        if self.discard {
            return;
        }
        if !self.input.first().is_some_and(u8::is_ascii_digit) {
            return;
        }
        log_debug!(
            "input_exit_osc: \"{}\" (end {})",
            String::from_utf8_lossy(&self.input),
            if self.input_end == super::InputEnd::St {
                "ST"
            } else {
                "BEL"
            }
        );

        // The handlers change the parser, so the string leaves it while
        // they run.
        let input = std::mem::take(&mut self.input);
        let digits = input.iter().take_while(|b| b.is_ascii_digit()).count();
        let option = input[..digits].iter().fold(0u32, |n, &d| {
            n.saturating_mul(10).saturating_add(u32::from(d - b'0'))
        });
        let p = match input.get(digits) {
            None => &input[digits..],
            Some(b';') => &input[digits + 1..],
            Some(_) => {
                self.input = input;
                return;
            }
        };

        match option {
            0 | 2 => {
                if cfg.has_pane
                    && host.option(InputOption::AllowSetTitle) != 0
                    && w.screen_mut().set_title(p, true)
                {
                    self.effects.push(InputEffect::TitleChanged(p.to_vec()));
                }
            }
            4 => self.osc_4(p, cfg, w, host),
            7 => {
                if cfg.has_pane && w.screen_mut().set_path(p, true) {
                    self.effects.push(InputEffect::Redraw);
                }
            }
            8 => self.osc_8(p),
            9 => self.osc_9(p, cfg, w),
            10 => self.osc_default_colour(true, p, cfg, w, host),
            11 => self.osc_default_colour(false, p, cfg, w, host),
            12 => self.osc_12(p, cfg, w, host),
            52 => self.osc_52(p, cfg, host),
            104 => self.osc_104(p, w, host),
            110 => self.osc_reset_default_colour(true, p, w, host),
            111 => self.osc_reset_default_colour(false, p, w, host),
            112 => {
                // No arguments allowed.
                if p.is_empty() {
                    w.screen_mut().ccolour = -1;
                }
            }
            133 => self.osc_133(p, cfg, w),
            _ => log_debug!("input_exit_osc: unknown '{option}'"),
        }
        self.input = input;
    }

    /// The end of an APC string, which is taken as a title as OSC 2 is.
    pub(super) fn exit_apc<S: WriterSink, H: InputHost>(
        &mut self,
        cfg: &InputConfig,
        w: &mut ScreenWriter<'_, S>,
        host: &mut H,
    ) {
        if self.discard {
            return;
        }
        log_debug!(
            "input_exit_apc: \"{}\"",
            String::from_utf8_lossy(&self.input)
        );

        if cfg.has_pane
            && host.option(InputOption::AllowSetTitle) != 0
            && w.screen_mut().set_title(&self.input, true)
        {
            self.effects
                .push(InputEffect::TitleChanged(self.input.clone()));
        }
    }

    /// The end of screen's rename sequence (ESC k name ST).
    pub(super) fn exit_rename<H: InputHost>(&mut self, cfg: &InputConfig, host: &mut H) {
        if !cfg.has_pane || self.discard || host.option(InputOption::AllowRename) == 0 {
            return;
        }
        log_debug!(
            "input_exit_rename: \"{}\"",
            String::from_utf8_lossy(&self.input)
        );

        if !utf8_is_valid(&self.input) {
            return;
        }
        self.effects.push(InputEffect::Rename(self.input.clone()));
    }

    /// OSC 4: sets palette entries and asks for them, as `index;colour`
    /// pairs. An entry the program did not set is asked from the
    /// outside terminal.
    fn osc_4<S: WriterSink, H: InputHost>(
        &mut self,
        p: &[u8],
        cfg: &InputConfig,
        w: &mut ScreenWriter<'_, S>,
        host: &mut H,
    ) {
        let (mut bad, mut redraw) = (false, false);

        let mut s = Some(p);
        while let Some(cur) = s
            && !cur.is_empty()
        {
            let (idx, used) = strtol(cur);
            if cur.get(used) != Some(&b';') {
                bad = true;
                break;
            }
            if !(0..256).contains(&idx) {
                bad = true;
                break;
            }
            let idx = idx as i32;

            let (colour, next) = strsep(&cur[used + 1..]);
            if colour == b"?" {
                let c = host.palette_get(idx | crate::COLOUR_FLAG_256);
                match osc_colour_reply(4, idx, c, self.input_end) {
                    Some(reply) => self.reply_bytes(host, reply),
                    // Not set by the program: the terminal knows.
                    None => self.request(RequestKind::Palette, idx, cfg, host),
                }
                s = next;
                continue;
            }
            let c = host.parse_colour(colour);
            if c == -1 {
                s = next;
                continue;
            }
            if host.palette_set(idx, c) {
                redraw = true;
            }
            s = next;
        }
        if bad {
            log_debug!("bad OSC 4: {}", String::from_utf8_lossy(p));
        }
        if redraw {
            w.full_redraw();
        }
    }

    /// OSC 8: a hyperlink for the cells that follow, or its end.
    fn osc_8(&mut self, p: &[u8]) {
        let mut id: Option<&[u8]> = None;

        // Parameters up to the first semicolon, separated by colons.
        let mut start = 0;
        let uri = loop {
            let Some(len) = p[start..].iter().position(|&b| b == b':' || b == b';') else {
                log_debug!("bad OSC 8 {}", String::from_utf8_lossy(p));
                return;
            };
            let end = start + len;
            if len >= 4 && p[start..].starts_with(b"id=") {
                if id.is_some() {
                    log_debug!("bad OSC 8 {}", String::from_utf8_lossy(p));
                    return;
                }
                id = Some(&p[start + 3..end]);
            }

            // The first ; is the end of parameters and start of the URI.
            if p[end] == b';' {
                break &p[end + 1..];
            }
            start = end + 1;
        };

        if uri.is_empty() {
            self.cell.cell.link = 0;
            return;
        }
        self.effects.push(InputEffect::Hyperlink {
            uri: uri.to_vec(),
            id: id.map(<[u8]>::to_vec),
        });
    }

    /// OSC 9;4: a progress bar, as `4;state;progress` with a state from
    /// 0 to 4 and a progress from 0 to 100. The progress may be left
    /// out, and stays as it was then.
    fn osc_9<S: WriterSink>(&mut self, p: &[u8], cfg: &InputConfig, w: &mut ScreenWriter<'_, S>) {
        let Some(rest) = p.strip_prefix(b"4") else {
            return;
        };
        if rest.is_empty() || rest == b";" {
            return;
        }
        let Some(rest) = rest.strip_prefix(b";") else {
            return;
        };
        let bad = || log_debug!("bad OSC 9;4 {}", String::from_utf8_lossy(p));

        let Some(state) = rest
            .first()
            .and_then(|b| b.checked_sub(b'0'))
            .and_then(crate::progress_bar_state::from_number)
        else {
            bad();
            return;
        };
        let rest = &rest[1..];

        let progress = if rest.is_empty() || rest == b";" {
            -1
        } else {
            let Some(digits) = rest.strip_prefix(b";") else {
                bad();
                return;
            };
            let mut progress: i32 = 0;
            for &d in digits {
                if !d.is_ascii_digit() || progress > 100 {
                    bad();
                    return;
                }
                progress = progress * 10 + i32::from(d - b'0');
            }
            if progress > 100 {
                bad();
                return;
            }
            progress
        };

        w.screen_mut().set_progress_bar(state, progress);
        if cfg.has_pane {
            self.effects.push(InputEffect::Redraw);
        }
    }

    /// OSC 10 and 11: sets the default foreground (`fg`) or background
    /// colour, or asks for it.
    fn osc_default_colour<S: WriterSink, H: InputHost>(
        &mut self,
        fg: bool,
        p: &[u8],
        cfg: &InputConfig,
        w: &mut ScreenWriter<'_, S>,
        host: &mut H,
    ) {
        if p == b"?" {
            if cfg.has_pane {
                self.effects.push(InputEffect::DefaultColourQuery {
                    fg,
                    end: self.input_end,
                });
            }
            return;
        }

        let c = host.parse_colour(p);
        if c == -1 {
            log_debug!(
                "bad OSC {}: {}",
                if fg { 10 } else { 11 },
                String::from_utf8_lossy(p)
            );
            return;
        }
        if host.set_default_colour(fg, c) {
            w.full_redraw();
        }
    }

    /// OSC 110 and 111: the default foreground (`fg`) or background
    /// colour is the terminal's own again. No arguments allowed.
    fn osc_reset_default_colour<S: WriterSink, H: InputHost>(
        &self,
        fg: bool,
        p: &[u8],
        w: &mut ScreenWriter<'_, S>,
        host: &mut H,
    ) {
        if p.is_empty() && host.set_default_colour(fg, 8) {
            w.full_redraw();
        }
    }

    /// OSC 12: sets the cursor colour or asks for it.
    fn osc_12<S: WriterSink, H: InputHost>(
        &mut self,
        p: &[u8],
        cfg: &InputConfig,
        w: &mut ScreenWriter<'_, S>,
        host: &mut H,
    ) {
        if p == b"?" {
            if cfg.has_pane {
                let s = w.screen();
                let c = if s.ccolour == -1 {
                    s.default_ccolour
                } else {
                    s.ccolour
                };
                if let Some(reply) = osc_colour_reply(12, 0, c, self.input_end) {
                    self.reply_bytes(host, reply);
                }
            }
            return;
        }

        let c = host.parse_colour(p);
        if c == -1 {
            log_debug!("bad OSC 12: {}", String::from_utf8_lossy(p));
            return;
        }
        w.screen_mut().ccolour = c;
    }

    /// OSC 52: sets the clipboard from base64 data or asks for it.
    fn osc_52<H: InputHost>(&mut self, p: &[u8], cfg: &InputConfig, host: &mut H) {
        if host.option(InputOption::SetClipboard) != 2 {
            return;
        }

        let Some(semicolon) = p.iter().position(|&b| b == b';') else {
            return;
        };
        let end = &p[semicolon + 1..];
        if end.is_empty() {
            return;
        }
        log_debug!("input_osc_52: {}", String::from_utf8_lossy(end));

        // Which clipboards: each known letter once.
        let mut clip = Vec::new();
        for &b in &p[..semicolon] {
            if b"cpqs01234567".contains(&b) && !clip.contains(&b) {
                clip.push(b);
            }
        }

        if end == b"?" {
            self.osc_52_query(clip.first().copied().unwrap_or(0), cfg, host);
            return;
        }

        let len = end.len().div_ceil(4) * 3;
        if len == 0 {
            return;
        }
        let mut data = vec![0; len];
        let Some(outlen) = b64_decode(end, &mut data) else {
            return;
        };
        data.truncate(outlen);
        self.effects.push(InputEffect::SetClipboard { clip, data });
    }

    /// The program asked for the clipboard. The get-clipboard option
    /// says whether it gets nothing, the newest paste buffer, or what
    /// the outside terminal has.
    fn osc_52_query<H: InputHost>(&mut self, clip: u8, cfg: &InputConfig, host: &mut H) {
        match host.option(InputOption::GetClipboard) {
            0 => (),
            1 => self.effects.push(InputEffect::ClipboardQuery {
                end: self.input_end,
                clip,
            }),
            _ => self.request(RequestKind::Clipboard, 0, cfg, host),
        }
    }

    /// OSC 104: forgets palette entries, all of them without arguments.
    fn osc_104<S: WriterSink, H: InputHost>(
        &self,
        p: &[u8],
        w: &mut ScreenWriter<'_, S>,
        host: &mut H,
    ) {
        if p.is_empty() {
            host.palette_clear();
            w.full_redraw();
            return;
        }

        let (mut bad, mut redraw) = (false, false);
        let mut s = p;
        while !s.is_empty() {
            let (idx, used) = strtol(s);
            s = &s[used..];
            if !s.is_empty() && s[0] != b';' {
                bad = true;
                break;
            }
            if !(0..256).contains(&idx) {
                bad = true;
                break;
            }
            if host.palette_set(idx as i32, -1) {
                redraw = true;
            }
            if s.first() == Some(&b';') {
                s = &s[1..];
            }
        }
        if bad {
            log_debug!("bad OSC 104: {}", String::from_utf8_lossy(p));
        }
        if redraw {
            w.full_redraw();
        }
    }

    /// OSC 133, a shell's marks: where a prompt starts (A or N, and P
    /// with k=s for a continuation prompt), where the typed command
    /// starts (B or I), where its output starts (C) and that it ended
    /// (D with the exit status). The line of the cursor is flagged, and
    /// a pane hears of prompts and commands.
    fn osc_133<S: WriterSink>(&mut self, p: &[u8], cfg: &InputConfig, w: &mut ScreenWriter<'_, S>) {
        let s = w.screen_mut();
        let line = s.cy + s.grid.hsize;
        // The column is kept in a u_short in 3.8.
        let cx = s.cx as u16;
        let mut gl = (line < s.grid.hsize + s.grid.sy).then(|| s.grid.get_line(line));
        let mut mark_line = |flag: GridLineFlag, set: &dyn Fn(&mut tmux_grid::Osc133Data)| {
            if let Some(gl) = gl.as_deref_mut() {
                gl.flags |= flag;
                set(&mut gl.osc133);
            }
        };
        let mark = match p.first() {
            Some(b'A' | b'N') => {
                mark_line(GridLineFlag::START_PROMPT, &|od| {
                    *od = tmux_grid::Osc133Data::default();
                    od.prompt_col = cx;
                });
                Some(ShellMark::Prompt)
            }
            Some(b'P') => {
                // Only the first k=s counts, and only as a whole value.
                let second = p
                    .windows(4)
                    .position(|w| w == b";k=s")
                    .is_some_and(|i| matches!(p.get(i + 4), None | Some(b';')));
                let flag = if second {
                    GridLineFlag::SECOND_PROMPT
                } else {
                    GridLineFlag::START_PROMPT
                };
                mark_line(flag, &|od| od.prompt_col = cx);
                None
            }
            Some(b'B' | b'I') => {
                mark_line(GridLineFlag::START_COMMAND, &|od| od.cmd_col = cx);
                None
            }
            Some(b'C') => {
                mark_line(GridLineFlag::START_OUTPUT, &|od| od.out_start_col = cx);
                Some(ShellMark::CommandStarted)
            }
            Some(b'D') => {
                let status = osc_133_exit_status(p);
                mark_line(GridLineFlag::END_OUTPUT, &|od| {
                    od.out_end_col = cx;
                    // 3.8 keeps it in a u_char.
                    od.exit_status = status as u8;
                });
                Some(ShellMark::CommandFinished(status))
            }
            _ => None,
        };
        if let Some(mark) = mark
            && cfg.has_pane
        {
            self.effects.push(InputEffect::Shell(mark));
        }
    }
}

/// The exit status of OSC 133 D: the number after the first semicolon.
/// 0 when there is none or an option (`name=value`) stands there, 255
/// when it is no number from 0 to 255.
fn osc_133_exit_status(p: &[u8]) -> i32 {
    let Some(rest) = p.get(1..).and_then(|rest| rest.strip_prefix(b";")) else {
        return 0;
    };
    let status = rest.split(|&b| b == b';').next().unwrap_or(rest);
    if status.is_empty() || status.contains(&b'=') {
        return 0;
    }
    match super::number(status) {
        Some(n) if n <= 255 => n,
        _ => 255,
    }
}
