//! One VPN connection: xray (as the user) + TUN (through the helper), or in
//! proxy mode xray + the system proxy pointed at it.

use crate::i18n::{n, tr};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
#[cfg(target_os = "macos")]
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
#[cfg(target_os = "macos")]
use duoray_core::helper_proto::PROTOCOL_PROXY;
use duoray_core::helper_proto::{
    AppsRequest, PROTOCOL_APPS, PROTOCOL_MTU, PROTOCOL_PRIVATE, PROTOCOL_STACK, PROTOCOL_SWITCH,
    SwitchRequest, TunMtu, TunRequest, TunStack,
};
use duoray_core::routing::AppMode;
use duoray_core::geo::GeoDir;
use duoray_core::routing::{GeoData, RoutingSettings};
use duoray_core::balancer::{self, Balancer};
use duoray_core::runtime;
use duoray_core::server::Server;

use crate::helper::{HelperSession, OpenError};

pub enum ConnectError {
    #[cfg(target_os = "macos")]
    TailscaleDns,
    HelperMissing,
    HelperOutdated(String),
    Other(anyhow::Error),
}

impl From<anyhow::Error> for ConnectError {
    fn from(e: anyhow::Error) -> Self {
        Self::Other(e)
    }
}

impl From<std::io::Error> for ConnectError {
    fn from(e: std::io::Error) -> Self {
        Self::Other(e.into())
    }
}

impl From<serde_json::Error> for ConnectError {
    fn from(e: serde_json::Error) -> Self {
        Self::Other(e.into())
    }
}

pub struct Connection {
    /// None in proxy mode on Windows and Linux (no root needed there).
    helper: Option<Arc<Mutex<HelperSession>>>,
    #[cfg(target_os = "macos")]
    tailscale_dns: Option<crate::tailscale::Guard>,
    /// Proxy mode: puts the system proxy back when dropped.
    #[cfg(not(target_os = "macos"))]
    sysproxy: Option<crate::sysproxy::Guard>,
    xray: Arc<Mutex<Child>>,
    /// Tells the watcher that the teardown is intentional.
    closing: Arc<std::sync::atomic::AtomicBool>,
    pub tun: String,
    /// xray's SOCKS inbound, used for the live latency check.
    pub socks: SocketAddr,
    pub user: String,
    pub pass: String,
    /// Skipped routing entries and compatibility warnings shown on the routing page.
    pub warnings: Vec<String>,
    /// The config dials Hysteria somewhere (directly or in a balancer).
    pub hysteria: bool,
    /// How long connecting took, by stage, for the log.
    pub timings: String,
    /// The config balances between nodes: xray's API (loopback) to ask which
    /// one it picked, and the balancer.
    pub balancer: Option<(SocketAddr, Balancer)>,
    /// xray's API, for the traffic counters.
    pub api: Option<SocketAddr>,
    respawn: Arc<Mutex<Respawn>>,
    /// What the tunnel was set up with: a routing change that keeps these can
    /// be applied by restarting xray alone (see [`Connection::rerouter`]).
    tunnel: TunnelInputs,
}

#[derive(Clone)]
struct TunnelInputs {
    /// Proxy mode: the system proxy's port, no TUN.
    proxy: Option<u16>,
    stack: TunStack,
    mtu: TunMtu,
    kill_switch: bool,
    run_dir: PathBuf,
    server: Server,
    iface: String,
    apps: duoray_core::routing::AppRouting,
    route_private: bool,
    bypass: Vec<std::net::IpAddr>,
    direct_socks: Option<SocketAddr>,
    /// xray's API address, kept when the config is rebuilt.
    api: Option<SocketAddr>,
}

/// Everything needed to start the same xray again.
#[derive(Clone)]
struct Respawn {
    config: PathBuf,
    log: PathBuf,
    assets: Option<PathBuf>,
    pid_file: PathBuf,
    socks: SocketAddr,
}

/// How to connect.
#[derive(Clone, Default)]
pub struct Options {
    /// Proxy mode: no TUN; the system proxy points at xray on this port.
    pub proxy_port: Option<u16>,
    pub stack: TunStack,
    pub mtu: TunMtu,
    /// Keep the tunnel and restart xray if it dies (see [`connect`]).
    pub kill_switch: bool,
    #[cfg(target_os = "macos")]
    pub pause_tailscale_dns: bool,
    /// Set by "Отменить": the attempt stops at its next step and undoes
    /// what it already started.
    pub cancel: Arc<AtomicBool>,
}

impl Options {
    // Older helpers ignore unknown JSON fields. Only require an upgrade
    // when the requested connection actually needs the new feature.
    fn required_protocol(&self, apps: bool, route_private: bool) -> u32 {
        if self.proxy_port.is_some() {
            #[cfg(target_os = "macos")]
            return PROTOCOL_PROXY;
            #[cfg(not(target_os = "macos"))]
            return 0;
        }
        let mut needed = if apps { PROTOCOL_APPS } else { 0 };
        if route_private {
            needed = needed.max(PROTOCOL_PRIVATE);
        }
        if self.stack != TunStack::System {
            needed = needed.max(PROTOCOL_STACK);
        }
        if self.mtu != TunMtu::default() {
            needed = needed.max(PROTOCOL_MTU);
        }
        needed
    }
}

/// One attempt at a time touches what attempts share: the xray pid file and
/// port, and the helper session. A cancelled attempt that wakes up late (stuck
/// resolving the server) would otherwise kill the next attempt's xray or hold
/// the helper ("another DUORAY session is active").
static ATTEMPT: Mutex<()> = Mutex::new(());

/// On quit a cancelled attempt may still be pausing DNS, or a switch may
/// own the guard in a callback that the event loop will never run.
#[cfg(target_os = "macos")]
pub fn finish_dns(run_dir: &Path) {
    let _attempt = ATTEMPT.lock().unwrap_or_else(|e| e.into_inner());
    crate::tailscale::recover(run_dir);
}

/// When the last connection was taken down (see [`settle`]).
static LAST_TEARDOWN: Mutex<Option<Instant>> = Mutex::new(None);

/// Runs `step` again for a few seconds while it fails right after a teardown.
/// Switching servers connects the moment the old TUN is gone, but the system
/// is still putting the network back: Windows briefly has no default route,
/// systemd-resolved no DNS server ("не найден маршрут по умолчанию", "cannot
/// resolve" in reports). Any other time a failure is real and returns at once.
fn settle<T>(cancel: &AtomicBool, mut step: impl FnMut() -> Result<T>) -> Result<T> {
    const WINDOW: Duration = Duration::from_secs(5);
    let since = LAST_TEARDOWN.lock().unwrap().map(|t| t.elapsed());
    let deadline = Instant::now() + since.map_or(Duration::ZERO, |s| WINDOW.saturating_sub(s));
    loop {
        match step() {
            Err(_) if Instant::now() < deadline && !cancel.load(Ordering::SeqCst) => {
                std::thread::sleep(Duration::from_millis(250));
            }
            result => return result,
        }
    }
}

fn cancelled_error() -> ConnectError {
    ConnectError::Other(anyhow::anyhow!(tr("подключение отменено")))
}

/// Build the same desktop config for initial connections, switches, routing
/// reloads and temporary test processes. Only modify Xray's runtime copy.
pub fn build_runtime(
    server: &Server,
    iface: &str,
    routing: Option<runtime::Routing<'_>>,
    tun: bool,
) -> Result<runtime::Runtime> {
    let mut rt = runtime::build(server, iface, routing)?;
    limit_background_probes(&mut rt.config, tun);
    Ok(rt)
}

fn limit_background_probes(config: &mut serde_json::Value, tun: bool) {
    // Xray uses Go's case-insensitive JSON field matching. A negative sleep
    // returns immediately, even when the selector matches no nodes at all.
    let Some(sections) = config.as_object_mut() else { return };
    for (name, section) in sections {
        let Some(fields) = section.as_object_mut() else { continue };
        if name.eq_ignore_ascii_case("observatory") {
            for (key, interval) in fields {
                if key.eq_ignore_ascii_case("probeInterval")
                    && let Some(nanos) = interval.as_str().and_then(probe_nanos)
                    && nanos != 0.0 && nanos < 1e9
                {
                    // Zero selects Xray's 10 s default. Keep normal intervals.
                    *interval = serde_json::json!("10s");
                    crate::diag::log("xray observatory: unsafe probe interval reset to 10s");
                }
            }
        } else if tun && name.eq_ignore_ascii_case("burstObservatory") {
            // The secondary check uses the OS HTTP client on every failed
            // node, feeding Xray's own traffic back into TUN. Keep node probes.
            for (key, value) in fields {
                if key.eq_ignore_ascii_case("pingConfig")
                    && let Some(ping) = value.as_object_mut()
                {
                    ping.retain(|k, _| !k.eq_ignore_ascii_case("connectivity"));
                }
            }
        }
    }
}

/// Xray accepts Go durations, including compound values like 1m0.5s.
fn probe_nanos(value: &str) -> Option<f64> {
    let mut rest = value.strip_prefix(['+', '-']).unwrap_or(value);
    let mut nanos = 0.0;
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let amount = rest[..end].parse::<f64>().ok()?;
        let units = &rest[end..];
        let end = units.find(|c: char| c.is_ascii_digit() || c == '.').unwrap_or(units.len());
        let scale = match &units[..end] {
            "h" => 3600e9,
            "m" => 60e9,
            "s" => 1e9,
            "ms" => 1e6,
            "us" | "µs" | "μs" => 1e3,
            "ns" => 1.0,
            _ => return None,
        };
        nanos += (amount * scale).trunc();
        rest = &units[end..];
    }
    Some(if value.starts_with('-') { -nanos } else { nanos })
}

/// Per-app routing works through the TUN only: proxy mode goes without it.
fn effective_routing(routing: &RoutingSettings, proxy: Option<u16>) -> RoutingSettings {
    let mut routing = routing.clone();
    if proxy.is_some() {
        routing.apps = Default::default();
    } else if !routing.advanced && routing.simple.games.iter().any(|game| game == "steam") && routing.apps.mode != AppMode::Only {
        // Community servers may be outside Valve's networks. Match the game
        // executable as well, leaving Steam store and CDN connections alone.
        if routing.apps.mode == AppMode::Off {
            routing.apps.apps.clear();
        }
        routing.apps.mode = AppMode::Bypass;
        for name in ["cs2", "cs2.exe", "dota2", "dota2.exe"] {
            if !routing.apps.apps.iter().any(|app| app.eq_ignore_ascii_case(name)) {
                routing.apps.apps.push(name.into());
            }
        }
    }
    routing
}

/// `proxy_port`: proxy mode (no TUN; the system proxy points at xray there).
/// `kill_switch`: if xray dies, keep the TUN (or the system proxy) so traffic
/// stops instead of going around the VPN, and start xray again; if it will
/// not come back, `on_failure` gets `true` (the tunnel is still up, blocking).
/// `on_failure` is called (from another thread) if the TUN or xray dies,
/// `on_uplink_change` when the physical route changes or macOS wakes:
/// xray is bound to the old one, so the connection has to be made again.
pub fn connect(
    server: &Server,
    run_dir: &Path,
    routing: &RoutingSettings,
    geo: &GeoDir,
    options: Options,
    on_failure: impl Fn(String, bool) + Send + Sync + Clone + 'static,
    on_uplink_change: impl Fn() + Send + 'static,
) -> Result<Connection, ConnectError> {
    #[cfg(target_os = "macos")]
    let pause_tailscale_dns = options.pause_tailscale_dns;
    let proxy_port = options.proxy_port;
    let route_private = proxy_port.is_none() && duoray_core::routing::route_private_in_tun(routing);
    let needed = options.required_protocol(routing.apps.active(), route_private);
    let Options { stack, mtu, kill_switch, cancel, .. } = options;
    let cancelled = || cancel.load(Ordering::SeqCst);
    let started = Instant::now();
    // Proxy mode needs no TUN, and the app sets the system proxy itself,
    // except on macOS: changing it needs root there, so the helper does it.
    let apps_skipped = proxy_port.is_some() && routing.apps.active();
    let routing = &effective_routing(routing, proxy_port);
    let mut helper = if proxy_port.is_none() || cfg!(target_os = "macos") {
        let helper = HelperSession::open().map_err(|e| match e {
            OpenError::Missing => ConnectError::HelperMissing,
            OpenError::Outdated(v) => ConnectError::HelperOutdated(v),
            OpenError::Other(e) => ConnectError::Other(e),
        })?;
        if helper.protocol < needed {
            return Err(ConnectError::HelperOutdated(helper.version.clone()));
        }
        Some(helper)
    } else {
        None
    };
    let iface = settle(&cancel, physical_interface)?;
    #[cfg(target_os = "macos")]
    let initial_route = macos_uplink_route().filter(|(dev, _)| dev == &iface);
    // Fresh databases if downloaded, else the ones shipped with xray (then
    // tags missing there, like geoip:ru-whitelist, are skipped).
    let assets = geo.assets().map(Path::to_path_buf).or_else(|| find_xray().ok().and_then(|(_, a)| a));
    let geo_data = GeoData::load(assets.as_deref(), Some(&geo.lists()));
    let mut rt = settle(&cancel, || {
        let rules = runtime::Routing { settings: routing, geo: &geo_data };
        build_runtime(server, &iface, Some(rules), proxy_port.is_none())
    }).context("preparing xray config")?;
    // Held until this attempt returns, connected or not.
    let _attempt = ATTEMPT.lock().unwrap_or_else(|e| e.into_inner());
    if cancelled() {
        return Err(cancelled_error());
    }
    // Before the port check: our own xray from a previous run may hold it.
    std::fs::create_dir_all(run_dir)?;
    kill_stale_xray(run_dir);
    if let Some(port) = proxy_port {
        // A fixed port: something else on it would answer instead of xray.
        // The xray just stopped above may need a moment to let it go.
        let free = (0..20).any(|_| {
            let free = std::net::TcpListener::bind(("127.0.0.1", port)).is_ok();
            if !free {
                std::thread::sleep(Duration::from_millis(100));
            }
            free
        });
        if !free {
            return Err(ConnectError::Other(anyhow::anyhow!(trf!("порт {port} занят другой программой. Выберите другой порт прокси в настройках", port = port))));
        }
        rt.open_proxy(port);
    }
    let config_done = started.elapsed();
    let mut warnings = rt.warnings.clone();
    if apps_skipped {
        warnings.push(tr("Маршрутизация по приложениям работает только в режиме TUN, в режиме прокси она выключена.").into());
    }
    #[cfg(target_os = "macos")]
    {
        if routing.apps.active()
            && Command::new("/bin/ps").args(["-axo", "comm="]).output().ok().is_some_and(|out| {
                out.status.success()
                    && String::from_utf8_lossy(&out.stdout).lines().any(|line| {
                        Path::new(line.trim()).file_name().is_some_and(|name| name == "com.adguard.mac.adguard.network-extension")
                    })
            })
        {
            warnings.push(
                tr("Работает сетевое расширение AdGuard. При фильтрации оно может открывать соединения от своего имени: \
                 правила Chrome и Zen тогда не сработают. Исключите выбранные приложения из фильтрации AdGuard \
                 или временно выключите его защиту для проверки, затем полностью перезапустите браузер.").into(),
            );
        }
    }
    let hysteria = rt.config["outbounds"]
        .as_array()
        .is_some_and(|o| o.iter().any(|ob| matches!(ob["protocol"].as_str(), Some("hysteria" | "hysteria2"))));

    // xray's API (loopback): the traffic through it, and for a balancer the
    // node it picked.
    let api = runtime::free_port().ok().map(|port| SocketAddr::from(([127, 0, 0, 1], port)));
    if let Some(api) = api {
        balancer::add_api(&mut rt.config, api);
    }
    let balancer = api.and_then(|api| balancer::main_balancer(&rt.config).map(|b| (api, b)));

    let config_path = run_dir.join("xray.json");
    write_private(&config_path, &serde_json::to_vec_pretty(&rt.config)?)?;
    let log_path = run_dir.join("xray.log");
    // After configuration and under ATTEMPT, before starting xray or
    // changing routes. The guard follows the TUN across server switches.
    #[cfg(target_os = "macos")]
    let tailscale_dns = if proxy_port.is_none() && crate::tailscale::conflict().unwrap_or(false) {
        if !pause_tailscale_dns {
            return Err(ConnectError::TailscaleDns);
        }
        let guard = crate::tailscale::pause(run_dir).map_err(|e| {
            crate::diag::log(format!("Tailscale DNS: {e}"));
            anyhow::anyhow!(crate::tailscale::manual_fix())
        })?;
        if cancelled() {
            return Err(cancelled_error());
        }
        Some(guard)
    } else {
        None
    };
    let mut child = spawn_xray(&config_path, &log_path, assets.as_deref())?;
    let pid_file = run_dir.join("xray.pid");
    let _ = std::fs::write(&pid_file, child.id().to_string());
    let respawn = Arc::new(Mutex::new(Respawn {
        config: config_path.clone(),
        log: log_path.clone(),
        assets: assets.clone(),
        pid_file,
        socks: rt.socks,
    }));

    if let Err(e) = wait_listening(rt.socks, &mut child, Duration::from_secs(20), Some(&cancel)) {
        let _ = child.kill();
        let _ = child.wait();
        if cancelled() {
            return Err(cancelled_error());
        }
        return Err(ConnectError::Other(e.context(log_tail(&log_path))));
    }
    let xray_done = started.elapsed();

    let (socks, user, pass) = (rt.socks, rt.user.clone(), rt.pass.clone());
    let tunnel = TunnelInputs {
        proxy: proxy_port,
        stack,
        mtu,
        kill_switch,
        run_dir: run_dir.to_path_buf(),
        server: server.clone(),
        iface: iface.clone(),
        apps: routing.apps.clone(),
        route_private,
        bypass: rt.bypass.clone(),
        direct_socks: rt.direct_socks,
        api,
    };
    #[cfg(not(target_os = "macos"))]
    let mut sysproxy = None;
    let up = match (proxy_port, helper.as_mut()) {
        (Some(port), _helper) => {
            #[cfg(target_os = "macos")]
            let set = _helper.expect("the helper is opened for the proxy on macOS").system_proxy(port).map(|()| None);
            #[cfg(not(target_os = "macos"))]
            let set = crate::sysproxy::enable(run_dir, port).map(|(guard, warning)| {
                sysproxy = Some(guard);
                warning
            });
            set.map(|warning| {
                warnings.extend(warning);
                trf!("прокси 127.0.0.1:{port}", port = port)
            })
            .context(tr("системный прокси"))
        }
        (None, Some(helper)) => helper
            .start(TunRequest {
                stack,
                mtu,
                socks: rt.socks,
                user: rt.user,
                pass: rt.pass,
                bypass: rt.bypass,
                ipv6: tun_ipv6(&iface),
                apps: rt.direct_socks.map(|direct_socks| AppsRequest {
                    only: routing.apps.mode == AppMode::Only,
                    apps: routing.apps.apps.clone(),
                    direct_socks,
                }),
                route_private,
                ignore_pid: Some(child.id()),
            })
            .context("TUN"),
        (None, None) => unreachable!("TUN mode always opens the helper"),
    };
    let tun = match up {
        Ok(t) => t,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ConnectError::Other(e));
        }
    };
    // Cancelled while the tunnel came up: take it down before the next
    // attempt gets the lock.
    if cancelled() {
        if let Some(h) = helper.as_mut() {
            let _ = h.stop();
        }
        #[cfg(not(target_os = "macos"))]
        drop(sysproxy);
        let _ = child.kill();
        let _ = child.wait();
        return Err(cancelled_error());
    }

    let xray = Arc::new(Mutex::new(child));
    let helper = helper.map(|h| Arc::new(Mutex::new(h)));
    let closing = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Watchdog: the helper never pushes messages, so ask it (and check xray).
    std::thread::spawn({
        let (xray, helper, closing) = (xray.clone(), helper.clone(), closing.clone());
        let iface = iface.clone();
        let respawn = respawn.clone();
        move || {
            let gone = |closing: &std::sync::atomic::AtomicBool| closing.load(std::sync::atomic::Ordering::SeqCst);
            let mut moved = 0;
            // When xray was started again without a kill switch (see below).
            let mut restarts: Vec<Instant> = vec![];
            #[cfg(target_os = "macos")]
            let mut uplink = MacUplink::new(initial_route);
            loop {
                // Measure just the sleep, excluding slow helper calls and xray restarts.
                #[cfg(target_os = "macos")]
                let (wall, mono) = (SystemTime::now(), Instant::now());
                std::thread::sleep(Duration::from_secs(2));
                if gone(&closing) {
                    return;
                }
                #[cfg(target_os = "macos")]
                {
                    let woke = sleep_wake_detected(wall.elapsed().unwrap_or_default(), mono.elapsed());
                    if uplink.needs_reconnect(&iface, macos_uplink_route(), woke) {
                        // Only teardown stops this watchdog. The UI can be busy
                        // switching servers, in which case retry on the next tick.
                        on_uplink_change();
                    }
                }
                // Twice in a row: interfaces come and go for a moment while switching.
                if cfg!(target_os = "linux") {
                    match uplink_interface() {
                        Some(now) if now != iface => moved += 1,
                        _ => moved = 0,
                    }
                    if moved >= 2 {
                        on_uplink_change();
                    }
                }
                let (pid, exited) = {
                    let mut child = xray.lock().unwrap();
                    (child.id(), child.try_wait())
                };
                if let Ok(Some(status)) = exited {
                    if gone(&closing) {
                        return;
                    }
                    let r = respawn.lock().unwrap().clone();
                    let mut why = trf!("xray остановился ({status}). {p0}", status = status, p0 = log_tail(&r.log));
                    let others = other_vpn_processes();
                    if !others.is_empty() {
                        why = trf!("{why} | другие VPN: {p0}", why = why, p0 = others.join(", "));
                    }
                    // Without a kill switch, give up after three restarts in ten minutes.
                    restarts.retain(|t| t.elapsed() < Duration::from_secs(600));
                    if !kill_switch && restarts.len() >= 3 {
                        return on_failure(why, false);
                    }
                    match restart_xray(&xray, pid, &r, &closing, helper.as_ref()) {
                        Restart::Superseded => continue,
                        Restart::Failed => return on_failure(why, kill_switch),
                        Restart::Ready if kill_switch => {
                            crate::diag::log(format!("kill switch: xray stopped ({status}), started again"));
                        }
                        Restart::Ready => {
                            restarts.push(Instant::now());
                            crate::diag::auto("xray_restarted", &why);
                        }
                    }
                    continue;
                }
                let Some(helper) = &helper else { continue };
                let status = helper.lock().unwrap().status();
                if gone(&closing) {
                    return;
                }
                match status {
                    Ok(None) => {}
                    Ok(Some(reason)) => return on_failure(trf!("Туннель остановился: {reason}", reason = reason), false),
                    Err(_) => return on_failure(String::new(), false),
                }
            }
        }
    });

    let secs = |d: Duration| format!("{:.1}", d.as_secs_f32());
    let timings = format!(
        "in {} s (config {}, xray {}, {} {})",
        secs(started.elapsed()),
        secs(config_done),
        secs(xray_done - config_done),
        if proxy_port.is_some() { "proxy" } else { "tun" },
        secs(started.elapsed() - xray_done),
    );
    Ok(Connection {
        timings,
        helper,
        #[cfg(target_os = "macos")]
        tailscale_dns,
        #[cfg(not(target_os = "macos"))]
        sysproxy,
        xray,
        closing,
        tun,
        socks,
        user,
        pass,
        warnings,
        hysteria,
        balancer,
        api,
        respawn,
        tunnel,
    })
}

impl Connection {
    pub fn server(&self) -> &Server {
        &self.tunnel.server
    }

    /// Whether switching to another server or routing settings can hot-swap
    /// xray and update the TUN in place without tearing down the TUN interface.
    pub fn can_switch(&self, settings: &duoray_core::store::Settings) -> bool {
        if settings.proxy_mode || self.tunnel.proxy.is_some()
            || settings.kill_switch != self.tunnel.kill_switch
            || settings.tun_stack != self.tunnel.stack
            || settings.tun_mtu != self.tunnel.mtu
        {
            return false;
        }
        let route_private = duoray_core::routing::route_private_in_tun(&settings.routing);
        if route_private != self.tunnel.route_private {
            return false;
        }
        self.helper
            .as_ref()
            .is_some_and(|h| h.lock().unwrap().protocol >= PROTOCOL_SWITCH)
    }

    /// Hot-swaps the active TUN connection to `server` and `routing`: starts a
    /// fresh xray on a new loopback port while the old one keeps serving traffic,
    /// asks the helper to update bypass routes and switch DUOTUN to the new
    /// SOCKS inbound, then kills the old xray. On failure returns the untouched
    /// existing `Connection` along with the error.
    pub fn switch(
        mut self,
        server: &Server,
        routing: &RoutingSettings,
        geo: &GeoDir,
    ) -> std::result::Result<Self, (Self, anyhow::Error)> {
        let started = Instant::now();
        let routing = effective_routing(routing, None);
        let assets = geo.assets().map(Path::to_path_buf).or_else(|| find_xray().ok().and_then(|(_, a)| a));
        let geo_data = GeoData::load(assets.as_deref(), Some(&geo.lists()));
        let rules = runtime::Routing { settings: &routing, geo: &geo_data };
        let mut rt = match build_runtime(server, &self.tunnel.iface, Some(rules), true)
            .context("preparing xray config")
        {
            Ok(rt) => rt,
            Err(e) => return Err((self, e)),
        };
        let config_done = started.elapsed();

        let warnings = rt.warnings.clone();
        let hysteria = rt.config["outbounds"]
            .as_array()
            .is_some_and(|o| o.iter().any(|ob| matches!(ob["protocol"].as_str(), Some("hysteria" | "hysteria2"))));

        let api = runtime::free_port().ok().map(|port| SocketAddr::from(([127, 0, 0, 1], port)));
        if let Some(api) = api {
            balancer::add_api(&mut rt.config, api);
        }
        let balancer = api.and_then(|api| balancer::main_balancer(&rt.config).map(|b| (api, b)));

        // Alternate config/log file names so the still-running old xray does
        // not hold a file lock on Windows while the new one starts.
        let prev = self.respawn.lock().unwrap().clone();
        let use_alt = prev.config.file_name().is_some_and(|n| n == "xray.json");
        let config_path = self.tunnel.run_dir.join(if use_alt { "xray-alt.json" } else { "xray.json" });
        let log_path = self.tunnel.run_dir.join(if use_alt { "xray-alt.log" } else { "xray.log" });

        let config_bytes = match serde_json::to_vec_pretty(&rt.config) {
            Ok(b) => b,
            Err(e) => return Err((self, e.into())),
        };
        if let Err(e) = write_private(&config_path, &config_bytes) {
            return Err((self, e));
        }
        let mut fresh = match spawn_xray(&config_path, &log_path, assets.as_deref()) {
            Ok(c) => c,
            Err(e) => return Err((self, e)),
        };
        if let Err(e) = wait_listening(rt.socks, &mut fresh, Duration::from_secs(20), None) {
            let _ = fresh.kill();
            let _ = fresh.wait();
            return Err((self, e.context(log_tail(&log_path))));
        }
        let xray_done = started.elapsed();

        let switch_req = SwitchRequest {
            socks: rt.socks,
            user: rt.user.clone(),
            pass: rt.pass.clone(),
            bypass: rt.bypass.clone(),
            apps: rt.direct_socks.map(|direct_socks| AppsRequest {
                only: routing.apps.mode == AppMode::Only,
                apps: routing.apps.apps.clone(),
                direct_socks,
            }),
            ignore_pid: Some(fresh.id()),
        };

        // Hold the xray lock across the swap so the watchdog never observes
        // the old xray exiting.
        let switch_res = {
            let mut old_xray = self.xray.lock().unwrap();
            let helper_res = match &self.helper {
                Some(h) => h.lock().unwrap().switch(switch_req).context("TUN switch"),
                None => Err(anyhow::anyhow!("no helper session")),
            };
            match helper_res {
                Ok(()) => {
                    let _ = old_xray.kill();
                    let _ = old_xray.wait();
                    let _ = std::fs::write(&prev.pid_file, fresh.id().to_string());
                    *old_xray = fresh;
                    *self.respawn.lock().unwrap() = Respawn {
                        config: config_path,
                        log: log_path,
                        assets,
                        pid_file: prev.pid_file,
                        socks: rt.socks,
                    };
                    Ok(())
                }
                Err(e) => {
                    let _ = fresh.kill();
                    let _ = fresh.wait();
                    Err(e)
                }
            }
        };
        if let Err(e) = switch_res {
            return Err((self, e));
        }

        let secs = |d: Duration| format!("{:.2}", d.as_secs_f32());
        self.timings = format!(
            "in {} s (config {}, xray {}, switch {})",
            secs(started.elapsed()),
            secs(config_done),
            secs(xray_done - config_done),
            secs(started.elapsed() - xray_done),
        );
        self.socks = rt.socks;
        self.user = rt.user;
        self.pass = rt.pass;
        self.warnings = warnings;
        self.hysteria = hysteria;
        self.balancer = balancer;
        self.api = api;
        self.tunnel.server = server.clone();
        self.tunnel.apps = routing.apps;
        self.tunnel.bypass = rt.bypass;
        self.tunnel.direct_socks = rt.direct_socks;
        self.tunnel.api = api;
        Ok(self)
    }

    /// Restarts xray with the same config, port and credentials while the TUN
    /// stays up: open connections drop, new ones go through the fresh xray.
    /// Returns a job to run off the UI thread. The watchdog shares the lock,
    /// so it never sees the old process exit.
    pub fn xray_restarter(&self) -> impl FnOnce() -> Result<()> + Send + 'static {
        let (xray, respawn) = (self.xray.clone(), self.respawn.clone());
        let (helper, closing, socks) = (self.helper.clone(), self.closing.clone(), self.socks);
        move || {
            let mut child = xray.lock().unwrap();
            let r = respawn.lock().unwrap().clone();
            if closing.load(Ordering::SeqCst) || r.socks != socks {
                return Ok(());
            }
            r.replace(&mut child, &closing, helper.as_ref(), Duration::from_secs(20))
        }
    }

    /// A job that applies new routing without touching the tunnel: a fresh
    /// xray config on the same SOCKS port and credentials, then an xray
    /// restart (open connections drop, the VPN stays up). `None` when the
    /// change needs a new tunnel: other per-app rules. The job returns
    /// `Ok(None)` if it finds that the server's addresses changed (the tunnel
    /// lets the old ones past itself): reconnect then.
    pub fn rerouter(
        &self,
        routing: &RoutingSettings,
        geo: &GeoDir,
    ) -> Option<impl FnOnce() -> Result<Option<Vec<String>>> + Send + 'static> {
        let routing = effective_routing(routing, self.tunnel.proxy);
        let route_private = self.tunnel.proxy.is_none() && duoray_core::routing::route_private_in_tun(&routing);
        if routing.apps != self.tunnel.apps || route_private != self.tunnel.route_private {
            return None;
        }
        let (t, respawn, xray) = (self.tunnel.clone(), self.respawn.clone(), self.xray.clone());
        let (user, pass, lists) = (self.user.clone(), self.pass.clone(), geo.lists());
        let (helper, closing, socks) = (self.helper.clone(), self.closing.clone(), self.socks);
        Some(move || {
            let r = respawn.lock().unwrap().clone();
            let geo_data = GeoData::load(r.assets.as_deref(), Some(&lists));
            let rules = runtime::Routing { settings: &routing, geo: &geo_data };
            let mut rt = build_runtime(&t.server, &t.iface, Some(rules), t.proxy.is_none())
                .context("preparing xray config")?;
            if rt.bypass != t.bypass || rt.direct_socks.is_some() != t.direct_socks.is_some() {
                return Ok(None);
            }
            if let Some(port) = t.proxy {
                rt.open_proxy(port);
            }
            keep_inbounds(&mut rt.config, r.socks.port(), t.direct_socks.map(|a| a.port()), &user, &pass);
            if let Some(api) = t.api {
                balancer::add_api(&mut rt.config, api);
            }
            let mut child = xray.lock().unwrap();
            // A disconnect or server switch may have won while building the config.
            if closing.load(Ordering::SeqCst) || respawn.lock().unwrap().socks != socks {
                return Ok(None);
            }
            write_private(&r.config, &serde_json::to_vec_pretty(&rt.config)?)?;
            r.replace(&mut child, &closing, helper.as_ref(), Duration::from_secs(20))?;
            Ok(Some(rt.warnings))
        })
    }

    /// The network first (TUN down or the system proxy back), then xray.
    pub fn disconnect(self) {
        self.closing.store(true, std::sync::atomic::Ordering::SeqCst);
        // A retry must not inspect DNS while a previous guard is restoring it.
        #[cfg(target_os = "macos")]
        let _attempt = ATTEMPT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(helper) = &self.helper {
            let _ = helper.lock().unwrap().stop();
        }
        drop(self.helper);
        #[cfg(target_os = "macos")]
        drop(self.tailscale_dns);
        #[cfg(not(target_os = "macos"))]
        drop(self.sysproxy);
        let mut x = self.xray.lock().unwrap();
        let _ = x.kill();
        let _ = x.wait();
        *LAST_TEARDOWN.lock().unwrap() = Some(Instant::now());
    }
}

impl Respawn {
    // Called under the child lock, just like a hot server switch. The new
    // child stays owned even on a timeout so the watchdog can observe it.
    fn replace(
        &self,
        child: &mut Child,
        closing: &AtomicBool,
        helper: Option<&Arc<Mutex<HelperSession>>>,
        timeout: Duration,
    ) -> Result<()> {
        let _ = child.kill();
        let _ = child.wait();
        *child = spawn_xray(&self.config, &self.log, self.assets.as_deref())?;
        let _ = std::fs::write(&self.pid_file, child.id().to_string());
        wait_listening(self.socks, child, timeout, Some(closing))
            .map_err(|e| e.context(log_tail(&self.log)))?;
        if let Some(helper) = helper
            && let Err(err) = helper.lock().unwrap().refresh_proxy(child.id())
        {
            // Older helpers can still rediscover the proxy by executable path.
            crate::diag::log(format!("TUN proxy PID refresh failed: {err}"));
        }
        Ok(())
    }
}

enum Restart {
    Ready,
    Superseded,
    Failed,
}

/// Retry a stopped Xray without bringing down the tunnel.
fn restart_xray(
    xray: &Mutex<Child>,
    exited_pid: u32,
    r: &Respawn,
    closing: &AtomicBool,
    helper: Option<&Arc<Mutex<HelperSession>>>,
) -> Restart {
    let mut expected = exited_pid;
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(2));
        }
        let mut child = xray.lock().unwrap();
        if closing.load(Ordering::SeqCst) || child.id() != expected {
            return Restart::Superseded;
        }
        if r.replace(&mut child, closing, helper, Duration::from_secs(10)).is_ok() {
            return Restart::Ready;
        }
        expected = child.id();
        let _ = child.kill();
        let _ = child.wait();
        if closing.load(Ordering::SeqCst) {
            return Restart::Superseded;
        }
    }
    Restart::Failed
}

/// Points a fresh config's SOCKS inbounds at the port and credentials the
/// tunnel already uses.
fn keep_inbounds(config: &mut serde_json::Value, socks: u16, direct: Option<u16>, user: &str, pass: &str) {
    for inbound in config["inbounds"].as_array_mut().into_iter().flatten() {
        let port = match inbound["tag"].as_str() {
            Some(duoray_core::routing::DIRECT_INBOUND) => direct,
            _ => Some(socks),
        };
        if let Some(port) = port {
            inbound["port"] = serde_json::json!(port);
            // Proxy mode has none.
            if !user.is_empty() {
                inbound["settings"]["accounts"] = serde_json::json!([{ "user": user, "pass": pass }]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_request_the_helper_features_used_by_the_tunnel() {
        let mut opts = Options::default();
        assert_eq!(opts.required_protocol(false, false), 0);
        assert_eq!(opts.required_protocol(true, true), PROTOCOL_PRIVATE);
        opts.mtu = TunMtu::try_from(1400).unwrap();
        assert_eq!(opts.required_protocol(false, false), PROTOCOL_MTU);
        let stack_protocol: u32 = if cfg!(windows) { 9 } else { 7 };
        let proxy_protocol = if cfg!(target_os = "macos") { duoray_core::helper_proto::PROTOCOL_PROXY } else { 0 };
        for stack in [TunStack::Gvisor, TunStack::Mixed] {
            let mut opts = Options { stack, ..Options::default() };
            assert_eq!(opts.required_protocol(false, false), stack_protocol);
            opts.mtu = TunMtu::try_from(1400).unwrap();
            assert_eq!(opts.required_protocol(true, true), stack_protocol.max(PROTOCOL_MTU));
            if TunStack::AVAILABLE.contains(&stack) {
                assert!(opts.required_protocol(true, true) <= duoray_core::helper_proto::PROTOCOL);
            }
            opts.proxy_port = Some(10808);
            assert_eq!(opts.required_protocol(true, true), proxy_protocol);
        }
    }

    #[test]
    fn desktop_runtime_limits_probes_without_editing_the_subscription() {
        let server = Server::from_xray_config(serde_json::json!({
            "outbounds": [{"protocol": "vless", "tag": "node", "settings": {"address": "192.0.2.1", "port": 443}}],
            "observatory": {"subjectSelector": ["node"], "probeInterval": "-1s"}
        })).unwrap();
        let original = server.clone();
        for tun in [false, true] {
            let rt = build_runtime(&server, "eth0", None, tun).unwrap();
            assert_eq!(rt.config["observatory"]["probeInterval"], "10s");
            assert_eq!(rt.config["observatory"]["subjectSelector"][0], "node");
        }
        assert_eq!(server, original);
    }

    #[test]
    fn limits_runaway_probes_and_keeps_balancer_checks() {
        use serde_json::json;
        for interval in ["-1s", "1ns", "1ms", "0.5s", "500ms100µs", "1μs"] {
            let mut config = json!({"Observatory": {"probeinterval": interval}});
            limit_background_probes(&mut config, false);
            assert_eq!(config["Observatory"]["probeinterval"], "10s");
        }
        for interval in ["0s", "1s", "1000ms", "1m30s", "500ms500ms", "5m", "0.1s0.9s", "bad"] {
            let mut config = json!({"observatory": {"probeInterval": interval}});
            limit_background_probes(&mut config, true);
            assert_eq!(config["observatory"]["probeInterval"], interval);
        }
        let mut config = json!({"burstObservatory": {
            "subjectSelector": ["proxy"],
            "pingConfig": {"destination": "https://example.org", "connectivity": "https://example.net"}
        }});
        let original = config.clone();
        limit_background_probes(&mut config, false);
        assert_eq!(config, original);
        limit_background_probes(&mut config, true);
        assert_eq!(config["burstObservatory"]["pingConfig"], json!({"destination": "https://example.org"}));
        assert_eq!(config["burstObservatory"]["subjectSelector"], json!(["proxy"]));
    }

    #[test]
    fn steam_bypass_respects_explicit_app_mode() {
        let mut settings = RoutingSettings::default();
        settings.simple.games.push("steam".into());
        settings.apps.apps.push("browser".into());
        let effective = effective_routing(&settings, None);
        assert_eq!(effective.apps.mode, AppMode::Bypass);
        assert!(effective.apps.apps.iter().any(|a| a == "cs2.exe"));
        assert!(!effective.apps.apps.contains(&"browser".into()));
        assert!(!effective_routing(&settings, Some(8080)).apps.active());

        settings.apps.mode = AppMode::Bypass;
        settings.apps.apps.push("CS2.EXE".into());
        let effective = effective_routing(&settings, None);
        assert!(effective.apps.apps.contains(&"browser".into()));
        assert_eq!(effective.apps.apps.iter().filter(|a| a.eq_ignore_ascii_case("cs2.exe")).count(), 1);
        assert!(effective.apps.apps.contains(&"dota2".into()));

        settings.apps.mode = AppMode::Only;
        assert_eq!(effective_routing(&settings, None).apps, settings.apps);
        settings.apps.mode = AppMode::Off;
        settings.advanced = true;
        assert_eq!(effective_routing(&settings, None).apps, settings.apps);
    }

    #[cfg(unix)]
    #[test]
    fn wait_listening_sees_a_listener_and_names_the_error_without_one() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let mut attempts = 0;
        loop {
            attempts += 1;
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            assert!(wait_listening(addr, &mut child, Duration::from_secs(3), None).is_ok());
            drop(listener);
            match wait_listening(addr, &mut child, Duration::from_millis(300), None) {
                Ok(()) if attempts < 10 => {
                    // Another parallel test may bind this just-released ephemeral port.
                    let error = std::net::TcpListener::bind(addr).unwrap_err();
                    assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
                    continue;
                }
                Ok(()) => panic!("a closed port still looks ready after {attempts} attempts"),
                Err(error) => {
                    let error = error.to_string();
                    assert!(error.contains("порт свободен; ConnectionRefused os error"), "{error}");
                    break;
                }
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn settle_retries_only_right_after_a_teardown() {
        let cancel = AtomicBool::new(false);
        let mut tries = 0;
        *LAST_TEARDOWN.lock().unwrap() = None;
        assert!(settle(&cancel, || -> Result<()> { tries += 1; bail!("no route") }).is_err());
        assert_eq!(tries, 1, "a failure with no teardown before is real");

        *LAST_TEARDOWN.lock().unwrap() = Some(Instant::now());
        tries = 0;
        let got = settle(&cancel, || { tries += 1; if tries < 3 { bail!("no route") } else { Ok(tries) } });
        assert_eq!(got.unwrap(), 3, "the network came back during the window");

        cancel.store(true, Ordering::SeqCst);
        tries = 0;
        assert!(settle(&cancel, || -> Result<()> { tries += 1; bail!("no route") }).is_err());
        assert_eq!(tries, 1, "cancel stops waiting");
        *LAST_TEARDOWN.lock().unwrap() = None;
    }

    #[test]
    fn rerouted_config_keeps_the_tunnel_endpoints() {
        let mut config = serde_json::json!({ "inbounds": [
            { "tag": "socks", "port": 1111, "settings": { "auth": "password", "accounts": [{ "user": "new", "pass": "new" }] } },
            { "tag": duoray_core::routing::DIRECT_INBOUND, "port": 2222, "settings": { "accounts": [{ "user": "new", "pass": "new" }] } },
        ]});
        super::keep_inbounds(&mut config, 40000, Some(40001), "u", "p");
        assert_eq!(config["inbounds"][0]["port"], 40000);
        assert_eq!(config["inbounds"][1]["port"], 40001);
        for i in 0..2 {
            assert_eq!(config["inbounds"][i]["settings"]["accounts"], serde_json::json!([{ "user": "u", "pass": "p" }]));
        }
        assert_eq!(config["inbounds"][0]["settings"]["auth"], "password");
    }

    #[test]
    fn sleep_wake_detection_triggers_on_wall_jump_or_mono_stall() {
        // Normal 2 s watchdog tick.
        assert!(!sleep_wake_detected(Duration::from_secs(2), Duration::from_secs(2)));
        // Minor NTP drift / scheduling jitter.
        assert!(!sleep_wake_detected(Duration::from_secs(5), Duration::from_secs(2)));
        // Wall clock jumped backward (represented as ZERO).
        assert!(!sleep_wake_detected(Duration::ZERO, Duration::from_secs(2)));
        // System slept for 30 s (Instant paused at ~2 s, wall jumped 32 s).
        assert!(sleep_wake_detected(Duration::from_secs(32), Duration::from_secs(2)));
        // Monotonic clock itself stalled (e.g. process frozen for 20 s).
        assert!(sleep_wake_detected(Duration::from_secs(20), Duration::from_secs(20)));
    }

    #[test]
    fn wake_waits_for_stable_route_and_retries_until_teardown() {
        let route = || Some(("en0".into(), "192.168.1.1".into()));
        let mut uplink = MacUplink::new(route());
        assert!(!uplink.needs_reconnect("en0", None, true));
        for _ in 0..60 {
            assert!(!uplink.needs_reconnect("en0", None, false));
        }
        assert!(!uplink.needs_reconnect("en0", route(), false));
        assert!(uplink.needs_reconnect("en0", route(), false));
        assert!(uplink.needs_reconnect("en0", route(), false));
    }

    #[test]
    fn uplink_ignores_transient_routes_and_tracks_gateway_changes() {
        let mut uplink = MacUplink::new(None);
        let tick = |uplink: &mut MacUplink, dev: &str, gateway: &str| {
            uplink.needs_reconnect("en0", Some((dev.into(), gateway.into())), false)
        };
        assert!(!tick(&mut uplink, "en0", "192.168.1.1"));
        assert!(!tick(&mut uplink, "en1", "192.168.1.1"));
        assert!(!tick(&mut uplink, "en0", "192.168.1.1"));
        assert!(!tick(&mut uplink, "en0", "10.0.0.1"));
        assert!(tick(&mut uplink, "en0", "10.0.0.1"));
    }

    #[test]
    fn parses_macos_default_route_skipping_tunnels() {
        let sample = "\
Routing tables

Internet:
Destination        Gateway            Flags               Netif Expire
default            link#20            UCSg                utun4
default            192.168.1.1        UGScg                 en0
0/1                link#20            UCS                 utun4
128.0/1            link#20            UCS                 utun4
";
        assert_eq!(
            parse_macos_default_route(sample),
            Some(("en0".to_string(), "192.168.1.1".to_string()))
        );
    }
}

pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(data)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, data)?;
        Ok(())
    }
}

/// The uplink xray must bind to. Skips tunnels: another VPN may own the top route.
/// The real uplink even when another VPN owns the top route; used by ping so
/// probes never go through someone else's tunnel.
/// No console window for helper processes on Windows (the GUI has none).
pub fn hidden(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Default-route adapters by preference: (alias, looks like a VPN).
#[cfg(windows)]
fn windows_default_aliases() -> Result<Vec<(String, bool)>> {
    windows_default_aliases_for(windows_sys::Win32::Networking::WinSock::AF_INET)
}

/// Default routes of one address family (AF_INET, AF_INET6).
#[cfg(windows)]
fn windows_default_aliases_for(family: u16) -> Result<Vec<(String, bool)>> {
    // The IP Helper API directly: a PowerShell start costs about two seconds.
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetIfEntry2, GetIpForwardTable2, GetIpInterfaceEntry, MIB_IF_ROW2, MIB_IPFORWARD_TABLE2,
        MIB_IPINTERFACE_ROW,
    };
    let mut table: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    // SAFETY: on success the table is ours until FreeMibTable.
    let err = unsafe { GetIpForwardTable2(family, &mut table) };
    if err != 0 {
        bail!("GetIpForwardTable2: error {err}");
    }
    // SAFETY: the table holds NumEntries rows.
    let rows = unsafe { std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize) };
    let wide = |s: &[u16]| String::from_utf16_lossy(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())]);
    let mut found: Vec<(u32, String, bool)> = vec![];
    for row in rows.iter().filter(|r| r.DestinationPrefix.PrefixLength == 0) {
        let mut iface = MIB_IPINTERFACE_ROW { Family: family, InterfaceLuid: row.InterfaceLuid, ..Default::default() };
        // SAFETY: Family and InterfaceLuid identify the row to fill.
        if unsafe { GetIpInterfaceEntry(&mut iface) } != 0 || !iface.Connected {
            continue;
        }
        let mut entry = MIB_IF_ROW2 { InterfaceLuid: row.InterfaceLuid, ..Default::default() };
        // SAFETY: InterfaceLuid identifies the row to fill.
        if unsafe { GetIfEntry2(&mut entry) } != 0 {
            continue;
        }
        let (alias, desc) = (wide(&entry.Alias), wide(&entry.Description));
        let hay = format!("{alias} {desc}").to_lowercase();
        let vpn = ["duoray", "wintun", "wireguard", "tap-", "tailscale", "openvpn", "happ", "throne", "hiddify", "nekoray", "sing-tun", "clash", "mihomo", "v2ray", "xray"]
            .iter()
            .any(|k| hay.contains(k));
        found.push((row.Metric.saturating_add(iface.Metric), alias, vpn));
    }
    // SAFETY: allocated by GetIpForwardTable2 above.
    unsafe { FreeMibTable(table.cast()) };
    found.sort_by_key(|f| f.0);
    Ok(found.into_iter().map(|(_, a, vpn)| (a, vpn)).collect())
}

#[cfg(windows)]
fn windows_uplink() -> Result<String> {
    let aliases = windows_default_aliases()?;
    match aliases.first() {
        None => bail!("не найден маршрут по умолчанию"),
        Some((a, true)) => bail!("активен другой VPN ({a}). Выключите его и попробуйте снова"),
        Some((a, false)) => Ok(a.clone()),
    }
}

/// Whether the TUN should carry IPv6. Windows binds xray's direct sockets to
/// the uplink only weakly (IP_UNICAST_IF): with no IPv6 route there, an IPv6
/// dial (a site whose IPv4 does not answer) takes the TUN's IPv6 route back
/// into xray and loops until the ports run out. Without IPv6 on the uplink
/// there is nothing to leak, so the TUN stays IPv4 and such dials fail fast.
fn tun_ipv6(iface: &str) -> bool {
    #[cfg(windows)]
    {
        let v6 = windows_default_aliases_for(windows_sys::Win32::Networking::WinSock::AF_INET6);
        let has = v6.is_ok_and(|routes| routes.iter().any(|(alias, _)| alias == iface));
        if !has {
            crate::diag::log(format!("no IPv6 route on {iface}: TUN IPv4 only"));
        }
        has
    }
    #[cfg(not(windows))]
    {
        let _ = iface;
        true
    }
}

pub fn uplink_interface() -> Option<String> {
    #[cfg(windows)]
    return windows_default_aliases().ok()?.into_iter().find(|(_, vpn)| !vpn).map(|(a, _)| a);
    #[cfg(target_os = "linux")]
    return linux_default_devs().ok()?.into_iter().find(|d| !is_tunnel_dev(d));
    #[cfg(target_os = "macos")]
    {
        return macos_uplink_route().map(|(iface, _)| iface);
    }
    #[allow(unreachable_code)]
    None
}

/// Returns `true` when wall-clock time jumped significantly ahead of the
/// monotonic watchdog interval (macOS `Instant` pauses during system sleep)
/// or when the monotonic clock itself stalled far beyond the 2 s tick.
#[cfg(any(target_os = "macos", test))]
fn sleep_wake_detected(wall_elapsed: Duration, mono_elapsed: Duration) -> bool {
    const WALL_SKEW_THRESHOLD: Duration = Duration::from_secs(10);
    const MONO_STALL_THRESHOLD: Duration = Duration::from_secs(15);
    wall_elapsed.saturating_sub(mono_elapsed) >= WALL_SKEW_THRESHOLD
        || mono_elapsed >= MONO_STALL_THRESHOLD
}

// Keep watching xray and the helper while Wi-Fi/DHCP recovers, even if
// there is no usable default route for several minutes after wake.
#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
struct MacUplink {
    original: Option<(String, String)>,
    candidate: Option<(String, String)>,
    waking: bool,
}

#[cfg(any(target_os = "macos", test))]
impl MacUplink {
    fn new(original: Option<(String, String)>) -> Self {
        Self { original, ..Default::default() }
    }

    fn needs_reconnect(&mut self, iface: &str, route: Option<(String, String)>, woke: bool) -> bool {
        self.waking |= woke;
        let Some(route) = route else {
            self.candidate = None;
            return false;
        };
        if self.original.is_none() && route.0 == iface {
            self.original = Some(route.clone());
        }
        if !self.waking && self.original.as_ref() == Some(&route) {
            self.candidate = None;
            return false;
        }
        // Wait for the same physical route twice, including after wake.
        let stable = !woke && self.candidate.as_ref() == Some(&route);
        self.candidate = Some(route);
        stable
    }
}

/// Physical default `(interface, gateway)` on macOS from `netstat -rn -f inet`.
#[cfg(target_os = "macos")]
fn macos_uplink_route() -> Option<(String, String)> {
    let out = Command::new("/usr/sbin/netstat").args(["-rn", "-f", "inet"]).output().ok()?;
    parse_macos_default_route(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_default_route(text: &str) -> Option<(String, String)> {
    text.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>())
        .filter(|c| c.len() >= 4 && c[0] == "default")
        .find(|c| !["utun", "bridge", "ipsec", "ppp", "gif", "stf"].iter().any(|p| c[3].starts_with(p)))
        .map(|c| (c[3].to_string(), c[1].to_string()))
}

/// Default-route devices from the main table, best (lowest metric) first.
#[cfg(target_os = "linux")]
fn linux_default_devs() -> Result<Vec<String>> {
    let out = Command::new("ip").args(["-j", "-4", "route", "show", "default"]).output().context("ip route")?;
    let routes: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).context("ip -j route")?;
    let mut routes: Vec<(u64, String)> = routes
        .iter()
        .filter_map(|r| Some((r["metric"].as_u64().unwrap_or(0), r["dev"].as_str()?.to_string())))
        .collect();
    routes.sort();
    Ok(routes.into_iter().map(|(_, d)| d).collect())
}

#[cfg(target_os = "linux")]
fn is_tunnel_dev(dev: &str) -> bool {
    ["duoray", "tun", "tap", "wg", "utun", "tailscale", "ppp", "zt", "nekoray", "throne", "sing"]
        .iter()
        .any(|p| dev.starts_with(p))
}

pub fn physical_interface() -> Result<String> {
    #[cfg(target_os = "linux")]
    {
        let devs = linux_default_devs()?;
        return match devs.first() {
            None => bail!("нет подключения к сети (не найден маршрут по умолчанию)"),
            Some(d) if is_tunnel_dev(d) => bail!("активен другой VPN ({d}). Выключите его и попробуйте снова"),
            Some(d) => Ok(d.clone()),
        };
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("/usr/sbin/netstat").args(["-rn", "-f", "inet"]).output()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut first = None;
        for cols in text.lines().map(|l| l.split_whitespace().collect::<Vec<_>>()) {
            if cols.len() >= 4 && cols[0] == "default" {
                let iface = cols[3];
                if iface.starts_with("utun") {
                    first.get_or_insert("tunnel");
                    continue;
                }
                if !iface.starts_with("bridge") && !iface.starts_with("ipsec") && !iface.starts_with("ppp") {
                    if first == Some("tunnel") {
                        bail!("активен другой VPN (Happ, Throne, …). Выключите его и попробуйте снова");
                    }
                    return Ok(iface.to_string());
                }
            }
        }
        bail!("нет подключения к сети (не найден маршрут по умолчанию)")
    }
    #[cfg(windows)]
    return windows_uplink().context("нет подключения к сети");
    #[allow(unreachable_code)]
    {
        bail!("подключение на этой ОС пока не поддерживается")
    }
}

/// What to say when xray is not where the package put it. On Windows the
/// installer puts duoray-xray.exe next to DUORAY, so a missing one was most
/// likely taken by an antivirus (reports showed the Homebrew hint there).
#[cfg(windows)]
const XRAY_MISSING: &str = n("duoray-xray.exe не найден рядом с DUORAY: скорее всего, его удалил антивирус. Переустановите DUORAY и добавьте его папку в исключения антивируса");
#[cfg(target_os = "macos")]
const XRAY_MISSING: &str = n("xray не найден: переустановите DUORAY или установите xray (brew install xray)");
#[cfg(not(any(windows, target_os = "macos")))]
const XRAY_MISSING: &str = n("xray не найден: переустановите DUORAY или положите xray рядом с ним");

/// Our xray on Windows: a name of its own, as other VPN apps (Happ) end every
/// "xray.exe" they find, ours included (reports: exit code 1, nothing in its
/// log). A bare xray.exe beside us is an older install or a dev build.
const WINDOWS_XRAY: &str = "duoray-xray.exe";

pub fn find_xray() -> Result<(PathBuf, Option<PathBuf>)> {
    let exe_dir = std::env::current_exe()?.parent().map(Path::to_path_buf);
    let name = if cfg!(windows) { "xray.exe" } else { "xray" };
    let mut candidates: Vec<PathBuf> = vec![];
    if let Some(d) = &exe_dir {
        if cfg!(windows) {
            candidates.push(d.join(WINDOWS_XRAY));
        }
        candidates.push(d.join(name));
    }
    // Linux packages put xray (with network capabilities) here.
    candidates.push(PathBuf::from("/usr/lib/duoray/xray"));
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path).map(|p| p.join(name)));
    }
    candidates.extend(["/opt/homebrew/bin/xray", "/usr/local/bin/xray"].map(PathBuf::from));
    // Started from a desktop launcher, PATH may lack the user's own bin dir
    // (where the official install script and manual installs put xray).
    #[cfg(target_os = "linux")]
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        candidates.push(home.join(".local/bin/xray"));
    }
    let bin = candidates
        .into_iter()
        .find(|p| p.is_file())
        .context(tr(XRAY_MISSING))?;

    // geoip.dat/geosite.dat: next to xray, next to us, or the Homebrew share dir.
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut dirs = vec![
        bin.parent().map(Path::to_path_buf),
        exe_dir,
        Some(PathBuf::from("/opt/homebrew/share/xray")),
        Some(PathBuf::from("/usr/local/share/xray")),
    ];
    // Distribution packages and the official install script (system or --user).
    #[cfg(target_os = "linux")]
    {
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
        dirs.push(data_home.map(|d| d.join("xray")));
        dirs.extend(["/usr/share/xray", "/usr/share/v2ray", "/usr/local/share/v2ray"].map(|d| Some(PathBuf::from(d))));
    }
    let assets = dirs.into_iter().flatten().find(|d| d.join("geoip.dat").is_file());
    Ok((bin, assets))
}

fn spawn_xray(config: &Path, log: &Path, assets: Option<&Path>) -> Result<Child> {
    let (bin, _) = find_xray()?;
    let log_file = std::fs::File::create(log)?;
    let mut cmd = Command::new(bin);
    hidden(&mut cmd);
    cmd.args(["run", "-c"])
        .arg(config)
        .stdin(Stdio::null())
        .stdout(log_file.try_clone()?)
        .stderr(log_file);
    if let Some(a) = assets {
        cmd.env("XRAY_LOCATION_ASSET", a);
    }
    #[cfg(target_os = "linux")]
    return linux_spawn::spawn_tied(cmd).context("запуск xray");
    #[allow(unreachable_code)]
    cmd.spawn().context("запуск xray")
}

/// xray must not outlive the GUI, even when the GUI is killed outright:
/// the kernel signals it when its parent goes away (PR_SET_PDEATHSIG).
#[cfg(target_os = "linux")]
mod linux_spawn {
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command};
    use std::sync::mpsc::{Sender, channel};
    use std::sync::{Mutex, OnceLock};

    type Job = (Command, Sender<std::io::Result<Child>>);

    /// The death signal follows the parent *thread*, and connections are made
    /// from short-lived threads, so children are forked from this one, which
    /// lives as long as the process.
    fn spawner() -> &'static Mutex<Sender<Job>> {
        static SPAWNER: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
        SPAWNER.get_or_init(|| {
            let (tx, rx) = channel::<Job>();
            std::thread::Builder::new()
                .name("child-spawner".into())
                .spawn(move || {
                    for (mut cmd, reply) in rx {
                        let _ = reply.send(cmd.spawn());
                    }
                })
                .expect("spawner thread");
            Mutex::new(tx)
        })
    }

    pub fn spawn_tied(mut cmd: Command) -> std::io::Result<Child> {
        let parent = std::process::id();
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            cmd.pre_exec(move || {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                // The GUI died before prctl took effect.
                if libc::getppid() as u32 != parent {
                    libc::_exit(1);
                }
                Ok(())
            });
        }
        let (tx, rx) = channel();
        spawner().lock().unwrap().send((cmd, tx)).map_err(|_| std::io::Error::other("spawner gone"))?;
        rx.recv().map_err(|_| std::io::Error::other("spawner gone"))?
    }
}

/// Other VPN clients and xray processes running now, by process name, for
/// reports: one of them may stop our xray (seen on Windows: exit code 1,
/// nothing in its log). Ours run from DUORAY's own folder and are skipped.
pub fn other_vpn_processes() -> Vec<String> {
    const NAMES: &[&str] = &[
        "happ", "v2rayn", "v2ray", "xray", "nekoray", "nekobox", "throne", "hiddify", "sing-box", "clash", "mihomo",
        "outline", "amnezia", "wireguard", "openvpn", "karing", "invisible",
    ];
    let ours = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
    let mut found: Vec<String> = processes()
        .into_iter()
        .filter(|(path, _)| ours.as_ref().is_none_or(|dir| !Path::new(path).starts_with(dir)))
        .map(|(_, name)| name)
        .filter(|name| {
            let n = name.to_lowercase();
            !n.starts_with("duoray") && NAMES.iter().any(|k| n.contains(k))
        })
        .collect();
    // "Throne" and "throne" (two processes of one app) once.
    found.sort_by_key(|n| n.to_lowercase());
    found.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    found
}

/// (executable path or name, process name) of running processes.
fn processes() -> Vec<(String, String)> {
    #[cfg(windows)]
    {
        // tasklist gives names only. Our own xray is left out by its name;
        // another app's xray.exe is worth seeing, unless ours is called that.
        let ours = find_xray().ok().and_then(|(bin, _)| bin.file_name().map(|n| n.to_string_lossy().into_owned()));
        let Ok(out) = hidden(Command::new("tasklist").args(["/FO", "CSV", "/NH"])).output() else { return vec![] };
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.split(',').next().map(|n| n.trim_matches('"').to_string()))
            .filter(|n| !n.is_empty() && !ours.as_deref().is_some_and(|o| n.eq_ignore_ascii_case(o)))
            .map(|n| (n.clone(), n))
            .collect()
    }
    #[cfg(unix)]
    {
        // Our own xray (the tunnel's, pings', speed tests') is called just
        // "xray" here: processes we started are left out by their parent.
        let ours = std::process::id().to_string();
        let Ok(out) = Command::new("/bin/ps").args(["-axo", "ppid=,comm="]).output() else { return vec![] };
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.trim().split_once(char::is_whitespace))
            .filter(|(ppid, _)| *ppid != ours)
            .map(|(_, comm)| comm.trim().to_string())
            .filter(|l| !l.is_empty())
            .map(|path| {
                let name = Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone());
                (path, name)
            })
            .collect()
    }
    #[cfg(not(any(windows, unix)))]
    vec![]
}

pub fn wait_listening(addr: SocketAddr, child: &mut Child, timeout: Duration, cancel: Option<&AtomicBool>) -> Result<()> {
    let start = Instant::now();
    let deadline = start + timeout;
    let mut probe = Duration::from_millis(50);
    let mut last = None;
    while Instant::now() < deadline {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            bail!("cancelled");
        }
        if let Some(status) = child.try_wait()? {
            let others = other_vpn_processes();
            if others.is_empty() {
                bail!("xray завершился при старте ({status})");
            }
            bail!("xray завершился при старте ({status}); другие VPN: {}", others.join(", "));
        }
        // Short probes first: Windows does not refuse a connection to a closed
        // loopback port, it retries the SYN, so a 500 ms probe made every
        // connect wait ~0.6 s for an xray that was ready in tens of ms. After
        // two seconds longer ones: where an antivirus holds loopback
        // connections a while, a 50 ms probe never gets through.
        match TcpStream::connect_timeout(&addr, probe) {
            Ok(_) => return Ok(()),
            Err(e) => last = Some(e),
        }
        if start.elapsed() > Duration::from_secs(2) {
            probe = (probe * 2).min(Duration::from_secs(1));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // Tells apart "xray never listened" from "something blocks loopback
    // connections" (antivirus, firewall filters) in reports, with the errors
    // themselves: a failed bind is not always a taken port.
    let probe_error = last.map(|e| io_error(&e)).unwrap_or_default();
    match std::net::TcpListener::bind(addr) {
        Ok(_) => bail!("xray не открыл порт за {}с (порт свободен; {probe_error})", timeout.as_secs()),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => bail!(
            "xray не открыл порт за {}с (порт занят, но подключение к нему не проходит: {probe_error})",
            timeout.as_secs()
        ),
        Err(e) => bail!("xray не открыл порт за {}с (bind: {}; {probe_error})", timeout.as_secs(), io_error(&e)),
    }
}

/// An I/O error with its OS code, which the localized text hides.
fn io_error(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(code) => format!("{:?} os error {code}", e.kind()),
        None => format!("{:?}", e.kind()),
    }
}

/// An xray left over from a crashed session would keep the port and the old config.
pub fn kill_stale_xray(run_dir: &Path) {
    let pidfile = run_dir.join("xray.pid");
    let Some(pid) = std::fs::read_to_string(&pidfile).ok().and_then(|p| p.trim().parse::<u32>().ok()) else {
        return;
    };
    #[cfg(unix)]
    {
        let comm = Command::new("/bin/ps").args(["-o", "comm=", "-p", &pid.to_string()]).output();
        if let Ok(out) = comm
            && String::from_utf8_lossy(&out.stdout).trim().ends_with("xray")
        {
            let _ = Command::new("/bin/kill").arg(pid.to_string()).status();
        }
    }
    #[cfg(windows)]
    {
        let filter = format!("PID eq {pid}");
        let list = hidden(Command::new("tasklist").args(["/FI", &filter, "/FO", "CSV", "/NH"])).output();
        if let Ok(out) = list
            && String::from_utf8_lossy(&out.stdout).to_lowercase().contains("xray.exe")
        {
            let _ = hidden(Command::new("taskkill").args(["/PID", &pid.to_string(), "/F"])).status();
        }
    }
    let _ = std::fs::remove_file(pidfile);
}

pub fn log_tail(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(3)..].join(" | ");
    if tail.is_empty() { String::new() } else { format!("Лог xray: {tail}") }
}
