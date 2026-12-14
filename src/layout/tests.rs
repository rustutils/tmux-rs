//! Tests of the safe layout, with no window or server.
#![forbid(unsafe_code)]

use super::set::{SetInput, LAYOUT_SETS};
use super::tree::{Geometry, Layout, LayoutCellId, LayoutEvent};
use crate::{PaneId, layout_type, pane_status};

const OFF: pane_status = pane_status::PANE_STATUS_OFF;
const LR: layout_type = layout_type::LAYOUT_LEFTRIGHT;
const TB: layout_type = layout_type::LAYOUT_TOPBOTTOM;

fn p(n: u32) -> PaneId {
    PaneId(n)
}

/// A layout of one pane, %0, in a window of `sx` by `sy`.
fn one(sx: u32, sy: u32) -> Layout {
    let mut l = Layout::new();
    let events = l.init(p(0), sx, sy);
    assert_eq!(events, vec![LayoutEvent::FixPanes { skip: None }]);
    l
}

/// Splits `pane` and puts `new` in the new cell.
fn split(l: &mut Layout, pane: u32, new: u32, type_: layout_type, size: i32, before: bool) -> Option<LayoutCellId> {
    let lc = l.split_pane(p(pane), type_, size, before, false, OFF)?;
    let _ = l.assign_pane(lc, p(new), false);
    Some(lc)
}

/// Every pane's place as `%n:xoff,yoff,sxxsy`, in pane order.
fn places(l: &Layout, panes: &[u32], status: pane_status) -> String {
    panes
        .iter()
        .map(|&n| match l.pane_place(p(n), status) {
            Some((x, y, sx, sy)) => format!("%{n}:{x},{y},{sx}x{sy}"),
            None => format!("%{n}:none"),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether every node's children fill it exactly, with a border
/// between each, and lie where their offsets say.
fn fills(l: &Layout, id: LayoutCellId) -> Result<(), String> {
    let c = l.cell(id).unwrap();
    if c.type_ == layout_type::LAYOUT_WINDOWPANE || !l.has_tiled_child(id) {
        return Ok(());
    }
    let mut at = if c.type_ == LR { c.xoff } else { c.yoff };
    for &child in &c.cells {
        let k = l.cell(child).unwrap();
        // Cells out of the tiled layout take no space.
        if !l.is_tiled(child) && !l.has_tiled_child(child) {
            continue;
        }
        let (along, pos, across, other, kpos) = if c.type_ == LR {
            (k.sx, k.xoff, k.sy, c.sy, (k.yoff, c.yoff))
        } else {
            (k.sy, k.yoff, k.sx, c.sx, (k.xoff, c.xoff))
        };
        if pos != at || across != other || kpos.0 != kpos.1 {
            return Err(format!("{child:?} of {id:?} is out of place"));
        }
        at += along as i32 + 1;
        fills(l, child)?;
    }
    let size = if c.type_ == LR { c.xoff + c.sx as i32 } else { c.yoff + c.sy as i32 };
    if at - 1 != size {
        return Err(format!("children of {id:?} fill {} of {size}", at - 1));
    }
    Ok(())
}

fn input<'a>(panes: &'a [PaneId], sx: u32, sy: u32) -> SetInput<'a> {
    SetInput {
        panes,
        sx,
        sy,
        status: OFF,
        main_pane_height: b"24",
        main_pane_width: b"80",
        other_pane_height: b"0",
        other_pane_width: b"0",
        max_columns: 0,
    }
}

#[test]
fn a_split_halves_the_cell_and_the_new_pane_takes_the_rest() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, -1, false).unwrap();
    assert_eq!(places(&l, &[0, 1], OFF), "%0:0,0,40x24 %1:41,0,39x24");
    split(&mut l, 1, 2, TB, -1, false).unwrap();
    assert_eq!(places(&l, &[0, 1, 2], OFF), "%0:0,0,40x24 %1:41,0,39x12 %2:41,13,39x11");
    l.check().unwrap();
    fills(&l, l.root().unwrap()).unwrap();
}

#[test]
fn a_split_before_puts_the_new_pane_first() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, 10, true).unwrap();
    assert_eq!(places(&l, &[1, 0], OFF), "%1:0,0,10x24 %0:11,0,69x24");
    l.check().unwrap();
}

#[test]
fn there_is_no_room_to_split_a_cell_of_two_columns() {
    let mut l = one(2, 24);
    assert_eq!(split(&mut l, 0, 1, LR, -1, false), None);
    let mut l = one(80, 2);
    assert_eq!(split(&mut l, 0, 1, TB, -1, false), None);
    l.check().unwrap();
}

#[test]
fn the_status_line_takes_a_line_from_the_top_cells() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, TB, -1, false).unwrap();
    split(&mut l, 0, 2, LR, -1, false).unwrap();
    let top = pane_status::PANE_STATUS_TOP;
    assert_eq!(places(&l, &[0, 2, 1], top), "%0:0,1,40x11 %2:41,1,39x11 %1:0,13,80x11");
    let bottom = pane_status::PANE_STATUS_BOTTOM;
    assert_eq!(places(&l, &[0, 2, 1], bottom), "%0:0,0,40x12 %2:41,0,39x12 %1:0,13,80x10");
}

#[test]
fn closing_a_pane_gives_its_space_to_the_next_and_drops_the_node() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, -1, false).unwrap();
    split(&mut l, 1, 2, TB, -1, false).unwrap();
    let events = l.close_pane(p(1), OFF);
    assert_eq!(events, vec![LayoutEvent::FixPanes { skip: None }, LayoutEvent::Changed]);
    assert_eq!(places(&l, &[0, 2], OFF), "%0:0,0,40x24 %2:41,0,39x24");
    let events = l.close_pane(p(2), OFF);
    assert_eq!(events, vec![LayoutEvent::FixPanes { skip: None }, LayoutEvent::Changed]);
    assert_eq!(places(&l, &[0], OFF), "%0:0,0,80x24");
    let events = l.close_pane(p(0), OFF);
    assert_eq!(events, vec![LayoutEvent::Changed]);
    assert_eq!(l.root(), None);
    l.check().unwrap();
}

#[test]
fn a_cell_that_is_gone_is_not_found_again() {
    let mut l = one(80, 24);
    let lc = split(&mut l, 0, 1, LR, -1, false).unwrap();
    let _ = l.close_pane(p(1), OFF);
    assert!(l.cell(lc).is_none());
    let again = split(&mut l, 0, 1, LR, -1, false).unwrap();
    assert_ne!(lc, again);
    assert!(l.cell(lc).is_none());
}

#[test]
fn resizing_the_window_spreads_the_change_over_the_panes() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, -1, false).unwrap();
    let _ = l.resize(100, 30, OFF, &[]);
    assert_eq!(places(&l, &[0, 1], OFF), "%0:0,0,50x30 %1:51,0,49x30");
    let _ = l.resize(3, 2, OFF, &[]);
    assert_eq!(places(&l, &[0, 1], OFF), "%0:0,0,1x2 %1:2,0,1x2");
    l.check().unwrap();
    fills(&l, l.root().unwrap()).unwrap();
}

#[test]
fn a_pane_resized_to_a_size_moves_the_border_after_it() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, -1, false).unwrap();
    let events = l.resize_pane_to(p(0), LR, 20, OFF);
    assert_eq!(events, vec![LayoutEvent::FixPanes { skip: None }, LayoutEvent::Changed]);
    assert_eq!(places(&l, &[0, 1], OFF), "%0:0,0,20x24 %1:21,0,59x24");
    // The last pane moves the border before it.
    let _ = l.resize_pane_to(p(1), LR, 30, OFF);
    assert_eq!(places(&l, &[0, 1], OFF), "%0:0,0,49x24 %1:50,0,30x24");
    // Nothing splits top to bottom, so nothing changes.
    assert_eq!(l.resize_pane_to(p(1), TB, 5, OFF), vec![]);
}

#[test]
fn zoom_puts_the_layout_aside_and_unzoom_brings_it_back() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, -1, false).unwrap();
    let before = l.dump(l.root().unwrap());
    let cell0 = l.pane_cell(p(0));
    let _ = l.zoom(p(1), 80, 24, &[]);
    assert_eq!(places(&l, &[0, 1], OFF), "%0:none %1:0,0,80x24");
    assert_eq!(l.saved_pane_cell(p(0)), cell0);
    l.check().unwrap();
    let _ = l.unzoom(None);
    assert_eq!(l.dump(l.root().unwrap()), before);
    assert_eq!(l.pane_cell(p(0)), cell0);
    assert_eq!(l.saved_root(), None);
    l.check().unwrap();
}

#[test]
fn swapping_cells_keeps_panes_and_cells_paired() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, -1, false).unwrap();
    split(&mut l, 1, 2, TB, -1, false).unwrap();
    let (c0, c2) = (l.pane_cell(p(0)), l.pane_cell(p(2)));
    l.give_cell(p(0), c2);
    l.give_cell(p(2), c0);
    l.check().unwrap();
    assert_eq!(places(&l, &[0, 1, 2], OFF), "%0:41,13,39x11 %1:41,0,39x12 %2:0,0,40x24");

    // A rotation: every pane takes the next one's cell.
    let (c0, c1, c2) = (l.pane_cell(p(0)), l.pane_cell(p(1)), l.pane_cell(p(2)));
    l.give_cell(p(0), c1);
    l.give_cell(p(1), c2);
    l.give_cell(p(2), c0);
    l.check().unwrap();
}

#[test]
fn a_pane_moved_to_another_layout_leaves_its_cell_to_the_other_pane() {
    let mut a = one(80, 24);
    let mut b = Layout::new();
    let _ = b.init(p(5), 80, 24);
    let (ca, cb) = (a.pane_cell(p(0)), b.pane_cell(p(5)));
    a.give_cell(p(5), ca);
    b.give_cell(p(0), cb);
    a.check().unwrap();
    b.check().unwrap();
    assert_eq!(a.pane_cell(p(0)), None);
    assert_eq!(a.pane_cell(p(5)), ca);
}

#[test]
fn spread_out_makes_the_panes_of_a_node_even() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, 10, false).unwrap();
    split(&mut l, 1, 2, LR, 3, false).unwrap();
    let events = l.spread_out(p(1), OFF);
    assert_eq!(events, vec![LayoutEvent::FixPanes { skip: None }]);
    assert_eq!(places(&l, &[0, 1, 2], OFF), "%0:0,0,26x24 %1:27,0,26x24 %2:54,0,26x24");
    // Already even: nothing to do.
    assert_eq!(l.spread_out(p(1), OFF), vec![]);
}

#[test]
fn presets_build_a_new_tree_and_ask_for_the_window_size() {
    let panes = [p(0), p(1), p(2), p(3)];
    let mut l = one(80, 24);
    for (i, &n) in [1, 2, 3].iter().enumerate() {
        split(&mut l, i as u32, n, LR, -1, false).unwrap();
    }
    let events = l.set_select(0, &input(&panes, 80, 24));
    assert_eq!(
        events,
        vec![
            LayoutEvent::FixPanes { skip: None },
            LayoutEvent::WindowSize { sx: 80, sy: 24 },
            LayoutEvent::Changed,
            LayoutEvent::Redraw,
        ]
    );
    assert_eq!(places(&l, &[0, 1, 2, 3], OFF), "%0:0,0,20x24 %1:21,0,19x24 %2:41,0,19x24 %3:61,0,19x24");
    let _ = l.set_select(6, &input(&panes, 80, 24));
    assert_eq!(places(&l, &[0, 1, 2, 3], OFF), "%0:0,0,39x11 %1:40,0,40x11 %2:0,12,39x12 %3:40,12,40x12");
    let _ = l.set_select(2, &input(&panes, 80, 24));
    assert_eq!(places(&l, &[0, 1, 2, 3], OFF), "%0:0,0,80x22 %1:0,23,26x1 %2:27,23,26x1 %3:54,23,26x1");
    l.check().unwrap();
    // One pane: nothing happens.
    let mut one_pane = one(80, 24);
    assert_eq!(one_pane.set_select(0, &input(&[p(0)], 80, 24)), vec![]);
}

#[test]
fn a_dump_parses_back_to_the_same_layout() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, -1, false).unwrap();
    split(&mut l, 1, 2, TB, 5, false).unwrap();
    let dump = l.dump(l.root().unwrap());
    assert_eq!(dump, "78ba,80x24,0,0{40x24,0,0,0,39x24,41,0[39x18,41,0,1,39x5,41,19,2]}");

    let mut m = one(80, 24);
    split(&mut m, 0, 1, TB, -1, false).unwrap();
    split(&mut m, 0, 2, TB, -1, false).unwrap();
    let parsed = m.parse(dump.as_bytes(), 0, &tiled(&[p(0), p(1), p(2)]), OFF).unwrap();
    assert_eq!(
        parsed.events,
        vec![LayoutEvent::WindowSize { sx: 80, sy: 24 }, LayoutEvent::FixPanes { skip: None }]
    );
    assert_eq!(parsed.order, None);
    assert_eq!(m.dump(m.root().unwrap()), dump);
    m.check().unwrap();
}

#[test]
fn a_layout_with_more_cells_than_panes_loses_the_bottom_right() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, -1, false).unwrap();
    let _ = l
        .parse(b"78ba,80x24,0,0{40x24,0,0,0,39x24,41,0[39x18,41,0,1,39x5,41,19,2]}", 0, &tiled(&[p(0), p(1)]), OFF)
        .unwrap();
    assert_eq!(places(&l, &[0, 1], OFF), "%0:0,0,40x24 %1:41,0,39x24");
    l.check().unwrap();
}

/// Panes that are all tiled, as parse takes them.
fn tiled(panes: &[PaneId]) -> Vec<(PaneId, bool)> {
    panes.iter().map(|&p| (p, false)).collect()
}

/// A layout string with its checksum.
fn with_csum(body: &str) -> String {
    format!("{:04x},{body}", super::custom::layout_checksum(body.as_bytes()))
}

#[test]
fn a_layout_that_is_not_taken_leaves_the_old_one() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, -1, false).unwrap();
    let before = l.dump(l.root().unwrap());
    let panes = tiled(&[p(0), p(1)]);
    let cases = [
        ("nonsense".to_string(), "malformed layout header"),
        ("1234,80x24,0,0".to_string(), "invalid layout checksum"),
        (with_csum("80x24,0,0x"), "invalid layout"),
        (with_csum("80x24,0,0{40x24,0,0,0"), "invalid layout"),
        (with_csum("80x24,0,0,0]"), "trailing data"),
        (with_csum("80x24,0,0,0"), "have 2 panes but need 1"),
        (with_csum("80x24,0,0{40x24,0,0,0,39x23,41,0,1}"), "size mismatch after applying layout"),
    ];
    for (layout, error) in cases {
        assert_eq!(l.parse(layout.as_bytes(), 0, &panes, OFF), Err(error.to_string()), "{layout}");
        assert_eq!(l.dump(l.root().unwrap()), before);
        l.check().unwrap();
    }
}

/// Seven panes side by side in a window of one line: 3.8's tiled wraps
/// the height of its rows and its server dies.
#[test]
fn tiled_in_a_window_of_one_line_takes_the_smallest_panes() {
    let panes: Vec<PaneId> = (0..7).map(p).collect();
    let mut l = one(200, 1);
    for q in 1..7 {
        split(&mut l, q - 1, q, LR, -1, false).unwrap();
    }
    let _ = l.set_select(6, &input(&panes, 200, 1));
    let root = l.cell(l.root().unwrap()).unwrap();
    assert_eq!((root.sx, root.sy), (200, 5));
    l.check().unwrap();
    fills(&l, l.root().unwrap()).unwrap();
}

#[test]
fn closing_a_pane_without_a_cell_changes_nothing() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, -1, false).unwrap();
    let _ = l.zoom(p(1), 80, 24, &[]);
    assert_eq!(l.close_pane(p(0), OFF), vec![]);
    l.check().unwrap();
}

#[test]
fn a_shrink_stops_when_no_cell_can_give_up_more() {
    let mut l = one(3, 1);
    split(&mut l, 0, 1, LR, -1, false).unwrap();
    let root = l.root().unwrap();
    l.resize_adjust(root, LR, -5, OFF);
    assert_eq!(places(&l, &[0, 1], OFF), "%0:0,0,1x1 %1:2,0,1x1");
}

#[test]
fn every_preset_has_a_name() {
    assert_eq!(LAYOUT_SETS.len(), 7);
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

/// Random splits, closes, resizes, presets, zooms and parses, checking
/// after each that the tree hangs together and that every pane has a
/// cell, and that every node's children fill it. A preset or a spread
/// in a window too small for its panes leaves the cells as they are, as
/// in 3.8 (`spread_cell` gives up), and the panes overlap. 3.8's sums wrap
/// in such a layout, so the seed ends there.
#[test]
fn random_operations_keep_the_layout_whole() {
    let seeds: u64 = std::env::var("LAYOUT_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(300);
    for seed in 1..=seeds {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let (mut sx, mut sy) = (80u32, 24u32);
        let mut l = one(sx, sy);
        let mut panes = vec![p(0)];
        let mut next = 1;
        for step in 0..60 {
            let status = match rng.below(3) {
                0 => pane_status::PANE_STATUS_TOP,
                1 => pane_status::PANE_STATUS_BOTTOM,
                _ => OFF,
            };
            let pane = panes[rng.below(panes.len() as u64) as usize];
            let type_ = if rng.below(2) == 0 { LR } else { TB };
            let what = rng.below(10);
            let before = l.root().map(|root| l.dump(root));
            let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match what {
                0 | 1 => {
                    let size = if rng.below(2) == 0 { -1 } else { rng.below(40) as i32 };
                    let full = rng.below(4) == 0;
                    if let Some(lc) = l.split_pane(pane, type_, size, rng.below(2) == 0, full, status) {
                        let _ = l.assign_pane(lc, p(next), false);
                        panes.push(p(next));
                        next += 1;
                    }
                }
                2 if panes.len() > 1 => {
                    let _ = l.close_pane(pane, status);
                    panes.retain(|&q| q != pane);
                }
                3 => {
                    sx = 1 + rng.below(120) as u32;
                    sy = 1 + rng.below(50) as u32;
                    let _ = l.resize(sx, sy, status, &[]);
                }
                4 => {
                    let change = rng.below(30) as i32 - 15;
                    let _ = l.resize_pane(pane, type_, change, rng.below(2) == 0, status);
                }
                5 => {
                    let _ = l.resize_pane_to(pane, type_, rng.below(60) as u32, status);
                }
                6 => {
                    let mut input = input(&panes, sx, sy);
                    input.status = status;
                    let _ = l.set_select(rng.below(7) as usize, &input);
                }
                7 if panes.len() > 1 => {
                    let _ = l.zoom(pane, sx, sy, &[]);
                    l.check().unwrap_or_else(|e| panic!("seed {seed} step {step} zoomed: {e}"));
                    let _ = l.unzoom(None);
                }
                8 => {
                    let _ = l.spread_out(pane, status);
                }
                9 => {
                    let dump = l.dump(l.root().unwrap());
                    l.parse(dump.as_bytes(), 0, &tiled(&panes), status)
                        .unwrap_or_else(|e| panic!("seed {seed} step {step}: {dump}: {e}"));
                }
                _ => (),
            }));
            if ran.is_err() {
                panic!("seed {seed} step {step} op {what} on {before:?} in {sx}x{sy}");
            }
            let at = || format!("seed {seed} step {step} op {what}");
            l.check().unwrap_or_else(|e| panic!("{}: {e}", at()));
            for &q in &panes {
                assert!(l.pane_cell(q).is_some(), "{}: %{} has no cell", at(), q.0);
            }
            if let Err(e) = fills(&l, l.root().unwrap()) {
                let dump = l.dump(l.root().unwrap());
                assert!(matches!(what, 6 | 8), "{}: {e}: {dump} in {sx}x{sy}", at());
                break;
            }
        }
    }
}

/// split-window -fh in this layout made the bottom cell of the left
/// column smaller than its minimum when the heights were worked out
/// again, the space left wrapped and the next cell got a size of about
/// four billion. 3.8's server dies there.
#[test]
fn a_full_size_split_does_not_wrap_a_size() {
    let dump = "4e00,75x14,0,0[75x9,0,0{31x9,0,0[31x2,0,0,0,31x6,0,3{7x6,0,3,2,23x6,8,3,3}],43x9,32,0[43x1,32,0,4,43x1,32,2,5,43x1,32,4,6,43x1,32,6,7,43x1,32,8,8]},75x1,0,10,9,75x2,0,12,10]";
    let panes: Vec<PaneId> = [0, 2, 3, 4, 5, 6, 7, 8, 9, 10].into_iter().map(p).collect();
    let mut l = one(75, 9);
    for q in 2..11 {
        split(&mut l, 0, q, TB, -1, false);
    }
    l.parse(dump.as_bytes(), 0, &tiled(&panes), OFF).unwrap();
    let lc = l.split_pane(p(0), LR, -1, false, true, OFF).unwrap();
    let _ = l.assign_pane(lc, p(99), false);
    l.check().unwrap();
    fills(&l, l.root().unwrap()).unwrap();
}

/// The window size after `events`: a preset or a parsed layout asks for
/// the size of its root.
fn window_after(events: &[LayoutEvent], size: &mut (u32, u32)) {
    for event in events {
        if let LayoutEvent::WindowSize { sx, sy } = *event {
            *size = (sx, sy);
        }
    }
}

/// Replays the steps of one case of `cases38.rs` and returns, for the
/// first step whose outcome differs from 3.8's, the step, 3.8's outcome
/// and this one's.
fn replay(case: &super::cases38::Case) -> Option<(String, String, String)> {
    let status = match case.status {
        "top" => pane_status::PANE_STATUS_TOP,
        "bottom" => pane_status::PANE_STATUS_BOTTOM,
        _ => OFF,
    };
    let mut size = case.size;
    // The size resize-window asked for, which recalculate_sizes gives
    // the window again after a kill (window-size is manual).
    let mut manual = case.size;
    let mut l = one(size.0, size.1);
    // The window's panes in list order, as presets take them.
    let mut order = vec![p(0)];
    let mut next = 1;
    for &(step, want) in case.steps {
        let words: Vec<&str> = step.split(' ').collect();
        let pane = || p(words[1][1..].parse().unwrap());
        let mut result = "ok".to_string();
        match words[0] {
            "split" => {
                let type_ = if words[2] == "h" { LR } else { TB };
                let flags = words.get(4).copied().unwrap_or("");
                let (before, full) = (flags.contains('b'), flags.contains('f'));
                match l.split_pane(pane(), type_, words[3].parse().unwrap(), before, full, status) {
                    None => result = "error no space for a new pane".to_string(),
                    Some(lc) => {
                        let new = p(next);
                        next += 1;
                        // Where window_add_pane puts the new pane.
                        let at = order.iter().position(|&q| q == pane()).unwrap();
                        match (before, full) {
                            (true, true) => order.insert(0, new),
                            (false, true) => order.push(new),
                            (true, false) => order.insert(at, new),
                            (false, false) => order.insert(at + 1, new),
                        }
                        let _ = l.assign_pane(lc, new, false);
                    }
                }
            }
            "kill" => {
                let _ = l.close_pane(pane(), status);
                order.retain(|&q| q != pane());
                if size != manual {
                    let _ = l.resize(manual.0, manual.1, status, &[]);
                    let root = l.cell(l.root().unwrap()).unwrap();
                    size = (manual.0.max(root.sx), manual.1.max(root.sy));
                }
            }
            "resize" => {
                let n: i32 = words[3].parse().unwrap();
                let (type_, change) = match words[2] {
                    "L" => (LR, -n),
                    "R" => (LR, n),
                    "U" => (TB, -n),
                    _ => (TB, n),
                };
                let _ = l.resize_pane(pane(), type_, change, true, status);
            }
            "resizeto" => {
                let mut n: u32 = words[3].parse().unwrap();
                if words[2] == "x" {
                    let _ = l.resize_pane_to(pane(), LR, n, status);
                } else {
                    // resize-pane -y counts the pane status line on an
                    // edge of the window (src/pane_ops.rs).
                    let (_, yoff, _, sy) = l.pane_place(pane(), status).unwrap();
                    if (status == pane_status::PANE_STATUS_TOP && yoff == 1)
                        || (status == pane_status::PANE_STATUS_BOTTOM && yoff + sy as i32 == size.1 as i32 - 1)
                    {
                        n += 1;
                    }
                    let _ = l.resize_pane_to(pane(), TB, n, status);
                }
            }
            "layout" => {
                let index = LAYOUT_SETS.iter().position(|&s| s == words[1]).unwrap();
                let mut input = input(&order, size.0, size.1);
                input.status = status;
                let events = l.set_select(index, &input);
                window_after(&events, &mut size);
            }
            "spread" => {
                let _ = l.spread_out(pane(), status);
            }
            "window" => {
                let (w, h) = words[1].split_once('x').unwrap();
                let (w, h) = (w.parse().unwrap(), h.parse().unwrap());
                manual = (w, h);
                let _ = l.resize(w, h, status, &[]);
                // The window is no smaller than the layout (resize_window).
                let root = l.cell(l.root().unwrap()).unwrap();
                size = (w.max(root.sx), h.max(root.sy));
            }
            other => panic!("unknown step {other}"),
        }
        let mut panes = order.clone();
        panes.sort();
        let places: Vec<String> = panes
            .iter()
            .map(|&q| {
                let (x, y, sx, sy) = l.pane_place(q, status).unwrap();
                format!("%{}:{x},{y},{sx}x{sy}", q.0)
            })
            .collect();
        let got = format!("{result}; {}x{} {}", size.0, size.1, places.join(" "));
        if got != want {
            return Some((step.to_string(), want.to_string(), got));
        }
        l.check().unwrap();
    }
    None
}

/// Random sequences of splits, kills, resizes, presets, spreads and
/// window sizes recorded from 3.8 (`src/layout/cases/gen.py`) give the
/// same panes here.
#[test]
fn sequences_from_3_8_give_the_same_panes() {
    let mut failed = Vec::new();
    for (n, case) in super::cases38::CASES.iter().enumerate() {
        if let Some((step, want, got)) = replay(case) {
            failed.push(format!("case {n} ({}x{} {}), {step}:\n  3.8:  {want}\n  this: {got}", case.size.0, case.size.1, case.status));
        }
    }
    assert!(failed.is_empty(), "{} of {} cases differ:\n{}", failed.len(), super::cases38::CASES.len(), failed.join("\n"));
}

/// Puts floating pane `new` next to the cell of `pane`, `sx` by `sy` at
/// `x`, `y`.
fn float(l: &mut Layout, pane: u32, new: u32, (x, y, sx, sy): (i32, i32, u32, u32)) -> LayoutCellId {
    let lc = l.floating_pane(Some(p(pane)), Geometry { sx, sy, xoff: x, yoff: y });
    let _ = l.assign_pane(lc, p(new), false);
    l.check().unwrap();
    lc
}

#[test]
fn a_floating_pane_next_to_a_root_pane_gets_a_node_above_both() {
    let mut l = one(80, 24);
    let lc = float(&mut l, 0, 1, (4, 2, 40, 6));
    let root = l.root().unwrap();
    let r = l.cell(root).unwrap();
    assert_eq!(r.type_, TB);
    assert_eq!(r.cells, vec![l.pane_cell(p(0)).unwrap(), lc]);
    assert!(l.cell(lc).unwrap().floating);
    assert_eq!(places(&l, &[0, 1], OFF), "%0:0,0,80x24 %1:4,2,40x6");
    assert_eq!(l.count_cells(root, false), 1);
    assert_eq!(l.count_cells(root, true), 2);
    // A floating pane gives no line to the status line, the tiled one
    // still does.
    let top = pane_status::PANE_STATUS_TOP;
    assert_eq!(places(&l, &[0, 1], top), "%0:0,1,80x23 %1:4,2,40x6");
    fills(&l, root).unwrap();
}

#[test]
fn a_floating_pane_takes_no_space_from_the_tiled_panes() {
    let mut l = one(80, 24);
    float(&mut l, 0, 1, (4, 2, 40, 6));
    // The split goes between the tiled pane and the floating one, and
    // shares the space as if the floating one were not there.
    split(&mut l, 0, 2, TB, -1, false).unwrap();
    assert_eq!(places(&l, &[0, 2, 1], OFF), "%0:0,0,80x12 %2:0,13,80x11 %1:4,2,40x6");
    let _ = l.resize(100, 30, OFF, &[(p(1), 1), (p(0), 1), (p(2), 1)]);
    assert_eq!(places(&l, &[0, 2, 1], OFF), "%0:0,0,100x15 %2:0,16,100x14 %1:4,2,40x6");
    // %2 is the last tiled cell, so its border is the one before it.
    let _ = l.resize_pane_to(p(2), TB, 5, OFF);
    assert_eq!(places(&l, &[0, 2, 1], OFF), "%0:0,0,100x24 %2:0,25,100x5 %1:4,2,40x6");
    // The bottom tiled pane is at the bottom though a floating cell is
    // after it.
    let bottom = pane_status::PANE_STATUS_BOTTOM;
    assert_eq!(places(&l, &[0, 2, 1], bottom), "%0:0,0,100x24 %2:0,25,100x4 %1:4,2,40x6");
    l.check().unwrap();
    fills(&l, l.root().unwrap()).unwrap();
}

#[test]
fn spreading_out_skips_floating_panes() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, 10, false).unwrap();
    float(&mut l, 0, 2, (4, 2, 20, 5));
    assert_eq!(l.spread_out(p(1), OFF), vec![LayoutEvent::FixPanes { skip: None }]);
    assert_eq!(places(&l, &[0, 1, 2], OFF), "%0:0,0,40x24 %1:41,0,39x24 %2:4,2,20x5");
    fills(&l, l.root().unwrap()).unwrap();
}

#[test]
fn closing_a_floating_pane_leaves_the_tiled_panes_alone() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, -1, false).unwrap();
    float(&mut l, 1, 2, (4, 2, 20, 5));
    let _ = l.close_pane(p(2), OFF);
    assert_eq!(places(&l, &[0, 1], OFF), "%0:0,0,40x24 %1:41,0,39x24");
    let root = l.root().unwrap();
    assert_eq!(l.cell(root).unwrap().cells.len(), 2);
    l.check().unwrap();

    // With only a root pane the node made for the floating pane goes.
    let mut l = one(80, 24);
    float(&mut l, 0, 1, (4, 2, 20, 5));
    let _ = l.close_pane(p(1), OFF);
    assert_eq!(l.root(), l.pane_cell(p(0)));
    assert_eq!(places(&l, &[0], OFF), "%0:0,0,80x24");
    l.check().unwrap();
}

#[test]
fn the_last_tiled_pane_closed_leaves_a_floating_root_which_is_kept_inside() {
    let mut l = one(80, 24);
    float(&mut l, 0, 1, (30, 2, 40, 6));
    let _ = l.close_pane(p(0), OFF);
    let root = l.root().unwrap();
    assert_eq!(Some(root), l.pane_cell(p(1)));
    assert!(l.cell(root).unwrap().floating);
    // The floating root keeps its place.
    assert_eq!(places(&l, &[1], OFF), "%1:30,2,40x6");
    // A smaller window shrinks it to fit inside its border and moves it
    // in.
    let _ = l.resize(20, 10, OFF, &[(p(1), 1)]);
    assert_eq!(places(&l, &[1], OFF), "%1:1,2,18x6");
    // Without a border it may touch the edges.
    let _ = l.resize(20, 5, OFF, &[(p(1), 0)]);
    assert_eq!(places(&l, &[1], OFF), "%1:1,0,18x5");
    l.check().unwrap();
}

#[test]
fn a_floating_pane_outside_a_smaller_window_is_moved_in() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, -1, false).unwrap();
    float(&mut l, 1, 2, (50, 15, 20, 5));
    // One over the left edge stays, as in 3.8. One wholly off it is
    // moved to the right edge: 3.8's sum of its offset and size is
    // unsigned and wraps.
    float(&mut l, 1, 3, (-5, 2, 10, 5));
    float(&mut l, 1, 4, (-50, 2, 10, 5));
    let pads = [(p(4), 1), (p(3), 1), (p(2), 1), (p(0), 1), (p(1), 1)];
    let _ = l.resize(60, 18, OFF, &pads);
    assert_eq!(
        places(&l, &[0, 1, 2, 3, 4], OFF),
        "%0:0,0,30x18 %1:31,0,29x18 %2:39,12,20x5 %3:-5,2,10x5 %4:49,2,10x5"
    );
    l.check().unwrap();
}

#[test]
fn a_tile_removed_gives_its_space_away_and_takes_half_when_put_back() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, -1, false).unwrap();
    let lc = l.pane_cell(p(1)).unwrap();
    // As break-pane -f: out of the tiled layout, then floating.
    assert!(l.remove_tile(lc, OFF));
    l.set_floating(lc, true);
    l.fix_offsets();
    assert_eq!(places(&l, &[0], OFF), "%0:0,0,80x24");
    assert!(!l.remove_tile(lc, OFF));
    // As join-pane: back into the tiled layout, then not floating.
    assert!(l.insert_tile(lc, 80, 24, OFF));
    l.set_floating(lc, false);
    l.fix_offsets();
    assert_eq!(places(&l, &[0, 1], OFF), "%0:0,0,39x24 %1:40,0,40x24");
    assert!(!l.insert_tile(lc, 80, 24, OFF));
    l.check().unwrap();
    fills(&l, l.root().unwrap()).unwrap();
}

#[test]
fn a_floating_pane_resizes_alone() {
    let mut l = one(80, 24);
    float(&mut l, 0, 1, (4, 2, 20, 5));
    assert_eq!(l.resize_floating_pane(p(1), LR, 3, true), Ok(true));
    assert_eq!(places(&l, &[1], OFF), "%1:1,2,23x5");
    assert_eq!(l.resize_floating_pane(p(1), TB, -4, false), Ok(true));
    assert_eq!(places(&l, &[1], OFF), "%1:1,2,23x1");
    assert!(l.resize_floating_pane(p(1), TB, -1, false).is_err());
    assert_eq!(l.resize_floating_pane(p(1), TB, 0, false), Ok(false));
    // A size counts the border unless the pane has none.
    assert_eq!(l.resize_floating_pane_to(p(1), TB, 10, false), Ok(true));
    assert_eq!(places(&l, &[1], OFF), "%1:1,2,23x8");
    assert_eq!(l.resize_floating_pane_to(p(1), TB, 8, true), Ok(false));
    assert!(l.resize_floating_pane_to(p(1), LR, 0, true).is_err());
    assert_eq!(l.resize_floating_pane(p(0), LR, 1, false), Err("pane is not floating".to_string()));
    assert_eq!(places(&l, &[0], OFF), "%0:0,0,80x24");
}

/// Random splits, floating panes, closes and resizes keep the layout
/// whole and the tiled cells filling it, with the floating cells out of
/// the way. Presets, layout strings and zoom do not know floating panes
/// yet, so they are not among the operations.
#[test]
fn random_operations_with_floating_panes_keep_the_layout_whole() {
    let seeds: u64 = std::env::var("LAYOUT_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(300);
    for seed in 1..=seeds {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let (mut sx, mut sy) = (80u32, 24u32);
        let mut l = one(sx, sy);
        let mut panes = vec![p(0)];
        let mut next = 1;
        for step in 0..60 {
            let status = match rng.below(3) {
                0 => pane_status::PANE_STATUS_TOP,
                1 => pane_status::PANE_STATUS_BOTTOM,
                _ => OFF,
            };
            let pane = panes[rng.below(panes.len() as u64) as usize];
            let floating = l.cell(l.pane_cell(pane).unwrap()).unwrap().floating;
            let type_ = if rng.below(2) == 0 { LR } else { TB };
            let what = rng.below(8);
            let pads: Vec<_> = panes.iter().map(|&q| (q, rng.below(2) as u32)).collect();
            let before = l.root().map(|root| l.describe(root));
            let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match what {
                0 if !floating => {
                    let size = if rng.below(2) == 0 { -1 } else { rng.below(40) as i32 };
                    if let Some(lc) = l.split_pane(pane, type_, size, rng.below(2) == 0, false, status) {
                        let _ = l.assign_pane(lc, p(next), false);
                        panes.push(p(next));
                        next += 1;
                    }
                }
                1 => {
                    let g = Geometry {
                        sx: 1 + rng.below(40) as u32,
                        sy: 1 + rng.below(20) as u32,
                        xoff: rng.below(100) as i32 - 10,
                        yoff: rng.below(40) as i32 - 5,
                    };
                    let lc = l.floating_pane(Some(pane), g);
                    let _ = l.assign_pane(lc, p(next), false);
                    panes.push(p(next));
                    next += 1;
                }
                2 if panes.len() > 1 => {
                    let _ = l.close_pane(pane, status);
                    panes.retain(|&q| q != pane);
                }
                3 => {
                    sx = 1 + rng.below(120) as u32;
                    sy = 1 + rng.below(50) as u32;
                    let _ = l.resize(sx, sy, status, &pads);
                }
                4 if !floating => {
                    let change = rng.below(30) as i32 - 15;
                    let _ = l.resize_pane(pane, type_, change, rng.below(2) == 0, status);
                }
                5 if !floating => {
                    let _ = l.resize_pane_to(pane, type_, rng.below(60) as u32, status);
                }
                6 if !floating => {
                    let _ = l.spread_out(pane, status);
                }
                7 if floating => {
                    let change = rng.below(10) as i32 - 5;
                    let _ = l.resize_floating_pane(pane, type_, change, rng.below(2) == 0);
                }
                _ => (),
            }));
            if ran.is_err() {
                panic!("seed {seed} step {step} op {what} on {before:#?} in {sx}x{sy}");
            }
            let at = || format!("seed {seed} step {step} op {what}");
            l.check().unwrap_or_else(|e| panic!("{}: {e}", at()));
            for &q in &panes {
                assert!(l.pane_cell(q).is_some(), "{}: %{} has no cell", at(), q.0);
            }
            if what == 3 {
                // After a resize no floating pane with its border goes
                // past the right or bottom of the window, unless it
                // cannot fit. 3.8 leaves one over the left or top edge,
                // but moves one wholly off the window there (its sums
                // are unsigned and wrap).
                for &(q, pad) in &pads {
                    let c = l.cell(l.pane_cell(q).unwrap()).unwrap();
                    if c.floating && c.sx + 2 * pad <= sx && c.sy + 2 * pad <= sy {
                        let right = i64::from(c.xoff) + i64::from(c.sx + pad);
                        let bottom = i64::from(c.yoff) + i64::from(c.sy + pad);
                        assert!((0..=i64::from(sx)).contains(&right), "{}: %{} {c:?}", at(), q.0);
                        assert!((0..=i64::from(sy)).contains(&bottom), "{}: %{} {c:?}", at(), q.0);
                    }
                }
            }
            if let Err(e) = fills(&l, l.root().unwrap()) {
                assert!(matches!(what, 6), "{}: {e}: {:#?} in {sx}x{sy}", at(), l.describe(l.root().unwrap()));
                break;
            }
        }
    }
}

#[test]
fn presets_keep_floating_panes_where_they_float() {
    for (i, name) in LAYOUT_SETS.iter().enumerate() {
        let mut l = one(80, 24);
        split(&mut l, 0, 1, LR, -1, false).unwrap();
        split(&mut l, 1, 2, TB, -1, false).unwrap();
        let g = Geometry { sx: 20, sy: 6, xoff: 10, yoff: 4 };
        let fg = Geometry { sx: 30, sy: 8, xoff: 2, yoff: 2 };
        let lc = l.floating_pane(Some(p(1)), g);
        let _ = l.assign_pane(lc, p(3), false);
        l.set_fg(lc, fg);
        let panes = [p(0), p(3), p(1), p(2)];
        let _ = l.set_select(i, &input(&panes, 80, 24));
        l.check().unwrap_or_else(|e| panic!("{name}: {e}"));
        let c = l.cell(l.pane_cell(p(3)).unwrap()).unwrap();
        assert!(c.floating, "{name}");
        assert_eq!(Geometry { sx: c.sx, sy: c.sy, xoff: c.xoff, yoff: c.yoff }, g, "{name}");
        assert_eq!(c.fg, fg, "{name}");
        // The three tiled panes fill the window.
        let tiled: u32 = [0, 1, 2].iter().map(|&n| {
            let c = l.cell(l.pane_cell(p(n)).unwrap()).unwrap();
            assert!(!c.floating, "{name}");
            c.sx * c.sy
        }).sum();
        assert!(tiled > 80 * 24 / 2, "{name}: {tiled}");
    }
}

/// What a JSON layout says of panes 0 to 2: pane 1 is active, pane 0 was
/// active before, pane 2 floats on top.
fn facts(_: LayoutCellId, pane: PaneId) -> Option<super::custom::PaneFacts> {
    Some(super::custom::PaneFacts {
        active: pane == p(1),
        last: (pane == p(0)).then_some(0),
        index: pane.0,
        z: 0,
    })
}

#[test]
fn a_json_dump_parses_back_with_the_panes_in_order() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, -1, false).unwrap();
    float(&mut l, 0, 2, (4, 2, 20, 5));
    let dump = l.dump_json(l.root().unwrap(), &facts).unwrap();
    assert_eq!(
        dump,
        concat!(
            r#"{"V":2,"L":{"t":"h","w":80,"h":24,"x":0,"y":0,"c":["#,
            r#"{"t":"p","w":40,"h":24,"x":0,"y":0,"l":0,"i":0,"I":"%0"},"#,
            r#"{"t":"p","w":20,"h":5,"x":4,"y":2,"i":2,"z":0,"I":"%2"},"#,
            r#"{"t":"p","w":39,"h":24,"x":41,"y":0,"a":true,"i":1,"I":"%1"}]}}"#
        )
    );

    // Another window's panes go to the cells by index, floating ones too.
    let mut m = one(80, 24);
    split(&mut m, 0, 1, TB, -1, false).unwrap();
    split(&mut m, 1, 2, TB, -1, false).unwrap();
    let parsed = m.parse(dump.as_bytes(), 0, &tiled(&[p(0), p(1), p(2)]), OFF).unwrap();
    let order = parsed.order.expect("a JSON layout's order");
    assert_eq!(order.active, Some(p(1)));
    assert_eq!(order.floating, [p(2)]);
    assert_eq!(order.last, [p(0)]);
    assert_eq!(m.dump_json(m.root().unwrap(), &facts).unwrap(), dump);
    m.check().unwrap();
}

#[test]
fn the_old_format_leaves_floating_panes_out() {
    let mut l = one(80, 24);
    float(&mut l, 0, 1, (4, 2, 20, 5));
    assert_eq!(l.dump(l.root().unwrap()), with_csum("80x24,0,0,0"));
    split(&mut l, 0, 2, LR, -1, false).unwrap();
    assert_eq!(l.dump(l.root().unwrap()), with_csum("80x24,0,0{40x24,0,0,0,39x24,41,0,2}"));
}

#[test]
fn json_layouts_are_checked_before_they_are_taken() {
    let mut l = one(80, 24);
    split(&mut l, 0, 1, LR, -1, false).unwrap();
    let before = l.dump(l.root().unwrap());
    let panes = tiled(&[p(0), p(1)]);
    let pane = |i: u32, extra: &str| format!(r#"{{"t":"p","w":40,"h":24,"x":0,"y":0,"i":{i}{extra}}}"#);
    let node = |a: String, b: String| format!(r#"{{"V":2,"L":{{"t":"h","w":80,"h":24,"x":0,"y":0,"c":[{a},{b}]}}}}"#);
    let cases = [
        (r#"{"V":2"#.to_string(), "tokenization error: 2"),
        (r#"{"L":{}}"#.to_string(), r#"key "V" not found"#),
        (node(pane(0, ",\"a\":true"), pane(1, ",\"a\":true")), "more than one active pane"),
        (node(pane(0, ""), pane(0, "")), "duplicate pane index"),
        (node(pane(0, ",\"z\":1"), pane(1, ",\"z\":1")), "duplicate pane z-index"),
        (node(pane(0, ",\"l\":0"), pane(1, ",\"l\":0")), "duplicate last pane index"),
        (node(pane(0, ""), pane(1, "").replace("\"h\":24", "\"h\":23")), "size mismatch after applying layout"),
    ];
    for (layout, error) in cases {
        assert_eq!(l.parse(layout.as_bytes(), 0, &panes, OFF), Err(error.to_string()), "{layout}");
        assert_eq!(l.dump(l.root().unwrap()), before);
        l.check().unwrap();
    }
}
