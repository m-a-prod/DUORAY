//! Persistent app state: subscriptions and settings, one JSON file.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::identity::HappSpoof;
use crate::server::Server;
use crate::subscription::{Fetched, SubInfo};

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Store {
    pub subscriptions: Vec<Subscription>,
    pub settings: Settings,
}

/// Where a speed test measures through the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeedSource {
    /// The Speedtest (Ookla) server nearest to the server's exit.
    #[default]
    Ookla,
    /// Cloudflare's speed test.
    Cloudflare,
    /// An own file (download only).
    Own,
    /// Two TCP measurements against the user's iPerf3 server.
    Iperf3,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub happ: HappSpoof,
    pub ping: PingSettings,
    /// Where speed tests measure.
    pub speedtest: SpeedSource,
    /// The own file to download for [`SpeedSource::Own`].
    pub speedtest_url: String,
    /// Separate from the file URL so switching test types keeps both targets.
    pub iperf_host: String,
    pub iperf_port: u16,
    /// Seconds per direction, one stream at a time.
    pub iperf_seconds: u8,
    /// Last selected server (GUI selection key), restored on start.
    pub last_server: Option<String>,
    /// Send x-hwid and device headers with subscription requests. Panels with
    /// device limits need them; off means only the User-Agent is sent.
    pub send_device_info: bool,
    /// Text size in percent (100 = default).
    pub text_scale: u32,
    /// Font family; empty means the system font.
    pub font: String,
    /// Theme id (see THEMES in the GUI); "dark" by default.
    pub theme: String,
    /// Show the server list filter (a button in the list header); off by default.
    pub server_filter_enabled: bool,
    /// Server list filter: a regular expression over server names and
    /// descriptions, case-insensitive; empty shows every server.
    pub server_filter: String,
    /// The filter hides the matching servers instead of keeping only them.
    pub server_filter_exclude: bool,
    pub routing: crate::routing::RoutingSettings,
    /// Restart xray every `hysteria_restart_minutes` while connected through
    /// Hysteria (it can stall after a while; a fresh xray revives it).
    pub hysteria_restart: bool,
    pub hysteria_restart_minutes: u32,
    /// Error reports: `None` until the user answered the first-start question.
    pub telemetry: Option<bool>,
    /// Random id sent with reports (not the HWID), so reports from one
    /// install can be grouped. Created on consent, cleared on opt-out.
    pub install_id: String,
    /// Look for, download and offer DUORAY updates.
    pub auto_update: bool,
    /// While connected, picking another server switches the connection to it.
    pub switch_on_select: bool,
    /// Reconnect after the tunnel drops, and move to another server of the
    /// subscription when the connected one stops answering.
    /// Off by default. Saved under a new name: 0.4.3–0.4.6 had it on by
    /// default and wrote that into every store, so the old key is not read
    /// (people found the switching between servers unwanted).
    #[serde(rename = "keep_connected_v2")]
    pub keep_connected: bool,
    /// Servers excluded from automatic failover ("Держать подключение"),
    /// by the GUI's server key.
    pub no_failover: Vec<String>,
    /// Starred servers, by the GUI's server key, in the order starred: marked
    /// in the list, and in the tray menu to switch to.
    pub favorites: Vec<String>,
    /// The window asks for this PIN at start and when opened from the tray.
    pub pin_lock: Option<crate::pin::PinLock>,
    /// Translucent window on Linux, applied at the next start.
    pub glass: bool,
    /// How opaque the glass is, percent.
    pub glass_opacity: u32,
    /// Interface language: "" as the system, "ru", "en".
    pub language: String,
    /// Protocol and transport chips (VLESS, xhttp · reality) in the server list.
    pub show_server_type: bool,
    /// Closing the window hides it to the tray; the VPN keeps running.
    pub close_to_tray: bool,
    /// The user closed the "Нет VPN? Купить DUALIZM" banner for good.
    pub hide_buy: bool,
    /// Proxy mode instead of the TUN: xray listens on `proxy_port` without a
    /// password and the system proxy points at it.
    pub proxy_mode: bool,
    /// TCP/IP engine for the next TUN session. Proxy mode ignores this field.
    #[serde(deserialize_with = "load_tun_stack")]
    pub tun_stack: crate::helper_proto::TunStack,
    /// Applied when creating the TUN. Invalid imports keep the default MTU.
    #[serde(deserialize_with = "load_tun_mtu")]
    pub tun_mtu: crate::helper_proto::TunMtu,
    /// Loopback port of that proxy (HTTP and SOCKS5 on one port).
    pub proxy_port: u16,
    /// Start at login, hidden in the tray.
    pub autostart: bool,
    /// Connect to the last server when DUORAY starts.
    pub autoconnect: bool,
    /// If xray dies while connected: keep the tunnel (traffic stops instead
    /// of going around the VPN) and start xray again.
    pub kill_switch: bool,
    /// Local consent to pause Tailscale DNS while the macOS tunnel is active.
    pub pause_tailscale_dns: bool,
}

// Imported files and older test builds can name a stack unavailable here.
// Only relax parsing in storage. Unknown modes on the helper wire are errors.
fn load_tun_stack<'de, D: serde::Deserializer<'de>>(d: D) -> Result<crate::helper_proto::TunStack, D::Error> {
    use crate::helper_proto::TunStack;
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).ok()
        .filter(|s| TunStack::AVAILABLE.contains(s))
        .unwrap_or_default())
}

fn load_tun_mtu<'de, D: serde::Deserializer<'de>>(d: D) -> Result<crate::helper_proto::TunMtu, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            happ: HappSpoof::default(),
            ping: PingSettings::default(),
            last_server: None,
            speedtest: SpeedSource::default(),
            speedtest_url: String::new(),
            iperf_host: String::new(),
            iperf_port: 5201,
            iperf_seconds: 10,
            send_device_info: true,
            text_scale: 100,
            font: String::new(),
            theme: "dark".into(),
            server_filter_enabled: false,
            server_filter: String::new(),
            server_filter_exclude: false,
            routing: Default::default(),
            hysteria_restart: false,
            hysteria_restart_minutes: 5,
            telemetry: None,
            install_id: String::new(),
            auto_update: true,
            switch_on_select: true,
            keep_connected: false,
            no_failover: Vec::new(),
            favorites: Vec::new(),
            pin_lock: None,
            glass: false,
            glass_opacity: 75,
            language: String::new(),
            show_server_type: true,
            close_to_tray: true,
            hide_buy: false,
            proxy_mode: false,
            tun_stack: Default::default(),
            tun_mtu: Default::default(),
            proxy_port: 10808,
            autostart: false,
            autoconnect: false,
            kill_switch: false,
            pause_tailscale_dns: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PingMode {
    /// HTTP GET through the server itself (real delay; needs xray).
    #[default]
    #[serde(alias = "http")]
    HttpGet,
    /// Like GET, without a response body.
    HttpHead,
    /// TCP connect time to the server.
    Tcp,
    /// System `ping`.
    Icmp,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyPingMode {
    #[default]
    Default,
    Double,
    KeepAlive,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PingSettings {
    pub mode: PingMode,
    pub proxy_mode: ProxyPingMode,
    /// Servers pinged in parallel. 1 is gentle; many at once can trip
    /// providers that whitelist traffic.
    pub threads: u32,
    /// Target of the HTTP mode.
    pub url: String,
    pub timeout_ms: u64,
}

/// Google's connectivity check over plain HTTP: no TLS handshake on top of
/// the round trip.
pub const DEFAULT_PING_URL: &str = "http://www.gstatic.com/generate_204";

impl Default for PingSettings {
    fn default() -> Self {
        Self {
            mode: PingMode::HttpGet,
            proxy_mode: ProxyPingMode::Default,
            threads: 1,
            url: DEFAULT_PING_URL.into(),
            timeout_ms: 5000,
        }
    }
}

impl PingSettings {
    /// Earlier targets, Cloudflare's check (the old default) or Google's over
    /// HTTPS, become today's default.
    fn upgrade(&mut self) {
        let Ok(url) = url::Url::parse(self.url.trim()) else { return };
        if url.path() == "/generate_204" && matches!(url.host_str(), Some("cp.cloudflare.com" | "www.gstatic.com")) {
            self.url = DEFAULT_PING_URL.into();
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Subscription {
    pub id: String,
    /// User-given name; empty means "use the panel's title".
    pub name: String,
    pub url: String,
    pub updated_at: Option<u64>,
    pub info: SubInfo,
    pub servers: Vec<Server>,
    pub skipped: usize,
    pub json: bool,
    pub last_error: Option<String>,
    /// The user collapsed this subscription's announcement.
    pub announce_hidden: bool,
    /// The `info.expire` whose reminder the user closed; a renewal moves the
    /// date and brings the reminder back for the next period.
    pub expiry_dismissed: Option<u64>,
    /// Servers the user edited. Re-applied after every update, so an edit
    /// sticks until it is reset.
    pub overrides: Vec<ServerOverride>,
    /// Who DUORAY says it is when fetching this subscription.
    pub identity: crate::identity::SubIdentity,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerOverride {
    /// The server's name as the panel sends it plus its occurrence among
    /// servers of that name; see [`override_key`].
    pub key: String,
    /// The panel's version, restored on reset (refreshed by every update).
    pub original: Server,
    pub edited: Server,
}

/// Identity of `servers[index]` across updates: its original name and how many
/// servers before it share that name. Edited servers count by original name.
fn override_key(sub: &Subscription, index: usize) -> String {
    let original = |s: &Server| -> String {
        s.override_key
            .as_ref()
            .and_then(|k| sub.overrides.iter().find(|o| &o.key == k))
            .map_or_else(|| s.name.clone(), |o| o.original.name.clone())
    };
    let name = original(&sub.servers[index]);
    let n = sub.servers[..index].iter().filter(|s| original(s) == name).count();
    format!("{name}\u{1f}{n}")
}

/// Name of the group that holds servers added as plain share links.
pub const MANUAL_GROUP_NAME: &str = crate::i18n::n("Мои серверы");

/// The format of [`Store::export`].
const EXPORT_VERSION: u32 = 1;

/// True if the text holds share links (vless://, ss://, …) rather than a subscription URL.
pub fn looks_like_links(text: &str) -> bool {
    text.lines().map(str::trim).any(|l| {
        l.contains("://") && !l.starts_with("http://") && !l.starts_with("https://")
    })
}

impl Subscription {
    /// Servers added by hand as share links, not fetched from a URL.
    pub fn is_manual(&self) -> bool {
        self.url.is_empty()
    }

    pub fn display_name(&self) -> String {
        // Kept under its Russian name: shown in the interface language.
        if self.is_manual() {
            return crate::i18n::tr(MANUAL_GROUP_NAME).to_string();
        }
        if !self.name.trim().is_empty() {
            return self.name.trim().to_string();
        }
        if let Some(t) = &self.info.title {
            return t.clone();
        }
        url::Url::parse(&self.url)
            .ok()
            .and_then(|u| u.host_str().map(String::from))
            .unwrap_or_else(|| self.url.clone())
    }
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Store {
    /// `DUORAY_STORE` overrides the location (handy for testing).
    pub fn default_path() -> Result<PathBuf> {
        if let Some(p) = std::env::var_os("DUORAY_STORE") {
            return Ok(PathBuf::from(p));
        }
        let dirs = directories::ProjectDirs::from("space", "dualizm", "Duoray")
            .context("cannot determine the app data directory")?;
        Ok(dirs.data_dir().join("store.json"))
    }

    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(data) => {
                let mut store: Self = serde_json::from_slice(&data).with_context(|| format!("parsing {}", path.display()))?;
                store.settings.ping.upgrade();
                Ok(store)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Atomic: write a temp file, then rename over the old one.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn add(&mut self, url: &str, name: &str) -> Result<String> {
        let url = url.trim();
        let parsed = url::Url::parse(url).context("not a valid URL")?;
        if !matches!(parsed.scheme(), "http" | "https") {
            anyhow::bail!("subscription URL must be http(s)");
        }
        if self.subscriptions.iter().any(|s| s.url == url) {
            anyhow::bail!("this subscription is already added");
        }
        let id = format!("{:x}{:04x}", now(), fastrand::u16(..));
        self.subscriptions.push(Subscription {
            id: id.clone(),
            name: name.trim().to_string(),
            url: url.to_string(),
            ..Default::default()
        });
        Ok(id)
    }

    /// Adds share links (one or many lines) to the "Мои серверы" group,
    /// creating it if needed. Returns the group id and how many were new.
    pub fn add_links(&mut self, text: &str) -> Result<(String, usize)> {
        let mut profiles = vec![];
        let mut errors = vec![];
        for line in text.lines().map(str::trim).filter(|l| l.contains("://")) {
            match crate::link::parse(line) {
                Ok(p) => profiles.push(p),
                Err(e) => errors.push(format!("{e:#}")),
            }
        }
        if profiles.is_empty() {
            anyhow::bail!(errors.into_iter().next().unwrap_or_else(|| "no share links found".into()));
        }
        let index = self.ensure_manual_group();
        let group = &mut self.subscriptions[index];
        let mut added = 0;
        for p in profiles {
            let known = group.servers.iter().any(|s| matches!(&s.source, crate::server::Source::Link(q) if q.link == p.link));
            if !known {
                group.servers.push(Server::from_link(p));
                added += 1;
            }
        }
        group.updated_at = Some(now());
        Ok((group.id.clone(), added))
    }

    /// The manual section remains available even before adding its first server.
    pub fn ensure_manual_group(&mut self) -> usize {
        if let Some(i) = self.subscriptions.iter().position(Subscription::is_manual) {
            return i;
        }
        self.subscriptions.push(Subscription {
            id: format!("{:x}{:04x}", now(), fastrand::u16(..)),
            name: MANUAL_GROUP_NAME.into(),
            updated_at: Some(now()),
            ..Default::default()
        });
        self.subscriptions.len() - 1
    }

    /// Replaces `servers[index]` of subscription `id` with the user's edit.
    pub fn edit_server(&mut self, id: &str, index: usize, mut edited: Server) -> bool {
        let Some(sub) = self.subscriptions.iter_mut().find(|s| s.id == id) else { return false };
        let Some(current) = sub.servers.get(index) else { return false };
        let key = current.override_key.clone().unwrap_or_else(|| override_key(sub, index));
        edited.override_key = Some(key.clone());
        match sub.overrides.iter_mut().find(|o| o.key == key) {
            Some(o) => o.edited = edited.clone(),
            None => sub.overrides.push(ServerOverride { key, original: current.clone(), edited: edited.clone() }),
        }
        sub.servers[index] = edited;
        true
    }

    /// Restores the panel's version of an edited server.
    pub fn reset_server(&mut self, id: &str, index: usize) -> bool {
        let Some(sub) = self.subscriptions.iter_mut().find(|s| s.id == id) else { return false };
        let Some(key) = sub.servers.get(index).and_then(|s| s.override_key.clone()) else { return false };
        let Some(pos) = sub.overrides.iter().position(|o| o.key == key) else { return false };
        sub.servers[index] = sub.overrides.remove(pos).original;
        true
    }

    /// Never edit fetched subscriptions through the manual-server UI.
    pub fn remove_manual_server(&mut self, id: &str, index: usize) -> bool {
        let Some(group) = self.subscriptions.iter_mut().find(|s| s.id == id && s.is_manual()) else {
            return false;
        };
        if index >= group.servers.len() {
            return false;
        }
        if let Some(key) = group.servers.remove(index).override_key {
            group.overrides.retain(|o| o.key != key);
        }
        group.updated_at = Some(now());
        true
    }

    /// Settings and subscriptions as a file to move to another computer.
    /// Left out: what belongs to this device (install id, report consent,
    /// autostart, the PIN lock) and what is fetched anew (a subscription's servers; "Мои
    /// серверы" keep theirs, they come from nowhere else).
    pub fn export(&self) -> serde_json::Value {
        let mut settings = self.settings.clone();
        settings.install_id.clear();
        settings.telemetry = None;
        settings.pin_lock = None;
        settings.pause_tailscale_dns = false;
        let subscriptions: Vec<Subscription> = self
            .subscriptions
            .iter()
            .map(|s| Subscription {
                servers: if s.is_manual() { s.servers.clone() } else { Vec::new() },
                last_error: None,
                updated_at: if s.is_manual() { s.updated_at } else { None },
                ..s.clone()
            })
            .collect();
        serde_json::json!({ "duoray_export": EXPORT_VERSION, "settings": settings, "subscriptions": subscriptions })
    }

    /// Takes a file from [`export`](Self::export): its settings replace ours
    /// (this device's own stay), its subscriptions not here yet (by URL) are
    /// added, and so are its own servers not in "Мои серверы" yet. Returns the
    /// ids of the added subscriptions (to fetch) and the count of added servers.
    pub fn import(&mut self, text: &str) -> Result<(Vec<String>, usize)> {
        #[derive(Deserialize)]
        struct Export {
            duoray_export: u32,
            settings: Settings,
            subscriptions: Vec<Subscription>,
        }
        let export: Export = serde_json::from_str(text.trim()).context(crate::i18n::tr("это не файл настроек DUORAY"))?;
        anyhow::ensure!(export.duoray_export <= EXPORT_VERSION, crate::i18n::tr("файл из более новой версии DUORAY, обновите её"));
        let mine = std::mem::replace(&mut self.settings, export.settings);
        self.settings.install_id = mine.install_id;
        self.settings.telemetry = mine.telemetry;
        self.settings.autostart = mine.autostart;
        self.settings.pin_lock = mine.pin_lock;
        self.settings.pause_tailscale_dns = mine.pause_tailscale_dns;
        let (mut added, mut servers) = (Vec::new(), 0);
        for sub in export.subscriptions {
            if sub.is_manual() {
                let index = self.ensure_manual_group();
                let group = &mut self.subscriptions[index];
                for server in sub.servers {
                    if !group.servers.contains(&server) {
                        group.servers.push(server);
                        servers += 1;
                    }
                }
                continue;
            }
            if self.subscriptions.iter().any(|s| s.url == sub.url) {
                continue;
            }
            // Keep its id (favourites and the last server name it) unless taken.
            let id = if self.get(&sub.id).is_some() { format!("{:x}{:04x}", now(), fastrand::u16(..)) } else { sub.id.clone() };
            added.push(id.clone());
            self.subscriptions.push(Subscription { id, ..sub });
        }
        Ok((added, servers))
    }

    pub fn get(&self, id: &str) -> Option<&Subscription> {
        self.subscriptions.iter().find(|s| s.id == id)
    }

    pub fn apply(&mut self, id: &str, result: Result<Fetched, String>) {
        let Some(sub) = self.subscriptions.iter_mut().find(|s| s.id == id) else { return };
        match result {
            Ok(f) => {
                // The panel moved: follow it permanently.
                if let Some(new) = crate::subscription::replacement_url(&f.info, &sub.url) {
                    sub.url = new;
                }
                sub.info = f.info;
                sub.servers = f.servers;
                // Put the user's edits back over the fresh list.
                for i in 0..sub.servers.len() {
                    let key = override_key(sub, i);
                    if let Some(o) = sub.overrides.iter_mut().find(|o| o.key == key) {
                        o.original = std::mem::replace(&mut sub.servers[i], o.edited.clone());
                    }
                }
                sub.skipped = f.skipped.len();
                sub.json = f.json;
                sub.updated_at = Some(now());
                sub.last_error = None;
            }
            // Keep the last good server list.
            Err(e) => sub.last_error = Some(e),
        }
    }

    pub fn remove(&mut self, id: &str) {
        self.subscriptions.retain(|s| s.id != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iperf_settings_default_and_transfer_independently_of_the_download_url() {
        let mut old: Store = serde_json::from_str(r#"{"settings":{"speedtest":"own","speedtest_url":"https://test.invalid/file"}}"#).unwrap();
        assert_eq!(old.settings.speedtest, SpeedSource::Own);
        assert!(old.settings.iperf_host.is_empty());
        assert_eq!((old.settings.iperf_port, old.settings.iperf_seconds), (5201, 10));

        old.settings.speedtest = SpeedSource::Iperf3;
        old.settings.iperf_host = "speed.example.org".into();
        old.settings.iperf_port = 5208;
        old.settings.iperf_seconds = 5;
        let mut restored = Store::default();
        restored.import(&old.export().to_string()).unwrap();
        let s = restored.settings;
        assert_eq!(s.speedtest, SpeedSource::Iperf3);
        assert_eq!(s.iperf_host, "speed.example.org");
        assert_eq!((s.iperf_port, s.iperf_seconds), (5208, 5));
        assert_eq!(s.speedtest_url, "https://test.invalid/file");
    }

    #[test]
    fn export_moves_settings_and_subscriptions_but_not_this_device() {
        let mut a = Store::default();
        a.settings.install_id = "aaaa".into();
        a.settings.telemetry = Some(true);
        a.settings.kill_switch = true;
        a.settings.pause_tailscale_dns = true;
        assert_eq!(a.export()["settings"]["pause_tailscale_dns"], false);
        a.settings.favorites = vec!["x".into()];
        a.settings.no_failover = vec!["y".into()];
        let id = a.add("https://panel.example/sub/1", "VPN").unwrap();
        a.add_links("vless://u@1.2.3.4:443?security=tls#Mine").unwrap();
        // As if fetched: the export leaves these out.
        let fetched = a.subscriptions[1].servers[0].clone();
        a.subscriptions[0].servers.push(fetched);
        let text = a.export().to_string();
        assert!(!text.contains("aaaa"), "no install id");

        let mut b = Store::default();
        b.settings.install_id = "bbbb".into();
        b.settings.telemetry = Some(false);
        b.settings.pause_tailscale_dns = true;
        b.add("https://panel.example/sub/2", "Other").unwrap();
        let (added, servers) = b.import(&text).unwrap();
        assert_eq!(added, vec![id.clone()]);
        assert_eq!(servers, 1);
        assert!(b.settings.kill_switch);
        assert!(b.settings.pause_tailscale_dns);
        assert_eq!(b.settings.favorites, vec!["x".to_string()]);
        assert_eq!(b.settings.no_failover, vec!["y".to_string()]);
        assert_eq!((b.settings.install_id.as_str(), b.settings.telemetry), ("bbbb", Some(false)));
        assert!(b.get(&id).unwrap().servers.is_empty(), "fetched anew");
        // Again: nothing doubles.
        let (added, servers) = b.import(&text).unwrap();
        assert_eq!((added.len(), servers), (0, 0));
        assert!(b.import("{}").is_err());
    }

    #[test]
    fn tun_mtu_survives_restart_and_bad_imports_do_not_break_settings() {
        let old: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.tun_mtu.bytes(), 9000);
        for mtu in [1280, 1420, 1500, 9000] {
            let settings: Settings = serde_json::from_value(serde_json::json!({"tun_mtu":mtu})).unwrap();
            assert_eq!(settings.tun_mtu.bytes(), mtu);
            assert_eq!(serde_json::to_value(settings).unwrap()["tun_mtu"], mtu);
        }
        for invalid in ["null", "-1", "1279", "9001", "65536", "1400.5", r#""oops""#] {
            let settings: Settings = serde_json::from_str(&format!(r#"{{"tun_mtu":{invalid},"autostart":true}}"#)).unwrap();
            assert_eq!(settings.tun_mtu, old.tun_mtu);
            assert!(settings.autostart);
        }
    }

    #[test]
    fn tun_stack_defaults_to_system_and_survives_restart() {
        use crate::helper_proto::TunStack;
        let old: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.tun_stack, TunStack::System);
        let retired: Settings = serde_json::from_str(r#"{"tun_stack":"unavailable","autostart":true}"#).unwrap();
        assert_eq!(retired.tun_stack, TunStack::System);
        assert!(retired.autostart);
        for &stack in TunStack::AVAILABLE {
            let settings = Settings { tun_stack: stack, ..Settings::default() };
            let json = serde_json::to_string(&settings).unwrap();
            let restored: Settings = serde_json::from_str(&json).unwrap();
            assert_eq!(restored.tun_stack, stack);
        }
    }

    #[test]
    fn import_keeps_supported_tun_stacks_and_mtu() {
        use crate::helper_proto::TunStack;
        #[cfg(all(windows, any(target_arch = "x86", target_arch = "x86_64")))]
        assert_eq!(TunStack::AVAILABLE, &[TunStack::System, TunStack::Gvisor, TunStack::Mixed]);
        for (name, stack) in [("gvisor", TunStack::Gvisor), ("mixed", TunStack::Mixed)] {
            let settings: Settings = serde_json::from_value(serde_json::json!({
                "tun_stack": name, "tun_mtu": 1420
            })).unwrap();
            let expected = if TunStack::AVAILABLE.contains(&stack) { stack } else { TunStack::System };
            assert_eq!(settings.tun_stack, expected);
            assert_eq!(settings.tun_mtu.bytes(), 1420);
        }
    }

    #[test]
    fn keep_connected_is_off_unless_turned_on_again() {
        // Stores of 0.4.3–0.4.6 hold the old default under the old key.
        let old: Store = serde_json::from_str(r#"{"subscriptions": [], "settings": {"keep_connected": true}}"#).unwrap();
        assert!(!old.settings.keep_connected);
        assert!(!Store::default().settings.keep_connected);
        let mut on = Store::default();
        on.settings.keep_connected = true;
        let back: Store = serde_json::from_str(&serde_json::to_string(&on).unwrap()).unwrap();
        assert!(back.settings.keep_connected);
    }

    #[test]
    fn old_ping_targets_become_googles_over_http() {
        for old in ["http://cp.cloudflare.com/generate_204", "https://cp.cloudflare.com/generate_204", "https://www.gstatic.com/generate_204"] {
            let mut p = PingSettings { url: old.into(), ..Default::default() };
            p.upgrade();
            assert_eq!(p.url, DEFAULT_PING_URL, "{old}");
        }
        // An own target stays.
        let mut p = PingSettings { url: "https://example.com/ping".into(), ..Default::default() };
        p.upgrade();
        assert_eq!(p.url, "https://example.com/ping");
    }

    #[test]
    fn manual_links() {
        let mut s = Store::default();
        let text = "vless://id@1.2.3.4:443?security=tls#A\ntrojan://pw@t.example:443#B\n";
        assert!(looks_like_links(text));
        assert!(!looks_like_links("https://p.example/sub/x"));
        let (id, added) = s.add_links(text).unwrap();
        assert_eq!(added, 2);
        let (id2, added2) = s.add_links("vless://id@1.2.3.4:443?security=tls#A").unwrap();
        assert_eq!((id2 == id, added2), (true, 0), "same group, duplicate skipped");
        assert!(s.get(&id).unwrap().is_manual());
        assert_eq!(s.get(&id).unwrap().display_name(), MANUAL_GROUP_NAME);
        assert!(s.add_links("garbage://x").is_err());
    }

    #[test]
    fn removing_manual_servers_preserves_other_servers_and_the_group() {
        let mut store = Store::default();
        let (id, _) = store.add_links("vless://id@1.2.3.4:443#A\ntrojan://pw@5.6.7.8:443#B").unwrap();
        let fetched_servers = store.get(&id).unwrap().servers.clone();
        let fetched_id = store.add("https://p.example/sub/x", "").unwrap();
        store.subscriptions.last_mut().unwrap().servers = fetched_servers;
        assert!(!store.remove_manual_server(&fetched_id, 0));
        assert_eq!(store.get(&fetched_id).unwrap().servers.len(), 2);
        assert!(!store.remove_manual_server(&id, 2));
        assert!(store.remove_manual_server(&id, 0));
        assert_eq!(store.get(&id).unwrap().servers[0].name, "B");
        assert!(store.remove_manual_server(&id, 0));
        assert!(store.get(&id).unwrap().servers.is_empty());
        let index = store.ensure_manual_group();
        assert_eq!(store.subscriptions[index].id, id, "reuse the empty manual section");

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.json");
        store.save(&path).unwrap();
        assert!(Store::load(&path).unwrap().get(&id).unwrap().servers.is_empty());
    }

    #[test]
    fn edits_survive_updates_and_reset() {
        let mut store = Store::default();
        let id = store.add("https://p.example/sub/x", "").unwrap();
        let fetched = |port: u16| Fetched {
            info: SubInfo::default(),
            servers: ["A", "B", "A"]
                .iter()
                .map(|n| Server::from_link(crate::link::parse(&format!("trojan://pw@h.example:{port}#{n}")).unwrap()))
                .collect(),
            skipped: vec![],
            json: false,
        };
        store.apply(&id, Ok(fetched(443)));

        // Edit the second "A" and rename it: its identity stays "A", occurrence 1.
        let mut edited = store.get(&id).unwrap().servers[2].clone();
        edited.name = "A-mine".into();
        edited.port = 8443;
        assert!(store.edit_server(&id, 2, edited));
        let sub = store.get(&id).unwrap();
        assert_eq!((sub.servers[2].name.as_str(), sub.servers[0].name.as_str()), ("A-mine", "A"));
        assert!(sub.servers[0].override_key.is_none());

        // Editing again keeps a single override and the panel's original.
        let mut again = sub.servers[2].clone();
        again.port = 9443;
        assert!(store.edit_server(&id, 2, again));
        assert_eq!(store.get(&id).unwrap().overrides.len(), 1);

        // The panel changes ports: the edit stays, its original follows the panel.
        store.apply(&id, Ok(fetched(2053)));
        let sub = store.get(&id).unwrap();
        assert_eq!((sub.servers[2].name.as_str(), sub.servers[2].port), ("A-mine", 9443));
        assert_eq!((sub.servers[0].port, sub.servers[1].port), (2053, 2053));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.json");
        store.save(&path).unwrap();
        let mut store = Store::load(&path).unwrap();
        assert_eq!(store.get(&id).unwrap().servers[2].port, 9443);

        assert!(!store.reset_server(&id, 0), "not edited");
        assert!(store.reset_server(&id, 2));
        let sub = store.get(&id).unwrap();
        assert_eq!((sub.servers[2].name.as_str(), sub.servers[2].port), ("A", 2053));
        assert!(sub.overrides.is_empty() && sub.servers[2].override_key.is_none());
    }

    #[test]
    fn roundtrip_and_validation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.json");
        let mut s = Store::default();
        let id = s.add("https://p.example/sub/x", "").unwrap();
        assert!(s.add("https://p.example/sub/x", "").is_err(), "duplicate");
        assert!(s.add("ftp://x", "").is_err());
        assert!(s.add("not a url", "").is_err());
        s.apply(&id, Err("boom".into()));
        s.save(&path).unwrap();
        let loaded = Store::load(&path).unwrap();
        assert_eq!(loaded.subscriptions.len(), 1);
        assert_eq!(loaded.subscriptions[0].last_error.as_deref(), Some("boom"));
        assert_eq!(loaded.subscriptions[0].display_name(), "p.example");
    }
}
