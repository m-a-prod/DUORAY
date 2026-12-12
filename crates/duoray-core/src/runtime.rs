//! Turns a subscription entry into the config xray actually runs.
//!
//! The subscription author's config is kept intact (routing, DNS, balancers,
//! observatory, bridges). Only these things change:
//! 1. `inbounds` become one password-protected SOCKS inbound on loopback,
//!    tagged `socks` like the panel's own, so its routing rules still apply;
//! 2. every outbound that dials the network is bound to the physical
//!    interface, otherwise `direct` traffic would loop back into the TUN;
//! 3. server hostnames are resolved now, before the TUN exists (SNI/Host keep
//!    the name), and those IPs are routed around the TUN;
//! 4. the user's routing (see [`crate::routing`]) is merged into the panel's.
//!
//! In proxy mode [`Runtime::open_proxy`] then moves the inbound to a fixed
//! port without a password: system proxy settings carry no credentials.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, TcpListener, ToSocketAddrs, UdpSocket};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::cert_pin;
use crate::routing::{self, GeoData, RoutingSettings};
use crate::server::{Server, Source};
use crate::xray;

pub struct Runtime {
    pub config: Value,
    pub socks: SocketAddr,
    pub user: String,
    pub pass: String,
    pub bypass: Vec<IpAddr>,
    /// SOCKS inbound whose traffic always goes direct (per-app bypass).
    pub direct_socks: Option<SocketAddr>,
    /// Routing entries that were skipped (e.g. a missing geo database).
    pub warnings: Vec<String>,
}

impl Runtime {
    /// Proxy mode: the SOCKS inbound listens on `port` without a password
    /// (xray's SOCKS inbound also speaks HTTP, so one port serves both).
    /// Loopback only, like in TUN mode.
    pub fn open_proxy(&mut self, port: u16) {
        let inbound = &mut self.config["inbounds"][0];
        inbound["port"] = json!(port);
        inbound["settings"]["auth"] = json!("noauth");
        if let Some(settings) = inbound["settings"].as_object_mut() {
            settings.remove("accounts");
        }
        self.socks.set_port(port);
        self.user.clear();
        self.pass.clear();
    }
}

/// User routing to merge into the config.
pub struct Routing<'a> {
    pub settings: &'a RoutingSettings,
    pub geo: &'a GeoData,
}

const SERVICE_PROTOCOLS: &[&str] = &["freedom", "blackhole", "dns", "loopback"];

pub fn build(server: &Server, iface: &str, routing: Option<Routing>) -> Result<Runtime> {
    let mut rt = build_with(server, iface, routing, |host| {
        (host, 0)
            .to_socket_addrs()
            .with_context(|| format!("cannot resolve {host}"))?
            .map(|a| a.ip())
            .find(IpAddr::is_ipv4)
            .with_context(|| format!("{host} has no IPv4 address"))
    })?;
    replace_allow_insecure(&mut rt.config, cert_pin::leaf_sha256);
    Ok(rt)
}

type TlsTarget = (IpAddr, u16, String);

/// Swaps `tlsSettings.allowInsecure`, which xray refuses since 2026-06-01, for
/// a pin of the certificate the server presents now (see [`cert_pin`]). Runs
/// after names are resolved, so it dials the IP xray will. A server that
/// cannot be reached just loses the flag and xray verifies it as usual.
fn replace_allow_insecure(config: &mut Value, leaf_sha256: impl Fn(IpAddr, u16, &str) -> Result<String> + Sync) {
    let Some(outbounds) = config["outbounds"].as_array_mut() else { return };
    // (outbound index, the server to fetch the certificate from)
    let targets: Vec<(usize, Option<TlsTarget>)> = outbounds
        .iter()
        .enumerate()
        .filter(|(_, ob)| ob["streamSettings"]["tlsSettings"]["allowInsecure"] == json!(true))
        .map(|(i, ob)| {
            let tls = &ob["streamSettings"]["tlsSettings"];
            let pinned = tls["pinnedPeerCertSha256"].as_str().is_some_and(|v| !v.trim().is_empty());
            // Hysteria runs over QUIC: nothing answers TLS on TCP there.
            let quic = ob["protocol"] == "hysteria" || ob["streamSettings"]["network"] == "hysteria";
            let target = (!pinned && !quic)
                .then(|| endpoints_of(&ob["settings"]).into_iter().next())
                .flatten()
                .and_then(|ep| {
                    let ip: IpAddr = ep["address"].as_str()?.parse().ok()?;
                    let port = u16::try_from(ep["port"].as_u64()?).ok()?;
                    let sni = tls["serverName"].as_str().filter(|s| !s.is_empty()).map_or_else(|| ip.to_string(), String::from);
                    Some((ip, port, sni))
                });
            (i, target)
        })
        .collect();
    let hashes: Vec<(usize, Option<String>)> = std::thread::scope(|scope| {
        let jobs: Vec<_> = targets
            .iter()
            .map(|(i, t)| (*i, t.as_ref().map(|(ip, port, sni)| scope.spawn(|| leaf_sha256(*ip, *port, sni)))))
            .collect();
        jobs.into_iter().map(|(i, job)| (i, job.and_then(|j| j.join().ok()?.ok()))).collect()
    });
    for (i, hash) in hashes {
        let tls = &mut outbounds[i]["streamSettings"]["tlsSettings"];
        if let Some(tls) = tls.as_object_mut() {
            tls.remove("allowInsecure");
        }
        if let Some(hash) = hash {
            tls["pinnedPeerCertSha256"] = json!(hash);
        }
    }
}

pub fn build_with(
    server: &Server,
    iface: &str,
    routing: Option<Routing>,
    resolve: impl Fn(&str) -> Result<IpAddr> + Sync,
) -> Result<Runtime> {
    let mut config = match &server.source {
        Source::Json(v) => v.clone(),
        Source::Link(p) => xray::config_from_profile(p),
    };
    let mut warnings = match &routing {
        Some(r) => routing::apply(&mut config, r.settings, r.geo),
        None => vec![],
    };
    quiet_log(&mut config);
    sanitize_tun_dns(&mut config);

    let port = free_port()?;
    let socks = SocketAddr::from(([127, 0, 0, 1], port));
    let user = random_token(16);
    let pass = random_token(32);

    // Keep the panel's sniffing settings if it had a socks inbound.
    let sniffing = config["inbounds"]
        .as_array()
        .and_then(|a| a.iter().find(|i| i["protocol"] == "socks"))
        .and_then(|i| i.get("sniffing").cloned())
        .unwrap_or_else(|| json!({ "enabled": true, "destOverride": ["http", "tls", "quic"], "routeOnly": false }));
    config["inbounds"] = json!([{
        "tag": "socks",
        "listen": "127.0.0.1",
        "port": port,
        "protocol": "socks",
        "settings": {
            "auth": "password",
            "accounts": [{ "user": user, "pass": pass }],
            "udp": true,
            "ip": "127.0.0.1"
        },
        "sniffing": sniffing
    }]);
    let mut direct_socks = None;
    if routing.as_ref().is_some_and(|r| r.settings.apps.active()) {
        let port = free_port()?;
        let mut inbound = config["inbounds"][0].clone();
        inbound["tag"] = json!(routing::DIRECT_INBOUND);
        inbound["port"] = json!(port);
        config["inbounds"].as_array_mut().unwrap().push(inbound);
        direct_socks = Some(SocketAddr::from(([127, 0, 0, 1], port)));
    }

    let mut bypass = vec![];
    // Pre-resolve DoH/DoT/DoQ hostnames from `dns.servers` not yet in `dns.hosts`,
    // so xray never calls the OS resolver (which points at the TUN) to bootstrap DNS.
    let dns_hosts = missing_dns_hosts(&config);
    let Some(outbounds) = config["outbounds"].as_array_mut() else {
        bail!("config has no outbounds");
    };
    // All server names at once: a balancer can list dozens, one by one that
    // took seconds before xray could even start.
    let mut names: Vec<String> = outbounds
        .iter()
        .filter(|ob| !SERVICE_PROTOCOLS.contains(&ob["protocol"].as_str().unwrap_or_default()) && ob["protocol"] != "blackhole")
        .flat_map(|ob| outbound_hosts(ob, iface))
        .chain(dns_hosts.iter().cloned())
        .filter(|a| a.parse::<IpAddr>().is_err())
        .collect();
    names.sort();
    names.dedup();
    let results: Vec<(String, Result<IpAddr>)> = std::thread::scope(|scope| {
        let jobs: Vec<_> = names.iter().map(|n| (n, scope.spawn(|| resolve(n)))).collect();
        jobs.into_iter()
            .map(|(n, job)| (n.clone(), job.join().unwrap_or_else(|_| Err(anyhow::anyhow!("resolving {n} panicked")))))
            .collect()
    });
    let mut resolved: HashMap<String, IpAddr> = HashMap::new();
    let mut failed: HashMap<String, anyhow::Error> = HashMap::new();
    for (name, result) in results {
        match result {
            Ok(ip) => drop(resolved.insert(name, ip)),
            Err(e) => drop(failed.insert(name, e)),
        }
    }
    insert_resolved_dns_hosts(&mut config, &dns_hosts, &resolved);
    if !failed.is_empty() {
        drop_unresolved_nodes(&mut config, iface, &failed, &mut warnings);
    }
    let Some(outbounds) = config["outbounds"].as_array_mut() else {
        bail!("config has no outbounds");
    };
    // A name still unresolved is not a spare balancer node: connecting fails.
    let mut resolve = |host: &str| match resolved.get(host) {
        Some(ip) => Ok(*ip),
        None => Err(failed.remove(host).unwrap_or_else(|| anyhow::anyhow!("cannot resolve {host}"))),
    };
    for ob in outbounds.iter_mut() {
        let protocol = ob["protocol"].as_str().unwrap_or_default().to_string();
        if protocol == "blackhole" {
            continue;
        }
        if ob["proxySettings"].is_null() {
            bind_stream(&mut ob["streamSettings"], iface);
        }
        if let Some(dl) = download_path(ob, iface).and_then(|path| ob.pointer_mut(path)).filter(|d| d.is_object()) {
            bind_stream(dl, iface);
        }
        if SERVICE_PROTOCOLS.contains(&protocol.as_str()) {
            continue;
        }
        pin_endpoints(ob, iface, &mut resolve, &mut bypass)?;
    }
    bypass.sort();
    bypass.dedup();

    Ok(Runtime { config, socks, user, pass, bypass, direct_socks, warnings })
}

/// Removes balancer nodes whose server name did not resolve (a dead domain
/// among dozens took the whole connection down), as long as each balancer
/// keeps a node. Other outbounds are left: their failure is reported.
fn drop_unresolved_nodes(config: &mut Value, iface: &str, failed: &HashMap<String, anyhow::Error>, warnings: &mut Vec<String>) {
    let selectors: Vec<Vec<String>> = config["routing"]["balancers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|b| b["selector"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect())
        .collect();
    let Some(outbounds) = config["outbounds"].as_array() else { return };
    let tag = |o: &Value| o["tag"].as_str().unwrap_or_default().to_string();
    let in_balancer = |t: &str, sel: &[String]| sel.iter().any(|s| t.starts_with(s.as_str()));
    let failed_hosts = |o: &Value| {
        let hosts = if iface.is_empty() {
            endpoint_hosts(o)
        } else {
            outbound_hosts(o, iface)
        };
        hosts.into_iter().filter(|host| failed.contains_key(host))
    };
    let mut drop_tags: Vec<String> = outbounds
        .iter()
        .filter(|o| failed_hosts(o).next().is_some() && selectors.iter().any(|sel| in_balancer(&tag(o), sel)))
        .map(tag)
        .collect();
    // Keep a balancer whole rather than empty it: its error is the real one.
    for sel in &selectors {
        let members: Vec<String> = outbounds.iter().map(tag).filter(|t| in_balancer(t, sel)).collect();
        if !members.is_empty() && members.iter().all(|m| drop_tags.contains(m)) {
            drop_tags.retain(|t| !members.contains(t));
        }
    }
    if drop_tags.is_empty() {
        return;
    }
    let mut hosts: Vec<String> = outbounds
        .iter()
        .filter(|o| drop_tags.contains(&tag(o)))
        .flat_map(failed_hosts)
        .collect();
    hosts.sort();
    hosts.dedup();
    warnings.push(crate::core_trf!("Пропущено узлов балансера: {p0} — не найден адрес {p1}", p0 = drop_tags.len(), p1 = hosts.join(", ")));
    if let Some(o) = config["outbounds"].as_array_mut() {
        o.retain(|o| !drop_tags.contains(&tag(o)));
    }
}

/// No access log and nothing chattier than warnings: panels often turn them
/// on, and a line per connection buried xray's own error (why it stopped)
/// under thousands of "accepted" lines in the log tail of reports.
fn quiet_log(config: &mut Value) {
    if !config["log"].is_object() {
        config["log"] = json!({});
    }
    config["log"]["access"] = json!("none");
    let level = config["log"]["loglevel"].as_str().unwrap_or("warning");
    if matches!(level, "debug" | "info") {
        config["log"]["loglevel"] = json!("warning");
    }
}

/// Fallback DNS servers used when a config has none (e.g. share links) or
/// only local/loopback entries. Pure IP DoH requires no OS DNS lookup and goes
/// through xray's own routing instead of the TUN's OS resolver.
const FALLBACK_DNS_SERVERS: &[&str] = &["https://1.1.1.1/dns-query", "https://9.9.9.9/dns-query"];

/// Prevents xray's internal DNS from ever calling back into the OS resolver
/// or raw OS sockets (which point into the TUN and cause a CPU-burning loop
/// when the proxy is unreachable or `domainStrategy` is `IPIfNonMatch`):
/// - rewrites `+local` schemes (`https+local://`, `tcp+local://`, `quic+local://`)
///   to their routed counterparts so they obey `sockopt.interface` and routing;
/// - drops `localhost` and any loopback IP (`127.0.0.0/8`, `::1`) entries;
/// - installs [`FALLBACK_DNS_SERVERS`] whenever `dns.servers` is absent or empty.
fn sanitize_tun_dns(config: &mut Value) {
    if !config["dns"].is_object() {
        config["dns"] = json!({});
    }
    if let Some(servers) = config["dns"]["servers"].as_array_mut() {
        for entry in servers.iter_mut() {
            rewrite_plus_local(entry);
        }
        servers.retain(|s| !is_loopback_dns(s));
        if servers.is_empty() {
            *servers = FALLBACK_DNS_SERVERS.iter().map(|s| json!(s)).collect();
        }
    } else {
        config["dns"]["servers"] = json!(FALLBACK_DNS_SERVERS);
    }
}

fn rewrite_plus_local(entry: &mut Value) {
    let rewrite = |s: &str| -> Option<String> {
        let lower = s.to_ascii_lowercase();
        for (from, to) in [
            ("https+local://", "https://"),
            ("tcp+local://", "tcp://"),
            ("quic+local://", "quic://"),
        ] {
            if lower.starts_with(from) {
                return Some(format!("{to}{}", &s[from.len()..]));
            }
        }
        None
    };
    if let Some(s) = entry.as_str().and_then(rewrite) {
        *entry = json!(s);
    } else if let Some(s) = entry.get("address").and_then(Value::as_str).and_then(rewrite) {
        entry["address"] = json!(s);
    }
}

fn dns_entry_host(v: &Value) -> Option<&str> {
    let raw = v.as_str().or_else(|| v.get("address").and_then(Value::as_str))?.trim();
    if raw.is_empty() {
        return None;
    }
    let without_scheme = raw.split_once("://").map_or(raw, |(_, rest)| rest);
    let authority = without_scheme.split('/').next().unwrap_or(without_scheme);
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else if authority.matches(':').count() == 1 {
        authority.split(':').next().unwrap_or(authority)
    } else {
        authority
    };
    (!host.is_empty()).then_some(host)
}

fn is_loopback_dns(v: &Value) -> bool {
    let Some(host) = dns_entry_host(v) else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Hostnames used by `dns.servers` (e.g. `https://dns.google/dns-query`) that
/// are not IP literals and do not yet have a static entry in `dns.hosts`.
fn missing_dns_hosts(config: &Value) -> Vec<String> {
    let existing: Vec<String> = config["dns"]["hosts"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, _)| k.to_ascii_lowercase())
        .collect();
    let mut hosts: Vec<String> = config["dns"]["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(dns_entry_host)
        .filter(|h| {
            !h.eq_ignore_ascii_case("localhost")
                && !h.eq_ignore_ascii_case("fakedns")
                && h.parse::<IpAddr>().is_err()
                && !existing.iter().any(|e| e == &h.to_ascii_lowercase())
        })
        .map(String::from)
        .collect();
    hosts.sort();
    hosts.dedup();
    hosts
}

fn insert_resolved_dns_hosts(config: &mut Value, dns_hosts: &[String], resolved: &HashMap<String, IpAddr>) {
    if dns_hosts.is_empty() {
        return;
    }
    if !config["dns"].is_object() {
        config["dns"] = json!({});
    }
    if !config["dns"]["hosts"].is_object() {
        config["dns"]["hosts"] = json!({});
    }
    let Some(map) = config["dns"]["hosts"].as_object_mut() else { return };
    for host in dns_hosts {
        if let Some(ip) = resolved.get(host) {
            map.insert(host.clone(), json!([ip.to_string()]));
        }
    }
}

/// Extracts `(host, port)` from a `host:port` or `[ipv6]:port` endpoint string.
fn split_endpoint(ep: &str) -> Option<(&str, &str)> {
    let ep = ep.trim();
    if let Some(rest) = ep.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = after.strip_prefix(':')?;
        Some((host, port))
    } else {
        let (host, port) = ep.rsplit_once(':')?;
        (!host.contains(':')).then_some((host, port))
    }
}

fn bind_stream(stream: &mut Value, iface: &str) {
    // An empty dialerProxy still dials the network directly.
    let proxy = &stream["sockopt"]["dialerProxy"];
    if !proxy.is_null() && (iface.is_empty() || proxy != "") {
        return;
    }
    if !stream.is_object() {
        *stream = json!({});
    }
    if !stream["sockopt"].is_object() {
        stream["sockopt"] = json!({});
    }
    stream["sockopt"]["interface"] = json!(iface);
}

// XHTTP chooses host, then serverName, then the original destination.
// Keep that fallback when the download address is pinned to an IP below.
fn preserve_download_name(dl: &mut Value, name: &str, iface: &str) {
    let security = dl["security"].as_str().unwrap_or_default();
    if !iface.is_empty() && security.eq_ignore_ascii_case("tls") && dl["tlsSettings"].is_null() {
        dl["tlsSettings"] = json!({"serverName": name});
    } else if !iface.is_empty() && !security.eq_ignore_ascii_case("tls") && !security.eq_ignore_ascii_case("reality") {
        for key in ["xhttpSettings", "splithttpSettings"] {
            if dl[key].is_object() && dl[key]["host"].as_str().unwrap_or_default().is_empty() {
                dl[key]["host"] = json!(name);
            }
        }
    }
    for key in ["tlsSettings", "realitySettings"] {
        if dl[key].is_object() && dl[key]["serverName"].as_str().unwrap_or_default().is_empty() {
            dl[key]["serverName"] = json!(name);
        }
    }
}

/// Xray prefers xhttpSettings over its legacy alias. When present, extra
/// replaces the transport options, including the separate download stream.
fn download_path(ob: &Value, iface: &str) -> Option<&'static str> {
    let stream = &ob["streamSettings"];
    // The mobile client passes no uplink and handles its own VPN exclusion.
    if iface.is_empty() {
        return Some("/streamSettings/xhttpSettings/extra/downloadSettings");
    }
    let network = stream["method"].as_str().or_else(|| stream["network"].as_str())?;
    if !network.eq_ignore_ascii_case("xhttp") && !network.eq_ignore_ascii_case("splithttp") {
        return None;
    }
    let path = if stream["xhttpSettings"].is_object() {
        if stream["xhttpSettings"].get("extra").is_some() {
            "/streamSettings/xhttpSettings/extra/downloadSettings"
        } else {
            "/streamSettings/xhttpSettings/downloadSettings"
        }
    } else if stream["splithttpSettings"].get("extra").is_some() {
        "/streamSettings/splithttpSettings/extra/downloadSettings"
    } else {
        "/streamSettings/splithttpSettings/downloadSettings"
    };
    // A chained stream already goes through its dialer. Leave its DNS and
    // routing to the peer instead of adding a route outside the tunnel.
    let dl = ob.pointer(path)?;
    let sockopt = if stream["sockopt"]["penetrate"] == true { &stream["sockopt"] } else { &dl["sockopt"] };
    sockopt["dialerProxy"].as_str().unwrap_or_default().is_empty().then_some(path)
}

fn endpoint_hosts(ob: &Value) -> Vec<String> {
    endpoints_of(&ob["settings"])
        .into_iter()
        .filter_map(|ep| ep["address"].as_str())
        .map(String::from)
        .collect()
}

/// All hostnames/IPs an outbound may dial directly.
fn outbound_hosts(ob: &Value, iface: &str) -> Vec<String> {
    let mut hosts = endpoint_hosts(ob);
    if let Some(peers) = ob["settings"]["peers"].as_array() {
        for peer in peers {
            if let Some((host, _)) = peer["endpoint"].as_str().and_then(split_endpoint) {
                hosts.push(host.to_string());
            }
        }
    }
    if let Some(addr) = download_path(ob, iface)
        .and_then(|path| ob.pointer(path))
        .and_then(|dl| dl["address"].as_str())
        .filter(|a| !a.is_empty())
    {
        hosts.push(addr.to_string());
    }
    hosts
}

/// An outbound's servers: vnext (vless/vmess), servers (trojan/ss/socks), or
/// the flat form (hysteria, newer xray).
fn endpoints_of(settings: &Value) -> Vec<&Value> {
    match ["vnext", "servers"].into_iter().find(|k| settings[*k].is_array()) {
        Some(k) => settings[k].as_array().into_iter().flatten().collect(),
        None if settings.get("address").is_some() => vec![settings],
        None => vec![],
    }
}

/// Replaces hostnames in an outbound's server list with IPs, keeping the name
/// for TLS SNI and HTTP Host.
fn pin_endpoints(
    ob: &mut Value,
    iface: &str,
    resolve: &mut impl FnMut(&str) -> Result<IpAddr>,
    bypass: &mut Vec<IpAddr>,
) -> Result<()> {
    let mut first_name = None;
    let settings = &mut ob["settings"];
    let list = ["vnext", "servers"].into_iter().find(|k| settings[*k].is_array());
    let endpoints: Vec<&mut Value> = match list {
        Some(k) => settings[k].as_array_mut().into_iter().flatten().collect(),
        None if settings.get("address").is_some() => vec![settings],
        None => vec![],
    };
    for ep in endpoints {
        let Some(addr) = ep["address"].as_str().map(str::to_string) else { continue };
        let ip = match addr.parse::<IpAddr>() {
            Ok(ip) => ip,
            Err(_) => {
                let ip = resolve(&addr)?;
                ep["address"] = json!(ip.to_string());
                first_name.get_or_insert(addr);
                ip
            }
        };
        bypass.push(ip);
    }

    // WireGuard outbounds put their server in `settings.peers[].endpoint`.
    if let Some(peers) = settings.get_mut("peers").and_then(Value::as_array_mut) {
        for peer in peers {
            let Some(ep_str) = peer["endpoint"].as_str().map(str::to_string) else { continue };
            let Some((host, port)) = split_endpoint(&ep_str) else { continue };
            let ip = match host.parse::<IpAddr>() {
                Ok(ip) => ip,
                Err(_) => {
                    let ip = resolve(host)?;
                    let formatted = match ip {
                        IpAddr::V4(v4) => format!("{v4}:{port}"),
                        IpAddr::V6(v6) => format!("[{v6}]:{port}"),
                    };
                    peer["endpoint"] = json!(formatted);
                    ip
                }
            };
            bypass.push(ip);
        }
    }

    // xhttp split download can target a separate server address.
    if let Some(dl) = download_path(ob, iface).and_then(|path| ob.pointer_mut(path))
        && let Some(addr) = dl["address"].as_str().filter(|a| !a.is_empty()).map(str::to_string)
    {
        let ip = match addr.parse::<IpAddr>() {
            Ok(ip) => ip,
            Err(_) => {
                let ip = resolve(&addr)?;
                dl["address"] = json!(ip.to_string());
                preserve_download_name(dl, &addr, iface);
                ip
            }
        };
        bypass.push(ip);
    }

    if let Some(name) = first_name {
        let ss = &mut ob["streamSettings"];
        for key in ["tlsSettings", "realitySettings"] {
            if ss[key].is_object() && ss[key]["serverName"].as_str().unwrap_or_default().is_empty() {
                ss[key]["serverName"] = json!(name);
            }
        }
        for key in ["xhttpSettings", "splithttpSettings", "wsSettings", "httpupgradeSettings"] {
            if ss[key].is_object() && ss[key]["host"].as_str().unwrap_or_default().is_empty() {
                ss[key]["host"] = json!(name);
            }
        }
    }
    Ok(())
}

fn random_token(len: usize) -> String {
    std::iter::repeat_with(fastrand::alphanumeric).take(len).collect()
}

/// A loopback port free for both TCP and UDP: the SOCKS inbound listens on
/// both. Windows reserves port ranges (Hyper-V, WinNAT) per protocol, so a
/// port the system hands out for TCP can still be forbidden for UDP.
pub fn free_port() -> Result<u16> {
    for _ in 0..50 {
        let tcp = TcpListener::bind("127.0.0.1:0")?;
        let port = tcp.local_addr()?.port();
        if UdpSocket::bind(("127.0.0.1", port)).is_ok() {
            return Ok(port);
        }
    }
    bail!(crate::i18n::tr("нет свободного локального порта"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_port_is_free_for_tcp_and_udp() {
        let port = free_port().unwrap();
        let _tcp = TcpListener::bind(("127.0.0.1", port)).unwrap();
        let _udp = UdpSocket::bind(("127.0.0.1", port)).unwrap();
    }

    fn server(cfg: Value) -> Server {
        Server::from_xray_config(cfg).unwrap()
    }

    #[test]
    fn rewrites_json_config() {
        let s = server(json!({
            "remarks": "X",
            "inbounds": [{"tag": "socks", "port": 10808, "protocol": "socks",
                          "sniffing": {"enabled": true, "destOverride": ["http","tls"], "routeOnly": false}}],
            "outbounds": [
                {"tag": "proxy", "protocol": "vless",
                 "settings": {"vnext": [{"address": "se.example.com", "port": 443, "users": [{"id": "u"}]}]},
                 "streamSettings": {"network": "xhttp", "security": "tls", "tlsSettings": {}, "xhttpSettings": {"path": "/"}}},
                {"tag": "proxy-2", "protocol": "vless",
                 "settings": {"vnext": [{"address": "9.9.9.9", "port": 443}]},
                 "streamSettings": {"sockopt": {"dialerProxy": "proxy"}}},
                {"tag": "hy", "protocol": "hysteria", "settings": {"address": "8.8.4.4", "port": 8443}},
                {"tag": "direct", "protocol": "freedom"},
                {"tag": "block", "protocol": "blackhole"},
                {"tag": "dns-out", "protocol": "dns"}
            ],
            "routing": {"balancers": [{"tag": "b", "selector": ["proxy"]}]},
            "log": {"access": "", "loglevel": "debug"}
        }));
        let rt = build_with(&s, "en0", None, |h| {
            assert_eq!(h, "se.example.com");
            Ok("1.2.3.4".parse().unwrap())
        })
        .unwrap();
        let c = &rt.config;
        assert_eq!(c["log"], json!({"access": "none", "loglevel": "warning"}), "quiet log");
        let obs = c["outbounds"].as_array().unwrap();

        assert_eq!(c["inbounds"].as_array().unwrap().len(), 1);
        assert_eq!(c["inbounds"][0]["tag"], "socks");
        assert_eq!(c["inbounds"][0]["settings"]["accounts"][0]["user"], rt.user.as_str());
        assert_eq!(c["inbounds"][0]["sniffing"]["destOverride"], json!(["http", "tls"]));

        assert_eq!(obs[0]["settings"]["vnext"][0]["address"], "1.2.3.4");
        assert_eq!(obs[0]["streamSettings"]["tlsSettings"]["serverName"], "se.example.com");
        assert_eq!(obs[0]["streamSettings"]["xhttpSettings"]["host"], "se.example.com");
        assert_eq!(obs[0]["streamSettings"]["sockopt"]["interface"], "en0");
        assert!(obs[1]["streamSettings"]["sockopt"]["interface"].is_null(), "chained outbound not bound");
        assert_eq!(obs[3]["streamSettings"]["sockopt"]["interface"], "en0", "direct bound");
        assert!(obs[4]["streamSettings"].is_null(), "blackhole untouched");
        assert_eq!(obs[5]["streamSettings"]["sockopt"]["interface"], "en0", "dns bound");
        assert_eq!(c["routing"]["balancers"][0]["tag"], "b", "balancer kept");

        let ips: Vec<String> = rt.bypass.iter().map(|i| i.to_string()).collect();
        assert_eq!(ips, ["1.2.3.4", "8.8.4.4", "9.9.9.9"]);
        assert!(rt.socks.ip().is_loopback());
        assert_eq!(rt.pass.len(), 32);
    }

    #[test]
    fn allow_insecure_becomes_a_pinned_certificate() {
        let tls = |extra: Value| {
            let mut t = json!({"serverName": "a.example", "allowInsecure": true});
            t.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            t
        };
        let mut config = json!({"outbounds": [
            {"protocol": "trojan", "settings": {"servers": [{"address": "1.2.3.4", "port": 8443}]},
             "streamSettings": {"network": "ws", "security": "tls", "tlsSettings": tls(json!({}))}},
            {"protocol": "vless", "settings": {"vnext": [{"address": "5.6.7.8", "port": 443}]},
             "streamSettings": {"security": "tls", "tlsSettings": tls(json!({"pinnedPeerCertSha256": "ab"}))}},
            {"protocol": "hysteria", "settings": {"address": "9.9.9.9", "port": 443},
             "streamSettings": {"network": "hysteria", "security": "tls", "tlsSettings": tls(json!({}))}},
            {"protocol": "vless", "settings": {"vnext": [{"address": "4.4.4.4", "port": 443}]},
             "streamSettings": {"security": "tls", "tlsSettings": tls(json!({}))}},
            {"protocol": "vless", "settings": {"vnext": [{"address": "8.8.8.8", "port": 443}]},
             "streamSettings": {"security": "tls", "tlsSettings": {"serverName": "b.example"}}}
        ]});
        replace_allow_insecure(&mut config, |ip, port, sni| match (ip.to_string().as_str(), port, sni) {
            ("1.2.3.4", 8443, "a.example") => Ok("11".repeat(32)),
            ("4.4.4.4", ..) => bail!("unreachable"),
            other => panic!("unexpected dial {other:?}"),
        });
        let tls_of = |i: usize| config["outbounds"][i]["streamSettings"]["tlsSettings"].clone();
        assert_eq!(tls_of(0), json!({"serverName": "a.example", "pinnedPeerCertSha256": "11".repeat(32)}));
        assert_eq!(tls_of(1), json!({"serverName": "a.example", "pinnedPeerCertSha256": "ab"}), "own pin kept");
        assert_eq!(tls_of(2), json!({"serverName": "a.example"}), "QUIC: flag dropped, nothing dialed");
        assert_eq!(tls_of(3), json!({"serverName": "a.example"}), "unreachable: flag dropped");
        assert_eq!(tls_of(4), json!({"serverName": "b.example"}), "no flag: untouched");
    }

    #[test]
    fn link_server_gets_full_config() {
        let p = crate::link::parse("vless://id@5.6.7.8:443?security=reality&pbk=K&sni=a.b&type=tcp#L").unwrap();
        let rt = build_with(&Server::from_link(p), "en0", None, |_| unreachable!()).unwrap();
        assert_eq!(rt.config["outbounds"][0]["protocol"], "vless");
        assert_eq!(rt.config["outbounds"][0]["streamSettings"]["realitySettings"]["publicKey"], "K");
        assert_eq!(rt.bypass, vec!["5.6.7.8".parse::<IpAddr>().unwrap()]);
    }

    #[test]
    fn unresolvable_balancer_nodes_are_skipped() {
        let node = |tag: &str, host: &str| json!({"tag": tag, "protocol": "vless",
            "settings": {"vnext": [{"address": host, "port": 443, "users": [{"id": "u"}]}]}});
        let cfg = |hosts: &[&str]| json!({
            "outbounds": hosts.iter().enumerate().map(|(i, h)| node(&format!("proxy-{i}"), h)).collect::<Vec<_>>(),
            "routing": {"balancers": [{"tag": "b", "selector": ["proxy"]}], "rules": [{"network": "tcp,udp", "balancerTag": "b"}]}
        });
        let resolve = |h: &str| if h.starts_with("dead") { bail!("cannot resolve {h}") } else { Ok("1.2.3.4".parse().unwrap()) };
        let rt = build_with(&server(cfg(&["ok.example", "dead.example", "ok2.example"])), "en0", None, resolve).unwrap();
        let tags: Vec<_> = rt.config["outbounds"].as_array().unwrap().iter().map(|o| o["tag"].clone()).collect();
        assert_eq!(tags, [json!("proxy-0"), json!("proxy-2")]);
        assert!(rt.warnings.iter().any(|w| w.contains("dead.example")));
        let mut split = cfg(&["ok.example", "ok2.example"]);
        split["outbounds"][1]["streamSettings"] = json!({
            "network": "xhttp", "xhttpSettings": {"downloadSettings": {"address": "dead.example"}}
        });
        let rt = build_with(&server(split), "en0", None, resolve).unwrap();
        assert_eq!(rt.config["outbounds"].as_array().unwrap().len(), 1);
        assert_eq!(rt.config["outbounds"][0]["tag"], "proxy-0");
        assert!(rt.warnings.iter().any(|w| w.contains("dead.example")));
        let err = build_with(&server(cfg(&["dead.example", "dead2.example"])), "en0", None, resolve).err().unwrap();
        assert!(format!("{err:#}").contains("cannot resolve"), "all nodes dead: the real error");
    }

    #[test]
    fn resolves_server_names_in_parallel() {
        let outbounds: Vec<Value> = (0..10)
            .map(|i| json!({"tag": format!("p{i}"), "protocol": "vless",
                            "settings": {"vnext": [{"address": format!("s{i}.example.com"), "port": 443, "users": [{"id": "u"}]}]}}))
            .collect();
        let s = server(json!({ "outbounds": outbounds }));
        let started = std::time::Instant::now();
        let rt = build_with(&s, "eth0", None, |h| {
            std::thread::sleep(std::time::Duration::from_millis(300));
            Ok(format!("10.0.0.{}", &h[1..h.find('.').unwrap()]).parse().unwrap())
        })
        .unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(1), "10 × 300 ms one by one would be 3 s");
        assert_eq!(rt.config["outbounds"][7]["settings"]["vnext"][0]["address"], "10.0.0.7");
        assert_eq!(rt.bypass.len(), 10);
    }

    #[test]
    fn proxy_mode_opens_the_inbound_on_its_port() {
        let s = server(json!({
            "outbounds": [{"tag": "proxy", "protocol": "vless",
                           "settings": {"vnext": [{"address": "1.2.3.4", "port": 443, "users": [{"id": "u"}]}]}}]
        }));
        let mut rt = build_with(&s, "eth0", None, |_| unreachable!()).unwrap();
        rt.open_proxy(10808);
        let inbound = &rt.config["inbounds"][0];
        assert_eq!(inbound["port"], 10808);
        assert_eq!(inbound["listen"], "127.0.0.1");
        assert_eq!(inbound["settings"]["auth"], "noauth");
        assert!(inbound["settings"].get("accounts").is_none());
        assert_eq!(rt.socks, "127.0.0.1:10808".parse().unwrap());
        assert!(rt.user.is_empty() && rt.pass.is_empty());
    }

    #[test]
    fn routing_binds_direct_and_adds_bypass_inbound() {
        let p = crate::link::parse("vless://id@5.6.7.8:443?security=reality&pbk=K&sni=a.b&type=tcp#L").unwrap();
        let settings = RoutingSettings {
            apps: crate::routing::AppRouting { mode: crate::routing::AppMode::Bypass, apps: vec!["curl".into()] },
            ..Default::default()
        };
        let geo = GeoData::load(None, None);
        let rt = build_with(&Server::from_link(p), "en0", Some(Routing { settings: &settings, geo: &geo }), |_| {
            unreachable!()
        })
        .unwrap();
        let c = &rt.config;
        let direct = c["outbounds"].as_array().unwrap().iter().find(|o| o["tag"] == routing::DIRECT_TAG).unwrap();
        assert_eq!(direct["streamSettings"]["sockopt"]["interface"], "en0");
        assert_eq!(c["inbounds"][1]["tag"], routing::DIRECT_INBOUND);
        assert_eq!(c["inbounds"][1]["settings"]["accounts"][0]["pass"], rt.pass.as_str());
        assert_eq!(rt.direct_socks.unwrap().port(), c["inbounds"][1]["port"].as_u64().unwrap() as u16);
        assert_eq!(rt.warnings, ["нет базы для geoip:private"], "no geo files in tests");
    }

    #[test]
    fn sanitizes_tun_dns_against_loops() {
        let with_dns = |servers: Value| {
            server(json!({
                "outbounds": [{"tag": "proxy", "protocol": "vless",
                               "settings": {"vnext": [{"address": "1.2.3.4", "port": 443, "users": [{"id": "u"}]}]}}],
                "dns": {"servers": servers}
            }))
        };
        let rt = build_with(
            &with_dns(json!([
                {"address": "https://dns.quad9.net/dns-query"},
                "https+local://1.1.1.1/dns-query",
                {"address": "tcp+local://8.8.8.8", "domains": ["domain:example.com"]},
                "localhost",
                "127.0.0.53",
                "udp://127.0.0.1:53",
                "tcp://[::1]:53",
                {"address": "localhost", "domains": ["domain:local"]}
            ])),
            "en0",
            None,
            |h| match h {
                "dns.quad9.net" => Ok("9.9.9.9".parse().unwrap()),
                other => bail!("unexpected resolve {other}"),
            },
        )
        .unwrap();
        assert_eq!(
            rt.config["dns"]["servers"],
            json!([
                {"address": "https://dns.quad9.net/dns-query"},
                "https://1.1.1.1/dns-query",
                {"address": "tcp://8.8.8.8", "domains": ["domain:example.com"]}
            ])
        );
        assert_eq!(rt.config["dns"]["hosts"]["dns.quad9.net"], json!(["9.9.9.9"]));

        let only_local = build_with(&with_dns(json!(["localhost", "127.0.0.1"])), "en0", None, |_| unreachable!()).unwrap();
        assert_eq!(only_local.config["dns"]["servers"], json!(FALLBACK_DNS_SERVERS));

        let link = crate::link::parse("vless://id@5.6.7.8:443?security=reality&pbk=K&sni=a.b&type=tcp#L").unwrap();
        let link_rt = build_with(&Server::from_link(link), "en0", None, |_| unreachable!()).unwrap();
        assert_eq!(link_rt.config["dns"]["servers"], json!(FALLBACK_DNS_SERVERS));
    }

    #[test]
    fn resolves_missing_dns_server_hostnames_without_touching_existing_hosts() {
        let s = server(json!({
            "outbounds": [{"tag": "proxy", "protocol": "vless",
                           "settings": {"vnext": [{"address": "1.2.3.4", "port": 443, "users": [{"id": "u"}]}]}}],
            "dns": {
                "hosts": {"dns.quad9.net": ["9.9.9.9", "149.112.112.112"]},
                "servers": [
                    "https://dns.quad9.net/dns-query",
                    "https://dns.google/dns-query",
                    "quic://unresolvable.invalid/dns-query",
                    "https://1.1.1.1/dns-query"
                ]
            }
        }));
        let rt = build_with(&s, "en0", None, |h| match h {
            "dns.google" => Ok("8.8.8.8".parse().unwrap()),
            "unresolvable.invalid" => bail!("nxdomain"),
            other => panic!("should not resolve {other}"),
        })
        .unwrap();
        assert_eq!(rt.config["dns"]["hosts"]["dns.quad9.net"], json!(["9.9.9.9", "149.112.112.112"]));
        assert_eq!(rt.config["dns"]["hosts"]["dns.google"], json!(["8.8.8.8"]));
        assert!(rt.config["dns"]["hosts"].get("unresolvable.invalid").is_none());
    }

    #[test]
    fn split_download_uses_the_physical_interface_in_all_xray_forms() {
        for transport in ["xhttpSettings", "splithttpSettings"] {
            for nested in [false, true] {
                let download = json!({
                    "address": "down.example", "port": 443, "network": "xhttp",
                    "sockopt": {"dialerProxy": ""}, "xhttpSettings": {"path": "/down"}
                });
                let mut settings = json!({"downloadSettings": download});
                if nested {
                    settings = json!({"extra": settings, "downloadSettings": {"address": "unused.example"}});
                }
                let s = server(json!({"outbounds": [{
                    "tag": "proxy", "protocol": "vless",
                    "settings": {"vnext": [{"address": "192.0.2.1", "port": 443}]},
                    "streamSettings": {"network": "xhttp", "sockopt": {"dialerProxy": ""}, (transport): settings}
                }]}));
                let rt = build_with(&s, "eth0", None, |name| {
                    assert_eq!(name, "down.example");
                    Ok("192.0.2.2".parse().unwrap())
                }).unwrap();
                let stream = &rt.config["outbounds"][0]["streamSettings"];
                let opts = &stream[transport];
                let dl = if nested { &opts["extra"]["downloadSettings"] } else { &opts["downloadSettings"] };
                assert_eq!(stream["sockopt"]["interface"], "eth0");
                assert_eq!(dl["sockopt"]["interface"], "eth0");
                assert_eq!(dl["address"], "192.0.2.2");
                assert_eq!(dl["xhttpSettings"]["host"], "down.example");
                assert!(rt.bypass.contains(&"192.0.2.2".parse().unwrap()));
            }
        }
    }

    #[test]
    fn split_download_preserves_tls_name_and_dialer_chain() {
        let mut config = json!({"outbounds": [{
            "protocol": "vless", "settings": {"address": "192.0.2.1", "port": 443},
            "streamSettings": {"network": "xhttp", "xhttpSettings": {"downloadSettings": {
                "address": "down.example", "port": 443, "network": "xhttp",
                "security": "tls"
            }}}
        }]});
        let s = server(config.clone());
        let rt = build_with(&s, "en0", None, |_| Ok("192.0.2.2".parse().unwrap())).unwrap();
        let dl = &rt.config["outbounds"][0]["streamSettings"]["xhttpSettings"]["downloadSettings"];
        assert_eq!(dl["tlsSettings"]["serverName"], "down.example");
        assert_eq!(dl["sockopt"]["interface"], "en0");

        let rt = build_with(&s, "", None, |_| unreachable!()).unwrap();
        let dl = &rt.config["outbounds"][0]["streamSettings"]["xhttpSettings"]["downloadSettings"];
        assert_eq!(dl["address"], "down.example");
        assert!(dl["tlsSettings"].is_null());

        config["outbounds"][0]["streamSettings"]["xhttpSettings"]["downloadSettings"]["sockopt"] = json!({"dialerProxy": "bridge"});
        let rt = build_with(&server(config), "en0", None, |_| unreachable!()).unwrap();
        let dl = &rt.config["outbounds"][0]["streamSettings"]["xhttpSettings"]["downloadSettings"];
        assert_eq!(dl["address"], "down.example");
        assert_eq!(dl["sockopt"], json!({"dialerProxy": "bridge"}));
        assert_eq!(rt.bypass.len(), 1);
    }

    #[test]
    fn pins_and_bypasses_wireguard_and_xhttp_download_settings() {
        let s = server(json!({
            "outbounds": [
                {
                    "tag": "xhttp-split",
                    "protocol": "vless",
                    "settings": {"vnext": [{"address": "up.example.com", "port": 443, "users": [{"id": "u"}]}]},
                    "streamSettings": {
                        "network": "xhttp",
                        "xhttpSettings": {
                            "path": "/",
                            "extra": {
                                "downloadSettings": {
                                    "address": "dl.example.com",
                                    "port": 443,
                                    "security": "tls",
                                    "tlsSettings": {}
                                }
                            }
                        }
                    }
                },
                {
                    "tag": "wg",
                    "protocol": "wireguard",
                    "settings": {"peers": [{"endpoint": "wg.example.com:51820"}]}
                }
            ]
        }));
        let rt = build_with(&s, "eth0", None, |h| match h {
            "up.example.com" => Ok("1.1.1.2".parse().unwrap()),
            "dl.example.com" => Ok("2.2.2.3".parse().unwrap()),
            "wg.example.com" => Ok("3.3.3.4".parse().unwrap()),
            other => bail!("unexpected host {other}"),
        })
        .unwrap();
        let dl = &rt.config["outbounds"][0]["streamSettings"]["xhttpSettings"]["extra"]["downloadSettings"];
        assert_eq!(dl["address"], "2.2.2.3");
        assert_eq!(dl["tlsSettings"]["serverName"], "dl.example.com");
        assert_eq!(dl["sockopt"]["interface"], "eth0");
        assert_eq!(rt.config["outbounds"][1]["settings"]["peers"][0]["endpoint"], "3.3.3.4:51820");
        let ips: Vec<String> = rt.bypass.iter().map(|i| i.to_string()).collect();
        assert_eq!(ips, ["1.1.1.2", "2.2.2.3", "3.3.3.4"]);
    }
}
