//! Copying from copy mode.
//!
//! The methods here are window-copy.c's copy functions over a
//! `CopyMode`: the text of the selection (or of the search match under
//! the cursor when nothing is selected), and the copy, pipe and append
//! commands. The core writes the clipboard to the pane's terminal itself,
//! in 3.8's place among the drawing. What can run hooks or other code
//! that reads the mode (the paste buffers, the job a pipe starts and the
//! pane-set-clipboard event) goes to the host as a `CopyEffect`, which
//! the adapter carries out in order when the core is done.

#![forbid(unsafe_code)]

use tmux_grid::{GridAttr, GridFlag, GridLineFlag};
use tmux_utf8::Utf8Data;

use super::command::{Action, CommandInput};
use super::state::{CopyEffect, CopyHost, CopyLook, CopyMode, CursorDrag, LineSel, SelFlag};
use crate::keys::bindings::ModeKey;
use crate::screen::writer::WriterSink;
use crate::tty::acs;

/// Which copy command runs, for `CopyMode::copy_command`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum CopyKind {
    /// `append-selection`: the selection after the top paste buffer.
    Append,
    /// `copy-selection`: the selection to a new paste buffer.
    Selection,
    /// `copy-pipe`: the selection to a command and a new paste buffer.
    CopyPipe,
    /// `pipe`: the selection to a command only.
    Pipe,
}

/// What a copy command does with the selection afterwards.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum After {
    /// Keep it (`-no-clear`).
    Keep,
    /// Clear it.
    Clear,
    /// Clear it and leave the mode (`-and-cancel`).
    Cancel,
}

impl CopyMode {
    /// Adds the text of columns `sx` to `ex` of line `sy` to `buf`
    /// (`window_copy_copy_line`), with a newline unless the line wraps
    /// and the copy runs to its end. Trailing spaces of a line that does
    /// not wrap are left out. A tab cell is a tab, a line drawing
    /// character its UTF-8 form.
    fn copy_line(&self, buf: &mut Vec<u8>, sy: u32, mut sx: u32, mut ex: u32) {
        let gd = &self.backing.grid;

        if sx > ex {
            return;
        }

        // Work out if the line was wrapped at the screen edge and all of
        // it is on screen.
        let gl = gd.line(sy);
        let wrapped =
            gl.flags.intersects(GridLineFlag::WRAPPED) && gl.celldata.len() as u32 <= gd.sx;

        // If the line was wrapped, don't strip spaces (use the full
        // length).
        let xx = if wrapped {
            gl.celldata.len() as u32
        } else {
            self.find_length(sy)
        };

        if ex > xx {
            ex = xx;
        }
        if sx > xx {
            sx = xx;
        }

        for i in sx..ex {
            let gc = gd.get_cell(i, sy);
            if gc.flags.intersects(GridFlag::PADDING) {
                continue;
            }
            // A tab cell is copied as a tab.
            let mut ud = if gc.flags.intersects(GridFlag::TAB) {
                Utf8Data::single(b'\t')
            } else {
                gc.data
            };
            if ud.size == 1 && gc.attr.intersects(GridAttr::GRID_ATTR_CHARSET) {
                // The line drawing character as UTF-8.
                if let Some(s) = acs::acs_utf8(ud.data[0]) {
                    ud.size = s.len() as u8;
                    ud.data[..s.len()].copy_from_slice(s);
                }
            }
            buf.extend_from_slice(&ud.data[..ud.size as usize]);
        }

        // Only add a newline if the line wasn't wrapped.
        if !wrapped || ex != xx {
            buf.push(b'\n');
        }
    }

    /// The text of the selection (`window_copy_get_selection`), or
    /// without one the search match under the cursor. With `keys` vi
    /// the cell at the cursor is part of it. None when there is nothing
    /// to copy.
    pub(crate) fn get_selection(&self, keys: ModeKey) -> Option<Vec<u8>> {
        if self.screen.sel.is_none() && self.lineflag == LineSel::None {
            return self.match_at_cursor().map(String::into_bytes);
        }

        let mut buf = Vec::new();

        // The selection extends from selx,sely to (adjusted) cx,cy on the
        // base screen.

        // Find start and end.
        let xx = self.endselx;
        let yy = self.endsely;
        let (sx, sy, mut ex, ey) = if yy < self.sely || (yy == self.sely && xx < self.selx) {
            (xx, yy, self.selx, self.sely)
        } else {
            (self.selx, self.sely, xx, yy)
        };

        // Trim ex to end of line.
        let ey_last = self.find_length(ey);
        if ex > ey_last {
            ex = ey_last;
        }

        // Deal with rectangle-copy if necessary; four situations: start
        // of first line (firstsx), end of last line (lastex), start
        // (restsx) and end (restex) of all other lines.
        let xx = self.screen.grid.sx;

        // Behave according to mode-keys. If it is emacs, copy like emacs,
        // keeping the top-left-most character, and dropping the
        // bottom-right-most, regardless of copy direction. If it is vi,
        // also keep bottom-right-most character.
        let emacs = keys == ModeKey::Emacs;
        let (lastex, restex, firstsx, restsx);
        if self.rectflag {
            // Need to ignore the column with the cursor in it, which for
            // rectangular copy means knowing which side the cursor is on.
            let selx = if self.cursordrag == CursorDrag::EndSel {
                self.selx
            } else {
                self.endselx
            };

            if selx < self.cx {
                // Selection start is on the left.
                if emacs {
                    lastex = self.cx;
                    restex = self.cx;
                } else {
                    lastex = self.cx + 1;
                    restex = self.cx + 1;
                }
                firstsx = selx;
                restsx = selx;
            } else {
                // Cursor is on the left.
                lastex = selx + 1;
                restex = selx + 1;
                firstsx = self.cx;
                restsx = self.cx;
            }
        } else {
            lastex = if emacs { ex } else { ex + 1 };
            restex = xx;
            firstsx = sx;
            restsx = 0;
        }

        // Copy the lines.
        for i in sy..=ey {
            self.copy_line(
                &mut buf,
                i,
                if i == sy { firstsx } else { restsx },
                if i == ey { lastex } else { restex },
            );
        }

        // Don't bother if no data.
        if buf.is_empty() {
            return None;
        }
        // Remove final \n (unless at end in vi mode).
        if (emacs || lastex <= ey_last)
            && (!self.backing.grid.line(ey).flags.intersects(GridLineFlag::WRAPPED)
                || lastex != ey_last)
        {
            buf.pop();
        }
        Some(buf)
    }

    /// Writes `data` to the clipboard of the terminals that show the
    /// pane (`screen_write_setselection` on the pane), with
    /// `set-clipboard` on, and tells the host. With line numbers the
    /// pane may wait for a redraw, which would drop the write: the wait
    /// is put aside for it, as 3.8 does in `window_copy_copy_buffer`
    /// (`hold_redraw`) but not in `window_copy_append_selection`.
    fn set_clipboard<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        data: &[u8],
        hold_redraw: bool,
    ) {
        if !look.set_clipboard {
            return;
        }
        let held = hold_redraw && self.line_numbers_active(look.line_numbers) && host.take_redraw();
        let mut pen = self.start(sink, look, host);
        self.writer(&mut pen).set_selection(c"", data);
        self.stop(pen);
        if held {
            host.restore_redraw();
        }
        host.effect(CopyEffect::ClipboardSet);
    }

    /// Puts copied `data` on the clipboard (with `clipboard`) and in a
    /// new paste buffer named after `prefix` (with `paste`)
    /// (`window_copy_copy_buffer`).
    #[expect(clippy::too_many_arguments)]
    fn copy_buffer<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        data: Vec<u8>,
        prefix: Option<&[u8]>,
        paste: bool,
        clipboard: bool,
    ) {
        if clipboard {
            self.set_clipboard(sink, look, host, &data, true);
        }
        if paste {
            host.effect(CopyEffect::PasteAdd { prefix: prefix.map(<[u8]>::to_vec), data });
        }
    }

    /// Starts `command` (`copy-command` when it is None or empty) with
    /// the selection as its input and returns the selection
    /// (`window_copy_pipe_run`). The command runs even when nothing is
    /// selected.
    fn pipe_run<H: CopyHost>(&self, look: &CopyLook, host: &H, command: Option<&[u8]>) -> Option<Vec<u8>> {
        let buf = self.get_selection(look.keys);
        host.effect(CopyEffect::Pipe {
            command: command.map(<[u8]>::to_vec),
            input: buf.clone().unwrap_or_default(),
        });
        buf
    }

    /// Runs a copy command (`window_copy_cmd_copy_selection` and the
    /// others of its kind): the selection is copied, piped or appended,
    /// then kept, cleared, or cleared with the mode left. The paste
    /// buffer, the clipboard and the append need a session
    /// (`input.has_session`), a pipe does not.
    pub(crate) fn copy_command<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        input: &CommandInput<'_>,
        kind: CopyKind,
        after: After,
    ) -> Action {
        match kind {
            CopyKind::Append => {
                if input.has_session {
                    self.append_selection(sink, look, host);
                }
            }
            CopyKind::Selection => {
                if input.has_session {
                    self.copy_selection(sink, look, host, input);
                }
            }
            CopyKind::CopyPipe => self.copy_pipe(sink, look, host, input),
            CopyKind::Pipe => {
                self.pipe_run(look, host, input.pipe_command);
            }
        }
        match after {
            After::Keep if kind == CopyKind::Pipe => Action::Move,
            After::Keep => Action::Nothing,
            After::Clear => {
                self.clear_selection(sink, look, host);
                Action::Redraw
            }
            After::Cancel => {
                self.clear_selection(sink, look, host);
                Action::Cancel
            }
        }
    }

    /// Copies the selection (`window_copy_copy_selection`).
    fn copy_selection<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        input: &CommandInput<'_>,
    ) {
        if let Some(buf) = self.get_selection(look.keys) {
            self.copy_buffer(sink, look, host, buf, input.copy_prefix, input.paste, input.clipboard);
        }
    }

    /// Pipes the selection and copies it (`window_copy_copy_pipe`).
    fn copy_pipe<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        input: &CommandInput<'_>,
    ) {
        if let Some(buf) = self.pipe_run(look, host, input.pipe_command) {
            self.copy_buffer(sink, look, host, buf, input.copy_prefix, input.paste, input.clipboard);
        }
    }

    /// Puts the selection on the clipboard and after the top paste
    /// buffer, under its name (`window_copy_append_selection`).
    fn append_selection<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
    ) {
        let Some(buf) = self.get_selection(look.keys) else {
            return;
        };
        self.set_clipboard(sink, look, host, &buf, false);
        host.effect(CopyEffect::PasteAppend { data: buf });
    }

    /// Runs `copy-end-of-line` and its forms (`window_copy_do_copy_end_of_line`),
    /// or with `whole` `copy-line` and its forms
    /// (`window_copy_do_copy_line`): selects to the end of the line,
    /// `prefix` lines down (from the start of the line with `whole`),
    /// copies or pipes and copies, then puts the cursor and the view
    /// back. With `cancel` the mode is left after a copy.
    #[expect(clippy::too_many_arguments)]
    pub(crate) fn copy_to_end_of_line<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        input: &CommandInput<'_>,
        whole: bool,
        pipe: bool,
        cancel: bool,
    ) -> Action {
        let (ocx, ocy, ooy) = (self.cx, self.cy, self.oy);

        if whole {
            self.selflag = SelFlag::Char;
            self.cursor_start_of_line(sink, look, host);
        }
        self.start_selection(sink, look, host);
        for _ in 1..input.prefix {
            self.cursor_down(sink, look, host, false);
        }
        self.cursor_end_of_line(sink, look, host);

        if input.has_session {
            if pipe {
                self.copy_pipe(sink, look, host, input);
            } else {
                self.copy_selection(sink, look, host, input);
            }

            if cancel {
                return Action::Cancel;
            }
        }
        self.clear_selection(sink, look, host);

        self.cx = ocx;
        self.cy = ocy;
        self.oy = ooy;

        Action::Redraw
    }
}

#[cfg(test)]
mod tests {
    use super::super::command::CoreCommand as C;
    use super::super::state::LineNumbers;
    use super::super::state::testing::{TestHost, look, mode};
    use super::*;
    use crate::screen::writer::testing::Recorder;

    const VI: ModeKey = ModeKey::Vi;
    const EMACS: ModeKey = ModeKey::Emacs;

    /// Three lines on a screen of three, the cursor at the start of
    /// "one two".
    fn three() -> CopyMode {
        mode(10, 3, &["one two", "three", "four"])
    }

    /// Runs `cmd` on `m` with `input` and `keys`.
    fn run(m: &mut CopyMode, host: &TestHost, keys: ModeKey, cmd: C, input: &CommandInput<'_>) -> Action {
        m.run_command(&mut Recorder::default(), &look(keys), host, cmd, input)
    }

    /// Starts a selection at the cursor and moves right `n` cells.
    fn select(m: &mut CopyMode, host: &TestHost, keys: ModeKey, n: u32) {
        m.start_selection(&mut Recorder::default(), &look(keys), host);
        run(m, host, keys, C::CursorRight, &CommandInput::with_prefix(n));
    }

    /// What the host was asked to do, as text.
    fn done(host: &TestHost) -> Vec<String> {
        host.done.take()
    }

    /// A `PasteAdd` effect as the test host logs it.
    fn paste_add(prefix: Option<&str>, data: &str) -> String {
        format!(
            "{:?}",
            CopyEffect::PasteAdd {
                prefix: prefix.map(|p| p.as_bytes().to_vec()),
                data: data.as_bytes().to_vec()
            }
        )
    }

    #[test]
    fn vi_keys_copy_the_cell_under_the_cursor_and_emacs_keys_do_not() {
        let host = TestHost::default();
        let mut m = three();
        select(&mut m, &host, VI, 2);
        let input = CommandInput { copy_prefix: Some(b"p"), ..CommandInput::with_prefix(1) };
        assert_eq!(run(&mut m, &host, VI, C::CopySelection, &input), Action::Redraw);
        assert_eq!(done(&host), ["ClipboardSet".to_string(), paste_add(Some("p"), "one")]);
        assert!(m.screen.sel.is_none());

        let mut m = three();
        select(&mut m, &host, EMACS, 2);
        assert_eq!(run(&mut m, &host, EMACS, C::CopySelectionNoClear, &input), Action::Nothing);
        assert_eq!(done(&host), ["ClipboardSet".to_string(), paste_add(Some("p"), "on")]);
        assert!(m.screen.sel.is_some());
    }

    #[test]
    fn the_flags_leave_out_the_clipboard_and_the_buffer() {
        let host = TestHost::default();
        let mut m = three();
        select(&mut m, &host, VI, 2);
        let input = CommandInput { paste: false, ..CommandInput::with_prefix(1) };
        run(&mut m, &host, VI, C::CopySelectionNoClear, &input);
        assert_eq!(done(&host), ["ClipboardSet"]);
        let input = CommandInput { clipboard: false, ..CommandInput::with_prefix(1) };
        run(&mut m, &host, VI, C::CopySelectionNoClear, &input);
        assert_eq!(done(&host), [paste_add(None, "one")]);
        // Without set-clipboard nothing is written to the clipboard.
        let mut l = look(VI);
        l.set_clipboard = false;
        m.run_command(&mut Recorder::default(), &l, &host, C::CopySelectionNoClear, &CommandInput::with_prefix(1));
        assert_eq!(done(&host), [paste_add(None, "one")]);
    }

    #[test]
    fn without_a_session_only_a_pipe_runs() {
        let host = TestHost::default();
        let mut m = three();
        select(&mut m, &host, VI, 2);
        let input = CommandInput { has_session: false, ..CommandInput::with_prefix(1) };
        run(&mut m, &host, VI, C::CopySelectionNoClear, &input);
        run(&mut m, &host, VI, C::AppendSelection, &input);
        assert_eq!(done(&host), Vec::<String>::new());
        run(&mut m, &host, VI, C::StartOfLine, &CommandInput::with_prefix(1));
        select(&mut m, &host, VI, 2);
        assert_eq!(run(&mut m, &host, VI, C::PipeNoClear, &input), Action::Move);
        assert_eq!(done(&host), [r#"Pipe { command: None, input: [111, 110, 101] }"#]);
    }

    #[test]
    fn a_pipe_runs_with_nothing_selected() {
        let host = TestHost::default();
        let mut m = three();
        let input = CommandInput { pipe_command: Some(b"cat"), ..CommandInput::with_prefix(1) };
        assert_eq!(run(&mut m, &host, VI, C::CopyPipe, &input), Action::Redraw);
        // Nothing is copied.
        assert_eq!(done(&host), [r#"Pipe { command: Some([99, 97, 116]), input: [] }"#]);
    }

    #[test]
    fn append_puts_the_selection_after_the_top_buffer() {
        let host = TestHost::default();
        let mut m = three();
        select(&mut m, &host, VI, 2);
        assert_eq!(run(&mut m, &host, VI, C::AppendSelectionAndCancel, &CommandInput::with_prefix(1)), Action::Cancel);
        assert_eq!(done(&host), ["ClipboardSet".to_string(), format!("{:?}", CopyEffect::PasteAppend { data: b"one".to_vec() })]);
    }

    #[test]
    fn the_clipboard_is_written_past_a_wait_for_a_redraw_only_with_line_numbers() {
        let host = TestHost::default();
        let mut m = three();
        select(&mut m, &host, VI, 2);
        let mut l = look(VI);
        l.line_numbers = LineNumbers::Absolute;
        m.run_command(&mut Recorder::default(), &l, &host, C::CopySelectionNoClear, &CommandInput::with_prefix(1));
        assert_eq!(
            done(&host),
            ["take redraw".to_string(), "restore redraw".to_string(), "ClipboardSet".to_string(), paste_add(None, "one")]
        );
        // The append does not, as in 3.8.
        m.run_command(&mut Recorder::default(), &l, &host, C::AppendSelection, &CommandInput::with_prefix(1));
        assert_eq!(done(&host)[0], "ClipboardSet");
    }

    #[test]
    fn copy_line_copies_lines_and_puts_the_cursor_back() {
        let host = TestHost::default();
        let mut m = three();
        run(&mut m, &host, VI, C::CursorRight, &CommandInput::with_prefix(4));
        let at = (m.cx, m.cy, m.oy);
        assert_eq!(run(&mut m, &host, VI, C::CopyLine, &CommandInput::with_prefix(2)), Action::Redraw);
        assert_eq!(done(&host), ["ClipboardSet".to_string(), paste_add(None, "one two\nthree")]);
        assert_eq!((m.cx, m.cy, m.oy), at);
        assert!(m.screen.sel.is_none());

        // To the end of the line from the cursor, and the cancel leaves
        // the selection.
        assert_eq!(run(&mut m, &host, VI, C::CopyEndOfLineAndCancel, &CommandInput::with_prefix(1)), Action::Cancel);
        assert_eq!(done(&host), ["ClipboardSet".to_string(), paste_add(None, "two")]);
    }

    #[test]
    fn without_a_selection_the_match_under_the_cursor_is_copied() {
        let host = TestHost::default();
        let mut m = three();
        m.searchstr = Some("one".to_string());
        m.search(&mut Recorder::default(), &look(VI), &host, 1, 0);
        done(&host);
        assert_eq!(m.get_selection(VI), Some(b"one".to_vec()));
        assert_eq!(three().get_selection(VI), None);
    }
}
