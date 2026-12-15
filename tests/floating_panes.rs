//! Floating panes against 3.8 (ENG-152): new-pane, split-window on a
//! floating pane, and what other commands do to floating panes.
//!
//! Each case is a configuration sourced into a fresh server of 3.8 and
//! of this build, in an 80 by 24 window. Then every pane is listed with
//! its place, size, whether it floats, its place in the stacking order
//! and its flags. Both must be the same, and so must any error.

use super::harness::{cargo_bin, reference_bin};
use super::not_utf8::outcome;

/// Panes start a program that waits, so none exits during a case.
const SETUP: &str = "set -g default-command 'sleep 1000'\n";

const PANES: &[&str] = &[
    "list-panes",
    "-a",
    "-F",
    "#{window_index}.#{pane_index} #{pane_id} #{pane_left},#{pane_top} #{pane_width}x#{pane_height} \
     floating=#{pane_floating_flag} z=#{pane_z} flags=#{pane_flags} active=#{pane_active} \
     at=#{pane_at_top}#{pane_at_bottom} modal=#{pane_modal_flag}",
];

const WINDOWS: &[&str] = &[
    "list-windows",
    "-a",
    "-F",
    "#{window_index} panes=#{window_panes} active=#{pane_id} zoomed=#{window_zoomed_flag} #{window_width}x#{window_height} \
     modal=#{window_modal_pane} flags=#{window_flags}",
];

/// Runs `steps` after SETUP on 3.8 and this build and wants the same
/// errors, panes and windows. Returns the panes as listed.
fn like_3_8(name: &str, steps: &str) -> String {
    let config = format!("{SETUP}{steps}");
    let text = |bin| {
        let out = outcome(bin, &format!("fp-{name}"), &config, &[PANES, WINDOWS]);
        let mut all = vec![format!(
            "sourced: {}{}",
            String::from_utf8_lossy(&out.sourced.0),
            String::from_utf8_lossy(&out.sourced.1)
        )];
        all.extend(
            out.asked
                .iter()
                .map(|a| String::from_utf8_lossy(a).into_owned()),
        );
        all
    };
    let want = text(reference_bin());
    let got = text(cargo_bin());
    assert_eq!(got, want, "{name}");
    got[1].clone()
}

#[test]
fn new_panes_cascade_like_3_8() {
    let panes = like_3_8("cascade", "new-pane\nnew-pane\nnew-pane -d\n");
    assert_eq!(panes.matches("floating=1").count(), 3, "{panes}");
}

#[test]
fn new_pane_sizes_and_places_like_3_8() {
    like_3_8(
        "geometry",
        "new-pane -x 30 -y 10 -X 5 -Y 3\nnew-pane -x 50% -y 25% -X 10% -Y 0\nnew-pane -x '#{e|+:20,1}' -X -5\n",
    );
}

#[test]
fn new_pane_errors_like_3_8() {
    like_3_8("too-small", "new-pane -x 1\n");
    like_3_8("too-big", "new-pane -X 1000\n");
    like_3_8("not-a-number", "new-pane -y abc\n");
    like_3_8("too-short", "new-pane -y 2\n");
}

#[test]
fn a_tiled_new_pane_like_3_8() {
    like_3_8("tiled", "new-pane -L\nnew-pane -Lh -l 10\n");
    // A floating pane is not split as tiled.
    like_3_8("tiled-on-floating", "new-pane\nnew-pane -L\n");
}

#[test]
fn split_window_on_a_floating_pane_like_3_8() {
    like_3_8(
        "split-below",
        "new-pane -x 20 -y 5 -X 10 -Y 3\nsplit-window\n",
    );
    like_3_8(
        "split-right",
        "new-pane -x 20 -y 5 -X 10 -Y 3\nsplit-window -h\n",
    );
    like_3_8(
        "split-left",
        "new-pane -x 20 -y 5 -X 10 -Y 3\nsplit-window -hb\n",
    );
    like_3_8(
        "split-full",
        "new-pane -x 20 -y 5 -X 10 -Y 3\nsplit-window -f\n",
    );
    like_3_8(
        "split-bottom",
        "new-pane -x 20 -y 5 -X 10 -Y 14\nsplit-window\n",
    );
}

#[test]
fn closing_panes_with_floating_ones_like_3_8() {
    like_3_8("kill-floating", "split-window -h\nnew-pane\nkill-pane\n");
    like_3_8("kill-tiled", "new-pane\nkill-pane -t 0\n");
    like_3_8(
        "kill-tiled-of-two",
        "split-window\nnew-pane\nkill-pane -t 1\n",
    );
}

#[test]
fn the_active_floating_pane_comes_to_the_top_like_3_8() {
    like_3_8("raise", "new-pane\nnew-pane\nselect-pane -t 1\n");
    like_3_8("raise-tiled", "new-pane\nnew-pane\nselect-pane -t 0\n");
}

#[test]
fn a_smaller_window_keeps_floating_panes_inside_like_3_8() {
    like_3_8(
        "resize",
        "set -g window-size manual\nnew-pane -x 30 -y 10 -X 40 -Y 10\nresize-window -x 50 -y 15\n",
    );
    like_3_8(
        "resize-tiled",
        "set -g window-size manual\nsplit-window -h\nnew-pane -X 60\nresize-window -x 40 -y 12\n",
    );
}

#[test]
fn moving_panes_with_floating_ones_like_3_8() {
    like_3_8("swap", "split-window\nnew-pane\nswap-pane -s 2 -t 0\n");
    like_3_8("rotate", "split-window\nnew-pane\nrotate-window\n");
    like_3_8("break", "split-window\nnew-pane\nbreak-pane -s 2\n");
}

#[test]
fn resizing_a_floating_pane_like_3_8() {
    let fp = "new-pane -x 20 -y 8 -X 10 -Y 5\n";
    like_3_8("resize-to", &format!("{fp}resize-pane -x 30 -y 50%\n"));
    like_3_8(
        "resize-edges",
        &format!("{fp}resize-pane -L 3\nresize-pane -U 2\nresize-pane -R -4\nresize-pane -D 1\n"),
    );
    like_3_8(
        "resize-arg",
        &format!("{fp}resize-pane -L 3\nresize-pane -R 5\n"),
    );
    like_3_8("resize-too-small", &format!("{fp}resize-pane -x 2\n"));
    like_3_8("resize-too-much", &format!("{fp}resize-pane -L -100\n"));
    like_3_8("resize-not-a-number", &format!("{fp}resize-pane -L abc\n"));
    like_3_8(
        "resize-off-the-window",
        &format!("{fp}resize-pane -L 30\nresize-pane -x 200\n"),
    );
    // A floating pane over a zoomed window keeps the zoom.
    like_3_8(
        "resize-zoomed",
        &format!("split-window\n{fp}select-pane -t 0\nresize-pane -Z\nresize-pane -t %2 -x 25\n"),
    );
    like_3_8(
        "resize-tiled-zoomed",
        &format!("split-window\n{fp}select-pane -t 0\nresize-pane -Z\nresize-pane -t 0 -y 5\n"),
    );
}

#[test]
fn zooming_with_floating_panes_like_3_8() {
    let fp = "new-pane -x 20 -y 8 -X 10 -Y 5\n";
    like_3_8(
        "zoom-tiled",
        &format!("split-window\n{fp}select-pane -t 0\nresize-pane -Z\n"),
    );
    like_3_8(
        "zoom-then-new",
        &format!("split-window\nresize-pane -Z\n{fp}"),
    );
    // A resize zooms the pane that was zoomed again, not the active
    // pane over the zoom.
    like_3_8(
        "zoom-over-resize",
        "set -g window-size manual\nsplit-window -h\nselect-pane -t 0\nresize-pane -Z\nnew-pane -A\n\
         resize-window -y 20\n",
    );
    like_3_8(
        "zoom-floating",
        &format!("split-window\n{fp}resize-pane -Z\n"),
    );
    like_3_8(
        "zoom-floating-back",
        &format!("split-window\n{fp}{fp}select-pane -t 2\nresize-pane -Z\nresize-pane -Z\n"),
    );
    like_3_8(
        "zoom-select-hidden",
        &format!("split-window\n{fp}select-pane -t 0\nresize-pane -Z\nselect-pane -t %2\n"),
    );
    like_3_8(
        "zoom-new-z",
        &format!("split-window\n{fp}select-pane -t 0\nresize-pane -Z\nnew-pane -Z\n"),
    );
    like_3_8("zoom-over", "split-window\nresize-pane -Z\nnew-pane -A\n");
    like_3_8(
        "zoom-over-unzoom",
        "split-window\nresize-pane -Z\nnew-pane -A\nresize-pane -Z\n",
    );
    like_3_8(
        "zoom-over-kill",
        "split-window\nresize-pane -Z\nnew-pane -A\nkill-pane\n",
    );
    like_3_8(
        "zoom-over-split",
        "split-window\nresize-pane -Z\nnew-pane -A\nsplit-window\n",
    );
    like_3_8(
        "zoom-over-tiled",
        "split-window\nresize-pane -Z\nnew-pane -A\nselect-pane -t 0\nsplit-window\n",
    );
    let over = "split-window\nresize-pane -Z\nnew-pane -A -x 20 -y 6 -X 30 -Y 4\n";
    like_3_8(
        "zoom-over-moved",
        &format!("{over}resize-pane -L 4\nresize-pane -Z\n"),
    );
    like_3_8(
        "zoom-over-zoom-it",
        &format!("{over}resize-pane -Z -t %2\n"),
    );
    like_3_8(
        "zoom-over-zoom-it-back",
        &format!("{over}resize-pane -Z -t %2\nresize-pane -Z\n"),
    );
    like_3_8(
        "zoom-over-select",
        &format!("{over}select-pane -t %1\nselect-pane -t %2\n"),
    );
    like_3_8(
        "zoom-over-select-hidden",
        &format!("{over}select-pane -t %0\n"),
    );
    like_3_8("zoom-over-kill-zoomed", &format!("{over}kill-pane -t %1\n"));
    like_3_8(
        "zoom-over-two",
        &format!("{over}new-pane -A\nkill-pane -t %2\n"),
    );
    like_3_8("zoom-over-plain", &format!("{over}new-pane\n"));
    like_3_8("zoom-over-detached", &format!("{over}new-pane -A -d\n"));
    like_3_8("zoom-over-tiled-new", &format!("{over}new-pane -L\n"));
    like_3_8(
        "zoom-over-split-z",
        &format!("{over}select-pane -t %1\nsplit-window -Z\n"),
    );
    like_3_8(
        "zoom-over-last",
        &format!("{over}select-pane -t %1\nselect-pane -l\nselect-pane -l\n"),
    );
    like_3_8(
        "zoom-over-unzoom-moved",
        &format!("{over}resize-pane -R 6\nresize-pane -D 2\nresize-pane -Z\n"),
    );
    like_3_8(
        "over-not-zoomed",
        "new-pane -A\nsplit-window\nresize-pane -Z\n",
    );
}

#[test]
fn floating_and_tiling_panes_like_3_8() {
    like_3_8("float", "split-window -h\nbreak-pane -W\n");
    like_3_8(
        "float-at",
        "split-window -h\nbreak-pane -W -x 30 -y 10 -X 5 -Y 3\n",
    );
    like_3_8("float-detached", "split-window -h\nbreak-pane -dW -s 0\n");
    like_3_8("float-only-pane", "break-pane -W\n");
    like_3_8("float-again", "new-pane\nbreak-pane -W\n");
    like_3_8(
        "float-zoomed",
        "split-window\nresize-pane -Z\nbreak-pane -W\n",
    );
    like_3_8("float-bad", "split-window\nbreak-pane -W -x 1\n");
    like_3_8("float-bad-place", "split-window\nbreak-pane -W -X 1000\n");
    like_3_8("tile", "split-window -h\nnew-pane\njoin-pane\n");
    like_3_8(
        "tile-detached",
        "split-window -h\nnew-pane\nselect-pane -t 0\njoin-pane -d -s %2 -t %2\n",
    );
    like_3_8("tile-tiled", "split-window\njoin-pane -s %1 -t %1\n");
    like_3_8(
        "float-and-tile",
        "split-window -h\nsplit-window\nbreak-pane -W\njoin-pane\n",
    );
    like_3_8(
        "float-tile-float",
        "split-window -h\nbreak-pane -W -x 30 -y 10 -X 5 -Y 3\njoin-pane\nbreak-pane -W\n",
    );
    like_3_8(
        "tile-zoomed",
        "split-window\nnew-pane\nselect-pane -t 0\nresize-pane -Z\njoin-pane -s %2 -t %2\n",
    );
    like_3_8(
        "join-floating-into",
        "split-window -h\nnew-pane\njoin-pane -s %2 -t %0\n",
    );
    like_3_8(
        "join-into-floating",
        "split-window -h\nnew-pane\njoin-pane -s %1 -t %2\n",
    );
    like_3_8(
        "float-only-tiled",
        "new-pane\nkill-pane -t %0\nnew-pane\nbreak-pane -W -s %1\n",
    );
}

#[test]
fn moving_floating_panes_like_3_8() {
    let fp = "new-pane -x 20 -y 8 -X 10 -Y 5\n";
    for place in [
        "top-left",
        "top-centre",
        "top-center",
        "top-right",
        "centre-left",
        "center",
        "centre-right",
        "bottom-left",
        "bottom-centre",
        "bottom-right",
        "top-left-centre",
        "top-right-center",
        "bottom-left-centre",
        "bottom-right-centre",
        "nowhere",
    ] {
        like_3_8(
            &format!("place-{place}"),
            &format!("{fp}move-pane -P {place}\n"),
        );
    }
    let three = format!("{fp}{fp}{fp}split-window -h -t %0\n");
    for place in [
        "front",
        "back",
        "forward",
        "backward",
        "forward-loop",
        "backward-loop",
    ] {
        for pane in ["%1", "%2", "%3"] {
            like_3_8(
                &format!("stack-{place}-{pane}"),
                &format!("{three}move-pane -t {pane} -P {place}\n"),
            );
        }
    }
    for z in ["0", "1", "2", "5", "-1", "x"] {
        like_3_8(
            &format!("z-{z}"),
            &format!("{three}move-pane -t %3 -z {z}\n"),
        );
    }
    like_3_8("move-to", &format!("{fp}move-pane -X 30 -Y 2\n"));
    like_3_8("move-percent", &format!("{fp}move-pane -X 50% -Y -10%\n"));
    like_3_8(
        "move-by",
        &format!("{fp}move-pane -U 2 -L 3\nmove-pane -D\nmove-pane -R -7\n"),
    );
    like_3_8("move-both", &format!("{fp}move-pane -X 30 -R 5\n"));
    like_3_8("move-far", &format!("{fp}move-pane -X -100\n"));
    like_3_8("move-bad", &format!("{fp}move-pane -U abc\n"));
    like_3_8("move-tiled", "split-window\nmove-pane -U 2\n");
    like_3_8(
        "move-zoomed",
        "split-window\nresize-pane -Z\nnew-pane -A\nmove-pane -X 3\n",
    );
    like_3_8("move-pane-p", "split-window\nmove-pane -p 30 -s %1 -t %0\n");
}

#[test]
fn swapping_and_marking_with_floating_panes_like_3_8() {
    let fp = "new-pane -x 20 -y 8 -X 10 -Y 5\n";
    like_3_8(
        "swap-down-floating",
        &format!("split-window\n{fp}swap-pane -D\n"),
    );
    like_3_8(
        "swap-up-floating",
        &format!("split-window\n{fp}swap-pane -U\n"),
    );
    like_3_8(
        "swap-down-past",
        &format!("split-window -h\n{fp}split-window -t %0\nswap-pane -D -t %0\n"),
    );
    like_3_8(
        "swap-up-past",
        &format!("split-window -h\n{fp}select-pane -t %0\nswap-pane -U\n"),
    );
    like_3_8(
        "swap-floating-tiled",
        &format!("split-window\n{fp}swap-pane -s %2 -t %0\n"),
    );
    like_3_8(
        "swap-zoomed",
        &format!("split-window\n{fp}select-pane -t %0\nresize-pane -Z\nswap-pane -Z -D -t %2\n"),
    );
    like_3_8("mark-floating", &format!("{fp}{fp}select-pane -m -t %1\n"));
}

#[test]
fn layout_presets_with_floating_panes_like_3_8() {
    let fp = "new-pane -x 20 -y 8 -X 10 -Y 5\n";
    let fp2 = "new-pane -x 16 -y 6 -X 40 -Y 12\n";
    for preset in [
        "even-horizontal",
        "even-vertical",
        "main-horizontal",
        "main-horizontal-mirrored",
        "main-vertical",
        "main-vertical-mirrored",
        "tiled",
    ] {
        // Floating panes before, among and after the tiled ones.
        like_3_8(
            &format!("{preset}-mixed"),
            &format!(
                "{fp}split-window -h -t %0\n{fp2}split-window -t %0\nselect-layout {preset}\n"
            ),
        );
        // One other tiled pane.
        like_3_8(
            &format!("{preset}-two"),
            &format!("split-window\n{fp}{fp2}select-layout {preset}\n"),
        );
        // A single tiled pane: nothing changes.
        like_3_8(
            &format!("{preset}-one"),
            &format!("{fp}select-layout {preset}\n"),
        );
    }
    like_3_8(
        "next-layout",
        &format!("{fp}split-window -h -t %0\nsplit-window -t %0\nnext-layout\nnext-layout\n"),
    );
    like_3_8(
        "spread",
        &format!("split-window -h\n{fp}split-window -t %0\nselect-layout -E\n"),
    );
    like_3_8(
        "tiled-max-columns",
        "set -w tiled-layout-max-columns 1\nsplit-window -h\nsplit-window -h\nsplit-window -h\nselect-layout tiled\n",
    );
    like_3_8(
        "tiled-max-columns-1",
        &format!(
            "set -w tiled-layout-max-columns 1\nsplit-window\n{fp}split-window\nselect-layout tiled\n"
        ),
    );
    like_3_8(
        "tiled-after-float",
        "split-window -h\nsplit-window\nbreak-pane -W\nselect-layout tiled\njoin-pane\n",
    );
}

/// What `mouse_like_3_8` has `run -C` write into the recording pane
/// at the end: the number of windows, and every pane's place and size,
/// whether it floats, whether it is active and whether it is modal.
const MOUSE_DUMP: &str = "send-keys -t %0 -l '#{session_windows} #{P:#{pane_id} #{pane_left}/#{pane_top} \
                          #{pane_width}x#{pane_height} f#{pane_floating_flag} a#{pane_active} \
                          m#{pane_modal_flag}|}'";

/// Sends the SGR mouse reports `reports` (counting from 1) to a client
/// with the mouse on and a floating pane 18 by 4 at 11,6 (its borders on
/// columns 10 and 29 and rows 5 and 10, from 0) above pane %0, on 3.8
/// and this build, and wants the same panes after. `extra` runs before.
fn mouse_like_3_8(extra: &[&[&str]], reports: &[&str]) -> String {
    reports_like_3_8(extra, reports, 200)
}

/// `mouse_like_3_8` with `pause` milliseconds before the dump. A lone
/// Escape takes longer than escape-time to arrive in both.
fn reports_like_3_8(extra: &[&[&str]], reports: &[&str], pause: u64) -> String {
    use super::terminal_keys::{ANSWERS, Case, PLAIN, Pause, Run, Send, like_3_8};

    let mut setup: Vec<&[&str]> = vec![
        &["set", "-g", "mouse", "on"],
        &["set", "-g", "default-command", "exec sleep 1000"],
        &[
            "new-pane", "-d", "-x", "20", "-y", "6", "-X", "10", "-Y", "5",
        ],
    ];
    setup.extend_from_slice(extra);
    let mut steps = vec![Send(ANSWERS), Pause(300)];
    for report in reports {
        steps.push(Send(report.as_bytes()));
        steps.push(Pause(50));
    }
    steps.push(Pause(pause));
    steps.push(Run(&["run", "-C", MOUSE_DUMP]));
    like_3_8(&Case {
        setup: &setup,
        steps: &steps,
        ..PLAIN
    })
    .pane
}

/// A drag with the meta key moves a floating pane, from inside it or
/// from its border (move-pane -M). A tiled pane does not move.
#[test]
fn moving_a_floating_pane_with_the_mouse_like_3_8() {
    // From inside, then from the top and the left border.
    for start in [(16, 8), (16, 6), (11, 8)] {
        let (x, y) = start;
        let got = mouse_like_3_8(
            &[],
            &[
                &format!("\x1b[<8;{x};{y}M"),
                &format!("\x1b[<40;{};{}M", x + 2, y + 1),
                &format!("\x1b[<40;{};{}M", x + 5, y + 4),
                &format!("\x1b[<8;{};{}m", x + 5, y + 4),
            ],
        );
        assert!(!got.contains("11/6 18x4"), "{got}");
    }
    // Up and left past the window's edge, and on the tiled pane.
    mouse_like_3_8(
        &[],
        &[
            "\x1b[<8;16;8M",
            "\x1b[<40;14;7M",
            "\x1b[<40;2;1M",
            "\x1b[<8;2;1m",
        ],
    );
    let got = mouse_like_3_8(
        &[],
        &["\x1b[<8;50;15M", "\x1b[<40;52;16M", "\x1b[<8;52;16m"],
    );
    assert!(got.contains("11/6 18x4"), "{got}");
}

/// A drag on a floating pane's border resizes it (resize-pane -M): a
/// corner, or the cell next to one, both ways, a left, right or bottom
/// border one way, and the top border moves it.
#[test]
fn resizing_a_floating_pane_by_its_corners_like_3_8() {
    // Top left and the cell next to it, top right, bottom left, bottom
    // right.
    resizes_like_3_8(&[
        ((11, 6), (8, 4)),
        ((12, 6), (8, 4)),
        ((30, 6), (34, 3)),
        ((31, 6), (34, 3)),
        ((11, 11), (6, 14)),
        ((30, 11), (36, 15)),
    ]);
}

/// The right, left, bottom and top borders.
#[test]
fn resizing_a_floating_pane_by_its_borders_like_3_8() {
    resizes_like_3_8(&[
        ((30, 8), (41, 9)),
        ((11, 8), (5, 8)),
        ((21, 11), (21, 16)),
        ((21, 6), (31, 2)),
    ]);
}

/// Too small: nothing happens, or the minimum.
#[test]
fn resizing_a_floating_pane_too_small_like_3_8() {
    resizes_like_3_8(&[((30, 8), (5, 8)), ((21, 11), (21, 2)), ((11, 6), (40, 20))]);
}

/// A drag from a cell to another.
type Drag = ((i32, i32), (i32, i32));

/// Each drag from a place on the floating pane to another, by way of
/// the cell half way between. The cases are split over a few tests, as
/// each runs on two servers and they are slow under `ASan`.
fn resizes_like_3_8(cases: &[Drag]) {
    for &((x, y), (to_x, to_y)) in cases {
        let got = mouse_like_3_8(
            &[],
            &[
                &format!("\x1b[<0;{x};{y}M"),
                &format!(
                    "\x1b[<32;{};{}M",
                    i32::midpoint(x, to_x),
                    i32::midpoint(y, to_y)
                ),
                &format!("\x1b[<32;{to_x};{to_y}M"),
                &format!("\x1b[<0;{to_x};{to_y}m"),
            ],
        );
        assert!(!got.is_empty());
    }
}

/// A drag with the control key makes a floating pane from where it
/// started to the mouse, either way (new-pane -M), from a tiled or a
/// floating pane.
#[test]
fn new_floating_panes_with_the_mouse_like_3_8() {
    for ((x, y), (to_x, to_y)) in [
        ((41, 4), (60, 15)),
        ((60, 20), (45, 13)),
        ((50, 3), (50, 3)),
        ((20, 8), (40, 18)),
    ] {
        let got = mouse_like_3_8(
            &[],
            &[
                &format!("\x1b[<16;{x};{y}M"),
                &format!("\x1b[<48;{};{}M", x + 1, y),
                &format!("\x1b[<48;{to_x};{to_y}M"),
                &format!("\x1b[<16;{to_x};{to_y}m"),
            ],
        );
        assert!(got.contains("%2"), "{got}");
    }
}

/// With pane status lines and the mouse on, the first of the buttons at
/// the right of a pane's status line floats a tiled pane (break-pane
/// -W) and tiles a floating one (join-pane).
#[test]
fn the_float_button_like_3_8() {
    // The titles are fixed: the default is the host name, and %1's
    // status line is full, so the title's length moves its buttons.
    let status: &[&[&str]] = &[
        &["set", "-g", "pane-border-status", "top"],
        &["select-pane", "-t", "%0", "-T", "pane"],
        &["select-pane", "-t", "%1", "-T", "pane"],
    ];
    // %0's [f] on the top row (and the cell before it), %1's [t] on
    // its top border (and the cell before it).
    let click = |x: u32, y: u32| {
        mouse_like_3_8(
            status,
            &[&format!("\x1b[<0;{x};{y}M"), &format!("\x1b[<0;{x};{y}m")],
        )
    };
    for ((x, y), want) in [
        ((71, 1), "%0 0/1 80x23 f0"),
        ((72, 1), "%0 4/2 40x6 f1"),
        ((21, 6), "%1 11/6 18x4 f1"),
        ((22, 6), "%1 0/12 80x12 f0"),
    ] {
        let got = click(x, y);
        assert!(got.contains(want), "click at {x},{y}: {got}");
    }
}

/// Where no pane is, the third button opens a menu whose first item
/// makes a pane, and a drag with the control key makes a floating pane.
#[test]
fn the_empty_part_of_a_window_with_the_mouse_like_3_8() {
    let float: &[&[&str]] = &[&["break-pane", "-W", "-s", "%0"]];
    // The menu opens on the press, and stays open.
    let got = mouse_like_3_8(float, &["\x1b[<2;70;20M", "p"]);
    assert!(got.contains("%2 0/0 80x24 f0"), "{got}");
    let got = mouse_like_3_8(
        float,
        &[
            "\x1b[<16;60;15M",
            "\x1b[<48;61;16M",
            "\x1b[<48;75;21M",
            "\x1b[<16;75;21m",
        ],
    );
    assert!(got.contains("%2 60/15 14x5 f1"), "{got}");
}

/// pane-border-lines none, for a window or with new-pane -B for one
/// pane, gives floating panes no border: their size, place, the cascade
/// of new panes, moving, resizing, floating a tiled pane, splitting and
/// a smaller window take none (ENG-156).
#[test]
fn floating_panes_without_a_border_like_3_8() {
    like_3_8(
        "b-sized",
        "new-pane -B none -x 30 -y 10 -X 5 -Y 3\nnew-pane -B double -x 30 -y 10 -X 5 -Y 3\n",
    );
    like_3_8("b-bad", "new-pane -B nothing\n");
    like_3_8(
        "b-split",
        "new-pane -B none -x 20 -y 6\nsplit-window -B heavy\nsplit-window -h -B none\n",
    );
    like_3_8("b-split-tiled", "split-window -B none\n");
    like_3_8(
        "none-cascade",
        "set -g pane-border-lines none\nnew-pane\nnew-pane\nnew-pane\n",
    );
    like_3_8(
        "none-split",
        "set -g pane-border-lines none\nnew-pane -x 20 -y 6 -X 2 -Y 2\nsplit-window\nsplit-window -hb\n",
    );
    for place in ["top-left", "bottom-right", "centre"] {
        like_3_8(
            &format!("none-place-{place}"),
            &format!("new-pane -B none -x 20 -y 6\nmove-pane -P {place}\n"),
        );
    }
    like_3_8(
        "none-move",
        "new-pane -B none -x 20 -y 6\nmove-pane -X 0 -Y 0\nmove-pane -X 50% -Y 3 -R 2\n",
    );
    like_3_8(
        "none-resize",
        "new-pane -B none -x 20 -y 6\nresize-pane -x 30 -y 8\nresize-pane -x 2\n",
    );
    like_3_8(
        "none-float",
        "set -g pane-border-lines none\nsplit-window\nbreak-pane -W -x 30 -y 8 -X 0 -Y 0\n",
    );
    like_3_8(
        "none-later",
        "new-pane -x 20 -y 6\nset -p pane-border-lines none\nmove-pane -P top-left\n",
    );
    like_3_8(
        "none-smaller",
        "set -g window-size manual\nnew-pane -B none -x 70 -y 20 -X 5 -Y 3\nnew-pane -x 70 -y 20 -X 5 -Y 3\n\
         resize-window -x 40 -y 12\n",
    );
}

/// The floating values of pane-border-status give floating panes a
/// status line and tiled ones none, and a floating pane without a
/// border has none (ENG-156).
#[test]
fn floating_pane_status_lines_like_3_8() {
    for status in ["top-floating", "bottom-floating", "top", "bottom"] {
        let panes = like_3_8(
            &format!("status-{status}"),
            &format!(
                "split-window\nnew-pane -x 20 -y 6\nnew-pane -B none -x 20 -y 6\nset -g pane-border-status {status}\n"
            ),
        );
        assert!(panes.contains("floating=1"), "{panes}");
    }
    like_3_8(
        "status-per-pane",
        "new-pane -x 20 -y 6\nset -p pane-border-status top-floating\nselect-pane -t :.0\nset -p pane-border-status bottom\n",
    );
}

/// The mouse on a floating pane without a border: where its border was
/// is the pane below, a drag inside moves it, and a new pane made with
/// the mouse has no border either when the window has none (ENG-156).
#[test]
fn the_mouse_on_a_floating_pane_without_a_border_like_3_8() {
    let none: &[&[&str]] = &[&["set", "-p", "-t", "%1", "pane-border-lines", "none"]];
    // A drag from where the left border was resizes nothing.
    let got = mouse_like_3_8(
        none,
        &[
            "\x1b[<0;11;8M",
            "\x1b[<32;8;8M",
            "\x1b[<32;5;8M",
            "\x1b[<0;5;8m",
        ],
    );
    assert!(got.contains("%1 11/6 18x4"), "{got}");
    let got = mouse_like_3_8(
        none,
        &[
            "\x1b[<8;16;8M",
            "\x1b[<40;18;9M",
            "\x1b[<40;21;12M",
            "\x1b[<8;21;12m",
        ],
    );
    assert!(got.contains("%1 16/10 18x4"), "{got}");
    let window: &[&[&str]] = &[&["set", "-g", "pane-border-lines", "none"]];
    mouse_like_3_8(
        window,
        &[
            "\x1b[<16;41;4M",
            "\x1b[<48;42;4M",
            "\x1b[<48;60;15M",
            "\x1b[<16;60;15m",
        ],
    );
}

/// new-pane and split-window -k keep the new pane until a key is
/// pressed after its command exits (remain-on-exit key), -m too, with
/// its message as the pane's remain-on-exit-format.
#[test]
fn panes_kept_after_exit_like_3_8() {
    const KEPT: &[&str] = &[
        "list-panes",
        "-a",
        "-F",
        "#{pane_index} remain=#{remain-on-exit} format=#{remain-on-exit-format}",
    ];
    let config = format!(
        "{SETUP}new-pane -dk -x 20 -y 6\nnew-pane -d -m 'gone #{{pane_id}}' -x 20 -y 6\n\
         split-window -dk\nsplit-window -d -m done\n"
    );
    let text = |bin| {
        let out = outcome(bin, "fp-kept", &config, &[KEPT]);
        (out.sourced, out.asked)
    };
    let want = text(reference_bin());
    assert_eq!(text(cargo_bin()), want);
    let kept = String::from_utf8_lossy(&want.1[0]).into_owned();
    assert_eq!(kept.matches("remain=key").count(), 4, "{kept}");
}

#[test]
fn modal_panes_like_3_8() {
    let panes = like_3_8("modal", "new-pane -O -x 20 -y 6\n");
    assert!(panes.contains("modal=1"), "{panes}");
    // Only the modal pane can be active.
    like_3_8(
        "modal-select",
        "split-window\nnew-pane -O\nselect-pane -t 0\nselect-pane -l\nlast-pane\n",
    );
    like_3_8(
        "modal-next",
        "split-window\nnew-pane -O\nselect-pane -t :.+\n",
    );
    // New floating panes go under it.
    like_3_8(
        "modal-under",
        "new-pane -O\nnew-pane\nnew-pane -d\nsplit-window -t 0\n",
    );
    // When it goes, the pane that was active before it is again.
    like_3_8(
        "modal-kill",
        "split-window\nselect-pane -t 0\nnew-pane -O\nkill-pane\n",
    );
    like_3_8(
        "modal-kill-other",
        "split-window\nnew-pane -O\nkill-pane -t 1\n",
    );
    like_3_8(
        "modal-zoomed",
        "split-window\nresize-pane -Z\nnew-pane -O\n",
    );
}

#[test]
fn modal_pane_errors_like_3_8() {
    like_3_8("modal-tiled", "new-pane -L -O\n");
    like_3_8("modal-twice", "new-pane -O\nnew-pane -O\n");
    like_3_8(
        "modal-swap",
        "split-window\nnew-pane -O\nswap-pane -s 2 -t 0\n",
    );
    like_3_8(
        "modal-swap-to",
        "split-window\nnew-pane -O\nswap-pane -s 0 -t 2\n",
    );
    like_3_8(
        "modal-join",
        "new-window\nnew-pane -O\njoin-pane -s 1.1 -t 0.0\n",
    );
    like_3_8(
        "modal-break",
        "split-window\nnew-pane -O\nbreak-pane -s 2\n",
    );
    like_3_8("modal-tile", "new-pane -O\nmove-pane -T\n");
}

/// A modal pane at 41,6 (inside 40,5 to 61,12) over the floating pane
/// and %0 of `mouse_like_3_8`, with the flags of new-pane `flags`. Its
/// program runs on after C-c.
fn modal(flags: &'static str) -> Vec<&'static [&'static str]> {
    let args: &'static [&'static str] = match flags {
        "" => &[
            "new-pane", "-O", "-x", "20", "-y", "6", "-X", "40", "-Y", "5", SLEEP_ON,
        ],
        "-C" => &[
            "new-pane", "-OC", "-x", "20", "-y", "6", "-X", "40", "-Y", "5", SLEEP_ON,
        ],
        "-D" => &[
            "new-pane", "-OD", "-x", "20", "-y", "6", "-X", "40", "-Y", "5", SLEEP_ON,
        ],
        "-K" => &[
            "new-pane", "-OK", "-x", "20", "-y", "6", "-X", "40", "-Y", "5", SLEEP_ON,
        ],
        _ => unreachable!(),
    };
    vec![args]
}

/// A program that waits and that C-c does not end.
const SLEEP_ON: &str = "sh -c \"trap '' INT; exec sleep 1000\"";

/// Outside a modal pane the mouse does nothing, unless new-pane -C
/// made a click there close it. A drag of the modal pane goes on
/// outside it.
#[test]
fn the_mouse_with_a_modal_pane_like_3_8() {
    // A click on the floating pane and on %0 does not select them.
    let got = mouse_like_3_8(
        &modal(""),
        &[
            "\x1b[<0;16;8M",
            "\x1b[<0;16;8m",
            "\x1b[<0;2;2M",
            "\x1b[<0;2;2m",
        ],
    );
    assert!(got.contains("m1"), "{got}");
    // With -C a click outside closes it, a click inside does not.
    let got = mouse_like_3_8(&modal("-C"), &["\x1b[<0;50;8M", "\x1b[<0;50;8m"]);
    assert!(got.contains("m1"), "{got}");
    let got = mouse_like_3_8(&modal("-C"), &["\x1b[<0;2;2M", "\x1b[<0;2;2m"]);
    assert!(!got.contains("m1"), "{got}");
    // A move of the modal pane that leaves it.
    mouse_like_3_8(
        &modal(""),
        &[
            "\x1b[<8;50;8M",
            "\x1b[<40;45;9M",
            "\x1b[<40;20;15M",
            "\x1b[<8;20;15m",
        ],
    );
    // A move of another pane does not start.
    mouse_like_3_8(
        &modal(""),
        &["\x1b[<8;16;8M", "\x1b[<40;20;15M", "\x1b[<8;20;15m"],
    );
}

/// new-pane -D: Escape and C-c close the modal pane. -K: the modal pane
/// gets every key, the prefix too.
#[test]
fn keys_with_a_modal_pane_like_3_8() {
    for key in ["\x1b", "\x03"] {
        let got = reports_like_3_8(&modal("-D"), &[key], 1000);
        assert!(!got.contains("m1"), "{got}");
        let got = reports_like_3_8(&modal(""), &[key], 1000);
        assert!(got.contains("m1"), "{got}");
    }
    let got = mouse_like_3_8(&modal("-K"), &["\x02c"]);
    assert!(got.starts_with("1 "), "{got}");
    let got = mouse_like_3_8(&modal(""), &["\x02c"]);
    assert!(got.starts_with("2 "), "{got}");
}

/// Buffer mode in the floating pane %1 of `mouse_like_3_8`, with an
/// editor that runs until it is killed.
const EDIT_BUFFER: &[&[&str]] = &[
    &["set-buffer", "-b", "edited", "text"],
    &["set", "-g", "editor", "sh -c 'exec sleep 1000' sh"],
    &["select-pane", "-t", "%1"],
    &["choose-buffer", "-t", "%1"],
];

/// e in buffer mode opens the editor in a modal pane, nine tenths of
/// the window in its middle. While it runs, q leaves the mode and the
/// editor stays, and other keys do nothing.
#[test]
fn the_buffer_editor_is_a_modal_pane_like_3_8() {
    let got = mouse_like_3_8(EDIT_BUFFER, &["e"]);
    assert!(got.contains("m1"), "{got}");
    mouse_like_3_8(EDIT_BUFFER, &["e", "j", "e"]);
    mouse_like_3_8(EDIT_BUFFER, &["e", "q"]);
    // Zoomed, the editor floats over the zoom.
    let mut zoomed = EDIT_BUFFER.to_vec();
    zoomed.insert(0, &["resize-pane", "-Z", "-t", "%0"]);
    mouse_like_3_8(&zoomed, &["e"]);
    // With a modal pane in the window there is no editor.
    let mut modal = EDIT_BUFFER.to_vec();
    modal.push(&[
        "new-pane", "-O", "-x", "20", "-y", "6", "-X", "40", "-Y", "5",
    ]);
    modal.push(&["choose-buffer"]);
    let got = mouse_like_3_8(&modal, &["e"]);
    assert_eq!(got.matches("f1").count(), 2, "{got}");
}
