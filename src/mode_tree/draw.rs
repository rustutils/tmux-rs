// Copyright (c) 2017 Nicholas Marriott <nicholas.marriott@gmail.com>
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

//! The drawing of a mode tree, written from 3.8's `mode_tree_draw`.
//!
//! Each line is a prefix and a text. The prefix (the line's key, the
//! branches and the mark of an item with children) is
//! [`PREFIX_FORMAT`], expanded with the line's `mode_tree_*` values and
//! laid out with `format_draw`, so its lines are ACS characters and its
//! colours theme colours. The text is the item's name, aligned with the
//! names at its depth when the item asks for it, a `*` when tagged, and
//! then the item's own text. The selected line is drawn in
//! tree-mode-selection-style across the whole line, a tagged line in
//! theme cyan. Below the lines is the preview box in
//! tree-mode-border-style with a title of the item's name, the sort, the
//! view and the filter. The mode draws the preview itself
//! ([`PreviewArea`]).
//!
//! The drawing goes through a [`ScreenWriter`] on the mode's screen. What
//! needs the server comes from a [`TreeHost`]: expanding a format in the
//! pane's format tree and laying an expanded format out (`format_draw`'s
//! layout, which parses its styles).

#![forbid(unsafe_code)]

use tmux_format::draw::Drawn;
use tmux_format::format_width;
use tmux_types::colour_theme;

use super::tree::{ModeTree, Preview};
use super::TreeItemId;
use crate::screen_writer::{ScreenWriter, WriterSink};
use crate::{GRID_DEFAULT_CELL, GridCell, KEYC_NONE, box_lines};

/// The style the prefix is drawn in (`MODE_TREE_PREFIX_STYLE`).
macro_rules! prefix_style {
    () => {
        "#[fg=themelightgrey]#[bg=default]#[noacs]"
    };
}

/// A line's prefix (`MODE_TREE_PREFIX_FORMAT`): the key in brackets
/// padded to the widest key, a branch for each level above the line's
/// parent (blank below a last item), the line's own branch, and - or +
/// for an expanded or collapsed item with children.
pub const PREFIX_FORMAT: &str = concat!(
    prefix_style!(),
    "#{p/#{mode_tree_key_width}:",
    "#{?#{!=:#{mode_tree_key},},(#{mode_tree_key}),}}",
    "#{R:#{?mode_tree_parent_last,    ,",
    "#[acs]x",
    prefix_style!(),
    "   },",
    "#{mode_tree_repeat}}",
    "#{?mode_tree_branch,",
    "#[acs]#{?mode_tree_last,mq,tq}+",
    prefix_style!(),
    " ,}",
    "#{?mode_tree_has_children,",
    "#{?mode_tree_expanded,#[fg=themered]-",
    prefix_style!(),
    " ,",
    "#[fg=themegreen]+",
    prefix_style!(),
    " },",
    "#{?mode_tree_flat,,  }}"
);

/// The colour of a tagged line: themecyan, the theme's slot 8.
const TAGGED: i32 = colour_theme(8);

/// What the tree is drawn with, read by the adapter for each draw.
pub struct TreeLook {
    /// tree-mode-selection-style on the default cell.
    pub selection: GridCell,
    /// tree-mode-border-style on the default cell.
    pub border: GridCell,
    /// The view the preview shows, for its title (3.8's
    /// `mode_tree_view_name`).
    pub view_name: Option<&'static str>,
}

impl Default for TreeLook {
    fn default() -> Self {
        Self {
            selection: GRID_DEFAULT_CELL,
            border: GRID_DEFAULT_CELL,
            view_name: None,
        }
    }
}

/// What the drawing asks of the server.
pub trait TreeHost {
    /// Expands `template` in the pane's format tree with `values` added
    /// (`format_add`, then `format_expand`).
    fn expand(&mut self, template: &str, values: &[(&str, String)]) -> Vec<u8>;

    /// Lays the expanded format `text` out in `available` columns with
    /// `base` as the default cell (`format_draw`'s layout). With
    /// `default_colours` the styles keep the colours of `base`.
    fn layout(&mut self, base: &GridCell, available: u32, text: &[u8], default_colours: bool) -> Drawn;
}

/// Where the mode draws its preview of `item`: `sx` by `sy` cells from
/// the writer's cursor, which the drawing left at the box's inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewArea {
    pub item: TreeItemId,
    pub sx: u32,
    pub sy: u32,
}

/// Lays `text` out with `format_draw` in `available` columns at the
/// cursor, with `base` as the default cell. With `default_colours` the
/// styles keep the colours of `base`.
fn draw_format<S: WriterSink>(
    w: &mut ScreenWriter<'_, S>,
    host: &mut impl TreeHost,
    base: &GridCell,
    available: u32,
    text: &[u8],
    default_colours: bool,
) {
    let drawn = host.layout(base, available, text, default_colours);
    w.drawn(&drawn, available);
}

/// `%*s` of C's printf: `name` padded with spaces to `width` bytes, on
/// the left for a positive width and on the right for a negative one.
fn pad(name: &str, width: i32) -> String {
    let n = width.unsigned_abs() as usize;
    if width >= 0 {
        format!("{name:>n$}")
    } else {
        format!("{name:<n$}")
    }
}

impl<T> ModeTree<T> {
    /// Draws the lines and the preview box with its title on a cleared
    /// screen (3.8's `mode_tree_draw` up to the mode's preview). Returns
    /// where the mode draws the preview, with the cursor left there, or
    /// None when the preview is off or there is no room for it.
    pub fn draw<S: WriterSink>(
        &self,
        w: &mut ScreenWriter<'_, S>,
        look: &TreeLook,
        host: &mut impl TreeHost,
    ) -> Option<PreviewArea> {
        if self.lines.is_empty() {
            return None;
        }
        let (width, h) = (self.width, self.height);
        if width == 0 || h == 0 {
            return None;
        }

        let mut gc0 = GRID_DEFAULT_CELL;
        let mut gc = look.selection;
        let (dfg, dfg0) = (gc.fg, gc0.fg);

        w.clear_screen(8);

        let keylen = self
            .lines
            .iter()
            .map(|l| self.item(l.item))
            .filter(|i| i.key != KEYC_NONE)
            .map(|i| i.keystr.len() + 3)
            .max()
            .unwrap_or(0);

        let maxdepth = self.lines.iter().map(|l| l.depth).max().unwrap_or(0) as usize;
        let mut alignlen = vec![0; maxdepth + 1];
        for line in &self.lines {
            let item = self.item(line.item);
            if item.align != 0 && item.name.len() > alignlen[line.depth as usize] {
                alignlen[line.depth as usize] = item.name.len();
            }
        }

        let last_shown = (self.offset + h).wrapping_sub(1);
        for (i, line) in self.lines.iter().enumerate() {
            let i = i as u32;
            if i < self.offset {
                continue;
            }
            if i > last_shown {
                break;
            }
            let item = self.item(line.item);
            let y = i - self.offset;
            w.cursor_move(Some(0), Some(y), false);

            let parent_last = line.depth != 0
                && item.parent().is_some_and(|p| self.lines[self.item(p).line as usize].last);
            let flag = |b: bool| if b { "1" } else { "0" }.to_string();
            let values = [
                (
                    "mode_tree_key",
                    if item.key != KEYC_NONE { item.keystr.clone() } else { String::new() },
                ),
                ("mode_tree_key_width", keylen.to_string()),
                ("mode_tree_selected", flag(i == self.current)),
                ("mode_tree_repeat", line.depth.saturating_sub(1).to_string()),
                ("mode_tree_branch", flag(line.depth != 0)),
                ("mode_tree_parent_last", flag(parent_last)),
                ("mode_tree_has_children", flag(item.has_children())),
                ("mode_tree_last", flag(line.last)),
                ("mode_tree_expanded", flag(item.expanded)),
                ("mode_tree_flat", flag(line.flat)),
            ];
            let prefix = host.expand(PREFIX_FORMAT, &values);
            let prefix_width = format_width(&prefix).min(width);

            let tag = if item.tagged { "*" } else { "" };
            let separator = if item.text.is_some() { "#[fg=themelightgrey]: #[default]" } else { "" };
            let text = format!(
                "{}{tag}{separator}",
                pad(&item.name, item.align * alignlen[line.depth as usize] as i32)
            );
            let left = width.saturating_sub(prefix_width);
            let text_width = format_width(text.as_bytes()).min(left);
            let used = prefix_width + text_width;

            if item.tagged {
                gc.fg = TAGGED;
                gc0.fg = TAGGED;
            }

            let selected = i == self.current;
            let (prefix_base, base) = if selected { (gc, gc) } else { (GRID_DEFAULT_CELL, gc0) };
            w.clear_end_of_line(if selected { gc.bg as u32 } else { 8 });
            draw_format(w, host, &prefix_base, prefix_width, &prefix, selected);
            if left != 0 {
                w.cursor_move(Some(prefix_width), Some(y), false);
                draw_format(w, host, &base, left, text.as_bytes(), selected);
                if let Some(own) = &item.text
                    && used < width
                {
                    w.cursor_move(Some(used), Some(y), false);
                    draw_format(w, host, &base, width - used, own, selected);
                }
            }

            if item.tagged {
                gc.fg = dfg;
                gc0.fg = dfg0;
            }
        }

        if self.preview == Preview::Off {
            return None;
        }
        let sy = w.screen().grid.sy;
        if sy <= 4 || h < 2 || sy - h <= 4 || width <= 4 {
            return None;
        }

        let mut id = self.lines[self.current as usize].item;
        if self.item(id).draw_as_parent {
            id = self.item(id).parent().expect("an item drawn as its parent has one");
        }
        let item = self.item(id);

        w.cursor_move(Some(0), Some(h), false);
        let mut no_titles = |_: &GridCell, _: u32, _: &str| Drawn::default();
        w.draw_box(width, sy - h, box_lines::BOX_LINES_DEFAULT, Some(&look.border), None, &mut no_titles);

        let title = if self.sort_crit.order_seq.is_empty() {
            format!(" {}", item.name)
        } else {
            let view = look.view_name.map_or(String::new(), |v| format!(" (view: {v})"));
            format!(
                " {} (sort: {}{}){view}",
                item.name,
                self.sort_crit.order.map_or("", crate::sort::SortOrder::name),
                if self.sort_crit.reversed { ", reversed" } else { "" },
            )
        };
        if width as usize - 2 >= title.len() {
            w.cursor_move(Some(1), Some(h), false);
            w.nputs(-1, &look.border, title.as_bytes());
            let state = if self.no_matches { "no matches" } else { "active" };
            if self.filter.is_some() && width as usize - 2 >= title.len() + 10 + state.len() + 2 {
                w.nputs(-1, &look.border, b" (filter: ");
                w.nputs(-1, &look.border, state.as_bytes());
                w.nputs(-1, &look.border, b") ");
            } else {
                w.nputs(-1, &look.border, b" ");
            }
        }

        let (box_x, box_y) = (width - 4, sy - h - 2);
        if box_x == 0 || box_y == 0 {
            return None;
        }
        w.cursor_move(Some(2), Some(h + 1), false);
        Some(PreviewArea {
            item: id,
            sx: box_x,
            sy: box_y,
        })
    }
}
