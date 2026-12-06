//! The order of the choose modes (choose-tree, choose-client,
//! choose-buffer) against tmux 3.8: -O, -r, the O and r keys, the sort
//! shown in the title, and the tree mode's swap keys.
//!
//! The tree mode draws its lines differently in 3.8 (ENG-401), so the
//! screens are not compared. Each line's -F text is a marker such as
//! `[W:name]`, and the outcome is the markers in the order the mode drew
//! them, with the "(sort: ...)" of the title. Every case runs through the
//! overlays net (a client attached in a pane of an outer 3.8 server) on
//! 3.8 and on this build. Panes run sleep, never a shell.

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
    let answer = normalise_clients(answer, &mut items);
    View {
        items,
        sort,
        answer,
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

/// Client names differ between runs: an answer that starts with the
/// clients' names in the server's order ("CLIENTS a,b,|rest") names
/// them c0, c1 and so on in the items and the rest of the answer.
fn normalise_clients(answer: &str, items: &mut [String]) -> String {
    let Some(list) = answer.strip_prefix("CLIENTS ") else {
        return answer.to_string();
    };
    let (names, rest) = list.split_once('|').unwrap_or((list, ""));
    let mut rest = rest.to_string();
    for (i, name) in names.split(',').filter(|n| !n.is_empty()).enumerate() {
        let short = format!("c{i}");
        for item in items.iter_mut() {
            *item = item.replace(name, &short);
        }
        rest = rest.replace(name, &short);
    }
    rest
}

/// Runs a case on 3.8 and this build, wants the same view, and returns
/// it. `TMUX_NET_SHOW=1` prints 3.8's view.
fn order_like_3_8(case: Case<'_>) -> View {
    let want = outcome(&harness::reference_bin(), &case);
    let want = view(&want.screen, &want.answer);
    if std::env::var_os("TMUX_NET_SHOW").is_some() {
        eprintln!("3.8: {want:?}");
    }
    let got = outcome(&harness::server_bin(), &case);
    let got_view = view(&got.screen, &got.answer);
    assert_eq!(
        want,
        got_view,
        "differs from 3.8, this build drew:\n{}",
        got.screen.join("\n")
    );
    want
}

/// The tree's line text: a marker for a session, window or pane.
const TREE_FORMAT: &str = "[#{?pane_format,P:#{session_name}.#{window_index}.#{pane_title},#{?window_format,W:#{session_name}.#{window_name},S:#{session_name}}}]";

/// Sessions and windows whose order by index, name and creation all
/// differ. The first session ("0", window main) gets a window "b"; then
/// "zed" (windows "y" and "a") and "alpha" (window "m"). Every window
/// has two panes with titles in reverse order of their index, because
/// 3.8 shows the pane of a window with one pane and this build does not
/// (ENG-401).
const TREE: &[&[&str]] = &[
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

#[test]
#[ignore = "3.8's sort orders in the choose modes, ENG-141"]
fn tree_by_each_order_like_3_8() {
    for order in [
        "index", "name", "activity", "z", "creation", "size", "order",
    ] {
        let v = tree_like_3_8(&["-O", order], &[]);
        assert!(v.sort.contains(order), "{order}: {v:?}");
    }
}

#[test]
#[ignore = "3.8's sort orders in the choose modes, ENG-141"]
fn tree_reversed_like_3_8() {
    tree_like_3_8(&["-r"], &[]);
    let v = tree_like_3_8(&["-O", "name", "-r"], &[]);
    assert_eq!(v.sort, "(sort: name, reversed)");
}

#[test]
#[ignore = "3.8's sort orders in the choose modes, ENG-141"]
fn tree_keys_cycle_the_order_like_3_8() {
    let mut keys = Vec::new();
    for _ in 0..5 {
        keys.push("O");
        tree_like_3_8(&[], &keys);
    }
    tree_like_3_8(&[], &["r"]);
    tree_like_3_8(&["-O", "creation"], &["O"]);
    tree_like_3_8(&["-O", "name", "-r"], &["r", "O"]);
}

/// Two sessions with the same name order as index order but activity
/// in the other order: "late" is made first, then "early", and "late"
/// gets a key later.
#[test]
#[ignore = "3.8's sort orders in the choose modes, ENG-141"]
fn tree_by_activity_like_3_8() {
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

/// The client line's marker and the clients in the server's order.
const CLIENT_FORMAT: &str = "[C:#{client_name} #{client_width}]";
const CLIENT_ASK: &str = "CLIENTS #{L:#{client_name},}|";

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
    order_like_3_8(Case {
        steps: steps.leak(),
        ask: CLIENT_ASK,
        ..PLAIN
    })
}

#[test]
#[ignore = "3.8's sort orders in the choose modes, ENG-141"]
fn clients_in_each_order_like_3_8() {
    let v = clients_like_3_8(&[], &[]);
    assert_eq!(v.sort, "(sort: name)");
    assert_eq!(v.items.len(), 2, "{v:?}");
    for order in ["name", "size", "creation", "activity", "index"] {
        clients_like_3_8(&["-O", order], &[]);
        clients_like_3_8(&["-O", order, "-r"], &[]);
    }
}

#[test]
#[ignore = "3.8's sort orders in the choose modes, ENG-141"]
fn clients_keys_cycle_the_order_like_3_8() {
    let mut keys = Vec::new();
    for _ in 0..4 {
        keys.push("O");
        clients_like_3_8(&[], &keys);
    }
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

#[test]
#[ignore = "3.8's sort orders in the choose modes, ENG-141"]
fn buffers_in_each_order_like_3_8() {
    let v = buffers_like_3_8(&[], &[]);
    assert_eq!(v.sort, "(sort: creation)");
    assert_eq!(v.items.len(), 3, "{v:?}");
    for order in ["creation", "name", "size", "activity"] {
        buffers_like_3_8(&["-O", order], &[]);
        buffers_like_3_8(&["-O", order, "-r"], &[]);
    }
}

#[test]
#[ignore = "3.8's sort orders in the choose modes, ENG-141"]
fn buffers_keys_cycle_the_order_like_3_8() {
    let mut keys = Vec::new();
    for _ in 0..3 {
        keys.push("O");
        buffers_like_3_8(&[], &keys);
    }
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
#[ignore = "3.8's swap keys in the tree mode, ENG-141"]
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
#[ignore = "3.8's swap keys in the tree mode, ENG-141"]
fn swap_keys_refused_when_the_order_would_move_like_3_8() {
    swap_like_3_8("name", &["S-Down"]);
    swap_like_3_8("name", &["K"]);
    swap_like_3_8("creation", &["J"]);
}
