//! iPerf3 TCP client. Each direction has a control connection and one data
//! connection, both via the throwaway Xray for the selected VPN server.
//! Wire states and JSON fields follow ESnet iperf_api.h and iperf_api.c.

use crate::i18n::tr;
use crate::speed::{Progress, REPORT_EVERY, Speed};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use socks::Socks5Stream;
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const TEST_START: u8 = 1;
const TEST_RUNNING: u8 = 2;
const TEST_END: u8 = 4;
const PARAM_EXCHANGE: u8 = 9;
const CREATE_STREAMS: u8 = 10;
const EXCHANGE_RESULTS: u8 = 13;
const DISPLAY_RESULTS: u8 = 14;
const IPERF_DONE: u8 = 16;
const ACCESS_DENIED: u8 = 0xff;
const SERVER_ERROR: u8 = 0xfe;

const TIMEOUT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(150);
const BLOCK: usize = 128 * 1024;
const MAX_REPLY: usize = 64 * 1024;

#[derive(Debug)]
pub struct Target {
    host: String,
    port: u16,
    seconds: u8,
}

impl Target {
    pub fn new(host: &str, port: u16, seconds: u8) -> Result<Self> {
        let host = host.trim();
        let host = if let Ok(ip) = host.parse::<IpAddr>() {
            ip.to_string()
        } else {
            match url::Host::parse(host) {
                Ok(url::Host::Ipv6(ip)) => ip.to_string(),
                Ok(url::Host::Domain(name)) if valid_domain(&name) => name,
                _ => bail!(tr("Укажите домен или IP сервера iPerf3 без протокола и порта.")),
            }
        };
        ensure!(port != 0, tr("Укажите порт iPerf3 от 1 до 65535."));
        ensure!((1..=30).contains(&seconds), tr("Длительность замера iPerf3 должна быть от 1 до 30 секунд."));
        Ok(Self { host, port, seconds })
    }

    pub fn measure(
        &self,
        socks: SocketAddr,
        user: &str,
        pass: &str,
        cancel: &AtomicBool,
        progress: &dyn Fn(Progress),
    ) -> Result<Speed> {
        let label = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        progress(Progress::Target(format!("iPerf3 · {label}:{}", self.port)));
        let connect = || self.connect(socks, user, pass, cancel);
        let down_mbps = self.run(&connect, true, cancel, progress)?;
        progress(Progress::Down(down_mbps));
        progress(Progress::Up(0.0));
        let up_mbps = self.run(&connect, false, cancel, progress)?;
        Ok(Speed { down_mbps, up_mbps: Some(up_mbps) })
    }

    fn connect(&self, socks: SocketAddr, user: &str, pass: &str, cancel: &AtomicBool) -> Result<TcpStream> {
        check_cancel(cancel)?;
        let (host, port) = (self.host.clone(), self.port);
        let (user, pass) = (user.to_owned(), pass.to_owned());
        // socks performs a blocking handshake. Keep cancellation responsive
        // even before a stream is available. through_server stops the local
        // Xray on return, closing any unfinished handshakes.
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            // Passing the host as text lets Xray resolve it through the VPN.
            let dest = (host.as_str(), port);
            let result = if user.is_empty() {
                Socks5Stream::connect(socks, dest)
            } else {
                Socks5Stream::connect_with_password(socks, dest, &user, &pass)
            };
            let _ = tx.send(result);
        });
        let start = Instant::now();
        loop {
            check_cancel(cancel)?;
            ensure!(start.elapsed() < TIMEOUT, tr("Сервер iPerf3 не ответил вовремя."));
            match rx.recv_timeout(POLL) {
                Ok(Ok(stream)) => {
                    let stream = stream.into_inner();
                    stream.set_read_timeout(Some(POLL))?;
                    stream.set_write_timeout(Some(POLL))?;
                    stream.set_nodelay(true)?;
                    return Ok(stream);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                _ => bail!(tr("Не удалось подключиться к iPerf3. Проверьте адрес и порт.")),
            }
        }
    }

    fn run(
        &self,
        connect: &dyn Fn() -> Result<TcpStream>,
        reverse: bool,
        cancel: &AtomicBool,
        progress: &dyn Fn(Progress),
    ) -> Result<f64> {
        let mut cookie = [0u8; 37];
        for b in &mut cookie[..36] {
            *b = fastrand::alphanumeric() as u8;
        }
        let mut control = connect()?;
        control.write_all(&cookie)?;
        expect(&mut control, PARAM_EXCHANGE, cancel)?;
        let mut params = json!({
            "tcp": true, "time": self.seconds, "parallel": 1, "len": BLOCK,
            "omit": 0, "num": 0, "blockcount": 0, "client_version": "DUORAY",
        });
        // Older iPerf3 servers use the presence of the key as the flag.
        if reverse {
            params["reverse"] = json!(true);
        }
        send_json(&mut control, &params)?;
        expect(&mut control, CREATE_STREAMS, cancel)?;
        let mut data = connect()?;
        data.write_all(&cookie)?;
        expect(&mut control, TEST_START, cancel)?;
        expect(&mut control, TEST_RUNNING, cancel)?;
        let duration = Duration::from_secs(self.seconds.into());
        let (bytes, elapsed) = transfer(&mut data, reverse, duration, cancel, progress)?;
        control.write_all(&[TEST_END])?;
        expect(&mut control, EXCHANGE_RESULTS, cancel)?;
        send_json(
            &mut control,
            &json!({
                "cpu_util_total": 0, "cpu_util_user": 0, "cpu_util_system": 0,
                "sender_has_retransmits": if reverse { -1 } else { 0 },
                "streams": [{
                    "id": 1, "bytes": bytes, "retransmits": -1, "jitter": 0, "errors": 0,
                    "packets": 0, "omitted_packets": 0, "omitted_errors": 0,
                    "start_time": 0, "end_time": elapsed,
                }]
            }),
        )?;
        let remote = read_json(&mut control, cancel)?;
        expect(&mut control, DISPLAY_RESULTS, cancel)?;
        control.write_all(&[IPERF_DONE])?;
        // Use the receiver's byte count in both directions. The proxy may
        // still be buffering data when the upload timer expires.
        if reverse { Ok(rate(bytes, elapsed)) } else { upload_rate(&remote, bytes, elapsed) }
    }
}

fn valid_domain(host: &str) -> bool {
    host.len() <= 254
        && host.strip_suffix('.').unwrap_or(host).split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), tr("остановлено"));
    Ok(())
}

fn retryable(err: &io::Error) -> bool {
    matches!(err.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted)
}

fn read_full(control: &mut TcpStream, mut buf: &mut [u8], cancel: &AtomicBool) -> Result<()> {
    let start = Instant::now();
    while !buf.is_empty() {
        check_cancel(cancel)?;
        ensure!(start.elapsed() < TIMEOUT, tr("Сервер iPerf3 не ответил вовремя."));
        match control.read(buf) {
            Ok(0) => bail!(tr("Сервер iPerf3 закрыл соединение.")),
            Ok(n) => buf = &mut buf[n..],
            Err(e) if retryable(&e) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn expect(control: &mut TcpStream, state: u8, cancel: &AtomicBool) -> Result<()> {
    let mut byte = [0u8];
    read_full(control, &mut byte, cancel)?;
    match byte[0] {
        ACCESS_DENIED => bail!(tr("Сервер iPerf3 занят. Повторите замер позже.")),
        SERVER_ERROR => bail!(tr("Сервер iPerf3 отклонил параметры теста.")),
        received if received == state => Ok(()),
        _ => bail!(tr("Неожиданный ответ. Проверьте, что на этом порту запущен iPerf3.")),
    }
}

fn send_json(control: &mut TcpStream, message: &Value) -> Result<()> {
    let bytes = serde_json::to_vec(message)?;
    control.write_all(&(bytes.len() as u32).to_be_bytes())?;
    control.write_all(&bytes)?;
    Ok(())
}

fn read_json(control: &mut TcpStream, cancel: &AtomicBool) -> Result<Value> {
    let mut len = [0u8; 4];
    read_full(control, &mut len, cancel)?;
    let len = u32::from_be_bytes(len) as usize;
    ensure!((1..=MAX_REPLY).contains(&len), tr("Неверный размер ответа iPerf3."));
    let mut body = vec![0; len];
    read_full(control, &mut body, cancel)?;
    serde_json::from_slice(&body).context(tr("Некорректный результат iPerf3."))
}

fn rate(bytes: u64, seconds: f64) -> f64 {
    bytes as f64 * 8.0 / seconds.max(0.001) / 1_000_000.0
}

fn upload_rate(remote: &Value, sent: u64, elapsed: f64) -> Result<f64> {
    let stream = &remote["streams"][0];
    let bytes =
        stream["bytes"].as_u64().filter(|n| *n > 0 && *n <= sent).context(tr("Некорректный результат iPerf3."))?;
    let duration = stream["end_time"].as_f64().map(|end| end - stream["start_time"].as_f64().unwrap_or(0.0));
    Ok(rate(bytes, duration.filter(|d| *d > 0.0).unwrap_or(elapsed)))
}

fn transfer(
    data: &mut TcpStream,
    reverse: bool,
    duration: Duration,
    cancel: &AtomicBool,
    progress: &dyn Fn(Progress),
) -> Result<(u64, f64)> {
    let mut buf = vec![0; BLOCK];
    if !reverse {
        fastrand::fill(&mut buf);
    }
    let start = Instant::now();
    let mut last = start;
    let mut bytes = 0;
    while start.elapsed() < duration {
        check_cancel(cancel)?;
        let io = if reverse { data.read(&mut buf) } else { data.write(&buf) };
        match io {
            Ok(0) => bail!(tr("Сервер iPerf3 закрыл соединение.")),
            Ok(n) => bytes += n as u64,
            Err(e) if retryable(&e) => continue,
            Err(e) => return Err(e.into()),
        }
        if last.elapsed() >= REPORT_EVERY {
            let mbps = rate(bytes, start.elapsed().as_secs_f64());
            progress(if reverse { Progress::Down(mbps) } else { Progress::Up(mbps) });
            last = Instant::now();
        }
    }
    check_cancel(cancel)?;
    ensure!(bytes > 0, tr("получено слишком мало данных"));
    Ok((bytes, start.elapsed().as_secs_f64()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn host_port_and_time_are_checked_before_connecting() {
        for (host, expected) in [
            (" speed.EXAMPLE.org ", "speed.example.org"),
            ("тест.рф", "xn--e1aybc.xn--p1ai"),
            ("127.0.0.1", "127.0.0.1"),
            ("[2001:db8::1]", "2001:db8::1"),
            ("::1", "::1"),
        ] {
            assert_eq!(Target::new(host, 5201, 10).unwrap().host, expected);
        }
        for bad in ["", " ", "https://example.org", "proxy:123", "host/dir", "a..b", "a b", "a@b", "-host", "a#frag"] {
            assert!(Target::new(bad, 5201, 10).is_err(), "{bad:?}");
        }
        assert!(Target::new("localhost", 0, 10).is_err());
        assert!(Target::new("localhost", 65535, 30).is_ok());
        assert!(Target::new("localhost", 1, 0).is_err());
        assert!(Target::new("localhost", 1, 31).is_err());
    }

    #[test]
    fn upload_uses_bytes_received_on_the_server() {
        let reply = json!({"streams":[{"id":1, "bytes":25_000_000, "start_time":0.2,"end_time":2.2}]});
        assert_eq!(upload_rate(&reply, 30_000_000, 1.0).unwrap(), 100.0);
        let old = json!({"streams":[{"id":1,"bytes":12_500_000}]});
        assert_eq!(upload_rate(&old, 14_000_000, 2.0).unwrap(), 50.0);
        assert!(upload_rate(&old, 10_000_000, 2.0).is_err());
        assert!(upload_rate(&json!({"streams":[]}), 10, 1.0).is_err());
    }

    fn sockets() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client.set_read_timeout(Some(POLL)).unwrap();
        (client, listener.accept().unwrap().0)
    }

    #[test]
    fn rejects_oversized_results_before_reading_the_body() {
        let (mut client, mut server) = sockets();
        server.write_all(&u32::MAX.to_be_bytes()).unwrap();
        let err = read_json(&mut client, &AtomicBool::new(false)).unwrap_err();
        assert_eq!(err.to_string(), tr("Неверный размер ответа iPerf3."));
    }

    #[test]
    fn cancellation_interrupts_a_stalled_download() {
        let (mut client, _server) = sockets();
        let cancel = AtomicBool::new(false);
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(30));
                cancel.store(true, Ordering::Relaxed);
            });
            let start = Instant::now();
            let err = transfer(&mut client, true, Duration::from_secs(10), &cancel, &|_| {}).unwrap_err();
            assert!(start.elapsed() < Duration::from_secs(2));
            assert_eq!(err.to_string(), tr("остановлено"));
        });
    }

    #[test]
    fn sends_domain_and_custom_port_to_socks_and_reports_busy_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut hello = [0; 3];
            s.read_exact(&mut hello).unwrap();
            assert_eq!(hello, [5, 1, 0]);
            s.write_all(&[5, 0]).unwrap();
            let mut head = [0; 5];
            s.read_exact(&mut head).unwrap();
            assert_eq!(&head[..4], &[5, 1, 0, 3]);
            let mut name = vec![0; head[4] as usize];
            s.read_exact(&mut name).unwrap();
            assert_eq!(&name, b"private.invalid");
            let mut port = [0; 2];
            s.read_exact(&mut port).unwrap();
            assert_eq!(u16::from_be_bytes(port), 4578);
            s.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).unwrap();
            let mut cookie = [0; 37];
            s.read_exact(&mut cookie).unwrap();
            assert_eq!(cookie[36], 0);
            s.write_all(&[ACCESS_DENIED]).unwrap();
        });
        let target = Target::new("private.invalid", 4578, 1).unwrap();
        let err = target.measure(proxy, "", "", &AtomicBool::new(false), &|_| {}).unwrap_err();
        server.join().unwrap();
        assert_eq!(err.to_string(), tr("Сервер iPerf3 занят. Повторите замер позже."));
    }

    /// The local SOCKS proxy must reach an iPerf3 server on its own loopback.
    #[test]
    #[ignore = "requires a running SOCKS proxy and iPerf3 server"]
    fn real_server_through_socks() {
        use crate::speed::{Source, measure};
        use std::{cell::RefCell, env};
        let proxy = env::var("DUORAY_IPERF_SOCKS").unwrap().parse().unwrap();
        let port = env::var("DUORAY_IPERF_PORT").unwrap().parse().unwrap();
        let user = env::var("DUORAY_IPERF_USER").unwrap_or_default();
        let pass = env::var("DUORAY_IPERF_PASS").unwrap_or_default();
        let target = Source::Iperf3(Target::new("127.0.0.1", port, 1).unwrap());
        let progress = RefCell::new(Vec::new());
        let speed =
            measure(proxy, &user, &pass, &target, &AtomicBool::new(false), &|p| progress.borrow_mut().push(p)).unwrap();
        assert!(speed.down_mbps > 0.0 && speed.up_mbps.unwrap() > 0.0);
        let events = progress.into_inner();
        assert!(matches!(events.first(), Some(Progress::Target(s)) if s.ends_with(&format!(":{port}"))));
        let turn = events.iter().position(|p| matches!(p, Progress::Up(_))).unwrap();
        assert!(events[..turn].iter().any(|p| matches!(p, Progress::Down(v) if *v > 0.0)));
        assert!(events[turn..].iter().any(|p| matches!(p, Progress::Up(v) if *v > 0.0)));
    }
}
