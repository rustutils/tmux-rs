//! The `dim=` of window-style and window-active-style, as 3.8 draws it:
//! a pane's colours darkened by a percentage. Every case runs on 3.8 and
//! this build through the overlays net (each attached in a pane of an
//! outer 3.8 server) and wants the same screen with its styles.

use crate::overlays::{Case, PLAIN, Pause, Run, Type, like_3_8};

/// A pane with ANSI, 256 and RGB colours and text in default colours,
/// printed once the panes are split.
const COLOURS: &str = "sleep 0.5; printf '\\033[31mred\\033[0m plain \\033[38;2;200;100;50mrgb\\033[0m \
                       \\033[48;5;100mbg\\033[0m \\033[1;34mbold\\033[0m'; exec sleep 1000";

/// Two panes side by side, both printing the colours.
const SPLIT: &[&str] = &["split-window", "-h", "-t", "main", COLOURS];

/// The other pane is dimmed, the active one is not.
#[test]
fn the_other_pane_is_dimmed_like_3_8() {
    like_3_8(Case {
        setup: &[&["set", "-g", "window-style", "dim=50"], SPLIT],
        pane: COLOURS,
        steps: &[Pause(900)],
        ..PLAIN
    });
}

/// The active pane's own dim, and black at 100.
#[test]
fn the_active_style_dims_and_100_is_black_like_3_8() {
    like_3_8(Case {
        setup: &[
            &["set", "-g", "window-style", "dim=100"],
            &["set", "-g", "window-active-style", "dim=25,fg=green"],
            SPLIT,
        ],
        pane: COLOURS,
        steps: &[Pause(900)],
        ..PLAIN
    });
}

/// Selecting the other pane redraws both, as only the dims differ.
#[test]
fn another_active_pane_redraws_like_3_8() {
    like_3_8(Case {
        setup: &[&["set", "-g", "window-style", "dim=40"], SPLIT],
        pane: COLOURS,
        steps: &[
            Pause(900),
            Run(&["select-pane", "-t", "main.0"]),
            Pause(900),
        ],
        ..PLAIN
    });
}

/// A dim set after the panes drew them again.
#[test]
fn a_new_dim_redraws_like_3_8() {
    like_3_8(Case {
        setup: &[SPLIT],
        pane: COLOURS,
        steps: &[
            Pause(900),
            Run(&["set", "-g", "window-style", "dim=60,bg=blue"]),
            Pause(900),
        ],
        ..PLAIN
    });
}

/// Default colours are dimmed from the theme the terminal reported:
/// white on black for dark, black on white for light. The report is
/// typed into the outer pane, so the inner client reads it from its
/// terminal; half of white (silver) is 96 grey, as the foreground for
/// dark and the background for light.
#[test]
fn default_colours_dim_from_the_theme_like_3_8() {
    for report in ["\x1b[?997;1n", "\x1b[?997;2n"] {
        let o = like_3_8(Case {
            setup: &[&["set", "-g", "window-style", "dim=50"], SPLIT],
            pane: COLOURS,
            steps: &[Pause(900), Type(report), Pause(500)],
            ..PLAIN
        });
        assert!(
            o.screen[0].contains("8;2;96;96;96m"),
            "{report:?}: {:?}",
            o.screen
        );
    }
}
