//! What a terminal sends, taken apart: keys, mouse reports and the
//! terminal's answers to tmux's questions.
//!
//! This is the parser of tty-keys.c without a tty or a client. A
//! [`KeyParser`] is given the bytes that wait in a terminal's input and
//! says what stands at their start as a [`Found`] value. It changes
//! nothing but its own mouse state. The owner removes the bytes, fires
//! the key, applies an answer and runs the escape timer.

#![forbid(unsafe_code)]

use tmux_utf8::{Utf8Data, Utf8State};

use super::table::{KeyTable, Lookup};
use crate::input::keys::{MOUSE_PARAM_BTN_OFF, MOUSE_PARAM_POS_OFF};
use crate::keys::codes::{
    C0, KEYC_CTRL, KEYC_IMPLIED_META, KEYC_IS_UNICODE, KEYC_MASK_KEY, KEYC_MASK_MODIFIERS,
    KEYC_META, KEYC_SHIFT, KeyCode, Keyc,
};
use crate::keys::mouse::MOUSE_WHEEL;
use crate::libc::wchar_t;
use crate::tty::features::Features;

/// What the parser may know about the terminal besides its bytes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct KeyConfig {
    /// The terminal's erase character (termios VERASE), None when it is
    /// switched off. The key with this value is `BSpace`.
    pub erase: Option<u8>,
}

/// What tmux has heard back from a terminal, and what it still waits
/// for. The side that writes to the terminal sets a question, the
/// parser looks here to tell an answer from keys, and the owner marks
/// an answer when the parser found one.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Queries {
    /// The primary device attributes have arrived (or were not asked).
    pub have_da: bool,
    /// The secondary device attributes have arrived.
    pub have_da2: bool,
    /// The extended device attributes (XTVERSION) have arrived.
    pub have_xda: bool,
    /// The answer about synchronized output (mode 2026) has arrived.
    pub have_sync: bool,
    /// The foreground colour was asked for and has not arrived
    /// (`TTY_WAITFG`).
    pub wait_fg: bool,
    /// The background colour was asked for and has not arrived
    /// (`TTY_WAITBG`).
    pub wait_bg: bool,
    /// refresh-client -l asked for the clipboard and waits for it.
    pub clipboard: bool,
    /// The terminal was asked for its size, because it gave no size in
    /// pixels, and the size in pixels has not arrived
    /// (`TTY_WINSIZEQUERY`).
    pub window_size: bool,
    /// The size was asked for and did not arrive in time. A late
    /// answer is still taken and the question is not asked again, but
    /// an escape is no longer waited on for it. tmux 3.8 has no such
    /// state: there the wait lasts as long as the client.
    pub window_size_given_up: bool,
}

impl Queries {
    /// Whether no device attributes of any kind have arrived.
    pub fn none_answered(self) -> bool {
        !(self.have_da || self.have_da2 || self.have_xda)
    }

    /// Whether the terminal owes an answer to any question. While it
    /// does, the owner waits longer on an escape, because an answer
    /// may arrive in pieces.
    pub fn open(self) -> bool {
        self.wait_fg
            || self.wait_bg
            || self.clipboard
            || (self.window_size && !self.window_size_given_up)
            || !(self.have_da && self.have_da2 && self.have_xda && self.have_sync)
    }

    /// Stops waiting for the answers to the questions asked at the
    /// start.
    pub fn answer_all(&mut self) {
        self.have_da = true;
        self.have_da2 = true;
        self.have_xda = true;
        self.have_sync = true;
    }
}

/// A mouse report: where and which buttons, and the same for the report
/// before it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MouseReport {
    pub x: u32,
    pub y: u32,
    pub b: u32,
    pub lx: u32,
    pub ly: u32,
    pub lb: u32,
    /// `M` or `m` for an SGR report, a space for the old form.
    pub sgr_type: u8,
    /// The buttons as the SGR report gave them.
    pub sgr_b: u32,
}

/// An answer of the terminal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Answer {
    /// An answer that was recognised and says nothing (it was empty).
    Nothing,
    /// The clipboard (OSC 52): which one, when the answer names exactly
    /// one, and its contents still in base64.
    Clipboard { clip: u8, base64: Vec<u8> },
    /// The mode report for synchronized output (DECRPM for 2026), and
    /// whether the terminal has the mode.
    Sync { supported: bool },
    /// Primary device attributes, with the features they stand for.
    DeviceAttributes { features: Features },
    /// Secondary device attributes, with the terminal they name.
    SecondaryDeviceAttributes { terminal: Option<&'static str> },
    /// Extended device attributes: the terminal's own name and version,
    /// and the terminal tmux knows by it.
    ExtendedDeviceAttributes {
        name: Vec<u8>,
        terminal: Option<&'static str>,
    },
    /// The size of the terminal in cells (`CSI 8 ; rows ; columns t`).
    SizeInCells { sx: u32, sy: u32 },
    /// The size of the terminal in pixels (`CSI 4 ; height ; width t`).
    SizeInPixels { xpixel: u32, ypixel: u32 },
    /// The foreground (OSC 10) or background (OSC 11) colour as the
    /// terminal wrote it.
    Colour { foreground: bool, text: Vec<u8> },
    /// A palette entry (OSC 4) with its colour as the terminal wrote it.
    Palette { index: i32, text: Vec<u8> },
}

/// What stands at the start of a terminal's input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Found {
    /// The start of something. More bytes or the escape timer decide.
    Partial,
    /// A key made of the first `size` bytes.
    Key { key: KeyCode, size: usize },
    /// A mouse report.
    Mouse { report: MouseReport, size: usize },
    /// Bytes to drop: a mouse report that makes no sense.
    Discard { size: usize },
    /// An answer of the terminal.
    Answer { answer: Answer, size: usize },
}

/// The verdict of one recogniser.
enum Seen<T> {
    /// Not this.
    No,
    /// It may become this with more bytes.
    Partial,
    /// This, in so many bytes.
    Yes(T, usize),
}

/// The parser of one terminal's input.
#[derive(Debug, Default)]
pub struct KeyParser {
    /// The terminal's keys.
    table: KeyTable,
    /// Where the last mouse report was, and its buttons.
    mouse_last: (u32, u32, u32),
    /// A paste start marker was seen and its end not yet
    /// (`TTY_BRACKETPASTE`).
    pasting: bool,
}

/// Whether `buf` starts with `prefix`, as far as it goes. The C code
/// checks byte by byte and asks for more when the bytes run out.
fn prefix(buf: &[u8], prefix: &[u8]) -> Seen<()> {
    for (i, &want) in prefix.iter().enumerate() {
        if buf[i] != want {
            return Seen::No;
        }
        if buf.len() == i + 1 {
            return Seen::Partial;
        }
    }
    Seen::Yes((), prefix.len())
}

/// C's strtoul over all of `text` in base 10, cut to 32 bits. 0 when
/// anything but the number is left over, as the callers want.
fn number_or_zero(text: &[u8]) -> u32 {
    let mut rest = text;
    while let [b, tail @ ..] = rest {
        if !matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
            break;
        }
        rest = tail;
    }
    let negative = match rest {
        [b'-', tail @ ..] => {
            rest = tail;
            true
        }
        [b'+', tail @ ..] => {
            rest = tail;
            false
        }
        _ => false,
    };
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        // Nothing was converted: the end pointer is the start, and only
        // an empty text ends there.
        return 0;
    }
    if digits != rest.len() {
        return 0;
    }
    let value = decimal(&rest[..digits]);
    (if negative { value.wrapping_neg() } else { value }) as u32
}

/// Digits as a 64 bit number that stops at the largest one, as strtoul
/// does.
fn decimal(digits: &[u8]) -> u64 {
    digits.iter().fold(0u64, |n, d| {
        n.saturating_mul(10).saturating_add(u64::from(d - b'0'))
    })
}

/// The numbers of a device attributes answer, separated by semicolons.
/// At most 32 are read. One that is not a number counts as 0.
fn parameters(text: &[u8]) -> Vec<u32> {
    text.split(|&b| b == b';').take(32).map(number_or_zero).collect()
}

/// The rest of a string answer after its first `start` bytes, up to an
/// ESC \ or a BEL: at most 127 bytes. The text keeps the ESC of an
/// ESC \ as its last byte, as C's copy does.
fn string_end(buf: &[u8], start: usize, bel: bool) -> Seen<()> {
    for i in 0..127 {
        if start + i == buf.len() {
            return Seen::Partial;
        }
        if buf[start + i - 1] == b'\x1b' && buf[start + i] == b'\\' {
            return Seen::Yes((), i);
        }
        if bel && buf[start + i] == b'\x07' {
            return Seen::Yes((), i);
        }
    }
    Seen::No
}

/// The number at the start of `text` for sscanf's `%u`, and what
/// follows it. The text has only digits and semicolons.
fn scan_number(text: &[u8]) -> Option<(u32, &[u8])> {
    let digits = text.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    Some((decimal(&text[..digits]) as u32, &text[digits..]))
}

/// Two numbers with a semicolon between them (`%u;%u`).
fn scan_pair(text: &[u8]) -> Option<(u32, u32)> {
    let (first, rest) = scan_number(text)?;
    let rest = rest.strip_prefix(b";")?;
    let (second, _) = scan_number(rest)?;
    Some((first, second))
}

/// The foreground flag and the text of a complete colour answer at
/// the start of `buf`, for a caller that has such an answer from
/// somewhere else than a terminal's input.
pub fn colour_answer(buf: &[u8]) -> Option<(bool, Vec<u8>)> {
    if buf.is_empty() {
        return None;
    }
    match KeyParser::colours(buf) {
        Seen::Yes(Answer::Colour { foreground, text }, _) => Some((foreground, text)),
        _ => None,
    }
}

impl KeyParser {
    /// Replaces the terminal's keys.
    pub fn set_table(&mut self, table: KeyTable) {
        self.table = table;
    }

    /// Whether `buf` is the start of a paste end marker inside a paste.
    /// The owner then waits longer than the escape time for the rest:
    /// a terminal may send a long paste in pieces.
    pub fn waits_for_paste_end(&self, buf: &[u8]) -> bool {
        const PASTE_END: &[u8] = b"\x1b[201~";
        self.pasting && !buf.is_empty() && buf.len() < PASTE_END.len() && PASTE_END.starts_with(buf)
    }

    /// Says what stands at the start of `buf`, which is not empty.
    ///
    /// `expired` is true when the escape timer ran out on these bytes:
    /// then nothing is partial any more, and the bytes are keys (answers
    /// are not looked for again, as in C).
    pub fn next(&mut self, buf: &[u8], expired: bool, cfg: KeyConfig, queries: Queries) -> Found {
        debug_assert!(!buf.is_empty());

        if !expired {
            macro_rules! answer {
                ($seen:expr) => {
                    match $seen {
                        Seen::Yes(answer, size) => return Found::Answer { answer, size },
                        Seen::Partial => return Found::Partial,
                        Seen::No => (),
                    }
                };
            }
            answer!(Self::clipboard(buf));
            answer!(Self::sync(buf, queries));
            answer!(Self::device_attributes(buf, queries));
            answer!(Self::device_attributes2(buf, queries));
            answer!(Self::extended_device_attributes(buf, queries));
            answer!(Self::colours(buf));
            answer!(Self::palette(buf));

            match self.mouse(buf) {
                Seen::Yes(Some(report), size) => return Found::Mouse { report, size },
                Seen::Yes(None, size) => return Found::Discard { size },
                Seen::Partial => return Found::Partial,
                Seen::No => (),
            }

            match Self::extended_key(buf, cfg) {
                Seen::Yes(key, size) => return Found::Key { key, size },
                Seen::Partial => return Found::Partial,
                Seen::No => (),
            }

            answer!(Self::window_size(buf, queries));
        }

        // Try to look up a complete key.
        match self.key(buf, expired) {
            Seen::Yes(key, size) => return Found::Key { key, size },
            Seen::Partial => return Found::Partial,
            Seen::No => (),
        }

        // If not a complete key, look for a key with an escape prefix
        // (the meta modifier).
        if buf[0] == b'\x1b' && buf.len() > 1 {
            match self.key(&buf[1..], expired) {
                Seen::Yes(key, size) => {
                    if key & KEYC_IMPLIED_META != 0 {
                        // We want the escape key as well as the xterm
                        // key, because the xterm sequence implicitly
                        // includes the escape (so if we see
                        // \x1b\x1b[1;3D we know it is an Escape followed
                        // by M-Left, not just M-Left).
                        return Found::Key { key: u64::from(b'\x1b'), size: 1 };
                    }
                    return Found::Key { key: key | KEYC_META, size: size + 1 };
                }
                Seen::Partial => return Found::Partial,
                Seen::No => (),
            }
        }

        // At this point, we know the key is not partial (with or without
        // escape). So pass it through even if the timer has not expired.
        let (mut key, size) = if buf[0] == b'\x1b' && buf.len() >= 2 {
            (u64::from(buf[1]) | KEYC_META, 2)
        } else {
            (u64::from(buf[0]), 1)
        };

        // C-Space is special.
        if (key & KEYC_MASK_KEY) == C0::Nul as u64 {
            key = u64::from(b' ') | KEYC_CTRL | (key & KEYC_META);
        }

        // Check for the backspace key using termios VERASE. The
        // terminfo kbs entry is extremely unreliable, so it cannot be
        // used. termios should have a better idea. This comes before
        // the control codes become Ctrl keys, so that an erase
        // character of ^H is found.
        if let Some(erase) = cfg.erase {
            if key == u64::from(erase) {
                key = Keyc::BSpace as u64;
            }
            if key == u64::from(erase) | KEYC_META {
                key = Keyc::BSpace as u64 | KEYC_META;
            }
        }

        // Fix up all C0 control codes that don't have a dedicated key
        // into corresponding Ctrl keys. Convert characters in the A-Z
        // range into lowercase, so ^A becomes a|CTRL.
        let mut onlykey = key & KEYC_MASK_KEY;
        if onlykey < 0x20
            && onlykey != C0::Ht as u64
            && onlykey != C0::Cr as u64
            && onlykey != C0::Esc as u64
        {
            onlykey |= 0x40;
            if (u64::from(b'A')..=u64::from(b'Z')).contains(&onlykey) {
                onlykey |= 0x20;
            }
            key = onlykey | KEYC_CTRL | (key & KEYC_META);
        }

        Found::Key { key, size }
    }

    /// A key of the table, or one UTF-8 character (`tty_keys_next1`).
    fn key(&mut self, buf: &[u8], expired: bool) -> Seen<KeyCode> {
        // Is this a known key?
        if let Lookup::Key { key, size, longer } = self.table.lookup(buf) {
            if longer && !expired {
                return Seen::Partial;
            }
            if (key & KEYC_MASK_KEY) == Keyc::PasteStart as KeyCode {
                self.pasting = true;
            } else if (key & KEYC_MASK_KEY) == Keyc::PasteEnd as KeyCode {
                self.pasting = false;
            }
            return Seen::Yes(key, size);
        }

        // Is this valid UTF-8?
        let Some(&first) = buf.first() else {
            return Seen::No;
        };
        let mut ud = Utf8Data::empty();
        let mut more = ud.open(first);
        if more == Utf8State::More {
            let size = ud.size as usize;
            if buf.len() < size {
                if !expired {
                    return Seen::Partial;
                }
                return Seen::No;
            }
            for &byte in &buf[1..size] {
                more = ud.append(byte);
            }
            if more != Utf8State::Done {
                return Seen::No;
            }
            return match ud.encode() {
                Ok(uc) => Seen::Yes(u64::from(uc), size),
                Err(_) => Seen::No,
            };
        }
        Seen::No
    }

    /// Extended key input (`tty_keys_extended_key`). It has two forms:
    /// \x1b[27;m;k~ and \x1b[k;mu, where k is the key as a number and m
    /// a modifier.
    fn extended_key(buf: &[u8], cfg: KeyConfig) -> Seen<KeyCode> {
        const TMP: usize = 64;
        let len = buf.len();

        // First two bytes are always \x1b[.
        match prefix(buf, b"\x1b[") {
            Seen::Yes(..) => (),
            Seen::Partial => return Seen::Partial,
            Seen::No => return Seen::No,
        }

        // Look for a terminator. Stop at either '~' or anything that
        // isn't a number or ';'.
        let mut end = 2;
        while end < len && end != TMP {
            if buf[end] == b'~' {
                break;
            }
            if !buf[end].is_ascii_digit() && buf[end] != b';' {
                break;
            }
            end += 1;
        }
        if end == len {
            return Seen::Partial;
        }
        if end == TMP || (buf[end] != b'~' && buf[end] != b'u') {
            return Seen::No;
        }
        let text = &buf[2..end];

        // Try to parse either form of key.
        let (number, mut modifiers) = if buf[end] == b'~' {
            let Some(rest) = text.strip_prefix(b"27;") else {
                return Seen::No;
            };
            match scan_pair(rest) {
                Some((modifiers, number)) => (number, modifiers),
                None => return Seen::No,
            }
        } else {
            match scan_pair(text) {
                Some(pair) => pair,
                None => return Seen::No,
            }
        };
        let size = end + 1;

        // Store the key.
        let is_erase = cfg.erase.is_some_and(|erase| number == u32::from(erase));
        let mut nkey: KeyCode = if is_erase {
            Keyc::BSpace as KeyCode
        } else {
            KeyCode::from(number)
        };

        // Convert UTF-32 codepoint into internal representation.
        if nkey != Keyc::BSpace as KeyCode && (nkey & !0x7f) != 0 {
            match Utf8Data::from_wchar(nkey as wchar_t).and_then(|d| d.encode().ok()) {
                Some(enc) => nkey = KeyCode::from(enc),
                None => return Seen::No,
            }
        }

        // Update the modifiers.
        if modifiers > 0 {
            modifiers -= 1;
            if (modifiers & 1) != 0 {
                nkey |= KEYC_SHIFT;
            }
            if (modifiers & 2) != 0 {
                nkey |= KEYC_META | KEYC_IMPLIED_META; // Alt
            }
            if (modifiers & 4) != 0 {
                nkey |= KEYC_CTRL;
            }
            if (modifiers & 8) != 0 {
                nkey |= KEYC_META | KEYC_IMPLIED_META; // Meta
            }
        }

        // Convert S-Tab into Backtab.
        if (nkey & KEYC_MASK_KEY) == u64::from(b'\x09') && (nkey & KEYC_SHIFT) != 0 {
            nkey = (Keyc::BTab as u64) | (nkey & !KEYC_MASK_KEY & !KEYC_SHIFT);
        }

        // Deal with the Shift modifier when present alone. The problem
        // is that in mode 2 some terminals would report shifted keys,
        // like S-a, as just A, and some as S-A.
        //
        // Because we need an unambiguous internal representation, and
        // because restoring the Shift modifier when it's missing would
        // require knowing the keyboard layout, and because S-A would
        // cause a lot of issues downstream, we choose to lose the Shift
        // for all printable characters.
        //
        // That still leaves some ambiguity, such as C-S-A vs. C-A, but
        // that's OK, and applications can handle that.
        let onlykey: KeyCode = nkey & KEYC_MASK_KEY;
        if ((onlykey > 0x20 && onlykey < 0x7f) || KEYC_IS_UNICODE(nkey))
            && (nkey & KEYC_MASK_MODIFIERS) == KEYC_SHIFT
        {
            nkey &= !KEYC_SHIFT;
        }

        Seen::Yes(nkey, size)
    }

    /// The answer to the question about the terminal's size
    /// (`tty_keys_winsz`), only while it is waited for.
    fn window_size(buf: &[u8], queries: Queries) -> Seen<Answer> {
        const TMP: usize = 64;
        let len = buf.len();

        // If we did not request this, ignore it.
        if !queries.window_size {
            return Seen::No;
        }

        // First two bytes are always \x1b[.
        match prefix(buf, b"\x1b[") {
            Seen::Yes(..) => (),
            Seen::Partial => return Seen::Partial,
            Seen::No => return Seen::No,
        }

        // Stop at either 't' or anything that isn't a number or ';'.
        let mut end = 2;
        while end < len && end != TMP {
            if buf[end] == b't' {
                break;
            }
            if !buf[end].is_ascii_digit() && buf[end] != b';' {
                break;
            }
            end += 1;
        }
        if end == len {
            return Seen::Partial;
        }
        if end == TMP || buf[end] != b't' {
            return Seen::No;
        }
        let text = &buf[2..end];

        // Try to parse the window size sequence.
        if let Some((sy, sx)) = text.strip_prefix(b"8;").and_then(scan_pair) {
            return Seen::Yes(Answer::SizeInCells { sx, sy }, end + 1);
        }
        if let Some((ypixel, xpixel)) = text.strip_prefix(b"4;").and_then(scan_pair) {
            return Seen::Yes(Answer::SizeInPixels { xpixel, ypixel }, end + 1);
        }
        Seen::No
    }

    /// Mouse input (`tty_keys_mouse`). `Yes(None, size)` is a report
    /// that makes no sense and is dropped.
    ///
    /// Standard mouse sequences are \x1b[M followed by three characters
    /// indicating button, X and Y, all based at 32 with 1,1 top-left.
    ///
    /// SGR extended mouse sequences are \x1b[< followed by three numbers
    /// in decimal and separated by semicolons indicating button, X and
    /// Y. A trailing 'M' is click or scroll and trailing 'm' release.
    /// All are based at 0 with 1,1 top-left.
    fn mouse(&mut self, buf: &[u8]) -> Seen<Option<MouseReport>> {
        let len = buf.len();
        let (mut x, mut y, mut b): (u32, u32, u32) = (0, 0, 0);
        let mut sgr_b: u32 = 0;
        let mut sgr_type = b' ';
        let mut size;

        // First two bytes are always \x1b[.
        match prefix(buf, b"\x1b[") {
            Seen::Yes(..) => (),
            Seen::Partial => return Seen::Partial,
            Seen::No => return Seen::No,
        }

        // Third byte is M in old standard (and UTF-8 extension which we
        // do not support), < in SGR extension.
        if buf[2] == b'M' {
            // Read the three inputs.
            size = 3;
            for i in 0..3 {
                if len <= size {
                    return Seen::Partial;
                }
                let ch = u32::from(buf[size]);
                size += 1;
                match i {
                    0 => b = ch,
                    1 => x = ch,
                    _ => y = ch,
                }
            }

            // Check and return the mouse input.
            if b < MOUSE_PARAM_BTN_OFF || x < MOUSE_PARAM_POS_OFF || y < MOUSE_PARAM_POS_OFF {
                return Seen::Yes(None, size);
            }
            b -= MOUSE_PARAM_BTN_OFF;
            x -= MOUSE_PARAM_POS_OFF;
            y -= MOUSE_PARAM_POS_OFF;
        } else if buf[2] == b'<' {
            // Read the three inputs. C's unsigned arithmetic wraps for
            // a number that is too long.
            size = 3;
            let mut ch;
            for (value, ends) in [(&mut sgr_b, &b";"[..]), (&mut x, b";"), (&mut y, b"Mm")] {
                loop {
                    if len <= size {
                        return Seen::Partial;
                    }
                    ch = buf[size];
                    size += 1;
                    if ends.contains(&ch) {
                        break;
                    }
                    if !ch.is_ascii_digit() {
                        return Seen::No;
                    }
                    *value = value.wrapping_mul(10).wrapping_add(u32::from(ch - b'0'));
                }
                sgr_type = ch;
            }

            // Check and return the mouse input.
            if x < 1 || y < 1 {
                return Seen::Yes(None, size);
            }
            x -= 1;
            y -= 1;
            b = sgr_b;

            // Type is M for press, m for release.
            if sgr_type == b'm' {
                b = 3;
            }

            // Some terminals (like PuTTY 0.63) mistakenly send
            // button-release events for scroll-wheel button-press event.
            // Discard it before it reaches any program running inside
            // tmux.
            if sgr_type == b'm' && MOUSE_WHEEL(sgr_b) {
                return Seen::Yes(None, size);
            }
        } else {
            return Seen::No;
        }

        // Fill the report and update the last mouse state.
        let (lx, ly, lb) = self.mouse_last;
        self.mouse_last = (x, y, b);
        Seen::Yes(
            Some(MouseReport {
                x,
                y,
                b,
                lx,
                ly,
                lb,
                sgr_type,
                sgr_b,
            }),
            size,
        )
    }

    /// OSC 52 clipboard input (`tty_keys_clipboard`).
    fn clipboard(buf: &[u8]) -> Seen<Answer> {
        let len = buf.len();

        // First five bytes are always \x1b]52;.
        match prefix(buf, b"\x1b]52;") {
            Seen::Yes(..) => (),
            Seen::Partial => return Seen::Partial,
            Seen::No => return Seen::No,
        }

        // Find the terminator if any.
        let mut terminator = 0;
        let mut end = 5;
        while end < len {
            if buf[end] == b'\x07' {
                terminator = 1;
                break;
            }
            if end > 5 && buf[end - 1] == b'\x1b' && buf[end] == b'\\' {
                terminator = 2;
                break;
            }
            end += 1;
        }
        if end == len {
            return Seen::Partial;
        }
        let size = end + 1;

        // Skip the initial part, and what is left ends where the
        // terminator starts.
        let mut text = &buf[5..end - (terminator - 1)];

        // Save which clipboard was used from the second argument. If
        // more than one is specified (should not happen), ignore the
        // argument.
        let mut clip = 0;
        if text.len() >= 2 && text[0] != b';' && text[1] == b';' {
            clip = text[0];
        }

        // Skip the second argument.
        while let [first, rest @ ..] = text {
            if *first == b';' {
                break;
            }
            text = rest;
        }
        if text.len() <= 1 {
            return Seen::Yes(Answer::Nothing, size);
        }
        Seen::Yes(
            Answer::Clipboard {
                clip,
                base64: text[1..].to_vec(),
            },
            size,
        )
    }

    /// The answer about synchronized output (`tty_keys_sync`), which is
    /// always \x1b[?2026;Ps$y.
    fn sync(buf: &[u8], queries: Queries) -> Seen<Answer> {
        const PREFIX: &[u8] = b"\x1b[?2026;";
        if queries.have_sync {
            return Seen::No;
        }
        for (i, &want) in PREFIX.iter().enumerate() {
            if i == buf.len() {
                return Seen::Partial;
            }
            if buf[i] != want {
                return Seen::No;
            }
        }
        let rest = &buf[PREFIX.len()..];
        let Some(&status) = rest.first() else {
            return Seen::Partial;
        };
        if !(b'0'..=b'4').contains(&status) {
            return Seen::No;
        }
        for (i, &want) in b"$y".iter().enumerate() {
            match rest.get(1 + i) {
                None => return Seen::Partial,
                Some(&byte) if byte != want => return Seen::No,
                Some(_) => (),
            }
        }
        Seen::Yes(
            Answer::Sync {
                supported: matches!(status, b'1'..=b'3'),
            },
            PREFIX.len() + 3,
        )
    }

    /// The text of a device attributes answer after its three byte
    /// `start`, up to the `c` that ends it.
    fn attributes_text<'a>(buf: &'a [u8], start: &[u8]) -> Seen<&'a [u8]> {
        match prefix(buf, start) {
            Seen::Yes(..) => (),
            Seen::Partial => return Seen::Partial,
            Seen::No => return Seen::No,
        }
        // Copy the rest up to a c. Another lower case letter ends
        // something that is no device attributes answer (a mode report
        // ends in y).
        for i in 0..128 {
            if 3 + i == buf.len() {
                return Seen::Partial;
            }
            if buf[3 + i].is_ascii_lowercase() {
                if buf[3 + i] != b'c' {
                    return Seen::No;
                }
                return Seen::Yes(&buf[3..3 + i], 4 + i);
            }
        }
        Seen::No
    }

    /// Primary device attributes (`tty_keys_device_attributes`).
    fn device_attributes(buf: &[u8], queries: Queries) -> Seen<Answer> {
        if queries.have_da {
            return Seen::No;
        }
        // First three bytes are always \x1b[?.
        let (text, size) = match Self::attributes_text(buf, b"\x1b[?") {
            Seen::Yes(text, size) => (text, size),
            Seen::Partial => return Seen::Partial,
            Seen::No => return Seen::No,
        };
        let p = parameters(text);

        // Add terminal features.
        let mut features = Features::empty();
        if matches!(p[0], 61..=65) {
            // level 1-5
            for &attribute in &p[1..] {
                features |= Features::named(match attribute {
                    4 => "sixel",
                    21 => "margins",
                    28 => "rectfill",
                    52 => "clipboard",
                    _ => continue,
                });
            }
        }
        Seen::Yes(Answer::DeviceAttributes { features }, size)
    }

    /// Secondary device attributes (`tty_keys_device_attributes2`).
    fn device_attributes2(buf: &[u8], queries: Queries) -> Seen<Answer> {
        if queries.have_da2 {
            return Seen::No;
        }
        // First three bytes are always \x1b[>.
        let (text, size) = match Self::attributes_text(buf, b"\x1b[>") {
            Seen::Yes(text, size) => (text, size),
            Seen::Partial => return Seen::Partial,
            Seen::No => return Seen::No,
        };
        let p = parameters(text);

        // The first number names some terminals by a letter.
        let terminal = match p[0] {
            77 => Some("mintty"),       // 'M'
            84 => Some("tmux"),         // 'T'
            85 => Some("rxvt-unicode"), // 'U'
            _ => None,
        };
        Seen::Yes(Answer::SecondaryDeviceAttributes { terminal }, size)
    }

    /// Extended device attributes (`tty_keys_extended_device_attributes`).
    fn extended_device_attributes(buf: &[u8], queries: Queries) -> Seen<Answer> {
        if queries.have_xda {
            return Seen::No;
        }
        // First four bytes are always \x1bP>|.
        match prefix(buf, b"\x1bP>|") {
            Seen::Yes(..) => (),
            Seen::Partial => return Seen::Partial,
            Seen::No => return Seen::No,
        }
        // Copy the rest up to \x1b\.
        let i = match string_end(buf, 4, false) {
            Seen::Yes((), i) => i,
            Seen::Partial => return Seen::Partial,
            Seen::No => return Seen::No,
        };
        // The byte before the backslash is the ESC, so i is at least 1.
        let name = &buf[4..4 + i - 1];

        // Add terminal features.
        let terminal = if name.starts_with(b"iTerm2 ") {
            Some("iTerm2")
        } else if name.starts_with(b"tmux ") {
            Some("tmux")
        } else if name.starts_with(b"XTerm(") {
            Some("XTerm")
        } else if name.starts_with(b"mintty ") {
            Some("mintty")
        } else if name.starts_with(b"foot(") {
            Some("foot")
        } else if name.starts_with(b"WezTerm") {
            // C compares seven bytes of "WezTerm ", so not the space.
            Some("WezTerm")
        } else if name.starts_with(b"ghostty ") {
            Some("ghostty")
        } else if name.starts_with(b"Rio ") {
            Some("Rio")
        } else {
            None
        };
        // C's string ends at a NUL byte.
        let name = name.split(|&b| b == 0).next().unwrap_or_default();
        Seen::Yes(
            Answer::ExtendedDeviceAttributes {
                name: name.to_vec(),
                terminal,
            },
            5 + i,
        )
    }

    /// The text of an OSC answer between its first `start` bytes and
    /// its ESC \ or BEL, and the answer's size. None for an answer with
    /// nothing in it.
    fn osc_text(buf: &[u8], start: usize) -> Seen<Option<&[u8]>> {
        let i = match string_end(buf, start, true) {
            Seen::Yes((), i) => i,
            Seen::Partial => return Seen::Partial,
            Seen::No => return Seen::No,
        };
        let size = start + 1 + i;
        if i == 0 {
            return Seen::Yes(None, size);
        }
        let mut text = &buf[start..start + i];
        if text.last() == Some(&b'\x1b') {
            text = &text[..text.len() - 1];
        }
        Seen::Yes(Some(text), size)
    }

    /// Foreground or background colour input (`tty_keys_colours`).
    fn colours(buf: &[u8]) -> Seen<Answer> {
        // First five bytes are always \x1b]1, 0 or 1, and ;.
        match prefix(buf, b"\x1b]1") {
            Seen::Yes(..) => (),
            Seen::Partial => return Seen::Partial,
            Seen::No => return Seen::No,
        }
        if buf[3] != b'0' && buf[3] != b'1' {
            return Seen::No;
        }
        if buf.len() == 4 {
            return Seen::Partial;
        }
        if buf[4] != b';' {
            return Seen::No;
        }
        if buf.len() == 5 {
            return Seen::Partial;
        }
        match Self::osc_text(buf, 5) {
            Seen::Yes(None, size) => Seen::Yes(Answer::Nothing, size),
            Seen::Yes(Some(text), size) => Seen::Yes(
                Answer::Colour {
                    foreground: buf[3] == b'0',
                    // C's string ends at a NUL byte.
                    text: text.split(|&b| b == 0).next().unwrap_or_default().to_vec(),
                },
                size,
            ),
            Seen::Partial => Seen::Partial,
            Seen::No => Seen::No,
        }
    }

    /// An OSC 4 palette colour answer (`tty_keys_palette`).
    fn palette(buf: &[u8]) -> Seen<Answer> {
        // First four bytes are always \x1b]4;.
        match prefix(buf, b"\x1b]4;") {
            Seen::Yes(..) => (),
            Seen::Partial => return Seen::Partial,
            Seen::No => return Seen::No,
        }
        let (text, size) = match Self::osc_text(buf, 4) {
            Seen::Yes(None, size) => return Seen::Yes(Answer::Nothing, size),
            Seen::Yes(Some(text), size) => (text, size),
            Seen::Partial => return Seen::Partial,
            Seen::No => return Seen::No,
        };

        // Parse index. Without digits strtol gives 0.
        let digits = text.iter().take_while(|b| b.is_ascii_digit()).count();
        if text.get(digits) != Some(&b';') {
            return Seen::No;
        }
        let index = if digits == 0 {
            Some(0)
        } else {
            std::str::from_utf8(&text[..digits])
                .ok()
                .and_then(|s| s.parse::<i32>().ok())
        };
        let Some(index) = index.filter(|index| (0..=255).contains(index)) else {
            return Seen::No;
        };
        // C's string ends at a NUL byte.
        let text = &text[digits + 1..];
        Seen::Yes(
            Answer::Palette {
                index,
                text: text.split(|&b| b == 0).next().unwrap_or_default().to_vec(),
            },
            size,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::write::test_utf8_locale;
    use crate::tty::term::desc::Term;
    use crate::keys::codes::{KEYC_CURSOR, KEYC_USER};

    const ERASE: KeyConfig = KeyConfig { erase: Some(0x7f) };
    const ASKED: Queries = Queries {
        have_da: false,
        have_da2: false,
        have_xda: false,
        have_sync: false,
        wait_fg: false,
        wait_bg: false,
        clipboard: false,
        window_size: false,
        window_size_given_up: false,
    };
    const ANSWERED: Queries = Queries {
        have_da: true,
        have_da2: true,
        have_xda: true,
        have_sync: true,
        wait_fg: false,
        wait_bg: false,
        clipboard: false,
        window_size: false,
        window_size_given_up: false,
    };

    /// A parser for a small terminal. Decoding a character needs a
    /// UTF-8 locale, as the server has.
    fn parser() -> KeyParser {
        test_utf8_locale();
        let term = Term::from_caps(
            b"xterm",
            &[b"kcuu1=\x1bOA", b"kf1=\x1bOP", b"kdch1=\x1b[3~", b"kLFT5=\x1b[1;5D"],
        );
        let mut parser = KeyParser::default();
        parser.set_table(KeyTable::build(&term, &[(3, b"\x1b[1".to_vec())]));
        parser
    }

    fn next(buf: &[u8]) -> Found {
        parser().next(buf, false, ERASE, ASKED)
    }

    fn expired(buf: &[u8]) -> Found {
        parser().next(buf, true, ERASE, ASKED)
    }

    fn key(key: KeyCode, size: usize) -> Found {
        Found::Key { key, size }
    }

    fn answer(answer: Answer, size: usize) -> Found {
        Found::Answer { answer, size }
    }

    #[test]
    fn plain_bytes_are_keys() {
        assert_eq!(next(b"a"), key(u64::from(b'a'), 1));
        assert_eq!(next(b"ab"), key(u64::from(b'a'), 1));
        assert_eq!(next(b"\r"), key(u64::from(b'\r'), 1));
        assert_eq!(next(b"\t"), key(u64::from(b'\t'), 1));
    }

    #[test]
    fn control_bytes_are_ctrl_keys() {
        assert_eq!(next(b"\x01"), key(u64::from(b'a') | KEYC_CTRL, 1));
        assert_eq!(next(b"\x1a"), key(u64::from(b'z') | KEYC_CTRL, 1));
        assert_eq!(next(b"\x1c"), key(u64::from(b'\\') | KEYC_CTRL, 1));
        assert_eq!(next(b"\x00"), key(u64::from(b' ') | KEYC_CTRL, 1));
        assert_eq!(next(b"\x1b\x00"), key(u64::from(b' ') | KEYC_CTRL | KEYC_META, 2));
        assert_eq!(next(b"\x1b\x01"), key(u64::from(b'a') | KEYC_CTRL | KEYC_META, 2));
    }

    #[test]
    fn the_erase_character_is_backspace() {
        assert_eq!(next(b"\x7f"), key(Keyc::BSpace as u64, 1));
        assert_eq!(next(b"\x1b\x7f"), key(Keyc::BSpace as u64 | KEYC_META, 2));
        // The check comes before a control byte becomes a Ctrl key, so
        // an erase character of ^H is found.
        let other = KeyConfig { erase: Some(0x08) };
        assert_eq!(
            parser().next(b"\x08", false, other, ASKED),
            key(Keyc::BSpace as u64, 1)
        );
        assert_eq!(
            parser().next(b"\x1b\x08", false, other, ASKED),
            key(Keyc::BSpace as u64 | KEYC_META, 2)
        );
        assert_eq!(parser().next(b"\x7f", false, other, ASKED), key(0x7f, 1));
        let off = KeyConfig { erase: None };
        assert_eq!(parser().next(b"\x7f", false, off, ASKED), key(0x7f, 1));
    }

    #[test]
    fn an_escape_alone_waits_and_then_is_a_key() {
        assert_eq!(next(b"\x1b"), Found::Partial);
        assert_eq!(expired(b"\x1b"), key(0x1b, 1));
    }

    #[test]
    fn an_escape_before_a_byte_is_meta() {
        assert_eq!(next(b"\x1bx"), key(u64::from(b'x') | KEYC_META, 2));
        assert_eq!(next(b"\x1bxy"), key(u64::from(b'x') | KEYC_META, 2));
    }

    #[test]
    fn keys_of_the_table() {
        assert_eq!(next(b"\x1bOA"), key(Keyc::Up as u64 | KEYC_CURSOR, 3));
        assert_eq!(next(b"\x1b[3~z"), key(Keyc::Dc as u64, 4));
        // The start of a key is not waited for by the table: what waits
        // on an escape and a bracket are the answers, the mouse and the
        // extended keys, which all start so.
        assert_eq!(next(b"\x1bO"), key(u64::from(b'O') | KEYC_META, 2));
        assert_eq!(next(b"\x1b["), Found::Partial);
        // A key that longer keys start with waits for the timer.
        assert_eq!(next(b"\x1b[1"), Found::Partial);
        assert_eq!(expired(b"\x1b[1"), key(KEYC_USER + 3, 3));
        assert_eq!(expired(b"\x1b["), key(u64::from(b'[') | KEYC_META, 2));
    }

    #[test]
    fn an_escape_before_a_key_of_the_table_is_meta() {
        assert_eq!(
            next(b"\x1b\x1b[3~"),
            key(Keyc::Dc as u64 | KEYC_META, 5)
        );
        // A key that has meta by itself keeps the escape as a key.
        assert_eq!(next(b"\x1b\x1b[1;3D"), key(0x1b, 1));
    }

    #[test]
    fn utf8_characters_are_keys() {
        let Found::Key { key: k, size } = next("éa".as_bytes()) else {
            panic!("not a key");
        };
        assert_eq!(size, 2);
        assert!(KEYC_IS_UNICODE(k));
        // The start of a character waits, and when the timer runs out
        // the byte is passed on.
        assert_eq!(next(b"\xc3"), Found::Partial);
        assert_eq!(expired(b"\xc3"), key(0xc3, 1));
        // A byte that starts nothing.
        assert_eq!(next(b"\xff"), key(0xff, 1));
        assert_eq!(next(b"\xc3\x28"), key(0xc3, 1));
        // Meta with a character.
        let Found::Key { key: k, size } = next("\x1bé".as_bytes()) else {
            panic!("not a key");
        };
        assert_eq!(size, 3);
        assert_ne!(k & KEYC_META, 0);
    }

    #[test]
    fn extended_keys_in_both_forms() {
        assert_eq!(next(b"\x1b[27;5;97~"), key(u64::from(b'a') | KEYC_CTRL, 10));
        assert_eq!(next(b"\x1b[97;5u"), key(u64::from(b'a') | KEYC_CTRL, 7));
        assert_eq!(
            next(b"\x1b[97;3u"),
            key(u64::from(b'a') | KEYC_META | KEYC_IMPLIED_META, 7)
        );
        // Shift alone is dropped from a printable key.
        assert_eq!(next(b"\x1b[65;2u"), key(u64::from(b'A'), 7));
        assert_eq!(
            next(b"\x1b[65;6u"),
            key(u64::from(b'A') | KEYC_SHIFT | KEYC_CTRL, 7)
        );
        // Shift and Tab is the back tab.
        assert_eq!(next(b"\x1b[9;2u"), key(Keyc::BTab as u64, 6));
        // The erase character.
        assert_eq!(
            next(b"\x1b[127;5u"),
            key(Keyc::BSpace as u64 | KEYC_CTRL, 8)
        );
        // A character beyond ASCII.
        let Found::Key { key: k, size } = next(b"\x1b[233;5u") else {
            panic!("not a key");
        };
        assert_eq!(size, 8);
        assert!(KEYC_IS_UNICODE(k & KEYC_MASK_KEY));
        assert_ne!(k & KEYC_CTRL, 0);
    }

    #[test]
    fn extended_keys_in_parts_wait() {
        assert_eq!(next(b"\x1b["), Found::Partial);
        assert_eq!(next(b"\x1b[27;5;9"), Found::Partial);
        assert_eq!(next(b"\x1b[97;"), Found::Partial);
    }

    #[test]
    fn what_looks_like_an_extended_key_and_is_none() {
        // One number only: not a key, the bytes are passed on.
        assert_eq!(next(b"\x1b[97u"), key(u64::from(b'[') | KEYC_META, 2));
        assert_eq!(next(b"\x1b[28;5;97~"), key(u64::from(b'[') | KEYC_META, 2));
    }

    fn report(x: u32, y: u32, b: u32, sgr_type: u8, sgr_b: u32) -> MouseReport {
        MouseReport {
            x,
            y,
            b,
            lx: 0,
            ly: 0,
            lb: 0,
            sgr_type,
            sgr_b,
        }
    }

    #[test]
    fn mouse_reports_in_the_old_form() {
        assert_eq!(
            next(b"\x1b[M\x20\x25\x26"),
            Found::Mouse {
                report: report(4, 5, 0, b' ', 0),
                size: 6
            }
        );
        assert_eq!(next(b"\x1b[M\x20\x25"), Found::Partial);
        // A position before the first column makes no sense.
        assert_eq!(next(b"\x1b[M\x20\x20\x26"), Found::Discard { size: 6 });
    }

    #[test]
    fn mouse_reports_in_the_sgr_form() {
        assert_eq!(
            next(b"\x1b[<0;5;6Mx"),
            Found::Mouse {
                report: report(4, 5, 0, b'M', 0),
                size: 9
            }
        );
        // A release has button 3 and keeps the button it names.
        assert_eq!(
            next(b"\x1b[<2;5;6m"),
            Found::Mouse {
                report: report(4, 5, 3, b'm', 2),
                size: 9
            }
        );
        assert_eq!(next(b"\x1b[<0;5;"), Found::Partial);
        assert_eq!(next(b"\x1b[<0;0;6M"), Found::Discard { size: 9 });
        // The release of a wheel "button".
        assert_eq!(next(b"\x1b[<64;5;6m"), Found::Discard { size: 10 });
        // Not a number: the bytes are keys.
        assert_eq!(next(b"\x1b[<0;x"), key(u64::from(b'[') | KEYC_META, 2));
        // A number that is too long wraps, as in C.
        assert!(matches!(next(b"\x1b[<99999999999;5;6M"), Found::Mouse { .. }));
    }

    #[test]
    fn a_mouse_report_remembers_the_one_before() {
        let mut p = parser();
        p.next(b"\x1b[<0;5;6M", false, ERASE, ASKED);
        let Found::Mouse { report, .. } = p.next(b"\x1b[<32;8;9M", false, ERASE, ASKED) else {
            panic!("not a report");
        };
        assert_eq!((report.lx, report.ly, report.lb), (4, 5, 0));
        assert_eq!((report.x, report.y, report.b), (7, 8, 32));
    }

    #[test]
    fn the_start_of_a_paste_end_is_waited_for_inside_a_paste() {
        let mut p = parser();
        assert!(!p.waits_for_paste_end(b"\x1b[20"));
        assert_eq!(
            p.next(b"\x1b[200~text", false, ERASE, ASKED),
            key(Keyc::PasteStart as u64 | KEYC_IMPLIED_META, 6)
        );
        assert!(p.waits_for_paste_end(b"\x1b"));
        assert!(p.waits_for_paste_end(b"\x1b[20"));
        assert!(p.waits_for_paste_end(b"\x1b[201"));
        // The whole marker is not a start, and other bytes are none.
        assert!(!p.waits_for_paste_end(b"\x1b[201~"));
        assert!(!p.waits_for_paste_end(b"\x1b[21"));
        assert!(!p.waits_for_paste_end(b""));
        assert_eq!(
            p.next(b"\x1b[201~", false, ERASE, ASKED),
            key(Keyc::PasteEnd as u64 | KEYC_IMPLIED_META, 6)
        );
        assert!(!p.waits_for_paste_end(b"\x1b[20"));
    }

    #[test]
    fn the_clipboard_answer() {
        assert_eq!(
            next(b"\x1b]52;c;aGVsbG8=\x07k"),
            answer(
                Answer::Clipboard {
                    clip: b'c',
                    base64: b"aGVsbG8=".to_vec()
                },
                16
            )
        );
        assert_eq!(
            next(b"\x1b]52;c;aGVsbG8=\x1b\\"),
            answer(
                Answer::Clipboard {
                    clip: b'c',
                    base64: b"aGVsbG8=".to_vec()
                },
                17
            )
        );
        // Two clipboards named: none is kept.
        assert_eq!(
            next(b"\x1b]52;pc;YQ==\x07"),
            answer(
                Answer::Clipboard {
                    clip: 0,
                    base64: b"YQ==".to_vec()
                },
                13
            )
        );
        assert_eq!(next(b"\x1b]52;\x07"), answer(Answer::Nothing, 6));
        assert_eq!(next(b"\x1b]52;c;\x07"), answer(Answer::Nothing, 8));
        assert_eq!(next(b"\x1b]52;c;aGVs"), Found::Partial);
        assert_eq!(next(b"\x1b]5"), Found::Partial);
    }

    #[test]
    fn device_attributes_give_features() {
        assert_eq!(
            next(b"\x1b[?62;4;21;28c"),
            answer(
                Answer::DeviceAttributes {
                    features: Features::named("sixel") | Features::named("margins") | Features::named("rectfill")
                },
                14
            )
        );
        // Only levels 1 to 5 have features.
        assert_eq!(
            next(b"\x1b[?1;4c"),
            answer(Answer::DeviceAttributes { features: Features::empty() }, 7)
        );
        assert_eq!(
            next(b"\x1b[?62;52c"),
            answer(
                Answer::DeviceAttributes {
                    features: Features::named("clipboard")
                },
                9
            )
        );
        assert_eq!(next(b"\x1b[?62;4"), Found::Partial);
        // Another letter than c ends something else.
        assert_eq!(next(b"\x1b[?2027;2$y"), key(u64::from(b'[') | KEYC_META, 2));
        assert_eq!(next(b"\x1b[>1;2x"), key(u64::from(b'[') | KEYC_META, 2));
        // What is no number counts as 0.
        assert_eq!(
            next(b"\x1b[?65;X;21c"),
            answer(
                Answer::DeviceAttributes {
                    features: Features::named("margins")
                },
                11
            )
        );
        assert_eq!(
            next(b"\x1b[?c"),
            answer(Answer::DeviceAttributes { features: Features::empty() }, 4)
        );
    }

    #[test]
    fn the_mode_report_for_synchronized_output() {
        for (status, supported) in [(b'0', false), (b'1', true), (b'2', true), (b'3', true), (b'4', false)] {
            let mut report = b"\x1b[?2026;".to_vec();
            report.extend_from_slice(&[status, b'$', b'y', b'k']);
            assert_eq!(next(&report), answer(Answer::Sync { supported }, 11));
        }
        assert_eq!(next(b"\x1b[?2026;"), Found::Partial);
        assert_eq!(next(b"\x1b[?2026;1"), Found::Partial);
        assert_eq!(next(b"\x1b[?2026;1$"), Found::Partial);
        assert_eq!(next(b"\x1b[?20"), Found::Partial);
        // Not this report: the bytes are keys.
        assert_eq!(next(b"\x1b[?2026;5$y"), key(u64::from(b'[') | KEYC_META, 2));
        assert_eq!(next(b"\x1b[?2026;1$z"), key(u64::from(b'[') | KEYC_META, 2));
        assert_eq!(next(b"\x1b[?2027;1$y"), key(u64::from(b'[') | KEYC_META, 2));
        // The answer has arrived already.
        assert_eq!(
            parser().next(b"\x1b[?2026;1$y", false, ERASE, ANSWERED),
            key(u64::from(b'[') | KEYC_META, 2)
        );
    }

    #[test]
    fn any_open_question_counts() {
        assert!(ASKED.open());
        assert!(!ANSWERED.open());
        assert!(
            Queries {
                have_sync: false,
                ..ANSWERED
            }
            .open()
        );
        assert!(Queries { wait_fg: true, ..ANSWERED }.open());
        assert!(Queries { wait_bg: true, ..ANSWERED }.open());
        assert!(Queries { clipboard: true, ..ANSWERED }.open());
        assert!(
            Queries {
                window_size: true,
                ..ANSWERED
            }
            .open()
        );
        // A size that did not come in time is not waited for.
        assert!(
            !Queries {
                window_size: true,
                window_size_given_up: true,
                ..ANSWERED
            }
            .open()
        );
        let mut q = ASKED;
        q.answer_all();
        assert!(!q.open());
    }

    #[test]
    fn a_size_that_was_given_up_is_still_taken() {
        let late = Queries {
            window_size: true,
            window_size_given_up: true,
            ..ANSWERED
        };
        assert_eq!(
            parser().next(b"\x1b[4;480;800t", false, ERASE, late),
            answer(Answer::SizeInPixels { xpixel: 800, ypixel: 480 }, 12)
        );
    }

    #[test]
    fn the_terminals_size_while_it_is_waited_for() {
        let waiting = Queries {
            window_size: true,
            ..ANSWERED
        };
        let next = |buf: &[u8]| parser().next(buf, false, ERASE, waiting);
        assert_eq!(
            next(b"\x1b[8;30;100tk"),
            answer(Answer::SizeInCells { sx: 100, sy: 30 }, 11)
        );
        assert_eq!(
            next(b"\x1b[4;480;800t"),
            answer(
                Answer::SizeInPixels {
                    xpixel: 800,
                    ypixel: 480
                },
                12
            )
        );
        // More numbers after the two are not looked at.
        assert_eq!(
            next(b"\x1b[4;480;800;1t"),
            answer(
                Answer::SizeInPixels {
                    xpixel: 800,
                    ypixel: 480
                },
                14
            )
        );
        assert_eq!(next(b"\x1b[4;480"), Found::Partial);
        // Other reports are keys.
        assert_eq!(next(b"\x1b[5;1;1t"), key(u64::from(b'[') | KEYC_META, 2));
        assert_eq!(next(b"\x1b[4;480t"), key(u64::from(b'[') | KEYC_META, 2));
        assert_eq!(next(b"\x1b[4;480;800x"), key(u64::from(b'[') | KEYC_META, 2));
        // And so is a size nobody waits for.
        assert_eq!(
            parser().next(b"\x1b[4;480;800t", false, ERASE, ANSWERED),
            key(u64::from(b'[') | KEYC_META, 2)
        );
    }

    #[test]
    fn secondary_device_attributes_name_a_terminal() {
        assert_eq!(
            next(b"\x1b[>84;0;0c"),
            answer(
                Answer::SecondaryDeviceAttributes {
                    terminal: Some("tmux")
                },
                10
            )
        );
        assert_eq!(
            next(b"\x1b[>77;1;0c"),
            answer(
                Answer::SecondaryDeviceAttributes {
                    terminal: Some("mintty")
                },
                10
            )
        );
        assert_eq!(
            next(b"\x1b[>1;10;0c"),
            answer(Answer::SecondaryDeviceAttributes { terminal: None }, 10)
        );
    }

    #[test]
    fn extended_device_attributes_name_a_terminal() {
        assert_eq!(
            next(b"\x1bP>|tmux 3.8\x1b\\"),
            answer(
                Answer::ExtendedDeviceAttributes {
                    name: b"tmux 3.8".to_vec(),
                    terminal: Some("tmux")
                },
                14
            )
        );
        assert_eq!(
            next(b"\x1bP>|XTerm(390)\x1b\\"),
            answer(
                Answer::ExtendedDeviceAttributes {
                    name: b"XTerm(390)".to_vec(),
                    terminal: Some("XTerm")
                },
                16
            )
        );
        assert_eq!(
            next(b"\x1bP>|other 1\x1b\\"),
            answer(
                Answer::ExtendedDeviceAttributes {
                    name: b"other 1".to_vec(),
                    terminal: None
                },
                13
            )
        );
        for (text, terminal) in [
            (&b"foot(1.16.2)"[..], Some("foot")),
            (b"WezTerm 2024", Some("WezTerm")),
            (b"WezTermX", Some("WezTerm")),
            (b"ghostty 1.0.1", Some("ghostty")),
            (b"Rio 0.2", Some("Rio")),
            (b"foot 1", None),
            (b"iTerm2 3.4", Some("iTerm2")),
            (b"mintty 3.6", Some("mintty")),
        ] {
            let mut input = b"\x1bP>|".to_vec();
            input.extend_from_slice(text);
            input.extend_from_slice(b"\x1b\\");
            assert_eq!(
                next(&input),
                answer(
                    Answer::ExtendedDeviceAttributes {
                        name: text.to_vec(),
                        terminal
                    },
                    input.len()
                )
            );
        }
        assert_eq!(next(b"\x1bP>|tmux"), Found::Partial);
    }

    #[test]
    fn answers_that_arrived_are_not_looked_for_again() {
        let mut p = parser();
        // The bytes are then keys.
        assert_eq!(
            p.next(b"\x1b[?62;4c", false, ERASE, ANSWERED),
            key(u64::from(b'[') | KEYC_META, 2)
        );
        assert_eq!(
            p.next(b"\x1b[>84;0;0c", false, ERASE, ANSWERED),
            key(u64::from(b'[') | KEYC_META, 2)
        );
        assert_eq!(
            p.next(b"\x1bP>|tmux 3.8\x1b\\", false, ERASE, ANSWERED),
            key(u64::from(b'P') | KEYC_META, 2)
        );
    }

    #[test]
    fn colour_answers() {
        assert_eq!(
            next(b"\x1b]10;rgb:1111/2222/3333\x1b\\"),
            answer(
                Answer::Colour {
                    foreground: true,
                    text: b"rgb:1111/2222/3333".to_vec()
                },
                25
            )
        );
        assert_eq!(
            next(b"\x1b]11;rgb:00/00/00\x07"),
            answer(
                Answer::Colour {
                    foreground: false,
                    text: b"rgb:00/00/00".to_vec()
                },
                18
            )
        );
        assert_eq!(next(b"\x1b]10;\x07"), answer(Answer::Nothing, 6));
        assert_eq!(next(b"\x1b]11;rgb:"), Found::Partial);
        // Other numbers are not colours.
        assert_eq!(next(b"\x1b]12;x\x07"), key(u64::from(b']') | KEYC_META, 2));
        // An answer that never ends is given up after 127 bytes.
        let mut long = b"\x1b]10;".to_vec();
        long.extend(std::iter::repeat_n(b'x', 200));
        assert_eq!(next(&long), key(u64::from(b']') | KEYC_META, 2));
    }

    #[test]
    fn palette_answers() {
        assert_eq!(
            next(b"\x1b]4;5;rgb:1111/2222/3333\x1b\\"),
            answer(
                Answer::Palette {
                    index: 5,
                    text: b"rgb:1111/2222/3333".to_vec()
                },
                26
            )
        );
        assert_eq!(
            next(b"\x1b]4;255;red\x07"),
            answer(
                Answer::Palette {
                    index: 255,
                    text: b"red".to_vec()
                },
                12
            )
        );
        // An index that is none, or no index.
        assert_eq!(next(b"\x1b]4;256;red\x07"), key(u64::from(b']') | KEYC_META, 2));
        assert_eq!(next(b"\x1b]4;x\x07"), key(u64::from(b']') | KEYC_META, 2));
        // Empty with ESC \\: there is no index, so this is no answer.
        assert_eq!(next(b"\x1b]4;\x1b\\"), key(u64::from(b']') | KEYC_META, 2));
        assert_eq!(next(b"\x1b]4;\x07"), answer(Answer::Nothing, 5));
        assert_eq!(next(b"\x1b]4;5"), Found::Partial);
    }

    #[test]
    fn when_the_timer_ran_out_answers_are_keys() {
        assert_eq!(expired(b"\x1b]10;rgb:"), key(u64::from(b']') | KEYC_META, 2));
        assert_eq!(expired(b"\x1b[<0;5;"), key(u64::from(b'[') | KEYC_META, 2));
    }

    /// Every sequence that starts with an escape and a bracket-like
    /// byte is waited for at every place it can be cut, and is taken
    /// whole when it is complete.
    #[test]
    fn a_sequence_cut_anywhere_is_waited_for() {
        let waiting = Queries {
            window_size: true,
            ..ASKED
        };
        for sequence in [
            &b"\x1b]52;c;aGVsbG8=\x1b\\"[..],
            b"\x1b]52;c;aGVsbG8=\x07",
            b"\x1b[?2026;2$y",
            b"\x1b[?62;4;21c",
            b"\x1b[>84;0;0c",
            b"\x1bP>|tmux 3.8\x1b\\",
            b"\x1b]10;rgb:1111/2222/3333\x1b\\",
            b"\x1b]11;rgb:1111/2222/3333\x07",
            b"\x1b]4;5;rgb:1111/2222/3333\x1b\\",
            b"\x1b[M\x20\x25\x26",
            b"\x1b[<0;5;6M",
            b"\x1b[<0;5;6m",
            b"\x1b[27;5;97~",
            b"\x1b[97;5u",
            b"\x1b[8;30;100t",
            b"\x1b[4;480;800t",
        ] {
            for cut in 1..sequence.len() {
                assert_eq!(
                    parser().next(&sequence[..cut], false, ERASE, waiting),
                    Found::Partial,
                    "{:?} cut at {cut}",
                    String::from_utf8_lossy(sequence)
                );
            }
            let size = match parser().next(sequence, false, ERASE, waiting) {
                Found::Key { size, .. } | Found::Mouse { size, .. } | Found::Answer { size, .. } => size,
                other => panic!("{:?} is {other:?}", String::from_utf8_lossy(sequence)),
            };
            assert_eq!(size, sequence.len(), "{:?}", String::from_utf8_lossy(sequence));
        }
    }

    #[test]
    fn utf8_characters_of_every_length() {
        for character in ["é", "€", "😀"] {
            let bytes = character.as_bytes();
            let Found::Key { key: k, size } = next(bytes) else {
                panic!("{character} is not a key");
            };
            assert_eq!(size, bytes.len());
            assert!(KEYC_IS_UNICODE(k));
            for cut in 1..bytes.len() {
                assert_eq!(next(&bytes[..cut]), Found::Partial, "{character} cut at {cut}");
                // The timer ran out: the first byte is passed on.
                assert_eq!(expired(&bytes[..cut]), key(u64::from(bytes[0]), 1));
            }
        }
        // Bytes that are no character: too long a form, a lone
        // continuation byte, a surrogate.
        assert_eq!(next(b"\xc0\x80"), key(0xc0, 1));
        assert_eq!(next(b"\x80"), key(0x80, 1));
        assert_eq!(next(b"\xed\xa0\x80"), key(0xed, 1));
    }

    /// A small generator of the same numbers on every machine.
    struct Seeded(u64);

    impl Seeded {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    /// Random input made of the pieces answers and keys are made of.
    /// Whatever it is, the parser takes at least one byte and never
    /// more than there are, and with the timer run out it never waits.
    /// `TTY_KEYS_SEEDS=20000` runs more of it.
    #[test]
    fn random_input_is_always_taken() {
        const PIECES: &[&[u8]] = &[
            b"\x1b", b"[", b"]", b"P", b">", b"|", b"?", b"<", b"M", b"m", b";", b"~", b"u", b"c", b"\\",
            b"\x07", b"0", b"1", b"4", b"27", b"52", b"10", b"11", b"97", b"99999999999", b"O", b"A",
            b"a", b"\x00", b"\x7f", b"\xc3", b"\xa9", b"\xff", b"\xe2\x82", b"rgb:", b"=", b" ", b"200~",
            b"\x1b[", b"\x1b]", b"\x1b[?", b"\x1b[>", b"\x1bP>|", b"\x1b]52;", b"\x1b]4;", b"\x1b[<",
            b"\x1b[M",
        ];
        let seeds: u64 = std::env::var("TTY_KEYS_SEEDS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(2000);
        for seed in 1..=seeds {
            let mut random = Seeded(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
            let mut input = Vec::new();
            for _ in 0..1 + random.below(12) {
                if random.below(8) == 0 {
                    input.push(random.next() as u8);
                } else {
                    input.extend_from_slice(PIECES[random.below(PIECES.len())]);
                }
            }
            let queries = if random.below(2) == 0 { ASKED } else { ANSWERED };
            let mut p = parser();
            let mut rest = &input[..];
            while !rest.is_empty() {
                let mut found = p.next(rest, false, ERASE, queries);
                if found == Found::Partial {
                    found = p.next(rest, true, ERASE, queries);
                }
                let size = match found {
                    Found::Partial => panic!("seed {seed}: waits with the timer run out: {rest:?}"),
                    Found::Key { size, .. }
                    | Found::Mouse { size, .. }
                    | Found::Discard { size }
                    | Found::Answer { size, .. } => size,
                };
                assert!(
                    size >= 1 && size <= rest.len(),
                    "seed {seed}: took {size} of {rest:?}"
                );
                rest = &rest[size..];
            }
        }
    }
}
