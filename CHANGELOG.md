# Changelog

## Unreleased

### Compatibility with tmux 3.8

- `kill-session -g` (tmux 3.8): every session of the target's group is
  killed.
- `kill-session -f` (tmux 3.8): with `-a`, only the sessions the filter is
  true for are killed.
- `new-session -A -c` (tmux 3.8): when the session exists, `-c` sets its
  working directory as `attach-session -c` does.
- `capture-pane -L`, `-I` and `-F` (tmux 3.8): each line starts with its
  number, the time it went into the history or its flags.
- `capture-pane -H` (tmux 3.8): the hyperlinks of the lines in place of
  their text.
- A hyperlink whose address is longer than 1024 bytes once escaped is
  dropped (tmux 3.8).
- `capture-pane -M` (tmux 3.8): the screen the pane's copy mode shows.
- `-k` of `copy-mode`, `choose-tree`, `choose-client`, `choose-buffer` and
  `customize-mode` (tmux 3.8): the pane is killed when the mode exits.
- `display-panes` is a pane mode, as in tmux 3.8: it zooms the target pane
  and shows a map of the window in it, with every pane's contents, number
  and size. It takes a pane as `-t`, and `-s` for another window, `-Z` to
  leave the zoom alone and `-k` to kill the pane when the mode exits.
  `-b` is gone, the command never waits.
- The options `display-panes-format` and `display-panes-border-style`, and
  the formats `pane_unzoomed_width` and `pane_unzoomed_height` (tmux 3.8).
  The `display-panes` options are window options.
- `choose-tree`, `choose-client` and `choose-buffer` sort as tmux 3.8
  does: `-O` and the `O` key take the orders of the list commands
  (`index`, `name`, `activity` and `z` in the tree, `name`, `size`,
  `creation` and `activity` for clients, `creation`, `name` and `size` for
  buffers), the title shows the order by its name, and panes in the tree
  are sorted too.
- `K`, `J`, `S-Up` and `S-Down` in `choose-tree` (tmux 3.8): the window
  swaps places with the one above or below it in the same session. They do
  nothing when the tree is sorted by something other than the index.

### Changes

- `tmux-rs -h` and `--help` describe each flag, and `--version` is the same
  as `-V`. `-h` was missing (tmux 3.8 has it). A bad flag or a missing value
  now says what is wrong, still with the usage line and exit status 1.
- Hyperlinks (OSC 8) reach terminals with the `hyperlinks` feature in
  every build, as in tmux. The `hyperlinks` cargo feature is gone.

### Fixes

- `attach-session -t` with a session name that does not exist says "can't
  find session", as tmux does, instead of "can't find pane".
- `new-session` with a bad `-x` or `-y` gives the reason ("width too small",
  "height invalid") instead of "(null)".
- `choose-tree`, `choose-client` and `choose-buffer` with an unknown `-O`
  fail with "invalid sort order", as tmux does.
- `copy-mode -M` starts copy mode in the pane under the mouse, also when
  the binding names another target.
- `find-window -C -N` shows only the windows that match, not all of them.

## 0.6.0 (2026-12-05)

This release brings the pane and window commands closer to tmux 3.8, with
the new `-f` filters of `kill-pane` and `kill-window` and empty panes with
`-E`. Read-only clients are held to the rules of tmux 3.8 and later. Among
the fixes are several crashes of the server, many of them on bytes that are
not valid UTF-8, and tmux-rs builds on FreeBSD again.

### Compatibility with tmux 3.8

- `display-message -C` (tmux 3.8): the panes go on being drawn while the
  message shows.
- The `width=` directive of `message-style` (tmux 3.8): messages and the
  command prompt take that many columns, or that percentage of the line, at
  the place its `align=` gives, and the status line shows around them.
- `new-window -S` with `-t` (tmux 3.8): when a window is at that index, it is
  selected instead of failing because the index is in use.
- When a pane is closed, its space goes to the pane after it, or to the one
  before when it was the last, as in tmux 3.8. Before, a pane in the middle
  gave its space to the pane before it.
- `split-window` and `join-pane` give tmux 3.8's errors for a bad `-l` or
  `-p` size ("invalid tiled geometry"), and `join-pane` says "size or position
  no space for a new pane" when the target pane is too small.
- `#{pane_dead}` is 1 only once the pane's exit status is known, as in tmux
  3.8. A pane made with `split-window -I` is not dead.
- A size given as a percentage (`split-window -l`, `resize-pane -x` and so on)
  may go up to 1000%, as in tmux 3.8.
- `resize-pane` takes tmux 3.8's arguments: each of `-U`, `-D`, `-L` and `-R`
  may have its own value (`-D 3 -R 2`), which may be negative, the sizes of
  `-x` and `-y` may go up to 10000, and every resize tells hooks and control
  clients that the layout changed.
- `swap-window` runs the `after-swap-window` hook, as in tmux 3.8.
- `kill-pane -f` (tmux 3.8): with `-a`, only the panes the filter is true for
  are killed. Its usage line says the target is a pane.
- `kill-window -f` (tmux 3.8): with `-a`, only the windows the filter is true
  for are killed.
- `respawn-pane -E`, `respawn-window -E` and `new-window -E` (tmux 3.8): the
  pane is left empty, no program is started. `new-window` with an empty
  command (`new-window ''`) makes an empty pane too, as in tmux 3.8.
- `select-layout` gives tmux 3.8's errors for a layout string ("malformed
  layout header", "invalid layout checksum", "trailing data"), and skips
  spaces before it.
- `select-layout -E` and the even and main layouts give the space that cannot
  be shared evenly to the first panes, as tmux 3.8 does (the last pane took
  it). As in tmux 3.8, `-E` changes only panes, a column or row that holds
  panes keeps its size.

### Fixed

- `kill-window -a` in a grouped session no longer crashes the server.
- `move-window -k` and `link-window -k` onto a session's current window no
  longer crash the server.
- tmux-rs builds on FreeBSD again. Window names from the running program and
  the pane's working directory use FreeBSD's process information, as tmux does.
- `split-window -l ''` and `join-pane -l ''` no longer crash the server. They
  fail with "invalid tiled geometry invalid", as in tmux.
- `join-pane -p` works. Before, it read the value of `-l` and failed with
  "size missing".
- `break-pane` on the active pane of a window with no last pane (after
  `split-window -d`, for example) no longer crashes the server. The pane next
  to it becomes active, as in tmux.
- After `swap-pane` between two windows, the window a pane moved out of keeps
  its last pane for `last-pane` and `#{pane_last}`, as in tmux. Before, the
  pane that moved away stayed its last pane, so the window had none.
- A command run from outside tmux without a target (`display-message`,
  `attach-session` and so on) uses the most recently active session, as tmux
  does, instead of the session of the newest pane.
- A command given as one string that is not valid UTF-8 (`bind-key`,
  `if-shell`, `confirm-before`, the commands of the customize mode) no longer
  crashes the server.
- A status line whose format expands to bytes that are not valid UTF-8 no
  longer crashes the server. They are drawn as tmux 3.8 draws them.
- A `remain-on-exit-format` with bytes that are not valid UTF-8 no longer
  crashes the server when a pane exits.
- A `-F` format with bytes that are not valid UTF-8 no longer crashes the
  server in `new-window`, `split-window`, `break-pane` and `new-session`.
- A `-c` directory with bytes that are not valid UTF-8 no longer crashes the
  server, and the pane starts in that directory (`new-window`, `split-window`,
  `new-session`, `attach-session`). `#{session_path}` and `#{pane_start_path}`
  show such a directory as it is.
- A window name with bytes that are not valid UTF-8 given to `new-window -n`
  or `new-session -n` no longer crashes the server. It is refused with
  "invalid window name", as in tmux 3.8, and `rename-window` shows the name
  in that message instead of a placeholder.
- A `-F` format or `-f` filter with bytes that are not valid UTF-8 no longer
  crashes the server in `choose-tree`, `choose-client` and `customize-mode`,
  and the tree modes draw such a row instead of leaving it empty.
- Bytes that are not valid UTF-8 in the arguments of `copy-pipe`,
  `copy-selection` and a search with `-F` in copy mode, or in the command of a
  menu item, no longer crash the server.
- `refresh-client -R` and `-D` no longer crash a debug build of the server when
  the window is smaller than the client's terminal.
- A command name with bytes that are not valid UTF-8 is reported as an unknown
  command instead of crashing the server, and such bytes in a line from a
  control client no longer crash it either.
- A read-only control client may run only the commands a read-only client
  may run, as in tmux after 3.8. Before, it could run any command.
- Formats expanded for a read-only client do not run `#()` shell commands, as
  in tmux after 3.8.
- `attach-session -r` and `switch-client -r` on a read-only client are refused
  unless the client runs as the server's user, as in tmux 3.8.
- A read-only client may use `attach-session` and `switch-client` only to move
  itself between sessions, as in tmux after 3.8: it may not pick another window
  or pane, switch another client, detach others or change the directory, and
  it leaves the session's environment alone.
- A read-only client may detach only itself with `detach-client`, as in tmux
  3.8: `-a`, `-s` and another client's name are refused.
- `send-keys` checks the client that ran it, as in tmux after 3.8: keys sent
  from a writable client to a pane are no longer refused when a read-only client
  is attached, and a read-only client may send mode commands (`-X`) only to
  itself.

## 0.5.0 (2026-12-04)

This release brings menus, popups, the keys and answers a terminal sends, and
the way a window is drawn closer to tmux 3.8, along with the new options and
targets of 3.8. Typed input reaches a pane more than twice as fast. Among the
fixes are several crashes of the server.

### Compatibility with tmux 3.8

- The `default-client-command` option (tmux 3.8): the commands tmux runs when
  it is started without one, `new-session` by default.
- The `focus-follows-mouse` option (tmux 3.8): with the mouse on, moving the
  mouse into a pane selects it.
- The `initial-repeat-time` option (tmux 3.8): when it is not 0, a key bound
  with `-r` waits that long for the first repeat, and then `repeat-time` for
  the ones after it.
- A menu belongs to its window, as in tmux 3.8: every client that shows the
  window sees it, it is placed in the window (a larger menu starts at the
  window's edge) and moves in when the window shrinks. `display-menu` returns
  at once, and `-x L` and `-y L` place a menu where the window's last one was.
  The panes of the window lose focus while it is open.
- Menus take keys and the mouse as in tmux 3.8: moving the mouse with no button
  held only highlights an item (a menu opened from another one no longer closes
  when the mouse moves over it), an item's key matches without the key's flags
  (a key from the keypad), and `C-[` closes the menu. Separators next to each
  other are shown as one, and the menu styles keep their attributes (bold,
  italics and so on).
- A popup looks at `popup-style` and `popup-border-style` again each time it is
  drawn, so a change shows while it is open, and its program starts with the
  global `cursor-style` and `cursor-colour`, as in tmux 3.8.
- Hyperlinks printed in a popup stay links when the popup is drawn again, as in
  tmux 3.8 (in builds with the `hyperlinks` feature).
- Styles take the keywords of tmux 3.8: `dim=N%`, `width=N`, `pad=N` and
  `noattr`. Only `noattr` has an effect so far.
- A copy mode selection keeps the attributes of the text under it, and its
  colours where `mode-style` leaves them default, as in tmux 3.8.  `noattr` in
  `mode-style` drops the attributes.
- The active pane loses focus while a popup is open on its client and gets it
  back when the popup closes, as in tmux 3.8 (focus events and the
  pane-focus-in and pane-focus-out hooks).
- `display-popup` on a client with a popup open changes that popup: its title,
  border lines, styles and, with `-E`, `-k` or `-N`, its flags, as in tmux 3.8.
  It does nothing for a control client.
- `display-popup -k` (tmux 3.8): any key closes the popup once its program has
  exited.
- A drag that starts inside a popup no longer moves the popup when it reaches
  the border, as in tmux 3.8. Only a button pressed on the border (or with the
  meta key) moves or sizes it, and the rest of the drag goes to the program in
  the popup.
- A popup has no menu any more, as in tmux 3.8: the right mouse button on its
  top or left border, or outside it, does nothing. The menu offered Close,
  Paste, Fill Space, Centre and To Horizontal or Vertical Pane.
- What a terminal sends while its client has no session (in the moment between
  the end of its session and its exit) is dropped, as in 3.8. A focus report in
  that moment could stop the server.
- While the terminal owes an answer (device attributes, the synchronized output
  report, its colours, its size, the clipboard), the server waits 500 ms on an
  escape instead of `escape-time`, as 3.8, so that an answer that arrives in
  pieces is not taken for keys. Every question is given up after five seconds.
  tmux 3.8 never gives up the question about the size in pixels, so there an
  escape is slow for good on a terminal that has no pixel size and does not
  answer (the Linux console). tmux-rs differs on purpose.
- A terminal that reports no size in pixels (some on Windows) is asked for its
  size with `CSI 18 t` and `CSI 14 t`, and the answers set the size of the
  client and of a cell, as in 3.8. Images and `#{client_cell_width}` work on
  such terminals now.
- foot, WezTerm, Ghostty and Rio are known by the name they answer with
  (XTVERSION) and get their default features, as in 3.8.
- tmux-rs asks the terminal whether it has synchronized output (DECRQM for mode
  2026) when a client attaches, and turns the `sync` feature on from the
  answer, as 3.8. Terminals that have the mode and are not known by name now
  get synchronized updates.
- Device attributes from the terminal are taken as 3.8 takes them: an answer
  ends at its `c`, another letter ends something else (a mode report is no
  longer waited on as the start of device attributes), and attribute 52 turns
  on the `clipboard` feature.
- On a terminal whose erase character is `^H` that byte is the backspace key,
  and with an escape before it `M-BSpace`, as in 3.8. It used to be `C-h`,
  because the erase character was looked for after control bytes had become
  Ctrl keys.
- Inside a bracketed paste the server waits up to 500 ms for the rest of a
  paste end marker that arrives in pieces, as 3.8, where it waited only the
  escape time and then passed the pieces on as keys.
- An escape before a paste marker from the terminal is a key of its own, as in
  3.8. It used to make a meta paste marker, which reached the pane as the raw
  bytes also when the pane had not asked for bracketed paste.
- A line of a pane is drawn as tmux 3.8 draws it: text in the same style goes
  out in one piece, empty stretches are cleared at once, and a wide character
  cut by the edge of what is drawn is cleared with its own background. A redraw
  of a pane, synchronized output, text over wide characters, inserts and
  deletes now put the same bytes on the terminal as 3.8.
- `fill-character` is a format, as in 3.8. It is expanded with `is_inside` and
  `is_outside`, and its first cell, with its style, fills what a client shows
  outside the window. An empty value now gives spaces. The default is
  `#{?is_inside, ,#[acs]~}` and draws what it drew before (3.8's default also
  sets theme colours, which tmux-rs does not have yet).
- `pane-border-lines` has the value `spaces`.
- What a client shows of a window is drawn from a scene, as in 3.8: the panes,
  borders and pane status lines of each line are worked out once and kept until
  the layout changes, and a line is drawn with its borders. With split panes
  the terminal now gets the same bytes as from 3.8 for redraws, inserts and
  deletes, scrolling and the alternate screen. With arrows as
  `pane-border-indicators` every border next to the active pane has one, and
  numbered border lines show the pane's number on the border of a single pane.
  Borders follow the window's active pane.

- A tab that a program writes over empty cells is kept as a tab, as in 3.8.
  Copy mode copies it as a tab and no longer as spaces, `capture-pane` prints a
  tab, a search for a tab in copy mode finds it, and `#{mouse_line}` and
  `#{copy_cursor_line}` have it. A tab over text still only moves the cursor.
  Tabs wider than 21 columns, which only happen with tab stops cleared, are
  still spaces (3.8 keeps them up to 32 columns).
- Word motions in copy mode treat tabs and Unicode whitespace (a no-break
  space, an ideographic space and others) as blank, and step over a tab as one
  character.
- `#{copy_cursor_word}` and `#{copy_cursor_line}` are read from the pane's
  contents. They no longer contain the position text copy mode draws at the top
  right.

- A client that shows part of a bigger window follows the cursor so that the
  cursor's row is the last one it shows, as in 3.8. Before, the cursor's row
  was kept in the middle.

- Clearing part of the screen and drawing an image in a window bigger than the
  client use the right rows under a status line at the top, as in 3.8.  Before,
  the last row the client shows was left out, and with the window scrolled the
  status line's row was cleared.

- The application escape mode (mintty's `ESC [ ? 7727 h`) is turned on only for
  a terminal with the `appesc` feature, through the `Enesc` and `Dsesc`
  capabilities, as in 3.8. Before, every VT100 like terminal was sent it.

- The server option `clear-on-attach` (3.8). When it is off, tmux does not
  enter the alternate screen when a client attaches. It scrolls what the
  terminal shows away, so that it stays in the terminal's scrollback.

- A progress bar that a program sets (`OSC 9;4`) is passed on to the terminal
  of a client whose current window has that pane active, when the terminal has
  the `progressbar` feature (3.8).

- A bell reaches the terminal before the cursor is put back after the output
  that rang it, as from 3.8. Alerts, and the other work tmux puts off until its
  current step is done, now run in the same turn of the event loop and no
  longer in the next one.

- A curly, double, dotted or dashed underline is no longer drawn as a plain
  underline on a terminal without styled underlines (no `Smulx`). Nothing is
  drawn, as 3.8 does and as the program would get from that terminal itself.

- Terminal features follow 3.8: the new features `appesc`, `progressbar` and
  `utf8` (which makes the client one with UTF-8), and the capabilities `Dsesc`,
  `Enesc`, `ind` and `Spb` in `terminal-overrides`. Features named with `-T` or
  `-2` now mean the same to a tmux 3.8 server or from a 3.8 client: the two
  disagreed about which feature a bit stands for, so `-T RGB` across the two
  turned on other features.
- A feature can be taken out in `terminal-features` with `@` after its name
  (`xterm*:title@`), as in 3.8. It then stays off for that terminal even when
  tmux would turn it on by itself.
- The features tmux assumes for a terminal it recognizes are 3.8's: tmux itself
  has `extkeys` and `progressbar`, mintty `appesc`, iTerm2 `progressbar`, and
  foot, WezTerm, Ghostty and Rio have entries (they are not recognized by their
  answers yet).
- An `Ms` capability (set the clipboard) that writes nothing is removed from a
  terminal's description, as 3.8 does.
- The `cstyle` feature no longer replaces the cursor style sequences (`Ss`,
  `Se`) that a terminal has from terminfo.

- The `key` and `failed-key` values of `remain-on-exit` (tmux 3.8): the pane
  stays after its program exits (with `failed-key`, only after a failure) and
  closes at the next key typed into it.
- A read-only client (`attach -r`) can use copy mode, as in tmux 3.8: it can
  enter it, move and scroll, but not select, copy, search or jump.  `send-keys`
  to a read-only client fails unless it is `-X`.
- A mouse drag that starts on the status line stays a status line drag when it
  moves over a pane, as in tmux 3.8, so it no longer runs the pane's drag
  bindings.
- The `backspace` option is sent as in tmux 3.8: `C-h` sends `^H` (it sent
  DEL), and with modifiers (`C-BSpace`) the option's key takes them (nothing
  was sent).
- A `backspace` option that is not one byte (`DC`, `Left`, a Unicode character)
  sends that key, so `set -s backspace DC` sends what Delete sends. tmux 3.8
  sends one meaningless byte.
- `list-keys` lists bindings in tmux 3.8's order: special keys before mouse
  keys, and mouse keys by kind as 3.8 has them (`WheelDown` before `WheelUp`).
- User keys go up to `User1000`, as in tmux 3.8. `list-keys` lists `User1000`
  under its own name, where tmux 3.8 cuts it to `User100`.
- The mouse finds panes and borders as tmux 3.8 does: a click on a pane's
  status line (`pane-border-status`) is on that pane's border, so dragging it
  resizes the right panes, and a drag stays with the pane it started in (over
  another pane it runs no binding). A drag ends with the button of the report
  that ends it, the release of button 10 is `MouseUp10` (it was `MouseUp1`),
  and buttons without a name make keys that run no binding, where nothing was
  made before.
- A click on a `range=control` range of the status line or of a pane's status
  line is a `Control0` to `Control9` key (`MouseDown1Control3`), as in tmux
  3.8.
- The targets `@`, `{active}` and `{current}` (tmux 3.8) are the client's
  current window and its active pane. tmux 3.8 leaves the session out of such a
  target and crashes in commands that use it (`select-window -t@` from a
  binding), tmux-rs sets it.
- Mouse bindings of tmux 3.8: the wheel in a pane on the alternate screen is
  sent to the program instead of entering copy mode, and `C-` with a click on
  the window list swaps that window with the current one.
- The default `pane-border-format` is tmux 3.8's: with the mouse on, a pane's
  status line ends in buttons, `[z]` zooms the pane and `[x]` asks whether to
  kill it. `[f]` does nothing yet (floating panes).
- `list-commands` finds the command it is given as tmux 3.8 does: by alias,
  full name or a unique prefix, with an error for a name that is unknown or
  could be several commands.

### Fixed

- `run-shell -C -d` with no command waits and runs nothing. It stopped the
  server, as it does in tmux 3.8.
- `run-shell` prints its command's output as the command wrote it, as tmux 3.8
  does, also bytes that are not UTF-8, which it replaced with a marker.
- A file that a client cannot read (`source-file` given a directory) is an
  error again, "Input/output error" as in tmux 3.8, instead of an empty file.
- A read-only client can no longer close a dead pane by pressing a key when
  `remain-on-exit` is `key`, which also closed the window or the session. This
  follows tmux after 3.8 (upstream 99e3c06d), 3.8 itself still lets it.
- A tree mode menu (choose-tree and the other tree modes) that could not open
  because its window had gone kept its memory and a reference on the mode.
- `list-keys` printed `%s-invalid-utf8` in place of a command, a key or a table
  name holding bytes that are not valid UTF-8, and U+FFFD in place of such
  bytes in a note. Commands and notes are now printed as they are, and the
  errors show such bytes as U+FFFD.
- `server-access` with a user or group name that is not valid UTF-8 crashed the
  server. Such a name is now looked up as it is and reported as unknown, as in
  tmux.
- `list-keys -P` with a prefix that is not valid UTF-8 crashed the server. The
  prefix is now printed as it was given, as in tmux.
- Copying or appending a string that does not fit into a fixed buffer no longer
  writes one byte past it. This happened for a user range (`range=user|...`) of
  16 or more characters, a socket path at the limit, long command arguments and
  terminal names. A custom layout too long for its buffer is now an error, as
  in tmux, instead of being cut.
- A key binding on a character outside ASCII (`bind é ...`) was listed by
  `list-keys` as a replacement character.
- A user key above `User255` was listed by `list-keys` under a wrong name
  (`User300` as `User44`).
- `send-keys` and `send-prefix` show their target and keys as optional in
  `list-commands`, as tmux does.
- `new-session -x` and `-y` (and the default size) apply when another client is
  attached elsewhere with `window-size latest`, as in tmux 3.8.
- A double click that the click timer fires while the mouse is dragging no
  longer ends the drag, as in tmux 3.8.
- A focus event from the terminal between the prefix and the next key no longer
  ends the prefix, as in tmux 3.8.
- The output of `run-shell -b` without `-t` goes to the active pane of the
  session of the client that ran it, as in tmux 3.8, instead of the pane of the
  most recent session.
- The server no longer crashes when the mouse button is released over a
  separator line of a menu.
- The server no longer stops on Home, End or Page Down in a menu whose items
  are all disabled.
- A popup can be moved by its border with the left mouse button again. A press
  on the border opened the popup's menu instead, and the right button on the
  top or left border, which should open it, did nothing.
- The server no longer stops when a menu is opened with the mouse near the top
  of the window, as the default menu of a pane is with the right button.
- Typed input and pastes reach a pane faster: a megabyte typed at a client took
  5.4 s and now takes about 2.2 s (tmux 3.8: 2.6 s). The server converted the
  waiting input to text for a debug message after every key, also with no log
  open, every finished key moved the whole queue of waiting keys, the options
  were looked up by name several times for every key, and on machines whose
  clock needs a system call (hpet) every key asked for the time once more than
  tmux does.
- The end of a program's output could be lost when it exited on a busy machine:
  the server asked how much output was waiting before the kernel had delivered
  all of it, and closed the pane. It now makes the kernel deliver it first.
- An empty colour answer from the terminal that ends in a BEL (`ESC ] 10 ;
  BEL`) stopped the server with a panic.
- An empty `user-keys` entry (`set -s user-keys[0] ''`) stopped the server with
  a panic as soon as a client was attached.
- Extended keys from the terminal (`ESC [ 27 ; 5 ; 97 ~` and `ESC [ 97 ; 5 u`)
  are recognised. No such key was: with `extended-keys` on, keys like `C-S-a`,
  `C-Tab` or `C-Enter` arrived at the pane as the raw sequence and matched no
  binding.
- With `extended-keys-format csi-u` an extended key was written to a pane
  without its final `u` (`ESC [ 97 ; 6` for `C-S-a`), so the program saw a
  sequence that never ended.
- A mouse report from the terminal with a number too long for 32 bits no longer
  stops a debug build of the server with a panic.
- A byte from the terminal that is not valid UTF-8, or a character cut short,
  is dropped as in tmux. A debug build of the server stopped with a panic when
  such a byte was passed on to a pane.
- On a terminal without the forms of delete character, delete line and insert
  line that take a count (`dch`, `dl`, `il`), one sequence too few was written,
  so deleting three characters deleted two and deleting one did nothing until
  the next redraw.
- `show-messages -T` wrote past a buffer for a terminal capability longer than
  127 bytes in its printed form (a long `terminal-overrides` value, for
  example) and printed garbage for it. The value is cut at 127 bytes, as tmux
  does.
- A terminal that terminfo does not know is refused with tmux's message
  (`missing or unsuitable terminal: NAME`), and a hardcopy terminal with `can't
  use hardcopy terminal: NAME`, which was not refused before.
- The client tells the server that a terminal lacks `am`, `bce` or `xenl`, as
  tmux does, where it left the flag out.
- `select-line` in copy mode selected two lines: the line the cursor is on and
  the next. It selects one line again, and as many as its prefix says.
- A search for a tab in copy mode (`send-keys -X search-forward-text` with a
  tab) could hang the server. A tab in the text to search for now counts as one
  column, as in tmux 3.8.
- A debug build crashed when a client showed part of a window larger than
  itself with pane status lines on and the status line of a pane was cut at the
  right edge.

### Changed

- Release builds use one codegen unit. The binary is about 15% smaller.

## 0.4.0 (2026-11-30)

This release brings formats, pane output and the input parser to tmux 3.8.
Formats are expanded by a new engine with 3.8's modifiers, loops and variables.
Programs in panes get synchronized output (mode 2026), answers to mode, cursor
style and theme queries, shell integration marks (OSC 133) with new format
variables and hooks, a progress bar (OSC 9;4), and palette and clipboard
questions that are passed on to the terminal, with the new `get-clipboard`
option. Titles and window names set by programs are now cleaned as 3.8 cleans
them, so a title with a backslash shows it doubled. Output from a pane reaches
the client about 20% faster and is as fast as tmux 3.8 in a full width pane.
Among the fixes are `capture-pane -P` printing memory of the server and
several crashes of debug builds.

### Compatibility with tmux 3.8

- Formats are expanded by a new engine written at tmux 3.8's semantics. It adds
  else-if chains and the implied empty else in `#{?}`, `&&` and `||` with any
  number of arguments, `!` and `!!`, the `R` (repeat), `A` (animation in status
  lines), `c/f` and `c/b` (colour escapes) and `I` (client terminal and
  environment) modifiers, the `O:` (options) and `V:` (environment) loops,
  `t/r` and `t/d`, the `window_before_active`, `window_after_active`, `next_`
  and `prev_` variables in `W:` loops, `q` escaping braces, tab and newline,
  and 3.8's limits. Times that cannot be converted print nothing. Formats are
  expanded as bytes, and parsed formats are cached, which makes status lines
  cheaper to draw.
- A program can ask whether a mode is set (DECRQM, `CSI ? Ps $ p` and `CSI Ps $
  p`): cursor keys, origin, wrap, cursor blinking and visibility, the alternate
  screen, the mouse modes, focus events, bracketed paste, synchronized output,
  theme updates and insert mode.
- A program can ask for the cursor style (DECRQSS, `DCS $ q SP q ST`).  The
  default cursor style (`CSI 0 SP q`) also gives blinking back to the
  cursor-style option, repeat (`CSI b`) repeats a line drawing character as
  one, and a popup's program can use passthrough when allow-passthrough is on
  for new windows.
- A program can ask whether colours are dark or light (`CSI ? 996 n`) and ask
  to be told when that changes (mode 2031). tmux-rs answers from the pane's
  background colour: the window style, a colour the program set with OSC 11, or
  the terminal's background. It does not yet use a theme the terminal itself
  reports.
- The answer to a palette query (OSC 4) names the entry (`OSC 4 ; index ;
  rgb:... ST`), a sequence may ask for several entries, and entries above the
  first eight are answered too.
- Titles, paths and window names set by a program in a pane are cleaned as tmux
  3.8 cleans names: a backslash is doubled and `#(` cannot start a shell
  command when the text is expanded as a format. An APC string is a title only
  for a pane with allow-set-title on, OSC 7 sets a path only for a pane, and
  the title stack keeps ten titles.  `rename-window` refuses a name with
  control characters ("invalid window name").
- The `input-buffer-size` option: how large a string from a program (an OSC
  title, a sixel image) may grow before it is dropped. The default is 1 MiB as
  before.
- The `get-clipboard` option. A program that asks for the clipboard (OSC 52
  with `?`) gets nothing (`off`), the newest paste buffer (`buffer`, the
  default), or what the terminal of the client used last answers (`request`,
  and with `both` a paste buffer is made of it too). The answer names the
  clipboard that was asked for. A popup's program can set the clipboard.
- A program that asks for a palette entry it did not set (OSC 4 with `?`) gets
  the terminal's colour: the question is passed to the terminal of the client
  used last. While such a question is open, later answers to the program wait,
  so they arrive in the order asked.  A terminal that does not answer is given
  up after half a second.
- A program's progress bar (OSC 9;4) is kept for its pane and shown by the new
  format variables `pane_pb_state` and `pane_pb_progress`. It is not yet passed
  on to the terminal.
- Shell integration marks (OSC 133) beyond the prompt and output starts: N, P
  (with `k=s` for a continuation prompt), B, I and D with the exit status. A
  pane knows when its shell last showed a prompt and when its last command
  started and ended, with the format variables `pane_last_prompt_time`,
  `pane_command_start_time`, `pane_command_end_time`, `pane_command_running`,
  `pane_command_duration` and `pane_command_status`, and the hooks
  `pane-shell-prompt`, `pane-command-started` and `pane-command-finished` fire.
- A client whose `COLORTERM` is `truecolor` or `24bit` gets the RGB terminal
  feature, one with `256` in it the 256 colour feature.
- tmux 3.8's format variables bracket_paste_flag, buffer_full, client_colours,
  cursor_blinking, cursor_colour, cursor_shape, cursor_very_visible,
  history_added, history_collected, history_generation, pane_flags,
  pane_last_output_time, pane_output_generation, pane_pipe_pid,
  pane_private_modes, pane_start_command_list, pane_x, pane_y,
  pane_zoomed_flag, session_active, session_activity_flag, session_alert,
  session_bell_flag, session_silence_flag, sixel_support, window_manual_width
  and window_manual_height.
- Option values, pane titles and other values that are not UTF-8 keep their
  bytes in formats and in what commands print, as in tmux 3.8.  Before, they
  became U+FFFD or the whole line was replaced by an error marker.
- The `set-default` style replaces the default colours and attributes for the
  rest of a status line, and `link=` and `nolink` make text a hyperlink (sent
  to the terminal in builds with the `hyperlinks` feature).
- Styles accept 3.8's `range=control|N` (N from 0 to 9). Clicks on such a range
  do nothing yet, 3.8's `Control0` to `Control9` mouse keys are not ported.
- Synchronized output (`DECSET 2026`), as in tmux 3.8: while a program has the
  mode on, its changes to the pane are not drawn. When it turns the mode off,
  or after a second, the lines that changed are drawn at once.  Programs that
  use it no longer flicker. `synchronized_output_flag` and `pane_private_modes`
  report the mode.
- Text written over half of a wide character leaves the other half blank in the
  character's background colour, as in tmux 3.8, where it became the default
  colour. The padding cell of a wide character has its background too.
- The `variation-selector-always-wide` server option of tmux 3.8, on by
  default. Turned off, variation selector 16 no longer makes the character
  before it two columns wide.
- A line a shell marked as a prompt or as the start of output (OSC 133) keeps
  the mark when the line is cleared, so `previous-prompt` and `next-prompt`
  still find a prompt the shell drew again.
- A combining character that makes the one before it wide is drawn as in tmux
  3.8: the terminal's cursor is placed again before and after it.  The first
  character drawn in a pane that is not the active one no longer does that. A
  pane in a mode always draws in a synchronized update.

### Fixes

- `capture-pane -P` without `-C` printed memory of the server instead of the
  pane's pending input.
- An escape sequence with exactly 24 parameters is ignored, as tmux does.
  tmux-rs applied it.
- Output from a pane reaches the client about 20% faster. Every read from a
  pane and every command ran all format callbacks for a log that was switched
  off, among them a lookup of the user in /etc/passwd.
- In builds linked against musl, such as the release packages, a format with a
  lone `%` or another conversion musl does not know (a status line showing
  `50%`, or the `%%` operator of `#{e|...}`) expanded to nothing where it was
  expanded with the time. Such formats now come out as with glibc, and `%k`,
  `%l` and `%P` work too.
- A forward search in copy mode with emacs keys left the cursor one cell into
  the match. It is now after the match, as in tmux 3.8. With history above the
  screen the same search stopped debug builds.
- `previous-prompt` in copy mode stopped debug builds of the server.
- Cursor right (`CSI C`) after a line filled to its last column stopped debug
  builds of the server.
- `display-message` to a client whose status line is off stopped debug builds
  of the server.
- Erasing the screen above the cursor (`ESC [ 1 J`) in a pane in copy mode that
  had a sixel image made the server crash.
- A line feed at the bottom of a scroll region that is not the whole pane, once
  the pane had history, made the server crash or moved the wrong lines into the
  history.
- A click on the column after a window in the status line selected that window.
  Ranges now end where their text ends, as in tmux 3.8.
- `#[list=focus]` or a list marker outside a list stopped the rest of the line
  from being drawn.
- A `NAME=value` line in a configuration file made the server crash when it
  started the first pane. This came with 0.3.0 and broke configurations and
  themes that set variables this way.
- A negative or very large precision in the `e` format modifier, as in
  `#{e|+|f|-3:1,2}`, made the server crash. The precision is now limited to 100
  either way as in tmux 3.8, and a negative one prints six digits.
- A very large or very negative width in the `=` and `p` format modifiers made
  the server crash or hang building a huge string. Widths beyond 10000 either
  way are now ignored, as in tmux 3.8.
- The `b` format modifier (basename) made the server crash on an empty value,
  on `/` and on a path ending in `..`. It now gives what POSIX basename gives.
- A negative width in the `p` format modifier wrote past the end of its buffer
  and padded by the whole width. It now pads up to the width.
- `#{s/^/x/:...}` dropped the first character of the value, and an empty
  pattern in `s` inserted the replacement between every character. Both now
  behave as in tmux 3.8, as does a backslash at the end of the replacement.
- `pane_at_top` and `pane_at_bottom` print 1 or 0 instead of true or false,
  `config_files` no longer ends with a comma, `history_bytes` and
  `history_all_bytes` give the sizes tmux 3.8 gives, and `#{C:...}` gives 0
  instead of the pane height when nothing matches.
- `pane_tabs` and other format variables built from a list could print bytes
  from after the value.

## 0.3.0 (2026-11-26)

This release is mostly about correctness. Names that are not UTF-8 no longer
crash the server, whether they name a session, a group, a key table, a
`wait-for` channel or an environment variable, and a target that is not UTF-8
is now reported as not found instead of acting on the current session. Session
names follow the 3.8 rules. New panes and jobs get the environment 3.8 builds,
including `COLORTERM`, variables removed with `set-environment`, and `SHELL`.
Grouped sessions, linked windows and the last window stack behave as in 3.8,
which fixes a server crash when starting a new group by name and several window
flags and formats.  `run-shell -E` is new. One deliberate difference from 3.8
is listed below.

### Compatibility with tmux 3.8

- New panes and jobs get `COLORTERM=truecolor` with `TERM`, as in 3.8.
- The `set-environment` and `show-environment` usage says `variable`, as in
  3.8.
- `bind-key` without a command only changes what it is given: `-N` sets the
  note and `-r` makes the key repeat, without clearing the other.
- `run-shell`, `if-shell` and `#()` leave `SHELL` as the environment has it.
  Only popups set it to `default-shell`.
- `show-messages -J` lists the newest job first.
- `run-shell -E` shows the command's standard error as well.
- `#{window_linked}` and `#{window_linked_sessions}` are right for grouped
  sessions: a window in a group counts as linked, and a group counts as one
  session.
- Killing a session's last window fires `session-closed` before
  `window-unlinked`, as in 3.8.
- `swap-window` keeps the marked pane marked.
- Session names are checked as in 3.8: `:` and `.` are kept and an empty name
  is allowed, while names with control characters (a tab included) or bytes
  that are not UTF-8 are refused with `invalid session name`, and such group
  names with `invalid session group name`.

### Differences from tmux 3.8

- `run-shell -d` with a target session that is killed during the delay runs the
  command with the global environment. tmux 3.8 (and earlier tmux-rs) kept the
  killed session until then and used its environment.  See "Differences on
  purpose" in the README.

### Fixes

- A variable removed with `set-environment -u` or `-r` no longer reaches new
  panes and jobs when the server process itself had it. They now get exactly
  the environment tmux builds, as in tmux.
- A variable name that is not UTF-8 in the environment no longer crashes the
  client or the server, and `show-environment` prints names and values as they
  are instead of replacing bytes that are not UTF-8.
- A key table or `wait-for` channel name that is not UTF-8 no longer crashes
  the server.
- A client whose key table lost its last binding no longer reads freed memory.
  As in tmux, its next key goes to the root table.
- `bind-key` and `unbind-key` report an unknown key as `unknown key: X`, as
  tmux does.
- `new-session -t` with a group name that is not a session no longer crashes
  the server.
- A session or group name that is not UTF-8 no longer crashes the server.
- A target (`-t` or `-s`) that is not UTF-8 is reported as not found. It used
  to act on the current session, so `kill-session -t` with such a name killed a
  session.
- `#{window_stack_index}` is 0 for a window that is not on the last window
  stack, instead of the size of the stack.
- A window waits to be resized until it is the current window of an attached
  session, as in tmux.
- Clicking past the last item in a `choose-tree` preview selects nothing,
  instead of the last item.

## 0.2.0 (2026-11-26)

This release brings the command prompt up to tmux 3.8. Prompts are drawn
through the new `message-format` option and show the terminal cursor, which
four new options style. They can open inside a pane with `command-prompt -P`,
and the searches and prompts of the tree modes open inside the mode. The mouse
moves the cursor and picks completions, and the editing keys behave as in 3.8.
`paste-buffer` now escapes what it pastes, as 3.8 does. Releases now come with
.deb and .rpm packages and tarballs for x86_64 and aarch64 Linux, with a static
binary linked against musl.

### Compatibility with tmux 3.8

- The `message-format` option decides how prompts and messages are drawn, and
  `message-style` and `message-command-style` are expanded with the prompt
  formats (`prompt_input`, `prompt_flags`, `prompt_type` and others).
- The prompt shows the terminal cursor at the input instead of a reversed cell.
  The new options `prompt-cursor-style`, `prompt-cursor-colour`,
  `prompt-command-cursor-style` and `prompt-command-cursor-colour` set its
  shape and colour.
- `command-prompt -P` opens the prompt in a pane, over its last line, and fires
  the new `pane-prompt-opened` and `pane-prompt-closed` hooks. The copy mode
  bindings that prompt use it, as in 3.8.
- `command-prompt -C` keeps the panes updating while the prompt is open, `-e`
  closes the prompt on Backspace when it is empty, and `-l` takes the `-p` and
  `-I` values as one prompt.
- Searching and filtering in the tree, buffer, client and customize modes, and
  the prompts of tree and customize mode, open inside the mode.
- A left click in the prompt moves the cursor or picks a completion.
- Prompt editing as in 3.8: C-v inserts the next key as it is, keypad keys
  insert their text, Escape in vi mode moves the cursor left, cursor keys leave
  an incremental prompt, and Tab shows the possible completions inline after
  the text. Only command names are completed.
- There are two prompt types, `command` and `search`, so `command-prompt -T
  target` and `-T window-target` fail as in 3.8.
- Fuzzy matching in formats with the `z` and `p` flags of the `m` modifier.
- `paste-buffer` escapes control characters and bytes that are not UTF-8, so a
  paste cannot send escape sequences to a program. `-S` pastes the buffer as it
  is.
- Command output is no longer escaped.

### Fixes

- `show-buffer` printed garbage to control mode clients.
- Killing the pane that tree mode runs in, from the mode's own kill prompt, no
  longer crashes the server (tmux 3.8 crashes).

### Changes

- tmux-rs builds and passes its tests linked against musl.
- Releases on GitLab and GitHub with .deb and .rpm packages and tarballs for
  x86_64 and aarch64 Linux. The binary is static, so the packages install on
  any distribution release. They recommend ncurses-base for the terminfo
  database.

## 0.1.0 (2026-11-24)

The first release of this fork, which continues the original port by Collin
Richards. tmux-rs now aims for compatibility with tmux 3.8 instead of 3.5a.

### Compatibility with tmux 3.8

- The client-server protocol of tmux 3.8. A tmux-rs client can talk to a tmux
  3.8 server and the other way around.
- The bug, crash and leak fixes from tmux 3.6 to 3.8 that apply to the code
  ported from 3.5a, and the 3.8 robustness checks: malformed client messages
  drop the client, and the server checks the peer's user ID.
- The 3.8 option defaults, and the 3.8 default key bindings that need no new
  features.
- Sorting with `-O` and `-r` in the list commands, `switch-client -O`, and next
  and previous session in sort order. `list-keys` uses a format, as in 3.8.
- Events and hooks as in 3.8: the new events and their payloads, events
  delivered when they happen, `set-hook -E`, user hooks in `show-hooks`, and
  `wait-for -E` with `-F`, `-v`, `-l` and `-w`.
- Hook monitors: `set-hook -B`, `-T` and `-u -B`, and `show-hooks -B`.
- Control mode subscriptions (`refresh-client -B`) checked as in 3.8.
- Array options with named items, such as `command-alias[foo]`, and the 3.8
  error messages for options.
- `-F` on `show-options`, `show-window-options` and `show-hooks`, and the hook
  fire count and time.
- Lowering `history-limit` trims the history of existing panes.
- The 3.8 rules for paste buffer names, and renaming a buffer to its own name.
- The message log is numbered from 0, and `show-messages` works without a
  client.
- Server access lists with group entries.
- The default for `default-terminal` is chosen at build time from the terminfo
  entries that exist, as the configure script of tmux does.

### Fixes

- Many crashes, hangs, memory leaks and use after free bugs, both from upstream
  and in the port itself. Among them: `kill-pane -a` with many panes,
  `#{l:...}` in formats, customize mode freeing a name twice, `set-buffer -w`
  and `load-buffer` using freed data, and event callbacks using freed memory.
- Killing a window, or moving its last pane away, read the window after it was
  freed.
- The server could redraw a client whose terminal had just closed, using freed
  memory.
- Five pane hooks had misspelled names, so `set-hook pane-focus-in` failed.
- `set-option` and the paste buffer commands no longer change values that are
  not valid UTF-8, and the client no longer panics on such arguments.
- The copy mode position indicator was one column off.
- Output written by a pane just before it exits is no longer lost.
- A NUL byte from a pane no longer rings the bell.
- `refresh-client -f` had no effect.
- Client flags were never set from the command line.

### Changes

- The event loop is [calloop] instead of libevent.
- tmux-rs no longer links against ncurses. It reads the terminfo database with
  [terminfo-lean].
- Character widths come from [unicode-width] instead of utf8proc.

### Internals

- The code is split into a workspace of crates: tmux-types, tmux-utf8,
  tmux-grid, tmux-protocol, tmux-compat, tmux-regsub, tmux-log and tmux-event,
  with project tooling in xtask.
- All C trees and lists are replaced by Rust collections, sessions, windows,
  panes and clients live in registries keyed by ID, and layout cells in an
  arena.
- The grid, the input parser and the event API have safe interfaces.  Paste
  buffers, the message log, the server access list, sorting, events, monitors
  and options are safe Rust modules without `unsafe`.
- Functions that need their callers to uphold something are marked `unsafe`,
  and a per-file limit on `unsafe` makes sure it only goes down.
- Over 1,100 tests. The integration tests run against tmux 3.8 as the client,
  the server or both, and compare options, commands and key bindings with it.

[calloop]: https://crates.io/crates/calloop
[terminfo-lean]: https://crates.io/crates/terminfo-lean
[unicode-width]: https://crates.io/crates/unicode-width

## 0.0.3

- Add sixel support
- Improved macOS installation process
- Change tmux-rs socket path to /tmp/tmux-rs-1000/
- Refactoring to use more Rust idioms and reduce unsafe code
- Fixed unnecessary cursor updates causing high CPU usage
- Fixed panic in debug build due to subtraction overflow in `grid_view_delete_cells`
- Fixed path display issues (due to incorrect strrchr implementation)
- Fixed mouse mode issues (selecting window by mouse, etc.)
- Fixed multiple bugs due to incorrect bitwise negation translation
- Fixed memory leak due to shadowing
- Fixed clear terminal on vim close (alternate screen check in `screen_write_alternateoff`)
- Fixed broken display-message command
- Fixed hex color parsing logic

## 0.0.2

- macOS and linux aarch64 supported added
- fixed numerous crashes
- fixed broken command line argument parsing
- Slightly improved panic log generation
- XDG\_CONFIG\_HOME now included in default config path
- added support to configure some variables at build time using environment variables:
  - TMUX\_VERSION
  - TMUX\_CONF
  - TMUX\_SOCK
  - TMUX\_TERM
  - TMUX\_LOCK\_CMD

## 0.0.1

initial release

