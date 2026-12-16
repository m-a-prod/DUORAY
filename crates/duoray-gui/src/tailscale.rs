//! macOS only. DUOTUN blocks DNS outside its own utun. macOS can still
//! prefer Tailscale's supplemental default resolver over the Wi-Fi DNS.
//! Use the user's Tailscale CLI, never run it from the privileged helper.
use std::net::{IpAddr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use serde_json::Value;

use crate::{connection::write_private, diag, i18n::tr};

const RESTORE: &str = "tailscale-dns.restore";
const CLI: &str = "/Applications/Tailscale.app/Contents/MacOS/Tailscale";

// Only the unscoped default can break general browsing. A tailnet-specific
// domain, scoped resolver or search suffix alone is not a DNS takeover.
fn uses_tailscale(dns: &str) -> bool {
    let mut tailscale = false;
    let mut specific = false;
    for line in dns.lines().map(str::trim) {
        if line.starts_with("DNS configuration (") {
            break;
        }
        if line.starts_with("resolver #") {
            if tailscale && !specific {
                return true;
            }
            tailscale = false;
            specific = false;
        }
        let Some((key, value)) = line.split_once(':') else { continue };
        match key.trim() {
            "domain" => specific = !value.trim_matches([' ', '.']).is_empty(),
            key if key.starts_with("nameserver[") => {
                if let Ok(ip) = value.trim().parse::<IpAddr>() {
                    tailscale |=
                        ip == IpAddr::from([100; 4]) || ip == IpAddr::V6(Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0x53));
                }
            }
            _ => {}
        }
    }
    tailscale && !specific
}

pub fn conflict() -> Result<bool> {
    let output = run("/usr/sbin/scutil", &["--dns"])?;
    Ok(uses_tailscale(&String::from_utf8_lossy(&output)))
}

fn cli(args: &[&str]) -> Result<Vec<u8>> {
    run(CLI, args)
}

// Neither a stalled Network Extension nor configd should hang the app.
fn run(program: &str, args: &[&str]) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.take(1024 * 1024).read_to_end(&mut bytes).map(|_| bytes)
    });
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        if let Some(status) = child.try_wait()?
            && reader.is_finished()
        {
            ensure!(status.success(), "{program} {status}");
            return Ok(reader.join().unwrap()?);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("{program} timeout");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

trait DnsClient: Send + Sync {
    fn node(&self) -> Result<String>;
    fn enabled(&self) -> Result<bool>;
    fn set(&self, enabled: bool) -> Result<()>;
}

struct Tailscale;

impl DnsClient for Tailscale {
    fn node(&self) -> Result<String> {
        let status: Value = serde_json::from_slice(&cli(&["status", "--json", "--peers=false"])?)?;
        Ok(status["Self"]["ID"]
            .as_str()
            .filter(|id| !id.is_empty())
            .context("Tailscale node ID")?
            .into())
    }

    fn enabled(&self) -> Result<bool> {
        let status: Value = serde_json::from_slice(&cli(&["dns", "status", "--json"])?)?;
        status["TailscaleDNS"].as_bool().context("Tailscale DNS status")
    }

    fn set(&self, enabled: bool) -> Result<()> {
        cli(&["set", if enabled { "--accept-dns=true" } else { "--accept-dns=false" }])?;
        ensure!(self.enabled()? == enabled, "Tailscale DNS setting did not change");
        Ok(())
    }
}

pub struct Guard {
    path: PathBuf,
    client: Box<dyn DnsClient>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Err(e) = restore(&self.path, self.client.as_ref()) {
            diag::log(format!("Tailscale DNS restore pending: {e}"));
        }
    }
}

// Save only the node ID, never credentials or peers. Don't enable DNS on a
// different account if the user switched profiles during the session.
fn restore(path: &Path, client: &dyn DnsClient) -> Result<()> {
    let node = std::fs::read_to_string(path)?;
    ensure!(node == client.node()?, "Tailscale profile changed");
    let enabled = client.enabled()?;
    // The preference query runs in another process and can take seconds.
    ensure!(node == client.node()?, "Tailscale profile changed");
    if !enabled {
        client.set(true)?;
    }
    std::fs::remove_file(path)?;
    Ok(())
}

pub fn recover(run_dir: &Path) {
    let path = run_dir.join(RESTORE);
    if path.exists()
        && let Err(e) = restore(&path, &Tailscale)
    {
        diag::log(format!("Tailscale DNS restore pending: {e}"));
    }
}

pub fn pause(run_dir: &Path) -> Result<Guard> {
    let guard = pause_with(run_dir.join(RESTORE), Box::new(Tailscale))?;
    // The preference change can precede configd updating the resolver list.
    for _ in 0..20 {
        if !conflict()? {
            return Ok(guard);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    anyhow::bail!("Tailscale still handles system DNS")
}

fn pause_with(path: PathBuf, client: Box<dyn DnsClient>) -> Result<Guard> {
    let node = client.node()?;
    ensure!(client.enabled()?, "Tailscale DNS already disabled");
    ensure!(node == client.node()?, "Tailscale profile changed");
    ensure!(
        !path.exists() || std::fs::read_to_string(&path)? == node,
        "pending DNS restore for another profile"
    );
    write_private(&path, node.as_bytes())?;
    let guard = Guard { path, client };
    // Arm the guard first: a command can fail after changing the preference.
    guard.client.set(false)?;
    Ok(guard)
}

pub fn manual_fix() -> &'static str {
    tr("Не удалось переключить DNS Tailscale. Отключите «Use Tailscale DNS» в настройках Tailscale и подключитесь снова.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catches_supplemental_default_with_search_suffix() {
        let dns = "DNS configuration\nresolver #1\n  search domain[0] : team.ts.net\n  nameserver[0] : 100.100.100.100\n  if_index : 23 (utun4)\n  flags : Supplemental, Request A records\nresolver #2\n  nameserver[0] : 198.19.233.2";
        assert!(uses_tailscale(dns));
        assert!(uses_tailscale("resolver #1\n nameserver[0] : fd7a:115c:a1e0:0:0:0:0:53"));
    }

    #[test]
    fn ignores_scoped_and_split_dns_and_similar_addresses() {
        let dns = "resolver #1\n nameserver[0] : 198.19.233.2\nresolver #2\n domain : team.ts.net.\n nameserver[0] : 100.100.100.100\nDNS configuration (for scoped queries)\nresolver #1\n nameserver[0] : 100.100.100.100";
        assert!(!uses_tailscale(dns));
        assert!(!uses_tailscale("resolver #1\n nameserver[0] : 100.100.100.10"));
        assert!(!uses_tailscale(""));
    }

    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct Mock(Arc<Mutex<State>>);
    struct State {
        node: &'static str,
        enabled: bool,
        fail_pause: bool,
        switch_on_read: bool,
        writes: Vec<bool>,
    }

    impl Mock {
        fn new() -> Self {
            Self(Arc::new(Mutex::new(State {
                node: "a",
                enabled: true,
                fail_pause: false,
                switch_on_read: false,
                writes: vec![],
            })))
        }
    }

    impl DnsClient for Mock {
        fn node(&self) -> Result<String> {
            Ok(self.0.lock().unwrap().node.to_owned())
        }
        fn enabled(&self) -> Result<bool> {
            let mut s = self.0.lock().unwrap();
            if s.switch_on_read {
                s.node = "b";
            }
            Ok(s.enabled)
        }
        fn set(&self, enabled: bool) -> Result<()> {
            let mut s = self.0.lock().unwrap();
            s.enabled = enabled;
            s.writes.push(enabled);
            ensure!(enabled || !s.fail_pause, "simulated failure after write");
            Ok(())
        }
    }

    fn marker() -> PathBuf {
        std::env::temp_dir().join(format!("duoray-test-{:016x}.restore", fastrand::u64(..)))
    }

    #[test]
    fn profile_change_during_preference_read_prevents_writes() {
        let client = Mock::new();
        let path = marker();
        client.0.lock().unwrap().switch_on_read = true;
        assert!(pause_with(path.clone(), Box::new(client.clone())).is_err());
        assert!(!path.exists());
        assert!(client.0.lock().unwrap().writes.is_empty());

        {
            let mut s = client.0.lock().unwrap();
            s.node = "a";
            s.switch_on_read = false;
        }
        let guard = pause_with(path.clone(), Box::new(client.clone())).unwrap();
        client.0.lock().unwrap().switch_on_read = true;
        drop(guard);
        assert_eq!(client.0.lock().unwrap().writes, [false]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn disabled_dns_is_never_reenabled() {
        let client = Mock::new();
        client.0.lock().unwrap().enabled = false;
        let path = marker();
        assert!(pause_with(path.clone(), Box::new(client.clone())).is_err());
        assert!(!path.exists());
        assert!(client.0.lock().unwrap().writes.is_empty());
    }

    #[test]
    fn restores_on_disconnect_and_partial_failure() {
        for fail in [false, true] {
            let client = Mock::new();
            client.0.lock().unwrap().fail_pause = fail;
            let path = marker();
            let guard = pause_with(path.clone(), Box::new(client.clone()));
            assert_eq!(guard.is_err(), fail);
            if !fail {
                assert!(path.exists());
                assert!(!client.enabled().unwrap());
            }
            drop(guard);
            assert!(!path.exists());
            assert_eq!(client.0.lock().unwrap().writes, [false, true]);
        }
    }

    #[test]
    fn restore_waits_for_the_original_profile() {
        let client = Mock::new();
        let path = marker();
        let guard = pause_with(path.clone(), Box::new(client.clone())).unwrap();
        client.0.lock().unwrap().node = "b";
        drop(guard);
        assert!(path.exists());
        assert_eq!(client.0.lock().unwrap().writes, [false]);
        client.0.lock().unwrap().node = "a";
        restore(&path, &client).unwrap();
        assert!(!path.exists());
        assert_eq!(client.0.lock().unwrap().writes, [false, true]);
    }
}
