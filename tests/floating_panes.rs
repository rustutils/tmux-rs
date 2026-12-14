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
