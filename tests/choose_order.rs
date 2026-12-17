//! The order of the choose modes (choose-tree, choose-client,
//! choose-buffer) against tmux 3.8: -O, -r, the O and r keys, the sort
//! shown in the title, and the tree mode's swap keys.
//!
//! Each line's -F text is a marker such as `[W:name]`, and the outcome is
//! the markers in the order the mode drew them, with the "(sort: ...)" of
//! the title. Every case runs through the overlays net (a client attached
//! in a pane of an outer 3.8 server) on 3.8 and on this build, and wants
//! the same markers and the same screen, styles included (since run 70,
//! ENG-465: the tree mode drew differently from 3.8 when this net was
//! written). Client names are terminals numbered differently in each run,
//! so the client cases compare their markers by width or by the rank of
//! the names, and their screens with digit runs masked. Panes run sleep,
//! never a shell.

use crate::choose_modes::{LOOK, NO_MOVE_TABLE, mask_numbers};
use crate::harness;
use crate::overlays::{Case, Keys, PLAIN, Pause, Resize, Run, Second, Step, outcome};

/// What the client's mode shows: the markers in order and the sort of
/// the title (empty when the title shows none).
#[derive(Debug, PartialEq)]
struct View {
    items: Vec<String>,
    sort: String,
    answer: String,
}

/// Reads the markers and the title's sort from a screen, without its
/// escape sequences.
fn view(screen: &[String], answer: &str) -> View {
    let mut items = Vec::new();
    let mut sort = String::new();
    for row in screen {
        let row = strip_escapes(row);
        let mut rest = row.as_str();
        while let Some(start) = rest.find('[') {
            let after = &rest[start + 1..];
            let marked = ["S:", "W:", "P:", "C:", "B:"]
                .iter()
                .any(|m| after.starts_with(m));
            match after.find(']') {
                Some(end) if marked => {
                    items.push(after[..end].to_string());
                    rest = &after[end + 1..];
                }
                _ => rest = after,
            }
        }
        if let Some(start) = row.find("(sort: ") {
            let end = row[start..].find(')').map_or(row.len(), |e| start + e + 1);
            sort = row[start..end].to_string();
        }
    }
    clients_by_width_or_rank(&mut items, &sort);
    View {
        items,
        sort,
        answer: answer.to_string(),
    }
}

/// Takes escape sequences (CSI and the character set ones) out of a
/// captured row.
fn strip_escapes(row: &str) -> String {
    let mut out = String::new();
    let mut chars = row.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some('(' | ')') => {
                chars.next();
            }
            _ => {}
        }
    }
    out
}

/// Client names are terminals, numbered differently in each run, so
/// a client's marker ("C:width name") becomes its width when the order
/// does not look at names (size, creation, activity, order). For the
/// others, which sort by name or fall back to it, it becomes the rank of
/// its name ("n0" is the smallest), which shows whether the names are in
/// order.
fn clients_by_width_or_rank(items: &mut [String], sort: &str) {
    let mut names: Vec<String> = items
        .iter()
        .filter_map(|i| {
            i.strip_prefix("C:")?
                .split_once(' ')
                .map(|(_, n)| n.to_string())
        })
        .collect();
    names.sort();
    for item in items.iter_mut() {
        let Some((width, name)) = item.strip_prefix("C:").and_then(|i| i.split_once(' ')) else {
            continue;
        };
        let by_client = ["size", "creation", "activity", "order"]
            .iter()
            .any(|o| sort.contains(o));
        *item = if !by_client {
            let rank = names.iter().position(|n| n == name).unwrap_or(0);
            format!("C:n{rank}")
        } else {
            format!("C:{width}")
        };
    }
}

/// Runs a case on 3.8 and this build, wants the same view and the same
/// screen, and returns the view. `TMUX_NET_SHOW=1` prints 3.8's view.
fn order_like_3_8(case: Case<'_>) -> View {
    compared(case, false)
}

/// [`order_like_3_8`] for a case that shows client names, whose screens
/// are compared with digit runs masked. The mode starts on the client
/// with the smallest name, which depends on the terminal numbers of the
/// run, so the screens are compared only when both runs give the names
/// the same order (the widths in name order are the same).
fn clients_order_like_3_8(case: Case<'_>) -> View {
    compared(case, true)
}

/// The widths of the clients drawn on `screen`, in the order of their
/// names.
fn widths_by_name(screen: &[String]) -> Vec<String> {
    let mut clients: Vec<(String, String)> = screen
        .iter()
        .flat_map(|row| {
            let row = strip_escapes(row);
            row.split("[C:")
                .skip(1)
                .filter_map(|m| {
                    let (width, name) = m.split_once(']')?.0.split_once(' ')?;
                    Some((name.to_string(), width.to_string()))
                })
                .collect::<Vec<_>>()
        })
        .collect();
    clients.sort();
    clients.into_iter().map(|(_, width)| width).collect()
}

/// Runs `case` after the choose modes net's LOOK (a plain theme and
/// every mode style set, as 3.8's defaults are theme colours, ENG-147)
/// and without 3.8's move key table (floating panes).
fn compared(case: Case<'_>, masked: bool) -> View {
    let setup: Vec<&[&str]> = LOOK
        .iter()
        .chain([NO_MOVE_TABLE].iter())
        .chain(case.setup)
        .copied()
        .collect();
    let case = Case {
        setup: &setup,
        ..case
    };
    let want = outcome(&harness::reference_bin(), &case);
    let want_view = view(&want.screen, &want.answer);
    if std::env::var_os("TMUX_NET_SHOW").is_some() {
        eprintln!("3.8: {want_view:?}");
    }
    let got = outcome(&harness::server_bin(), &case);
    let got_view = view(&got.screen, &got.answer);
    assert_eq!(
        want_view,
        got_view,
        "differs from 3.8, this build drew:\n{}",
        got.screen.join("\n")
    );
    if masked && widths_by_name(&want.screen) != widths_by_name(&got.screen) {
        return want_view;
    }
    let screen = |lines: &[String]| -> Vec<String> {
        if masked {
            lines.iter().map(|l| mask_numbers(l)).collect()
        } else {
            lines.to_vec()
        }
    };
    assert_eq!(
        screen(&want.screen),
        screen(&got.screen),
        "the screen differs from 3.8, 3.8 drew:\n{}\nthis build drew:\n{}",
        want.screen.join("\n"),
        got.screen.join("\n")
    );
    want_view
}

/// The tree's line text: a marker for a session, window or pane.
const TREE_FORMAT: &str = "[#{?pane_format,P:#{session_name}.#{window_index}.#{pane_title},#{?window_format,W:#{session_name}.#{window_name},S:#{session_name}}}]";

/// Sessions and windows whose order by index, name and creation all
/// differ. The first session ("0", window main) gets a window "b"; then
/// "zed" (windows "y" and "a") and "alpha" (window "m"). Every window
/// has two panes with titles in reverse order of their index, so the
/// pane orders differ from the window orders. The first pane's output (which
/// sets its window's activity) is let through before the other windows are
/// made.
const TREE: &[&[&str]] = &[
    &["run-shell", "sleep 0.3"],
    &["new-window", "-d", "-n", "b", "sleep 1000"],
    &["new-session", "-d", "-s", "zed", "-n", "y", "sleep 1000"],
    &["new-window", "-d", "-t", "zed", "-n", "a", "sleep 1000"],
    &["new-session", "-d", "-s", "alpha", "-n", "m", "sleep 1000"],
    &["split-window", "-d", "-t", "0:0", "sleep 1000"],
    &["split-window", "-d", "-t", "0:1", "sleep 1000"],
    &["split-window", "-d", "-t", "zed:0", "sleep 1000"],
    &["split-window", "-d", "-t", "zed:1", "sleep 1000"],
    &["split-window", "-d", "-t", "alpha:0", "sleep 1000"],
    &["select-pane", "-t", "0:0.0", "-T", "two"],
    &["select-pane", "-t", "0:0.1", "-T", "one"],
    &["select-pane", "-t", "0:1.0", "-T", "two"],
    &["select-pane", "-t", "0:1.1", "-T", "one"],
    &["select-pane", "-t", "zed:0.0", "-T", "two"],
    &["select-pane", "-t", "zed:0.1", "-T", "one"],
    &["select-pane", "-t", "zed:1.0", "-T", "two"],
    &["select-pane", "-t", "zed:1.1", "-T", "one"],
    &["select-pane", "-t", "alpha:0.0", "-T", "two"],
    &["select-pane", "-t", "alpha:0.1", "-T", "one"],
    &["select-pane", "-t", "0:0.0"],
];

/// choose-tree with `flags`, everything expanded, then `keys`.
fn tree_like_3_8(flags: &[&str], keys: &[&str]) -> View {
    let mut open = vec!["choose-tree", "-t", "0:0.0", "-F", TREE_FORMAT];
    open.extend_from_slice(flags);
    let steps = vec![
        Resize(120, 90),
        Run(open.leak()),
        Pause(200),
        Keys(&["M-+"]),
        Keys(keys.to_vec().leak()),
        Pause(200),
    ];
    order_like_3_8(Case {
        setup: TREE,
        steps: steps.leak(),
        ..PLAIN
    })
}

#[test]
fn tree_by_default_like_3_8() {
    let v = tree_like_3_8(&[], &[]);
    assert_eq!(v.sort, "(sort: index)");
    assert!(v.items.len() >= 15, "{v:?}");
}

/// A rebuild keeps the scroll position (3.8): in a terminal of 12 rows
/// without a preview, up from the last line, then everything expanded
/// again, which builds the tree again.
#[test]
fn tree_rebuilt_keeps_its_scroll_like_3_8() {
    let open = ["choose-tree", "-N", "-t", "0:0.0", "-F", TREE_FORMAT];
    let steps = vec![
        Resize(120, 12),
        Run(open.to_vec().leak()),
        Pause(200),
        Keys(&["M-+", "G", "k", "k", "k", "k", "k", "k"]),
        Keys(&["M-+"]),
        Pause(200),
    ];
    let v = order_like_3_8(Case {
        setup: TREE,
        steps: steps.leak(),
        ..PLAIN
    });
    assert_ne!(v.items.first().map(String::as_str), Some("S:0"), "{v:?}");
}

/// choose-tree -O `order`, and reversed.
fn tree_by(order: &str) {
    let v = tree_like_3_8(&["-O", order], &[]);
    assert_eq!(v.sort, format!("(sort: {order})"));
    tree_like_3_8(&["-O", order, "-r"], &[]);
}

#[test]
fn tree_by_index_like_3_8() {
    tree_by("index");
}

#[test]
fn tree_by_name_like_3_8() {
    tree_by("name");
}

#[test]
fn tree_by_activity_like_3_8() {
    tree_by("activity");
}

#[test]
fn tree_by_z_like_3_8() {
    tree_by("z");
}

#[test]
fn tree_by_creation_like_3_8() {
    tree_by("creation");
}

#[test]
fn tree_by_size_like_3_8() {
    tree_by("size");
}

#[test]
fn tree_by_order_like_3_8() {
    tree_by("order");
}

#[test]
fn tree_keys_cycle_the_order_like_3_8() {
    tree_like_3_8(&[], &["O", "O"]);
    tree_like_3_8(&[], &["O", "O", "O", "O"]);
    tree_like_3_8(&[], &["r"]);
    tree_like_3_8(&["-O", "creation"], &["O"]);
    tree_like_3_8(&["-O", "name", "-r"], &["r", "O"]);
}

/// Two sessions with the same name order as index order but activity
/// in the other order: "late" is made first, then "early", and "late"
/// gets a key later.
#[test]
fn tree_by_activity_of_sessions_like_3_8() {
    let setup: &[&[&str]] = &[
        &["new-session", "-d", "-s", "late", "-n", "w1", "sleep 1000"],
        &["split-window", "-d", "-t", "late:0", "sleep 1000"],
        &["new-session", "-d", "-s", "early", "-n", "w2", "sleep 1000"],
        &["split-window", "-d", "-t", "early:0", "sleep 1000"],
        &["split-window", "-d", "-t", "0:0", "sleep 1000"],
    ];
    let steps: &[Step<'_>] = &[
        Resize(120, 90),
        Pause(1100),
        Run(&["send-keys", "-t", "late:0.0", "x"]),
        Run(&["switch-client", "-c", "CLIENT", "-t", "late"]),
        Pause(1100),
        Run(&["switch-client", "-c", "CLIENT", "-t", "0"]),
        Run(&[
            "choose-tree",
            "-t",
            "0:0.0",
            "-F",
            TREE_FORMAT,
            "-O",
            "activity",
        ]),
        Pause(200),
        Keys(&["M-+"]),
        Pause(200),
    ];
    order_like_3_8(Case {
        setup,
        steps,
        ..PLAIN
    });
}

/// The client line's marker.
const CLIENT_FORMAT: &str = "[C:#{client_width} #{client_name}]";

/// choose-client on two clients (the first larger) with `flags`, then
/// `keys`.
fn clients_like_3_8(flags: &[&str], keys: &[&str]) -> View {
    let mut open = vec!["choose-client", "-t", "0:0.0", "-F", CLIENT_FORMAT];
    open.extend_from_slice(flags);
    let steps = vec![
        Second,
        Pause(1100),
        Resize(90, 30),
        Run(open.leak()),
        Pause(200),
        Keys(keys.to_vec().leak()),
        Pause(200),
    ];
    clients_order_like_3_8(Case {
        steps: steps.leak(),
        ..PLAIN
    })
}

/// choose-client -O `order`, and reversed.
fn clients_by(order: &str) {
    let v = clients_like_3_8(&["-O", order], &[]);
    assert_eq!(v.items.len(), 2, "{v:?}");
    clients_like_3_8(&["-O", order, "-r"], &[]);
}

#[test]
fn clients_by_default_like_3_8() {
    let v = clients_like_3_8(&[], &[]);
    assert_eq!(v.sort, "(sort: name)");
}

#[test]
fn clients_by_name_like_3_8() {
    clients_by("name");
}

#[test]
fn clients_by_size_like_3_8() {
    clients_by("size");
}

#[test]
fn clients_by_creation_like_3_8() {
    clients_by("creation");
}

#[test]
fn clients_by_activity_like_3_8() {
    clients_by("activity");
}

#[test]
fn clients_by_index_like_3_8() {
    clients_by("index");
}

#[test]
fn clients_keys_cycle_the_order_like_3_8() {
    clients_like_3_8(&[], &["O"]);
    clients_like_3_8(&[], &["O", "O", "O"]);
    clients_like_3_8(&[], &["r"]);
}

/// Buffers made in the order b, c, a, with sizes 20, 3 and 9.
const BUFFERS: &[&[&str]] = &[
    &["set-buffer", "-b", "b", "twenty characters..."],
    &["set-buffer", "-b", "c", "abc"],
    &["set-buffer", "-b", "a", "nine char"],
];

/// choose-buffer with `flags`, then `keys`.
fn buffers_like_3_8(flags: &[&str], keys: &[&str]) -> View {
    let mut open = vec!["choose-buffer", "-t", "0:0.0", "-F", "[B:#{buffer_name}]"];
    open.extend_from_slice(flags);
    let steps = vec![
        Resize(90, 30),
        Run(open.leak()),
        Pause(200),
        Keys(keys.to_vec().leak()),
        Pause(200),
    ];
    order_like_3_8(Case {
        setup: BUFFERS,
        steps: steps.leak(),
        ..PLAIN
    })
}

/// choose-buffer -O `order`, and reversed.
fn buffers_by(order: &str) {
    let v = buffers_like_3_8(&["-O", order], &[]);
    assert_eq!(v.items.len(), 3, "{v:?}");
    buffers_like_3_8(&["-O", order, "-r"], &[]);
}

#[test]
fn buffers_by_default_like_3_8() {
    let v = buffers_like_3_8(&[], &[]);
    assert_eq!(v.sort, "(sort: creation)");
}

#[test]
fn buffers_by_creation_like_3_8() {
    buffers_by("creation");
}

#[test]
fn buffers_by_name_like_3_8() {
    buffers_by("name");
}

#[test]
fn buffers_by_size_like_3_8() {
    buffers_by("size");
}

#[test]
fn buffers_by_activity_like_3_8() {
    buffers_by("activity");
}

#[test]
fn buffers_keys_cycle_the_order_like_3_8() {
    buffers_like_3_8(&[], &["O"]);
    buffers_like_3_8(&[], &["O", "O", "O"]);
    buffers_like_3_8(&[], &["r"]);
}

/// customize-mode has no sort: its title shows none.
#[test]
fn customize_mode_shows_no_sort_like_3_8() {
    let steps: &[Step<'_>] = &[
        Resize(120, 90),
        Run(&["customize-mode", "-t", "0:0.0"]),
        Pause(300),
    ];
    let v = order_like_3_8(Case { steps, ..PLAIN });
    assert_eq!(v.sort, "");
}

/// The windows of the first session as index:name, after `keys` in
/// choose-tree sorted by `order`, with the window "b" (index 1) chosen
/// first. Window 2 is "c".
fn swap_like_3_8(order: &str, keys: &[&str]) -> View {
    let setup: &[&[&str]] = &[
        &["new-window", "-d", "-n", "b", "sleep 1000"],
        &["new-window", "-d", "-n", "c", "sleep 1000"],
        &["new-session", "-d", "-s", "other", "-n", "o", "sleep 1000"],
    ];
    let open = vec![
        "choose-tree",
        "-w",
        "-t",
        "0:0.0",
        "-F",
        TREE_FORMAT,
        "-O",
        order,
    ];
    let steps = vec![
        Resize(120, 90),
        Run(open.leak()),
        Pause(200),
        Keys(&["Down"]),
        Keys(keys.to_vec().leak()),
        Pause(300),
    ];
    order_like_3_8(Case {
        setup,
        steps: steps.leak(),
        ask: "#{W:#{window_index}#{window_name},} #{window_index}",
        ..PLAIN
    })
}

#[test]
fn swap_keys_move_a_window_like_3_8() {
    let v = swap_like_3_8("index", &["S-Down"]);
    assert_ne!(v.answer, "0main,1b,2c, 0", "{v:?}");
    swap_like_3_8("index", &["J"]);
    swap_like_3_8("index", &["S-Up"]);
    swap_like_3_8("index", &["K"]);
    swap_like_3_8("index", &["K", "K"]);
    swap_like_3_8("index", &["J", "J", "J"]);
}

#[test]
fn swap_keys_refused_when_the_order_would_move_like_3_8() {
    swap_like_3_8("name", &["S-Down"]);
    swap_like_3_8("name", &["K"]);
    swap_like_3_8("creation", &["J"]);
}

/// Swaps in the full tree, where a window's panes are lines between
/// windows. Every window has two panes (3.8 shows the pane of a window
/// with one, this build does not, ENG-401), so End and Up reach the same
/// line on both: End then Up twice is window c, five times window b.
#[test]
fn swap_keys_over_panes_like_3_8() {
    let setup: &[&[&str]] = &[
        &["new-window", "-d", "-n", "b", "sleep 1000"],
        &["new-window", "-d", "-n", "c", "sleep 1000"],
        &["split-window", "-d", "-t", "0:0", "sleep 1000"],
        &["split-window", "-d", "-t", "0:1", "sleep 1000"],
        &["split-window", "-d", "-t", "0:2", "sleep 1000"],
    ];
    let to_c: &[&str] = &["End", "Up", "Up"];
    let to_b: &[&str] = &["End", "Up", "Up", "Up", "Up", "Up"];
    for (to, key) in [(to_c, "K"), (to_c, "J"), (to_b, "K"), (to_b, "J")] {
        let steps = vec![
            Resize(120, 90),
            Run(&["choose-tree", "-t", "0:0.0", "-F", TREE_FORMAT]),
            Pause(200),
            Keys(&["M-+"]),
            Keys(to),
            Keys(vec![key].leak()),
            Pause(300),
        ];
        let v = order_like_3_8(Case {
            setup,
            steps: steps.leak(),
            ask: "#{W:#{window_index}#{window_name},} #{window_index}",
            ..PLAIN
        });
        assert_eq!(v.items.len(), 10, "{v:?}");
    }
}
