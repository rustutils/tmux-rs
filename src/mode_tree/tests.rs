//! Tests of the safe tree on string items, without a server.

use crate::Colour;
use super::tree::{ModeTree, Preview, SearchDir, TreeItemId, TreeKey, swap_partner};
use crate::sort::SortCriteria;
use crate::{KEYC_CTRL, KEYC_META, KEYC_NONE, key_code, keyc};

/// An item to build: its name, tag and children.
#[derive(Clone)]
struct Spec {
    name: String,
    tag: u64,
    children: Vec<Spec>,
}

fn spec(name: &str, tag: u64, children: Vec<Spec>) -> Spec {
    Spec { name: name.to_string(), tag, children }
}

/// Two sessions, the first with three windows, its second with two
/// panes, the second with one window.
fn sessions() -> Vec<Spec> {
    vec![
        spec(
            "a",
            1,
            vec![
                spec("a0", 10, vec![]),
                spec("a1", 11, vec![spec("p0", 110, vec![]), spec("p1", 111, vec![])]),
                spec("a2", 12, vec![]),
            ],
        ),
        spec("b", 2, vec![spec("b0", 20, vec![])]),
    ]
}

fn add_all(tree: &mut ModeTree<&'static str>, parent: Option<TreeItemId>, specs: &[Spec]) {
    for s in specs {
        let id = tree.add(parent, "", s.tag, &s.name, None, None);
        add_all(tree, Some(id), &s.children);
    }
}

/// Builds the tree from `specs` as `mode_tree_build` does on a screen of
/// 24 rows without a preview.
fn build(tree: &mut ModeTree<&'static str>, specs: &[Spec]) {
    build_at(tree, specs, 24);
}

/// Builds the tree from `specs` as `mode_tree_build` does with `height`
/// rows for the lines.
fn build_at(tree: &mut ModeTree<&'static str>, specs: &[Spec], height: u32) {
    let tag = tree.current_tag();
    tree.begin_build();
    add_all(tree, None, specs);
    tree.end_build();
    tree.build_lines(None);
    let tag = tag.or(tree.current_tag()).unwrap_or(u64::MAX);
    tree.width = 80;
    tree.height = height;
    tree.set_current(tag);
    tree.check_selected();
}

fn new_tree() -> ModeTree<&'static str> {
    ModeTree::new(Preview::Off, None, SortCriteria::default())
}

fn built(specs: &[Spec]) -> ModeTree<&'static str> {
    let mut tree = new_tree();
    build(&mut tree, specs);
    tree
}

/// The lines as text: indent for the depth, the name, * when tagged, +
/// when collapsed with children.
fn picture(tree: &ModeTree<&'static str>) -> Vec<String> {
    tree.lines
        .iter()
        .map(|l| {
            let item = tree.item(l.item);
            format!(
                "{}{}{}{}",
                "  ".repeat(l.depth as usize),
                item.name,
                if item.tagged { "*" } else { "" },
                if item.has_children() && !item.expanded { "+" } else { "" },
            )
        })
        .collect()
}

fn current_name(tree: &ModeTree<&'static str>) -> String {
    tree.item(tree.current_item().unwrap()).name.clone()
}

/// Presses a key and builds again when the tree asks, as the adapter
/// does.
fn press(tree: &mut ModeTree<&'static str>, specs: &[Spec], key: key_code) -> TreeKey {
    let out = tree.key(key, false);
    if matches!(out, TreeKey::Rebuild | TreeKey::Preview) {
        build(tree, specs);
    }
    out
}

fn ch(c: char) -> key_code {
    c as key_code
}

#[test]
fn lines_follow_the_expanded_items() {
    let tree = built(&sessions());
    assert_eq!(picture(&tree), ["a", "  a0", "  a1", "    p0", "    p1", "  a2", "b", "  b0"]);
    let lines: Vec<(u32, bool, bool)> = tree.lines.iter().map(|l| (l.depth, l.last, l.flat)).collect();
    assert_eq!(
        lines,
        [
            (0, false, false),
            (1, false, false),
            (1, false, false),
            (2, false, true),
            (2, true, true),
            (1, true, false),
            (0, true, false),
            (1, true, true),
        ]
    );
    for (i, l) in tree.lines.iter().enumerate() {
        assert_eq!(tree.item(l.item).line, i as u32);
    }
}

#[test]
fn lines_get_keys_by_number_then_letter() {
    let specs: Vec<Spec> = (0..40).map(|i| spec(&format!("i{i}"), i, vec![])).collect();
    let tree = built(&specs);
    let item = |line: usize| tree.item(tree.lines[line].item);
    assert_eq!(item(0).key, ch('0'));
    assert_eq!(item(0).keystr, "0");
    assert_eq!(item(9).key, ch('9'));
    assert_eq!(item(10).key, KEYC_META | ch('a'));
    assert_eq!(item(10).keystr, "M-a");
    assert_eq!(item(35).key, KEYC_META | ch('z'));
    assert_eq!(item(36).key, KEYC_NONE);
    assert_eq!(item(36).keystr, "");
}

#[test]
fn a_mode_may_choose_its_keys() {
    let mut tree = new_tree();
    tree.begin_build();
    tree.add(None, "x", 1, "one", None, None);
    tree.add(None, "y", 2, "two", None, None);
    let mut keys = |data: &&str, _line: u32| if *data == "x" { ch('x') } else { crate::KEYC_UNKNOWN };
    tree.build_lines(Some(&mut keys));
    assert_eq!(tree.item(tree.lines[0].item).key, ch('x'));
    assert_eq!(tree.item(tree.lines[1].item).key, KEYC_NONE);
}

#[test]
fn a_line_key_chooses_its_line() {
    let specs = sessions();
    let mut tree = built(&specs);
    assert_eq!(tree.key(ch('3'), false), TreeKey::Choose);
    assert_eq!(current_name(&tree), "p0");
}

#[test]
fn a_rebuild_keeps_expanded_and_tagged_items() {
    let specs = sessions();
    let mut tree = built(&specs);
    tree.key(ch('j'), false);
    tree.key(ch('t'), false);
    tree.key(ch('j'), false);
    assert_eq!(current_name(&tree), "a1");
    press(&mut tree, &specs, ch('h'));
    assert_eq!(picture(&tree), ["a", "  a0*", "  a1+", "  a2", "b", "  b0"]);
    assert_eq!(current_name(&tree), "a1");
    build(&mut tree, &specs);
    assert_eq!(picture(&tree), ["a", "  a0*", "  a1+", "  a2", "b", "  b0"]);
    assert_eq!(current_name(&tree), "a1");
}

#[test]
fn a_tag_under_a_collapsed_parent_is_dropped() {
    let specs = sessions();
    let mut tree = built(&specs);
    tree.key(ch('3'), false);
    tree.key(ch('t'), false);
    assert_eq!(tree.count_tagged(), 1);
    tree.key(ch('2'), false);
    press(&mut tree, &specs, ch('h'));
    press(&mut tree, &specs, ch('l'));
    assert_eq!(picture(&tree), ["a", "  a0", "  a1", "    p0", "    p1", "  a2", "b", "  b0"]);
}

#[test]
fn new_items_take_the_expanded_state_given() {
    let mut tree = new_tree();
    tree.begin_build();
    let a = tree.add(None, "", 1, "a", None, Some(false));
    tree.add(Some(a), "", 2, "a0", None, None);
    tree.end_build();
    tree.build_lines(None);
    assert_eq!(picture(&tree), ["a+"]);
}

#[test]
fn tagging_untags_parents_and_children() {
    let specs = sessions();
    let mut tree = built(&specs);
    tree.key(ch('3'), false);
    tree.key(ch('t'), false);
    tree.key(ch('2'), false);
    tree.key(ch('t'), false);
    assert_eq!(picture(&tree)[2..5], ["  a1*", "    p0", "    p1"]);
    tree.key(ch('0'), false);
    tree.key(ch('t'), false);
    assert_eq!(tree.count_tagged(), 1);
    tree.key(ch('t'), false);
    assert_eq!(tree.count_tagged(), 0);
}

#[test]
fn tagging_with_the_mouse_moves_down() {
    let specs = sessions();
    let mut tree = built(&specs);
    tree.key(ch('t'), true);
    assert_eq!(current_name(&tree), "a0");
}

#[test]
fn an_item_without_tags_is_never_tagged() {
    let mut tree = new_tree();
    tree.begin_build();
    let top = tree.add(None, "", 1, "top", None, None);
    tree.item_mut(top).no_tag = true;
    tree.add(Some(top), "", 2, "child", None, None);
    tree.add(None, "", 3, "other", None, None);
    tree.end_build();
    tree.build_lines(None);
    tree.height = 24;
    tree.key(ch('t'), false);
    assert_eq!(tree.count_tagged(), 0);
    tree.key(ch('t') | KEYC_CTRL, false);
    assert_eq!(picture(&tree), ["top", "  child*", "other*"]);
    assert_eq!(tree.tagged_or_current(false).len(), 2);
    tree.key(ch('T'), false);
    assert_eq!(tree.count_tagged(), 0);
    assert_eq!(tree.tagged_or_current(false), []);
    assert_eq!(tree.tagged_or_current(true), [top]);
}

#[test]
fn left_collapses_then_goes_to_the_parent() {
    let specs = sessions();
    let mut tree = built(&specs);
    tree.key(ch('3'), false);
    assert_eq!(press(&mut tree, &specs, keyc::KEYC_LEFT as key_code), TreeKey::Rebuild);
    assert_eq!(current_name(&tree), "a1");
    assert_eq!(picture(&tree)[2], "  a1+");
    press(&mut tree, &specs, ch('-'));
    assert_eq!(current_name(&tree), "a");
    assert_eq!(picture(&tree), ["a+", "b", "  b0"]);
    // A top item collapsed already moves up.
    assert_eq!(press(&mut tree, &specs, ch('h')), TreeKey::Pass);
    assert_eq!(current_name(&tree), "a");
}

#[test]
fn right_expands_then_moves_down() {
    let specs = sessions();
    let mut tree = built(&specs);
    press(&mut tree, &specs, ch('-') | KEYC_META);
    assert_eq!(picture(&tree), ["a+", "b+"]);
    press(&mut tree, &specs, ch('l'));
    assert_eq!(picture(&tree), ["a", "  a0", "  a1", "    p0", "    p1", "  a2", "b+"]);
    press(&mut tree, &specs, ch('+'));
    assert_eq!(current_name(&tree), "a0");
    press(&mut tree, &specs, ch('+') | KEYC_META);
    assert_eq!(tree.lines.len(), 8);
}

#[test]
fn up_and_down_wrap() {
    let specs = sessions();
    let mut tree = built(&specs);
    tree.height = 3;
    tree.key(ch('k'), false);
    assert_eq!(tree.current, 7);
    assert_eq!(tree.offset, 5);
    tree.key(ch('j'), false);
    assert_eq!((tree.current, tree.offset), (0, 0));
    assert!(!tree.down(false) || tree.current == 1);
    tree.current = 7;
    assert!(!tree.down(false));
    tree.current = 0;
    tree.up(false);
    assert_eq!(tree.current, 0);
}

#[test]
fn pages_home_and_end() {
    let specs: Vec<Spec> = (0..50).map(|i| spec(&format!("i{i}"), i, vec![])).collect();
    let mut tree = built(&specs);
    tree.height = 10;
    tree.key(keyc::KEYC_NPAGE as key_code, false);
    assert_eq!((tree.current, tree.offset), (10, 1));
    tree.key(ch('G'), false);
    assert_eq!((tree.current, tree.offset), (49, 40));
    tree.key(ch('b') | KEYC_CTRL, false);
    assert_eq!((tree.current, tree.offset), (39, 39));
    tree.key(ch('g'), false);
    assert_eq!((tree.current, tree.offset), (0, 0));
}

#[test]
fn set_current_scrolls_to_the_line() {
    let specs: Vec<Spec> = (0..50).map(|i| spec(&format!("i{i}"), i, vec![])).collect();
    let mut tree = built(&specs);
    tree.height = 10;
    assert!(tree.set_current(30));
    assert_eq!((tree.current, tree.offset), (30, 21));
    // Up from there it scrolls only as far as it has to.
    assert!(tree.set_current(3));
    assert_eq!((tree.current, tree.offset), (3, 3));
    assert!(!tree.set_current(99));
    assert_eq!((tree.current, tree.offset), (3, 3));
}

#[test]
fn an_empty_tree_has_no_current_line() {
    let mut tree = built(&[]);
    assert_eq!(tree.current_item(), None);
    assert_eq!(tree.current_tag(), None);
    tree.up(true);
    assert!(!tree.down(true));
    assert!(!tree.set_current(1));
    assert!(!tree.expand_current());
    assert_eq!(tree.count_tagged(), 0);
    assert_eq!(tree.tagged_or_current(true), []);
    assert_eq!(tree.search_next(|_, _, _| true), None);
    assert_eq!((tree.current, tree.offset), (0, 0));
}

#[test]
fn a_rebuild_keeps_the_scroll_position() {
    let mut specs: Vec<Spec> = (0..50).map(|i| spec(&format!("i{i}"), i, vec![])).collect();
    let mut tree = built(&specs);
    tree.set_current(30);
    assert_eq!((tree.current, tree.offset), (30, 7));
    for _ in 0..10 {
        press(&mut tree, &specs, ch('k'));
    }
    assert_eq!((tree.current, tree.offset), (20, 7));
    build(&mut tree, &specs);
    assert_eq!((tree.current, tree.offset), (20, 7));

    // A list that got shorter leaves no empty rows at the bottom.
    specs.truncate(25);
    build(&mut tree, &specs);
    assert_eq!((tree.current, tree.offset), (20, 1));
    specs.truncate(10);
    build(&mut tree, &specs);
    assert_eq!((tree.current, tree.offset), (9, 0));
}

#[test]
fn a_removed_line_leaves_the_current_line_near() {
    let mut specs = sessions();
    let mut tree = built(&specs);
    tree.set_current(11);
    assert_eq!(current_name(&tree), "a1");
    // a1 and its panes go: the line after them takes its place.
    specs[0].children.remove(1);
    build(&mut tree, &specs);
    assert_eq!(picture(&tree), ["a", "  a0", "  a2", "b", "  b0"]);
    assert_eq!(current_name(&tree), "a2");
    // The last line goes: the new last line is current.
    tree.set_current(20);
    specs[1].children.clear();
    build(&mut tree, &specs);
    assert_eq!(current_name(&tree), "b");
    // Nothing is left: no line is current.
    specs.clear();
    build(&mut tree, &specs);
    assert_eq!(tree.current_item(), None);
}

#[test]
fn removed_items_do_not_show() {
    let mut tree = new_tree();
    tree.begin_build();
    let a = tree.add(None, "", 1, "a", None, None);
    let a0 = tree.add(Some(a), "", 2, "a0", None, None);
    tree.add(Some(a0), "", 3, "p", None, None);
    tree.add(None, "", 4, "b", None, None);
    tree.remove(a0);
    tree.end_build();
    tree.build_lines(None);
    assert_eq!(picture(&tree), ["a", "b"]);
    assert!(!tree.item(a).has_children());
}

#[test]
fn search_walks_every_item_and_wraps() {
    let specs = sessions();
    let mut tree = built(&specs);
    press(&mut tree, &specs, ch('-') | KEYC_META);
    let by_name = |item: &super::tree::Item<&str>, search: &std::ffi::CStr, icase: bool| {
        super::tree::contains(item.name.as_bytes(), search.to_bytes(), icase)
    };
    assert_eq!(tree.search_next(by_name), None);
    tree.search = Some(c"p".to_owned());
    assert_eq!(tree.key(ch('n'), false), TreeKey::Search);
    let found = tree.search_next(by_name).unwrap();
    assert_eq!(tree.item(found).name, "p0");
    tree.expand_parents(found);
    let tag = tree.item(found).tag;
    build(&mut tree, &specs);
    tree.set_current(tag);
    assert_eq!(current_name(&tree), "p0");
    let found = tree.search_next(by_name).unwrap();
    assert_eq!(tree.item(found).name, "p1");

    tree.key(ch('N'), false);
    assert_eq!(tree.search_dir, SearchDir::Backward);
    let found = tree.search_next(by_name).unwrap();
    assert_eq!(tree.item(found).name, "p1");
    tree.set_current(0);
    tree.search = Some(c"b0".to_owned());
    let found = tree.search_next(by_name).unwrap();
    assert_eq!(tree.item(found).name, "b0");
    tree.search = Some(c"a".to_owned());
    tree.set_current(1);
    let found = tree.search_next(by_name).unwrap();
    assert_eq!(tree.item(found).name, "a2");
}

#[test]
fn a_search_in_lower_case_ignores_case() {
    use super::tree::{contains, is_lowercase};
    let specs = sessions();
    let mut tree = built(&specs);
    tree.set_search(Some(c"B0"));
    assert!(!tree.search_icase);
    tree.set_search(Some(c"b0"));
    assert!(tree.search_icase);
    tree.set_search(Some(c""));
    assert_eq!(tree.search, None);
    tree.set_search(None);
    assert!(!tree.search_icase);

    assert!(is_lowercase(b"main 1-\xc3\x89"));
    assert!(!is_lowercase(b"Main"));
    assert!(contains(b"My Session", b"session", true));
    assert!(!contains(b"My Session", b"session", false));
    assert!(contains(b"My Session", b"Session", false));
    assert!(!contains(b"\xc3\x89t\xc3\xa9", b"\xc3\xa9t\xc3\xa9", true));
    assert!(contains(b"abc", b"", true));
    assert!(!contains(b"ab", b"abc", true));
}

#[test]
fn c_clears_the_filter() {
    let specs = sessions();
    let mut tree = built(&specs);
    tree.filter = Some(c"#{m:a*,#{session_name}}".to_owned());
    assert_eq!(tree.key(ch('c'), false), TreeKey::ClearFilter);
    assert_eq!(tree.filter, None);
    assert_eq!(tree.key(ch('c'), false), TreeKey::ClearFilter);
}

#[test]
fn search_finds_nothing_but_the_current_item() {
    let specs = sessions();
    let mut tree = built(&specs);
    tree.search = Some(c"b0".to_owned());
    tree.set_current(20);
    assert_eq!(tree.search_next(|item, _, _| item.name == "b0"), None);
}

#[test]
fn keys_that_need_the_mode_come_back() {
    let specs = sessions();
    let mut tree = built(&specs);
    assert_eq!(tree.key(ch('q'), false), TreeKey::Close);
    for close in [0x1b, b'[' as key_code | KEYC_CTRL, b'g' as key_code | KEYC_CTRL] {
        assert_eq!(tree.key(close, false), TreeKey::Close);
    }
    assert_eq!(tree.key(ch('/'), false), TreeKey::SearchPrompt);
    assert_eq!(tree.key(ch('f'), false), TreeKey::FilterPrompt);
    assert_eq!(tree.key(ch('J'), false), TreeKey::Swap(1));
    assert_eq!(tree.key(ch('K'), false), TreeKey::Swap(-1));
    // v goes from no preview to a big one, then normal, then none.
    assert_eq!(tree.key(ch('v'), false), TreeKey::Preview);
    assert_eq!(tree.preview, Preview::Big);
    assert_eq!(tree.key(ch('v'), false), TreeKey::Preview);
    assert_eq!(tree.preview, Preview::Normal);
    assert_eq!(tree.key(ch('v'), false), TreeKey::Preview);
    assert_eq!(tree.preview, Preview::Off);
    assert_eq!(tree.key(ch('O'), false), TreeKey::Rebuild);
    assert_eq!(tree.key(ch('r'), false), TreeKey::Rebuild);
    assert!(tree.sort_crit.reversed);
    assert_eq!(tree.key(ch('x'), false), TreeKey::Pass);
}

#[test]
fn the_help_opens_with_f1_and_c_h_and_any_other_key_closes_it() {
    let specs = sessions();
    let mut tree = built(&specs);
    for open in [keyc::KEYC_F1 as key_code, b'h' as key_code | KEYC_CTRL] {
        assert_eq!(tree.key(open, false), TreeKey::Pass);
        assert!(tree.help);
        // Mouse and focus keys leave it open.
        for ignored in [
            crate::key_codes::KEYC_MOUSEDOWN1_PANE,
            keyc::KEYC_FOCUS_IN as key_code,
            keyc::KEYC_FOCUS_OUT as key_code,
        ] {
            assert!(!tree.help_key(ignored));
            assert!(tree.help);
        }
        // Any other key closes it and does nothing else.
        assert!(tree.help_key(ch('j')));
        assert!(!tree.help);
        assert_eq!(tree.current, 0);
    }
}

#[test]
fn the_height_leaves_room_for_the_preview() {
    let specs: Vec<Spec> = (0..50).map(|i| spec(&format!("i{i}"), i, vec![])).collect();
    let mut tree = built(&specs);
    tree.preview = Preview::Normal;
    tree.set_height(30, None);
    assert_eq!(tree.height, 20);
    tree.set_height(30, Some(12));
    assert_eq!(tree.height, 18);
    // Under 10 lines left, the tree takes the screen, also with the
    // mode's rows (ENG-459).
    tree.set_height(12, None);
    assert_eq!(tree.height, 12);
    tree.set_height(12, Some(12));
    assert_eq!(tree.height, 12);
    tree.set_height(12, Some(4));
    assert_eq!(tree.height, 12);
    let mut few = built(&specs[..5]);
    few.preview = Preview::Normal;
    few.set_height(30, None);
    assert_eq!(few.height, 15);

    // A big preview leaves the tree a quarter, as many rows as it has
    // lines when they are fewer, and at least 2.
    tree.preview = Preview::Big;
    tree.set_height(30, None);
    assert_eq!(tree.height, 7);
    few.preview = Preview::Big;
    few.set_height(30, None);
    assert_eq!(few.height, 5);
    let mut one = built(&specs[..1]);
    one.preview = Preview::Big;
    one.set_height(30, None);
    assert_eq!(one.height, 2);
    // A preview of under 2 rows is not drawn.
    one.set_height(3, None);
    assert_eq!(one.height, 3);
}

#[test]
fn the_preview_flag_counts_give_the_sizes() {
    assert_eq!(Preview::from_flag_count(0), Preview::Normal);
    assert_eq!(Preview::from_flag_count(1), Preview::Off);
    assert_eq!(Preview::from_flag_count(2), Preview::Big);
    assert_eq!(Preview::from_flag_count(3), Preview::Big);
}

/// Two sessions (depth 0), the first with three windows (depth 1),
/// its second window with two panes (depth 2).
const TREE: [u32; 8] = [0, 1, 1, 2, 2, 1, 0, 1];

#[test]
fn swaps_with_the_next_sibling() {
    assert_eq!(swap_partner(&TREE, 1, 1), Some(2));
    assert_eq!(swap_partner(&TREE, 2, -1), Some(1));
    assert_eq!(swap_partner(&TREE, 3, 1), Some(4));
    assert_eq!(swap_partner(&TREE, 0, 1), Some(6));
    assert_eq!(swap_partner(&TREE, 6, -1), Some(0));
}

#[test]
fn swaps_step_over_children() {
    assert_eq!(swap_partner(&TREE, 2, 1), Some(5));
    assert_eq!(swap_partner(&TREE, 5, -1), Some(2));
}

#[test]
fn swaps_stop_at_a_parent_or_the_end() {
    assert_eq!(swap_partner(&TREE, 1, -1), None);
    assert_eq!(swap_partner(&TREE, 5, 1), None);
    assert_eq!(swap_partner(&TREE, 4, 1), None);
    assert_eq!(swap_partner(&TREE, 7, 1), None);
    assert_eq!(swap_partner(&TREE, 0, -1), None);
    assert_eq!(swap_partner(&TREE, 9, 1), None);
    assert_eq!(swap_partner(&[], 0, 1), None);
}

/// A small generator of numbers from a seed (xorshift), so the random
/// test runs the same every time.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A random tree of up to three levels. Tags are unique.
/// Children may be empty, which `some_of` keeps (an empty list never
/// reaches it at the top).
fn random_specs(rng: &mut Rng, depth: u32, next_tag: &mut u64) -> Vec<Spec> {
    let n = if depth == 0 { 1 + rng.below(6) } else { rng.below(5) };
    (0..n)
        .map(|_| {
            *next_tag += 1;
            let tag = *next_tag;
            let children = if depth < 2 { random_specs(rng, depth + 1, next_tag) } else { vec![] };
            spec(&format!("n{tag}"), tag, children)
        })
        .collect()
}

/// Some of the items of `all`, each left out with a chance of one in
/// five (with what is under it). The top level keeps one at least.
fn some_of(rng: &mut Rng, all: &[Spec]) -> Vec<Spec> {
    let mut kept = some_of_children(rng, all);
    if kept.is_empty() {
        kept.push(all[0].clone());
    }
    kept
}

/// Some of the children, which may be none.
fn some_of_children(rng: &mut Rng, all: &[Spec]) -> Vec<Spec> {
    let mut kept = Vec::new();
    for s in all {
        if rng.below(5) != 0 {
            kept.push(Spec { children: some_of_children(rng, &s.children), ..s.clone() });
        }
    }
    kept
}

const KEYS: &[key_code] = &[
    'q' as key_code,
    'k' as key_code,
    'j' as key_code,
    'K' as key_code,
    'J' as key_code,
    'g' as key_code,
    'G' as key_code,
    't' as key_code,
    'T' as key_code,
    'h' as key_code,
    'l' as key_code,
    '-' as key_code,
    '+' as key_code,
    'n' as key_code,
    'N' as key_code,
    'v' as key_code,
    '1' as key_code,
    '5' as key_code,
    keyc::KEYC_PPAGE as key_code,
    keyc::KEYC_NPAGE as key_code,
    keyc::KEYC_HOME as key_code,
    keyc::KEYC_END as key_code,
    't' as key_code | KEYC_CTRL,
    '-' as key_code | KEYC_META,
    '+' as key_code | KEYC_META,
];

/// Random trees, heights and keys, with a rebuild now and then from a
/// tree that may have lost or gained items. After every step the
/// current line shows and every shown item knows its line. An item may
/// be tagged with one of its parents (as in 3.8: a tagged item under a
/// collapsed item keeps its tag while its own parent is expanded, and
/// C-t tags only lines), so that is not checked.
#[test]
fn random_keys_keep_the_tree_whole() {
    let seeds: u64 = std::env::var("MODE_TREE_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(500);
    for seed in 1..=seeds {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let mut next_tag = 0;
        let all = random_specs(&mut rng, 0, &mut next_tag);
        let mut specs = all.clone();
        let mut tree = built(&specs);
        let height = 1 + rng.below(12) as u32;
        tree.height = height;
        tree.check_selected();
        for step in 0..200 {
            let what = rng.below(20);
            if what == 0 {
                // Items come and go, as sessions, windows and panes do,
                // but an item's place in the tree stays.
                specs = some_of(&mut rng, &all);
                build_at(&mut tree, &specs, height);
                let size = tree.lines.len() as u32;
                assert!(
                    size <= height || tree.offset + height <= size,
                    "seed {seed} step {step}: rows left empty"
                );
            } else {
                let key = KEYS[rng.below(KEYS.len() as u64) as usize];
                match tree.key(key, rng.below(4) == 0) {
                    TreeKey::Rebuild | TreeKey::Preview => build_at(&mut tree, &specs, height),
                    // The mode acts on the line chosen and closes, the
                    // view is not scrolled to it.
                    TreeKey::Choose => {
                        assert!((tree.current as usize) < tree.lines.len());
                        break;
                    }
                    _ => (),
                }
            }
            let at = format!("seed {seed} step {step}");
            assert!(!tree.lines.is_empty(), "{at}");
            assert!((tree.current as usize) < tree.lines.len(), "{at}: current {}", tree.current);
            assert!(tree.offset <= tree.current, "{at}: offset {} current {}", tree.offset, tree.current);
            assert!(tree.current < tree.offset + tree.height, "{at}: offset {} current {}", tree.offset, tree.current);
            for (i, l) in tree.lines.iter().enumerate() {
                let item = tree.item(l.item);
                assert_eq!(item.line, i as u32, "{at}");
            }
        }
    }
}

/// The drawing (`super::draw`) on a screen of its own, with formats
/// expanded by the format engine over the line's values only and laid
/// out with the server's style parser.
mod drawing {
    use std::collections::HashMap;

    use tmux_format::draw::Drawn;
    use tmux_format::{Engine, ExpandFlags, FormatEnv, LoopChild, LoopKind, LoopSort, Value};

    use super::super::draw::{ModeHelp, PreviewArea, TreeHost, TreeLook, draw_help, help};
    use super::*;
    use crate::format_env::ServerHost;
    use crate::screen_writer::testing::Recorder;
    use crate::screen_writer::{ScreenWriter, WriterState};
    use crate::style_::style_parse;
    use crate::{GRID_DEFAULT_CELL, GridAttr, GridCell, screen};


    /// A format tree holding only the values the drawing adds.
    struct Values(HashMap<String, String>);

    impl FormatEnv for Values {
        fn lookup(&self, name: &[u8], _for_time: bool) -> Option<Value> {
            let name = std::str::from_utf8(name).ok()?;
            self.0.get(name).map(|v| Value::Bytes(v.as_bytes().to_vec()))
        }

        fn children(&self, _: LoopKind, _: LoopSort, _: &[u8]) -> Option<Vec<LoopChild<'_>>> {
            None
        }
    }

    struct Host {
        engine: Engine,
        values: Values,
    }

    impl tmux_format::draw::DrawHost for Host {
        fn parse_style(&mut self, sy: &mut tmux_style::Style, base: &GridCell, text: &[u8]) -> bool {
            style_parse(sy, base, text).is_ok()
        }
    }

    impl TreeHost for Host {
        fn expand(&mut self, template: &str, values: &[(&str, String)]) -> Vec<u8> {
            for (k, v) in values {
                self.values.0.insert((*k).to_string(), v.clone());
            }
            self.engine.expand(&ServerHost, &self.values, template.as_bytes(), ExpandFlags { time: false })
        }

        fn layout(&mut self, base: &GridCell, available: u32, text: &[u8], default_colours: bool) -> Drawn {
            tmux_format::draw::draw(self, base, available, text, false, default_colours)
        }
    }

    fn host() -> Host {
        Host {
            engine: Engine::new(),
            values: Values(HashMap::new()),
        }
    }

    /// Draws `tree` on a screen of `sx` by `sy` and returns the screen
    /// and the preview's place.
    fn draw(tree: &ModeTree<&'static str>, look: &TreeLook, sx: u32, sy: u32) -> (screen, Option<PreviewArea>) {
        let mut s = crate::screen_writer::testing::screen(sx, sy);
        let mut st = WriterState::new();
        let mut sink = Recorder::default();
        let preview = {
            let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
            tree.draw(&mut w, look, &mut host())
        };
        (s, preview)
    }

    fn cell(s: &screen, x: u32, y: u32) -> GridCell {
        s.grid.view_get_cell(x, y)
    }

    /// Row `y` as text, line drawing characters as the box characters
    /// they stand for.
    fn row(s: &screen, y: u32) -> String {
        (0..s.grid.sx)
            .map(|x| {
                let gc = cell(s, x, y);
                let text = String::from_utf8_lossy(&gc.data.data[..gc.data.size as usize]).into_owned();
                if !gc.attr.intersects(GridAttr::GRID_ATTR_CHARSET) {
                    return text;
                }
                match text.as_str() {
                    "x" => "│",
                    "q" => "─",
                    "m" => "└",
                    "t" => "├",
                    "l" => "┌",
                    "k" => "┐",
                    "j" => "┘",
                    "+" => "→",
                    _ => "?",
                }
                .to_string()
            })
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    fn rows(s: &screen, n: u32) -> Vec<String> {
        (0..n).map(|y| row(s, y)).collect()
    }

    /// The sessions tree on 40 columns without a preview.
    fn tree() -> ModeTree<&'static str> {
        let specs = sessions();
        let mut tree = built(&specs);
        tree.preview = Preview::Off;
        tree.width = 40;
        tree
    }

    #[test]
    fn lines_have_keys_branches_and_marks() {
        let (s, preview) = draw(&tree(), &TreeLook::default(), 40, 24);
        assert_eq!(preview, None);
        assert_eq!(
            rows(&s, 9),
            [
                "(0) - a",
                "(1) ├─→   a0",
                "(2) ├─→ - a1",
                "(3) │   ├─→ p0",
                "(4) │   └─→ p1",
                "(5) └─→   a2",
                "(6) - b",
                "(7) └─→ b0",
                "",
            ]
        );
    }

    #[test]
    fn names_line_up_by_depth_when_asked() {
        let mut tree = tree();
        for name in ["a0", "a1", "a2"] {
            let id = (0..tree.lines.len())
                .map(|i| tree.lines[i].item)
                .find(|&id| tree.item(id).name == name)
                .unwrap();
            tree.item_mut(id).align = 1;
            tree.item_mut(id).name = if name == "a1" { "long".to_string() } else { name.to_string() };
        }
        let (s, _) = draw(&tree, &TreeLook::default(), 40, 24);
        assert_eq!(row(&s, 1), "(1) ├─→     a0");
        assert_eq!(row(&s, 2), "(2) ├─→ - long");
    }

    #[test]
    fn the_selected_line_is_styled_whole_and_a_tagged_line_is_cyan() {
        let mut tree = tree();
        tree.set_current(10);
        let id = tree.lines[1].item;
        tree.item_mut(id).tagged = true;
        let mut look = TreeLook::default();
        look.selection.bg = Colour::from_raw(3);
        let (s, _) = draw(&tree, &look, 40, 24);
        assert_eq!(row(&s, 1), "(1) ├─→   a0*");
        for x in [0, 10, 39] {
            assert_eq!(cell(&s, x, 1).bg, Colour::from_raw(3), "column {x}");
        }
        assert_eq!(cell(&s, 10, 1).fg, Colour::theme(8));
        assert_eq!(cell(&s, 10, 2).bg, GRID_DEFAULT_CELL.bg);
        // The prefix is light grey, the name in the cell's colour.
        assert_eq!(cell(&s, 0, 0).fg, Colour::theme(2));
        assert_eq!(cell(&s, 4, 0).fg, Colour::theme(6), "the - mark is red");
        assert_eq!(cell(&s, 6, 0).fg, GRID_DEFAULT_CELL.fg);
    }

    #[test]
    fn an_item_with_text_has_a_separator() {
        let mut tree = tree();
        let id = tree.lines[0].item;
        tree.item_mut(id).text = Some(b"#[fg=red]two windows".to_vec());
        tree.set_current(2);
        let (s, _) = draw(&tree, &TreeLook::default(), 40, 24);
        assert_eq!(row(&s, 0), "(0) - a: two windows");
        assert_eq!(cell(&s, 7, 0).fg, Colour::theme(2));
        assert_eq!(cell(&s, 9, 0).fg, Colour::from_raw(1));
        // The selected line keeps the selection's colours.
        tree.set_current(1);
        let (s, _) = draw(&tree, &TreeLook::default(), 40, 24);
        assert_eq!((cell(&s, 7, 0).fg, cell(&s, 9, 0).fg), (Colour::DEFAULT, Colour::DEFAULT));
    }

    #[test]
    fn the_preview_box_has_a_title_and_leaves_room_for_the_mode() {
        let mut tree = tree();
        tree.preview = Preview::Normal;
        tree.height = 12;
        tree.width = 70;
        tree.sort_crit.order_seq = &[crate::sort::SortOrder::Index, crate::sort::SortOrder::Name];
        tree.sort_crit.order = Some(crate::sort::SortOrder::Name);
        tree.sort_crit.reversed = true;
        tree.filter = Some(c"x".to_owned());
        tree.set_current(110);
        let look = TreeLook {
            view_name: Some("preview"),
            ..TreeLook::default()
        };
        let (s, preview) = draw(&tree, &look, 70, 24);
        assert_eq!(
            row(&s, 12),
            "┌ p0 (sort: name, reversed) (view: preview) (filter: active) ────────┐"
        );
        assert_eq!(row(&s, 12).chars().count(), 70);
        assert_eq!(row(&s, 23), format!("└{}┘", "─".repeat(68)));
        let area = preview.unwrap();
        assert_eq!(tree.item(area.item).name, "p0");
        assert_eq!((area.sx, area.sy), (66, 10));
        assert_eq!((s.cx, s.cy), (2, 13));
    }

    #[test]
    fn a_title_that_does_not_fit_is_left_out() {
        let mut tree = tree();
        tree.preview = Preview::Normal;
        tree.height = 12;
        let id = tree.lines[0].item;
        tree.item_mut(id).name = "x".repeat(30);
        tree.width = 20;
        let (s, preview) = draw(&tree, &TreeLook::default(), 20, 24);
        assert_eq!(row(&s, 12), format!("┌{}┐", "─".repeat(18)));
        assert!(preview.is_some());
    }

    #[test]
    fn a_long_line_is_cut_at_the_width() {
        let mut tree = tree();
        let id = tree.lines[0].item;
        tree.item_mut(id).text = Some(b"0123456789".repeat(10));
        let (s, _) = draw(&tree, &TreeLook::default(), 40, 24);
        assert_eq!(row(&s, 0).chars().count(), 40);
    }

    #[test]
    fn nothing_is_drawn_without_lines_or_room() {
        let mut tree = tree();
        tree.height = 0;
        let (s, preview) = draw(&tree, &TreeLook::default(), 40, 24);
        assert_eq!((row(&s, 0), preview), (String::new(), None));
        let (s, _) = draw(&built(&[]), &TreeLook::default(), 40, 24);
        assert_eq!(row(&s, 0), "");
    }

    /// Draws the help of `own` over `tree` on a screen of `sx` by `sy`.
    fn draw_with_help(own: Option<&ModeHelp>, sx: u32, sy: u32) -> screen {
        let mut tree = tree();
        tree.width = sx;
        tree.help = true;
        let mut s = crate::screen_writer::testing::screen(sx, sy);
        let mut st = WriterState::new();
        let mut sink = Recorder::default();
        let mut host = host();
        host.values.0.insert("tree-mode-border-style".into(), "fg=blue".into());
        let border = GridCell { fg: Colour::from_raw(4), ..GRID_DEFAULT_CELL };
        let mut w = ScreenWriter::new(&mut s, &mut st, &mut sink);
        tree.draw(&mut w, &TreeLook::default(), &mut host);
        draw_help(&mut w, own, &border, &mut host);
        s
    }

    #[test]
    fn the_help_is_a_box_in_the_middle_with_the_modes_lines() {
        // 20 common lines, 7 of choose-buffer, 1 at the end: a box of 41
        // by 30 in 45 by 32.
        let s = draw_with_help(Some(&help::BUFFER), 45, 32);
        let rows = rows(&s, 32);
        assert_eq!(&rows[1][2..], format!("┌{}┐", "─".repeat(39)));
        let line = |y: usize| rows[y].chars().skip(2).collect::<String>();
        assert_eq!(line(2), format!("│      Up, k │ Move cursor up{}│", " ".repeat(11)));
        assert!(line(8).starts_with("│    Left, h │ Collapse buffer "));
        assert!(line(22).starts_with("│      Enter │ Paste selected buffer "));
        assert!(line(29).starts_with("│  q, Escape │ Exit mode "));
        assert_eq!(line(30), format!("└{}┘", "─".repeat(39)));
        // The box and the line after a key are in the border style, the
        // keys in themelightgrey.
        assert_eq!(cell(&s, 2, 1).fg, Colour::from_raw(4));
        assert_eq!(cell(&s, 15, 2).fg, Colour::from_raw(4));
        assert_eq!(cell(&s, 9, 2).fg, Colour::theme(2));
    }

    #[test]
    fn the_help_is_as_wide_as_the_mode_asks() {
        // choose-tree asks for 51 columns, the common lines are 39 wide.
        // Its box is 53 by 36.
        let s = draw_with_help(Some(&help::TREE), 60, 40);
        let top: String = row(&s, 2).chars().skip(3).collect();
        assert_eq!(top, format!("┌{}┐", "─".repeat(51)));
        let s = draw_with_help(None, 45, 30);
        // Without the mode's lines the box is 41 by 23, from column 2.
        assert_eq!(row(&s, 3).chars().skip(2).count(), 41);
    }

    #[test]
    fn the_help_is_not_drawn_on_a_screen_too_small_for_it() {
        let s = draw_with_help(Some(&help::BUFFER), 45, 29);
        assert!(rows(&s, 29).iter().all(|r| !r.contains('┌')));
        let s = draw_with_help(Some(&help::BUFFER), 40, 32);
        assert!(rows(&s, 32).iter().all(|r| !r.contains('┌')));
    }
}
