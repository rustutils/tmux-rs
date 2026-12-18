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
    use super::terminal_keys::{ANSWERED, ANSWERS, Case, PLAIN, Pause, Run, Send, like_3_8};

    let mut setup: Vec<&[&str]> = vec![
        &["set", "-g", "mouse", "on"],
        &["set", "-g", "default-command", "exec sleep 1000"],
        &[
            "new-pane", "-d", "-x", "20", "-y", "6", "-X", "10", "-Y", "5",
        ],
    ];
    setup.extend_from_slice(extra);
    let mut steps = vec![Send(ANSWERS), ANSWERED];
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

// What regress/modal-pane.sh checks that the comparisons above do not:
// modal panes that are detached, kept, dead or capture keys, the mouse
// and editors with one, and floating panes over a zoom. These check this
// build alone, as the script does, and wait for what changes rather than
// for a time.

mod modal_script {
    use std::time::Duration;

    use super::super::harness::{PtyClient, TmuxTestHarness, wait_until};

    const T: Duration = Duration::from_secs(10);

    /// Runs `args` and returns its output, trimmed.
    fn run(h: &TmuxTestHarness, args: &[&str]) -> String {
        let r = h.cmd().args(args).run();
        r.assert_success();
        r.stdout_trimmed()
    }

    /// `format` expanded for `target`.
    fn fmt(h: &TmuxTestHarness, target: &str, format: &str) -> String {
        run(h, &["display-message", "-p", "-t", target, format])
    }

    /// Waits until `format` for `target` is `want`.
    fn wait_fmt(h: &TmuxTestHarness, target: &str, format: &str, want: &str) {
        h.wait_for_in(target, format, |v| v == want, T);
    }

    /// A server with session `modal`: %0 and %1 side by side in an 80 by
    /// 24 window, running cat, %0 active.
    fn server() -> TmuxTestHarness {
        let mut h = TmuxTestHarness::new();
        h.new_session()
            .args(["-s", "modal", "-x", "80", "-y", "24", "cat"])
            .run()
            .assert_success();
        run(&h, &["split-window", "-h", "-t", "%0", "cat"]);
        run(&h, &["select-pane", "-t", "%0"]);
        h
    }

    /// A modal pane 20 by 5 at 20,10 over %0, made with new-pane `flags`
    /// running `program`. Returns its ID.
    fn new_modal(h: &TmuxTestHarness, flags: &str, program: &str) -> String {
        run(
            h,
            &[
                "new-pane",
                flags,
                "-P",
                "-F",
                "#{pane_id}",
                "-t",
                "%0",
                "-x",
                "20",
                "-y",
                "5",
                "-X",
                "20",
                "-Y",
                "10",
                program,
            ],
        )
    }

    /// A client of session `modal` in an 80 by 24 terminal.
    fn client(h: &TmuxTestHarness) -> PtyClient {
        let c = PtyClient::attach_to(h, "modal", 80, 24);
        h.wait_for("#{session_attached}", |v| v == "1", T);
        c
    }

    /// An SGR mouse report for `button` at column `col` and row `row`,
    /// both from 1 as the script writes them.
    fn mouse(c: &mut PtyClient, button: u32, col: u16, row: u16, press: bool) {
        c.mouse(button, col - 1, row - 1, press);
    }

    /// A drag with `button` (0 plain, 8 meta, 16 ctrl) from one cell to
    /// another, both from 1.
    fn drag(c: &mut PtyClient, button: u32, from: (u16, u16), to: (u16, u16)) {
        mouse(c, button, from.0, from.1, true);
        mouse(c, button + 32, to.0, to.1, true);
        mouse(c, button, to.0, to.1, false);
    }

    fn number(h: &TmuxTestHarness, target: &str, format: &str) -> u16 {
        fmt(h, target, format).parse().expect("a number")
    }

    #[test]
    fn a_detached_modal_pane_is_still_the_active_pane() {
        let h = server();
        let modal = new_modal(&h, "-Od", "cat");
        assert_eq!(fmt(&h, &modal, "#{pane_modal_flag}:#{pane_active}"), "1:1");
        assert_eq!(fmt(&h, "modal:0", "#{window_modal_pane}"), modal);
        run(&h, &["kill-pane", "-t", &modal]);
        assert_eq!(fmt(&h, "modal:0", "#{window_modal_pane}"), "");
        assert_eq!(fmt(&h, "modal:0", "#{pane_id}"), "%0");
        // -K without -O is ignored.
        let plain = new_modal(&h, "-Kd", "cat");
        assert_eq!(fmt(&h, &plain, "#{pane_modal_flag}"), "0");
    }

    #[test]
    fn a_pane_cannot_be_joined_into_a_modal_pane() {
        let h = server();
        let modal = new_modal(&h, "-O", "cat");
        let r = h.cmd().args(["join-pane", "-s", "%0", "-t", &modal]).run();
        r.assert_failure();
        assert_eq!(r.stderr_str().trim(), "pane is modal");
    }

    #[test]
    fn the_modal_pane_stays_active_across_windows_and_takes_keys() {
        let h = server();
        let modal = new_modal(&h, "-O", "cat");
        run(
            &h,
            &["new-window", "-d", "-t", "modal:", "-n", "other", "cat"],
        );
        run(&h, &["select-window", "-t", "modal:other"]);
        run(&h, &["select-window", "-t", "modal:0"]);
        assert_eq!(fmt(&h, "modal:0", "#{pane_id}"), modal);
        run(&h, &["send-keys", "-t", "modal:0", "modal-key", "Enter"]);
        wait_until("the key in the modal pane", T, || {
            let screen = h.capture_pane_target(&modal);
            if screen.contains("modal-key") {
                Ok(())
            } else {
                Err(screen)
            }
        });
        assert!(!h.capture_pane_target("%0").contains("modal-key"));
    }

    #[test]
    fn a_kept_modal_pane_stays_modal_when_dead_and_respawned() {
        let h = server();
        run(&h, &["resize-pane", "-Z", "-t", "%0"]);
        let modal = new_modal(&h, "-Ok", "printf done");
        wait_fmt(
            &h,
            &modal,
            "#{pane_dead}:#{pane_modal_flag}:#{pane_active}",
            "1:1:1",
        );
        run(&h, &["respawn-pane", "-k", "-t", &modal, "cat"]);
        assert_eq!(
            fmt(&h, &modal, "#{pane_dead}:#{pane_modal_flag}:#{pane_active}"),
            "0:1:1"
        );
        run(&h, &["select-pane", "-t", "%1"]);
        assert_eq!(fmt(&h, "modal:0", "#{pane_id}"), modal);
        run(&h, &["kill-pane", "-t", &modal]);
        assert_eq!(fmt(&h, "modal:0", "#{window_modal_pane}"), "");
        assert_eq!(
            fmt(
                &h,
                "%0",
                "#{pane_active}:#{window_zoomed_flag}:#{pane_zoomed_flag}"
            ),
            "1:1:1"
        );
    }

    /// A program that waits for a line and exits with it as its status.
    const EXIT_WITH_LINE: &str = "sh -c 'read x; exit $x'";

    #[test]
    fn a_dead_modal_pane_closes_on_a_key_only_as_remain_on_exit_says() {
        let h = server();
        let mut c = client(&h);

        // remain-on-exit on: Escape does not close it without -D.
        let modal = new_modal(&h, "-O", EXIT_WITH_LINE);
        run(&h, &["set", "-p", "-t", &modal, "remain-on-exit", "on"]);
        run(&h, &["send-keys", "-t", &modal, "0", "Enter"]);
        wait_fmt(&h, &modal, "#{pane_dead}:#{pane_modal_flag}", "1:1");
        // As if typed: on the terminal, the key settle sends would make
        // this Escape a meta key.
        let name = run(&h, &["list-clients", "-F", "#{client_name}"]);
        run(&h, &["send-keys", "-K", "-c", &name, "Escape"]);
        c.settle(&h);
        assert_eq!(fmt(&h, "modal:0", "#{window_modal_pane}"), modal);
        run(&h, &["kill-pane", "-t", &modal]);

        // failed-key: a pane whose program succeeded goes at once.
        let modal = new_modal(&h, "-O", EXIT_WITH_LINE);
        run(
            &h,
            &["set", "-p", "-t", &modal, "remain-on-exit", "failed-key"],
        );
        run(&h, &["send-keys", "-t", &modal, "0", "Enter"]);
        wait_fmt(&h, "modal:0", "#{window_modal_pane}", "");

        // failed-key: one whose program failed stays until a key.
        let modal = new_modal(&h, "-O", EXIT_WITH_LINE);
        run(
            &h,
            &["set", "-p", "-t", &modal, "remain-on-exit", "failed-key"],
        );
        run(&h, &["send-keys", "-t", &modal, "1", "Enter"]);
        wait_fmt(&h, &modal, "#{pane_dead}:#{pane_modal_flag}", "1:1");
        assert_eq!(
            run(&h, &["show", "-pv", "-t", &modal, "remain-on-exit"]),
            "failed-key"
        );
        c.write(b"a");
        wait_fmt(&h, "modal:0", "#{window_modal_pane}", "");
    }

    #[test]
    fn the_mouse_outside_a_modal_pane_runs_no_binding() {
        let h = server();
        run(&h, &["resize-pane", "-Z", "-t", "%0"]);
        let modal = new_modal(&h, "-O", "cat");
        run(&h, &["set", "-g", "mouse", "on"]);
        run(&h, &["set", "-g", "focus-follows-mouse", "on"]);
        run(&h, &["set", "-g", "@modal-mouse", ""]);
        run(
            &h,
            &[
                "bind",
                "-n",
                "MouseDown1Pane",
                "set",
                "-gF",
                "@modal-mouse",
                "#{mouse_pane}",
            ],
        );
        run(&h, &["bind", "x", "set", "-g", "@modal-prefix", "yes"]);
        let mut c = client(&h);

        // A click, a ctrl drag and a move outside it do nothing.
        let panes = fmt(&h, "modal:0", "#{window_panes}");
        mouse(&mut c, 0, 1, 1, true);
        mouse(&mut c, 0, 1, 1, false);
        drag(&mut c, 16, (1, 1), (8, 3));
        mouse(&mut c, 35, 1, 1, true);
        c.settle(&h);
        assert_eq!(run(&h, &["show", "-gv", "@modal-mouse"]), "");
        assert_eq!(
            fmt(&h, "modal:0", "#{window_panes}:#{pane_id}"),
            format!("{panes}:{modal}")
        );

        // A click inside runs the binding for it.
        let left = number(&h, &modal, "#{pane_left}");
        let top = number(&h, &modal, "#{pane_top}");
        mouse(&mut c, 0, left + 1, top + 1, true);
        mouse(&mut c, 0, left + 1, top + 1, false);
        h.wait_for("#{@modal-mouse}", |v| v == modal, T);

        // A drag of its right border makes it wider.
        let width = number(&h, &modal, "#{pane_width}");
        let right = left + width + 1;
        drag(&mut c, 0, (right, top + 1), (right + 5, top + 1));
        h.wait_for_in(
            &modal,
            "#{pane_width}",
            |v| v.parse::<u16>().is_ok_and(|w| w > width),
            T,
        );

        // The prefix table still works.
        c.write(b"\x02x");
        h.wait_for("#{@modal-prefix}", |v| v == "yes", T);
    }

    #[test]
    fn the_customize_mode_editor_is_a_modal_pane() {
        let h = server();
        run(&h, &["set", "-g", "editor", "sh -c 'exec sleep 1000' sh"]);
        run(&h, &["set", "-g", "@modal-custom", "old"]);
        let mut c = client(&h);
        run(
            &h,
            &[
                "customize-mode",
                "-t",
                "%0",
                "-f",
                "#{==:#{option_name},@modal-custom}",
            ],
        );
        let panes: u32 = fmt(&h, "modal:0", "#{window_panes}")
            .parse()
            .expect("a number");
        c.write(b"j\x1b[Cje");
        let editor = h.wait_for_in("modal:0", "#{window_modal_pane}", |v| !v.is_empty(), T);
        assert_eq!(
            fmt(&h, "modal:0", "#{window_panes}"),
            (panes + 1).to_string()
        );
        assert_eq!(fmt(&h, &editor, "#{pane_modal_flag}:#{pane_active}"), "1:1");
        run(&h, &["kill-pane", "-t", &editor]);
        assert_eq!(fmt(&h, "modal:0", "#{window_modal_pane}"), "");
    }

    #[test]
    fn a_key_capturing_modal_pane_gets_the_prefix_and_closes_on_escape() {
        let h = server();
        run(&h, &["set", "-g", "mouse", "on"]);
        run(&h, &["set", "-g", "@modal-prefix", "no"]);
        run(&h, &["set", "-g", "@modal-root", "no"]);
        run(&h, &["bind", "x", "set", "-g", "@modal-prefix", "yes"]);
        run(&h, &["bind", "-n", "z", "set", "-g", "@modal-root", "yes"]);
        let mut c = client(&h);

        let modal = new_modal(&h, "-ODK", "cat");
        c.write(b"\x02xz\r");
        wait_until("the keys in the modal pane", T, || {
            let screen = h.capture_pane_target(&modal);
            if screen.contains("xz") {
                Ok(())
            } else {
                Err(screen)
            }
        });
        assert_eq!(run(&h, &["show", "-gv", "@modal-prefix"]), "no");
        assert_eq!(run(&h, &["show", "-gv", "@modal-root"]), "no");

        // A meta drag still moves it.
        let left = number(&h, &modal, "#{pane_left}");
        let top = number(&h, &modal, "#{pane_top}");
        drag(&mut c, 8, (left + 2, top + 2), (left + 7, top + 4));
        h.wait_for_in(
            &modal,
            "#{pane_left},#{pane_top}",
            |v| v != format!("{left},{top}"),
            T,
        );

        c.write(b"\x1b");
        wait_fmt(&h, "modal:0", "#{window_modal_pane}", "");

        // So does C-c, even when its program ignores it.
        new_modal(&h, "-ODK", "trap '' INT; exec cat");
        c.write(b"\x03");
        wait_fmt(&h, "modal:0", "#{window_modal_pane}", "");
    }

    #[test]
    fn switching_to_and_from_a_float_over_zoom_keeps_the_zoom() {
        let h = server();
        let _c = client(&h);
        run(&h, &["resize-pane", "-Z", "-t", "%0"]);
        let over = new_modal(&h, "-A", "cat");
        assert_eq!(
            fmt(&h, &over, "#{pane_floating_flag}:#{pane_active}"),
            "1:1"
        );
        assert!(fmt(&h, &over, "#{pane_flags}").contains('A'));
        let name = run(&h, &["list-clients", "-F", "#{client_name}"]);
        for target in ["%0", over.as_str(), "%0", over.as_str()] {
            run(&h, &["switch-client", "-c", &name, "-t", target]);
            assert_eq!(
                fmt(&h, target, "#{window_zoomed_flag}:#{pane_active}"),
                "1:1",
                "{target}"
            );
        }
        run(&h, &["kill-pane", "-t", &over]);
        assert_eq!(
            fmt(&h, "%0", "#{window_zoomed_flag}:#{pane_zoomed_flag}"),
            "1:1"
        );
        run(&h, &["resize-pane", "-Z", "-t", "%0"]);
        // A tiled pane has no A flag.
        let tiled = new_modal(&h, "-ALd", "cat");
        assert!(!fmt(&h, &tiled, "#{pane_flags}").contains('A'));
    }

    #[test]
    fn zooming_hides_floating_panes_but_those_over_the_zoom() {
        let h = server();
        let mut c = client(&h);
        let over = new_modal(&h, "-Ad", "cat");
        let under = run(
            &h,
            &[
                "new-pane",
                "-dP",
                "-F",
                "#{pane_id}",
                "-t",
                "%0",
                "-x",
                "15",
                "-y",
                "4",
                "-X",
                "2",
                "-Y",
                "2",
                "cat",
            ],
        );
        run(&h, &["resize-pane", "-Z", "-t", "%0"]);
        assert_eq!(fmt(&h, &over, "#{pane_floating_flag}"), "1");
        assert_eq!(fmt(&h, &under, "#{pane_floating_flag}"), "0");
        assert_eq!(
            fmt(&h, "%0", "#{window_zoomed_flag}:#{pane_zoomed_flag}"),
            "1:1"
        );

        // A move while zoomed is kept when the zoom ends.
        run(&h, &["select-pane", "-t", &over]);
        let left = number(&h, &over, "#{pane_left}");
        let top = number(&h, &over, "#{pane_top}");
        drag(&mut c, 8, (left + 2, top + 2), (left + 7, top + 4));
        let moved = h.wait_for_in(
            &over,
            "#{pane_left}:#{pane_top}",
            |v| v != format!("{left}:{top}"),
            T,
        );
        assert_eq!(
            fmt(&h, "%0", "#{window_zoomed_flag}:#{pane_zoomed_flag}"),
            "1:1"
        );
        run(&h, &["resize-pane", "-Z", "-t", "%0"]);
        assert_eq!(fmt(&h, &over, "#{pane_left}:#{pane_top}"), moved);
        assert_eq!(fmt(&h, &under, "#{pane_floating_flag}"), "1");

        // A resize with the pane over the zoom active zooms %0 again.
        run(&h, &["resize-pane", "-Z", "-t", "%0"]);
        run(&h, &["select-pane", "-t", &over]);
        run(
            &h,
            &["resize-window", "-t", "modal:0", "-x", "90", "-y", "30"],
        );
        assert_eq!(
            fmt(
                &h,
                "%0",
                "#{window_width}x#{window_height}:#{window_zoomed_flag}:#{pane_zoomed_flag}"
            ),
            "90x30:1:1"
        );
        assert_eq!(
            fmt(&h, &over, "#{pane_floating_flag}:#{pane_active}"),
            "1:1"
        );

        // A pane over the zoom that exits leaves the zoom too.
        let dying = new_modal(&h, "-Ad", "true");
        wait_until("the pane to exit", T, || {
            let panes = run(&h, &["list-panes", "-a", "-F", "#{pane_id}"]);
            if panes.lines().any(|p| p == dying) {
                Err(panes)
            } else {
                Ok(())
            }
        });
        assert_eq!(
            fmt(&h, "%0", "#{window_zoomed_flag}:#{pane_zoomed_flag}"),
            "1:1"
        );
    }

    #[test]
    fn a_floating_zoom_target_goes_behind_panes_over_the_zoom() {
        let h = server();
        let target = run(
            &h,
            &[
                "new-pane",
                "-dP",
                "-F",
                "#{pane_id}",
                "-t",
                "%0",
                "-x",
                "30",
                "-y",
                "10",
                "-X",
                "10",
                "-Y",
                "5",
                "cat",
            ],
        );
        let over = run(
            &h,
            &[
                "new-pane",
                "-AdP",
                "-F",
                "#{pane_id}",
                "-t",
                "%0",
                "-x",
                "15",
                "-y",
                "5",
                "-X",
                "15",
                "-Y",
                "8",
                "cat",
            ],
        );
        run(&h, &["select-pane", "-t", &target]);
        assert_eq!(fmt(&h, &target, "#{pane_z}"), "0");
        assert_eq!(fmt(&h, &over, "#{pane_z}"), "1");

        run(&h, &["resize-pane", "-Z", "-t", &target]);
        assert_eq!(
            fmt(
                &h,
                &target,
                "#{window_zoomed_flag}:#{pane_zoomed_flag}:#{pane_floating_flag}:#{pane_z}"
            ),
            "1:1:0:2"
        );
        assert_eq!(fmt(&h, &over, "#{pane_floating_flag}:#{pane_z}"), "1:0");
        run(&h, &["select-pane", "-t", &over]);
        assert_eq!(
            fmt(&h, &over, "#{window_zoomed_flag}:#{pane_active}"),
            "1:1"
        );
        run(&h, &["resize-pane", "-Z", "-t", &target]);
        assert_eq!(fmt(&h, &over, "#{pane_active}:#{pane_z}"), "1:0");
        assert_eq!(fmt(&h, &target, "#{pane_floating_flag}:#{pane_z}"), "1:1");

        // If the target stays active, it comes back to the front.
        run(&h, &["select-pane", "-t", &target]);
        run(&h, &["resize-pane", "-Z", "-t", &target]);
        assert_eq!(fmt(&h, &over, "#{pane_floating_flag}:#{pane_z}"), "1:0");
        run(&h, &["resize-pane", "-Z", "-t", &target]);
        assert_eq!(fmt(&h, &target, "#{pane_active}:#{pane_z}"), "1:0");
        assert_eq!(fmt(&h, &over, "#{pane_z}"), "1");
    }
}
