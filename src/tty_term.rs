// Copyright (c) 2008 Nicholas Marriott <niu8ail.com>
//
// Permission to use, copy, modify, and distriu8his software for any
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
//! The adapter for terminal descriptions (tty-term.c): the functions
//! with tmux's names over [`desc::Term`], which is the safe part. The
//! adapter reads what a description is built from (the options, the
//! client's environment and capability list), reads terminfo on the
//! client side, and prints the list of show-messages -T. A tty owns
//! its description (`tty.term`).

use std::ffi::{CStr, CString};

use terminfo_lean::locate::locate;
use terminfo_lean::parse::parse;

use crate::cmd::cmd_queue::{CmdqItem, cmdq_print};
use crate::environ::fnmatch_bytes;
use crate::options::global_option_array_strings;
use crate::server::clients_iter;
use crate::server_client::{Client, ClientFlag, ClientId};
use crate::tty::Tty;
use crate::tty_features;

pub mod desc;

pub use desc::Term;
use desc::{CODES, CodeKind, NCODES, STANDARD_FLAGS, TermInput, override_next};

/// Termcap codes.
#[repr(u32)]
#[derive(Copy, Clone, num_enum::TryFromPrimitive)]
pub enum TtyCodeCode {
    Acsc,
    Am,
    Ax,
    Bce,
    Bel,
    Bidi,
    Blink,
    Bold,
    Civis,
    Clear,
    Clmg,
    Cmg,
    Cnorm,
    Colors,
    Cr,
    Cs,
    Csr,
    Cub,
    Cub1,
    Cud,
    Cud1,
    Cuf,
    Cuf1,
    Cup,
    Cuu,
    Cuu1,
    Cvvis,
    Dch,
    Dch1,
    Dim,
    Dl,
    Dl1,
    Dsbp,
    Dseks,
    /// Leave the application escape key mode (3.8).
    Dsesc,
    Dsfcs,
    Dsmg,
    E3,
    Ech,
    Ed,
    El,
    El1,
    Enacs,
    Enbp,
    Eneks,
    /// Enter the application escape key mode (3.8).
    Enesc,
    Enfcs,
    Enmg,
    Fsl,
    Hls,
    Home,
    Hpa,
    Ich,
    Ich1,
    Il,
    Il1,
    /// Scroll up one line (3.8, for clear-on-attach).
    Ind,
    Indn,
    Invis,
    Kcbt,
    Kcub1,
    Kcud1,
    Kcuf1,
    Kcuu1,
    Kdc2,
    Kdc3,
    Kdc4,
    Kdc5,
    Kdc6,
    Kdc7,
    Kdch1,
    Kdn2,
    Kdn3,
    Kdn4,
    Kdn5,
    Kdn6,
    Kdn7,
    Kend,
    Kend2,
    Kend3,
    Kend4,
    Kend5,
    Kend6,
    Kend7,
    Kf1,
    Kf10,
    Kf11,
    Kf12,
    Kf13,
    Kf14,
    Kf15,
    Kf16,
    Kf17,
    Kf18,
    Kf19,
    Kf2,
    Kf20,
    Kf21,
    Kf22,
    Kf23,
    Kf24,
    Kf25,
    Kf26,
    Kf27,
    Kf28,
    Kf29,
    Kf3,
    Kf30,
    Kf31,
    Kf32,
    Kf33,
    Kf34,
    Kf35,
    Kf36,
    Kf37,
    Kf38,
    Kf39,
    Kf4,
    Kf40,
    Kf41,
    Kf42,
    Kf43,
    Kf44,
    Kf45,
    Kf46,
    Kf47,
    Kf48,
    Kf49,
    Kf5,
    Kf50,
    Kf51,
    Kf52,
    Kf53,
    Kf54,
    Kf55,
    Kf56,
    Kf57,
    Kf58,
    Kf59,
    Kf6,
    Kf60,
    Kf61,
    Kf62,
    Kf63,
    Kf7,
    Kf8,
    Kf9,
    Khom2,
    Khom3,
    Khom4,
    Khom5,
    Khom6,
    Khom7,
    Khome,
    Kic2,
    Kic3,
    Kic4,
    Kic5,
    Kic6,
    Kic7,
    Kich1,
    Kind,
    Klft2,
    Klft3,
    Klft4,
    Klft5,
    Klft6,
    Klft7,
    Kmous,
    Knp,
    Knxt2,
    Knxt3,
    Knxt4,
    Knxt5,
    Knxt6,
    Knxt7,
    Kpp,
    Kprv2,
    Kprv3,
    Kprv4,
    Kprv5,
    Kprv6,
    Kprv7,
    Kri,
    Krit2,
    Krit3,
    Krit4,
    Krit5,
    Krit6,
    Krit7,
    Kup2,
    Kup3,
    Kup4,
    Kup5,
    Kup6,
    Kup7,
    Ms,
    Nobr,
    Ol,
    Op,
    Rect,
    Rev,
    Rgb,
    Ri,
    Rin,
    Rmacs,
    Rmcup,
    Rmkx,
    Se,
    Setab,
    Setaf,
    Setal,
    Setrgbb,
    Setrgbf,
    Setulc,
    Setulc1,
    Sgr0,
    Sitm,
    Smacs,
    Smcup,
    Smkx,
    Smol,
    Smso,
    Smul,
    Smulx,
    Smxx,
    /// Set the progress bar (3.8).
    Spb,
    Sxl,
    Ss,
    Swd,
    Sync,
    Tc,
    Tsl,
    U8,
    Vpa,
    Xt,
}

bitflags::bitflags! {
    #[repr(transparent)]
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    pub struct TermFlags: i32 {
        const TERM_256COLOURS = 0x1;
        const TERM_NOAM = 0x2;
        const TERM_DECSLRM = 0x4;
        const TERM_DECFRA = 0x8;
        const TERM_RGBCOLOURS = 0x10;
        const TERM_VT100LIKE = 0x20;
        const TERM_SIXEL = 0x40;
        /// The terminal's Ms capability was no use and was removed (3.8).
        const TERM_INVALIDMS = 0x80;
        /// Only on a feature, never on a terminal: its capabilities
        /// do not replace ones the terminal already has (3.8).
        const TERM_NOREPLACE = 0x100;
    }
}

impl Tty {
    /// The description of an open terminal.
    ///
    /// # Panics
    /// When the tty is not open, where C would follow a NULL pointer.
    pub fn term(&self) -> &Term {
        self.term.as_deref().expect("the tty is open")
    }
}

/// The entries of the array option `option` whose first field, a
/// pattern, matches the terminal `name`, each without that field
/// (terminal-features and terminal-overrides are lists of
/// `pattern:value:value`).
fn tty_term_matching(option: &str, name: &[u8]) -> Vec<String> {
    let mut matching = Vec::new();
    for (_, value) in global_option_array_strings(option) {
        let s = value.to_bytes();
        let mut offset = 0;
        let Some(first) = override_next(s, &mut offset) else {
            continue;
        };
        if fnmatch_bytes(&first, name) {
            matching.push(String::from_utf8_lossy(&s[offset..]).into_owned());
        }
    }
    matching
}

/// Applies terminal-overrides to `term` again and works out its flags
/// and line drawing set (`tty_term_apply_overrides`).
pub fn tty_term_apply_overrides(term: &mut Term) {
    let overrides = tty_term_matching("terminal-overrides", term.name());
    let overrides: Vec<&str> = overrides.iter().map(String::as_str).collect();
    term.apply_overrides(&overrides);
}

/// Builds the description for the terminal of client `c` from the
/// capabilities and features it sent (`tty_term_create`), or says why
/// the terminal cannot be used. The features found on the way are
/// added to the client's.
///
/// # Safety
/// `c` must be a valid client and the global options set up.
pub unsafe fn tty_term_create(c: *mut Client) -> Result<Box<Term>, String> {
    unsafe {
        let name = (*c).term_name.as_deref().unwrap_or("").as_bytes().to_vec();
        let caps: Vec<&[u8]> = (*c).term_caps.iter().map(Vec::as_slice).collect();
        let feature_lists = tty_term_matching("terminal-features", &name);
        let overrides = tty_term_matching("terminal-overrides", &name);
        let colorterm = (*c).environ.value(b"COLORTERM").map(<[u8]>::to_vec);
        if let Some(value) = &colorterm {
            log_debug!("{} COLORTERM={}", (*c).name, String::from_utf8_lossy(value));
        }

        let feature_lists: Vec<&str> = feature_lists.iter().map(String::as_str).collect();
        let overrides: Vec<&str> = overrides.iter().map(String::as_str).collect();
        let (term, feat, disabled) = Term::create(&TermInput {
            name: &name,
            caps: &caps,
            features: (*c).term_features,
            disabled: (*c).term_nofeatures,
            feature_lists: &feature_lists,
            overrides: &overrides,
            colorterm: colorterm.as_deref(),
        })?;
        (*c).term_features = feat;
        (*c).term_nofeatures = disabled;
        Ok(Box::new(term))
    }
}

/// Reads a list of feature names for client `c`
/// (`tty_parse_client_features`): a feature that a name with `@` took
/// out stays out for this client.
pub fn tty_parse_client_features(c: &mut Client, s: &str, separators: &[u8]) {
    tty_features::parse(s, separators, &mut c.term_features, Some(&mut c.term_nofeatures));
}

/// Adds the features a terminal is known to have by the name and
/// version it reports to client `c` (`tty_default_features`).
pub fn tty_default_features(c: &mut Client, name: &str, version: u32) {
    if let Some(list) = tty_features::defaults(name, version) {
        tty_parse_client_features(c, list, b",");
    }
}

/// Applies the client's features, without those taken out, to its
/// terminal and then the overrides again when anything was new
/// (`tty_apply_features` with its caller's `tty_term_apply_overrides`).
/// The utf8 feature makes the client one with UTF-8, in its flags and
/// in its tty's copy.
pub fn tty_term_apply_client_features(c: &mut Client) {
    let feat = c.term_features.without(c.term_nofeatures);
    let utf8 = c.with_tty(|tty| {
        let term = tty.term.as_deref_mut()?;
        if tty_features::apply(term, feat) {
            tty_term_apply_overrides(term);
        }
        let utf8 = term.features().has_utf8();
        if utf8 {
            tty.utf8 = true;
        }
        Some(utf8)
    });
    if utf8 == Some(true) {
        c.flags |= ClientFlag::UTF8;
    }
}

/// Reads the capabilities of terminal `name` from terminfo, on the
/// client, as the `name=value` strings sent to the server
/// (`tty_term_read_list`).
pub fn tty_term_read_list(name: &CStr) -> Result<Vec<CString>, String> {
    let shown = String::from_utf8_lossy(name.to_bytes());
    // setupterm's errors, as tty-term.c words them: no entry for the
    // name is "missing or unsuitable", and a hardcopy terminal is
    // refused by name.
    let Some(terminfo_path) = name.to_str().ok().and_then(|n| locate(n).ok()) else {
        return Err(format!("missing or unsuitable terminal: {shown}"));
    };

    let Ok(terminfo_buffer) = std::fs::read(terminfo_path) else {
        return Err(format!("can't read terminfo database for terminal: {shown}"));
    };

    let Ok(terminfo) = parse(&terminfo_buffer) else {
        return Err(format!("can't parse terminfo database for terminal: {shown}"));
    };

    // With 3.8 and ncurses a generic terminal (gn) gets the hardcopy
    // message too, which the test pins.
    if terminfo.booleans.contains("hc") || terminfo.booleans.contains("gn") {
        return Err(format!("can't use hardcopy terminal: {shown}"));
    }

    let mut caps = Vec::new();

    for ent in &CODES {
        let value: Vec<u8> = match ent.kind {
            CodeKind::None => continue,
            CodeKind::String => {
                let Some(s) = terminfo.strings.get(ent.name) else {
                    continue;
                };
                s.to_vec()
            }
            CodeKind::Number => {
                let Some(n) = terminfo.numbers.get(ent.name) else {
                    continue;
                };
                n.to_string().into_bytes()
            }
            CodeKind::Flag => {
                if terminfo.booleans.contains(ent.name) {
                    b"1".to_vec()
                } else if STANDARD_FLAGS.contains(&ent.name) {
                    // tigetflag gives 0 for a flag of terminfo's own
                    // that the terminal lacks, and tmux sends that.
                    // A flag terminfo does not know is left out.
                    b"0".to_vec()
                } else {
                    continue;
                }
            }
        };
        let mut line = ent.name.as_bytes().to_vec();
        line.push(b'=');
        line.extend_from_slice(&value);
        // A capability with a NUL in it is cut there, as C's
        // strlen would.
        line.truncate(line.iter().position(|&b| b == 0).unwrap_or(line.len()));
        caps.push(CString::new(line).expect("cut at the first NUL"));
    }

    Ok(caps)
}

/// Whether the terminal has the capability (`tty_term_has`).
pub fn tty_term_has(term: &Term, code: TtyCodeCode) -> bool {
    term.has(code)
}

/// A string capability, empty when missing (`tty_term_string`).
pub fn tty_term_string(term: &Term, code: TtyCodeCode) -> &[u8] {
    term.string(code)
}

/// A string with one number (`tty_term_string_i`).
pub fn tty_term_string_i(term: &Term, code: TtyCodeCode, a: i32) -> Vec<u8> {
    term.string_i(code, a)
}

/// A string with two numbers (`tty_term_string_ii`).
pub fn tty_term_string_ii(term: &Term, code: TtyCodeCode, a: i32, b: i32) -> Vec<u8> {
    term.string_ii(code, a, b)
}

/// A number capability, 0 when missing (`tty_term_number`).
pub fn tty_term_number(term: &Term, code: TtyCodeCode) -> i32 {
    term.number(code)
}

/// Prints a description of each terminal in use (show-messages -T): a
/// line naming it and its client, then one line per capability. With
/// `only`, just the terminal of that client. Returns whether anything was
/// printed.
///
/// # Safety
/// `item` must be a valid queue item.
pub unsafe fn tty_term_print_summary(item: *mut CmdqItem, only: Option<ClientId>) -> bool {
    unsafe {
        let mut n = 0u32;
        // Every open terminal belongs to a client, in the order the
        // clients came.
        for c in clients_iter() {
            if only.is_some_and(|id| (*c).id != id) {
                continue;
            }
            if !(*c).has_tty_term() {
                continue;
            }
            // The lines are made first and printed after: printing may
            // reach the client.
            let (name, flags, lines) = (*c).with_tty_term(|term| {
                let lines: Vec<String> = (0..NCODES).map(|i| term.describe_index(i).to_string()).collect();
                (String::from_utf8_lossy(term.name()).into_owned(), term.flags, lines)
            });
            cmdq_print!(item, "Terminal {}: {} for {}, flags=0x{:x}:", n, name, (*c).name, flags);
            n += 1;
            for line in lines {
                cmdq_print!(item, "{}", line);
            }
        }
        n != 0
    }
}

/// Whether the terminal has the capability called `name`
/// (`tty_term_has_name`).
pub fn tty_term_has_name(term: &Term, name: &[u8]) -> bool {
    term.has_name(name)
}

/// Whether the terminal has the feature called `name`
/// (`tty_feature_present`). `utf8` asks the client.
pub fn tty_feature_present(c: &Client, name: &[u8]) -> bool {
    let utf8 = c.flags.intersects(ClientFlag::UTF8);
    c.has_tty_term() && c.with_tty_term(|term| tty_features::present(term, name, utf8))
}


