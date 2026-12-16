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
use std::ffi::{CStr, CString, c_void};
use std::ptr::{NonNull, null, null_mut};

use tmux_grid::GridCell;

use crate::arguments::args_get;
use crate::arguments::{Args, args_count, args_has, args_string};
use crate::cmd::cmd_queue::{cmdq_append, cmdq_get_client, cmdq_get_closure, cmdq_new_state};
use crate::cmd::{cmd_mouse_at, cmd_template_replace};
use crate::cmd_parse::cmd_parse_and_append;
use crate::format::{FormatTree, format_add_bytes, format_create_defaults, format_free};
use crate::hyperlinks::HyperlinksRef;
use crate::menu::{MenuFlags, MenuOutcome, MenuOwner, menu_add_items, menu_create, menu_display};
use crate::options::options_get_number_;
use crate::prompt::{CallbackResult, Fire, KeyResult};
use crate::prompt_draw::{
    OwnedPrompt, answer_text, prompt_draw, prompt_env, prompt_layout, prompt_setup,
};
use crate::prompt_history::{PromptType, prompt_history_add};
use crate::screen::screen_resize;
use crate::screen_write::{screen_write_cursormove, screen_write_start, screen_write_stop};
use crate::server_client::{client_from_id, client_get_session, client_to_id};
use crate::server_fn::{server_redraw_window, server_unzoom_window};
use crate::sort::{SortCriteria, SortOrder};
use crate::status::status_message_set;
use crate::style::style_apply;
use crate::text_bytes::ByteText;
use crate::tmux::GLOBAL_S_OPTIONS;
use crate::window::{
    pane_from_id, pane_id_from_ptr, pane_ptr_from_id, window_pane_window, window_zoom,
};
use crate::{
    BoxLines, Client, ClientId, CmdFindState, CmdRetval, CmdqStateFlags, KEYC_IS_MOUSE, KEYC_NONE,
    KeyCode, MOUSE_BUTTON_1, MOUSE_BUTTONS, MOUSE_DRAG, MOUSE_RELEASE, ModeFlag, ModeMenuItem,
    MouseEvent, PaneId, PromptFlags, Screen, ScreenWriteCtx, WindowModeEntry, WindowPane,
    WindowPaneFlags, c, ptr_to_str, screen_size_x, screen_size_y,
};

mod draw;
mod tree;
#[cfg(test)]
mod tests;

use std::cell::{Cell, Ref, RefCell, RefMut, UnsafeCell};
use std::rc::Rc;

use tmux_format::draw::Drawn;

pub use self::draw::{ModeHelp, help};
use self::draw::{TreeHost, TreeLook, draw_help};
pub use self::tree::{ModeTree, Preview, TreeItemId, TreeKey, contains as search_contains};
use crate::format_draw::format_layout;
use crate::format_env::format_engine_expand;
use crate::screen_write::with_writer;

/// What a mode gives its tree: callbacks that get the mode, with its
/// data `D`, and its item values `I`.
pub struct ModeTreeCallbacks<D, I> {
    /// Builds the mode's items into the tree given (the mode's own,
    /// borrowed for the call), sorted by the criteria given (a copy of
    /// the tree's), with the tag of the item to make current and the
    /// filter (null for none).
    pub build: unsafe fn(&ChooseMode<D, I>, &mut ModeTree<I>, &SortCriteria, &mut u64, *const u8),
    /// Draws the preview of an item in the space given.
    pub draw: unsafe fn(&ChooseMode<D, I>, &I, *mut ScreenWriteCtx, u32, u32),
    /// Whether an item matches a search. Without it the name is searched.
    pub search: Option<SearchFn<D, I>>,
    /// Runs a key chosen from the mode's menu.
    pub menu: Option<MenuFn<D, I>>,
    /// How many lines the preview wants on a screen of the height given.
    pub height: Option<HeightFn<D, I>>,
    /// The key that chooses an item on a line (`KEYC_UNKNOWN` for none).
    /// Without it lines get 0 to 9 and M-a to M-z.
    pub key: Option<KeyFn<D, I>>,
    /// Swaps the items of two lines (the current one first) and says
    /// whether it did. The mode tree then follows the item it moved.
    pub swap: Option<SwapFn<D, I>>,
    /// The mode's lines in the help (F1, C-h).
    pub help: Option<&'static ModeHelp>,
}

/// Runs a key chosen from the mode's menu, for the client that chose.
pub type MenuFn<D, I> = unsafe fn(&ChooseMode<D, I>, *mut Client, KeyCode);
/// How many lines the preview wants on a screen of the height given.
pub type HeightFn<D, I> = fn(&ChooseMode<D, I>, u32) -> u32;
/// Whether an item matches a search, ignoring the case of ASCII letters
/// when the last argument is set (the search is in lower case).
pub type SearchFn<D, I> = unsafe fn(&ChooseMode<D, I>, &I, &CStr, bool) -> bool;
/// The key that chooses an item on a line.
pub type KeyFn<D, I> = unsafe fn(&ChooseMode<D, I>, &I, u32) -> KeyCode;
/// Swaps the items of two lines.
pub type SwapFn<D, I> = unsafe fn(&ChooseMode<D, I>, &I, &I, &SortCriteria) -> bool;

/// A function [`mode_tree_each_tagged`] calls for each item.
pub type ModeTreeEachCb<D, I> = unsafe fn(&ChooseMode<D, I>, &I, *mut Client, KeyCode);

/// The callback of a prompt in a mode: gets the mode, the client that
/// answered (null when none or gone) and the answer (`None` when the
/// prompt was cancelled), and says whether the prompt stays. What it
/// keeps is dropped with the prompt (3.8's free callback).
pub type ModePromptCallback<D, I> = dyn FnMut(&Rc<ChooseMode<D, I>>, *mut Client, Option<&[u8]>) -> CallbackResult;

/// A prompt open in a mode.
type ModePrompt<D, I> = OwnedPrompt<ModePromptCallback<D, I>>;

/// A choose mode (customize, tree, client or buffer mode): its tree, its
/// screen, its prompt and the mode's own data `D`, shared by handles.
/// The mode's entry holds one until the mode is freed, and so do an open
/// menu of the mode and the items it queued. A handle that outlives the
/// mode finds it dead and does nothing (3.8 counts references by hand).
///
/// The tree and the data are borrowed for each use, never across a call
/// that may come back to the mode: a wrong borrow panics.
pub struct ChooseMode<D, I> {
    /// Set when the mode is freed ([`mode_tree_free`]).
    dead: Cell<bool>,
    /// Whether the pane was zoomed before -Z (-1 without -Z).
    zoomed: Cell<i32>,

    wp: Option<PaneId>,
    menu: &'static [ModeMenuItem],
    cbs: ModeTreeCallbacks<D, I>,

    /// The items with the mode's values, the lines and the place in them.
    tree: RefCell<ModeTree<I>>,

    /// The screen the mode draws on. The pane reaches it through the
    /// pointer of the mode's entry, and so it is never borrowed.
    screen: UnsafeCell<Screen>,

    /// A prompt open inside the mode, drawn on its last line, or its
    /// first with the status line at the top.
    prompt: RefCell<Option<Box<ModePrompt<D, I>>>>,
    /// The column of the prompt's cursor, set when it is drawn.
    prompt_cx: Cell<u32>,
    /// Whether the prompt is on the first line.
    prompt_top: Cell<bool>,
    /// What the preview shows, named in its title (3.8).
    view_name: Cell<Option<&'static str>>,

    /// The mode's own data.
    data: RefCell<D>,
}

impl<D, I> ChooseMode<D, I> {
    /// The mode's data, borrowed.
    pub fn data(&self) -> Ref<'_, D> {
        self.data.borrow()
    }

    /// The mode's data, borrowed to change it.
    pub fn data_mut(&self) -> RefMut<'_, D> {
        self.data.borrow_mut()
    }

    /// Whether the mode was freed.
    pub fn is_dead(&self) -> bool {
        self.dead.get()
    }

    /// The pane the mode is in.
    pub fn pane(&self) -> Option<PaneId> {
        self.wp
    }

    /// The mode's screen.
    pub fn screen(&self) -> *mut Screen {
        self.screen.get()
    }

    /// Whether `data` (a mode entry's) is this mode.
    pub fn is(&self, data: *const c_void) -> bool {
        std::ptr::eq(data.cast::<Self>(), self)
    }
}

/// Puts `mode` in its entry, which holds a handle on it until
/// [`mode_tree_leave`], and returns the screen for the entry.
///
/// # Safety
/// `wme` must be a valid mode entry without data.
pub unsafe fn mode_tree_enter<D, I>(wme: NonNull<WindowModeEntry>, mode: &Rc<ChooseMode<D, I>>) -> *mut Screen {
    unsafe {
        (*wme.as_ptr()).data = Rc::into_raw(Rc::clone(mode)).cast_mut().cast();
    }
    mode.screen()
}

/// A handle on the mode of an entry, None when it has none.
///
/// # Safety
/// `wme` must be a valid mode entry whose data is null or was put there
/// by [`mode_tree_enter`] with the same types.
pub unsafe fn mode_tree_of<D, I>(wme: NonNull<WindowModeEntry>) -> Option<Rc<ChooseMode<D, I>>> {
    unsafe {
        let data = (*wme.as_ptr()).data.cast::<ChooseMode<D, I>>().cast_const();
        if data.is_null() {
            return None;
        }
        Rc::increment_strong_count(data);
        Some(Rc::from_raw(data))
    }
}

/// Takes the entry's handle on its mode back, None when it has none.
///
/// # Safety
/// As [`mode_tree_of`].
pub unsafe fn mode_tree_leave<D, I>(wme: NonNull<WindowModeEntry>) -> Option<Rc<ChooseMode<D, I>>> {
    unsafe {
        let data = std::mem::replace(&mut (*wme.as_ptr()).data, null_mut());
        (!data.is_null()).then(|| Rc::from_raw(data.cast::<ChooseMode<D, I>>().cast_const()))
    }
}

/// A choose mode as its open menu sees it, whatever its types.
trait MenuMode {
    /// Acts on what came of the menu, see [`mode_tree_menu_done`].
    ///
    /// # Safety
    /// The menu's client and the mode's pane must be found by their IDs.
    unsafe fn menu_done(self: Rc<Self>, c: Option<ClientId>, line: u32, outcome: MenuOutcome);
}

/// The owner of a tree mode's open menu: a handle on the mode, the
/// client that opened it (by ID: a menu belongs to its window and can
/// outlive the client) and the line it was opened on.
pub struct TreeMenu {
    mode: Option<Rc<dyn MenuMode>>,
    c: Option<ClientId>,
    line: u32,
}

#[cfg(test)]
impl TreeMenu {
    /// An owner with no mode, for tests that never tell it.
    pub fn detached() -> Self {
        TreeMenu {
            mode: None,
            c: None,
            line: 0,
        }
    }
}

static MODE_TREE_MENU_ITEMS: [ModeMenuItem; 4] = [
    ModeMenuItem::new("Scroll Left", '<' as u64),
    ModeMenuItem::new("Scroll Right", '>' as u64),
    ModeMenuItem::new("", KEYC_NONE),
    ModeMenuItem::new("Cancel", 'q' as u64),
];

/// Swaps the current line's item with the next one at the same depth
/// under the same parent, up (`direction` below 0) or down, when the
/// mode has a swap callback and it agrees (3.8's K, J, S-Up and S-Down).
/// The current line moves with the item and the tree is built again.
///
/// # Safety
/// The mode's callbacks must be able to run.
unsafe fn mode_tree_swap<D, I: Clone>(mode: &ChooseMode<D, I>, direction: i32) {
    unsafe {
        let Some(swapcb) = mode.cbs.swap else {
            return;
        };
        let (cur, other, crit, swap_with) = {
            let tree = mode.tree.borrow();
            let Some(swap_with) = tree.swap_target(direction) else {
                return;
            };
            let cur = tree.item(tree.lines[tree.current as usize].item).data.clone();
            let other = tree.item(tree.lines[swap_with].item).data.clone();
            (cur, other, tree.sort_crit.clone(), swap_with)
        };
        if swapcb(mode, &cur, &other, &crit) {
            mode.tree.borrow_mut().current = swap_with as u32;
            mode_tree_build(mode);
        }
    }
}

/// Moves up a line, to the last from the first when `wrap` is not 0.
pub fn mode_tree_up<D, I>(mode: &ChooseMode<D, I>, wrap: i32) {
    mode.tree.borrow_mut().up(wrap != 0);
}

/// Moves down a line, to the first from the last when `wrap` is not 0.
/// Says whether it moved.
pub fn mode_tree_down<D, I>(mode: &ChooseMode<D, I>, wrap: i32) -> bool {
    mode.tree.borrow_mut().down(wrap != 0)
}

/// The value of the current line's item.
///
/// # Panics
/// If the tree has no lines.
pub fn mode_tree_get_current<D, I: Clone>(mode: &ChooseMode<D, I>) -> I {
    let tree = mode.tree.borrow();
    tree.item(tree.current_item().expect("a current line")).data.clone()
}

/// Whether `item` is the current line's item (never in a tree without
/// lines, as a dead mode's).
pub fn mode_tree_is_current<D, I: PartialEq>(mode: &ChooseMode<D, I>, item: &I) -> bool {
    let tree = mode.tree.borrow();
    tree.current_item().is_some_and(|id| tree.item(id).data == *item)
}

/// The current line's item and name, None when the tree has no lines
/// (customize mode with C and a filter that matches nothing, where 3.8
/// reads past its list of lines).
pub fn mode_tree_current_line<D, I: Clone>(mode: &ChooseMode<D, I>) -> Option<(I, String)> {
    let tree = mode.tree.borrow();
    let item = tree.item(tree.current_item()?);
    Some((item.data.clone(), item.name.clone()))
}

/// Expands the current line's item and builds the tree again if that
/// changed it.
///
/// # Safety
/// The mode's callbacks must be able to run.
pub unsafe fn mode_tree_expand_current<D, I: Clone>(mode: &ChooseMode<D, I>) {
    let changed = mode.tree.borrow_mut().expand_current();
    if changed {
        unsafe { mode_tree_build(mode) };
    }
}

/// Expands the item with `tag` if it shows, and builds the tree again if
/// that changed it.
///
/// # Safety
/// The mode's callbacks must be able to run.
pub unsafe fn mode_tree_expand<D, I: Clone>(mode: &ChooseMode<D, I>, tag: u64) {
    let changed = mode.tree.borrow_mut().expand_tag(tag);
    if changed {
        unsafe { mode_tree_build(mode) };
    }
}

/// Makes the line of the item with `tag` current, or the first. Says
/// whether it was found.
pub fn mode_tree_set_current<D, I>(mode: &ChooseMode<D, I>, tag: u64) -> bool {
    mode.tree.borrow_mut().set_current(tag)
}

/// How many lines are tagged.
pub fn mode_tree_count_tagged<D, I>(mode: &ChooseMode<D, I>) -> u32 {
    mode.tree.borrow().count_tagged()
}

/// Calls `cb` for every tagged line's item, or the current one when none
/// is tagged and `current` is not 0. The items are copied first: a
/// callback may change the tree or end the mode (a tagged kill of the
/// mode's own pane), and the rest are still called for.
///
/// # Safety
/// `c` must be null or a valid client, and `cb` able to run.
pub unsafe fn mode_tree_each_tagged<D, I: Clone>(
    mode: &ChooseMode<D, I>,
    cb: ModeTreeEachCb<D, I>,
    c: *mut Client,
    key: KeyCode,
    current: i32,
) {
    let items: Vec<I> = {
        let tree = mode.tree.borrow();
        tree.tagged_or_current(current != 0)
            .into_iter()
            .map(|id| tree.item(id).data.clone())
            .collect()
    };
    for item in &items {
        unsafe { cb(mode, item, c, key) };
    }
}

/// A copy of a mode's `-flag` when given, else of `default` (-F and -K).
///
/// # Safety
/// `args` must be null or valid arguments.
pub unsafe fn mode_tree_arg(args: *mut Args, flag: char, default: &str) -> CString {
    unsafe {
        if args.is_null() || !args_has(args, flag) {
            CString::new(default).unwrap_or_default()
        } else {
            CStr::from_ptr(args_get(args, flag as u8).cast()).to_owned()
        }
    }
}

/// A copy of a mode's template, its first argument, else of `default`.
///
/// # Safety
/// `args` must be null or valid arguments.
pub unsafe fn mode_tree_template(args: *mut Args, default: &str) -> CString {
    unsafe {
        if args.is_null() || args_count(args) == 0 {
            CString::new(default).unwrap_or_default()
        } else {
            CStr::from_ptr(args_string(args, 0).cast()).to_owned()
        }
    }
}

/// Starts a mode tree on pane `wp` with the mode's callbacks and data,
/// reading -N, -O, -r and -f from `args`. The mode's entry takes its
/// handle with [`mode_tree_enter`].
///
/// # Safety
/// `wp` must be a valid pane and `args` valid arguments.
pub unsafe fn mode_tree_start<D, I: Clone>(
    wp: *mut WindowPane,
    args: *mut Args,
    cbs: ModeTreeCallbacks<D, I>,
    data: D,
    menu: &'static [ModeMenuItem],
    order_seq: &'static [SortOrder],
) -> Rc<ChooseMode<D, I>> {
    unsafe {
        // An unknown -O was refused by the command, as 3.8's
        // sort_order_from_string gives SORT_END for it.
        let sort_crit = SortCriteria {
            order: ptr_to_str(args_get(args, b'O')).and_then(SortOrder::from_name),
            reversed: args_has(args, 'r'),
            order_seq,
        };
        let filter = if args_has(args, 'f') {
            Some(CStr::from_ptr(args_get(args, b'f').cast()).to_owned())
        } else {
            None
        };
        let mut screen = Screen::new(
            screen_size_x(&raw mut (*wp).term.base),
            screen_size_y(&raw mut (*wp).term.base),
            0,
        );
        screen.mode &= !ModeFlag::MODE_CURSOR;
        Rc::new(ChooseMode {
            dead: Cell::new(false),
            zoomed: Cell::new(0),
            wp: pane_id_from_ptr(wp),
            menu,
            cbs,
            tree: RefCell::new(ModeTree::new(
                Preview::from_flag_count((*args).tree.get(&b'N').map_or(0, |e| e.count)),
                filter,
                sort_crit,
            )),
            screen: UnsafeCell::new(screen),
            prompt: RefCell::new(None),
            prompt_cx: Cell::new(0),
            prompt_top: Cell::new(false),
            view_name: Cell::new(None),
            data: RefCell::new(data),
        })
    }
}

/// Zooms the pane for -Z, remembering whether it was zoomed before.
///
/// # Safety
/// The mode's pane must be live, `args` valid.
pub unsafe fn mode_tree_zoom<D, I>(mode: &ChooseMode<D, I>, args: *mut Args) {
    unsafe {
        let wp: *mut WindowPane = pane_ptr_from_id(mode.wp);

        if args_has(args, 'Z') {
            let zoomed = i32::from((*window_pane_window(wp)).state.zoomed);
            mode.zoomed.set(zoomed);
            if zoomed == 0 && window_zoom(wp) == 0 {
                server_redraw_window(window_pane_window(wp));
            }
        } else {
            mode.zoomed.set(-1);
        }
    }
}

/// Builds the tree again with the mode's build callback, keeping the
/// current item, expanded and tagged state, and lays it out.
///
/// # Safety
/// The mode's callbacks must be able to run.
pub unsafe fn mode_tree_build<D, I: Clone>(mode: &ChooseMode<D, I>) {
    unsafe {
        let s = mode.screen();
        let mut tree = mode.tree.borrow_mut();

        let mut tag = tree.current_tag().unwrap_or(u64::MAX);
        tree.begin_build();

        // 3.8's sort callback: a mode with orders starts at its first.
        let crit = &mut tree.sort_crit;
        if crit.order.is_none() {
            crit.order = crit.order_seq.first().copied();
        }
        let crit = crit.clone();
        let filter = tree.filter.clone();
        (mode.cbs.build)(
            mode,
            &mut tree,
            &crit,
            &mut tag,
            filter.as_ref().map_or(null(), |f| f.as_ptr().cast()),
        );
        tree.no_matches = tree.is_empty();
        if tree.no_matches {
            (mode.cbs.build)(mode, &mut tree, &crit, &mut tag, null());
        }
        tree.end_build();

        match mode.cbs.key {
            Some(keycb) => {
                // SAFETY: the mode's key callback reads its data, which
                // is not borrowed while the tree is built.
                let mut keys = |item: &I, line: u32| -> KeyCode { keycb(mode, item, line) };
                tree.build_lines(Some(&mut keys));
            }
            None => tree.build_lines(None),
        }

        if tag == u64::MAX
            && let Some(current) = tree.current_tag()
        {
            tag = current;
        }

        tree.width = screen_size_x(s);
        if tree.preview != Preview::Off {
            let sy = screen_size_y(s);
            let asked = mode.cbs.height.map(|height| height(mode, sy));
            tree.set_height(sy, asked);
        } else {
            tree.height = screen_size_y(s);
        }
        tree.set_current(tag);
        tree.check_selected();
    }
}

/// Closes the mode tree: unzooms, closes the prompt, drops the items and
/// marks it dead. Handles that outlive it find it dead. The caller gives
/// back the entry's handle ([`mode_tree_leave`]).
///
/// # Safety
/// The mode's pane must be live.
pub unsafe fn mode_tree_free<D, I>(mode: &ChooseMode<D, I>) {
    unsafe {
        let wp = pane_ptr_from_id(mode.wp);

        if mode.zoomed.get() == 0 {
            server_unzoom_window(window_pane_window(wp));
        }
    }

    mode_tree_clear_prompt(mode);
    let mut tree = mode.tree.borrow_mut();
    tree.clear();
    // The screen is dropped with the last handle.
    tree.search = None;
    tree.filter = None;
    mode.dead.set(true);
}

/// Resizes the screen, builds and draws the tree again.
///
/// # Safety
/// The mode's pane must be live.
pub unsafe fn mode_tree_resize<D, I: Clone>(mode: &ChooseMode<D, I>, sx: u32, sy: u32) {
    unsafe {
        screen_resize(mode.screen(), sx, sy, 0);

        mode_tree_build(mode);
        mode_tree_draw(mode);

        (*pane_ptr_from_id(mode.wp)).flags |= WindowPaneFlags::PANE_REDRAW;
    }
}

/// Adds an item to a tree being built (see [`ModeTree::add`]). `text`
/// is null or a NUL terminated format.
///
/// # Safety
/// `text` must be null or NUL terminated.
pub unsafe fn mode_tree_add<I>(
    tree: &mut ModeTree<I>,
    parent: Option<TreeItemId>,
    itemdata: I,
    tag: u64,
    name: &str,
    text: *const u8,
    expanded: Option<bool>,
) -> TreeItemId {
    let text = (!text.is_null()).then(|| unsafe { CStr::from_ptr(text.cast()) }.to_bytes());
    tree.add(parent, itemdata, tag, name, text, expanded)
}

/// Names what the preview shows, for its title (`mode_tree_view_name`).
pub fn mode_tree_view_name<D, I>(mode: &ChooseMode<D, I>, name: &'static str) {
    mode.view_name.set(Some(name));
}

/// The server side of the drawing: the pane's format tree for the
/// prefixes and the layout of formats on the mode's screen.
struct DrawFormats {
    ft: *mut FormatTree,
    hyperlinks: Option<HyperlinksRef>,
}

impl DrawFormats {
    /// Makes the format tree of pane `wp` for one draw on screen `s`.
    ///
    /// # Safety
    /// `wp` must be a live pane and `s` a valid screen that outlives the
    /// value.
    unsafe fn new(wp: *mut WindowPane, s: *mut Screen) -> Self {
        unsafe {
            Self {
                ft: format_create_defaults(null_mut(), null_mut(), null_mut(), None, wp),
                hyperlinks: (*s).hyperlinks().cloned(),
            }
        }
    }
}

impl Drop for DrawFormats {
    fn drop(&mut self) {
        // SAFETY: the tree was made by new and is freed only here.
        unsafe { format_free(self.ft) }
    }
}

impl TreeHost for DrawFormats {
    fn expand(&mut self, template: &str, values: &[(&str, String)]) -> Vec<u8> {
        // SAFETY: the tree lives as long as the value (new and Drop).
        unsafe {
            for (key, value) in values {
                format_add_bytes(self.ft, key.as_bytes(), value.as_bytes());
            }
            format_engine_expand(self.ft, template.as_bytes(), false)
        }
    }

    fn layout(&mut self, base: &GridCell, available: u32, text: &[u8], default_colours: bool) -> Drawn {
        format_layout(self.hyperlinks.clone(), base, available, text, default_colours)
    }
}

/// Draws the tree, the preview of the current item and the prompt into
/// the mode's screen (3.8's `mode_tree_draw`): the tree's own drawing,
/// then the mode's preview where it leaves room for one.
///
/// # Safety
/// The mode's pane must be live and its callbacks able to run.
pub unsafe fn mode_tree_draw<D, I: Clone>(mode: &ChooseMode<D, I>) {
    unsafe {
        let wp = pane_ptr_from_id(mode.wp);
        let s = mode.screen();
        let oo = (*window_pane_window(wp)).options;

        let mut look = TreeLook {
            view_name: mode.view_name.get(),
            ..TreeLook::default()
        };
        {
            let tree = mode.tree.borrow();
            if tree.lines.is_empty() || tree.width == 0 || tree.height == 0 {
                return;
            }
        }
        style_apply(&mut look.selection, oo, "tree-mode-selection-style", null_mut());
        style_apply(&mut look.border, oo, "tree-mode-border-style", null_mut());

        let mut ctx = ScreenWriteCtx::new();
        screen_write_start(&raw mut ctx, s);
        let (preview, help, cursor_y) = {
            let mut host = DrawFormats::new(wp, s);
            let tree = mode.tree.borrow();
            let preview = with_writer(&raw mut ctx, |w| tree.draw(w, &look, &mut host))
                .map(|area| (tree.item(area.item).data.clone(), area.sx, area.sy));
            (preview, tree.help, tree.current as i32 - tree.offset as i32)
        };
        // The tree is not borrowed while the mode draws its preview.
        if let Some((item, sx, sy)) = preview {
            (mode.cbs.draw)(mode, &item, &raw mut ctx, sx, sy);
        }
        if help {
            let mut host = DrawFormats::new(wp, s);
            let own = mode.cbs.help;
            with_writer(&raw mut ctx, |w| draw_help(w, own, &look.border, &mut host));
        }

        if mode.prompt.borrow().is_some() {
            mode_tree_draw_prompt(mode, &raw mut ctx);
        } else {
            (*s).mode &= !ModeFlag::MODE_CURSOR;
            screen_write_cursormove(&raw mut ctx, 0, cursor_y, 0);
        }
        screen_write_stop(&raw mut ctx);
    }
}

/// Draws the prompt on the mode's last line, or its first with the
/// status line at the top, and puts the cursor there (3.8's
/// `mode_tree_draw_prompt`).
///
/// # Safety
/// `ctx` must be a started context on the mode's screen.
unsafe fn mode_tree_draw_prompt<D, I>(mode: &ChooseMode<D, I>, ctx: *mut ScreenWriteCtx) {
    unsafe {
        let s = mode.screen();
        let (sx, sy) = (screen_size_x(s), screen_size_y(s));
        if sx == 0 || sy == 0 {
            return;
        }
        let py = if mode.prompt_top.get() { 0 } else { sy - 1 };
        let mut prompt = mode.prompt.borrow_mut();
        let Some(op) = prompt.as_mut() else {
            return;
        };
        (*s).mode |= ModeFlag::MODE_CURSOR;
        // The prompt is not changed while it is drawn.
        let cx = prompt_draw(&raw const op.prompt, &raw mut op.state, ctx, 0, sx, py);
        mode.prompt_cx.set(cx);
        screen_write_cursormove(ctx, cx as i32, py as i32, 0);
    }
}

/// Closes the prompt in the mode, if there is one.
pub fn mode_tree_clear_prompt<D, I>(mode: &ChooseMode<D, I>) {
    // Taken out first: what the callback holds is dropped after.
    let Some(op) = mode.prompt.borrow_mut().take() else {
        return;
    };
    // SAFETY: the screen is only reached through the mode.
    unsafe { (*mode.screen()).mode &= !ModeFlag::MODE_CURSOR };
    drop(op);
}

/// Opens a prompt inside the mode for client `c`, replacing any prompt
/// it has (3.8's `mode_tree_set_prompt`). The prompt calls `callback`
/// for each answer.
///
/// # Safety
/// The mode's pane must be live, `c` null or a valid client, `prompt`
/// and `input` null or NUL terminated.
pub unsafe fn mode_tree_set_prompt<D: 'static, I: Clone + 'static>(
    mode: &Rc<ChooseMode<D, I>>,
    c: *mut Client,
    prompt: *const u8,
    input: *const u8,
    ty: PromptType,
    flags: PromptFlags,
    callback: Box<ModePromptCallback<D, I>>,
) {
    unsafe {
        let s = if c.is_null() { null_mut() } else { client_get_session(c) };
        let oo = if s.is_null() { GLOBAL_S_OPTIONS } else { (*s).options };

        mode_tree_clear_prompt(mode);
        mode.prompt_top.set(options_get_number_(oo, "status-position") == 0);

        let setup = prompt_setup(s, null_mut(), prompt, input, ty, flags | PromptFlags::PROMPT_ISMODE);
        let client = if c.is_null() { None } else { Some((*c).id) };
        *mode.prompt.borrow_mut() = Some(Box::new(OwnedPrompt::new(setup, client, null_mut(), callback)));

        mode_tree_draw(mode);
        (*pane_ptr_from_id(mode.wp)).flags |= WindowPaneFlags::PANE_REDRAW;

        // A single key prompt with PROMPT_ACCEPT (the modes' -y) is
        // answered y from the queue, after what queued it (3.8). The item
        // holds a handle on the mode.
        if flags.contains(PromptFlags::PROMPT_SINGLE) && flags.contains(PromptFlags::PROMPT_ACCEPT) && !c.is_null() {
            let mode = Rc::clone(mode);
            // The item's client is null or live while it runs, and the
            // item holds the mode.
            let accept = cmdq_get_closure("mode_tree_prompt_accept", move |item| {
                let c = cmdq_get_client(item);
                let mut key = b'y' as KeyCode;
                if mode.prompt.borrow().is_some() && !c.is_null() {
                    mode_tree_key(&mode, c, &mut key, null_mut(), None, None);
                }
                CmdRetval::Normal
            });
            cmdq_append(c, accept);
        }
    }
}

/// Fires the callback of the mode's prompt for `fire` and returns the
/// key's result. The callback is taken out while it runs and put back
/// if the prompt is still the same one, otherwise it is dropped.
fn mode_tree_prompt_fire<D, I>(mode: &Rc<ChooseMode<D, I>>, fire: Fire, result: KeyResult) -> KeyResult {
    let (serial, client, mut callback) = {
        let mut prompt = mode.prompt.borrow_mut();
        let Some(op) = prompt.as_mut() else {
            return result;
        };
        // Out only while it runs, and nothing in it fires this prompt.
        let Some(callback) = op.take_callback() else {
            return result;
        };
        (op.serial(), op.client, callback)
    };
    // SAFETY: a client is looked up by its ID, and is null when gone.
    let c = client.and_then(|id| unsafe { client_from_id(id) }).unwrap_or(null_mut());
    let said = callback(mode, c, answer_text(&fire));
    let mut prompt = mode.prompt.borrow_mut();
    match prompt.as_mut() {
        Some(op) if op.serial() == serial => {
            op.restore_callback(callback);
            op.prompt.fired(&fire, said, result)
        }
        _ => result,
    }
}

/// Passes a key to the prompt in the mode (the prompt part of 3.8's
/// `mode_tree_key`). A mouse key is a left click on the prompt line.
///
/// # Safety
/// The mode's pane must be live, `c` null or a valid client, `m` null or
/// the key's mouse event.
unsafe fn mode_tree_prompt_key<D: 'static, I: Clone + 'static>(
    mode: &Rc<ChooseMode<D, I>>,
    c: *mut Client,
    key: KeyCode,
    m: *const MouseEvent,
) -> KeyResult {
    unsafe {
        let serial = {
            let mut prompt = mode.prompt.borrow_mut();
            let Some(op) = prompt.as_deref_mut() else {
                return KeyResult::NotHandled;
            };
            op.client = if c.is_null() { None } else { Some((*c).id) };
            op.serial()
        };

        let out = if KEYC_IS_MOUSE(key) {
            let wp = pane_ptr_from_id(mode.wp);
            let s = mode.screen();
            let sx = screen_size_x(s);
            let py = if mode.prompt_top.get() { 0 } else { screen_size_y(s).saturating_sub(1) };
            let mut x = 0;
            let mut y = 0;
            if m.is_null()
                || MOUSE_BUTTONS((*m).report.b) != MOUSE_BUTTON_1
                || MOUSE_DRAG((*m).report.b)
                || MOUSE_RELEASE((*m).report.b)
                || cmd_mouse_at(wp, &*m, &raw mut x, &raw mut y, 0) != 0
                || y != py
            {
                None
            } else {
                let mut prompt = mode.prompt.borrow_mut();
                prompt.as_mut().map(|op| {
                    // The prompt is not changed while it is laid out.
                    let pl = prompt_layout(&raw const op.prompt, &raw mut op.state, 0, sx);
                    op.prompt.mouse(x, &pl)
                })
            }
        } else {
            let mut env = prompt_env(key);
            mode.prompt.borrow_mut().as_mut().map(|op| op.prompt.key(key, &mut env))
        };
        let Some(out) = out else {
            if let Some(op) = mode.prompt.borrow_mut().as_mut() {
                op.client = None;
            }
            return KeyResult::NotHandled;
        };

        if let Some((ty, line)) = &out.history {
            prompt_history_add(*ty, line);
        }
        let mut result = out.result;
        for fire in out.fires {
            result = mode_tree_prompt_fire(mode, fire, result);
        }

        let (same, closed) = {
            let mut prompt = mode.prompt.borrow_mut();
            match prompt.as_mut() {
                Some(op) if op.serial() == serial => {
                    op.client = None;
                    (true, op.prompt.closed())
                }
                _ => (false, false),
            }
        };
        // Only an explicit close or the prompt marking itself closed ends
        // it, cursor movement and editing keep it open.
        if same && (result == KeyResult::Close || closed) {
            mode_tree_clear_prompt(mode);
        }
        if !mode.dead.get() && (out.redraw || !same || mode.prompt.borrow().is_none()) {
            mode_tree_draw(mode);
            let wp = pane_ptr_from_id(mode.wp);
            if !wp.is_null() {
                (*wp).flags |= WindowPaneFlags::PANE_REDRAW;
            }
        }
        result
    }
}

/// Finds the next item that matches the search in the direction set,
/// expands what is above it, builds the tree and makes it current.
///
/// # Safety
/// The mode's pane must be live and its callbacks able to run.
pub unsafe fn mode_tree_search_set<D, I: Clone>(mode: &ChooseMode<D, I>) {
    unsafe {
        let searchcb = mode.cbs.search;
        let tag = {
            let mut tree = mode.tree.borrow_mut();
            let found = tree.search_next(|item, search, icase| match searchcb {
                // SAFETY: the mode's search callback reads its data, which
                // is not borrowed while the tree searches.
                Some(searchcb) => searchcb(mode, &item.data.clone(), search, icase),
                None => search_contains(item.name.as_bytes(), search.to_bytes(), icase),
            });
            let Some(id) = found else {
                return;
            };
            tree.expand_parents(id);
            tree.item(id).tag
        };

        mode_tree_build(mode);
        mode_tree_set_current(mode, tag);
        mode_tree_draw(mode);
        (*pane_ptr_from_id(mode.wp)).flags |= WindowPaneFlags::PANE_REDRAW;
    }
}

/// The search prompt's callback: sets the search and finds the next
/// match.
///
/// # Safety
/// As [`mode_tree_search_set`].
unsafe fn mode_tree_search_answer<D, I: Clone>(mode: &ChooseMode<D, I>, text: Option<&[u8]>) -> CallbackResult {
    if mode.dead.get() {
        return CallbackResult::Close;
    }

    // The answer has no NUL (answer_text), so it is a C string.
    let search = text.map(|t| CString::new(t).unwrap_or_default());
    let searching = {
        let mut tree = mode.tree.borrow_mut();
        tree.set_search(search.as_deref());
        tree.search.is_some()
    };
    if searching {
        unsafe { mode_tree_search_set(mode) };
    }

    CallbackResult::Close
}

/// The filter prompt's callback: sets or clears the filter and builds the
/// tree again.
///
/// # Safety
/// As [`mode_tree_search_set`].
unsafe fn mode_tree_filter_answer<D, I: Clone>(mode: &ChooseMode<D, I>, text: Option<&[u8]>) -> CallbackResult {
    unsafe {
        if mode.dead.get() {
            return CallbackResult::Close;
        }

        mode.tree.borrow_mut().filter = match text {
            None | Some([]) => None,
            Some(t) => Some(CString::new(t).unwrap_or_default()),
        };

        mode_tree_build(mode);
        mode_tree_draw(mode);
        (*pane_ptr_from_id(mode.wp)).flags |= WindowPaneFlags::PANE_REDRAW;

        CallbackResult::Close
    }
}

/// Acts on what came of a tree mode's menu (`mode_tree_menu_callback`):
/// a choice runs the mode's menu callback with the item's key on the
/// line the menu was opened on, unless the mode has died or the line is
/// gone. The menu's handle on the mode goes either way.
///
/// # Safety
/// The mode's callbacks must be able to run.
pub unsafe fn mode_tree_menu_done(menu: TreeMenu, outcome: MenuOutcome) {
    if let Some(mode) = menu.mode {
        unsafe { mode.menu_done(menu.c, menu.line, outcome) }
    }
}

impl<D, I> MenuMode for ChooseMode<D, I> {
    unsafe fn menu_done(self: Rc<Self>, c: Option<ClientId>, line: u32, outcome: MenuOutcome) {
        let MenuOutcome::Chosen { key, .. } = outcome else {
            return;
        };
        if key == KEYC_NONE || self.dead.get() {
            return;
        }
        {
            let mut tree = self.tree.borrow_mut();
            if line >= tree.lines.len() as u32 {
                return;
            }
            tree.current = line;
        }
        // A client that is gone is no client, where 3.8 passes its freed
        // pointer.
        let c = c.and_then(|id| unsafe { client_from_id(id) }).unwrap_or(null_mut());
        unsafe { self.cbs.menu.expect("a mode with a menu has a menu callback")(&self, c, key) };
    }
}

/// Opens the menu of a tree mode for client `c` at `x`, `y` in the pane:
/// the mode's own menu for the line there, or with `outside` the menu of
/// the space outside the tree. The menu holds a handle on the mode until
/// it closes.
///
/// # Safety
/// `c` must be a valid client with a session.
pub unsafe fn mode_tree_display_menu<D: 'static, I: Clone + 'static>(
    mode: &Rc<ChooseMode<D, I>>,
    c: *mut Client,
    mut x: u32,
    y: u32,
    outside: i32,
) {
    unsafe {
        let (line, name) = {
            let tree = mode.tree.borrow();
            let line = if tree.offset + y > tree.lines.len() as u32 - 1 {
                tree.current
            } else {
                tree.offset + y
            };
            (line, tree.item(tree.lines[line as usize].item).name.clone())
        };

        let (items, title) = if outside == 0 {
            (mode.menu, format!("#[align=centre]{name}"))
        } else {
            (MODE_TREE_MENU_ITEMS.as_slice(), String::new())
        };
        let mut menu = menu_create(&title);
        menu_add_items(&mut menu, items, null_mut(), c, null_mut());

        let held: Rc<dyn MenuMode> = mode.clone();
        let owner = TreeMenu {
            mode: Some(held),
            c: client_to_id(c),
            line,
        };

        #[expect(clippy::manual_midpoint, reason = "not really being used as midpoint calculation")]
        if x >= (menu.width + 4) / 2 {
            x -= (menu.width + 4) / 2;
        } else {
            x = 0;
        }
        // The menu is placed in the window, the click was in the pane.
        let (xoff, yoff) = mode.wp.and_then(|id| pane_from_id(id)).map_or((0, 0), |wp| ((*wp).xoff, (*wp).yoff));
        // A menu that does not open never tells its owner, and its
        // handle goes with the owner returned (upstream bec6ce54).
        let _ = menu_display(
            menu,
            MenuFlags::empty(),
            0,
            null_mut(),
            // Unsigned as in C.
            x.wrapping_add_signed(xoff),
            y.wrapping_add_signed(yoff),
            c,
            BoxLines::Default,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            Some(MenuOwner::Tree(owner)),
        );
    }
}

/// Handles a key in the mode tree: the prompt first, then the mouse, then
/// the tree's own keys. Returns 1 when the mode is to close. A key that
/// chose a line becomes Enter, one used up becomes `KEYC_NONE`, and the
/// rest go on to the mode. `xp` and `yp` get where a mouse key was.
///
/// # Safety
/// The mode's pane must be live, `c` null or a valid client, `m` null or
/// the key's mouse event.
pub unsafe fn mode_tree_key<D: 'static, I: Clone + 'static>(
    mode: &Rc<ChooseMode<D, I>>,
    c: *mut Client,
    key: &mut KeyCode,
    m: *mut MouseEvent,
    xp: Option<&mut u32>,
    yp: Option<&mut u32>,
) -> i32 {
    unsafe {
        let mut x: u32 = 0;
        let mut y: u32 = 0;

        // Nothing to act on in an empty list (upstream 85d72b99).
        if mode.tree.borrow().lines.is_empty() {
            *key = KEYC_NONE;
            return 1;
        }

        // A prompt in the mode gets the key first. Its callbacks may kill
        // the mode's pane, the caller's handle keeps the mode.
        if mode.prompt.borrow().is_some() {
            let result = mode_tree_prompt_key(mode, c, *key, m);
            if mode.dead.get() || result != KeyResult::NotHandled {
                *key = KEYC_NONE;
                return 0;
            }
        }

        // While the help shows, a key other than a mouse or focus key
        // closes it, and none goes on.
        let help = mode.tree.borrow().help;
        if help {
            if mode.tree.borrow_mut().help_key(*key) {
                mode_tree_draw(mode);
            }
            *key = KEYC_NONE;
            return 0;
        }

        if KEYC_IS_MOUSE(*key) && !m.is_null() {
            if cmd_mouse_at(pane_ptr_from_id(mode.wp), &*m, &raw mut x, &raw mut y, 0) != 0 {
                *key = KEYC_NONE;
                return 0;
            }
            if let Some(xp) = xp {
                *xp = x;
            }
            if let Some(yp) = yp {
                *yp = y;
            }
            let (outside, preview) = {
                let tree = mode.tree.borrow();
                (x > tree.width || y > tree.height, tree.preview)
            };
            if outside {
                if *key == crate::key_codes::KEYC_MOUSEDOWN3_PANE {
                    mode_tree_display_menu(mode, c, x, y, 1);
                }
                if preview == Preview::Off {
                    *key = KEYC_NONE;
                }
                return 0;
            }
            let on_line = {
                let mut tree = mode.tree.borrow_mut();
                let on_line = tree.offset + y < tree.lines.len() as u32;
                if on_line
                    && (*key == crate::key_codes::KEYC_MOUSEDOWN1_PANE
                        || *key == crate::key_codes::KEYC_MOUSEDOWN3_PANE
                        || *key == crate::key_codes::KEYC_DOUBLECLICK1_PANE)
                {
                    tree.current = tree.offset + y;
                }
                on_line
            };
            if on_line && *key == crate::key_codes::KEYC_DOUBLECLICK1_PANE {
                *key = b'\r' as u64;
            } else {
                if *key == crate::key_codes::KEYC_MOUSEDOWN3_PANE {
                    mode_tree_display_menu(mode, c, x, y, 0);
                }
                *key = KEYC_NONE;
            }
            return 0;
        }

        let action = mode.tree.borrow_mut().key(*key, !m.is_null());
        match action {
            TreeKey::Pass => (),
            TreeKey::Close => return 1,
            TreeKey::Choose => *key = b'\r' as u64,
            TreeKey::Rebuild => mode_tree_build(mode),
            TreeKey::Swap(direction) => mode_tree_swap(mode, direction),
            TreeKey::SearchPrompt => {
                mode_tree_set_prompt(
                    mode,
                    c,
                    c!("(search) "),
                    c!(""),
                    PromptType::Search,
                    PromptFlags::PROMPT_NOFORMAT,
                    Box::new(|mode, _, text| mode_tree_search_answer(mode, text)),
                );
            }
            TreeKey::Search => mode_tree_search_set(mode),
            TreeKey::FilterPrompt => {
                let filter = mode.tree.borrow().filter.clone();
                mode_tree_set_prompt(
                    mode,
                    c,
                    c!("(filter) "),
                    filter.as_ref().map_or(null(), |f| f.as_ptr().cast()),
                    PromptType::Search,
                    PromptFlags::PROMPT_NOFORMAT,
                    Box::new(|mode, _, text| mode_tree_filter_answer(mode, text)),
                );
            }
            TreeKey::ClearFilter => {
                mode_tree_clear_prompt(mode);
                mode_tree_build(mode);
                mode_tree_draw(mode);
                (*pane_ptr_from_id(mode.wp)).flags |= WindowPaneFlags::PANE_REDRAW;
            }
            TreeKey::Preview => {
                mode_tree_build(mode);
                let mut tree = mode.tree.borrow_mut();
                if tree.preview != Preview::Off {
                    tree.check_selected();
                }
            }
        }
        0
    }
}

pub unsafe fn mode_tree_run_command(
    c: *mut Client,
    fs: *mut CmdFindState,
    template: *const u8,
    name: Option<&str>,
) {
    unsafe {
        let command = cmd_template_replace(template, name, 1);
        if !command.is_empty() {
            let state = cmdq_new_state(fs, None, CmdqStateFlags::empty());
            if let Err(error) = cmd_parse_and_append(command.to_bytes(), None, c, Some(&state))
                && !c.is_null()
            {
                let mut error = error.into_bytes();
                if let Some(first) = error.first_mut() {
                    *first = first.to_ascii_uppercase();
                }
                status_message_set!(c, -1, 1, false, false, "{}", ByteText::from(error));
            }
            drop(state);
        }
    }
}
