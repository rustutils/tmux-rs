//! A terminal's description: what terminfo says about it, changed by
//! terminal-overrides and by the features tmux found (tty-term.c).
//!
//! A [`Term`] is built from plain values: the capability list that the
//! client read from terminfo and sent, the entries of
//! terminal-features and terminal-overrides that match the terminal's
//! name, and COLORTERM. It answers whether the terminal has a
//! capability, hands out strings, numbers and flags, and expands a
//! string with parameters. It knows no tty and no client.

#![forbid(unsafe_code)]

use std::cell::RefCell;

use terminfo_lean::expand::{ExpandContext, Parameter};

use crate::compat::{strnvis_bytes, strtonum_, strunvis_bytes, vis_flags};
use crate::tty_features::{self, Features};
use crate::{term_flags, tty_code_code};

/// What kind of value a capability has.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CodeKind {
    /// No capability at this place of the table.
    None,
    /// A string, usually an escape sequence.
    String,
    /// A number.
    Number,
    /// A flag.
    Flag,
}

/// A capability tmux knows: its terminfo name and the kind of its value.
#[derive(Copy, Clone, Debug)]
pub struct CodeEntry {
    /// The kind of value.
    pub kind: CodeKind,
    /// The name in terminfo.
    pub name: &'static str,
}

impl CodeEntry {
    const fn new(kind: CodeKind, name: &'static str) -> Self {
        Self { kind, name }
    }
}

/// How many capabilities tmux knows.
pub const NCODES: usize = 236;

/// Every capability tmux knows, at the place of its `tty_code_code`.
#[rustfmt::skip]
pub static CODES: [CodeEntry; NCODES] = const {
    let mut tmp = [CodeEntry::new(CodeKind::None, ""); NCODES];

    tmp[tty_code_code::TTYC_ACSC as usize] = CodeEntry::new(CodeKind::String, "acsc");
    tmp[tty_code_code::TTYC_AM as usize] = CodeEntry::new(CodeKind::Flag, "am");
    tmp[tty_code_code::TTYC_AX as usize] = CodeEntry::new(CodeKind::Flag, "AX");
    tmp[tty_code_code::TTYC_BCE as usize] = CodeEntry::new(CodeKind::Flag, "bce");
    tmp[tty_code_code::TTYC_BEL as usize] = CodeEntry::new(CodeKind::String, "bel");
    tmp[tty_code_code::TTYC_BIDI as usize] = CodeEntry::new(CodeKind::String, "Bidi");
    tmp[tty_code_code::TTYC_BLINK as usize] = CodeEntry::new(CodeKind::String, "blink");
    tmp[tty_code_code::TTYC_BOLD as usize] = CodeEntry::new(CodeKind::String, "bold");
    tmp[tty_code_code::TTYC_CIVIS as usize] = CodeEntry::new(CodeKind::String, "civis");
    tmp[tty_code_code::TTYC_CLEAR as usize] = CodeEntry::new(CodeKind::String, "clear");
    tmp[tty_code_code::TTYC_CLMG as usize] = CodeEntry::new(CodeKind::String, "Clmg");
    tmp[tty_code_code::TTYC_CMG as usize] = CodeEntry::new(CodeKind::String, "Cmg");
    tmp[tty_code_code::TTYC_CNORM as usize] = CodeEntry::new(CodeKind::String, "cnorm");
    tmp[tty_code_code::TTYC_COLORS as usize] = CodeEntry::new(CodeKind::Number, "colors");
    tmp[tty_code_code::TTYC_CR as usize] = CodeEntry::new(CodeKind::String, "Cr");
    tmp[tty_code_code::TTYC_CSR as usize] = CodeEntry::new(CodeKind::String, "csr");
    tmp[tty_code_code::TTYC_CS as usize] = CodeEntry::new(CodeKind::String, "Cs");
    tmp[tty_code_code::TTYC_CUB1 as usize] = CodeEntry::new(CodeKind::String, "cub1");
    tmp[tty_code_code::TTYC_CUB as usize] = CodeEntry::new(CodeKind::String, "cub");
    tmp[tty_code_code::TTYC_CUD1 as usize] = CodeEntry::new(CodeKind::String, "cud1");
    tmp[tty_code_code::TTYC_CUD as usize] = CodeEntry::new(CodeKind::String, "cud");
    tmp[tty_code_code::TTYC_CUF1 as usize] = CodeEntry::new(CodeKind::String, "cuf1");
    tmp[tty_code_code::TTYC_CUF as usize] = CodeEntry::new(CodeKind::String, "cuf");
    tmp[tty_code_code::TTYC_CUP as usize] = CodeEntry::new(CodeKind::String, "cup");
    tmp[tty_code_code::TTYC_CUU1 as usize] = CodeEntry::new(CodeKind::String, "cuu1");
    tmp[tty_code_code::TTYC_CUU as usize] = CodeEntry::new(CodeKind::String, "cuu");
    tmp[tty_code_code::TTYC_CVVIS as usize] = CodeEntry::new(CodeKind::String, "cvvis");
    tmp[tty_code_code::TTYC_DCH1 as usize] = CodeEntry::new(CodeKind::String, "dch1");
    tmp[tty_code_code::TTYC_DCH as usize] = CodeEntry::new(CodeKind::String, "dch");
    tmp[tty_code_code::TTYC_DIM as usize] = CodeEntry::new(CodeKind::String, "dim");
    tmp[tty_code_code::TTYC_DL1 as usize] = CodeEntry::new(CodeKind::String, "dl1");
    tmp[tty_code_code::TTYC_DL as usize] = CodeEntry::new(CodeKind::String, "dl");
    tmp[tty_code_code::TTYC_DSEKS as usize] = CodeEntry::new(CodeKind::String, "Dseks");
    tmp[tty_code_code::TTYC_DSESC as usize] = CodeEntry::new(CodeKind::String, "Dsesc");
    tmp[tty_code_code::TTYC_DSFCS as usize] = CodeEntry::new(CodeKind::String, "Dsfcs");
    tmp[tty_code_code::TTYC_DSBP as usize] = CodeEntry::new(CodeKind::String, "Dsbp");
    tmp[tty_code_code::TTYC_DSMG as usize] = CodeEntry::new(CodeKind::String, "Dsmg");
    tmp[tty_code_code::TTYC_E3 as usize] = CodeEntry::new(CodeKind::String, "E3");
    tmp[tty_code_code::TTYC_ECH as usize] = CodeEntry::new(CodeKind::String, "ech");
    tmp[tty_code_code::TTYC_ED as usize] = CodeEntry::new(CodeKind::String, "ed");
    tmp[tty_code_code::TTYC_EL1 as usize] = CodeEntry::new(CodeKind::String, "el1");
    tmp[tty_code_code::TTYC_EL as usize] = CodeEntry::new(CodeKind::String, "el");
    tmp[tty_code_code::TTYC_ENACS as usize] = CodeEntry::new(CodeKind::String, "enacs");
    tmp[tty_code_code::TTYC_ENBP as usize] = CodeEntry::new(CodeKind::String, "Enbp");
    tmp[tty_code_code::TTYC_ENEKS as usize] = CodeEntry::new(CodeKind::String, "Eneks");
    tmp[tty_code_code::TTYC_ENESC as usize] = CodeEntry::new(CodeKind::String, "Enesc");
    tmp[tty_code_code::TTYC_ENFCS as usize] = CodeEntry::new(CodeKind::String, "Enfcs");
    tmp[tty_code_code::TTYC_ENMG as usize] = CodeEntry::new(CodeKind::String, "Enmg");
    tmp[tty_code_code::TTYC_FSL as usize] = CodeEntry::new(CodeKind::String, "fsl");
    tmp[tty_code_code::TTYC_HLS as usize] = CodeEntry::new(CodeKind::String, "Hls");
    tmp[tty_code_code::TTYC_HOME as usize] = CodeEntry::new(CodeKind::String, "home");
    tmp[tty_code_code::TTYC_HPA as usize] = CodeEntry::new(CodeKind::String, "hpa");
    tmp[tty_code_code::TTYC_ICH1 as usize] = CodeEntry::new(CodeKind::String, "ich1");
    tmp[tty_code_code::TTYC_ICH as usize] = CodeEntry::new(CodeKind::String, "ich");
    tmp[tty_code_code::TTYC_IL1 as usize] = CodeEntry::new(CodeKind::String, "il1");
    tmp[tty_code_code::TTYC_IL as usize] = CodeEntry::new(CodeKind::String, "il");
    tmp[tty_code_code::TTYC_IND as usize] = CodeEntry::new(CodeKind::String, "ind");
    tmp[tty_code_code::TTYC_INDN as usize] = CodeEntry::new(CodeKind::String, "indn");
    tmp[tty_code_code::TTYC_INVIS as usize] = CodeEntry::new(CodeKind::String, "invis");
    tmp[tty_code_code::TTYC_KCBT as usize] = CodeEntry::new(CodeKind::String, "kcbt");
    tmp[tty_code_code::TTYC_KCUB1 as usize] = CodeEntry::new(CodeKind::String, "kcub1");
    tmp[tty_code_code::TTYC_KCUD1 as usize] = CodeEntry::new(CodeKind::String, "kcud1");
    tmp[tty_code_code::TTYC_KCUF1 as usize] = CodeEntry::new(CodeKind::String, "kcuf1");
    tmp[tty_code_code::TTYC_KCUU1 as usize] = CodeEntry::new(CodeKind::String, "kcuu1");
    tmp[tty_code_code::TTYC_KDC2 as usize] = CodeEntry::new(CodeKind::String, "kDC");
    tmp[tty_code_code::TTYC_KDC3 as usize] = CodeEntry::new(CodeKind::String, "kDC3");
    tmp[tty_code_code::TTYC_KDC4 as usize] = CodeEntry::new(CodeKind::String, "kDC4");
    tmp[tty_code_code::TTYC_KDC5 as usize] = CodeEntry::new(CodeKind::String, "kDC5");
    tmp[tty_code_code::TTYC_KDC6 as usize] = CodeEntry::new(CodeKind::String, "kDC6");
    tmp[tty_code_code::TTYC_KDC7 as usize] = CodeEntry::new(CodeKind::String, "kDC7");
    tmp[tty_code_code::TTYC_KDCH1 as usize] = CodeEntry::new(CodeKind::String, "kdch1");
    tmp[tty_code_code::TTYC_KDN2 as usize] = CodeEntry::new(CodeKind::String, "kDN");
    tmp[tty_code_code::TTYC_KDN3 as usize] = CodeEntry::new(CodeKind::String, "kDN3");
    tmp[tty_code_code::TTYC_KDN4 as usize] = CodeEntry::new(CodeKind::String, "kDN4");
    tmp[tty_code_code::TTYC_KDN5 as usize] = CodeEntry::new(CodeKind::String, "kDN5");
    tmp[tty_code_code::TTYC_KDN6 as usize] = CodeEntry::new(CodeKind::String, "kDN6");
    tmp[tty_code_code::TTYC_KDN7 as usize] = CodeEntry::new(CodeKind::String, "kDN7");
    tmp[tty_code_code::TTYC_KEND2 as usize] = CodeEntry::new(CodeKind::String, "kEND");
    tmp[tty_code_code::TTYC_KEND3 as usize] = CodeEntry::new(CodeKind::String, "kEND3");
    tmp[tty_code_code::TTYC_KEND4 as usize] = CodeEntry::new(CodeKind::String, "kEND4");
    tmp[tty_code_code::TTYC_KEND5 as usize] = CodeEntry::new(CodeKind::String, "kEND5");
    tmp[tty_code_code::TTYC_KEND6 as usize] = CodeEntry::new(CodeKind::String, "kEND6");
    tmp[tty_code_code::TTYC_KEND7 as usize] = CodeEntry::new(CodeKind::String, "kEND7");
    tmp[tty_code_code::TTYC_KEND as usize] = CodeEntry::new(CodeKind::String, "kend");
    tmp[tty_code_code::TTYC_KF10 as usize] = CodeEntry::new(CodeKind::String, "kf10");
    tmp[tty_code_code::TTYC_KF11 as usize] = CodeEntry::new(CodeKind::String, "kf11");
    tmp[tty_code_code::TTYC_KF12 as usize] = CodeEntry::new(CodeKind::String, "kf12");
    tmp[tty_code_code::TTYC_KF13 as usize] = CodeEntry::new(CodeKind::String, "kf13");
    tmp[tty_code_code::TTYC_KF14 as usize] = CodeEntry::new(CodeKind::String, "kf14");
    tmp[tty_code_code::TTYC_KF15 as usize] = CodeEntry::new(CodeKind::String, "kf15");
    tmp[tty_code_code::TTYC_KF16 as usize] = CodeEntry::new(CodeKind::String, "kf16");
    tmp[tty_code_code::TTYC_KF17 as usize] = CodeEntry::new(CodeKind::String, "kf17");
    tmp[tty_code_code::TTYC_KF18 as usize] = CodeEntry::new(CodeKind::String, "kf18");
    tmp[tty_code_code::TTYC_KF19 as usize] = CodeEntry::new(CodeKind::String, "kf19");
    tmp[tty_code_code::TTYC_KF1 as usize] = CodeEntry::new(CodeKind::String, "kf1");
    tmp[tty_code_code::TTYC_KF20 as usize] = CodeEntry::new(CodeKind::String, "kf20");
    tmp[tty_code_code::TTYC_KF21 as usize] = CodeEntry::new(CodeKind::String, "kf21");
    tmp[tty_code_code::TTYC_KF22 as usize] = CodeEntry::new(CodeKind::String, "kf22");
    tmp[tty_code_code::TTYC_KF23 as usize] = CodeEntry::new(CodeKind::String, "kf23");
    tmp[tty_code_code::TTYC_KF24 as usize] = CodeEntry::new(CodeKind::String, "kf24");
    tmp[tty_code_code::TTYC_KF25 as usize] = CodeEntry::new(CodeKind::String, "kf25");
    tmp[tty_code_code::TTYC_KF26 as usize] = CodeEntry::new(CodeKind::String, "kf26");
    tmp[tty_code_code::TTYC_KF27 as usize] = CodeEntry::new(CodeKind::String, "kf27");
    tmp[tty_code_code::TTYC_KF28 as usize] = CodeEntry::new(CodeKind::String, "kf28");
    tmp[tty_code_code::TTYC_KF29 as usize] = CodeEntry::new(CodeKind::String, "kf29");
    tmp[tty_code_code::TTYC_KF2 as usize] = CodeEntry::new(CodeKind::String, "kf2");
    tmp[tty_code_code::TTYC_KF30 as usize] = CodeEntry::new(CodeKind::String, "kf30");
    tmp[tty_code_code::TTYC_KF31 as usize] = CodeEntry::new(CodeKind::String, "kf31");
    tmp[tty_code_code::TTYC_KF32 as usize] = CodeEntry::new(CodeKind::String, "kf32");
    tmp[tty_code_code::TTYC_KF33 as usize] = CodeEntry::new(CodeKind::String, "kf33");
    tmp[tty_code_code::TTYC_KF34 as usize] = CodeEntry::new(CodeKind::String, "kf34");
    tmp[tty_code_code::TTYC_KF35 as usize] = CodeEntry::new(CodeKind::String, "kf35");
    tmp[tty_code_code::TTYC_KF36 as usize] = CodeEntry::new(CodeKind::String, "kf36");
    tmp[tty_code_code::TTYC_KF37 as usize] = CodeEntry::new(CodeKind::String, "kf37");
    tmp[tty_code_code::TTYC_KF38 as usize] = CodeEntry::new(CodeKind::String, "kf38");
    tmp[tty_code_code::TTYC_KF39 as usize] = CodeEntry::new(CodeKind::String, "kf39");
    tmp[tty_code_code::TTYC_KF3 as usize] = CodeEntry::new(CodeKind::String, "kf3");
    tmp[tty_code_code::TTYC_KF40 as usize] = CodeEntry::new(CodeKind::String, "kf40");
    tmp[tty_code_code::TTYC_KF41 as usize] = CodeEntry::new(CodeKind::String, "kf41");
    tmp[tty_code_code::TTYC_KF42 as usize] = CodeEntry::new(CodeKind::String, "kf42");
    tmp[tty_code_code::TTYC_KF43 as usize] = CodeEntry::new(CodeKind::String, "kf43");
    tmp[tty_code_code::TTYC_KF44 as usize] = CodeEntry::new(CodeKind::String, "kf44");
    tmp[tty_code_code::TTYC_KF45 as usize] = CodeEntry::new(CodeKind::String, "kf45");
    tmp[tty_code_code::TTYC_KF46 as usize] = CodeEntry::new(CodeKind::String, "kf46");
    tmp[tty_code_code::TTYC_KF47 as usize] = CodeEntry::new(CodeKind::String, "kf47");
    tmp[tty_code_code::TTYC_KF48 as usize] = CodeEntry::new(CodeKind::String, "kf48");
    tmp[tty_code_code::TTYC_KF49 as usize] = CodeEntry::new(CodeKind::String, "kf49");
    tmp[tty_code_code::TTYC_KF4 as usize] = CodeEntry::new(CodeKind::String, "kf4");
    tmp[tty_code_code::TTYC_KF50 as usize] = CodeEntry::new(CodeKind::String, "kf50");
    tmp[tty_code_code::TTYC_KF51 as usize] = CodeEntry::new(CodeKind::String, "kf51");
    tmp[tty_code_code::TTYC_KF52 as usize] = CodeEntry::new(CodeKind::String, "kf52");
    tmp[tty_code_code::TTYC_KF53 as usize] = CodeEntry::new(CodeKind::String, "kf53");
    tmp[tty_code_code::TTYC_KF54 as usize] = CodeEntry::new(CodeKind::String, "kf54");
    tmp[tty_code_code::TTYC_KF55 as usize] = CodeEntry::new(CodeKind::String, "kf55");
    tmp[tty_code_code::TTYC_KF56 as usize] = CodeEntry::new(CodeKind::String, "kf56");
    tmp[tty_code_code::TTYC_KF57 as usize] = CodeEntry::new(CodeKind::String, "kf57");
    tmp[tty_code_code::TTYC_KF58 as usize] = CodeEntry::new(CodeKind::String, "kf58");
    tmp[tty_code_code::TTYC_KF59 as usize] = CodeEntry::new(CodeKind::String, "kf59");
    tmp[tty_code_code::TTYC_KF5 as usize] = CodeEntry::new(CodeKind::String, "kf5");
    tmp[tty_code_code::TTYC_KF60 as usize] = CodeEntry::new(CodeKind::String, "kf60");
    tmp[tty_code_code::TTYC_KF61 as usize] = CodeEntry::new(CodeKind::String, "kf61");
    tmp[tty_code_code::TTYC_KF62 as usize] = CodeEntry::new(CodeKind::String, "kf62");
    tmp[tty_code_code::TTYC_KF63 as usize] = CodeEntry::new(CodeKind::String, "kf63");
    tmp[tty_code_code::TTYC_KF6 as usize] = CodeEntry::new(CodeKind::String, "kf6");
    tmp[tty_code_code::TTYC_KF7 as usize] = CodeEntry::new(CodeKind::String, "kf7");
    tmp[tty_code_code::TTYC_KF8 as usize] = CodeEntry::new(CodeKind::String, "kf8");
    tmp[tty_code_code::TTYC_KF9 as usize] = CodeEntry::new(CodeKind::String, "kf9");
    tmp[tty_code_code::TTYC_KHOM2 as usize] = CodeEntry::new(CodeKind::String, "kHOM");
    tmp[tty_code_code::TTYC_KHOM3 as usize] = CodeEntry::new(CodeKind::String, "kHOM3");
    tmp[tty_code_code::TTYC_KHOM4 as usize] = CodeEntry::new(CodeKind::String, "kHOM4");
    tmp[tty_code_code::TTYC_KHOM5 as usize] = CodeEntry::new(CodeKind::String, "kHOM5");
    tmp[tty_code_code::TTYC_KHOM6 as usize] = CodeEntry::new(CodeKind::String, "kHOM6");
    tmp[tty_code_code::TTYC_KHOM7 as usize] = CodeEntry::new(CodeKind::String, "kHOM7");
    tmp[tty_code_code::TTYC_KHOME as usize] = CodeEntry::new(CodeKind::String, "khome");
    tmp[tty_code_code::TTYC_KIC2 as usize] = CodeEntry::new(CodeKind::String, "kIC");
    tmp[tty_code_code::TTYC_KIC3 as usize] = CodeEntry::new(CodeKind::String, "kIC3");
    tmp[tty_code_code::TTYC_KIC4 as usize] = CodeEntry::new(CodeKind::String, "kIC4");
    tmp[tty_code_code::TTYC_KIC5 as usize] = CodeEntry::new(CodeKind::String, "kIC5");
    tmp[tty_code_code::TTYC_KIC6 as usize] = CodeEntry::new(CodeKind::String, "kIC6");
    tmp[tty_code_code::TTYC_KIC7 as usize] = CodeEntry::new(CodeKind::String, "kIC7");
    tmp[tty_code_code::TTYC_KICH1 as usize] = CodeEntry::new(CodeKind::String, "kich1");
    tmp[tty_code_code::TTYC_KIND as usize] = CodeEntry::new(CodeKind::String, "kind");
    tmp[tty_code_code::TTYC_KLFT2 as usize] = CodeEntry::new(CodeKind::String, "kLFT");
    tmp[tty_code_code::TTYC_KLFT3 as usize] = CodeEntry::new(CodeKind::String, "kLFT3");
    tmp[tty_code_code::TTYC_KLFT4 as usize] = CodeEntry::new(CodeKind::String, "kLFT4");
    tmp[tty_code_code::TTYC_KLFT5 as usize] = CodeEntry::new(CodeKind::String, "kLFT5");
    tmp[tty_code_code::TTYC_KLFT6 as usize] = CodeEntry::new(CodeKind::String, "kLFT6");
    tmp[tty_code_code::TTYC_KLFT7 as usize] = CodeEntry::new(CodeKind::String, "kLFT7");
    tmp[tty_code_code::TTYC_KMOUS as usize] = CodeEntry::new(CodeKind::String, "kmous");
    tmp[tty_code_code::TTYC_KNP as usize] = CodeEntry::new(CodeKind::String, "knp");
    tmp[tty_code_code::TTYC_KNXT2 as usize] = CodeEntry::new(CodeKind::String, "kNXT");
    tmp[tty_code_code::TTYC_KNXT3 as usize] = CodeEntry::new(CodeKind::String, "kNXT3");
    tmp[tty_code_code::TTYC_KNXT4 as usize] = CodeEntry::new(CodeKind::String, "kNXT4");
    tmp[tty_code_code::TTYC_KNXT5 as usize] = CodeEntry::new(CodeKind::String, "kNXT5");
    tmp[tty_code_code::TTYC_KNXT6 as usize] = CodeEntry::new(CodeKind::String, "kNXT6");
    tmp[tty_code_code::TTYC_KNXT7 as usize] = CodeEntry::new(CodeKind::String, "kNXT7");
    tmp[tty_code_code::TTYC_KPP as usize] = CodeEntry::new(CodeKind::String, "kpp");
    tmp[tty_code_code::TTYC_KPRV2 as usize] = CodeEntry::new(CodeKind::String, "kPRV");
    tmp[tty_code_code::TTYC_KPRV3 as usize] = CodeEntry::new(CodeKind::String, "kPRV3");
    tmp[tty_code_code::TTYC_KPRV4 as usize] = CodeEntry::new(CodeKind::String, "kPRV4");
    tmp[tty_code_code::TTYC_KPRV5 as usize] = CodeEntry::new(CodeKind::String, "kPRV5");
    tmp[tty_code_code::TTYC_KPRV6 as usize] = CodeEntry::new(CodeKind::String, "kPRV6");
    tmp[tty_code_code::TTYC_KPRV7 as usize] = CodeEntry::new(CodeKind::String, "kPRV7");
    tmp[tty_code_code::TTYC_KRIT2 as usize] = CodeEntry::new(CodeKind::String, "kRIT");
    tmp[tty_code_code::TTYC_KRIT3 as usize] = CodeEntry::new(CodeKind::String, "kRIT3");
    tmp[tty_code_code::TTYC_KRIT4 as usize] = CodeEntry::new(CodeKind::String, "kRIT4");
    tmp[tty_code_code::TTYC_KRIT5 as usize] = CodeEntry::new(CodeKind::String, "kRIT5");
    tmp[tty_code_code::TTYC_KRIT6 as usize] = CodeEntry::new(CodeKind::String, "kRIT6");
    tmp[tty_code_code::TTYC_KRIT7 as usize] = CodeEntry::new(CodeKind::String, "kRIT7");
    tmp[tty_code_code::TTYC_KRI as usize] = CodeEntry::new(CodeKind::String, "kri");
    tmp[tty_code_code::TTYC_KUP2 as usize] = CodeEntry::new(CodeKind::String, "kUP");
    tmp[tty_code_code::TTYC_KUP3 as usize] = CodeEntry::new(CodeKind::String, "kUP3");
    tmp[tty_code_code::TTYC_KUP4 as usize] = CodeEntry::new(CodeKind::String, "kUP4");
    tmp[tty_code_code::TTYC_KUP5 as usize] = CodeEntry::new(CodeKind::String, "kUP5");
    tmp[tty_code_code::TTYC_KUP6 as usize] = CodeEntry::new(CodeKind::String, "kUP6");
    tmp[tty_code_code::TTYC_KUP7 as usize] = CodeEntry::new(CodeKind::String, "kUP7");
    tmp[tty_code_code::TTYC_MS as usize] = CodeEntry::new(CodeKind::String, "Ms");
    tmp[tty_code_code::TTYC_NOBR as usize] = CodeEntry::new(CodeKind::String, "Nobr");
    tmp[tty_code_code::TTYC_OL as usize] = CodeEntry::new(CodeKind::String, "ol");
    tmp[tty_code_code::TTYC_OP as usize] = CodeEntry::new(CodeKind::String, "op");
    tmp[tty_code_code::TTYC_RECT as usize] = CodeEntry::new(CodeKind::String, "Rect");
    tmp[tty_code_code::TTYC_REV as usize] = CodeEntry::new(CodeKind::String, "rev");
    tmp[tty_code_code::TTYC_RGB as usize] = CodeEntry::new(CodeKind::Flag, "RGB");
    tmp[tty_code_code::TTYC_RIN as usize] = CodeEntry::new(CodeKind::String, "rin");
    tmp[tty_code_code::TTYC_RI as usize] = CodeEntry::new(CodeKind::String, "ri");
    tmp[tty_code_code::TTYC_RMACS as usize] = CodeEntry::new(CodeKind::String, "rmacs");
    tmp[tty_code_code::TTYC_RMCUP as usize] = CodeEntry::new(CodeKind::String, "rmcup");
    tmp[tty_code_code::TTYC_RMKX as usize] = CodeEntry::new(CodeKind::String, "rmkx");
    tmp[tty_code_code::TTYC_SETAB as usize] = CodeEntry::new(CodeKind::String, "setab");
    tmp[tty_code_code::TTYC_SETAF as usize] = CodeEntry::new(CodeKind::String, "setaf");
    tmp[tty_code_code::TTYC_SETAL as usize] = CodeEntry::new(CodeKind::String, "setal");
    tmp[tty_code_code::TTYC_SETRGBB as usize] = CodeEntry::new(CodeKind::String, "setrgbb");
    tmp[tty_code_code::TTYC_SETRGBF as usize] = CodeEntry::new(CodeKind::String, "setrgbf");
    tmp[tty_code_code::TTYC_SETULC as usize] = CodeEntry::new(CodeKind::String, "Setulc");
    tmp[tty_code_code::TTYC_SETULC1 as usize] = CodeEntry::new(CodeKind::String, "Setulc1");
    tmp[tty_code_code::TTYC_SE as usize] = CodeEntry::new(CodeKind::String, "Se");
    tmp[tty_code_code::TTYC_SXL as usize] = CodeEntry::new(CodeKind::Flag, "Sxl");
    tmp[tty_code_code::TTYC_SGR0 as usize] = CodeEntry::new(CodeKind::String, "sgr0");
    tmp[tty_code_code::TTYC_SITM as usize] = CodeEntry::new(CodeKind::String, "sitm");
    tmp[tty_code_code::TTYC_SMACS as usize] = CodeEntry::new(CodeKind::String, "smacs");
    tmp[tty_code_code::TTYC_SMCUP as usize] = CodeEntry::new(CodeKind::String, "smcup");
    tmp[tty_code_code::TTYC_SMKX as usize] = CodeEntry::new(CodeKind::String, "smkx");
    tmp[tty_code_code::TTYC_SMOL as usize] = CodeEntry::new(CodeKind::String, "Smol");
    tmp[tty_code_code::TTYC_SMSO as usize] = CodeEntry::new(CodeKind::String, "smso");
    tmp[tty_code_code::TTYC_SMULX as usize] = CodeEntry::new(CodeKind::String, "Smulx");
    tmp[tty_code_code::TTYC_SMUL as usize] = CodeEntry::new(CodeKind::String, "smul");
    tmp[tty_code_code::TTYC_SMXX as usize] = CodeEntry::new(CodeKind::String, "smxx");
    tmp[tty_code_code::TTYC_SPB as usize] = CodeEntry::new(CodeKind::String, "Spb");
    tmp[tty_code_code::TTYC_SS as usize] = CodeEntry::new(CodeKind::String, "Ss");
    tmp[tty_code_code::TTYC_SWD as usize] = CodeEntry::new(CodeKind::String, "Swd");
    tmp[tty_code_code::TTYC_SYNC as usize] = CodeEntry::new(CodeKind::String, "Sync");
    tmp[tty_code_code::TTYC_TC as usize] = CodeEntry::new(CodeKind::Flag, "Tc");
    tmp[tty_code_code::TTYC_TSL as usize] = CodeEntry::new(CodeKind::String, "tsl");
    tmp[tty_code_code::TTYC_U8 as usize] = CodeEntry::new(CodeKind::Number, "U8");
    tmp[tty_code_code::TTYC_VPA as usize] = CodeEntry::new(CodeKind::String, "vpa");
    tmp[tty_code_code::TTYC_XT as usize] = CodeEntry::new(CodeKind::Flag, "XT");

    tmp
};

/// The flags in the table that terminfo itself defines. The others are
/// extensions (XT, Tc and so on), known only when an entry has them.
pub const STANDARD_FLAGS: [&str; 3] = ["am", "bce", "xenl"];

/// The value of a capability of one terminal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Code {
    /// The terminal does not have it.
    None,
    /// A string, without terminfo's padding.
    String(Vec<u8>),
    /// A number.
    Number(i32),
    /// A flag. A flag that is known to be off counts as present.
    Flag(bool),
}

/// What a description is built from.
#[derive(Clone, Debug, Default)]
pub struct TermInput<'a> {
    /// The terminal's name (TERM of the client).
    pub name: &'a [u8],
    /// The capabilities the client sent, each `name=value`.
    pub caps: &'a [&'a [u8]],
    /// The features known so far: from the command line (`-2`, `-T`)
    /// and from the terminal's answers.
    pub features: Features,
    /// The features taken out so far (a name with `@` in
    /// terminal-features).
    pub disabled: Features,
    /// The entries of terminal-features whose pattern matches the
    /// name, each without the pattern.
    pub feature_lists: &'a [&'a str],
    /// The entries of terminal-overrides whose pattern matches the
    /// name, each without the pattern.
    pub overrides: &'a [&'a str],
    /// COLORTERM of the client.
    pub colorterm: Option<&'a [u8]>,
}

/// One terminal's description.
pub struct Term {
    name: Vec<u8>,
    codes: Vec<Code>,
    /// What tmux worked out about the terminal (`TERM_*`).
    pub flags: term_flags,
    /// The line drawing set: what to write for each character of the
    /// alternate character set, 0 for none.
    acs: [u8; 256],
    /// The features that were applied.
    features: Features,
    /// terminfo's static variables, which a parameterized string may
    /// set and a later one read.
    expand: RefCell<ExpandContext>,
}

/// The next entry of a colon separated list of overrides or features,
/// starting at byte `offset` of `s` and moving `offset` past it
/// (`tty_term_override_next`). `::` stands for a colon. None at the end
/// of the list and for an entry of 8191 bytes or more.
pub fn override_next(s: &[u8], offset: &mut usize) -> Option<Vec<u8>> {
    const SIZEOF_VALUE: usize = 8192;

    let remaining = s.get(*offset..).unwrap_or(&[]);
    if remaining.is_empty() {
        return None;
    }

    let mut value = Vec::new();
    let mut i = 0;
    while i < remaining.len() && value.len() < SIZEOF_VALUE - 1 {
        if remaining[i] == b':' && remaining.get(i + 1) == Some(&b':') {
            value.push(b':');
            i += 2;
        } else if remaining[i] == b':' {
            break;
        } else {
            value.push(remaining[i]);
            i += 1;
        }
    }

    if value.len() >= SIZEOF_VALUE - 1 {
        return None;
    }

    *offset += if i < remaining.len() { i + 1 } else { i };
    Some(value)
}

/// A terminfo string without its padding, `$<...>` (`tty_term_strip`).
/// At most 8191 bytes are kept, as C's buffer holds.
pub fn strip(s: &[u8]) -> Vec<u8> {
    const SIZEOF_BUF: usize = 8192;

    // Ignore strings with no padding.
    if !s.contains(&b'$') {
        return s.to_vec();
    }

    let mut buf: Vec<u8> = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'$' && s.get(i + 1) == Some(&b'<') {
            while i < s.len() && s[i] != b'>' {
                i += 1;
            }
            if i < s.len() {
                i += 1;
            }
            if i == s.len() {
                break;
            }
        }

        buf.push(s[i]);
        if buf.len() == SIZEOF_BUF - 1 {
            break;
        }
        i += 1;
    }
    buf
}

impl Term {
    /// A description with the capabilities of `caps` and nothing else:
    /// no features, no overrides, no flags.
    pub fn from_caps(name: &[u8], caps: &[&[u8]]) -> Self {
        let mut codes = vec![Code::None; NCODES];
        for cap in caps {
            let namelen = cap.iter().position(|&b| b == b'=').unwrap_or(cap.len());
            if namelen == 0 {
                continue;
            }
            let cap_name = &cap[..namelen];
            let value = cap.get(namelen + 1..).unwrap_or(&[]);

            for (j, ent) in CODES.iter().enumerate() {
                if ent.name.as_bytes() != cap_name {
                    continue;
                }
                codes[j] = match ent.kind {
                    CodeKind::None => Code::None,
                    CodeKind::String => Code::String(strip(value)),
                    CodeKind::Number => {
                        match std::str::from_utf8(value)
                            .map_err(|_| c"invalid")
                            .and_then(|v| strtonum_(v, 0, i32::MAX))
                        {
                            Ok(n) => Code::Number(n),
                            Err(errstr) => {
                                log_debug!("{}: {}", ent.name, errstr.to_string_lossy());
                                Code::None
                            }
                        }
                    }
                    CodeKind::Flag => Code::Flag(value.first() == Some(&b'1')),
                };
            }
        }
        Term {
            name: name.to_vec(),
            codes,
            flags: term_flags::empty(),
            acs: [0; 256],
            features: Features::empty(),
            expand: RefCell::new(ExpandContext::new()),
        }
    }

    /// Builds the description of a terminal (`tty_term_create`): its
    /// capabilities, then the features that the options, COLORTERM and
    /// the capabilities themselves give it, then the overrides. Returns
    /// it with the features found and those taken out, or the reason
    /// the terminal cannot be used.
    pub fn create(input: &TermInput<'_>) -> Result<(Self, Features, Features), String> {
        log_debug!("adding term {}", String::from_utf8_lossy(input.name));
        let mut term = Term::from_caps(input.name, input.caps);
        let mut feat = input.features;
        let mut disabled = input.disabled;
        let mut add = |s: &str, separators: &[u8]| {
            tty_features::parse(s, separators, &mut feat, Some(&mut disabled));
        };

        // Apply terminal features.
        for list in input.feature_lists {
            add(list, b":");
        }

        // COLORTERM (3.8): truecolor or 24bit adds the RGB feature, a
        // value with 256 in it the 256 colour one.
        if let Some(value) = input.colorterm {
            if value.eq_ignore_ascii_case(b"truecolor") || value.eq_ignore_ascii_case(b"24bit") {
                add("RGB", b",");
            } else if value.windows(3).any(|w| w == b"256") {
                add("256", b",");
            }
        }

        // Apply overrides so any capabilities used for features are
        // changed.
        term.apply_overrides(input.overrides);

        // These are always required.
        if !term.has(tty_code_code::TTYC_CLEAR) {
            return Err("terminal does not support clear".to_string());
        }
        if !term.has(tty_code_code::TTYC_CUP) {
            return Err("terminal does not support cup".to_string());
        }

        // If TERM has XT or clear starts with CSI then it is safe to
        // assume the terminal is derived from the VT100. This controls
        // whether device attributes requests are sent to get more
        // information.
        //
        // This is a bit of a hack but there aren't that many
        // alternatives. Worst case tmux will just fall back to using
        // whatever terminfo(5) says without trying to correct anything
        // that is missing.
        //
        // Also add few features that VT100-like terminals should either
        // support or safely ignore.
        if term.flag(tty_code_code::TTYC_XT)
            || term.string(tty_code_code::TTYC_CLEAR).starts_with(b"\x1b[")
        {
            term.flags |= term_flags::TERM_VT100LIKE;
            add("bpaste,focus,title", b",");
        }

        // Add RGB feature if terminal has RGB colours.
        if (term.flag(tty_code_code::TTYC_TC) || term.has(tty_code_code::TTYC_RGB))
            && (!term.has(tty_code_code::TTYC_SETRGBF) || !term.has(tty_code_code::TTYC_SETRGBB))
        {
            add("RGB", b",");
        }

        // Apply the features and overrides again.
        if tty_features::apply(&mut term, feat.without(disabled)) {
            term.apply_overrides(input.overrides);
        }

        // Log the capabilities.
        for i in 0..NCODES {
            log_debug!("{}{}", String::from_utf8_lossy(input.name), term.describe_index(i));
        }

        Ok((term, feat, disabled))
    }

    /// The terminal's name.
    pub fn name(&self) -> &[u8] {
        &self.name
    }

    /// The features that were applied.
    pub fn features(&self) -> Features {
        self.features
    }

    /// Records that `feat` were applied (`tty_apply_features` does it).
    pub fn add_features(&mut self, feat: Features) {
        self.features |= feat;
    }

    /// What to write for character `ch` of the alternate character set,
    /// None when the terminal has nothing for it.
    pub fn acs(&self, ch: u8) -> Option<u8> {
        match self.acs[usize::from(ch)] {
            0 => None,
            c => Some(c),
        }
    }

    /// Applies a colon separated list of capabilities (`tty_term_apply`):
    /// `name=value` sets a string or a number, `name@` removes a
    /// capability, and a bare `name` sets a flag or an empty string.
    /// A value is vis text (`\E` for an escape) and is decoded, and
    /// taken as it is when it is not valid. Names that tmux does not
    /// know are passed over. With `noreplace` a capability that the
    /// terminal has already is left as it is (3.8, for the cursor style
    /// feature).
    pub fn apply(&mut self, capabilities: &[u8], quiet: bool, noreplace: bool) {
        let mut offset = 0usize;
        let name = String::from_utf8_lossy(&self.name).into_owned();

        while let Some(entry) = override_next(capabilities, &mut offset) {
            if entry.is_empty() {
                continue;
            }

            let (cap, value, remove) = if let Some(eq) = entry.iter().position(|&b| b == b'=') {
                let raw = &entry[eq + 1..];
                // A value that is not valid vis text is taken as it is.
                let value = strunvis_bytes(raw).unwrap_or_else(|| raw.to_vec());
                (&entry[..eq], value, false)
            } else if entry.last() == Some(&b'@') {
                (&entry[..entry.len() - 1], Vec::new(), true)
            } else {
                (&entry[..], Vec::new(), false)
            };

            if !quiet {
                let cap = String::from_utf8_lossy(cap);
                if remove {
                    log_debug!("{name} override: {cap}@");
                } else if value.is_empty() {
                    log_debug!("{name} override: {cap}");
                } else {
                    log_debug!("{name} override: {cap}={}", String::from_utf8_lossy(&value));
                }
            }

            for (i, ent) in CODES.iter().enumerate() {
                if ent.name.as_bytes() != cap {
                    continue;
                }
                if noreplace && !matches!(self.codes[i], Code::None) {
                    continue;
                }
                if remove {
                    self.codes[i] = Code::None;
                    continue;
                }
                match ent.kind {
                    CodeKind::None => {}
                    CodeKind::String => self.codes[i] = Code::String(value.clone()),
                    CodeKind::Number => {
                        // C leaves the loop over the table here, which
                        // comes to the same: a name is in it once.
                        let Ok(n) = std::str::from_utf8(&value)
                            .map_err(|_| c"invalid")
                            .and_then(|v| strtonum_(v, 0, i32::MAX))
                        else {
                            break;
                        };
                        self.codes[i] = Code::Number(n);
                    }
                    CodeKind::Flag => self.codes[i] = Code::Flag(true),
                }
            }
        }
    }

    /// Applies the overrides (the entries of terminal-overrides that
    /// match this terminal, without their patterns) and works out what
    /// follows from the capabilities: the flags for RGB colours,
    /// margins, rectangles and missing auto margins, and the line
    /// drawing set (`tty_term_apply_overrides`).
    pub fn apply_overrides(&mut self, overrides: &[&str]) {
        // Update capabilities from the option.
        for list in overrides {
            self.apply(list.as_bytes(), false, false);
        }

        // Log the SIXEL flag.
        log_debug!("SIXEL flag is {}", (self.flags & term_flags::TERM_SIXEL).bits());

        // Update the RGB flag if the terminal has RGB colours.
        self.flags.set(
            term_flags::TERM_RGBCOLOURS,
            self.has(tty_code_code::TTYC_SETRGBF) && self.has(tty_code_code::TTYC_SETRGBB),
        );
        log_debug!("RGBCOLOURS flag is {}", (self.flags & term_flags::TERM_RGBCOLOURS).bits());

        // Set or clear the DECSLRM flag if the terminal has the margin
        // capabilities.
        self.flags.set(
            term_flags::TERM_DECSLRM,
            self.has(tty_code_code::TTYC_CMG) && self.has(tty_code_code::TTYC_CLMG),
        );
        log_debug!("DECSLRM flag is {}", (self.flags & term_flags::TERM_DECSLRM).bits());

        // Set or clear the DECFRA flag if the terminal has the rectangle
        // capability.
        self.flags
            .set(term_flags::TERM_DECFRA, self.has(tty_code_code::TTYC_RECT));
        log_debug!("DECFRA flag is {}", (self.flags & term_flags::TERM_DECFRA).bits());

        // Terminals without am (auto right margin) wrap at at $COLUMNS - 1
        // rather than $COLUMNS (the cursor can never be beyond $COLUMNS - 1).
        //
        // Terminals without xenl (eat newline glitch) ignore a newline beyond
        // the right edge of the terminal, but tmux doesn't care about this -
        // it always uses absolute only moves the cursor with a newline when
        // also sending a linefeed.
        //
        // This is irritating, most notably because it is painful to write to
        // the very bottom-right of the screen without scrolling.
        //
        // Flag the terminal here and apply some workarounds in other places to
        // do the best possible.
        self.flags
            .set(term_flags::TERM_NOAM, !self.flag(tty_code_code::TTYC_AM));
        log_debug!("NOAM flag is {}", (self.flags & term_flags::TERM_NOAM).bits());

        // Generate ACS table. If none is present, use nearest ASCII.
        let mut acs = [0u8; 256];
        let set: &[u8] = if self.has(tty_code_code::TTYC_ACSC) {
            self.string(tty_code_code::TTYC_ACSC)
        } else {
            b"a#j+k+l+m+n+o-p-q-r-s-t+u+v+w+x|y<z>~."
        };
        for pair in set.as_chunks::<2>().0 {
            acs[usize::from(pair[0])] = pair[1];
        }
        self.acs = acs;

        self.validate();
    }

    /// Removes an Ms capability (set the clipboard) that expands to
    /// nothing for a clipboard and a question mark, and flags the
    /// terminal for it (`tty_term_validate`, 3.8). Such an Ms would
    /// write nothing where tmux asks the terminal for its clipboard.
    fn validate(&mut self) {
        if !matches!(self.codes[tty_code_code::TTYC_MS as usize], Code::String(_)) {
            return;
        }
        if !self.string_ss(tty_code_code::TTYC_MS, b"c", b"?").is_empty() {
            self.flags.remove(term_flags::TERM_INVALIDMS);
            return;
        }

        log_debug!("removing invalid Ms capability");
        self.flags.insert(term_flags::TERM_INVALIDMS);
        self.codes[tty_code_code::TTYC_MS as usize] = Code::None;
    }

    /// Whether the terminal has the capability (`tty_term_has`). A flag
    /// that is off counts.
    pub fn has(&self, code: tty_code_code) -> bool {
        !matches!(self.codes[code as usize], Code::None)
    }

    /// A string capability, empty when the terminal lacks it
    /// (`tty_term_string`).
    ///
    /// # Panics
    /// When the capability is a number or a flag.
    pub fn string(&self, code: tty_code_code) -> &[u8] {
        match &self.codes[code as usize] {
            Code::String(s) => s,
            Code::None => &[],
            _ => fatalx_!("not a string: {}", code as u32),
        }
    }

    /// Expands the string of `code` with `parameters`. An error in the
    /// string gives nothing, with a line in the log.
    fn expand(&self, code: tty_code_code, parameters: &[Parameter]) -> Vec<u8> {
        match self.expand.borrow_mut().expand(self.string(code), parameters) {
            Ok(buf) => buf,
            Err(err) => {
                log_debug!("could not expand {}: {err}", CODES[code as usize].name);
                vec![]
            }
        }
    }

    /// A string with one number (`tty_term_string_i`).
    pub fn string_i(&self, code: tty_code_code, a: i32) -> Vec<u8> {
        self.expand(code, &[Parameter::from(a)])
    }

    /// A string with two numbers (`tty_term_string_ii`).
    pub fn string_ii(&self, code: tty_code_code, a: i32, b: i32) -> Vec<u8> {
        self.expand(code, &[Parameter::from(a), Parameter::from(b)])
    }

    /// A string with three numbers (`tty_term_string_iii`).
    pub fn string_iii(&self, code: tty_code_code, a: i32, b: i32, c: i32) -> Vec<u8> {
        self.expand(
            code,
            &[Parameter::from(a), Parameter::from(b), Parameter::from(c)],
        )
    }

    /// A string with a string (`tty_term_string_s`).
    pub fn string_s(&self, code: tty_code_code, a: &[u8]) -> Vec<u8> {
        self.expand(code, &[Parameter::from(a)])
    }

    /// A string with two strings (`tty_term_string_ss`).
    pub fn string_ss(&self, code: tty_code_code, a: &[u8], b: &[u8]) -> Vec<u8> {
        self.expand(code, &[Parameter::from(a), Parameter::from(b)])
    }

    /// A number capability, 0 when the terminal lacks it
    /// (`tty_term_number`).
    ///
    /// # Panics
    /// When the capability is a string or a flag.
    pub fn number(&self, code: tty_code_code) -> i32 {
        match &self.codes[code as usize] {
            Code::Number(n) => *n,
            Code::None => 0,
            _ => fatalx_!("not a number: {}", code as u32),
        }
    }

    /// A flag capability, off when the terminal lacks it
    /// (`tty_term_flag`).
    ///
    /// # Panics
    /// When the capability is a string or a number.
    pub fn flag(&self, code: tty_code_code) -> bool {
        match &self.codes[code as usize] {
            Code::Flag(f) => *f,
            Code::None => false,
            _ => fatalx_!("not a flag: {}", code as u32),
        }
    }

    /// One line describing the capability at place `i` of the table,
    /// for logs and show-messages -T (`tty_term_describe`). A string
    /// shows at most 127 bytes of its printed form.
    pub fn describe_index(&self, i: usize) -> String {
        let name = CODES[i].name;
        match &self.codes[i] {
            Code::None => format!("{i:4}: {name}: [missing]"),
            Code::String(s) => {
                let out = strnvis_bytes(
                    s,
                    128,
                    vis_flags::VIS_OCTAL | vis_flags::VIS_CSTYLE | vis_flags::VIS_TAB | vis_flags::VIS_NL,
                );
                format!("{i:4}: {name}: (string) {}", String::from_utf8_lossy(&out))
            }
            Code::Number(n) => format!("{i:4}: {name}: (number) {n}"),
            Code::Flag(f) => format!("{i:4}: {name}: (flag) {f}"),
        }
    }

    /// Whether the terminal has the capability called `name`, its
    /// terminfo name (`tty_term_has_name`, the `I/c` format modifier).
    pub fn has_name(&self, name: &[u8]) -> bool {
        CODES
            .iter()
            .position(|ent| ent.kind != CodeKind::None && ent.name.as_bytes() == name)
            .is_some_and(|i| !matches!(self.codes[i], Code::None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tty_code_code::*;

    /// A small terminal: clear, cup, colours, auto margins.
    const CAPS: &[&[u8]] = &[
        b"clear=\x1b[H\x1b[J",
        b"cup=\x1b[%i%p1%d;%p2%dH",
        b"colors=8",
        b"am=1",
        b"bce=0",
        b"bel=\x07",
    ];

    fn input<'a>(caps: &'a [&'a [u8]]) -> TermInput<'a> {
        TermInput {
            name: b"test",
            caps,
            ..TermInput::default()
        }
    }

    fn created(input: &TermInput<'_>) -> (Term, Features) {
        let (term, feat, _) = Term::create(input).unwrap_or_else(|e| panic!("{e}"));
        (term, feat)
    }

    #[test]
    fn override_next_splits_at_colons() {
        let s = b"a=1:b::c:d@";
        let mut offset = 0;
        assert_eq!(override_next(s, &mut offset).as_deref(), Some(&b"a=1"[..]));
        // A doubled colon is a colon in the entry.
        assert_eq!(override_next(s, &mut offset).as_deref(), Some(&b"b:c"[..]));
        assert_eq!(override_next(s, &mut offset).as_deref(), Some(&b"d@"[..]));
        assert_eq!(override_next(s, &mut offset), None);
        // An empty entry between two colons that do not stand together.
        let mut offset = 0;
        assert_eq!(override_next(b":x", &mut offset).as_deref(), Some(&b""[..]));
        assert_eq!(override_next(b":x", &mut offset).as_deref(), Some(&b"x"[..]));
        // An entry that is too long ends the list.
        let long = vec![b'a'; 9000];
        assert_eq!(override_next(&long, &mut 0), None);
    }

    #[test]
    fn strip_removes_padding() {
        assert_eq!(strip(b"\x1b[H\x1b[J"), b"\x1b[H\x1b[J");
        assert_eq!(strip(b"\x1b[H$<5>\x1b[J$<50/>"), b"\x1b[H\x1b[J");
        // A dollar that starts no padding stays.
        assert_eq!(strip(b"a$b"), b"a$b");
        // Padding that does not end takes the rest.
        assert_eq!(strip(b"ab$<5"), b"ab");
    }

    #[test]
    fn capabilities_come_from_the_list() {
        let term = Term::from_caps(
            b"test",
            &[
                b"clear=\x1b[H$<2>",
                b"colors=256",
                b"U8=x",
                b"am=1",
                b"bce=0",
                b"nothing=1",
                b"=1",
                b"bel",
            ],
        );
        assert_eq!(term.name(), b"test");
        assert_eq!(term.string(TTYC_CLEAR), b"\x1b[H");
        assert_eq!(term.number(TTYC_COLORS), 256);
        // A number that is none is no capability.
        assert!(!term.has(TTYC_U8));
        assert_eq!(term.number(TTYC_U8), 0);
        assert!(term.flag(TTYC_AM));
        // A flag that is off is there.
        assert!(term.has(TTYC_BCE));
        assert!(!term.flag(TTYC_BCE));
        // Without a value a string is empty and there.
        assert!(term.has(TTYC_BEL));
        assert_eq!(term.string(TTYC_BEL), b"");
        // What is missing reads as empty, 0 and off.
        assert!(!term.has(TTYC_CUP));
        assert_eq!(term.string(TTYC_CUP), b"");
        assert!(!term.flag(TTYC_XT));
        assert!(term.has_name(b"clear"));
        assert!(!term.has_name(b"cup"));
        assert!(!term.has_name(b"nothing"));
        assert!(!term.has_name(b""));
    }

    #[test]
    fn apply_sets_and_removes() {
        let mut term = Term::from_caps(b"test", CAPS);
        term.apply(b"Ss=\\E[%p1%d q:colors=88:XT:bel@:nothing=1:Se", false, false);
        assert_eq!(term.string(TTYC_SS), b"\x1b[%p1%d q");
        assert_eq!(term.number(TTYC_COLORS), 88);
        assert!(term.flag(TTYC_XT));
        assert!(!term.has(TTYC_BEL));
        // A string named without a value is empty.
        assert!(term.has(TTYC_SE));
        assert_eq!(term.string(TTYC_SE), b"");
        // A number that is none leaves the old one, a flag with any
        // value is on, and removing what is not there does nothing.
        term.apply(b"colors=many:am=0:kmous@", true, false);
        assert_eq!(term.number(TTYC_COLORS), 88);
        assert!(term.flag(TTYC_AM));
        assert!(!term.has(TTYC_KMOUS));
        // A doubled colon is a colon in the value.
        term.apply(b"bel=a::b", true, false);
        assert_eq!(term.string(TTYC_BEL), b"a:b");
    }

    #[test]
    fn overrides_work_out_the_flags() {
        let mut term = Term::from_caps(b"test", CAPS);
        term.apply_overrides(&[]);
        assert_eq!(term.flags, term_flags::empty());
        // The nearest ASCII when the terminal has no line drawing set.
        assert_eq!(term.acs(b'q'), Some(b'-'));
        assert_eq!(term.acs(b'x'), Some(b'|'));
        assert_eq!(term.acs(b'A'), None);

        term.apply_overrides(&[
            "setrgbf=F:setrgbb=B:Cmg=a:Clmg=b",
            "Rect=r:am@:acsc=qQxX~",
        ]);
        assert_eq!(
            term.flags,
            term_flags::TERM_RGBCOLOURS
                | term_flags::TERM_DECSLRM
                | term_flags::TERM_DECFRA
                | term_flags::TERM_NOAM
        );
        assert_eq!(term.acs(b'q'), Some(b'Q'));
        assert_eq!(term.acs(b'x'), Some(b'X'));
        // A character without its pair at the end is left out.
        assert_eq!(term.acs(b'~'), None);
        assert_eq!(term.acs(b'j'), None);

        // The flags follow the capabilities both ways.
        term.apply_overrides(&["setrgbf@:Cmg@:Rect@:am"]);
        assert_eq!(term.flags, term_flags::empty());
    }

    #[test]
    fn an_ms_that_writes_nothing_is_removed() {
        let mut term = Term::from_caps(b"test", CAPS);
        term.apply_overrides(&["Ms=\\E]52;%p1%s;%p2%s\\a"]);
        assert!(term.has(TTYC_MS));
        assert!(!term.flags.contains(term_flags::TERM_INVALIDMS));
        // Named without a value it is empty.
        term.apply_overrides(&["Ms"]);
        assert!(!term.has(TTYC_MS));
        assert!(term.flags.contains(term_flags::TERM_INVALIDMS));
        // The flag stays while there is no Ms, and goes with a good one.
        term.apply_overrides(&[]);
        assert!(term.flags.contains(term_flags::TERM_INVALIDMS));
        term.apply_overrides(&["Ms=x%p1%s"]);
        assert!(term.has(TTYC_MS));
        assert!(!term.flags.contains(term_flags::TERM_INVALIDMS));
    }

    #[test]
    fn a_terminal_needs_clear_and_cup() {
        let Err(cause) = Term::create(&input(&[b"cup=x"])) else {
            panic!("created without clear");
        };
        assert_eq!(cause, "terminal does not support clear");
        let Err(cause) = Term::create(&input(&[b"clear=x"])) else {
            panic!("created without cup");
        };
        assert_eq!(cause, "terminal does not support cup");
        // An override can supply them, and take them away.
        let mut with = input(&[b"cup=x"]);
        with.overrides = &["clear=y"];
        assert!(Term::create(&with).is_ok());
        let mut without = input(CAPS);
        without.overrides = &["clear@"];
        assert!(Term::create(&without).is_err());
    }

    #[test]
    fn a_terminal_like_a_vt100_gets_its_features() {
        // clear starts with CSI.
        let (term, feat) = created(&input(CAPS));
        assert!(term.flags.contains(term_flags::TERM_VT100LIKE));
        assert_eq!(feat.names(), "bpaste,focus,title");
        assert_eq!(term.features(), feat);
        assert_eq!(term.string(TTYC_ENBP), b"\x1b[?2004h");

        // Neither that nor XT.
        let (term, feat) = created(&input(&[b"clear=\x0c", b"cup=x"]));
        assert!(!term.flags.contains(term_flags::TERM_VT100LIKE));
        assert!(feat.is_empty());
        assert!(!term.has(TTYC_ENBP));

        let (term, _) = created(&input(&[b"clear=\x0c", b"cup=x", b"XT=1"]));
        assert!(term.flags.contains(term_flags::TERM_VT100LIKE));
    }

    #[test]
    fn features_come_from_everywhere() {
        let mut with = input(CAPS);
        with.features = {
            let mut f = Features::empty();
            f.add("sync", b",");
            f
        };
        with.feature_lists = &["usstyle:overline", "nothing:margins"];
        with.colorterm = Some(b"TrueColor");
        let (term, feat) = created(&with);
        // A name that is no feature ends its list, not the others.
        assert_eq!(feat.names(), "bpaste,focus,overline,RGB,sync,title,usstyle");
        assert!(term.has(TTYC_SYNC));
        assert!(term.has(TTYC_SMOL));
        assert!(term.has(TTYC_SETRGBF));
        assert!(term.flags.contains(term_flags::TERM_RGBCOLOURS));
        assert!(term.flags.contains(term_flags::TERM_256COLOURS));
        assert!(!term.has(TTYC_CMG));

        let mut with = input(CAPS);
        with.colorterm = Some(b"xterm-256color");
        assert_eq!(created(&with).1.names(), "256,bpaste,focus,title");
        with.colorterm = Some(b"24bit");
        assert_eq!(created(&with).1.names(), "bpaste,focus,RGB,title");
        with.colorterm = Some(b"yes");
        assert_eq!(created(&with).1.names(), "bpaste,focus,title");
    }

    #[test]
    fn the_tc_flag_adds_rgb() {
        let mut with = input(CAPS);
        with.overrides = &["Tc"];
        let (term, feat) = created(&with);
        assert_eq!(feat.names(), "bpaste,focus,RGB,title");
        assert!(term.flags.contains(term_flags::TERM_RGBCOLOURS));
        // Not when the terminal has both capabilities itself.
        with.overrides = &["Tc:setrgbf=F:setrgbb=B"];
        let (term, feat) = created(&with);
        assert_eq!(feat.names(), "bpaste,focus,title");
        assert_eq!(term.string(TTYC_SETRGBF), b"F");
    }

    #[test]
    fn overrides_win_over_features() {
        // The feature adds Ss, the override takes it away again after.
        let mut with = input(CAPS);
        with.feature_lists = &["cstyle"];
        with.overrides = &["Ss@:Se=mine"];
        let (term, _) = created(&with);
        assert!(!term.has(TTYC_SS));
        assert_eq!(term.string(TTYC_SE), b"mine");
    }

    #[test]
    fn strings_expand_with_parameters() {
        let mut with = input(CAPS);
        with.overrides = &["csr=\\E[%i%p1%d;%p2%dr:Cs=\\E]12;%p1%s\\a:Ms=\\E]52;%p1%s;%p2%s\\a:cuf=\\E[%p1%dC:setrgbf=%p1%d/%p2%d/%p3%d"];
        let (term, _) = created(&with);
        assert_eq!(term.string_ii(TTYC_CUP, 2, 9), b"\x1b[3;10H");
        assert_eq!(term.string_ii(TTYC_CSR, 0, 23), b"\x1b[1;24r");
        assert_eq!(term.string_i(TTYC_CUF, 7), b"\x1b[7C");
        assert_eq!(term.string_iii(TTYC_SETRGBF, 1, 2, 3), b"1/2/3");
        assert_eq!(term.string_s(TTYC_CS, b"red"), b"\x1b]12;red\x07");
        assert_eq!(term.string_ss(TTYC_MS, b"c", b"dGV4dA=="), b"\x1b]52;c;dGV4dA==\x07");
        // A capability the terminal lacks expands to nothing.
        assert_eq!(term.string_i(TTYC_CUB, 3), b"");
    }

    #[test]
    fn a_capability_is_described_in_one_line() {
        let (term, _) = created(&input(CAPS));
        let line = |code: tty_code_code| term.describe_index(code as usize);
        assert_eq!(
            line(TTYC_CLEAR),
            format!("{:4}: clear: (string) \\033[H\\033[J", TTYC_CLEAR as usize)
        );
        assert_eq!(
            line(TTYC_COLORS),
            format!("{:4}: colors: (number) 8", TTYC_COLORS as usize)
        );
        assert_eq!(line(TTYC_AM), format!("{:4}: am: (flag) true", TTYC_AM as usize));
        assert_eq!(line(TTYC_BCE), format!("{:4}: bce: (flag) false", TTYC_BCE as usize));
        assert_eq!(line(TTYC_XT), format!("{:4}: XT: [missing]", TTYC_XT as usize));
        // A string shows at most 127 bytes of its printed form.
        let mut with = input(CAPS);
        let long = format!("bel={}", "\\E[1m".repeat(40));
        let lists = [long.as_str()];
        with.overrides = &lists;
        let (term, _) = created(&with);
        let line = term.describe_index(TTYC_BEL as usize);
        let shown = line.split("(string) ").nth(1).unwrap_or("");
        assert_eq!(shown, "\\033[1m".repeat(18));
    }

    #[test]
    fn every_capability_has_a_name_and_a_kind() {
        for (i, ent) in CODES.iter().enumerate() {
            assert!(ent.kind != CodeKind::None, "nothing at place {i}");
            assert!(!ent.name.is_empty(), "no name at place {i}");
        }
        // A name is in the table once.
        let mut names: Vec<&str> = CODES.iter().map(|ent| ent.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), NCODES);
    }
}
