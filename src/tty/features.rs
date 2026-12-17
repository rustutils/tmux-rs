// Copyright (c) 2020 Nicholas Marriott <nicholas.marriott@gmail.com>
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
//! Terminal features (tty-features.c): named groups of capabilities
//! and flags that a terminal is known to have beyond what terminfo
//! says about it, such as RGB colours or a clipboard. They come from
//! the terminal-features option, the command line, COLORTERM and the
//! terminal's answers to queries, and are applied to its description.

#![forbid(unsafe_code)]

use crate::tty::term::TermFlags;
use crate::tty::term::desc::Term;

/// One feature: its name, the capabilities it adds (in the form of
/// terminal-overrides) and the flags it sets.
struct TtyFeature {
    name: &'static str,
    capabilities: &'static [&'static str],
    flags: TermFlags,
}
impl TtyFeature {
    const fn new(
        name: &'static str,
        capabilities: &'static [&'static str],
        flags: TermFlags,
    ) -> Self {
        Self {
            name,
            capabilities,
            flags,
        }
    }
}

static TTY_FEATURE_TITLE_CAPABILITIES: &[&str] = &[
    "tsl=\\E]0;", // should be using TS really
    "fsl=\\a",
];
static TTY_FEATURE_TITLE: TtyFeature =
    TtyFeature::new("title", TTY_FEATURE_TITLE_CAPABILITIES, TermFlags::empty());

/// Terminal has OSC 7 working directory.
static TTY_FEATURE_OSC7_CAPABILITIES: &[&str] = &["Swd=\\E]7;", "fsl=\\a"];
static TTY_FEATURE_OSC7: TtyFeature =
    TtyFeature::new("osc7", TTY_FEATURE_OSC7_CAPABILITIES, TermFlags::empty());

/// Terminal has mouse support.
static TTY_FEATURE_MOUSE_CAPABILITIES: &[&str] = &["kmous=\\E[M"];
static TTY_FEATURE_MOUSE: TtyFeature =
    TtyFeature::new("mouse", TTY_FEATURE_MOUSE_CAPABILITIES, TermFlags::empty());

/// Terminal can set the clipboard with OSC 52.
static TTY_FEATURE_CLIPBOARD_CAPABILITIES: &[&str] = &["Ms=\\E]52;%p1%s;%p2%s\\a"];
static TTY_FEATURE_CLIPBOARD: TtyFeature = TtyFeature::new(
    "clipboard",
    TTY_FEATURE_CLIPBOARD_CAPABILITIES,
    TermFlags::empty(),
);

/// Terminal supports OSC 8 hyperlinks. 3.8 has the capability only with
/// an ncurses of 5.9 or later (for its %l), which is every system it
/// builds on today. tmux-rs expands the strings itself, so it is always
/// there.
static TTY_FEATURE_HYPERLINKS_CAPABILITIES: &[&str] =
    &["Hls=\\E]8;%?%p1%l%tid=%p1%s%;;%p2%s\\E\\\\"];
static TTY_FEATURE_HYPERLINKS: TtyFeature = TtyFeature::new(
    "hyperlinks",
    TTY_FEATURE_HYPERLINKS_CAPABILITIES,
    TermFlags::empty(),
);

/// Terminal supports RGB colour. This replaces setab and setaf also since
/// terminals with RGB have versions that do not allow setting colours from the
/// 256 palette.
static TTY_FEATURE_RGB_CAPABILITIES: &[&str] = &[
    "AX",
    "setrgbf=\\E[38;2;%p1%d;%p2%d;%p3%dm",
    "setrgbb=\\E[48;2;%p1%d;%p2%d;%p3%dm",
    "setab=\\E[%?%p1%{8}%<%t4%p1%d%e%p1%{16}%<%t10%p1%{8}%-%d%e48;5;%p1%d%;m",
    "setaf=\\E[%?%p1%{8}%<%t3%p1%d%e%p1%{16}%<%t9%p1%{8}%-%d%e38;5;%p1%d%;m",
];
static TTY_FEATURE_RGB: TtyFeature = TtyFeature::new(
    "RGB",
    TTY_FEATURE_RGB_CAPABILITIES,
    TermFlags::TERM_256COLOURS.union(TermFlags::TERM_RGBCOLOURS),
);

/// Terminal supports 256 colours.
static TTY_FEATURE_256_CAPABILITIES: &[&str] = &[
    "AX",
    "setab=\\E[%?%p1%{8}%<%t4%p1%d%e%p1%{16}%<%t10%p1%{8}%-%d%e48;5;%p1%d%;m",
    "setaf=\\E[%?%p1%{8}%<%t3%p1%d%e%p1%{16}%<%t9%p1%{8}%-%d%e38;5;%p1%d%;m",
];
static TTY_FEATURE_256: TtyFeature = TtyFeature::new(
    "256",
    TTY_FEATURE_256_CAPABILITIES,
    TermFlags::TERM_256COLOURS,
);

/// Terminal supports overline.
static TTY_FEATURE_OVERLINE_CAPABILITIES: &[&str] = &["Smol=\\E[53m"];
static TTY_FEATURE_OVERLINE: TtyFeature = TtyFeature::new(
    "overline",
    TTY_FEATURE_OVERLINE_CAPABILITIES,
    TermFlags::empty(),
);

/// Terminal supports underscore styles.
static TTY_FEATURE_USSTYLE_CAPABILITIES: &[&str] = &[
    "Smulx=\\E[4::%p1%dm",
    "Setulc=\\E[58::2::%p1%{65536}%/%d::%p1%{256}%/%{255}%&%d::%p1%{255}%&%d%;m",
    "Setulc1=\\E[58::5::%p1%dm",
    "ol=\\E[59m",
];
static TTY_FEATURE_USSTYLE: TtyFeature = TtyFeature::new(
    "usstyle",
    TTY_FEATURE_USSTYLE_CAPABILITIES,
    TermFlags::empty(),
);

/// Terminal supports bracketed paste.
static TTY_FEATURE_BPASTE_CAPABILITIES: &[&str] = &["Enbp=\\E[?2004h", "Dsbp=\\E[?2004l"];
static TTY_FEATURE_BPASTE: TtyFeature = TtyFeature::new(
    "bpaste",
    TTY_FEATURE_BPASTE_CAPABILITIES,
    TermFlags::empty(),
);

/// Terminal supports focus reporting.
static TTY_FEATURE_FOCUS_CAPABILITIES: &[&str] = &["Enfcs=\\E[?1004h", "Dsfcs=\\E[?1004l"];
static TTY_FEATURE_FOCUS: TtyFeature =
    TtyFeature::new("focus", TTY_FEATURE_FOCUS_CAPABILITIES, TermFlags::empty());

/// Terminal supports cursor styles.
static TTY_FEATURE_CSTYLE_CAPABILITIES: &[&str] = &["Ss=\\E[%p1%d q", "Se=\\E[2 q"];
static TTY_FEATURE_CSTYLE: TtyFeature = TtyFeature::new(
    "cstyle",
    TTY_FEATURE_CSTYLE_CAPABILITIES,
    TermFlags::TERM_NOREPLACE,
);

/// Terminal supports cursor colours.
static TTY_FEATURE_CCOLOUR_CAPABILITIES: &[&str] = &["Cs=\\E]12;%p1%s\\a", "Cr=\\E]112\\a"];
static TTY_FEATURE_CCOLOUR: TtyFeature = TtyFeature::new(
    "ccolour",
    TTY_FEATURE_CCOLOUR_CAPABILITIES,
    TermFlags::empty(),
);

/// Terminal supports strikethrough.
static TTY_FEATURE_STRIKETHROUGH_CAPABILITIES: &[&str] = &["smxx=\\E[9m"];
static TTY_FEATURE_STRIKETHROUGH: TtyFeature = TtyFeature::new(
    "strikethrough",
    TTY_FEATURE_STRIKETHROUGH_CAPABILITIES,
    TermFlags::empty(),
);

/// Terminal supports synchronized updates.
static TTY_FEATURE_SYNC_CAPABILITIES: &[&str] = &["Sync=\\E[?2026%?%p1%{1}%-%tl%eh%;"];
static TTY_FEATURE_SYNC: TtyFeature =
    TtyFeature::new("sync", TTY_FEATURE_SYNC_CAPABILITIES, TermFlags::empty());

/// Terminal supports extended keys.
static TTY_FEATURE_EXTKEYS_CAPABILITIES: &[&str] = &["Eneks=\\E[>4;2m", "Dseks=\\E[>4m"];
static TTY_FEATURE_EXTKEYS: TtyFeature = TtyFeature::new(
    "extkeys",
    TTY_FEATURE_EXTKEYS_CAPABILITIES,
    TermFlags::empty(),
);

/// Terminal supports DECSLRM margins.
static TTY_FEATURE_MARGINS_CAPABILITIES: &[&str] = &[
    "Enmg=\\E[?69h",
    "Dsmg=\\E[?69l",
    "Clmg=\\E[s",
    "Cmg=\\E[%i%p1%d;%p2%ds",
];
static TTY_FEATURE_MARGINS: TtyFeature = TtyFeature::new(
    "margins",
    TTY_FEATURE_MARGINS_CAPABILITIES,
    TermFlags::TERM_DECSLRM,
);

/// Terminal supports DECFRA rectangle fill.
static TTY_FEATURE_RECTFILL_CAPABILITIES: &[&str] = &["Rect"];
static TTY_FEATURE_RECTFILL: TtyFeature = TtyFeature::new(
    "rectfill",
    TTY_FEATURE_RECTFILL_CAPABILITIES,
    TermFlags::TERM_DECFRA,
);

/// Use builtin function keys only.
static TTY_FEATURE_IGNOREFKEYS_CAPABILITIES: &[&str] = &[
    "kf0@", "kf1@", "kf2@", "kf3@", "kf4@", "kf5@", "kf6@", "kf7@", "kf8@", "kf9@", "kf10@",
    "kf11@", "kf12@", "kf13@", "kf14@", "kf15@", "kf16@", "kf17@", "kf18@", "kf19@", "kf20@",
    "kf21@", "kf22@", "kf23@", "kf24@", "kf25@", "kf26@", "kf27@", "kf28@", "kf29@", "kf30@",
    "kf31@", "kf32@", "kf33@", "kf34@", "kf35@", "kf36@", "kf37@", "kf38@", "kf39@", "kf40@",
    "kf41@", "kf42@", "kf43@", "kf44@", "kf45@", "kf46@", "kf47@", "kf48@", "kf49@", "kf50@",
    "kf51@", "kf52@", "kf53@", "kf54@", "kf55@", "kf56@", "kf57@", "kf58@", "kf59@", "kf60@",
    "kf61@", "kf62@", "kf63@",
];

static TTY_FEATURE_IGNOREFKEYS: TtyFeature = TtyFeature::new(
    "ignorefkeys",
    TTY_FEATURE_IGNOREFKEYS_CAPABILITIES,
    TermFlags::empty(),
);

/// Terminal has sixel capability.
static TTY_FEATURE_SIXEL_CAPABILITIES: &[&str] = &["Sxl"];
static TTY_FEATURE_SIXEL: TtyFeature = TtyFeature::new(
    "sixel",
    TTY_FEATURE_SIXEL_CAPABILITIES,
    TermFlags::TERM_SIXEL,
);

/// Terminal supports application escape key mode (3.8).
static TTY_FEATURE_APPESC_CAPABILITIES: &[&str] = &["Enesc=\\E[?7727h", "Dsesc=\\E[?7727l"];
static TTY_FEATURE_APPESC: TtyFeature = TtyFeature::new(
    "appesc",
    TTY_FEATURE_APPESC_CAPABILITIES,
    TermFlags::empty(),
);

/// Terminal supports the OSC 9;4 progress bar (3.8).
static TTY_FEATURE_PROGRESSBAR_CAPABILITIES: &[&str] = &["Spb=\\E]9;4;%p1%d;%p2%d\\E\\\\"];
static TTY_FEATURE_PROGRESSBAR: TtyFeature = TtyFeature::new(
    "progressbar",
    TTY_FEATURE_PROGRESSBAR_CAPABILITIES,
    TermFlags::empty(),
);

/// Terminal supports UTF-8 (3.8). It has no capabilities: applying it
/// turns the client's UTF-8 flag on.
static TTY_FEATURE_UTF8: TtyFeature = TtyFeature::new("utf8", &[], TermFlags::empty());

/// Available terminal features, in 3.8's order. A feature's place is
/// its bit in a [`Features`] set, and a client sends that set to the
/// server, so the order is part of the protocol.
static TTY_FEATURES: [&TtyFeature; 23] = [
    &TTY_FEATURE_256,
    &TTY_FEATURE_APPESC,
    &TTY_FEATURE_BPASTE,
    &TTY_FEATURE_CCOLOUR,
    &TTY_FEATURE_CLIPBOARD,
    &TTY_FEATURE_HYPERLINKS,
    &TTY_FEATURE_CSTYLE,
    &TTY_FEATURE_EXTKEYS,
    &TTY_FEATURE_FOCUS,
    &TTY_FEATURE_IGNOREFKEYS,
    &TTY_FEATURE_MARGINS,
    &TTY_FEATURE_MOUSE,
    &TTY_FEATURE_OSC7,
    &TTY_FEATURE_OVERLINE,
    &TTY_FEATURE_PROGRESSBAR,
    &TTY_FEATURE_RECTFILL,
    &TTY_FEATURE_RGB,
    &TTY_FEATURE_SIXEL,
    &TTY_FEATURE_STRIKETHROUGH,
    &TTY_FEATURE_SYNC,
    &TTY_FEATURE_TITLE,
    &TTY_FEATURE_USSTYLE,
    &TTY_FEATURE_UTF8,
];

/// A set of features, one bit for each place in the table. The bits
/// cross the wire: a client sends the features of its command line to
/// the server.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Features(i32);

impl std::ops::BitOr for Features {
    type Output = Features;
    fn bitor(self, rhs: Features) -> Features {
        Features(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for Features {
    fn bitor_assign(&mut self, rhs: Features) {
        self.0 |= rhs.0;
    }
}

impl Features {
    /// No features.
    pub const fn empty() -> Self {
        Features(0)
    }

    /// The set with the bits `bits`, as they come over the wire.
    pub const fn from_bits(bits: i32) -> Self {
        Features(bits)
    }

    /// The bits, as they go over the wire.
    pub const fn bits(self) -> i32 {
        self.0
    }

    /// Whether the set is empty.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether the feature at place `i` of the table is in the set.
    fn has(self, i: usize) -> bool {
        self.0 & (1 << i) != 0
    }

    /// Whether the utf8 feature is in the set. When it was applied to
    /// a terminal, its client counts as one with UTF-8.
    pub fn has_utf8(self) -> bool {
        TTY_FEATURES
            .iter()
            .position(|tf| tf.name == TTY_FEATURE_UTF8.name)
            .is_some_and(|i| self.has(i))
    }

    /// Adds the features named in `s`, with any byte of `separators`
    /// between the names (`tty_parse_features` without a set of
    /// disabled features, as for the command line). See [`parse`].
    pub fn add(&mut self, s: &str, separators: &[u8]) {
        parse(s, separators, self, None);
    }

    /// The feature named `name` alone, matched without case. Empty for
    /// a name that is no feature.
    pub fn named(name: &str) -> Features {
        TTY_FEATURES
            .iter()
            .position(|tf| tf.name.eq_ignore_ascii_case(name))
            .map_or(Features(0), |i| Features(1 << i))
    }

    /// Adds the features of `other` that are not in `disabled`, as
    /// [`parse`] adds their names.
    pub fn add_all(&mut self, other: Features, disabled: Features) {
        for (i, tf) in TTY_FEATURES.iter().enumerate() {
            if other.has(i) && !disabled.has(i) && !self.has(i) {
                log_debug!("adding terminal feature: {}", tf.name);
                self.0 |= 1 << i;
            }
        }
    }

    /// The set without the features of `other`.
    pub fn without(self, other: Features) -> Features {
        Features(self.0 & !other.0)
    }

    /// The names of the features with commas between
    /// (`tty_get_features`).
    pub fn names(self) -> String {
        TTY_FEATURES
            .iter()
            .enumerate()
            .filter(|(i, _)| self.has(*i))
            .map(|(_, tf)| tf.name)
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// Reads a list of feature names into `enabled`, with any byte of
/// `separators` between the names (`tty_parse_features`). Names are
/// matched without case. A name with `@` after it takes the feature
/// out of `enabled` and puts it into `disabled`, and a feature in
/// `disabled` is not enabled again by a later name. A name that is no
/// feature ends the list, also an empty one between two separators.
pub fn parse(
    s: &str,
    separators: &[u8],
    enabled: &mut Features,
    mut disabled: Option<&mut Features>,
) {
    log_debug!("adding terminal features {}", s);

    for next in s.as_bytes().split(|b| separators.contains(b)) {
        let (next, remove) = match next.split_last() {
            Some((b'@', name)) => (name, true),
            _ => (next, false),
        };
        let Some(i) = TTY_FEATURES
            .iter()
            .position(|tf| tf.name.as_bytes().eq_ignore_ascii_case(next))
        else {
            log_debug!("unknown terminal feature: {}", String::from_utf8_lossy(next));
            break;
        };

        if remove {
            log_debug!("removing terminal feature: {}", TTY_FEATURES[i].name);
            enabled.0 &= !(1 << i);
            if let Some(disabled) = disabled.as_deref_mut() {
                disabled.0 |= 1 << i;
            }
            continue;
        }
        if disabled.as_deref().is_some_and(|d| d.has(i)) {
            continue;
        }
        if !enabled.has(i) {
            log_debug!("adding terminal feature: {}", TTY_FEATURES[i].name);
            enabled.0 |= 1 << i;
        }
    }
}

/// The features a terminal is known to have by the name and version
/// it reports, as a list for [`parse`] (`tty_default_features`). None
/// for a name that is not in the table.
pub fn defaults(name: &str, version: u32) -> Option<&'static str> {
    struct Entry {
        name: &'static str,
        version: u32,
        features: &'static str,
    }
    macro_rules! TTY_FEATURES_BASE_MODERN_XTERM {
        () => {
            "256,RGB,bpaste,clipboard,mouse,strikethrough,title"
        };
    }

    // 3.8's table.
    static TABLE: &[Entry] = &[
        Entry {
            name: "mintty",
            features: concat!(
                TTY_FEATURES_BASE_MODERN_XTERM!(),
                ",appesc,ccolour,cstyle,extkeys,margins,overline,usstyle"
            ),
            version: 0,
        },
        Entry {
            name: "tmux",
            features: concat!(
                TTY_FEATURES_BASE_MODERN_XTERM!(),
                ",ccolour,cstyle,extkeys,focus,overline,usstyle,hyperlinks,progressbar"
            ),
            version: 0,
        },
        Entry {
            name: "rxvt-unicode",
            features: "256,bpaste,ccolour,cstyle,mouse,title,ignorefkeys",
            version: 0,
        },
        Entry {
            name: "iTerm2",
            features: concat!(
                TTY_FEATURES_BASE_MODERN_XTERM!(),
                ",cstyle,extkeys,margins,usstyle,sync,osc7,hyperlinks,progressbar"
            ),
            version: 0,
        },
        Entry {
            name: "foot",
            features: concat!(
                TTY_FEATURES_BASE_MODERN_XTERM!(),
                ",ccolour,cstyle,extkeys,usstyle,sync,osc7,hyperlinks"
            ),
            version: 0,
        },
        Entry {
            name: "WezTerm",
            features: concat!(
                TTY_FEATURES_BASE_MODERN_XTERM!(),
                ",ccolour,cstyle,extkeys,focus,hyperlinks,margins,usstyle"
            ),
            version: 0,
        },
        Entry {
            name: "ghostty",
            features: concat!(
                TTY_FEATURES_BASE_MODERN_XTERM!(),
                ",ccolour,cstyle,extkeys,focus,margins,overline,hyperlinks,osc7,sync,usstyle,progressbar"
            ),
            version: 0,
        },
        Entry {
            name: "Rio",
            features: concat!(
                TTY_FEATURES_BASE_MODERN_XTERM!(),
                ",ccolour,cstyle,focus,overline,hyperlinks,osc7,sync,usstyle,progressbar"
            ),
            version: 0,
        },
        // xterm also supports DECSLRM and DECFRA, but they can be
        // disabled so not set it here - they will be added if
        // secondary DA shows VT420.
        Entry {
            name: "XTerm",
            features: concat!(
                TTY_FEATURES_BASE_MODERN_XTERM!(),
                ",ccolour,cstyle,extkeys,focus"
            ),
            version: 0,
        },
    ];

    TABLE
        .iter()
        .find(|e| e.name == name && (version == 0 || version >= e.version))
        .map(|e| e.features)
}

/// Applies the features of `feat` that `term` does not have yet: their
/// capabilities and flags (`tty_apply_features`). Returns whether
/// anything was new, after which the overrides are applied again.
pub fn apply(term: &mut Term, feat: Features) -> bool {
    if feat.is_empty() {
        return false;
    }

    log_debug!("applying terminal features: {}", feat.names());

    for (i, tf) in TTY_FEATURES.iter().copied().enumerate() {
        if term.features().has(i) || !feat.has(i) {
            continue;
        }

        log_debug!("applying terminal feature: {}", tf.name);
        for capability in tf.capabilities {
            log_debug!("adding capability: {}", capability);
            term.apply(
                capability.as_bytes(),
                true,
                tf.flags.contains(TermFlags::TERM_NOREPLACE),
            );
        }
        term.flags |= tf.flags - TermFlags::TERM_NOREPLACE;
    }
    if (term.features() | feat) == term.features() {
        return false;
    }
    term.add_features(feat);

    true
}

/// Whether `term` has the feature called `name` (`tty_feature_present`,
/// the `I/f` format modifier). A feature counts when it was applied, or
/// when the terminal has its flags and all of its capabilities anyway.
/// `utf8` is a question about the client and is answered with `utf8`.
pub fn present(term: &Term, name: &[u8], utf8: bool) -> bool {
    if name == b"utf8" {
        return utf8;
    }
    let Some((i, tf)) = TTY_FEATURES
        .iter()
        .enumerate()
        .find(|(_, tf)| tf.name.as_bytes() == name)
    else {
        return false;
    };
    if term.features().has(i) {
        return true;
    }
    if tf.capabilities.is_empty() || name == b"ignorefkeys" {
        return false;
    }
    if !tf.flags.is_empty() && !term.flags.contains(tf.flags) {
        return false;
    }
    tf.capabilities.iter().all(|capability| {
        let cap = capability.split_once('=').map_or(*capability, |(cap, _)| cap);
        term.has_name(cap.as_bytes())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tty::term::TtyCodeCode;

    fn features(s: &str) -> Features {
        let mut feat = Features::empty();
        feat.add(s, b":,");
        feat
    }

    fn term() -> Term {
        Term::from_caps(b"test", &[b"clear=\x1b[H\x1b[J", b"cup=x"])
    }

    #[test]
    fn a_set_adds_the_features_not_taken_out() {
        let mut enabled = features("title");
        let mut disabled = Features::empty();
        parse("margins@", b",", &mut enabled, Some(&mut disabled));
        enabled.add_all(features("sixel,margins,title"), disabled);
        assert_eq!(enabled, features("sixel,title"));
        assert_eq!(Features::named("SIXEL"), features("sixel"));
        assert_eq!(Features::named("nothing"), Features::empty());
    }

    #[test]
    fn features_are_named_without_case_and_listed_in_table_order() {
        assert_eq!(features("rgb,TITLE:256").names(), "256,RGB,title");
        assert!(features("").is_empty());
        assert_eq!(Features::empty().names(), "");
        // Only the separators given split.
        let mut feat = Features::empty();
        feat.add("RGB:256", b",");
        assert!(feat.is_empty());
        feat.add("RGB,256", b",");
        assert_eq!(feat.names(), "256,RGB");
    }

    #[test]
    fn a_name_that_is_no_feature_ends_the_list() {
        assert_eq!(features("sync,nothing,RGB").names(), "sync");
        // An empty name between two separators too.
        assert_eq!(features("sync,,RGB").names(), "sync");
        assert_eq!(features(",sync").names(), "");
    }

    #[test]
    fn a_name_with_an_at_sign_takes_the_feature_out() {
        let mut enabled = features("RGB,sync,title");
        let mut disabled = Features::empty();
        parse("sync@,256,TITLE@,nothing@,RGB@", b",", &mut enabled, Some(&mut disabled));
        // The unknown name ends the list before RGB@.
        assert_eq!(enabled.names(), "256,RGB");
        assert_eq!(disabled.names(), "sync,title");
        // What is disabled is not enabled again.
        parse("sync,osc7", b",", &mut enabled, Some(&mut disabled));
        assert_eq!(enabled.names(), "256,osc7,RGB");
        // Without a disabled set a feature is only taken out, and can
        // come back.
        let mut enabled = features("RGB,sync");
        parse("sync@", b",", &mut enabled, None);
        assert_eq!(enabled.names(), "RGB");
        parse("sync", b",", &mut enabled, None);
        assert_eq!(enabled.names(), "RGB,sync");
        assert_eq!(features("RGB,sync").without(features("sync,title")).names(), "RGB");
        // An at sign alone is no feature.
        assert!(features("@,RGB").is_empty());
    }

    #[test]
    fn the_bits_are_the_places_in_the_table() {
        // The bits go over the wire, so the order of the table is part
        // of the protocol.
        assert_eq!(features("256").bits(), 1);
        assert_eq!(features("appesc").bits(), 2);
        assert_eq!(features("bpaste").bits(), 4);
        assert_eq!(features("utf8").bits(), 1 << 22);
        assert_eq!(Features::from_bits(5).names(), "256,bpaste");
        assert_eq!(features("256") | features("bpaste"), Features::from_bits(5));
        assert!(features("utf8").has_utf8());
        assert!(!features("RGB").has_utf8());
    }

    #[test]
    fn default_features_go_by_the_terminal_that_answered() {
        let list = defaults("rxvt-unicode", 0).expect("in the table");
        assert_eq!(features(list).names(), "256,bpaste,ccolour,cstyle,ignorefkeys,mouse,title");
        assert_eq!(defaults("xterm", 0), None, "the name is matched with its case");
        assert!(defaults("XTerm", 0).is_some_and(|list| list.contains("extkeys")));
        // Every name in the table is a feature, so no list ends early.
        for name in [
            "mintty", "tmux", "rxvt-unicode", "iTerm2", "foot", "WezTerm", "ghostty", "Rio", "XTerm",
        ] {
            let list = defaults(name, 0).expect("in the table");
            assert_eq!(
                features(list).names().split(',').count(),
                list.split(',').count(),
                "{name}"
            );
        }
        let tmux = features(defaults("tmux", 0).unwrap_or(""));
        assert!(tmux.names().contains("extkeys") && tmux.names().contains("progressbar"));
    }

    #[test]
    fn applying_adds_capabilities_and_flags_once() {
        let mut term = term();
        assert!(!apply(&mut term, Features::empty()));
        let feat = features("256,sixel,cstyle");
        assert!(apply(&mut term, feat));
        assert_eq!(term.features(), feat);
        assert!(term.flags.contains(TermFlags::TERM_256COLOURS | TermFlags::TERM_SIXEL));
        assert_eq!(term.string(TtyCodeCode::Ss), b"\x1b[%p1%d q");
        assert!(term.has(TtyCodeCode::Sxl));
        // Nothing new the second time, and a capability changed since
        // is not set again.
        term.apply(b"Ss@", true, false);
        assert!(!apply(&mut term, feat));
        assert!(!term.has(TtyCodeCode::Ss));
        assert!(apply(&mut term, features("256,title")));
        assert!(!term.has(TtyCodeCode::Ss));
        assert!(term.has(TtyCodeCode::Tsl));
    }

    #[test]
    fn cstyle_keeps_the_cursor_style_the_terminal_has() {
        let mut term = term();
        term.apply(b"Ss=mine", true, false);
        assert!(apply(&mut term, features("cstyle")));
        // Ss was there and stays, Se was not and is added.
        assert_eq!(term.string(TtyCodeCode::Ss), b"mine");
        assert_eq!(term.string(TtyCodeCode::Se), b"\x1b[2 q");
        // The flag that says so is the feature's, not the terminal's.
        assert_eq!(term.flags, TermFlags::empty());
        // 3.8 asks for a feature's flags on the terminal when the
        // feature was not applied, so cstyle is never found that way.
        let mut other = Term::from_caps(b"test", &[b"Ss=a", b"Se=b"]);
        assert!(!present(&other, b"cstyle", false));
        apply(&mut other, features("cstyle"));
        assert!(present(&other, b"cstyle", false));
    }

    #[test]
    fn a_feature_is_present_when_applied_or_when_the_terminal_has_it_anyway() {
        let mut term = term();
        assert!(!present(&term, b"cstyle", false));
        assert!(!present(&term, b"nothing", false));
        apply(&mut term, features("cstyle"));
        assert!(present(&term, b"cstyle", false));
        // All capabilities of a feature that was never applied.
        assert!(!present(&term, b"bpaste", false));
        term.apply(b"Enbp=a:Dsbp=b", true, false);
        assert!(present(&term, b"bpaste", false));
        // A feature with a flag needs the flag too.
        term.apply(b"Sxl", true, false);
        assert!(!present(&term, b"sixel", false));
        // utf8 asks the client.
        assert!(present(&term, b"utf8", true));
        assert!(!present(&term, b"utf8", false));
    }
}
