//! What a pane's program gets for each key send-keys sends, from
//! regress/input-keys.sh: the script's keys, and what it wants `cat -tv`
//! to show for them, with and without extended-keys.
//!
//! The script sends one key at a time and waits for the pane to show it.
//! Here the keys go in one send-keys, each followed by EOL, to a program
//! that stores the bytes it gets; the test shows them as `cat -tv` would
//! and takes each key's part up to its first newline, as the script does.

use std::time::Duration;

use harness::TmuxTestHarness;

use super::harness;

const T: Duration = Duration::from_secs(5);

/// Keys and what `cat -tv` shows for the bytes the pane gets.
const KEYS: &[(&str, &str)] = &[
    ("C-Space", "^@"),
    ("C-a", "^A"),
    ("M-C-a", "^[^A"),
    ("C-b", "^B"),
    ("M-C-b", "^[^B"),
    ("C-c", "^C"),
    ("M-C-c", "^[^C"),
    ("C-d", "^D"),
    ("M-C-d", "^[^D"),
    ("C-e", "^E"),
    ("M-C-e", "^[^E"),
    ("C-f", "^F"),
    ("M-C-f", "^[^F"),
    ("C-g", "^G"),
    ("M-C-g", "^[^G"),
    ("C-h", "^H"),
    ("M-C-h", "^[^H"),
    ("C-i", "^I"),
    ("M-C-i", "^[^I"),
    ("C-j", ""),
    ("M-C-j", "^["),
    ("C-k", "^K"),
    ("M-C-k", "^[^K"),
    ("C-l", "^L"),
    ("M-C-l", "^[^L"),
    ("C-m", "^M"),
    ("M-C-m", "^[^M"),
    ("C-n", "^N"),
    ("M-C-n", "^[^N"),
    ("C-o", "^O"),
    ("M-C-o", "^[^O"),
    ("C-p", "^P"),
    ("M-C-p", "^[^P"),
    ("C-q", "^Q"),
    ("M-C-q", "^[^Q"),
    ("C-r", "^R"),
    ("M-C-r", "^[^R"),
    ("C-s", "^S"),
    ("M-C-s", "^[^S"),
    ("C-t", "^T"),
    ("M-C-t", "^[^T"),
    ("C-u", "^U"),
    ("M-C-u", "^[^U"),
    ("C-v", "^V"),
    ("M-C-v", "^[^V"),
    ("C-w", "^W"),
    ("M-C-w", "^[^W"),
    ("C-x", "^X"),
    ("M-C-x", "^[^X"),
    ("C-y", "^Y"),
    ("M-C-y", "^[^Y"),
    ("C-z", "^Z"),
    ("M-C-z", "^[^Z"),
    ("Escape", "^["),
    ("M-Escape", "^[^["),
    ("C-\\", "^\\"),
    ("M-C-\\", "^[^\\"),
    ("C-]", "^]"),
    ("M-C-]", "^[^]"),
    ("C-^", "^^"),
    ("M-C-^", "^[^^"),
    ("C-_", "^_"),
    ("M-C-_", "^[^_"),
    ("Space", " "),
    ("M-Space", "^[ "),
    ("!", "!"),
    ("M-!", "^[!"),
    ("\"", "\""),
    ("M-\"", "^[\""),
    ("#", "#"),
    ("M-#", "^[#"),
    ("$", "$"),
    ("M-$", "^[$"),
    ("%", "%"),
    ("M-%", "^[%"),
    ("&", "&"),
    ("M-&", "^[&"),
    ("'", "'"),
    ("M-'", "^['"),
    ("(", "("),
    ("M-(", "^[("),
    (")", ")"),
    ("M-)", "^[)"),
    ("*", "*"),
    ("M-*", "^[*"),
    ("+", "+"),
    ("M-+", "^[+"),
    (",", ","),
    ("M-,", "^[,"),
    ("-", "-"),
    ("M--", "^[-"),
    (".", "."),
    ("M-.", "^[."),
    ("/", "/"),
    ("M-/", "^[/"),
    ("0", "0"),
    ("M-0", "^[0"),
    ("1", "1"),
    ("M-1", "^[1"),
    ("2", "2"),
    ("M-2", "^[2"),
    ("3", "3"),
    ("M-3", "^[3"),
    ("4", "4"),
    ("M-4", "^[4"),
    ("5", "5"),
    ("M-5", "^[5"),
    ("6", "6"),
    ("M-6", "^[6"),
    ("7", "7"),
    ("M-7", "^[7"),
    ("8", "8"),
    ("M-8", "^[8"),
    ("9", "9"),
    ("M-9", "^[9"),
    (":", ":"),
    ("M-:", "^[:"),
    ("\\;", ";"),
    ("M-\\;", "^[;"),
    ("<", "<"),
    ("M-<", "^[<"),
    ("=", "="),
    ("M-=", "^[="),
    (">", ">"),
    ("M->", "^[>"),
    ("?", "?"),
    ("M-?", "^[?"),
    ("@", "@"),
    ("M-@", "^[@"),
    ("A", "A"),
    ("M-A", "^[A"),
    ("B", "B"),
    ("M-B", "^[B"),
    ("C", "C"),
    ("M-C", "^[C"),
    ("D", "D"),
    ("M-D", "^[D"),
    ("E", "E"),
    ("M-E", "^[E"),
    ("F", "F"),
    ("M-F", "^[F"),
    ("G", "G"),
    ("M-G", "^[G"),
    ("H", "H"),
    ("M-H", "^[H"),
    ("I", "I"),
    ("M-I", "^[I"),
    ("J", "J"),
    ("M-J", "^[J"),
    ("K", "K"),
    ("M-K", "^[K"),
    ("L", "L"),
    ("M-L", "^[L"),
    ("M", "M"),
    ("M-M", "^[M"),
    ("N", "N"),
    ("M-N", "^[N"),
    ("O", "O"),
    ("M-O", "^[O"),
    ("P", "P"),
    ("M-P", "^[P"),
    ("Q", "Q"),
    ("M-Q", "^[Q"),
    ("R", "R"),
    ("M-R", "^[R"),
    ("S", "S"),
    ("M-S", "^[S"),
    ("T", "T"),
    ("M-T", "^[T"),
    ("U", "U"),
    ("M-U", "^[U"),
    ("V", "V"),
    ("M-V", "^[V"),
    ("W", "W"),
    ("M-W", "^[W"),
    ("X", "X"),
    ("M-X", "^[X"),
    ("Y", "Y"),
    ("M-Y", "^[Y"),
    ("Z", "Z"),
    ("M-Z", "^[Z"),
    ("[", "["),
    ("M-[", "^[["),
    ("\\", "\\"),
    ("M-\\", "^[\\"),
    ("]", "]"),
    ("M-]", "^[]"),
    ("^", "^"),
    ("M-^", "^[^"),
    ("_", "_"),
    ("M-_", "^[_"),
    ("`", "`"),
    ("M-`", "^[`"),
    ("a", "a"),
    ("M-a", "^[a"),
    ("b", "b"),
    ("M-b", "^[b"),
    ("c", "c"),
    ("M-c", "^[c"),
    ("d", "d"),
    ("M-d", "^[d"),
    ("e", "e"),
    ("M-e", "^[e"),
    ("f", "f"),
    ("M-f", "^[f"),
    ("g", "g"),
    ("M-g", "^[g"),
    ("h", "h"),
    ("M-h", "^[h"),
    ("i", "i"),
    ("M-i", "^[i"),
    ("j", "j"),
    ("M-j", "^[j"),
    ("k", "k"),
    ("M-k", "^[k"),
    ("l", "l"),
    ("M-l", "^[l"),
    ("m", "m"),
    ("M-m", "^[m"),
    ("n", "n"),
    ("M-n", "^[n"),
    ("o", "o"),
    ("M-o", "^[o"),
    ("p", "p"),
    ("M-p", "^[p"),
    ("q", "q"),
    ("M-q", "^[q"),
    ("r", "r"),
    ("M-r", "^[r"),
    ("s", "s"),
    ("M-s", "^[s"),
    ("t", "t"),
    ("M-t", "^[t"),
    ("u", "u"),
    ("M-u", "^[u"),
    ("v", "v"),
    ("M-v", "^[v"),
    ("w", "w"),
    ("M-w", "^[w"),
    ("x", "x"),
    ("M-x", "^[x"),
    ("y", "y"),
    ("M-y", "^[y"),
    ("z", "z"),
    ("M-z", "^[z"),
    ("{", "{"),
    ("M-{", "^[{"),
    ("|", "|"),
    ("M-|", "^[|"),
    ("}", "}"),
    ("M-}", "^[}"),
    ("~", "~"),
    ("M-~", "^[~"),
    ("Tab", "^I"),
    ("M-Tab", "^[^I"),
    ("BSpace", "^?"),
    ("M-BSpace", "^[^?"),
    ("F1", "^[OP"),
    ("F2", "^[OQ"),
    ("F3", "^[OR"),
    ("F4", "^[OS"),
    ("F5", "^[[15~"),
    ("F6", "^[[17~"),
    ("F8", "^[[19~"),
    ("F9", "^[[20~"),
    ("F10", "^[[21~"),
    ("F11", "^[[23~"),
    ("F12", "^[[24~"),
    ("IC", "^[[2~"),
    ("Insert", "^[[2~"),
    ("DC", "^[[3~"),
    ("Delete", "^[[3~"),
    ("Home", "^[[1~"),
    ("End", "^[[4~"),
    ("NPage", "^[[6~"),
    ("PageDown", "^[[6~"),
    ("PgDn", "^[[6~"),
    ("PPage", "^[[5~"),
    ("PageUp", "^[[5~"),
    ("PgUp", "^[[5~"),
    ("BTab", "^[[Z"),
    ("C-S-Tab", "^I"),
    ("Up", "^[[A"),
    ("Down", "^[[B"),
    ("Right", "^[[C"),
    ("Left", "^[[D"),
    ("KP*", "*"),
    ("M-KP*", "^[*"),
    ("KP+", "+"),
    ("M-KP+", "^[+"),
    ("KP-", "-"),
    ("M-KP-", "^[-"),
    ("KP.", "."),
    ("M-KP.", "^[."),
    ("KP/", "/"),
    ("M-KP/", "^[/"),
    ("KP0", "0"),
    ("M-KP0", "^[0"),
    ("KP1", "1"),
    ("M-KP1", "^[1"),
    ("KP2", "2"),
    ("M-KP2", "^[2"),
    ("KP3", "3"),
    ("M-KP3", "^[3"),
    ("KP4", "4"),
    ("M-KP4", "^[4"),
    ("KP5", "5"),
    ("M-KP5", "^[5"),
    ("KP6", "6"),
    ("M-KP6", "^[6"),
    ("KP7", "7"),
    ("M-KP7", "^[7"),
    ("KP8", "8"),
    ("M-KP8", "^[8"),
    ("KP9", "9"),
    ("M-KP9", "^[9"),
];

/// The same with extended-keys always.
const EXTENDED_KEYS: &[(&str, &str)] = &[
    ("S-F1", "^[[1;2P"),
    ("M-F1", "^[[1;3P"),
    ("S-M-F1", "^[[1;4P"),
    ("C-F1", "^[[1;5P"),
    ("S-C-F1", "^[[1;6P"),
    ("C-M-F1", "^[[1;7P"),
    ("S-C-M-F1", "^[[1;8P"),
    ("S-F2", "^[[1;2Q"),
    ("M-F2", "^[[1;3Q"),
    ("S-M-F2", "^[[1;4Q"),
    ("C-F2", "^[[1;5Q"),
    ("S-C-F2", "^[[1;6Q"),
    ("C-M-F2", "^[[1;7Q"),
    ("S-C-M-F2", "^[[1;8Q"),
    ("S-F3", "^[[1;2R"),
    ("M-F3", "^[[1;3R"),
    ("S-M-F3", "^[[1;4R"),
    ("C-F3", "^[[1;5R"),
    ("S-C-F3", "^[[1;6R"),
    ("C-M-F3", "^[[1;7R"),
    ("S-C-M-F3", "^[[1;8R"),
    ("S-F4", "^[[1;2S"),
    ("M-F4", "^[[1;3S"),
    ("S-M-F4", "^[[1;4S"),
    ("C-F4", "^[[1;5S"),
    ("S-C-F4", "^[[1;6S"),
    ("C-M-F4", "^[[1;7S"),
    ("S-C-M-F4", "^[[1;8S"),
    ("S-F5", "^[[15;2~"),
    ("M-F5", "^[[15;3~"),
    ("S-M-F5", "^[[15;4~"),
    ("C-F5", "^[[15;5~"),
    ("S-C-F5", "^[[15;6~"),
    ("C-M-F5", "^[[15;7~"),
    ("S-C-M-F5", "^[[15;8~"),
    ("S-F6", "^[[17;2~"),
    ("M-F6", "^[[17;3~"),
    ("S-M-F6", "^[[17;4~"),
    ("C-F6", "^[[17;5~"),
    ("S-C-F6", "^[[17;6~"),
    ("C-M-F6", "^[[17;7~"),
    ("S-C-M-F6", "^[[17;8~"),
    ("S-F8", "^[[19;2~"),
    ("M-F8", "^[[19;3~"),
    ("S-M-F8", "^[[19;4~"),
    ("C-F8", "^[[19;5~"),
    ("S-C-F8", "^[[19;6~"),
    ("C-M-F8", "^[[19;7~"),
    ("S-C-M-F8", "^[[19;8~"),
    ("S-F9", "^[[20;2~"),
    ("M-F9", "^[[20;3~"),
    ("S-M-F9", "^[[20;4~"),
    ("C-F9", "^[[20;5~"),
    ("S-C-F9", "^[[20;6~"),
    ("C-M-F9", "^[[20;7~"),
    ("S-C-M-F9", "^[[20;8~"),
    ("S-F10", "^[[21;2~"),
    ("M-F10", "^[[21;3~"),
    ("S-M-F10", "^[[21;4~"),
    ("C-F10", "^[[21;5~"),
    ("S-C-F10", "^[[21;6~"),
    ("C-M-F10", "^[[21;7~"),
    ("S-C-M-F10", "^[[21;8~"),
    ("S-F11", "^[[23;2~"),
    ("M-F11", "^[[23;3~"),
    ("S-M-F11", "^[[23;4~"),
    ("C-F11", "^[[23;5~"),
    ("S-C-F11", "^[[23;6~"),
    ("C-M-F11", "^[[23;7~"),
    ("S-C-M-F11", "^[[23;8~"),
    ("S-F12", "^[[24;2~"),
    ("M-F12", "^[[24;3~"),
    ("S-M-F12", "^[[24;4~"),
    ("C-F12", "^[[24;5~"),
    ("S-C-F12", "^[[24;6~"),
    ("C-M-F12", "^[[24;7~"),
    ("S-C-M-F12", "^[[24;8~"),
    ("S-Up", "^[[1;2A"),
    ("M-Up", "^[[1;3A"),
    ("S-M-Up", "^[[1;4A"),
    ("C-Up", "^[[1;5A"),
    ("S-C-Up", "^[[1;6A"),
    ("C-M-Up", "^[[1;7A"),
    ("S-C-M-Up", "^[[1;8A"),
    ("S-Down", "^[[1;2B"),
    ("M-Down", "^[[1;3B"),
    ("S-M-Down", "^[[1;4B"),
    ("C-Down", "^[[1;5B"),
    ("S-C-Down", "^[[1;6B"),
    ("C-M-Down", "^[[1;7B"),
    ("S-C-M-Down", "^[[1;8B"),
    ("S-Right", "^[[1;2C"),
    ("M-Right", "^[[1;3C"),
    ("S-M-Right", "^[[1;4C"),
    ("C-Right", "^[[1;5C"),
    ("S-C-Right", "^[[1;6C"),
    ("C-M-Right", "^[[1;7C"),
    ("S-C-M-Right", "^[[1;8C"),
    ("S-Left", "^[[1;2D"),
    ("M-Left", "^[[1;3D"),
    ("S-M-Left", "^[[1;4D"),
    ("C-Left", "^[[1;5D"),
    ("S-C-Left", "^[[1;6D"),
    ("C-M-Left", "^[[1;7D"),
    ("S-C-M-Left", "^[[1;8D"),
    ("S-Home", "^[[1;2H"),
    ("M-Home", "^[[1;3H"),
    ("S-M-Home", "^[[1;4H"),
    ("C-Home", "^[[1;5H"),
    ("S-C-Home", "^[[1;6H"),
    ("C-M-Home", "^[[1;7H"),
    ("S-C-M-Home", "^[[1;8H"),
    ("S-End", "^[[1;2F"),
    ("M-End", "^[[1;3F"),
    ("S-M-End", "^[[1;4F"),
    ("C-End", "^[[1;5F"),
    ("S-C-End", "^[[1;6F"),
    ("C-M-End", "^[[1;7F"),
    ("S-C-M-End", "^[[1;8F"),
    ("S-PPage", "^[[5;2~"),
    ("M-PPage", "^[[5;3~"),
    ("S-M-PPage", "^[[5;4~"),
    ("C-PPage", "^[[5;5~"),
    ("S-C-PPage", "^[[5;6~"),
    ("C-M-PPage", "^[[5;7~"),
    ("S-C-M-PPage", "^[[5;8~"),
    ("S-PageUp", "^[[5;2~"),
    ("M-PageUp", "^[[5;3~"),
    ("S-M-PageUp", "^[[5;4~"),
    ("C-PageUp", "^[[5;5~"),
    ("S-C-PageUp", "^[[5;6~"),
    ("C-M-PageUp", "^[[5;7~"),
    ("S-C-M-PageUp", "^[[5;8~"),
    ("S-PgUp", "^[[5;2~"),
    ("M-PgUp", "^[[5;3~"),
    ("S-M-PgUp", "^[[5;4~"),
    ("C-PgUp", "^[[5;5~"),
    ("S-C-PgUp", "^[[5;6~"),
    ("C-M-PgUp", "^[[5;7~"),
    ("S-C-M-PgUp", "^[[5;8~"),
    ("S-NPage", "^[[6;2~"),
    ("M-NPage", "^[[6;3~"),
    ("S-M-NPage", "^[[6;4~"),
    ("C-NPage", "^[[6;5~"),
    ("S-C-NPage", "^[[6;6~"),
    ("C-M-NPage", "^[[6;7~"),
    ("S-C-M-NPage", "^[[6;8~"),
    ("S-PageDown", "^[[6;2~"),
    ("M-PageDown", "^[[6;3~"),
    ("S-M-PageDown", "^[[6;4~"),
    ("C-PageDown", "^[[6;5~"),
    ("S-C-PageDown", "^[[6;6~"),
    ("C-M-PageDown", "^[[6;7~"),
    ("S-C-M-PageDown", "^[[6;8~"),
    ("S-PgDn", "^[[6;2~"),
    ("M-PgDn", "^[[6;3~"),
    ("S-M-PgDn", "^[[6;4~"),
    ("C-PgDn", "^[[6;5~"),
    ("S-C-PgDn", "^[[6;6~"),
    ("C-M-PgDn", "^[[6;7~"),
    ("S-C-M-PgDn", "^[[6;8~"),
    ("S-IC", "^[[2;2~"),
    ("M-IC", "^[[2;3~"),
    ("S-M-IC", "^[[2;4~"),
    ("C-IC", "^[[2;5~"),
    ("S-C-IC", "^[[2;6~"),
    ("C-M-IC", "^[[2;7~"),
    ("S-C-M-IC", "^[[2;8~"),
    ("S-Insert", "^[[2;2~"),
    ("M-Insert", "^[[2;3~"),
    ("S-M-Insert", "^[[2;4~"),
    ("C-Insert", "^[[2;5~"),
    ("S-C-Insert", "^[[2;6~"),
    ("C-M-Insert", "^[[2;7~"),
    ("S-C-M-Insert", "^[[2;8~"),
    ("S-DC", "^[[3;2~"),
    ("M-DC", "^[[3;3~"),
    ("S-M-DC", "^[[3;4~"),
    ("C-DC", "^[[3;5~"),
    ("S-C-DC", "^[[3;6~"),
    ("C-M-DC", "^[[3;7~"),
    ("S-C-M-DC", "^[[3;8~"),
    ("S-Delete", "^[[3;2~"),
    ("M-Delete", "^[[3;3~"),
    ("S-M-Delete", "^[[3;4~"),
    ("C-Delete", "^[[3;5~"),
    ("S-C-Delete", "^[[3;6~"),
    ("C-M-Delete", "^[[3;7~"),
    ("S-C-M-Delete", "^[[3;8~"),
    ("C-Tab", "^[[27;5;9~"),
    ("C-S-Tab", "^[[27;6;9~"),
];

/// `bytes` as `cat -tv` shows them: control characters as `^X`, DEL as
/// `^?`, a newline as itself.
fn cat_tv(bytes: &[u8]) -> String {
    let mut shown = String::new();
    for &b in bytes {
        match b {
            b'\n' => shown.push('\n'),
            0..=0x1f => {
                shown.push('^');
                shown.push(char::from(b + 0x40));
            }
            0x7f => shown.push_str("^?"),
            0x80.. => shown.push_str(&format!("M-{}", cat_tv(&[b & 0x7f]))),
            _ => shown.push(char::from(b)),
        }
    }
    shown
}

/// Sends every key of `keys` to a pane that stores what it gets, each
/// followed by EOL, and returns the keys whose part (up to its first
/// newline) is not what they want, with what it is.
fn wrong_keys(tmux: &TmuxTestHarness, out: &std::path::Path, keys: &[(&str, &str)]) -> Vec<String> {
    let _ = std::fs::remove_file(out);
    let command = format!(
        "stty raw -echo; exec dd bs=1 of={} 2>/dev/null",
        out.display()
    );
    let pane = tmux
        .cmd()
        .args([
            "new-window",
            "-P",
            "-F",
            "#{pane_id}",
            "--",
            "sh",
            "-c",
            &command,
        ])
        .run()
        .stdout_trimmed();
    // dd makes the file when it starts.
    harness::wait_until("the pane's program", T, || {
        if out.exists() { Ok(()) } else { Err(()) }
    });
    let mut args = vec!["send-keys", "-t", pane.as_str(), "--"];
    for (key, _) in keys {
        args.extend([*key, "EOL"]);
    }
    // Not END, which is the name of a key.
    args.push("DONE");
    tmux.cmd().args(args).run().assert_success();
    let got = harness::wait_until("the last key", T, || {
        let got = std::fs::read(out).unwrap_or_default();
        if got.ends_with(b"DONE") {
            Ok(got)
        } else {
            Err(got.escape_ascii().to_string())
        }
    });
    tmux.cmd()
        .args(["kill-pane", "-t", &pane])
        .run()
        .assert_success();

    let shown = cat_tv(&got[..got.len() - 4]);
    let parts: Vec<&str> = shown.split("EOL").collect();
    assert_eq!(parts.len(), keys.len() + 1, "{shown}");
    keys.iter()
        .zip(parts)
        .filter_map(|(&(key, want), part)| {
            let got = part.split('\n').next().unwrap_or("");
            (got != want).then(|| format!("{key}: want {want:?}, got {got:?}"))
        })
        .collect()
}

#[test]
fn keys_are_written_to_a_pane_as_their_bytes() {
    let dir = tempfile::tempdir().expect("temp dir");
    let out = dir.path().join("out");
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args(["-x", "20", "-y", "2", "sleep 1000"])
        .run()
        .assert_success();
    tmux.wait_ready(T);
    tmux.cmd()
        .args(["set", "-g", "escape-time", "0"])
        .run()
        .assert_success();

    let mut wrong = wrong_keys(&tmux, &out, KEYS);
    tmux.cmd()
        .args(["set", "-g", "extended-keys", "always"])
        .run()
        .assert_success();
    wrong.extend(wrong_keys(&tmux, &out, EXTENDED_KEYS));
    assert!(
        wrong.is_empty(),
        "{} keys differ:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// A bracketed paste reaches the pane exactly as the terminal sent it,
/// without key processing (upstream 17bab327). With cursor key mode on, a
/// typed Up arrow becomes ESC O A, but a pasted ESC [ A must stay as it is.
#[test]
fn bracketed_paste_is_written_unchanged() {
    let t = Duration::from_secs(5);
    let mut tmux = TmuxTestHarness::new();
    tmux.new_session()
        .args([
            "-x",
            "80",
            "-y",
            "24",
            "printf '\\033[?1h'; stty -icanon -echo; exec cat -v",
        ])
        .run()
        .assert_success();
    tmux.wait_ready(t);
    tmux.wait_for("#{pane_current_command}", |v| v == "cat", t);
    let mut pty = harness::PtyClient::attach(&tmux, 80, 24);
    tmux.wait_for("#{session_attached}", |v| v == "1", t);
    pty.write(b"\x1b[200~a\x1b[Ab\x1b[201~");
    let start = std::time::Instant::now();
    loop {
        let screen = tmux.capture_pane();
        if screen.contains('b') {
            assert_eq!(screen.lines().next().unwrap(), "a^[[Ab");
            break;
        }
        assert!(start.elapsed() < t, "paste did not arrive:\n{screen}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What a pane's program receives for `keys` from send-keys, when it
/// asked for extended keys (modifyOtherKeys 2) and the server has
/// `format` as extended-keys-format.
fn extended_keys_received(bin: &std::path::Path, format: &str, keys: &[&str]) -> String {
    let dir = tempfile::tempdir().expect("temp dir");
    let out = dir.path().join("out");
    let mut tmux = TmuxTestHarness::with_bin(bin);
    tmux.new_session()
        .args(["-x", "80", "-y", "24", "sleep 1000"])
        .run()
        .assert_success();
    tmux.wait_ready(Duration::from_secs(5));
    for args in [
        &["set", "-s", "extended-keys", "always"][..],
        &["set", "-s", "extended-keys-format", format],
    ] {
        tmux.cmd().args(args).run().assert_success();
    }
    let command = format!(
        "stty raw -echo; printf '\\033[>4;2m'; exec dd bs=1 of={} 2>/dev/null",
        out.display()
    );
    tmux.cmd()
        .args(["new-window", "--", "sh", "-c", &command])
        .run()
        .assert_success();
    tmux.wait_for(
        "#{pane_key_mode}",
        |mode| mode == "Ext 2",
        Duration::from_secs(5),
    );
    let mut args = vec!["send-keys"];
    args.extend_from_slice(keys);
    // A plain key that marks the end.
    args.push("q");
    tmux.cmd().args(args).run().assert_success();
    let start = std::time::Instant::now();
    let got = loop {
        let got = std::fs::read(&out).unwrap_or_default();
        if got.ends_with(b"q") || start.elapsed() > Duration::from_secs(5) {
            break got;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    tmux.kill_server();
    got.escape_ascii().to_string()
}

/// Extended keys are written to a pane in both formats as 3.8 writes
/// them. The csi-u form ends in `u`.
#[test]
fn extended_keys_are_written_like_3_8() {
    let keys = [
        "C-S-a", "C-Tab", "M-x", "C-S-M-b", "S-Tab", "C-Enter", "C-é",
    ];
    for format in ["xterm", "csi-u"] {
        let want = extended_keys_received(&harness::reference_bin(), format, &keys);
        let got = extended_keys_received(&harness::server_bin(), format, &keys);
        assert_eq!(got, want, "{format}");
        assert!(want.ends_with('q'), "{want}");
    }
    let csi_u = extended_keys_received(&harness::server_bin(), "csi-u", &["C-S-a"]);
    assert_eq!(csi_u, "\\x1b[97;6uq");
}
