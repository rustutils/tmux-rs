//! The net for the mouse in copy mode: an attached client drags, clicks
//! and double clicks in a pane in copy mode on 3.8 and on this build,
//! and after every step the selection, the cursor and the top buffer
//! are compared.
//!
//! The bindings are set by the test, as 3.8's defaults leave the mode
//! at the end of a drag: a drag begins a selection, its end copies the
//! selection without clearing it, a double click selects a word.

use std::path::Path;
use std::time::Duration;

use crate::harness::{self, PtyClient};
use crate::tabs::pane_with;

const T: Duration = Duration::from_secs(10);

/// The pane's text: rows 0 to 3.
const TEXT: &[u8] = b"alpha beta gamma\r\none two three four\r\nfive six\r\nseven eight nine\r\n";

/// One thing the client does, at columns and rows of the pane.
#[derive(Clone, Copy, Debug)]
enum Step {
    /// Press at the first place, move through the places after it and
    /// release at the last.
    Drag(&'static [(u16, u16)]),
    /// A double click.
    DoubleClick(u16, u16),
    /// A command run from outside.
    Run(&'static [&'static str]),
}

/// What the mode shows after a step.
const ASK: &str = "#{selection_present} #{selection_start_x},#{selection_start_y} \
                   #{selection_end_x},#{selection_end_y} #{copy_cursor_x},#{copy_cursor_y} \
                   #{rectangle_toggle}";

/// The outcome of every step, on a server started from `bin`.
fn outcome(bin: &Path, setup: &[&[&str]], steps: &[Step]) -> Vec<String> {
    let (h, _dir) = pane_with(bin, (30, 8), TEXT);
    let bindings: &[&[&str]] = &[
        &["set", "-g", "mouse", "on"],
        &["set", "-g", "mode-keys", "vi"],
        &[
            "bind",
            "-T",
            "copy-mode-vi",
            "MouseDown1Pane",
            "select-pane",
        ],
        &[
            "bind",
            "-T",
            "copy-mode-vi",
            "MouseDrag1Pane",
            "select-pane; send -X begin-selection",
        ],
        &[
            "bind",
            "-T",
            "copy-mode-vi",
            "MouseDragEnd1Pane",
            "send",
            "-X",
            "copy-selection-no-clear",
        ],
        &[
            "bind",
            "-T",
            "copy-mode-vi",
            "DoubleClick1Pane",
            "select-pane; send -X select-word",
        ],
        &["copy-mode", "-t", "%0"],
    ];
    for args in bindings.iter().chain(setup) {
        h.cmd().args(*args).run().assert_success();
    }
    let mut client = PtyClient::attach(&h, 30, 8);
    h.wait_for("#{session_attached}", |v| v == "1", T);
    std::thread::sleep(Duration::from_millis(300));
    client.read_raw();

    let mut seen = Vec::new();
    for step in steps {
        match *step {
            Step::Drag(places) => {
                let (x, y) = places[0];
                client.mouse(0, x, y, true);
                for &(x, y) in &places[1..] {
                    client.mouse(32, x, y, true);
                }
                let &(x, y) = places.last().expect("a place");
                client.mouse(0, x, y, false);
            }
            Step::DoubleClick(x, y) => {
                client.click(x, y);
                client.click(x, y);
            }
            Step::Run(args) => {
                h.cmd().args(args).run().assert_success();
            }
        }
        // tmux waits half a second after an escape while the terminal
        // has not answered its queries, which a test terminal never
        // does: on 3.8 mouse events are lost when commands arrive in
        // that time.
        std::thread::sleep(Duration::from_millis(700));
        client.read_raw();
        let got = h
            .cmd()
            .args(["display-message", "-p", "-t", "%0", ASK])
            .run();
        let buffer = h.cmd().args(["show-buffer"]).run();
        seen.push(format!(
            "{step:?}: {} [{}]",
            got.stdout_str().trim_end(),
            buffer.stdout_str().escape_debug()
        ));
    }
    h.kill_server();
    seen
}

/// Wants the same outcome of every step from 3.8 and this build.
fn like_3_8(setup: &[&[&str]], steps: &[Step]) {
    let want = outcome(&harness::reference_bin(), setup, steps);
    let got = outcome(&harness::server_bin(), setup, steps);
    assert!(want == got, "differs\n3.8:  {want:#?}\nthis: {got:#?}");
}

#[test]
fn a_drag_selects_and_a_new_one_starts_again_like_3_8() {
    like_3_8(
        &[],
        &[
            Step::Drag(&[(2, 1), (5, 1), (8, 1)]),
            Step::Drag(&[(4, 2), (6, 3)]),
            // Upwards, over two rows.
            Step::Drag(&[(10, 3), (3, 1)]),
        ],
    );
}

#[test]
#[ignore = "ENG-456: 3.8 looks where a drag starts in the selection"]
fn a_drag_from_an_end_of_the_selection_moves_that_end_like_3_8() {
    like_3_8(
        &[],
        &[
            Step::Drag(&[(2, 1), (8, 1)]),
            // From the end, which is the cursor.
            Step::Drag(&[(8, 1), (12, 1)]),
            // From the start.
            Step::Drag(&[(2, 1), (0, 1)]),
        ],
    );
}

#[test]
#[ignore = "ENG-456: 3.8 looks where a drag starts in the selection"]
fn a_drag_from_inside_the_selection_moves_the_nearer_end_like_3_8() {
    like_3_8(
        &[],
        &[
            Step::Drag(&[(1, 1), (14, 1)]),
            // Nearer the start.
            Step::Drag(&[(4, 1), (2, 2)]),
            Step::Drag(&[(1, 0), (14, 1)]),
            // Nearer the end.
            Step::Drag(&[(12, 1), (6, 3)]),
        ],
    );
}

#[test]
#[ignore = "ENG-456: 3.8 looks where a drag starts in the selection"]
fn a_drag_after_a_double_click_like_3_8() {
    like_3_8(
        &[],
        &[
            Step::DoubleClick(5, 1),
            // Inside the word: the selection goes on by word.
            Step::Drag(&[(5, 1), (14, 1)]),
            Step::DoubleClick(9, 3),
            // Outside the word: by character again.
            Step::Drag(&[(1, 0), (3, 0)]),
        ],
    );
}

#[test]
#[ignore = "ENG-456: 3.8 looks where a drag starts in the selection"]
fn a_drag_with_line_numbers_like_3_8() {
    like_3_8(
        &[&["set", "-g", "copy-mode-line-numbers", "absolute"]],
        &[
            Step::Drag(&[(4, 1), (9, 1)]),
            Step::Drag(&[(9, 1), (12, 2)]),
            Step::Drag(&[(1, 0), (6, 0)]),
        ],
    );
}

#[test]
#[ignore = "ENG-456: 3.8 looks where a drag starts in the selection"]
fn a_rectangle_drag_like_3_8() {
    like_3_8(
        &[],
        &[
            Step::Drag(&[(2, 0), (6, 2)]),
            Step::Run(&["send", "-t", "%0", "-X", "rectangle-on"]),
            Step::Drag(&[(6, 2), (9, 3)]),
            Step::Drag(&[(4, 1), (5, 1)]),
        ],
    );
}
