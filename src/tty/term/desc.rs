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

use crate::compat::{VisFlags, strnvis_bytes, strtonum_, strunvis_bytes};
use crate::tty::features;
use crate::tty::features::Features;
use crate::tty::term::{TermFlags, TtyCodeCode};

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

    tmp[TtyCodeCode::Acsc as usize] = CodeEntry::new(CodeKind::String, "acsc");
    tmp[TtyCodeCode::Am as usize] = CodeEntry::new(CodeKind::Flag, "am");
    tmp[TtyCodeCode::Ax as usize] = CodeEntry::new(CodeKind::Flag, "AX");
    tmp[TtyCodeCode::Bce as usize] = CodeEntry::new(CodeKind::Flag, "bce");
    tmp[TtyCodeCode::Bel as usize] = CodeEntry::new(CodeKind::String, "bel");
    tmp[TtyCodeCode::Bidi as usize] = CodeEntry::new(CodeKind::String, "Bidi");
    tmp[TtyCodeCode::Blink as usize] = CodeEntry::new(CodeKind::String, "blink");
    tmp[TtyCodeCode::Bold as usize] = CodeEntry::new(CodeKind::String, "bold");
    tmp[TtyCodeCode::Civis as usize] = CodeEntry::new(CodeKind::String, "civis");
    tmp[TtyCodeCode::Clear as usize] = CodeEntry::new(CodeKind::String, "clear");
    tmp[TtyCodeCode::Clmg as usize] = CodeEntry::new(CodeKind::String, "Clmg");
    tmp[TtyCodeCode::Cmg as usize] = CodeEntry::new(CodeKind::String, "Cmg");
    tmp[TtyCodeCode::Cnorm as usize] = CodeEntry::new(CodeKind::String, "cnorm");
    tmp[TtyCodeCode::Colors as usize] = CodeEntry::new(CodeKind::Number, "colors");
    tmp[TtyCodeCode::Cr as usize] = CodeEntry::new(CodeKind::String, "Cr");
    tmp[TtyCodeCode::Csr as usize] = CodeEntry::new(CodeKind::String, "csr");
    tmp[TtyCodeCode::Cs as usize] = CodeEntry::new(CodeKind::String, "Cs");
    tmp[TtyCodeCode::Cub1 as usize] = CodeEntry::new(CodeKind::String, "cub1");
    tmp[TtyCodeCode::Cub as usize] = CodeEntry::new(CodeKind::String, "cub");
    tmp[TtyCodeCode::Cud1 as usize] = CodeEntry::new(CodeKind::String, "cud1");
    tmp[TtyCodeCode::Cud as usize] = CodeEntry::new(CodeKind::String, "cud");
    tmp[TtyCodeCode::Cuf1 as usize] = CodeEntry::new(CodeKind::String, "cuf1");
    tmp[TtyCodeCode::Cuf as usize] = CodeEntry::new(CodeKind::String, "cuf");
    tmp[TtyCodeCode::Cup as usize] = CodeEntry::new(CodeKind::String, "cup");
    tmp[TtyCodeCode::Cuu1 as usize] = CodeEntry::new(CodeKind::String, "cuu1");
    tmp[TtyCodeCode::Cuu as usize] = CodeEntry::new(CodeKind::String, "cuu");
    tmp[TtyCodeCode::Cvvis as usize] = CodeEntry::new(CodeKind::String, "cvvis");
    tmp[TtyCodeCode::Dch1 as usize] = CodeEntry::new(CodeKind::String, "dch1");
    tmp[TtyCodeCode::Dch as usize] = CodeEntry::new(CodeKind::String, "dch");
    tmp[TtyCodeCode::Dim as usize] = CodeEntry::new(CodeKind::String, "dim");
    tmp[TtyCodeCode::Dl1 as usize] = CodeEntry::new(CodeKind::String, "dl1");
    tmp[TtyCodeCode::Dl as usize] = CodeEntry::new(CodeKind::String, "dl");
    tmp[TtyCodeCode::Dseks as usize] = CodeEntry::new(CodeKind::String, "Dseks");
    tmp[TtyCodeCode::Dsesc as usize] = CodeEntry::new(CodeKind::String, "Dsesc");
    tmp[TtyCodeCode::Dsfcs as usize] = CodeEntry::new(CodeKind::String, "Dsfcs");
    tmp[TtyCodeCode::Dsbp as usize] = CodeEntry::new(CodeKind::String, "Dsbp");
    tmp[TtyCodeCode::Dsmg as usize] = CodeEntry::new(CodeKind::String, "Dsmg");
    tmp[TtyCodeCode::E3 as usize] = CodeEntry::new(CodeKind::String, "E3");
    tmp[TtyCodeCode::Ech as usize] = CodeEntry::new(CodeKind::String, "ech");
    tmp[TtyCodeCode::Ed as usize] = CodeEntry::new(CodeKind::String, "ed");
    tmp[TtyCodeCode::El1 as usize] = CodeEntry::new(CodeKind::String, "el1");
    tmp[TtyCodeCode::El as usize] = CodeEntry::new(CodeKind::String, "el");
    tmp[TtyCodeCode::Enacs as usize] = CodeEntry::new(CodeKind::String, "enacs");
    tmp[TtyCodeCode::Enbp as usize] = CodeEntry::new(CodeKind::String, "Enbp");
    tmp[TtyCodeCode::Eneks as usize] = CodeEntry::new(CodeKind::String, "Eneks");
    tmp[TtyCodeCode::Enesc as usize] = CodeEntry::new(CodeKind::String, "Enesc");
    tmp[TtyCodeCode::Enfcs as usize] = CodeEntry::new(CodeKind::String, "Enfcs");
    tmp[TtyCodeCode::Enmg as usize] = CodeEntry::new(CodeKind::String, "Enmg");
    tmp[TtyCodeCode::Fsl as usize] = CodeEntry::new(CodeKind::String, "fsl");
    tmp[TtyCodeCode::Hls as usize] = CodeEntry::new(CodeKind::String, "Hls");
    tmp[TtyCodeCode::Home as usize] = CodeEntry::new(CodeKind::String, "home");
    tmp[TtyCodeCode::Hpa as usize] = CodeEntry::new(CodeKind::String, "hpa");
    tmp[TtyCodeCode::Ich1 as usize] = CodeEntry::new(CodeKind::String, "ich1");
    tmp[TtyCodeCode::Ich as usize] = CodeEntry::new(CodeKind::String, "ich");
    tmp[TtyCodeCode::Il1 as usize] = CodeEntry::new(CodeKind::String, "il1");
    tmp[TtyCodeCode::Il as usize] = CodeEntry::new(CodeKind::String, "il");
    tmp[TtyCodeCode::Ind as usize] = CodeEntry::new(CodeKind::String, "ind");
    tmp[TtyCodeCode::Indn as usize] = CodeEntry::new(CodeKind::String, "indn");
    tmp[TtyCodeCode::Invis as usize] = CodeEntry::new(CodeKind::String, "invis");
    tmp[TtyCodeCode::Kcbt as usize] = CodeEntry::new(CodeKind::String, "kcbt");
    tmp[TtyCodeCode::Kcub1 as usize] = CodeEntry::new(CodeKind::String, "kcub1");
    tmp[TtyCodeCode::Kcud1 as usize] = CodeEntry::new(CodeKind::String, "kcud1");
    tmp[TtyCodeCode::Kcuf1 as usize] = CodeEntry::new(CodeKind::String, "kcuf1");
    tmp[TtyCodeCode::Kcuu1 as usize] = CodeEntry::new(CodeKind::String, "kcuu1");
    tmp[TtyCodeCode::Kdc2 as usize] = CodeEntry::new(CodeKind::String, "kDC");
    tmp[TtyCodeCode::Kdc3 as usize] = CodeEntry::new(CodeKind::String, "kDC3");
    tmp[TtyCodeCode::Kdc4 as usize] = CodeEntry::new(CodeKind::String, "kDC4");
    tmp[TtyCodeCode::Kdc5 as usize] = CodeEntry::new(CodeKind::String, "kDC5");
    tmp[TtyCodeCode::Kdc6 as usize] = CodeEntry::new(CodeKind::String, "kDC6");
    tmp[TtyCodeCode::Kdc7 as usize] = CodeEntry::new(CodeKind::String, "kDC7");
    tmp[TtyCodeCode::Kdch1 as usize] = CodeEntry::new(CodeKind::String, "kdch1");
    tmp[TtyCodeCode::Kdn2 as usize] = CodeEntry::new(CodeKind::String, "kDN");
    tmp[TtyCodeCode::Kdn3 as usize] = CodeEntry::new(CodeKind::String, "kDN3");
    tmp[TtyCodeCode::Kdn4 as usize] = CodeEntry::new(CodeKind::String, "kDN4");
    tmp[TtyCodeCode::Kdn5 as usize] = CodeEntry::new(CodeKind::String, "kDN5");
    tmp[TtyCodeCode::Kdn6 as usize] = CodeEntry::new(CodeKind::String, "kDN6");
    tmp[TtyCodeCode::Kdn7 as usize] = CodeEntry::new(CodeKind::String, "kDN7");
    tmp[TtyCodeCode::Kend2 as usize] = CodeEntry::new(CodeKind::String, "kEND");
    tmp[TtyCodeCode::Kend3 as usize] = CodeEntry::new(CodeKind::String, "kEND3");
    tmp[TtyCodeCode::Kend4 as usize] = CodeEntry::new(CodeKind::String, "kEND4");
    tmp[TtyCodeCode::Kend5 as usize] = CodeEntry::new(CodeKind::String, "kEND5");
    tmp[TtyCodeCode::Kend6 as usize] = CodeEntry::new(CodeKind::String, "kEND6");
    tmp[TtyCodeCode::Kend7 as usize] = CodeEntry::new(CodeKind::String, "kEND7");
    tmp[TtyCodeCode::Kend as usize] = CodeEntry::new(CodeKind::String, "kend");
    tmp[TtyCodeCode::Kf10 as usize] = CodeEntry::new(CodeKind::String, "kf10");
    tmp[TtyCodeCode::Kf11 as usize] = CodeEntry::new(CodeKind::String, "kf11");
    tmp[TtyCodeCode::Kf12 as usize] = CodeEntry::new(CodeKind::String, "kf12");
    tmp[TtyCodeCode::Kf13 as usize] = CodeEntry::new(CodeKind::String, "kf13");
    tmp[TtyCodeCode::Kf14 as usize] = CodeEntry::new(CodeKind::String, "kf14");
    tmp[TtyCodeCode::Kf15 as usize] = CodeEntry::new(CodeKind::String, "kf15");
    tmp[TtyCodeCode::Kf16 as usize] = CodeEntry::new(CodeKind::String, "kf16");
    tmp[TtyCodeCode::Kf17 as usize] = CodeEntry::new(CodeKind::String, "kf17");
    tmp[TtyCodeCode::Kf18 as usize] = CodeEntry::new(CodeKind::String, "kf18");
    tmp[TtyCodeCode::Kf19 as usize] = CodeEntry::new(CodeKind::String, "kf19");
    tmp[TtyCodeCode::Kf1 as usize] = CodeEntry::new(CodeKind::String, "kf1");
    tmp[TtyCodeCode::Kf20 as usize] = CodeEntry::new(CodeKind::String, "kf20");
    tmp[TtyCodeCode::Kf21 as usize] = CodeEntry::new(CodeKind::String, "kf21");
    tmp[TtyCodeCode::Kf22 as usize] = CodeEntry::new(CodeKind::String, "kf22");
    tmp[TtyCodeCode::Kf23 as usize] = CodeEntry::new(CodeKind::String, "kf23");
    tmp[TtyCodeCode::Kf24 as usize] = CodeEntry::new(CodeKind::String, "kf24");
    tmp[TtyCodeCode::Kf25 as usize] = CodeEntry::new(CodeKind::String, "kf25");
    tmp[TtyCodeCode::Kf26 as usize] = CodeEntry::new(CodeKind::String, "kf26");
    tmp[TtyCodeCode::Kf27 as usize] = CodeEntry::new(CodeKind::String, "kf27");
    tmp[TtyCodeCode::Kf28 as usize] = CodeEntry::new(CodeKind::String, "kf28");
    tmp[TtyCodeCode::Kf29 as usize] = CodeEntry::new(CodeKind::String, "kf29");
    tmp[TtyCodeCode::Kf2 as usize] = CodeEntry::new(CodeKind::String, "kf2");
    tmp[TtyCodeCode::Kf30 as usize] = CodeEntry::new(CodeKind::String, "kf30");
    tmp[TtyCodeCode::Kf31 as usize] = CodeEntry::new(CodeKind::String, "kf31");
    tmp[TtyCodeCode::Kf32 as usize] = CodeEntry::new(CodeKind::String, "kf32");
    tmp[TtyCodeCode::Kf33 as usize] = CodeEntry::new(CodeKind::String, "kf33");
    tmp[TtyCodeCode::Kf34 as usize] = CodeEntry::new(CodeKind::String, "kf34");
    tmp[TtyCodeCode::Kf35 as usize] = CodeEntry::new(CodeKind::String, "kf35");
    tmp[TtyCodeCode::Kf36 as usize] = CodeEntry::new(CodeKind::String, "kf36");
    tmp[TtyCodeCode::Kf37 as usize] = CodeEntry::new(CodeKind::String, "kf37");
    tmp[TtyCodeCode::Kf38 as usize] = CodeEntry::new(CodeKind::String, "kf38");
    tmp[TtyCodeCode::Kf39 as usize] = CodeEntry::new(CodeKind::String, "kf39");
    tmp[TtyCodeCode::Kf3 as usize] = CodeEntry::new(CodeKind::String, "kf3");
    tmp[TtyCodeCode::Kf40 as usize] = CodeEntry::new(CodeKind::String, "kf40");
    tmp[TtyCodeCode::Kf41 as usize] = CodeEntry::new(CodeKind::String, "kf41");
    tmp[TtyCodeCode::Kf42 as usize] = CodeEntry::new(CodeKind::String, "kf42");
    tmp[TtyCodeCode::Kf43 as usize] = CodeEntry::new(CodeKind::String, "kf43");
    tmp[TtyCodeCode::Kf44 as usize] = CodeEntry::new(CodeKind::String, "kf44");
    tmp[TtyCodeCode::Kf45 as usize] = CodeEntry::new(CodeKind::String, "kf45");
    tmp[TtyCodeCode::Kf46 as usize] = CodeEntry::new(CodeKind::String, "kf46");
    tmp[TtyCodeCode::Kf47 as usize] = CodeEntry::new(CodeKind::String, "kf47");
    tmp[TtyCodeCode::Kf48 as usize] = CodeEntry::new(CodeKind::String, "kf48");
    tmp[TtyCodeCode::Kf49 as usize] = CodeEntry::new(CodeKind::String, "kf49");
    tmp[TtyCodeCode::Kf4 as usize] = CodeEntry::new(CodeKind::String, "kf4");
    tmp[TtyCodeCode::Kf50 as usize] = CodeEntry::new(CodeKind::String, "kf50");
    tmp[TtyCodeCode::Kf51 as usize] = CodeEntry::new(CodeKind::String, "kf51");
    tmp[TtyCodeCode::Kf52 as usize] = CodeEntry::new(CodeKind::String, "kf52");
    tmp[TtyCodeCode::Kf53 as usize] = CodeEntry::new(CodeKind::String, "kf53");
    tmp[TtyCodeCode::Kf54 as usize] = CodeEntry::new(CodeKind::String, "kf54");
    tmp[TtyCodeCode::Kf55 as usize] = CodeEntry::new(CodeKind::String, "kf55");
    tmp[TtyCodeCode::Kf56 as usize] = CodeEntry::new(CodeKind::String, "kf56");
    tmp[TtyCodeCode::Kf57 as usize] = CodeEntry::new(CodeKind::String, "kf57");
    tmp[TtyCodeCode::Kf58 as usize] = CodeEntry::new(CodeKind::String, "kf58");
    tmp[TtyCodeCode::Kf59 as usize] = CodeEntry::new(CodeKind::String, "kf59");
    tmp[TtyCodeCode::Kf5 as usize] = CodeEntry::new(CodeKind::String, "kf5");
    tmp[TtyCodeCode::Kf60 as usize] = CodeEntry::new(CodeKind::String, "kf60");
    tmp[TtyCodeCode::Kf61 as usize] = CodeEntry::new(CodeKind::String, "kf61");
    tmp[TtyCodeCode::Kf62 as usize] = CodeEntry::new(CodeKind::String, "kf62");
    tmp[TtyCodeCode::Kf63 as usize] = CodeEntry::new(CodeKind::String, "kf63");
    tmp[TtyCodeCode::Kf6 as usize] = CodeEntry::new(CodeKind::String, "kf6");
    tmp[TtyCodeCode::Kf7 as usize] = CodeEntry::new(CodeKind::String, "kf7");
    tmp[TtyCodeCode::Kf8 as usize] = CodeEntry::new(CodeKind::String, "kf8");
    tmp[TtyCodeCode::Kf9 as usize] = CodeEntry::new(CodeKind::String, "kf9");
    tmp[TtyCodeCode::Khom2 as usize] = CodeEntry::new(CodeKind::String, "kHOM");
    tmp[TtyCodeCode::Khom3 as usize] = CodeEntry::new(CodeKind::String, "kHOM3");
    tmp[TtyCodeCode::Khom4 as usize] = CodeEntry::new(CodeKind::String, "kHOM4");
    tmp[TtyCodeCode::Khom5 as usize] = CodeEntry::new(CodeKind::String, "kHOM5");
    tmp[TtyCodeCode::Khom6 as usize] = CodeEntry::new(CodeKind::String, "kHOM6");
    tmp[TtyCodeCode::Khom7 as usize] = CodeEntry::new(CodeKind::String, "kHOM7");
    tmp[TtyCodeCode::Khome as usize] = CodeEntry::new(CodeKind::String, "khome");
    tmp[TtyCodeCode::Kic2 as usize] = CodeEntry::new(CodeKind::String, "kIC");
    tmp[TtyCodeCode::Kic3 as usize] = CodeEntry::new(CodeKind::String, "kIC3");
    tmp[TtyCodeCode::Kic4 as usize] = CodeEntry::new(CodeKind::String, "kIC4");
    tmp[TtyCodeCode::Kic5 as usize] = CodeEntry::new(CodeKind::String, "kIC5");
    tmp[TtyCodeCode::Kic6 as usize] = CodeEntry::new(CodeKind::String, "kIC6");
    tmp[TtyCodeCode::Kic7 as usize] = CodeEntry::new(CodeKind::String, "kIC7");
    tmp[TtyCodeCode::Kich1 as usize] = CodeEntry::new(CodeKind::String, "kich1");
    tmp[TtyCodeCode::Kind as usize] = CodeEntry::new(CodeKind::String, "kind");
    tmp[TtyCodeCode::Klft2 as usize] = CodeEntry::new(CodeKind::String, "kLFT");
    tmp[TtyCodeCode::Klft3 as usize] = CodeEntry::new(CodeKind::String, "kLFT3");
    tmp[TtyCodeCode::Klft4 as usize] = CodeEntry::new(CodeKind::String, "kLFT4");
    tmp[TtyCodeCode::Klft5 as usize] = CodeEntry::new(CodeKind::String, "kLFT5");
    tmp[TtyCodeCode::Klft6 as usize] = CodeEntry::new(CodeKind::String, "kLFT6");
    tmp[TtyCodeCode::Klft7 as usize] = CodeEntry::new(CodeKind::String, "kLFT7");
    tmp[TtyCodeCode::Kmous as usize] = CodeEntry::new(CodeKind::String, "kmous");
    tmp[TtyCodeCode::Knp as usize] = CodeEntry::new(CodeKind::String, "knp");
    tmp[TtyCodeCode::Knxt2 as usize] = CodeEntry::new(CodeKind::String, "kNXT");
    tmp[TtyCodeCode::Knxt3 as usize] = CodeEntry::new(CodeKind::String, "kNXT3");
    tmp[TtyCodeCode::Knxt4 as usize] = CodeEntry::new(CodeKind::String, "kNXT4");
    tmp[TtyCodeCode::Knxt5 as usize] = CodeEntry::new(CodeKind::String, "kNXT5");
    tmp[TtyCodeCode::Knxt6 as usize] = CodeEntry::new(CodeKind::String, "kNXT6");
    tmp[TtyCodeCode::Knxt7 as usize] = CodeEntry::new(CodeKind::String, "kNXT7");
    tmp[TtyCodeCode::Kpp as usize] = CodeEntry::new(CodeKind::String, "kpp");
    tmp[TtyCodeCode::Kprv2 as usize] = CodeEntry::new(CodeKind::String, "kPRV");
    tmp[TtyCodeCode::Kprv3 as usize] = CodeEntry::new(CodeKind::String, "kPRV3");
    tmp[TtyCodeCode::Kprv4 as usize] = CodeEntry::new(CodeKind::String, "kPRV4");
    tmp[TtyCodeCode::Kprv5 as usize] = CodeEntry::new(CodeKind::String, "kPRV5");
    tmp[TtyCodeCode::Kprv6 as usize] = CodeEntry::new(CodeKind::String, "kPRV6");
    tmp[TtyCodeCode::Kprv7 as usize] = CodeEntry::new(CodeKind::String, "kPRV7");
    tmp[TtyCodeCode::Krit2 as usize] = CodeEntry::new(CodeKind::String, "kRIT");
    tmp[TtyCodeCode::Krit3 as usize] = CodeEntry::new(CodeKind::String, "kRIT3");
    tmp[TtyCodeCode::Krit4 as usize] = CodeEntry::new(CodeKind::String, "kRIT4");
    tmp[TtyCodeCode::Krit5 as usize] = CodeEntry::new(CodeKind::String, "kRIT5");
    tmp[TtyCodeCode::Krit6 as usize] = CodeEntry::new(CodeKind::String, "kRIT6");
    tmp[TtyCodeCode::Krit7 as usize] = CodeEntry::new(CodeKind::String, "kRIT7");
    tmp[TtyCodeCode::Kri as usize] = CodeEntry::new(CodeKind::String, "kri");
    tmp[TtyCodeCode::Kup2 as usize] = CodeEntry::new(CodeKind::String, "kUP");
    tmp[TtyCodeCode::Kup3 as usize] = CodeEntry::new(CodeKind::String, "kUP3");
    tmp[TtyCodeCode::Kup4 as usize] = CodeEntry::new(CodeKind::String, "kUP4");
    tmp[TtyCodeCode::Kup5 as usize] = CodeEntry::new(CodeKind::String, "kUP5");
    tmp[TtyCodeCode::Kup6 as usize] = CodeEntry::new(CodeKind::String, "kUP6");
    tmp[TtyCodeCode::Kup7 as usize] = CodeEntry::new(CodeKind::String, "kUP7");
    tmp[TtyCodeCode::Ms as usize] = CodeEntry::new(CodeKind::String, "Ms");
    tmp[TtyCodeCode::Nobr as usize] = CodeEntry::new(CodeKind::String, "Nobr");
    tmp[TtyCodeCode::Ol as usize] = CodeEntry::new(CodeKind::String, "ol");
    tmp[TtyCodeCode::Op as usize] = CodeEntry::new(CodeKind::String, "op");
    tmp[TtyCodeCode::Rect as usize] = CodeEntry::new(CodeKind::String, "Rect");
    tmp[TtyCodeCode::Rev as usize] = CodeEntry::new(CodeKind::String, "rev");
    tmp[TtyCodeCode::Rgb as usize] = CodeEntry::new(CodeKind::Flag, "RGB");
    tmp[TtyCodeCode::Rin as usize] = CodeEntry::new(CodeKind::String, "rin");
    tmp[TtyCodeCode::Ri as usize] = CodeEntry::new(CodeKind::String, "ri");
    tmp[TtyCodeCode::Rmacs as usize] = CodeEntry::new(CodeKind::String, "rmacs");
    tmp[TtyCodeCode::Rmcup as usize] = CodeEntry::new(CodeKind::String, "rmcup");
    tmp[TtyCodeCode::Rmkx as usize] = CodeEntry::new(CodeKind::String, "rmkx");
    tmp[TtyCodeCode::Setab as usize] = CodeEntry::new(CodeKind::String, "setab");
    tmp[TtyCodeCode::Setaf as usize] = CodeEntry::new(CodeKind::String, "setaf");
    tmp[TtyCodeCode::Setal as usize] = CodeEntry::new(CodeKind::String, "setal");
    tmp[TtyCodeCode::Setrgbb as usize] = CodeEntry::new(CodeKind::String, "setrgbb");
    tmp[TtyCodeCode::Setrgbf as usize] = CodeEntry::new(CodeKind::String, "setrgbf");
    tmp[TtyCodeCode::Setulc as usize] = CodeEntry::new(CodeKind::String, "Setulc");
    tmp[TtyCodeCode::Setulc1 as usize] = CodeEntry::new(CodeKind::String, "Setulc1");
    tmp[TtyCodeCode::Se as usize] = CodeEntry::new(CodeKind::String, "Se");
    tmp[TtyCodeCode::Sxl as usize] = CodeEntry::new(CodeKind::Flag, "Sxl");
    tmp[TtyCodeCode::Sgr0 as usize] = CodeEntry::new(CodeKind::String, "sgr0");
    tmp[TtyCodeCode::Sitm as usize] = CodeEntry::new(CodeKind::String, "sitm");
    tmp[TtyCodeCode::Smacs as usize] = CodeEntry::new(CodeKind::String, "smacs");
    tmp[TtyCodeCode::Smcup as usize] = CodeEntry::new(CodeKind::String, "smcup");
    tmp[TtyCodeCode::Smkx as usize] = CodeEntry::new(CodeKind::String, "smkx");
    tmp[TtyCodeCode::Smol as usize] = CodeEntry::new(CodeKind::String, "Smol");
    tmp[TtyCodeCode::Smso as usize] = CodeEntry::new(CodeKind::String, "smso");
    tmp[TtyCodeCode::Smulx as usize] = CodeEntry::new(CodeKind::String, "Smulx");
    tmp[TtyCodeCode::Smul as usize] = CodeEntry::new(CodeKind::String, "smul");
    tmp[TtyCodeCode::Smxx as usize] = CodeEntry::new(CodeKind::String, "smxx");
    tmp[TtyCodeCode::Spb as usize] = CodeEntry::new(CodeKind::String, "Spb");
    tmp[TtyCodeCode::Ss as usize] = CodeEntry::new(CodeKind::String, "Ss");
    tmp[TtyCodeCode::Swd as usize] = CodeEntry::new(CodeKind::String, "Swd");
    tmp[TtyCodeCode::Sync as usize] = CodeEntry::new(CodeKind::String, "Sync");
    tmp[TtyCodeCode::Tc as usize] = CodeEntry::new(CodeKind::Flag, "Tc");
    tmp[TtyCodeCode::Tsl as usize] = CodeEntry::new(CodeKind::String, "tsl");
    tmp[TtyCodeCode::U8 as usize] = CodeEntry::new(CodeKind::Number, "U8");
    tmp[TtyCodeCode::Vpa as usize] = CodeEntry::new(CodeKind::String, "vpa");
    tmp[TtyCodeCode::Xt as usize] = CodeEntry::new(CodeKind::Flag, "XT");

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
    pub flags: TermFlags,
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
            flags: TermFlags::empty(),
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
            features::parse(s, separators, &mut feat, Some(&mut disabled));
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
        if !term.has(TtyCodeCode::Clear) {
            return Err("terminal does not support clear".to_string());
        }
        if !term.has(TtyCodeCode::Cup) {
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
        if term.flag(TtyCodeCode::Xt)
            || term.string(TtyCodeCode::Clear).starts_with(b"\x1b[")
        {
            term.flags |= TermFlags::TERM_VT100LIKE;
            add("bpaste,focus,title", b",");
        }

        // Add RGB feature if terminal has RGB colours.
        if (term.flag(TtyCodeCode::Tc) || term.has(TtyCodeCode::Rgb))
            && (!term.has(TtyCodeCode::Setrgbf) || !term.has(TtyCodeCode::Setrgbb))
        {
            add("RGB", b",");
        }

        // Apply the features and overrides again.
        if features::apply(&mut term, feat.without(disabled)) {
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
        log_debug!("SIXEL flag is {}", (self.flags & TermFlags::TERM_SIXEL).bits());

        // Update the RGB flag if the terminal has RGB colours.
        self.flags.set(
            TermFlags::TERM_RGBCOLOURS,
            self.has(TtyCodeCode::Setrgbf) && self.has(TtyCodeCode::Setrgbb),
        );
        log_debug!("RGBCOLOURS flag is {}", (self.flags & TermFlags::TERM_RGBCOLOURS).bits());

        // Set or clear the DECSLRM flag if the terminal has the margin
        // capabilities.
        self.flags.set(
            TermFlags::TERM_DECSLRM,
            self.has(TtyCodeCode::Cmg) && self.has(TtyCodeCode::Clmg),
        );
        log_debug!("DECSLRM flag is {}", (self.flags & TermFlags::TERM_DECSLRM).bits());

        // Set or clear the DECFRA flag if the terminal has the rectangle
        // capability.
        self.flags
            .set(TermFlags::TERM_DECFRA, self.has(TtyCodeCode::Rect));
        log_debug!("DECFRA flag is {}", (self.flags & TermFlags::TERM_DECFRA).bits());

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
            .set(TermFlags::TERM_NOAM, !self.flag(TtyCodeCode::Am));
        log_debug!("NOAM flag is {}", (self.flags & TermFlags::TERM_NOAM).bits());

        // Generate ACS table. If none is present, use nearest ASCII.
        let mut acs = [0u8; 256];
        let set: &[u8] = if self.has(TtyCodeCode::Acsc) {
            self.string(TtyCodeCode::Acsc)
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
        if !matches!(self.codes[TtyCodeCode::Ms as usize], Code::String(_)) {
            return;
        }
        if !self.string_ss(TtyCodeCode::Ms, b"c", b"?").is_empty() {
            self.flags.remove(TermFlags::TERM_INVALIDMS);
            return;
        }

        log_debug!("removing invalid Ms capability");
        self.flags.insert(TermFlags::TERM_INVALIDMS);
        self.codes[TtyCodeCode::Ms as usize] = Code::None;
    }

    /// Whether the terminal has the capability (`tty_term_has`). A flag
    /// that is off counts.
    pub fn has(&self, code: TtyCodeCode) -> bool {
        !matches!(self.codes[code as usize], Code::None)
    }

    /// A string capability, empty when the terminal lacks it
    /// (`tty_term_string`).
    ///
    /// # Panics
    /// When the capability is a number or a flag.
    pub fn string(&self, code: TtyCodeCode) -> &[u8] {
        match &self.codes[code as usize] {
            Code::String(s) => s,
            Code::None => &[],
            _ => fatalx_!("not a string: {}", code as u32),
        }
    }

    /// Expands the string of `code` with `parameters`. An error in the
    /// string gives nothing, with a line in the log.
    fn expand(&self, code: TtyCodeCode, parameters: &[Parameter]) -> Vec<u8> {
        match self.expand.borrow_mut().expand(self.string(code), parameters) {
            Ok(buf) => buf,
            Err(err) => {
                log_debug!("could not expand {}: {err}", CODES[code as usize].name);
                vec![]
            }
        }
    }

    /// A string with one number (`tty_term_string_i`).
    pub fn string_i(&self, code: TtyCodeCode, a: i32) -> Vec<u8> {
        self.expand(code, &[Parameter::from(a)])
    }

    /// A string with two numbers (`tty_term_string_ii`).
    pub fn string_ii(&self, code: TtyCodeCode, a: i32, b: i32) -> Vec<u8> {
        self.expand(code, &[Parameter::from(a), Parameter::from(b)])
    }

    /// A string with three numbers (`tty_term_string_iii`).
    pub fn string_iii(&self, code: TtyCodeCode, a: i32, b: i32, c: i32) -> Vec<u8> {
        self.expand(
            code,
            &[Parameter::from(a), Parameter::from(b), Parameter::from(c)],
        )
    }

    /// A string with a string (`tty_term_string_s`).
    pub fn string_s(&self, code: TtyCodeCode, a: &[u8]) -> Vec<u8> {
        self.expand(code, &[Parameter::from(a)])
    }

    /// A string with two strings (`tty_term_string_ss`).
    pub fn string_ss(&self, code: TtyCodeCode, a: &[u8], b: &[u8]) -> Vec<u8> {
        self.expand(code, &[Parameter::from(a), Parameter::from(b)])
    }

    /// A number capability, 0 when the terminal lacks it
    /// (`tty_term_number`).
    ///
    /// # Panics
    /// When the capability is a string or a flag.
    pub fn number(&self, code: TtyCodeCode) -> i32 {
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
    pub fn flag(&self, code: TtyCodeCode) -> bool {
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
                    VisFlags::VIS_OCTAL | VisFlags::VIS_CSTYLE | VisFlags::VIS_TAB | VisFlags::VIS_NL,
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
        assert_eq!(term.string(TtyCodeCode::Clear), b"\x1b[H");
        assert_eq!(term.number(TtyCodeCode::Colors), 256);
        // A number that is none is no capability.
        assert!(!term.has(TtyCodeCode::U8));
        assert_eq!(term.number(TtyCodeCode::U8), 0);
        assert!(term.flag(TtyCodeCode::Am));
        // A flag that is off is there.
        assert!(term.has(TtyCodeCode::Bce));
        assert!(!term.flag(TtyCodeCode::Bce));
        // Without a value a string is empty and there.
        assert!(term.has(TtyCodeCode::Bel));
        assert_eq!(term.string(TtyCodeCode::Bel), b"");
        // What is missing reads as empty, 0 and off.
        assert!(!term.has(TtyCodeCode::Cup));
        assert_eq!(term.string(TtyCodeCode::Cup), b"");
        assert!(!term.flag(TtyCodeCode::Xt));
        assert!(term.has_name(b"clear"));
        assert!(!term.has_name(b"cup"));
        assert!(!term.has_name(b"nothing"));
        assert!(!term.has_name(b""));
    }

    #[test]
    fn apply_sets_and_removes() {
        let mut term = Term::from_caps(b"test", CAPS);
        term.apply(b"Ss=\\E[%p1%d q:colors=88:XT:bel@:nothing=1:Se", false, false);
        assert_eq!(term.string(TtyCodeCode::Ss), b"\x1b[%p1%d q");
        assert_eq!(term.number(TtyCodeCode::Colors), 88);
        assert!(term.flag(TtyCodeCode::Xt));
        assert!(!term.has(TtyCodeCode::Bel));
        // A string named without a value is empty.
        assert!(term.has(TtyCodeCode::Se));
        assert_eq!(term.string(TtyCodeCode::Se), b"");
        // A number that is none leaves the old one, a flag with any
        // value is on, and removing what is not there does nothing.
        term.apply(b"colors=many:am=0:kmous@", true, false);
        assert_eq!(term.number(TtyCodeCode::Colors), 88);
        assert!(term.flag(TtyCodeCode::Am));
        assert!(!term.has(TtyCodeCode::Kmous));
        // A doubled colon is a colon in the value.
        term.apply(b"bel=a::b", true, false);
        assert_eq!(term.string(TtyCodeCode::Bel), b"a:b");
    }

    #[test]
    fn overrides_work_out_the_flags() {
        let mut term = Term::from_caps(b"test", CAPS);
        term.apply_overrides(&[]);
        assert_eq!(term.flags, TermFlags::empty());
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
            TermFlags::TERM_RGBCOLOURS
                | TermFlags::TERM_DECSLRM
                | TermFlags::TERM_DECFRA
                | TermFlags::TERM_NOAM
        );
        assert_eq!(term.acs(b'q'), Some(b'Q'));
        assert_eq!(term.acs(b'x'), Some(b'X'));
        // A character without its pair at the end is left out.
        assert_eq!(term.acs(b'~'), None);
        assert_eq!(term.acs(b'j'), None);

        // The flags follow the capabilities both ways.
        term.apply_overrides(&["setrgbf@:Cmg@:Rect@:am"]);
        assert_eq!(term.flags, TermFlags::empty());
    }

    #[test]
    fn an_ms_that_writes_nothing_is_removed() {
        let mut term = Term::from_caps(b"test", CAPS);
        term.apply_overrides(&["Ms=\\E]52;%p1%s;%p2%s\\a"]);
        assert!(term.has(TtyCodeCode::Ms));
        assert!(!term.flags.contains(TermFlags::TERM_INVALIDMS));
        // Named without a value it is empty.
        term.apply_overrides(&["Ms"]);
        assert!(!term.has(TtyCodeCode::Ms));
        assert!(term.flags.contains(TermFlags::TERM_INVALIDMS));
        // The flag stays while there is no Ms, and goes with a good one.
        term.apply_overrides(&[]);
        assert!(term.flags.contains(TermFlags::TERM_INVALIDMS));
        term.apply_overrides(&["Ms=x%p1%s"]);
        assert!(term.has(TtyCodeCode::Ms));
        assert!(!term.flags.contains(TermFlags::TERM_INVALIDMS));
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
        assert!(term.flags.contains(TermFlags::TERM_VT100LIKE));
        assert_eq!(feat.names(), "bpaste,focus,title");
        assert_eq!(term.features(), feat);
        assert_eq!(term.string(TtyCodeCode::Enbp), b"\x1b[?2004h");

        // Neither that nor XT.
        let (term, feat) = created(&input(&[b"clear=\x0c", b"cup=x"]));
        assert!(!term.flags.contains(TermFlags::TERM_VT100LIKE));
        assert!(feat.is_empty());
        assert!(!term.has(TtyCodeCode::Enbp));

        let (term, _) = created(&input(&[b"clear=\x0c", b"cup=x", b"XT=1"]));
        assert!(term.flags.contains(TermFlags::TERM_VT100LIKE));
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
        assert!(term.has(TtyCodeCode::Sync));
        assert!(term.has(TtyCodeCode::Smol));
        assert!(term.has(TtyCodeCode::Setrgbf));
        assert!(term.flags.contains(TermFlags::TERM_RGBCOLOURS));
        assert!(term.flags.contains(TermFlags::TERM_256COLOURS));
        assert!(!term.has(TtyCodeCode::Cmg));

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
        assert!(term.flags.contains(TermFlags::TERM_RGBCOLOURS));
        // Not when the terminal has both capabilities itself.
        with.overrides = &["Tc:setrgbf=F:setrgbb=B"];
        let (term, feat) = created(&with);
        assert_eq!(feat.names(), "bpaste,focus,title");
        assert_eq!(term.string(TtyCodeCode::Setrgbf), b"F");
    }

    #[test]
    fn overrides_win_over_features() {
        // The feature adds Ss, the override takes it away again after.
        let mut with = input(CAPS);
        with.feature_lists = &["cstyle"];
        with.overrides = &["Ss@:Se=mine"];
        let (term, _) = created(&with);
        assert!(!term.has(TtyCodeCode::Ss));
        assert_eq!(term.string(TtyCodeCode::Se), b"mine");
    }

    #[test]
    fn strings_expand_with_parameters() {
        let mut with = input(CAPS);
        with.overrides = &["csr=\\E[%i%p1%d;%p2%dr:Cs=\\E]12;%p1%s\\a:Ms=\\E]52;%p1%s;%p2%s\\a:cuf=\\E[%p1%dC:setrgbf=%p1%d/%p2%d/%p3%d"];
        let (term, _) = created(&with);
        assert_eq!(term.string_ii(TtyCodeCode::Cup, 2, 9), b"\x1b[3;10H");
        assert_eq!(term.string_ii(TtyCodeCode::Csr, 0, 23), b"\x1b[1;24r");
        assert_eq!(term.string_i(TtyCodeCode::Cuf, 7), b"\x1b[7C");
        assert_eq!(term.string_iii(TtyCodeCode::Setrgbf, 1, 2, 3), b"1/2/3");
        assert_eq!(term.string_s(TtyCodeCode::Cs, b"red"), b"\x1b]12;red\x07");
        assert_eq!(term.string_ss(TtyCodeCode::Ms, b"c", b"dGV4dA=="), b"\x1b]52;c;dGV4dA==\x07");
        // A capability the terminal lacks expands to nothing.
        assert_eq!(term.string_i(TtyCodeCode::Cub, 3), b"");
    }

    #[test]
    fn a_capability_is_described_in_one_line() {
        let (term, _) = created(&input(CAPS));
        let line = |code: TtyCodeCode| term.describe_index(code as usize);
        assert_eq!(
            line(TtyCodeCode::Clear),
            format!("{:4}: clear: (string) \\033[H\\033[J", TtyCodeCode::Clear as usize)
        );
        assert_eq!(
            line(TtyCodeCode::Colors),
            format!("{:4}: colors: (number) 8", TtyCodeCode::Colors as usize)
        );
        assert_eq!(line(TtyCodeCode::Am), format!("{:4}: am: (flag) true", TtyCodeCode::Am as usize));
        assert_eq!(line(TtyCodeCode::Bce), format!("{:4}: bce: (flag) false", TtyCodeCode::Bce as usize));
        assert_eq!(line(TtyCodeCode::Xt), format!("{:4}: XT: [missing]", TtyCodeCode::Xt as usize));
        // A string shows at most 127 bytes of its printed form.
        let mut with = input(CAPS);
        let long = format!("bel={}", "\\E[1m".repeat(40));
        let lists = [long.as_str()];
        with.overrides = &lists;
        let (term, _) = created(&with);
        let line = term.describe_index(TtyCodeCode::Bel as usize);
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
