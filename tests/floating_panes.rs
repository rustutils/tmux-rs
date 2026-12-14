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
     floating=#{pane_floating_flag} z=#{pane_z} flags=#{pane_flags} active=#{pane_active}",
];

const WINDOWS: &[&str] = &[
    "list-windows",
    "-a",
    "-F",
    "#{window_index} panes=#{window_panes} active=#{pane_id} zoomed=#{window_zoomed_flag} #{window_width}x#{window_height}",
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
