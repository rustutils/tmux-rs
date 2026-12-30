use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use tmux_grid::GRID_DEFAULT_CELL;
use tmux_types::Colour;

use super::*;
use crate::window::mode::ScreenRef;
use crate::environ::Environ;
use crate::format::FormatType;
use crate::input::parser::InputParser;
use crate::links::{WinlinkFlags, WinlinkId};
use crate::modes::copy::WINDOW_COPY_MODE;
use crate::pane::terminal::{PaneTerminal, SyncDirty};
use crate::paste::store::PasteStore;
use crate::server::client::{ClientFlag, ClientId};
use crate::tty::TtyFlags;
use crate::window::WindowId;
use crate::window::size::WindowSizeOption;
use crate::window::state::WindowState;

/// A host that answers from its fields.
#[derive(Default)]
struct TestHost {
    host_name: Option<Vec<u8>>,
    windows: Vec<Winlink>,
    current: Option<Winlink>,
    last: Vec<Winlink>,
    group: Option<SessionGroup>,
    marked: Option<SessionId>,
    clients: Vec<ClientSummary>,
    session_names: Vec<(SessionId, String)>,
    marked_winlink: Option<WinlinkId>,
    window_links: Vec<Winlink>,
    zoomed: bool,
    window_size: i64,
    pane_window: Option<Window>,
    pane_mode: Option<&'static WindowMode>,
    pane_option: i64,
    pane_styles: Option<(GridCell, GridCell)>,
    argv: Vec<Vec<u8>>,
    current_command: Option<Vec<u8>>,
    marked_pane: Option<PaneId>,
    now: Timestamp,
}

impl VarsHost for TestHost {
    fn host_name(&self) -> Option<Vec<u8>> {
        self.host_name.clone()
    }
    fn pid(&self) -> u32 {
        42
    }
    fn uid(&self) -> u32 {
        1000
    }
    fn user(&self) -> Option<Vec<u8>> {
        None
    }
    fn socket_path(&self) -> Vec<u8> {
        b"/tmp/s".to_vec()
    }
    fn version(&self) -> &'static str {
        "next"
    }
    fn start_time(&self) -> Timestamp {
        Timestamp { sec: 7, usec: 0 }
    }
    fn config_files(&self) -> Vec<Vec<u8>> {
        vec![b"/a".to_vec(), b"/b".to_vec()]
    }
    fn next_session_id(&self) -> u32 {
        3
    }
    fn session_count(&self) -> usize {
        2
    }
    fn session_windows(&self, _s: SessionId) -> Vec<Winlink> {
        self.windows.clone()
    }
    fn session_current(&self, _s: SessionId) -> Option<Winlink> {
        self.current
    }
    fn session_last_windows(&self, _s: SessionId) -> Vec<Winlink> {
        self.last.clone()
    }
    fn session_group(&self, _s: SessionId) -> Option<SessionGroup> {
        self.group.clone()
    }
    fn session_name(&self, s: SessionId) -> Option<String> {
        self.session_names.iter().find(|(id, _)| *id == s).map(|(_, n)| n.clone())
    }
    fn marked_session(&self) -> Option<SessionId> {
        self.marked
    }
    fn marked_winlink(&self) -> Option<WinlinkId> {
        self.marked_winlink
    }
    fn window_winlinks(&self, _w: WindowId) -> Vec<Winlink> {
        self.window_links.clone()
    }
    fn window_linked_anywhere(&self, _w: WindowId) -> bool {
        self.window_links.len() > 1
    }
    fn window_linked_sessions(&self, _w: WindowId) -> u32 {
        self.window_links.len() as u32
    }
    fn window_zoomed(&self, _w: WindowId) -> bool {
        self.zoomed
    }
    fn window_modal(&self, _w: WindowId) -> bool {
        false
    }
    fn window_option(&self, _w: &Window, _name: &str) -> i64 {
        self.window_size
    }
    fn clients(&self) -> Vec<ClientSummary> {
        self.clients.clone()
    }
    fn client_session(&self, _c: &Client) -> Option<SessionId> {
        None
    }
    fn with_pane_window(&self, _wp: &WindowPane, f: &mut dyn FnMut(&Window)) {
        if let Some(w) = &self.pane_window {
            f(w);
        }
    }
    fn pane_screen<'a>(&self, wp: &'a WindowPane) -> Option<ScreenRef<'a>> {
        Some(ScreenRef::Plain(wp.base_screen()))
    }
    fn pane_mode(&self, _wp: &WindowPane) -> Option<&'static WindowMode> {
        self.pane_mode
    }
    fn pane_option(&self, _wp: &WindowPane, _name: &str) -> i64 {
        self.pane_option
    }
    fn pane_styles(&self, _wp: &WindowPane) -> (GridCell, GridCell) {
        self.pane_styles.unwrap_or((GRID_DEFAULT_CELL, GRID_DEFAULT_CELL))
    }
    fn pane_start_command(&self, _wp: &WindowPane) -> String {
        self.argv.iter().map(|a| String::from_utf8_lossy(a)).collect::<Vec<_>>().join(" ")
    }
    fn pane_argv(&self, _wp: &WindowPane) -> Vec<Vec<u8>> {
        self.argv.clone()
    }
    fn pane_current_command(&self, _wp: &WindowPane) -> Option<Vec<u8>> {
        self.current_command.clone()
    }
    fn pane_current_path(&self, _wp: &WindowPane) -> Option<Vec<u8>> {
        None
    }
    fn marked_pane(&self) -> Option<PaneId> {
        self.marked_pane
    }
    fn now(&self) -> Timestamp {
        self.now
    }
    fn with_mouse_pane(&self, _m: &MouseEvent, _f: &mut dyn FnMut(&WindowPane)) {}
    fn copy_mode<'a>(&self, _wp: &'a WindowPane) -> Option<&'a CopyMode> {
        None
    }
    fn word_separators(&self) -> CString {
        CString::default()
    }
    fn hyperlink(&self, _s: &Screen, _link: u32) -> Option<String> {
        None
    }
    fn client_in_default_table(&self, _c: &Client) -> bool {
        true
    }
    fn client_last_session(&self, _c: &Client) -> Option<String> {
        None
    }
    fn client_uid(&self, _c: &Client) -> Option<u32> {
        None
    }
    fn client_user(&self, _c: &Client) -> Option<Vec<u8>> {
        None
    }
    fn status_range(&self, _c: &Client, _x: u32, _y: u32) -> Option<StyleRange> {
        None
    }
}

/// A session with ID 1, named `name`, with `attached` clients.
fn session(name: &'static str, attached: u32) -> Session {
    Session {
        id: 1,
        name: Cow::Borrowed(name),
        cwd: Some("/tmp".into()),
        creation_time: Timestamp { sec: 100, usec: 0 },
        last_attached_time: Timestamp { sec: 200, usec: 0 },
        activity_time: Timestamp { sec: 300, usec: 0 },
        lock_timer: None,
        statusat: 0,
        statuslines: 1,
        options: std::ptr::null_mut(),
        flags: 0,
        attached,
        tio: None,
        environ: Rc::new(Environ::new()),
    }
}

/// A winlink of session 1 at `idx` with `flags`.
fn winlink(idx: i32, flags: WinlinkFlags) -> Winlink {
    Winlink {
        id: WinlinkId(idx as u32),
        idx,
        session: SessionId(1),
        window: WindowId(idx as u32),
        flags,
    }
}

/// The value of variable `name` for a session and host.
fn get(name: &str, s: Option<&Session>, host: &TestHost) -> VarValue {
    let mouse = MouseEvent::default();
    let vars = Vars {
        kind: FormatType::Session,
        session: s,
        winlink: None,
        window: None,
        pane: None,
        client: None,
        creator: None,
        buffer: None,
        mouse: &mouse,
        host,
    };
    (find(name.as_bytes()).unwrap().get)(&vars)
}

/// The value as text.
fn text(value: VarValue) -> Option<String> {
    match value {
        VarValue::None => None,
        VarValue::Bytes(b) => Some(String::from_utf8(b.into_owned()).unwrap()),
        VarValue::Time(t) => Some(format!("time {}", t.sec)),
    }
}

#[test]
fn the_table_is_sorted_and_found() {
    for pair in TABLE.windows(2) {
        assert!(pair[0].name < pair[1].name, "{} before {}", pair[0].name, pair[1].name);
    }
    assert_eq!(find(b"session_name").map(|v| v.name), Some("session_name"));
    assert!(find(b"no_such_variable").is_none());
}

#[test]
fn server_variables() {
    let host = TestHost {
        host_name: Some(b"box.example.org".to_vec()),
        ..TestHost::default()
    };
    let cases = [
        ("host", Some("box.example.org")),
        ("host_short", Some("box")),
        ("pid", Some("42")),
        ("uid", Some("1000")),
        ("user", None),
        ("socket_path", Some("/tmp/s")),
        ("version", Some("next")),
        ("start_time", Some("time 7")),
        ("config_files", Some("/a,/b")),
        ("next_session_id", Some("$3")),
        ("server_sessions", Some("2")),
    ];
    for (name, want) in cases {
        assert_eq!(text(get(name, None, &host)).as_deref(), want, "{name}");
    }
    // A host name that cannot be read is empty, not unset.
    assert_eq!(text(get("host_short", None, &TestHost::default())).as_deref(), Some(""));
}

#[test]
fn session_variables_need_a_session() {
    let host = TestHost::default();
    for var in TABLE {
        if var.name.starts_with("session_") && var.name != "session_format" {
            let f = var.get;
            let mouse = MouseEvent::default();
            let vars = Vars {
                kind: FormatType::Unknown,
                session: None,
                winlink: None,
                window: None,
                pane: None,
                client: None,
                creator: None,
                buffer: None,
                mouse: &mouse,
                host: &host,
            };
            assert_eq!(f(&vars), VarValue::None, "{}", var.name);
        }
    }
}

#[test]
fn session_variables() {
    let s = session("alpha", 2);
    let host = TestHost {
        windows: vec![
            winlink(0, WinlinkFlags::empty()),
            winlink(1, WinlinkFlags::WINLINK_BELL | WinlinkFlags::WINLINK_ACTIVITY),
            winlink(4, WinlinkFlags::WINLINK_SILENCE),
        ],
        current: Some(winlink(0, WinlinkFlags::empty())),
        last: vec![winlink(4, WinlinkFlags::empty()), winlink(1, WinlinkFlags::empty())],
        marked: Some(SessionId(1)),
        clients: vec![
            ClientSummary {
                name: b"c1".to_vec(),
                session: Some(SessionId(1)),
            },
            ClientSummary {
                name: b"c2".to_vec(),
                session: Some(SessionId(2)),
            },
            ClientSummary {
                name: b"c3".to_vec(),
                session: Some(SessionId(1)),
            },
        ],
        ..TestHost::default()
    };
    let cases = [
        ("session_name", Some("alpha")),
        ("session_id", Some("$1")),
        ("session_path", Some("/tmp")),
        ("session_format", Some("1")),
        ("session_created", Some("time 100")),
        ("session_last_attached", Some("time 200")),
        ("session_activity", Some("time 300")),
        ("session_attached", Some("2")),
        ("session_many_attached", Some("1")),
        ("session_attached_list", Some("c1,c3")),
        ("session_marked", Some("1")),
        ("session_windows", Some("3")),
        ("session_stack", Some("0,4,1")),
        ("active_window_index", Some("0")),
        ("last_window_index", Some("4")),
        ("session_alerts", Some("1#!,4~")),
        ("session_alert", Some("#!~")),
        ("session_activity_flag", Some("1")),
        ("session_bell_flag", Some("1")),
        ("session_silence_flag", Some("1")),
        ("session_grouped", Some("0")),
        ("session_group", None),
        ("session_group_list", None),
        // Without a client there is no active session.
        ("session_active", None),
    ];
    for (name, want) in cases {
        assert_eq!(text(get(name, Some(&s), &host)).as_deref(), want, "{name}");
    }
}

#[test]
fn session_group_variables() {
    let s = session("alpha", 1);
    let member = |id, name: &str, attached| GroupMember {
        id: SessionId(id),
        name: name.to_string(),
        attached,
    };
    let host = TestHost {
        group: Some(SessionGroup {
            name: "g".to_string(),
            size: 3,
            sessions: vec![member(1, "alpha", 1), member(2, "beta", 0), member(5, "gamma", 1)],
        }),
        clients: vec![
            ClientSummary {
                name: b"x".to_vec(),
                session: Some(SessionId(5)),
            },
            ClientSummary {
                name: b"y".to_vec(),
                session: Some(SessionId(9)),
            },
            ClientSummary {
                name: b"z".to_vec(),
                session: Some(SessionId(1)),
            },
        ],
        ..TestHost::default()
    };
    let cases = [
        ("session_grouped", Some("1")),
        ("session_group", Some("g")),
        ("session_group_size", Some("3")),
        ("session_group_attached", Some("2")),
        ("session_group_many_attached", Some("1")),
        ("session_group_list", Some("alpha,beta,gamma")),
        ("session_group_attached_list", Some("x,z")),
        ("session_attached_list", Some("z")),
    ];
    for (name, want) in cases {
        assert_eq!(text(get(name, Some(&s), &host)).as_deref(), want, "{name}");
    }
}

#[test]
fn buffer_variables() {
    let mut store = PasteStore::new();
    store.add("buffer", &b"two\nlines"[..], 50, 1234);
    let pb = store.top().unwrap().clone();
    let host = TestHost::default();
    let mouse = MouseEvent::default();
    let vars = Vars {
        kind: FormatType::Unknown,
        session: None,
        winlink: None,
        window: None,
        pane: None,
        client: None,
        creator: None,
        buffer: Some(&pb),
        mouse: &mouse,
        host: &host,
    };
    let value = |name: &str| text((find(name.as_bytes()).unwrap().get)(&vars));
    assert_eq!(value("buffer_name").as_deref(), Some("buffer0"));
    assert_eq!(value("buffer_size").as_deref(), Some("9"));
    assert_eq!(value("buffer_full").as_deref(), Some("two\nlines"));
    assert_eq!(value("buffer_sample").as_deref(), Some("two\\nlines"));
    assert_eq!(value("buffer_created").as_deref(), Some("time 1234"));
}

#[test]
fn mouse_variables_need_a_valid_event() {
    let host = TestHost::default();
    for name in [
        "mouse_x",
        "mouse_y",
        "mouse_pane",
        "mouse_word",
        "mouse_line",
        "mouse_hyperlink",
        "mouse_status_line",
        "mouse_status_range",
    ] {
        assert_eq!(get(name, None, &host), VarValue::None, "{name}");
    }
}

/// A window with ID 7 and two panes' worth of nothing: only its size,
/// name and zoom matter here.
fn window(name: &str, zoomed: bool) -> Window {
    let mut state = WindowState::new(120, 40, 8, 16);
    state.zoomed = zoomed;
    state.manual_sx = 90;
    state.manual_sy = 30;
    Window {
        id: 7,
        latest: None,
        name: Some(name.to_string()),
        name_event: None,
        name_time: Timestamp::default(),
        alerts_timer: None,
        offset_timer: None,
        activity_time: Timestamp { sec: 500, usec: 0 },
        creation_time: Timestamp::default(),
        state,
        redraw_scene_generation: std::cell::Cell::new(0),
        menu: None,
        menu_last_px: 0,
        menu_last_py: 0,
        inside_cell: GRID_DEFAULT_CELL,
        outside_cell: GRID_DEFAULT_CELL,
        flags: crate::window::WindowFlag::empty(),
        alerts_queued: 0,
        options: std::ptr::null_mut(),
        references: 0,
    }
}

/// The value of variable `name` for a window and its winlink.
fn get_window(name: &str, w: &Window, wl: Option<Winlink>, host: &TestHost) -> Option<String> {
    let mouse = MouseEvent::default();
    let vars = Vars {
        kind: FormatType::Window,
        session: None,
        winlink: wl,
        window: Some(w),
        pane: None,
        client: None,
        creator: None,
        buffer: None,
        mouse: &mouse,
        host,
    };
    text((find(name.as_bytes()).unwrap().get)(&vars))
}

#[test]
fn window_variables() {
    let w = window("editor", true);
    let host = TestHost {
        window_size: WindowSizeOption::Manual as i64,
        ..TestHost::default()
    };
    let cases = [
        ("window_id", Some("@7")),
        ("window_name", Some("editor")),
        ("window_width", Some("120")),
        ("window_height", Some("40")),
        ("window_cell_width", Some("8")),
        ("window_cell_height", Some("16")),
        ("window_activity", Some("time 500")),
        ("window_panes", Some("0")),
        ("window_zoomed_flag", Some("1")),
        ("window_format", Some("1")),
        ("window_manual_width", Some("90")),
        ("window_manual_height", Some("30")),
        // Without a client there is no view, without a winlink no index.
        ("window_bigger", None),
        ("window_offset_x", None),
        ("window_index", None),
        ("window_flags", None),
    ];
    for (name, want) in cases {
        assert_eq!(get_window(name, &w, None, &host).as_deref(), want, "{name}");
    }
    // Unless window-size is manual, the manual size is empty.
    let latest = TestHost::default();
    assert_eq!(get_window("window_manual_width", &w, None, &latest).as_deref(), Some(""));
}

#[test]
fn winlink_variables() {
    let w = window("editor", true);
    let alerted = winlink(2, WinlinkFlags::WINLINK_ACTIVITY | WinlinkFlags::WINLINK_BELL);
    let other = Winlink {
        id: WinlinkId(40),
        idx: 0,
        session: SessionId(4),
        window: WindowId(7),
        flags: WinlinkFlags::empty(),
    };
    let host = TestHost {
        windows: vec![winlink(0, WinlinkFlags::empty()), alerted, winlink(5, WinlinkFlags::empty())],
        current: Some(winlink(5, WinlinkFlags::empty())),
        last: vec![alerted, winlink(0, WinlinkFlags::empty())],
        marked_winlink: Some(alerted.id),
        zoomed: true,
        window_links: vec![alerted, other],
        session_names: vec![(SessionId(1), "one".to_string())],
        clients: vec![ClientSummary {
            name: b"c".to_vec(),
            session: Some(SessionId(1)),
        }],
        ..TestHost::default()
    };
    let cases = [
        ("window_index", Some("2")),
        ("window_activity_flag", Some("1")),
        ("window_bell_flag", Some("1")),
        ("window_silence_flag", Some("0")),
        ("window_active", Some("0")),
        ("window_last_flag", Some("1")),
        ("window_start_flag", Some("0")),
        ("window_end_flag", Some("0")),
        ("window_marked_flag", Some("1")),
        ("window_stack_index", Some("1")),
        ("window_flags", Some("##!-MZ")),
        ("window_raw_flags", Some("#!-MZ")),
        ("window_linked", Some("1")),
        ("window_linked_sessions", Some("2")),
        // Session 4 is gone: its name is empty.
        ("window_linked_sessions_list", Some("one,")),
        // The test host's current window is 5 in every session.
        ("window_active_sessions", Some("0")),
        ("window_active_sessions_list", None),
        ("window_active_clients", Some("0")),
        ("window_active_clients_list", None),
    ];
    for (name, want) in cases {
        assert_eq!(get_window(name, &w, Some(alerted), &host).as_deref(), want, "{name}");
    }
}

/// Pane 3 at (2, 1) in a window, 10 by 4, with history 100.
fn pane() -> WindowPane {
    let mut base = Screen::new(10, 4, 100);
    base.set_title(b"host", false);
    WindowPane {
        id: 3,
        active_point: 0,
        window: Some(WindowId(7)),
        options: std::ptr::null_mut(),
        sx: 10,
        sy: 4,
        xoff: 2,
        yoff: 1,
        flags: crate::window::WindowPaneFlags::empty(),
        argv: Vec::new(),
        shell: None,
        cwd: Some("/work".into()),
        pid: 42,
        tty: [0; crate::libc::TTY_NAME_MAX],
        status: 0,
        dead_time: Timestamp { sec: 900, usec: 0 },
        fd: 5,
        event_input: tmux_event::Evbuffer::new(),
        event_output: tmux_event::Evbuffer::new(),
        event_read: None,
        event_write: None,
        offset: crate::window::WindowPaneOffset { used: 0 },
        base_offset: 0,
        resize_queue: Vec::new(),
        resize_timer: None,
        sync_timer: None,
        last_theme: crate::colour::ClientTheme::Unknown,
        last_prompt_time: 0,
        cmd_start_time: 0,
        cmd_end_time: 0,
        cmd_status: -1,
        input_timer: None,
        request_timer: None,
        output_generation: 6,
        last_output_time: 0,
        cached_gc: GRID_DEFAULT_CELL,
        cached_active_gc: GRID_DEFAULT_CELL,
        cached_dim: 0,
        cached_active_dim: 0,
        pipe_fd: -1,
        pipe_pid: 0,
        pipe_output: tmux_event::Evbuffer::new(),
        pipe_input: tmux_event::Evbuffer::new(),
        pipe_read: None,
        pipe_write: None,
        pipe_offset: crate::window::WindowPaneOffset { used: 0 },
        term: PaneTerminal {
            base: Rc::new(RefCell::new(base)),
            palette: Rc::new(crate::colour::colour_palette_init()),
            parser: Rc::new(RefCell::new(InputParser::new())),
            sync_dirty: SyncDirty::default(),
        },
        status_screen: Screen::new(1, 1, 0),
        status_size: 0,
        status_ranges: Vec::new(),
        modes: Vec::new(),
        searchstr: None,
        searchregex: 0,
        border_gc_set: 0,
        active_border_gc: GRID_DEFAULT_CELL,
        active_border_gc_set: 0,
        border_gc: GRID_DEFAULT_CELL,
        control_bg: -1,
        control_fg: -1,
        prompt: None,
        prompt_cx: 0,
        editor: None,
        wait_item: None,
    }
}

/// The value of variable `name` for a pane.
fn get_pane(name: &str, wp: &WindowPane, host: &TestHost) -> Option<String> {
    let mouse = MouseEvent::default();
    let vars = Vars {
        kind: FormatType::Pane,
        session: None,
        winlink: None,
        window: host.pane_window.as_ref(),
        pane: Some(wp),
        client: None,
        creator: None,
        buffer: None,
        mouse: &mouse,
        host,
    };
    text((find(name.as_bytes()).unwrap().get)(&vars))
}

/// A window of 12 by 6 whose only pane is pane 3, with its layout.
fn pane_window() -> Window {
    let mut w = window("editor", false);
    w.state = WindowState::new(12, 6, 8, 16);
    w.state.panes.push_back(PaneId(3));
    w.state.panes.z_push_back(PaneId(3));
    w.state.active = Some(PaneId(3));
    w
}

#[test]
fn pane_variables_need_a_pane() {
    let host = TestHost::default();
    let mouse = MouseEvent::default();
    let vars = Vars {
        kind: FormatType::Pane,
        session: None,
        winlink: None,
        window: None,
        pane: None,
        client: None,
        creator: None,
        buffer: None,
        mouse: &mouse,
        host: &host,
    };
    for var in TABLE {
        let name = var.name;
        let pane_var = ["pane_", "cursor_", "history_", "alternate_", "scroll_region_"].iter().any(|p| name.starts_with(p))
            || (name.ends_with("_flag") && !name.starts_with("window_") && !name.starts_with("session_"));
        if !pane_var || name == "pane_format" {
            continue;
        }
        assert_eq!((var.get)(&vars), VarValue::None, "{name}");
    }
}

#[test]
fn pane_variables() {
    let wp = pane();
    let host = TestHost {
        pane_window: Some(pane_window()),
        argv: vec![b"sh".to_vec(), b"-c".to_vec(), b"it's".to_vec()],
        current_command: Some(b"vi".to_vec()),
        now: Timestamp { sec: 1000, usec: 0 },
        ..TestHost::default()
    };
    let cases = [
        ("pane_id", Some("%3")),
        ("pane_format", Some("1")),
        ("pane_width", Some("10")),
        ("pane_height", Some("4")),
        ("pane_left", Some("2")),
        ("pane_x", Some("2")),
        ("pane_top", Some("1")),
        ("pane_y", Some("1")),
        ("pane_right", Some("11")),
        ("pane_bottom", Some("4")),
        ("pane_at_left", Some("0")),
        ("pane_at_right", Some("1")),
        ("pane_at_top", Some("0")),
        ("pane_at_bottom", Some("0")),
        ("pane_active", Some("1")),
        ("pane_last", Some("0")),
        ("pane_flags", Some("*")),
        ("pane_index", Some("0")),
        ("pane_marked", Some("0")),
        ("pane_marked_set", Some("0")),
        ("pane_modal_flag", Some("0")),
        ("pane_in_mode", Some("0")),
        ("pane_mode", None),
        ("pane_key_mode", Some("VT10x")),
        ("pane_fg", Some("default")),
        ("pane_bg", Some("default")),
        ("pane_title", Some("host")),
        ("pane_path", Some("")),
        ("pane_tabs", Some("8")),
        ("pane_search_string", Some("")),
        ("pane_pb_state", Some("hidden")),
        ("pane_pid", Some("42")),
        ("pane_tty", Some("")),
        ("pane_dead", Some("0")),
        ("pane_dead_status", None),
        ("pane_dead_time", None),
        ("pane_pipe", Some("0")),
        ("pane_pipe_pid", None),
        ("pane_start_command", Some("sh -c it's")),
        ("pane_start_command_list", Some("'sh' '-c' 'it'\\''s'")),
        ("pane_start_path", Some("/work")),
        ("pane_current_command", Some("vi")),
        ("pane_current_path", None),
        ("pane_output_generation", Some("6")),
        ("pane_last_output_time", None),
        ("pane_command_duration", None),
        ("pane_command_status", None),
        ("pane_synchronized", Some("0")),
        // No layout cell: nothing to say about the size without a zoom.
        ("pane_unzoomed_width", None),
    ];
    for (name, want) in cases {
        assert_eq!(get_pane(name, &wp, &host).as_deref(), want, "{name}");
    }
}

#[test]
fn pane_variables_of_a_finished_pane() {
    let mut wp = pane();
    wp.fd = -1;
    wp.status = 3 << 8;
    wp.flags = crate::window::WindowPaneFlags::PANE_STATUSREADY | crate::window::WindowPaneFlags::PANE_STATUSDRAWN;
    wp.cmd_start_time = 100;
    wp.cmd_end_time = 130;
    wp.cmd_status = 2;
    let host = TestHost {
        pane_window: Some(pane_window()),
        now: Timestamp { sec: 1000, usec: 0 },
        marked_pane: Some(PaneId(9)),
        ..TestHost::default()
    };
    let cases = [
        ("pane_dead", Some("1")),
        ("pane_dead_status", Some("3")),
        ("pane_dead_signal", None),
        ("pane_dead_time", Some("time 900")),
        ("pane_pid", None),
        ("pane_command_start_time", Some("time 100")),
        ("pane_command_end_time", Some("time 130")),
        ("pane_command_duration", Some("30")),
        ("pane_command_status", Some("2")),
        ("pane_marked", Some("0")),
        ("pane_marked_set", Some("1")),
    ];
    for (name, want) in cases {
        assert_eq!(get_pane(name, &wp, &host).as_deref(), want, "{name}");
    }
    // A command still running counts up to now.
    wp.flags |= crate::window::WindowPaneFlags::PANE_CMDRUNNING;
    assert_eq!(get_pane("pane_command_duration", &wp, &host).as_deref(), Some("900"));
    assert_eq!(get_pane("pane_command_running", &wp, &host).as_deref(), Some("1"));
}

#[test]
fn pane_colours_and_mode() {
    let wp = pane();
    let mut active = GRID_DEFAULT_CELL;
    active.fg = Colour::from_raw(1);
    let mut normal = GRID_DEFAULT_CELL;
    normal.fg = Colour::from_raw(2);
    normal.bg = Colour::from_raw(4);
    let mut host = TestHost {
        pane_window: Some(pane_window()),
        pane_styles: Some((active, normal)),
        pane_mode: Some(&WINDOW_COPY_MODE),
        pane_option: 1,
        marked_pane: Some(PaneId(3)),
        ..TestHost::default()
    };
    // The active pane takes window-active-style where it sets a colour.
    assert_eq!(get_pane("pane_fg", &wp, &host).as_deref(), Some("red"));
    assert_eq!(get_pane("pane_bg", &wp, &host).as_deref(), Some("blue"));
    assert_eq!(get_pane("pane_mode", &wp, &host).as_deref(), Some("copy-mode"));
    assert_eq!(get_pane("pane_synchronized", &wp, &host).as_deref(), Some("1"));
    assert_eq!(get_pane("pane_marked", &wp, &host).as_deref(), Some("1"));
    // Another pane is active: window-style alone.
    host.pane_window.as_mut().unwrap().state.active = Some(PaneId(8));
    assert_eq!(get_pane("pane_fg", &wp, &host).as_deref(), Some("green"));
    assert_eq!(get_pane("pane_flags", &wp, &host).as_deref(), Some(""));
}

#[test]
fn screen_variables() {
    let wp = pane();
    wp.term.base.borrow_mut().cx = 3;
    wp.term.base.borrow_mut().cy = 2;
    wp.term.base.borrow_mut().mode |= crate::screen::ModeFlag::MODE_INSERT | crate::screen::ModeFlag::MODE_MOUSE_SGR;
    let host = TestHost {
        pane_window: Some(pane_window()),
        ..TestHost::default()
    };
    let cases = [
        ("cursor_x", Some("3")),
        ("cursor_y", Some("2")),
        ("cursor_character", Some(" ")),
        ("cursor_shape", Some("default")),
        ("cursor_colour", Some("none")),
        ("insert_flag", Some("1")),
        ("mouse_sgr_flag", Some("1")),
        ("mouse_any_flag", Some("0")),
        ("wrap_flag", Some("1")),
        ("alternate_on", Some("0")),
        ("scroll_region_upper", Some("0")),
        ("scroll_region_lower", Some("3")),
        ("history_size", Some("0")),
        ("history_limit", Some("100")),
        ("history_bytes", Some("160")),
        ("history_all_bytes", Some("4,160,0,0,0,0")),
    ];
    for (name, want) in cases {
        assert_eq!(get_pane(name, &wp, &host).as_deref(), want, "{name}");
    }
    assert_eq!(pane_vars::private_modes_of(wp.base_screen().mode), "7,25,1006");
}

#[test]
fn client_variables_need_a_client() {
    let host = TestHost::default();
    let mouse = MouseEvent::default();
    let vars = Vars {
        kind: FormatType::Unknown,
        session: None,
        winlink: None,
        window: None,
        pane: None,
        client: None,
        creator: None,
        buffer: None,
        mouse: &mouse,
        host: &host,
    };
    let mut count = 0;
    for var in TABLE {
        if var.name.starts_with("client_") && var.name != "client_mode_format" {
            assert_eq!((var.get)(&vars), VarValue::None, "{}", var.name);
            count += 1;
        }
    }
    assert_eq!(count, 26);
}

#[test]
fn copy_mode_variables_need_the_mode() {
    let wp = pane();
    let host = TestHost::default();
    let mouse = MouseEvent::default();
    let vars = Vars {
        kind: FormatType::Pane,
        session: None,
        winlink: None,
        window: None,
        pane: Some(&wp),
        client: None,
        creator: None,
        buffer: None,
        mouse: &mouse,
        host: &host,
    };
    use crate::modes::copy::formats;
    for f in [formats::search_match, formats::cursor_word, formats::cursor_line, formats::cursor_hyperlink] {
        assert_eq!(f(&vars), VarValue::None);
    }
}

/// The value of variable `name` for client `c`.
fn get_client(name: &str, c: &Client, host: &TestHost) -> Option<String> {
    let mouse = MouseEvent::default();
    let vars = Vars {
        kind: FormatType::Unknown,
        session: None,
        winlink: None,
        window: None,
        pane: None,
        client: Some(c),
        creator: None,
        buffer: None,
        mouse: &mouse,
        host,
    };
    text((find(name.as_bytes()).unwrap().get)(&vars))
}

#[test]
fn client_variables_of_a_new_client() {
    let host = TestHost::default();
    let c = Client::new(ClientId(7));
    let cases = [
        ("client_name", Some("")),
        ("client_width", Some("80")),
        // The terminal has not started.
        ("client_height", None),
        ("client_cell_width", None),
        ("client_flags", Some("focused")),
        ("client_key_table", Some("root")),
        ("client_prefix", Some("0")),
        ("client_pid", Some("0")),
        ("client_readonly", Some("0")),
        ("client_utf8", Some("0")),
        ("client_control_mode", Some("0")),
        ("client_tty", Some("")),
        ("client_termname", Some("")),
        ("client_termtype", Some("")),
        // No theme reported yet.
        ("client_theme", None),
        ("client_termfeatures", Some("")),
        ("client_written", Some("0")),
        ("client_discarded", Some("0")),
        ("client_session", None),
        ("client_last_session", None),
    ];
    for (name, want) in cases {
        assert_eq!(get_client(name, &c, &host).as_deref(), want, "{name}");
    }
    assert!(get_client("client_created", &c, &host).is_some());
    assert_eq!(get_client("client_created", &c, &host), get_client("client_activity", &c, &host));
}

#[test]
fn client_variables_of_an_attached_client() {
    let host = TestHost::default();
    let mut c = Client::new(ClientId(7));
    c.name = "/dev/pts/3".to_string();
    c.ttyname = Some("/dev/pts/3".to_string());
    c.term_name = Some("xterm-256color".to_string());
    c.pid = 4242;
    c.flags |= ClientFlag::ATTACHED | ClientFlag::READONLY | ClientFlag::UTF8;
    c.with_tty(|tty| {
        tty.flags |= TtyFlags::TTY_STARTED;
        tty.state.sx = 120;
        tty.state.sy = 40;
        tty.xpixel = 9;
        tty.ypixel = 18;
        tty.written = 1234;
        tty.discarded_total = 5;
    });
    let cases = [
        ("client_name", Some("/dev/pts/3")),
        ("client_tty", Some("/dev/pts/3")),
        ("client_termname", Some("xterm-256color")),
        ("client_pid", Some("4242")),
        ("client_flags", Some("attached,focused,read-only,UTF-8")),
        ("client_readonly", Some("1")),
        ("client_utf8", Some("1")),
        ("client_width", Some("120")),
        ("client_height", Some("40")),
        ("client_cell_width", Some("9")),
        ("client_cell_height", Some("18")),
        ("client_written", Some("1234")),
        ("client_discarded", Some("5")),
    ];
    for (name, want) in cases {
        assert_eq!(get_client(name, &c, &host).as_deref(), want, "{name}");
    }
}
