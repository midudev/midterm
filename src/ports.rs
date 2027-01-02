//! Listening TCP ports of user processes: which web servers are running, who started them,
//! and from which directory.
//!
//! Read via `ffi::proc` (libproc on macOS, `/proc` on Linux) without spawning any subprocesses:
//! we scan file descriptors for each user process and keep TCP sockets in `LISTEN`. Then each
//! newly seen port is probed once to check whether it speaks HTTP (and to grab its `<title>`).
//! Everything runs on a thread that sleeps while idle: when the panel is closed it costs nothing.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Response metadata from a port that speaks HTTP.
#[derive(Clone, Debug, PartialEq)]
pub struct Http {
    pub status: u16,
    /// HTTPS: replies to plain HTTP with a TLS alert.
    pub tls: bool,
    /// Returns an HTML page (`Content-Type: text/html`).
    pub html: bool,
    pub title: Option<String>,
    /// Framework or server, if advertised (`X-Powered-By`, `<meta name="generator">`, Vite…).
    pub tech: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Port {
    pub port: u16,
    pub pid: u32,
    /// Short process name (`node`, `bun`, `python3.12`…).
    pub process: String,
    /// Abbreviated command: `vite`, `next dev`, `-m http.server 8000`…
    pub command: String,
    pub cwd: Option<PathBuf>,
    /// The process and its parents, nearest to farthest: used to match which pane spawned it.
    pub ancestors: Vec<u32>,
    /// Listening on all interfaces (reachable from other hosts on the network).
    pub public: bool,
    /// macOS system binary (AirPlay, Handoff…): not a user server even if listening.
    pub system: bool,
    /// Address to connect to when probing it.
    addr: IpAddr,
    /// DevTools endpoint of Chrome launched with `--remote-debugging-port` (used by `agent-browser`,
    /// Puppeteer…): skipped during probing and not a web page, even if it returns 200 with empty HTML.
    pub devtools: bool,
    pub http: Option<Http>,
    /// For `agent-browser`: whether it has active sessions (`Some(true)`), none (`Some(false)`),
    /// or could not be checked (`None`).
    pub active_sessions: Option<bool>,
}

impl Port {
    /// A user web server (shown in the panel without expanding "other"): responds to `/` without
    /// error, or with an HTML error page (e.g. a dev 500). Internal APIs (Node inspector, Claude
    /// Code, browser DevTools) return 404 on `/` and stay under "other".
    pub fn is_web(&self) -> bool {
        !self.system
            && !self.devtools
            && self
                .http
                .as_ref()
                .is_some_and(|h| h.tls || (200..400).contains(&h.status) || (h.html && h.status >= 500))
    }

    /// Whether this is the `agent-browser` UI: opens as PiP and auto-closes when idle.
    pub fn is_agent_browser(&self) -> bool {
        let has = |s: &str| s.to_ascii_lowercase().contains("agent-browser");
        has(&self.process) || has(&self.command) || self.http.as_ref().and_then(|h| h.title.as_deref()).is_some_and(has)
    }

    pub fn url(&self) -> String {
        let scheme = if self.http.as_ref().is_some_and(|h| h.tls) { "https" } else { "http" };
        format!("{scheme}://localhost:{}", self.port)
    }
}

/// How long to keep re-probing a new port that does not yet respond as web (see `Req::Under`).
const RETRY_FOR: Duration = Duration::from_secs(60);

/// Requests sent to the ports thread.
enum Req {
    Scan,
    /// Re-probes all ports, including ones already seen.
    Rescan,
    /// Only ports owned by these processes and their descendants (see `listeners_under`).
    Under(Vec<u32>),
}

/// The thread that scans ports. Spawned on first use and sleeps waiting for the next request.
pub struct Watcher {
    tx: mpsc::Sender<Req>,
}

impl Watcher {
    /// `done` receives each scan result (on the ports thread).
    pub fn spawn(done: impl Fn(Vec<Port>) + Send + 'static) -> Option<Watcher> {
        let (tx, rx) = mpsc::channel::<Req>();
        std::thread::Builder::new()
            .name("ports".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let mut cache: HashMap<(u32, u16), Option<Http>> = HashMap::new();
                // When each port was first observed (only for `Under` scans).
                let mut born: HashMap<(u32, u16), Instant> = HashMap::new();
                while let Ok(mut req) = rx.recv() {
                    // Coalesce consecutive requests (preferring the broadest, or the latest).
                    while let Ok(r) = rx.try_recv() {
                        req = match (req, r) {
                            (Req::Rescan, Req::Scan) => Req::Rescan,
                            (_, r) => r,
                        };
                    }
                    match req {
                        Req::Under(roots) => {
                            let mut ports = listeners_under(&roots);
                            refresh_http(&mut ports, &mut cache);
                            refresh_agent_sessions(&mut ports);
                            // A freshly started server may not answer in time yet (e.g. Next.js
                            // compiling its first page): non-web ports are re-probed on subsequent
                            // scans for `RETRY_FOR`.
                            let now = Instant::now();
                            born.retain(|k, _| ports.iter().any(|p| (p.pid, p.port) == *k));
                            for p in &ports {
                                let at = *born.entry((p.pid, p.port)).or_insert(now);
                                if !p.is_web() && now.duration_since(at) < RETRY_FOR {
                                    cache.remove(&(p.pid, p.port));
                                }
                            }
                            done(ports);
                        },
                        Req::Rescan => {
                            cache.clear();
                            done(scan(&mut cache));
                        },
                        Req::Scan => done(scan(&mut cache)),
                    }
                }
            })
            .ok()?;
        Some(Watcher { tx })
    }

    pub fn scan(&self) {
        let _ = self.tx.send(Req::Scan);
    }

    pub fn rescan(&self) {
        let _ = self.tx.send(Req::Rescan);
    }

    /// Scans only ports of `roots` and their descendants (pane shells): much cheaper than
    /// scanning every process on the system.
    pub fn scan_under(&self, roots: Vec<u32>) {
        let _ = self.tx.send(Req::Under(roots));
    }
}

/// Scans listening ports and probes HTTP for those not in `cache`.
pub fn scan(cache: &mut HashMap<(u32, u16), Option<Http>>) -> Vec<Port> {
    let mut ports = listeners();
    refresh_http(&mut ports, cache);
    ports
}

fn listeners() -> Vec<Port> {
    let procs = os::processes();
    let me = ffi::proc::current_uid();
    let parent: HashMap<u32, u32> = procs.iter().map(|p| (p.pid, p.ppid)).collect();
    let mut out: Vec<Port> = Vec::new();
    for p in procs.iter().filter(|p| p.uid == me && p.pid != 0) {
        let socks = os::listening(p.pid);
        if socks.is_empty() {
            continue;
        }
        let pname = os::pid_name(p.pid).unwrap_or_default();
        let path = os::pid_path(p.pid).unwrap_or_default();
        let args = os::args(p.pid);
        let command = command_label(&args, &pname);
        // The process name can be unusual (Claude Code uses its version string): prefer the
        // executable name it was launched with.
        let process = args
            .first()
            .map(|a| program_name(a))
            .filter(|a| !a.is_empty() && !a.contains(' '))
            .map_or_else(|| pname.clone(), str::to_string);
        let mut ancestors = vec![p.pid];
        while let Some(&pp) = parent.get(ancestors.last().unwrap()) {
            if pp <= 1 || ancestors.len() > 64 || ancestors.contains(&pp) {
                break;
            }
            ancestors.push(pp);
        }
        #[cfg(unix)]
        let cwd = crate::pane::process_cwd(p.pid);
        #[cfg(windows)]
        let cwd = crate::pane::windows::ancestor_cwd(&ancestors);
        let system = is_system(&path);
        let devtools = is_devtools(&args);
        for s in socks {
            if let Some(existing) = out.iter_mut().find(|o| o.pid == p.pid && o.port == s.port) {
                existing.public |= s.public;
                // Prefer IPv4 over IPv6 when connecting if listening on both.
                if existing.addr.is_ipv6() && s.addr.is_ipv4() {
                    existing.addr = s.addr;
                }
                continue;
            }
            out.push(Port {
                port: s.port,
                pid: p.pid,
                process: process.clone(),
                command: command.clone(),
                cwd: cwd.clone(),
                ancestors: ancestors.clone(),
                public: s.public,
                system,
                addr: s.addr,
                devtools,
                http: None,
                active_sessions: None,
            });
        }
    }
    crate::sort::by_key(&mut out, |p| (p.port, p.pid));
    out
}

/// Listening ports of `roots` and all their descendants. Walks the process tree downward
/// (`proc_listchildpids`) instead of inspecting every process on the system: with a few panes
/// this takes only a few dozen calls.
fn listeners_under(roots: &[u32]) -> Vec<Port> {
    let mut out: Vec<Port> = Vec::new();
    // (process, its ancestors from itself up to the root)
    let mut stack: Vec<Vec<u32>> = roots.iter().map(|&r| vec![r]).collect();
    let mut seen = 0;
    while let Some(chain) = stack.pop() {
        seen += 1;
        if seen > 4096 {
            break;
        }
        let pid = chain[0];
        for child in os::children(pid) {
            if chain.len() < 64 && !chain.contains(&child) {
                let mut c = Vec::with_capacity(chain.len() + 1);
                c.push(child);
                c.extend_from_slice(&chain);
                stack.push(c);
            }
        }
        let socks = os::listening(pid);
        if socks.is_empty() {
            continue;
        }
        let path = os::pid_path(pid).unwrap_or_default();
        let args = os::args(pid);
        let fallback = program_name(&path).to_string();
        let command = command_label(&args, &fallback);
        let process = args
            .first()
            .map(|a| program_name(a))
            .filter(|a| !a.is_empty() && !a.contains(' '))
            .map_or(fallback, str::to_string);
        #[cfg(unix)]
        let cwd = crate::pane::process_cwd(pid);
        #[cfg(windows)]
        let cwd = crate::pane::windows::ancestor_cwd(&chain);
        let system = is_system(&path);
        let devtools = is_devtools(&args);
        for s in socks {
            if let Some(existing) = out.iter_mut().find(|o| o.pid == pid && o.port == s.port) {
                existing.public |= s.public;
                if existing.addr.is_ipv6() && s.addr.is_ipv4() {
                    existing.addr = s.addr;
                }
                continue;
            }
            out.push(Port {
                port: s.port,
                pid,
                process: process.clone(),
                command: command.clone(),
                cwd: cwd.clone(),
                ancestors: chain.clone(),
                public: s.public,
                system,
                addr: s.addr,
                devtools,
                http: None,
                active_sessions: None,
            });
        }
    }
    crate::sort::by_key(&mut out, |p| (p.port, p.pid));
    out
}

fn refresh_http(ports: &mut [Port], cache: &mut HashMap<(u32, u16), Option<Http>>) {
    cache.retain(|k, _| ports.iter().any(|p| (p.pid, p.port) == *k));
    // Probe new ports in parallel so the scan takes only as long as the slowest one.
    let fresh: Vec<(u32, u16, IpAddr)> = ports
        .iter()
        .filter(|p| !cache.contains_key(&(p.pid, p.port)))
        .filter(|p| !p.system && !p.devtools && probe_allowed(p.port))
        .map(|p| (p.pid, p.port, p.addr))
        .collect();
    let answers: Vec<((u32, u16), Option<Http>)> = std::thread::scope(|sc| {
        let jobs: Vec<_> = fresh
            .chunks(fresh.len().div_ceil(8).max(1))
            .map(|chunk| {
                sc.spawn(move || {
                    chunk.iter().map(|&(pid, port, addr)| ((pid, port), probe(addr, port))).collect::<Vec<_>>()
                })
            })
            .collect();
        jobs.into_iter().flat_map(|j| j.join().unwrap_or_default()).collect()
    });
    cache.extend(answers);
    for p in ports {
        p.http = cache.entry((p.pid, p.port)).or_insert(None).clone();
    }
}

/// Checks each `agent-browser` for active sessions (`GET /api/sessions`). Not cached because
/// sessions open and close while the server keeps listening.
fn refresh_agent_sessions(ports: &mut [Port]) {
    for p in ports.iter_mut().filter(|p| p.is_web() && p.is_agent_browser()) {
        p.active_sessions = probe_agent_sessions(p.addr, p.port);
    }
}

fn probe_agent_sessions(addr: IpAddr, port: u16) -> Option<bool> {
    let target = SocketAddr::new(addr, port);
    let mut s = TcpStream::connect_timeout(&target, Duration::from_millis(200)).ok()?;
    let deadline = Instant::now() + Duration::from_millis(450);
    s.set_write_timeout(Some(Duration::from_millis(200))).ok()?;
    let req = format!(
        "GET /api/sessions HTTP/1.1\r\nHost: localhost:{port}\r\nUser-Agent: midterm\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    s.write_all(req.as_bytes()).ok()?;
    let mut buf = Vec::with_capacity(4 * 1024);
    let mut chunk = [0u8; 4 * 1024];
    while buf.len() < 64 * 1024 {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || s.set_read_timeout(Some(left)).is_err() {
            break;
        }
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    parse_sessions_response(&buf)
}

fn parse_sessions_response(buf: &[u8]) -> Option<bool> {
    let sep = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&buf[..sep]);
    let body = &buf[sep + 4..];
    let mut parts = head.lines().next()?.split_whitespace();
    if !parts.next()?.starts_with("HTTP/") {
        return None;
    }
    let status: u16 = parts.next()?.parse().ok()?;
    if status != 200 {
        return None;
    }
    let chunked = head.lines().skip(1).any(|l| {
        l.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
        })
    });
    let decoded_bytes;
    let body_bytes: &[u8] = if chunked {
        decoded_bytes = decode_chunked(body)?;
        &decoded_bytes
    } else {
        body
    };
    let text = String::from_utf8_lossy(body_bytes);
    let val: serde_json::Value = serde_json::from_str(text.trim()).ok()?;
    if let Some(arr) = val.as_array() {
        return Some(!arr.is_empty());
    }
    if let Some(arr) = val.get("sessions").and_then(|v| v.as_array()) {
        return Some(!arr.is_empty());
    }
    if let Some(arr) = val.get("data").and_then(|d| d.get("sessions")).and_then(|v| v.as_array()) {
        return Some(!arr.is_empty());
    }
    if let Some(arr) = val.get("data").and_then(|v| v.as_array()) {
        return Some(!arr.is_empty());
    }
    None
}

fn decode_chunked(mut s: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let crlf = s.windows(2).position(|w| w == b"\r\n")?;
        let len_line = std::str::from_utf8(&s[..crlf]).ok()?;
        let rest = &s[crlf + 2..];
        let hex = len_line.split(';').next()?.trim();
        let len = usize::from_str_radix(hex, 16).ok()?;
        if len == 0 {
            return Some(out);
        }
        let end = len.checked_add(2)?;
        if rest.len() < end || &rest[len..end] != b"\r\n" {
            return None;
        }
        out.extend_from_slice(&rest[..len]);
        s = &rest[end..];
    }
}

/// Stops server `pid` if it is still listening: since the last scan it may have exited and its
/// PID could have been reused by another process.
pub fn stop(pid: u32, force: bool) -> bool {
    listens(pid) && signal(pid, force)
}

/// Asks the process to exit (`SIGTERM`) or, with `force`, kills it (`SIGKILL`). The caller must
/// verify beforehand that the PID still belongs to the expected process.
#[cfg(windows)]
pub use ffi::proc::stop as signal;

#[cfg(unix)]
pub fn signal(pid: u32, force: bool) -> bool {
    use rustix::process::{kill_process, Pid, Signal};
    let sig = if force { Signal::KILL } else { Signal::TERM };
    let pid = Pid::from_raw(pid as i32).filter(|_| pid > 1);
    pid.is_some_and(|p| kill_process(p, sig).is_ok())
}

/// Whether the process is still listening on any port. One that has exited (or is a zombie
/// awaiting reap by its parent) no longer has open file descriptors, so returns false.
pub fn listens(pid: u32) -> bool {
    !os::listening(pid).is_empty()
}

// Same per-process queries exposed here for the processes panel.

/// Deduplicated listening TCP ports for a process.
pub fn listening_ports(pid: u32) -> Vec<u16> {
    let mut v: Vec<u16> = os::listening(pid).into_iter().map(|s| s.port).collect();
    crate::sort::ascending(&mut v);
    v.dedup();
    v
}

pub fn process_args(pid: u32) -> Vec<String> {
    os::args(pid)
}

pub fn process_path(pid: u32) -> Option<String> {
    os::pid_path(pid)
}

/// macOS system binary (not user-owned even when running under your UID).
pub fn system_binary(path: &str) -> bool {
    is_system(path)
}

fn is_system(path: &str) -> bool {
    #[cfg(windows)]
    return std::path::Path::new(path).starts_with(platform::system32());
    #[cfg(unix)]
    ["/System/", "/usr/libexec/", "/usr/sbin/", "/sbin/", "/Library/Apple/"].iter().any(|p| path.starts_with(p))
}

/// Non-HTTP protocol ports are not probed (Redis, for example, logs a possible attack warning
/// if it receives an HTTP request).
/// Chrome (or Chromium, Edge…) with remote debugging enabled: the listening port is DevTools.
fn is_devtools(args: &[String]) -> bool {
    args.iter().skip(1).any(|a| a.starts_with("--remote-debugging-port="))
}

fn probe_allowed(port: u16) -> bool {
    const NOT_HTTP: &[u16] = &[
        21, 22, 23, 25, 53, 110, 111, 135, 139, 143, 389, 445, 465, 514, 587, 636, 993, 995, 1433, 1521, 1883, 2049,
        2181, 3306, 3389, 4369, 5222, 5432, 5672, 5900, 6379, 6380, 6443, 8883, 9042, 9092, 9093, 11211, 25672, 26257,
        27017, 27018, 27019, 28015, 33060,
    ];
    !NOT_HTTP.contains(&port)
}

// ───────────────────────── HTTP ─────────────────────────

/// Sends `GET /` and checks for an HTTP response. Short timeouts ensure an unresponsive port
/// does not stall the scan.
fn probe(addr: IpAddr, port: u16) -> Option<Http> {
    let target = SocketAddr::new(addr, port);
    let mut s = TcpStream::connect_timeout(&target, Duration::from_millis(250)).ok()?;
    let deadline = Instant::now() + Duration::from_millis(900);
    s.set_write_timeout(Some(Duration::from_millis(300))).ok()?;
    let req = format!(
        "GET / HTTP/1.1\r\nHost: localhost:{port}\r\nUser-Agent: midterm\r\nAccept: text/html,*/*\r\nConnection: close\r\n\r\n"
    );
    s.write_all(req.as_bytes()).ok()?;
    let mut buf = Vec::with_capacity(8 * 1024);
    let mut chunk = [0u8; 8 * 1024];
    while buf.len() < 64 * 1024 {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || s.set_read_timeout(Some(left)).is_err() {
            break;
        }
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
        if enough(&buf) {
            break;
        }
    }
    parse_response(&buf)
}

/// Enough data has arrived to decide: not HTTP, TLS, or headers plus full body (or for an HTML
/// page, its `<title>`). Prevents waiting on servers that keep the connection open.
fn enough(buf: &[u8]) -> bool {
    if buf.len() >= 5 && !buf.starts_with(b"HTTP/") {
        return true;
    }
    let Some(end) = find(buf, b"\r\n\r\n") else { return false };
    let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
    let body = buf.len() - end - 4;
    if find(&buf[end..], b"</title>").is_some() || find(&buf[end..], b"</head>").is_some() {
        return true;
    }
    let length =
        head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok());
    match length {
        Some(n) => body >= n,
        None => !head.contains("text/html"),
    }
}

fn parse_response(buf: &[u8]) -> Option<Http> {
    // TLS alert (0x15 0x03 0x0X): this is an HTTPS server.
    if buf.len() >= 2 && buf[0] == 0x15 && buf[1] == 0x03 {
        return Some(Http { status: 0, tls: true, html: false, title: None, tech: None });
    }
    let text = String::from_utf8_lossy(buf);
    let status_line = text.lines().next()?;
    let mut parts = status_line.split_whitespace();
    if !parts.next()?.starts_with("HTTP/") {
        return None;
    }
    let status: u16 = parts.next()?.parse().ok()?;
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let header = |name: &str| {
        head.lines().skip(1).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_string())
        })
    };
    // nginx: "The plain HTTP request was sent to HTTPS port".
    let tls = status == 400 && body.contains("HTTPS port");
    let html = header("content-type").is_some_and(|c| c.to_ascii_lowercase().contains("text/html"))
        || body.trim_start().get(..15).is_some_and(|b| b.to_ascii_lowercase().starts_with("<!doctype html"));
    let title = tag_text(body, "title").map(|t| clean(&decode_entities(&t))).filter(|t| !t.is_empty());
    let tech = header("x-powered-by")
        .or_else(|| meta_generator(body))
        .or_else(|| body.contains("/@vite/client").then(|| "Vite".to_string()))
        .or_else(|| (body.contains("__next") || body.contains("/_next/")).then(|| "Next.js".to_string()))
        .or_else(|| header("server"))
        .map(|t| clean(&t))
        .filter(|t| !t.is_empty());
    Some(Http { status, tls, html, title, tech })
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w.eq_ignore_ascii_case(needle))
}

/// Inner text of the first `<tag …>…</tag>` element (case-insensitive).
fn tag_text(html: &str, tag: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let open = lower.find(&format!("<{tag}"))?;
    let start = open + lower[open..].find('>')? + 1;
    let end = start + lower[start..].find(&format!("</{tag}"))?;
    Some(html.get(start..end)?.to_string())
}

fn meta_generator(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let at = lower.find("name=\"generator\"")?;
    let tag_start = lower[..at].rfind('<')?;
    let tag_end = at + lower[at..].find('>')?;
    let tag = &html[tag_start..tag_end];
    let c = tag.to_ascii_lowercase().find("content=\"")? + "content=\"".len();
    let v = &tag[c..];
    Some(v[..v.find('"')?].to_string())
}

fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&nbsp;", " ")
}

/// Single line, collapsed whitespace, capped to a reasonable length.
fn clean(s: &str) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    one.chars().filter(|c| !c.is_control()).take(120).collect()
}

// ───────────────────────── Command display name ─────────────────────────

/// Abbreviates the command line: paths are shortened to what they refer to (`…/node_modules/vite/bin/
/// vite.js` → `vite`), and when a runtime (`node`, `bun`, `python`…) runs a script, the runtime is omitted.
pub fn command_label(args: &[String], name: &str) -> String {
    const RUNTIMES: &[&str] = &["node", "bun", "deno", "ruby", "php", "java", "tsx", "ts-node", "npx", "bunx"];
    let Some(first) = args.first() else { return name.to_string() };
    let base = program_name(first);
    let runtime = RUNTIMES.contains(&base) || base.starts_with("python");
    let script = args.get(1).is_some_and(|a| {
        a.contains('/')
            || (cfg!(windows) && a.contains('\\'))
            || [".js", ".mjs", ".cjs", ".ts", ".py", ".rb", ".php"].iter().any(|e| a.ends_with(e))
    });
    let rest: Vec<String> = if runtime && script {
        args[1..].iter().map(|a| short_arg(a)).collect()
    } else {
        std::iter::once(base.to_string()).chain(args[1..].iter().map(|a| short_arg(a))).collect()
    };
    let label = rest.join(" ");
    let label = clean(&label);
    if label.is_empty() {
        base.to_string()
    } else {
        label
    }
}

pub fn program_name(path: &str) -> &str {
    #[cfg(windows)]
    {
        let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
        if base
            .get(base.len().saturating_sub(4)..)
            .is_some_and(|ext| [".exe", ".cmd", ".bat"].iter().any(|e| ext.eq_ignore_ascii_case(e)))
        {
            return &base[..base.len() - 4];
        }
        base
    }
    #[cfg(unix)]
    path.rsplit('/').next().unwrap_or(path)
}

fn short_arg(a: &str) -> String {
    #[cfg(windows)]
    let normalized;
    #[cfg(windows)]
    let a = if a.contains('\\') {
        normalized = a.replace('\\', "/");
        normalized.as_str()
    } else {
        a
    };
    if !a.contains('/') {
        return a.to_string();
    }
    // Package name after the last `node_modules/` (handling `.bin/` and `@scope/pkg`).
    if let Some(i) = a.rfind("node_modules/") {
        let after = &a[i + "node_modules/".len()..];
        let after = after.strip_prefix(".bin/").unwrap_or(after);
        let mut it = after.split('/');
        let first = it.next().unwrap_or(after);
        return if first.starts_with('@') { format!("{first}/{}", it.next().unwrap_or("")) } else { first.to_string() };
    }
    a.trim_end_matches('/').rsplit('/').next().unwrap_or(a).to_string()
}

// ───────────────────────── System queries ─────────────────────────

struct Proc {
    pid: u32,
    ppid: u32,
    uid: u32,
}

struct Sock {
    port: u16,
    public: bool,
    addr: IpAddr,
}

/// Cross-platform system queries via `ffi::proc`.
mod os {
    use super::{IpAddr, Ipv4Addr, Ipv6Addr, Proc, Sock};

    pub(super) fn processes() -> Vec<Proc> {
        // Avoid allocating `name` for every process on the system: only fetch it for listeners.
        let procs = ffi::proc::all_pids().into_iter().filter_map(|pid| {
            let info = ffi::proc::info(pid as i32)?;
            Some(Proc { pid, ppid: info.ppid, uid: info.uid })
        });
        procs.collect()
    }

    pub(super) fn pid_name(pid: u32) -> Option<String> {
        ffi::proc::info(pid as i32).map(|i| i.name)
    }

    /// Direct children of the process.
    pub(super) fn children(pid: u32) -> Vec<u32> {
        ffi::proc::children(pid)
    }

    /// TCP sockets in `LISTEN` state for the process.
    pub(super) fn listening(pid: u32) -> Vec<Sock> {
        ffi::proc::listening(pid as i32).into_iter().map(sock).collect()
    }

    /// Address to connect to and whether it is reachable externally.
    pub(super) fn sock(l: ffi::proc::Listener) -> Sock {
        let (addr, public) = match l.addr {
            IpAddr::V4(a) if a.is_unspecified() => (IpAddr::V4(Ipv4Addr::LOCALHOST), true),
            IpAddr::V4(a) => (IpAddr::V4(a), !a.is_loopback()),
            IpAddr::V6(a) => {
                if let Some(v4) = a.to_ipv4_mapped() {
                    (IpAddr::V4(if v4.is_unspecified() { Ipv4Addr::LOCALHOST } else { v4 }), !v4.is_loopback())
                } else if a.is_unspecified() {
                    // `::` with IPv4-mapped support (typical in Node): prefer connecting over IPv4.
                    (if l.dual { IpAddr::V4(Ipv4Addr::LOCALHOST) } else { IpAddr::V6(Ipv6Addr::LOCALHOST) }, true)
                } else {
                    (IpAddr::V6(a), !a.is_loopback())
                }
            },
        };
        Sock { port: l.port, public, addr }
    }

    pub(super) fn pid_path(pid: u32) -> Option<String> {
        ffi::proc::path(pid as i32)
    }

    /// Process arguments (`argv`).
    pub(super) fn args(pid: u32) -> Vec<String> {
        ffi::proc::args(pid as i32).map(|a| a.argv).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use super::*;

    #[test]
    fn finds_our_own_listener_and_talks_http() {
        // Minimal HTTP server on an ephemeral local port.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let mut p = listeners().into_iter().find(|p| p.port == port && p.pid == std::process::id()).expect("listener");
        assert!(!p.public);
        assert_eq!(p.addr, IpAddr::V4(Ipv4Addr::LOCALHOST));

        // Reply to every client: a running Midterm instance on this machine also probes new ports
        // and may connect before the test does.
        let done = Arc::new(AtomicBool::new(false));
        let stop = done.clone();
        let server = std::thread::spawn(move || {
            let body = "<html><head><title> Mi  app &amp; cía </title></head></html>";
            let res = format!(
                "HTTP/1.1 200 OK\r\nX-Powered-By: Next.js\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            for mut s in l.incoming().flatten() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                if s.read(&mut [0u8; 1024]).is_ok_and(|n| n > 0) {
                    let _ = s.write_all(res.as_bytes());
                }
            }
        });
        // Another client connecting first.
        drop(TcpStream::connect(("127.0.0.1", port)).unwrap());
        let mut cache = HashMap::new();
        refresh_http(std::slice::from_mut(&mut p), &mut cache);
        let http = p.http.as_ref().expect("http");
        assert_eq!(http.status, 200);
        assert_eq!(http.title.as_deref(), Some("Mi app & cía"));
        assert_eq!(http.tech.as_deref(), Some("Next.js"));
        assert!(p.is_web());
        assert_eq!(p.url(), format!("http://localhost:{port}"));
        assert_eq!(p.ancestors[0], std::process::id());
        // With the server closed, only the cache can supply the response.
        done.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", port));
        server.join().unwrap();
        p.http = None;
        refresh_http(std::slice::from_mut(&mut p), &mut cache);
        assert!(p.http.is_some());
    }

    #[test]
    #[cfg(unix)]
    fn stop_releases_the_port_even_as_a_zombie() {
        // The shell inherits the socket on stderr and acknowledges SIGTERM on stdout. The signal
        // and the newline can end two separate reads; the third keeps it alive.
        use std::os::fd::OwnedFd;
        use std::process::{Command, Stdio};
        if !std::path::Path::new("/bin/bash").exists() {
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        // The ready marker and signal ack must be written once, without zsh `print` buffering
        // or the user's shell configuration.
        let script = "trap 'echo term' TERM; echo ok; for i in 1 2 3; do read -r -t 3; done";
        let mut child = Command::new("/bin/bash")
            .env_clear()
            .args(["--noprofile", "--norc", "-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(OwnedFd::from(listener))
            .spawn()
            .unwrap();
        let pid = child.id();
        let stdout = child.stdout.as_mut().unwrap();
        let mut ready = [0; 3];
        stdout.read_exact(&mut ready).unwrap();
        assert_eq!(&ready, b"ok\n");
        assert!(listens(pid));
        assert!(stop(pid, false));
        // Some Bash versions defer the trap until `read` returns.
        child.stdin.as_mut().unwrap().write_all(b"\n").unwrap();
        let mut ack = [0; 5];
        stdout.read_exact(&mut ack).unwrap();
        assert_eq!(&ack, b"term\n");
        assert!(listens(pid));
        assert!(stop(pid, true));
        let until = Instant::now() + Duration::from_secs(2);
        while listens(pid) {
            assert!(Instant::now() < until, "SIGKILL no liberó el puerto");
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = child.wait();
        assert!(!stop(1, true));
        // Nothing is listening on that PID: not a server, so leave it untouched.
        let mut other = Command::new("/bin/sleep").arg("30").spawn().unwrap();
        assert!(!stop(other.id(), true) && other.try_wait().unwrap().is_none());
        let _ = other.kill();
        let _ = other.wait();
    }

    #[test]
    fn listeners_under_a_parent() {
        // A listening child: discovered from this process, with us as its ancestor.
        use std::process::{Command, Stdio};
        // The test binary itself binds a port in a child process. The test harness writes to
        // stdout, so the child reports the port on stderr and waits for stdin to close.
        const CHILD: &str = "MIDTERM_TEST_PORT_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            elog!("{}", socket.local_addr().unwrap().port());
            std::io::stdin().read_line(&mut String::new()).unwrap();
            return;
        }
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "ports::tests::listeners_under_a_parent", "--no-capture"])
            .env(CHILD, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(child.stderr.take().unwrap()), &mut line).unwrap();
        let port = line.trim().parse::<u16>().expect("puerto del hijo");
        let me = std::process::id();
        let found = listeners_under(&[me]);
        let p = found.iter().find(|p| p.port == port).expect("child listener");
        assert_eq!(p.pid, child.id());
        assert_eq!(p.ancestors, vec![child.id(), me]);
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
    }

    #[test]
    #[cfg(windows)]
    fn labels_use_windows_executable_and_script_names() {
        let args = [r"C:\Program Files\nodejs\node.exe", r"C:\src\project\node_modules\vite\bin\vite.js", "--host"]
            .map(String::from);
        assert_eq!(command_label(&args, "node.exe"), "vite --host");
        assert_eq!(program_name(r"D:\Bun\bin\bun.EXE"), "bun");
    }

    #[test]
    fn public_listener_and_procargs() {
        let l = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let socks = os::listening(std::process::id());
        let s = socks.iter().find(|s| s.port == port).expect("own listener");
        assert!(s.public);
        assert_eq!(s.addr, IpAddr::V4(Ipv4Addr::LOCALHOST));
        let args = os::args(std::process::id());
        assert!(!args.is_empty());
        assert!(os::pid_path(std::process::id()).is_some());
        drop(l);
    }

    #[test]
    fn parses_responses() {
        let tls = parse_response(&[0x15, 0x03, 0x01, 0x00, 0x02]).unwrap();
        assert!(tls.tls);
        assert_eq!(parse_response(b"-ERR unknown command\r\n"), None);
        assert_eq!(parse_response(b""), None);
        let vite = parse_response(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<html><head><script type=\"module\" src=\"/@vite/client\"></script><TITLE>Vite + React</TITLE>",
        )
        .unwrap();
        assert_eq!(vite.title.as_deref(), Some("Vite + React"));
        assert_eq!(vite.tech.as_deref(), Some("Vite"));
        let astro = parse_response(
            b"HTTP/1.1 302 Found\r\nLocation: /es\r\nServer: nginx\r\n\r\n<meta name=\"generator\" content=\"Astro v5.1\">",
        )
        .unwrap();
        assert_eq!(astro.status, 302);
        assert_eq!(astro.tech.as_deref(), Some("Astro v5.1"));
        assert_eq!(astro.title, None);
        let api = parse_response(b"HTTP/1.0 404 Not Found\r\nServer: SimpleHTTP/0.6 Python/3.12\r\n\r\n").unwrap();
        assert_eq!(api.tech.as_deref(), Some("SimpleHTTP/0.6 Python/3.12"));
        assert!(!api.html && vite.html);
        // Decide early: complete headers and body, even if the server keeps the connection open.
        assert!(enough(b"HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\n\r\nno"));
        assert!(!enough(b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\nno"));
        assert!(enough(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{"));
        assert!(!enough(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<html>"));
        assert!(enough(b"SSH-2.0-OpenSSH"));
    }

    #[test]
    fn command_labels() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            command_label(&a(&["node", "/p/app/node_modules/.bin/vite", "--port", "3000"]), "node"),
            "vite --port 3000"
        );
        assert_eq!(
            command_label(
                &a(&["/opt/node", "/p/node_modules/.pnpm/next@15/node_modules/next/dist/bin/next", "dev"]),
                "node"
            ),
            "next dev"
        );
        assert_eq!(command_label(&a(&["node", "/p/node_modules/@astrojs/cli/bin.js"]), "node"), "@astrojs/cli");
        assert_eq!(
            command_label(&a(&["python3", "-m", "http.server", "8000"]), "Python"),
            "python3 -m http.server 8000"
        );
        assert_eq!(command_label(&a(&["/opt/bin/bun", "run", "dev"]), "bun"), "bun run dev");
        assert_eq!(command_label(&a(&["bun", "--hot", "server.ts"]), "bun"), "bun --hot server.ts");
        assert_eq!(command_label(&a(&["bun", "server.ts"]), "bun"), "server.ts");
        assert_eq!(command_label(&a(&["next-server (v15.0.3)"]), "node"), "next-server (v15.0.3)");
        assert_eq!(command_label(&a(&["/usr/local/bin/caddy", "run"]), "caddy"), "caddy run");
        assert_eq!(command_label(&[], "rapportd"), "rapportd");
        assert_eq!(command_label(&a(&["node"]), "node"), "node");
    }

    #[test]
    fn where_to_connect() {
        use ffi::proc::Listener;
        let v6 = |a: Ipv6Addr, dual| os::sock(Listener { port: 1, addr: IpAddr::V6(a), dual });
        let any6 = v6(Ipv6Addr::UNSPECIFIED, true);
        assert!(any6.public && any6.addr == IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(v6(Ipv6Addr::UNSPECIFIED, false).addr, IpAddr::V6(Ipv6Addr::LOCALHOST));
        let lo6 = v6(Ipv6Addr::LOCALHOST, false);
        assert!(!lo6.public && lo6.addr == IpAddr::V6(Ipv6Addr::LOCALHOST));
        let mapped = v6(Ipv4Addr::new(192, 168, 1, 2).to_ipv6_mapped(), true);
        assert!(mapped.public && mapped.addr == IpAddr::V4(Ipv4Addr::new(192, 168, 1, 2)));
        let lo4 = os::sock(Listener { port: 1, addr: IpAddr::V4(Ipv4Addr::LOCALHOST), dual: false });
        assert!(!lo4.public);
    }

    #[test]
    fn system_and_probe_lists() {
        #[cfg(windows)]
        assert!(is_system(&platform::system32().join("cmd.exe").to_string_lossy()));
        #[cfg(unix)]
        assert!(is_system("/System/Library/CoreServices/ControlCenter.app/Contents/MacOS/ControlCenter"));
        #[cfg(unix)]
        assert!(is_system("/usr/libexec/rapportd"));
        assert!(!is_system("/opt/homebrew/bin/node"));
        assert!(!probe_allowed(6379) && !probe_allowed(5432) && probe_allowed(3000) && probe_allowed(5173));
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(is_devtools(&a(&["/x/Google Chrome for Testing", "--remote-debugging-port=0", "--headless=new"])));
        assert!(!is_devtools(&a(&["node", "server.js", "--port=9222"])));
    }

    #[test]
    fn agent_browser_sessions_parsing() {
        assert_eq!(
            parse_sessions_response(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n[]"),
            Some(false)
        );
        assert_eq!(
            parse_sessions_response(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n[{\"id\":\"default\"}]"),
            Some(true)
        );
        assert_eq!(
            parse_sessions_response(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"sessions\":[]}"),
            Some(false)
        );
        assert_eq!(
            parse_sessions_response(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"success\":true,\"data\":{\"sessions\":[\"default\"]}}"
            ),
            Some(true)
        );
        assert_eq!(
            parse_sessions_response(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10\r\n{\"sessions\":[]}\n\r\n0\r\n\r\n"
            ),
            Some(false)
        );
        assert_eq!(parse_sessions_response(b"HTTP/1.1 404 Not Found\r\n\r\nnot found"), None);
        // Extreme hex sizes or UTF-8 split across chunks must not panic or overflow.
        assert_eq!(decode_chunked(b"ffffffffffffffff\r\nabc\r\n0\r\n\r\n"), None);
        assert_eq!(decode_chunked(b"1\r\n\xc3\r\n1\r\n\xa9\r\n0\r\n\r\n"), Some("é".as_bytes().to_vec()));
    }
}
