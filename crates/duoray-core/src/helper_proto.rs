//! Protocol between the unprivileged GUI and the privileged helper service
//! (newline-delimited JSON over a local socket).
//!
//! A TUN session lives exactly as long as the client connection that started
//! it: if the GUI exits or crashes, the helper tears the TUN down and restores
//! routes/DNS.
//!
//! Strictly request → response: the helper never writes on its own. (On
//! Windows, synchronous reads and writes on one pipe block each other, so the
//! client cannot keep a reader waiting.) The client polls `Status` instead.

use std::io::{self, BufRead, Write};
use std::net::{IpAddr, SocketAddr};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

const WINDOWS_NETSTACK: bool = cfg!(all(windows, any(target_arch = "x86", target_arch = "x86_64")));

/// Bumped on protocol changes; the GUI offers to reinstall the helper.
/// v3: per-app routing (`TunRequest::apps`).
/// v4: system proxy on macOS (`Request::SystemProxy`).
/// v5: routing private networks through the TUN (`TunRequest::route_private`).
/// v6: hot-swapping upstream SOCKS, bypass routes and apps in place (`Request::Switch`).
/// v7: selectable TCP/IP stack on macOS and Linux. Older clients still get System.
/// v8: configurable TUN MTU. Older clients keep the original 9000 bytes.
/// v9: Windows x86/x64 helpers also implement gVisor and Mixed.
pub const PROTOCOL: u32 = if WINDOWS_NETSTACK { PROTOCOL_WINDOWS_STACK } else { PROTOCOL_MTU };
/// Oldest helper the GUI still works with (without the newer features).
pub const MIN_PROTOCOL: u32 = 2;
/// First protocol with per-app routing.
pub const PROTOCOL_APPS: u32 = 3;
/// First protocol with the system proxy (macOS: changing it needs root).
pub const PROTOCOL_PROXY: u32 = 4;
/// First protocol with private-network routing into the TUN.
pub const PROTOCOL_PRIVATE: u32 = 5;
/// First protocol with in-place TUN upstream switching.
pub const PROTOCOL_SWITCH: u32 = 6;
/// Windows v7 and v8 parsed the stack field but could only start System.
const PROTOCOL_WINDOWS_STACK: u32 = 9;
pub const PROTOCOL_STACK: u32 = if cfg!(windows) { PROTOCOL_WINDOWS_STACK } else { 7 };
pub const PROTOCOL_MTU: u32 = 8;

/// One MTU for IPv4 and IPv6, bounded from the IPv6 minimum to the
/// original DUOTUN default. Reject out-of-range values on the helper wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u16")]
pub struct TunMtu(u16);

impl TunMtu {
    pub const MIN: u16 = 1280;
    pub const MAX: u16 = 9000;

    pub fn bytes(self) -> u16 {
        self.0
    }
}

impl Default for TunMtu {
    fn default() -> Self {
        Self(9000)
    }
}

impl TryFrom<u16> for TunMtu {
    type Error = &'static str;

    fn try_from(bytes: u16) -> Result<Self, Self::Error> {
        if (Self::MIN..=Self::MAX).contains(&bytes) {
            Ok(Self(bytes))
        } else {
            Err("invalid TUN MTU")
        }
    }
}

/// Stable wire/storage names, independent of the order in Settings.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TunStack {
    #[default]
    System,
    Gvisor,
    Mixed,
}

impl TunStack {
    pub const AVAILABLE: &'static [Self] = if WINDOWS_NETSTACK || cfg!(all(
        any(target_os = "linux", target_os = "macos"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    )) {
        &[Self::System, Self::Gvisor, Self::Mixed]
    } else {
        &[Self::System]
    };

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Gvisor => "gVisor",
            Self::Mixed => "Mixed",
        }
    }
}

#[cfg(unix)]
pub const SOCKET_PATH: &str = "/var/run/duoray-helper.sock";

#[cfg(windows)]
pub const PIPE_NAME: &str = r"\\.\pipe\duoray-helper";

/// Windows service name of the helper.
pub const SERVICE_NAME: &str = "DuorayHelper";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Hello,
    Start(TunRequest),
    /// Hot-swap the active TUN's upstream SOCKS, bypass routes and per-app
    /// rules without recreating the TUN interface (protocol 6).
    Switch(SwitchRequest),
    Stop,
    /// Is the TUN (or the system proxy) of this connection still up? Polled by the client.
    Status,
    /// Proxy mode on macOS: point every network service's system proxy at
    /// `127.0.0.1:port` for as long as this connection lives (like a TUN
    /// session, it is undone on `Stop` or when the client goes away).
    SystemProxy { port: u16 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwitchRequest {
    /// New xray SOCKS inbound; must be a loopback address.
    pub socks: SocketAddr,
    pub user: String,
    pub pass: String,
    /// New proxy server addresses that must bypass the TUN.
    pub bypass: Vec<IpAddr>,
    /// Per-app routing (`None` turns it off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apps: Option<AppsRequest>,
    /// PID of the local proxy process (xray); flows from it are dropped in the TUN.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignore_pid: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunRequest {
    /// xray SOCKS inbound; must be a loopback address.
    pub socks: SocketAddr,
    pub user: String,
    pub pass: String,
    /// Proxy server addresses that must bypass the TUN.
    pub bypass: Vec<IpAddr>,
    pub ipv6: bool,
    #[serde(default)]
    pub stack: TunStack,
    #[serde(default)]
    pub mtu: TunMtu,
    /// Per-app routing (protocol 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apps: Option<AppsRequest>,
    /// Route private/LAN/CGNAT/ULA networks into the TUN (protocol 5).
    #[serde(default)]
    pub route_private: bool,
    /// PID of the local proxy process (xray); flows from it are dropped in the TUN.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignore_pid: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppsRequest {
    /// `true`: only the listed apps use the proxy; `false`: they bypass it.
    pub only: bool,
    pub apps: Vec<String>,
    /// xray SOCKS inbound routed direct; loopback, same credentials.
    pub direct_socks: SocketAddr,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Hello { version: String, protocol: u32 },
    Started { tun: String },
    Switched,
    ProxySet,
    Stopped,
    /// `error` is set once when the TUN died on its own.
    Status { running: bool, error: Option<String> },
    Error { message: String },
}

pub fn write_msg<W: Write, T: Serialize>(w: &mut W, msg: &T) -> io::Result<()> {
    let mut line = serde_json::to_vec(msg)?;
    line.push(b'\n');
    w.write_all(&line)?;
    w.flush()
}

/// `Ok(None)` on a clean EOF.
pub fn read_msg<R: BufRead, T: DeserializeOwned>(r: &mut R) -> io::Result<Option<T>> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    serde_json::from_str(&line).map(Some).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let req = Request::Start(TunRequest {
            socks: "127.0.0.1:1080".parse().unwrap(),
            user: "u".into(),
            pass: "p".into(),
            bypass: vec!["1.2.3.4".parse().unwrap()],
            ipv6: true,
            stack: TunStack::Mixed,
            mtu: TunMtu::try_from(1420).unwrap(),
            apps: None,
            route_private: true,
            ignore_pid: Some(4242),
        });
        let mut buf = vec![];
        write_msg(&mut buf, &req).unwrap();
        let back: Request = read_msg(&mut buf.as_slice()).unwrap().unwrap();
        assert!(matches!(back, Request::Start(t) if t.user == "u" && t.stack == TunStack::Mixed
            && t.mtu.bytes() == 1420 && t.route_private && t.ignore_pid == Some(4242)));
        assert!(read_msg::<_, Request>(&mut &b""[..]).unwrap().is_none());

        let sw = Request::Switch(SwitchRequest {
            socks: "127.0.0.1:2080".parse().unwrap(),
            user: "u2".into(),
            pass: "p2".into(),
            bypass: vec!["5.6.7.8".parse().unwrap()],
            apps: None,
            ignore_pid: Some(9001),
        });
        buf.clear();
        write_msg(&mut buf, &sw).unwrap();
        let back: Request = read_msg(&mut buf.as_slice()).unwrap().unwrap();
        assert!(matches!(back, Request::Switch(s) if s.socks.port() == 2080 && s.user == "u2" && s.ignore_pid == Some(9001)));
    }

    /// A v2 client's request (no `apps`, `route_private` or `ignore_pid`) defaults to the system stack.
    #[test]
    fn v2_request_parses() {
        let line = br#"{"cmd":"start","socks":"127.0.0.1:1","user":"u","pass":"p","bypass":[],"ipv6":true}
"#;
        let back: Request = read_msg(&mut &line[..]).unwrap().unwrap();
        assert!(matches!(back, Request::Start(t) if t.stack == TunStack::System && t.mtu.bytes() == 9000
            && t.apps.is_none() && !t.route_private && t.ignore_pid.is_none()));
    }

    #[test]
    fn start_rejects_invalid_mtu() {
        for mtu in [0, 1279, 9001, 65535] {
            let request = serde_json::json!({
                "cmd":"start", "socks":"127.0.0.1:1080", "user":"u", "pass":"p",
                "bypass":[], "ipv6":true, "mtu":mtu
            });
            assert!(serde_json::from_value::<Request>(request).is_err());
        }
    }
}
