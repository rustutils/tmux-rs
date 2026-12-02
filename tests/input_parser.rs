//! The input parser against tmux 3.8: what a pane's program writes, what
//! tmux answers, and the state it leaves.
//!
//! `outcome_parts` runs a pane whose program switches its terminal to raw mode,
//! writes the input and a device status query, and then stores what
//! comes back in a file. The answer to that last query shows that all
//! of the input was parsed. The outcome is what the program got back,
//! the pane's screen with its attributes, and a list of formats (cursor,
//! modes, region, tabs, title, name, path). `like_3_8` wants the same
//! outcome from /usr/bin/tmux and from this build.
//!
//! The order tests attach a control client and check where a
//! notification shows next to the %output of the same input.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use super::harness::{self, TmuxTestHarness};

const T: Duration = Duration::from_secs(5);

/// The answer to the device status query that ends every input.
const DONE: &[u8] = b"\x1b[0n";

/// The formats an outcome holds, one per line.
const FORMATS: &[&str] = &[
    "cursor=#{cursor_x},#{cursor_y}",
    "cursor_flag=#{cursor_flag}",
    "insert=#{insert_flag}",
    "keypad=#{keypad_cursor_flag},#{keypad_flag}",
    "wrap=#{wrap_flag}",
    "origin=#{origin_flag}",
    "mouse=#{mouse_standard_flag},#{mouse_button_flag},#{mouse_any_flag},#{mouse_utf8_flag},#{mouse_sgr_flag}",
    "alternate=#{alternate_on}",
    "region=#{scroll_region_upper},#{scroll_region_lower}",
    "tabs=#{pane_tabs}",
    "title=#{pane_title}",
    "name=#{window_name}",
    "path=#{pane_path}",
    "shape=#{cursor_shape},#{cursor_blinking},#{cursor_very_visible}",
    "colour=#{cursor_colour}",
    "keys=#{pane_key_mode}",
    "progress=#{pane_pb_state},#{pane_pb_progress}",
    // The times themselves differ from run to run.
    "command=#{pane_command_running},#{pane_command_status},#{?pane_last_prompt_time,prompt,},#{?pane_command_start_time,start,},#{?pane_command_end_time,end,}",
];

/// What an input left behind.
#[derive(Debug, Eq, PartialEq)]
struct Outcome {
    /// What the pane's program read back, without the last answer.
    replies: String,
    /// The formats in `FORMATS`.
    state: Vec<String>,
    /// The pane with its attributes (capture-pane -e).
    screen: String,
}

/// Runs the input in a pane of a server started from `bin`, after the
/// `setup` commands. The input is written in parts with a pause after
/// each but the last, so that what the server does between reads (a
/// theme update) is part of the outcome.
fn outcome_parts(bin: &Path, setup: &[&[&str]], parts: &[&[u8]]) -> Outcome {
    let dir = tempfile::tempdir().expect("temp dir");
    let (out, go) = (dir.path().join("out"), dir.path().join("go"));
    let mut cats = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        let file = dir.path().join(format!("input{i}"));
        let mut data = part.to_vec();
        if i == parts.len() - 1 {
            data.extend_from_slice(b"\x1b[5n");
        }
        std::fs::write(&file, &data).expect("write input");
        cats.push(format!("cat {}", file.display()));
    }
    let command = format!(
        "sh -c 'stty raw -echo; while [ ! -e {} ]; do sleep 0.01; done; {}; exec dd bs=1 of={} 2>/dev/null'",
        go.display(),
        cats.join("; sleep 0.3; "),
        out.display()
    );

    let mut h = TmuxTestHarness::with_bin(bin);
    h.new_session()
        .args(["-n", "main", "-x", "40", "-y", "10", &command])
        .run()
        .assert_success();
    h.wait_ready(T);
    // A fixed name, because the automatic one depends on timing.
    for args in [
        &["set", "-g", "automatic-rename", "off"][..],
        &["set", "-g", "status", "off"],
    ]
    .iter()
    .chain(setup)
    {
        h.cmd().args(*args).run().assert_success();
    }
    std::fs::write(&go, b"").expect("write go");

    let start = Instant::now();
    let replies = loop {
        let got = std::fs::read(&out).unwrap_or_default();
        if got.ends_with(DONE) {
            break got[..got.len() - DONE.len()].to_vec();
        }
        assert!(
            start.elapsed() < T,
            "no answer to the last query, got {:?}",
            got.escape_ascii().to_string()
        );
        std::thread::sleep(Duration::from_millis(10));
    };

    let state = h
        .cmd()
        .args(["display-message", "-p", &FORMATS.join("\n")])
        .run()
        .stdout_lines();
    let screen = h
        .cmd()
        .args(["capture-pane", "-p", "-e"])
        .run()
        .stdout_str()
        .escape_debug()
        .to_string();
    h.kill_server();
    Outcome {
        replies: replies.escape_ascii().to_string(),
        state,
        screen,
    }
}

/// Wants the same outcome from tmux 3.8 and from this build.
fn like_3_8(setup: &[&[&str]], input: &[u8]) {
    parts_like_3_8(setup, &[input]);
}

/// As `like_3_8` for input written in parts with pauses.
fn parts_like_3_8(setup: &[&[&str]], parts: &[&[u8]]) -> Outcome {
    let want = outcome_parts(Path::new("/usr/bin/tmux"), setup, parts);
    let got = outcome_parts(&harness::server_bin(), setup, parts);
    assert!(want == got, "differs\n3.8:  {want:#?}\nthis: {got:#?}");
    got
}

macro_rules! like_3_8 {
    ($($(#[$attr:meta])* $test:ident => $input:expr,)*) => {
        $(
            #[test]
            $(#[$attr])*
            fn $test() {
                like_3_8(&[], $input);
            }
        )*
    };
}

like_3_8! {
    sgr_attributes_like_3_8 =>
        b"\x1b[1;3;4;5;7;8;9mA\x1b[0m \x1b[21mB\x1b[22;23;24;25;27;28;29mC\x1b[m \x1b[2;6mD\x1b[m",
    sgr_colours_like_3_8 =>
        b"\x1b[31;42mD\x1b[39;49mE \x1b[91;102mF\x1b[m \x1b[38;5;200;48;5;17mG\x1b[m \x1b[38;2;1;2;3;48;2;4;5;6mH\x1b[m",
    sgr_colon_forms_like_3_8 =>
        b"\x1b[4:3mI\x1b[4:0mJ \x1b[4:1mA\x1b[4:2mB\x1b[4:4mC\x1b[4:5mD\x1b[4:9mE\x1b[m \x1b[38:2::10:20:30mK\x1b[m\x1b[38:2:10:20:30mL\x1b[m\x1b[48:5:99mM\x1b[m",
    sgr_underline_colour_and_overline_like_3_8 =>
        b"\x1b[4;58;5;3mN\x1b[59mO\x1b[58:2::1:2:3mP\x1b[58;2;9;8;7mQ\x1b[m \x1b[53mR\x1b[55mS",
    sgr_broken_parameters_like_3_8 =>
        b"\x1b[38;5mS\x1b[m\x1b[38;2;1mT\x1b[m\x1b[1;;3mU\x1b[m\x1b[38;5;999mV\x1b[m\x1b[38;2;300;1;1mW\x1b[m\x1b[4:mX\x1b[m\x1b[38:2mY\x1b[m\x1b[38:5:mZ",
    modes_set_like_3_8 =>
        b"\x1b[?1h\x1b=\x1b[4h\x1b[?6h\x1b[?7l\x1b[?25l\x1b[?1000h\x1b[?1006h\x1b[?1004h\x1b[?2004h\x1b[?12hx",
    modes_reset_like_3_8 =>
        b"\x1b[?1h\x1b=\x1b[4h\x1b[?6h\x1b[?7l\x1b[?25l\x1b[?1000h\x1b[?1006h\x1b[?1004h\x1b[?2004h\x1b[?12h\
          \x1b[?1l\x1b>\x1b[4l\x1b[?6l\x1b[?7h\x1b[?25h\x1b[?1000l\x1b[?1006l\x1b[?1004l\x1b[?2004l\x1b[?12lx",
    several_modes_in_one_sequence_like_3_8 => b"\x1b[?1;6;1002;1005hx\x1b[?6;1005l",
    mouse_modes_replace_each_other_like_3_8 => b"\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1005h",
    mouse_modes_reset_together_like_3_8 => b"\x1b[?1003h\x1b[?1006h\x1b[?1001l",
    column_mode_clears_like_3_8 => b"abc\r\ndef\x1b[?3hX\x1b[5;5H\x1b[41m\x1b[?3lY",
    cursor_very_visible_like_3_8 => b"\x1b[34l",
    cursor_very_visible_off_like_3_8 => b"\x1b[34l\x1b[34h",
    cursor_style_like_3_8 => b"\x1b[3 q",
    cursor_style_steady_like_3_8 => b"\x1b[6 q",
    extended_keys_like_3_8 => b"\x1b[>4;1m",
    extended_keys_two_like_3_8 => b"\x1b[>4;2m",
    extended_keys_off_like_3_8 => b"\x1b[>4;2m\x1b[>4n",
    titles_like_3_8 => b"\x1b]0;hello\x07one \x1b]2;with ST\x1b\\two",
    a_title_that_is_not_utf8_like_3_8 => b"\x1b]2;good\x07\x1b]2;b\xffad\x07x",
    the_title_stack_like_3_8 =>
        b"\x1b]2;one\x07\x1b[22;0t\x1b]2;two\x07\x1b[22;2t\x1b]2;three\x07\x1b[23;0t\x1b[23;2t\x1b[23;0t",
    the_title_stack_ignores_icons_like_3_8 => b"\x1b]2;one\x07\x1b[22;1t\x1b]2;two\x07\x1b[23;1t",
    a_path_like_3_8 => b"\x1b]7;file:///tmp/some where\x07x",
    size_reports_like_3_8 => b"\x1b[18t\x1b[19t\x1b[14t\x1b[16t\x1b[15t",
    window_operations_skip_their_arguments_like_3_8 => b"\x1b[3;5;5t\x1b[8;10;10t\x1b[9;1t\x1b[1t\x1b[18t\x1b[4;1tx",
    device_attributes_like_3_8 => b"\x1b[c\x1b[0c\x1b[>c\x1b[1c",
    cursor_reports_like_3_8 => b"\x1b[3;7H\x1b[6nab\x1b[6n\x1b[7n",
    // 3.8 keeps a tab as one cell and tmux-rs as spaces (Track 3), so
    // the tab cases report the cursor and then erase the line.
    tab_stops_like_3_8 =>
        b"\x1b[3g\x1b[5G\x1bH\x1b[12G\x1bH\r\t\x1b[6n\t\x1b[6n\t\x1b[6n\x1b[Z\x1b[6n\x1b[Z\x1b[6n\x1b[2Z\x1b[6n\x1b[2K",
    a_tab_stop_cleared_like_3_8 => b"\x1b[9G\x1b[g\x1b[0g\r\t\x1b[6n\x1b[2K",
    tabs_at_the_edge_like_3_8 =>
        b"\x1b[39G\t\x1b[6n\r\x1b[Z\x1b[6n\x1b[100Z\x1b[6n\x1b[40G\x1bH\x1b[6n\x1b[2K",
    tabs_over_text_like_3_8 => b"abcdefghijkl\r\tX\x1b[4G\x1b[ZY",
    // Tabs as cells. A tab over cells that look empty is one cell.
    #[ignore = "tabs as cells (run 27)"]
    a_tab_over_empty_cells_like_3_8 => b"a\tb\tc",
    #[ignore = "tabs as cells (run 27)"]
    a_tab_first_in_a_line_like_3_8 => b"\tx\r\n\t\ty",
    #[ignore = "tabs as cells (run 27)"]
    a_tab_over_spaces_with_a_background_like_3_8 => b"\x1b[41m        \x1b[0m\r\tX",
    #[ignore = "tabs as cells (run 27)"]
    a_tab_over_cleared_cells_with_a_background_like_3_8 => b"\x1b[41m\x1b[K\x1b[0m\tX\ty",
    a_tab_over_spaces_of_two_kinds_like_3_8 => b"\x1b[41m    \x1b[0m\r\tX\r\n  \x1b[1m  \x1b[0m\r\tY",
    #[ignore = "tabs as cells (run 27)"]
    a_tab_after_styled_text_like_3_8 => b"\x1b[1;31;44ma\tb\x1b[0m\tc",
    #[ignore = "tabs as cells (run 27)"]
    a_tab_over_a_tab_like_3_8 => b"\tZ\r\tY\r\n\t\tZ\r\ta",
    #[ignore = "tabs as cells (run 27)"]
    a_tab_at_the_last_columns_like_3_8 => b"\x1b[38G\ta\r\n\x1b[39G\tb\r\n\x1b[40G\tc\r\n\x1b[33G\td",
    #[ignore = "tabs as cells (run 27)"]
    a_tab_of_twenty_columns_like_3_8 => b"\x1b[3g\x1b[21G\x1bH\r\tX\ty",
    #[ignore = "tabs as cells (run 27)"]
    a_tab_of_thirty_two_columns_like_3_8 => b"\x1b[3g\x1b[33G\x1bH\r\tX",
    a_tab_wider_than_a_cell_holds_like_3_8 => b"\x1b[3g\tX",
    text_over_the_start_of_a_tab_like_3_8 => b"\tZ\rA",
    text_over_the_middle_of_a_tab_like_3_8 => b"\tZ\x1b[4GA",
    text_over_the_end_of_a_tab_like_3_8 => b"\tZ\x1b[8GA",
    text_over_two_tabs_like_3_8 => b"\t\tZ\x1b[6Gabcdef",
    a_wide_character_into_a_tab_like_3_8 => "\tZ\x1b[4G\u{4e2d}\r\n\tZ\r\u{4e2d}\r\n\tZ\x1b[7G\u{4e2d}".as_bytes(),
    a_tab_over_wide_characters_like_3_8 => "\u{4e2d}\u{4e2d}\u{4e2d}\u{4e2d}\u{4e2d}\r\tX".as_bytes(),
    #[ignore = "tabs as cells (run 27)"]
    a_combining_character_after_a_tab_like_3_8 => "\t\u{301}a\te\u{301}\tx".as_bytes(),
    #[ignore = "tabs as cells (run 27)"]
    characters_inserted_in_a_tab_like_3_8 => b"\tZ\x1b[3G\x1b[2@\r\n\tZ\r\x1b[@\r\n\tZ\x1b[8G\x1b[3@",
    #[ignore = "tabs as cells (run 27)"]
    characters_deleted_in_a_tab_like_3_8 => b"\tZ\x1b[3G\x1b[2P\r\n\tZ\r\x1b[P\r\n\t\tZ\x1b[8G\x1b[3P",
    #[ignore = "tabs as cells (run 27)"]
    characters_erased_in_a_tab_like_3_8 => b"\tZ\x1b[3G\x1b[2X\r\n\tZ\r\x1b[X\r\n\t\tZ\x1b[7G\x1b[4X",
    #[ignore = "tabs as cells (run 27)"]
    a_line_erased_inside_a_tab_like_3_8 => b"\tZ\x1b[4G\x1b[K\r\n\tZ\x1b[4G\x1b[1K\r\n\t\tZ\x1b[12G\x1b[41m\x1b[K",
    #[ignore = "tabs as cells (run 27)"]
    the_screen_erased_inside_a_tab_like_3_8 => b"\tA\r\n\tB\r\n\tC\x1b[2;4H\x1b[J\x1b[1;4H\x1b[1J",
    #[ignore = "tabs as cells (run 27)"]
    tabs_that_reach_the_edge_like_3_8 => b"\t\t\t\t\tX\tY\tZ",
    #[ignore = "tabs as cells (run 27)"]
    tabs_in_a_line_that_wraps_like_3_8 => b"0123456789012345678901234567890123456\tX\tYZ\tW",
    a_tab_in_insert_mode_like_3_8 => b"abc\r\x1b[4h\tX\r\tY\x1b[4l",
    #[ignore = "tabs as cells (run 27)"]
    a_tab_with_wrap_off_like_3_8 => b"\x1b[?7l\x1b[36G\tX\tYZ",
    #[ignore = "tabs as cells (run 27)"]
    a_repeat_after_a_tab_like_3_8 => b"\t\x1b[3bx\r\na\t\x1b[2b",
    #[ignore = "tabs as cells (run 27)"]
    a_tab_on_the_alternate_screen_like_3_8 => b"main\t1\x1b[?1049h\talt\tX\x1b[?1049l\t2",
    #[ignore = "tabs as cells (run 27)"]
    a_backspace_into_a_tab_like_3_8 => b"\t\x08X\r\n\t\x08\x08\x08Y\tZ",
    #[ignore = "tabs as cells (run 27)"]
    a_tab_after_a_reverse_tab_like_3_8 => b"\t\t\x1b[Z\tX\x1b[2Z\tY",
    #[ignore = "tabs as cells (run 27)"]
    lines_inserted_and_deleted_with_tabs_like_3_8 => b"\tA\r\n\tB\r\n\tC\x1b[2;1H\x1b[L\x1b[3;1H\x1b[M\x1b[S\x1b[2T",
    #[ignore = "tabs as cells (run 27)"]
    a_tab_in_a_scroll_region_like_3_8 => b"\x1b[2;4r\x1b[4;1H\ta\n\tb\n\tc\n\td\x1b[r",
    a_scroll_region_like_3_8 =>
        b"1\r\n2\r\n3\r\n4\r\n5\x1b[2;4r\x1b[2;1H\x1bM\x1b[4;1H\nx\x1b[S\x1b[2T\x1b[4;1H\x1bDy\x1bEz",
    a_region_out_of_range_like_3_8 => b"\x1b[5;2r\x1b[3;99rx\x1b[r",
    inserts_and_deletes_like_3_8 =>
        b"abcdef\x1b[3G\x1b[2@\x1b[6G\x1b[P\r\nabcdef\x1b[2G\x1b[2X\r\n1\r\n2\r\n3\x1b[4;1H\x1b[L\x1b[5;1H\x1b[2M",
    insert_mode_like_3_8 => b"abcdef\x1b[3G\x1b[4hXY\x1b[4lZ",
    repeat_like_3_8 => b"x\x1b[3b\r\ny\x1b[C\x1b[2b\r\nz\x1b[100b",
    repeat_in_the_line_drawing_set_like_3_8 => b"\x1b(0q\x1b[2b\x1b(Bq\x1b[2b \x1b)0\x0eq\x0f\x1b[2b",
    the_alignment_test_like_3_8 => b"abc\x1b[2;3r\x1b[5;5H\x1b#8",
    a_full_reset_like_3_8 => b"abc\x1b[31m\x1b[4h\x1b[?6h\x1b[2;3r\x1b[3g\x1b(0\x1bcxq\r\n\t\x1b[6n\x1b[2K",
    line_drawing_like_3_8 => b"\x1b(0lqk\x1b(B lqk \x1b)0\x0elqk\x0flqk \x1b)B\x0eq\x0f",
    saved_cursor_like_3_8 => b"\x1b[5;5H\x1b[31m\x1b(0\x1b7\x1b[H\x1b[0m\x1b(BA\x1b8q\x1b[H\x1b[s\x1b[3;3H\x1b[uB",
    saved_origin_mode_like_3_8 => b"\x1b[2;5r\x1b[?6h\x1b7\x1b[?6l\x1b8\x1b[HX",
    the_alternate_screen_like_3_8 => b"main\x1b[?1049h\x1b[31mALT\x1b[?1049lx",
    the_alternate_screen_stays_like_3_8 => b"main\x1b[?47hALT",
    the_alternate_screen_without_cursor_like_3_8 => b"main\x1b[?1047hALT\x1b[?1047lx\x1b[?47h\x1b[?47h1\x1b[?47l\x1b[?47l2",
    the_cursor_colour_like_3_8 => b"\x1b]12;red\x07\x1b]12;?\x07\x1b]12;?\x1b\\",
    the_cursor_colour_reset_like_3_8 => b"\x1b]12;#102030\x07\x1b]112\x07\x1b]12;?\x07",
    a_cursor_colour_that_is_no_colour_like_3_8 => b"\x1b]12;nonsense\x07\x1b]112;x\x07x",
    hyperlinks_like_3_8 =>
        b"\x1b]8;id=a;http://one\x1b\\link\x1b]8;;\x1b\\ plain \x1b]8;;http://two\x07x\x1b]8;;\x07 \x1b]8;id=a:id=b;http://bad\x07y",
    a_passthrough_that_is_off_like_3_8 => b"\x1bPtmux;\x1b\x1b[31m\x1b\\after",
    strings_that_are_ignored_like_3_8 => b"\x1bP1;2|data\x1b\\a\x1b^private\x1b\\b\x1bXsos\x1b\\c\x1b]999;what\x07d\x1b]x\x07e",
    // 23 parameters are the most a sequence may have.
    too_many_parameters_like_3_8 =>
        b"\x1b[1;2;3;4;5;6;7;8;9;10;11;12;13;14;15;16;17;18;19;20;21;22;23;24;25mA\x1b[m\x1b[1;2;3;4;5;6;7;8;9;10;11;12;13;14;15;16;17;18;19;20;21;22;23;31mB\x1b[m\x1b[1;2;3;4;5;6;7;8;9;10;11;12;13;14;15;16;17;18;19;20;21;22;32mC",
    numbers_that_are_too_large_like_3_8 => b"\x1b[99999999999;1HA\x1b[2;2147483648HB\x1b[3;2147483647HC",
    too_many_intermediates_like_3_8 => b"\x1b[1   !pA\x1b[ \"#$pB\x1b(((((0C",
    a_sequence_that_is_cancelled_like_3_8 => b"\x1b[1\x18mA\x1b[31\x1amB\x1b]2;no\x18C\x1b[3\x1b[32mD",
    private_markers_in_the_wrong_place_like_3_8 => b"\x1b[1<2mA\x1b[1?hB\x1b[:1mC\x1b[?mD",
    controls_inside_a_sequence_like_3_8 => b"\x1b[3\x08;5HA\x1b[\r2CB\x1b\nC",
    bytes_that_are_not_utf8_like_3_8 => b"a\xffb\xe2\x82c\xe2\x82\xacd\xc0\x80e\xf0\x9f\x98f",
    wide_and_combined_like_3_8 => "a\u{1f600}b e\u{301}c \u{65e5}\u{672c}".as_bytes(),
    c0_controls_like_3_8 => b"ab\x08\x08\x08X\x07\x00\x0bY\x0cZ\x7f\x1f!",
    linefeed_mode_like_3_8 => b"ab\x1b[20hc\nd\x1b[20le\nf",
    erases_like_3_8 =>
        b"abcdef\r\nabcdef\r\nabcdef\x1b[2;3H\x1b[K\x1b[3;3H\x1b[1K\x1b[1;4H\x1b[41m\x1b[2K\x1b[5;1Hxxx\x1b[4;2H\x1b[J\x1b[2;2H\x1b[1J",
    erase_with_history_like_3_8 => b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\r\n10\r\n11\r\n12\x1b[3J\x1b[3;1Jx",
    moves_like_3_8 =>
        b"\x1b[5;5HA\x1b[2AB\x1b[3BC\x1b[10CD\x1b[4DE\x1b[2EF\x1b[1FG\x1b[20GH\x1b[3dI\x1b[2;2fJ\x1b[`K\x1b[5aL\x1b[2eM\x1b[99;99HN",
    // After a full line the cursor waits past the last column.
    moves_after_a_full_line_like_3_8 =>
        b"0123456789012345678901234567890123456789\x1b[CA\r\n0123456789012345678901234567890123456789\x1b[DB\r\n0123456789012345678901234567890123456789\x1b[AC\r\n\n0123456789012345678901234567890123456789\x1b[BD\x1b[6n",
    moves_with_origin_mode_like_3_8 => b"\x1b[3;6r\x1b[?6h\x1b[1;1HA\x1b[9;1HB\x1b[2dC\x1b[?6lD",
}

/// A program asks whether a mode is set (DECRQM) and gets 1 for set, 2
/// for reset, 4 for column mode, 0 for a mode tmux does not know.
#[test]
fn modes_are_reported_like_3_8() {
    let ask = |modes: &[u32]| {
        modes
            .iter()
            .map(|m| format!("\x1b[?{m}$p"))
            .collect::<String>()
            .into_bytes()
    };
    let all = [
        1, 3, 6, 7, 12, 25, 47, 1047, 1049, 1000, 1002, 1003, 1004, 1005, 1006, 2004, 2026, 2031,
        9999,
    ];
    like_3_8(&[], &ask(&all));

    let mut set = b"\x1b[?1;6;12;1000;1004;1005;1006;2004h\x1b[?7;25l\x1b[?1049h".to_vec();
    set.extend(ask(&all));
    like_3_8(&[], &set);
    let mut mouse = b"\x1b[?1002h".to_vec();
    mouse.extend(ask(&[1000, 1002, 1003]));
    mouse.extend(b"\x1b[?1003h");
    mouse.extend(ask(&[1000, 1002, 1003]));
    like_3_8(&[], &mouse);

    // The ANSI modes: only insert mode is known.
    like_3_8(
        &[],
        b"\x1b[4$p\x1b[4h\x1b[4$p\x1b[20$p\x1b[$p\x1b[0$p\x1b[?$p\x1b[4;20$p",
    );
}

/// Cursor blinking is reported from what the program set, and before
/// that from the cursor-style option.
#[test]
fn cursor_blinking_is_reported_like_3_8() {
    like_3_8(
        &[&["set", "-g", "cursor-style", "blinking-bar"]],
        b"\x1b[?12$p",
    );
    like_3_8(&[&["set", "-g", "cursor-style", "bar"]], b"\x1b[?12$p");
    like_3_8(
        &[&["set", "-g", "cursor-style", "blinking-bar"]],
        b"\x1b[2 q\x1b[?12$p\x1b[1 q\x1b[?12$p\x1b[?12l\x1b[?12$p",
    );
}

/// A program asks for the cursor style (DECRQSS) and gets the DECSCUSR
/// number: what it set, or else the cursor-style option. Other settings
/// get the answer for a query that is not recognised.
#[test]
fn the_cursor_style_is_reported_like_3_8() {
    like_3_8(&[], b"\x1bP$q q\x1b\\");
    like_3_8(
        &[],
        b"\x1b[3 q\x1bP$q q\x1b\\\x1b[4 q\x1bP$q q\x1b\\\x1b[1 q\x1bP$q q\x1b\\",
    );
    like_3_8(
        &[],
        b"\x1b[6 q\x1b[?12h\x1bP$q q\x1b\\\x1b[0 q\x1bP$q q\x1b\\",
    );
    like_3_8(
        &[&["set", "-g", "cursor-style", "blinking-underline"]],
        b"\x1bP$q q\x1b\\",
    );
    like_3_8(
        &[],
        b"\x1bP$qm\x1b\\\x1bP$q\x1b\\\x1bP$q qx\x1b\\\x1bP$x\x1b\\\x1bP1$q q\x1b\\",
    );
}

/// The default cursor style also gives blinking back to the option.
#[test]
fn the_default_cursor_style_forgets_blinking_like_3_8() {
    like_3_8(
        &[&["set", "-g", "cursor-style", "blinking-bar"]],
        b"\x1b[?12l\x1b[?12$p\x1b[0 q\x1b[?12$p",
    );
}

/// A program asks whether colours are dark or light (`CSI ? 996 n`) and
/// is told from the pane's background colour, when one is known.
#[test]
fn the_theme_is_reported_like_3_8() {
    assert_eq!(parts_like_3_8(&[], &[b"\x1b[?996n"]).replies, "");
    let dark = parts_like_3_8(&[], &[b"\x1b]11;#000000\x07\x1b[?996n"]);
    assert_eq!(dark.replies, "\\x1b[?997;1n");
    let light = parts_like_3_8(&[], &[b"\x1b]11;#ffffff\x07\x1b[?996n\x1b[?997n\x1b[996n"]);
    assert_eq!(light.replies, "\\x1b[?997;2n");
    like_3_8(&[&["set", "-g", "window-style", "bg=white"]], b"\x1b[?996n");
    like_3_8(
        &[&["set", "-g", "window-style", "bg=colour17"]],
        b"\x1b[?996n",
    );
}

/// With mode 2031 a program is told when the theme changes, and only
/// then.
#[test]
fn theme_updates_are_sent_like_3_8() {
    let got = parts_like_3_8(
        &[],
        &[
            b"\x1b[?2031h\x1b[?2031$p\x1b]11;#ffffff\x07",
            b"a\x1b]11;#fffffe\x07",
            b"b\x1b]11;#000000\x07",
            b"c\x1b[?2031l\x1b]11;#ffffff\x07",
            b"d",
        ],
    );
    assert_eq!(got.replies, "\\x1b[?2031;1$y\\x1b[?997;2n\\x1b[?997;1n");
    // A change of the window's style is one too.
    parts_like_3_8(
        &[&["set", "-g", "window-style", "bg=black"]],
        &[b"\x1b[?2031h", b"a"],
    );
}

/// With set-titles style options off, a title is not taken.
#[test]
fn a_title_that_is_not_allowed_like_3_8() {
    like_3_8(
        &[&["set", "-g", "allow-set-title", "off"]],
        b"\x1b]2;title\x07\x1bkname\x1b\\x",
    );
}

/// Titles, paths and names from a program are cleaned: a backslash is
/// doubled, `#(` cannot start a command, and text with control
/// characters or broken UTF-8 is not taken.
#[test]
fn titles_and_names_are_cleaned_like_3_8() {
    like_3_8(&[], b"\x1b]2;back\\slash\x07x");
    like_3_8(&[], b"\x1b]2;a#(date)b ##( #[fg=red]\x07x");
    like_3_8(&[], b"\x1b]2;good\x07\x1b]2;with\x7fdel\x07x");
    like_3_8(&[], b"\x1b_apc #(date) \\\x1b\\x");
    like_3_8(
        &[],
        b"\x1b]7;/a\\b#(date)\x07\x1b]7;/b\xffad\x07\x1b]7;\x07x",
    );
    let on: &[&[&str]] = &[&["set", "-g", "allow-rename", "on"]];
    like_3_8(on, b"\x1bkna\\me #(date)\x1b\\x");
}

/// An APC string is a title only when titles are allowed.
#[test]
fn an_apc_title_that_is_not_allowed_like_3_8() {
    like_3_8(
        &[&["set", "-g", "allow-set-title", "off"]],
        b"\x1b_apc title\x1b\\x",
    );
}

/// A string longer than input-buffer-size is dropped, and a larger
/// limit lets it through.
#[test]
fn the_input_buffer_size_limits_a_string_like_3_8() {
    let mut title = b"\x1b]2;".to_vec();
    title.extend(std::iter::repeat_n(b'x', 1_048_600));
    title.extend(b"\x07x");
    let state = |setup: &[&[&str]]| {
        parts_like_3_8(setup, &[&title])
            .state
            .into_iter()
            .find(|l| l.starts_with("title="))
            .unwrap()
            .len()
    };
    assert!(state(&[]) < 100);
    assert!(state(&[&["set", "-s", "input-buffer-size", "2097152"]]) > 1_048_600);
}

/// A program reports its progress with OSC 9;4, as a state and a
/// percentage.
#[test]
fn the_progress_bar_like_3_8() {
    for input in [
        &b"\x1b]9;4;1;50\x07x"[..],
        b"\x1b]9;4;1;50\x07\x1b]9;4;2\x07x",
        b"\x1b]9;4;1;50\x07\x1b]9;4;3;70\x07x",
        b"\x1b]9;4;4;100\x1b\\x",
        b"\x1b]9;4;1;50\x07\x1b]9;4;0\x07x",
        b"\x1b]9;4;1;50\x07\x1b]9;4;2;\x07x",
        b"\x1b]9;4;1;50\x07\x1bcx",
    ] {
        like_3_8(&[], input);
    }
    // Forms that are not taken.
    like_3_8(
        &[],
        b"\x1b]9;4\x07\x1b]9;4;\x07\x1b]9;4;5;1\x07\x1b]9;4;1;101\x07\x1b]9;4;1;5x\x07\x1b]9;5;1;1\x07\x1b]9;41;1\x07\x1b]9;4;1x\x07\x1b]9;4;1;1000\x07x",
    );
}

/// A shell's marks (OSC 133): a prompt, the start of a command's output
/// and its end with the exit status.
#[test]
fn shell_marks_like_3_8() {
    for input in [
        &b"\x1b]133;A\x07$ "[..],
        b"\x1b]133;N\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07out",
        b"\x1b]133;A\x07$ ls\r\n\x1b]133;C\x07out\r\n\x1b]133;D;3\x07",
        b"\x1b]133;C\x07\x1b]133;D\x07",
        b"\x1b]133;C\x07\x1b]133;D;\x07",
        b"\x1b]133;C\x07\x1b]133;D;0;aid=5\x07",
        b"\x1b]133;C\x07\x1b]133;D;err=2\x07",
        b"\x1b]133;C\x07\x1b]133;D;300\x07",
        b"\x1b]133;C\x07\x1b]133;D;x\x07",
        b"\x1b]133;C\x07\x1b]133;D;255;k=v\x1b\\",
        b"\x1b]133;D;7\x07\x1b]133;C\x07",
        b"\x1b]133;P;k=s\x07> \x1b]133;I\x07\x1b]133;P;k=i\x07\x1b]133;Z\x07\x1b]133\x07x",
    ] {
        like_3_8(&[], input);
    }
}

/// The title stack keeps ten titles.
#[test]
fn the_title_stack_is_limited_like_3_8() {
    let mut input = Vec::new();
    for i in 0..12 {
        input.extend(format!("\x1b]2;title {i}\x07\x1b[22;0t").into_bytes());
    }
    for _ in 0..11 {
        input.extend(b"\x1b[23;0t");
    }
    like_3_8(&[], &input);
}

/// allow-rename is off by default, so the screen rename sequence is
/// ignored.
#[test]
fn a_rename_that_is_not_allowed_like_3_8() {
    like_3_8(&[], b"\x1b]2;title\x07\x1bkname\x1b\\x");
}

/// With allow-rename on the sequence names the window, and an empty
/// name gives the window back to automatic-rename.
#[test]
fn a_rename_like_3_8() {
    let on: &[&[&str]] = &[&["set", "-g", "allow-rename", "on"]];
    like_3_8(on, b"\x1bknew name\x1b\\x");
    like_3_8(on, b"\x1bkfirst\x1b\\\x1bk\x1b\\x");
    like_3_8(on, b"\x1bkb\xffad\x1b\\x");
}

/// extended-keys off ignores the request, always keeps mode 1.
#[test]
fn extended_keys_with_the_option_off_like_3_8() {
    like_3_8(&[&["set", "-s", "extended-keys", "off"]], b"\x1b[>4;2mx");
}

#[test]
fn extended_keys_with_the_option_always_like_3_8() {
    like_3_8(
        &[&["set", "-s", "extended-keys", "always"]],
        b"\x1b[>4;2m\x1b[>4nx",
    );
}

/// With the alternate-screen option off the screen does not switch.
#[test]
fn the_alternate_screen_that_is_off_like_3_8() {
    like_3_8(
        &[&["set", "-g", "alternate-screen", "off"]],
        b"main\x1b[?1049hALT\x1b[?1049lx",
    );
}

/// The palette is set and reset by OSC 4 and 104, and a full reset
/// forgets it.
#[test]
fn the_palette_like_3_8() {
    like_3_8(&[], b"\x1b]4;1;#102030;2;blue\x07\x1b[31mA\x1b[32mB\x1b]104;1\x07\x1b[31mC\x1b]4;300;red\x07\x1b]4;1;nonsense\x07D");
    like_3_8(&[], b"\x1b]4;1;#102030\x07\x1b]104\x07\x1b[31mA");
    like_3_8(&[], b"\x1b]4;1;#102030\x07\x1bc\x1b[31mA");
}

/// A palette entry that was set is answered with its number, several in
/// one sequence, also above the first eight.
#[test]
fn palette_entries_are_reported_like_3_8() {
    like_3_8(&[], b"\x1b]4;1;#102030\x07\x1b]4;1;?\x07\x1b]4;1;?\x1b\\");
    like_3_8(&[], b"\x1b]4;1;#102030;200;rgb:01/02/03;1;?;200;?;7;?\x07x");
    like_3_8(
        &[],
        b"\x1b]4;1;?;x;?\x07\x1b]4;1;#102030;1;?;1;#000000\x07\x1b[31mA",
    );
}

/// The default colours are set, asked for and reset.
#[test]
fn the_default_colours_like_3_8() {
    like_3_8(
        &[],
        b"\x1b]10;#112233\x07\x1b]11;#445566\x1b\\\x1b]10;?\x07\x1b]11;?\x1b\\x",
    );
    like_3_8(&[], b"\x1b]10;#112233\x07\x1b]11;#445566\x07\x1b]110\x07\x1b]111\x07\x1b]10;?\x07\x1b]11;?\x07x");
    like_3_8(&[], b"\x1b]10;nonsense\x07\x1b]110;x\x07x");
}

/// The clipboard is answered from the newest paste buffer when
/// get-clipboard says so (the default), and not at all when it is off
/// or there is no buffer.
#[test]
fn the_clipboard_is_answered_from_a_buffer_like_3_8() {
    let on: &[&str] = &["set", "-s", "set-clipboard", "on"];
    let buffer: &[&str] = &["set-buffer", "inner"];
    let input = b"\x1b]52;c;?\x07\x1b]52;;?\x1b\\\x1b]52;pq;?\x07";
    let got = parts_like_3_8(&[on, buffer], &[input]);
    assert_eq!(
        got.replies,
        "\\x1b]52;c;aW5uZXI=\\x07\\x1b]52;;aW5uZXI=\\x1b\\\\\\x1b]52;p;aW5uZXI=\\x07"
    );
    assert_eq!(parts_like_3_8(&[on], &[input]).replies, "");
    let off: &[&str] = &["set", "-s", "get-clipboard", "off"];
    assert_eq!(parts_like_3_8(&[on, buffer, off], &[input]).replies, "");
    // set-clipboard must be on for a program to use OSC 52 at all.
    assert_eq!(parts_like_3_8(&[buffer], &[input]).replies, "");
}

/// What a pane's program gets back when its server has a client whose
/// terminal is a tmux 3.8 pane: the server under test (`bin`) is attached
/// from a pane of an outer 3.8 server, which answers what the inner
/// server asks its terminal. Returns the answers and the inner server's
/// newest buffer.
fn nested_replies(
    bin: &Path,
    inner: &[&[&str]],
    outer: &[&[&str]],
    input: &[u8],
) -> (String, String) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (file, out, go) = (
        dir.path().join("input"),
        dir.path().join("out"),
        dir.path().join("go"),
    );
    let mut data = input.to_vec();
    data.extend_from_slice(b"\x1b[5n");
    std::fs::write(&file, &data).expect("write input");
    let command = format!(
        "sh -c 'stty raw -echo; while [ ! -e {} ]; do sleep 0.01; done; cat {}; exec dd bs=1 of={} 2>/dev/null'",
        go.display(),
        file.display(),
        out.display()
    );

    let mut h = TmuxTestHarness::with_bin(bin);
    h.new_session()
        .args(["-n", "main", "-x", "40", "-y", "10", &command])
        .run()
        .assert_success();
    h.wait_ready(T);
    for args in [&["set", "-g", "automatic-rename", "off"][..]]
        .iter()
        .chain(inner)
    {
        h.cmd().args(*args).run().assert_success();
    }

    let mut terminal = TmuxTestHarness::with_bin(harness::reference_bin());
    let attach = format!(
        "env TERM=tmux-256color {} -S {} attach",
        bin.display(),
        h.socket_path()
    );
    terminal
        .new_session()
        .args(["-x", "60", "-y", "20", &attach])
        .run()
        .assert_success();
    for args in outer {
        terminal.cmd().args(*args).run().assert_success();
    }
    h.wait_for("#{session_attached}", |v| v == "1", T);
    // The client's own questions to its terminal are answered first.
    std::thread::sleep(Duration::from_millis(500));
    std::fs::write(&go, b"").expect("write go");

    let start = Instant::now();
    let replies = loop {
        let got = std::fs::read(&out).unwrap_or_default();
        if got.ends_with(DONE) {
            break got[..got.len() - DONE.len()].to_vec();
        }
        assert!(
            start.elapsed() < T,
            "no answer to the last query, got {:?}",
            got.escape_ascii().to_string()
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let buffer = h.cmd().args(["show-buffer"]).run().stdout_str();
    terminal.kill_server();
    h.kill_server();
    (replies.escape_ascii().to_string(), buffer)
}

/// Wants the same answers and buffer from tmux 3.8 and from this build,
/// both attached to a 3.8 terminal.
fn nested_like_3_8(inner: &[&[&str]], outer: &[&[&str]], input: &[u8]) -> (String, String) {
    let want = nested_replies(Path::new("/usr/bin/tmux"), inner, outer, input);
    let got = nested_replies(&harness::server_bin(), inner, outer, input);
    assert!(want == got, "differs\n3.8:  {want:?}\nthis: {got:?}");
    got
}

/// A palette entry the program did not set is asked from the terminal,
/// and the answers after it wait for it.
#[test]
fn a_palette_entry_is_asked_from_the_terminal_like_3_8() {
    let outer: &[&[&str]] = &[&["set", "-g", "pane-colours[5]", "#102030"]];
    let (replies, _) = nested_like_3_8(&[], outer, b"\x1b]4;5;?\x07\x1b[6n\x1b]4;5;?\x1b\\");
    assert_eq!(
        replies,
        "\\x1b]4;5;rgb:1010/2020/3030\\x07\\x1b[1;1R\\x1b]4;5;rgb:1010/2020/3030\\x1b\\\\"
    );
}

/// A terminal that does not answer is given up after half a second, and
/// what waited is sent then.
#[test]
fn a_request_without_an_answer_is_given_up_like_3_8() {
    let (replies, _) = nested_like_3_8(&[], &[], b"\x1b]4;6;?\x07\x1b[6n");
    assert_eq!(replies, "\\x1b[1;1R");
}

/// With get-clipboard on request the terminal is asked for its
/// clipboard, and with both a buffer is made of the answer too.
#[test]
fn the_clipboard_is_asked_from_the_terminal_like_3_8() {
    let on: &[&str] = &["set", "-s", "set-clipboard", "on"];
    let outer: &[&[&str]] = &[on, &["set-buffer", "outer"]];
    let input = b"\x1b]52;c;?\x07\x1b[6n";

    let request: &[&str] = &["set", "-s", "get-clipboard", "request"];
    let (replies, buffer) = nested_like_3_8(&[on, request], outer, input);
    assert_eq!(replies, "\\x1b]52;;b3V0ZXI=\\x07\\x1b[1;1R");
    assert_eq!(buffer, "");

    let both: &[&str] = &["set", "-s", "get-clipboard", "both"];
    let (replies, buffer) = nested_like_3_8(&[on, both], outer, input);
    assert_eq!(replies, "\\x1b]52;;b3V0ZXI=\\x07\\x1b[1;1R");
    assert_eq!(buffer, "outer");
}

/// A control client for the order tests, read on a thread.
struct Control {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
}

impl Control {
    fn attach(bin: &Path, tmux: &TmuxTestHarness) -> Self {
        let mut child = Command::new(bin)
            .args(["-S", tmux.socket_path(), "-C", "attach"])
            .env("TERM", "screen")
            .env_remove("TMUX")
            .env("LANG", "C.UTF-8")
            .env_remove("LC_ALL")
            .env_remove("LC_CTYPE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("failed to spawn control client");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let control = Self {
            child,
            stdin,
            lines: rx,
        };
        control.until(|l| l.starts_with("%end"));
        control
    }

    /// Lines until one matches, which is included. Panics on timeout.
    fn until(&self, pred: impl Fn(&str) -> bool) -> Vec<String> {
        let start = Instant::now();
        let mut out = Vec::new();
        loop {
            match self.lines.recv_timeout(T.saturating_sub(start.elapsed())) {
                Ok(line) => {
                    let done = pred(&line);
                    out.push(line);
                    if done {
                        return out;
                    }
                }
                Err(RecvTimeoutError::Timeout) => panic!("timed out, got:\n{}", out.join("\n")),
                Err(RecvTimeoutError::Disconnected) => {
                    panic!("client exited, got:\n{}", out.join("\n"))
                }
            }
        }
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = self.stdin.flush();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The lines a control client gets for `input`, up to the output of the
/// text "END" that follows it. The pane prints the input in one write.
fn control_lines(bin: &Path, input: &[u8]) -> Vec<String> {
    let dir = tempfile::tempdir().expect("temp dir");
    let (file, go) = (dir.path().join("input"), dir.path().join("go"));
    std::fs::write(&file, input).expect("write input");
    let command = format!(
        "sh -c 'stty raw -echo; while [ ! -e {} ]; do sleep 0.01; done; cat {}; sleep 0.3; printf END; exec sleep 1000'",
        go.display(),
        file.display(),
    );
    let mut h = TmuxTestHarness::with_bin(bin);
    h.new_session()
        .args(["-n", "main", "-x", "40", "-y", "10", &command])
        .run()
        .assert_success();
    h.wait_ready(T);
    for args in [
        ["set", "-g", "automatic-rename", "off"],
        ["set", "-g", "allow-rename", "on"],
    ] {
        h.cmd().args(args).run().assert_success();
    }
    let control = Control::attach(bin, &h);
    std::fs::write(&go, b"").expect("write go");
    let lines = control.until(|l| l.starts_with("%output") && l.ends_with("END"));
    drop(control);
    h.kill_server();
    lines
        .into_iter()
        .filter(|l| !l.starts_with("%session") && !l.starts_with("%client"))
        .collect()
}

/// Where notifications show next to the output that caused them, as
/// tmux 3.8 orders them.
fn order_like_3_8(input: &[u8]) -> Vec<String> {
    let want = control_lines(Path::new("/usr/bin/tmux"), input);
    let got = control_lines(&harness::server_bin(), input);
    assert!(want == got, "differs\n3.8:  {want:#?}\nthis: {got:#?}");
    got
}

/// A rename in the middle of output shows after the output of the read
/// it came in.
#[test]
fn a_rename_shows_after_its_output_like_3_8() {
    let lines = order_like_3_8(b"one\x1bkfirst\x1b\\two\x1bksecond\x1b\\three");
    let renames: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.starts_with("%window-renamed"))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(renames.len(), 2, "{lines:#?}");
    let output = lines.iter().position(|l| l.starts_with("%output")).unwrap();
    assert!(output < renames[0], "{lines:#?}");
}

/// Titles, bells and paths in the middle of output leave the output
/// lines as they are.
#[test]
fn titles_and_bells_between_output_like_3_8() {
    order_like_3_8(b"one\x1b]2;title\x07two\x07three\x1b]7;file:///tmp\x07four");
}
