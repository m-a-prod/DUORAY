//! WidgetKit runs outside DUORAY. Only the main window process can change
//! the connection, and only for the selection the user actually clicked.
use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use slint::ComponentHandle;

use crate::{App, AppWindow, ConnState, Shared, display_name, find_server, pinlock};

#[derive(PartialEq, Serialize)]
struct Row {
    // Includes subscription ID, address and port. Never leave this process.
    #[serde(skip)]
    key: String,
    name: String,
    flag: Option<String>,
    active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
}

fn label(text: &str) -> String {
    if text.contains("://") {
        String::new()
    } else {
        text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect()
    }
}

impl Row {
    fn new(key: &str, name: &str, active: bool) -> Self {
        let (flag, name) = display_name(name);
        // Imports without a remark use the endpoint as their display name.
        let mut name = label(&name);
        if let Some((_, endpoint)) = key.rsplit_once('\u{1f}')
            && (name == endpoint || endpoint.rsplit_once(':').is_some_and(|(address, _)| name == address))
        {
            name.clear();
        }
        Self { key: key.into(), name, flag, active, description: None }
    }
}

#[derive(Default, PartialEq, Serialize)]
struct View {
    phase: &'static str,
    english: bool,
    appearance: i32,
    palette: Option<&'static crate::Palette>,
    server: Option<Row>,
    favorites: Vec<Row>,
    exit: Option<String>,
    node: Option<String>,
    #[serde(skip)]
    started: Option<Instant>,
}

impl View {
    fn new(ui: &AppWindow, st: &App) -> Self {
        let settings = &st.store.settings;
        let theme = crate::theme_of(&settings.theme);
        let mut view = View {
            english: crate::i18n::english(),
            appearance: theme.2,
            palette: theme.3.as_ref(),
            ..Default::default()
        };
        if pinlock::is_locked(st) {
            view.phase = "locked";
            return view;
        }
        let mut connected = None;
        view.phase = match &st.conn_state {
            ConnState::Idle => "idle",
            ConnState::Connecting { .. } => "connecting",
            ConnState::Switching { .. } => "switching",
            ConnState::Disconnecting => "disconnecting",
            ConnState::Failed(_) => "failed",
            ConnState::Blocked => "blocked",
            ConnState::Connected { key, name, .. } => {
                connected = Some(key.as_str());
                let server_name = st.conn.as_ref().map_or(name.as_str(), |c| c.server().name.as_str());
                view.server = Some(Row::new(key, server_name, true));
                view.started = st.xray_started;
                view.exit = st.exit.as_ref().map(|t| t.loc.clone());
                view.node = st.exit_node.as_deref().map(label);
                "connected"
            }
        };
        if matches!(st.conn_state, ConnState::Idle | ConnState::Failed(_)) {
            let selected = crate::server_key(ui, st);
            if let Some(key) = selected.as_ref().or(settings.last_server.as_ref())
                && let Some(server) = find_server(st, key)
            {
                view.server = Some(Row::new(key, &server.name, false));
            }
        }
        view.favorites = settings
            .favorites
            .iter()
            .filter_map(|key| {
                let server = find_server(st, key)?;
                let mut row = Row::new(key, &server.name, Some(key.as_str()) == connected);
                row.description = server.description.as_deref().map(label).filter(|s| !s.is_empty());
                Some(row)
            })
            .take(6)
            .collect();
        view
    }

    fn action(&self, revision: &str, message: &str) -> Option<Action> {
        let (token, verb) = message.split_once('/')?;
        if token != revision || token.is_empty() {
            return None;
        }
        match (self.phase, verb) {
            ("connected", "disconnect") => Some(Action::Disconnect),
            ("connected", "metrics") => Some(Action::Metrics),
            ("idle" | "failed", "connect") => Some(Action::Server(self.server.as_ref()?.key.clone())),
            ("idle" | "failed" | "connected", index) => {
                let row = self.favorites.get(index.parse::<usize>().ok()?)?;
                (!row.active).then(|| Action::Server(row.key.clone()))
            }
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq)]
enum Action {
    Disconnect,
    Server(String),
    Metrics,
}

#[derive(Serialize)]
struct Snapshot<'a> {
    #[serde(flatten)]
    view: &'a View,
    revision: &'a str,
    pid: u32,
    started: Option<u64>,
    ping: Option<Ping>,
    pings: Vec<Option<Ping>>,
    traffic: Option<Traffic>,
}

#[derive(PartialEq, Serialize)]
struct Ping {
    text: String,
    level: i32,
}

#[derive(Serialize)]
struct Traffic {
    at: u64,
    summary: String,
    uploaded: String,
    downloaded: String,
}

fn unix_time(t: Instant) -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().saturating_sub(t.elapsed()).as_secs()
}

fn revision() -> String {
    // Unguessable even for a web page trying to open a duoray-widget URL.
    let mut bytes = [0u8; 16];
    unsafe { libc::arc4random_buf(bytes.as_mut_ptr().cast(), bytes.len()) };
    format!("{:032x}", u128::from_ne_bytes(bytes))
}

type Receive = extern "C" fn(*const c_char);
type Start = unsafe extern "C" fn(Receive) -> bool;
type Publish = unsafe extern "C" fn(*const u8, usize, bool, bool) -> bool;
type Panels = unsafe extern "C" fn(i32) -> u32;

struct Bridge {
    publish: Publish,
    panels: Panels,
    visible: u32,
    last_sample: Option<Instant>,
    ui: slint::Weak<AppWindow>,
    app: Shared,
    last: Option<View>,
    revision: String,
    written: Option<Instant>,
    has_traffic: bool,
    has_ping: bool,
    pings: Vec<Option<Ping>>,
}

thread_local! {
    static BRIDGE: RefCell<Option<Bridge>> = const { RefCell::new(None) };
}

// The C entry points live in the signed app bundle. Keep the library
// loaded for the lifetime of the event loop (it owns AppKit callbacks).
// Unbundled cargo builds and older Macs do not need a Swift runtime.
fn load() -> Option<(Start, Publish, Panels)> {
    let exe = std::env::current_exe().ok()?;
    let contents = exe.parent()?.parent()?;
    if !contents.ends_with("Contents") || !contents.join("PlugIns/DUORAYWidgets.appex").is_dir() {
        return None;
    }
    let path = contents.join("Frameworks/libDUORAYWidgets.dylib");
    let path = CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    unsafe {
        let lib = libc::dlopen(path.as_ptr(), libc::RTLD_LOCAL | libc::RTLD_NOW);
        if lib.is_null() {
            return None;
        }
        let start = libc::dlsym(lib, c"duoray_widgets_start".as_ptr());
        let publish = libc::dlsym(lib, c"duoray_widgets_publish".as_ptr());
        let panels = libc::dlsym(lib, c"duoray_desktop_widgets".as_ptr());
        if start.is_null() || publish.is_null() || panels.is_null() {
            return None;
        }
        Some((
            std::mem::transmute::<*mut libc::c_void, Start>(start),
            std::mem::transmute::<*mut libc::c_void, Publish>(publish),
            std::mem::transmute::<*mut libc::c_void, Panels>(panels),
        ))
    }
}

pub fn install(ui: &AppWindow, app: &Shared) {
    let Some((start, publish, panels)) = load() else { return };
    if unsafe { start(receive) } {
        BRIDGE.set(Some(Bridge {
            publish,
            panels,
            visible: unsafe { panels(-1) },
            last_sample: None,
            ui: ui.as_weak(),
            app: app.clone(),
            last: None,
            revision: String::new(),
            written: None,
            has_traffic: false,
            has_ping: false,
            pings: Vec::new(),
        }));
    }
}

pub fn visible() -> Option<u32> {
    BRIDGE.with_borrow(|slot| slot.as_ref().map(|bridge| bridge.visible))
}

pub fn toggle_panel(index: i32) {
    BRIDGE.with_borrow_mut(|slot| {
        if let Some(bridge) = slot {
            bridge.visible = unsafe { (bridge.panels)(index) };
        }
    });
}

// Only the connection and detail panels display live transfer rates.
pub fn wants_traffic() -> bool {
    visible().is_some_and(|mask| mask & 0b1110 != 0)
}

// Swift delivers on the main queue. Defer to the Slint event loop so a
// callback can never mutate the UI while we're rendering or holding its lock.
extern "C" fn receive(message: *const c_char) {
    let Ok(message) = unsafe { CStr::from_ptr(message) }.to_str() else { return };
    let message = message.to_owned();
    BRIDGE.with_borrow(|slot| {
        let Some(bridge) = slot else { return };
        let app = bridge.app.clone();
        let _ = bridge.ui.upgrade_in_event_loop(move |ui| {
            if message == "open" {
                return crate::show_window(&ui);
            }
            let mut st = app.lock().unwrap();
            let action = BRIDGE.with_borrow(|slot| {
                let bridge = slot.as_ref()?;
                let view = bridge.last.as_ref()?;
                if *view != View::new(&ui, &st) {
                    return None;
                }
                view.action(&bridge.revision, &message)
            });
            match action {
                Some(Action::Metrics) => {
                    if st.traffic.as_ref().is_none_or(|t| t.at.elapsed() >= Duration::from_secs(30)) {
                        crate::measure_traffic(&ui, &app, &mut st);
                    }
                }
                Some(Action::Disconnect) => {
                    drop(st);
                    ui.invoke_toggle_connection();
                }
                Some(Action::Server(key)) => {
                    drop(st);
                    crate::connect_to(&ui, &app, key);
                }
                None => {}
            }
        });
    });
}

pub fn publish(ui: &AppWindow, st: &App) {
    BRIDGE.with_borrow_mut(|slot| {
        let Some(bridge) = slot else { return };
        let view = View::new(ui, st);
        let changed = bridge.last.as_ref() != Some(&view);
        let connected = view.phase == "connected";
        let traffic = st.traffic.as_ref().filter(|_| connected);
        let ping =
            st.live_ping.as_ref().filter(|_| connected).map(|(text, level)| Ping { text: text.clone(), level: *level });
        let pings: Vec<_> = view
            .favorites
            .iter()
            .map(|row| {
                let entry = st.ping_results.get(&row.key)?;
                (1..=4).contains(&entry.1).then(|| Ping { text: crate::ping_label(entry), level: entry.1 })
            })
            .collect();
        let first_ping = ping.is_some() && !bridge.has_ping;
        let first = traffic.is_some() && !bridge.has_traffic;
        let refresh_list = st.ping_progress.is_none()
            && bridge.pings != pings
            && (!connected || bridge.written.is_none_or(|t| t.elapsed() >= Duration::from_secs(30)));
        let shared = changed
            || first
            || first_ping
            || refresh_list
            || (connected && bridge.written.is_none_or(|t| t.elapsed() >= Duration::from_secs(30)));
        let sample = traffic.map(|t| t.at);
        let desktop = bridge.visible != 0 && (sample != bridge.last_sample || pings != bridge.pings);
        if !shared && !desktop {
            return;
        }
        if changed {
            bridge.revision = revision();
        }
        let snapshot = Snapshot {
            view: &view,
            revision: &bridge.revision,
            pid: std::process::id(),
            started: view.started.map(unix_time),
            ping,
            pings,
            traffic: traffic.map(|t| Traffic {
                at: unix_time(t.at),
                summary: t.label(),
                uploaded: crate::bytes(t.session.0),
                downloaded: crate::bytes(t.session.1),
            }),
        };
        let Ok(data) = serde_json::to_vec(&snapshot) else { return };
        // WidgetKit schedules subsequent readings. In particular do not
        // request timeline reloads for each new ping or each second of traffic.
        let reload = changed || first_ping || (refresh_list && !connected);
        if unsafe { (bridge.publish)(data.as_ptr(), data.len(), shared, reload) } {
            bridge.last_sample = sample;
            bridge.pings = snapshot.pings;
            bridge.has_ping = snapshot.ping.is_some();
            bridge.last = Some(view);
            if shared {
                bridge.written = Some(Instant::now());
            }
            bridge.has_traffic = traffic.is_some();
        }
    });
}

pub fn close() {
    if let Some(bridge) = BRIDGE.take() {
        unsafe { (bridge.publish)(std::ptr::null(), 0, true, true) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_display_fields_leave_the_app() {
        let row = Row::new("sub\u{1f}secret\u{1f}private.example:443", "🇫🇮 Helsinki", false);
        assert_eq!(
            serde_json::to_value(row).unwrap(),
            serde_json::json!({"flag":"FI","name":"Helsinki","active":false})
        );
        assert_eq!(Row::new("x", "vless://secret@example.com", false).name, "");
        assert_eq!(Row::new("sub\u{1f}unnamed\u{1f}private.example:443", "private.example:443", false).name, "");
    }

    #[test]
    fn stale_or_duplicate_clicks_cannot_toggle_or_select_another_server() {
        let mut view = View {
            phase: "idle",
            server: Some(Row::new("one", "Finland", false)),
            favorites: vec![Row::new("two", "Sweden", false)],
            ..Default::default()
        };
        assert_eq!(view.action("a", "a/connect"), Some(Action::Server("one".into())));
        assert_eq!(view.action("a", "a/disconnect"), None);
        assert_eq!(view.action("b", "a/0"), None);
        assert_eq!(view.action("b", "b/1"), None);
        assert_eq!(view.action("b", "b/0"), Some(Action::Server("two".into())));
        view.phase = "connected";
        assert_eq!(view.action("b", "b/connect"), None);
        assert_eq!(view.action("b", "b/disconnect"), Some(Action::Disconnect));
        for phase in ["connecting", "disconnecting", "switching", "locked", "blocked"] {
            view.phase = phase;
            for verb in ["0", "connect", "disconnect", "metrics"] {
                assert_eq!(view.action("b", &format!("b/{verb}")), None);
            }
        }
    }
}
