//! The commands of copy mode (`send-keys -X`).
//!
//! `TABLE` is window-copy.c's command table: each command's name, whether
//! a read-only client may run it, how many arguments it takes, when it
//! clears the search marks and which `CoreCommand` it is. The safe core
//! runs every command with `CopyMode::run_command` (motions, scrolls,
//! the selection's shape, the mark, the search, copying, refreshing).
//! begin-selection from the mouse starts a drag, which the adapter does
//! instead of asking the core.

#![forbid(unsafe_code)]

use std::ffi::CStr;

use super::state::{CopyHost, CopyLook, CopyMode, cursordrag, line_sel, selflag, window_copy};
use crate::screen_writer::WriterSink;
use crate::{Utf8Data, args_parse, modekey, screen};
use tmux_utf8::Utf8State;

/// What the adapter does once a command ran (C's
/// `window_copy_cmd_action`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    /// Nothing more: the command drew what it changed, or nothing can
    /// have changed.
    Nothing,
    /// The cursor moved or something as small changed: the first line is
    /// drawn again for the position indicator (3.8's
    /// `WINDOW_COPY_CMD_MOVE`).
    Move,
    /// Draw the whole screen again.
    Redraw,
    /// Leave the mode.
    Cancel,
}

/// When a command clears the search marks (C's
/// `window_copy_cmd_clear`). Commands whose names start with `search-`
/// never do.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum Clear {
    Always,
    Never,
    /// Only with emacs keys.
    EmacsOnly,
}

/// A command the safe core runs.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum CoreCommand {
    /// `append-selection`
    AppendSelection,
    /// `append-selection-and-cancel`
    AppendSelectionAndCancel,
    /// `copy-end-of-line`
    CopyEndOfLine,
    /// `copy-end-of-line-and-cancel`
    CopyEndOfLineAndCancel,
    /// `copy-pipe-end-of-line`
    CopyPipeEndOfLine,
    /// `copy-pipe-end-of-line-and-cancel`
    CopyPipeEndOfLineAndCancel,
    /// `copy-line`
    CopyLine,
    /// `copy-line-and-cancel`
    CopyLineAndCancel,
    /// `copy-pipe-line`
    CopyPipeLine,
    /// `copy-pipe-line-and-cancel`
    CopyPipeLineAndCancel,
    /// `copy-pipe-no-clear`
    CopyPipeNoClear,
    /// `copy-pipe`
    CopyPipe,
    /// `copy-pipe-and-cancel`
    CopyPipeAndCancel,
    /// `copy-selection-no-clear`
    CopySelectionNoClear,
    /// `copy-selection`
    CopySelection,
    /// `copy-selection-and-cancel`
    CopySelectionAndCancel,
    /// `pipe-no-clear`
    PipeNoClear,
    /// `pipe`
    Pipe,
    /// `pipe-and-cancel`
    PipeAndCancel,
    /// `back-to-indentation`
    BackToIndentation,
    /// `begin-selection` without the mouse (with it the adapter starts
    /// a drag)
    BeginSelection,
    /// `bottom-line`
    BottomLine,
    /// `cancel`
    Cancel,
    /// `clear-selection`
    ClearSelection,
    /// `cursor-down`
    CursorDown,
    /// `cursor-down-and-cancel`
    CursorDownAndCancel,
    /// `cursor-left`
    CursorLeft,
    /// `cursor-right`
    CursorRight,
    /// `cursor-up`
    CursorUp,
    /// `cursor-centre-vertical`
    CursorCentreVertical,
    /// `cursor-centre-horizontal`
    CursorCentreHorizontal,
    /// `end-of-line`
    EndOfLine,
    /// `goto-line`
    GotoLine,
    /// `halfpage-down`
    HalfpageDown,
    /// `halfpage-down-and-cancel`
    HalfpageDownAndCancel,
    /// `halfpage-up`
    HalfpageUp,
    /// `history-bottom`
    HistoryBottom,
    /// `history-top`
    HistoryTop,
    /// `jump-again`
    JumpAgain,
    /// `jump-backward`
    JumpBackward,
    /// `jump-forward`
    JumpForward,
    /// `jump-reverse`
    JumpReverse,
    /// `jump-to-backward`
    JumpToBackward,
    /// `jump-to-forward`
    JumpToForward,
    /// `jump-to-mark`
    JumpToMark,
    /// `line-numbers-on`
    LineNumbersOn,
    /// `line-numbers-off`
    LineNumbersOff,
    /// `line-numbers-toggle`
    LineNumbersToggle,
    /// `next-prompt`
    NextPrompt,
    /// `previous-prompt`
    PreviousPrompt,
    /// `middle-line`
    MiddleLine,
    /// `next-matching-bracket`
    NextMatchingBracket,
    /// `next-paragraph`
    NextParagraph,
    /// `next-space`
    NextSpace,
    /// `next-space-end`
    NextSpaceEnd,
    /// `next-word`
    NextWord,
    /// `next-word-end`
    NextWordEnd,
    /// `other-end`
    OtherEnd,
    /// `page-down`
    PageDown,
    /// `page-down-and-cancel`
    PageDownAndCancel,
    /// `page-up`
    PageUp,
    /// `previous-matching-bracket`
    PreviousMatchingBracket,
    /// `previous-paragraph`
    PreviousParagraph,
    /// `previous-space`
    PreviousSpace,
    /// `previous-word`
    PreviousWord,
    /// `rectangle-on`
    RectangleOn,
    /// `rectangle-off`
    RectangleOff,
    /// `rectangle-toggle`
    RectangleToggle,
    /// `scroll-bottom`
    ScrollBottom,
    /// `scroll-down`
    ScrollDown,
    /// `scroll-down-and-cancel`
    ScrollDownAndCancel,
    /// `scroll-middle`
    ScrollMiddle,
    /// `scroll-top`
    ScrollTop,
    /// `scroll-up`
    ScrollUp,
    /// `search-again`
    SearchAgain,
    /// `search-backward`
    SearchBackward,
    /// `search-backward-text`
    SearchBackwardText,
    /// `search-backward-incremental`
    SearchBackwardIncremental,
    /// `search-forward`
    SearchForward,
    /// `search-forward-text`
    SearchForwardText,
    /// `search-forward-incremental`
    SearchForwardIncremental,
    /// `search-reverse`
    SearchReverse,
    /// `select-line`
    SelectLine,
    /// `select-word`
    SelectWord,
    /// `set-mark`
    SetMark,
    /// `start-of-line`
    StartOfLine,
    /// `stop-selection`
    StopSelection,
    /// `toggle-position`
    TogglePosition,
    /// `top-line`
    TopLine,
    /// `recentre-top-bottom`
    RecentreTopBottom,
    /// `scroll-exit-on`
    ScrollExitOn,
    /// `scroll-exit-off`
    ScrollExitOff,
    /// `scroll-exit-toggle`
    ScrollExitToggle,
    /// `selection-mode`
    SelectionMode,
    /// `refresh-now`
    RefreshNow,
    /// `refresh-on`
    RefreshOn,
    /// `refresh-off`
    RefreshOff,
    /// `refresh-toggle`
    RefreshToggle,
}

/// One command of the table (C's `window_copy_cmd_table_entry`).
pub(crate) struct Entry {
    pub(crate) name: &'static str,
    /// A read-only client may run it: it moves, scrolls or leaves, and
    /// copies nothing (3.8's `WINDOW_COPY_CMD_FLAG_READONLY`).
    pub(crate) readonly: bool,
    /// The flags and how many arguments it takes (3.8 parses them as a
    /// command's: `send -X copy-pipe -P -- cmd`).
    pub(crate) args: args_parse,
    pub(crate) clear: Clear,
    pub(crate) command: CoreCommand,
}

const fn entry(
    name: &'static str,
    readonly: bool,
    args: args_parse,
    clear: Clear,
    command: CoreCommand,
) -> Entry {
    Entry { name, readonly, args, clear, command }
}

/// Every command, in window-copy.c's order.
pub(crate) static TABLE: [Entry; 98] = [
    entry("append-selection", false, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::AppendSelection),
    entry("append-selection-and-cancel", false, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::AppendSelectionAndCancel),
    entry("back-to-indentation", true, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::BackToIndentation),
    entry("begin-selection", false, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::BeginSelection),
    entry("bottom-line", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::BottomLine),
    entry("cancel", true, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::Cancel),
    entry("clear-selection", false, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::ClearSelection),
    entry("copy-end-of-line", false, args_parse::new("CP", 0, 1, None), Clear::Always, CoreCommand::CopyEndOfLine),
    entry("copy-end-of-line-and-cancel", false, args_parse::new("CP", 0, 1, None), Clear::Always, CoreCommand::CopyEndOfLineAndCancel),
    entry("copy-pipe-end-of-line", false, args_parse::new("CP", 0, 2, None), Clear::Always, CoreCommand::CopyPipeEndOfLine),
    entry("copy-pipe-end-of-line-and-cancel", false, args_parse::new("CP", 0, 2, None), Clear::Always, CoreCommand::CopyPipeEndOfLineAndCancel),
    entry("copy-line", false, args_parse::new("CP", 0, 1, None), Clear::Always, CoreCommand::CopyLine),
    entry("copy-line-and-cancel", false, args_parse::new("CP", 0, 1, None), Clear::Always, CoreCommand::CopyLineAndCancel),
    entry("copy-pipe-line", false, args_parse::new("CP", 0, 2, None), Clear::Always, CoreCommand::CopyPipeLine),
    entry("copy-pipe-line-and-cancel", false, args_parse::new("CP", 0, 2, None), Clear::Always, CoreCommand::CopyPipeLineAndCancel),
    entry("copy-pipe-no-clear", false, args_parse::new("CP", 0, 2, None), Clear::Never, CoreCommand::CopyPipeNoClear),
    entry("copy-pipe", false, args_parse::new("CP", 0, 2, None), Clear::Always, CoreCommand::CopyPipe),
    entry("copy-pipe-and-cancel", false, args_parse::new("CP", 0, 2, None), Clear::Always, CoreCommand::CopyPipeAndCancel),
    entry("copy-selection-no-clear", false, args_parse::new("CP", 0, 1, None), Clear::Never, CoreCommand::CopySelectionNoClear),
    entry("copy-selection", false, args_parse::new("CP", 0, 1, None), Clear::Always, CoreCommand::CopySelection),
    entry("copy-selection-and-cancel", false, args_parse::new("CP", 0, 1, None), Clear::Always, CoreCommand::CopySelectionAndCancel),
    entry("cursor-down", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::CursorDown),
    entry("cursor-down-and-cancel", true, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::CursorDownAndCancel),
    entry("cursor-left", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::CursorLeft),
    entry("cursor-right", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::CursorRight),
    entry("cursor-up", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::CursorUp),
    entry("cursor-centre-vertical", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::CursorCentreVertical),
    entry("cursor-centre-horizontal", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::CursorCentreHorizontal),
    entry("end-of-line", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::EndOfLine),
    entry("goto-line", true, args_parse::new("", 1, 1, None), Clear::EmacsOnly, CoreCommand::GotoLine),
    entry("halfpage-down", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::HalfpageDown),
    entry("halfpage-down-and-cancel", true, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::HalfpageDownAndCancel),
    entry("halfpage-up", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::HalfpageUp),
    entry("history-bottom", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::HistoryBottom),
    entry("history-top", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::HistoryTop),
    entry("jump-again", false, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::JumpAgain),
    entry("jump-backward", false, args_parse::new("", 1, 1, None), Clear::EmacsOnly, CoreCommand::JumpBackward),
    entry("jump-forward", false, args_parse::new("", 1, 1, None), Clear::EmacsOnly, CoreCommand::JumpForward),
    entry("jump-reverse", false, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::JumpReverse),
    entry("jump-to-backward", false, args_parse::new("", 1, 1, None), Clear::EmacsOnly, CoreCommand::JumpToBackward),
    entry("jump-to-forward", false, args_parse::new("", 1, 1, None), Clear::EmacsOnly, CoreCommand::JumpToForward),
    entry("jump-to-mark", true, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::JumpToMark),
    entry("line-numbers-on", true, args_parse::new("", 0, 0, None), Clear::Never, CoreCommand::LineNumbersOn),
    entry("line-numbers-off", true, args_parse::new("", 0, 0, None), Clear::Never, CoreCommand::LineNumbersOff),
    entry("line-numbers-toggle", true, args_parse::new("", 0, 0, None), Clear::Never, CoreCommand::LineNumbersToggle),
    entry("next-prompt", true, args_parse::new("o", 0, 0, None), Clear::Always, CoreCommand::NextPrompt),
    entry("previous-prompt", true, args_parse::new("o", 0, 0, None), Clear::Always, CoreCommand::PreviousPrompt),
    entry("middle-line", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::MiddleLine),
    entry("next-matching-bracket", true, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::NextMatchingBracket),
    entry("next-paragraph", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::NextParagraph),
    entry("next-space", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::NextSpace),
    entry("next-space-end", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::NextSpaceEnd),
    entry("next-word", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::NextWord),
    entry("next-word-end", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::NextWordEnd),
    entry("other-end", false, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::OtherEnd),
    entry("page-down", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::PageDown),
    entry("page-down-and-cancel", true, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::PageDownAndCancel),
    entry("page-up", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::PageUp),
    entry("pipe-no-clear", false, args_parse::new("", 0, 1, None), Clear::Never, CoreCommand::PipeNoClear),
    entry("pipe", false, args_parse::new("", 0, 1, None), Clear::Always, CoreCommand::Pipe),
    entry("pipe-and-cancel", false, args_parse::new("", 0, 1, None), Clear::Always, CoreCommand::PipeAndCancel),
    entry("previous-matching-bracket", true, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::PreviousMatchingBracket),
    entry("previous-paragraph", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::PreviousParagraph),
    entry("previous-space", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::PreviousSpace),
    entry("previous-word", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::PreviousWord),
    entry("recentre-top-bottom", true, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::RecentreTopBottom),
    entry("rectangle-on", false, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::RectangleOn),
    entry("rectangle-off", false, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::RectangleOff),
    entry("rectangle-toggle", false, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::RectangleToggle),
    entry("refresh-on", true, args_parse::new("", 0, 0, None), Clear::Never, CoreCommand::RefreshOn),
    entry("refresh-off", true, args_parse::new("", 0, 0, None), Clear::Never, CoreCommand::RefreshOff),
    entry("refresh-now", true, args_parse::new("", 0, 0, None), Clear::Never, CoreCommand::RefreshNow),
    entry("refresh-toggle", true, args_parse::new("", 0, 0, None), Clear::Never, CoreCommand::RefreshToggle),
    entry("scroll-bottom", true, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::ScrollBottom),
    entry("scroll-down", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::ScrollDown),
    entry("scroll-down-and-cancel", true, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::ScrollDownAndCancel),
    entry("scroll-exit-on", false, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::ScrollExitOn),
    entry("scroll-exit-off", false, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::ScrollExitOff),
    entry("scroll-exit-toggle", false, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::ScrollExitToggle),
    entry("scroll-middle", true, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::ScrollMiddle),
    entry("scroll-top", true, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::ScrollTop),
    entry("scroll-up", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::ScrollUp),
    entry("search-again", false, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::SearchAgain),
    entry("search-backward", false, args_parse::new("", 0, 1, None), Clear::Always, CoreCommand::SearchBackward),
    entry("search-backward-text", false, args_parse::new("", 0, 1, None), Clear::Always, CoreCommand::SearchBackwardText),
    entry("search-backward-incremental", false, args_parse::new("", 1, 1, None), Clear::Always, CoreCommand::SearchBackwardIncremental),
    entry("search-forward", false, args_parse::new("", 0, 1, None), Clear::Always, CoreCommand::SearchForward),
    entry("search-forward-text", false, args_parse::new("", 0, 1, None), Clear::Always, CoreCommand::SearchForwardText),
    entry("search-forward-incremental", false, args_parse::new("", 1, 1, None), Clear::Always, CoreCommand::SearchForwardIncremental),
    entry("search-reverse", false, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::SearchReverse),
    entry("select-line", false, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::SelectLine),
    entry("select-word", false, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::SelectWord),
    entry("selection-mode", false, args_parse::new("", 0, 1, None), Clear::Always, CoreCommand::SelectionMode),
    entry("set-mark", true, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::SetMark),
    entry("start-of-line", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::StartOfLine),
    entry("stop-selection", false, args_parse::new("", 0, 0, None), Clear::Always, CoreCommand::StopSelection),
    entry("toggle-position", true, args_parse::new("", 0, 0, None), Clear::Never, CoreCommand::TogglePosition),
    entry("top-line", true, args_parse::new("", 0, 0, None), Clear::EmacsOnly, CoreCommand::TopLine),
];

/// The command called `name`, if there is one.
pub(crate) fn find(name: &[u8]) -> Option<&'static Entry> {
    TABLE.iter().find(|e| e.name.as_bytes() == name)
}

impl Entry {
    /// Whether running the command clears the search marks with
    /// `mode-keys` set to `keys`.
    pub(crate) fn clears_marks(&self, keys: modekey) -> bool {
        if self.name.starts_with("search-") {
            return false;
        }
        match self.clear {
            Clear::Always => true,
            Clear::Never => false,
            Clear::EmacsOnly => keys != modekey::MODEKEY_VI,
        }
    }
}

/// The first character of `arg` as the jump commands take it
/// (`utf8_fromcstr`'s first entry). Bytes that do not start a whole
/// UTF-8 character are a character of one byte.
pub(crate) fn first_character(arg: &[u8]) -> Utf8Data {
    debug_assert!(!arg.is_empty());
    let mut ud = Utf8Data::empty();
    if ud.open(arg[0]) == Utf8State::More {
        for &b in &arg[1..] {
            match ud.append(b) {
                Utf8State::More => {}
                Utf8State::Done => return ud,
                Utf8State::Error => break,
            }
        }
    }
    Utf8Data::single(arg[0])
}

/// What a command of the core is given besides the mode.
pub(crate) struct CommandInput<'a> {
    /// How often to repeat it (the mode's prefix, at least 1).
    pub(crate) prefix: u32,
    /// The first argument after the command's name and its flags, if it
    /// has one.
    pub(crate) arg: Option<&'a [u8]>,
    /// The prompt commands' -o: move to where output starts.
    pub(crate) start_output: bool,
    /// The session's `word-separators`.
    pub(crate) separators: &'a CStr,
    /// The client is dragging the mouse.
    pub(crate) dragging: bool,
    /// The search commands' text: their argument, expanded as a format
    /// with send-keys -F. None without one or when it is empty.
    pub(crate) search: Option<&'a [u8]>,
    /// The copy commands' prefix for the new paste buffer's name,
    /// expanded as a format.
    pub(crate) copy_prefix: Option<&'a [u8]>,
    /// The pipe commands' command, expanded as a format. None without
    /// one, when it is empty or without a session.
    pub(crate) pipe_command: Option<&'a [u8]>,
    /// The copy commands put the text in a paste buffer (no -P).
    pub(crate) paste: bool,
    /// The copy commands put the text on the clipboard (no -C).
    pub(crate) clipboard: bool,
    /// The command has a session, which copying needs.
    pub(crate) has_session: bool,
    /// The screen of the pane the mode shows, for refresh-now.
    pub(crate) source: Option<&'a screen>,
}

impl CommandInput<'_> {
    /// An input with `prefix` and nothing else, for tests.
    #[cfg(test)]
    pub(crate) fn with_prefix(prefix: u32) -> Self {
        CommandInput {
            prefix,
            arg: None,
            start_output: false,
            separators: c"",
            dragging: false,
            search: None,
            copy_prefix: None,
            pipe_command: None,
            paste: true,
            clipboard: true,
            has_session: true,
            source: None,
        }
    }
}

impl CopyMode {
    /// With a selection and no drag in progress, the scroll commands move
    /// only the view, `prefix` lines down in the history (`down`) or up,
    /// and the selection's ends stay where they are (3.8). Says whether
    /// it did.
    fn scroll_view_only<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        input: &CommandInput<'_>,
        down: bool,
    ) -> bool {
        if self.screen.sel.is_none() || input.dragging {
            return false;
        }
        self.cursordrag = cursordrag::CURSORDRAG_NONE;
        self.lineflag = line_sel::LINE_SEL_NONE;
        if down {
            self.scroll_up(sink, look, host, input.prefix);
        } else {
            self.scroll_down(sink, look, host, input.prefix);
        }
        true
    }

    /// Runs `cmd` as window-copy.c's command function does, and says what
    /// the adapter does after it.
    pub(crate) fn run_command<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        cmd: CoreCommand,
        input: &CommandInput<'_>,
    ) -> Action {
        use CoreCommand as C;

        let np = input.prefix;
        let arg = input.arg.unwrap_or_default();
        let separators = input.separators;
        let repeat = |mode: &mut Self, sink: &mut S, f: &dyn Fn(&mut Self, &mut S)| {
            for _ in 0..np {
                f(mode, sink);
            }
        };
        // A page down that may leave the mode, `np` times.
        let pages_down = |mode: &mut Self, sink: &mut S, half: bool, exit: bool| {
            for _ in 0..np {
                if mode.pagedown(sink, look, host, half, exit) {
                    return Action::Cancel;
                }
            }
            Action::Move
        };

        use super::copy::{After, CopyKind};
        let copy = |mode: &mut Self, sink: &mut S, kind, after| {
            mode.copy_command(sink, look, host, input, kind, after)
        };
        let to_end = |mode: &mut Self, sink: &mut S, whole, pipe, cancel| {
            mode.copy_to_end_of_line(sink, look, host, input, whole, pipe, cancel)
        };

        match cmd {
            C::AppendSelection => return copy(self, sink, CopyKind::Append, After::Clear),
            C::AppendSelectionAndCancel => return copy(self, sink, CopyKind::Append, After::Cancel),
            C::CopyEndOfLine => return to_end(self, sink, false, false, false),
            C::CopyEndOfLineAndCancel => return to_end(self, sink, false, false, true),
            C::CopyPipeEndOfLine => return to_end(self, sink, false, true, false),
            C::CopyPipeEndOfLineAndCancel => return to_end(self, sink, false, true, true),
            C::CopyLine => return to_end(self, sink, true, false, false),
            C::CopyLineAndCancel => return to_end(self, sink, true, false, true),
            C::CopyPipeLine => return to_end(self, sink, true, true, false),
            C::CopyPipeLineAndCancel => return to_end(self, sink, true, true, true),
            C::CopyPipeNoClear => return copy(self, sink, CopyKind::CopyPipe, After::Keep),
            C::CopyPipe => return copy(self, sink, CopyKind::CopyPipe, After::Clear),
            C::CopyPipeAndCancel => return copy(self, sink, CopyKind::CopyPipe, After::Cancel),
            C::CopySelectionNoClear => return copy(self, sink, CopyKind::Selection, After::Keep),
            C::CopySelection => return copy(self, sink, CopyKind::Selection, After::Clear),
            C::CopySelectionAndCancel => {
                return copy(self, sink, CopyKind::Selection, After::Cancel);
            }
            C::PipeNoClear => return copy(self, sink, CopyKind::Pipe, After::Keep),
            C::Pipe => return copy(self, sink, CopyKind::Pipe, After::Clear),
            C::PipeAndCancel => return copy(self, sink, CopyKind::Pipe, After::Cancel),
            C::BackToIndentation => self.cursor_back_to_indentation(sink, look, host),
            C::BeginSelection => {
                self.lineflag = line_sel::LINE_SEL_NONE;
                self.selflag = selflag::SEL_CHAR;
                self.start_selection(sink, look, host);
                return Action::Redraw;
            }
            C::BottomLine => {
                self.bottom_line(sink, look, host);
                return Action::Redraw;
            }
            C::Cancel => return Action::Cancel,
            C::ClearSelection => {
                self.clear_selection(sink, look, host);
                return Action::Redraw;
            }
            C::CursorDown => repeat(self, sink, &|m, s| m.cursor_down(s, look, host, false)),
            C::CursorDownAndCancel => {
                let cy = self.cy;
                repeat(self, sink, &|m, s| m.cursor_down(s, look, host, false));
                if cy == self.cy && self.oy == 0 {
                    return Action::Cancel;
                }
            }
            C::CursorLeft => repeat(self, sink, &|m, s| m.cursor_left(s, look, host)),
            C::CursorRight => repeat(self, sink, &|m, s| {
                let all = m.screen.sel.is_some() && m.rectflag;
                m.cursor_right(s, look, host, all);
            }),
            C::CursorUp => repeat(self, sink, &|m, s| m.cursor_up(s, look, host, false)),
            C::CursorCentreVertical => {
                self.centre_vertical(sink, look, host);
                return Action::Redraw;
            }
            C::CursorCentreHorizontal => {
                self.centre_horizontal(sink, look, host);
                return Action::Redraw;
            }
            C::EndOfLine => self.cursor_end_of_line(sink, look, host),
            C::GotoLine => {
                if !arg.is_empty() {
                    self.goto_line(sink, look, host, arg);
                }
            }
            C::HalfpageDown => return pages_down(self, sink, true, self.scroll_exit),
            C::HalfpageDownAndCancel => return pages_down(self, sink, true, true),
            C::HalfpageUp => repeat(self, sink, &|m, s| m.pageup(s, look, host, true)),
            C::HistoryBottom => {
                self.history_bottom(sink, look, host);
                return Action::Redraw;
            }
            C::HistoryTop => {
                self.history_top(sink, look, host);
                return Action::Redraw;
            }
            C::JumpAgain => self.jump_again(sink, look, host, np),
            C::JumpReverse => self.jump_reverse(sink, look, host, np),
            C::JumpBackward | C::JumpForward | C::JumpToBackward | C::JumpToForward => {
                if !arg.is_empty() {
                    self.jumptype = match cmd {
                        C::JumpBackward => window_copy::WINDOW_COPY_JUMPBACKWARD,
                        C::JumpForward => window_copy::WINDOW_COPY_JUMPFORWARD,
                        C::JumpToBackward => window_copy::WINDOW_COPY_JUMPTOBACKWARD,
                        _ => window_copy::WINDOW_COPY_JUMPTOFORWARD,
                    };
                    // Only the first character of the argument is the jump's.
                    self.jumpchar = Some(first_character(arg));
                    repeat(self, sink, &|m, s| match cmd {
                        C::JumpBackward => m.cursor_jump_back(s, look, host),
                        C::JumpForward => m.cursor_jump(s, look, host),
                        C::JumpToBackward => m.cursor_jump_to_back(s, look, host),
                        _ => m.cursor_jump_to(s, look, host),
                    });
                }
            }
            C::JumpToMark => self.jump_to_mark(sink, look, host),
            C::NextPrompt => self.cursor_prompt(sink, look, host, true, input.start_output),
            C::PreviousPrompt => self.cursor_prompt(sink, look, host, false, input.start_output),
            C::MiddleLine => {
                self.middle_line(sink, look, host);
                return Action::Redraw;
            }
            C::NextMatchingBracket => self.next_matching_bracket(sink, look, host, np),
            C::PreviousMatchingBracket => self.previous_matching_bracket(sink, look, host, np),
            C::NextParagraph => repeat(self, sink, &|m, s| m.next_paragraph(s, look, host)),
            C::PreviousParagraph => {
                repeat(self, sink, &|m, s| m.previous_paragraph(s, look, host));
            }
            C::NextSpace => repeat(self, sink, &|m, s| m.cursor_next_word(s, look, host, c"")),
            C::NextSpaceEnd => {
                repeat(self, sink, &|m, s| m.cursor_next_word_end(s, look, host, c"", false));
            }
            C::NextWord => {
                repeat(self, sink, &|m, s| m.cursor_next_word(s, look, host, separators));
            }
            C::NextWordEnd => repeat(self, sink, &|m, s| {
                m.cursor_next_word_end(s, look, host, separators, false);
            }),
            C::PreviousSpace => {
                repeat(self, sink, &|m, s| m.cursor_previous_word(s, look, host, c"", 1));
            }
            C::PreviousWord => repeat(self, sink, &|m, s| {
                m.cursor_previous_word(s, look, host, separators, 1);
            }),
            C::OtherEnd => {
                self.selflag = selflag::SEL_CHAR;
                if !np.is_multiple_of(2) {
                    self.other_end(sink, look, host);
                }
            }
            C::PageDown => return pages_down(self, sink, false, self.scroll_exit),
            C::PageDownAndCancel => return pages_down(self, sink, false, true),
            C::PageUp => repeat(self, sink, &|m, s| m.pageup(s, look, host, false)),
            C::RectangleOn => self.rectangle_on(sink, look, host),
            C::RectangleOff => self.rectangle_off(sink, look, host),
            C::RectangleToggle => self.rectangle_toggle(sink, look, host),
            C::ScrollBottom => {
                let to = self.bottom_row();
                self.scroll_cursor_to(sink, look, host, to);
                return Action::Redraw;
            }
            C::ScrollMiddle => {
                let to = self.middle_row();
                self.scroll_cursor_to(sink, look, host, to);
                return Action::Redraw;
            }
            C::ScrollTop => {
                self.scroll_cursor_to(sink, look, host, 0);
                return Action::Redraw;
            }
            C::ScrollDown => {
                // At the bottom nothing can change. It leaves the mode
                // with scroll-exit, unless there is a selection (3.8).
                if self.oy == 0 {
                    if self.scroll_exit && self.screen.sel.is_none() {
                        return Action::Cancel;
                    }
                    return Action::Nothing;
                }
                if self.scroll_view_only(sink, look, host, input, true) {
                    return Action::Nothing;
                }
                repeat(self, sink, &|m, s| m.cursor_down(s, look, host, true));
                if self.scroll_exit && self.oy == 0 && self.screen.sel.is_none() {
                    return Action::Cancel;
                }
            }
            C::ScrollDownAndCancel => {
                if self.scroll_view_only(sink, look, host, input, true) {
                    return Action::Nothing;
                }
                repeat(self, sink, &|m, s| m.cursor_down(s, look, host, true));
                if self.oy == 0 {
                    return Action::Cancel;
                }
            }
            C::ScrollUp => {
                // At the top nothing can change.
                if self.oy == self.backing.grid.hsize {
                    return Action::Nothing;
                }
                if self.scroll_view_only(sink, look, host, input, false) {
                    return Action::Nothing;
                }
                repeat(self, sink, &|m, s| m.cursor_up(s, look, host, true));
            }
            C::SearchAgain => return self.search_again(sink, look, host, np, false),
            C::SearchReverse => return self.search_again(sink, look, host, np, true),
            C::SearchBackward => return self.search_command(sink, look, host, input, true, true),
            C::SearchBackwardText => {
                return self.search_command(sink, look, host, input, true, false);
            }
            C::SearchForward => return self.search_command(sink, look, host, input, false, true),
            C::SearchForwardText => {
                return self.search_command(sink, look, host, input, false, false);
            }
            C::SearchBackwardIncremental => {
                return self.search_incremental(sink, look, host, input, false);
            }
            C::SearchForwardIncremental => {
                return self.search_incremental(sink, look, host, input, true);
            }
            C::SelectLine => {
                self.select_line(sink, look, host, np);
                return Action::Redraw;
            }
            C::SelectWord => {
                self.select_word(sink, look, host, separators);
                return Action::Redraw;
            }
            C::SetMark => {
                self.set_mark();
                return Action::Redraw;
            }
            C::LineNumbersOn => {
                self.set_line_numbers(sink, look, host, true, true);
                return Action::Nothing;
            }
            C::LineNumbersOff => {
                self.set_line_numbers(sink, look, host, false, false);
                return Action::Nothing;
            }
            C::LineNumbersToggle => {
                let on = !self.line_numbers_active(look.line_numbers);
                self.set_line_numbers(sink, look, host, on, true);
                return Action::Nothing;
            }
            C::StartOfLine => self.cursor_start_of_line(sink, look, host),
            C::StopSelection => self.stop_selection(),
            C::TogglePosition => {
                self.toggle_position();
                return Action::Redraw;
            }
            C::TopLine => {
                self.top_line(sink, look, host);
                return Action::Redraw;
            }
            C::RecentreTopBottom => {
                self.recentre_top_bottom(sink, look, host);
                return Action::Redraw;
            }
            C::ScrollExitOn => self.scroll_exit = true,
            C::ScrollExitOff => self.scroll_exit = false,
            C::ScrollExitToggle => self.scroll_exit = !self.scroll_exit,
            C::SelectionMode => {
                if self.selection_mode(sink, look, host, input.arg, separators) {
                    return Action::Redraw;
                }
            }
            C::RefreshNow => {
                let Some(src) = input.source.filter(|_| self.refresh_allowed()) else {
                    return Action::Nothing;
                };
                let follow = self.refresh_follows();
                self.do_refresh(sink, look, host, src, follow);
                return Action::Redraw;
            }
            C::RefreshOn => self.refresh_start(),
            C::RefreshOff => self.refresh_active = false,
            C::RefreshToggle => {
                if self.refresh_active {
                    self.refresh_active = false;
                } else {
                    self.refresh_start();
                }
            }
        }
        Action::Move
    }
}

#[cfg(test)]
mod tests {
    use super::super::state::testing::{TestHost, look, mode};
    use super::*;
    use crate::screen_writer::testing::Recorder;

    /// Runs `cmd` on `m` with `keys` as mode-keys, `prefix` and `arg`, and
    /// spaces and commas as word separators.
    fn run(
        m: &mut CopyMode,
        keys: modekey,
        cmd: CoreCommand,
        prefix: u32,
        arg: Option<&[u8]>,
    ) -> Action {
        let input = CommandInput { prefix, arg, start_output: false, separators: c" ,", dragging: false, search: None, copy_prefix: None, pipe_command: None, paste: true, clipboard: true, has_session: true, source: None };
        m.run_command(&mut Recorder::default(), &look(keys), &TestHost::default(), cmd, &input)
    }

    /// Twenty numbered lines on a screen of four, so sixteen are history.
    fn numbers() -> CopyMode {
        let lines: Vec<String> = (0..20).map(|i| format!("line {i}")).collect();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        mode(20, 4, &lines)
    }

    #[test]
    fn every_name_is_found_once_and_takes_its_arguments() {
        for e in &TABLE {
            let found = find(e.name.as_bytes()).unwrap();
            assert!(std::ptr::eq(found, e), "{} found twice", e.name);
            assert!(e.args.lower <= e.args.upper, "{}", e.name);
        }
        assert!(find(b"no-such-command").is_none());
        assert!(find(b"cursor-down\0").is_none());
        assert_eq!(find(b"copy-pipe").unwrap().args.template, "CP");
        assert_eq!(find(b"next-prompt").unwrap().args.upper, 0);
    }

    #[test]
    fn refresh_now_replaces_refresh_from_pane() {
        let command = |name: &str| find(name.as_bytes()).map(|e| e.command);
        assert_eq!(command("refresh-now"), Some(CoreCommand::RefreshNow));
        assert_eq!(command("refresh-from-pane"), None);
    }

    #[test]
    fn search_commands_never_clear_the_marks_and_emacs_only_needs_emacs() {
        let clears = |name: &str, keys| find(name.as_bytes()).unwrap().clears_marks(keys);
        assert!(!clears("search-again", modekey::MODEKEY_EMACS));
        assert!(!clears("search-forward", modekey::MODEKEY_VI));
        assert!(clears("cursor-down", modekey::MODEKEY_EMACS));
        assert!(!clears("cursor-down", modekey::MODEKEY_VI));
        assert!(clears("cancel", modekey::MODEKEY_VI));
        assert!(!clears("toggle-position", modekey::MODEKEY_EMACS));
        assert!(!clears("copy-selection-no-clear", modekey::MODEKEY_EMACS));
    }

    #[test]
    fn the_first_character_is_a_whole_utf8_one_or_a_byte() {
        // A character's width comes from the locale.
        crate::screen_write::test_utf8_locale();
        let first = |b: &[u8]| {
            let ud = first_character(b);
            (ud.data[..ud.size as usize].to_vec(), ud.width)
        };
        assert_eq!(first(b"xyz"), (b"x".to_vec(), 1));
        assert_eq!(first("\u{e9}t\u{e9}".as_bytes()), ("\u{e9}".as_bytes().to_vec(), 1));
        // A lead byte without its continuation, cut short or followed by
        // something else, is a character of its own.
        assert_eq!(first(b"\xc3"), (b"\xc3".to_vec(), 1));
        assert_eq!(first(b"\xc3a"), (b"\xc3".to_vec(), 1));
        assert_eq!(first(b"\xffa"), (b"\xff".to_vec(), 1));
    }

    #[test]
    fn a_motion_runs_as_often_as_the_prefix_says() {
        let mut m = numbers();
        assert_eq!(run(&mut m, modekey::MODEKEY_VI, CoreCommand::CursorDown, 3, None), Action::Move);
        assert_eq!((m.cx, m.cy), (0, 3));
        run(&mut m, modekey::MODEKEY_VI, CoreCommand::CursorRight, 2, None);
        assert_eq!(m.cx, 2);
        run(&mut m, modekey::MODEKEY_VI, CoreCommand::NextWord, 1, None);
        assert_eq!(m.cx, 5);
    }

    #[test]
    fn commands_that_change_the_view_ask_for_a_redraw() {
        let mut m = numbers();
        assert_eq!(run(&mut m, modekey::MODEKEY_VI, CoreCommand::HistoryTop, 1, None), Action::Redraw);
        assert_eq!(m.oy, 16);
        assert_eq!(run(&mut m, modekey::MODEKEY_VI, CoreCommand::SetMark, 1, None), Action::Redraw);
        assert_eq!(run(&mut m, modekey::MODEKEY_VI, CoreCommand::Cancel, 1, None), Action::Cancel);
    }

    #[test]
    fn scrolling_down_to_the_bottom_leaves_when_asked() {
        let mut m = numbers();
        m.oy = 2;
        let vi = modekey::MODEKEY_VI;
        assert_eq!(run(&mut m, vi, CoreCommand::ScrollDown, 1, None), Action::Move);
        assert_eq!(m.oy, 1);
        assert_eq!(run(&mut m, vi, CoreCommand::ScrollDownAndCancel, 1, None), Action::Cancel);
        assert_eq!(m.oy, 0);

        let mut m = numbers();
        m.oy = 1;
        m.scroll_exit = true;
        assert_eq!(run(&mut m, vi, CoreCommand::ScrollDown, 1, None), Action::Cancel);

        // At the bottom nothing changes, at the top neither.
        let mut m = numbers();
        assert_eq!(run(&mut m, vi, CoreCommand::ScrollDown, 1, None), Action::Nothing);
        m.oy = m.backing.grid.hsize;
        assert_eq!(run(&mut m, vi, CoreCommand::ScrollUp, 1, None), Action::Nothing);

        // At the bottom with the cursor on the last row, a cursor down
        // that does not move leaves.
        let mut m = numbers();
        m.cy = 3;
        assert_eq!(run(&mut m, vi, CoreCommand::CursorDownAndCancel, 1, None), Action::Cancel);
        m.cy = 2;
        assert_eq!(run(&mut m, vi, CoreCommand::CursorDownAndCancel, 1, None), Action::Move);
    }

    #[test]
    fn with_a_selection_scrolling_moves_only_the_view() {
        let vi = modekey::MODEKEY_VI;
        let mut m = numbers();
        m.oy = 4;
        m.cy = 1;
        m.start_selection(&mut Recorder::default(), &look(vi), &TestHost::default());
        let (selx, sely) = (m.selx, m.sely);
        let line = m.cursor_line();

        assert_eq!(run(&mut m, vi, CoreCommand::ScrollUp, 2, None), Action::Nothing);
        assert_eq!((m.oy, m.cy), (6, 1));
        // The cursor keeps its row, the selection its ends.
        assert_eq!(m.cursor_line(), line - 2);
        assert_eq!((m.selx, m.sely, m.endsely), (selx, sely, sely));
        assert!(m.cursordrag == cursordrag::CURSORDRAG_NONE);

        assert_eq!(run(&mut m, vi, CoreCommand::ScrollDownAndCancel, 6, None), Action::Nothing);
        assert_eq!(m.oy, 0);

        // At the bottom with scroll-exit the selection keeps the mode.
        m.scroll_exit = true;
        assert_eq!(run(&mut m, vi, CoreCommand::ScrollDown, 1, None), Action::Nothing);
    }

    #[test]
    fn while_dragging_scrolling_moves_the_cursor_too() {
        let vi = modekey::MODEKEY_VI;
        let mut m = numbers();
        m.oy = 4;
        m.cy = 1;
        m.start_selection(&mut Recorder::default(), &look(vi), &TestHost::default());
        let line = m.cursor_line();
        let input = CommandInput {
            prefix: 2,
            arg: None,
            start_output: false,
            separators: c"",
            dragging: true,
            search: None,
            copy_prefix: None,
            pipe_command: None,
            paste: true,
            clipboard: true,
            has_session: true,
            source: None,
        };
        let action = m.run_command(
            &mut Recorder::default(),
            &look(vi),
            &TestHost::default(),
            CoreCommand::ScrollUp,
            &input,
        );
        assert_eq!(action, Action::Move);
        assert_eq!(m.oy, 6);
        // With vi keys the cursor stays on its line of text.
        assert_eq!(m.cursor_line(), line);
        assert!(m.cursordrag == cursordrag::CURSORDRAG_ENDSEL);
    }

    #[test]
    fn a_jump_keeps_its_character_and_kind() {
        let mut m = numbers();
        let vi = modekey::MODEKEY_VI;
        run(&mut m, vi, CoreCommand::JumpForward, 1, Some(b"e"));
        assert_eq!(m.cx, 3);
        assert_eq!(m.jumptype, window_copy::WINDOW_COPY_JUMPFORWARD);
        assert_eq!(m.jumpchar.map(|ud| ud.data[0]), Some(b'e'));

        // An empty argument changes nothing.
        run(&mut m, vi, CoreCommand::JumpToBackward, 1, Some(b""));
        assert_eq!(m.jumptype, window_copy::WINDOW_COPY_JUMPFORWARD);
        assert_eq!(m.cx, 3);
    }

    #[test]
    fn other_end_swaps_only_for_an_odd_prefix() {
        let mut m = numbers();
        m.selflag = selflag::SEL_WORD;
        run(&mut m, modekey::MODEKEY_VI, CoreCommand::OtherEnd, 2, None);
        assert_eq!(m.selflag, selflag::SEL_CHAR);
    }

    #[test]
    fn goto_line_with_an_empty_argument_does_nothing() {
        let mut m = numbers();
        run(&mut m, modekey::MODEKEY_VI, CoreCommand::GotoLine, 1, Some(b""));
        assert_eq!(m.oy, 0);
        run(&mut m, modekey::MODEKEY_VI, CoreCommand::GotoLine, 1, Some(b"5"));
        assert_eq!(m.oy, 5);
    }

    #[test]
    fn recentre_puts_the_line_in_the_middle_then_top_then_bottom() {
        let mut m = numbers();
        let vi = modekey::MODEKEY_VI;
        run(&mut m, vi, CoreCommand::HistoryTop, 1, None);
        run(&mut m, vi, CoreCommand::CursorDown, 2, None);
        assert_eq!((m.cy, m.oy, m.cursor_line()), (2, 16, 2));
        let mut seen = Vec::new();
        for _ in 0..4 {
            run(&mut m, vi, CoreCommand::RecentreTopBottom, 1, None);
            seen.push((m.cy, m.oy, m.cursor_line()));
        }
        // Middle (row 1 of 4), top, bottom (as far as the history goes:
        // row 2), middle again. The cursor stays on its line.
        assert_eq!(seen, [(1, 15, 2), (0, 14, 2), (2, 16, 2), (1, 15, 2)]);

        // On another line it starts again with the middle.
        run(&mut m, vi, CoreCommand::RecentreTopBottom, 1, None);
        run(&mut m, vi, CoreCommand::CursorDown, 1, None);
        run(&mut m, vi, CoreCommand::RecentreTopBottom, 1, None);
        assert_eq!((m.cy, m.cursor_line()), (1, 3));
    }

    #[test]
    fn selection_mode_names_and_line_widening() {
        let mut m = numbers();
        let vi = modekey::MODEKEY_VI;
        run(&mut m, vi, CoreCommand::SelectionMode, 1, Some(b"W"));
        assert_eq!(m.selflag, selflag::SEL_WORD);
        assert_eq!(m.separators.as_deref(), Some(c" ,"));
        run(&mut m, vi, CoreCommand::SelectionMode, 1, Some(b"bogus"));
        assert_eq!(m.selflag, selflag::SEL_WORD);
        run(&mut m, vi, CoreCommand::SelectionMode, 1, None);
        assert_eq!(m.selflag, selflag::SEL_CHAR);
        // Line without a selection only changes the kind.
        assert_eq!(run(&mut m, vi, CoreCommand::SelectionMode, 1, Some(b"l")), Action::Move);
        assert_eq!(m.selflag, selflag::SEL_LINE);

        // A selection from column 2 of line 14 to column 3 of line 15
        // becomes both lines whole.
        run(&mut m, vi, CoreCommand::SelectionMode, 1, Some(b"char"));
        run(&mut m, vi, CoreCommand::CursorUp, 2, None);
        run(&mut m, vi, CoreCommand::CursorRight, 2, None);
        let host = TestHost::default();
        m.start_selection(&mut Recorder::default(), &look(vi), &host);
        run(&mut m, vi, CoreCommand::CursorDown, 1, None);
        run(&mut m, vi, CoreCommand::CursorRight, 1, None);
        assert_eq!(run(&mut m, vi, CoreCommand::SelectionMode, 1, Some(b"Line")), Action::Redraw);
        assert_eq!((m.selx, m.sely), (0, 14));
        assert_eq!(m.lineflag, line_sel::LINE_SEL_LEFT_RIGHT);
        assert_eq!(m.cursordrag, cursordrag::CURSORDRAG_ENDSEL);
        // The cursor goes to the last character of the end's line.
        assert_eq!((m.endsely, m.cx, m.cursor_line()), (15, 6, 15));
    }

    #[test]
    fn scroll_exit_commands_set_the_flag() {
        let mut m = numbers();
        let vi = modekey::MODEKEY_VI;
        run(&mut m, vi, CoreCommand::ScrollExitOn, 1, None);
        assert!(m.scroll_exit);
        run(&mut m, vi, CoreCommand::ScrollExitToggle, 1, None);
        assert!(!m.scroll_exit);
        run(&mut m, vi, CoreCommand::ScrollExitToggle, 1, None);
        run(&mut m, vi, CoreCommand::ScrollExitOff, 1, None);
        assert!(!m.scroll_exit);
    }

    #[test]
    fn centre_moves_the_cursor_to_the_middle() {
        let mut m = numbers();
        let vi = modekey::MODEKEY_VI;
        run(&mut m, vi, CoreCommand::CursorCentreVertical, 1, None);
        assert_eq!(m.cy, 2);
        // "line 18" (the cursor's) is 7 wide: the middle column of 20 is past its end,
        // so the cursor stops at the last character with vi keys.
        run(&mut m, vi, CoreCommand::CursorCentreHorizontal, 1, None);
        assert_eq!(m.cx, 6);
    }

    #[test]
    fn refresh_on_needs_a_mode_that_may_refresh() {
        let mut m = numbers();
        let vi = modekey::MODEKEY_VI;
        assert_eq!(run(&mut m, vi, CoreCommand::RefreshOn, 1, None), Action::Move);
        assert!(m.refresh_active);
        run(&mut m, vi, CoreCommand::RefreshToggle, 1, None);
        assert!(!m.refresh_active);
        run(&mut m, vi, CoreCommand::RefreshToggle, 1, None);
        run(&mut m, vi, CoreCommand::RefreshOff, 1, None);
        assert!(!m.refresh_active);

        // Not a view of another pane, and not without a pane's screen.
        m.other_source = true;
        run(&mut m, vi, CoreCommand::RefreshOn, 1, None);
        run(&mut m, vi, CoreCommand::RefreshToggle, 1, None);
        assert!(!m.refresh_active);
        assert_eq!(run(&mut m, vi, CoreCommand::RefreshNow, 1, None), Action::Nothing);
    }
}
