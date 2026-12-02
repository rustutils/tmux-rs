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

use terminfo_lean::locate::locate;
use terminfo_lean::parse::parse;

use crate::libc::fnmatch;
use crate::options_::*;
use crate::tty_acs::{AcsText, acs_get, acs_needed};
use crate::*;

pub mod desc;

pub use desc::Term;
use desc::{CODES, CodeKind, NCODES, STANDARD_FLAGS, TermInput, override_next};

impl tty {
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
///
/// # Safety
/// The global options must be set up.
unsafe fn tty_term_matching(option: &str, name: &[u8]) -> Vec<String> {
    unsafe {
        let Ok(name) = CString::new(name) else {
            return Vec::new();
        };
        let mut matching = Vec::new();
        let o = options_get_only(GLOBAL_OPTIONS, option);
        for (_, value) in options_array_strings(o) {
            let s = value.to_bytes();
            let mut offset = 0;
            let Some(first) = override_next(s, &mut offset) else {
                continue;
            };
            let Ok(pattern) = CString::new(first) else {
                continue;
            };
            if fnmatch(pattern.as_ptr().cast(), name.as_ptr().cast(), 0) == 0 {
                matching.push(String::from_utf8_lossy(&s[offset..]).into_owned());
            }
        }
        matching
    }
}

/// Applies terminal-overrides to `term` again and works out its flags
/// and line drawing set (`tty_term_apply_overrides`).
///
/// # Safety
/// The global options must be set up.
pub unsafe fn tty_term_apply_overrides(term: &mut Term) {
    // SAFETY: the caller has the options set up.
    let overrides = unsafe { tty_term_matching("terminal-overrides", term.name()) };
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
pub unsafe fn tty_term_create(c: *mut client) -> Result<Box<Term>, String> {
    unsafe {
        let name = (*c).term_name.as_deref().unwrap_or("").as_bytes().to_vec();
        let caps: Vec<&[u8]> = (*c)
            .term_caps
            .iter()
            .map(|&cap| CStr::from_ptr(cap.cast()).to_bytes())
            .collect();
        let feature_lists = tty_term_matching("terminal-features", &name);
        let overrides = tty_term_matching("terminal-overrides", &name);
        let colorterm = (*c).environ.value(b"COLORTERM").map(<[u8]>::to_vec);
        if let Some(value) = &colorterm {
            log_debug!("{} COLORTERM={}", _s((*c).name), String::from_utf8_lossy(value));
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
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn tty_parse_client_features(c: *mut client, s: &str, separators: &[u8]) {
    unsafe {
        tty_features::parse(
            s,
            separators,
            &mut (*c).term_features,
            Some(&mut (*c).term_nofeatures),
        );
    }
}

/// Adds the features a terminal is known to have by the name and
/// version it reports to client `c` (`tty_default_features`).
///
/// # Safety
/// `c` must be a valid client.
pub unsafe fn tty_default_features(c: *mut client, name: &str, version: u32) {
    if let Some(list) = tty_features::defaults(name, version) {
        // SAFETY: the caller passes a valid client.
        unsafe { tty_parse_client_features(c, list, b",") };
    }
}

/// Applies the client's features, without those taken out, to its
/// terminal and then the overrides again when anything was new
/// (`tty_apply_features` with its caller's `tty_term_apply_overrides`).
/// The utf8 feature makes the client one with UTF-8.
///
/// # Safety
/// `c` must be a valid client with an open terminal.
pub unsafe fn tty_term_apply_client_features(c: *mut client) {
    unsafe {
        let feat = (*c).term_features.without((*c).term_nofeatures);
        if let Some(term) = (*c).tty.term.as_deref_mut() {
            if tty_features::apply(term, feat) {
                tty_term_apply_overrides(term);
            }
            if term.features().has_utf8() {
                (*c).flags |= client_flag::UTF8;
            }
        }
    }
}

/// Reads the capabilities of terminal `name` from terminfo, on the
/// client, as the `name=value` strings sent to the server
/// (`tty_term_read_list`).
///
/// # Safety
/// `name` must be a valid C string and `caps` and `ncaps` writable.
pub unsafe fn tty_term_read_list(
    name: *const u8,
    _fd: i32,
    caps: *mut *mut *mut u8,
    ncaps: *mut u32,
) -> Result<(), String> {
    unsafe {
        // setupterm's errors, as tty-term.c words them: no entry for the
        // name is "missing or unsuitable", and a hardcopy terminal is
        // refused by name.
        let Ok(terminfo_path) = locate(cstr_to_str(name)) else {
            return Err(format!("missing or unsuitable terminal: {}", _s(name)));
        };

        let Ok(terminfo_buffer) = std::fs::read(terminfo_path) else {
            return Err(format!(
                "can't read terminfo database for terminal: {}",
                _s(name)
            ));
        };

        let Ok(terminfo) = parse(&terminfo_buffer) else {
            return Err(format!(
                "can't parse terminfo database for terminal: {}",
                _s(name)
            ));
        };

        // With 3.8 and ncurses a generic terminal (gn) gets the hardcopy
        // message too, which the test pins.
        if terminfo.booleans.contains("hc") || terminfo.booleans.contains("gn") {
            return Err(format!("can't use hardcopy terminal: {}", _s(name)));
        }

        *ncaps = 0;
        *caps = null_mut();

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
            line.push(0);
            *caps = xreallocarray((*caps).cast(), (*ncaps) as usize + 1, size_of::<*mut u8>())
                .as_ptr()
                .cast();
            *(*caps).add(*ncaps as usize) = xstrdup(line.as_ptr()).as_ptr();
            (*ncaps) += 1;
        }

        Ok(())
    }
}

/// Frees a list from [`tty_term_read_list`].
///
/// # Safety
/// `caps` must be such a list of `ncaps` strings, not freed yet.
pub unsafe fn tty_term_free_list(caps: *mut *mut u8, ncaps: u32) {
    unsafe {
        for i in 0..ncaps {
            free_(*caps.add(i as usize));
        }
        free_(caps);
    }
}

/// Whether the terminal has the capability (`tty_term_has`).
pub fn tty_term_has(term: &Term, code: tty_code_code) -> bool {
    term.has(code)
}

/// A string capability, empty when missing (`tty_term_string`).
pub fn tty_term_string(term: &Term, code: tty_code_code) -> &[u8] {
    term.string(code)
}

/// A string with one number (`tty_term_string_i`).
pub fn tty_term_string_i(term: &Term, code: tty_code_code, a: i32) -> Vec<u8> {
    term.string_i(code, a)
}

/// A string with two numbers (`tty_term_string_ii`).
pub fn tty_term_string_ii(term: &Term, code: tty_code_code, a: i32, b: i32) -> Vec<u8> {
    term.string_ii(code, a, b)
}

/// A string with three numbers (`tty_term_string_iii`).
pub fn tty_term_string_iii(term: &Term, code: tty_code_code, a: i32, b: i32, c: i32) -> Vec<u8> {
    term.string_iii(code, a, b, c)
}

/// A string with a C string (`tty_term_string_s`).
///
/// # Safety
/// `a` must be a valid C string.
pub unsafe fn tty_term_string_s(term: &Term, code: tty_code_code, a: *const u8) -> Vec<u8> {
    // SAFETY: the caller passes a valid C string.
    term.string_s(code, unsafe { CStr::from_ptr(a.cast()) }.to_bytes())
}

/// A string with two C strings (`tty_term_string_ss`).
///
/// # Safety
/// `a` and `b` must be valid C strings.
pub unsafe fn tty_term_string_ss(
    term: &Term,
    code: tty_code_code,
    a: *const u8,
    b: *const u8,
) -> Vec<u8> {
    // SAFETY: the caller passes valid C strings.
    let (a, b) = unsafe { (CStr::from_ptr(a.cast()), CStr::from_ptr(b.cast())) };
    term.string_ss(code, a.to_bytes(), b.to_bytes())
}

/// A number capability, 0 when missing (`tty_term_number`).
pub fn tty_term_number(term: &Term, code: tty_code_code) -> i32 {
    term.number(code)
}

/// A flag capability as 0 or 1 (`tty_term_flag`).
pub fn tty_term_flag(term: &Term, code: tty_code_code) -> i32 {
    i32::from(term.flag(code))
}

/// Prints a description of each terminal in use (show-messages -T): a
/// line naming it and its client, then one line per capability. With
/// `only`, just the terminal of that client. Returns whether anything was
/// printed.
///
/// # Safety
/// `item` must be a valid queue item.
pub unsafe fn tty_term_print_summary(item: *mut cmdq_item, only: Option<ClientId>) -> bool {
    unsafe {
        let mut n = 0u32;
        // Every open terminal belongs to a client, in the order the
        // clients came.
        for c in clients_iter() {
            if only.is_some_and(|id| (*c).id != id) {
                continue;
            }
            let Some(term) = (*c).tty.term.as_deref() else {
                continue;
            };
            cmdq_print!(
                item,
                "Terminal {}: {} for {}, flags=0x{:x}:",
                n,
                String::from_utf8_lossy(term.name()),
                _s((*c).name),
                term.flags,
            );
            n += 1;
            for i in 0..NCODES {
                cmdq_print!(item, "{}", term.describe_index(i));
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
///
/// # Safety
/// `c` must be a valid client with an open terminal.
pub unsafe fn tty_feature_present(c: *mut client, name: &[u8]) -> bool {
    unsafe {
        let utf8 = (*c).flags.intersects(client_flag::UTF8);
        (*c).tty
            .term
            .as_deref()
            .is_some_and(|term| tty_features::present(term, name, utf8))
    }
}

/// Whether line drawing on `tty` goes through the terminal's alternate
/// character set (`tty_acs_needed`). Not for a NULL tty.
///
/// # Safety
/// `tty` must be NULL or a valid tty with its client.
pub unsafe fn tty_acs_needed(tty: *const tty) -> bool {
    unsafe {
        if tty.is_null() {
            return false;
        }
        let utf8 = (*(*tty).client).flags.intersects(client_flag::UTF8);
        (*tty).term.as_deref().is_some_and(|term| acs_needed(term, utf8))
    }
}

/// What to write for character `ch` of the alternate character set on
/// `tty`, or for UTF-8 when `tty` is NULL (`tty_acs_get`).
///
/// # Safety
/// `tty` must be NULL or a valid tty with its client.
pub unsafe fn tty_acs_get(tty: *const tty, ch: u8) -> Option<AcsText> {
    unsafe {
        if tty_acs_needed(tty) {
            acs_get((*tty).term.as_deref(), ch)
        } else {
            acs_get(None, ch)
        }
    }
}
