//! How copy mode searches.
//!
//! The functions here are window-copy.c's search over the backing
//! screen's grid: a plain search compares cells with the cells of the
//! text searched for (laid out on a screen of one line), a regular
//! expression runs over the text of a line and the lines wrapped after
//! it, and the offsets of a match are turned back into cells. The
//! methods of `CopyMode` jump to a match (`search`), mark the matches on
//! the lines shown or in the whole history (`search_marks`), and run the
//! search commands.
//!
//! What the search needs from outside comes from the host: the time,
//! for the timeouts, and the search remembered by the pane, which the
//! next search in another mode of the pane starts from.

#![forbid(unsafe_code)]

use std::ffi::CStr;

use super::command::{Action, CommandInput};
use super::draw::Offline;
use super::state::{CopyHost, CopyLook, CopyMode, window_copy, window_copy_mark};
use crate::screen_writer::{ScreenWriter, WriterSink, WriterState, make_collect_list};
use crate::{GRID_DEFAULT_CELL, Grid, GridFlag, GridLine, GridLineFlag, modekey, screen};
use tmux_regsub::Regex;

/// How long a search may take in all, in milliseconds.
const SEARCH_TIMEOUT: u64 = 10000;
/// How long marking the matches in the whole history may take before
/// only the lines shown are marked, in milliseconds.
const SEARCH_ALL_TIMEOUT: u64 = 200;
/// The most columns of wrapped lines a regular expression runs over.
const SEARCH_MAX_LINE: u32 = 2000;

/// The characters that make a search text a regular expression. A
/// search for a regular expression without any of them is a plain one.
const REGEX_CHARACTERS: &[u8] = b"^$*+()?[].\\";

/// The search a pane remembers (`wp->searchstr` and `wp->searchregex`):
/// a search in a mode of the pane with the same text and kind marks only
/// the lines shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SavedSearch {
    /// The text last searched for.
    pub(crate) text: Option<String>,
    /// Whether it was a regular expression (1) or not (0).
    pub(crate) regex: i32,
}

/// Whether cell `px` of line `py` of `gd` matches cell `spx` of the text
/// searched for, on the first line of `sgd` (`window_copy_search_compare`).
/// With `cis` a character of one byte is compared without its case.
fn compare(gd: &Grid, px: u32, py: u32, sgd: &Grid, spx: u32, cis: bool) -> bool {
    let gc = gd.get_cell(px, py);
    let ud = &gc.data;
    let sgc = sgd.get_cell(spx, 0);
    let sud = &sgc.data;

    // A tab in the text to search for is a cell that holds the tab
    // byte. It matches a tab cell, whatever its width.
    if sud.data[0] == b'\t' && sud.size == 1 && gc.flags.intersects(GridFlag::TAB) {
        return true;
    }

    if ud.size != sud.size || ud.width != sud.width {
        return false;
    }

    if cis && ud.size == 1 {
        return ud.data[0].to_ascii_lowercase() == sud.data[0];
    }

    ud.data[..ud.size as usize] == sud.data[..ud.size as usize]
}

/// Whether the text of `sgd` matches at column `ax` of line `py`, over
/// the lines wrapped after it. A tab cell matches one cell of the text
/// and takes its columns.
fn matches_at(gd: &Grid, sgd: &Grid, ax: u32, py: u32, cis: bool) -> bool {
    let endline = gd.hsize + gd.sy - 1;
    // C-style: bx ends at sgd.sx on full match, otherwise stops early.
    let mut bx: u32 = 0;
    // The columns of tabs matched so far beyond one each: a tab is one
    // cell of the text to search for and several here.
    let mut padding: u32 = 0;
    while bx < sgd.sx {
        let mut px = ax + bx + padding;
        let mut pywrap = py;
        // Wrap line.
        while px >= gd.sx && pywrap < endline {
            if !gd.line(pywrap).flags.intersects(GridLineFlag::WRAPPED) {
                break;
            }
            px -= gd.sx;
            pywrap += 1;
        }
        // We have run off the end of the Grid.
        if px.wrapping_sub(padding) >= gd.sx {
            break;
        }
        let gc = gd.get_cell(px, pywrap);
        if gc.flags.intersects(GridFlag::TAB) {
            padding += u32::from(gc.data.width).saturating_sub(1);
        }
        if !compare(gd, px, pywrap, sgd, bx, cis) {
            break;
        }
        bx += 1;
    }
    bx == sgd.sx
}

/// The first column from `first` up to `last` of line `py` where the
/// text of `sgd` matches (`window_copy_search_lr`).
fn search_lr(gd: &Grid, sgd: &Grid, py: u32, first: u32, last: u32, cis: bool) -> Option<u32> {
    (first..last).find(|&ax| matches_at(gd, sgd, ax, py, cis))
}

/// The last column before `last` and after `first` of line `py` where
/// the text of `sgd` matches (`window_copy_search_rl`).
fn search_rl(gd: &Grid, sgd: &Grid, py: u32, first: u32, last: u32, cis: bool) -> Option<u32> {
    let mut ax = last;
    while ax > first {
        if matches_at(gd, sgd, ax - 1, py, cis) {
            return Some(ax - 1);
        }
        ax -= 1;
    }
    None
}

/// Adds the text of cell `px` of `gl`, which is line `py` of `gd`, to
/// `out` and returns how many bytes it added (`window_copy_cellstring`):
/// a space past the cells the line has, nothing for padding, a tab for a
/// tab cell, otherwise the cell's character.
fn cellstring(gd: &Grid, gl: &GridLine, px: u32, py: u32, out: &mut Vec<u8>) -> usize {
    let Some(gce) = gl.celldata.get(px as usize) else {
        out.push(b' ');
        return 1;
    };
    if gce.flags.intersects(GridFlag::PADDING) {
        return 0;
    }
    if let Some(packed) = gce.packed() {
        out.push(packed.data);
        return 1;
    }
    // A tab cell is a tab in the text a regex runs over.
    if gce.flags.intersects(GridFlag::TAB) {
        out.push(b'\t');
        return 1;
    }
    let gc = gd.get_cell(px, py);
    let data = gc.data.initialized_slice();
    out.extend_from_slice(data);
    data.len()
}

/// Adds the text of columns `first` to `last` of line `py` to `buf`
/// (`window_copy_stringify`). Nothing for a line the grid does not
/// have.
fn stringify(gd: &Grid, py: u32, first: u32, last: u32, buf: &mut Vec<u8>) {
    let Some(gl) = gd.peek_line(py) else {
        return;
    };
    for ax in first..last {
        cellstring(gd, gl, ax, py, buf);
    }
}

/// The text a regular expression runs over from column `first` of line
/// `py`: the rest of the line and the lines wrapped after it, up to
/// about `SEARCH_MAX_LINE` columns, ending in a NUL as C's string does.
/// Also gives how many cells the text covers.
fn line_text(gd: &Grid, py: u32, first: u32) -> (Vec<u8>, u32) {
    let mut buf = Vec::new();
    stringify(gd, py, first, gd.sx, &mut buf);
    let mut len = gd.sx - first;
    let endline = gd.hsize + gd.sy - 1;
    let mut pywrap = py;
    while pywrap <= endline && len < SEARCH_MAX_LINE {
        if !gd.line(pywrap).flags.intersects(GridLineFlag::WRAPPED) {
            break;
        }
        pywrap += 1;
        stringify(gd, pywrap, 0, gd.sx, &mut buf);
        len += gd.sx;
    }
    buf.push(0);
    (buf, len)
}

/// The text of `buf` up to its first NUL, as C reads a string.
fn cstr(buf: &[u8]) -> &CStr {
    CStr::from_bytes_until_nul(buf).expect("text ends in a NUL")
}

/// Moves `ppx`, `ppy` to the cell where the text at the start of `s`
/// begins, looking at `ncells` cells from there over wrapped lines
/// (`window_copy_cstrtocellpos`). `s` ends at its first NUL. When the
/// text is not found the place is one past the cells looked at.
fn cstrtocellpos(gd: &Grid, ncells: u32, ppx: &mut u32, ppy: &mut u32, s: &[u8]) {
    let s = cstr(s).to_bytes();

    // Populate the array of cell data: each cell's text as a range of
    // `data`.
    let mut data: Vec<u8> = Vec::new();
    let mut cells: Vec<(usize, usize)> = Vec::with_capacity(ncells as usize);
    let mut px = *ppx;
    let mut pywrap = *ppy;
    let Some(mut gl) = gd.peek_line(pywrap) else {
        return;
    };
    for _ in 0..ncells {
        let start = data.len();
        let dlen = cellstring(gd, gl, px, pywrap, &mut data);
        cells.push((start, dlen));
        px += 1;
        if px == gd.sx {
            px = 0;
            pywrap += 1;
            let Some(next) = gd.peek_line(pywrap) else {
                break;
            };
            gl = next;
        }
    }
    // The grid may end before ncells cells were read (3.8 sets the
    // count to the cells filled).
    let ncells = cells.len() as u32;

    // Locate starting cell.
    let len = s.len();
    let mut cell = 0u32;
    while cell < ncells {
        let mut ccell = cell;
        let mut pos = 0;
        let mut matched = true;
        while ccell < ncells {
            if pos >= len {
                matched = false;
                break;
            }
            let (start, mut dlen) = cells[ccell as usize];
            if dlen == 1 {
                if s[pos] != data[start] {
                    matched = false;
                    break;
                }
                pos += 1;
            } else {
                if dlen > len - pos {
                    dlen = len - pos;
                }
                if s[pos..pos + dlen] != data[start..start + dlen] {
                    matched = false;
                    break;
                }
                pos += dlen;
            }
            ccell += 1;
        }
        if matched {
            break;
        }
        cell += 1;
    }

    // If not found this will be one past the end.
    px = *ppx + cell;
    pywrap = *ppy;
    while px >= gd.sx {
        px -= gd.sx;
        pywrap += 1;
    }

    *ppx = px;
    *ppy = pywrap;
}

/// The first match of `reg` from column `first` of line `py` that
/// starts before `last`, as its column and its width in cells
/// (`window_copy_search_lr_regex`). A match may run on over wrapped
/// lines. An empty match counts as none.
fn search_lr_regex(gd: &Grid, py: u32, first: u32, last: u32, reg: &Regex) -> Option<(u32, u32)> {
    // This can happen during search if the last match was the last
    // character on a line.
    if first >= last {
        return None;
    }

    // Set flags for regex search.
    let not_bol = first != 0;

    // Need to look at the entire string.
    let (buf, mut len) = line_text(gd, py, first);

    if let Some((so, eo)) = reg.find(cstr(&buf), not_bol)
        && so != eo
    {
        let mut foundx = first;
        let mut foundy = py;
        cstrtocellpos(gd, len, &mut foundx, &mut foundy, &buf[so..]);
        if foundy == py && foundx < last {
            let px = foundx;
            len -= foundx - first;
            cstrtocellpos(gd, len, &mut foundx, &mut foundy, &buf[eo..]);
            let mut sx = foundx;
            while foundy > py {
                sx += gd.sx;
                foundy -= 1;
            }
            sx -= px;
            return Some((px, sx));
        }
    }
    None
}

/// The last match of `reg` on line `py` that starts after `first` and
/// before `last`, as its column and width (`window_copy_search_rl_regex`).
fn search_rl_regex(gd: &Grid, py: u32, first: u32, last: u32, reg: &Regex) -> Option<(u32, u32)> {
    // Set flags for regex search.
    let not_bol = first != 0;

    // Need to look at the entire string.
    let (buf, len) = line_text(gd, py, first);

    last_regex(gd, py, first, last, len, &buf, reg, not_bol)
}

/// The last match of `reg` in `buf`, the text of line `py` from column
/// `first` over `len` cells, that starts before `last`
/// (`window_copy_last_regex`). A match that runs past `last` or onto
/// the next line is taken at once.
#[expect(clippy::too_many_arguments)]
fn last_regex(
    gd: &Grid,
    py: u32,
    first: u32,
    last: u32,
    mut len: u32,
    buf: &[u8],
    reg: &Regex,
    not_bol: bool,
) -> Option<(u32, u32)> {
    let mut px = 0;
    let mut savepx = 0;
    let mut savesx = 0;

    let mut foundx = first;
    let mut foundy = py;
    let mut oldx = first;
    while let Some((so, eo)) = reg.find(cstr(&buf[px..]), not_bol) {
        if so == eo {
            break;
        }
        cstrtocellpos(gd, len, &mut foundx, &mut foundy, &buf[px + so..]);
        if foundy > py || foundx >= last {
            break;
        }
        len -= foundx - oldx;
        savepx = foundx;
        cstrtocellpos(gd, len, &mut foundx, &mut foundy, &buf[px + eo..]);
        if foundy > py || foundx >= last {
            let mut sx = foundx;
            while foundy > py {
                sx += gd.sx;
                foundy -= 1;
            }
            return Some((savepx, sx - savepx));
        }
        savesx = foundx - savepx;
        len -= savesx;
        oldx = foundx;
        px += eo;
    }

    (savesx > 0).then_some((savepx, savesx))
}

/// For a backward search for a regular expression whose match starts a
/// line wrapped from the one before: the longest match over the wrapped
/// lines before that ends where this one does
/// (`window_copy_search_back_overlap`). `ppy` is one more than the line
/// of the match, as in the caller's loop.
fn search_back_overlap(
    gd: &Grid,
    reg: &Regex,
    ppx: &mut u32,
    sx: u32,
    ppy: &mut u32,
    endline: u32,
) {
    let mut found = true;

    let mut oldendx = *ppx + sx;
    let mut oldendy = *ppy - 1;
    while oldendx > gd.sx - 1 {
        oldendx -= gd.sx;
        oldendy += 1;
    }
    let mut endx = oldendx;
    let mut endy = oldendy;
    let mut px = *ppx;
    let mut py = *ppy;
    while found
        && px == 0
        && py - 1 > endline
        && gd.line(py - 2).flags.intersects(GridLineFlag::WRAPPED)
        && endx == oldendx
        && endy == oldendy
    {
        py -= 1;
        let m = search_rl_regex(gd, py - 1, 0, gd.sx, reg);
        found = m.is_some();
        if let Some((mx, sx)) = m {
            px = mx;
            endx = px + sx;
            endy = py - 1;
            while endx > gd.sx - 1 {
                endx -= gd.sx;
                endy += 1;
            }
            if endx == oldendx && endy == oldendy {
                *ppx = px;
                *ppy = py;
            }
        }
    }
}

/// Moves `fx`, `fy` one cell left over the whole grid of `s`, to the
/// end of the line before at the start of a line
/// (`window_copy_move_left`). At the top left it stays unless `wrap`,
/// which goes to the bottom right.
fn move_left(s: &screen, fx: &mut u32, fy: &mut u32, wrap: bool) {
    let gd = &s.grid;
    if *fx == 0 {
        // left
        if *fy == 0 {
            // top
            if wrap {
                *fx = gd.sx - 1;
                *fy = gd.hsize + gd.sy - 1;
            }
            return;
        }
        *fx = gd.sx - 1;
        *fy -= 1;
    } else {
        *fx -= 1;
    }
}

/// Moves `fx`, `fy` one cell right over the whole grid of `s`
/// (`window_copy_move_right`). At the bottom right it stays unless
/// `wrap`, which goes to the top left.
fn move_right(s: &screen, fx: &mut u32, fy: &mut u32, wrap: bool) {
    let gd = &s.grid;
    if *fx == gd.sx - 1 {
        // right
        if *fy == gd.hsize + gd.sy - 1 {
            // bottom
            if wrap {
                *fx = 0;
                *fy = 0;
            }
            return;
        }
        *fx = 0;
        *fy += 1;
    } else {
        *fx += 1;
    }
}

/// Whether `text` has no upper case ASCII letter
/// (`window_copy_is_lowercase`): such a search ignores case.
fn is_lowercase(text: &[u8]) -> bool {
    text.iter().all(|&b| b == b.to_ascii_lowercase())
}

/// Compiles the text of the first line of `sgd` as an extended regular
/// expression, without case when `cis`. None when it does not compile.
fn compile(sgd: &Grid, cis: bool) -> Option<Regex> {
    let mut sbuf = Vec::new();
    stringify(sgd, 0, 0, sgd.sx, &mut sbuf);
    sbuf.push(0);
    let mut cflags = libc::REG_EXTENDED;
    if cis {
        cflags |= libc::REG_ICASE;
    }
    Regex::new(cstr(&sbuf), cflags)
}

/// `text` laid out on a screen of one line as wide as it is
/// (`screen_write_nputs` on a screen of `screen_write_strlen` columns),
/// written without a terminal over `sink`.
fn text_screen<S: WriterSink>(sink: &mut S, text: &str) -> screen {
    let width = crate::screen_writer::text_width(text.as_bytes()) as u32;
    let mut ss = screen::new(width, 1, 0);
    ss.write_list = Some(make_collect_list(1));
    let mut st = WriterState::new();
    let mut offline = Offline(sink);
    let mut w = ScreenWriter::new(&mut ss, &mut st, &mut offline);
    w.nputs(-1, &GRID_DEFAULT_CELL, text.as_bytes());
    w.collect_end();
    w.collect_flush(false, "screen_write_stop");
    ss
}

impl CopyMode {
    /// Looks for the text of `sgd` from `fx`, `fy` to `endline` and moves
    /// there when found (`window_copy_search_jump`). `direction` is 0
    /// for up, otherwise down. With `wrap` the search goes on from the
    /// other end of the grid when nothing is found.
    #[expect(clippy::too_many_arguments)]
    fn search_jump<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        sgd: &Grid,
        mut fx: u32,
        fy: u32,
        endline: u32,
        cis: bool,
        wrap: bool,
        direction: i32,
        regex: bool,
    ) -> bool {
        let mut reg: Option<Regex> = None;
        if regex {
            reg = compile(sgd, cis);
            if reg.is_none() {
                return false;
            }
        }

        let gd = &self.backing.grid;
        let mut px = 0;
        let mut found = false;
        let mut i = 0;
        if direction != 0 {
            for line in fy..=endline {
                i = line;
                let m = match &reg {
                    Some(reg) => search_lr_regex(gd, i, fx, gd.sx, reg).map(|m| m.0),
                    None => search_lr(gd, sgd, i, fx, gd.sx, cis),
                };
                if let Some(x) = m {
                    px = x;
                    found = true;
                    break;
                }
                fx = 0;
            }
        } else {
            i = fy + 1;
            while endline < i {
                match &reg {
                    Some(reg) => {
                        if let Some((x, sx)) = search_rl_regex(gd, i - 1, 0, fx + 1, reg) {
                            px = x;
                            found = true;
                            search_back_overlap(gd, reg, &mut px, sx, &mut i, endline);
                        }
                    }
                    None => {
                        if let Some(x) = search_rl(gd, sgd, i - 1, 0, fx + 1, cis) {
                            px = x;
                            found = true;
                        }
                    }
                }
                if found {
                    i -= 1;
                    break;
                }
                fx = gd.sx - 1;
                i -= 1;
            }
        }
        let (sx, last) = (gd.sx, gd.hsize + gd.sy - 1);

        if found {
            self.scroll_to(sink, look, host, px, i, true);
            return true;
        }
        if wrap {
            return self.search_jump(
                sink,
                look,
                host,
                sgd,
                if direction != 0 { 0 } else { sx - 1 },
                if direction != 0 { 0 } else { last },
                fy,
                cis,
                false,
                direction,
                regex,
            );
        }
        false
    }

    /// Moves `fx`, `fy` past the end of the match it is in
    /// (`window_copy_move_after_search_mark`).
    fn move_after_search_mark(&self, fx: &mut u32, fy: &mut u32, wrap: bool) {
        let s = &*self.backing;
        let marks = self.searchmark.as_deref();

        if let Some(start) = self.search_mark_at(*fx, *fy)
            && window_copy_mark(marks, start as usize) != 0
        {
            while let Some(at) = self.search_mark_at(*fx, *fy) {
                if window_copy_mark(marks, at as usize) != window_copy_mark(marks, start as usize) {
                    break;
                }
                // Stop if not wrapping and at the end of the Grid.
                if !wrap
                    && *fx == s.grid.sx - 1
                    && *fy == s.grid.hsize + s.grid.sy - 1
                {
                    break;
                }

                move_right(s, fx, fy, wrap);
            }
        }
    }

    /// Searches for the mode's search text and moves to the match
    /// (`window_copy_search`), up when `direction` is 0, otherwise down.
    /// A regular expression without any of its special characters is
    /// searched for as text. Marks the matches and draws the screen
    /// again. Returns whether a match was found.
    pub(crate) fn search<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        direction: i32,
        mut regex: i32,
    ) -> bool {
        let text = self.searchstr.clone().unwrap_or_default();

        if regex != 0 && !text.bytes().any(|b| REGEX_CHARACTERS.contains(&b)) {
            regex = 0;
        }

        self.searchdirection = direction;

        if self.timeout {
            return false;
        }

        let saved = host.saved_search();
        let visible_only = if self.searchall || saved.text.is_none() || saved.regex != regex {
            self.searchall = false;
            false
        } else {
            saved.text.as_deref() == Some(text.as_str())
        };
        if !visible_only && self.searchmark.is_some() {
            self.searchmark = None;
        }
        host.save_search(SavedSearch { text: Some(text.clone()), regex });

        let mut fx = self.cx;
        let mut fy = self.cursor_line();

        let ss = text_screen(sink, &text);

        let wrap = look.wrap_search;
        let cis = is_lowercase(text.as_bytes());
        let keys = look.keys;

        let endline = if direction != 0 {
            // Behave according to mode-keys. If it is emacs, search forward
            // leaves the cursor after the match. If it is vi, the cursor
            // remains at the beginning of the match, regardless of
            // direction, which means that we need to start the next search
            // after the term the cursor is currently on when searching
            // forward.
            if keys == modekey::MODEKEY_VI {
                if self.searchmark.is_some() {
                    self.move_after_search_mark(&mut fx, &mut fy, wrap);
                } else {
                    // When there are no search marks, start the search
                    // after the current cursor position.
                    move_right(&self.backing, &mut fx, &mut fy, wrap);
                }
            }
            self.backing.grid.hsize + self.backing.grid.sy - 1
        } else {
            move_left(&self.backing, &mut fx, &mut fy, wrap);
            0
        };

        let found = self.search_jump(
            sink, look, host, &ss.grid, fx, fy, endline, cis, wrap, direction, regex != 0,
        );
        if found {
            self.search_marks(sink, host, Some(&ss), regex, visible_only);
            fx = self.cx;
            fy = self.cursor_line();

            // When searching forward, if the cursor is not at the beginning
            // of the mark, search again.
            if direction != 0
                && let Some(at) = self.search_mark_at(fx, fy)
                && at > 0
                && self.searchmark.is_some()
                && window_copy_mark(self.searchmark.as_deref(), at as usize)
                    == window_copy_mark(self.searchmark.as_deref(), at as usize - 1)
            {
                self.move_after_search_mark(&mut fx, &mut fy, wrap);
                self.search_jump(
                    sink, look, host, &ss.grid, fx, fy, endline, cis, wrap, direction, regex != 0,
                );
                fx = self.cx;
                fy = self.cursor_line();
            }

            if direction != 0 {
                // When in Emacs mode, position the cursor just after the mark.
                if keys == modekey::MODEKEY_EMACS {
                    self.move_after_search_mark(&mut fx, &mut fy, wrap);
                    self.cx = fx;
                    // C's unsigned arithmetic: fy is below the history size
                    // while the view is scrolled back.
                    self.cy = (fy + self.oy).wrapping_sub(self.backing.grid.hsize);
                }
            } else {
                // When searching backward, position the cursor at the
                // beginning of the mark.
                if let Some(start) = self.search_mark_at(fx, fy) {
                    while let Some(at) = self.search_mark_at(fx, fy)
                        && self.searchmark.is_some()
                        && window_copy_mark(self.searchmark.as_deref(), at as usize)
                            == window_copy_mark(self.searchmark.as_deref(), start as usize)
                    {
                        self.cx = fx;
                        // C's unsigned arithmetic: fy is below the history
                        // size while the view is scrolled back.
                        self.cy = (fy + self.oy).wrapping_sub(self.backing.grid.hsize);
                        if at == 0 {
                            break;
                        }

                        move_left(&self.backing, &mut fx, &mut fy, false);
                    }
                }
            }
        }
        self.redraw_screen(sink, look, host);

        found
    }

    /// Searches up (`window_copy_search_up`).
    pub(crate) fn search_up<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        regex: i32,
    ) -> bool {
        self.search(sink, look, host, 0, regex)
    }

    /// Searches down (`window_copy_search_down`).
    pub(crate) fn search_down<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        regex: i32,
    ) -> bool {
        self.search(sink, look, host, 1, regex)
    }

    /// The absolute lines the search marks cover: from the start of the
    /// wrapped line the top row is part of to the line after the bottom
    /// row (`window_copy_visible_lines`).
    fn visible_lines(&self) -> (u32, u32) {
        let gd = &self.backing.grid;

        let mut start = gd.hsize - self.oy;
        while start > 0 {
            let wrapped = gd
                .peek_line(start - 1)
                .is_some_and(|gl| gl.flags.intersects(GridLineFlag::WRAPPED));
            if !wrapped {
                break;
            }
            start -= 1;
        }
        (start, gd.hsize - self.oy + gd.sy)
    }

    /// Marks a match of `width` cells at `px`, `py` and returns how many
    /// columns it takes (`window_copy_search_mark_match`). A plain search
    /// counts cells of the text searched for, so every tab in the match
    /// adds its other columns.
    fn search_mark_match(&mut self, px: u32, py: u32, width: u32, regex: i32) -> u32 {
        let (sx, sy) = (self.backing.grid.sx, self.backing.grid.sy);
        let mut w = width;

        if let Some(b) = self.search_mark_at(px, py) {
            w = clip_width(width, b, sx, sy);
            let mut i = b;
            while i < b + w {
                if regex == 0 {
                    let gc = self.backing.grid.get_cell(px + (i - b), py);
                    if gc.flags.intersects(GridFlag::TAB) {
                        w += u32::from(gc.data.width).saturating_sub(1);
                    }
                    w = clip_width(w, b, sx, sy);
                }
                if let Some(marks) = &mut self.searchmark
                    && marks[i as usize] == 0
                {
                    marks[i as usize] = self.searchgen;
                }
                i += 1;
            }
            if self.searchgen == u8::MAX {
                self.searchgen = 1;
            } else {
                self.searchgen += 1;
            }
        }
        w
    }

    /// Makes the search marks for the mode's search text, or for the
    /// text on `ssp` (`window_copy_search_marks`). With `visible_only`
    /// only the lines shown are searched, otherwise all of them and the
    /// matches are counted. Marking everything that takes longer than
    /// `SEARCH_ALL_TIMEOUT` marks only the lines shown, and a search
    /// that takes longer than `SEARCH_TIMEOUT` stops and removes the
    /// marks. Returns false for a regular expression that does not
    /// compile.
    pub(crate) fn search_marks<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        host: &H,
        ssp: Option<&screen>,
        regex: i32,
        visible_only: bool,
    ) -> bool {
        let text = self.searchstr.clone().unwrap_or_default();
        // An empty text matches everywhere without moving on: no command
        // searches for one.
        debug_assert!(!text.is_empty(), "search marks for no text");
        let own;
        let ss = match ssp {
            Some(ss) => ss,
            None => {
                own = text_screen(sink, &text);
                &own
            }
        };
        let mut width = ss.grid.sx;

        let cis = is_lowercase(text.as_bytes());

        let mut reg: Option<Regex> = None;
        if regex != 0 {
            reg = compile(&ss.grid, cis);
            if reg.is_none() {
                return false;
            }
        }
        let tstart = host.timer();

        let (mut start, mut end);
        let mut stop: u64 = 0;
        if visible_only {
            (start, end) = self.visible_lines();
        } else {
            start = 0;
            end = self.backing.grid.hsize + self.backing.grid.sy;
            stop = host.timer() + SEARCH_ALL_TIMEOUT;
        }

        let mut nfound: u32 = 0;
        let mut stopped = false;
        loop {
            let gd_size = self.backing.grid.sx as usize * self.backing.grid.sy as usize;
            self.searchmark = Some(vec![0; gd_size]);
            self.searchgen = 1;

            for py in start..end {
                let mut px = 0;
                loop {
                    let gd = &self.backing.grid;
                    if let Some(reg) = &reg {
                        let Some((mx, sx)) = search_lr_regex(gd, py, px, gd.sx, reg) else {
                            break;
                        };
                        px = mx;
                        width = sx;
                        // A match that ends in a tab takes in the tab's
                        // columns (3.8 asks for a cell wider than two).
                        let last = gd.get_cell((px + width).wrapping_sub(1), py);
                        if last.data.width > 2 {
                            width += u32::from(last.data.width) - 1;
                        }
                    } else {
                        let Some(mx) = search_lr(gd, &ss.grid, py, px, gd.sx, cis) else {
                            break;
                        };
                        px = mx;
                    }
                    nfound += 1;
                    px += self.search_mark_match(px, py, width, regex);
                }

                let t = host.timer();
                if t - tstart > SEARCH_TIMEOUT {
                    self.timeout = true;
                    break;
                }
                if stop != 0 && t > stop {
                    stopped = true;
                    break;
                }
            }
            if self.timeout {
                self.searchmark = None;
                return true;
            }

            if stopped && stop != 0 {
                // Try again but just the visible context.
                (start, end) = self.visible_lines();
                stop = 0;
                continue;
            }

            if !visible_only {
                if stopped {
                    self.searchcount = if nfound > 1000 {
                        1000
                    } else if nfound > 100 {
                        100
                    } else if nfound > 10 {
                        10
                    } else {
                        -1
                    };
                    self.searchmore = true;
                } else {
                    self.searchcount = nfound as i32;
                    self.searchmore = false;
                }
            }
            return true;
        }
    }

    /// Makes the search marks again after the view moved, if marks are
    /// shown and the search has not timed out. C calls
    /// `window_copy_search_marks` under this condition wherever it
    /// scrolls.
    pub(crate) fn search_marks_again<S: WriterSink, H: CopyHost>(&mut self, sink: &mut S, host: &H) {
        if self.searchmark.is_some() && !self.timeout {
            let regex = self.searchregex as i32;
            self.search_marks(sink, host, None, regex, true);
        }
    }

    /// The text of the match the cursor is in or just after
    /// (`window_copy_match_at_cursor`), None without one.
    pub(crate) fn match_at_cursor(&self) -> Option<String> {
        let gd = &self.backing.grid;
        let sx = gd.sx;
        let marks = self.searchmark.as_deref()?;

        let cy = self.cursor_line();
        let mut at = self.search_mark_at(self.cx, cy)?;

        // Allow one position after the match.
        if window_copy_mark(Some(marks), at as usize) == 0 {
            if at == 0 {
                return None;
            }
            at -= 1;
            if window_copy_mark(Some(marks), at as usize) == 0 {
                return None;
            }
        }
        let (start, end) = self.match_start_end(at);

        let mut buf: Vec<u8> = Vec::new();
        // Cells will not be set in the marked array unless they are valid
        // text and wrapping will be taken care of, so we can just copy.
        for at in start..=end {
            let py = at / sx;
            let px = at - (py * sx);

            let gc = gd.get_cell(px, gd.hsize + py - self.oy);
            if gc.flags.intersects(GridFlag::TAB) {
                // A tab, not the spaces it is drawn as.
                buf.push(b'\t');
            } else if !gc.flags.intersects(GridFlag::PADDING) {
                buf.extend(gc.data.initialized_slice());
            }
        }
        Some(String::from_utf8(buf).unwrap())
    }

    /// Runs `search-again` (or `search-reverse` when `reverse`): the last
    /// search `prefix` times, in its direction or the other one.
    pub(crate) fn search_again<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        prefix: u32,
        reverse: bool,
    ) -> Action {
        let regex = self.searchregex as i32;
        let up = match self.searchtype {
            window_copy::WINDOW_COPY_SEARCHUP => !reverse,
            window_copy::WINDOW_COPY_SEARCHDOWN => reverse,
            _ => return Action::Move,
        };
        for _ in 0..prefix {
            if up {
                self.search_up(sink, look, host, regex);
            } else {
                self.search_down(sink, look, host, regex);
            }
        }
        Action::Move
    }

    /// Runs `search-forward`, `search-backward` and their `-text` forms:
    /// the search text from the command (`input.search`, already
    /// expanded for -F) `prefix` times, up when `up`, as a regular
    /// expression when `regex`.
    pub(crate) fn search_command<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        input: &CommandInput<'_>,
        up: bool,
        regex: bool,
    ) -> Action {
        // window_copy_expand_search_string
        let Some(text) = input.search else {
            return Action::Move;
        };
        self.searchstr = Some(String::from_utf8_lossy(text).into_owned());

        if self.searchstr.is_some() {
            self.searchtype = if up {
                window_copy::WINDOW_COPY_SEARCHUP
            } else {
                window_copy::WINDOW_COPY_SEARCHDOWN
            };
            self.searchregex = regex;
            self.timeout = false;
            for _ in 0..input.prefix {
                if up {
                    self.search_up(sink, look, host, regex as i32);
                } else {
                    self.search_down(sink, look, host, regex as i32);
                }
            }
        }
        Action::Move
    }

    /// Runs `search-forward-incremental` (`forward`) and
    /// `search-backward-incremental`: the argument is the text typed so
    /// far after a character that says which way to go (`=` the
    /// command's own way, `+` down, `-` up). A changed text starts again
    /// from where the search started, an empty one clears the marks.
    pub(crate) fn search_incremental<S: WriterSink, H: CopyHost>(
        &mut self,
        sink: &mut S,
        look: &CopyLook,
        host: &H,
        input: &CommandInput<'_>,
        forward: bool,
    ) -> Action {
        let arg = input.arg.unwrap_or_default();
        let ss = self.searchstr.clone();
        let mut action = Action::Move;

        self.timeout = false;

        let prefix = arg.first().copied().unwrap_or(0);
        let rest = if arg.is_empty() { arg } else { &arg[1..] };
        let rest_str = String::from_utf8_lossy(rest);
        if self.searchx == -1 || self.searchy == -1 {
            self.searchx = self.cx as i32;
            self.searchy = self.cy as i32;
            self.searcho = self.oy as i32;
        } else if ss.as_deref().is_some_and(|s| s != rest_str.as_ref()) {
            self.cx = self.searchx as u32;
            self.cy = self.searchy as u32;
            self.oy = self.searcho as u32;
            // 3.8 then puts the cursor at the limit of its line, wherever
            // it was on the line.
            let py = self.cursor_line();
            self.cx = self.cursor_limit(py, false, look.keys);
            action = Action::Redraw;
        }
        if rest.is_empty() {
            self.searchmark = None;
            return Action::Redraw;
        }
        let down = match prefix {
            b'=' => forward,
            b'+' => true,
            b'-' => false,
            _ => return action,
        };
        self.searchtype = if down {
            window_copy::WINDOW_COPY_SEARCHDOWN
        } else {
            window_copy::WINDOW_COPY_SEARCHUP
        };
        self.searchregex = false;
        self.searchstr = Some(rest_str.into_owned());
        let found = if down {
            self.search_down(sink, look, host, 0)
        } else {
            self.search_up(sink, look, host, 0)
        };
        if !found {
            self.searchmark = None;
            return Action::Redraw;
        }
        action
    }
}

/// `width` cut so that a mark of that width from `b` stays on the
/// screen of `sx` by `sy` cells (`window_copy_clip_width`).
fn clip_width(width: u32, b: u32, sx: u32, sy: u32) -> u32 {
    if b + width > sx * sy {
        (sx * sy).saturating_sub(b)
    } else {
        width
    }
}

#[cfg(test)]
mod tests {
    use super::super::state::testing::{TestHost, look, mode};
    use super::*;
    use crate::screen_writer::testing::Recorder;

    const VI: modekey = modekey::MODEKEY_VI;
    const EMACS: modekey = modekey::MODEKEY_EMACS;

    /// Five lines on a screen of three: "one" and "two x" are history,
    /// the cursor is at the start of "three".
    fn five() -> CopyMode {
        mode(10, 3, &["one", "two x", "three", "X four", "five xx"])
    }

    /// Searches `m` for `text` in `direction` (0 up) with `keys`.
    fn find(m: &mut CopyMode, host: &TestHost, keys: modekey, text: &str, direction: i32, regex: bool) -> bool {
        m.searchstr = Some(text.to_string());
        m.searchregex = regex;
        m.search(&mut Recorder::default(), &look(keys), host, direction, regex as i32)
    }

    #[test]
    fn a_search_down_goes_to_the_next_match_and_wraps() {
        let host = TestHost::default();
        let mut m = five();
        assert!(find(&mut m, &host, VI, "x", 1, false));
        // Without upper case the case is ignored.
        assert_eq!((m.cx, m.cursor_line()), (0, 3));
        assert!(find(&mut m, &host, VI, "x", 1, false));
        assert_eq!((m.cx, m.cursor_line()), (5, 4));
        assert!(find(&mut m, &host, VI, "x", 1, false));
        assert_eq!((m.cx, m.cursor_line()), (6, 4));
        // At the end it goes on from the top.
        assert!(find(&mut m, &host, VI, "x", 1, false));
        assert_eq!((m.cx, m.cursor_line()), (4, 1));
        assert_eq!(m.searchcount, 4);
    }

    #[test]
    fn upper_case_is_searched_as_it_is() {
        let host = TestHost::default();
        let mut m = five();
        assert!(find(&mut m, &host, VI, "X", 0, false));
        assert_eq!((m.cx, m.cursor_line()), (0, 3));
        assert_eq!(m.searchcount, 1);
    }

    #[test]
    fn without_wrap_search_nothing_past_the_end_is_found() {
        let host = TestHost::default();
        let mut m = five();
        let mut no_wrap = look(VI);
        no_wrap.wrap_search = false;
        m.searchstr = Some("one".to_string());
        assert!(!m.search(&mut Recorder::default(), &no_wrap, &host, 1, 0));
        assert_eq!((m.cx, m.cursor_line()), (0, 2));
        assert!(m.search(&mut Recorder::default(), &no_wrap, &host, 0, 0));
        assert_eq!((m.cx, m.cursor_line()), (0, 0));
    }

    #[test]
    fn emacs_keys_leave_the_cursor_after_a_match_found_downwards() {
        let host = TestHost::default();
        let mut m = five();
        assert!(find(&mut m, &host, EMACS, "fou", 1, false));
        assert_eq!((m.cx, m.cursor_line()), (5, 3));
        assert_eq!(m.match_at_cursor().as_deref(), Some("fou"));
    }

    #[test]
    fn a_regex_finds_a_match_in_the_last_cell_of_the_grid() {
        let host = TestHost::default();
        let mut m = mode(5, 2, &["start", "1234z"]);
        assert!(find(&mut m, &host, VI, "z$", 1, true));
        assert_eq!((m.cx, m.cursor_line()), (4, 1));
        assert!(find(&mut m, &host, VI, "[0-9]z", 0, true));
        assert_eq!((m.cx, m.cursor_line()), (3, 1));
        assert_eq!(m.match_at_cursor().as_deref(), Some("4z"));
    }

    #[test]
    fn a_regex_without_special_characters_is_plain_text() {
        let host = TestHost::default();
        let mut m = five();
        assert!(find(&mut m, &host, VI, "four", 1, true));
        assert_eq!(host.saved.borrow().regex, 0);
        assert!(find(&mut m, &host, VI, "f.ve", 1, true));
        assert_eq!(host.saved.borrow().regex, 1);
        assert_eq!((m.cx, m.cursor_line()), (0, 4));
    }

    #[test]
    fn a_regex_that_does_not_compile_finds_nothing() {
        let host = TestHost::default();
        let mut m = five();
        assert!(!find(&mut m, &host, VI, "(x", 1, true));
        assert_eq!((m.cx, m.cursor_line()), (0, 2));
    }

    #[test]
    fn the_pane_remembers_the_search() {
        let host = TestHost::default();
        let mut m = five();
        find(&mut m, &host, VI, "x", 1, false);
        assert_eq!(*host.saved.borrow(), SavedSearch { text: Some("x".to_string()), regex: 0 });
    }

    #[test]
    fn a_search_that_takes_too_long_stops_and_leaves_no_marks() {
        let host = TestHost { tick: SEARCH_TIMEOUT, ..TestHost::default() };
        let mut m = five();
        find(&mut m, &host, VI, "x", 1, false);
        assert!(m.timeout);
        assert!(m.searchmark.is_none());
        // Until the next search command, searching does nothing.
        assert!(!find(&mut m, &host, VI, "x", 1, false));
    }

    #[test]
    fn marking_everything_that_takes_long_marks_only_what_is_shown() {
        let host = TestHost { tick: SEARCH_ALL_TIMEOUT, ..TestHost::default() };
        let mut m = five();
        find(&mut m, &host, VI, "x", 1, false);
        assert!(!m.timeout);
        assert!(m.searchmore);
        assert_eq!(m.searchcount, -1);
        assert!(m.searchmark.is_some());
    }

    #[test]
    fn an_incremental_search_starts_again_when_the_text_changes() {
        let host = TestHost::default();
        let mut m = five();
        let vi = look(VI);
        let run = |m: &mut CopyMode, arg: &[u8]| {
            let input = CommandInput {
                prefix: 1,
                arg: Some(arg),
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
            };
            m.search_incremental(&mut Recorder::default(), &vi, &host, &input, true)
        };
        assert_eq!(run(&mut m, b"=fi"), Action::Move);
        assert_eq!((m.cx, m.cursor_line()), (0, 4));
        // Another text starts from where the search began.
        assert_eq!(run(&mut m, b"=fo"), Action::Redraw);
        assert_eq!((m.cx, m.cursor_line()), (2, 3));
        // No match clears the marks.
        assert_eq!(run(&mut m, b"=zz"), Action::Redraw);
        assert!(m.searchmark.is_none());
        assert_eq!(run(&mut m, b"="), Action::Redraw);
    }

    #[test]
    fn cells_and_text_are_found_over_wrapped_lines() {
        let host = TestHost::default();
        // "abcdefgh" wraps after five columns.
        let mut m = mode(5, 3, &["xx", "abcdefgh", "end"]);
        assert!(find(&mut m, &host, VI, "def", 0, false));
        assert_eq!((m.cx, m.cursor_line()), (3, 1));
        assert!(find(&mut m, &host, VI, "d.f", 0, true));
        assert_eq!((m.cx, m.cursor_line()), (3, 1));
        assert_eq!(m.match_at_cursor().as_deref(), Some("def"));
    }
}
