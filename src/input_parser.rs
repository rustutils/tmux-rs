//! The input parser: the bytes a pane's program writes, turned into
//! changes of a screen. It is input.c's state machine (after Paul
//! Williams' description at <https://vt100.net/emu/dec_ansi_parser>, see
//! input.rs for tmux's changes to it) as a safe object.
//!
//! [`InputParser`] owns the parser state: where it is in the state
//! table, the intermediate, parameter and string buffers, the cell it
//! writes with and the saved one, the UTF-8 character being decoded. It
//! never sees the pane. [`InputParser::parse`] takes the bytes, a
//! [`ScreenWriter`] for everything the screen does, an [`InputConfig`]
//! with what the parser knows about its owner for free, and an
//! [`InputHost`] for what a handler asks while it runs: an option, the
//! time, the palette.
//!
//! What a handler cannot do itself goes out as an [`InputEffect`]: an
//! answer for the program, a bell, a new title, a rename, the clipboard.
//! `parse` stops after the byte whose handler left an effect and returns
//! how many bytes it took. The caller carries the effects out and calls
//! `parse` again with the rest, so each effect happens exactly where C
//! tmux does it, and the code that carries them out never runs while the
//! writer holds the screen.
//!
//! The handlers are in three files: this one has the state table, the
//! parse loop, printed characters and the C0 controls, `csi.rs` the
//! escape and control sequences, `strings.rs` the DCS, OSC and APC
//! strings and the rename sequence.

#![forbid(unsafe_code)]

mod csi;
mod requests;
mod strings;
#[cfg(test)]
mod tests;

use tmux_utf8::{Utf8Data, Utf8State};

use crate::screen_writer::{ScreenWriter, WriterSink};
use crate::{GRID_DEFAULT_CELL, GridAttr, GridCell, mode_flag};

pub use requests::{Released, RequestKind};


/// The cell the parser writes with and the character sets
/// (`input_cell` in input.c).
#[derive(Copy, Clone)]
pub struct InputCell {
    /// Style and character of the next cell.
    pub cell: GridCell,
    /// Which set is shifted in: 0 for G0, 1 for G1.
    pub set: i32,
    /// 1 when G0 is the line drawing set.
    pub g0set: i32,
    /// 1 when G1 is the line drawing set.
    pub g1set: i32,
}

impl InputCell {
    /// The default cell with the ASCII sets.
    pub fn new() -> Self {
        Self {
            cell: GRID_DEFAULT_CELL,
            set: 0,
            g0set: 0,
            g1set: 0,
        }
    }
}

impl Default for InputCell {
    fn default() -> Self {
        Self::new()
    }
}

/// How a string (OSC) ended. An answer ends the same way.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum InputEnd {
    /// With ST (ESC and a backslash).
    #[default]
    St,
    /// With BEL.
    Bel,
}

impl InputEnd {
    /// The bytes of the terminator.
    pub fn bytes(self) -> &'static [u8] {
        match self {
            InputEnd::St => b"\x1b\\",
            InputEnd::Bel => b"\x07",
        }
    }
}

/// What the parser knows about its screen's owner without asking. The
/// caller fills it before a parse.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct InputConfig {
    /// Whether the screen is a pane's (not a popup's or a mode's).
    pub has_pane: bool,
    /// The size of a cell of the pane's window in pixels, width then
    /// height. None without a pane.
    pub pixels: Option<(u32, u32)>,
}

/// An option a handler reads through [`InputHost::option`]. Options are
/// asked for when a sequence needs one, not before every parse: a pane
/// is parsed thousands of times a second and most input needs none.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum InputOption {
    /// extended-keys: 0 off, 1 on, 2 always.
    ExtendedKeys,
    /// allow-passthrough of the pane, or of new windows without a pane:
    /// 0 off, 1 on, 2 all.
    AllowPassthrough,
    /// allow-set-title of the pane.
    AllowSetTitle,
    /// allow-rename of the pane.
    AllowRename,
    /// set-clipboard: 0 off, 1 external, 2 on.
    SetClipboard,
    /// get-clipboard: 0 off, 1 the newest buffer, 2 ask the terminal, 3
    /// ask the terminal and make a buffer.
    GetClipboard,
    /// cursor-style of the pane, or of new windows without a pane: a
    /// DECSCUSR number from 0 to 6.
    CursorStyle,
    /// input-buffer-size: how large a string may grow.
    BufferSize,
}

/// What a handler cannot do itself. The caller carries each out before
/// it parses on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InputEffect {
    /// An answer for the pane's program.
    Reply(Vec<u8>),
    /// BEL: the pane-bell event and the window's bell alert.
    Bell,
    /// The screen has this new title: the pane-title-changed event, and
    /// borders and status lines are drawn again.
    TitleChanged(Vec<u8>),
    /// The path or the progress bar changed: borders and status lines
    /// are drawn again.
    Redraw,
    /// The rename sequence with this name, which is valid UTF-8. An
    /// empty name gives the window back to automatic-rename.
    Rename(Vec<u8>),
    /// OSC 52 with data: the terminals' clipboard `clip` and a new
    /// paste buffer.
    SetClipboard {
        /// Which clipboards, from "cpqs01234567".
        clip: Vec<u8>,
        /// The decoded data.
        data: Vec<u8>,
    },
    /// OSC 52 asked for the clipboard and the get-clipboard option
    /// says to answer with the newest paste buffer.
    ClipboardQuery {
        /// How the answer ends.
        end: InputEnd,
        /// The clipboard asked for, a letter from "cpqs01234567", or 0
        /// when none was named.
        clip: u8,
    },
    /// The parser put a request for the outside terminal in its queue.
    /// The caller sends it to a terminal, or calls
    /// [`InputParser::cancel_request`] when there is none to ask.
    Request {
        /// The request's number.
        id: u64,
        /// What is asked for.
        kind: RequestKind,
        /// The palette entry.
        idx: i32,
    },
    /// OSC 10 or 11 asked for the default foreground (`fg`) or
    /// background colour. The answer is [`osc_colour_reply`] of 10 or 11.
    DefaultColourQuery {
        /// Foreground or background.
        fg: bool,
        /// How the answer ends.
        end: InputEnd,
    },
    /// OSC 8 with a URI. The caller stores the link in the screen's
    /// hyperlinks and passes its number to [`InputParser::set_link`].
    Hyperlink {
        /// The URI.
        uri: Vec<u8>,
        /// The id parameter.
        id: Option<Vec<u8>>,
    },
    /// A DCS string that starts with q, which may be a sixel image, to
    /// be drawn at the cursor with background `bg`.
    Sixel {
        /// The string, from the q.
        data: Vec<u8>,
        /// The second parameter, which says how the background is drawn.
        p2: u32,
        /// The background colour.
        bg: u32,
    },
    /// Synchronized output was turned on (the mode is already set): the
    /// pane's timer that ends it after a second starts.
    SyncStart,
    /// The program turned theme updates on or off (mode 2031) or asked
    /// for the theme (DSR 996). Only for a pane.
    Theme(ThemeRequest),
    /// A pane's shell told where it is (OSC 133).
    Shell(ShellMark),
}

/// What a shell tells with OSC 133, as far as the pane keeps it. The
/// line marks are set by the parser itself.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ShellMark {
    /// A prompt is shown (A or N): the pane-shell-prompt event.
    Prompt,
    /// A command's output starts (C): the pane-command-started event.
    CommandStarted,
    /// A command ended with this exit status (D): the
    /// pane-command-finished event.
    CommandFinished(i32),
}

/// What a program wants to know about the theme, dark or light.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ThemeRequest {
    /// Updates from now on: the theme of this moment counts as told.
    Updates,
    /// No more updates.
    NoUpdates,
    /// The theme now, as `CSI ? 997 ; 1 n` (dark) or `2 n` (light).
    /// Nothing when it is not known.
    Report,
}

/// What the parser asks its owner while it parses: the options a
/// sequence needs, the time, and the colours the program set. The
/// palette is not part of the screen, and the code that draws reads it
/// too, so the parser reaches it through its owner.
pub trait InputHost {
    /// The value of an option.
    fn option(&mut self, option: InputOption) -> i64;
    /// The time in milliseconds, for requests to an outside terminal.
    fn now(&mut self) -> u64;
    /// The colour of palette entry `n`, -1 when it is not set.
    fn palette_get(&mut self, n: i32) -> i32;
    /// Sets palette entry `n` (-1 to forget it). Returns whether the
    /// palette changed.
    fn palette_set(&mut self, n: i32, c: i32) -> bool;
    /// Forgets every colour the program set.
    fn palette_clear(&mut self);
    /// Sets the default foreground (`fg`) or background colour, 8 for
    /// the terminal's own. Returns false when there is no palette.
    fn set_default_colour(&mut self, fg: bool, c: i32) -> bool;
    /// Parses an X11 colour (rgb:ff/00/00, #ff0000, a name), -1 when it
    /// is none.
    fn parse_colour(&mut self, s: &[u8]) -> i32;
}

/// A state of the parser.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum State {
    Ground,
    EscEnter,
    EscIntermediate,
    CsiEnter,
    CsiParameter,
    CsiIntermediate,
    CsiIgnore,
    DcsEnter,
    DcsParameter,
    DcsIntermediate,
    DcsHandler,
    DcsEscape,
    DcsIgnore,
    OscString,
    ApcString,
    RenameString,
    ConsumeSt,
}

/// What a transition does with its byte.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Action {
    /// Nothing.
    None,
    /// Print it (only in the ground state, and in runs).
    Print,
    /// A C0 control.
    C0,
    /// Collect an intermediate byte.
    Intermediate,
    /// Collect a parameter byte.
    Parameter,
    /// Collect a byte of a string.
    Input,
    /// The last byte of an escape sequence.
    EscDispatch,
    /// The last byte of a control sequence.
    CsiDispatch,
    /// The end of a DCS string.
    DcsDispatch,
    /// BEL ends an OSC string.
    EndBel,
    /// A byte of a UTF-8 character.
    TopBitSet,
}

/// What happens for the bytes `first` to `last` in a state.
struct Transition {
    first: u8,
    last: u8,
    action: Action,
    next: Option<State>,
}

const fn t(first: u8, last: u8, action: Action, next: Option<State>) -> Transition {
    Transition {
        first,
        last,
        action,
        next,
    }
}

/// A transition table. With `anywhere` it starts with the transitions
/// every state but the DCS handler has: CAN and SUB go to ground, ESC
/// starts a sequence.
macro_rules! table {
    (anywhere, $($e:expr),* $(,)?) => {
        &[
            t(0x18, 0x18, Action::C0, Some(State::Ground)),
            t(0x1a, 0x1a, Action::C0, Some(State::Ground)),
            t(0x1b, 0x1b, Action::None, Some(State::EscEnter)),
            $($e),*
        ]
    };
    ($($e:expr),* $(,)?) => {
        &[$($e),*]
    };
}

use Action as A;
use State as St;

const GROUND: &[Transition] = table![
    anywhere,
    t(0x00, 0x17, A::C0, None),
    t(0x19, 0x19, A::C0, None),
    t(0x1c, 0x1f, A::C0, None),
    t(0x20, 0x7e, A::Print, None),
    t(0x7f, 0x7f, A::None, None),
    t(0x80, 0xff, A::TopBitSet, None),
];
const ESC_ENTER: &[Transition] = table![
    anywhere,
    t(0x00, 0x17, A::C0, None),
    t(0x19, 0x19, A::C0, None),
    t(0x1c, 0x1f, A::C0, None),
    t(0x20, 0x2f, A::Intermediate, Some(St::EscIntermediate)),
    t(0x30, 0x4f, A::EscDispatch, Some(St::Ground)),
    t(0x50, 0x50, A::None, Some(St::DcsEnter)),
    t(0x51, 0x57, A::EscDispatch, Some(St::Ground)),
    t(0x58, 0x58, A::None, Some(St::ConsumeSt)),
    t(0x59, 0x59, A::EscDispatch, Some(St::Ground)),
    t(0x5a, 0x5a, A::EscDispatch, Some(St::Ground)),
    t(0x5b, 0x5b, A::None, Some(St::CsiEnter)),
    t(0x5c, 0x5c, A::EscDispatch, Some(St::Ground)),
    t(0x5d, 0x5d, A::None, Some(St::OscString)),
    t(0x5e, 0x5e, A::None, Some(St::ConsumeSt)),
    t(0x5f, 0x5f, A::None, Some(St::ApcString)),
    t(0x60, 0x6a, A::EscDispatch, Some(St::Ground)),
    t(0x6b, 0x6b, A::None, Some(St::RenameString)),
    t(0x6c, 0x7e, A::EscDispatch, Some(St::Ground)),
    t(0x7f, 0xff, A::None, None),
];
const ESC_INTERMEDIATE: &[Transition] = table![
    anywhere,
    t(0x00, 0x17, A::C0, None),
    t(0x19, 0x19, A::C0, None),
    t(0x1c, 0x1f, A::C0, None),
    t(0x20, 0x2f, A::Intermediate, None),
    t(0x30, 0x7e, A::EscDispatch, Some(St::Ground)),
    t(0x7f, 0xff, A::None, None),
];
const CSI_ENTER: &[Transition] = table![
    anywhere,
    t(0x00, 0x17, A::C0, None),
    t(0x19, 0x19, A::C0, None),
    t(0x1c, 0x1f, A::C0, None),
    t(0x20, 0x2f, A::Intermediate, Some(St::CsiIntermediate)),
    t(0x30, 0x39, A::Parameter, Some(St::CsiParameter)),
    t(0x3a, 0x3a, A::Parameter, Some(St::CsiParameter)),
    t(0x3b, 0x3b, A::Parameter, Some(St::CsiParameter)),
    t(0x3c, 0x3f, A::Intermediate, Some(St::CsiParameter)),
    t(0x40, 0x7e, A::CsiDispatch, Some(St::Ground)),
    t(0x7f, 0xff, A::None, None),
];
const CSI_PARAMETER: &[Transition] = table![
    anywhere,
    t(0x00, 0x17, A::C0, None),
    t(0x19, 0x19, A::C0, None),
    t(0x1c, 0x1f, A::C0, None),
    t(0x20, 0x2f, A::Intermediate, Some(St::CsiIntermediate)),
    t(0x30, 0x39, A::Parameter, None),
    t(0x3a, 0x3a, A::Parameter, None),
    t(0x3b, 0x3b, A::Parameter, None),
    t(0x3c, 0x3f, A::None, Some(St::CsiIgnore)),
    t(0x40, 0x7e, A::CsiDispatch, Some(St::Ground)),
    t(0x7f, 0xff, A::None, None),
];
const CSI_INTERMEDIATE: &[Transition] = table![
    anywhere,
    t(0x00, 0x17, A::C0, None),
    t(0x19, 0x19, A::C0, None),
    t(0x1c, 0x1f, A::C0, None),
    t(0x20, 0x2f, A::Intermediate, None),
    t(0x30, 0x3f, A::None, Some(St::CsiIgnore)),
    t(0x40, 0x7e, A::CsiDispatch, Some(St::Ground)),
    t(0x7f, 0xff, A::None, None),
];
const CSI_IGNORE: &[Transition] = table![
    anywhere,
    t(0x00, 0x17, A::C0, None),
    t(0x19, 0x19, A::C0, None),
    t(0x1c, 0x1f, A::C0, None),
    t(0x20, 0x3f, A::None, None),
    t(0x40, 0x7e, A::None, Some(St::Ground)),
    t(0x7f, 0xff, A::None, None),
];
const DCS_ENTER: &[Transition] = table![
    anywhere,
    t(0x00, 0x17, A::None, None),
    t(0x19, 0x19, A::None, None),
    t(0x1c, 0x1f, A::None, None),
    t(0x20, 0x2f, A::Intermediate, Some(St::DcsIntermediate)),
    t(0x30, 0x39, A::Parameter, Some(St::DcsParameter)),
    t(0x3a, 0x3a, A::None, Some(St::DcsIgnore)),
    t(0x3b, 0x3b, A::Parameter, Some(St::DcsParameter)),
    t(0x3c, 0x3f, A::Intermediate, Some(St::DcsParameter)),
    t(0x40, 0x7e, A::Input, Some(St::DcsHandler)),
    t(0x7f, 0xff, A::None, None),
];
const DCS_PARAMETER: &[Transition] = table![
    anywhere,
    t(0x00, 0x17, A::None, None),
    t(0x19, 0x19, A::None, None),
    t(0x1c, 0x1f, A::None, None),
    t(0x20, 0x2f, A::Intermediate, Some(St::DcsIntermediate)),
    t(0x30, 0x39, A::Parameter, None),
    t(0x3a, 0x3a, A::None, Some(St::DcsIgnore)),
    t(0x3b, 0x3b, A::Parameter, None),
    t(0x3c, 0x3f, A::None, Some(St::DcsIgnore)),
    t(0x40, 0x7e, A::Input, Some(St::DcsHandler)),
    t(0x7f, 0xff, A::None, None),
];
const DCS_INTERMEDIATE: &[Transition] = table![
    anywhere,
    t(0x00, 0x17, A::None, None),
    t(0x19, 0x19, A::None, None),
    t(0x1c, 0x1f, A::None, None),
    t(0x20, 0x2f, A::Intermediate, None),
    t(0x30, 0x3f, A::None, Some(St::DcsIgnore)),
    t(0x40, 0x7e, A::Input, Some(St::DcsHandler)),
    t(0x7f, 0xff, A::None, None),
];
// The DCS handler takes every byte, so that anything can be passed on
// to the terminals. Only ESC is special.
const DCS_HANDLER: &[Transition] = table![
    t(0x00, 0x1a, A::Input, None),
    t(0x1b, 0x1b, A::None, Some(St::DcsEscape)),
    t(0x1c, 0xff, A::Input, None),
];
const DCS_ESCAPE: &[Transition] = table![
    t(0x00, 0x5b, A::Input, Some(St::DcsHandler)),
    t(0x5c, 0x5c, A::DcsDispatch, Some(St::Ground)),
    t(0x5d, 0xff, A::Input, Some(St::DcsHandler)),
];
const DCS_IGNORE: &[Transition] = table![
    anywhere,
    t(0x00, 0x17, A::None, None),
    t(0x19, 0x19, A::None, None),
    t(0x1c, 0x1f, A::None, None),
    t(0x20, 0xff, A::None, None),
];
const OSC_STRING: &[Transition] = table![
    anywhere,
    t(0x00, 0x06, A::None, None),
    t(0x07, 0x07, A::EndBel, Some(St::Ground)),
    t(0x08, 0x17, A::None, None),
    t(0x19, 0x19, A::None, None),
    t(0x1c, 0x1f, A::None, None),
    t(0x20, 0xff, A::Input, None),
];
// APC, the rename sequence and the strings that are only skipped (SOS,
// PM) all collect up to ST.
const STRING: &[Transition] = table![
    anywhere,
    t(0x00, 0x17, A::None, None),
    t(0x19, 0x19, A::None, None),
    t(0x1c, 0x1f, A::None, None),
    t(0x20, 0xff, A::Input, None),
];
const CONSUME_ST: &[Transition] = table![
    anywhere,
    t(0x00, 0x17, A::None, None),
    t(0x19, 0x19, A::None, None),
    t(0x1c, 0x1f, A::None, None),
    t(0x20, 0xff, A::None, None),
];

impl State {
    /// The state's transitions. Every byte has one.
    fn transitions(self) -> &'static [Transition] {
        match self {
            State::Ground => GROUND,
            State::EscEnter => ESC_ENTER,
            State::EscIntermediate => ESC_INTERMEDIATE,
            State::CsiEnter => CSI_ENTER,
            State::CsiParameter => CSI_PARAMETER,
            State::CsiIntermediate => CSI_INTERMEDIATE,
            State::CsiIgnore => CSI_IGNORE,
            State::DcsEnter => DCS_ENTER,
            State::DcsParameter => DCS_PARAMETER,
            State::DcsIntermediate => DCS_INTERMEDIATE,
            State::DcsHandler => DCS_HANDLER,
            State::DcsEscape => DCS_ESCAPE,
            State::DcsIgnore => DCS_IGNORE,
            State::OscString => OSC_STRING,
            State::ApcString | State::RenameString => STRING,
            State::ConsumeSt => CONSUME_ST,
        }
    }

    /// The state's name in input.c, for the log.
    fn name(self) -> &'static str {
        match self {
            State::Ground => "ground",
            State::EscEnter => "esc_enter",
            State::EscIntermediate => "esc_intermediate",
            State::CsiEnter => "csi_enter",
            State::CsiParameter => "csi_parameter",
            State::CsiIntermediate => "csi_intermediate",
            State::CsiIgnore => "csi_ignore",
            State::DcsEnter => "dcs_enter",
            State::DcsParameter => "dcs_parameter",
            State::DcsIntermediate => "dcs_intermediate",
            State::DcsHandler => "dcs_handler",
            State::DcsEscape => "dcs_escape",
            State::DcsIgnore => "dcs_ignore",
            State::OscString => "osc_string",
            State::ApcString => "apc_string",
            State::RenameString => "rename_string",
            State::ConsumeSt => "consume_st",
        }
    }
}

/// One CSI or DCS parameter ([`InputParser::split`]).
///
/// A parameter may be empty (between two semicolons), a decimal number,
/// or text with colons, the sub-parameters of an SGR sequence such as
/// `38:2::255:128:0`, which the SGR handler reads.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Param {
    /// An empty parameter.
    Missing,
    /// A number from 0 to `i32::MAX`.
    Number(i32),
    /// Text with colons.
    String(Vec<u8>),
}

/// The default of the input-buffer-size option: a string (an OSC title,
/// a DCS image) is collected up to this size and thrown away when it
/// would grow larger.
pub const INPUT_BUF_DEFAULT_SIZE: usize = 1048576;
/// The size the string buffer starts with and goes back to in the
/// ground state.
const INPUT_BUF_START: usize = 32;
/// With this many parameters or more a sequence is ignored.
const PARAM_LIST_LIMIT: usize = 24;

/// The input parser of one screen (`input_ctx` in input.c).
pub struct InputParser {
    /// The cell the parser writes with.
    cell: InputCell,
    /// The cell, cursor and origin mode saved by DECSC.
    old_cell: InputCell,
    old_cx: u32,
    old_cy: u32,
    old_mode: mode_flag,

    /// The intermediate bytes of the sequence, three at most.
    interm: [u8; 3],
    interm_len: usize,
    /// The parameter bytes of the sequence, 63 at most.
    param: [u8; 63],
    param_len: usize,
    /// The string of an OSC, DCS, APC or rename sequence.
    input: Vec<u8>,
    /// The size C's buffer for the string would have: it doubles when
    /// full, and the string is thrown away when it would pass the limit.
    input_space: usize,
    /// The input-buffer-size option, read when a string starts.
    buffer_size: usize,
    /// How the string ended.
    input_end: InputEnd,
    /// The parameters split from `param`.
    params: Vec<Param>,

    /// The UTF-8 character being decoded.
    utf8data: Utf8Data,
    /// Whether a UTF-8 character is being decoded (1) or not (0).
    utf8started: i32,

    /// The byte being parsed.
    ch: u8,
    /// The last character printed, for REP.
    last: Utf8Data,
    /// Whether `last` may be repeated: nothing else came since.
    last_valid: bool,
    /// The sequence or string is too long or malformed and is ignored.
    discard: bool,

    state: State,
    /// The bytes since the ground state, for control clients that
    /// attach in the middle of a sequence and for capture-pane -P.
    since_ground: Vec<u8>,

    /// Requests to an outside terminal and the answers held back behind
    /// them, oldest first.
    requests: Vec<requests::Request>,
    next_request: u64,

    /// What the handlers left for the caller.
    effects: Vec<InputEffect>,
    /// What the timer that gives up on an unfinished string must do:
    /// start again (true) or stop (false). None when nothing changed.
    timer: Option<bool>,
}

impl Default for InputParser {
    fn default() -> Self {
        Self::new()
    }
}

impl InputParser {
    /// A parser in the ground state.
    pub fn new() -> Self {
        let empty = Utf8Data::new([0u8; 0], 0, 0, 0);
        Self {
            cell: InputCell::new(),
            old_cell: InputCell::new(),
            old_cx: 0,
            old_cy: 0,
            old_mode: mode_flag::empty(),
            interm: [0; 3],
            interm_len: 0,
            param: [0; 63],
            param_len: 0,
            input: Vec::with_capacity(INPUT_BUF_START),
            input_space: INPUT_BUF_START,
            buffer_size: INPUT_BUF_DEFAULT_SIZE,
            input_end: InputEnd::St,
            params: Vec::new(),
            utf8data: empty,
            utf8started: 0,
            ch: 0,
            last: empty,
            last_valid: false,
            discard: false,
            state: State::Ground,
            since_ground: Vec::new(),
            requests: Vec::new(),
            next_request: 1,
            effects: Vec::new(),
            timer: None,
        }
    }

    /// Back to the ground state with the default cell, as when the
    /// timer gives up on a string or the pane is reset (`input_reset`).
    /// The caller resets the screen if it wants to.
    pub fn reset(&mut self) {
        self.reset_cell();
        self.clear();
        self.state = State::Ground;
        self.last_valid = false;
        self.discard = false;
    }

    /// The bytes received since the parser was last in the ground
    /// state (`input_pending`).
    pub fn pending(&self) -> &[u8] {
        &self.since_ground
    }

    /// What the handlers left for the caller, in order. `parse` returns
    /// as soon as there is one.
    pub fn take_effects(&mut self) -> Vec<InputEffect> {
        std::mem::take(&mut self.effects)
    }

    /// What the caller's timer must do after a parse: `Some(true)` to
    /// start it again, `Some(false)` to stop it. After five seconds
    /// inside a string the caller calls [`InputParser::reset`].
    pub fn take_timer(&mut self) -> Option<bool> {
        self.timer.take()
    }

    /// Sets the hyperlink of the cells that follow, the caller's answer
    /// to [`InputEffect::Hyperlink`].
    pub fn set_link(&mut self, link: u32) {
        self.cell.cell.link = link;
    }

    /// The name of the state, for the log.
    pub fn state_name(&self) -> &'static str {
        self.state.name()
    }

    /// Parses `bytes` onto the writer's screen. Returns how many bytes
    /// it took: all of them, or fewer when a handler left effects
    /// ([`InputParser::take_effects`]). The caller carries those out and
    /// parses the rest.
    pub fn parse<S: WriterSink, H: InputHost>(
        &mut self,
        cfg: &InputConfig,
        bytes: &[u8],
        w: &mut ScreenWriter<'_, S>,
        host: &mut H,
    ) -> usize {
        let len = bytes.len();
        let mut off = 0;
        // The transition of the byte before, which the next byte often
        // takes too.
        let mut cached: Option<(State, &'static Transition)> = None;

        while off < len {
            let ch = bytes[off];
            self.ch = ch;
            off += 1;

            let tr = match cached {
                Some((state, tr)) if state == self.state && ch >= tr.first && ch <= tr.last => tr,
                _ => self
                    .state
                    .transitions()
                    .iter()
                    .find(|tr| ch >= tr.first && ch <= tr.last)
                    .expect("a transition for every byte"),
            };
            cached = Some((self.state, tr));

            // A run of printable ASCII is printed in one go. Only the
            // ground state prints, and it saves no input.
            if tr.action == Action::Print {
                let start = off - 1;
                let mut end = off;
                while end < len && (0x20..=0x7e).contains(&bytes[end]) {
                    end += 1;
                }
                self.last = print_run(&mut self.cell, &mut self.utf8started, &bytes[start..end], w);
                self.last_valid = true;
                self.ch = bytes[end - 1];
                off = end;
                continue;
            }

            // Any state except print stops the current collection. This
            // is an optimization to avoid checking if the attributes
            // have changed for every character. It will stop
            // unnecessarily for sequences that don't make a terminal
            // change, but they should be the minority.
            w.collect_end();

            self.act(tr.action, cfg, w, host);
            if let Some(next) = tr.next {
                self.set_state(next, cfg, w, host);
            }

            // If not in ground state, save input.
            if self.state != State::Ground {
                self.since_ground.push(ch);
            }

            if !self.effects.is_empty() {
                break;
            }
        }
        off
    }

    /// Carries out a transition's action for the byte in `ch`.
    fn act<S: WriterSink, H: InputHost>(
        &mut self,
        action: Action,
        cfg: &InputConfig,
        w: &mut ScreenWriter<'_, S>,
        host: &mut H,
    ) {
        match action {
            Action::None | Action::Print => (),
            Action::C0 => {
                let effect = c0(&mut self.cell, &mut self.utf8started, self.ch, w);
                // Without a pane there is no window to ring.
                if let Some(effect) = effect
                    && cfg.has_pane
                {
                    self.effects.push(effect);
                }
                self.last_valid = false;
            }
            Action::Intermediate => self.intermediate(),
            Action::Parameter => self.parameter(),
            Action::Input => self.input(),
            Action::EscDispatch => self.esc_dispatch(w, host),
            Action::CsiDispatch => self.csi_dispatch(cfg, w, host),
            Action::DcsDispatch => self.dcs_dispatch(cfg, w, host),
            Action::EndBel => {
                log_debug!("input_end_bel");
                self.input_end = InputEnd::Bel;
            }
            Action::TopBitSet => {
                self.last_valid = false;
                let printed = top_bit_set(
                    &mut self.cell,
                    &mut self.utf8data,
                    &mut self.utf8started,
                    self.ch,
                    w,
                );
                if let Some(last) = printed {
                    self.last = last;
                    self.last_valid = true;
                }
            }
        }
    }

    /// Changes state: the old state's exit handler, then the new
    /// state's enter handler.
    fn set_state<S: WriterSink, H: InputHost>(
        &mut self,
        next: State,
        cfg: &InputConfig,
        w: &mut ScreenWriter<'_, S>,
        host: &mut H,
    ) {
        match self.state {
            State::OscString => self.exit_osc(cfg, w, host),
            State::ApcString => self.exit_apc(cfg, w, host),
            State::RenameString => self.exit_rename(cfg, host),
            _ => (),
        }

        self.state = next;

        match next {
            State::Ground => self.ground(),
            State::EscEnter | State::CsiEnter => self.clear(),
            State::DcsEnter
            | State::OscString
            | State::ApcString
            | State::RenameString
            | State::ConsumeSt => {
                log_debug!("input_enter_{}", next.name());
                self.clear();
                self.buffer_size = host.option(InputOption::BufferSize) as usize;
                self.timer = Some(true);
                self.last_valid = false;
            }
            _ => (),
        }
    }

    /// Resets the cell and the saved cell and cursor.
    fn reset_cell(&mut self) {
        self.cell = InputCell::new();
        self.old_cell = self.cell;
        self.old_cx = 0;
        self.old_cy = 0;
    }

    /// Saves the cell, the cursor and origin mode (DECSC).
    fn save_state<S: WriterSink>(&mut self, w: &ScreenWriter<'_, S>) {
        let s = w.screen();
        self.old_cell = self.cell;
        self.old_cx = s.cx;
        self.old_cy = s.cy;
        self.old_mode = s.mode;
    }

    /// Restores what DECSC saved (DECRC).
    fn restore_state<S: WriterSink>(&mut self, w: &mut ScreenWriter<'_, S>) {
        self.cell = self.old_cell;
        if self.old_mode.intersects(mode_flag::MODE_ORIGIN) {
            w.mode_set(mode_flag::MODE_ORIGIN);
        } else {
            w.mode_clear(mode_flag::MODE_ORIGIN);
        }
        w.cursor_move(Some(self.old_cx), Some(self.old_cy), false);
    }

    /// Clears what a sequence collected, at its start.
    fn clear(&mut self) {
        self.timer = Some(false);
        self.interm_len = 0;
        self.param_len = 0;
        self.input.clear();
        self.input_end = InputEnd::St;
        self.discard = false;
    }

    /// Entering the ground state: nothing is pending any more.
    fn ground(&mut self) {
        self.timer = Some(false);
        self.since_ground.clear();
        if self.input_space > INPUT_BUF_START {
            self.input_space = INPUT_BUF_START;
            self.input.shrink_to(INPUT_BUF_START);
        }
    }

    /// The intermediate bytes collected.
    fn interm(&self) -> &[u8] {
        &self.interm[..self.interm_len]
    }

    /// Collects an intermediate byte. A fourth one makes the sequence
    /// ignored.
    fn intermediate(&mut self) {
        if self.interm_len == self.interm.len() {
            self.discard = true;
        } else {
            self.interm[self.interm_len] = self.ch;
            self.interm_len += 1;
        }
    }

    /// Collects a parameter byte. A 64th one makes the sequence ignored.
    fn parameter(&mut self) {
        if self.param_len == self.param.len() {
            self.discard = true;
        } else {
            self.param[self.param_len] = self.ch;
            self.param_len += 1;
        }
    }

    /// Collects a byte of a string. C keeps the string and a NUL in a
    /// buffer that doubles when it is full, and ignores the string once
    /// the buffer would be larger than the input-buffer-size option. The
    /// sizes are kept the same here, so the same strings are ignored.
    fn input(&mut self) {
        if self.discard {
            return;
        }
        let mut available = self.input_space;
        while self.input.len() + 1 >= available {
            available *= 2;
            if available > self.buffer_size {
                self.discard = true;
                return;
            }
        }
        self.input_space = available;
        self.input.push(self.ch);
    }

    /// Splits the parameter bytes at each semicolon into `params`.
    /// Returns false when a parameter is not a number that fits, or
    /// when there are 24 or more: the sequence is ignored then.
    fn split(&mut self) -> bool {
        self.params.clear();
        if self.param_len == 0 {
            return true;
        }

        for part in self.param[..self.param_len].split(|&b| b == b';') {
            let param = if part.is_empty() {
                Param::Missing
            } else if part.contains(&b':') {
                Param::String(part.to_vec())
            } else {
                match number(part) {
                    Some(n) => Param::Number(n),
                    None => return false,
                }
            };
            self.params.push(param);
            // C gives up when its array of 24 is full, so 23 is the most.
            if self.params.len() == PARAM_LIST_LIMIT {
                return false;
            }
        }

        for (i, param) in self.params.iter().enumerate() {
            match param {
                Param::Missing => log_debug!("parameter {i}: missing"),
                Param::String(s) => {
                    log_debug!("parameter {i}: string {}", String::from_utf8_lossy(s));
                }
                Param::Number(n) => log_debug!("parameter {i}: number {n}"),
            }
        }
        true
    }

    /// The number of parameter `index` (`input_get`): `default` when it
    /// is missing, -1 when it is text with colons, otherwise the number,
    /// at least `min`.
    fn get(&self, index: u32, min: i32, default: i32) -> i32 {
        match self.params.get(index as usize) {
            None | Some(Param::Missing) => default,
            Some(Param::String(_)) => -1,
            Some(Param::Number(n)) => (*n).max(min),
        }
    }

    /// Leaves an answer for the pane's program, behind the requests
    /// that are waiting.
    fn reply<H: InputHost>(&mut self, host: &mut H, reply: String) {
        self.reply_bytes(host, reply.into_bytes());
    }
}

/// A decimal number from 0 to `i32::MAX` made of digits only, as
/// strtonum reads it. None for anything else.
fn number(digits: &[u8]) -> Option<i32> {
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut n: i32 = 0;
    for &d in digits {
        n = n.checked_mul(10)?.checked_add(i32::from(d - b'0'))?;
    }
    Some(n)
}

/// The answer to a colour query: OSC `n` with colour `c`, ended as the
/// query was. For a palette entry (OSC 4) `idx` is its number. None when
/// `c` is no colour.
pub fn osc_colour_reply(n: u32, idx: i32, c: i32, end: InputEnd) -> Option<Vec<u8>> {
    if c == -1 {
        return None;
    }
    let c = crate::colour::colour_force_rgb(c);
    if c == -1 {
        return None;
    }
    let (r, g, b) = crate::colour_split_rgb(c);
    let colour = format!("rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}");
    let mut reply = if n == 4 {
        format!("\x1b]{n};{idx};{colour}").into_bytes()
    } else {
        format!("\x1b]{n};{colour}").into_bytes()
    };
    reply.extend_from_slice(end.bytes());
    Some(reply)
}

/// Ends an unfinished UTF-8 character. Like most terminals and tmux 3.8,
/// the bytes show as U+FFFD instead of being dropped.
#[inline]
pub fn stop_utf8<S: WriterSink>(cell: &mut InputCell, started: &mut i32, w: &mut ScreenWriter<'_, S>) {
    if *started != 0 {
        cell.cell.data = Utf8Data::new(*b"\xef\xbf\xbd", 3, 3, 1);
        let gc = cell.cell;
        w.collect_add(&gc);
    }
    *started = 0;
}

/// Prints an ASCII character in the current character set. Returns the
/// character for REP.
#[inline]
pub fn print<S: WriterSink>(
    cell: &mut InputCell,
    started: &mut i32,
    ch: u8,
    w: &mut ScreenWriter<'_, S>,
) -> Utf8Data {
    stop_utf8(cell, started, w); // can't be valid UTF-8

    let set = if cell.set == 0 { cell.g0set } else { cell.g1set };
    if set == 1 {
        cell.cell.attr |= GridAttr::GRID_ATTR_CHARSET;
    } else {
        cell.cell.attr &= !GridAttr::GRID_ATTR_CHARSET;
    }

    cell.cell.data = Utf8Data::single(ch);
    let gc = cell.cell;
    w.collect_add(&gc);
    let last = cell.cell.data;

    cell.cell.attr &= !GridAttr::GRID_ATTR_CHARSET;
    last
}

/// Prints a run of ASCII characters, each as [`print`] does. Returns the
/// last one for REP. The run must not be empty.
///
/// This loop is where a pane's output spends its time, and it must stay
/// a function of its own: inlined into the large `parse` it ran about
/// 15% slower (measured in run 23), with fewer instructions.
#[inline(never)]
pub fn print_run<S: WriterSink>(
    cell: &mut InputCell,
    started: &mut i32,
    run: &[u8],
    w: &mut ScreenWriter<'_, S>,
) -> Utf8Data {
    debug_assert!(!run.is_empty());
    let mut last = cell.cell.data;
    for &ch in run {
        last = print(cell, started, ch, w);
    }
    last
}

/// A byte with the top bit set: starts or continues a UTF-8 character,
/// and prints it when complete. Returns the character when printed.
pub fn top_bit_set<S: WriterSink>(
    cell: &mut InputCell,
    ud: &mut Utf8Data,
    started: &mut i32,
    ch: u8,
    w: &mut ScreenWriter<'_, S>,
) -> Option<Utf8Data> {
    if *started == 0 {
        *started = 1;
        if ud.open(ch) != Utf8State::More {
            stop_utf8(cell, started, w);
        }
        return None;
    }

    match ud.append(ch) {
        Utf8State::More => return None,
        Utf8State::Error => {
            stop_utf8(cell, started, w);
            return None;
        }
        Utf8State::Done => (),
    }
    *started = 0;

    cell.cell.data = *ud;
    let gc = cell.cell;
    w.collect_add(&gc);
    Some(cell.cell.data)
}

/// A C0 control character.
pub fn c0<S: WriterSink>(
    cell: &mut InputCell,
    started: &mut i32,
    ch: u8,
    w: &mut ScreenWriter<'_, S>,
) -> Option<InputEffect> {
    stop_utf8(cell, started, w); // can't be valid UTF-8

    log_debug!("input_c0_dispatch: '{}'", ch as char);

    match ch {
        0o00 => {}                                  // NUL
        0o07 => return Some(InputEffect::Bell),     // BEL
        0o10 => w.backspace(),                      // BS
        0o11 => w.tab(),                            // HT
        0o12..=0o14 => {
            // LF, VT, FF
            w.linefeed(false, cell.cell.bg.raw() as u32);
            if w.mode(mode_flag::MODE_CRLF) {
                w.carriage_return();
            }
        }
        0o15 => w.carriage_return(), // CR
        0o16 => cell.set = 1,        // SO
        0o17 => cell.set = 0,        // SI
        _ => log_debug!("input_c0_dispatch: unknown '{ch}'"),
    }
    None
}
