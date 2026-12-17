//! The tree of a choose mode (tree, client, buffer and customize mode):
//! what mode-tree.c keeps besides the screen, the callbacks and the
//! prompt, as safe code.
//!
//! Items live in a Vec and refer to their parent and children by
//! [`TreeItemId`]. Each holds the mode's own value `T`. A mode builds the
//! tree again whenever what it shows may have changed: [`ModeTree::begin_build`]
//! keeps each tag's expanded and tagged state and drops the items, the
//! mode adds its items again with [`ModeTree::add`], and
//! [`ModeTree::build_lines`] lays the expanded part out as lines. The
//! current line and the first line shown (`offset`) are line numbers.
//!
//! Keys that only move, tag, expand or collapse are carried out here.
//! What needs the mode (building, swapping, searching with its callback,
//! the prompts) comes back as a [`TreeKey`] for the adapter to do.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::ffi::{CStr, CString};

use crate::keys::codes::{
    KEYC_IS_MOUSE, KEYC_META, KEYC_NONE, KEYC_UNKNOWN, KEYC_WHEELDOWN_PANE, KEYC_WHEELUP_PANE,
    KeyCode, Keyc,
};
use crate::keys::string::key_string_lookup_key;
use crate::sort::SortCriteria;

/// An item of the tree, valid until the next build.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TreeItemId(usize);

/// An item: the mode's value and what the tree knows about it.
pub struct Item<T> {
    parent: Option<TreeItemId>,
    children: Vec<TreeItemId>,
    /// The mode's value.
    pub data: T,
    /// The mode's key for the item, which keeps its state across builds.
    pub tag: u64,
    pub name: String,
    /// The text after the name, a format drawn with its styles.
    pub text: Option<Vec<u8>>,
    pub expanded: bool,
    pub tagged: bool,
    /// The preview shows the parent's (customize mode's key lines).
    pub draw_as_parent: bool,
    /// May not be tagged.
    pub no_tag: bool,
    /// How the name lines up with the names at its depth: 1 on the
    /// right, -1 on the left, 0 not at all (`mode_tree_align`).
    pub align: i32,
    /// The item's line, when it is shown.
    pub line: u32,
    /// The key that chooses it, `KEYC_NONE` for none.
    pub key: KeyCode,
    /// The key's name, empty for none.
    pub keystr: String,
}

impl<T> Item<T> {
    pub fn parent(&self) -> Option<TreeItemId> {
        self.parent
    }

    pub fn has_children(&self) -> bool {
        !self.children.is_empty()
    }
}

/// A line of the laid out tree.
#[derive(Clone, Copy, Debug)]
pub struct Line {
    pub item: TreeItemId,
    pub depth: u32,
    /// The last of its siblings.
    pub last: bool,
    /// No sibling has children, so no expand marks are drawn.
    pub flat: bool,
}

/// A mode's choice of key for an item on a line.
pub type LineKeys<'a, T> = &'a mut dyn FnMut(&T, u32) -> KeyCode;

/// Which way a search goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchDir {
    Forward,
    Backward,
}

/// What the adapter must do after [`ModeTree::key`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeKey {
    /// Done, or not a key of the tree. The key goes on to the mode.
    Pass,
    /// The mode closes.
    Close,
    /// A line's key chose it: it is current, and the key goes on to the
    /// mode as Enter.
    Choose,
    /// The tree is built again.
    Rebuild,
    /// The current line swaps with the next one at its depth, up for a
    /// direction below 0, if the mode agrees.
    Swap(i32),
    /// The search prompt opens.
    SearchPrompt,
    /// The filter prompt opens.
    FilterPrompt,
    /// The filter was cleared (3.8's c): the prompt closes and the tree
    /// is built again.
    ClearFilter,
    /// The search runs again in the direction set.
    Search,
    /// The preview was turned on or off: the tree is built again.
    Preview,
}

/// How much room the preview takes (3.8's `MODE_TREE_PREVIEW_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preview {
    Off,
    /// Two thirds of the screen are the tree, or half when it has few
    /// lines.
    Normal,
    /// A quarter of the screen is the tree, or as much as its lines.
    Big,
}

impl Preview {
    /// The preview of a mode started with -N `n` times (`mode_tree_start`):
    /// once turns it off, twice makes it big.
    pub fn from_flag_count(n: u32) -> Self {
        match n {
            0 => Self::Normal,
            1 => Self::Off,
            _ => Self::Big,
        }
    }

    /// The size after v: off, big, normal, off (3.8's order).
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Big,
            Self::Normal => Self::Off,
            Self::Big => Self::Normal,
        }
    }
}

/// The tree, its lines and the place in them.
pub struct ModeTree<T> {
    items: Vec<Item<T>>,
    roots: Vec<TreeItemId>,
    /// The expanded and tagged state of each tag before the build, the
    /// first item found with the tag.
    saved: HashMap<u64, (bool, bool)>,

    pub lines: Vec<Line>,
    /// The depth of the last list laid out (mode-tree.c's `depth`).
    pub depth: u32,
    pub width: u32,
    /// The lines the tree has on the screen, the rest is the preview.
    pub height: u32,
    pub offset: u32,
    pub current: u32,

    /// How big the preview is.
    pub preview: Preview,
    pub search: Option<CString>,
    /// The search is all lower case, so it ignores case (3.8).
    pub search_icase: bool,
    pub filter: Option<Vec<u8>>,
    /// The filter matched nothing, so the tree was built without it.
    pub no_matches: bool,
    pub search_dir: SearchDir,
    /// The help shows over the tree (3.8's F1 and C-h).
    pub help: bool,
    /// How the items are sorted. Its `order_seq` is the mode's orders,
    /// which O cycles through.
    pub sort_crit: SortCriteria,
}

impl<T> ModeTree<T> {
    pub fn new(preview: Preview, filter: Option<Vec<u8>>, sort_crit: SortCriteria) -> Self {
        Self {
            items: Vec::new(),
            roots: Vec::new(),
            saved: HashMap::new(),
            lines: Vec::new(),
            depth: 0,
            width: 0,
            height: 0,
            offset: 0,
            current: 0,
            preview,
            search: None,
            search_icase: false,
            filter,
            no_matches: false,
            search_dir: SearchDir::Forward,
            help: false,
            sort_crit,
        }
    }

    pub fn item(&self, id: TreeItemId) -> &Item<T> {
        &self.items[id.0]
    }

    pub fn item_mut(&mut self, id: TreeItemId) -> &mut Item<T> {
        &mut self.items[id.0]
    }

    /// Whether the tree has no items.
    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// The current line's item, None for no lines.
    pub fn current_item(&self) -> Option<TreeItemId> {
        self.lines.get(self.current as usize).map(|l| l.item)
    }

    /// The tag of the current line's item.
    pub fn current_tag(&self) -> Option<u64> {
        self.current_item().map(|id| self.item(id).tag)
    }

    /// Keeps each tag's state and drops every item and line, before the
    /// mode adds its items again.
    pub fn begin_build(&mut self) {
        self.saved.clear();
        let mut stack: Vec<TreeItemId> = self.roots.iter().rev().copied().collect();
        while let Some(id) = stack.pop() {
            let item = &self.items[id.0];
            self.saved.entry(item.tag).or_insert((item.expanded, item.tagged));
            stack.extend(item.children.iter().rev());
        }
        self.items.clear();
        self.roots.clear();
        self.lines.clear();
    }

    /// Drops every item and line (the mode is closing).
    pub fn clear(&mut self) {
        self.items.clear();
        self.roots.clear();
        self.lines.clear();
        self.saved.clear();
    }

    /// Forgets the state kept by [`ModeTree::begin_build`].
    pub fn end_build(&mut self) {
        self.saved.clear();
    }

    /// Adds an item under `parent`, or at the top (`mode_tree_add`). An
    /// item whose tag was in the tree before keeps its expanded state,
    /// and its tag when the parent is expanded. A new one is expanded
    /// unless `expanded` says otherwise.
    pub fn add(
        &mut self,
        parent: Option<TreeItemId>,
        data: T,
        tag: u64,
        name: &str,
        text: Option<&[u8]>,
        expanded: Option<bool>,
    ) -> TreeItemId {
        let (expanded, tagged) = match self.saved.get(&tag) {
            Some(&(was_expanded, was_tagged)) => {
                let parent_expanded = parent.is_none_or(|p| self.items[p.0].expanded);
                (was_expanded, parent_expanded && was_tagged)
            }
            None => (expanded.unwrap_or(true), false),
        };
        let id = TreeItemId(self.items.len());
        self.items.push(Item {
            parent,
            children: Vec::new(),
            data,
            tag,
            name: name.to_string(),
            text: text.map(<[u8]>::to_vec),
            expanded,
            tagged,
            draw_as_parent: false,
            no_tag: false,
            align: 0,
            line: 0,
            key: KEYC_NONE,
            keystr: String::new(),
        });
        match parent {
            Some(p) => self.items[p.0].children.push(id),
            None => self.roots.push(id),
        }
        id
    }

    /// Takes an item and what is under it out of the tree
    /// (`mode_tree_remove`).
    pub fn remove(&mut self, id: TreeItemId) {
        match self.items[id.0].parent {
            Some(p) => self.items[p.0].children.retain(|&c| c != id),
            None => self.roots.retain(|&c| c != id),
        }
    }

    /// Every item in the tree's order with its depth, expanded or not.
    #[cfg(test)]
    pub fn walk(&self) -> Vec<(u32, TreeItemId)> {
        let mut out = Vec::new();
        let mut stack: Vec<(u32, TreeItemId)> = self.roots.iter().rev().map(|&id| (0, id)).collect();
        while let Some((depth, id)) = stack.pop() {
            out.push((depth, id));
            stack.extend(self.items[id.0].children.iter().rev().map(|&c| (depth + 1, c)));
        }
        out
    }

    /// The items at the level of `id`: its parent's children or the top.
    fn siblings(&self, id: TreeItemId) -> &[TreeItemId] {
        match self.items[id.0].parent {
            Some(p) => &self.items[p.0].children,
            None => &self.roots,
        }
    }

    fn next_sibling(&self, id: TreeItemId) -> Option<TreeItemId> {
        let siblings = self.siblings(id);
        let i = siblings.iter().position(|&s| s == id)?;
        siblings.get(i + 1).copied()
    }

    fn prev_sibling(&self, id: TreeItemId) -> Option<TreeItemId> {
        let siblings = self.siblings(id);
        let i = siblings.iter().position(|&s| s == id)?;
        i.checked_sub(1).map(|i| siblings[i])
    }

    /// Lays the expanded part of the tree out as lines
    /// (`mode_tree_build_lines`) and gives each line's item its key:
    /// `keys` for a mode that picks its own (`KEYC_UNKNOWN` is none),
    /// otherwise 0 to 9 and M-a to M-z.
    pub fn build_lines(&mut self, mut keys: Option<LineKeys<'_, T>>) {
        self.lines.clear();
        let roots = self.roots.clone();
        self.build_level(&roots, 0, &mut keys);
    }

    fn build_level(
        &mut self,
        level: &[TreeItemId],
        depth: u32,
        keys: &mut Option<LineKeys<'_, T>>,
    ) {
        let mut flat = true;
        let last = level.last().copied();

        self.depth = depth;
        for &id in level {
            self.lines.push(Line {
                item: id,
                depth,
                last: Some(id) == last,
                flat: false,
            });
            let line = self.lines.len() as u32 - 1;
            self.items[id.0].line = line;
            if !self.items[id.0].children.is_empty() {
                flat = false;
            }
            if self.items[id.0].expanded {
                let children = self.items[id.0].children.clone();
                self.build_level(&children, depth + 1, keys);
            }

            let key = match keys {
                Some(keys) => match keys(&self.items[id.0].data, line) {
                    KEYC_UNKNOWN => KEYC_NONE,
                    key => key,
                },
                None if line < 10 => KeyCode::from(b'0') + KeyCode::from(line),
                None if line < 36 => KEYC_META | (KeyCode::from(b'a') + KeyCode::from(line - 10)),
                None => KEYC_NONE,
            };
            let item = &mut self.items[id.0];
            item.key = key;
            item.keystr = if key == KEYC_NONE {
                String::new()
            } else {
                key_string_lookup_key(key, 0)
            };
        }
        for &id in level {
            for line in &mut self.lines {
                if line.item == id {
                    line.flat = flat;
                }
            }
        }
    }

    /// The line of the item with `tag` (`mode_tree_get_tag`).
    pub fn find_tag(&self, tag: u64) -> Option<usize> {
        self.lines.iter().position(|l| self.items[l.item.0].tag == tag)
    }

    /// Makes the line of the item with `tag` current, scrolled so it
    /// shows (`mode_tree_set_current`). Says whether it was found.
    ///
    /// Without such a line the current line stays where it was, so a
    /// removed item leaves the line after it current, or the last line
    /// when the list got shorter than that (3.8). An empty list keeps
    /// the number, which then names no line.
    pub fn set_current(&mut self, tag: u64) -> bool {
        if let Some(found) = self.find_tag(tag) {
            self.current = found as u32;
            self.check_selected();
            return true;
        }
        if self.current as usize >= self.lines.len() {
            if self.lines.is_empty() {
                return false;
            }
            self.current = self.lines.len() as u32 - 1;
            self.check_selected();
        }
        false
    }

    /// Scrolls as little as it takes for the current line to show, and
    /// for a list that got shorter to leave no empty rows at the bottom
    /// (`mode_tree_check_selected`). A rebuild keeps the scroll position
    /// so (3.8). Nothing shows at a height of 0.
    pub fn check_selected(&mut self) {
        if self.height == 0 {
            return;
        }
        let size = self.lines.len() as u32;
        if size <= self.height {
            self.offset = 0;
        } else if self.offset > size - self.height {
            self.offset = size - self.height;
        }
        if self.current < self.offset {
            self.offset = self.current;
        } else if self.current > self.offset + self.height - 1 {
            self.offset = self.current + 1 - self.height;
        }
    }

    /// The lines the tree has on a screen of `sy` rows with a preview
    /// (`mode_tree_set_height`). With the rows of preview the mode
    /// `asked` for, what they leave. Otherwise, for a normal preview two
    /// thirds (half when the lines are fewer), for a big one a quarter (as
    /// many as the lines when they are fewer, at least 2). The tree takes
    /// the screen when a preview would leave it under 2 rows.
    ///
    /// Under 10 rows with a normal preview or the mode's rows the tree
    /// takes the screen. 3.8 does that for a normal preview only, and a
    /// mode's rows that leave nothing keep the height as it was, which
    /// is 0 at the start: customize mode drew nothing in 12 rows
    /// (ENG-459). This keeps 3.5a's rule for both.
    pub fn set_height(&mut self, sy: u32, asked: Option<u32>) {
        let lines = self.lines.len() as u32;
        match (asked, self.preview) {
            (Some(height), _) => {
                if height < sy {
                    self.height = sy - height;
                }
                if self.height < 10 {
                    self.height = sy;
                }
            }
            (None, Preview::Normal) => {
                self.height = (sy / 3) * 2;
                if self.height > lines {
                    self.height = sy / 2;
                }
                if self.height < 10 {
                    self.height = sy;
                }
            }
            (None, Preview::Big) => {
                self.height = (sy / 4).min(lines).max(2);
            }
            (None, Preview::Off) => self.height = sy,
        }
        if sy.wrapping_sub(self.height) < 2 {
            self.height = sy;
        }
    }

    /// Moves up a line, to the last from the first with `wrap`
    /// (`mode_tree_up`).
    pub fn up(&mut self, wrap: bool) {
        // An empty list has nothing to move to (upstream 2e9c6c25).
        if self.lines.is_empty() {
            return;
        }
        if self.current == 0 {
            if wrap {
                self.current = self.lines.len() as u32 - 1;
                if self.lines.len() as u32 >= self.height {
                    self.offset = self.lines.len() as u32 - self.height;
                }
            }
        } else {
            self.current -= 1;
            if self.current < self.offset {
                self.offset -= 1;
            }
        }
    }

    /// Moves down a line, to the first from the last with `wrap`
    /// (`mode_tree_down`). Says whether it moved.
    pub fn down(&mut self, wrap: bool) -> bool {
        if self.lines.is_empty() {
            return false;
        }
        if self.current == self.lines.len() as u32 - 1 {
            if !wrap {
                return false;
            }
            self.current = 0;
            self.offset = 0;
        } else {
            self.current += 1;
            if self.current > (self.offset + self.height).wrapping_sub(1) {
                self.offset += 1;
            }
        }
        true
    }

    /// Expands the current line's item. Says whether that changed it, and
    /// so whether the tree is to be built again.
    pub fn expand_current(&mut self) -> bool {
        self.set_current_expanded(true)
    }

    fn set_current_expanded(&mut self, expanded: bool) -> bool {
        let Some(id) = self.current_item() else {
            return false;
        };
        let item = &mut self.items[id.0];
        let changed = item.expanded != expanded;
        item.expanded = expanded;
        changed
    }

    /// Expands the item with `tag` if it shows (`mode_tree_expand`), as
    /// [`ModeTree::expand_current`].
    pub fn expand_tag(&mut self, tag: u64) -> bool {
        let Some(found) = self.find_tag(tag) else {
            return false;
        };
        let item = &mut self.items[self.lines[found].item.0];
        let changed = !item.expanded;
        item.expanded = true;
        changed
    }

    /// How many lines are tagged (`mode_tree_count_tagged`).
    pub fn count_tagged(&self) -> u32 {
        self.lines.iter().filter(|l| self.items[l.item.0].tagged).count() as u32
    }

    /// The tagged lines' items in order, or the current one when none is
    /// tagged and `current` is set (the items `mode_tree_each_tagged`
    /// calls back for).
    pub fn tagged_or_current(&self, current: bool) -> Vec<TreeItemId> {
        let tagged: Vec<TreeItemId> = self
            .lines
            .iter()
            .map(|l| l.item)
            .filter(|&id| self.items[id.0].tagged)
            .collect();
        if tagged.is_empty() && current {
            return self.current_item().into_iter().collect();
        }
        tagged
    }

    fn clear_tagged(&mut self, level: &[TreeItemId]) {
        for &id in level {
            self.items[id.0].tagged = false;
            let children = self.items[id.0].children.clone();
            self.clear_tagged(&children);
        }
    }

    /// Tags or untags the current line's item (t). Parents and children
    /// are never both tagged: tagging it untags its parents and what is
    /// under it. With `then_down` (from the mouse) the next line becomes
    /// current.
    fn toggle_tag_current(&mut self, then_down: bool) {
        let Some(id) = self.current_item() else {
            return;
        };
        if self.items[id.0].no_tag {
            return;
        }
        if self.items[id.0].tagged {
            self.items[id.0].tagged = false;
        } else {
            let mut parent = self.items[id.0].parent;
            while let Some(p) = parent {
                self.items[p.0].tagged = false;
                parent = self.items[p.0].parent;
            }
            let children = self.items[id.0].children.clone();
            self.clear_tagged(&children);
            self.items[id.0].tagged = true;
        }
        if then_down {
            self.down(false);
        }
    }

    /// The line the current one swaps with, `direction` lines at a time
    /// (see [`swap_partner`]).
    pub fn swap_target(&self, direction: i32) -> Option<usize> {
        let depths: Vec<u32> = self.lines.iter().map(|l| l.depth).collect();
        swap_partner(&depths, self.current as usize, direction)
    }

    /// Sets the search, or clears it for an empty one. A search in lower
    /// case ignores case, as copy mode's does (3.8).
    pub fn set_search(&mut self, search: Option<&CStr>) {
        self.search = search.filter(|s| !s.is_empty()).map(CStr::to_owned);
        self.search_icase = self.search.as_deref().is_some_and(|s| is_lowercase(s.to_bytes()));
    }

    /// The next item after the current line's that `matches` (given the
    /// search and whether it ignores case), in the direction set, through
    /// every item whether it shows or not, and round to the start
    /// (`mode_tree_search_forward` and `_backward`).
    /// None without a search, or when only the current item matches.
    pub fn search_next(&self, mut matches: impl FnMut(&Item<T>, &CStr, bool) -> bool) -> Option<TreeItemId> {
        let search = self.search.as_ref()?;
        let last = self.current_item()?;
        let mut id = last;
        loop {
            id = match self.search_dir {
                SearchDir::Forward => self.next_in_order(id),
                SearchDir::Backward => self.prev_in_order(id),
            }?;
            if id == last {
                return None;
            }
            if matches(&self.items[id.0], search, self.search_icase) {
                return Some(id);
            }
        }
    }

    /// The item after `id` in a walk of the whole tree, the first at the
    /// end.
    fn next_in_order(&self, mut id: TreeItemId) -> Option<TreeItemId> {
        if let Some(&first) = self.items[id.0].children.first() {
            return Some(first);
        }
        loop {
            if let Some(next) = self.next_sibling(id) {
                return Some(next);
            }
            match self.items[id.0].parent {
                Some(p) => id = p,
                None => return self.roots.first().copied(),
            }
        }
    }

    /// The item before `id` in a walk of the whole tree, the last at the
    /// start.
    fn prev_in_order(&self, id: TreeItemId) -> Option<TreeItemId> {
        let prev = match self.prev_sibling(id) {
            Some(prev) => Some(prev),
            None => match self.items[id.0].parent {
                Some(p) => return Some(p),
                None => self.roots.last().copied(),
            },
        };
        // The last item under it.
        let mut id = prev?;
        while let Some(&last) = self.items[id.0].children.last() {
            id = last;
        }
        Some(id)
    }

    /// Expands every item above `id`, so it shows after a build.
    pub fn expand_parents(&mut self, id: TreeItemId) {
        let mut parent = self.items[id.0].parent;
        while let Some(p) = parent {
            self.items[p.0].expanded = true;
            parent = self.items[p.0].parent;
        }
    }

    /// A key while the help shows (3.8's `mode_tree_key`): mouse and
    /// focus keys are ignored, any other key closes the help and is used
    /// up. Returns whether the help closed.
    pub fn help_key(&mut self, key: KeyCode) -> bool {
        debug_assert!(self.help);
        if KEYC_IS_MOUSE(key)
            || key == Keyc::FocusIn as KeyCode
            || key == Keyc::FocusOut as KeyCode
        {
            return false;
        }
        self.help = false;
        true
    }

    /// Acts on a key that is not a mouse key (the tree part of
    /// `mode_tree_key`), with `mouse` when it came with a mouse event.
    /// The lines are not empty.
    #[expect(clippy::too_many_lines, reason = "predates the lint; splitting it up is separate work")]
    pub fn key(&mut self, key: KeyCode, mouse: bool) -> TreeKey {
        use keys::{Q, ESC, CTRL_LBRACKET, CTRL_G, F1, CTRL_H, UP, K, CTRL_P, DOWN, J, CTRL_N, UP_SHIFT, UPPER_K, DOWN_SHIFT, UPPER_J, PPAGE, CTRL_B, NPAGE, CTRL_F, HOME, G, END, UPPER_G, T, UPPER_T, CTRL_T, UPPER_O, R, LEFT, H, MINUS, RIGHT, L, PLUS, META_MINUS, META_PLUS, QUESTION, SLASH, CTRL_S, N, UPPER_N, F, C, V};
        debug_assert!(!self.lines.is_empty());
        let last = self.lines.len() as u32 - 1;

        if let Some(choice) = self.lines.iter().position(|l| self.items[l.item.0].key == key) {
            self.current = choice as u32;
            return TreeKey::Choose;
        }

        let line = self.lines[self.current as usize];
        let current = line.item;
        match key {
            Q | ESC | CTRL_LBRACKET | CTRL_G => return TreeKey::Close,
            F1 | CTRL_H => self.help = true,
            UP | K | KEYC_WHEELUP_PANE | CTRL_P => self.up(true),
            DOWN | J | KEYC_WHEELDOWN_PANE | CTRL_N => {
                self.down(true);
            }
            UP_SHIFT | UPPER_K => return TreeKey::Swap(-1),
            DOWN_SHIFT | UPPER_J => return TreeKey::Swap(1),
            PPAGE | CTRL_B => {
                for _ in 0..self.height {
                    if self.current == 0 {
                        break;
                    }
                    self.up(true);
                }
            }
            NPAGE | CTRL_F => {
                for _ in 0..self.height {
                    if self.current == last {
                        break;
                    }
                    self.down(true);
                }
            }
            HOME | G => {
                self.current = 0;
                self.offset = 0;
            }
            END | UPPER_G => {
                self.current = last;
                if self.current > self.height.wrapping_sub(1) {
                    self.offset = self.current + 1 - self.height;
                } else {
                    self.offset = 0;
                }
            }
            T => self.toggle_tag_current(mouse),
            UPPER_T => {
                for l in &self.lines {
                    self.items[l.item.0].tagged = false;
                }
            }
            CTRL_T => {
                for i in 0..self.lines.len() {
                    let id = self.lines[i].item;
                    let tagged = match self.items[id.0].parent {
                        None => !self.items[id.0].no_tag,
                        Some(p) => self.items[p.0].no_tag,
                    };
                    self.items[id.0].tagged = tagged;
                }
            }
            UPPER_O => {
                self.sort_crit.next_order();
                return TreeKey::Rebuild;
            }
            R => {
                self.sort_crit.reversed = !self.sort_crit.reversed;
                return TreeKey::Rebuild;
            }
            LEFT | H | MINUS => {
                let target = if line.flat || !self.items[current.0].expanded {
                    self.items[current.0].parent
                } else {
                    Some(current)
                };
                match target {
                    None => self.up(false),
                    Some(id) => {
                        self.items[id.0].expanded = false;
                        self.current = self.items[id.0].line;
                        return TreeKey::Rebuild;
                    }
                }
            }
            RIGHT | L | PLUS => {
                if line.flat || self.items[current.0].expanded {
                    self.down(false);
                } else {
                    self.items[current.0].expanded = true;
                    return TreeKey::Rebuild;
                }
            }
            META_MINUS => {
                for i in 0..self.roots.len() {
                    let id = self.roots[i];
                    self.items[id.0].expanded = false;
                }
                return TreeKey::Rebuild;
            }
            META_PLUS => {
                for i in 0..self.roots.len() {
                    let id = self.roots[i];
                    self.items[id.0].expanded = true;
                }
                return TreeKey::Rebuild;
            }
            QUESTION | SLASH | CTRL_S => {
                self.search_dir = SearchDir::Forward;
                return TreeKey::SearchPrompt;
            }
            N => {
                self.search_dir = SearchDir::Forward;
                return TreeKey::Search;
            }
            UPPER_N => {
                self.search_dir = SearchDir::Backward;
                return TreeKey::Search;
            }
            F => return TreeKey::FilterPrompt,
            C => {
                self.filter = None;
                return TreeKey::ClearFilter;
            }
            V => {
                self.preview = self.preview.next();
                return TreeKey::Preview;
            }
            _ => (),
        }
        TreeKey::Pass
    }
}

/// The keys of the tree, as patterns.
mod keys {
    use crate::keys::codes::{KEYC_CTRL, KEYC_META, KEYC_SHIFT, KeyCode, Keyc};

    const fn k(c: u8) -> KeyCode {
        c as KeyCode
    }
    pub const Q: KeyCode = k(b'q');
    pub const ESC: KeyCode = k(b'\x1b');
    pub const CTRL_G: KeyCode = k(b'g') | KEYC_CTRL;
    pub const F1: KeyCode = Keyc::F1 as KeyCode;
    pub const CTRL_H: KeyCode = k(b'h') | KEYC_CTRL;
    /// C-[, which a terminal with extended keys sends apart from Escape.
    pub const CTRL_LBRACKET: KeyCode = k(b'[') | KEYC_CTRL;
    pub const K: KeyCode = k(b'k');
    pub const CTRL_P: KeyCode = k(b'p') | KEYC_CTRL;
    pub const J: KeyCode = k(b'j');
    pub const CTRL_N: KeyCode = k(b'n') | KEYC_CTRL;
    pub const UPPER_K: KeyCode = k(b'K');
    pub const UPPER_J: KeyCode = k(b'J');
    pub const CTRL_B: KeyCode = k(b'b') | KEYC_CTRL;
    pub const CTRL_F: KeyCode = k(b'f') | KEYC_CTRL;
    pub const G: KeyCode = k(b'g');
    pub const UPPER_G: KeyCode = k(b'G');
    pub const T: KeyCode = k(b't');
    pub const UPPER_T: KeyCode = k(b'T');
    pub const CTRL_T: KeyCode = k(b't') | KEYC_CTRL;
    pub const UPPER_O: KeyCode = k(b'O');
    pub const R: KeyCode = k(b'r');
    pub const H: KeyCode = k(b'h');
    pub const L: KeyCode = k(b'l');
    pub const MINUS: KeyCode = k(b'-');
    pub const PLUS: KeyCode = k(b'+');
    pub const META_MINUS: KeyCode = k(b'-') | KEYC_META;
    pub const META_PLUS: KeyCode = k(b'+') | KEYC_META;
    pub const QUESTION: KeyCode = k(b'?');
    pub const SLASH: KeyCode = k(b'/');
    pub const CTRL_S: KeyCode = k(b's') | KEYC_CTRL;
    pub const N: KeyCode = k(b'n');
    pub const UPPER_N: KeyCode = k(b'N');
    pub const F: KeyCode = k(b'f');
    pub const C: KeyCode = k(b'c');
    pub const V: KeyCode = k(b'v');
    pub const UP: KeyCode = Keyc::Up as KeyCode;
    pub const DOWN: KeyCode = Keyc::Down as KeyCode;
    pub const UP_SHIFT: KeyCode = Keyc::Up as KeyCode | KEYC_SHIFT;
    pub const DOWN_SHIFT: KeyCode = Keyc::Down as KeyCode | KEYC_SHIFT;
    pub const PPAGE: KeyCode = Keyc::PPage as KeyCode;
    pub const NPAGE: KeyCode = Keyc::NPage as KeyCode;
    pub const HOME: KeyCode = Keyc::Home as KeyCode;
    pub const END: KeyCode = Keyc::End as KeyCode;
    pub const LEFT: KeyCode = Keyc::Left as KeyCode;
    pub const RIGHT: KeyCode = Keyc::Right as KeyCode;
}

/// The line `current` swaps with, given every line's depth: the next
/// line at the same depth under the same parent, `direction` lines at a
/// time, up when it is below 0. Deeper lines in between (children of a
/// line passed) are stepped over. None when the walk leaves the list or
/// reaches a line nearer the root first.
pub fn swap_partner(depths: &[u32], current: usize, direction: i32) -> Option<usize> {
    let current_depth = *depths.get(current)?;
    let step = direction.unsigned_abs() as usize;
    let mut i = current;
    loop {
        i = if direction < 0 {
            i.checked_sub(step)?
        } else {
            Some(i + step).filter(|&i| i < depths.len())?
        };
        if depths[i] <= current_depth {
            return (depths[i] == current_depth).then_some(i);
        }
    }
}


/// Whether a search has no upper case letter, so that it ignores case
/// (`mode_tree_is_lowercase`). Only ASCII letters have a case here, as
/// for C's tolower on a byte in a UTF-8 locale.
pub fn is_lowercase(search: &[u8]) -> bool {
    !search.iter().any(u8::is_ascii_uppercase)
}

/// Whether `needle` is in `hay`, ignoring the case of ASCII letters with
/// `icase` (strstr and strcasestr). An empty needle is in everything.
pub fn contains(hay: &[u8], needle: &[u8], icase: bool) -> bool {
    if !icase {
        return memchr::memmem::find(hay, needle).is_some();
    }
    needle.is_empty() || hay.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}
