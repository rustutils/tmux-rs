//! The net for styles: what `style_parse` accepts and what a style does
//! when drawn, checked against tmux 3.8.
//!
//! `parsed_like_3_8` sets a style option to each input on 3.8 and on this
//! build and wants the same outcome (accepted, or the same error).
//! `drawn_like_3_8` draws status lines made of `#[...]` styles on both,
//! each attached in a pane of an outer 3.8 server, and wants the same
//! screen with its styles (see `output_path::screen_like_3_8`). No keys
//! are sent: the panes run a program that prints and sleeps.

use harness::TmuxTestHarness;

use super::harness;
use super::output_path::{nested_screen_of, screen_like_3_8, screen_of_like_3_8};

/// The outcome of `set -g status-style <input>` for every input on a
/// server run from `bin`: whether it was accepted and the error.
fn parse_outcomes(bin: &std::path::Path, inputs: &[String]) -> Vec<String> {
    let mut tmux = TmuxTestHarness::with_bin(bin);
    tmux.new_session()
        .args(["-d", "sleep 1000"])
        .run()
        .assert_success();
    let out = inputs
        .iter()
        .map(|input| {
            let r = tmux.cmd().args(["set", "-g", "status-style", input]).run();
            format!("{input:?}: {} {}", r.success(), r.stderr_str().trim())
        })
        .collect();
    tmux.kill_server();
    out
}

/// Every input gets the same outcome from 3.8 and from this build.
fn parsed_like_3_8(inputs: &[&str]) {
    let inputs: Vec<String> = inputs.iter().map(|s| (*s).to_string()).collect();
    let want = parse_outcomes(&harness::reference_bin(), &inputs);
    let got = parse_outcomes(&harness::server_bin(), &inputs);
    for (w, g) in want.iter().zip(&got) {
        assert_eq!(w, g, "3.8 and this build differ");
    }
}

/// The status lines `lines` (at most five) draw as on 3.8. The status
/// line style is set first, because 3.8's default is a theme colour.
fn drawn_like_3_8(name: &str, lines: &[&str]) {
    drawn_with_like_3_8(name, "fg=white,bg=black", lines);
}

/// As `drawn_like_3_8`, with `status_style` as the status-style option.
fn drawn_with_like_3_8(name: &str, status_style: &str, lines: &[&str]) {
    assert!((1..=5).contains(&lines.len()));
    let count = lines.len().to_string();
    let keys: Vec<String> = (0..lines.len())
        .map(|i| format!("status-format[{i}]"))
        .collect();
    let mut setup: Vec<Vec<&str>> = vec![
        vec![
            "set",
            "-g",
            "status",
            if lines.len() == 1 { "on" } else { &count },
        ],
        vec!["set", "-g", "status-style", status_style],
    ];
    for (key, line) in keys.iter().zip(lines) {
        setup.push(vec!["set", "-g", key, line]);
    }
    let setup: Vec<&[&str]> = setup.iter().map(Vec::as_slice).collect();
    // The status lines are the last rows: each must show something, or
    // the setup did not take.
    let want = nested_screen_of(&harness::reference_bin(), "printf zero", &setup);
    for row in &want[want.len() - lines.len()..] {
        assert!(!row.is_empty(), "{name}: an empty status line on 3.8");
    }
    screen_like_3_8(name, &setup);
}

/// Inputs every build of 3.5a's parser knows.
const PARSED: &[&str] = &[
    "",
    "default",
    "fg=red",
    "bg=#ff00ff",
    "fg=colour100,bg=color7",
    "fg=nosuch",
    "fg=",
    "fg=-1",
    "fg=256",
    "fg=colour256",
    "fg=#12345",
    "bogus",
    "bold,nobold",
    "bold italics",
    ",, bold ,",
    "FG=RED,BG=Blue",
    "us=red",
    "us=nosuch",
    "acs",
    "none",
    "no",
    "nobogus",
    "range=left",
    "range=left|1",
    "range=right",
    "range=pane|%1",
    "range=pane|1",
    "range=pane|%",
    "range=pane|%x",
    "range=window|3",
    "range=window|",
    "range=window",
    "range=window|x",
    "range=session|$2",
    "range=session|2",
    "range=control|9",
    "range=control|10",
    "range=control|",
    "range=user|x",
    "range=user|",
    "range=nosuch",
    "range=",
    "norange",
    "list=on",
    "list=focus",
    "list=left-marker",
    "list=right-marker",
    "list=x",
    "list=",
    "nolist",
    "align=left",
    "align=centre",
    "align=right",
    "align=absolute-centre",
    "align=middle",
    "align=",
    "noalign",
    "fill=red",
    "fill=",
    "fill=nosuch",
    "link=https://example.com",
    "link=",
    "nolink",
    "ignore",
    "noignore",
    "push-default",
    "pop-default",
    "set-default",
    "fg=red\nbg=blue",
    "#{?1,fg=red,bogus}",
];

#[test]
fn styles_parse_like_3_8() {
    parsed_like_3_8(PARSED);
}

#[test]
fn a_long_word_parses_like_3_8() {
    let long = format!("fg={}", "x".repeat(300));
    let fits = format!("{}bold", ",".repeat(300));
    parsed_like_3_8(&[&long, &fits, &"a".repeat(255), &"a".repeat(256)]);
}

/// The keywords 3.8 added for themes and scrollbars.
#[test]
fn new_keywords_of_3_8_parse_like_3_8() {
    parsed_like_3_8(&[
        "dim=50%",
        "dim=50",
        "dim=101",
        "dim=",
        "width=3",
        "width=50%",
        "width=101%",
        "width=%",
        "pad=2",
        "pad=-1",
        "pad=",
        "width=4294967295",
        "width=4294967296",
        "noattr",
        "NOATTR",
        "noattr,bold",
        "dim=50%,fg=red",
    ]);
}

/// The new keywords inside `#[]` do not spoil the rest of the style.
/// In a status line they draw nothing themselves, in 3.8 too.
#[test]
fn new_keywords_draw_like_3_8() {
    drawn_like_3_8(
        "new keywords",
        &[
            "#[dim=50%,fg=red]a#[width=3 bg=blue]b#[pad=1,bold]c#[noattr]d#[none]e",
            "#[noattr,italics]a#[dim=101,fg=green]b#[width=x]c",
        ],
    );
}

/// A copy mode selection over styled text with `mode_style`: 3.8 keeps
/// the text's attributes unless the style says noattr, and its colours
/// where the style's are default.
fn selection_like_3_8(name: &str, mode_style: &str) {
    screen_of_like_3_8(
        name,
        r#"printf "\033[1;31mbold red\033[0m plain \033[4;44munder\033[0m end""#,
        &[
            &["set", "-g", "mode-style", mode_style],
            &["copy-mode"],
            &["send", "-X", "start-of-line"],
            &["send", "-X", "begin-selection"],
            &["send", "-X", "end-of-line"],
        ],
    );
}

#[test]
fn a_selection_keeps_attributes_like_3_8() {
    selection_like_3_8("colours", "bg=yellow,fg=black");
}

#[test]
fn a_selection_with_noattr_like_3_8() {
    selection_like_3_8("noattr", "noattr,bg=yellow,fg=black");
}

#[test]
fn a_selection_with_default_colours_like_3_8() {
    selection_like_3_8("default colours", "bg=yellow");
}

#[test]
fn a_selection_with_attributes_like_3_8() {
    selection_like_3_8("attributes", "reverse");
}

#[test]
fn colours_draw_like_3_8() {
    drawn_like_3_8(
        "colours",
        &[
            "#[fg=red]a#[bg=blue]b#[fg=colour100]c#[bg=#ff0000]d#[fg=brightgreen]e#[fg=default]f#[bg=terminal]g#[fg=Red,BG=Yellow]h",
            "#[fg=#00ff00]a#[bg=colour255]b#[fg=200]c#[us=red,underscore]d#[us=default]e#[fg=lightblue]f#[bg=darkred]g",
            "#[fg=-1]a#[fg=256]b#[fg=colour256]c#[fg=#12345]d#[fg=]e#[bg=nosuch]f#[fill=nosuch]g",
        ],
    );
}

#[test]
fn attributes_draw_like_3_8() {
    drawn_like_3_8(
        "attributes",
        &[
            "#[bold]a#[dim]b#[italics]c#[underscore]d#[blink]e#[reverse]f#[hidden]g#[strikethrough]h#[overline]i",
            "#[double-underscore]a#[none]b#[curly-underscore]c#[none]d#[dotted-underscore]e#[none]f#[dashed-underscore]g#[none]h#[bright]i",
            "#[bold,italics]a#[nobold]b#[noitalics reverse]c#[none]d#[BOLD]e#[,, italics ,]f",
            "#[acs]aq#[none]b#[underline]c#[noblink]d#[nonsuch]e#[no]f#[nolink]g",
        ],
    );
}

#[test]
fn defaults_draw_like_3_8() {
    drawn_like_3_8(
        "defaults",
        &[
            "#[fg=red,bg=blue]a#[default]b#[fg=green push-default]c#[default]d#[pop-default]e#[default]f",
            "#[bold,fg=red set-default]a#[none]b#[default]c#[pop-default]d#[default]e",
        ],
    );
}

#[test]
fn defaults_with_a_status_style_draw_like_3_8() {
    drawn_with_like_3_8(
        "status style",
        "fg=red,bg=blue,bold",
        &["a#[default]b#[fg=green]c#[none]d#[default]e#[fg=default]f"],
    );
}

#[test]
fn fill_and_align_draw_like_3_8() {
    drawn_like_3_8(
        "fill and align",
        &[
            "#[fill=red]a#[noalign]b#[align=right fill=default]c",
            "#[align=nonsense]a#[align=]b#[fill=bad]c#[align=centre]d",
            "#[align=absolute-centre]x#[align=left]y",
        ],
    );
}

#[test]
fn bad_styles_draw_like_3_8() {
    let long = format!("#[{}]a#[fg=red]b", "x".repeat(300));
    drawn_like_3_8(
        "bad styles",
        &[
            "#[fg=red,bogus]a#[bg=blue foo]b#[range=pane|x]c#[range=window]d",
            "#[range=user|]e#[list=bad]f#[range=control|10]g#[fg=green]h",
            "#[FG=RED]a#[Fg=Blue]b#[ALIGN=RIGHT]c",
            &long,
        ],
    );
}

#[test]
fn ignore_draws_like_3_8() {
    drawn_like_3_8(
        "ignore",
        &["#[ignore]#[fg=red]a#[noignore]#[fg=blue]b#[ignore fg=green]c"],
    );
}
