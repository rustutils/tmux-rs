use std::borrow::Cow;
use std::rc::Rc;

use super::*;
use crate::environ::Environ;
use crate::paste::store::PasteStore;
use crate::{WindowId, WinlinkId, winlink_flags};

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
    fn window_option(&self, _w: &window, _name: &str) -> i64 {
        self.window_size
    }
    fn clients(&self) -> Vec<ClientSummary> {
        self.clients.clone()
    }
    fn client_session(&self, _c: &client) -> Option<SessionId> {
        None
    }
    fn mouse_pane(&self, _m: &mouse_event) -> Option<&window_pane> {
        None
    }
    fn mode_word(&self, _wp: &window_pane, _x: u32, _y: u32) -> Option<String> {
        None
    }
    fn mode_line(&self, _wp: &window_pane, _y: u32) -> Option<String> {
        None
    }
    fn word_separators(&self) -> CString {
        CString::default()
    }
    fn hyperlink(&self, _wp: &window_pane, _link: u32) -> Option<String> {
        None
    }
    fn status_range(&self, _c: &client, _x: u32, _y: u32) -> Option<StyleRange> {
        None
    }
}

/// A session with ID 1, named `name`, with `attached` clients.
fn session(name: &'static str, attached: u32) -> session {
    session {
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
fn winlink(idx: i32, flags: winlink_flags) -> Winlink {
    Winlink {
        id: WinlinkId(idx as u32),
        idx,
        session: SessionId(1),
        window: WindowId(idx as u32),
        flags,
    }
}

/// The value of variable `name` for a session and host.
fn get(name: &str, s: Option<&session>, host: &TestHost) -> VarValue {
    let mouse = mouse_event::default();
    let vars = Vars {
        kind: format_type::FORMAT_TYPE_SESSION,
        session: s,
        winlink: None,
        window: None,
        pane: None,
        client: None,
        buffer: None,
        mouse: &mouse,
        host,
    };
    match find(name.as_bytes()).unwrap().get {
        Get::Vars(f) => f(&vars),
        Get::Tree(_) => panic!("{name} is not converted"),
    }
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
        if var.name.starts_with("session_")
            && var.name != "session_format"
            && let Get::Vars(f) = var.get
        {
            let mouse = mouse_event::default();
            let vars = Vars {
                kind: format_type::FORMAT_TYPE_UNKNOWN,
                session: None,
                winlink: None,
                window: None,
                pane: None,
                client: None,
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
            winlink(0, winlink_flags::empty()),
            winlink(1, winlink_flags::WINLINK_BELL | winlink_flags::WINLINK_ACTIVITY),
            winlink(4, winlink_flags::WINLINK_SILENCE),
        ],
        current: Some(winlink(0, winlink_flags::empty())),
        last: vec![winlink(4, winlink_flags::empty()), winlink(1, winlink_flags::empty())],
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
    let mouse = mouse_event::default();
    let vars = Vars {
        kind: format_type::FORMAT_TYPE_UNKNOWN,
        session: None,
        winlink: None,
        window: None,
        pane: None,
        client: None,
        buffer: Some(&pb),
        mouse: &mouse,
        host: &host,
    };
    let value = |name: &str| match find(name.as_bytes()).unwrap().get {
        Get::Vars(f) => text(f(&vars)),
        Get::Tree(_) => panic!("{name} is not converted"),
    };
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
fn window(name: &str, zoomed: bool) -> window {
    let mut state = crate::window_state::WindowState::new(120, 40, 8, 16);
    state.zoomed = zoomed;
    state.manual_sx = 90;
    state.manual_sy = 30;
    window {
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
        inside_cell: crate::GRID_DEFAULT_CELL,
        outside_cell: crate::GRID_DEFAULT_CELL,
        flags: crate::window_flag::empty(),
        alerts_queued: 0,
        options: std::ptr::null_mut(),
        references: 0,
    }
}

/// The value of variable `name` for a window and its winlink.
fn get_window(name: &str, w: &window, wl: Option<Winlink>, host: &TestHost) -> Option<String> {
    let mouse = mouse_event::default();
    let vars = Vars {
        kind: format_type::FORMAT_TYPE_WINDOW,
        session: None,
        winlink: wl,
        window: Some(w),
        pane: None,
        client: None,
        buffer: None,
        mouse: &mouse,
        host,
    };
    match find(name.as_bytes()).unwrap().get {
        Get::Vars(f) => text(f(&vars)),
        Get::Tree(_) => panic!("{name} is not converted"),
    }
}

#[test]
fn window_variables() {
    let w = window("editor", true);
    let host = TestHost {
        window_size: crate::window_size_option::WINDOW_SIZE_MANUAL as i64,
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
    let alerted = winlink(2, winlink_flags::WINLINK_ACTIVITY | winlink_flags::WINLINK_BELL);
    let other = Winlink {
        id: WinlinkId(40),
        idx: 0,
        session: SessionId(4),
        window: WindowId(7),
        flags: winlink_flags::empty(),
    };
    let host = TestHost {
        windows: vec![winlink(0, winlink_flags::empty()), alerted, winlink(5, winlink_flags::empty())],
        current: Some(winlink(5, winlink_flags::empty())),
        last: vec![alerted, winlink(0, winlink_flags::empty())],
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
