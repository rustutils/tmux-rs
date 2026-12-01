use super::*;

fn pane(id: u32, xoff: i32, yoff: i32, sx: u32, sy: u32) -> ScenePane {
    ScenePane {
        rect: PaneRect {
            xoff,
            yoff,
            ..PaneRect::tiled(id, 0, 0, sx, sy)
        },
        lines: pane_lines::PANE_LINES_SINGLE,
        status: pane_status::PANE_STATUS_OFF,
        scrollbar_overlay: false,
    }
}

fn floating(id: u32, xoff: i32, yoff: i32, sx: u32, sy: u32) -> ScenePane {
    let mut p = pane(id, xoff, yoff, sx, sy);
    p.rect.floating = true;
    p
}

/// A window of `wsx` by `wsy` seen whole by a client of the same size.
fn input(wsx: u32, wsy: u32, panes: Vec<ScenePane>) -> SceneInput {
    SceneInput {
        wsx,
        wsy,
        ox: 0,
        oy: 0,
        sx: wsx,
        sy: wsy,
        indicators: pane_border_indicator::PANE_BORDER_OFF,
        scrollbars_left: false,
        panes,
        two_panes: None,
        menu: None,
    }
}

/// The scene as text: a pane's cells are its number, borders are line
/// drawing characters (`*` where an arrow goes), `s` a status line, `.`
/// outside the window, a space empty, `#` a scrollbar and `m` the menu.
fn picture(scene: &Scene) -> Vec<String> {
    scene
        .lines()
        .iter()
        .map(|line| {
            let mut row = vec!['?'; scene.sx as usize];
            for kind in SpanType::ALL {
                for span in line.spans(kind) {
                    let ch = match span.data {
                        SpanData::Pane { pane, .. } => char::from_digit(pane % 10, 10).unwrap(),
                        SpanData::Outside => '.',
                        SpanData::Empty => ' ',
                        SpanData::Status { .. } => 's',
                        SpanData::Border(b) if b.arrow => '*',
                        SpanData::Border(b) => match b.cell_type {
                            cell_type::CELL_TOPBOTTOM => '│',
                            cell_type::CELL_LEFTRIGHT => '─',
                            cell_type::CELL_TOPLEFT => '┌',
                            cell_type::CELL_TOPRIGHT => '┐',
                            cell_type::CELL_BOTTOMLEFT => '└',
                            cell_type::CELL_BOTTOMRIGHT => '┘',
                            cell_type::CELL_TOPJOIN => '┬',
                            cell_type::CELL_BOTTOMJOIN => '┴',
                            cell_type::CELL_LEFTJOIN => '├',
                            cell_type::CELL_RIGHTJOIN => '┤',
                            cell_type::CELL_JOIN => '┼',
                            _ => '?',
                        },
                        SpanData::Scrollbar { .. } => '#',
                        SpanData::Menu { .. } => 'm',
                    };
                    for x in span.x..span.x + span.width {
                        assert_eq!(row[x as usize], '?', "cell {x} is in two spans");
                        row[x as usize] = ch;
                    }
                }
            }
            row.into_iter().collect()
        })
        .collect()
}

/// The border data of the cell at `x`, `y`.
fn border(scene: &Scene, x: u32, y: usize) -> Border {
    scene.lines()[y]
        .spans(SpanType::Border)
        .iter()
        .find(|s| x >= s.x && x < s.x + s.width)
        .map(|s| match s.data {
            SpanData::Border(b) => b,
            _ => unreachable!(),
        })
        .expect("a border cell")
}

/// Three panes in a window of 12 by 6: pane 0 on the left, panes 1 and
/// 2 above each other on the right.
fn three() -> Vec<ScenePane> {
    vec![pane(0, 0, 0, 6, 6), pane(1, 7, 0, 5, 2), pane(2, 7, 3, 5, 3)]
}

#[test]
fn one_pane_fills_its_window() {
    let scene = Scene::build(&input(8, 3, vec![pane(0, 0, 0, 8, 3)]));
    assert_eq!(picture(&scene), ["00000000", "00000000", "00000000"]);
    // One span a line, which starts at the pane's first column.
    let spans = scene.lines()[1].spans(SpanType::Pane);
    assert_eq!(
        spans,
        [Span {
            x: 0,
            width: 8,
            data: SpanData::Pane { pane: 0, px: 0, py: 1 }
        }]
    );
    assert!(SpanType::ALL[1..].iter().all(|&k| scene.lines()[1].spans(k).is_empty()));
}

#[test]
fn a_window_smaller_than_the_client_has_a_border_and_the_outside() {
    let mut i = input(4, 2, vec![pane(0, 0, 0, 4, 2)]);
    i.sx = 7;
    i.sy = 4;
    let scene = Scene::build(&i);
    assert_eq!(picture(&scene), ["0000│..", "0000│..", "────┘..", "......."]);
    // The border belongs to the pane: it is left of the right border
    // and above the bottom one.
    assert_eq!(border(&scene, 4, 0).left, Some(0));
    assert_eq!(border(&scene, 1, 2).top, Some(0));
    // The outside right of the border is one span.
    assert_eq!(
        scene.lines()[0].spans(SpanType::Outside),
        [Span {
            x: 5,
            width: 2,
            data: SpanData::Outside
        }]
    );
}

#[test]
fn panes_share_border_cells() {
    let scene = Scene::build(&input(12, 6, three()));
    assert_eq!(
        picture(&scene),
        ["000000│11111", "000000│11111", "000000├─────", "000000│22222", "000000│22222", "000000│22222"]
    );
    // The cell between pane 0 and pane 1 knows both.
    let b = border(&scene, 6, 0);
    assert_eq!((b.left, b.right), (Some(0), Some(1)));
    assert_eq!(b.mask, BORDER_U | BORDER_D);
    // The junction is touched by all three.
    let b = border(&scene, 6, 2);
    assert!(b.has_pane(0) && b.has_pane(1) && b.has_pane(2));
    assert_eq!(b.mask, BORDER_U | BORDER_D | BORDER_R);
    // The line between panes 1 and 2: pane 1 above, pane 2 below.
    let b = border(&scene, 9, 2);
    assert_eq!((b.top, b.bottom, b.left, b.right), (Some(1), Some(2), None, None));
    // Equal border cells are one span.
    assert_eq!(scene.lines()[2].spans(SpanType::Border).len(), 2);
    assert_eq!(scene.lines()[2].spans(SpanType::Border)[1].width, 5);
}

#[test]
fn four_panes_meet_in_a_cross() {
    let panes = vec![
        pane(0, 0, 0, 3, 2),
        pane(1, 4, 0, 3, 2),
        pane(2, 0, 3, 3, 2),
        pane(3, 4, 3, 3, 2),
    ];
    let scene = Scene::build(&input(7, 5, panes));
    assert_eq!(picture(&scene), ["000│111", "000│111", "───┼───", "222│333", "222│333"]);
}

#[test]
fn each_side_keeps_the_line_style_of_its_pane() {
    let mut panes = three();
    panes[1].lines = pane_lines::PANE_LINES_DOUBLE;
    panes[2].lines = pane_lines::PANE_LINES_HEAVY;
    let scene = Scene::build(&input(12, 6, panes));
    let b = border(&scene, 9, 2);
    assert!(b.top_lines == pane_lines::PANE_LINES_DOUBLE && b.bottom_lines == pane_lines::PANE_LINES_HEAVY);
    let b = border(&scene, 6, 0);
    assert!(b.left_lines == pane_lines::PANE_LINES_SINGLE && b.right_lines == pane_lines::PANE_LINES_DOUBLE);
}

#[test]
fn a_status_line_takes_the_border_above_its_pane() {
    // With status lines at the top every pane has a row above it.
    let mut panes = vec![pane(0, 0, 1, 6, 5), pane(1, 7, 1, 5, 1), pane(2, 7, 3, 5, 3)];
    for p in &mut panes {
        p.status = pane_status::PANE_STATUS_TOP;
    }
    let scene = Scene::build(&input(12, 6, panes));
    assert_eq!(
        picture(&scene),
        ["──ssss┬──sss", "000000│11111", "000000├──sss", "000000│22222", "000000│22222", "000000│22222"]
    );
    // The status line starts two columns into the pane and its spans
    // know where in it they are.
    assert_eq!(
        scene.lines()[0].spans(SpanType::Status),
        [
            Span {
                x: 2,
                width: 4,
                data: SpanData::Status {
                    pane: 0,
                    offset: 0,
                    cell_type: cell_type::CELL_LEFTRIGHT
                }
            },
            Span {
                x: 9,
                width: 3,
                data: SpanData::Status {
                    pane: 1,
                    offset: 0,
                    cell_type: cell_type::CELL_LEFTRIGHT
                }
            },
        ]
    );
    assert_eq!(scene.status_width(0, 0), 4);
    assert_eq!(scene.status_width(0, 1), 3);
    assert_eq!(scene.status_width(2, 2), 3);
    assert_eq!(scene.status_width(0, 2), 0);
    assert!(scene.status_cell_type(0, 0, 1) == cell_type::CELL_LEFTRIGHT);
    assert!(scene.status_cell_type(0, 0, 40) == cell_type::CELL_LEFTRIGHT);
}

#[test]
fn a_status_line_at_the_bottom_is_below_its_pane() {
    let mut panes = vec![pane(0, 0, 0, 6, 5), pane(1, 7, 0, 5, 2), pane(2, 7, 3, 5, 2)];
    for p in &mut panes {
        p.status = pane_status::PANE_STATUS_BOTTOM;
    }
    let scene = Scene::build(&input(12, 6, panes));
    assert_eq!(
        picture(&scene),
        ["000000│11111", "000000│11111", "000000├──sss", "000000│22222", "000000│22222", "──ssss┴──sss"]
    );
    assert_eq!(scene.status_width(5, 2), 3);
}

#[test]
fn a_status_line_keeps_the_border_character_under_it() {
    // Pane 2 is below panes 0 and 1, so its status line runs under the
    // junction of their border.
    let mut panes = vec![pane(0, 0, 1, 4, 2), pane(1, 5, 1, 4, 2), pane(2, 0, 4, 9, 2)];
    for p in &mut panes {
        p.status = pane_status::PANE_STATUS_TOP;
    }
    let scene = Scene::build(&input(9, 6, panes));
    assert_eq!(
        picture(&scene),
        ["──ss┬──ss", "0000│1111", "0000│1111", "──sssssss", "222222222", "222222222"]
    );
    // Offset 2 of pane 2's line is where the border above ends.
    assert!(scene.status_cell_type(3, 2, 2) == cell_type::CELL_BOTTOMJOIN);
    assert!(scene.status_cell_type(3, 2, 3) == cell_type::CELL_LEFTRIGHT);
    // The spans are cut where the character changes.
    assert_eq!(scene.lines()[3].spans(SpanType::Status).len(), 3);
    assert_eq!(scene.status_width(3, 2), 7);
}

#[test]
fn arrows_go_on_the_borders_next_to_a_pane() {
    let mut i = input(12, 6, three());
    i.indicators = pane_border_indicator::PANE_BORDER_ARROWS;
    let scene = Scene::build(&i);
    assert_eq!(
        picture(&scene),
        ["000000│11111", "000000*11111", "000000├─*───", "000000│22222", "000000*22222", "000000│22222"]
    );
    // An arrow is a span of one cell: the junction, one cell of line,
    // the arrow, the rest of the line.
    assert_eq!(scene.lines()[2].spans(SpanType::Border).len(), 4);

    let scene = Scene::build(&input(12, 6, three()));
    assert!(!border(&scene, 6, 1).arrow);
}

#[test]
fn two_panes_give_half_of_their_border_to_each() {
    let panes = || vec![pane(0, 0, 0, 5, 6), pane(1, 6, 0, 5, 6)];
    let mut i = input(11, 6, panes());
    i.indicators = pane_border_indicator::PANE_BORDER_COLOUR;
    i.two_panes = Some(layout_type::LAYOUT_LEFTRIGHT);
    let scene = Scene::build(&i);
    // Rows up to half the window's height take the left pane's style.
    assert_eq!(border(&scene, 5, 0).style, Some(0));
    assert_eq!(border(&scene, 5, 3).style, Some(0));
    assert_eq!(border(&scene, 5, 4).style, Some(1));
    // One above the other, the two halves are on one line.
    let mut i = input(11, 5, vec![pane(0, 0, 0, 11, 2), pane(1, 0, 3, 11, 2)]);
    i.indicators = pane_border_indicator::PANE_BORDER_BOTH;
    i.two_panes = Some(layout_type::LAYOUT_TOPBOTTOM);
    let scene = Scene::build(&i);
    assert_eq!(border(&scene, 5, 2).style, Some(0));
    assert_eq!(border(&scene, 6, 2).style, Some(1));
    let widths: Vec<u32> = scene.lines()[2].spans(SpanType::Border).iter().map(|s| s.width).collect();
    // Column 1 is where the arrows of both panes go.
    assert_eq!(widths, [1, 1, 4, 5]);

    // Without colour indicators, or with more panes, the scene decides
    // nothing.
    let mut i = input(11, 6, panes());
    i.two_panes = Some(layout_type::LAYOUT_LEFTRIGHT);
    assert_eq!(border(&Scene::build(&i), 5, 0).style, None);
    let mut i = input(11, 6, panes());
    i.indicators = pane_border_indicator::PANE_BORDER_COLOUR;
    assert_eq!(border(&Scene::build(&i), 5, 0).style, None);
}

#[test]
fn a_view_into_a_larger_window_shows_its_part() {
    let mut i = input(12, 6, three());
    i.ox = 4;
    i.oy = 1;
    i.sx = 6;
    i.sy = 3;
    let scene = Scene::build(&i);
    assert_eq!(picture(&scene), ["00│111", "00├───", "00│222"]);
    // Positions are the pane's own, not the view's.
    assert_eq!(
        scene.lines()[0].spans(SpanType::Pane),
        [
            Span {
                x: 0,
                width: 2,
                data: SpanData::Pane { pane: 0, px: 4, py: 1 }
            },
            Span {
                x: 3,
                width: 3,
                data: SpanData::Pane { pane: 1, px: 0, py: 1 }
            },
        ]
    );
    assert!(scene.fits(4, 1, 6, 3));
    assert!(!scene.fits(4, 0, 6, 3));
    assert_eq!(scene.line_of(1), Some(0));
    assert_eq!(scene.line_of(0), None);
    assert_eq!(scene.line_of(4), None);
}

#[test]
fn a_zoomed_window_shows_only_its_pane() {
    let mut zoomed = pane(1, 0, 0, 12, 6);
    zoomed.rect.visible = true;
    let mut panes = three();
    for p in &mut panes {
        p.rect.visible = false;
    }
    panes[1] = zoomed;
    let scene = Scene::build(&input(12, 6, panes));
    assert!(picture(&scene).iter().all(|row| row == "111111111111"));
}

#[test]
fn a_floating_pane_covers_what_is_below_it() {
    let mut panes = three();
    panes.push(floating(3, 4, 1, 4, 2));
    let scene = Scene::build(&input(12, 6, panes));
    assert_eq!(
        picture(&scene),
        ["000┌────┐111", "000│3333│111", "000│3333│───", "000└────┘222", "000000│22222", "000000│22222"]
    );
    // Its border is its own: the tiled panes it covers are gone from it.
    let b = border(&scene, 6, 0);
    assert_eq!((b.bottom, b.left, b.right), (Some(3), None, None));
    let b = border(&scene, 3, 1);
    assert_eq!((b.left, b.right), (None, Some(3)));
}

#[test]
fn a_floating_pane_is_cut_at_the_edge_of_the_window() {
    // It starts left of and above the window and ends past its right
    // edge.
    let scene = Scene::build(&input(8, 4, vec![pane(0, 0, 0, 8, 4), floating(1, -2, -1, 4, 3)]));
    assert_eq!(picture(&scene), ["11│00000", "11│00000", "──┘00000", "00000000"]);
    let scene = Scene::build(&input(8, 4, vec![pane(0, 0, 0, 8, 4), floating(1, 6, 2, 4, 3)]));
    assert_eq!(picture(&scene), ["00000000", "00000┌──", "00000│11", "00000│11"]);
    // A floating pane without a border covers only itself.
    let mut bare = floating(1, 2, 1, 3, 2);
    bare.rect.no_border = true;
    let scene = Scene::build(&input(8, 4, vec![pane(0, 0, 0, 8, 4), bare]));
    assert_eq!(picture(&scene), ["00000000", "00111000", "00111000", "00000000"]);
}

#[test]
fn floating_panes_stack_in_the_order_given() {
    let scene = Scene::build(&input(
        10,
        5,
        vec![pane(0, 0, 0, 10, 5), floating(1, 1, 1, 4, 2), floating(2, 3, 2, 4, 2)],
    ));
    assert_eq!(
        picture(&scene),
        ["┌────┐0000", "│1┌────┐00", "│1│2222│00", "└─│2222│00", "00└────┘00"]
    );
}

#[test]
fn space_no_pane_uses_is_empty() {
    // One pane that does not fill its window.
    let scene = Scene::build(&input(8, 4, vec![pane(0, 0, 0, 3, 2)]));
    assert_eq!(picture(&scene), ["000│    ", "000│    ", "───┘    ", "        "]);
    assert_eq!(scene.lines()[3].spans(SpanType::Empty)[0].width, 8);
}

#[test]
fn a_scrollbar_is_beside_its_pane_or_over_it() {
    let mut p = pane(0, 0, 0, 5, 2);
    p.rect.scrollbar = 2;
    let mut i = input(7, 2, vec![p]);
    assert_eq!(picture(&Scene::build(&i)), ["00000##", "00000##"]);
    assert_eq!(
        Scene::build(&i).lines()[1].spans(SpanType::Scrollbar)[0].data,
        SpanData::Scrollbar {
            pane: 0,
            y: 1,
            height: 2,
            left: false,
            overlay: false
        }
    );

    // On the left the pane starts after it.
    let mut p = pane(0, 2, 0, 5, 2);
    p.rect.scrollbar = 2;
    i = input(7, 2, vec![p]);
    i.scrollbars_left = true;
    assert_eq!(picture(&Scene::build(&i)), ["##00000", "##00000"]);

    // Over the pane it takes its last columns.
    let mut p = pane(0, 0, 0, 7, 2);
    p.rect.scrollbar = 1;
    p.scrollbar_overlay = true;
    assert_eq!(picture(&Scene::build(&input(7, 2, vec![p]))), ["000000#", "000000#"]);
}

#[test]
fn a_menu_is_above_the_panes() {
    let mut i = input(12, 6, three());
    i.menu = Some((5, 1, 4, 3));
    let scene = Scene::build(&i);
    assert_eq!(
        picture(&scene),
        ["000000│11111", "00000mmmm111", "00000mmmm───", "00000mmmm222", "000000│22222", "000000│22222"]
    );
    assert_eq!(
        scene.lines()[2].spans(SpanType::Menu),
        [Span {
            x: 5,
            width: 4,
            data: SpanData::Menu { px: 0, py: 1 }
        }]
    );
}

#[test]
fn every_cell_is_in_one_span() {
    // picture() fails when a cell is in two spans, and shows a question
    // mark for one in none.
    let mut i = input(12, 6, three());
    i.sx = 15;
    i.sy = 8;
    i.indicators = pane_border_indicator::PANE_BORDER_BOTH;
    let rows = picture(&Scene::build(&i));
    assert_eq!(rows.len(), 8);
    assert!(rows.iter().all(|r| r.chars().count() == 15 && !r.contains('?')));
}
